//! P2 组件分解（specs/P2-INTERP-COMPONENTS.md）：`Interp` 单体字段的
//! 组件化载体。
//!
//! 纪律（任务书红线）：
//! - 纯内部结构重构——组件化不改变任何行为（全套件字节面逐字节不变）。
//! - 耦合族保持同组件（勘定报告 §2）；组件内字段直访 = 同成本，
//!   热路径不新增间接。
//! - 组件字段保持 `pub(crate)`：访问面仍是 crate 内直访
//!   `interp.<组件>.<字段>`，不设 getter 墙。
//!
//! 每个组件一个迁出提交，提交内含全门（unit/judge/sweep）。

use super::commands;
use super::tip280;
use super::trace_invoke;
use super::varmap::{self, FxHashedSet, VarMap};
use super::vm_exec;
use crate::interp::varmap::FxHashedMap as HashMap;
use crate::value::Value;
use std::cell::Cell;
use std::rc::Rc;

/// `package` 命令族的注册面（勘定报告批次 A，2026-12-14 自 Interp 迁入）。
/// 六字段一体（同一 `#[cfg(feature = "package")]` 门、同一命令文件
/// 读写面——耦合族清单第 6 条）。
#[cfg(feature = "package")]
pub(crate) struct PackageState {
    /// Package registry: name → version string.
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) packages: HashMap<String, String>,
    /// `package ifneeded` 登记：name → [(version, script,
    /// source_pkgindex)]（**注册序**——`package versions` 按 oracle 语义
    /// 回放注册序，specs/package.allium
    /// PackageIfneededVersionsListsRegistered；第三元 = 注册发生时正在
    /// source 的 pkgIndex（`package files` 的归属凭证，oracle 跨 require
    /// 归属同形）。require 在 provided 未命中时按最高满足版本取脚本执行。
    pub(crate) packages_ifneeded: HashMap<String, Vec<(String, String, Option<String>)>>,
    /// pkgIndex 递归扫描的当前 source 对象（`package ifneeded` 登记时
    /// 捕捉归属——扫描循环置位/清位）。
    pub(crate) pkg_sourcing_pkgindex: Option<String>,
    /// `package prefer`（latest|stable；oracle 默认 stable）。
    pub(crate) package_prefer: String,
    /// `package files` 追踪：name → 装载路径上 source 的文件（pkgIndex
    /// 在前、包主脚本在后——oracle `package files msgcat` 钉形）。
    pub(crate) package_files: HashMap<String, Vec<String>>,
    /// `package unknown ?script?` —— 找不到包时的兜底处理器（init.tcl
    /// 设 `::tcl::tm::UnknownHandler ::tclPkgUnknown`，tm 集成入口）。
    pub(crate) package_unknown_handler: Option<String>,
    /// provide 在册标记（tclPkg.c Package.clientData：SelectPackage 执
    /// 行 ifneeded 脚本前置 versionToProvide，循环依赖检测 + 收束面）。
    pub(crate) package_inprogress: HashMap<String, String>,
}

#[cfg(feature = "package")]
impl Default for PackageState {
    fn default() -> Self {
        Self {
            packages: HashMap::default(),
            packages_ifneeded: HashMap::default(),
            pkg_sourcing_pkgindex: None,
            // TIP #268（tclBasic.c:929，final release 臂）：TCL_PKG_PREFER_LATEST
            // 在席（值无关，getenv 非 NULL 即 latest）→ 新 interp 默认 latest；
            // 缺席 → stable。oracle 在**每个** interp 创建时重读（tclBasic.c
            // TclCreateInterp），子 interp 不继承父的显式设置——本 Default 经
            // Interp::new* 单点为父/子共享构造路径，同律。
            package_prefer: if std::env::var_os("TCL_PKG_PREFER_LATEST").is_some() {
                "latest".to_string()
            } else {
                "stable".to_string()
            },
            package_files: HashMap::default(),
            package_unknown_handler: None,
            package_inprogress: HashMap::default(),
        }
    }
}

/// `zlib stream` 对象面（勘定报告批次 B-1，2026-12-14 自 Interp 迁入）。
/// 流表 + 命名序号一体（耦合族清单第 8 条：名字 = `streamcmd_{seq}`
/// 由同族计数器产出）。
pub(crate) struct ZlibState {
    /// `zlib stream` objects keyed by their instance command name
    /// (`::tcl::zlib::streamcmd_N`); `close` removes both the entry and
    /// the command.  Unconditional: the zlib command family is a
    /// Standard-cat builtin (no feature gating).
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) zlib_streams: HashMap<String, commands::zlib::ZStreamState>,
    /// `zlib stream` creation counter — names run streamcmd_1, _2, ...
    /// (oracle-pinned: the first stream in an interp is streamcmd_1).
    pub(crate) zlib_stream_seq: u64,
}

impl Default for ZlibState {
    fn default() -> Self {
        Self {
            zlib_streams: HashMap::default(),
            zlib_stream_seq: 0,
        }
    }
}

/// 宿主服务接缝面（勘定报告批次 B-2，2026-12-14 自 Interp 迁入）。
/// 八字段一体（耦合族清单第 7 条）：数据面 fs（`host_fs`）、控制台
/// （`console`）、HTTP（`http`）、进程执行（`exec`）、文件 fd 源
/// （`fd_fs`）、作业表（`jobs`）、时钟（`clock`）、宿主实例号
/// （`host_instance_id`）。子解释器经 `inherit_from` 整体共享
/// console/clock 的 `Rc`——组件化后共享语义逐字不变。
pub(crate) struct HostServices {
    /// 文件系统数据面服务（HostFs）：file/open/source/glob/cd/pwd 的
    /// std::fs 直连点经此路由（§10quinter——通道协议面留原生，数据面
    /// 走宿主）。默认 NativeFs（std::fs，行为与路由前逐字一致）；
    /// wasm 宿主经 set_host_fs 注入 JS 实现。
    #[cfg(feature = "std")]
    pub(crate) host_fs: Rc<dyn crate::host::HostFs>,
    /// 宿主控制台服务：无 `io` 特性构建里 `puts` 的 stdout/stderr 落点
    /// （原生 stdio，或 wasm 宿主注入的 JS 实现）。
    /// `Rc`: a child interpreter shares its parent's (a child with the
    /// default one dropped every `puts`).
    pub(crate) console: Rc<dyn crate::host::HostConsole>,
    /// True once a host explicitly injected a console via `set_console`.
    /// On native builds with the full `io` channel stack, `puts` normally
    /// writes the native stdout channel; an injected console (embedding host,
    /// world runtime) takes precedence for stdout/stderr so output routing is
    /// observable and isolatable. Default NativeConsole keeps the interpreter's
    /// historical channel-stack behavior (judge parity).
    pub(crate) console_override: bool,
    /// 网络服务实例（HostNet，与 HostFs 同生命周期；子解释器共享）。
    pub(crate) net: Rc<dyn crate::host::HostNet>,
    /// 宿主 HTTP 服务：`http::*` 词表层的 native 落点（缺省
    /// [`crate::host::NullHttp`]——请求即报"网络服务不可用"；rtcl-cli 的
    /// `net` feature 注入 reqwest 实现；wasm 走 JS 桥，不经此处）。
    pub(crate) http: Rc<dyn crate::host::HostHttp>,
    /// 进程执行服务（wasm 外部命令）：`None` → 该宿主不提供 exec。
    pub(crate) exec: Option<Box<dyn crate::host::HostExec>>,
    /// 宿主文件 fd 源（[`crate::host::HostFdFs`]）：exec 重定向把路径
    /// 变成 `HostFd` 放进子进程 fd 表（`None` → 该宿主不提供文件 fd）。
    /// 与 `host_fs`（数据面通道服务）是平行的兄弟接缝，见 host.rs。
    pub(crate) fd_fs: Option<Box<dyn crate::host::HostFdFs>>,
    /// 宿主作业表（`exec &` / `job *`）；`None` → 不支持后台作业。
    pub(crate) jobs: Option<Box<dyn crate::host::HostJobs>>,
    /// 时钟服务：`after`/`vwait`/`time` 的 now/sleep 落点
    /// （原生 `Instant`，或 wasm 宿主注入的 JS 实现）。
    /// `Rc`: a child interpreter shares its parent's (a child with the
    /// native one trapped on every `after`/`vwait`/`time` on a host that
    /// has no native clock — wasm).
    #[cfg(feature = "std")]
    pub(crate) clock: Rc<dyn crate::host::HostClock>,
    /// Which host instance this interpreter is, in the tables its host
    /// keeps *outside* it (the wasm JS callback buckets).  Only the host
    /// sets it; no script can — a dispatch bridge looks the bucket up by
    /// this, never by an argument the script passed.
    pub(crate) host_instance_id: u64,
}

impl Default for HostServices {
    fn default() -> Self {
        Self {
            #[cfg(feature = "std")]
            host_fs: Rc::new(crate::host::NativeFs::new()),
            console: {
                #[cfg(feature = "std")]
                let c: Rc<dyn crate::host::HostConsole> = Rc::new(crate::host::NativeConsole);
                #[cfg(not(feature = "std"))]
                let c: Rc<dyn crate::host::HostConsole> = Rc::new(crate::host::NullConsole);
                c
            },
            console_override: false,
            net: {
                #[cfg(all(feature = "std", feature = "net"))]
                {
                    Rc::new(crate::host::NativeNet) as Rc<dyn crate::host::HostNet>
                }
                #[cfg(not(all(feature = "std", feature = "net")))]
                {
                    Rc::new(crate::host::NullNet)
                }
            },
            http: Rc::new(crate::host::NullHttp),
            exec: None,
            fd_fs: None,
            jobs: None,
            #[cfg(feature = "std")]
            clock: Rc::new(crate::host::NativeClock),
            // No instance: a value no host hands out.
            host_instance_id: u64::MAX,
        }
    }
}

/// 编译缓存面（勘定报告批次 C，2026-12-14 自 Interp 迁入）。
/// 十三字段一体（耦合族清单第 1 条）：AST/字节码缓存 + 五个字节
/// 预算 + 常量池 + 循环体 memo + F3 重编译 memo + lambda 缓存 +
/// expr 校验 memo + `variable` 链接解析 memo——清理与预算必须同族
/// 同步（`clear_compile_caches` 单点），缓存键共享 `Rc<str>` 源分配。
pub(crate) struct CompileCache {
    /// `variable`-link resolution memo: current namespace → declared name →
    /// (canonical variable key, parent-namespace part).  The resolution is
    /// a pure string function of (ns, name) — a hot loop's `variable acc;`
    /// re-ran `qualify`/`normalise`/`parent_of` (three allocations) on
    /// every call, ~25% of an OO method-call benchmark whose bodies carry
    /// the link prefix.  The LIVE checks around it (parent exists, the
    /// owning namespace's variable-set insert, the per-frame upvar link)
    /// stay per-call.  No invalidation is needed; bounded like the other
    /// caches (wasm32 is a target).
    // perf-lint:expect(PERF001, reason = "content-keyed cache with bounded eviction — interning keys into a non-evicting arena is an anti-pattern")
    // perf-lint:expect(PERF001, reason = "content-keyed cache with bounded eviction — interning keys into a non-evicting arena is an anti-pattern")
    pub(crate) var_link_cache: VarMap<VarMap<(perf_guard::SymId, perf_guard::SymId)>>,
    /// Parse-tree cache: script text → AST (with the source text the
    /// commands' spans point into; the key `Rc<str>` shares the unit's
    /// source allocation).  Parsing is a pure function of the text
    /// (substitution happens after parse), so a cached tree is
    /// interchangeable with a fresh parse; bodies re-evaluated per
    /// call/iteration (procs, loops) skip re-tokenization.  Entries are
    /// bounded (see `eval`) — wasm32 is a target.
    // perf-lint:expect(PERF001, reason = "namespace identity on per-command paths — 阶段 4 NameId 迁移候选")
    // perf-lint:expect(PERF004, reason = "pool pop/push moves an 8B pointer, not the ~168B frame/state — deliberate Box (clippy vec_box whitelisted)")
    pub(crate) parse_cache: HashMap<Rc<str>, Rc<rtcl_parser::ScriptUnit>>,
    /// Compiled-form cache: script text → bytecode (keyed by the same
    /// shared source allocation as the parse cache).  Compiled
    /// once per cached text; the executor reproduces the tree-walk's
    /// frames exactly (see `vm_exec`), so a cached unit running op-by-op
    /// is interchangeable with the AST walk.  Bound and cleared together
    /// with the parse cache (see `eval`).
    // perf-lint:expect(PERF001, reason = "namespace identity on per-command paths — 阶段 4 NameId 迁移候选")
    // perf-lint:expect(PERF004, reason = "pool pop/push moves an 8B pointer, not the ~168B frame/state — deliberate Box (clippy vec_box whitelisted)")
    pub(crate) bytecode_cache: varmap::FxHashedMap<Rc<str>, Rc<rtcl_parser::ByteCode>>,
    /// Approximate byte budgets for the compile caches (embedding
    /// high-water guard): source/AST, bytecode, materialised literal
    /// values, lambda bodies and expression-verdict entries.
    pub(crate) parse_cache_bytes: usize,
    pub(crate) bytecode_cache_bytes: usize,
    pub(crate) const_pool_bytes: usize,
    pub(crate) lambda_code_cache_bytes: usize,
    pub(crate) expr_check_cache_bytes: usize,
    /// Loop-body memo: recent body `Value`s handed to
    /// [`Interp::eval_body_value`] plus their compiled forms — a pointer
    /// compare replaces `eval`'s two full-text cache hashes on every hit
    /// (while/for/foreach bodies, `time` scripts).  32 slots, not one
    /// (D3 F6：三层以上嵌套循环的驻留集不再互相挤出): `for` alternates
    /// body and next scripts every iteration, and each nesting level
    /// keeps its own body/next resident (tclsh instead compiles loop
    /// bodies inline into the surrounding bytecode and pays nothing per
    /// iteration).  Eviction never tree-falls (F3/F5 invariant): the
    /// miss path recompiles through `eval`'s cache gates.
    pub(crate) body_memo: std::collections::VecDeque<(Value, Rc<rtcl_parser::ByteCode>)>,
    /// F3：epoch 失配体的重编译 memo（键 = 失配单元的 `Rc` 身份——
    /// stale 副本被条目钉住所以键不悬垂；体重定义后旧键随 FIFO 有界
    /// 驻留，上限 [`crate::interp::vm_exec`] 侧 `STALE_RECOMPILE_MAX`）。
    /// 值 = 当前世代的重编译产物（epoch 戳对齐消费门，跨代即废）。
    pub(crate) stale_recompiles:
        std::collections::VecDeque<(Rc<rtcl_parser::ByteCode>, Rc<rtcl_parser::ByteCode>)>,
    /// Compiled lambda bodies keyed by the apply term string — the term
    /// IS the lambda's identity, so params/body/bytecode are pure
    /// functions of it (tclsh caches the compiled form on the lambda
    /// obj).  Bounded like the parse cache (wasm32 is a target).
    // perf-lint:expect(PERF006, reason = "content-keyed cache with bounded eviction — interning keys into a non-evicting arena is an anti-pattern")
    // perf-lint:expect(PERF004, reason = "pool pop/push moves an 8B pointer, not the ~168B frame/state — deliberate Box (clippy vec_box whitelisted)")
    pub(crate) lambda_code_cache: HashMap<String, Rc<rtcl_parser::ByteCode>>,
    /// Literal value pool: compiled unit (by `Rc` allocation address) →
    /// its constants as ready `Value`s.  `PushConst` then pushes an
    /// Rc bump instead of re-materialising the literal string on every
    /// execution (tclsh keeps literal objects in a table exactly like
    /// this).  The entry keeps the `Rc<ByteCode>` alive, so the address
    /// is unique and stable for the entry's lifetime; bounded with
    /// clear-on-overflow (wasm32 is a target).  A miss simply falls back
    /// to `Value::from_str` — correctness never depends on residency.
    pub(crate) const_pool: HashMap<usize, super::ConstPoolEntry>,
    /// `check_expr` verdict memo: expr text → `Err(msg)` on syntax error,
    /// `Ok(())` when clean (see `types::expr::eval_expr`).  Pure function
    /// of the text; loop conditions re-check every iteration.
    // perf-lint:expect(PERF006, reason = "content-keyed cache with bounded eviction — interning arbitrary script-text keys into a non-evicting arena is an anti-pattern")
    pub(crate) expr_check_cache: varmap::FxHashedMap<String, Result<(), String>>,
    /// M3 shadow-fold probe memo: `(tier1_epoch, current namespace)` →
    /// leaf names currently shadowed.  Every shadowing-table mutation
    /// bumps `tier1_epoch` (single-source invalidation contract), so an
    /// epoch-keyed entry is pure; bounded small FIFO.  Compiling a proc
    /// used to rescan the whole command table on every definition.
    pub(crate) shadow_fold_cache: std::cell::RefCell<Vec<(u64, Option<String>, Vec<String>)>>,
}

impl Default for CompileCache {
    fn default() -> Self {
        Self {
            var_link_cache: VarMap::default(),
            parse_cache: HashMap::default(),
            bytecode_cache: varmap::FxHashedMap::default(),
            parse_cache_bytes: 0,
            bytecode_cache_bytes: 0,
            const_pool_bytes: 0,
            lambda_code_cache_bytes: 0,
            expr_check_cache_bytes: 0,
            body_memo: std::collections::VecDeque::new(),
            stale_recompiles: std::collections::VecDeque::new(),
            lambda_code_cache: HashMap::default(),
            const_pool: HashMap::default(),
            expr_check_cache: varmap::FxHashedMap::default(),
            shadow_fold_cache: std::cell::RefCell::new(Vec::new()),
        }
    }
}

/// 递归深度、原生栈量规与步数预算面（勘定报告批次 D，2026-12-14 自 Interp 迁入）。
/// 九字段一体（耦合族清单第 2 条）：`call_depth` / `max_call_depth` /
/// `nest_depth` / `gauge_base` / `gauge_tls_addr` / `gauge_budget` /
/// `no_limit_dbg` / `steps` / `max_steps`。子解释器经 `inherit_from`
/// 共享 `steps` 的 `Rc` 与预算上限。
pub(crate) struct LimitState {
    /// Call stack depth (for recursion limit).
    pub(crate) call_depth: usize,
    /// Maximum call depth.
    pub(crate) max_call_depth: usize,
    /// Script-driven re-entry that nests native frames *without* a proc
    /// call: an `unknown`-handler re-dispatch (namespace or ensemble), an
    /// alias chain, a trace callback's evaluation.
    pub(crate) nest_depth: usize,
    /// 原生栈量规基址（ARCH-DEPTH-ACCOUNTING §4）：Interp::new 时记录
    /// 构造点栈地址；各重入面入口取当前栈地址，消耗 = 基址 − 当前。
    pub(crate) gauge_base: Cell<usize>,
    /// 量规锚定线程哨兵地址（review M2）：构造线程的 TLS 哨兵地址；
    /// stack_guard 检测异哨兵（异线程）即以当前栈位重锚。
    pub(crate) gauge_tls_addr: Cell<usize>,
    /// 量规字节预算（宿主可设）：默认 1MB（未知线程安全值）。
    pub(crate) gauge_budget: usize,
    /// 测量桩（临时，架构分析批）：RTCL_NO_LIMITS 置位时三处层数门全部失效。
    pub(crate) no_limit_dbg: bool,
    /// Eval step budget (A1): commands dispatched since last arm; shared via
    /// `Rc` across parent/child interpreters.
    pub(crate) steps: Rc<Cell<u64>>,
    /// `None` = unlimited (default); `Some(n)` = trip past n steps with
    /// `ErrorCode::Timeout`.
    pub(crate) max_steps: Option<u64>,
}

impl LimitState {
    pub(crate) fn new(max_call_depth: usize) -> Self {
        Self {
            call_depth: 0,
            max_call_depth,
            nest_depth: 0,
            gauge_base: Cell::new(super::stack_ptr()),
            gauge_tls_addr: Cell::new(super::tls_sentinel_addr()),
            gauge_budget: if cfg!(target_arch = "wasm32") {
                // wasm32 shadow stack is 576KiB (-zstack-size in
                // .cargo/config.toml); keep a departure margin for frames
                // added after the last probe.
                448 * 1024
            } else {
                1024 * 1024
            },
            no_limit_dbg: std::env::var_os("RTCL_NO_LIMITS").is_some(),
            steps: Rc::new(Cell::new(0)),
            max_steps: None,
        }
    }
}

/// 子解释器面（勘定报告批次 E，2026-12-14 自 Interp 迁入）。
/// 八字段一体（耦合族清单第 3 条）：`interp` 命令族的子表、隐藏
/// 命令、safe 旗、跨解释器别名、父指针、别名 token 映射、路径名
/// 映射、默认名单调计数器——生命周期/树形关系一体维护。
pub(crate) struct ChildInterpState {
    /// Child interpreter table for `interp` command, keyed by the
    /// interpreter's name.  `None` while the interpreter is
    /// being evaluated (`interp eval` takes it out so that it and its
    /// parent are two separate values; the evaluating frame owns it) —
    /// the name still exists meanwhile.
    #[cfg(feature = "std")]
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) child_interps: HashMap<String, Option<Box<super::Interp>>>,
    /// Commands `interp hide` took away.  Hidden means gone from every
    /// table an invocation resolves through — a script in this
    /// interpreter gets `invalid command name` — until `interp expose`
    /// puts them back; only the master's `interp invokehidden` reaches
    /// them meanwhile.  (the oracle `interp hide` set is another thing:
    /// a listing filter for host bridges, invokable as ever.)
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) hidden_cmds: HashMap<String, commands::interp_cmd::HiddenCmd>,
    /// `interp create -safe`: the commands that could reach outside
    /// this interpreter are hidden.
    pub(crate) is_safe: bool,
    /// Aliases whose words run in another interpreter (`interp alias
    /// this name {} target …`): the command name and where the words run.
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) cross_aliases: HashMap<String, commands::interp_cmd::CrossAlias>,
    /// The interpreter whose table this one is in — null for the one no
    /// other holds.  A child lives inside its parent, so the pointer is
    /// good for as long as this interpreter is.
    #[cfg(feature = "std")]
    pub(crate) owner: *mut super::Interp,
    /// An alias renamed in this interpreter: the name it was made under
    /// (which still names it, tclsh's alias token) → the key it is under.
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) alias_tokens: HashMap<String, String>,
    /// The command of each child interpreter, by the name it goes by —
    /// it follows a `rename` — to the interpreter's name in the table.
    #[cfg(feature = "std")]
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) interp_path_names: HashMap<String, String>,
    /// X11/N7.1（tclInterp.c 律，2026-12-07）：子解释器默认名的
    /// **单调计数器**——`interp delete` 释放的名不复用（oracle：
    /// create → delete → create = interp0、interp1），原形取首个
    /// 空闲名造成路径复用（旧 interp0 命令劫持）。Cell（默认名
    /// 闭包走 &Interp）。
    pub(crate) interp_name_counter: Cell<u64>,
    /// 删除标记（oracle `Interp.flags & DELETED` 律，γ2 批 2026-12-15）：
    /// `interp delete` 即置（**整棵子树**递归——删父删全树）。在飞
    /// 解释器的 Box 由 preserve/restore 护栏续命，本标记 = 逻辑亡；
    /// 别名回程/interp eval 回程见标即断
    /// （"attempt to call eval in deleted interpreter"，EC TCL IDELETE）。
    pub(crate) deleted: bool,
    /// 删除后"下一命令再查"武装位（oracle TEBC 的 checkInterp 非局部
    /// 返回再武装律，γ2 批）：别名回程/interp eval 回程落在已删 interp
    /// 时置位；**下一条命令分派**见位即断 IDELETE——脚本恰以该命令收尾
    /// 则不查（interp-16.0 的 `kill` 收尾 = 0 {} 与 18.7 的
    /// `delme; dosomething` = 断，同链分岔）。
    pub(crate) deleted_check_armed: bool,
}

impl Default for ChildInterpState {
    fn default() -> Self {
        Self {
            #[cfg(feature = "std")]
            child_interps: HashMap::default(),
            hidden_cmds: HashMap::default(),
            is_safe: false,
            cross_aliases: HashMap::default(),
            #[cfg(feature = "std")]
            owner: std::ptr::null_mut(),
            alias_tokens: HashMap::default(),
            #[cfg(feature = "std")]
            interp_path_names: HashMap::default(),
            interp_name_counter: Cell::new(0),
            deleted: false,
            deleted_check_armed: false,
        }
    }
}

/// `interp limit` 资源限制（oracle tclInterp.c 的 `Interp.limit` 律，
/// γ2 批 2026-12-15）：命令数限制 + 墙钟时限，各带 granularity ticker
/// 与回调脚本（回调**归设置方 interp 所有**——`iPtr->limit.callbacks`
/// 键 = (target, type)，脚本在设置方全局语境求值）。
pub(crate) struct InterpResourceLimits {
    /// 活跃位：bit0 = commands、bit1 = time（TCL_LIMIT_COMMANDS/TIME）。
    pub active: u8,
    /// 粘滞超位（`Tcl_LimitExceeded`）：vwait 事件环读它报
    /// "limit exceeded"；handler 修好即清位。
    pub exceeded: u8,
    /// granularityTicker——两 limit **共享**一个（oracle Tcl_LimitReady
    /// 只在 active 时自增一次）。
    pub ticker: u64,
    /// 命令数上限（`limit.cmdCount`）；None = 未启用。
    pub cmd_value: Option<u64>,
    /// 命令 limit 检查间隔（缺省 1）。
    pub cmd_granularity: u64,
    /// (owner, script)——命令 limit 回调；owner 指针按既有指针纪律，
    /// 运行前经树查活。
    pub cmd_handlers: Vec<(*mut super::Interp, String)>,
    /// 时限绝对时刻（epoch 毫秒域，`clock milliseconds` 同源；
    /// oracle 内部 µs 域对读回等效）。启用与否看 `active` bit1。
    pub time_moment_ms: u64,
    /// 时间 limit 检查间隔（缺省 10）。
    pub time_granularity: u64,
    /// (owner, script)——时间 limit 回调。
    pub time_handlers: Vec<(*mut super::Interp, String)>,
}

impl Default for InterpResourceLimits {
    fn default() -> Self {
        Self {
            active: 0,
            exceeded: 0,
            ticker: 0,
            cmd_value: None,
            cmd_granularity: 1,
            cmd_handlers: Vec::new(),
            time_moment_ms: 0,
            time_granularity: 10,
            time_handlers: Vec::new(),
        }
    }
}

/// 协程面（勘定报告批次 F，2026-12-14 自 Interp 迁入）。
/// 四字段一体（耦合族清单第 4 条）：在册协程表（`coroutines`）、
/// 运行中协程上下文（`coro_ctx`）、挂起展开链（`coro_chain`）、
/// 挂起展开的 CmdFrame 停放位（`coro_suspend_park`）——suspend/
/// resume 一体搬运。
pub(crate) struct CoroState {
    /// Live coroutines (`coroutine name cmd` → record).  A suspended
    /// record owns the coroutine's frames and the frozen bytecode-level
    /// chain (innermost last); a running record is empty (state lives in
    /// the `coro_ctx`).
    pub(crate) coroutines: VarMap<crate::interp::commands::coro::Coroutine>,
    /// Context of the coroutine currently RUNNING on this interpreter:
    /// its record key, the frames-base at entry (frames above belong to
    /// the coroutine) and the pending suspend value.
    pub(crate) coro_ctx: Option<crate::interp::commands::coro::CoroCtx>,
    /// Suspend chain: bytecode levels that unwound on
    /// [`crate::error::Error::Suspend`] freeze their executor state here,
    /// innermost first; the collector moves it into the coroutine record.
    pub(crate) coro_chain: Vec<(Rc<rtcl_parser::ByteCode>, vm_exec::SuspendedState)>,
    /// 协程挂起展开中的 CmdFrame 停放位（oo-22.3-6/X15）。cmd_yield/
    /// cmd_yieldto 置位后，suspend 错误沿协程自身栈展开，各边界
    /// （call_proc/catch/uplevel…）的 pop_cmd_frame 把弹出的帧改道
    /// 入此栈（它们全部属于协程帧链——tclsh 的 CmdFrame 随 ExecEnv
    /// 冻结同构）；collect_suspend 取走随记录冻结，resume 回放时压回
    /// cmd_frames。None = 非挂起展开（pop 照常丢弃）。
    pub(crate) coro_suspend_park: Option<Vec<tip280::CmdFrame>>,
    /// 帧归属信号（coro-suspend 批）：call_proc 在执行体单元前置真，
    /// `exec_bytecode_with` 取用（fresh 态 owns_frame 消费位）。eval/
    /// 条件/循环体单元不置位（无帧归属——frameless 单元的完成不弹
    /// 帧）。mem::take 消费——信号永不跨单元泄漏。
    pub(crate) unit_frame_pending: bool,
    /// C 栈忙深度（coro-suspend 批，tclsh 的非 yieldable 语境律）：
    /// 无法提供挂起续体的 Rust 回调语境（lsort -command 比较器等）
    /// 入场 +1 出场 -1；`yield`/`yieldto` 在深度 >0 时报
    /// `cannot yield: C stack busy`（coroutine-7.4——挂起穿越会让
    /// 宿主命令的迭代状态丢失，tclsh 同律禁 yield）。
    pub(crate) c_stack_busy: u32,
    /// Rust 循环续体（coro-suspend 批）：while/for/foreach/lmap **分派
    /// 形**的迭代状态在体/条件挂起时保存于此，`Error::Suspend` 冻结时
    /// 随最内层字节码状态冻结（pc 退回分派 op——resume 重入该 op，
    /// 命令入口取用续体继续循环，不再从头重跑）。tmclsh 的 NRE 律对
    /// 应物：体单元级别的冻结 + Rust 循环位置显式记录。None = 无在飞
    /// 分派循环挂起。
    pub(crate) rust_resume: Option<super::commands::coro::RustLoopResume>,
}

impl Default for CoroState {
    fn default() -> Self {
        Self {
            coroutines: VarMap::default(),
            coro_ctx: None,
            coro_chain: Vec::new(),
            coro_suspend_park: None,
            unit_frame_pending: false,
            rust_resume: None,
            c_stack_busy: 0,
        }
    }
}

/// trace 面（勘定报告批次 G，2026-12-14 自 Interp 迁入）。
/// 七字段一体（耦合族清单第 5 条）：变量 trace 宿主计数（快径守卫
/// 真源）+ 重入守卫 + 命令/执行 trace 注册表 + ID 计数器 + 元素
/// 别名 name1 覆盖 + xtrace 回调脚本——注册/摘除/在册判定同族。
pub(crate) struct TraceState {
    /// 持有 trace 集（`Var.traces: Option<Box<TraceSet>>` 在席）的宿主
    /// Var 数——「任意变量 trace 在册」的 O(1) 真源（D1 步骤 4）。
    /// 计数形与旧字符串表的「键 linger」守卫语义逐字同：注册建集 +1；
    /// `trace remove` 只摘记录（空集**留存**——lingering 键形，基线钉
    /// 形：摘净后 upvar-8.7 仍拦）；宿主整体消亡时 −1。
    pub(crate) n_trace_hosts: usize,
    /// Currently-firing trace targets (tclsh's VAR_TRACE_ACTIVE, D-36):
    /// a fire on an active target is skipped, so a callback reading/
    /// writing its own traced variable cannot recurse.
    pub(crate) trace_guards: trace_invoke::TraceGuards,
    /// `trace add command` registrations (stored; rename/delete traces).
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) cmd_traces: HashMap<String, Vec<(Vec<String>, String, String)>>,
    /// `trace add execution` registrations (stored; enter/leave/step traces).
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) exec_traces: HashMap<String, Vec<super::ExecTrace>>,
    /// Identity counter for `ExecTrace` records.
    pub(crate) exec_trace_ids: u64,
    /// X7（upvar-5.4-5.6/N6.1 域）：元素别名访问的 trace **name1 覆盖**
    /// ——链接写/读/unset 的重入/换道面在入径时置位（= 调用词
    /// `x1`），fire_traces 取用即清（take-on-use）。
    pub(crate) trace_name1: Option<String>,
    /// Execution trace callback script (xtrace). Empty = disabled.
    pub(crate) xtrace_callback: String,
}

impl Default for TraceState {
    fn default() -> Self {
        Self {
            n_trace_hosts: 0,
            trace_guards: trace_invoke::TraceGuards::default(),
            cmd_traces: HashMap::default(),
            exec_traces: HashMap::default(),
            exec_trace_ids: 0,
            trace_name1: None,
            xtrace_callback: String::new(),
        }
    }
}

/// 命名空间生命周期面（勘定报告批次 H，2026-12-14 自 Interp 迁入）。
/// 十三字段一体（耦合族清单第 9 条 = ns 平行四向量 + 表/拆除窗口）：
/// ns 表（`namespaces`）、创建序（`ns_order`）、两阶段拆除
/// （`ns_dying`）、自删复活窗口（`ns_resurrect_cmds`/
/// `ns_zombie_children`）、per-ns unknown/path（`ns_unknown`/
/// `ns_command_path`）、存活窗口（`ns_eval_keep`/
/// `ns_eval_keep_rebuild`）与 ns-eval 帧栈四平行向量
/// （`ns_level0`/`ns_stack`/`ns_frame_ids`/`ns_call_text`——严格
/// 同长同进退）。
///
/// 注意：`current_namespace`/`ns_root` 两个 SymId 热路径字段留置
/// Interp 直挂（勘定报告 §1.2，205/9 处访问零间接红线）。
pub(crate) struct NsState {
    /// Known namespaces ("::" always present).
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) namespaces: varmap::FxHashedMap<String, commands::namespace::NamespaceInfo>,
    /// Namespace creation order (`namespace children` replay).
    pub(crate) ns_order: Vec<String>,
    /// Namespaces in the visibility-removal phase of a two-phase teardown
    /// (`namespace delete`, tclsh NS_DYING): `namespace exists`/require_ns
    /// report them gone, but the entity stays in `namespaces` until
    /// the var/command delete traces have all fired — resolution walks the
    /// parent's child table without a flag check (TclGetNamespaceForQualName),
    /// so vars/commands of a dying tree stay reachable from trace callbacks.
    pub(crate) ns_dying: FxHashedSet<String>,
    /// Namespaces whose `namespace delete` was issued while active call
    /// frames/scopes still referenced them (NS_DYING deferral): torn down
    /// once the last active scope exits.
    pub(crate) ns_deferred_delete: Vec<String>,
    /// Deferred deletes that were initiated from INSIDE the tree (Tcl
    /// NS_DYING/inside semantics: procs disappear before delete traces).
    pub(crate) ns_deferred_inside: FxHashedSet<String>,
    /// While a deferred inside-delete is being replayed at scope exit, the
    /// current namespace no longer points at it; force the inside branch
    /// for this qualified name.
    pub(crate) ns_force_inside_name: Option<String>,
    /// Reentrancy guard for deferred teardown (delete traces execute Tcl).
    pub(crate) ns_delete_busy: bool,
    /// Force immediate teardown even with an active scope (self-delete
    /// resurrection path: acts as the original inside-delete teardown).
    pub(crate) ns_force_teardown: bool,
    /// Namespace incarnation epochs: each `namespace delete` bumps every
    /// deleted name so suspended/active frames from the old incarnation
    /// can detect that their namespace is gone (Tcl's NS_DYING pointer
    /// identity, keyed by qualified name here).
    pub(crate) ns_epochs: HashMap<String, u64>,
    /// Epoch recorded for each live `namespace eval`/define scope frame
    /// id (`ns_frame_ids`), used by the current-namespace dying test.
    pub(crate) ns_frame_epochs: HashMap<u64, u64>,
    /// 自删语境（`namespace delete [namespace current]` 后、eval 体尚
    /// 未退出）的**可复活命令名**（ns 全名 → 体帧窗口开始时在该 ns 的
    /// 命令全名集）：窗口内同名重建任一名单上的命令即复活整个 ns
    /// （tclsh 基本语义：basic-15.3）。
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) ns_resurrect_cmds: HashMap<String, FxHashedSet<String>>,
    /// D-2 residual (oracle pins 2026-11-29): namespaces REBUILT under a
    /// self-deleted (zombie) namespace during its eval body.
    pub(crate) ns_zombie_children: Vec<(String, String)>,
    /// Per-namespace `namespace unknown` handler scripts (raw, as given).
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) ns_unknown: HashMap<String, String>,
    /// Per-namespace `namespace path` command-resolution lists.
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) ns_command_path: HashMap<String, Vec<String>>,
    /// Namespace variables kept alive past `namespace delete` because a
    /// live variable link still references them; dropped when the
    /// declaring `namespace eval` exits.
    pub(crate) ns_eval_keep: Vec<String>,
    /// C1 存活窗口（2026-12-06）：同前缀 ns-eval **重建体**入口自
    /// ns_eval_keep 移交的（键, 值快照）。
    pub(crate) ns_eval_keep_rebuild: Vec<(String, Value)>,
    /// `info level 0` inside `namespace eval`: the ns-eval command's
    /// source text, one entry per live `namespace eval` (tclsh's
    /// namespace-eval varFrame is visible to `info level 0`).
    pub(crate) ns_level0: Vec<String>,
    /// The qualified namespace of each live `namespace eval`, parallel to
    /// ns_level0 — uplevel's scope chain needs the target's
    /// namespace, not just its level-0 text.
    pub(crate) ns_stack: Vec<String>,
    /// TIP #280 unique frame identities parallel to ns_stack.
    pub(crate) ns_frame_ids: Vec<u64>,
    /// 每个活动 `namespace eval` 的调用词重建文本（CALL 条目载荷；
    /// 与 ns_stack 平行），不是 ns_level0 的源文本。
    pub(crate) ns_call_text: Vec<String>,
}

impl Default for NsState {
    fn default() -> Self {
        Self {
            namespaces: {
                let mut ns = varmap::FxHashedMap::default();
                ns.insert(
                    "::".to_string(),
                    commands::namespace::NamespaceInfo::default(),
                );
                ns
            },
            ns_order: vec!["::".to_string()],
            ns_dying: FxHashedSet::default(),
            ns_deferred_delete: Vec::new(),
            ns_deferred_inside: FxHashedSet::default(),
            ns_force_inside_name: None,
            ns_delete_busy: false,
            ns_force_teardown: false,
            ns_epochs: HashMap::default(),
            ns_frame_epochs: HashMap::default(),
            ns_resurrect_cmds: HashMap::default(),
            ns_zombie_children: Vec::new(),
            ns_unknown: HashMap::default(),
            ns_command_path: HashMap::default(),
            ns_eval_keep: Vec::new(),
            ns_eval_keep_rebuild: Vec::new(),
            ns_level0: Vec::new(),
            ns_stack: Vec::new(),
            ns_frame_ids: Vec::new(),
            ns_call_text: Vec::new(),
        }
    }
}
