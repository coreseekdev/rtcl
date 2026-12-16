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

/// `\u`/`\U` 值编码：9.1 概念字符串是码点序列——孤立代理 U+D800..U+DFFF
/// 各自为**独立字符**（不合并成对、不折叠 U+FFFD；oracle 钉形：
/// `string length "\uD83D\uDE02"` = 2、string-21.23/24/25 trim 面）。
/// Rust String 装不下代理码点 → rtcl-unicode 桥（+0x800 平移
/// E000..E7FF，双射保序）为全仓库单源；越界值仍 U+FFFD。
fn escape_char(value: u32) -> char {
    rtcl_unicode::surrogate_to_internal(value)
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

/// TIP #280 词内续行烹饪的两种语境（同一引擎的两个参数）。
///
/// * `Braced` — `{...}` 内容：只折叠 `\`+换行+空白为单空格；其余
///   `\X` 原样保留（字面反斜杠+字符），普通 CRLF 原样保留。
/// * `Quoted` — `"..."` 字面内容的 cooking 模拟：续行折叠；普通 CRLF
///   归一为 LF；其余转义交给 canonical 反斜杠解码器（与词解析同一
///   引擎——`derive_quoted_literal_cl` 不再自写转义扫描）。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CookMode {
    Braced,
    Quoted,
}

/// 单遍 cooking + continuation-line 偏移记录（tclCompile.c 的
/// `\<newline>` 折叠与 CL 收集单源）。
///
/// 返回 `(cooked, cl)`：`cl` = cooked 串中每个续行折叠点（空格之后）的
/// 字节偏移，外加 `outer_cl`（父单元 CL 表）落在 `[base, base+len)`
/// 内者的映射，按出现序。
pub fn cook_with_cl(
    s: &str,
    base: u32,
    outer_cl: Option<&[u32]>,
    mode: CookMode,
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
    if !bytes.contains(&b'\\') {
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
            // `\`+换行+空白 → 单空格（LF 与 CRLF 同）。
            let cont = if bytes[i + 1] == b'\r' && i + 2 < bytes.len() && bytes[i + 2] == b'\n' {
                Some(3usize)
            } else if bytes[i + 1] == b'\n' {
                Some(2usize)
            } else {
                None
            };
            if let Some(skip) = cont {
                i += skip;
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
            match mode {
                CookMode::Braced => {
                    // 其余 `\X` 在花括号内**字面**：反斜杠 + 字符原样。
                    result.push('\\');
                    i += 1;
                    let ch = s[i..].chars().next().unwrap();
                    result.push(ch);
                    i += ch.len_utf8();
                }
                CookMode::Quoted => {
                    // 其余转义 = canonical 解码（lexer 同一引擎）。
                    let rest: Vec<char> = s[i + 1..].chars().collect();
                    let (ch, used) = decode_backslash_chars(&rest);
                    i += 1;
                    for _ in 0..used {
                        i += s[i..].chars().next().unwrap().len_utf8();
                    }
                    result.push(ch);
                }
            }
            continue;
        }
        // 引号内容的字面 CRLF 归一为 LF（词解析同律）；花括号保留原样。
        if mode == CookMode::Quoted
            && bytes[i] == b'\r'
            && i + 1 < bytes.len()
            && bytes[i + 1] == b'\n'
        {
            result.push('\n');
            i += 2;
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

/// Handle `\<newline><whitespace>` → single space inside braced content.
/// Supports both LF (\n) and CRLF (\r\n) line endings.
/// Escaped backslashes (`\\`) stay literal so `\\<NL>` is not a continuation.
pub fn process_braced_backslash_newline(s: &str) -> String {
    cook_with_cl(s, 0, None, CookMode::Braced).0
}

/// TIP #280 braced-word cooking + continuation-line offset recording
/// （[`cook_with_cl`] 的 braced 语境薄封装）。
pub fn process_braced_backslash_newline_with_cl(
    s: &str,
    base: u32,
    outer_cl: Option<&[u32]>,
) -> (String, Vec<u32>) {
    cook_with_cl(s, base, outer_cl, CookMode::Braced)
}

/// TIP #280 continuation-line extraction for a quoted literal word
/// （`"..."` 含 `$`/`[` 替换时的词值 CL 用；[`cook_with_cl`] 的 quoted
/// 语境——cooked 串丢弃，只取 CL）。
pub fn derive_quoted_literal_cl(raw_inner: &str, base: u32, outer_cl: Option<&[u32]>) -> Vec<u32> {
    cook_with_cl(raw_inner, base, outer_cl, CookMode::Quoted).1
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

    #[test]
    fn cook_engine_single_source() {
        // Braced: continuation collapse; other escapes literal; CRLF plain kept.
        assert_eq!(super::process_braced_backslash_newline("a\\\n   b"), "a b");
        assert_eq!(super::process_braced_backslash_newline("a\\\r\n\tb"), "a b");
        assert_eq!(super::process_braced_backslash_newline("a\\nb"), "a\\nb");
        assert_eq!(super::process_braced_backslash_newline("a\r\nb"), "a\r\nb");
        // CL positions: after the cooked space.
        let (s, cl) = super::process_braced_backslash_newline_with_cl("a\\\n b", 0, None);
        assert_eq!(s, "a b");
        assert_eq!(cl, vec![2]);
        // Quoted: same continuation; canonically decoded escapes contribute
        // cooked UTF-8 width; literal CRLF normalizes to LF.
        assert_eq!(super::derive_quoted_literal_cl("a\\\n b", 0, None), vec![2]);
        assert!(super::derive_quoted_literal_cl("a\\xC3b", 0, None).is_empty());
        assert!(super::derive_quoted_literal_cl("a\r\nb", 0, None).is_empty());
        // Outer CL mapping into the baked span.
        let (_, cl) = super::process_braced_backslash_newline_with_cl("ab", 10, Some(&[11, 99]));
        assert_eq!(cl, vec![1]);
    }
}
