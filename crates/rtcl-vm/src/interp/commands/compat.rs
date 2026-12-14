//! Compatibility surface for tclsh's canonical command set — commands the
//! iteration-order corpus requires to be *visible*, implemented faithfully
//! where cheap and stubbed where the underlying machinery is a feature of
//! its own (coroutines, binary extension loading).  Every stub documents
//! its tclsh divergence here and in DIVERGENCES.md.
//!
//! - `coroutine`/`yield`/`yieldto`: rtcl has no coroutine engine.  `yield`
//!   /`yieldto` outside a coroutine raise tclsh's exact error (the only
//!   reachable case); `coroutine` accepts tclsh's arity and then reports
//!   the missing engine.
//! - `load`/`unload`: no dynamic loader.  The dlopen backend aliases are
//!   compiled native-only (same icu_ffi gate: unix 且非 wasm32 + `load-cmd`);
//!   their error-shape bodies are single-sourced in
//!   `dynmod::path_{load,unload}_unavailable` so wasm combinations surface
//!   byte-identical errors.  Arity is faithful; a missing file reproduces
//!   tclsh's message verbatim, an existing one reports the unsupported loader.

use crate::error::{Error, ErrorCode, Result};
use crate::interp::Interp;
use crate::value::Value;

pub fn cmd_yield(_interp: &mut Interp, _args: &[Value]) -> Result<Value> {
    Err(Error::runtime(
        "yield can only be called in a coroutine",
        ErrorCode::Generic,
    ))
}

pub fn cmd_yieldto(_interp: &mut Interp, _args: &[Value]) -> Result<Value> {
    Err(Error::runtime(
        "yieldto can only be called in a coroutine",
        ErrorCode::Generic,
    ))
}

pub fn cmd_coroutine(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // tclsh: coroutine name cmd ?arg ...?  (`coroutine c` is an arity
    // error; `coroutine c {}` reads the empty command name).
    if args.len() < 3 {
        return Err(Error::wrong_args_with_usage(
            "coroutine",
            2,
            args.len(),
            "name cmd ?arg ...?",
        ));
    }
    let _ = interp;
    Err(Error::runtime(
        format!(
            "invalid command name \"{}\"",
            crate::value::tcl_quote(args[2].as_str())
        ),
        ErrorCode::Generic,
    ))
}

/// Native-only dlopen 后端别名（同 icu_ffi 门：unix 且非 wasm32 +
/// `load-cmd` 才编译——wasm 组合该符号不进编译面）。本体单源在
/// [`super::dynmod::path_load_unavailable`]（双机制统一抽象：native
/// stub 与 wasm/embedded 组合的统一错误臂同一函数，错误形逐字节同
/// oracle，探针 load_unify_shapes 钉形）。注册面 = registry.rs 的
/// `load-cmd && !dynmod` 直注臂（同门控）。
#[cfg(all(feature = "load-cmd", unix, not(target_arch = "wasm32")))]
pub fn cmd_load_dlopen(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    super::dynmod::path_load_unavailable(interp, args)
}

/// 同 [`cmd_load_dlopen`]（unload 侧；NEVERLOADED 错误形单源）。
#[cfg(all(feature = "load-cmd", unix, not(target_arch = "wasm32")))]
pub fn cmd_unload_dlopen(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    super::dynmod::path_unload_unavailable(interp, args)
}
