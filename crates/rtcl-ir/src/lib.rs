//! # rtcl-ir
//!
//! Intermediate representation types shared between the compiler (`rtcl-parser`)
//! and the execution engine (`rtcl-vm`).
//!
//! This crate defines:
//! - [`OpCode`] — the virtual machine instruction set
//! - [`CmdId`] — numeric identifiers for built-in commands
//! - [`ByteCode`] — compiled bytecode (constant pool, instructions, locals, line map)
//!
//! Zero dependencies — this crate is the shared bridge between the front-end
//! (parser/compiler) and the back-end (VM executor).

pub mod bytecode;
pub mod opcode;
pub mod opspec;

pub use bytecode::{ByteCode, CmdSite, SrcSpan, UnitKind};
pub use bytecode::codec::{
    append_unit_stream, decode_stream, decode_unit, decode_unit_with_source, encode_stream,
    encode_unit, encode_unit_external_source, validate_unit,
};
pub use opcode::{CmdId, OpCode};
