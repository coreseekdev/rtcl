//! Miscellaneous commands: set, expr, incr, unset, info, subst, append, disassemble.

use crate::error::{Error, Result};
use crate::interp::{Interp, InvalidationReason};
use crate::value::Value;
use crate::ErrorCode;
use rtcl_parser::Compiler;

use super::list::{set_error_code, tcl_err, tcl_get_int};
use super::namespace::current_ns;
use crate::interp::error_code as ec;
use crate::interp::glob_match;
use crate::interp::tclhash::tcl_order;
use crate::interp::tip280::CmdFrameKind;
use crate::interp::util;
use crate::interp::varmap::{FxHashedMap, FxHashedSet};
use crate::types::expr_funcs::float_value;
use crate::value::tcl_quote;
use rtcl_ir::bytecode::{count_lines_with_cl, slice_cl};
use rtcl_unicode::grapheme as ug;

// Compact constructors for the repeated Tcl error shapes below.  Keeping
// them as plain functions/macros means rustfmt still formats the ordinary
// Rust around the call sites while the boilerplate itself stays one line.
#[inline]
fn wa(cmd: impl Into<String>, expected: usize, args: &[Value], usage: impl Into<String>) -> Error {
    Error::wrong_args_with_usage(cmd, expected, args.len(), usage)
}

#[inline]
fn ge(msg: impl Into<String>) -> Error {
    Error::runtime(msg, ErrorCode::Generic)
}

#[inline]
fn nf(msg: impl Into<String>) -> Error {
    Error::runtime(msg, ErrorCode::NotFound)
}

#[inline]
fn iv(msg: impl Into<String>) -> Error {
    Error::runtime(msg, ErrorCode::InvalidOp)
}

#[inline]
fn ioe(msg: impl Into<String>) -> Error {
    Error::runtime(msg, ErrorCode::Io)
}

/// Install an explicit `-errorcode` and return the command's error.
#[inline]
fn coded(interp: &mut Interp, code: &str, err: Error) -> Error {
    set_error_code(interp, code);
    err
}

#[inline]
fn opt_arg<'a>(args: &'a [Value], i: usize) -> Option<&'a str> {
    args.get(i).map(Value::as_str)
}

/// Build a Tcl list from string-like items.
#[inline]
fn strs_value<I, S>(items: I) -> Value
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let vals: Vec<Value> = items
        .into_iter()
        .map(|s| Value::from_str(s.as_ref()))
        .collect();
    Value::from_list(&vals)
}

/// Is variable `k` in `table_ns`'s visible table (value/array/declared,
/// plus link entries when `links` is set)?
fn var_listed_in(interp: &Interp, k: &str, table_ns: &str, links: bool) -> bool {
    interp.global_get(k).is_some()
        || interp.global_is_array(k)
        || (links && interp.var_arena.root().link_of(k).is_some())
        || interp
            .ns
            .namespaces
            .get(table_ns)
            .is_some_and(|info| info.variables.contains(k))
}

/// Filter string-like names by an optional glob pattern; optionally sort.
fn value_list_filtered<I, S>(items: I, pattern: Option<&str>, sort: bool) -> Value
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut vals: Vec<Value> = items
        .into_iter()
        .filter(|n| pattern.is_none_or(|p| glob_match(p, n.as_ref())))
        .map(|n| Value::from_str(n.as_ref()))
        .collect();
    if sort {
        vals.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    }
    Value::from_list(&vals)
}

#[inline]
fn not_proc(name: &str) -> Error {
    nf(format!("\"{}\" isn't a procedure", name))
}

#[inline]
fn expect_int(v: &Value) -> Result<i64> {
    v.as_int()
        .ok_or_else(|| ge(format!("expected integer but got \"{}\"", v.as_str())))
}

#[inline]
fn get_var_err(interp: &Interp, name: &str, err: Error) -> Result<Value> {
    interp.get_var(name).cloned().map_err(|_| err)
}

#[inline]
fn norm_mountpoint(raw: &str) -> Result<String> {
    crate::zipfs::try_normalize_mountpoint(raw).map_err(ge)
}

macro_rules! check {
    ($cond:expr => $err:expr) => {{
        if $cond {
            return Err($err);
        }
    }};
    ($cond:expr, $err:expr) => {{
        if $cond {
            return Err($err);
        }
    }};
}

macro_rules! need {
    ($args:expr, $n:expr, $expected:expr, $cmd:expr, $usage:expr) => {
        check!($args.len() != $n => wa($cmd, $expected, $args, $usage));
    };
    (min $args:expr, $n:expr, $expected:expr, $cmd:expr, $usage:expr) => {
        check!($args.len() < $n => wa($cmd, $expected, $args, $usage));
    };
    (max $args:expr, $n:expr, $expected:expr, $cmd:expr, $usage:expr) => {
        check!($args.len() > $n => wa($cmd, $expected, $args, $usage));
    };
    (range $args:expr, $lo:expr, $hi:expr, $expected:expr, $cmd:expr, $usage:expr) => {
        check!($args.len() < $lo || $args.len() > $hi => wa($cmd, $expected, $args, $usage));
    };
}

/// Instruction-word arity check for `::tcl::unsupported::assemble`.
macro_rules! code_ret {
    ($interp:expr, $code:expr => $err:expr) => {
        return Err(coded($interp, $code, $err));
    };
}

/// Operand-producing assemble instruction helper.
macro_rules! asm_operand {
    ($arity:expr, $msg:literal, $interp:expr, $word:expr, $ctor:path) => {{
        asm_need!($arity, $msg);
        $ctor(assemble_operand($interp, &$word)?)
    }};
}

macro_rules! asm_need {
    ($arity:expr, $msg:literal) => {
        if $arity != 2 {
            return Err(Error::wrong_args_msg($msg));
        }
    };
}

/// Get the hostname (cross-platform via environment variables).
#[cfg(feature = "std")]
fn hostname_get() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "localhost".to_string())
}

/// Resolve a user-typed proc name to its registry key, mirroring the
/// dispatch lookup (as-typed, current namespace, `::`-qualify, global
/// fallback, `::`-bare).  `info body`/`args`/`statics` accept relative
/// names like `test_ns_simple::test` (namespace-old-2.9).
pub(crate) fn resolve_proc_key(interp: &Interp, name: &str) -> Option<String> {
    let mut cur_name = name.to_string();
    for _ in 0..16 {
        if let Some(k) = resolve_proc_key_direct(interp, &cur_name) {
            return Some(k);
        }
        // Follow namespace import aliases (`info-1.7`, `info-2.4`, `info-6.11`).
        let q = super::namespace::qualify(
            interp.syms.borrow().get(interp.current_namespace),
            &cur_name,
        );
        let next = interp
            .cmd
            .alias_get(&q)
            .or_else(|| interp.cmd.alias_get(&cur_name))
            .or_else(|| {
                let bare = q.trim_start_matches("::");
                interp.cmd.alias_get(bare)
            });
        match next {
            Some(target) => cur_name = target.clone(),
            None => return None,
        }
    }
    None
}

fn resolve_proc_key_direct(interp: &Interp, name: &str) -> Option<String> {
    let has = |i: &Interp, k: &str| i.cmd.proc_contains(k);
    if has(interp, name) {
        return Some(name.to_string());
    }
    if interp.syms.borrow().get(interp.current_namespace) != "::" && !name.starts_with("::") {
        let qualified =
            super::namespace::qualify(&interp.syms.borrow().get(interp.current_namespace), name);
        if has(interp, &qualified) {
            return Some(qualified);
        }
    }
    if !name.starts_with("::") && name.contains("::") {
        let qualified = format!("::{}", name);
        if has(interp, &qualified) {
            return Some(qualified);
        }
    }
    if name.contains("::") {
        let norm = super::namespace::normalise(name);
        if norm != name && has(interp, &norm) {
            return Some(norm);
        }
    }
    if !name.starts_with("::") {
        let qualified = format!("::{}", name);
        if has(interp, &qualified) {
            return Some(qualified);
        }
    }
    if name.starts_with("::") && !name[2..].contains("::") && has(interp, &name[2..]) {
        return Some(name[2..].to_string());
    }
    None
}

// ---------- env ----------

/// X13/sweep（oracle 差分不变式 2026-12-09）：`RTCL_` 前缀 = 解释器
/// **实现旋钮**命名空间（RTCL_NO_BYTECODE/RTCL_P17/RTCL_X13_DBG…）。
/// oracle 的进程环境无此族——脚本可见的 $env 面必须遮蔽（单规则：
/// 任何现存/未来实现旋钮自动覆盖，differential sweep 的 tree 臂由此
/// 差分干净；进程级读取走 std::env::var_os，不经本面，旋钮功能不受
/// 影响——X1 裁定的 env 承载机制保持）。
#[cfg(feature = "env")]
fn is_impl_knob(key: &std::ffi::OsStr) -> bool {
    key.to_string_lossy().starts_with("RTCL_")
}

/// `env ?varName? ?default?` — Read environment variables.
#[cfg(feature = "env")]
pub fn cmd_env(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    match args.len() {
        1 => {
            let mut list = Vec::new();
            for (k, v) in std::env::vars_os() {
                if !is_impl_knob(&k) {
                    list.push(Value::from_str(&k.to_string_lossy()));
                    list.push(Value::from_str(&v.to_string_lossy()));
                }
            }
            Ok(Value::from_list(&list))
        }
        2 | 3 => {
            let key = args[1].as_str();
            if !is_impl_knob(std::ffi::OsStr::new(key)) {
                if let Some(val) = std::env::var_os(key) {
                    return Ok(Value::from_str(&val.to_string_lossy()));
                }
            }
            if args.len() == 3 {
                return Ok(args[2].clone());
            }
            Err(nf(format!("environment variable \"{key}\" does not exist")))
        }
        _ => Err(crate::interp::usage::wrong_args("env", 1, args.len())),
    }
}

// ---------- rand ----------

/// `rand ?min? ?max?` — Generate random integer.
/// `::tcl::mathfunc::<fn>` — expr 数学函数的真命令形态（9.1 的
/// BuiltinFuncTable 双注册面；`info commands tcl::mathfunc::*` 列出的
/// 就是这些名字）。函数体与 expr 共用
/// [`crate::types::expr_funcs::call_math_func`]，rand 的种子语义也和
/// expr 求值路径一致（call_depth）。
pub fn cmd_mathfunc(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let fname = args[0].as_str().rsplit("::").next().unwrap_or("");
    // X13/zlib-7.8：rand/srand 种子存 interp（LCG 单源）。
    let seed = interp as *const _ as usize;
    crate::types::expr_funcs::call_math_func(fname, args[1..].to_vec(), seed)
}

pub fn cmd_rand(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let (min, max) = match args.len() {
        1 => (0i64, i64::MAX),
        2 => {
            let m = expect_int(&args[1])?;
            (0, m)
        }
        3 => {
            let lo = expect_int(&args[1])?;
            let hi = expect_int(&args[2])?;
            (lo, hi)
        }
        _ => return Err(crate::interp::usage::wrong_args("rand", 1, args.len())),
    };
    check!(max < min => ge("Invalid arguments (max < min)"));
    let len = (max - min) as u64;
    if len == 0 {
        return Ok(Value::from_int(min));
    }
    // Simple PRNG using system time as seed (no external dep)
    let r = simple_random(len);
    Ok(Value::from_int(min + r as i64))
}

/// Simple pseudo-random number in [0, range) using time-based entropy.
fn simple_random(range: u64) -> u64 {
    use core::sync::atomic::{AtomicU64, Ordering};
    static STATE: AtomicU64 = AtomicU64::new(0);

    // Seed from time on first call
    let mut s = STATE.load(Ordering::Relaxed);
    if s == 0 {
        #[cfg(feature = "std")]
        {
            s = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(12345678);
        }
        #[cfg(not(feature = "std"))]
        {
            s = 6364136223846793005; // fixed seed for no_std
        }
    }
    // xorshift64
    s ^= s << 13;
    s ^= s >> 7;
    s ^= s << 17;
    STATE.store(s, Ordering::Relaxed);
    s % range
}

// ---------- debug ----------

/// `debug subcommand ?arg ...?` — Interpreter debug introspection.
pub fn cmd_debug(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    check!(args.len() < 2 => crate::interp::usage::wrong_args("debug", 2, args.len()));
    let sub = args[1].as_str();
    match sub {
        "refcount" => Ok(Value::from_int(1)),
        "objcount" => Ok(Value::from_int(0)),
        "invstr" => Ok(Value::empty()),
        "scriptlen" | "exprlen" => {
            let name = if sub == "scriptlen" { "debug scriptlen" } else { "debug exprlen" };
            check!(args.len() != 3 => crate::interp::usage::wrong_args(name, 3, args.len()));
            let script = if sub == "scriptlen" {
                args[2].as_str().to_string()
            } else {
                format!("expr {{{}}}", args[2].as_str())
            };
            let compiled =
                rtcl_parser::Compiler::compile_script_with_options(&script, interp.raw_strings())
                    .map_err(|e| ge(e.to_string()))?;
            Ok(Value::from_int(compiled.ops().len() as i64))
        }
        "show" => {
            check!(args.len() != 3 => crate::interp::usage::wrong_args("debug show", 3, args.len()));
            let v = &args[2];
            Ok(Value::from_str(&format!(
                "type=string, len={}, value={}",
                v.as_str().len(),
                v.as_str()
            )))
        }
        "tainted" => Ok(value_list_filtered(interp.tainted_vars.keys(), None, true)),
        _ => Err(ge(format!("unknown debug subcommand \"{sub}\": must be refcount, objcount, invstr, scriptlen, exprlen, show, or tainted"))),
    }
}

// ---------- xtrace ----------

/// `xtrace callback` — Set/clear execution trace callback. Empty string disables.
pub fn cmd_xtrace(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    check!(args.len() != 2 => crate::interp::usage::wrong_args("xtrace", 2, args.len()));
    interp.trace.xtrace_callback = args[1].as_str().to_string();
    Ok(Value::empty())
}

/// const varName value — tclsh 9.1 (tclVar.c Tcl_ConstObjCmd): create
/// the variable and flag it constant; writes, unsets and incr error.
/// Re-const on an existing constant is a silent no-op; on an existing
/// non-constant it errors (TCL LOOKUP CONST).
pub fn cmd_const(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 3 {
        code_ret!(
            interp,
            ec::TCL_WRONGARGS => wa("const", 3, args, crate::interp::registry::usage("const"))
        );
    }
    let name = args[1].as_str();
    if name.contains('(') {
        code_ret!(interp, ec::TCL_LOOKUP_CONST => tcl_err(format!(
            "can't make constant \"{}\": name refers to an element in an array",
            name
        )));
    }
    // An existing array cannot become a constant.
    if interp.is_array_semantic(name) {
        code_ret!(interp, ec::TCL_LOOKUP_CONST => tcl_err(format!(
            "can't make constant \"{}\": variable is array",
            name
        )));
    }
    if interp.var_exists_quiet(name) {
        if interp.is_const_marked(name) {
            return Ok(Value::empty());
        }
        code_ret!(interp, ec::TCL_LOOKUP_CONST => tcl_err(format!(
            "can't make constant \"{}\": variable already exists",
            name
        )));
    }
    // Create through the ordinary set (fires write traces, tclsh pins
    // the creation-set as a write), then flag constant in the owning
    // scope: frame-scoped for proc locals, the global set otherwise.
    // A ::-qualified name in a missing parent namespace errors with the
    // const-command path text (var-25.6: can't const "::nosuchns::x":
    // parent namespace doesn't exist) — set_var's own guard produces the
    // same message with a can't set head, so reword it.
    if let Err(e) = interp.set_var(name, args[2].clone()) {
        let msg = e.to_string();
        if msg.contains("parent namespace doesn't exist") {
            code_ret!(interp, ec::TCL_LOOKUP_VARNAME => tcl_err(format!(
                "can't const \"{}\": parent namespace doesn't exist",
                name
            )));
        }
        return Err(e);
    }
    // The flag belongs to the variable the name resolved to (an upvar or
    // `global` link marks its target; a global name is canonicalised).
    interp.const_mark(name);
    Ok(Value::empty())
}

/// `unicode tonfc|tonfd|tonfkc|tonfkd ?-profile PROFILE? STRING`
/// （9.1 新增；oracle 钉形 2026-12-04）。前缀解析子命令
///（unknown or ambiguous + must be tonfc, tonfd, tonfkc, or tonfkd）；
/// -profile strict/replace 校验（Invalid value "X" supplied for
/// option "-profile". Must be "strict" or "replace".——句点结尾）。
/// rtcl 解码面恒 strict 形，profile 当前只承载校验。
pub fn cmd_unicode(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    const SUBS: &[&str] = &["tonfc", "tonfd", "tonfkc", "tonfkd"];
    if args.len() < 2 {
        return Err(Error::wrong_args_msg(
            "wrong # args: should be \"unicode subcommand ?arg ...?\"",
        ));
    }
    let sub_word = args[1].as_str();
    let sub = match super::compat::prefix_hit(SUBS, sub_word) {
        (Some(one), _) => one,
        _ => {
            return Err(Error::Msg(format!(
                "unknown or ambiguous subcommand \"{sub_word}\": must be {}",
                super::compat::render_choices(SUBS)
            )))
        }
    };
    let mut i = 2usize;
    let mut profile = "strict";
    while i + 1 < args.len() && args[i].as_str() == "-profile" {
        let v = args[i + 1].as_str();
        if !matches!(v, "strict" | "replace") {
            return Err(ge(format!("Invalid value \"{v}\" supplied for option \"-profile\". Must be \"strict\" or \"replace\".")));
        }
        profile = v;
        i += 2;
    }
    if i != args.len() - 1 {
        return Err(Error::wrong_args_msg(format!(
            "wrong # args: should be \"unicode {sub} ?-profile PROFILE? STRING\""
        )));
    }
    let form = match sub {
        "tonfc" => rtcl_unicode::normalize::NormalizeForm::Nfc,
        "tonfd" => rtcl_unicode::normalize::NormalizeForm::Nfd,
        "tonfkc" => rtcl_unicode::normalize::NormalizeForm::Nfkc,
        _ => rtcl_unicode::normalize::NormalizeForm::Nfkd,
    };
    let text = args[i].as_str();
    if let Some((idx, sur)) = text
        .chars()
        .enumerate()
        .find_map(|(idx, c)| rtcl_unicode::surrogate_from_internal(c).map(|s| (idx, s)))
    {
        if profile == "strict" {
            code_ret!(interp, ec::TCL_ENCODING_ILLEGALSEQUENCE => ge(format!("unexpected character at index {idx}: 'U+{sur:06X}'")));
        }
        let input: String = text
            .chars()
            .map(|c| {
                if rtcl_unicode::surrogate_from_internal(c).is_some() {
                    '\u{FFFD}'
                } else {
                    c
                }
            })
            .collect();
        return Ok(Value::from_str(&rtcl_unicode::normalize::normalize(
            &input, form,
        )));
    }
    Ok(Value::from_str(&rtcl_unicode::normalize::normalize(
        text, form,
    )))
}

/// `zipfs`——9.1 的 ZipFS 归档/挂载 ensemble (tclZipfs.c 对位).
/// Resolve a `-glob`/`-regexp` option spelling (exact or unique prefix).
/// `Ok(None)` = ambiguous; `Err(())` = no match.
fn prefix_opt_index(opts: &[&str], opt: &str) -> std::result::Result<Option<usize>, ()> {
    match super::compat::prefix_hit(opts, opt) {
        (Some(h), _) => Ok(opts.iter().position(|o| *o == h)),
        (None, 0) => Err(()),
        _ => Ok(None),
    }
}

pub fn cmd_zipfs(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    const SUBS_DATA: &str = include_str!("data/zipfs_subs.txt");
    if args.len() < 2 {
        return Err(Error::wrong_args_msg(
            "wrong # args: should be \"zipfs subcommand ?arg ...?\"".to_string(),
        ));
    }
    let split_invocation = args[0].as_str().contains("::zipfs::");
    let mut subs: Vec<&str> = SUBS_DATA.split_whitespace().collect();
    if split_invocation {
        subs.push("tcl_library_init");
    }
    let sub_word = args[1].as_str();
    let normalized = if split_invocation && sub_word == "Find" {
        "find"
    } else {
        sub_word
    };
    let sub = match super::compat::prefix_hit(&subs, normalized) {
        (Some(one), _) => one,
        _ => {
            return Err(Error::Msg(format!(
                "unknown or ambiguous subcommand \"{sub_word}\": must be {}",
                super::compat::render_choices(&SUBS_DATA.split_whitespace().collect::<Vec<_>>())
            )))
        }
    };
    let head = if split_invocation {
        args[0].as_str().to_string()
    } else {
        format!("zipfs {}", sub)
    };
    let arg_err = |usage: &str| -> Error {
        let msg = if usage.is_empty() {
            format!("wrong # args: should be \"{} \"", head)
        } else {
            format!("wrong # args: should be \"{} {}\"", head, usage)
        };
        Error::wrong_args_msg(msg)
    };
    match sub {
        "root" => {
            check!(args.len() != 2 => arg_err(""));
            Ok(Value::from_str("//zipfs:/"))
        }
        "tcl_library_init" => {
            #[cfg(feature = "tcl-stdlib")]
            if let Some(p) = crate::interp::stdlib_data::tcl_library_report() {
                return Ok(Value::from_str(&p));
            }
            Ok(Value::from_str(
                crate::interp::stdlib_data::TCL_LIBRARY_PATH,
            ))
        }
        "canonical" => {
            check!(args.len() < 3 || args.len() > 4 => arg_err("?mountpoint? filename"));
            let (mp, filename) = if args.len() == 4 {
                (norm_mountpoint(args[2].as_str())?, args[3].as_str())
            } else {
                ("//zipfs:/".to_string(), args[2].as_str())
            };
            Ok(Value::from_str(&crate::zipfs::map_path_to_zipfs(
                &mp, filename,
            )))
        }
        "exists" => {
            check!(args.len() != 3 => arg_err("filename"));
            Ok(Value::from_int(interp.zipfs.exists(args[2].as_str()) as i64))
        }
        "find" => {
            check!(args.len() != 3 => arg_err("directoryName"));
            interp.eval(&format!(
                "::tcl::zipfs::find {}",
                tcl_quote(args[2].as_str())
            ))
        }
        "info" => {
            check!(args.len() != 3 => arg_err("filename"));
            let p = args[2].as_str();
            let Some((target, size, comp, offset)) = interp.zipfs.info(p) else {
                set_error_code(interp, &ec::posix("ENOENT", "no such file or directory"));
                return Err(ge(format!("path \"{p}\" not found in any zipfs volume")));
            };
            let mut vals = vec![Value::from_str(&target)];
            vals.extend([size, comp, offset].map(Value::from_int));
            Ok(Value::from_list(&vals))
        }
        "list" => {
            check!(args.len() > 4 => arg_err("?(-glob|-regexp)? ?pattern?"));
            let names = interp.zipfs.list_all();
            if args.len() < 4 {
                let pat = opt_arg(args, 2);
                return Ok(strs_value(
                    names
                        .iter()
                        .filter(|n| pat.is_none_or(|p| util::glob_match(p, n))),
                ));
            }
            let (opt, pat) = (args[2].as_str(), args[3].as_str());
            let which = match prefix_opt_index(&["-glob", "-regexp"], opt) {
                Ok(Some(i)) => i,
                kind => {
                    let kind = if kind.is_ok() { "ambiguous" } else { "bad" };
                    set_error_code(interp, &ec::lookup_index_option(&tcl_quote(opt)));
                    return Err(iv(format!(
                        "{kind} option \"{opt}\": must be -glob or -regexp"
                    )));
                }
            };
            if which == 0 {
                return Ok(strs_value(
                    names.iter().filter(|n| util::glob_match(pat, n)),
                ));
            }
            #[cfg(any(feature = "regexp", feature = "regexp-lite"))]
            {
                let eng = super::regexp_cmds::compile_engine_cached(
                    interp, pat, false, false, false, false,
                )
                .map_err(Error::Msg)?;
                Ok(strs_value(names.iter().filter(|n| eng.is_match(n))))
            }
            #[cfg(not(any(feature = "regexp", feature = "regexp-lite")))]
            {
                let _ = pat;
                Ok(Value::empty())
            }
        }
        "mount" => {
            check!(args.len() > 5 => arg_err("?zipfile? ?mountpoint? ?password?"));
            if args.len() == 2 {
                let mut out = Vec::new();
                for (mp, tgt) in interp.zipfs.mount_pairs() {
                    out.push(Value::from_str(&mp));
                    out.push(Value::from_str(&tgt));
                }
                return Ok(Value::from_list(&out));
            }
            if args.len() == 3 {
                let mp = norm_mountpoint(args[2].as_str())?;
                let tgt = interp.zipfs.mount_target(&mp);
                return Ok(Value::from_str(&tgt));
            }
            let src = args[2].as_str();
            let mp = norm_mountpoint(args[3].as_str())?;
            let password = args.get(4).map(|v| v.as_str().to_string());
            let src_norm = super::io::normalize_file_path(interp, src);
            let data = if crate::zipfs::is_zipfs_path(&src_norm) {
                interp
                    .zipfs
                    .read_file(&src_norm)
                    .map_err(|e| ioe(format!("couldn't open \"{src_norm}\": {e}")))?
            } else {
                std::fs::read(&src_norm).map_err(|e| {
                    let text = super::io::io_error_text(&e, "no such file or directory");
                    if let Some((_, name)) = e.raw_os_error().and_then(super::io::errno_text) {
                        set_error_code(interp, &ec::posix(name, &text));
                    }
                    ioe(format!("couldn't open \"{src_norm}\": {text}"))
                })?
            };
            check!(data.len() < 22 => ioe(format!(
                "couldn't open \"{src_norm}\": truncated file: invalid argument"
            )));
            let canon = interp
                .zipfs
                .mount_archive(data, &mp, &src_norm, password.as_deref(), true)
                .map_err(ge)?;
            Ok(Value::from_str(&canon))
        }
        "mountdata" => {
            check!(args.len() != 4 => arg_err("data mountpoint"));
            let mp = norm_mountpoint(args[3].as_str())?;
            let data = value_to_zip_bytes(&args[2]);
            let canon = interp.zipfs.mount_buffer(data, &mp, None).map_err(ge)?;
            Ok(Value::from_str(&canon))
        }
        "unmount" => {
            check!(args.len() != 3 => arg_err("mountpoint"));
            interp.zipfs.unmount(args[2].as_str()).map_err(ge)?;
            Ok(Value::empty())
        }
        "mkkey" => {
            check!(args.len() != 3 => arg_err("password"));
            let out = crate::zipfs::mkkey(args[2].as_str()).map_err(ge)?;
            Ok(if out.is_empty() {
                Value::empty()
            } else {
                Value::from_bytes(out)
            })
        }
        "mkzip" | "lmkzip" | "mkimg" | "lmkimg" => {
            check!(interp.sub.is_safe => ge("operation not permitted in a safe interpreter"));
            let is_img = sub == "mkimg" || sub == "lmkimg";
            let mapping = sub == "lmkzip" || sub == "lmkimg";
            let (usage, max_len) = match sub {
                "mkzip" => ("outfile indir ?strip? ?password?", 6),
                "lmkzip" => ("outfile inlist ?password?", 5),
                "mkimg" => ("outfile indir ?strip? ?password? ?infile?", 7),
                _ => ("outfile inlist ?password? ?infile?", 6),
            };
            check!(args.len() < 4 || args.len() > max_len => arg_err(usage));
            let outfile = args[2].as_str().to_string();
            let input = args[3].as_str().to_string();
            let opt = |i: usize| args.get(i).map(|v| v.as_str().to_string());
            let (strip, password, infile) = match sub {
                "mkzip" => (opt(4), opt(5), None),
                "lmkzip" => (None, opt(4), None),
                "mkimg" => (opt(4), opt(5), opt(6)),
                _ => (None, opt(4), opt(5)),
            };
            make_zip_or_img(
                interp,
                is_img,
                &outfile,
                &input,
                mapping,
                strip.as_deref(),
                password.as_deref(),
                infile.as_deref(),
            )
        }
        _ => Err(ge(format!("zipfs {} not supported in this build", sub))),
    }
}

fn value_to_zip_bytes(v: &Value) -> Vec<u8> {
    if let Some(b) = v.bytes_rep() {
        return b.to_vec();
    }
    v.as_str()
        .chars()
        .map(|c| (c as u32 & 0xff) as u8)
        .collect()
}

fn make_zip_or_img(
    interp: &mut Interp,
    is_img: bool,
    outfile: &str,
    input: &str,
    mapping: bool,
    strip: Option<&str>,
    password: Option<&str>,
    infile: Option<&str>,
) -> Result<Value> {
    let pairs: Vec<(String, String)> = if mapping {
        let list_val = Value::from_str(input);
        let elems = list_val
            .as_list()
            .ok_or_else(|| ge("need even number of elements"))?;
        check!(elems.len() % 2 != 0 => ge("need even number of elements"));
        check!(elems.is_empty() => ge("empty archive"));
        elems
            .chunks_exact(2)
            .map(|p| (p[0].as_str().to_string(), p[1].as_str().to_string()))
            .collect()
    } else {
        let script = format!("::tcl::zipfs::find {}", tcl_quote(input));
        let list_val = interp.eval(&script)?;
        let elems = list_val.as_list().unwrap_or_default();
        check!(elems.is_empty() => ge("empty archive"));
        elems
            .iter()
            .map(|el| (el.as_str().to_string(), String::new()))
            .collect()
    };
    let strip_s = strip.unwrap_or("");
    let mut sources: Vec<crate::zipfs::ZipAddSource> = Vec::new();
    for (path, direct_name) in pairs {
        let name: &str = if mapping {
            direct_name.trim_start_matches('/')
        } else {
            let n = if strip_s.is_empty() {
                path.as_str()
            } else {
                match path.strip_prefix(strip_s) {
                    Some(rest) => rest,
                    None => continue,
                }
            };
            n.trim_start_matches('/')
        };
        if name.is_empty() {
            continue;
        }
        let zip_path = super::io::zipfs_path_of(interp, &path);
        let (bytes, mtime) = if let Some(zp) = zip_path {
            let st = interp.zipfs.stat(&zp);
            if st.as_ref().map(|s| s.is_dir).unwrap_or(false) {
                continue;
            }
            let bytes = interp
                .zipfs
                .read_file(&zp)
                .map_err(|e| ioe(format!("couldn't read \"{}\": {}", path, e)))?;
            let mt = st.map(|s| s.mtime).unwrap_or_else(crate::zipfs::now_secs);
            (bytes, mt)
        } else {
            let p = super::io::normalize_file_path(interp, &path);
            let meta = std::fs::metadata(&p).map_err(|e| {
                let text = super::io::io_error_text(&e, "no such file or directory");
                ioe(format!("couldn't read \"{}\": {}", path, text))
            })?;
            if meta.is_dir() {
                continue;
            }
            let bytes = std::fs::read(&p).map_err(|e| {
                let text = super::io::io_error_text(&e, "i/o error");
                ioe(format!("couldn't read \"{}\": {}", path, text))
            })?;
            let mt = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            (bytes, mt)
        };
        sources.push(crate::zipfs::ZipAddSource {
            name: name.to_string(),
            data: bytes,
            mtime,
        });
    }
    let mut prefix: Vec<u8> = Vec::new();
    if is_img {
        let img = match infile {
            Some(p) => match super::io::zipfs_path_of(interp, p) {
                Some(zp) => interp.zipfs.read_file(&zp).unwrap_or_default(),
                None => std::fs::read(super::io::normalize_file_path(interp, p)).map_err(|e| {
                    let text = super::io::io_error_text(&e, "no such file or directory");
                    ioe(format!("couldn't open \"{}\": {}", p, text))
                })?,
            },
            None => std::env::current_exe()
                .ok()
                .and_then(|p| std::fs::read(p).ok())
                .unwrap_or_default(),
        };
        prefix = crate::zipfs::image_prefix_of(&img).0;
    }
    let pw_bytes: Option<&[u8]> = password.map(|s| s.as_bytes()).filter(|b| !b.is_empty());
    let blob = crate::zipfs::build_archive(&sources, pw_bytes, &prefix).map_err(ge)?;
    if super::io::zipfs_path_of(interp, outfile).is_some() {
        return Err(ge("operation not supported"));
    }
    let out_path = super::io::normalize_file_path(interp, outfile);
    use std::io::Write;
    let mut f = std::fs::File::create(&out_path).map_err(|e| {
        let text = super::io::io_error_text(&e, "i/o error");
        let msg = format!("couldn't open \"{}\": {}", outfile, text);
        if let Some((_, name)) = e.raw_os_error().and_then(super::io::errno_text) {
            set_error_code(interp, &ec::posix(name, &text));
        }
        ioe(msg)
    })?;
    f.write_all(&blob).map_err(|e| {
        let text = super::io::io_error_text(&e, "i/o error");
        ioe(format!("write error: {}", text))
    })?;
    let _ = f.flush();
    Ok(Value::empty())
}

/// `::tcl::build-info`——9.1 构建指纹命令（无参；oracle 形
/// `9.1.0+unknown.gcc-1502.static.tommath-0103`——rtcl 用自身
/// 工具链形，探针钉的是命令存在性与无参面）。
pub fn cmd_tcl_build_info(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let _ = interp;
    if args.len() >= 2 {
        // `<flag>` = 构建期旗标查询（no-deprecate/no-threaded/no-*，
        // oracle 标准构建 12/12 = 0——binary.test 的 `expr {![::tcl::
        // build-info no-deprecate]}` 面）。rtcl 构建无 no-* 选项，同 0。
        return Ok(Value::from_int(0));
    }
    // 无参指纹 = 构建机器绑定（gcc 版本等——非可移植 parity 面），
    // rtcl 自持。
    Ok(Value::from_str("9.1.0+unknown.rust.static"))
}

/// `::tcl::InitAutoPath`——Tcl 9.1 `InitAutoPathObjCmd`（tclInterp.c）：
/// 无参；safe interp 只把缺失的 `::auto_path` 置空；unsafe 时按
/// TCLLIBPATH(仅 auto_path 缺失时) / tcl_library 及其父目录 /
/// `<exe-parent>/lib` / tcl_pkgPath 顺序补入（去重、保序），最后回写
/// 全局 `auto_path` 并返回它。
pub fn cmd_tcl_init_auto_path(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 1 {
        let invoked = args
            .first()
            .map(|v| v.as_str())
            .unwrap_or("tcl::InitAutoPath");
        return Err(Error::WrongArgsMsg(format!(
            "wrong # args: should be \"{} \"",
            tcl_quote(invoked)
        )));
    }
    let existing = interp.global_get("auto_path").cloned();
    if interp.sub.is_safe {
        if existing.is_none() {
            interp.set_var("::auto_path", Value::empty())?;
        }
        return Ok(Value::empty());
    }
    let mut items: Vec<String> = Vec::new();
    let push_absent = |items: &mut Vec<String>, s: &str| {
        if !items.iter().any(|x| x == s) {
            items.push(s.to_string());
        }
    };
    if let Some(ap) = existing {
        match ap.as_list_strict() {
            Ok(elems) => {
                for e in elems {
                    items.push(e.as_str().to_string());
                }
            }
            Err(e) => {
                return Err(ge(e.message));
            }
        }
    } else {
        // env(TCLLIBPATH)：列表元素 + tilde 展开（TclResolveTildePath）。
        if let Ok(envp) = interp.get_var("::env(TCLLIBPATH)").cloned() {
            if let Ok(elems) = envp.as_list_strict() {
                for e in elems {
                    let raw = e.as_str();
                    let expanded = expand_tilde_path(raw);
                    if let Some(p) = expanded {
                        push_absent(&mut items, &p);
                    }
                }
            }
        }
    }
    // tcl_library 及其 dirname。
    if let Some(libv) = interp.global_get("tcl_library").cloned() {
        let lib = libv.as_str().to_string();
        push_absent(&mut items, &lib);
        let parent = super::io::tcl_file_dirname(&lib, cfg!(windows));
        push_absent(&mut items, &parent);
    }
    // `<parent of exe dir>/lib`（TclGetObjExecutableAncestors(2) + JoinPath）。
    #[cfg(all(feature = "std", not(target_family = "wasm")))]
    if let Ok(exe) = std::env::current_exe() {
        let exe_s = exe.to_string_lossy();
        let exe_dir = super::io::tcl_file_dirname(&exe_s, cfg!(windows));
        let exe_parent = super::io::tcl_file_dirname(&exe_dir, cfg!(windows));
        if !exe_parent.is_empty() {
            let libdir = if exe_parent.ends_with('/') {
                format!("{}lib", exe_parent)
            } else {
                format!("{}/lib", exe_parent)
            };
            push_absent(&mut items, &libdir);
        }
    }
    // tcl_pkgPath（错误忽略，无 tilde 展开）。
    if let Some(pkgv) = interp.global_get("tcl_pkgPath").cloned() {
        if let Ok(elems) = pkgv.as_list_strict() {
            for e in elems {
                push_absent(&mut items, e.as_str());
            }
        }
    }
    let out = strs_value(items.iter());
    interp.set_var("::auto_path", out.clone())?;
    Ok(out)
}

/// `~`/`~/...` 展开（TclResolveTildePath 的常用面）；失败返回 None。
fn expand_tilde_path(raw: &str) -> Option<String> {
    if raw == "~" {
        return std::env::var("HOME").ok();
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        return std::env::var("HOME").ok().map(|h| {
            if h.ends_with('/') {
                format!("{}{}", h, rest)
            } else {
                format!("{}/{}", h, rest)
            }
        });
    }
    Some(raw.to_string())
}

pub fn cmd_set(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    match args.len() {
        2 => interp.read_var(args[1].as_str()),
        3 => interp.set_var(args[1].as_str(), args[2].clone()),
        _ => Err(Error::wrong_args("set", 2, args.len())),
    }
}

pub fn cmd_expr(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    check!(args.len() < 2 => Error::wrong_args("expr", 2, args.len()));
    let expr_str = if args.len() == 2 {
        args[1].as_str().to_string()
    } else {
        args[1..]
            .iter()
            .map(|a| a.as_str())
            .collect::<Vec<&str>>()
            .join(" ")
    };
    interp.eval_expr(&expr_str)
}

/// `incr` 的整数解析（D5，9.1 口径）：任意精度整数（含 bignum 字符串与
/// `Big` rep）都收；浮点形值（double 能解析、整数不能）与全非数字都报
/// `expected integer but got "<值>"`，errorCode 按 9.1 分工——前者
/// `TCL VALUE INTEGER`，后者 `TCL VALUE NUMBER`（incr_widen 钉形）。
fn incr_int_of(interp: &mut Interp, v: &Value) -> std::result::Result<num_bigint::BigInt, Error> {
    match crate::types::bignum::int_rep(v) {
        Some(crate::types::bignum::IntRep::I64(i)) => Ok(num_bigint::BigInt::from(i)),
        Some(crate::types::bignum::IntRep::Big(b)) => Ok(b),
        None => {
            if v.as_float().is_some() {
                set_error_code(interp, ec::TCL_VALUE_INTEGER);
            } else {
                set_error_code(interp, ec::TCL_VALUE_NUMBER);
            }
            // 9.1 报错尾注（tclStrToD.c formaterr）：值是列表样串
            // （≥2 词）→ but got a list（incr-2.32/2.33、incr-old-2.10）。
            Err(tcl_err(crate::value::value_report("integer", v.as_str())))
        }
    }
}

pub fn cmd_incr(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // const 守卫（tclVar.c 2310：incr 路径的 ISCONST 错形）。
    if args.len() >= 2 {
        if let Some(e) = interp.const_incr_err(args[1].as_str()) {
            return Err(e);
        }
    }
    check!(args.len() < 2 || args.len() > 3 => Error::wrong_args("incr", 2, args.len()));
    crate::interp::dbgtrace::event("cmd_incr", args[1].as_str());
    let var_name = args[1].as_str();
    // tclsh reads the variable first: a bad value there wins over a bad
    // increment (`incr x 1a` with x="1a" carries no increment frame).
    // 读取走 read_var(Tcl_GetVarFromObj 的 read trace 触发面:
    // incr 读现值 fire read trace——incr_window_p11_trace 钉形)。
    let current = match interp.read_var(var_name) {
        Ok(v) => incr_int_of(interp, &v)?,
        Err(e) => {
            // Tcl: incr on a non-existent variable starts at 0。类型冲突
            // 的方向不同：标量目标实际是数组 → 写路径错误
            // `can't set ... variable is array`（TCL WRITE VARNAME）；
            // 数组元素目标而基名是标量 → 读错误（TCL LOOKUP VARNAME）。
            if interp.var_exists(var_name) {
                if e.message_text().contains("variable is array") {
                    set_error_code(interp, ec::TCL_WRITE_VARNAME);
                    return Err(Error::Msg(format!(
                        "can't set \"{}\": variable is array",
                        var_name
                    )));
                }
                return Err(e);
            }
            // Element-of-scalar also conflicts even though `info exists`
            // reports 0 for the element itself.
            check!(crate::interp::vars::is_type_conflict(&e) => e);
            num_bigint::BigInt::from(0)
        }
    };
    let amount = if args.len() == 3 {
        match incr_int_of(interp, &args[2]) {
            Ok(n) => n,
            Err(e) => {
                // tclsh frames the failed increment parse between the
                // message and the invoking command's harness frame —
                // no line number (`incr-old-2.5`).  帧只进 errorInfo，
                // catch 面的消息不带（incr_window_p07 钉形）。
                let msg = e.message_text().to_string();
                interp.error_state.set_err_info(Some(msg.clone()));
                if let Some(info) = interp.error_state.info_mut() {
                    info.push_str("\n    (reading increment)");
                }
                return Err(tcl_err(msg));
            }
        }
    } else {
        num_bigint::BigInt::from(1)
    };
    // tclsh widens an overflowing i64 sum to an exact bignum and accepts
    // bignum current/increment at any width (incr on 2**63 grows, it does
    // not wrap; 9.1 重钉).  expr's `+` already goes through numeric_binop's
    // BigInt path — same convention here.
    interp.set_var(var_name, Value::from_bigint(current + amount))
}

pub fn cmd_unset(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // tclsh: zero names is a no-op (set-old-7.2), not an error.
    if args.len() < 2 {
        return Ok(Value::empty());
    }
    let mut nocomplain = false;
    let mut start = if args[1].as_str() == "-nocomplain" {
        nocomplain = true;
        2
    } else {
        1
    };
    // Optional end-of-options marker (set-old-7.14/7.15): `unset --`
    // alone unsets nothing; `unset -- --` unsets the variable "--".
    if start < args.len() && args[start].as_str() == "--" {
        start += 1;
    }
    for arg in &args[start..] {
        let name = arg.as_str();
        if nocomplain {
            // A swallowed "no such variable" must not leave the lookup
            // errorCode behind (tclsh: `unset -nocomplain missing` does not
            // touch ::errorCode).
            // D1 步骤 1：读经 arena、删经 global_remove（双删）。
            let saved_code = interp.global_get("errorCode").cloned();
            let saved_raised = interp.error_state.err_code_raised();
            if interp.unset_var(name).is_err() {
                match saved_code {
                    Some(v) => {
                        interp.global_insert("errorCode".to_string(), v);
                    }
                    None => {
                        interp.global_remove("errorCode");
                    }
                }
                interp.error_state.set_err_code_raised(saved_raised);
            }
        } else {
            interp.unset_var(name)?;
        }
    }
    Ok(Value::empty())
}

/// Resolve an `info commands` pattern the way tclsh's
/// `TclGetNamespaceForQualName` does: walk each `::`-terminated qualifier as
/// a child of the current namespace (absolute patterns start at `::`); the
/// remainder after the last separator is the simple pattern. Returns `None`
/// when a qualifier namespace doesn't exist — tclsh then lists nothing.
/// `(effective_ns, simple_pattern, specific_ns_in_pattern)`.
fn resolve_info_pattern(interp: &Interp, pat: &str) -> Option<(String, Option<String>, bool)> {
    let mut ns = if pat.starts_with("::") {
        "::".to_string()
    } else {
        current_ns(interp)
    };
    let mut rest = pat.trim_start_matches(':');
    loop {
        if rest.is_empty() {
            // Pattern ended with a separator (or was empty): the simple
            // name is the empty string.
            return Some((ns, Some(String::new()), pat.contains("::")));
        }
        match rest.find("::") {
            Some(i) => {
                let comp = &rest[..i];
                let child = if ns == "::" {
                    // perf-lint:expect(PERF012, reason = "name qualification construction — once per lookup")
                    format!("::{}", comp)
                } else {
                    // perf-lint:expect(PERF012, reason = "name qualification construction — once per lookup")
                    format!("{}::{}", ns, comp)
                };
                let child = super::namespace::normalise(&child);
                if interp.ns_exists(&child) {
                    ns = child;
                } else {
                    return None;
                }
                rest = rest[i + 2..].trim_start_matches(':');
            }
            None => {
                return Some((ns, Some(rest.to_string()), pat.contains("::")));
            }
        }
    }
}

/// `info commands ?pattern?` — a faithful port of tclsh's
/// `InfoCommandsCmd`: list the effective namespace's own commands (matching
/// the simple pattern), rendered fully-qualified when the pattern contains
/// `::` and unqualified otherwise; non-global effective namespaces also
/// merge in non-hidden global commands.
fn list_commands(interp: &Interp, pattern: Option<&str>) -> Result<Value> {
    list_commands_in(interp, pattern, true, true)
}

/// Core of `info commands`/`info procs` listing; `builtins` controls whether
/// the builtin command table participates, `merge_globals` whether a
/// non-global effective namespace also lists unhidden global commands.
fn list_commands_in(
    interp: &Interp,
    pattern: Option<&str>,
    builtins: bool,
    merge_globals: bool,
) -> Result<Value> {
    let (eff, simple, specific) = match pattern {
        None => (current_ns(interp), None, false),
        Some(p) => match resolve_info_pattern(interp, p) {
            None => return Ok(Value::from_list(&[])),
            Some(pi) => pi,
        },
    };
    let listed_kind = |full: &str| {
        let hit = |k: &str| {
            !interp.oo.oo_hidden_ns_cmds.contains(k)
                && (interp.cmd.proc_contains(k)
                    || interp.cmd.alias_contains(k)
                    || interp.cmd.ensemble_contains(k)
                    || (builtins
                        && (interp.cmd.builtin_contains(k) || interp.cmd.object_contains(k))))
        };
        hit(full) || full.strip_prefix("::").is_some_and(hit)
    };
    let mut eff_keys: Vec<(String, String)> = Vec::new();
    let mut glob_keys: Vec<(String, String)> = Vec::new();
    let push_table = |ns: &str, out: &mut Vec<(String, String)>| {
        for tail in interp.cmd.order_tails(ns) {
            let full = format!("{}::{}", ns.trim_end_matches("::"), tail);
            if listed_kind(&full) {
                out.push((full, tail.to_string()));
            }
        }
    };
    push_table(&eff, &mut eff_keys);
    let path_ns = interp
        .ns
        .ns_command_path
        .get(&eff)
        .cloned()
        .unwrap_or_default();
    for ns in path_ns {
        if ns != eff {
            push_table(&ns, &mut eff_keys);
        }
    }
    if merge_globals && eff != "::" {
        push_table("::", &mut glob_keys);
    }
    let mut synthetic = false;
    let add_synth = |keys: &mut Vec<(String, String)>, tail: &str| {
        if keys.iter().any(|(_, t)| t == tail) {
            return false;
        }
        keys.push((format!("{}::{}", eff, tail), tail.to_string()));
        true
    };
    if builtins {
        if interp.oo.has_virtual_my(&eff) && add_synth(&mut eff_keys, "my") {
            synthetic = true;
        }
        if interp.oo.is_object_ns(&eff) && add_synth(&mut eff_keys, "myclass") {
            synthetic = true;
        }
    }
    if synthetic {
        let ordered: Vec<String> = tcl_order(eff_keys.iter().map(|(_, t)| t.as_str()))
            .into_iter()
            .map(String::from)
            .collect();
        let mut by_tail: FxHashedMap<String, (String, String)> = FxHashedMap::default();
        for (full, tail) in std::mem::take(&mut eff_keys) {
            by_tail.entry(tail.clone()).or_insert((full, tail));
        }
        eff_keys = ordered
            .into_iter()
            .filter_map(|t| by_tail.remove(&t))
            .collect();
    }
    let mut out: Vec<Value> = Vec::new();
    let mut listed: FxHashedSet<String> = FxHashedSet::default();
    let mut push_matched = |keys: &[(String, String)], simple: Option<&String>, specific: bool| {
        let mut first_of: FxHashedMap<&str, &str> =
            crate::interp::varmap::fx_map_with_cap(keys.len());
        for (full, tail) in keys {
            first_of.entry(tail.as_str()).or_insert(full.as_str());
        }
        for tail in keys.iter().map(|(_, t)| t.as_str()) {
            if let Some(sp) = simple {
                if !glob_match(sp, tail) {
                    continue;
                }
            }
            if !listed.insert(tail.to_string()) {
                continue;
            }
            let rendered = if specific {
                match first_of.get(tail).copied() {
                    Some(full) if full.starts_with("::") => full.to_string(),
                    Some(full) => format!("::{}", full),
                    None => tail.to_string(),
                }
            } else {
                tail.to_string()
            };
            out.push(Value::from_str(&rendered));
        }
    };
    push_matched(&eff_keys, simple.as_ref(), specific);
    if merge_globals && eff != "::" && !specific {
        push_matched(&glob_keys, simple.as_ref(), false);
    }
    Ok(Value::from_list(&out))
}

/// tclsh's `info` subcommand list, in the order it prints on an
/// unknown-or-ambiguous error.

/// tclsh 9.1.0's `info` subcommand list (unknown-or-ambiguous error
/// order; `cmdtype`/`constant`/`consts` are 9.x additions).

/// Resolve an `info` subcommand word: exact matches win (including the
/// jimtflavored extras rtcl supports), otherwise a unique prefix of
/// tclsh's canonical set resolves; anything else is tclsh's
/// unknown-or-ambiguous error.
fn resolve_info_subcmd(sub_raw: &str) -> Result<String> {
    const EXACT_KNOWN: &str = include_str!("data/info_exact_known.txt");
    if EXACT_KNOWN.split_whitespace().any(|k| k == sub_raw) {
        return Ok(sub_raw.to_string());
    }
    let table = crate::interp::cmd_meta::INFO_CANONICAL;
    match super::compat::prefix_hit(table, sub_raw) {
        (Some(one), _) => Ok(one.to_string()),
        _ => {
            let list = super::compat::render_choices(table);
            Err(nf(format!(
                "unknown or ambiguous subcommand \"{sub_raw}\": must be {list}"
            )))
        }
    }
}

fn info_vars(interp: &Interp, pattern: Option<&str>) -> Value {
    let (match_pat, mut qualified) = match pattern {
        Some(p) => (Some(p.strip_prefix("::").unwrap_or(p)), p.starts_with("::")),
        None => (None, false),
    };
    let frame = interp.var_frame().is_some();
    let cur_ns = current_ns(interp);
    let in_ns = interp.var_frame_idx().is_none() && cur_ns != "::";
    let ns_prefix = in_ns.then(|| format!("{}::", &cur_ns[2..]));
    qualified |= match_pat.is_some_and(|p| p.contains("::"));
    let mut entries: Vec<(String, String)> = Vec::new();
    let mut table_ns: Option<String> = None;
    let add_prefixed = |entries: &mut Vec<(String, String)>, target_ns: &str| {
        let pfx = if target_ns == "::" {
            String::new()
        } else {
            format!("{}::", &target_ns[2..])
        };
        entries.extend(interp.global_var_order().into_iter().filter_map(|k| {
            let tail = k.strip_prefix(pfx.as_str()).filter(|t| !t.contains("::"))?;
            var_listed_in(interp, k, target_ns, true).then(|| (k.to_string(), tail.to_string()))
        }));
    };
    if qualified {
        let stripped = pattern.unwrap().trim_start_matches(':');
        let target_ns = match stripped.rfind("::") {
            Some(i) => format!("::{}", &stripped[..i]),
            None => "::".to_string(),
        };
        add_prefixed(&mut entries, &target_ns);
        table_ns = Some(target_ns);
    } else if frame {
        entries.extend(
            interp
                .list_frame_locals(true)
                .into_iter()
                .map(|name| (name.clone(), name)),
        );
    } else if let Some(pfx) = &ns_prefix {
        let target_ns = format!("::{}", &pfx[..pfx.len() - 2]);
        add_prefixed(&mut entries, &target_ns);
    } else {
        entries.extend(
            interp
                .global_var_order()
                .into_iter()
                .filter(|k| !k.contains("::") && var_listed_in(interp, k, "::", true))
                .map(|k| (k.to_string(), k.to_string())),
        );
    }
    let ordered_tails: Vec<&str> = if frame && !qualified {
        entries.iter().map(|(_, t)| t.as_str()).collect()
    } else {
        tcl_order(entries.iter().map(|(_, t)| t.as_str()))
    };
    let mut stored_of: FxHashedMap<&str, &str> =
        crate::interp::varmap::fx_map_with_cap(entries.len());
    for (stored, tail) in &entries {
        stored_of
            .entry(tail.as_str())
            .or_insert_with(|| stored.as_str());
    }
    let mut vars: Vec<Value> = Vec::new();
    let mut listed: FxHashedSet<String> = FxHashedSet::default();
    for tail in ordered_tails {
        let name = stored_of.get(tail).copied().unwrap_or(tail);
        let rel: &str = match &ns_prefix {
            Some(pfx) => match name.strip_prefix(pfx.as_str()) {
                Some(rest) if !rest.contains("::") => rest,
                None if !name.contains("::") => name,
                _ => continue,
            },
            None => tail,
        };
        if let Some(p) = match_pat {
            let hit = glob_match(p, rel)
                || (p.contains("::")
                    && (glob_match(p, name)
// perf-lint:expect(PERF012, reason = "name qualification construction — once per lookup")
                        || glob_match(p, &format!("::{}", name))));
            if !hit {
                continue;
            }
        }
        if table_ns.is_none()
            && ns_prefix.is_none()
            && !qualified
            && match_pat.is_none()
            && name.contains("::")
        {
            continue;
        }
        let rendered = if qualified || (name.contains("::") && ns_prefix.is_none()) {
            // perf-lint:expect(PERF012, reason = "name qualification construction — once per lookup")
            format!("::{}", name)
        } else {
            rel.to_string()
        };
        if listed.insert(rendered.clone()) {
            vars.push(Value::from_str(&rendered));
        }
    }
    Value::from_list(&vars)
}

fn info_consts(interp: &Interp, pattern: Option<&str>) -> Value {
    if let Some(p) = pattern.filter(|p| p.contains("::")) {
        let stripped = p.trim_start_matches(':');
        let (ns, simple) = match stripped.rfind("::") {
            Some(i) => (format!("::{}", &stripped[..i]), &stripped[i + 2..]),
            None => ("::".to_string(), stripped),
        };
        return strs_value(interp.const_names_in_table(&ns, simple));
    }
    let mut names: Vec<Value> = Vec::new();
    if let Some(frame) = interp.frames.last() {
        if let Some(consts) = &frame.consts {
            names.extend(consts.iter().map(|c| Value::from_str(c)));
        }
        for c in &frame.prelink_vars {
            if !names.iter().any(|n| n.as_str() == c.as_str()) && interp.is_const_marked(c) {
                names.push(Value::from_str(c));
            }
        }
    } else {
        names.extend(
            interp
                .current_namespace_const_names()
                .iter()
                .map(|c| Value::from_str(c)),
        );
    }
    if let Some(p) = pattern {
        names.retain(|n| crate::interp::glob_match(p, n.as_str()));
    }
    Value::from_list(&names)
}

fn info_level(interp: &Interp, args: &[Value]) -> Result<Value> {
    let depth = (interp
        .frames
        .iter()
        .filter(|f| !f.is_ns_frame && !f.level_transparent)
        .count()
        + interp.ns.ns_level0.len()) as i64;
    if args.len() == 2 {
        return Ok(Value::from_int(depth));
    }
    let raw = args[2].as_str();
    let n = expect_int(&args[2])?;
    if n == 0 {
        let frame_ns_depth = interp.frames.last().map(|f| f.ns_depth).unwrap_or(0);
        if interp.ns.ns_stack.len() > frame_ns_depth {
            if let Some(s) = interp.ns.ns_level0.last() {
                return Ok(Value::from_str(s));
            }
        }
        if let Some(f) = interp.frames.iter().rev().find(|f| !f.is_ns_frame) {
            return Ok(Value::from_str(&crate::interp::frame_level0(f)));
        }
    }
    let pos = if n > 0 { n } else { depth + n };
    check!(pos < 1 || pos > depth => ge(format!("bad level \"{raw}\"")));
    let mut entries: Vec<String> = Vec::with_capacity(depth as usize);
    let mut consumed = 0usize;
    for f in &interp.frames {
        if f.is_ns_frame {
            continue;
        }
        while consumed < f.ns_depth && consumed < interp.ns.ns_level0.len() {
            entries.push(interp.ns.ns_level0[consumed].clone());
            consumed += 1;
        }
        entries.push(crate::interp::frame_level0(f));
    }
    entries.extend(interp.ns.ns_level0[consumed..].iter().cloned());
    Ok(Value::from_str(&entries[(pos - 1) as usize]))
}

fn info_frame(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let top_level = interp.cmd_frames.len().max(1);
    if args.len() == 2 {
        return Ok(Value::from_int(top_level as i64));
    }
    let n = expect_int(&args[2])?;
    if n > top_level as i64 || n <= -(top_level as i64) {
        code_ret!(interp, &ec::lookup_level(&tcl_quote(args[2].as_str())) => ge(format!("bad level \"{}\"", args[2].as_str())));
    }
    let pos = (if n > 0 { n } else { top_level as i64 + n }) as usize;
    let Some(cf) = interp.cmd_frames.get(pos - 1) else {
        return Ok(Value::from_str("type precompiled"));
    };
    let kind = cf.kind;
    let (rel_line, cmd_rendered) = if let Some(val) = cf.saved_cmd_val.as_ref() {
        (1usize, tcl_quote(val.as_str()))
    } else if pos == top_level {
        let cmd_span = interp.cur_cmd_text;
        let src = interp.cur_source.clone();
        let start = (cmd_span.start as usize).min(src.len());
        let end = (cmd_span.end as usize).min(src.len());
        (
            interp.cur_cmd_line_abs.max(1),
            tcl_quote(src[start..end].trim()),
        )
    } else {
        let cmd = cf
            .saved_cmd_src
            .as_ref()
            .map(|src| {
                let a = (cf.saved_cmd_span.start as usize).min(src.len());
                let b = (cf.saved_cmd_span.end as usize).min(src.len());
                tcl_quote(src[a..b].trim())
            })
            .unwrap_or_default();
        (cf.saved_line.max(1), cmd)
    };
    let line = cf.base_line + rel_line.max(1) - 1;
    let type_str = match kind {
        CmdFrameKind::Source => "source",
        CmdFrameKind::Eval => "eval",
        CmdFrameKind::Proc => "proc",
    };
    let mut out = format!("type {type_str} line {line}");
    if kind == CmdFrameKind::Source {
        if let Some(f) = cf.file.as_deref() {
            let shown = if f.starts_with('/') {
                f.to_string()
            } else {
                std::env::current_dir().map_or_else(
                    |_| f.to_string(),
                    |cwd| format!("{}/{}", cwd.to_string_lossy(), f),
                )
            };
            out.push_str(&format!(" file {}", tcl_quote(&shown)));
        }
    }
    out.push_str(&format!(" cmd {cmd_rendered}"));
    let call_frame_id = cf.call_frame_id;
    let oo_keys = if pos == top_level {
        crate::interp::commands::oo::oo_frame_keys(interp)
    } else if pos >= 2 {
        interp
            .frames
            .iter()
            .rposition(|f| f.frame_id == call_frame_id)
            .and_then(|idx| crate::interp::commands::oo::oo_frame_keys_at(interp, idx))
    } else {
        None
    };
    if let Some(term) = cf.lambda_term.as_deref() {
        out.push_str(&format!(" lambda {}", tcl_quote(term)));
    } else if let Some(pn) = cf.proc_name.as_deref() {
        let in_define_body = !interp.oo.define_frame_depths.is_empty()
            && interp.oo.define_frame_depths.last() == Some(&interp.frames.len());
        if oo_keys.is_none() && !in_define_body {
            out.push_str(&format!(" proc {}", tcl_quote(pn)));
        }
    }
    if let Some((method, kind, owner)) = oo_keys {
        out.push_str(&format!(
            " method {} {} {}",
            tcl_quote(&method),
            kind,
            tcl_quote(&owner)
        ));
    }
    let vis = interp.visible_var_frame_ids();
    let top_vis = vis.len().saturating_sub(1);
    if let Some(c) = vis.iter().rposition(|&id| id == call_frame_id) {
        out.push_str(&format!(" level {}", top_vis - c));
    }
    Ok(Value::from_str(&out))
}

macro_rules! info_simple {
    ($interp:ident, $args:ident, $sub:expr;
        $($name:literal => ($cond:expr, $exp:expr, $cmd:expr, $usage:literal, $body:expr)),* $(,)?
    ) => {
        match $sub {
            $($name => {
                if $cond {
                    return Some(Err(wa($cmd, $exp, $args, $usage)));
                }
                Some($body)
            })*
            _ => return None,
        }
    };
}

fn info_simple(interp: &mut Interp, args: &[Value], sub: &str) -> Option<Result<Value>> {
    info_simple!(
        interp, args, sub;
        "cmdcount" => (args.len() != 2, 2, "info cmdcount", "", Ok(Value::from_int(interp.cmd_count as i64))),
        "commands" => (args.len() > 3, 1, "info commands", "?pattern?", list_commands(interp, opt_arg(args, 2))),
        "procs" => (args.len() > 3, 1, "info procs", "?pattern?", list_commands_in(interp, opt_arg(args, 2), false, false)),
        "exists" => (args.len() != 3, 2, "info exists", "varName", Ok(Value::from_bool(interp.exists_firing(args[2].as_str())))),
        "vars" => (args.len() > 3, 1, "info vars", "?pattern?", Ok(info_vars(interp, opt_arg(args, 2)))),
        "sharedlibextension" => (args.len() != 2, 2, "info sharedlibextension", "", Ok(Value::from_str(".so"))),
        "level" => (args.len() > 3, 1, "info level", "?number?", info_level(interp, args)),
        "complete" => (args.len() != 3, 2, "info complete", "command", Ok(Value::from_bool(interp.is_complete_script(args[2].as_str())))),
        "version" => (false, 0, "", "", Ok(Value::from_str("9.1"))),
        "patchlevel" => (args.len() != 2, 2, "info patchlevel", "", get_var_err(interp, "::tcl_patchLevel", nf("can't read \"tcl_patchLevel\": no such variable"))),
        "locals" => (args.len() > 3, 1, "info locals", "?pattern?", Ok(value_list_filtered(interp.list_frame_locals(false), opt_arg(args, 2), false))),
        "channels" => (false, 0, "", "", Ok(value_list_filtered(interp.channels.channel_names(), opt_arg(args, 2), true))),
        "library" => (args.len() != 2, 2, "info library", "", get_var_err(interp, "::tcl_library", ge("no library has been specified for Tcl"))),
        "aliases" => (false, 0, "", "", Ok(value_list_filtered(interp.aliases.keys(), None, true))),
        "references" => (false, 0, "", "", Ok(value_list_filtered(interp.references.keys(), None, true))),
        "tainted" => (false, 0, "", "", Ok(value_list_filtered(interp.tainted_vars.keys(), opt_arg(args, 2), true))),
        "frame" => (args.len() > 3, 3, "info frame", "?number?", info_frame(interp, args)),
    )
}

pub fn cmd_info(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    check!(args.len() < 2 => Error::wrong_args("info", 2, args.len()));

    let subcmd = resolve_info_subcmd(args[1].as_str())?;
    if let Some(r) = info_simple(interp, args, subcmd.as_str()) {
        return r;
    }
    match subcmd.as_str() {
        // `info errorstack ?interp?`（9.1 TIP 482）：当前/子解释器最近
        // 一次错误的内核错误栈，形与 -errorstack 选项同源。
        "errorstack" => {
            need!(max args, 3, 2, "info errorstack", "?interp?");
            let Some(name) = opt_arg(args, 2).filter(|s| !s.is_empty()) else {
                return Ok(Value::from_str(&interp.error_stack_render()));
            };
            let Some(Some(child)) = interp.sub.child_interps.get(name) else {
                code_ret!(interp, &ec::lookup_interp(name) => nf(format!("could not find interpreter \"{name}\"")));
            };
            Ok(Value::from_str(&child.error_stack_render()))
        }
        "globals" => {
            need!(max args, 3, 1, "info globals", "?pattern?");
            let match_pat = opt_arg(args, 2).map(|p| p.trim_start_matches(':'));
            let names: Vec<&str> = interp
                .global_var_order()
                .into_iter()
                .filter(|name| !name.contains("::") && var_listed_in(interp, name, "::", false))
                .collect();
            Ok(value_list_filtered(
                tcl_order(names.iter().copied()),
                match_pat,
                false,
            ))
        }
        "body" => {
            need!(args, 3, 3, "info body", "procname");
            let name = args[2].as_str();
            // X12（tclsh 律：proc 解析触发 auto-load，2026-12-07）：命
            // 令不存在时先按 **尾名** auto_load（tclIndex 键 = 定义裸
            // 名——tcltest.tcl 的 `auto_load ::parray; info body
            // ::parray` 链：限定名直查 auto_index 必空、tclsh 的 C 级
            // 命令解析 auto-load 于此触发）。静默失败可容忍（查无此
            // 名照旧报 isn't a procedure）。
            if !interp.cmd.is_live(name) {
                let bare = name.rsplit("::").next().unwrap_or(name);
                let _ =
                    interp.dispatch_values(&[Value::from_str("auto_load"), Value::from_str(bare)]);
            }
            let Some(key) = resolve_proc_key(interp, name) else {
                return Err(not_proc(name));
            };
            let def = interp.cmd.proc_get(&key).expect("proc 键在席");
            let rendered = if def.body_braced {
                super::proc::cook_body_value(&def.body)
            } else {
                def.body.to_string()
            };
            Ok(Value::from_str(&rendered))
        }
        "args" => {
            need!(args, 3, 2, "info args", "procname");
            let name = args[2].as_str();
            let Some(key) = resolve_proc_key(interp, name) else {
                return Err(not_proc(name));
            };
            let proc_def = interp.cmd.proc_get(&key).expect("proc 键在席");
            Ok(strs_value(proc_def.params.iter().map(|(n, _)| n.as_str())))
        }
        "default" => {
            need!(args, 5, 3, "info default", "procname arg varname");
            let name = args[2].as_str();
            let Some(key) = resolve_proc_key(interp, name) else {
                code_ret!(interp, &ec::lookup_procedure(name) => not_proc(name));
            };
            let pname = args[3].as_str();
            let param = interp
                .cmd
                .proc_get(&key)
                .expect("proc 键在席")
                .params
                .iter()
                .find(|(n, _)| n.as_str() == pname)
                .map(|(_, d)| d.clone());
            let Some(param) = param else {
                code_ret!(interp, &ec::lookup_argument(pname) => ge(format!(
                    "procedure \"{}\" doesn't have an argument \"{}\"",
                    name, pname
                )));
            };
            interp.set_var(
                args[4].as_str(),
                Value::from_str(param.as_deref().unwrap_or("")),
            )?;
            Ok(Value::from_bool(param.is_some()))
        }
        // `info loaded ?interp? ?prefix?`（9.1；oracle 钉形）：rtcl 无
        // load 面 → 当前 interp 恒空表；非空 interp 名不存在则
        // `could not find interpreter "X"`（interp children 同源校验）。
        "loaded" => {
            need!(max args, 4, 2, "info loaded", "?interp? ?prefix?");
            if let Some(name) = opt_arg(args, 2).filter(|n| !n.is_empty()) {
                check!(interp.sub.child_interps.contains_key(name) => nf(format!("could not find interpreter \"{name}\"")));
            }
            Ok(Value::from_list(&[]))
        }
        // `info sharedlibextension` — tclCmdMZ.c: .so/.dll 后缀（oracle
        // = ".so" on unix）。rtcl 无 load 面 → 静态字面同形。
        "functions" => {
            need!(max args, 3, 1, "info functions", "?pattern?");
            let pat = opt_arg(args, 2).unwrap_or("*");
            let mut seen: FxHashedSet<String> = FxHashedSet::default();
            let mut names: Vec<Value> = Vec::new();
            for prefix in ["::tcl::mathfunc::", "tcl::mathfunc::"] {
                let query = format!("{prefix}{pat}");
                for v in list_commands_in(interp, Some(&query), true, true)?
                    .as_list_strict()
                    .unwrap_or_default()
                {
                    let tail = v.as_str().rsplit("::").next().unwrap_or("").to_string();
                    if seen.insert(tail.clone()) {
                        names.push(Value::from_str(&tail));
                    }
                }
            }
            Ok(Value::from_list(&names))
        }
        "tclversion" => {
            if args.len() != 2 {
                return Err(Error::wrong_args_msg(
                    "wrong # args: should be \"info tclversion\"",
                ));
            }
            // Reads the global variable like tclsh (after `unset tcl_version`:
            // `can't read "tcl_version": no such variable`, `info-18.3`).
            get_var_err(
                interp,
                "::tcl_version",
                nf("can't read \"tcl_version\": no such variable"),
            )
        }
        "coroutine" => {
            // oracle：当前协程名（coroutine 体内），否则空串（info
            // coroutine 无协程语境 → ""——io-44.7 等协程面依赖）。
            // tclsh InfoCoroutineCmd 读协程的**注册命令**名：resume
            // 命令已被 rename 删除（coroutine-3.5：`rename [info
            // coroutine] {}` 后体内再调 info coroutine）→ 名随命令
            // 消失 → ""。注册键 = 限定名或剥 :: 裸名（cmd_coroutine
            // 的 resume_name 双形）——两形皆不在册即已删除。
            need!(max args, 2, 1, "info coroutine", "");
            let name = interp
                .coro
                .coro_ctx
                .as_ref()
                .map(|c| c.name.as_str())
                .filter(|n| {
                    interp.command_exists(n) || interp.command_exists(n.trim_start_matches("::"))
                })
                .unwrap_or("");
            Ok(Value::from_str(name))
        }
        #[cfg(feature = "std")]
        "script" => {
            need!(max args, 3, 2, "info script", "?filename?");
            if args.len() == 3 {
                interp.script_name = args[2].as_str().to_string();
            }
            Ok(Value::from_str(interp.script_name()))
        }
        #[cfg(feature = "std")]
        // info constant varName — 9.1 (tclInfo.c InfoConstantCmd): 1 when
        // the name is const-marked in the reading scope.  A missing
        // variable reads 0 (pinned: `info constant foo` -> 0).
        "constant" => {
            if args.len() != 3 {
                code_ret!(interp, ec::TCL_WRONGARGS => wa("info", 2, args, "constant varName"));
            }
            Ok(Value::from_bool(interp.is_const_marked(args[2].as_str())))
        }
        // info consts ?pattern? — the const-marked names visible in the
        // current scope (frame marks first, then the global set), in
        // hash-table replay order.
        "consts" => {
            if args.len() > 3 {
                code_ret!(interp, ec::TCL_WRONGARGS => wa("info", 2, args, "consts ?pattern?"));
            }
            Ok(info_consts(interp, opt_arg(args, 2)))
        }
        // info cmdtype commandName — 9.0 (tclInfo.c InfoCmdTypeCmd):
        // proc | alias | ensemble | object | native。X5 单源化
        //（2026-12-07）：解析 = resolve_command_common（与命令分发
        // 同一律，::if 等归一形随之），标签 = facet 映射（对象命令
        // = `object`——oracle `info cmdtype ::oo::class/C/ObjN` 钉形；
        // ensemble 族 namespace/string 同批归位）。
        "cmdtype" => {
            check!(
                interp.sub.is_safe,
                tcl_err("not allowed to invoke subcommand cmdtype of info")
            );
            if args.len() != 3 {
                code_ret!(interp, ec::TCL_WRONGARGS => wa("info", 2, args, "cmdtype commandName"));
            }
            let name = args[2].as_str();
            match crate::interp::cmd_table::CommandTable::resolve_cmd_type(interp, name) {
                Some(kind) => Ok(Value::from_str(kind)),
                None => Err(coded(
                    interp,
                    ec::TCL_LOOKUP_COMMAND,
                    tcl_err(format!("unknown command \"{}\"", name)),
                )),
            }
        }
        "hostname" => {
            // tclCmdAH.c Tcl_HostnameCmd：objc>1 → WrongNumArgs NULL
            // （should be "info hostname"，f2/X15 普查钉形）。
            need!(args, 2, 2, "info hostname", "");
            #[cfg(feature = "std")]
            {
                let name = hostname_get();
                Ok(Value::from_str(&name))
            }
            #[cfg(not(feature = "std"))]
            Ok(Value::from_str("localhost"))
        }
        "nameofexecutable" => {
            need!(args, 2, 2, "info nameofexecutable", "");
            #[cfg(feature = "std")]
            {
                let exe = std::env::current_exe()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_default();
                Ok(Value::from_str(&exe))
            }
            #[cfg(not(feature = "std"))]
            Ok(Value::from_str(""))
        }
        "returncodes" => {
            const NAMES: [&str; 5] = ["ok", "error", "return", "break", "continue"];
            let name = if args.len() == 3 {
                usize::try_from(args[2].as_int().unwrap_or(-1))
                    .ok()
                    .and_then(|i| NAMES.get(i).copied())
                    .unwrap_or("unknown")
            } else {
                "ok error return break continue"
            };
            Ok(Value::from_str(name))
        }
        "alias" => {
            check!(args.len() != 3 => Error::wrong_args("info alias", 3, args.len()));
            let name = args[2].as_str();
            let Some(info) = interp.aliases.get(name) else {
                return Err(nf(format!("\"{}\" is not an alias", name)));
            };
            let mut parts = vec![Value::from_str(&info.target)];
            parts.extend(info.prefix_args.iter().map(|a| Value::from_str(a)));
            Ok(Value::from_list(&parts))
        }
        "usage" => {
            check!(args.len() != 3 => Error::wrong_args("info usage", 3, args.len()));
            let name = args[2].as_str();
            let usage = interp
                .command_usage(name)
                .ok_or_else(|| nf(format!("invalid command name \"{name}\"")))?;
            Ok(Value::from_str(&if usage.is_empty() {
                name.to_string()
            } else {
                format!("{name} {usage}")
            }))
        }
        "help" => {
            check!(args.len() != 3 => Error::wrong_args("info help", 3, args.len()));
            let name = args[2].as_str();
            let help = interp
                .command_help(name)
                .ok_or_else(|| nf(format!("invalid command name \"{name}\"")))?;
            let text = if help.is_empty() {
                format!("No help available for command \"{name}\"")
            } else {
                help
            };
            Ok(Value::from_str(&text))
        }
        "stacktrace" => {
            // info stacktrace — reuse the stacktrace command logic
            // perf-lint:expect(PERF012, reason = "introspection report builder (info command, once per invocation)")
            let entries: Vec<Value> = (0..interp.frames.len())
                .rev()
                .flat_map(|i| {
                    [
                        Value::from_str(&format!("frame{i}")),
                        Value::from_str(""),
                        Value::from_int(0),
                    ]
                })
                .collect();
            Ok(Value::from_list(&entries))
        }
        "statics" => {
            // info statics procName — list static variables as {name value ...}
            check!(args.len() != 3 => Error::wrong_args("info statics", 3, args.len()));
            let name = args[2].as_str();
            let key = resolve_proc_key(interp, name).ok_or_else(|| not_proc(name))?;
            let proc_def = interp.cmd.proc_get(&key).expect("proc 键在席");
            let mut entries: Vec<Value> = Vec::new();
            let mut keys: Vec<&String> = proc_def.statics.keys().collect();
            keys.sort();
            for k in keys {
                entries.extend([Value::from_str(k), proc_def.statics[k].clone()]);
            }
            Ok(Value::from_list(&entries))
        }
        "source" => {
            // info source cmdName — return definition source location
            check!(args.len() != 3 => Error::wrong_args("info source", 3, args.len()));
            let name = args[2].as_str();
            check!(!(interp.cmd.proc_contains(name) || interp.cmd.builtin_contains(name)) => nf(format!("invalid command name \"{name}\"")));
            // Source tracking will be enhanced when proc records file/line
            Ok(Value::from_str(""))
        }
        _ => Err(iv(format!("unknown info subcommand: {}", subcmd))),
    }
}

pub fn cmd_subst(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    need!(min args, 2, 2, "subst", "?-backslashes? ?-commands? ?-variables? ?-nobackslashes? ?-nocommands? ?-novariables? string");
    const SUBST_OPTIONS: [&str; 6] = [
        "-backslashes",
        "-commands",
        "-variables",
        "-nobackslashes",
        "-nocommands",
        "-novariables",
    ];
    let mut flags = [false; 6];
    for a in &args[1..args.len() - 1] {
        let word = a.as_str();
        let which = match super::compat::prefix_hit(&SUBST_OPTIONS, word) {
            (Some(one), _) => SUBST_OPTIONS.iter().position(|o| *o == one).unwrap(),
            (None, count) => {
                set_error_code(interp, &ec::lookup_index_option(&word));
                let kind = if count > 1 { "ambiguous" } else { "bad" };
                return Err(tcl_err(format!(
                    "{kind} option \"{word}\": must be {}",
                    super::compat::render_choices(&SUBST_OPTIONS)
                )));
            }
        };
        flags[which] = true;
    }
    if flags[..3].iter().any(|&b| b) {
        if flags[3..].iter().any(|&b| b) {
            return Err(tcl_err("cannot combine positive and negative options"));
        }
        for k in 0..3 {
            flags[k + 3] = !flags[k];
        }
    }
    let (nobackslashes, nocommands, novariables) = (flags[3], flags[4], flags[5]);
    let template_idx = args.len() - 1;
    let template_val = &args[template_idx];
    let template = template_val.as_str();
    let (subst_kind, subst_file, subst_base) =
        interp.resolve_script_provenance(template_idx, template_val, args.len());
    let subst_cl = template_val.cl_locs();
    let chars: Vec<char> = template.chars().collect();
    let mut char_bytes: Vec<usize> = Vec::with_capacity(chars.len() + 1);
    let mut boff = 0usize;
    for &c in &chars {
        char_bytes.push(boff);
        boff += c.len_utf8();
    }
    char_bytes.push(boff);
    let loc_ctx = SubstLocCtx {
        template,
        char_bytes: &char_bytes,
        cl: subst_cl.as_deref(),
        kind: subst_kind,
        file: subst_file,
        base_line: subst_base,
    };
    let resumed = crate::interp::commands::coro::take_rust_loop_resume(
        interp,
        |k| matches!(k, crate::interp::commands::coro::RustLoopKind::Subst(_)),
        args,
    );
    let (mut frames, pending_feed) = match resumed {
        Some(rr) => match rr.kind {
            crate::interp::commands::coro::RustLoopKind::Subst(state) => {
                (state.frames, Some(rr.feed))
            }
            _ => unreachable!("predicate matched"),
        },
        None => (
            vec![SubstFrame {
                ci: 0,
                buf: String::new(),
                kind: FrameKind::Top,
            }],
            None,
        ),
    };
    let mut runner = SubstRunner {
        chars: &chars,
        loc_ctx: &loc_ctx,
        nobackslashes,
        novariables,
        nocommands,
        frames: std::mem::take(&mut frames),
        pending_feed,
    };
    runner.run(interp, args)
}

/// Decode one backslash escape in a subst template（解码单源 =
/// `rtcl_parser::decode_backslash_chars`，tclParse.c 同一规则）。
/// `ci` 指向反斜杠**之后**的字符，推进到转义之后。
fn subst_escape(chars: &[char], ci: &mut usize) -> String {
    let (ch, used) = rtcl_parser::decode_backslash_chars(&chars[*ci..]);
    *ci += used;
    ch.to_string()
}

/// What a bracketed script did for the surrounding subst.
enum SubstOutcome {
    /// Ran through the closing `]` — the accumulated output.
    Done(String),
    /// An inner `return` — its value is the substitution result.
    Returned(String),
    Break,
    Continue,
}

/// TIP #280 source/continuation-line context for `cmd_subst`.
struct SubstLocCtx<'a> {
    template: &'a str,
    char_bytes: &'a [usize],
    cl: Option<&'a [u32]>,
    kind: CmdFrameKind,
    file: Option<std::rc::Rc<str>>,
    base_line: usize,
}

/// Resumable state for a `subst` invocation suspended inside a bracketed
/// command substitution.  Tcl implements subst with NRE callbacks; here
/// the template/index/bracket scan loops are explicit frames so a
/// suspended bracket eval can be replayed and fed its completion value.
#[derive(Debug)]
pub(crate) struct SubstResume {
    frames: Vec<SubstFrame>,
}

#[derive(Debug)]
struct SubstFrame {
    ci: usize,
    buf: String,
    kind: FrameKind,
}

#[derive(Debug)]
enum FrameKind {
    Top,
    Index {
        var_name: String,
        idx_close: usize,
        skip_read: bool,
    },
    Bracket {
        open: usize,
        close_pending: bool,
    },
}

enum SubstStep {
    Eval {
        cmd: String,
        seg_start: usize,
        seg_end: usize,
    },
    Done(Value),
}

struct SubstRunner<'a> {
    chars: &'a [char],
    loc_ctx: &'a SubstLocCtx<'a>,
    nobackslashes: bool,
    novariables: bool,
    nocommands: bool,
    frames: Vec<SubstFrame>,
    pending_feed: Option<Value>,
}

impl<'a> SubstRunner<'a> {
    fn top_append(&mut self, ci: usize, text: &str) {
        let top = &mut self.frames[0];
        top.ci = ci;
        top.buf.push_str(text);
    }

    fn index_append(&mut self, ci: usize, text: &str) {
        let f = self.frames.last_mut().expect("index frame");
        f.ci = ci;
        f.buf.push_str(text);
    }

    fn push_bracket(&mut self, ci: usize) {
        self.frames.push(SubstFrame {
            ci: ci + 1,
            buf: String::new(),
            kind: FrameKind::Bracket {
                open: ci,
                close_pending: false,
            },
        });
    }

    fn skip_bracket_tail(&mut self) -> Result<()> {
        let chars = self.chars;
        let nobackslashes = self.nobackslashes;
        let Some(f) = self.frames.last_mut() else {
            return Ok(());
        };
        let FrameKind::Bracket { close_pending, .. } = &mut f.kind else {
            return Ok(());
        };
        if *close_pending {
            return Ok(());
        }
        check_bracket_tail(chars, &mut f.ci, nobackslashes)
    }

    /// Drop the index frame an aborted bracket was subscripting and move
    /// the template cursor past the `]`.
    fn skip_index_rest(&mut self, bci: usize) {
        let nci = if bci < self.chars.len() { bci + 1 } else { bci };
        let f = self.frames.last_mut().expect("index frame");
        f.ci = bci;
        if let FrameKind::Index { skip_read, .. } = &mut f.kind {
            *skip_read = true;
        }
        self.frames.pop();
        self.frames[0].ci = nci;
    }

    /// Finish the current bracket frame as `Done`.
    fn finish_open_bracket(&mut self, interp: &mut Interp) -> Result<Option<Value>> {
        let done = std::mem::take(&mut self.frames.last_mut().expect("bracket frame").buf);
        self.finish_bracket(SubstOutcome::Done(done), interp)
    }

    fn finish_bracket(
        &mut self,
        outcome: SubstOutcome,
        _interp: &mut Interp,
    ) -> Result<Option<Value>> {
        let bframe = self.frames.pop().expect("bracket frame below eval");
        let FrameKind::Bracket { .. } = bframe.kind else {
            panic!("eval frame is not a bracket");
        };
        let bci = bframe.ci;
        if matches!(
            self.frames.last().map(|f| &f.kind),
            Some(FrameKind::Index { .. })
        ) {
            match outcome {
                SubstOutcome::Done(s) => {
                    self.index_append(bci, &s);
                    return Ok(None);
                }
                SubstOutcome::Returned(s) => {
                    self.frames[0].buf.push_str(&s);
                    self.skip_index_rest(bci);
                    return Ok(None);
                }
                SubstOutcome::Break => {
                    return Ok(Some(Value::from_string_fresh(self.frames[0].buf.clone())));
                }
                SubstOutcome::Continue => {
                    self.skip_index_rest(bci);
                    return Ok(None);
                }
            }
        }
        let top = self.frames.last_mut().expect("top frame");
        if !matches!(top.kind, FrameKind::Top) {
            unreachable!("template top frame below bracket");
        }
        top.ci = bci;
        match outcome {
            SubstOutcome::Done(s) | SubstOutcome::Returned(s) => {
                top.buf.push_str(&s);
                Ok(None)
            }
            SubstOutcome::Break => Ok(Some(Value::from_string_fresh(top.buf.clone()))),
            SubstOutcome::Continue => Ok(None),
        }
    }

    fn finish_index(&mut self, interp: &mut Interp, ci: usize) -> Result<()> {
        let idx_frame = self.frames.pop().expect("index frame");
        let FrameKind::Index {
            var_name,
            skip_read,
            ..
        } = idx_frame.kind
        else {
            panic!("expected index frame");
        };
        let nci = if ci < self.chars.len() { ci + 1 } else { ci };
        if !skip_read {
            let full = format!("{}({})", var_name, idx_frame.buf);
            let val = interp.get_var(&full)?;
            self.frames[0].buf.push_str(val.as_str());
        }
        self.frames[0].ci = nci;
        Ok(())
    }

    fn run(&mut self, interp: &mut Interp, args: &[Value]) -> Result<Value> {
        loop {
            match self.step(interp)? {
                SubstStep::Done(v) => return Ok(v),
                SubstStep::Eval {
                    cmd,
                    seg_start,
                    seg_end,
                } => {
                    let b_start = self.loc_ctx.char_bytes[seg_start];
                    let b_end = self.loc_ctx.char_bytes[seg_end];
                    let delta =
                        count_lines_with_cl(self.loc_ctx.template, self.loc_ctx.cl, 0, b_start);
                    let seg_cl_vec = slice_cl(self.loc_ctx.cl, b_start as u32, b_end as u32);
                    let seg_cl = (!seg_cl_vec.is_empty()).then(|| std::rc::Rc::from(seg_cl_vec));
                    let eval_res = interp.eval_site_script_prov(
                        super::super::eval_site::EvalSite::SubstSegment,
                        &cmd,
                        seg_cl,
                        self.loc_ctx.kind,
                        self.loc_ctx.file.clone(),
                        self.loc_ctx.base_line + delta,
                    );
                    match eval_res {
                        Ok(v) => self.pending_feed = Some(v),
                        Err(Error::ControlFlow {
                            kind: crate::error::ControlFlow::Return,
                            ref value,
                            ..
                        }) => {
                            let vtext = value
                                .as_ref()
                                .map_or_else(String::new, |v| v.as_str().to_string());
                            self.skip_bracket_tail()?;
                            if let Some(v) =
                                self.finish_bracket(SubstOutcome::Returned(vtext), interp)?
                            {
                                return Ok(v);
                            }
                        }
                        Err(Error::ControlFlow {
                            kind: crate::error::ControlFlow::Break,
                            ..
                        }) => {
                            if let Some(v) = self.finish_bracket(SubstOutcome::Break, interp)? {
                                return Ok(v);
                            }
                        }
                        Err(Error::ControlFlow {
                            kind: crate::error::ControlFlow::Continue,
                            ..
                        }) => {
                            self.skip_bracket_tail()?;
                            if let Some(v) = self.finish_bracket(SubstOutcome::Continue, interp)? {
                                return Ok(v);
                            }
                        }
                        Err(e) if e.is_suspend() => {
                            let frames = std::mem::take(&mut self.frames);
                            crate::interp::commands::coro::arm_rust_loop_resume(
                                interp,
                                crate::interp::commands::coro::RustLoopKind::Subst(Box::new(
                                    SubstResume { frames },
                                )),
                                args,
                            );
                            return Err(e);
                        }
                        Err(e) => return Err(e),
                    }
                }
            }
        }
    }

    fn step(&mut self, interp: &mut Interp) -> Result<SubstStep> {
        loop {
            if let Some(v) = self.pending_feed.take() {
                let close = {
                    let f = self.frames.last_mut().expect("bracket frame");
                    let FrameKind::Bracket { close_pending, .. } = &mut f.kind else {
                        unreachable!("pending eval result without bracket frame");
                    };
                    let close = *close_pending;
                    f.buf.clear();
                    f.buf.push_str(v.as_str());
                    close
                };
                if close {
                    if let Some(v) = self.finish_open_bracket(interp)? {
                        return Ok(SubstStep::Done(v));
                    }
                }
            }
            if matches!(self.frames.last().map(|f| &f.kind), Some(FrameKind::Top)) {
                let ci = self.frames[0].ci;
                if ci >= self.chars.len() {
                    let result = self.frames.pop().expect("top frame").buf;
                    return Ok(SubstStep::Done(Value::from_string_fresh(result)));
                }
                let ch = self.chars[ci];
                match ch {
                    '\\' if !self.nobackslashes && ci + 1 < self.chars.len() => {
                        let mut nci = ci + 1;
                        let esc = subst_escape(self.chars, &mut nci);
                        self.top_append(nci, &esc);
                    }
                    '$' if !self.novariables && ci + 1 < self.chars.len() => {
                        let mut nci = ci + 1;
                        if self.chars[nci] == '{' {
                            let open = nci;
                            let after = rtcl_parser::rd::scan::skip_braced(
                                self.chars,
                                open,
                                "missing close-brace for variable name",
                            )
                            .map_err(|f| Error::Msg(f.message.to_string()))?;
                            let var_name: String = self.chars[open + 1..after - 1].iter().collect();
                            let val = interp.get_var(&var_name)?;
                            self.top_append(after, val.as_str());
                            continue;
                        }
                        let var_name = scan_var_name(self.chars, &mut nci);
                        if nci < self.chars.len() && self.chars[nci] == '(' {
                            let idx_close =
                                match rtcl_parser::rd::scan::skip_var_index(self.chars, nci, 0) {
                                    Ok(after) => after - 1,
                                    Err(f) => return Err(Error::Msg(f.message.to_string())),
                                };
                            self.frames[0].ci = nci;
                            self.frames.push(SubstFrame {
                                ci: nci + 1,
                                buf: String::new(),
                                kind: FrameKind::Index {
                                    var_name,
                                    idx_close,
                                    skip_read: false,
                                },
                            });
                        } else if var_name.is_empty() {
                            self.top_append(nci, "$");
                        } else {
                            let val = interp.get_var(&var_name)?;
                            self.top_append(nci, val.as_str());
                        }
                    }
                    '[' if !self.nocommands => {
                        self.frames[0].ci += 1;
                        self.push_bracket(ci);
                    }
                    _ => {
                        let top = &mut self.frames[0];
                        top.ci += 1;
                        top.buf.push(ch);
                    }
                }
                continue;
            }
            if matches!(
                self.frames.last().map(|f| &f.kind),
                Some(FrameKind::Index { .. })
            ) {
                let (ci, idx_close) = {
                    let f = self.frames.last().expect("index frame");
                    match &f.kind {
                        FrameKind::Index { idx_close, .. } => (f.ci, *idx_close),
                        _ => unreachable!(),
                    }
                };
                if ci >= idx_close {
                    self.finish_index(interp, ci)?;
                    continue;
                }
                let ch = self.chars[ci];
                match ch {
                    '[' => {
                        self.frames.last_mut().expect("index frame").ci += 1;
                        self.push_bracket(ci);
                    }
                    '$' if !self.novariables && ci + 1 < idx_close => {
                        let mut nci = ci + 1;
                        let inner_name = scan_var_name(self.chars, &mut nci);
                        if inner_name.is_empty() {
                            self.index_append(nci, "$");
                        } else {
                            let iv = interp.get_var(&inner_name)?;
                            self.index_append(nci, iv.as_str());
                        }
                    }
                    '\\' if !self.nobackslashes && ci + 1 < self.chars.len() => {
                        let mut nci = ci + 1;
                        let esc = subst_escape(self.chars, &mut nci);
                        self.index_append(nci, &esc);
                    }
                    c => {
                        let f = self.frames.last_mut().expect("index frame");
                        f.ci += 1;
                        f.buf.push(c);
                    }
                }
                continue;
            }
            let (open, ci) = {
                let f = self.frames.last().expect("bracket frame");
                match &f.kind {
                    FrameKind::Bracket { open, .. } => (*open, f.ci),
                    _ => unreachable!(),
                }
            };
            let seg_start = ci;
            let cmd_end = rtcl_parser::rd::scan::skip_command(self.chars, ci, open, 0)
                .map_err(|f| Error::Msg(f.message.to_string()))?;
            let (seg_end, close) = match cmd_end {
                rtcl_parser::rd::scan::CmdEnd::Separator(j) => (j, false),
                rtcl_parser::rd::scan::CmdEnd::Close(j) => (j, true),
            };
            let cmd: String = self.chars[seg_start..seg_end].iter().collect();
            {
                let f = self.frames.last_mut().expect("bracket frame");
                f.ci = seg_end + 1;
                if let FrameKind::Bracket { close_pending, .. } = &mut f.kind {
                    *close_pending = close;
                }
            }
            if !cmd.trim().is_empty() {
                return Ok(SubstStep::Eval {
                    cmd,
                    seg_start,
                    seg_end,
                });
            }
            if close {
                if let Some(v) = self.finish_open_bracket(interp)? {
                    return Ok(SubstStep::Done(v));
                }
            }
        }
    }
}

/// Consume the remainder of a bracketed script after `return` or
/// `continue` aborts it — not evaluated, but it must still parse
/// (`set a {}""` surfaces "extra characters after close-brace",
/// subst-8.7).
fn check_bracket_tail(chars: &[char], ci: &mut usize, _nobackslashes: bool) -> Result<()> {
    // 走完同一命令序列直至 `]`（律 = rd::scan::skip_command，G1 1.4），
    // 剩余文本不评估但必须可解析（subst-8.7：`set a {}""` 的
    // extra characters after close-brace）——保留对聚合文本的完整
    // parse 复核.
    let bracket_open = ci.wrapping_sub(1).min(chars.len());
    let start = *ci;
    loop {
        match rtcl_parser::rd::scan::skip_command(chars, *ci, bracket_open, 0) {
            Ok(rtcl_parser::rd::scan::CmdEnd::Separator(j)) => *ci = j + 1,
            Ok(rtcl_parser::rd::scan::CmdEnd::Close(j)) => {
                let rest: String = chars[start..j].iter().collect();
                *ci = j + 1;
                if let Err(pe) = rtcl_parser::parse(rest.trim_end()) {
                    return Err(Error::Msg(pe.message));
                }
                return Ok(());
            }
            Err(f) => return Err(Error::Msg(f.message.to_string())),
        }
    }
}

/// `$name`, `${any text}`, `$::ns::name` — returns the variable name;
/// an empty result leaves the `$` literal.  Name characters follow the
/// parser's rule: ASCII alphanumerics, `_`, and non-ASCII letters
/// (symbols like `→` never join).  The array index is handled by the
/// caller since it needs command substitution.
fn scan_var_name(chars: &[char], ci: &mut usize) -> String {
    let mut name = String::new();
    if chars[*ci] == '{' {
        // braced 变量名 = rd::scan::skip_braced（G1 1.4 单一规则源：
        // tclVar.c Tcl_ParseVarName 的深度配对 + 反斜杠跳字——oracle
        // 钉形 ${a{b}c} 名 = a{b}c）；EOF 保留部分名.
        let open = *ci;
        match rtcl_parser::rd::scan::skip_braced(
            chars,
            open,
            "missing close-brace for variable name",
        ) {
            Ok(after) => {
                name = chars[open + 1..after - 1].iter().collect();
                *ci = after;
            }
            Err(_) => {
                name = chars[open + 1..].iter().collect();
                *ci = chars.len();
            }
        }
        return name;
    }
    while *ci < chars.len() {
        let c = chars[*ci];
        if c == ':' && *ci + 1 < chars.len() && chars[*ci + 1] == ':' {
            name.push_str("::");
            *ci += 2;
        } else if c.is_ascii_alphanumeric() || c == '_' || c.is_alphabetic() {
            name.push(c);
            *ci += 1;
        } else {
            break;
        }
    }
    name
}

/// Append `args[2..]` to a plain-string cell in place; `None` when the
/// cell is not a modifiable plain string (caller rebuilds).
#[inline]
fn append_in_place(cell: &mut Value, args: &[Value]) -> Option<Value> {
    for arg in &args[2..] {
        if !cell.append_str_in_place(arg.as_str()) {
            return None;
        }
    }
    // append 把主体转成 string 型（tclStringObj.c AppendUnicode 位，
    // pin7 appendSubj oracle 钉形——rep 纯度面）。
    cell.mark_string_type();
    Some(cell.clone())
}

pub fn cmd_append(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    check!(args.len() < 2 => Error::wrong_args("append", 2, args.len()));
    let var_name = args[1].as_str();
    // tclsh: `append var` with no values is a pure read — a missing
    // variable errors instead of being created.
    if args.len() == 2 {
        return interp.get_var(var_name).cloned();
    }
    // Fast path: an ordinary local or global with no trace on it, already
    // holding a plain string — append to its own buffer (tclsh appends
    // to the variable's object).  The buffer grows, so a loop of appends
    // is linear; rebuilding the string took two copies of the whole
    // thing on every call.  Everything else takes the path below: the
    // variable's creation and its errors, other representations (an
    // integer, a list), links, arrays, and traced variables, whose write
    // traces `set_var` fires.
    // D1 步骤 1：with_var_slot（全局臂双写 arena + 镜像重放——闭包
    // 逐 arg 追加、对 args 纯读，重放确定性成立）。
    if let Some(v) = interp.with_var_slot_any(var_name, |slot| append_in_place(slot, args)) {
        return Ok(v);
    }
    // A value that is not a plain string: what was appended so far
    // is nothing (the first non-string value stopped the loop before
    // any change), and the rebuild below reads it as it is.
    // T7 vars: element fast path — an existing element whose flat key is
    // the name as spelled (frame array-local, or a global array at "::"),
    // no traces, holding a plain string: append to the cell's own buffer
    // (the same rationale as the scalar path above; var_slot_fast skips
    // element names outright).  Creation, non-string cells, links and
    // namespaces take the generic rebuild below — same reads, same
    // errors, same trace firing (none when no traces are registered).
    if let Some((array_name, elem_index)) = util::split_array_ref(var_name) {
        // C1：基名带链接（含死链）→ 回通用重建（链接改写解析落点）。
        if !util::has_ns_sep(var_name)
            && interp.trace.n_trace_hosts == 0
            && interp.var_arena.root().link_of(array_name).is_none()
        {
            let array_sym = interp.syms.borrow().lookup(array_name);
            let slot = if let Some(frame) = interp.var_frame_mut() {
                // D1 步骤 3：宿主单探测（vt 位 + 子表格——T7 快径两跳；
                // 改格 ⟺ Some——rep 前置拒绝都在改格前；镜像重放 debug
                // 并跑）。
                if frame.upvars.is_empty()
                    || !array_sym.is_some_and(|s| frame.upvars.contains_key(&s))
                {
                    if let Some(host) = frame.vt.get_mut(array_name) {
                        if host.is_array() {
                            let r = host
                                .elements
                                .as_deref_mut()
                                .and_then(|t| t.get_mut(elem_index))
                                .filter(|v| v.has_value())
                                .map(|c| append_in_place(&mut c.value, args));
                            r
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else if interp.syms.borrow().get(interp.current_namespace) == "::" {
                // D1 步骤 3：arena 权威子表格（宿主单探测）。
                let r = {
                    match interp.var_arena.root_mut().get_mut(array_name) {
                        Some(host) if host.is_array() => host
                            .elements
                            .as_deref_mut()
                            .and_then(|t| t.get_mut(elem_index))
                            .filter(|v| v.has_value())
                            .map(|c| append_in_place(&mut c.value, args)),
                        _ => None,
                    }
                };
                r
            } else {
                None
            };
            let slot = slot.flatten();
            if let Some(v) = slot {
                return Ok(v);
            }
        }
    }
    let mut current = String::new();
    let mut old_cl = None;
    if let Ok(old) = interp.get_var(var_name) {
        current.push_str(old.as_str());
        old_cl = old.cl_locs();
    }
    for arg in &args[2..] {
        current.push_str(arg.as_str());
    }
    let new_val = Value::from_string(current);
    if let Some(cl) = old_cl {
        new_val.set_cl(cl);
    }
    // append 转型位（rep 纯度面，通用重建径同标量径）。
    new_val.mark_string_type();
    interp.set_var(var_name, new_val)
}

/// `disassemble script` — compile and display the bytecode for a script.
pub fn cmd_disassemble(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    check!(args.len() != 2 => Error::wrong_args("disassemble", 2, args.len()));
    let script = args[1].as_str();
    let code = Compiler::compile_script_with_options(script, interp.raw_strings())
        .map_err(|e| Error::syntax(e.to_string(), 0, 0))?;
    Ok(Value::from_str(&code.to_string()))
}

// ── ::tcl::unsupported::assemble ────────────────────────────────────
//
// A stack-machine interpreter for tclsh's assembler.  The corpus
// pins the exception-range pattern of assemble-52.1 (six nested
// beginCatch/push/invokeStk/jump/label/endCatch sequences) plus the
// assembler's own error strings, all probed against tclsh 8.6.17
// (judge/probes/unsupported_assemble.tcl).
//
// 诚实面（ARCH-TODO 2.2 E4 / KNOWN-STUBS K15，2026-12-06）：小栈机
// 只实现十条指令（11 种拼写），`bad instruction` 的 must-be 清单只
// 列这个实现集——**有意**与 oracle 9.1 的 156 名全量候选清单不同
// （advertise 超出实现 = 恒值桩，E4 裁定不许；完整汇编器 = 独立
// 项目）。矩阵探针 assemble_honest_matrix.tcl 段 B 自钉此清单。

/// must-be 清单 = 实际接受的指令拼写（下文 cmd_assemble 的 match 臂）。
/// 新增实现指令时同步此串（assemble_honest_matrix.tcl b1/b5 钉形）。
const ASSEMBLE_MUST_BE: &str =
    "push, pop, swap, over, nop, invokeStk, jump, jump4, beginCatch, endCatch, or label";

enum AsmIns {
    Push(Value),
    Pop,
    Nop,
    Swap,
    Over(i64),
    Invoke(usize),
    Jump(usize),
    BeginCatch(usize),
    EndCatch,
    Label,
}

/// One instruction in first-pass form: label references still by name.
enum RawAsmIns {
    Push(Value),
    Pop,
    Nop,
    Swap,
    Over(i64),
    Invoke(usize),
    Jump(String),
    BeginCatch(String),
    EndCatch,
    Label(String),
}

#[inline]
fn stack_underflow() -> Error {
    ge("stack underflow")
}

fn assemble_operand(interp: &mut Interp, word: &crate::parser::Word) -> Result<String> {
    match word {
        crate::parser::Word::Literal(s) => Ok(s.clone()),
        _ => {
            // Non-literal operands substitute at assemble time.
            Ok(interp.eval_word(word)?.as_str().to_string())
        }
    }
}

pub fn cmd_assemble(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    need!(args, 2, 2, "::tcl::unsupported::assemble", "bytecodeList");
    let script = args[1].as_str().to_string();
    let commands = crate::parser::parse_with_options(&script, interp.parse_options())?;

    let mut raw: Vec<RawAsmIns> = Vec::new();
    let int_operand = |interp: &mut Interp, w: &crate::parser::Word| -> Result<i64> {
        let text = assemble_operand(interp, w)?;
        tcl_get_int(&text).ok_or_else(|| ge(format!("expected integer but got \"{}\"", text)))
    };
    for cmd in &commands {
        let arity = cmd.words.len();
        let op = match &cmd.words[0] {
            crate::parser::Word::Literal(s) => s.clone(),
            _ => interp.eval_word(&cmd.words[0])?.as_str().to_string(),
        };
        match op.as_str() {
            "push" => {
                asm_need!(arity, "wrong # args: should be \"push value\"");
                // push stores the word's VALUE (literal text for literal
                // words).
                let v = interp.eval_word(&cmd.words[1])?;
                raw.push(RawAsmIns::Push(v));
            }
            "pop" => raw.push(RawAsmIns::Pop),
            // 9.1 新增指令（TIP720）：交换栈顶两值
            //（assemble {push a; push b; swap; pop} → b）。
            "swap" => raw.push(RawAsmIns::Swap),
            "over" => {
                asm_need!(arity, "wrong # args: should be \"over count\"");
                raw.push(RawAsmIns::Over(int_operand(interp, &cmd.words[1])?));
            }
            "nop" => raw.push(RawAsmIns::Nop),
            "invokeStk" => {
                asm_need!(arity, "wrong # args: should be \"invokeStk count\"");
                raw.push(RawAsmIns::Invoke(
                    int_operand(interp, &cmd.words[1])? as usize
                ));
            }
            "jump" | "jump4" => {
                raw.push(asm_operand!(
                    arity,
                    "wrong # args: should be \"jump label\"",
                    interp,
                    cmd.words[1],
                    RawAsmIns::Jump
                ));
            }
            "beginCatch" => {
                raw.push(asm_operand!(
                    arity,
                    "wrong # args: should be \"beginCatch label\"",
                    interp,
                    cmd.words[1],
                    RawAsmIns::BeginCatch
                ));
            }
            "endCatch" => raw.push(RawAsmIns::EndCatch),
            "label" => {
                raw.push(asm_operand!(
                    arity,
                    "wrong # args: should be \"label name\"",
                    interp,
                    cmd.words[1],
                    RawAsmIns::Label
                ));
            }
            other => {
                // The instruction word through tclsh's index lookup.
                // must-be 清单 = 诚实实现集（K15 立案分歧：oracle 为
                // 156 名全量候选，两文案必然不同）。
                let code = ec::lookup_index_instruction(&tcl_quote(other));
                return Err(coded(
                    interp,
                    &code,
                    ge(format!(
                        "bad instruction \"{}\": must be {}",
                        other, ASSEMBLE_MUST_BE
                    )),
                ));
            }
        }
    }

    // Second pass: resolve labels to instruction indices.
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    let mut labels: FxHashedMap<String, usize> = FxHashedMap::default();
    for (i, ins) in raw.iter().enumerate() {
        if let RawAsmIns::Label(name) = ins {
            if labels.insert(name.clone(), i).is_some() {
                return Err(coded(
                    interp,
                    &ec::assem_duplabel(name),
                    ge(format!("duplicate definition of label \"{name}\"")),
                ));
            }
        }
    }
    let mut resolve = |name: &str| -> Result<usize> {
        labels.get(name).copied().ok_or_else(|| {
            coded(
                interp,
                &ec::assem_nolabel(name),
                nf(format!("undefined label \"{}\"", name)),
            )
        })
    };
    let mut code: Vec<AsmIns> = Vec::with_capacity(raw.len());
    for ins in raw {
        code.push(match ins {
            RawAsmIns::Push(v) => AsmIns::Push(v),
            RawAsmIns::Pop => AsmIns::Pop,
            RawAsmIns::Swap => AsmIns::Swap,
            RawAsmIns::Nop => AsmIns::Nop,
            RawAsmIns::Invoke(n) => AsmIns::Invoke(n),
            RawAsmIns::Over(n) => AsmIns::Over(n),
            RawAsmIns::Jump(name) => AsmIns::Jump(resolve(&name)?),
            RawAsmIns::BeginCatch(name) => AsmIns::BeginCatch(resolve(&name)?),
            RawAsmIns::EndCatch => AsmIns::EndCatch,
            RawAsmIns::Label(_) => AsmIns::Label,
        });
    }

    // Exception-context consistency (tclAssembly.c ProcessCatchesInBasicBlock).
    {
        const NONE: u8 = 0;
        const INCATCH: u8 = 1;
        const CAUGHT: u8 = 2;
        let n = code.len();
        let mut ctx: Vec<(Option<usize>, u8)> = vec![(None, NONE); n.max(1)];
        let mut visited: Vec<Option<(Option<usize>, u8)>> = vec![None; n];
        if n > 0 {
            let mut work = vec![(0usize, None, NONE)];
            while let Some((pc, enclosing, state)) = work.pop() {
                if pc >= n {
                    continue;
                }
                if let Some((old_enc, old_state)) = visited[pc] {
                    check!(old_enc != enclosing => coded(
                        interp,
                        ec::TCL_ASSEM_BADCATCH,
                        ge("execution reaches an instruction in inconsistent exception contexts")
                    ));
                    if state <= old_state {
                        continue;
                    }
                } else {
                    visited[pc] = Some((enclosing, state));
                }
                ctx[pc] = (enclosing, state);
                match &code[pc] {
                    AsmIns::BeginCatch(target) => {
                        work.push((pc + 1, Some(pc), INCATCH));
                        work.push((*target, Some(pc), CAUGHT));
                    }
                    AsmIns::EndCatch => match enclosing {
                        None => {
                            return Err(coded(
                                interp,
                                ec::TCL_ASSEM_BADENDCATCH,
                                ge("endCatch without a corresponding beginCatch"),
                            ))
                        }
                        Some(b) => {
                            let (oe, os) = ctx[b];
                            work.push((pc + 1, oe, os));
                        }
                    },
                    AsmIns::Jump(target) => work.push((*target, enclosing, state)),
                    _ => work.push((pc + 1, enclosing, state)),
                }
            }
            let last = n - 1;
            let (_, state) = ctx[last];
            if state >= INCATCH && !matches!(code[last], AsmIns::EndCatch | AsmIns::Jump(_)) {
                return Err(coded(
                    interp,
                    ec::TCL_ASSEM_UNCLOSEDCATCH,
                    ge("catch still active on exit from assembly code"),
                ));
            }
        }
    }

    // Execute.
    let mut stack: Vec<Value> = Vec::new();
    // Catch frames: (handler pc, operand-stack depth at beginCatch).
    let mut catches: Vec<(usize, usize)> = Vec::new();
    let mut pc = 0usize;
    while pc < code.len() {
        // A `nop`/`jump` loop invokes no command: without this it outran
        // an armed step budget.
        interp.charge_step()?;
        let cur = pc;
        pc += 1;
        match &code[cur] {
            AsmIns::Push(v) => stack.push(v.clone()),
            AsmIns::Pop => check!(stack.pop().is_none() => stack_underflow()),
            AsmIns::Swap => {
                let n = stack.len();
                check!(n < 2 => stack_underflow());
                stack.swap(n - 1, n - 2);
            }
            AsmIns::Nop | AsmIns::Label => {}
            AsmIns::Over(depth) => {
                // INST_OVER：操作数为立即数，压入栈顶下方 depth 处的
                // 副本（0 = 复制栈顶；cmp_assemble a_over）。
                let d = *depth;
                check!(d < 0 || (d as usize) >= stack.len() => stack_underflow());
                let v = stack[stack.len() - 1 - d as usize].clone();
                stack.push(v);
            }
            AsmIns::Jump(target) => pc = *target,
            AsmIns::BeginCatch(handler) => catches.push((*handler, stack.len())),
            AsmIns::EndCatch => _ = catches.pop(),
            AsmIns::Invoke(n) => {
                check!(stack.len() < *n => stack_underflow());
                let split = stack.len() - n;
                let call: Vec<Value> = stack.drain(split..).collect();
                match interp.dispatch_values(&call) {
                    Ok(v) => stack.push(v),
                    Err(e) => {
                        check!(!interp.err_is_error(&e) => e);
                        let Some((handler, depth)) = catches.pop() else {
                            return Err(e);
                        };
                        stack.truncate(depth);
                        pc = handler;
                    }
                }
            }
        }
    }
    match stack.len() {
        0 => Ok(Value::empty()),
        1 => Ok(stack.pop().unwrap()),
        n => Err(coded(
            interp,
            ec::TCL_ASSEM_BADSTACK,
            ge(format!(
                "stack is unbalanced on exit from the code (depth={n})"
            )),
        )),
    }
}

/// `scan string format ?varName ...?`
///
/// Parses `string` according to `format` (subset of C sscanf).
/// If varNames are given, stores results and returns count of conversions.
/// If no varNames, returns a list of converted values.
// ── scan ────────────────────────────────────────────────────────────
//
// A port of tcl 8.6's tclScan.c (ValidateFormat + Tcl_ScanObjCmd) plus
// the relevant parts of TclParseNumber (tclStrToD.c), pinned against
// tclsh 8.6.17 probes:
//   - integers accumulate in u64; values fitting u64 wrap through the
//     i64 reinterpretation (0xffffffffffffffff → -1) and the sign is
//     applied afterwards (-0xffffffffffffffff → 1); anything bigger
//     saturates to i64::MIN/MAX.
//   - %i: decimal, 0x hex, leading-0 octal; a bare or junk 0x prefix
//     accepts just the "0" (consumed length 1). No 0b/0o for %i.
//   - %x: bare hex or 0x prefix; %b: bare binary or 0b prefix; %o: no
//     prefixes at all.
//   - floats accept "inf" (case-insensitive, always consumes exactly
//     the 3 chars) but never NaN: "nan"/"NaN" parses OK in
//     TclParseNumber yet scan refuses the value, consuming nothing and
//     counting no conversion.
//   - underflow (-1 / empty list) happens only when a FAILED conversion
//     stopped at end-of-input (unlimited width) or exactly at the width
//     boundary (limited width); a plain mismatch stops quietly.
/// One parsed conversion specifier.
struct ScanSpec {
    op: u8,
    suppress: bool,
    width: Option<usize>,
    /// 1-based XPG `%n$` slot, when given.
    xpg: Option<usize>,
    /// 整数定宽类（9.1 oracle 实测 2026-12-04）：None/h = 32 位窗口
    /// （±INT32 钳 + wrap）；l/j/q/z/t = i64 钳；ll/L = 无界 bignum。
    size: ScanSize,
    /// For `%[...]`: char index of the set body start in the format.
    set_start: Option<usize>,
}

/// One token of a validated scan format: literal char, whitespace run, or
/// conversion specifier.
enum ScanTok {
    Lit(char),
    Space,
    Spec(ScanSpec),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScanSize {
    Win32,
    Int64,
    Big,
}

fn scan_err(msg: &str, code: &str, interp: &mut Interp) -> Error {
    super::list::set_error_code(interp, code);
    tcl_err(msg.to_string())
}

#[inline]
fn next_fmt_char(chars: &[char], i: &mut usize) -> char {
    if *i < chars.len() {
        let c = chars[*i];
        *i += 1;
        c
    } else {
        '\0'
    }
}

#[inline]
fn fmt_digits(chars: &[char], mut j: usize) -> (u64, usize) {
    let mut val = 0u64;
    while j < chars.len() && chars[j].is_ascii_digit() {
        val = val
            .saturating_mul(10)
            .saturating_add(chars[j] as u64 - '0' as u64);
        j += 1;
    }
    (val, j)
}

/// tclScan.c ValidateFormat: check the format, tokenize it for [`cmd_scan`],
/// and compute how many result slots (variables) it needs.
fn validate_scan_format(
    interp: &mut Interp,
    format: &str,
    num_vars: usize,
) -> Result<(Vec<ScanTok>, usize)> {
    let chars: Vec<char> = format.chars().collect();
    let mut i = 0usize;
    let mut tokens = Vec::new();
    let (mut got_xpg, mut got_sequential) = (false, false);
    let mut obj_index = 0usize;
    let mut xpg_size = 0usize;
    let mut nassign: Vec<u32> = vec![0; num_vars];
    macro_rules! scan_fail {
        ($msg:expr => $code:expr) => {
            return Err(scan_err($msg, $code, interp));
        };
    }
    while i < chars.len() {
        let ch = chars[i];
        i += 1;
        if ch != '%' {
            tokens.push(if is_tcl_space_ch(ch) {
                ScanTok::Space
            } else {
                ScanTok::Lit(ch)
            });
            continue;
        }
        let mut ch = next_fmt_char(&chars, &mut i);
        if ch == '%' {
            tokens.push(ScanTok::Lit('%'));
            continue;
        }
        let suppress = ch == '*';
        if suppress {
            ch = next_fmt_char(&chars, &mut i);
        }
        let mut spec = ScanSpec {
            op: 0,
            suppress,
            width: None,
            xpg: None,
            size: ScanSize::Win32,
            set_start: None,
        };
        let mut xpg_slot = None;
        let mut size_mod = false;
        if !suppress && ch.is_ascii_digit() {
            let (val, j) = fmt_digits(&chars, i - 1);
            if j < chars.len() && chars[j] == '$' {
                i = j + 1;
                got_xpg = true;
                if got_sequential {
                    scan_fail!("cannot mix \"%\" and \"%n$\" conversion specifiers" => "TCL FORMAT MIXEDSPECTYPES");
                }
                if val == 0 || val >= i32::MAX as u64 {
                    scan_fail!("\"%n$\" argument index out of range" => "TCL FORMAT INDEXRANGE");
                }
                let slot = val as usize - 1;
                if num_vars > 0 && slot >= num_vars {
                    scan_fail!("\"%n$\" argument index out of range" => "TCL FORMAT INDEXRANGE");
                } else if num_vars == 0 {
                    xpg_size = xpg_size.max(val as usize);
                }
                xpg_slot = Some(slot);
                ch = next_fmt_char(&chars, &mut i);
            } else {
                got_sequential = true;
                if got_xpg {
                    scan_fail!("cannot mix \"%\" and \"%n$\" conversion specifiers" => "TCL FORMAT MIXEDSPECTYPES");
                }
            }
        } else if !suppress {
            got_sequential = true;
            if got_xpg {
                scan_fail!("cannot mix \"%\" and \"%n$\" conversion specifiers" => "TCL FORMAT MIXEDSPECTYPES");
            }
        }
        if ch.is_ascii_digit() {
            let (val, j) = fmt_digits(&chars, i - 1);
            i = j;
            spec.width = Some(usize::try_from(val).unwrap_or(usize::MAX));
            ch = next_fmt_char(&chars, &mut i);
        }
        if matches!(ch, 'L' | 'l' | 'j' | 'q' | 'z' | 't' | 'h') {
            if ch != 'h' {
                size_mod = true;
                spec.size = match ch {
                    'L' => ScanSize::Big,
                    'l' if chars.get(i) == Some(&'l') => {
                        i += 1;
                        ScanSize::Big
                    }
                    _ => ScanSize::Int64,
                };
            }
            ch = next_fmt_char(&chars, &mut i);
        }
        if !suppress && num_vars > 0 && obj_index >= num_vars {
            scan_fail!("different numbers of variable names and field specifiers" => "TCL FORMAT FIELDVARMISMATCH");
        }
        if ch == 'c' {
            if spec.width.is_some() {
                scan_fail!("field width may not be specified in %c conversion" => "TCL FORMAT BADWIDTH");
            }
            if size_mod {
                scan_fail!("field size modifier may not be specified in %c conversion" => "TCL FORMAT BADSIZE");
            }
        } else if matches!(ch, 'n' | 's' | '[') {
            if size_mod {
                scan_fail!(&format!("field size modifier may not be specified in %{} conversion", ch) => "TCL FORMAT BADSIZE");
            }
            if ch == '[' {
                spec.set_start = Some(i);
                let mut ok = i < chars.len();
                if ok && chars[i] == '^' {
                    i += 1;
                    ok = i < chars.len();
                }
                if ok && chars[i] == ']' {
                    i += 1;
                    ok = i < chars.len();
                }
                if ok {
                    while i < chars.len() && chars[i] != ']' {
                        i += 1;
                    }
                    ok = i < chars.len();
                }
                if !ok {
                    scan_fail!("unmatched [ in format string" => "TCL FORMAT BRACKET");
                }
                i += 1;
            }
        } else if !matches!(
            ch,
            'd' | 'e' | 'E' | 'f' | 'g' | 'G' | 'i' | 'o' | 'x' | 'X' | 'b' | 'u'
        ) {
            scan_fail!(&format!("bad scan conversion character \"{}\"", ch) => "TCL FORMAT BADTYPE");
        }
        spec.op = ch as u8;
        spec.xpg = xpg_slot;
        if !suppress {
            let slot = xpg_slot.unwrap_or(obj_index);
            if slot >= nassign.len() {
                let newsize = if xpg_size > 0 {
                    xpg_size
                } else {
                    nassign.len() + 16
                };
                nassign.resize(newsize.max(slot + 1), 0);
            }
            nassign[slot] += 1;
            if xpg_slot.is_none() {
                obj_index += 1;
            }
        }
        tokens.push(ScanTok::Spec(spec));
    }
    let total = if num_vars > 0 || xpg_size > 0 {
        num_vars.max(xpg_size)
    } else {
        obj_index
    };
    for slot in 0..total {
        let n = nassign.get(slot).copied().unwrap_or(0);
        if n > 1 {
            scan_fail!("variable is assigned by multiple \"%n$\" conversion specifiers" => "TCL FORMAT POLYASSIGNED");
        } else if xpg_size == 0 && n == 0 {
            scan_fail!("variable is not assigned by any conversion specifiers" => "TCL FORMAT UNASSIGNED");
        }
    }
    Ok((tokens, total))
}

/// Build a `[...]` character set: (members, ranges, exclude). Mirrors
/// tclScan.c BuildCharSet including reversed ranges (c-a matches abc).
fn build_char_set(fmt: &[char], start: usize) -> (Vec<char>, Vec<(char, char)>, bool, usize) {
    let mut i = start;
    let exclude = fmt[i] == '^';
    if exclude {
        i += 1;
    }
    let mut members: Vec<char> = Vec::new();
    let mut ranges: Vec<(char, char)> = Vec::new();
    // A leading ']' or '-' right after (optional) '^' is literal.
    if matches!(fmt[i], ']' | '-') {
        members.push(fmt[i]);
        i += 1;
    }
    while i < fmt.len() && fmt[i] != ']' {
        let ch = fmt[i];
        if ch == '-' {
            // '-' as last char before ']' is literal.
            if i + 1 >= fmt.len() || fmt[i + 1] == ']' {
                members.push(ch);
                i += 1;
                continue;
            }
            // Range: previous member becomes the range start.
            let start_ch = members.pop().unwrap_or(ch);
            let end_ch = fmt[i + 1];
            ranges.push((start_ch.min(end_ch), start_ch.max(end_ch)));
            i += 2;
        } else {
            members.push(ch);
            i += 1;
        }
    }
    // i points at ']' (or end).
    (members, ranges, exclude, i + 1)
}

fn char_in_set(members: &[char], ranges: &[(char, char)], exclude: bool, ch: char) -> bool {
    let m = members.contains(&ch) || ranges.iter().any(|&(lo, hi)| lo <= ch && ch <= hi);
    m != exclude
}

fn is_tcl_space_ch(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{b}' | '\u{c}')
}

/// Result of a numeric scan attempt. `Fail` carries the char position the
/// parse stopped at (the offending char is NOT consumed).
enum NumScan {
    /// Raw parse state（未定宽）：u64 有效数字 + 溢出位 + 符号 + 消耗
    /// 长度。定宽在分派点按 size 类完成（Win32/Int64/Big 各自管线）。
    Ok {
        mag: u64,
        ovf: bool,
        neg: bool,
        n: usize,
        ds: usize,
    },
    Fail(usize),
}

/// Int64 类（l/j/q/z/t）——tclScan.c SCAN_LONGER 臂：
/// `TclGetWideIntFromObj`——bignum ≤ u64::MAX 时 `Tcl_SetBignumObj`
/// 以 `(Tcl_WideInt)` C-cast 位重释（"IGNORING OVERFLOW" 同源语义：
/// 19 个 9 → -8446744073709551617，非饱和）；> u64::MAX（ovf）或负向
/// mag > 2^63 → long 提取失败 → 字符串符号饱和 ±WIDE。
fn int64_from(mag: u64, ovf: bool, neg: bool) -> i64 {
    if ovf {
        if neg {
            i64::MIN
        } else {
            i64::MAX
        }
    } else if neg {
        if mag > (1u64 << 63) {
            i64::MIN
        } else {
            (mag as i64).wrapping_neg()
        }
    } else {
        mag as i64
    }
}

/// Win32 类（无修饰符/h）——tclScan.c 默认臂 + TclGetIntFromObj。
/// 源级锚（tclObj.c Tcl_GetLongFromObj bignum 分支注释原话 "We return
/// any integer in the range LONG_MIN to ULONG_MAX converted to a long,
/// ignoring overflow"）：bignum ≤ ULONG_MAX 经 `(long)` C-cast 位重释
/// （u64::MAX → -1、19 个 9 → -8446744073709551617）；再过
/// `[INT_MIN, UINT_MAX]` 界检查——界内 `(int)` C-cast（4294967295 →
/// -1），越界按**字符串符号**定钳（tclScan 检查 TclGetString[0] ==
/// '-'，正数恒钳 INT_MAX）。
/// oracle 钉形 2026-12-04：%d 4294967295→-1、4294967296→2147483647、
/// 3000000000→-1294967296、-2147483649→-2147483648、19×9→2147483647、
/// 18446744073709551614→-2、%x 17×f→2147483647、16×f→-1、
/// -16×f→-2147483648、%u 18446744073709551615→18446744073709551615、
/// -4294967296→18446744071562067968。
fn win32_from(mag: u64, ovf: bool, neg: bool) -> i64 {
    if ovf {
        return if neg {
            i32::MIN as i64
        } else {
            i32::MAX as i64
        };
    }
    let l: i64 = if neg {
        if mag > (1u64 << 63) {
            return i32::MIN as i64;
        } else {
            (mag as i64).wrapping_neg()
        }
    } else {
        mag as i64
    };
    if l > u32::MAX as i64 || l < i32::MIN as i64 {
        if neg {
            i32::MIN as i64
        } else {
            i32::MAX as i64
        }
    } else {
        (l as i32) as i64
    }
}

/// Accumulate digits in `base` from `*i` up to `end`; advances `*i` past
/// every digit consumed. Returns (significand, overflowed).
fn acc_radix(s: &[char], i: &mut usize, end: usize, base: u32) -> (u64, bool) {
    let mut mag: u64 = 0;
    let mut ovf = false;
    while *i < end {
        match s[*i].to_digit(base) {
            Some(d) => {
                mag = match mag
                    .checked_mul(base as u64)
                    .and_then(|m| m.checked_add(d as u64))
                {
                    Some(m) => m,
                    None => {
                        ovf = true;
                        mag
                    }
                };
                *i += 1;
            }
            None => break,
        }
    }
    (mag, ovf)
}

/// Skip an optional sign, returning the negation flag.
fn scan_sign(s: &[char], i: &mut usize, end: usize) -> bool {
    if *i < end && (s[*i] == '+' || s[*i] == '-') {
        let neg = s[*i] == '-';
        *i += 1;
        neg
    } else {
        false
    }
}

#[inline]
fn num_ok(mag: u64, ovf: bool, neg: bool, n: usize, ds: usize) -> NumScan {
    NumScan::Ok {
        mag,
        ovf,
        neg,
        n,
        ds,
    }
}

/// %d/%u: TclParseNumber DECIMAL_ONLY — decimal digits with optional
/// sign, underscore stops the scan (NO_UNDERSCORE), overflow saturates.
fn scan_decimal(s: &[char], start: usize, limit: usize) -> NumScan {
    acc_signed(s, start, limit, 10)
}

/// %x/%b: optional sign, optional 0x/0b prefix; a bare/junk prefix keeps
/// only the leading "0".
fn scan_prefixed(s: &[char], start: usize, limit: usize, base: u32, pfx: [char; 2]) -> NumScan {
    let end = start.saturating_add(limit).min(s.len());
    let mut i = start;
    let neg = scan_sign(s, &mut i, end);
    if i < end && s[i] == '0' && i + 1 < end && (s[i + 1] == pfx[0] || s[i + 1] == pfx[1]) {
        let mut j = i + 2;
        let ds = j;
        let (mag, ovf) = acc_radix(s, &mut j, end, base);
        if j > ds {
            return num_ok(mag, ovf, neg, j - start, ds);
        }
        return num_ok(0, false, false, i + 1 - start, i);
    }
    let ds = i;
    let (mag, ovf) = acc_radix(s, &mut i, end, base);
    if i == ds {
        return NumScan::Fail(i);
    }
    num_ok(mag, ovf, neg, i - start, ds)
}

fn scan_x(s: &[char], start: usize, limit: usize) -> NumScan {
    scan_prefixed(s, start, limit, 16, ['x', 'X'])
}

fn scan_b(s: &[char], start: usize, limit: usize) -> NumScan {
    scan_prefixed(s, start, limit, 2, ['b', 'B'])
}

/// %i: TclParseNumber SCAN_PREFIXES — decimal, 0x hex, leading-0 octal.
/// A "0" is always accepted on its own (so "0b101"/"0o17"/"0x" scan as
/// 0 with consumed length 1).
fn scan_i(s: &[char], start: usize, limit: usize) -> NumScan {
    let end = start.saturating_add(limit).min(s.len());
    let mut i = start;
    let neg = scan_sign(s, &mut i, end);
    if i >= end {
        return NumScan::Fail(i);
    }
    if s[i] == '0' {
        // ZERO_X: 0x/0X hex prefix.
        if i + 1 < end && (s[i + 1] == 'x' || s[i + 1] == 'X') {
            let mut j = i + 2;
            let ds = j;
            let (mag, ovf) = acc_radix(s, &mut j, end, 16);
            if j > ds {
                return num_ok(mag, ovf, neg, j - start, ds);
            }
            return num_ok(0, false, false, i + 1 - start, i);
        }
        // ZERO → zeroo: leading-0 octal ('0' always accepted).
        let ds = i;
        let (mag, ovf) = acc_radix(s, &mut i, end, 8);
        let _ = ds;
        return num_ok(mag, ovf, neg, i - start, ds);
    }
    if s[i].is_ascii_digit() {
        let ds = i;
        let (mag, ovf) = acc_radix(s, &mut i, end, 10);
        if i == ds {
            return NumScan::Fail(i);
        }
        return num_ok(mag, ovf, neg, i - start, ds);
    }
    NumScan::Fail(i)
}

/// Float scan result. Mirrors TclParseNumber's DECIMAL path plus the
/// inf/nan state machine.
enum FloatScan {
    /// Decimal number matched; value is the consumed char count.
    Digits(usize),
    /// "inf" matched (case-insensitive); consumed count includes the sign.
    Inf(usize),
    /// "nan" form matched — TclParseNumber accepts it but scan refuses the
    /// value: nothing is consumed and no conversion is counted.
    NanMatched,
    /// Parse failed; char position the parse stopped at.
    Fail(usize),
}

/// %e/%E/%f/%g/%G: Tcl decimal float with optional sign, plus the inf/nan
/// prefixes. Exponent digits are required for the exponent to count
/// ("12e" scans as 12). A lone "." fails having consumed it.
fn scan_float(s: &[char], start: usize, limit: usize) -> FloatScan {
    let end = start.saturating_add(limit).min(s.len());
    let mut i = start;
    if i < end && (s[i] == '+' || s[i] == '-') {
        i += 1;
    }
    if i < end && (s[i] == 'i' || s[i] == 'I') {
        if i + 3 <= end
            && (s[i + 1].eq_ignore_ascii_case(&'n'))
            && (s[i + 2].eq_ignore_ascii_case(&'f'))
        {
            return FloatScan::Inf(i + 3 - start);
        }
        // Partial "i"/"in": consumed prefix only.
        let matched = if i + 1 < end && s[i + 1].eq_ignore_ascii_case(&'n') {
            2
        } else {
            1
        };
        return FloatScan::Fail(i + matched);
    }
    if i < end && (s[i] == 'n' || s[i] == 'N') {
        if i + 3 <= end
            && s[i + 1].eq_ignore_ascii_case(&'a')
            && s[i + 2].eq_ignore_ascii_case(&'n')
        {
            return FloatScan::NanMatched;
        }
        let matched = if i + 1 < end && s[i + 1].eq_ignore_ascii_case(&'a') {
            2
        } else {
            1
        };
        return FloatScan::Fail(i + matched);
    }
    let mut int_digits = 0;
    while i < end && s[i].is_ascii_digit() {
        i += 1;
        int_digits += 1;
    }
    let mut frac_digits = 0;
    if i < end && s[i] == '.' {
        if int_digits == 0 && !(i + 1 < end && s[i + 1].is_ascii_digit()) {
            return FloatScan::Fail(i + 1);
        }
        // A trailing decimal point is consumed ("1.", "2.e2"): strtod
        // accepts it and scan width counts it (scan-6.2/6.4).
        i += 1;
        while i < end && s[i].is_ascii_digit() {
            i += 1;
            frac_digits += 1;
        }
    }
    if int_digits == 0 && frac_digits == 0 {
        return FloatScan::Fail(i);
    }
    // Optional exponent; requires at least one digit.
    if i < end && (s[i] == 'e' || s[i] == 'E') {
        let mut j = i + 1;
        if j < end && (s[j] == '+' || s[j] == '-') {
            j += 1;
        }
        let mut exp_digits = 0;
        while j < end && s[j].is_ascii_digit() {
            j += 1;
            exp_digits += 1;
        }
        if exp_digits > 0 {
            i = j;
        }
    }
    FloatScan::Digits(i - start)
}

#[inline]
fn scan_eof(width: usize, stop: usize, pos: usize, len: usize) -> bool {
    if width == usize::MAX {
        stop == len
    } else {
        stop == pos + width
    }
}

#[inline]
fn grapheme_clusters(s: &str) -> (Vec<char>, Vec<usize>) {
    let chars: Vec<char> = s.chars().collect();
    let starts = ug::cluster_starts(&chars);
    (chars, starts)
}

#[inline]
fn grapheme_index(raw: &str, len: usize) -> Result<i64> {
    super::list::parse_tcl_index(raw, len)
        .ok_or_else(|| Error::Msg(format!("bad index \"{}\"", raw)))
}

#[inline]
fn chars_string(chars: &[char]) -> String {
    chars.iter().collect()
}

pub fn cmd_scan(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    need!(min args, 3, 3, "scan", "string format ?varName ...?");
    let input = args[1].as_str().to_string();
    let format = args[2].as_str().to_string();
    let num_vars = args.len() - 3;
    let (tokens, total) = validate_scan_format(interp, &format, num_vars)?;

    let s: Vec<char> = input.chars().collect();
    let fmt: Vec<char> = format.chars().collect();
    let mut pos = 0usize; // char position in the input
    let mut objs: Vec<Option<Value>> = vec![None; total];
    let mut nconversions = 0usize;
    let mut underflow = false;
    let mut next_seq = 0usize; // sequential result slot

    macro_rules! store {
        ($spec:expr, $val:expr) => {{
            let v: Value = $val;
            let sp: &ScanSpec = &$spec;
            let slot = sp.xpg.unwrap_or(next_seq);
            if slot < objs.len() {
                objs[slot] = Some(v);
            }
            if sp.xpg.is_none() {
                next_seq += 1;
            }
        }};
    }

    macro_rules! underflow_stop {
        () => {{
            underflow = true;
            break;
        }};
    }

    for tok in tokens {
        let spec = match tok {
            ScanTok::Space => {
                // Whitespace in the format skips whitespace in the string;
                // running out of input here is a plain stop, not underflow.
                while pos < s.len() && is_tcl_space_ch(s[pos]) {
                    pos += 1;
                }
                continue;
            }
            ScanTok::Lit(ch) => {
                // Literal: mismatch or input exhaustion stops the scan (only
                // exhaustion sets underflow).
                if pos >= s.len() {
                    underflow_stop!();
                }
                let sch = s[pos];
                pos += 1;
                if sch != ch {
                    break;
                }
                continue;
            }
            ScanTok::Spec(spec) => spec,
        };
        let op = spec.op;
        if op == b'n' {
            if !spec.suppress {
                store!(spec, Value::from_int(pos as i64));
            }
            nconversions += 1;
            continue;
        }

        // All other conversions need input.
        if pos >= s.len() {
            underflow_stop!();
        }
        if !matches!(op, b'c' | b'[') {
            while pos < s.len() && is_tcl_space_ch(s[pos]) {
                pos += 1;
            }
            if pos >= s.len() {
                underflow_stop!();
            }
        }
        // An explicit width of 0 means unlimited.
        let width = match spec.width {
            Some(0) | None => usize::MAX,
            Some(w) => w,
        };

        match op {
            b's' | b'[' => {
                let start = pos;
                let mut w = width;
                if op == b'[' {
                    let (members, ranges, exclude, _) =
                        build_char_set(&fmt, spec.set_start.expect("validated %["));
                    while pos < s.len() && w > 0 && char_in_set(&members, &ranges, exclude, s[pos])
                    {
                        pos += 1;
                        w -= 1;
                    }
                } else {
                    while pos < s.len() && w > 0 && !is_tcl_space_ch(s[pos]) {
                        pos += 1;
                        w -= 1;
                    }
                }
                if op == b'[' && start == pos {
                    break;
                }
                if !spec.suppress {
                    store!(spec, Value::from_str(&chars_string(&s[start..pos])));
                }
            }
            b'c' => {
                if !spec.suppress {
                    // scan %c 码点回读：桥区字符映回孤立代理码点
                    //（oracle scan "\uD93D" %c = 55613 —— 桥 +0x800 的
                    // 逆映射，string_surrogate_lone91 钉形）。
                    let cp = rtcl_unicode::internal_to_external_cp(s[pos]);
                    store!(spec, Value::from_int(cp as i64));
                }
                pos += 1;
            }
            b'd' | b'u' | b'i' | b'o' | b'x' | b'X' | b'b' => {
                let limit = width.min(s.len().saturating_sub(pos));
                let r = match op {
                    b'd' | b'u' => scan_decimal(&s, pos, limit),
                    b'i' => scan_i(&s, pos, limit),
                    b'o' => acc_signed(&s, pos, limit, 8),
                    b'x' | b'X' => scan_x(&s, pos, limit),
                    b'b' => scan_b(&s, pos, limit),
                    _ => unreachable!(),
                };
                match r {
                    NumScan::Ok {
                        mag,
                        ovf,
                        neg,
                        n,
                        ds,
                    } => {
                        pos += n;
                        if !spec.suppress {
                            if spec.size == ScanSize::Big {
                                if op == b'u' && neg {
                                    return Err(ge("unsigned bignum scans are invalid"));
                                }
                                if let Some(bv) = big_from_span(&s, ds, pos, op, neg) {
                                    store!(spec, bv);
                                }
                            } else {
                                let v = if spec.size == ScanSize::Win32 {
                                    win32_from(mag, ovf, neg)
                                } else {
                                    int64_from(mag, ovf, neg)
                                };
                                if op == b'u' {
                                    store!(spec, Value::from_str(&(v as u64).to_string()));
                                } else {
                                    store!(spec, Value::from_int(v));
                                }
                            }
                        }
                    }
                    NumScan::Fail(stop) => {
                        // TclParseNumber failed: underflow only when the
                        // parse stopped at end-of-input (unlimited width)
                        // or exactly at the width boundary.
                        if scan_eof(width, stop, pos, s.len()) {
                            underflow = true;
                        }
                        break;
                    }
                }
            }
            b'f' | b'e' | b'E' | b'g' | b'G' => {
                match scan_float(&s, pos, width) {
                    FloatScan::Inf(n) => {
                        let neg = s[pos] == '-';
                        pos += n;
                        if !spec.suppress {
                            let d = if neg { -f64::INFINITY } else { f64::INFINITY };
                            store!(spec, float_value(d));
                        }
                    }
                    FloatScan::NanMatched => {
                        // Accepted by the number parser, refused by scan:
                        // nothing consumed, nothing counted.
                        break;
                    }
                    FloatScan::Digits(n) => {
                        let text: String = s[pos..pos + n].iter().collect();
                        pos += n;
                        if !spec.suppress {
                            let d: f64 = text.parse().unwrap_or(0.0);
                            store!(spec, float_value(d));
                        }
                    }
                    FloatScan::Fail(stop) => {
                        if scan_eof(width, stop, pos, s.len()) {
                            underflow = true;
                        }
                        break;
                    }
                }
            }
            _ => unreachable!("validated"),
        }
        nconversions += 1;
    }

    if num_vars > 0 {
        let mut result = 0i64;
        let mut assign_err: Option<Error> = None;
        for (slot, var) in args[3..].iter().enumerate() {
            if let Some(v) = objs[slot].take() {
                result += 1;
                if let Err(e) = interp.set_var(var.as_str(), v) {
                    assign_err.get_or_insert(e);
                }
            }
        }
        if let Some(e) = assign_err {
            return Err(e);
        }
        return Ok(Value::from_int(if underflow && nconversions == 0 {
            -1
        } else {
            result
        }));
    }
    if underflow && nconversions == 0 {
        return Ok(Value::from_list(&[]));
    }
    Ok(Value::from_list(
        &objs
            .into_iter()
            .map(|o| o.unwrap_or_default())
            .collect::<Vec<_>>(),
    ))
}

/// %o helper: plain base-8 digits with optional sign (no prefixes at all).
/// Big 类（ll/L）：把数字段重建为带进制前缀的整数文本，经共享
/// bignum 解析器出无界值。`ds` 指向数字起点（0x/0b 前缀已跳过——
/// 重建时补回；%i 前导 0 八进制段以 "0o" 替换前导 0）。
fn big_from_span(s: &[char], ds: usize, end: usize, op: u8, neg: bool) -> Option<Value> {
    use crate::types::bignum::{parse_int, to_value};
    let lo = ds.min(end);
    let hi = end.min(s.len());
    if lo > hi {
        return None;
    }
    let digits: String = s[lo..hi].iter().collect();
    let mut text = String::with_capacity(digits.len() + 4);
    if neg {
        text.push('-');
    }
    match op {
        b'x' | b'X' => text.push_str("0x"),
        b'o' => text.push_str("0o"),
        b'b' => text.push_str("0b"),
        b'i' if digits.starts_with('0') && digits.len() > 1 => text.push_str("0o"),
        _ => {}
    }
    if matches!(op, b'i') && digits.starts_with('0') && digits.len() > 1 {
        text.push_str(&digits[1..]);
    } else {
        text.push_str(&digits);
    }
    parse_int(&text).map(to_value)
}

fn acc_signed(s: &[char], start: usize, limit: usize, base: u32) -> NumScan {
    let end = start.saturating_add(limit).min(s.len());
    let mut i = start;
    let neg = scan_sign(s, &mut i, end);
    let ds = i;
    let (mag, ovf) = acc_radix(s, &mut i, end, base);
    if i == ds {
        return NumScan::Fail(i);
    }
    num_ok(mag, ovf, neg, i - start, ds)
}

// ── ::tcl::pkgconfig ────────────────────────────────────────────────────

/// Build-configuration table for `::tcl::pkgconfig` (tclPkgConfig.c).
/// Key order and values mirror the reference oracle build (tclsh 8.6.17,
/// Debian) so `pkgconfig list` / `get` render byte-identically; the corpus
/// pins determinism only, byte-parity is the target. Keys are looked up
/// case-sensitively (tclsh: `get LIST` → key not known).
// tcl-stdlib：scriptdir 与 ::tcl_library 同源（运行期覆盖见 pkgconfig
// get 的 fallback——表值是默认构建占位）。bindir,* 同理运行期覆盖：
// rtcl 是自包含单二进制、无 configure 前缀，唯一为真的安装陈述 =
// 运行中二进制所在目录（见 pkgconfig_bindir）；表值是 exe 路径不可得
// 时的回退占位。
const PKG_CONFIG_DATA: &str = include_str!("data/pkgconfig.txt");

fn pkg_config_entries() -> impl Iterator<Item = (&'static str, &'static str)> {
    PKG_CONFIG_DATA
        .lines()
        .filter_map(|line| line.split_once('='))
}

/// `bindir,runtime` / `bindir,install`: the directory holding the running
/// rtcl binary — the only install-path statement rtcl can make truthfully
/// (self-contained binary, no configure prefix; mirrors the oracle reporting
/// its own build-time bindir). Falls back to the table's `/usr/bin` when the
/// exe path is unavailable (wasm, unlinked exe).
fn pkgconfig_bindir() -> Option<String> {
    #[cfg(not(target_family = "wasm"))]
    {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_string_lossy().into_owned()))
    }
    #[cfg(target_family = "wasm")]
    {
        None
    }
}

/// `::tcl::pkgconfig subcommand ?arg ...?` — build-configuration query.
/// Decoded from tclsh 8.6.17 (probes in judge/probes/pkgconfig_probe.tcl):
/// - usage messages embed the *invoked* spelling (`objv[0]`): unqualified
///   `tcl::pkgconfig` reports `should be "tcl::pkgconfig ..."`.
/// - subcommand resolution is Tcl_GetIndexFromObj-style: exact, else unique
///   prefix (`ge`→get, `l`→list); empty string is ambiguous ("g" vs "l"
///   both match → `ambiguous subcommand`); case-sensitive (`GET`/`LIST`
///   fail as `bad subcommand`).
/// - arity table (both subcommands fold overflow onto the generic usage):
///   no subcommand → `subcommand ?arg?`; `list` +1 extra → `cmd list`,
///   +≥2 → generic; `get` +0 → `cmd get key`, +≥2 → generic.
/// - unknown key → `key not known` + `TCL LOOKUP CONFIG <key>`
///   (case-sensitive); lookup failures carry `TCL LOOKUP INDEX`/`CONFIG`
///   built as proper lists so empty/space elements brace (tclsh renders
///   `subcommand {}` / `CONFIG {a b}`).
pub fn cmd_pkgconfig(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let invoked = args[0].as_str();
    if args.len() < 2 {
        return Err(pkgconfig_wrong(
            interp,
            format!("wrong # args: should be \"{invoked} subcommand ?arg?\""),
        ));
    }
    let sub = args[1].as_str();
    let usage = |suffix: &str| format!("wrong # args: should be \"{invoked} {suffix}\"");
    match pkgconfig_resolve_sub(sub) {
        Ok("list") => match args.len() {
            2 => Ok(strs_value(pkg_config_entries().map(|(k, _)| k))),
            3 => Err(pkgconfig_wrong(interp, usage("list"))),
            _ => Err(pkgconfig_wrong(interp, usage("subcommand ?arg?"))),
        },
        Ok(_) => match args.len() {
            2 => Err(pkgconfig_wrong(interp, usage("get key"))),
            3 => {
                let key = args[2].as_str();
                #[cfg(feature = "tcl-stdlib")]
                let scriptdir = key
                    .starts_with("scriptdir,")
                    .then(crate::interp::stdlib_data::tcl_library_report)
                    .flatten();
                let bindir = key.starts_with("bindir,").then(pkgconfig_bindir).flatten();
                match pkg_config_entries().find(|(k, _)| *k == key) {
                    Some((_, val)) => {
                        #[cfg(feature = "tcl-stdlib")]
                        if let Some(d) = scriptdir.as_deref() {
                            return Ok(Value::from_str(d));
                        }
                        if let Some(d) = bindir.as_deref() {
                            return Ok(Value::from_str(d));
                        }
                        Ok(Value::from_str(val))
                    }
                    None => {
                        set_error_code(interp, &pkgconfig_code(&["TCL", "LOOKUP", "CONFIG", key]));
                        Err(tcl_err("key not known"))
                    }
                }
            }
            _ => Err(pkgconfig_wrong(interp, usage("subcommand ?arg?"))),
        },
        Err(ambiguous) => {
            let verb = if ambiguous { "ambiguous" } else { "bad" };
            set_error_code(
                interp,
                &pkgconfig_code(&["TCL", "LOOKUP", "INDEX", "subcommand", sub]),
            );
            Err(tcl_err(format!(
                "{verb} subcommand \"{sub}\": must be get or list"
            )))
        }
    }
}

/// Resolve the pkgconfig subcommand Tcl_GetIndexFromObj-style: exact match
/// first, else unique non-empty prefix. `None` = no match; `Some(true)` =
/// ambiguous prefix (only the empty string, "g"/"l" leave nothing shared).
fn pkgconfig_resolve_sub(sub: &str) -> core::result::Result<&'static str, bool> {
    const SUBS: [&str; 2] = ["get", "list"];
    match super::compat::prefix_hit(&SUBS, sub) {
        (Some(hit), _) => Ok(hit),
        (None, 0) => Err(false),
        _ => Err(true),
    }
}

/// Render a `TCL LOOKUP ...` errorCode as a list string so
/// empty/brace-needing elements render like tclsh (`subcommand {}`,
/// `CONFIG {a b}`).
fn pkgconfig_code(parts: &[&str]) -> String {
    Value::from_list(&parts.iter().map(|p| Value::from_str(p)).collect::<Vec<_>>())
        .as_str()
        .to_string()
}

/// Wrong-args failure for pkgconfig: message as decoded + `TCL WRONGARGS`.
fn pkgconfig_wrong(interp: &mut Interp, msg: String) -> Error {
    set_error_code(interp, ec::TCL_WRONGARGS);
    tcl_err(msg)
}

// ── ::tcl::prefix（tclsh 8.6 ensemble，tclIndexObj.c）────────────────

fn prefix_usage_error(interp: &mut Interp, invoked: &str, usage: &str) -> Error {
    set_error_code(interp, ec::TCL_WRONGARGS);
    tcl_err(format!("wrong # args: should be \"{} {}\"", invoked, usage))
}

fn prefix_sub_not_found(interp: &mut Interp, sub: &str) -> Error {
    set_error_code(interp, &ec::lookup_subcommand(&sub));
    tcl_err(format!(
        "unknown or ambiguous subcommand \"{}\": must be all, longest, or match",
        sub
    ))
}

/// `::tcl::prefix all table string` — 以 string 为前缀的全部表元素。
fn prefix_all(interp: &mut Interp, invoked: &str, args: &[Value]) -> Result<Value> {
    check!(args.len() != 2 => prefix_usage_error(interp, invoked, "table string"));
    // table 走 Tcl_ListObjGetElements——畸形 table 把底层 list 解析错误
    // 原样传播（string-27.3 oracle 钉形：`list element in braces followed
    // by "x" instead of space` + TCL VALUE LIST JUNK；与 match 同一
    // strict_list 单源，此前自造 "invalid list" 消息已退役）。
    let table = super::list::strict_list(interp, &args[0])?;
    let s = args[1].as_str();
    let mut out = Vec::new();
    for t in &table {
        if t.as_str().starts_with(s) {
            out.push(t.clone());
        }
    }
    Ok(Value::from_list(&out))
}

/// `::tcl::prefix longest table string` — 匹配元素的最长公共前缀
/// （Tcl_UtfPrev 语义：按字符截断到首个分歧行之前）。
fn prefix_longest(interp: &mut Interp, invoked: &str, args: &[Value]) -> Result<Value> {
    check!(args.len() != 2 => prefix_usage_error(interp, invoked, "table string"));
    // table 走 Tcl_ListObjGetElements——畸形 table 把底层 list 解析错误
    // 原样传播（string-27.3 oracle 钉形：`list element in braces followed
    // by "x" instead of space` + TCL VALUE LIST JUNK；与 match 同一
    // strict_list 单源，此前自造 "invalid list" 消息已退役）。
    let table = super::list::strict_list(interp, &args[0])?;
    let s: Vec<char> = args[1].as_str().chars().collect();
    let mut best: Option<Vec<char>> = None;
    for t in &table {
        let tc: Vec<char> = t.as_str().chars().collect();
        if tc.len() < s.len() || tc[..s.len()] != s[..] {
            continue;
        }
        best = Some(match best {
            None => tc,
            Some(b) => {
                let n = b.len().min(tc.len());
                let mut k = 0;
                while k < n && b[k] == tc[k] {
                    k += 1;
                }
                b[..k].to_vec()
            }
        });
    }
    Ok(Value::from_str(
        &best
            .map(|b: Vec<char>| b.into_iter().collect::<String>())
            .unwrap_or_default(),
    ))
}

/// `::tcl::prefix match ?options? table string` — 唯一前缀匹配
/// （TclGetIndexFromObjList 面：-error/-exact/-message）。
/// Tcl's index lookup (Tcl_GetIndexFromObjStruct), as a function of its
/// inputs: an exact entry wins; a unique prefix is accepted unless
/// `exact`.  A miss comes back as the error tclsh raises — `bad`/`ambiguous
/// <message> "<word>": must be a, b, or c` (`no valid options` for an
/// empty table) — with the errorCode that goes with it
/// (`TCL LOOKUP INDEX <message> <word>`); the caller decides whether to
/// install that code.
pub(crate) fn index_in_table(
    word: &str,
    table: &[String],
    message: &str,
    exact: bool,
) -> std::result::Result<usize, (Error, String)> {
    if let Some(i) = table.iter().position(|t| t == word) {
        return Ok(i);
    }
    let hits: Vec<usize> = table
        .iter()
        .enumerate()
        .filter(|(_, t)| !exact && t.starts_with(word))
        .map(|(i, _)| i)
        .collect();
    if hits.len() == 1 {
        return Ok(hits[0]);
    }
    let kind = if hits.is_empty() { "bad" } else { "ambiguous" };
    let e = if table.is_empty() {
        tcl_err(format!(
            "{} {} \"{}\": no valid options",
            kind, message, word
        ))
    } else {
        let must = match table.len() {
            1 => table[0].clone(),
            2 => format!("{} or {}", table[0], table[1]),
            n => format!("{}, or {}", table[..n - 1].join(", "), table[n - 1]),
        };
        tcl_err(format!(
            "{} {} \"{}\": must be {}",
            kind, message, word, must
        ))
    };
    Err((e, ec::lookup_index(&message, &tcl_quote(word))))
}

fn prefix_match(interp: &mut Interp, invoked: &str, args: &[Value]) -> Result<Value> {
    check!(args.len() < 2 => prefix_usage_error(interp, invoked, "?options? table string"));
    const OPTIONS: [&str; 3] = ["-error", "-exact", "-message"];
    let option_table: Vec<String> = OPTIONS.iter().map(|o| o.to_string()).collect();
    let mut exact = false;
    let mut message = "option";
    let mut err_opts: Option<Vec<Value>> = None;
    let mut i = 0usize;
    while i + 2 < args.len() {
        let which = index_in_table(args[i].as_str(), &option_table, "option", false).map_err(
            |(e, code)| {
                set_error_code(interp, &code);
                e
            },
        )?;
        match OPTIONS[which] {
            "-exact" => exact = true,
            opt @ ("-message" | "-error") => {
                if i + 3 >= args.len() {
                    set_error_code(interp, ec::TCL_OPERATION_NOARG);
                    return Err(tcl_err(format!("missing value for {opt}")));
                }
                i += 1;
                if opt == "-message" {
                    message = args[i].as_str();
                } else {
                    let items = super::list::strict_list(interp, &args[i])?;
                    if items.len() % 2 != 0 {
                        set_error_code(interp, ec::TCL_VALUE_DICTIONARY);
                        return Err(tcl_err(
                            "error options must have an even number of elements",
                        ));
                    }
                    err_opts = Some(items);
                }
            }
            _ => {}
        }
        i += 1;
    }
    let table: Vec<String> = super::list::strict_list(interp, &args[i])?
        .iter()
        .map(|v| v.as_str().to_string())
        .collect();
    let word = args[i + 1].as_str();
    let miss = match index_in_table(word, &table, message, exact) {
        Ok(idx) => return Ok(Value::from_str(&table[idx])),
        Err(m) => m,
    };
    match err_opts {
        None => {
            set_error_code(interp, &miss.1);
            Err(miss.0)
        }
        Some(items) if items.is_empty() => Ok(Value::empty()),
        Some(mut items) => {
            items.extend([Value::from_str("-code"), Value::from_int(1)]);
            let ret_args = [
                Value::from_str("return"),
                Value::from_str("-options"),
                Value::from_list(&items),
                Value::from_str(&miss.0.message_text()),
            ];
            super::control::cmd_return(interp, &ret_args).map(|_| Value::empty())
        }
    }
}

/// `::tcl::prefix` — tclsh 8.6 的 ::tcl 命名空间 ensemble（probe1 的
/// `::tcl::*` 面 + prefix 匹配面）。
pub fn cmd_tcl_prefix(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let invoked = args[0].as_str();
    check!(args.len() < 2 => prefix_usage_error(interp, invoked, "subcommand ?arg ...?"));
    let sub = args[1].as_str().to_string();
    match sub.as_str() {
        "all" => prefix_all(interp, &format!("{} all", invoked), &args[2..]),
        "longest" => prefix_longest(interp, &format!("{} longest", invoked), &args[2..]),
        "match" => prefix_match(interp, &format!("{} match", invoked), &args[2..]),
        other => Err(prefix_sub_not_found(interp, other)),
    }
}

// ── ::tcl::Bgerror（tclEvent.c TclDefaultBgErrorHandlerObjCmd）────────

/// 后台错误默认处理器。rtcl 无事件泵后台错误队列——可调用面对齐：
/// 元数/options 校验、非 error 码的消息换形、-errorcode/-errorinfo
/// 副作用，bgerror 命令存在即调用；handler 缺失或失败时向 stderr
/// 报告并返回 ok。
pub fn cmd_tcl_bgerror(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let invoked = args[0].as_str();
    check!(args.len() != 3 => coded(interp, ec::TCL_WRONGARGS, tcl_err(format!("wrong # args: should be \"{invoked} msg options\""))));
    let opts = Value::from_str(args[2].as_str()).as_dict();
    let get_opt = |interp: &mut Interp, key: &str| -> Result<i64> {
        let v = opts
            .as_ref()
            .and_then(|d| d.get(key).cloned())
            .ok_or_else(|| {
                coded(
                    interp,
                    ec::TCL_ARGUMENT_MISSING,
                    tcl_err(format!("missing return option \"{key}\"")),
                )
            })?;
        v.as_int().ok_or_else(|| {
            coded(
                interp,
                ec::TCL_VALUE_INTEGER,
                tcl_err(format!("expected integer but got \"{}\"", v.as_str())),
            )
        })
    };
    let level = get_opt(interp, "-level")?;
    let mut code = get_opt(interp, "-code")?;
    if level != 0 {
        code = 2;
    }
    if code == 0 {
        return Ok(Value::empty());
    }
    let msg = match code {
        1 => args[1].clone(),
        3 => Value::from_str("invoked \"break\" outside of a loop"),
        4 => Value::from_str("invoked \"continue\" outside of a loop"),
        n => Value::from_str(&format!("command returned bad code: {}", n)),
    };
    if let Some(ec) = opts.as_ref().and_then(|d| d.get("-errorcode").cloned()) {
        let _ = interp.set_var("::errorCode", ec);
    }
    if let Some(ei) = opts.as_ref().and_then(|d| d.get("-errorinfo").cloned()) {
        if !ei.as_str().is_empty() {
            let _ = interp.set_var("::errorInfo", ei);
        }
    }
    let saved_code = interp.global_get("errorCode").cloned();
    let saved_info = interp.global_get("errorInfo").cloned();
    let restore_saved = |interp: &mut Interp| {
        for (name, saved) in [("::errorCode", &saved_code), ("::errorInfo", &saved_info)] {
            match saved {
                Some(v) => {
                    let _ = interp.set_var(name, v.clone());
                }
                None if interp.global_has(&name[2..]) => {
                    let _ = interp.unset_var(name);
                }
                None => {}
            }
        }
    };
    let handler_args = [Value::from_str("bgerror"), msg.clone()];
    let mut r = interp.dispatch_values(&handler_args);
    let mut safe_hidden_retried = false;
    if r.is_err() && interp.sub.is_safe && interp.sub.hidden_cmds.contains_key("bgerror") {
        restore_saved(interp);
        r = super::interp_cmd::invoke_hidden_name(interp, "bgerror", &handler_args);
        safe_hidden_retried = true;
    }
    if let Err(e) = &r {
        if e.is_break() {
            interp.bg_error_break = true;
        } else if interp.err_is_error(e) {
            if !safe_hidden_retried {
                if matches!(e, crate::error::Error::InvalidCommand { ref name } if name == "bgerror")
                {
                    let info = saved_info.as_ref().map(|v| v.as_str()).unwrap_or("");
                    restore_saved(interp);
                    let _ = interp.host.console.write_stderr(&format!("{info}\n"));
                } else {
                    let _ = interp.host.console.write_stderr(&format!(
                        "bgerror failed to handle background error.\n    Original error: {}\n    Error in bgerror: {}\n",
                        msg.as_str(),
                        e.message_text()
                    ));
                }
            }
        }
    }
    Ok(Value::empty())
}

#[cfg(test)]
#[path = "misc_tests.rs"]
mod tests;

// ── ::tcl::unsupported::grapheme ────────────────────────────────────────

/// `::tcl::unsupported::grapheme sub ?args?` — tclGrapheme.c 八子命令源
/// 移植（2026-12-04）：utf8proc 分割引擎（rtcl-unicode::grapheme）+
/// GetIndexFromObj 形子命令表（oracle：unknown-or-ambiguous 八名精确
/// 列表）。索引语义：index/offset/range 的 end 锚 grLen-1、next/prev
/// 的锚 uniLen（TclGetIntForIndexM 各自的 max）。
///
/// - index：`string grIndex`——越界 → 空结果
/// - length：`string`
/// - next：`string indexVar`——读索引（<0 → 0），结果 = 该字符位簇
///   （越位 → 空），var = 位 + 簇宽（迭代协议）
/// - prev：`string indexVar`——var 缺省 = 字符长；结果 = 其前簇，
///   var = 簇起点（GraphemePrev 的安全回扫+前向重扫）
/// - offset：`string grIndex`——→ 字符偏移；越界 → -1
/// - range：`string grFirst grLast`——grLast 截到 grLen-1；grFirst 越
///   界或 grLast < grFirst → 空
/// - reverse：`string`——簇序反转
/// - split：`string` → 簇列表
pub fn cmd_grapheme(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    const SUBS: &[&str] = &[
        "index", "length", "next", "offset", "prev", "range", "reverse", "split",
    ];
    if args.len() < 2 {
        return Err(Error::wrong_args_msg(format!(
            "wrong # args: should be \"{} subcommand ?arg ...?\"",
            args[0].as_str()
        )));
    }
    let sub_word = args[1].as_str();
    let sub = match super::compat::prefix_hit(SUBS, sub_word) {
        (Some(one), _) => one,
        _ => {
            super::list::set_error_code(
                interp,
                &format!("TCL LOOKUP INDEX subcommand {}", tcl_quote(sub_word)),
            );
            return Err(Error::Msg(format!(
                "unknown or ambiguous subcommand \"{sub_word}\": must be {}",
                super::compat::render_choices(SUBS)
            )));
        }
    };
    let n = match sub {
        "index" | "offset" | "next" | "prev" => 2,
        "range" => 3,
        _ => 1,
    };
    let usage = match sub {
        "index" | "offset" => "string grIndex",
        "range" => "string grFirst grLast",
        "next" | "prev" => "string indexVar",
        _ => "string",
    };
    check!(args.len() != n + 2 => wa(format!("{} {}", args[0].as_str(), sub), n + 2, args, usage));
    let idx = |i: usize, len: usize| grapheme_index(args[i].as_str(), len);
    match sub {
        "length" => {
            let (_, starts) = grapheme_clusters(args[2].as_str());
            Ok(Value::from_int(starts.len() as i64))
        }
        "index" | "offset" => {
            let (chars, starts) = grapheme_clusters(args[2].as_str());
            let gr_len = starts.len();
            let gr_index = idx(3, gr_len)?;
            if gr_index < 0 || gr_index >= gr_len as i64 {
                return Ok(if sub == "offset" {
                    Value::from_int(-1)
                } else {
                    Value::empty()
                });
            }
            let start = starts[gr_index as usize];
            if sub == "offset" {
                return Ok(Value::from_int(start as i64));
            }
            let end = start + ug::cluster_len_at(&chars, start);
            Ok(Value::from_str(&chars_string(&chars[start..end])))
        }
        "next" | "prev" => {
            let chars: Vec<char> = args[2].as_str().chars().collect();
            let uni_len = chars.len() as i64;
            let var = args[3].as_str().to_string();
            if sub == "next" {
                let mut str_index = match interp.get_var(&var) {
                    Ok(v) => grapheme_index(v.as_str(), chars.len() + 1)?,
                    Err(_) => 0,
                };
                if str_index < 0 {
                    str_index = 0;
                }
                let mut width = 0i64;
                let mut out = Value::empty();
                if (str_index as usize) < chars.len() {
                    let si = str_index as usize;
                    width = ug::cluster_len_at(&chars, si) as i64;
                    out = Value::from_str(&chars_string(&chars[si..si + width as usize]));
                }
                interp.set_var(&var, Value::from_int(str_index + width))?;
                return Ok(out);
            }
            let mut str_index = match interp.get_var(&var) {
                Ok(v) => {
                    super::list::parse_tcl_index(v.as_str(), chars.len() + 1).unwrap_or(uni_len)
                }
                Err(_) => uni_len,
            };
            str_index = str_index.clamp(0, uni_len);
            if str_index == 0 {
                interp.set_var(&var, Value::from_int(0))?;
                return Ok(Value::empty());
            }
            let end = str_index as usize;
            let start = ug::prev_cluster_start(&chars, end);
            interp.set_var(&var, Value::from_int(start as i64))?;
            Ok(Value::from_str(
                &chars[start..end].iter().collect::<String>(),
            ))
        }
        "range" => {
            let (chars, starts) = grapheme_clusters(args[2].as_str());
            let gr_len = starts.len();
            let first = idx(3, gr_len)?.max(0);
            let last = idx(4, gr_len)?.min(gr_len as i64 - 1);
            if first > last || first >= gr_len as i64 {
                return Ok(Value::empty());
            }
            let fs = starts[first as usize];
            let ls = starts[last as usize];
            let le = ls + ug::cluster_len_at(&chars, ls);
            Ok(Value::from_str(&chars_string(&chars[fs..le])))
        }
        "reverse" => {
            let (chars, starts) = grapheme_clusters(args[2].as_str());
            let out: String = starts
                .iter()
                .rev()
                .flat_map(|&st| {
                    let e = st + ug::cluster_len_at(&chars, st);
                    chars[st..e].iter().copied()
                })
                .collect();
            Ok(Value::from_str(&out))
        }
        "split" => {
            let (chars, starts) = grapheme_clusters(args[2].as_str());
            let vals: Vec<String> = starts
                .iter()
                .enumerate()
                .map(|(k, &st)| {
                    let e = starts.get(k + 1).copied().unwrap_or(chars.len());
                    chars_string(&chars[st..e])
                })
                .collect();
            Ok(strs_value(vals))
        }
        _ => unreachable!("subcommand roster"),
    }
}

// ── ::tcl::unsupported::loadIcu / ::tcl::unsupported::icu::* ───────────

/// loadIcu 装载成功后动态注册的 icu::* 面（oracle tclIcu.c:1490 同形：
/// convertto/convertfrom/detect 需双库、converters/aliases/normalize
/// 仅 icuuc——rtcl 的 C 侧对应物在 [`icu_ffi`]（dlopen 系统 ICU），
/// 库缺席 = 不注册（oracle 同，.icu.test 的 icu 约束翻 0 = 跳过同形）。
/// N2/icu，2026-12-14：ARCH-TODO E2 的诚实桩退役——normalize/detect/
/// convertto/from/converters/aliases 全部走真 ICU（dlopen），Tcl 侧
/// tclToIcu/icuToTcl 归 icu.tcl（stdlib，约束②）。
macro_rules! icu_row {
    ($name:literal => $func:path, $help:literal) => {
        ($name, $func, "", $help)
    };
}

static ICU_DYNAMIC_COMMANDS: &[(&str, fn(&mut Interp, &[Value]) -> Result<Value>, &str, &str)] = &[
    icu_row!("::tcl::unsupported::icu::normalize" => super::icu_ffi::cmd_normalize, "ICU normalization"),
    icu_row!("::tcl::unsupported::icu::detect" => super::icu_ffi::cmd_detect, "Detect string encoding"),
    icu_row!("::tcl::unsupported::icu::convertto" => super::icu_ffi::cmd_convertto, "Convert to encoding"),
    icu_row!("::tcl::unsupported::icu::convertfrom" => super::icu_ffi::cmd_convertfrom, "Convert from encoding"),
    icu_row!("::tcl::unsupported::icu::converters" => super::icu_ffi::cmd_converters, "List available converters"),
    icu_row!("::tcl::unsupported::icu::aliases" => super::icu_ffi::cmd_aliases, "List converter aliases"),
];

/// `::tcl::unsupported::loadIcu` — tclIcu.c:1538 TclLoadIcuObjCmd：
/// 无参 → dlopen ICU + 注册 icu::* + 空结果；有参 → wrong args（oracle
/// 钉形 2026-12-05：`should be "::tcl::unsupported::loadIcu "`——usage
/// 空串仍带尾空格，Tcl_WrongNumArgs 渲染形）。库装载失败 = 不注册、
/// 不报错（oracle TclIcuInit 同——icu.test 的 icu 约束按命令缺席翻 0）。
pub fn cmd_load_icu(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 1 {
        return Err(iv(format!(
            "wrong # args: should be \"{} \"",
            args[0].as_str()
        )));
    }
    if !super::icu_ffi::icu_available() {
        // 库缺席：什么都不注册（oracle TclIcuInit 的 nopen==0 支）。
        return Ok(Value::empty());
    }
    for (name, func, usage, help) in ICU_DYNAMIC_COMMANDS {
        // 命名空间在席（oracle 的 Tcl_CreateObjCommandInNs 隐式建 ns
        // 同形）——info commands 的 pattern 解析按 ns 走查，缺 ns 时
        // `info commands ::tcl::unsupported::icu::*` 恒空。
        interp.ensure_ns_path("::tcl::unsupported::icu");
        if interp.cmd.builtin_insert(name.to_string(), *func).is_none() {
            interp.note_new_command(name);
        }
        interp
            .command_categories
            .insert(name.to_string(), crate::command::CommandCategory::Standard);
        interp.command_meta.insert(
            name.to_string(),
            crate::command::CommandMeta {
                usage,
                help,
                split: None,
            },
        );
        interp.invalidate(InvalidationReason::TableMutated);
    }
    Ok(Value::empty())
}
