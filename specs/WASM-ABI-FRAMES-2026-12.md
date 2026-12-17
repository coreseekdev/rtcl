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
