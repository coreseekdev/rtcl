# TODO — 可执行任务清单

> **2026-12-10 整理**：只留未完成任务；已完成批次压成一行索引（数字与
> 证据见 `docs/ACCEPTANCE.md`、`bench/BASELINE.md`、`specs/DIVERGENCES.md`）。
> 文档分工：架构债 → `ARCH-TODO.md`；裁定/长期约束 → `docs/ALIGNMENT-SPEC.md`；
> 缺口账 → `docs/ACCEPTANCE.md`；性能数字 → `bench/BASELINE.md`；
> 工程时间线 → `docs/HISTORY.md`。
> 当前门禁基线见 `ARCH-TODO.md` §0（judge 97/0、sweep 0、io 481/0、
> zlib 68/0〔4 例引擎布局差已 skip+self-oracle〕、oo 315/57、
> unit 907/907，wasm 三轨构建绿）。
> **ARCH 优先**：条目标注 `（ARCH）` 者根因在 `ARCH-TODO.md` §1，
> 必须先按统一机制落地；禁止按用例/命令名特判的 ADHOC 修正。

## ARCH 优先识别（2026-12-11 核验）

判定规则：**根因跨命令/跨路径、需要统一状态所有者或解析机制** = ARCH；
单命令功能、数据版本、工具链 = 非 ARCH。ARCH 项先落机制/owner，禁止按
命令名、用例或错误文本特判。

| ARCH 类 | 本清单条目 | 唯一机制 / owner | 禁止的 ADHOC 形 |
|---|---|---|---|
| 变量/数组存储语义 | `array default`/`array for`、`array size/exists/get` 全表扫描、set 元素键存储与基址缓存 | `interp/vararena.rs`/`vars.rs`（Var/元素/default API） | 在 append/incr/lappend/array 命令里分别特判 |
| expr ↔ 变量引用 | `$foo("x)` 下标错误口径 | parser 的变量引用解析 + 运行时 var-ref 单源 | 在 expr 错误分支补字符串/特判 |
| 命令解析/元数据 | split wrong-args argv0（~93 处）、`encoding convertfrom` 单参 bad-option、mathop ≥4 参 REVERSE、`namespace import` 自导入/父链/候选集 | 命令表 + OptionTable/GetIndexFromObj + Tier1 literal-head 编译规则 | 按命令/子命令逐个改写 usage 或白名单 |
| 可见性来源 | 全局初始变量集与 `info vars`、初始 `errorCode/errorInfo`、test-support 后 `info commands`、import 后 `info commands` | 命令表/变量表可见性 API（同一枚举源） | 在 tcltest/import 路径按名过滤 |
| 递归 nesting 余量 | 子 interp 显式 limit 计数差1；`[ ]`/内联 if 体 nesting 增量未对齐（栈溢出/预算继承已修） | 独立 Tcl nesting 度量 + 内联区域边界 | 降 limit/命令特判 |
| 变量链接 / trace 时序 | unset 重建与链接帧语义、upvar bad level、autoMkindex 的 read-trace 链 | Var.link + trace 注册/触发模型（vars/trace owner） | 为 autoMkindex 单独插 read trace |
| 通道 / 事件泵 | socket 阻塞 connect 嵌套泵、ioSock accept/event 能力、通道同步空壳收敛 HostExec、严格解码策略（source/chan 共用） | channel/event/encoding 解码策略单源 | 为单个测试命令加轮询/特判 |
| 编译 / IR 表示 | unsupported assemble 的 bytecode 形态与新指令、ISA `Op`/`OPS` 表、Tier1 折叠计步 | 编译器/IR（rtcl-ir/rtcl-parser） | 在 disassemble/assemble 文本层逐指令对照 |
| Prelink / OO 生命周期 | ctor/dtor 未迁移 prelink、`renamemethod` 静默成功、PrelinkEntry ns 重建重注册 | OO prelink 生命周期 owner | 在 objdefine/rename 命令里补个别分支 |
| Interp 状态骨架 | 126 字段分解、`cmd_generation`/`tier1_epoch` 合并、eval 上下文 RAII | `interp` 状态组件（单一 invalidate/eval 上下文） | 继续加散落 bool/字段与第二套失效机制 |
| TIP280 帧栈 | 顶层 `while`/`foreach` 体内 `info frame` 少一层（`frame 1` 仍是当前命令，oracle 为外层循环命令；动态 catch 体内同因 2 vs 3） | `tip280` CmdFrame 栈：循环命令帧在体求值期间保持 |
| 命令替换结果/表示层 | 同一命令参数中多个 `[lappend x …]` 后续结果为空（`list [lappend…] [lappend…]`；直接嵌套可见，catch 语料未覆盖） | Value/list COW 与替换结果传递（禁止 lappend 特判） |
| 表示层/性能 ARCH | `Value` Shared 字符串、`VarMap` Rc 键、lazy-string HostStr、offset+len | Value/vararena 表示层（bench 数据驱动） | 在热点命令里局部 memo/特判 |

**非 ARCH（按功能/数据/工具链排期，仍禁止特判）**：Unicode 18 数据升级；
T4 列表族/新选项/utility 族/移除项；T6 OO 子命令与错误文案；T7
tcl_library/ICU/unsupported 新命令；T9 语料与 bench 重测；T10 清单
对拍余量（除上表已列 ARCH 项）；性能优化（JIT/wasm/AOT/局部 memo）；
Tk/nsh 功能面。

## 对标迁移（Tcl 9.1）

政策与裁定见 `docs/ALIGNMENT-SPEC.md`；未清任务如下（每条完成条件 =
对应探针转绿 + `bash judge/run.sh` 全绿）。

### T3 encoding / Unicode / 通道

- [ ] rtcl-unicode 数据升级 Unicode 18.0（Adlam 等新 script digit 类，probe5/6）。
- [ ] `source` 默认 UTF-8（9.0 国际化线）。
- [ ] 通道读坏字节的 9.x 严格解码（oracle 报 invalid or incomplete multibyte；rtcl 仍按 8.6 出字符）。

### T4 命令清单

- [ ] 列表族 `lpop`/`lremove`/`ledit`/`lseq`/`lfilter`（注意 TIP 746 去掉 expr 行为）。
- [ ] `array default`（影响 append/incr/lappend，单独钉语义）/`array for`。
- [ ] 新选项线：`regsub -command`、`lsearch -stride`、`clock add weekdays`、`clock scan -validate`、`chan configure -inputmode`、`encoding user`、`exec -encoding`、`subst -backslashes/-commands/-variables`、`vwait` 新选项（socket -nodelay/-keepalive 探针钉形待补。
- [ ] utility 族清单面对拍：`readFile`/`writeFile`/`foreachLine`/`tcl::process`/`tcl::idna`、`package files`。
- [ ] 移除项：`case` 命令、`puts`/`read` 旧变体（9.0 移除清单；rtcl 仍暴露 `case`；`trace variable|vdelete|vinfo` 已删）。
- [ ] `::tcl::` 命名空间命令集余量（9.1 共 27 个）+ `::tcl::pkgconfig` 键集余量（`dllfile,runtime` 等）。

### T5 namespace / 变量模型

- [ ] 全局初始变量集与 `info vars` 可见性（ARCH；空 ns eval 不含 tcl_* 系统变量）。
- [ ] `errorCode`/`errorInfo` 初始不预置（ARCH）。
- [ ] 变量 unset 重建/链接帧语义；`upvar` bad level 口径。
- [ ] expr 数组下标解析（`$foo("x)` → invalid character in array index）。

### T6 TclOO

- [ ] `oo::class`/`oo::object` 子命令清单：`properties`/`creationid`/`isa`/`vars`。
- [ ] 对象编号计数口径（`::oo::Obj20` vs `::oo::Obj11`——9.1 启动预建对象多）：对齐或探针豁免。
- [ ] OO 错误文案（`method name ?option? args body` 等）。

### T7 内部口径 / unsupported

- [~] `tcl::unsupported::assemble`：a_getbc 的 info bytecode 形态（push1 融合 vs oracle push、指令编号、codefrom/codeto）+ 新指令执行体。
- [ ] `tcl_library` 等系统变量值语义逐个盘点（zipfs 报告面已对齐）。
- [ ] `::tcl::unsupported` 仍缺 5：disassemble（指令集文本不兼容已定调）、getbytecode（未挂命令名）、grapheme（utf8proc UAX#29 全套 + 数据表生成器已起草）、loadIcu、representation。

### T9 语料与工具链

- [ ] case 级 burndown 重建（`judge/extract/extract.py` 已指 9.1 `tests/`；现有 acceptance 为文件级）。
- [ ] bench 基线对 tclsh 9.1 逐项重测（历史微基准重标，进度见 BASELINE）。
- [ ] `docs/PRODUCTION.md` 差异分析改写为对 9.1。

### T10 清单对齐（`tools/cmddoc/inventory.py` 双端比对）

- [ ] `::tcl::Hist*`、顶层 `unknown`/`throw`、`info procs` 非规范名隐藏复测。
- [ ] `::tcl::tm::path`（rtcl-only）注册位置裁定。
- [ ] split 调用 wrong-args usage 拼写（ARCH；ensemble 分发臂 argv0 重写，~93 处；family 分发器规则已设计）。
- [ ] `zipfs mkimg/lmkimg/lmkzip/mkkey/mountdata` 能力面。
- [ ] mathop ≥4 参 REVERSE 折叠判别（ARCH；需 Tier1 literal-head 特化，编译形与 runtime 形异序）。
- [ ] `encoding convertfrom` 单参 = bad option（ARCH；选项解析机制，Tcl_GetIndexFromObj 检测先行）。
- [ ] `namespace import` 自导入拒判 + 父链解析（ARCH）；候选集含 commands（不限于 procs）。
- [x] **interp.test stack overflow 已机制化**（子 interp stack budget/limit 继承 + `interp eval` 不覆盖子 limit；uplevel 深递归为可捕获错误）。余显式 limit 计数 off-by-one 与内联区域 nesting 增量。
- [ ] **test-support 约束翻转（ARCH）**：`namespace import -force ::tcltest::*` 后 `info commands` 不可列（验收 skipped 解锁阻塞项）。
- [ ] ERR 文件逐个收口：encoding（-profile 缺失）、exec（`exec [interpreter]`）、ioCmd（21.19 后）、chan/ioSock（socket accept/event 能力缺口）、clock 族（DataDir 组合态）。
- [ ] upvar 链接语义余段（ARCH；autoMkindex ERR：EstablishAutoConfigureTraces 的 read trace 链）。
- [ ] icu.test（58 面，真 ICU C 库；rs 复刻不成比例，入档缓议）。
- [ ] msgcat locale 深度面（msgs/*.msg）；wasm vendored 卷懒解压评估。

## 性能（未清杠杆）

> 数字与负结果见 `bench/BASELINE.md`；已完成项一行索引见文末。

- [ ] Wasm-JIT C2e：值表示共享前缀（`Rc<arena前缀>` + 尾部 COW，消除每调用 memcpy）。
- [ ] stdlib 构建期 AOT（暂缓；全链差值 ~3.4ms，AOT 可消 1–2ms）。
- [ ] 大项3 侧模块共享线性内存（外部依赖 `--import-memory`，暂缓）。
- [ ] perf-lint AST 存量收编（rtcl-vm 425 disallowed_types + wasm 宏 2 例；report 模式棘轮）。
- [ ] JIT 原生 lower（A 族超指令直接 lower，免 `unfused()`）。
- [ ] `incr var [script]` 语句窗口 reopen（净负已两次回退；线索见 BASELINE「板点 2」）。
- [ ] `Value` 字符串表示层可共享（ARCH）（`StrRep::Shared/owned` + ptr 快路径；oovars/dloop 画像 memcmp ~8%）。
- [ ] `VarMap/VarSet` 键 `Rc<str>` + ptr-first Eq（ARCH）。
- [ ] `call_proc` 帧准备缓存余组合（画像确认可叠加 ≥2%）。
- [ ] foreach 路由余量（ARCH；`uplevel`/`namespace eval` 上下文的 `foreach_lexical` 镜像，sweep 验证）。
- [ ] vars/oo 链接变量指针稳定存储（缓议，目标数字已消失）。
- [ ] dloop 收尾 1.05×（cmd_dict IndexMap 查找 48%）。
- [ ] oo 收尾（invoke_method/exec_chain_entry 三层合并、resolve_object_arg String 化）。
- [ ] `Rc<Vec<ChainEntry>>` → `Rc<[ChainEntry]>`；嵌套 memo 复合键（低优先）。
- [ ] offset+len 替代 `Rc<str>`（大手术，前置 = bench 显示源码分配 >5%）。
- [ ] set 元素键存储模型；基址跨迭代缓存（~5%，挂账）。
- [ ] OO 内存面统一 bench 脚本后重钉。

## 语义对齐（权威账 `specs/DIVERGENCES.md`）

- [ ] `interp alias {} name {} target` 创建形式（D-1，低严重度）。
- [ ] 可选：extract.py 补跨 case setup 提取，使 5 例语料自洽（tclsh 侧协议变更，谨慎）。

## 基础设施 / 结构项

- [ ] `kernel.perf_event_paranoid` 重启归 4——sysctl.d 或 CI 预设。
- [ ] JIT（rtcl-jit）暂停中：路线 C 已定稿（`docs/JIT-WASM-GC.md`），任务包 `TASK-JIT-WASM.md`；重启按 M1'（ABI v2 + Int 快车道）。
- [ ] JIT 侧步数预算：fuel/epoch imported mutable globals（随 M1'）。
- [ ] lazy-string：`InternalRep::HostStr(u32)` + choke point as_str；前置 = string.allium astral probe 裁决。
- [ ] `Interp` 分解（126 字段；err_*/cur_cmd_*/词法标志收进 RAII 上下文）。
- [ ] 两套手工失效机制（`cmd_generation`/`tier1_epoch`）合并为带原因枚举的 `invalidate()`。
- [ ] 数组容器索引（`array size/exists/get` 现按作用域变量总数扫描）。
- [ ] 通道层同步空壳收敛到 `HostExec` 路径。
- [ ] ISA 第一步：`Op` + `OPS` 表 + `lowers_to`（载荷暂留枚举，先换分类 match）；第二步紧凑指令流随 JIT。
- [ ] bare `dynmod`（无 rtcl_std、io 关）三处 interp_cmd 未接线（不在支持矩阵，随 MODULARIZATION 重整）。
- [ ] 审计余项：M4 C16/C17/C18/C28；M5 C31–C34/S38–S40；M6 S23、interp limit/bgerror/cancel/share/transfer、C39；M7 C47/C51。
- [ ] 工具化：`rtcl-vm` clippy `unwrap_used/indexing_slicing/arithmetic_side_effects` 文件棘轮；`judge/panic-census.sh` 只许降；perf_event 环境。
- [ ] P2 ctor/dtor 未迁移 prelink；`oo::objdefine renamemethod` 类方法静默成功；PrelinkEntry 无 ns 重建重注册；Tier1 折叠不计步（文档化）。
- [ ] Tk/nsh：渲染器 wrap 一致性、a11y 深度、IME 深度（建议收口）、MSVC/macOS 矩阵、treeview DnD。

## ARCH 归属索引（根因在 `ARCH-TODO.md` §1，本清单只留执行拆解）

| ARCH 机制 | 本清单条目 |
|---|---|
| 命令解析/元数据咽喉 | `namespace import` 父链/候选集、`encoding convertfrom` 单参、split usage argv0、mathop literal-head |
| 错误帧协议 | 3 参 error 的 errorInfo 行号、初始 `errorCode`/`errorInfo` |
| 变量与命令可见性 | 全局初始变量集、test-support 后 `info commands`、upvar autoMkindex read-trace 链 |
| 递归 nesting 余量 | 显式 limit 差1/内联区域增量 |
| 编译器路由/表示层 | foreach lexical 路由、`Value` 字符串共享、`VarMap` Rc 键、lazy-string HostStr、ISA Op 表 |
| 错误/调用模型结构 | （ReturnOptions/INNER provenance/trace 回调帧已收口）余：错误帧极端 TIP#280 形 |
| 事件泵/引擎布局 | socket 阻塞 connect 嵌套泵、ioSock accept/event、HostExec 收敛、zlib 编码器布局（已 skip+self-oracle） |

## 已完成（一行索引；证据见对应账本）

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
