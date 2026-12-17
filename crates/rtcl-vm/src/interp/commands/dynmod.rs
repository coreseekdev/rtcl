//! Dynamic module registry — the unified `load`/`unload` front over the
//! two dynamic-loading mechanisms (双机制统一抽象，2026-12-15):
//!
//! 1. **host-declared dynmod**（wasm 面，native 宿主亦可用）：wasm 侧
//!    模块不能进解释器自注册命令（无共享地址空间），宿主预实例化并经
//!    [`Interp::register_dyn_module`] 声明，逐命令带 dispatch words
//!    （bridge 命令 + 固定前位实参——rtcl-wasm 经 `_js_dispatch` 表接
//!    模块导出）。`load name` 同步安装 proc-wrapper 桥；`unload name`
//!    摘除。dispatch words 例：`commands = [("add", ["_js_dispatch 3
//!    __dynmod:myext:add"])]` → `load myext` 生成
//!    `proc ::myext::add {args} { _js_dispatch 3 __dynmod:myext:add {*}$args }`
//!    （与 JS 命令面同形）。
//! 2. **native dlopen**（unix 面，`load-cmd` 特性）：`load /path.so`
//!    落 [`native_dlopen_available`] 门内的 dlopen 后端
//!    （`compat::cmd_load_dlopen` stub——rtcl 无真装载器，oracle 错误
//!    形）；门外（wasm / embedded / load-cmd 关）走
//!    [`path_load_unavailable`] **统一错误臂**——与 native 后端同一
//!    函数，错误形逐字节同 oracle（探针 load_unify_shapes 钉形）。
//! 3. **静态注册表**（`load {} prefix`，tclLoad.c Tcl_StaticLibrary
//!    对应物）：目标无关，见 [`static_libraries`]。
//!
//! `load` 命令单 front = [`cmd_load`] 三臂派发：静态臂（空文件名）→
//! dynmod 注册表（host-declared 名或文件名 stem）→ path 形后端（谓词
//! 分派 dlopen / 统一错误臂）。 unload 同构。
//!
//! FFI 门控形（同 icu_ffi 门，2026-12-15 统一）：unix 且非 wasm32 =
//! native dlopen 可用；FFI 面（c99.rs 数学面、compat stub、icu_ffi）
//! 全部按此单形门控，wasm 组合下 dlopen 符号不进链接面。

use super::compat::{bail, err, fail, wa};
use super::fpmath::row_fns;
use crate::error::{Error, Result};
use crate::interp::error_code as ec;
use crate::interp::Interp;
use crate::value::Value;

// dlopen 后端能力谓词单源（同 icu_ffi 门形：unix 且非 wasm32）。
// c99.rs 数学面、compat.rs stub、icu_ffi.rs 与本仓 dlopen 后端的
// FFI 门全部取此单一 cfg 形——wasm 组合编译期即落统一错误臂。
row_fns! {
    pub fn native_dlopen_available() -> bool { cfg!(all(unix, not(target_arch = "wasm32"))) }
}

/// path 形装载的统一后端（`load /x.so` 错误臂单源）：native dlopen
/// stub 与 wasm/embedded 组合共用同一函数。rtcl 无真动态装载器——
/// tclLoad.c 的错误形逐字节照抄：C:354-393 prefix 猜测 → 文件在席
/// 检查 → `couldn't load file`（不存在，oracle 钉形 2026-12-15）/
/// not-supported（存在——oracle 会真 dlopen，rtcl 无装载器为立案
/// 分歧面，DIVERGENCES 同前）。
fn parse_option_window(
    interp: &mut Interp,
    args: &[Value],
    opts: [&str; 2],
    usage: &str,
    cmd: &str,
    keep_last: bool,
) -> Result<(usize, bool)> {
    let mut i = 1;
    let mut nocomplain = false;
    while i < args.len() && !(keep_last && args.len() - i <= 1) {
        let a = args[i].as_str();
        if a == "--" {
            i += 1;
            break;
        }
        if !a.starts_with('-') {
            break;
        }
        if opts.contains(&a) {
            nocomplain |= a == "-nocomplain";
            i += 1;
            continue;
        }
        fail!(
            interp,
            &ec::lookup_index_option(a),
            "bad option \"{a}\": must be {}, {}, or --",
            opts[0],
            opts[1]
        );
    }
    if args.len() - i < 1 || args.len() - i > 3 {
        return Err(wa(args.len(), cmd, 1, usage));
    }
    Ok((i, nocomplain))
}

row_fns! {
    fn load_option_window(interp: &mut Interp, args: &[Value]) -> Result<usize> { parse_option_window(interp, args, ["-global", "-lazy"], "?-global? ?-lazy? ?--? fileName ?prefix? ?interp?", "load", true).map(|(i, _)| i) }
    fn unload_option_window(interp: &mut Interp, args: &[Value]) -> Result<(usize, bool)> { parse_option_window(interp, args, ["-nocomplain", "-keeplibrary"], "?-switch ...? fileName ?prefix? ?interp?", "unload", false) }
    fn nonempty_arg(args: &[Value], idx: usize) -> Option<&str> { args.get(idx).map(Value::as_str).filter(|s| !s.is_empty()) }
}

// Run `f` on the child interp named by the third argument when present,
// else on `interp` itself; failed child lookup raises in `interp`.
row_fns! {
    fn with_child_or(interp: &mut Interp, path: Option<&str>, f: impl FnOnce(&mut Interp) -> Result<Value>) -> Result<Value> { match path { Some(path) => match super::interp_cmd::with_child(interp, path, f) { Ok(inner) => inner, Err(e) => Err(e.raise(interp)) }, None => f(interp) } }
}

pub fn path_load_unavailable(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let i = load_option_window(interp, args)?;
    let file = args[i].as_str();
    // tclLoad.c C:354-393：prefix 猜测先于平台装载——末元素剥 lib/tcl9
    // 前缀后取词字符；猜不出 = WHATLIBRARY 错误形。
    let mut stem = file.trim_end_matches('/');
    stem = stem.rsplit('/').next().unwrap_or(stem);
    stem = stem.strip_prefix("lib").unwrap_or(stem);
    stem = stem.strip_prefix("tcl9").unwrap_or(stem);
    let guess: String = stem
        .chars()
        .take_while(|c| c.is_alphabetic() || *c == '_')
        .collect();
    if guess.is_empty() {
        fail!(
            interp,
            ec::TCL_OPERATION_LOAD_WHATLIBRARY,
            "cannot figure out prefix for {file}"
        );
    }
    if !std::path::Path::new(file).exists() {
        bail!(Io, "couldn't load file \"{}\": {}: cannot open shared object file: No such file or directory", file, file);
    }
    Err(err!(@s Io, "dynamic loading is not supported in this rtcl build"))
}

/// `unload /x.so` 的统一后端（错误臂单源）：oracle 的 NEVERLOADED 形
/// （探针钉形 2026-12-15：文案 + errorCode =
/// `TCL OPERATION UNLOAD NEVERLOADED`）。选项窗重扫（cmd_unload 前窗
/// 已扫过——重扫幂等：`unload -- x.so` 的 fileName 在 i=2）。
pub fn path_unload_unavailable(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let (i, _) = unload_option_window(interp, args)?;
    // rtcl's dlopen form tracks no loaded files, so every unload target
    // is "never loaded" — tclsh's exact message for that case.
    let file = args[i].as_str();
    super::list::set_error_code(interp, ec::TCL_OPERATION_UNLOAD_NEVERLOADED);
    Err(err!("file \"{file}\" has never been loaded"))
}

/// 调用参数传递协议（ABI 版本）。
///
/// - [`DynAbi::V1Join`]：wrapper 体 `[join $args "\u0001"]`——分隔符
///   单词。数据含 \u0001 时会在宿主拆分处丢界（v1 限制）。
/// - [`DynAbi::V2List`]（推荐）：wrapper 体 `<words> [llength $args]
///   $args`——参数以**列表值单词**（rtcl 序列化，round-trip 安全）+
///   前置词数传递，任意 Unicode / \u0001 数据保真。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum DynAbi {
    #[default]
    V1Join,
    V2List,
}

#[derive(Clone, Debug)]
pub struct DynModuleDef {
    /// `(command tail, dispatch words)` — the wrapper body calls the
    /// bridge as `<words...> <args-form>`（按 [`DynAbi`] 取形）。
    pub commands: Vec<(String, Vec<String>)>,
    /// 调用协议版本（v2 = [`DynAbi::V2List`]）。
    pub abi: DynAbi,
}

/// Load state of a registered module.
#[derive(Clone, Debug)]
pub struct DynModule {
    pub def: DynModuleDef,
    /// Command full names installed by `load` (removed by `unload`).
    pub installed: Vec<String>,
}

row_fns! {
    fn rename_away(interp: &mut Interp, names: &[String]) { names.iter().for_each(|full| { let _ = interp.eval(&format!("rename {} \"\"", crate::value::tcl_quote(full))); }) }
}

impl Interp {
    // Declare a host-instantiated extension module.  Idempotent: a
    // re-declaration replaces the previous definition (tclsh's `load`
    // of an already-loaded file is equally forgiving).
    row_fns! {
        pub fn register_dyn_module(&mut self, name: &str, def: DynModuleDef) { self.dyn_modules.insert(name.trim_start_matches("::").to_string(), DynModule { def, installed: Vec::new() }); }
    }

    // v2 形态便捷注册：abi = [`DynAbi::V2List`]（列表值单词协议）。
    row_fns! {
        pub fn register_dyn_module_v2(&mut self, name: &str, def: DynModuleDef) { self.register_dyn_module(name, DynModuleDef { abi: DynAbi::V2List, ..def }) }
    }

    // Commands a loaded module installed (for host-side cleanup).
    row_fns! {
        pub fn dyn_module_installed_commands(&self, name: &str) -> Vec<String> { self.dyn_modules.get(name.trim_start_matches("::")).map_or_else(Vec::new, |rec| rec.installed.clone()) }
    }

    // Internal dispatch command names the module declaration carries
    // (`_js_dispatch` 桥的第三词)——宿主 unregister 时的 JS 回调清理
    // 名单。**与 installed 无关**：注册面（`register_module`）急切
    // 创建内部命令/回调，never-loaded（或已 unload）的声明同样持有
    // （内存审计 2026-11-20 B5 面：宿主只清 installed 时留下孤儿
    // 闭包与隐藏 proc）。
    row_fns! {
        pub fn dyn_module_internal_commands(&self, name: &str) -> Vec<String> { self.dyn_modules.get(name.trim_start_matches("::")).map(|rec| rec.def.commands.iter().filter_map(|(_, words)| words.first().is_some_and(|w| w == "_js_dispatch").then(|| words.get(2).cloned()).flatten()).collect()).unwrap_or_default() }
    }

    /// Drop a module declaration (host dropped the instance).
    pub fn unregister_dyn_module(&mut self, name: &str) -> bool {
        let removed = self.dyn_modules.remove(name.trim_start_matches("::"));
        if let Some(rec) = &removed {
            // Also uninstall the commands (the instance is gone).
            rename_away(self, &rec.installed);
        }
        removed.is_some()
    }

    /// Registry lookup: exact name, then the stem of a file-style
    /// argument (`/path/to/myext.so` → `myext`).
    fn dyn_module_lookup(&self, arg: &str) -> Option<String> {
        let bare = arg.trim_start_matches("::");
        if self.dyn_modules.contains_key(bare) {
            return Some(bare.to_string());
        }
        let stem = arg.rsplit('/').next().unwrap_or(arg);
        let stem = [".so", ".dll", ".wasm", ".dylib"]
            .iter()
            .find_map(|suf| stem.strip_suffix(suf))
            .unwrap_or(stem);
        self.dyn_modules
            .contains_key(stem)
            .then(|| stem.to_string())
    }
}

/// 静态库注册表条目（tclLoad.c Tcl_StaticLibrary 的 LoadedLibrary
/// 对应物：`load {} <prefix>` 的查找面；per-interp 已载在册 =
/// [`Interp::static_loaded`]）。
pub struct StaticLibrary {
    pub prefix: &'static str,
    pub init: fn(&mut Interp) -> Result<()>,
    /// safe interp 臂（oracle Tcl_LoadObjCmd C:452-460：NULL → UNSAFE
    /// 错误形）。Tcltest 有 SafeInit（tclTest.c:833 同走
    /// TestCommonInit）。
    pub safe_init: Option<fn(&mut Interp) -> Result<()>>,
}

/// 进程级静态库注册表。oracle 测试构建经 TcltestStaticInit 注册
/// Tcltest（tclTest.c:890 `Tcl_StaticLibrary(NULL, "Tcltest",
/// Tcltest_Init, Tcltest_SafeInit)`——NULL interp = 载入命令发生时才
/// init）；rtcl test-support 构建同形。其余构建空表 → NOTSTATIC 同
/// 文案（inst tclsh9.1 探针字节钉形：`load {} Tcltest` → `no library
/// with prefix "Tcltest" is loaded statically`）。
pub fn static_libraries() -> &'static [StaticLibrary] {
    #[cfg(all(feature = "test-support", feature = "package"))]
    {
        &[StaticLibrary {
            prefix: "Tcltest",
            init: crate::interp::test_support::tcltest_init,
            safe_init: Some(crate::interp::test_support::tcltest_init),
        }]
    }
    #[cfg(not(all(feature = "test-support", feature = "package")))]
    {
        &[]
    }
}

/// 静态臂的载入体（tclLoad.c Tcl_LoadObjCmd 逐臂）：
/// NOTSTATIC（C:300-307）→ 在册 no-op（C:280-291 per-interp 在册
/// 检查）→ safe 臂 UNSAFE（C:452-460）→ init 调用（C:461-479）→
/// 成功后在册（C:495-504 assoc data 记录）。
fn load_static_into(target: &mut Interp, prefix: &str) -> Result<()> {
    let Some(lib) = static_libraries().iter().find(|l| l.prefix == prefix) else {
        fail!(
            target,
            ec::TCL_OPERATION_LOAD_NOTSTATIC,
            "no library with prefix \"{prefix}\" is loaded statically"
        );
    };
    if target.static_loaded.contains(&lib.prefix) {
        return Ok(());
    }
    if target.sub.is_safe {
        let Some(f) = lib.safe_init else {
            fail!(
                target,
                ec::TCL_OPERATION_LOAD_UNSAFE,
                "cannot use library in a safe interpreter: no {}_SafeInit procedure",
                lib.prefix
            );
        };
        f(target)?;
    } else {
        (lib.init)(target)?;
    }
    target.static_loaded.push(lib.prefix);
    Ok(())
}

/// `::rtcl::module load <name>` / `unload <name>` / `list` / `loaded`
/// / `services` — generic runtime-module registry shell command.
pub fn cmd_rtcl_module(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let usage = "subcommand ?arg ...?";
    if args.len() < 2 {
        return Err(Error::wrong_args_with_usage(
            "::rtcl::module",
            2,
            args.len(),
            usage,
        ));
    }
    match args[1].as_str() {
        "load" => {
            if args.len() != 3 {
                return Err(Error::wrong_args_with_usage(
                    "::rtcl::module load",
                    2,
                    args.len(),
                    "moduleName",
                ));
            }
            interp
                .load_runtime_module(args[2].as_str())
                .map(|_| Value::empty())
                .map_err(|e| Error::runtime(e, crate::error::ErrorCode::Generic))
        }
        "unload" => {
            if args.len() != 3 {
                return Err(Error::wrong_args_with_usage(
                    "::rtcl::module unload",
                    2,
                    args.len(),
                    "moduleName",
                ));
            }
            interp
                .unload_runtime_module(args[2].as_str())
                .map(|_| Value::empty())
                .map_err(|e| Error::runtime(e, crate::error::ErrorCode::Generic))
        }
        "list" => {
            let mut names = interp.runtime_module_names();
            names.sort();
            Ok(Value::from_list(
                &names.iter().map(|s| Value::from_str(s)).collect::<Vec<_>>(),
            ))
        }
        "loaded" => {
            let mut names = interp.loaded_runtime_modules();
            names.sort();
            Ok(Value::from_list(
                &names.iter().map(|s| Value::from_str(s)).collect::<Vec<_>>(),
            ))
        }
        "services" => {
            let mut out: Vec<Value> = Vec::new();
            let mut descs = interp.dynamic_service_descriptors();
            descs.sort_by(|a, b| a.name.cmp(&b.name));
            for d in descs {
                let caps = Value::from_list(
                    &d.capabilities
                        .iter()
                        .map(|c| Value::from_str(c))
                        .collect::<Vec<_>>(),
                );
                out.push(Value::from_list(&[
                    Value::from_str(&d.name),
                    Value::from_int(d.abi_version as i64),
                    caps,
                ]));
            }
            Ok(Value::from_list(&out))
        }
        other => Err(Error::runtime(
            format!(
                "unknown subcommand \"{other}\": must be load, unload, list, loaded, or services"
            ),
            crate::error::ErrorCode::InvalidOp,
        )),
    }
}

/// `load ?-global? ?-lazy? ?--? fileName ?prefix? ?interp?` —
/// registry form first, tclsh's dlopen form as the fallback.
pub fn cmd_load(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let i = load_option_window(interp, args)?;
    let file = args[i].as_str();
    let path = args.get(i + 2).map(|v| v.as_str());
    if file.is_empty() {
        let Some(prefix) = nonempty_arg(args, i + 1).map(str::to_string) else {
            fail!(
                interp,
                ec::TCL_OPERATION_LOAD_NOLIBRARY,
                "must specify either file name or prefix"
            );
        };
        return with_child_or(interp, path, |target| {
            load_static_into(target, &prefix).map(|()| Value::empty())
        });
    }
    let bare_mod = file.trim_end_matches(".wasm").trim_start_matches("::");
    if interp.runtime_module_names().iter().any(|n| n == bare_mod) {
        return with_child_or(interp, path, |target| {
            target
                .load_runtime_module(bare_mod)
                .map(|_| Value::empty())
                .map_err(|e| {
                    Error::runtime(e, crate::error::ErrorCode::Io)
                })
        });
    }
    if let Some(key) = interp.dyn_module_lookup(file) {
        if interp
            .dyn_modules
            .get(&key)
            .is_some_and(|rec| !rec.installed.is_empty())
        {
            return Ok(Value::empty());
        }
        let rec = interp.dyn_modules.get(&key).expect("record");
        let (snapshot, abi) = (rec.def.commands.clone(), rec.def.abi);
        interp.ensure_ns_path(&format!("::{key}"));
        let mut installed = Vec::new();
        for (cmd, words) in &snapshot {
            let full = format!("::{key}::{cmd}");
            let mut parts: Vec<String> = words.iter().map(|w| crate::value::tcl_quote(w)).collect();
            parts.push(
                match abi {
                    DynAbi::V2List => "{*}$args",
                    DynAbi::V1Join => "[join $args \"\\u0001\"]",
                }
                .to_string(),
            );
            interp.eval(&format!(
                "proc {} {{args}} {{ {} }}",
                crate::value::tcl_quote(&full),
                parts.join(" ")
            ))?;
            installed.push(full);
        }
        interp.dyn_modules.get_mut(&key).expect("record").installed = installed;
        return Ok(Value::empty());
    }
    #[cfg(all(feature = "load-cmd", unix, not(target_arch = "wasm32")))]
    if native_dlopen_available() {
        return with_child_or(interp, path, |child| {
            super::compat::cmd_load_dlopen(child, args)
        });
    }
    with_child_or(interp, path, |child| path_load_unavailable(child, args))
}

/// `unload ?-switch ...? fileName ?prefix? ?interp?` — registry
/// form first, dlopen fallback.
pub fn cmd_unload(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let (i, nocomplain) = unload_option_window(interp, args)?;
    let file = args[i].as_str();
    let prefix = args.get(i + 1).map(|v| v.as_str()).unwrap_or("");
    if let Some(iname) = nonempty_arg(args, i + 2) {
        if !interp.sub.child_interps.contains_key(iname) {
            bail!(NotFound, "could not find interpreter \"{iname}\"");
        }
    }
    if file.is_empty() && prefix.is_empty() {
        bail!(@s Generic, "must specify either file name or prefix");
    }
    if file.is_empty() && prefix == "Unknown" {
        if nocomplain {
            return Ok(Value::empty());
        }
        bail!(@s Generic, "library with prefix \"Unknown\" is loaded statically and cannot be unloaded");
    }
    let path = nonempty_arg(args, i + 2);
    let bare_mod = file.trim_end_matches(".wasm").trim_start_matches("::");
    if interp.runtime_module_names().iter().any(|n| n == bare_mod) {
        if !interp.runtime_module_loaded(bare_mod) {
            if nocomplain {
                return Ok(Value::empty());
            }
            bail!("file \"{}\" has never been loaded", file);
        }
        return with_child_or(interp, path, |target| {
            target
                .unload_runtime_module(bare_mod)
                .map(|_| Value::empty())
                .map_err(|e| Error::runtime(e, crate::error::ErrorCode::Io))
        });
    }
    if let Some(key) = interp.dyn_module_lookup(file) {
        let installed = interp.dyn_module_installed_commands(&key);
        if installed.is_empty() {
            if nocomplain {
                return Ok(Value::empty());
            }
            bail!("file \"{}\" has never been loaded", file);
        }
        rename_away(interp, &installed);
        interp
            .dyn_modules
            .get_mut(&key)
            .expect("record")
            .installed
            .clear();
        return Ok(Value::empty());
    }
    #[cfg(all(feature = "load-cmd", unix, not(target_arch = "wasm32")))]
    if native_dlopen_available() {
        return super::compat::cmd_unload_dlopen(interp, args);
    }
    path_unload_unavailable(interp, args)
}

// `load` 命令注册在 `load-cmd` 特性下——测试经注册表 eval `load`，
// 特性缺席（如 embedded 内嵌子集）时命令面不存在，整套用例随之门控。
#[cfg(all(test, feature = "load-cmd"))]
mod tests {
    use crate::interp::commands::dynmod::DynAbi;
    use crate::interp::commands::fpmath::row_fns;
    use crate::interp::Interp;
    use crate::value::Value;

    const CASES: &str = include_str!("data/dynmod_cases.txt");

    row_fns! {
        fn new_module_interp() -> Interp { let mut interp = Interp::new(); interp.eval(include_str!("data/dynmod_setup.tcl")).unwrap(); let commands = ["add", "version"].into_iter().map(|c| (c.to_string(), vec!["fake_bridge".to_string(), "myext".to_string(), c.to_string()])).collect(); interp.register_dyn_module("myext", super::DynModuleDef { commands, abi: DynAbi::V1Join }); interp }
        fn ev(script: &str) -> String { new_module_interp().eval(script).unwrap().as_str().to_string() }
    }

    macro_rules! dyn_case_tests {
        ($($name:ident => $tag:literal),* $(,)?) => {
            $(
                #[test]
                fn $name() {
                    for line in CASES.lines() {
                        let mut p = line.splitn(4, '\t');
                        if p.next() != Some($tag) {
                            continue;
                        }
                        let (op, script, want) =
                            (p.next().unwrap(), p.next().unwrap(), p.next().unwrap_or(""));
                        let mut interp = new_module_interp();
                        match op {
                            "e" => assert_eq!(interp.eval(script).unwrap().as_str(), want, "case: {script}"),
                            "r" => assert_eq!(interp.eval(script).unwrap_err().to_string(), want, "case: {script}"),
                            other => panic!("bad case op {other}"),
                        }
                    }
                }
            )*
        };
    }

    dyn_case_tests!(load_installs_and_dispatches => "load_installs_and_dispatches",
        unload_removes_and_reports => "unload_removes_and_reports",
        unknown_path_falls_back_to_faithful_error => "unknown_path_falls_back_to_faithful_error",
        stem_lookup_via_path_form => "stem_lookup_via_path_form");

    #[test]
    fn load_is_listed_and_idempotent() {
        let out = ev("set r {}; load myext; lappend r [info commands myext::*]; load myext; lappend r [myext::version]; join $r ,");
        assert!(out.contains("::myext::add"), "listing: {out}");
        assert!(out.contains("bridged"), "re-load no-op + call: {out}");
    }

    /// v2（列表值单词协议）数据保真：\u0001 / 空白 / 全 Unicode 词
    /// 逐词到达宿主 bridge（v1 join 协议对 \u0001 数据丢界）。
    fn v2_interp() -> Interp {
        let mut interp = Interp::new();
        interp.eval(include_str!("data/dynmod_setup.tcl")).unwrap();
        let words = ["v2_bridge", "binmod", "echo"].map(str::to_string).to_vec();
        interp.register_dyn_module_v2(
            "binmod",
            super::DynModuleDef {
                commands: vec![("echo".to_string(), words)],
                abi: DynAbi::V2List,
            },
        );
        interp
    }

    #[test]
    fn v2_abi_binary_and_unicode_safe() {
        let mut interp = v2_interp();
        interp.eval("load binmod").unwrap();
        let cases: Vec<Vec<String>> = vec![
            vec!["a\u{1}b".to_string(), "普通文本".to_string()],
            vec!["日语🈁".to_string(), "x y z".to_string(), "".to_string()],
        ];
        for case in &cases {
            let quoted: Vec<String> = case.iter().map(|c| crate::value::tcl_quote(c)).collect();
            let out = interp
                .eval(&format!("::binmod::echo {}", quoted.join(" ")))
                .unwrap();
            assert_eq!(out.as_str(), "v2ok");
            let expected =
                Value::from_list(&case.iter().map(|c| Value::from_str(c)).collect::<Vec<_>>());
            let rx = interp.eval("set ::rx").unwrap();
            assert_eq!(
                rx.as_str(),
                expected.as_str(),
                "v2 逐词保真: {} vs {case:?}",
                rx.as_str()
            );
        }
    }
}
