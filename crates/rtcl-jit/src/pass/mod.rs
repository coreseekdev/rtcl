//! Nanopass 管线（设计文档 §7.3）。每个 pass = 纯函数、单向变换、
//! 独立 golden 测试；层间过 `check::` 校验器（cpcheck 模式）。
//!
//! ```text
//! L0 ─annotate_lane→ L1 ─escape→ L1 ─plan_guards→ L1
//!    ─alloc_locals→ L2 ─lower→ L3 ─instrument→ L3 ─assemble→ L4
//! ```

pub mod alloc_locals;
pub mod annotate_lane;
pub mod assemble;
pub mod escape;
pub mod instrument;
pub mod lower;
pub mod plan_guards;

use crate::abi;
use crate::check;
use crate::emit::Unsupported;
use crate::ir::{L2, L3};
use rtcl_ir::bytecode::ByteCode;

/// 发射配置（`jit-float-lane` 等 ABI v2 开关的载体，§8）。
#[derive(Debug, Clone, PartialEq)]
pub struct EmitConfig {
    /// f64 快车道（`jit-float-lane`，默认 off，属 C-float 里程碑）。
    /// off = float 全走 binary_op（路线 A 行为）；on = float/mixed 算术
    /// 比较发射 unbox_float 守卫 + f64 内联 + box_float 边界（§5）。
    pub float_lane: bool,
    /// fuel 充值块大小（backedge 计步粒度，见 `abi::REFUEL_CHUNK`）。
    pub refuel_chunk: i64,
    /// Shared linear-memory base offset inside the host guest's `memory`
    /// (`0` for standalone/AOT modules; `&JIT_MEM_BUF[0]` for Wasm-in-Wasm
    /// runtime modules sharing `rtcl.wasm` / `rtcl-wasi.wasm`'s linear memory).
    pub mem_base: u32,
    /// Always import `rtcl.memory` (even for classic non-fast units) so the
    /// guest host and JIT module share one linear memory directly (unkernel model).
    pub import_memory: bool,
    /// handler-table 模式（方案 C1）：全部 ABI 宿主交互经 `rtcl.funs`
    /// 表 call_indirect 直调 guest 导出（零 JS 跳）；false = 既有 import
    /// 面（native wasmi/wasmtime 驱动与 AOT 产物默认）。
    pub handler_table: bool,
    /// Debug-symbol variant: emit a standard `name` custom section
    /// (function index -> export name) and an `rtcl.debug` source-map
    /// custom section mapping Tcl procs/command sites to wasm exports and
    /// source lines. Off by default; `rtcl-world::debug::strip_debug_sections`
    /// derives the no-symbols variant from the same code/data bytes.
    pub debug_info: bool,
}

impl Default for EmitConfig {
    fn default() -> Self {
        // float_lane 由 cargo feature `jit-float-lane` 驱动（默认 off，
        // C-float §5：off = float 全走 binary_op 宿主兜底；on = float/
        // 混合算术比较发射 unbox_float 守卫 + f64 内联 + box_float 边界）。
        EmitConfig {
            float_lane: cfg!(feature = "jit-float-lane"),
            refuel_chunk: abi::REFUEL_CHUNK,
            mem_base: 0,
            import_memory: false,
            handler_table: false,
            debug_info: false,
        }
    }
}

/// 一条 op 的栈效应与控制流分类（pass 间共享的纯数据视图）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    /// 顺序落到下一 op。
    Fall,
    /// 无条件转移到 `u32`。
    Jump(u32),
    /// 条件转移：`(target, taken_when_true)`——JumpTrue=t/t，JumpFalse=f。
    Cond(u32, bool),
    /// 离开单元（Return/Exit/无循环 Break/Continue）。
    Leave,
}

/// M1' 接受集内的 op 分类；`None` = 编译拒绝（整个单元回解释器）。
pub fn classify(op: &rtcl_ir::opcode::OpCode) -> Option<Flow> {
    use rtcl_ir::opcode::OpCode as O;
    Some(match op {
        O::Nop
        | O::Line(_)
        | O::BeginCmd(_)
        | O::BodyMark
        | O::NextMark
        | O::CondMark
        | O::SubMark
        | O::ExprMark
        | O::SubEnd
        | O::LoopEnter { .. }
        | O::LoopCond { .. }
        | O::LoopExit => Flow::Fall,
        O::PushInt(_)
        | O::PushTrue
        | O::PushFalse
        | O::PushEmpty
        | O::PushFloat(_)
        | O::PushConst(_)
        | O::PushConstWide(_)
        | O::Pop
        | O::Dup
        | O::LoadVar(_)
        | O::StoreVar(_)
        | O::StoreVarPop(_)
        | O::IncrVar(_, _)
        | O::Add
        | O::Sub
        | O::Mul
        | O::Div
        | O::Mod
        | O::Pow
        | O::Neg
        | O::Not
        | O::And
        | O::Or
        | O::BitAnd
        | O::BitOr
        | O::BitXor
        | O::BitNot
        | O::Shl
        | O::Shr
        | O::Eq
        | O::Ne
        | O::Lt
        | O::Gt
        | O::Le
        | O::Ge
        | O::StrEq
        | O::StrNe
        | O::Call { .. }
        | O::DynCall { .. }
        | O::Concat(_)
        | O::EvalScript
        | O::EvalExpr
        | O::EvalExprCond
        | O::LappendVar(_)
        | O::ForeachStart { .. }
        | O::ForeachNext { .. }
        | O::ForeachCollect
        | O::ForeachEnd
        | O::BodyMarkFramed => Flow::Fall,
        O::Jump(t) => Flow::Jump(*t),
        O::JumpTrue(t) => Flow::Cond(*t, true),
        O::JumpFalse(t) => Flow::Cond(*t, false),
        O::Return | O::Exit(_) => Flow::Leave,
        O::Break | O::Continue => {
            // 目标由 alloc_locals 的循环栈解析（LoopEnter 的 brk/cont）；
            // 无循环时 = Leave。classify 只给类别。
            Flow::Leave
        }
        _ => return None,
    })
}

/// op 的值栈效应：`(pops, pushes)`。唯一的 op 语义表在
/// [`rtcl_ir::opspec::stack_effect`]；这里只把“运行期相关/不可静态建模”
/// 的 op 折成旧的 `(0, 0)`（这些 op 由 classify/低层单独处理）。
pub fn stack_effect(op: &rtcl_ir::opcode::OpCode) -> (u32, u32) {
    rtcl_ir::opspec::stack_effect(op)
        .map(|e| (e.pops, e.pushes))
        .unwrap_or((0, 0))
}

/// Nanopass L0 → L3 (without final single-unit Wasm assembly).
/// Shared by single-unit `pass::run` and multi-unit `bundle::compile_*`.
pub(crate) fn lower_to_l3(code: &ByteCode, cfg: &EmitConfig) -> Result<(L2, L3), Unsupported> {
    let timing = crate::env_enabled("RTCL_JIT_PASS_TIMING");
    let mut t0 = timing.then(std::time::Instant::now);
    macro_rules! mark {
        ($name:expr) => {
            if let (true, Some(t)) = (timing, t0.take()) {
                t0 = Some(std::time::Instant::now());
                crate::diag_line(&format!("[pass] {}: {:?}", $name, t.elapsed()));
            }
        };
    }
    let mut l1 = annotate_lane::run(code);
    mark!("annotate_lane");
    alloc_locals::rewrite_slots(&mut l1, code);
    mark!("rewrite_slots");
    escape::run(&l1, code)?;
    mark!("escape");
    let l1 = plan_guards::run(l1);
    mark!("plan_guards");
    // Raw standalone compiler wasm (aot-core without native aot): the
    // internal L1/L2/L3 verifier passes are native/JIT-test diagnostics.
    // Skipping them in the size-limited optional module trims ~3.4KB; the
    // emitted bytes are identical (raw golden hashes + wasmi/wasmtime
    // execution tests cover the raw path). Native `aot` still runs all
    // three checks.
    let raw_only = cfg!(all(feature = "aot-core", not(feature = "aot")));
    if !raw_only {
        check::check_l1(&l1).map_err(|e| Unsupported(e.to_string()))?;
    }
    mark!("check_l1");
    let l2 = alloc_locals::run(l1, code)?;
    mark!("alloc_locals");
    if !raw_only {
        check::check_l2(&l2).map_err(|e| Unsupported(e.to_string()))?;
    }
    mark!("check_l2");
    let (mut l3, bregs) = lower::run(&l2, code)?;
    mark!("lower");
    l3 = instrument::run(l3, cfg);
    mark!("instrument");
    if !raw_only {
        check::check_l3(&l3, l2.max_depth + 1, bregs).map_err(|e| Unsupported(e.to_string()))?;
    }
    mark!("check_l3");
    let _ = t0;
    Ok((l2, l3))
}

/// 全管线：L0 → L4 字节。层间校验默认开启。
/// RTCL_JIT_PASS_TIMING=1 时打印每 pass 耗时（诊断大单元的规模病）。
pub fn run(
    code: &ByteCode,
    cfg: &EmitConfig,
) -> Result<(Vec<u8>, L2, L3, Option<crate::emit::FastMeta>), Unsupported> {
    let (l2, l3) = lower_to_l3(code, cfg)?;
    let (bytes, fast) = assemble::run(&l3, &l2, code, cfg);
    Ok((bytes, l2, l3, fast))
}
