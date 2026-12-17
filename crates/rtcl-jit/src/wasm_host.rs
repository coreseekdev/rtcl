//! Unkernel-style Wasm-in-Wasm direct-table JIT runtime (`fn | module | app`)
//! driven by [`crate::cost::CostOracle`].
//!
//! Design (modeled on `unkernel`'s `src/emu/jitcore.zig` + `js/core/jit.ts`):
//! - **Pre-allocated `__indirect_function_table` stub pool**: `SLOT_COUNT`
//!   distinct `extern "C" fn(i32) -> i32` stub functions live in the guest's
//!   exported `__indirect_function_table`. No table growth, no JS closure
//!   allocation on the hot path.
//! - **Minimal 3-function Host Contract (`HostBridge`)**:
//!   - `caps() -> u32`: host capability bitmask (`0` = JIT disabled / failsafe).
//!   - `compile(ptr, len, table_slot, flags) -> i32`: host synchronously compiles
//!     & instantiates the independent `.wasm` module, warms V8 Liftoff if
//!     `FLAG_WARM`, and patches `table[table_slot] = exports.module_entry`.
//!   - `free(table_slot)`: host restores the original stub and drops the module.
//! - **Zero-trampoline invocation**: calling compiled Wasm code from inside
//!   `rtcl.wasm` / `rtcl-wasi.wasm` is a direct `call_indirect` via
//!   `(STUB_POOL[slot])(entry_idx)`.
//! - **Dual-version cost routing**: every `proc` keeps its interpreter
//!   `Rc<ByteCode>` and may also bind to a compiled `Fn` / `Module` / `App`
//!   Wasm slot. [`CostOracle`] decides both when to compile and, per call,
//!   whether interpreting or calling the Wasm slot is faster, incorporating
//!   live guard-fallback telemetry and demotion hysteresis.
//! - **Wasm-only execution**: runtime hooks in `rtcl-vm` are gated to
//!   `cfg(target_family = "wasm")` (supporting both `wasm32` and `wasm64`).
//!   Native Rust/C embeds always execute via the failsafe interpreter.

#![allow(unsafe_code)]

use crate::abi::{self, code};
use crate::bundle::{self, BundleMember, UnitKind, WasmBundle};
use crate::cost::{CostOracle, ExecTier, FnFeatures, JitMode, RuntimeProfile};
use crate::pass::EmitConfig;
use crate::wasm_abi::{self, SessionGuard, WasmSession};
use rtcl_core::{Error, Interp, Value};
use rtcl_ir::bytecode::ByteCode;
use rtcl_parser::{Compiler, ScriptUnit, Word};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

// ── Capability & compile-flag bitmasks (aligned with unkernel) ──────────────

/// Host offers synchronous Wasm-in-Wasm compilation & table patching.
pub const CAP_AVAILABLE: u32 = 1 << 0;
/// Guest linear memory is 32-bit (`0` = memory64).
pub const CAP_MEM32: u32 = 1 << 1;
/// Eager compilation mode (tests / benchmarks).
pub const CAP_EAGER: u32 = 1 << 2;
/// Host patches `__indirect_function_table` directly for zero-trampoline calls.
pub const CAP_DIRECT_TABLE: u32 = 1 << 3;
/// Host supports multi-entry `Module` / `App` dispatch (`module_entry`).
pub const CAP_MULTI_UNIT: u32 = 1 << 4;
/// Host engine supports fixed-width Wasm SIMD (v128).
pub const CAP_SIMD: u32 = 1 << 5;
/// Host cannot patch the guest's `__indirect_function_table` (e.g. the
/// wasm-bindgen glue strips the table export) but holds the compiled entry as
/// a JS function; calls go through one JS hop (`rtcl_jit_host_invoke`).
pub const CAP_TRAMPOLINE: u32 = 1 << 6;

/// Compile flag bit 0: module exports `rtcl_jit_warm() -> i32`; host calls it
/// once inside `jit_compile` so V8 Liftoff compiles inside the compile window.
pub const FLAG_WARM: u32 = 1 << 0;

// ── Pre-allocated `__indirect_function_table` stub pool (128 slots) ─────────

/// Number of pre-allocated indirect function table slots owned by `rtcl`.
pub const SLOT_COUNT: usize = 128;

/// Sentinel threshold: unpatched stub `i` returns `-(1000 + i as i32) < 0`.
const STUB_SENTINEL_BASE: i32 = -1000;

// Explicit 128 distinct stub functions: const-generic monomorphizations
// instantiated from a literal table (distinct sentinel values per slot).
#[inline(never)]
extern "C" fn stub_at<const ID: i32>(_entry_idx: i32) -> i32 {
    core::hint::black_box(STUB_SENTINEL_BASE - ID)
}

macro_rules! stub_pool {
    ($($id:literal),* $(,)?) => {
        [$(stub_at::<$id>),*]
    };
}

static STUB_POOL: [extern "C" fn(i32) -> i32; SLOT_COUNT] = stub_pool!(
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25,
    26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49,
    50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 69, 70, 71, 72, 73,
    74, 75, 76, 77, 78, 79, 80, 81, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97,
    98, 99, 100, 101, 102, 103, 104, 105, 106, 107, 108, 109, 110, 111, 112, 113, 114, 115, 116,
    117, 118, 119, 120, 121, 122, 123, 124, 125, 126, 127,
);

/// On Wasm targets, a function pointer's numeric value IS its index inside
/// `__indirect_function_table`.
#[inline]
pub fn slot_table_index(slot: usize) -> u32 {
    STUB_POOL[slot] as usize as u32
}

/// Entry index used to probe whether the host patched a slot with real
/// compiled code (`module_entry` returns `code::ERROR` for it) or the stub is
/// still installed (returns the negative stub sentinel).
const PROBE_ENTRY: i32 = -31337;

thread_local! {
    /// Per-slot execution mode: `false` = direct `call_indirect` through the
    /// patched table slot, `true` = one JS hop via the host's invoke bridge.
    static TRAMPOLINE: RefCell<[bool; SLOT_COUNT]> =
        const { RefCell::new([false; SLOT_COUNT]) };
    /// Host-provided trampoline dispatcher (`slot, entry_idx -> rc`). The
    /// cdylib (`rtcl-wasm` inline JS / `rtcl-wasi` imports) injects this via
    /// [`set_trampoline_invoke`]; `None` makes trampoline calls fail safely
    /// (negative rc → interpreter fallback).
    static TRAMP_INVOKE: RefCell<Option<fn(u32, i32) -> i32>> =
        const { RefCell::new(None) };
}

/// Register the host's JS-trampoline dispatcher (called by each cdylib's
/// `install` shim; plain `extern "C"` imports cannot live in this shared
/// crate because WASI and wasm-bindgen use different import modules).
pub fn set_trampoline_invoke(f: fn(u32, i32) -> i32) {
    TRAMP_INVOKE.with(|cell| *cell.borrow_mut() = Some(f));
}

/// Invoke compiled code installed in `slot`, transparently using the JS
/// trampoline when the host could not patch the guest's function table.
/// Both paths key by the slot's TABLE index (`slot_table_index`), matching
/// the `compile(ptr, len, table_slot, flags)` host contract.
#[inline]
fn call_compiled(slot: usize, entry_idx: i32) -> i32 {
    let tramp = TRAMPOLINE.with(|t| t.borrow()[slot]);
    if tramp {
        let f = TRAMP_INVOKE.with(|cell| *cell.borrow());
        match f {
            Some(f) => f(slot_table_index(slot), entry_idx),
            None => -1, // failsafe: interpreter fallback at the caller
        }
    } else {
        (STUB_POOL[slot])(entry_idx)
    }
}

/// Invoke compiled code installed in `slot` via direct Wasm `call_indirect`
/// (unpatched stub = negative sentinel).
#[inline]
fn call_slot(slot: usize, entry_idx: i32) -> i32 {
    (STUB_POOL[slot])(entry_idx)
}

// ── Host bridge (browser JS or WASI host) ───────────────────────────────────

/// Three-function host JIT contract (identical across Browser JS and WASI).
#[derive(Clone, Copy)]
pub struct HostBridge {
    pub caps: fn() -> u32,
    pub compile: fn(ptr: *const u8, len: usize, table_slot: u32, flags: u32) -> i32,
    pub free: fn(table_slot: u32),
}

fn noop_caps() -> u32 {
    0
}
fn noop_compile(_ptr: *const u8, _len: usize, _slot: u32, _flags: u32) -> i32 {
    -1
}
fn noop_free(_slot: u32) {}

const NOOP_BRIDGE: HostBridge = HostBridge {
    caps: noop_caps,
    compile: noop_compile,
    free: noop_free,
};

// ── Runtime state & slot pool ───────────────────────────────────────────────

type BcKey = (usize, u64, u64);

#[derive(Clone)]
struct SlotRecord {
    in_use: bool,
    ref_bit: bool,
    owners: Vec<BcKey>,
    /// Shared prelude/stdlib module: survives individual proc retirements and
    /// is preferred for retention under clock eviction.
    pinned: bool,
}

impl SlotRecord {
    fn empty() -> Self {
        Self {
            in_use: false,
            ref_bit: false,
            owners: Vec::new(),
            pinned: false,
        }
    }
}

#[derive(Clone)]
struct CompiledBinding {
    slot: usize,
    entry_idx: i32,
    unit_kind: UnitKind,
    /// `l2.vars` const-pool indices in cache-slot order (exit drain keys).
    l2_consts: Rc<[u32]>,
    /// Immutable per-binding session prelude (const arena preseed, name/
    /// fail/site tables, foreach shapes) — built once at bind time, reused
    /// by every Wasm call (previous design re-derived all of it per call).
    /// bundle 统一表开启时 = 全体成员共享同一份（RemapOff 口径一致）。
    tpl: Rc<crate::wasm_abi::SessionTemplate>,
    /// >0 = fast-eligible（proc_main wrapper 在席）；值 = 精确形参数。
    fast_nparams: u32,
    /// 本单元形参名（unfused.locals()[0..nparams]）——marshal_fast_argv
    /// 按帧读形参用。统一表下 tpl.local_names 是合并表（首段不再对应
    /// 本单元形参），必须逐单元保存。
    param_names: Rc<Vec<String>>,
}

struct FnRecord {
    name: Option<String>,
    namespace: Option<String>,
    features: FnFeatures,
    profile: RuntimeProfile,
    binding: Option<CompiledBinding>,
    rejected: bool,
    /// Interp that created this record (bindings are keyed by ByteCode
    /// identity; teardown evicts exactly the dying interp's records).
    owner_interp: usize,
}

/// One prelude (stdlib) proc snapshot: the AOT-time lowered unit plus the
/// ByteCode identity observed at snapshot time. Later interps re-bind by
/// content fingerprint (ops + const pool equality), so a re-parse of the same
/// source shares the same compiled Wasm entry.
struct StdlibEntry {
    key: BcKey,
    entry_idx: i32,
    unfused: Rc<ByteCode>,
    fails: Rc<[crate::ir::FailInfo]>,
    l2_consts: Rc<[u32]>,
    features: FnFeatures,
}

#[derive(Default)]
struct StdlibAot {
    slot: usize,
    by_name: std::collections::HashMap<String, StdlibEntry>,
}

/// Aggregate JIT runtime statistics (surfaced via `::rtcl::jit stats` and JS/WASI API).
#[derive(Debug, Clone, Default)]
pub struct RuntimeStats {
    pub caps: u32,
    pub mode: JitMode,
    pub compiled_fns: u64,
    pub compiled_modules: u64,
    pub compiled_apps: u64,
    pub compile_failures: u64,
    pub active_slots: usize,
    pub evictions: u64,
    pub wasm_calls: u64,
    pub interp_calls: u64,
    pub demotions: u64,
    pub total_bytes: u64,
    /// Procs in the shared prelude (stdlib) snapshot; 0 = not built.
    pub stdlib_procs: usize,
}

/// Summary returned by explicit `compile fn | module | app`.
#[derive(Debug, Clone)]
pub struct CompileSummary {
    pub kind: UnitKind,
    pub name: String,
    pub slot: Option<usize>,
    pub table_idx: Option<u32>,
    pub compiled_entries: usize,
    pub skipped_entries: usize,
    pub bytes: usize,
    pub manifest: String,
}

/// Render routing mode for command/API replies.
pub fn mode_name(mode: JitMode) -> &'static str {
    match mode {
        JitMode::Auto => "auto",
        JitMode::ForceInterpret => "interp",
        JitMode::ForceWasm => "wasm",
    }
}

/// Parse a routing mode name.
pub fn parse_mode_name(s: &str) -> Option<JitMode> {
    match s {
        "auto" => Some(JitMode::Auto),
        "interp" => Some(JitMode::ForceInterpret),
        "wasm" => Some(JitMode::ForceWasm),
        _ => None,
    }
}

/// Render `::rtcl::jit stats` / JS `jit_stats` line.
pub fn stats_line(st: &RuntimeStats) -> String {
    format!(
        "available {} caps {} mode {} compiled_fns {} compiled_modules {}          compiled_apps {} compile_failures {} active_slots {} evictions {}          wasm_calls {} interp_calls {} demotions {} total_bytes {} stdlib_procs {}",
        u8::from((st.caps & CAP_AVAILABLE) != 0),
        st.caps,
        mode_name(st.mode),
        st.compiled_fns,
        st.compiled_modules,
        st.compiled_apps,
        st.compile_failures,
        st.active_slots,
        st.evictions,
        st.wasm_calls,
        st.interp_calls,
        st.demotions,
        st.total_bytes,
        st.stdlib_procs,
    )
}

/// Render fn/module compile summary reply.
pub fn summary_line(sum: &CompileSummary) -> String {
    let slot = sum.slot.map(|s| s as i64).unwrap_or(-1);
    match sum.kind {
        UnitKind::Fn => format!(
            "unit fn name {} bytes {} entries {} slot {}",
            sum.name, sum.bytes, sum.compiled_entries, slot
        ),
        UnitKind::Module => format!(
            "unit module name {} bytes {} entries {} skipped {} slot {}",
            sum.name, sum.bytes, sum.compiled_entries, sum.skipped_entries, slot
        ),
        UnitKind::App => format!(
            "unit app name {} bytes {} entries {} skipped {} slot {}",
            sum.name, sum.bytes, sum.compiled_entries, sum.skipped_entries, slot
        ),
    }
}

struct WasmJitRuntime {
    bridge: HostBridge,
    oracle: CostOracle,
    mode: JitMode,
    slots: Vec<SlotRecord>,
    clock_hand: usize,
    fns: HashMap<BcKey, FnRecord>,
    /// C2a 帧协议：slot → (entry_id → 单元 ctx)。frame_enter 按
    /// (slot, entry_id) O(1) 解析被调单元 SessionTemplate。
    slot_ctx: HashMap<usize, HashMap<i32, Rc<FrameCtx>>>,
    stats: RuntimeStats,
}

struct RunTarget {
    slot: usize,
    entry_idx: i32,
    tpl: Rc<crate::wasm_abi::SessionTemplate>,
    l2_consts: Option<Rc<[u32]>>,
    fast: Option<(i32, u32, Rc<Vec<String>>)>,
}

impl WasmJitRuntime {
    fn ensure_fn_record(&mut self, key: BcKey, interp: &mut Interp, code: &Rc<ByteCode>) {
        if self.fns.contains_key(&key) {
            return;
        }
        let pname = interp.jit_proc_name_of(code);
        let ns = pname.as_deref().and_then(namespace_of);
        let features = FnFeatures::analyze(code, pname.as_deref(), &[], true, None);
        self.fns.insert(
            key,
            FnRecord {
                name: pname,
                namespace: ns,
                features,
                profile: RuntimeProfile::default(),
                binding: None,
                rejected: false,
                owner_interp: interp as *mut Interp as usize,
            },
        );
    }

    fn run_target(&mut self, key: BcKey) -> Option<RunTarget> {
        let (slot, entry_idx, tpl, l2_consts, fast_nparams, param_names) = {
            let b = self.fns.get(&key)?.binding.as_ref()?;
            (
                b.slot,
                b.entry_idx,
                Rc::clone(&b.tpl),
                Rc::clone(&b.l2_consts),
                b.fast_nparams,
                Rc::clone(&b.param_names),
            )
        };
        self.slots[slot].ref_bit = true;
        let fast = (fast_nparams > 0).then(|| (entry_idx, fast_nparams, param_names));
        Some(RunTarget {
            slot,
            entry_idx,
            tpl,
            l2_consts: if fast.is_some() {
                None
            } else {
                Some(l2_consts)
            },
            fast,
        })
    }

    fn new() -> Self {
        Self {
            bridge: NOOP_BRIDGE,
            oracle: CostOracle::default(),
            mode: JitMode::Auto,
            slots: (0..SLOT_COUNT).map(|_| SlotRecord::empty()).collect(),
            slot_ctx: HashMap::new(),
            clock_hand: 0,
            fns: HashMap::new(),
            stats: RuntimeStats::default(),
        }
    }

    fn caps(&mut self) -> u32 {
        let c = (self.bridge.caps)();
        self.stats.caps = c;
        c
    }

    /// 记一次解释器路由（可选已知 proc 记录）。
    fn note_interp(&mut self, key: Option<BcKey>) {
        if let Some(key) = key {
            if let Some(rec) = self.fns.get_mut(&key) {
                rec.profile.record_interp();
            }
        }
        self.stats.interp_calls = self.stats.interp_calls.saturating_add(1);
    }

    /// 拒绝 proc 编译并记一次解释器路由。
    fn reject_proc(&mut self, key: BcKey) {
        if let Some(rec) = self.fns.get_mut(&key) {
            rec.rejected = true;
        }
        self.note_interp(Some(key));
    }

    fn available(&mut self) -> bool {
        (self.caps() & CAP_AVAILABLE) != 0
    }

    /// Allocate a stub slot using a clock (second-chance) eviction sweep.
    /// Pinned (shared prelude) slots are only taken as a last resort.
    fn alloc_slot(&mut self) -> usize {
        for pinned_pass in [false, true] {
            for _ in 0..(SLOT_COUNT * 2) {
                let idx = self.clock_hand;
                self.clock_hand = (self.clock_hand + 1) % SLOT_COUNT;
                if !self.slots[idx].in_use {
                    return idx;
                }
                if self.slots[idx].pinned != pinned_pass {
                    continue;
                }
                if self.slots[idx].ref_bit {
                    self.slots[idx].ref_bit = false;
                } else {
                    self.evict_slot(idx);
                    return idx;
                }
            }
        }
        let idx = self.clock_hand;
        self.evict_slot(idx);
        idx
    }

    fn evict_slot(&mut self, slot: usize) {
        if !self.slots[slot].in_use {
            return;
        }
        let owners = std::mem::take(&mut self.slots[slot].owners);
        for key in owners {
            if let Some(rec) = self.fns.get_mut(&key) {
                if rec.binding.as_ref().is_some_and(|b| b.slot == slot) {
                    rec.binding = None;
                }
            }
        }
        (self.bridge.free)(slot_table_index(slot));
        let was_pinned = self.slots[slot].pinned;
        self.slots[slot] = SlotRecord::empty();
        TRAMPOLINE.with(|t| t.borrow_mut()[slot] = false);
        self.stats.active_slots = self.stats.active_slots.saturating_sub(1);
        self.stats.evictions = self.stats.evictions.saturating_add(1);
        // A pinned (prelude) slot died: its snapshot is stale — re-precompile lazily.
        if was_pinned {
            STD_LIB.with(|s| {
                if let Some(a) = s.borrow_mut().as_ref() {
                    if a.slot == slot {
                        *s.borrow_mut() = None;
                    }
                }
            });
        }
    }

    fn retire_bytecode(&mut self, ptr: usize) {
        let mut drop_keys = Vec::new();
        for (&k, rec) in &self.fns {
            if k.0 == ptr {
                drop_keys.push((k, rec.binding.as_ref().map(|b| b.slot)));
            }
        }
        for (k, slot_opt) in drop_keys {
            self.fns.remove(&k);
            if let Some(slot) = slot_opt {
                if self.slots[slot].in_use && !self.slots[slot].pinned {
                    self.slots[slot].owners.retain(|o| *o != k);
                    if self.slots[slot].owners.is_empty() {
                        self.evict_slot(slot);
                    }
                }
                // Pinned (prelude) slots keep their module: other interps'
                // fingerprint bindings still reference it.
            }
        }
    }

    fn install_bundle(
        &mut self,
        bundle: &WasmBundle,
        owners: Vec<BcKey>,
        pinned: bool,
    ) -> Result<(usize, u32), String> {
        if !self.available() {
            return Err("host JIT unavailable (caps == 0)".into());
        }
        let slot = self.alloc_slot();
        let table_idx = slot_table_index(slot);
        let rc = (self.bridge.compile)(
            bundle.bytes.as_ptr(),
            bundle.bytes.len(),
            table_idx,
            FLAG_WARM,
        );
        if rc != 0 {
            self.stats.compile_failures = self.stats.compile_failures.saturating_add(1);
            return Err(format!("host jit_compile failed (rc={rc})"));
        }
        self.slots[slot] = SlotRecord {
            in_use: true,
            ref_bit: true,
            owners,
            pinned,
        };
        self.stats.active_slots += 1;
        self.stats.total_bytes = self
            .stats
            .total_bytes
            .saturating_add(bundle.bytes.len() as u64);
        match bundle.kind {
            UnitKind::Fn => self.stats.compiled_fns += 1,
            UnitKind::Module => self.stats.compiled_modules += 1,
            UnitKind::App => self.stats.compiled_apps += 1,
        }
        // Capability probe: call the slot with the probe entry. A patched
        // slot returns `code::ERROR` (the dispatcher's negative guard); an
        // unpatched stub returns its distinct negative sentinel — the host
        // could not patch this guest's function table (e.g. wasm-bindgen
        // glue strips the export) and calls go through the JS trampoline.
        let probe = (STUB_POOL[slot])(PROBE_ENTRY);
        let tramp = probe < 0;
        TRAMPOLINE.with(|t| t.borrow_mut()[slot] = tramp);
        Ok((slot, table_idx))
    }
}

thread_local! {
    static RUNTIME: RefCell<WasmJitRuntime> = RefCell::new(WasmJitRuntime::new());
    /// Process-wide prelude snapshot (compile once, fingerprint-bind everywhere).
    static STD_LIB: RefCell<Option<StdlibAot>> = const { RefCell::new(None) };
    /// Negative cache: prelude emission is deterministic — never retry in-process.
    static STD_LIB_FAILED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Register the host JIT bridge (`rtcl-wasm` JS host or `rtcl-wasi` WASI host)
/// and install the Wasm-only `rtcl-vm` proc-body / retire / teardown hooks.
///
/// On non-Wasm native builds, `rtcl-vm` ignores proc-body hook registration so
/// native embeds remain strictly on the interpreter failsafe path.
pub fn install(bridge: HostBridge) {
    with_rt(|rt| {
        rt.bridge = bridge;
        let _ = rt.caps();
    });
    rtcl_vm::interp::set_proc_body_executor(Some(exec_proc_body));
    rtcl_vm::interp::set_bytecode_retire_hook(Some(retire_bytecode));
    rtcl_vm::interp::set_interp_teardown_hook(Some(teardown_interp));
}

/// Update routing mode (`Auto`, `ForceInterpret`, `ForceWasm`).
pub fn set_mode(mode: JitMode) {
    with_rt(|rt| {
        rt.mode = mode;
        rt.stats.mode = mode;
    });
}

/// Read current routing mode.
pub fn mode() -> JitMode {
    with_rt(|rt| rt.mode)
}

/// Read aggregate runtime JIT statistics.
pub fn stats() -> RuntimeStats {
    let stdlib_procs = STD_LIB.with(|s| s.borrow().as_ref().map(|a| a.by_name.len()).unwrap_or(0));
    with_rt(|rt| {
        let _ = rt.caps();
        rt.stats.stdlib_procs = stdlib_procs;
        rt.stats.clone()
    })
}

fn retire_bytecode(code: *const ByteCode) {
    with_rt(|rt| rt.retire_bytecode(code as usize));
}

fn teardown_interp(interp: *mut Interp) {
    // Targeted cleanup: drop exactly the dying interp's fn records. Shared
    // slots (pinned prelude module, other live interps' user bundles) survive;
    // per-ByteCode retirement already ran through the retire hook.
    let dying = interp as usize;
    RUNTIME.with(|rt| {
        let mut rt = rt.borrow_mut();
        let drop_keys: Vec<BcKey> = rt
            .fns
            .iter()
            .filter(|(_, rec)| rec.owner_interp == dying)
            .map(|(k, _)| *k)
            .collect();
        for k in drop_keys {
            if let Some(rec) = rt.fns.remove(&k) {
                if let Some(b) = rec.binding {
                    if rt.slots[b.slot].in_use && !rt.slots[b.slot].pinned {
                        rt.slots[b.slot].owners.retain(|o| *o != k);
                        if rt.slots[b.slot].owners.is_empty() {
                            rt.evict_slot(b.slot);
                        }
                    }
                }
            }
        }
    });
}

/// C2a 帧协议（直连臂）：按 (表槽, 成员 entry_id) 解析被调单元 ctx，
/// 以 `interp_addr`（当前栈顶帧的 interp）推入新帧。SCRATCH 实参句柄
/// 的跨帧转挂由发射端随后在帧内完成（调用方帧在 push 前为栈顶——
/// 转挂走 [帧顶=被调] 的 value_of→tag，需调用方 arena……故这里把
/// 转挂所需的调用方句柄表一并交给帧协议：frame_enter 在 push 前先
/// 在调用方帧上完成 SCRATCH 的重标——实现见 wasm_abi::abi_frame_enter
/// 的调用序列）。
/// C2b2：帧 ctx（frame_enter 的解析产物）——模板 + fast 槽名表
///（槽 → 局部名；handler 帧感知局部路由的键）+ 形参数。
pub(crate) struct FrameCtx {
    pub tpl: Rc<crate::wasm_abi::SessionTemplate>,
    /// fast 槽下标 → 局部名（params 先、locals 后 = locals() 表序；
    /// 非 fast 单元为空表）。
    pub fast_slot_names: Rc<Vec<String>>,
    pub nparams: u32,
}

pub(crate) fn jit_frame_ctx_tpl(slot: usize, entry_id: i32) -> Result<Rc<FrameCtx>, ()> {
    RUNTIME.with(|rt_cell| {
        let rt = rt_cell.borrow_mut();
        rt.slot_ctx
            .get(&slot)
            .and_then(|m| m.get(&entry_id))
            .map(Rc::clone)
            .ok_or(())
    })
}

/// entry 的 exit-drain 键表：统一表开启时经 RemapOff 映到统一池（与
/// 发射端 name_handle 同口径）；否则原池相对索引。
fn entry_l2_consts(entry: &bundle::CompiledEntry) -> Rc<[u32]> {
    match entry.remap {
        Some(o) => Rc::from(
            entry
                .l2
                .vars
                .iter()
                .map(|v| o.map_const(v.const_idx))
                .collect::<Vec<_>>(),
        ),
        None => entry.l2.vars.iter().map(|v| v.const_idx).collect(),
    }
}

fn emit_config_for_wasm_host() -> EmitConfig {
    EmitConfig {
        mem_base: wasm_abi::jit_mem_base(),
        import_memory: true,
        // 方案 C1：wasm-in-wasm 轨宿主交互走 funs 表直调（零 JS 跳）。
        handler_table: true,
        ..EmitConfig::default()
    }
}

fn with_rt<R>(f: impl FnOnce(&mut WasmJitRuntime) -> R) -> R {
    RUNTIME.with(|rt_cell| f(&mut rt_cell.borrow_mut()))
}

fn bc_key(bc: &Rc<ByteCode>) -> BcKey {
    (Rc::as_ptr(bc) as usize, bc.epoch, bc.serial)
}

fn namespace_of(proc_name: &str) -> Option<String> {
    let trimmed = proc_name.trim_start_matches("::");
    let pos = trimmed.rfind("::")?;
    Some(format!("::{}", &trimmed[..pos]))
}

// ── Proc-body execution hook (dual-version CostOracle routing) ──────────────

fn exec_proc_body(interp: &mut Interp, code: &Rc<ByteCode>) -> Option<rtcl_core::Result<Value>> {
    if code.epoch != interp.tier1_epoch() {
        return None;
    }
    let key: BcKey = (Rc::as_ptr(code) as usize, code.epoch, code.serial);
    enum Action {
        Interp,
        Run(RunTarget),
        Compile {
            proc_name: Option<String>,
            ns: Option<String>,
        },
    }

    let action = with_rt(|rt| {
        let caps = rt.caps();
        if (caps & CAP_AVAILABLE) == 0 || rt.mode == JitMode::ForceInterpret {
            rt.note_interp(Some(key));
            return Action::Interp;
        }
        let eager = (caps & CAP_EAGER) != 0;
        rt.ensure_fn_record(key, interp, code);
        let (mode, oracle) = (rt.mode, rt.oracle);
        #[allow(unsafe_code)]
        let fast_depth: i32 = unsafe {
            core::ptr::read_unaligned(
                (crate::wasm_abi::jit_mem_base() + abi::cache::FAST_DEPTH_MIRROR) as *const i32,
            )
        };
        let depth_route = fast_depth >= crate::pass::assemble::DIRECT_DEPTH_LIMIT;
        let (compile_now, tier, proc_name, ns) = {
            let rec = rt.fns.get_mut(&key).unwrap();
            if rec.rejected {
                rt.note_interp(Some(key));
                return Action::Interp;
            }
            let has_wasm = rec.binding.is_some();
            let est = oracle.evaluate(&rec.features, &rec.profile, has_wasm, mode, eager);
            let fast_binding = rec.binding.as_ref().is_some_and(|b| b.fast_nparams > 0);
            if depth_route && fast_binding {
                rt.note_interp(Some(key));
                return Action::Interp;
            }
            (
                est.should_compile && !has_wasm,
                est.recommended_tier,
                rec.name.clone(),
                rec.namespace.clone(),
            )
        };
        if compile_now {
            return Action::Compile { proc_name, ns };
        }
        if tier == ExecTier::CallWasm {
            if let Some(target) = rt.run_target(key) {
                return Action::Run(target);
            }
        }
        rt.note_interp(Some(key));
        Action::Interp
    });

    let target = match action {
        Action::Interp => return None,
        Action::Run(t) => t,
        Action::Compile { proc_name, ns } => {
            ensure_stdlib(interp);
            let promoted = ns.as_deref().is_some_and(|ns_name| {
                let should_promote = RUNTIME.with(|rt_cell| {
                    let rt = rt_cell.borrow();
                    let hot_in_ns = rt
                        .fns
                        .values()
                        .filter(|r| r.namespace.as_deref() == Some(ns_name) && r.profile.calls >= 1)
                        .count();
                    let edges: usize = rt
                        .fns
                        .values()
                        .filter(|r| r.namespace.as_deref() == Some(ns_name))
                        .map(|r| r.features.call_ops as usize)
                        .sum();
                    rt.oracle.should_promote_module(hot_in_ns, edges)
                });
                should_promote && compile_module_in_interp(interp, ns_name).is_ok()
            });
            if !promoted && !stdlib_try_bind(interp, code, key, proc_name.as_deref()) {
                let pname = proc_name.as_deref().unwrap_or("anon");
                let cfg = emit_config_for_wasm_host();
                let Ok(mut b) = bundle::compile_fn(pname, code, &cfg) else {
                    with_rt(|rt| rt.reject_proc(key));
                    return None;
                };
                let entry = b.entries.remove(0);
                let install_res = with_rt(|rt| {
                    let (slot, _) = rt.install_bundle(&b, vec![key], false)?;
                    let mut parts = entry_parts(&entry, Some(b.bytes.len() as u32));
                    parts.features.fast_eligible = entry.fast.is_some();
                    bind_entry(
                        rt,
                        key,
                        proc_name.as_deref().unwrap_or(pname),
                        slot,
                        entry.id as i32,
                        UnitKind::Fn,
                        parts,
                        interp as *mut Interp as usize,
                    );
                    Ok::<(), String>(())
                });
                if install_res.is_err() {
                    with_rt(|rt| rt.reject_proc(key));
                    return None;
                }
            }
            match with_rt(|rt| rt.run_target(key)) {
                Some(t) => t,
                None => {
                    with_rt(|rt| {
                        rt.stats.interp_calls = rt.stats.interp_calls.saturating_add(1);
                    });
                    return None;
                }
            }
        }
    };

    let mut session = WasmSession::new(interp as *mut Interp, Rc::clone(&target.tpl));
    session.slot = target.slot;
    session.has_interp_frame = true;
    let mut guard = SessionGuard::push(session);
    let (rc, outcome);
    if let Some((fast_entry, nparams, param_names)) = target.fast {
        if let Err(e) = guard.marshal_fast_argv(&param_names, nparams) {
            let _ = guard.finish();
            RUNTIME.with(|rt_cell| {
                if let Some(rec) = rt_cell.borrow_mut().fns.get_mut(&key) {
                    rec.profile.record_interp();
                }
            });
            return Some(Err(e));
        }
        let scratch = (crate::wasm_abi::jit_mem_base() + abi::cache::SCRATCH) as i32;
        let slot_idx = slot_table_index(target.slot) as i32;
        match crate::wasm_abi::fast_invoke(fast_entry, slot_idx, nparams as i32 + 1, scratch) {
            Some(val) => {
                rc = crate::wasm_abi::SessionGuard::fast_rc();
                outcome = guard.finish_fast(val);
            }
            None => {
                rc = code::STALE;
                outcome = guard.finish();
            }
        }
    } else {
        rc = call_compiled(target.slot, target.entry_idx);
        if let Some(l2c) = &target.l2_consts {
            guard.drain_var_cache(l2c);
        }
        outcome = guard.finish();
    }

    if rc < 0 || rc == code::STALE {
        with_rt(|rt| rt.note_interp(Some(key)));
        return None;
    }

    with_rt(|rt| {
        rt.stats.wasm_calls = rt.stats.wasm_calls.saturating_add(1);
        let (mode, oracle) = (rt.mode, rt.oracle);
        let mut demoted = false;
        if let Some(rec) = rt.fns.get_mut(&key) {
            rec.profile.record_wasm(
                outcome.guard_fallbacks,
                outcome.host_bounces,
                outcome.backedges,
            );
            if mode == JitMode::Auto && outcome.guard_fallbacks > 0 {
                let est = oracle.evaluate(&rec.features, &rec.profile, true, mode, false);
                if est.recommended_tier == ExecTier::Interpret {
                    rec.profile.record_demotion(oracle.weights.demote_cooldown);
                    demoted = true;
                }
            }
        }
        if demoted {
            rt.stats.demotions = rt.stats.demotions.saturating_add(1);
        }
    });
    Some(decode_outcome(rc, outcome))
}

fn decode_outcome(rc: i32, outcome: wasm_abi::SessionOutcome) -> rtcl_core::Result<Value> {
    match rc {
        code::OK => Ok(outcome.result.unwrap_or_else(Value::empty)),
        code::RETURN => Ok(outcome.result.unwrap_or_else(Value::empty)),
        code::BREAK => Err(outcome.pending.unwrap_or_else(Error::brk)),
        code::CONTINUE => Err(outcome.pending.unwrap_or_else(Error::cont)),
        code::EXIT => Err(outcome
            .pending
            .unwrap_or_else(|| Error::exit(outcome.pending_exit))),
        _ => Err(outcome
            .pending
            .unwrap_or_else(|| Error::Msg("jit execution error".into()))),
    }
}

// ── Explicit `fn | module | app` compilation & introspection APIs ───────────

/// Explicitly compile a single named Tcl `proc` into an independent `.wasm`
/// module and bind it into the guest slot pool (if host JIT is available).
pub fn compile_fn_in_interp(interp: &mut Interp, name: &str) -> Result<CompileSummary, String> {
    let code = interp
        .jit_proc_code(name)
        .ok_or_else(|| format!("proc '{name}' not found or not JIT-eligible"))?;
    let key = bc_key(&code);
    let cfg = emit_config_for_wasm_host();
    let mut b = bundle::compile_fn(name, &code, &cfg).map_err(|e| e.to_string())?;
    let entry = b.entries.remove(0);
    let (slot, table_idx) = with_rt(|rt| {
        if !rt.available() {
            return Ok((None, None));
        }
        let (s, tidx) = rt.install_bundle(&b, vec![key], false)?;
        let parts = entry_parts(&entry, None);
        bind_entry(
            rt,
            key,
            name,
            s,
            entry.id as i32,
            UnitKind::Fn,
            parts,
            interp as *mut Interp as usize,
        );
        Ok::<_, String>((Some(s), Some(tidx)))
    })?;
    Ok(CompileSummary {
        kind: UnitKind::Fn,
        name: name.to_string(),
        slot,
        table_idx,
        compiled_entries: 1,
        skipped_entries: b.skipped.len(),
        bytes: b.bytes.len(),
        manifest: b.manifest,
    })
}

/// Explicitly compile all eligible procs in a Tcl namespace into **one**
/// independent `Module` `.wasm` binary and bind every member proc to its
/// entry inside that shared slot.
pub fn compile_module_in_interp(
    interp: &mut Interp,
    namespace: &str,
) -> Result<CompileSummary, String> {
    let procs = interp.jit_namespace_procs(namespace);
    if procs.is_empty() {
        return Err(format!("namespace '{namespace}' has no compilable procs"));
    }
    let members: Vec<BundleMember> = procs
        .iter()
        .map(|(n, bc)| BundleMember {
            name: n.clone(),
            code: (**bc).clone(),
        })
        .collect();
    let cfg = emit_config_for_wasm_host();
    let b = bundle::compile_module(namespace, &members, &cfg).map_err(|e| e.to_string())?;
    let code_by_name: HashMap<&str, &Rc<ByteCode>> =
        procs.iter().map(|(n, bc)| (n.as_str(), bc)).collect();
    let owners: Vec<BcKey> = b
        .entries
        .iter()
        .filter_map(|e| code_by_name.get(e.name.as_str()).map(|bc| bc_key(bc)))
        .collect();
    let (compiled_entries, skipped_entries) = (b.entries.len(), b.skipped.len());
    let (bytes_len, manifest) = (b.bytes.len(), b.manifest.clone());
    let (slot, table_idx) = with_rt(|rt| {
        if !rt.available() {
            return Ok((None, None));
        }
        let (s, tidx) = rt.install_bundle(&b, owners, false)?;
        let owner = interp as *mut Interp as usize;
        for entry in &b.entries {
            if let Some(bc) = code_by_name.get(entry.name.as_str()) {
                bind_entry(
                    rt,
                    bc_key(bc),
                    &entry.name,
                    s,
                    entry.id as i32,
                    UnitKind::Module,
                    entry_parts(entry, None),
                    owner,
                );
            }
        }
        Ok::<_, String>((Some(s), Some(tidx)))
    })?;
    Ok(CompileSummary {
        kind: UnitKind::Module,
        name: namespace.to_string(),
        slot,
        table_idx,
        compiled_entries,
        skipped_entries,
        bytes: bytes_len,
        manifest,
    })
}

/// Explicitly compile a complete Tcl application script (top-level + static
/// procs) into **one** independent `App` `.wasm` module and execute its
/// top-level entry directly on the Wasm slot (or fall back to `interp.eval`
/// when host JIT is unavailable).
pub fn compile_and_run_app(
    interp: &mut Interp,
    app_name: &str,
    script: &str,
) -> Result<(CompileSummary, Value), String> {
    let unit = ScriptUnit::parse(script).map_err(|e| format!("parse: {e:?}"))?;
    let top_bc = Compiler::compile_unit(Rc::clone(&unit.source), &unit.commands, false).unfused();
    let members = extract_static_procs(script, "")?;
    let cfg = emit_config_for_wasm_host();
    let b = bundle::compile_app(app_name, &top_bc, &members, &cfg).map_err(|e| e.to_string())?;
    let (compiled_entries, skipped_entries) = (b.entries.len(), b.skipped.len());
    let (bytes_len, manifest) = (b.bytes.len(), b.manifest.clone());
    let Some((ref u, ref l2, _)) = b.top else {
        return Err("app has no top-level unit".into());
    };
    let top_tpl = Rc::new(crate::wasm_abi::SessionTemplate::new(
        u,
        l2.fails.clone().into(),
        abi::REFUEL_CHUNK,
    ));
    let top_l2_consts: Vec<u32> = l2.vars.iter().map(|v| v.const_idx).collect();
    let installed = with_rt(|rt| {
        if rt.available() {
            rt.install_bundle(&b, Vec::new(), false).map(Some)
        } else {
            Ok(None)
        }
    })?;
    let val = if let Some((slot, _tidx)) = installed {
        let mut session = WasmSession::new(interp as *mut Interp, Rc::clone(&top_tpl));
        session.slot = slot;
        session.has_interp_frame = true;
        let mut guard = SessionGuard::push(session);
        let rc = call_compiled(slot, -1);
        guard.drain_var_cache(&top_l2_consts);
        let outcome = guard.finish();
        if rc < 0 || rc == code::STALE {
            interp.eval(script).map_err(|e| e.to_string())?
        } else {
            RUNTIME.with(|rt_cell| {
                rt_cell.borrow_mut().stats.wasm_calls += 1;
            });
            decode_outcome(rc, outcome).map_err(|e| e.to_string())?
        }
    } else {
        interp.eval(script).map_err(|e| e.to_string())?
    };
    Ok((
        CompileSummary {
            kind: UnitKind::App,
            name: app_name.to_string(),
            slot: installed.map(|(s, _)| s),
            table_idx: installed.map(|(_, t)| t),
            compiled_entries,
            skipped_entries,
            bytes: bytes_len,
            manifest,
        },
        val,
    ))
}

/// Inspect the cost model's current analysis & runtime profile for a named proc.
pub fn cost_report_for_proc(interp: &mut Interp, name: &str) -> Result<String, String> {
    let code = interp
        .jit_proc_code(name)
        .ok_or_else(|| format!("proc '{name}' not found"))?;
    let key: BcKey = (Rc::as_ptr(&code) as usize, code.epoch, code.serial);

    let (est, prof, compiled, unit_kind) = RUNTIME.with(|rt_cell| {
        let rt = rt_cell.borrow();
        let eager = (rt.stats.caps & CAP_EAGER) != 0;
        if let Some(rec) = rt.fns.get(&key) {
            let has_wasm = rec.binding.is_some();
            let est = rt
                .oracle
                .evaluate(&rec.features, &rec.profile, has_wasm, rt.mode, eager);
            let uk = rec
                .binding
                .as_ref()
                .map(|b| b.unit_kind.as_str())
                .unwrap_or("none");
            (est, rec.profile.clone(), has_wasm, uk)
        } else {
            let feat = FnFeatures::analyze(&code, Some(name), &[], true, None);
            let prof = RuntimeProfile::default();
            let est = rt.oracle.evaluate(&feat, &prof, false, rt.mode, eager);
            (est, prof, false, "none")
        }
    });

    let tier = match est.recommended_tier {
        ExecTier::CallWasm => "wasm",
        ExecTier::Interpret => "interp",
    };
    Ok(format!(
        "proc {} interp_cost {} wasm_cost {} compile_cost {} saving {} break_even {} \
         tier {} should_compile {} reason {} compiled {} unit {} calls {} wasm_calls {} \
         interp_calls {} guard_fallbacks {} demotions {}",
        name,
        est.interp_cost,
        est.wasm_cost,
        est.compile_cost,
        est.saving_per_call,
        est.break_even_calls,
        tier,
        if est.should_compile { 1 } else { 0 },
        est.reason,
        if compiled { 1 } else { 0 },
        unit_kind,
        prof.calls,
        prof.wasm_calls,
        prof.interp_calls,
        prof.guard_fallbacks,
        prof.demotions,
    ))
}

/// 编译产物 → binding 原料（Rc 共享，跨调用复用）。
#[derive(Clone)]
struct EntryParts {
    unfused: Rc<ByteCode>,
    fails: Rc<[crate::ir::FailInfo]>,
    l2_consts: Rc<[u32]>,
    features: FnFeatures,
    fast_nparams: u32,
}

fn entry_parts(entry: &bundle::CompiledEntry, wasm_bytes: Option<u32>) -> EntryParts {
    let mut features = entry.features.clone();
    if let Some(n) = wasm_bytes {
        features.wasm_bytes = n;
    }
    EntryParts {
        unfused: Rc::new(entry.unfused.clone()),
        fails: entry.l2.fails.clone().into(),
        l2_consts: entry_l2_consts(entry),
        features,
        fast_nparams: entry.fast.as_ref().map(|m| m.nparams as u32).unwrap_or(0),
    }
}

fn stdlib_parts(e: &StdlibEntry) -> EntryParts {
    EntryParts {
        unfused: Rc::clone(&e.unfused),
        fails: Rc::clone(&e.fails),
        l2_consts: Rc::clone(&e.l2_consts),
        features: e.features.clone(),
        fast_nparams: 0,
    }
}

fn bind_entry(
    rt: &mut WasmJitRuntime,
    key: BcKey,
    name: &str,
    slot: usize,
    entry_idx: i32,
    unit_kind: UnitKind,
    parts: EntryParts,
    owner_interp: usize,
) {
    let EntryParts {
        unfused,
        fails,
        l2_consts,
        features,
        fast_nparams,
    } = parts;
    let param_names: Rc<Vec<String>> = if fast_nparams > 0 {
        Rc::new(
            unfused
                .locals()
                .iter()
                .take(fast_nparams as usize)
                .cloned()
                .collect(),
        )
    } else {
        Rc::new(Vec::new())
    };
    let tpl = Rc::new(crate::wasm_abi::SessionTemplate::new(
        &unfused,
        Rc::clone(&fails),
        abi::REFUEL_CHUNK,
    ));
    let fast_slot_names: Rc<Vec<String>> = Rc::new(unfused.locals().to_vec());
    let binding = CompiledBinding {
        slot,
        entry_idx,
        unit_kind,
        l2_consts,
        tpl: Rc::clone(&tpl),
        fast_nparams,
        param_names,
    };
    let fc = Rc::new(FrameCtx {
        tpl,
        fast_slot_names,
        nparams: fast_nparams,
    });
    rt.slot_ctx.entry(slot).or_default().insert(entry_idx, fc);
    let ns = namespace_of(name);
    if let Some(rec) = rt.fns.get_mut(&key) {
        rec.features = features;
        rec.binding = Some(binding);
        rec.rejected = false;
        rec.owner_interp = owner_interp;
    } else {
        rt.fns.insert(
            key,
            FnRecord {
                name: Some(name.to_string()),
                namespace: ns,
                features,
                profile: RuntimeProfile::default(),
                binding: Some(binding),
                rejected: false,
                owner_interp,
            },
        );
    }
}

// ── Prelude (stdlib) AOT snapshot: compile once per process ─────────────────

/// Snapshot all currently-defined global procs (at registration time = the
/// embedded stdlib prelude; at a later lazy trigger, any global procs defined
/// so far) into ONE shared `Module` bundle, install it into a pinned slot, and
/// eagerly bind the snapshotting interp's ByteCodes by key. Every later
/// `Interp` re-binds lazily by content fingerprint. Safe to call repeatedly:
/// negative-cached on failure, no-op after success.
pub fn ensure_stdlib(interp: &mut Interp) -> bool {
    let ready = STD_LIB.with(|s| s.borrow().is_some() || STD_LIB_FAILED.with(|f| f.get()));
    if ready {
        return STD_LIB.with(|s| s.borrow().is_some());
    }
    if !with_rt(|rt| rt.available()) {
        return false;
    }
    let members: Vec<BundleMember> = interp
        .jit_namespace_procs("")
        .into_iter()
        .map(|(n, bc)| BundleMember {
            name: n,
            code: (*bc).clone(),
        })
        .collect();
    if members.is_empty() {
        return false;
    }
    let cfg = emit_config_for_wasm_host();
    let ok = bundle::compile_module("::rtcl::prelude", &members, &cfg)
        .ok()
        .and_then(|b| {
            let install = with_rt(|rt| rt.install_bundle(&b, Vec::new(), true));
            let (slot, _) = install.ok()?;
            let mut aot = StdlibAot {
                slot,
                by_name: std::collections::HashMap::new(),
            };
            let owner = interp as *mut Interp as usize;
            for entry in b.entries {
                let Some(code) = interp.jit_proc_code(&entry.name) else {
                    continue;
                };
                let key: BcKey = (Rc::as_ptr(&code) as usize, code.epoch, code.serial);
                let parts = entry_parts(&entry, Some(b.bytes.len() as u32));
                RUNTIME.with(|rt_cell| {
                    bind_entry(
                        &mut rt_cell.borrow_mut(),
                        key,
                        &entry.name,
                        slot,
                        entry.id as i32,
                        UnitKind::Module,
                        parts.clone(),
                        owner,
                    );
                });
                aot.by_name.insert(
                    entry.name,
                    StdlibEntry {
                        key,
                        entry_idx: entry.id as i32,
                        unfused: parts.unfused,
                        fails: parts.fails,
                        l2_consts: parts.l2_consts,
                        features: parts.features,
                    },
                );
            }
            STD_LIB.with(|s| *s.borrow_mut() = Some(aot));
            RUNTIME.with(|rt_cell| {
                rt_cell.borrow_mut().stats.compiled_modules += 1;
            });
            Some(())
        })
        .is_some();
    if !ok {
        STD_LIB_FAILED.with(|f| f.set(true));
    }
    ok
}

/// Bind `key`/`name` to the shared prelude module when the runtime ByteCode
/// matches the snapshot (same interpreter key, or same ops+const fingerprint
/// for a re-parse in another `Interp`). Returns true when bound. The snapshot
/// itself is built by [`ensure_stdlib`] (registration-time eager, or first
/// compile trigger).
fn stdlib_try_bind(interp: &Interp, code: &Rc<ByteCode>, key: BcKey, name: Option<&str>) -> bool {
    let Some(name) = name else { return false };
    let hit = STD_LIB.with(|s| {
        let s = s.borrow();
        let a = s.as_ref()?;
        let e = a.by_name.get(name)?;
        if e.key != key {
            let unfused = code.unfused();
            if unfused.ops() != e.unfused.ops() || unfused.constants() != e.unfused.constants() {
                return None;
            }
        }
        Some((a.slot, e.entry_idx, stdlib_parts(e)))
    });
    let Some((slot, entry_idx, parts)) = hit else {
        return false;
    };
    let owner = interp as *const Interp as usize;
    with_rt(|rt| {
        if !rt.slots[slot].in_use {
            return false;
        }
        rt.slots[slot].ref_bit = true;
        bind_entry(
            rt,
            key,
            name,
            slot,
            entry_idx,
            UnitKind::Module,
            parts,
            owner,
        );
        true
    })
}

fn qualified_name(prefix: &str, name: &str) -> String {
    if name.starts_with("::") || prefix.is_empty() {
        name.to_string()
    } else {
        format!(
            "::{}::{}",
            prefix.trim_matches(':'),
            name.trim_start_matches(':')
        )
    }
}

fn extract_static_procs(script: &str, ns_prefix: &str) -> Result<Vec<BundleMember>, String> {
    let unit = ScriptUnit::parse(script).map_err(|e| format!("parse: {e:?}"))?;
    let mut out = Vec::new();
    for cmd in &unit.commands {
        let Some(Word::Literal(head)) = cmd.words.first() else {
            continue;
        };
        if head == "proc" && cmd.words.len() >= 4 {
            let (
                Some(Word::Literal(raw_name)),
                Some(Word::Literal(param_src)),
                Some(Word::Literal(body_src)),
            ) = (
                cmd.words.get(1),
                cmd.words.get(2),
                cmd.words.get(cmd.words.len() - 1),
            )
            else {
                continue;
            };
            let fq = qualified_name(ns_prefix, raw_name);
            let params: Vec<&str> = param_src.split_whitespace().collect();
            let body_unit =
                ScriptUnit::parse(body_src).map_err(|e| format!("parse {fq}: {e:?}"))?;
            let bc = Compiler::compile_unit_locals(
                Rc::clone(&body_unit.source),
                &body_unit.commands,
                &params,
            )
            .unfused();
            out.push(BundleMember { name: fq, code: bc });
        } else if head == "namespace" && cmd.words.len() >= 4 {
            if let (
                Some(Word::Literal(sub)),
                Some(Word::Literal(ns)),
                Some(Word::Literal(body_src)),
            ) = (cmd.words.get(1), cmd.words.get(2), cmd.words.get(3))
            {
                if sub == "eval" {
                    let child = qualified_name(ns_prefix, ns);
                    out.extend(extract_static_procs(body_src, &child)?);
                }
            }
        }
    }
    Ok(out)
}

// ── Tcl `::rtcl::jit` introspection & explicit compile command ──────────────

/// Register the `::rtcl::jit` Tcl command on `interp` (Wasm JIT builds).
///
/// Subcommands:
/// - `::rtcl::jit compile fn <procName>`
/// - `::rtcl::jit compile module <namespace>`
/// - `::rtcl::jit compile app <script> ?name?`
/// - `::rtcl::jit cost <procName>`
/// - `::rtcl::jit stats`
/// - `::rtcl::jit mode ?auto|interp|wasm?`
pub fn register_jit_command(interp: &mut Interp) {
    // Eager prelude snapshot: at registration time (right after Interp::new)
    // the global namespace holds exactly the embedded stdlib procs — one
    // shared wasm module for the whole process, fingerprint-bound per interp.
    let _ = ensure_stdlib(interp);
    interp.register_command("::rtcl::jit", cmd_rtcl_jit);
}

fn cmd_rtcl_jit(interp: &mut Interp, args: &[Value]) -> rtcl_core::Result<Value> {
    let sub = args.get(1).map(|v| v.as_str()).unwrap_or("");
    match sub {
        "compile" => {
            let kind = args.get(2).map(|v| v.as_str()).unwrap_or("");
            let target = args.get(3).map(|v| v.as_str()).unwrap_or("");
            if target.is_empty() {
                return Err(Error::Msg(
                    "usage: ::rtcl::jit compile fn|module|app <target>".into(),
                ));
            }
            match kind {
                "fn" => {
                    let sum = compile_fn_in_interp(interp, target).map_err(Error::Msg)?;
                    Ok(Value::from_str(&summary_line(&sum)))
                }
                "module" => {
                    let sum = compile_module_in_interp(interp, target).map_err(Error::Msg)?;
                    Ok(Value::from_str(&summary_line(&sum)))
                }
                "app" => {
                    let app_name = args.get(4).map(|v| v.as_str()).unwrap_or("app");
                    let (_sum, val) =
                        compile_and_run_app(interp, app_name, target).map_err(Error::Msg)?;
                    Ok(val)
                }
                _ => Err(Error::Msg(format!(
                    "unknown compile unit '{kind}': expected fn, module, or app"
                ))),
            }
        }
        "cost" => {
            let target = args.get(2).map(|v| v.as_str()).unwrap_or("");
            if target.is_empty() {
                return Err(Error::Msg("usage: ::rtcl::jit cost <procName>".into()));
            }
            let report = cost_report_for_proc(interp, target).map_err(Error::Msg)?;
            Ok(Value::from_str(&report))
        }
        "stats" => {
            let st = stats();
            Ok(Value::from_str(&stats_line(&st)))
        }
        "tail" => {
            // C2d 尾调用运行时开关（wasm 轨唯一开启途径）
            match args.get(2).map(|v| v.as_str()) {
                Some("on") => crate::jit_tail_set(true),
                Some("off") => crate::jit_tail_set(false),
                other => {
                    return Err(Error::Msg(format!(
                        "unknown jit tail '{:?}': expected on or off",
                        other
                    )));
                }
            }
            Ok(Value::empty())
        }
        "mode" => {
            if let Some(m) = args.get(2) {
                let Some(parsed) = parse_mode_name(m.as_str()) else {
                    return Err(Error::Msg(format!(
                        "unknown jit mode '{}': expected auto, interp, or wasm",
                        m.as_str()
                    )));
                };
                set_mode(parsed);
            }
            Ok(Value::from_str(mode_name(mode())))
        }
        _ => Err(Error::Msg(
            "usage: ::rtcl::jit compile|cost|stats|mode ...".into(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stub_pool_entries_are_distinct_and_return_sentinels() {
        let mut seen = std::collections::HashSet::new();
        for i in 0..SLOT_COUNT {
            let r = call_slot(i, 0);
            assert_eq!(r, STUB_SENTINEL_BASE - i as i32);
            seen.insert(STUB_POOL[i] as usize);
        }
        assert_eq!(seen.len(), SLOT_COUNT, "every stub slot must be distinct");
    }

    #[test]
    fn noop_bridge_reports_unavailable_and_fails_safe() {
        let st = stats();
        assert_eq!(st.caps & CAP_AVAILABLE, 0);
    }
}
