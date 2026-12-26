# WASM 统一 ABI（AOT 风格）+ SP/BP 帧模型反向迁移（2026-12）

> 分支：`feat/wasm-world`。回应架构裁定：
> 1. zlib/zipfs/channel transform **不拆分**（保留在 core，不再作为候选）；
> 2. JIT 输出与 AOT 输出曾有两套 ABI 契约（JIT 轨走 handler-table +
>    共享 guest 内存 + 编译期 `mem_base`；AOT 轨走自包含模块 + 直接
>    `rtcl.*` import）——统一到 **AOT 风格**，同一功能只有一个 ABI；
> 3. 参考 wasm 版本的帧协议（`slot_base` BP + `fast_slot_names` 符号表 +
>    frame_enter/leave/tail_replace），反向迁移到 bytecode VM 的帧栈/
>    内省实现（`interp/frame_model.rs`）。

## 1. 统一 ABI（v2.1）

- **唯一模块契约**：所有发射产物（`emit::compile`、bundle、`aot`/
  `compiler-module`、wasm-host JIT）共用 `EmitConfig::default()` 与
  AOT 风格的发射路径：
  - 直接 `rtcl.*` 函数/全局 import（不再有 `rtcl.funs` handler-table
    间接表、`handler_table` 模式、`import_memory` 模式、编译期
    `mem_base` 偏置）；
  - 普通模块自有线性内存并导出 `memory`；fast 层按既有 AOT fast 契约
    import host `memory`/`table`/`cur_proc`/`site_cache_base`/
    `fast_depth`/`dirty`；
  - impure 宿主调用前由 wasm 侧清零 `caching`（不依赖 JS/宿主包装器）；
  - `fuel_handler`/`wrap_refuel_handler` 在 wasm 侧充值 fuel global，
    `rtcl.refuel` 只返回 0/ERR_SENTINEL；
  - 帧协议 `frame_enter`/`frame_retain_leave`/`frame_leave`/
    `frame_tail_replace` 作为 base import 直接入口（ABI v2.1 加法性
    minor 扩展），native 驱动注册 no-op/恒等桩，wasm-host JS 桥做面板
    scratch 搬运到 guest 暂存区。
- **wasm-host 适配（`www/jit-host.mjs`）**：
  - 每个编译模块独立 import object（私有 globals/memory/table）；
  - value-only 宿主函数直接把 guest `rtcl_jit_*` wasm export 作为
    import（wasm→wasm 直调，零 JS 跳）；仅指针参数函数（`concat_n`/
    `foreach_start`/`call_argv`/`resolve_proc`/帧协议）走 JS 暂存区搬运；
  - `invokeFast` 把 guest 暂存 argv 拷入模块 scratch（offset 1024）并
    传入 `module_fast_entry`，rc 仍经 guest mailbox 回传；
  - 结果：`test-jit.mjs` 除既有测试漂移（`poly` cost 断言/裸 `function`）
    外全绿，`bench_pure_int` 从 ~1.3× 提升到 ~2.5×（直接 wasm import）。
- **语义修复同步**：
  - `abi_binary_op` 对布尔值域 op（14..=23）归一为 `tag_imm(0/1)`（与
    native `Host::binary_op_raw` 同律，否则 `BoolOfBool` 将 non-imm
    bool handle 误判为真）；
  - `fast incr_var` 慢路径先把当前槽值同步到宿主帧再执行全语义
    `incr_var`（非 imm 初值如常量串 "1" 不再从 0 起算导致额外循环）；
  - `SessionGuard::finish_with` 先解值再回收 arena（bool/字符串结果
    不丢失）；stdlib 快照绑定保留 `fast_nparams`。
- **ABI 版本**：`rtcl_jit::abi::ABI_VERSION = 0x0002_0001`（v2.1；
  `abi_version_compatible` 仍按 major 相等 + minor 不回退校验）。golden
  wasm 字节/hash 与 compiler-module 用例同步更新。

## 2. 帧模型：SP/BP + 符号表（VM ↔ wasm 同构）

新增 `crates/rtcl-vm/src/interp/frame_model.rs`（核心公开 API）：

- `FrameSymbolTable`：槽下标 ↔ 局部变量名（`slot_of`/`name_of`），
  bytecode VM（`CallFrame::{slot_table, compiled}`）与 wasm host
  `FrameCtx`/`WasmSession::{fast_slot_names}` 共用同一类型；
- `FramePointers { bp, sp }`：逻辑槽区基址/栈顶（top_slots 基座 + 各
  `CallFrame` 槽高累积；对齐 wasm fast 帧的 `slot_base` +
  per-depth `PARAMS` 切片语义）；
- `FrameDescriptor`/`FrameCursor`：depth、bp/sp、kind、level、
  proc_name、invocation、symbols；
- `Interp::{frame_pointers, frame_bp, frame_sp, frame_depth,
  frame_symbol_table, frame_cursor, frame_descriptor(s),
  frame_slot_value_by_index, frame_lookup_slot, frame_push_deferred,
  frame_mark_local_proc, frame_deferred_scripts, frame_local_procs}`；
- 迁移/解耦：ext 的 `local`/`defer`/`stacktrace` 与 `info stacktrace`
  改走上述帧服务（按 BP/SP + 符号表解析，不再直接碰 `frames` 物理
  字段布局）；`DebugView` 暴露 `frame_pointers`/`frame_symbols`/
  `frame_descriptors` 只读调试寄存器面。

## 3. 验证

- `cargo test -p rtcl-vm --lib`：953 passed（含 frame_model 3 项、
  stacktrace 3 项）。
- `cargo test -p rtcl-jit --features "aot,jit-exec,jit-native,wasm-host"`：
  lib/roundtrip/abi_version/golden/towasm_roundtrip 全绿（新 golden hash：
  script `5374adf17365888c`、fn `080bb5f6e7730500`、app
  `4790401c873feffc`；sizes 945/2450/2928 B）。
- `node crates/rtcl-wasm/test-jit.mjs`（`WASM_NO_OPT=1 ./build.sh --jit`）：
  sum_to/fast wiring/direct chain/fib/poly/module/cross-direct/app/
  cross-member tail 全绿；bench_pure_int 2.52×。既有测试漂移已同步：
  `function` 断言改为 `::rtcl::function`（A1 迁移；test-wasi 因 WASI
  不启 ext_rtcl 改用 `wasi_probe` prelude proc），WASI `wasm_calls>=1`
  断言按 cost demotion 语义修正；剩余 `poly_add` cost 断言（guard
  fallback 3 后 wasm_cost 升高）属既有 cost 模型测试期望，不影响功能。
- `node crates/rtcl-wasm/test-wasi-jit.mjs`：23 passed，0 failed；
  `bench_pure_int` 2.18–2.29×。

## 4. 统一帧栈页原型（2026-12-25，refactor/delete-oo-state）

新增 `crates/rtcl-vm/src/interp/frame_stack.rs`，作为后续 wasm 线性栈与
`CallFrame`/`VmState`/协程/OO active 收敛的共同帧骨架（当前尚无调用方，
仅基础设施与单测）：

- `FrameDesc { params, locals, max_stack, flags, handler_pc, debug_id }`：
  `params <= locals`，帧字区 = `locals + max_stack`；参数槽位于局部槽
  前部，操作数区从 `fp + locals` 起，初始 `sp = fp + locals`；
  `handler_pc = u32::MAX` 表示无异常处理器，`debug_id` 指向调试表条目
  （`with_handler`/`with_debug` 构造）。
- `FrameHeader { fp, sp, caller_fp, pc: CodeAddr, return_pc: CodeAddr, ns, flags }`：
  `caller_fp = u32::MAX` 表示根帧；`fp` 为本帧字区首地址（相对栈页），
  `sp` 为操作数栈顶下一空位；`pc` 使用统一代码页地址 `CodeAddr`；
  `return_pc` 记录调用者返回地址（根帧为 `CodeAddr::INVALID`，压帧取自
  调用者当前 `pc`，尾调用保留原返回地址，`return_pc`/`set_return_pc` 可读写）。
- `Interp.frame_stack_page: Option<PageId>`：帧栈在解释器构造时绑定到
  统一页表的 `PageKind::Stack` typed 页中（`Interp::ensure_frame_stack_page` /
  `with_frame_stack` / `with_frame_stack_mut` / `release_frame_stack_page`，
  回收走 retire→release→recycle）；活动 `CallFrame` 列表已由该页的
  `FrameStack.call_frames` 拥有，`Interp.frames` 是页内 `FrameList` 视图
  （协程 drain/replace 仍在同一页完成）；调用 push/pop 同步 FrameStack 头/
  desc（先用 growable 描述），为后续 VmState/协程/OO active 接入提供页句柄。
- `FrameDesc` 也可标记 `FRAME_FLAG_GROWABLE`（`FrameDesc::growable(params, locals, flags)`）：
  可增长操作数帧只预保留局部槽、`max_stack` 视为按需增长，`push_operand`
  在栈顶追加（`max_words` 上限，溢出原子拒绝），`return_frame` 对可增长调用者
  追加返回值并推进 `sp`，`tailcall_frame` 在同槽重建帧并丢弃旧操作数区。
  该模式为无静态 `max_stack` 的 ByteCode 帧接入 VM 准备，同时保留静态预保留帧语义。
- `FrameStack` 操作原语：`push_frame` / `pop_frame`（帧链+局部槽）、
  `push_call`（绑定参数窗口到局部槽前部）、`param_window`/`set_param`
  （参数窗访问）、`return_frame`（弹帧并把返回值推入调用者操作数窗，
  容量先检后弹保证溢出原子性）、`caller`/`frame_at`/`desc_at`（帧链查询）、
  `locals_at`/`local_at`/`local_at_mut`/`operands_at`（按帧深度读取/改写
  局部槽与操作数窗，越界返回 None）、`FrameRegisters { result, error }`
  逐帧结果/错误寄存器（`result`/`set_result`/`take_result`/`error`/
  `set_error`/`take_error`，随压/弹帧与快照恢复，尾调用重置）、
  `tailcall_frame`（复用当前帧槽，保留 `fp/caller_fp`，重置帧体）、
  `unwind_to`（异常展开至指定深度并回收字区）、局部槽与操作数越界检查
  （`FrameStackError::{InvalidDesc, Overflow, Underflow, Empty, Bounds}`）、
  `snapshot`/`restore`（协程挂起/恢复快照）。
- 栈页通过统一 `PageTable::alloc_typed_page(PageKind::Stack, FrameStack)`
  分配；retired 后经 `release_retired`/`reclaim_retired` 显式释放 payload，
  页号单调不复用。

寄存器/帧布局对照（目标映射，非现网已接线）：

| 逻辑帧寄存器/槽 | x86-64 | RISC-V | wasm32（线性栈） |
|---|---|---|---|
| `fp`（帧字区首） | `rbp` | `s0`/`fp` | 帧地址基址 + 页内偏移 |
| `sp`（操作数顶） | `rsp` | `sp` | 线性内存栈顶指针 |
| `caller_fp` | `[rbp]` 保存的旧 `rbp` | 保存的旧 `s0` | 栈页内父帧偏移 |
| `pc: CodeAddr` | 返回地址/RIP 映射到 `(page_no, offset)` | `ra` 映射到页地址 | `(page_no, offset)` 入口表 |
| `locals`/`params` | `fp` 向下局部槽 | `fp` 向下局部槽 | `fp + i*word` 局部槽 |
| 操作数区 | `sp..` 栈顶临时区 | `sp..` 栈顶临时区 | `fp + locals..fp + locals + max_stack` |
| `ns`/`flags` | 帧头保留字 | 帧头保留字 | 帧头保留字 |
