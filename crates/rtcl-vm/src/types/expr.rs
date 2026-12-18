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
use crate::types::{fn_rows, mut_methods, plain_fns, ref_methods};
use crate::value::Value;

plain_fns! {
    /// Evaluate a Tcl expression
    pub fn eval_expr(interp: &mut Interp, expr: &str) -> Result<Value> { eval_expr_gen(interp, expr, true) }
    /// Condition contexts convert with jumpFalse before result canonicalization.
    pub fn eval_expr_cond(interp: &mut Interp, expr: &str) -> Result<Value> { eval_expr_gen(interp, expr, false) }
}

fn_rows! {
     fn eval_expr_gen(interp: &mut Interp, expr: &str, canon: bool) -> Result<Value> { const CACHE_MAX: usize = 4096; const EXPR_MAX: usize = 65_536; let verdict = match interp.cc.expr_check_cache.get(expr) { Some(v) => v.clone(), None => { let v = super::expr_check::check_expr_with_options(expr, interp.raw_strings()); if expr.len() <= EXPR_MAX { let cost = expr.len().saturating_mul(2) + 128 + v.as_ref().err().map_or(0, |m| m.len()); if interp.cc.expr_check_cache.len() >= CACHE_MAX || interp.cc.expr_check_cache_bytes + cost > crate::interp::EXPR_CACHE_BYTE_BUDGET { interp.cc.expr_check_cache.clear(); interp.cc.expr_check_cache_bytes = 0; } interp .cc .expr_check_cache .insert(expr.to_string(), v.clone()); interp.cc.expr_check_cache_bytes += cost; } v } }; if let Err(msg) = verdict { let info = format!("{msg}\n{}", super::expr_check::parsing_frame(expr)); interp.error_state.set_err_info(Some(info)); interp.error_state.set_err_fresh(false); let class = expr_parse_error_class(&msg); crate::interp::commands::list::set_error_code(interp, class); return Err(Error::Msg(msg)); } let mut parser = ExprParser::new(expr, interp); let result = parser.parse_ternary(); let fold_err = parser.err_fold; match result { Ok(v) if canon => canonicalize_result(v), Ok(v) => Ok(v), Err(e) => {   if interp.error_state.info_is_none() && fold_err == Some(true) { interp.error_state.set_err_info(Some(e.message_text())); interp.error_state.set_err_fresh(false); interp.error_state.set_err_force_inner(true); } Err(e) } } }
}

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
    pub(crate) fn canonicalize_result(v: Value) -> Result<Value> {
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
        while j < b.len() && b[j].is_ascii_whitespace() { j += 1; }
        if j < b.len() && b[j] == b'(' {
            let bad = if low == "inf" || low == "infinity" {
                true
            } else if low == "nan" {
                let mut k = j + 1;
                while k < b.len() && (b[k].is_ascii_alphanumeric() || b[k] == b'_') { k += 1; }
                !(k > j + 1 && k < b.len() && b[k] == b')')
            } else { false };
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

macro_rules! logical_level {
    ($name:ident, $next:ident, $op:literal, $skip:ident, $short_on:literal, $short_result:literal) => {
        fn $name(&mut self) -> Result<Value> {
            let mut left = self.$next()?;
            while self.match_op($op) {
                let pure = self.rt_events == 0 && self.remainder_constant();
                let lb = self.fold_classify(pure, super::expr_funcs::strict_bool(&left))?;
                left = if lb == $short_on {
                    self.$skip()?;
                    Value::from_bool($short_result)
                } else {
                    let right = self.$next()?;
                    let pure = self.rt_events == 0;
                    Value::from_bool(
                        self.fold_classify(pure, super::expr_funcs::strict_bool(&right))?,
                    )
                };
            }
            Ok(left)
        }
    };
}

macro_rules! binop_level {
    ($name:ident, $next:ident, $pat:pat, $excl:expr, $apply:path) => {
        fn $name(&mut self) -> Result<Value> {
            let e0 = self.rt_events;
            let mut left = self.$next()?;
            let mut lp = self.rt_events == e0;
            loop {
                self.skip_whitespace();
                let c = self.peek();
                if !matches!(c, $pat) || $excl.map_or(false, |x| c == x && self.peek_at(1) == x) {
                    break;
                }
                let op = c;
                self.advance();
                let e1 = self.rt_events;
                let right = self.$next()?;
                lp &= self.rt_events == e1;
                left = self.fold_classify(lp, $apply(&left, &right, op))?;
            }
            Ok(left)
        }
    };
}

plain_fns! {
    #[inline]
    fn mul_op(left: &Value, right: &Value, op: char) -> Result<Value> {
        if op == '%' { expr_ops::int_mod(left, right) } else { expr_ops::numeric_binop(left, right, op) }
    }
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
    plain_fns! {
        fn new(expr: &str, interp: &'a mut Interp) -> Self { let raw_strings = interp.raw_strings(); ExprParser { chars: expr.chars().collect(), pos: 0, interp, func_arg_depth: 0, nest_depth: 0, rt_events: 0, raw_strings, err_fold: None } }
    }
    mut_methods! {
        /// Record one runtime event (variable read / command substitution /
        /// function call).
        fn note_event(s) -> () { s.rt_events += 1; }
    }

    /// Classify an operator error: `pure` is whether the failing node's
    /// operand subtrees contained no runtime event.  The innermost
    /// failing node wins (`err_fold` keeps its first setting).
    #[inline]
    fn fold_classify<T>(&mut self, pure: bool, r: Result<T>) -> Result<T> {
        if r.is_err() && self.err_fold.is_none() {
            self.err_fold = Some(pure);
        }
        r
    }

    mut_methods! {
        /// Evaluate one unary operand and classify its fold error.
        #[inline]
        fn unary_fold(s, f: impl FnOnce(&Value) -> Result<Value>) -> Result<Value> { let e0 = s.rt_events; let val = s.nested(|p| p.parse_unary())?; let pure = s.rt_events == e0; s.fold_classify(pure, f(&val)) }
    }

    fn_rows! {
        /// Whether the unparsed remainder can still contribute a runtime
        /// event: a `$var`, a `[command]`, or a `func(` call (an identifier
        /// character immediately before `(`, spaces skipped).  tclsh folds
        /// an `&&`/`||`/`?:` operand conversion only when the WHOLE chain is
        /// compile-time constant, so a boolean-conversion error there is a
        /// deferred fold error (`invoked from within`) only in that case —
        /// `{"a" && 1}` is inner while `{"a" && $z}` and `{"a" && int(1)}`
        /// are runtime `while executing` (C16, 9.1 oracle).
         fn remainder_constant(&self) -> bool { let mut prev_sig = false;   for &c in &self.chars[self.pos.min(self.chars.len())..] { match c { '$' | '[' => return false, '(' if prev_sig => return false, _ => {} } prev_sig = !(c == ' ' || c == '\t' || c == '\n' || c == '\r') && (c.is_alphanumeric() || c == '_' || c == ':'); } true }
    }

    mut_methods! {
        /// Enter one nesting level that the caller leaves by hand.
        fn enter(s) -> Result<()> { s.nest_depth += 1; if s.nest_depth > EXPR_NEST_LIMIT { s.nest_depth -= 1; return Err(Error::Msg(format!("expression nested more than {EXPR_NEST_LIMIT} levels"))); } Ok(()) }
        /// Run `f` one nesting level deeper, refusing past [`EXPR_NEST_LIMIT`].
        /// The level is left again however `f` returns.
        fn nested(s, f: impl FnOnce(&mut Self) -> Result<Value>) -> Result<Value> { s.enter()?; let r = f(s); s.nest_depth -= 1; r }
    }

    fn_rows! {
        /// Ternary `?:` — lowest precedence. Lazy: only the taken branch is
        /// evaluated; the other branch is skipped without side effects.
         fn parse_ternary(&mut self) -> Result<Value> { let cond = self.parse_or()?; self.skip_whitespace(); if !self.match_op("?") { return Ok(cond); }     let pure = self.rt_events == 0 && self.remainder_constant(); if self.fold_classify(pure, super::expr_funcs::strict_bool(&cond))? { let then_val = self.parse_ternary()?; self.expect(":")?; self.skip_ternary_operand()?; Ok(then_val) } else { self.skip_ternary_operand()?; self.expect(":")?; self.parse_ternary() } }
    }

    logical_level!(parse_or, parse_and, "||", skip_or_operand, true, true);
    logical_level!(parse_and, parse_bitor, "&&", skip_and_operand, false, false);

    binop_level!(
        parse_bitor,
        parse_bitxor,
        '|',
        Some('|'),
        expr_ops::int_bitop
    );
    binop_level!(parse_bitxor, parse_bitand, '^', None, expr_ops::int_bitop);
    binop_level!(
        parse_bitand,
        parse_equality,
        '&',
        Some('&'),
        expr_ops::int_bitop
    );

    fn_rows! {
        /// Equality: `==`, `!=`, `eq`, `ne`, `in`, `ni`, `=*`, `=~`
        /// （9.1 的 PREC_EQUAL 一层；`lt/gt/le/ge` 在上一级 parse_relational，
        /// 见 9.1 tclCompExpr.c Precedence 枚举）
         fn parse_equality(&mut self) -> Result<Value> { let mut left = self.parse_relational()?; loop { let op = ["==", "!=", "=*", "=~"] .into_iter() .find(|op| self.match_op(op)) .or_else(|| { ["eq", "ne", "in", "ni"] .into_iter() .find(|op| self.match_word_op(op)) }); let Some(op) = op else { break }; let right = self.parse_relational()?; left = match op { "==" => expr_ops::op_eq(&left, &right), "!=" => expr_ops::op_ne(&left, &right), "=*" => Value::from_bool(crate::interp::glob_match(right.as_str(), left.as_str())), "=~" => self.regexp_match_op(&left, &right)?, "eq" => crate::types::expr_ops::op_str_eq(&left, &right), "ne" => crate::types::expr_ops::op_str_ne(&left, &right), _ => {     let found = strict_list(self.interp, &right)? .iter() .any(|v| v.as_str() == left.as_str()); Value::from_bool((op == "in") == found) } }; } Ok(left) }
    }

    mut_methods! {
        #[cfg(feature = "regexp")]
        fn regexp_match_op(s, left: &Value, right: &Value) -> Result<Value> { let matched = crate::interp::commands::regexp_cmds::compile_engine_cached(s.interp, right.as_str(), false, false, false, false).map(|engine| engine.is_match(left.as_str())).unwrap_or(false); Ok(Value::from_bool(matched)) }
        #[cfg(not(feature = "regexp"))]
        fn regexp_match_op(s, left: &Value, right: &Value) -> Result<Value> { let _ = (left, right, s); Err(Error::runtime("=~ operator requires 'regexp' feature", crate::error::ErrorCode::InvalidOp)) }
    }

    fn_rows! {
        /// Relational: `<`, `<=`, `>`, `>=` and the 9.0 word forms
        /// `lt`/`le`/`gt`/`ge`.  9.1 的优先级表（tclCompExpr.c Precedence 枚举）
        /// 把 STR_LT/STR_GT/STR_LEQ/STR_GEQ 与 `<`/`>`/`<=`/`>=` 同归
        /// PREC_COMPARE——高于 `==`/`eq` 的 PREC_EQUAL：`expr 5 == 10 lt 2`
        /// 是 `5 == ("10" lt "2")` → 0（9.1 实测钉形），不是 `(5 == 10) lt 2`
        /// 的 1。词形是纯字符串比较，符号形两者都数值时比数值、否则按
        /// 9.x 的字符串回退（op_rel）。
         fn parse_relational(&mut self) -> Result<Value> { let mut left = self.parse_shift()?; loop { let op = ["lt", "le", "gt", "ge"] .into_iter() .find(|op| self.match_word_op(op)) .or_else(|| { ["<=", ">=", "<", ">"] .into_iter() .find(|op| self.match_op(op)) }); let Some(op) = op else { break }; let right = self.parse_shift()?; left = if matches!(op, "lt" | "le" | "gt" | "ge") { let (l, r) = (left.as_str(), right.as_str()); Value::from_bool(match op { "lt" => l < r, "le" => l <= r, "gt" => l > r, _ => l >= r, }) } else { expr_ops::op_rel(&left, &right, op) }; } Ok(left) }
    }

    fn_rows! {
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
         fn parse_shift(&mut self) -> Result<Value> { let e0 = self.rt_events; let mut left = self.parse_additive()?; let mut lp = self.rt_events == e0; loop { if self.match_op("<<") || self.match_op(">>") { let shl = self.chars[self.pos - 1] == '<'; let e1 = self.rt_events; let right = self.parse_additive()?; let rp = self.rt_events == e1; lp &= rp; left = self.fold_classify(lp, expr_ops::int_shift(&left, &right, shl))?; } else { break; } } Ok(left) }
    }

    binop_level!(
        parse_additive,
        parse_multiplicative,
        '+' | '-',
        None,
        expr_ops::numeric_binop
    );
    binop_level!(
        parse_multiplicative,
        parse_power,
        '*' | '/' | '%',
        Some('*'),
        mul_op
    );

    // Power: `**` (right-associative)
    mut_methods! {
        /// Power: `**` (right-associative)
        fn parse_power(s) -> Result<Value> { let e0 = s.rt_events; let base = s.parse_unary()?; let bp = s.rt_events == e0; if !s.match_op("**") { return Ok(base); } let e1 = s.rt_events; let exp = s.nested(|p| p.parse_power())?; let ep = s.rt_events == e1; s.fold_classify(bp && ep, expr_ops::op_pow(base, exp)) }
    }

    fn_rows! {
        /// Unary: `!`, `-`, `+`, `~`
         fn parse_unary(&mut self) -> Result<Value> { self.skip_whitespace(); if self.match_op("!") { return self.unary_fold(expr_ops::op_not); } if self.peek() == '~' { self.advance(); return self.unary_fold(expr_ops::op_bitnot); } if self.peek() == '-' && !self.is_at_end() {     let saved = self.pos; self.advance();   self.skip_whitespace();     let c = self.peek(); if self.is_digit() || matches!(c, '(' | '$' | '[' | '.' | '-' | '+' | '~' | '!' | '"') || c.is_ascii_alphabetic() {     const MIN_ABS: &str = "9223372036854775808"; let digits = self.chars.get(self.pos..self.pos + 19); if digits.is_some_and(|d| d.iter().copied().eq(MIN_ABS.chars())) && !self.peek_at(19).is_ascii_digit() && self.peek_at(19) != '.' { self.pos += 19; return Ok(Value::from_int(i64::MIN)); }     return self.unary_fold(expr_ops::op_neg); }   self.pos = saved; } if self.match_op("+") {     let val = self.nested(|p| p.parse_unary())?; return expr_ops::op_pos(&val); } self.parse_primary() }
    }

    fn_rows! {
        /// Parse primary expression (literals, variables, function calls)
         fn parse_primary(&mut self) -> Result<Value> { self.skip_whitespace(); if self.match_op("(") { let val = self.nested(|p| p.parse_ternary())?; self.expect(")")?; return Ok(val); } if self.peek() == '[' { self.advance(); let cmd = self.collect_bracket_command(); if self.interp.lexical_body { self.interp.next_eval_lexical = true; } self.note_event(); let line = self.bracket_line(); return self.eval_bracket_cmd(&cmd, line); } if self.peek() == '$' { self.advance(); self.note_event(); if self.peek() == '{' { let name = self.scan_braced_var_name(); return self.interp.get_var(&name).cloned(); } let name = self.parse_var_name(); return self.interp.jit_read_var_ref(&name); } let q = self.peek(); if q == '"' || q == '{' { if q == '"' && self.raw_strings { if let Some((hashes, open_len)) = rtcl_parser::rd::scan::raw_opener_at(self.chars.as_slice(), self.pos) { return self.parse_raw_string(hashes, open_len); } } return self.parse_string(); } if self.is_digit() || q == '.' { return self.parse_number(); } let ident = self.parse_identifier(); if ident.is_empty() { return Ok(Value::empty()); } self.skip_whitespace(); if self.peek() == '(' { self.note_event(); return self.parse_function_call(&ident); } if super::expr_funcs::bool_from_string(&ident).is_some() { return Ok(Value::from_str(&ident)); } if self.interp.var_exists(&ident) { self.note_event(); return self.interp.get_var(&ident).cloned(); } if let Ok(n) = ident.parse::<i64>() { return Ok(Value::from_int(n)); } if let Ok(n) = ident.parse::<f64>() { return Ok(if n.is_nan() { Value::from_str(&ident) } else { Value::from_float(n) }); } Ok(Value::from_str(&ident)) }
    }

    // -- Number / string / identifier parsing --------------------------------

    fn_rows! {
         fn parse_number(&mut self) -> Result<Value> { let start = self.pos; let rest: String = self.chars[start..].iter().collect(); let Some(scan) = super::bignum::scan_number(&rest, false) else { if self.peek() == '.' { let whole: String = self.chars.iter().collect(); return Err(Error::Msg(format!( "invalid character \".\"\nin expression \"{whole}\"" ))); } let run = self.bareword_run(); return Err(self.bareword_error(&run)); }; let stop = scan.stop; let tail_is_bareword = self .chars .get(start + stop) .is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_'); let number_text: String = self.chars[start..start + stop].iter().collect(); let value = self.number_value(&number_text, stop, &scan); self.pos = start + stop; if tail_is_bareword { self.check_number_trail(&number_text)?; } value }
    }

    mut_methods! {
        /// The alnum/underscore run at the cursor.
        fn bareword_run(s) -> String { let start = s.pos; while s.peek().is_ascii_alphanumeric() || s.peek() == '_' { s.advance(); } s.chars[start..s.pos].iter().collect() }
    }

    fn_rows! {
        /// The value of a scanned literal. In-range integers keep their raw
        /// text; oversized digits widen to an exact bignum in decimal form.
         fn number_value(&self, raw: &str, stop: usize, scan: &super::bignum::NumScan) -> Result<Value> { let in_range = |n: i64| { if raw.as_bytes() == n.to_string().as_bytes() { Value::from_int(n) } else { Value::from_str_fresh(raw) } }; if let super::bignum::NumPayload::Int { radix, run } = &scan.payload { if let Some(m) = super::bignum::accumulate_mag(&raw.as_bytes()[*run..stop], *radix) { if m <= i64::MAX as u64 { return Ok(in_range(if scan.neg { -(m as i64) } else { m as i64 })); } if scan.neg && m == (i64::MAX as u64) + 1 { return Ok(in_range(i64::MIN)); } } let digits = super::bignum::strip_separators(&raw[*run..stop]); let parsed = num_bigint::BigInt::parse_bytes(digits.as_bytes(), *radix); return Ok(match parsed { Some(big) => Value::from_str(&(if scan.neg { -big } else { big }).to_string()), None => super::expr_funcs::float_value(f64::INFINITY), }); } match super::bignum::float_text_from(raw, stop, &scan.payload, scan.neg) .and_then(|text| text.parse::<f64>().ok()) { Some(v) => Ok(super::expr_funcs::float_value(v)), None => Ok(super::expr_funcs::float_value(f64::INFINITY)), } }
    }

    // tclsh: letters glued to a number are only legal as the word
    // operators `eq`/`ne`/`in`/`ni`/`lt`/`le`/`gt`/`ge` followed by a
    // digit-led operand (`3eq2`, 9.1: `3lt2` → 0); any other digit-led
    // alnum run is an invalid bareword (`3x2`, `3e`, `5mod3`, `3EQ2`,
    // `5ltinf`).  Mirrors tclCompExpr.c ParseLexeme: the 2-letter word
    // operator is recognized when its third byte is not an ASCII letter
    // (`start[2] & 0x80 || !isalpha(start[2])`)——`and`/`or` are not
    // expr operators at all, so `3and2` joins into one bareword.  A
    // double literal whose digits the dot splits (`1.5lt2`) never
    // joins; it lexes `1.5` + operator tail (ParseLexeme's
    // tclDoubleType branch).  Rewinds to just after the digits so
    // operator matching sees the word form.
    mut_methods! {
        fn check_number_trail(s, prefix: &str) -> Result<()> { if !s.peek().is_ascii_alphabetic() { return Ok(()); } let run_start = s.pos; let run = s.bareword_run(); const WORD_OPS: [&str; 8] = ["eq", "ne", "in", "ni", "lt", "le", "gt", "ge"]; let glued = run.len() >= 2 && WORD_OPS.contains(&&run[..2]) && run.as_bytes().get(2).is_none_or(|b| !b.is_ascii_alphabetic()); if WORD_OPS.contains(&run.as_str()) || glued { s.pos = run_start; return Ok(()); } Err(s.bareword_error(&format!("{prefix}{run}"))) }
    }

    ref_methods! {
        /// The invalid-bareword error with tclsh 9.1's radix hint.
        fn bareword_error(s, bw: &str) -> Error { let whole: String = s.chars.iter().collect(); let hint = super::bignum::bareword_hint(bw); Error::runtime(format!("invalid bareword \"{bw}\"\nin expression \"{whole}\";\nshould be \"${bw}\" or \"{{{bw}}}\" or \"{bw}(...)\" or ...{hint}"), crate::error::ErrorCode::Generic) }
    }

    // Collect the body of a `[...]` command substitution (the leading `[`
    // is already consumed). Returns the script between balanced brackets.
    //
    // 引号/花括号/转义感知（tclParse 的括号配对语义，tclParse.c
    // ParseTokens）：花括号字面区内 `[`/`]` 不计数（转义的花括号亦
    // 不参与嵌套）、双引号内同、字面区 `\X` 跳过后续字符——字符盲
    // 计会把模式中的字面方括号当配对算符（tcltest Skipped 面
    // `{*[$\[]*}` 钉形：`[` 计 +1 而 `]` 只消 -1 → 扫描越界吞掉真
    // 闭符，string match 收到 1 参）。
    mut_methods! {
        fn collect_bracket_command(s) -> String { let open = s.pos - 1; let chars = s.chars.as_slice(); let (cmd, after) = match rtcl_parser::rd::scan::skip_bracket_script_with_options(chars, open, 0, s.raw_strings) { Ok(after) => (chars[open + 1..after - 1].iter().collect(), after), Err(_) => (chars[open + 1..].iter().collect(), s.chars.len()) }; s.pos = after; cmd }
    }

    ref_methods! {
        fn bracket_line(s) -> usize { 1 + s.chars[..s.pos.saturating_sub(1)].iter().filter(|c| **c == '\n').count() }
    }

    mut_methods! {
        fn eval_bracket_cmd(s, cmd: &str, bracket_line: usize) -> Result<Value> { let base = if s.interp.in_file_script { (s.interp.cur_cmd_line + s.interp.line_offset).max(1) } else { s.interp.cur_cmd_line_abs.max(1) }; let saved_offset = s.interp.line_offset; s.interp.line_offset = base - 1 + bracket_line - 1; let r = s.interp.eval(cmd); s.interp.line_offset = saved_offset; if r.is_err() { s.interp.error_state.set_err_from_subst(true); s.interp.error_state.set_err_expr_origin(true); } r }
    }

    mut_methods! {
        /// Parse an opt-in raw-string literal (`"""..."""` / `"#""...""#"`)
        /// at the current lexeme start; its content is kept byte-for-byte.
        fn parse_raw_string(s, hashes: usize, open_len: usize) -> Result<Value> { let (open, chars) = (s.pos, s.chars.as_slice()); let after = rtcl_parser::rd::scan::skip_raw_string(chars, open, hashes, open_len).map_err(|f| Error::Msg(f.message.to_string()))?; let closer = if hashes == 0 { 3 } else { hashes + 3 }; let content: String = chars[open + open_len..after - closer].iter().collect(); s.pos = after; Ok(Value::from_str_fresh(&content)) }
    }

    fn_rows! {
         fn parse_string(&mut self) -> Result<Value> { let quote = self.advance(); let mut s = String::new(); let mut depth = if quote == '{' { 1i32 } else { 0 }; while let Some(c) = self.chars.get(self.pos).copied() { if quote == '{' { if c == '\\' { self.pos += 1; s.push(c); if let Some(&d) = self.chars.get(self.pos) { s.push(d); self.pos += 1; } continue; } if c == '}' && depth == 1 { self.pos += 1; break; } depth += i32::from(c == '{') - i32::from(c == '}'); s.push(c); self.pos += 1; continue; } if c == '"' { self.pos += 1; break; } match c { '\\' => { self.pos += 1; if self.pos < self.chars.len() { s.push(self.parse_escape_char()); } } '$' => { self.pos += 1; let name = if self.peek() == '{' { self.scan_braced_var_name() } else { self.parse_var_name() }; if name.is_empty() { s.push('$'); } else { s.push_str(self.interp.jit_read_var_ref(&name)?.as_str()); } } '[' => { self.pos += 1; let line = self.bracket_line(); let cmd = self.collect_bracket_command(); s.push_str(self.eval_bracket_cmd(&cmd, line)?.as_str()); } _ => { s.push(c); self.pos += 1; } } } if quote == '{' && s.contains('\\') { s = rtcl_parser::cook_braced_bsnl(&s); } Ok(Value::from_str_fresh(&s)) }
    }

    mut_methods! {
        fn parse_identifier(s) -> String { let start = s.pos; while !s.is_at_end() && (s.peek().is_alphanumeric() || s.peek() == '_') { s.advance(); } s.chars[start..s.pos].iter().collect() }
    }

    // Parse a variable name after `$`.
    // `${name}` 的 braced 变量名扫描：花括号深度配对 + 反斜杠跳字
    // （ARCH-TODO G1 止血，2026-12-06——原盲扫首 `}` 即停，
    // `${a{b}c}` 读成 "a{b"；oracle 读 "a{b}c"。tclVar.c
    // Tcl_ParseVarName 同律）。进入时 self 指在 `{`。
    mut_methods! {
        fn scan_braced_var_name(s) -> String { let (open, chars) = (s.pos, s.chars.as_slice()); match rtcl_parser::rd::scan::skip_braced(chars, open, "missing close-brace for variable name") { Ok(after) => { let name: String = s.chars[open + 1..after - 1].iter().collect(); s.pos = after; name } Err(_) => { let name: String = s.chars[open + 1..].iter().collect(); s.pos = s.chars.len(); name } } }
    }

    fn_rows! {
         fn parse_var_name(&mut self) -> String { let mut i = self.pos; while i < self.chars.len() && (self.chars[i].is_alphanumeric() || matches!(self.chars[i], '_' | ':')) { i += 1; } if self.chars.get(i) == Some(&'(') { let mut depth = 0; while i < self.chars.len() { let c = self.chars[i]; i += 1; match c { '(' => depth += 1, ')' => { depth -= 1; if depth == 0 { break; } } _ => {} } } } let s = self.chars[self.pos..i].iter().collect(); self.pos = i; s }
    }

    // -- Function calls ------------------------------------------------------

    mut_methods! {
        fn parse_args(s) -> Result<Vec<Value>> { let mut args = Vec::new(); loop { s.skip_whitespace(); if s.peek() == ')' { return Ok(args); } args.push(s.parse_ternary()?); s.skip_whitespace(); if s.peek() != ',' { return Ok(args); } s.advance(); } }
    }

    fn_rows! {
         fn parse_function_call(&mut self, name: &str) -> Result<Value> { if matches!(name, "nan" | "inf") { let after: String = self.chars[self.pos.min(self.chars.len())..] .iter() .collect(); let t = after.trim_start(); let t = t.strip_prefix('(').unwrap_or("").trim(); let int_arg = !t.is_empty() && t.bytes() .take_while(|&c| c != b')') .all(|c| c.is_ascii_digit() || matches!(c, b'-' | b'+' | b' ' | b'\t')) && t.bytes().position(|c| c == b')').is_none_or(|i| i > 0); if !(name == "nan" && int_arg) { let marked = self.chars .iter() .collect::<String>() .replacen(name, &format!("{name}_@_"), 1); return Err(Error::Msg(format!( "missing operator at _@_\nin expression \"{marked}\"" ))); } } self.expect("(")?; self.enter()?; self.func_arg_depth += 1; let parsed = self.parse_args(); self.func_arg_depth -= 1; self.nest_depth -= 1; let args = parsed?; self.expect(")")?; let rand_seed = self.interp as *const Interp as usize; super::expr_funcs::call_math_func(name, args, rand_seed) }
    }

    // -- Helpers -------------------------------------------------------------

    ref_methods! {
        fn peek(s) -> char { s.chars.get(s.pos).copied().unwrap_or('\0') }
        fn peek_at(s, offset: usize) -> char { s.chars.get(s.pos + offset).copied().unwrap_or('\0') }
        fn is_at_end(s) -> bool { s.pos >= s.chars.len() }
        fn is_digit(s) -> bool { s.peek().is_ascii_digit() }
        fn is_scoped_colon(s) -> bool { s.peek_at(1) == ':' || (s.pos > 0 && s.chars[s.pos - 1] == ':') }
        fn op_len_at(s, op: &str) -> Option<usize> {
            let n = op.chars().count();
            (s.pos + n <= s.chars.len() && s.chars[s.pos..s.pos + n].iter().copied().eq(op.chars())).then_some(n)
        }
    }
    mut_methods! {
        fn advance(s) -> char { let c = s.peek(); s.pos += 1; c }
        fn skip_or_operand(s) -> Result<()> { s.skip_balanced(&["||", "?"]) }
        fn skip_and_operand(s) -> Result<()> { s.skip_balanced(&["&&", "||", "?"]) }
        fn expect(s, op: &str) -> Result<()> { if s.match_op(op) { Ok(()) } else { Err(Error::syntax(format!("expected '{op}'"), 0, s.pos)) } }
        fn parse_escape_char(s) -> char { let (ch, used) = rtcl_parser::decode_backslash_chars(&s.chars[s.pos..]); s.pos += used; ch }
        fn match_op(s, op: &str) -> bool { s.skip_whitespace(); if let Some(n) = s.op_len_at(op) { s.pos += n; true } else { false } }
    }
    mut_methods! {
        fn match_word_op(s, op: &str) -> bool { s.skip_whitespace(); let Some(n) = s.op_len_at(op) else { return false; }; let end = s.pos + n; let prev = s.chars.get(s.pos.wrapping_sub(1)).copied().unwrap_or('\0'); let next = s.chars.get(end).copied().unwrap_or('\0'); if (next.is_alphanumeric() || next == '_') && !prev.is_ascii_digit() { return false; } s.pos = end; true }
    }

    mut_methods! {
        fn skip_whitespace(s) -> () { loop { while !s.is_at_end() && s.peek().is_whitespace() { s.advance(); } if s.is_at_end() || s.peek() != '#' { return; } while !s.is_at_end() && s.peek() != '\n' { s.advance(); } } }
    }

    fn_rows! {
        /// Skip one ternary/balanced operand without evaluating it.
         fn skip_operand(&mut self, ternary: bool, stop_ops: &[&str]) -> Result<()> { let (mut depth, mut ternary_depth) = (0i32, 0i32); loop { self.skip_whitespace(); if self.is_at_end() { return Ok(()); } if depth == 0 && ternary { match self.peek() { '?' => { self.advance(); ternary_depth += 1; continue; } ':' if !self.is_scoped_colon() && ternary_depth == 0 => return Ok(()), ':' if !self.is_scoped_colon() => { self.advance(); ternary_depth -= 1; continue; } ')' | ',' => return Ok(()), _ => {} } } if depth == 0 && !ternary && stop_ops.iter().any(|op| self.op_len_at(op).is_some()) { return Ok(()); } let c = self.peek(); if !self.skip_delimited_char(c, &mut depth)? { return Ok(()); } } }
    }

    mut_methods! {
        fn skip_ternary_operand(s) -> Result<()> { s.skip_operand(true, &[]) }
        fn skip_balanced(s, stop_ops: &[&str]) -> Result<()> { s.skip_operand(false, stop_ops) }
    }

    fn_rows! {
         fn skip_delimited_char(&mut self, c: char, depth: &mut i32) -> Result<bool> { let chars = self.chars.as_slice(); match c { '(' => { self.advance(); *depth += 1; } ')' => { if *depth <= 0 { return Ok(false); } self.advance(); *depth -= 1; } '[' => { self.pos = rtcl_parser::rd::scan::skip_bracket_script_with_options( chars, self.pos, 0, self.raw_strings, ) .map_err(|f| Error::Msg(f.message.to_string()))?; } '"' => { if self.raw_strings { if let Some((hashes, open_len)) = rtcl_parser::rd::scan::raw_opener_at(chars, self.pos) { self.pos = rtcl_parser::rd::scan::skip_raw_string( chars, self.pos, hashes, open_len, ) .map_err(|f| Error::Msg(f.message.to_string()))?; return Ok(true); } } self.advance(); while !self.is_at_end() && self.peek() != '"' { if self.peek() == '\\' { self.advance(); } self.advance(); } if !self.is_at_end() { self.advance(); } } '{' => { self.advance(); let mut bdepth = 1; while !self.is_at_end() && bdepth > 0 { match self.advance() { '{' => bdepth += 1, '}' => bdepth -= 1, '\\' => { self.advance(); } _ => {} } } } _ => { self.advance(); } } Ok(true) }
    }
}

#[cfg(test)]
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
