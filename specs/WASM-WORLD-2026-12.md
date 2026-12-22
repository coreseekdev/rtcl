# WASM 世界分支：独立 stdlib wasm / 调试变体 / 模块 epoch 热替换 / 独立 world state

> 分支：`feat/wasm-world`（worktree `/home/nzinfo/src.note/rtcl-wasm-world`）
> 状态：机制落地 + 测试/构建链可复跑。设计参考 `/home/nzinfo/src.wasm`：
> **clever-wasm**（零导入自校验 wasm、validator/fuel-metered VM、自宿主
> 模块边界）、**ChezScheme**（runtime 与 boot 文件分离、可重建 boot 产物）、
> **unkernel**（wasm-in-wasm / 直接表调用）、**wasmtime/WNJR/kido-wasm/**
> **wasm-micro-runtime**（验证器、快照/状态隔离、可移植产物契约）。
> 关联：`docs/MODULARIZATION.md`（dynmod 侧模块 ABI）、
> `docs/JIT-WASM-GC.md`（ABI v2 / value 表示 / epoch 守卫）、
> `TASK-JIT-WASM.md`（JIT 暂停、epoch 接 Tier1 bump）。

## 0. 四个目标与落地位置

| 目标 | 落地 |
|---|---|
| ① 引擎本体是 wasm；stdlib 以 zipfile 形式给出，且 stdlib 本身是**单独构造的 wasm** | `crates/rtcl-stdlib-module`（独立 `no_std` cdylib，零导入，`wasm32-unknown-unknown`）+ `rtcl-stdlib-module/build.rs` 内嵌 Tcl 9.1 `tcl_library` 脚本与 wasm 预置层脚本；`rtcl-pkg pack-stdlib` 产出确定性 stored-zip `pkg/rtcl_stdlib.zip`（`rtcl.package` manifest + `stdlib.wasm`/`stdlib.debug.wasm` + `tcl_library/` + `lib/` 源脚本）。引擎 `crates/rtcl-wasm` 仍是单独 wasm（`pkg/rtcl_wasm_bg.wasm`）；`rtcl_new_handle_bare`（`newBare`）跳过引擎内嵌 ui/http/log/rules 词表，由 `RtclWorld` 从 zip 里的独立 stdlib wasm 取脚本初始化。 |
| ② Tcl 构造的 wasm 可调试：带符号/不带符号两版 | `rtcl-stdlib-module` 原始产物保留 `name` + Rust/LLVM `.debug_*`；`rtcl-pkg` 追加 `rtcl.debug v1` 文本 custom section 再调用 `strip` 生成**同一 code/data 字节**的无符号版（`rtcl-world::debug::strip_debug_sections` 只删 `name`/`.debug_*`/`external_debug_info`/`rtcl.debug` 等调试 custom section，保留 `rtcl.manifest`）。`rtcl-jit` 新增 `EmitConfig::debug_info`：bundle 发射标准 `name` 段（函数下标→导出名映射）与 `rtcl.debug` 段（proc/export/source line/site 命令文本），`towasm --debug` 可产出带符号 AOT 模块。工具：`rtcl-pkg inspect|verify|strip|debug-info|resolve`；JS：`readDebugMap`/`readFunctionNames`/`resolveWasmFrame`/`world.debugMap`。 |
| ③ 类 Smalltalk 的模块热更新/热替换（epoch 机制） | `rtcl-world::epoch::ModuleRegistry`：`stage`（候选版本在 `world_epoch+1` 下暂存，ABI/engine ABI/kind 变更拒绝）→ `commit`（原子切 active，旧版标 retired）→ `rollback`；`CallToken`/`begin_call`/`end_call` 记录在飞调用，旧代在 `active_calls == 0` 时静默 reap；`is_stale`/`epoch_stale` 提供代际守卫信号。引擎侧新增 `Interp::bump_epoch()`（`InvalidationReason::Sweep` 的宿主面），commit 时 bump Tier1 折叠代，使旧字节码单元与 JIT call site（`code.epoch == tier1_epoch` 守卫）失效重编译。JS `RtclWorld`：模块 Tcl 命令经 `registerWasmModule` 包装为 `_wasm_dynmod_call slot op {*}$args`，表槽在 commit 时重绑到新代 `rtcl_mod_call`，替换不改变 Tcl 命令身份；`stageModule`/`commitModule`/`replaceModule` + `migrate` 回调 + epoch/generation/stats 元数据；旧 js wasm 实例在 dry 后释放引用。 |
| ④ 方便、独立的 world state | Rust `rtcl_world::World` 与 JS `RtclWorld`：每个 world 拥有自己的 `Interp`/`RtclHandle`、独立输出缓冲（Rust `WorldConsole` + `console_override` 路由；JS per-handle handler 桶）、确定性虚拟时钟（`WorldClock`：sleep 推进时间不阻塞）、独立 `ModuleRegistry` 与命令代理。状态用**相对 boot baseline 的可移植 Tcl delta 脚本**（`rtcl_world::snapshot`）表达：变量/数组/proc/命名空间/默认参数与 body，支持 baseline 实体删除的回放；`snapshot()`、`fromSnapshot`/`from_snapshot`、`restoreState`、`fork()`/`fork` 在独立存储上重建并互不影响。 |

## 1. 包格式（`rtcl-world::package` + `www/world.js`）

- 确定性 stored-zip（method 0、零时间戳、UTF-8 名、CRC32），Rust 与 JS
  各自实现读写并互相校验；不接受加密/压缩条目。
- 清单 `rtcl.package`（行式 `key=value` + `wasm/script/command` 记录，文本块头
  `rtcl-package v1`）声明：`name/version/kind/engine_abi/module_id/module_abi`、
  wasm 变体（`flavor/path/size/crc32/fnv/debug_symbols`）、脚本表
  （`path/role/size/crc32`）、`init` 脚本序、命令表（`name/op`）、meta。
- 校验（两侧同构）：名字/版本/kind、ABI 非零、至少一个 release 变体、
  每个 wasm 的 `\0asm` magic + size/crc/fnv、每个脚本 size/crc、init 脚本
  存在；调试变体与 release 变体只允许在调试 custom section 上不同。
- 内容哈希：对排序后的（路径、0、长度、字节）+ 清单文本做 FNV-1a 64，
  Rust `Package::content_hash` 与 JS `packageContentHash` 同算法。

## 2. 独立 stdlib wasm 与 ABI

- `crates/rtcl-stdlib-module`：独立 workspace（`[workspace]`），
  `crate-type=cdylib`，`#![no_std]` 无分配器；`build.rs` 打包
  `crates/rtcl-vm/tcl-stdlib` 的 `*.tcl`/`tclIndex`/`VERSION` 与
  `rtcl-vm/src/{rtcl_ext,ui,http,log,rules}.tcl`（`lib/` 前缀）成静态
  blob/index；Cargo release profile `lto + opt-level=z + debug=true +
  strip=none`（原始构建带 name/DWARF，工具再派生 stripped release）。
- 导出（零 JS 直调表槽 ABI）：`rtcl_module_abi() -> i32`（v1）+
  `rtcl_mod_call(op) -> i32`；参数/结果经 `rtcl` guest 导入
  (`rtcl_arg_count/arg_len/arg_byte/out_byte`) 流式收发，无 envelope 导出。
- ops（op id = FNV-1a 32 哈希）：`version`、`manifest`、`list`、`read <path>`；
  输出记录以 `\n` 连接。
- manifest 命令表经 `allocWasmSlot` + `rawExports.__indirect_function_table`
  槽位 patch + `registerWasmModule` 暴露为 Tcl 命令：
  `stdlib::version/info/list/read`。`init` 列出 `lib/ui.tcl http log rules`
  （引擎 `rtcl_new_handle_bare` 未内嵌加载它们），由 World 直接读取包内
  脚本文件求值。旧 JS envelope 路径（`alloc`/`rtcl_mod_exec`/`res_ptr`/
  `res_len`/`callModuleOp`）已删除。
- 大体积数据目录（`tzdata/encoding/msgs`）暂不入 wasm-world stdlib 包；
  它们是 native/完整包扩展面。

## 3. 调试变体细节

- `rtcl-world::debug`：§wasm 分段解析（id + unsigned LEB）；
  `custom_section_names`/`has_debug_sections`/`strip_debug_sections`/
  `append_custom_section`/`attach_debug_info`/`DebugMap::{encode,parse,from_wasm}`/
  `function_names`/`resolve_function_index`。
- 调试 custom section 集合：`name`、`.debug_*`/`.zdebug_*`、
  `external_debug_info`、`sourceMappingURL`、`rtcl.debug`、`rtcl.sourcemap`。
  `rtcl.manifest` 与 `producers`/`target_features` 等功能 section 保留。
- `rtcl.debug v1` 文本：
  ```
  rtcl.debug v1
  module=<unit>
  kind=fn|module|app|stdlib
  abi=0x00020000
  profile=debug
  entry kind=proc|top|script name=<Tcl名> export=<wasm导出> export_fast=<-> source=<-> line=N line_end=M
  site entry=<Tcl名> source=<-> line=N command=<转义后的命令文本>
  ```
  值转义 `\\ \n \r \t`；`command=` 取该行余下全部内容。
- `rtcl-jit/bundle.rs` 在 `cfg.debug_info` 为真时收集函数下标映射，输出
  标准 `name` section 的 function-names 子段（id=1）与 `rtcl.debug`；
  默认 `debug_info=false` 保持既有 golden/体积行为。`rtcl-jit::aot` 暴露
  `*_with_config`，`towasm --debug` 打开。
- 工具：`rtcl-pkg inspect <zip|wasm>`、`verify <zip>`（校验 CRC/ABI/两变体
  code-data 等价）、`strip in out`、`debug-info wasm`、`resolve wasm idx`。

## 4. Epoch 与热替换语义

```
stage(id, version, kind, hash, abi, engine_abi, debug)
    -> proposed_epoch = world_epoch + 1（ABI/engine ABI/kind 变更拒绝）
commit(id)
    -> active' = staged; old.retired = true
    -> world_epoch += 1; generation += 1
    -> Interp::bump_epoch()  // 旧 ByteCode/JIT 入口与回边守卫失配
    -> old.active_calls == 0 ? 立即 reap : 进 retired（等 end_call）
rollback(id) -> 丢弃 staged，active 不变
begin_call(id) -> CallToken { id, epoch=active.epoch }
end_call(token) -> 命中 retired 且计数归零则 reap
is_stale(token) / epoch_stale(id, expected) -> 代际守卫信号
```

- **不换命令身份**：模块 command 由一次 `registerWasmModule` 包装承载
  (`_wasm_dynmod_call slot op {*}$args`)，表槽在 commit 时重绑到新代
  `rtcl_mod_call`；Tcl 侧 `rename`/`proc` 编译缓存/字节码单元调用点不需
  因命令名变化重建（epoch bump 负责让折叠/缓存的旧代失效）。旧代实例在
  `retired` 中保持注册槽位/metadata，待安全回收时清引用，`stats.reaped`
  计数。
- **热迁移钩子**：JS `commitModule/replaceModule` 的 `migrate({world,
  moduleId, from, to, epoch})` 在 active 切换、新 init 脚本加载后调用，
  可读写 world state 做 Smalltalk 式数据迁移。
- **错误路径**：包 module_id 不匹配、kind/ABI/engine ABI 变化、压缩/加密/
  篡改 zip、release 缺失均拒绝 staging（active 不受影响）；`rollback` 幂等。
- Rust `World` 的模块面同构（`stage_module`/`commit_module`/
  `install_module`/`rollback_module` + `begin_call/end_call`），commit 内
  联动 `self.interp.bump_epoch()`；`ModuleRegistry` 也可独立单测。

## 5. World state

- **隔离**：`World::new(id)` 构造独立 `Interp`，安装 `WorldClock`（起点
  0ms，`sleep` 推进虚拟时间返回 `Ok`）与 `WorldConsole`（stdout/stderr
  分桶）；`Interp::set_console` 置 `console_override`，原生 `io` 构建的
  `puts` 也在注入自定义 console 时走 HostConsole（默认 NativeConsole 仍
  走原通道栈，判官逐字节不变）。JS `RtclWorld` 每个 handle 独立回调桶 +
  自己的 `_output` 缓冲，`onOutput` 只监听本 world。
- **快照**：`rtcl_world::snapshot` 用 `apply` 匿名作用域遍历命名空间树，
  采集 `info vars`（标量/数组）与 `info procs`（args/default/body），
  捕获脚本自身保存/恢复 `errorCode/errorInfo` 不污染状态。`capture_delta`
  对比构造时 baseline，只输出新增/变化的记录，并对 baseline 中已删除的
  变量/proc 生成 `unset -nocomplain`/`rename ... ""` 清理命令。恢复脚本
  是普通 Tcl 脚本（`restore` 求值），可跨 native ↔ wasm（batched 字符串）。
- **API**：Rust `World::{eval, snapshot, restore_state, fork, from_snapshot,
  output/take_output/clear_output, clock, interp/interp_mut, modules, ...}`；
  引擎 wasm-bindgen 面 `RtclHandle::{world_epoch, world_bump_epoch,
  world_mark_baseline, world_snapshot, world_restore}` + 自由函数
  `rtcl_new_handle_bare`；JS `RtclWorld.{create, fromSnapshot, eval,
  snapshot, restoreState, fork, installModule, stageModule, commitModule,
  rollbackModule, replaceModule, modules, moduleEpoch, stats, output,
  takeOutput, onOutput, debugMap, resolveWasmFrame, functionNames}`。
- **已知边界**：快照覆盖标准 Tcl 变量/数组/proc/命名空间定义与删除；
  channel、trace、coroutine 栈、OO 对象内部状态（超出其命名空间/proc 的
  部分）不序列化；模块 wasm 实例由 host 重新按包实例化（`fromSnapshot`
  校验当前包版本/哈希；JS `fork` 目前复制 Tcl 状态与主包，额外热替换过的
  模块需由宿主重新安装）。`from_snapshot` 的模块 epoch 在新 world 重新
  分配（快照保留元数据；epoch 是 world 局部代际，不是全局时间）。

## 6. 构建与验证

```bash
# 独立 stdlib wasm + zip 包 + probe v1/v2（在 crates/rtcl-wasm 下）
cd crates/rtcl-wasm && ./build.sh --world
# 产出：pkg/rtcl_wasm_bg.wasm（引擎）、pkg/rtcl_stdlib.zip、
#       pkg/world/{stdlib.wasm,stdlib.debug.wasm,rtcl.package,probe-v1.wasm,probe-v2.wasm}

# 原生单测（包/调试/epoch/world/snapshot）
cargo test -p rtcl-world --lib
# JIT 调试 bundle 发射
cargo test -p rtcl-jit --lib bundle::tests::debug_variant_emits_name_and_source_map_sections
# Node world 套件（独立 stdlib wasm、双变体、热替换 epoch、快照/fork、调试回查）
node crates/rtcl-wasm/test-world.mjs
# 既有引擎回归
node crates/rtcl-wasm/test.js && node crates/rtcl-wasm/test-worker.mjs
# 工具自检
target/debug/rtcl-pkg verify crates/rtcl-wasm/pkg/rtcl_stdlib.zip
target/debug/rtcl-pkg debug-info crates/rtcl-wasm/pkg/world/stdlib.debug.wasm
```

本次实测：`rtcl-world --lib` 17/17、`test-world.mjs` 100/100、
`test.js` 26/26、`test-worker.mjs` 3/3、`rtcl-wasm --lib` 4/4；
`rtcl-pkg verify` OK（stdlib 9.1.0，41 文件，2 wasm 变体）；
strip 后与 release 变体逐字节相同（726886 → 690102 B）。

## 7. 关键文件地图

- `crates/rtcl-world/src/{package,debug,epoch,snapshot,world,lib}.rs`
  + `src/bin/rtcl-pkg.rs`
- `crates/rtcl-stdlib-module/{Cargo.toml,build.rs,src/lib.rs}`
- `crates/rtcl-world-probe/{Cargo.toml,build.rs,src/lib.rs}`
- `crates/rtcl-jit/src/{pass/mod.rs,bundle.rs,aot.rs,bin/towasm.rs}`
- `crates/rtcl-vm/src/interp/mod.rs`（`Interp::bump_epoch`）+
  `interp/components.rs`/`interp/commands/io.rs`（console_override）
- `crates/rtcl-wasm/{src/lib.rs,Cargo.toml,build.sh,www/world.js,test-world.mjs}`
- `Cargo.toml` / `perf-lint.toml`（新 crate 入 workspace、perf-lint
  excluded 登记）/ `Cargo.lock`
