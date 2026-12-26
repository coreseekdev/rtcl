# TODO — 可执行任务清单

> **2026-12-16 清理**：已把验收清零批与警告清理批关闭；只留真正仍开放的任务。
> 证据口径：oracle `.refer/tcl910/inst/bin/tclsh9.1`，验收 `tools/acceptance.sh --gate`
> （176 文件，`failed=0`，`ERR=1` = httpProxy 环境网络超时，`passed/runnable 162420/162420`；
> 已知豁免 = zlib 布局 4 例 + assemble/namespace-55.2/compExpr 8.1–8.4 IR 形态）。
> 文档分工：架构债 → `ARCH-TODO.md`；裁定/约束 → `docs/ALIGNMENT-SPEC.md`；
> 验收/差异 → `docs/ACCEPTANCE.md` / `specs/DIVERGENCES.md`；性能 → `bench/BASELINE.md`。

## 功能 / 对齐余项

- [ ] **rtcl-unicode 类别/大小写表补齐到 Tcl 9.1 全集**：normalize 表已是 Unicode 18.0，probe5/6（Adlam 等）已对齐；但类别表仍是旧版子集（例：`string is alpha` 对 oracle 已认的 U+1E6C0：oracle=1 / rtcl=0）。
- [ ] **test-support 约束解锁（进行中）**：已补 `teststringbytes`/`testutfnext`/`testutfprev`/`testnumutfchars`/`testgetunichar`/`testfindfirst`/`testfindlast`，`utf.test` 389/10/0、`encoding.test` 213/21/0；待补 `testencoding`（utfext 2406）、`testregexp`（reg 1115）、`testchannel`（io/chanio/ioCmd/ioTrans）、`testlistapi`（listTypes 9607）/`testobj`（abstractlist/stringObj/obj）、`serverNeeded` 全量 3992 例慢测（代表性子集已由 `judge/gates/server-needed.sh` 8/8 钉住）与 `namespace import -force ::tcltest::*` 可见性。
- [ ] **环境/平台 ERR**：`httpProxy`（访问外网超时，旧基线亦 ERR；属环境不可得）。

## 工具 / 文档余项

- [ ] case 级 burndown 重建（`judge/extract/extract.py` 已指向 9.1 `tests/`；当前 acceptance 为文件级）。
- [ ] bench 基线对 tclsh 9.1 逐项重测（历史微基准重标，进度见 `bench/BASELINE.md`）。
- [ ] `docs/PRODUCTION.md` 差异分析改写为对 Tcl 9.1。

## 性能（未清杠杆，非验收阻塞）

> 数字与负结果见 `bench/BASELINE.md`。
- [ ] stdlib 构建期 AOT（暂缓；全链差值 ~3.4ms）。
- [ ] 大项3 侧模块共享线性内存（依赖 `--import-memory`，暂缓）。
- [ ] perf-lint AST 存量收编（rtcl-vm 历史 disallowed_types + wasm 宏 2 例；report 模式棘轮）。
- [ ] JIT 原生 lower（A 族超指令直接 lower，免 `unfused()`）。
- [ ] `incr var [script]` 语句窗口 reopen（净负已两次回退；线索见 BASELINE 板点 2）。
- [ ] `call_proc` 帧准备缓存余组合（画像确认可叠加 ≥2%）。
- [ ] foreach 路由余量（`uplevel`/`namespace eval` 上下文的 `foreach_lexical` 镜像，sweep 验证）。
- [ ] vars/oo 链接变量指针稳定存储（暂缓，目标数字已消失）。
- [ ] dloop 收尾 1.05×（cmd_dict IndexMap 查找 48%）。
- [ ] oo 收尾（invoke_method/exec_chain_entry 三层合并、resolve_object_arg String 化）。
- [ ] `Rc<Vec<ChainEntry>>` → `Rc<[ChainEntry]>`；嵌套 memo 复合键（低优先）。
- [ ] set 元素键存储模型；基址跨迭代缓存（~5%，挂账）。
- [ ] OO 内存面统一 bench 脚本后重钉。

## 语义 / 架构 / 基础设施余项

- [ ] `interp alias {} name {} target` 创建形式（D-1，低严重度）。
- [ ] 可选：extract.py 补跨 case setup 提取，使 5 例语料自洽（tclsh 侧协议变更，谨慎）。
- [ ] `kernel.perf_event_paranoid` 重启归 4——sysctl.d 或 CI 预设。
- [ ] JIT（rtcl-jit）暂停中：路线 C 已定稿（`docs/JIT-WASM-GC.md`），任务包 `TASK-JIT-WASM.md`；重启按 M1'（ABI v2 + Int 快车道）+ 步数预算（fuel/epoch imported mutable globals）。
- [ ] 数组容器索引（`array size/exists/get` 现按作用域变量总数扫描）。
- [ ] 通道层同步空壳收敛到 `HostExec` 路径。
- [ ] ISA 第一步：`Op` + `OPS` 表 + `lowers_to`（载荷暂留枚举，先换分类 match）；第二步紧凑指令流随 JIT。
- [ ] bare `dynmod`（无 rtcl_std、io 关）三处 interp_cmd 未接线（不在支持矩阵，随 MODULARIZATION 重整）。
- [ ] 审计余项：M4 C16/C17/C18/C28；M5 C31–C34/S38–S40；M6 S23、interp limit/bgerror/cancel/share/transfer、C39；M7 C47/C51。
- [ ] 工具化：`rtcl-vm` clippy `unwrap_used/indexing_slicing/arithmetic_side_effects` 文件棘轮；`judge/panic-census.sh` 只许降；perf_event 环境。
- [ ] P2 ctor/dtor 未迁移 prelink；PrelinkEntry 无 ns 重建重注册；Tier1 折叠不计步（文档化）。
- [ ] Tk/nsh：渲染器 wrap 一致性、a11y 深度、IME 深度（建议收口）、MSVC/macOS 矩阵、treeview DnD。

## ARCH 归属索引（根因在 `ARCH-TODO.md` §1，本清单只留执行拆解）

| ARCH 机制 | 本清单条目 |
|---|---|
| 命令解析/元数据咽喉 | 残余 split/usage 审计（path/import/forget/children/export/which/mathop 已收口） |
| 错误帧协议 | 极端 TIP#280 形 |
| 变量与命令可见性 | test-support `info commands`、upvar/autoMkindex read-trace 残段（验收态已无失败） |
| 编译/表示层 | Unicode 类别表、foreach lexical 路由、ISA Op 表、perf-lint 存量 |
| 事件泵/引擎布局 | 通道同步空壳→HostExec、JIT 重启、wasm 共享内存 |
| 多 agent 隔离 | issue #4 `InterpLimits.steps` 已隔离（per-Interp Cell）；#9 的 `rtcl-wtfs` 排队 |
| Tk/nsh | 渲染/a11y/IME/平台矩阵 |

## 已完成（一行索引；证据见对应账本）

### 验收清零 / 警告清理（2026-12-16）

- [x] **验收清零批**：acceptance `failed=0`（`passed/runnable=162420/162420`，`ERR=1` httpProxy 环境超时，known-skips 仅 zlib 布局 4 + assemble/namespace-55.2/compExpr 8.1–8.4 IR 豁免）；coroutine 79/3/0、subst 71/0、package 402/1/0、oo 372/0、tailcall 29/11/0、exec 97/101/0、expr 2137/31/0、regexp 253/4/0、history 62/0、lrange 1764/2/0、basic 113/34/0；边界 `boundaries` ok。
- [x] **警告清理批**：`cargo build --release` / `--features test-support` / `cargo check --workspace --release` 零警告；删除/标注历史死代码，错误码单源（coro/zipfs/misc）、死测试断言更新为 oracle 9.1、test_support 模块 cfg 门控。
- [x] **探针回归修复**：`judge/run.sh` 97/0；`probes` 清零新增 DIFF（mathfunc 注册序改回 C BuiltinFuncTable 序、ByteArray 写通道按 string rep、string compare 按外部码点序、绝对路径重建 dying namespace 复活新化身）；`crash-gate` 134/134；unit 949/949。
- [x] **T4/T5/T6/T7/T10 清单收口**：lpop/lremove/ledit/lseq/lfilter、9.1 新选项/utility/移除项（case 不可见）、`::tcl::*` 17 项命令集与 oracle 一致、upvar/oo 套件零失败、`::tcl::unsupported::*` 7 项命令齐全、zipfs mkimg/lmkimg/lmkzip/mkkey/mountdata 全命令面在册。

### 收官轮（2026-12-14/15；详证 = ARCH-TODO §收官轮一行账 + 提交注）

- [x] **N3**：tcl::process 全语义/env environ 镜像/returnOpts 原位覆写/lset 越界形/time·timerate C 算法——lset 21→0、process 10→0、env 14→0、cmdMZ 12→0、utf 18→0、exec 12→1、init 11→3。
- [x] **load 静态臂整链**（tclLoad.c 逐臂 + 静态注册表 + Tcltest_Init + testpreferstable + TIP #268 prefer 回归修复）——load.test 30/0、package 401/1、ioCmd 3→0。
- [x] **N2**：icu_ffi = tclIcu.c 对应物——icu 52→0、util 67→0、msgcat 15→0（三套件 oracle 同分）、encoding 25→1；vars 9.1 定义-ns 律。
- [x] **P3**：Value offset+len 子串视图 + 短径截断——分配收益 −25/−20/−12.5/−33%；wasm32 布局可移植化（905ef3ab）。
- [x] **ffi-unify**：动态面统一抽象（静态/dynmod/dlopen 三后端）+ wasm 链接真因（N3 波 exec/env 门缺失）——三轨 check 0 error。
- [x] **region-arena**：区域分配器首期形（mem_epoch 子区栈 + REGION_PAYLOAD 位 + 箱恒堆窄区 + 六提升咽喉）——failed=309、wasm32 0 err、unit 944；四负载净零如实入档（二期面入账）。
- [x] **区域普查批**：specs/region-arena-census.md（候选 A 设计 + 9 开放问题，实现批全裁决）。
- [x] **coro-suspend**：挂起冻结四机制（帧归属位/coro floor/入口单元化/Rust 循环续体）——coroutine 35→11、acceptance failed=290；余 11 族归因入账（expr 中段状态 12.1 = 最大残面）。
- [x] **string shimmer**（46352e57）：char 级 10 子命令 SetStringFromAny（list/dict/path→string 整对象转换）——探针 string_shimmer91、failed 288；残面三件（bytearray repr 渲染/string→list 反向/imm int）已下发 rep-shimmer-tails 批。
- [x] **lseq-series**（8be96b18）：arithseries rep + 保真传播——lseq 18→0（130/0）、failed 270、unit 947。
- [x] **interp-gamma2**（8c8d98aa）：interp limit 全实现 + 别名/删除边界律——interp 64→4（355/31/4）、failed 210；余 34.4-34.7 记录。
- [x] **顶层 const 槽值落全局**：top_slots_refresh_const_aliases 置 aliased 时转移非空槽值（`const x 0; puts $x` 顶层读修复）；unit 947、probes 基线、var/info/interp 保持。
- [x] **interp-34.4-34.7 残面**（af589fbb 后续）：CmdSite::count_cmd（内联 for 头/起始脚本不计）+ limit 后置检查（dispatch 完成点）+ exceeded 位清除律——interp 359/0（34.4-34.7 清零）、acceptance failed 206、info 283/0。
- [x] **rep-shimmer-tails + 合并后修复**（b99d23be→9c3bf8a4、af589fbb）：bytearray repr 渲染 / string→list 反向 SetListFromAny / 撤 PushInt；修复批补 uplevel 单参 list 快径（uplevel 57/0）、interp eval numLevels==0 gate（safe 142/5）、数值 shimmer 缓存+canonicalize+incr 堆 Int→imm（bench 无回退）、boundaries 错误码单源化；acceptance failed=210、err=20（clock/io 超时@load，solo 全过）、unit 947、probes 632/1、bench 8 OK。
- [x] **P1+β / N1 / F2 / G2 / H2 / IO2 / SV / string-faces / 事件环路重构**：详见 ARCH-TODO §收官轮一行账。

### 迁移 / 对齐

- T1 数字与表达式（9 语法/任意精度/format-scan 32 位/expr 错误口径/mathfunc C99）——`docs/ACCEPTANCE.md` T1。
- T2 索引与 64 位容量（TIP 626）——ACCEPTANCE T2。
- T4 命令清单 17 缺→0、`::tcl::` 平行族 197 名——ACCEPTANCE。
- T7 `info frame` TIP#280 全谱（info.test 283/288，+152）；`::tcl::unsupported::assemble` 诚实面。
- T8 info 面（cmdcount/cmdtype/script/library/globals/vars/body/default 等）随 TIP#280 批关闭。
- T-tcl-stdlib 里程碑 A/B（真实 init/history 引导、tm 包、package files、zipfs 报告形态、stdlib 垫片清零）。
- X1 CLI 对齐 tclsh（beb634c8）；X2 去 `$[expr]`/`$(expr)`（fe01745f）。
- X3 info complete 三律 + 后续 rd 单源（refactor R1–R7）；X8 panic 清；X9 四模糊器 PASS。
- X4 命令表咽喉四修 + 单条目物化（1aa927f6）；X5 OO objects facet；X6/X7 链接与 trace 主环；X13 timer.test 136/136。
- ARCH 第一/二/三轮机制面（C1 Var.link、A1/A2、TIP#280、ControlFlow ret_code、namespace delete 两阶段等）——`ARCH-TODO.md` §2。
- io.test 481/0（round-4 机制面）；fCmd.test 231/0、unixFCmd.test 30/0（tclFCmd/tclUnixFCmd 机制面，`judge/gates/fcmd.sh`）；
- error.test 36→0：try `-during`/fallthrough/变量写失败+finally、catch 字面体帧、15.10 `return -options` level、`info errorstack`、trace direct INNER、proc 边界 errorInfo 双写（7.1）全收；namespace import SELF/错误码；seek 错误分层。zlib 68/0：miniz_oxide fork/vendor 预设字典；4 例“系统 zlib 压缩长”用例经 acceptance known-skip 跳过，布局由 `judge/gates/zlib-layout.sh` self-oracle 钉住（`specs/DIVERGENCES.md` 2026-12-10）。
- wasm 三轨构建归零 + flush 顺序 + zlib FDICT 头合法性（`40cda3a5`）。

### 性能

- WasmSession 零分配复用、web pkg 零跳直表、Module 内互调直连、ABI v3（V8 17.79×）。
- name-keyed 超指令/nmopass/OO prelink/vars 五批/帧池/gets 2.6×/string last 11.16×。
- G12–G22（槽内存减半、超指令融合、FxHash、env-only、执行器栈裸 Value、内联整数、链接键缓存）。
- 负结果留档（while 体尾融合、Round S 键 Rc、`my` 缓存、S1–S3）——BASELINE / `docs/DESIGN-value-handles.md`。
