//! Shared ABI v2 bare `extern "C"` host exports for Wasm-in-Wasm JIT execution
//! (consumed by both browser `rtcl-wasm` and WASI `rtcl-wasi`).
//!
//! Architecture (following `unkernel`'s shared-memory Wasm-in-Wasm model):
//! - Guest allocates a stable, 8-byte-aligned linear-memory buffer (`JIT_MEM_BUF`,
//!   lazily allocated on first JIT compile so zero startup overhead when unused).
//! - Independent `.wasm` modules compiled at runtime set `EmitConfig::mem_base`
//!   to `jit_mem_base()` and import `rtcl.memory` = the guest's OWN linear memory.
//! - Therefore `rtcl_jit_call_argv`, `rtcl_jit_concat_n`, `rtcl_jit_foreach_start`
//!   read argument slices directly from guest linear memory with zero copies and
//!   zero JS trampolines.
//! - Sessions live on a stack (`SESSIONS: Vec<WasmSession>`), supporting nested
//!   and recursive JIT proc calls cleanly with RAII teardown and `jit_call_in_flight`
//!   reentrancy protection.
//! - Every slow-path guard fallback (`binary_op`, `bool_test`) and host bounce
//!   increments session telemetry, which feeds directly back into [`crate::cost::RuntimeProfile`]
//!   so [`crate::cost::CostOracle`] can dynamically demote guard-heavy procs back
//!   to the interpreter.

#![allow(unsafe_code)]

use crate::abi::{self, BinOp};
use crate::ir::FailInfo;
use rtcl_core::value::Value;
use rtcl_core::{Error, Interp};
use rtcl_ir::bytecode::{ByteCode, ForeachInfo, SrcSpan};
use rtcl_vm::VmContext;
use std::cell::RefCell;
use std::rc::Rc;

/// Shared linear-memory scratch/cache/params buffer, 8B-aligned.
/// Covers `VALUES` (0..512), `STATE` (512..576), `SCRATCH` (1024..2048),
/// `SITE_CACHE` (4096..69632), `PARAMS` (69632..=FAST_MAILBOX) and the
/// fast-mailbox word pair. SIZED FOR FAST WIRING: PARAMS slices grow with
/// `fast_depth × PARAM_STRIDE`; 135,168 bytes bounds depth ≤ 500 (the
/// guest wrapper must cap depth below this — see TODO module_fast_entry
/// 深度闸注记; interp 递归限制兜底其余路径)。
const JIT_MEM_WORDS: usize = 16896; // 16896 * 8 = 135168 bytes

thread_local! {
    /// Stable lazily-allocated linear memory slice shared with compiled JIT modules.
    /// Once allocated, the `Box<[u64]>` never moves, keeping `jit_mem_base()` constant.
    static JIT_MEM_BUF: RefCell<Option<Box<[u64]>>> = const { RefCell::new(None) };

    /// Stack of active Wasm-in-Wasm execution sessions (supports nested/recursive calls).
    static SESSIONS: RefCell<Vec<WasmSession>> = const { RefCell::new(Vec::new()) };
}

/// Guest-linear address of the fast-mailbox word pair:
/// `[FAST_MAILBOX] = funs slot (0 = unwired)`, `[FAST_MAILBOX+4] = rc`.
pub fn fast_mailbox_addr() -> u32 {
    jit_mem_base() + crate::abi::cache::FAST_MAILBOX
}

thread_local! {
    /// Host-provided fast dispatcher (`entry, slot, argc, argv -> val`，
    /// rc 经 mailbox+4 回传）。cdylib 注册；`None` = 未接线（回落 classic）。
    static FAST_INVOKE: RefCell<Option<fn(i32, i32, i32, i32) -> i64>> =
        const { RefCell::new(None) };
}

/// Register the host's fast dispatcher（cdylib install shim 调用；裸
/// `extern "C"` import 不能进共享 crate——WASI 与 wasm-bindgen 的 import
/// module 不同）。
pub fn set_fast_invoke(f: fn(i32, i32, i32, i32) -> i64) {
    FAST_INVOKE.with(|cell| *cell.borrow_mut() = Some(f));
}

/// Host-provided fast dispatcher；`None` = 未接线（调用方回落 classic）。
#[inline]
pub fn fast_invoke(entry: i32, slot: i32, argc: i32, argv: i32) -> Option<i64> {
    FAST_INVOKE
        .with(|cell| *cell.borrow())
        .map(|f| f(entry, slot, argc, argv))
}

/// Stable linear-memory base address of the shared JIT scratch/cache buffer.
/// Lazily allocates the 135,168-byte buffer on first call.
pub fn jit_mem_base() -> u32 {
    JIT_MEM_BUF.with(|cell| {
        let mut cell = cell.borrow_mut();
        let buf = cell.get_or_insert_with(|| {
            let mut b = vec![0u64; JIT_MEM_WORDS].into_boxed_slice();
            // site_cache 槽位预填 -1（0xFFFFFFFF）：-1 = 未解析（miss →
            // resolve_proc 冷融合回填）。0 会被打成合法 funs 槽 0 打穿表。
            for word in b[crate::abi::cache::SITE_CACHE_BASE as usize / 8
                ..crate::abi::cache::PARAMS as usize / 8]
                .iter_mut()
            {
                *word = u64::MAX;
            }
            b
        });
        buf.as_ptr() as usize as u32
    })
}

/// Telemetry returned when a [`SessionGuard`] completes.
#[derive(Debug, Clone, Default)]
pub struct SessionOutcome {
    pub result: Option<Value>,
    pub pending: Option<Error>,
    pub pending_exit: Option<i32>,
    pub guard_fallbacks: u32,
    pub host_bounces: u32,
    pub backedges: u32,
}

struct ForeachState {
    lists: Vec<Vec<Value>>,
    collected: Option<Vec<Value>>,
}

/// Per-binding immutable session prelude: everything derived from the
/// compiled unit's `ByteCode` (const arena preseed, name tables, fail/site
/// tables, foreach shapes). Built once when a binding is installed, shared by
/// every subsequent Wasm call of that binding — the per-call hot path no
/// longer re-derives any of it (previous `WasmSession::new` cloned all five
/// tables on every proc invocation).
pub struct SessionTemplate {
    /// `arena[0..arena_base]` = [UNSET, sentinel, empty, consts..., locals...].
    pub arena: Vec<Value>,
    pub arena_base: usize,
    pub consts: Vec<String>,
    pub local_names: Vec<String>,
    pub fails: Rc<[FailInfo]>,
    pub sites: Vec<SrcSpan>,
    pub lines: Vec<u32>,
    pub source: Rc<str>,
    pub infos: Vec<ForeachInfo>,
    pub refuel_chunk: i64,
}

impl SessionTemplate {
    pub fn new(bc: &ByteCode, fails: Rc<[FailInfo]>, refuel_chunk: i64) -> Self {
        let mut arena = vec![Value::unset(), Value::unset(), Value::empty()];
        for c in bc.constants() {
            arena.push(Value::from_str(c));
        }
        for l in bc.locals() {
            arena.push(Value::from_str(l));
        }
        let arena_base = arena.len();
        let mut infos = Vec::with_capacity(bc.foreach_info_len() as usize);
        for i in 0..bc.foreach_info_len() {
            if let Some(fi) = bc.foreach_info(i) {
                infos.push(fi.clone());
            }
        }
        Self {
            arena,
            arena_base,
            consts: bc.constants().to_vec(),
            local_names: bc.locals().to_vec(),
            fails,
            sites: bc.sites.iter().map(|s| s.text).collect(),
            lines: bc.sites.iter().map(|s| s.line).collect(),
            source: Rc::clone(&bc.source),
            infos,
            refuel_chunk,
        }
    }

    /// bundle 统一表构建（跨成员直连）：全部成员共享一份模板——常量
    /// 池/locals/站点/info 为 bundle 级合并表（发射端经 `RemapOff` 重
    /// 映射），直连调用词已由 bundler 追加在实常量段尾。自递归/跨成员
    /// 直连进入的单元在调用方会话语境下解析，名字柄跨成员一致。
    pub fn from_unified(u: &crate::bundle::BundleUnified, refuel_chunk: i64) -> Self {
        let mut arena = vec![Value::unset(), Value::unset(), Value::empty()];
        for c in &u.consts {
            arena.push(Value::from_str(c));
        }
        for l in &u.locals {
            arena.push(Value::from_str(l));
        }
        let arena_base = arena.len();
        Self {
            arena,
            arena_base,
            consts: u.consts.clone(),
            local_names: u.locals.clone(),
            fails: u.fails.clone().into(),
            sites: u.sites.clone(),
            lines: u.lines.clone(),
            source: Rc::clone(&u.source),
            infos: u.infos.clone(),
            refuel_chunk,
        }
    }
}

thread_local! {
    /// Recycled per-call value arenas: `acquire` clones the template prefix
    /// into a pooled buffer (memcpy, zero heap allocation), `release`
    /// truncates back and returns it. Removes the two per-call `Vec`
    /// allocations the previous design paid on every Wasm proc call.
    static ARENA_POOL: RefCell<Vec<Vec<Value>>> = const { RefCell::new(Vec::new()) };
}

/// Runtime metadata bound to one active Wasm-in-Wasm call frame. All
/// immutable tables live in the shared [`SessionTemplate`]; only the mutable
/// call state (arena tail, foreach stack, telemetry) is per-frame.
pub struct WasmSession {
    interp: *mut Interp,
    tpl: Rc<SessionTemplate>,
    /// 本帧的 JIT 表槽（ctx/槽位解析键；钩子推帧时由 exec 钩子填）。
    pub(crate) slot: usize,
    /// 本帧是否有对应 interp 帧（宿主分派 = true——call_proc 边界已
    /// 推帧，(procedure …) 出口帧归它；直连帧 = false——错误出口帧由
    /// abi_proc_exit_frame 按本帧的 word 补挂）。
    pub(crate) has_interp_frame: bool,
    /// 直连帧的调用词（失败帧 `(procedure "词")` 的词源；宿主帧 None）。
    pub(crate) word: Option<String>,
    /// 本帧的 fast 槽区基址（PARAMS + mirror*STRIDE；frame_enter 时
    /// 镜像已 = 本帧深度——0 = 未知/宿主帧）。
    pub(crate) slot_base: u32,
    /// 本单元 fast 槽名表（槽下标 → 局部名；handler 帧感知路由键）。
    pub(crate) fast_slot_names: Rc<Vec<String>>,
    /// 本单元形参数。
    pub(crate) nparams: u32,
    arena: Vec<Value>,
    foreaches: Vec<ForeachState>,
    result: Option<Value>,
    pending: Option<Error>,
    pending_exit: Option<i32>,
    guard_fallbacks: u32,
    host_bounces: u32,
    backedges: u32,
}

impl WasmSession {
    pub fn new(interp: *mut Interp, tpl: Rc<SessionTemplate>) -> Self {
        // C2e：tail-only arena——会话 arena 只存**尾部**（tag_value 追加
        // 的值）；前缀（[UNSET, sentinel, empty, consts..., locals...]）
        // 不变且 value_of 读时克隆，直读 tpl.arena 零拷贝。消除每调用
        // 的前缀 memcpy（火焰图头部 memory_copy 主导项）。
        let arena = ARENA_POOL.with(|pool| {
            let mut pool = pool.borrow_mut();
            match pool.pop() {
                Some(mut a) => {
                    a.clear();
                    a
                }
                None => Vec::new(),
            }
        });
        Self {
            interp,
            tpl,
            slot: usize::MAX,
            has_interp_frame: true,
            word: None,
            slot_base: 0,
            fast_slot_names: Rc::new(Vec::new()),
            nparams: 0,
            arena,
            foreaches: Vec::new(),
            result: None,
            pending: None,
            pending_exit: None,
            guard_fallbacks: 0,
            host_bounces: 0,
            backedges: 0,
        }
    }

    #[inline]
    fn irp(&self) -> &mut Interp {
        unsafe { &mut *self.interp }
    }

    /// C2b2：帧感知局部路由判定——无 interp 帧且名字是本帧 fast 槽
    /// 局部名 → Some(槽下标)。宿主帧恒 None（名字走 interp 帧，语义
    /// 不变）。
    #[inline]
    fn frame_local_slot(&self, name: &str) -> Option<usize> {
        if self.has_interp_frame || self.slot_base == 0 {
            return None;
        }
        self.fast_slot_names.iter().position(|n| n == name)
    }

    /// SAFETY: slot_base 落在共享 JIT 缓冲且 k < 槽容量（16）。
    #[inline]
    #[allow(unsafe_code)]
    fn slot_read(&self, k: usize) -> i64 {
        unsafe { core::ptr::read_unaligned((self.slot_base + (k as u32) * 8) as *const i64) }
    }

    /// C2c2：直连旗写共享内存（wasm 侧门读）。
    #[inline]
    #[allow(unsafe_code)]
    fn direct_flag_write(v: i32) {
        unsafe {
            core::ptr::write_unaligned(
                (crate::wasm_abi::jit_mem_base() + crate::abi::cache::DIRECT_FLAG) as *mut i32,
                v,
            );
        }
    }

    #[inline]
    #[allow(unsafe_code)]
    fn slot_write(&self, k: usize, w: i64) {
        unsafe {
            core::ptr::write_unaligned((self.slot_base + (k as u32) * 8) as *mut i64, w);
            // 脏位掩码置位（与 wasm fast 臂同款；直连帧出口 flush 被门
            // 跳过——掩码在下一同深度 wrapper 清零前保持一致性即可）。
            let maddr = (self.slot_base + crate::abi::cache::SLOT_MASK_OFF) as *mut i64;
            let m = core::ptr::read_unaligned(maddr);
            core::ptr::write_unaligned(maddr, m | (1i64 << k));
        }
    }

    #[inline]
    fn value_of(&self, tagged: i64) -> Value {
        if tagged & 1 == 1 {
            return Value::from_imm(abi::untag(tagged));
        }
        let idx = (tagged >> 1) as usize;
        // C2e：前缀直读模板（共享，零拷贝源）；尾部读会话 Vec。
        let slot = if idx < self.tpl.arena_base {
            self.tpl.arena.get(idx)
        } else {
            self.arena.get(idx - self.tpl.arena_base)
        };
        match slot {
            Some(v) => {
                let c = v.clone();
                if c.is_unset() {
                    Value::empty()
                } else {
                    c
                }
            }
            None => Value::empty(),
        }
    }

    #[inline]
    fn tag_value(&mut self, v: &Value) -> i64 {
        if v.is_imm() {
            return abi::tag_imm(v.imm());
        }
        // C2e：尾部下标 + 前缀基址 = 全局 arena 下标（句柄编码不变，
        // wasm 侧零感知）。
        let idx = self.tpl.arena_base + self.arena.len();
        self.arena.push(v.clone());
        abi::handle(idx as u32)
    }

    fn const_name(&self, name_h: i32) -> String {
        let idx = ((name_h >> 1) as usize).saturating_sub(abi::CONST_ARENA_BASE as usize);
        if idx < self.tpl.consts.len() {
            self.tpl.consts[idx].clone()
        } else {
            self.tpl
                .local_names
                .get(idx - self.tpl.consts.len())
                .cloned()
                .unwrap_or_default()
        }
    }

    fn site_text(&self, site: u32) -> &str {
        self.tpl
            .sites
            .get(site as usize)
            .map(|sp| sp.slice(&self.tpl.source))
            .unwrap_or("")
    }

    fn read_words_from_mem(&self, base: i32, count: i32) -> Vec<Value> {
        let n = count.max(0) as usize;
        let mut out = Vec::with_capacity(n);
        if n == 0 || base == 0 {
            return out;
        }
        let ptr = base as usize as *const i64;
        for i in 0..n {
            let w = unsafe { core::ptr::read_unaligned(ptr.add(i)) };
            out.push(self.value_of(w));
        }
        out
    }

    fn binary_op(&mut self, op: i32, a: i64, b: i64) -> Result<Value, Error> {
        use rtcl_vm::types::expr_funcs::strict_bool;
        use rtcl_vm::types::expr_ops as eo;
        let va = self.value_of(a);
        let vb = self.value_of(b);
        match op {
            x if x == BinOp::Add as i32 => eo::numeric_binop(&va, &vb, '+'),
            x if x == BinOp::Sub as i32 => eo::numeric_binop(&va, &vb, '-'),
            x if x == BinOp::Mul as i32 => eo::numeric_binop(&va, &vb, '*'),
            x if x == BinOp::Div as i32 => eo::numeric_binop(&va, &vb, '/'),
            x if x == BinOp::Mod as i32 => eo::int_mod(&va, &vb),
            x if x == BinOp::Pow as i32 => eo::op_pow(va, vb),
            x if x == BinOp::Neg as i32 => eo::op_neg(&va),
            x if x == BinOp::Not as i32 => eo::op_not(&va),
            x if x == BinOp::BitNot as i32 => eo::op_bitnot(&va),
            x if x == BinOp::BitAnd as i32 => eo::int_bitop(&va, &vb, '&'),
            x if x == BinOp::BitOr as i32 => eo::int_bitop(&va, &vb, '|'),
            x if x == BinOp::BitXor as i32 => eo::int_bitop(&va, &vb, '^'),
            x if x == BinOp::Shl as i32 => eo::int_shift(&va, &vb, true),
            x if x == BinOp::Shr as i32 => eo::int_shift(&va, &vb, false),
            x if x == BinOp::Eq as i32 => Ok(eo::op_eq(&va, &vb)),
            x if x == BinOp::Ne as i32 => Ok(eo::op_ne(&va, &vb)),
            x if x == BinOp::Lt as i32 => Ok(eo::op_rel(&va, &vb, "<")),
            x if x == BinOp::Gt as i32 => Ok(eo::op_rel(&va, &vb, ">")),
            x if x == BinOp::Le as i32 => Ok(eo::op_rel(&va, &vb, "<=")),
            x if x == BinOp::Ge as i32 => Ok(eo::op_rel(&va, &vb, ">=")),
            x if x == BinOp::StrEq as i32 => Ok(eo::op_str_eq(&va, &vb)),
            x if x == BinOp::StrNe as i32 => Ok(eo::op_str_ne(&va, &vb)),
            x if x == BinOp::And as i32 => {
                if !strict_bool(&va)? {
                    Ok(Value::from_bool(false))
                } else {
                    Ok(Value::from_bool(strict_bool(&vb)?))
                }
            }
            x if x == BinOp::Or as i32 => {
                if strict_bool(&va)? {
                    Ok(Value::from_bool(true))
                } else {
                    Ok(Value::from_bool(strict_bool(&vb)?))
                }
            }
            _ => Err(Error::Msg("jit: bad binary_op".into())),
        }
    }
}

/// RAII guard pushing a [`WasmSession`] onto the thread-local session stack
/// and toggling `rtcl_vm::interp::set_jit_call_in_flight`.
pub struct SessionGuard {
    prev_in_flight: bool,
    finished: bool,
}

impl SessionGuard {
    pub fn push(session: WasmSession) -> Self {
        let prev_in_flight = rtcl_vm::interp::jit_call_in_flight();
        rtcl_vm::interp::set_jit_call_in_flight(true);
        SESSIONS.with(|st| st.borrow_mut().push(session));
        Self {
            prev_in_flight,
            finished: false,
        }
    }

    /// Drain the executed unit's M2 var cache back into the interpreter
    /// (classic-tier protocol: with `caching=1`, `StoreVar` only writes the
    /// JIT module's linear-memory cache; dirty slots (`STATE==2`) must be
    /// written back after the unit returns or cross-unit reads see stale
    /// values — same contract as the classic wasmi driver's exit drain).
    /// Must run before [`Self::finish`] so arena handles are still alive.
    /// Zero-allocation: dirty slots are drained inline, no intermediate Vec.
    pub fn drain_var_cache(&mut self, l2_consts: &[u32]) {
        if l2_consts.is_empty() {
            return;
        }
        let base = jit_mem_base() as usize;
        SESSIONS.with(|st| {
            let mut st = st.borrow_mut();
            let Some(s) = st.last_mut() else { return };
            for (k, &const_idx) in l2_consts.iter().enumerate() {
                // SAFETY: the shared JIT buffer is 128 KiB at a stable base;
                // slot k < l2_consts.len() <= cache::MAX_VARS stays in range.
                #[allow(unsafe_code)]
                let (state, word) = unsafe {
                    let state = core::ptr::read_unaligned(
                        (base + crate::abi::cache::STATE as usize + k) as *const u8,
                    );
                    let word = core::ptr::read_unaligned(
                        (base + crate::abi::cache::VALUES as usize + k * 8) as *const i64,
                    );
                    (state, word)
                };
                if state != 2 {
                    continue;
                }
                let name_h = crate::abi::const_handle(const_idx) as i32;
                let name = s.const_name(name_h);
                let val = s.value_of(word);
                let _ = s.irp().set_var(&name, val);
            }
        });
    }

    /// fast 接线：把形参值 tag 后写入 guest SCRATCH 的 argv 布局
    /// （argv[0] = 命令名占位 0；argv[i+1] = 第 i 个形参 tagged word）。
    /// 形参经 interp 作用域链读取（jit_read_var_ref——call_proc 已把
    /// 实参绑进帧槽）。
    pub fn marshal_fast_argv(&mut self, param_names: &[String], np: u32) -> Result<(), Error> {
        let base = jit_mem_base() as usize + crate::abi::cache::SCRATCH as usize;
        // WORD_MIRROR = -1（宿主分派哨兵）：wrapper 的 frame_enter 读此
        // 镜像判定入帧模式——遗漏会让宿主分派按直连臂解 SCRATCH 陈旧
        // 词（镜像残留上次直连的站点索引），形参整体错位（odd 1 空串
        // 实证）。镜像语义见 abi::cache::WORD_MIRROR。
        #[allow(unsafe_code)]
        unsafe {
            core::ptr::write_unaligned(
                (jit_mem_base() + crate::abi::cache::WORD_MIRROR) as *mut i32,
                -1,
            );
        }
        // SAFETY: SCRATCH 区固定 1 KiB（cache::SCRATCH..1024+1024），np
        // ≤ abi::cache::MAX_FAST_SLOTS 槽位上限内写入保持有界。
        #[allow(unsafe_code)]
        unsafe {
            core::ptr::write_unaligned(base as *mut i64, 0); // argv[0] 占位
        }
        for (i, name) in param_names.iter().take(np as usize).enumerate() {
            let v = self_session(|s| s.irp().jit_read_var_ref(name))?;
            let word = SESSIONS.with(|st| {
                let mut st = st.borrow_mut();
                let Some(s) = st.last_mut() else {
                    return abi::ERR_SENTINEL;
                };
                s.tag_value(&v)
            });
            if word == abi::ERR_SENTINEL {
                return Err(Error::Msg("fast marshal: tag failed".into()));
            }
            // SAFETY: 同上，i+1 ≤ np ≤ 上限。
            #[allow(unsafe_code)]
            unsafe {
                core::ptr::write_unaligned((base + (i + 1) * 8) as *mut i64, word);
            }
        }
        Ok(())
    }

    /// fast 接线收束：val = wrapper 多值返回的 tagged 结果（调用方会话
    /// arena 解析），rc 已由宿主写 FAST_MAILBOX+4。构建与 classic 同形
    /// 的 SessionOutcome（result/pending/遥测）。
    pub fn finish_fast(mut self, val: i64) -> SessionOutcome {
        self.finished = true;
        rtcl_vm::interp::set_jit_call_in_flight(self.prev_in_flight);
        SESSIONS.with(|st| {
            let Some(mut s) = st.borrow_mut().pop() else {
                return SessionOutcome::default();
            };
            s.arena.clear();
            ARENA_POOL.with(|pool| {
                let mut pool = pool.borrow_mut();
                if pool.len() < 8 {
                    pool.push(std::mem::take(&mut s.arena));
                }
            });
            SessionOutcome {
                result: Some(s.value_of(val)),
                pending: s.pending,
                pending_exit: s.pending_exit,
                guard_fallbacks: s.guard_fallbacks,
                host_bounces: s.host_bounces,
                backedges: s.backedges,
            }
        })
    }

    /// 读宿主写在 FAST_MAILBOX+4 的 rc（fast 接线专用）。
    pub fn fast_rc() -> i32 {
        // SAFETY: mailbox 落缓冲末字，稳定基址。
        #[allow(unsafe_code)]
        unsafe {
            core::ptr::read_unaligned((crate::wasm_abi::fast_mailbox_addr() + 4) as *const i32)
        }
    }

    pub fn finish(mut self) -> SessionOutcome {
        self.finished = true;
        rtcl_vm::interp::set_jit_call_in_flight(self.prev_in_flight);
        SESSIONS.with(|st| {
            let Some(mut s) = st.borrow_mut().pop() else {
                return SessionOutcome::default();
            };
            // Recycle the call arena: truncate back to the immutable prefix
            // and return the buffer to the pool (capacity retained — the
            // next call of this binding reuses it allocation-free).
            s.arena.clear();
            ARENA_POOL.with(|pool| {
                let mut pool = pool.borrow_mut();
                if pool.len() < 8 {
                    pool.push(std::mem::take(&mut s.arena));
                }
            });
            SessionOutcome {
                result: s.result,
                pending: s.pending,
                pending_exit: s.pending_exit,
                guard_fallbacks: s.guard_fallbacks,
                host_bounces: s.host_bounces,
                backedges: s.backedges,
            }
        })
    }
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        if !self.finished {
            rtcl_vm::interp::set_jit_call_in_flight(self.prev_in_flight);
            SESSIONS.with(|st| {
                let _ = st.borrow_mut().pop();
            });
        }
    }
}

/// 栈顶会话的一次性访问（marshal 用；Err 穿透返回调用方）。
fn self_session<T>(f: impl FnOnce(&mut WasmSession) -> Result<T, Error>) -> Result<T, Error> {
    SESSIONS.with(|st| {
        let mut st = st.borrow_mut();
        match st.last_mut() {
            Some(s) => f(s),
            None => Err(Error::Msg("fast marshal: no session".into())),
        }
    })
}

#[inline]
fn with_top<R>(f: impl FnOnce(&mut WasmSession) -> R) -> Option<R> {
    SESSIONS.with(|st| {
        let mut st = st.borrow_mut();
        st.last_mut().map(f)
    })
}

/// List of bare `extern "C"` ABI v2 function export names exposed on the guest
/// Wasm instance for direct Wasm-to-Wasm import wiring (`rtcl.*`).
pub const ABI_EXPORT_NAMES: &[(&str, &str)] = &[
    ("box", "rtcl_jit_box"),
    ("box_float", "rtcl_jit_box_float"),
    ("binary_op", "rtcl_jit_binary_op"),
    ("get_var", "rtcl_jit_get_var"),
    ("set_var", "rtcl_jit_set_var"),
    ("call", "rtcl_jit_call"),
    ("set_result", "rtcl_jit_set_result"),
    ("refuel", "rtcl_jit_refuel"),
    ("fail", "rtcl_jit_fail"),
    ("bool_test", "rtcl_jit_bool_test"),
    ("incr_var", "rtcl_jit_incr_var"),
    ("push_const", "rtcl_jit_push_const"),
    ("exit", "rtcl_jit_exit"),
    ("concat_n", "rtcl_jit_concat_n"),
    ("foreach_start", "rtcl_jit_foreach_start"),
    ("foreach_bind", "rtcl_jit_foreach_bind"),
    ("foreach_collect", "rtcl_jit_foreach_collect"),
    ("foreach_end", "rtcl_jit_foreach_end"),
    ("eval_script", "rtcl_jit_eval_script"),
    ("eval_expr", "rtcl_jit_eval_expr"),
    ("lappend_var", "rtcl_jit_lappend_var"),
    ("call_argv", "rtcl_jit_call_argv"),
    ("resolve_proc", "rtcl_jit_resolve_proc"),
    ("proc_exit_frame", "rtcl_jit_proc_exit_frame"),
    ("sync_var", "rtcl_jit_sync_var"),
    ("frame_enter", "rtcl_jit_frame_enter"),
    ("frame_retain_leave", "rtcl_jit_frame_retain_leave"),
    ("frame_leave", "rtcl_jit_frame_leave"),
    ("frame_tail_replace", "rtcl_jit_frame_tail_replace"),
];

// ── ABI v2 implementation functions (re-exported via `export_wasm_abi!`) ─────

pub fn abi_box(v: i64) -> i32 {
    with_top(|s| {
        s.host_bounces = s.host_bounces.saturating_add(1);
        let idx = s.arena.len();
        s.arena.push(Value::from_int(v));
        (idx as i32) << 1
    })
    .unwrap_or(abi::EMPTY_HANDLE as i32)
}

pub fn abi_box_float(v: f64) -> i32 {
    with_top(|s| {
        s.host_bounces = s.host_bounces.saturating_add(1);
        let idx = s.arena.len();
        s.arena.push(Value::from_float(v));
        (idx as i32) << 1
    })
    .unwrap_or(abi::EMPTY_HANDLE as i32)
}

pub fn abi_binary_op(op: i32, a: i64, b: i64) -> i64 {
    with_top(|s| {
        s.guard_fallbacks = s.guard_fallbacks.saturating_add(1);
        s.host_bounces = s.host_bounces.saturating_add(1);
        match s.binary_op(op, a, b) {
            Ok(v) => s.tag_value(&v),
            Err(e) => {
                s.pending = Some(e);
                abi::ERR_SENTINEL
            }
        }
    })
    .unwrap_or(abi::ERR_SENTINEL)
}

pub fn abi_get_var(name_h: i32) -> i64 {
    with_top(|s| {
        let name = s.const_name(name_h);
        // C2b2：直连帧局部名 → 帧槽直读（无 interp 帧语境下语义正确；
        // 未写槽 = 本帧局部尚不存在 → 规范读错误）。
        if let Some(k) = s.frame_local_slot(&name) {
            let w = s.slot_read(k);
            if w != 0 {
                return w;
            }
            s.pending = Some(Error::runtime(
                format!("can't read \"{name}\": no such variable"),
                rtcl_vm::ErrorCode::NotFound,
            ));
            return abi::ERR_SENTINEL;
        }
        match s.irp().jit_read_var_ref(&name) {
            Ok(v) => s.tag_value(&v),
            Err(e) => {
                s.pending = Some(e);
                abi::ERR_SENTINEL
            }
        }
    })
    .unwrap_or(abi::ERR_SENTINEL)
}

pub fn abi_set_var(name_h: i32, v: i64) -> i32 {
    with_top(|s| {
        let name = s.const_name(name_h);
        // C2b2：直连帧局部名 → 帧槽直写 + 脏位（值不落 interp——本帧
        // 无 interp 帧，名字写本来就会落错帧）。
        if let Some(k) = s.frame_local_slot(&name) {
            let w = if v == abi::ERR_SENTINEL { 0 } else { v };
            s.slot_write(k, w);
            return 0;
        }
        let val = s.value_of(v);
        match s.irp().set_var(&name, val) {
            Ok(_) => 0,
            Err(e) => {
                s.pending = Some(e);
                1
            }
        }
    })
    .unwrap_or(1)
}

pub fn abi_call(_cmd_id: i32, site: i32, _argc: i32) -> i64 {
    detached_eval(
        |s| {
            s.host_bounces = s.host_bounces.saturating_add(1);
            let text = s.site_text(site as u32).to_string();
            (s.interp as usize, Some(text))
        },
        |irp, text| irp.eval(text),
    )
}

pub fn abi_set_result(v: i64) {
    let _ = with_top(|s| {
        s.result = Some(s.value_of(v));
    });
}

pub fn abi_refuel() -> i64 {
    with_top(|s| {
        s.backedges = s.backedges.saturating_add(s.tpl.refuel_chunk.max(1) as u32);
        let chunk = s.tpl.refuel_chunk;
        for _ in 0..chunk {
            if let Err(e) = VmContext::charge_step(s.irp()) {
                s.pending = Some(e);
                return abi::ERR_SENTINEL;
            }
        }
        0
    })
    .unwrap_or(0)
}

pub fn abi_fail(fail_id: i32) -> i32 {
    with_top(|s| {
        let _ = s.tpl.fails.get(fail_id as usize);
        let _ = s.tpl.lines.len();
        let Some(ref e) = s.pending else {
            return 0;
        };
        if e.is_break() {
            if e.loop_level() > 1 {
                3
            } else {
                1
            }
        } else if e.is_continue() {
            if e.loop_level() > 1 {
                4
            } else {
                2
            }
        } else if e.is_return() {
            5
        } else if e.is_exit() {
            6
        } else {
            0
        }
    })
    .unwrap_or(0)
}

pub fn abi_bool_test(v: i64) -> i64 {
    with_top(|s| {
        s.guard_fallbacks = s.guard_fallbacks.saturating_add(1);
        s.host_bounces = s.host_bounces.saturating_add(1);
        let val = s.value_of(v);
        match rtcl_vm::types::expr_funcs::strict_bool(&val) {
            Ok(b) => abi::tag_imm(i64::from(b)),
            Err(e) => {
                s.pending = Some(e);
                abi::ERR_SENTINEL
            }
        }
    })
    .unwrap_or(abi::ERR_SENTINEL)
}

pub fn abi_incr_var(name_h: i32, delta: i64) -> i64 {
    with_top(|s| {
        s.host_bounces = s.host_bounces.saturating_add(1);
        let name = s.const_name(name_h);
        match s.irp().incr_var(&name, abi::untag(delta)) {
            Ok(v) => s.tag_value(&v),
            Err(e) => {
                s.pending = Some(e);
                abi::ERR_SENTINEL
            }
        }
    })
    .unwrap_or(abi::ERR_SENTINEL)
}

pub fn abi_push_const(idx: i32) -> i64 {
    abi::const_handle(idx as u32)
}

pub fn abi_exit(code: i32) {
    let _ = with_top(|s| {
        s.pending_exit = Some(code);
        s.pending = Some(Error::exit(Some(code)));
    });
}

pub fn abi_concat_n(base: i32, n: i32) -> i64 {
    with_top(|s| {
        s.host_bounces = s.host_bounces.saturating_add(1);
        let vals = s.read_words_from_mem(base, n);
        let mut out = String::new();
        for v in &vals {
            out.push_str(v.as_str());
        }
        let res = Value::from_str(&out);
        s.tag_value(&res)
    })
    .unwrap_or(abi::ERR_SENTINEL)
}

pub fn abi_foreach_start(info_idx: i32, base: i32, ngroups: i32) -> i64 {
    with_top(|s| {
        s.host_bounces = s.host_bounces.saturating_add(1);
        let Some(info) = s.tpl.infos.get(info_idx as usize).cloned() else {
            s.pending = Some(Error::Msg("jit: bad foreach info".into()));
            return abi::ERR_SENTINEL;
        };
        let raw_vals = s.read_words_from_mem(base, ngroups);
        let mut lists = Vec::with_capacity(raw_vals.len());
        let mut max_iters: usize = 0;
        for (gi, v) in raw_vals.iter().enumerate() {
            let elems = match v.as_list() {
                Some(l) => l,
                None => {
                    s.pending = Some(Error::Msg(format!(
                        "unmatched open brace in list: {}",
                        v.as_str()
                    )));
                    return abi::ERR_SENTINEL;
                }
            };
            let nvars = info.groups.get(gi).map(|g| g.len().max(1)).unwrap_or(1);
            let iters = elems.len().div_ceil(nvars);
            max_iters = max_iters.max(iters);
            lists.push(elems);
        }
        let collected = info.lmap.then(Vec::new);
        s.foreaches.push(ForeachState { lists, collected });
        abi::tag_imm(max_iters as i64)
    })
    .unwrap_or(abi::ERR_SENTINEL)
}

pub fn abi_foreach_bind(info_idx: i32, iter: i32) -> i64 {
    with_top(|s| {
        s.host_bounces = s.host_bounces.saturating_add(1);
        let Some(info) = s.tpl.infos.get(info_idx as usize).cloned() else {
            s.pending = Some(Error::Msg("jit: bad foreach info".into()));
            return abi::ERR_SENTINEL;
        };
        let it = iter.max(0) as usize;
        let assignments: Vec<(String, Value)> = {
            let Some(st) = s.foreaches.last() else {
                return abi::ERR_SENTINEL;
            };
            let mut pairs = Vec::new();
            for (gi, g) in info.groups.iter().enumerate() {
                let nvars = g.len();
                let list = st.lists.get(gi);
                for (vi, vspec) in g.iter().enumerate() {
                    let name = if let Some(slot) = vspec.slot {
                        s.tpl
                            .local_names
                            .get(slot as usize)
                            .cloned()
                            .unwrap_or_default()
                    } else {
                        s.tpl
                            .consts
                            .get(vspec.name_idx as usize)
                            .cloned()
                            .unwrap_or_default()
                    };
                    let val = list
                        .and_then(|l| l.get(it * nvars + vi))
                        .cloned()
                        .unwrap_or_else(Value::empty);
                    pairs.push((name, val));
                }
            }
            pairs
        };
        for (name, val) in assignments {
            // C2c2：直连帧局部名 → 帧槽直写（循环变量 = 本帧局部——
            // 名字写落 interp 会落错帧；路由后 foreach 闸随即可删）。
            if let Some(k) = s.frame_local_slot(&name) {
                let w = s.tag_value(&val);
                s.slot_write(k, w);
                continue;
            }
            if let Err(e) = s.irp().set_var(&name, val) {
                s.pending = Some(e);
                return abi::ERR_SENTINEL;
            }
        }
        abi::tag_imm(0)
    })
    .unwrap_or(abi::ERR_SENTINEL)
}

pub fn abi_foreach_collect(v: i64) {
    let _ = with_top(|s| {
        let val = s.value_of(v);
        if let Some(st) = s.foreaches.last_mut() {
            if let Some(col) = &mut st.collected {
                col.push(val);
            }
        }
    });
}

pub fn abi_foreach_end() -> i64 {
    with_top(|s| {
        let Some(st) = s.foreaches.pop() else {
            return abi::EMPTY_HANDLE;
        };
        match st.collected {
            Some(items) => {
                let list = Value::from_list(&items);
                s.tag_value(&list)
            }
            None => abi::EMPTY_HANDLE,
        }
    })
    .unwrap_or(abi::EMPTY_HANDLE)
}

/// eval 类宿主交互的**三段协议**（会话栈借用拆分）：
/// 1. 短借用取会话数据（interp 指针 + 实参/站点文本）→ 立即释放；
/// 2. **无借用**运行 interp 调度——经典嵌套调用（eval → 命令分派 →
///    钩子 → `SessionGuard::push`）与本借用不再冲突（旧实现的
///    with_top(eval) 在嵌套 push 上 RefCell 已借 panic——t5 经典自调
///    实证；直连时代之前无经典嵌套测试覆盖）；
/// 3. 重借用 tag 结果 / 记 pending（嵌套 push/pop 对称，栈顶不变）。
fn detached_eval(
    prepare: impl FnOnce(&mut WasmSession) -> (usize, Option<String>),
    run: impl FnOnce(&mut Interp, &str) -> Result<Value, Error>,
) -> i64 {
    let Some((addr, arg)) = with_top(prepare) else {
        return abi::ERR_SENTINEL;
    };
    if addr == 0 {
        return abi::ERR_SENTINEL;
    }
    // SAFETY: 栈顶会话在 eval 期间保持存活（嵌套只在其上 push/pop），
    // interp 生命周期由调用方 Rust 栈帧保证（WasmSession 同款裸指针）。
    let interp = unsafe { &mut *(addr as *mut Interp) };
    let empty = String::new();
    let arg = arg.as_deref().unwrap_or(&empty);
    match run(interp, arg) {
        Ok(v) => with_top(|s| s.tag_value(&v)).unwrap_or(abi::ERR_SENTINEL),
        Err(e) => with_top(|s| {
            s.pending = Some(e);
            abi::ERR_SENTINEL
        })
        .unwrap_or(abi::ERR_SENTINEL),
    }
}

pub fn abi_eval_script(v: i64) -> i64 {
    detached_eval(
        |s| {
            s.host_bounces = s.host_bounces.saturating_add(1);
            let src = s.value_of(v).as_str().to_string();
            (s.interp as usize, Some(src))
        },
        |irp, src| irp.eval(src),
    )
}

pub fn abi_eval_expr(v: i64) -> i64 {
    detached_eval(
        |s| {
            s.host_bounces = s.host_bounces.saturating_add(1);
            let src = s.value_of(v).as_str().to_string();
            (s.interp as usize, Some(src))
        },
        |irp, src| irp.eval_expr(src),
    )
}

pub fn abi_lappend_var(name_h: i32, v: i64) -> i64 {
    with_top(|s| {
        s.host_bounces = s.host_bounces.saturating_add(1);
        let name = s.const_name(name_h);
        let elem = s.value_of(v);
        let args = [Value::from_str("lappend"), Value::from_str(&name), elem];
        match s.irp().dispatch_values(&args) {
            Ok(r) => s.tag_value(&r),
            Err(e) => {
                s.pending = Some(e);
                abi::ERR_SENTINEL
            }
        }
    })
    .unwrap_or(abi::ERR_SENTINEL)
}

pub fn abi_call_argv(base: i32, argc: i32, _site: i32) -> i64 {
    // dispatch_values 同走三段协议——被调方可为任意 Tcl 级代码（proc/
    // namespace eval/trace），嵌套钩子 push 不与本借用冲突。
    let Some((addr, Some(words))) = with_top(|s| {
        s.host_bounces = s.host_bounces.saturating_add(1);
        let words = s.read_words_from_mem(base, argc);
        (s.interp as usize, Some(words))
    }) else {
        return abi::ERR_SENTINEL;
    };
    if addr == 0 {
        return abi::ERR_SENTINEL;
    }
    // SAFETY: 同 detached_eval——栈顶会话跨嵌套 dispatch 存活。
    let interp = unsafe { &mut *(addr as *mut Interp) };
    match interp.dispatch_values(&words) {
        Ok(v) => with_top(|s| s.tag_value(&v)).unwrap_or(abi::ERR_SENTINEL),
        Err(e) => with_top(|s| {
            s.pending = Some(e);
            abi::ERR_SENTINEL
        })
        .unwrap_or(abi::ERR_SENTINEL),
    }
}

pub fn abi_resolve_proc(site: i32, argc: i32, base: i32) -> i64 {
    abi_call_argv(base, argc, site)
}

/// fast 错误出口的 `(procedure "词" line N)` 帧装饰。
///
/// `slot` = wrapper 的 cur_proc 编码：宿主分派帧（< `DIRECT_WORD_BASE`，
/// 表槽 0..127）由 `call_proc` 边界在 unwind 时追加出口帧——此处忽略；
/// 直连进入的无帧单元（≥ 基址）没有 interp 边界，帧词 = 统一池句柄
///（slot − 基址）解码的调用词，在此补挂（深度 >1 的 fail_path 才发射
/// 本调用——每层直连帧恰好一帧，与 interp unwind 序一致；line 取
/// err_line 现值 = 最内层日志命令行，与 vm 的出口帧同源）。
pub fn abi_proc_exit_frame(_slot: i32) {
    // C2a：帧记录出处。直连帧（has_interp_frame=false）没有 interp
    // 边界——出口帧在此按帧记录的调用词补挂；宿主帧的 (procedure …)
    // 帧由 call_proc 边界在 unwind 时追加，此处忽略（_slot 参数为
    // v2 cur_proc 编码遗留，帧记录落地后不再依赖）。
    with_top(|s| {
        if s.has_interp_frame {
            return;
        }
        if let Some(word) = &s.word {
            s.irp().jit_err_exit_frame(&format!("procedure \"{word}\""));
        }
    });
}

/// C2a 帧协议——直连臂入帧：按 (表槽, 成员 entry_id) 解析被调单元
/// ctx（SessionTemplate）。SCRATCH 里的 tagged 实参词是**调用方帧**
/// arena 下标——入帧后失效，故内置三段转挂：
///   1. 调用方帧（当时栈顶）：借 interp + 按值读出 argc 个实参；
///   2. 推被调帧（jit_frame_ctx_push）；
///   3. 被调帧（新栈顶）：tag_value 重挂写回 SCRATCH。
/// 返回 0 = 入帧成功；非 0 = 失败（发射端回落宿主分派）。
pub fn abi_frame_enter(entry_id: i32, argc: i32, scratch: i32, site: i32) -> i32 {
    // 1) 调用方帧（当时栈顶）：interp 地址、表槽、调用词 + 实参值集。
    //    - 直连（site >= 0）：实参 = SCRATCH tagged 词，按调用方帧
    //      arena 解值（随后被调帧重挂）；调用词 = **站点文本首词**
    //      （调用方帧自身的站点表——C2c 统一池退役后词不再进常量池）。
    //    - 宿主分派（site < 0）：SCRATCH 未填——按 ctx 形参名读
    //      interp 帧（call_proc 已绑定实参），替代旧钩子 marshal。
    let packed = with_top(|s| {
        let n = argc.max(0) as usize;
        let mut vals: Vec<Value> = Vec::with_capacity(n);
        let direct = site >= 0;
        if direct {
            #[allow(unsafe_code)]
            for i in 0..n {
                let w =
                    unsafe { core::ptr::read_unaligned((scratch + (i as i32) * 8) as *const i64) };
                vals.push(s.value_of(w));
            }
        } else {
            vals.push(Value::empty()); // argv[0] 命令名占位
            for i in 0..n.saturating_sub(1) {
                let name = s.tpl.local_names.get(i).cloned().unwrap_or_default();
                vals.push(match s.irp().jit_read_var_ref(&name) {
                    Ok(v) => v,
                    Err(_) => Value::empty(),
                });
            }
        }
        let word = if direct {
            s.site_text(site as u32)
                .split_whitespace()
                .next()
                .map(|w| w.to_string())
        } else {
            None
        };
        (s.interp as usize, s.slot, word, vals)
    });
    let Some((addr, slot, word, vals)) = packed else {
        return 1;
    };
    if slot == usize::MAX {
        return 1;
    }
    // 2) 解析 ctx，推被调帧（记录槽位 + 无 interp 帧 + 调用词）。
    let Ok(tpl) = crate::wasm_host::jit_frame_ctx_tpl(slot, entry_id) else {
        return 1;
    };
    // 镜像 = 本帧深度（wrapper 在 depth++ 后写）→ 本帧槽区基址。
    #[allow(unsafe_code)]
    let mirror = unsafe {
        core::ptr::read_unaligned(
            (crate::wasm_abi::jit_mem_base() + crate::abi::cache::FAST_DEPTH_MIRROR) as *const i32,
        )
    };
    let slot_base = crate::wasm_abi::jit_mem_base()
        + crate::abi::cache::PARAMS
        + (mirror.max(0) as u32) * crate::abi::cache::PARAM_STRIDE;
    let interp = addr as *mut Interp;
    let (tpl, fast_slot_names, nparams) = match Rc::try_unwrap(tpl) {
        // 唯一持有（常规路径）：直接拆出三件，零克隆。
        Ok(fc) => (fc.tpl, fc.fast_slot_names, fc.nparams),
        Err(rc) => (
            Rc::clone(&rc.tpl),
            Rc::clone(&rc.fast_slot_names),
            rc.nparams,
        ),
    };
    let mut session = WasmSession::new(interp, tpl);
    session.slot = slot;
    session.has_interp_frame = false;
    session.word = word;
    session.fast_slot_names = fast_slot_names;
    session.nparams = nparams;
    session.slot_base = slot_base;
    // **裸 push**（不经 SessionGuard）：guard 是 RAII 弹帧语义——
    // frame_enter 返回时 guard 立即 drop 会把刚推的帧弹回（净零），
    // 全链帧泄漏 + 栈空（"no callee frame" 链实证）。直连帧的生命
    // 周期由发射端 FRAME_RETAIN_LEAVE 显式管理。
    SESSIONS.with(|st| st.borrow_mut().push(session));
    WasmSession::direct_flag_write(if site >= 0 { 1 } else { 0 });
    // 3) 被调帧（新栈顶）：实参重挂写回 SCRATCH（wrapper 参数拷贝读新句柄）。
    with_top(|s| {
        for (i, v) in vals.iter().enumerate() {
            let w = s.tag_value(v);
            // SAFETY: SCRATCH 固定 1KiB 暂存区，i < argc <= 上限。
            #[allow(unsafe_code)]
            unsafe {
                core::ptr::write_unaligned((scratch + (i as i32) * 8) as *mut i64, w);
            }
        }
    });
    0
}

/// C2d 跨成员尾调——栈顶帧**原地替换**（不 push/pop：O(1) 帧与槽区）：
/// 1. 被替换帧（当时栈顶 = 调用方）解 SCRATCH 实参（tag 为调用方
///    arena——替换后失效）；
/// 2. 按 (slot, entry_id) 解析被调 ctx，原地改写栈顶帧（新 arena 出
///    池、新 tpl/槽名表/形参数/调用词；**slot_base 不变**——同深度 =
///    同槽区，被调 impl 入口重算亦得同值）；
/// 3. 实参转挂进新 arena 写回 SCRATCH；DIRECT_FLAG = 1。
/// 返回 0 = 替换成功；非 0 = 失败（发射端回落既有直连路径）。
pub fn abi_frame_tail_replace(entry_id: i32, argc: i32, scratch: i32, site: i32) -> i32 {
    SESSIONS.with(|st| {
        let mut st = st.borrow_mut();
        // 1) 调用方帧：解值 + 表槽（slot_base 不变——同深度同槽区）。
        let Some(old) = st.last_mut() else {
            return 1;
        };
        let slot = old.slot;
        let n = argc.max(0) as usize;
        #[allow(unsafe_code)]
        let vals: Vec<Value> = (0..n)
            .map(|i| {
                let w =
                    unsafe { core::ptr::read_unaligned((scratch + (i as i32) * 8) as *const i64) };
                old.value_of(w)
            })
            .collect();
        if slot == usize::MAX {
            return 1;
        }
        // 2) 解析被调 ctx。
        let Ok(fc) = crate::wasm_host::jit_frame_ctx_tpl(slot, entry_id) else {
            return 1;
        };
        let (tpl, fast_slot_names, nparams) = match Rc::try_unwrap(fc) {
            Ok(fc) => (fc.tpl, fc.fast_slot_names, fc.nparams),
            Err(rc) => (
                Rc::clone(&rc.tpl),
                Rc::clone(&rc.fast_slot_names),
                rc.nparams,
            ),
        };
        // 3) 原地替换：新 arena 出池；ctx/词（站点文本首词）/槽名表。
        let mut new_arena = ARENA_POOL.with(|pool| {
            let mut pool = pool.borrow_mut();
            match pool.pop() {
                Some(mut a) => {
                    a.clear();
                    a
                }
                None => Vec::new(),
            }
        });
        std::mem::swap(&mut old.arena, &mut new_arena);
        old.tpl = tpl;
        old.fast_slot_names = fast_slot_names;
        old.nparams = nparams;
        old.word = Some(
            old.site_text(site as u32)
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .to_string(),
        );
        old.has_interp_frame = false;
        // slot_base 不变——同深度 = 同槽区，被调 impl 入口重算亦得同值。
        // 4) 实参转挂进新 arena，写回 SCRATCH。
        for (i, v) in vals.iter().enumerate() {
            let w = old.tag_value(v);
            // SAFETY: SCRATCH 固定 1KiB 暂存区。
            #[allow(unsafe_code)]
            unsafe {
                core::ptr::write_unaligned((scratch + (i as i32) * 8) as *mut i64, w);
            }
        }
        WasmSession::direct_flag_write(1);
        0
    })
}

/// C2a 帧协议——退帧合并式（先转挂后弹帧，原子完成）：val 是被调帧
/// arena 句柄——先在被调帧（当时栈顶）解值，弹帧并向上传播错误态
///（v2 同会话共享 pending；帧拆分后 pending/exit 留在被调帧，不传播
/// 则调用方 fail_path 与钩子 decode 拿到 None——错误消息退化为
/// "jit execution error"），再把值 tag 进调用方帧 arena，最后回收
/// 被调 arena。**顺序不可拆**：RETAIN/LEAVE 两段式会把句柄 tag 进被
/// 调 arena，LEAVE 回收后句柄悬垂（堆值直连返回实测失败）。
pub fn abi_frame_retain_leave(val: i64) -> i64 {
    SESSIONS.with(|st| {
        let mut st = st.borrow_mut();
        // 1) 被调帧（当时栈顶）：解值 + 取错误态。
        let Some(callee) = st.last_mut() else {
            return abi::ERR_SENTINEL;
        };
        let v = callee.value_of(val);
        let pending = callee.pending.take();
        let pending_exit = callee.pending_exit.take();
        let (gf, hb, be) = (
            callee.guard_fallbacks,
            callee.host_bounces,
            callee.backedges,
        );
        // 2) 弹帧。
        let Some(mut popped) = st.pop() else {
            return abi::ERR_SENTINEL;
        };
        // 3) 调用方帧：传播 + 转挂。
        let Some(top) = st.last_mut() else {
            return abi::ERR_SENTINEL;
        };
        if top.pending.is_none() {
            top.pending = pending;
        }
        if top.pending_exit.is_none() {
            top.pending_exit = pending_exit;
        }
        top.guard_fallbacks = top.guard_fallbacks.saturating_add(gf);
        top.host_bounces = top.host_bounces.saturating_add(hb);
        top.backedges = top.backedges.saturating_add(be);
        let handle = top.tag_value(&v);
        // 4) 回收被调 arena。
        popped.arena.clear();
        ARENA_POOL.with(|pool| {
            let mut pool = pool.borrow_mut();
            if pool.len() < 8 {
                pool.push(std::mem::take(&mut popped.arena));
            }
        });
        handle
    })
}

pub fn abi_sync_var(name_h: i32) -> i64 {
    with_top(|s| {
        let name = s.const_name(name_h);
        // C2b2：直连帧局部名 → 槽直读（名字读落错帧的残余路径封死）。
        if let Some(k) = s.frame_local_slot(&name) {
            let w = s.slot_read(k);
            return if w == 0 { 0 } else { w };
        }
        match s.irp().jit_read_var_ref(&name) {
            Ok(v) => s.tag_value(&v),
            Err(_) => 0,
        }
    })
    .unwrap_or(0)
}

/// Emit the 25 bare `#[no_mangle] pub extern "C" fn rtcl_jit_*` exports
/// directly in a Wasm `cdylib` crate (`rtcl-wasm` or `rtcl-wasi`) so `wasm-ld`
/// exports them directly for zero-trampoline Wasm-to-Wasm calls.
#[macro_export]
macro_rules! export_wasm_abi {
    () => {
        #[no_mangle]
        pub extern "C" fn rtcl_jit_box(v: i64) -> i32 {
            $crate::wasm_abi::abi_box(v)
        }
        #[no_mangle]
        pub extern "C" fn rtcl_jit_box_float(v: f64) -> i32 {
            $crate::wasm_abi::abi_box_float(v)
        }
        #[no_mangle]
        pub extern "C" fn rtcl_jit_binary_op(op: i32, a: i64, b: i64) -> i64 {
            $crate::wasm_abi::abi_binary_op(op, a, b)
        }
        #[no_mangle]
        pub extern "C" fn rtcl_jit_get_var(name_h: i32) -> i64 {
            $crate::wasm_abi::abi_get_var(name_h)
        }
        #[no_mangle]
        pub extern "C" fn rtcl_jit_set_var(name_h: i32, v: i64) -> i32 {
            $crate::wasm_abi::abi_set_var(name_h, v)
        }
        #[no_mangle]
        pub extern "C" fn rtcl_jit_call(cmd_id: i32, site: i32, argc: i32) -> i64 {
            $crate::wasm_abi::abi_call(cmd_id, site, argc)
        }
        #[no_mangle]
        pub extern "C" fn rtcl_jit_set_result(v: i64) {
            $crate::wasm_abi::abi_set_result(v)
        }
        #[no_mangle]
        pub extern "C" fn rtcl_jit_refuel() -> i64 {
            $crate::wasm_abi::abi_refuel()
        }
        #[no_mangle]
        pub extern "C" fn rtcl_jit_fail(fail_id: i32) -> i32 {
            $crate::wasm_abi::abi_fail(fail_id)
        }
        #[no_mangle]
        pub extern "C" fn rtcl_jit_bool_test(v: i64) -> i64 {
            $crate::wasm_abi::abi_bool_test(v)
        }
        #[no_mangle]
        pub extern "C" fn rtcl_jit_incr_var(name_h: i32, delta: i64) -> i64 {
            $crate::wasm_abi::abi_incr_var(name_h, delta)
        }
        #[no_mangle]
        pub extern "C" fn rtcl_jit_push_const(idx: i32) -> i64 {
            $crate::wasm_abi::abi_push_const(idx)
        }
        #[no_mangle]
        pub extern "C" fn rtcl_jit_exit(code: i32) {
            $crate::wasm_abi::abi_exit(code)
        }
        #[no_mangle]
        pub extern "C" fn rtcl_jit_concat_n(base: i32, n: i32) -> i64 {
            $crate::wasm_abi::abi_concat_n(base, n)
        }
        #[no_mangle]
        pub extern "C" fn rtcl_jit_foreach_start(info_idx: i32, base: i32, ngroups: i32) -> i64 {
            $crate::wasm_abi::abi_foreach_start(info_idx, base, ngroups)
        }
        #[no_mangle]
        pub extern "C" fn rtcl_jit_foreach_bind(info_idx: i32, iter: i32) -> i64 {
            $crate::wasm_abi::abi_foreach_bind(info_idx, iter)
        }
        #[no_mangle]
        pub extern "C" fn rtcl_jit_foreach_collect(v: i64) {
            $crate::wasm_abi::abi_foreach_collect(v)
        }
        #[no_mangle]
        pub extern "C" fn rtcl_jit_foreach_end() -> i64 {
            $crate::wasm_abi::abi_foreach_end()
        }
        #[no_mangle]
        pub extern "C" fn rtcl_jit_eval_script(v: i64) -> i64 {
            $crate::wasm_abi::abi_eval_script(v)
        }
        #[no_mangle]
        pub extern "C" fn rtcl_jit_eval_expr(v: i64) -> i64 {
            $crate::wasm_abi::abi_eval_expr(v)
        }
        #[no_mangle]
        pub extern "C" fn rtcl_jit_lappend_var(name_h: i32, v: i64) -> i64 {
            $crate::wasm_abi::abi_lappend_var(name_h, v)
        }
        #[no_mangle]
        pub extern "C" fn rtcl_jit_call_argv(base: i32, argc: i32, site: i32) -> i64 {
            $crate::wasm_abi::abi_call_argv(base, argc, site)
        }
        #[no_mangle]
        pub extern "C" fn rtcl_jit_resolve_proc(site: i32, argc: i32, base: i32) -> i64 {
            $crate::wasm_abi::abi_resolve_proc(site, argc, base)
        }
        #[no_mangle]
        pub extern "C" fn rtcl_jit_proc_exit_frame(slot: i32) {
            $crate::wasm_abi::abi_proc_exit_frame(slot)
        }
        #[no_mangle]
        pub extern "C" fn rtcl_jit_sync_var(name_h: i32) -> i64 {
            $crate::wasm_abi::abi_sync_var(name_h)
        }
        #[no_mangle]
        pub extern "C" fn rtcl_jit_frame_enter(
            slot: i32,
            entry_id: i32,
            argc: i32,
            scratch: i32,
        ) -> i32 {
            $crate::wasm_abi::abi_frame_enter(slot, entry_id, argc, scratch)
        }
        #[no_mangle]
        pub extern "C" fn rtcl_jit_frame_retain_leave(val: i64) -> i64 {
            $crate::wasm_abi::abi_frame_retain_leave(val)
        }
        // funs[27]：FRAME_LEAVE 独立退帧已并入 frame_retain_leave（26）
        // ——槽位编号对齐保留，无实现体（调用即无操作）。
        #[no_mangle]
        pub extern "C" fn rtcl_jit_frame_leave() {}
        // funs[28]：C2d 跨成员尾调——栈顶帧原地替换（emit 端 call_indirect
        // funs::FRAME_TAIL_REPLACE）。
        #[no_mangle]
        pub extern "C" fn rtcl_jit_frame_tail_replace(
            entry_id: i32,
            argc: i32,
            scratch: i32,
            site: i32,
        ) -> i32 {
            $crate::wasm_abi::abi_frame_tail_replace(entry_id, argc, scratch, site)
        }
    };
}
