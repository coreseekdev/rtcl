//! Token accumulator — Molt-style string coalescing.

use crate::Word;

pub(crate) struct Tokens {
    parts: Vec<Word>,
    string: String,
    has_string: bool,
}

impl Tokens {
    pub fn new() -> Self {
        Self {
            parts: Vec::new(),
            string: String::new(),
            has_string: false,
        }
    }

    /// Push a non-literal word (VarRef, CommandSub, etc.). Flushes any
    /// accumulated string first.
    pub fn push(&mut self, word: Word) {
        self.flush_string();
        self.parts.push(word);
    }

    /// Append text to the current string accumulator.
    pub fn push_str(&mut self, s: &str) {
        self.string.push_str(s);
        self.has_string = true;
    }

    /// Append a single char to the current string accumulator.
    pub fn push_char(&mut self, ch: char) {
        self.string.push(ch);
        self.has_string = true;
    }

    /// 词内至今**零 token**（无 TEXT 累积、无 COMMAND/VARIABLE 等）——
    /// tclParse.c ParseTokens 的 `numTokens == originalTokens` 判据对位：
    /// 词首 `\<newline>` 续行归 whitespace，词中续行终止词的判定用它。
    pub fn is_empty(&self) -> bool {
        !self.has_string && self.parts.is_empty()
    }

    fn flush_string(&mut self) {
        if self.has_string {
            let s = std::mem::take(&mut self.string);
            self.has_string = false;
            // Tcl 9.1 parses `\xNN`/octal escapes into ordinary Unicode string
            // characters (`\x80` is U+0080, a pure string — no byte-array rep).
            self.parts.push(Word::Literal(s));
        }
    }

    /// Take the accumulated tokens as a single Word.
    pub fn take(mut self) -> Word {
        self.flush_string();
        match self.parts.len() {
            0 => Word::Literal(String::new()),
            1 => self.parts.pop().unwrap(),
            _ => Word::Concat(self.parts),
        }
    }
}
