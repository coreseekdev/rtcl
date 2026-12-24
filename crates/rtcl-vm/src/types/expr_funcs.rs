//! Math function evaluation for the Tcl expression parser.

use core::cmp::Ordering;
use num_traits::Signed;

use crate::error::{Error, Result};
use crate::types::fn_rows;
use crate::value::Value;

fn nan_err() -> Error {
    Error::Msg("floating point value is Not a Number".to_string())
}
fn too_large_err() -> Error {
    Error::Msg("integer value too large to represent".to_string())
}
fn sqrt_negative_err() -> Error {
    Error::runtime(
        "square root of negative argument",
        crate::error::ErrorCode::InvalidOp,
    )
}
fn value_arg_err(expected: &str, v: &Value) -> Error {
    Error::Msg(crate::value::expected_report(expected, v))
}
/// tclsh math-domain failure (`ARITH DOMAIN {...}`).
pub(crate) fn domain_error() -> Error {
    Error::runtime(
        "domain error: argument not in valid range",
        crate::error::ErrorCode::Generic,
    )
}
/// A float `Value` carrying Tcl's canonical string form.
pub(crate) fn float_value(f: f64) -> Value {
    Value::from_float(f)
}
fn float_result(t: f64) -> Result<Value> {
    trunc_to_value(t, true)
}

#[inline]
fn numeric_bool(v: &Value, nan_err: impl FnOnce() -> Error) -> Option<Result<bool>> {
    v.as_int().map(|i| Ok(i != 0)).or_else(|| {
        v.as_float().map(|f| {
            if f.is_nan() {
                Err(nan_err())
            } else {
                Ok(f != 0.0)
            }
        })
    })
}
#[inline]
fn trunc_to_value(t: f64, keep_big: bool) -> Result<Value> {
    use super::bignum::{big_from_f64, to_i64_wrap, to_value, IntRep};
    if t >= -(2f64.powi(63)) && t < 2f64.powi(63) {
        return Ok(Value::from_int(t as i64));
    }
    let b = big_from_f64(t).ok_or_else(|| too_large_err())?;
    Ok(if keep_big {
        to_value(IntRep::Big(b))
    } else {
        Value::from_int(to_i64_wrap(&b))
    })
}
fn fix_rand_seed(seed: i64) -> i64 {
    let seed = seed & 0x7FFF_FFFF;
    if seed == 0 || seed == 0x7FFF_FFFF {
        seed ^ 1_2345_9876
    } else {
        seed
    }
}
fn rand_cell(rand_seed: usize) -> &'static std::cell::Cell<Option<i64>> {
    unsafe { &(*(rand_seed as *const crate::interp::Interp)).rand_seed }
}
#[inline]
fn binary_float(
    name: &str,
    args: &[Value],
    f: impl FnOnce(f64, f64) -> Result<f64>,
) -> Result<Value> {
    require_args(name, 2, args.len())?;
    match (args[0].as_float(), args[1].as_float()) {
        (Some(a), Some(b)) => Ok(float_value(f(a, b)?)),
        (None, _) => Err(value_arg_err("floating-point number", &args[0])),
        (_, None) => Err(value_arg_err("floating-point number", &args[1])),
    }
}
#[inline]
fn unary_class(name: &str, args: &[Value], f: impl FnOnce(FpClass) -> bool) -> Result<Value> {
    require_args(name, 1, args.len())?;
    Ok(Value::from_int(f(fp_class(&args[0])?) as i64))
}

// Tcl boolean word parsing: case-insensitive, any unique-prefix
// abbreviation of true/false/yes/no/on/off. Returns `None` for ambiguous
// ("o" — on/off) or unrecognized strings.  9.1 起不再 trim：带首尾空白
// 的串不是布尔（`expr {" true " && 1}` → expected boolean value but
// got " true "；裸词 ` true ` 由词法空白跳过处理，不受影响）。
pub(crate) fn bool_from_string(s: &str) -> Option<bool> {
    let lower = s.to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    let mut candidates = ["true", "false", "yes", "no", "on", "off"]
        .iter()
        .filter(|word| word.starts_with(lower.as_str()));
    let first = *candidates.next()?;
    if candidates.next().is_some() {
        return None;
    }
    Some(matches!(first, "true" | "yes" | "on"))
}
#[inline]
pub fn strict_bool(v: &Value) -> Result<bool> {
    if let Some(r) = numeric_bool(v, nan_err) {
        return r;
    }
    bool_from_string(v.as_str()).map_or_else(
        || {
            Err(Error::Msg(crate::value::expected_report(
                "boolean value",
                v,
            )))
        },
        Ok,
    )
}
pub(crate) fn not_operand(v: &Value) -> Result<bool> {
    let err = || super::expr_ops::operand_class_error(v, "!", super::expr_ops::Side::Unary);
    if let Some(r) = numeric_bool(v, err) {
        return r;
    }
    bool_from_string(v.as_str()).map_or_else(|| Err(err()), Ok)
}
pub(crate) fn nan_pair(a: &Value, b: &Value) -> bool {
    let numeric = |v: &Value| v.as_int().is_some() || v.as_float().is_some();
    let nan = |v: &Value| v.as_float().map(|f| f.is_nan()).unwrap_or(false);
    numeric(a) && numeric(b) && (nan(a) || nan(b))
}
pub(crate) fn numeric_cmp(a: &Value, b: &Value) -> Option<Ordering> {
    use super::bignum::{cmp_rep_float, int_rep, IntRep};
    match (int_rep(a), int_rep(b)) {
        (Some(IntRep::I64(x)), Some(IntRep::I64(y))) => Some(x.cmp(&y)),
        (Some(x), Some(y)) => Some(x.to_big().cmp(&y.to_big())),
        (Some(x), None) => b.as_float().and_then(|y| cmp_rep_float(&x, y)),
        (None, Some(y)) => a
            .as_float()
            .and_then(|x| cmp_rep_float(&y, x).map(Ordering::reverse)),
        (None, None) => a.as_float()?.partial_cmp(&b.as_float()?),
    }
}

/// `abs()`: tclsh's ExprAbsCmd returns its argument **unchanged** when the
/// value is already non-negative (`::tcl::mathfunc::abs { \t0x0}` renders
/// " \t0x0", `abs 1e-324` renders "1e-324"), canonical only for negatives
/// (probed).  NaN is an error.
fn abs_value(v: &Value) -> Result<Value> {
    use super::bignum::{to_value, IntRep};
    let signed_zero = v.as_str().trim_start().starts_with('-');
    if let Some(rep) = super::bignum::int_rep(v) {
        return match rep {
            IntRep::I64(i) if i > 0 => Ok(v.clone()),
            IntRep::I64(0) if !signed_zero => Ok(v.clone()),
            IntRep::I64(i) => Ok(Value::from_int(match i.checked_abs() {
                Some(r) => r,
                None => {
                    return Ok(to_value(IntRep::Big(
                        num_bigint::BigInt::from(2i8).pow(63u32),
                    )))
                }
            })),
            IntRep::Big(b) if !b.is_negative() && !signed_zero => Ok(v.clone()),
            IntRep::Big(b) => Ok(to_value(IntRep::Big(-b))),
        };
    }
    match v.as_float() {
        Some(d) if d.is_nan() => Err(nan_err()),
        Some(d) if d < 0.0 => Ok(float_value(-d)),
        Some(d) if d == 0.0 && d.is_sign_negative() => Ok(float_value(0.0)),
        Some(_) => Ok(v.clone()),
        None => Err(value_arg_err("number", v)),
    }
}

// Shared `int()`/`entier()`/`wide()` body.  NaN and infinities error
// ("integer value too large to represent" / "floating point value is
// Not a Number"); doubles truncate toward zero exactly; `wrap` takes the
// low 64 bits of the exact integer (9.1's `wide()` alone), otherwise
// bignums survive (`int()`/`entier()` in 9.1).
fn int_or_entier(v: &Value, keep_big: bool) -> Result<Value> {
    use super::bignum::{to_i64_wrap, to_value, IntRep};
    if let Some(rep) = super::bignum::int_rep(v) {
        return Ok(match rep {
            IntRep::I64(i) => Value::from_int(i),
            big if keep_big => to_value(big),
            big => Value::from_int(to_i64_wrap(&big.to_big())),
        });
    }
    match v.as_float() {
        Some(n) if n.is_nan() => Err(nan_err()),
        Some(n) if n.is_infinite() => Err(too_large_err()),
        Some(n) => trunc_to_value(n.trunc(), keep_big),
        None => Err(value_arg_err("number", v)),
    }
}
fn require_args(name: &str, expected: usize, actual: usize) -> Result<()> {
    if actual == expected {
        return Ok(());
    }
    let kind = if actual < expected {
        "not enough"
    } else {
        "too many"
    };
    Err(Error::Msg(format!(
        "{kind} arguments for math function \"{name}\""
    )))
}
pub(crate) fn f64_arg(v: &Value) -> Result<f64> {
    if let Some(rep) = super::bignum::int_rep(v) {
        return Ok(match rep {
            super::bignum::IntRep::I64(i) => i as f64,
            super::bignum::IntRep::Big(b) => super::bignum::to_f64(&b),
        });
    }
    match v.as_float() {
        Some(f) if !f.is_nan() => Ok(f),
        Some(_) => Err(nan_err()),
        None => Err(value_arg_err("floating-point number", v)),
    }
}
pub(crate) fn fp_classify_word(v: &Value) -> Result<&'static str> {
    Ok(match fp_class(v)? {
        FpClass::Zero => "zero",
        FpClass::Subnormal => "subnormal",
        FpClass::Normal => "normal",
        FpClass::Infinite => "infinite",
        FpClass::Nan => "nan",
    })
}
fn check_double(r: f64, errno_err: bool) -> Result<Value> {
    if r.is_nan() {
        return Err(domain_error());
    }
    if errno_err && r.is_subnormal() {
        return Err(Error::Msg(
            "floating-point value too large to represent".to_string(),
        ));
    }
    Ok(float_value(r))
}
fn c99_unary(name: &str, args: &[Value], errno_err: bool, f: impl Fn(f64) -> f64) -> Result<Value> {
    require_args(name, 1, args.len())?;
    let x = f64_arg(&args[0])?;
    check_double(f(x), errno_err)
}
fn c99_binary(
    name: &str,
    args: &[Value],
    errno_err: bool,
    f: impl Fn(f64, f64) -> f64,
) -> Result<Value> {
    require_args(name, 2, args.len())?;
    let (a, b) = (f64_arg(&args[0])?, f64_arg(&args[1])?);
    check_double(f(a, b), errno_err)
}

/// IEEE 浮点分类（fpclassify 的五类）。
#[derive(Clone, Copy, PartialEq)]
enum FpClass {
    Zero,
    Subnormal,
    Normal,
    Infinite,
    Nan,
}

fn classify(d: f64) -> FpClass {
    match d {
        x if x.is_nan() => FpClass::Nan,
        x if x.is_infinite() => FpClass::Infinite,
        0.0 => FpClass::Zero,
        x if x.is_subnormal() => FpClass::Subnormal,
        _ => FpClass::Normal,
    }
}
fn fp_class(v: &Value) -> Result<FpClass> {
    use super::bignum::IntRep;
    if let Some(IntRep::I64(i)) = super::bignum::int_rep(v) {
        return Ok(if i == 0 {
            FpClass::Zero
        } else {
            FpClass::Normal
        });
    }
    v.as_float()
        .map(classify)
        .ok_or_else(|| value_arg_err("number", v))
}
fn int_arg_32(v: &Value) -> Result<i32> {
    use super::bignum::IntRep;
    let l: i64 = match super::bignum::int_rep(v) {
        Some(IntRep::I64(i)) => i,
        Some(IntRep::Big(b)) => i64::try_from(b.clone()).map_err(|_| too_large_err())?,
        None => return Err(value_arg_err("integer", v)),
    };
    if !(i32::MIN as i64..=u32::MAX as i64).contains(&l) {
        return Err(too_large_err());
    }
    Ok(l as u32 as i32)
}

/// C99 函数族执行体：expr 内 `f(x)` 与 `tcl::mathfunc::f` 命令共用。
/// 各函数的 `errno_err` 旗标与边界钉形见 [`check_double`]。
pub(crate) fn call_c99_math_func(name: &str, args: Vec<Value>) -> Result<Value> {
    use super::c99::sys;
    match name {
        "acosh" => c99_unary(name, &args, false, sys::acosh),
        "asinh" => c99_unary(name, &args, true, sys::asinh),
        "atanh" => c99_unary(name, &args, true, sys::atanh),
        "cbrt" => c99_unary(name, &args, false, sys::cbrt),
        "erf" => c99_unary(name, &args, false, sys::erf),
        "erfc" => c99_unary(name, &args, true, sys::erfc),
        "exp2" => c99_unary(name, &args, false, sys::exp2),
        "expm1" => c99_unary(name, &args, false, sys::expm1),
        "gamma" => c99_unary(name, &args, false, sys::tgamma),
        "lgamma" => c99_unary(name, &args, false, sys::lgamma),
        "log1p" => c99_unary(name, &args, false, sys::log1p),
        "log2" => c99_unary(name, &args, false, sys::log2),
        "logb" => c99_unary(name, &args, false, sys::logb),
        "trunc" => c99_unary(name, &args, false, sys::trunc),
        "copysign" => c99_binary(name, &args, false, sys::copysign),
        "dim" => c99_binary(name, &args, false, sys::fdim),
        "nextafter" => c99_binary(name, &args, true, sys::nextafter),
        "remainder" => c99_binary(name, &args, false, sys::remainder),
        "fma" => {
            require_args(name, 3, args.len())?;
            let (a, b, c) = (f64_arg(&args[0])?, f64_arg(&args[1])?, f64_arg(&args[2])?);
            check_double(sys::fma(a, b, c), false)
        }
        "ldexp" => {
            require_args(name, 2, args.len())?;
            let x = f64_arg(&args[0])?;
            let y = int_arg_32(&args[1])?;
            check_double(sys::ldexp(x, y), false)
        }
        "isinf" => unary_class(name, &args, |c| c == FpClass::Infinite),
        "isfinite" => unary_class(name, &args, |c| c != FpClass::Infinite && c != FpClass::Nan),
        "isnan" => unary_class(name, &args, |c| c == FpClass::Nan),
        "isnormal" => unary_class(name, &args, |c| c == FpClass::Normal),
        "issubnormal" => unary_class(name, &args, |c| c == FpClass::Subnormal),
        "isunordered" => {
            require_args(name, 2, args.len())?;
            let a = fp_class(&args[0])?;
            let b = fp_class(&args[1])?;
            Ok(Value::from_int(
                ((a == FpClass::Nan) || (b == FpClass::Nan)) as i64,
            ))
        }
        "signbit" => {
            require_args(name, 1, args.len())?;
            use super::bignum::IntRep;
            match super::bignum::int_rep(&args[0]) {
                Some(IntRep::I64(i)) => Ok(Value::from_int((i < 0) as i64)),
                Some(IntRep::Big(b)) => Ok(Value::from_int(b.is_negative() as i64)),
                None => match args[0].as_float() {
                    Some(d) => Ok(Value::from_int(d.is_sign_negative() as i64)),
                    None => Err(value_arg_err("number", &args[0])),
                },
            }
        }
        _ => Err(Error::Msg(format!(
            "invalid command name \"tcl::mathfunc::{name}\""
        ))),
    }
}

/// Evaluate a built-in math function by name.
///
/// `rand_seed` is used only for `rand()` — caller provides a unique value.
pub(crate) fn call_math_func(name: &str, args: Vec<Value>, rand_seed: usize) -> Result<Value> {
    match name {
        "abs" => {
            require_args(name, 1, args.len())?;
            abs_value(&args[0])
        }
        "int" | "entier" => {
            require_args(name, 1, args.len())?;
            int_or_entier(&args[0], true)
        }
        "wide" => {
            require_args(name, 1, args.len())?;
            int_or_entier(&args[0], false)
        }
        "double" => {
            require_args(name, 1, args.len())?;
            let v = &args[0];
            if let Some(rep) = super::bignum::int_rep(v) {
                return Ok(float_value(match rep {
                    super::bignum::IntRep::Big(b) => super::bignum::to_f64(&b),
                    super::bignum::IntRep::I64(i) => i as f64,
                }));
            }
            match v.as_float() {
                Some(n) if n.is_nan() => Err(nan_err()),
                Some(n) => Ok(float_value(n)),
                None => Err(Error::Msg(format!(
                    "expected floating-point number but got \"{}\"",
                    v.as_str()
                ))),
            }
        }
        "bool" => {
            require_args(name, 1, args.len())?;
            Ok(Value::from_bool(strict_bool(&args[0])?))
        }
        "round" => {
            require_args(name, 1, args.len())?;
            let v = &args[0];
            if let Some(rep) = super::bignum::int_rep(v) {
                return Ok(super::bignum::to_value(rep));
            }
            match v.as_float() {
                Some(n) => float_result(n.round()),
                None => Err(Error::type_mismatch("number", "non-numeric value")),
            }
        }
        "floor" | "ceil" => {
            require_args(name, 1, args.len())?;
            let n = args[0]
                .as_float()
                .ok_or_else(|| Error::type_mismatch("number", "non-numeric value"))?;
            Ok(float_value(if name == "floor" {
                n.floor()
            } else {
                n.ceil()
            }))
        }
        "sqrt" => {
            require_args(name, 1, args.len())?;
            if let Some(rep) = super::bignum::int_rep(&args[0]) {
                let b = rep.to_big();
                return if b.is_negative() {
                    Err(domain_error())
                } else {
                    Ok(float_value(super::bignum::sqrt_to_f64(&b)))
                };
            }
            match args[0].as_float() {
                Some(n) if n >= 0.0 => Ok(float_value(n.sqrt())),
                Some(_) => Err(domain_error()),
                None => Err(value_arg_err("floating-point number", &args[0])),
            }
        }
        "pow" => binary_float(name, &args, |a, b| {
            if a < 0.0 && b.fract() != 0.0 {
                Err(domain_error())
            } else {
                Ok(a.powf(b))
            }
        }),
        "fmod" => binary_float(name, &args, |a, b| {
            if b == 0.0 {
                Err(domain_error())
            } else {
                Ok(a % b)
            }
        }),
        "atan2" => binary_float(name, &args, |a, b| Ok(a.atan2(b))),
        "hypot" => binary_float(name, &args, |a, b| Ok(a.hypot(b))),
        "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "log" | "log10" | "exp" | "sinh"
        | "cosh" | "tanh" => {
            require_args(name, 1, args.len())?;
            let n = args[0]
                .as_float()
                .ok_or_else(|| value_arg_err("floating-point number", &args[0]))?;
            if (matches!(name, "log" | "log10") && n < 0.0)
                || (matches!(name, "asin" | "acos") && !(-1.0..=1.0).contains(&n))
            {
                return Err(domain_error());
            }
            let f: fn(f64) -> f64 = match name {
                "sin" => f64::sin,
                "cos" => f64::cos,
                "tan" => f64::tan,
                "asin" => f64::asin,
                "acos" => f64::acos,
                "atan" => f64::atan,
                "log" => f64::ln,
                "log10" => f64::log10,
                "exp" => f64::exp,
                "sinh" => f64::sinh,
                "cosh" => f64::cosh,
                _ => f64::tanh,
            };
            Ok(float_value(f(n)))
        }
        "min" | "max" => {
            let Some(first) = args.first() else {
                return Err(Error::Msg(format!(
                    "not enough arguments for math function \"{name}\""
                )));
            };
            let mut best = first.clone();
            for v in &args[1..] {
                let ord = numeric_cmp(v, &best).ok_or_else(|| {
                    let v_num = super::bignum::int_rep(v).is_some() || v.as_float().is_some();
                    value_arg_err("number", if v_num { &best } else { v })
                })?;
                let take = if name == "min" {
                    ord == Ordering::Less
                } else {
                    ord == Ordering::Greater
                };
                if take {
                    best = v.clone();
                }
            }
            Ok(best)
        }
        "rand" => {
            require_args(name, 0, args.len())?;
            let cell = rand_cell(rand_seed);
            let seed = cell.get().unwrap_or_else(|| {
                let s0 = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.subsec_nanos() as i64)
                    .unwrap_or(0)
                    ^ (rand_seed as i64);
                let s1 = fix_rand_seed(s0);
                cell.set(Some(s1));
                s1
            });
            let tmp = seed / 127773;
            let mut next = 16807 * (seed - tmp * 127773) - 2836 * tmp;
            if next < 0 {
                next += 2147483647;
            }
            cell.set(Some(next));
            Ok(float_value(next as f64 / 2147483647.0))
        }
        "srand" => {
            require_args(name, 1, args.len())?;
            let w = match super::bignum::int_rep(&args[0]) {
                Some(super::bignum::IntRep::I64(i)) => i,
                Some(super::bignum::IntRep::Big(b)) => super::bignum::to_i64_wrap(&b),
                None => {
                    let msg = format!("expected integer but got \"{}\"", args[0].as_str());
                    return Err(Error::runtime(msg, crate::error::ErrorCode::Generic));
                }
            };
            rand_cell(rand_seed).set(Some(fix_rand_seed(w)));
            call_math_func("rand", Vec::new(), rand_seed)
        }
        "isqrt" => {
            require_args(name, 1, args.len())
                .map_err(|e| Error::runtime(e.message_text(), crate::error::ErrorCode::Generic))?;
            if let Some(rep) = super::bignum::int_rep(&args[0]) {
                let neg = match &rep {
                    super::bignum::IntRep::I64(i) => *i < 0,
                    super::bignum::IntRep::Big(b) => b.is_negative(),
                };
                if neg {
                    return Err(sqrt_negative_err());
                }
                let r = match rep {
                    super::bignum::IntRep::I64(i) => {
                        let mut g = (i as f64).sqrt() as i64;
                        while g > 0 && g.checked_mul(g).is_none_or(|g2| g2 > i) {
                            g -= 1;
                        }
                        while g
                            .checked_add(1)
                            .and_then(|g1| g1.checked_mul(g1))
                            .is_some_and(|g2| g2 <= i)
                        {
                            g += 1;
                        }
                        g
                    }
                    super::bignum::IntRep::Big(b) => {
                        let r = super::bignum::isqrt(&b);
                        return match i64::try_from(r.clone()) {
                            Ok(i) => Ok(Value::from_int(i)),
                            Err(_) => Ok(super::bignum::to_value(super::bignum::IntRep::Big(r))),
                        };
                    }
                };
                return Ok(Value::from_int(r));
            }
            match args[0].as_float() {
                Some(n) if n.is_nan() => Err(nan_err()),
                Some(n) if n >= 0.0 => Ok(Value::from_int((n.sqrt()) as i64)),
                Some(_) => Err(sqrt_negative_err()),
                None => Err(Error::runtime(
                    crate::value::value_report("number", args[0].as_str()),
                    crate::error::ErrorCode::Generic,
                )),
            }
        }
        "nan" => Err(domain_error()),
        "acosh" | "asinh" | "atanh" | "cbrt" | "copysign" | "dim" | "erf" | "erfc" | "exp2"
        | "expm1" | "fma" | "gamma" | "isfinite" | "isinf" | "isnan" | "isnormal"
        | "issubnormal" | "isunordered" | "ldexp" | "lgamma" | "log1p" | "log2" | "logb"
        | "nextafter" | "remainder" | "signbit" | "trunc" => call_c99_math_func(name, args),
        _ => Err(Error::Msg(format!(
            "invalid command name \"tcl::mathfunc::{}\"",
            name
        ))),
    }
}
