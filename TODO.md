# TODO — 可执行任务清单

> **2026-12-10 整理**：只留未完成任务；已完成批次压成一行索引（数字与
> 证据见 `docs/ACCEPTANCE.md`、`bench/BASELINE.md`、`specs/DIVERGENCES.md`）。
> 文档分工：架构债 → `ARCH-TODO.md`；裁定/长期约束 → `docs/ALIGNMENT-SPEC.md`；
> 缺口账 → `docs/ACCEPTANCE.md`；性能数字 → `bench/BASELINE.md`；
> 工程时间线 → `docs/HISTORY.md`。
> 当前门禁基线见 `ARCH-TODO.md` §0（judge 97/0、sweep 0、zlib 68/0〔4 例
> 引擎布局差 skip+self-oracle，用户裁定本轮不 reopen〕、oo 372/0 全绿、
> utf 176/0、util/msgcat/icu oracle 同分、string 1397/12、interp 359/0、
> unit 947/947，wasm 三轨构建绿）；acceptance **failed=206 / err=20**〔基线
> 18 + clock/io 60s 超时@load5.8；solo 78/81s 全过〕**/ GATE-RED 0**
> （runnable 通过率 98.6%+）。
> 收官轮一览见文末「已完成」- [x] 行账与 `ARCH-TODO.md` §收官轮一行账。
> **运行中**：无（下一批候选：binary 28 / 四域字段消减 / ERR 18 勘定 / 区域二期）。
> **性能杠杆排序（用户裁定 2026-12-14，ARCH-TODO §性能杠杆排序行）**：
> 1. ~~P3 字符串共享/COW~~（✅ 已合）；2. VarMap Rc 键（哈希探针减负）；
> 3. Tier1 覆盖面扩展；4. wasm 分配器调优。5. **tracing GC = 排除**；
> **区域分配器 = 批准执行（2026-12-15）✅ 首期形已合**（census + 实现，
> 二期面：escape 标记/融合 append 归区/宽区案）。
> **ARCH 优先**：条目标注 `（ARCH）` 者根因在 `ARCH-TODO.md` §1，
> 必须先按统一机制落地；禁止按用例/命令名特判的 ADHOC 修正。

## ARCH 优先识别（2026-12-11 核验）

判定规则：**根因跨命令/跨路径、需要统一状态所有者或解析机制** = ARCH；
单命令功能、数据版本、工具链 = 非 ARCH。ARCH 项先落机制/owner，禁止按
命令名、用例或错误文本特判。

| ARCH 类 | 本清单条目 | 唯一机制 / owner | 禁止的 ADHOC 形 |
|---|---|---|---|
| 变量/数组存储（性能） | `array size/exists/get` 全表扫描、set 元素键存储与基址缓存（`array default/for` 语义已核验） | `interp/vararena.rs`/`vars.rs`（Var/元素 API，bench 驱动） | 在 append/incr/lappend/array 命令里分别特判 |
| 命令解析/元数据 | split wrong-args argv0（~93 处）；namespace path/import/forget/children/export/which、嵌套 ensemble 候选与 mathop 编译形已收口（namespace.test 302/9，余 unknown retry/参数重解析、safe ensemble、teardown） | 命令表/ensemble + Tier1 literal-head 编译规则 | 按命令/子命令逐个改写 usage 或白名单 |
| 递归 nesting 余量 | 独立 `tcl_nesting` 已落（29.3.1-3/5）；余复杂 catch 体编译形状分层与 update 事件期 limit 生效（29.3.4/10b/11b） | 编译形状 catch 层 + update 边界 | 降 limit/命令特判 |
| 变量链接 / trace 时序 | unset 重建与链接帧语义、upvar bad level、autoMkindex 的 read-trace 链 | Var.link + trace 注册/触发模型（vars/trace owner） | 为 autoMkindex 单独插 read trace |
| 通道 / 事件泵 | socket 阻塞 connect 嵌套泵、ioSock accept/event 能力、通道同步空壳收敛 HostExec、严格解码策略（source/chan 共用） | channel/event/encoding 解码策略单源 | 为单个测试命令加轮询/特判 |
| 编译 / IR 表示 | unsupported assemble 的 bytecode 形态与新指令、ISA `Op`/`OPS` 表、Tier1 折叠计步 | 编译器/IR（rtcl-ir/rtcl-parser） | 在 disassemble/assemble 文本层逐指令对照 |
| Prelink / OO 生命周期 | ctor/dtor 未迁移 prelink、`renamemethod` 静默成功、PrelinkEntry ns 重建重注册 | OO prelink 生命周期 owner | 在 objdefine/rename 命令里补个别分支 |
| Interp 状态骨架 | 126 字段分解、`cmd_generation`/`tier1_epoch` 合并、eval 上下文 RAII | `interp` 状态组件（单一 invalidate/eval 上下文） | 继续加散落 bool/字段与第二套失效机制 |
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

- [ ] 新选项线：`regsub -command`、`lsearch -stride`、`clock add weekdays`、`clock scan -validate`、`chan configure -inputmode`、`encoding user`、`exec -encoding`、`subst -backslashes/-commands/-variables`、`vwait` 新选项（socket -nodelay/-keepalive 探针钉形待补。
- [ ] utility 族清单面对拍：`readFile`/`writeFile`/`foreachLine`/`tcl::process`/`tcl::idna`、`package files`。
- [ ] 移除项：`case` 命令、`puts`/`read` 旧变体（9.0 移除清单；rtcl 仍暴露 `case`；`trace variable|vdelete|vinfo` 已删）。
- [ ] `::tcl::` 命名空间命令集余量（9.1 共 27 个）+ `::tcl::pkgconfig` 键集余量（`dllfile,runtime` 等）。

### T5 namespace / 变量模型

- [x] 全局初始变量集与 `info vars` 可见性（2026-12-11 核验同 oracle）。
- [x] `errorCode`/`errorInfo` 初始面（核验同 oracle）。
- [ ] 变量 unset 重建/链接帧语义；`upvar` bad level 口径（upvar.test 余 4）。
- [x] expr 数组下标解析（`$foo("x)` 等边界与 oracle 逐字节一致）。
- [x] 相对限定名 9.1 定义-ns 解析律（N2，四语境探针裁决）+ 数组元素键守卫（N1）。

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

- [x] `encoding convertfrom/convertto` 单参错形（核验同 oracle）。
- [x] `namespace import` 自导入/父链/候选集（含 commands）与导入环、forget first-link（2026-12-11）。
- [x] **interp.test stack overflow / nesting 机制化**：子 interp budget/limit 继承、`interp eval` 不覆盖子 limit；独立 `tcl_nesting`（frames+显式 eval 层），29.3.1-3/5 与 C39 五形对齐。余 29.3.4 复杂 catch 体编译形状与 29.3.10b/11b update 事件期 limit。
- [ ] **test-support 约束翻转（ARCH）**：`namespace import -force ::tcltest::*` 后 `info commands` 不可列（验收 skipped 解锁阻塞项）。
- [ ] ERR 文件逐个收口（18 个，2026-12-15 盘点）：zipfs 族（zipfs/safe-zipfs）、chan transform 栈（ioTrans）、unicode/ICU 族（grapheme/unicodeNormalize）、网络族（httpProxy/socket）、运行器交互面嫌疑（fileName/fileSystem 单跑全绿、cmdAH/compile/main/range/listTypes/clock-ivm/clock-no-tzdata/utfext/safe-stock86）。
- [ ] upvar 链接语义余段（ARCH；autoMkindex ERR：EstablishAutoConfigureTraces 的 read trace 链）。
- [x] icu.test 58/0 = oracle 同分（icu_ffi.rs = tclIcu.c 对应物，dlopen 库名环 + 粘性律，N2 轮）。
- [ ] msgcat locale 深度面（msgs/*.msg）；wasm vendored 卷懒解压评估。

## 性能（未清杠杆）

> 数字与负结果见 `bench/BASELINE.md`；已完成项一行索引见文末。

- [x] Wasm-JIT C2e 值表示共享前缀 → P3 FrozenStrBuf + offset+len 视图落地（845ef04b）。
- [ ] stdlib 构建期 AOT（暂缓；全链差值 ~3.4ms，AOT 可消 1–2ms）。
- [ ] 大项3 侧模块共享线性内存（外部依赖 `--import-memory`，暂缓）。
- [ ] perf-lint AST 存量收编（rtcl-vm 425 disallowed_types + wasm 宏 2 例；report 模式棘轮）。
- [ ] JIT 原生 lower（A 族超指令直接 lower，免 `unfused()`）。
- [ ] `incr var [script]` 语句窗口 reopen（净负已两次回退；线索见 BASELINE「板点 2」）。
- [x] `Value` 字符串表示层可共享（ARCH）→ P3（共享冻结缓冲 + 视图态 + 写时物化）。
- [x] `VarMap/VarSet` 键 `Rc<str>` → P3 阶段 2 核验既有批已覆盖。
- [ ] `call_proc` 帧准备缓存余组合（画像确认可叠加 ≥2%）。
- [ ] foreach 路由余量（ARCH；`uplevel`/`namespace eval` 上下文的 `foreach_lexical` 镜像，sweep 验证）。
- [ ] vars/oo 链接变量指针稳定存储（缓议，目标数字已消失）。
- [ ] dloop 收尾 1.05×（cmd_dict IndexMap 查找 48%）。
- [ ] oo 收尾（invoke_method/exec_chain_entry 三层合并、resolve_object_arg String 化）。
- [ ] `Rc<Vec<ChainEntry>>` → `Rc<[ChainEntry]>`；嵌套 memo 复合键（低优先）。
- [x] offset+len 视图（P3；分配收益 −25/−20/−12.5/−33%）。
- [ ] set 元素键存储模型；基址跨迭代缓存（~5%，挂账）。
- [ ] OO 内存面统一 bench 脚本后重钉。

## 语义对齐（权威账 `specs/DIVERGENCES.md`）

- [ ] `interp alias {} name {} target` 创建形式（D-1，低严重度）。
- [ ] 可选：extract.py 补跨 case setup 提取，使 5 例语料自洽（tclsh 侧协议变更，谨慎）。

## 基础设施 / 结构项

- [ ] `kernel.perf_event_paranoid` 重启归 4——sysctl.d 或 CI 预设。
- [ ] JIT（rtcl-jit）暂停中：路线 C 已定稿（`docs/JIT-WASM-GC.md`），任务包 `TASK-JIT-WASM.md`；重启按 M1'（ABI v2 + Int 快车道）。
- [ ] JIT 侧步数预算：fuel/epoch imported mutable globals（随 M1'）。
- [x] lazy-string HostStr → P3 阶段 3 核验既有批已覆盖。
- [x] `Interp` 分解 → P2（157→97 字段/9 组件/RAII 五守卫）+ 收官轮字段消减蓝图（域4→域1→域2→域3，~69→~45）。
- [x] 失效机制合并 → P1（`invalidate(reason)` 单点 + 67 调用点 + 矩阵等价证明）。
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
| 命令解析/元数据咽喉 | split usage argv0、ensemble rewrite/unknown/parameters 余量（path/import/forget/children/export/which/mathop 已收口） |
| 错误帧协议 | 3 参 error 的 errorInfo 行号、初始 `errorCode`/`errorInfo` |
| 变量与命令可见性 | test-support 后 `info commands`、upvar autoMkindex read-trace 链（全局初始变量/path 可见性已核验） |
| 递归 nesting 余量 | 29.3.4 复杂 catch 体编译形状、29.3.10b/11b update 事件期 limit |
| 编译器路由/表示层 | foreach lexical 路由、`Value` 字符串共享、`VarMap` Rc 键、lazy-string HostStr、ISA Op 表 |
| 错误/调用模型结构 | （ReturnOptions/INNER provenance/trace 回调帧已收口）余：错误帧极端 TIP#280 形 |
| 事件泵/引擎布局 | socket 阻塞 connect 嵌套泵、ioSock accept/event、HostExec 收敛、zlib 编码器布局（已 skip+self-oracle） |

## 已完成（一行索引；证据见对应账本）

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
