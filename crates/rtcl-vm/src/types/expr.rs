//! Tcl expression evaluator
//!
//! Supports arithmetic, comparison, logical, bitwise, ternary, and string operations.
//! Operator precedence (lowest to highest):
//!   ternary `?:`, `||`, `&&`, `|`, `^`, `&`,
//!   `==` `!=` `eq` `ne` `in` `ni`, `<` `<=` `>` `>=`, `<<` `>>`,
//!   `+` `-`, `*` `/` `%`, `**`, unary `- + ! ~`

use crate::error::Result;
use crate::interp::Interp;
use crate::types::plain_fns;
use crate::value::Value;

// C3：expr 解析错误消息首行 → TCL PARSE EXPR 的类别元素。
plain_fns! {
    fn expr_parse_error_class(msg: &str) -> &'static str {
        let first = msg.lines().next().unwrap_or("");
        if first.starts_with("unbalanced open paren") || first.starts_with("unbalanced close paren") { "TCL PARSE EXPR UNBALANCED" }
        else if first.starts_with("invalid character") { "TCL PARSE EXPR BADCHAR" }
        else if first.starts_with("invalid bareword") { "TCL PARSE EXPR BAREWORD" }
        else { "TCL PARSE EXPR MISSING" }
    }
}

// Tcl: when the result of an expression is a string that looks like a
// number, it is converted to the number's canonical form — `expr {$x}`
// with x="1e15" yields `1000000000000000.0`, `" 1"` yields `1`, `0x10`
// yields `16`. Non-numeric strings pass through unchanged. (Numeric
// *operators* convert their operands individually; `eq`/`ne` keep
// comparing the original strings.)
plain_fns! {
    fn int_canon(v: &Value) -> Result<Option<Value>> {
        if let Some(i) = v.as_int() { return Ok(Some(Value::from_int(i))); }
        Ok(match super::bignum::parse_int(v.as_str().trim()) {
            Some(super::bignum::IntRep::Big(big)) => Some(Value::from_bigint(big)),
            _ => None,
        })
    }
    fn float_canon(v: &Value) -> Result<Option<Value>> {
        match v.as_float() {
            Some(f) if f.is_nan() => Err(super::expr_funcs::domain_error()),
            Some(f) => Ok(Some(super::expr_funcs::float_value(f))),
            None => Ok(None),
        }
    }
    pub fn canonicalize_result(v: Value) -> Result<Value> {
        if !v.has_str_rep() { return Ok(v); }
        match v.type_name() {
            "int" => Ok(int_canon(&v)?.unwrap_or(v)),
            "float" => Ok(float_canon(&v)?.unwrap_or(v)),
            "string" => match int_canon(&v)? { Some(c) => Ok(c), None => Ok(float_canon(&v)?.unwrap_or(v)) },
            _ => Ok(v),
        }
    }
}

pub(crate) fn expr_parser_rewrite_error(expr: &str) -> Option<String> {
    let b = expr.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        if !(b[i].is_ascii_alphabetic() || b[i] == b'_') {
            i += 1;
            continue;
        }
        let start = i;
        while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
            i += 1;
        }
        let word = &expr[start..i];
        let low = word.to_ascii_lowercase();
        let mut j = i;
        while j < b.len() && b[j].is_ascii_whitespace() {
            j += 1;
        }
        if j < b.len() && b[j] == b'(' {
            let bad = if low == "inf" || low == "infinity" {
                true
            } else if low == "nan" {
                let mut k = j + 1;
                while k < b.len() && (b[k].is_ascii_alphanumeric() || b[k] == b'_') {
                    k += 1;
                }
                !(k > j + 1 && k < b.len() && b[k] == b')')
            } else {
                false
            };
            if bad {
                let mut marked = String::with_capacity(expr.len() + 3);
                marked.push_str(&expr[..start]);
                marked.push_str(word);
                marked.push_str("_@_");
                marked.push_str(&expr[start + word.len()..]);
                return Some(format!(
                    "missing operator at _@_\nin expression \"{}\"",
                    marked
                ));
            }
        }
    }
    None
}

pub(crate) fn apply_expr_syntax_error(interp: &mut Interp, expr: &str, msg: &str) {
    let info = format!("{msg}\n{}", super::expr_check::parsing_frame(expr));
    interp.error_state.set_err_info(Some(info));
    interp.error_state.set_err_fresh(false);
    let class = expr_parse_error_class(msg);
    crate::interp::commands::list::set_error_code(interp, class);
}

#[path = "expr_tests.rs"]
mod tests;

// Tcl integer division: floor semantics (rounds toward negative infinity),
// so `-10 / 3 == -4`. Precondition: `b != 0`.
plain_fns! {
    /// Tcl integer division: floor semantics (rounds toward negative infinity),
    /// so `-10 / 3 == -4`. Precondition: `b != 0`.
    pub(crate) fn floor_div(a: i64, b: i64) -> i64 { let q = a / b; if (a % b != 0) && ((a < 0) != (b < 0)) { q - 1 } else { q } }
    /// Tcl integer modulo: result takes the sign of the divisor,
    /// so `-10 % 3 == 2` and `10 % -3 == -2`. Precondition: `b != 0`.
    pub(crate) fn floor_mod(a: i64, b: i64) -> i64 { let r = a % b; if r != 0 && ((r < 0) != (b < 0)) { r + b } else { r } }
}
