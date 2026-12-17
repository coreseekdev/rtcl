//! `plan_guards` — L1→L1：在 lane 假设处计划守卫（投机规划 / deopt 点）。
//! 双输入 lane 至少一侧为 Any 的 lane-tracked op 计划「双立即数守卫」；
//! 全走宿主的 op（§4 的 div/mod、StrEq/StrNe、And/Or 一律宿主）不标。

use crate::ir::{Lane, L1};
use rtcl_ir::opcode::OpCode;

fn guardable(op: &OpCode) -> bool {
    crate::pass::annotate_lane::lane_tracked(op)
        && !matches!(op, OpCode::Div | OpCode::Mod | OpCode::Pow)
}

pub fn run(mut l1: L1) -> L1 {
    for a in &mut l1.ops {
        if guardable(&a.op) {
            a.guarded = true;
        }
    }
    let _ = Lane::Imm;
    l1
}
