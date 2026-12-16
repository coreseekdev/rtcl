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

fn tokenize(expr: &str, raw_strings: bool) -> Option<Vec<Token>> {
    let chars: Vec<char> = expr.chars().collect();
    // Byte offset of each char — `[...]` operands rebase into the unit by
    // it, and multi-byte content elsewhere must not skew the spans.
    let mut boff: Vec<usize> = Vec::with_capacity(chars.len() + 1);
    let mut b = 0usize;
    for &c in &chars {
        boff.push(b);
        b += c.len_utf8();
    }
    boff.push(b);
    let mut tokens = Vec::new();
    let mut i = 0;
    let len = chars.len();

    while i < len {
        // Skip whitespace
        if chars[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }

        // Command substitution: [script] —— 边界律 = rd::scan::
        // skip_bracket_script（G1 1.4 单一规则源：注释/词首/$ 下标吞
        // `]`；原盲计深度与运行期 collect 分叉）。原语失败（未闭/词区
        // 未闭）→ None 回落树走查（其预检/求值已是 oracle 律）.
        if chars[i] == '[' {
            let content_char = i + 1;
            let after = match crate::rd::scan::skip_bracket_script_with_options(
                chars.as_slice(),
                i,
                0,
                raw_strings,
            ) {
                Ok(after) => after,
                Err(_) => return None, // 回落树走查
            };
            let script: String = chars[content_char..after - 1].iter().collect();
            i = after;
            tokens.push(Token::Cmd(script, boff[content_char]));
            continue;
        }

        // Variable reference: $name or ${name}
        if chars[i] == '$' {
            i += 1;
            if i >= len {
                return None;
            }
            if chars[i] == '{' {
                // ${name} —— 配对律 = rd::scan::skip_braced（深度配对 +
                // 反斜杠跳字）；失败 → None 回落树走查.
                let open = i;
                let after = match crate::rd::scan::skip_braced(
                    chars.as_slice(),
                    open,
                    "missing close-brace for variable name",
                ) {
                    Ok(after) => after,
                    Err(_) => return None,
                };
                let name: String = chars[open + 1..after - 1].iter().collect();
                i = after;
                // Reject array refs and nested expressions
                if name.contains('(') || name.contains('[') {
                    return None;
                }
                tokens.push(Token::Var(name));
            } else if chars[i].is_ascii_alphabetic() || chars[i] == '_' || chars[i] == ':' {
                let start = i;
                // `:` 属名字字符（树走查 parse_var_name 的字符集同款：
                // alnum/_/:——`$::n`、`$ns::v`、`a:b` 编进 LoadVar，条件
                // 不再整段回落 EvalExpr 每迭代重解析）。接收面是树字符
                // 集的子集（树收 Unicode alnum），LoadVar 的执行与树走
                // 查同一 eval_var_ref——值与错误同源。
                while i < len
                    && (chars[i].is_ascii_alphanumeric() || chars[i] == '_' || chars[i] == ':')
                {
                    i += 1;
                }
                // $name(index)：数组元素读——括号内原文（可含 $k/[..] 嵌套）
                // 作为名字的一部分发射；LoadVar 的执行（eval_var_ref）做
                // 下标替换。边界 = rd::scan::skip_var_index（9.1 文法：
                // 首个 `)` 终止、`(`/引号/花括号硬解析错——后者回落树走
                // 查按 oracle 报错）；未闭合同样回落.
                if i < len && chars[i] == '(' {
                    let paren = i;
                    match crate::rd::scan::skip_var_index_with_options(
                        chars.as_slice(),
                        paren,
                        0,
                        raw_strings,
                    ) {
                        Ok(after) => i = after,
                        Err(_) => return None, // 回落树走查
                    }
                }
                let name: String = chars[start..i].iter().collect();
                tokens.push(Token::Var(name));
            } else {
                return None; // unsupported $ usage
            }
            continue;
        }

        // Opt-in raw-string literal at a lexeme start.
        if raw_strings && chars[i] == '"' {
            if let Some((hashes, open_len)) = crate::rd::scan::raw_opener_at(chars.as_slice(), i) {
                let after =
                    match crate::rd::scan::skip_raw_string(chars.as_slice(), i, hashes, open_len) {
                        Ok(after) => after,
                        Err(_) => return None,
                    };
                let closer_len = if hashes == 0 { 3 } else { hashes + 3 };
                let content: String = chars[i + open_len..after - closer_len].iter().collect();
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
            let mut ok = true;
            while j < len && chars[j] != close {
                let c = chars[j];
                if open == '"' {
                    if c == '$' || c == '[' || c == '\\' {
                        ok = false;
                        break;
                    }
                } else if c == '{' || c == '\\' {
                    ok = false;
                    break;
                }
                j += 1;
            }
            if !ok || j >= len {
                return None;
            }
            let content: String = chars[start..j].iter().collect();
            i = j + 1;
            tokens.push(Token::Str(content));
            continue;
        }

        // Number (integer or float)
        if chars[i].is_ascii_digit()
            || (chars[i] == '-'
                && i + 1 < len
                && chars[i + 1].is_ascii_digit()
                && (tokens.is_empty()
                    || matches!(
                        tokens.last(),
                        Some(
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
                    )))
        {
            let start = i;
            if chars[i] == '-' {
                i += 1;
            }
            // Handle 0x hex, 0o octal, 0b binary
            if i < len && chars[i] == '0' && i + 1 < len {
                match chars[i + 1] {
                    'x' | 'X' => {
                        i += 2;
                        while i < len && chars[i].is_ascii_hexdigit() {
                            i += 1;
                        }
                        let s: String = chars[start..i].iter().collect();
                        let val = i64::from_str_radix(
                            s.trim_start_matches('-')
                                .trim_start_matches("0x")
                                .trim_start_matches("0X"),
                            16,
                        )
                        .ok()?;
                        let val = if chars[start] == '-' { -val } else { val };
                        tokens.push(Token::Int(val));
                        continue;
                    }
                    'o' | 'O' => {
                        i += 2;
                        while i < len && chars[i].is_ascii_digit() {
                            i += 1;
                        }
                        let s: String = chars[start..i].iter().collect();
                        let val = i64::from_str_radix(
                            s.trim_start_matches('-')
                                .trim_start_matches("0o")
                                .trim_start_matches("0O"),
                            8,
                        )
                        .ok()?;
                        let val = if chars[start] == '-' { -val } else { val };
                        tokens.push(Token::Int(val));
                        continue;
                    }
                    'b' | 'B' => {
                        i += 2;
                        while i < len && (chars[i] == '0' || chars[i] == '1') {
                            i += 1;
                        }
                        let s: String = chars[start..i].iter().collect();
                        let val = i64::from_str_radix(
                            s.trim_start_matches('-')
                                .trim_start_matches("0b")
                                .trim_start_matches("0B"),
                            2,
                        )
                        .ok()?;
                        let val = if chars[start] == '-' { -val } else { val };
                        tokens.push(Token::Int(val));
                        continue;
                    }
                    _ => {}
                }
            }
            while i < len && chars[i].is_ascii_digit() {
                i += 1;
            }
            // Check for float
            if i < len && chars[i] == '.' {
                i += 1;
                while i < len && chars[i].is_ascii_digit() {
                    i += 1;
                }
                // Scientific notation
                if i < len && (chars[i] == 'e' || chars[i] == 'E') {
                    i += 1;
                    if i < len && (chars[i] == '+' || chars[i] == '-') {
                        i += 1;
                    }
                    while i < len && chars[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                let s: String = chars[start..i].iter().collect();
                let val: f64 = s.parse().ok()?;
                tokens.push(Token::Float(val));
            } else {
                let s: String = chars[start..i].iter().collect();
                // Leading-zero integers are OCTAL in Tcl (`017` = 15);
                // a decimal parse would silently change the value.  Leave
                // them (and `08`-style invalid octals, whose exact error
                // text matters) to the runtime evaluator.
                let digits = s.strip_prefix('-').unwrap_or(&s);
                if digits.len() > 1 && digits.starts_with('0') {
                    return None;
                }
                let val: i64 = s.parse().ok()?;
                tokens.push(Token::Int(val));
            }
            continue;
        }

        // Multi-char operators (check longest first)
        if i + 1 < len {
            let two: String = chars[i..i + 2].iter().collect();
            match two.as_str() {
                "**" => {
                    tokens.push(Token::StarStar);
                    i += 2;
                    continue;
                }
                "==" => {
                    tokens.push(Token::Eq);
                    i += 2;
                    continue;
                }
                "!=" => {
                    tokens.push(Token::Ne);
                    i += 2;
                    continue;
                }
                "<=" => {
                    tokens.push(Token::Le);
                    i += 2;
                    continue;
                }
                ">=" => {
                    tokens.push(Token::Ge);
                    i += 2;
                    continue;
                }
                "&&" => {
                    tokens.push(Token::And);
                    i += 2;
                    continue;
                }
                "||" => {
                    tokens.push(Token::Or);
                    i += 2;
                    continue;
                }
                "<<" => {
                    tokens.push(Token::Shl);
                    i += 2;
                    continue;
                }
                ">>" => {
                    tokens.push(Token::Shr);
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }

        // Word operators: eq, ne, in, ni — reject 'in'/'ni' as too complex
        if chars[i].is_ascii_alphabetic() {
            let start = i;
            while i < len && chars[i].is_ascii_alphabetic() {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            match word.as_str() {
                "eq" => {
                    tokens.push(Token::StrEq);
                    continue;
                }
                "ne" => {
                    tokens.push(Token::StrNe);
                    continue;
                }
                // Boolean keywords, function calls, "in"/"ni", etc — bail
                // out.  `expr true` must evaluate to the STRING "true"
                // (the runtime evaluator preserves it; an Int(1) token
                // would render "1").
                _ => return None,
            }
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
            // Anything else (strings, brackets, quotes) — bail out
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

    /// Bitwise OR `|`
    fn parse_bitor(&mut self) -> CResult {
        self.parse_bitxor()?;
        while self.match_tok(&Token::BitOr) {
            self.parse_bitxor()?;
            self.sink.emit(OpCode::BitOr, self.line);
        }
        Ok(())
    }

    /// Bitwise XOR `^`
    fn parse_bitxor(&mut self) -> CResult {
        self.parse_bitand()?;
        while self.match_tok(&Token::BitXor) {
            self.parse_bitand()?;
            self.sink.emit(OpCode::BitXor, self.line);
        }
        Ok(())
    }

    /// Bitwise AND `&`
    fn parse_bitand(&mut self) -> CResult {
        self.parse_equality()?;
        while self.match_tok(&Token::BitAnd) {
            self.parse_equality()?;
            self.sink.emit(OpCode::BitAnd, self.line);
        }
        Ok(())
    }

    /// Equality: `==`, `!=`, `eq`, `ne`
    fn parse_equality(&mut self) -> CResult {
        self.parse_relational()?;
        loop {
            if self.match_tok(&Token::Eq) {
                self.parse_relational()?;
                self.sink.emit(OpCode::Eq, self.line);
            } else if self.match_tok(&Token::Ne) {
                self.parse_relational()?;
                self.sink.emit(OpCode::Ne, self.line);
            } else if self.match_tok(&Token::StrEq) {
                self.parse_relational()?;
                self.sink.emit(OpCode::StrEq, self.line);
            } else if self.match_tok(&Token::StrNe) {
                self.parse_relational()?;
                self.sink.emit(OpCode::StrNe, self.line);
            } else {
                break;
            }
        }
        Ok(())
    }

    /// Relational: `<`, `>`, `<=`, `>=`
    fn parse_relational(&mut self) -> CResult {
        self.parse_shift()?;
        loop {
            if self.match_tok(&Token::Lt) {
                self.parse_shift()?;
                self.sink.emit(OpCode::Lt, self.line);
            } else if self.match_tok(&Token::Gt) {
                self.parse_shift()?;
                self.sink.emit(OpCode::Gt, self.line);
            } else if self.match_tok(&Token::Le) {
                self.parse_shift()?;
                self.sink.emit(OpCode::Le, self.line);
            } else if self.match_tok(&Token::Ge) {
                self.parse_shift()?;
                self.sink.emit(OpCode::Ge, self.line);
            } else {
                break;
            }
        }
        Ok(())
    }

    /// Shift: `<<`, `>>`
    fn parse_shift(&mut self) -> CResult {
        self.parse_add()?;
        loop {
            if self.match_tok(&Token::Shl) {
                self.parse_add()?;
                self.sink.emit(OpCode::Shl, self.line);
            } else if self.match_tok(&Token::Shr) {
                self.parse_add()?;
                self.sink.emit(OpCode::Shr, self.line);
            } else {
                break;
            }
        }
        Ok(())
    }

    /// Additive: `+`, `-`
    fn parse_add(&mut self) -> CResult {
        self.parse_mul()?;
        loop {
            if self.match_tok(&Token::Plus) {
                self.parse_mul()?;
                self.sink.emit(OpCode::Add, self.line);
            } else if self.match_tok(&Token::Minus) {
                self.parse_mul()?;
                self.sink.emit(OpCode::Sub, self.line);
            } else {
                break;
            }
        }
        Ok(())
    }

    /// Multiplicative: `*`, `/`, `%`
    fn parse_mul(&mut self) -> CResult {
        self.parse_power()?;
        loop {
            if self.match_tok(&Token::Star) {
                self.parse_power()?;
                self.sink.emit(OpCode::Mul, self.line);
            } else if self.match_tok(&Token::Slash) {
                self.parse_power()?;
                self.sink.emit(OpCode::Div, self.line);
            } else if self.match_tok(&Token::Percent) {
                self.parse_power()?;
                self.sink.emit(OpCode::Mod, self.line);
            } else {
                break;
            }
        }
        Ok(())
    }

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
        if try_compile_expr(&mut bc, expr, 1, None) {
            Some(bc.ops().to_vec())
        } else {
            None
        }
    }

    #[test]
    fn simple_comparison() {
        let ops = compile_expr("$x > 0").unwrap();
        assert!(ops.iter().any(|o| matches!(o, OpCode::LoadVar(_))));
        assert!(ops.iter().any(|o| matches!(o, OpCode::PushInt(0))));
        assert!(ops.iter().any(|o| matches!(o, OpCode::Gt)));
    }

    #[test]
    fn simple_less_than() {
        let ops = compile_expr("$i < 10").unwrap();
        assert!(ops.iter().any(|o| matches!(o, OpCode::LoadVar(_))));
        assert!(ops.iter().any(|o| matches!(o, OpCode::PushInt(10))));
        assert!(ops.iter().any(|o| matches!(o, OpCode::Lt)));
    }

    #[test]
    fn equality() {
        let ops = compile_expr("$x == 1").unwrap();
        assert!(ops.iter().any(|o| matches!(o, OpCode::Eq)));
    }

    #[test]
    fn logical_and_not_compiled() {
        // && / || stay uncompiled: their Tcl result is a normalized 1/0
        // (not the selected operand) and their internal jumps would break
        // the executor's body-entry tracking.
        assert!(compile_expr("$x > 0 && $y < 10").is_none());
        assert!(compile_expr("$x || $y").is_none());
    }

    #[test]
    fn unary_not() {
        let ops = compile_expr("!$done").unwrap();
        assert!(ops.iter().any(|o| matches!(o, OpCode::LoadVar(_))));
        assert!(ops.iter().any(|o| matches!(o, OpCode::Not)));
    }

    #[test]
    fn arithmetic() {
        let ops = compile_expr("$x + 1").unwrap();
        assert!(ops.iter().any(|o| matches!(o, OpCode::Add)));
    }

    #[test]
    fn string_eq() {
        let ops = compile_expr("$x eq $y").unwrap();
        assert!(ops.iter().any(|o| matches!(o, OpCode::StrEq)));
    }

    #[test]
    fn constant_expr() {
        let ops = compile_expr("2 > 3").unwrap();
        assert!(ops.iter().any(|o| matches!(o, OpCode::PushInt(2))));
        assert!(ops.iter().any(|o| matches!(o, OpCode::PushInt(3))));
        assert!(ops.iter().any(|o| matches!(o, OpCode::Gt)));
    }

    #[test]
    fn single_constant() {
        // Bare operands stay on the runtime evaluator: tclsh converts a
        // numeric-looking string (`expr {$a}` with $a = "0o00123" → 83,
        // compExpr-1.4), which the passthrough push would not do.
        assert!(compile_expr("1").is_none());
        assert!(compile_expr("$x").is_none());
    }

    #[test]
    fn parenthesized() {
        let ops = compile_expr("($x + 1) * 2").unwrap();
        assert!(ops.iter().any(|o| matches!(o, OpCode::Add)));
        assert!(ops.iter().any(|o| matches!(o, OpCode::Mul)));
    }

    #[test]
    fn rejects_command_sub() {
        assert!(compile_expr("[expr 1+1]").is_none());
    }

    #[test]
    fn rejects_string_literal() {
        assert!(compile_expr("\"hello world\"").is_none());
    }

    #[test]
    fn rejects_function_call() {
        assert!(compile_expr("abs($x)").is_none());
    }

    #[test]
    fn rejects_ternary() {
        assert!(compile_expr("$x ? 1 : 0").is_none());
    }

    #[test]
    fn hex_literal() {
        let ops = compile_expr("$x == 0xFF").unwrap();
        assert!(ops.iter().any(|o| matches!(o, OpCode::PushInt(255))));
    }

    #[test]
    fn braced_var() {
        let ops = compile_expr("${count} > 0").unwrap();
        assert!(ops.iter().any(|o| matches!(o, OpCode::LoadVar(_))));
        assert!(ops.iter().any(|o| matches!(o, OpCode::Gt)));
    }

    #[test]
    fn boolean_keywords() {
        // `expr true` must keep evaluating to the string "true" — the
        // compiled path has no boolean tokens (an Int(1) would render
        // "1"), so the expression falls back to the runtime evaluator.
        assert!(compile_expr("true").is_none());
        assert!(compile_expr("false").is_none());
    }

    #[test]
    fn strcmp_with_numeric_literal_not_compiled() {
        // eq/ne compare operands as written: `01 eq 1` is "01" vs "1"
        // (0), but tokenization normalized 01 → Int(1) ("1" vs "1" → 1).
        // The whole expression stays on the runtime evaluator.
        assert!(compile_expr("01 eq 1").is_none());
        assert!(compile_expr("01eq1").is_none());
        assert!(compile_expr("$x eq 02").is_none());
        // String/var-only eq stays compiled.
        // (string literals aren't tokenized at all — var/var eq compiles)
        assert!(compile_expr("$s eq $t").is_some());
    }

    #[test]
    fn leading_zero_int_not_compiled() {
        // Leading-zero integers are octal in Tcl (`017` = 15); a decimal
        // parse would silently change the value, and invalid octals
        // (`08`) must keep the runtime evaluator's exact error text.
        assert!(compile_expr("017 + $x").is_none());
        assert!(compile_expr("-017 + $x").is_none());
        assert!(compile_expr("08 + 2").is_none());
        // Plain `0` and normal decimals still compile.
        let ops = compile_expr("0 + $x").unwrap();
        assert!(ops.iter().any(|o| matches!(o, OpCode::PushInt(0))));
    }

    #[test]
    fn power_operator() {
        let ops = compile_expr("$x ** 2").unwrap();
        assert!(ops.iter().any(|o| matches!(o, OpCode::Pow)));
    }

    #[test]
    fn bitwise_ops() {
        let ops = compile_expr("$x & 0xFF").unwrap();
        assert!(ops.iter().any(|o| matches!(o, OpCode::BitAnd)));
    }

    #[test]
    fn complex_expr() {
        // `||` is not compiled, but the bare comparison still is.
        assert!(compile_expr("$i >= 0 || $i < $n").is_none());
        let ops = compile_expr("$i >= 0").unwrap();
        assert!(ops.iter().any(|o| matches!(o, OpCode::Ge)));
    }

    #[test]
    fn float_literal() {
        let ops = compile_expr("$x > 1.5").unwrap();
        assert!(ops.iter().any(|o| matches!(o, OpCode::PushFloat(_))));
        assert!(ops.iter().any(|o| matches!(o, OpCode::Gt)));
    }

    #[test]
    fn float_arithmetic() {
        let ops = compile_expr("$x + 2.5").unwrap();
        assert!(ops.iter().any(|o| matches!(o, OpCode::PushFloat(_))));
        assert!(ops.iter().any(|o| matches!(o, OpCode::Add)));
    }

    // -- Constant folding tests (applied via ByteCode::peephole()) --

    fn compile_expr_with_peephole(expr: &str) -> Option<Vec<OpCode>> {
        let mut bc = ByteCode::new();
        if try_compile_expr(&mut bc, expr, 1, None) {
            bc.peephole();
            Some(bc.ops().to_vec())
        } else {
            None
        }
    }

    #[test]
    fn fold_add() {
        let ops = compile_expr_with_peephole("2 + 3").unwrap();
        assert_eq!(ops, vec![OpCode::PushInt(5)]);
    }

    #[test]
    fn fold_mul() {
        let ops = compile_expr_with_peephole("6 * 7").unwrap();
        assert_eq!(ops, vec![OpCode::PushInt(42)]);
    }

    #[test]
    fn fold_comparison_true() {
        let ops = compile_expr_with_peephole("10 > 5").unwrap();
        assert_eq!(ops, vec![OpCode::PushTrue]);
    }

    #[test]
    fn fold_comparison_false() {
        let ops = compile_expr_with_peephole("3 > 5").unwrap();
        assert_eq!(ops, vec![OpCode::PushFalse]);
    }

    #[test]
    fn fold_chain() {
        // (2 + 3) * 4 → should fold to PushInt(5) * PushInt(4) → PushInt(20)
        let ops = compile_expr_with_peephole("(2 + 3) * 4").unwrap();
        assert_eq!(ops, vec![OpCode::PushInt(20)]);
    }

    #[test]
    fn fold_bitwise() {
        let ops = compile_expr_with_peephole("0xFF & 0x0F").unwrap();
        assert_eq!(ops, vec![OpCode::PushInt(15)]);
    }

    #[test]
    fn nop_stripping() {
        // After peephole, no Nop should remain
        let ops = compile_expr_with_peephole("2 + 3").unwrap();
        assert!(!ops.iter().any(|o| matches!(o, OpCode::Nop)));
    }

    #[test]
    fn double_negation_preserved() {
        // 9.1 oracle：!!5 = 1（数值取反逐个生效）——Not+Not **不消除**
        // （旧恒等折叠对非 0/1 操作数错误，2026-12-04 退役）。
        let ops = compile_expr_with_peephole("!!$x").unwrap();
        assert!(ops.iter().any(|o| matches!(o, OpCode::LoadVar(_))));
        let nots = ops.iter().filter(|o| matches!(o, OpCode::Not)).count();
        assert_eq!(nots, 2, "both Not ops must survive: {ops:?}");
    }

    // -- Folding only when exact: Tcl widens i64 overflow to bignum,
    //    floors / and %, errors on negative shifts.  Those expressions
    //    must stay UNFOLDED so runtime expr_ops computes the semantics.

    #[test]
    fn no_fold_on_overflow() {
        // i64::MAX + 1 widens to a bignum at runtime — must not wrap-fold
        let ops = compile_expr_with_peephole("9223372036854775807 + 1").unwrap();
        assert!(ops.iter().any(|o| matches!(o, OpCode::Add)));
        let ops = compile_expr_with_peephole("0 - 9223372036854775807 - 2").unwrap();
        assert!(ops.iter().filter(|o| matches!(o, OpCode::Sub)).count() >= 1);
    }

    #[test]
    fn no_fold_negative_div_mod() {
        // Floor division: -7/2 is -4 (not Rust's truncating -3)
        let ops = compile_expr_with_peephole("-7 / 2").unwrap();
        assert!(ops.iter().any(|o| matches!(o, OpCode::Div)));
        // Mod sign follows the dividend
        let ops = compile_expr_with_peephole("-7 % 2").unwrap();
        assert!(ops.iter().any(|o| matches!(o, OpCode::Mod)));
    }

    #[test]
    fn no_fold_negative_shift() {
        // Negative shift counts error at runtime — must not mask-fold.
        // C16：负移位窗口由折叠错误 op 承载（错误原样延迟到运行期，
        // invoked-from-within 帧），不产生值折叠。
        let ops = compile_expr_with_peephole("1 << -1").unwrap();
        assert!(ops
            .iter()
            .any(|o| matches!(o, OpCode::ExprFoldError(c, _, _) if *c == u16::from(b'<'))));
        let ops = compile_expr_with_peephole("1 >> -1").unwrap();
        assert!(ops
            .iter()
            .any(|o| matches!(o, OpCode::ExprFoldError(c, _, _) if *c == u16::from(b'>'))));
    }

    #[test]
    fn fold_positive_div_mod() {
        // a≥0, b>0: floor == trunc, fold applies
        let ops = compile_expr_with_peephole("7 / 2").unwrap();
        assert_eq!(ops, vec![OpCode::PushInt(3)]);
        let ops = compile_expr_with_peephole("7 % 2").unwrap();
        assert_eq!(ops, vec![OpCode::PushInt(1)]);
    }
}
