//! Word-level parsing: braced, quoted, bare, variable, command substitution.

use super::cursor::Cursor;
use super::escape::{backslash_subst, backslash_subst_ex, process_braced_backslash_newline};
use super::scan::{self, ScanFail};
use super::token::Token;
use super::tokens::Tokens;
use crate::{ParseError, ParseResult, Word};

// ---------------------------------------------------------------------------
// Top-level word dispatch
// ---------------------------------------------------------------------------

pub fn parse_next_word(cur: &mut Cursor, bracket_term: bool) -> ParseResult<Word> {
    match cur.peek() {
        Token::LeftBrace => {
            // Check for {*} expand syntax
            // We need to look at the raw string to detect "{*}"
            //（oracle tclParse.c 330-346：`0 == ParseWhiteSpace(termPtr,…)`
            // 且 type != TYPE_COMMAND_END 才展开——空白含 VT/FF，`\`+LF
            // 续行与 `\` 恰在 EOF 均被 ParseWhiteSpace 消费 → 非展开，
            // g2 钉形 2026-12-14；`\`+非 LF = scanned==0 → 展开）。
            let rest = cur.rest();
            if rest.starts_with("{*}") {
                let rb = rest.as_bytes();
                let is_expand = if rb.len() <= 3 {
                    false
                } else {
                    let c = rb[3];
                    !matches!(c, b' ' | b'\t' | 0x0b | 0x0c | b'\r' | b'\n' | b';')
                        && !(c == b'\\' && (rb.len() == 4 || rb[4] == b'\n'))
                        && !(bracket_term && c == b']')
                };
                if is_expand {
                    cur.advance(); // {
                    cur.advance(); // *
                    cur.advance(); // }
                    let inner = parse_next_word(cur, bracket_term)?;
                    return Ok(Word::Expand(Box::new(inner)));
                }
            }
            let w = parse_braced_word(cur)?;
            check_no_trailing_garbage(cur, bracket_term, "close-brace")?;
            Ok(w)
        }
        Token::DoubleQuote => {
            if cur.raw_strings() {
                if let Some((hashes, open_len)) = scan::raw_opener_at(cur.src_bytes(), cur.pos()) {
                    return parse_raw_string_word(cur, hashes, open_len, bracket_term);
                }
            }
            let w = parse_quoted_word(cur, bracket_term)?;
            check_no_trailing_garbage(cur, bracket_term, "close-quote")?;
            Ok(w)
        }
        _ => parse_bare_word(cur, bracket_term),
    }
}

/// Tcl forbids concatenating anything onto a word that began with `"` or
/// `{`: after the closer only whitespace, `;`, newline, `]` or EOF may
/// follow (`set v "ab"cd` -> "extra characters after close-quote").
fn check_no_trailing_garbage(cur: &Cursor, bracket_term: bool, closer: &str) -> ParseResult<()> {
    if cur.at_end_of_command(bracket_term) || cur.next_is_line_white() {
        Ok(())
    } else if cur.is(Token::Backslash) && cur.peek_at(1) == Token::Newline {
        // A line continuation right after the closer is whitespace
        // (parseOld-7.11: `eval "list a \"b c\"\<NL>d e"` → {a {b c} d e}).
        Ok(())
    } else {
        Err(cur.error(format!("extra characters after {}", closer)))
    }
}

// ---------------------------------------------------------------------------
// Raw string word: """text""" / "#""text""#" ... (opt-in)
// ---------------------------------------------------------------------------

/// Parse a raw-string literal at the current word start.  Content is kept
/// byte-for-byte (no substitutions, no backslash processing, no newline
/// folding), including CRLF.  `hashes` and `open_len` come from
/// [`scan::raw_opener_at`].
fn parse_raw_string_word(
    cur: &mut Cursor,
    hashes: usize,
    open_len: usize,
    bracket_term: bool,
) -> ParseResult<Word> {
    let err_line = cur.line();
    let opener = cur.pos();
    let content_start = opener + open_len;
    let after = scan::skip_raw_string(cur.src_bytes(), opener, hashes, open_len).map_err(|_| {
        ParseError {
            message: "missing close-raw-string".into(),
            line: err_line,
            column: 0,
            offset: opener,
            cmd_start: None,
            cmd_line: None,
            incomplete: true,
        }
    })?;
    let closer_len = if hashes == 0 { 3 } else { hashes + 3 };
    let content = cur
        .slice_range(content_start, after - closer_len)
        .to_string();
    let line = scan::line_at(cur.src_bytes(), after);
    cur.reset_to(after, line);
    check_no_trailing_garbage(cur, bracket_term, "close-raw-string")?;
    Ok(Word::Literal(content))
}

// ---------------------------------------------------------------------------
// Braced word: {text} — no substitution
// ---------------------------------------------------------------------------

fn parse_braced_word(cur: &mut Cursor) -> ParseResult<Word> {
    debug_assert!(cur.is(Token::LeftBrace));
    let err_line = cur.line();
    let opener = cur.pos();
    cur.advance(); // skip '{'
    let start = cur.pos();
    // 配对循环 = rd::scan::skip_braced（G1 1.4 单一规则源）。
    let after =
        scan::skip_braced(cur.src_bytes(), opener, "missing close-brace").map_err(|_| {
            ParseError {
                message: "missing close-brace".into(),
                line: err_line,
                column: 0,
                // tclsh logs the partial command THROUGH the unclosed opener
                // (`set x {`) — report the opener's offset, not scan end.
                offset: opener,
                cmd_start: None,
                cmd_line: None,
                incomplete: true,
            }
        })?;
    let text = cur.slice_range(start, after - 1);
    let line = scan::line_at(cur.src_bytes(), after);
    cur.reset_to(after, line);
    let processed = process_braced_backslash_newline(text);
    Ok(Word::Literal(processed))
}

// ---------------------------------------------------------------------------
// Quoted word: "text" — substitutions active
// ---------------------------------------------------------------------------

fn parse_quoted_word(cur: &mut Cursor, bracket_term: bool) -> ParseResult<Word> {
    debug_assert!(cur.is(Token::DoubleQuote));
    let err_line = cur.line();
    cur.advance(); // skip opening '"'

    let mut tokens = Tokens::new();
    let mut start = cur.pos();
    let opener = start - 1;

    while !cur.at_end() {
        match cur.peek() {
            Token::DoubleQuote => {
                if cur.pos() != start {
                    tokens.push_str(cur.slice(start));
                }
                cur.advance(); // skip closing '"'
                return Ok(tokens.take());
            }
            Token::LeftBracket => {
                if cur.pos() != start {
                    tokens.push_str(cur.slice(start));
                }
                let cmd_text = parse_cmd_sub(cur, bracket_term)?;
                tokens.push(Word::CommandSub(cmd_text));
                start = cur.pos();
            }
            Token::Dollar => {
                if cur.pos() != start {
                    tokens.push_str(cur.slice(start));
                }
                parse_dollar(cur, &mut tokens, bracket_term)?;
                start = cur.pos();
            }
            Token::Backslash => {
                if cur.pos() != start {
                    tokens.push_str(cur.slice(start));
                }
                {
                    let (ch, byte) = backslash_subst_ex(cur);
                    if byte {
                        tokens.mark_bytes();
                    }
                    tokens.push_char(ch);
                }
                start = cur.pos();
            }
            Token::Newline => {
                // tclParse.c 引号内 CRLF 归一化：\r\n 对 → 单 \n
                // （oracle 钉形 2026-12-04：引号内字面 CRLF 长 3 非 4）。
                // **advance 必须在席**——遗漏即游标停在 Newline 上
                // 无限 push '\n'（系统级 OOM 81GB 实证 2026-12-04）。
                if cur.pos() != start {
                    tokens.push_str(cur.slice(start));
                }
                tokens.push_char('\n');
                cur.advance();
                start = cur.pos();
            }
            _ => {
                cur.advance();
            }
        }
    }

    Err(ParseError {
        message: "missing \"".into(),
        line: err_line,
        column: 0,
        // tclsh logs the partial command through the opening quote.
        offset: opener,
        cmd_start: None,
        cmd_line: None,
        incomplete: true,
    })
}

// ---------------------------------------------------------------------------
// Bare word — no delimiters, substitutions active
// ---------------------------------------------------------------------------

fn parse_bare_word(cur: &mut Cursor, bracket_term: bool) -> ParseResult<Word> {
    let mut tokens = Tokens::new();
    let mut start = cur.pos();

    while !cur.at_end_of_command(bracket_term) && !cur.next_is_line_white() {
        match cur.peek() {
            Token::LeftBracket => {
                if cur.pos() != start {
                    tokens.push_str(cur.slice(start));
                }
                let cmd_text = parse_cmd_sub(cur, bracket_term)?;
                tokens.push(Word::CommandSub(cmd_text));
                start = cur.pos();
            }
            Token::Dollar => {
                if cur.pos() != start {
                    tokens.push_str(cur.slice(start));
                }
                parse_dollar(cur, &mut tokens, bracket_term)?;
                start = cur.pos();
            }
            Token::Backslash => {
                // tclsh: a backslash-newline inside a BARE word ends the
                // word (it is a word separator, not a space): `eval "list
                // a b\<NL>c d"` yields {a b c d} (parseOld-7.10).  Inside
                // quotes it stays a continuation space.
                if cur.peek_at(1) == Token::Newline {
                    if !tokens.is_empty() || cur.pos() != start {
                        // 词内已产出任一 token（TEXT/COMMAND/VARIABLE）——
                        // tclParse.c ParseTokens：`mask & TYPE_SPACE` 时
                        // `break` 出 token 循环 = 词在此终止；词间空白扫描
                        // （ParseWhiteSpace）吞 `\`+LF+后续 hspace 后开
                        // 新词。判据是 **token 数**，不是纯文本累积——
                        // `[cmd]\<NL>[cmd2]` 在 COMMAND token 后零纯文本
                        // （pos==start 且 parts 非空），旧判漏之 → 两
                        // [cmd] 被拼进同一词（fileName.test
                        // filename-11.17 族事故核，探针
                        // bsnl_word_termination.tcl 2026-12-14）；纯文本
                        // 累积面（`x/y\<NL>p/q`）仍由 pos != start 兜住
                        // （C 侧 TEXT token 逐段落盘）。
                        if cur.pos() != start {
                            tokens.push_str(cur.slice(start));
                        }
                        backslash_subst(cur);
                        return Ok(tokens.take());
                    }
                    // 词首零 token：续行是纯词前空白——吞掉续行继续当前
                    // 词，不物化空词（C 侧 goto finishToken 空 TEXT
                    // token；tclsh `list \<NL>b` → just "b"）。
                    backslash_subst(cur);
                    start = cur.pos();
                    continue;
                }
                if cur.pos() != start {
                    tokens.push_str(cur.slice(start));
                }
                {
                    let (ch, byte) = backslash_subst_ex(cur);
                    if byte {
                        tokens.mark_bytes();
                    }
                    tokens.push_char(ch);
                }
                start = cur.pos();
            }
            _ => {
                cur.advance();
            }
        }
    }

    if cur.pos() != start {
        tokens.push_str(cur.slice(start));
    }

    Ok(tokens.take())
}

// ---------------------------------------------------------------------------
// Variable reference: $name, ${name}, $name(index)
// ---------------------------------------------------------------------------

fn parse_dollar(cur: &mut Cursor, tokens: &mut Tokens, _bracket_term: bool) -> ParseResult<()> {
    debug_assert!(cur.is(Token::Dollar));
    cur.advance(); // skip '$'

    match cur.peek() {
        Token::LeftBracket => {
            // `$[...]`: orphan `$` + command substitution (X2 - the jimtcl
            // expression sugar conflicted with Tcl 9; oracle
            // `set x $[list a b]` = "$a b").
            let cmd_text = parse_cmd_sub(cur, _bracket_term)?;
            tokens.push_char('$');
            tokens.push(Word::CommandSub(cmd_text));
        }
        Token::LeftBrace => {
            // ${var_name}
            cur.advance(); // skip '{'
            let start = cur.pos();
            // tclParse.c 的 ${} 扫描（tclVar.c Tcl_ParseVarName 同律）：
            // 花括号**嵌套配对**（oracle 钉形 ${x{y}z} 名 = x{y}z）；
            // 反斜杠跳过其后字符（${a\}b} 名 = a\}b）。配对循环 =
            // rd::scan::skip_braced（G1 1.4 单一规则源）。
            let after = scan::skip_braced(
                cur.src_bytes(),
                start - 1,
                "missing close-brace for variable name",
            )
            .map_err(|f| {
                let line = if f.message == "missing close-bracket" {
                    cur.line()
                } else {
                    scan::line_at(cur.src_bytes(), f.offset)
                };
                ParseError {
                    message: f.message.into(),
                    line,
                    column: 0,
                    offset: f.offset,
                    cmd_start: None,
                    cmd_line: None,
                    incomplete: f.incomplete,
                }
            })?;
            let name = cur.slice_range(start, after - 1).to_string();
            let line = scan::line_at(cur.src_bytes(), after);
            cur.reset_to(after, line);

            // A braced name NEVER takes array-element syntax: in tclsh
            // `${arrayname}($name)` substitutes the name and the
            // parenthesized tail stays literal text (parray prints
            // "x(a)" that way) — terminate at the `}` unconditionally.
            tokens.push(Word::VarRef(name));
        }
        Token::LeftParen => {
            // Empty-name array (tclParse.c:1450): `$(x)` is `${}(x)` =
            // element x of the array named "" and `$()` is element "".
            // Index grammar = same source as $name(index)
            // (skip_var_index: first `)` terminates; paren/quote/brace
            // inside are hard errors).
            let paren = cur.pos();
            let after = scan::skip_var_index(cur.src_bytes(), paren, 0).map_err(|f| {
                let line = if f.message == "missing close-bracket" {
                    cur.line()
                } else {
                    scan::line_at(cur.src_bytes(), f.offset)
                };
                ParseError {
                    message: f.message.into(),
                    line,
                    column: 0,
                    offset: f.offset,
                    cmd_start: None,
                    cmd_line: None,
                    incomplete: f.incomplete,
                }
            })?;
            let idx = cur.slice_range(paren, after).to_string();
            let line = scan::line_at(cur.src_bytes(), after);
            cur.reset_to(after, line);
            tokens.push(Word::VarRef(idx));
        }
        t => {
            let is_var_start = match t {
                Token::Other(c) if c.is_ascii_alphanumeric() || c == '_' => true,
                Token::Colon if cur.peek_at(1) == Token::Colon => true,
                _ => false,
            };
            if is_var_start {
                // $name or $name(index) or $ns::name
                let start = cur.pos();
                loop {
                    match cur.peek() {
                        Token::Other(c) if Cursor::is_varname_char(c) => cur.advance(),
                        Token::Colon if cur.peek_at(1) == Token::Colon => {
                            cur.advance();
                            cur.advance();
                        }
                        _ => break,
                    }
                }
                let name = cur.slice(start).to_string();

                if cur.is(Token::LeftParen) {
                    // 下标文法 = rd::scan::skip_var_index（G1 1.4 单一
                    // 规则源，9.1 TYPE_BAD_ARRAY_INDEX 律：首个 `)` 终止
                    // （parseOld-10.14 同律）、`(`/`"`/`{`/`}` 硬解析错
                    // （g1x/g2x/g7x/g8x 钉形 2026-12-06——原宽宏配对 +
                    // jimtcl backtrack 与 oracle 分歧）。tclsh 在 PARSE
                    // 期扫描整个下标，先于任何变量查找：`$x000...(` 无
                    // 闭合是语法错，不是前缀名读取。
                    let paren = cur.pos();
                    let after = scan::skip_var_index(cur.src_bytes(), paren, 0).map_err(|f| {
                        let line = if f.message == "missing close-bracket" {
                            cur.line()
                        } else {
                            scan::line_at(cur.src_bytes(), f.offset)
                        };
                        ParseError {
                            message: f.message.into(),
                            line,
                            column: 0,
                            offset: f.offset,
                            cmd_start: None,
                            cmd_line: None,
                            incomplete: f.incomplete,
                        }
                    })?;
                    let idx = cur.slice_range(paren + 1, after - 1).to_string();
                    let line = scan::line_at(cur.src_bytes(), after);
                    cur.reset_to(after, line);
                    tokens.push(Word::VarRef(format!("{}({})", name, idx)));
                } else {
                    tokens.push(Word::VarRef(name));
                }
            } else {
                // Orphan $: not followed by valid var name char
                tokens.push_char('$');
            }
        }
    }

    Ok(())
}

/// Try to parse `$(expr)` sugar: when `$` is followed by `(`, parse balanced
/// parens and return the expression content. Returns `None` if no closing `)` found.
fn try_parse_expr_sugar(cur: &mut Cursor) -> Option<String> {
    debug_assert!(cur.is(Token::LeftParen));
    let save = cur.checkpoint();
    cur.advance(); // skip '('
    let content_start = cur.pos();
    let mut depth: u32 = 1;

    while !cur.at_end() && depth > 0 {
        match cur.peek() {
            Token::LeftParen => {
                depth += 1;
                cur.advance();
            }
            Token::RightParen => {
                depth -= 1;
                if depth == 0 {
                    let expr = cur.slice(content_start).to_string();
                    cur.advance(); // skip closing ')'
                    return Some(expr);
                }
                cur.advance();
            }
            Token::Backslash => {
                cur.advance();
                if !cur.at_end() {
                    cur.advance();
                }
            }
            _ => {
                cur.advance();
            }
        }
    }

    // No balanced close — restore cursor
    cur.restore(save);
    None
}

// ---------------------------------------------------------------------------
// Command substitution: [script]
// ---------------------------------------------------------------------------

/// Parse `[...]` and return the inner script text.
///
/// 边界规则全部来自 rd::scan::skip_bracket_script（G1 1.4 单一规则源，
/// oracle tclParse.c ParseCommand 律：命令起始位注释、词首引号/花括号、
/// `{*}` 展开、trailing-garbage、`$` 引用的下标吞 `]`——x1/p3c 钉形）。
/// 本函数只剩：调原语 → 切内容文本 → 重建游标与错误映射。
pub fn parse_cmd_sub(cur: &mut Cursor, _bracket_term: bool) -> ParseResult<String> {
    debug_assert!(cur.is(Token::LeftBracket));
    let err_line = cur.line();
    let opener = cur.pos();
    let src = cur.src_bytes();
    let after =
        scan::skip_bracket_script_with_options(src, opener, 0, cur.raw_strings()).map_err(|f| {
            // EOF 归因 = 最内层未闭合 `[`（f.offset），行号沿用调用点的
            // err_line（原栈实现语义）；其余失败（词区未闭/trailing-garbage/
            // 嵌套上限）blame 点即行号。
            scan_fail_error(src, err_line, f)
        })?;
    let content = cur.slice_range(opener + 1, after - 1).to_string();
    let line = scan::line_at(src, after);
    cur.reset_to(after, line);
    Ok(content)
}

/// Map a boundary-scan failure to the cursor's ParseError conventions:
/// `missing close-bracket` keeps the caller's entry line (the original
/// opener-stack behaviour), everything else blames `f.offset`'s own line.
fn scan_fail_error(src: &[u8], err_line: usize, f: ScanFail) -> ParseError {
    let line = if f.message == "missing close-bracket" {
        err_line
    } else {
        scan::line_at(src, f.offset)
    };
    ParseError {
        message: f.message.into(),
        line,
        column: 0,
        offset: f.offset,
        cmd_start: None,
        cmd_line: None,
        incomplete: f.incomplete,
    }
}
