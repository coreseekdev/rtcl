//! `::tcl::mathop::*` — the expr-operator command set (tclsh 8.6.17
//! registers 23 of them; rtcl previously exposed only `+`).  One generic
//! handler dispatches on the operator; semantics come from
//! [`super::super::super::types::expr_ops`] so commands, the expr parser
//! and the bytecode executor share one implementation.
//!
//! Arity quirks pinned against tclsh 8.6.17:
//! - folds (`+ * & | ^ **`) accept zero arguments and return the identity
//!   (`+` → 0, `*`/`**` → 1, `&` → -1, `|`/`^` → 0);
//! - `-` needs ≥1 (unary negates), `/` needs ≥1 (unary reciprocal);
//! - comparisons accept n ≥ 1 (single operand is trivially true);
//! - `~`/`!` take exactly one operand, `%`/`<<`/`>>` exactly two, and
//!   `in`/`ni` exactly `value list`.

use super::compat::err;
use crate::error::{Error, Result};
use crate::interp::Interp;
use crate::types::expr_ops;
use crate::value::Value;

fn check_arity(args: &[Value], cond: bool, sig: &str) -> Result<()> {
    if cond {
        return Err(arity_invoked(&args[0], sig));
    }
    Ok(())
}

pub fn cmd_mathop(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // args[0] is the invoked word (tcl::mathop::<<) — the operator is its
    // last path segment.
    let op = args[0].as_str().rsplit("::").next().unwrap_or("");
    let rest = &args[1..];
    match op {
        "+" | "*" | "&" | "|" | "^" | "**" => fold(op, rest),
        "-" | "/" => {
            if rest.is_empty() {
                return Err(arity_invoked(&args[0], "value ?value ...?"));
            }
            let ch = op.chars().next().unwrap();
            let mut acc = rest[0].clone();
            if rest.len() == 1 {
                // Unary / is the reciprocal: real division, not expr's
                // integer floor division (tclsh: `/ 2` = 0.5).
                let id = if ch == '-' {
                    Value::from_int(0)
                } else {
                    Value::from_float(1.0)
                };
                return expr_ops::numeric_binop(&id, &acc, ch);
            }
            for v in &rest[1..] {
                acc = expr_ops::numeric_binop(&acc, v, ch)?;
            }
            Ok(acc)
        }
        "%" => {
            check_arity(args, rest.len() == 2, "integer integer")?;
            expr_ops::int_mod(&rest[0], &rest[1])
        }
        "<<" | ">>" => {
            check_arity(args, rest.len() == 2, "integer shift")?;
            expr_ops::int_shift(&rest[0], &rest[1], op == "<<")
        }
        "<" | "<=" | ">" | ">=" | "==" => chain(rest, |a, b| {
            // cc 编码 = cmp_bool 的超指令序（0=<, 1=>, 2=<=, 3=>=, 4==）——
            // 旧表 <=/1、>/2 与该序换位（mathop-23.2 钉形：`<= a b` 按
            // > 求值、`> a b` 按 <= 求值）。
            let cc = match op {
                "<" => 0,
                ">" => 1,
                "<=" => 2,
                ">=" => 3,
                _ => 4,
            };
            Ok(Value::from_bool(expr_ops::cmp_bool(a, b, cc)))
        }),
        // 9.1 钉形（tclBasic.c mathOpCmds）：`!=` 与 `ne` 是
        // TclSingleOpCmd numArgs=2——严格两参，不是排序链；同表的
        // `< <= > >= == eq lt le gt ge` 才是 TclSortingOpCmd nary
        // （0 参空真 1）。实测 `::tcl::mathop::!= 1` 与 `ne 1 2 3` 报
        // wrong # args "value value"。
        "!=" | "ne" => {
            check_arity(args, rest.len() != 2, "value value")?;
            if op == "!=" {
                Ok(Value::from_bool(!expr_ops::cmp_bool(&rest[0], &rest[1], 4)))
            } else {
                Ok(expr_ops::op_str_ne(&rest[0], &rest[1]))
            }
        }
        // lt/le/gt/ge（9.0 新增，TIP 461）：纯 UNICODE 字符串比较链
        // —— `::tcl::mathop::lt 2 10` 是 0（"2">"10" 的字典序），与
        // 数值比较运算符 `<` 系分界。少于两个实参恒真（9.1 手册）。
        "lt" | "le" | "gt" | "ge" => chain(rest, |a, b| {
            let ord = a.as_str().cmp(b.as_str());
            let ok = match op {
                "lt" => ord == core::cmp::Ordering::Less,
                "le" => ord != core::cmp::Ordering::Greater,
                "gt" => ord == core::cmp::Ordering::Greater,
                _ => ord != core::cmp::Ordering::Less,
            };
            Ok(Value::from_bool(ok))
        }),
        "eq" => chain(rest, |a, b| Ok(expr_ops::op_str_eq(a, b))),
        "~" => {
            check_arity(args, rest.len() != 1, "integer")?;
            // expr 同源（op_bitnot = bignum 精确 + 9.1 文案 `cannot use
            // non-numeric string "x" as operand of "~"`）——本地
            // i64-only 重复实现已删（mathop-21.1 钉形：~ 2^87 精确）。
            expr_ops::op_bitnot(&rest[0])
        }
        "!" => {
            check_arity(args, rest.len() != 1, "boolean")?;
            expr_ops::op_not(&rest[0])
        }
        "in" | "ni" => {
            check_arity(args, rest.len() != 2, "value list")?;
            let list = super::list::strict_list(interp, &rest[1])?;
            let found = list.iter().any(|item| item.as_str() == rest[0].as_str());
            Ok(Value::from_bool(found != (op == "ni")))
        }
        _ => Err(err!("unknown math operator \"{}\"", op)),
    }
}

fn arity_invoked(invoked: &Value, sig: &str) -> Error {
    // 9.1 钉形：usage 回显调用点的命令字面（tclsh 的 Tcl_WrongNumArgs
    // 用 objv[0]）——`::tcl::mathop::in` 报 "::tcl::mathop::in value
    // list"，`tcl::mathop::in` 报 "tcl::mathop::in value list"。
    Error::wrong_args_msg(format!(
        "wrong # args: should be \"{} {}\"",
        invoked.as_str(),
        sig
    ))
}

fn fold(op: &str, rest: &[Value]) -> Result<Value> {
    if rest.is_empty() {
        return Ok(Value::from_int(match op {
            "&" => -1,
            "*" | "**" => 1,
            _ => 0,
        }));
    }
    let ch = op.chars().next().unwrap();
    if op == "**" {
        // ** folds RIGHT-associative (tclsh: `** 2 3 2` = 2**(3**2) = 512).
        let mut acc = rest[rest.len() - 1].clone();
        for v in rest[..rest.len() - 1].iter().rev() {
            acc = expr_ops::op_pow(v.clone(), acc)?;
        }
        return Ok(acc);
    }
    let bit = matches!(op, "&" | "|" | "^");
    let step = |a: &Value, b: &Value| {
        if bit {
            expr_ops::int_bitop(a, b, ch)
        } else {
            expr_ops::numeric_binop(a, b, ch)
        }
    };
    // 折叠从第一个操作数起步；单操作数经单位元步仍过数值校验。
    let mut acc = rest[0].clone();
    if rest.len() == 1 {
        let id = Value::from_int(if op == "&" {
            -1
        } else if op == "*" {
            1
        } else {
            0
        });
        return step(&acc, &id);
    }
    for v in &rest[1..] {
        acc = step(&acc, v)?;
    }
    Ok(acc)
}

fn chain(rest: &[Value], f: impl Fn(&Value, &Value) -> Result<Value>) -> Result<Value> {
    if rest.is_empty() {
        return Ok(Value::from_int(1));
    }
    for w in rest.windows(2) {
        let ok = f(&w[0], &w[1])?;
        if ok.as_str() == "0" {
            return Ok(Value::from_int(0));
        }
    }
    Ok(Value::from_int(1))
}

#[cfg(test)]
mod compile_tests {
    use crate::interp::commands::compat::case_tests;

    case_tests!(
        include_str!("data/mathop_cases.txt"),
        compiled_assoc_mathop_uses_tcl_reverse_fold => "compiled_assoc_mathop_uses_tcl_reverse_fold"
    );
}
