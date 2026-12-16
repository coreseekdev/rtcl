# rtcl — 浏览器可嵌入的 Tcl 解释器（Rust）

轻量、跨平台的 Tcl 兼容解释器，主目标为 **浏览器 WASM VM**，同时覆盖
原生嵌入式场景。**对标 Tcl 9.1**（oracle：tclsh 9.1.0，官方 release
[core-9-1-0](https://github.com/tcltk/tcl/releases/tag/core-9-1-0)，
参考源码与本地构建见 `.refer/tcl910/`）：判官 `bash judge/run.sh`
对 9.1.0 逐字节比对——当前面与缺口账见
[docs/ACCEPTANCE.md](docs/ACCEPTANCE.md)，8.6→9.1 迁移任务见 TODO.md
「对标迁移」。历史基线是对 tclsh 8.6.17 建立的（`JUDGE_ORACLE=tclsh`
可复跑）。性能关键路径已达到或超过 tclsh。生产就绪状态见
[docs/PRODUCTION.md](docs/PRODUCTION.md)。

## 特性

- **对标 Tcl 9.1（core-9-1-0）**：judge 语料对 tclsh 9.1.0 逐字节
  判定（语料提取自 9.1.0 官方测试套件，期望运行期求值，数量以
  `bash judge/run.sh` 输出为准）；语义全集含 namespace、TclOO、
  dict、expr 宽化、channel 等；残余 9.1 语义差按缺口账清偿（
  [docs/ACCEPTANCE.md](docs/ACCEPTANCE.md)）
- **双引擎**：字节码 VM（主）+ 树遍历（语义回退），`judge/sweep.sh`
  双引擎差分 0 分歧
- **通道 / I/O**：io.test 481/0（tclIO.c 阶段机、fcopy 方向律、事件泵、
  TIP#398 退出冲刷）；Tcl 9 byte-array 双表示（binary/`\x` 字节身份）
- **zlib**：预设字典（FDICT）全链路；miniz_oxide fork + vendor
  （`vendor/miniz_oxide`，0.9.1 + deflate/inflate 字典历史），
  zlib.test 68/4（余 4 为 deflate 布局与系统 zlib 的字节差）
- **WASM 主目标**：wasm-bindgen 绑定（exec / JS 命令注册 / puts 路由 /
  实例隔离），node 测试套件（`node test.js`）；三轨构建全绿：
  wasm32-unknown-unknown 默认轨、Core Profile（`--core`）、
  wasm32-wasip1（`--wasi`）；原生外部能力（iconv 宽表编码、libc
  本地时区）均为**可选 feature**，wasm 构建不依赖任何外部 C 库
- **性能**：基准 oracle 为 tclsh 9.1.0（2026-11-26 起）——逐面对比
  数字与负结果台账见 bench/BASELINE.md（关键路径已达到或超过 tclsh）；
  历史微基准数字是 tclsh 8.6.17 时代建立，9.1 全套重测列 TODO
  「对标迁移 T9」
- **高性能 Rust lint 体系**（submodule
  [coreseekdev/rust-perf-lint](https://github.com/coreseekdev/rust-perf-lint)）：
  L1 Clippy 严格规则（禁 `Rc`/`Arc`/`RefCell`/SipHash/`LinkedList`/`Box::leak`、
  64B `Result` Err 上限、16B Copy 按值传参）+ L2 syn AST 检查器
  `PERF001`–`PERF018`（`Rc<str>`、双重堆间接、散落堆对象集合、小对象堆化、
  查表临时串、循环内正则/stdio/`format!`、UTF-8 陷阱、Cache Line 标签）+
  L3 `perf-guard` 零依赖 no_std crate（64B Cache Line 对齐宏、4B `SymId`
  零泄漏 `StringArena`/`PoolArena`/`DenseArena`）。入口：
  `bash judge/gates/perf-lint.sh --self-test` / `--mode report|enforce`
- **36 项扩展**：`lambda`/`curry`/`function`/`loop`/`ensemble`/`defer`/
  `json`/`ref`/`flow` 等（经裁定的超出标准 Tcl 部分）

## 快速开始

### 原生构建与运行

```bash
cargo build --release
./target/release/rtcl script.tcl   # 执行脚本（argv[1] 位置参数）
./target/release/rtcl              # tty = REPL；管道 = 执行 stdin 脚本
echo 'puts hello' | ./target/release/rtcl
```

### 可选 raw string 语法（opt-in，默认关闭）

默认解析器与 Tcl 9.1 逐字节一致；需要嵌入代码片段/模板时可按解释器启用
raw string 字面量（不做 `$`/`[]`/反斜杠替换，不折叠换行，不要求花括号配对）：

```tcl
set s """原样文本
$notvar [notcmd] \n { 不配对的花括号也可以
"""
# hash 定界（内容包含 """ 时）：k 个 # —— 开口 " + #^k + ""，闭口 "" + #^k + "
set s2 "#""内容可含 """ 与 $x [cmd]""#"
```

- 启用：CLI 环境变量 `RTCL_RAW_STRINGS=1`；Rust 宿主 `Interp::set_raw_strings(true)`；
  wasm `RtclHandle::set_raw_strings(true)`。关闭：默认 / `0` / `set_raw_strings(false)`。
- 选项按 `ParseOptions { raw_strings }` 显式贯穿解析器、编译器与缓存；
  切换时清空该解释器（并同步已有子解释器）的解析/字节码缓存，默认关闭时行为不变。
- 已知限制：嵌套在普通花括号词（如 `proc p {} { ... }`）内部的 raw 文本仍受
  外层花括号配对约束；需要不平衡花括号时请直接以脚本/字符串形式求值。

### 最小默认构建（default-members）

根 workspace 的 `default-members` 只含 tcl core（ir/parser/unicode/
regexp-spencer/vm/core）+ rtcl-cli（`rtcl` 二进制）+ rtcl-wasm
（web / web designer 依赖面）——裸 `cargo build` / `cargo test` 不再
编译与 core 无关的成员。其余仍在 workspace 里（`cargo build
--workspace` / `-p <name>` 行为不变，门禁不受影响），按需显式构建：

| 内容 | 显式构建 |
|---|---|
| Tk 本地 UI（GTK4/nsh 三件套 + 两个 app） | `cargo build -p rtcl-tk-demo -p rtcl-tk-app-native`，或 rtcl-cli `--features tk`（仅 runtime，无 GTK） |
| expect 自动化 | `cargo build -p rtcl-cli --features expect` |
| native HTTP（reqwest） | `cargo build -p rtcl-cli --features net` |
| JIT | `cargo build -p rtcl-wasm --features jit` / `cargo build -p rtcl-jit` |
| 数据原语（yaml/sha/url） | `cargo build -p rtcl-data` |

防腐剂：`bash judge/gates/minimal-default.sh`（已挂 quick-gates）用
`cargo tree` 断言 cli / wasm 默认依赖图无 opt-in 重物回流。已知边界：
nsh 的 git patch 仍是 workspace 级，Cargo.lock 仍含 Tk/reqwest 条目
（仅解析需要，默认构建不编译它们）。

### 浏览器 WASM

```bash
cd crates/rtcl-wasm
./build.sh            # wasm-bindgen web 目标 -> pkg/
node test.js          # node 测试套件
```

```js
import { RtclHandle } from "./pkg/rtcl_wasm.js";
const tcl = new RtclHandle();
tcl.set_output_handler((s) => console.log(s));
tcl.register_command("js_alert", (msg) => alert(msg));
const result = tcl.exec('puts "hello from Tcl"; js_alert "hi"');
```

### Rust 宿主嵌入

```rust
use rtcl_core::{Interp, Value};

let mut interp = Interp::new();
interp.eval("set x 42").unwrap();
```

## 命令覆盖

核心命令全集：`set`/`puts`/`if`/`while`/`for`/`foreach`/`lmap`/`switch`/
`expr`（含 bignum 宽化）/`proc`/`apply`/`lambda`/`namespace`（完整）/`dict`/
`string`（全子命令）/`list`（全子命令）/`binary`/`chan`/`file`/`exec`/
`clock`/`regexp`/`regsub`/`info`/`uplevel`/`upvar`/`trace`/`catch`/`try`/
`error`/`throw`/`array`/`scan`/`format`/`subst`/`split`/`join`/
`oo::class`/`oo::object`/`oo::define`/`oo::copy`/`self`/`my`/`next` +
36 项扩展。逐命令语义由判官语料钉死。

### rtcl-data（宿主挂载的数据原语，`rtcl_data::register`）

`yaml` · `yaml::decode/encode` · `sha1` · `sha256` · `atomic-write` · `url::normalize` · `url::key` · `url::pubkey`

## 表达式

标准 Tcl 表达式语义：i64 + 自动 bignum 宽化、浮点 Inf/NaN、
字符串比较回退、`abs`/`int`/`double`/`round`/`floor`/`ceil`/`sqrt`/
`pow`/`sin`/`cos`/`tan`/`log`/`exp`/`min`/`max` 等。

## 项目结构

```
rtcl/
├── crates/
│   ├── rtcl-core/     # 解释器核心（命令全集、双引擎、判官钉死的语义）
│   ├── rtcl-ir/       # 字节码指令集 + ByteCode
│   ├── rtcl-parser/   # 解析器 + 字节码编译器（含 peephole 超指令）
│   ├── rtcl-vm/       # Value 表示 + 遗留执行器
│   ├── rtcl-jit/      # JIT 原型（暂停；解释器为主要引擎）
│   ├── rtcl-wasm/     # wasm-bindgen 绑定（浏览器主目标）
│   ├── rtcl-cli/      # 命令行接口
│   └── rtcl-expect/   # expect 风格进程自动化
├── vendor/miniz_oxide # 预设字典 fork（coreseekdev, rtcl-dictionary）
├── judge/             # 判官：tclsh 官方测试提取语料 + 双引擎差分
│   ├── run.sh         #   97 文件逐字节判定（oracle 默认 tclsh9.1）
│   ├── sweep.sh       #   双引擎差分（0 分歧门槛）
│   └── extract/       #   tclsh 测试套件 -> 语料的机械提取器
├── bench/             # 性能台账 BASELINE.md + 基准脚本
├── docs/              # HISTORY（时间线）/ ACCEPTANCE（缺口账）/
│                      # PRODUCTION / DIVERGENCES 等
└── ARCH-TODO.md       # 架构状态账（已完成一行式 + 当前余项）
```

## 高性能 Rust 规范

工程规范全文见 submodule `tools/rust-perf-lint/docs/PERF-LINT-GUIDE.md`。要点：
标识符一律驻留 `Interp::syms` / `OoState.interner`（4B `SymId`，随 Drop 回收），
禁 `Rc<str>`/`Box<str>`/`Box::leak`；热结构 64B Cache Line 对齐或整除对齐 +
编译期断言；大量小对象走 `DenseArena`/`PoolArena`；哈希表统一 FxHash。

## 质量门槛（提交纪律）

```bash
cargo test --workspace                      # 全 workspace 测试
./judge/run.sh                              # 全语料逐字节（oracle 默认 tclsh9.1）
./judge/sweep.sh                            # 双引擎差分（既有 DIFF 名单不新增）
./judge/crash-gate.sh                       # 崩溃/挂起/静默错误探针（judge/crash-probes/）
# wasm 主目标：构建产物后跑同类缺陷（Node，每项一个全新实例）
(cd crates/rtcl-wasm && ./build.sh) && node judge/crash-wasm.mjs
# wasm 主目标：默认特性裁剪，零外部 C 依赖（iconv 不编入）
cargo build -p rtcl-wasm --target wasm32-unknown-unknown
# 关闭可选外部后端（iconv）的 native 构建也必须绿
cargo test -p rtcl-vm --no-default-features --features rtcl_std --lib
```

全绿才可提交；判官/差分必须用刚构建的二进制（防陈旧二进制假绿）。
一次跑全部门禁：`bash judge/gates/quick-gates.sh <tag>`（23 步，约
5 分钟：judge/crash/probes/vm 特性组合/wasm32/minimal-default/
tcl-stdlib/zlib-layout/fcmd（fCmd+unixFCmd）/error/trace/boundaries/perf-lint/fuzz/bench）；`all-gates.sh` 另加 sweep 与
workspace 测试（约 25 分钟）。多 agent 纪律见 `Agent.md`。

## 与标准 Tcl 的差异

已知分歧（8.6 时代口径，全部记录于
[docs/PRODUCTION.md](docs/PRODUCTION.md)）：
rename 遮蔽过程后旧名解析、`interp alias {} name {} target` 形式、
3 条错误信息帧计数微差。另有 36 项经裁定的扩展超出标准 Tcl。

**递归/嵌套上限按平台定**（安全，不是语义分歧）：原生 1000（同 tclsh
的 `recursionlimit`）；**wasm32 默认 150**——JS 引擎给 wasm 的调用栈
只有约 1MiB，1000 层会栈溢出 trap 并让实例永久不可用，而不是 Tcl 的
可捕获错误。宿主用 `RtclHandle::set_recursion_limit(n)` 调整；栈比
主线程小的原生宿主用 `Interp::set_max_call_depth`（约 5000 字节/层）。
这个 1000 的计数口径与 tclsh 不同：命令替换和 `if`/`foreach` 的体也各占
一层，所以常见的 proc 递归实际能到约 496 层（`foreach` 体内递归约 330），
tclsh 约 996——超限同样报 `too many nested evaluations`，不是崩溃。
同理有硬上限的还有：表达式嵌套 250 层、命令替换嵌套 1000 层、正则
分组嵌套 250 层与编译空间预算、JSON 嵌套 1000 层——超限一律报错。
详见 `specs/CODE-AUDIT-20261123.md`。

## 平台支持

| 目标 | 状态 |
|---|---|
| 原生（Linux/macOS/Windows） | ✅ |
| wasm32-unknown-unknown（主目标） | ✅ 默认轨 + Core Profile（`--core`）；node 测试套件 |
| wasm32-wasip1 | ✅（`build.sh --wasi`） |
| Rust 宿主内嵌（embedded 特性） | ✅（quick-gates `vm-embedded` 门在位） |

### 可选特性（外部依赖开关）

外部原生能力都收在 Cargo features 后面，默认构建行为不变：

| feature | 默认 | 作用 | 关闭时 |
|---|---|---|---|
| `iconv` | 开 | libc iconv 兜底（`.enc` 表不可用时） | 无 iconv：std + encoding dirs 仍用 Tcl `.enc` 表；无文件系统（wasm/no_std）才字节直映/UTF-8 直传 |
| `clock` | 开 | clock 命令；unix 下经 libc localtime/mktime 支持本地时区 | 无 clock 命令；不链接 libc |
| `file`/`io`/`exec`/`env`/`signal`/`package` | 开 | 对应 Tcl 标准扩展 | 命令不注册 |
| `regexp` / `regexp-lite` | `regexp` 开 | 正则后端二选一（lite 用于小体积 wasm） | 无 regexp/regsub |

- 宽表编码优先用 Tcl `.enc` 表后端（与 tclsh 同一批文件：`encoding
  dirs` 默认 `$TCL_LIBRARY/encoding` 或 `/usr/share/tcltk/tcl8.6/encoding`；
  S/D/M/E 四种格式全支持，含 iso2022-*），表不可用时才回退 iconv/
  字节直映。Tcl 9.1 的 `.enc` 文件仍在 `tcl_library/encoding`（格式未
  变），默认路径随 9.1 对齐迁移一并切换。
- `libc` 依赖由 `clock`/`net`/`exec` 任一特性引入（unix）；
  三者皆关的精简组合走 std 近似（seek/阻塞旗标降级），仍可构建。
  iconv 后端仅在 `cfg(all(unix, feature = "iconv"))` 下编译。
- wasm32 构建（rtcl-wasm）默认轨用 `default-features = false` 的安全子集，
  不含 iconv/libc；wasi 轨因 `clock` 链接 libc crate（纯 Rust 声明，
  无外部 C 库）；`puts` 经 HostConsole 落 JS 回调。
- 无用的 `glob`/`anyhow`/`annotate-snippets` 依赖已移除。

## 许可

BSD 2-Clause（同 jimtcl）
