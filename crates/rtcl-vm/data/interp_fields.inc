interp_fields! {
    /// D1 步骤 1（specs/ARCH-DESIGN-20261126.md D1）：全局变量表
    /// arena——`globals` 平表 + `phantom_globals` + `array_globals`
    /// （连带全局域 `elem_counts`）三合一的权威存储（步骤 1-4 的镜像
    /// 与 debug 对拍于步骤 5 退役——单一权威）。读写经 vars.rs 的
    /// global_* 咽喉；每命名空间一张的拆分随步骤 2/3。
    pub(crate) var_arena: vararena::VarArena = vararena::VarArena::new(),
    /// 顶层 slot 单元执行中（Some = 激活；exec_bytecode 进出管理）。
    pub(crate) top_slots: Option<TopSlots> = None,
    /// True while the :: table's ARRAY entries hold ONLY the startup
    /// arrays (`env`, `tcl_platform`): the per-op array guards in get_var/
    /// set_var/read_var then skip their `contains` probe entirely —
    /// the startup arrays make the guard permanently hot, and the
    /// probe was ~10% of var-heavy loops (dloop/oo profiles).  Every
    /// mutation site maintains the flag (inserts of any other name
    /// clear it; removals recompute — both are cold paths).
    pub(crate) arrays_env_only: bool = true,
    /// env 管理 detach 位（env-5.2）：本 interp `unset env`（整 Var 删
    /// 除）后，C 级 trace 随 Var 消亡——env 读/写不再镜像进程环境，
    /// 数组面回归普通数组语义（直至 interp 结束）。
    #[cfg(feature = "env")]
    pub(crate) env_detached: bool = false,
    /// `array default` values (TIP 508, tclsh 9.1): keyed by the same
    /// stamp key as the array-search state (`G:name` / `F<idx>:name`).
    /// Consulted on element-miss reads (the default is NOT materialized:
    /// `info exists` stays 0, `array size` uncounted) and cleared at
    /// array removal (`loc_remove_array`) and frame death.
    pub(crate) array_defaults: VarMap<Value> = VarMap::default(),
    /// `const`-marked variables at the global level (tclsh 9.1's
    /// VAR_CONSTANT).  Frame-scoped marks ride [`CallFrame::consts`].
    pub(crate) const_globals: Vec<String> = Vec::new(),
    /// Procedure call frames (empty at global level).  Boxed: a `CallFrame`
    /// is ~264 bytes and pool-pop/frame-push/frame-pop/pool-push moved the
    /// whole struct four times per call (a memcpy each — the fib profile's
    /// memmove bucket); boxing makes those moves 8-byte pointer copies while
    /// the box itself rides the pool.
    // Deliberate Box: see above — frame moves must stay pointer copies
    // (the pool rides them per call); clippy's size heuristic disagrees.
    #[allow(clippy::vec_box)]
    // perf-lint:expect(PERF004, reason = "pool pop/push moves an 8B pointer, not the ~168B frame/state — deliberate Box (clippy vec_box whitelisted)")
    pub(crate) frames: Vec<Box<CallFrame>> = Vec::new(),
    /// Recycled call frames: proc return pushes its (emptied) frame here
    /// and the next call pops it, keeping the locals-map allocation and
    /// its capacity across calls (tclsh keeps one frame arena per
    /// interpreter; recursion depth bounds the pool naturally).
    // Deliberate Box: same as `frames` — the recycled frame must not be
    // memcpy'd on pool pop/push.
    #[allow(clippy::vec_box)]
    // perf-lint:expect(PERF004, reason = "pool pop/push moves an 8B pointer, not the ~168B frame/state — deliberate Box (clippy vec_box whitelisted)")
    pub(crate) frame_pool: Vec<Box<CallFrame>> = Vec::new(),
    /// Recycled bytecode-executor states (vm_exec): every exec_bytecode
    /// call borrows one and returns it emptied, so proc calls pay no
    /// fresh stack/loops/bodies/scratch allocations.
    pub(crate) vm_pool: vm_exec::VmPool = vm_exec::VmPool::new(),
    /// 统一命令表（ARCH-TODO §5 step-2 / B1-a）：命令的权威存储（四
    /// 张 kind 子表）+ 每命名空间 Tcl 力学序表（枚举序的源）+ 表世代
    /// （解析缓存老化）。注册/定义/rename/ensemble/import 的写入经
    /// `note_insert` 漏斗，注销经 `note_delete` 漏斗——序表无墓碑。
    pub(crate) cmd: cmd_table::CommandTable = cmd_table::CommandTable::new(),
    /// Command category metadata.
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) command_categories: HashMap<String, CommandCategory> = HashMap::default(),
    /// Command metadata (usage + help) for built-in and registered commands.
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) command_meta: HashMap<String, CommandMeta> = HashMap::default(),
    /// 运行时预置层加载中（内嵌 stdlib.tcl / ui.tcl 的 eval 期间置位）。
    /// M4「定义即编译」的排除面：预置层是 rtcl 的 rumble 层对应物
    /// （Racket CS 的 runtime 层构建期编译、不随进程重编）——每进程
    /// `Interp::new` 都重放同一批 proc 定义，预发射只产生纯启动税
    /// （实测 ~2-3ms/进程，29 个 stdlib proc × emit），且 stdlib proc
    /// 极少是用户负载的热点；保持它们的调用时编译（既有路径）。用户
    /// 脚本（含 source 的用户库）不受影响——定义即编译照常。
    pub(crate) in_rt_prelude: bool = false,
    /// Opt-in raw-string syntax (TASK-RAW-STRING): per-interp switch,
    /// default false.  All subsequent evals parse under this mode; caches
    /// are cleared on toggle so text cached under one mode never leaks
    /// into the other.
    pub(crate) raw_strings: bool = false,
    /// 协程面（P2 批次 F 组件——勘定报告
    /// specs/P2-INTERP-COMPONENTS.md §1.3；coroutines/coro_ctx/
    /// coro_chain/coro_suspend_park 四字段一体迁入
    /// [`components::CoroState`]，字段文档随迁——耦合族清单第 4 条）。
    pub(crate) coro: components::CoroState = components::CoroState::default(),
    /// Host-declared extension modules (`dynmod`): pre-instantiated by
    /// the host (wasm side modules via rtcl-wasm's `register_module`),
    /// attached to the command table by `load` / detached by `unload`.
    pub(crate) dyn_modules: varmap::FxHashedMap<String, commands::dynmod::DynModule> = varmap::FxHashedMap::default(),
    /// 已载入本 interp 的静态库前缀（tclLoad.c InterpLibrary assoc data
    /// 对应物——`load {} Tcltest` 二次载入 = no-op 的 per-interp 在册
    /// 面；registry 见 dynmod::static_libraries）。
    pub(crate) static_loaded: Vec<&'static str> = Vec::new(),
    /// 宿主服务接缝面（P2 批次 B-2 组件——勘定报告
    /// specs/P2-INTERP-COMPONENTS.md §1.3；fs/console/http/exec/fd_fs/
    /// jobs/clock/host_instance_id 八字段一体迁入
    /// [`components::HostServices`]，字段文档随迁）。
    pub(crate) host: components::HostServices = components::HostServices::default(),
    /// Command-name resolution cache (tclsh's resolved-command tokens):
    /// outer key = the namespace the resolution ran in, inner key = the
    /// invocation name as written.  Both levels probe with `&str`, so a
    /// hit costs two Fx hashes and zero allocations.  Entries carry the
    /// command-table generation they resolved under; every mutation of
    /// `entries`（命令表）/`aliases` bumps
    /// [`Interp::cmd_generation`], ageing every entry out at once.
    /// Bounded (`cmd_cache_len` cap, clear on overflow) — wasm32 is a
    /// target.
    pub(crate) cmd_cache: VarMap<VarMap<CachedCmd>> = VarMap::default(),
    /// Root-namespace (`::`) half of the resolution cache: the common
    /// global-scope case resolves with ONE probe instead of the two-level
    /// map's two (the outer probe re-hashed `"::"` for every dispatched
    /// command — ~3% of the fib profile).  Shares `cmd_cache_len` and the
    /// generation ageing with the two-level half.
    pub(crate) cmd_cache_root: VarMap<CachedCmd> = VarMap::default(),
    /// Number of inner entries across `cmd_cache` (cheap overflow check;
    /// the cap keeps the clear-on-overflow amortised).
    pub(crate) cmd_cache_len: usize = 0,
    /// 站点级基槽提示（P2″）：按执行点位 `pc & (WAYS-1)` 直接映射的单格
    /// 提示，元素变量读写命中即跳过根表 `slot_of`。每格以槽代数+键字节
    /// 复核（纯提示，重入/覆写安全）。非站点面（eval/命令）走根表自带的
    /// 2 路提示。
    base_site_hints: [Cell<(u32, u32)>; BASE_SITE_WAYS] = core::array::from_fn(|_| Cell::new(NO_SITE_HINT)),
    /// 编译缓存面（P2 批次 C 组件——勘定报告
    /// specs/P2-INTERP-COMPONENTS.md §1.3；var_link_cache/parse_cache/
    /// bytecode_cache/五字节预算/body_memo/stale_recompiles/
    /// lambda_code_cache/const_pool/expr_check_cache 十三字段一体迁入
    /// [`components::CompileCache`]，字段文档随迁——耦合族清单第 1 条）。
    pub(crate) cc: components::CompileCache = components::CompileCache::default(),
    /// 内建名 → 内建 fn 的合并底表（`canonical_builtin_fn` 的 O(1) 探
    /// 针）：首探惰性构建一次，`Rc` 共享只读——命令表集是进程内静态
    /// （同 register_builtins 的 cfg 门），永不失效。见 registry.rs。
    pub(crate) canonical_builtins: core::cell::RefCell<Option<Rc<registry::CanonMap>>> = core::cell::RefCell::new(None),
    /// 递归深度、原生栈量规与步数预算面（P2 批次 D 组件——勘定报告
    /// specs/P2-INTERP-COMPONENTS.md §1.3；call_depth/max_call_depth/
    /// nest_depth/gauge_base/gauge_tls_addr/gauge_budget/no_limit_dbg/
    /// steps/max_steps 九字段一体迁入 [`components::LimitState`]，
    /// 字段文档随迁——耦合族清单第 2 条）。
    pub(crate) limits: components::LimitState = components::LimitState::default(),
    /// Last result.
    pub(crate) result: Value = Value::empty(),
    /// `package` 命令族注册面（P2 批次 A 组件——勘定报告
    /// specs/P2-INTERP-COMPONENTS.md §1.3；六字段一体迁入
    /// [`components::PackageState`]，字段文档随迁）。
    #[cfg(feature = "package")]
    pub(crate) pkg: components::PackageState = components::PackageState::default(),
    /// Current namespace ("::") at the global level.  `Rc<str>` — a proc
    /// call swaps this to the definition namespace and back, and the swap
    /// is a refcount bump rather than a heap copy; same for the frame's
    /// `ns`/`call_ns` records.  Names built fresh (qualify, ns eval) move
    /// their String in via `Rc::from`, which reuses the allocation.
    pub(crate) current_namespace: perf_guard::SymId = perf_guard::SymId::from_u32(1).unwrap(),
    /// tclsh's `lookupNsPtr`: the namespace the *next* command dispatch
    /// resolves its command name in, instead of the current one.  Set by a
    /// `tailcall` to anything but a proc (TclNRTailcallEval): the command
    /// is looked up in the namespace of the frame the tailcall ran in and
    /// runs in the caller's.  One dispatch consumes it.
    // perf-lint:expect(PERF001, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) cmd_lookup_ns: Option<perf_guard::SymId> = None,
    /// The namespace the command now running was looked up in, while that
    /// is not the current one — i.e. during a command dispatched under
    /// [`Self::cmd_lookup_ns`], after the swap ended.  A command that
    /// resolves its own word again (`my`, the object commands) resolves it
    /// here.
    // perf-lint:expect(PERF001, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) cmd_lookup_in: Option<perf_guard::SymId> = None,
    /// Interpreter-owned zero-leak symbol arena (`perf_guard::StringArena`):
    /// single contiguous UTF-8 buffer addressed by 4-byte `SymId`, freed on `Drop`.
    pub(crate) syms: std::cell::RefCell<perf_guard::StringArena> = std::cell::RefCell::new(perf_guard::StringArena::new()),
    /// The root namespace as a shared `Rc` — the namespace of every
    /// global-scope proc, handed out per call without allocating.
    pub(crate) ns_root: perf_guard::SymId = perf_guard::SymId::from_u32(1).unwrap(),
    /// 命名空间生命周期面（P2 批次 H 组件——勘定报告
    /// specs/P2-INTERP-COMPONENTS.md §1.3；namespaces/ns_order/ns_dying/
    /// ns_resurrect_cmds/ns_zombie_children/ns_unknown/ns_command_path/
    /// ns_eval_keep/ns_eval_keep_rebuild + ns 平行四向量
    /// ns_level0/ns_stack/ns_frame_ids/ns_call_text 十三字段一体迁入
    /// [`components::NsState`]，字段文档随迁——耦合族清单第 9 条）。
    pub(crate) ns: components::NsState = components::NsState::default(),
    /// Var flat keys inside the pending-unset window of a teardown (tclsh
    /// UnsetVarStruct's "in-table but undefined" step): reads and `info vars`
    /// miss them, `namespace which -variable` still resolves them (the Var
    /// struct stays in the table until the trace returns).
    pub(crate) var_nuke_pending: FxHashedSet<String> = FxHashedSet::default(),
    /// per-Interp clock 配置（ARCH-TODO E3：`::tcl::unsupported::clock
    /// ::configure` 的存储面——-validate 接 clock scan 日期校验；oracle
    /// 初始值见 `ClockConfig::default`）。
    #[cfg(feature = "clock")]
    pub(crate) clock_cfg: crate::interp::commands::clock::ClockConfig = crate::interp::commands::clock::ClockConfig::default(),
    /// Ensemble rewrite 作用域状态（ARCH-TODO D2：原 thread_local
    /// RefCell 载体——多 Interp 同线程互不可见、Display 副作用由此
    /// 消除；dispatch_ensemble 持有 set/restore 配对，wrong-args 在
    /// 构造点即席渲染）。
    pub(crate) ens_rewrite: Option<crate::error::EnsRewrite> = None,
    /// ns_split 转发器的调用名（ARCH-TODO D1 主体，2026-12-06）：
    /// WrongArgsMsg 族（array/dict/zlib/binary——wrong-args 于构造点
    /// 组装、render 侧不回看）的拆分形头来源——族 helper 按本字段
    /// 有无判形态（Some = 拆分形，头 = 调用名；None = 顶层形，头 =
    /// 「族 子命令」）。set/restore 配对在 cmd_ns_split_forward。
    pub(crate) ns_split_head: Option<String> = None,
    /// 标准库装载失败的记录（ARCH-TODO F2：Interp::new 回落「仅内建、
    /// 无标准库」时承载错误文本——库 crate 构造函数不 panic；宿主经
    /// [`Interp::stdlib_load_error`] 查询）。
    pub stdlib_load_error: Option<String> = None,
    /// Live array searches keyed by the owning array's host handle
    /// (D1 步骤 3：搜索键 = 宿主 VarRef——TableId::Array(宿主句柄)，
    /// 代数守卫使旧数组亡后的残留键不可达；帧宿主随帧出清).
    pub(crate) array_searches: HashMap<vararena::VarRef, ArraySearchList> = HashMap::default(),
    /// Mutation counters per array (element-set changes invalidate
    /// searches); keyed by the host handle, same as the searches.
    pub(crate) array_stamps: HashMap<vararena::VarRef, u64> = HashMap::default(),
    /// Container-generation counters per array, bumped on array-level
    /// create/destroy only (`array get` uses them to spot a callback that
    /// destroyed and recreated the array — snapshot elements then skip).
    /// Monotonic stamp bumped on every array container create/delete.
    /// A single interpreter-wide counter replaces a per-array map (which
    /// grew with array-name churn and had no removal path): `array get`
    /// snapshots are conservatively invalidated by any array mutation.
    pub(crate) array_generation: u64 = 0,
    /// trace 面（P2 批次 G 组件——勘定报告
    /// specs/P2-INTERP-COMPONENTS.md §1.3；n_trace_hosts/trace_guards/
    /// cmd_traces/exec_traces/exec_trace_ids/trace_name1/
    /// xtrace_callback 七字段一体迁入 [`components::TraceState`]，
    /// 字段文档随迁——耦合族清单第 5 条）。
    pub(crate) trace: components::TraceState = components::TraceState::default(),
    /// 步骤 6b（C 面）：当前单元是 catch 词法体（ByteCode.lexical_ctx
    /// 置位）——循环族分派 reader 的 same_unit 门据此取 frameless 形
    /// （编译等价 tclsh 的 catch 体 inline 语义）。exec_bytecode 按
    /// 单元建立/恢复。
    pub(crate) lexical_ctx_unit: bool = false,
    /// Shadow epoch for compiled proc bodies: bumped whenever a command
    /// whose *leaf* name matches one of the inline-folded Tier1 commands
    /// (`set`, `if`, `while`, `for`, `expr`, `incr`, `return`, `exit`,
    /// `break`, `continue`) gains, loses, or changes its binding.  Those
    /// folds bypass dispatch, so code compiled under an older epoch must
    /// fall back to the dynamically-resolving tree-walk (namespace-41.1:
    /// `test` compiled `set ::g 0` inline, then `proc set` shadowed it —
    /// tclsh re-resolves and so must we).
    pub(crate) tier1_epoch: u64 = 0,
    /// True while executing a compiled PROC-CONTEXT unit (`locals_mode`:
    /// proc bodies, compiled lambda bodies) — the runtime mirror of
    /// tclsh's compiledLocals context.  DynCall'd commands consult it to
    /// reproduce semantics the compiler bakes in at inline sites
    /// (cmd_catch: a braced body runs lexically — its constructs inline,
    /// loop-variable writes stay plain — instead of as a fresh
    /// dispatched unit).  Cleared at every fresh-unit boundary (`eval`
    /// of a new text), like `lexical_body`.
    pub(crate) in_locals_unit: bool = false,
    // C1（2026-12-06 94dca009/本批）：六张链接旁表（五张本批物理
    // 退役 + 存活窗口 GC 记账两员见下）——eval 级链接 =
    // [`vararena::VarTable`] 条目上的 [`vararena::Var::link`]（oracle
    // Var.linkPtr），解析面 link_follow 随链；存活窗口 GC 记账 =
    // ns 组件的 ns_eval_keep/ns_eval_keep_rebuild（P2 批次 H 迁入）。
    /// In-flight error protocol state (single owner; see error_state.rs).
    pub(crate) error_state: ErrorState = ErrorState::new(),
    /// Newlines between the enclosing script's first line and the script
    /// currently being evaluated by a construct that re-evals a word of
    /// its own source (`while`/`for`/`foreach` bodies): a body command's
    /// parse-relative line + this offset is the line within the enclosing
    /// script, which is what `(procedure ... line N)` must report (tclsh
    /// keeps one absolute line table).  0 at script level.
    pub(crate) line_offset: usize = 0,
    /// Line of the command currently dispatching (parse-relative).
    pub(crate) cur_cmd_line: usize = 0,
    /// X15 词级行的**增量基线**（sync_interp_site 每分派写）：当前命令
    /// 的 span 起点 + 其单元绝对行——词 span 的行 = 基线行 + 命令头到
    /// 词起点的换行数（窗口 = 单命令内几个字节；整文件 O(偏移) 全扫
    /// 曾把 startup 打成平方级——X15 回归钉形）。
    pub(crate) cur_cmd_base_pos: usize = 0,
    pub(crate) cur_cmd_base_line: usize = 0,
    /// Line of the command currently dispatching **absolute in the
    /// current unit**（树走 = cmd.line + line_offset；VM = entry_offset +
    /// site.line）——运行时 expr 求值器的括号行重定基以它为基
    /// （tclsh 编译单元的行表 = 单元绝对行；site.line_rel 是括号内容
    /// 相对行，单 Cmd token 表达式留在运行时求值器时以此为准）。
    pub(crate) cur_cmd_line_abs: usize = 0,
    /// X15/info-frame 续行律（2026-12-08）：当前**外层命令**（非括号
    /// 嵌套内）的起始行——level 0 的 line 键 = 命令起始行（oracle C
    /// 钉形：`return \<nl>[info frame 0]` 全命令记起始行 9 非内层行
    /// 10）。Sub 区内的 BeginCmd 不推进（owner 保持外层）。
    #[allow(dead_code)]
    pub(crate) cur_owner_line_abs: usize = 0,
    /// X15/info-frame 锚点律（2026-12-08）：当前 eval 串 line 1 的
    /// **eval 场绝对行**（cmd_eval 入场 = eval 命令的 cur_cmd_line_abs；
    /// 出场恢复，嵌套 eval 层叠）。eval 串内 def 的单元锚 = 本值 +
    /// 串内行 - 1（oracle UE 钉形 = eval 场行；errorInfo 的 eval 体行
    /// 保持脚本相对——站点行不动，锚点单独携带）。0 = 非_eval 语境。
    #[allow(dead_code)]
    pub(crate) eval_base_abs: usize = 0,
    /// X13/timer-8.2（oracle bgerror 律，2026-12-08）：本 interp 的后台
    /// 错误 handler 命令前缀原文（`interp bgerror {} prefix` 设置）。
    /// None = 缺省面（::tcl::Bgerror / stderr 转储）。事件回调错误时
    /// 在席即分发 prefix + (msg, options)——stderr 转储被顶替。
    pub(crate) bgerror_handler: Option<String> = None,
    /// Set when a bgerror handler returned TCL_BREAK: the remaining
    /// background errors of the current update/vwait batch are discarded
    /// (Tcl HandleBgErrors break handling).  Cleared at the start of each
    /// update/vwait.
    pub(crate) bg_error_break: bool = false,
    /// Tcl_Main's `Tcl_LinkVar(..., "tcl_interactive", ..., TCL_LINK_BOOLEAN)`:
    /// `Some(live)` while the variable is linked to the main loop's tty
    /// state (CLI stdin loop).  `None` in embedded/library interpreters.
    pub(crate) interactive_link: Option<bool> = None,
    /// tclTest.c `testsetplatform` virtual platform switch (TclGetPlatform):
    /// false = unix (native), true = windows (path-semantics tests).
    pub(crate) virtual_platform_windows: bool = false,
    /// TIP #3xx `interp debug -frame` 单向开关位（oracle ChildDebugCmd
    /// 律 2026-12-15）：置 1 后关不掉（`-frame 0` 静默忽略）；子 interp
    /// 创建时继承 `TCL_INTERP_DEBUG_FRAME` 环境变量（在席即 1——oracle
    /// tclBasic.c 只查 getenv 存在性）。rtcl 仅存位（帧装饰面未建——
    /// 套件只钉开关值；38.1/38.2）。
    pub(crate) debug_frame: bool = std::env::var_os("TCL_INTERP_DEBUG_FRAME").is_some(),
    /// `interp limit` 资源限制（命令数/墙钟 + 回调，oracle tclInterp.c
    /// `Interp.limit` 律）。缺省全关（active=0）——检查路径
    /// active 门控零开销。
    pub(crate) resource_limits: components::InterpResourceLimits = components::InterpResourceLimits::default(),
    /// Raw source of each word of the command currently dispatching,
    /// aligned with its arguments — braced/quoted script words carry their
    /// delimiters, letting constructs recover their body's line offset.
    /// Spans resolve through [`Interp::cur_source`]; borrowed from the
    /// owning unit/AST (see [`WordSrcs`]) so per-command save/restore is
    /// a pointer copy, not a refcount bump.
    pub(crate) cur_cmd_word_srcs: util::WordSrcs = util::WordSrcs::empty(),
    /// Source text of the command currently dispatching, for constructs
    /// that need the raw invocation (`info level 0` inside
    /// `namespace eval`).  Span into [`Interp::cur_source`].
    pub(crate) cur_cmd_text: rtcl_parser::SrcSpan = rtcl_parser::SrcSpan { start: 0, end: 0 },
    /// exec trace 专帧文本覆写（errframe 批）：ensstep 改写形经
    /// ens_step_dispatch → dispatch_dynamic 分派，被派发词向量是改写形
    /// （`::ue a`）而非当前源码命令——step fire 的
    /// `(enter/leave trace on …)` 帧文本须随之（oracle f2g 钉形）。
    /// 仅改写形分派窗内置位（调用方置/清），其余 fire 缺省取
    /// `cur_cmd_text` 源码片段。
    pub(crate) step_frame_override: Option<String> = None,
    /// Source text of the script unit the currently dispatching command
    /// was parsed from — [`Interp::cur_cmd_text`] and
    /// [`Interp::cur_cmd_word_srcs`] are spans into it.  Shared with the
    /// parse cache: swapping it per dispatch is a refcount bump.
    // perf-lint:expect(PERF001, reason = "unbounded script text shared across ByteCode clones — Rc<str> is the correct shared-ownership structure; SymId interning applies to bounded identifier sets, not arbitrary text")
    pub(crate) cur_source: Rc<str> = Rc::from(""),
    /// TIP #280 invisible continuation-line offsets of the currently executing
    /// unit (`code.cl_locs` during bytecode execution; `None` otherwise).
    pub(crate) cur_cl_locs: Option<Rc<[u32]>> = None,
    /// TIP #280 monotonic allocator for non-zero `CallFrame` / `ns_eval` IDs.
    pub(crate) next_frame_id: u64 = 1,
    /// TIP #280 physical active CallFrame (`iPtr->framePtr` in Tcl 9.1 — NOT
    /// popped by `uplevel`): `(frame_id, proc_name, lambda_term)`.
    pub(crate) phys_call_frame: (u64, Option<Rc<str>>, Option<Rc<str>>) = (0, None, None),
    /// TIP #280 command-frame stack (`iPtr->cmdFramePtr` in Tcl 9.1).
    pub(crate) cmd_frames: Vec<tip280::CmdFrame> = Vec::new(),
    /// Number of synthetic file-context body frames currently open.  Only
    /// the outermost inline/dispatched body of a top-level file command is
    /// a distinct `info frame` level; nested constructs share that unit.
    pub(crate) file_body_depth: usize = 0,
    /// tclsh `iPtr->numLevels`: command invocations currently on the
    /// evaluation stack.  A dispatched command counts for its whole run
    /// (its body's commands dispatch deeper); compiler-inlined ops (the
    /// tier1 `set`/`incr`/loop forms) never dispatch and add none — the
    /// same shape tclsh's bytecode has.  `recursionlimit` is enforced
    /// against this at every command start (TclInterpReady), and
    /// `interp recursionlimit` compares it for the fallback error.  This
    /// is the single depth metric — script evaluation levels add nothing
    /// (tclsh's Tcl_EvalEx does not bump numLevels either).
    pub(crate) num_levels: usize = 0,
    /// TIP #280 literal-argument provenance table (`iPtr->lineLAPtr` in Tcl 9.1).
    pub(crate) line_la: HashMap<usize, tip280::LiteralArgLoc> = HashMap::default(),
    /// TIP #280 total commands executed in this interpreter (`info cmdcount`).
    pub(crate) cmd_count: u64 = 0,
    /// X13/io.test（2026-12-09）：事件处理器内的 `exit`（tclsh 律 = 立即
    /// 终止进程）。处理器错误面（bgerror/stderr 转储）不适用 Exit 完成——
    /// 转存于此，vwait/update 泵出场时作为 Exit 完成上抛（CLI 的
    /// decode_toplevel_flow → TopExit 终止进程）。
    pub(crate) pending_exit: Option<i32> = None,
    /// The script unit currently tree-walking is part of a proc body —
    /// the context tclsh compiles foreach/lmap in (compiledLocals), so
    /// dispatched `foreach` takes the compiled semantics (frameless body
    /// errors, absolute lines, plain var-write errors).  Arming a
    /// construct's body for "same unit" (while/for/if-arm bodies,
    /// `[...]` words, expr-operand brackets — the seams the compiler
    /// inlines into the surrounding unit) sets
    /// [`Interp::next_eval_lexical`]; `eval` consumes it at entry and
    /// restores this field on exit.  `exec_bytecode` runs its unit with
    /// this cleared: a DynCall'd command inside compiled unit is tclsh's
    /// INST_CALL fallback — dispatched semantics.
    pub(crate) lexical_body: bool = false,
    /// eval 递归深度（0 = 最外层——文件/REPL 顶层；≥1 = 嵌套 eval）。
    /// 顶层 slot 编译只在深度 0 生效（嵌套体 eval 的变量链接语义
    /// ——dict update/with 的别名——依赖非 slot 编译）。
    pub(crate) eval_depth: usize = 0,
    /// Pending "the next `eval` is part of the current proc body unit"
    /// request (see [`Interp::lexical_body`]).
    pub(crate) next_eval_lexical: bool = false,
    /// 下一次 call_proc 是否由 `next` 调起：tclsh 的下一实现帧 usage
    /// 词是 `next`（`wrong # args: should be "next x"`），且合成的方法
    /// 名参数不进 usage。
    pub(crate) frame_next_call: bool = false,
    /// 当前脚本单元是否处于**文件执行语境**（tclsh 的 TclEvalEx 逐命令
    /// 路径：`rtcl -f` 的文件、`source` 的文件）。tclsh 的文件脚本经
    /// TclNREvalFile → TclEvalEx 逐命令执行：每条顶层命令经
    /// Tcl_EvalObjv 分派，出错时由该命令所在脚本层的错误路径记帧
    /// （tclBasic.c:5613）——文件级 if/while/for 字面体的体错误因此多记
    /// `("while"/"for" body line N)` + 命令 invoker 帧；catch/proc 体等
    /// 编译语境则全部内联、只记最内层命令。arm 由文件入口设置，
    /// eval_impl 逐单元消费（嵌套 eval/catch 体 = 编译语境 = false）。
    pub(crate) in_file_script: bool = false,
    /// [`Interp::in_file_script`] 的入口武装位（文件入口 set，首个
    /// eval_impl 消费）。
    pub(crate) file_script_armed: bool = false,
    /// 下一次 call_proc 建 **objc=0 特殊帧**（tclsh 析构器帧）：
    /// `info level 0` 为空、错误日志事件不追加 CALL。
    pub(crate) frame_level0_empty: bool = false,
    /// Current script name (for info script).
    #[cfg(feature = "std")]
    pub(crate) script_name: String = String::new(),
    /// Channel table (stdin/stdout/stderr + opened files/pipes).
    #[cfg(feature = "std")]
    pub channels: crate::channel::ChannelTable = crate::channel::ChannelTable::new(),
    /// Background `exec ... &` children: retained so their handles are not
    /// leaked and so `try_wait` can reap zombies (Tcl's detached-process
    /// reaper model, on the event-loop tick / before the next spawn).
    #[cfg(feature = "exec")]
    pub(crate) background_children: Vec<std::process::Child> = Vec::new(),
    /// Exit status (raw) of background children already reaped before a
    /// `wait` asked for them (exec/update/Drop reap finished children):
    /// pid → raw status. Read by `wait`, cleared past a cap.
    #[allow(dead_code)]
    pub(crate) child_status: HashMap<u32, i32> = HashMap::default(),
    /// Alias definitions (name → target + prefix args).
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) aliases: HashMap<String, commands::introspect::AliasInfo> = HashMap::default(),
    /// Reference table for ref/getref/setref.
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) references: HashMap<String, commands::introspect::RefInfo> = HashMap::default(),
    /// Next reference ID counter.
    pub(crate) next_ref_id: u64 = 0,
    /// Saved command definitions for upcall support.
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) saved_commands: HashMap<String, commands::introspect::SavedCommand> = HashMap::default(),
    /// Set of tainted variable names.
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) tainted_vars: HashMap<String, bool> = HashMap::default(),
    /// E 批：本解释器的登记表主键（线程级事件环路的 InterpId——
    /// Interp::new 取号；事件的所有者句柄即此 id + 树根名字链，见
    /// eventloop.rs）。after/timer 队列、泵批、停止旗全部**线程级**
    /// （tclTimer.c ThreadSpecificData 律）——本结构不再各自持有。
    pub(crate) id: u64 = crate::interp::eventloop::alloc_interp_id(),
    /// 事件处理器调用深度（handler 内可重入 vwait/update——缓冲 ready
    /// 面在递归事件循环里可再触发，tclTimerProc 律；io-54.1）。
    pub(crate) event_handler_depth: usize = 0,
    /// `expr rand()/srand()` 的 LCG 种子（tclBasic.c iPtr->randSeed 对应
    /// 物——Park-Miller 16807/2^31-1；None = 未初始化，首个 rand 取时钟
    /// 面。X13/zlib-7.8 的 rand 面单源）。
    pub(crate) rand_seed: std::cell::Cell<Option<i64>> = std::cell::Cell::new(None),
    /// 后台 `chan copy -command` 任务（tclsh TclCopyChannel 模型）：
    /// 调度即挂起、事件循环（update/vwait）泵送、回调收累计数。
    /// 门随类型走 `io`（chan_io 模块）；std-without-io 组合（wasm
    /// guest：std+regexp-lite+clock）不携带。
    #[cfg(feature = "io")]
    pub(crate) copy_jobs: Vec<commands::chan_io::ChanCopyJob> = Vec::new(),
    /// `socket -server` 回调命令前缀（通道 id → 列表词）。通道关闭时由
    /// 事件泵惰性清除（close 命令面无 server 概念）。
    #[cfg(feature = "net")]
    pub(crate) server_callbacks: HashMap<crate::channel::ChannelId, Vec<String>> = HashMap::default(),
    /// 子解释器面（P2 批次 E 组件——勘定报告
    /// specs/P2-INTERP-COMPONENTS.md §1.3；child_interps/hidden_cmds/
    /// is_safe/cross_aliases/owner/alias_tokens/interp_path_names/
    /// interp_name_counter 八字段一体迁入
    /// [`components::ChildInterpState`]，字段文档随迁——耦合族清单
    /// 第 3 条）。
    pub(crate) sub: components::ChildInterpState = components::ChildInterpState::default(),
    /// One-shot variable-link list for the next `call_proc` frame: the OO
    /// method dispatcher hands its owner's `variable` declarations over
    /// and `call_proc` installs the links at frame setup — the same
    /// triple the `variable` command performs (alias entry, per-name slot
    /// aliasing, seed-if-exists), minus a dispatched command per variable
    /// per call.  Prefix errors are unreachable: declaration names are
    /// validated by the `variable` define word and object namespaces
    /// always exist.
    pub(crate) frame_prelink: Option<FramePrelink> = None,
    /// One-shot level-0 word override for the next `call_proc` frame
    /// (`apply` renders `info level 0` as `apply {<term>} <args...>`,
    /// which the plain arg-list form can't express).
    pub(crate) frame_level0_args: Option<Vec<Value>> = None,
    /// TclOO object-system state (`oo::` commands, objects, classes).
    pub(crate) oo: commands::oo::OoState = commands::oo::OoState::default(),
    /// ZipFS 挂载注册表（`zipfs` 命令族 + //zipfs:/ 路径的 file 面）。
    pub zipfs: crate::zipfs::ZipFs = crate::zipfs::ZipFs::default(),
    /// Virtual current directory when the interpreter's cwd is inside
    /// `//zipfs:/...` (None = native process cwd).
    pub zip_cwd: Option<String> = None,
    /// ::unknown 处理中的缺失命令名（镜像 Tcl 级 UnknownPending）：
    /// 同名再入不触发 unknown 回落（改报 plain invalid command——
    /// tclsh 的编译体 fold op 对同形缺失直报、不经 unknown）。
    #[allow(dead_code)]
    pub(crate) unknown_pending: crate::interp::varmap::FxHashedSet<String> = crate::interp::varmap::FxHashedSet::default(),
    /// Reflected channels created by `chan create`, keyed by handle
    /// (`rc0`, `rc1`, ...). Reads/writes route through the handler script.
    #[cfg(feature = "io")]
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) reflected: HashMap<String, commands::chan_io::ReflectedChannel> = HashMap::default(),
    /// Deferred background-error dumps (reflected `chan postevent` 派发的
    /// 处理器脚本错误——tclsh 的 Tcl_BackgroundException 面：报错不落
    /// stderr、排入后台队列，下一次事件循环进场（update / update
    /// idletasks / vwait / pump_events）才转储；脚本不经事件循环直接
    /// 结束则静默。事件泵（sockev 批的通道处理器路径）不受影响——其
    /// 错误仍当场转储（既有钉形）。
    #[cfg(feature = "io")]
    pub(crate) pending_bg_dumps: Vec<String> = Vec::new(),
    /// `Tcl_BackgroundException` 队列：错误值 + return options，由下一次
    /// 事件循环（update / update idletasks / vwait）经 bgerror 面分发。
    /// OO 隐式销毁（rename 空名 / namespace delete / 类级联析构）的析构
    /// 器错误即此面（tclOO.c:1448）；显式 `destroy` 方法仍同步传播。
    pub(crate) pending_bg_errors: Vec<BackgroundError> = Vec::new(),
    /// Transforms pushed with `chan push`, keyed by the channel handle they
    /// wrap.
    #[cfg(feature = "io")]
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) transforms: HashMap<String, commands::chan_io::ChannelTransform> = HashMap::default(),
    /// `zlib stream` 对象面（P2 批次 B-1 组件——勘定报告
    /// specs/P2-INTERP-COMPONENTS.md §1.3；流表 + 命名序号一体迁入
    /// [`components::ZlibState`]，字段文档随迁）。
    pub(crate) zlib: components::ZlibState = components::ZlibState::default(),
}
