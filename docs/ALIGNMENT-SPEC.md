# ALIGNMENT-SPEC — 对齐裁定与长期约束

> 本文件收录 rtcl 对齐工作的**不可变裁定与长期约束**（用户定调 + 实证
> 固化）。**不收会过时的账目数字**——缺口账与账面时点数字见
> `docs/ACCEPTANCE.md` 与 `judge/acceptance/baseline.txt`；可执行任务见
> `TODO.md`；性能数字见 `bench/BASELINE.md`。修订裁定须用户显式定调，
> 并在本文件留痕。

## 1. 对标版本与 oracle 口径

- **对标 Tcl 9.1**（官方 release
  [core-9-1-0](https://github.com/tcltk/tcl/releases/tag/core-9-1-0)）。
  judge / probes / extract 的 oracle 默认仓内构建
  `.refer/tcl910/inst/bin/tclsh9.1`；`JUDGE_ORACLE=tclsh` 指回系统
  8.6.17。
- **8.6 是对照口径，不是对标目标**：rtcl 残留 8.6 语义与 tclsh 8.6
  同错则逐字节一致——8.6 oracle 面越绿 = 离 8.6 越近，用于历史基线
  复跑与残留语义盘点；对齐工作一律以 9.1 为准。
- 语料提取自 **9.1.0 官方测试套件**（`judge/extract/`，2026-11-26 重
  提取；期望运行期求值，对任意 oracle 可运行）。8.6 时代语料见 git
  历史。
- 权威变更清单：9.0 vs 8.6 = `.refer/tcl910/tcl90-changes.md`（内嵌
  9.0.0 段）；9.1 vs 9.0 = `.refer/tcl910/tcl9.1.0/changes.md`。

## 2. 架构红线：脚本实现不得 Rust 重写（2026-12-04 用户定调）

- tcl 9.1 里**脚本实现的函数，rtcl 不得 Rust 实现**。
- **判定器** = C 源三面：ensemble impl-map 的 NULL proc 项 /
  `library/*.tcl` / C 内嵌 findproc 串，加 `info procs` 形态面。
- **承载** = vendored 真实库（`crates/rtcl-vm/tcl-stdlib/` 整树，boot
  定向 source）或 `rtcl_ext.tcl`（rtcl-only 扩展）；Rust 侧仅 C 内建
  才实现。
- 治理例证（实证在案，非许可清单）：zipfs find/Find（tclZipfs.c:6428
  findproc 内嵌串 → `tcl-stdlib/zipfs_procs.tcl` 物化，Rust 臂仅留
  ensemble objv 重写的 arity 面 + 委托）；throw（C 内建 → Rust 正当）。
- **审计仪**：`info procs` 顶层 / `::tcl::` / children 三面 oracle
  对拍（探针在 `judge/probes/`）。

## 3. 逐字节对齐的例外：构造性不可字节相等（pkgconfig 裁定）

- **拷贝 oracle 输出不算对齐**：oracle 输出里烘焙其自身构建/安装环境
  的面（典型 = `::tcl::pkgconfig` 安装前缀——目录键来自 oracle zipfs
  内嵌构建的构建前缀）**构造性不可字节相等**；逐字模仿既不可行，也
  不构成对齐。
- **语义裁定**：此类面 rtcl 报**运行中真实环境的、唯一为真的陈述**
  （pkgconfig `bindir,*` / `get` = 运行中二进制所在目录）。
- **探针基线政策**：这类探针**永久基线化**
  （`judge/gates/probe-baseline.txt`），不计迁移缺口；probes 对 9.1
  的其余既有 DIFF 是迁移清障账——**不新增即可**。

## 4. `::tcl::` 平行族与自省面政策

- tclsh 把全局 ensemble 同时以 `::tcl::<族>::<子>` **拆分命令形态**
  注册。rtcl 用**单一通用转发器**承载（调用名剥 `::tcl::<族>::` 得
  子命令，argv 重写复调家族本体），族×子命令用**精确名册**（拆分命令
  是精确名，不做 ensemble 前缀解析——oracle 坏名形
  `::tcl::array::def` = invalid command name，非前缀歧义，已钉）。
- `namespace children ::tcl` 枚举序 = oracle 插入序（tcl_order 重放
  钉序）；`info commands ::tcl::*` 全族清单、调用形与坏名形逐面对齐。
- `info procs` 语义 = **「全部脚本 proc」**，不套 hidden 滤网（oracle
  boot 面 auto_*/history/unknown、惰性面 parray 等可见）。

## 5. 标准库承载：vendored 真实库为默认（2026-12-04 用户定调）

- Tcl 的 BSD 二条款与本项目兼容——真实标准库**整体 vendored 入仓**
  `crates/rtcl-vm/tcl-stdlib/`（license.terms 随拷 + VERSION），
  **默认构建直接使用**。
- 命名去版本化：feature 名 = **`tcl-stdlib`**（rtcl-vm → rtcl-core →
  rtcl-cli passthrough，已入 default/rtcl_std）；引导入口 =
  `load_tcl_library`；env `RTCL_TCL_LIBRARY` 可覆盖库目录。
- rtcl 自带脚本层只承担 **rtcl-only 扩展**（`rtcl_ext.tcl`）；旧
  stdlib.tcl / stdlib_ext.tcl 已删——标准面全量移交 vendored 真实库
  （parray/auto_*/::tcl::Pkg/::tcl::tm/history 等全部来自官方脚本，
  无让位 dance）。
- gate：`bash judge/gates/tcl-stdlib.sh`（oracle 逐字节对拍）。

## 6. rtcl 扩展面裁定

- **36 项扩展**经裁定超出标准 Tcl 保留（lambda/curry/function/
  ensemble/json/ref/flow 等）。
- 扩展承载于 **`::rtcl` 命名空间**（A1 裁定 = 必须 import）：`::`
  顶层与 oracle 逐字节一致；使用者 `namespace import ::rtcl::*` 后
  裸名可用，或直接 `::rtcl::<name>`。前身 stdlib.tcl /
  stdlib_ext.tcl 的 rtcl 段已并入 `::rtcl`（2026-12-06 A1 迁移）。

## 7. 性能门禁政策

- **perf-gate**：`tools/perf-gate.sh` = 基准套件（`judge/bench/
  suite.tcl`）vs 记录基线（`judge/bench/baseline.txt`）——**回归
  >25% 非零退出**；`record` 子命令换基线。须在无后台任务静默机跑
  （后台 sweep 争抢曾致 +30-60% 假旗）。
- **裸面不裁决**：<3µs 的面不裁决（`time` 整数分辨率下是噪声主项）。
- **对齐批次的性能代价红线**：语义对齐改动的热径开销 ≤ +1%（ins
  A/B 交错中位数口径）；超线需用户裁定。
- perf 工作流纪律（负载 <2.5、同窗交错测量、符号化构建、基准脚本
  入仓）见 `Agent.md`；数字台账见 `bench/BASELINE.md`（追加式，负
  结果留档防重复推导）。

## 8. 语义改动红线（裁定级；操作细则见 `Agent.md`）

- **错误信息 / errorInfo / errorCode 是字节级语义**：帧文本、行号、
  装饰顺序全部由语料钉死。
- **双引擎一致**：字节码 VM（主）与树遍历（回退）必须逐字节一致——
  `judge/sweep.sh` 0 分歧门槛。
- 表示层/语义改造模式：先写探针钉死 tclsh 行为 → 实现 → 五门全绿
  （judge/sweep/tests/探针/feature matrix）→ 即时提交。
