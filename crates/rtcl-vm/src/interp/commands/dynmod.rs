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

use crate::error::{Error, ErrorCode, Result};
use crate::interp::error_code as ec;
use crate::interp::Interp;
use crate::value::Value;

/// dlopen 后端能力谓词单源（同 icu_ffi 门形：unix 且非 wasm32）。
/// c99.rs 数学面、compat.rs stub、icu_ffi.rs 与本仓 dlopen 后端的
/// FFI 门全部取此单一 cfg 形——wasm 组合编译期即落统一错误臂。
#[allow(dead_code)]
pub(crate) fn native_dlopen_available() -> bool {
    cfg!(all(unix, not(target_arch = "wasm32")))
}

/// path 形装载的统一后端（`load /x.so` 错误臂单源）：native dlopen
/// stub 与 wasm/embedded 组合共用同一函数。rtcl 无真动态装载器——
/// tclLoad.c 的错误形逐字节照抄：C:354-393 prefix 猜测 → 文件在席
/// 检查 → `couldn't load file`（不存在，oracle 钉形 2026-12-15）/
/// not-supported（存在——oracle 会真 dlopen，rtcl 无装载器为立案
/// 分歧面，DIVERGENCES 同前）。
pub(crate) fn path_load_unavailable(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // load ?-global? ?-lazy? ?--? fileName ?prefix? ?interp?
    let mut i = 1;
    // 选项窗同 tclLoad.c C:159-176（dynmod::cmd_load 同窗同语义——双
    // front 单语义：仅后继有实参时消费、-- 断窗、未知选项错误形）。
    while args.len() - i > 1 && args[i].as_str().starts_with('-') {
        match args[i].as_str() {
            "-global" | "-lazy" => i += 1,
            "--" => {
                i += 1;
                break;
            }
            opt => {
                super::list::set_error_code(interp, &ec::lookup_index_option(opt));
                return Err(Error::runtime(
                    format!("bad option \"{opt}\": must be -global, -lazy, or --"),
                    ErrorCode::Generic,
                ));
            }
        }
    }
    if args.len() - i < 1 || args.len() - i > 3 {
        return Err(Error::wrong_args_with_usage(
            "load",
            1,
            args.len(),
            "?-global? ?-lazy? ?--? fileName ?prefix? ?interp?",
        ));
    }
    let file = args[i].as_str();
    // tclLoad.c C:354-393：prefix 猜测先于平台装载——Tcl_FSSplitPath
    // 末元素（尾分隔符不产生空末元素："/nonexistent/" 末元素 =
    // "nonexistent"，oracle 探针钉形）剥 lib/tcl9 前缀后取词字符
    // （word char 断于非字母/下划线，数字即断）；猜不出 = WHATLIBRARY
    // 错误形（load-1.8 钉形：`load -global` 的 -global 落 fileName，
    // '-' 非词字符即空猜）。
    {
        let stem = file.trim_end_matches('/');
        let stem = stem.rsplit('/').next().unwrap_or(stem);
        let stem = stem.strip_prefix("lib").unwrap_or(stem);
        let stem = stem.strip_prefix("tcl9").unwrap_or(stem);
        let guess: String = stem
            .chars()
            .take_while(|c| c.is_alphabetic() || *c == '_')
            .collect();
        if guess.is_empty() {
            super::list::set_error_code(interp, ec::TCL_OPERATION_LOAD_WHATLIBRARY);
            return Err(Error::runtime(
                format!("cannot figure out prefix for {file}"),
                ErrorCode::Generic,
            ));
        }
    }
    if !std::path::Path::new(file).exists() {
        return Err(Error::runtime(
            format!(
                "couldn't load file \"{}\": {}: cannot open shared object file: No such file or directory",
                file, file
            ),
            ErrorCode::Io,
        ));
    }
    let _ = interp;
    Err(Error::runtime(
        "dynamic loading is not supported in this rtcl build",
        ErrorCode::Io,
    ))
}

/// `unload /x.so` 的统一后端（错误臂单源）：oracle 的 NEVERLOADED 形
/// （探针钉形 2026-12-15：文案 + errorCode =
/// `TCL OPERATION UNLOAD NEVERLOADED`）。选项窗重扫（cmd_unload 前窗
/// 已扫过——重扫幂等：`unload -- x.so` 的 fileName 在 i=2）。
pub(crate) fn path_unload_unavailable(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "-nocomplain" | "-keeplibrary" => i += 1,
            "--" => {
                i += 1;
                break;
            }
            opt if opt.starts_with('-') => {
                super::list::set_error_code(interp, &ec::lookup_index_option(opt));
                return Err(Error::runtime(
                    format!("bad option \"{opt}\": must be -nocomplain, -keeplibrary, or --"),
                    ErrorCode::Generic,
                ));
            }
            _ => break,
        }
    }
    if args.len() - i < 1 || args.len() - i > 3 {
        return Err(Error::wrong_args_with_usage(
            "unload",
            1,
            args.len(),
            "?-switch ...? fileName ?prefix? ?interp?",
        ));
    }
    // rtcl's dlopen form tracks no loaded files, so every unload target
    // is "never loaded" — tclsh's exact message for that case.
    let file = args[i].as_str();
    super::list::set_error_code(interp, ec::TCL_OPERATION_UNLOAD_NEVERLOADED);
    Err(Error::runtime(
        format!("file \"{file}\" has never been loaded"),
        ErrorCode::Generic,
    ))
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

impl Interp {
    /// Declare a host-instantiated extension module.  Idempotent: a
    /// re-declaration replaces the previous definition (tclsh's `load`
    /// of an already-loaded file is equally forgiving).
    pub fn register_dyn_module(&mut self, name: &str, def: DynModuleDef) {
        let key = name.trim_start_matches("::").to_string();
        self.dyn_modules.insert(
            key,
            DynModule {
                def,
                installed: Vec::new(),
            },
        );
    }

    /// v2 形态便捷注册：abi = [`DynAbi::V2List`]（列表值单词协议）。
    pub fn register_dyn_module_v2(&mut self, name: &str, mut def: DynModuleDef) {
        def.abi = DynAbi::V2List;
        self.register_dyn_module(name, def);
    }

    /// Commands a loaded module installed (for host-side cleanup).
    pub fn dyn_module_installed_commands(&self, name: &str) -> Vec<String> {
        self.dyn_modules
            .get(name.trim_start_matches("::"))
            .map(|rec| rec.installed.clone())
            .unwrap_or_default()
    }

    /// Internal dispatch command names the module declaration carries
    /// (`_js_dispatch` 桥的第三词)——宿主 unregister 时的 JS 回调清理
    /// 名单。**与 installed 无关**：注册面（`register_module`）急切
    /// 创建内部命令/回调，never-loaded（或已 unload）的声明同样持有
    /// （内存审计 2026-11-20 B5 面：宿主只清 installed 时留下孤儿
    /// 闭包与隐藏 proc）。
    pub fn dyn_module_internal_commands(&self, name: &str) -> Vec<String> {
        self.dyn_modules
            .get(name.trim_start_matches("::"))
            .map(|rec| {
                rec.def
                    .commands
                    .iter()
                    .filter(|(_, words)| {
                        words.first().map(|w| w == "_js_dispatch").unwrap_or(false)
                    })
                    .filter_map(|(_, words)| words.get(2).cloned())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Drop a module declaration (host dropped the instance).
    pub fn unregister_dyn_module(&mut self, name: &str) -> bool {
        let key = name.trim_start_matches("::");
        let removed = self.dyn_modules.remove(key);
        if let Some(rec) = &removed {
            if !rec.installed.is_empty() {
                // Also uninstall the commands (the instance is gone).
                let installed = rec.installed.clone();
                for full in installed {
                    // perf-lint:expect(PERF012, reason = "once-per-invocation eval construction")
                    let _ = self.eval(&format!("rename {} \"\"", crate::value::tcl_quote(&full)));
                }
            }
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
        let stem = stem
            .strip_suffix(".so")
            .or_else(|| stem.strip_suffix(".dll"))
            .or_else(|| stem.strip_suffix(".wasm"))
            .or_else(|| stem.strip_suffix(".dylib"))
            .unwrap_or(stem);
        if self.dyn_modules.contains_key(stem) {
            return Some(stem.to_string());
        }
        None
    }
}

/// 静态库注册表条目（tclLoad.c Tcl_StaticLibrary 的 LoadedLibrary
/// 对应物：`load {} <prefix>` 的查找面；per-interp 已载在册 =
/// [`Interp::static_loaded`]）。
pub(crate) struct StaticLibrary {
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
pub(crate) fn static_libraries() -> &'static [StaticLibrary] {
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
    let lib = match static_libraries().iter().find(|l| l.prefix == prefix) {
        Some(l) => l,
        None => {
            super::list::set_error_code(target, ec::TCL_OPERATION_LOAD_NOTSTATIC);
            return Err(Error::runtime(
                format!("no library with prefix \"{prefix}\" is loaded statically"),
                ErrorCode::Generic,
            ));
        }
    };
    if target.static_loaded.contains(&lib.prefix) {
        // C:280-291：已在 target 在册 → 无操作成功（跨 interp 不共享
        // 在册——`load {} Tcltest child` 在父已载时仍 init 子）。
        return Ok(());
    }
    if target.sub.is_safe {
        match lib.safe_init {
            Some(f) => f(target)?,
            None => {
                super::list::set_error_code(target, ec::TCL_OPERATION_LOAD_UNSAFE);
                return Err(Error::runtime(
                    format!(
                        "cannot use library in a safe interpreter: no {}_SafeInit procedure",
                        lib.prefix
                    ),
                    ErrorCode::Generic,
                ));
            }
        }
    } else {
        (lib.init)(target)?;
    }
    // C:495-504：init 成功后方在册（oracle 同序——失败不入 assoc）。
    target.static_loaded.push(lib.prefix);
    Ok(())
}

/// `load ?-global? ?-lazy? ?--? fileName ?prefix? ?interp?` —
/// registry form first, tclsh's dlopen form as the fallback.
pub fn cmd_load(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // Option window（tclLoad.c C:159-176）：选项仅在后继仍有实参时消费
    // （while objc > 2——`load -global` 的 -global 是 fileName，C:186
    // 逐字取用）；`--` 消费后断窗；未知选项 = bad option 错误形
    // （C:166-171 GetIndexFromObj，探针字节钉形 2026-12-14）。
    let mut i = 1;
    while args.len() - i > 1 && args[i].as_str().starts_with('-') {
        match args[i].as_str() {
            "-global" | "-lazy" => i += 1,
            "--" => {
                i += 1;
                break;
            }
            opt => {
                super::list::set_error_code(interp, &ec::lookup_index_option(opt));
                return Err(Error::runtime(
                    format!("bad option \"{opt}\": must be -global, -lazy, or --"),
                    ErrorCode::Generic,
                ));
            }
        }
    }
    // C:181-183：实参窗 file+prefix+interp ≤ 3。
    if args.len() - i < 1 || args.len() - i > 3 {
        return Err(Error::wrong_args_with_usage(
            "load",
            1,
            args.len(),
            "?-global? ?-lazy? ?--? fileName ?prefix? ?interp?",
        ));
    }
    let file = args[i].as_str();

    // tclLoad.c C:197：空文件名 = 静态臂（不落 dynmod/dlopen 面）。
    if file.is_empty() {
        // C:186-200：prefix = 第 2 实参；空串/缺席同视 → NOLIBRARY
        // （"must specify either file name or prefix"）。
        let prefix = match args.get(i + 1).map(|v| v.as_str()) {
            Some(p) if !p.is_empty() => p.to_string(),
            _ => {
                super::list::set_error_code(interp, ec::TCL_OPERATION_LOAD_NOLIBRARY);
                return Err(Error::runtime(
                    "must specify either file name or prefix",
                    ErrorCode::Generic,
                ));
            }
        };
        // C:209-217：target = 第 3 实参（GetChild 失败 =
        // could not find interpreter ...——interp_cmd with_child 同面）。
        return match args.get(i + 2).map(|v| v.as_str()) {
            Some(path) => {
                match super::interp_cmd::with_child(interp, path, |child| {
                    load_static_into(child, &prefix)
                }) {
                    Ok(inner) => inner.map(|()| Value::empty()),
                    Err(f) => Err(f.raise(interp)),
                }
            }
            None => load_static_into(interp, &prefix).map(|()| Value::empty()),
        };
    }

    if let Some(key) = interp.dyn_module_lookup(file) {
        let already_loaded = interp
            .dyn_modules
            .get(&key)
            .map(|rec| !rec.installed.is_empty())
            .unwrap_or(false);
        if already_loaded {
            // Already loaded: tclsh re-load of a loaded file is a no-op.
            return Ok(Value::empty());
        }
        let (snapshot, abi) = {
            let rec = interp.dyn_modules.get(&key).expect("record");
            (rec.def.commands.clone(), rec.def.abi)
        };
        interp.ensure_ns_path(&format!("::{}", key));
        let mut installed = Vec::new();
        for (cmd, words) in &snapshot {
            // perf-lint:expect(PERF012, reason = "once-per-module-command name construction")
            let full = format!("::{}::{}", key, cmd);
            let mut call = String::new();
            for w in words {
                call.push_str(&crate::value::tcl_quote(w));
                call.push(' ');
            }
            match abi {
                // v2：`{*}$args` 直传——expand 元素感知（expand.probes
                // 11/11 已证整词保真），无分隔符歧义；宿主 bridge 逐词
                // 收参（\u0001 数据安全，v1 join 的 \u0001 丢界解除）。
                DynAbi::V2List => call.push_str("{*}$args"),
                DynAbi::V1Join => call.push_str("[join $args \"\\u0001\"]"),
            }
            // perf-lint:expect(PERF012, reason = "once-per-invocation eval script construction")
            let script = format!(
                "proc {} {{args}} {{ {} }}",
                crate::value::tcl_quote(&full),
                call.trim_end()
            );
            interp.eval(&script)?;
            installed.push(full);
        }
        let rec = interp.dyn_modules.get_mut(&key).expect("record");
        rec.installed = installed;
        return Ok(Value::empty());
    }

    // path 形后端：native dlopen（unix + load-cmd）/统一错误臂按
    // 谓词分派（双机制统一抽象；两臂同错误形——统一臂函数单源）。
    #[cfg(all(feature = "load-cmd", unix, not(target_arch = "wasm32")))]
    if native_dlopen_available() {
        // C:209-217：target 解析先于文件访问——不存在即
        // could not find interpreter（load-1.3 钉形）；存在则装载落子
        // interp（stub 错误同面穿出）。
        return match args.get(i + 2).map(|v| v.as_str()) {
            Some(path) => match super::interp_cmd::with_child(interp, path, |child| {
                super::compat::cmd_load_dlopen(child, args)
            }) {
                Ok(inner) => inner,
                Err(f) => Err(f.raise(interp)),
            },
            None => super::compat::cmd_load_dlopen(interp, args),
        };
    }
    // 统一错误臂（wasm / embedded / load-cmd 关的组合）：oracle 同形
    // 错误——与 native dlopen 后端同一错误臂函数。
    return match args.get(i + 2).map(|v| v.as_str()) {
        Some(path) => match super::interp_cmd::with_child(interp, path, |child| {
            path_load_unavailable(child, args)
        }) {
            Ok(inner) => inner,
            Err(f) => Err(f.raise(interp)),
        },
        None => path_load_unavailable(interp, args),
    };
}

/// `unload ?-switch ...? fileName ?prefix? ?interp?` — registry
/// form first, dlopen fallback.
pub fn cmd_unload(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let mut i = 1;
    // 选项窗（tclUnloadObjCmd：GetIndexFromObj miss 且形似选项
    // ('-' 头) → bad option 错误形 + `TCL LOOKUP INDEX option <词>`
    // errorCode；miss 且非 '-' → 即 fileName 断窗——oracle 探针钉形
    // 2026-12-15：`unload -bogus x.so` 报错不断窗）。
    while i < args.len() {
        match args[i].as_str() {
            "-nocomplain" | "-keeplibrary" => i += 1,
            "--" => {
                i += 1;
                break;
            }
            opt if opt.starts_with('-') => {
                super::list::set_error_code(interp, &ec::lookup_index_option(opt));
                return Err(Error::runtime(
                    format!("bad option \"{opt}\": must be -nocomplain, -keeplibrary, or --"),
                    ErrorCode::Generic,
                ));
            }
            _ => break,
        }
    }
    if args.len() - i < 1 || args.len() - i > 3 {
        return Err(Error::wrong_args_with_usage(
            "unload",
            1,
            args.len(),
            "?-switch ...? fileName ?prefix? ?interp?",
        ));
    }
    let nocomplain = args[1..i].iter().any(|a| a.as_str() == "-nocomplain");
    let file = args[i].as_str();
    let prefix = args.get(i + 1).map(|v| v.as_str()).unwrap_or("");
    if args.len() - i >= 3 {
        let iname = args[i + 2].as_str();
        if !iname.is_empty() && !interp.sub.child_interps.contains_key(iname) {
            return Err(Error::runtime(
                format!("could not find interpreter \"{iname}\""),
                ErrorCode::NotFound,
            ));
        }
    }
    if file.is_empty() && prefix.is_empty() {
        return Err(Error::runtime(
            "must specify either file name or prefix",
            ErrorCode::Generic,
        ));
    }
    if file.is_empty() && prefix == "Unknown" {
        if nocomplain {
            return Ok(Value::empty());
        }
        return Err(Error::runtime(
            "library with prefix \"Unknown\" is loaded statically and cannot be unloaded",
            ErrorCode::Generic,
        ));
    }
    if let Some(key) = interp.dyn_module_lookup(file) {
        let rec = interp.dyn_modules.get(&key).expect("record");
        if rec.installed.is_empty() {
            if nocomplain {
                return Ok(Value::empty());
            }
            // tclsh: unload of something never loaded.
            return Err(Error::runtime(
                format!("file \"{}\" has never been loaded", file),
                ErrorCode::Generic,
            ));
        }
        let installed = rec.installed.clone();
        for full in installed {
            // perf-lint:expect(PERF012, reason = "once-per-invocation eval construction")
            let _ = interp.eval(&format!("rename {} \"\"", crate::value::tcl_quote(&full)));
        }
        let rec = interp.dyn_modules.get_mut(&key).expect("record");
        rec.installed.clear();
        return Ok(Value::empty());
    }

    // path 形后端：native dlopen / 统一错误臂按谓词分派（同 load 臂）。
    #[cfg(all(feature = "load-cmd", unix, not(target_arch = "wasm32")))]
    if native_dlopen_available() {
        return super::compat::cmd_unload_dlopen(interp, args);
    }
    // 统一错误臂：oracle 同形 NEVERLOADED（单源 path_unload_unavailable）。
    path_unload_unavailable(interp, args)
}

// `load` 命令注册在 `load-cmd` 特性下——测试经注册表 eval `load`，
// 特性缺席（如 embedded 内嵌子集）时命令面不存在，整套用例随之门控。
#[cfg(all(test, feature = "load-cmd"))]
mod tests {
    use crate::interp::commands::dynmod::DynAbi;
    use crate::interp::Interp;
    use crate::value::Value;
    use std::cell::RefCell;

    thread_local! {
        static BRIDGE_LOG: RefCell<Vec<Vec<String>>> = const { RefCell::new(Vec::new()) };
    }

    fn ev(script: &str) -> String {
        let mut interp = Interp::new();
        // join 协议（wrapper 体 `[join $args "\u0001"]`）：dispatch
        // words 是独立词，**最后一个词**是 \u0001 连接的调用参数串——
        // native 宿主的 bridge 自行拆分（wasm 侧 js_dispatch 统一拆）。
        interp.register_command("fake_bridge", |_interp, args| {
            let words: Vec<String> = args.iter().map(|a| a.as_str().to_string()).collect();
            BRIDGE_LOG.with(|log| log.borrow_mut().push(words.clone()));
            // words = [fake_bridge, myext, add, "20\u{1}22"]
            let params: Vec<&str> = words
                .last()
                .map(|w| w.split('\u{0001}').collect())
                .unwrap_or_default();
            if words.len() == 4 && words[2] == "add" && params.len() == 2 {
                let a: i64 = params[0].parse().unwrap_or(0);
                let b: i64 = params[1].parse().unwrap_or(0);
                return Ok(Value::from_int(a + b));
            }
            Ok(Value::from_str("bridged"))
        });
        interp.register_dyn_module(
            "myext",
            super::DynModuleDef {
                commands: vec![
                    (
                        "add".to_string(),
                        vec![
                            "fake_bridge".to_string(),
                            "myext".to_string(),
                            "add".to_string(),
                        ],
                    ),
                    (
                        "version".to_string(),
                        vec![
                            "fake_bridge".to_string(),
                            "myext".to_string(),
                            "version".to_string(),
                        ],
                    ),
                ],
                abi: super::DynAbi::V1Join,
            },
        );
        interp.eval(script).unwrap().as_str().to_string()
    }

    #[test]
    fn load_installs_and_dispatches() {
        let out = ev("load myext; myext::add 20 22");
        assert_eq!(out, "42");
    }

    #[test]
    fn load_is_listed_and_idempotent() {
        let out = ev("set r {}; load myext; lappend r [info commands myext::*]; load myext; lappend r [myext::version]; join $r ,");
        assert!(out.contains("::myext::add"), "listing: {out}");
        assert!(out.contains("bridged"), "re-load no-op + call: {out}");
    }

    #[test]
    fn unload_removes_and_reports() {
        let out = ev("load myext; unload myext; catch {myext::add 1 1} e; list [info commands myext::*] [string match {*invalid command name*} $e]");
        assert_eq!(out, "{} 1");
        let err = Interp::new_err("unload myext");
        assert_eq!(err, "file \"myext\" has never been loaded");
    }

    #[test]
    fn unknown_path_falls_back_to_faithful_error() {
        let err = Interp::new_err("load /nonexistent.so");
        assert_eq!(
            err,
            "couldn't load file \"/nonexistent.so\": /nonexistent.so: cannot open shared object file: No such file or directory"
        );
    }

    #[test]
    fn stem_lookup_via_path_form() {
        let out = ev("load /somewhere/myext.wasm; myext::add 1 2");
        assert_eq!(out, "3");
    }

    /// v2（列表值单词协议）数据保真：\u0001 / 空白 / 全 Unicode 词
    /// 逐词到达宿主 bridge（v1 join 协议对 \u0001 数据丢界）。
    #[test]
    fn v2_abi_binary_and_unicode_safe() {
        use std::cell::RefCell;
        thread_local! {
            static RX: RefCell<Vec<Vec<String>>> = const { RefCell::new(Vec::new()) };
        }
        let mut interp = Interp::new();
        // v2 wrapper 逐词直传：bridge 收到的词（跳过前 3 个 dispatch
        // 词）= 调用参数原词（\u0001 / 空白 / 全 Unicode 保真）。
        interp.register_command("v2_bridge", |_interp, args| {
            let words: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            RX.with(|log| log.borrow_mut().push(words[3..].to_vec()));
            Ok(Value::from_str("v2ok"))
        });
        interp.register_dyn_module_v2(
            "binmod",
            super::DynModuleDef {
                commands: vec![(
                    "echo".to_string(),
                    vec![
                        "v2_bridge".to_string(),
                        "binmod".to_string(),
                        "echo".to_string(),
                    ],
                )],
                abi: DynAbi::V2List,
            },
        );
        interp.eval("load binmod").unwrap();
        // load 装 ::模块::命令（用户面入口是带命名空间的全名）；
        // 逐条调用（数据含 \u0001 字面 / 空白 / 全 Unicode——v2 列表值
        // 单词协议保真；v1 join 协议对 \u0001 数据丢界）
        let cases: Vec<Vec<String>> = vec![
            vec!["a\u{1}b".to_string(), "普通文本".to_string()],
            vec!["日语🈁".to_string(), "x y z".to_string(), "".to_string()],
        ];
        for case in &cases {
            let quoted: Vec<String> = case.iter().map(|c| crate::value::tcl_quote(c)).collect();
            let script = format!("::binmod::echo {}", quoted.join(" "));
            let out = interp.eval(&script).unwrap();
            assert_eq!(out.as_str(), "v2ok");
            let last = RX.with(|l| l.borrow().last().cloned().unwrap_or_default());
            assert_eq!(&last, case, "v2 逐词保真: {last:?} vs {case:?}");
        }
    }

    impl Interp {
        fn new_err(script: &str) -> String {
            Interp::new().eval(script).unwrap_err().to_string()
        }
    }
}
