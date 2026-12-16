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

// Explicit 128 distinct stub functions without external macro dependencies.
// Each stub returns a distinct negative sentinel via `black_box` so LLVM ICF /
// `wasm-opt` cannot fold them into the same `__indirect_function_table` entry.
macro_rules! gen_stubs {
    ($($name:ident = $id:literal),* $(,)?) => {
        $(
            #[inline(never)]
            extern "C" fn $name(_entry_idx: i32) -> i32 {
                core::hint::black_box(STUB_SENTINEL_BASE - $id)
            }
        )*
        static STUB_POOL: [extern "C" fn(i32) -> i32; SLOT_COUNT] = [
            $($name),*
        ];
    };
}

gen_stubs!(
    stub_0 = 0,
    stub_1 = 1,
    stub_2 = 2,
    stub_3 = 3,
    stub_4 = 4,
    stub_5 = 5,
    stub_6 = 6,
    stub_7 = 7,
    stub_8 = 8,
    stub_9 = 9,
    stub_10 = 10,
    stub_11 = 11,
    stub_12 = 12,
    stub_13 = 13,
    stub_14 = 14,
    stub_15 = 15,
    stub_16 = 16,
    stub_17 = 17,
    stub_18 = 18,
    stub_19 = 19,
    stub_20 = 20,
    stub_21 = 21,
    stub_22 = 22,
    stub_23 = 23,
    stub_24 = 24,
    stub_25 = 25,
    stub_26 = 26,
    stub_27 = 27,
    stub_28 = 28,
    stub_29 = 29,
    stub_30 = 30,
    stub_31 = 31,
    stub_32 = 32,
    stub_33 = 33,
    stub_34 = 34,
    stub_35 = 35,
    stub_36 = 36,
    stub_37 = 37,
    stub_38 = 38,
    stub_39 = 39,
    stub_40 = 40,
    stub_41 = 41,
    stub_42 = 42,
    stub_43 = 43,
    stub_44 = 44,
    stub_45 = 45,
    stub_46 = 46,
    stub_47 = 47,
    stub_48 = 48,
    stub_49 = 49,
    stub_50 = 50,
    stub_51 = 51,
    stub_52 = 52,
    stub_53 = 53,
    stub_54 = 54,
    stub_55 = 55,
    stub_56 = 56,
    stub_57 = 57,
    stub_58 = 58,
    stub_59 = 59,
    stub_60 = 60,
    stub_61 = 61,
    stub_62 = 62,
    stub_63 = 63,
    stub_64 = 64,
    stub_65 = 65,
    stub_66 = 66,
    stub_67 = 67,
    stub_68 = 68,
    stub_69 = 69,
    stub_70 = 70,
    stub_71 = 71,
    stub_72 = 72,
    stub_73 = 73,
    stub_74 = 74,
    stub_75 = 75,
    stub_76 = 76,
    stub_77 = 77,
    stub_78 = 78,
    stub_79 = 79,
    stub_80 = 80,
    stub_81 = 81,
    stub_82 = 82,
    stub_83 = 83,
    stub_84 = 84,
    stub_85 = 85,
    stub_86 = 86,
    stub_87 = 87,
    stub_88 = 88,
    stub_89 = 89,
    stub_90 = 90,
    stub_91 = 91,
    stub_92 = 92,
    stub_93 = 93,
    stub_94 = 94,
    stub_95 = 95,
    stub_96 = 96,
    stub_97 = 97,
    stub_98 = 98,
    stub_99 = 99,
    stub_100 = 100,
    stub_101 = 101,
    stub_102 = 102,
    stub_103 = 103,
    stub_104 = 104,
    stub_105 = 105,
    stub_106 = 106,
    stub_107 = 107,
    stub_108 = 108,
    stub_109 = 109,
    stub_110 = 110,
    stub_111 = 111,
    stub_112 = 112,
    stub_113 = 113,
    stub_114 = 114,
    stub_115 = 115,
    stub_116 = 116,
    stub_117 = 117,
    stub_118 = 118,
    stub_119 = 119,
    stub_120 = 120,
    stub_121 = 121,
    stub_122 = 122,
    stub_123 = 123,
    stub_124 = 124,
    stub_125 = 125,
    stub_126 = 126,
    stub_127 = 127,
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
    kind: UnitKind,
    name: String,
    bytes_len: usize,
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
            kind: UnitKind::Fn,
            name: String::new(),
            bytes_len: 0,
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
    unfused: Rc<ByteCode>,
    fails: Rc<[crate::ir::FailInfo]>,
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
    /// 快照 bundle 的共享模板（统一表口径；全体成员同一份）。
    tpl: Option<Rc<crate::wasm_abi::SessionTemplate>>,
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

impl WasmJitRuntime {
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
            kind: bundle.kind,
            name: bundle.name.clone(),
            bytes_len: bundle.bytes.len(),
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
    RUNTIME.with(|rt| {
        let mut rt = rt.borrow_mut();
        rt.bridge = bridge;
        let _ = rt.caps();
    });
    rtcl_vm::interp::set_proc_body_executor(Some(exec_proc_body));
    rtcl_vm::interp::set_bytecode_retire_hook(Some(retire_bytecode));
    rtcl_vm::interp::set_interp_teardown_hook(Some(teardown_interp));
}

/// Update routing mode (`Auto`, `ForceInterpret`, `ForceWasm`).
pub fn set_mode(mode: JitMode) {
    RUNTIME.with(|rt| {
        let mut rt = rt.borrow_mut();
        rt.mode = mode;
        rt.stats.mode = mode;
    });
}

/// Read current routing mode.
pub fn mode() -> JitMode {
    RUNTIME.with(|rt| rt.borrow().mode)
}

/// Read aggregate runtime JIT statistics.
pub fn stats() -> RuntimeStats {
    let stdlib_procs = STD_LIB.with(|s| s.borrow().as_ref().map(|a| a.by_name.len()).unwrap_or(0));
    RUNTIME.with(|rt| {
        let mut rt = rt.borrow_mut();
        let _ = rt.caps();
        rt.stats.stdlib_procs = stdlib_procs;
        rt.stats.clone()
    })
}

fn retire_bytecode(code: *const ByteCode) {
    RUNTIME.with(|rt| rt.borrow_mut().retire_bytecode(code as usize));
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

/// bundle 统一表 → 共享 SessionTemplate（跨成员直连；None = 未统一）。
fn bundle_shared_tpl(b: &bundle::WasmBundle) -> Option<Rc<crate::wasm_abi::SessionTemplate>> {
    b.unified.as_ref().map(|u| {
        Rc::new(crate::wasm_abi::SessionTemplate::from_unified(
            u,
            abi::REFUEL_CHUNK,
        ))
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

fn namespace_of(proc_name: &str) -> Option<String> {
    let trimmed = proc_name.trim_start_matches("::");
    let pos = trimmed.rfind("::")?;
    Some(format!("::{}", &trimmed[..pos]))
}

// ── Proc-body execution hook (dual-version CostOracle routing) ──────────────

fn exec_proc_body(interp: &mut Interp, code: &Rc<ByteCode>) -> Option<rtcl_core::Result<Value>> {
    // 1. Epoch & reentrancy sanity check.
    if code.epoch != interp.tier1_epoch() {
        return None;
    }

    let key: BcKey = (Rc::as_ptr(code) as usize, code.epoch, code.serial);

    // 2. Consult CostOracle & decide whether to compile and/or run Wasm vs Interp.
    enum Action {
        RunInterp,
        RunWasm {
            slot: usize,
            entry_idx: i32,
            tpl: Rc<crate::wasm_abi::SessionTemplate>,
            l2_consts: Rc<[u32]>,
        },
        /// fast-eligible binding：经宿主 invoke_fast 直进 wrapper
        ///（PARAMS 切片 + 多值返回），免 classic run 全链。
        RunFast {
            slot: usize,
            entry_idx: i32,
            tpl: Rc<crate::wasm_abi::SessionTemplate>,
            nparams: u32,
            param_names: Rc<Vec<String>>,
        },
        TryCompileThenMaybeRun {
            proc_name: Option<String>,
            ns: Option<String>,
        },
    }

    let action = RUNTIME.with(|rt_cell| {
        let mut rt = rt_cell.borrow_mut();
        let caps = rt.caps();
        if (caps & CAP_AVAILABLE) == 0 || rt.mode == JitMode::ForceInterpret {
            if let Some(rec) = rt.fns.get_mut(&key) {
                rec.profile.record_interp();
            }
            rt.stats.interp_calls = rt.stats.interp_calls.saturating_add(1);
            return Action::RunInterp;
        }
        let eager = (caps & CAP_EAGER) != 0;

        if !rt.fns.contains_key(&key) {
            let pname = interp.jit_proc_name_of(code);
            let ns = pname.as_deref().and_then(namespace_of);
            let features = FnFeatures::analyze(code, pname.as_deref(), &[], true, None);
            rt.fns.insert(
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

        let mode = rt.mode;
        let oracle = rt.oracle;
        // 深度镜像降档（在 rec 借用前读）：直连深度闸之上的嵌套层路由
        // interp——JS 边界每层 2 次往返的交替会打穿宿主 nested-eval 守卫
        //（rsum 150+ 实证）；一次降档后其余层纯 interp。
        #[allow(unsafe_code)]
        let fast_depth: i32 = unsafe {
            core::ptr::read_unaligned(
                (crate::wasm_abi::jit_mem_base() + abi::cache::FAST_DEPTH_MIRROR) as *const i32,
            )
        };
        let depth_route_interp = fast_depth >= crate::pass::assemble::DIRECT_DEPTH_LIMIT;
        let rec = rt.fns.get_mut(&key).unwrap();
        if rec.rejected {
            rec.profile.record_interp();
            rt.stats.interp_calls = rt.stats.interp_calls.saturating_add(1);
            return Action::RunInterp;
        }

        let has_wasm = rec.binding.is_some();
        let est = oracle.evaluate(&rec.features, &rec.profile, has_wasm, mode, eager);

        if est.should_compile && !has_wasm {
            return Action::TryCompileThenMaybeRun {
                proc_name: rec.name.clone(),
                ns: rec.namespace.clone(),
            };
        }

        // 深度镜像降档（rec 借用内判定、返回在 rt.slots 触碰前）：直连
        // 深度闸之上的嵌套层路由 interp——JS 边界每层 2 次往返的交替会
        // 打穿宿主 nested-eval 守卫（rsum 150+ 实证）；一次降档后其余
        // 层纯 interp（interp 递归上限照常给规范错误）。
        let fast_binding = rec
            .binding
            .as_ref()
            .map(|b| b.fast_nparams > 0)
            .unwrap_or(false);
        if depth_route_interp && fast_binding {
            rec.profile.record_interp();
            rt.stats.interp_calls = rt.stats.interp_calls.saturating_add(1);
            return Action::RunInterp;
        }

        match est.recommended_tier {
            ExecTier::CallWasm => {
                if let Some(b) = &rec.binding {
                    let slot = b.slot;
                    let entry_idx = b.entry_idx;
                    let tpl = Rc::clone(&b.tpl);
                    let l2_consts = Rc::clone(&b.l2_consts);
                    let param_names = Rc::clone(&b.param_names);
                    let fast = b.fast_nparams;
                    rt.slots[slot].ref_bit = true;
                    if fast > 0 {
                        Action::RunFast {
                            slot,
                            entry_idx,
                            tpl,
                            nparams: fast,
                            param_names,
                        }
                    } else {
                        Action::RunWasm {
                            slot,
                            entry_idx,
                            tpl,
                            l2_consts,
                        }
                    }
                } else {
                    rec.profile.record_interp();
                    rt.stats.interp_calls = rt.stats.interp_calls.saturating_add(1);
                    Action::RunInterp
                }
            }
            ExecTier::Interpret => {
                rec.profile.record_interp();
                rt.stats.interp_calls = rt.stats.interp_calls.saturating_add(1);
                Action::RunInterp
            }
        }
    });

    // 3. Perform synchronous compilation if CostOracle triggered tier-up.
    let run_target = match action {
        Action::RunInterp => return None,
        Action::RunWasm {
            slot,
            entry_idx,
            tpl,
            l2_consts,
        } => (slot, entry_idx, tpl, Some(l2_consts), None),
        Action::RunFast {
            slot,
            entry_idx,
            tpl,
            nparams,
            param_names,
        } => (
            slot,
            entry_idx,
            tpl,
            None,
            Some((entry_idx, nparams, param_names)),
        ),
        Action::TryCompileThenMaybeRun { proc_name, ns } => {
            // Build the shared prelude (stdlib) snapshot on the first compile
            // trigger — no-op when already built, host unavailable, or
            // negatively cached. `interp` is the only `&mut` here.
            ensure_stdlib(interp);

            // Check namespace-to-Module promotion (unkernel region growth analog).
            let promoted = if let Some(ref ns_name) = ns {
                let should_promote = RUNTIME.with(|rt_cell| {
                    let rt = rt_cell.borrow();
                    let hot_in_ns = rt
                        .fns
                        .values()
                        .filter(|r| {
                            r.namespace.as_deref() == Some(ns_name.as_str()) && r.profile.calls >= 1
                        })
                        .count();
                    let edges: usize = rt
                        .fns
                        .values()
                        .filter(|r| r.namespace.as_deref() == Some(ns_name.as_str()))
                        .map(|r| r.features.call_ops as usize)
                        .sum();
                    rt.oracle.should_promote_module(hot_in_ns, edges)
                });
                if should_promote {
                    compile_module_in_interp(interp, ns_name).is_ok()
                } else {
                    false
                }
            } else {
                false
            };

            if !promoted {
                // Prelude AOT first: fingerprint match binds into the shared
                // pinned module with zero per-proc compilation.
                if stdlib_try_bind(interp, code, key, proc_name.as_deref()) {
                    // fall through to the shared binding re-fetch below.
                } else {
                    let pname = proc_name.as_deref().unwrap_or("anon");
                    let cfg = emit_config_for_wasm_host();
                    match bundle::compile_fn(pname, code, &cfg) {
                        Ok(mut b) => {
                            let entry = b.entries.remove(0);
                            let install_res = RUNTIME.with(|rt_cell| {
                                let mut rt = rt_cell.borrow_mut();
                                let (slot, _) = rt.install_bundle(&b, vec![key], false)?;
                                let unfused_rc = Rc::new(entry.unfused.clone());
                                // 统一表（直连词柄）优先；回落 per-entry 原表。
                                let tpl = bundle_shared_tpl(&b).unwrap_or_else(|| {
                                    Rc::new(crate::wasm_abi::SessionTemplate::new(
                                        &unfused_rc,
                                        entry.l2.fails.clone().into(),
                                        abi::REFUEL_CHUNK,
                                    ))
                                });
                                let np = entry.fast.as_ref().map(|m| m.nparams as u32).unwrap_or(0);
                                let param_names: Rc<Vec<String>> = if np > 0 {
                                    Rc::new(
                                        unfused_rc
                                            .locals()
                                            .iter()
                                            .take(np as usize)
                                            .cloned()
                                            .collect(),
                                    )
                                } else {
                                    Rc::new(Vec::new())
                                };
                                // C2a：内联 binding 同样登记槽位 ctx
                                //（frame_enter 的 (slot, entry) 解析键——
                                // 漏登记则直连帧 ctx MISS 永远回落）。
                                let fc = Rc::new(FrameCtx {
                                    tpl: Rc::clone(&tpl),
                                    fast_slot_names: Rc::new(unfused_rc.locals().to_vec()),
                                    nparams: np,
                                });
                                rt.slot_ctx
                                    .entry(slot)
                                    .or_default()
                                    .insert(entry.id as i32, fc);
                                if let Some(rec) = rt.fns.get_mut(&key) {
                                    rec.owner_interp = interp as *mut Interp as usize;
                                    rec.features.wasm_bytes = b.bytes.len() as u32;
                                    rec.features.fast_eligible = entry.fast.is_some();
                                    rec.binding = Some(CompiledBinding {
                                        slot,
                                        entry_idx: entry.id as i32,
                                        unit_kind: UnitKind::Fn,
                                        unfused: unfused_rc,
                                        fails: entry.l2.fails.clone().into(),
                                        l2_consts: entry_l2_consts(&entry),
                                        tpl,
                                        fast_nparams: np,
                                        param_names,
                                    });
                                }
                                Ok::<(), String>(())
                            });
                            if install_res.is_err() {
                                RUNTIME.with(|rt_cell| {
                                    let mut rt = rt_cell.borrow_mut();
                                    if let Some(rec) = rt.fns.get_mut(&key) {
                                        rec.rejected = true;
                                        rec.profile.record_interp();
                                    }
                                    rt.stats.interp_calls = rt.stats.interp_calls.saturating_add(1);
                                });
                                return None;
                            }
                        }
                        Err(_) => {
                            RUNTIME.with(|rt_cell| {
                                let mut rt = rt_cell.borrow_mut();
                                if let Some(rec) = rt.fns.get_mut(&key) {
                                    rec.rejected = true;
                                    rec.profile.record_interp();
                                }
                                rt.stats.interp_calls = rt.stats.interp_calls.saturating_add(1);
                            });
                            return None;
                        }
                    }
                }
            }

            // Re-fetch newly installed binding (either Fn or promoted Module).
            let binding = RUNTIME.with(|rt_cell| {
                let mut rt = rt_cell.borrow_mut();
                if let Some(rec) = rt.fns.get(&key) {
                    if let Some(b) = &rec.binding {
                        let slot = b.slot;
                        let entry_idx = b.entry_idx;
                        let tpl = Rc::clone(&b.tpl);
                        let l2_consts = Rc::clone(&b.l2_consts);
                        let param_names = Rc::clone(&b.param_names);
                        let nparams = b.fast_nparams;
                        rt.slots[slot].ref_bit = true;
                        return Some((
                            slot,
                            entry_idx,
                            tpl,
                            if nparams > 0 { None } else { Some(l2_consts) },
                            if nparams > 0 {
                                Some((entry_idx, nparams, param_names))
                            } else {
                                None
                            },
                        ));
                    }
                }
                rt.stats.interp_calls = rt.stats.interp_calls.saturating_add(1);
                None
            });
            match binding {
                Some(t) => t,
                None => return None,
            }
        }
    };

    // 4. Execute with RAII session stack. Zero per-call derivation: tables
    //    live in the binding's shared SessionTemplate; the value arena is
    //    pooled (memcpy prefix refresh). fast_nparams = Some → wrapper 直呼
    //    （invoke_fast：形参 tag 后写 SCRATCH argv，多值返回 rc 经 mailbox）。
    let (slot, entry_idx, tpl, l2_consts, fast) = run_target;
    let mut session = WasmSession::new(interp as *mut Interp, Rc::clone(&tpl));
    session.slot = slot;
    session.has_interp_frame = true;
    let mut guard = SessionGuard::push(session);
    let (rc, outcome);
    if let Some((fast_entry, nparams, param_names)) = fast {
        if let Err(e) = guard.marshal_fast_argv(&param_names, nparams) {
            let _ = guard.finish();
            RUNTIME.with(|rt_cell| {
                if let Some(rec) = rt_cell.borrow_mut().fns.get_mut(&key) {
                    rec.profile.record_interp();
                }
            });
            return Some(Err(e));
        }
        let _ = entry_idx;
        let scratch = (crate::wasm_abi::jit_mem_base() + abi::cache::SCRATCH) as i32;
        let slot_idx = slot_table_index(slot) as i32;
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
        rc = call_compiled(slot, entry_idx);
        // Classic-tier exit drain: write dirty var-cache slots back to the
        // interp while the session arena is still alive.
        if let Some(l2c) = &l2_consts {
            guard.drain_var_cache(l2c);
        }
        outcome = guard.finish();
    }

    // 5. Unpatched stub (<0) or stale epoch → safe failsafe fallback to interpreter.
    if rc < 0 || rc == code::STALE {
        RUNTIME.with(|rt_cell| {
            let mut rt = rt_cell.borrow_mut();
            if let Some(rec) = rt.fns.get_mut(&key) {
                rec.profile.record_interp();
            }
            rt.stats.interp_calls = rt.stats.interp_calls.saturating_add(1);
        });
        return None;
    }

    // 6. Feed live runtime telemetry back into CostOracle (demote on guard storm).
    RUNTIME.with(|rt_cell| {
        let mut rt = rt_cell.borrow_mut();
        rt.stats.wasm_calls = rt.stats.wasm_calls.saturating_add(1);
        let mode = rt.mode;
        let oracle = rt.oracle;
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

    // 7. Decode Tcl return code back to `rtcl_core::Result<Value>`.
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
    let key: BcKey = (Rc::as_ptr(&code) as usize, code.epoch, code.serial);
    let cfg = emit_config_for_wasm_host();
    let mut b = bundle::compile_fn(name, &code, &cfg).map_err(|e| e.to_string())?;
    let entry = b.entries.remove(0);

    let (slot, table_idx) = RUNTIME.with(|rt_cell| {
        let mut rt = rt_cell.borrow_mut();
        if rt.available() {
            let (s, tidx) = rt.install_bundle(&b, vec![key], false)?;
            let u = Rc::new(entry.unfused.clone());
            let f = entry.l2.fails.clone().into();
            let c = entry_l2_consts(&entry);
            bind_compiled_entry(
                &mut rt,
                key,
                name,
                s,
                entry.id as i32,
                UnitKind::Fn,
                u,
                f,
                c,
                entry.features,
                interp as *mut Interp as usize,
                entry.fast.as_ref().map(|m| m.nparams as u32).unwrap_or(0),
                bundle_shared_tpl(&b),
            );
            Ok::<_, String>((Some(s), Some(tidx)))
        } else {
            Ok((None, None))
        }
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
        .filter_map(|e| {
            code_by_name
                .get(e.name.as_str())
                .map(|bc| (Rc::as_ptr(bc) as usize, bc.epoch, bc.serial))
        })
        .collect();

    let compiled_entries = b.entries.len();
    let skipped_entries = b.skipped.len();
    let bytes_len = b.bytes.len();
    let manifest = b.manifest.clone();

    let (slot, table_idx) = RUNTIME.with(|rt_cell| {
        let mut rt = rt_cell.borrow_mut();
        if rt.available() {
            let (s, tidx) = rt.install_bundle(&b, owners, false)?;
            let owner = interp as *mut Interp as usize;
            // 统一表：全体成员共享同一份模板 Rc（跨成员直连的名字柄
            // /站点/info 一致性前提）。
            let shared_tpl = bundle_shared_tpl(&b);
            for entry in b.entries {
                if let Some(bc) = code_by_name.get(entry.name.as_str()) {
                    let key = (Rc::as_ptr(bc) as usize, bc.epoch, bc.serial);
                    let ename = entry.name.clone();
                    let u = Rc::new(entry.unfused.clone());
                    let f = entry.l2.fails.clone().into();
                    let c = entry_l2_consts(&entry);
                    bind_compiled_entry(
                        &mut rt,
                        key,
                        &ename,
                        s,
                        entry.id as i32,
                        UnitKind::Module,
                        u,
                        f,
                        c,
                        entry.features,
                        owner,
                        entry.fast.as_ref().map(|m| m.nparams as u32).unwrap_or(0),
                        shared_tpl.clone(),
                    );
                }
            }
            Ok::<_, String>((Some(s), Some(tidx)))
        } else {
            Ok((None, None))
        }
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

    let compiled_entries = b.entries.len();
    let skipped_entries = b.skipped.len();
    let bytes_len = b.bytes.len();
    let manifest = b.manifest.clone();
    let (top_tpl, top_l2_consts) = match b.top {
        Some((ref u, ref l2, _)) => (
            Rc::new(crate::wasm_abi::SessionTemplate::new(
                u,
                l2.fails.clone().into(),
                abi::REFUEL_CHUNK,
            )),
            l2.vars.iter().map(|v| v.const_idx).collect::<Vec<_>>(),
        ),
        None => return Err("app has no top-level unit".into()),
    };

    let installed = RUNTIME.with(|rt_cell| {
        let mut rt = rt_cell.borrow_mut();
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
        let rc = call_compiled(slot, -1); // -1 = top-level App entry
                                          // Classic-tier exit drain (cross-unit var visibility).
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

#[allow(clippy::too_many_arguments)]
fn bind_compiled_entry(
    rt: &mut WasmJitRuntime,
    key: BcKey,
    name: &str,
    slot: usize,
    entry_idx: i32,
    unit_kind: UnitKind,
    unfused: Rc<ByteCode>,
    fails: Rc<[crate::ir::FailInfo]>,
    l2_consts: Rc<[u32]>,
    features: FnFeatures,
    owner_interp: usize,
    fast_nparams: u32,
    _tpl_override: Option<Rc<crate::wasm_abi::SessionTemplate>>,
) {
    let param_names: Rc<Vec<String>> = if fast_nparams > 0 {
        let v = unfused
            .locals()
            .iter()
            .take(fast_nparams as usize)
            .cloned()
            .collect();
        Rc::new(v)
    } else {
        Rc::new(Vec::new())
    };
    // C2c：帧协议就位后每成员独立 tpl（直连帧按自身 ctx 解析——统一
    // 池退役；tpl_override 参数保留占位待删）。
    let tpl = Rc::new(crate::wasm_abi::SessionTemplate::new(
        &unfused,
        Rc::clone(&fails),
        abi::REFUEL_CHUNK,
    ));
    // C2b2：fast 槽名表 = locals() 表序（params 先、locals 后 = 槽序）。
    let fast_slot_names: Rc<Vec<String>> = Rc::new(unfused.locals().to_vec());
    let binding = CompiledBinding {
        slot,
        entry_idx,
        unit_kind,
        unfused: Rc::clone(&unfused),
        fails: Rc::clone(&fails),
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
    // C2a：槽位级 ctx 索引（frame_enter 按 (slot, entry_id) O(1) 解析）。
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
    if !RUNTIME.with(|rt| rt.borrow_mut().available()) {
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
    match bundle::compile_module("::rtcl::prelude", &members, &cfg) {
        Ok(b) => {
            let install = RUNTIME.with(|rt_cell| {
                let mut rt = rt_cell.borrow_mut();
                rt.install_bundle(&b, Vec::new(), true)
            });
            match install {
                Ok((slot, _table_idx)) => {
                    let shared_tpl = bundle_shared_tpl(&b);
                    let mut aot = StdlibAot {
                        slot,
                        tpl: shared_tpl.clone(),
                        by_name: std::collections::HashMap::new(),
                    };
                    let owner = interp as *mut Interp as usize;
                    for entry in b.entries {
                        // Eager key binding for the snapshotting interp.
                        if let Some(code) = interp.jit_proc_code(&entry.name) {
                            let key: BcKey = (Rc::as_ptr(&code) as usize, code.epoch, code.serial);
                            let l2_consts = entry_l2_consts(&entry);
                            let fails_rc = entry.l2.fails.clone().into();
                            let unfused_rc = Rc::new(entry.unfused.clone());
                            let mut features = entry.features;
                            features.wasm_bytes = b.bytes.len() as u32;
                            let features_shared = features.clone();
                            RUNTIME.with(|rt_cell| {
                                let mut rt = rt_cell.borrow_mut();
                                bind_compiled_entry(
                                    &mut rt,
                                    key,
                                    &entry.name,
                                    slot,
                                    entry.id as i32,
                                    UnitKind::Module,
                                    Rc::clone(&unfused_rc),
                                    Rc::clone(&fails_rc),
                                    Rc::clone(&l2_consts),
                                    features,
                                    owner,
                                    entry.fast.as_ref().map(|m| m.nparams as u32).unwrap_or(0),
                                    shared_tpl.clone(),
                                );
                            });
                            aot.by_name.insert(
                                entry.name,
                                StdlibEntry {
                                    key,
                                    entry_idx: entry.id as i32,
                                    unfused: unfused_rc,
                                    fails: fails_rc,
                                    l2_consts,
                                    features: features_shared,
                                },
                            );
                        }
                    }
                    STD_LIB.with(|s| *s.borrow_mut() = Some(aot));
                    RUNTIME.with(|rt_cell| {
                        rt_cell.borrow_mut().stats.compiled_modules += 1;
                    });
                    true
                }
                Err(_) => {
                    STD_LIB_FAILED.with(|f| f.set(true));
                    false
                }
            }
        }
        Err(_) => {
            STD_LIB_FAILED.with(|f| f.set(true));
            false
        }
    }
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
        let Some(a) = s.as_ref() else {
            return None;
        };
        let e = a.by_name.get(name)?;
        if e.key != key {
            // Re-parsed copy: verify content fingerprint before sharing the
            // compiled entry (a user redefinition with a different body must
            // NOT be routed into the prelude module).
            let unfused = code.unfused();
            if unfused.ops() != e.unfused.ops() || unfused.constants() != e.unfused.constants() {
                return None;
            }
        }
        Some((
            e.entry_idx,
            Rc::clone(&e.unfused),
            Rc::clone(&e.fails),
            Rc::clone(&e.l2_consts),
            e.features.clone(),
        ))
    });
    let Some((entry_idx, unfused, fails, l2_consts, features)) = hit else {
        return false;
    };
    let slot = STD_LIB.with(|s| s.borrow().as_ref().map(|a| a.slot));
    let Some(slot) = slot else { return false };
    let owner = interp as *const Interp as usize;
    RUNTIME.with(|rt_cell| {
        let mut rt = rt_cell.borrow_mut();
        if !rt.slots[slot].in_use {
            return false;
        }
        rt.slots[slot].ref_bit = true;
        let tpl = STD_LIB.with(|st| st.borrow().as_ref().and_then(|a| a.tpl.clone()));
        bind_compiled_entry(
            &mut rt,
            key,
            name,
            slot,
            entry_idx,
            UnitKind::Module,
            unfused,
            fails,
            l2_consts,
            features,
            owner,
            0,
            tpl,
        );
        true
    })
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
            let fq = if raw_name.starts_with("::") || ns_prefix.is_empty() {
                raw_name.clone()
            } else {
                format!(
                    "::{}::{}",
                    ns_prefix.trim_matches(':'),
                    raw_name.trim_start_matches(':')
                )
            };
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
                    let child = if ns.starts_with("::") || ns_prefix.is_empty() {
                        ns.clone()
                    } else {
                        format!(
                            "::{}::{}",
                            ns_prefix.trim_matches(':'),
                            ns.trim_matches(':')
                        )
                    };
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
                    Ok(Value::from_str(&format!(
                        "unit fn name {} bytes {} entries {} slot {}",
                        sum.name,
                        sum.bytes,
                        sum.compiled_entries,
                        sum.slot.map(|s| s as i64).unwrap_or(-1),
                    )))
                }
                "module" => {
                    let sum = compile_module_in_interp(interp, target).map_err(Error::Msg)?;
                    Ok(Value::from_str(&format!(
                        "unit module name {} bytes {} entries {} skipped {} slot {}",
                        sum.name,
                        sum.bytes,
                        sum.compiled_entries,
                        sum.skipped_entries,
                        sum.slot.map(|s| s as i64).unwrap_or(-1),
                    )))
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
            let mode_s = match st.mode {
                JitMode::Auto => "auto",
                JitMode::ForceInterpret => "interp",
                JitMode::ForceWasm => "wasm",
            };
            Ok(Value::from_str(&format!(
                "available {} caps {} mode {} compiled_fns {} compiled_modules {} \
                 compiled_apps {} compile_failures {} active_slots {} evictions {} \
                 wasm_calls {} interp_calls {} demotions {} total_bytes {} stdlib_procs {}",
                if (st.caps & CAP_AVAILABLE) != 0 { 1 } else { 0 },
                st.caps,
                mode_s,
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
            )))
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
                match m.as_str() {
                    "auto" => set_mode(JitMode::Auto),
                    "interp" => set_mode(JitMode::ForceInterpret),
                    "wasm" => set_mode(JitMode::ForceWasm),
                    other => {
                        return Err(Error::Msg(format!(
                            "unknown jit mode '{other}': expected auto, interp, or wasm"
                        )));
                    }
                }
            }
            let cur = match mode() {
                JitMode::Auto => "auto",
                JitMode::ForceInterpret => "interp",
                JitMode::ForceWasm => "wasm",
            };
            Ok(Value::from_str(cur))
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
