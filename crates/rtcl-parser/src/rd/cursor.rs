//! Index-based scanner over UTF-8 input.
//!
//! This cursor uses the token-based tokenizer internally, providing
//! normalized line ending handling:
//! - `\n` and `\r\n` are both treated as `Token::Newline`
//! - Standalone `\r` is treated as `Token::CarriageReturn` (whitespace)

use super::token::{Checkpoint, Token, Tokenizer};
use crate::ParseError;

pub(crate) struct Cursor<'a> {
    input: &'a str,
    /// 解析器级 completeness（成功路径——续行在 EOF；tclParse.c 的
    /// parse.incomplete）。`parse_partial` 读取。
    pub(crate) parser_incomplete: bool,
    tokenizer: Tokenizer<'a>,
    /// The current token (what `peek()` returns).
    current: Token,
    /// Byte offset where the current token starts.
    token_start: usize,
    /// Line number at the start of the current token (1-based).
    token_line: usize,
    /// Opt-in raw-string syntax at word start.
    raw_strings: bool,
}

impl<'a> Cursor<'a> {
    pub fn new(input: &'a str) -> Self {
        Self::new_with_options(input, false)
    }

    pub(crate) fn new_with_options(input: &'a str, raw_strings: bool) -> Self {
        Self::new_at_with_options(input, 0, 1, raw_strings)
    }

    pub(crate) fn new_at_with_options(
        input: &'a str,
        offset: usize,
        line: usize,
        raw_strings: bool,
    ) -> Self {
        let mut tokenizer = Tokenizer::new_at(input, offset, line);
        let token_start = tokenizer.pos();
        let token_line = tokenizer.line();
        let current = tokenizer.next_token();
        Self {
            input,
            tokenizer,
            current,
            token_start,
            token_line,
            raw_strings,
            parser_incomplete: false,
        }
    }

    #[inline]
    pub(crate) fn raw_strings(&self) -> bool {
        self.raw_strings
    }

    #[inline]
    pub fn at_end(&self) -> bool {
        self.current == Token::Eof
    }

    /// Peek the current token.
    #[inline]
    pub fn peek(&self) -> Token {
        self.current
    }

    /// Peek the token at `offset` from the current position.
    /// `peek_at(0)` == `peek()`.
    #[inline]
    pub fn peek_at(&self, offset: usize) -> Token {
        if offset == 0 {
            return self.current;
        }
        let mut temp = self.tokenizer.clone();
        let mut tok = Token::Eof;
        for _ in 0..offset {
            tok = temp.next_token();
        }
        tok
    }

    /// Advance by one token.
    #[inline]
    pub fn advance(&mut self) {
        self.token_start = self.tokenizer.pos();
        self.token_line = self.tokenizer.line();
        self.current = self.tokenizer.next_token();
    }

    /// Current token is the given token.
    #[inline]
    pub fn is(&self, tok: Token) -> bool {
        self.current == tok
    }

    /// Remaining input slice from the start of the current token.
    pub fn rest(&self) -> &'a str {
        &self.input[self.token_start..]
    }

    /// Slice from byte offset `start` to the start of the current token.
    pub fn slice(&self, start: usize) -> &'a str {
        &self.input[start..self.token_start]
    }

    /// Slice between two arbitrary byte positions in the original input.
    pub fn slice_range(&self, start: usize, end: usize) -> &'a str {
        &self.input[start..end]
    }

    /// The whole source as bytes — the byte-level scan primitives
    /// (rd::scan) work on absolute offsets into it.
    pub(crate) fn src_bytes(&self) -> &'a [u8] {
        self.input.as_bytes()
    }

    /// Jump the tokenizer to an absolute byte position (the result of a
    /// byte-level scan). `line` is that position's 1-based line
    /// (rd::scan::line_at computes it under tokenizer newline rules).
    pub(crate) fn reset_to(&mut self, pos: usize, line: usize) {
        self.tokenizer.reset_to(pos, line);
        self.token_start = pos;
        self.token_line = line;
        self.current = self.tokenizer.next_token();
    }

    /// Raw byte at an absolute offset (callers stay on char boundaries).
    #[inline]
    pub fn byte(&self, i: usize) -> u8 {
        self.input.as_bytes()[i]
    }

    /// Byte offset where the current token starts.
    #[inline]
    pub fn pos(&self) -> usize {
        self.token_start
    }

    /// Line number of the current token (1-based).
    #[inline]
    pub fn line(&self) -> usize {
        self.token_line
    }
    /// X15/info-30（bs-nl 单根修复 2026-12-08）：tokenizer **活行**
    /// ——skip 后 = 命令真起始行（token_line = 末令牌起始行的滞留值，
    /// 前导空行/续行体的命令行曾 -k）。
    pub fn tokenizer_line(&self) -> usize {
        self.tokenizer.line()
    }

    /// Create a checkpoint for backtracking.
    #[inline]
    pub fn checkpoint(&self) -> CursorCheckpoint {
        CursorCheckpoint {
            tokenizer: self.tokenizer.checkpoint(),
            current: self.current,
            token_start: self.token_start,
            token_line: self.token_line,
        }
    }

    /// Restore from a checkpoint.
    #[inline]
    pub fn restore(&mut self, cp: CursorCheckpoint) {
        self.tokenizer.restore(cp.tokenizer);
        self.current = cp.current;
        self.token_start = cp.token_start;
        self.token_line = cp.token_line;
    }

    /// Skip line whitespace (spaces, tabs, vertical tab, standalone `\r`,
    /// form feed) and backslash-newline continuations.
    pub fn skip_line_whitespace(&mut self) {
        loop {
            while self.current.is_line_whitespace() {
                self.advance();
            }
            if self.current == Token::Backslash {
                let cp = self.checkpoint();
                // tclParse.c ParseWhiteSpace：`\`+LF 恰在 EOF（原始
                // numBytes==2）= 命令未完（CRLF 不在此列——p[1] 非 LF）。
                let lone_cont = self.rest() == "\\\n";
                self.advance(); // consume backslash
                if self.current == Token::Newline {
                    // Line continuation — consume newline, then loop
                    // back to skip whitespace on the next line.
                    self.advance();
                    if lone_cont {
                        self.parser_incomplete = true;
                    }
                    continue;
                } else {
                    // Not a continuation — restore and stop.
                    self.restore(cp);
                    break;
                }
            } else {
                break;
            }
        }
    }

    /// At end of command? (newline, semicolon, EOF, or `]` if in bracket mode)
    pub fn at_end_of_command(&self, bracket_term: bool) -> bool {
        match self.current {
            Token::Eof => true,
            Token::Newline | Token::Semicolon => true,
            Token::RightBracket if bracket_term => true,
            _ => false,
        }
    }

    /// Is current token line whitespace?
    pub fn next_is_line_white(&self) -> bool {
        self.current.is_line_whitespace()
    }

    /// Is `ch` a variable-name character in a bare `$name` reference?
    ///
    /// tclsh 8.6 scans only ASCII alphanumerics and `_` after a bare `$`;
    /// non-ASCII names require braces (`${变量}`). Anything
    /// else is left as literal text (e.g. `$var→` is the value of `var`
    /// followed by the arrow).
    pub fn is_varname_char(ch: char) -> bool {
        ch.is_ascii_alphanumeric() || ch == '_'
    }

    /// Make a parse error at the current position.
    pub fn error(&self, msg: impl Into<String>) -> ParseError {
        ParseError {
            message: msg.into(),
            line: self.line(),
            column: 0,
            offset: self.pos(),
            cmd_start: None,
            cmd_line: None,
            incomplete: false,
        }
    }

    /// 标记「本命令解析遇到需更多输入的续行」（`\`+换行恰在 EOF）——
    /// tclParse.c ParseTokens 的 `numBytes == 2` 律；解析成功后由
    /// `parse_partial` 读出。
    pub fn note_incomplete(&mut self) {
        self.parser_incomplete = true;
    }
}

/// Checkpoint for cursor backtracking.
#[derive(Clone)]
pub(crate) struct CursorCheckpoint {
    tokenizer: Checkpoint,
    current: Token,
    token_start: usize,
    token_line: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn advances(mut cur: Cursor, n: usize) -> Cursor {
        for _ in 0..n {
            cur.advance();
        }
        cur
    }

    #[test]
    fn cursor_matrix() {
        let cur = Cursor::new("a\nb\r\nc");
        assert_eq!(cur.peek(), Token::Other('a'));
        let cur = advances(cur, 2);
        assert_eq!(cur.peek(), Token::Other('b'));
        assert_eq!(advances(cur, 2).peek(), Token::Other('c'));
        assert_eq!(advances(Cursor::new("ab\r\ncd"), 4).pos(), 5);
        assert_eq!(advances(Cursor::new("ab\r\ncd"), 1).pos(), 1);
        assert_eq!(advances(Cursor::new("ab\r\ncd"), 2).pos(), 2);
        let mut cur = Cursor::new("a\nb\r\nc");
        let mut lines = vec![cur.line()];
        for _ in 0..5 {
            cur.advance();
            lines.push(cur.line());
        }
        assert_eq!(lines, [1, 1, 2, 2, 3, 3]);
        let mut cur = Cursor::new("a\rb");
        cur.advance();
        assert_eq!(cur.peek(), Token::CarriageReturn);
        assert!(cur.peek().is_line_whitespace());
        let mut cur = Cursor::new("  \t\r  x");
        cur.skip_line_whitespace();
        assert_eq!(cur.peek(), Token::Other('x'));
        for src in ["a\\\nb", "a\\\r\nb"] {
            let mut cur = Cursor::new(src);
            assert_eq!(cur.peek(), Token::Other('a'));
            cur.advance();
            assert_eq!(cur.peek(), Token::Backslash);
            cur.skip_line_whitespace();
            assert_eq!(cur.peek(), Token::Other('b'), "{src:?}");
        }
        let cur = Cursor::new("cmd\n");
        assert!(!cur.at_end_of_command(false) && advances(cur, 3).at_end_of_command(false));
        let mut cur = Cursor::new("abc");
        let cp = cur.checkpoint();
        cur = advances(cur, 2);
        cur.restore(cp);
        assert_eq!(cur.peek(), Token::Other('a'));
        let mut cur = Cursor::new("hello world");
        let start = cur.pos();
        cur = advances(cur, 5);
        assert_eq!(cur.slice(start), "hello");
    }
}
