# TODO — 待优化/待完成任务清单

> **同步约定**：本清单与 `bench/BASELINE.md` 的台账保持同步——每完成
> 一项，在此勾销并在 BASELINE 记录实证数字；每新增一项，先在 BASELINE
> 补分析与方案再入列。条目按预期收益排序。

## 对标迁移（Tcl 9.1，2026-11-25 起）

> 实证底账（2026-11-26 二次更新）：**语料已从 9.1.0 官方套件重提取**
> （task/corpus91 @ 83e748e：kept 4072→4849，gen 88→84+7 新增），
> judge 新基线（9.1 oracle）：**58/95 文件、case 级 4152/4849=85.6%**，
> 失败 697 case/37 文件已按 T1-T7 工作组归好（T4 命令清单 374、T1
> 数字 266、T7 内部 24、T6 OO 19、T5 ns 11、T3 2）——这就是本节的
> 迁移面工作清单。探针档案 **317/437**（122 项）。
> **性能门禁（2026-12-05）**：tools/perf-gate.sh = 基准套件
> （judge/bench/suite.tcl 17 面：解析/分发/字符串/列表/dict/glob/
> close/catch/clock 助手/拆分面/pkgconfig）vs 记录基线
> （judge/bench/baseline.txt）——回归 >25% 非零退出；record 子命令
> 换基线。对齐批次改动面全覆盖（parse_cmd_sub/glob types/file
> tail/dirname/string is dict/clock 助手/拆分分发/pkgconfig exe）；
> <3µs 面不裁决（time 整数分辨率）。根因史：{*} peek_at 三连
> tokenizer 克隆（字节化修）。
> **架构红线（2026-12-04 用户定调）**：tcl 9.1 里**脚本实现的函数，
> rtcl 不得 Rust 实现**——判定器 = C 源（ensemble impl-map 的 NULL
> proc 项 / library/*.tcl / C 内嵌 findproc 串）+ `info procs` 形态
> 面。承载 = vendored 真实库（tcl-stdlib/ 整树，boot 定向 source）
> 或 rtcl_ext.tcl（rtcl-only 扩展）；Rust 侧仅 C 内建才实现。已按
> 此治理：zipfs find/Find（tclZipfs.c:6428 findproc 内嵌串 →
> tcl-stdlib/zipfs_procs.tcl 物化，cmd_zipfs find 臂仅留 ensemble
> objv 重写的 arity 面 + 委托）、throw（C 内建 ✓ Rust 正当）。
> 审计仪：`info procs` 顶层/::tcl::/children 三面 oracle 对拍——
> 2026-12-04 实测零差分（vendored init.tcl/history.tcl 装载 +
> throw C 形 + zipfs_procs 的合力）。
> **::tcl:: 平行拆分族 197 名落地（2026-12-04）**：单转发器 + 精确
> 名册 + children 序逆搜钉序——`info commands ::tcl::*` 全族清单、
> `namespace children ::tcl` 枚举序、调用/坏名形 oracle 全对齐；close
> 半关闭面（方向校验/单向整关闭/双向空错误钉形）+ file tempdir
> （tclFCmd.c/tclUnixFCmd.c 逐段移植）+ info loaded 同批。
> **探针差异基线 65 → 1（2026-12-04）**：pkgconfig_probe（oracle
> zipfs 内嵌构建的安装前缀——**构造性不可字节相等**：8 个目录键烘焙
> 自 oracle 自身构建前缀；rtcl 语义裁定 = bindir,*/get 报运行中二进
> 制所在目录（唯一为真的安装陈述），探针永久基线化）。oo4（Obj19/20
> 引导序）与 tclns（InitAutoPath/prefix 迭代序对调）已收口：oo 子表
> **事件史单日志**（四漏斗 ensure_ns_path/ensure_ns_materialized/
> attach_object/detach_object + 在席尾集去重）+ `tcl_order_events`
> 事件重放（删除原位摘链 + 计数回落——live-only 重放会移位 rebuild
> 里程碑、整表洗牌）；tclns = registry 注册序对齐 oracle 插入序。
> 挂账：`namespace delete` 命名子路径（`::oo::<命名>` 被显式删除）
> 尚无 delete 事件钩子——无探针覆盖面，立案待补。
> cmp_assemble 全绿（a_getbc 字节模型：push=5 字节/nop=1/done=末
> 偏移/codeto=pc-1/push1 融合名退役 + 退出深度 >1 拒装）。命令清单差 17 缺 → 0
>（coroinject/coroprobe/unicode/zipfs/::tcl::build-info/
> ::tcl::InitAutoPath 全落地）。8.6 oracle 口径：83/95（rtcl 残留
> 8.6 语义与 tclsh8.6 同错则逐字节一致，越绿=离 8.6 越近）。以下按工作组拆解；每项标注探针证据（`judge/probes/`
> 文件名）。权威变更清单：9.0 vs 8.6 见 `.refer/tcl910/tcl90-changes.md`
> （内嵌 9.0.0 段），9.1 vs 9.0 见 `.refer/tcl910/tcl9.1.0/changes.md`。
> 每完成一项：对应探针转绿 + `judge/run.sh`（9.1 oracle）保持 88/88。

- [x] **oracle 切换 8.6.17 → 9.1.0（2026-11-25 完成）**：对标版本改为
  Tcl 9.1（官方 release
  [core-9-1-0](https://github.com/tcltk/tcl/releases/tag/core-9-1-0)）。
  `judge/run.sh`/`judge/probes.sh`/`judge/extract/extract.py` 的 oracle
  默认仓内构建 `.refer/tcl910/inst/bin/tclsh9.1`；`JUDGE_ORACLE=tclsh`
  可指回 8.6.17。

### T1 数字与表达式（~25 个探针，最大簇）

- [x] **数字字面量 9 语法（2026-12-04 核验转绿）**：`0oNNN` 八进制、`0dNNN` 强制十进制、
  `0NNN` **不再八进制**（按十进制）、`N_NNN` 下划线分隔。覆盖 expr
  判定与 `string is integer`（bn2/bn3/bn4、expr_lead1/expr_lead2、
  s_probe、cmp_string_index、format_grammarF）。
- [x] **整数任意精度默认（2026-12-04 核验转绿）**：`incr`/`int()` 溢出不回绕不截断
  （bnprobe2、incr_widen：up→`9223372036854775808`——实测 rtcl 与
  oracle 逐字节一致）。
- [x] **`format` 32 位截断规则（2026-12-04 核验转绿——format 侧
  `(u32)wrap + d/i 带符号打印` 已在位，p44 残差本属 scan）**：`%b/%d/%o/%x/%u` 无 size 修饰符一律
  截 32 位（9.0 明文；p44/p45/p48、format_grammarE），`%L` 不再截
  64 位；size 修饰符 `j/q/z/t` 补齐（9.0.1 completed）。
- [x] **`scan` 同套 32 位截断（2026-12-04 落地，本轮主体）**：
  NumScan 改携 raw(mag,ovf,neg)+数字段，分派点按 size 类定宽——
  Win32（无修饰符/h）= `Tcl_GetLongFromObj` bignum 分支的
  "LONG_MIN..ULONG_MAX ignoring overflow" 位重释 + `[INT_MIN,
  UINT_MAX]` 界内 `(int)` C-cast + 越界字符串符号钳（源级锚
  tclObj.c/tclScan.c，oracle 16 钉形全对）；Int64（l/j/q/z/t）=
  i64 位重释 + 饱和；Big（ll/L）= 数字段重建进制前缀经共享 bignum
  解析器；z/t 修饰符合法化（8.6 BADTYPE → 9.1 %n BADSIZE）。
  10 探针全绿 + scan_overflow 边界钉形固化 + 基线 65→54。
- [x] **`format` 杂项（2026-12-04：grammarC/E/F/G/J 基线外全绿；
  grammarD 的 %c 残差实为 `binary encode hex/base64/uuencode` 缺
  Latin-1 界检查——补 `expected code point values below 0xff but
  value at byte offset N was 0x<hex>` + EC TCL VALUE BYTES，全绿）**：`%#o` → `0o` 前缀、`%#x` 零值 C99 行为
  （format_grammarC）；`%c` 码点上限错误文案（format_grammarD）；语法
  错误口径 `format string ended in middle of field specifier` + EC
  `TCL FORMAT INCOMPLETE`（format_grammar8/G/J）。
- [x] **expr 错误消息 9 口径（2026-12-04 核验：bn6-bn14/numcmp1/
  verify/expr_bracket_top 基线外全绿）**：`cannot use <fp/non-numeric> value
  "<值>" as left/right operand of "<op>"`（bn6/bn7/bn9/bn10/bn12/
  bn13/bn14、numcmp1、verify、expr_bracket_top）；boolean 文案
  `expected boolean value but got a list`（p32/p33）。
- [x] **expr 新比较符 `lt/gt/le/ge`（2026-12-04 核验：p11/p13 基线
  外全绿）**（字符串比较）+ expr 内注释（9.0 新特性清单）。
- [x] **mathfunc C99 全集（2026-12-04 核验：27 函数在位 + info4 转
  绿——其残差是 `info tclversion` 报 8.6，已改 9.1/9.1.0）**：`acosh/asinh/atanh/cbrt/copysign/dim/erf/
  erfc/exp2/expm1/fma/gamma/ldexp/lgamma/log1p/log2/logb/nextafter/
  remainder/signbit/trunc` + `isinf/isnan/isnormal/issubnormal/
  isunordered`（info4）；新命令 `fpclassify/divmod/frexp/modf/remquo`。
- [x] **`::tcl::mathop` 补 `lt/le/gt/ge`（2026-12-04 核验：比较符在
  位；p40/dict_p40 残差是 T4 缺命令 coroinject/coroprobe/unicode/
  zipfs 清单差，归 T4）**。

### T2 索引与 64 位容量（TIP 626）

- [x] **索引解析放宽（2026-12-04 核验：ix1-ix6 全绿）**：`string
  index/range`/`lindex` 等接受 64 位与超大整数索引（越界返回空而非
  `bad index` 报错）。

### T3 encoding / Unicode / 通道（~20 个探针）

- [x] **`-encoding binary` 移除（2026-12-04 落地）**：报错文案 `unknown encoding "binary":
  No longer supported. please use either "-translation binary" or
  "-encoding iso8859-1"`（chan_copy_modes/chan_eofchar 双探针转绿；
  EC NONE）；chan copy 同编码**字节快路退役**——copy 全面字符化
  （same-full 钉形 utf-8 "héllo" → 5）；确认
  `identity` encoding 同步移除。
- [x] **fconfigure 选项面（2026-12-04 落地）**：`-profile`（默认
  strict；replace/strict/tcl8 三值校验，坏值 `bad profile name "X":
  must be replace, strict, or tcl8`）+ `-stat`（定形零值列表——trait
  无路径面，真实 stat 待扩展）进选项清单；查询面含 stat/设置面不含
  （p22 钉形）；buffersize/端口 EC INTEGER → NUMBER（p11/p23）；
  channel 用语文案 channelId → channel 全扫——p7/p8/p9/p11/p15/
  p16/p21/p22/p23/seek_tell/oo19 全绿。
- [x] **`chan` 子命令面（2026-12-04 落地）**：`chan isbinary`（v1
  恒 0——通道已解码为字符串面，oracle 钉形同值）；`chan pending` wrong-args
  文案（chan_io_p3/p4）。
- [x] **`chan names` 排序与通道命名计数** [FIXED 2026-12-04 复验]：
  chan_names_order/chan_io_p15/p17/p18/p20/chan_seek_tell 全绿。
- [x] **errorCode 统一 `TCL VALUE NUMBER`** [FIXED 2026-12-04 复验]：
  chan_io_p11/p23、incr_window_p02/p07/p27、smallface_p24、v_err 全绿。
- [ ] **rtcl-unicode 数据升级 Unicode 18.0**（9.1 bundled；Adlam 等
  新 script 的 digit 类，probe5/probe6）。
- [x] **`string is dict`** + 字符类清单与 `ambiguous class` 文案
  [FIXED 2026-12-04，源移植 tclCmdMZ.c:1700-1747 STR_IS_DICT：
  DictObjSize 试解析（错误吞掉 ResetResult）+ 奇偶失败 failindex
  恒 -1（:1720 初始化不动）+ 元素解析失败 failindex = 元素起点
  （:1737 前导空白再跳，value.rs list_first_element_fail_offset）；
  strict 空串豁免面扩至 dict（DictObjSize("") case 内即 1——
  `string is dict -strict ""` = 1）。八形态电池 oracle 全对齐；
  类清单/ambiguous 文案此前已绿]。
- [ ] **`source` 默认 UTF-8**（9.0 国际化线；rtcl 读脚本编码路径核对）。
- [ ] **通道读坏字节的 9.x 严格解码**：tclsh9.1 对 `read` 遇坏字节报
  `error reading ...: invalid or incomplete multibyte or wide character`，
  rtcl 仍按 8.6 逐字节出字符（T6 的 fuzz 差分实测，fuzz 比对已绕开）。
  归本组 encoding 面。

### T4 命令清单（17 缺 + 移除项 + 子命令面）

- [ ] **列表族**：`lpop`/`lremove`/`ledit`/`lseq`（注意 9.1 TIP 746
  已去掉 expr 行为）/`lfilter`。
- [x] **dict**：`dict getdef`/`dict getwithdefault` [FIXED 2026-12-04
  复验]：dict_p42/smallface_p24 全绿（::tcl::dict::getdef 拆分名同步
  在册）。
- [ ] **array**：`array default`（会改变 `append`/`incr`/`lappend`
  行为——单独钉语义）/`array for`。
- [x] **file**：`file home`/`file tempdir`/`file tildeexpand` [FIXED
  2026-12-04：tempdir 按 tclFCmd.c TclFileTempDirCmd +
  tclUnixFCmd.c TclpCreateTemporaryDirectory 逐段移植——模板四态
  拆分（空/裸名/带目录/尾分隔符）、DefaultTempDir 链（TMPDIR 存在/
  目录/可写 → P_tmpdir → /tmp）、名部缺省 "tcl"、字面 "_XXXXXX"、
  mkdtemp 语义（0700、[A-Za-z0-9]^6、EEXIST 重试/其余 errno 立即
  弃）、`can't create temporary directory: {posix}`+POSIX EC；oracle
  六形态×TMPDIR 两态全对齐]。`~` 不展开语义随路径面核对。
- [x] **const 族**：`const` + `info constant`/`info consts`；`info
  commandtype`（cmdtype）[FIXED 2026-12-04 复验绿]；`info loaded
  ?interp? ?prefix?` 同日补齐（rtcl 无 load 面 → 当前 interp 恒空表；
  不存在 interp 名 → `could not find interpreter "X"`，oracle 钉形）；
  `info line` 待 c5_l2/sub_inline_semantics 清单核对。
- [x] **协程**：`coroinject`/`coroprobe`（2026-12-04 落地，TIP383
  语义对拍全绿）：probe = 冻结帧链临时回栈于协程语境执行（帧**归
  还记录**——drain 不归还得首探针后全空的坑）；inject = 栈序队列
  （后注入先执行），resume 回栈后、重放前处理，追加
  <suspendCmd, 续值> 两尾参，注入错误**消息文本即结果**不传播
  （oracle 钉形），注入内可再 yield（coro_ctx 在席自然接管）。
  替代 `::tcl::unsupported::inject`。
- [x] **时间**：`timer`（at/cancel/idle/in/info/sleep 全子命令）/
  `timerate` [FIXED 2026-12-04 复验：timer 六子命令 + ::tcl::timer::
  拆分面全绿]。
- [x] **`unicode`**（normalize：`tonfc/tonfd/tonfkc/tonfkd`）。
  [2026-12-04 落地]：normalize.rs（Python unicodedata 16 生成的
  DECOMP_NFD/DECOMP_NFKD/CCC/COMPOSE 四表 + 标准算法——分解/排序/
  组合 + Hangul 算法式）+ `unicode` 命令注册（前缀解析子命令、
  -profile strict/replace 校验、17 oracle 钉形对拍全绿）；
  ::tcl::build-info（构建指纹）+ ::tcl::InitAutoPath（auto_path 前
  插）补齐 ::tcl:: 清单——ic/cmds/topcmds/info2/p40/dict_p40/probe1
  全绿，tclns 已收口（2026-12-04：InitAutoPath/prefix 迭代序对调
  = registry 注册序与 oracle ::tcl 子表插入序相反，声明序对调即
  头插链序复原）。
- [x] **`zipfs`（2026-12-04 落地：真实 ZipFS 挂载子系统）**：ZIP
  容器解析（EOCD/中央目录/本地头 + miniz 原始 deflate；加密报错）+
  构造（stored/CRC32）+ ZipFs 挂载注册表（严格前缀 locate）+
  InMemChannel（open/read/gets/seek 全套只读）+ 全套命令（mount/
  unmount/list/exists/find/canonical/root/info/mkzip；lmkimg/mkimg/
  lmkzip/mkkey/mountdata 本 build 未支持——无探针依赖）；embed-stdlib
  feature：内嵌脚本库启动挂载 //zipfs:/app/tcl_library（::tcl_library
  由真实挂载支撑，oracle 布局同形）；file exists/isfile/isdirectory
  overlay。全链路回环 mkzip→mount→open+read→unmount 全过。oracle
  重建流程固化 tools/setup-tcl91.sh。
- [x] **`switch -integer`**（p25，9.1 新增）[FIXED 2026-12-04 复验]。
- [ ] **新选项线**（探针未覆盖，按 9.1 文档钉）：`regsub -command`、
  `lsearch -stride`、`clock add weekdays`、`clock scan -validate`、
  `socket -nodelay/-keepalive`、`vwait` 新选项、`chan configure
  -inputmode`、`encoding user`、`exec -encoding`、`subst
  -backslashes/-commands/-variables`（9.1）、`info loaded ?prefix?`。
- [ ] **utility 族**：`readFile`/`writeFile`/`foreachLine`、
  `tcl::process`、`tcl::idna`、`tcl::build-info`、`package files`
  （info2/tclns 清单核对）。
- [ ] **移除项**：`case` 命令、`puts`/`read` 旧变体语法、`trace
  variable|vdelete|vinfo`（9.0 明确移除清单；rtcl 现仍暴露 `case`）。
- [ ] **`::tcl::` 命名空间命令集**（tclns：9.1 有 27 个，rtcl 23——
  `build-info`/`process`/`InitAutoPath` 等）+ `::tcl::pkgconfig` 键集
  （`dllfile,runtime` 等，pkgconfig_probe）。

### T5 namespace / 变量模型（9.0 不兼容核心）

- [x] **未限定变量名当前 ns 优先、不回退全局**（2026-11-26 完成，
  migrate/ns91：`ns_chain_global` 链整体移除 + `global` 链的瞬态
  无值条目随帧消亡；四方对照 vm/tree=91；judge 88/88 双 oracle、
  crash-gate 126/126）。
- [ ] **全局初始变量集与 `info vars` 可见性**：9.1 下空 ns eval 的
  `info vars` 不含 tcl_* 系统变量（q114b/u72/p-uplevel-ns/trv_p8）。
- [ ] **`errorCode`/`errorInfo` 初始不预置**（ec2）。
- [ ] **变量 unset 重建/链接帧语义**（vm3/incr_frame）。
- [ ] **`upvar` bad level 口径**（upvar_levels）。
- [ ] **expr 数组下标解析**：`$foo("x)` 报 `invalid character in
  array index`（pidx/pidx3）。

### T6 TclOO（9.0/9.1 OO 扩展）

- [x] **private variables/methods、class variables/methods、abstract/
  singleton classes、properties（2026-12-04 落地：oo::Slot 六操作
  -prepend/-remove/-clear/-appendifnew/-set/-append 全注册——C 表序
  tclOODefineCmds.c slotMethods[]，methodtype `core method: <name>
  slot` 形（MethodKind::Slot）；::oo::define/::oo::objdefine 清单按
  tclOO.c defineCmds[]/objdefCmds[] C 表序重排（模拟哈希重放出
  oracle oo4 p5 / oo22 k4/k5）+ rtcl 扩展 property 摘出命名空间）。
  残差：oo21 sl1 清单序（tcl_order 对 6 键不重合——已按 ::oo::object
  先例固定清单）。
- [ ] **`oo::class`/`oo::object` 子命令清单**：`properties`/
  `creationid`/`isa`/`vars`（oo5）。
- [ ] **对象编号计数口径**（oo1/oo3/oo4/oo7/oo8/oo9：`::oo::Obj20`
  vs rtcl `::oo::Obj11`——9.1 启动预建对象多）——裁定对齐计数或
  探针豁免。
- [ ] **OO 错误文案**：`method name ?option? args body` 等。

### T8 parser 手写对齐（2026-12-04 差分审计，rd/ ↔ tclParse.c）

> 审计方法：oracle 9.1 vs rtcl 差分矩阵 7 批 ~110 钉形（词边界/引
> 号/花括号/${}名/命令替换/expr 编译器/数字字面量/转义/CRLF），矩
> 阵存 `~/src.note/parse-audit/{A..F}.tcl`（持久目录，非 /tmp——
> tmpfs 会回收），审计二进制从干净 worktree（HEAD）构建。**三残差
> 全部收口（2026-12-04）**：${名} 花括号嵌套配对（37377425）、八进
> 制转义 0xFF 溢出即停（eb75230c）、expr 连续 `!` 双非折叠退役
> （bytecode.rs Not+Not 恒等规则删除——`!` 是数值真值否定，`!!5`=1）、
> 引号内 CRLF 归一化（word.rs Newline 分支）。最后一项 a10：

- [x] **`[ ` 未闭合错误优先级**（audit-A a10，2026-12-04 收口）：
  `puts [list {unbalanced}`（跨行吞并形态）oracle 报 `extra
  characters after close-brace`、rtcl 报 `missing close-bracket`。
  考古（tclParse.c:270-298）：ParseTokens bracket 分支**逐命令**解析
  ——每命令完成时 `scanned==0`（花括号/引号词闭合后无空白尾随）即
  抛 brace-extra/quote-extra，**先于** bracket 循环发现缺失 `]`；EOF
  例外（270 行 terminator 检查先行，命令解析成功返回 → missing-]
  路径保留）。修复：`parse_cmd_sub` 扁平扫描在 `skip_braced`/
  `skip_quoted_in_cmd` 后接 `check_no_trailing_garbage`（与顶层词路
  径同惯用法）+ `{*}` 展开标记特判（tclParse.c:344-357：内容恰 `*`
  且后随非空白非命令终结符 = 词前缀，尾随检查豁免；`concat {*}$args
  [break]` 编译面 case 曾被打红后钉正）+ Backslash 换行续行
  startofword 语义（续行 = 空白，后随 `{b]}` 保持原子）。oracle 钉形
  电池 9/9、矩阵 A-F 6/6 全对齐。
  审计 runner 固化：`tools/parse-audit.sh`（整文件双引擎对拍）。

### T7 内部口径 / unsupported（低优先级）

- [~] **`tcl::unsupported::assemble` 指令集对 9.1（2026-12-04 部分：bad-instruction 候选清单逐字更新 9.1（+dictGetDef/dictPut/dictRemove/isEmpty/jumpTableNum/strge/strgt/strle/strlt/swap/tclooId；8.6 的 land/lor 除名）+ swap 指令执行落地（a_swap）。残差：a_getbc 的 info bytecode 形态（push1 融合 op vs oracle push、指令编号、codefrom/codeto——字节码表示层对齐，独立项目）+ 其余新指令执行体**（TIP 720：新增（TIP 720：新增
  `swap/isEmpty/strge/strgt/strle/strlt/jumpTableNum/dictGetDef/
  dictPut/dictRemove/tclooId`，移除 `land/lor/lshift`；cmp_assemble/
  unsupported_assemble）。
- [x] **errorstack 词法**（2026-11-26 完成：eval.rs funnel 处
  `op_word_91` 归一化——9.1 弃用窄形指令，`loadScalar1→loadScalar`、
  `invokeStk1→invokeStk` 等全词族；crash-gate 126/126）。
- [x] **`binary format` 浮点 Inf/NaN 位保真**（pbr5）[FIXED 2026-12-04
  复验：f/d 双精度 Inf/-Inf/NaN 位形全绿]。
- [x] **regexp 编译错误文案**（9.1 cannot 形）[FIXED 2026-12-04 复验：
  p6/v_re/utf_char_classes 全绿]。
- [ ] **`tcl_library` 等系统变量值语义**（cmp_globals：9.1 为
  zipfs 布局——裁定 rtcl 保持自有布局还是模拟 zipfs 值）。

### T8 待复核定性（已全部复核，2026-11-25）

- [x] objmech —— 输出一致，误报/瞬态，不入表。
- [x] cmp_string_index —— `string is integer` 数字字面量口径，归 T1。
- [x] s_probe —— `string is integer 08/0o` 判定，归 T1。

### T9 语料与工具链（迁移收尾）

- [ ] **语料从 9.1 官方测试套件重提取**：`judge/extract/extract.py`
  （自检 oracle 已默认 tclsh9.1），提取源指到 9.1.0 的 `tests/`
  （zip 里已有），重跑提取重建 case 级 burndown。
- [ ] **bench 基线对 tclsh 9.1 重测**（性能参照换版后 0.6-2.26× 数字
  全部重标）。
- [ ] **迁移完成后**：docs/PRODUCTION.md 差异分析改写为对 9.1；
  `JUDGE_ORACLE=tclsh` 保留为 8.6 历史基线入口。

### T10 清单对齐（2026-12-04 盘点，双端 runtime 实测）

> 识别工具：`tools/cmddoc/inventory.py`（oracle tclsh9.1 ↔ rtcl
> release 双端 `info commands`/`namespace children`/`info procs`/
> `package names` 逐面比对，产出 `docs/commands/inventory.json`）。
> 顶层 117 命令、`::tcl::mathop` 27、`::tcl::dict` 22、`::oo` 全家
> （14+18+12+7+15+14）、根名字空间 3、patchlevel 全部一致；以下为
> 实测缺口，识别一笔记一笔，逐项转绿后在行尾标 [FIXED 日期]。

- [x] **`::tcl::mathfunc` 名字空间未建** [FIXED 2026-12-04]：58 个
  mathfunc 命令在册、可调用但 `info commands ::tcl::mathfunc::*` 列 0
  （oracle 58）——tclsh 的 BuiltinFuncTable 注册即建空间。修复：
  `register_builtins()` 尾部 `ensure_ns_path("::tcl::mathfunc")`
  （registry.rs:471，随 zipfs 提交入树）。终态：mathfunc 58/58 与
  oracle 一致；judge 97/97、probes 基线内全绿。
- [x] **`::tcl::*` 平行拆分命令族（197 项注册，2026-12-04 落地）**：
  [FIXED 2026-12-04] tclsh 把全局 ensemble 同时以名字空间拆分命令
  形态注册（`::tcl::string::length abc` 直接可调）。实现 = registry
  侧**单一通用转发器** `cmd_ns_split_forward`（::tcl::mathop「多行
  一 fn、调用名派生」同构）：调用名剥 `::tcl::<fam>::` 得 sub，
  argv[0] 保调用名、argv[1] 插 sub 复调家族本体——usage/error 拼写
  随 objv[0]。`ns_split_parts!` 宏摊平行表 + 族×子命令**精确名册**
  （转发器在册校验：拆分命令是精确名——oracle 钉形 `::tcl::array::
  def` = invalid command name 非 ensemble 前缀解析；InvalidCommand
  的 TCL LOOKUP COMMAND EC 同路）。`children ::tcl` 枚举序 = tcl_order
  重放插入序，oracle 序（file timer zipfs clock info binary namespace
  array encoding mathop zlib unsupported Pkg chan dict mathfunc prefix
  unicode process string）经 tcl_order 逆搜（Pkg 受 init.tcl 时点压
  尾）钉得 ensure 序。zipfs 补 Find 别名 + tcl_library_init（返回
  ::tcl_library 报告值同源）。终态：15 族 197 行注册、清单/枚举序/
  调用形/坏名形 oracle 全对齐。
  **残差挂账**：①拆分调用的 wrong-args usage 拼写（oracle 嵌调用名
  `::tcl::string::length string` vs rtcl 顶层形 `string length
  string`）——objv 重写战役设计已定：ensemble 分发臂按子命令重写
  argv0 =「调用名 子命令」（顶层）/「调用名」（拆分），~93 个
  wrong_args 位点前缀改 args[0] 直用（顶层零字节变化；split_family
  探针的 arity 行随战役回填）；②clock C-helper 五面 ✓ 已收口
  （clock_helper_matrix.tcl——ConvertLocalToUTC 钉死错形/GetDateFields
  全字段字典/JulDay 双面/catch 委托）；③zipfs mkimg/lmkimg/lmkzip/
  mkkey/mountdata 能力面（rtcl 报 not supported in this build——
  oracle 为真实现）。
- [ ] **`::tcl::Hist*` 9 proc 族缺失**：oracle（stdin 口径）有
  HistAdd/HistKeep/HistClear/HistInfo/HistRedo/HistIndex/HistEvent/
  HistChange/HistNextID（history.tcl）；rtcl 形态为单
  `::tcl::history` proc（stdlib.tcl:388）。`info procs ::tcl::*` 面
  不一致——随 tcl91-stdlib 特性（真实 history.tcl）收口，或默认构建
  内补形。
- [x] **expr 命令替换的括号配对契约** [FIXED 2026-12-05，验收阻塞
  项解除]：collect_bracket_command 字符盲计 `[`/`]`——模式字面区
  （花括号内）的方括号被当配对算符（`{*[$\[]*}` 的 `[` 计 +1、`]`
  只消 -1 → 扫描越界吞真闭符），tcltest Skipped/约束面全数炸
  brace-extra。修复 = 引号/花括号/转义感知扫描（tclParse 配对语义：
  花括号字面区不计数、转义括号/花括号不参与、双引号内同）。
  **验收里程碑**：append.test 于 rtcl 全跑（Total 52/Passed
  44/Skipped 3 testbytestring 同 oracle/Failed 5 = 真缺口入册）；
  tcltest 2.6.0 装载 + 官方 library 树直用（RTCL_TCL_LIBRARY 指向
  9.1 library）。runner：tools/acceptance.sh（逐文件 burndown →
  judge/acceptance/burndown.txt）。
- [ ] **namespace import 自导入拒判 + 父链解析**（error.test ERR 因
  下钻）：①`namespace import -force ::gcmd`（:: 自导入）rtcl 报
  "tries to import from namespace '' into itself"、oracle 合法；②
  `namespace eval ::tcl::test::error { testConstraint … }`——全局导
  入命令在子 ns eval 内不可解析（tcl 命令解析 = 子 ns → 父链 → ::，
  rtcl 未达 :: 的导入命令）——error.test 第 23 行起全断。最小复现
  /tmp/nsimp.tcl、/tmp/imp.tcl。
- [ ] **chan.test 挂起点 = chan-16.9 socket accept/event 面**（rtcl
  能力缺口 → 挂起被 timeout 20 归 ERR）：chan-16.9 用 proc
  chan-16.9-accept {sock addr port} + chan event readable + chan
  gets 回调——socket 事件机器面。同类 socket/event 测试（ioSock 等
  也 ERR）同因。**非可快速修复面**——能力缺口挂账。
- [ ] **mathop.test 293 失败根因链**（二测 ERR 解除后进主表）：oracle
  顶层裸 `+` = invalid command name（mathop 仅在导入 ns 可用）；rtcl
  全局暴露 = 结构性分歧（拆分面注册名的非限定可见性）。TestOp 助手
  uplevel 形 + `+` 空参恒等（= 0）需在导入语境逐面过。lpop.test ERR
  修复：lremove 空索引 panic 守卫（38 测试 30 过）。
- [ ] **namespace import 不搜 commands（C 内建导入即空）**——assemble
 .test ERR 因：`namespace import tcl::unsupported::assemble` 仅搜
  procs（::tcl::unsupported::assemble 为 commands 内建 → 导入别名空
  → rename assemble 也连错）；需候选集含 commands（oracle 同形）。
  resolve_command_key 的 import_aliases 补丁已落（rename 面就绪等导
  入修复联动）。
- [ ] **ERR 文件挂起深度表（2026-12-05 timeout 15 采样）**：
  init 完成（573 行 HAS_TOTAL——burndown 需重测刷除）；encoding 1909
  行后挂、exec 606 行、interp 490、ioCmd 680、fCmd 0 行（引导即
  挂）——挂点各异（event/exec/fcmd bootstrap），能力缺口需逐一。
  chan.test = chan-16.9 socket accept 面（已定位）。
- [ ] **oracle 验收基线（2026-12-05 全套件实测）**：**176 文件 err=5
  total=200380 passed=177930 skipped=22450 failed=0**——rtcl 对照
  gap：总测试面仅 17.6%（50 ERR × ~200-1000 测试/文件锁住 ~165K）、
  failed 1898 vs oracle 0。**basic.test REPL 因** = line 470 vwait x
  （chan event writable 回调设 x → vwait 等）——rtcl vwait/chan
  event 面行为差异致 REPL 掉入。
- [ ] **test-support 约束翻转未达**（register_entry 后仍不可列——
  info commands 实现用非 interp.commands 源的可见性机制（117 vs 实
  际数百），test_support 命令已在表但被过滤；需下钻 info commands
  列表来源修复可见性）。testbytestring 功能正常（call ✓）但
  testConstraint 检测用 info commands = 空 → 约束不翻。**验收
  skipped 解锁阻塞项**。
- [ ] **ERR 五因定位（2026-12-05 复测）**：①assemble 281 全跑 ✓
  （rename import_aliases 修复生效）；②encoding 中止于 -profile
  选项缺失（encoding-16.17）；③exec 中止于 exec [interpreter] 子进
  程面；④**interp.test stack overflow**（interp-15.8 后 uplevel 1
  $script 递归——interp 机器深度核算缺口）；⑤ioCmd 中止于
  iocmd-21.19 后。interp stack overflow = 崩溃级最高优先。
- [ ] **encoding convertfrom 单参 = bad option（非 wrong args）**：
  oracle `encoding convertfrom a` = bad option "a"（Tcl_GetIndexFromObj
  检测选项名先行——即使无 - 前缀也当选项名解析）；rtcl = wrong # args。
  encsys_system 探针由此 fail（pre-existing 分歧，encoding -profile
  重构暴露）。修：单参非选项时走 bad option 错形（rest.len()==1 &&
  !starts_with("-") → bad option）。
- [x] **mathop bignum 精度丢失**（2026-12-05 战役八批，mathop 279→378/385，
  全局 failed 1706→1578）：根因链五因齐修——
  ① bare `+ - * /` jimtcl 扩展遮蔽 namespace path 解析（删除；oracle
  无顶层算术命令）；② `namespace path` 曾是 stub（真实现：per-ns 存储
  + require_ns 校验 + setter 失效 + eval 双链 path 臂）；③
  ::tcl::mathop/mathfunc 导出面缺（oracle `*`/71 函数名 → namespace
  import 内建面通）；④ cc 编码换位（mathop dispatch 与 cmp_bool 超指令
  序不一致，<=/> 互换）；⑤ cmp_rep_float 分数带单向往返（负小数错报
  Equal——mathop-25.31 钉形 `"-1.19e-41" == 0` 真）。附：`~` 路由
  op_bitnot（bignum 精确）、位折叠 C16 首操作数起步、mathop-26.x bignum
  形全过。
- [x] **string.test 批（2026-12-05，112→78）**：① `string insert`
  TIP 586 新面实现（oracle: insert abc 1 xy = axybc）；② `string is`
  选项前缀匹配（strncmp 形："-failin" ≈ -failindex）；③ usage 文本
  （string last 尾参 = ?lastIndex?；first 保持 ?startIndex?）；④ trim
  默认集 = tclDefaultTrimSet 27 字符逐字符钉形（8.6 的 U+1361 已出表）；
  ⑤ bytelength 删除（9.1 移除——byt/bytelength 一律 unknown）。
- [x] **error.test throw errorCode 批（2026-12-05，73→40）**：cmd_throw
  的 Error 载荷补 -errorcode + message value——此前只落 interp 变量，
  try 侧 opts -errorcode 读 NONE（error-12.4 钉形 bar,FOO）、多 handler
  trap FOO 不匹配（error-14.3 钉形 d e f）。余 40 = errorInfo 行号族 +
  errorstack 族 + try 深水面（见 triage）。
- [x] **run_stdin 逐行求值（2026-12-05，basic ERR→147/56/14）**：
  无参 + 非 TTY stdin 原打 REPL 帮助——`open |[interpreter]` 子进程面
  （basic-46 族起十余测试）父进程 while-gets 永挂 → basic.test 等多文件
  ERR。修 = tclMain.c 同构：无参非 TTY 逐行读入、括号配齐即求值、非交互
  不回显、错误落 stderr 继续（read_to_string 等 EOF 会与持管道的父进程
  死锁——禁用）。附 vm_exec dispatch_site/scratch 空 vector 守卫
  （basic-48.7 {*} 展开错误路径曾 panic）。
  acceptance：total 35237→35376（basic 解锁 +139）、failed 1509→1496。
- [x] **ext feature 族拆分（2026-12-05 用户指令）**：ext = rtcl +
  jimtcl 扩展并集（rtcl_std 兼容面不变）；ext_rtcl / ext_jimtcl 分别
  开放各自的——ext_rtcl = rtcl 专属（rtcl_ext.tcl 脚本层 + case/
  disassemble/xtrace/taint/untaint）；ext_jimtcl = jimtcl 兼容
  （range/exists/local/upcall/defer/stacktrace/pack/unpack/loop/
  lsubst/rand）。三 Cargo（vm/core/cli）贯通 + registry 16 门按族
  cfg。矩阵：default（并集）✓、--features ext ✓、vm 级减一组合
  （ext_jimtcl-only / ext_rtcl-only）各 0 error ✓。门禁全绿。
- [x] **upvar 重定向首段（2026-12-05）**：`variable` 声明的 ns 变量经
  cmd_upvar 重定向时改写全局别名而非覆写帧链接（ns_declared_globals
  来源标记判据——judge gen_upvar-7.1 陈旧别名污染钉形）。judge 97/0。
- [x] **upvar 余段第一环落地（2026-12-05，autoMkindex ERR→11/3/7，
  acceptance err 50→49）**：五件套——① cmd_variable 无值形落 phantom
  槽（双臂：帧臂 + **eval 臂**——9.1 tcltest 全程 var_frame_idx=None
  走 eval 臂）；② var_exists 语义 = has_value/is_unset（phantom
  info exists=0）；③ info vars 列 UNDEFINED 条目；④ land_value 值落
  地清 UNDEFINED 位（同键重建面，gen_namespace-41.3 钉形）；⑤
  ns-eval 重建清 ns_eval_keep 旧条目（keep 生命周期 = 声明体剩余段）。
  标记门控：ns_declared_globals/ns_variable_links 仅本 ns 声明推入
  （trv_p11-⑤ 钉形：限定外链不得 keep-alive）。全门禁绿。
  余 7 = autoMkindex 功能面（mkindex 行为）另案。
- [ ] **upvar 链接语义余段（autoMkindex ERR，2026-12-05 精化定标）**：
  逐环节探（/tmp/am6.tcl）断点 = 第一环：oracle 的 `variable X`（无值，
  EstablishAutoConfigureTraces 的 proc 内声明）落 ns 变量槽（info vars
  即列、read/write trace 可挂——链 = upvar 落位 + EstablishAutoConfigure
  Traces 挂 read trace → 首读 ProcessCmdLineArgs → Configure 写穿）；
  rtcl 的 cmd_variable 无值形只登记 info.variables 名字表，var 存储/trace
  面无实体（info vars 不列、trace 不挂、读 can't read）。修点 = cmd_variable
  无值形落「已声明未定义」ns 变量槽（info exists=0 但 vars 列/trace 挂）
  + 读路径对已声明变量触发 read trace。clock-ivm 首面已落（2026-12-05）：::tcl::unsupported::clock::configure
  注册（tclClock.c ClockConfigureObjCmd 同构：选项循环 + 唯一前缀解析
  （-valid ≡ -validate）+ -validate 存储/GET 布尔（defFlags 初始 0 形））
  ——首行已过；级联下一环 = ::tcl::clock::DataDir（clock.test 的
  `$::tcl::clock::DataDir` 读——clock.tcl 直声形在 rtcl 已对
  （dv4 探针：ns-eval 两段 variable init + qualified 读 ✓）——分歧在
  clock-ivm 全语境（-valid 翻转 + source clock.test 的组合态），需
  clock.test 首个 DataDir 读的实际命令定位后另案续）。
- [ ] **errorInfo 行号族深钻定标（2026-12-05 插桩结论）**：error-2.3/
  2.6 形（3 参 error 传 $errorInfo + 外层 catch）rtcl 帧
  "(procedure \"foo2\" line 1)" vs oracle line 3。插桩定标：①
  err_exit_frame 读 err_line=1、err_fresh=false；② eval.rs 的
  err_harness_frame（1743/1815 的 err_line=line）**全程未触发**——帧由
  vm_exec 的 err_pending_top 载荷线（st.entry_offset + site.line）路径
  构建；③ 2 参 error 同形正确（e23c line 4 ✓）——3 参（含 options
  的 ControlFlow）路径的 pending 载荷线 = 1（body 首行或未更新）。
  修点：vm_exec 的编译体 pending 载荷线对 3 参 error 的 site.line
  映射（对照 2 参臂的差异）。
- [ ] **error.test 三角 triage（40，2026-12-05 扫描）**：
  ① errorInfo 行号族（error-2.3：procedure "foo2" line 1 vs oracle
  line 3——error 命令所在行的定位偏差，CmdSite 行映射）；
  ② errorstack 族（error-4.6：INNER returnImm vs oracle error；
  error-6.10：catch 后 errorstack 未清——oracle 报 *BadProc* glob）；
  ③ try handler 族（error-11.7/12.4：errorCode 变量 NONE vs FOO——
  on handler 的 -errorcode varname 传播缺失；error-14.3：handler 变量
  赋值面；error-15.10.x：[try] 覆盖面；error-16.x：return-in-handler
  语义）。
- [x] **ensemble usage 前缀族首破（2026-12-05，namespace 49→47）**：
  oracle 机制全破译（tclEnsemble.c TclInitRewriteEnsemble + tclIndexObj.c
  Tcl_WrongNumArgs 消费）并落 rtcl——thread-local rewrite 状态（source
  全词留存/removed 控头/inserted 控跳）+ dispatch 双臂 set/restore +
  proc_arity_error 参数跳过 + WrongNumArgs Display 头改写 + objc 门
  （desiredObjs 长度 < inserted 放弃改写——ens3-C 钉形回原名）。
  50.1/50.5a/50.5b ✓ + icu 2→4（ns-path ensemble 解析面）。
  余 3（50.2/50.3/50.4）：非 qualified 目标经 dispatch_values 分发后
  restore 先于嵌套执行（观测 out=Ok 而嵌套后跑——疑似 tailcall/deferred
  路径），状态载体需迁 Interp 字段并随 deferred 链传递。
- [ ] **namespace.test 四角 triage（47，2026-12-05 扫描）**：
  ① ensemble usage 前缀族（44.5/50.x ~10 faces）：wrong-args 须回显
  ensemble 的 -map 绑定前缀（oracle "a b d ?e? ?arg ...?"——ensemble
  名 + 已绑参数 + 目标 usage；50.1 = "a b class ?-strict?..." 尾段
  原样拼接目标命令 usage）；rtcl 现回显解析后的命令名（"::bb c d"）。
  ② 42.10：unknown 子命令名回显去限定（"foobarconfigure" 非
  "::foobarconfigure"）；42.7：ensemble unknown handler 面。
  ③ 26.6：`namespace export` 无模式面把全局导入的 tcltest 命令列入
  （导出面泄漏——ns import 别名不得入 export 列举）。
  ④ 21.8：import 列举去重（"cmd1 cmd1 cmd3" → "cmd1 cmd3"）。
  ⑤ 28.2：namespace vars 序（::env 泄漏进 vars 列举）。
  ⑥ 7.7：namespace eval trace faces。
- [ ] **icu.test 深坑（58 faces）**：真 ICU C 库功能面（编码检测/
  转换器/规范化）——rtcl 的 rs 复刻不成比例，入档缓议。ensemble 经
  namespace path 解析已修（::tcl::unsupported::icu 可达，2/58 通过）。
- [ ] **info frame 机器（info-22/23/24 族 52 faces）**：type source
  line file cmd proc locals 逐帧源位置面——rtcl 的 CmdSite span 基础
  在位（site.line_delta + source Rc），face 未实现，大特性后置。
- [ ] **mathop 余 7：编译形 ≥4 参 REVERSE 折叠判别**（mathop-6.5/6.6 +
  7.5/7.6 + 8.5/8.6 族）：oracle 编译形 literal-head 调用
  （CompileAssociativeBinaryOpCmd）对 ≥4 词 REVERSE 参数序再左折叠
  （`& 1.0 2 3` → [3,2,1.0] 首参报 RIGHT）；runtime 形
  （TclVariadicOpCmd，`$op` 变量头/{*} 展开）正常序（首参报 LEFT，
  mathop-6.23/24 钉形）。两形并存且 oracle 自身即不同序。rtcl 单一
  runtime 分发不可判别——需 Tier1 literal-head mathop 特化（编译期
  识别 literal mathop 头 + ≥3 参发 REVERSE 形）。
- [ ] **验收 burndown 首测（2026-12-05，176 文件）**：total 21859 /
  passed 12850 (58.8%) / skipped 8115 / failed 894 / **ERR 文件 75**
  （套件中段中止 = 最大乘数）。ERR 因分类（样本）：①`tcl::build-info
  no-deprecate` 等旗标面应返回布尔（rtcl 返回版本串 → `expr {![…]}`
  炸——binary.test 等）；②`testConstraint` 经 `namespace import
  -force ::tcltest::*` 后仍 invalid（导入面缺口——error.test 等）；
  ③套件中段中止（basic 的 DeleteInterpProc、scan 4.60 后——中止点
  待逐一）；④interp 机器面。**failed 894** = 行为缺口主表
  （burndown.txt 逐文件）。
- [~] **objv 战役余量（2026-12-05 首批落地）**：顶层 wrong-args 三
  分歧修复（chan seek 通道查证先于 offset 整数解析、info frame 上限
  先于整数解析、file atime/mtime 上限 name+time）——ua2 电池对齐。
  **拆分形 sweep 设计**（下批；perf-gate 须在无后台任务静默机跑——
  后台 sweep 争抢曾致 +30-60% 假旗）：各 family 分发器的 usage 头规则 =
  调用名 ≠ 族根名（"chan"）→ args[0] 逐字；否则字面（顶层零变化）
  ——chan 37 / namespace 20 / array 7 / info·zlib·binary·encoding
  等位点逐一过；判别式备选 args[0].ends_with("::<sub>")。
- [x] **`::tcl::unsupported` 可见性重构** [FIXED 2026-12-04]：
  getbytecode/disassemble/representation 从 eval.rs unknown 漏斗
  **抽取为注册实体**（`cmd_unsupported_representation` 提取 +
  `cmd_unsupported_bytecode` 入口；漏斗分支保留为遮蔽态回退——注册
  实体先于 unknown 命中，常态不达）——`info commands` 可列（oracle
  同形，gb.tcl 六名全绿）；representation 的 arity 消息改
  wrong_args_with_usage（None-usage 形渲染 "value 1 args" 首钉即偏）。
  loadIcu + icu::* 六面注册（loadIcu = tclIcu.c:1538 逐字 arity 面；
  icu::normalize = rtcl-unicode NFC/detect = 恒 UTF-8 陈述/
  convertto-from = encoding 同源/converters·aliases = encoding
  names·aliases——oracle converters 232 项 = 系统 ICU 绑定非可移植
  面）。探针：unsupported_matrix.tcl（repr 的指针/refcount = 实现
  内部数值非逐字面——只钉形态前缀，probes-known 同调）；
  icu_matrix.tcl（可移植子集）。
- [x] **`::tcl::unsupported::corotype`** [FIXED 2026-12-04，源移植
  tclBasic.c:9662 CoroTypeObjCmd：非协程名 → `can only get coroutine
  type of a coroutine` + TCL LOOKUP COROUTINE；on_stack → "active"；
  挂起 → suspend_cmd 形态 yield/yieldto（注册表键 = 限定名——resume
  同源 resolve_record 规范化）；coro.tcl 九形态 oracle 全对齐]。
- [ ] **`::tcl::unsupported` 仍缺 5**：disassemble（拆分层挂名——
  rtcl 自有指令集文本不兼容已定调）、getbytecode（字节模型已对齐
  214677eb，未挂命令名）、**grapheme**（9.1 = vendored utf8proc：
  tclGrapheme.c 1030 行八子命令 index/length/next/offset/prev/range/
  reverse/split + UAX#29 断算法（GB1-999 + GB9c InCB + GB11 状态机 +
  GB12/13 RI 配对，utf8proc.c:261-343）+ 数据链 stage1table→
  stage2table→properties[boundclass/indic_conjunct_break]（需生成器
  解 utf8proc_data.c 的 properties 结构体表 → Rust 范围表）；
  prev = 安全回扫（IsPossibleContinuation/IsPossiblePrefix 前向重扫，
  tclGrapheme.c:449-470）——rtcl-unicode grapheme_tables 子系统）、
  loadIcu、representation。
- [x] **`package names` 空表** [FIXED 2026-12-04]：oracle 启动即有 6 项
  内建 provide（Tcl 9.1.0、tcl 9.1.0、tcl::tommath 9.1.0、TclOO 1.3.1、
  tcl::oo 1.3.1、tcl::zlib 2.0.1）。修复：package 初始化注入内建
  provide 表（mod.rs Interp::new）+ 同批落地 package require 全语义面
  ——requirement（裸 `V`=精确、`V-Hi` 闭区间、`V-` 开区间、多参数 OR
  备选、conflict 文案 `need 8.6 8.7`/`need exactly V`）、`-exact`、
  `package present`/`package ifneeded`/`package unknown ?script?`、
  $auto_path **递归** pkgIndex 扫描（oracle ::tclPkgUnknown C 链同构，
  depth≤4）+ ifneeded 双查——specs/package.allium PackageRequire* /
  PackagePresent* / PackageForget* 族钉形全部对齐（oracle 逐字节）。
  同批补齐 `package versions`（ifneeded 注册序）/`package prefer`
  （latest|stable，默认 stable）/`package files`（静态核心空表；脚本
  文件追踪归 T-stdlib91 余项）/ensemble 前缀解析与 oracle 错误面
  （`bad option`/`ambiguous option "v": must be files, …, or
  vsatisfies` 逐字节）/ifneeded 不 provide 的
  `attempt to provide package qq 1.5 failed: no version of package qq
  provided` 钉形（packages_ifneeded 改 Vec 保注册序）。
- [x] **`::tcl::Pkg` 名字空间缺失** [FIXED 2026-12-04，tcl91-stdlib
  面]：真实 init.tcl 加载即建（init.tcl:44）；默认构建仍缺——低优，
  归 T10-余项。
- [x] **`source -nopkg`/`-encoding name` 旗标面** [FIXED 2026-12-04]：
  真实库生态依赖（init.tcl 的 `::tcl::Pkg::source` 走 `-nopkg`，
  auto_mkindex 写出的 tclIndex 行是 `-encoding utf-8`）；cmd_source 补
  旗标解析（-encoding 接受后沿用 UTF-8 读取路径，非 UTF-8 编码面
  归 T-stdlib91 余项）。
- [x] **`::tcl::zipfs` 名字空间（16 面）** [FIXED 2026-12-04，随拆分
  族批次]：canonical/exists/info/list/lmkimg/lmkzip/mkimg/mkkey/mkzip/
  mount/mountdata/root/unmount/tcl_library_init/Find/find 全部在册；
  Find 别名与 tcl_library_init（::tcl_library 同源）落地为**拆分层
  专属**（oracle 钉形：顶层 `zipfs Find`/`zipfs tcl_library_init` =
  unknown-or-ambiguous，列表不含二者——split_invocation 判别分表）。
  mkimg 族能力面挂账见拆分族条目残差③。
- [x] **`zipfs find` 真实文件系统行走** [FIXED 2026-12-04，按架构
  红线以脚本承载]：9.1 的 find = **脚本 proc**（tclZipfs.c:6428
  findproc 内嵌串——C ensemble 表 `{"find", NULL}` 无 Rust 对应物
  的资格）——物化为 tcl-stdlib/zipfs_procs.tcl（逐字：glob 两遍
  `-nocomplain *` + `-types hidden *`、try-on-error 层空、先序递归
  跳 . ..、find = lsort 全表），boot 载（load_tcl_library ③b）；
  cmd_zipfs find 臂 = ensemble objv 重写的 arity 面 + 委托
  （`::tcl::zipfs::find {dir}`）。oracle 电池全对齐：arity 形
  （顶层 zipfs find/拆分 ::tcl::zipfs::find 双形）、不存在/文件参
  → 空表、/tmp 全量行走、`info procs ::tcl::zipfs::find` 在册；
  /etc/alternatives 符号链接树全量行走 12324/35 两引擎同数（oracle
  脚本本无环防护——PATH_MAX 兜底，rtcl 语义同源）。
  **连带修复两枚 8.6/9.1 双违例**：①`file tail`/`file dirname` 的
  std::path 归一化（`file tail /a/b/.` 出 "b" 而非 "."；`file
  dirname /a/b/./c` 丢 "/." 尾）→ tclPathPart 逐字段语义（`.`/`..`
  保真、dirname 逐字前缀、裸名 → "."、根自返）——zipfs find 的
  `{. ..}` 守卫即栽在 tail 归一化上（/././. 无限递归 → 深度闸）；
  ②`glob -types` 全层重写（tclFileName.c:1393-1450 参数=**列表** +
  tclUnixFile.c:362-367/490-545 UnixMatchType）：hidden = 首点拒绝
  非点（此前 "hidden".contains('d') 误判成仅目录！）、matchHidden =
  段首点或 hidden 型（逐段）、matchHidden 下 readdir 的 `.`/`..`
  天然在列（rtcl list_dir 无二者——合成）、perm 组 AND/类型字母组
  OR（d/f 经 stat 解链接；l/b/c/p/s 待 HostFs trait 扩展挂账）。
  readdir 原始序（hidden 直列的 . .. 先后）= fs 相关非可移植面。
- [x] **`::tcl::clock` 名字空间（boot C 面 14）** [FIXED 2026-12-04，
  随拆分族批次]：14 名全在册；add/catch/clicks/format/getenv/
  microseconds/milliseconds/monotonic/scan/seconds 经转发器落
  cmd_clock 真实现。残差：5 个 C-helper（ConvertLocalToUTC/
  GetDateFields/GetJulianDayFromEraYearMonthDay/
  GetJulianDayFromEraYearWeekDay + catch 签名）调 virtual tcl9.1
  C 面——签名需 clock.tcl 调用点考古后单独挂名（挂账见拆分族条目
  残差②）。
- [ ] **顶层 proc 形态差 2 项**：①`unknown`——oracle 为 init.tcl 定
  义的脚本 proc（`info procs` 含），rtcl 为内建 stub（eval.rs 内联
  unknown 链）——`info procs` 面不一致；②`throw`——rtcl 为
  stdlib.tcl proc（stdlib.tcl:11），oracle 为 C 内建——同面不一致。
  两项均为可观测清单面（tclns 族），实现形态对调或 proc 影子补齐
  待裁定。
- [ ] **`::tcl::tm` eager vs 惰性**：rtcl 启动即建 `::tcl::tm`
  namespace + 5 proc（stdlib.tcl:192-254，含 rtcl 特有
  `::tcl::tm::path`）；oracle 的 tm.tcl 经 tclIndex 首用才载
  （boot 面 `children ::tcl` 无 tm）——清单面 rtcl-only 项，随
  tcl91-stdlib 真实 tm.tcl 收口或裁定保持 eager（rtcl 无 tclIndex
  扫描时惰性无意义）。
- [ ] **`info procs` 对非规范名隐藏**：rtcl 的 `info procs`（含 glob
  形）沿用 `hidden_commands` 过滤——自有脚本 proc（parray/readFile/
  writeFile/foreachLine/throw/lambda/ensemble 等约 30 名）在册可调
  （`namespace which` 命中）但不可列；oracle 的 `info procs` 列出全
  部脚本 proc（boot 面 auto_*×6/history/tclLog/unknown，惰性面
  parray 等经 tclIndex 载入后可见）。清单面 + 自省面双差——修法：
  `info procs` 对 proc 表不过 hidden 滤网（proc 本就非 tclsh 顶层
  规范集，oracle 语义是「全部脚本 proc」）。

### T-tcl-stdlib vendored 真实标准库为默认（2026-12-04，里程碑 A/B 达成）

> **终态裁定（2026-12-04 用户定调）**：Tcl 的 BSD 许可与本项目兼容
> （两侧均为二条款）——真实标准库**整体 vendored 入仓**
> `crates/rtcl-vm/tcl-stdlib/`（license.terms 随拷 + VERSION 文件，
> 版本是可选变量不进命名），**默认构建直接使用**。命名去版本化：
> feature `tcl-stdlib`（rtcl-vm → rtcl-core → rtcl-cli passthrough，
> 已入 default/rtcl_std）、`load_tcl_library`、env `RTCL_TCL_LIBRARY`
> 覆盖。rtcl 自带 stdlib.tcl 只承担 rtcl-only 扩展（throw/lambda/
> curry/ensemble 等），重叠 proc boot 让位删除；**移植收口后
> stdlib.tcl/stdlib_ext.tcl 应可删，仅留少量兼容垫片脚本弥合
> rtcl↔tcl-stdlib gap**。
> gate：`bash judge/gates/tcl-stdlib.sh`——**pass=21 fail=0
> known=0**（errorinfo-face / tm-eager 双双转正），oracle 逐字节
> 对拍。

- [x] **里程碑 A——真实 init.tcl 引导面**（2026-12-04）：feature 下
  删除 stdlib.tcl 抢注的官方脚本实现 proc（parray/auto_*×6/tclLog/
  ::tcl::CopyDirectory/readFile 族/::tcl::tm 族/::history/::tcl::
  history，保留 throw/lambda/curry 等 rtcl-only），source 真实
  init.tcl（unknown/auto_*/::tcl::Pkg/::tcl::CopyDirectory 落地）+
  history.tcl（boot 载，-f 模式 drop_stdin_history 照常摘除），
  auto_path 补 {tcl_library, 父目录}（oracle InitAutoPath 实测形）。
  word.tcl/parray.tcl/tm.tcl 经 tclIndex auto_load 惰性装载验证通过
  （`tcl_wordBreakAfter`/`parray tcl_platform`/tm UnknownHandler）。
- [x] **里程碑 B——package require tm 包**（2026-12-04）：opt 0.4.10 /
  platform 1.2.0 / msgcat 1.7.1 / http 2.10.2 / tcltest 2.6.0——版本
  号与 oracle 逐字节一致；tcltest.tcl（3612 行）完整加载。
- [x] **随批核心缺陷修复**（默认构建同步受益）：
  ①**vars.rs trace 崩溃**——`trace_set_ensure` 全局分支对「variable
  预链声明未物化/phantom 注记」的 var 直接 `get_mut().expect("host
  ensured")` 必崩（tcltest.tcl 的 `variable $v; trace add variable $v`
  组合即触发，backtrace 钉形 vars.rs:4084）；修 = phantom 注记后
  **无条件** `entry_ensure` 补宿主。
  ②**file ensemble 前缀解析**——oracle ensemble 支持唯一前缀缩写
  （`file isdir` → isdirectory，tcltest.tcl 依赖）；cmd_file 补
  exact-优先 + 唯一前缀解析 + oracle 坏词消息形
  （`unknown or ambiguous subcommand "x": must be …, or writable`）。
  ③**$argv0**——启动种子改调用方二进制路径（oracle 同形；空串使
  `$argv0 eq [info script]` 双空误真 → platform.tcl 的 Demo 块在
  require 时误跑 22 行检测输出）；文件模式 CLI `set_argv0` 覆写为
  脚本路径（Tcl_Main 语义）。
  ④**tcl_platform 面**——engine "rtcl"→"Tcl"、os "linux"→"Linux"
  （uname -s 形）、osVersion 补内核版本（/proc 单读）、threaded 元素
  移除（9.1 boot 无此元素，8.6 有）——`parray tcl_platform` 与 oracle
  逐字节一致；specs/order.probes（8.6 口径）不受 gate 影响，crash-probe
  d21 用 lsort 两侧一致。
- [x] **errorInfo 对齐（2026-12-04 转正）**：库逻辑依赖分析——
  tcltest（失败报告原样打印 `::errorInfo`）/ http（errorInfo 进
  state(error) 透传）为**内容强依赖**，init.tcl unknown 仅存在性
  保存/恢复。缺陷本体：feature boot 期 yield rename 失败的 Err 被
  `let _` 丢弃但 err_info 累积器留残影 → 首个用户错误的
  ::errorInfo 头帧永为残影。修 = rename 走 `catch` 消费（err_info
  归 None，种子逻辑照常重置）；yield 改「存在才 rename」杜绝
  boot 失败路径污染 ::errorCode（26 DIFF 簇根因——EC=NONE 探针全
  翻红）。修后 builtin 错误的 ::errorInfo 与 oracle 逐字节一致。
- [x] **tm-eager 转正（2026-12-04）**：yield 删 procs 之外连
  `::tcl::tm` 空壳一并删（`namespace delete`，oracle boot 面无 tm），
  真实 tm.tcl 惰性重建。
- [x] **`-encoding` 真解码（2026-12-04）**：HostFs 新增
  `read_file_bytes`（原生 = 真字节读；trait 默认经文本面 lossy），
  cmd_source 按命名编码经 `encoding::decode_checked` 转储（未知编码
  `unknown encoding "x"` + 非法序列 ConvError message()/error_code()
  oracle 同形）；iso8859-1 探针与 oracle 行为一致（latin-1 0xE9 →
  café）。zipfs 内嵌树 = 已解码文本，`-encoding` 对其无意义走文本面。
- [x] **`package files` 追踪（2026-12-04）**：归属凭证 = **注册时
  认领**（`package ifneeded` 登记捕捉当时正在 source 的 pkgIndex——
  oracle 跨 require 归属同形）；提交形 [pkgIndex.tcl, 主脚本]（从
  ifneeded 脚本 `[file join $dir NAME]` 抽取）——`package files
  msgcat`/opt 与 oracle 一致（specs interp.allium 钉形）。entries 改
  Vec 保注册序（`package versions` 同批对齐）。
- [x] **核心语言缺口：`::` 前缀数组元素键**（2026-12-04，gen_tm 全
  FAIL 的根因）：`has_ns_sep` 对整名做 `::` 判定——元素下标是不透明
  键（`a(::x::y)` / `auto_index(::tcl::tm::path)` 被误判 ns 限定），
  写读两侧分类不一致 + var_exists 整名守卫切坏 → `info exists
  auto_index(::…)` 恒 0 → 真实 auto_load 对 `::` 键条目全盲（tm 惰性
  装载哑火）。修 = `has_ns_sep` 只看 base（strip_paren）+
  var_exists 守卫同改。修后 tm/word 的 tclIndex 惰性链全通，
  `::tcl::tm::path list` 默认值与 oracle 同构（tcl9/{9.0,9.1,site-tcl}
  布局）。
- [x] **-f 模式 Hist\* 族摘除**（2026-12-04，probe1/tclns 16 vs 7 面）：
  drop_stdin_history 键名单补真实 history.tcl 的 9 proc——oracle 文件
  模式无任何 history 残留。
- [x] **safe interp 面对齐**（2026-12-04，crash-gate d21 s-exec /
  a-unknown-target 根因）：oracle safe slave 连 unknown + auto\_\* 全
  族一并隐藏（`namespace which unknown` 空、`info commands auto_*`
  空）——SAFE_HIDDEN 补 auto_qualify/unknown；hide_command_truly 补
  **双键全摘**（全局 proc 裸名 + ::-名同席，单摘另一键仍派发）；
  make_safe 补 init.tcl:90 语义（boot 后翻 safe 的 slave 不重跑
  init.tcl——`exec` 不可见即设 `auto_noexec 1`）。
- [x] **跨 interp 错误的 ::errorCode 盖章**（2026-12-04）：oracle 的
  `return -options -errorcode` 在 return 解码时即
  Tcl_SetObjErrorCode（不等 catch 消费）——run_words 跨界转移处补
  master 侧盖章（alias 交叉调用 d21 a-unknown-target 钉形：master EC
  = TCL LOOKUP COMMAND，非 auto_load_index 父目录 open 失败的 POSIX
  残影）。
- [ ] **里程碑 C——clock.tcl 脚本层**（stretch）：`::tcl::clock`
  boot C 面 14 命中按名挂载（rtcl clock.rs 原语别名）→ tzdata 读取 →
  clock format/scan/add 往返；依赖面已在（tzdata/ 经 file+source）。
- [x] **zipfs 报告形态对齐（2026-12-04 落地，cmp_globals 收口）**：
  vendored 树 boot 整体 mount 为 `//zipfs:/app/tcl_library`（rtcl 自有
  zipfs 子系统 mount_tree；tzdata/encoding/msgs/tclIndex 数据面一并
  入卷）——`::tcl_library`/`auto_path`/`tcl_lib_path` 报 oracle 同形
  zipfs 面；pkgIndex 递归扫描与 `source` 补 zipfs 感知（挂载清单
  展开 + resolve 直读；pkgIndex 归属凭证与磁盘扫描同构）；pkgconfig
  scriptdir 同源。`tcl_pkgPath` 旧 8.6 种子清退（rtcl 无安装前缀，
  置空——oracle 的第三 auto_path 项为其安装 libdir，环境面）。
- [x] **扩展层独立 + 垫片清零（2026-12-04 用户定调落地）**：
  **stdlib.tcl / stdlib_ext.tcl 删除**——标准面全量移交 vendored 真
  实库（parray/auto_\*×6/tclLog/::tcl::CopyDirectory/readFile 族/
  ::tcl::tm 族/history/::tcl::Pkg 全部来自官方脚本，无让位 dance）；
  rtcl-only 扩展合并为 **`rtcl_ext.tcl`**（throw/lambda/
  lambda.finalizer/curry/function/ensemble/popen/{file copy}/{file
  delete force}/stackdump/errorInfo——36 项裁定保留面的脚本部分），
  挂专属卷 `//zipfs:/app/rtcl_ext`（embed-stdlib 5 文件，标准库卷
  分离）；`{namespace inscope}` 垫片删除（namespace.rs inscope 原生
  覆盖）；`::tcl::dict/mathop/unsupported/mathfunc` 名字空间改由
  **注册面 ensure**（stdlib.tcl namespace eval 退役——tclsh 的 C
  注册即建空间同构，p35/p42/dict_p35/dict_p42/mf_mathop91 五探针
  转绿）。boot 序：真实库 → rtcl_ext 叠加（无重叠）。
- [ ] **余项**：msgs/*.msg 的 msgcat locale 深度面；throw 下沉 Rust
  builtin（可选，现为 ext 层脚本 proc、corpus 逐字节验证）；wasm 的
  vendored 卷内存驻留面（5.9MB blob 已随构建内嵌，运行时懒解压
  待评估）。
- [ ] **里程碑 C——clock.tcl 脚本层**（stretch，收益重估：rtcl 原生
  clock 已与 oracle 逐字节一致，脚本层只补 `::tcl::clock` 名字空间
  形态——`::tcl::clock` boot C 面 14 命中按名挂载（rtcl clock.rs
  原语别名）→ GetDateFields/ConvertLocalToUTC 等日期原语 Rust 端口
  → tzdata 读取；依赖面已在（tzdata/ vendored 随库）。

## 性能优化（剩余杠杆）

### Wasm-JIT 优化清单（2026-12-03，feat/wasm-jit 分支盘点）

> 背景：Wasm-in-Wasm JIT（stub 池 + CostOracle + fn|module|app）已合入
> feat/wasm-jit；`bench_pure_int(10000)` 基线：WASI 直表 10.79×、
> V8 trampoline 8.30×。以下按收益排序。

- [x] **WasmSession 零分配复用（2026-12-03 落地）**：per-binding
  `SessionTemplate`（常量 arena 预驻留 + consts/local_names/fails/sites/
  infos 全表一次构建），每次 Wasm 调用只 memcpy 刷新 arena 前缀（池化
  `ARENA_POOL`，容量复用零堆分配）；`drain_var_cache` 改单遍内联
  （原两次 with + 中间 Vec）。短 proc Wasm 入口成本显著下降。
- [x] **删除 legacy_abi 遗留面（2026-12-03 落地）**：rtcl-wasm
  jit_abi.rs 的手工 session 面（`rtcl_jit_session_begin/end` +
  `jit_import_spec` + `jit_session_bind`，371 行）删除——被
  `rtcl-jit::wasm_abi` 会话栈完全取代；无外部用户，不做兼容保留。
- [x] **浏览器 pkg 恢复零跳直表（2026-12-03 落地）**：
  tools/patch-table-export.mjs（~130 行 section patcher：Export section
  追加 table 0 导出 + LEB 重算），build.sh 在 wasm-bindgen 后自动运行；
  wasm-opt 保留导出已核验。实测 caps=59 含 CAP_DIRECT_TABLE，
  bench 8.30×→10.93×。
- [x] **现代 Wasm 特性指令（2026-12-03 落地）**：wasm32-unknown-unknown /
  wasip1 / wasm64 三目标 `-C target-feature=+bulk-memory,+nontrapping-fptoint,
  +sign-ext,+simd128`（.cargo/config.toml）。
- [x] **build.sh --wasi 补 wasm-opt -Oz（2026-12-03 落地）**：wasi
  3.14MB→2.64MB（-494KB，gzip 982KB）；JS 轨 3.08→2.79MB。
- [x] **预置 .tcl 构建期剥注释（master 线已落地）**：rtcl-vm build.rs
  经 OUT_DIR 剥注释/空白（行号保真）。本清单原登记为跨线重复项，订正。
- [x] **Module 内互调直连——自递归子集（2026-12-03 落地）**：fast 体
  内「站点首词 == 自身裸名」的 DynCall 直接 `call <本单元 wrapper>`；
  同 ByteCode ⇒ 常量池/名字柄/fail 表逐位一致，嵌套 wrapper 协议即
  递归机制；fast_depth ≥ 150 深度闸回落 resolve_proc（宿主递归限制
  给规范错误，防 wasm 栈 trap）。
- [x] **Module 内互调直连——跨成员（2026-12-03 落地）**：bundle 期合并
  全部成员常量/locals/站点/info 为**单一池**（BundleUnified），各成员
  发射经 RemapOff 重映射（名字柄/PushConst 句柄/站点/info 下标，发射
  点重映射），全体成员共享一份 SessionTemplate——名字柄跨成员一致后
  会话单栈解析正确。直连臂：epoch 门 + 深度闸（DIRECT_DEPTH_LIMIT
  =150）+ 静态 argc 门（≠目标 np+1 交宿主分派给 wrong#args）→
  `call <被调 wrapper>`；slot 参数携带调用词句柄 +DIRECT_WORD_BASE(128)
  编码（宿主表槽 0..127 数值域分离），cur_proc ≥128 = 无 interp 帧的
  直连单元 → flush/resync/出口落盘门跳过（嵌套帧槽私有，修掉直连
  落地版嵌套 flush 落最外层帧的潜在错误）。安全门：跨成员要求同源
  （合并站点表切同一 source）+ 同 ns + 双端无 foreach + 调用方无
  EvalScript/namespace·eval·uplevel·interp 站点；RTCL_JIT_NO_CROSS_
  DIRECT=1 关跨边（自边保留，源不一致退遗留编码）。实测 V8：combo/
  sum_sq 跨成员（fastCalls≥1 直连生效）+ 槽写全绿。**残余（方案 C
  主线解决）**：errorInfo 帧行号字节级对拍未做（帧计数已对齐——
  abi_proc_exit_frame 补 (procedure "词") 帧）；自引用 set-值位调用
  `[self [expr …]]` 实况落 eval_script（编译期自引用不可见）→ 经典
  层；abi_set_var/foreach bind/drain 的 trace 回调借用仍单段（罕见
  路径）。
- [x] **module_fast_entry 接线（2026-12-03 落地，770644e/c2d0ea2）**：fast-eligible 捆绑
  成员从解释器 hook 改走 fast 入口。障碍：guest 函数表元素类型
  `(i32)->i32`，fast 分派器 `(i32,i32,i32,i32)->(i64,i32)` 进不了表；
  JS trampoline 也回不了多值。方案（mailbox 模式）：宿主 instantiate
  后把 `module_fast_entry` 写进 guest 导出 `rtcl.funs` 表（PROC_MAIN
  类型匹配）固定槽位，槽位号写线性内存 mailbox（abi::cache 新增
  FAST_MAILBOX 偏移）；guest 直连臂读 mailbox → 非零则
  `call_indirect funs[mailbox]`。前置：wasm_abi 的 proc_exit_frame
  补 (procedure) 帧装饰（当前 no-op，接线前必须补齐 errorInfo 语义）。
  **细化（2026-12-03 第二轮）**：guest 定义不了 PROC_MAIN 签名的
  stub（stable Rust 不支持 wasm 多值返回）也 import 不了表——guest
  侧经**新 import `rtcl_jit_host_invoke_fast(entry, slot, argc, argv)
  -> i64`**（rtcl-wasm inline_js / rtcl-wasi link 块）；JS 侧调
  module_fast_entry（多值**导出**从 JS 返回数组 `[val, rc]`），rc 写
  共享内存 FAST_MAILBOX+4，返回 val（BigInt=i64 import 合法）；guest
  从 mailbox+4 读 rc。缓冲已扩 135,168B（depth≤500，abi.rs
  FAST_MAILBOX = PARAMS+500*STRIDE 落缓冲末字）。前置于 wrapper 深
  度闸（fast_depth≥490 回落）防 PARAMS 越界。
  **新发现阻塞（2026-12-03）**：PARAMS 切片按 fast_depth×128B 增长，
  wasm-host 共享缓冲 128KB 在 depth≈480 处越界（interp 递归上限
  1000）——需扩缓冲（192KB：depth≤990）+ 宿主侧深度上限协同
  （两处 ABI 面改动），或 guest wrapper 加深度闸回落。
- [x] **方案 C：ABI v3 显式帧句柄 + handler-table（2026-12-04 全段落地：
    C1/C2a/C2b/C2b2/C2c/C2c2/C2d 自+跨尾调全绿；bench 17.79×、互递归
    even/odd 9999 层 O(1) 栈双轨；judge 97/0 + workspace 全绿 +
    V8/WASI 套件含回归 case）**
  - [x] **C1 handler-table（2026-12-03 落地）**：全部 ABI 宿主交互
    （33 发射点）由 import 改 `rtcl.funs` 表 call_indirect 直调 guest
    导出——零 JS 跳。EmitConfig.handler_table 门（wasm-in-wasm 轨
    true；native wasmi/wasmtime 驱动与 AOT 产物默认 false 不受影响）。
    **两个 JS 包装器职责搬进 wasm**：(a) refuel 充值——`r != 哨兵(2)`
    → `fuel = REFUEL_CHUNK`（impl 臂用 e.scratch、wrapper 追加尾部
    i64 local 7）；(b) impure 名单（call/foreach_start/foreach_bind/
    eval_script/eval_expr/lappend_var/call_argv/resolve_proc）进场前置
    `caching=0`——JS impure 是 M2 缓存失效承重墙（invalidate_int_caches
    只清 icache 有效位且 fast 臂 no-op），丢失即陈旧值。实测 V8
    bench_pure_int 10.31×→**17.79×**（wasm 档近翻倍）；V8 60/60、
    WASI 19/19。教训记录：绕过 JS 包装层时必须盘点其隐藏职责
    （fuel 充值缺失曾致 0.03× 退化）。
  - [x] **C2 帧表（2026-12-04 落地，C2a 6513d90 直连臂帧协议起步——
    设计按原稿实施完毕）**：现行架构的
  复杂度全部源自**隐式上下文**（会话栈 with_top 栈顶即真相 /
  cur_proc 单寄存器多路复用 / thread_local 借用跨 interp 工作）。C2 主线：
  (a) **wrapper 自持帧**：新增 FRAME_ENTER(slot, entry_id, argc, argv)
      / FRAME_LEAVE 两个 funs 表 handler（复用 C1 通道）——wrapper
      入口/出口调用，**每个 fast 帧（宿主分派 + 直连）都有帧**，栈顶
      帧恒等于执行单元 → 名字/站点/info 按帧自身 ctx 解析。宿主分派
      路径的钩子 marshal 并入 frame_enter（读 interp 形参 → tag →
      PARAMS 切片）；直连路径 frame_enter 从调用方 SCRATCH 读 tagged
      词 → 转挂到被调帧 arena（FRAMES.last() 在 push 前即调用方帧）。
      经典模块由 module_entry 分派器进出帧。compile_and_run_app 的
      钩子 push 同步退役（分派器统一）。
  (b) **帧感知局部变量路由**：帧记录携带 has_interp_frame（宿主分派
      = true，直连 = false）+ 槽区基址 + ctx 的 local_names——get_var/
      set_var/incr_var/lappend_var/sync_var 对**局部名**直接读写帧
      PARAMS 槽（无 interp 帧也语义正确——修掉 v2 的 unwritten-local
      读残余与 foreach 闸）；非局部名走 interp 作用域链。drain_var_
      cache 归帧（frame_leave 时按 ctx 的 l2_consts 清 M2 脏槽）。
  (c) **删除清单**（C2 落地即退役）：BundleUnified/RemapOff/统一池
      remap（每帧自身 ctx 解析后不再需要）、同源/同 ns/foreach/eval
      四道安全门（foreach 由 (b) 覆盖；eval 的 ns 语境见 (d)）、
      DIRECT_WORD_BASE 编码（帧表即出处；cur_proc 恒表槽）、深度
      镜像字（route-down 读帧表长度——interp+fast 统一计数）、
      abi_proc_exit_frame 的词柄解码（帧记录直存调用词；has_interp_
      frame=false 才补帧，宿主帧仍由 call_proc 边界出）。
  (d) **ns 语境**：直连帧无 interp 帧 → eval/unqualified 解析落在
      外层帧 ns。若 rtcl-vm 有轻量 ns scope push API 则 frame_enter/
      leave 按 ctx ns 进出（跨 ns app bundle 直连解锁）；否则保留
      same-ns 门（仅 app 跨 ns 需要）。工作量大头：wasm_abi 帧表 +
      25 handler 帧感知改造 + assemble wrapper 进出 + 分派器 + 钩子
      简化 + jit-host mailbox 协议微调；预计 1-2 个专注会话。
      v2 已落地的会话栈（SESSIONS/WasmSession/ARENA_POOL）就是帧表
      的记录体——C2 是把它从「钩子推」改成「wrapper 推」+ handler
      帧感知，不是推翻。

  - [x] **C2a 落地（2026-12-03，6513d90）**：直连臂帧协议——
    FRAME_ENTER(entry_id, argc, SCRATCH, word_h) 直连臂入帧（三段转
    挂：调用方解值→推帧→被调帧重挂 SCRATCH）；FRAME_RETAIN_LEAVE
    合并式原子退帧（解值→弹帧→pending/exit/遥测向上传播→值转挂调用
    方帧→回收——**RETAIN/LEAVE 两段式会产出悬垂句柄**，堆值直连返回
    实测失败）；abi_proc_exit_frame 按帧记录（has_interp_frame=false
    才补 procedure 帧）；slot_ctx 槽位索引（bind + 内联自动编译双路
    登记——内联漏登记则 ctx MISS 永远回落）。
    **运行时 bug 四连（帧协议验证期抓出，全部已修）**：
    (a) **SessionGuard RAII 弹帧**——frame_enter 里 SessionGuard::
        push 的返回 guard 在函数返回时 drop → !finished → 立即弹回
        刚推的帧，全链帧净空（"no callee frame" 链实证）→ 直连帧
        必须**裸 push**（生命周期归发射端显式管理）；
    (b) RETAIN/LEAVE 两段式悬垂句柄（见上）；
    (c) pending 留在被调帧不传播（错误退化为 generic）→ 合并式内
        向上传播 pending/exit/遥测；
    (d) 内联自动编译 binding 漏 slot_ctx 登记。
    教训：RAII guard 与显式生命周期管理**不可混用**——推栈类 API
    暴露 guard 返回值即埋雷。

  - [x] **C2b wrapper 自持帧（2026-12-04 落地，dd3529c + 5f539ae 重做
    收口——下方 WIP 实测记录即过程账）**：
    1. WORD_MIRROR 邮箱字（FAST_MAILBOX+12）：直连臂 call wrap 前写
       调用词句柄；宿主分派写 0（帧 word=None）。
    2. **帧协议移入 wrapper**（消除 C2a 的入帧/深度次序错位）：
       wrapper 入口（depth++/镜像/闸/参数拷贝之后）调
       FRAME_ENTER(entry_id=编译期常量, argc, SCRATCH, word)——此时
       镜像=本帧深度，slot_base = PARAMS + mirror*STRIDE 精确，帧记
       录新增 slot_base 字段；wrapper 出口（flush 之后、depth-- 之前）
       调 FRAME_RETAIN_LEAVE(val-local)。
    3. 直连臂回归 v2 简形：epoch/深度闸 + 词镜像写 + (cur_proc 转发
       global.get 3, argc, SCRATCH) → call wrap（帧协议不再在臂上）。
    4. 钩子保锚帧：exec 钩子保留 push（slot+has_interp_frame=true，
       外层 wrapper 的 retain_leave 向锚帧传播，钩子照常读 outcome），
       **marshal 删除**（wrapper 的 frame_enter 按 ctx param_names 读
       interp 形参→tag→SCRATCH，等价替代钩子 marshal）。宿主分派
       双帧（锚+wrapper 帧，同 tpl，语义等价，一次 push 代价可接受）。
    5. SessionTemplate 增 fast_slot_names: Vec<String>（槽→名，bind
       时从 unfused+l2 构建）+ WasmSession.slot_base——handler 局部
       路由：get_var/set_var/incr_var/lappend_var/sync_var 对
       has_interp_frame=false 帧的**局部名**直接读写
       slot_base + k*8（k = fast_slot_names 线性扫描，nvars≤16），
       非局部名走 interp 作用域链。修掉 unwritten-local 读残余 +
       foreach 循环变量直连帧写错帧，foreach 闸随即可删。
    6. 经典 module_entry 分派器暂不动（经典嵌套仍钩子推帧）。

  **C2b 首轮实测（2026-12-03，WIP 已回退待重做）**：单递归（lin
  10/100/140）+ 小深度两分支（fib 0-5，25 fastCalls）值全对；但
  **两分支递归性能崩塌**（fib 10 = 27.8s，~157ms/调用，值仍对）。
  已定位并修掉的坑（重做时直接带上）：
  (a) **frame_enter 必须在 wrapper 参数拷贝之前**（次序颠倒会让
      参数拷贝读到陈旧/未转挂 SCRATCH——宿主路径拷到旧值、直连
      路径拷到调用方句柄 → 递归值错乱 → STALE 乒乓指数降级）；
  (b) 内联自动编译 binding 漏 slot_ctx 登记（ctx MISS 永远回落）；
  (c) RETAIN/LEAVE 两段式悬垂句柄（已并入 C2a 合并式）。
  **待查（重做首务）**：157ms/调用不是 Rust 帧开销（应 ~1-2µs），
  怀疑两分支形状的 STALE 乒乓或 SCRATCH 跨分支复用问题——重做后
  首先在 wasi 上对 fib 做逐调用插桩（frame-enter/ret-leave/STALE
  计数 + 每调用耗时），单递归绿后再跑两分支。回退版本 = 6513d90
  （C2a 全绿基线）。

  **C2b/C2b2 已落地重做（2026-12-04，dd3529c + 5f539ae）**：帧协议
  移入 wrapper（入帧在 depth++/镜像后、**参数拷贝之前**；出口在
  flush 后 depth-- 前）+ 钩子 marshal 退役（frame_enter 双模式：直
  连=转挂、宿主=按 ctx 形参名读 interp 帧）+ 直连臂回归简形 + 词镜
  像。首茬 157ms/调用回归根因 = frame_enter 在参数拷贝之后（拷到未
  转挂 SCRATCH → STALE 乒乓指数级联）+ slot_ctx 内联漏登记；重做后
  fib 10 = 1ms（前 27.8s）、fib 20 套件绿、火焰 diff 与 C2a 形状
  一致（无新热点）。全门禁绿（V8 60/WASI 19/test.js 26/crash 52/
  judge 97/workspace 0 FAILED）。

  - [x] **C2b2 帧感知局部路由（5f539ae）**：FrameCtx（tpl +
    fast_slot_names + nparams）+ 帧记录 slot_base（WORD_MIRROR 深度
    镜像精确计算）+ get_var/set_var/sync_var 对直连帧局部名直读写
    帧槽（含掩码置位 + 规范 can't-read NotFound 错误）——宿主帧恒
    interp 原路。未路由（随 C2c）：incr 非立即数慢路、lappend（闸
    已拒）、foreach bind（闸已排除）。

  - [x] **C2d 尾调用优化（2026-12-04 落地，82cc44d；自尾调部分）**：
    尾位置模式匹配（L3 线性化 + 块收尾标记——CallSite 后跨块边界
    直抵 SetResult{src=dst} → ReturnCode(OK/RETURN)，隐式尾返回码
    = OK 非 RETURN 的坑已踩）。实测 tsum 100000 = 6.5ms O(1) 栈。
    - 自尾调：同帧复用——srcs 写当前 slot_base 槽区 + 清局部段 +
      掩码清零 + fuel-1 + `return_call own_impl`（impl 入口按
      fast_depth 重算 slot_base，帧复用自动成立）——纯 wasm ~10 指
      令、零新 handler、O(1) 栈、深度闸天然不需要。~100-150 行。
    - 跨成员尾调：FRAME_TAIL_REPLACE(ctx) handler（栈顶帧原地替换
      tpl/fast_slot_names/word，同槽区不同布局）+ impl 间
      return_call；基 cases 的 RETAIN_LEAVE 只弹一次帧。~200 行。
    - 启用前置：rustc target-feature +tail-call（.cargo/config.toml）
      + Binaryen wasm-opt 尾调用特性确认；V8/Node 22/wasmtime 已支
      持。
    - **oracle 门控**：tclsh 无隐式 TCO（tailcall 是显式命令）——
      深尾递归 tclsh 报递归上限错 vs 我们跑完 = judge 分歧。默认
      RTCL_JIT_TAIL=1 门控（judge 默认档不含），产品侧按需放开。
    落地注记：门控改 \`::rtcl::jit tail on|off\` 运行时开关（wasm 轨
    env 不可达，lib 根 AtomicBool；native 额外认 RTCL_JIT_TAIL 环
    境）。跨成员尾调（FRAME_TAIL_REPLACE）未做——需时按同设计加
    handler；towasm AOT 轨尾调用经 wasm-opt 尾调用特性确认待验。

  - [x] **C2d 跨成员尾调（2026-12-04 落地）**：FRAME_TAIL_REPLACE
    handler（funs 28）——栈顶帧原地替换（新 arena 出池 + tpl/
    fast_slot_names/nparams/词（站点文本首词）原地改写；slot_base
    不变——同深度同槽区），SCRATCH 实参调用方 tag 解值 → 新 arena
    重挂写回；发射端自/跨边判别（ed.entry_id == self_entry_id）：
    自边直写槽区、跨边 SCRATCH 中转 + return_call 被调 impl（= wrap
    -1）。实测互递归 even/odd 9999 层 = O(1) 栈双轨（V8 10ms / WASI
    66ms，interp_calls=0）。落地踩坑三件：export_wasm_abi! 清单声明
    了 frame_leave/frame_tail_replace 但宏体漏生成（funs 27/28 NULL
    ——尾调静默失效成空串返回）；marshal_fast_argv 漏写 WORD_MIRROR
    = -1（宿主分派被 frame_enter 误判直连臂，SCRATCH 残留词形参整
    体错位）；同帧两命令不加换行/分号本就是 Tcl 规范错误（tclsh 同
    拒，前判 "wasi def 失败" 系误报）。towasm AOT 轨尾调用已确认：
    raw/opt 各 1 条 return_call，wasmi 校验通过（tests/opt_check）。
  - [ ] **C2e 值表示共享前缀（返回值路径的真剩余成本）**：火焰图头
    部 = memory_copy/memmove（每调用 arena 前缀 memcpy 池化刷新）。
    改 `Rc<arena前缀>` 共享 + 尾部 Vec 写时分离（value_of 读前缀零
    拷贝，tag_value 写尾部）——每调用 memcpy → 引用计数提升。属既
    有"表示层重构"清单项，火焰图可量化前后。返回链其余环节（imm
    tagging / res_reg 单跳 / [val,rc] 直透 / 掩码门控 flush /
    RETAIN_LEAVE 引用计数）已最优，无进一步动作。

  **火焰图管线已打通（2026-12-03，rust-perf-lint 子模块更新后）**：
  - 工具：tools/rust-perf-lint @ c46a3d3（scripts/flamegraph.sh 三通
    道 + alloc-probe + perf-compare.sh；注意 harness 的 paranoid 检查
    把 -1 误判为不可用——perf 实际可用，手动 perf record 即可）。
  - node/wasm 负载配方：负载脚本 bench/profile/fib-wasm-load.mjs
    （fib 18 链打满时间窗，PROF_MS 环境变量）；node v22 不认
    --wasm-write-code-pages/--perf-prof（bad option），coarse 归因
    直接 `perf record -F 997 --call-graph dwarf -- node 负载.mjs` +
    inferno-collapse-perf 折叠。
  - **C2a 基线发现**（bench/profile/c2a-fib18-*）：fib 18 链持续负载
    的头部占比几乎全是 `v8::internal::wasm::memory_copy_wrapper` +
    memmove（guest bulk-memory = 帧协议 arena 前缀 memcpy + 参数拷
    贝）+ 显著 V8 compiler 帧（TurboFan 活动）。C2b 重做后跑同负载
    **diff 折叠栈**（c2a vs c2b），回归热点直接现形。
  - 重做流程：git stash pop（若保留）或按本节配方重写 → 建负载 →
    perf record → 折叠 → 与 c2a-fib18-collapsed.txt diff。
  (a) **显式帧身份**：guest jit 运行时维护共享内存帧表（frame_h 索引
      → {interp 指针, 单元语境, arena, 槽区, 深度}），wrapper 进出做
      frame_enter/frame_leave，全部 rtcl_jit_* handler 按当前 frame_h
      解析——统一池/RemapOff/四道安全门/flush·resync 运行期门/
      DIRECT_WORD_BASE 编码/深度镜像**整体退役**；跨源跨 ns bundle
      直连解锁；深度 = 帧表长度（route-down 读帧表，天然统一 interp
      + wasm 计数）；errorInfo 帧词由帧记录直出。无 ABI 兼容包袱
      （无外部用户）。
  (b) **handler-table**：25 个 rtcl_jit_* 由 import 改为 funs 表
      call_indirect（宿主 attach 时把 guest 导出注入 funs[0..24]）——
      宿主交互**零 JS 跳**，经典层嵌套分派每层一次 JS 往返的放大消除
      （V8 nested-eval 守卫 ~140 层天花板随之解除）。
  附带：平台递归预算实测（2026-12-03）——V8 wasm-bindgen 轨 wasm 栈
  ≈140 帧（纯 interp lin ≥150 即 "too many nested evaluations"，
  与 JIT 无关的平台上限；rtcl interp 递归上限 1000 在此平台为名义值）
  ——v3 帧表统一计数后，深递归应给 Tcl 规范 "too many nested calls"
  错误而非引擎异常。jit-host.mjs memory.buffer 过期视图嫌疑**证伪**
  （所有访问均重取 #memory.buffer，无缓存视图）。
  **v1 镜像降档的教训（帧表要替掉的机制）**：fast_depth 镜像字必须
  在 wrapper **所有** depth-- 出口回写（主出口/深度闸/fuel 错误/
  flush 错误四处）——漏一处则错误或深递归后镜像滞留高值，exec 钩子
  把后续 RunFast **永久**钉在 interp（lin 160 后 bench 0.79× 实证，
  全出口回写后修复）。环境态同步写/读配平问题在 v3 帧表（结构化
  push/pop）下天然消失。
  前置收口已完成：经典嵌套分派借用冲突（abi_call/eval_script/
  eval_expr/call_argv/resolve_proc 改三段 detached 协议——短借用取
  会话数据 → 释放 → 无借用 eval → 重借用 tag）。
  `--import-memory` + 五函数数值 C ABI（MODULARIZATION §3.1 模式），
  dynmod 分派走共享内存 (ptr,len) 直传免 JS 串中转；涉及侧模块
  工具链重建。
- [ ] **stdlib 构建期 AOT（实测后暂缓，2026-12-04 数据驱动）**：
  release 实测（中位数 30 次口径）：jitsh（stdlib snapshot + wasmi
  引擎全链）5.0ms vs rtcl-cli（纯解释）1.6ms——**全链差值 3.4ms**，
  其中 AOT 可消除部分（guest 发射 + 宿主编译）≈1-2ms，剩余为
  wasmi 引擎 init（AOT 不消除）。wasm 轨同量级（宿主 V8 编译占主
  体）。工程代价：嵌入 manifest 需序列化 fails 表/l2 常量索引/
  features（绑定必需——SessionTemplate/tpl.fails 从运行期 ByteCode
  免 lowering 构建不可行）+ 构建/运行指纹同步（rtcl-wasm build.rs
  需 rtcl-vm/rtcl-jit 为 build-deps 原生跑 emission）。收益/代价比
  不成立，暂缓；若未来启动预算收紧再按上述配方实施。
- [ ] **大项3 侧模块共享线性内存（外部依赖，暂缓）**：spencermod
  改 --import-memory + 五函数数值 C ABI、dynmod 走 (ptr,len) 直传
  免 JS 串中转——**spencermod.wasm 为外部工具链预构建产物**（本仓
  仅存 www/ 预构建二进制 + 装载胶水；HANDOFF §10tredecimus），重
  建需外部 Spencer 工具链 + 共享内存堆基协调（guest allocator 与
  侧模块 heap 同内存不冲突——侧模块需固定偏移或宿主预增长）。
  外部工具链就绪后按 MODULARIZATION §3.1 模式实施。
- [x] **wasm data 段盘点（2026-12-03 完成）**：剥注释实测已省
  38KB（74KB→36KB，master build.rs 生效中），剩余 36KB 为不可约
  代码文本；data[0] 其余为其他静态串（命令帮助/错误文本），无可
  快速精简项。ir.rs Display（L1/L2/L3/BodyKind）cfg 门控已落地
  （源头保证剔除，产物体积不变——wasm-opt 本就 DCE 未引用代码）。
- [ ] **perf-lint AST 存量收编（低，report-mode）**：strict clippy
  rtcl-jit 已 0；vm 425 disallowed_types（Rc<ByteCode> 等核心共享
  模型）+ wasm 宏 2 例为可见存量；按 baseline 棘轮分批收编或
  维持 report。
- [x] **WASI fast 路由排查（2026-12-03 完成，c2d0ea2）**：WASI 侧 binding
  已建（cost: compiled=1 tier=wasm）但 exec 未走 wasm（wasm_calls=0、
  全部 interp；bench 1.04×）。V8 同代码 fast/classic 均正常
  （44/44 + 10.31×）——WASI 特有：bridge_fast_invoke 注册链
  （wasi_abi jit::install → set_fast_invoke）或 invoke_fast 返回
  None（rc=STALE → 静默回落）。排查入口：/tmp/probe-wasi.mjs
  （逐 call stats dump）；预期 wasm_calls 随 RunFast/RunWasm 递增。
  （vm build.rs env::var 已修——vm strict lib lint 现可真正运行，
  其 425 例 report 存量随之可见。）


- [x] **name-keyed 超指令（Round G，本批次提交）**：全局/eval 级循环的
  `CmpVar*Jump*`/`AddVar*`/`LappendVarVar`/`IncrVarPop`/`StoreLocalPop`；
  `ByteCode::unfused()` 桥保 JIT 全绿（`docs/JIT-OPCODE-DELTA.md`）。
  dloop 0.69x、sum_only 0.72x、fe 1.29x（指令数比）。
- [ ] **JIT 原生 lower（可选，JIT 侧）**：接受 A 族并直接 lower，免去
  `unfused()` 展开（清单见 `docs/JIT-OPCODE-DELTA.md` §4）。
- [x] **nanopass 融合（Round F，已提交 3964c97）**：`fuse_slot_pairs` → 
  `fuse_pairs` pass + 融合 op（cmp+jcc ×4、lappend/incr pop 版）——
  build-only 1.29x→0.85x 指令。
- [x] **fe 求和迭代（p 段，Rounds G–K 收尾）**：p 循环 9 op→**2 op**/迭代
  （`SET_SS_ADD` + `FOREACH_NEXT_CLOSE`），foreach_bind 快路径、body-mark
  折叠、融合分支直取布尔——fe 0.96x 指令 / 0.85x wall、build 0.76x。
- [ ] **表示层重构（用户已授权，Tcl byte-2-byte 语义为红线）**——deep-dive 批次：
  0. ~~`VarMap/VarSet/UpvarMap` 键 `Rc<str>`/`Name`~~ —— **Round S 实测
     中性偏负，已回退（见 BASELINE）**：ptr 命中省下的 memcmp 抵不过 hash
     与句柄克隆；键表示层在此架构关闭。剩余三条仍有效：
  1. **`Value` 字符串表示层可共享**：`ValueInner.string` 从 `OnceCell<String>`
     改为可共享句柄（如 `StrRep::Shared(Rc<str>) | Owned(Box<str>)`）+
     `Value::str_handle() -> Option<Rc<str>>`：常量池/派发站点名共享同一句柄，
     命令名/变量名的比较走 **ptr 快路径**（oovars/dloop 画像里 memcmp ~8%
     + hashbrown 探测的字符串比较部分是目标）。注意 `append`/字符串改写走
     COW；JIT 不触 Value 内部（仅 ABI）✓。
  2. **`VarMap/VarSet` 键 `Rc<str>` + ptr-first Eq**（`Borrow<str>` 保 &str
     查询）：link/prelink/OO memo 路径用共享句柄插查，探针 eq 去 memcmp；
     插入时用已有的 memoized `Rc`（而非新 String）。
  3. `call_proc` 帧准备缓存（按 ProcDef 预置 slots/绑定顺序）——fib 画像
     call_proc 12%。
  4. 空循环基线（dispatch + region 簿记）：`bodies` 预留 + unchecked push、
     `VmState` 帧指针缓存（unsafe 面小、收益 ~5-8%）。
- [x] **OO prelink 去税 + 变量语义修正（Rounds Q/R）**：注册一次性、
  `(qualified,ns_part)` 预计算、去冗余 seed、memo 身份补 ns —— oovars
  0.69x→**0.58x** 指令 / 0.96x→0.70x wall；新增 judge 回归
  `oo_instance_vars.tcl`（88/88）。
- [x] **dloop 画像结论（0.68x）**：剩余成本 = 派发式 `incr acc [dict get …]`
  的名字扫描（`split_array_ref`/`redirect_flat`，每次访问 2-3 扫）与 dict
  插入（IndexMap rehash/alloc，摊销固有）——进一步需下表的 VarMap 键表示层。
- [x] **rtcl-vm 边界 unfused()**（Round P）：`execute()` 入口展开融合 op
  （与 JIT 同桥）；canonical 集之外的面（lappend 族）维持其既有显式拒绝。
- [x] **gets 循环 2.6×（T6 遗留，2026-11-26；task/gets-perf 2026-11-29 收）**：
  原归因「每行 Value 装箱/set_var」**证伪**——画像真头是 `line_scan` Auto 分支
  `find_byte(\r)` 逐字节整块重扫（annotate 36/35/24% 三拍，8KB 块 64B 行每行
  重扫整块）+ `utf8_head` 整段验证。修复：行界先行（先扫后验）+ CR 前扫界于
  首 LF + `find_byte` SWAR 化。61 万行 bench（bench/scripts/gets_loop_bench.sh）
  rtcl 755ms → **177ms**，tclsh9.1 同窗 ~190ms → **0.92×（反超）**。每行
  String→Value 装箱/set_var 残差合计 <5%（残差画像已平坦）。
- [ ] **OO 派发 per-call 字符串面（Round O 画像，oovars 0.69x）**：
  1. prelink 索引预计算：链 memo 构建时把 `(slot_idx, key, name)` 预先算好
     （编译体 locals 已知），每调用安装省去 `resolve_var_link` memo 探测 +
     `slot_index_of` 线性扫描（≈5% oovars）。
  2. `ChainEntry` 携带 owner 变量表 `Rc`（9 个构建点），去每调用
     `owner_variables` 的表查找（≈2%）。
  3. 派发站点级 OO memo（`ResolvedCmd` 增 OoMethod 变体 + backfill 探测），
     去 KeyMemo/ChainMemo 的每调用哈希+memcmp（≈4-6%，改动大）。
  4. `head_cache` 的 typed 比较 → 与调用站点共享 `Rc<str>` 身份（需
     `Value` 字符串 rep 可暴露 Rc，或站点级持有）。
- [x] **站点惰性化（Round W，审计后关闭）**：读取点审计 8 处（foreach
  形状门/控制构造行基/namespace 辅助/tree-walk 词读）→ 收益 15-20
  instr/命令 vs 引入 (unit,site) 惰性解析 + 错误路径双模型 → 不做。
  结论见 BASELINE「Round W」。
- [ ] **下一批（按预期收益，Round L+ 候选）**：
  1. `BEGIN_CMD` 的 `word_srcs` 借用化：`cur_cmd_word_srcs` 改 `(*const
     SrcSpan, len)` 新type（site/单元生命周期内有效；save/restore 只拷指针），
     去每命令 rc++/--——p_only 画像里 `op_begin_cmd` 5% + `drop<Rc<Vec<SrcSpan>>>`
     3.7%；预期 fe/fib ~5%。**unsafe，需严肃审 lifetimer**（跨嵌套 eval 的
     saved 引用链：调用者的单元在其 `exec_bytecode` 帧存活期间一直有效）。
  2. fib 调用路径：`call_proc`（画像 11%）——参数绑定零拷贝化、`slot_mode`
     门的检查合并、`ns_of_qualified` 的每调用开销。
  3. 空循环基线 524 vs 337 instr/迭代：dispatch + region 簿记（Vec push/pop）；
     候选 = `bodies` 预留 + unchecked push（unsafe）、`frames.last()` 缓存
     （VmState 帧指针 + generation）——深水区。
  4. 更多语句窗口：`incr x [expr {...}]`、`set x [cmd ...]`（含 dispatch 的
     bracket 结果窗口）、`[SubEnd, DynCall/Call]`。
- [ ] **foreach 路由对齐**（G9f 存档，G24 已落 framed 双模式的一半）：
  全局编译 foreach 已工作（G21 实验 + G24 framed）✅ **已完成的
  部分：全局内联 + framed 错误协议**。剩余：`uplevel`/`namespace eval`
  上下文的 `foreach_lexical` 路由镜像验证（`foreach_inline_shape`
  的 word-srcs 条件）——用 sweep 逐上下文验证。
- [ ] **vars/oo 链接变量 1.7-1.8× → 指针稳定存储**：VarMap newtype
  （封装 insert/remove/clear/retain，自动 generation bump）+
  链接变量的 `*const Value` 指针缓存（traced 变量走原路径）。
  方案存档于 BASELINE G9f 节。预期 vars/oo 收敛至 ~1.2×。
- [ ] **dloop 收尾 1.05×**：cmd_dict 的 IndexMap 查找为固有大头
  （48%）；`get_index_of` 字符串键 → 可尝试 Rc<str> 键 + 指针缓存。
  `bench/scripts/dloop.tcl`。
- [ ] **oo 1.19× 收尾**：[typed, method] 头 Values + args Vec 已池化
  （G25）✅。剩余：`invoke_method`/`exec_chain_entry` 的分层调用
  （3 层函数）可合并；`resolve_object_arg`（String 化）的调用点
  梳理。`bench/scripts/oo_bench2.tcl`。

## 性能候选（评估结论存档，未排期）

> 来自 clippy 归零批次（type_complexity alias 化）途中的性能评估——
> 本轮只记录不实施；bench 显示热点后再入「性能优化」。

- [ ] **`Rc<Vec<ChainEntry>>` 双重间接 → `Rc<[ChainEntry]>`**：切掉一层
  Vec 头部（oo 链 memo 与 `ActiveMethod` 快照共用该形状）。机械小改，
  列为第一个 bench 候选（`bench/scripts/oo_bench2.tcl`）。
- [ ] **嵌套 memo 复合键**（`chain_memo`/`key_memo`，现 `ChainMemo`/
  `KeyMemo`）：双层 `FxMapK<Rc<str>, …>` = 每次查找两次哈希 + 两次
  Rc 间接。候选：单层复合键 `(Rc<str>, Rc<str>)`（(ns, name) 对，一次
  哈希）。**优先级低**——这些是冷路径 memo（miss 才付出），bench 显示
  OO 热点后再做。
- [ ] **offset+len 替代 `Rc<str>`（用户提议，评估为大手术）**：当前
  `Rc<str>` 已通过 refcount 免拷贝（parse_cache 以整段源码为键，word
  级无重复分配）；改 span 模型需动 parser 的 Word 表示与缓存键设计。
  收益点在 wasm 侧（减少分配器往返）。前置条件：bench 显示源码分配
  占比 >5%。

## 语义对齐（与 specs/DIVERGENCES.md 同步，复核 2026-10-07）

- [x] **case 级 4072/4072 严格对齐达成**：全量审计确认 0 项 rtcl 引起
  的语义分歧；gen_namespace-old 的 5 例 FAIL 为 tclsh 独立运行时的
  上下文失败（缺跨 case setup），rtcl 逐字节复现（非 rtcl 缺陷，
  见 DIVERGENCES.md"非分歧"节）
- [ ] 可选：extract.py 补跨 case setup 提取，使 5 例语料自洽
  （tclsh 侧协议变更，谨慎）
- [ ] `interp alias {} name {} target` 创建形式（空解释器占位参数；
  唯一 OPEN 语义分歧，严重度低——DIVERGENCES.md D-1）
- [x] 整数溢出 f64 提升 —— 已改为精确 BigInt 宽化（gen_expr 大数幂
  用例逐字节一致）
- [x] rename 遮蔽过程后旧名解析 —— 复核为两引擎一致（原记录有误）

## 原生 Tk —— 需 nsh/fork 渲染侧升级的任务（2026-11-12）

> rtcl 侧的纯语义差距已随 wish 对照（`specs/tk/run.sh` 八遍：字体
> 度量/几何/事件/selection-虚拟/winfo/子命令面/wm-tkwait/drag-drop）
> 基本清零。以下是需要 nsh fork 渲染器功能升级或平台工作的项——
> rtcl 模型侧已就绪，对照基建（八遍脚本 + tkprobe）可随时回归。

- [x] **`-alpha` 渲染通道**（2026-11-16 收口）：fork 663210d 加
  `DesktopCommand::SetOpacity`（Linux/GTK 窗口 set_opacity 落地；
  Win32 分层窗口 / macOS alphaValue / GPUI 以 no-op+注释标注接线点，
  本环境不可验）+ nsh-testing Screen 记录 opacity；rtcl 885a136 接线
  attributes 钩子 + 读回格式修齐（Tcl double "1.0" 形态）。回归：
  headless `alpha_nsh`（0.0/0.5/1.0 全链路）。wish 侧读回在无合成器
  X11 上中间值异步归 1.0（Tk 8.6.17 实测），不适合精确 diff。
- [x] **字体栈统一**（2026-11-16 收口，量化后小修 8bdbf95）：模型面
  逐字已齐（font measure 139/151/161 vs wish 139/152/161）。~15% 渲
  染偏差定位于 **canvas text**：fill_text 从未设置字体，painter 保持
  `10px sans-serif` 默认（117.5 vs wish 139 = -15.5%）；修复走 item
  `-font`→resolve_font→CSS shorthand（137.5，-1.1%）。label 路径本
  有 4/3 点-像素换算（140 vs 140）；DejaVu/Courier 残差 3-6% 为 Xft
  与 GTK pango hinting 差（方向相反，不追）。RichEditor 的 px/pt 混
  用同修。模型侧零改动，度量遍无涟漪。
- [x] **ttk 主题视觉化**（2026-11-16 小修 fbe82c9 + 残余交分析）：
  截图对比发现脚本中断级缺口——ttk::scale 的 `-value` 被拒（整段脚
  本创建处 abort，后续控件全部不渲染），补 SCALE_OPTIONS + 创建时
  应用；按钮标签居中（Tk 默认）；progressbar 默认水平（option_default
  补 -orient）+ 填充条从固定 px 改轨道份额。**残余（大改，不做）**：
  四主题（default/alt/clam/classic）渲染同一套现代扁平样式——按主题
  选样式表是渲染器侧样式系统重构；combobox 无输入区、disabled 未置
  灰、radio 指示符形状等属该系统内的逐元素打磨。
- [x] **treeview drag/drop DnD 深度**（2026-11-16 收口 3124e16）：
  复验确认渲染面无入口（表头只有 on_press）。交互落地：runtime 抽
  共享写核 + `treeview_resize_column`；表头单元格按住 + 表头移动 =
  实时改列宽（模型 bump → 重渲染跟随）。dnd 对照遍绿（模型面零涟
  漪）；手势本身 headless 无 mouse-move-with-button 原语可模拟，
  live 才可验。简化：Tk 的调宽挂分隔线/表头按下是列移动重排，rtcl
  v1 把调宽挂表头单元格（无分隔线元素与重排面）。
- [ ] **渲染器 wrap 一致性**：渲染折行点已与模型一致（截图验证），
  但渲染行宽比模型窄约 15%（同字体栈问题）；`text_request_pixels`
  已导出，渲染器按其约束 layout。
- [ ] **a11y 深度**（fork：nsh-platform-* access；2026-11-16 评估）：
  现状 = nsh 侧 per-view GtkAccessible 已通（access.rs 角色/标签/
  description/announce），rtcl 桥接面仅 3 处关键标签（Close/
  Increment/Decrement）。可行阶梯：A) 桥接批量补 accessibility_label
  （从 -text/-label 提取，小改高值）；B) Canvas/Chart 逐项语义需 fork
  canvas 暴露 per-item a11y 子树（canvas 是单元素自绘，AT-SPI 无逐项
  节点）——fork API 设计题，大改；C) 菜单键盘导航 + AT-SPI 树验证需
  读屏/accerciser 环境，本环境（Xvfb 无 AT-SPI 总线）不可完整验证。
- [ ] **IME 深度**（fork：nsh 原生 input/RichEditor；2026-11-16 评估，
  建议降级/收口）：Tk 8.6 的 XIM 语义 = 只在 commit 后产生 `<Key>`/
  `%A` 事件，组合中状态不经 Tcl（XFilterEvent 吞掉中间态）；rtcl 的
  组合完成字符已由 nsh 原生 input 承担——即残余的「组合中状态进
  %K/%A」实际**超出** Tk 语义，做齐反而偏离对照基准。preedit 视觉
  由 nsh 原生输入层负责，不经桥接。建议：确认对齐即可，不实现。
- [ ] **MSVC 构建矩阵**（平台）：Windows 目前是
  x86_64-pc-windows-gnu + MSYS2 路线（全绿）；MSVC 工具链未测。
- [ ] **macOS 平台**（硬件）：nsh-platform-macos 存在，未验证；
  Homebrew/部署链待建。

## 基础设施

- [ ] rtcl-core `embedded` no_std 构建修复（G5 起破损，~2200 错误；
  OnceCell/线程本地 freelist 的 no_std 替代是主因）
- [ ] perf 依赖：`kernel.perf_event_paranoid` 每次重启回 4——写入
  sysctl.d 或 CI 环境预设
- [ ] JIT（rtcl-jit）暂停中：内存管理/编译管线设计已定稿（路线 C，
  `docs/JIT-WASM-GC.md`）；任务包已就绪（`TASK-JIT-WASM.md`，重启时
  直接派发给新 agent）；若重启，按新文档 M1'（ABI v2 + Int 快车道）
  执行（见 HANDOFF.md §5/§6；解释器为主要引擎的前提下优先级最低）
- [ ] JIT 侧步数预算：A1 eval 步数预算（`set_max_steps`）只覆盖解释器
  与 vm_exec 回边——JIT 编译的 proc 内纯控制流循环（`while {1} {}`
  编进 wasm 原生循环）绕过全部计步点。**方案已定**：fuel/epoch
  imported mutable globals（`docs/JIT-WASM-GC.md` §3），随 M1' 落地。
- [ ] lazy-string（独立于 JIT 的 wasm 边界优化，可先行，设计见
  `docs/JIT-WASM-GC.md` §6）：`InternalRep::HostStr(u32)` +
  `HostStringBacking` trait（choke point = `value.rs` 的 as_str 物化
  入口）；rtcl-wasm 默认 on。前置：string.allium 加 astral probe 裁决
  `string length` 三方语义。

## perf/interp-arch-opt 评审跟进（2026-10-18，PR #1 合并时记录；wave-2 已修大半）

- [x] **P1 prelink 去 seed 语义回归**——wave-2 已修（master `materialize_frame_links`）：
  ns 删除/OO 销毁清除 `ns::*` 前，把存活帧的 `variable`/`global` 链接值补种进
  frame.locals（零热径成本，快照比 master 安装期 seed 更新）。探针恢复 tclsh
  一致（constructor 预设值在 `namespace delete [self namespace]` 后可读）。
- [x] **P1 OO proc_memo 单槽 × 实例 ns 身份**——wave-2 已修：单槽改
  `(owner vars, 实例 ns, method 名)` 键控、上限 4 的 evict-oldest 多槽，
  多实例交替/renamemethod 不再全量重编译乒乓。
- [x] **P1 consts_code ABA 窗口**——wave-2 已修：身份键从裸指针改持
  `Rc<ByteCode>` 保活（状态池复用期间防地址复用误判）。
- [x] P2 proc_memo 身份缺 method 名——随多槽键控一并修复（renamemethod
  后 arity 文本与 tclsh 逐字节一致，探针钉住）。
- [x] P2 方法帧 `info vars` 不列 variable 链接名——wave-2 已修：链接名在
  目标存在时并入列表（`interp.get_var` 探测，不发 trace）。
- [x] P2 tier1_epoch 名单缺 `lappend`——wave-2 已修：名单补 lappend，
  双侧加 KEEP IN SYNC 锚定注释（vm_exec note_tier1_mutation ↔ compiler
  Tier-1 fold match）；宿主 register/delete_command 也补 bump（原来只
  bump cmd_generation）。探针：shadow lappend 后已编译 proc 正确改走分派。
- [x] P2 融合臂慢路径直调 cmd_incr/cmd_lappend 跳过 `err_code_raised`
  重置——wave-2 已修（5 处补 `err_code_raised = false`，与 dispatch
  builtin 臂同 idiom）；lappend 快路径吞 set_var 错误改 debug_assert。
- [x] P2 varmap.rs 注释错误（"abc" vs "abc\0" 哈希可区分）——已改为如实
  描述（HashMap 等价比较兜底，最坏一次多余探测）。
- [ ] P2 ctor/dtor 未迁移 prelink（双轨 OO variable 链接实现并存；ctor/dtor
  每对象创建仍付拼串+重解析成本）。
- [ ] P2 `oo::objdefine <obj> renamemethod` 对类方法静默成功且不改名
  （tclsh 报 "method old does not exist"）——wave-2 探针发现的预存分歧。
- [ ] P2 PrelinkEntry.registered 一次性注册无 ns 重建重注册路径（触发面
  极窄：对象 ns 被删后按同名重建）。
- [ ] P2 内联折叠 Tier1 命令不计步（直线大编译体 max_steps 低估）——
  设计取舍，文档化即可。

## 已完成（近三轮，供对照）

- [x] G22 槽内存减半（Vec<Value> + UNSET 哨兵）
- [x] G21 槽超指令融合（Add/Cmp 的 slot 变体）
- [x] G20/G19 Fx 哈希（expr_check/namespaces/code/bytecode/OO 表/备忘录）
- [x] G18 arrays_env_only 标志
- [x] G17 LappendVar 内联快速路径
- [x] G16 执行器栈裸 Value 化
- [x] G12+G14 内联整数 Value + 全算术/比较立即数快速路径
- [x] G13 链接键缓存（单次 globals 探测）

## OO 优化第二批（perf/interp-arch-opt-2，2026-10-18）

**已落地**
1. ✅ head_cache 身份比较（`Value::same_allocation`，免 memcmp/`to_string`）— `94957ef`
2. ✅ ChainEntry 预取 owner 变量表 Rc（memo 检查免表探测；`fresh_chain` 门控）— `94957ef`
   → oo2 **0.48x**、oovars **0.57x**；全门禁绿（tests 1256/0、judge 88/88、sweep 0）

**已实验关闭**
6. ❌ while 体尾融合 `[BeginCmdIncr*Pop, Jump]`→单 op：while 微基准 **+1.54%**
   （+12 instr/迭代，热派发面增长吃回）→ 回退留档（`d85033d`，Round Z）。
   注：micro_incr 的 for 体尾是 fall-through（无 Jump），该窗口对它无效。

**已落地（续）**
3. ✅ OO 派发站点级 memo（`OoCallCache`，`04fd3ed`）——身份(typed/method
   `same_allocation`)+ns 指针+`mutation_ctr` 四项验证，命中直达
   `exec_chain_entry`。oo2 **0.43x**、oovars **0.52x**（各 −10.5%/−8.3%）。
   续做实验（`f8c3007`/Round AB）：`my` 复用缓存与免 `format!` 门禁均无正收益
   （单槽被交替方法冲刷，−2.89%/−0.01%）→ 回退；后由 Round AG 的 `my` 双槽
   落地解决（17.466G→11.827G，−32.3%），多槽索引不再需要。

**待做（按序）**
4. ✅ call_proc 帧准备（Round AF/AH/AI）：画像定位后落地「去三连 Rc clone +
   take 守卫 + ns 身份写/池化帧保留」——fib25 507.46M→**493.75M（−2.70%，
   0.85x→0.83x）**、oo2 −1.38%、oovars −1.01%；批次 3（借用合并）实测净负
   已回退（`aa5b3cf` 收口）。剩余的后期配方（原条目保留作参考）：
   `CARGO_TARGET_DIR=/tmp/opencode/rtcl-prof CARGO_PROFILE_RELEASE_STRIP=false     CARGO_PROFILE_RELEASE_DEBUG=1 RUSTFLAGS="-C force-frame-pointers=yes"     cargo build --release -p rtcl-cli` → `setarch $(uname -m) -R perf record     -F 8000 -g ./target/release/rtcl -f bench/scripts/fib25.tcl` →
    `perf script` 导出后 python 自聚合（本机 `perf report` 会超时）。
   已审读 call.rs 的候选（逐项都 <1%，需画像确认可叠加值 ≥2% 的组合）：
   level0 每参 clone+push（~20 instr/调用）、slot_mode 门禁的
   `Rc::clone(code)`+`slots.resize`、`ns_of_qualified`+两次 ns Rc clone、
   帧池收发与 11 项字段 clear、返回值/`call_depth` 管道。
   注意红线：`info level 0` 的语义是「调用时刻的词快照」，level0 惰性化
   不可行（args 切片不驻帧；且调用后无法重建）——除非能证明全局无读者。
5. ✅ 关闭（有证据，2026-10-18）：S1 被 Round AA/AG 缓存提前兑现；S2 经
   成本/收益评估判定不做（每次短串构造加哈希 vs 罕见站点收益；板面不覆盖）；
   S3 原计划不做。判定与理由见 `docs/DESIGN-value-handles.md` 1.5/1.6 节。
   （下方为当时的中间状态记录）：派发名的 identity 命中已在
   对象派发（单槽）与 `my`（双槽，−32.3%）落地；`dispatch_dynamic`
   （`$o $m` 变量名）与字面量同速。**S1（名字构造点显式共享）已被
   上述缓存实现取代**——设计文档已加「实测修订」节。剩余价值集中在
   **S2（短串驻留在 Value 构造点，服务「拼出来的名字」）**：收益不在
   板面，且需先在 micro_add/lappend 上证明数据串无回退；S3 暂不计划。
   结论与证据见 `docs/DESIGN-value-handles.md`。

**其余候选**：`call_proc` 帧准备之外的四板点（fib 0.85x / fe 0.92x / dloop 0.68x /
build 0.72x）已在上一节定界；micro_add 0.89x、micro_lappend 0.72x（已 <1x）。

**perf/wave2 深水区轮（2026-11-16，基线 7f2e0df，收口见 BASELINE「深水区组合拳」节）**：
1. ✅ call_proc 帧池双清（458c80e）：池不变式成文（两 push 站点全清 +
   coro drain 不回池）→ pool-pop 11 项 clear 全删 + first_iter 重绑门控
   ——fib25 **−5.66%**（578.67M→545.97M，0.97x→0.91x）、oo2 −2.26%、
   oovars −1.87%、fe/dloop/build 持平。门禁全绿（tests 1419/0、judge
   88/88、probes 381/34=基线±objquad 抖动）。
2. ❌ 语句窗口 `incr var [script]`：完整实现（4 op+编译器+融合窗）语义
   全绿但**净负**（dloop +107%），判别实验坐实窗口运行时（关编译器分支
   即回基线）；根因未收敛，两次止损回退。reopen 线索：RTCL_DBG 逐写点
   插桩对比新旧每迭代 flush 序。
3. ✅ 关闭：word_srcs 借用化 Round L 已落地（§10.2 条目陈旧）。
4. ✅ 关闭（画像后不动）：micro_base 每迭代仅 2 op；残项 frames.last
   2.06%/Region push 1.58%/is_unset 5.7%（语义必需）——台账 5-8% 估计
   系 Round V 时代数字，结构性项不动作。
5. ⏸ 缓议：vars 指针稳定存储——目标数字已消失（oovars 0.75x/oo2
   0.65x 均 <1.0x），VarMap 全消费面改造（Round S 实测 178 处）性价比
   为负；待 dloop/vars 重新放大再评估。

**本轮后板面**（指令比 rtcl/tclsh）：fib **0.91x**、fe 0.98x、dloop
0.95x、oo2 **0.63x**、oovars **0.74x**、build ~0.72x；micro_base 1.16x、
micro_incr 1.42x（派发地板，见 BASELINE 板点 4 节）。

## 代码审计后续（2026-11-23 轮，specs/CODE-AUDIT-20261123.md）

审计确认 30 余类脚本可触发的崩溃/挂起与 11 类静默错误，逐条清单与
复现见 `specs/CODE-AUDIT-20261123.md`（编号 S/C/P）与
`judge/crash-probes/`（门禁 `judge/crash-gate.sh`，提交前与
judge/sweep 同跑）。下面只列**结构**动作：按类别消除，而不是逐点打补丁。

- [x] **M1 止血**（S1–S10，e513371）：12 个 panic 点——`&str` 按字节切片、Rust
  格式化/时间库的边界、脚本可控尺寸的裸分配。全部是局部修复。
- [x] **M2 栈安全**（S11–S22，c298b77、0725bd2）：唯一的守卫 `call_depth` 只数 proc/内建
  调用。目标形态 = 一个 `StackGuard`：脚本驱动的重入（unknown 处理器、
  ensemble 重分派、alias、trace 回调、嵌套 `[…]` 求值、`eval` 嵌套）汇
  到同一检查点；解析/编译（expr 递归下降、`try_compile_sub`、正则
  parser）各自带深度上限；**数据驱动**的递归（`serialize_list`/
  `serialize_dict`、`drop_last_owner`、JSON 解码/编码、regexp dissect）
  改显式栈迭代——它们没有"报错"的位置，只能不递归。递归上限按目标栈
  校准（wasm 上 650–1000 层即 trap 并毒化实例）。
- [x] **M3 资源治理**（S21、S22、S28，129966d）：`InterpLimits { max_steps,
  max_call_depth, max_value_bytes, max_list_elements }`，wasm 带默认值
  并经 `RtclHandle` 暴露；脚本可控尺寸的分配一律走 `try_reserve` 并
  返回 Tcl 错误（Rust 默认分配失败 = abort，`catch` 拦不住）。
- [x] **M4 静默错误**（C1–C15、C19–C27；两批，同一提交）：其中 C1 是
  结构性的，见下"op 码表"。第二批由第一批的门禁暴露（回归 `oo17`
  + 死探针 `smallface_p24`），顺带修掉 S41（表达式里的 `#` 死循环）。
  - [ ] 余项：C16 ARITH 首帧关键词（**两引擎不一致**，sweep 未覆盖）、
    C17 `lt/le/gt/ge` 运算符（语言层取舍）、C18 `READ/LOOKUP VARNAME`、
    C28 `namespace eval` 内的 `tailcall`；C29 归入 M6。
- [x] **M5 OS 面**（S31–S37）——已完成：exec（S31 死锁、S33、C30）、
  `close` 连接中的 socket 与 `exit` 不等子进程（S32）、文件安全四项
  （S34–S37）。余项另记：C31 `@通道` 重定向、C32 宿主 exec 路径、
  C33 `file attributes`/`~user`/`socket -server`、C34 跨文件系统
  rename、S38 HTTP 超时、S39/S40。原计划：exec 两路并发排空、后台 stderr drain、
  失败路径 kill+wait；`close` 对连接中的 async socket 直接丢弃；
  `file tempfile` 用 `create_new` + 0600；`file delete` 非 `-force`
  只删空目录；`-async` fd 加 `SOCK_CLOEXEC`。
- [x] **M6 能力模型**（S24–S27）——已完成：`_js_dispatch` 按调用它的
  解释器找回调（S24）；子解释器继承宿主的控制台与时钟、步数计数器
  整个家族共用、递归上限不高于父（S25）；`interp` 命令族按 tclsh
  `tclInterp.c` 重做——路径、`create ?-safe?`、`$path` 自身的命令、
  hide/expose/hidden/invokehidden（S26、S27、C29），别名的目标可以是
  父、自身或兄弟解释器，别名环在建立与 rename 时拒绝；安全解释器里
  `hide/expose/invokehidden/marktrusted` 一律拒绝。门禁：探针 d21
  （295 条断言，两引擎）、`crash-wasm.mjs` 52 项。
  - [ ] 余项：S23（栈溢出后实例失效，未修）；`interp limit`、
    `bgerror` 设置、`cancel`、`share`、`transfer` 未建；C32 宿主 exec
    路径；C35–C39（见审计文档；C39 是有效递归深度只有 tclsh 的一半）。
    原计划里的「`exec` 入口检测半途状态并复位」没有对应的缺陷：M5
    重写后的 exec 没有跨调用的持久状态（d19 探针覆盖成功与失败交替）。
- [ ] **M7 性能**（审计文档 P1–P15，一项一个小提交，每项带前后
  数字和一条探针）：
  - [x] P2 `string map`：400KB 从一百秒跑不完到 2.7ms。
  - [x] P4、P14：变量插入日志回收（96MB → 7.8MB）、`info vars` /
    `info commands` 去掉平方项、`array names` 不再逐条查找；顺带修掉
    C40–C43（数组命令的绝对名字、`array statistics`、`info locals`、
    `apply` 的 errorCode）。
  - [x] P8 的调用期部分：模式编译缓存与匹配器池、纯文本模式走搜索、
    长文本先制表前 1024 个字符；顺带修掉 C44–C46（`switch -regexp`
    与 `regexp` 不是一个引擎、`array names -regexp` 逐元素编译、
    `regsub -all {}`）。
  - [x] P15 `string length`/`index`/`range`/`first`/`last`：24KB 的串上
    13–18µs → ≤1µs（探针 d25，209 条断言）。
  - [x] P3 `append`：proc 里 2 万次追加 49ms → 1.5ms（接到变量自己的
    缓冲区上）；`lappend`、`dict set`、`incr` 的快路径同样改成就地改。
    顺带修掉 C48（`unset` 后重建的全局变量在 `info globals` 里的位置）
    和 C50（变量读写出错时的 errorCode）。探针 d26（79 条断言）。
  - [x] 数组读写；P7 编译期；P1/P9 通道缓冲读；P5 `array size`；P15
    剩下的三处（2026-11-26 完成：数组元素读写 ≤2.1x、for5000 编译
    0.28s→0.01s=0.5×、文件 1.38×/TCP 1.17×、`array size` O(1) 反超、
    `string last` miss 反超 0.34x；hit/hit-uni 架构下界待 Value 字符
    长度缓存，见 BASELINE 2026-11-26 节）。**余**：C47 回引预算。
  - [ ] 这一批里对出来的新差异：
    - [x] C49：proc 里执行的 `namespace eval` 体读不到、写不进命名空间
      的变量，反而覆盖 proc 的局部变量（两引擎）。顺带修掉 C52（体里
      用裸名访问全局变量时 trace 不触发、数组子命令不走链）和 C53
      （有条目没值的全局变量不接写，读/`unset` 的 errorCode）。探针
      d27（139 条断言）。
    - [x] proc 里 `info locals` / `info vars` 的顺序（2026-11-26 完成，
      task/t3 @ af0f95d：直列不再降级整帧，四方逐字节一致；连带修正
      链接字面参数的编译局部登记）。
    - [ ] C51：trace 与编译后的命令（`append` 每个值一次写 trace、读
      trace 报错后 `incr`/`lappend` 的行为、`unset` trace 的 errorCode）。
- [ ] **工具化防线**：`judge/crash-gate.sh` 入门禁（已入：原生 118 次
  运行、wasm `judge/crash-wasm.mjs` 52 项带 worker 看门狗）；**排查
  其余探针是否也在两个解释器上共同早退而空转**（`smallface_p24` 是）；`rtcl-vm` 开
  clippy `unwrap_used` / `indexing_slicing` / `arithmetic_side_effects`
  （先按文件棘轮，再全量）；`judge/panic-census.sh` 的计数只许降。

### op 码表（ISA 方向，M4/C1 的结构性解法）

现状：指令是 `Vec<OpCode>`——141 个变体的 Rust 枚举，最宽变体 5 个
操作数，`size_of::<OpCode>() == 16`（`Pop`/`Dup` 也占 16 字节）。
后果有四条，都能在审计里找到对应的缺陷：

1. **操作数裸 `as u16` 收窄**（C1）：常量池/局部表/argc 超过 65535 即
   静默截断；`validate.rs` 在运行期是死代码。
2. **每个 op 前的两次分类 match**（`exec_inner` 的 `begin_cmd_site` 与
   `top_op_class`）：带载荷的枚举无法转成下标，只能靠 match。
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

- 指令流 = `op: u16` + 按 `OpKind` 选宽度的操作数（窄形默认、值放不下
  时发宽形）——宽度选择回到编码器，C1 那类截断由构造消除。
- `top_op_class` / `begin_cmd_site` 变成 `OPS[op].flags` 的位测试；
  `unfused()`、反汇编、JIT lower 读 `lowers_to`；新增融合 = 加一行表
  + 一个执行臂。
- `validate` 改成编译期断言（debug/test 构建必跑）。

**分两步，风险不同**：

- 第一步（小、可先做）：只引入 `Op` + `OPS` 表与 `lowers_to`，指令
  载荷仍留在枚举里，先把分类 match 和 `unfused()` 换成查表。
- 第二步（重写级）：换紧凑指令流。直接性能收益**未测**——已知的是
  派发税约 20ns/op（直接线程化可到 7ns，见 PRODUCTION.md §5），编码
  本身占多少需要先 perf 制导；它的确定性收益在正确性与维护成本，
  以及 JIT/AOT 缓存的线性解码。建议随 JIT 重启一起做，由 judge +
  sweep 两个门禁兜底，不插在安全工作前面。

### 其他结构项

- **`Interp` 分解**：126 个字段；错误帧协议靠约 230 处手工保存/恢复
  的标志位（C3/C4 的来源之一）。先把 `err_*` + `cur_cmd_*` + 词法标志
  收进一个带 RAII 守卫的上下文结构，`top_slots` 的失效也走同一个入口。
- **两套手工失效机制**（`cmd_generation` / `tier1_epoch`）合并为一个
  带原因枚举的 `invalidate()`。
- **数组容器**：`array size/exists/get` 现在按作用域变量总数扫描
  （P5），需要 `base → 元素集合` 的索引。
- **通道层**：同步空壳（P1/P9、S32）——缓冲读取 + `poll` 事件循环，
  exec 统一到已有 `poll` 的 `HostExec` 路径。


## 遗留清欠总账（2026-11-29 盘点，主会话）

**本日已收**：D3 全链（F2 摘钉/F4 诊断位/步骤 6a-6e——树执行器删除、
单引擎达成）；try on-code 前置校验（7 形探针 try_oncode.tcl）；
baseexists（upvar 0 元素链接安装建数组基，Frame 臂 + 存在锚）；
锁中毒定点免疫化 38 处（不迁 parking_lot 决策入 BASELINE）；wasm 链
复验（crash-wasm 52/52，gzip 905KB）；门禁加固（stale-binary 防线、
workspace -j 1）；/tmp tmpfs 清理。

**仍开放的已知项（按类，均为有意识跟踪的待办而非遗忘项）**：

1. **性能挂账**（优化项，需 perf 制导会话，非缺陷；2026-11-30 实测）：
   - ~~gets 循环 2.6×~~ 已修（子代理 A：行界先行扫 + SWAR find_byte
     ——0.897× 反超 tclsh，bench/scripts/gets_loop_bench.sh）。
   - ~~t7 read-50k：rtcl ~17ms vs tclsh ~11ms（1.5–1.7×）~~ 已修
     （数组存储批：读面 0.98× 反超——2026-11-30 数组存储专批）。
   - ~~frame info_locals plain/after 面：rtcl 3–4× tclsh（5.35 vs
     1.31 µs/op）~~ 已修（IncrLocalLocal 融合 + format_int/TLS 哨兵
     微观件：plain/after 3.7×→1.30×，list 0.69× 反超——2026-11-30
     perf 制导批）。**第二轮已修（task/perf2）**：惰性 op_begin_cmd
     + 帧槽 imm 单跳快径 + op_cmp/add 借用直算——plain **0.870×**/
     after 0.880×/whole 0.895× 全反超 oracle（2026-12-01）。
   - ~~t7 数组面余量（read-50k 1.5×、write-new 2.3×、micro-write
     2.6×）＝ VarTable 机械（get_var/land_value/slot_of/top_flush
     剖析合计 ~20%）+ split/format~~ 已修（**数组存储优化批**
     2026-11-30，task/arr-store）：ts unset 槽全局拉回（with_var_slot
     ts 臂——分派循环 incr 每迭代 cmd_incr 全价 → 槽内快径）；顶层
     slot 边界零分配（flush/invalidate 就地迭代 + global_insert_str
     覆写零分配）；LoadVar/StoreVar(+Pop)/IncrVar(+Pop)/ForNextIncr_V
     重分类 Pure（处理器内补边界：`[cmd]` 下标 subst 前 flush 后
     invalidate、限定名写全槽回落）；`$`-only 下标内联替换
     （subst_index_vars_only——cmd_subst 引擎/分派/装配族退役，非
     ASCII 回落全引擎）；StoreVarStk 新 op（tag 144，`set <动态名>`
     双词写免 DynCall 分派）；set_var 元素新建快径（land_element
     直落——base/idx to_string+resolve_loc+bump_stamp 三配退役，stamp
     账本空跳过）；**ns_transient 泄漏修复**（stdlib.tcl 顶层
     `variable auto_execs_arr` 恒等链接常驻——全进程名路径快径守卫
     永久婉拒的毒源）；incr_var_fast 成功后错误的 top_slot_invalidate_
     one 摘除（ts 臂写的是槽格，失效即丢新值——for 永不达界死循环
     根因，潜伏面被拉回激活）。t7 全 10 案例 ins A/B（基线 d4c0513
     逐轮交错中位数）：micro-write 0.395×、write-old 0.467×、
     write-new 0.551×、micro-incr 0.666×、size/exists 0.68×、
     micro-read 0.731×、read-50k 0.722×、micro-append 0.723×——无
     回归；墙钟 read-50k 0.98× 反超、write-new 0.83×、micro-write
     0.73×、write-old 0.65×。judge 96/96 + QUICK/PROBES/REST 全绿。
     余量定性（**勘误 2026-11-30 主会话复核**：原「ins 对 oracle 仍
     5–8.5×」系调用伪影——tclsh 无 `-f` 旗标即退，量到启动+报错；
     修正调用后 ins 已平/反超：固定开销 +3%、read-50k +3.2%/CPU 更
     低、micro-write 0.84×、write-old 0.80×；内存池方向同源 A/B
     jemalloc 中性 ins 1.00×）。真余量 = 大数组构造面（80k array
     get/set 装配 ~2.8× ins，Value/list 机械）+ info_locals plain
     1.30×。~~构造面~~ **已修（task/arr-list 批 2026-11-30 合入）**：
     array_set_batch 批量回填（一次 resolve_loc + 桶/槽预配 + 直落
     子表）、array_get_pairs 子表借用内整列直排（免逐对 format! 平
     键拼接/整表克隆/tcl_order 每桶 Vec）、set_var frame 域元素新建
     快径（arena 臂孪生）、op_concat 诊断门 OnceLock 化（environ
     走查 debug 残留清除，read-50k −5.9%/write-new −17% 外溢向好）、
     tcl_order 平链存储——exists-80k ins 2.68×→**1.32×**（验收线
     ≤1.4×）、write-new 0.90×/read-50k 0.97×/micro-write 0.83× 对
     oracle 平或反超；钉形 arrlist_* ×3 逐字节；合并验收真 rc 全绿
     （主会话 ins 复测 exists-80k 1.316× 相符）。set 面残余余量在
     元素键存储模型（Rc<str> 键分配 vs Tcl objv 零拷贝共享），挂账
     明确。原注：ins 对 oracle 仍 5–8.5×（进程级固定开销 + Value 模型
     + 常规守卫链），基址跨迭代缓存（hash→slot/gen 单条目）未做
     ——量级 ~5%，宁缺毋滥挂账。
   - ~~string last 11.16×~~ 已修（D4 落地 + P15 复测 2.1× 达标）。
1c. **OO 方法分派线性退化（2026-12-01 主会话定谳，新缺陷）**：
   合法多行 define 的 P 类，n 存活对象时方法调用随 n 线性退化
   （n=1000 setv/getv 相位各 ~700ms；n=2500 总 7s；n=5000 >30s
   超时）——oracle 同负载 <1ms/41ms O(1) 分派。规模曲线 O(n^2.5)
   总时长，embed 10k 对象场景不可用。**已修（task/ooperf 批
   2026-12-01 合入）**：两层根因——① `memoised_proc_def` 4 槽
   evict 键含实例 ns（每实例 `::oo::ObjN` 键 >4 即全 miss → 每调
   重装配+重编译）；② `shadowed_tier1_folds_in` 对 commands 全表
   线性扫 × `canonical_builtin_fn` 逐表 find。修法 = memo 身份改
   （方法名，owner-vars Rc）跨实例共享 + variable prelink 按实例
   ns 分表；`canonical_builtin_fn` 惰性合并底表 O(1)；遮蔽扫描叶
   名预筛。相位（n=5000）：new/setv/getv >30s 超时→**89/43/35ms**
   （n=10000 全程 183ms 原不可用）；主会话复测相符（89/43/35）。
   代价：每实例 links 表常驻 ~+380B（n=5000 RSS +17%）。
   勘误：原内存基线「OO 1.02× 持平」系无效基线——当时脚本为空格
   分隔命令的非法 Tcl（两引擎同报 wrong # args，量到错误路径 RSS；
   wasm 面同报=正确语义）。
1b. **内存基线（2026-12-01 δ 落地后复测，RSS KB，rtcl/oracle）**：
   数组 80k **0.56×**（δ 前 0.69×）、500k **0.47×**、列表 160k **0.52×**
   （δ 前 0.93×）、启动 0.98×——箱瘦身 104B→32B 红利全兑现。
   **OO 面 1.43×（rtcl 19.2MB vs oracle 13.4MB @2000 对象，~5.5KB vs
   2.7KB/对象）——升格为最大内存余量面**（含构造 100 allocs/对象 +
   ooperf links 表 +380B/实例；task/ooperf 残余 + PERFARCH #7 合并
   看待：构造惰性化 + links 表瘦身）。**勘误/复测 2026-12-02**：以
   `P new` 生成后调用复测两形——简单形 0.64×（rtcl 8.6MB vs tclsh
   13.4MB），`oo::objdefine method/variable` 覆盖形 0.85×（15.6MB vs
   18.4MB）@2000，**rtcl 均低于 oracle**——旧 1.43× 系特定脚本/churn
   峰值口径，待统一 bench 脚本后重钉；OO 内存暂不列最高余量面。wasm32
   线性内存复测：arr-500k
   99.5→84.1MB（-15.6%）、list-160k 17.0→8.3MB（-51%，δ 红利）；
   数组面大头在 Slot/键表（PERFARCH #3 VarKey/ElemTable 内存侧，
   键槽 Value 化后重定性为元素 Var 死字段 20B/元素，低优先）。
   **2026-12-02 vars perf 五批**（e065772 + 61d28c6 + fe8db90 + c823a09 + 906de8f）：
   ①`top_invalidate` 以数组基集合扫描替代逐槽名哈希（aliased 语义不变，
   -1.5% 退役指令）；②**槽键短键内联**（≤7B 原位驻槽免 32B Value 箱与
   指针追逐，长键/key-adopt 径保持 `Boxed` 零拷贝，adopt 钉形测试在案）；
   ③**元素名路径单次解析**（get_var/set_var 的 `split_array_ref` 与
   `has_ns_sep` 各只做一次并复用，原形逐分支重扫）；④**基槽提示缓存**
   （P2′：2 路轮替，槽代数+键字节复核，命中跳过根表 `slot_of` 哈希；
   1 路在交替双数组面抖动 +1.1%，2 路消除，单数组 -0.67%/交替 -0.45%，
   纯提示复核兜底、重入/覆写安全）；⑤**站点级基槽提示**（P2″：
   执行点位 pc 贯穿 var_read/get_var/set_var，按 pc&7 直接映射私有
   提示格，站点隔离消除交替争用——交替双数组再 -0.53%、单数组持平、
   墙钟无回归）——arr 8万元素循环
   退役指令合计 **1844.6M→1692.4M（-8.25%）**、RSS 18228→14992KB
   （**-18%**）；scalar 指令不变、OO 墙钟不变；`array names/get/
   statistics` 序与 9.1 逐字节同形；OO 2000 对象 RSS +0.8%（长名键不
   内联）。
1bb.（旧基线存档 2026-11-30：启动 0.98×；数组 80k/200k/500k =
   0.69/0.64/0.62×；列表 160k 0.93×；churn 0.93×；往返 1.01×——
   旧 OO 1.02× 行系非法脚本错误路径 RSS，无效已勘误）原表：
   启动 0.98×；数组 80k/200k/500k = 0.69/0.64/0.62×（越大越优）；
   列表 160k 0.93×；OO 10k 对象 1.02×（持平）；往返峰值（数组+对
   列表同驻）1.01×；长跑 churn（30×20k 建取毁）0.93× 无碎裂膨胀
   ——**原生 embed 内存全面 ≤ tclsh**；jemalloc A/B 中性、Value rep
   惰性物化在案。**wasm32 线性内存基线（2026-12-01 已测，pkg=当前
   master 构建，harness 读 InitOutput.memory，fresh 实例/工作负载）**：
   启动 2.5MB（grow=0）；arr-80k grow 21.0MB；arr-500k grow 99.5MB
   （~199B/元素）；list-160k grow 17.0MB（~106B/元素）；往返 80k 峰值
   grow 38.2MB——线性内存无 oracle 对照（绝对配额面）。OO 面待 ooperf
   修后补测（原 OO 行系非法脚本错误路径 RSS，无效已勘误）。
2. **cfg 卫生**：bare `dynmod`（无 rtcl_std，io 关）组合三处未接线
   （host.rs:530 channel 根路径、introspect.rs:136 / proc.rs:1320
   interp_cmd 引用）——不在支持矩阵（五特性门/core 轨均含 io），
   (std,dynmod) 编译过。随 MODULARIZATION 特性矩阵重整一并收。
3. **语义 OPEN（设计差异/功能缺口，DIVERGENCES.md 在案）**：
   ~~ensemble 步双发~~ 已修（ensstep 批合入：oracle 触发矩阵实测钉死
   （原词形/改写形 `::tcl::<族>::<子>` 次序、级联、用户 ensemble 同
   构、direct-trace 三面、-unknown 重试双发），路线 b 分派站点复刻
   +std 族静态表；红线 +0.3~0.5% ≤+1%（主会话 ins A/B 复核）；钉形
   ensstep_* ×3 + traceev_faces 补钉 p5/p14 避用形——D-39 ensemble
   段转 FIXED，残余（承载差异/候选表等）如实归档）、~~字节码分派
   站点 exec-trace 事件缺口~~ 已修（traceev 批合入
   96412c2：被追踪 builtin 入 step 栈 + 同键多帧去重——真缺口两处
   经复核精化，enter/leave 面原已通；trd5 fired 0→996 与 oracle
   每层 3 步同构；ensemble 步双发归档 OPEN，钉形 traceev_* ×4）、
   Concat 词内括号深度 971 vs 999
   （**机制勘误 2026-11-30 主会话定谳**：非「计层多计」——三计数器
   插桩实证 concat 形为**量规先于层数门截停**（gauge-trip call=958
   eval=2），每层持久原生帧链重 ~440B（词求值经 subst 机械 vs
   whole-word 直呼）；oracle 侧同为栈限（999×~8KB≈8MB）。截停点随
   环境尺寸漂移（RTCL_M4_DBG 串长即改栈基址 → d 971/959/956）——
   env 依赖故不可钉形。对齐 = concat 词求值帧减重（subst 路径，
   侵入面大挂账）或纯字面量+括号词折叠为 EvalScript 同形（编译器
   侧，待评估）——**已修（task/frame 批 2026-11-30 合入）**：帧链
   取证（gdb rbp 走查）定位 eval_impl 1552B 巨帧为链上大头，拆
   eval_impl_uncached/eval_impl_recompile/exec_unit_restore +
   dispatch_values_body 拆探针/解析 + call_proc 冷助手四件——
   concat 形驻留链 6528→4208B/层、可达深度 966→**998 与 whole-word
   及 oracle 999 对齐**（whole-word native 3824→2896B）；ins
   A/B info_locals 0.993×、fib 0.995×（零回归）；judge 97/97 +
   workspace 1529/0 + 三门真 rc 全绿。勘误注：whole-word 旧测
   ≈6.3KB/层系 sum 门截停的 budget/d 伪影（native 实为 3824B）、probes 基线
   ~~计时噪声族~~ **定谳纠正 + 已解（task/small-ledger 批
   2026-12-01）**：14 名实为含非 ASCII 输出的确定性探针，原「计时
   敏感」系误诊——根因 = 门脚本 `export LC_ALL=C` 泄漏引擎子进程改
   oracle 系统编码（C 下 latin1 vs rtcl 恒 UTF-8，pbcheck 行 20 逐字
   节实证）——门钉 `LC_ALL=C.utf8` + probes.sh DIFF 复核沉淀，容忍
   正则 21→4（objmech/objsec/objtime/objquad 计时器校准工具族如实
   保留）；基线 74 名三轮（静默/自旋风暴/内存风暴+敌意调用者窗）
   逐字节复现）、~~zlib push 活通道变换~~ 已修（pushchan 批合入：
   TransformChannel 包装 + 引擎缝 + push/pop 六模式，oracle 矩阵
   ~70 形逐字节 pushchan_* ×5；写侧滞留/楔死态/粘滞错误/fconfigure
   checksum 向全钉；红线无变换热径 ins +0.15%≤1%（主会话复测
   read-50k 0.97-1.005×）；已知限制七项 DIVERGENCES 归档）、~~reflected 就绪触发~~ 已修（reflected 批合入：**设计勘误**——
   sockev 预注的轮询注入缝与 oracle 不符，tclIORChan.c 实证 reflected
   就绪由 handler `chan postevent` **主动通告同步派发**（无事件循环
   参与）——落地为纯 interp 内账务（watch_mask + chan_postevent），
   事件泵零改动；oracle 矩阵 watch 协议/postevent 同步派发/错误转储
   推迟/协议面补齐（blocking/truncate/read 溢出/写交付数）/zlib 叠
   加全钉（reflected_* ×4 逐字节）；红线 ins ≤+0.26%；读缓冲模型等
   五项限制如实归档；~~文件/管道面就绪触发~~ 已修（chanres 批合入
   2026-12-02：FileChannel/PipeChannel 接 watch_fds/poll_readiness +
   双 fd 管道按方向挂 POLLIN/POLLOUT；socket 选项族 -error/-keepalive/
   -nodelay + 端口 0 跨族 MAXRETRY 重试环；reflected 读缓冲续读/写
   缓冲时点/zlib push line 喂引擎与 -header comment——钉形 chanres_*
   ×4 逐字节）；~~OO 报错面三面~~ 已修（oofix 批 2026-12-02：
   mixin {} 空名 EC 补 {} 元素、define 槽错误补 while executing 帧、
   new 缺参报错形以类调用词渲染——oofix.tcl 37 形 oracle 逐字节）。
   **残余六项已全修**（oofix2 批 2026-12-02 合入 origin/perf/wave2——
   oo_create 缺参形 + meta 用法谱 / method ?option? 元数谱 + export-flag
   前缀 / private·self 前缀传播 / method 形参定义期校验 / 含空格·空名
   EC list 引号 / 类创建 delegate 计数 +1；`judge/probes/oofix2.tcl`
   逐字节；oo-deep 48 段对 9.1 全 SAME）。**构造器形参语义已修**
   （278344f）：空 body 不定义/清除构造器（info<>、默认接受任意实参），
   非空 body 定义期校验形参——此前误记为「实例化期校验」，勘误见
   DIVERGENCES 2026-12-02 节。`namespace children ::oo` delegate ns
   存在性差异仍维持归档。
   socket -async 完整语义 + ::tcl::zlib 全族已于 2026-11-30 合入
   主线（feature 两批，QUICK/PROBES/REST 全绿）——原「socket -async
   延迟报错、::zlib 压缩实现」两条目关闭。
   **当前维持的设计差异（2026-12-01 主会话逐项实证清理，旧尾单
   陈旧项订正）**：socket 命名（rtcl `sockN` 创建序 vs tclsh 指针名
   `sock646889354370`——指针名不可复现，探针归一化 chan_io_p23 内
   置；维持为设计差异，改即破坏全部通道钉形）。~~encoding system 恒
   utf-8 不随 locale~~（**[已闭 2026-12-01 encsys 批]** locale 推导
   落地——native 随 OS locale、wasm 恒 utf-8；oracle 矩阵实测 +
   judge/encsys-locale.sh 16 窗 SAME + encsys_* 六钉形；残差见
   DIVERGENCES D-29 节追记）。**旧尾单陈旧项订正（均已闭，实证在案）**：lmap 体作用域
   quirk（lmap_scope 钉形 8 形状双端 SAME）、D-2 帧视图 vs 表复活
   （ns_zombie_rebuild 钉形 SAME，ns_zombie_children 修复在案）、
   dict info（tclhash 重放模型对齐，本日隔离复验 SAME）、嵌套 eval
   AST-yield 冻结（D3 单引擎收口后结构性消失，2026-11-29 复核）。
4. **大项**（各自独立批）：T6 遗留 gets 面（子代理批进行中）、JIT
   重启（M3/M2 随 TASK-JIT-WASM）、Interp 分解（126 字段 + RAII 上
   下文）。~~D4 字符长度缓存~~（已落地合并 468742a/369276d——本清单
   原登记为陈旧错账，订正）；~~D5 num-bigint~~（已落地——bignum.rs
   即 num-bigint 0.4 集成，2**64/30! /1<<100/10**25 六面 oracle 逐字
   节实测一致，2026-11-29 复验）；string last 下界随 D4 落地，P15
   基线待复测。
