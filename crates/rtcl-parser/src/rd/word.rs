//! Word-level parsing: braced, quoted, bare, variable, command substitution.

use crate::{ParseError, ParseResult, Word};
use super::cursor::Cursor;
use super::token::Token;
use super::escape::{backslash_subst, process_braced_backslash_newline};
use super::tokens::Tokens;

// ---------------------------------------------------------------------------
// Top-level word dispatch
// ---------------------------------------------------------------------------

pub fn parse_next_word(cur: &mut Cursor, bracket_term: bool) -> ParseResult<Word> {
    match cur.peek() {
        Token::LeftBrace => {
            // Check for {*} expand syntax
            // We need to look at the raw string to detect "{*}"
            let rest = cur.rest();
            if rest.starts_with("{*}") {
                let after = rest.get(3..).and_then(|s| s.chars().next());
                // {*} followed by non-whitespace and not end = expand
                let is_expand = match after {
                    None => false,
                    Some(c) => {
                        !c.is_whitespace() && c != ';' && !(bracket_term && c == ']')
                    }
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
fn check_no_trailing_garbage(
    cur: &Cursor,
    bracket_term: bool,
    closer: &str,
) -> ParseResult<()> {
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
// Braced word: {text} — no substitution
// ---------------------------------------------------------------------------

fn parse_braced_word(cur: &mut Cursor) -> ParseResult<Word> {
    debug_assert!(cur.is(Token::LeftBrace));
    let err_line = cur.line();
    cur.advance(); // skip '{'
    let mut depth: u32 = 1;
    let start = cur.pos();

    while !cur.at_end() {
        match cur.peek() {
            Token::LeftBrace => {
                depth += 1;
                cur.advance();
            }
            Token::RightBrace => {
                depth -= 1;
                if depth == 0 {
                    let text = cur.slice(start);
                    cur.advance(); // skip closing '}'
                    let processed = process_braced_backslash_newline(text);
                    return Ok(Word::Literal(processed));
                }
                cur.advance();
            }
            Token::Backslash => {
                cur.advance(); // skip '\'
                if !cur.at_end() {
                    cur.advance(); // skip next token (prevents \{ or \} from affecting depth)
                }
            }
            _ => {
                cur.advance();
            }
        }
    }

    Err(ParseError {
        message: "missing close-brace".into(),
        line: err_line,
        column: 0,
        // tclsh logs the partial command THROUGH the unclosed opener
        // (`set x {`) — report the opener's offset, not scan end.
        offset: start - 1,
        cmd_start: None,
        cmd_line: None,
    })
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
                tokens.push_char(backslash_subst(cur));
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
                    if cur.pos() != start {
                        tokens.push_str(cur.slice(start));
                        backslash_subst(cur);
                        return Ok(tokens.take());
                    }
                    // Nothing accumulated: the continuation is pure
                    // whitespace at the word's start — consume it and keep
                    // scanning so no empty word materializes (tclsh
                    // `list \<NL>b` → just "b").
                    backslash_subst(cur);
                    start = cur.pos();
                    continue;
                }
                if cur.pos() != start {
                    tokens.push_str(cur.slice(start));
                }
                tokens.push_char(backslash_subst(cur));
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
            // $[...] expr sugar (jimtcl extension): evaluate content as expression
            let cmd_text = parse_cmd_sub(cur, _bracket_term)?;
            tokens.push(Word::ExprSugar(cmd_text));
        }
        Token::LeftBrace => {
            // ${var_name}
            cur.advance(); // skip '{'
            let start = cur.pos();
            // tclParse.c 的 ${} 扫描：花括号**嵌套配对**（内层 { 加
            // 深、} 递减，终止于深度归零的首个 }——oracle 钉形
            // ${x{y}z} 名 = x{y}z）；反斜杠跳过其后字符（`\}` 不终
            // 止、反斜杠字面保留——${a\}b} 名 = a\}b）；无转义解码。
            let mut depth = 1usize;
            while !cur.at_end() {
                match cur.peek() {
                    Token::LeftBrace => depth += 1,
                    Token::RightBrace => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    Token::Backslash => {
                        cur.advance();
                        if !cur.at_end() {
                            cur.advance();
                        }
                        continue;
                    }
                    _ => {}
                }
                cur.advance();
            }
            if cur.at_end() {
                return Err(cur.error("missing close-brace for variable name"));
            }
            let name = cur.slice(start).to_string();
            cur.advance(); // skip '}'

            // A braced name NEVER takes array-element syntax: in tclsh
            // `${arrayname}($name)` substitutes the name and the
            // parenthesized tail stays literal text (parray prints
            // "x(a)" that way) — terminate at the `}` unconditionally.
            tokens.push(Word::VarRef(name));
        }
        Token::LeftParen => {
            // $(...) expr sugar (jimtcl default): evaluate content as expression
            // Only when $ is NOT followed by a variable name char.  An EMPTY
            // `$()` is standard Tcl: the variable literally named "()" —
            // `can't read "()": no such variable` (parseOld-5.12) — so the
            // sugar only applies to non-empty content.
            match try_parse_expr_sugar(cur) {
                Some(expr) if !expr.is_empty() => tokens.push(Word::ExprSugar(expr)),
                Some(_) => tokens.push(Word::VarRef("()".to_string())),
                // No closing ')' found — treat $ as orphan
                None => tokens.push_char('$'),
            }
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
                    if let Some(idx) = try_parse_var_index(cur) {
                        tokens.push(Word::VarRef(format!("{}({})", name, idx)));
                    } else {
                        // tclsh scans for the closing `)` at PARSE time,
                        // before any variable lookup: `$x000...(` with no
                        // closer is a syntax error, not a read of the
                        // prefix name (parseOld-10.14).
                        return Err(cur.error("missing )"));
                    }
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

/// Try to parse an array index: `(...)`.
///
/// Returns `Some(index)` if a matching `)` was found.
/// If no `)` is found, restores the cursor to before `(` and returns `None`.
/// If parens are nested but unbalanced, backtracks to after the last `)` found
/// (jimtcl-compatible behavior).
fn try_parse_var_index(cur: &mut Cursor) -> Option<String> {
    debug_assert!(cur.is(Token::LeftParen));
    let save = cur.checkpoint();
    cur.advance(); // skip '('
    let mut depth: u32 = 1;
    let content_start = cur.pos();

    // Track state right after the last ')' encountered at any depth
    let mut last_close_end: Option<usize> = None;
    let mut last_close_checkpoint: Option<super::cursor::CursorCheckpoint> = None;

    while !cur.at_end() && depth > 0 {
        match cur.peek() {
            Token::LeftParen => {
                depth += 1;
                cur.advance();
            }
            Token::RightParen => {
                depth -= 1;
                if depth == 0 {
                    let idx = cur.slice(content_start).to_string();
                    cur.advance(); // skip closing ')'
                    return Some(idx);
                }
                let close_pos = cur.pos();
                cur.advance(); // advance past ')'
                last_close_end = Some(close_pos);
                last_close_checkpoint = Some(cur.checkpoint());
            }
            Token::Backslash => {
                cur.advance(); // skip '\'
                if !cur.at_end() {
                    cur.advance(); // skip escaped char
                }
            }
            _ => {
                cur.advance();
            }
        }
    }

    // Unbalanced: backtrack
    if let Some(close_pos) = last_close_end {
        // Found at least one ')' but nesting didn't balance.
        // Backtrack to just after the last ')' found.
        let idx = cur.slice_range(content_start, close_pos).to_string();
        if let Some(cp) = last_close_checkpoint {
            cur.restore(cp);
        }
        return Some(idx);
    }

    // No ')' found at all — not an array index. Restore cursor.
    cur.restore(save);
    None
}

// ---------------------------------------------------------------------------
// Command substitution: [script]
// ---------------------------------------------------------------------------

/// Command-substitution nesting a script may contain: tclsh's evaluation
/// nesting limit (it reports `too many nested evaluations` past it).
///
/// The whole chain below a bracket lies inside that bracket, so the
/// outermost parse sees the full depth in one scan. Refusing it there —
/// before any per-level re-parse (quadratic) or native recursion (the
/// compiler inlining each level, the tree engine evaluating each level)
/// runs — is what keeps `[list [list [ … 20,000 deep …` from aborting.
pub(crate) const SUB_NEST_LIMIT: usize = 1000;

/// Parse `[...]` and return the inner script text.
///
/// Uses jimtcl-style `startofword` tracking so that `"` and `{` only
/// trigger sub-parsing when they appear at word boundaries.
pub fn parse_cmd_sub(cur: &mut Cursor, _bracket_term: bool) -> ParseResult<String> {
    debug_assert!(cur.is(Token::LeftBracket));
    let err_line = cur.line();
    let opener = cur.pos();
    cur.advance(); // skip '['
    let start = cur.pos();
    // Opener stack, not a scalar depth: on EOF failure tclsh reports the
    // **deepest still-unclosed `[`**, not this call's own opener.  tclParse.c
    // ParseTokens bracket branch parses the bracket content COMMAND BY
    // COMMAND (Tcl_ParseCommand per command); the bracket only closes when a
    // parsed command's term is `]` (a `]` inside quotes/braces never closes).
    // When the loop runs out of input it errors with term = tokenPtr->start
    // = the `[` of THAT innermost scanning bracket (tclParse.c:1163), and
    // every enclosing level propagates it verbatim (`parsePtr->term =
    // nestedPtr->term`, tclParse.c:1136).  A flat depth counter can only
    // report its own opener — globprobe pinned the difference (tclsh 行 11/12
    // 处截, rtcl 行 9).  The stack top at EOF = that innermost scanning
    // bracket, because quote/brace consumption boundaries are identical.
    let mut openers: Vec<usize> = vec![opener];
    let mut startofword = true;

    while !cur.at_end() && !openers.is_empty() {
        match cur.peek() {
            Token::LeftBracket => {
                if openers.len() > SUB_NEST_LIMIT {
                    return Err(ParseError {
                        message: "too many nested evaluations (infinite loop?)".into(),
                        line: cur.line(),
                        column: 0,
                        offset: cur.pos(),
                        cmd_start: None,
                        cmd_line: None,
                    });
                }
                openers.push(cur.pos());
                startofword = true;
                cur.advance();
            }
            Token::RightBracket => {
                openers.pop();
                if openers.is_empty() {
                    let content = cur.slice(start).to_string();
                    cur.advance(); // skip ']'
                    return Ok(content);
                }
                startofword = false;
                cur.advance();
            }
            Token::LeftBrace if startofword => {
                // `{*}` word-expansion marker (tclParse.c:344-357): a
                // braced word whose contents are exactly `*` followed by a
                // non-whitespace, non-command-end char is the expansion
                // prefix — the word parse continues after it (`concat
                // {*}$args x` must not trip the close-brace follower
                // check).  With whitespace/EOF after, it is just the
                // literal word `*`.
                // 4 字节源码直查——peek_at(1..3) 是全量 tokenizer 克隆
                //（subst 扫描里每花括号词起步都走这里，三连克隆曾成
                // 热路径衰退点）；`{*}` 全 ASCII，字节比对同义。
                // rest() = 当前 token 起至源尾（slice(start) 是
                // [start..token_start) 恒空——首版误用令 {*} 全灭，
                // zd9 钉形；slice_range 是 assert 边界，incr_window_p19
                // 钉形）。len>=4 守 EOF（`{*}` 于源尾 = 字面词 `*`）。
                let rest = cur.rest().as_bytes();
                let is_expand_marker = rest.len() >= 4
                    && rest[1] == b'*'
                    && rest[2] == b'}'
                    && !matches!(rest[3], b' ' | b'\t' | b'\r' | b'\n' | b';');
                if is_expand_marker {
                    cur.advance(); // '{'
                    cur.advance(); // '*'
                    cur.advance(); // '}'
                    startofword = true; // the expanded word starts here
                    continue;
                }
                skip_braced(cur)?;
                // tclParse.c:279 — each per-command parse raises "extra
                // characters after close-brace" the moment a braced word
                // closes without whitespace/terminator following, BEFORE
                // the bracket loop ever discovers a missing `]` (audit-A
                // a10: `t a12 {puts }extra}` inside an unclosed `[` must
                // error brace-extra, not missing close-bracket).  The scan
                // is always bracket context, so `]` counts as terminator.
                check_no_trailing_garbage(cur, true, "close-brace")?;
                startofword = false;
            }
            Token::DoubleQuote if startofword => {
                skip_quoted_in_cmd(cur)?;
                check_no_trailing_garbage(cur, true, "close-quote")?;
                startofword = false;
            }
            Token::Whitespace | Token::CarriageReturn | Token::Newline | Token::Semicolon => {
                startofword = true;
                cur.advance();
            }
            Token::Backslash => {
                cur.advance(); // skip '\'
                let continuation = !cur.at_end() && cur.peek() == Token::Newline;
                if !cur.at_end() {
                    cur.advance(); // skip escaped char
                }
                // backslash-newline is whitespace (line continuation): the
                // next token starts a fresh word (`list a\<NL>{b]}` keeps
                // `{b]}` atomic instead of misclosing at its `]`).
                startofword = continuation;
            }
            _ => {
                startofword = false;
                cur.advance();
            }
        }
    }

    Err(ParseError {
        message: "missing close-bracket".into(),
        line: err_line,
        column: 0,
        // tclsh logs the partial command through the **innermost still-open
        // `[`** at EOF (ParseTokens bracket 分支 numBytes==0 时
        // term = tokenPtr->start,嵌套失败逐层原样上浮)——单层退化同形
        // (b1/b2/b5 钉形: `set x [abc...` 栈只剩 opener,引文 `set x [`
        // 不变;globprobe gp11/13 多层形: 栈顶 = 行 11/12 的 `[`)。
        offset: *openers.last().unwrap(),
        cmd_start: None,
        cmd_line: None,
    })
}

/// Skip a `{...}` block inside command substitution (find matching `}`).
fn skip_braced(cur: &mut Cursor) -> ParseResult<()> {
    debug_assert!(cur.is(Token::LeftBrace));
    let err_line = cur.line();
    // tclsh logs the partial command THROUGH the unclosed opener (`expr {`)
    // — report the opener's offset, not the scan end (t2 钉形：命令替换内
    // 未闭合 brace 词，引文截到 opener；同顶层 brace 词分支的 start-1)。
    let opener_pos = cur.pos();
    cur.advance();
    let mut depth: u32 = 1;

    while !cur.at_end() && depth > 0 {
        match cur.peek() {
            Token::LeftBrace => {
                depth += 1;
                cur.advance();
            }
            Token::RightBrace => {
                depth -= 1;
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

    if depth > 0 {
        Err(ParseError {
            message: "missing close-brace".into(),
            line: err_line,
            column: 0,
            offset: opener_pos,
            cmd_start: None,
            cmd_line: None,
        })
    } else {
        Ok(())
    }
}

/// Skip a `"..."` string inside command substitution (find matching `"`).
fn skip_quoted_in_cmd(cur: &mut Cursor) -> ParseResult<()> {
    debug_assert!(cur.is(Token::DoubleQuote));
    let err_line = cur.line();
    let opener = cur.pos();
    cur.advance(); // skip opening '"'

    while !cur.at_end() {
        match cur.peek() {
            Token::DoubleQuote => {
                cur.advance();
                return Ok(());
            }
            // 引号词内 `[` 开命令替换(tclsh 同,不要求词首)——递归
            // scan 其内容到匹配 `]`(globprobe 行 7 `"a["` 钉形:不递归
            // 会让引号词吞掉整个剩余脚本,报错形态错成 missing "）。
            Token::LeftBracket => {
                parse_cmd_sub(cur, false)?;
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

    Err(ParseError {
        message: "missing \"".into(),
        line: err_line,
        column: 0,
        // tclsh logs the partial command THROUGH the opening quote
        // (gp_2 钉形: `set x [foo "a[\nbar]` → 引文 `set x [foo "`).
        offset: opener,
        cmd_start: None,
        cmd_line: None,
    })
}
