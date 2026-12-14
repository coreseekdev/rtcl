# P2：Interp 状态骨架勘定报告（157 字段 → 组件归属与耦合族清单）

> 基线：`master @ 031d2a54`（`crates/rtcl-vm/src/interp/mod.rs` L680–L1458）
> 目标：ARCH-TODO「Interp 状态骨架」P2 阶段——零行为变化、零热路径回退的内部组件化重构。
> 原则：耦合族保持同组件；已组件化字段与核心热路径直访字段不叠加无谓间接；eval 上下文保存/恢复收敛为 RAII guard。

## 1. 组件归属总表（157 字段全量）

### 1.1 已有组件（保持直挂，不二次包装）
| 字段 | 类型 | 归属组件 | 备注 |
|---|---|---|---|
| `var_arena` | `vararena::VarArena` | VarArena | D1 全局变量表权威存储 |
| `cmd` | `cmd_table::CommandTable` | CommandTable | B1 统一命令表 |
| `error_state` | `ErrorState` | ErrorState | 错误协议单源状态 |
| `oo` | `commands::oo::OoState` | OoState | TclOO 对象系统状态 |
| `channels` | `ChannelTable` | ChannelTable | `pub` 通道表 |
| `zipfs` | `ZipFs` | ZipFs | `pub` ZipFS 挂载表 |
| `clock_cfg` | `ClockConfig` | ClockConfig | `#[cfg(feature = "clock")]` |

### 1.2 核心热路径直挂字段（每命令/每变量执行路径，保持 0 间接）
| 字段 | 类型 | 语义域 | 备注 |
|---|---|---|---|
| `syms` | `RefCell<StringArena>` | 符号池 | 385 处访问，基础基础设施 |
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

### 1.3 新建组件族（按迁移批次）

#### 批次 A：`PackageState`（6 字段，`#[cfg(feature = "package")]`）
| 字段 | 类型 | 说明 |
|---|---|---|
| `packages` | `HashMap<String, String>` | 已 provide 包表 |
| `packages_ifneeded` | `HashMap<String, Vec<(String, String, Option<String>)>>` | ifneeded 登记 |
| `pkg_sourcing_pkgindex` | `Option<String>` | 当前扫描的 pkgIndex |
| `package_prefer` | `String` | `latest` / `stable` |
| `package_files` | `HashMap<String, Vec<String>>` | `package files` 追踪 |
| `package_unknown_handler` | `Option<String>` | `package unknown` 处理器 |

#### 批次 B：`ZlibState`（2 字段）与 `HostServices`（8 字段）
- `ZlibState`:
  - `zlib_streams`: `HashMap<String, ZStreamState>`
  - `zlib_stream_seq`: `u64`
- `HostServices`:
  - `host_fs`: `Box<dyn HostFs>` (`#[cfg(feature = "std")]`)
  - `console`: `Rc<dyn HostConsole>`
  - `http`: `Box<dyn HostHttp>`
  - `exec`: `Option<Box<dyn HostExec>>`
  - `fd_fs`: `Option<Box<dyn HostFdFs>>`
  - `jobs`: `Option<Box<dyn HostJobs>>`
  - `clock`: `Rc<dyn HostClock>` (`#[cfg(feature = "std")]`)
  - `host_instance_id`: `u64`

#### 批次 C：`CompileCache`（13 字段）
| 字段 | 类型 | 说明 |
|---|---|---|
| `parse_cache` | `HashMap<Rc<str>, Rc<ScriptUnit>>` | AST 缓存 |
| `bytecode_cache` | `FxHashedMap<Rc<str>, Rc<ByteCode>>` | 字节码缓存 |
| `parse_cache_bytes` | `usize` | AST 字节预算 |
| `bytecode_cache_bytes` | `usize` | 字节码字节预算 |
| `const_pool_bytes` | `usize` | 常量池字节预算 |
| `lambda_code_cache_bytes` | `usize` | lambda 缓存字节预算 |
| `expr_check_cache_bytes` | `usize` | expr 校验缓存字节预算 |
| `body_memo` | `VecDeque<(Value, Rc<ByteCode>)>` | 循环体 memo |
| `stale_recompiles` | `VecDeque<(Rc<ByteCode>, Rc<ByteCode>)>` | F3 epoch 失配重编译 memo |
| `lambda_code_cache` | `HashMap<String, Rc<ByteCode>>` | lambda 编译缓存 |
| `const_pool` | `HashMap<usize, ConstPoolEntry>` | 字面量常量池 |
| `expr_check_cache` | `FxHashedMap<String, Result<(), String>>` | `check_expr` memo |
| `var_link_cache` | `VarMap<VarMap<(SymId, SymId)>>` | `variable` 链接解析 memo |

#### 批次 D：`LimitState`（9 字段）
| 字段 | 类型 | 说明 |
|---|---|---|
| `call_depth` | `usize` | 调用栈深度 |
| `max_call_depth` | `usize` | 最大调用深度 |
| `nest_depth` | `usize` | 非帧重入深度 |
| `gauge_base` | `Cell<usize>` | 原生栈量规基址 |
| `gauge_tls_addr` | `Cell<usize>` | 量规锚定线程哨兵 |
| `gauge_budget` | `usize` | 原生栈预算 |
| `no_limit_dbg` | `bool` | 调试无限制开关 |
| `steps` | `Rc<Cell<u64>>` | 步数计数器（父子共享） |
| `max_steps` | `Option<u64>` | 步数上限 |

#### 批次 E：`ChildInterpState`（8 字段）
| 字段 | 类型 | 说明 |
|---|---|---|
| `child_interps` | `HashMap<String, Option<Box<Interp>>>` | 子解释器表 (`std`) |
| `hidden_cmds` | `HashMap<String, HiddenCmd>` | `interp hide` 表 |
| `is_safe` | `bool` | `-safe` 标志 |
| `cross_aliases` | `HashMap<String, CrossAlias>` | 跨解释器别名 |
| `owner` | `*mut Interp` | 父解释器指针 (`std`) |
| `alias_tokens` | `HashMap<String, String>` | 别名 token 映射 |
| `interp_path_names` | `HashMap<String, String>` | 子解释器命令名映射 (`std`) |
| `interp_name_counter` | `Cell<u64>` | 子解释器默认名计数器 |

#### 批次 F：`CoroState`（4 字段）
| 字段 | 类型 | 说明 |
|---|---|---|
| `coroutines` | `VarMap<Coroutine>` | 活跃协程表 |
| `coro_ctx` | `Option<CoroCtx>` | 当前运行协程上下文 |
| `coro_chain` | `Vec<(Rc<ByteCode>, SuspendedState)>` | 挂起展开链 |
| `coro_suspend_park` | `Option<Vec<CmdFrame>>` | 挂起展开 CmdFrame 停放位 |

#### 批次 G：`TraceState`（7 字段）
| 字段 | 类型 | 说明 |
|---|---|---|
| `n_trace_hosts` | `usize` | 在册变量 trace 宿主数 |
| `trace_guards` | `TraceGuards` | 重入守卫 |
| `cmd_traces` | `HashMap<String, Vec<(Vec<String>, String, String)>>` | 命令 trace |
| `exec_traces` | `HashMap<String, Vec<ExecTrace>>` | 执行 trace |
| `exec_trace_ids` | `u64` | 执行 trace ID 计数器 |
| `trace_name1` | `Option<String>` | 元素别名 trace name1 覆盖 |
| `xtrace_callback` | `String` | xtrace 回调脚本 |

#### 其余保留在 `Interp`（或后续按需演进的耦合域）
- **命令解析缓存与辅助**（10 字段）：`cmd_cache`, `cmd_cache_root`, `cmd_cache_len`, `canonical_builtins`, `command_categories`, `command_meta`, `cmd_lookup_ns`, `cmd_lookup_in`, `aliases`, `saved_commands`, `unknown_pending`（11 字段）
- **变量辅助**（7 字段）：`arrays_env_only`, `array_defaults`, `const_globals`, `array_searches`, `array_stamps`, `array_generation`, `var_nuke_pending`, `tainted_vars`, `references`, `next_ref_id`（10 字段）
- **命名空间与生命周期**（12 字段）：`namespaces`, `ns_order`, `ns_dying`, `ns_resurrect_cmds`, `ns_zombie_children`, `ns_unknown`, `ns_command_path`, `ns_eval_keep`, `ns_eval_keep_rebuild`, `ns_level0`, `ns_stack`, `ns_frame_ids`, `ns_call_text`（13 字段）
- **求值站点 / TIP #280 / 帧传递**（24 字段）：`line_offset`, `cur_cmd_line`, `cur_cmd_base_pos`, `cur_cmd_base_line`, `cur_cmd_line_abs`, `cur_owner_line_abs`, `eval_base_abs`, `cur_cmd_word_srcs`, `cur_cmd_text`, `step_frame_override`, `cur_source`, `cur_cl_locs`, `next_frame_id`, `phys_call_frame`, `cmd_frames`, `file_body_depth`, `num_levels`, `line_la`, `cmd_count`, `lexical_body`, `lexical_ctx_unit`, `in_locals_unit`, `eval_depth`, `next_eval_lexical`, `in_file_script`, `file_script_armed`, `frame_next_call`, `frame_level0_empty`, `frame_prelink`, `frame_level0_args`, `ens_rewrite`, `ns_split_head`, `script_name`（33 字段）
- **事件/IO/进程/扩展/杂项**（15 字段）：`bgerror_handler`, `pending_exit`, `pending_bg_dumps`, `pending_bg_errors`, `event_handler_depth`, `copy_jobs`, `server_callbacks`, `reflected`, `transforms`, `background_children`, `child_status`, `dyn_modules`, `rand_seed`, `in_rt_prelude`, `stdlib_load_error`（15 字段）

## 2. 耦合族清单（必须同组件或原子维护）

1. **编译缓存耦合族**：`parse_cache` + `bytecode_cache` + 5 个 `*_bytes` 预算计数器 + `const_pool` + `body_memo` + `stale_recompiles` + `lambda_code_cache` + `expr_check_cache`。清理与字节预算必须同步维护。
2. **深度与步数守卫耦合族**：`call_depth` / `max_call_depth` / `nest_depth` / `gauge_base` / `gauge_tls_addr` / `gauge_budget` / `no_limit_dbg` / `steps` / `max_steps`。
3. **子解释器耦合族**：`child_interps` / `hidden_cmds` / `is_safe` / `cross_aliases` / `owner` / `alias_tokens` / `interp_path_names` / `interp_name_counter`。
4. **协程挂起耦合族**：`coroutines` / `coro_ctx` / `coro_chain` / `coro_suspend_park`。
5. **Trace 耦合族**：`n_trace_hosts` / `trace_guards` / `cmd_traces` / `exec_traces` / `exec_trace_ids` / `trace_name1` / `xtrace_callback`。
6. **Package 耦合族**：6 个 `package*` 字段（同 `#[cfg(feature = "package")]` 门控）。
7. **Host 服务耦合族**：`host_fs` / `console` / `http` / `exec` / `fd_fs` / `jobs` / `clock` / `host_instance_id`。
8. **Zlib 流耦合族**：`zlib_streams` + `zlib_stream_seq`。
9. **NS 栈平行数组耦合族**：`ns_level0` / `ns_stack` / `ns_frame_ids` / `ns_call_text`（四向量严格同长）。
10. **Eval 上下文保存/恢复耦合族**：`in_file_script` / `lexical_body` / `ens_rewrite` / `ns_split_head` / `eval_depth` 等——通过 RAII guard 收敛单点恢复。

## 3. 迁移节奏与验证纪律

- 提交 1：本勘定报告（纯文档）。
- 提交 2：`PackageState` + `ZlibState` 抽离。
- 提交 3：`HostServices` 抽离。
- 提交 4：`CompileCache` 抽离。
- 提交 5：`LimitState` 抽离。
- 提交 6：`ChildInterpState` 抽离。
- 提交 7：`CoroState` + `TraceState` 抽离。
- 提交 8：eval 上下文 RAII guard 收敛。
- 每次提交均须编译通过 + 单元测试 + 快门；最终二进制跑完所有红线门禁与 bench-compare 8 项。
