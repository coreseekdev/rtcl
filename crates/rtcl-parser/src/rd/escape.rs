//! Backslash escape processing.

use super::cursor::Cursor;
use super::token::Token;

/// 单反斜杠转义解码的单源（tclParse.c `TclParseBackslash` 对位）。
///
/// `chars` 从反斜杠**之后**的字符开始；返回 `(产出字符, 消耗的字符数)`。
/// word parser / expr 字面量 / subst 模板三处共用此函数——`\x` 恰两位、
/// `\u`/`\U` 的 ParseHex 停止规则、八进制越 0xFF 即停、`\`+换行吞
/// 后续空白等语义只在此定义一次。
pub fn decode_backslash_chars(chars: &[char]) -> (char, usize) {
    let (ch, used, _byte) = decode_backslash_chars_ex(chars);
    (ch, used)
}

/// [`decode_backslash_chars`] 的扩展形：第三元 = 该转义是否产出**字节**
/// （`\xNN`/八进制且值 >0x7F——Tcl 的 byte-array 身份来源）。
pub fn decode_backslash_chars_ex(chars: &[char]) -> (char, usize, bool) {
    let Some(&c0) = chars.first() else {
        // 反斜杠 + EOF：字面反斜杠（不消费输入）。
        return ('\\', 0, false);
    };
    match c0 {
        'a' => ('\x07', 1, false),
        'b' => ('\x08', 1, false),
        'f' => ('\x0c', 1, false),
        'n' => ('\n', 1, false),
        'r' => ('\r', 1, false),
        't' => ('\t', 1, false),
        'v' => ('\x0b', 1, false),
        // Line continuation: \<newline><whitespace> → single space。
        // 只认 '\n'（tclParse.c TclParseBackslash 原样输入规则）——
        // subst/expr 见到的是**原始**字符串，`\`+CRLF 是字面 CR；
        // 脚本里的 CRLF 已在 tokenizer 归一为 Newline（backslash_subst
        // 入口预处理）。
        '\n' => (' ', skip_hspace(chars, 1), false),
        'x' => {
            // \xHH — 1–2 位十六进制；无位则字面 'x'（消费该 x）。
            let (v, n) = parse_hex_chars(&chars[1..], 2);
            if n == 0 {
                ('x', 1, false)
            } else {
                (
                    char::from_u32(v & 0xff).unwrap_or('\u{FFFD}'),
                    1 + n,
                    v > 0x7F,
                )
            }
        }
        'u' => {
            let (v, n) = parse_hex_chars(&chars[1..], 4);
            if n == 0 {
                ('u', 1, false)
            } else {
                (escape_char(v), 1 + n, false)
            }
        }
        'U' => {
            let (v, n) = parse_hex_chars(&chars[1..], 8);
            if n == 0 {
                ('U', 1, false)
            } else {
                (escape_char(v), 1 + n, false)
            }
        }
        '0'..='7' => {
            // tclParse.c 八进制转义：逐位累加，**值将超 0xFF 即停**——
            // 未消耗的数位留作字面字符（`\777` → `\77` = '?' + '7'）。
            let mut value: u32 = c0.to_digit(8).unwrap_or(0);
            let mut count = 1usize;
            while count < 3 {
                let Some(d) = chars.get(count).and_then(|c| c.to_digit(8)) else {
                    break;
                };
                if value * 8 + d > 0xFF {
                    break;
                }
                value = value * 8 + d;
                count += 1;
            }
            (char::from_u32(value).unwrap_or('\0'), count, value > 0x7F)
        }
        _ => (c0, 1, false),
    }
}

/// `\<newline>` 之后吞掉的空格/制表符数（含起始偏移）。
fn skip_hspace(chars: &[char], mut i: usize) -> usize {
    while i < chars.len() && (chars[i] == ' ' || chars[i] == '\t') {
        i += 1;
    }
    i
}

/// ParseHex（tclParse.c）：至多 `max` 位十六进制；累加值超 0x10FFF 即停，
/// 余下数位留作字面字符（`\UFFFFFFFF` = U+FFFD 后跟 "FFF"）。
fn parse_hex_chars(chars: &[char], max: usize) -> (u32, usize) {
    let mut result = 0u32;
    let mut count = 0usize;
    while count < max {
        let Some(d) = chars.get(count).and_then(|c| c.to_digit(16)) else {
            break;
        };
        if result > 0x10FFF {
            break;
        }
        result = (result << 4) | d;
        count += 1;
    }
    (result, count)
}

/// `\u`/`\U` 值编码：9.1 全 Unicode（代理区/越界 → U+FFFD）。
fn escape_char(value: u32) -> char {
    char::from_u32(value).unwrap_or('\u{FFFD}')
}

/// Process a backslash escape at the cursor. Consumes the `\` and the escape
/// sequence, returns the substituted character（解码本体在
/// [`decode_backslash_chars`]）。
pub fn backslash_subst(cur: &mut Cursor) -> char {
    backslash_subst_ex(cur).0
}

/// [`backslash_subst`] 的扩展形：第二元 = 该转义是否产出原始字节
/// （字面量词以 byte-array 值落地用）。
pub fn backslash_subst_ex(cur: &mut Cursor) -> (char, bool) {
    debug_assert!(cur.is(Token::Backslash));
    cur.advance(); // skip '\'
    // 续行单独走 cursor 面：空白游程**无界**（char-slice 解码器用 10
    // 字符窗口，不能覆盖任意长的缩进）；规则本体与 decode 的 '\n' 臂
    // 一致 = 丢换行 + 吞行空白。
    if cur.is(Token::Newline) {
        // tclParse.c ParseTokens：`\`+换行 且**恰在此结束**（numBytes==2）
        // = 命令未完（info complete 0）；换行后还有任何字符则不置。
        if cur.rest() == "\n" {
            cur.note_incomplete();
        }
        cur.advance();
        while cur.peek().is_line_whitespace() {
            cur.advance();
        }
        return (' ', false);
    }
    let rest = cur.rest();
    let mut buf = ['\0'; 10];
    let mut n = 0usize;
    for c in rest.chars() {
        if n >= buf.len() {
            break;
        }
        buf[n] = c;
        n += 1;
    }
    let (ch, used, byte) = decode_backslash_chars_ex(&buf[..n]);
    let mut consumed = 0usize;
    while consumed < used && !cur.at_end() {
        cur.advance();
        consumed += 1;
    }
    (ch, byte)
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

#[cfg(test)]
mod decode_tests {
    use super::decode_backslash_chars;

    fn dec(s: &str) -> (char, usize) {
        let v: Vec<char> = s.chars().collect();
        decode_backslash_chars(&v)
    }

    #[test]
    fn continuation_consumes_unbounded_whitespace() {
        use super::super::cursor::Cursor;
        let mut cur = Cursor::new("\\\n            b");
        assert_eq!(super::backslash_subst(&mut cur), ' ');
        assert_eq!(cur.rest(), "b");
    }

    #[test]
    fn tclparsebackslash_table() {
        // 简单转义
        assert_eq!(dec("n"), ('\n', 1));
        assert_eq!(dec("t"), ('\t', 1));
        assert_eq!(dec("\\"), ('\\', 1));
        // \x 恰两位（tclParse.c）：\xC3B 留下 B
        assert_eq!(dec("x41"), ('A', 3));
        assert_eq!(dec("xC3B"), ('\u{C3}', 3));
        assert_eq!(dec("x"), ('x', 1));
        // \u 至多 4 位；\U 至多 8 位（>0x10FFF 停止）
        assert_eq!(dec("u00FC"), ('\u{FC}', 5));
        assert_eq!(dec("u"), ('u', 1));
        assert_eq!(dec("U0001E950"), ('\u{1E950}', 9));
        assert_eq!(dec("UFFFFFFFF"), ('\u{FFFFF}', 6)); // 累计 >0x10FFF 停，余 FFF
        assert_eq!(dec("U00110000"), ('\u{11000}', 8)); // 累计 >0x10FFF 停，余 "0"
        // 八进制：越 0xFF 即停（\777 → \77='?' + '7'；\400 → \40=' ' + '0'）
        assert_eq!(dec("777"), ('?', 2));
        assert_eq!(dec("400"), (' ', 2));
        assert_eq!(dec("101"), ('A', 3));
        // 续行（原始串规则：只认 \n）+ 吞空白
        assert_eq!(dec("\n   b"), (' ', 4));
        // 原始 CR 不是续行（TclParseBackslash 原样输入）
        assert_eq!(dec("\r\n   b"), ('\r', 1));
        // 未知转义 = 字面字符
        assert_eq!(dec("q"), ('q', 1));
        // 反斜杠 + EOF
        assert_eq!(dec(""), ('\\', 0));
    }
}
