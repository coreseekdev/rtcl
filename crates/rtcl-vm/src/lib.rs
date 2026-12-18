//! # rtcl-vm
//!
//! Bytecode execution engine and shared types for rtcl.
//!
//! This crate provides:
//! - [`Value`] — the Tcl value type ("everything is a string")
//! - [`Error`] / [`Result`] — error types shared across crates
//! - [`VmContext`] — the execution-hook trait the native JIT/ABI calls
//!   back into (`charge_step` and the value/command interface)
//! - [`interp`] — the interpreter itself (tree-walk + bytecode executor,
//!   command implementations, expression evaluator)
//!
//! Bytecode definitions ([`OpCode`], [`ByteCode`]) live in [`rtcl_ir`]
//! and the compiler in [`rtcl_parser`]; `rtcl-core` re-exports this crate
//! as a compatibility facade.
//!
//! ## Embedding (interpret-only)
//!
//! A Rust host embeds the engine in-process: create an [`Interp`], register
//! host commands (`Interp::register_command` — note the Tcl objv convention,
//! `args[0]` is the command name), move state across with
//! [`Interp::set_var`](interp::Interp::set_var) /
//! [`Interp::get_var`](interp::Interp::get_var), and drive scripts with
//! [`Interp::eval`](interp::Interp::eval). See
//! `examples/embedded_demo.rs`.
//!
//! The `embedded` feature is the curated profile for this use: interpret-only
//! (the JIT lives in `rtcl-jit` and is never pulled), core scripting surface
//! without the process/network escape hatches:
//! `cargo test -p rtcl-vm --no-default-features --features embedded --lib`
//! (gate `vm-embedded` in `judge/gates/quick-gates.sh`).

#[cfg(feature = "std")]
pub mod channel;
/// zlib push 活通道变换包装（ZlibTransformChannel——变换栈缝的实现体，
/// 与 zlib 命令族/通道表配套；std 面）。
#[cfg(feature = "std")]
pub mod channel_zlib;
pub mod command;
pub mod context;
pub mod error;
pub mod host;
pub mod host_string;
pub mod interp;
pub mod parser;
/// mem_epoch 区域分配器（per-epoch arena，窄区首期形）——specs/
/// region-arena-census.md 的实现批。区面 = 纯分配层（oracle 对应
/// tclObj.c/tclThreadAlloc.c 分配器层），行为面零变化。
pub mod region;
pub mod types;
pub mod value;
pub mod zipfs;
#[cfg(feature = "tcl-stdlib")]
mod zipstored;
// 遗留总账 #2 收口：bare dynmod（dynmod 而无 std）不在支持矩阵——
// dynmod 的 dlopen 面 std-bound（libloading），下游会以三处互不相干
// 的 unresolved-import 报错腐烂（host.rs channel 根路径 /
// introspect+proc 的 interp_cmd 引用）。显式拒绝优于密文报错。
#[cfg(all(feature = "dynmod", not(feature = "std")))]
compile_error!("feature \"dynmod\" requires feature \"std\" (its dlopen face is std-bound)");
pub mod encoding;
/// 内存有界管道（POSIX pipe/read/write 语义子集）：解释器层的进程组合原语。
#[cfg(feature = "std")]
pub mod pipe;

pub use context::VmContext;
pub use error::{ControlFlow, Error, ErrorCode, Result};
pub use interp::{Interp, InterpOptions};
pub use value::Value;

// Re-export IR types from rtcl-ir for convenience
pub use rtcl_ir::{ByteCode, CmdId, OpCode, UnitKind};
