//! Recursive descent Tcl parser.
//!
//! Inspired by Molt (Rust) and jimtcl (C). Produces the same
//! [`Command`] / [`Word`] AST as the PEG backend.
#![allow(dead_code)]

mod cursor;
mod escape;
pub mod scan; // 边界扫描单一规则源（G1 1.4）——外部消费者经 lib.rs 再导出
pub mod token;  // Public for re-export in lib.rs
mod tokens;
mod word;

use crate::{Command, ParseResult, SrcSpan};
use cursor::Cursor;
use word::parse_next_word;

// Re-export Token for use within the crate
pub use token::Token;

/// Parse Tcl source code into a list of [`Command`]s.
pub fn parse(source: &str) -> ParseResult<Vec<Command>> {
    let mut cur = Cursor::new(source);
    parse_script(&mut cur, false)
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
}

impl<'a> IncrementalScript<'a> {
    pub fn new(source: &'a str) -> Self {
        Self { source, offset: 0, line: 1 }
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
        let mut cur = Cursor::new_at(self.source, self.offset, self.line);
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
    loop {
        match cur.peek() {
            Token::Eof => break,
            Token::Newline => {
                cur.advance();
                break;
            }
            Token::Backslash => {
                cur.advance(); // skip '\'
                // Check for line continuation
                if cur.peek() == Token::Newline {
                    cur.advance(); // continuation: comment extends to next line
                } else if !cur.at_end() {
                    cur.advance(); // skip the char after backslash
                }
            }
            _ => {
                cur.advance();
            }
        }
    }
}

fn parse_command(cur: &mut Cursor, bracket_term: bool) -> ParseResult<Command> {
    // X15/info-30（bs-nl 单根修复 2026-12-08）：命令行 = tokenizer
    // **活行**（skip 后 = 命令真起始行；cur.line() = 末令牌起始行的
    // 滞留值——前导空行/续行体的命令行曾 -k，复合续行面总根）。
    let line = cur.tokenizer_line();
    let start = cur.pos();
    if std::env::var_os("RTCL_PL").is_some() {
        let head = cur.slice(start);
        eprintln!("PL line={} start={} head={:?}", line, start, &head[..head.len().min(20)]);
    }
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
        word_srcs.push(SrcSpan { start: wstart as u32, end: cur.pos() as u32 });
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
        text: SrcSpan { start: start as u32, end: end as u32 },
        word_srcs: std::rc::Rc::from(word_srcs),
    })
}
