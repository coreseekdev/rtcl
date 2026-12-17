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
    (@s $code:ident, $msg:expr) => {
        $crate::error::Error::runtime($msg, $crate::error::ErrorCode::$code)
    };
    ($code:ident, $($t:tt)*) => { err!(@s $code, format!($($t)*)) };
    ($($t:tt)*) => { err!(@s Generic, format!($($t)*)) };
}
macro_rules! bail {
    (@s $code:ident, $msg:expr) => {
        return Err($crate::error::Error::runtime(
            $msg,
            $crate::error::ErrorCode::$code,
        ))
    };
    ($code:ident, $($t:tt)*) => { bail!(@s $code, format!($($t)*)) };
    ($($t:tt)*) => { bail!(@s Generic, format!($($t)*)) };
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
macro_rules! arity_if {
    ($cond:expr, $args:expr, $name:expr, $expected:expr, $usage:expr) => {
        if $cond {
            return Err($crate::interp::commands::compat::wa(
                $args.len(),
                $name,
                $expected,
                $usage,
            ));
        }
    };
}
macro_rules! eq_arity {
    ($args:expr, $name:expr, $n:expr, $usage:expr) => {
        if $args.len() != $n {
            return Err($crate::interp::commands::compat::wa(
                $args.len(),
                $name,
                $n,
                $usage,
            ));
        }
    };
}
macro_rules! min_arity {
    ($args:expr, $name:expr, $n:expr, $usage:expr) => {
        if $args.len() < $n {
            return Err($crate::interp::commands::compat::wa(
                $args.len(),
                $name,
                $n,
                $usage,
            ));
        }
    };
}
macro_rules! max_arity {
    ($args:expr, $name:expr, $n:expr, $usage:expr) => {
        if $args.len() > $n {
            return Err($crate::interp::commands::compat::wa(
                $args.len(),
                $name,
                $n,
                $usage,
            ));
        }
    };
}
macro_rules! range_arity {
    ($args:expr, $name:expr, $min:expr, $max:expr, $usage:expr) => {
        if $args.len() < $min || $args.len() > $max {
            return Err($crate::interp::commands::compat::wa(
                $args.len(),
                $name,
                $min,
                $usage,
            ));
        }
    };
}
/// Run one conditional statement when `$cond` holds (or bind an `if let`).
macro_rules! when {
    (let $pat:pat = $expr:expr, $($stmt:tt)+) => {
        if let $pat = $expr {
            $($stmt)+;
        }
    };
    ($cond:expr, $($stmt:tt)+) => {
        if $cond {
            $($stmt)+;
        }
    };
}
/// Conditional early return of an expression.
macro_rules! ret_if {
    ($cond:expr, $expr:expr $(,)?) => {
        if $cond {
            return $expr;
        }
    };
}
/// Conditional `bail!` (formatted runtime error).
macro_rules! bail_if {
    ($cond:expr, @s $code:ident, $msg:expr) => {
        if $cond {
            return Err($crate::error::Error::runtime(
                $msg,
                $crate::error::ErrorCode::$code,
            ));
        }
    };
    ($cond:expr, $code:ident, $($t:tt)*) => {
        if $cond {
            return Err($crate::error::Error::runtime(
                format!($($t)*),
                $crate::error::ErrorCode::$code,
            ));
        }
    };
    ($cond:expr, $($t:tt)*) => {
        if $cond {
            return Err($crate::error::Error::runtime(
                format!($($t)*),
                $crate::error::ErrorCode::Generic,
            ));
        }
    };
}
/// Conditional `fail!` (`::errorCode` + formatted runtime error).
macro_rules! fail_if {
    ($interp:expr, $cond:expr, $ec:expr, $($t:tt)*) => {
        if $cond {
            $crate::interp::commands::list::set_error_code($interp, $ec);
            return Err($crate::error::Error::runtime(
                format!($($t)*),
                $crate::error::ErrorCode::Generic,
            ));
        }
    };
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
        ret_if!(*t == s, (Some(t), 1));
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

/// Tcl's generic choice-list rendering (`a`, `a or b`, `a, b, or c`).
/// Ensemble commands use [`super::namespace::render_ensemble_choices`]
/// instead, which keeps the comma before `or` for two choices.
pub(crate) fn render_choices(table: &[&str]) -> String {
    match table.len() {
        0 => String::new(),
        1 => table[0].to_string(),
        2 => format!("{} or {}", table[0], table[1]),
        n => {
            let (head, last) = table.split_at(n - 1);
            format!("{}, or {}", head.join(", "), last[0])
        }
    }
}
pub(crate) use {
    arity_if, bail, bail_if, bmsg, eq_arity, err, fail, fail_if, fmsg, max_arity, min_arity, msg,
    plain_arity, range_arity, ret_if, when, wrong_args,
};

#[cfg(test)]
macro_rules! case_tests {
    ($data:expr, $( $(#[$m:meta])* $name:ident => $tag:literal ),* $(,)?) => {
        $( $(#[$m])* #[test] fn $name() { $crate::interp::commands::compat::cases::run($data, $tag); } )*
    };
    ($data:expr, $( $(#[$m:meta])* $name:ident ),* $(,)?) => {
        $( $(#[$m])* #[test] fn $name() {
            $crate::interp::commands::compat::cases::run($data, stringify!($name));
        } )*
    };
}
#[cfg(test)]
pub(crate) use case_tests;

#[cfg(test)]
pub(crate) mod cases {
    use super::super::io::continue_if;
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
            continue_if!(line.is_empty() || line.starts_with('#'));
            let mut parts = line.splitn(4, '\t');
            continue_if!(parts.next() != Some(tag));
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
    arity_if!(args.len() < 3, args, "coroutine", 2, "name cmd ?arg ...?");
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
