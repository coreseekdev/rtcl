//! Backslash escape processing.

use super::cursor::Cursor;
use super::token::Token;

/// Process a backslash escape at the cursor. Consumes the `\` and the escape
/// sequence, returns the substituted character.
pub fn backslash_subst(cur: &mut Cursor) -> char {
    debug_assert!(cur.is(Token::Backslash));
    cur.advance(); // skip '\'

    match cur.peek() {
        Token::Eof => '\\',
        Token::Other('a') => { cur.advance(); '\x07' }
        Token::Other('b') => { cur.advance(); '\x08' }
        Token::Other('f') => { cur.advance(); '\x0c' }
        Token::Other('n') => { cur.advance(); '\n' }
        Token::Other('r') => { cur.advance(); '\r' }
        Token::Other('t') => { cur.advance(); '\t' }
        Token::Other('v') => { cur.advance(); '\x0b' }
        Token::Newline => {
            // Line continuation: \<newline><whitespace> → single space
            // The tokenizer normalizes \r\n to Newline, so we just handle Newline
            cur.advance(); // skip newline
            while cur.peek().is_line_whitespace() || cur.peek() == Token::Whitespace {
                cur.advance();
            }
            ' '
        }
        Token::Other('x') => {
            cur.advance(); // skip 'x'
            let start = cur.pos();
            let mut count = 0;
            while count < 2 {
                let ch = match cur.peek() {
                    Token::Other(c) => c,
                    _ => break,
                };
                if ch.is_ascii_hexdigit() {
                    cur.advance();
                    count += 1;
                } else {
                    break;
                }
            }
            if count == 0 {
                'x'
            } else {
                let hex = cur.slice(start);
                u8::from_str_radix(hex, 16).map(|v| v as char).unwrap_or('x')
            }
        }
        Token::Other('u') => {
            cur.advance(); // skip 'u'
            match parse_hex(cur, 4) {
                Some(value) => escape_char(value),
                None => 'u',
            }
        }
        Token::Other('U') => {
            cur.advance(); // skip 'U'
            match parse_hex(cur, 8) {
                Some(value) => escape_char(value),
                None => 'U',
            }
        }
        Token::Other(c) if c.is_ascii_digit() && c <= '7' => {
            // tclParse.c 八进制转义：逐位累加，**值将超 0xFF 即停**
            // ——未消耗的数位留作字面字符（oracle 钉形 2026-12-04：
            // \777 → \77 = '?' + 字面 '7'；\400 → \40 = ' ' + '0'；
            // 旧实现吞满 3 位后 u8 解析失败落 NUL）。
            let start = cur.pos();
            let mut value: u32 = 0;
            let mut count = 0;
            while count < 3 {
                match cur.peek() {
                    Token::Other(d) if d.is_ascii_digit() && d <= '7' => {
                        let digit = (d as u32) - ('0' as u32);
                        if value * 8 + digit > 0xFF {
                            break;
                        }
                        value = value * 8 + digit;
                        cur.advance();
                        count += 1;
                    }
                    _ => break,
                }
            }
            char::from_u32(value).unwrap_or('\0')
        }
        _ => {
            // Unknown escape: return the character literally
            cur.advance_char().unwrap_or('\\')
        }
    }
}

/// ParseHex (tclParse.c): consume up to `max` hex digits, stopping early once
/// the accumulator exceeds 0x10FFF — digits past that stay in the stream and
/// surface as literal characters ("\UFFFFFFFF" is U+FFFD followed by "FFF",
/// "\U00110000" is U+FFFD followed by "0"). Returns None when no hex digit
/// was consumed (the escape letter is then returned literally).
fn parse_hex(cur: &mut Cursor, max: usize) -> Option<u32> {
    let mut result = 0u32;
    let mut count = 0;
    while count < max {
        let ch = match cur.peek() {
            Token::Other(c) => c,
            _ => break,
        };
        let digit = match ch.to_digit(16) {
            Some(d) => d,
            None => break,
        };
        if result > 0x10FFF {
            break;
        }
        cur.advance();
        result = (result << 4) | digit;
        count += 1;
    }
    if count == 0 {
        None
    } else {
        Some(result)
    }
}

/// Encode a \u/\U value. tclsh's default 8.6 build (TCL_UTF_MAX < 4) clamps
/// values above 0xFFFF to U+FFFD, and Rust chars cannot hold unpaired
/// surrogates at all (tclsh keeps them internally, but they never survive a
/// round-trip through a script), so both become U+FFFD. This makes
/// "\UD842" and "\uD842" compare equal, as in tclsh.
fn escape_char(value: u32) -> char {
    // 9.1 全 Unicode 码点（\U0001E950 Adlam 等——旧 0xFFFF 上限是
    // BMP 时代遗留）；代理区与 > 0x10FFFF 仍落替换符（tclParse.c：
    // "\U00110000" 是 U+FFFD 后跟 '0'）。
    char::from_u32(value).unwrap_or('\u{FFFD}')
}

/// Handle `\<newline><whitespace>` → single space inside braced content.
/// Supports both LF (\n) and CRLF (\r\n) line endings.
/// Escaped backslashes (`\\`) stay literal so `\\<NL>` is not a continuation.
pub fn process_braced_backslash_newline(s: &str) -> String {
    if !s.contains('\\') {
        return s.to_string();
    }
    process_braced_backslash_newline_with_cl(s, 0, None).0
}

/// TIP #280 braced-word cooking + continuation-line offset recording.
///
/// Folds `\<newline><space|tab>*` to a single `' '` (matching Tcl 9.1
/// `Tcl_ParseBraces` + `TclParseBackslash`), while collecting:
/// - each newly collapsed continuation line at `result.len()` right after the
///   emitted `' '` (matching `tclCompile.c:2821`), and
/// - each inherited continuation offset from `outer_cl` falling inside
///   `[base, base + s.len())`, mapped to its byte offset in the cooked output.
pub fn process_braced_backslash_newline_with_cl(
    s: &str,
    base: u32,
    outer_cl: Option<&[u32]>,
) -> (String, Vec<u32>) {
    let bytes = s.as_bytes();
    let outer_slice = match outer_cl {
        Some(locs) if !locs.is_empty() => {
            let end = base + bytes.len() as u32;
            let lo = locs.partition_point(|&c| c < base);
            let hi = locs.partition_point(|&c| c < end);
            &locs[lo..hi]
        }
        _ => &[],
    };
    let has_bs = bytes.contains(&b'\\');
    if !has_bs {
        let cl = outer_slice.iter().map(|&c| c - base).collect();
        return (s.to_string(), cl);
    }

    let mut result = String::with_capacity(s.len());
    let mut cl_out = Vec::new();
    let mut oi = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let cur_abs = base + i as u32;
        while oi < outer_slice.len() && outer_slice[oi] <= cur_abs {
            cl_out.push(result.len() as u32);
            oi += 1;
        }
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            // CRLF: \r\n
            if bytes[i + 1] == b'\r' && i + 2 < bytes.len() && bytes[i + 2] == b'\n' {
                i += 3;
                while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
                    i += 1;
                }
                result.push(' ');
                cl_out.push(result.len() as u32);
                // Any outer continuation lying inside the collapsed span maps here too.
                let after_abs = base + i as u32;
                while oi < outer_slice.len() && outer_slice[oi] < after_abs {
                    cl_out.push(result.len() as u32);
                    oi += 1;
                }
                continue;
            }
            // LF: \n
            if bytes[i + 1] == b'\n' {
                i += 2;
                while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
                    i += 1;
                }
                result.push(' ');
                cl_out.push(result.len() as u32);
                let after_abs = base + i as u32;
                while oi < outer_slice.len() && outer_slice[oi] < after_abs {
                    cl_out.push(result.len() as u32);
                    oi += 1;
                }
                continue;
            }
            // Any other `\<char>` inside braces stays literal and consumes both
            // bytes/chars so `\\<NL>` does not trigger line continuation.
            result.push('\\');
            i += 1;
            let ch = s[i..].chars().next().unwrap();
            result.push(ch);
            i += ch.len_utf8();
            continue;
        }
        let ch = s[i..].chars().next().unwrap();
        result.push(ch);
        i += ch.len_utf8();
    }
    while oi < outer_slice.len() {
        cl_out.push(result.len() as u32);
        oi += 1;
    }
    (result, cl_out)
}

/// TIP #280 continuation-line extraction for a quoted literal word (`"..."`
/// containing no `$` or `[` substitutions). Returns sorted byte offsets in the
/// cooked word value where `\<newline><ws>` (or inherited `outer_cl`) occurred.
pub fn derive_quoted_literal_cl(
    raw_inner: &str,
    base: u32,
    outer_cl: Option<&[u32]>,
) -> Vec<u32> {
    let bytes = raw_inner.as_bytes();
    let outer_slice = match outer_cl {
        Some(locs) if !locs.is_empty() => {
            let end = base + bytes.len() as u32;
            let lo = locs.partition_point(|&c| c < base);
            let hi = locs.partition_point(|&c| c < end);
            &locs[lo..hi]
        }
        _ => &[],
    };
    let has_bs = bytes.contains(&b'\\');
    if !has_bs {
        return outer_slice.iter().map(|&c| c - base).collect();
    }

    let mut cl_out = Vec::new();
    let mut oi = 0usize;
    let mut out_len = 0u32;
    let mut i = 0usize;
    while i < bytes.len() {
        let cur_abs = base + i as u32;
        while oi < outer_slice.len() && outer_slice[oi] <= cur_abs {
            cl_out.push(out_len);
            oi += 1;
        }
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            if bytes[i + 1] == b'\r' && i + 2 < bytes.len() && bytes[i + 2] == b'\n' {
                i += 3;
                while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
                    i += 1;
                }
                out_len += 1;
                cl_out.push(out_len);
                let after_abs = base + i as u32;
                while oi < outer_slice.len() && outer_slice[oi] < after_abs {
                    cl_out.push(out_len);
                    oi += 1;
                }
                continue;
            }
            if bytes[i + 1] == b'\n' {
                i += 2;
                while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
                    i += 1;
                }
                out_len += 1;
                cl_out.push(out_len);
                let after_abs = base + i as u32;
                while oi < outer_slice.len() && outer_slice[oi] < after_abs {
                    cl_out.push(out_len);
                    oi += 1;
                }
                continue;
            }
            // Other backslash escapes in quoted literals: compute cooked UTF-8 width.
            let mut cur = Cursor::new(&raw_inner[i..]);
            let ch = backslash_subst(&mut cur);
            i += cur.pos();
            out_len += ch.len_utf8() as u32;
            continue;
        }
        if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
            i += 2;
            out_len += 1;
            continue;
        }
        let ch = raw_inner[i..].chars().next().unwrap();
        i += ch.len_utf8();
        out_len += ch.len_utf8() as u32;
    }
    while oi < outer_slice.len() {
        cl_out.push(out_len);
        oi += 1;
    }
    cl_out
}
