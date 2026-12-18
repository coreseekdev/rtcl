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
    let Some(tokens) = tokenize(expr, raw_strings) else {
        return false;
    };
    let mut flags = [false; 4];
    for t in &tokens {
        match t {
            Token::Int(_, _) | Token::BigInt(_) | Token::Float(_, _) => flags[0] = true,
            Token::StrEq | Token::StrNe => flags[1] = true,
            Token::Str(_) => flags[2] = true,
            Token::Var(_) | Token::Cmd(_, _) => flags[3] = true,
            Token::InterpStr(parts) => {
                for p in parts {
                    match p {
                        StrPart::Lit(s) if s.is_empty() => {}
                        StrPart::Lit(_) => flags[2] = true,
                        StrPart::Var(_) | StrPart::Cmd(_, _) => flags[3] = true,
                    }
                }
            }
            _ => {}
        }
    }
    // `eq`/`ne` with numeric literals, single-token operands, and
    // all-constant string expressions stay on the runtime evaluator.
    let single_value = tokens.len() == 1
        && match &tokens[0] {
            Token::InterpStr(_)
            | Token::Str(_)
            | Token::Int(_, _)
            | Token::BigInt(_)
            | Token::Float(_, _)
            | Token::Var(_)
            | Token::Cmd(_, _) => true,
            Token::Ident(name) => {
                is_bool_word(name)
                    || matches!(
                        name.to_ascii_lowercase().as_str(),
                        "nan" | "inf" | "infinity"
                    )
            }
            _ => false,
        };
    if tokens.len() == 1 && !single_value {
        return false;
    }
    let mut parser = ExprCodegen {
        sink,
        tokens: &tokens,
        pos: 0,
        line,
        expr_base,
        nest: 0,
        raw_numeric: flags[1],
    };
    if parser.parse_ternary().is_err() {
        return false;
    }
    // Must have consumed all tokens
    parser.pos == parser.tokens.len()
}

/// Whether the expression contains no runtime events (variables, command
/// substitutions, or function calls) — every operand is a compile-time
/// literal. Used by the compiler for fold-error frame classification.
pub fn expr_is_constant(expr: &str, raw_strings: bool) -> bool {
    let Some(tokens) = tokenize(expr, raw_strings) else {
        return false;
    };
    tokens_are_constant(&tokens)
}

fn tokens_are_constant(tokens: &[Token]) -> bool {
    for (idx, t) in tokens.iter().enumerate() {
        match t {
            Token::Var(_) | Token::Cmd(_, _) => return false,
            Token::InterpStr(parts) => {
                for p in parts {
                    match p {
                        StrPart::Lit(_) => {}
                        StrPart::Var(_) | StrPart::Cmd(_, _) => return false,
                    }
                }
            }
            Token::Ident(name) => {
                let call = matches!(tokens.get(idx + 1), Some(Token::LParen));
                if call {
                    return false;
                }
                let low = name.to_ascii_lowercase();
                if !is_bool_word(name)
                    && !matches!(low.as_str(), "nan" | "inf" | "infinity")
                {
                    return false;
                }
            }
            _ => {}
        }
    }
    true
}

// ---------------------------------------------------------------------------
// Tokenizer
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum StrPart {
    Lit(String),
    Var(String),
    Cmd(String, usize),
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Int(i64, String),
    BigInt(String),
    Float(f64, String),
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
    GlobEq,
    RegexpEq,
    StrLt,
    StrLe,
    StrGt,
    StrGe,
    In,
    Ni,
    /// Identifier (math function call name; bare identifiers fall back).
    Ident(String),
    Comma,
    /// Simple literal string (double-quoted or braced with no
    /// substitution/escape characters).
    Str(String),
    /// Double-quoted string with variable/command/escape substitutions.
    InterpStr(Vec<StrPart>),
    LParen,
    RParen,
    Question,
    Colon,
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
    /// Emit a jump placeholder and return its instruction index for patching.
    fn emit_jump(&mut self, op: OpCode, line: u32) -> usize;
    fn patch_jump(&mut self, idx: usize, target: u32);
    fn current_offset(&self) -> u32;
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
    fn emit_sub(&mut self, script: &str, _abs_start: u32, line: u32) -> bool {
        let idx = ByteCode::add_const(self, script);
        if idx > u16::MAX as u32 {
            return false;
        }
        ByteCode::emit(self, OpCode::PushConst(idx as u16), line);
        ByteCode::emit(self, OpCode::EvalScript, line);
        true
    }
    fn emit_jump(&mut self, op: OpCode, line: u32) -> usize {
        ByteCode::emit(self, op, line)
    }
    fn patch_jump(&mut self, idx: usize, target: u32) {
        ByteCode::patch_jump(self, idx, target);
    }
    fn current_offset(&self) -> u32 {
        self.ops().len() as u32
    }
}

fn eat_while(chars: &[char], mut i: usize, pred: impl Fn(char) -> bool) -> usize {
    while i < chars.len() && pred(chars[i]) {
        i += 1;
    }
    i
}

fn radix_digits(c: char) -> Option<(u32, fn(char) -> bool)> {
    match c {
        'x' | 'X' => Some((16, |c: char| c.is_ascii_hexdigit())),
        'o' | 'O' => Some((8, |c: char| matches!(c, '0'..='7'))),
        'b' | 'B' => Some((2, |c: char| c == '0' || c == '1')),
        'd' | 'D' => Some((10, |c: char| c.is_ascii_digit())),
        _ => None,
    }
}

/// Scan a digit run allowing single/multiple `_` separators between digits
/// (Tcl 9.1: `1_000`, `1__0`, `0xff_ff` — never leading/trailing).  Returns
/// the position just after the last digit and whether any digit was seen.
fn scan_digit_run(chars: &[char], start: usize, pred: impl Fn(char) -> bool) -> (usize, bool) {
    let len = chars.len();
    let mut i = start;
    let mut last_digit = start;
    while i < len {
        let c = chars[i];
        if pred(c) {
            i += 1;
            last_digit = i;
        } else if c == '_' && last_digit > start {
            i += 1;
        } else {
            break;
        }
    }
    (last_digit, last_digit > start)
}

fn scan_number(chars: &[char], start: usize) -> Option<(Token, usize)> {
    let len = chars.len();
    let mut i = start;
    // Radix-prefixed integer (0x/0o/0b/0d).  A leading `_` after the prefix
    // is rejected (not a number), leaving the caller's bareword path.
    if i + 1 < len && chars[i] == '0' {
        if let Some((radix, digit)) = radix_digits(chars[i + 1]) {
            let digits_start = i + 2;
            let (end, any) = scan_digit_run(chars, digits_start, digit);
            if !any {
                return None;
            }
            i = end;
            let s: String = chars[start..i].iter().collect();
            let digits: String = s[2..].chars().filter(|&c| c != '_').collect();
            return match i64::from_str_radix(&digits, radix) {
                Ok(mag) if mag <= i64::MAX => Some((Token::Int(mag, s), i)),
                _ => Some((Token::BigInt(s), i)),
            };
        }
    }
    let mut is_float = false;
    if i < len && chars[i].is_ascii_digit() {
        let (end, _) = scan_digit_run(chars, i, |c| c.is_ascii_digit());
        i = end;
    }
    if i < len && chars[i] == '.' {
        i += 1;
        if i < len && chars[i].is_ascii_digit() {
            let (end, _) = scan_digit_run(chars, i, |c| c.is_ascii_digit());
            i = end;
        }
        is_float = true;
    }
    if i < len && matches!(chars[i], 'e' | 'E') {
        let mut j = i + 1;
        if j < len && matches!(chars[j], '+' | '-') {
            j += 1;
        }
        if j < len && chars[j].is_ascii_digit() {
            let (end, _) = scan_digit_run(chars, j, |c| c.is_ascii_digit());
            i = end;
            is_float = true;
        }
    }
    let raw: String = chars[start..i].iter().collect();
    let clean: String = raw.chars().filter(|&c| c != '_').collect();
    if is_float {
        Some((Token::Float(clean.parse().ok()?, raw), i))
    } else if let Ok(n) = clean.parse::<i64>() {
        Some((Token::Int(n, raw), i))
    } else {
        // Decimal literal beyond i64: exact bignum via raw string constant.
        Some((Token::BigInt(raw), i))
    }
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
    let mut boff: Vec<usize> = expr.char_indices().map(|(i, _)| i).collect();
    boff.push(expr.len());
    let (mut tokens, mut i, len) = (Vec::new(), 0, chars.len());
    let text = |a: usize, b: usize| chars[a..b].iter().collect::<String>();

    while i < len {
        if chars[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if chars[i] == '#' {
            i += 1;
            while i < len && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if chars[i] == '[' {
            let after = crate::rd::scan::skip_bracket_script_with_options(
                chars.as_slice(),
                i,
                0,
                raw_strings,
            )
            .ok()?;
            tokens.push(Token::Cmd(text(i + 1, after - 1), boff[i + 1]));
            i = after;
            continue;
        }
        if chars[i] == '$' {
            let (tok, after) = scan_var(&chars, i + 1, raw_strings)?;
            tokens.push(tok);
            i = after;
            continue;
        }
        if raw_strings && chars[i] == '"' {
            if let Some((hashes, open_len)) = crate::rd::scan::raw_opener_at(chars.as_slice(), i) {
                let after =
                    crate::rd::scan::skip_raw_string(chars.as_slice(), i, hashes, open_len).ok()?;
                let closer = if hashes == 0 { 3 } else { hashes + 3 };
                tokens.push(Token::Str(text(i + open_len, after - closer)));
                i = after;
                continue;
            }
        }
        if chars[i] == '"' {
            let mut j = i + 1;
            let mut parts: Vec<StrPart> = Vec::new();
            let mut lit = String::new();
            let mut closed = false;
            while j < len {
                let c = chars[j];
                if c == '"' {
                    closed = true;
                    j += 1;
                    break;
                }
                if c == '\\' {
                    if j + 1 >= len {
                        return None;
                    }
                    let (ch, used) = crate::decode_backslash_chars(&chars[j + 1..]);
                    lit.push(ch);
                    j += 1 + used;
                    continue;
                }
                if c == '$' {
                    if let Some((Token::Var(name), after)) =
                        scan_var(&chars, j + 1, raw_strings)
                    {
                        if !lit.is_empty() {
                            parts.push(StrPart::Lit(std::mem::take(&mut lit)));
                        }
                        parts.push(StrPart::Var(name));
                        j = after;
                        continue;
                    }
                    if j + 1 < len
                        && (chars[j + 1].is_ascii_alphabetic()
                            || chars[j + 1] == '_'
                            || chars[j + 1] == ':'
                            || chars[j + 1] == '{')
                    {
                        // Malformed variable/array-index syntax inside the
                        // quoted word: leave it to the syntax-error unit.
                        return None;
                    }
                    lit.push('$');
                    j += 1;
                    continue;
                }
                if c == '[' {
                    let after = crate::rd::scan::skip_bracket_script_with_options(
                        chars.as_slice(),
                        j,
                        0,
                        raw_strings,
                    )
                    .ok()?;
                    if !lit.is_empty() {
                        parts.push(StrPart::Lit(std::mem::take(&mut lit)));
                    }
                    parts.push(StrPart::Cmd(text(j + 1, after - 1), boff[j + 1]));
                    j = after;
                    continue;
                }
                lit.push(c);
                j += 1;
            }
            if !closed {
                return None;
            }
            if parts.is_empty() {
                tokens.push(Token::Str(lit));
            } else {
                if !lit.is_empty() {
                    parts.push(StrPart::Lit(lit));
                }
                tokens.push(Token::InterpStr(parts));
            }
            i = j;
            continue;
        }
        if chars[i] == '{' {
            let mut j = i + 1;
            let mut depth = 1i32;
            let mut lit = String::new();
            let mut closed = false;
            while j < len {
                let c = chars[j];
                if c == '\\' {
                    lit.push(c);
                    j += 1;
                    if j < len {
                        lit.push(chars[j]);
                        j += 1;
                    }
                    continue;
                }
                if c == '}' {
                    depth -= 1;
                    if depth == 0 {
                        j += 1;
                        closed = true;
                        break;
                    }
                    lit.push(c);
                    j += 1;
                    continue;
                }
                if c == '{' {
                    depth += 1;
                }
                lit.push(c);
                j += 1;
            }
            if !closed {
                return None;
            }
            if lit.contains('\\') {
                lit = crate::cook_braced_bsnl(&lit);
            }
            tokens.push(Token::Str(lit));
            i = j;
            continue;
        }
        let dot_float = chars[i] == '.'
            && i + 1 < len
            && chars[i + 1].is_ascii_digit();
        if chars[i].is_ascii_digit() || dot_float {
            let (tok, after) = scan_number(&chars, i)?;
            tokens.push(tok);
            i = after;
            continue;
        }
        if i + 1 < len {
            let two = match (chars[i], chars[i + 1]) {
                ('*', '*') => Some(Token::StarStar),
                ('=', '=') => Some(Token::Eq),
                ('=', '*') => Some(Token::GlobEq),
                ('=', '~') => Some(Token::RegexpEq),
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
        if chars[i].is_ascii_alphabetic() || chars[i] == '_' {
            // Two-letter word operators (`eq`, `ne`, `lt`, `le`, `gt`, `ge`,
            // `in`, `ni`) apply when the next byte is not an ASCII letter
            // (Tcl ParseLexeme: `3eq2` = `3 eq 2`, `3in{...}` works, while
            // `int(...)` / `inf` stay identifiers).
            if i + 1 < len {
                let word = match (chars[i], chars[i + 1]) {
                    ('e', 'q') => Some(Token::StrEq),
                    ('n', 'e') => Some(Token::StrNe),
                    ('l', 't') => Some(Token::StrLt),
                    ('l', 'e') => Some(Token::StrLe),
                    ('g', 't') => Some(Token::StrGt),
                    ('g', 'e') => Some(Token::StrGe),
                    ('i', 'n') => Some(Token::In),
                    ('n', 'i') => Some(Token::Ni),
                    _ => None,
                };
                if let Some(tok) = word {
                    if i + 2 >= len || !chars[i + 2].is_ascii_alphabetic() {
                        tokens.push(tok);
                        i += 2;
                        continue;
                    }
                }
            }
            // C99 nan(n-char-sequence) literal (Tcl 9.1): valid payloads stay
            // a raw string value (parsed as NaN by Value numeric conversion).
            if i + 3 < len
                && chars[i].eq_ignore_ascii_case(&'n')
                && chars[i + 1].eq_ignore_ascii_case(&'a')
                && chars[i + 2].eq_ignore_ascii_case(&'n')
                && chars[i + 3] == '('
            {
                let mut j = i + 4;
                while j < len && (chars[j].is_ascii_alphanumeric() || chars[j] == '_') {
                    j += 1;
                }
                if j > i + 4 && j < len && chars[j] == ')' {
                    tokens.push(Token::Str(text(i, j + 1)));
                    i = j + 1;
                    continue;
                }
            }
            let start = i;
            i = eat_while(&chars, i, |c| c.is_ascii_alphanumeric() || c == '_');
            let word = text(start, i);
            tokens.push(match word.as_str() {
                "eq" => Token::StrEq,
                "ne" => Token::StrNe,
                "lt" => Token::StrLt,
                "le" => Token::StrLe,
                "gt" => Token::StrGt,
                "ge" => Token::StrGe,
                "in" => Token::In,
                "ni" => Token::Ni,
                _ => Token::Ident(word),
            });
            continue;
        }
        tokens.push(match chars[i] {
            '?' => Token::Question,
            ':' => Token::Colon,
            ',' => Token::Comma,
            '+' => Token::Plus,
            '-' => Token::Minus,
            '*' => Token::Star,
            '/' => Token::Slash,
            '%' => Token::Percent,
            '<' => Token::Lt,
            '>' => Token::Gt,
            '!' => Token::Not,
            '&' => Token::BitAnd,
            '|' => Token::BitOr,
            '^' => Token::BitXor,
            '~' => Token::BitNot,
            '(' => Token::LParen,
            ')' => Token::RParen,
            _ => return None,
        });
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
    /// `eq/ne` present: push numeric literals by their raw spelling so
    /// string comparison sees the original text (e.g. `01`, `0x10`).
    raw_numeric: bool,
}

type CResult = Result<(), ()>;

/// Tcl expr boolean literal words (`true`/`false`/`yes`/`no`/`on`/`off`
/// and unique prefixes), mirroring `expr_funcs::bool_from_string`.
fn is_bool_word(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    let mut candidates = ["true", "false", "yes", "no", "on", "off"]
        .iter()
        .filter(|word| word.starts_with(lower.as_str()));
    candidates.next().is_some() && candidates.next().is_none()
}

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

    fn emit_literal_str(&mut self, s: &str) -> CResult {
        if s.is_empty() {
            self.sink.emit(OpCode::PushEmpty, self.line);
        } else {
            let idx = self.sink.add_const(s);
            if idx > u16::MAX as u32 {
                return Err(());
            }
            self.sink.emit(OpCode::PushConst(idx as u16), self.line);
        }
        Ok(())
    }

    // -- Precedence levels (lowest to highest) --

    /// Ternary `cond ? a : b` (right-associative, short-circuit).
    fn parse_ternary(&mut self) -> CResult {
        self.parse_or()?;
        if self.match_tok(&Token::Question) {
            let false_jump = self.sink.emit_jump(OpCode::JumpFalseRaw(0), self.line);
            self.nested(|p| p.parse_ternary())?;
            let end_jump = self.sink.emit_jump(OpCode::JumpRaw(0), self.line);
            let else_pc = self.sink.current_offset();
            self.sink.patch_jump(false_jump, else_pc);
            if !self.match_tok(&Token::Colon) {
                return Err(());
            }
            self.nested(|p| p.parse_ternary())?;
            let end_pc = self.sink.current_offset();
            self.sink.patch_jump(end_jump, end_pc);
        }
        Ok(())
    }

    /// Logical OR `||` (short-circuit, result normalized to 0/1).
    fn parse_or(&mut self) -> CResult {
        self.parse_and()?;
        while self.match_tok(&Token::Or) {
            let true_jump = self.sink.emit_jump(OpCode::JumpTrueRaw(0), self.line);
            self.parse_and()?;
            let true_jump2 = self.sink.emit_jump(OpCode::JumpTrueRaw(0), self.line);
            self.sink.emit(OpCode::PushFalse, self.line);
            let end_jump = self.sink.emit_jump(OpCode::JumpRaw(0), self.line);
            let true_pc = self.sink.current_offset();
            self.sink.patch_jump(true_jump, true_pc);
            self.sink.patch_jump(true_jump2, true_pc);
            self.sink.emit(OpCode::PushTrue, self.line);
            let end_pc = self.sink.current_offset();
            self.sink.patch_jump(end_jump, end_pc);
        }
        Ok(())
    }

    /// Logical AND `&&` (short-circuit, result normalized to 0/1).
    fn parse_and(&mut self) -> CResult {
        self.parse_bitor()?;
        while self.match_tok(&Token::And) {
            let false_jump = self.sink.emit_jump(OpCode::JumpFalseRaw(0), self.line);
            self.parse_bitor()?;
            let false_jump2 = self.sink.emit_jump(OpCode::JumpFalseRaw(0), self.line);
            self.sink.emit(OpCode::PushTrue, self.line);
            let end_jump = self.sink.emit_jump(OpCode::JumpRaw(0), self.line);
            let false_pc = self.sink.current_offset();
            self.sink.patch_jump(false_jump, false_pc);
            self.sink.patch_jump(false_jump2, false_pc);
            self.sink.emit(OpCode::PushFalse, self.line);
            let end_pc = self.sink.current_offset();
            self.sink.patch_jump(end_jump, end_pc);
        }
        Ok(())
    }

    // Bitwise OR `|`
    parse_infix!(parse_bitor, parse_bitxor, BitOr => BitOr);
    // Bitwise XOR `^`
    parse_infix!(parse_bitxor, parse_bitand, BitXor => BitXor);
    // Bitwise AND `&`
    parse_infix!(parse_bitand, parse_equality, BitAnd => BitAnd);
    // Equality: `==`, `!=`, `eq`, `ne`, `in`, `ni`, `=*`, `=~`
    fn parse_equality(&mut self) -> CResult {
        self.parse_relational()?;
        loop {
            let op = match self.peek() {
                Some(Token::Eq) => OpCode::Eq,
                Some(Token::Ne) => OpCode::Ne,
                Some(Token::StrEq) => OpCode::StrEq,
                Some(Token::StrNe) => OpCode::StrNe,
                Some(Token::In) => OpCode::In,
                Some(Token::Ni) => OpCode::Ni,
                Some(Token::GlobEq) => OpCode::ExprMatch(0),
                Some(Token::RegexpEq) => OpCode::ExprMatch(1),
                _ => break,
            };
            self.pos += 1;
            self.parse_relational()?;
            self.sink.emit(op, self.line);
        }
        Ok(())
    }
    // Relational: numeric `<`/`>`/`<=`/`>=` and lexical `lt`/`le`/`gt`/`ge`.
    fn parse_relational(&mut self) -> CResult {
        self.parse_shift()?;
        loop {
            let op = match self.peek() {
                Some(Token::Lt) => OpCode::Lt,
                Some(Token::Gt) => OpCode::Gt,
                Some(Token::Le) => OpCode::Le,
                Some(Token::Ge) => OpCode::Ge,
                Some(Token::StrLt) => OpCode::StrRel(0),
                Some(Token::StrGt) => OpCode::StrRel(1),
                Some(Token::StrLe) => OpCode::StrRel(2),
                Some(Token::StrGe) => OpCode::StrRel(3),
                _ => break,
            };
            self.pos += 1;
            self.parse_shift()?;
            self.sink.emit(op, self.line);
        }
        Ok(())
    }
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
        let op = match self.peek() {
            Some(Token::Minus) => OpCode::Neg,
            Some(Token::Not) => OpCode::Not,
            Some(Token::BitNot) => OpCode::BitNot,
            Some(Token::Plus) => OpCode::Pos,
            _ => return self.parse_primary(),
        };
        self.pos += 1;
        self.nested(|p| p.parse_unary())?;
        self.sink.emit(op, self.line);
        Ok(())
    }

    /// Primary: integer, float, variable, `(expr)`
    fn parse_primary(&mut self) -> CResult {
        match self.advance() {
            Some(Token::Int(n, raw)) => {
                let (n, raw) = (*n, raw.clone());
                if self.raw_numeric {
                    self.emit_literal_str(&raw)
                } else {
                    self.sink.emit(OpCode::PushInt(n), self.line);
                    Ok(())
                }
            }
            Some(Token::BigInt(raw)) => {
                let raw = raw.clone();
                self.emit_literal_str(&raw)
            }
            Some(Token::Float(n, raw)) => {
                let (n, raw) = (*n, raw.clone());
                if self.raw_numeric {
                    self.emit_literal_str(&raw)
                } else {
                    self.sink.emit(OpCode::PushFloat(n), self.line);
                    Ok(())
                }
            }
            Some(Token::Var(name)) => {
                let name = name.clone();
                self.sink.var_read(&name, self.line);
                Ok(())
            }
            Some(Token::Str(s)) => {
                let s = s.clone();
                self.emit_literal_str(&s)
            }
            Some(Token::InterpStr(parts)) => {
                let parts = parts.clone();
                let mut n: u16 = 0;
                for part in parts {
                    match part {
                        StrPart::Lit(s) => self.emit_literal_str(&s)?,
                        StrPart::Var(name) => self.sink.var_read(&name, self.line),
                        StrPart::Cmd(script, off) => match self.expr_base {
                            Some(base) => {
                                if !self.sink.emit_sub(&script, base + off as u32, self.line) {
                                    return Err(());
                                }
                            }
                            None => return Err(()),
                        },
                    }
                    n = match n.checked_add(1) {
                        Some(v) => v,
                        None => return Err(()),
                    };
                }
                if n == 0 {
                    self.sink.emit(OpCode::PushEmpty, self.line);
                } else if n > 1 {
                    self.sink.emit(OpCode::Concat(n), self.line);
                }
                Ok(())
            }
            Some(Token::Ident(name)) => {
                let name = name.clone();
                // `nan`/`inf` are literal-like forms with parser-level error
                // rewriting when followed by `(` (`inf_@_(...)`); keep the
                // call shape on the runtime evaluator.  Bare `nan`/`inf`
                // push their string constant — CANON_EXPR / numeric ops own
                // the exact domain / non-numeric-float errors.
                let low = name.to_ascii_lowercase();
                if matches!(low.as_str(), "nan" | "inf" | "infinity") {
                    if self.peek() == Some(&Token::LParen) {
                        return Err(());
                    }
                    let idx = self.sink.add_const(&name);
                    if idx > u16::MAX as u32 {
                        return Err(());
                    }
                    self.sink.emit(OpCode::PushConst(idx as u16), self.line);
                    return Ok(());
                }
                if self.match_tok(&Token::LParen) {
                    let mut argc = 0usize;
                    if !self.match_tok(&Token::RParen) {
                        loop {
                            self.nested(|p| p.parse_ternary())?;
                            argc += 1;
                            if self.match_tok(&Token::Comma) {
                                continue;
                            }
                            if self.match_tok(&Token::RParen) {
                                break;
                            }
                            return Err(());
                        }
                    }
                    let idx = self.sink.add_const(&name);
                    if idx > u16::MAX as u32 || argc > u16::MAX as usize {
                        return Err(());
                    }
                    self.sink.emit(
                        OpCode::ExprFunc {
                            func: idx as u16,
                            argc: argc as u16,
                        },
                        self.line,
                    );
                } else if is_bool_word(&name) {
                    let idx = self.sink.add_const(&name);
                    if idx > u16::MAX as u32 {
                        return Err(());
                    }
                    self.sink.emit(OpCode::PushConst(idx as u16), self.line);
                } else {
                    return Err(());
                }
                Ok(())
            }
            Some(Token::LParen) => {
                self.nested(|p| p.parse_ternary())?;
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
    fn constant_string_expressions_compile() {
        assert!(compile_expr("\"hello world\"").is_some());
        assert!(compile_expr("\"a\" eq \"a\"").is_some());
        assert!(compile_expr("\"a\" + 1").is_some());
        assert!(compile_expr("true").is_some());
        assert!(compile_expr("true + 1").is_some());
        assert!(compile_expr("tr").is_some());
        assert!(compile_expr("01 eq 1").is_some());
        assert!(compile_expr("$x eq 02").is_some());
        assert!(compile_expr("01eq1").is_some());
        assert!(compile_expr("3eq2").is_some());
        assert!(compile_expr("2.0eq2").is_some());
        assert!(compile_expr("0xff>=+0x3").is_some());
        assert!(compile_expr("+--++36").is_some());
        assert!(compile_expr("1e2147483647").is_some());
        assert!(compile_expr("0b1[string]").is_none());
        assert!(compile_expr("1 # + 2").is_some());
        assert!(compile_expr("max(1,# comment\n 2)").is_some());
        assert!(compile_expr("0b1").is_some());
        assert!(compile_expr("(1?0:4)||1").is_some());
        assert!(compile_expr("cos(.1)").is_some());
        assert!(compile_expr("- .1").is_some());
        assert!(compile_expr(r#""foo$bar(abc""#).is_none());
        assert!(compile_expr("-668336881543038127783364011867").is_some());
        assert!(compile_expr("1").is_some());
        assert!(compile_expr("$x").is_some());
        assert!(compile_expr("017 + $x").is_some());
        assert!(compile_expr("08 + 2").is_some());
    }

    #[test]
    fn nan_inf_bare_compile_function_shape_falls_back() {
        assert!(has(&compile_expr("nan == nan").unwrap(), "PUSH_CONST"));
        assert!(has(&compile_expr("inf + 1").unwrap(), "PUSH_CONST"));
        assert!(compile_expr("nan").is_some());
        assert!(compile_expr("nan(1)").is_some());
        assert!(compile_expr("nan(abc)").is_some());
        assert!(compile_expr("nan()").is_none());
        assert!(compile_expr("inf(1)").is_none());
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
