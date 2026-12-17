//! 9.1 新增的浮点/整数分解命令：`fpclassify`（TIP 521）、`divmod`/
//! `frexp`/`modf`/`remquo`（TIP 745）。语义与文案按 9.1.0 源码
//! （generic/tclBasic.c 的 FloatClassifyObjCmd / DivModObjCmd /
//! FracExpObjCmd / ModFObjCmd / RemQuoObjCmd）与 oracle 逐字节钉形：
//!
//! - `divmod` 的宽整路径保留上游 quirk——商为负时再减一的判断是
//!   `(q*y) != y`（8.6 是 `!= x`），因此 `divmod -6 1` 是 `{-7 1}`、
//!   `divmod -100 10` 是 `{-11 10}`，与 `/`、`%` 不一致；bignum 路径
//!   则是真正的 floor 除法。`MIN / -1` 上游直接 SIGFPE，这里用精确
//!   整数运算兜住不崩。
//! - `remquo` 域错误时上游返回的 quo 是未初始化栈垃圾（不可钉形），
//!   rtcl 返回 0；remainder 与上游同为带符号 NaN（印作 "-NaN"）。

use super::super::Interp;
use super::compat::bail;
use crate::error::{Error, ErrorCode, Result};
use crate::types::bignum::{int_rep, to_value, IntRep};
use crate::types::c99::sys;
use crate::types::expr_funcs::{f64_arg, float_value, fp_classify_word};
use crate::value::Value;

macro_rules! row_fns {
    ($( $(#[$meta:meta])* $vis:vis fn $name:ident($($arg:tt)*) $(-> $ret:ty)? $body:block )*) => {
        $( $(#[$meta])* $vis fn $name($($arg)*) $(-> $ret)? $body )*
    };
}
pub(crate) use row_fns;

row_fns! {
    fn expected_number(v: &Value) -> Error { crate::error::Error::Msg(format!("expected number but got \"{}\"", v.as_str())) }
    fn big_value(b: num_bigint::BigInt) -> Value { match i64::try_from(b.clone()) { Ok(i) => Value::from_int(i), Err(_) => to_value(IntRep::Big(b)) } }
    fn divide_by_zero() -> Error { Error::runtime("divide by zero", ErrorCode::InvalidOp) }
}

fn unary_arg<'a>(args: &'a [Value], name: &str) -> Result<&'a Value> {
    if args.len() != 2 {
        return Err(Error::wrong_args_msg(format!(
            "wrong # args: should be \"{name} floatValue\""
        )));
    }
    Ok(&args[1])
}

fn binary_args<'a>(args: &'a [Value], name: &str, usage: &str) -> Result<(&'a Value, &'a Value)> {
    if args.len() != 3 {
        return Err(Error::wrong_args_msg(format!(
            "wrong # args: should be \"{name} {usage}\""
        )));
    }
    Ok((&args[1], &args[2]))
}

// `fpclassify value` — 返回 zero/subnormal/normal/infinite/nan。
row_fns! {
    pub fn cmd_fpclassify(_interp: &mut Interp, args: &[Value]) -> Result<Value> { unary_arg(args, "fpclassify").and_then(|v| fp_classify_word(v).map(Value::from_str)) }
}

/// `frexp floatValue` — {fraction exponent}（frexp.n）。
pub fn cmd_frexp(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let (frac, exp) = sys::frexp(f64_arg(unary_arg(args, "frexp")?)?);
    Ok(Value::from_list(&[
        float_value(frac),
        Value::from_int(exp as i64),
    ]))
}

/// `modf floatValue` — {integralPart fractionalPart}（modf.n）。
pub fn cmd_modf(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let (int_part, frac_part) = sys::modf(f64_arg(unary_arg(args, "modf")?)?);
    Ok(Value::from_list(&[
        float_value(int_part),
        float_value(frac_part),
    ]))
}

/// `remquo dividend divisor` — {remainder quotient-bits}（remquo.n）。
pub fn cmd_remquo(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let (x, y) = binary_args(args, "remquo", "dividend divisor")?;
    let (mut rem, mut quo) = sys::remquo(f64_arg(x)?, f64_arg(y)?);
    if rem.is_nan() {
        // 上游域错误的 NaN 带符号位（印作 "-NaN"）；quo 是垃圾，给 0。
        rem = f64::from_bits(0xfff8_0000_0000_0000u64);
        quo = 0;
    }
    Ok(Value::from_list(&[
        float_value(rem),
        Value::from_int(quo as i64),
    ]))
}

/// `divmod dividend divisor` — {quotient remainder}（divmod.n）。
pub fn cmd_divmod(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let (x, y) = binary_args(args, "divmod", "dividend divisor")?;
    // GetNumberFromObj 口径：先看是不是数字（浮点也算），再要求整数。
    let int_arg = |v: &Value, what: &str| -> Result<IntRep> {
        match int_rep(v) {
            Some(rep) => Ok(rep),
            None if v.as_float().is_some() => bail!("{what} must be an integer"),
            None => Err(expected_number(v)),
        }
    };
    let rep_x = int_arg(x, "dividend")?;
    let rep_y = int_arg(y, "divisor")?;
    // bignum 参与即走大数路径（9.1 的 typeX/typeY BIG 分支）：真正的
    // floor 除法——商向 -inf 取整，余数与除数同号。
    if matches!(rep_x, IntRep::Big(_)) || matches!(rep_y, IntRep::Big(_)) {
        use num_integer::Integer;
        let (bx, by) = (rep_x.to_big(), rep_y.to_big());
        if by == num_bigint::BigInt::from(0i8) {
            return Err(divide_by_zero());
        }
        let q = Integer::div_floor(&bx, &by);
        let r = Integer::mod_floor(&bx, &by);
        return Ok(Value::from_list(&[to_value(IntRep::Big(q)), big_value(r)]));
    }
    let (IntRep::I64(xi), IntRep::I64(yi)) = (rep_x, rep_y) else {
        unreachable!("i64 path pre-checked")
    };
    if yi == 0 {
        return Err(divide_by_zero());
    }
    // 宽整路径：C 截断商 + 上游 quirk 调整（(q*y) != y），余数按
    // Tcl_WideUInt 回绕算术计算。MIN / -1 上游 SIGFPE；wrapping 兜住不崩。
    let mut q = xi.wrapping_div(yi);
    let adjust = q < 0 || (q == 0 && ((xi < 0 && yi > 0) || (xi > 0 && yi < 0)));
    if adjust && q.wrapping_mul(yi) != yi {
        q = q.wrapping_sub(1);
    }
    let r = (xi as u64).wrapping_sub((yi as u64).wrapping_mul(q as u64)) as i64;
    Ok(Value::from_list(&[Value::from_int(q), Value::from_int(r)]))
}
