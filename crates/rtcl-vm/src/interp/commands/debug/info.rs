//! `info` subcommands that read debug registers (cmdcount / errorstack /
//! level / frame / stacktrace). The view layer only formats values obtained
//! from [`crate::interp::debug::DebugView`]; core frame/error/trace state
//! remains owned by the interpreter.

use crate::error::{Error, Result};
use crate::interp::commands::list::{set_error_code, tcl_get_int};
use crate::interp::error_code as ec;
use crate::interp::Interp;
use crate::value::Value;

/// Dispatch the debug-state backed `info` subcommands; `None` = not ours.
pub(crate) fn try_dispatch(
    interp: &mut Interp,
    args: &[Value],
    subcmd: &str,
) -> Option<Result<Value>> {
    match subcmd {
        "cmdcount" => Some(cmdcount(interp, args)),
        "errorstack" => Some(errorstack(interp, args)),
        "level" => Some(level(interp, args)),
        "frame" => Some(frame(interp, args)),
        "stacktrace" => Some(stacktrace(interp, args)),
        _ => None,
    }
}

fn cmdcount(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 2 {
        return Err(Error::wrong_args_with_usage(
            "info cmdcount",
            2,
            args.len(),
            "",
        ));
    }
    Ok(Value::from_int(interp.debug_view().cmd_count() as i64))
}

fn errorstack(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() > 3 {
        return Err(Error::wrong_args_with_usage(
            "info errorstack",
            2,
            args.len(),
            "?interp?",
        ));
    }
    match args.get(2).map(|v| v.as_str()) {
        None => Ok(Value::from_str(&interp.debug_view().error_stack())),
        Some(name) if name.is_empty() => Ok(Value::from_str(&interp.debug_view().error_stack())),
        Some(name) => match interp.sub.child_interps.get(name) {
            Some(Some(child)) => Ok(Value::from_str(&child.debug_view().error_stack())),
            _ => {
                set_error_code(interp, &ec::lookup_interp(&name));
                Err(Error::runtime(
                    format!("could not find interpreter \"{name}\""),
                    crate::error::ErrorCode::NotFound,
                ))
            }
        },
    }
}

fn level(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() > 3 {
        return Err(Error::wrong_args_with_usage(
            "info level",
            1,
            args.len(),
            "?number?",
        ));
    }
    let view = interp.debug_view();
    let depth = view.level_depth();
    if args.len() == 2 {
        return Ok(Value::from_int(depth as i64));
    }
    let raw = args[2].as_str();
    let n = tcl_get_int(raw).ok_or_else(|| {
        Error::runtime(
            format!("expected integer but got \"{}\"", raw),
            crate::error::ErrorCode::Generic,
        )
    })?;
    if n == 0 {
        if let Some(s) = view.level0_current() {
            return Ok(Value::from_str(&s));
        }
    }
    let depth = depth as i64;
    let pos = if n > 0 {
        n
    } else if n == 0 {
        depth
    } else {
        depth + n
    };
    if pos < 1 || pos > depth {
        return Err(Error::runtime(
            format!("bad level \"{}\"", raw),
            crate::error::ErrorCode::Generic,
        ));
    }
    let entries = view.level_entries();
    Ok(Value::from_str(&entries[(pos - 1) as usize]))
}

fn frame(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() > 3 {
        return Err(Error::wrong_args_with_usage(
            "info frame",
            3,
            args.len(),
            "?number?",
        ));
    }
    let view = interp.debug_view();
    let top_level = view.frame_count();
    if args.len() == 2 {
        return Ok(Value::from_int(top_level as i64));
    }
    let n = args[2].as_int().ok_or_else(|| {
        Error::runtime(
            format!("expected integer but got \"{}\"", args[2].as_str()),
            crate::error::ErrorCode::Generic,
        )
    })?;
    if n > top_level as i64 || n <= -(top_level as i64) {
        set_error_code(
            interp,
            &ec::lookup_level(&crate::value::tcl_quote(args[2].as_str())),
        );
        return Err(Error::runtime(
            format!("bad level \"{}\"", args[2].as_str()),
            crate::error::ErrorCode::Generic,
        ));
    }
    let pos = if n > 0 {
        n as usize
    } else {
        (top_level as i64 + n) as usize
    };
    let Some(info) = view.frame(pos) else {
        // Tcl 9.1 `TclInfoFrame` (`tclCmdIL.c:1253`, `info-41.0`): when
        // invoked directly via `interp invokehidden` with no active
        // `CmdFrame`, `info frame 0`/`1` reports `type precompiled`.
        return Ok(Value::from_str("type precompiled"));
    };
    let mut out = String::new();
    out.push_str("type ");
    out.push_str(info.kind);
    out.push_str(&format!(" line {}", info.line));
    if let Some(f) = &info.file {
        out.push_str(&format!(" file {}", crate::value::tcl_quote(f)));
    }
    if let Some(cmd) = &info.cmd_text {
        out.push_str(&format!(" cmd {}", crate::value::tcl_quote(cmd)));
    } else {
        out.push_str(" cmd ");
    }
    // OO method-frame metadata is supplied by the OO layer; the view stays
    // responsible for text layout.
    let oo_keys = if pos == top_level {
        crate::interp::commands::oo::oo_frame_keys(interp)
    } else if pos >= 2 {
        interp
            .frames
            .iter()
            .rposition(|f| f.frame_id == info.call_frame_id)
            .and_then(|idx| crate::interp::commands::oo::oo_frame_keys_at(interp, idx))
    } else {
        None
    };
    if let Some(term) = &info.lambda_term {
        out.push_str(&format!(" lambda {}", crate::value::tcl_quote(term)));
    } else if let Some(pn) = &info.proc_name {
        let in_define_body = !interp.oo.define_frame_depths.is_empty()
            && interp.oo.define_frame_depths.last() == Some(&interp.frames.len());
        if oo_keys.is_none() && !in_define_body {
            out.push_str(&format!(" proc {}", crate::value::tcl_quote(pn)));
        }
    }
    if let Some((method, kind, owner)) = oo_keys {
        out.push_str(&format!(" method {}", crate::value::tcl_quote(&method)));
        out.push_str(&format!(" {} {}", kind, crate::value::tcl_quote(&owner)));
    }
    if let Some(level_key) = info.level_key {
        out.push_str(&format!(" level {}", level_key));
    }
    Ok(Value::from_str(&out))
}

fn stacktrace(interp: &mut Interp, _args: &[Value]) -> Result<Value> {
    let depth = interp.debug_view().snapshot().call_frame_depth;
    let mut entries = Vec::new();
    for i in (0..depth).rev() {
        let frame_info = format!("frame{}", i);
        entries.push(Value::from_str(&frame_info));
        entries.push(Value::from_str(""));
        entries.push(Value::from_int(0));
    }
    Ok(Value::from_list(&entries))
}
