//! # rtcl-parser
//!
//! Tcl parser and compiler for rtcl.
//!
//! This crate takes Tcl source code and produces either an AST
//! ([`Command`]/[`Word`]) or compiled [`ByteCode`] (via [`Compiler`]).
//!
//! ## Usage
//!
//! ```ignore
//! use rtcl_parser::{parse, Compiler, ByteCode, OpCode};
//!
//! // Parse to AST
//! let ast = parse("set x 10").unwrap();
//!
//! // Or compile directly to bytecode
//! let bytecode = Compiler::compile_script("set x 10").unwrap();
//! for (i, op) in bytecode.ops().iter().enumerate() {
//!     println!("{:04}: {:?}", i, op);
//! }
//! ```

use core::fmt;

pub mod bytecode;
pub mod compiler;
mod completeness;
pub mod expr_compile;
pub mod opcode;
pub mod rd;
pub mod validate;

// Re-exports
pub use bytecode::ByteCode;
pub use compiler::split_varlist_simple;
pub use compiler::CommandEmitter;
pub use compiler::CommandEmitterSource;
pub use compiler::CompileDepth;
pub use compiler::Compiler;
pub use compiler::NoCommandEmitters;
pub use opcode::CmdId;
pub use opcode::OpCode;
pub use rd::escape::decode_backslash_chars;
pub use rd::escape::decode_backslash_chars_ex;

// ---------------------------------------------------------------------------
// AST types
// ---------------------------------------------------------------------------

/// Byte span into the source text a [`Command`] was parsed from.
///
/// Spans are Copy: resolving to `&str` needs the owning [`ScriptUnit`]'s
/// `source` (`span.slice(&unit.source)`), so the interpreter's
/// per-dispatch save/restore of "current command" state is plain moves /
/// refcount bumps on the one shared source — no per-command heap copies.
/// Defined in `rtcl-ir` so [`ByteCode`] sites can share the type.
pub use rtcl_ir::SrcSpan;

/// Parser options (explicit per call; no thread-local/global state).
///
/// `raw_strings` defaults to `false`; existing Tcl 9.1 behaviour is
/// unchanged unless a caller opts in through `parse_with_options` and
/// friends.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ParseOptions {
    pub raw_strings: bool,
}

/// A parsed script: the command list plus the source text the spans of
/// each [`Command`] (`text`, `word_srcs`) point into.  Keeping the two
/// together lets the AST carry `offset + size` instead of string copies —
/// the whole unit is one `String` + one `Vec<Command>` (quickjs keeps
/// function source the same way).
#[derive(Debug, Clone)]
pub struct ScriptUnit {
    // perf-lint:expect(PERF001, reason = "unbounded script text shared across ByteCode clones — Rc<str> is the correct shared-ownership structure; SymId interning applies to bounded identifier sets, not arbitrary text")
    pub source: std::rc::Rc<str>,
    pub commands: Vec<Command>,
}

impl ScriptUnit {
    /// Parse `script`, keeping the source alive for span resolution.
    pub fn parse(script: &str) -> Result<Self, ParseError> {
        Self::parse_with_options(script, ParseOptions::default())
    }

    /// Parse `script` with explicit parser options.
    pub fn parse_with_options(script: &str, opts: ParseOptions) -> Result<Self, ParseError> {
        Ok(ScriptUnit {
            source: std::rc::Rc::from(script),
            commands: parse_with_options(script, opts)?,
        })
    }
}

/// A parsed Tcl command (one line / semicolon-separated unit).
#[derive(Debug, Clone)]
pub struct Command {
    /// Command words (first word is the command name).
    pub words: Vec<Word>,
    /// Source line number (1-based).
    pub line: usize,
    /// Byte span of the command's source text as written (leading
    /// whitespace skipped, one trailing terminator `\n`/`;` stripped at
    /// parse time by adjusting `end`) — tclsh errorInfo frames quote this
    /// verbatim (`while executing "set a 1 "`).
    pub text: SrcSpan,
    /// Byte span of each word's raw source, aligned with `words` (braced
    /// words keep their braces) — used for `eval`-style errorInfo frames
    /// and loop-body line rebasing.
    pub word_srcs: std::rc::Rc<[SrcSpan]>,
}

/// A word in a Tcl command.
#[derive(Debug, Clone, PartialEq)]
pub enum Word {
    /// Literal string — no substitution.
    Literal(String),
    /// 字节字面量（`\xNN`/八进制 ≥0x80 的转义产出）：值层以
    /// byte-array rep 落地（Tcl_Obj 双表示）——写编码通道按原始字节
    /// 校验、binary 面直取。
    ByteLiteral(Vec<u8>),
    /// Variable reference: `$var`, `${var}`, `$var(index)`.
    VarRef(String),
    /// Command substitution: `[cmd args...]`.
    CommandSub(String),
    /// Concatenation of multiple parts (e.g. `"hello $name"`).
    Concat(Vec<Word>),
    /// Expand syntax: `{*}word` — expands the word as multiple arguments.
    Expand(Box<Word>),
}

impl fmt::Display for Word {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Word::Literal(s) => write!(f, "{}", s),
            Word::ByteLiteral(b) => {
                for &byte in b {
                    write!(f, "{}", byte as char)?;
                }
                Ok(())
            }
            Word::VarRef(n) => write!(f, "${}", n),
            Word::CommandSub(c) => write!(f, "[{}]", c),
            Word::Concat(parts) => {
                for p in parts {
                    write!(f, "{}", p)?;
                }
                Ok(())
            }
            Word::Expand(inner) => write!(f, "{{*}}{}", inner),
        }
    }
}

// ---------------------------------------------------------------------------
// Error type
// ---------------------------------------------------------------------------

/// Parse error with source location information.
#[derive(Debug, Clone)]
pub struct ParseError {
    pub message: String,
    pub line: usize,
    pub column: usize,
    /// Byte offset into the source string where the error occurred.
    pub offset: usize,
    /// Byte offset of the OUTERMOST command being parsed when the error
    /// surfaced (stamped by `parse_command` on unwind — tclsh logs parse
    /// failures against the command TclEvalEx was parsing, so a failure
    /// inside nested quote/bracket recursion keeps the outer command's
    /// span; `None` for errors raised outside a command word loop).
    pub cmd_start: Option<usize>,
    /// Line number of that outermost command (tclsh's errorLine for the
    /// parse log event).
    pub cmd_line: Option<usize>,
    /// Tcl `parse.incomplete`（tclParse.c）：错误是否只是「区域尚未闭合
    /// /续行/下标缺 `)`」——更多输入可能补全；硬解析错（闭括号后多余
    /// 字符、坏下标字符）为 false。`info complete` = 解析成功 或 硬错。
    pub incomplete: bool,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "parse error at {}:{}: {}",
            self.line, self.column, self.message
        )
    }
}

impl std::error::Error for ParseError {}

// Convenience alias
pub type ParseResult<T> = Result<T, ParseError>;

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// Parse Tcl source code into a list of [`Command`]s.
pub fn parse(source: &str) -> ParseResult<Vec<Command>> {
    parse_with_options(source, ParseOptions::default())
}

/// Parse Tcl source code with explicit parser options.
pub fn parse_with_options(source: &str, opts: ParseOptions) -> ParseResult<Vec<Command>> {
    rd::parse_with_options(source, opts)
}

/// Parse Tcl source and also report `parse.incomplete` (canonical
/// completeness bit), with explicit parser options.
pub fn parse_partial_with_options(
    source: &str,
    opts: ParseOptions,
) -> (ParseResult<Vec<Command>>, bool) {
    rd::parse_partial_with_options(source, opts)
}

// Re-export token types from rd module
pub use rd::token::{Token, Tokenizer};
pub use rd::IncrementalScript;

/// Check whether `source` is a complete Tcl script (balanced braces, quotes,
/// and brackets).  Returns `true` if the script can be parsed without needing
/// more input.  Used by `info complete` and multi-line REPL input.
pub use completeness::{is_complete, is_complete_with_options};
pub use rd::scan;

/// Fold braced-word `\<newline><space|tab>*` into a single `' '` (matching
/// Tcl 9.1 `Tcl_ParseBraces` + `TclParseBackslash`).
pub fn cook_braced_bsnl(s: &str) -> String {
    rd::escape::process_braced_backslash_newline(s)
}

#[cfg(test)]
mod tests;
