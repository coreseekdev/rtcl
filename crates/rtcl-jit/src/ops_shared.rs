//! Shared tagged-value host op semantics (`binary_op` fallback used by both the
//! classic native host and the Wasm-in-Wasm guest ABI).

use crate::abi::BinOp;
use rtcl_core::{Error, Value};

macro_rules! binop_dispatch {
    ($op:expr, $va:ident, $vb:ident; $($k:ident => $body:expr),* $(,)?) => {
        match $op {
            $(x if x == BinOp::$k as i32 => $body,)*
            _ => Err(Error::Msg("jit: bad binary_op".into())),
        }
    };
}

pub(crate) fn binary_op_values(op: i32, va: &Value, vb: &Value) -> Result<Value, Error> {
    use rtcl_vm::types::expr_funcs::strict_bool;
    use rtcl_vm::types::expr_ops as eo;
    binop_dispatch!(op, va, vb;
        Add => eo::numeric_binop(va, vb, '+'),
        Sub => eo::numeric_binop(va, vb, '-'),
        Mul => eo::numeric_binop(va, vb, '*'),
        Div => eo::numeric_binop(va, vb, '/'),
        Mod => eo::int_mod(va, vb),
        Pow => eo::op_pow(va.clone(), vb.clone()),
        Neg => eo::op_neg(va),
        Not => eo::op_not(va),
        BitNot => eo::op_bitnot(va),
        BitAnd => eo::int_bitop(va, vb, '&'),
        BitOr => eo::int_bitop(va, vb, '|'),
        BitXor => eo::int_bitop(va, vb, '^'),
        Shl => eo::int_shift(va, vb, true),
        Shr => eo::int_shift(va, vb, false),
        Eq => Ok(eo::op_eq(va, vb)),
        Ne => Ok(eo::op_ne(va, vb)),
        Lt => Ok(eo::op_rel(va, vb, "<")),
        Gt => Ok(eo::op_rel(va, vb, ">")),
        Le => Ok(eo::op_rel(va, vb, "<=")),
        Ge => Ok(eo::op_rel(va, vb, ">=")),
        StrEq => Ok(eo::op_str_eq(va, vb)),
        StrNe => Ok(eo::op_str_ne(va, vb)),
        And => if !strict_bool(va)? { Ok(Value::from_bool(false)) } else { Ok(Value::from_bool(strict_bool(vb)?)) },
        Or => if strict_bool(va)? { Ok(Value::from_bool(true)) } else { Ok(Value::from_bool(strict_bool(vb)?)) },
    )
}
