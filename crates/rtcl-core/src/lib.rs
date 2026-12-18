//! # rtcl-core
//!
//! Tcl interpreter core — integrates `rtcl-parser` and `rtcl-vm`.
//!
//! ## Crate organisation
//!
//! - [`rtcl_parser`] — parser & compiler (AST types, bytecode, opcodes)
//! - [`rtcl_vm`]     — execution engine & shared types (Value, Error, VmContext)
//! - `rtcl-core`     — interpreter, command implementations, expression evaluator
//!
//! ## Features
//!
//! - `std` - Enable standard library support (default)
//! - `embedded` - Embedded-interpreter profile for Rust hosts: interpret-only
//!   (no JIT), core scripting surface without process/network escape hatches
//! - `debug` - Enable extra diagnostics

// Core modules — error and value re-export from rtcl-vm
// The interpreter and its supporting modules live in `rtcl-vm`; this
// crate is the compatibility facade (same paths, same items).
pub mod error;
pub mod value;

#[cfg(feature = "std")]
pub use rtcl_vm::channel;
pub use rtcl_vm::command;
pub use rtcl_vm::host;
pub use rtcl_vm::host_string;
pub use rtcl_vm::interp;
pub use rtcl_vm::parser;
/// 内存有界管道（POSIX pipe/read/write 语义子集）：解释器层的进程组合原语。
#[cfg(feature = "std")]
pub use rtcl_vm::pipe;
pub use rtcl_vm::types;

// Re-exports for convenience
pub use error::{Error, Result};
pub use rtcl_vm::command::{CommandFunc, CommandMeta};
pub use rtcl_vm::interp::{Interp, InterpOptions};
pub use rtcl_vm::parser::parse;
pub use value::Value;

// Re-export sub-crates so downstream can access them via rtcl_core
pub use rtcl_parser;
pub use rtcl_vm;

/// Prelude module for common imports
pub mod prelude {
    pub use crate::error::{Error, Result};
    pub use crate::value::Value;
    pub use rtcl_parser::{ByteCode, Compiler, OpCode};
    pub use rtcl_vm::interp::{Interp, InterpOptions};
    pub use rtcl_vm::parser::parse;
    pub use rtcl_vm::types::*;
    pub use rtcl_vm::VmContext;
}

/// Library version
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
