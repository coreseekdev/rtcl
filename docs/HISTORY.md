# HISTORY — 工程时间线与基础设施

> 本文件取代原 `HANDOFF.md` / `HANDOFF-SPEC-910.md`（2026-12-10 整理）。
> 只保留**仍然有效**的工程事实、方法论与一行一轮时间线；每轮的详细
> 修复叙事、探针原文与任务书在 git history（`git log --all -- HANDOFF.md`）
> 与各账本中可查。

## 0. 项目与仓库

- 仓库：`git@github.com:coreseekdev/rtcl.git`。主工作树
  `/home/nzinfo/src.note/rtcl`；持久盘，成果及时 commit+push。
- 定位：Rust 实现的 Tcl 解释器，对标 **Tcl 9.1.0**。目标：
  native + **wasm32-unknown-unknown（主路径）** + wasm32-wasip1
  + Rust 宿主内嵌（`embedded` 特性）。
- oracle：`.refer/tcl910/inst/bin/tclsh9.1`（仓内构建）；
  `JUDGE_ORACLE=tclsh` 指回 8.6.17 历史基线。参考源码 `.refer/tcl910/`。
  **一切语义以实测为准，不凭记忆。**
- crate：`rtcl-parser`（递归下降 + ByteCode 编译）、`rtcl-ir`
  （OpCode 三层）、`rtcl-vm`（执行器 + Value/Error/命令实现）、
  `rtcl-core`（Interp 门面）、`rtcl-cli`、`rtcl-wasm`、`rtcl-jit`、
  `rtcl-expect`、`rtcl-data`、Tk 族与 apps（opt-in）。
- miniz_oxide：fork `coreseekdev/miniz_oxide` 分支 `rtcl-dictionary`
  （0.9.1 基线 + 预设字典），vendor 于 `vendor/miniz_oxide`。

## 1. 基础设施（已建，勿重建）

| 资产 | 路径 | 用法 |
|---|---|---|
| judge parity harness | `judge/run.sh` | 97 文件逐字节 vs tclsh9.1（15s/文件） |
| 双引擎差分 | `judge/sweep.sh` | 字节码 vs 树遍历，0 分歧门槛 |
| 探针电池 | `judge/probes.sh` | 基线 `judge/gates/probe-baseline.txt`，不新增 DIFF |
| 崩溃门禁 | `judge/crash-gate.sh` | `judge/crash-probes/`，134 项 |
| 模糊器 | `judge/fuzz/run-fuzz.sh` | complete/vars2/cmds/order 四件套 |
| 验收 burndown | `tools/acceptance.sh` | 9.1 官方 `.test` 文件级缺口账 |
| 门禁脚本 | `judge/gates/quick-gates.sh` / `all-gates.sh` / `rest-gates.sh` | quick 18 步；all ≈25min |
| 性能台账 | `bench/BASELINE.md`、`judge/gates/bench/run.sh` | rtcl vs tclsh 并排 |
| 标准库门 | `judge/gates/tcl-stdlib.sh` | vendored 完整性 + 行为冒烟 |
| 行为规格 | `specs/*.allium` | 9.1 锚定，41 份 / 2049 规则 |
| 分歧清单 | `specs/DIVERGENCES.md` | 语义分歧权威账 |
| lint | `tools/rust-perf-lint`（submodule） | `judge/gates/perf-lint.sh` |

## 2. 方法论

- **实测优先**：oracle 双跑逐字节；分歧必须可复现。
- **门禁先行**：任何改动过 judge/sweep/probes/crash/stdlib/chan/unit/
  oo/clock/fuzz/bench；双引擎 sweep 必须 0。
- **约束**：不修改 `.refer/tcl910/`；已有 Tcl 脚本实现的语义不在 Rust
  重写；性能改动必须有前后数字（BASELINE）。
- **禁止 ADHOC**：修复必须落在统一机制/咽喉，不得按测试用例或命令
  名特判；已知不修的差异走 `known-skips + self-oracle + reopen 条件`。
- **提交纪律**：小步提交；门禁用当轮新构建二进制；共享文件只暂存
  自己的 hunk。
- **文档分工**：`ARCH-TODO.md` 架构状态账 / `TODO.md` 可执行任务 /
  `docs/ACCEPTANCE.md` 缺口账 / `specs/DIVERGENCES.md` 语义账 /
  `bench/BASELINE.md` 性能账 / `Agent.md` 操作纪律。

## 3. 时间线（一行一轮）

| 日期 | 轮次 | 结果 |
|---|---|---|
| 2026-10-02..07 | 架构系列 + 判官建立 | 字节码 VM/内联循环/双引擎；judge 87/87（8.6） |
| 2026-11-12 | wasm 扩展第一至五轮 | 协程/dynmod/OPFS/Spencer 外置/命令面收口 |
| 2026-11-13 | json/regexp/encoding 外置 | JS dynmod + ABI v2 + wasm-opt（-8.5%） |
| 2026-11-14..16 | 七阶段串行队列 | 语义域清账 + 性能 + Tk fork |
| 2026-11-16..18 | JIT M1'–M4 + C-float/C-lazy | epoch/slot 缓存/定义即编译/float 快车道/lazy-string |
| 2026-11-19 | HTTP 宿主 + WASI + 模块化 | HostHttp/HostJobs；wasi 蓝本；ABI export/size 轨 |
| 2026-11-22..23 | 深水解析修复 | globprobe 终局、ns delete 两阶段、词首引号、trv_p11 |
| 2026-11-23..25 | 代码审计（S/C/P 清单） | 22 提交：栈安全/资源上限/静默错误/OS 面 |
| 2026-11-25 | 对标切换 Tcl 9.1.0 | oracle 迁移、T0–T13 事务包 |
| 2026-11-27..28 | allium 规格-910 | 41 份规格 2049 规则全覆盖，差分审计入账；任务闭环 |
| 2026-12-03 | lint 体系 + embedded 重铸 | perf-lint 三批清障；embedded = std 子集内嵌 |
| 2026-12-04..06 | ARCH-TODO 第一轮 | A1/A2/C1/D2/E 族/F1/G1/H；wave-1/2 合入 |
| 2026-12-06 | C1 Var 链接收口 | 六张旁表物理退役（94dca009→ec994bf0） |
| 2026-12-07 | 第二轮审查 X1–X13 | CLI/去糖/info complete/命令表咽喉/trace/链接/OO facet/timer |
| 2026-12-08 | TIP#280 + timer 收尾 | info.test 283/288；timer.test 136/136 |
| 2026-12-09 | 第三轮 + io 挂面清零 | 快照事件泵、err 状态机、stdin 通道、fcopy 方向律；io 481/0 |
| 2026-12-10 | 第四/五轮 zlib | miniz_oxide fork/vendor 预设字典；zlib 68/4；ERR 第二轮（UAF panic 修复） |
| 2026-12-10 | 第七轮（架构治理） | Error 80→64B；ErrorState/ReturnOptions 单 owner；JIT 直调 392 行合并进 call_proc |\n| 2026-12-10 | 第六轮 | wasm 三轨构建归零；flush 顺序；zlib FDICT 头/布局裁定；error-2.3/2.6、try `-during`/fallthrough + errorstack（error.test 36→0）、fCmd 231/0、unixFCmd 30/0（tclFCmd/tclUnixFCmd 机制） |

## 4. 旧文档迁移映射

| 旧位置 | 现行位置 |
|---|---|
| HANDOFF §0 项目/仓库 | 本文 §0 |
| HANDOFF §1 基础设施 | 本文 §1（数字已更新） |
| HANDOFF §2 方法论 | 本文 §2 |
| HANDOFF §3–§4 burndown/修正轮 | 历史，见 git；当前数字见 `ARCH-TODO.md` §0 |
| HANDOFF §5/§6 JIT 裁决与里程碑 | `docs/JIT-WASM-GC.md` + `TASK-JIT-WASM.md` |
| HANDOFF §7 并行 agent 模板 | `Agent.md`（多 worktree 纪律） |
| HANDOFF §8/§9 提交规约/维护 | `Agent.md` |
| HANDOFF §10x 各轮日志 | 本文 §3 一行时间线；细节在 git history |
| HANDOFF-SPEC-910 | 已闭环（41 规格/2049 规则，`specs/*.allium`）；细节在 git history |