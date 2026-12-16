//! Tcl expression evaluator
//!
//! Supports arithmetic, comparison, logical, bitwise, ternary, and string operations.
//! Operator precedence (lowest to highest):
//!   ternary `?:`, `||`, `&&`, `|`, `^`, `&`,
//!   `==` `!=` `eq` `ne` `in` `ni`, `<` `<=` `>` `>=`, `<<` `>>`,
//!   `+` `-`, `*` `/` `%`, `**`, unary `- + ! ~`

use super::expr_ops;
use crate::error::{Error, Result};
use crate::interp::commands::list::strict_list;
use crate::interp::Interp;
use crate::value::Value;

/// Evaluate a Tcl expression
pub fn eval_expr(interp: &mut Interp, expr: &str) -> Result<Value> {
    eval_expr_gen(interp, expr, true)
}

/// Condition contexts (`if`/`elseif`/`while`/`for`): tclsh converts the
/// condition value with jumpFalse BEFORE any result canonicalization, so
/// a NaN condition errors with the conversion message
/// (`while {NaN}` → floating point value is Not a Number) instead of the
/// expr-command's canonicalization domain error (`expr {NaN}`).
pub fn eval_expr_cond(interp: &mut Interp, expr: &str) -> Result<Value> {
    eval_expr_gen(interp, expr, false)
}

fn eval_expr_gen(interp: &mut Interp, expr: &str, canon: bool) -> Result<Value> {
    // tclsh's parser rejects malformed expressions before any
    // evaluation; run the same syntax pre-pass and log its errorInfo
    // frame the way the C parser does (ERR_ALREADY_LOGGED: the harness
    // continues the accumulated info with `invoked from within`).
    //
    // check_expr is a pure function of the text (a tclCompExpr.c port
    // that only inspects syntax), and loop conditions re-run it every
    // iteration — memoize the verdict.  Failures are memoized too: the
    // message is deterministic; the err_info frame is rebuilt per call
    // exactly as before.
    const EXPR_CHECK_CACHE_MAX: usize = 4096;
    const EXPR_CHECK_CACHE_MAX_EXPR: usize = 65_536;
    let verdict = match interp.cc.expr_check_cache.get(expr) {
        Some(v) => v.clone(),
        None => {
            let v = super::expr_check::check_expr_with_options(expr, interp.raw_strings());
            if expr.len() <= EXPR_CHECK_CACHE_MAX_EXPR {
                let cost = expr.len().saturating_mul(2)
                    + 128
                    + match &v {
                        Err(m) => m.len(),
                        Ok(()) => 0,
                    };
                if interp.cc.expr_check_cache.len() >= EXPR_CHECK_CACHE_MAX
                    || interp.cc.expr_check_cache_bytes + cost
                        > crate::interp::EXPR_CACHE_BYTE_BUDGET
                {
                    interp.cc.expr_check_cache.clear();
                    interp.cc.expr_check_cache_bytes = 0;
                }
                interp
                    .cc
                    .expr_check_cache
                    .insert(expr.to_string(), v.clone());
                interp.cc.expr_check_cache_bytes += cost;
            }
            v
        }
    };
    if let Err(msg) = verdict {
        interp.error_state.set_err_info(Some(format!(
            "{}\n{}",
            msg,
            super::expr_check::parsing_frame(expr)
        )));
        interp.error_state.set_err_fresh(false);
        // C3（2026-11-16）：expr **解析**错误的 -errorcode =
        // TCL PARSE EXPR <CLASS>（tclsh 8.6.17 实测分类：MISSING/
        // UNBALANCED/BADCHAR/BAREWORD；原先 NONE 且 INNER 陈旧泄漏）。
        let class = expr_parse_error_class(&msg);
        crate::interp::commands::list::set_error_code(interp, class);
        return Err(Error::Msg(msg));
    }
    let (result, fold_err) = {
        let mut parser = ExprParser::new(expr, interp);
        let r = parser.parse_ternary();
        (r, parser.err_fold)
    };
    match result {
        Ok(v) => {
            if canon {
                canonicalize_result(v)
            } else {
                Ok(v)
            }
        }
        Err(e) => {
            // C2（2026-11-16）：ARITH 运行期错误的 tclsh **双日志事件**
            // 模型——表达式机先记一次裸消息（无帧），expr 命令帧随后以
            // `invoked from within` 追加（`expr {1/0}` 首帧关键词）。
            // INNER 的 syntax 特形由 Interp::eval_expr 包装器预装，
            // err_force_inner 使 (Some, false) 臂消费它。
            //
            // C16（9.1 oracle）：只有**折叠常量子树**里的错误才走这个
            // 双日志模型（`invoked from within`）；含运行期值（变量、
            // 命令替换、函数调用）的节点错误是普通命令错误，帧关键词
            // 是 `while executing`（`expr {1/$z}`、`expr {sqrt(-1)}`）。
            if interp.error_state.info_is_none() && fold_err == Some(true) {
                interp.error_state.set_err_info(Some(e.message_text()));
                interp.error_state.set_err_fresh(false);
                interp.error_state.set_err_force_inner(true);
            }
            Err(e)
        }
    }
}

/// C3：expr 解析错误消息首行 → TCL PARSE EXPR 的类别元素。
fn expr_parse_error_class(msg: &str) -> &'static str {
    let first = msg.lines().next().unwrap_or("");
    if first.starts_with("unbalanced open paren") || first.starts_with("unbalanced close paren") {
        "TCL PARSE EXPR UNBALANCED"
    } else if first.starts_with("invalid character") {
        "TCL PARSE EXPR BADCHAR"
    } else if first.starts_with("invalid bareword") {
        "TCL PARSE EXPR BAREWORD"
    } else {
        // missing operand / missing operator / missing function argument /
        // empty subexpression / empty expression …
        "TCL PARSE EXPR MISSING"
    }
}

/// Tcl: when the result of an expression is a string that looks like a
/// number, it is converted to the number's canonical form — `expr {$x}`
/// with x="1e15" yields `1000000000000000.0`, `" 1"` yields `1`, `0x10`
/// yields `16`. Non-numeric strings pass through unchanged. (Numeric
/// *operators* convert their operands individually; `eq`/`ne` keep
/// comparing the original strings.)
fn canonicalize_result(v: Value) -> Result<Value> {
    let tn = v.type_name();
    if tn != "string" {
        // 数值 rep 仍带原串（SetIntFromAny/SetDoubleFromAny 缓存 shimmer
        // 保留非规范字面量 "0x10"/"0o00123"/"1e3"）：expr 顶层结果仍须
        // 规范形输出（oracle `expr {+0x10}` → 16）。无串 rep 的数值结果
        // （运算产物）快径原样返回。
        if !v.has_str_rep() {
            return Ok(v);
        }
        match tn {
            "int" => {
                if let Some(i) = v.as_int() {
                    return Ok(Value::from_int(i));
                }
                if let Some(super::bignum::IntRep::Big(big)) =
                    super::bignum::parse_int(v.as_str().trim())
                {
                    return Ok(Value::from_bigint(big));
                }
                return Ok(v);
            }
            "float" => {
                if let Some(f) = v.as_float() {
                    if f.is_nan() {
                        return Err(super::expr_funcs::domain_error());
                    }
                    return Ok(super::expr_funcs::float_value(f));
                }
                return Ok(v);
            }
            _ => return Ok(v),
        }
    }
    if let Some(i) = v.as_int() {
        return Ok(Value::from_int(i));
    }
    // Bignum-range integers canonicalize to the exact value with an int
    // rep (tclsh Tcl_SetBignumObj replaces the string rep at parse:
    // `expr {$x}` with x="0x10000000000000000" renders
    // 18446744073709551616; pbr3).  D5: the rep is Big(Rc<BigInt>) —
    // 运算链免逐次十进制重解析；字符串渲染不变。
    // E4: never degrade to a rounded double — keep the exact value. The
    // grammar is types::bignum::parse_int (legacy octal included).
    if let Some(super::bignum::IntRep::Big(big)) = super::bignum::parse_int(v.as_str().trim()) {
        return Ok(Value::from_bigint(big));
    }
    if let Some(f) = v.as_float() {
        // A string that parses to NaN cannot canonicalize — tclsh raises
        // a domain error (`expr {"nan"}` / bareword nan, probed bn7).
        if f.is_nan() {
            return Err(super::expr_funcs::domain_error());
        }
        return Ok(super::expr_funcs::float_value(f));
    }
    Ok(v)
}

/// Expression parser
struct ExprParser<'a> {
    chars: Vec<char>,
    pos: usize,
    interp: &'a mut Interp,
    /// Depth of math-function argument lists: a bare `nan` is accepted as
    /// a string literal inside them (`expr int(NaN)` errors inside int(),
    /// while a top-level `expr nan` is a domain error).
    func_arg_depth: u32,
    /// Levels of recursive descent open (see [`EXPR_NEST_LIMIT`]).
    nest_depth: u32,
    /// Runtime events seen so far (variable reads, command substitutions,
    /// function calls).  tclsh compiles literal-only operand subtrees to
    /// compile-time folds; an operator error over subtrees with no
    /// runtime event between them is one of those deferred fold errors,
    /// which tclsh surfaces with the `invoked from within` frame keyword
    /// instead of `while executing` (C16, 9.1 oracle).
    rt_events: u64,
    /// Opt-in raw-string mode (captured from the interpreter at parse
    /// start; the whole expression uses one parser mode).
    raw_strings: bool,
    /// Classification of the error in flight (`Some(pure)` where `pure`
    /// is whether the failing node's operand subtrees were fold-constant).
    /// Set at the innermost failing node; read by `eval_expr`.
    err_fold: Option<bool>,
}

use rtcl_parser::expr_compile::EXPR_NEST_LIMIT;

impl<'a> ExprParser<'a> {
    fn new(expr: &str, interp: &'a mut Interp) -> Self {
        let raw_strings = interp.raw_strings();
        ExprParser {
            chars: expr.chars().collect(),
            pos: 0,
            interp,
            func_arg_depth: 0,
            nest_depth: 0,
            rt_events: 0,
            raw_strings,
            err_fold: None,
        }
    }

    /// Record one runtime event (variable read / command substitution /
    /// function call): everything after it in the expression is
    /// runtime-evaluated in tcl, never a compile fold.
    fn note_event(&mut self) {
        self.rt_events += 1;
    }

    /// Classify an operator error: `pure` is whether the failing node's
    /// operand subtrees contained no runtime event.  The innermost
    /// failing node wins (`err_fold` keeps its first setting).
    fn fold_classify(&mut self, pure: bool, r: Result<Value>) -> Result<Value> {
        if r.is_err() && self.err_fold.is_none() {
            self.err_fold = Some(pure);
        }
        r
    }

    /// Whether the unparsed remainder can still contribute a runtime
    /// event: a `$var`, a `[command]`, or a `func(` call (an identifier
    /// character immediately before `(`, spaces skipped).  tclsh folds
    /// an `&&`/`||`/`?:` operand conversion only when the WHOLE chain is
    /// compile-time constant, so a boolean-conversion error there is a
    /// deferred fold error (`invoked from within`) only in that case —
    /// `{"a" && 1}` is inner while `{"a" && $z}` and `{"a" && int(1)}`
    /// are runtime `while executing` (C16, 9.1 oracle).
    fn remainder_constant(&self) -> bool {
        let mut prev_sig = false; // last significant (non-space) char is identifier-ish
        for &c in &self.chars[self.pos.min(self.chars.len())..] {
            match c {
                '$' | '[' => return false,
                '(' if prev_sig => return false,
                _ => {}
            }
            prev_sig = !(c == ' ' || c == '\t' || c == '\n' || c == '\r')
                && (c.is_alphanumeric() || c == '_' || c == ':');
        }
        true
    }

    /// Enter one nesting level that the caller leaves by hand.
    fn enter(&mut self) -> Result<()> {
        self.nest_depth += 1;
        if self.nest_depth > EXPR_NEST_LIMIT {
            self.nest_depth -= 1;
            return Err(Error::Msg(format!(
                "expression nested more than {EXPR_NEST_LIMIT} levels"
            )));
        }
        Ok(())
    }

    /// Run `f` one nesting level deeper, refusing past [`EXPR_NEST_LIMIT`].
    /// The level is left again however `f` returns.
    fn nested(&mut self, f: impl FnOnce(&mut Self) -> Result<Value>) -> Result<Value> {
        self.enter()?;
        let r = f(self);
        self.nest_depth -= 1;
        r
    }

    /// Ternary `?:` — lowest precedence. Lazy: only the taken branch is
    /// evaluated; the other branch is skipped without side effects.
    fn parse_ternary(&mut self) -> Result<Value> {
        let cond = self.parse_or()?;
        self.skip_whitespace();
        if self.match_op("?") {
            // The condition conversion is a deferred fold error only
            // when nothing ran before it and the rest of the chain stays
            // constant (C16 whole-chain rule).
            let cond_b = match super::expr_funcs::strict_bool(&cond) {
                Ok(b) => b,
                Err(e) => {
                    let pure = self.rt_events == 0 && self.remainder_constant();
                    return self.fold_classify(pure, Err(e));
                }
            };
            if cond_b {
                let then_val = self.parse_ternary()?;
                self.expect(":")?;
                // Skip the untaken else-branch without evaluating it
                self.skip_ternary_operand()?;
                Ok(then_val)
            } else {
                // Skip the untaken then-branch up to the ':'
                self.skip_ternary_operand()?;
                self.expect(":")?;
                self.parse_ternary()
            }
        } else {
            Ok(cond)
        }
    }

    /// Logical OR `||`
    fn parse_or(&mut self) -> Result<Value> {
        let mut left = self.parse_and()?;
        while self.match_op("||") {
            // Operand conversions are deferred fold errors only when the
            // whole chain is constant (nothing ran before, and for the
            // already-evaluated left side, nothing constant-breaking
            // remains unparsed) — C16 whole-chain rule.
            let lb = match super::expr_funcs::strict_bool(&left) {
                Ok(b) => b,
                Err(e) => {
                    let pure = self.rt_events == 0 && self.remainder_constant();
                    return self.fold_classify(pure, Err(e));
                }
            };
            if lb {
                // Short-circuit: skip parsing the RHS but consume the tokens
                self.skip_or_operand()?;
                // Tcl: the result is always a boolean, never the operand.
                left = Value::from_bool(true);
            } else {
                let right = self.parse_and()?;
                let rb = match super::expr_funcs::strict_bool(&right) {
                    Ok(b) => b,
                    Err(e) => return self.fold_classify(self.rt_events == 0, Err(e)),
                };
                left = Value::from_bool(rb);
            }
        }
        Ok(left)
    }

    /// Logical AND `&&` (short-circuit)
    fn parse_and(&mut self) -> Result<Value> {
        let mut left = self.parse_bitor()?;
        while self.match_op("&&") {
            let lb = match super::expr_funcs::strict_bool(&left) {
                Ok(b) => b,
                Err(e) => {
                    let pure = self.rt_events == 0 && self.remainder_constant();
                    return self.fold_classify(pure, Err(e));
                }
            };
            if !lb {
                // Short-circuit: skip parsing the RHS but consume the tokens
                self.skip_and_operand()?;
                left = Value::from_bool(false);
            } else {
                let right = self.parse_bitor()?;
                let rb = match super::expr_funcs::strict_bool(&right) {
                    Ok(b) => b,
                    Err(e) => return self.fold_classify(self.rt_events == 0, Err(e)),
                };
                left = Value::from_bool(rb);
            }
        }
        Ok(left)
    }

    /// Bitwise OR `|`
    fn parse_bitor(&mut self) -> Result<Value> {
        let e0 = self.rt_events;
        let mut left = self.parse_bitxor()?;
        let mut lp = self.rt_events == e0;
        loop {
            self.skip_whitespace();
            // Match `|` but not `||`
            if self.peek() == '|' && self.peek_at(1) != '|' {
                self.advance();
                let e1 = self.rt_events;
                let right = self.parse_bitxor()?;
                let rp = self.rt_events == e1;
                lp &= rp;
                left = self.fold_classify(lp, expr_ops::int_bitop(&left, &right, '|'))?;
            } else {
                break;
            }
        }
        Ok(left)
    }

    /// Bitwise XOR `^`
    fn parse_bitxor(&mut self) -> Result<Value> {
        let e0 = self.rt_events;
        let mut left = self.parse_bitand()?;
        let mut lp = self.rt_events == e0;
        loop {
            self.skip_whitespace();
            if self.peek() == '^' {
                self.advance();
                let e1 = self.rt_events;
                let right = self.parse_bitand()?;
                let rp = self.rt_events == e1;
                lp &= rp;
                left = self.fold_classify(lp, expr_ops::int_bitop(&left, &right, '^'))?;
            } else {
                break;
            }
        }
        Ok(left)
    }

    /// Bitwise AND `&`
    fn parse_bitand(&mut self) -> Result<Value> {
        let e0 = self.rt_events;
        let mut left = self.parse_equality()?;
        let mut lp = self.rt_events == e0;
        loop {
            self.skip_whitespace();
            // Match `&` but not `&&`
            if self.peek() == '&' && self.peek_at(1) != '&' {
                self.advance();
                let e1 = self.rt_events;
                let right = self.parse_equality()?;
                let rp = self.rt_events == e1;
                lp &= rp;
                left = self.fold_classify(lp, expr_ops::int_bitop(&left, &right, '&'))?;
            } else {
                break;
            }
        }
        Ok(left)
    }

    /// Equality: `==`, `!=`, `eq`, `ne`, `in`, `ni`, `=*`, `=~`
    /// （9.1 的 PREC_EQUAL 一层；`lt/gt/le/ge` 在上一级 parse_relational，
    /// 见 9.1 tclCompExpr.c Precedence 枚举）
    fn parse_equality(&mut self) -> Result<Value> {
        let mut left = self.parse_relational()?;
        loop {
            if self.match_op("==") {
                let right = self.parse_relational()?;
                left = expr_ops::op_eq(&left, &right);
            } else if self.match_op("!=") {
                let right = self.parse_relational()?;
                left = expr_ops::op_ne(&left, &right);
            } else if self.match_op("=*") {
                // Glob match: left =* pattern
                let right = self.parse_relational()?;
                left = Value::from_bool(crate::interp::glob_match(right.as_str(), left.as_str()));
            } else if self.match_op("=~") {
                // Regexp match: left =~ pattern
                let right = self.parse_relational()?;
                #[cfg(feature = "regexp")]
                {
                    // The engine `regexp` matches by (tclsh has one); a
                    // pattern it rejects matches nothing, as before.
                    let matched = crate::interp::commands::regexp_cmds::compile_engine_cached(
                        self.interp,
                        right.as_str(),
                        false,
                        false,
                        false,
                        false,
                    )
                    .map(|engine| engine.is_match(left.as_str()))
                    .unwrap_or(false);
                    left = Value::from_bool(matched);
                }
                #[cfg(not(feature = "regexp"))]
                {
                    let _ = right;
                    return Err(Error::runtime(
                        "=~ operator requires 'regexp' feature",
                        crate::error::ErrorCode::InvalidOp,
                    ));
                }
            } else if self.match_word_op("eq") {
                let right = self.parse_relational()?;
                // 空操作数快径（expr-52.1 律，与 op_str_eq 同源——oracle
                // 的串比较对 canonical list × 空串操作数不落地串表示）。
                left = crate::types::expr_ops::op_str_eq(&left, &right);
            } else if self.match_word_op("ne") {
                let right = self.parse_relational()?;
                left = crate::types::expr_ops::op_str_ne(&left, &right);
            } else if self.match_word_op("in") {
                let right = self.parse_relational()?;
                // tclsh 对 in/ni 右操作数做 list 解析(坏 list 报
                // `unmatched open brace in list`——t4 钉形 `{"a" in $x}`
                // x="{"),不是静默空表。
                let items = strict_list(self.interp, &right)?;
                let found = items.iter().any(|v| v.as_str() == left.as_str());
                left = Value::from_bool(found);
            } else if self.match_word_op("ni") {
                let right = self.parse_relational()?;
                let items = strict_list(self.interp, &right)?;
                let found = items.iter().any(|v| v.as_str() == left.as_str());
                left = Value::from_bool(!found);
            } else {
                break;
            }
        }
        Ok(left)
    }

    /// Relational: `<`, `<=`, `>`, `>=` and the 9.0 word forms
    /// `lt`/`le`/`gt`/`ge`.  9.1 的优先级表（tclCompExpr.c Precedence 枚举）
    /// 把 STR_LT/STR_GT/STR_LEQ/STR_GEQ 与 `<`/`>`/`<=`/`>=` 同归
    /// PREC_COMPARE——高于 `==`/`eq` 的 PREC_EQUAL：`expr 5 == 10 lt 2`
    /// 是 `5 == ("10" lt "2")` → 0（9.1 实测钉形），不是 `(5 == 10) lt 2`
    /// 的 1。词形是纯字符串比较，符号形两者都数值时比数值、否则按
    /// 9.x 的字符串回退（op_rel）。
    fn parse_relational(&mut self) -> Result<Value> {
        let mut left = self.parse_shift()?;
        loop {
            let str_op: Option<fn(&Value, &Value) -> Value> = if self.match_word_op("lt") {
                Some(|l: &Value, r: &Value| Value::from_bool(l.as_str() < r.as_str()))
            } else if self.match_word_op("le") {
                Some(|l: &Value, r: &Value| Value::from_bool(l.as_str() <= r.as_str()))
            } else if self.match_word_op("gt") {
                Some(|l: &Value, r: &Value| Value::from_bool(l.as_str() > r.as_str()))
            } else if self.match_word_op("ge") {
                Some(|l: &Value, r: &Value| Value::from_bool(l.as_str() >= r.as_str()))
            } else {
                None
            };
            if let Some(f) = str_op {
                let right = self.parse_shift()?;
                left = f(&left, &right);
                continue;
            }
            let op = if self.match_op("<=") {
                "<="
            } else if self.match_op(">=") {
                ">="
            } else if self.match_op("<") {
                "<"
            } else if self.match_op(">") {
                ">"
            } else {
                break;
            };
            let right = self.parse_shift()?;
            left = expr_ops::op_rel(&left, &right, op);
        }
        Ok(left)
    }

    /// Shift: `<<`, `>>` (Tcl).
    ///
    /// Tcl semantics (tclsh 8.6.17): a negative shift count errors with
    /// "negative shift argument"; `<<` widens to bignum when the result
    /// overflows i64 (`1 << 63` is the positive bignum 2^63); `>>` is an
    /// arithmetic shift that saturates past the width (`-1 >> 64` is -1);
    /// shift counts so large the result exceeds the bignum range error
    /// with "integer value too large to represent".
    /// rtcl 曾有 `<<<`/`>>>` rotate 扩展（jimtcl 血统）——tclsh 词法把
    /// `1 <<< 2` 解析为 `<<` 后随非法操作数（missing operand at _@_，
    /// bn13），扩展已移除对齐。
    fn parse_shift(&mut self) -> Result<Value> {
        let e0 = self.rt_events;
        let mut left = self.parse_additive()?;
        let mut lp = self.rt_events == e0;
        loop {
            if self.match_op("<<") || self.match_op(">>") {
                let shl = self.chars[self.pos - 1] == '<';
                let e1 = self.rt_events;
                let right = self.parse_additive()?;
                let rp = self.rt_events == e1;
                lp &= rp;
                left = self.fold_classify(lp, expr_ops::int_shift(&left, &right, shl))?;
            } else {
                break;
            }
        }
        Ok(left)
    }

    /// Additive: `+`, `-`
    fn parse_additive(&mut self) -> Result<Value> {
        let e0 = self.rt_events;
        let mut left = self.parse_multiplicative()?;
        let mut lp = self.rt_events == e0;
        loop {
            self.skip_whitespace();
            if self.peek() == '+' {
                self.advance();
                let e1 = self.rt_events;
                let right = self.parse_multiplicative()?;
                let rp = self.rt_events == e1;
                lp &= rp;
                left = self.fold_classify(lp, expr_ops::numeric_binop(&left, &right, '+'))?;
            } else if self.peek() == '-' {
                // Distinguish unary minus from binary minus.
                // Binary minus: there must have been a value on the left.
                self.advance();
                let e1 = self.rt_events;
                let right = self.parse_multiplicative()?;
                let rp = self.rt_events == e1;
                lp &= rp;
                left = self.fold_classify(lp, expr_ops::numeric_binop(&left, &right, '-'))?;
            } else {
                break;
            }
        }
        Ok(left)
    }

    /// Multiplicative: `*`, `/`, `%`
    fn parse_multiplicative(&mut self) -> Result<Value> {
        let e0 = self.rt_events;
        let mut left = self.parse_power()?;
        let mut lp = self.rt_events == e0;
        loop {
            self.skip_whitespace();
            if self.peek() == '*' && self.peek_at(1) != '*' {
                self.advance();
                let e1 = self.rt_events;
                let right = self.parse_power()?;
                let rp = self.rt_events == e1;
                lp &= rp;
                left = self.fold_classify(lp, expr_ops::numeric_binop(&left, &right, '*'))?;
            } else if self.peek() == '/' {
                self.advance();
                let e1 = self.rt_events;
                let right = self.parse_power()?;
                let rp = self.rt_events == e1;
                lp &= rp;
                left = self.fold_classify(lp, expr_ops::numeric_binop(&left, &right, '/'))?;
            } else if self.peek() == '%' {
                self.advance();
                let e1 = self.rt_events;
                let right = self.parse_power()?;
                let rp = self.rt_events == e1;
                lp &= rp;
                left = self.fold_classify(lp, expr_ops::int_mod(&left, &right))?;
            } else {
                break;
            }
        }
        Ok(left)
    }

    /// Power: `**` (right-associative)
    fn parse_power(&mut self) -> Result<Value> {
        let e0 = self.rt_events;
        let base = self.parse_unary()?;
        let bp = self.rt_events == e0;
        if self.match_op("**") {
            // right-associative: recurse
            let e1 = self.rt_events;
            let exp = self.nested(|p| p.parse_power())?;
            let ep = self.rt_events == e1;
            self.fold_classify(bp && ep, expr_ops::op_pow(base, exp))
        } else {
            Ok(base)
        }
    }

    /// Unary: `!`, `-`, `+`, `~`
    fn parse_unary(&mut self) -> Result<Value> {
        self.skip_whitespace();
        if self.match_op("!") {
            let e0 = self.rt_events;
            let val = self.nested(|p| p.parse_unary())?;
            let p = self.rt_events == e0;
            return self.fold_classify(p, expr_ops::op_not(&val));
        }
        if self.peek() == '~' {
            self.advance();
            let e0 = self.rt_events;
            let val = self.nested(|p| p.parse_unary())?;
            let p = self.rt_events == e0;
            return self.fold_classify(p, expr_ops::op_bitnot(&val));
        }
        if self.peek() == '-' && !self.is_at_end() {
            // Only unary minus if we're at the start of unary context
            // (The additive parser handles binary minus)
            let saved = self.pos;
            self.advance();
            // Check if next char can start an expression
            self.skip_whitespace();
            // Alphabetic covers numeric identifiers like `inf` (`expr -inf`);
            // +/- chain into further unary signs (`expr --5` -> 5).
            if self.is_digit()
                || self.peek() == '('
                || self.peek() == '$'
                || self.peek() == '['
                || self.peek() == '.'
                || self.peek() == '-'
                || self.peek() == '+'
                || self.peek() == '~'
                || self.peek() == '!'
                || self.peek() == '"'
                || self.peek().is_ascii_alphabetic()
            {
                // tclsh: -9223372036854775808 is a valid integer literal
                // (the digits alone overflow, the sign rescues them).
                if self.chars[self.pos..].iter().take(19).collect::<String>()
                    == "9223372036854775808"
                    && !self
                        .chars
                        .get(self.pos + 19)
                        .map(|c| c.is_ascii_digit() || *c == '.')
                        .unwrap_or(false)
                {
                    self.pos += 19;
                    return Ok(Value::from_int(i64::MIN));
                }
                let e0 = self.rt_events;
                let val = self.nested(|p| p.parse_unary())?;
                let p = self.rt_events == e0;
                // Integer operands stay integers (-2 -> -2); float operands
                // stay floats (-2.0 -> -2.0).
                return self.fold_classify(p, expr_ops::op_neg(&val));
            }
            // Not unary minus, restore
            self.pos = saved;
        }
        if self.match_op("+") {
            // 9.1：一元 + 是数值断言（`+"a"` → cannot use non-numeric
            // string "a" as operand of "+"；NaN 报浮点类），不是恒等。
            let val = self.nested(|p| p.parse_unary())?;
            return expr_ops::op_pos(&val);
        }
        self.parse_primary()
    }

    /// Parse primary expression (literals, variables, function calls)
    fn parse_primary(&mut self) -> Result<Value> {
        self.skip_whitespace();

        // Parenthesized expression
        if self.match_op("(") {
            let val = self.nested(|p| p.parse_ternary())?;
            self.expect(")")?;
            return Ok(val);
        }

        // Command substitution
        if self.peek() == '[' {
            self.advance();
            let cmd = self.collect_bracket_command();
            // An operand bracket of a COMPILED expression inlines into
            // the surrounding unit (ExprMark) — the tree-walk twin keeps
            // the proc-unit context for it (a foreach dispatched from
            // inside the bracket then takes compiled semantics, matching
            // the unit the compiler would have built).  Brackets inside
            // quoted-string substitution below stay plain nested evals
            // — the compiler emits EvalScript for those.
            if self.interp.lexical_body {
                self.interp.next_eval_lexical = true;
            }
            // A command substitution makes everything downstream
            // runtime-evaluated (C16 fold classification).
            self.note_event();
            // TIP 280: the bracket script's line 1 is the source line of
            // its `[`, so a failing command inside it reports the absolute
            // line (multi-line expression operand).
            let bracket_line = 1 + self.chars[..self.pos.saturating_sub(1)]
                .iter()
                .filter(|c| **c == '\n')
                .count();
            // 括号内容的行 1 = 其 `[` 所在行：基 = 命令在**当前单元**的
            // 绝对行。文件执行语境（TclEvalEx 逐命令，括号内容是独立
            // 编译单元）保持树走旧口径（cur_cmd_line + line_offset）；
            // 编译语境用 cur_cmd_line_abs（site.line——tclsh 编译单元的
            // 行表 = 单元绝对行，单 Cmd token 表达式留在运行时求值器
            // 时 site.line_rel 是括号内容相对行，不可用）。
            let base = if self.interp.in_file_script {
                (self.interp.cur_cmd_line + self.interp.line_offset).max(1)
            } else {
                self.interp.cur_cmd_line_abs.max(1)
            };
            let saved_offset = self.interp.line_offset;
            self.interp.line_offset = base - 1 + bracket_line - 1;
            let r = self.interp.eval(&cmd);
            self.interp.line_offset = saved_offset;
            if r.is_err() {
                // tclsh suppresses the enclosing `expr {...}` frame for an
                // error raised by a command substitution (the same
                // word-substitution deferral as `set q [nosuch]`).
                self.interp.error_state.set_err_from_subst(true);
                self.interp.error_state.set_err_expr_origin(true);
            }
            return r;
        }

        // Variable reference
        if self.peek() == '$' {
            self.advance();
            self.note_event();
            if self.peek() == '{' {
                // ${varname}
                let name = self.scan_braced_var_name();
                return self.interp.get_var(&name).cloned();
            }
            let name = self.parse_var_name();
            // eval_var_ref，非裸 get_var：`$a($k)` 的下标要做完整词级
            // 替换（tclsh：expr {$a($k)} 读 a(7)，不是元素 "$k"）。
            return self.interp.jit_read_var_ref(&name);
        }

        // String literal (raw strings are opt-in and only at a lexeme start)
        if self.peek() == '"' && self.raw_strings {
            if let Some((hashes, open_len)) =
                rtcl_parser::rd::scan::raw_opener_at(self.chars.as_slice(), self.pos)
            {
                return self.parse_raw_string(hashes, open_len);
            }
        }
        if self.peek() == '"' || self.peek() == '{' {
            return self.parse_string();
        }

        // Number or function call
        if self.is_digit() || self.peek() == '.' {
            return self.parse_number();
        }

        // Identifier (could be boolean, function, or variable)
        let ident = self.parse_identifier();
        if ident.is_empty() {
            return Ok(Value::empty());
        }

        // Check for function call
        self.skip_whitespace();
        if self.peek() == '(' {
            // Function calls are runtime-evaluated in tcl too — never a
            // compile fold (C16 classification).
            self.note_event();
            return self.parse_function_call(&ident);
        }

        // Boolean literals keep their string form (`expr false` renders
        // "false", expr-21.1); operators coerce via strict_bool.
        // Boolean literals keep their string form, including tclsh's
        // unique-prefix abbreviations (`expr bool(y)` lexes y as a bool
        // constant, expr-31.0.4.0; `expr {t}` renders "t").
        if super::expr_funcs::bool_from_string(&ident).is_some() {
            return Ok(Value::from_str(&ident));
        }

        // Try as variable
        if self.interp.var_exists(&ident) {
            self.note_event();
            return self.interp.get_var(&ident).cloned();
        }

        // Try as number
        if let Ok(n) = ident.parse::<i64>() {
            return Ok(Value::from_int(n));
        }
        if let Ok(n) = ident.parse::<f64>() {
            if n.is_nan() {
                // A bareword nan is a string value in tclsh: `expr nan`
                // domain-errors at canonicalization, `nan + 0` reports the
                // operand error, `int(nan)` reports the NaN error.
                return Ok(Value::from_str(&ident));
            }
            return Ok(Value::from_float(n));
        }

        // Return as string
        Ok(Value::from_str(&ident))
    }

    // -- Number / string / identifier parsing --------------------------------

    fn parse_number(&mut self) -> Result<Value> {
        // The 9.1 literal grammar — one scanner with `string is`, lsort,
        // incr and index parsing (bignum::scan_number): 0x/0b/0o/0d
        // prefixes, bare leading zero = DECIMAL (legacy octal abolished,
        // `017` is 17), `_` separators between digits of any radix.
        // Syntax errors here are defensive: the expr pre-parser
        // (expr_check) reports them first, with tclsh's byte-exact
        // bareword texts.
        let start = self.pos;
        let rest: String = self.chars[start..].iter().collect();
        let Some(scan) = super::bignum::scan_number(&rest, false) else {
            // No numeric prefix at all. Digit-led runs (`1_`, `1_x`) are
            // invalid barewords; dot-led junk (".", "._5") is tclsh's
            // invalid character error at the dot.
            if self.peek() == '.' {
                let whole: String = self.chars.iter().collect();
                return Err(Error::Msg(format!(
                    "invalid character \".\"\nin expression \"{whole}\""
                )));
            }
            let run = self.bareword_run();
            return Err(self.bareword_error(&run));
        };
        // The scanned region is pure ASCII, so the byte stop is a char
        // position too.
        let stop = scan.stop;
        let tail_is_bareword = self
            .chars
            .get(start + stop)
            .map(|c| c.is_ascii_alphanumeric() || *c == '_')
            .unwrap_or(false);
        let number_text: String = self.chars[start..start + stop].iter().collect();
        let value = self.number_value(&number_text, stop, &scan);
        self.pos = start + stop;
        if tail_is_bareword {
            // A bareword tail on a number (`3eq2` glues into the word
            // operator; anything else is one bareword token). Only
            // reachable when the pre-parser passed a float tail (`1.5x`
            // lexes `1.5` + bareword `x`) — the int form errors there.
            self.check_number_trail(&number_text)?;
        }
        value
    }

    /// The digit region of a scanned literal with `_` separators stripped.
    fn strip_digit_separators(raw: &str, run: usize, stop: usize) -> String {
        raw.as_bytes()[run..stop]
            .iter()
            .filter(|&&b| b != b'_')
            .map(|&b| b as char)
            .collect()
    }

    /// The alnum/underscore run at the cursor (a bareword token body).
    fn bareword_run(&mut self) -> String {
        let run_start = self.pos;
        while self.peek().is_ascii_alphanumeric() || self.peek() == '_' {
            self.advance();
        }
        self.chars[run_start..self.pos].iter().collect()
    }

    /// The value of a scanned literal. In-range integers keep their raw
    /// text (`expr {017 eq 17}` is false — tclsh compares the literal as
    /// written; the top-level result still canonicalizes); oversized
    /// digits widen to an exact bignum in decimal form.
    fn number_value(&self, raw: &str, stop: usize, scan: &super::bignum::NumScan) -> Result<Value> {
        // tclsh keeps the literal's own text as the int's string rep until
        // the top-level result canonicalizes: `expr {017 eq 17}`,
        // `{1_000 eq 1000}`, `{0x10 eq 16}` are all false (the raw form
        // never equals the decimal rendering), while an oversized literal
        // widens to a bignum whose canonical decimal replaces the text.
        // A literal already spelled in canonical decimal takes the
        // allocation-free int rep (every hot loop constant).
        let in_range_rep = |n: i64, raw: &str| {
            if raw.as_bytes() == n.to_string().as_bytes() {
                Value::from_int(n)
            } else {
                // mem_epoch 归区面（C1 非规范十进制字面量——暂态操作数）。
                Value::from_str_fresh(raw)
            }
        };
        Ok(match &scan.payload {
            super::bignum::NumPayload::Int { radix, run } => {
                // Accumulate the magnitude in u64, zero allocation; only
                // past-u64 widths join the digits for a bignum.
                let mut mag: u64 = 0;
                let mut overflow = false;
                for &b in raw.as_bytes()[*run..stop].iter() {
                    if b == b'_' {
                        continue;
                    }
                    mag = match mag
                        .checked_mul(*radix as u64)
                        .and_then(|m| m.checked_add(super::bignum::digit_value(b) as u64))
                    {
                        Some(v) => v,
                        None => {
                            overflow = true;
                            break;
                        }
                    };
                }
                if !overflow && mag <= i64::MAX as u64 {
                    let n = if scan.neg { -(mag as i64) } else { mag as i64 };
                    return Ok(in_range_rep(n, raw));
                }
                if !overflow && scan.neg && mag == (i64::MAX as u64) + 1 {
                    return Ok(in_range_rep(i64::MIN, raw));
                }
                // Oversized: the canonical decimal bignum replaces the
                // text (int() widens silently).
                let digits = Self::strip_digit_separators(raw, *run, stop);
                match num_bigint::BigInt::parse_bytes(digits.as_bytes(), *radix) {
                    Some(big) => {
                        let big = if scan.neg { -big } else { big };
                        Value::from_str(&big.to_string())
                    }
                    None => super::expr_funcs::float_value(f64::INFINITY),
                }
            }
            super::bignum::NumPayload::Float { .. } => {
                match super::bignum::float_text_from(raw, stop, &scan.payload, scan.neg)
                    .and_then(|text| text.parse::<f64>().ok())
                {
                    Some(v) => super::expr_funcs::float_value(v),
                    None => super::expr_funcs::float_value(f64::INFINITY),
                }
            }
        })
    }

    /// tclsh: letters glued to a number are only legal as the word
    /// operators `eq`/`ne`/`in`/`ni`/`lt`/`le`/`gt`/`ge` followed by a
    /// digit-led operand (`3eq2`, 9.1: `3lt2` → 0); any other digit-led
    /// alnum run is an invalid bareword (`3x2`, `3e`, `5mod3`, `3EQ2`,
    /// `5ltinf`).  Mirrors tclCompExpr.c ParseLexeme: the 2-letter word
    /// operator is recognized when its third byte is not an ASCII letter
    /// (`start[2] & 0x80 || !isalpha(start[2])`)——`and`/`or` are not
    /// expr operators at all, so `3and2` joins into one bareword.  A
    /// double literal whose digits the dot splits (`1.5lt2`) never
    /// joins; it lexes `1.5` + operator tail (ParseLexeme's
    /// tclDoubleType branch).  Rewinds to just after the digits so
    /// operator matching sees the word form.
    fn check_number_trail(&mut self, prefix: &str) -> Result<()> {
        if !self.peek().is_ascii_alphabetic() {
            return Ok(());
        }
        let run_start = self.pos;
        while self.peek().is_ascii_alphanumeric() || self.peek() == '_' {
            self.advance();
        }
        let run: String = self.chars[run_start..self.pos].iter().collect();
        const WORD_OPS: [&str; 8] = ["eq", "ne", "in", "ni", "lt", "le", "gt", "ge"];
        let word_op = WORD_OPS.contains(&run.as_str());
        let glued = run.len() >= 2
            && WORD_OPS.contains(&&run[..2])
            && run
                .as_bytes()
                .get(2)
                .map(|b| !b.is_ascii_alphabetic())
                .unwrap_or(true);
        if word_op || glued {
            self.pos = run_start;
            return Ok(());
        }
        let bare = format!("{}{}", prefix, run);
        Err(self.bareword_error(&bare))
    }

    /// The invalid-bareword error with tclsh 9.1's radix hint (0b →
    /// binary, 0o/0NN → octal; computed on the whole token).
    fn bareword_error(&self, bw: &str) -> Error {
        let whole: String = self.chars.iter().collect();
        let hint = super::bignum::bareword_hint(bw);
        Error::runtime(
            format!(
                "invalid bareword \"{bw}\"\nin expression \"{whole}\";\nshould be \"${bw}\" or \"{{{bw}}}\" or \"{bw}(...)\" or ...{hint}"
            ),
            crate::error::ErrorCode::Generic,
        )
    }

    /// Collect the body of a `[...]` command substitution (the leading `[`
    /// is already consumed). Returns the script between balanced brackets.
    ///
    /// 引号/花括号/转义感知（tclParse 的括号配对语义，tclParse.c
    /// ParseTokens）：花括号字面区内 `[`/`]` 不计数（转义的花括号亦
    /// 不参与嵌套）、双引号内同、字面区 `\X` 跳过后续字符——字符盲
    /// 计会把模式中的字面方括号当配对算符（tcltest Skipped 面
    /// `{*[$\[]*}` 钉形：`[` 计 +1 而 `]` 只消 -1 → 扫描越界吞掉真
    /// 闭符，string match 收到 1 参）。
    fn collect_bracket_command(&mut self) -> String {
        // 边界律 = rd::scan::skip_bracket_script（G1 1.4 单一规则源，
        // oracle tclParse ParseCommand 律：命令起始位注释、词首引号/
        // 花括号、`$` 引用的下标吞 `]`——原 in_quote/braces 盲态与主
        // 扫描器分叉，expr 与 eval 同一边界）。
        let open = self.pos - 1; // '[' 已消费
        let chars = self.chars.as_slice();
        let (cmd, after) = match rtcl_parser::rd::scan::skip_bracket_script_with_options(
            chars,
            open,
            0,
            self.raw_strings,
        ) {
            Ok(after) => (chars[open + 1..after - 1].iter().collect(), after),
            // 未闭：EOF 前的部分文本仍交求值（原行为——oracle 的
            // TclSubstParse 也按可解析前缀求值）.
            Err(_) => (chars[open + 1..].iter().collect(), self.chars.len()),
        };
        self.pos = after;
        cmd
    }

    /// Parse an opt-in raw-string literal (`"""..."""` / `"#""...""#"`)
    /// at the current lexeme start; its content is kept byte-for-byte.
    fn parse_raw_string(&mut self, hashes: usize, open_len: usize) -> Result<Value> {
        let open = self.pos;
        let chars = self.chars.as_slice();
        let after = rtcl_parser::rd::scan::skip_raw_string(chars, open, hashes, open_len)
            .map_err(|f| Error::Msg(f.message.to_string()))?;
        let closer_len = if hashes == 0 { 3 } else { hashes + 3 };
        let content: String = chars[open + open_len..after - closer_len].iter().collect();
        self.pos = after;
        Ok(Value::from_str_fresh(&content))
    }

    fn parse_string(&mut self) -> Result<Value> {
        let quote = self.advance();
        let mut s = String::new();
        let close = if quote == '{' { '}' } else { quote };
        let mut depth = if quote == '{' { 1i32 } else { 0 };

        while !self.is_at_end() {
            if quote == '{' {
                let c = self.peek();
                if c == '\\' {
                    // Backslash sequences stay literal inside braces, but an
                    // escaped brace does not participate in balancing.
                    s.push(self.advance());
                    if !self.is_at_end() {
                        s.push(self.advance());
                    }
                    continue;
                }
                if c == '{' {
                    depth += 1;
                }
                if c == '}' {
                    depth -= 1;
                    if depth == 0 {
                        self.advance();
                        break;
                    }
                }
                s.push(self.advance());
            } else {
                // Double-quoted word: perform $ / [] / backslash substitution
                match self.peek() {
                    c if c == close => {
                        self.advance();
                        break;
                    }
                    '\\' => {
                        self.advance();
                        if !self.is_at_end() {
                            s.push(self.parse_escape_char());
                        }
                    }
                    '$' => {
                        self.advance();
                        let name = if self.peek() == '{' {
                            // ${varname}
                            self.scan_braced_var_name()
                        } else {
                            self.parse_var_name()
                        };
                        if name.is_empty() {
                            // "$" with no variable name is a literal dollar sign
                            s.push('$');
                        } else {
                            // 引号串内同理：下标替换后读（$a($k)）。
                            let val = self.interp.jit_read_var_ref(&name)?;
                            s.push_str(val.as_str());
                        }
                    }
                    '[' => {
                        self.advance();
                        let bracket_line = 1 + self.chars[..self.pos.saturating_sub(1)]
                            .iter()
                            .filter(|c| **c == '\n')
                            .count();
                        // 括号内容的行 1 = 其 `[` 所在行：基 = 命令在**当前单元**的
                        // 绝对行。文件执行语境（TclEvalEx 逐命令，括号内容是独立
                        // 编译单元）保持树走旧口径（cur_cmd_line + line_offset）；
                        // 编译语境用 cur_cmd_line_abs（site.line——tclsh 编译单元的
                        // 行表 = 单元绝对行，单 Cmd token 表达式留在运行时求值器
                        // 时 site.line_rel 是括号内容相对行，不可用）。
                        let base = if self.interp.in_file_script {
                            (self.interp.cur_cmd_line + self.interp.line_offset).max(1)
                        } else {
                            self.interp.cur_cmd_line_abs.max(1)
                        };
                        let saved_offset = self.interp.line_offset;
                        self.interp.line_offset = base - 1 + bracket_line - 1;
                        let cmd = self.collect_bracket_command();
                        let val = match self.interp.eval(&cmd) {
                            Ok(v) => v,
                            Err(e) => {
                                self.interp.line_offset = saved_offset;
                                self.interp.error_state.set_err_from_subst(true);
                                self.interp.error_state.set_err_expr_origin(true);
                                return Err(e);
                            }
                        };
                        self.interp.line_offset = saved_offset;
                        s.push_str(val.as_str());
                    }
                    _ => {
                        s.push(self.advance());
                    }
                }
            }
        }

        if quote == '{' && s.contains('\\') {
            s = rtcl_parser::cook_braced_bsnl(&s);
        }
        // mem_epoch 归区面（census §1.2 C1）：expr 字面串操作数 = 求值
        // 体内新鲜暂态（结果面经漏斗提升）。
        Ok(Value::from_str_fresh(&s))
    }

    /// Tcl backslash substitution inside double-quoted expr strings.
    /// 解码单源 = `rtcl_parser::decode_backslash_chars`（与 word parser/
    /// subst 同一 tclParse.c 规则；本函数只剩位置推进）。
    fn parse_escape_char(&mut self) -> char {
        let (ch, used) = rtcl_parser::decode_backslash_chars(&self.chars[self.pos..]);
        self.pos += used;
        ch
    }

    fn parse_identifier(&mut self) -> String {
        let mut s = String::new();
        while !self.is_at_end() {
            let c = self.peek();
            if c.is_alphanumeric() || c == '_' {
                s.push(self.advance());
            } else {
                break;
            }
        }
        s
    }

    /// Parse a variable name after `$`.
    /// `${name}` 的 braced 变量名扫描：花括号深度配对 + 反斜杠跳字
    /// （ARCH-TODO G1 止血，2026-12-06——原盲扫首 `}` 即停，
    /// `${a{b}c}` 读成 "a{b"；oracle 读 "a{b}c"。tclVar.c
    /// Tcl_ParseVarName 同律）。进入时 self 指在 `{`。
    fn scan_braced_var_name(&mut self) -> String {
        // 配对律 = rd::scan::skip_braced（G1 1.4：tclVar.c
        // Tcl_ParseVarName 的深度配对 + 反斜杠跳字）；EOF 保留部分名
        // （原行为——后续读变量按部分名报 no such variable）。
        let open = self.pos; // 指在 '{'
        let chars = self.chars.as_slice();
        match rtcl_parser::rd::scan::skip_braced(
            chars,
            open,
            "missing close-brace for variable name",
        ) {
            Ok(after) => {
                let name: String = self.chars[open + 1..after - 1].iter().collect();
                self.pos = after;
                name
            }
            Err(_) => {
                let name: String = self.chars[open + 1..].iter().collect();
                self.pos = self.chars.len();
                name
            }
        }
    }

    fn parse_var_name(&mut self) -> String {
        let mut s = String::new();
        while !self.is_at_end() {
            let c = self.peek();
            if c.is_alphanumeric() || c == '_' || c == ':' {
                s.push(self.advance());
            } else if c == '(' {
                // Array reference: name(index)——配对括号（下标可嵌套
                // `$b(1)`），原文交给 jit_read_var_ref 做下标替换。
                let mut depth = 0;
                while !self.is_at_end() {
                    let c = self.advance();
                    s.push(c);
                    match c {
                        '(' => depth += 1,
                        ')' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                break;
            } else {
                break;
            }
        }
        s
    }

    // -- Function calls ------------------------------------------------------

    fn parse_function_call(&mut self, name: &str) -> Result<Value> {
        // tclsh lexes `nan`/`inf` as strobed CONSTANTS: a call syntax
        // after them is operand + operator-less `(`, reported as
        // "missing operator at _@_" with the mark right after the name —
        // EXCEPT `nan(<integer>)`, which reaches the mathfunc and fails
        // at conversion with the ARITH DOMAIN error (bn7/bn8 probes).
        if name == "nan" || name == "inf" {
            let src_text: String = self.chars.iter().collect();
            let after: String = self.chars[self.pos.min(self.chars.len())..]
                .iter()
                .collect();
            let int_arg = {
                let t = after.trim_start();
                let t = t.strip_prefix('(').unwrap_or("").trim();
                let mut ok = !t.is_empty();
                for (i, c) in t.chars().enumerate() {
                    if c == ')' {
                        ok = ok && i > 0;
                        break;
                    }
                    if !(c.is_ascii_digit() || c == '-' || c == '+' || c == ' ' || c == '\t') {
                        ok = false;
                        break;
                    }
                }
                ok
            };
            if !(name == "nan" && int_arg) {
                // The mark sits right after the name's first occurrence.
                let marked = src_text.replacen(name, &format!("{}_@_", name), 1);
                return Err(Error::Msg(format!(
                    "missing operator at _@_\nin expression \"{}\"",
                    marked
                )));
            }
        }
        self.expect("(")?;
        self.enter()?;
        let mut args = Vec::new();
        self.func_arg_depth += 1;
        let parsed = (|| -> Result<()> {
            loop {
                self.skip_whitespace();
                if self.peek() == ')' {
                    break;
                }
                let arg = self.parse_ternary()?;
                args.push(arg);
                self.skip_whitespace();
                if self.peek() == ',' {
                    self.advance();
                } else {
                    break;
                }
            }
            Ok(())
        })();
        self.func_arg_depth -= 1;
        self.nest_depth -= 1;
        parsed?;
        self.expect(")")?;

        // X13/zlib-7.8：rand/srand 的种子存 interp（LCG 单源）——传
        // interp 指针面（expr_funcs 内经 Cell 字段读写）。
        let rand_seed = self.interp as *const Interp as usize;
        super::expr_funcs::call_math_func(name, args, rand_seed)
    }

    // -- Helpers -------------------------------------------------------------

    fn peek(&self) -> char {
        self.chars.get(self.pos).copied().unwrap_or('\0')
    }

    fn peek_at(&self, offset: usize) -> char {
        self.chars.get(self.pos + offset).copied().unwrap_or('\0')
    }

    fn advance(&mut self) -> char {
        let c = self.peek();
        self.pos += 1;
        c
    }

    fn is_at_end(&self) -> bool {
        self.pos >= self.chars.len()
    }

    fn skip_whitespace(&mut self) {
        loop {
            while !self.is_at_end() && self.peek().is_whitespace() {
                self.advance();
            }
            // TIP582（9.0 新特性）：`#` 到行尾是注释，词法上等价于空白
            // ——token 边界处均可出现（`expr {1 # + 2}` → 1；
            // `expr {max# c\n(1,2)}` 函数名与 `(` 之间的注释也吃）。
            // 字符串/变量名/函数名内部的 `#` 在各自的 token 扫描里消费，
            // 到不了这里。
            if !self.is_at_end() && self.peek() == '#' {
                while !self.is_at_end() && self.peek() != '\n' {
                    self.advance();
                }
                continue;
            }
            break;
        }
    }

    /// Match a symbol operator (does not check word boundaries).
    fn match_op(&mut self, op: &str) -> bool {
        self.skip_whitespace();
        let op_chars: Vec<char> = op.chars().collect();
        if self.pos + op_chars.len() <= self.chars.len() {
            let slice: String = self.chars[self.pos..self.pos + op_chars.len()]
                .iter()
                .collect();
            if slice == op {
                self.pos += op_chars.len();
                return true;
            }
        }
        false
    }

    /// Match a word operator (requires non-alphanumeric boundary after
    /// it).  Exception: a number immediately followed by a word operator
    /// (`3eq2`/`3lt2`, validated by `check_number_trail`) still lexes as
    /// operator + digit-led operand, tclsh-style.
    fn match_word_op(&mut self, op: &str) -> bool {
        self.skip_whitespace();
        let op_chars: Vec<char> = op.chars().collect();
        let end = self.pos + op_chars.len();
        if end <= self.chars.len() {
            let slice: String = self.chars[self.pos..end].iter().collect();
            if slice == op {
                let prev = if self.pos > 0 {
                    self.chars[self.pos - 1]
                } else {
                    '\0'
                };
                // Check boundary: next char must not be alphanumeric or '_',
                // unless we are glued to a preceding digit (`3eq2`).
                let next = self.chars.get(end).copied().unwrap_or('\0');
                if (!next.is_alphanumeric() && next != '_') || prev.is_ascii_digit() {
                    self.pos = end;
                    return true;
                }
            }
        }
        false
    }

    fn expect(&mut self, s: &str) -> Result<()> {
        if !self.match_op(s) {
            Err(Error::syntax(format!("expected '{}'", s), 0, self.pos))
        } else {
            Ok(())
        }
    }

    fn is_digit(&self) -> bool {
        self.peek().is_ascii_digit()
    }

    #[allow(dead_code)]
    fn is_hex_digit(&self) -> bool {
        let c = self.peek();
        c.is_ascii_digit() || ('a'..='f').contains(&c) || ('A'..='F').contains(&c)
    }

    /// Bitwise op on exact integers; bignum operands use two's-complement
    /// BigInt ops (`-2 & 0xff` is 254).  Non-integer operands keep the
    /// legacy float-truncation path.
    /// Skip one `parse_and` level operand without evaluating.
    /// Used for `||` short-circuit when LHS is true.
    /// Stops at: end, `||` at depth 0, `?` at depth 0.
    fn skip_or_operand(&mut self) -> Result<()> {
        self.skip_balanced(&["||", "?"])
    }

    /// Skip one `parse_bitor` level operand without evaluating.
    /// Used for `&&` short-circuit when LHS is false.
    /// Stops at: end, `&&` at depth 0, `||` at depth 0, `?` at depth 0.
    fn skip_and_operand(&mut self) -> Result<()> {
        self.skip_balanced(&["&&", "||", "?"])
    }

    /// Skip one ternary-level operand without evaluating it.
    /// Used for `?:` lazy evaluation of the untaken branch.
    /// Stops (without consuming) at: a top-level `:` (the then/else
    /// separator of this or an enclosing ternary), `)` or `,` at depth 0
    /// (enclosing paren group or function argument list), or end of input.
    /// Nested `?...:` pairs encountered while skipping are tracked so their
    /// `:` is not mistaken for the enclosing separator. A `:` that is part
    /// of a `::` namespace qualifier is never a stop token.
    fn skip_ternary_operand(&mut self) -> Result<()> {
        let mut depth: i32 = 0; // parenthesis depth
        let mut ternary_depth: i32 = 0; // nested ?: opened while skipping

        loop {
            self.skip_whitespace();
            if self.is_at_end() {
                break;
            }

            if depth == 0 {
                match self.peek() {
                    '?' => {
                        self.advance();
                        ternary_depth += 1;
                        continue;
                    }
                    ':' if !self.is_scoped_colon() => {
                        if ternary_depth > 0 {
                            self.advance();
                            ternary_depth -= 1;
                            continue;
                        }
                        // A top-level ':' closes an outer ternary branch
                        // (then-separator or the else of an enclosing `?:`);
                        // leave it for the caller's expect(":").
                        return Ok(());
                    }
                    ')' | ',' => return Ok(()),
                    _ => {}
                }
            }

            let c = self.peek();
            match c {
                '(' => {
                    self.advance();
                    depth += 1;
                }
                ')' => {
                    if depth <= 0 {
                        break; // unmatched — let caller handle
                    }
                    self.advance();
                    depth -= 1;
                }
                '[' => {
                    // Command substitution — skip the nested script with the
                    // shared scanner (raw strings aware).
                    let after = rtcl_parser::rd::scan::skip_bracket_script_with_options(
                        self.chars.as_slice(),
                        self.pos,
                        0,
                        self.raw_strings,
                    )
                    .map_err(|f| Error::Msg(f.message.to_string()))?;
                    self.pos = after;
                }
                '"' if self.raw_strings
                    && rtcl_parser::rd::scan::raw_opener_at(self.chars.as_slice(), self.pos)
                        .is_some() =>
                {
                    let (hashes, open_len) =
                        rtcl_parser::rd::scan::raw_opener_at(self.chars.as_slice(), self.pos)
                            .unwrap();
                    self.pos = rtcl_parser::rd::scan::skip_raw_string(
                        self.chars.as_slice(),
                        self.pos,
                        hashes,
                        open_len,
                    )
                    .map_err(|f| Error::Msg(f.message.to_string()))?;
                }
                '"' => {
                    // String literal — skip to closing quote
                    self.advance();
                    while !self.is_at_end() && self.peek() != '"' {
                        if self.peek() == '\\' {
                            self.advance(); // skip escape char
                        }
                        self.advance();
                    }
                    if !self.is_at_end() {
                        self.advance(); // closing quote
                    }
                }
                '{' => {
                    // Braced string — skip balanced braces
                    self.advance();
                    let mut bdepth = 1;
                    while !self.is_at_end() && bdepth > 0 {
                        match self.advance() {
                            '{' => bdepth += 1,
                            '}' => bdepth -= 1,
                            '\\' => {
                                self.advance();
                            }
                            _ => {}
                        }
                    }
                }
                _ => {
                    self.advance();
                }
            }
        }

        Ok(())
    }

    /// True if the `:` at the cursor is part of a `::` namespace qualifier
    /// (e.g. inside `$::ns::var` or `::ns::func(...)`) rather than the
    /// ternary else separator.
    fn is_scoped_colon(&self) -> bool {
        self.peek_at(1) == ':' || (self.pos > 0 && self.chars[self.pos - 1] == ':')
    }

    /// Consume characters, respecting balanced delimiters, until we reach
    /// one of the `stop_ops` at nesting depth 0 or end of input.
    /// Does NOT consume the stop operator itself.
    fn skip_balanced(&mut self, stop_ops: &[&str]) -> Result<()> {
        let mut depth: i32 = 0; // parenthesis depth

        loop {
            self.skip_whitespace();
            if self.is_at_end() {
                break;
            }

            // Check for stop operators at depth 0
            if depth == 0 {
                for op in stop_ops {
                    let op_len = op.len();
                    if self.pos + op_len <= self.chars.len() {
                        let slice: String =
                            self.chars[self.pos..self.pos + op_len].iter().collect();
                        if slice == *op {
                            return Ok(()); // don't consume the stop op
                        }
                    }
                }
            }

            let c = self.peek();
            match c {
                '(' => {
                    self.advance();
                    depth += 1;
                }
                ')' => {
                    if depth <= 0 {
                        break; // unmatched — let caller handle
                    }
                    self.advance();
                    depth -= 1;
                }
                '[' => {
                    // Command substitution — skip the nested script with the
                    // shared scanner (raw strings aware).
                    let after = rtcl_parser::rd::scan::skip_bracket_script_with_options(
                        self.chars.as_slice(),
                        self.pos,
                        0,
                        self.raw_strings,
                    )
                    .map_err(|f| Error::Msg(f.message.to_string()))?;
                    self.pos = after;
                }
                '"' if self.raw_strings
                    && rtcl_parser::rd::scan::raw_opener_at(self.chars.as_slice(), self.pos)
                        .is_some() =>
                {
                    let (hashes, open_len) =
                        rtcl_parser::rd::scan::raw_opener_at(self.chars.as_slice(), self.pos)
                            .unwrap();
                    self.pos = rtcl_parser::rd::scan::skip_raw_string(
                        self.chars.as_slice(),
                        self.pos,
                        hashes,
                        open_len,
                    )
                    .map_err(|f| Error::Msg(f.message.to_string()))?;
                }
                '"' => {
                    // String literal — skip to closing quote
                    self.advance();
                    while !self.is_at_end() && self.peek() != '"' {
                        if self.peek() == '\\' {
                            self.advance(); // skip escape char
                        }
                        self.advance();
                    }
                    if !self.is_at_end() {
                        self.advance(); // closing quote
                    }
                }
                '{' => {
                    // Braced string — skip balanced braces
                    self.advance();
                    let mut bdepth = 1;
                    while !self.is_at_end() && bdepth > 0 {
                        match self.advance() {
                            '{' => bdepth += 1,
                            '}' => bdepth -= 1,
                            '\\' => {
                                self.advance();
                            }
                            _ => {}
                        }
                    }
                }
                _ => {
                    self.advance();
                }
            }
        }

        Ok(())
    }
}

#[cfg(test)]
#[path = "expr_tests.rs"]
mod tests;

/// Tcl integer division: floor semantics (rounds toward negative infinity),
/// so `-10 / 3 == -4`. Precondition: `b != 0`.
pub(crate) fn floor_div(a: i64, b: i64) -> i64 {
    let q = a / b;
    if (a % b != 0) && ((a < 0) != (b < 0)) {
        q - 1
    } else {
        q
    }
}

/// Tcl integer modulo: result takes the sign of the divisor,
/// so `-10 % 3 == 2` and `10 % -3 == -2`. Precondition: `b != 0`.
pub(crate) fn floor_mod(a: i64, b: i64) -> i64 {
    let r = a % b;
    if r != 0 && ((r < 0) != (b < 0)) {
        r + b
    } else {
        r
    }
}
