//! Expression inline compiler — compiles simple Tcl expressions to VM opcodes.
//!
//! Handles common patterns like `$x > 0`, `$i < 10`, `!$done`, `$x + 1`
//! at compile time, emitting native comparison/arithmetic opcodes instead
//! of `PushConst + EvalExpr`.
//!
//! Falls back to `false` for expressions that are too complex (function calls,
//! ternary `?:`, string literals with spaces, etc.).  `[…]` operands ask the
//! sink to inline them — a bare [`ByteCode`] sink cannot, a
//! [`crate::compiler::Compiler`] can (when the word is verbatim braced, so
//! the bracket's content span is locatable in the unit source).

use crate::bytecode::ByteCode;
use crate::opcode::OpCode;

/// Attempt to compile an expression string to inline opcodes.
///
/// Returns `true` if the expression was successfully compiled inline.
/// Returns `false` if the expression is too complex — caller should
/// fall back to `PushConst + EvalExpr`.
///
/// `&&`/`||` are deliberately NOT compiled: the tree-walk normalises their
/// result to `1`/`0` regardless of the selected operand (tclsh), which a
/// stack-shaped short-circuit cannot express without extra result-conversion
/// ops — and their internal jumps would also collide with the executor's
/// not-taken-jump body-entry tracking.  `parse_bitor` stops at `&&`/`||`,
/// leaving tokens unconsumed → `false`.
///
/// `expr_base` is the expression text's byte offset within the enclosing
/// unit source — `Some(_)` only when the word is verbatim braced, the
/// condition under which a `[…]` operand's content span can be rebased.
/// `None` keeps every bracketed expression on the runtime evaluator.
pub fn try_compile_expr(
    sink: &mut dyn ExprSink,
    expr: &str,
    line: u32,
    expr_base: Option<u32>,
) -> bool {
    try_compile_expr_with_options(sink, expr, line, expr_base, false)
}

/// [`try_compile_expr`] under the opt-in raw-string parser mode.
pub fn try_compile_expr_with_options(
    sink: &mut dyn ExprSink,
    expr: &str,
    line: u32,
    expr_base: Option<u32>,
    raw_strings: bool,
) -> bool {
    let tokens = match tokenize(expr, raw_strings) {
        Some(t) => t,
        None => return false,
    };
    if tokens.is_empty() {
        return false;
    }
    // eq/ne compare operands as *strings as written*: a numeric literal
    // token lost its raw text at tokenization (`01` became Int(1)), so
    // any expression mixing the two would compare "1" where tclsh
    // compares "01" (expr-8.17).  Such expressions stay on the runtime
    // evaluator, which keeps literal text.
    let has_numeric = tokens
        .iter()
        .any(|t| matches!(t, Token::Int(_) | Token::Float(_)));
    let has_strcmp = tokens
        .iter()
        .any(|t| matches!(t, Token::StrEq | Token::StrNe));
    if has_numeric && has_strcmp {
        return false;
    }
    // A bare operand (`expr {$a}`) is not a passthrough: tclsh converts a
    // numeric-looking string to its number ("0o00123" → 83,
    // compExpr-1.4).  Single-token expressions stay on the runtime
    // evaluator, which owns that conversion.
    if tokens.len() == 1 {
        return false;
    }
    // All-constant expressions with string literals must stay on the
    // runtime evaluator: a failing constant fold is a deferred fold error
    // whose error frame uses 9.1's `invoked from within` keyword (C16);
    // the runtime ExprParser classifies that, whereas stack ops only see
    // an ordinary runtime arith error.  Expressions that also contain a
    // variable/command substitution are runtime-evaluated anyway and may
    // keep the inline path.
    let has_str_lit = tokens.iter().any(|t| matches!(t, Token::Str(_)));
    let has_runtime = tokens
        .iter()
        .any(|t| matches!(t, Token::Var(_) | Token::Cmd(_, _)));
    if has_str_lit && !has_runtime {
        return false;
    }
    let mut parser = ExprCodegen {
        sink,
        tokens: &tokens,
        pos: 0,
        line,
        expr_base,
        nest: 0,
    };
    if parser.parse_bitor().is_err() {
        return false;
    }
    // Must have consumed all tokens
    parser.pos == parser.tokens.len()
}

// ---------------------------------------------------------------------------
// Tokenizer
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Int(i64),
    Float(f64),
    Var(String),
    // Operators
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    StarStar,
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
    And,
    Or,
    Not,
    BitAnd,
    BitOr,
    BitXor,
    BitNot,
    Shl,
    Shr,
    StrEq,
    StrNe,
    /// Simple literal string (double-quoted or braced with no
    /// substitution/escape characters).
    Str(String),
    LParen,
    RParen,
    /// `[script]` command substitution — the script text and the byte
    /// offset of its content within the expression string (for span
    /// rebasing into the enclosing unit).
    Cmd(String, usize),
}

impl Token {
    fn is_operator(&self) -> bool {
        matches!(
            self,
            Token::LParen
                | Token::Plus
                | Token::Minus
                | Token::Star
                | Token::Slash
                | Token::Percent
                | Token::Eq
                | Token::Ne
                | Token::Lt
                | Token::Gt
                | Token::Le
                | Token::Ge
                | Token::And
                | Token::Or
                | Token::Not
                | Token::BitAnd
                | Token::BitOr
                | Token::BitXor
                | Token::BitNot
                | Token::Shl
                | Token::Shr
                | Token::StrEq
                | Token::StrNe
        )
    }
}

/// Where a compiled expression emits its ops.  A bare [`ByteCode`] takes
/// plain operand ops only; the [`crate::compiler::Compiler`] sink can
/// additionally inline `[...]` operands (returning false keeps the whole
/// expression on the runtime evaluator).
pub trait ExprSink {
    fn emit(&mut self, op: OpCode, line: u32);
    fn add_const(&mut self, name: &str) -> u32;
    fn emit_sub(&mut self, script: &str, abs_start: u32, line: u32) -> bool;
    /// Emit a variable read of `name` (a `$var` operand).  The default is
    /// the plain name-keyed op; the Compiler sink overrides it to use a
    /// compiled local slot when the unit's locals table holds the name.
    fn var_read(&mut self, name: &str, line: u32) {
        let idx = self.add_const(name);
        self.emit(OpCode::LoadVar(idx), line);
    }
}

impl ExprSink for ByteCode {
    fn emit(&mut self, op: OpCode, line: u32) {
        ByteCode::emit(self, op, line);
    }
    fn add_const(&mut self, name: &str) -> u32 {
        ByteCode::add_const(self, name)
    }
    fn emit_sub(&mut self, _script: &str, _abs_start: u32, _line: u32) -> bool {
        false
    }
}

fn eat_while(chars: &[char], mut i: usize, pred: impl Fn(char) -> bool) -> usize {
    while i < chars.len() && pred(chars[i]) {
        i += 1;
    }
    i
}

fn radix_digits(c: char) -> Option<(u32, fn(char) -> bool)> {
    fn hex(c: char) -> bool {
        c.is_ascii_hexdigit()
    }
    fn oct(c: char) -> bool {
        c.is_ascii_digit()
    }
    fn bin(c: char) -> bool {
        c == '0' || c == '1'
    }
    match c {
        'x' | 'X' => Some((16, hex)),
        'o' | 'O' => Some((8, oct)),
        'b' | 'B' => Some((2, bin)),
        _ => None,
    }
}

fn scan_number(chars: &[char], start: usize) -> Option<(Token, usize)> {
    let len = chars.len();
    let mut i = start;
    if chars[i] == '-' {
        i += 1;
    }
    if i + 1 < len && chars[i] == '0' {
        if let Some((radix, digit)) = radix_digits(chars[i + 1]) {
            i = eat_while(chars, i + 2, digit);
            let s: String = chars[start..i].iter().collect();
            let body = s.trim_start_matches('-');
            let val = i64::from_str_radix(&body[2..], radix).ok()?;
            let val = if chars[start] == '-' { -val } else { val };
            return Some((Token::Int(val), i));
        }
    }
    i = eat_while(chars, i, |c| c.is_ascii_digit());
    if i < len && chars[i] == '.' {
        i = eat_while(chars, i + 1, |c| c.is_ascii_digit());
        if i < len && matches!(chars[i], 'e' | 'E') {
            let mut j = i + 1;
            if j < len && matches!(chars[j], '+' | '-') {
                j += 1;
            }
            i = eat_while(chars, j, |c| c.is_ascii_digit());
        }
        let s: String = chars[start..i].iter().collect();
        return Some((Token::Float(s.parse().ok()?), i));
    }
    let s: String = chars[start..i].iter().collect();
    // Leading-zero integers are OCTAL in Tcl (`017` = 15); leave them
    // (and `08`-style invalid octals) to the runtime evaluator.
    let digits = s.strip_prefix('-').unwrap_or(&s);
    if digits.len() > 1 && digits.starts_with('0') {
        return None;
    }
    Some((Token::Int(s.parse().ok()?), i))
}

fn scan_var(chars: &[char], mut i: usize, raw_strings: bool) -> Option<(Token, usize)> {
    let len = chars.len();
    if i >= len {
        return None;
    }
    if chars[i] == '{' {
        let open = i;
        let after =
            crate::rd::scan::skip_braced(chars, open, "missing close-brace for variable name")
                .ok()?;
        let name: String = chars[open + 1..after - 1].iter().collect();
        // Reject array refs and nested expressions
        if name.contains('(') || name.contains('[') {
            return None;
        }
        return Some((Token::Var(name), after));
    }
    if !(chars[i].is_ascii_alphabetic() || chars[i] == '_' || chars[i] == ':') {
        return None;
    }
    let start = i;
    // `:` 属名字字符（树走查 parse_var_name 的字符集同款：alnum/_/:
    // ——`$::n`、`$ns::v`、`a:b` 编进 LoadVar）。
    i = eat_while(chars, i, |c| {
        c.is_ascii_alphanumeric() || c == '_' || c == ':'
    });
    if i < len && chars[i] == '(' {
        i = crate::rd::scan::skip_var_index_with_options(chars, i, 0, raw_strings).ok()?;
    }
    Some((Token::Var(chars[start..i].iter().collect()), i))
}

fn tokenize(expr: &str, raw_strings: bool) -> Option<Vec<Token>> {
    let chars: Vec<char> = expr.chars().collect();
    // Byte offset of each char — `[...]` operands rebase into the unit by
    // it, and multi-byte content elsewhere must not skew the spans.
    let mut boff: Vec<usize> = expr.char_indices().map(|(i, _)| i).collect();
    boff.push(expr.len());
    let mut tokens = Vec::new();
    let mut i = 0;
    let len = chars.len();
    let text = |a: usize, b: usize| chars[a..b].iter().collect::<String>();

    while i < len {
        if chars[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // Command substitution: [script] —— 边界律 = rd::scan::
        // skip_bracket_script（G1 1.4 单一规则源）；失败回落树走查芒.
        if chars[i] == '[' {
            let content_char = i + 1;
            let after = crate::rd::scan::skip_bracket_script_with_options(
                chars.as_slice(),
                i,
                0,
                raw_strings,
            )
            .ok()?;
            i = after;
            tokens.push(Token::Cmd(
                text(content_char, after - 1),
                boff[content_char],
            ));
            continue;
        }
        if chars[i] == '$' {
            let (tok, after) = scan_var(&chars, i + 1, raw_strings)?;
            i = after;
            tokens.push(tok);
            continue;
        }
        // Opt-in raw-string literal at a lexeme start.
        if raw_strings && chars[i] == '"' {
            if let Some((hashes, open_len)) = crate::rd::scan::raw_opener_at(chars.as_slice(), i) {
                let after =
                    crate::rd::scan::skip_raw_string(chars.as_slice(), i, hashes, open_len).ok()?;
                let closer_len = if hashes == 0 { 3 } else { hashes + 3 };
                let content = text(i + open_len, after - closer_len);
                i = after;
                tokens.push(Token::Str(content));
                continue;
            }
        }
        // Simple string literal (no substitutions/escapes — complex
        // strings stay on the runtime evaluator).
        if chars[i] == '"' || chars[i] == '{' {
            let open = chars[i];
            let close = if open == '"' { '"' } else { '}' };
            let start = i + 1;
            let mut j = start;
            while j < len && chars[j] != close {
                let c = chars[j];
                let bad = if open == '"' {
                    matches!(c, '$' | '[' | '\\')
                } else {
                    matches!(c, '{' | '\\')
                };
                if bad {
                    return None;
                }
                j += 1;
            }
            if j >= len {
                return None;
            }
            let content = text(start, j);
            i = j + 1;
            tokens.push(Token::Str(content));
            continue;
        }
        let number_start = chars[i].is_ascii_digit()
            || (chars[i] == '-'
                && i + 1 < len
                && chars[i + 1].is_ascii_digit()
                && tokens.last().map_or(true, Token::is_operator));
        if number_start {
            let (tok, after) = scan_number(&chars, i)?;
            i = after;
            tokens.push(tok);
            continue;
        }
        // Multi-char operators (check longest first)
        if i + 1 < len {
            let two = match (chars[i], chars[i + 1]) {
                ('*', '*') => Some(Token::StarStar),
                ('=', '=') => Some(Token::Eq),
                ('!', '=') => Some(Token::Ne),
                ('<', '=') => Some(Token::Le),
                ('>', '=') => Some(Token::Ge),
                ('&', '&') => Some(Token::And),
                ('|', '|') => Some(Token::Or),
                ('<', '<') => Some(Token::Shl),
                ('>', '>') => Some(Token::Shr),
                _ => None,
            };
            if let Some(tok) = two {
                tokens.push(tok);
                i += 2;
                continue;
            }
        }
        // Word operators: eq, ne, in, ni — reject 'in'/'ni' as too complex
        if chars[i].is_ascii_alphabetic() {
            let start = i;
            i = eat_while(&chars, i, |c| c.is_ascii_alphabetic());
            let word = text(start, i);
            match word.as_str() {
                "eq" => tokens.push(Token::StrEq),
                "ne" => tokens.push(Token::StrNe),
                _ => return None,
            }
            continue;
        }
        // Single-char operators
        match chars[i] {
            '+' => tokens.push(Token::Plus),
            '-' => tokens.push(Token::Minus),
            '*' => tokens.push(Token::Star),
            '/' => tokens.push(Token::Slash),
            '%' => tokens.push(Token::Percent),
            '<' => tokens.push(Token::Lt),
            '>' => tokens.push(Token::Gt),
            '!' => tokens.push(Token::Not),
            '&' => tokens.push(Token::BitAnd),
            '|' => tokens.push(Token::BitOr),
            '^' => tokens.push(Token::BitXor),
            '~' => tokens.push(Token::BitNot),
            '(' => tokens.push(Token::LParen),
            ')' => tokens.push(Token::RParen),
            _ => return None,
        }
        i += 1;
    }
    Some(tokens)
}

// ---------------------------------------------------------------------------
// Code generator (recursive descent, same precedence as Tcl expr)
// ---------------------------------------------------------------------------

struct ExprCodegen<'a> {
    sink: &'a mut dyn ExprSink,
    tokens: &'a [Token],
    pos: usize,
    line: u32,
    expr_base: Option<u32>,
    /// Levels of recursive descent open (see [`EXPR_NEST_LIMIT`]).
    nest: u32,
}

type CResult = Result<(), ()>;

/// Left-associative binary precedence level: parse the next tighter level,
/// then repeat `op next-level` emitting the matching VM op.  One invocation
/// per precedence row keeps every level's grammar visible on one line.
macro_rules! parse_infix {
    ($name:ident, $next:ident $(, $tok:ident => $op:ident)* $(,)?) => {
        fn $name(&mut self) -> CResult {
            self.$next()?;
            loop {
                let op = match self.peek() {
                    $( Some(Token::$tok) => OpCode::$op, )*
                    _ => break,
                };
                self.pos += 1;
                self.$next()?;
                self.sink.emit(op, self.line);
            }
            Ok(())
        }
    };
}

/// Recursive-descent nesting an expression may have: parenthesized
/// subexpressions, unary operators, `**` operands, function arguments.
/// Each level is native recursion in both parsers — about 14 frames and
/// 2KB of stack per paren at run time — so it has to be bounded: `expr`
/// with 4,000 nested parens or 50,000 unary minus signs ran the stack out
/// (tclsh's parser keeps a node stack and takes any depth). 250 leaves
/// two orders of magnitude over real code and fits a 1MB wasm stack.
/// Past it the compiler leaves the expression to the run-time evaluator,
/// which reports the depth there — at call time, like any other
/// expression error.
pub const EXPR_NEST_LIMIT: u32 = 250;

impl<'a> ExprCodegen<'a> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn advance(&mut self) -> Option<&Token> {
        let t = self.tokens.get(self.pos);
        if t.is_some() {
            self.pos += 1;
        }
        t
    }

    fn match_tok(&mut self, tok: &Token) -> bool {
        if self.peek() == Some(tok) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    /// Run `f` one nesting level deeper; past [`EXPR_NEST_LIMIT`] the
    /// expression is not compiled (`Err(())`, the caller's fallback
    /// signal). The level is left again however `f` returns.
    fn nested(&mut self, f: impl FnOnce(&mut Self) -> CResult) -> CResult {
        self.nest += 1;
        if self.nest > EXPR_NEST_LIMIT {
            self.nest -= 1;
            return Err(());
        }
        let r = f(self);
        self.nest -= 1;
        r
    }

    // -- Precedence levels (lowest to highest) --

    // Bitwise OR `|`
    parse_infix!(parse_bitor, parse_bitxor, BitOr => BitOr);
    // Bitwise XOR `^`
    parse_infix!(parse_bitxor, parse_bitand, BitXor => BitXor);
    // Bitwise AND `&`
    parse_infix!(parse_bitand, parse_equality, BitAnd => BitAnd);
    // Equality: `==`, `!=`, `eq`, `ne`
    parse_infix!(
        parse_equality,
        parse_relational,
        Eq => Eq,
        Ne => Ne,
        StrEq => StrEq,
        StrNe => StrNe
    );
    // Relational: `<`, `>`, `<=`, `>=`
    parse_infix!(
        parse_relational,
        parse_shift,
        Lt => Lt,
        Gt => Gt,
        Le => Le,
        Ge => Ge
    );
    // Shift: `<<`, `>>`
    parse_infix!(parse_shift, parse_add, Shl => Shl, Shr => Shr);
    // Additive: `+`, `-`
    parse_infix!(parse_add, parse_mul, Plus => Add, Minus => Sub);
    // Multiplicative: `*`, `/`, `%`
    parse_infix!(
        parse_mul,
        parse_power,
        Star => Mul,
        Slash => Div,
        Percent => Mod
    );

    /// Power: `**` (right-associative)
    fn parse_power(&mut self) -> CResult {
        self.parse_unary()?;
        if self.match_tok(&Token::StarStar) {
            self.nested(|p| p.parse_power())?; // right-associative
            self.sink.emit(OpCode::Pow, self.line);
        }
        Ok(())
    }

    /// Unary: `-`, `+`, `!`, `~`
    fn parse_unary(&mut self) -> CResult {
        if self.match_tok(&Token::Minus) {
            self.nested(|p| p.parse_unary())?;
            self.sink.emit(OpCode::Neg, self.line);
            Ok(())
        } else if self.match_tok(&Token::Plus) {
            // tclsh's unary plus FORCES numeric interpretation
            // (execute-7.26: `+ $x` on a hex string yields decimal) — a
            // passthrough would return the raw string.  No plus op exists
            // in the ISA: fall back to the runtime evaluator.
            Err(())
        } else if self.match_tok(&Token::Not) {
            self.nested(|p| p.parse_unary())?;
            self.sink.emit(OpCode::Not, self.line);
            Ok(())
        } else if self.match_tok(&Token::BitNot) {
            self.nested(|p| p.parse_unary())?;
            self.sink.emit(OpCode::BitNot, self.line);
            Ok(())
        } else {
            self.parse_primary()
        }
    }

    /// Primary: integer, float, variable, `(expr)`
    fn parse_primary(&mut self) -> CResult {
        match self.advance() {
            Some(Token::Int(n)) => {
                let n = *n;
                self.sink.emit(OpCode::PushInt(n), self.line);
                Ok(())
            }
            Some(Token::Float(n)) => {
                let n = *n;
                self.sink.emit(OpCode::PushFloat(n), self.line);
                Ok(())
            }
            Some(Token::Var(name)) => {
                let name = name.clone();
                self.sink.var_read(&name, self.line);
                Ok(())
            }
            Some(Token::Str(s)) => {
                let s = s.clone();
                if s.is_empty() {
                    self.sink.emit(OpCode::PushEmpty, self.line);
                } else {
                    let idx = self.sink.add_const(&s);
                    if idx > u16::MAX as u32 {
                        return Err(());
                    }
                    self.sink.emit(OpCode::PushConst(idx as u16), self.line);
                }
                Ok(())
            }
            Some(Token::LParen) => {
                self.nested(|p| p.parse_bitor())?;
                if !self.match_tok(&Token::RParen) {
                    return Err(());
                }
                Ok(())
            }
            Some(Token::Cmd(script, off)) => {
                let (script, off) = (script.clone(), *off);
                match self.expr_base {
                    // Verbatim-braced word: the bracket content's absolute
                    // start is known, so inline it exactly like a whole-word
                    // bracket (ExprMark … SubEnd region in the unit).
                    Some(base) => {
                        if !self.sink.emit_sub(&script, base + off as u32, self.line) {
                            return Err(());
                        }
                    }
                    // No locatable span — the whole expression stays on the
                    // runtime evaluator, which owns the nested-eval framing.
                    None => return Err(()),
                }
                Ok(())
            }
            _ => Err(()),
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn compile_expr(expr: &str) -> Option<Vec<OpCode>> {
        let mut bc = ByteCode::new();
        try_compile_expr(&mut bc, expr, 1, None).then(|| bc.ops().to_vec())
    }

    fn compile_expr_with_peephole(expr: &str) -> Option<Vec<OpCode>> {
        let mut bc = ByteCode::new();
        if try_compile_expr(&mut bc, expr, 1, None) {
            bc.peephole();
            Some(bc.ops().to_vec())
        } else {
            None
        }
    }

    fn has(ops: &[OpCode], want: &str) -> bool {
        ops.iter().any(|o| o.to_string().starts_with(want))
    }

    #[test]
    fn inline_op_matrix() {
        for line in include_str!("data/expr_inline_ops.tsv").lines() {
            let mut cols = line.split('\t');
            let expr = cols.next().unwrap();
            let ops = compile_expr(expr).unwrap();
            for want in cols {
                assert!(has(&ops, want), "{expr}: missing {want}");
            }
        }
    }

    #[test]
    fn fallback_gates() {
        for expr in include_str!("data/expr_fallback.txt").lines() {
            assert!(compile_expr(expr).is_none(), "{expr}");
        }
        assert!(compile_expr("$s eq $t").is_some());
        assert!(has(&compile_expr("$i >= 0").unwrap(), "GE"));
    }

    #[test]
    fn peephole_folds() {
        for (expr, want) in [
            ("2 + 3", vec![OpCode::PushInt(5)]),
            ("6 * 7", vec![OpCode::PushInt(42)]),
            ("10 > 7", vec![OpCode::PushTrue]),
            ("3 > 5", vec![OpCode::PushFalse]),
            ("(2 + 3) * 4", vec![OpCode::PushInt(20)]),
            ("0xFF & 0x0F", vec![OpCode::PushInt(15)]),
            ("7 / 2", vec![OpCode::PushInt(3)]),
            ("7 % 2", vec![OpCode::PushInt(1)]),
        ] {
            assert_eq!(compile_expr_with_peephole(expr).unwrap(), want, "{expr}");
        }
        assert!(!has(&compile_expr_with_peephole("2 + 3").unwrap(), "NOP"));
    }

    #[test]
    fn peephole_preserves_exact_semantics() {
        let ops = compile_expr_with_peephole("!!$x").unwrap();
        assert!(has(&ops, "LOAD_VAR"));
        assert_eq!(
            ops.iter().filter(|o| matches!(o, OpCode::Not)).count(),
            2,
            "{ops:?}"
        );
        assert!(has(
            &compile_expr_with_peephole("9223372036854775807 + 1").unwrap(),
            "ADD"
        ));
        let ops = compile_expr_with_peephole("0 - 9223372036854775807 - 2").unwrap();
        assert!(ops.iter().filter(|o| matches!(o, OpCode::Sub)).count() >= 1);
        assert!(has(&compile_expr_with_peephole("-7 / 2").unwrap(), "DIV"));
        assert!(has(&compile_expr_with_peephole("-7 % 2").unwrap(), "MOD"));
        for (expr, op) in [("1 << -1", b'<'), ("1 >> -1", b'>')] {
            let ops = compile_expr_with_peephole(expr).unwrap();
            let ch = u16::from(op);
            assert!(ops
                .iter()
                .any(|o| matches!(o, OpCode::ExprFoldError(c, _, _) if *c == ch)));
        }
    }
}
