//! Package system: package provide/require/present/ifneeded/names/forget/
//! vcompare/vsatisfies。requirement 语义对 9.1（specs/package.allium
//! PackageRequire* 族 oracle 钉形）：多 requirement 参数为 **OR** 备选；
//! 单个形 `V`（下界）/`V-Hi`（闭区间）/`V-`（开区间）；-exact 字面等值。

use crate::error::{Error, Result};
use crate::interp::Interp;
use crate::value::Value;

pub fn cmd_package(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(Error::wrong_args_with_usage(
            "package", 2, args.len(),
            "subcommand ?arg ...?",
        ));
    }

    // ensemble 子命令解析：exact 优先 + 唯一前缀（oracle 钉形：
    // `package v` → ambiguous option "v": must be files, forget, …）。
    const PKG_SUBCMDS: &[&str] = &[
        "files", "forget", "ifneeded", "names", "prefer", "present",
        "provide", "require", "unknown", "vcompare", "versions",
        "vsatisfies",
    ];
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
                return Err(Error::runtime(
                    format!("{} option \"{}\": must be {}", kind, subcmd_raw, option_list()),
                    crate::error::ErrorCode::InvalidOp,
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
        "names"   => pkg_names(interp),
        "versions" => pkg_versions(interp, args),
        "prefer" => pkg_prefer(interp, args),
        "files" => pkg_files(interp, args),
        "forget"  => pkg_forget(interp, args),
        "vcompare" => pkg_vcompare(args),
        "vsatisfies" => pkg_vsatisfies(args),
        _ => unreachable!("resolved above"),
    }
}

/// `package provide name ?version?`
fn pkg_provide(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 3 || args.len() > 4 {
        return Err(Error::wrong_args_with_usage(
            "package provide", 3, args.len(),
            "package provide name ?version?",
        ));
    }
    let name = args[2].as_str();
    if args.len() == 4 {
        let version = args[3].as_str().to_string();
        interp.packages.insert(name.to_string(), version);
        Ok(Value::empty())
    } else {
        // Query: return the version if provided
        match interp.packages.get(name) {
            Some(v) => Ok(Value::from_str(v)),
            None => Ok(Value::empty()),
        }
    }
}

/// `package require ?-exact? name ?requirement ...?`
///
/// 解析序（oracle 对拍）：`-exact` 旗标 → 包名 → 0+ 个 requirement
/// （OR 备选）。匹配序：provided → ifneeded（最高满足版本的脚本）→
/// $auto_path pkgIndex.tcl 扫描 → 报错（已知包 = version conflict，
/// 未知包 = can't find package）。
fn pkg_require(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    const USAGE: &str = "?-exact? package ?requirement ...?";
    let mut i = 2;
    let exact = if args.get(i).map(|v| v.as_str()) == Some("-exact") {
        i += 1;
        true
    } else {
        false
    };
    if i >= args.len() {
        return Err(Error::wrong_args_with_usage(
            "package require", 3, args.len(), USAGE,
        ));
    }
    let name = args[i].as_str().to_string();
    let reqs: Vec<String> = args[i + 1..].iter().map(|v| v.as_str().to_string()).collect();

    // 空表（无 requirement）= 无条件满足。
    let satisfied = |have: &str| -> bool {
        reqs.is_empty()
            || reqs.iter().any(|r| requirement_satisfied(have, r, exact))
    };

    // 1) provided 面
    if let Some(v) = interp.packages.get(&name).cloned() {
        if satisfied(&v) {
            return Ok(Value::from_str(&v));
        }
        return Err(version_conflict(&name, &v, &reqs, exact));
    }

    // 2) ifneeded 面：取满足 requirement 的最高版本跑登记脚本
    //    （脚本应 `package provide`；跑完再查 provided）。脚本执行了
    //    却没 provide → oracle 钉形错误（specs
    //    PackageRequireScriptExpectingProvide）。
    match run_ifneeded(interp, &name, &satisfied) {
        RanIfneeded::Provided { script } => {
            #[cfg(feature = "file")]
            commit_package_files(interp, &name, Some(&script));
            if let Some(v) = interp.packages.get(&name).cloned() {
                if satisfied(&v) {
                    return Ok(Value::from_str(&v));
                }
                return Err(version_conflict(&name, &v, &reqs, exact));
            }
            unreachable!("Provided implies registered")
        }
        RanIfneeded::RanNoProvide => {
            let ver = interp
                .packages_ifneeded
                .get(&name)
                .and_then(|entries| {
                    entries
                        .iter()
                        .filter(|(ver, _, _)| satisfied(ver))
                        .map(|(ver, _, _)| ver.clone())
                        .max_by(|a, b| compare_versions(a, b).cmp(&0))
                })
                .unwrap_or_default();
            return Err(Error::runtime(
                format!("attempt to provide package {name} {ver} failed: no version of package {name} provided"),
                crate::error::ErrorCode::Generic,
            ));
        }
        RanIfneeded::NotRegistered => {}
    }

    // 3) $auto_path pkgIndex.tcl **递归**扫描（oracle ::tclPkgUnknown
    //    C 链同构——library/opt/pkgIndex.tcl 这类子目录包靠它命中）。
    //    每个 pkgIndex source 后双查 provided / ifneeded（pkgIndex 的
    //    标准形是 `package ifneeded name ver [list source $file]`）。
    // `package files` 追踪（oracle 钉形：pkgIndex 在前、包主脚本在后；
    // pkgIndex 从 ifneeded 登记的归属凭证读）。
    #[cfg(feature = "file")]
    let mut winning_script: Option<String> = None;
    #[cfg(feature = "file")]
    {
        let auto_path = interp.global_get("auto_path")
            .map(|v| v.as_str().to_string())
            .unwrap_or_default();
        if !auto_path.is_empty() {
            if let Some(list) = Value::from_str(&auto_path).as_list() {
                // zipfs 卷根（//zipfs:/app）——pkgIndex 也可能在挂载卷内
                // （oracle 的库 = zipfs 内嵌同形）；walk 以挂载文件清单
                // 展开（zipfs 只读，无子目录物化）。
                let mut zipfs_files: Vec<String> = Vec::new();
                for dir in &list {
                    if dir.as_str().starts_with("//zipfs:") {
                        let prefix = dir.as_str().trim_end_matches('/').to_string();
                        for f in interp.zipfs.list_all() {
                            if f.starts_with(&prefix) {
                                zipfs_files.push(f);
                            }
                        }
                    }
                }
                if !zipfs_files.is_empty() {
// perf-lint:expect(PERF012, reason = "once-per-package-directory scan — zipfs 卷 pkgIndex 冷路径")
                    for f in &zipfs_files {
                        if !f.ends_with("/pkgIndex.tcl") {
                            continue;
                        }
                        let dir = f
                            .rsplit_once('/')
                            .map(|(d, _)| d.to_string())
                            .unwrap_or_default();
                        // 归属凭证：source 期间登记捕捉本 pkgIndex（与
                        // 磁盘扫描同构）。
                        interp.pkg_sourcing_pkgindex = Some(f.clone());
                        let _ = interp.eval_isolated(&format!(
                            "set dir {{{d}}}; source {{{f}}}",
                            d = dir,
                            f = f
                        ));
                        interp.pkg_sourcing_pkgindex = None;
                        if let Some(v) = interp.packages.get(&name).cloned() {
                            if satisfied(&v) {
                                commit_package_files(interp, &name, None);
                                return Ok(Value::from_str(&v));
                            }
                        }
                        let ran = run_ifneeded(interp, &name, &satisfied);
                        if let RanIfneeded::Provided { script } = &ran {
                            if let Some(v) = interp.packages.get(&name).cloned() {
                                commit_package_files(interp, &name, Some(script));
                                return Ok(Value::from_str(&v));
                            }
                        }
                    }
                }
                for dir in &list {
                    if dir.as_str().starts_with("//zipfs:") {
                        continue;
                    }
                    let mut stack: Vec<(std::path::PathBuf, usize)> =
                        vec![(std::path::PathBuf::from(dir.as_str()), 0)];
                    // perf-lint:expect(PERF012, reason = "once-per-package-directory scan — require 的冷路径 pkgIndex 树扫描")
                    while let Some((d, depth)) = stack.pop() {
                        let pkgindex = d.join("pkgIndex.tcl");
                        if pkgindex.is_file() {
                            // 归属凭证：source 期间 `package ifneeded`
                            // 登记捕捉本 pkgIndex（注册时认领——oracle
                            // 跨 require 同形）。
                            #[cfg(feature = "package")]
                            {
                                interp.pkg_sourcing_pkgindex =
                                    Some(pkgindex.display().to_string());
                            }
                            let _ = interp.eval_isolated(&format!(
                                "set dir {{{}}}; source {{{}}}",
                                d.display(),
                                pkgindex.display()
                            ));
                            #[cfg(feature = "package")]
                            {
                                interp.pkg_sourcing_pkgindex = None;
                            }
                            if let Some(v) = interp.packages.get(&name).cloned() {
                                if satisfied(&v) {
                                    commit_package_files(
                                        interp, &name, winning_script.as_deref(),
                                    );
                                    return Ok(Value::from_str(&v));
                                }
                            }
                            let ran = run_ifneeded(interp, &name, &satisfied);
                            if let RanIfneeded::Provided { script } = &ran {
                                #[cfg(feature = "file")]
                                {
                                    winning_script = Some(script.clone());
                                }
                                if let Some(v) = interp.packages.get(&name).cloned() {
                                    commit_package_files(
                                        interp, &name, winning_script.as_deref(),
                                    );
                                    return Ok(Value::from_str(&v));
                                }
                            }
                        }
                        if depth < 4 {
                            if let Ok(rd) = std::fs::read_dir(&d) {
                                let mut subs: Vec<std::path::PathBuf> = rd
                                    .flatten()
                                    .map(|e| e.path())
                                    .filter(|p| p.is_dir())
                                    .collect();
                                subs.sort();
                                for p in subs {
                                    stack.push((p, depth + 1));
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // 3b) package unknown 兜底处理器（init.tcl 设 tm 的
    //     `::tcl::tm::UnknownHandler ::tclPkgUnknown`）：脚本 + 包名 +
    //     requirements，跑完复查 provided。
    if let Some(handler) = interp.package_unknown_handler.clone() {
        let mut call = format!("{{ {handler}}} {{ {name}}}");
        // perf-lint:expect(PERF012, reason = "require 冷路径收尾 — requirement 逐词拼接，一次性调用构造")
        for r in &reqs {
            call.push_str(&format!(" {{ {r}}}"));
        }
        let _ = interp.eval_isolated(&call);
        if let Some(v) = interp.packages.get(&name).cloned() {
            if satisfied(&v) {
                return Ok(Value::from_str(&v));
            }
            return Err(version_conflict(&name, &v, &reqs, exact));
        }
    }

    // 4) 报错：provided 在册但 requirement 不满足 → conflict；
    //    仅 ifneeded 在册（脚本执行失败）或全然未知 → can't find。
    if let Some(have) = interp.packages.get(&name).cloned() {
        return Err(version_conflict(&name, &have, &reqs, exact));
    }
    Err(Error::runtime(
        format!("can't find package {name}"),
        crate::error::ErrorCode::NotFound,
    ))
}

/// ifneeded 面：取满足 requirement 的最高版本执行登记脚本；命中并
/// provide 成功返回 true（pkgIndex source 后的复用点）。
/// run_ifneeded 的三态：NotRegistered = 无满足登记（require 继续
/// pkgIndex/unknown 链）；RanNoProvide = 脚本执行了但没 provide（oracle
/// 钉形 attempt-to-provide 错误）；Provided = 跑完并 provide 成功。
enum RanIfneeded {
    NotRegistered,
    RanNoProvide,
    /// 跑完并 provide 成功（携带执行的登记脚本——package files 抽取用）。
    Provided { script: String },
}

fn run_ifneeded(
    interp: &mut Interp,
    name: &str,
    satisfied: &dyn Fn(&str) -> bool,
) -> RanIfneeded {
    let script = interp
        .packages_ifneeded
        .get(name)
        .and_then(|entries| {
            entries
                .iter()
                .filter(|(ver, _, _)| satisfied(ver))
                .max_by(|a, b| compare_versions(&a.0, &b.0).cmp(&0))
                .map(|(_, s, _)| s.clone())
        });
    match script {
        Some(s) => {
            let _ = interp.eval_isolated(&s);
            if interp.packages.contains_key(name) {
                RanIfneeded::Provided { script: s }
            } else {
                RanIfneeded::RanNoProvide
            }
        }
        None => RanIfneeded::NotRegistered,
    }
}

/// `version conflict for package "X": have H, need R`（-exact 前缀
/// `exactly`；R = requirement 原文列表）。
fn version_conflict(name: &str, have: &str, reqs: &[String], exact: bool) -> Error {
    let need = if reqs.is_empty() {
        "(no requirement)".to_string()
    } else {
        let joined = reqs.join(" ");
        if exact {
            format!("exactly {joined}")
        } else {
            joined
        }
    };
    Error::runtime(
        format!("version conflict for package \"{name}\": have {have}, need {need}"),
        crate::error::ErrorCode::Generic,
    )
}

/// 单 requirement 满足判定（oracle 对拍 2026-12-04）：裸 `V` = **精确
/// 匹配**（`require Tcl 8.6` 对 9.1.0 报 conflict）；`V-Hi` = 闭区间；
/// `V-` = 开区间（无上界）。-exact = 全部 requirement 逐个字面等值。
fn requirement_satisfied(have: &str, req: &str, exact: bool) -> bool {
    if exact {
        return compare_versions(have, req) == 0;
    }
    if let Some((lo, hi)) = req.split_once('-') {
        if lo.is_empty() {
            return false;
        }
        if compare_versions(have, lo) < 0 {
            return false;
        }
        // `V-`：hi 空 = 无上界。`--` 边界形（负段）不支持——oracle 也按
        // 第一 '-' 切分。
        !(!hi.is_empty() && compare_versions(have, hi) > 0)
    } else {
        // 单形 `V` = **下界**（oracle 实测 2026-12-05：vsatisfies
        // 2.6.0 2.5 = 1；require tcltest 2.5 于 2.6.0 在席 = 2.6.0——
        // tcl 经典最低版语义，-exact 才是字面等值）。
        compare_versions(have, req) >= 0
    }
}

/// `package present name ?requirement ...?` —— 只报 provided 状态，
/// 不触发 ifneeded/auto 装载（specs PackagePresentDoesNotLoadIfneeded）。
fn pkg_present(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    const USAGE: &str = "?-exact? package ?requirement ...?";
    let mut i = 2;
    let exact = if args.get(i).map(|v| v.as_str()) == Some("-exact") {
        i += 1;
        true
    } else {
        false
    };
    if i >= args.len() {
        return Err(Error::wrong_args_with_usage(
            "package present", 3, args.len(), USAGE,
        ));
    }
    let name = args[i].as_str().to_string();
    let reqs: Vec<String> = args[i + 1..].iter().map(|v| v.as_str().to_string()).collect();
    match interp.packages.get(&name).cloned() {
        Some(v) if reqs.is_empty() || reqs.iter().any(|r| requirement_satisfied(&v, r, exact)) => {
            Ok(Value::from_str(&v))
        }
        Some(v) => Err(version_conflict(&name, &v, &reqs, exact)),
        None => Err(Error::runtime(
            format!("package {name} is not present"),
            crate::error::ErrorCode::NotFound,
        )),
    }
}

/// `package ifneeded name version ?script?`
/// 带脚本 = 登记；不带 = 查询（返回登记脚本或空）。同版本重复登记 =
/// 覆写（保持首个注册序位）。
fn pkg_ifneeded(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 4 || args.len() > 5 {
        return Err(Error::wrong_args_with_usage(
            "package ifneeded", 4, args.len(),
            "package version ?script?",
        ));
    }
    let name = args[2].as_str().to_string();
    let version = args[3].as_str().to_string();
    if args.len() == 5 {
        let src = interp.pkg_sourcing_pkgindex.clone();
        let entries = interp.packages_ifneeded.entry(name).or_default();
        match entries.iter_mut().find(|(v, _, _)| *v == version) {
            Some(slot) => {
                slot.1 = args[4].as_str().to_string();
                slot.2 = src;
            }
            None => entries.push((version, args[4].as_str().to_string(), src)),
        }
        Ok(Value::empty())
    } else {
        Ok(interp
            .packages_ifneeded
            .get(&name)
            .and_then(|entries| {
                entries
                    .iter()
                    .find(|(v, _, _)| *v == version)
                    .map(|(_, s, _)| Value::from_str(s))
            })
            .unwrap_or_else(Value::empty))
    }
}

/// `package files` 提交：注册本包的 pkgIndex 在前 + ifneeded 脚本主
/// 文件（从 `[list source … [file join $dir NAME]]` 形抽取；oracle 钉形
/// `package files msgcat` = [pkgIndex.tcl, msgcat.tcl]，specs
/// interp.allium）。已登记的包不重复累加（二次 require 幂等）。
fn commit_package_files(interp: &mut Interp, name: &str, script: Option<&str>) {
    let mut files: Vec<String> = Vec::new();
    // pkgIndex 归属凭证 = 满足 requirement 的最高登记的 source 凭证。
    if let Some(entries) = interp.packages_ifneeded.get(name) {
        if let Some((_, _, Some(idx))) = entries
            .iter()
            .max_by(|a, b| compare_versions(&a.0, &b.0).cmp(&0))
        {
            files.push(idx.clone());
        }
    }
    if let Some(script) = script {
        files.push(extract_script_file(script));
    }
    let entry = interp.package_files.entry(name.to_string()).or_default();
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

/// `package versions name` —— ifneeded 登记版本，**注册序**（specs
/// PackageIfneededVersionsListsRegistered；静态核心无登记 = 空表）。
fn pkg_versions(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 3 {
        return Err(Error::wrong_args_with_usage(
            "package versions", 3, args.len(),
            "package",
        ));
    }
    let name = args[2].as_str();
    let vers: Vec<Value> = interp
        .packages_ifneeded
        .get(name)
        .map(|entries| entries.iter().map(|(v, _, _)| Value::from_str(v)).collect())
        .unwrap_or_default();
    Ok(Value::from_list(&vers))
}

/// `package prefer ?latest|stable?` —— 查询/设置选择偏好（oracle 默认
/// stable）。
fn pkg_prefer(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() > 3 {
        return Err(Error::wrong_args_with_usage(
            "package prefer", 2, args.len(),
            "?latest|stable?",
        ));
    }
    if args.len() == 3 {
        let pref = args[2].as_str();
        if pref != "latest" && pref != "stable" {
            return Err(Error::runtime(
                format!("bad preference \"{pref}\": must be latest or stable"),
                crate::error::ErrorCode::InvalidOp,
            ));
        }
        interp.package_prefer = pref.to_string();
        Ok(Value::empty())
    } else {
        Ok(Value::from_str(&interp.package_prefer))
    }
}

/// `package files name` —— 装载期 source 的文件清单。静态核心 = 空表
/// （specs PackageFilesOfStaticCoreIsEmpty）；脚本装载文件的追踪面归
/// TODO「T-stdlib91 余项」（specs interp.allium 的 msgcat files 钉形
/// 待此）。
fn pkg_files(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 3 {
        return Err(Error::wrong_args_with_usage(
            "package files", 3, args.len(),
            "package",
        ));
    }
    let name = args[2].as_str();
    let files: Vec<Value> = interp
        .package_files
        .get(name)
        .map(|fs| fs.iter().map(|f| Value::from_str(f)).collect())
        .unwrap_or_default();
    Ok(Value::from_list(&files))
}

/// `package unknown ?script?` —— 查询/设置找不到包时的兜底处理器
/// （init.tcl 启动即设 tm 的 UnknownHandler）。
fn pkg_unknown(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() > 3 {
        return Err(Error::wrong_args_with_usage(
            "package unknown", 2, args.len(),
            "?script?",
        ));
    }
    if args.len() == 3 {
        let script = args[2].as_str();
        interp.package_unknown_handler = if script.is_empty() {
            None
        } else {
            Some(script.to_string())
        };
        Ok(Value::empty())
    } else {
        Ok(interp
            .package_unknown_handler
            .as_deref()
            .map(Value::from_str)
            .unwrap_or_else(Value::empty))
    }
}

/// `package names`
fn pkg_names(interp: &mut Interp) -> Result<Value> {
    let mut names: Vec<Value> = interp.packages.keys()
        .map(|k| Value::from_str(k))
        .collect();
    names.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    Ok(Value::from_list(&names))
}

/// `package forget ?name ...?` —— 摘除 provided **与** ifneeded 登记
/// （specs PackageForgetDropsAllInformation）。
fn pkg_forget(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    for arg in &args[2..] {
        interp.packages.remove(arg.as_str());
        interp.packages_ifneeded.remove(arg.as_str());
        interp.package_files.remove(arg.as_str());
    }
    Ok(Value::empty())
}

/// `package vcompare version1 version2`
fn pkg_vcompare(args: &[Value]) -> Result<Value> {
    if args.len() != 4 {
        return Err(Error::wrong_args_with_usage(
            "package vcompare", 4, args.len(),
            "package vcompare version1 version2",
        ));
    }
    let cmp = compare_versions(args[2].as_str(), args[3].as_str());
    Ok(Value::from_int(cmp as i64))
}

/// `package vsatisfies version requirement` —— requirement 支持区间形
/// （oracle：`vsatisfies 9.1.0 8.6-9.1` → 1）。
fn pkg_vsatisfies(args: &[Value]) -> Result<Value> {
    if args.len() != 4 {
        return Err(Error::wrong_args_with_usage(
            "package vsatisfies", 4, args.len(),
            "package vsatisfies version requirement",
        ));
    }
    let sat = requirement_satisfied(args[2].as_str(), args[3].as_str(), false);
    Ok(Value::from_bool(sat))
}

/// Compare two version strings component-by-component.
/// Returns -1, 0, or 1.
fn compare_versions(a: &str, b: &str) -> i32 {
    let pa: Vec<i64> = a.split('.').filter_map(|s| s.parse().ok()).collect();
    let pb: Vec<i64> = b.split('.').filter_map(|s| s.parse().ok()).collect();
    let len = pa.len().max(pb.len());
    for i in 0..len {
        let va = pa.get(i).copied().unwrap_or(0);
        let vb = pb.get(i).copied().unwrap_or(0);
        if va < vb { return -1; }
        if va > vb { return 1; }
    }
    0
}
