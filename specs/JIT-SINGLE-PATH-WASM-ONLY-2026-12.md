# JIT 单一路径 + wasm-only 运行时门禁（2026-12 计划）

> 状态：**B1–B3 已实施**（2026-12-20，commit `8a844b26`）；P4 按用户
> 指示延后到专门分支。本文件保留盘点、契约与分期。
> 前序：`HANDOFF.md` §3；本批已修复 rtcl-jit 5 个既有失败（commit
> `c0fd6259`），全 workspace 测试 EXIT=0。仓库 `feat/wasm-world`。

## 0. 两条要求的原文

1. **只有一条构造 wasm 的路径**：`rtcl-compiler-module` 与 JIT 共享唯一
   emitter 构造入口，不出现分叉实现。
2. **只有 wasm 平台能用 JIT**：运行时 JIT 限定 wasm 平台
   （`cfg(target_family = "wasm")` / `jit-wasm`）；native 仅保留构建
   wasm 产物的 AOT 工具面，或明确测试边界。

## 1. 现状盘点（已核查，非推测）

### 1.1 wasm 构造调用链

```
rtcl-compiler-module (aot-core)
  └─ rtcl_jit::aot::compile_raw
       ├─ "script"      → compile_script_core → emit::compile → pass::run → assemble::run
       └─ "fn|module|app"→ bundle::compile_fn/module/app → bundle::compile_bundle
                                                        → assemble::{build_types,build_imports,
                                                                     emit_unit_bodies,finish_module}

rtcl-jit 运行时 JIT
  └─ exec / proc_exec → crate::classic / crate::fast → bundle::compile_*（同一 bundle）
```

机器真值：
- `Module` 构造点只有两处：`pass/assemble.rs` 的 `assemble::run`（单单元）
  与 `bundle.rs:687` 的 `assemble::finish_module`（多单元）。
- 两者共用同一 `emit_unit_bodies`（L3→函数体）、`build_types`、
  `build_imports`、`finish_module`；**没有第二套指令发射器**。
- 剩余差异仅为**段编排**：单单元导出 `run`(+fast)，多单元导出
  `run`/`proc_main`/`module_entry`/`module_fast_entry` 等——这是
  per-unit 与 bundle 的产物形态差异，不是发射语义分叉。

**结论**：要求 1 在结构上已满足。待补的是「可回归的证明」，不是重构。

### 1.2 运行时引擎与 feature 矩阵

| feature | 引擎/用途 | 目标平台 | 消费者 |
|---|---|---|---|
| `aot-core` | 纯编译（无 wasmparser） | 任意（含 wasm） | `rtcl-compiler-module` |
| `aot` | 编译 + wasmparser 校验/清单 | native | `towasm` CLI |
| `jit-wasm` | JS `WebAssembly` API | **wasm only** | `rtcl-wasm`(浏览器) |
| `wasm-host` | Wasm-in-Wasm 运行时（零 wasmi） | **wasm only（生产）** | `rtcl-wasm`(browser/WASI) |
| `jit-exec` | wasmi 进程内执行 | native（**dev/test only**） | `jitsh`、judge、bench |
| `jit-native` | wasmtime 原生执行 | native（**dev/test only**） | `jitsh --engine native` |

事实：
- 默认 workspace `default-members` **不含** `rtcl-jit`；`rtcl-cli` 不依赖
  `rtcl-jit`。即发布面（tclsh 等价 CLI）本就没有运行时 JIT。
- 生产运行时 JIT 只在 `rtcl-wasm` 的 `jit` feature 下，且实际以
  wasm32 目标构建（`.cargo/config.toml` 为 wasm32-unknown-unknown /
  wasm32-wasip1 / wasm64 配置 table/stack）。
- `jit-exec`/`jit-native` 是差分 oracle 与基准的执行体（judge 三向、
  jitsh、bundle fast 探测、`tests/towasm_roundtrip`）。

**结论**：要求 2 的「生产面」已自然满足；缺的是**硬门禁**，防止
native 构建误开 wasm -only feature，或把 dev 引擎带进发布面。

## 2. 目标契约（建议）

- **C1（构造唯一）**：所有 `.wasm` 产物必须经 `assemble::run` 或
  `bundle::compile_bundle` 之一；二者必须共用 `emit_unit_bodies` 与
  `finish_module`。禁止新增第三个 `Module::new()` 编排点。
- **C2（运行时平台）**：运行时 JIT（编译并执行 guest wasm）只在
  `target_family = "wasm"` 下对最终用户开放；入口为 `wasm-host` /
  `jit-wasm`。
- **C3（native 边界）**：
  - native 允许 `aot`/`aot-core`：只产出 wasm，不执行。
  - native 允许 `jit-exec`/`jit-native`：**仅显式 dev/测试**；不得成为
    任何发布二进制的默认 feature（当前已是如此，需门禁钉住）。
- **C4（失败可见）**：平台/feature 误配时**编译期报错**，不是运行期
  静默回退。

## 3. 建议实施项（按收益/风险排序）

### P1 — 编译期平台门禁（低风险，先做）

1. `rtcl-jit/src/lib.rs`：
   - `#[cfg(all(feature = "jit-wasm", not(target_family = "wasm")))]`
     `compile_error!("jit-wasm 仅用于 wasm 目标")`。
   - `#[cfg(all(feature = "wasm-host", not(target_family = "wasm")))]`
     若允许 native 测试，则改为「必须同时开 dev 标记 feature
     `jit-native-test`」的门；默认 native 直接 `compile_error!`。
2. `rtcl-wasm/src/lib.rs`：`jit` feature 在非 wasm 目标下
   `compile_error!`（该 crate 的 jit 面就是 wasm 运行时）。
3. 保留 `jit-exec`/`jit-native` 在 native 可用，但：
   - Cargo.toml 注释与文档明确「dev/oracle only」；
   - 新增门禁脚本断言 `rtcl-cli`、`rtcl-wasm` 默认 feature 图**不包含**
     `rtcl-jit`（已有事实，写成可回归断言）。

### P2 — 单一路径的可回归证明（低风险）

1. 在 `bundle.rs`/`assemble.rs` 文档顶部写明 C1，并列出唯一共享函数。
2. 新增测试（`crates/rtcl-jit/tests/single_path.rs` 或 golden 内）：
   - 断言单单元与 bundle 对同一 proc 的**函数体字节**一致（用
     `emit_unit_bodies` 产出的 `Function` 序列化后比较，避免导出差异
     噪声）。
   - 或退一步：静态断言 `Module::new()` 只出现在
     `pass/assemble.rs`、`bundle.rs`（CI `rg` 门禁，写进
     `judge/gates/quick-gates.sh`）。
3. 若愿意，把 `assemble::run` 的顶层发射改为复用 bundle 的
   `emit_unit_bodies` 调用（当前已是），仅收敛注释；**不做大重构**
   （单单元与 bundle 的导出布局本就不同）。

### P3 — 文档落账（低风险）

- `specs/WASM-COMPILER-MODULE-2026-12.md` 增「单一构造入口」小节。
- `docs/JIT-WASM-GC.md` 增「运行时平台边界」小节。
- `ARCH-TODO.md` 勾掉两条架构账或标注完成条件。

### P4（可选，需单独批准）— 物理移除 native 运行时引擎

- 删除/停用 `jit-exec`、`jit-native`、`jitsh`、`judge --engine jit`、
  native fast/classic 池。**影响面大**：judge 三向差分、bench、探测、
  towasm_roundtrip 都依赖。建议**不**在本轮做；若确需，先明确替代的
  差分执行体（如 wasm32-wasip1 上跑 `wasm-host`）。

## 4. 分批与验证

| 批 | 内容 | 验证 |
|---|---|---|
| B1 | P1 平台门禁 | `cargo build -p rtcl-jit`（默认/native）通过；`--features jit-wasm` native 必失败；wasm32 + `wasm-host`/`jit-wasm` 通过；`cargo test -p rtcl-jit -j 2` 绿 |
| B2 | P2 单一入口证明 + 门禁 | 新增测试/`rg` 门禁；`cargo test -p rtcl-jit`；`bash judge/gates/quick-gates.sh` |
| B3 | P3 文档 | 无代码 |
| B4（可选） | P4 移除 native 引擎 | 需先定义 judge/bench 替代路径，单独立项 |

内存纪律：所有构建/测试带
`systemd-run --user --scope -q -p MemoryMax=8G`、`-j 2`。

## 5. 需要批准的选择

1. **B1 的 native 语义**：
   - (a) `wasm-host` 在 native 直接 `compile_error!`（最严格，推荐）；
   - (b) 允许 native 但必须显式 `--features wasm-host,jit-native-test`。
2. **是否在本轮做 P4**（物理移除 native 运行时引擎）：建议否。
3. **P2 证明形式**：函数体字节比较测试（强，推荐）还是 `rg` 静态门禁
   （轻）。

批准后从 B1 开始，每批绿色即 commit。

### 已决（2026-12-20）

1. B1：native 直接 `compile_error!`（选项 a）。
2. P2：函数体字节比较测试（`single_unit_and_bundle_share_function_bodies`）。
3. P4：本轮不做，留专门分支移除 native 运行时引擎。
