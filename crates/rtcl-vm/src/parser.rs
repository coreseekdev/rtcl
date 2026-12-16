//! Tcl parser - re-exports from `rtcl_parser` with error type conversion.
//!
//! The actual parser lives in the [`rtcl_parser`] crate.  This module provides
//! a `parse()` function that returns `rtcl_vm::Result` for backward
//! compatibility with the interpreter.

// Re-export AST types so the rest of rtcl-vm can use them unchanged.
pub use rtcl_parser::{Command, Word};

use crate::error::{Error, Result};

/// Parse Tcl source code into a list of [`Command`]s.
pub fn parse(source: &str) -> Result<Vec<Command>> {
    parse_with_options(source, rtcl_parser::ParseOptions::default())
}

/// Parse with explicit parser options.
pub fn parse_with_options(
    source: &str,
    opts: rtcl_parser::ParseOptions,
) -> Result<Vec<Command>> {
    rtcl_parser::parse_with_options(source, opts)
        .map_err(|e| Error::syntax(e.message, e.line, e.column))
}
