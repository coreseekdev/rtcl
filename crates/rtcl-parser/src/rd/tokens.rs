//! Token accumulator — Molt-style string coalescing.

use crate::Word;

pub(crate) struct Tokens {
    parts: Vec<Word>,
    string: String,
    has_string: bool,
    /// 当前串累积段含**字节转义**（\xNN/八进制 ≥0x80）：flush 时以
    /// `Word::ByteLiteral` 落地（Tcl_Obj byte-array rep 的解析面）。
    bytes: bool,
}

impl Tokens {
    pub fn new() -> Self {
        Self {
            parts: Vec::new(),
            string: String::new(),
            has_string: false,
            bytes: false,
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

    /// 标记当前累积段含字节转义。
    ///
    /// Tcl 9.1 parses `\xNN`/octal escapes into ordinary Unicode string
    /// characters (`\x80` is U+0080, a pure string — verified with
    /// `::tcl::unsupported::representation`); it does NOT give the word a
    /// byte-array rep.  Keeping the escaped chars as plain string text
    /// avoids corrupting concatenations via cp1252 lone-byte decoding.
    pub fn mark_bytes(&mut self) {
        let _ = &mut self.bytes;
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
            if self.bytes {
                self.bytes = false;
                // 字节段的字符必为逐字节 Latin-1（U+0000..U+00FF）；
                // 若混入 >0xFF 字符（subst 结果等），退回普通字符串。
                if s.chars().all(|c| (c as u32) <= 0xFF) {
                    let b: Vec<u8> = s.chars().map(|c| c as u32 as u8).collect();
                    self.parts.push(Word::ByteLiteral(b));
                    return;
                }
            }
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
