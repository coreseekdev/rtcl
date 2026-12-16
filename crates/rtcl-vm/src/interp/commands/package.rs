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

use super::list::set_error_code;
use crate::interp::error_code as ec;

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

pub fn cmd_package(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(Error::wrong_args_with_usage(
            "package",
            2,
            args.len(),
            USAGE_OPTIONS,
        ));
    }

    // ensemble 子命令解析：exact 优先 + 唯一前缀（oracle 钉形：
    // `package v` → ambiguous option "v": must be files, forget, …）。
    fn option_list() -> String {
        let mut names: Vec<&str> = PKG_SUBCMDS.to_vec();
        names.sort_unstable();
        let last = names.pop().unwrap_or_default();
        format!("{}, or {}", names.join(", "), last)
    }
    let subcmd_raw = args[1].as_str();
    let subcmd_owned: String;
    let subcmd: &str = if PKG_SUBCMDS.contains(&subcmd_raw) {
        subcmd_raw
    } else {
        let hits: Vec<&str> = PKG_SUBCMDS
            .iter()
            .filter(|s| s.starts_with(subcmd_raw))
            .copied()
            .collect();
        match hits.as_slice() {
            [one] => {
                subcmd_owned = (*one).to_string();
                &subcmd_owned
            }
            _ => {
                let kind = if hits.len() > 1 { "ambiguous" } else { "bad" };
                set_error_code(interp, &ec::lookup_index_option(subcmd_raw));
                return Err(Error::runtime(
                    format!(
                        "{} option \"{}\": must be {}",
                        kind,
                        subcmd_raw,
                        option_list()
                    ),
                    ErrorCode::InvalidOp,
                ));
            }
        }
    };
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

/// 版本语法 + 内部表示：`.` → 0 段、`a` → -2、`b` → -1、`+` 截断解析；
/// 规则（TIP 268）：首字符须数字；其余仅数字/`.`/`a`/`b`；a/b 至多一个；
/// a/b 与 `.` 不相邻（前后皆禁）；不得以 `.`/`a`/`b` 结尾。返回
/// (段表, stable 旗标)。None = 语法错。
pub(crate) fn check_version(s: &str) -> Option<(Vec<i64>, bool)> {
    let b = s.as_bytes();
    let mut segs: Vec<i64> = Vec::new();
    let mut has_unstable = false;
    if b.is_empty() || !b[0].is_ascii_digit() {
        return None;
    }
    let mut cur: i64 = (b[0] - b'0') as i64;
    let mut prev = b[0];
    let mut i = 1;
    while i < b.len() && b[i] != b'+' {
        let c = b[i];
        let bad = !c.is_ascii_digit()
            && ((c != b'.' && c != b'a' && c != b'b')
                || (has_unstable && (c == b'a' || c == b'b'))
                || ((prev == b'a' || prev == b'b' || prev == b'.') && c == b'.')
                || ((c == b'a' || c == b'b' || c == b'.') && prev == b'.'));
        if bad {
            return None;
        }
        if c == b'a' || c == b'b' {
            has_unstable = true;
        }
        match c {
            b'.' => {
                segs.push(cur);
                segs.push(0);
                cur = 0;
            }
            b'a' => {
                segs.push(cur);
                segs.push(-2);
                cur = 0;
            }
            b'b' => {
                segs.push(cur);
                segs.push(-1);
                cur = 0;
            }
            d => cur = cur * 10 + (d - b'0') as i64,
        }
        prev = c;
        i += 1;
    }
    if prev != b'.' && prev != b'a' && prev != b'b' {
        segs.push(cur);
        Some((segs, !has_unstable))
    } else {
        None
    }
}

/// `expected version number but got "…"`（tclPkg.c:1746 出口；errorCode
/// 由调用方以 [`version_code`] 置 TCL VALUE VERSION）。
fn version_error(s: &str) -> Error {
    Error::runtime(
        format!("expected version number but got \"{s}\""),
        ErrorCode::Generic,
    )
}

/// 语法检查 + 错误码落账（tclPkg.c 每个 CheckVersionAndConvert 调用点
/// 均为「错即返回」——errorCode TCL VALUE VERSION）。
fn ver_check(interp: &mut Interp, s: &str) -> Result<(Vec<i64>, bool)> {
    match check_version(s) {
        Some(v) => Ok(v),
        None => {
            set_error_code(interp, ec::TCL_VALUE_VERSION);
            Err(version_error(s))
        }
    }
}

/// tclPkg.c CompareVersions：段逐对比较。缺段 = 空 token（数值 0、
/// 非负）；符号捷径（负 vs 非负立断）；双负先比绝对值再翻转符号；
/// `is_major` 仅首段差时为真（每次成功匹配后即清零）。返回 (-1|0|1, major)。
fn compare_versions(v1: &[i64], v2: &[i64]) -> (i32, bool) {
    let mut this_is_major = true;
    let (mut i, mut j) = (0usize, 0usize);
    let mut res;
    loop {
        let a = v1.get(i).copied();
        let b = v2.get(j).copied();
        let neg_a = matches!(a, Some(x) if x < 0);
        let neg_b = matches!(b, Some(x) if x < 0);
        if neg_a && !neg_b {
            res = -1;
            break;
        }
        if !neg_a && neg_b {
            res = 1;
            break;
        }
        let flip = neg_a && neg_b;
        let va = a.unwrap_or(0).abs();
        let vb = b.unwrap_or(0).abs();
        res = if va < vb {
            -1
        } else if va > vb {
            1
        } else {
            0
        };
        if res != 0 {
            if flip {
                res = -res;
            }
            break;
        }
        // 相等 → 前进（C：s1 未尽则进 s1；s1 尽而 s2 亦尽 = 全等）。
        let a_more = i < v1.len();
        let b_more = j < v2.len();
        if a_more {
            i += 1;
        } else if !b_more {
            return (0, this_is_major);
        }
        if b_more {
            j += 1;
        }
        this_is_major = false;
    }
    (res, this_is_major)
}

/// tclPkg.c CheckRequirement：requirement 语法
/// `version | version-version | version-`；含 `+` 一律按简单版本；
/// 首段后再现 `-` → `expected versionMin-versionMax but got "…"`。
fn check_requirement(req: &str) -> Option<()> {
    let dash = if req.contains('+') {
        None
    } else {
        req.find('-')
    };
    match dash {
        None => check_version(req).map(|_| ()),
        Some(d) => {
            if req[d + 1..].contains('-') {
                return None;
            }
            check_version(&req[..d])?;
            let max_s = &req[d + 1..];
            if !max_s.is_empty() {
                check_version(max_s)?;
            }
            Some(())
        }
    }
}

/// requirement 语法检查 + 错误码落账（单 version 错 → TCL VALUE
/// VERSION；双 `-` → TCL VALUE VERSIONRANGE）。错误词报**失败的半段**
/// （C: CheckRequirement 对 min/max 各自过 CheckVersionAndConvert——
/// `3.2-x.y` 报 "x.y"，package-4.55/4.56 钉形）。
fn req_check(interp: &mut Interp, req: &str) -> Result<()> {
    if check_requirement(req).is_some() {
        return Ok(());
    }
    let dash = if req.contains('+') {
        None
    } else {
        req.find('-')
    };
    let e = match dash {
        Some(d) if req[d + 1..].contains('-') => Error::runtime(
            format!("expected versionMin-versionMax but got \"{req}\""),
            ErrorCode::Generic,
        ),
        Some(d) => {
            // 恰一个 `-`：min/max 各自版本语法检查，报坏的那半
            // （max 空段不检查——`V-` 合法）。
            let min_s = &req[..d];
            let max_s = &req[d + 1..];
            let bad = if check_version(min_s).is_none() {
                min_s
            } else if !max_s.is_empty() && check_version(max_s).is_none() {
                max_s
            } else {
                req
            };
            version_error(bad)
        }
        None => version_error(req),
    };
    let code = match dash {
        Some(d) if req[d + 1..].contains('-') => "TCL VALUE VERSIONRANGE",
        _ => "TCL VALUE VERSION",
    };
    set_error_code(interp, code);
    Err(e)
}

/// tclPkg.c RequirementSatisfied（前提：req 已过语法检查）。
fn requirement_satisfied(have: &[i64], req: &str) -> bool {
    let dash = if req.contains('+') {
        None
    } else {
        req.find('-')
    };
    match dash {
        None => {
            // 简单版本：补 a0（-2 段）后比较——同值或（大于且非主段差）
            // 才算满足（`2.3` 对 `3.1` 不满足、对 `2.4` 满足）。
            let Some((mut reqi, _)) = check_version(req) else {
                return false;
            };
            reqi.push(-2);
            let (res, is_major) = compare_versions(have, &reqi);
            res == 0 || (res == 1 && !is_major)
        }
        Some(d) => {
            let min_s = &req[..d];
            let max_s = &req[d + 1..];
            if max_s.is_empty() {
                // `V-`：min 补 a0 后 have >= min。
                let Some((mut min, _)) = check_version(min_s) else {
                    return false;
                };
                min.push(-2);
                compare_versions(have, &min).0 >= 0
            } else {
                let (Some((min, _)), Some((max, _))) = (check_version(min_s), check_version(max_s))
                else {
                    return false;
                };
                if compare_versions(&min, &max).0 == 0 {
                    // min == max 内部等值 → 精确等值（不补 a0）。
                    compare_versions(&min, have).0 == 0
                } else {
                    let mut minx = min;
                    minx.push(-2);
                    let mut maxx = max;
                    maxx.push(-2);
                    compare_versions(&minx, have).0 <= 0 && compare_versions(have, &maxx).0 < 0
                }
            }
        }
    }
}

/// tclPkg.c SomeRequirementSatisfied：任一 requirement 满足即真。
fn some_requirement_satisfied(have: &[i64], reqs: &[String]) -> bool {
    reqs.iter().any(|r| requirement_satisfied(have, r))
}

/// tclPkg.c AddRequirementsToResult：`exactly V`（奇长、中点 `-`、
/// 两半字节等值）或原文。逐字节按 C 的 byte-length 语义。
fn requirements_to_result(reqs: &[String]) -> String {
    let mut s = String::new();
    for v in reqs {
        let vb = v.as_bytes();
        let len = vb.len();
        let exact_form =
            (len & 0x1) != 0 && vb[len / 2] == b'-' && &vb[..len / 2] == &vb[len / 2 + 1..];
        if exact_form {
            s.push_str(" exactly ");
            s.push_str(&v[len / 2 + 1..]);
        } else {
            s.push(' ');
            s.push_str(v);
        }
    }
    s
}

/// tclPkg.c AddRequirementsToDString：unknown 处理器的实参尾
/// （有 requirement 逐个传，无 requirement 传字面 `0-`）。
fn unknown_handler_args(name: &str, reqs: &[String]) -> Vec<String> {
    let mut w = vec![name.to_string()];
    if reqs.is_empty() {
        w.push("0-".to_string());
    } else {
        w.extend(reqs.iter().cloned());
    }
    w
}

// ── require 流水线（tclPkg.c PkgRequireCore 族）──────────────────

/// `package require ?-exact? package ?requirement ...?`
fn pkg_require(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    const USAGE: &str = "?-exact? package ?requirement ...?";
    if args.len() < 3 {
        return Err(Error::wrong_args_with_usage(
            "package require",
            3,
            args.len(),
            USAGE,
        ));
    }
    let argv2 = args[2].as_str();
    let name: String;
    let reqs: Vec<String>;
    if argv2 == "-exact" {
        // -exact 形：词数严格 = 5（name + 恰一个版本），多/少即
        // wrong # args（tclPkg.c:1335）。
        if args.len() != 5 {
            return Err(Error::wrong_args_with_usage(
                "package require",
                3,
                args.len(),
                USAGE,
            ));
        }
        let version = args[4].as_str();
        ver_check(interp, version)?;
        name = args[3].as_str().to_string();
        // 新式 requirement：`V-V`（tclPkg.c:1349）。
        reqs = vec![format!("{version}-{version}")];
    } else {
        name = argv2.to_string();
        for r in &args[3..] {
            req_check(interp, r.as_str())?;
        }
        reqs = args[3..].iter().map(|v| v.as_str().to_string()).collect();
    }
    // Coroutine suspension inside the ifneeded / unknown script: the
    // frozen bytecode level replays this command after the script's
    // continuation finishes; consume the armed Rust continuation and run
    // the post-eval half of Tcl_PkgRequireEx.
    if let Some(rr) = super::super::commands::coro::take_rust_loop_resume(
        interp,
        |k| {
            matches!(
                k,
                super::super::commands::coro::RustLoopKind::PkgRequire { .. }
                    | super::super::commands::coro::RustLoopKind::PkgUnknown { .. }
            )
        },
        args,
    ) {
        use super::super::commands::coro::RustLoopKind;
        match rr.kind {
            RustLoopKind::PkgRequire {
                name,
                version_to_provide,
                reqs,
                script,
            } => {
                return select_package_final(
                    interp,
                    &name,
                    &reqs,
                    &version_to_provide,
                    &script,
                    Ok(rr.feed),
                );
            }
            RustLoopKind::PkgUnknown { name, reqs } => {
                return pkg_unknown_finish(interp, &name, &reqs, Ok(rr.feed));
            }
            _ => unreachable!("predicate matched"),
        }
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

/// PkgRequireCore：provided 在册 → Final；否则 SelectPackage。
fn pkg_require_core(
    interp: &mut Interp,
    name: &str,
    reqs: &[String],
    allow_unknown: bool,
    call_args: &[Value],
) -> Result<Value> {
    if let Some(have) = interp.pkg.packages.get(name).cloned() {
        return pkg_require_core_final(interp, name, Some(&have), reqs);
    }
    select_package(interp, name, reqs, allow_unknown, call_args)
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
        set_error_code(interp, ec::TCL_PACKAGE_UNFOUND);
        let mut msg = format!("can't find package {name}");
        msg.push_str(&requirements_to_result(reqs));
        return Err(Error::runtime(msg, ErrorCode::NotFound));
    };
    if !reqs.is_empty() {
        let Some((havei, _)) = check_version(have) else {
            set_error_code(interp, ec::TCL_VALUE_VERSION);
            return Err(version_error(have));
        };
        if !some_requirement_satisfied(&havei, reqs) {
            set_error_code(interp, ec::TCL_PACKAGE_VERSIONCONFLICT);
            let mut msg = format!("version conflict for package \"{name}\": have {have}, need");
            msg.push_str(&requirements_to_result(reqs));
            return Err(Error::runtime(msg, ErrorCode::Generic));
        }
    }
    Ok(Value::from_str(have))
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
    // 循环依赖（clientData 在册 = 本包正在 provide 中，tclPkg.c:663）。
    if let Some(vip) = interp.pkg.package_inprogress.get(name).cloned() {
        set_error_code(interp, ec::TCL_PACKAGE_CIRCULARITY);
        let mut msg =
            format!("circular package dependency: attempt to provide {name} {vip} requires {name}");
        msg.push_str(&requirements_to_result(reqs));
        return Err(Error::runtime(msg, ErrorCode::Generic));
    }

    // 扫 ifneeded 登记：最高满足 + 最高稳定满足（内部比较）。
    let prefer_stable = interp.pkg.package_prefer == "stable";
    let mut best: Option<(Vec<i64>, String)> = None;
    let mut best_stable: Option<(Vec<i64>, String)> = None;
    if let Some(entries) = interp.pkg.packages_ifneeded.get(name) {
        for (ver, _script, _idx) in entries {
            let Some((vi, stable)) = check_version(ver) else {
                continue; // 语法坏登记不参选（C: continue）
            };
            if !reqs.is_empty() && !some_requirement_satisfied(&vi, reqs) {
                continue;
            }
            if best
                .as_ref()
                .map_or(true, |(cur, _)| compare_versions(&vi, cur).0 > 0)
            {
                best = Some((vi.clone(), ver.clone()));
            }
            if stable
                && best_stable
                    .as_ref()
                    .map_or(true, |(cur, _)| compare_versions(&vi, cur).0 > 0)
            {
                best_stable = Some((vi.clone(), ver.clone()));
            }
        }
    }
    if prefer_stable {
        if let Some(sv) = best_stable {
            best = Some(sv);
        }
    }

    let Some((_, version_to_provide)) = best else {
        if allow_unknown {
            return pkg_unknown_step(interp, name, reqs, call_args);
        }
        return pkg_require_core_final(interp, name, None, reqs);
    };

    // 在册标记（clientData = versionToProvide，C:819）+ 全局执行登记
    // 脚本（TCL_EVAL_GLOBAL）。
    interp
        .pkg
        .package_inprogress
        .insert(name.to_string(), version_to_provide.clone());
    let script = interp
        .pkg
        .packages_ifneeded
        .get(name)
        .and_then(|entries| {
            entries
                .iter()
                .find(|(v, _, _)| *v == version_to_provide)
                .map(|(_, s, _)| s.clone())
        })
        .unwrap_or_default();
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

/// SelectPackageFinal：三态（no version provided / provided instead /
/// bad return code）+ 不良装载除账 + `("package ifneeded V S" script)`
/// 错误装饰帧（C:916）。
#[allow(clippy::too_many_arguments)]
fn select_package_final(
    interp: &mut Interp,
    name: &str,
    reqs: &[String],
    version_to_provide: &str,
    script: &str,
    eval_res: Result<Value>,
) -> Result<Value> {
    interp.pkg.package_inprogress.remove(name);

    enum Outcome {
        Provided(String),
        NoProvide,
        WrongProvide(String),
        BadCode(i32),
        Propagate(Error),
    }
    let outcome = match eval_res {
        Ok(_) => match interp.pkg.packages.get(name).cloned() {
            None => Outcome::NoProvide,
            Some(have) => {
                let pi = check_version(&have).map(|(v, _)| v);
                let vi = check_version(version_to_provide).map(|(v, _)| v);
                match (pi, vi) {
                    (Some(p), Some(v)) if compare_versions(&p, &v).0 == 0 => {
                        Outcome::Provided(have)
                    }
                    _ => Outcome::WrongProvide(have),
                }
            }
        },
        Err(ref e) if is_bad_return_code(e) => Outcome::BadCode(completion_code(e)),
        Err(e) => Outcome::Propagate(e),
    };

    match outcome {
        Outcome::Provided(have) => {
            #[cfg(feature = "file")]
            commit_package_files(interp, name, Some(script));
            pkg_require_core_final(interp, name, Some(&have), reqs)
        }
        Outcome::NoProvide => {
            let frame = format!("package ifneeded {name} {version_to_provide}");
            let e = synthetic_error(
                interp,
                format!(
                    "attempt to provide package {name} {version_to_provide} failed: no version of package {name} provided"
                ),
                "TCL PACKAGE UNPROVIDED",
                &frame,
            );
            interp.pkg.packages.remove(name);
            Err(e)
        }
        Outcome::WrongProvide(have) => {
            let frame = format!("package ifneeded {name} {version_to_provide}");
            let e = synthetic_error(
                interp,
                format!(
                    "attempt to provide package {name} {version_to_provide} failed: package {name} {have} provided instead"
                ),
                "TCL PACKAGE WRONGPROVIDE",
                &frame,
            );
            interp.pkg.packages.remove(name);
            Err(e)
        }
        Outcome::BadCode(code) => {
            let frame = format!("package ifneeded {name} {version_to_provide}");
            let e = synthetic_error(
                interp,
                format!(
                    "attempt to provide package {name} {version_to_provide} failed: bad return code: {code}"
                ),
                "TCL PACKAGE BADRESULT",
                &frame,
            );
            interp.pkg.packages.remove(name);
            Err(e)
        }
        Outcome::Propagate(e) => {
            // 脚本错误原样传播（errorCode 随之）；除账不良装载
            //（version 与在册标记一并撤销，C:933）+ 装饰帧。
            append_script_frame(
                interp,
                &format!("package ifneeded {name} {version_to_provide}"),
            );
            interp.pkg.packages.remove(name);
            interp.pkg.package_inprogress.remove(name);
            Err(e)
        }
    }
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
    // script 原文 + 逐个 appendElement 实参尾——init.tcl 的 handler 是
    // `{::tcl::tm::UnknownHandler ::tclPkgUnknown}` 整串含花括号，词切
    // 分会丢花括号语义）。
    let arg_tail = Value::from_list(
        &unknown_handler_args(name, reqs)
            .iter()
            .map(|w| Value::from_str(w))
            .collect::<Vec<_>>(),
    )
    .as_str()
    .to_string();
    let call_script = format!("{handler} {arg_tail}");
    let eval_res = eval_global_pkg(interp, &call_script);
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
            // 错误（含 proc 内 break 的物化形）传播 + `("package unknown"
            // script)` 帧（tclPkg.c:563）。
            append_script_frame(interp, "package unknown");
            Err(e)
        }
        Err(e) => {
            // 非 OK 非 error 完成码 → `bad return code: N`
            //（tclPkg.c:556，无前缀、BADRESULT 码）。
            let code = completion_code(&e);
            set_error_code(interp, ec::TCL_PACKAGE_BADRESULT);
            Err(Error::runtime(
                format!("bad return code: {code}"),
                ErrorCode::Generic,
            ))
        }
        Ok(_) => {
            #[cfg(feature = "file")]
            commit_package_files(interp, name, None);
            // 复扫（unknown 处理器可能已 provide/登记）——不再重入
            // unknown 链（C: Step2 → SelectPackage(Final)）。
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
    if args.len() < 3 || args.len() > 4 {
        return Err(Error::wrong_args_with_usage(
            "package provide",
            3,
            args.len(),
            "package ?version?",
        ));
    }
    let name = args[2].as_str();
    if args.len() == 3 {
        // 查询：在册版本或空（C:1305-1313）。
        return Ok(interp
            .pkg
            .packages
            .get(name)
            .map(|v| Value::from_str(v))
            .unwrap_or_else(Value::empty));
    }
    let version = args[3].as_str();
    ver_check(interp, version)?;
    // Tcl_PkgProvideEx：在册同版本幂等；异版本冲突。
    if let Some(have) = interp.pkg.packages.get(name).cloned() {
        let pi = check_version(&have).map(|(v, _)| v);
        let vi = check_version(version).map(|(v, _)| v);
        if let (Some(p), Some(v)) = (pi, vi) {
            if compare_versions(&p, &v).0 != 0 {
                set_error_code(interp, ec::TCL_PACKAGE_VERSIONCONFLICT);
                return Err(Error::runtime(
                    format!("conflicting versions provided for package \"{name}\": {have}, then {version}"),
                    ErrorCode::Generic,
                ));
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
    const USAGE: &str = "?-exact? package ?requirement ...?";
    if args.len() < 3 {
        return Err(Error::wrong_args_with_usage(
            "package present",
            3,
            args.len(),
            USAGE,
        ));
    }
    let argv2 = args[2].as_str();
    let exact = argv2 == "-exact";
    if exact && args.len() != 5 {
        return Err(Error::wrong_args_with_usage(
            "package present",
            3,
            args.len(),
            USAGE,
        ));
    }
    let name: &str = if exact { args[3].as_str() } else { argv2 };
    // 在册（provided）→ require 语义复用（同参数，C: goto require）。
    if let Some(have) = interp.pkg.packages.get(name).cloned() {
        let reqs: Vec<String> = if exact {
            let v = args[4].as_str();
            vec![format!("{v}-{v}")]
        } else {
            args[3..].iter().map(|v| v.as_str().to_string()).collect()
        };
        for r in &reqs {
            req_check(interp, r)?;
        }
        return pkg_require_core_final(interp, name, Some(&have), &reqs);
    }
    // 未在册：语法检查（C:1279-1294）后报 not present。
    let version_shown: Option<String> = if exact {
        let v = args[4].as_str();
        ver_check(interp, v)?;
        Some(v.to_string())
    } else {
        for r in &args[3..] {
            req_check(interp, r.as_str())?;
        }
        args.get(3)
            .and_then(|v| check_version(v.as_str()).map(|_| v.as_str().to_string()))
    };
    set_error_code(interp, &ec::lookup_package(name));
    Err(Error::runtime(
        match version_shown {
            Some(v) => format!("package {name} {v} is not present"),
            None => format!("package {name} is not present"),
        },
        ErrorCode::NotFound,
    ))
}

// ── ifneeded / unknown / prefer / forget / names / versions ─────

/// `package ifneeded package version ?script?`
fn pkg_ifneeded(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 4 || args.len() > 5 {
        return Err(Error::wrong_args_with_usage(
            "package ifneeded",
            4,
            args.len(),
            "package version ?script?",
        ));
    }
    let name = args[2].as_str().to_string();
    let version = args[3].as_str().to_string();
    // 版本语法检查（C:1164；查询与登记两形皆查——4.8 钉形）。
    ver_check(interp, &version)?;
    if args.len() == 5 {
        let src = interp.pkg.pkg_sourcing_pkgindex.clone().or_else(|| {
            let s = interp.script_name();
            (!s.is_empty()).then(|| s.to_string())
        });
        let entries = interp.pkg.packages_ifneeded.entry(name).or_default();
        // 版本等值复登记 = 覆写脚本（保持注册序位，C:1180-1224 的
        // CompareVersions == 0 扫描；`01.4` 命中 `1.4`，oracle 钉形）。
        let vi = check_version(&version).map(|(v, _)| v);
        match entries
            .iter_mut()
            .find(|(v, _, _)| version_matches(v, &vi, &version))
        {
            Some(slot) => {
                slot.1 = args[4].as_str().to_string();
                slot.2 = src;
            }
            None => entries.push((version, args[4].as_str().to_string(), src)),
        }
        Ok(Value::empty())
    } else {
        // 查询：无此包 → 空；版本等值扫描（C:1180 同形）。
        let vi = check_version(&version).map(|(v, _)| v);
        Ok(interp
            .pkg
            .packages_ifneeded
            .get(&name)
            .and_then(|entries| {
                entries
                    .iter()
                    .find(|(v, _, _)| version_matches(v, &vi, &version))
                    .map(|(_, s, _)| Value::from_str(s))
            })
            .unwrap_or_else(Value::empty))
    }
}

/// ifneeded 登记/查询的版本等值判定（内部表示 == 0）。
fn version_matches(v: &str, vi: &Option<Vec<i64>>, version: &str) -> bool {
    match (vi, check_version(v).map(|(x, _)| x)) {
        (Some(a), Some(b)) => compare_versions(a, &b).0 == 0,
        _ => v == version,
    }
}

/// `package unknown ?command?`
fn pkg_unknown(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() > 3 {
        return Err(Error::wrong_args_with_usage(
            "package unknown",
            2,
            args.len(),
            "?command?",
        ));
    }
    if args.len() == 3 {
        let script = args[2].as_str();
        interp.pkg.package_unknown_handler = if script.is_empty() {
            None
        } else {
            Some(script.to_string())
        };
        Ok(Value::empty())
    } else {
        Ok(interp
            .pkg
            .package_unknown_handler
            .as_deref()
            .map(Value::from_str)
            .unwrap_or_else(Value::empty))
    }
}

/// `package prefer ?latest|stable?` —— 粘性下移（C:1438 `newPref <
/// packagePrefer` 才采纳：latest(0) 一经设置不可回 stable(1)）。
fn pkg_prefer(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() > 3 {
        return Err(Error::wrong_args_with_usage(
            "package prefer",
            2,
            args.len(),
            "?latest|stable?",
        ));
    }
    if args.len() == 3 {
        let pref = args[2].as_str();
        if pref != "latest" && pref != "stable" {
            set_error_code(interp, &ec::lookup_index("preference", pref));
            return Err(Error::runtime(
                format!("bad preference \"{pref}\": must be latest or stable"),
                ErrorCode::InvalidOp,
            ));
        }
        // 数值序 latest=0 < stable=1：仅下移采纳。
        let cur = if interp.pkg.package_prefer == "latest" {
            0
        } else {
            1
        };
        let new = if pref == "latest" { 0 } else { 1 };
        if new < cur {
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
        return Err(Error::wrong_args_with_usage(
            "package names",
            2,
            args.len(),
            "",
        ));
    }
    let mut names: Vec<String> = interp
        .pkg
        .packages
        .keys()
        .cloned()
        .chain(interp.pkg.packages_ifneeded.keys().cloned())
        .collect();
    names.sort_unstable();
    names.dedup();
    Ok(Value::from_list(
        &names.iter().map(|n| Value::from_str(n)).collect::<Vec<_>>(),
    ))
}

/// `package versions package` —— ifneeded 登记版本，**注册序**（specs
/// PackageIfneededVersionsListsRegistered）。
fn pkg_versions(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 3 {
        return Err(Error::wrong_args_with_usage(
            "package versions",
            3,
            args.len(),
            "package",
        ));
    }
    let name = args[2].as_str();
    let vers: Vec<Value> = interp
        .pkg
        .packages_ifneeded
        .get(name)
        .map(|entries| entries.iter().map(|(v, _, _)| Value::from_str(v)).collect())
        .unwrap_or_default();
    Ok(Value::from_list(&vers))
}

/// `package files name` —— 装载期 source 的文件清单（specs interp.allium
/// msgcat 钉形；commit 见 [`commit_package_files`]）。
fn pkg_files(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 3 {
        return Err(Error::wrong_args_with_usage(
            "package files",
            3,
            args.len(),
            "package",
        ));
    }
    let name = args[2].as_str();
    let files: Vec<Value> = interp
        .pkg
        .package_files
        .get(name)
        .map(|fs| fs.iter().map(|f| Value::from_str(f)).collect())
        .unwrap_or_default();
    Ok(Value::from_list(&files))
}

/// `package vcompare version1 version2`
fn pkg_vcompare(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 4 {
        return Err(Error::wrong_args_with_usage(
            "package vcompare",
            4,
            args.len(),
            "version1 version2",
        ));
    }
    let ia = ver_check(interp, args[2].as_str())?.0;
    let ib = ver_check(interp, args[3].as_str())?.0;
    Ok(Value::from_int(compare_versions(&ia, &ib).0 as i64))
}

/// `package vsatisfies version ?requirement ...?`
fn pkg_vsatisfies(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 4 {
        return Err(Error::wrong_args_with_usage(
            "package vsatisfies",
            4,
            args.len(),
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

/// 脚本层完成码物化：break=3 / continue=4 / return=用户码（缺省 2）。
/// oracle 钉形：ifneeded 登记脚本 `{break}` → bad return code: 3；
/// `{return -code 2}` → bad return code: 2（proc 内 break 在 proc 边界
/// 物化为 error，不走此路）。
fn is_bad_return_code(e: &Error) -> bool {
    e.is_break() || e.is_continue() || (e.is_return() && e.deferred_code() != 1)
}

fn completion_code(e: &Error) -> i32 {
    if e.is_break() {
        3
    } else if e.is_continue() {
        4
    } else if e.is_return() {
        let c = e.deferred_code();
        if c == 0 {
            2
        } else {
            c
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
    let saved_frames = std::mem::take(&mut interp.frames);
    let saved_ns_stack = std::mem::take(&mut interp.ns.ns_stack);
    let saved_ns_fids = std::mem::take(&mut interp.ns.ns_frame_ids);
    let saved_ns_l0 = std::mem::take(&mut interp.ns.ns_level0);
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

/// 从 ifneeded 登记脚本抽取主脚本文件名：识别
/// `[file join $dir NAME]` / 字面路径形；识别不出返回空（不记）。
fn extract_script_file(script: &str) -> String {
    if let Some(rest) = script.split("[file join $dir ").nth(1) {
        if let Some(fname) = rest.split(']').next() {
            let fname = fname.trim().trim_matches(['"', '{', '}']);
            if !fname.is_empty() {
                return fname.to_string();
            }
        }
    }
    // 字面路径兜底：`source NAME` 的末词。
    script
        .split_whitespace()
        .next_back()
        .map(|w| w.trim_matches(['"', '{', '}']).to_string())
        .unwrap_or_default()
}
