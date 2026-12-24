//! Package system —— tclPkg.c 的 Rust 对应物（N1 机制收敛，逐函数移植）：
//!
//! - `CheckVersionAndConvert` → [`check_version`]：版本语法（数字/`.`/`a`/`b`，
//!   `+` 截断）与内部表示（`.`→0 段、`a`→-2、`b`→-1 段）+ stable 旗标。
//! - `CompareVersions` → [`compare_versions`]：段逐对比较（缺段 = 空 = 0、
//!   符号捷径、双负翻转、thisIsMajor 只在首段差时为真）。
//! - `CheckRequirement`/`RequirementSatisfied` → [`check_requirement`]/
//!   [`requirement_satisfied`]：`V`（同主版本兼容下界）、`V-`、`V1-V2`
//!   （内部等值 = 精确，否则 min≤have<max，均带 a0 padding）。
//! - `Tcl_PackageObjCmd` → [`cmd_package`]：options/词法/错误词逐字节。
//! - require 流水线 = [`pkg_require_core`]（provided 直查 Final）→
//!   [`select_package`]（循环依赖检测 + 最高满足/最高稳定选择 + ifneeded
//!   脚本全局执行）→ [`pkg_unknown_step`]（`package unknown` 链，无
//!   requirement 传字面 `0-`）→ [`select_package_final`]（三态错误 + 不良
//!   装载除账）→ [`pkg_require_core_final`]（can't find/version conflict）。
//! - `Tcl_PkgProvideEx` → provide 冲突（同版本幂等）；`Tcl_PkgPresentEx`
//!   → present 不装载语义 + TCL LOOKUP PACKAGE。
//!
//! reference: .refer/tcl910/tcl9.1.0/generic/tclPkg.c（只读）。

use crate::error::{Error, ErrorCode, Result};
use crate::interp::Interp;
use crate::value::Value;

use super::compat::{bail, err, fail, prefix_hit};
use super::list::set_error_code;
use crate::interp::error_code as ec;

use super::fpmath::row_fns;

/// 错误词面 `option ?arg ...?`（tclPkg.c:1090 Tcl_WrongNumArgs）。
const USAGE_OPTIONS: &str = "option ?arg ...?";

/// oracle 钉形 option 表（tclPkg.c:1066 pkgOptions，按 must-be 文本序）。
const PKG_SUBCMDS: &[&str] = &[
    "files",
    "forget",
    "ifneeded",
    "names",
    "prefer",
    "present",
    "provide",
    "require",
    "unknown",
    "vcompare",
    "versions",
    "vsatisfies",
];

// Wrong-args error with the current argument count.
fn wa(args: &[Value], name: &str, min: usize, usage: &str) -> Error {
    Error::wrong_args_with_usage(name, min, args.len(), usage)
}

fn pkg_fail(interp: &mut Interp, code: &str, msg: String, kind: ErrorCode) -> Result<Value> {
    set_error_code(interp, code);
    Err(Error::runtime(msg, kind))
}

// Requirement split point: `+` disables the range dash.
fn req_dash(req: &str) -> Option<usize> {
    if req.contains('+') {
        None
    } else {
        req.find('-')
    }
}

pub fn cmd_package(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(wa(args, "package", 2, USAGE_OPTIONS));
    }
    let raw = args[1].as_str();
    let (subcmd, count) = prefix_hit(PKG_SUBCMDS, raw);
    let Some(subcmd) = subcmd else {
        set_error_code(interp, &ec::lookup_index_option(raw));
        let kind = if count > 1 { "ambiguous" } else { "bad" };
        return Err(Error::runtime(
            format!(
                "{} option \"{raw}\": must be {}",
                kind,
                super::compat::render_choices(PKG_SUBCMDS)
            ),
            ErrorCode::InvalidOp,
        ));
    };
    if matches!(
        subcmd,
        "present" | "ifneeded" | "names" | "versions" | "files" | "forget"
    ) {
        crate::interp::extensions::autoload_package_query(interp)?;
    }
    match subcmd {
        "provide" => pkg_provide(interp, args),
        "require" => pkg_require(interp, args),
        "present" => pkg_present(interp, args),
        "ifneeded" => pkg_ifneeded(interp, args),
        "unknown" => pkg_unknown(interp, args),
        "names" => pkg_names(interp, args),
        "versions" => pkg_versions(interp, args),
        "prefer" => pkg_prefer(interp, args),
        "files" => pkg_files(interp, args),
        "forget" => pkg_forget(interp, args),
        "vcompare" => pkg_vcompare(interp, args),
        "vsatisfies" => pkg_vsatisfies(interp, args),
        _ => unreachable!("resolved above"),
    }
}

// ── 版本内部表示（tclPkg.c CheckVersionAndConvert）────────────────

// 版本语法 + 内部表示：`.` → 0 段、`a` → -2、`b` → -1、`+` 截断解析；
// 规则（TIP 268）：首字符须数字；其余仅数字/`.`/`a`/`b`；a/b 至多一个；
// a/b 与 `.` 不相邻（前后皆禁）；不得以 `.`/`a`/`b` 结尾。返回
// (段表, stable 旗标)。None = 语法错。
fn version_sep(c: u8) -> i64 {
    if c == b'.' {
        0
    } else if c == b'a' {
        -2
    } else {
        -1
    }
}

pub fn check_version(s: &str) -> Option<(Vec<i64>, bool)> {
    let b = s.as_bytes();
    let first = *b.first().filter(|c| c.is_ascii_digit())?;
    let (mut segs, mut unstable) = (Vec::new(), false);
    let (mut cur, mut prev) = ((first - b'0') as i64, first);
    for &c in &b[1..] {
        if c == b'+' {
            break;
        }
        if c.is_ascii_digit() {
            cur = cur * 10 + (c - b'0') as i64;
        } else if matches!(c, b'.' | b'a' | b'b') {
            if prev == b'.' || (c == b'.' && matches!(prev, b'a' | b'b')) || (c != b'.' && unstable)
            {
                return None;
            }
            unstable |= c != b'.';
            segs.extend([cur, version_sep(c)]);
            cur = 0;
        } else {
            return None;
        }
        prev = c;
    }
    if matches!(prev, b'.' | b'a' | b'b') {
        return None;
    }
    segs.push(cur);
    Some((segs, !unstable))
}

// `expected version number but got "…"`（tclPkg.c:1746 出口；errorCode
// 由调用方以 [`version_code`] 置 TCL VALUE VERSION）。
fn version_error(s: &str) -> Error {
    Error::runtime(
        format!("expected version number but got \"{s}\""),
        ErrorCode::Generic,
    )
}
fn ver_error(interp: &mut Interp, s: &str) -> Error {
    set_error_code(interp, ec::TCL_VALUE_VERSION);
    version_error(s)
}

/// 语法检查 + 错误码落账（tclPkg.c 每个 CheckVersionAndConvert 调用点
/// 均为「错即返回」——errorCode TCL VALUE VERSION）。
fn ver_check(interp: &mut Interp, s: &str) -> Result<(Vec<i64>, bool)> {
    check_version(s).ok_or_else(|| ver_error(interp, s))
}

/// tclPkg.c CompareVersions：段逐对比较。缺段 = 空 token（数值 0、
/// 非负）；符号捷径（负 vs 非负立断）；双负先比绝对值再翻转符号；
/// `is_major` 仅首段差时为真（每次成功匹配后即清零）。返回 (-1|0|1, major)。
fn compare_versions(v1: &[i64], v2: &[i64]) -> (i32, bool) {
    let n = v1.len().max(v2.len());
    for i in 0..n {
        let (a, b) = (
            v1.get(i).copied().unwrap_or(0),
            v2.get(i).copied().unwrap_or(0),
        );
        if a != b {
            return (if a < b { -1 } else { 1 }, i == 0);
        }
    }
    (0, n == 0)
}

/// tclPkg.c CheckRequirement：requirement 语法
/// `version | version-version | version-`；含 `+` 一律按简单版本；
/// 首段后再现 `-` → `expected versionMin-versionMax but got "…"`。
fn req_check(interp: &mut Interp, req: &str) -> Result<()> {
    let Some(d) = req_dash(req) else {
        return ver_check(interp, req).map(|_| ());
    };
    if req[d + 1..].contains('-') {
        set_error_code(interp, ec::TCL_VALUE_VERSIONRANGE);
        return Err(Error::runtime(
            format!("expected versionMin-versionMax but got \"{req}\""),
            ErrorCode::Generic,
        ));
    }
    let (min_s, max_s) = (&req[..d], &req[d + 1..]);
    if check_version(min_s).is_none() {
        return Err(ver_error(interp, min_s));
    }
    if !max_s.is_empty() && check_version(max_s).is_none() {
        return Err(ver_error(interp, max_s));
    }
    Ok(())
}

// tclPkg.c RequirementSatisfied（前提：req 已过语法检查）。
fn version_a0(mut v: Vec<i64>) -> Vec<i64> {
    v.push(-2);
    v
}

fn requirement_satisfied(have: &[i64], req: &str) -> bool {
    let Some(d) = req_dash(req) else {
        let Some(reqi) = check_version(req).map(|(v, _)| version_a0(v)) else {
            return false;
        };
        let (res, is_major) = compare_versions(have, &reqi);
        return res == 0 || (res == 1 && !is_major);
    };
    let (min_s, max_s) = (&req[..d], &req[d + 1..]);
    if max_s.is_empty() {
        return check_version(min_s)
            .is_some_and(|(v, _)| compare_versions(have, &version_a0(v)).0 >= 0);
    }
    let (Some((min, _)), Some((max, _))) = (check_version(min_s), check_version(max_s)) else {
        return false;
    };
    if compare_versions(&min, &max).0 == 0 {
        return compare_versions(&min, have).0 == 0;
    }
    compare_versions(&version_a0(min), have).0 <= 0
        && compare_versions(have, &version_a0(max)).0 < 0
}

// tclPkg.c SomeRequirementSatisfied：任一 requirement 满足即真。
fn some_requirement_satisfied(have: &[i64], reqs: &[String]) -> bool {
    reqs.iter().any(|r| requirement_satisfied(have, r))
}

// tclPkg.c AddRequirementsToResult：`exactly V`（奇长、中点 `-`、
// 两半字节等值）或原文。逐字节按 C 的 byte-length 语义。
fn requirements_to_result(reqs: &[String]) -> String {
    reqs.iter()
        .map(|v| {
            let vb = v.as_bytes();
            let len = vb.len();
            if (len & 1) != 0 && vb[len / 2] == b'-' && &vb[..len / 2] == &vb[len / 2 + 1..] {
                format!(" exactly {}", &v[len / 2 + 1..])
            } else {
                format!(" {v}")
            }
        })
        .collect()
}

// ── require 流水线（tclPkg.c PkgRequireCore 族）──────────────────

const REQUIRE_USAGE: &str = "?-exact? package ?requirement ...?";

fn parse_require_args(
    interp: &mut Interp,
    args: &[Value],
    cmd: &str,
) -> Result<(String, Vec<String>)> {
    if args.len() < 3 || (args[2].as_str() == "-exact" && args.len() != 5) {
        return Err(wa(args, cmd, 3, REQUIRE_USAGE));
    }
    if args[2].as_str() == "-exact" {
        let version = args[4].as_str();
        ver_check(interp, version)?;
        return Ok((
            args[3].as_str().to_string(),
            vec![format!("{version}-{version}")],
        ));
    }
    for r in &args[3..] {
        req_check(interp, r.as_str())?;
    }
    Ok((
        args[2].as_str().to_string(),
        args[3..].iter().map(|v| v.as_str().to_string()).collect(),
    ))
}

/// `package require ?-exact? package ?requirement ...?`
fn pkg_require(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let (name, reqs) = parse_require_args(interp, args, "package require")?;
    use super::super::commands::coro::RustLoopKind;
    // Coroutine suspension inside the ifneeded / unknown script: the
    // frozen bytecode level replays this command after the script's
    // continuation finishes; consume the armed Rust continuation and run
    // the post-eval half of Tcl_PkgRequireEx.
    if let Some(rr) = super::super::commands::coro::take_rust_loop_resume(
        interp,
        |k| {
            matches!(
                k,
                RustLoopKind::PkgRequire { .. } | RustLoopKind::PkgUnknown { .. }
            )
        },
        args,
    ) {
        return match rr.kind {
            RustLoopKind::PkgRequire {
                name,
                version_to_provide,
                reqs,
                script,
            } => select_package_final(
                interp,
                &name,
                &reqs,
                &version_to_provide,
                &script,
                Ok(rr.feed),
            ),
            RustLoopKind::PkgUnknown { name, reqs } => {
                pkg_unknown_finish(interp, &name, &reqs, Ok(rr.feed))
            }
            _ => unreachable!("predicate matched"),
        };
    }
    pkg_require_core(interp, &name, &reqs, true, args)
}

/// 合成错误（SelectPackageFinal 三态 / unknown 链 bad-code）：info 基线
/// = 消息本身（oracle Tcl_AppendObjToErrorInfo 对无在册 errorInfo 的
/// 初始化律：先记当前 result 再续挂帧），fresh=false 使站点续挂
/// `invoked from within` 帧。
fn synthetic_error(interp: &mut Interp, msg: String, code: &str, frame: &str) -> Error {
    interp.error_state.set_err_info(Some(msg.clone()));
    interp.error_state.set_err_fresh(false);
    append_script_frame(interp, frame);
    set_error_code(interp, code);
    Error::runtime(msg, ErrorCode::Generic)
}

// PkgRequireCore：provided 在册 → Final；否则 SelectPackage。
fn pkg_require_core(
    interp: &mut Interp,
    name: &str,
    reqs: &[String],
    allow_unknown: bool,
    call_args: &[Value],
) -> Result<Value> {
    let mut effective = interp
        .pkg
        .package_aliases
        .get(name)
        .cloned()
        .unwrap_or_else(|| name.to_string());
    if !interp.pkg.packages.contains_key(&effective) {
        if let Err(e) = interp.ensure_package_module(name) {
            return pkg_fail(
                interp,
                ec::TCL_PACKAGE_UNFOUND,
                format!("can't find package {name}: {e}"),
                ErrorCode::NotFound,
            );
        }
        effective = interp
            .pkg
            .package_aliases
            .get(name)
            .cloned()
            .unwrap_or_else(|| name.to_string());
    }
    match interp.pkg.packages.get(&effective).cloned() {
        Some(have) => pkg_require_core_final(interp, name, Some(&have), reqs),
        None => select_package(interp, name, reqs, allow_unknown, call_args),
    }
}

/// PkgRequireCoreFinal：can't find（附 requirement 尾，TCL PACKAGE
/// UNFOUND）/版本冲突（VERSIONCONFLICT）。
fn pkg_require_core_final(
    interp: &mut Interp,
    name: &str,
    have: Option<&str>,
    reqs: &[String],
) -> Result<Value> {
    let Some(have) = have else {
        return pkg_fail(
            interp,
            ec::TCL_PACKAGE_UNFOUND,
            format!("can't find package {name}{}", requirements_to_result(reqs)),
            ErrorCode::NotFound,
        );
    };
    if !reqs.is_empty() {
        let Some((havei, _)) = check_version(have) else {
            set_error_code(interp, ec::TCL_VALUE_VERSION);
            return Err(version_error(have));
        };
        if !some_requirement_satisfied(&havei, reqs) {
            return pkg_fail(
                interp,
                ec::TCL_PACKAGE_VERSIONCONFLICT,
                format!(
                    "version conflict for package \"{name}\": have {have}, need{}",
                    requirements_to_result(reqs)
                ),
                ErrorCode::Generic,
            );
        }
    }
    Ok(Value::from_str(have))
}

fn ifneeded_match(ver: &str, reqs: &[String], stable_only: bool) -> Option<Vec<i64>> {
    check_version(ver)
        .filter(|(vi, stable)| {
            (!stable_only || *stable) && (reqs.is_empty() || some_requirement_satisfied(vi, reqs))
        })
        .map(|(vi, _)| vi)
}
fn higher_version(vi: &[i64], best: &Option<(Vec<i64>, String, String)>) -> bool {
    best.as_ref()
        .map_or(true, |(cur, _, _)| compare_versions(vi, cur).0 > 0)
}

fn pick_ifneeded(
    interp: &Interp,
    name: &str,
    reqs: &[String],
    stable_only: bool,
) -> Option<(String, String)> {
    let mut best: Option<(Vec<i64>, String, String)> = None;
    for (ver, script, _) in interp.pkg.packages_ifneeded.get(name)? {
        let Some(vi) = ifneeded_match(ver, reqs, stable_only) else {
            continue;
        };
        if higher_version(&vi, &best) {
            best = Some((vi, ver.clone(), script.clone()));
        }
    }
    best.map(|(_, ver, script)| (ver, script))
}
/// SelectPackage：循环依赖检测 → 最高满足（stable 偏好）ifneeded
/// 脚本 → 无登记且允许时走 `package unknown` 链（C: Step2 后复扫不再
/// 重入 unknown——`allow_unknown=false`）。
fn select_package(
    interp: &mut Interp,
    name: &str,
    reqs: &[String],
    allow_unknown: bool,
    call_args: &[Value],
) -> Result<Value> {
    if let Some(vip) = interp.pkg.package_inprogress.get(name).cloned() {
        let msg = format!(
            "circular package dependency: attempt to provide {name} {vip} requires {name}{}",
            requirements_to_result(reqs)
        );
        return pkg_fail(interp, ec::TCL_PACKAGE_CIRCULARITY, msg, ErrorCode::Generic);
    }
    let best = pick_ifneeded(interp, name, reqs, false);
    let best = if interp.pkg.package_prefer == "stable" {
        pick_ifneeded(interp, name, reqs, true).or(best)
    } else {
        best
    };
    let Some((version_to_provide, script)) = best else {
        return if allow_unknown {
            pkg_unknown_step(interp, name, reqs, call_args)
        } else {
            pkg_require_core_final(interp, name, None, reqs)
        };
    };
    interp
        .pkg
        .package_inprogress
        .insert(name.to_string(), version_to_provide.clone());
    let eval_res = eval_global_pkg(interp, &script);
    if eval_res.as_ref().err().is_some_and(|e| e.is_suspend()) {
        super::super::commands::coro::arm_rust_loop_resume(
            interp,
            super::super::commands::coro::RustLoopKind::PkgRequire {
                name: name.to_string(),
                version_to_provide: version_to_provide.clone(),
                reqs: reqs.to_vec(),
                script: script.clone(),
            },
            call_args,
        );
    }
    select_package_final(interp, name, reqs, &version_to_provide, &script, eval_res)
}

fn select_package_final(
    interp: &mut Interp,
    name: &str,
    reqs: &[String],
    version_to_provide: &str,
    script: &str,
    eval_res: Result<Value>,
) -> Result<Value> {
    interp.pkg.package_inprogress.remove(name);
    let fail = |tail: String| {
        format!("attempt to provide package {name} {version_to_provide} failed: {tail}")
    };
    let (msg, code) = match eval_res {
        Ok(_) => match interp.pkg.packages.get(name).cloned() {
            None => (
                fail(format!("no version of package {name} provided")),
                "TCL PACKAGE UNPROVIDED",
            ),
            Some(have) => {
                let (pi, vi) = (
                    check_version(&have).map(|(v, _)| v),
                    check_version(version_to_provide).map(|(v, _)| v),
                );
                if matches!((pi, vi), (Some(p), Some(v)) if compare_versions(&p, &v).0 == 0) {
                    #[cfg(feature = "file")]
                    commit_package_files(interp, name, Some(script));
                    return pkg_require_core_final(interp, name, Some(&have), reqs);
                }
                (
                    fail(format!("package {name} {have} provided instead")),
                    "TCL PACKAGE WRONGPROVIDE",
                )
            }
        },
        Err(ref e) if is_bad_return_code(e) => (
            fail(format!("bad return code: {}", completion_code(e))),
            "TCL PACKAGE BADRESULT",
        ),
        Err(e) => {
            append_script_frame(
                interp,
                &format!("package ifneeded {name} {version_to_provide}"),
            );
            interp.pkg.packages.remove(name);
            interp.pkg.package_inprogress.remove(name);
            return Err(e);
        }
    };
    let frame = format!("package ifneeded {name} {version_to_provide}");
    let e = synthetic_error(interp, msg, code, &frame);
    interp.pkg.packages.remove(name);
    Err(e)
}

/// PkgRequireCoreStep1：`package unknown` 处理器链。
fn pkg_unknown_step(
    interp: &mut Interp,
    name: &str,
    reqs: &[String],
    call_args: &[Value],
) -> Result<Value> {
    let Some(handler) = interp.pkg.package_unknown_handler.clone() else {
        return pkg_require_core_final(interp, name, None, reqs);
    };
    // handler 串按**原文**作脚本头（tclPkg.c DString：Tcl_DStringAppend
    // script 原文 + 逐个 appendElement 实参尾）。
    let mut handler_args = vec![Value::from_str(name)];
    if reqs.is_empty() {
        handler_args.push(Value::from_str("0-"));
    } else {
        handler_args.extend(reqs.iter().map(|w| Value::from_str(w)));
    }
    let arg_tail = Value::from_list(&handler_args).as_str().to_string();
    let eval_res = eval_global_pkg(interp, &format!("{handler} {arg_tail}"));
    if eval_res.as_ref().err().is_some_and(|e| e.is_suspend()) {
        super::super::commands::coro::arm_rust_loop_resume(
            interp,
            super::super::commands::coro::RustLoopKind::PkgUnknown {
                name: name.to_string(),
                reqs: reqs.to_vec(),
            },
            call_args,
        );
    }
    pkg_unknown_finish(interp, name, reqs, eval_res)
}

fn pkg_unknown_finish(
    interp: &mut Interp,
    name: &str,
    reqs: &[String],
    eval_res: Result<Value>,
) -> Result<Value> {
    match eval_res {
        Err(e) if !is_bad_return_code(&e) => {
            append_script_frame(interp, "package unknown");
            Err(e)
        }
        Err(e) => {
            set_error_code(interp, ec::TCL_PACKAGE_BADRESULT);
            Err(err!("bad return code: {}", completion_code(&e)))
        }
        Ok(_) => {
            #[cfg(feature = "file")]
            commit_package_files(interp, name, None);
            if let Some(have) = interp.pkg.packages.get(name).cloned() {
                return pkg_require_core_final(interp, name, Some(&have), reqs);
            }
            select_package(interp, name, reqs, false, &[])
        }
    }
}

// ── provide / present ────────────────────────────────────────────

/// `package provide package ?version?`
fn pkg_provide(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if !(3..=4).contains(&args.len()) {
        return Err(wa(args, "package provide", 3, "package ?version?"));
    }
    let name = args[2].as_str();
    if args.len() == 3 {
        return Ok(interp
            .pkg
            .packages
            .get(name)
            .map_or_else(Value::empty, |v| Value::from_str(v)));
    }
    let version = args[3].as_str();
    ver_check(interp, version)?;
    if let Some(have) = interp.pkg.packages.get(name).cloned() {
        if let (Some(p), Some(v)) = (
            check_version(&have).map(|x| x.0),
            check_version(version).map(|x| x.0),
        ) {
            if compare_versions(&p, &v).0 != 0 {
                fail!(
                    interp,
                    ec::TCL_PACKAGE_VERSIONCONFLICT,
                    "conflicting versions provided for package \"{name}\": {have}, then {version}"
                );
            }
            return Ok(Value::empty());
        }
    }
    interp
        .pkg
        .packages
        .insert(name.to_string(), version.to_string());
    Ok(Value::empty())
}

/// `package present ?-exact? package ?requirement ...?` —— 只查 provided
/// 面；未在册 = not present（TCL LOOKUP PACKAGE），从不触发装载
/// （tclPkg.c PKG_PRESENT）。
fn pkg_present(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let exact = args.get(2).is_some_and(|v| v.as_str() == "-exact");
    let (name, reqs) = parse_require_args(interp, args, "package present")?;
    if let Some(have) = interp.pkg.packages.get(name.as_str()).cloned() {
        return pkg_require_core_final(interp, &name, Some(&have), &reqs);
    }
    let version_shown = if exact {
        Some(args[4].as_str().to_string())
    } else {
        args.get(3)
            .filter(|v| check_version(v.as_str()).is_some())
            .map(|v| v.as_str().to_string())
    };
    set_error_code(interp, &ec::lookup_package(&name));
    let msg = match version_shown {
        Some(v) => format!("package {name} {v} is not present"),
        None => format!("package {name} is not present"),
    };
    Err(err!(@s NotFound, msg))
}

// ── ifneeded / unknown / prefer / forget / names / versions ─────

/// `package ifneeded package version ?script?`
fn pkg_ifneeded(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 4 || args.len() > 5 {
        return Err(wa(args, "package ifneeded", 4, "package version ?script?"));
    }
    let (name, version) = (args[2].as_str(), args[3].as_str());
    ver_check(interp, version)?;
    let vi = check_version(version).map(|(v, _)| v);
    if args.len() == 5 {
        let src = interp.pkg.pkg_sourcing_pkgindex.clone().or_else(|| {
            let s = interp.script_name();
            (!s.is_empty()).then(|| s.to_string())
        });
        let entries = interp
            .pkg
            .packages_ifneeded
            .entry(name.to_string())
            .or_default();
        let script = args[4].as_str().to_string();
        match ifneeded_pos(entries, &vi, version) {
            Some(pos) => {
                entries[pos].1 = script;
                entries[pos].2 = src;
            }
            None => entries.push((version.to_string(), script, src)),
        }
        return Ok(Value::empty());
    }
    Ok(interp
        .pkg
        .packages_ifneeded
        .get(name)
        .and_then(|entries| {
            ifneeded_pos(entries, &vi, version).map(|pos| Value::from_str(&entries[pos].1))
        })
        .unwrap_or_else(Value::empty))
}

fn version_matches(v: &str, vi: &Option<Vec<i64>>, version: &str) -> bool {
    match (vi, check_version(v).map(|(x, _)| x)) {
        (Some(a), Some(b)) => compare_versions(a, &b).0 == 0,
        _ => v == version,
    }
}

fn ifneeded_pos(
    entries: &[(String, String, Option<String>)],
    vi: &Option<Vec<i64>>,
    version: &str,
) -> Option<usize> {
    entries
        .iter()
        .position(|(v, _, _)| version_matches(v, vi, version))
}

fn values_list(items: &[String]) -> Value {
    Value::from_list(&items.iter().map(|s| Value::from_str(s)).collect::<Vec<_>>())
}

/// `package unknown ?command?`
fn pkg_unknown(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() > 3 {
        return Err(wa(args, "package unknown", 2, "?command?"));
    }
    if args.len() == 3 {
        let script = args[2].as_str();
        interp.pkg.package_unknown_handler = (!script.is_empty()).then(|| script.to_string());
        return Ok(Value::empty());
    }
    Ok(interp
        .pkg
        .package_unknown_handler
        .as_deref()
        .map_or_else(Value::empty, Value::from_str))
}

/// `package prefer ?latest|stable?` —— 粘性下移（C:1438 `newPref <
/// packagePrefer` 才采纳：latest(0) 一经设置不可回 stable(1)）。
fn pkg_prefer(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() > 3 {
        return Err(wa(args, "package prefer", 2, "?latest|stable?"));
    }
    if let Some(pref) = args.get(2).map(|v| v.as_str()) {
        if !matches!(pref, "latest" | "stable") {
            set_error_code(interp, &ec::lookup_index("preference", pref));
            bail!(
                InvalidOp,
                "bad preference \"{pref}\": must be latest or stable"
            );
        }
        if pref == "latest" {
            interp.pkg.package_prefer = pref.to_string();
        }
    }
    Ok(Value::from_str(&interp.pkg.package_prefer))
}

/// `package forget ?name ...?` —— 摘除 provided 与 ifneeded 登记
/// （specs PackageForgetDropsAllInformation）；零实参 = no-op。
fn pkg_forget(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    for arg in &args[2..] {
        interp.pkg.packages.remove(arg.as_str());
        interp.pkg.packages_ifneeded.remove(arg.as_str());
        interp.pkg.package_files.remove(arg.as_str());
        interp.pkg.package_inprogress.remove(arg.as_str());
    }
    Ok(Value::empty())
}

/// `package names` —— provided **或** ifneeded 在册者（C:1245
/// `version != NULL || availPtr != NULL`）；排序输出（无测试钉非排序序）。
fn pkg_names(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 2 {
        return Err(wa(args, "package names", 2, ""));
    }
    let names: std::collections::BTreeSet<String> = interp
        .pkg
        .packages
        .keys()
        .chain(interp.pkg.packages_ifneeded.keys())
        .cloned()
        .collect();
    Ok(values_list(&names.into_iter().collect::<Vec<_>>()))
}

// `package versions package` —— ifneeded 登记版本，**注册序**（specs
// PackageIfneededVersionsListsRegistered）。
fn pkg_versions(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 3 {
        Err(wa(args, "package versions", 3, "package"))
    } else {
        Ok(Value::from_list(
            &interp
                .pkg
                .packages_ifneeded
                .get(args[2].as_str())
                .map_or_else(Vec::new, |entries| {
                    entries.iter().map(|(v, _, _)| Value::from_str(v)).collect()
                }),
        ))
    }
}

// `package files name` —— 装载期 source 的文件清单（specs interp.allium
// msgcat 钉形；commit 见 [`commit_package_files`]）。
fn pkg_files(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 3 {
        Err(wa(args, "package files", 3, "package"))
    } else {
        Ok(Value::from_list(
            &interp
                .pkg
                .package_files
                .get(args[2].as_str())
                .map_or_else(Vec::new, |fs| {
                    fs.iter().map(|f| Value::from_str(f)).collect()
                }),
        ))
    }
}

/// `package vcompare version1 version2`
fn pkg_vcompare(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 4 {
        return Err(wa(args, "package vcompare", 4, "version1 version2"));
    }
    let (ia, ib) = (
        ver_check(interp, args[2].as_str())?.0,
        ver_check(interp, args[3].as_str())?.0,
    );
    Ok(Value::from_int(compare_versions(&ia, &ib).0 as i64))
}

/// `package vsatisfies version ?requirement ...?`
fn pkg_vsatisfies(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 4 {
        return Err(wa(
            args,
            "package vsatisfies",
            4,
            "version ?requirement ...?",
        ));
    }
    let havei = ver_check(interp, args[2].as_str())?.0;
    for r in &args[3..] {
        req_check(interp, r.as_str())?;
    }
    let reqs: Vec<String> = args[3..].iter().map(|v| v.as_str().to_string()).collect();
    Ok(Value::from_bool(some_requirement_satisfied(&havei, &reqs)))
}

// ── 支撑面 ───────────────────────────────────────────────────────

// 脚本层完成码物化：break=3 / continue=4 / return=用户码（缺省 2）。
// oracle 钉形：ifneeded 登记脚本 `{break}` → bad return code: 3；
// `{return -code 2}` → bad return code: 2（proc 内 break 在 proc 边界
// 物化为 error，不走此路）。
fn is_bad_return_code(e: &Error) -> bool {
    e.is_break() || e.is_continue() || (e.is_return() && e.deferred_code() != 1)
}
fn completion_code(e: &Error) -> i32 {
    if e.is_break() {
        3
    } else if e.is_continue() {
        4
    } else if e.is_return() {
        if e.deferred_code() == 0 {
            2
        } else {
            e.deferred_code()
        }
    } else {
        1
    }
}

/// `("…")` 装饰帧追加（errorInfo 在册则续写；否则起行）——oracle
/// Tcl_AppendObjToErrorInfo 形：`\n    ("script" script)`。
fn append_script_frame(interp: &mut Interp, frame: &str) {
    let extra = format!("\n    (\"{frame}\" script)");
    if let Some(info) = interp.error_state.info_mut() {
        info.push_str(&extra);
    } else {
        interp
            .error_state
            .set_err_info(Some(extra.trim_start().to_string()));
    }
}

/// Evaluate a `package unknown` or `package ifneeded` script at global scope
/// (`::`, empty call frames — matching Tcl 9.1 `TCL_EVAL_GLOBAL` in `tclPkg.c`).
fn eval_global_pkg(interp: &mut Interp, script: &str) -> Result<Value> {
    let (saved_frames, saved_ns_stack, saved_ns_fids, saved_ns_l0) = (
        std::mem::take(&mut interp.frames),
        std::mem::take(&mut interp.ns.ns_stack),
        std::mem::take(&mut interp.ns.ns_frame_ids),
        std::mem::take(&mut interp.ns.ns_level0),
    );
    let saved_phys = std::mem::replace(&mut interp.phys_call_frame, (0, None, None));
    let saved_ns = std::mem::replace(&mut interp.current_namespace, interp.ns_root);
    let r = interp.eval(script);
    interp.current_namespace = saved_ns;
    interp.phys_call_frame = saved_phys;
    interp.ns.ns_level0 = saved_ns_l0;
    interp.ns.ns_frame_ids = saved_ns_fids;
    interp.ns.ns_stack = saved_ns_stack;
    interp.frames = saved_frames;
    r
}

/// `package files` 提交：注册本包的 pkgIndex 在前 + ifneeded 脚本主
/// 文件（从 `[list source … [file join $dir NAME]]` 形抽取；oracle 钉形
/// `package files msgcat` = [pkgIndex.tcl, msgcat.tcl]，specs
/// interp.allium）。已登记的包不重复累加（二次 require 幂等）。
fn commit_package_files(interp: &mut Interp, name: &str, script: Option<&str>) {
    let mut files: Vec<String> = Vec::new();
    // pkgIndex 归属凭证 = 最高登记版本的 source 凭证。
    if let Some(entries) = interp.pkg.packages_ifneeded.get(name) {
        if let Some((_, _, Some(idx))) = entries.iter().max_by(|a, b| {
            let va = check_version(&a.0).map(|(v, _)| v).unwrap_or_default();
            let vb = check_version(&b.0).map(|(v, _)| v).unwrap_or_default();
            compare_versions(&va, &vb).0.cmp(&0)
        }) {
            files.push(idx.clone());
        }
    }
    if let Some(script) = script {
        files.push(extract_script_file(script));
    }
    let entry = interp
        .pkg
        .package_files
        .entry(name.to_string())
        .or_default();
    for f in files {
        if !entry.contains(&f) {
            entry.push(f);
        }
    }
}

fn extract_script_file(script: &str) -> String {
    script
        .split("[file join $dir ")
        .nth(1)
        .and_then(|rest| rest.split(']').next())
        .map(|f| f.trim().trim_matches(['"', '{', '}']))
        .filter(|f| !f.is_empty())
        .or_else(|| {
            script
                .split_whitespace()
                .next_back()
                .map(|w| w.trim_matches(['"', '{', '}']))
        })
        .map(str::to_string)
        .unwrap_or_default()
}
