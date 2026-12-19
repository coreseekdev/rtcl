//! ABI v2.1 — the host/JIT module contract (设计文档 §3).
//!
//! ```wat
//! (global (import "rtcl" "fuel")    (mut i64))   ;; 步数预算: 回边自减, 宿主充值
//! (global (import "rtcl" "epoch")   (mut i64))   ;; 失效守卫: 入口+回边比对
//! (global (import "rtcl" "caching") (mut i32))   ;; 变量缓存许可: 宿主首次
//!                                                 ;; rtcl.call 后清零 (M1' 策略)
//! (import "rtcl" "unbox_int"   (func (param i32) (result i32 i64)))
//! (import "rtcl" "unbox_float" (func (param i32) (result i32 f64)))
//! (import "rtcl" "box"         (func (param i64)  (result i32)))
//! (import "rtcl" "box_float"   (func (param f64)  (result i32)))
//! (import "rtcl" "binary_op"   (func (param i32 i64 i64) (result i64)))
//! (import "rtcl" "get_var"     (func (param i32)  (result i64)))
//! (import "rtcl" "set_var"     (func (param i32 i64)))
//! (import "rtcl" "call"        (func (param i32 i32 i32) (result i64)))
//! (import "rtcl" "set_result"  (func (param i64)))
//! ```
//!
//! M1' 在 §3 基础上的**加法性**扩展（冷路径/驱动协作，§3 签名原样保留）:
//!
//! ```wat
//! (import "rtcl" "refuel"    (func (result i64)))          ;; fuel 用尽: 宿主充值并
//!                                                            ;; 返回剩余量; 2 = 预算耗尽
//! (import "rtcl" "fail"      (func (param i32)))           ;; 冷路径: 报告失败点
//!                                                            ;; (静态 fail-info 表索引)
//! (import "rtcl" "bool_test" (func (param i64) (result i64))) ;; strict_bool 兜底
//! (import "rtcl" "incr_var"  (func (param i32 i64) (result i64))) ;; incr 全语义
//! (import "rtcl" "push_const" (func (param i32) (result i64)))  ;; 常量池句柄化
//! (import "rtcl" "exit"      (func (param i32)))            ;; Exit op → 宿主终局
//! ```
//!
//! 值表示 = tagged i64（与宿主 `Value` 8 字节形状同构, 设计文档 §2）:
//! bit0=1 → i63 立即数 (`n<<1|1`); bit0=0 → 宿主 arena 句柄; **bits==2 = 错误哨兵**
//! （宿主已置 pending error, JIT 见之即 `br` 到错误出口返回 TCL_ERROR）。
//!
//! `run() -> i32` 返回 Tcl result code; `STALE = 5` 为 epoch 失效专用。

/// ABI 版本 export（wasi 蓝本的版本协商模式移植，docs/ABI-OPT-NOTES.md
/// §3a）：模块 export `rtcl_abi_version() -> i32`，宿主实例化后立即
/// 调用比对，不匹配 → 明确报错拒绝执行。
///
/// 编码约定：**低 16 位 minor / 高 16 位 major**（`v2.1 = 0x0002_0001`）。
/// 本家宿主与模块同构建发布（in-process 发射）从未需要版本字段；本
/// 字段的消费面是两个「同构建」假设被打破的地方——towasm 产物（跨
/// 引擎/跨构建消费）与 pkg/worker 配对（HTTP 缓存 skew）。当前 =
/// v2.1（统一 AOT 风格 ABI：帧协议直接 import 面为加法性扩展；M0 三函数时代 = v1）。minor = 加法性扩展
/// （M1' 的 refuel/fail… 与 M2 的 concat/foreach… 均未 breaking §3
/// 签名），major = breaking 边界（宿主与模块的 import/export 契约
/// 形状）。
pub const ABI_VERSION: i32 = (2 << 16) | 1;

/// 宿主侧比对规则：major 必须相等（breaking 边界）；模块 minor 超前
/// → 拒绝（宿主不认识的新面）；模块 minor 更小 → 放行（minor =
/// 加法性扩展，宿主向后兼容旧 minor 修补面）。
pub fn abi_version_compatible(module: i32) -> Result<(), String> {
    let (m_maj, m_min) = (module >> 16, module & 0xffff);
    let (h_maj, h_min) = (ABI_VERSION >> 16, ABI_VERSION & 0xffff);
    if m_maj != h_maj {
        return Err(format!(
            "ABI major mismatch: module v{m_maj}.{m_min} vs host v{h_maj}.{h_min} — rebuild the artifact"
        ));
    }
    if m_min > h_min {
        return Err(format!(
            "ABI minor ahead: module v{m_maj}.{m_min} vs host v{h_maj}.{h_min} — update the host"
        ));
    }
    Ok(())
}

/// Tcl result codes returned by the exported `run()`.
pub mod code {
    pub const OK: i32 = 0;
    pub const ERROR: i32 = 1;
    pub const RETURN: i32 = 2;
    pub const BREAK: i32 = 3;
    pub const CONTINUE: i32 = 4;
    /// Epoch mismatch — the module is stale; the caller must drop it and
    /// re-dispatch on the interpreter (设计文档 §3).
    pub const STALE: i32 = 5;
    /// Exit op（加法扩展）：驱动复刻 rtcl 文件模式的 `exit with value` 行为。
    pub const EXIT: i32 = 6;
}

/// handler-table 槽位（方案 C1：`rtcl.funs` 表 call_indirect 直调
/// guest 导出，零 JS 跳）。槽 0..24 = `wasm_abi::ABI_EXPORT_NAMES`
/// 顺序；255 = module_fast_entry 分派槽（cache::FAST_FUNS_SLOT）。
pub mod funs {
    pub const BOX: u32 = 0;
    pub const BOX_FLOAT: u32 = 1;
    pub const BINARY_OP: u32 = 2;
    pub const GET_VAR: u32 = 3;
    pub const SET_VAR: u32 = 4;
    pub const CALL: u32 = 5;
    pub const SET_RESULT: u32 = 6;
    pub const REFUEL: u32 = 7;
    pub const FAIL: u32 = 8;
    pub const BOOL_TEST: u32 = 9;
    pub const INCR_VAR: u32 = 10;
    pub const PUSH_CONST: u32 = 11;
    pub const EXIT: u32 = 12;
    pub const CONCAT_N: u32 = 13;
    pub const FOREACH_START: u32 = 14;
    pub const FOREACH_BIND: u32 = 15;
    pub const FOREACH_COLLECT: u32 = 16;
    pub const FOREACH_END: u32 = 17;
    pub const EVAL_SCRIPT: u32 = 18;
    pub const EVAL_EXPR: u32 = 19;
    pub const LAPPEND_VAR: u32 = 20;
    pub const CALL_ARGV: u32 = 21;
    pub const RESOLVE_PROC: u32 = 22;
    pub const PROC_EXIT_FRAME: u32 = 23;
    pub const SYNC_VAR: u32 = 24;
    /// handler 槽总数（表实例须 >= 256：29..254 保留给分派槽）。
    pub const ABI_COUNT: u32 = 29;
    // ── C2a 帧协议 handler（直连臂推/转挂/弹帧）──
    pub const FRAME_ENTER: u32 = 25;
    /// RETAIN+LEAVE 合并式（顺序不可拆——见 wasm_abi 注释）。
    pub const FRAME_RETAIN_LEAVE: u32 = 26;
    pub const FRAME_LEAVE: u32 = 27;
    /// C2d 跨成员尾调：栈顶帧原地替换（不 push/pop——O(1) 帧与槽区）。
    pub const FRAME_TAIL_REPLACE: u32 = 28;
}

/// arena 句柄编码：句柄字（tagged word 形态，bit0=0）= `arena 下标 << 1`。
/// arena[0]=UNSET（永不产出）、arena[1]=哨兵保留（句柄 2 = 错误哨兵，
/// 永不作为值出现）、arena[2]=空值（句柄 4）、arena[3..]=常量池。
#[inline]
pub const fn handle(index: u32) -> i64 {
    ((index as u64) << 1) as i64
}

/// 常量池第 `idx` 个字符串的句柄。
#[inline]
pub const fn const_handle(idx: u32) -> i64 {
    handle(CONST_ARENA_BASE + idx)
}

/// 常量池在 arena 中的起始下标。
pub const CONST_ARENA_BASE: u32 = 3;

/// 空值的句柄（arena[2]）。
pub const EMPTY_HANDLE: i64 = 4;

/// The error sentinel as a raw tagged word (bits == 2).
pub const ERR_SENTINEL: i64 = 2;

/// Tag an i63 immediate into its wasm representation.
#[inline]
pub const fn tag_imm(n: i64) -> i64 {
    ((n as u64) << 1) as i64 | 1
}

/// Untag a tagged immediate (arithmetic shift; tag bit known to be 1).
#[inline]
pub const fn untag(v: i64) -> i64 {
    v >> 1
}

/// Is this raw word a tagged immediate (bit0 == 1)?
#[inline]
pub const fn is_imm(v: i64) -> bool {
    v & 1 == 1
}

/// `binary_op` opcode space (the `op` first parameter).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum BinOp {
    Add = 0,
    Sub = 1,
    Mul = 2,
    Div = 3,
    Mod = 4,
    Pow = 5,
    Neg = 6,
    Not = 7,
    BitAnd = 8,
    BitOr = 9,
    BitXor = 10,
    BitNot = 11,
    Shl = 12,
    Shr = 13,
    Eq = 14,
    Ne = 15,
    Lt = 16,
    Gt = 17,
    Le = 18,
    Ge = 19,
    StrEq = 20,
    StrNe = 21,
    And = 22,
    Or = 23,
    /// expr 结果规范化（`CanonExpr`）：一元，忽略第二操作数。
    Canon = 24,
}

/// Import index of each ABI function inside the emitted module (order is
/// the import-section order `assemble` emits — single source of truth).
pub mod import {
    pub const UNBOX_INT: u32 = 0;
    pub const UNBOX_FLOAT: u32 = 1;
    pub const BOX: u32 = 2;
    pub const BOX_FLOAT: u32 = 3;
    pub const BINARY_OP: u32 = 4;
    pub const GET_VAR: u32 = 5;
    pub const SET_VAR: u32 = 6;
    pub const CALL: u32 = 7;
    pub const SET_RESULT: u32 = 8;
    pub const REFUEL: u32 = 9;
    pub const FAIL: u32 = 10;
    pub const BOOL_TEST: u32 = 11;
    pub const INCR_VAR: u32 = 12;
    pub const PUSH_CONST: u32 = 13;
    pub const EXIT: u32 = 14;
    pub const CONCAT: u32 = 15;
    pub const FOREACH_START: u32 = 16;
    pub const FOREACH_BIND: u32 = 17;
    pub const FOREACH_COLLECT: u32 = 18;
    pub const FOREACH_END: u32 = 19;
    pub const EVAL_SCRIPT: u32 = 20;
    pub const EVAL_EXPR: u32 = 21;
    pub const LAPPEND_VAR: u32 = 22;
    /// `(i32, i32, i32) -> i64` — call_argv(base, argc, site)：直连分派
    /// （M2 全案：已求值实参走 dispatch_values，免站点原文 eval 全链）。
    pub const CALL_ARGV: u32 = 23;
    /// `(i32, i32, i32) -> i64` — resolve_proc(site, argc, argv_base)：
    /// fast-tier 调用点冷融合——解析目标 proc→槽号回填 site-cache 并
    /// 代打一次；不可 fast 化 → cache=-1（后续走 call_argv 回落）。
    pub const RESOLVE_PROC: u32 = 24;
    /// `(i32) -> ()` — proc_exit_frame(slot)：fast 错误冷路径，本层补
    /// `(procedure "name" line N)` 帧。
    pub const PROC_EXIT_FRAME: u32 = 25;
    /// `(i32) -> i64` — sync_var(name_h)：v2.1 调用后槽重同步（名字
    /// 读或 0；无哨兵协议）。
    pub const SYNC_VAR: u32 = 26;
    /// 帧协议（统一 AOT 风格 ABI 的直接 import 面；C2a/C2d）：
    /// `frame_enter(entry_id, argc, scratch, site) -> i32`
    pub const FRAME_ENTER: u32 = 27;
    /// `frame_retain_leave(val) -> i64`（合并式退帧）
    pub const FRAME_RETAIN_LEAVE: u32 = 28;
    /// `frame_leave() -> ()`
    pub const FRAME_LEAVE: u32 = 29;
    /// `frame_tail_replace(entry_id, argc, scratch, site) -> i32`
    pub const FRAME_TAIL_REPLACE: u32 = 30;
    /// The one locally defined function (`run`) comes after the imports.
    pub const RUN: u32 = 31;
    /// fast-tier 的 fast_impl（run 之后、proc_main 之前）。
    pub const FAST_IMPL: u32 = 32;
    /// Number of imported functions (globals come first in the import
    /// section but do not shift function indices).
    pub const COUNT: u32 = 31;
}

/// Fuel policy: each loop back-edge decrements the imported `fuel`
/// global; at zero the module calls `rtcl.refuel()` and the host recharges
/// in chunks of [`REFUEL_CHUNK`] steps (each chunk charges the
/// interpreter's step budget once — see exec.rs for the exactness note).
pub const REFUEL_CHUNK: i64 = 1024;

/// Var-cache memory layout (one page; offsets in bytes).
pub mod cache {
    /// Cached tagged values, `MAX_VARS` × i64.
    pub const VALUES: u32 = 0;
    /// Per-var state byte: 0 = absent (zero-init), 1 = clean, 2 = dirty.
    pub const STATE: u32 = 512;
    pub const MAX_VARS: usize = 64;
    /// 可变参数 op（Concat/foreach/call_argv）的暂存区：n 个 tagged
    /// word，8 字节/个。上限 = CallSite 的 argc ≤ 16 + 常规可变 op。
    pub const SCRATCH: u32 = 1024;
    /// fast-tier 参数区（per-depth 切片：base = PARAMS + depth*PARAM_STRIDE，
    /// 由 proc_main wrapper 拷贝实参——fast_impl 的 LoadVar(参数) 从
    /// 此读，递归各层互不覆盖）。**独占区段**——与 site-cache 之间
    /// 硬分隔（旧布局 PARAMS=8192 与 slot≥1 的缓存段 [4096+s*4096,..)
    /// 在 8192 处重叠，靠低偏移侥幸不撞；另有 >125 slot 溢出 8 页
    /// 内存）。
    pub const PARAMS: u32 = SITE_CACHE_END;
    /// 每深度参数区（8B × 最大参数数 16）。
    pub const PARAM_STRIDE: u32 = 128;
    /// lazy-flush 槽脏位掩码：per-depth 切片末字（slot 15 保留不用，
    /// gate 上限 = PARAM_STRIDE/8 - 1）。写进内存而非 wasm local——
    /// proc_main 出口 flush 要读它（upvar 被调方写必须在调用方 resync
    /// 前落到 interp 帧，uv2）。
    pub const SLOT_MASK_OFF: u32 = PARAM_STRIDE - 8;
    /// 每 proc 最大槽数（末槽保留给掩码）。
    pub const MAX_SLOTS_PER_PROC: usize = (PARAM_STRIDE / 8) as usize - 1;
    /// fast-tier site-cache：每 proc 一段（SITE_STRIDE 字节），槽号
    /// i32×site。槽位上限 = MAX_FAST_SLOTS（容量与 OOB 防线——超出
    /// 的 proc 不 fast 化，回解释器）。
    pub const SITE_CACHE_BASE: u32 = 4096;
    /// fast 接线 mailbox（2026-12-03 设计定稿，wasm_host 待接线）：
    /// u32 slot 号（0 = 未接线/回落 classic）。宿主 instantiate 后把
    /// `module_fast_entry` 写进 guest 导出 `rtcl.funs` 表固定槽位
    /// （FAST_FUNS_SLOT），并把槽位号写到共享线性内存的本偏移；
    /// `rtcl_jit_host_invoke_fast` 的 rc 也经 mailbox+4 传回
    /// （JS 多值导出返回数组，i64 import 只能回一个返回值）。
    pub const FAST_MAILBOX: u32 = PARAMS + PARAM_STRIDE * 500;
    /// fast 深度镜像（wrapper 入口写 fast_depth；exec 钩子读——直连
    /// 深度闸 trips 后的路由降档：≥ 阈值的嵌套层路由 interp，免每层
    /// JS 边界往返放大打穿宿主 nested-eval 守卫）。+4 = rc，+8 = 本字。
    pub const FAST_DEPTH_MIRROR: u32 = FAST_MAILBOX + 8;
    /// C2b 调用**站点索引**镜像：直连臂 call wrap 前写站点索引，
    /// 宿主分派写 -1；wrapper 的 frame_enter 读之（帧记录调用词 =
    /// 调用方帧站点表首词，C2c 词柄退役）。-1 = 宿主帧哨兵。
    pub const WORD_MIRROR: u32 = FAST_MAILBOX + 12;
    /// C2c2 直连旗：当前栈顶帧是否无 interp 帧（frame_enter/
    /// RETAIN_LEAVE 维护）——wasm 侧 flush/resync/出口 flush 门读它，
    /// 取代 cur_proc ≥128 编码（编码随帧协议退役）。
    pub const DIRECT_FLAG: u32 = FAST_MAILBOX + 16;
    pub const FAST_FUNS_SLOT: u32 = 255;
    /// 每 proc 的 site-cache 段长（i32 × 256 sites——fast gate 按
    /// sites.len()≤256 拒绝超长 proc）。
    pub const SITE_STRIDE: u32 = 1024;
    /// fast 槽位上限（内存预算：4096 + 64*1024 = 69632 ≤ 参数区起点）。
    pub const MAX_FAST_SLOTS: usize = 64;
    /// site-cache 区段终点 = 参数区起点。
    pub const SITE_CACHE_END: u32 = SITE_CACHE_BASE + MAX_FAST_SLOTS as u32 * SITE_STRIDE;
}

/// wasm-encoder type-section indices for the function signatures
/// （与 assemble 的发射序一致——单一事实源在 assemble，修改须同步）。
pub mod ty {
    pub const RUN: u32 = 0;
    pub const BOX: u32 = 1;
    pub const BOX_FLOAT: u32 = 2;
    pub const BINARY_OP: u32 = 3;
    pub const I32_TO_I64: u32 = 4;
    pub const SET_VAR: u32 = 5;
    pub const CALL: u32 = 6;
    pub const SET_RESULT: u32 = 7;
    pub const REFUEL: u32 = 8;
    pub const FAIL: u32 = 9;
    pub const UNBOX_INT: u32 = 10;
    pub const UNBOX_FLOAT: u32 = 11;
    pub const INCR_VAR: u32 = 12;
    pub const I32_VOID: u32 = 13;
    pub const BOOL_TEST: u32 = 14;
    pub const CONCAT_TY: u32 = 15;
    pub const FOREACH_START: u32 = 16;
    pub const FOREACH_BIND: u32 = 17;
    pub const FOREACH_COLLECT: u32 = 18;
    pub const FOREACH_END_TY: u32 = 19;
    pub const I64_TO_I64: u32 = 20;
    /// fast-tier proc_main：`(i32 slot, i32 argc, i32 argv) -> (i64 val, i32 rc)`
    /// ——多值返回贯穿 wasm 层（控制流经 rc 传播免宿主）。
    /// 注意：RUN..CONCAT 共 22 项（0-21）——fast 两型在表尾。
    pub const PROC_MAIN: u32 = 22;
    /// C2a 帧协议：FRAME_ENTER(entry_id, argc, scratch, word_h) -> i32
    ///（0 = 入帧成功；实参句柄跨帧转挂/宿主形参填装内置）。
    pub const FRAME_ENTER: u32 = 24;
    /// C2a 帧协议：FRAME_LEAVE() -> ()（无参无返回——I32_VOID 带 i32
    /// 参数，不能复用）。
    pub const FRAME_LEAVE: u32 = 25;
    /// fast-tier fast_impl（无参，局部布局与 run 完全一致——proc_main
    /// 参数占 local 0-2 会推移值栈寄存器，故薄 wrapper + 独立体函数）。
    pub const PROC_IMPL: u32 = 23;
}
