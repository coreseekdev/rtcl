# WASM 编译/启动速度与运行速度优化

> 分支：`feat/wasm-world`（承接 `WASM-WORLD-2026-12.md` 的 world/包/模块机制）
> 目标：从架构上降低 wasm 引擎与 world 的**编译/启动延迟**和 Tcl 热路径**运行开销**，
> 并保留可复跑的前后对照基准。参考 `/home/nzinfo/src.wasm`：
> **clever-wasm**（零导入 wasm 边界/自校验、表直调与字节码执行）、
> **ChezScheme**（boot 文件与 runtime 分离、编译产物跨运行复用）、
> **wasmtime / WNJR / wasm-micro-runtime**（WebAssembly.Module 复用、流式/预热
> 编译、tiering 启动权衡），以及 V8 在 wasm-opt 优化级别与 Liftoff/TurboFan
> tiering 上的实测（`-Oz/-O1/-O2/-O3` 对稳态运行时长收益在噪声内，默认
> Liftoff+tiering 启动显著快于 `--no-liftoff`）。因此本批不把时间花在重复
> 跑 Binaryen 优化级上，而是消除重复编译/重复校验/重复启动求值与解释器
> 每次调用的堆分配。

## 1. 架构改动

### 1.1 World 启动/编译管线（JS + 引擎协作）

| 问题（改前） | 架构改法 | 位置 |
|---|---|---|
| 每次 `RtclWorld.create`/`stageModule`/`installModule` 对 2MB zip 用 BigInt 逐字节算 FNV-1a 64，单次 ~375–405ms CPU | **32 位双 lane FNV**：素数 `0x100000001b3` 拆 hi/lo + 16 位 limb，普通 Number/int32 精确运算，无 BigInt；`packageContentHash` 改为增量 update，不再拼大数组 | `www/world.js` `Fnv64` |
| 同一包反复 parse 仍重复读 zip/校验/求内容哈希 | **双层包缓存**：`WeakMap` 按原始 bytes 对象身份 O(1) 命中；`Map` 按 `len:fnv` 指纹命中（32 条 LRU 淘汰），命中时回填 WeakMap。移除 `create`/`stageModule`/`installModule` 前的 `.slice()` 以免破坏身份缓存 | `parsePackage` / `RtclWorld` |
| 每次 `WebAssembly.instantiate(bytes)` 重复编译同一 stdlib wasm | **模块编译缓存**：`MODULE_CACHE` 按 `module_abi:contentHash:debug` 缓存 `Promise<WebAssembly.Module>`（64 条，失败自动剔除并保留原错误文案）；world 创建只 `new WebAssembly.Instance(compiled)`；导出 `precompilePackage(bytes,{debug})` 供后台/首屏前预热 | `compilePackageModule` / `precompilePackage` |
| world 包 init/prelude 脚本每次用普通 `exec` 求值，不能进进程级编译快照窗口 | 引擎新增 `RtclHandle.evalPreludeScript(code)`（`Interp::eval_prelude_script`：保存/设置/恢复 `in_rt_prelude`，异常安全），JS `_evalInitScript` 优先调用；`load_ui/load_http/load_log/load_rules` 也统一走该窗口。复用已有 `boot_snapshot`（Chez boot 文件思路）：字节码每进程编译一次，每个 world 只重放副作用，实例隔离不变 | `rtcl-vm/src/interp/mod.rs`、`rtcl-wasm/src/lib.rs`、`world.js` |
| 每个新 world 都跑一遍完整 Tcl 自省脚本生成 snapshot baseline | 新增 `RtclHandle.worldMarkBaselineCached(key)` + `rtcl_world::snapshot::capture_all_cached`：线程局部模板缓存（key = engineAbi + 按安装序的 active 模块 id/contentHash/initLoaded 形状，空 key 旁路，上限 64），首个 world 计算、后续 world 克隆模板；`capture_all` 也走 `eval_prelude_script` 复用捕获脚本字节码 | `rtcl-world/src/snapshot.rs`、`rtcl-wasm/src/lib.rs`、`world.js` |

关键正确性点：

- 基线模板键包含 `autoLoad` 状态（`!noinit`）与模块顺序：`autoLoad:false` 的
  world 不会误用已加载 init 脚本世界的 baseline；`worldMarkBaselineCached`
  的 key 由宿主/JS 显式给出，旧引擎无该导出时 `world.js` 回退
  `worldMarkBaseline` / `exec`。
- 包缓存把已解析包视为不可变；内容校验仍由 `verifyPackage` 在首次解析时
  完整执行（size/CRC/FNV/magic/变体等价/脚本 CRC/ABI），缓存只跳过重复计算。
- 旧代模块/包热替换仍走 `stageModule`→`commitModule`/`replaceModule` 与
  `worldBumpEpoch`，与 `WASM-WORLD-2026-12.md` 的 epoch/retired 语义一致。

### 1.2 解释器热路径（wasm 运行速度）

针对 proc 调用与命令分派中“每次调用都分配/复制字符串”的路径做零堆分配化：

1. `Interp::with_sym_str`：proc / ensemble 分派取符号名时不再
   `syms.borrow().get(id).to_string()`；≤64B 的名字拷入栈上缓冲，>64B 才
   回退堆 `String`，并保持先释放 `syms` RefCell 借用再调用闭包。
2. `dispatch_values_body` 的 Proc/Ensemble 缓存命中臂合并为一个
   `with_sym_str` 闭包，去掉了原先 `key_str`/`ens_str` 两份临时堆字符串与
   重复复制；解析失败仍按旧路径穿透。
3. `call_proc` 计算定义命名空间 epoch 时直接借用 `syms` 取 `&str` 查
   `ns_epochs`，不再先 `to_string()`。
4. `inline_catch_dispatch` / `inline_try_dispatch` / `inline_builtin_level_skip`
   的“当前命名空间是 `::`”检查改为 `self.current_namespace == self.ns_root`
   （SymId 整数比较，免 RefCell/字符串比较）。
5. `note_builtin_ensemble_cmd_count` 用字节扫描 `util::ns_leaf` 取代
   `rsplit("::").next()`。
6. `eval_prelude_script` 同时是上述 boot 快照窗口的公开入口（异常时也恢复
   `in_rt_prelude`），`load_ui` 原先手动置位也统一收口。

### 1.3 构建编译速度（`--fast` 迭代轨）

`[profile.wasm-fast]`（继承 release：`opt-level=1`、`lto=false`、
`codegen-units=16`、`debug=false`）用于日常改码的快速迭代；
`./build.sh --fast` 选择该 profile 并默认 `WASM_NO_OPT=1` 跳过 wasm-bindgen
后的 Binaryen `-Oz` 二次优化（显式 `WASM_NO_OPT=0` 可强制开启）。与
`--world`/`--wasi`/`--size` 等轨道正交；发布与性能门禁仍使用 `release`
（opt3 + fat LTO + codegen-units=1 + wasm-opt -Oz）。

## 2. 实测（Node v22.23.2，Linux x64；release 引擎 3,579,644 B）

> 环境说明：共享构建机有其它任务（观测期间 load average ~20–33），故运行态
> 使用同进程交替 A/B 的中位数并同时记录 CPU 时间；启动态为 release 包重复
> 中位数。完整脚本见 `bench/scripts/wasm_perf.mjs`。

### 2.1 编译/启动/热替换：改前（`c0807cc2`）vs 改后（同 zip 包）

对照方法：在同一进程中加载旧/新 `world.js` 与各自对应引擎（旧引擎由
`/tmp/rtcl-perf-ref` @ `c0807cc2` 构建），对同一份 `rtcl_stdlib.zip`
（2,111,064 B，content hash `87502093a0593a46`）交替测量。

| 指标（中位数） | 改前（BigInt FNV / 无缓存） | 改后 | 变化 |
|---|---:|---:|---:|
| `parsePackage` 冷解析（新 bytes 副本，含完整校验/内容哈希） | 375–405 ms CPU（415–440 ms wall） | 10.8–12.1 ms | **~32–35× 更快** |
| `parsePackage` 同 bytes 对象重复解析 | 374–377 ms CPU | ~0.005 ms（O(1) 身份命中） | **数万× / 免重算** |
| `parsePackage` 相同内容不同副本 | ~375 ms | ~11 ms（指纹命中，免 zip 解析/内容哈希） | **~34×** |
| `RtclWorld.create`（含 handle、init、baseline） | 456–521 ms wall | 15.0–15.3 ms（warm process；冷首 world 多付一次 baseline 捕获） | **~30×** |
| `replaceModule` 同包热替换 | 385–404 ms wall | 0.46–10.5 ms | **~37× 以上** |
| `snapshot()` delta 捕获 | 28.7–33.6 ms wall | 13.7–26.6 ms | 同量级（baseline 缓存省的是建 world 时的整表捕获） |

`wasm_perf.mjs` 最终 release 取样（Node v22.23.2；右侧为同次运行）：

- `engine_bytes` 3,579,644；`WebAssembly.compile` 12.26 ms；wasm-bindgen
  init 26.79 ms；首次 handle+expr 60.45 ms；new handle default 7.35 ms /
  bare 2.35 ms。
- world：`parse_package_cold_ms` 10.84、`parse_package_ms` 0.00、
  `precompile_package_ms` 0.01、`world_create_ms` 15.03、
  `replace_module_same_pkg_ms` 10.46、`world_snapshot_ms` 13.70。
- 稳态 Tcl 运行（wall median ms）：arith 35.13、fib 16.97、list 6.12、
  dict 6.84、str 3.46、var 20.77。

### 2.2 运行速度 A/B（旧引擎 `c0807cc2` vs 新引擎）

同进程装载两套 wasm-bindgen 模块，预热后交替执行 `bench/cases/*.tcl`，
9 轮取墙钟/CPU 中位数。典型两轮结果（新/旧，wall 比值 <1 为新更快）：

| case | 第一轮 CPU 比 | 第一轮 wall 比 | 第二轮 CPU 比 | 第二轮 wall 比 | 结论 |
|---|---:|---:|---:|---:|---|
| `proc_fib.tcl`（proc 递归调用热点） | 0.900 | 0.893 | 0.920 | 0.938 | **稳定快 ~8–10%** |
| `arith_loop.tcl` | 0.982 | 0.982 | 0.953 | 0.956 | 中性到小幅收益（噪声内） |
| `list_ops.tcl` | 0.989 | 0.970 | 0.894 | 0.878 | 噪声内/小幅 |
| `dict_ops.tcl` | 0.973 | 0.987 | 1.098 | 0.904 | 噪声内/小幅 |
| `string_build.tcl` | 1.072 | 0.930 | 0.985 | 0.944 | 噪声内（≈不变） |
| `var_incr.tcl` | 1.009 | 1.002 | 1.030 | 1.030 | 噪声内（≈不变） |

解释：本批解释器改动全部落在 **proc/ensemble 命令分派与帧建立** 的
临时字符串分配上，因此递归 proc 密集的 `fib` 稳定受益；循环/列表/字典
负载主体是已编译槽 op 与内建子命令，不经过被改分派臂，预期接近中性。
没有宣传为“所有负载都加速”。

### 2.3 构建时间：release vs `--fast`（同一 worktree/机器，空 wasm release 目标）

| 构建 | 命令 | 墙钟（`time`） | 产物 raw / 发布 wasm / gzip | 稳态运行对比 |
|---|---|---:|---|---|
| release | `./build.sh --world`（Cargo release 重新编译 1m37s + wasm-bindgen + wasm-opt -Oz） | **110.57 s** | 4,547,958 / 3,579,644 / 1,397,692 B | 基准轨 |
| 快速迭代 | `./build.sh --fast --world`（Cargo wasm-fast 32.0s，跳过 wasm-opt） | **36.58 s** | 5,622,112 / 4,882,532 / 1,574,820 B | 快速取样比 release 慢约 7–41%（arith 38.4 vs 34.4 ms、fib 18.1 vs 15.4 ms、list 9.0 vs 6.4 ms 等，受共享机负载影响，但量级明确） |

即 `--fast` 冷构建墙钟约 **3.0×** 于 release；体积/稳态运行略退，仅用于
改码迭代/本地验证，不替代发布轨。

## 3. 可复跑基准

```bash
# 在 crates/rtcl-wasm 下先构建 release 包（含独立 stdlib zip）
./build.sh --world
# 人读表格或 --json 单行
node ../../bench/scripts/wasm_perf.mjs --pkg pkg
node ../../bench/scripts/wasm_perf.mjs --pkg pkg --json
# 与旧包对照（任意两个 pkg 目录）
node ../../bench/scripts/wasm_perf.mjs --pkg /path/to/old/pkg
# 快速迭代构建
./build.sh --fast
```

`wasm_perf.mjs` 的指标：`WebAssembly.compile` / wasm-bindgen init / 首次
与稳态 handle（default 与 bare）、`bench/cases/*.tcl` 的 wall+CPU 中位数、
world 冷/暖 `parsePackage`、`precompilePackage`、`RtclWorld.create`、
同包 `replaceModule`、`snapshot`。

## 4. 验证结果（本次提交前）

- `node crates/rtcl-wasm/test-world.mjs`：**111 passed, 0 failed**
  （新增 FNV 向量、身份/指纹包缓存、`precompilePackage`、`evalPreludeScript`
  副作用、`worldMarkBaselineCached` 导出、`autoLoad:false` 不会误共享
  baseline 模板断言）。
- `node crates/rtcl-wasm/test.js`：**26 passed, 0 failed**（release 包）。
- `node crates/rtcl-wasm/test-worker.mjs`：**3 passed, 0 failed**。
- `node judge/crash-wasm.mjs`：**ALL PASS (52)**。
- `cargo test -p rtcl-world --lib`：17 passed。
- `cargo test -p rtcl-jit --lib bundle::tests`：6 passed。
- `cargo test -p rtcl-vm --lib`：952 passed。
- `cargo test -p rtcl-wasm --lib`：4 passed。
- `target/debug/rtcl-pkg verify crates/rtcl-wasm/pkg/rtcl_stdlib.zip`：OK。
- `./build.sh --fast --world` 与 `./build.sh --world` 均成功，快速包通过
  `test.js`/`test-world.mjs` 冒烟。
- `cargo fmt --check`（改动 Rust 文件无 diff）/ `node --check`（改动 JS/MJS）
  通过；`bash judge/gates/perf-lint.sh --allow-policy-edit`：**report rc=0**
  （本次未改 `perf-lint.toml`，ack 沿用上一提交的 `rtcl-world` excluded
  登记）。

## 5. 改动文件地图

- `crates/rtcl-wasm/www/world.js`：`Fnv64` 双 32 位 lane、增量
  `packageContentHash`、`PACKAGE_WEAK`/`PACKAGE_CACHE`、`MODULE_CACHE`、
  `compilePackageModule`、`precompilePackage`、`_evalInitScript`、
  `_baselineKey`/`_markBaseline`（含 `initLoaded` 形状位）、去掉热路径
  `.slice()`。
- `crates/rtcl-wasm/src/lib.rs`：`RtclHandle::{evalPreludeScript,
  worldMarkBaselineCached}`。
- `crates/rtcl-world/src/snapshot.rs`：`capture_all` 走预置窗口、
  `capture_all_cached` 进程级 baseline 模板缓存。
- `crates/rtcl-vm/src/interp/{mod,eval,call,util}.rs`：`eval_prelude_script`
  公开入口与 load_* 收口；`with_sym_str` 栈缓冲、Proc/Ensemble 命中臂合并、
  ns epoch 无 String 查找、`ns_root` SymId 判等、`ns_leaf`。
- `Cargo.toml`：`[profile.wasm-fast]`。
- `crates/rtcl-wasm/build.sh`：`--fast` 参数、默认跳过 Binaryen、用法说明。
- `bench/scripts/wasm_perf.mjs`：可复跑编译/启动/运行/world 基准。
- `crates/rtcl-wasm/test-world.mjs`：缓存/API/autoLoad baseline 断言。
- `specs/WASM-PERF-2026-12.md`、`crates/rtcl-wasm/README.md`：文档。
