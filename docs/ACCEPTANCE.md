# ACCEPTANCE — 按测试文件的缺口账

> **账本性质**：本文件是**缺口账**（acceptance burndown + T1-T7 工作
> 组 triage 笔记 + 失败 case 归组），由 acceptance 脚本与对齐会话生成
> 与更新，**以最近一次 acceptance 运行为准**。文中具体数字均为**账面
> 时点**快照，会随复跑漂移——引用前先重跑刷新。裁定与长期约束见
> `docs/ALIGNMENT-SPEC.md`；可执行任务清单见 `TODO.md`。
>
> **刷账命令**：
> - `tools/acceptance.sh`——9.1 官方 `.test` 套件逐文件 burndown →
>   `judge/acceptance/burndown.txt`（机器基线 `judge/acceptance/
>   baseline.txt`；逐文件诊断 `judge/acceptance/diag/`；`--gate` =
>   回归门，failed/ERR 比基线多即红）。
> - `bash judge/run.sh`——judge 语料逐字节判定（oracle 默认 tclsh9.1）。
> - `bash judge/probes.sh`——探针电池（既有 DIFF 基线
>   `judge/gates/probe-baseline.txt`，不新增即可）。
>
> acceptance 须 **test-support 构建**（裸构建约束面不翻转、skip 稀释
> 数字，脚本拒跑）：`cargo build --release -p rtcl-cli --features
> test-support`。

> **最新整表刷账（2026-12-11，test-support 隔离构建）**：files=176
> err=28 total=40061 passed=19370 skipped=19199 failed=1492
> runnable=20862（passed/runnable ≈ 92.8%）。H2 探针修正：
> `catch {testbytestring}` 在两种构建同返 1（无效判据），改用
> `llength [info commands testbytestring] == 1`；基线已按
> test-support 构建重录（ERR 56→28）。

## 账面总览（时点 2026-12-07，X1 后首刷）

> **X1 CLI 对齐 tclsh 落地**（tclMain.c 契约：位置脚本 + argv + 
> -encoding + 非 tty 不回显 + tclshrc + exit %d；-c/-f/-i/-q 旗标按
> 裁定移除——冲突从 tclsh，便利面归交互交互点命令）：CLI 阻塞的六个
> 文件（chanio/exec/io/process/socket/unixInit）全解锁。
> **acceptance：err 50→48、total 35387→35998（+611 面）、passed
> 15342→16365（+1023）**。CLI 矩阵 30/30 全 SAME（ARCH-TODO 附录
> R-B.6）。仓库工具 30 文件 -f → 位置迁移；acceptance.sh 孤儿安全形
> （子解释器孤儿持捕获管道 = 永卡根因 → 直写文件 + 看门狗 pkill +
> timeout -k 5）。X9 模糊器四件套 + ddmin 入库 judge/fuzz/（run-fuzz
> .sh 门禁骨架，FAIL = X2/X4 已知族）。
> **最新整表刷账（2026-12-07，test-support 构建）**：files=176
> err=48 total=35998 passed=16365 skipped=18158 failed=1475
> runnable=17840（passed/runnable ≈ 91.7%）。

## 账面总览（时点 2026-12-05/06）

- **oracle 基线**（tclsh 9.1 全套件实测 2026-12-05）：176 文件
  err=5；total 200380 / passed 177930 / skipped 22450 / **failed 0**。
- **rtcl 对照**（2026-12-05 首测）：total 21859 / passed 12850
  （58.8%）/ skipped 8115 / failed 894 / **ERR 文件 75**——套件中段
  中止是最大乘数（ERR 文件 × ~200-1000 测试/文件，~165K 测试面锁死
  未跑）。
- **judge case 级失败归组**（2026-11-26 二次底账时点，9.1 oracle）：
  失败 697 case / 37 文件按 T1-T7 工作组归好——T4 命令清单 374、
  T1 数字 266、T7 内部 24、T6 OO 19、T5 ns 11、T3 2。探针档案当时
  317/437（122 项 8.6→9.1 语义差 = 迁移面）；2026-12-04 批次后探针
  基线 65→1（pkgconfig 唯一永久基线，见 ALIGNMENT-SPEC §3）。
- **T1-T7 主簇已收口**（2026-12-04 批次）：数字字面量 9 语法、任意
  精度默认、format/scan 32 位截断、expr 错误口径、mathfunc C99 全集、
  索引放宽、encoding/chan 选项面、命令清单 17 缺→0、::tcl:: 平行族
  197 名等逐项转绿（各工作组节的收口索引）。judge 语料 9.1 重提取后
  的 case 级底账（58/95 文件、4152/4849）是 2026-11-26 时点，现口径
  以 judge/acceptance 三件套为准。

## T1 数字与表达式

**已收口（索引，2026-12-04 核验转绿）**：
- 数字字面量 9 语法：`0oNNN`/`0dNNN`/`0NNN` 十进制化/`N_NNN` 下划线
  （bn2-bn4、expr_lead1/2、s_probe、cmp_string_index、format_grammarF）。
- 整数任意精度默认：incr/int() 溢出不回绕（bnprobe2、incr_widen）。
- `format` 32 位截断 + `%L` 不截 64 位 + size 修饰符 j/q/z/t
  （p44/p45/p48、format_grammarE）。
- `scan` 同套 32 位截断：NumScan raw(mag,ovf,neg) + Win32/Int64/Big
  三定宽类（源锚 tclObj.c/tclScan.c，16 钉形全对；scan_overflow 边界
  钉形固化）。
- `format` 杂项 grammarC/E/F/G/J + `%c` 残差实为 binary encode 缺
  Latin-1 界检查（补 TCL VALUE BYTES 错误面）。
- expr 错误消息 9 口径（bn6-bn14、numcmp1、verify、expr_bracket_top、
  p32/p33 boolean 文案）。
- expr 新比较符 `lt/gt/le/ge` + expr 内注释（p11/p13）。
- mathfunc C99 全集 27 函数 + fpclassify 族 + 新命令
  fpclassify/divmod/frexp/modf/remquo（info4 残差 = info tclversion
  报 8.6，已改 9.1/9.1.0）。
- `::tcl::mathop` 补 `lt/le/gt/ge`（p40/dict_p40 残差归 T4 清单差）。

## T2 索引与 64 位容量（TIP 626）

**已收口（索引）**：索引解析放宽——`string index/range`/`lindex` 等
接受 64 位与超大整数索引，越界返回空而非报错（ix1-ix6，2026-12-04）。

## T3 encoding / Unicode / 通道

**已收口（索引，2026-12-04）**：
- `-encoding binary`/`identity` 移除（报错文案 + EC NONE；
  chan_copy_modes/chan_eofchar 双探针转绿）；chan copy 全面字符化
  （字节快路退役）。
- fconfigure 选项面：`-profile`（replace/strict/tcl8）+ `-stat` 定形
  零值列表；buffersize/端口 EC INTEGER → NUMBER；channel 用语全扫
  （p7-p23/seek_tell/oo19）。
- `chan isbinary`（恒 0，钉形同值）+ `chan pending` wrong-args 文案。
- `chan names` 排序与通道命名计数（chan_names_order/p15-p20）。
- errorCode 统一 `TCL VALUE NUMBER`（chan_io/incr_window/smallface/
  v_err）。
- `string is dict` + 字符类清单与 ambiguous 文案（源移植
  tclCmdMZ.c:1700-1747 STR_IS_DICT，含 failindex 语义与 strict 空串
  豁免；八形态电池对齐）。

**未清缺口**：
- rtcl-unicode 数据升级 Unicode 18.0（9.1 bundled；Adlam 等新 script
  的 digit 类，probe5/probe6）。
- `source` 默认 UTF-8（9.0 国际化线；rtcl 读脚本编码路径核对）。
- 通道读坏字节的 9.x 严格解码：tclsh9.1 对 `read` 遇坏字节报
  `invalid or incomplete multibyte or wide character`，rtcl 仍按 8.6
  逐字节出字符（T6 fuzz 差分实测；fuzz 比对已绕开）。

## T4 命令清单

**已收口（索引，2026-12-04）**：
- dict `getdef`/`getwithdefault`（::tcl::dict::getdef 拆分名同步）。
- file `home`/`tempdir`/`tildeexpand`（tempdir 按 tclFCmd.c +
  tclUnixFCmd.c 逐段移植：模板四态/DefaultTempDir 链/mkdtemp 语义/
  POSIX EC；六形态×TMPDIR 两态对齐）。
- const 族：`const` + `info constant/consts` + `info commandtype` +
  `info loaded`（rtcl 无 load 面 → 恒空表/could not find interpreter
  钉形）。
- 协程 `coroinject`/`coroprobe`（TIP383：冻结帧链回栈 + 归还记录 +
  栈序队列 + 注入错误消息文本即结果；替代 ::tcl::unsupported::inject）。
- 时间 `timer`（六子命令 + ::tcl::timer:: 拆分面）/`timerate`。
- `unicode` normalize 族（DECOMP/CCC/COMPOSE 四表 + Hangul 算法式，
  17 钉形对齐）。
- `zipfs` 真实挂载子系统（EOCD/中央目录/miniz deflate + 构造 + 挂载
  注册表 + InMemChannel + 全套命令；embed-stdlib 内嵌卷；
  tools/setup-tcl91.sh 固化 oracle 重建流程）。
- `switch -integer`（p25，9.1 新增）。
- ::tcl::build-info + ::tcl::InitAutoPath 补齐 ::tcl:: 清单
  （ic/cmds/topcmds/info2/p40/dict_p40/probe1 全绿；tclns 收口）。

**未清缺口**（任务见 TODO.md「对标迁移 T4」）：
- 列表族 lpop/lremove/ledit/lseq（TIP 746）/lfilter。
- array default（影响 append/incr/lappend——需单独钉语义）/array for。
- 新选项线（regsub -command、lsearch -stride、clock add weekdays、
  clock scan -validate、chan configure -inputmode、encoding user、
  exec -encoding、subst 新旗标、vwait 新选项；socket -nodelay/
  -keepalive 已在 chanres 批落地——余探针钉形）。
- utility 族 readFile/writeFile/foreachLine、tcl::process、tcl::idna、
  package files（追踪面已落，余静态核对）。
- 移除项：`case` 命令、puts/read 旧变体、trace variable|vdelete|
  vinfo（rtcl 现仍暴露 `case`）。
- `::tcl::` 命令集 27 vs rtcl（`process` 等余量）+ `::tcl::pkgconfig`
  键集余量（`dllfile,runtime` 等；pkgconfig 语义裁定见 ALIGNMENT-SPEC
  §3）。

## T5 namespace / 变量模型

**已收口（索引，2026-11-26）**：未限定变量名当前 ns 优先、不回退全局
（ns_chain_global 链移除；四方对照 vm/tree=91；judge 双 oracle 一致）。

**未清缺口**（任务见 TODO.md T5）：
- 全局初始变量集与 `info vars` 可见性（9.1 下空 ns eval 的 info vars
  不含 tcl_* 系统变量；q114b/u72/p-uplevel-ns/trv_p8）。
- `errorCode`/`errorInfo` 初始不预置（ec2）。
- 变量 unset 重建/链接帧语义（vm3/incr_frame）。
- `upvar` bad level 口径（upvar_levels）。
- expr 数组下标解析：`$foo("x)` 报 `invalid character in array index`
  （pidx/pidx3）。

## T6 TclOO

**已收口（索引，2026-12-04）**：private/class variables/methods、
abstract/singleton、properties（oo::Slot 六操作按 tclOODefineCmds.c
slotMethods[] C 表序；define/objdefine 清单按 defineCmds[]/objdefCmds[]
重排；残差 oo21 sl1 清单序已按 ::oo::object 先例固定清单）。

**未清缺口**：
- `oo::class`/`oo::object` 子命令清单：properties/creationid/isa/vars
  （oo5）。
- 对象编号计数口径（oo1/oo3/oo4/oo7-oo9：`::oo::Obj20` vs rtcl
  `::oo::Obj11`——9.1 启动预建对象多）——裁定对齐计数或探针豁免。
- OO 错误文案：`method name ?option? args body` 等。

## T7 内部口径 / unsupported

**已收口（索引）**：
- errorstack 词法 9.1 归一化（op_word_91 全词族，2026-11-26）。
- `binary format` 浮点 Inf/NaN 位保真（pbr5）。
- regexp 编译错误文案 9.1 cannot 形（p6/v_re/utf_char_classes）。
- `tcl::unsupported::assemble` 指令集逐字更新 9.1（+dictGetDef/
  dictPut/dictRemove/isEmpty/jumpTableNum/strge/strgt/strle/strlt/
  swap/tclooId；8.6 land/lor 除名）+ swap 执行落地（a_swap）。

**未清缺口**：
- assemble 残差：a_getbc 的 info bytecode 形态（push1 融合 op vs
  oracle push、指令编号、codefrom/codeto——字节码表示层对齐，独立
  项目）+ 其余新指令执行体。
- `tcl_library` 等系统变量值语义（cmp_globals：9.1 zipfs 布局 vs
  rtcl 自有布局——rtcl 已报 zipfs 同形面，cmp_globals 收口后余系统
  变量逐个盘点）。

## T8 parser 手写对齐（审计面，已收口）

**审计方法**（可复用）：oracle 9.1 vs rtcl 差分矩阵 7 批 ~110 钉形
（词边界/引号/花括号/${}名/命令替换/expr 编译器/数字字面量/转义/
CRLF），矩阵存 `~/src.note/parse-audit/{A..F}.tcl`（持久目录，非
/tmp）；审计 runner 固化 `tools/parse-audit.sh`（整文件双引擎对拍），
审计二进制从干净 worktree（HEAD）构建。

**收口账（2026-12-04 三批 + 收尾）**：T8 待复核定性三项复核完毕
（objmech = 输出一致误报不入表；cmp_string_index / s_probe =
`string is integer` 数字字面量口径，归 T1）。${名} 花括号嵌套配对
（37377425）、八进制转义 0xFF 溢出即停（eb75230c）、expr 连续 `!`
双非折叠退役（Not+Not 恒等规则删除）、引号内 CRLF 归一化
（word.rs Newline 分支）、`[ ` 未闭合错误优先级（audit-A a10——
ParseTokens bracket 分支逐命令解析的 brace-extra/quote-extra 先于
missing-]；修复含 `{*}` 展开标记特判与 Backslash 续行 startofword
语义；oracle 钉形电池 9/9、矩阵 A-F 全对齐，f7ab4339）。

## T9 语料与工具链（迁移收尾）

**已收口（索引）**：oracle 切换 8.6.17 → 9.1.0（2026-11-25）；
judge/run.sh / probes.sh / extract.py oracle 默认仓内构建 tclsh9.1，
`JUDGE_ORACLE=tclsh` 指回 8.6.17；语料 2026-11-26 自 9.1.0 官方套件
重提取。

**未清缺口**：
- case 级 burndown 重建（现 acceptance 为文件级；提取源已指 9.1.0
  tests/）。
- bench 基线对 tclsh 9.1 重测（历史微基准 0.6-2.26× 数字重标；2026-11-26
  起基准 oracle 已换 9.1，逐项重测见 bench/BASELINE.md）。
- 迁移完成后 docs/PRODUCTION.md 差异分析改写为对 9.1（8.6 入口保留）。

## T10 清单对齐（双端 runtime 实测）

> 识别工具：`tools/cmddoc/inventory.py`（oracle ↔ rtcl 双端
> `info commands`/`namespace children`/`info procs`/`package names`
> 逐面比对，产出 `docs/commands/inventory.json`）。顶层 117 命令、
> `::tcl::mathop` 27、`::tcl::dict` 22、`::oo` 全家、根名字空间 3、
> patchlevel 一致（账面时点 2026-12-04）。

**已收口（索引）**：
- `::tcl::mathfunc` 名字空间未建 → ensure_ns_path（58/58 一致）。
- `::tcl::*` 平行拆分命令族 197 名注册（单转发器 + 精确名册 +
  children 序逆搜；清单/枚举序/调用形/坏名形全对齐；政策见
  ALIGNMENT-SPEC §4）。
- expr 命令替换的括号配对契约（花括号字面区不计数；acceptance 里程碑
  解除——tcltest 2.6.0 装载 + 官方 library 树直用；runner
  tools/acceptance.sh）。
- `::tcl::unsupported` 可见性重构（getbytecode/disassemble/
  representation 抽取为注册实体；loadIcu + icu::* 六面注册；
  unsupported_matrix/icu_matrix 探针）。
- `::tcl::unsupported::corotype`（源移植 tclBasic.c:9662，九形态对齐）。
- `package names` 空表 + package require 全语义面（内建 provide 表 +
  requirement 解析 + pkgIndex 递归扫描 + versions/prefer/files）。
- `::tcl::Pkg` 名字空间（真实 init.tcl 加载即建）。
- `source -nopkg`/`-encoding` 旗标面。
- `::tcl::zipfs` 名字空间 16 面（Find 别名与 tcl_library_init 为拆分
  层专属）。
- `zipfs find` 真实文件系统行走（按红线以脚本承载；连带修复 file
  tail/dirname 的 std::path 归一化违例 + glob -types 全层重写）。
- `::tcl::clock` 名字空间 boot C 面 14（转发器落 cmd_clock 真实现）。

**未清缺口**（triage 笔记见下节「按测试文件 triage」）：
- `::tcl::Hist*` 9 proc 族缺失——tcl-stdlib 落地后真实 history.tcl
  已 boot 载，**待复测是否自愈**（原账针对旧 stdlib.tcl 单 proc 形态）。
- 顶层 proc 形态差：①`unknown`——vendored init.tcl 已载脚本 proc，
  **待复测 `info procs` 面**；②`throw`——已下沉 Rust builtin
  （C 内建资格，红线合规），**残差仅 `info procs` 清单面对拍待复核**。
- `::tcl::tm` eager vs 惰性（真实 tm.tcl 经 tclIndex 首用才载已落地；
  rtcl-only `::tcl::tm::path` 的 eager 注册残留待裁定收口）。
- `info procs` 对非规范名隐藏（自有脚本 proc 约 30 名在册不可列——
  修法已定：info procs 对 proc 表不过 hidden 滤网）。
- 拆分调用 wrong-args usage 拼写（objv 战役余量，见 TODO）。
- zipfs mkimg/lmkimg/lmkzip/mkkey/mountdata 能力面（rtcl 报 not
  supported in this build——oracle 为真实现）。
- clock C-helper 五面已收口（clock_helper_matrix.tcl）；clock.tcl
  脚本层（里程碑 C）见 TODO T-tcl-stdlib。

## T-tcl-stdlib vendored 标准库（收口索引，2026-12-04）

> 终态裁定见 `docs/ALIGNMENT-SPEC.md` §5；gate =
> `bash judge/gates/tcl-stdlib.sh`（oracle 逐字节对拍，账面时点
> pass=21 fail=0 known=0）。

- 里程碑 A——真实 init.tcl/history.tcl 引导面（官方脚本 proc 落地 +
  tclIndex 惰性装载验证）。
- 里程碑 B——package require tm 包（opt/platform/msgcat/http/
  tcltest，版本号与 oracle 逐字节一致）。
- 随批核心缺陷修复：vars.rs trace 崩溃（phantom 无条件 ensure）、
  file ensemble 唯一前缀解析、$argv0 种子、tcl_platform 面（engine/
  os/osVersion/threaded）。
- errorInfo 对齐转正（boot 期 err_info 残影根因；::errorInfo 与
  oracle 逐字节一致）。
- tm-eager 转正（::tcl::tm 空壳 boot 删除，真实 tm.tcl 惰性重建）。
- `-encoding` 真解码（HostFs read_file_bytes + decode_checked）。
- `package files` 追踪（注册时认领归属凭证）。
- 核心语言缺口：`::` 前缀数组元素键（has_ns_sep 只看 base——tm/word
  惰性链全通）。
- `-f` 模式 Hist\* 族摘除（drop_stdin_history 补 9 proc 键名单）。
- safe interp 面对齐（SAFE_HIDDEN 补 auto_qualify/unknown + 双键全摘
  + init.tcl:90 语义）。
- 跨 interp 错误的 ::errorCode 盖章（return -options 解码时即盖章）。
- zipfs 报告形态对齐（vendored 树整体 mount `//zipfs:/app/tcl_library`
  ——::tcl_library/auto_path/pkgIndex/pkgconfig scriptdir 同源；
  cmp_globals 收口）。
- 扩展层独立 + 垫片清零（stdlib.tcl/stdlib_ext.tcl 删除 →
  rtcl_ext.tcl；::tcl::dict/mathop/unsupported/mathfunc 名字空间改注
  册面 ensure）。

## 按测试文件 triage（acceptance/套件面）

以下为 acceptance 运行暴露的按文件缺口诊断（**账面时点 2026-12-05**，
复跑后行号/计数会漂移；任务清单在 TODO.md）。

### ERR / 挂起文件

- **ERR 文件挂起深度表**（timeout 15 采样）：init 完成但 573 行
  HAS_TOTAL（burndown 需重测刷除）；encoding 1909 行后挂、exec 606
  行、interp 490、ioCmd 680、fCmd 0 行（引导即挂）——挂点各异
  （event/exec/fcmd bootstrap），能力缺口需逐一。chan.test =
  chan-16.9 socket accept 面（已定位，见下）。
- **ERR 五因定位**（2026-12-05 复测）：①assemble 281 全跑 ✓（rename
  import_aliases 修复生效）；②encoding 中止于 `-profile` 选项缺失
  （encoding-16.17）；③exec 中止于 exec [interpreter] 子进程面；
  ④**interp.test stack overflow**（interp-15.8 后 uplevel 1 $script
  递归——interp 机器深度核算缺口，崩溃级最高优先）；⑤ioCmd 中止于
  iocmd-21.19 后。
- **chan.test 挂起点** = chan-16.9 socket accept/event 面（proc
  chan-16.9-accept + chan event readable + gets 回调——socket 事件
  机器面）。同类 socket/event 测试（ioSock 等）同因。**非可快速修复
  面**——能力缺口挂账。
- **basic.test REPL 因** = line 470 vwait x（chan event writable 回调
  设 x → vwait 等）——rtcl vwait/chan event 面行为差异致 REPL 掉入。
  （run_stdin 逐行求值落地后 basic ERR→147/56/14。）

### namespace import / 导入解析面

- **自导入拒判 + 父链解析**（error.test ERR 因）：①`namespace import
  -force ::gcmd`（:: 自导入）rtcl 报 "tries to import from namespace
  '' into itself"、oracle 合法；②`namespace eval ::tcl::test::error
  { testConstraint … }`——全局导入命令在子 ns eval 内不可解析（tcl
  命令解析 = 子 ns → 父链 → ::，rtcl 未达 :: 的导入命令）——error.test
  第 23 行起全断。最小复现 /tmp/nsimp.tcl、/tmp/imp.tcl。
- **namespace import 不搜 commands**（assemble.test 曾 ERR）：仅搜
  procs（::tcl::unsupported::assemble 为 commands 内建 → 导入别名空）。
  resolve_command_key 的 import_aliases 补丁已落（rename 面就绪）。

### 逐文件 triage 笔记

- **error.test 三角 triage**（40，2026-12-05 扫描）：①errorInfo 行号
  族（error-2.3/2.6：3 参 error 传 $errorInfo + 外层 catch 的帧行号
  =1 vs oracle =3——vm_exec 编译体 pending 载荷线的 site.line 映射，
  2 参臂正确）；②errorstack 族（error-4.6 INNER returnImm vs oracle
  error；error-6.10 catch 后 errorstack 未清）；③try handler 族
  （error-11.7/12.4：errorCode 变量 NONE vs FOO——on handler 的
  -errorcode varname 传播；error-14.3 handler 变量赋值面；
  error-15.10.x [try] 覆盖面；error-16.x return-in-handler 语义）。
- **namespace.test 四角 triage**（47，2026-12-05 扫描）：①ensemble
  usage 前缀族（44.5/50.x ~10 faces——首破已落 thread-local rewrite
  状态；余 3 = 非 qualified 目标经 dispatch_values 分发后 restore
  先于嵌套执行，状态载体需迁 Interp 字段并随 deferred 链传递）；
  ②42.10 unknown 子命令名回显去限定 + 42.7 ensemble unknown handler；
  ③26.6 `namespace export` 无模式面泄漏全局导入命令；④21.8 import
  列举去重；⑤28.2 namespace vars 序（::env 泄漏）；⑥7.7 eval trace
  faces。
- **mathop.test 根因链**（bignum 批已收八因，余 7）：编译形 ≥4 参
  REVERSE 折叠判别（mathop-6.5/6.6 + 7.5/7.6 + 8.5/8.6 族）——oracle
  编译形 literal-head 调用对 ≥4 词 REVERSE 参数序再左折叠、runtime 形
  正常序，两形并存；rtcl 单一 runtime 分发不可判别——需 Tier1
  literal-head mathop 特化。
- **icu.test 深坑**（58 faces）：真 ICU C 库功能面——rtcl 的 rs 复刻
  不成比例，入档缓议；ensemble 经 namespace path 解析已修（2/58）。
- **info frame 机器**（info-22/23/24 族 52 faces）：逐帧源位置面——
  CmdSite span 基础在位，face 未实现，大特性后置。
- **encoding convertfrom 单参** = bad option（非 wrong args）：
  oracle 先行当选项名解析；rtcl 报 wrong # args（pre-existing 分歧，
  encoding -profile 重构暴露；修点 = 单参非选项走 bad option 错形）。
- **upvar 链接语义余段**（autoMkindex ERR，2026-12-05 精化定标）：
  第一环已落（variable 无值形落 phantom 槽五件套）；级联环 =
  EstablishAutoConfigureTraces 的 read trace 链（oracle：声明落槽 +
  挂 read trace → 首读 ProcessCmdLineArgs → Configure 写穿）；clock-ivm
  首面已落（::tcl::unsupported::clock::configure），余 DataDir 全语境
  组合态另案。
- **验收阻塞项——test-support 约束翻转**（H2 后待复验）：testbytestring
  可调但 testConstraint 检测用 info commands = 空 → 约束不翻
  （info commands 列表来源可见性需下钻；117 vs 实际数百）。
  **验收 skipped 解锁阻塞项**。

### objv / usage 战役（跨文件）

- 顶层 wrong-args 三分歧已修（chan seek / info frame / file atime
  上限先行）；**拆分形 sweep 设计**（下批）：各 family 分发器 usage
  头规则 = 调用名 ≠ 族根名 → args[0] 逐字，否则字面（顶层零变化）；
  判别式备选 args[0].ends_with("::<sub>")。位点：chan 37 / namespace
  20 / array 7 / info·zlib·binary·encoding 等逐一（账面时点
  2026-12-05）。

## 已收口批次结论（acceptance 里程碑级，一行账）

- X11 首环 + X13 二环（2026-12-07：interp 单调名计数 + safe 集合律
  visible 95 逐字节 SAME + ooProp property 控制流四形）。
- X10+X13 批（2026-12-07：loopctl 闩 + LoopCond 条件域 pc 范围）。
  proc-7.3 挂死修复、for-6.17 六形逐字节 SAME；验收重跑
  **err 45→44、passed 15680/17086**（upvar 族继续收绿）。
- X7 trace 三环（2026-12-07：元素别名 loc 域 fire + 别名槽读门控 +
  容器落点修正 + name1 三形律）。upvar.test 51→56/70 零 panic；
  upvar-5.4/5.5/5.6 转绿；N6.1 归位。
- X7 trace 首批（2026-12-07：array-op 标量门控 + 无值占位列举律 +
  auto_index 模式种子）。N6.4/6.5 归位；元素别名三环/空基/帧销毁
  上下文余段入 TODO。
- 第二轮审查 X6 批（2026-12-07：变量链接咽喉首环）。验收重跑
  **err 46→45**（upvar.test 整文件 ERR→入跑）、passed 15641/17057。
- X5 OO 对象/类入命令表（2026-12-07：五 facet 表 + 单键注册 + 对象
  身份公共核 + proc 覆写级联销毁 + ::oo 导出 + cmdtype 五形单源）。
  N11（ARCH-TODO）解锁；验收重跑 **err 47→46、failed 1474→1406**
  （oo.test 族 ERR 文件解锁入跑）。
- X6 变量链接咽喉首环（2026-12-07：元素形本地名单源 + Frame 臂
  限定名 ns 解析 + resolve_loc/remove_var 限定名臂 + 元素别名数组
  访问守卫）。N5 全行 SAME、vars2 模糊器转绿、upvar.test 整文件
  零 panic。
- 第二轮审查 X1-X4+X8 批（2026-12-07：CLI tclMain.c 契约 + 去
  jimtcl 糖 + info complete 三律 + 命令表咽喉四修 + panic 清验证）。
  单跑终态（tools/acceptance.sh 孤儿安全形）：**err=47、failed
  1474、passed 16377/17851 runnable**；baseline/burndown 同步刷新。
- run_stdin 逐行求值（2026-12-05，basic ERR→147/56/14；tclMain.c
  同构非 TTY 逐行读入）。
- upvar 重定向首段 + 余段第一环（2026-12-05，autoMkindex
  ERR→11/3/7，acceptance err 50→49）。
- mathop bignum 精度丢失八因（2026-12-05，mathop 279→378/385，全局
  failed 1706→1578）。
- string.test 批（2026-12-05，112→78：string insert TIP 586/is 选项
  前缀/usage 文本/trim 默认集/bytelength 删除）。
- error.test throw errorCode 批（2026-12-05，73→40）。
- ensemble usage 前缀族首破（2026-12-05，namespace 49→47）。
- ext feature 族拆分（2026-12-05：ext = rtcl + jimtcl 并集；ext_rtcl /
  ext_jimtcl 分族 Cargo 贯通 + 矩阵 0 error）。
- 验收 burndown 首测跑通（2026-12-05，tools/acceptance.sh 固化）。

> 上述行仅为索引；实证数字随 `judge/acceptance/baseline.txt` 与
> `bench/BASELINE.md` 刷新，不复述于此。
