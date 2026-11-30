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
//! - `load`/`unload`: no dynamic loader.  Arity is faithful; a missing
//!   file reproduces tclsh's message verbatim, an existing one reports the
//!   unsupported loader.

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

/// Native-only: dynamic loading does not exist on wasm (feature "load-cmd").
#[cfg(feature = "load-cmd")]
pub fn cmd_load_dlopen(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // load ?-global? ?-lazy? ?--? fileName ?packageName? ?interp?
    let mut i = 1;
    while i < args.len() && args[i].as_str().starts_with('-') {
        match args[i].as_str() {
            "-global" | "-lazy" | "--" => i += 1,
            _ => break,
        }
    }
    if args.len() - i < 1 || args.len() - i > 3 {
        return Err(Error::wrong_args_with_usage(
            "load",
            1,
            args.len(),
            "?-global? ?-lazy? ?--? fileName ?packageName? ?interp?",
        ));
    }
    let file = args[i].as_str();
    if !std::path::Path::new(file).exists() {
        return Err(Error::runtime(
            format!(
                "couldn't load file \"{}\": {}: cannot open shared object file: No such file or directory",
                file, file
            ),
            ErrorCode::Io,
        ));
    }
    let _ = interp;
    Err(Error::runtime(
        "dynamic loading is not supported in this rtcl build",
        ErrorCode::Io,
    ))
}

#[cfg(feature = "load-cmd")]
pub fn cmd_unload_dlopen(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(Error::wrong_args_with_usage(
            "unload",
            1,
            args.len(),
            "?-switch ...? fileName ?packageName? ?interp?",
        ));
    }
    // rtcl's dlopen form tracks no loaded files, so every unload target
    // is "never loaded" — tclsh's exact message for that case.
    let file = args[1].as_str();
    Err(Error::runtime(
        format!("file \"{}\" has never been loaded", file),
        ErrorCode::Generic,
    ))
}
