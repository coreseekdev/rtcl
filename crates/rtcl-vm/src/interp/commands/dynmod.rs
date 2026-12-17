//! Dynamic module front — the unified `load`/`unload` command over the
//! single runtime-module registry (`interp::runtime_modules`):
//!
//! 1. **Host command modules** (wasm JS callbacks / host-instantiated
//!    command proxies; also native hosts): registered in the same
//!    `runtime_modules` table via [`Interp::register_host_module`] /
//!    [`Interp::register_host_module_v2`]. `load name` installs their Tcl
//!    wrapper commands and `unload name` removes them; the legacy
//!    `register_dyn_module*` names are compatibility wrappers around this
//!    single registry.
//! 2. **Native dlopen** (`load-cmd` unix): stub front preserving tclsh's
//!    error shapes (rtcl has no real dynamic loader).
//! 3. **Static registry** (`load {} prefix`, tclsh's Tcl_StaticLibrary):
//!    `load_static_into` / `static_libraries`.
//!
//! `load`/`unload` both dispatch exclusively through the unified runtime
//! module registry first (including host modules and native runtime modules
//! such as TclOO), then the path/static compatibility arms.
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

/// Host-module command backends live in the unified runtime-module registry;
/// these aliases keep the historical dynmod type paths source-compatible.
pub use crate::interp::runtime_modules::{HostAbi as DynAbi, HostModuleDef as DynModuleDef};

impl Interp {
    /// Legacy dynmod registration front: command tails are prefixed with the
    /// module namespace and registered as a host runtime module.
    pub fn register_dyn_module(&mut self, name: &str, def: DynModuleDef) {
        let bare = name.trim_start_matches("::");
        let commands = def
            .commands
            .into_iter()
            .map(|(cmd, words)| {
                let full = if cmd.starts_with("::") {
                    cmd
                } else {
                    format!("::{bare}::{cmd}")
                };
                (full, words)
            })
            .collect();
        self.register_host_module(
            bare,
            crate::interp::runtime_modules::HostModuleDef {
                commands,
                abi: def.abi,
            },
        );
    }

    pub fn register_dyn_module_v2(&mut self, name: &str, def: DynModuleDef) {
        self.register_dyn_module(
            name,
            DynModuleDef {
                abi: DynAbi::V2List,
                ..def
            },
        );
    }

    pub fn unregister_dyn_module(&mut self, name: &str) -> bool {
        self.unregister_runtime_module(name)
    }

    pub fn dyn_module_installed_commands(&self, name: &str) -> Vec<String> {
        self.host_module_installed_commands(name)
    }

    pub fn dyn_module_internal_commands(&self, name: &str) -> Vec<String> {
        self.host_module_internal_commands(name)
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
    if let Some(key) = interp.resolve_runtime_module_name(file) {
        return with_child_or(interp, path, |target| {
            target
                .load_runtime_module(&key)
                .map(|_| Value::empty())
                .map_err(|e| Error::runtime(e, crate::error::ErrorCode::Io))
        });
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
    if let Some(key) = interp.resolve_runtime_module_name(file) {
        if !interp.runtime_module_loaded(&key) {
            if nocomplain {
                return Ok(Value::empty());
            }
            bail!("file \"{}\" has never been loaded", file);
        }
        return with_child_or(interp, path, |target| {
            target
                .unload_runtime_module(&key)
                .map(|_| Value::empty())
                .map_err(|e| Error::runtime(e, crate::error::ErrorCode::Io))
        });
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

    #[test]
    fn host_module_lives_in_unified_runtime_registry() {
        let mut interp = new_module_interp();
        assert!(interp.runtime_module_names().iter().any(|n| n == "myext"));
        interp.eval("load myext").unwrap();
        assert!(interp.runtime_module_loaded("myext"));
        assert_eq!(
            interp.eval("::rtcl::module loaded").unwrap().as_str(),
            "myext"
        );
        assert_eq!(interp.eval("myext::add 2 3").unwrap().as_str(), "5");
        interp.eval("::rtcl::module unload myext").unwrap();
        assert!(!interp.runtime_module_loaded("myext"));
        assert_eq!(
            interp.eval("info commands myext::*").unwrap().as_str(),
            ""
        );
        assert!(interp.unregister_dyn_module("myext"));
        assert!(!interp
            .runtime_module_names()
            .iter()
            .any(|n| n == "myext"));
    }
}
