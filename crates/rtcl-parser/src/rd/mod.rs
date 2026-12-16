//! Recursive descent Tcl parser.
//!
//! Inspired by Molt (Rust) and jimtcl (C). Produces the same
//! [`Command`] / [`Word`] AST as the PEG backend.
#![allow(dead_code)]

mod cursor;
pub(crate) mod escape;
pub mod scan; // 边界扫描单一规则源（G1 1.4）——外部消费者经 lib.rs 再导出
pub mod token; // Public for re-export in lib.rs
mod tokens;
mod word;

use crate::{Command, ParseOptions, ParseResult, SrcSpan};
use cursor::Cursor;
use word::parse_next_word;

// Re-export Token for use within the crate
pub use token::Token;

/// Parse Tcl source code into a list of [`Command`]s.
pub fn parse(source: &str) -> ParseResult<Vec<Command>> {
    parse_with_options(source, ParseOptions::default())
}

/// Parse with explicit parser options (see [`ParseOptions`]).
pub fn parse_with_options(source: &str, opts: ParseOptions) -> ParseResult<Vec<Command>> {
    let mut cur = Cursor::new_with_options(source, opts.raw_strings);
    parse_script(&mut cur, false)
}

/// 与 [`parse`] 同一次 canonical 解析，并带回 tclParse.c 的
/// `parse.incomplete`（`info complete` 的单源：成功路径的续行/注释
/// 未完由解析器现场记录，区域未闭合经 `ParseError.incomplete`）。
pub fn parse_partial(source: &str) -> (ParseResult<Vec<Command>>, bool) {
    parse_partial_with_options(source, ParseOptions::default())
}

/// [`parse_partial`] with explicit parser options.
pub fn parse_partial_with_options(
    source: &str,
    opts: ParseOptions,
) -> (ParseResult<Vec<Command>>, bool) {
    let mut cur = Cursor::new_with_options(source, opts.raw_strings);
    let r = parse_script(&mut cur, false);
    (r, cur.parser_incomplete)
}

/// Incremental command reader, matching tclsh's eval model: each command is
/// parsed only when the previous one has finished executing, so an earlier
/// command runs (and prints) before a later syntax error is reported.
///
/// Spans and line numbers are absolute in the original `source`.
pub struct IncrementalScript<'a> {
    source: &'a str,
    offset: usize,
    line: usize,
    raw_strings: bool,
}

impl<'a> IncrementalScript<'a> {
    pub fn new(source: &'a str) -> Self {
        Self::new_with_options(source, ParseOptions::default())
    }

    /// Create an incremental reader with explicit parser options.
    pub fn new_with_options(source: &'a str, opts: ParseOptions) -> Self {
        Self {
            source,
            offset: 0,
            line: 1,
            raw_strings: opts.raw_strings,
        }
    }

    /// Byte offset of the next unparsed command (after the last returned one).
    pub fn offset(&self) -> usize {
        self.offset
    }

    /// Parse and return the next command, or `None` at end of input.
    pub fn next_command(&mut self) -> ParseResult<Option<Command>> {
        if self.offset >= self.source.len() {
            return Ok(None);
        }
        let mut cur =
            Cursor::new_at_with_options(self.source, self.offset, self.line, self.raw_strings);
        skip_command_separators(&mut cur);
        if cur.at_end() {
            self.offset = self.source.len();
            return Ok(None);
        }
        let cmd = parse_command(&mut cur, false)?;
        let next = cur.pos();
        self.line += self.source[self.offset..next]
            .bytes()
            .filter(|b| *b == b'\n')
            .count();
        self.offset = next;
        Ok(Some(cmd))
    }
}

fn parse_script(cur: &mut Cursor, bracket_term: bool) -> ParseResult<Vec<Command>> {
    let mut commands = Vec::new();

    loop {
        skip_command_separators(cur);

        if cur.at_end() || (bracket_term && cur.is(Token::RightBracket)) {
            break;
        }

        let cmd = parse_command(cur, bracket_term)?;
        if !cmd.words.is_empty() {
            commands.push(cmd);
        }
    }

    Ok(commands)
}

/// Skip whitespace (including newlines), semicolons, and comments between commands.
fn skip_command_separators(cur: &mut Cursor) {
    loop {
        while cur.peek().is_any_whitespace() || cur.is(Token::Semicolon) {
            cur.advance();
        }
        if cur.is(Token::Hash) {
            skip_comment(cur);
        } else {
            break;
        }
    }
}

/// Skip a comment line. `#` at command position, with `\<newline>` continuation.
/// The tokenizer normalizes line endings, so we just look for Token::Newline.
fn skip_comment(cur: &mut Cursor) {
    debug_assert!(cur.is(Token::Hash));
    cur.advance(); // skip '#'
                   // tclParse.c ParseComment 的 incomplete 跟踪：注释内 `\`+换行 续行
                   // 置真；任何随后的普通字符（含续行后的正文）置假；行尾普通换行
                   // 结束注释**不改**该值；EOF 前的 lone `\` 直接 break 保留旧值。
    let mut incomplete = false;
    loop {
        match cur.peek() {
            Token::Eof => break,
            Token::Newline => {
                cur.advance();
                break;
            }
            Token::Backslash => {
                cur.advance(); // skip '\'
                if cur.at_end() {
                    break; // lone '\' at EOF: keep current value
                }
                if cur.is(Token::Newline) {
                    incomplete = true;
                    cur.advance();
                } else {
                    incomplete = false;
                    cur.advance(); // skip the escaped char
                }
            }
            _ => {
                incomplete = false;
                cur.advance();
            }
        }
    }
    cur.parser_incomplete |= incomplete;
}

fn parse_command(cur: &mut Cursor, bracket_term: bool) -> ParseResult<Command> {
    // X15/info-30（bs-nl 单根修复 2026-12-08）：命令行 = tokenizer
    // **活行**（skip 后 = 命令真起始行；cur.line() = 末令牌起始行的
    // 滞留值——前导空行/续行体的命令行曾 -k，复合续行面总根）。
    let line = cur.tokenizer_line();
    let start = cur.pos();
    let mut words = Vec::new();
    let mut word_srcs = Vec::new();

    while !cur.at_end_of_command(bracket_term) {
        let wstart = cur.pos();
        words.push(parse_next_word(cur, bracket_term).map_err(|mut pe| {
            // tclsh TclLogCommandInfo 的 parse 失败归属:错误上浮时改记
            // **最外层**命令的起点/行号(TclEvalEx 的 parse 事件)——嵌套
            // 引文/bracket 递归里死掉的错误保留外层命令跨度(globprobe
            // 钉形: 引文 = 命令起点..最深 opener、150-cap 多行、行 7;
            // 单行命令退化同形——b1/b2/b5 的 `set x [` 不变)。逐层
            // 覆写使最外层 parse_command 的章最终生效。
            pe.cmd_start = Some(start);
            pe.cmd_line = Some(line);
            pe
        })?);
        word_srcs.push(SrcSpan {
            start: wstart as u32,
            end: cur.pos() as u32,
        });
        cur.skip_line_whitespace();
    }

    // Consume the command terminator (newline or semicolon) — but NOT `]`
    // The tokenizer has already normalized line endings.
    match cur.peek() {
        Token::Newline | Token::Semicolon => {
            cur.advance();
        }
        _ => {}
    }

    // Source text as tclsh quotes it in errorInfo frames: the range as
    // written (leading whitespace already skipped by the separator skip),
    // with one trailing terminator stripped.  Offsets only — consumers
    // slice the owning ScriptUnit's source.
    let mut end = cur.pos();
    if end > start {
        let last = cur.byte(end - 1);
        if last == b'\n' || last == b';' {
            end -= 1;
        }
    }

    Ok(Command {
        words,
        line,
        text: SrcSpan {
            start: start as u32,
            end: end as u32,
        },
        word_srcs: std::rc::Rc::from(word_srcs),
    })
}
