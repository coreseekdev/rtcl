//! Regular expression commands: regexp, regsub.
#![cfg_attr(
    not(all(feature = "regexp", feature = "regexp-spencer")),
    allow(dead_code, unused_imports)
)]

use super::compat::{bail, bail_if, err, fail, ret_if, when, ReOpts};
use super::io::{break_if, check, ok_if};
use super::list::strict_list;
use crate::error::{Error, ErrorCode, Result};
use crate::interp::Interp;
use crate::types::plain_fns;
use crate::value::Value;

use crate::interp::error_code as ec;
#[cfg(feature = "regexp")]
use regex::Regex;
#[cfg(all(feature = "regexp-lite", not(feature = "regexp")))]
use regex_lite::Regex;

#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
/// Scan a decimal digit run in `b` starting at `j`; returns its end.
fn scan_digits(b: &[u8], mut j: usize) -> usize {
    while j < b.len() && b[j].is_ascii_digit() {
        j += 1;
    }
    j
}

/// Parse a decimal digit run as a saturating value; second flag marks
/// overflow past `usize::MAX`.
fn dec_value(run: &[u8]) -> (usize, bool) {
    let mut val = 0usize;
    let mut overflow = false;
    for &d in run {
        val = val.saturating_mul(10).saturating_add((d - b'0') as usize);
        when!(val == usize::MAX, overflow = true);
    }
    (val, overflow)
}

/// Scan up to `max` hex digits starting at `j`; returns `(value, count, end)`.
fn scan_hex(b: &[u8], mut j: usize, max: usize) -> (u32, usize, usize) {
    let mut v = 0u32;
    let mut n = 0;
    while n < max && j < b.len() {
        match (b[j] as char).to_digit(16) {
            Some(d) => {
                v = v * 16 + d;
                j += 1;
                n += 1;
            }
            None => break,
        }
    }
    (v, n, j)
}

plain_fns! {
    fn generic_err(message: String) -> Error { Error::runtime(message, ErrorCode::Generic) }
    fn missing_start_arg() -> Error { Error::runtime("missing argument to \"-start\"", ErrorCode::Generic) }
}

/// Escape regex metacharacters (for Tcl's `***=` literal prefix).
fn regex_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if matches!(
            c,
            '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '|' | '[' | ']' | '{' | '}' | '^' | '$'
        ) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// 把 Tcl ARE 的 `\uHHHH`/`\UHHHHHHHH`/`\xHH` 转成引擎可吃的字面字符
/// （regex crate 只认 `\x{...}`，BT 引擎的 unescape 不认 `\u`）。
/// 合法码点用 `regex_escape` 输出（保持元字符的字面语义）；代理区
/// （U+D800..DFFF）在 Tcl 里永不匹配：类外输出 `(?!)`、类内直接省略。
#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
fn expand_unicode_escapes(pat: &str) -> (String, bool) {
    let b = pat.as_bytes();
    let mut out = String::with_capacity(pat.len());
    let (mut i, mut in_class, mut needs_bt) = (0usize, false, false);
    let (mut paren_stack, mut groups_closed) = (Vec::new(), 0usize);
    while i < b.len() {
        match b[i] {
            b'[' if !in_class => {
                in_class = true;
                out.push('[');
                i += 1;
                continue;
            }
            b'(' if !in_class => {
                paren_stack.push(b.get(i + 1) != Some(&b'?'));
                out.push('(');
                i += 1;
                continue;
            }
            b')' if !in_class => {
                if paren_stack.pop().unwrap_or(false) {
                    groups_closed += 1;
                }
                out.push(')');
                i += 1;
                continue;
            }
            b']' if in_class => {
                in_class = false;
                out.push(']');
                i += 1;
                continue;
            }
            b'\\' => {}
            _ => {
                let ch = pat[i..].chars().next().unwrap();
                out.push(ch);
                i += ch.len_utf8();
                continue;
            }
        }
        let Some(ech) = pat[i + 1..].chars().next() else {
            out.push('\\');
            break;
        };
        if ech.is_ascii_digit() {
            let j = scan_digits(b, i + 2);
            let run = &b[i + 1..j];
            let raw = std::str::from_utf8(run).unwrap_or("");
            let leading_zero = run[0] == b'0';
            let oct_start = (b'0'..=b'7').contains(&run[0]);
            let (val, overflow) = dec_value(run);
            let backref = !in_class
                && !leading_zero
                && (run.len() == 1 || (!overflow && val >= 1 && val <= groups_closed));
            if backref || (!leading_zero && !oct_start) {
                needs_bt |= backref;
                out.push('\\');
                out.push_str(raw);
                i = j;
                continue;
            }
            let n_oct = run
                .iter()
                .take(3)
                .take_while(|d| (b'0'..=b'7').contains(d))
                .count();
            let oct = u32::from_str_radix(std::str::from_utf8(&run[..n_oct]).unwrap_or(""), 8)
                .unwrap_or(0);
            if let Some(c) = char::from_u32(oct) {
                out.push_str(&regex_escape(&c.to_string()));
            }
            for &d in &run[n_oct..] {
                out.push(d as char);
            }
            i = j;
            continue;
        }
        match ech {
            'b' => out.push_str("\\x08"),
            'B' => out.push_str("\\\\"),
            'a' => out.push_str("\\x07"),
            'u' | 'U' | 'x' => {
                let max = match ech {
                    'u' => 4,
                    'U' => 8,
                    _ => 2,
                };
                let (v, n, j) = scan_hex(b, i + 2, max);
                if n == 0 {
                    out.push('\\');
                    out.push(ech);
                    i += 2;
                    continue;
                }
                match char::from_u32(v) {
                    Some(_) => {
                        let ch = rtcl_unicode::surrogate_to_internal(v);
                        out.push_str(&regex_escape(&ch.to_string()));
                    }
                    None if in_class => out.push_str("\\x{10FFFF}"),
                    None => out.push_str("(?!)"),
                }
                i = j;
                continue;
            }
            _ => {
                out.push('\\');
                out.push(ech);
                i += 1 + ech.len_utf8();
                continue;
            }
        }
    }
    (out, needs_bt)
}

/// Quantifier-arrival state for the ARE scan: a quantifier must follow an
/// operand; `?` right after a quantifier is its lazy marker.
#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
#[derive(PartialEq, Clone, Copy)]
enum ArePrev {
    None,
    Operand,
    Quant,
    Lazy,
}

#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
/// 校验一个反斜杠转义（`b[i] == b'\\'`），返回转义后的位置。
/// Tcl 8.6.17 ARE 实测：`\u` 收 1-4 hex、`\U` 收 1-8 hex、`\x` 收
/// 1-2 hex；`\x{...}` **不是** 8.6 语法（invalid escape）；其余字母
/// 转义必须在 Tcl 的已知表内，标点转义按字面。
fn are_escape_end(b: &[u8], i: usize) -> std::result::Result<usize, (&'static str, &'static str)> {
    let err = || ("REG_EESCAPE", "invalid escape \\ sequence");
    check!(i + 1 >= b.len(), err());
    let esc = b[i + 1];
    if matches!(esc, b'u' | b'U' | b'x') {
        let max = match esc {
            b'u' => 4,
            b'U' => 8,
            _ => 2,
        };
        check!(esc == b'x' && b.get(i + 2) == Some(&b'{'), err());
        let (_, n, j) = scan_hex(b, i + 2, max);
        check!(n == 0, err());
        return Ok(j);
    }
    if esc.is_ascii_alphanumeric() && !esc.is_ascii_digit() {
        // 8.6.17：`\z` 不是合法转义（\Z 才是串尾）；字符入口转义含
        // \a（bell）、\b（backspace）、\B（反斜杠）。
        if esc == b'z' || !b"adDsSwWbBAZzmMyYCNceNntrfve".contains(&esc) {
            return Err(err());
        };
    }
    Ok(i + 2)
}

plain_fns! {
    fn are_err(code: &'static str, msg: &'static str) -> Option<(&'static str, String)> { Some((code, msg.to_string())) }
}

/// Left-to-right Tcl-ARE compile-time validation: `Some((REG code,
/// message))` for patterns tclsh's regexp compiler rejects before
/// matching — `regexp {a**} x` → "quantifier operand invalid"
/// (REG_BADRPT), `{a{2,1}}` → REG_BADBR, `{a\}` → REG_EESCAPE, `{[[:foo:]]}`
/// → REG_ECTYPE, unbalanced `(`/`[` → REG_EPAREN/REG_EBRACK.  rtcl's
/// engines alone are more lenient and would silently accept some of
/// these.  Only the six rejection classes are detected; everything else
/// keeps the engines' own behavior.
#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
pub(crate) fn validate_are(pattern: &str) -> Option<(&'static str, String)> {
    const POSIX_CLASSES: &[&str] = &[
        "alnum", "alpha", "blank", "cntrl", "digit", "graph", "lower", "print", "punct", "space",
        "upper", "word", "xdigit", "<", ">",
    ];
    let b = pattern.as_bytes();
    if b.starts_with(b"***=") {
        return None;
    }
    let (mut i, mut prev, mut depth) = (0usize, ArePrev::None, 0usize);
    let (mut paren_stack, mut groups_closed) = (Vec::new(), 0usize);
    while i < b.len() {
        match b[i] {
            b'\\' => {
                let j = match are_escape_end(b, i) {
                    Ok(j) => j,
                    Err((code, msg)) => return are_err(code, msg),
                };
                let esc = b[i + 1];
                if esc.is_ascii_digit() && esc != b'0' {
                    let end = scan_digits(b, i + 2);
                    let (val, overflow) = dec_value(&b[i + 1..end]);
                    if end == i + 2 {
                        if !overflow && val > groups_closed {
                            return are_err("REG_ESUBREG", "invalid backreference number");
                        }
                    } else if (overflow || val > groups_closed) && !(b'0'..=b'7').contains(&esc) {
                        return are_err("REG_EESCAPE", "invalid escape \\ sequence");
                    }
                    i = end;
                } else {
                    i = j;
                }
                prev = ArePrev::Operand;
            }
            b'[' => {
                let mut j = i + 1;
                if b.get(j) == Some(&b'^') {
                    j += 1;
                }
                if b.get(j) == Some(&b']') {
                    j += 1;
                }
                let mut closed = false;
                while j < b.len() {
                    if b[j] == b']' {
                        closed = true;
                        j += 1;
                        break;
                    }
                    if b[j] == b'[' && b.get(j + 1) == Some(&b':') {
                        if let Some(rel) = b[j + 2..].windows(2).position(|w| w == b":]") {
                            let name = String::from_utf8_lossy(&b[j + 2..j + 2 + rel]);
                            if !POSIX_CLASSES.contains(&name.as_ref()) {
                                return are_err("REG_ECTYPE", "invalid character class");
                            }
                            j += rel + 4;
                            continue;
                        }
                    }
                    if b[j] == b'\\' {
                        let nj = match are_escape_end(b, j) {
                            Ok(nj) => nj,
                            Err((code, msg)) => return are_err(code, msg),
                        };
                        let esc = b[j + 1];
                        if esc.is_ascii_digit() && esc != b'0' {
                            let k = scan_digits(b, j + 2);
                            if k == j + 2 || !(b'0'..=b'7').contains(&esc) {
                                return are_err("REG_EESCAPE", "invalid escape \\ sequence");
                            }
                        }
                        j = nj;
                    } else {
                        j += 1;
                    }
                }
                if !closed {
                    return are_err("REG_EBRACK", "brackets [] not balanced");
                }
                i = j;
                prev = ArePrev::Operand;
            }
            b'(' => {
                if i + 2 < b.len() && b[i + 1] == b'?' && b[i + 2] == b'<' {
                    return are_err("REG_BADRPT", "quantifier operand invalid");
                }
                paren_stack.push(b.get(i + 1) != Some(&b'?'));
                depth += 1;
                i += 1;
                prev = ArePrev::None;
            }
            b')' => {
                if depth == 0 {
                    return are_err("REG_EPAREN", "parentheses () not balanced");
                }
                depth -= 1;
                if paren_stack.pop().unwrap_or(false) {
                    groups_closed += 1;
                }
                i += 1;
                prev = ArePrev::Operand;
            }
            b'*' | b'+' => {
                if prev != ArePrev::Operand {
                    return are_err("REG_BADRPT", "quantifier operand invalid");
                }
                prev = ArePrev::Quant;
                i += 1;
            }
            b'?' => match prev {
                ArePrev::Operand | ArePrev::Quant => {
                    prev = if prev == ArePrev::Operand {
                        ArePrev::Quant
                    } else {
                        ArePrev::Lazy
                    };
                    i += 1;
                }
                ArePrev::None if i > 0 && b[i - 1] == b'(' => {
                    i += if b.get(i + 1) == Some(&b':') { 2 } else { 1 };
                }
                _ => return are_err("REG_BADRPT", "quantifier operand invalid"),
            },
            b'{' if prev == ArePrev::Operand => {
                let mut j = i + 1;
                let (mut m, mut m_len) = (0usize, 0usize);
                while j < b.len() && b[j].is_ascii_digit() {
                    m = m * 10 + (b[j] - b'0') as usize;
                    j += 1;
                    m_len += 1;
                }
                let mut n: Option<usize> = None;
                let mut well_formed = m_len > 0;
                if b.get(j) == Some(&b',') {
                    well_formed = true;
                    j += 1;
                    let (mut nv, mut n_len) = (0usize, 0usize);
                    while j < b.len() && b[j].is_ascii_digit() {
                        nv = nv * 10 + (b[j] - b'0') as usize;
                        j += 1;
                        n_len += 1;
                    }
                    if n_len > 0 {
                        n = Some(nv);
                    }
                }
                if well_formed && b.get(j) == Some(&b'}') {
                    if n.is_some_and(|nv| m > nv) {
                        return are_err("REG_BADBR", "invalid repetition count(s)");
                    }
                    i = j + 1;
                    prev = ArePrev::Quant;
                } else {
                    i += 1;
                    prev = ArePrev::Operand;
                }
            }
            b'|' => {
                i += 1;
                prev = ArePrev::None;
            }
            _ => {
                i += 1;
                prev = ArePrev::Operand;
            }
        }
    }
    if depth > 0 {
        return are_err("REG_EPAREN", "parentheses () not balanced");
    }
    None
}

/// `compile_engine` plus tclsh's compile-failure contract: an ARE the
/// validator rejects yields exactly tclsh's message ("couldn't compile
/// regular expression pattern: ...") and a `REGEXP REG_* {...}`
/// errorCode.
#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
pub(crate) fn compile_engine_tc(
    interp: &mut Interp,
    pattern: &str,
    o: ReOpts,
) -> std::result::Result<Engine, String> {
    // A pattern that is plain text is matched by a search (see
    // [`Engine::Literal`]); everything below is for the rest.
    #[cfg(feature = "regexp")]
    if let Some(text) = literal_text(pattern, o) {
        return Ok(Engine::Literal(Box::new(LiteralPat {
            text,
            icase: o.nocase,
            fallback: Box::new(compile_real(interp, pattern, o)?),
        })));
    }
    compile_real(interp, pattern, o)
}

/// [`compile_engine_tc`] for a pattern with syntax in it.
#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
fn compile_real(
    interp: &mut Interp,
    pattern: &str,
    o: ReOpts,
) -> std::result::Result<Engine, String> {
    // M5：默认整条 regexp/regsub 路径走 Spencer 移植（其 parser 自带
    // tclsh 同源的校验与 REG_* 码）；lite 构建保持单一 regex_lite。
    #[cfg(all(feature = "regexp", feature = "regexp-spencer"))]
    if super::regexp_spencer::engine_selected() {
        return match super::regexp_spencer::compile(pattern, spencer_options(o)) {
            Ok(prog) => Ok(Engine::Spencer(Box::new(prog))),
            Err(e) => {
                super::list::set_error_code(interp, &ec::regexp(&e.code, &e.message));
                Err(format!(
                    "cannot compile regular expression pattern: {}",
                    e.message
                ))
            }
        };
    }
    if let Some((code, msg)) = validate_are(pattern) {
        super::list::set_error_code(interp, &ec::regexp(&code, &msg));
        return Err(format!(
            "cannot compile regular expression pattern: {}",
            msg
        ));
    }
    let (expanded_pattern, needs_bt) = expand_unicode_escapes(pattern);
    let pattern = expanded_pattern.as_str();
    #[cfg(feature = "regexp")]
    {
        if needs_bt || uses_tcl_unicode_classes(pattern) {
            return super::regexp_bt::bt_compile(pattern, o).map(Engine::Full);
        }
        let built = build_pattern(pattern, o);
        match regex::Regex::new(&built) {
            Err(fe) => super::regexp_bt::bt_compile(pattern, o)
                .map(Engine::Full)
                .map_err(|_| fe.to_string()),
            Ok(re) => {
                let anch = if has_string_anchor(pattern) {
                    Some(regex::Regex::new(&built.replace("\\A", "^")).map_err(|e| e.to_string())?)
                } else {
                    None
                };
                Ok(Engine::Fast { re, anch })
            }
        }
    }
    #[cfg(all(feature = "regexp-lite", not(feature = "regexp")))]
    {
        let _ = needs_bt;
        let built = build_pattern(pattern, o);
        let re = regex_lite::Regex::new(&built).map_err(|e| e.to_string())?;
        let anch = if has_string_anchor(pattern) {
            Some(regex_lite::Regex::new(&built.replace("\\A", "^")).map_err(|e| e.to_string())?)
        } else {
            None
        };
        Ok(Engine { re, anch })
    }
}

/// The text a pattern that is plain text matches — or `None` for a
/// pattern with any of the syntax in it.  With `-expanded`, blanks and
/// `#` are not themselves; the case folding of a non-ASCII character is
/// the engine's to do.
#[cfg(feature = "regexp")]
fn literal_text(pattern: &str, o: ReOpts) -> Option<String> {
    when!(let Some(rest) = pattern.strip_prefix("***="), return Some(rest.to_string()));
    ret_if!(o.expanded || (o.nocase && !pattern.is_ascii()), None);
    let plain = !pattern.chars().any(|c| {
        matches!(
            c,
            '\\' | '.' | '[' | ']' | '{' | '}' | '(' | ')' | '*' | '+' | '?' | '^' | '$' | '|'
        )
    });
    plain.then(|| pattern.to_string())
}

// Compiled engines by pattern and flags, the most recently used first.
//
// tclsh keeps a pattern's compiled form in the pattern object itself; a
// rtcl `Value` has no place for it, and every `regexp`, `regsub`, `lsort
// -regexp` compiled its pattern again on each call — most of the cost of
// a call on a short string.  An engine depends on nothing but the pattern
// and the flags, so engines are shared by every interpreter of the thread.
#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
thread_local! {
    static ENGINES: std::cell::RefCell<Vec<(String, u8, std::rc::Rc<CachedEngine>)>> =
        std::cell::RefCell::new(Vec::new());
    /// The Spencer matchers, by the engine they were built for.  A
    /// matcher carries the pattern's DFA colour table, which costs
    /// microseconds to build — and was built for every single call.
    #[cfg(all(feature = "regexp", feature = "regexp-spencer"))]
    static MATCHERS: std::cell::RefCell<Vec<(u64, super::regexp_spencer::matcher::Matcher)>> =
        std::cell::RefCell::new(Vec::new());
    /// The next engine's number (odd, so never 0 after a wrap).
    #[cfg(any(feature = "regexp", feature = "regexp-lite"))]
    static NEXT_SERIAL: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
}

/// How many compiled engines, and matchers, are kept.
#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
const ENGINE_CACHE_SIZE: usize = 16;

/// A compiled engine with the number that tells its matchers from
/// another pattern's.  Numbers are never reused, so a matcher that
/// outlived its engine in the pool matches no later engine.
#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
pub(crate) struct CachedEngine {
    serial: u64,
    engine: Engine,
}

#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
impl std::ops::Deref for CachedEngine {
    type Target = Engine;

    fn deref(&self) -> &Engine {
        &self.engine
    }
}

/// Take the matcher pooled for `serial`, if any.
#[cfg(all(feature = "regexp", feature = "regexp-spencer"))]
fn matcher_take(serial: Option<u64>) -> Option<super::regexp_spencer::matcher::Matcher> {
    let serial = serial?;
    MATCHERS.with(|pool| {
        let mut pool = pool.borrow_mut();
        let at = pool.iter().position(|(s, _)| *s == serial)?;
        Some(pool.swap_remove(at).1)
    })
}

/// Pool `matcher` for `serial` (the least recently taken one is dropped
/// when the pool is full).
#[cfg(all(feature = "regexp", feature = "regexp-spencer"))]
fn matcher_give_back(serial: Option<u64>, matcher: super::regexp_spencer::matcher::Matcher) {
    if let Some(serial) = serial {
        MATCHERS.with(|pool| {
            let mut pool = pool.borrow_mut();
            when!(pool.len() >= ENGINE_CACHE_SIZE, pool.pop());
            pool.push((serial, matcher));
        });
    }
}

#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
fn flag_bits(o: ReOpts) -> u8 {
    (o.nocase as u8)
        | ((o.expanded as u8) << 1)
        | ((o.lineanchor as u8) << 2)
        | ((o.linestop as u8) << 3)
}

#[derive(Default)]
struct ReFlags {
    nocase: bool,
    all: bool,
    expanded: bool,
    lineanchor: bool,
    linestop: bool,
    start: Option<String>,
}

impl ReFlags {
    fn apply(&mut self, opt: &str) -> bool {
        match opt {
            "-nocase" => self.nocase = true,
            "-all" => self.all = true,
            "-expanded" => self.expanded = true,
            "-line" => {
                self.lineanchor = true;
                self.linestop = true;
            }
            "-lineanchor" => self.lineanchor = true,
            "-linestop" => self.linestop = true,
            _ => return false,
        }
        true
    }

    fn opts(&self) -> ReOpts {
        ReOpts {
            nocase: self.nocase,
            expanded: self.expanded,
            lineanchor: self.lineanchor,
            linestop: self.linestop,
        }
    }
}

/// Resolve `-start` and compile the pattern for a scan.
#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
fn scan_setup(
    interp: &mut Interp,
    pattern: &str,
    opts: ReOpts,
    full: &str,
    start: Option<&str>,
) -> Result<(std::rc::Rc<CachedEngine>, usize, usize)> {
    let char_len = char_len(full);
    let char_start = match start {
        Some(s) => parse_start_index(s, char_len).map_err(generic_err)?,
        None => 0,
    };
    let eng = compile_cached(interp, pattern, opts).map_err(generic_err)?;
    Ok((eng, char_len, char_start))
}

/// [`compile_engine_tc`] through the cache: the same errors, and on
/// success a program that is reused while the pattern stays in use.
#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
pub(crate) fn compile_engine_cached(
    interp: &mut Interp,
    pattern: &str,
    nocase: bool,
    expanded: bool,
    lineanchor: bool,
    linestop: bool,
) -> std::result::Result<std::rc::Rc<CachedEngine>, String> {
    compile_cached(
        interp,
        pattern,
        ReOpts {
            nocase,
            expanded,
            lineanchor,
            linestop,
        },
    )
}

#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
pub(crate) fn compile_cached(
    interp: &mut Interp,
    pattern: &str,
    o: ReOpts,
) -> std::result::Result<std::rc::Rc<CachedEngine>, String> {
    let flags = flag_bits(o);
    let hit = ENGINES.with(|cache| {
        let mut cache = cache.borrow_mut();
        let at = cache
            .iter()
            .position(|(p, f, _)| *f == flags && p == pattern)?;
        let hit = cache[at].2.clone();
        // The most recently used first, and dropped last.
        cache.swap(0, at);
        Some(hit)
    });
    when!(let Some(hit) = hit, return Ok(hit));
    // Numbers start at 1: 0 is what a cache with no engine asks for.
    let serial = NEXT_SERIAL.with(|n| {
        let next = n.get().wrapping_add(1) | 1;
        n.set(next);
        next
    });
    let engine = std::rc::Rc::new(CachedEngine {
        serial,
        engine: compile_engine_tc(interp, pattern, o)?,
    });
    ENGINES.with(|cache| {
        let mut cache = cache.borrow_mut();
        cache.insert(0, (pattern.to_string(), flags, engine.clone()));
        cache.truncate(ENGINE_CACHE_SIZE);
    });
    Ok(engine)
}

/// Compile and collect matches for regexp/regsub (the two commands differ
/// only in -start clamping and the -all end condition).
#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
fn scan_matches(
    interp: &mut Interp,
    pattern: &str,
    opts: ReOpts,
    full: &str,
    start: Option<&str>,
    all: bool,
    regexp_style: bool,
) -> Result<(
    std::rc::Rc<CachedEngine>,
    usize,
    usize,
    i64,
    Vec<GroupRanges>,
)> {
    let (eng, char_len, char_start) = scan_setup(interp, pattern, opts, full, start)?;
    let virtual_start = regexp_style && char_start > char_len;
    let effective_start = if regexp_style {
        char_start.min(char_len)
    } else {
        char_start
    };
    let index_delta = if regexp_style {
        (char_start - effective_start) as i64
    } else {
        0
    };
    let mut char_cache = CharCache::for_engine(&eng);
    let attempt = |p: usize| -> Option<GroupRanges> {
        let ss = if virtual_start { char_start } else { p };
        engine_attempt(&eng, full, p, ss, &mut char_cache)
    };
    let matches = collect_matches(full, attempt, char_len, effective_start, all, !regexp_style);
    check_match_finished(interp)?;
    Ok((eng, char_len, char_start, index_delta, matches))
}

/// 命令行开关 → Spencer `Options`。`-line` 同时置 nlanch/nlstop。
#[cfg(feature = "regexp-spencer")]
fn spencer_options(o: ReOpts) -> super::regexp_spencer::Options {
    super::regexp_spencer::Options {
        icase: o.nocase,
        expanded: o.expanded,
        nlanch: o.lineanchor,
        nlstop: o.linestop,
        ..Default::default()
    }
}

/// Build regex pattern string from flags.  Tcl's newline sensitivity
/// differs from Rust's defaults: by default `.` matches newline (Rust's
/// `(?s)`), `-linestop` restores Rust's plain behavior, and
/// `-lineanchor`/`-line` make `^`/`$` match at line boundaries (`(?m)`).
/// A leading `***=` makes the rest of the pattern a literal string.
#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
pub(crate) fn build_pattern(pattern: &str, o: ReOpts) -> String {
    let pattern = match pattern.strip_prefix("***=") {
        Some(rest) => regex_escape(rest),
        None => pattern.to_string(),
    };
    let mut prefix = String::new();
    when!(o.nocase, prefix.push_str("(?i)"));
    when!(o.expanded, prefix.push_str("(?x)"));
    when!(o.lineanchor, prefix.push_str("(?m)"));
    when!(!o.linestop, prefix.push_str("(?s)"));
    format!("{}{}", prefix, pattern)
}

/// The dual regex engine: the `regex` crate is the fast path; patterns it
/// refuses (backreferences, look-around, `\m\M\y\Y`, `(?b)` BRE mode,
/// literal braces) fall back to the hand-rolled backtracking engine in
/// [`super::regexp_bt`], which implements Tcl ARE semantics.
#[cfg(feature = "regexp")]
pub(crate) enum Engine {
    Fast {
        re: regex::Regex,
        anch: Option<regex::Regex>,
    },
    Full(super::regexp_bt::BtProg),
    /// Henry Spencer 引擎 Rust 移植（M5：feature `regexp-spencer`
    /// + `RTCL_REGEX_ENGINE=spencer` 灰度路由）。
    #[cfg(feature = "regexp-spencer")]
    Spencer(Box<super::regexp_spencer::Prog>),
    /// A pattern that is plain text: matching it is looking for that
    /// text.  The engine proper costs several microseconds a call on a
    /// short string (a char table of the text, a matcher); a search costs
    /// tens of nanoseconds.  `fallback` is the compiled engine, for the
    /// one thing the search does not do — case-insensitive matching
    /// against text that is not all ASCII.
    Literal(Box<LiteralPat>),
}

/// See [`Engine::Literal`].
#[cfg(feature = "regexp")]
pub(crate) struct LiteralPat {
    text: String,
    icase: bool,
    fallback: Box<Engine>,
}

/// The byte offset where `lit` matches in `hay`; `Err(())` when the match
/// is the fallback engine's to find (a case-insensitive pattern against
/// text that is not all ASCII).
#[cfg(feature = "regexp")]
fn literal_find(hay: &str, lit: &LiteralPat) -> Option<std::result::Result<usize, ()>> {
    ret_if!(!lit.icase, Some(Ok(hay.find(lit.text.as_str())?)));
    ret_if!(!hay.is_ascii(), Some(Err(())));
    let (h, n) = (hay.as_bytes(), lit.text.as_bytes());
    // The empty text matches where the search starts.
    ret_if!(n.is_empty(), Some(Ok(0)));
    let first = n[0];
    let mut from = 0;
    while let Some(at) = h[from..]
        .iter()
        .position(|b| b.eq_ignore_ascii_case(&first))
    {
        let at = from + at;
        if h[at..].len() >= n.len() && h[at..at + n.len()].eq_ignore_ascii_case(n) {
            return Some(Ok(at));
        }
        from = at + 1;
    }
    None
}

/// Does the pattern use constructs whose membership follows tclsh's Unicode
/// category tables? POSIX `[[:class:]]` bracket classes are ASCII-only in the
/// `regex` crate but Unicode-aware in Tcl, and `\w`/`\W`/`\s`/`\S` disagree
/// with Tcl's tables on marks, format chars and connector punctuation —
/// such patterns are routed to the backtracking engine, which shares
/// `crate::interp::unicode` with `string is`.
#[cfg(feature = "regexp")]
fn uses_tcl_unicode_classes(pat: &str) -> bool {
    scan_bytes(
        pat.as_bytes(),
        |b, i, _| matches!(b.get(i + 1), Some(b'w' | b'W' | b's' | b'S')),
        |b, i, in_class| in_class && b[i] == b':' && i >= 2 && b[i - 1] == b'[',
    )
}

/// `-all` 扫描期间复用的字符/字节偏移与 Matcher（DFA 缓存）缓存。
/// 避免每个起点都从 UTF-8 重建 Vec<char>、重建 DFA 缓存。
#[cfg(all(feature = "regexp-spencer", feature = "regexp"))]
pub(crate) struct CharCache {
    text: Option<(Vec<char>, Vec<usize>)>,
    matcher: Option<super::regexp_spencer::matcher::Matcher>,
    /// 全串是否 ASCII（必需字符预过滤可用字节 memchr 快路径）。
    ascii: Option<bool>,
    /// The engine this cache serves, in the matcher pool.
    serial: Option<u64>,
    /// Only the text's first characters are tabulated (see
    /// [`CharCache::load`]); the byte after them is the table's last entry.
    partial: bool,
}

/// How many characters of a long text are tabulated before it is known
/// whether the match needs any more.
#[cfg(all(feature = "regexp-spencer", feature = "regexp"))]
const PREFIX_CHARS: usize = 1024;

#[cfg(all(feature = "regexp-spencer", feature = "regexp"))]
impl CharCache {
    pub(crate) fn new() -> CharCache {
        CharCache {
            text: None,
            matcher: None,
            ascii: None,
            serial: None,
            partial: false,
        }
    }

    /// Tabulate `full` — or, when it is long, only its first characters:
    /// an anchored or an early match never looks further, and tabulating
    /// 40KB cost microseconds on every call.
    fn load(&mut self, full: &str) {
        let mut chars: Vec<char> = Vec::with_capacity(PREFIX_CHARS + 1);
        let mut byte_at: Vec<usize> = Vec::with_capacity(PREFIX_CHARS + 2);
        self.partial = false;
        for (b, c) in full.char_indices() {
            if chars.len() == PREFIX_CHARS {
                self.partial = true;
                break;
            }
            chars.push(c);
            byte_at.push(b);
        }
        // The byte after the last character tabulated.
        byte_at.push(match chars.last() {
            Some(c) => byte_at[byte_at.len() - 1] + c.len_utf8(),
            None => full.len(),
        });
        self.text = Some((chars, byte_at));
    }

    /// Tabulate all of `full`.
    fn load_all(&mut self, full: &str) {
        let chars: Vec<char> = full.chars().collect();
        let mut byte_at: Vec<usize> = full.char_indices().map(|(b, _)| b).collect();
        byte_at.push(full.len());
        self.partial = false;
        self.text = Some((chars, byte_at));
    }

    /// A cache for one call on `engine`: its matcher comes from the pool
    /// and goes back there when the call is over.
    pub(crate) fn for_engine(engine: &CachedEngine) -> CharCache {
        let mut cache = CharCache::new();
        cache.serial = Some(engine.serial);
        cache
    }
}

#[cfg(all(feature = "regexp-spencer", feature = "regexp"))]
impl Drop for CharCache {
    fn drop(&mut self) {
        when!(let Some(matcher) = self.matcher.take(), matcher_give_back(self.serial, matcher));
    }
}

#[cfg(not(all(feature = "regexp-spencer", feature = "regexp")))]
pub(crate) struct CharCache;

#[cfg(not(all(feature = "regexp-spencer", feature = "regexp")))]
impl CharCache {
    pub(crate) fn new() -> CharCache {
        CharCache
    }

    /// No matcher to pool here: the cache is a placeholder.
    #[cfg(any(feature = "regexp", feature = "regexp-lite"))]
    pub(crate) fn for_engine(_engine: &CachedEngine) -> CharCache {
        CharCache
    }
}

/// One match attempt of the Spencer program, on the text `cache`
/// tabulated for it.
#[cfg(feature = "regexp-spencer")]
fn spencer_attempt(
    prog: &super::regexp_spencer::Prog,
    full_string: &str,
    p: usize,
    search_start: usize,
    cache: &mut CharCache,
) -> Option<GroupRanges> {
    when!(cache.text.is_none(), cache.load(full_string));
    if cache.matcher.is_none() {
        cache.matcher = Some(
            matcher_take(cache.serial)
                .unwrap_or_else(|| super::regexp_spencer::matcher::Matcher::new(prog)),
        );
    }
    let (chars, byte_at) = cache.text.as_ref().unwrap();
    // 必需字面预过滤：ASCII 非 -nocase 用 str::contains
    // （memmem）；否则退回必需字符/折叠变体检查。
    if cache.ascii.is_none() {
        cache.ascii = Some(full_string.is_ascii());
    };
    let ascii = cache.ascii == Some(true);
    let from = p.min(chars.len());
    let mut filtered = false;
    if !prog.icase {
        if let Some(lit) = &prog.required_literal {
            let found = if ascii {
                full_string[byte_at[from]..].contains(lit.as_str())
            } else {
                let lc: Vec<char> = lit.chars().collect();
                chars[from..].windows(lc.len()).any(|w| w == lc.as_slice())
            };
            ret_if!(!found, None);
            filtered = true;
        }
    }
    if !filtered {
        if let Some(c) = prog.required_char {
            let found = if ascii && c.is_ascii() {
                let suffix = &full_string[byte_at[from]..];
                let mut hit = suffix.contains(c);
                if !hit && prog.icase {
                    hit = suffix.contains(c.to_ascii_lowercase())
                        || suffix.contains(c.to_ascii_uppercase());
                }
                hit
            } else {
                chars[from..].iter().any(|&ch| {
                    ch == c
                        || (prog.icase
                            && (ch.to_lowercase().next() == Some(c)
                                || ch.to_uppercase().next() == Some(c)))
                })
            };
            ret_if!(!found, None);
        }
    }
    let matcher = cache.matcher.as_mut().unwrap();
    // 无捕获组时跳过 dissect，只取整体 span（常见类/字面模式
    // 的 -all 热路径）。
    if prog.nsubs == 0 {
        let m = matcher.find(prog, chars, p, search_start)?;
        return Some(vec![Some((byte_at[m.start], byte_at[m.end]))]);
    }
    let caps = super::regexp_spencer::captures::exec_with(prog, chars, p, search_start, matcher)?;
    Some(
        caps.spans
            .into_iter()
            .map(|g| g.map(|(s, e)| (byte_at[s], byte_at[e])))
            .collect(),
    )
}

/// Attempt one match at char index `p` of `full_string`; returns capture
/// ranges in full-string byte offsets, group 0 first.  `search_start` is
/// the `-start` char offset: `\A` binds it (Spencer Bot assertion), while
/// `^` stays anchored to absolute position 0.
#[cfg(feature = "regexp")]
pub(crate) fn engine_attempt(
    eng: &Engine,
    full_string: &str,
    p: usize,
    search_start: usize,
    cache: &mut CharCache,
) -> Option<GroupRanges> {
    let _ = &cache;
    match eng {
        #[cfg(feature = "regexp-spencer")]
        Engine::Spencer(prog) => {
            // A search over the text's first characters can answer for the
            // whole text only when nothing in the pattern looks past a
            // match's end (a lookahead, a backreference).  With such a
            // pattern the whole text is tabulated from the start.
            let closed = prog.lacons.is_empty() && !prog.has_backref;
            when!(cache.partial && !closed, cache.load_all(full_string));
            let found = spencer_attempt(prog, full_string, p, search_start, cache);
            ret_if!(!cache.partial, found);
            // …and then only when the match ends well inside them.
            let cut = cache
                .text
                .as_ref()
                .map_or(0, |(_, byte_at)| byte_at[PREFIX_CHARS]);
            let inside = found
                .as_ref()
                .and_then(|g| g.first().and_then(|range| *range))
                .is_some_and(|(_, e)| e < cut);
            ret_if!(found.is_some() && inside, found);
            // Looked for again in the whole text.  The first attempt goes
            // whole — its running out of budget included: the attempt that
            // counts is the one on the whole text.
            let _ = super::regexp_spencer::take_over_budget();
            cache.load_all(full_string);
            spencer_attempt(prog, full_string, p, search_start, cache)
        }
        Engine::Literal(lit) => {
            let off = char_to_byte(full_string, p);
            match literal_find(&full_string[off..], lit) {
                Some(Ok(at)) => Some(vec![Some((off + at, off + at + lit.text.len()))]),
                Some(Err(())) => engine_attempt(&lit.fallback, full_string, p, search_start, cache),
                None => None,
            }
        }
        Engine::Full(prog) => {
            let off = char_to_byte(full_string, p);
            super::regexp_bt::bt_caps_at(prog, &full_string[off..]).map(|groups| {
                groups
                    .into_iter()
                    .map(|g| g.map(|(s, e)| (s + off, e + off)))
                    .collect()
            })
        }
        Engine::Fast { re, anch } => match anch {
            Some(ra) => anchored_caps(ra, full_string, p),
            None => regex_caps_at(re, full_string, char_to_byte(full_string, p)),
        },
    }
}

#[cfg(feature = "regexp")]
pub(crate) fn engine_is_match(eng: &Engine, s: &str) -> bool {
    match eng {
        Engine::Fast { re, .. } => re.is_match(s),
        Engine::Full(p) => super::regexp_bt::bt_is_match(p, s),
        #[cfg(feature = "regexp-spencer")]
        Engine::Spencer(p) => super::regexp_spencer::is_match(p, s, 0),
        Engine::Literal(lit) => match literal_find(s, lit) {
            Some(Ok(_)) => true,
            Some(Err(())) => engine_is_match(&lit.fallback, s),
            None => false,
        },
    }
}

#[cfg(feature = "regexp")]
pub(crate) fn engine_group_count(eng: &Engine, pattern: &str) -> usize {
    match eng {
        Engine::Fast { .. } => count_groups(pattern),
        Engine::Full(p) => p.ngroups,
        #[cfg(feature = "regexp-spencer")]
        Engine::Spencer(p) => p.nsubs,
        Engine::Literal(_) => 0,
    }
}

/// regexp-lite build (small-WASM path): single regex_lite engine, no
/// backtracking fallback — a pattern regex_lite refuses is a compile
/// error, mirroring the pre-dual-engine lite behavior.
#[cfg(all(feature = "regexp-lite", not(feature = "regexp")))]
pub(crate) struct Engine {
    re: regex_lite::Regex,
    anch: Option<regex_lite::Regex>,
}

/// A matcher that ran out of its budget did not finish: report it instead
/// of passing its partial answer off as a result (`regexp {a+()\1x}` over
/// 2,000 characters used to answer 0 where the pattern matches).
#[cfg(not(feature = "regexp-spencer"))]
fn check_match_finished(_interp: &mut Interp) -> Result<()> {
    Ok(())
}

#[cfg(all(
    feature = "regexp-spencer",
    any(feature = "regexp", feature = "regexp-lite")
))]
fn check_match_finished(interp: &mut Interp) -> Result<()> {
    ok_if!(!super::regexp_spencer::take_over_budget(), ());
    super::list::set_error_code(
        interp,
        ec::REGEXP_REG_ESPACE_REGULAR_EXPRESSION_MATCH_IS_TOO_COMPLEX,
    );
    Err(err!(@s Generic, "regular expression match is too complex"))
}

/// Attempt one match at char index `p` of `full_string`; returns capture
/// ranges in full-string byte offsets, group 0 first.
#[cfg(all(feature = "regexp-lite", not(feature = "regexp")))]
pub(crate) fn engine_attempt(
    eng: &Engine,
    full_string: &str,
    p: usize,
    _search_start: usize,
    _cache: &mut CharCache,
) -> Option<GroupRanges> {
    match &eng.anch {
        Some(ra) => anchored_caps(ra, full_string, p),
        None => regex_caps_at(&eng.re, full_string, char_to_byte(full_string, p)),
    }
}

#[cfg(all(feature = "regexp-lite", not(feature = "regexp")))]
pub(crate) fn engine_group_count(_eng: &Engine, pattern: &str) -> usize {
    count_groups(pattern)
}

/// Parse a `-start` index with Tcl's index grammar
/// (`integer?[+-]integer?` or `end?[+-]integer?`).  tclsh resolves
/// `end` to the string *length* here (not length-1), so `-start end-1`
/// points at the last character.
/// Tcl 索引整数语法：可选符号 + C 风格进制（0x/0o/0b/前导 0 八进制），
/// 返回 i64；最终由 `wrap_tcl_index` 做 32 位回绕（tclsh 行为）。
/// （不 gate：regexp-lite-only 构建的 `-start` 路径也用；无 regexp 构建
/// 由调用方的 cfg 覆盖。）
#[cfg_attr(
    not(any(feature = "regexp", feature = "regexp-lite")),
    allow(dead_code)
)]
fn parse_index_int(t: &str) -> Option<i64> {
    ret_if!(t.is_empty(), None);
    let (neg, body) = match t.as_bytes()[0] {
        b'+' => (false, &t[1..]),
        b'-' => (true, &t[1..]),
        _ => (false, t),
    };
    ret_if!(body.is_empty(), None);
    let (radix, digits) = if body.len() > 1 && body.as_bytes()[0] == b'0' {
        match body.as_bytes()[1] | 0x20 {
            b'x' => (16, &body[2..]),
            b'o' => (8, &body[2..]),
            b'b' => (2, &body[2..]),
            _ => (8, &body[1..]),
        }
    } else {
        (10, body)
    };
    ret_if!(digits.is_empty(), None);
    let mut v: u64 = 0;
    for c in digits.chars() {
        let d = c.to_digit(radix)? as u64;
        v = v.checked_mul(radix as u64)?.checked_add(d)?;
    }
    Some(if neg { -(v as i64) } else { v as i64 })
}

/// tclsh 的 -start 解析结果是 32 位整数：|v| <= 2^32-1 时按 i32 回绕，
/// 超出则报 bad index（`-2147483649`→2147483647、`4294967296`→错误）。
fn wrap_tcl_index(v: i64) -> Option<i64> {
    const LIMIT: i64 = 4_294_967_295;
    if v < -LIMIT || v > LIMIT {
        None
    } else {
        Some(v as i32 as i64)
    }
}

/// Parse a `-start` index with Tcl's index grammar
/// (`integer?[+-]integer?` or `end?[+-]integer?`).  tclsh resolves
/// `end` to the string *length* here (not length-1), so `-start end-1`
/// points at the last character.
fn parse_start_index(s: &str, len: usize) -> std::result::Result<usize, String> {
    let bad = || {
        format!(
            "bad index \"{}\": must be integer?[+-]integer? or end?[+-]integer?",
            s
        )
    };
    let t = s.trim_matches(|c: char| c.is_ascii_whitespace());
    if t.is_empty() {
        return Err(bad());
    }
    let idx = if let Some(rest) = t.strip_prefix("end") {
        let base = len as i64;
        if rest.is_empty() {
            base
        } else {
            let op = rest.as_bytes()[0];
            if op != b'+' && op != b'-' {
                return Err(bad());
            }
            let n = parse_index_int(&rest[1..]).ok_or_else(bad)?;
            if op == b'+' {
                base + n
            } else {
                base - n
            }
        }
    } else if let Some(v) = parse_index_int(t) {
        v
    } else {
        let mut found = None;
        for (i, c) in t.char_indices() {
            if i == 0 || (c != '+' && c != '-') {
                continue;
            }
            if let (Some(head), Some(tail)) =
                (parse_index_int(&t[..i]), parse_index_int(&t[i + 1..]))
            {
                found = Some(if c == '+' { head + tail } else { head - tail });
                break;
            }
        }
        found.ok_or_else(bad)?
    };
    let v = wrap_tcl_index(idx).ok_or_else(bad)?;
    Ok(v.max(0) as usize)
}

#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
/// Byte offset of char index `ci` (clamped to the string length).
fn char_to_byte(s: &str, ci: usize) -> usize {
    // Bytes are characters for most texts (the scan below walks up to
    // the offset each time).
    ret_if!(s.is_ascii(), ci.min(s.len()));
    s.char_indices().nth(ci).map(|(b, _)| b).unwrap_or(s.len())
}

/// The length of `s` in characters.
fn char_len(s: &str) -> usize {
    if s.is_ascii() {
        s.len()
    } else {
        s.chars().count()
    }
}

/// What a match's groups read as: the texts, or (with `indices`) one
/// `{start end}` pair of character indices per group, the end inclusive.
#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
pub(crate) fn group_values(s: &str, groups: &GroupRanges, indices: bool) -> Vec<Value> {
    groups
        .iter()
        .map(|g| match g {
            Some((start, end)) if indices => Value::from_str(&format!(
                "{} {}",
                byte_to_char(s, *start),
                byte_to_char(s, *end) as i64 - 1
            )),
            Some((start, end)) => Value::from_str(&s[*start..*end]),
            None if indices => Value::from_str("-1 -1"),
            None => Value::empty(),
        })
        .collect()
}

#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
impl CachedEngine {
    /// Whether `engine` matches anywhere in `s` — through the pool, so
    /// that a caller matching it item by item (`lsort -regexp`) does not
    /// rebuild a matcher each time.
    pub(crate) fn is_match(&self, s: &str) -> bool {
        #[cfg(all(feature = "regexp", feature = "regexp-spencer"))]
        if let Engine::Spencer(prog) = &self.engine {
            let mut matcher = matcher_take(Some(self.serial))
                .unwrap_or_else(|| super::regexp_spencer::matcher::Matcher::new(prog));
            let found = matcher
                .find(prog, &s.chars().collect::<Vec<_>>(), 0, 0)
                .is_some();
            matcher_give_back(Some(self.serial), matcher);
            return found;
        }
        #[cfg(feature = "regexp")]
        {
            engine_is_match(&self.engine, s)
        }
        #[cfg(not(feature = "regexp"))]
        {
            self.first_match(s).is_some()
        }
    }

    /// The groups of the first match in `s`, as byte ranges into `s` —
    /// for the callers outside the `regexp` command (`switch -regexp`),
    /// so that they match by the same engine it does.
    pub(crate) fn first_match(&self, s: &str) -> Option<GroupRanges> {
        #[cfg(all(feature = "regexp-spencer", feature = "regexp"))]
        let mut cache = CharCache::for_engine(self);
        #[cfg(not(all(feature = "regexp-spencer", feature = "regexp")))]
        let mut cache = CharCache::new();
        engine_attempt(&self.engine, s, 0, 0, &mut cache)
    }
}

#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
/// Char index of byte offset `bi` (which must lie on a char boundary).
fn byte_to_char(s: &str, bi: usize) -> usize {
    // ASCII 快路径：字节下标即字符下标（大串 -indices/-all 的
    // 每个匹配都重扫前缀会让输出退化为 O(n²)）。
    ret_if!(s.is_ascii(), bi);
    s[..bi].chars().count()
}

/// Captured groups of one match as byte ranges into the haystack the
/// search ran on; `None` for groups that did not participate.
#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
type GroupRanges = Vec<Option<(usize, usize)>>;

#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
fn anchored_caps(ra: &Regex, full_string: &str, p: usize) -> Option<GroupRanges> {
    // D-20：串锚匹配必须**起于 slice 0**——captures 会命中 slice 内部的
    // (?m)^ 行首（全串偏移越界泄漏），故过滤。
    let off = char_to_byte(full_string, p);
    let slice = &full_string[off..];
    let caps = ra
        .captures(slice)
        .filter(|c| c.get(0).map(|m| m.start() == 0).unwrap_or(false));
    caps.map(|caps| {
        (0..caps.len())
            .map(|j| caps.get(j).map(|m| (m.start() + off, m.end() + off)))
            .collect()
    })
}

#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
fn regex_caps_at(re: &Regex, text: &str, start: usize) -> Option<GroupRanges> {
    re.captures_at(text, start).map(|caps| {
        (0..caps.len())
            .map(|j| caps.get(j).map(|m| (m.start(), m.end())))
            .collect()
    })
}

#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
/// Does the pattern use `\A` outside a character class?  Tcl binds
/// `\A` to the -start offset (the virtual string start), which the
/// engine models by searching a slice with `\A` rewritten to `^`.
fn has_string_anchor(pat: &str) -> bool {
    scan_bytes(
        pat.as_bytes(),
        |b, i, in_class| !in_class && b.get(i + 1) == Some(&b'A'),
        |_, _, _| false,
    )
}

/// Collect the matches of a pattern in `full` with Tcl's `-start` /
/// `-all` semantics: scanning starts at `char_start` (nothing matches
/// at all when it lies past the end); an empty match advances one
/// character; `-all` stops at the length (a lone empty string still
/// gets one attempt at its single position).  `attempt(p)` must return
/// the match groups starting the scan at char `p`, as byte ranges
/// relative to `full`.  `^`/`$` keep their true-string meaning (the
/// closure uses `captures_at`), while `\A` binds to each scan start
/// (the closure searches a slice).
#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
fn collect_matches(
    full: &str,
    mut attempt: impl FnMut(usize) -> Option<GroupRanges>,
    char_len: usize,
    char_start: usize,
    all: bool,
    include_end: bool,
) -> Vec<GroupRanges> {
    let mut out: Vec<GroupRanges> = Vec::new();
    if include_end && char_start > char_len {
        return out;
    }
    if !all {
        when!(let Some(groups) = attempt(char_start), out.push(groups));
        return out;
    }
    let mut p = char_start;
    let mut cursor_byte = char_to_byte(full, char_start);
    let mut cursor_char = char_start;
    loop {
        match attempt(p) {
            Some(groups) => {
                let (s, e) = groups[0].unwrap_or((0, 0));
                out.push(groups);
                if s >= cursor_byte {
                    cursor_char += full[cursor_byte..s].chars().count();
                    cursor_byte = s;
                }
                let start_char = cursor_char;
                if e >= cursor_byte {
                    cursor_char += full[cursor_byte..e].chars().count();
                    cursor_byte = e;
                }
                p = cursor_char.max(start_char + 1);
            }
            None => break,
        }
        if include_end {
            break_if!(p > char_len);
        } else {
            break_if!(p >= char_len);
        }
    }
    out
}

#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
/// Count capturing groups for `-about`: unescaped `(` outside classes
/// that does not start a `(?` construct.
fn count_groups(pat: &str) -> usize {
    let b = pat.as_bytes();
    let mut n = 0;
    scan_bytes(
        b,
        |_, _, _| false,
        |b, i, in_class| {
            if !in_class && b[i] == b'(' && b.get(i + 1) != Some(&b'?') {
                n += 1;
            };
            false
        },
    );
    n
}

#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
/// Non-greedy quantifier present (`+?` `*?` `??` `}?`)?
fn pattern_is_nongreedy(pat: &str) -> bool {
    pat.as_bytes()
        .windows(2)
        .any(|w| w[1] == b'?' && matches!(w[0], b'+' | b'*' | b'?' | b'}'))
}

/// Constructs POSIX ERE cannot express (Perl classes like `\d`,
/// lookaround, `(?` groups)?  Non-greedy quantifiers count too.
#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
fn pattern_is_nonposix(pat: &str, nongreedy: bool) -> bool {
    nongreedy
        || pat.starts_with("***=")
        || pat.starts_with("***:")
        || scan_bytes(
            pat.as_bytes(),
            |b, i, _| b.get(i + 1).is_some_and(|c| c.is_ascii_alphanumeric()),
            |b, i, in_class| !in_class && b[i] == b'(' && b.get(i + 1) == Some(&b'?'),
        )
}

/// `(?=` / `(?!` outside classes and escapes（-about 的
/// REG_ULOOKAHEAD；语法上是 non-POSIX，与 REG_UNONPOSIX 并列输出）。
#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
fn pattern_has_lookahead(pat: &str) -> bool {
    let (bre, ere) = about_dialect(pat);
    !pat.starts_with("***=")
        && !bre
        && !ere
        && scan_bytes(
            pat.as_bytes(),
            |_, _, _| false,
            |b, i, in_class| {
                !in_class
                    && b[i] == b'('
                    && b.get(i + 1) == Some(&b'?')
                    && matches!(b.get(i + 2), Some(b'=' | b'!'))
            },
        )
}

/// Tcl 里 REG_ULOCALE 表示用到了 Unicode 依赖的类：Perl 类
/// `\d\s\w` 及其反集、词断言 `\y\m\M\Y`、POSIX `[[:class:]]`。
/// `-nocase` 本身不产生该标志（tclsh 8.6.17 实测）。
#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
fn pattern_uses_ulocale(pat: &str) -> bool {
    let (bre, ere) = about_dialect(pat);
    let escapes_locale = !bre && !ere && !pat.starts_with("***=");
    scan_bytes(
        pat.as_bytes(),
        |b, i, _| {
            escapes_locale
                && matches!(
                    b.get(i + 1),
                    Some(b'd' | b'D' | b's' | b'S' | b'w' | b'W' | b'y' | b'm' | b'M' | b'Y')
                )
        },
        |b, i, _| b[i] == b'[' && b.get(i + 1) == Some(&b'[') && b.get(i + 2) == Some(&b':'),
    )
}

/// ERE 方言（`(?e)` / `***:(?e)`）下存在多余的 `)`——tclsh 把它当
/// 字面字符并在 -about 里报 REG_UPBOTCH。
#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
fn pattern_has_upbotch(pat: &str) -> bool {
    let p = pat.strip_prefix("***:").unwrap_or(pat);
    let Some(rest) = p.strip_prefix("(?") else {
        return false;
    };
    let Some(end) = rest.find(')') else {
        return false;
    };
    let letters = &rest[..end];
    ret_if!(!letters.contains('e') || letters.contains('b'), false);
    let mut depth = 0usize;
    scan_bytes(
        rest[end + 1..].as_bytes(),
        |_, _, _| false,
        |b, i, in_class| {
            ret_if!(in_class, false);
            match b[i] {
                b'(' => depth += 1,
                b')' => {
                    ret_if!(depth == 0, true);
                    depth -= 1;
                }
                _ => {}
            }
            false
        },
    )
}

/// `-about` 需要的生效选项子集（不依赖 regexp_spencer 模块类型，
/// lite/wasm 构建也能编译）。
#[derive(Clone, Copy, Default)]
struct AboutEff {
    expanded: bool,
    quote: bool,
    bre: bool,
    ere: bool,
}

/// `-about` 的语法扫描结果（与 tclsh 的 re_info 位一一对应）。
#[derive(Default)]
struct AboutLex {
    backref: bool,
    bounds: bool,
    braces: bool,
    ubsalnum: bool,
    unspec: bool,
}

/// 前缀里声明的方言：`(bre, ere)`；默认 ARE。
fn about_dialect(pat: &str) -> (bool, bool) {
    let p = pat.strip_prefix("***:").unwrap_or(pat);
    let Some(rest) = p.strip_prefix("(?") else {
        return (false, false);
    };
    let Some(end) = rest.find(')') else {
        return (false, false);
    };
    let letters = &rest[..end];
    if !letters.chars().all(|c| c.is_ascii_alphabetic()) {
        return (false, false);
    };
    let bre = letters.contains('b');
    (bre, !bre && letters.contains('e'))
}

fn read_bound_uint(b: &[u8], j: &mut usize) -> u32 {
    let mut v = 0u32;
    while *j < b.len() && b[*j].is_ascii_digit() {
        v = v.saturating_mul(10).saturating_add((b[*j] - b'0') as u32);
        *j += 1;
    }
    v
}

fn bound_in_range(m: u32, n: u32, unbounded: bool) -> bool {
    m <= 255 && (unbounded || n <= 255) && (unbounded || m <= n)
}

/// `{m}` / `{m,}` / `{m,n}`（ARE/ERE），返回 `}` 之后的位置。
fn about_valid_bound(b: &[u8], i: usize) -> Option<usize> {
    let mut j = i + 1;
    let start = j;
    let m = read_bound_uint(b, &mut j);
    ret_if!(j == start, None);
    let mut n = m;
    let mut unbounded = false;
    if j < b.len() && b[j] == b',' {
        j += 1;
        let ds = j;
        let v = read_bound_uint(b, &mut j);
        if j == ds {
            unbounded = true;
        } else {
            n = v;
        }
    }
    if j >= b.len() || b[j] != b'}' || !bound_in_range(m, n, unbounded) {
        return None;
    };
    Some(j + 1)
}

/// BRE `\{m,n\}`，返回 `\}` 之后的位置（m 可省略）。
fn about_valid_bre_bound(b: &[u8], i: usize) -> Option<usize> {
    ret_if!(i + 1 >= b.len() || b[i] != b'\\' || b[i + 1] != b'{', None);
    let mut j = i + 2;
    let ds = j;
    let m = read_bound_uint(b, &mut j);
    let had_m = j > ds;
    let mut n = m;
    let mut unbounded = false;
    if j < b.len() && b[j] == b',' {
        j += 1;
        let ds2 = j;
        let v = read_bound_uint(b, &mut j);
        if j == ds2 {
            unbounded = true;
        } else {
            n = v;
        }
    } else if !had_m {
        return None;
    }
    ret_if!(j + 1 >= b.len() || b[j] != b'\\' || b[j + 1] != b'}', None);
    ret_if!(!bound_in_range(m, n, unbounded), None);
    Some(j + 2)
}

/// 去掉 expanded 模式忽略的空白与 `#` 注释（保留转义字符与字符类
/// 内容），返回 (扫描串, 是否真的忽略过内容)。
fn strip_expanded(pat: &str, escape_in_class: bool) -> (String, bool) {
    let b = pat.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let (mut i, mut in_class, mut ignored) = (0usize, false, false);
    while i < b.len() {
        let c = b[i];
        if in_class {
            if c == b'\\' && escape_in_class && i + 1 < b.len() {
                out.extend_from_slice(&b[i..i + 2]);
                i += 2;
                continue;
            }
            out.push(c);
            in_class = c != b']';
            i += 1;
            continue;
        }
        match c {
            b'[' => {
                in_class = true;
                out.push(c);
                i += 1;
            }
            b'\\' if i + 1 < b.len() => {
                out.extend_from_slice(&b[i..i + 2]);
                i += 2;
            }
            b'#' => {
                ignored = true;
                i = b[i..]
                    .iter()
                    .position(|&x| x == b'\n')
                    .map_or(b.len(), |p| i + p + 1);
            }
            c if c.is_ascii_whitespace() => {
                ignored = true;
                i += 1;
            }
            _ => {
                out.push(c);
                i += 1;
            }
        }
    }
    (
        String::from_utf8(out).unwrap_or_else(|_| pat.to_string()),
        ignored,
    )
}

/// Walk pattern bytes, skipping backslash escapes (reporting `esc`) and
/// tracking `[...]` class state; `f` sees ordinary bytes.  Either callback
/// returning true stops the scan with true.
fn scan_bytes(
    b: &[u8],
    mut esc: impl FnMut(&[u8], usize, bool) -> bool,
    mut f: impl FnMut(&[u8], usize, bool) -> bool,
) -> bool {
    let (mut in_class, mut i) = (false, 0usize);
    while i < b.len() {
        if b[i] == b'\\' {
            ret_if!(esc(b, i, in_class), true);
            i += 2;
            continue;
        }
        ret_if!(f(b, i, in_class), true);
        match b[i] {
            b'[' => in_class = true,
            b']' => in_class = false,
            _ => {}
        }
        i += 1;
    }
    false
}

/// 字符类里出现反斜杠（任意方言）→ REG_UBBS。`***=` 字面模式除外。
fn pattern_has_class_backslash(pat: &str) -> bool {
    !pat.starts_with("***=")
        && scan_bytes(pat.as_bytes(), |_, _, in_class| in_class, |_, _, _| false)
}

/// 扫描 pattern（跳过前缀/字符类/转义）收集 -about 语法位。
fn about_lex(pat: &str) -> AboutLex {
    let mut out = AboutLex::default();
    let b = pat.as_bytes();
    let quoted = pat.starts_with("***=");
    let mut i = if quoted || pat.starts_with("***:") {
        4
    } else {
        0
    };
    let mut bre = false;
    let mut ere = false;
    if !quoted {
        (bre, ere) = about_dialect(pat);
        if b.get(i) == Some(&b'(') && b.get(i + 1) == Some(&b'?') {
            let mut j = i + 2;
            while j < b.len() && b[j].is_ascii_alphabetic() {
                j += 1;
            }
            when!(b.get(j) == Some(&b')'), i = j + 1);
        }
    }
    if quoted {
        out.unspec = i >= b.len();
        return out;
    }
    let are = !bre && !ere;
    if i >= b.len() {
        out.unspec = true;
        return out;
    }
    let mut in_class = false;
    let mut prev_atom = false;
    while i < b.len() {
        let c = b[i];
        if in_class {
            in_class = c != b']';
            i += 1;
            continue;
        }
        match c {
            b'[' => {
                in_class = true;
                i += 1;
                prev_atom = true;
            }
            b'\\' if i + 1 < b.len() => {
                let e = b[i + 1];
                if e.is_ascii_digit() && e != b'0' && (bre || are) {
                    out.backref = true;
                } else if e.is_ascii_alphanumeric() && (bre || ere) {
                    out.ubsalnum = true;
                    out.unspec = true;
                }
                if bre && e == b'{' {
                    if let Some(end) = about_valid_bre_bound(b, i) {
                        out.bounds = true;
                        i = end;
                        prev_atom = true;
                        continue;
                    }
                }
                if bre && e == b'(' && b.get(i + 2) == Some(&b'\\') && b.get(i + 3) == Some(&b')') {
                    out.unspec = true;
                }
                i += 2;
                prev_atom = true;
            }
            b'{' if !bre => {
                if let Some(end) = about_valid_bound(b, i) {
                    out.bounds = true;
                    i = end;
                } else {
                    out.braces = true;
                    out.unspec = true;
                    i += 1;
                }
                prev_atom = true;
            }
            b'(' if !bre => {
                if b.get(i + 1) == Some(&b')')
                    || (b.get(i + 1) == Some(&b'?')
                        && b.get(i + 2) == Some(&b':')
                        && b.get(i + 3) == Some(&b')'))
                {
                    out.unspec = true;
                }
                i += 1;
                prev_atom = false;
            }
            b')' if !bre => {
                i += 1;
                prev_atom = true;
            }
            b'|' if !bre => {
                let next = b.get(i + 1).copied();
                if !prev_atom || next.is_none() || next == Some(b'|') || next == Some(b')') {
                    out.unspec = true;
                }
                i += 1;
                prev_atom = false;
            }
            _ => {
                i += 1;
                prev_atom = true;
            }
        }
    }
    out
}

/// -about 的 REG_UEMPTYMATCH / REG_UIMPOSSIBLE / REG_USHORTEST：
/// 用 Spencer parser 重新解析获得 subre 树（与命令实际引擎无关）。
/// 返回 (可空, 不可命中, 根偏好 SHORTER, 类内范围, 生效 Options)。
#[cfg(all(
    feature = "regexp-spencer",
    any(feature = "regexp", feature = "regexp-lite")
))]
fn engine_about_bits(
    _eng: &Engine,
    pat: &str,
    o: ReOpts,
) -> (bool, bool, bool, bool, Option<AboutEff>) {
    match super::regexp_spencer::compile_with_options(pat, spencer_options(o)) {
        Ok((p, effective)) => (
            super::regexp_spencer::ast::nullable_matchable(&p.tree),
            super::regexp_spencer::ast::impossible(&p.tree),
            p.flags.shorter,
            super::regexp_spencer::ast::has_bracket_range(&p.tree),
            Some(AboutEff {
                expanded: effective.expanded,
                quote: effective.quote,
                bre: effective.bre,
                ere: effective.ere,
            }),
        ),
        Err(_) => (false, false, false, false, None),
    }
}

#[cfg(all(
    not(feature = "regexp-spencer"),
    any(feature = "regexp", feature = "regexp-lite")
))]
fn engine_about_bits(
    _eng: &Engine,
    _pat: &str,
    _o: ReOpts,
) -> (bool, bool, bool, bool, Option<AboutEff>) {
    (false, false, false, false, None)
}

/// `regexp ?switches? exp string ?matchVar? ?subMatchVar ...?`
///
/// Returns 1 if the regular expression matches, 0 otherwise.
/// If match variables are provided, stores the matched text.
#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
pub fn cmd_regexp(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    const USAGE: &str =
        "wrong # args: should be \"regexp ?-option ...? exp string ?matchVar? ?subMatchVar ...?\"";
    let mut i = 1;
    let mut flags = ReFlags::default();
    let mut inline = false;
    let mut indices = false;
    let mut about = false;
    const REGEXP_OPTS: [&str; 11] = [
        "-nocase",
        "-all",
        "-about",
        "-inline",
        "-indices",
        "-expanded",
        "-line",
        "-lineanchor",
        "-linestop",
        "-start",
        "--",
    ];
    while i < args.len() && args[i].as_str().starts_with('-') {
        let raw_opt = args[i].as_str();
        let resolved = if REGEXP_OPTS.contains(&raw_opt) || interp.num_levels == 0 {
            raw_opt
        } else {
            let mut hits = REGEXP_OPTS
                .iter()
                .copied()
                .filter(|o| o.starts_with(raw_opt));
            match (hits.next(), hits.next()) {
                (Some(one), None) => one,
                _ => raw_opt,
            }
        };
        if flags.apply(resolved) {
            i += 1;
            continue;
        }
        match resolved {
            "-about" => about = true,
            "-inline" => inline = true,
            "-indices" => indices = true,
            "-start" => {
                check!(i + 1 >= args.len(), missing_start_arg());
                flags.start = Some(args[i + 1].as_str().to_string());
                i += 2;
                continue;
            }
            "--" => {
                i += 1;
                break;
            }
            _ => bail!(
                "bad option \"{}\": must be -all, -about, -indices, -inline, \
                     -expanded, -line, -linestop, -lineanchor, -nocase, -start, or --",
                raw_opt
            ),
        }
        i += 1;
    }

    bail_if!(i >= args.len(), @s Generic, USAGE);
    let pattern_str = args[i].as_str();

    let opts = flags.opts();
    // -about: report {numGroups flags} without needing a string.
    if about {
        let eng = compile_engine_tc(interp, pattern_str, opts).map_err(generic_err)?;
        let (empty_ok, impossible, shortest, bracket_range, effective) =
            engine_about_bits(&eng, pattern_str, opts);
        let eff_expanded = effective.map(|o| o.expanded).unwrap_or(opts.expanded);
        let quote = effective.map(|o| o.quote).unwrap_or(false);
        let escape_in_class = effective.map(|o| !(o.bre || o.ere)).unwrap_or(true);
        let (scan_owned, expanded_ignored) = if eff_expanded && !quote {
            strip_expanded(pattern_str, escape_in_class)
        } else {
            (pattern_str.to_string(), false)
        };
        let scan = scan_owned.as_str();
        let nongreedy = !quote && pattern_is_nongreedy(scan);
        let lex = about_lex(scan);
        let ubbs = pattern_has_class_backslash(scan);
        // 输出顺序与 tclsh 的 re_info 位序一致：
        // UBACKREF → ULOOKAHEAD → UBOUNDS → UBRACES → UPBOTCH →
        // UNONPOSIX → UUNSPEC → ULOCALE → UEMPTYMATCH → USHORTEST。
        // Spencer 根偏好 SHORTER 才置位（`(a+)(a*?)` 虽含懒惰量词，
        // COMBINE 结果仍是 LONGER，tclsh 不置 REG_USHORTEST）。
        let shortest_flag = if cfg!(feature = "regexp-spencer") {
            shortest
        } else {
            nongreedy
        };
        let flag_bits = [
            (lex.backref, "REG_UBACKREF"),
            (pattern_has_lookahead(scan), "REG_ULOOKAHEAD"),
            (lex.bounds, "REG_UBOUNDS"),
            (lex.braces, "REG_UBRACES"),
            (lex.ubsalnum, "REG_UBSALNUM"),
            (pattern_has_upbotch(scan), "REG_UPBOTCH"),
            (ubbs, "REG_UBBS"),
            (
                ubbs || expanded_ignored || pattern_is_nonposix(scan, nongreedy),
                "REG_UNONPOSIX",
            ),
            (lex.unspec, "REG_UUNSPEC"),
            (bracket_range, "REG_UUNPORT"),
            // -nocase 本身不置 ULOCALE；只有 Unicode 依赖的类才置。
            (pattern_uses_ulocale(scan), "REG_ULOCALE"),
            // 不可命中的模式 tclsh 不再置 UEMPTYMATCH。
            (empty_ok && !impossible, "REG_UEMPTYMATCH"),
            (impossible, "REG_UIMPOSSIBLE"),
            (shortest_flag, "REG_USHORTEST"),
        ];
        let flags: Vec<&str> = flag_bits
            .iter()
            .filter(|(on, _)| *on)
            .map(|(_, name)| *name)
            .collect();
        // Tcl 列表规范形：空 `{}`、单元素裸词、多元素 `{a b}`。
        let flag_str = match flags.len() {
            0 => "{}".to_string(),
            1 => flags[0].to_string(),
            _ => format!("{{{}}}", flags.join(" ")),
        };
        return Ok(Value::from_str(&format!(
            "{} {}",
            engine_group_count(&eng, scan),
            flag_str
        )));
    }

    bail_if!(i + 1 >= args.len(), @s Generic, USAGE);

    // -inline conflicts with match variables
    if inline && i + 2 < args.len() {
        bail!(@s Generic, "regexp match variables not allowed when using -inline");
    }

    let full_string = args[i + 1].as_str();
    let var_args = &args[i + 2..];
    // rep 纯度面（string-4.16 机制族，pin7 oracle 钉形）：带 match 变量/
    // -inline/-indices 的 regexp 把主体转成 string 型——无论命中与否
    //（regNoHitSubj = string 1）；无变量的裸 regexp 不转型
    //（regNoVarSubj = pure 1）。
    if inline || indices || !var_args.is_empty() {
        args[i + 1].mark_string_type();
    };

    let (_, _, _, index_delta, matches) = scan_matches(
        interp,
        pattern_str,
        opts,
        full_string,
        flags.start.as_deref(),
        flags.all,
        true,
    )?;

    // Build a per-match list element: the group's text, or its
    // inclusive `start end` index pair under -indices.
    //
    // rep 纯度面（tclCmdMZ.c Tcl_RegexpObjCmd 构造位，
    // rep_result_bits91 钉形）：-inline 匹配元素 = Tcl_GetRange 结果
    // ——regexp 引擎把主体转 unicode 表示后 GetRange 走
    // Tcl_NewUnicodeObj → **string 型、无字节表示**（与 match 变量同
    // 律）；空组元素（z* 空匹配）= TclNewObj 空对象（pure + 字节面
    // tclEmptyString）；-indices 元素 = Tcl_NewListObj(2, objs) →
    // **2 元 canonical list**（list、无字节表示——rtcl 从 "S E" 串改
    // 出列表形，内容渲染恒同）。
    let group_elem = |groups: &GroupRanges, j: usize| -> Value {
        match groups.get(j).and_then(|g| *g) {
            Some((s, e)) => {
                if indices {
                    Value::from_list(&[
                        Value::from_int(byte_to_char(full_string, s) as i64 + index_delta),
                        Value::from_int(byte_to_char(full_string, e) as i64 - 1 + index_delta),
                    ])
                } else if s < e {
                    Value::new_string_no_rep(&full_string[s..e])
                } else {
                    Value::from_str("")
                }
            }
            None => {
                if indices {
                    Value::from_str("-1 -1")
                } else {
                    Value::from_str("")
                }
            }
        }
    };

    if inline {
        // 无命中：interp 结果保持空串（tclCmdMZ.c：doinline 未建
        // resultPtr、不设结果——求值器已把结果复位为空串对象，pure +
        // 字节面；rep_result_bits91 inlNoHit 钉形）。**不是**空列表。
        ok_if!(matches.is_empty(), Value::from_str(""));
        // -inline: list of matched substrings (all matches under -all)
        let results: Vec<Value> = matches
            .iter()
            .flat_map(|groups| (0..groups.len()).map(|j| group_elem(groups, j)))
            .collect();
        return Ok(Value::from_list(&results));
    }

    if flags.all {
        // -all: return count of matches; set vars to last match
        if let Some(last) = matches.last() {
            set_match_var_groups(interp, last, var_args, indices, full_string, index_delta)?;
        }
        return Ok(Value::from_int(matches.len() as i64));
    }

    // Normal mode: match vars are only assigned on a successful match.
    if let Some(groups) = matches.first() {
        set_match_var_groups(interp, groups, var_args, indices, full_string, index_delta)?;
        Ok(Value::from_int(1))
    } else {
        Ok(Value::from_int(0))
    }
}

#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
/// Set match variables from collected group ranges.
fn set_match_var_groups(
    interp: &mut Interp,
    groups: &GroupRanges,
    var_args: &[Value],
    indices: bool,
    full: &str,
    index_delta: i64,
) -> Result<()> {
    for (vi, var) in var_args.iter().enumerate() {
        match groups.get(vi).and_then(|g| *g) {
            Some((s, e)) => {
                if indices {
                    interp.set_var(
                        var.as_str(),
                        // perf-lint:expect(PERF012, reason = "result-list element construction — the per-item allocation IS the output value, not loop waste")
                        Value::from_str(&format!(
                            "{} {}",
                            byte_to_char(full, s) as i64 + index_delta,
                            byte_to_char(full, e) as i64 - 1 + index_delta
                        )),
                    )?;
                } else {
                    // match 变量 = Tcl_GetRange 结果：string 型 + 无字节
                    // 表示（oracle regVar 的 m = {string 0}——
                    // tclRegexp.c 经 unicode 路径构造，bytes 未生成；
                    // string-4.16 钉形本体）。
                    interp.set_var(var.as_str(), Value::new_string_no_rep(&full[s..e]))?;
                }
            }
            None => {
                if indices {
                    interp.set_var(var.as_str(), Value::from_str("-1 -1"))?;
                } else {
                    interp.set_var(var.as_str(), Value::empty())?;
                }
            }
        }
    }
    Ok(())
}

/// `regsub ?switches? exp string subSpec ?varName?`
///
/// Substitutes regex matches. Returns the substituted string or count.
#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
pub fn cmd_regsub(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    const USAGE: &str =
        "wrong # args: should be \"regsub ?-option ...? exp string subSpec ?varName?\"";
    let mut i = 1;
    let mut flags = ReFlags::default();
    let mut command = false;
    while i < args.len() && args[i].as_str().starts_with('-') {
        let w = args[i].as_str();
        if flags.apply(w) {
            i += 1;
            continue;
        }
        match w {
            "-command" => command = true,
            "-start" => {
                check!(i + 1 >= args.len(), missing_start_arg());
                flags.start = Some(args[i + 1].as_str().to_string());
                i += 2;
                continue;
            }
            "--" => {
                i += 1;
                break;
            }
            _ => {
                super::list::set_error_code(interp, &ec::lookup_index_option(w));
                return Err(Error::Msg(format!(
                    "bad option \"{}\": must be -all, -command, -expanded, -line, \
                     -linestop, -lineanchor, -nocase, -start, or --",
                    w
                )));
            }
        }
        i += 1;
    }

    bail_if!(i + 2 >= args.len() || i + 4 < args.len(), @s Generic, USAGE);

    let pattern_str = args[i].as_str();
    let full_string = args[i + 1].as_str();
    let sub_spec = args[i + 2].as_str();
    let var_name = args.get(i + 3).map(|a| a.as_str());
    let finish = |interp: &mut Interp, result: String, count: i64| -> Result<Value> {
        if let Some(var) = var_name {
            interp.set_var(var, Value::from_str(&result))?;
            Ok(Value::from_int(count))
        } else {
            Ok(Value::from_str(&result))
        }
    };
    let opts = flags.opts();
    let (_, _, char_start, _, matches) = scan_matches(
        interp,
        pattern_str,
        opts,
        full_string,
        flags.start.as_deref(),
        flags.all,
        false,
    )?;
    let byte_start = char_to_byte(full_string, char_start);

    // tclsh: `regsub -all` from the start, with a substitution that has
    // no `&` or `\` in it and a pattern that is plain text, goes by a
    // string-map path — and for an empty pattern that path puts the
    // substitution between the characters only, nothing after the last.
    // The engine matches once more at the end (`XaXbX` for `ab`).
    // -command 模式不走该快路径（回调逐匹配求值）。
    if flags.all
        && !command
        && char_start == 0
        && pattern_str.is_empty()
        && !sub_spec.contains('&')
        && !sub_spec.contains('\\')
    {
        let (mut result, mut count) = (
            String::with_capacity(full_string.len() + sub_spec.len() * full_string.len()),
            0i64,
        );
        for c in full_string.chars() {
            result.push_str(sub_spec);
            result.push(c);
            count += 1;
        }
        return finish(interp, result, count);
    }

    // TIP 463 command 模式：subSpec 必须是非空 list；每次匹配把
    // 「匹配串 + 各捕获组串」追加到前缀后按值求值（dispatch_values
    // 直接吃值列表，不做字符串回转），错误/异常原样上抛；& 与 \n
    // 失去模板含义。
    let prefix = if command {
        let prefix = strict_list(interp, &args[i + 2])?;
        if prefix.is_empty() {
            fail!(
                interp,
                ec::TCL_OPERATION_REGSUB_CMDEMPTY,
                "command prefix must be a list of at least one element"
            );
        }
        Some(prefix)
    } else {
        None
    };
    let mut result = String::from(&full_string[..byte_start]);
    let mut last = byte_start;
    let mut matched = 0i64;
    for groups in &matches {
        let Some((bs, be)) = groups[0] else { continue };
        result.push_str(&full_string[last..bs]);
        last = be;
        matched += 1;
        if let Some(prefix) = &prefix {
            let mut cmdv = prefix.clone();
            for g in groups.iter() {
                cmdv.push(
                    g.map_or_else(Value::empty, |(s, e)| Value::from_str(&full_string[s..e])),
                );
            }
            let sub = interp.dispatch_values(&cmdv)?;
            result.push_str(sub.as_str());
        } else {
            expand_sub_spec(&mut result, sub_spec, groups, full_string);
        }
    }
    result.push_str(&full_string[last..]);
    let count = if command {
        matched
    } else {
        matches.len() as i64
    };
    finish(interp, result, count)
}

/// Expand a Tcl regsub substitution spec against one match's groups:
/// `&`/`\0` → whole match, `\1`–`\9` → submatch, `\&`/`\\` → literal,
/// `\X` (other) → the backslash is retained before X.
#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
fn expand_sub_spec(out: &mut String, spec: &str, groups: &GroupRanges, full: &str) {
    let group_text = |n: usize| -> &str {
        groups
            .get(n)
            .and_then(|g| *g)
            .map(|(s, e)| &full[s..e])
            .unwrap_or("")
    };
    let chars: Vec<char> = spec.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '&' => {
                out.push_str(group_text(0));
                i += 1;
            }
            '\\' => {
                i += 1;
                let Some(&d) = chars.get(i) else {
                    out.push('\\');
                    break;
                };
                match d {
                    d if d.is_ascii_digit() => {
                        out.push_str(group_text(d as usize - '0' as usize));
                    }
                    '\\' => out.push('\\'),
                    '&' => out.push('&'),
                    o => {
                        out.push('\\');
                        out.push(o);
                    }
                }
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
}

#[cfg(not(feature = "std"))]
pub fn cmd_regexp(_interp: &mut Interp, _args: &[Value]) -> Result<Value> {
    Err(err!(@s Generic, "regexp requires std feature"))
}

#[cfg(not(feature = "std"))]
pub fn cmd_regsub(_interp: &mut Interp, _args: &[Value]) -> Result<Value> {
    Err(err!(@s Generic, "regsub requires std feature"))
}

#[cfg(all(test, feature = "regexp"))]
mod tests {
    use super::parse_start_index;
    use crate::interp::commands::compat::case_tests;

    #[test]
    fn parse_start_index_tcl_grammar() {
        let data = include_str!("data/regexp_start_index_cases.txt");
        for line in data.lines() {
            let (s, want) = line.split_once('\t').unwrap();
            if want == "ERR" {
                assert!(parse_start_index(s, 3).is_err(), "case: {s:?}");
            } else {
                assert_eq!(
                    parse_start_index(s, 3),
                    Ok(want.parse().unwrap()),
                    "case: {s:?}"
                );
            }
        }
    }

    case_tests!(
        include_str!("data/regexp_cases.txt"),
        test_regexp_basic_match => "basic_match",
        test_regexp_basic_no_match => "basic_no_match",
        test_regexp_capture => "capture",
        test_regexp_nocase => "nocase",
        test_regexp_all_count => "all_count",
        test_regexp_all_with_vars => "all_with_vars",
        test_regexp_inline => "inline",
        test_regexp_inline_all => "inline_all",
        test_regexp_indices => "indices",
        test_regexp_indices_no_match => "indices_no_match",
        test_regexp_indices_inline => "indices_inline",
        test_regexp_start => "start",
        test_regexp_start_skip_first => "start_skip_first",
        test_regexp_expanded => "expanded",
        test_regexp_line_multiline => "line_multiline",
        test_regsub_basic => "regsub_basic",
        test_regsub_with_var => "regsub_with_var",
        test_regsub_all => "regsub_all",
        test_regsub_nocase => "regsub_nocase",
        test_regsub_start => "regsub_start",
        test_regsub_expanded => "regsub_expanded",
        test_regsub_expanded_pattern => "regsub_expanded_pattern",
        test_regsub_command_callback => "regsub_command_callback",
        test_regsub_backreference => "regsub_backreference",
        test_regsub_ampersand => "regsub_ampersand",
        test_regexp_bad_switch => "regexp_bad_switch",
        test_regsub_bad_switch => "regsub_bad_switch",
        test_regexp_inline_with_vars_error => "regexp_inline_with_vars_error",
        test_regexp_missing_start_arg => "regexp_missing_start_arg",
        test_regexp_end_of_switches => "regexp_end_of_switches",
        test_regexp_all_inline_indices => "regexp_all_inline_indices",
        test_regexp_no_match_sets_empty_vars => "regexp_no_match",
        test_regsub_all_with_var_returns_count => "regsub_all_with_var",
        test_regsub_start_all => "regsub_start_all",
        test_regsub_command_all_captures => "regsub_command_all_captures",
        test_regsub_no_match => "regsub_no_match",
        test_regsub_line => "regsub_line"
    );
}
