//! Shared expr operator semantics — one implementation, two consumers.
//!
//! The recursive-descent expr parser ([`super::expr`]) and the bytecode
//! executor (`interp::vm_exec`, and later the JIT's runtime calls) must
//! apply identical semantics for every operator: error text, bignum
//! widening, NaN handling, string-comparison fallbacks.  These free
//! functions are that single source of truth; the parser's per-level
//! methods are thin callers.
//!
//! All functions are pure `(&Value, &Value) -> Result<Value>` — no
//! interpreter state, so the executor can call them per opcode.

use crate::error::{Error, Result};
use crate::value::Value;

use super::bignum::{self, IntRep};
use super::expr_funcs;
use super::fn_rows;
use super::ref_methods;

fn unknown_op() -> Error {
    Error::runtime("unknown op", crate::error::ErrorCode::InvalidOp)
}
fn msg_err(msg: &str) -> Error {
    Error::Msg(msg.to_string())
}

fn big_arith(op: char, a: num_bigint::BigInt, b: &num_bigint::BigInt) -> Result<Value> {
    use super::bignum::{floor_div as big_div, to_value};
    use num_traits::Zero;
    let v = match op {
        '+' => a + b,
        '-' => a - b,
        '*' => a * b,
        '/' if b.is_zero() => return Err(Error::DivisionByZero),
        '/' => big_div(&a, b),
        _ => return Err(unknown_op()),
    };
    Ok(to_value(IntRep::Big(v)))
}

macro_rules! bit_op {
    ($op:expr, $a:expr, $b:expr) => {
        match $op {
            '|' => $a | $b,
            '^' => $a ^ $b,
            _ => $a & $b,
        }
    };
}

/// Convert `Value` to i64, returning an error if not numeric.
pub fn as_int_val(v: &Value) -> Result<i64> {
    v.as_int()
        .or_else(|| v.as_float().map(|f| f as i64))
        .ok_or_else(|| Error::type_mismatch("integer", v.as_str()))
}

/// Operand position in a 9.1 `cannot use …` message: a unary op has no
/// side, a binary op names the failing side (tclsh 9.1: `1 + "a"` →
/// `as right operand of`, `"a" + 1` → `as left operand of`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Unary,
    Left,
    Right,
}

impl Side {
    ref_methods! {
        fn phrase(s) -> &'static str {
            match s {
                Side::Unary => "as operand of",
                Side::Left => "as left operand of",
                Side::Right => "as right operand of",
            }
        }
    }
}

// A value whose text parses as a Tcl list with more than one element is
// reported as a list, not as a string (9.1: `expr {"a b" + 1}` →
// `cannot use a list as left operand of "+"`; a malformed list (`a {b`)
// or a single-element one keeps the string form with the value
// verbatim).
fn is_multi_element_list(v: &Value) -> bool {
    crate::value::parse_list_full(v.as_str()).is_ok_and(|l| l.len() > 1)
}
fn arith_ok(v: &Value) -> bool {
    super::bignum::int_rep(v).is_some() || v.as_float().is_some_and(|f| !f.is_nan())
}
fn pair_operand_error(left: &Value, right: &Value, op: &str) -> Error {
    if !arith_ok(left) {
        operand_class_error(left, op, Side::Left)
    } else {
        operand_class_error(right, op, Side::Right)
    }
}

// 9.1's operand-classification error.  Classification order: a
// multi-element list, a NaN float, any other float, then a
// non-numeric string.  The value is inserted verbatim between the
// quotes — tclsh does not escape embedded quotes
// (`cannot use non-numeric string "a"b" …`).  errorCode per class in
// [`crate::error::Error::tcl_error_code`].
pub fn operand_class_error(v: &Value, op: &str, side: Side) -> Error {
    let side = side.phrase();
    if is_multi_element_list(v) {
        return Error::Msg(format!("cannot use a list {side} \"{op}\""));
    }
    let kind = match v.as_float() {
        Some(f) if f.is_nan() => "non-numeric floating-point value",
        Some(_) => "floating-point value",
        None => "non-numeric string",
    };
    Error::Msg(format!(
        "cannot use {kind} \"{}\" {side} \"{op}\"",
        v.as_str()
    ))
}

// `+`, `-`, `*`, `/` — Tcl numeric semantics.
//
// Integer operands use integer arithmetic (`/` is floor division,
// result is int); on i64 overflow the operation widens to an exact
// bignum (`9223372036854775807 + 1` is `9223372036854775808`,
// tclsh-style).  If either side is float, compute in f64 and the
// result stays a float.
// Operand type error: the first failing operand is named (left before
// right; NaN counts as failing), 9.1 wording with the value quoted.
fn i64_arith(op: char, a: i64, b: i64) -> Result<Option<i64>> {
    match op {
        '+' => Ok(a.checked_add(b)),
        '-' => Ok(a.checked_sub(b)),
        '*' => Ok(a.checked_mul(b)),
        '/' if b == 0 => Err(Error::DivisionByZero),
        '/' if a == i64::MIN && b == -1 => Ok(None),
        '/' => Ok(Some(super::expr::floor_div(a, b))),
        _ => Err(unknown_op()),
    }
}

pub fn numeric_binop(left: &Value, right: &Value, op: char) -> Result<Value> {
    use super::bignum::int_rep;
    use num_bigint::BigInt;
    if left.is_imm() && right.is_imm() {
        let (a, b) = (left.imm(), right.imm());
        if let Some(r) = i64_arith(op, a, b)? {
            if ((i64::MIN >> 1)..=(i64::MAX >> 1)).contains(&r) {
                return Ok(Value::from_imm(r));
            }
        }
        return big_arith(op, BigInt::from(a), &BigInt::from(b));
    }
    if let (Some(ia), Some(ib)) = (int_rep(left), int_rep(right)) {
        if let (IntRep::I64(a), IntRep::I64(b)) = (&ia, &ib) {
            if let Some(r) = i64_arith(op, *a, *b)? {
                return Ok(Value::from_int(r));
            }
        }
        return big_arith(op, ia.to_big(), &ib.to_big());
    }
    match (left.as_float(), right.as_float()) {
        (Some(a), Some(b)) => {
            if a.is_nan() {
                return Err(operand_class_error(left, &op.to_string(), Side::Left));
            }
            if b.is_nan() {
                return Err(operand_class_error(right, &op.to_string(), Side::Right));
            }
            let result = match op {
                '+' => a + b,
                '-' => a - b,
                '*' => a * b,
                '/' => {
                    if b == 0.0 && a == 0.0 {
                        return Err(expr_funcs::domain_error());
                    }
                    a / b
                }
                _ => return Err(unknown_op()),
            };
            Ok(expr_funcs::float_value(result))
        }
        _ => Err(pair_operand_error(left, right, &op.to_string())),
    }
}

// `%` with Tcl floor semantics; bignum operands stay exact.
/// `%` with Tcl floor semantics; bignum operands stay exact.
pub fn int_mod(left: &Value, right: &Value) -> Result<Value> {
    use super::bignum::{floor_mod as big_mod, int_rep, to_value};
    if let (Some(ia), Some(ib)) = (int_rep(left), int_rep(right)) {
        if ib.is_zero() {
            return Err(Error::DivisionByZero);
        }
        if let (IntRep::I64(a), IntRep::I64(b)) = (&ia, &ib) {
            let r = if *a == i64::MIN && *b == -1 {
                0
            } else {
                super::expr::floor_mod(*a, *b)
            };
            return Ok(Value::from_int(r));
        }
        return Ok(to_value(IntRep::Big(big_mod(&ia.to_big(), &ib.to_big()))));
    }
    let a = int_operand(left, "%", Side::Left)?;
    let b = int_operand(right, "%", Side::Right)?;
    if b == 0 {
        return Err(Error::DivisionByZero);
    }
    Ok(Value::from_int(if a == i64::MIN && b == -1 {
        0
    } else {
        super::expr::floor_mod(a, b)
    }))
}

/// One `<<`/`>>` operation with Tcl's bignum-widening semantics.
pub fn int_shift(left: &Value, right: &Value, shl: bool) -> Result<Value> {
    use super::bignum::{int_rep, to_value};
    use num_traits::Signed;
    let op = if shl { "<<" } else { ">>" };
    if int_rep(left).is_none() {
        int_operand(left, op, Side::Left)?;
    }
    let count = match int_rep(right) {
        Some(IntRep::I64(c)) if c >= 0 => c,
        Some(IntRep::I64(_)) => return Err(msg_err("negative shift argument")),
        Some(big) if big.to_big().is_negative() => return Err(msg_err("negative shift argument")),
        Some(_) => i64::MAX,
        None => int_operand(right, op, Side::Right)?,
    };
    if shl && count > 1 << 27 {
        return Err(msg_err("integer value too large to represent"));
    }
    let saturated = |a: i64| if a < 0 { -1 } else { 0 };
    match int_rep(left) {
        Some(IntRep::I64(a)) if !shl && count >= 64 => Ok(Value::from_int(saturated(a))),
        Some(IntRep::I64(a)) if !shl => Ok(Value::from_int(a >> (count as u32))),
        Some(IntRep::I64(a)) => {
            if count < 64 {
                let wide = ((a as u64) << (count as u32)) as i64;
                if (wide >> count) == a {
                    return Ok(Value::from_int(wide));
                }
            }
            Ok(to_value(IntRep::Big(
                num_bigint::BigInt::from(a) << (count as usize),
            )))
        }
        Some(IntRep::Big(b)) => {
            let shifted = if shl {
                b << (count as usize)
            } else if count as u64 >= b.bits() {
                num_bigint::BigInt::from(-(b.is_negative() as i8))
            } else {
                b >> (count as usize)
            };
            Ok(to_value(IntRep::Big(shifted)))
        }
        None => Err(pair_operand_error(left, right, op)),
    }
}
// `&`, `|`, `^` — exact on bignum operands, error (not wrap) on floats.
/// `&`, `|`, `^` — exact on bignum operands, error (not wrap) on floats.
pub fn int_bitop(left: &Value, right: &Value, op: char) -> Result<Value> {
    if let (Some(ia), Some(ib)) = (super::bignum::int_rep(left), super::bignum::int_rep(right)) {
        if let (IntRep::I64(a), IntRep::I64(b)) = (&ia, &ib) {
            return Ok(Value::from_int(bit_op!(op, *a, *b)));
        }
        let (a, b) = (ia.to_big(), ib.to_big());
        return Ok(super::bignum::to_value(IntRep::Big(bit_op!(op, a, b))));
    }
    let op_str = op.to_string();
    let a = int_operand(left, &op_str, Side::Left)?;
    let b = int_operand(right, &op_str, Side::Right)?;
    Ok(Value::from_int(bit_op!(op, a, b)))
}

/// [`op_rel`]/[`op_eq`]/[`op_ne`]'s truth value without the `Value`
/// wrapping: the fused comparison branches consume the bool directly,
/// skipping `from_bool`'s cached-singleton handle and the `strict_bool`
/// re-coercion of what is already a boolean.  `cc` is the
/// superinstruction encoding (0=<, 1=>, 2=<=, 3=>=, 4===, 5=!=); the
/// semantics are exactly the `Value` forms' — which are now defined
/// through this one source.
pub(crate) fn cmp_bool(left: &Value, right: &Value, cc: u8) -> bool {
    use core::cmp::Ordering;
    macro_rules! cc_match {
        ($lt:expr, $gt:expr, $le:expr, $ge:expr, $eq:expr, $ne:expr) => {
            match cc {
                0 => $lt,
                1 => $gt,
                2 => $le,
                3 => $ge,
                4 => $eq,
                _ => $ne,
            }
        };
    }
    let ord_ok = |ord: Ordering| {
        cc_match!(
            ord == Ordering::Less,
            ord == Ordering::Greater,
            ord != Ordering::Greater,
            ord != Ordering::Less,
            ord == Ordering::Equal,
            ord != Ordering::Equal
        )
    };
    if left.is_imm() && right.is_imm() {
        return ord_ok(left.imm().cmp(&right.imm()));
    }
    // 空操作数快径（expr-52.1 律，与 cmp_bool 同源）：一侧是空串时
    // 另一侧不落地——eq 判定只依赖两侧空性。
    if let (Some(le), Some(re)) = (
        left.str_empty_nonmaterializing(),
        right.str_empty_nonmaterializing(),
    ) {
        if le || re {
            return cc_match!(
                le && !re,
                re && !le,
                le || !re,
                re || !le,
                le && re,
                le != re
            );
        }
    }
    if expr_funcs::nan_pair(left, right) {
        return cc > 4;
    }
    if let Some(ord) = expr_funcs::numeric_cmp(left, right) {
        return ord_ok(ord);
    }
    let (l, r) = (left.as_str(), right.as_str());
    cc_match!(l < r, l > r, l <= r, l >= r, l == r, l != r)
}
// `==` — exact numeric comparison when both operands are numeric
// (int pairs compare as i64, no EPSILON tolerance); string comparison
// otherwise.  NaN compares unequal to everything (expr-22.9).
pub fn op_eq(left: &Value, right: &Value) -> Value {
    Value::from_bool(cmp_bool(left, right, 4))
}
/// `!=` — negation of [`op_eq`]'s comparison, with NaN unequal to all.
pub fn op_ne(left: &Value, right: &Value) -> Value {
    Value::from_bool(cmp_bool(left, right, 5))
}

// `<`, `>`, `<=`, `>=` — numeric when both operands are numeric,
// string comparison otherwise; every comparison is false on NaN.
/// `<`, `>`, `<=`, `>=` — numeric when both operands are numeric,
/// string comparison otherwise; every comparison is false on NaN.
pub fn op_rel(left: &Value, right: &Value, op: &str) -> Value {
    let cc = match op {
        "<" => 0,
        ">" => 1,
        "<=" => 2,
        ">=" => 3,
        _ => 0,
    };
    Value::from_bool(cmp_bool(left, right, cc))
}

// `eq` / `ne` — pure string comparison.
//
// lazy-string 白名单（§6）：两个操作数都持宿主池句柄时走免物化比较
// （UTF-8↔UTF-16 对合法标量值双射，深层相等安全；Dual 态有字节缓存也
// 不影响等值判定）。其余形态走既有字节路径。
#[inline]
fn str_equal(left: &Value, right: &Value) -> bool {
    if let (Some(a), Some(b)) = (left.host_str_handle(), right.host_str_handle()) {
        if let Some(eq) = crate::host_string::with_backing(|bk| bk.equal(a, b)) {
            return eq;
        }
    }
    if let (Some(le), Some(re)) = (
        left.str_empty_nonmaterializing(),
        right.str_empty_nonmaterializing(),
    ) {
        if le || re {
            return le == re;
        }
    }
    left.as_str() == right.as_str()
}

pub fn op_str_eq(left: &Value, right: &Value) -> Value {
    Value::from_bool(str_equal(left, right))
}
pub fn op_str_ne(left: &Value, right: &Value) -> Value {
    Value::from_bool(!str_equal(left, right))
}

/// `**` — Tcl: two integer operands use integer exponentiation (units
/// short-circuit, negative exponent yields 0, ≥2^28-bit results error);
/// any float computes in f64.  D5: bignum operands stay exact —
/// `(2**64)**2` is the exact bignum, not a double shimmer.
pub fn op_pow(base: Value, exp: Value) -> Result<Value> {
    use num_bigint::BigInt;
    use num_traits::{Signed, ToPrimitive};
    if let (Some(ia), Some(ib)) = (bignum::int_rep(&base), bignum::int_rep(&exp)) {
        let b_neg = match &ib {
            IntRep::I64(b) => *b < 0,
            IntRep::Big(b) => b.is_negative(),
        };
        let b_even = match &ib {
            IntRep::I64(b) => b % 2 == 0,
            IntRep::Big(b) => !b.bit(0),
        };
        match &ia {
            IntRep::I64(0) => {
                return if b_neg {
                    Err(msg_err("exponentiation of zero by negative power"))
                } else {
                    Ok(Value::from_int(i64::from(ib.is_zero())))
                };
            }
            IntRep::I64(1) => return Ok(Value::from_int(1)),
            IntRep::I64(-1) => return Ok(Value::from_int(if b_even { 1 } else { -1 })),
            _ => {}
        }
        if b_neg {
            return Ok(Value::from_int(0));
        }
        let cap = BigInt::from(1u32 << 28);
        let b32 = match &ib {
            IntRep::I64(b) if BigInt::from(*b) >= cap => return Err(msg_err("exponent too large")),
            IntRep::I64(b) => *b as u32,
            IntRep::Big(b) if b >= &cap => return Err(msg_err("exponent too large")),
            IntRep::Big(b) => b.to_u32().unwrap_or(u32::MAX),
        };
        if let IntRep::I64(a) = &ia {
            if let Some(r) = a.checked_pow(b32) {
                return Ok(Value::from_int(r));
            }
        }
        return Ok(bignum::to_value(IntRep::Big(ia.to_big().pow(b32))));
    }
    let (Some(a), Some(b)) = (base.as_float(), exp.as_float()) else {
        return if !arith_ok(&base) {
            Err(operand_class_error(&base, "**", Side::Left))
        } else {
            Err(operand_class_error(&exp, "**", Side::Right))
        };
    };
    if a.is_nan() {
        return Err(operand_class_error(&base, "**", Side::Left));
    }
    if b.is_nan() {
        return Err(operand_class_error(&exp, "**", Side::Right));
    }
    if a == 0.0 && b < 0.0 {
        return Err(msg_err("exponentiation of zero by negative power"));
    }
    Ok(expr_funcs::float_value(a.powf(b)))
}
// `!` — strict-boolean operand, integral result.
pub fn op_not(val: &Value) -> Result<Value> {
    Ok(Value::from_bool(!expr_funcs::not_operand(val)?))
}

// `~` — two's-complement complement, exact on bignums
// (~2^63 is -9223372036854775809).  A float operand errors (9.1:
// `~4.0` → `cannot use floating-point value "4.0" as operand of "~"`).
/// `~` — two's-complement complement, exact on bignums
/// (~2^63 is -9223372036854775809).  A float operand errors (9.1:
/// `~4.0` → `cannot use floating-point value "4.0" as operand of "~"`).
pub fn op_bitnot(val: &Value) -> Result<Value> {
    if let Some(rep) = bignum::int_rep(val) {
        return Ok(bignum::to_value(IntRep::Big(
            -rep.to_big() - num_bigint::BigInt::from(1),
        )));
    }
    Ok(Value::from_int(!int_operand(val, "~", Side::Unary)?))
}

// Unary `+` — 9.1 语义 = 数值断言：整数/浮点原样通过（NaN 报浮点
// 操作数类错误），非数字串报操作数类错误（`+"a"` → cannot use
// non-numeric string "a" as operand of "+"——tclsh 9.1 实测）。
/// Unary `+` — 9.1 语义 = 数值断言：整数/浮点原样通过（NaN 报浮点
/// 操作数类错误），非数字串报操作数类错误（`+"a"` → cannot use
/// non-numeric string "a" as operand of "+"——tclsh 9.1 实测）。
pub fn op_pos(val: &Value) -> Result<Value> {
    if bignum::int_rep(val).is_some() || val.as_float().is_some_and(|n| !n.is_nan()) {
        Ok(val.clone())
    } else {
        Err(operand_class_error(val, "+", Side::Unary))
    }
}

// Unary `-` — integer operands stay integers (bignum-exact on
// overflow), float operands stay floats (NaN errors).
/// Unary `-` — integer operands stay integers (bignum-exact on
/// overflow), float operands stay floats (NaN errors).
pub fn op_neg(val: &Value) -> Result<Value> {
    if let Some(rep) = bignum::int_rep(val) {
        return Ok(match rep {
            IntRep::I64(i) => match i.checked_neg() {
                Some(r) => Value::from_int(r),
                None => bignum::to_value(IntRep::Big(num_bigint::BigInt::from(2i8).pow(63))),
            },
            big => bignum::to_value(IntRep::Big(-big.to_big())),
        });
    }
    match val.as_float() {
        Some(n) if !n.is_nan() => Ok(expr_funcs::float_value(-n)),
        _ => Err(operand_class_error(val, "-", Side::Unary)),
    }
}

// Shift/bitop operand coercion: ints pass; the error names the
// operator, the failing side, and the operand class (9.1 wording).
fn int_operand(v: &Value, op: &str, side: Side) -> Result<i64> {
    v.as_int().ok_or_else(|| operand_class_error(v, op, side))
}
