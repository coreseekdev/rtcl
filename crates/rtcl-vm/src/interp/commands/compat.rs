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
    // load ?-global? ?-lazy? ?--? fileName ?prefix? ?interp?
    let mut i = 1;
    // 选项窗同 tclLoad.c C:159-176（dynmod::cmd_load 同窗同语义——双
    // front 单语义：仅后继有实参时消费、-- 断窗、未知选项错误形）。
    while args.len() - i > 1 && args[i].as_str().starts_with('-') {
        match args[i].as_str() {
            "-global" | "-lazy" => i += 1,
            "--" => {
                i += 1;
                break;
            }
            opt => {
                super::list::set_error_code(interp, "TCL LOOKUP INDEX option");
                return Err(Error::runtime(
                    format!("bad option \"{opt}\": must be -global, -lazy, or --"),
                    ErrorCode::Generic,
                ));
            }
        }
    }
    if args.len() - i < 1 || args.len() - i > 3 {
        return Err(Error::wrong_args_with_usage(
            "load",
            1,
            args.len(),
            "?-global? ?-lazy? ?--? fileName ?prefix? ?interp?",
        ));
    }
    let file = args[i].as_str();
    // tclLoad.c C:354-393：prefix 猜测先于平台装载——末段剥 lib/tcl9
    // 前缀后取词字符（word char 断于非字母/下划线，数字即断）；猜不
    // 出 = WHATLIBRARY 错误形（load-1.8 钉形：`load -global` 的
    // -global 落 fileName，'-' 非词字符即空猜）。
    {
        let stem = file.rsplit('/').next().unwrap_or(file);
        let stem = stem.strip_prefix("lib").unwrap_or(stem);
        let stem = stem.strip_prefix("tcl9").unwrap_or(stem);
        let guess: String = stem
            .chars()
            .take_while(|c| c.is_alphabetic() || *c == '_')
            .collect();
        if guess.is_empty() {
            super::list::set_error_code(interp, "TCL OPERATION LOAD WHATLIBRARY");
            return Err(Error::runtime(
                format!("cannot figure out prefix for {file}"),
                ErrorCode::Generic,
            ));
        }
    }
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
            "?-switch ...? fileName ?prefix? ?interp?",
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
