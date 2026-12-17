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

/// Regex compilation options shared by regexp_bt/cmds helpers.
#[derive(Clone, Copy, Default)]
pub(crate) struct ReOpts {
    pub nocase: bool,
    pub expanded: bool,
    pub lineanchor: bool,
    pub linestop: bool,
}

/// Shared arity/error shorthands for the command modules (one row per
/// check).  `bail!`/`err!` default to `ErrorCode::Generic`; passing a code
/// ident first selects another code.  `fail!` sets `::errorCode` and
/// returns a `Generic` runtime error; `msg!`/`bmsg!`/`fmsg!` are the
/// `Error::Msg` (verbatim message) forms.

macro_rules! err {
    (Generic, $($t:tt)*) => {
        $crate::error::Error::runtime(format!($($t)*), $crate::error::ErrorCode::Generic)
    };
    (@s Generic, $msg:expr) => {
        $crate::error::Error::runtime($msg, $crate::error::ErrorCode::Generic)
    };
    ($code:ident, $($t:tt)*) => {
        $crate::error::Error::runtime(format!($($t)*), $crate::error::ErrorCode::$code)
    };
    (@s $code:ident, $msg:expr) => {
        $crate::error::Error::runtime($msg, $crate::error::ErrorCode::$code)
    };
    ($($t:tt)*) => {
        $crate::error::Error::runtime(format!($($t)*), $crate::error::ErrorCode::Generic)
    };
}
macro_rules! bail {
    (Generic, $($t:tt)*) => {
        return Err($crate::error::Error::runtime(
            format!($($t)*),
            $crate::error::ErrorCode::Generic,
        ))
    };
    (@s Generic, $msg:expr) => {
        return Err($crate::error::Error::runtime(
            $msg,
            $crate::error::ErrorCode::Generic,
        ))
    };
    ($code:ident, $($t:tt)*) => {
        return Err($crate::error::Error::runtime(
            format!($($t)*),
            $crate::error::ErrorCode::$code,
        ))
    };
    (@s $code:ident, $msg:expr) => {
        return Err($crate::error::Error::runtime(
            $msg,
            $crate::error::ErrorCode::$code,
        ))
    };
    ($($t:tt)*) => {
        return Err($crate::error::Error::runtime(
            format!($($t)*),
            $crate::error::ErrorCode::Generic,
        ))
    };
}
macro_rules! msg {
    ($($t:tt)*) => { $crate::error::Error::Msg(format!($($t)*)) };
}
macro_rules! fail {
    ($interp:expr, $ec:expr, $($t:tt)*) => {{
        super::list::set_error_code($interp, $ec);
        return Err($crate::error::Error::runtime(
            format!($($t)*),
            $crate::error::ErrorCode::Generic,
        ))
    }};
}
macro_rules! bmsg {
    ($($t:tt)*) => {
        return Err($crate::error::Error::Msg(format!($($t)*)))
    };
}
macro_rules! fmsg {
    ($interp:expr, $ec:expr, $($t:tt)*) => {{
        super::list::set_error_code($interp, $ec);
        return Err($crate::error::Error::Msg(format!($($t)*)));
    }};
}
pub(crate) fn wa(actual: usize, name: &str, min: usize, usage: &str) -> Error {
    Error::wrong_args_with_usage(name, min, actual, usage)
}
macro_rules! plain_arity {
    ($cond:expr, $name:expr, $usage:expr) => {
        if $cond {
            return Err($crate::error::Error::wrong_args_msg(format!(
                "wrong # args: should be \"{} {}\"",
                $name, $usage
            )));
        }
    };
}
macro_rules! wrong_args {
    ($($t:tt)*) => {
        return Err($crate::error::Error::wrong_args_msg(format!($($t)*)))
    };
}
/// Exact match or unique prefix; returns `(hit, match_count)`.
pub(crate) fn prefix_hit<'a>(table: &[&'a str], s: &str) -> (Option<&'a str>, usize) {
    let mut hit: Option<&'a str> = None;
    let mut count = 0;
    for t in table {
        if *t == s {
            return (Some(t), 1);
        }
        if t.starts_with(s) {
            hit = Some(t);
            count += 1;
        }
    }
    if count == 1 {
        (hit, 1)
    } else {
        (None, count)
    }
}

/// Tcl's list-of-choices rendering (`a`, `a or b`, `a, b, or c`).
pub(crate) fn render_choices(table: &[&str]) -> String {
    match table.len() {
        0 => String::new(),
        1 => table[0].to_string(),
        2 => format!("{} or {}", table[0], table[1]),
        _ => {
            let (last, head) = table.split_last().unwrap();
            format!("{}, or {}", head.join(", "), last)
        }
    }
}
pub(crate) use {bail, bmsg, err, fail, fmsg, msg, plain_arity, wrong_args};

#[cfg(test)]
macro_rules! case_tests {
    ($data:expr, $( $(#[$m:meta])* $name:ident => $tag:literal ),* $(,)?) => {
        $(
            $(#[$m])*
            #[test]
            fn $name() {
                $crate::interp::commands::compat::cases::run($data, $tag);
            }
        )*
    };
}
#[cfg(test)]
pub(crate) use case_tests;

#[cfg(test)]
pub(crate) mod cases {
    use crate::interp::Interp;

    fn unescape(s: &str) -> String {
        let mut out = String::new();
        let mut it = s.chars();
        while let Some(c) = it.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            match it.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some('\\') => out.push('\\'),
                Some(o) => {
                    out.push('\\');
                    out.push(o);
                }
                None => out.push('\\'),
            }
        }
        out
    }

    pub(crate) fn eval(script: &str) -> String {
        Interp::new().eval(script).unwrap().as_str().to_string()
    }

    /// A fresh interpreter with the `::rtcl::*` extensions imported.
    pub(crate) fn ext() -> Interp {
        let mut i = Interp::new();
        let _ = i.eval("namespace import ::rtcl::*; namespace import ::rtcl::*");
        i
    }

    /// Run the `tag` cases in a tab-separated fixture (`tag`, `op`, escaped
    /// script, escaped expected).  Ops: e new interp eval==, s same interp
    /// eval==, p/q prepare same/new, r new err==, x new err any, n new eval
    /// non-empty, c new eval contains, m new err contains, i new+import
    /// eval==, ip new+import prepare, E same err==, X same err any.
    pub(crate) fn run(data: &str, tag: &str) {
        let mut interp = Interp::new();
        for line in data.lines() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut parts = line.splitn(4, '\t');
            if parts.next() != Some(tag) {
                continue;
            }
            let op = parts.next().unwrap();
            let script = unescape(parts.next().unwrap());
            let want = unescape(parts.next().unwrap_or(""));
            match op {
                "e" | "r" | "x" | "n" | "c" | "m" => interp = Interp::new(),
                "q" => interp = Interp::new(),
                "i" | "ip" => interp = ext(),
                _ => {}
            }
            match op {
                "e" | "s" | "i" => assert_eq!(
                    interp.eval(&script).unwrap().as_str(),
                    want,
                    "case: {script}"
                ),
                "p" | "q" | "ip" => {
                    let _ = interp.eval(&script).unwrap();
                }
                "r" | "E" => assert_eq!(
                    interp.eval(&script).unwrap_err().to_string(),
                    want,
                    "case: {script}"
                ),
                "x" | "X" => assert!(interp.eval(&script).is_err(), "case: {script}"),
                "n" => assert!(
                    !interp.eval(&script).unwrap().as_str().is_empty(),
                    "case: {script}"
                ),
                "c" => assert!(
                    interp.eval(&script).unwrap().as_str().contains(&want),
                    "case: {script}"
                ),
                "m" => {
                    let e = interp.eval(&script).unwrap_err().to_string();
                    assert!(e.contains(&want), "case: {script}: {e}");
                }
                other => panic!("bad case op {other}"),
            }
        }
    }
}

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

pub fn cmd_coroutine(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // tclsh: coroutine name cmd ?arg ...?  (`coroutine c` is an arity
    // error; `coroutine c {}` reads the empty command name).
    if args.len() < 3 {
        return Err(wa(args.len(), "coroutine", 2, "name cmd ?arg ...?"));
    }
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
