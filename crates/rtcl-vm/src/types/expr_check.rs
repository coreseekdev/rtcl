//! tclsh-faithful expression syntax validation.
//!
//! Port of tclCompExpr.c's ParseExpr/ParseLexeme error detection (tcl
//! 8.6.17): a lexeme-driven precedence parser that produces byte-exact
//! parse-error messages, including the `_@_` position mark, the `...`
//! elision around the current lexeme, and the `should be ...` postscript
//! for barewords.  Runs as a pre-pass before rtcl's own evaluator, which
//! keeps full responsibility for the semantics of expressions that pass.

use rtcl_parser::rd::scan;

use crate::types::{fn_rows, ref_methods};

macro_rules! ensure {
    ($cond:expr, $err:expr) => {
        if !$cond {
            return Err($err);
        }
    };
}

const LIMIT: usize = 25; // tclCompExpr.c substring limit
const HEAD: usize = LIMIT - 3; // 22 chars kept of over-long substrings

macro_rules! lx_kinds {
    ($( $v:ident => $cat:ident($prec:expr); )*) => {
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        enum Lx {
            $($v,)*
        }

        impl Lx {
            fn cat(self) -> Cat {
                match self {
                    $(Lx::$v => Cat::$cat,)*
                }
            }

            fn prec(self) -> u8 {
                match self {
                    $(Lx::$v => $prec,)*
                }
            }
        }
    };
}

include!("../../data/expr_lexemes.inc");

/// Tcl bareword characters: alphanumerics, underscore, all bytes >= 0x80.
/// tclsh's lexer: a bareword is ASCII alphanumerics and `_`. A non-ASCII
/// byte is an INVALID character (`expr 有` → `invalid character "有"`),
/// never a bareword.
fn is_bareword(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_tcl_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

/// The completed subtree waiting for its operator.  Mirrors the C's
/// `complete` OperandTypes: OT_LITERAL/OT_TOKENS are leaves; a subtree
/// rooted at a `:` node is tracked for the `?:` pairing checks.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Complete {
    Leaf,
    Colon,
    Other,
}

struct Checker<'a> {
    e: &'a [u8],
    pos: usize,
    raw_strings: bool,
    /// Incomplete trees (lexeme stack); START sits at the bottom.
    stack: Vec<Lx>,
    complete: Complete,
    /// Whether the most recently parsed item is an operand (the C's
    /// NotOperator(lastParsed)) rather than a pushed operator node.
    /// Initialization mirrors lastParsed = START node.
    last_operand: bool,
}

/// A leaf-construct scan error: (reason, term offset, incomplete flag).
type ScanErr = (String, usize, usize);

/// Validate an expression with the opt-in raw-string parser mode,
/// returning the complete tclsh-style error message on syntax errors.
pub fn check_expr_with_options(expr: &str, raw_strings: bool) -> Result<(), String> {
    let mut c = Checker {
        e: expr.as_bytes(),
        pos: 0,
        raw_strings,
        stack: vec![Lx::Start],
        complete: Complete::Leaf,
        last_operand: false,
    };
    loop {
        loop {
            while c.pos < c.e.len() && is_tcl_ws(c.e[c.pos]) {
                c.pos += 1;
            }
            if c.pos < c.e.len() && c.e[c.pos] == b'#' {
                while c.pos < c.e.len() && c.e[c.pos] != b'\n' {
                    c.pos += 1;
                }
                continue;
            }
            break;
        }
        let (lex0, scanned, start) = match c.scan_lexeme() {
            Ok(v) => v,
            Err((reason, term, inc)) => return Err(c.fail(&reason, term, inc)),
        };
        if lex0 == Lx::Invalid {
            let text = c.slice(start, start + scanned);
            return Err(c.fail(&format!("invalid character \"{text}\""), start, scanned));
        }
        if lex0 == Lx::Incomplete {
            return Err(c.fail("incomplete operator \"=\"", start, scanned));
        }
        let lex = match lex0 {
            Lx::Plus if !c.last_operand => Lx::UnaryPlus,
            Lx::Minus if !c.last_operand => Lx::UnaryMinus,
            l => l,
        };
        let lex = if lex == Lx::Bareword {
            match c.resolve_bareword(start, scanned) {
                BarewordResolve::Function => Lx::Function,
                BarewordResolve::Bool => Lx::BoolLit,
                BarewordResolve::Numeric => Lx::Number,
                BarewordResolve::Error(msg) => return Err(msg),
            }
        } else {
            lex
        };
        match lex.cat() {
            cat @ (Cat::Leaf | Cat::Unary) => {
                ensure!(!c.last_operand, c.missing_op(start));
                c.complete = Complete::Leaf;
                if cat == Cat::Unary {
                    c.stack.push(lex);
                }
                c.last_operand = cat == Cat::Leaf;
                c.pos = start + scanned;
            }
            Cat::Binary => {
                if !c.last_operand
                    && lex == Lx::CloseParen
                    && *c.stack.last().unwrap() == Lx::OpenParen
                    && c.stack.len() >= 2
                    && c.stack[c.stack.len() - 2] == Lx::Function
                {
                    c.complete = Complete::Leaf;
                    c.last_operand = true;
                    continue;
                }
                ensure!(c.last_operand, c.arrival_error(lex, start, scanned));
                let mut popped;
                loop {
                    popped = *c.stack.last().unwrap();
                    let tp = popped.prec();
                    if tp < lex.prec() {
                        break;
                    }
                    if tp == lex.prec() {
                        if lex == Lx::Expon {
                            break;
                        }
                        if popped == Lx::Question && c.complete != Complete::Colon {
                            break;
                        }
                        if popped == Lx::Colon && lex == Lx::Question {
                            break;
                        }
                    }
                    ensure!(
                        popped != Lx::OpenParen || lex == Lx::CloseParen,
                        c.fail("unbalanced open paren", start, scanned)
                    );
                    ensure!(
                        popped != Lx::Question || c.complete == Complete::Colon,
                        c.fail_mark("missing operator \":\" at _@_", start)
                    );
                    ensure!(
                        c.complete != Complete::Colon || popped == Lx::Question,
                        c.fail(
                            "unexpected operator \":\" without preceding \"?\"",
                            start,
                            scanned
                        )
                    );
                    c.complete = if popped == Lx::Colon {
                        Complete::Colon
                    } else {
                        Complete::Other
                    };
                    c.stack.pop();
                    if popped == Lx::Start {
                        return Ok(());
                    }
                    if popped == Lx::OpenParen {
                        break;
                    }
                }
                ensure!(
                    lex != Lx::CloseParen || popped == Lx::OpenParen,
                    c.fail("unbalanced close paren", start, scanned)
                );
                ensure!(
                    lex != Lx::Comma
                        || (popped == Lx::OpenParen
                            && c.stack.len() >= 2
                            && c.stack[c.stack.len() - 2] == Lx::Function),
                    c.fail(
                        "unexpected \",\" outside function argument list",
                        start,
                        scanned
                    )
                );
                ensure!(
                    c.complete != Complete::Colon,
                    c.fail(
                        "unexpected operator \":\" without preceding \"?\"",
                        start,
                        scanned
                    )
                );
                if lex == Lx::CloseParen {
                    c.pos = start + scanned;
                    continue;
                }
                c.complete = Complete::Leaf;
                c.stack.push(lex);
                c.last_operand = false;
                c.pos = start + scanned;
            }
        }
    }
}

enum BarewordResolve {
    Function,
    Bool,
    Numeric,
    Error(String),
}

impl<'a> Checker<'a> {
    /// `e[a..b]` with the byte offsets tclsh's layout computes. They can
    /// fall inside a multi-byte character; both offsets back up to a
    /// character start, so the quote never shows half a character (the
    /// same rule tclsh applies: its 22-byte window over CJK text keeps
    /// the 7 whole characters that fit).
    fn slice(&self, a: usize, b: usize) -> String {
        let e = self.e;
        let opens_char = |i: usize| i >= e.len() || e[i] & 0xC0 != 0x80;
        let mut a = a.min(e.len());
        let mut b = b.min(e.len());
        while a > 0 && !opens_char(a) {
            a -= 1;
        }
        while b > a && !opens_char(b) {
            b -= 1;
        }
        String::from_utf8_lossy(&e[a..b]).into_owned()
    }

    ref_methods! {
        fn fail(s, reason: &str, start: usize, scanned: usize) -> String {
            s.build(reason, start, scanned, false, None)
        }
        fn fail_mark(s, reason: &str, start: usize) -> String {
            s.build(reason, start, 0, true, None)
        }
    }

    /// The annotated `in expression "..."` message.  Layout follows the
    /// C: `[...][head 22][mid 22+...][_@_][tail 22+...][...]` with an
    /// optional postscript after `;\n`.
    fn build(
        &self,
        reason: &str,
        start: usize,
        scanned: usize,
        mark: bool,
        post: Option<&str>,
    ) -> String {
        let n = self.e.len();
        let head_dots = start >= LIMIT;
        let head_start = if head_dots { start - HEAD } else { 0 };
        let mid_dots = scanned >= LIMIT;
        let mid_end = start + if mid_dots { scanned.min(HEAD) } else { scanned };
        let tail_dots = start + scanned + LIMIT <= n;
        let tail_end = if tail_dots { start + scanned + HEAD } else { n };
        let mut msg = format!("{reason}\nin expression \"");
        if head_dots {
            msg.push_str("...");
        }
        msg.push_str(&self.slice(head_start, start));
        msg.push_str(&self.slice(start, mid_end));
        if mid_dots {
            msg.push_str("...");
        }
        if mark {
            msg.push_str("_@_");
        }
        msg.push_str(&self.slice(start + scanned, tail_end));
        if tail_dots {
            msg.push_str("...");
        }
        msg.push('"');
        if let Some(p) = post {
            msg.push_str(";\n");
            msg.push_str(p);
        }
        msg
    }

    ref_methods! {
        fn missing_op(s, start: usize) -> String {
            s.fail_mark("missing operator at _@_", start)
        }
    }

    /// The 1100-block: an operator arriving while the previous item is
    /// another operator.  `scanned` is the arriving lexeme's width.
    fn arrival_error(&self, lex: Lx, start: usize, scanned: usize) -> String {
        let top = *self.stack.last().unwrap();
        if lex == Lx::CloseParen && top == Lx::OpenParen {
            return self.fail_mark("empty subexpression at _@_", start);
        }
        if top.prec() > lex.prec() {
            if top == Lx::OpenParen {
                return self.fail("unbalanced open paren", start, scanned);
            }
            if top == Lx::Comma {
                return self.fail_mark("missing function argument at _@_", start);
            }
            if top == Lx::Start {
                return self.fail("empty expression", start, scanned);
            }
        } else if lex == Lx::CloseParen {
            return self.fail("unbalanced close paren", start, scanned);
        } else if lex == Lx::Comma
            && top == Lx::OpenParen
            && self.stack.len() >= 2
            && self.stack[self.stack.len() - 2] == Lx::Function
        {
            return self.fail_mark("missing function argument at _@_", start);
        }
        self.fail_mark("missing operand at _@_", start)
    }

    /// Resolve a BAREWORD lexeme at `start`: FUNCTION if followed (over
    /// whitespace) by `(`, BOOL if a boolean word, NUMERIC if the word
    /// parses fully as a number (tclsh: `expr inf` → Inf, `expr nan` →
    /// NaN — letter-led numbers; `Influence` is no number), else the
    /// invalid-bareword error.
    fn resolve_bareword(&self, start: usize, scanned: usize) -> BarewordResolve {
        let word = self.slice(start, start + scanned);
        let mut j = start + scanned;
        loop {
            while j < self.e.len() && is_tcl_ws(self.e[j]) {
                j += 1;
            }
            if j >= self.e.len() || self.e[j] != b'#' {
                break;
            }
            while j < self.e.len() && self.e[j] != b'\n' {
                j += 1;
            }
        }
        if self.e.get(j) == Some(&b'(') {
            return BarewordResolve::Function;
        }
        if crate::types::expr_funcs::bool_from_string(&word).is_some() {
            return BarewordResolve::Bool;
        }
        if scan_number(word.as_bytes()).is_some_and(|(len, _)| len == word.len()) {
            return BarewordResolve::Numeric;
        }
        let (w, d): (&str, &str) = if word.len() >= LIMIT {
            let mut cut = HEAD;
            while !word.is_char_boundary(cut) {
                cut -= 1;
            }
            (&word[..cut], "...")
        } else {
            (word.as_str(), "")
        };
        let post = format!(
            "should be \"${w}{d}\" or \"{{{w}{d}}}\" or \"{w}{d}(...)\" or ...{}",
            crate::types::bignum::bareword_hint(&word)
        );
        let reason = format!("invalid bareword \"{w}{d}\"");
        BarewordResolve::Error(self.build(&reason, start, scanned, false, Some(&post)))
    }

    /// Scan one lexeme at `self.pos`.  Returns (lexeme, scanned, start).
    fn scan_lexeme(&mut self) -> Result<(Lx, usize, usize), ScanErr> {
        let start = self.pos;
        let e = self.e;
        let n = e.len();
        if start >= n {
            return Ok((Lx::End, 0, start));
        }
        let rest = &e[start..];
        let b = rest[0];
        if b == b'"' && self.raw_strings {
            if let Some((hashes, open_len)) = scan::raw_opener_at(e, start) {
                let end =
                    scan::skip_raw_string(e, start, hashes, open_len).map_err(scan_fail_err)?;
                return Ok((Lx::Quoted, end - start, start));
            }
        }
        match b {
            b'"' => scan_quoted(e, start, self.raw_strings)
                .map(|end| (Lx::Quoted, end + 1 - start, start)),
            b'{' => scan_braced(e, start).map(|end| (Lx::Braced, end + 1 - start, start)),
            b'[' => scan_script(e, start, self.raw_strings)
                .map(|end| (Lx::Script, end + 1 - start, start)),
            b'$' => scan_variable(e, start, self.raw_strings)
                .map(|end| (Lx::Variable, end - start, start)),
            b'*' if rest.len() > 1 && rest[1] == b'*' => Ok((Lx::Expon, 2, start)),
            b'*' => Ok((Lx::Mult, 1, start)),
            b'=' if rest.len() > 1 && rest[1] == b'=' => Ok((Lx::Equal, 2, start)),
            b'=' if rest.len() > 1 && rest[1] == b'*' => Ok((Lx::GlobMatch, 2, start)),
            b'=' if rest.len() > 1 && rest[1] == b'~' => Ok((Lx::ReMatch, 2, start)),
            b'=' => Ok((Lx::Incomplete, 1, start)),
            b'!' if rest.len() > 1 && rest[1] == b'=' => Ok((Lx::Neq, 2, start)),
            b'!' => Ok((Lx::Not, 1, start)),
            b'&' if rest.len() > 1 && rest[1] == b'&' => Ok((Lx::And, 2, start)),
            b'&' => Ok((Lx::BitAnd, 1, start)),
            b'|' if rest.len() > 1 && rest[1] == b'|' => Ok((Lx::Or, 2, start)),
            b'|' => Ok((Lx::BitOr, 1, start)),
            b'<' if rest.len() > 1 && rest[1] == b'<' => Ok((Lx::LeftShift, 2, start)),
            b'<' if rest.len() > 1 && rest[1] == b'=' => Ok((Lx::Leq, 2, start)),
            b'<' => Ok((Lx::Less, 1, start)),
            b'>' if rest.len() > 1 && rest[1] == b'>' => Ok((Lx::RightShift, 2, start)),
            b'>' if rest.len() > 1 && rest[1] == b'=' => Ok((Lx::Geq, 2, start)),
            b'>' => Ok((Lx::Greater, 1, start)),
            b'(' => Ok((Lx::OpenParen, 1, start)),
            b')' => Ok((Lx::CloseParen, 1, start)),
            b'+' => Ok((Lx::Plus, 1, start)),
            b'-' => Ok((Lx::Minus, 1, start)),
            b',' => Ok((Lx::Comma, 1, start)),
            b'/' => Ok((Lx::Div, 1, start)),
            b'%' => Ok((Lx::Mod, 1, start)),
            b'^' => Ok((Lx::BitXor, 1, start)),
            b'~' => Ok((Lx::BitNot, 1, start)),
            b'?' => Ok((Lx::Question, 1, start)),
            b':' => Ok((Lx::Colon, 1, start)),
            _ => {
                if let Some(op) = word_op(rest) {
                    return Ok((op, 2, start));
                }
                if b.is_ascii_digit() || b == b'.' {
                    if let Some((len, dbl)) = scan_number(rest) {
                        let end = start + len;
                        if end >= n || !is_bareword(e[end]) {
                            return Ok((Lx::Number, len, start));
                        }
                        if matches!(
                            word_op(&e[end..]),
                            Some(Lx::Streq)
                                | Some(Lx::Strneq)
                                | Some(Lx::In)
                                | Some(Lx::Ni)
                                | Some(Lx::StrLt)
                                | Some(Lx::StrLe)
                                | Some(Lx::StrGt)
                                | Some(Lx::StrGe)
                        ) {
                            return Ok((Lx::Number, len, start));
                        }
                        if dbl {
                            return Ok((Lx::Number, len, start));
                        }
                    }
                }
                if !is_bareword(b) || b == b'_' {
                    let mut i = 1;
                    while i < rest.len() && (rest[i] & 0xC0) == 0x80 {
                        i += 1;
                    }
                    return Ok((Lx::Invalid, i, start));
                }
                let mut i = 0;
                while i < rest.len() && is_bareword(rest[i]) {
                    i += 1;
                }
                Ok((Lx::Bareword, i, start))
            }
        }
    }
}

// Classify a two-letter word operator, rejecting a longer alphabetic
// bareword continuation at the third byte.
/// Classify a two-letter word operator, rejecting a longer alphabetic
/// bareword continuation at the third byte.
fn word_op(rest: &[u8]) -> Option<Lx> {
    if rest.len() < 2 || rest.get(2).is_some_and(|&ch| ch.is_ascii_alphabetic()) {
        return None;
    }
    Some(match &rest[..2] {
        b"in" => Lx::In,
        b"eq" => Lx::Streq,
        b"ne" => Lx::Strneq,
        b"ni" => Lx::Ni,
        b"lt" => Lx::StrLt,
        b"le" => Lx::StrLe,
        b"gt" => Lx::StrGt,
        b"ge" => Lx::StrGe,
        _ => return None,
    })
}

// Mutual scanner nesting guard for quoted strings / `[...]` scripts below.
thread_local! {
    /// Nesting open in the scanners below.
    static SCAN_DEPTH: core::cell::Cell<u32> = const { core::cell::Cell::new(0) };
}

/// Scanner nesting accepted: the evaluation-nesting limit the same text
/// would hit when evaluated (the parser's own cap on `[` nesting).
const SCAN_NEST_LIMIT: u32 = 1000;

// One nesting level of the mutually recursive scanners (a `[` inside a
// quoted word, a `$` inside a script, …). They are free functions over a
// byte slice, so the depth is thread-local. Each level is native
// recursion: `expr` with 16,000 nested `[` ran the stack out. Past the
// limit the scan fails with tclsh's evaluation-nesting error.
fn scan_nested(
    e: &[u8],
    open: usize,
    raw_strings: bool,
    f: fn(&[u8], usize, bool) -> Result<usize, ScanErr>,
) -> Result<usize, ScanErr> {
    let depth = SCAN_DEPTH.with(|d| d.get());
    if depth >= SCAN_NEST_LIMIT {
        return Err((
            "too many nested evaluations (infinite loop?)".to_string(),
            open,
            1,
        ));
    }
    SCAN_DEPTH.with(|d| d.set(depth + 1));
    let r = f(e, open, raw_strings);
    SCAN_DEPTH.with(|d| d.set(d.get() - 1));
    r
}

// rd::scan 的 ScanFail → expr_check 的 (msg, blame_offset, caret_len)
// 三元组：EOF 失败的 caret 长度恒为 1（开括号本身，旧约定）；hard
// 错误的 caret 覆盖到出事字节——trailing-garbage 的 end == offset
// → caret 0（parseExpr-21.45 的省略窗口钉形），bad-index 覆盖到
// 非法字符（21.44 钉形）。
fn scan_fail_err(f: scan::ScanFail) -> ScanErr {
    (
        f.message.to_string(),
        f.offset,
        if f.incomplete { 1 } else { f.end - f.offset },
    )
}

fn scan_quoted(e: &[u8], open: usize, raw: bool) -> Result<usize, ScanErr> {
    let mut i = open + 1;
    while i < e.len() {
        match e[i] {
            b'\\' => i += 2,
            b'"' => return Ok(i),
            b'[' => i = skip_bracket(e, i, raw)?,
            b'$' if is_var_start(e.get(i + 1).copied()) => {
                i = scan_nested(e, i, raw, scan_variable)?;
            }
            _ => i += 1,
        }
    }
    Err(("missing \"".to_string(), open, 1))
}

fn is_var_start(c: Option<u8>) -> bool {
    c.is_some_and(|c| c == b'{' || c.is_ascii_alphanumeric() || c == b'_' || c == b':' || c >= 0x80)
}

fn skip_bracket(e: &[u8], i: usize, raw: bool) -> Result<usize, ScanErr> {
    scan::skip_bracket_script_with_options(e, i, SCAN_DEPTH.with(|d| d.get() as usize), raw)
        .map_err(scan_fail_err)
}

// Scan a braced body from its opening `{`.  Returns the index of the
// matching `}`.  配对律 = rd::scan::skip_braced（G1 1.4 单一规则源）.
/// Scan a braced body from its opening `{`.  Returns the index of the
/// matching `}`.  配对律 = rd::scan::skip_braced（G1 1.4 单一规则源）.
fn scan_braced(e: &[u8], open: usize) -> Result<usize, ScanErr> {
    scan::skip_braced(e, open, "missing close-brace")
        .map_err(scan_fail_err)
        .map(|after| after - 1)
}

// Is `b` a valid byte to follow a complete word inside a script?
/// Is `b` a valid byte to follow a complete word inside a script?
fn word_boundary(b: u8) -> bool {
    is_tcl_ws(b) || b == b';' || b == b']'
}

// 词闭合位之后的合法尾随字节：镜像 rd::scan::is_word_trailer（原语
// 权威，G1 1.4）——空白/`;`/`]` 之外，紧随闭合位的 `\`+换行续行同样
// 合法（parseOld-7.11 钉形；oracle 实跑 `set x [abc "foo"\<NL># c]` →
// invalid command 而非 extra characters，2026-12-10）。曾用
// word_boundary 判定，把续行当 junk 在续行位提前报 extra characters，
// 与原语的归因位分歧（fuzz seed#465 round6，回归种子
// SCAN_DIVERGE_SEED 钉形）。集合逐字节同原语：含 `\f`、**含 `\v`**
// （tclCharTypeTable[0x0b]=TYPE_SPACE，g2 钉形 2026-12-14——原语与
// 本镜像同改，保持互为镜像）。
fn word_trailer(e: &[u8], i: usize) -> bool {
    if i >= e.len() {
        return true;
    }
    match e[i] {
        b' ' | b'\t' | 0x0b | 0x0c | b'\r' | b'\n' | b';' | b']' => true,
        b'\\' => {
            i + 1 < e.len()
                && (e[i + 1] == b'\n'
                    || (e[i + 1] == b'\r' && i + 2 < e.len() && e[i + 2] == b'\n'))
        }
        _ => false,
    }
}

/// Scan a `[` script with Tcl word rules inside: quoted and braced words
/// start only at word boundaries (mid-word quotes/braces are literal),
/// with the extra-characters rule after their close; `$` references and
/// nested `[` scripts work anywhere.  `{*}` at a word start followed by
/// non-whitespace that isn't a command end is word expansion (tclParse.c
/// Tcl_ParseCommand): the rest of the word re-parses fresh.  Returns the
/// index of the matching `]`.
fn scan_script(e: &[u8], open: usize, raw: bool) -> Result<usize, ScanErr> {
    let (mut i, mut word_start, mut cmd_start) = (open + 1, true, true);
    while i < e.len() {
        let c = e[i];
        if c == b']' {
            return Ok(i);
        }
        if word_boundary(c) {
            word_start = true;
            cmd_start |= matches!(c, b'\n' | b';');
            i += 1;
            continue;
        }
        match c {
            b'#' if cmd_start => {
                i = scan::skip_comment(e, i);
                continue;
            }
            b'\\' => {
                i += 2;
                let was_nl = i >= 1 && e[i - 1] == b'\n';
                let was_crlf = i >= 2 && e[i - 2] == b'\r' && e[i - 1] == b'\n';
                word_start = was_nl || was_crlf;
                cmd_start = false;
            }
            b'[' => {
                i = skip_bracket(e, i, raw)?;
                word_start = false;
                cmd_start = false;
            }
            b'"' | b'{' if word_start => {
                cmd_start = false;
                if e[i] == b'"' && raw {
                    if let Some((hashes, open_len)) = scan::raw_opener_at(e, i) {
                        let after =
                            scan::skip_raw_string(e, i, hashes, open_len).map_err(scan_fail_err)?;
                        if !word_trailer(e, after) {
                            return Err((
                                "extra characters after close-raw-string".to_string(),
                                after,
                                0,
                            ));
                        }
                        i = after;
                        continue;
                    }
                }
                let (closed, reason) = if e[i] == b'"' {
                    (
                        scan_nested(e, i, raw, scan_quoted)?,
                        "extra characters after close-quote",
                    )
                } else {
                    (scan_braced(e, i)?, "extra characters after close-brace")
                };
                let after = closed + 1;
                let expands = e[i] == b'{'
                    && closed == i + 2
                    && e[i + 1] == b'*'
                    && e.get(after)
                        .is_some_and(|&c| !word_boundary(c) && c != b';');
                if !expands && !word_trailer(e, after) {
                    return Err((reason.to_string(), after, 0));
                }
                word_start = expands;
                i = after;
            }
            b'$' => {
                i = scan::skip_var_ref_with_options(
                    e,
                    i,
                    SCAN_DEPTH.with(|d| d.get() as usize),
                    raw,
                )
                .map_err(scan_fail_err)?;
                word_start = false;
                cmd_start = false;
            }
            _ => {
                i += 1;
                word_start = false;
                cmd_start = false;
            }
        }
    }
    Err(("missing close-bracket".to_string(), open, 1))
}

/// Scan a `$` variable reference: `$name`, `${...}`, or `$name(index)`.
/// Returns the end offset.  `$` with no name raises `invalid
/// character "$"`; an unterminated array index raises `missing )`
/// blaming the `(`.  Index text follows tclsh 8.6 rules: only `)`
/// terminates it, quotes and braces are plain text, while `$`
/// references, `[` scripts, and backslash escapes substitute.
fn scan_variable(e: &[u8], dollar: usize, raw: bool) -> Result<usize, ScanErr> {
    let mut i = dollar + 1;
    if i >= e.len() {
        return Err(("invalid character \"$\"".to_string(), dollar, 1));
    }
    if e[i] == b'{' {
        return scan::skip_braced(e, i, "missing close-brace for variable name")
            .map_err(scan_fail_err);
    }
    while i < e.len()
        && (e[i].is_ascii_alphanumeric() || matches!(e[i], b'_' | b':') || e[i] >= 0x80)
    {
        i += 1;
    }
    if e.get(i) != Some(&b'(') {
        return if i == dollar + 1 {
            Err(("invalid character \"$\"".to_string(), dollar, 1))
        } else {
            Ok(i)
        };
    }
    let open = i;
    i += 1;
    while i < e.len() {
        match e[i] {
            b')' => return Ok(i + 1),
            b'\\' => i += 2,
            b'[' => i = skip_bracket(e, i, raw)?,
            b'$' => i = scan_nested(e, i, raw, scan_variable)?,
            b'(' | b'"' | b'{' | b'}' => {
                return Err((
                    "invalid character in array index".to_string(),
                    open,
                    i - open + 1,
                ))
            }
            _ => i += 1,
        }
    }
    Err(("missing )".to_string(), open, 1))
}

// TclParseNumber subset: recognize a numeric token at the start of
// `s`.  Returns (length, is_double_like).
/// TclParseNumber subset: recognize a numeric token at the start of
/// `s`.  Returns (length, is_double_like).
fn scan_number(s: &[u8]) -> Option<(usize, bool)> {
    if s.is_empty() {
        return None;
    }
    let mut low = [0u8; 8];
    let take = s.len().min(8);
    low[..take].copy_from_slice(&s[..take].to_ascii_lowercase());
    for word in ["infinity", "inf", "nan"] {
        if low.starts_with(word.as_bytes()) {
            return Some((word.len(), true));
        }
    }
    let text = core::str::from_utf8(s).ok()?;
    let scan = crate::types::bignum::scan_number(text, false)?;
    Some((
        scan.stop,
        matches!(scan.payload, crate::types::bignum::NumPayload::Float { .. }),
    ))
}

// The `(parsing expression "...")` errorInfo frame body (limit 25).
/// The `(parsing expression "...")` errorInfo frame body (limit 25).
pub fn parsing_frame(expr: &str) -> String {
    let b = expr.as_bytes();
    if b.len() < LIMIT {
        return format!(
            "    (parsing expression \"{}\")",
            String::from_utf8_lossy(b)
        );
    }
    // Do not cut a UTF-8 sequence in half: Tcl backs up to the
    // previous character boundary (one extra replacement char
    // otherwise appears in the excerpt).
    let mut cut = HEAD.min(b.len());
    while cut > 0 && !expr.is_char_boundary(cut) {
        cut -= 1;
    }
    format!(
        "    (parsing expression \"{}...\")",
        String::from_utf8_lossy(&b[..cut])
    )
}

#[cfg(test)]
mod scan_consistency {
    //! 跨扫描器一致性模糊测试（ARCH-TODO G1 1.4）：expr 预检的
    //! scan_script 与 rd::scan 共享原语在同一输入上必须给出相同边界。
    //! 语料 = judge 语料 + probes（oracle 钉过的输入）+ 确定性变异
    //! （xorshift 种子固定 → CI 可复现）。
    use super::*;

    // 归因分歧防回归种子（2026-12-10）：judge/probes/return_level0_semantics.tcl
    // 的 fuzz 变异（seed#465 round6）。特征 = 第 3 行 `puts "p1: [p1]"`
    // 的 close-quote 后跟 `\`+换行续行：expr 预检曾按 word_boundary 把
    // 续行判成 junk 提前报 extra characters（off=97），权威原语按
    // parseOld-7.11 律越过续行、命令跨行延伸，junk-quote（首条
    // `"e1: ...` 引号跨到第二份拷贝的 `"` 才闭合）随后在 308 报真错。
    // 两扫描器须同消息同归因位（契约 c）。包成 `[...]` 后为原始分歧输入。
    // 字面体不缩进——种子字节必须逐字节保真（load_seeds 消费时 trim）。
    const SCAN_DIVERGE_SEED: &str = include_str!("../../data/scan_diverge_seed.tcl");

    struct XorShift(u64);
    impl XorShift {
        crate::types::mut_methods! {
            fn next(s) -> u64 {
                let mut x = s.0;
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                s.0 = x;
                x
            }
            fn below(s, n: usize) -> usize {
                (s.next() as usize) % n
            }
        }
    }

    /// 语料装载：judge/corpus/*.tcl + judge/probes/*.tcl（总字节上限
    /// 4MB）；语料缺席（如打包环境）时退回内置种子——测试仍验证
    /// 变异空间，只是少了 oracle 钉过的输入.
    fn load_seeds() -> Vec<String> {
        let mut seeds: Vec<String> = include_str!("../../data/expr_check_seed_words.txt")
            .lines()
            .map(String::from)
            .collect();
        seeds.push(SCAN_DIVERGE_SEED.trim().to_string());
        let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../judge");
        let mut total = 0usize;
        for dir in ["corpus", "probes"] {
            let mut paths: Vec<_> = std::fs::read_dir(base.join(dir))
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == "tcl"))
                .collect();
            paths.sort();
            for p in paths {
                let Ok(text) = std::fs::read_to_string(&p) else {
                    continue;
                };
                if total + text.len() > 4_000_000 {
                    break;
                }
                total += text.len();
                seeds.push(text);
            }
        }
        seeds
    }

    fn mutate(s: &str, rng: &mut XorShift) -> String {
        let mut v = s.as_bytes().to_vec();
        const SPECIAL: &[u8] = b"[]{}\"$;\\#\n\r ab";
        match rng.next() % 5 {
            0 => v.truncate(rng.below(v.len() + 1)),
            1 if !v.is_empty() => {
                let n = v.len();
                let (a, b) = (rng.below(n), rng.below(n));
                let seg = v[a.min(b)..a.max(b) + 1].to_vec();
                let at = rng.below(n + 1);
                let tail = v.split_off(at);
                v.extend_from_slice(&seg);
                v.extend(tail);
            }
            2 => {
                let c = SPECIAL[rng.below(SPECIAL.len())];
                v.insert(rng.below(v.len() + 1), c);
            }
            3 if !v.is_empty() => {
                v.remove(rng.below(v.len()));
            }
            4 if !v.is_empty() => {
                let i = rng.below(v.len());
                v[i] = SPECIAL[rng.below(SPECIAL.len())];
            }
            _ => {}
        }
        String::from_utf8_lossy(&v).into_owned()
    }

    // 不变量：expr 预检与共享原语在同一 `[...]` 上——(a) 双 Ok 端点
    // 相等；(b) 原语 Err ⟹ 预检 Err（expr 的词律是原语的超集，不
    // 可能更宽松）；(c) 双 Err 且消息相同 ⟹ 归因位相等。
    fn check_one(wrapped: &str, cases: &mut usize) -> () {
        let e = wrapped.as_bytes();
        let (via_expr, via_prim) = (scan_script(e, 0, false), scan::skip_bracket_script(e, 0, 0));
        *cases += 1;
        match (via_expr, via_prim) {
            (Ok(a), Ok(b)) => assert_eq!(a, b - 1, "端点分歧: {wrapped:?}"),
            (Err(ref m1), Ok(_)) => {
                panic!("预检严于原语(合法仅 $ 校验类): {wrapped:?} expr={m1:?} prim=Ok")
            }
            (Ok(_), Err(f)) => panic!("预检松于原语: {wrapped:?} expr=Ok prim={f:?}"),
            (Err((m1, o1, _)), Err(f2)) if m1 == f2.message => {
                assert_eq!(o1, f2.offset, "归因位分歧: {wrapped:?}")
            }
            _ => {}
        }
    }

    #[test]
    fn scan_script_matches_shared_primitive() -> () {
        let mut rng = XorShift(0x9E37_79B9_7F4A_7C15);
        let mut cases = 0usize;
        for seed in load_seeds() {
            let mut script = seed.trim().to_string();
            if script.is_empty() {
                continue;
            }
            check_one(&format!("[{script}]"), &mut cases);
            for _ in 0..8 {
                script = mutate(&script, &mut rng);
                if script.len() > 8_000 {
                    break;
                }
                check_one(&format!("[{script}]"), &mut cases);
            }
            if cases > 6_000 {
                break;
            }
        }
        assert!(cases > 1_000, "变异空间过小: {cases}");
    }

    // 归因分歧回归钉（SCAN_DIVERGE_SEED）：close-quote 后 `\`+换行续行
    // 之上，expr 预检与权威原语必须同消息同归因位。
    #[test]
    fn scan_script_trailer_continuation_matches_primitive() -> () {
        let wrapped = format!("[{}]", SCAN_DIVERGE_SEED.trim());
        let e = wrapped.as_bytes();
        let via_expr = scan_script(e, 0, false);
        let via_prim = scan::skip_bracket_script(e, 0, 0);
        let (Err((m1, o1, _)), Err(f2)) = (&via_expr, &via_prim) else {
            panic!("回归种子应双 Err: expr={via_expr:?} prim={via_prim:?}")
        };
        assert_eq!(m1, f2.message);
        assert_eq!(*o1, f2.offset);
        assert_eq!(
            (m1.as_str(), f2.offset, f2.incomplete),
            ("extra characters after close-quote", 308, false)
        );
    }
}
