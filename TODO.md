# TODO — 可执行任务清单

> **文档分工**（H4 拆分，2026-12-06）：本清单只收**可执行任务**（未
> 完成项）。
> - **裁定与长期约束** → `docs/ALIGNMENT-SPEC.md`（脚本不得 Rust
>   重写红线、pkgconfig 裁定、oracle 口径、性能门禁政策等）
> - **按测试文件的缺口账**（burndown / T1-T7 triage / 失败归组 /
>   收口索引）→ `docs/ACCEPTANCE.md`——由脚本/会话生成，以最近一次
>   acceptance 运行为准；会过时的数字不在这里维护
> - **性能数字台账** → `bench/BASELINE.md`（追加式，负结果留档防
>   重复推导）——每完成一项：本清单移入索引、BASELINE 记实证数字；
>   每新增一项，先在 BASELINE 补分析与方案再入列
> - **架构债总清单** → `ARCH-TODO.md`；条目与本清单重复/矛盾时以
>   ARCH-TODO 为准

## 对标迁移（Tcl 9.1，2026-11-25 起）

> 政策与裁定（oracle 口径 / 脚本红线 / 探针基线 / ::tcl:: 平行族）见
> `docs/ALIGNMENT-SPEC.md`；按测试文件的缺口账、triage 笔记与已收口
> 索引见 `docs/ACCEPTANCE.md`。本节只留未清任务；探针证据 =
> `judge/probes/<文件名>`。每完成一项：对应探针转绿 + `bash
> judge/run.sh` 全绿，条目移入 ACCEPTANCE 收口索引。

### T3 encoding / Unicode / 通道

- [ ] **rtcl-unicode 数据升级 Unicode 18.0**（9.1 bundled；Adlam 等
  新 script 的 digit 类，probe5/probe6）。
- [ ] **`source` 默认 UTF-8**（9.0 国际化线；rtcl 读脚本编码路径
  核对）。
- [ ] **通道读坏字节的 9.x 严格解码**：tclsh9.1 对 `read` 遇坏字节报
  `error reading ...: invalid or incomplete multibyte or wide
  character`，rtcl 仍按 8.6 逐字节出字符（T6 fuzz 差分实测；fuzz 比
  对已绕开）。

### T4 命令清单

- [ ] **列表族**：`lpop`/`lremove`/`ledit`/`lseq`（注意 9.1 TIP 746
  已去掉 expr 行为）/`lfilter`。
- [ ] **array**：`array default`（会改变 `append`/`incr`/`lappend`
  行为——单独钉语义）/`array for`。
- [ ] **新选项线**（探针未覆盖，按 9.1 文档钉）：`regsub -command`、
  `lsearch -stride`、`clock add weekdays`、`clock scan -validate`、
  `chan configure -inputmode`、`encoding user`、`exec -encoding`、
  `subst -backslashes/-commands/-variables`（9.1）、`vwait` 新选项
  ——socket `-nodelay/-keepalive` 已在 chanres 批落地（探针钉形待
  补）、`info loaded ?prefix?` 已落（静态核对）。
- [ ] **utility 族清单面对拍**：`readFile`/`writeFile`/`foreachLine`
  （tcl-stdlib 已载——`info commands` 清单面待复核）、`tcl::process`、
  `tcl::idna`、`package files` 静态核对（info2/tclns 清单）。
- [ ] **移除项**：`case` 命令、`puts`/`read` 旧变体语法、`trace
  variable|vdelete|vinfo`（9.0 明确移除清单；rtcl 现仍暴露 `case`）。
- [ ] **`::tcl::` 命名空间命令集余量**（9.1 有 27 个——`process` 等
  余量）+ `::tcl::pkgconfig` 键集余量（`dllfile,runtime` 等；
  pkgconfig 语义裁定见 `docs/ALIGNMENT-SPEC.md` §3）。

### T5 namespace / 变量模型

- [ ] **全局初始变量集与 `info vars` 可见性**：9.1 下空 ns eval 的
  `info vars` 不含 tcl_* 系统变量（q114b/u72/p-uplevel-ns/trv_p8）。
- [ ] **`errorCode`/`errorInfo` 初始不预置**（ec2）。
- [ ] **变量 unset 重建/链接帧语义**（vm3/incr_frame）。
- [ ] **`upvar` bad level 口径**（upvar_levels）。
- [ ] **expr 数组下标解析**：`$foo("x)` 报 `invalid character in
  array index`（pidx/pidx3）。

### T6 TclOO

- [ ] **`oo::class`/`oo::object` 子命令清单**：`properties`/
  `creationid`/`isa`/`vars`（oo5）。
- [ ] **对象编号计数口径**（oo1/oo3/oo4/oo7/oo8/oo9：`::oo::Obj20`
  vs rtcl `::oo::Obj11`——9.1 启动预建对象多）——裁定对齐计数或探针
  豁免。
- [ ] **OO 错误文案**：`method name ?option? args body` 等。

### T7 内部口径 / unsupported

- [~] **`tcl::unsupported::assemble` 残差**：a_getbc 的 info bytecode
  形态（push1 融合 op vs oracle push、指令编号、codefrom/codeto——
  字节码表示层对齐，独立项目）+ 其余新指令执行体（指令清单已逐字
  更新 9.1、swap 已落）。
- [ ] **`tcl_library` 等系统变量值语义**（cmp_globals：zipfs 报告面
  已对齐——余系统变量逐个盘点）。

### T9 语料与工具链（迁移收尾）

- [ ] **case 级 burndown 重建**：`judge/extract/extract.py` 提取源已
  指 9.1.0 `tests/`；现 acceptance（tools/acceptance.sh）为文件级，
  case 级账待重建。
- [ ] **bench 基线对 tclsh 9.1 逐项重测**（2026-11-26 起基准 oracle
  已换 9.1；历史微基准数字重标——进度见 `bench/BASELINE.md`）。
- [ ] **迁移完成后**：docs/PRODUCTION.md 差异分析改写为对 9.1；
  `JUDGE_ORACLE=tclsh` 保留为 8.6 历史基线入口。

### T10 清单对齐（runtime 实测缺口）

> 识别工具：`tools/cmddoc/inventory.py`（oracle tclsh9.1 ↔ rtcl
> release 双端逐面比对，产出 `docs/commands/inventory.json`）——识别
> 一笔记一笔，逐项转绿后移入 `docs/ACCEPTANCE.md` 收口索引。

- [ ] **`::tcl::Hist*` 族清单面复测**：tcl-stdlib 落地后真实
  history.tcl 已 boot 载——原账（9 proc 缺失）针对旧 stdlib.tcl 单
  proc 形态，待 `info procs ::tcl::Hist*` 对拍复核是否自愈。
- [ ] **顶层 proc 形态差复测**：①`unknown`——vendored init.tcl 已载
  脚本 proc，`info procs` 面待复核；②`throw`——已下沉 Rust builtin
  （C 内建资格，红线合规），清单面对拍待复核。
- [ ] **`::tcl::tm::path`（rtcl-only）eager 注册残留**：真实 tm.tcl
  经 tclIndex 首用才载已落地（boot 面无 tm ✓）——rtcl 特有
  `::tcl::tm::path` 的注册位置（::tcl:: vs ::rtcl::）待裁定收口。
- [ ] **`info procs` 对非规范名隐藏**：自有脚本 proc（约 30 名）在册
  可调但不可列——修法已定：`info procs` 对 proc 表不过 hidden 滤网
  （oracle 语义 = 「全部脚本 proc」）。
- [ ] **拆分调用 wrong-args usage 拼写（objv 战役余量）**：oracle 嵌
  调用名 `::tcl::string::length string` vs rtcl 顶层形——ensemble
  分发臂按子命令重写 argv0（顶层 =「调用名 子命令」/拆分 =「调用名」），
  ~93 个 wrong_args 位点 args[0] 直用；拆分形 sweep 设计：family 分
  发器 usage 头规则 = 调用名 ≠ 族根名 → args[0] 逐字，否则字面（顶
  层零变化）；判别式备选 `args[0].ends_with("::<sub>")`。perf-gate
  须无后台任务静默机跑。顶层三分歧已修（chan seek / info frame /
  file atime 上限先行，ua2 电池对齐）。
- [ ] **zipfs mkimg/lmkimg/lmkzip/mkkey/mountdata 能力面**（rtcl 报
  not supported in this build——oracle 为真实现）。
- [ ] **mathop 余 7：编译形 ≥4 参 REVERSE 折叠判别**（mathop-6.5/
  6.6 + 7.5/7.6 + 8.5/8.6 族）：oracle 编译形 literal-head 调用对
  ≥4 词 REVERSE 参数序再左折叠（`& 1.0 2 3` → [3,2,1.0] 首参报
  RIGHT）、runtime 形正常序——两形并存且 oracle 自身即不同序；rtcl
  单一 runtime 分发不可判别——需 Tier1 literal-head mathop 特化
  （编译期识别 literal mathop 头 + ≥3 参发 REVERSE 形）。
- [ ] **`::tcl::unsupported` 仍缺 5**：disassemble（拆分层挂名——
  rtcl 自有指令集文本不兼容已定调）、getbytecode（字节模型已对齐
  214677eb，未挂命令名）、**grapheme**（9.1 = vendored utf8proc：
  tclGrapheme.c 1030 行八子命令 index/length/next/offset/prev/range/
  reverse/split + UAX#29 断算法（GB1-999 + GB9c InCB + GB11 状态机 +
  GB12/13 RI 配对）+ 数据链 stage1table→stage2table→properties——
  需生成器解 utf8proc_data.c 的 properties 结构体表 → Rust 范围表
  （`tools/gen-grapheme-tables.py` 已起草）；prev = 安全回扫
  （IsPossibleContinuation/IsPossiblePrefix 前向重扫））、loadIcu、
  representation。
- [ ] **encoding convertfrom 单参 = bad option**：oracle 单参非 `-`
  前缀也当选项名解析（`bad option "a"`——Tcl_GetIndexFromObj 检测先
  行）；rtcl 报 wrong # args。修 = `rest.len()==1 &&
  !starts_with("-")` → bad option 错形（encsys_system 探针 fail 因，
  pre-existing 分歧）。
- [ ] **namespace import 自导入拒判 + 父链解析**（error.test ERR
  因）：①`namespace import -force ::gcmd`（:: 自导入）rtcl 报 into
  itself、oracle 合法；②全局导入命令在子 ns eval 内不可解析（命令
  解析链 = 子 ns → 父链 → ::，rtcl 未达 :: 的导入命令）——error.test
  第 23 行起全断。最小复现 /tmp/nsimp.tcl、/tmp/imp.tcl；triage 细节
  见 `docs/ACCEPTANCE.md`。
- [ ] **namespace import 不搜 commands**：`namespace import
  tcl::unsupported::assemble` 仅搜 procs → C 内建导入即空——候选集
  须含 commands（oracle 同形）。resolve_command_key 的 import_aliases
  补丁已落（rename 面就绪），待联动收口。
- [ ] **errorInfo 行号族**（error-2.3/2.6）：3 参 error（含 options
  的 ControlFlow）路径的 pending 载荷线 = 1（body 首行/未更新）vs
  oracle = 3——vm_exec 编译体 pending 载荷线对 3 参 error 的
  site.line 映射（对照 2 参臂；2 参同形正确）。插桩定标账见
  `docs/ACCEPTANCE.md`。
- [ ] **interp.test stack overflow**（interp-15.8 后 `uplevel 1
  $script` 递归——interp 机器深度核算缺口；**崩溃级最高优先**）。
- [ ] **test-support 约束翻转**：testConstraint 经 `namespace import
  -force ::tcltest::*` 后 `info commands` 不可列（列表来源可见性，
  117 vs 实际数百；testbytestring 本身可调）——**验收 skipped 解锁
  阻塞项**，需下钻 info commands 列表来源。
- [ ] **ERR 文件逐个收口**（挂点各异；挂起深度表/五因定位账面见
  `docs/ACCEPTANCE.md`）：encoding（-profile 选项缺失，encoding-16.17
  后中止）、exec（`exec [interpreter]` 子进程面）、ioCmd（iocmd-21.19
  后）、fCmd（引导即挂）、chan/ioSock（chan-16.9 socket accept/event
  面——**能力缺口非快速修复**）、clock 族（DataDir 全语境组合态，
  见 upvar 余段条）。
- [ ] **upvar 链接语义余段**（autoMkindex ERR）：第一环已落
  （variable 无值形落「已声明未定义」ns 变量槽五件套）；级联环 =
  EstablishAutoConfigureTraces 的 read trace 链（声明落槽 + 挂
  read trace → 首读写穿）；clock-ivm 首面已落
  （::tcl::unsupported::clock::configure，tclClock.c
  ClockConfigureObjCmd 同构），余 DataDir 全语境组合态另案续。
- [ ] **icu.test**（58 faces）：真 ICU C 库功能面——rs 复刻不成比例，
  入档缓议（ensemble 经 namespace path 解析已修，2/58 通过）。
- [x] **info frame 机器（TIP 280 全谱收敛，2026-12-08）**：`info.test`
  **283/288（5 skip，0 failed，+152 翻绿）**！完整落地 Tcl 9.1 TIP 280
  三件套：① `ContLineLoc`/`clNext`（`ByteCode.cl_locs`/`const_cls` +
  `LineIndex::build` 合并物理换行与隐形续行 + `ValueInner` 复用 `_pad`
  零开销 `tip280_flags` + `LINE_CL_MAP` + `Word::Concat`/`EvalScript`
  逐括号行号与派生切片 + `subst`/`switch`/`if`/`for`/`while`/`foreach`/
  `dict`/`try`/`proc`/`apply`/`eval`/`uplevel`/`namespace eval`/`interp
  eval` 全链路传播）；② `lineLAPtr` 字面量实参溯源栈（`TclArgumentEnter`/
  `Get` + `eval`/`uplevel` 纯规范列表零重解析快路径 + `$args` 形参直存
  `Value::from_list_cached` 兼降分配）；③ 独立 `CmdFrame` 栈 + 物理
  `phys_call_frame` 精确对齐 `TclInfoFrame`（`level` 仅对可见 varFrame
  输出、`uplevel` 保留调用方 `proc` 键、`f220.tcl` 9 层 `tcltest` 帧栈
  逐字节同 oracle）。同批关闭 `info.test` 剩余 30 项（`info cmdcount`/
  `cmdtype`/`script`/`library`/`patchlevel`/`tclversion`/`nameofexecutable`/
  `globals`/`vars`/`args`/`body`/`default`/`precompiled`），并移除
  `CallFrame` 废弃 provenance 字段与 `ProcDef.qualified_name` 预计算
  （`fib24` 72.6ms→42.8ms、-41%；`sum100k` 3.3ms vs oracle 4.9ms）。
  门禁：`judge 97/97`、`upvar 62/0`、`switch 144/0`、`vm-lib 909/909`、
  `rtcl-parser 358/358`、`cargo check --workspace` 全绿。

### T-tcl-stdlib vendored 真实标准库（余项；裁定见 ALIGNMENT-SPEC §5）

> 已收口索引（2026-12-04，gate = `bash judge/gates/tcl-stdlib.sh`）：
> 里程碑 A（真实 init.tcl/history.tcl 引导）、里程碑 B（package
> require tm 包五件）、随批核心缺陷修复（vars.rs trace 崩溃/file
> ensemble 前缀解析/$argv0/tcl_platform 面）、errorInfo 对齐转正、
> tm-eager 转正、`-encoding` 真解码、`package files` 追踪、`::` 前缀
> 数组元素键、`-f` 模式 Hist\* 族摘除、safe interp 面对齐、跨 interp
> errorCode 盖章、zipfs 报告形态对齐（cmp_globals 收口）、扩展层独立
> + 垫片清零（stdlib.tcl/stdlib_ext.tcl 删除 → rtcl_ext.tcl）。

- [ ] **里程碑 C——clock.tcl 脚本层**（stretch，收益重估：rtcl 原生
  clock 已与 oracle 逐字节一致，脚本层只补 `::tcl::clock` 名字空间
  形态——boot C 面 14 命中按名挂载（rtcl clock.rs 原语别名）→
  GetDateFields/ConvertLocalToUTC 等日期原语 Rust 端口 → tzdata
  读取；依赖面已在（tzdata/ vendored 随库）。
- [ ] **余项**：msgs/*.msg 的 msgcat locale 深度面；wasm 的 vendored
  卷内存驻留面（5.9MB blob 已随构建内嵌，运行时懒解压待评估）。

## 性能优化（剩余杠杆）

> 数字与负结果台账见 `bench/BASELINE.md`；本节只留未清任务 + 已收口
> 索引。

### Wasm-JIT（feat/wasm-jit 合入后的剩余项）

- [ ] **C2e 值表示共享前缀（返回值路径的真剩余成本）**：火焰图头部 =
  memory_copy/memmove（每调用 arena 前缀 memcpy 池化刷新）。改
  `Rc<arena前缀>` 共享 + 尾部 Vec 写时分离（value_of 读前缀零拷贝，
  tag_value 写尾部）——每调用 memcpy → 引用计数提升。返回链其余环节
  （imm tagging / res_reg 单跳 / [val,rc] 直透 / 掩码门控 flush /
  RETAIN_LEAVE 引用计数）已最优。火焰图管线：rust-perf-lint 子模块
  scripts/flamegraph.sh 三通道 + alloc-probe + perf-compare.sh；
  node 负载配方 bench/profile/fib-wasm-load.mjs（PROF_MS 环境变量）；
  coarse 归因 `perf record -F 997 --call-graph dwarf -- node 负载.mjs`
  + inferno-collapse-perf 折叠，C2a/C2b 基线折叠栈在 bench/profile/。
- [ ] **stdlib 构建期 AOT**（实测后暂缓，2026-12-04 数据驱动）：全链
  差值 ~3.4ms，AOT 可消除部分 ≈1-2ms，剩余为 wasmi 引擎 init；工程
  代价（manifest 序列化 fails 表/l2 常量索引/features + 构建指纹同
  步）不成立——暂缓；启动预算收紧再按 BASELINE 配方实施。
- [ ] **大项3 侧模块共享线性内存**（外部依赖，暂缓）：spencermod 改
  `--import-memory` + 五函数数值 C ABI、dynmod (ptr,len) 直传——
  spencermod.wasm 为外部工具链预构建产物，重建需外部 Spencer 工具链
  + 共享内存堆基协调；就绪后按 docs/MODULARIZATION.md §3.1 模式。
- [ ] **perf-lint AST 存量收编（低，report-mode）**：strict clippy
  rtcl-jit 已 0；vm 425 disallowed_types（Rc<ByteCode> 等核心共享模
  型）+ wasm 宏 2 例为可见存量；按 baseline 棘轮分批收编或维持
  report。
- [ ] **JIT 原生 lower（可选，JIT 侧）**：接受 A 族超指令并直接
  lower，免 `unfused()` 展开（清单见 `docs/JIT-OPCODE-DELTA.md` §4）。
- [ ] **语句窗口 reopen（负结果在案）**：`incr var [script]` 完整实
  现（4 op+编译器+融合窗）语义全绿但净负（dloop +107%），两次止损
  回退——reopen 线索：RTCL_DBG 逐写点插桩对比新旧每迭代 flush 序
  （BASELINE「板点 2」节）。

### 表示层重构（用户已授权，Tcl byte-2-byte 语义为红线）

> Round S 实测键 `Rc<str>` 化中性偏负已回退——键表示层在此架构关闭
> （见 BASELINE「VarMap RC 键表示层」节）。剩余四条仍有效：

1. **`Value` 字符串表示层可共享**：`ValueInner.string` 从
   `OnceCell<String>` 改为可共享句柄（如 `StrRep::Shared(Rc<str>) |
   Owned(Box<str>)`）+ `Value::str_handle() -> Option<Rc<str>>`：
   常量池/派发站点名共享同一句柄，命令名/变量名比较走 **ptr 快路径**
   （oovars/dloop 画像里 memcmp ~8% + hashbrown 探测的字符串比较部分
   是目标）。`append`/字符串改写走 COW；JIT 不触 Value 内部（仅
   ABI）✓。
2. **`VarMap/VarSet` 键 `Rc<str>` + ptr-first Eq**（`Borrow<str>` 保
   &str 查询）：link/prelink/OO memo 路径用共享句柄插查，探针 eq 去
   memcmp；插入时用已有的 memoized `Rc`。
3. `call_proc` 帧准备缓存（按 ProcDef 预置 slots/绑定顺序）——主体
   已由 Round AF/AH/AI 落地（fib 0.85x→0.83x）；余借用合并等后期
   配方需画像确认可叠加值 ≥2% 的组合（配方与逐项 <1% 清单见 BASELINE
   与 OO 第二批 Round AF 节）。注意红线：`info level 0` 的语义是
   「调用时刻的词快照」，level0 惰性化不可行。
4. 空循环基线（dispatch + region 簿记）：深水区轮画像后判定**不动**
   （micro_base 每迭代仅 2 op；残项语义必需）——除非新画像翻转。

### 目标未清零的板点（画像显示热点再做）

- [ ] **foreach 路由对齐**（G9f 存档，G24 framed 双模式已落一半）：
  剩余 `uplevel`/`namespace eval` 上下文的 `foreach_lexical` 路由镜
  像验证（`foreach_inline_shape` 的 word-srcs 条件）——用 sweep 逐
  上下文验证。
- [ ] **vars/oo 链接变量 → 指针稳定存储**（⏸ 缓议，目标数字已消失
  ——oovars/oo2 均 <1.0x）：VarMap newtype（封装 insert/remove/
  clear/retain，自动 generation bump）+ 链接变量 `*const Value` 指针
  缓存（traced 变量走原路径）；Round S 全消费面改造实测性价比为负
  ——待 dloop/vars 重新放大再评估（方案存档 BASELINE G9f 节）。
- [ ] **dloop 收尾 1.05×**：cmd_dict 的 IndexMap 查找为固有大头
  （48%）；`get_index_of` 字符串键 → 可尝试 Rc<str> 键 + 指针缓存。
  `bench/scripts/dloop.tcl`。
- [ ] **oo 收尾**：G25 池化已落；剩余 `invoke_method`/
  `exec_chain_entry` 分层调用（3 层函数）可合并、`resolve_object_arg`
  （String 化）调用点梳理。`bench/scripts/oo_bench2.tcl`。
- [ ] **OO 派发 per-call 字符串面**（Round O 画像旧账，oovars 已
  <1x——缓议）：prelink 索引预计算、ChainEntry owner 表 Rc、站点级
  memo（OoCallCache 已落）、head_cache typed 比较 → Rc 身份共享。
  画像显示 OO 热点回升后再逐项评估。

### 性能已收口索引（一行账；数字见 BASELINE）

- WasmSession 零分配复用 + legacy_abi 删除（2026-12-03）。
- 浏览器 pkg 零跳直表（patch-table-export.mjs）+ 现代 Wasm 特性指令
  + --wasi wasm-opt -Oz（2026-12-03）。
- Module 内互调直连：自递归 + 跨成员（BundleUnified→C2 退役）；
  module_fast_entry mailbox 接线（2026-12-03/04）。
- 方案 C ABI v3：C1 handler-table（零 JS 跳）+ C2 帧表（wrapper 自持
  帧 + 帧感知局部路由 + 自/跨成员尾调，82cc44d/dd3529c/5f539ae）——
  bench_pure_int V8 17.79×、互递归 9999 层 O(1) 栈。
- name-keyed 超指令（Round G）、nanopass 融合（Round F）、fe 求和
  迭代（p 段 9 op→2 op）。
- OO prelink 去税 + 变量语义修正（Rounds Q/R）；OO 派发站点级 memo
  OoCallCache；call_proc 帧池双清/帧准备（Round AF/AH/AI、深水区轮）。
- rtcl-vm 边界 unfused()（Round P）；gets 循环 2.6×（行界先行扫 +
  SWAR find_byte，0.92× 反超）；站点惰性化 Round W 审计后关闭；
  WASI fast 路由排查（c2d0ea2）；wasm data 段盘点（剥注释 38KB）。
- 已实验关闭/判定不做：while 体尾融合（+1.54% 回退，Round Z）、
  `my` 缓存复用与免 format! 门禁（无收益回退）、键 Rc<str> 化
  （Round S 中性偏负）等——负结果与回退细节在 BASELINE；S1/S2/S3
  关闭判定见 `docs/DESIGN-value-handles.md` 1.5/1.6 节。

## 性能候选（评估结论存档，未排期）

> 来自 clippy 归零批次途中的性能评估——本轮只记录不实施；bench 显示
> 热点后再入「性能优化」。

- [ ] **`Rc<Vec<ChainEntry>>` 双重间接 → `Rc<[ChainEntry]>`**：切掉
  一层 Vec 头部（oo 链 memo 与 `ActiveMethod` 快照共用该形状）。机械
  小改，列为第一个 bench 候选（`bench/scripts/oo_bench2.tcl`）。
- [ ] **嵌套 memo 复合键**（`chain_memo`/`key_memo`）：双层
  `FxMapK<Rc<str>, …>` = 每次查找两次哈希 + 两次 Rc 间接。候选：单层
  复合键 `(Rc<str>, Rc<str>)`。**优先级低**——冷路径 memo（miss 才
  付出），bench 显示 OO 热点后再做。
- [ ] **offset+len 替代 `Rc<str>`（用户提议，评估为大手术）**：当前
  `Rc<str>` 已通过 refcount 免拷贝（parse_cache 以整段源码为键）；
  改 span 模型需动 parser 的 Word 表示与缓存键设计。收益点在 wasm 侧
  （减少分配器往返）。前置条件：bench 显示源码分配占比 >5%。

## 语义对齐（与 specs/DIVERGENCES.md 同步）

- [ ] 可选：extract.py 补跨 case setup 提取，使 5 例语料自洽
  （tclsh 侧协议变更，谨慎）。
- [ ] `interp alias {} name {} target` 创建形式（空解释器占位参数；
  OPEN 语义分歧，严重度低——DIVERGENCES.md D-1）。

（已收口索引：case 级 4072/4072 严格对齐达成（8.6 时代口径，5 例
tclsh 独立运行时上下文失败非 rtcl 缺陷）；整数溢出改精确 BigInt 宽
化；rename 遮蔽复核两引擎一致——详账见 DIVERGENCES.md。）

## 原生 Tk —— 需 nsh/fork 渲染侧升级的任务（2026-11-12）

> rtcl 侧的纯语义差距已随 wish 对照（`specs/tk/run.sh` 八遍）基本
> 清零；对照基建（八遍脚本 + tkprobe）可随时回归。以下是渲染器功能
> 升级或平台工作项。

- [ ] **渲染器 wrap 一致性**：渲染折行点已与模型一致，但渲染行宽比
  模型窄约 15%（同字体栈问题）；`text_request_pixels` 已导出，渲染
  器按其约束 layout。
- [ ] **a11y 深度**（fork：nsh-platform-* access；2026-11-16 评估）：
  nsh 侧 per-view GtkAccessible 已通，rtcl 桥接面仅 3 处关键标签。
  阶梯：A) 桥接批量补 accessibility_label（小改高值）；B) Canvas 逐
  项语义需 fork canvas 暴露 per-item a11y 子树（大改）；C) 菜单键盘
  导航 + AT-SPI 树验证需读屏环境（本环境 Xvfb 无 AT-SPI 总线，不可
  完整验证）。
- [ ] **IME 深度**（建议降级/收口）：Tk 8.6 的 XIM 语义 = 只在 commit
  后产生 `<Key>`/`%A` 事件；rtcl 的组合完成字符已由 nsh 原生 input
  承担——残余的「组合中状态进 %K/%A」实际超出 Tk 语义，做齐反而偏离
  对照基准。建议：确认对齐即可，不实现。
- [ ] **MSVC 构建矩阵**（平台）：Windows 现为 x86_64-pc-windows-gnu +
  MSYS2 路线（全绿）；MSVC 工具链未测。
- [ ] **macOS 平台**（硬件）：nsh-platform-macos 存在，未验证；
  Homebrew/部署链待建。

（已收口索引：`-alpha` 渲染通道（fork SetOpacity + rtcl 接线）；
字体栈统一（canvas text 走 item -font→CSS shorthand，残差 3-6% 为
Xft 与 pango hinting 差不追）；ttk 主题视觉化（SCALE_OPTIONS 等；
残余 = 渲染器侧样式系统重构，不做）；treeview drag/drop DnD（共享
写核 + 实时列宽）。）

## 基础设施

- [ ] perf 依赖：`kernel.perf_event_paranoid` 每次重启回 4——写入
  sysctl.d 或 CI 环境预设。
- [ ] JIT（rtcl-jit）暂停中：内存管理/编译管线设计已定稿（路线 C，
  `docs/JIT-WASM-GC.md`）；任务包已就绪（`TASK-JIT-WASM.md`，重启时
  直接派发）；若重启，按新文档 M1'（ABI v2 + Int 快车道）执行（见
  HANDOFF.md §5/§6；解释器为主要引擎的前提下优先级最低）。
- [ ] JIT 侧步数预算：A1 eval 步数预算只覆盖解释器与 vm_exec 回边
  ——JIT 编译的 proc 内纯控制流循环绕过全部计步点。**方案已定**：
  fuel/epoch imported mutable globals（`docs/JIT-WASM-GC.md` §3），
  随 M1' 落地。
- [ ] lazy-string（独立于 JIT 的 wasm 边界优化，可先行，设计见
  `docs/JIT-WASM-GC.md` §6）：`InternalRep::HostStr(u32)` +
  `HostStringBacking` trait（choke point = `value.rs` 的 as_str 物化
  入口）；rtcl-wasm 默认 on。前置：string.allium 加 astral probe
  裁决 `string length` 三方语义。

（~~rtcl-core `embedded` no_std 构建修复~~——已绿：quick-gates
`vm-embedded` 门（`cargo test -p rtcl-vm --no-default-features
--features embedded --lib`）在位，条目关闭（2026-12-06 订正，以
ARCH-TODO H4 为准）。）

## perf/interp-arch-opt 评审跟进（2026-10-18，PR #1；wave-2 已修大半）

- [ ] P2 ctor/dtor 未迁移 prelink（双轨 OO variable 链接实现并存；
  ctor/dtor 每对象创建仍付拼串+重解析成本）。
- [ ] P2 `oo::objdefine <obj> renamemethod` 对类方法静默成功且不改名
  （tclsh 报 "method old does not exist"）——wave-2 探针发现的预存
  分歧。
- [ ] P2 PrelinkEntry.registered 一次性注册无 ns 重建重注册路径（触
  发面极窄：对象 ns 被删后按同名重建）。
- [ ] P2 内联折叠 Tier1 命令不计步（直线大编译体 max_steps 低估）
  ——设计取舍，文档化即可。

（已收口索引：P1 prelink 去 seed 语义回归；P1 OO proc_memo 单槽 ×
实例 ns 身份（多槽 evict-oldest）；P1 consts_code ABA 窗口；P2
proc_memo 身份缺 method 名；P2 方法帧 `info vars` 不列链接名；P2
tier1_epoch 名单缺 lappend；P2 融合臂慢路径直调跳过 err_code_raised
重置；P2 varmap.rs 注释错误——均 wave-2 已修。）

## 代码审计后续（2026-11-23 轮，specs/CODE-AUDIT-20261123.md）

> 审计确认 30 余类脚本可触发的崩溃/挂起与 11 类静默错误；逐条清单
> 与复现见审计文档（编号 S/C/P）与 `judge/crash-probes/`（门禁
> `judge/crash-gate.sh`，提交前与 judge/sweep 同跑）。本节只留结构
> 动作与余项。

**已收口索引**：M1 止血（S1–S10，12 panic 点）；M2 栈安全（S11–S22，
统一 StackGuard + 解析/编译深度上限 + 数据驱动递归改显式栈迭代）；
M3 资源治理（InterpLimits 四上限 + try_reserve）；M4 静默错误第一批
（C1–C15/C19–C27 + S41）；M5 OS 面（S31–S37：exec 死锁/socket close
/文件安全四项）；M6 能力模型（S24–S27：interp 命令族按 tclInterp.c
重做 + safe interp 面）。

- [ ] **M4 余项**：C16 ARITH 首帧关键词（**两引擎不一致**，sweep 未
  覆盖）、C17 `lt/le/gt/ge` 运算符（语言层取舍）、C18 `READ/LOOKUP
  VARNAME`、C28 `namespace eval` 内的 `tailcall`。
- [ ] **M5 余项**：C31 `@通道` 重定向、C32 宿主 exec 路径、C33
  `file attributes`/`~user`/`socket -server`、C34 跨文件系统 rename、
  S38 HTTP 超时、S39/S40。
- [ ] **M6 余项**：S23（栈溢出后实例失效，未修）；`interp limit`、
  `bgerror` 设置、`cancel`、`share`、`transfer` 未建；C32 宿主 exec
  路径；C35–C39（C39 是有效递归深度只有 tclsh 的一半）。
- [ ] **M7 性能余项**（一项一个小提交，每项带前后数字和一条探针）：
  C47 回引预算；C51 trace 与编译后的命令（`append` 每个值一次写
  trace、读 trace 报错后 `incr`/`lappend` 的行为、`unset` trace 的
  errorCode）。
- [ ] **工具化防线**：排查其余探针是否也在两个解释器上共同早退而空
  转（`smallface_p24` 是）；`rtcl-vm` 开 clippy `unwrap_used`/
  `indexing_slicing`/`arithmetic_side_effects`（先按文件棘轮，再全
  量）；`judge/panic-census.sh` 的计数只许降。

### op 码表（ISA 方向，M4/C1 的结构性解法）

现状：指令是 `Vec<OpCode>`——141 个变体的 Rust 枚举，最宽变体 5 个
操作数，`size_of::<OpCode>() == 16`（`Pop`/`Dup` 也占 16 字节）。
后果有四条，都能在审计里找到对应的缺陷：

1. **操作数裸 `as u16` 收窄**（C1）：常量池/局部表/argc 超过 65535
   即静默截断；`validate.rs` 在运行期是死代码。
2. **每个 op 前的两次分类 match**（`exec_inner` 的 `begin_cmd_site`
   与 `top_op_class`）：带载荷的枚举无法转成下标，只能靠 match。
3. **超指令的七处同步**：枚举变体、编译器发射、热通道臂或 `exec_op`
   臂、`top_op_class` 臂、`begin_cmd_site` 臂、`unfused()` 臂、JIT
   lower 臂——每加一个融合要改七处。
4. **宽窄两套变体**（`PushConst`/`PushConstWide`）由枚举承担了本该
   属于编码器的宽度选择。

目标形态：

```rust
#[repr(u16)] enum Op { PushConst, LoadLocal, CmpSlotImmJumpFalse, /* … */ }  // 纯码，无载荷
struct OpInfo {
    name: &'static str,
    flags: OpFlags,                    // PURE | HAS_SITE | TIER1 | JUMP | CALL
    operands: [OpKind; 5],             // Const | Local | Slot | Imm | Site | Target | None
    lowers_to: &'static [(Op, &'static [OperandMap])],   // 超指令的声明式展开
}
static OPS: [OpInfo; N];               // 唯一真源
```

- 指令流 = `op: u16` + 按 `OpKind` 选宽度的操作数（窄形默认、值放
  不下时发宽形）——宽度选择回到编码器，C1 那类截断由构造消除。
- `top_op_class` / `begin_cmd_site` 变成 `OPS[op].flags` 的位测试；
  `unfused()`、反汇编、JIT lower 读 `lowers_to`；新增融合 = 加一行表
  + 一个执行臂。
- `validate` 改成编译期断言（debug/test 构建必跑）。

**分两步，风险不同**：

- 第一步（小、可先做）：只引入 `Op` + `OPS` 表与 `lowers_to`，指令
  载荷仍留在枚举里，先把分类 match 和 `unfused()` 换成查表。
- 第二步（重写级）：换紧凑指令流。直接性能收益**未测**——已知的是
  派发税约 20ns/op（直接线程化可到 7ns，见 PRODUCTION.md §5），编码
  本身占多少需要先 perf 制导；它的确定性收益在正确性与维护成本，以
  及 JIT/AOT 缓存的线性解码。建议随 JIT 重启一起做，由 judge + sweep
  两个门禁兜底，不插在安全工作前面。

### 其他结构项

- **`Interp` 分解**：126 个字段；错误帧协议靠约 230 处手工保存/恢复
  的标志位（C3/C4 的来源之一）。先把 `err_*` + `cur_cmd_*` + 词法
  标志收进一个带 RAII 守卫的上下文结构，`top_slots` 的失效也走同一
  入口。
- **两套手工失效机制**（`cmd_generation` / `tier1_epoch`）合并为一个
  带原因枚举的 `invalidate()`。
- **数组容器**：`array size/exists/get` 现在按作用域变量总数扫描
  （P5），需要 `base → 元素集合` 的索引。
- **通道层**：同步空壳（P1/P9、S32）——缓冲读取 + `poll` 事件循环，
  exec 统一到已有 `poll` 的 `HostExec` 路径。

## 遗留清欠总账（2026-11-29 盘点起，余项）

> 本节是旧总账的**开放余项**；已收批次的结论入索引，数字入
> BASELINE/账本，勘误记录以 BASELINE 为准。

### 性能挂账（真余量）

- [ ] **set 面元素键存储模型**：`Rc<str>` 键分配 vs Tcl objv 零拷贝
  共享——数组元素写路径的残余余量，挂账明确。
- [ ] **基址跨迭代缓存**（hash→slot/gen 单条目）：量级 ~5%，宁缺毋
  滥挂账。
- [ ] **OO 内存面待统一 bench 脚本后重钉**：旧「OO 1.02×/1.43×」口
  径系非法脚本错误路径 RSS/churn 峰值伪影，已勘误；`P new` 生成后调
  用复测两形（简单形 0.64×、覆盖形 0.85× @2000）rtcl 均低于 oracle
  ——待统一 bench 脚本后重钉结论（含 ooperf links 表 +380B/实例与
  PERFARCH #7 构造惰性化合并看待）。

（已收口索引：D3 单引擎收口（树执行器删除）+ try on-code 前置校验 +
锁中毒定点免疫化 + 门禁加固（stale-binary 防线）等 2026-11-29 批；
gets 循环 2.6×、t7 read-50k/数组面、frame info_locals、大数组构造面
（exists-80k 1.32×）、string last 11.16×、OO 方法分派线性退化
（n=5000 超时→89/43/35ms）、数组存储优化批、vars perf 五批、帧链减
重（concat 998 对齐 oracle 999）——勘误与数字详见 BASELINE 对应节。）

### cfg 卫生

- [ ] bare `dynmod`（无 rtcl_std，io 关）组合三处未接线（host.rs/
  introspect.rs/proc.rs 的 interp_cmd 引用）——不在支持矩阵（五特
  性门/core 轨均含 io），(std,dynmod) 编译过；随 MODULARIZATION 特
  性矩阵重整一并收。

### 语义 OPEN（设计差异；权威账 specs/DIVERGENCES.md）

- **socket 命名维持为设计差异**：rtcl `sockN` 创建序 vs tclsh 指针
  名 `sock646889354370`——指针名不可复现，探针归一化 chan_io_p23
  内置；改即破坏全部通道钉形。
- 其余 D-账（FIXED/OPEN 状态与残余归档）以 `specs/DIVERGENCES.md`
  为准；已闭批次（ensstep/traceev/pushchan/reflected/chanres/
  oofix/oofix2/encsys/构造器形参语义等）索引见该文档勘误节。

### 大项（各自独立批）

- [ ] JIT 重启（M3/M2 随 TASK-JIT-WASM）。
- [ ] Interp 分解（126 字段 + RAII 上下文；见「其他结构项」）。

（~~D4 字符长度缓存~~、~~D5 num-bigint~~ 均已落地（468742a/369276d
与 bignum.rs = num-bigint 0.4 集成），原登记为陈旧错账已订正——见
BASELINE 2026-11-29/30 勘误节。）

## 已完成（近三轮 perf 批，供对照）

- [x] G22 槽内存减半（Vec<Value> + UNSET 哨兵）
- [x] G21 槽超指令融合（Add/Cmp 的 slot 变体）
- [x] G20/G19 Fx 哈希（expr_check/namespaces/code/bytecode/OO 表/备忘录）
- [x] G18 arrays_env_only 标志
- [x] G17 LappendVar 内联快速路径
- [x] G16 执行器栈裸 Value 化
- [x] G12+G14 内联整数 Value + 全算术/比较立即数快速路径
- [x] G13 链接键缓存（单次 globals 探测）

## 第二轮审查执行清单（ARCH-TODO R5 X1-X15，2026-12-07 起）

- [x] **X1 CLI 对齐 tclsh（beb634c8）**：tclMain.c 契约落地（-encoding
  首三参形 + 仅 argv[1] 可为脚本 + 其余 -x 进 argv + argv0/argc/argv/
  tcl_interactive 种子 + ~/.tclshrc source + 非 tty 不回显 + \x1A 文件
  尾 + couldn't read 文案 + exit %d 收尾）。CLI 矩阵 30/30 全 SAME；
  工具 30 文件 -f → 位置迁移；acceptance.sh 孤儿安全形。六 CLI 阻塞
  文件全解锁：**acceptance err 50→48、total +611、passed +1023**。
- [x] **X3 info complete 三律落地（2026-12-07）**：①`\\<NL>` 仅末两
  字节才 incomplete（原空格跳过把尾随空格误算）；②注释以反斜杠+换行
  收尾且为输入末两字节 = incomplete；③花括号词闭合后的尾随 `[` =
  硬解析错 → complete=1（oracle `{}`[fo = 1 钉形）。形状电池 11/11
  对齐（含 plain-bracket=0 等反例）。**余量另案**：subst 的 `$(`
  未闭合错误未传播（oracle d=1 "missing )" vs rtcl d=0 字面量，222
  例——subst -nobackslashes 解析路径的词错误传播，X3 续）。
- [x] **X4 命令表咽喉四修（2026-12-07）**：①facet 尊重 rename（N4.1
  ——resolve 的 facet 命名当前可见条目：proc 遮蔽内建时 rename 动
  proc，oracle `myset` = proc + set 复原）；②rename 目标已存在报错
  （N4.2/4.4——tclBasic.c:3179 `can't rename to "gg": command already
  exists`，同名自迁静默）；③note_insert 在席保位（N4.3——tclBasic.c
  :2926 复用哈希条目，重定义不挪表位，原 dedup-to-last 删插修正）；
  ④**定义即替换**（proc 定义摘除被遮内建/ensemble/alias 条目——
  tclBasic.c CreateObjCommand 释放旧条目律；oracle 无影子复活）。⑤
  command_facet_of pub（facet 解析共用）。N4 行 1-4 全 SAME；cmds 模
  糊转绿（6→0）、order 余 2 行（kk/cc 同桶换位，桶布局余量）；workspace
  1566/0；acceptance err 48→47、passed 16377。
- [x] **X2 去 $[expr]/$(expr) 糖（fe01745f）**：$[...] = 孤儿 $ + 命令
  替换；$(...) = 空名数组元素（skip_var_index 同源，missing ) 硬错）；
  scan::skip_var_ref 同臂；Word::ExprSugar + compiler/eval 臂删除；糖
  单测 40 处改钉 Tcl 9 语义。N2 五行全 SAME。
- [ ] **X3 info complete 并入 scan**：第三游走器改调 skip_command
  （参数化终止符），补 ParseAllWhiteSpace/ParseComment 的 \<NL> 规则
  与 trailing-garbage 检查。N3 五最小输入 SAME；complete 模糊非 $()
  分歧归零。
- [x] **X8 panic 清（2026-12-07 验证）**：grapheme next 形状电池
  （8 形）零 panic（misc.rs:4727 面已消）；coroutine/grapheme 官方
  文件 rc=0 零 panic。余量：顶层 `coroutine {yield}` 的
  "yield cannot suspend across an eval boundary"（rtcl 把 -f 文件顶
  层视作 eval 边界——oracle 顶层 yield 挂起正常；coro_chain 空根因，
  X8 续/与 eval 级 yield 架构相关）。
- [x] **X7 trace 首批（2026-12-07）**：①**array-op 触发门控**
  （9.1 全谱钉形：array 族 set/get/names/size/exists/unset 触发
  ARRAY trace 仅当「是数组 ∪ 不存在」——标量不触发（N6.4 `set b 0;
  array size b` 无 fire），不存在名触发（`array exists new1` fires）；
  8.6 矩阵「无论存在与否」未分标量/缺失两态）；②**无值占位列举
  律**（oracle B/C/D 钉形：trace 占位/upvar 目标对 info vars/globals
  静默直到有值、写后 unset 即消——可列域 = 有值 ∪ 数组 ∪ variable
  声明 ∪ 链接别名（var_link_matrix V3 钉形：ns 体 `upvar 0 t al` 的
  al 照列）；info vars 三 arena 臂 + info globals 单源过滤）；③
  **auto_index 模式种子**（oracle：文件模式 info vars **不含**
  auto_index、stdin/交互模式恒含——CLI 层模式门控
  seed_interactive_auto_index，插入日志末尾不翻桶里程碑，顶层面
  逐字节对齐）。judge 97/0、workspace 0、probes 544/1、perf rc=0、
  fuzz vars2/cmds 绿。
- [x] **X6 变量链接咽喉首环（2026-12-07）**：①`check_link_local_name`
  单源（tclVar.c:4670-4688 TclPtrObjMakeUpvarIdx 元素形本地名检查——
  `global arr(k)`/`upvar 0 foo arr(k2)` 统一拒绝 `bad variable name …
  looks like an array element`（TCL UPVAR LOCAL_ELEMENT）；原形 panic
  在 frame_elem_insert 的 array-host expect）；②**Frame 臂限定名 ns
  解析**（tclsh TclObjLookupVar 帧语境律：含 :: 的 otherVar 恒按目标
  帧命名空间解析——`upvar 0 ns::v y` 原落 Frame 字面名静默失效，
  N5.4=88 解锁）；③resolve_loc/remove_var 限定名臂（帧内 `unset
  ns::v` 直达 ns 变量 + variable 声明随删——N5.5=0）；④**元素别名
  数组访问守卫**（oracle upvar-8.8 族：基经链接解析到元素键（含 `(`）
  再作数组访问 = `variable isn't array`（TCL LOOKUP VARNAME）三动词
  read/set/unset 单源守卫——原形元素键当宿主直插 panic，upvar.test
  整文件 **0 panic**）。N5 全行 SAME（5.1-5.5 + 经链建 ns 变量 +
  嵌套定义 ns 帧相对解析）；**vars2 模糊器转绿**（X6/X7 域 PASS）。
  judge 97/0、workspace 0、probes 544/1。**余量**：global/upvar/
  variable 三命令创建面合并为单一 make_upvar 函数（检查/解析臂已
  单源，函数级合并另批）；变量核心 17 处 expect 余量（用户可达面
  已闭，类余量随 X9 模糊门禁盯守）。
- [ ] **X4 命令表咽喉余段**（四修已落，见上）：cmd_mutate 统一
  （resolve→check→unlink→link 单入口）；import_aliases 换
  FxHashedMap。
- [x] **X7 trace 三环（2026-12-07）**：①**读/写/unset 元素别名 loc
  域换道**全落（`fire_traces_loc` 新面——跨帧帧局部宿主名字面不可
  达，trace_set_of_loc 直达 Var 位置；读面 = read_var 别名臂、写面 =
  set_var_at 元素目标臂（store→fire→D-36 重读序）、unset 面 = 标量
  分支元素形 loc 删除后火；oracle `{x1 c read}`/`{x1 c write}`/
  `{x1 c unset}` + N6.1 全 SAME）；②**别名槽读快径门控**
  （frame_slot_value_aliased：trace 宿主在席 → None 降级名路径——
  单探测快径曾绕过全部触发；写面同款门控原已落
  frame_slot_write:946）；③upvar.test **51→56/70** 零 panic（5.4/
  5.5/5.6 过；容器落点修正 Global 链恒全局——upvar-8.8 cleanup
  钉形）；④name1 律三形钉死（别名读/写/unset = 调用词 x1；直读元
  素 = **基名** ta（t7 钉形——全名形 unset 专属；违形连环 =
  trv_p4 回调 `global x(Y)` 撞 X6 名检查——七 probes 回归全清）。
  judge 97/0、workspace 0、probes 544/1、perf rc=0、fuzz
  vars2/cmds 绿。**余段**：空基名数组 trace（N6.3——`(a)` 注册/
  清单面 trace_set_of("") 可见（trace info 同函数同 base 命中）、
  fire 现场同调用 hit=false——**同函数异结果悖论待破**（两 arena
  键域 `""` vs `":"` 嫌疑：canonical_global("") 产 ":"、数组面
  mark/键形另路；探针地图 = read_var("（a)") split base=""/
  loc=G("")/hit=false vs trace_info_elem("",…) elem_vec 命中）、
  帧销毁期上下文（N6.2——已对齐：双侧 LEVEL=2 SAME，ARCH-TODO 行
  被早前 trace 批修平）、upvar.test 余 4（**CompileWord OBOE 族
  10.1/NS-3.1/3.2/3.3——info frame 行号核算另案**，非链接面）。
  **nsupvar ns 体链接已修**（oracle A/B/C/D 钉形：ns 体 namespace
  upvar = 命名空间变量链接——活到 ns 消亡、写穿回源、元素形本地名
  X6 咽喉同拒；原形无帧静默跳过——NS-1.1/1.7 根因，58/70）。
- [x] **X5 OO 对象/类入命令表（2026-12-07）**：五 facet 表落地
  （`CommandTable.objects` + `CmdFacet::Object`——`info cmdtype` =
  `object` 族：::oo::class/object/Slot/singleton/abstract/configurable/
  用户类/对象/ObjN 全谱 oracle 钉形）。①注册面单键化：attach_object/
  register_object_command 恒 qualified 键，**双键灌表旁路拆除**（rename
  残影 `namespace which C` = ::C 根因，oracle A1 = 空）；②对象身份解析
  = 命令表公共核（resolve_object_key_id 非限定词先走
  resolve_command_common——oracle clientData 携带对象指针，rtcl 无
  clientData，身份 = 表键；N11 `namespace path ::oo; class create X` →
  `::user::X` 解锁，shadow/path 律随公共核统一）；③**proc 覆写对象 =
  对象连带销毁**（oracle A3 钉形：类毁 → 实例级联、obj1 归空——
  tclsh 命令条目释放触发 deleteProc；proc.rs X4④ 咽喉 oo_rename("")）
  ；④`::oo` 导出 `[a-z]*`（oracle probe --3--）+ import 候选/清单/折叠
  扫描器/hide-expose-invokehidden（HiddenCmd::Object）/exists -command/
  create 存在性检查（command_exists_any）全面 objects 覆盖；⑤cmdtype
  单源化 = resolve_command_common + facet 映射（ensemble 族 11 根
  namespace/string/dict/file/info/chan/clock/array/binary/encoding/zlib
  归位——oracle 9.1 cmdtype 全谱钉形；原 proc|alias|native 三形特判面
  退役）。行为电池全对齐（A1/A3/B2/C1/V6/X2 遮蔽律、N11、hide/expose
  对象命令、testinterface exists、cmdtype 全谱）；judge 97/0、workspace
  0、probes 544/1（pkgconfig=环境路径已知项）、perf-gate rc=0。**余量**：my 虚拟
  面物料化键（model.rs:886）仍走 commands 表（my 非对象命令，oracle
  cmdtype 未探）；property hide 清单 = rtcl 扩展有意行为不动。
- [ ] **X6 变量链接统一咽喉 + expect 清理**；**X7 trace 按 Var 定位**；
  **X8 coro.rs:388 / misc.rs:4727 panic 清**。
- [ ] **X9 模糊器转绿**：judge/fuzz/run-fuzz.sh 骨架已入库（complete
  474 行 DIFF = X3 域、vars2 4 行 = X6/X7 域、cmds 6 行 + order 8 行
  = X4 域）；X1-X8 落地后转绿钉成门禁。
- [x] **X13 首环——for-6.17 条件域控制流（2026-12-07）**：`for {} {[break]} {} {}` 挂死修复
  （oracle catch=3/4 钉形——条件位 break/continue **外传**，体/next
  位信号才归本循环消费）。**LoopCond pc 范围法**：`OpCode::LoopCond
  {start, end}` 紧随 LoopEnter、patch_loop_cond 补 [条件起, JumpFalse
  后) 范围——运行期 loop_signal/op_break/op_continue 按 `st.pc-1 ∈
  范围` 判定外传（截场 + pop + 原样上抛）。**三工程律**（回归换来的
  钉形）：①范围值必须 rides peephole 重映射（LoopCond 接入 retarget/
  mark/forward 三通道——leaktest3/f19 域误路由根因 = 预记账 offset
  在 fuse_pairs 移位后失准）；②判定不经区域栈（Cond 区整迭代存活会
  把体位信号误路由——第一版 Region::Cond 法废弃，变体保留未发射）；
  ③SubEnd 插位不可隔断 Cmp…JumpFalse 融合窗（compiler
  test_compile_while_inline 钉形——范围法天然无插入）。for-6.17 六形
  逐字节 SAME、while 条件 break 同律、leak3/f19/p73 全对。judge 97/0
  （gen_for/gen_while 族回归全清）、workspace 0、probes 544/1。
  **X13 timer 面已落**（2026-12-07 三修）：①`timer at/sleep until`
  epoch 基准律（原单调钟 × epoch µs 量纲错位 → vwait 永等挂死——
  tcltest 的 timer at = clock microseconds + 偏移调用形）；②`timer
  in/at` 精确 4 词形 + 多词拒（oracle timer-12.1/12.2 双向钉形）；
  ③溢出律三臂（in/sleep：单调基 LLONG_MAX µs；at：target 秒→ns 转
  换溢出——`time too far away` TCL TIME OVERFLOW）；④`clock
  monotonic` 实现（系统级 CLOCK_MONOTONIC 自启动微秒）。timer.test
  **全文件挂死 → 103/136**（余 33 = 事件循环重入删除族 3.3/3.5、
  词法 6.x、溢出界 12.8/12.9/13.8/14.x/15.5、覆盖 10.1/11.x——
  探针地图已建）。**四修已落**（edd00ff2）：①事件泵 = **快照趟**
  （入泵排队者触发、趟内链式新增让下一趟、残余回队按 fire_at/id
  重排）+ 批挂 Interp.event_batch（重入 `after cancel` 触达批——
  3.x 重入族全绿）；②事件回调**全局作用域律**（fire_event_script
  帧+ns 弹出保存恢复——timer-8.1 回调写 ::x 不染调用帧局部钉形）；
  ③fire-time 序出队（timer-3.3 律：200ms cancel 必先于 300ms）；
  ④vwait = **写 trace 律**（`::__rtcl_vwait_mark` 旗 + 泵停止旗——
  值轮询漏同值重写）；⑤`after` bare usage 去重（6.1）。**六修**：
  after ms 解析宽整数律（11.1/11.2 钉形：0x100000001 超出 32 位照
  排、-1 负延迟即发钳 0——parse_int 全形）。**七修已落**（本轮三件）：①namespace import 限定判定（前导 ::
  = 根 ns 限定符非"无限定"——::puts/::after 全局命令导入）；②
  import fq 拼接防双冒号（src="::" 形 "::::after" stored 双 miss
  → 静默不绑——10.1 根因）；③origin 恒 fq + 别名分发的 origin
  注册双形探（fq 探 miss 剥 :: 复探——内建注册裸形）；④clock
  monotonic 实现（CLOCK_MONOTONIC 系统级）。10.1/11.x/6.16/6.20
  全绿。**八修已落（2026-12-08，b7efb915）——timer.test 136/136 全
  绿零跳收官**：①事件泵快照 = **仅到期者**入批（原形整队搬批 → 回
  调内 after info 恒空——oracle 8.3/8.4 钉形：未到期项留队列可
  见）；②after info 细节 = 列表词括渲染 + 队列/泵批双查；③
  **bgerror 律全形**：interp bgerror GET/SET（GET = 在席前缀原文缺
  省 ::tcl::Bgerror、SET = ≥1 元列表校验原文回不校验存在性）+ 事件
  回调错误在席 handler 顶替 stderr 转储（prefix + (msg, options)
  分发、handler 自身错误回落 stderr——8.2/8.2.1）；④溢出界律统一
  **clock monotonic 同源**（now_ms = epoch 域——12.8/15.5 构造对它
  不溢；timer in 总量 = delay×unit i128 宽化；after 全臂补检）；
  ⑤at 界 = target+1e6 秒级余量（13.8 拒/14.1 收两钉形同容——ns 二
  次转换律退役）；负 target = 过去即发（14.2 NEGARG 退役）；
  ⑥sleep until 默认单位 = 秒（15.11 钉形）；⑦timer info 三元细节
  形 {script monotonic|wallclock 绝对µs}（TimedEvent.info_domain/
  info_abs_us——14.1 逐字节等）。回归面 info +1/basic +1、event 持
  平、judge 97/97。
  **io/source 律两则（2026-12-08，5268c679）**：①source 内 `info
  script` = 当前被源文件（script_name 栈式遮蔽——tcltests.tcl 链钉
  形）；②被源文件脚本级 return = source 返回值（TCL_RETURN level 0
  拦截转值——穿透曾中止外层脚本）。info.test 120/source.test 13。
  **perf-gate 基线重录（40f972f3）**：13 面 ±8% 全稳自洽；旧 815µs
  startup = 静默窗产物（常态桌面负载 ~2 下不可复现——61 提交窗的
  逐提交同窗 A/B 序测无单点灾难提交，12ms 读数 = 噪声脉冲实证：
  docs 提交同测 6x）。
  **B 批立案（2026-12-08，ea757a47 基建落、推帧回退）**：oracle 栈
  位律钉形齐（bare 计数 ns=2/eval=2、info level ns 体=1、uplevel 1
  自 ns 体出体=0、E0/Em1/fmap 多行体映射逐字节等）。真帧推演实证：
  推帧即击穿 pkg/init.tcl 机器（can't find package tcltest + boot
  挂）——stdlib 的 uplevel/upvar/校准依赖 rtcl 旧 ns_level0 交错模
  型（scope_frame_idx 的 ns_depth 门、proc.rs:766 ns_keep 切分、
  uplevel_resolve 归并链），不可改 std lib 红线下需**全链重校准**
  （var 咽喉帧门、uplevel/upvar 链透明化、pkg/index 机器适配、
  call_depth 记账）= 独立大批次。已落惰性基建：CallFrame.
  is_ns_frame（池清场）+ uplevel_resolve/level 计数/scopes_total 过
  滤（无 ns 帧时零行为差）+ 行律两修（level0 = cur_cmd_line_abs 单
  元相对真行；provenance 前缀窗 = `{` 单字符）——info.test 130
  （+14）/upvar 62/0/basic 61。
  **bs-nl 续行律首环（2026-12-08，87eb7950）**：proc 编译体 = RAW
  词内容（行表物理——bs-nl 计行）；ProcDef.body_braced 旗分离 info
  body 的 cooked 渲染（oracle len 28 钉形）；level-0 行 =
  cur_owner_line_abs（BeginCmd 时刻 Sub 区外推进——续行命令记起始
  行非内层行，oracle C 钉形 = 9）；body provenance 回 verbatim +
  braced 同灶锚定（cook_braced_bsnl——info-30 的 bs-nl 值两侧同
  len 钉形）。简单续行矩阵 BSNL2 五形全绿；vm-lib 909、全套持平。
  **二环初探（2026-12-08，本轮+续）**：EvalScript 词探针等值判 =
  同灶 cooking（cook_body_value/cook_equiv——script 值 = lexer 折行
  后形态、切片 = raw，verbatim 判对续行括号恒失配 → base 塌回命令
  行）；owner 起始行律撤（P3/P4 净回归——abs 律 = 内层命令自身单元
  相对行，Eval Script 嵌套单元经入偏已外层坐标）。**is_verbatim_
  braced 同灶 cooking 落**（bs-nl 体恒假 → if 体退 eval、行表塌
  content 相对——cook 后 if 体恢复 inline，bsnl5 P1/P2 全绿）；inline
  编译源 = RAW 词内容（行表物理）。层图已勘：word-idx（折叠 return
  的词序）/content_start/line_base/前导换行四层交互——P3/P4 余
  -2/-3、p3.tcl 余 -1 = lineDoc 专项批（tclCompile.c 的 lineDoc/
  bs-offset 移植，含 if 体 word-idx 层）。
  **tclsh 行律源定谳（2026-12-08，TIP 280）**：TclAdvanceContinuations
  （tclBasic.c:5722）= parser 折除 bs-nl（→空格）并记入 **clNext 表**
  （续行位置）；行计器越过记录位即 +1。报告行 = **cooked 行 + 已过
  bump 数**。rtcl 单根定谳 = **parser 前导空行不计数**（体首 \n 被
  吃：体单元 parse 的 cmd.line 少 +k——全量行 -k 的总根！）。修复 =
  parser 行计器的前导换行 bump（一处）→ 全形状物理行 ✓；随后
  lineDoc 的 clNext 表移植（bs-nl 每处 +1）= 二环余面。
  **二环回退定谳（2026-12-08 续）**：四件重落（cook 判/return
  spanned 开关/raw 回退/cook_equiv）实测 bsnl5 全绿 BUT
  **gen_namespace 41.2/41.3 回归**（`proc set` 遮蔽体 × return
  inline 的 def-time 编译 vs tclsh first-call 编译分派差——遮蔽感知
  重编译链未覆盖 return 括号词新 inline 路径）+ split/zipfs 探针连
  带。回退至 4fbeb333 绿态；lineDoc 专项批设计补：**return 括号词
  inline 的遮蔽失效链适配**为前置件（M3 epoch 链对 return 词路径的
  覆盖核查）。
  **try_compile_sub cook 判回退纯态（7de0116a）**：bs-nl 括号
  inline 化 = errorInfo 状态面残差（switch 4.1/4.5 钉形：早序案例
  errorInfo 遗留交互）——judge/gen_switch 回绿，bs-nl 复合面 =
  lineDoc 批余量（含 return 遮蔽前置件与状态面适配两前置件）。
  **TIP #280 全量收敛收官（2026-12-08）**：完整移植 Tcl 9.1 `ContLineLoc`
  （`clNext`/`lineCLPtr`）+ `lineLAPtr` + 独立 `CmdFrame` 栈 + `eval`/
  `uplevel` 规范列表直发 + `$args` 规范列表化 + `subst`/`dict`/`try`/
  `switch`/`{*}` 展开全谱接入，并关闭 `info.test` 剩余 30 项杂面——
  **`info.test` 131 → 283/288（5 skip，0 failed，全套 100% 绿）**，
  `bsnl`/`bsnl2-5`/`p3`/`f220` 探针全绿，`judge 97/97`、`upvar 62/0`、
  `switch 144/0`、`vm-lib 909/909`、`cargo check --workspace` 零回归；
  `ProcDef.qualified_name` 预计算 + `CallFrame` 废弃字段清理使 `fib24`
  从 72.6ms 降至 42.8ms（-41%），`sum100k` 3.3ms 快于 oracle 4.9ms。
  **chan 16.9 翻绿（63f1e5b6）**：非阻塞 gets 尾段 pushback 律——
  line_read 的无换行尾段 = pending_raw 累积 + WouldBlock 断出
  unread_bytes 退回输入缓冲（gets = -1、fblocked = would_block 位、
  pending input = 缓冲余量）——oracle D:-1/0/0/1/36 逐字节全同。
  **chan 17.4 翻绿（1abffc0f）——chan.test 42/42 全绿零跳收官**：
  `chan pipe` = 进程内共享缓冲 pipe（PipeShared Mutex，无 fd）——
  poll/fd 机器不适用；readiness = **同步缓冲检查**（PipeReaderEnd =
  有未读数据即 readable、PipeWriterEnd = 恒 writable）——事件泵逐
  泵调用即触发。oracle 17.4 钉形（WROTE→FIRED→DONE:1）逐字节全同。
  ERR→complete→38→40→**42** 五步全绿三部曲收官。 Chan test 全绿。
  **X11 主修复落（b3bfb719）**：safe interp 隐藏面 = 76 项全谱
  （HiddenCmd::Virtual 虚拟条目——tcl:* 无实体命令，清单面纯注册、
  invokehidden/expose 安全近似）——oracle interp hidden 76 名逐名
  全同（序异 = tclsh 哈希桶序 = X9 同根余量）；执行面已等价
  （file/zipfs 双侧皆拒实证）。X11 tcl:* 66 项主修复落。
  **chan 缓冲语义批已落（b34d54aa）**：FileChannel out_buf + 排空
  全点（write/flush/seek/read/close）+ puts 的 full-buffered 不尾随
  flush 门 + pending input/output 实数（BufReader 余量/out_buf 长）
  ——chan.test 40/42（16.8/16.13 翻绿）。**17.4 定性**（pipe
  readable 未触发，oracle FIRED）：机械面纸面完备（PipeChannel
  watch_fds 双 fd + poll_readiness POLLIN + 睡眠 poll 集 + pump
  触发链全通）但 FIRED 缺失——需求 chan/net 事件泵专项（深查
  vwait 睡眠集与 pump_channel_events 的 pipe 路径实测）。
  **chan 余 4 面定性（2026-12-08）**：16.8 = 文件通道分块策略面
  （oracle C 层 8KB 块暴露 pending=8；rtcl 文件读按行直取 pending
  =0——内部缓冲策略面，缓议）；16.9/16.13 = pending 精度 + 前测
  `line` 全局泄漏上下文（独立复刻双侧同错 `$line` unset——探针缺
  陷非 rtcl 面），需全形 harness 上下文。
  **chan 缓冲语义批立案（2026-12-08）**：chan_pending = 硬编码 0
  （16.13 钉形：full-buffering puts 512 → oracle pending 513、rtcl
  0）——rtcl 全通道 write-through（无 TCL 级输出缓冲），pending
  面 = 缓冲语义本体（full/line 的 TCL 级 out_buf + flush/seek 排空
  + pending = 缓冲长）= 通道批。
  **余段**：chan.test 全文件挂点 = **chan-16.9**（socket pending
  input 环）；**exit 挂最小复现已得**（/tmp/c169c.tcl 12 行：非阻塞
  accepted socket + readable 触发 + pending>阈 read 消费 + vwait 正
  常返回 + 脚本尾 **进程出口挂**（oracle 净出）——chan/net 关闭路径
  的 watch/注册 teardown 泄漏或阻塞，socket -server + 无 watch 客户
  端净出（sockexit/2 ✓）→ 挂点 = **被读消费过的 accepted socket**
  的关闭面）；ioCmd/
  zlib/fCmd/unixFCmd/unicodeNormalize/http 形态各查（ERR 类 = 交互
  /socket 依赖面）；X11 tcl:* 面 66 项；B 批推进（上案）；apply cmd
  as-typed；顶层钳 cmd 文本；X7 N6.3；X9 complete/order。
- [x] **X15 info frame 真形（2026-12-07）**：`info frame` 桩形（空
  cmd/locals 错键/无 line/proc）全谱重建为 oracle 真形。①键序律
  （proc p 钉形：`type proc line N cmd {C} proc ::P level 0`——单
  token 值裸渲染）；②**line = 调用点行**（CallFrame.call_line =
  call_proc 入口 cur_cmd_line_abs 快照——u101b 钉形：-1 帧 line =
  调用行 2 非执行行 1；site line_rel 是单命令内相对须用 abs）；③
  **负层 = 调用方命令帧**（-1：proc 调用者 = 其 proc 帧 type proc
  + proc 键 + **cmd = 被调帧调用词**（ln3 钉形 cmd ln2）；顶层调用
  者 = 虚 eval 帧（ln2 钉形 type eval line 1 cmd ln2 level 1）；更
  深负层沿帧栈外走、越界虚 eval 兜底）；④CallFrame.proc_name 字段
  （call_proc/jit_call_proc_direct 记名、帧池双点清场）。upvar.test
  OBOE 族的 dict line 面随修（NS-3.3 的 LOOKUP DICT line 根因）。
  **X15 二批——栈位模型 + 行基律（2026-12-08，OBOE 族收官
  upvar.test 62/62 零败）**：①info frame 全谱重写为**栈位模型**（位
  1 = 顶层伪帧 provenance = script_name、位 p≥2 = frames[p-2]、层号
  r 正 = 自底栈位 r / 负 = 当前位外推、level 键 = 位距；虚 eval 帧
  退役）；②**行基律三环**：(a) try_compile_sub 内联括号 line_base =
  内容行（**全语境**——旧面只 proc 体，文件语境括号行坍缩括号相对
  1 = OBOE 根因；oracle 词行钉形 probe4/Gm1 = 文件绝对行），
  (b) EvalScript 词单元行基（Concat 部件/不可内联括号——词 span 精
  确探 + 命令行兜底；incr n -[ln] 钉形），(c) op_sub_end **owner 不
  变式**（内层括号命令分派同步消费 pending_site → owner 其后的分派
  cur_cmd_* 停在内层——重挂 + 即时同步；nest6 apply-in-bracket 钉
  形）；③帧锚 provenance（ProcDef.src_file/body_base + CallFrame.
  unit_file/unit_base/lambda_term——定义点 braced 字面量判定 + 词绝
  对行捕获 body_provenance；apply lambda 词元扫描 + lambda 键）；
  info frame 键序律 type line [file] cmd [proc|lambda] level、单
  token 裸渲染；④行基律连带：Sub unwind 折叠改 err_line 直取（旧
  「属主 + 括号相对 -1」双计平移——we5/namespace_varmodel 探针回
  绿）；⑤eval_word_ctx 词单元行基接线（树走查孪生，idx 缺席 = 命
  令行兜底）。**门面顺手修**：clock 特性缺席构建的 timer at 纪元基
  准 cfg 门（epoch_microseconds 双臂——no-default/wasm/embedded 构
  建回归）；tcl-stdlib 门 run_both `-c` 喂法（rtcl/tclsh 无 -c——
  stdin 管道同 oracle，出生红 21/0 转绿）；slot_enumeration 测试钉
  形随 info frame 真形更新。quick-gates 16/16 全绿（前 8 红）。
  **余段（B 批）**：eval 入口行基重定基（eval'd literal 的 level0
  行 = eval 场行——D level0 line 1 vs oracle 15；UE 变量 eval 同
  族）；ns eval/eval 真帧（oracle bare 计数 ns=2/eval=2、info level
  ns 体 = 1、Em1 负层帧——现 rtcl 无帧 bad level）；apply -1 cmd
  as-typed 词文本（现 level0 值形）；vm 词槽位 word_idx 接线余量
  （RTCL_NO_BYTECODE 语境）；apps/rtcl-tk-demo 的 GUI 事件测试
  （classic_form/scale_press 族）= 无头环境固有抖动
  （HANDOFF.md 既有档案，非回归面）。
- [x] **X15 perf-lint 进 quick-gates（2026-12-07）**：perf-lint.sh 接
  入速跑集尾（report 模式 rc=0 独立跑验绿——PERF expect 注记漂移守
  卫随 quick 可见）。**D1 余量**：cmd_table.rs 的 std HashMap
  （import_aliases）换 FxHashedMap 随 X4 余段批。
- [x] **X14 门禁去常红（2026-12-07）**：①crash-gate **132/132 全绿**
  （4 过期探针既往归档已生效）；②probes-known 9 DIFF 决断 = **保持
  归档**（probes-known/ README 契约：刻意钉住已知分歧，逐项
  DIVERGENCES.md 定调——oo1/oo4 = ::rtcl 扩展 ns 有意面、oo2 = 变
  表桶序余量（X9 order 同族）、c5_dis/cmp_unsupported2/cmp_
  unsupported/probe7/trv_p10/utf_U_parsehex = 反汇编/深水/编码面
  既有定调；pkgconfig_probe = 环境路径）；③**RTCL_QUIET=1 入
  acceptance.sh**（stderr 噪声不入 diag）。
- [x] **X12 首环——zipfs VFS glob/file 面（2026-12-07）**：①`glob
  //zipfs:…` 走挂载表（zipfs.find——字面最长前缀为目录、余尾相对通
  配；oracle `glob //zipfs:/app/tcl_library/*/pkgIndex.tcl` 七项首项
  cookiejar SAME）；②file exists/isfile/isdirectory 的 //zipfs: 臂
  VFS 化（interp.zipfs——原硬编码 tcl_library 树臂退役；exists 含
  目录前缀律）；③**dde 剔除**（build.rs unix 目标不打包——Windows
  DDE 扩展，oracle unix 卷七项无 dde；原 rtcl 卷八项多 dde）。N8 的
  glob/file exists 两钉形平。judge 97/0、workspace 0、probes 544/1。
  **余段**：auto_path 第三项（inst lib）。
  **X12 二环已落**（dbd89aa0）：ns 语境 `package require tcltest
  2.5` = 2.6.0 平（info body 触发尾名 auto_load + 最低版本语义 +
  pkgIndex zipfs 扫描贯通）。
  **X12 三环根因已钉（2026-12-07，待修）**：直 source
  tcltest.tcl 的 ns 语境链断点 = **uplevel 1 在 ns-eval 交错帧的
  解析错位**——探针：`proc probe {}; namespace eval nsp { probe }`
  内 probe 的 `uplevel 1 [::set marker v]` 未落任何可见作用域
  （tclsh 律：uplevel 1 自 proc 帧 = 调用体帧 = ns-eval body 帧，
  marker 应落 ::nsp::marker）；Pkg::source 的 `uplevel 1 [::source
  -nopkg …]` 同链 → 装载词落 ::nsp::parray（tclsh = ::parray）。
  修点 = uplevel/level 算术的 ns-eval 作用域交错（ns_depth 机器
  既有，upvar/uplevel 侧接线）。
- [x] **X13 二环——ooProp-3.21 property 控制流（2026-12-07）**：TIP
  558 getter/setter 控制流律（oracle 四形钉形：getter/setter 的
  -code continue/break = 配置面错误 `property {getter|setter} for -x
  did a {continue|break}`、-code return 原样外传 catch=2）——
  cfg_get/cfg_set 转换面落地；原形 Continue 直穿 catch=4。judge
  97/0、workspace 0。
- [x] **X11 首环——N7.1/N7.3（2026-12-07）**：①**子解释器默认名单调
  计数器**（`interp delete` 释放名不复用——oracle create→delete→create
  = interp0、interp1；原形取首个空闲名路径劫持；Cell 计数器 + 占名
  越号保护）；②**safe 集合律**（oracle 9.1 钉形 visible 95/hidden
  76）：auto_* 族与 unknown = **摘除**（boot 不装，非隐藏——原形
  hide 进 interp hidden 清单）；tcl:* 内部命令面（tcl:file:* 40 项/
  tcl:process:*/tcl:unsupported:*/tcl:zipfs:*/tcl:clock:encoding:info:
  内部共 66 项）= 隐藏（SAFE_HIDDEN 全谱录入）；clock = 真身隐藏 +
  master 别名双形（token 同名——info commands 列别名、interp hidden
  列真身）；zipfs 隐藏；history/tclLog **摘除**（交互面专属，proc+
  内建双表）。**safe VIS 逐字节 SAME**；HID 余差 = tcl:* 内部命令
  面 66 项（rtcl 无此注册架构——X11 余段任务卡：clock/file/zipfs
  内部分面按 tclsh 命名注册后再隐藏）。judge 97/0、workspace 0。
- [x] **X10 编译产物失效——continue/break 面（2026-12-07）**：
  proc-7.3/Bug 729692 死循环修复（tclsh INST_CONTINUE_SC/BREAK_SC
  同构）。①`CommandTable.loopctl_redefined` 闩——循环控制叶
  （continue/break/return）任何注册面重定义即置位（note_insert 单
  漏斗叶检查——proc 定义/rename/import/ensemble 全覆盖）；②
  op_continue/op_break 运行期闩检 → 按名分派（重定义体 -code break
  经控制流外传循环截获退出、-code continue/正常返回落回折叠跳转）
  ——原形折叠跳转直落内建，运行中循环内重定义永不生效 → 挂死。
  oracle 双侧 `r=4`。interp 生命周期闩（tclsh per-unit epoch 同不回
  落；语义超集——他 ns 无重定义时分派仍解析回内建）。**余量**：
  return 叶已闩但折叠 return op 未接分派检查（重定义 return 的同族
  缺口另批）；FoldScanner 编译期 epoch 检查与闩互补。
