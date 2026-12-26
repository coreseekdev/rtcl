# P2：Interp 状态骨架勘定报告（157 字段 → 组件归属与耦合族清单）

> 基线：`master @ 031d2a54`（`crates/rtcl-vm/src/interp/mod.rs` L680–L1458）
> 目标：ARCH-TODO「Interp 状态骨架」P2 阶段——零行为变化、零热路径回退的内部组件化重构。
> 原则：耦合族保持同组件；已组件化字段与核心热路径直访字段不叠加无谓间接；eval 上下文保存/恢复收敛为 RAII guard。
>
> **迁移状态（2026-12-14，feat/p2-interp-components）**：八个组件族已
> 落地（提交 b597f463…25b37092），eval 上下文 RAII 已落地
> （c7c239ef，interp/ctx_guard.rs 五守卫）。Interp 字段 157 → 97
> （88 直访 + 9 组件）。§1.3 后段三个耦合域（命令解析辅助 11 / 变量
> 辅助 10 / 求值站点与事件 IO 杂项 48）仍为蓝图——见 §4。

## 1. 组件归属总表（157 字段全量）

### 1.1 已有组件（保持直挂，不二次包装）——7 字段，均已落地
| 字段 | 类型 | 归属组件 | 备注 |
|---|---|---|---|
| `var_arena` | `vararena::VarArena` | VarArena | D1 全局变量表权威存储 |
| `cmd` | `cmd_table::CommandTable` | CommandTable | B1 统一命令表 |
| `error_state` | `ErrorState` | ErrorState | 错误协议单源状态 |
| `oo` | 模块根页 `OoPages`（`Interp.pages` typed Data 页） | TclOO | `OoState` 已删除；6 个页句柄存于模块根页 |
| `channels` | `ChannelTable` | ChannelTable | `pub` 通道表（公开 API，不迁） |
| `zipfs` | `ZipFs` | ZipFs | `pub` ZipFS 挂载表 |
| `clock_cfg` | `ClockConfig` | ClockConfig | `#[cfg(feature = "clock")]` |

### 1.2 核心热路径直挂字段（每命令/每变量执行路径，保持 0 间接）——11 字段，保持直挂
| 字段 | 类型 | 语义域 | 备注 |
|---|---|---|---|
| `syms` | `SymStore` | 符号池 | 封装 `Rc<RefCell<StringPages>>`，外部无 guard |
| `frames` | `Vec<Box<CallFrame>>` | 调用栈 | 271 处访问，热路径 |
| `frame_pool` | `Vec<Box<CallFrame>>` | 调用栈池 | 与 `frames` 强耦合 |
| `vm_pool` | `vm_exec::VmPool` | VM 执行器池 | `exec_bytecode` 进出借还 |
| `top_slots` | `Option<TopSlots>` | 顶层槽缓存 | C2' 热路径 |
| `result` | `Value` | 最近结果 | 核心求值输出 |
| `id` | `u64` | InterpId | 线程级事件环路主键 |
| `current_namespace` | `SymId` | 当前命名空间 | 205 处访问，热路径 |
| `ns_root` | `SymId` | 根命名空间 `::` | 常量 SymId |
| `tier1_epoch` | `u64` | 失效纪元 | P1 统一失效，不动 |
| `base_site_hints` | `[Cell<(u32, u32)>; 8]` | 站点基槽提示 | 私有热路径数组 |

### 1.3 已落地组件族（components.rs，按提交序）——70 字段迁入 9 组件

| 组件 | 字段数 | 落地提交 | Interp 字段名 |
|---|---|---|---|
| `PackageState`（cfg package） | 6 | b597f463 | `pkg` |
| `ZlibState` | 2 | b597f463 | `zlib` |
| `HostServices` | 8 | 93a8872b | `host` |
| `CompileCache` | 13 | c43a5811 | `cc` |
| `LimitState` | 9 | 9380c42d | `limits` |
| `ChildInterpState` | 8 | c1745bf4 | `sub` |
| `CoroState` | 4 | 8dbf56da | `coro` |
| `TraceState` | 7 | 870f9338 | `trace` |
| `NsState` | 13 | 25b37092 | `ns` |

各组件字段明细见 components.rs 字段文档（自 mod.rs 随迁，此处不重抄）。

#### 仍为蓝图的耦合域（87 直访字段中的其余 69 + 9 组件字段 = 96 中未迁部分）
- **命令解析辅助域**（11 字段）：`cmd_cache`, `cmd_cache_root`, `cmd_cache_len`, `canonical_builtins`, `command_categories`, `command_meta`, `cmd_lookup_ns`, `cmd_lookup_in`, `aliases`, `saved_commands`, `unknown_pending`——dispatch 热邻域，迁前须逐字段核热路径（`cmd_lookup_*` 在 tailcall/`my` 分派面）。
- **变量辅助域**（10 字段）：`arrays_env_only`, `array_defaults`, `const_globals`, `array_searches`, `array_stamps`, `array_generation`, `var_nuke_pending`, `tainted_vars`, `references`, `next_ref_id`——`arrays_env_only`/`array_stamps` 在变量读写守卫热路径（勘定后再定归属）。
- **求值站点/TIP280/帧传递域**（28 字段）：`line_offset`（75 处）、`cur_cmd_line`, `cur_cmd_base_pos`, `cur_cmd_base_line`, `cur_cmd_line_abs`, `cur_owner_line_abs`, `eval_base_abs`, `cur_cmd_word_srcs`, `cur_cmd_text`, `step_frame_override`, `cur_source`, `cur_cl_locs`, `next_frame_id`, `phys_call_frame`, `cmd_frames`, `file_body_depth`, `num_levels`, `line_la`, `cmd_count`, `lexical_body`, `lexical_ctx_unit`, `in_locals_unit`, `eval_depth`, `next_eval_lexical`, `in_file_script`, `file_script_armed`, `frame_next_call`, `frame_level0_empty`（+ `frame_prelink`, `frame_level0_args`, `ens_rewrite`, `ns_split_head`, `script_name`）——每命令执行路径，零间接红线，迁移须与 bench 同步裁决。
- **事件/IO/进程/杂项域**（15 字段）：`bgerror_handler`, `pending_exit`, `pending_bg_dumps`, `pending_bg_errors`, `event_handler_depth`, `copy_jobs`, `server_callbacks`, `reflected`, `transforms`, `background_children`, `child_status`, `dyn_modules`, `rand_seed`, `in_rt_prelude`, `stdlib_load_error`。

## 2. 耦合族清单（必须同组件或原子维护）

1. **编译缓存耦合族**：`parse_cache` + `bytecode_cache` + 5 个 `*_bytes` 预算计数器 + `const_pool` + `body_memo` + `stale_recompiles` + `lambda_code_cache` + `expr_check_cache`。清理与字节预算必须同步维护。【已落地 CompileCache】
2. **深度与步数守卫耦合族**：`call_depth` / `max_call_depth` / `nest_depth` / `gauge_base` / `gauge_tls_addr` / `gauge_budget` / `no_limit_dbg` / `steps` / `max_steps`。【已落地 LimitState】
3. **子解释器耦合族**：`child_interps` / `hidden_cmds` / `is_safe` / `cross_aliases` / `owner` / `alias_tokens` / `interp_path_names` / `interp_name_counter`。【已落地 ChildInterpState】
4. **协程挂起耦合族**：`coroutines` / `coro_ctx` / `coro_chain` / `coro_suspend_park`。【已落地 CoroState】
5. **Trace 耦合族**：`n_trace_hosts` / `trace_guards` / `cmd_traces` / `exec_traces` / `exec_trace_ids` / `trace_name1` / `xtrace_callback`。【已落地 TraceState】
6. **Package 耦合族**：6 个 `package*` 字段（同 `#[cfg(feature = "package")]` 门控）。【已落地 PackageState】
7. **Host 服务耦合族**：`host_fs` / `console` / `http` / `exec` / `fd_fs` / `jobs` / `clock` / `host_instance_id`。【已落地 HostServices】
8. **Zlib 流耦合族**：`zlib_streams` + `zlib_stream_seq`。【已落地 ZlibState】
9. **NS 栈平行数组耦合族**：`ns_level0` / `ns_stack` / `ns_frame_ids` / `ns_call_text`（四向量严格同长）+ ns 表/拆除/复活/存活窗口。【已落地 NsState】
10. **Eval 上下文保存/恢复耦合族**：单元语境三对（`lexical_body`/`in_locals_unit`/`in_file_script`）+ proc 体三对（`line_offset`/`in_file_script`/`ens_rewrite`）+ 错误显示对（`ens_rewrite`/`ns_split_head`）。【已落地 ctx_guard.rs 五守卫；take-and-derive 形（introspect/oo-dispatch）与消费形（call.rs:1247）保持手工；exec_bytecode_with 线性单出口保持手工】

## 3. 迁移节奏与验证纪律（实际执行记录）

- 048b7fb5：本勘定报告（纯文档）。
- b597f463：PackageState + ZlibState（52 处改写）。
- 93a8872b：HostServices（106 处）。
- c43a5811：CompileCache（69 处）。
- 9380c42d：LimitState（84 处，expr.rs ExprParser 同名误伤 5 处当场回改）。
- c1745bf4：ChildInterpState（75 处，owner 泛名手工三处）。
- 8dbf56da：CoroState（50 处）。
- 870f9338：TraceState（131 处）。
- 25b37092：NsState（169 处）。
- c7c239ef：eval 上下文 RAII（六处转换 + 四处不转记账）。
- 每批门禁：cargo test 922/922 + judge 97/97 + sweep 0 + bench-compare 8 项 OK。
- 最终门禁：完整套件（probes/crash/fuzz/stdlib/acceptance/clock/nostd/embedded/wasm）在本表尾注数字。

## 4. 2026-12-25 组件收口补充

- `Interp.syms` 类型由 `Rc<RefCell<StringPages>>` 改为 `SymStore` 封装，外部只经 `lookup`/`intern`/`get_owned`/`eq`/`starts_with`/`with_pages` 访问；`RuntimeShared.syms` 同步为 `SymStore`。
- `CompileCache` 新增 `const_pool_pages: HashMap<CodeAddr, ConstPoolEntry>`；`Interp.pages` 统一页表提供 `PageId` 代际句柄、`Page.entries` 多入口与 `recycle_released` 槽位复用。
- OO active 方法栈页改为 `PageKind::Stack` typed 页 `ActiveMethodStack`（`Deref` 到 `Vec<ActiveMethod>`），新增 `active_method_stack_lives_in_stack_page` 测试；仍未并入 `FrameStack` 帧扩展区。
- `Interp.cmd_frames`（TIP #280 CmdFrame 栈）已迁入统一 `PageKind::Stack` 页（`cmd_frames_page`），`cmd_frame_*` 页 API 访问；debug/eval/tip280/协程冻结回放全部迁移。
- `NsState` 的 ns-eval 四平行向量已合并为 `ns_frames_page` 统一 `PageKind::Stack` 页上的 `Vec<NsEvalFrame>`（名/frame_id/level0/call_text 同帧，push/pop/split_off/save-restore 单栈，`Interp::ns_*` 页 API 访问）。
- 活动 `CallFrame` 列表已由 `frame_stack` 页的 `FrameStack.call_frames` 拥有，`Interp.frames` 为页内 `FrameList` 视图（协程 drain/replace 同页）；`VmState`/协程寄存器/OO active 仍未完全并入；`frame_stack` 已增 `push_call`/`param_window`/`return_frame`/`caller`/`frame_at` 原语、按需增长操作数帧（`FrameDesc::growable`/`FRAME_FLAG_GROWABLE`）与 17 个单测。
- `oo.internal` 已登记为内部虚拟命令（`register_internal_virtual_command`）：错误归因透明、不缓存；`my`/`myclass` 已改为对象命名空间内实体 builtin 命令（`materialize_my_commands`，随对象命名空间生命周期增删/重命名），不再有 `oo.my`/`oo.myclass` 虚拟命令。
- `CmdSites`/`shadow_fold_cache` 已迁 typed Data 页（`PageId` 句柄），`Interp.pages` 统一页表；剩余 borrow 站点 14 个（均在受控封装内部）。
