//! Command implementations, split by category.

use crate::interp::error_code as ec;

pub mod array;
pub mod binary;
pub mod control;
pub mod dict;
pub mod icu_ffi;
pub mod io;
pub mod list;
pub mod list_sort;
pub mod loops;
pub mod misc;
pub mod proc;
pub mod string_cmds;
pub mod zlib;
// 回溯引擎只服务全量 regexp 引擎（regexp-lite 构建没有 Full 分支）。
#[cfg(feature = "regexp")]
pub mod regexp_bt;
pub mod regexp_cmds;
#[cfg(feature = "regexp-spencer")]
// Spencer 引擎抽独立 crate：rtcl-vm（native）与 wasm 侧模块
// spencermod（见 crates/rtcl-regexp-spencer-side）共用同一实现。
pub use rtcl_regexp_spencer as regexp_spencer;
#[cfg(feature = "io")]
pub mod chan_io;
#[cfg(feature = "clock")]
pub mod clock;
#[cfg(feature = "clock")]
pub mod clock_date;
pub mod compat;
pub mod coro;
pub mod dynmod;
pub mod fpmath;
pub mod mathop;
#[cfg(feature = "package")]
pub mod package;

/// Tcl's `can not find channel named "x"` failure (feature-free home:
/// event.rs needs it without the io feature; chan_io re-exports).
pub(crate) fn chan_not_found(interp: &mut super::Interp, id: &str) -> crate::error::Error {
    list::set_error_code(interp, &ec::lookup_channel(&crate::value::tcl_quote(id)));
    crate::error::Error::runtime(
        format!("can not find channel named \"{}\"", id),
        crate::error::ErrorCode::Io,
    )
}
pub mod debug;
#[cfg(feature = "std")]
pub mod event;
#[cfg(feature = "exec")]
pub mod exec_cmd;
#[cfg(feature = "std")]
pub mod interp_cmd;
pub mod introspect;
#[cfg(feature = "json")]
pub mod json;
pub mod namespace;
#[cfg(feature = "oo")]
pub mod oo;
#[cfg(any(feature = "file", feature = "signal", feature = "exec"))]
pub mod os;
pub use debug::trace;
/// Retired under `tcl-stdlib` (Constraint ②): Tcl 9.1 provides `word.tcl`
/// (`tcl_endOfWord`, `tcl_startOfNextWord`, `tcl_startOfPreviousWord`,
/// `tcl_wordBreakAfter`, `tcl_wordBreakBefore`); keep the Rust fallback only
/// for `no-tcl-stdlib` embedded builds.
#[cfg(not(feature = "tcl-stdlib"))]
pub mod words;
