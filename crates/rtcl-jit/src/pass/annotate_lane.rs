//! `annotate_lane` — L0→L1：lane 标注（常量类型传播）。
//! 抽象值栈上传播「确定是 tagged 立即数」的信息；`plan_guards` 据此
//! 决定哪些 op 可以省守卫。

use crate::ir::{L1Op, Lane, L1};
use rtcl_ir::bytecode::ByteCode;
use rtcl_ir::opcode::OpCode;

/// 二元/一元运算是否作用于 lane 假设（数值/逻辑域）。
pub(crate) fn lane_tracked(op: &OpCode) -> bool {
    let (idx, _) = rtcl_ir::opspec::decompose(op);
    matches!(idx, 42..=43 | 65..=75 | 78..=86)
}

pub fn run(code: &ByteCode) -> L1 {
    let mut stack: Vec<Lane> = Vec::new();
    let mut ops = Vec::with_capacity(code.ops().len());
    for op in code.ops() {
        let (pops, pushes) = crate::pass::stack_effect(op);
        let pops = pops as usize;
        let in_lanes = [
            stack
                .get(stack.len().saturating_sub(pops))
                .copied()
                .unwrap_or(Lane::Any),
            stack
                .get(stack.len().saturating_sub(pops).saturating_add(1))
                .copied()
                .unwrap_or(Lane::Any),
        ];
        for _ in 0..pops {
            stack.pop();
        }
        // 常量产出 lane。
        let out_lane = match op {
            OpCode::PushInt(_) | OpCode::PushTrue | OpCode::PushFalse => Lane::Imm,
            // C-float（§5）：PushFloat 直产 Float lane。
            OpCode::PushFloat(_) => Lane::Float,
            OpCode::PushEmpty | OpCode::PushConst(_) | OpCode::PushConstWide(_) => Lane::Any,
            other if lane_tracked(other) => {
                // C-float 类型规则：任一输入 Float → 加减乘除/Neg 产
                // Float（int+float 提升语义）；比较/Eq/Ne 产 Imm（0/1
                // tagged bool）；mod/位/移位对浮点非法 → Any（宿主管）。
                // 汇合 meet 未做（线性近似，见 Lane::Float doc）——这
                // 里只供展示/未来优化，plan_guards 不消费 out_lane。
                if in_lanes.contains(&Lane::Float) {
                    match rtcl_ir::opspec::decompose(other).0 {
                        70..=75 => Lane::Imm,
                        42..=43 | 65..=66 | 69 => Lane::Float,
                        _ => Lane::Any,
                    }
                } else {
                    Lane::Any
                }
            }
            _ => Lane::Any,
        };
        for _ in 0..pushes {
            stack.push(out_lane);
        }
        ops.push(L1Op {
            op: op.clone(),
            in_lanes,
            out_lane,
            guarded: false,
        });
    }
    L1 { ops }
}
