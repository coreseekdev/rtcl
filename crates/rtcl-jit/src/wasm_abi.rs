//! Shared ABI v2.1 bare `extern "C"` host exports for Wasm-in-Wasm JIT execution
//! (consumed by both browser `rtcl-wasm` and WASI `rtcl-wasi`).
//!
//! Architecture (统一 AOT 风格模块契约):
//! - 每个编译产物是独立的 AOT 风格 wasm 模块（直接 `rtcl.*` import；
//!   普通模块自有线性内存，fast 层按 AOT fast 契约 import host
//!   memory/table/globals）。不再有 handler-table / 共享 guest 内存模式。
//! - wasm-host 的 JS 桥（www/jit-host.mjs）在宿主侧完成模块内存 ↔ guest
//!   暂存区（`JIT_MEM_BUF`）的指针参数搬运；值句柄/arena/会话仍在本模块
//!   的 guest 运行时。
//! - Sessions live on a stack (`SESSIONS: Vec<WasmSession>`), supporting nested
//!   and recursive JIT proc calls cleanly with RAII teardown and `jit_call_in_flight`
//!   reentrancy protection.
//! - 帧符号表与 bytecode VM 共用 `rtcl_vm::interp::frame_model::FrameSymbolTable`；
//!   wasm fast 帧的 BP/SP（`slot_base`）与 VM 的 `frame_bp`/`frame_sp` 同构，
//!   供栈回溯/局部变量内省按符号表解析。
//! - Every slow-path guard fallback (`binary_op`, `bool_test`) and host bounce
//!   increments session telemetry, which feeds directly back into [`crate::cost::RuntimeProfile`]
//!   so [`crate::cost::CostOracle`] can dynamically demote guard-heavy procs back
//!   to the interpreter.

#![allow(unsafe_code)]

use crate::abi;
use crate::ir::FailInfo;
use rtcl_core::value::Value;
use rtcl_core::{Error, Interp};
use rtcl_ir::bytecode::{ByteCode, ForeachInfo, SrcSpan};
use rtcl_vm::interp::frame_model::FrameSymbolTable;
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
    FAST_INVOKE.with(|cell| {
        if let Ok(mut cell) = cell.try_borrow_mut() {
            *cell = Some(f);
        }
    });
}

/// Host-provided fast dispatcher；`None` = 未接线（调用方回落 classic）。
#[inline]
pub fn fast_invoke(entry: i32, slot: i32, argc: i32, argv: i32) -> Option<i64> {
    let f = FAST_INVOKE
        .with(|cell| cell.try_borrow().ok().and_then(|c| *c))?;
    Some(f(entry, slot, argc, argv))
}

/// Stable linear-memory base address of the shared JIT scratch/cache buffer.
/// Lazily allocates the 135,168-byte buffer on first call.
pub fn jit_mem_base() -> u32 {
    JIT_MEM_BUF.with(|cell| {
        let Ok(mut cell) = cell.try_borrow_mut() else {
            return 0;
        };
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

fn make_arena(consts: &[String], locals: &[String]) -> (Vec<Value>, usize) {
    let mut arena = vec![Value::unset(), Value::unset(), Value::empty()];
    for c in consts {
        arena.push(Value::from_str(c));
    }
    for l in locals {
        arena.push(Value::from_str(l));
    }
    let base = arena.len();
    (arena, base)
}

impl SessionTemplate {
    fn from_parts(
        consts: &[String],
        locals: &[String],
        fails: Rc<[FailInfo]>,
        sites: Vec<SrcSpan>,
        lines: Vec<u32>,
        source: Rc<str>,
        infos: Vec<ForeachInfo>,
        refuel_chunk: i64,
    ) -> Self {
        let (arena, arena_base) = make_arena(consts, locals);
        Self {
            arena,
            arena_base,
            consts: consts.to_vec(),
            local_names: locals.to_vec(),
            fails,
            sites,
            lines,
            source,
            infos,
            refuel_chunk,
        }
    }

    pub fn new(bc: &ByteCode, fails: Rc<[FailInfo]>, refuel_chunk: i64) -> Self {
        let infos = (0..bc.foreach_info_len())
            .filter_map(|i| bc.foreach_info(i).cloned())
            .collect();
        let sites = bc.sites.iter().map(|s| s.text).collect();
        let lines = bc.sites.iter().map(|s| s.line).collect();
        Self::from_parts(
            bc.constants(),
            bc.locals(),
            fails,
            sites,
            lines,
            Rc::clone(&bc.source),
            infos,
            refuel_chunk,
        )
    }

    /// bundle 统一表构建（跨成员直连）：全部成员共享一份模板——常量
    /// 池/locals/站点/info 为 bundle 级合并表（发射端经 `RemapOff` 重
    /// 映射），直连调用词已由 bundler 追加在实常量段尾。自递归/跨成员
    /// 直连进入的单元在调用方会话语境下解析，名字柄跨成员一致。
    pub fn from_unified(u: &crate::bundle::BundleUnified, refuel_chunk: i64) -> Self {
        Self::from_parts(
            &u.consts,
            &u.locals,
            u.fails.clone().into(),
            u.sites.clone(),
            u.lines.clone(),
            Rc::clone(&u.source),
            u.infos.clone(),
            refuel_chunk,
        )
    }
}

thread_local! {
    /// Recycled per-call value arenas: `acquire` clones the template prefix
    /// into a pooled buffer (memcpy, zero heap allocation), `release`
    /// truncates back and returns it. Removes the two per-call `Vec`
    /// allocations the previous design paid on every Wasm proc call.
    static ARENA_POOL: RefCell<Vec<Vec<Value>>> = const { RefCell::new(Vec::new()) };
}

fn take_arena_buf() -> Vec<Value> {
    ARENA_POOL.with(|pool| {
        pool.try_borrow_mut()
            .ok()
            .and_then(|mut p| p.pop())
            .unwrap_or_default()
    })
}

fn release_arena_buf(buf: &mut Vec<Value>) {
    buf.clear();
    ARENA_POOL.with(|pool| {
        if let Ok(mut pool) = pool.try_borrow_mut() {
            if pool.len() < 8 {
                pool.push(std::mem::take(buf));
            }
        }
    });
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
    /// 本单元 fast 槽名表（槽下标 ↔ 局部名；与 bytecode VM 共用
    /// frame_model::FrameSymbolTable 抽象）。
    pub(crate) fast_slot_names: FrameSymbolTable,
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
        let arena = take_arena_buf();
        Self {
            interp,
            tpl,
            slot: usize::MAX,
            has_interp_frame: true,
            word: None,
            slot_base: 0,
            fast_slot_names: FrameSymbolTable::default(),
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
        self.fast_slot_names.slot_of(name)
    }

    fn site_word(&self, site: i32) -> Option<String> {
        self.site_text(site as u32)
            .split_whitespace()
            .next()
            .map(str::to_string)
    }

    fn local_slot(&self, name_h: i32) -> (String, Option<usize>) {
        let name = self.const_name(name_h);
        let slot = self.frame_local_slot(&name);
        (name, slot)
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
        slot.cloned()
            .map(|c| if c.is_unset() { Value::empty() } else { c })
            .unwrap_or_else(Value::empty)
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

    /// 记 pending 错误并返回 ABI 哨兵。
    fn fail_sentinel(&mut self, e: Error) -> i64 {
        self.pending = Some(e);
        abi::ERR_SENTINEL
    }

    #[inline]
    fn bump_host(&mut self) {
        self.host_bounces = self.host_bounces.saturating_add(1);
    }

    #[inline]
    fn bump_guard(&mut self) {
        self.guard_fallbacks = self.guard_fallbacks.saturating_add(1);
        self.host_bounces = self.host_bounces.saturating_add(1);
    }

    #[inline]
    fn tag_or_fail(&mut self, r: Result<Value, Error>) -> i64 {
        match r {
            Ok(v) => self.tag_value(&v),
            Err(e) => self.fail_sentinel(e),
        }
    }

    fn box_push(&mut self, v: Value) -> i32 {
        self.bump_host();
        let idx = self.arena.len();
        self.arena.push(v);
        (idx as i32) << 1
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
        if n == 0 || base == 0 {
            return Vec::new();
        }
        let ptr = base as usize as *const i64;
        (0..n)
            .map(|i| {
                let w = unsafe { core::ptr::read_unaligned(ptr.add(i)) };
                self.value_of(w)
            })
            .collect()
    }

    fn binary_op(&mut self, op: i32, a: i64, b: i64) -> Result<Value, Error> {
        let va = self.value_of(a);
        let vb = self.value_of(b);
        crate::ops_shared::binary_op_values(op, &va, &vb)
    }
}

/// RAII guard pushing a [`WasmSession`] onto the thread-local session stack
/// and toggling `rtcl_vm::interp::set_jit_call_in_flight`.
pub struct SessionGuard {
    prev_in_flight: bool,
    finished: bool,
    active: bool,
}

impl SessionGuard {
    pub fn push(session: WasmSession) -> Self {
        let prev_in_flight = rtcl_vm::interp::jit_call_in_flight();
        rtcl_vm::interp::set_jit_call_in_flight(true);
        let mut slot = Some(session);
        let active = SESSIONS.with(|st| match st.try_borrow_mut() {
            Ok(mut st) => {
                if let Some(session) = slot.take() {
                    st.push(session);
                    true
                } else {
                    false
                }
            }
            Err(_) => false,
        });
        if !active {
            rtcl_vm::interp::set_jit_call_in_flight(prev_in_flight);
        }
        Self {
            prev_in_flight,
            finished: !active,
            active,
        }
    }

    /// Whether this guard actually pushed a session. Callers must fall back
    /// to the interpreter when false (session stack busy).
    #[inline]
    pub fn is_active(&self) -> bool {
        self.active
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
        let mut pending: Vec<(String, Value)> = Vec::new();
        let mut addr = 0usize;
        SESSIONS.with(|st| {
            let Ok(mut st) = st.try_borrow_mut() else { return };
            let Some(s) = st.last_mut() else { return };
            addr = s.interp as usize;
            for (k, &const_idx) in l2_consts.iter().enumerate() {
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
                if state == 2 {
                    let name = s.const_name(crate::abi::const_handle(const_idx) as i32);
                    let val = s.value_of(word);
                    pending.push((name, val));
                }
            }
        });
        if addr == 0 || pending.is_empty() {
            return;
        }
        // SAFETY: session stack keeps the Interp alive for the duration of
        // the call; the borrow is released before invoking set_var (traces
        // may re-enter the JIT and push/pop nested sessions).
        let interp = unsafe { &mut *(addr as *mut Interp) };
        for (name, val) in pending {
            let _ = interp.set_var(&name, val);
        }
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
            core::ptr::write_unaligned(base as *mut i64, 0); // argv[0] 占位
        }
        let addr = with_top(|s| s.interp as usize)
            .ok_or_else(|| Error::Msg("fast marshal: no session".into()))?;
        for (i, name) in param_names.iter().take(np as usize).enumerate() {
            // SAFETY: the active session keeps the Interp alive; release the
            // SESSIONS borrow before calling into the interpreter.
            let v = unsafe { &mut *(addr as *mut Interp) }.jit_read_var_ref(name)?;
            let word = with_top(|s| s.tag_value(&v)).unwrap_or(abi::ERR_SENTINEL);
            if word == abi::ERR_SENTINEL {
                return Err(Error::Msg("fast marshal: tag failed".into()));
            }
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
        self.finish_with(|s| Some(s.value_of(val)))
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
        self.finish_with(|s| s.result.take())
    }

    fn finish_with(
        &mut self,
        result: impl FnOnce(&mut WasmSession) -> Option<Value>,
    ) -> SessionOutcome {
        self.finished = true;
        rtcl_vm::interp::set_jit_call_in_flight(self.prev_in_flight);
        if !self.active {
            return SessionOutcome::default();
        }
        SESSIONS.with(|st| {
            let Ok(mut st) = st.try_borrow_mut() else {
                return SessionOutcome::default();
            };
            let Some(mut s) = st.pop() else {
                return SessionOutcome::default();
            };
            // 先解值（句柄可能指向会话 tail arena），再回收 arena。
            let result = result(&mut s);
            release_arena_buf(&mut s.arena);
            SessionOutcome {
                result,
                pending: s.pending.take(),
                pending_exit: s.pending_exit.take(),
                guard_fallbacks: s.guard_fallbacks,
                host_bounces: s.host_bounces,
                backedges: s.backedges,
            }
        })
    }
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        if !self.finished && self.active {
            rtcl_vm::interp::set_jit_call_in_flight(self.prev_in_flight);
            SESSIONS.with(|st| {
                if let Ok(mut st) = st.try_borrow_mut() {
                    let _ = st.pop();
                }
            });
        }
    }
}

/// 栈顶会话的一次性访问（marshal 用；Err 穿透返回调用方）。
fn self_session<T>(f: impl FnOnce(&mut WasmSession) -> Result<T, Error>) -> Result<T, Error> {
    SESSIONS.with(|st| match st.try_borrow_mut() {
        Ok(mut st) => match st.last_mut() {
            Some(s) => f(s),
            None => Err(Error::Msg("fast marshal: no session".into())),
        },
        Err(_) => Err(Error::Msg("jit session busy".into())),
    })
}

#[inline]
fn with_top<R>(f: impl FnOnce(&mut WasmSession) -> R) -> Option<R> {
    SESSIONS.with(|st| {
        let mut st = st.try_borrow_mut().ok()?;
        st.last_mut().map(f)
    })
}

#[inline]
fn top_abi<R>(default: R, f: impl FnOnce(&mut WasmSession) -> R) -> R {
    with_top(f).unwrap_or(default)
}

// ── ABI v2.1 implementation functions (re-exported via `export_wasm_abi!`) ─────

macro_rules! abi_fn {
    ($name:ident($($arg:ident: $ty:ty),*) -> $ret:ty, $default:expr, |$s:ident| $body:block) => {
        pub fn $name($($arg: $ty),*) -> $ret {
            top_abi($default, |$s| $body)
        }
    };
}

pub fn abi_box(v: i64) -> i32 {
    top_abi(abi::EMPTY_HANDLE as i32, |s| s.box_push(Value::from_int(v)))
}

abi_fn!(
    abi_box_float(v: f64) -> i32,
    abi::EMPTY_HANDLE as i32,
    |s| { s.box_push(Value::from_float(v)) }
);

abi_fn!(
    abi_binary_op(op: i32, a: i64, b: i64) -> i64,
    abi::ERR_SENTINEL,
    |s| {
        s.bump_guard();
        let r = s.binary_op(op, a, b);
        let tagged = s.tag_or_fail(r);
        // 布尔值域 op（比较/逻辑 14..=23）归一为 imm 0/1——与 native
        // `Host::binary_op_raw` 同律：VM 的 op_eq/op_rel 返回 cached Bool
        // `Value`（非 imm 堆对象），tag_value 会把 false/true 编码成两个
        // 非 1 的 handle，下游 BoolOfBool/BoolTest 的 tagged-0/1 假设会
        // 把 false 当 true（fast 循环条件恒真）。
        if (14..=23).contains(&op) && tagged != abi::ERR_SENTINEL {
            if let Some(i) = s.value_of(tagged).as_int() {
                return abi::tag_imm(i.clamp(0, 1));
            }
        }
        tagged
    }
);

pub fn abi_get_var(name_h: i32) -> i64 {
    let Some((name, slot, addr)) = with_top(|s| {
        let (name, slot) = s.local_slot(name_h);
        (name, slot, s.interp as usize)
    }) else {
        return abi::ERR_SENTINEL;
    };
    if let Some(k) = slot {
        let w = with_top(|s| s.slot_read(k)).unwrap_or(0);
        if w != 0 {
            return w;
        }
        with_top(|s| {
            s.pending = Some(Error::runtime(
                format!("can't read \"{name}\": no such variable"),
                rtcl_vm::ErrorCode::NotFound,
            ));
        });
        return abi::ERR_SENTINEL;
    }
    if addr == 0 {
        return abi::ERR_SENTINEL;
    }
    // SAFETY: the active session keeps the Interp alive; release the
    // SESSIONS borrow before calling into the interpreter.
    let r = unsafe { &mut *(addr as *mut Interp) }.jit_read_var_ref(&name);
    with_top(|s| s.tag_or_fail(r)).unwrap_or(abi::ERR_SENTINEL)
}

pub fn abi_set_var(name_h: i32, v: i64) -> i32 {
    let Some((name, slot, addr, val)) = with_top(|s| {
        let (name, slot) = s.local_slot(name_h);
        let val = s.value_of(v);
        (name, slot, s.interp as usize, val)
    }) else {
        return 1;
    };
    // C2b2：直连帧局部名 → 帧槽直写 + 脏位（值不落 interp——本帧
    // 无 interp 帧，名字写本来就会落错帧）。
    if let Some(k) = slot {
        let w = if v == abi::ERR_SENTINEL { 0 } else { v };
        return with_top(|s| {
            s.slot_write(k, w);
            0
        })
        .unwrap_or(1);
    }
    if addr == 0 {
        return 1;
    }
    // SAFETY: active session keeps Interp alive; borrow released first.
    match unsafe { &mut *(addr as *mut Interp) }.set_var(&name, val) {
        Ok(_) => 0,
        Err(e) => {
            with_top(|s| s.pending = Some(e));
            1
        }
    }
}

pub fn abi_call(_cmd_id: i32, site: i32, _argc: i32) -> i64 {
    detached_call(
        |s| {
            s.bump_host();
            Some((s.interp as usize, s.site_text(site as u32).to_string()))
        },
        |irp, text| irp.eval(&text),
    )
}

abi_fn!(abi_set_result(v: i64) -> (), (), |s| {
    s.result = Some(s.value_of(v));
});

pub fn abi_refuel() -> i64 {
    let Some((addr, chunk)) = with_top(|s| {
        s.backedges = s.backedges.saturating_add(s.tpl.refuel_chunk.max(1) as u32);
        (s.interp as usize, s.tpl.refuel_chunk)
    }) else {
        return 0;
    };
    if addr == 0 {
        return 0;
    }
    // SAFETY: active session keeps Interp alive; borrow released first.
    if let Err(e) = crate::ops_shared::charge_chunk(unsafe { &mut *(addr as *mut Interp) }, chunk) {
        with_top(|s| s.pending = Some(e));
        return abi::ERR_SENTINEL;
    }
    0
}

abi_fn!(abi_fail(fail_id: i32) -> i32, 0, |s| {
    let _ = s.tpl.fails.get(fail_id as usize);
    let Some(e) = s.pending.as_ref() else {
        return 0;
    };
    let k = crate::ops_shared::classify_control(e);
    if k != 0 {
        k
    } else if e.is_return() {
        5
    } else if e.is_exit() {
        6
    } else {
        0
    }
});

abi_fn!(abi_bool_test(v: i64) -> i64, abi::ERR_SENTINEL, |s| {
    s.bump_guard();
    let val = s.value_of(v);
    match rtcl_vm::types::expr_funcs::strict_bool(&val) {
        Ok(b) => abi::tag_imm(i64::from(b)),
        Err(e) => s.fail_sentinel(e),
    }
});

pub fn abi_incr_var(name_h: i32, delta: i64) -> i64 {
    detached_call(
        |s| {
            s.bump_host();
            let name = s.const_name(name_h);
            Some((s.interp as usize, (name, abi::untag(delta))))
        },
        |irp, (name, delta)| irp.incr_var(&name, delta),
    )
}

pub fn abi_push_const(idx: i32) -> i64 {
    abi::const_handle(idx as u32)
}

abi_fn!(abi_exit(code: i32) -> (), (), |s| {
    s.pending_exit = Some(code);
    s.pending = Some(Error::exit(Some(code)));
});

abi_fn!(
    abi_concat_n(base: i32, n: i32) -> i64,
    abi::ERR_SENTINEL,
    |s| {
        s.bump_host();
        let vals = s.read_words_from_mem(base, n);
        let out: String = vals.iter().map(|v| v.as_str()).collect();
        let res = Value::from_str(&out);
        s.tag_value(&res)
    }
);

fn foreach_info(s: &mut WasmSession, info_idx: i32) -> Option<ForeachInfo> {
    let info = s.tpl.infos.get(info_idx as usize).cloned();
    if info.is_none() {
        s.pending = Some(Error::Msg("jit: bad foreach info".into()));
    }
    info
}

abi_fn!(
    abi_foreach_start(info_idx: i32, base: i32, ngroups: i32) -> i64,
    abi::ERR_SENTINEL,
    |s| {
        s.bump_host();
        let Some(info) = foreach_info(s, info_idx) else {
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
            max_iters = max_iters.max(elems.len().div_ceil(nvars));
            lists.push(elems);
        }
        let collected = info.lmap.then(Vec::new);
        s.foreaches.push(ForeachState { lists, collected });
        abi::tag_imm(max_iters as i64)
    }
);

pub fn abi_foreach_bind(info_idx: i32, iter: i32) -> i64 {
    let mut nonlocal: Vec<(String, Value)> = Vec::new();
    let mut addr = 0usize;
    let ok = with_top(|s| {
        s.bump_host();
        let Some(info) = foreach_info(s, info_idx) else {
            return false;
        };
        let it = iter.max(0) as usize;
        let assignments: Vec<(String, Value)> = {
            let Some(st) = s.foreaches.last() else {
                return false;
            };
            let mut pairs = Vec::new();
            for (gi, g) in info.groups.iter().enumerate() {
                let nvars = g.len();
                let list = st.lists.get(gi);
                for (vi, vspec) in g.iter().enumerate() {
                    let names = if let Some(slot) = vspec.slot {
                        s.tpl.local_names.get(slot as usize)
                    } else {
                        s.tpl.consts.get(vspec.name_idx as usize)
                    };
                    let val = list
                        .and_then(|l| l.get(it * nvars + vi))
                        .cloned()
                        .unwrap_or_else(Value::empty);
                    pairs.push((names.cloned().unwrap_or_default(), val));
                }
            }
            pairs
        };
        addr = s.interp as usize;
        for (name, val) in assignments {
            // C2c2：直连帧局部名 → 帧槽直写（循环变量 = 本帧局部——
            // 名字写落 interp 会落错帧；路由后 foreach 闸随即可删）。
            if let Some(k) = s.frame_local_slot(&name) {
                let w = s.tag_value(&val);
                s.slot_write(k, w);
                continue;
            }
            nonlocal.push((name, val));
        }
        true
    })
    .unwrap_or(false);
    if !ok {
        return abi::ERR_SENTINEL;
    }
    if !nonlocal.is_empty() {
        if addr == 0 {
            return abi::ERR_SENTINEL;
        }
        // SAFETY: active session keeps Interp alive; borrow released first.
        let interp = unsafe { &mut *(addr as *mut Interp) };
        for (name, val) in nonlocal {
            if let Err(e) = interp.set_var(&name, val) {
                with_top(|s| s.pending = Some(e));
                return abi::ERR_SENTINEL;
            }
        }
    }
    abi::tag_imm(0)
}

abi_fn!(abi_foreach_collect(v: i64) -> (), (), |s| {
    let val = s.value_of(v);
    if let Some(col) = s.foreaches.last_mut().and_then(|st| st.collected.as_mut()) {
        col.push(val);
    }
});

abi_fn!(abi_foreach_end() -> i64, abi::EMPTY_HANDLE, |s| {
    let Some(items) = s.foreaches.pop().and_then(|st| st.collected) else {
        return abi::EMPTY_HANDLE;
    };
    let list = Value::from_list(&items);
    s.tag_value(&list)
});

fn detach_result(r: Result<Value, Error>) -> i64 {
    match r {
        Ok(v) => top_abi(abi::ERR_SENTINEL, |s| s.tag_value(&v)),
        Err(e) => top_abi(abi::ERR_SENTINEL, |s| {
            s.pending = Some(e);
            abi::ERR_SENTINEL
        }),
    }
}

/// eval 类宿主交互的**三段协议**（会话栈借用拆分）：
/// 1. 短借用取会话数据（interp 指针 + 实参/站点文本）→ 立即释放；
/// 2. **无借用**运行 interp 调度——经典嵌套调用（eval → 命令分派 →
///    钩子 → `SessionGuard::push`）与本借用不再冲突（旧实现的
///    with_top(eval) 在嵌套 push 上 RefCell 已借 panic——t5 经典自调
///    实证；直连时代之前无经典嵌套测试覆盖）；
/// 3. 重借用 tag 结果 / 记 pending（嵌套 push/pop 对称，栈顶不变）。
fn detached_call<T>(
    prepare: impl FnOnce(&mut WasmSession) -> Option<(usize, T)>,
    run: impl FnOnce(&mut Interp, T) -> Result<Value, Error>,
) -> i64 {
    let Some((addr, arg)) = with_top(prepare).flatten() else {
        return abi::ERR_SENTINEL;
    };
    if addr == 0 {
        return abi::ERR_SENTINEL;
    }
    // SAFETY: 栈顶会话在 eval 期间保持存活（嵌套只在其上 push/pop），
    // interp 生命周期由调用方 Rust 栈帧保证（WasmSession 同款裸指针）。
    let interp = unsafe { &mut *(addr as *mut Interp) };
    let r = run(interp, arg);
    detach_result(r)
}

fn eval_detached(v: i64, expr: bool) -> i64 {
    let run: fn(&mut Interp, String) -> Result<Value, Error> = if expr {
        |irp, src| irp.eval_expr(&src)
    } else {
        |irp, src| irp.eval(&src)
    };
    detached_call(
        |s| {
            s.bump_host();
            let src = s.value_of(v).as_str().to_string();
            Some((s.interp as usize, src))
        },
        run,
    )
}

pub fn abi_eval_script(v: i64) -> i64 {
    eval_detached(v, false)
}

pub fn abi_eval_expr(v: i64) -> i64 {
    eval_detached(v, true)
}

pub fn abi_lappend_var(name_h: i32, v: i64) -> i64 {
    detached_call(
        |s| {
            s.bump_host();
            let name = s.const_name(name_h);
            let elem = s.value_of(v);
            Some((s.interp as usize, (name, elem)))
        },
        |irp, (name, elem)| {
            let args = [Value::from_str("lappend"), Value::from_str(&name), elem];
            irp.dispatch_values(&args)
        },
    )
}

pub fn abi_call_argv(base: i32, argc: i32, _site: i32) -> i64 {
    // dispatch_values 同走三段协议——被调方可为任意 Tcl 级代码（proc/
    // namespace eval/trace），嵌套钩子 push 不与本借用冲突。
    detached_call(
        |s| {
            s.bump_host();
            Some((s.interp as usize, s.read_words_from_mem(base, argc)))
        },
        |irp, words| irp.dispatch_values(&words),
    )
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
    let Some((addr, word)) = with_top(|s| {
        if s.has_interp_frame {
            return None;
        }
        s.word
            .as_ref()
            .map(|word| (s.interp as usize, format!("procedure \"{word}\"")))
    })
    .flatten()
    else {
        return;
    };
    if addr == 0 {
        return;
    }
    // SAFETY: active session keeps Interp alive; borrow released first.
    unsafe { &mut *(addr as *mut Interp) }.jit_err_exit_frame(&word);
}

/// C2a 帧协议——直连臂入帧：按 (表槽, 成员 entry_id) 解析被调单元
/// ctx（SessionTemplate）。SCRATCH 里的 tagged 实参词是**调用方帧**
/// arena 下标——入帧后失效，故内置三段转挂：
///   1. 调用方帧（当时栈顶）：借 interp + 按值读出 argc 个实参；
///   2. 推被调帧（jit_frame_ctx_push）；
///   3. 被调帧（新栈顶）：tag_value 重挂写回 SCRATCH。
/// 返回 0 = 入帧成功；非 0 = 失败（发射端回落宿主分派）。
fn split_frame_ctx(
    fc: Rc<crate::wasm_host::FrameCtx>,
) -> (Rc<SessionTemplate>, FrameSymbolTable, u32) {
    match Rc::try_unwrap(fc) {
        Ok(fc) => (fc.tpl, fc.fast_slot_names, fc.nparams),
        Err(rc) => (Rc::clone(&rc.tpl), rc.fast_slot_names.clone(), rc.nparams),
    }
}

fn resolve_frame_ctx(
    slot: usize,
    entry_id: i32,
) -> Option<(Rc<SessionTemplate>, FrameSymbolTable, u32)> {
    let fc = crate::wasm_host::jit_frame_ctx_tpl(slot, entry_id).ok()?;
    Some(split_frame_ctx(fc))
}

fn read_scratch_vals(s: &WasmSession, scratch: i32, n: usize) -> Vec<Value> {
    (0..n)
        .map(|i| {
            #[allow(unsafe_code)]
            let w = unsafe { core::ptr::read_unaligned((scratch + (i as i32) * 8) as *const i64) };
            s.value_of(w)
        })
        .collect()
}

fn write_scratch_vals(s: &mut WasmSession, scratch: i32, vals: &[Value]) {
    for (i, v) in vals.iter().enumerate() {
        let w = s.tag_value(v);
        #[allow(unsafe_code)]
        unsafe {
            core::ptr::write_unaligned((scratch + (i as i32) * 8) as *mut i64, w);
        }
    }
}

pub fn abi_frame_enter(entry_id: i32, argc: i32, scratch: i32, site: i32) -> i32 {
    let direct = site >= 0;
    let n = argc.max(0) as usize;
    let (addr, slot, word, vals) = if direct {
        let Some(packed) = with_top(|s| {
            let vals = read_scratch_vals(s, scratch, n);
            let word = s.site_word(site);
            (s.interp as usize, s.slot, word, vals)
        }) else {
            return 1;
        };
        packed
    } else {
        let Some((addr, slot, word, names)) = with_top(|s| {
            let names: Vec<String> = (0..n.saturating_sub(1))
                .map(|i| s.tpl.local_names.get(i).cloned().unwrap_or_default())
                .collect();
            (s.interp as usize, s.slot, None, names)
        }) else {
            return 1;
        };
        if addr == 0 {
            return 1;
        }
        // SAFETY: active session keeps Interp alive; borrow released first.
        let interp = unsafe { &mut *(addr as *mut Interp) };
        let mut vals = vec![Value::empty()];
        for name in names {
            vals.push(interp.jit_read_var_ref(&name).unwrap_or_else(|_| Value::empty()));
        }
        (addr, slot, word, vals)
    };
    if slot == usize::MAX {
        return 1;
    }
    let Some((tpl, fast_slot_names, nparams)) = resolve_frame_ctx(slot, entry_id) else {
        return 1;
    };
    // AOT-style modules own/import their own linear memory; host cannot
    // read module slot storage directly. Host slot paths fall back to the
    // interp frame for outer calls; direct frames keep template context.
    let slot_base = 0;
    let mut session = WasmSession::new(addr as *mut Interp, tpl);
    session.slot = slot;
    session.has_interp_frame = false;
    session.word = word;
    session.fast_slot_names = fast_slot_names;
    session.nparams = nparams;
    session.slot_base = slot_base;
    let pushed = SESSIONS.with(|st| match st.try_borrow_mut() {
        Ok(mut st) => {
            st.push(session);
            true
        }
        Err(_) => false,
    });
    if !pushed {
        return 1;
    }
    WasmSession::direct_flag_write(i32::from(direct));
    with_top(|s| write_scratch_vals(s, scratch, &vals));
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
        let Ok(mut st) = st.try_borrow_mut() else { return 1 };
        let Some(old) = st.last_mut() else {
            return 1;
        };
        let slot = old.slot;
        if slot == usize::MAX {
            return 1;
        }
        let vals = read_scratch_vals(old, scratch, argc.max(0) as usize);
        let Some((tpl, fast_slot_names, nparams)) = resolve_frame_ctx(slot, entry_id) else {
            return 1;
        };
        let mut new_arena = take_arena_buf();
        std::mem::swap(&mut old.arena, &mut new_arena);
        old.tpl = tpl;
        old.fast_slot_names = fast_slot_names;
        old.nparams = nparams;
        old.word = Some(old.site_word(site).unwrap_or_default());
        old.has_interp_frame = false;
        write_scratch_vals(old, scratch, &vals);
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
        let Ok(mut st) = st.try_borrow_mut() else { return abi::ERR_SENTINEL };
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
        release_arena_buf(&mut popped.arena);
        handle
    })
}

pub fn abi_sync_var(name_h: i32) -> i64 {
    let Some((name, slot, addr)) = with_top(|s| {
        let (name, slot) = s.local_slot(name_h);
        (name, slot, s.interp as usize)
    }) else {
        return 0;
    };
    // C2b2：直连帧局部名 → 槽直读（名字读落错帧的残余路径封死）。
    if let Some(k) = slot {
        return with_top(|s| s.slot_read(k)).unwrap_or(0);
    }
    if addr == 0 {
        return 0;
    }
    // SAFETY: active session keeps Interp alive; borrow released first.
    match unsafe { &mut *(addr as *mut Interp) }.jit_read_var_ref(&name) {
        Ok(v) => with_top(|s| s.tag_value(&v)).unwrap_or(0),
        Err(_) => 0,
    }
}

/// Generate the bare `#[no_mangle] pub extern "C" fn rtcl_jit_*` exports and
/// the corresponding `(short, export)` name table used by host binders.
#[macro_export]
macro_rules! export_wasm_abi {
    ($( $short:literal, fn $name:ident($($an:ident: $ty:ty),*) -> $ret:ty = $abi:ident($($call:ident),*); )*) => {
        pub const ABI_EXPORT_NAMES: &[(&str, &str)] = &[
            $( ($short, stringify!($name)) ),*
        ];
        $(
            #[no_mangle]
            pub extern "C" fn $name($($an: $ty),*) -> $ret {
                $crate::wasm_abi::$abi($($call),*)
            }
        )*
    };
}

pub fn abi_frame_leave() {}

export_wasm_abi!(
    "box", fn rtcl_jit_box(v: i64) -> i32 = abi_box(v);
    "box_float", fn rtcl_jit_box_float(v: f64) -> i32 = abi_box_float(v);
    "binary_op", fn rtcl_jit_binary_op(op: i32, a: i64, b: i64) -> i64 = abi_binary_op(op, a, b);
    "get_var", fn rtcl_jit_get_var(name_h: i32) -> i64 = abi_get_var(name_h);
    "set_var", fn rtcl_jit_set_var(name_h: i32, v: i64) -> i32 = abi_set_var(name_h, v);
    "call", fn rtcl_jit_call(cmd_id: i32, site: i32, argc: i32) -> i64 = abi_call(cmd_id, site, argc);
    "set_result", fn rtcl_jit_set_result(v: i64) -> () = abi_set_result(v);
    "refuel", fn rtcl_jit_refuel() -> i64 = abi_refuel();
    "fail", fn rtcl_jit_fail(fail_id: i32) -> i32 = abi_fail(fail_id);
    "bool_test", fn rtcl_jit_bool_test(v: i64) -> i64 = abi_bool_test(v);
    "incr_var", fn rtcl_jit_incr_var(name_h: i32, delta: i64) -> i64 = abi_incr_var(name_h, delta);
    "push_const", fn rtcl_jit_push_const(idx: i32) -> i64 = abi_push_const(idx);
    "exit", fn rtcl_jit_exit(code: i32) -> () = abi_exit(code);
    "concat_n", fn rtcl_jit_concat_n(base: i32, n: i32) -> i64 = abi_concat_n(base, n);
    "foreach_start", fn rtcl_jit_foreach_start(info_idx: i32, base: i32, ngroups: i32) -> i64 = abi_foreach_start(info_idx, base, ngroups);
    "foreach_bind", fn rtcl_jit_foreach_bind(info_idx: i32, iter: i32) -> i64 = abi_foreach_bind(info_idx, iter);
    "foreach_collect", fn rtcl_jit_foreach_collect(v: i64) -> () = abi_foreach_collect(v);
    "foreach_end", fn rtcl_jit_foreach_end() -> i64 = abi_foreach_end();
    "eval_script", fn rtcl_jit_eval_script(v: i64) -> i64 = abi_eval_script(v);
    "eval_expr", fn rtcl_jit_eval_expr(v: i64) -> i64 = abi_eval_expr(v);
    "lappend_var", fn rtcl_jit_lappend_var(name_h: i32, v: i64) -> i64 = abi_lappend_var(name_h, v);
    "call_argv", fn rtcl_jit_call_argv(base: i32, argc: i32, site: i32) -> i64 = abi_call_argv(base, argc, site);
    "resolve_proc", fn rtcl_jit_resolve_proc(site: i32, argc: i32, base: i32) -> i64 = abi_resolve_proc(site, argc, base);
    "proc_exit_frame", fn rtcl_jit_proc_exit_frame(slot: i32) -> () = abi_proc_exit_frame(slot);
    "sync_var", fn rtcl_jit_sync_var(name_h: i32) -> i64 = abi_sync_var(name_h);
    "frame_enter", fn rtcl_jit_frame_enter(slot: i32, entry_id: i32, argc: i32, scratch: i32) -> i32 = abi_frame_enter(slot, entry_id, argc, scratch);
    "frame_retain_leave", fn rtcl_jit_frame_retain_leave(val: i64) -> i64 = abi_frame_retain_leave(val);
    "frame_leave", fn rtcl_jit_frame_leave() -> () = abi_frame_leave();
    "frame_tail_replace", fn rtcl_jit_frame_tail_replace(entry_id: i32, argc: i32, scratch: i32, site: i32) -> i32 = abi_frame_tail_replace(entry_id, argc, scratch, site);
);
