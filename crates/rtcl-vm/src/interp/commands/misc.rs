//! Miscellaneous commands: set, expr, incr, unset, info, subst, append, disassemble.

use crate::error::{Error, Result};
use crate::interp::{Interp, InvalidationReason};
use crate::value::Value;
use crate::ErrorCode;
use rtcl_parser::Compiler;

use super::list::{set_error_code, tcl_err, tcl_get_int};
use crate::interp::error_code as ec;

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
            // Return flat list of all env vars: key val key val ...
            let mut list = Vec::new();
            // `vars_os` / `var_os` + lossy: `std::env::vars` and
            // `std::env::var` panic on a value that is not valid Unicode.
            for (k, v) in std::env::vars_os() {
                if is_impl_knob(&k) {
                    continue;
                }
                list.push(Value::from_str(&k.to_string_lossy()));
                list.push(Value::from_str(&v.to_string_lossy()));
            }
            Ok(Value::from_list(&list))
        }
        2 => {
            let key = args[1].as_str();
            if is_impl_knob(std::ffi::OsStr::new(key)) {
                return Err(Error::runtime(
                    format!("environment variable \"{}\" does not exist", key),
                    crate::error::ErrorCode::NotFound,
                ));
            }
            match std::env::var_os(key)
                .map(|v| v.to_string_lossy().into_owned())
                .ok_or(())
            {
                Ok(val) => Ok(Value::from_str(&val)),
                Err(_) => Err(Error::runtime(
                    format!("environment variable \"{}\" does not exist", key),
                    crate::error::ErrorCode::NotFound,
                )),
            }
        }
        3 => {
            let key = args[1].as_str();
            if is_impl_knob(std::ffi::OsStr::new(key)) {
                return Ok(args[2].clone()); // default
            }
            match std::env::var_os(key)
                .map(|v| v.to_string_lossy().into_owned())
                .ok_or(())
            {
                Ok(val) => Ok(Value::from_str(&val)),
                Err(_) => Ok(args[2].clone()), // default
            }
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
            let m = args[1].as_int().ok_or_else(|| {
                Error::runtime(
                    format!("expected integer but got \"{}\"", args[1].as_str()),
                    crate::error::ErrorCode::Generic,
                )
            })?;
            (0, m)
        }
        3 => {
            let lo = args[1].as_int().ok_or_else(|| {
                Error::runtime(
                    format!("expected integer but got \"{}\"", args[1].as_str()),
                    crate::error::ErrorCode::Generic,
                )
            })?;
            let hi = args[2].as_int().ok_or_else(|| {
                Error::runtime(
                    format!("expected integer but got \"{}\"", args[2].as_str()),
                    crate::error::ErrorCode::Generic,
                )
            })?;
            (lo, hi)
        }
        _ => return Err(crate::interp::usage::wrong_args("rand", 1, args.len())),
    };
    if max < min {
        return Err(Error::runtime(
            "Invalid arguments (max < min)",
            crate::error::ErrorCode::Generic,
        ));
    }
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
    if args.len() < 2 {
        return Err(crate::interp::usage::wrong_args("debug", 2, args.len()));
    }
    let sub = args[1].as_str();
    match sub {
        "refcount" => {
            // Always 1 for rtcl (Rust ownership model)
            Ok(Value::from_int(1))
        }
        "objcount" => {
            // Return 0 — Rust manages memory, no free-list
            Ok(Value::from_int(0))
        }
        "invstr" => {
            // No-op — Rust strings are immutable
            Ok(Value::empty())
        }
        "scriptlen" => {
            if args.len() != 3 {
                return Err(crate::interp::usage::wrong_args("debug scriptlen", 3, args.len()));
            }
            let compiled = rtcl_parser::Compiler::compile_script_with_options(
                args[2].as_str(),
                interp.raw_strings(),
            )
                .map_err(|e| Error::runtime(e.to_string(), crate::error::ErrorCode::Generic))?;
            Ok(Value::from_int(compiled.ops().len() as i64))
        }
        "exprlen" => {
            if args.len() != 3 {
                return Err(crate::interp::usage::wrong_args("debug exprlen", 3, args.len()));
            }
            let expr_script = format!("expr {{{}}}", args[2].as_str());
            let compiled = rtcl_parser::Compiler::compile_script_with_options(
                &expr_script,
                interp.raw_strings(),
            )
                .map_err(|e| Error::runtime(e.to_string(), crate::error::ErrorCode::Generic))?;
            Ok(Value::from_int(compiled.ops().len() as i64))
        }
        "show" => {
            if args.len() != 3 {
                return Err(crate::interp::usage::wrong_args("debug show", 3, args.len()));
            }
            let v = &args[2];
            let detail = format!("type=string, len={}, value={}", v.as_str().len(), v.as_str());
            Ok(Value::from_str(&detail))
        }
        "tainted" => {
            // List tainted variable names
            let mut names: Vec<Value> = interp.tainted_vars.keys()
                .map(|k| Value::from_str(k))
                .collect();
            names.sort_by(|a, b| a.as_str().cmp(b.as_str()));
            Ok(Value::from_list(&names))
        }
        _ => Err(Error::runtime(
            format!("unknown debug subcommand \"{}\": must be refcount, objcount, invstr, scriptlen, exprlen, show, or tainted", sub),
            crate::error::ErrorCode::Generic,
        )),
    }
}

// ---------- xtrace ----------

/// `xtrace callback` — Set/clear execution trace callback. Empty string disables.
pub fn cmd_xtrace(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 2 {
        return Err(crate::interp::usage::wrong_args("xtrace", 2, args.len()));
    }
    interp.trace.xtrace_callback = args[1].as_str().to_string();
    Ok(Value::empty())
}

/// const varName value — tclsh 9.1 (tclVar.c Tcl_ConstObjCmd): create
/// the variable and flag it constant; writes, unsets and incr error.
/// Re-const on an existing constant is a silent no-op; on an existing
/// non-constant it errors (TCL LOOKUP CONST).
pub fn cmd_const(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 3 {
        set_error_code(interp, ec::TCL_WRONGARGS);
        return Err(Error::wrong_args_with_usage(
            "const",
            3,
            args.len(),
            crate::interp::registry::usage("const"),
        ));
    }
    let name = args[1].as_str();
    if name.contains('(') {
        set_error_code(interp, ec::TCL_LOOKUP_CONST);
        return Err(tcl_err(format!(
            "can't make constant \"{}\": name refers to an element in an array",
            name
        )));
    }
    // An existing array cannot become a constant.
    if interp.is_array_semantic(name) {
        set_error_code(interp, ec::TCL_LOOKUP_CONST);
        return Err(tcl_err(format!(
            "can't make constant \"{}\": variable is array",
            name
        )));
    }
    if interp.var_exists_quiet(name) {
        if interp.is_const_marked(name) {
            return Ok(Value::empty());
        }
        set_error_code(interp, ec::TCL_LOOKUP_CONST);
        return Err(tcl_err(format!(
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
            set_error_code(interp, ec::TCL_LOOKUP_VARNAME);
            return Err(tcl_err(format!(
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
            "wrong # args: should be \"unicode subcommand ?arg ...?\"".to_string(),
        ));
    }
    let sub_word = args[1].as_str();
    // 前缀解析（ensemble 风格，与 oracle resolveSub 同律）。
    let mut sub: Option<&'static str> = None;
    let mut nsub = 0u8;
    for &cand in SUBS {
        if cand.starts_with(sub_word) {
            sub = Some(cand);
            nsub += 1;
        }
    }
    let sub = match (nsub, sub) {
        (1, Some(one)) => one,
        _ => {
            return Err(Error::Msg(format!(
                "unknown or ambiguous subcommand \"{}\": must be tonfc, tonfd, tonfkc, or tonfkd",
                sub_word
            )))
        }
    };
    let mut i = 2usize;
    let mut profile = "strict".to_string();
    while i + 1 < args.len() {
        if args[i].as_str() == "-profile" {
            let v = args[i + 1].as_str();
            if !matches!(v, "strict" | "replace") {
                return Err(Error::runtime(
                    format!(
                        "Invalid value \"{}\" supplied for option \"-profile\". Must be \"strict\" or \"replace\".",
                        v
                    ),
                    crate::error::ErrorCode::Generic,
                ));
            }
            profile = v.to_string();
            i += 2;
        } else {
            break;
        }
    }
    if i != args.len() - 1 {
        let _ = profile;
        return Err(Error::wrong_args_msg(format!(
            "wrong # args: should be \"unicode {} ?-profile PROFILE? STRING\"",
            sub
        )));
    }
    let form = match sub {
        "tonfc" => rtcl_unicode::normalize::NormalizeForm::Nfc,
        "tonfd" => rtcl_unicode::normalize::NormalizeForm::Nfd,
        "tonfkc" => rtcl_unicode::normalize::NormalizeForm::Nfkc,
        _ => rtcl_unicode::normalize::NormalizeForm::Nfkd,
    };
    let text = args[i].as_str();
    let mut first_surrogate: Option<(usize, u32)> = None;
    for (idx, c) in text.chars().enumerate() {
        if let Some(sur) = rtcl_unicode::surrogate_from_internal(c) {
            first_surrogate = Some((idx, sur));
            break;
        }
    }
    if let Some((idx, sur)) = first_surrogate {
        if profile == "strict" {
            super::list::set_error_code(interp, ec::TCL_ENCODING_ILLEGALSEQUENCE);
            return Err(Error::runtime(
                format!("unexpected character at index {}: 'U+{:06X}'", idx, sur),
                crate::error::ErrorCode::Generic,
            ));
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
pub fn cmd_zipfs(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    const SUBS: &[&str] = &[
        "canonical",
        "exists",
        "find",
        "info",
        "list",
        "lmkimg",
        "lmkzip",
        "mkimg",
        "mkkey",
        "mkzip",
        "mount",
        "mountdata",
        "root",
        "unmount",
    ];
    const SUBS_SPLIT: &[&str] = &[
        "canonical",
        "exists",
        "find",
        "info",
        "list",
        "lmkimg",
        "lmkzip",
        "mkimg",
        "mkkey",
        "mkzip",
        "mount",
        "mountdata",
        "root",
        "tcl_library_init",
        "unmount",
    ];
    if args.len() < 2 {
        return Err(Error::wrong_args_msg(
            "wrong # args: should be \"zipfs subcommand ?arg ...?\"".to_string(),
        ));
    }
    let split_invocation = args[0].as_str().contains("::zipfs::");
    let subs: &[&str] = if split_invocation { SUBS_SPLIT } else { SUBS };
    let sub_word = args[1].as_str();
    let normalized = if split_invocation && sub_word == "Find" {
        "find"
    } else {
        sub_word
    };
    let sub = if subs.contains(&normalized) {
        normalized
    } else {
        let matches: Vec<&str> = subs
            .iter()
            .copied()
            .filter(|s| s.starts_with(sub_word))
            .collect();
        match matches.as_slice() {
            [one] => *one,
            _ => {
                return Err(Error::Msg(format!(
                    "unknown or ambiguous subcommand \"{}\": must be canonical, exists, find, info, list, lmkimg, lmkzip, mkimg, mkkey, mkzip, mount, mountdata, root, or unmount",
                    sub_word
                )))
            }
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
            if args.len() != 2 {
                return Err(arg_err(""));
            }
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
            if args.len() < 3 || args.len() > 4 {
                return Err(arg_err("?mountpoint? filename"));
            }
            let (mp, filename) = if args.len() == 4 {
                match crate::zipfs::try_normalize_mountpoint(args[2].as_str()) {
                    Ok(m) => (m, args[3].as_str()),
                    Err(e) => return Err(Error::runtime(e, ErrorCode::Generic)),
                }
            } else {
                ("//zipfs:/".to_string(), args[2].as_str())
            };
            Ok(Value::from_str(&crate::zipfs::map_path_to_zipfs(
                &mp, filename,
            )))
        }
        "exists" => {
            if args.len() != 3 {
                return Err(arg_err("filename"));
            }
            Ok(Value::from_int(interp.zipfs.exists(args[2].as_str()) as i64))
        }
        "find" => {
            if args.len() != 3 {
                return Err(arg_err("directoryName"));
            }
            let script = format!(
                "::tcl::zipfs::find {}",
                crate::value::tcl_quote(args[2].as_str())
            );
            interp.eval(&script)
        }
        "info" => {
            if args.len() != 3 {
                return Err(arg_err("filename"));
            }
            let p = args[2].as_str();
            match interp.zipfs.info(p) {
                Some((target, size, comp, offset)) => Ok(Value::from_list(&[
                    Value::from_str(&target),
                    Value::from_int(size),
                    Value::from_int(comp),
                    Value::from_int(offset),
                ])),
                None => {
                    set_error_code(interp, &ec::posix("ENOENT", "no such file or directory"));
                    Err(Error::runtime(
                        format!("path \"{}\" not found in any zipfs volume", p),
                        ErrorCode::Generic,
                    ))
                }
            }
        }
        "list" => {
            if args.len() > 4 {
                return Err(arg_err("?(-glob|-regexp)? ?pattern?"));
            }
            let names = interp.zipfs.list_all();
            if args.len() == 2 {
                let vals: Vec<Value> = names.iter().map(|s| Value::from_str(s)).collect();
                return Ok(Value::from_list(&vals));
            }
            if args.len() == 3 {
                let pat = args[2].as_str();
                let vals: Vec<Value> = names
                    .iter()
                    .filter(|n| crate::interp::util::glob_match(pat, n))
                    .map(|s| Value::from_str(s))
                    .collect();
                return Ok(Value::from_list(&vals));
            }
            let opt = args[2].as_str();
            let pat = args[3].as_str();
            let which = {
                let exact = ["-glob", "-regexp"].iter().position(|o| *o == opt);
                match exact {
                    Some(i) => i,
                    None => {
                        let hits: Vec<usize> = ["-glob", "-regexp"]
                            .iter()
                            .enumerate()
                            .filter(|(_, o)| o.starts_with(opt))
                            .map(|(i, _)| i)
                            .collect();
                        match hits.as_slice() {
                            [i] => *i,
                            _ => {
                                let kind = if hits.len() > 1 { "ambiguous" } else { "bad" };
                                set_error_code(
                                    interp,
                                    &ec::lookup_index_option(&crate::value::tcl_quote(opt)),
                                );
                                return Err(Error::runtime(
                                    format!(
                                        "{} option \"{}\": must be -glob or -regexp",
                                        kind, opt
                                    ),
                                    ErrorCode::InvalidOp,
                                ));
                            }
                        }
                    }
                }
            };
            if which == 0 {
                let vals: Vec<Value> = names
                    .iter()
                    .filter(|n| crate::interp::util::glob_match(pat, n))
                    .map(|s| Value::from_str(s))
                    .collect();
                return Ok(Value::from_list(&vals));
            }
            #[cfg(any(feature = "regexp", feature = "regexp-lite"))]
            {
                let eng = super::regexp_cmds::compile_engine_cached(
                    interp, pat, false, false, false, false,
                )
                .map_err(Error::Msg)?;
                let vals: Vec<Value> = names
                    .iter()
                    .filter(|n| eng.is_match(n))
                    .map(|s| Value::from_str(s))
                    .collect();
                Ok(Value::from_list(&vals))
            }
            #[cfg(not(any(feature = "regexp", feature = "regexp-lite")))]
            {
                let _ = pat;
                Ok(Value::empty())
            }
        }
        "mount" => {
            if args.len() > 5 {
                return Err(arg_err("?zipfile? ?mountpoint? ?password?"));
            }
            if args.len() == 2 {
                let mut out = Vec::new();
                for (mp, tgt) in interp.zipfs.mount_pairs() {
                    out.push(Value::from_str(&mp));
                    out.push(Value::from_str(&tgt));
                }
                return Ok(Value::from_list(&out));
            }
            if args.len() == 3 {
                let mp = match crate::zipfs::try_normalize_mountpoint(args[2].as_str()) {
                    Ok(m) => m,
                    Err(e) => return Err(Error::runtime(e, ErrorCode::Generic)),
                };
                let tgt = interp.zipfs.mount_target(&mp);
                return Ok(Value::from_str(&tgt));
            }
            let src = args[2].as_str();
            let mp_raw = args[3].as_str();
            let mp = match crate::zipfs::try_normalize_mountpoint(mp_raw) {
                Ok(m) => m,
                Err(e) => return Err(Error::runtime(e, ErrorCode::Generic)),
            };
            let password = if args.len() == 5 {
                Some(args[4].as_str().to_string())
            } else {
                None
            };
            let src_norm = super::io::normalize_file_path(interp, src);
            let data = if crate::zipfs::is_zipfs_path(&src_norm) {
                interp.zipfs.read_file(&src_norm).map_err(|e| {
                    Error::runtime(
                        format!("couldn't open \"{}\": {}", src_norm, e),
                        ErrorCode::Io,
                    )
                })?
            } else {
                match interp.host.host_fs.read_file_bytes(&src_norm) {
                    Ok(d) => d,
                    Err(e) => {
                        let text = super::io::io_error_text(&e, "no such file or directory");
                        if let Some((_, name)) = e.raw_os_error().and_then(super::io::errno_text) {
                            set_error_code(interp, &ec::posix(name, &text));
                        }
                        return Err(Error::runtime(
                            format!("couldn't open \"{}\": {}", src_norm, text),
                            ErrorCode::Io,
                        ));
                    }
                }
            };
            if data.len() < 22 {
                return Err(Error::runtime(
                    format!(
                        "couldn't open \"{}\": truncated file: invalid argument",
                        src_norm
                    ),
                    ErrorCode::Io,
                ));
            }
            let canon = interp
                .zipfs
                .mount_archive(data, &mp, &src_norm, password.as_deref(), true)
                .map_err(|e| Error::runtime(e, ErrorCode::Generic))?;
            Ok(Value::from_str(&canon))
        }
        "mountdata" => {
            if args.len() != 4 {
                return Err(arg_err("data mountpoint"));
            }
            let mp_raw = args[3].as_str();
            let mp = match crate::zipfs::try_normalize_mountpoint(mp_raw) {
                Ok(m) => m,
                Err(e) => return Err(Error::runtime(e, ErrorCode::Generic)),
            };
            let data = value_to_zip_bytes(&args[2]);
            let canon = interp
                .zipfs
                .mount_buffer(data, &mp, None)
                .map_err(|e| Error::runtime(e, ErrorCode::Generic))?;
            Ok(Value::from_str(&canon))
        }
        "unmount" => {
            if args.len() != 3 {
                return Err(arg_err("mountpoint"));
            }
            interp
                .zipfs
                .unmount(args[2].as_str())
                .map_err(|e| Error::runtime(e, ErrorCode::Generic))?;
            Ok(Value::empty())
        }
        "mkkey" => {
            if args.len() != 3 {
                return Err(arg_err("password"));
            }
            let out = crate::zipfs::mkkey(args[2].as_str())
                .map_err(|e| Error::runtime(e, ErrorCode::Generic))?;
            if out.is_empty() {
                Ok(Value::empty())
            } else {
                Ok(Value::from_bytes(out))
            }
        }
        "mkzip" | "lmkzip" | "mkimg" | "lmkimg" => {
            if interp.sub.is_safe {
                return Err(Error::runtime(
                    "operation not permitted in a safe interpreter",
                    ErrorCode::Generic,
                ));
            }
            let is_img = sub == "mkimg" || sub == "lmkimg";
            let mapping = sub == "lmkzip" || sub == "lmkimg";
            let usage = match sub {
                "mkzip" => "outfile indir ?strip? ?password?",
                "lmkzip" => "outfile inlist ?password?",
                "mkimg" => "outfile indir ?strip? ?password? ?infile?",
                _ => "outfile inlist ?password? ?infile?",
            };
            let (min_len, max_len) = match sub {
                "mkzip" => (4, 6),
                "lmkzip" => (4, 5),
                "mkimg" => (4, 7),
                _ => (4, 6),
            };
            if args.len() < min_len || args.len() > max_len {
                return Err(arg_err(usage));
            }
            let outfile = args[2].as_str().to_string();
            let input = args[3].as_str().to_string();
            let (strip, password, infile) = match sub {
                "mkzip" => (
                    args.get(4).map(|v| v.as_str().to_string()),
                    args.get(5).map(|v| v.as_str().to_string()),
                    None,
                ),
                "lmkzip" => (None, args.get(4).map(|v| v.as_str().to_string()), None),
                "mkimg" => (
                    args.get(4).map(|v| v.as_str().to_string()),
                    args.get(5).map(|v| v.as_str().to_string()),
                    args.get(6).map(|v| v.as_str().to_string()),
                ),
                _ => (
                    None,
                    args.get(4).map(|v| v.as_str().to_string()),
                    args.get(5).map(|v| v.as_str().to_string()),
                ),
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
        _ => Err(Error::runtime(
            format!("zipfs {} not supported in this build", sub),
            ErrorCode::Generic,
        )),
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
    // Collect (path, archive-name) pairs.
    let mut pairs: Vec<(String, String)> = Vec::new();
    if mapping {
        let list_val = Value::from_str(input);
        let elems = list_val
            .as_list()
            .ok_or_else(|| Error::runtime("need even number of elements", ErrorCode::Generic))?;
        if elems.len() % 2 != 0 {
            return Err(Error::runtime(
                "need even number of elements",
                ErrorCode::Generic,
            ));
        }
        if elems.is_empty() {
            return Err(Error::runtime("empty archive", ErrorCode::Generic));
        }
        let mut i = 0;
        while i + 1 < elems.len() {
            pairs.push((
                elems[i].as_str().to_string(),
                elems[i + 1].as_str().to_string(),
            ));
            i += 2;
        }
    } else {
        let script = format!("::tcl::zipfs::find {}", crate::value::tcl_quote(input));
        let list_val = interp.eval(&script)?;
        let elems = list_val.as_list().unwrap_or_default();
        if elems.is_empty() {
            return Err(Error::runtime("empty archive", ErrorCode::Generic));
        }
        for el in elems {
            pairs.push((el.as_str().to_string(), String::new()));
        }
    }
    let strip_s = strip.unwrap_or("");
    let mut sources: Vec<crate::zipfs::ZipAddSource> = Vec::new();
    for (path, direct_name) in pairs {
        let name = if mapping {
            direct_name.trim_start_matches('/').to_string()
        } else {
            let mut n = path.as_str();
            if !strip_s.is_empty() {
                if n.len() <= strip_s.len() || !n.starts_with(strip_s) {
                    continue;
                }
                n = &n[strip_s.len()..];
            }
            n.trim_start_matches('/').to_string()
        };
        if name.is_empty() {
            continue;
        }
        let zip_path = super::io::zipfs_path_of(interp, &path);
        let (bytes, mtime, is_dir) = if let Some(zp) = zip_path {
            let st = interp.zipfs.stat(&zp);
            let is_dir = st.as_ref().map(|s| s.is_dir).unwrap_or(false);
            if is_dir {
                continue;
            }
            let bytes = interp.zipfs.read_file(&zp).map_err(|e| {
                Error::runtime(format!("couldn't read \"{}\": {}", path, e), ErrorCode::Io)
            })?;
            let mt = st.map(|s| s.mtime).unwrap_or_else(crate::zipfs::now_secs);
            (bytes, mt, false)
        } else {
            let p = super::io::normalize_file_path(interp, &path);
            let meta = match interp.host.host_fs.stat_full(&p, true) {
                Ok(m) => m,
                Err(e) => {
                    let text = super::io::io_error_text(&e, "no such file or directory");
                    return Err(Error::runtime(
                        format!("couldn't read \"{}\": {}", path, text),
                        ErrorCode::Io,
                    ));
                }
            };
            if meta.is_dir {
                continue;
            }
            let bytes = interp.host.host_fs.read_file_bytes(&p).map_err(|e| {
                let text = super::io::io_error_text(&e, "i/o error");
                Error::runtime(
                    format!("couldn't read \"{}\": {}", path, text),
                    ErrorCode::Io,
                )
            })?;
            let mt = meta.mtime;
            (bytes, mt, false)
        };
        let _ = is_dir;
        sources.push(crate::zipfs::ZipAddSource {
            name,
            data: bytes,
            mtime,
        });
    }
    let mut prefix: Vec<u8> = Vec::new();
    if is_img {
        let img = match infile {
            Some(p) => {
                if let Some(zp) = super::io::zipfs_path_of(interp, p) {
                    interp.zipfs.read_file(&zp).unwrap_or_default()
                } else {
                    let pn = super::io::normalize_file_path(interp, p);
                    interp.host.host_fs.read_file_bytes(&pn).map_err(|e| {
                        let text = super::io::io_error_text(&e, "no such file or directory");
                        Error::runtime(format!("couldn't open \"{}\": {}", p, text), ErrorCode::Io)
                    })?
                }
            }
            None => {
                let exe = std::env::current_exe()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_default();
                interp
                    .host
                    .host_fs
                    .read_file_bytes(&exe)
                    .unwrap_or_default()
            }
        };
        let (pre, _old_pass) = crate::zipfs::image_prefix_of(&img);
        prefix = pre;
    }
    let pw_bytes: Option<&[u8]> = password.map(|s| s.as_bytes()).filter(|b| !b.is_empty());
    let blob = crate::zipfs::build_archive(&sources, pw_bytes, &prefix)
        .map_err(|e| Error::runtime(e, ErrorCode::Generic))?;
    let out_path = if let Some(zp) = super::io::zipfs_path_of(interp, outfile) {
        let _ = zp;
        return Err(Error::runtime(
            "operation not supported",
            ErrorCode::Generic,
        ));
    } else {
        super::io::normalize_file_path(interp, outfile)
    };
    let spec = crate::host::VfsOpenSpec {
        write: true,
        create: true,
        truncate: true,
        ..Default::default()
    };
    let mut f = interp
        .host
        .host_fs
        .open(&out_path, "w", &spec, 0o666)
        .map_err(|e| {
            let text = super::io::io_error_text(&e, "i/o error");
            let msg = format!("couldn't open \"{}\": {}", outfile, text);
            if let Some((_, name)) = e.raw_os_error().and_then(super::io::errno_text) {
                set_error_code(interp, &ec::posix(name, &text));
            }
            Error::runtime(msg, ErrorCode::Io)
        })?;
    let mut pos = 0usize;
    while pos < blob.len() {
        let n = f.write(&blob[pos..]).map_err(|e| {
            let text = super::io::io_error_text(&e, "i/o error");
            Error::runtime(format!("write error: {}", text), ErrorCode::Io)
        })?;
        if n == 0 {
            return Err(Error::runtime(
                "write error: short write".to_string(),
                ErrorCode::Io,
            ));
        }
        pos += n;
    }
    let _ = f.flush();
    let _ = f.close();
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
            crate::value::tcl_quote(invoked)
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
                return Err(Error::runtime(e.message, ErrorCode::Generic));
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
    let vals: Vec<Value> = items.iter().map(|s| Value::from_str(s)).collect();
    let out = Value::from_list(&vals);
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
    if args.len() < 2 {
        return Err(Error::wrong_args("expr", 2, args.len()));
    }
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

/// `tcl::mathop::+ ?value ...?`: fold operands with expr's numeric `+`
/// (ints stay ints, overflow promotes to double, any float forces float).
pub fn cmd_mathop_plus(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let _ = interp;
    let mut acc = Value::from_int(0);
    for arg in &args[1..] {
        acc = mathop_add(&acc, arg)?;
    }
    Ok(acc)
}

fn mathop_add(a: &Value, b: &Value) -> Result<Value> {
    // bignum 路由（expr_ops::numeric_binop 同源——i64 溢出不再退 f64
    //，走 BigInt 保精度。mathop-1.9 钉形：+ 1000000000000000000000 2 3
    // = 1000000000000000000005（rtcl 曾 1e+21））。
    crate::types::expr_ops::numeric_binop(a, b, '+')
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
    if args.len() < 2 || args.len() > 3 {
        return Err(Error::wrong_args("incr", 2, args.len()));
    }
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
            if crate::interp::vars::is_type_conflict(&e) {
                return Err(e);
            }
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

/// A command key's namespace and simple name: keys split at their last
/// `::` (`::e1::c1` → `::e1`, `c1`; `tcl::mathop::+` → `::tcl::mathop`,
/// `+`), unqualified keys live in `::`.
#[allow(dead_code)]
fn split_key_ns(key: &str) -> (String, String) {
    match key.strip_prefix("::") {
        Some(rest) => match rest.rfind("::") {
            None => ("::".to_string(), rest.to_string()),
            Some(i) => (format!("::{}", &rest[..i]), rest[i + 2..].to_string()),
        },
        None => match key.rfind("::") {
            Some(i) => (format!("::{}", &key[..i]), key[i + 2..].to_string()),
            None => ("::".to_string(), key.to_string()),
        },
    }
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
        interp
            .syms
            .borrow()
            .get(interp.current_namespace)
            .to_string()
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
        None => (
            interp
                .syms
                .borrow()
                .get(interp.current_namespace)
                .to_string(),
            None,
            false,
        ),
        Some(p) => match resolve_info_pattern(interp, p) {
            None => return Ok(Value::from_list(&[])),
            Some(pi) => pi,
        },
    };

    // 表序枚举（ARCH-TODO §5 step-2 / B1-a，2026-12-06）：统一命令表
    // 的每命名空间序表直接给出尾名的 Tcl 迭代序（桶 0..N 链头→尾）
    // ——旧 command_order 账本 + dedup-to-last + tcl_order 重放退役。
    // 活性由注册/注销漏斗保证（键四表全死即摘链，序表无墓碑）；kind
    // 过滤（info procs 面 = 非 commands 子表在席）与 rtcl 扩展命令
    // 隐藏面（::oo::define::property 等——oracle 清单无此名，oo22 k4/
    // oo4 p5 钉形；A1 语义原样）在枚举端按律应用。键形按注册原形
    // 记账（全局裸键 / 限定键并存）：序表项重构全限定形后双形探测，
    // 与旧 live() 的 alt-form 检查同律。
    let listed_kind = |full: &str| -> bool {
        let hit = |k: &str| {
            (interp.cmd.proc_contains(k)
                || interp.cmd.alias_contains(k)
                || interp.cmd.ensemble_contains(k)
                || (builtins
                    && (interp.cmd.builtin_contains(k)
                        // X5：对象/类命令面（oracle V2 钉形——`info
                        // commands` 列对象命令，`info procs` 不列）。
                        || interp.cmd.object_contains(k))))
                && !interp.oo.oo_hidden_ns_cmds.contains(k)
        };
        hit(full) || (full.starts_with("::") && hit(&full[2..]))
    };
    // (full key, tail) 对：尾名来自序表（tclsh 的命名空间表本就按尾
    // 名散列——每 ns 一张序表即其精确同构），全键形重构（渲染面
    // specific pattern 需要——旧账本双形键渲染后同形，misc 单测/探针
    // 钉形）。
    let mut eff_keys: Vec<(String, String)> = Vec::new();
    let mut glob_keys: Vec<(String, String)> = Vec::new();
    let push_table = |ns: &str, out: &mut Vec<(String, String)>| {
        for tail in interp.cmd.order_tails(ns) {
            let full = if ns == "::" {
                format!("::{}", tail)
            } else {
                format!("{}::{}", ns, tail)
            };
            if listed_kind(&full) {
                out.push((full, tail.to_string()));
            }
        }
    };
    push_table(&eff, &mut eff_keys);
    // `namespace path` entries are visible to `info commands`/`info procs`
    // after the current namespace's own table (tclsh's path walk in
    // InfoCommandsCmd); tail dedupe keeps the local definition first.
    let path_ns: Vec<String> = interp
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
    // oo 对象 ns 的虚拟 `my`/`myclass` 合成面（oracle 钉形：清单含
    // 二者，序 = 与真键同表的哈希力学——oo22 p4/p9：`myclass my`）。
    // 旧实现把合成尾并进 eff_keys 后统一过 tcl_order 重放；表序时代
    // 真键已居桶序，合成尾仍在表外——加入后须**再重放一次**才能落
    // 同一力学位（纯合成面 = tcl_order([my, myclass]) = `myclass my`
    // 逐位）。
    let mut synthetic = false;
    if builtins && interp.oo.has_virtual_my(&eff) && !eff_keys.iter().any(|(_, t)| t == "my") {
        eff_keys.push((format!("{}::my", eff), "my".to_string()));
        synthetic = true;
    }
    if builtins && interp.oo.is_object_ns(&eff) && !eff_keys.iter().any(|(_, t)| t == "myclass") {
        eff_keys.push((format!("{}::myclass", eff), "myclass".to_string()));
        synthetic = true;
    }
    if synthetic {
        let ordered: Vec<String> =
            crate::interp::tclhash::tcl_order(eff_keys.iter().map(|(_, t)| t.as_str()))
                .into_iter()
                .map(String::from)
                .collect();
        let mut by_tail: crate::interp::varmap::FxHashedMap<String, (String, String)> =
            crate::interp::varmap::FxHashedMap::default();
        for (full, tail) in std::mem::take(&mut eff_keys) {
            let t = tail.clone();
            by_tail.entry(t).or_insert((full, tail));
        }
        eff_keys = ordered
            .into_iter()
            .filter_map(|t| by_tail.remove(&t))
            .collect();
    }
    let mut out: Vec<Value> = Vec::new();
    let mut listed: crate::interp::varmap::FxHashedSet<String> =
        crate::interp::varmap::FxHashedSet::default();
    let push_matched = |keys: &[(String, String)],
                        out: &mut Vec<Value>,
                        listed: &mut crate::interp::varmap::FxHashedSet<String>,
                        simple: Option<&String>,
                        specific: bool| {
        // The fully-qualified key each tail came from — the first one, as
        // a search of `keys` found it, but found once.
        let mut first_of: crate::interp::varmap::FxHashedMap<&str, &str> =
            crate::interp::varmap::fx_map_with_cap(keys.len());
        for (full, tail) in keys {
            first_of
                .entry(tail.as_str())
                .or_insert_with(|| full.as_str());
        }
        // 表序直读（§5 step-2）：序表给出的尾名已是 Tcl 迭代序
        // （增量维护 = 同一力学），重放退役。
        for tail in keys.iter().map(|(_, t)| t.as_str()) {
            if let Some(sp) = simple {
                if !super::super::glob_match(sp, tail) {
                    continue;
                }
            }
            if listed.insert(tail.to_string()) {
                // `::`-bearing patterns render the fully-qualified key
                // (tclsh's InfoCommandsCmd); bare patterns the tail.
                let rendered = if specific {
                    match first_of.get(tail).copied() {
                        Some(full) if full.starts_with("::") => full.to_string(),
                        // perf-lint:expect(PERF012, reason = "name qualification construction — once per lookup")
                        Some(full) => format!("::{}", full),
                        None => tail.to_string(),
                    }
                } else {
                    tail.to_string()
                };
                out.push(Value::from_str(&rendered));
            }
        }
    };
    push_matched(&eff_keys, &mut out, &mut listed, simple.as_ref(), specific);
    // Non-global effective namespace, unqualified pattern: merge in global
    // commands that aren't hidden by a local one (global table's own
    // replay order).
    if merge_globals && eff != "::" && !specific {
        push_matched(&glob_keys, &mut out, &mut listed, simple.as_ref(), false);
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
    const EXACT_KNOWN: &[&str] = &[
        "args",
        "body",
        "cmdcount",
        "commands",
        "complete",
        "exists",
        "globals",
        "hostname",
        "level",
        "locals",
        "nameofexecutable",
        "patchlevel",
        "library",
        "procs",
        "script",
        "vars",
        "alias",
        "aliases",
        "channels",
        "version",
        "help",
        "returncodes",
        "usage",
        "frame",
        "stacktrace",
        "references",
        "tainted",
        "statics",
        "source",
        "constant",
        "consts",
        "cmdtype",
        "coroutine",
    ];
    if EXACT_KNOWN.contains(&sub_raw) {
        return Ok(sub_raw.to_string());
    }
    let matches: Vec<&str> = crate::interp::cmd_meta::INFO_CANONICAL
        .iter()
        .copied()
        .filter(|s| s.starts_with(sub_raw))
        .collect();
    match matches.as_slice() {
        [one] => Ok((*one).to_string()),
        _ => {
            let list = crate::interp::cmd_meta::INFO_CANONICAL.join(", ").replacen(
                ", vars",
                ", or vars",
                1,
            );
            Err(Error::runtime(
                format!(
                    "unknown or ambiguous subcommand \"{}\": must be {}",
                    sub_raw, list
                ),
                crate::error::ErrorCode::NotFound,
            ))
        }
    }
}

pub fn cmd_info(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(Error::wrong_args("info", 2, args.len()));
    }

    let subcmd = resolve_info_subcmd(args[1].as_str())?;
    match subcmd.as_str() {
        "cmdcount" => {
            if args.len() != 2 {
                return Err(Error::wrong_args_with_usage(
                    "info cmdcount",
                    2,
                    args.len(),
                    "",
                ));
            }
            Ok(Value::from_int(interp.cmd_count as i64))
        }
        // `info errorstack ?interp?`（9.1 TIP 482）：当前/子解释器最近
        // 一次错误的内核错误栈，形与 -errorstack 选项同源。
        "errorstack" => {
            if args.len() > 3 {
                return Err(Error::wrong_args_with_usage(
                    "info errorstack",
                    2,
                    args.len(),
                    "?interp?",
                ));
            }
            match args.get(2).map(|v| v.as_str()) {
                None => Ok(Value::from_str(&interp.error_stack_render())),
                Some(name) if name.is_empty() => Ok(Value::from_str(&interp.error_stack_render())),
                Some(name) => match interp.sub.child_interps.get(name) {
                    Some(Some(child)) => Ok(Value::from_str(&child.error_stack_render())),
                    _ => {
                        crate::interp::commands::list::set_error_code(
                            interp,
                            &ec::lookup_interp(&name),
                        );
                        Err(Error::runtime(
                            format!("could not find interpreter \"{name}\""),
                            crate::error::ErrorCode::NotFound,
                        ))
                    }
                },
            }
        }
        "commands" => {
            if args.len() > 3 {
                return Err(Error::wrong_args_with_usage(
                    "info commands",
                    1,
                    args.len(),
                    "?pattern?",
                ));
            }
            let pattern = if args.len() > 2 {
                Some(args[2].as_str())
            } else {
                None
            };
            list_commands(interp, pattern)
        }
        "procs" => {
            if args.len() > 3 {
                return Err(Error::wrong_args_with_usage(
                    "info procs",
                    1,
                    args.len(),
                    "?pattern?",
                ));
            }
            let pattern = if args.len() > 2 {
                Some(args[2].as_str())
            } else {
                None
            };
            // Import aliases count as procs (tclsh's TclGetOriginalCommand
            // check); unlike `info commands`, `info procs` never merges in
            // the global namespace's procs.
            list_commands_in(interp, pattern, false, false)
        }
        "exists" => {
            if args.len() != 3 {
                return Err(Error::wrong_args_with_usage(
                    "info exists",
                    2,
                    args.len(),
                    "varName",
                ));
            }
            let name = args[2].as_str().to_string();
            Ok(Value::from_bool(interp.exists_firing(&name)))
        }
        "vars" => {
            if args.len() > 3 {
                return Err(Error::wrong_args_with_usage(
                    "info vars",
                    1,
                    args.len(),
                    "?pattern?",
                ));
            }
            let pattern = if args.len() > 2 {
                Some(args[2].as_str())
            } else {
                None
            };
            // A leading "::" in the pattern is scope qualification, not part
            // of the stored (canonical) key — but it does ask for qualified
            // results (tclsh: `info vars ::err*` → `::errorCode ...`).
            let (match_pat, qualified) = match pattern {
                Some(p) => (Some(p.strip_prefix("::").unwrap_or(p)), p.starts_with("::")),
                None => (None, false),
            };
            // Pick the TABLE the query addresses, collect its live
            // entries as (stored key, table tail), and replay the tails
            // through the Tcl hash mechanics — tclsh's per-namespace var
            // tables hash the short name, so the tail is the hash input.
            //   - `::`-qualified pattern → the named namespace's table
            //     (frame locals never carry a qualified name);
            //   - inside a proc → the frame's table;
            //   - inside `namespace eval nn` → ::nn's table;
            //   - bare at global → ::'s table.
            // Inside a `namespace eval` body there is no proc variable
            // frame, even when a proc called it: the body's tables are
            // listed (see `var_frame_idx`).
            let in_ns = interp.var_frame_idx().is_none()
                && interp.syms.borrow().get(interp.current_namespace) != "::";
            // X7/N6.5（oracle 钉形 2026-12-07）：无值占位不可列（trace
            // 占位/upvar 目标对 info vars 静默直到有值）——可列域 =
            // 有值 ∪ 数组 ∪ variable 声明 ∪ **链接别名**（oracle V3
            // 钉形：ns 体 `upvar 0 t al` 的 al 照列——链接条目是真表
            // 项；var_link_matrix V3 回归钉形）。帧臂不过滤（链接名
            // 照列，tclsh AppendLocals includeLinks）。
            let var_listed = |interp: &Interp, k: &str, table_ns: &str| -> bool {
                interp.global_get(k).is_some()
                    || interp.global_is_array(k)
                    || interp.var_arena.root().link_of(k).is_some()
                    || interp
                        .ns
                        .namespaces
                        .get(table_ns)
                        .is_some_and(|info| info.variables.contains(k))
            };
            let ns_prefix = if in_ns {
                Some(format!(
                    "{}::",
                    &interp.syms.borrow().get(interp.current_namespace)[2..]
                ))
            } else {
                None
            };
            let mut entries: Vec<(String, String)> = Vec::new();
            let mut table_ns: Option<String> = None;
            // 非全局 ns 语境的全局 fallback 分界（tclsh InfoVarsCmd：
            // 可见集 = 当前 ns 表 + :: 表，IVP/IVQ 钉形——前段当前表
            // hash 序、后段全局表 hash 序分段拼接）。
            let global_split: Option<usize> = None;
            // A relative pattern carrying `::` (n::* at global) names a
            // namespace's table just like a qualified one; results
            // render qualified (tclsh: `info vars n::*` → `::n::v`).
            let qualified = qualified || match_pat.map(|p| p.contains("::")).unwrap_or(false);
            // The :: table's keys in hash order (live, each once at its
            // last occurrence — `global_var_order`).
            if qualified {
                // Walk the pattern's `::` qualifiers to the target table.
                let stripped = pattern.unwrap().trim_start_matches(':').to_string();
                let target_ns = match stripped.rfind("::") {
                    Some(i) => format!("::{}", &stripped[..i]),
                    None => "::".to_string(),
                };
                // No `namespaces.contains_key` gate: unset traces can
                // run while the namespace itself is already deleted
                // (trace-18.4) — the var table still answers.
                {
                    let prefix = if target_ns == "::" {
                        String::new()
                    } else {
                        format!("{}::", &target_ns[2..])
                    };
                    for k in interp.global_var_order() {
                        let tail = match k.strip_prefix(prefix.as_str()) {
                            Some(t) if !t.contains("::") => t.to_string(),
                            _ => continue,
                        };
                        if !var_listed(interp, k, &target_ns) {
                            continue;
                        }
                        entries.push((k.to_string(), tail));
                    }
                    table_ns = Some(target_ns);
                }
            } else if interp.var_frame().is_some() {
                // Compiled locals first (slot-table order, parameters
                // first), then the frame's dynamic table in Tcl hash
                // order; `global`/`upvar`/`variable` links are frame
                // hash entries and list among the dynamic names (tclsh
                // AppendLocals includeLinks=true).  Read straight off
                // the slots — no degrade.
                for name in interp.list_frame_locals(true) {
                    entries.push((name.clone(), name));
                }
            } else if let Some(pfx) = &ns_prefix {
                // Namespace scope: that namespace's own table ONLY。
                // 9.1 oracle 实测（2026-12-04，q114b 钉形）：子 ns 体
                // 内 info vars 不含全局表（8.6 时代"ns 表 + 全局裸名"
                // fallback 已退役——ns2-sees-g1 为空、ns3-vars-g = 0）。
                for k in interp.global_var_order() {
                    let tail = match k.strip_prefix(pfx.as_str()) {
                        Some(t) if !t.contains("::") => t.to_string(),
                        _ => continue,
                    };
                    let table_ns = format!("::{}", &pfx[..pfx.len() - 2]);
                    if !var_listed(interp, k, &table_ns) {
                        continue;
                    }
                    entries.push((k.to_string(), tail));
                }
                let _ = global_split;
            } else {
                for k in interp.global_var_order() {
                    if !k.contains("::") && var_listed(interp, k, "::") {
                        entries.push((k.to_string(), k.to_string()));
                    }
                }
            }
            // Frame tables iterate in insertion order (compiled locals
            // array); global/ns tables replay the hash mechanics.
            // ns 语境的全局 fallback 分段重放：当前表 hash 序在前、
            // :: 表 hash 序在后（tclsh InfoVarsCmd 的双表遍历序——
            // IVQ 钉形 A: `bb cc aa` + 全局段）。
            let ordered_tails: Vec<&str> = if interp.var_frame().is_some() && !qualified {
                entries.iter().map(|(_, t)| t.as_str()).collect()
            } else if let Some(split) = global_split {
                let mut o = super::super::tclhash::tcl_order(
                    entries[..split].iter().map(|(_, t)| t.as_str()),
                );
                o.extend(super::super::tclhash::tcl_order(
                    entries[split..].iter().map(|(_, t)| t.as_str()),
                ));
                o
            } else {
                super::super::tclhash::tcl_order(entries.iter().map(|(_, t)| t.as_str()))
            };
            // The stored name each listed tail came from (the first entry
            // with that tail, as a search of `entries` found it — for
            // every tail, which made `info vars` quadratic).
            let mut stored_of: crate::interp::varmap::FxHashedMap<&str, &str> =
                crate::interp::varmap::fx_map_with_cap(entries.len());
            for (stored, tail) in &entries {
                stored_of
                    .entry(tail.as_str())
                    .or_insert_with(|| stored.as_str());
            }
            let mut vars: Vec<Value> = Vec::new();
            let mut listed: crate::interp::varmap::FxHashedSet<String> =
                crate::interp::varmap::FxHashedSet::default();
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
                    let hit = super::super::glob_match(p, rel)
                        || (p.contains("::")
                            && (super::super::glob_match(p, name)
// perf-lint:expect(PERF012, reason = "name qualification construction — once per lookup")
                                || super::super::glob_match(p, &format!("::{}", name))));
                    if !hit {
                        continue;
                    }
                }
                // Bare `info vars` at the global level lists only true
                // globals (namespace-old-7.4/7.7); a pattern re-enables
                // qualified matching below.
                if table_ns.is_none()
                    && ns_prefix.is_none()
                    && !qualified
                    && match_pat.is_none()
                    && name.contains("::")
                {
                    continue;
                }
                // Report qualified when the pattern asked for it (`info-19.9`),
                // or when the variable belongs to another namespace.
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
            Ok(Value::from_list(&vars))
        }
        "globals" => {
            if args.len() > 3 {
                return Err(Error::wrong_args_with_usage(
                    "info globals",
                    1,
                    args.len(),
                    "?pattern?",
                ));
            }
            let pattern = if args.len() > 2 {
                Some(args[2].as_str())
            } else {
                None
            };
            let match_pat = pattern.map(|p| {
                if p.starts_with("::") {
                    p.trim_start_matches(':')
                } else {
                    p
                }
            });
            // :: var table in Tcl hash order: replay the insertion log
            // (bare names only — namespace variables are not globals,
            // tclsh: `info globals q::*` on a namespace var returns
            // empty).
            let names: Vec<&str> = interp
                .global_var_order()
                .into_iter()
                .filter(|name| !name.contains("::"))
                // X7/N6.5（oracle 钉形 2026-12-07）：无值占位不可列——
                // trace 占位（zz）/upvar 目标（nosuch）对 info vars/
                // globals 静默，直到有值（写后 unset 即消——oracle
                // B/C/D 钉形）。可列域 = 有值 ∪ 数组 ∪ variable 声明。
                .filter(|name| {
                    interp.global_get(name).is_some()
                        || interp.global_is_array(name)
                        || interp
                            .ns
                            .namespaces
                            .get("::")
                            .is_some_and(|info| info.variables.contains(*name))
                })
                .collect();
            let vars: Vec<Value> = super::super::tclhash::tcl_order(names.iter().copied())
                .into_iter()
                .filter(|name| {
                    match_pat
                        .map(|p| super::super::glob_match(p, name))
                        .unwrap_or(true)
                })
                .map(Value::from_str)
                .collect();
            Ok(Value::from_list(&vars))
        }
        "body" => {
            if args.len() != 3 {
                return Err(Error::wrong_args_with_usage(
                    "info body",
                    3,
                    args.len(),
                    "procname",
                ));
            }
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
            if let Some(key) = resolve_proc_key(interp, name) {
                // X15/info-30（oracle 续行律 2026-12-08）：info body =
                // **cooked** 词值（`\\`+`\n`+随缘空白 → 单空格——oracle
                // len 28 钉形；编译体 = RAW 分离存储 body_braced 旗）。
                let def = interp.cmd.proc_get(&key).expect("proc 键在席");
                let rendered = if def.body_braced {
                    super::proc::cook_body_value(&def.body)
                } else {
                    def.body.to_string()
                };
                Ok(Value::from_str(&rendered))
            } else {
                Err(Error::runtime(
                    format!("\"{}\" isn't a procedure", name),
                    crate::error::ErrorCode::NotFound,
                ))
            }
        }
        "args" => {
            if args.len() != 3 {
                return Err(Error::wrong_args_with_usage(
                    "info args",
                    2,
                    args.len(),
                    "procname",
                ));
            }
            let name = args[2].as_str();
            if let Some(key) = resolve_proc_key(interp, name) {
                let proc_def = interp.cmd.proc_get(&key).expect("proc 键在席");
                let arg_names: Vec<Value> = proc_def
                    .params
                    .iter()
                    .map(|(n, _)| Value::from_str(n))
                    .collect();
                Ok(Value::from_list(&arg_names))
            } else {
                Err(Error::runtime(
                    format!("\"{}\" isn't a procedure", name),
                    crate::error::ErrorCode::NotFound,
                ))
            }
        }
        "default" => {
            if args.len() != 5 {
                return Err(Error::wrong_args_with_usage(
                    "info default",
                    3,
                    args.len(),
                    "procname arg varname",
                ));
            }
            let name = args[2].as_str();
            let Some(key) = resolve_proc_key(interp, name) else {
                set_error_code(interp, &ec::lookup_procedure(&name));
                return Err(Error::runtime(
                    format!("\"{}\" isn't a procedure", name),
                    crate::error::ErrorCode::NotFound,
                ));
            };
            let pname = args[3].as_str().to_string();
            let param = interp
                .cmd
                .proc_get(&key)
                .expect("proc 键在席")
                .params
                .iter()
                .find(|(n, _)| n.as_str() == pname)
                .map(|(_, d)| d.clone());
            let Some(param) = param else {
                set_error_code(interp, &ec::lookup_argument(&pname));
                return Err(Error::runtime(
                    format!(
                        "procedure \"{}\" doesn't have an argument \"{}\"",
                        name, pname
                    ),
                    crate::error::ErrorCode::Generic,
                ));
            };
            // The varname is written in the caller's (current) scope; a
            // parameter without a default leaves it set to "".
            let value = match &param {
                Some(d) => Value::from_str(d),
                None => Value::from_str(""),
            };
            interp.set_var(args[4].as_str(), value)?;
            Ok(Value::from_bool(param.is_some()))
        }
        // `info loaded ?interp? ?prefix?`（9.1；oracle 钉形）：rtcl 无
        // load 面 → 当前 interp 恒空表；非空 interp 名不存在则
        // `could not find interpreter "X"`（interp children 同源校验）。
        "loaded" => {
            if args.len() > 4 {
                return Err(Error::wrong_args_with_usage(
                    "info loaded",
                    2,
                    args.len(),
                    "?interp? ?prefix?",
                ));
            }
            if let Some(name) = args.get(2).map(|v| v.as_str()) {
                if !name.is_empty() && !interp.sub.child_interps.contains_key(name) {
                    return Err(Error::runtime(
                        format!("could not find interpreter \"{name}\""),
                        crate::error::ErrorCode::NotFound,
                    ));
                }
            }
            Ok(Value::from_list(&[]))
        }
        // `info sharedlibextension` — tclCmdMZ.c: .so/.dll 后缀（oracle
        // = ".so" on unix）。rtcl 无 load 面 → 静态字面同形。
        "sharedlibextension" => {
            if args.len() != 2 {
                return Err(Error::wrong_args_with_usage(
                    "info sharedlibextension",
                    2,
                    args.len(),
                    "",
                ));
            }
            Ok(Value::from_str(".so"))
        }
        "functions" => {
            if args.len() > 3 {
                return Err(Error::wrong_args_with_usage(
                    "info functions",
                    1,
                    args.len(),
                    "?pattern?",
                ));
            }
            let pat = if args.len() == 3 {
                args[2].as_str()
            } else {
                "*"
            };
            let mut seen: crate::interp::varmap::FxHashedSet<String> =
                crate::interp::varmap::FxHashedSet::default();
            let mut names: Vec<Value> = Vec::new();
            for prefix in ["::tcl::mathfunc::", "tcl::mathfunc::"] {
                let query = format!("{prefix}{pat}");
                let listed = list_commands_in(interp, Some(&query), true, true)?;
                for v in listed.as_list_strict().unwrap_or_default() {
                    let s = v.as_str();
                    let tail = s.rsplit("::").next().unwrap_or(s).to_string();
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
            interp.get_var("::tcl_version").cloned().map_err(|_| {
                Error::runtime(
                    "can't read \"tcl_version\": no such variable".to_string(),
                    crate::error::ErrorCode::NotFound,
                )
            })
        }
        "level" => {
            if args.len() > 3 {
                return Err(Error::wrong_args_with_usage(
                    "info level",
                    1,
                    args.len(),
                    "?number?",
                ));
            }
            if args.len() == 2 {
                // tclsh's level count includes live `namespace eval`
                // varFrames as well as proc calls (`namespace eval x
                // {info level}` → 1).
                let depth = interp
                    .frames
                    .iter()
                    .filter(|f| !f.is_ns_frame && !f.level_transparent)
                    .count()
                    + interp.ns.ns_level0.len();
                return Ok(Value::from_int(depth as i64));
            }
            let raw = args[2].as_str();
            let n = tcl_get_int(raw).ok_or_else(|| {
                Error::runtime(
                    format!("expected integer but got \"{}\"", raw),
                    crate::error::ErrorCode::Generic,
                )
            })?;
            // `info level 0` = the current frame itself even when it is a
            // level-transparent `next` frame (oo-7.6：体面仍是 "next")。
            // 若最内层作用域是 `namespace eval` / `oo::define`（`ns_stack.len() >
            // top_frame.ns_depth`，同 eval.rs:871 err_log_call 判据），先取
            // `ns_level0.last()`（2b 钉形：Meta 构造器 `next` 驱动定义脚本内
            // `info level 0` = `::oo::define ::D {...}`）。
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
            let depth = (interp
                .frames
                .iter()
                .filter(|f| !f.is_ns_frame && !f.level_transparent)
                .count()
                + interp.ns.ns_level0.len()) as i64;
            // Resolve n to a 1-based position: positive is absolute;
            // negative counts back from the current level; 0 is the
            // current level itself.  At the bare global level (depth 0)
            // every explicit number is out of range.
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
            // Rebuild the combined chronological stack: proc frames
            // interleave with the namespace evals that enclose them —
            // each frame's ns_depth marks how many were live at its push
            // (`info level N` yields the proc's invocation words, 47.1,
            // or the ns-eval command's source, 25.9).  Frame entries
            // render lazily from the stored invocation words.
            let mut entries: Vec<String> = Vec::with_capacity(depth as usize);
            let mut consumed = 0usize;
            for f in &interp.frames {
                // X15/B 批：ns 真帧自身不入渲染（其调用词 = ns_level0
                // 条目——交错 while/尾循环按 consumed 位补发，序不变）。
                if f.is_ns_frame {
                    continue;
                }
                while consumed < f.ns_depth && consumed < interp.ns.ns_level0.len() {
                    entries.push(interp.ns.ns_level0[consumed].clone());
                    consumed += 1;
                }
                entries.push(crate::interp::frame_level0(f));
            }
            while consumed < interp.ns.ns_level0.len() {
                entries.push(interp.ns.ns_level0[consumed].clone());
                consumed += 1;
            }
            Ok(Value::from_str(&entries[(pos - 1) as usize]))
        }
        "complete" => {
            if args.len() != 3 {
                return Err(Error::wrong_args_with_usage(
                    "info complete",
                    2,
                    args.len(),
                    "command",
                ));
            }
            Ok(Value::from_bool(
                interp.is_complete_script(args[2].as_str()),
            ))
        }
        "coroutine" => {
            // oracle：当前协程名（coroutine 体内），否则空串（info
            // coroutine 无协程语境 → ""——io-44.7 等协程面依赖）。
            // tclsh InfoCoroutineCmd 读协程的**注册命令**名：resume
            // 命令已被 rename 删除（coroutine-3.5：`rename [info
            // coroutine] {}` 后体内再调 info coroutine）→ 名随命令
            // 消失 → ""。注册键 = 限定名或剥 :: 裸名（cmd_coroutine
            // 的 resume_name 双形）——两形皆不在册即已删除。
            if args.len() > 2 {
                return Err(Error::wrong_args_with_usage(
                    "info coroutine",
                    1,
                    args.len(),
                    "",
                ));
            }
            Ok(Value::from_str(
                interp
                    .coro
                    .coro_ctx
                    .as_ref()
                    .map(|c| c.name.as_str())
                    .filter(|n| {
                        interp.command_exists(n)
                            || interp.command_exists(n.trim_start_matches("::"))
                    })
                    .unwrap_or(""),
            ))
        }
        #[cfg(feature = "std")]
        "script" => {
            if args.len() > 3 {
                return Err(Error::wrong_args_with_usage(
                    "info script",
                    2,
                    args.len(),
                    "?filename?",
                ));
            }
            if args.len() == 3 {
                interp.script_name = args[2].as_str().to_string();
            }
            Ok(Value::from_str(interp.script_name()))
        }
        "locals" => {
            if args.len() > 3 {
                return Err(Error::wrong_args_with_usage(
                    "info locals",
                    1,
                    args.len(),
                    "?pattern?",
                ));
            }
            let pattern = if args.len() > 2 {
                Some(args[2].as_str())
            } else {
                None
            };
            // tclsh's order (AppendLocals, includeLinks=false): the
            // compiled locals first — in the slot table's order,
            // parameters first — then the frame's dynamic table in Tcl
            // hash order.  A link (`global`/`upvar`/`variable`) is not a
            // local.  Read straight off the slots: the listing no longer
            // degrades the frame to the name-keyed store.
            let vars: Vec<Value> = interp
                .list_frame_locals(false)
                .into_iter()
                .filter(|name| {
                    pattern
                        .map(|p| super::super::glob_match(p, name))
                        .unwrap_or(true)
                })
                .map(|name| Value::from_str(&name))
                .collect();
            Ok(Value::from_list(&vars))
        }
        #[cfg(feature = "std")]
        "channels" => {
            let pattern = if args.len() > 2 {
                Some(args[2].as_str())
            } else {
                None
            };
            let mut chans: Vec<Value> = interp
                .channels
                .channel_names()
                .into_iter()
                .filter(|name| {
                    pattern
                        .map(|p| super::super::glob_match(p, name.as_str()))
                        .unwrap_or(true)
                })
                .map(|name| Value::from_str(name.as_str()))
                .collect();
            chans.sort_by(|a, b| a.as_str().cmp(b.as_str()));
            Ok(Value::from_list(&chans))
        }
        "version" => Ok(Value::from_str("9.1")),
        "patchlevel" => {
            if args.len() != 2 {
                return Err(Error::wrong_args_with_usage(
                    "info patchlevel",
                    2,
                    args.len(),
                    "",
                ));
            }
            interp.get_var("::tcl_patchLevel").cloned().map_err(|_| {
                Error::runtime(
                    "can't read \"tcl_patchLevel\": no such variable".to_string(),
                    crate::error::ErrorCode::NotFound,
                )
            })
        }
        // info constant varName — 9.1 (tclInfo.c InfoConstantCmd): 1 when
        // the name is const-marked in the reading scope.  A missing
        // variable reads 0 (pinned: `info constant foo` -> 0).
        "constant" => {
            if args.len() != 3 {
                set_error_code(interp, ec::TCL_WRONGARGS);
                return Err(Error::wrong_args_with_usage(
                    "info",
                    2,
                    args.len(),
                    "constant varName",
                ));
            }
            Ok(Value::from_bool(interp.is_const_marked(args[2].as_str())))
        }
        // info consts ?pattern? — the const-marked names visible in the
        // current scope (frame marks first, then the global set), in
        // hash-table replay order.
        "consts" => {
            if args.len() > 3 {
                set_error_code(interp, ec::TCL_WRONGARGS);
                return Err(Error::wrong_args_with_usage(
                    "info",
                    2,
                    args.len(),
                    "consts ?pattern?",
                ));
            }
            let pattern = args.get(2).map(|v| v.as_str().to_string());
            // tclsh TclInfoConstsCmd: a pattern carrying namespace
            // qualifiers addresses exactly that namespace's variable
            // table and renders fully-qualified names, whatever the
            // current frame.
            if let Some(p) = pattern.as_deref() {
                if p.contains("::") {
                    let stripped = p.trim_start_matches(':');
                    let (ns, simple) = match stripped.rfind("::") {
                        Some(i) => (format!("::{}", &stripped[..i]), &stripped[i + 2..]),
                        None => ("::".to_string(), stripped),
                    };
                    let names: Vec<Value> = interp
                        .const_names_in_table(&ns, simple)
                        .into_iter()
                        .map(|n| Value::from_str(&n))
                        .collect();
                    return Ok(Value::from_list(&names));
                }
            }
            // Proc scope lists the frame's constants, then the OO
            // class/object context variables whose object variable is a
            // constant (tclsh AppendLocals' object-vars branch).
            let mut names: Vec<Value> = Vec::new();
            if let Some(frame) = interp.frames.last() {
                if let Some(consts) = &frame.consts {
                    for c in consts {
                        names.push(Value::from_str(c));
                    }
                }
                let prelinked = frame.prelink_vars.clone();
                for c in prelinked {
                    if names.iter().any(|n| n.as_str() == c.as_str()) {
                        continue;
                    }
                    if interp.is_const_marked(&c) {
                        names.push(Value::from_str(&c));
                    }
                }
            } else {
                // Eval level: the current namespace's own constants, by
                // their leaf names, then the global table's (tclsh's
                // namespace chain; a `::n::x` constant shows as `x` in
                // ::n and not at all in ::).
                for c in interp.current_namespace_const_names() {
                    names.push(Value::from_str(&c));
                }
            }
            if let Some(p) = pattern.as_deref() {
                names.retain(|n| crate::interp::glob_match(p, n.as_str()));
            }
            Ok(Value::from_list(&names))
        }
        // info cmdtype commandName — 9.0 (tclInfo.c InfoCmdTypeCmd):
        // proc | alias | ensemble | object | native。X5 单源化
        //（2026-12-07）：解析 = resolve_command_common（与命令分发
        // 同一律，::if 等归一形随之），标签 = facet 映射（对象命令
        // = `object`——oracle `info cmdtype ::oo::class/C/ObjN` 钉形；
        // ensemble 族 namespace/string 同批归位）。
        "cmdtype" => {
            if interp.sub.is_safe {
                return Err(tcl_err("not allowed to invoke subcommand cmdtype of info"));
            }
            if args.len() != 3 {
                set_error_code(interp, ec::TCL_WRONGARGS);
                return Err(Error::wrong_args_with_usage(
                    "info",
                    2,
                    args.len(),
                    "cmdtype commandName",
                ));
            }
            let name = args[2].as_str();
            match crate::interp::cmd_table::CommandTable::resolve_cmd_type(interp, name) {
                Some(kind) => Ok(Value::from_str(kind)),
                None => {
                    set_error_code(interp, ec::TCL_LOOKUP_COMMAND);
                    Err(tcl_err(format!("unknown command \"{}\"", name)))
                }
            }
        }
        "library" => {
            if args.len() != 2 {
                return Err(Error::wrong_args_with_usage(
                    "info library",
                    2,
                    args.len(),
                    "",
                ));
            }
            interp.get_var("::tcl_library").cloned().map_err(|_| {
                Error::runtime(
                    "no library has been specified for Tcl".to_string(),
                    crate::error::ErrorCode::Generic,
                )
            })
        }
        "hostname" => {
            // tclCmdAH.c Tcl_HostnameCmd：objc>1 → WrongNumArgs NULL
            // （should be "info hostname"，f2/X15 普查钉形）。
            if args.len() != 2 {
                return Err(Error::wrong_args_with_usage(
                    "info hostname",
                    2,
                    args.len(),
                    "",
                ));
            }
            #[cfg(feature = "std")]
            {
                let name = hostname_get();
                Ok(Value::from_str(&name))
            }
            #[cfg(not(feature = "std"))]
            Ok(Value::from_str("localhost"))
        }
        "nameofexecutable" => {
            if args.len() != 2 {
                return Err(Error::wrong_args_with_usage(
                    "info nameofexecutable",
                    2,
                    args.len(),
                    "",
                ));
            }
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
            if args.len() == 3 {
                // info returncodes code → name
                let code = args[2].as_int().unwrap_or(-1);
                let name = match code {
                    0 => "ok",
                    1 => "error",
                    2 => "return",
                    3 => "break",
                    4 => "continue",
                    _ => "unknown",
                };
                Ok(Value::from_str(name))
            } else {
                // info returncodes → list
                Ok(Value::from_str("ok error return break continue"))
            }
        }
        "alias" => {
            if args.len() != 3 {
                return Err(Error::wrong_args("info alias", 3, args.len()));
            }
            let name = args[2].as_str();
            if let Some(info) = interp.aliases.get(name) {
                let mut parts = vec![Value::from_str(&info.target)];
                for a in &info.prefix_args {
                    parts.push(Value::from_str(a));
                }
                Ok(Value::from_list(&parts))
            } else {
                Err(Error::runtime(
                    format!("\"{}\" is not an alias", name),
                    crate::error::ErrorCode::NotFound,
                ))
            }
        }
        "aliases" => {
            let mut names: Vec<Value> = interp
                .aliases
                .keys()
                .map(|name| Value::from_str(name))
                .collect();
            names.sort_by(|a, b| a.as_str().cmp(b.as_str()));
            Ok(Value::from_list(&names))
        }
        "usage" => {
            if args.len() != 3 {
                return Err(Error::wrong_args("info usage", 3, args.len()));
            }
            let name = args[2].as_str();
            match interp.command_usage(name) {
                Some(usage) => {
                    let full = if usage.is_empty() {
                        name.to_string()
                    } else {
                        format!("{} {}", name, usage)
                    };
                    Ok(Value::from_str(&full))
                }
                None => Err(Error::runtime(
                    format!("invalid command name \"{}\"", name),
                    crate::error::ErrorCode::NotFound,
                )),
            }
        }
        "help" => {
            if args.len() != 3 {
                return Err(Error::wrong_args("info help", 3, args.len()));
            }
            let name = args[2].as_str();
            match interp.command_help(name) {
                Some(help) if !help.is_empty() => Ok(Value::from_str(&help)),
                Some(_) => Ok(Value::from_str(&format!(
                    "No help available for command \"{}\"",
                    name
                ))),
                None => Err(Error::runtime(
                    format!("invalid command name \"{}\"", name),
                    crate::error::ErrorCode::NotFound,
                )),
            }
        }
        "frame" => {
            if args.len() > 3 {
                // ua2 钉形：`info frame xx yy zz` = wrong-args 先于整数
                // 解析（上限 2 = cmd + level）。
                return Err(Error::wrong_args_with_usage(
                    "info frame",
                    3,
                    args.len(),
                    "?number?",
                ));
            }
            // info frame ?level?——9.1 oracle 钉形（2026-12-04）：裸形 =
            // 层计数（顶层 1、proc 内 2——frames.len() + 1）；带层数 = 该
            // 层 dict；越界 `bad level "N"`（含层数）。
            let _depth = interp.frames.len();
            // X15/info-frame 全谱律（oracle 9.1，2026-12-07 重写——栈位
            // 模型）：位 1 = 顶层伪帧（无 CallFrame——provenance =
            // script_name），位 p ≥ 2 = frames[p-2]；当前位 c =
            // TIP #280 (`InfoFrameCmd` / `TclInfoFrame` in `tclCmdIL.c`):
            // reads `interp.cmd_frames` (1-based: 1 = outermost, top_level =
            // innermost; 0 = innermost, -k = top_level - k; `level` key is
            // emitted iff `cf.call_frame_id` is present in the currently
            // visible `varFrame` chain).
            if args.len() > 3 {
                return Err(Error::wrong_args_with_usage(
                    "info frame",
                    2,
                    args.len(),
                    "?number?",
                ));
            }
            let top_level = interp.cmd_frames.len().max(1);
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
                super::list::set_error_code(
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
            let cf = interp.cmd_frames.get(pos - 1);
            // Tcl 9.1 `TclInfoFrame` (`tclCmdIL.c:1253`, `info-41.0`): when
            // invoked directly via `interp invokehidden` with no active
            // `CmdFrame`, `info frame 0`/`1` reports `type precompiled`.
            let Some(cf_ref) = cf else {
                return Ok(Value::from_str("type precompiled"));
            };
            let (kind, file, base_line, call_frame_id, proc_name, lambda_term) = (
                cf_ref.kind,
                cf_ref.file.clone(),
                cf_ref.base_line,
                cf_ref.call_frame_id,
                cf_ref.proc_name.clone(),
                cf_ref.lambda_term.clone(),
            );
            let (rel_line, cmd_rendered) = if pos == top_level {
                if let Some(val) = cf_ref.saved_cmd_val.as_ref() {
                    (1usize, crate::value::tcl_quote(val.as_str()))
                } else {
                    let cmd_span = interp.cur_cmd_text;
                    let src = interp.cur_source.clone();
                    let start = (cmd_span.start as usize).min(src.len());
                    let end = (cmd_span.end as usize).min(src.len());
                    (
                        interp.cur_cmd_line_abs.max(1),
                        crate::value::tcl_quote(src[start..end].trim()),
                    )
                }
            } else if let Some(val) = &cf_ref.saved_cmd_val {
                (1usize, crate::value::tcl_quote(val.as_str()))
            } else {
                let cmd = cf_ref
                    .saved_cmd_src
                    .as_ref()
                    .map(|src| {
                        let a = (cf_ref.saved_cmd_span.start as usize).min(src.len());
                        let b = (cf_ref.saved_cmd_span.end as usize).min(src.len());
                        crate::value::tcl_quote(src[a..b].trim())
                    })
                    .unwrap_or_default();
                (cf_ref.saved_line.max(1), cmd)
            };
            let line = base_line + rel_line.max(1) - 1;
            let type_str = match kind {
                crate::interp::tip280::CmdFrameKind::Source => "source",
                crate::interp::tip280::CmdFrameKind::Eval => "eval",
                crate::interp::tip280::CmdFrameKind::Proc => "proc",
            };
            let mut out = String::new();
            out.push_str("type ");
            out.push_str(type_str);
            out.push_str(&format!(" line {}", line));
            if kind == crate::interp::tip280::CmdFrameKind::Source {
                if let Some(f) = &file {
                    // file 键单点绝对化（oracle TclEvalEx 的
                    // Tcl_FSGetNormalizedPath 律，2026-12-10 探针钉形：
                    // 相对路径脚本/source 的 file 键恒绝对路径）。
                    // errorInfo 的 (file "..." line N) 帧走 script_name
                    // 原样，不经此点——两面对拍钉定各自形态。
                    let shown = if f.starts_with('/') {
                        f.to_string()
                    } else {
                        {
                            let cwd = interp.host.host_fs.pwd();
                            if cwd.is_empty() {
                                f.to_string()
                            } else {
                                format!("{}/{}", cwd, f)
                            }
                        }
                    };
                    out.push_str(&format!(" file {}", crate::value::tcl_quote(&shown)));
                }
            }
            out.push_str(&format!(" cmd {}", cmd_rendered));
            // oo-22 机制映射（tclCmdIL.c TclInfoFrame 的 OO 帧）：方法
            // 体帧 = `method <名>` + `class <定义类>` / `object <对象>`
            // 键（替换 proc 键位——oracle 22.1 钉形无 proc 键）。内层帧
            // （pos == top_level）= ActiveMethod 顶条（oo_method_frame
            // 同构判据）；深层帧 = 帧位 p 的 CallFrame（frames[p-2]）
            // 所属方法语境——tclsh 的 ExtraFrameInfo 挂在方法体帧上，
            // 任意帧位逐帧产出（oo-22.3-6 的 `info frame -1` 面）。
            let oo_keys = if pos == top_level {
                crate::interp::commands::oo::oo_frame_keys(interp)
            } else if pos >= 2 {
                // 深层帧 = 该命令帧的 call_frame_id 反查 CallFrame 栈位
                // （p-2 算术在事件回调 Eval 根帧在场时错位——回调根帧
                // 无 CallFrame；oracle 的 CmdFrame 自带 framePtr）。
                interp
                    .frames
                    .iter()
                    .rposition(|f| f.frame_id == call_frame_id)
                    .and_then(|idx| crate::interp::commands::oo::oo_frame_keys_at(interp, idx))
            } else {
                None
            };
            if let Some(term) = &lambda_term {
                out.push_str(&format!(" lambda {}", crate::value::tcl_quote(term)));
            } else if let Some(pn) = &proc_name {
                // D4（oo_del1 d7 钉形）：定义脚本体帧不产 proc 键——
                // oracle 的 oo::define 语境帧（FRAME_IS_OO_DEFINE 栈帧）
                // 非 proc 帧；脚本内调用的 proc 有独立帧（帧深差），照常
                // 出 proc 键。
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
            let vis = interp.visible_var_frame_ids();
            let top_vis = vis.len().saturating_sub(1);
            if let Some(c) = vis.iter().rposition(|&id| id == call_frame_id) {
                out.push_str(&format!(" level {}", top_vis - c));
            }
            Ok(Value::from_str(&out))
        }
        "stacktrace" => {
            // info stacktrace — reuse the stacktrace command logic
            let depth = interp.frames.len();
            let mut entries = Vec::new();
            for i in (0..depth).rev() {
                // perf-lint:expect(PERF012, reason = "introspection report builder (info command, once per invocation)")
                let frame_info = format!("frame{}", i);
                entries.push(Value::from_str(&frame_info));
                entries.push(Value::from_str(""));
                entries.push(Value::from_int(0));
            }
            Ok(Value::from_list(&entries))
        }
        "references" => {
            // info references — list active reference IDs
            let mut refs: Vec<Value> = interp
                .references
                .keys()
                .map(|k| Value::from_str(k))
                .collect();
            refs.sort_by(|a, b| a.as_str().cmp(b.as_str()));
            Ok(Value::from_list(&refs))
        }
        "tainted" => {
            // info tainted ?pattern? — list tainted variable names
            let pattern = if args.len() > 2 {
                Some(args[2].as_str())
            } else {
                None
            };
            let mut vars: Vec<Value> = interp
                .tainted_vars
                .keys()
                .filter(|name| {
                    pattern
                        .map(|p| super::super::glob_match(p, name))
                        .unwrap_or(true)
                })
                .map(|name| Value::from_str(name))
                .collect();
            vars.sort_by(|a, b| a.as_str().cmp(b.as_str()));
            Ok(Value::from_list(&vars))
        }
        "statics" => {
            // info statics procName — list static variables as {name value ...}
            if args.len() != 3 {
                return Err(Error::wrong_args("info statics", 3, args.len()));
            }
            let name = args[2].as_str();
            let key = resolve_proc_key(interp, name).ok_or_else(|| {
                Error::runtime(
                    format!("\"{}\" isn't a procedure", name),
                    crate::error::ErrorCode::NotFound,
                )
            })?;
            let proc_def = interp.cmd.proc_get(&key).expect("proc 键在席");
            let mut entries: Vec<Value> = Vec::new();
            let mut keys: Vec<&String> = proc_def.statics.keys().collect();
            keys.sort();
            for k in keys {
                entries.push(Value::from_str(k));
                entries.push(proc_def.statics[k].clone());
            }
            Ok(Value::from_list(&entries))
        }
        "source" => {
            // info source cmdName — return definition source location
            if args.len() != 3 {
                return Err(Error::wrong_args("info source", 3, args.len()));
            }
            let name = args[2].as_str();
            if !interp.cmd.proc_contains(name) && !interp.cmd.builtin_contains(name) {
                return Err(Error::runtime(
                    format!("invalid command name \"{}\"", name),
                    crate::error::ErrorCode::NotFound,
                ));
            }
            // Source tracking will be enhanced when proc records file/line
            Ok(Value::from_str(""))
        }
        _ => Err(Error::runtime(
            format!("unknown info subcommand: {}", subcmd),
            crate::error::ErrorCode::InvalidOp,
        )),
    }
}

pub fn cmd_subst(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        // 9.1 usage spells the positive options first (pinned
        // subst-1.1).
        return Err(Error::wrong_args_with_usage(
            "subst",
            2,
            args.len(),
            "?-backslashes? ?-commands? ?-variables? ?-nobackslashes? ?-nocommands? ?-novariables? string",
        ));
    }

    // 9.1 option face (tclCmdMZ.c TclSubstOptions): EVERY argument but
    // the last is an option — GetIndexFromObj's exact/prefix rules with
    // `ambiguous option` vs `bad option` wordings; the positive options
    // (-backslashes/-commands/-variables) turn on ONLY those
    // substitutions, the negative ones mask the default all-on set, and
    // mixing the two families errors.
    const SUBST_OPTIONS: [&str; 6] = [
        "-backslashes",
        "-commands",
        "-variables",
        "-nobackslashes",
        "-nocommands",
        "-novariables",
    ];
    let mut pos_back = false;
    let mut pos_cmds = false;
    let mut pos_vars = false;
    let mut nobackslashes = false;
    let mut nocommands = false;
    let mut novariables = false;
    for a in &args[1..args.len() - 1] {
        let word = a.as_str();
        let resolved = if SUBST_OPTIONS.contains(&word) {
            Some(word)
        } else {
            let hits: Vec<&str> = SUBST_OPTIONS
                .iter()
                .copied()
                .filter(|o| o.starts_with(word))
                .collect();
            match hits.as_slice() {
                [one] => Some(*one),
                _ => {
                    set_error_code(interp, &ec::lookup_index_option(&word));
                    let kind = if hits.is_empty() { "bad" } else { "ambiguous" };
                    return Err(tcl_err(format!(
                        "{} option \"{}\": must be -backslashes, -commands, -variables, -nobackslashes, -nocommands, or -novariables",
                        kind, word
                    )));
                }
            }
        };
        match resolved {
            Some("-backslashes") => pos_back = true,
            Some("-commands") => pos_cmds = true,
            Some("-variables") => pos_vars = true,
            Some("-nobackslashes") => nobackslashes = true,
            Some("-nocommands") => nocommands = true,
            Some("-novariables") => novariables = true,
            _ => {}
        }
    }
    if pos_back || pos_cmds || pos_vars {
        if nobackslashes || nocommands || novariables {
            return Err(tcl_err("cannot combine positive and negative options"));
        }
        nobackslashes = !pos_back;
        nocommands = !pos_cmds;
        novariables = !pos_vars;
    }

    let template_idx = args.len() - 1;
    let template_val = &args[template_idx];
    let template = template_val.as_str();
    let (subst_kind, subst_file, subst_base) =
        interp.resolve_script_provenance(template_idx, template_val, args.len());
    let subst_cl = template_val.cl_locs();
    let _result = String::new();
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
        Some(rr) => {
            if let crate::interp::commands::coro::RustLoopKind::Subst(state) = rr.kind {
                (state.frames, Some(rr.feed))
            } else {
                unreachable!("predicate matched")
            }
        }
        None => (
            vec![SubstFrame::Top {
                ci: 0,
                result: String::new(),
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
    kind: crate::interp::tip280::CmdFrameKind,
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
enum SubstFrame {
    Top {
        ci: usize,
        result: String,
    },
    Index {
        var_name: String,
        idx_close: usize,
        ci: usize,
        index: String,
        skip_read: bool,
    },
    Bracket {
        open: usize,
        ci: usize,
        result: String,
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

enum Flow {
    Continue,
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
    fn current_bracket_close(&self) -> bool {
        match self.frames.last() {
            Some(SubstFrame::Bracket { close_pending, .. }) => *close_pending,
            _ => false,
        }
    }

    fn current_bracket_ci(&self) -> usize {
        match self.frames.last() {
            Some(SubstFrame::Bracket { ci, .. }) => *ci,
            _ => 0,
        }
    }

    fn finish_bracket(&mut self, outcome: SubstOutcome, _interp: &mut Interp) -> Result<Flow> {
        let bframe = self.frames.pop().expect("bracket frame below eval");
        let SubstFrame::Bracket { ci: bci, .. } = bframe else {
            panic!("eval frame is not a bracket");
        };
        let parent_is_index = matches!(self.frames.last(), Some(SubstFrame::Index { .. }));
        if parent_is_index {
            match outcome {
                SubstOutcome::Done(s) => {
                    if let Some(SubstFrame::Index { ci, index, .. }) = self.frames.last_mut() {
                        *ci = bci;
                        index.push_str(&s);
                    }
                    return Ok(Flow::Continue);
                }
                SubstOutcome::Returned(s) => {
                    if let Some(SubstFrame::Top { result, .. }) = self.frames.first_mut() {
                        result.push_str(&s);
                    }
                    let mut nci = bci;
                    if nci < self.chars.len() {
                        nci += 1;
                    }
                    if let Some(SubstFrame::Index { ci, skip_read, .. }) = self.frames.last_mut() {
                        *ci = bci;
                        *skip_read = true;
                    }
                    self.frames.pop();
                    if let Some(SubstFrame::Top { ci, .. }) = self.frames.last_mut() {
                        *ci = nci;
                    }
                    return Ok(Flow::Continue);
                }
                SubstOutcome::Break => {
                    let out = match self.frames.first() {
                        Some(SubstFrame::Top { result, .. }) => result.clone(),
                        _ => String::new(),
                    };
                    return Ok(Flow::Done(Value::from_string_fresh(out)));
                }
                SubstOutcome::Continue => {
                    let mut nci = bci;
                    if nci < self.chars.len() {
                        nci += 1;
                    }
                    if let Some(SubstFrame::Index { ci, skip_read, .. }) = self.frames.last_mut() {
                        *ci = bci;
                        *skip_read = true;
                    }
                    self.frames.pop();
                    if let Some(SubstFrame::Top { ci, .. }) = self.frames.last_mut() {
                        *ci = nci;
                    }
                    return Ok(Flow::Continue);
                }
            }
        }
        let Some(SubstFrame::Top { ci, result }) = self.frames.last_mut() else {
            unreachable!("template top frame below bracket");
        };
        *ci = bci;
        match outcome {
            SubstOutcome::Done(s) | SubstOutcome::Returned(s) => {
                result.push_str(&s);
                Ok(Flow::Continue)
            }
            SubstOutcome::Break => {
                let out = result.clone();
                Ok(Flow::Done(Value::from_string_fresh(out)))
            }
            SubstOutcome::Continue => Ok(Flow::Continue),
        }
    }

    fn finish_index(&mut self, interp: &mut Interp, ci: usize) -> Result<()> {
        let idx_frame = self.frames.pop().expect("index frame");
        let SubstFrame::Index {
            var_name,
            index,
            skip_read,
            ..
        } = idx_frame
        else {
            panic!("expected index frame");
        };
        let mut nci = ci;
        if nci < self.chars.len() {
            nci += 1;
        }
        if !skip_read {
            let full = format!("{}({})", var_name, index);
            let val = interp.get_var(&full)?;
            if let Some(SubstFrame::Top { result, .. }) = self.frames.first_mut() {
                result.push_str(val.as_str());
            }
        }
        if let Some(SubstFrame::Top { ci, .. }) = self.frames.last_mut() {
            *ci = nci;
        }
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
                    let delta = rtcl_ir::bytecode::count_lines_with_cl(
                        self.loc_ctx.template,
                        self.loc_ctx.cl,
                        0,
                        b_start,
                    );
                    let seg_cl_vec =
                        rtcl_ir::bytecode::slice_cl(self.loc_ctx.cl, b_start as u32, b_end as u32);
                    let seg_cl = if seg_cl_vec.is_empty() {
                        None
                    } else {
                        Some(std::rc::Rc::from(seg_cl_vec))
                    };
                    let eval_res = interp.eval_site_script_prov(
                        super::super::eval_site::EvalSite::SubstSegment,
                        &cmd,
                        seg_cl,
                        self.loc_ctx.kind,
                        self.loc_ctx.file.clone(),
                        self.loc_ctx.base_line + delta,
                    );
                    match eval_res {
                        Ok(v) => {
                            self.pending_feed = Some(v);
                        }
                        Err(Error::ControlFlow {
                            kind: crate::error::ControlFlow::Return,
                            ref value,
                            ..
                        }) => {
                            let vtext = value
                                .as_ref()
                                .map(|v| v.as_str().to_string())
                                .unwrap_or_default();
                            let close = self.current_bracket_close();
                            if !close {
                                let mut ci = self.current_bracket_ci();
                                check_bracket_tail(self.chars, &mut ci, self.nobackslashes)?;
                                if let Some(SubstFrame::Bracket { ci: bci, .. }) =
                                    self.frames.last_mut()
                                {
                                    *bci = ci;
                                }
                            }
                            if let Flow::Done(v) =
                                self.finish_bracket(SubstOutcome::Returned(vtext), interp)?
                            {
                                return Ok(v);
                            }
                        }
                        Err(Error::ControlFlow {
                            kind: crate::error::ControlFlow::Break,
                            ..
                        }) => {
                            if let Flow::Done(v) =
                                self.finish_bracket(SubstOutcome::Break, interp)?
                            {
                                return Ok(v);
                            }
                        }
                        Err(Error::ControlFlow {
                            kind: crate::error::ControlFlow::Continue,
                            ..
                        }) => {
                            let close = self.current_bracket_close();
                            if !close {
                                let mut ci = self.current_bracket_ci();
                                check_bracket_tail(self.chars, &mut ci, self.nobackslashes)?;
                                if let Some(SubstFrame::Bracket { ci: bci, .. }) =
                                    self.frames.last_mut()
                                {
                                    *bci = ci;
                                }
                            }
                            if let Flow::Done(v) =
                                self.finish_bracket(SubstOutcome::Continue, interp)?
                            {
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
                let close = match self.frames.last_mut() {
                    Some(SubstFrame::Bracket {
                        result,
                        close_pending,
                        ..
                    }) => {
                        result.clear();
                        result.push_str(v.as_str());
                        *close_pending
                    }
                    _ => unreachable!("pending eval result without bracket frame"),
                };
                if close {
                    let done = match self.frames.last_mut() {
                        Some(SubstFrame::Bracket { result, .. }) => std::mem::take(result),
                        _ => unreachable!(),
                    };
                    match self.finish_bracket(SubstOutcome::Done(done), interp)? {
                        Flow::Continue => {}
                        Flow::Done(v) => return Ok(SubstStep::Done(v)),
                    }
                }
            }

            let top_is = match self.frames.last() {
                Some(SubstFrame::Top { .. }) => 0,
                Some(SubstFrame::Index { .. }) => 1,
                Some(SubstFrame::Bracket { .. }) => 2,
                None => unreachable!("subst frame stack empty"),
            };

            if top_is == 0 {
                let ci = match self.frames.last() {
                    Some(SubstFrame::Top { ci, .. }) => *ci,
                    _ => unreachable!(),
                };
                if ci >= self.chars.len() {
                    let result = match self.frames.pop() {
                        Some(SubstFrame::Top { result, .. }) => result,
                        _ => unreachable!(),
                    };
                    return Ok(SubstStep::Done(Value::from_string_fresh(result)));
                }
                let ch = self.chars[ci];
                match ch {
                    '\\' if !self.nobackslashes && ci + 1 < self.chars.len() => {
                        let mut nci = ci + 1;
                        let esc = subst_escape(self.chars, &mut nci);
                        if let Some(SubstFrame::Top { ci, result }) = self.frames.last_mut() {
                            *ci = nci;
                            result.push_str(&esc);
                        }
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
                            if let Some(SubstFrame::Top { ci, result }) = self.frames.last_mut() {
                                *ci = after;
                                result.push_str(val.as_str());
                            }
                            continue;
                        }
                        let var_name = scan_var_name(self.chars, &mut nci);
                        if nci < self.chars.len() && self.chars[nci] == '(' {
                            let idx_close =
                                match rtcl_parser::rd::scan::skip_var_index(self.chars, nci, 0) {
                                    Ok(after) => after - 1,
                                    Err(f) => return Err(Error::Msg(f.message.to_string())),
                                };
                            if let Some(SubstFrame::Top { ci, .. }) = self.frames.last_mut() {
                                *ci = nci;
                            }
                            self.frames.push(SubstFrame::Index {
                                var_name,
                                idx_close,
                                ci: nci + 1,
                                index: String::new(),
                                skip_read: false,
                            });
                        } else if var_name.is_empty() {
                            if let Some(SubstFrame::Top { ci, result }) = self.frames.last_mut() {
                                *ci = nci;
                                result.push('$');
                            }
                        } else {
                            let val = interp.get_var(&var_name)?;
                            if let Some(SubstFrame::Top { ci, result }) = self.frames.last_mut() {
                                *ci = nci;
                                result.push_str(val.as_str());
                            }
                        }
                    }
                    '[' if !self.nocommands => {
                        if let Some(SubstFrame::Top { ci, .. }) = self.frames.last_mut() {
                            *ci = *ci + 1;
                        }
                        self.frames.push(SubstFrame::Bracket {
                            open: ci,
                            ci: ci + 1,
                            result: String::new(),
                            close_pending: false,
                        });
                    }
                    _ => {
                        if let Some(SubstFrame::Top { ci, result }) = self.frames.last_mut() {
                            *ci = *ci + 1;
                            result.push(ch);
                        }
                    }
                }
                continue;
            }

            if top_is == 1 {
                let (ci, idx_close) = match self.frames.last() {
                    Some(SubstFrame::Index { ci, idx_close, .. }) => (*ci, *idx_close),
                    _ => unreachable!(),
                };
                if ci >= idx_close {
                    self.finish_index(interp, ci)?;
                    continue;
                }
                let ch = self.chars[ci];
                match ch {
                    '[' => {
                        if let Some(SubstFrame::Index { ci, .. }) = self.frames.last_mut() {
                            *ci = *ci + 1;
                        }
                        self.frames.push(SubstFrame::Bracket {
                            open: ci,
                            ci: ci + 1,
                            result: String::new(),
                            close_pending: false,
                        });
                    }
                    '$' if !self.novariables && ci + 1 < idx_close => {
                        let mut nci = ci + 1;
                        let inner_name = scan_var_name(self.chars, &mut nci);
                        if inner_name.is_empty() {
                            if let Some(SubstFrame::Index { ci, index, .. }) =
                                self.frames.last_mut()
                            {
                                *ci = nci;
                                index.push('$');
                            }
                        } else {
                            let iv = interp.get_var(&inner_name)?;
                            if let Some(SubstFrame::Index { ci, index, .. }) =
                                self.frames.last_mut()
                            {
                                *ci = nci;
                                index.push_str(iv.as_str());
                            }
                        }
                    }
                    '\\' if !self.nobackslashes && ci + 1 < self.chars.len() => {
                        let mut nci = ci + 1;
                        let esc = subst_escape(self.chars, &mut nci);
                        if let Some(SubstFrame::Index { ci, index, .. }) = self.frames.last_mut() {
                            *ci = nci;
                            index.push_str(&esc);
                        }
                    }
                    c => {
                        if let Some(SubstFrame::Index { ci, index, .. }) = self.frames.last_mut() {
                            *ci = *ci + 1;
                            index.push(c);
                        }
                    }
                }
                continue;
            }

            // Bracket frame: scan the next command segment.
            let (open, ci) = match self.frames.last() {
                Some(SubstFrame::Bracket { open, ci, .. }) => (*open, *ci),
                _ => unreachable!(),
            };
            let seg_start = ci;
            let mut close = false;
            let (cmd, seg_end) = match rtcl_parser::rd::scan::skip_command(self.chars, ci, open, 0)
            {
                Ok(rtcl_parser::rd::scan::CmdEnd::Separator(j)) => {
                    let cmd: String = self.chars[seg_start..j].iter().collect();
                    (cmd, j)
                }
                Ok(rtcl_parser::rd::scan::CmdEnd::Close(j)) => {
                    close = true;
                    let cmd: String = self.chars[seg_start..j].iter().collect();
                    (cmd, j)
                }
                Err(f) => return Err(Error::Msg(f.message.to_string())),
            };
            if let Some(SubstFrame::Bracket {
                ci, close_pending, ..
            }) = self.frames.last_mut()
            {
                *ci = seg_end + 1;
                *close_pending = close;
            }
            if !cmd.trim().is_empty() {
                return Ok(SubstStep::Eval {
                    cmd,
                    seg_start,
                    seg_end,
                });
            }
            if close {
                let done = match self.frames.last_mut() {
                    Some(SubstFrame::Bracket { result, .. }) => std::mem::take(result),
                    _ => unreachable!(),
                };
                match self.finish_bracket(SubstOutcome::Done(done), interp)? {
                    Flow::Continue => {}
                    Flow::Done(v) => return Ok(SubstStep::Done(v)),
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

pub fn cmd_append(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(Error::wrong_args("append", 2, args.len()));
    }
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
    if let Some(v) = interp.with_var_slot_any(var_name, |slot| {
        let mut in_place = true;
        for arg in &args[2..] {
            if !slot.append_str_in_place(arg.as_str()) {
                in_place = false;
                break;
            }
        }
        // append 把主体转成 string 型（tclStringObj.c AppendUnicode 位，
        // pin7 appendSubj oracle 钉形——rep 纯度面）。
        in_place.then(|| {
            slot.mark_string_type();
            slot.clone()
        })
    }) {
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
    if let Some((array_name, elem_index)) = crate::interp::util::split_array_ref(var_name) {
        // C1：基名带链接（含死链）→ 回通用重建（链接改写解析落点）。
        if !crate::interp::util::has_ns_sep(var_name)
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
                                .map(|c| {
                                    let mut in_place = true;
                                    for arg in &args[2..] {
                                        if !c.value.append_str_in_place(arg.as_str()) {
                                            in_place = false;
                                            break;
                                        }
                                    }
                                    // append 转型位（rep 纯度面，同标量径）。
                                    in_place.then(|| {
                                        c.value.mark_string_type();
                                        c.value.clone()
                                    })
                                });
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
                            .map(|c| {
                                let mut in_place = true;
                                for arg in &args[2..] {
                                    if !c.value.append_str_in_place(arg.as_str()) {
                                        in_place = false;
                                        break;
                                    }
                                }
                                // append 转型位（rep 纯度面，同标量径）。
                                in_place.then(|| {
                                    c.value.mark_string_type();
                                    c.value.clone()
                                })
                            }),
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
    if args.len() != 2 {
        return Err(Error::wrong_args("disassemble", 2, args.len()));
    }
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
    if args.len() != 2 {
        return Err(Error::wrong_args_with_usage(
            "::tcl::unsupported::assemble",
            2,
            args.len(),
            "bytecodeList",
        ));
    }
    let script = args[1].as_str().to_string();
    let commands = crate::parser::parse_with_options(&script, interp.parse_options())?;

    let mut raw: Vec<RawAsmIns> = Vec::new();
    for cmd in &commands {
        let arity = cmd.words.len();
        let op = match &cmd.words[0] {
            crate::parser::Word::Literal(s) => s.clone(),
            _ => interp.eval_word(&cmd.words[0])?.as_str().to_string(),
        };
        match op.as_str() {
            "push" => {
                if arity != 2 {
                    return Err(Error::wrong_args_msg(
                        "wrong # args: should be \"push value\"",
                    ));
                }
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
                if arity != 2 {
                    return Err(Error::wrong_args_msg(
                        "wrong # args: should be \"over count\"",
                    ));
                }
                let text = assemble_operand(interp, &cmd.words[1])?;
                let n = tcl_get_int(&text).ok_or_else(|| {
                    Error::runtime(
                        format!("expected integer but got \"{}\"", text),
                        crate::error::ErrorCode::Generic,
                    )
                })?;
                raw.push(RawAsmIns::Over(n));
            }
            "nop" => raw.push(RawAsmIns::Nop),
            "invokeStk" => {
                if arity != 2 {
                    return Err(Error::wrong_args_msg(
                        "wrong # args: should be \"invokeStk count\"",
                    ));
                }
                let text = assemble_operand(interp, &cmd.words[1])?;
                let n = tcl_get_int(&text).ok_or_else(|| {
                    Error::runtime(
                        format!("expected integer but got \"{}\"", text),
                        crate::error::ErrorCode::Generic,
                    )
                })?;
                raw.push(RawAsmIns::Invoke(n as usize));
            }
            "jump" | "jump4" => {
                if arity != 2 {
                    return Err(Error::wrong_args_msg(
                        "wrong # args: should be \"jump label\"",
                    ));
                }
                raw.push(RawAsmIns::Jump(assemble_operand(interp, &cmd.words[1])?));
            }
            "beginCatch" => {
                if arity != 2 {
                    return Err(Error::wrong_args_msg(
                        "wrong # args: should be \"beginCatch label\"",
                    ));
                }
                raw.push(RawAsmIns::BeginCatch(assemble_operand(
                    interp,
                    &cmd.words[1],
                )?));
            }
            "endCatch" => raw.push(RawAsmIns::EndCatch),
            "label" => {
                if arity != 2 {
                    return Err(Error::wrong_args_msg(
                        "wrong # args: should be \"label name\"",
                    ));
                }
                raw.push(RawAsmIns::Label(assemble_operand(interp, &cmd.words[1])?));
            }
            other => {
                // The instruction word through tclsh's index lookup.
                // must-be 清单 = 诚实实现集（K15 立案分歧：oracle 为
                // 156 名全量候选，两文案必然不同）。
                set_error_code(
                    interp,
                    &ec::lookup_index_instruction(&crate::value::tcl_quote(other)),
                );
                return Err(Error::runtime(
                    format!(
                        "bad instruction \"{}\": must be {}",
                        other, ASSEMBLE_MUST_BE
                    ),
                    crate::error::ErrorCode::Generic,
                ));
            }
        }
    }

    // Second pass: resolve labels to instruction indices.
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    let mut labels: crate::interp::varmap::FxHashedMap<String, usize> =
        crate::interp::varmap::FxHashedMap::default();
    for (i, ins) in raw.iter().enumerate() {
        if let RawAsmIns::Label(name) = ins {
            labels.insert(name.clone(), i);
        }
    }
    // 重复 label 定义 → tclsh 同文错误（cmp_assemble a_dup_label）。
    {
        let mut seen: crate::interp::varmap::FxHashedSet<&str> =
            crate::interp::varmap::FxHashedSet::default();
        for ins in raw.iter() {
            if let RawAsmIns::Label(name) = ins {
                if !seen.insert(name.as_str()) {
                    // tclsh names the label in the code (TclAssembleObjCmd).
                    set_error_code(interp, &ec::assem_duplabel(&name));
                    return Err(Error::runtime(
                        format!("duplicate definition of label \"{}\"", name),
                        crate::error::ErrorCode::Generic,
                    ));
                }
            }
        }
    }
    let mut resolve = |name: &str| -> Result<usize> {
        labels.get(name).copied().ok_or_else(|| {
            set_error_code(interp, &ec::assem_nolabel(&name));
            Error::runtime(
                format!("undefined label \"{}\"", name),
                crate::error::ErrorCode::NotFound,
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

    // 异常语境一致性检查（tclAssembly.c ProcessCatchesInBasicBlock 的
    // 指令级镜像）：每条指令的 (enclosing catch, state) 逐路径一致，
    // 不一致 → "execution reaches an instruction in inconsistent
    // exception contexts"（tclsh TCL ASSEM BADCATCH）。rtcl 子集 =
    // jump/label/beginCatch/endCatch，逐指令传播即可覆盖。
    {
        const NONE: u8 = 0;
        const INCATCH: u8 = 1;
        const CAUGHT: u8 = 2;
        let n = code.len();
        let mut ctx: Vec<(Option<usize>, u8)> = vec![(None, NONE); n.max(1)];
        // 三态：0=未访问。enclosing = 该路径上的 beginCatch 指令下标。
        let mut visited: Vec<Option<(Option<usize>, u8)>> = vec![None; n];
        if n > 0 {
            let mut work = vec![(0usize, None::<usize>, NONE)];
            while let Some((pc, enclosing, state)) = work.pop() {
                if pc >= n {
                    continue;
                }
                match visited[pc] {
                    Some((old_enc, old_state)) => {
                        if old_enc != enclosing {
                            set_error_code(interp, ec::TCL_ASSEM_BADCATCH);
                            return Err(Error::runtime(
                                "execution reaches an instruction in inconsistent exception contexts".to_string(),
                                crate::error::ErrorCode::Generic,
                            ));
                        }
                        if state <= old_state {
                            continue;
                        }
                    }
                    None => {
                        visited[pc] = Some((enclosing, state));
                    }
                }
                ctx[pc] = (enclosing, state);
                match &code[pc] {
                    AsmIns::BeginCatch(target) => {
                        // 直落：进入 catch 体；异常落点：CAUGHT。
                        work.push((pc + 1, Some(pc), INCATCH));
                        work.push((*target, Some(pc), CAUGHT));
                    }
                    AsmIns::EndCatch => {
                        match enclosing {
                            None => {
                                set_error_code(interp, ec::TCL_ASSEM_BADENDCATCH);
                                return Err(Error::runtime(
                                    "endCatch without a corresponding beginCatch".to_string(),
                                    crate::error::ErrorCode::Generic,
                                ));
                            }
                            Some(b) => {
                                // 退出后回到 beginCatch 自身的语境。
                                let (outer_enc, outer_state) = ctx[b];
                                work.push((pc + 1, outer_enc, outer_state));
                            }
                        }
                    }
                    AsmIns::Jump(target) => work.push((*target, enclosing, state)),
                    _ => work.push((pc + 1, enclosing, state)),
                }
            }
            // 代码收尾仍在 catch 内 → "catch still active on exit"。
            let last = n - 1;
            let (_, state) = ctx[last];
            if state >= INCATCH && !matches!(code[last], AsmIns::EndCatch | AsmIns::Jump(_)) {
                set_error_code(interp, ec::TCL_ASSEM_UNCLOSEDCATCH);
                return Err(Error::runtime(
                    "catch still active on exit from assembly code".to_string(),
                    crate::error::ErrorCode::Generic,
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
            AsmIns::Pop => {
                if stack.pop().is_none() {
                    return Err(Error::runtime(
                        "stack underflow".to_string(),
                        crate::error::ErrorCode::Generic,
                    ));
                }
            }
            AsmIns::Swap => {
                let n = stack.len();
                if n < 2 {
                    return Err(Error::runtime(
                        "stack underflow".to_string(),
                        crate::error::ErrorCode::Generic,
                    ));
                }
                stack.swap(n - 1, n - 2);
            }
            AsmIns::Nop | AsmIns::Label => {}
            AsmIns::Over(depth) => {
                // INST_OVER：操作数为立即数，压入栈顶下方 depth 处的
                // 副本（0 = 复制栈顶；cmp_assemble a_over）。
                let d = *depth;
                if d < 0 || (d as usize) >= stack.len() {
                    return Err(Error::runtime(
                        "stack underflow".to_string(),
                        crate::error::ErrorCode::Generic,
                    ));
                }
                let v = stack[stack.len() - 1 - d as usize].clone();
                stack.push(v);
            }
            AsmIns::Jump(target) => pc = *target,
            AsmIns::BeginCatch(handler) => catches.push((*handler, stack.len())),
            AsmIns::EndCatch => {
                catches.pop();
            }
            AsmIns::Invoke(n) => {
                if stack.len() < *n {
                    return Err(Error::runtime(
                        "stack underflow".to_string(),
                        crate::error::ErrorCode::Generic,
                    ));
                }
                let split = stack.len() - n;
                let call: Vec<Value> = stack.drain(split..).collect();
                match interp.dispatch_values(&call) {
                    Ok(v) => stack.push(v),
                    Err(e) => {
                        if !interp.err_is_error(&e) {
                            return Err(e);
                        }
                        // An exception unwinds to the innermost active
                        // range: resume at its label with the stack back
                        // at the depth where the range began.  The catch
                        // consumes the error (nothing leaks into
                        // errorInfo from inside the assembled program).
                        match catches.pop() {
                            Some((handler, depth)) => {
                                stack.truncate(depth);
                                pc = handler;
                            }
                            None => return Err(e),
                        }
                    }
                }
            }
        }
    }
    match stack.len() {
        0 => Ok(Value::empty()),
        1 => Ok(stack.pop().unwrap()),
        n => {
            set_error_code(interp, ec::TCL_ASSEM_BADSTACK);
            Err(Error::runtime(
                format!("stack is unbalanced on exit from the code (depth={})", n),
                crate::error::ErrorCode::Generic,
            ))
        }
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

/// tclScan.c ValidateFormat: check the format and compute how many result
/// slots (variables) it needs.
fn validate_scan_format(
    interp: &mut Interp,
    format: &str,
    num_vars: usize,
) -> Result<(Vec<ScanSpec>, usize)> {
    let chars: Vec<char> = format.chars().collect();
    let mut i = 0usize;
    let mut specs = Vec::new();
    let mut got_xpg = false;
    let mut got_sequential = false;
    let mut obj_index = 0usize; // sequential slot counter
    let mut xpg_size = 0usize;
    let mut nassign: Vec<u32> = vec![0; num_vars];

    macro_rules! nassign_slot {
        ($slot:expr) => {{
            let slot = $slot;
            if slot >= nassign.len() {
                let newsize = if xpg_size > 0 {
                    xpg_size
                } else {
                    nassign.len() + 16
                };
                nassign.resize(newsize.max(slot + 1), 0);
            }
            slot
        }};
    }

    while i < chars.len() {
        let ch = chars[i];
        i += 1;
        if ch != '%' {
            continue;
        }
        // Reading past the end yields '\0', like TclUtfToUniChar at the end
        // of the format: a trailing "%", "%5" or "%1$" dies with
        // `bad scan conversion character "\0"`.
        macro_rules! next_ch {
            () => {
                if i < chars.len() {
                    let c = chars[i];
                    i += 1;
                    c
                } else {
                    '\0'
                }
            };
        }
        let mut ch = next_ch!();
        if ch == '%' {
            continue;
        }
        let suppress = ch == '*';
        if suppress {
            // Suppressed specs skip the XPG check entirely: `%*1$d`
            // reaches the width parser and then errors on '$'.
            ch = next_ch!();
        }
        let mut spec = ScanSpec {
            op: 0,
            suppress,
            width: None,
            xpg: None,
            size: ScanSize::Win32,
        };
        let mut xpg_slot: Option<usize> = None;
        let mut size_mod = false; // SCAN_LONGER|SCAN_BIG seen (not 'h')

        if !suppress && ch.is_ascii_digit() {
            // Possible %n$ XPG specifier.
            let mut j = i - 1;
            let mut val: u64 = 0;
            while j < chars.len() && chars[j].is_ascii_digit() {
                val = val
                    .saturating_mul(10)
                    .saturating_add(chars[j] as u64 - '0' as u64);
                j += 1;
            }
            if j < chars.len() && chars[j] == '$' {
                i = j + 1;
                got_xpg = true;
                if got_sequential {
                    return Err(scan_err(
                        "cannot mix \"%\" and \"%n$\" conversion specifiers",
                        "TCL FORMAT MIXEDSPECTYPES",
                        interp,
                    ));
                }
                if val == 0 || val >= i32::MAX as u64 {
                    return Err(scan_err(
                        "\"%n$\" argument index out of range",
                        "TCL FORMAT INDEXRANGE",
                        interp,
                    ));
                }
                let slot = val as usize - 1;
                if num_vars > 0 && slot >= num_vars {
                    return Err(scan_err(
                        "\"%n$\" argument index out of range",
                        "TCL FORMAT INDEXRANGE",
                        interp,
                    ));
                } else if num_vars == 0 {
                    xpg_size = xpg_size.max(val as usize);
                }
                xpg_slot = Some(slot);
                ch = next_ch!();
            } else {
                // The digits are a width after all.
                got_sequential = true;
                if got_xpg {
                    return Err(scan_err(
                        "cannot mix \"%\" and \"%n$\" conversion specifiers",
                        "TCL FORMAT MIXEDSPECTYPES",
                        interp,
                    ));
                }
            }
        } else if !suppress {
            got_sequential = true;
            if got_xpg {
                return Err(scan_err(
                    "cannot mix \"%\" and \"%n$\" conversion specifiers",
                    "TCL FORMAT MIXEDSPECTYPES",
                    interp,
                ));
            }
        }

        // Width specifier.
        if ch.is_ascii_digit() {
            let mut j = i - 1;
            let mut val: usize = 0;
            while j < chars.len() && chars[j].is_ascii_digit() {
                val = val
                    .saturating_mul(10)
                    .saturating_add(chars[j] as usize - '0' as usize);
                j += 1;
            }
            i = j;
            spec.width = Some(val);
            ch = next_ch!();
        }

        // Size modifiers: 9.1 accepts h（无宽效应）、l、ll、j、q、z、t、
        // L——z/t 是 9.0 新增（8.6.17 拒绝）；宽类落 spec.size（%c/%n/
        // %s/%[ 对 l/ll/j/q/z/t/L 报 BADSIZE，h 放行——oracle 实测）。
        match ch {
            'L' => {
                size_mod = true;
                spec.size = ScanSize::Big;
                ch = next_ch!();
            }
            'l' => {
                size_mod = true;
                if i < chars.len() && chars[i] == 'l' {
                    i += 1;
                    spec.size = ScanSize::Big;
                } else {
                    spec.size = ScanSize::Int64;
                }
                ch = next_ch!();
            }
            'j' | 'q' | 'z' | 't' => {
                size_mod = true;
                spec.size = ScanSize::Int64;
                ch = next_ch!();
            }
            'h' => {
                ch = next_ch!();
            }
            _ => {}
        }

        if !suppress && num_vars > 0 && obj_index >= num_vars {
            // Sequential specifiers ran past the variable list.
            return Err(scan_err(
                "different numbers of variable names and field specifiers",
                "TCL FORMAT FIELDVARMISMATCH",
                interp,
            ));
        }

        match ch {
            'c' => {
                if spec.width.is_some() {
                    return Err(scan_err(
                        "field width may not be specified in %c conversion",
                        "TCL FORMAT BADWIDTH",
                        interp,
                    ));
                }
                if size_mod {
                    return Err(scan_err(
                        "field size modifier may not be specified in %c conversion",
                        "TCL FORMAT BADSIZE",
                        interp,
                    ));
                }
            }
            'n' | 's' | '[' => {
                if size_mod {
                    return Err(scan_err(
                        &format!(
                            "field size modifier may not be specified in %{} conversion",
                            ch
                        ),
                        "TCL FORMAT BADSIZE",
                        interp,
                    ));
                }
                if ch == '[' {
                    // The set body must contain a closing bracket; a leading
                    // ']' or '-' is a literal member.
                    if i >= chars.len() {
                        return Err(scan_err(
                            "unmatched [ in format string",
                            "TCL FORMAT BRACKET",
                            interp,
                        ));
                    }
                    if chars[i] == '^' {
                        i += 1;
                        if i >= chars.len() {
                            return Err(scan_err(
                                "unmatched [ in format string",
                                "TCL FORMAT BRACKET",
                                interp,
                            ));
                        }
                    }
                    if chars[i] == ']' {
                        i += 1;
                        if i >= chars.len() {
                            return Err(scan_err(
                                "unmatched [ in format string",
                                "TCL FORMAT BRACKET",
                                interp,
                            ));
                        }
                    }
                    while i < chars.len() && chars[i] != ']' {
                        i += 1;
                    }
                    if i >= chars.len() {
                        return Err(scan_err(
                            "unmatched [ in format string",
                            "TCL FORMAT BRACKET",
                            interp,
                        ));
                    }
                    i += 1; // the ']'
                }
            }
            'd' | 'e' | 'E' | 'f' | 'g' | 'G' | 'i' | 'o' | 'x' | 'X' | 'b' | 'u' => {}
            _ => {
                return Err(scan_err(
                    &format!("bad scan conversion character \"{}\"", ch),
                    "TCL FORMAT BADTYPE",
                    interp,
                ));
            }
        }

        spec.op = ch as u8;
        spec.xpg = xpg_slot;
        if !suppress {
            let slot = if let Some(x) = xpg_slot { x } else { obj_index };
            let s = nassign_slot!(slot);
            nassign[s] += 1;
            if xpg_slot.is_none() {
                obj_index += 1;
            }
        }
        specs.push(spec);
    }

    let total = if num_vars > 0 {
        num_vars
    } else if xpg_size > 0 {
        xpg_size
    } else {
        obj_index
    };
    for slot in 0..total {
        if nassign.get(slot).copied().unwrap_or(0) > 1 {
            return Err(scan_err(
                "variable is assigned by multiple \"%n$\" conversion specifiers",
                "TCL FORMAT POLYASSIGNED",
                interp,
            ));
        } else if xpg_size == 0 && nassign.get(slot).copied().unwrap_or(0) == 0 {
            return Err(scan_err(
                "variable is not assigned by any conversion specifiers",
                "TCL FORMAT UNASSIGNED",
                interp,
            ));
        }
    }
    Ok((specs, total))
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
    if fmt[i] == ']' || fmt[i] == '-' {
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
            let (lo, hi) = if start_ch < end_ch {
                (start_ch, end_ch)
            } else {
                (end_ch, start_ch)
            };
            ranges.push((lo, hi));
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

/// %d/%u: TclParseNumber DECIMAL_ONLY — decimal digits with optional
/// sign, underscore stops the scan (NO_UNDERSCORE), overflow saturates.
fn scan_decimal(s: &[char], start: usize, limit: usize) -> NumScan {
    let end = start.saturating_add(limit).min(s.len());
    let mut i = start;
    let neg = scan_sign(s, &mut i, end);
    let ds = i;
    let (mag, ovf) = acc_radix(s, &mut i, end, 10);
    if i == ds {
        return NumScan::Fail(i);
    }
    NumScan::Ok {
        mag,
        ovf,
        neg,
        n: i - start,
        ds,
    }
}

/// %x/%X: hex digits with optional sign; a 0x/0X prefix is skipped when
/// hex digits follow, otherwise just the "0" is accepted.
fn scan_x(s: &[char], start: usize, limit: usize) -> NumScan {
    let end = start.saturating_add(limit).min(s.len());
    let mut i = start;
    let neg = scan_sign(s, &mut i, end);
    if i < end && s[i] == '0' && i + 1 < end && (s[i + 1] == 'x' || s[i + 1] == 'X') {
        let mut j = i + 2;
        let ds = j;
        let (mag, ovf) = acc_radix(s, &mut j, end, 16);
        if j > ds {
            return NumScan::Ok {
                mag,
                ovf,
                neg,
                n: j - start,
                ds,
            };
        }
        // Bare or junk prefix: only the "0" was accepted.
        return NumScan::Ok {
            mag: 0,
            ovf: false,
            neg: false,
            n: i + 1 - start,
            ds: i,
        };
    }
    let ds = i;
    let (mag, ovf) = acc_radix(s, &mut i, end, 16);
    if i == ds {
        return NumScan::Fail(i);
    }
    NumScan::Ok {
        mag,
        ovf,
        neg,
        n: i - start,
        ds,
    }
}

/// %b: binary digits with optional sign; a 0b/0B prefix is skipped when
/// binary digits follow, otherwise just the "0" is accepted.
fn scan_b(s: &[char], start: usize, limit: usize) -> NumScan {
    let end = start.saturating_add(limit).min(s.len());
    let mut i = start;
    let neg = scan_sign(s, &mut i, end);
    if i < end && s[i] == '0' && i + 1 < end && (s[i + 1] == 'b' || s[i + 1] == 'B') {
        let mut j = i + 2;
        let ds = j;
        let (mag, ovf) = acc_radix(s, &mut j, end, 2);
        if j > ds {
            return NumScan::Ok {
                mag,
                ovf,
                neg,
                n: j - start,
                ds,
            };
        }
        return NumScan::Ok {
            mag: 0,
            ovf: false,
            neg: false,
            n: i + 1 - start,
            ds: i,
        };
    }
    let ds = i;
    let (mag, ovf) = acc_radix(s, &mut i, end, 2);
    if i == ds {
        return NumScan::Fail(i);
    }
    NumScan::Ok {
        mag,
        ovf,
        neg,
        n: i - start,
        ds,
    }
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
                return NumScan::Ok {
                    mag,
                    ovf,
                    neg,
                    n: j - start,
                    ds,
                };
            }
            return NumScan::Ok {
                mag: 0,
                ovf: false,
                neg: false,
                n: i + 1 - start,
                ds: i,
            };
        }
        // ZERO → zeroo: leading-0 octal ('0' always accepted).
        let ds = i;
        let (mag, ovf) = acc_radix(s, &mut i, end, 8);
        let _ = ds;
        return NumScan::Ok {
            mag,
            ovf,
            neg,
            n: i - start,
            ds,
        };
    }
    if s[i].is_ascii_digit() {
        let ds = i;
        let (mag, ovf) = acc_radix(s, &mut i, end, 10);
        if i == ds {
            return NumScan::Fail(i);
        }
        return NumScan::Ok {
            mag,
            ovf,
            neg,
            n: i - start,
            ds,
        };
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

pub fn cmd_scan(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 3 {
        return Err(Error::wrong_args_with_usage(
            "scan",
            3,
            args.len(),
            "string format ?varName ...?",
        ));
    }
    let input = args[1].as_str().to_string();
    let format = args[2].as_str().to_string();
    let num_vars = args.len() - 3;
    let (_, total) = validate_scan_format(interp, &format, num_vars)?;

    let s: Vec<char> = input.chars().collect();
    let fmt: Vec<char> = format.chars().collect();
    let mut pos = 0usize; // char position in the input
    let mut objs: Vec<Option<Value>> = vec![None; total];
    let mut nconversions = 0usize;
    let mut underflow = false;
    let mut fi = 0usize; // format char index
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

    while fi < fmt.len() {
        let ch = fmt[fi];
        fi += 1;

        if is_tcl_space_ch(ch) {
            // Whitespace in the format skips whitespace in the string;
            // running out of input here is a plain stop, not underflow.
            while pos < s.len() && is_tcl_space_ch(s[pos]) {
                pos += 1;
            }
            continue;
        }
        if ch != '%' {
            // Literal: mismatch or input exhaustion stops the scan (only
            // exhaustion sets underflow).
            if pos >= s.len() {
                underflow = true;
                break;
            }
            let sch = s[pos];
            pos += 1;
            if sch != ch {
                break;
            }
            continue;
        }

        // Parse one specifier (validation already succeeded, so this
        // mirrors the main loop of Tcl_ScanObjCmd).
        let mut ch = fmt[fi];
        fi += 1;
        let mut spec = ScanSpec {
            op: 0,
            suppress: false,
            width: None,
            xpg: None,
            size: ScanSize::Win32,
        };
        if ch == '%' {
            // "%%" literal
            if pos >= s.len() {
                underflow = true;
                break;
            }
            let sch = s[pos];
            pos += 1;
            if sch != '%' {
                break;
            }
            continue;
        }
        if ch == '*' {
            spec.suppress = true;
            if fi < fmt.len() {
                ch = fmt[fi];
                fi += 1;
            }
        } else if ch.is_ascii_digit() {
            let mut j = fi - 1;
            let mut val = 0usize;
            while j < fmt.len() && fmt[j].is_ascii_digit() {
                val = val
                    .saturating_mul(10)
                    .saturating_add(fmt[j] as usize - '0' as usize);
                j += 1;
            }
            if j < fmt.len() && fmt[j] == '$' {
                spec.xpg = Some(val - 1);
                fi = j + 1;
            } else {
                // The digits were a width after all.
                spec.width = Some(val);
                fi = j;
            }
            if fi < fmt.len() {
                ch = fmt[fi];
                fi += 1;
            }
        }
        if spec.width.is_none() && ch.is_ascii_digit() {
            let mut j = fi - 1;
            let mut val = 0usize;
            while j < fmt.len() && fmt[j].is_ascii_digit() {
                val = val
                    .saturating_mul(10)
                    .saturating_add(fmt[j] as usize - '0' as usize);
                j += 1;
            }
            spec.width = Some(val);
            fi = j;
            if fi < fmt.len() {
                ch = fmt[fi];
                fi += 1;
            }
        }
        // Size modifiers (validated already) — 宽类落 spec.size：
        // L/ll = Big；l（单个）/j/q/z/t = Int64；h = Win32 无宽效应。
        if matches!(ch, 'L' | 'l' | 'j' | 'q' | 'z' | 't' | 'h') {
            if ch == 'l' && fi < fmt.len() && fmt[fi] == 'l' {
                fi += 1;
                spec.size = ScanSize::Big;
            } else if ch == 'L' {
                spec.size = ScanSize::Big;
            } else if ch != 'h' {
                spec.size = ScanSize::Int64;
            }
            if fi < fmt.len() {
                ch = fmt[fi];
                fi += 1;
            }
        }
        let op = ch as u8;

        if op == b'n' {
            if !spec.suppress {
                store!(spec, Value::from_int(pos as i64));
            }
            nconversions += 1;
            continue;
        }

        // All other conversions need input.
        if pos >= s.len() {
            underflow = true;
            break;
        }
        if !matches!(op, b'c' | b'[') {
            while pos < s.len() && is_tcl_space_ch(s[pos]) {
                pos += 1;
            }
            if pos >= s.len() {
                underflow = true;
                break;
            }
        }
        // An explicit width of 0 means unlimited.
        let width = match spec.width {
            Some(0) | None => usize::MAX,
            Some(w) => w,
        };

        match op {
            b's' => {
                let start = pos;
                let mut w = width;
                while pos < s.len() && w > 0 {
                    if is_tcl_space_ch(s[pos]) {
                        break;
                    }
                    pos += 1;
                    w -= 1;
                }
                if !spec.suppress {
                    let text: String = s[start..pos].iter().collect();
                    store!(spec, Value::from_str(&text));
                }
            }
            b'[' => {
                let (members, ranges, exclude, next_fi) = build_char_set(&fmt, fi);
                fi = next_fi;
                let start = pos;
                let mut w = width;
                while pos < s.len() && w > 0 {
                    if !char_in_set(&members, &ranges, exclude, s[pos]) {
                        break;
                    }
                    pos += 1;
                    w -= 1;
                }
                if start == pos {
                    // Nothing matched the set: stop processing.
                    break;
                }
                if !spec.suppress {
                    let text: String = s[start..pos].iter().collect();
                    store!(spec, Value::from_str(&text));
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
                            // 定宽管线（9.1 oracle 实测 2026-12-04）：
                            // Win32 = 32 位窗口；Int64 = i64 钳；
                            // Big（ll/L）= 无界 bignum（数字段经共享
                            // bignum 解析器）。
                            if spec.size == ScanSize::Big {
                                if op == b'u' && neg {
                                    return Err(Error::runtime(
                                        "unsigned bignum scans are invalid".to_string(),
                                        crate::error::ErrorCode::Generic,
                                    ));
                                }
                                if let Some(bv) = big_from_span(&s, ds, pos, op, neg) {
                                    store!(spec, bv);
                                }
                            } else {
                                let v = match spec.size {
                                    ScanSize::Win32 => win32_from(mag, ovf, neg),
                                    _ => int64_from(mag, ovf, neg),
                                };
                                if op == b'u' {
                                    // %u reports the u64 reinterpretation
                                    // (tclsh stores a bignum; the decimal
                                    // string matches byte-for-byte).
                                    let u = v as u64;
                                    store!(spec, Value::from_str(&u.to_string()));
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
                        if width == usize::MAX {
                            if stop == s.len() {
                                underflow = true;
                            }
                        } else if stop == pos + width {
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
                            let d = if neg {
                                f64::NEG_INFINITY
                            } else {
                                f64::INFINITY
                            };
                            store!(spec, crate::types::expr_funcs::float_value(d));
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
                            store!(spec, crate::types::expr_funcs::float_value(d));
                        }
                    }
                    FloatScan::Fail(stop) => {
                        if width == usize::MAX {
                            if stop == s.len() {
                                underflow = true;
                            }
                        } else if stop == pos + width {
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
                    if assign_err.is_none() {
                        assign_err = Some(e);
                    }
                }
            }
        }
        if let Some(e) = assign_err {
            return Err(e);
        }
        if underflow && nconversions == 0 {
            Ok(Value::from_int(-1))
        } else {
            Ok(Value::from_int(result))
        }
    } else {
        if underflow && nconversions == 0 {
            return Ok(Value::from_list(&[]));
        }
        let list: Vec<Value> = objs.into_iter().map(|o| o.unwrap_or_default()).collect();
        Ok(Value::from_list(&list))
    }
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
    NumScan::Ok {
        mag,
        ovf,
        neg,
        n: i - start,
        ds,
    }
}

// ── ::tcl::pkgconfig ────────────────────────────────────────────────────

/// Build-configuration table for `::tcl::pkgconfig` (tclPkgConfig.c).
/// Key order and values mirror the reference oracle build (tclsh 8.6.17,
/// Debian) so `pkgconfig list` / `get` render byte-identically; the corpus
/// pins determinism only, byte-parity is the target. Keys are looked up
/// case-sensitively (tclsh: `get LIST` → key not known).
const PKG_CONFIG: &[(&str, &str)] = &[
    ("debug", "0"),
    ("threaded", "1"),
    ("profiled", "0"),
    ("64bit", "0"),
    ("optimized", "1"),
    ("mem_debug", "0"),
    ("compile_debug", "0"),
    ("compile_stats", "0"),
    // tcl-stdlib：scriptdir 与 ::tcl_library 同源（运行期覆盖见
    // pkgconfig get 的 fallback——表值是默认构建占位）。
    // bindir,* 同理运行期覆盖：rtcl 是自包含单二进制、无 configure
    // 前缀，唯一为真的安装陈述 = 运行中二进制所在目录（见
    // pkgconfig_bindir）；表值是 exe 路径不可得时的回退占位。
    ("libdir,runtime", "/usr/lib/x86_64-linux-gnu"),
    ("bindir,runtime", "/usr/bin"),
    ("scriptdir,runtime", "/usr/share/tcltk/tcl8.6"),
    ("includedir,runtime", "/usr/include/tcl8.6"),
    ("docdir,runtime", "/usr/share/man"),
    ("libdir,install", "/usr/lib/x86_64-linux-gnu"),
    ("bindir,install", "/usr/bin"),
    ("scriptdir,install", "/usr/share/tcltk/tcl8.6"),
    ("includedir,install", "/usr/include/tcl8.6"),
    ("docdir,install", "/usr/share/man"),
];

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
    match pkgconfig_resolve_sub(sub) {
        Ok("list") => match args.len() {
            2 => {
                let keys: Vec<Value> = PKG_CONFIG.iter().map(|(k, _)| Value::from_str(k)).collect();
                Ok(Value::from_list(&keys))
            }
            3 => Err(pkgconfig_wrong(
                interp,
                format!("wrong # args: should be \"{invoked} list\""),
            )),
            // Overflow folds back onto the ensemble-level usage.
            _ => Err(pkgconfig_wrong(
                interp,
                format!("wrong # args: should be \"{invoked} subcommand ?arg?\""),
            )),
        },
        // Only "get" remains — resolve_sub yields "get"/"list" exclusively.
        Ok(_) => match args.len() {
            2 => Err(pkgconfig_wrong(
                interp,
                format!("wrong # args: should be \"{invoked} get key\""),
            )),
            3 => {
                let key = args[2].as_str();
                // tcl-stdlib：scriptdir,* 与 ::tcl_library 同源（运行期
                // 真实库目录）；其余键走表值。
                #[cfg(feature = "tcl-stdlib")]
                let scriptdir: Option<String> = if key.starts_with("scriptdir,") {
                    crate::interp::stdlib_data::tcl_library_report()
                } else {
                    None
                };
                let bindir: Option<String> = if key.starts_with("bindir,") {
                    pkgconfig_bindir()
                } else {
                    None
                };
                match PKG_CONFIG.iter().find(|(k, _)| *k == key) {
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
            _ => Err(pkgconfig_wrong(
                interp,
                format!("wrong # args: should be \"{invoked} subcommand ?arg?\""),
            )),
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
    if let Some(found) = SUBS.iter().find(|s| **s == sub) {
        return Ok(found);
    }
    // Empty string prefix-matches every entry (tclsh: `pkgconfig ""` →
    // ambiguous subcommand).
    let matches: Vec<&str> = SUBS
        .iter()
        .copied()
        .filter(|s| s.starts_with(sub))
        .collect();
    match matches.as_slice() {
        [one] => Ok(one),
        [] => Err(false),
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
    if args.len() != 2 {
        return Err(prefix_usage_error(interp, invoked, "table string"));
    }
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
    if args.len() != 2 {
        return Err(prefix_usage_error(interp, invoked, "table string"));
    }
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
    Err((
        e,
        ec::lookup_index(&message, &crate::value::tcl_quote(word)),
    ))
}

fn prefix_match(interp: &mut Interp, invoked: &str, args: &[Value]) -> Result<Value> {
    // tclsh PrefixMatchObjCmd: everything but the last two words is an
    // option, the last two are the table and the word.
    if args.len() < 2 {
        return Err(prefix_usage_error(
            interp,
            invoked,
            "?options? table string",
        ));
    }
    const OPTIONS: [&str; 3] = ["-error", "-exact", "-message"];
    let option_table: Vec<String> = OPTIONS.iter().map(|o| o.to_string()).collect();
    let mut exact = false;
    let mut message = "option";
    let mut err_opts: Option<Vec<Value>> = None;
    let mut i = 0usize;
    while i + 2 < args.len() {
        // The option words go through the same lookup: `-ex` is -exact,
        // `-e` is ambiguous.
        let which = index_in_table(args[i].as_str(), &option_table, "option", false).map_err(
            |(e, code)| {
                set_error_code(interp, &code);
                e
            },
        )?;
        match OPTIONS[which] {
            "-exact" => exact = true,
            "-message" => {
                if i + 3 >= args.len() {
                    set_error_code(interp, ec::TCL_OPERATION_NOARG);
                    return Err(tcl_err("missing value for -message".to_string()));
                }
                i += 1;
                message = args[i].as_str();
            }
            _ => {
                if i + 3 >= args.len() {
                    set_error_code(interp, ec::TCL_OPERATION_NOARG);
                    return Err(tcl_err("missing value for -error".to_string()));
                }
                i += 1;
                let items = super::list::strict_list(interp, &args[i])?;
                if items.len() % 2 != 0 {
                    set_error_code(interp, ec::TCL_VALUE_DICTIONARY);
                    return Err(tcl_err(
                        "error options must have an even number of elements".to_string(),
                    ));
                }
                err_opts = Some(items);
            }
        }
        i += 1;
    }
    let table: Vec<String> = super::list::strict_list(interp, &args[i])?
        .iter()
        .map(|v| v.as_str().to_string())
        .collect();
    let word = args[i + 1].as_str();
    // A miss with `-error` to hand is not this command's error to raise:
    // its code stays as it was.
    let miss = match index_in_table(word, &table, message, exact) {
        Ok(idx) => return Ok(Value::from_str(&table[idx])),
        Err(m) => m,
    };
    match err_opts {
        None => {
            set_error_code(interp, &miss.1);
            Err(miss.0)
        }
        // `-error {}`: an empty result and ok.
        Some(items) if items.is_empty() => Ok(Value::empty()),
        // Otherwise the options are the completion's own, `-code` included:
        // the lookup failed, so the code is the error it reported.
        Some(mut items) => {
            items.push(Value::from_str("-code"));
            items.push(Value::from_int(1));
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
    if args.len() < 2 {
        return Err(prefix_usage_error(interp, invoked, "subcommand ?arg ...?"));
    }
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
    if args.len() != 3 {
        set_error_code(interp, ec::TCL_WRONGARGS);
        return Err(tcl_err(format!(
            "wrong # args: should be \"{} msg options\"",
            invoked
        )));
    }
    let get_opt = |interp: &mut Interp, key: &str| -> Result<(Value, i64)> {
        let v = Value::from_str(args[2].as_str())
            .as_dict()
            .and_then(|d| d.get(key).cloned())
            .ok_or_else(|| {
                set_error_code(interp, ec::TCL_ARGUMENT_MISSING);
                tcl_err(format!("missing return option \"{}\"", key))
            })?;
        let n = v.as_int().ok_or_else(|| {
            set_error_code(interp, ec::TCL_VALUE_INTEGER);
            tcl_err(format!("expected integer but got \"{}\"", v.as_str()))
        })?;
        Ok((v, n))
    };
    let (_, level) = get_opt(interp, "-level")?;
    let (_, mut code) = get_opt(interp, "-code")?;
    if level != 0 {
        code = 2; // TCL_RETURN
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
    if let Some(ec) = Value::from_str(args[2].as_str())
        .as_dict()
        .and_then(|d| d.get("-errorcode").cloned())
    {
        let _ = interp.set_var("::errorCode", ec);
    }
    if let Some(ei) = Value::from_str(args[2].as_str())
        .as_dict()
        .and_then(|d| d.get("-errorinfo").cloned())
    {
        if !ei.as_str().is_empty() {
            // The interp error state is fresh here: set the global variable
            // to the background error's info (a stale caught errorInfo from
            // an earlier command must not be prefixed).
            let _ = interp.set_var("::errorInfo", ei);
        }
    }
    // The handler runs at the global level and may complete with any
    // code.  When it fails, tclsh reports on stderr and returns ok: with
    // no `bgerror` command at all, the restored ::errorInfo of the
    // original error; with one that failed, the three-line report below
    // (the handler's own error is what the interpreter is left holding).
    // rtcl has no init.tcl, so the missing-handler case is the common one
    // — it used to return silently, ::errorCode left naming the failure
    // of the lookup itself.
    // Read off the tables: a `get_var` of an unset variable raises, and
    // that would install its own errorCode.
    let saved_code = interp.global_get("errorCode").cloned();
    let saved_info = interp.global_get("errorInfo").cloned();
    // oracle tclEvent.c（io-53.8 钉形 2026-12-09）：bgerror proc 收
    // **单参** msg——`{bgerror/OK !STOP}`（无 options 字典）。
    let restore_saved = |interp: &mut Interp| {
        for (name, key, saved) in [
            ("::errorCode", "errorCode", saved_code.clone()),
            ("::errorInfo", "errorInfo", saved_info.clone()),
        ] {
            match saved {
                Some(v) => {
                    let _ = interp.set_var(name, v);
                }
                None => {
                    if interp.global_has(key) {
                        let _ = interp.unset_var(name);
                    }
                }
            }
        }
    };
    let handler_args = [Value::from_str("bgerror"), msg.clone()];
    let mut r = interp.dispatch_values(&handler_args);
    let mut safe_hidden_retried = false;
    // TclDefaultBgErrorHandlerObjCmd (tclEvent.c:451-465): any error from
    // the visible bgerror invocation in a safe interp restores the saved
    // interp state (errorCode/errorInfo from the background error) and
    // retries hidden `bgerror` via TclNRInvoke.
    if r.is_err() && interp.sub.is_safe && interp.sub.hidden_cmds.contains_key("bgerror") {
        restore_saved(interp);
        r = super::interp_cmd::invoke_hidden_name(interp, "bgerror", &handler_args);
        safe_hidden_retried = true;
    }
    if let Err(e) = &r {
        if e.is_break() {
            interp.bg_error_break = true;
        } else if interp.err_is_error(e) {
            if safe_hidden_retried {
                // The hidden-call's result is ignored by the C default
                // handler; leave the state quiet (code forced TCL_OK).
            } else if matches!(e, crate::error::Error::InvalidCommand { ref name } if name == "bgerror")
            {
                let info = saved_info
                    .as_ref()
                    .map(|v| v.as_str().to_string())
                    .unwrap_or_default();
                restore_saved(interp);
                let _ = interp.host.console.write_stderr(&format!("{}\n", info));
            } else {
                let _ = interp.host.console.write_stderr(&format!(
                    "bgerror failed to handle background error.\n    Original error: {}\n    Error in bgerror: {}\n",
                    msg.as_str(),
                    e.message_text()
                ));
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
    let sub = if SUBS.contains(&sub_word) {
        sub_word
    } else {
        let matches: Vec<&str> = SUBS
            .iter()
            .copied()
            .filter(|s| s.starts_with(sub_word))
            .collect();
        match matches.as_slice() {
            [one] => *one,
            _ => {
                super::list::set_error_code(
                    interp,
                    &format!(
                        "TCL LOOKUP INDEX subcommand {}",
                        crate::value::tcl_quote(sub_word)
                    ),
                );
                return Err(Error::Msg(format!(
                    "unknown or ambiguous subcommand \"{}\": must be {}",
                    sub_word,
                    SUBS.join(", ").replacen(", split", ", or split", 1)
                )));
            }
        }
    };
    let need = |n: usize| -> std::result::Result<(), Error> {
        if args.len() != n + 2 {
            Err(Error::wrong_args_with_usage(
                format!("{} {}", args[0].as_str(), sub),
                n + 2,
                args.len(),
                match sub {
                    "index" | "offset" => "string grIndex",
                    "range" => "string grFirst grLast",
                    "next" | "prev" => "string indexVar",
                    _ => "string",
                },
            ))
        } else {
            Ok(())
        }
    };
    match sub {
        "length" => {
            need(1)?;
            let s = args[2].as_str();
            let chars: Vec<char> = s.chars().collect();
            let starts = rtcl_unicode::grapheme::cluster_starts(&chars);
            Ok(Value::from_int(starts.len() as i64))
        }
        "index" | "offset" => {
            need(2)?;
            let s = args[2].as_str();
            let chars: Vec<char> = s.chars().collect();
            let starts = rtcl_unicode::grapheme::cluster_starts(&chars);
            let gr_len = starts.len();
            let gr_index = super::list::parse_tcl_index(args[3].as_str(), gr_len)
                .ok_or_else(|| Error::Msg(format!("bad index \"{}\"", args[3].as_str())))?;
            if gr_index < 0 || gr_index >= gr_len as i64 {
                if sub == "offset" {
                    return Ok(Value::from_int(-1));
                }
                return Ok(Value::empty());
            }
            let gi = gr_index as usize;
            let start = starts[gi];
            let end = start + rtcl_unicode::grapheme::cluster_len_at(&chars, start);
            if sub == "offset" {
                return Ok(Value::from_int(start as i64));
            }
            Ok(Value::from_str(
                &chars[start..end].iter().collect::<String>(),
            ))
        }
        "next" | "prev" => {
            need(2)?;
            let s = args[2].as_str();
            let chars: Vec<char> = s.chars().collect();
            let uni_len = chars.len() as i64;
            let var = args[3].as_str().to_string();
            if sub == "next" {
                let mut str_index = match interp.get_var(&var) {
                    // next 的 end 锚 = uniLen（TclGetIntForIndexM max）——
                    // parse_tcl_index 的 end = len-1，传 len+1 抵消。
                    Ok(v) => super::list::parse_tcl_index(v.as_str(), chars.len() + 1)
                        .ok_or_else(|| Error::Msg(format!("bad index \"{}\"", v.as_str())))?,
                    Err(_) => 0,
                };
                if str_index < 0 {
                    str_index = 0;
                }
                let mut width = 0i64;
                let mut out = Value::empty();
                if (str_index as usize) < chars.len() {
                    let si = str_index as usize;
                    width = rtcl_unicode::grapheme::cluster_len_at(&chars, si) as i64;
                    out =
                        Value::from_str(&chars[si..si + width as usize].iter().collect::<String>());
                }
                // C 面：结果 = 簇（越位空）、var = strIndex + grWidth
                //（越位也推进——GraphemeNextCmd 的迭代协议）。
                interp.set_var(&var, Value::from_int(str_index + width))?;
                return Ok(out);
            }
            // prev
            let mut str_index = match interp.get_var(&var) {
                // prev 的 end 锚 = uniLen（同 next）。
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
            let start = rtcl_unicode::grapheme::prev_cluster_start(&chars, end);
            let out = chars[start..end].iter().collect::<String>();
            interp.set_var(&var, Value::from_int(start as i64))?;
            Ok(Value::from_str(&out))
        }
        "range" => {
            need(3)?;
            let s = args[2].as_str();
            let chars: Vec<char> = s.chars().collect();
            let starts = rtcl_unicode::grapheme::cluster_starts(&chars);
            let gr_len = starts.len();
            let first_raw = super::list::parse_tcl_index(args[3].as_str(), gr_len)
                .ok_or_else(|| Error::Msg(format!("bad index \"{}\"", args[3].as_str())))?;
            let last_raw = super::list::parse_tcl_index(args[4].as_str(), gr_len)
                .ok_or_else(|| Error::Msg(format!("bad index \"{}\"", args[4].as_str())))?;
            // tclGrapheme range 走 TclGetIntForIndex 夹取语义（同 lrange）：
            // first<0 → 0；last≥len-1 截到末元素；空串/反向/越界 → 空串。
            // 负 first 不得直接下转 usize（曾 usize::MAX 越界 panic）。
            let first = first_raw.max(0);
            let last = last_raw.min(gr_len as i64 - 1);
            if first > last || first >= gr_len as i64 {
                return Ok(Value::empty());
            }
            let fs = starts[first as usize];
            let ls = starts[last as usize];
            let le = ls + rtcl_unicode::grapheme::cluster_len_at(&chars, ls);
            Ok(Value::from_str(&chars[fs..le].iter().collect::<String>()))
        }
        "reverse" => {
            need(1)?;
            let s = args[2].as_str();
            let chars: Vec<char> = s.chars().collect();
            let starts = rtcl_unicode::grapheme::cluster_starts(&chars);
            let mut out = String::new();
            for &st in starts.iter().rev() {
                let e = st + rtcl_unicode::grapheme::cluster_len_at(&chars, st);
                out.extend(&chars[st..e]);
            }
            Ok(Value::from_str(&out))
        }
        "split" => {
            need(1)?;
            let s = args[2].as_str();
            let chars: Vec<char> = s.chars().collect();
            let starts = rtcl_unicode::grapheme::cluster_starts(&chars);
            let mut out = Vec::with_capacity(starts.len());
            for (k, &st) in starts.iter().enumerate() {
                let e = if k + 1 < starts.len() {
                    starts[k + 1]
                } else {
                    chars.len()
                };
                out.push(Value::from_str(&chars[st..e].iter().collect::<String>()));
            }
            Ok(Value::from_list(&out))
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
static ICU_DYNAMIC_COMMANDS: &[(&str, fn(&mut Interp, &[Value]) -> Result<Value>, &str, &str)] = &[
    (
        "::tcl::unsupported::icu::normalize",
        super::icu_ffi::cmd_normalize,
        "",
        "ICU normalization",
    ),
    (
        "::tcl::unsupported::icu::detect",
        super::icu_ffi::cmd_detect,
        "",
        "Detect string encoding",
    ),
    (
        "::tcl::unsupported::icu::convertto",
        super::icu_ffi::cmd_convertto,
        "",
        "Convert to encoding",
    ),
    (
        "::tcl::unsupported::icu::convertfrom",
        super::icu_ffi::cmd_convertfrom,
        "",
        "Convert from encoding",
    ),
    (
        "::tcl::unsupported::icu::converters",
        super::icu_ffi::cmd_converters,
        "",
        "List available converters",
    ),
    (
        "::tcl::unsupported::icu::aliases",
        super::icu_ffi::cmd_aliases,
        "",
        "List converter aliases",
    ),
];

/// `::tcl::unsupported::loadIcu` — tclIcu.c:1538 TclLoadIcuObjCmd：
/// 无参 → dlopen ICU + 注册 icu::* + 空结果；有参 → wrong args（oracle
/// 钉形 2026-12-05：`should be "::tcl::unsupported::loadIcu "`——usage
/// 空串仍带尾空格，Tcl_WrongNumArgs 渲染形）。库装载失败 = 不注册、
/// 不报错（oracle TclIcuInit 同——icu.test 的 icu 约束按命令缺席翻 0）。
pub fn cmd_load_icu(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 1 {
        return Err(Error::runtime(
            format!("wrong # args: should be \"{} \"", args[0].as_str()),
            ErrorCode::InvalidOp,
        ));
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
