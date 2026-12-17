//! Unified token system for Tcl parsing.
//!
//! This module provides a token-based abstraction that normalizes line endings:
//! - `\n` and `\r\n` are both tokenized as `Token::Newline`
//! - Standalone `\r` is tokenized as `Token::CarriageReturn` (whitespace)
//!
//! This eliminates the need for manual `\r\n` handling throughout the parser.

/// A single token from the Tcl source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Token {
    /// End of input
    Eof,

    /// Newline - normalized from `\n` or `\r\n`
    Newline,

    /// Standalone `\r` (not followed by `\n`) - treated as whitespace in Tcl
    CarriageReturn,

    /// Whitespace: space, tab, vertical tab, form feed
    /// (tclParse.c tclCharTypeTable[0x0b] = TYPE_SPACE，g2 钉形
    /// 2026-12-14——VT 与空格/tab/FF/CR 同为词间空白).
    Whitespace,

    /// Backslash `\`
    Backslash,

    /// Dollar sign `$`
    Dollar,

    /// Opening brace `{`
    LeftBrace,

    /// Closing brace `}`
    RightBrace,

    /// Opening bracket `[`
    LeftBracket,

    /// Closing bracket `]`
    RightBracket,

    /// Double quote `"`
    DoubleQuote,

    /// Semicolon `;`
    Semicolon,

    /// Hash `#` (comment start)
    Hash,

    /// Opening parenthesis `(`
    LeftParen,

    /// Closing parenthesis `)`
    RightParen,

    /// Colon `:`
    Colon,

    /// Asterisk `*`
    Asterisk,

    /// Any other character (use the char value)
    Other(char),
}

impl Token {
    /// Returns true if this token is line whitespace (space, tab, standalone \r, form feed)
    pub fn is_line_whitespace(self) -> bool {
        matches!(self, Token::Whitespace | Token::CarriageReturn)
    }

    /// Returns true if this token can end a command
    pub fn is_command_end(self) -> bool {
        matches!(self, Token::Newline | Token::Semicolon | Token::Eof)
    }

    /// Returns true if this token is whitespace (any kind)
    pub fn is_any_whitespace(self) -> bool {
        matches!(
            self,
            Token::Whitespace | Token::CarriageReturn | Token::Newline
        )
    }
}

/// Tokenizer that converts a string slice into a stream of tokens.
///
/// The tokenizer handles line ending normalization:
/// - `\n` -> `Token::Newline`
/// - `\r\n` -> `Token::Newline`
/// - `\r` (not followed by `\n`) -> `Token::CarriageReturn`
///
/// # Example
///
/// ```
/// use rtcl_parser::rd::token::{Tokenizer, Token};
///
/// let input = "hello\r\nworld\rgoodbye";
/// let mut tokenizer = Tokenizer::new(input);
///
/// assert!(matches!(tokenizer.next_token(), Token::Other('h')));
/// // ... more tokens ...
/// ```
pub struct Tokenizer<'a> {
    input: &'a str,
    bytes: &'a [u8],
    pos: usize,
    line: usize,
}

impl<'a> Tokenizer<'a> {
    pub fn new(input: &'a str) -> Self {
        Self::new_at(input, 0, 1)
    }

    /// Start tokenizing at byte `pos`, whose source line is `line` (1-based).
    /// Used by the incremental parser to resume at a command boundary.
    pub fn new_at(input: &'a str, pos: usize, line: usize) -> Self {
        Self {
            input,
            bytes: input.as_bytes(),
            pos,
            line,
        }
    }

    /// Peek at offset from current position.
    #[inline]
    fn peek_byte_at(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos + offset).copied()
    }

    /// Get the current UTF-8 character without consuming.
    fn current_char(&self) -> Option<char> {
        self.input[self.pos..].chars().next()
    }

    /// Get the next token without consuming it.
    pub fn peek(&self) -> Token {
        if self.pos >= self.bytes.len() {
            return Token::Eof;
        }
        let mut temp = self.clone();
        temp.next_token()
    }

    /// Get the token at offset from current position.
    pub fn peek_at(&self, offset: usize) -> Token {
        let mut temp = self.clone();
        for _ in 0..offset {
            if temp.pos >= temp.bytes.len() {
                return Token::Eof;
            }
            temp.next_token();
        }
        temp.next_token()
    }

    /// Get the next token and advance.
    ///
    /// Named `next_token`, not `next`: `Tokenizer` is not an `Iterator`
    /// (this returns `Token`, terminating with `Token::Eof` rather than
    /// `None`), and an inherent `next` shadows `Iterator::next` for any
    /// future generic use of the type.
    pub fn next_token(&mut self) -> Token {
        if self.pos >= self.bytes.len() {
            return Token::Eof;
        }

        let b = self.bytes[self.pos];

        // Handle line endings with normalization
        if b == b'\n' {
            self.pos += 1;
            self.line += 1;
            return Token::Newline;
        }
        if b == b'\r' {
            if self.peek_byte_at(1) == Some(b'\n') {
                self.pos += 2;
                self.line += 1;
                return Token::Newline;
            }
            // Standalone \r - whitespace
            self.pos += 1;
            return Token::CarriageReturn;
        }

        // Single-character tokens
        let tok = match b {
            b' ' | b'\t' | 0x0b | 0x0c => Token::Whitespace,
            b'\\' => Token::Backslash,
            b'$' => Token::Dollar,
            b'{' => Token::LeftBrace,
            b'}' => Token::RightBrace,
            b'[' => Token::LeftBracket,
            b']' => Token::RightBracket,
            b'"' => Token::DoubleQuote,
            b';' => Token::Semicolon,
            b'#' => Token::Hash,
            b'(' => Token::LeftParen,
            b')' => Token::RightParen,
            b':' => Token::Colon,
            b'*' => Token::Asterisk,
            // Any other character - need to handle UTF-8
            _ => {
                let ch = self.current_char().unwrap_or('\0');
                self.pos += ch.len_utf8();
                return Token::Other(ch);
            }
        };
        self.pos += 1;
        tok
    }

    /// Current line number (1-based).
    pub fn line(&self) -> usize {
        self.line
    }

    /// Current byte position.
    pub fn pos(&self) -> usize {
        self.pos
    }

    /// Remaining input from current position.
    pub fn rest(&self) -> &'a str {
        &self.input[self.pos..]
    }

    /// Slice from `start` to current position.
    pub fn slice(&self, start: usize) -> &'a str {
        &self.input[start..self.pos]
    }

    /// Get a slice from the original input between two positions.
    pub fn slice_range(&self, start: usize, end: usize) -> &'a str {
        &self.input[start..end]
    }

    /// Check if we're at the end of input.
    pub fn at_end(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    /// Reset to a previous position.
    pub fn reset_to(&mut self, pos: usize, line: usize) {
        self.pos = pos;
        self.line = line;
    }

    /// Create a checkpoint of the current position.
    pub fn checkpoint(&self) -> Checkpoint {
        Checkpoint {
            pos: self.pos,
            line: self.line,
        }
    }

    /// Restore from a checkpoint.
    pub fn restore(&mut self, checkpoint: Checkpoint) {
        self.pos = checkpoint.pos;
        self.line = checkpoint.line;
    }
}

impl<'a> Clone for Tokenizer<'a> {
    fn clone(&self) -> Self {
        Self {
            input: self.input,
            bytes: self.bytes,
            pos: self.pos,
            line: self.line,
        }
    }
}

/// Checkpoint for saving/restoring tokenizer position.
#[derive(Debug, Clone, Copy)]
pub struct Checkpoint {
    pos: usize,
    line: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(src: &str) -> String {
        let mut tz = Tokenizer::new(src);
        let mut out = Vec::new();
        loop {
            let t = tz.next_token();
            let tag = match t {
                Token::Other(c) => c.to_string(),
                Token::Newline => "NL".into(),
                Token::CarriageReturn => "CR".into(),
                Token::Whitespace => "WS".into(),
                Token::Eof => "EOF".into(),
                Token::LeftBrace => "LB".into(),
                Token::RightBrace => "RB".into(),
                Token::LeftBracket => "LBR".into(),
                Token::RightBracket => "RBR".into(),
                Token::Dollar => "$".into(),
                Token::Backslash => "BS".into(),
                other => format!("{other:?}"),
            };
            out.push(tag);
            if t == Token::Eof {
                return out.join("|");
            }
        }
    }

    #[test]
    fn token_matrix() {
        for (src, want) in [
            ("a\nb\r\ncd", "a|NL|b|NL|c|d|EOF"),
            ("a\rb", "a|CR|b|EOF"),
            ("a\r b", "a|CR|WS|b|EOF"),
            ("a\u{0b}b\u{0c}c", "a|WS|b|WS|c|EOF"),
            ("{ $var } [cmd]", "LB|WS|$|v|a|r|WS|RB|WS|LBR|c|m|d|RBR|EOF"),
        ] {
            assert_eq!(tags(src), want, "{src:?}");
        }
    }

    #[test]
    fn line_peek_checkpoint() {
        let mut tz = Tokenizer::new("a\nb\r\nc\nd");
        let mut lines = vec![tz.line()];
        for _ in 0..6 {
            tz.next_token();
            lines.push(tz.line());
        }
        assert_eq!(lines, [1, 1, 2, 2, 3, 3, 4]);
        let tz = Tokenizer::new("abc");
        assert_eq!(
            (tz.peek(), tz.peek_at(1), tz.peek_at(2)),
            (Token::Other('a'), Token::Other('b'), Token::Other('c'))
        );
        let mut tz = Tokenizer::new("abc");
        let cp = tz.checkpoint();
        tz.next_token();
        tz.next_token();
        tz.restore(cp);
        assert_eq!(tz.next_token(), Token::Other('a'));
    }
}
