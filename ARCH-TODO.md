# ARCH-TODO — 架构清欠清单（2026-12-04/05 提交审查）

> 本文是审查产物，不是变更记录。每一条给出：证据（钉在提交 `053820a4` 的
> `文件:行`、oracle 对拍脚本与输出）、为什么是 ad hoc、目标架构、落地步骤、
> 守卫。执行者按 §4「执行顺序」领取；做完一条，在标题后标
> `[已完成 <commit>]`，并在条目末尾追加「实测」小节（跑了哪些门禁、数字多少）。
>
> 注意：`ARCH-TODO.md` 曾经被 `.gitignore` 的 `*.md` 规则忽略，现在已经入库
> （`git check-ignore` 不再命中）。
>
> **2026-12-07 第二轮审查**在文末：「第二轮审查」一节（§R0–R6 + 附录 R-A）。
> 它复核了 §3 各条的处理结果，新立了 N1–N11 共 11 个架构问题和 X1–X15 执行
> 清单。行号基准是 `25c4e85e`。**没做过第二轮的，先读 R1 和 R5。**
>
> **2026-12-09 第三轮收敛**：R-A.4 全部 30 项最小复现与 oracle 逐字节对拍
> **29/30 SAME**（唯一余项 N8 的 pkgIndex 计数 8 vs 7 = vendored 库目录
> 差异，非机制面）；R4.2 全部 5 个崩溃文件清零（`coroutine.test`/`nre.test`/
> `interp.test` 全部 ec=0 正常出汇总，coro-2.4/2.6、nre-X.1、interp-16.0/16.3
> 翻绿）；X9 四模糊器入库 `judge/fuzz/` + `run-fuzz.sh` 并接入 quick-gates
> （`fuzz_complete` 6000 例 5999 SAME，余 1 形 = X3 余量，见下）；约束③
> 性能对比套入库 `judge/gates/bench-compare.sh` 并接入 quick-gates；约束②
> 首批清退落地（`tcl_wordBreak*`/`tcl_*OfWord` 五命令的 Rust 实现
> `commands/words.rs` 删除，tcl-stdlib 下由真实 `word.tcl` 接管，oracle
> 逐字节对拍同形）；N8 的 Rust pkgIndex 扫描器（130 行）删除，`package
> require` 委托 vendored `::tclPkgUnknown`（`eval_global_pkg` =
> TCL_EVAL_GLOBAL 语境）。**X3 余量（1/6000）**：`is_complete` 的区域跳读
> 非左到右 token 化——引号内 `$(` 下标的硬解析错（`" $({}$x)\a`）在
> 未闭合引号报错之前不可达（oracle token 序先报 invalid-character →
> complete=1）。修复需 quote 扫描 token 级左到右化（scan.rs::skip_quoted
> 的 `$` 臂接 skip_var_ref 错误传播），牵动主 parse 面同函数——独立批。
> 详见文末「第三轮收敛实测」节。

## 0. 阅读须知

- **审查范围**：`aae7830a..053820a4`，76 个非合并提交（12-04 31 个、
  12-05 46 个，另有 1 个合并提交 `55679ddc`）。净 diff 978 文件 /
  +111435 −3640，其中 vendored Tcl 9.1 标准库、tzdata、编码表、Unicode 表
  占绝大多数；Rust 语义改动集中在 `crates/rtcl-vm/src/interp/`。
- **行号基准**：所有 `文件:行` 钉在 `053820a4`。审查期间 master 继续前进
  （至少到 `1af5d339`），行号会漂移。看引用用
  `git show 053820a4:<path>`；动手前在当前 tip 上重新 grep 符号名。
- **oracle**：`.refer/tcl910/inst/bin/tclsh9.1`（9.1.0）。参考源码在
  `.refer/tcl910/tcl9.1.0/`（`generic/`、`doc/`、`library/`、`tests/`）。
- **实测二进制**：`target/release/rtcl`（12-05 21:26 构建；构建时树上有其他
  代理的未提交改动）。计时测量时机器 load average ≈ 15，**数字只看量级和
  相对关系**。内存测量读 `/proc/self/statm`。
- **证据等级**：
  - `[代码]` 读码即可证实；
  - `[实测]` oracle/rtcl 对拍或测量有输出（输出原样贴出，`|` 是换行）；
  - `[推断]` 没有直接验证，执行前先证实或证伪。
- **本文没有跑过任何门禁**。条目里的「守卫」是建议口径，不是已获得的结果。
- 本次审查由单代理完成（订阅不支持并发 agent），没有做 wasm 构建测量，
  也没有做窗口前后的二分定位（除个别条目特别注明）。

### 对拍脚本模板

```bash
cd /home/nzinfo/src.note/rtcl
O=./.refer/tcl910/inst/bin/tclsh9.1; R=./target/release/rtcl
run() { echo "--- $1"
  printf 'oracle: '; timeout 10 $O <<< "$2" 2>&1 | head -6 | tr '\n' '|'; echo
  printf 'rtcl:   '; timeout 10 $R -c "$2" 2>&1 | head -6 | tr '\n' '|'; echo; }
run '说明' '脚本'
```

rtcl CLI 不接受脚本参数（`rtcl -f s.tcl a b` 报 usage，见 §3 I8），带参数的
脚本用 `-c "$(sed ... | paste -sd';')"`（注意必须用 `;` 连接，不能用空格）。

## 1. 结论速览

这两天的工作可以分成三类：

1. **正当的源码移植与根因修复**（约六成）：parser 状态机对齐、`file
   tail/dirname`、`glob -types`、`file tempdir`、`close` 半关闭、
   `string is dict`、`corotype/coroprobe/coroinject`、`throw` 内建化、
   grapheme/normalize 表与算法、ZipFS 子系统、`package require` 下界语义、
   `run_stdin` 逐行求值、`throw` 错误载荷。这些应当保留。
2. **为了把官方测试文件/探针“解锁”而加的补丁**（约三成）：它们的共同特征是
   不实现机制，而是在调用名、键名、来源标记上做特判，或者直接返回常量。
   其中四处已被 oracle 当场证伪（§1 表中的 P0 行）。
3. **流程与卫生问题**：门禁引用率骤降、866 文件的标准库切换夹在 parser
   修复的提交里、仓根杂文件入库。

| # | 条目 | 一句话 | 等级 | 优先级 |
|---|---|---|---|---|
| A1 | `info commands` 允许名单 | `TCL_INIT_CMD_ORDER` 是可见性白名单；rtcl 自有扩展可调用但不可枚举；test-support 命令“不可见”的根因 | 实测 | P0（根因） |
| A2 | 三个命令解析器 | `namespace path` 次序错（全局压过 path）；父链走查与 Tcl 不符且与分发器自相矛盾 | 实测 | P0 |
| A3 | split 转发器手抄名册 | 197 个拆分命令的名字在 3 处手抄，可漂移 | 代码 | P1 |
| A4 | `namespace import` 候选集 | 四张表 `keys().cloned()` 拼候选；新表必漏 | 代码 | P1 |
| A5 | 分发器漏斗 | 按名字前缀分派的虚拟命令、`auto_index` 副作用、三种“隐藏” | 代码 | P1 |
| B1 | 迭代序重放 | 存储无序 + 查询时重放哈希表；为还原删除序引入永不压实的事件史 | 实测 | P0（止血）/ P1（结构） |
| C1 | 变量链接六张旁表 | ✓ 链接 Var 化（Var.link 落表）+ 五张旁表物理退役（2026-12-06 ec994bf0，见 §C.变量模型 完成注记） | 实测 | P0 |
| D1 | usage/objv 判别式 | `args[0].ends_with("::<sub>")`、`chan` 的 usage 字符串手术、111 处字面 | 代码 | P1 |
| D2 | `ENS_REWRITE` 线程局部 | `thread_local! RefCell`；`Display` 有副作用；用消息前缀判错型 | 代码 | P0 |
| E1 | `ConvertLocalToUTC` | 无条件返回同一个错误；探针写错键名 | 实测 | P0 |
| E2 | `icu::detect` 等 | 恒返回 `"UTF-8"`；`loadIcu` 空操作；命令在 `loadIcu` 前即可调 | 实测 | P0 |
| E3 | `clock configure` | `-validate` 写进进程级 `static AtomicU8`，无人读 | 实测 | P0 |
| E4 | `assemble` | 逐字抄 9.1 的 170 条指令清单，实现其中 10 条 | 实测 | P1 |
| E5 | 身份/占位面 | `build-info` 指纹、`info loaded` 恒空、`sharedlibextension` 字面 | 实测 | P2 |
| E6 | `chan isbinary` | 恒返回 `"0"`；oracle 对二进制通道返回 1 | 实测 | P0 |
| F1 | 标准库装载链 | 每次 `Interp::new()` 读 844 个文件 / 3.33 MB 并重放 `init.tcl`；启动 4 → 10 ms | 实测 | P0 |
| F2 | 磁盘优先的双数据源 | dev 机读源码目录、wasm 读内嵌 blob；测试物 ≠ 发布物；失败 `panic!` | 代码 | P1 |
| F3 | strict lint 失守 | 新代码用 `Arc`、`thread_local! RefCell` 且无 `#[expect]`；perf-lint 不在门禁里 | 代码 | P1 |
| F4 | vendored 库无完整性门禁 | 现在逐字节一致，但没有脚本守住它 | 实测 | P1 |
| G1 | 五套边界扫描器 | `[...]`/花括号/引号/`${}` 边界规则有五份独立实现；已对拍出 3 处规则分歧（`info complete` 不识注释与词首、`subst` 与 expr 的 `${}` 嵌套） | 实测 | P0（止血） |
| H1 | 门禁引用率 | 76 个提交里 sweep 1 次、crash-gate 1 次、wasm32 0 次 | 实测 | P0 |
| H2 | 验收口径 | 默认构建无 test-support，37% 用例被 skip；49/176 文件 ERR；无回归门 | 实测 | P1 |
| H3 | 提交卫生 | 866 文件夹带、同名重复提交、同一修复出现在 5 个提交、`file5`/`.pyc` 入库、引用的探针未入库、脚本路径写死 | 实测 | P1 |
| H4 | 文档陈旧 | README/Agent.md 写 88/88，提交写 97/0；TODO.md 132 KB | 实测 | P2 |
| I1–I8 | 待核清单 | 没来得及验证的疑点 | 推断 | — |

## 2. 判定口径

用户已经定过两条红线，记在 `TODO.md`「对标迁移」节头（`053820a4:TODO.md:7-50`）：

- **脚本实现的函数不得用 Rust 重写**（2026-12-04）。
- **拷贝 oracle 的输出不算对齐**（pkgconfig bindir 裁定，“拷贝 oracle 路径 =
  adhoc 红线”）。

本文在此基础上再加三条，用来区分“机制”和“补丁”：

1. **特判维度**：机制按结构分派（命名空间、表、类型）；补丁按字符串分派
   （调用名后缀、键名、命令名清单）。看到 `ends_with("::`、`contains(&name)`、
   `matches!(cmd_name, "a" | "b" | "c")` 就是信号。
2. **事实来源个数**：同一事实（某子命令存在、它的 usage、它是否导出）只应
   有一处定义。手抄第二遍就会漂移。
3. **可推广性**：一个实现如果只对钉它的那几个输入正确，就是桩。判别方法很
   简单——换一个同类的输入去问 oracle。

## 3. 条目

### A. 命令模型

#### A1 `info commands` 是白名单，不是枚举 `P0` [已完成 0490190d + 后续批]

> **实测（2026-12-06，用户裁定 = 必须 import）**：28 个 rtcl 专属注册
> 名 + rtcl_ext.tcl 的 10 个 proc 迁 ::rtcl（::rtcl ns 于
> register_builtins 在席 + 全量导出）；tcl::process 反向分歧顺手修；
> lambda/curry 匿名命令固定全局裸键 + ensemble 命令建调用方作用域；
> json 族迁 ::rtcl::json（A1-b）；`hidden_commands` 集退役（宿主
> hide/show API 改走 oracle 的 hidden_cmds——dynmod 包装层迁移）；
> 34 个 ext 测试 #[cfg(feature = "ext")] 门控——**no-ext 组合
> （rtcl_std 减 ext）864/0 首次全绿**；::rtcl ns 枚举可见性 3 探针
> 归档 probes-known（DIVERGENCES 2026-12-06 节）。oo_hidden_ns_cmds
> 随 OO 收敛批（property 的 oracle 家迁移）。TCL_INIT_CMD_ORDER 保
> 留排序职责（B1-a 统一表时退役）。

**结论**。rtcl 的 `info commands` / `info procs` 枚举的不是命令表，而是一份
手写的 101 个名字的清单 `TCL_INIT_CMD_ORDER`，按 tclsh 的注册序排列；凡是在
`::` 顶层、名字不在清单里的命令，一律进 `hidden_commands`，可调用但不可见。

**证据** `[代码]`

- `crates/rtcl-vm/src/interp/registry.rs:913` `const TCL_INIT_CMD_ORDER`；
  `:950-1039` `seed_command_order()`：
  ```rust
  let canonical = |k: &str| Self::TCL_INIT_CMD_ORDER.contains(&k);
  let hideable = |k: &str| -> bool { ... ns == "::" && !canonical(&tail) };
  ...
  if hideable(k) { self.hidden_commands.insert(k.clone()); }
  ```
- `registry.rs:1047-1053` `register_command()`（宿主注册入口）：
  `if !Self::TCL_INIT_CMD_ORDER.contains(&name) { self.hide_command(name); }`
  ——宿主注册的命令默认不可见。
- `crates/rtcl-vm/src/interp/mod.rs:680` `hidden_commands`；`:2217` `hide_command`；
  `:2230` `is_command_hidden`。
- `crates/rtcl-vm/src/interp/commands/misc.rs:995`：
  `if live(key) && !interp.is_command_hidden(key)`。
- 引入于 `f9d3e219`（2026-11-12，“Tcl 哈希表迭代序重放落地”），**不在本窗口**；
  但窗口内的 7ec3ba45 / 431fe17b 撞上了它而没找到根因（见下）。

**实测**

```tcl
puts [info commands lambda]; puts [namespace which lambda]; puts [llength [info commands]]
```
```
rtcl: (空) | ::lambda | 117
```
`lambda`/`curry`/`json` 等 rtcl 自有扩展（`crates/rtcl-vm/src/rtcl_ext.tcl`）
都能调用，`info commands`/`info procs` 都列不出来。`rtcl_ext.tcl` 文件头
（`:1-14`）写明这是有意设计（“对 `info commands` 隐藏、直接调用可用”）。

**它造成的具体问题**

1. **test-support 命令“注册了但不可见”的根因**。`431fe17b` 把
   `CMD_TABLE_TEST_SUPPORT` 放进 `register_builtins`，注释写“register_entry
   维护 command_order = info commands 可列”，提交说明写“可见性仍未解…
   需下钻”。原因就在 `seed_command_order()`：`testbytestring` 是顶层名、不在
   `TCL_INIT_CMD_ORDER` 里，启动时被 `hideable()` 判定为隐藏。`register_entry`
   本身不隐藏，所以只看注册路径看不出来。证据链是读码推出来的 `[代码]`，
   没有用 `--features test-support` 构建实测。
2. **新增的 Tcl 内建默认不可见**。清单是白名单：下周实现一个 9.1 才有的命令，
   如果忘了把名字加进 `TCL_INIT_CMD_ORDER`，它对 `info commands` 就不存在，
   直到某个官方测试失败。
3. **用户脚本的内省会被骗**。`if {[info commands json] eq ""}` 这类探测对
   rtcl 自有扩展恒为真。
4. **第二份隐藏名单**。`5dcc369f` 加了 `oo.oo_hidden_ns_cmds`
   （`commands/oo/model.rs:599`，写入点 `commands/oo/mod.rs:349-350`，过滤点
   `misc.rs:987`），专门隐藏 `::oo::define::property` /
   `::oo::objdefine::property`。加上 Tcl 自己的 `interp hide`（`hidden_cmds`，
   `eval.rs:1673`），现在有三套“隐藏”。
5. **`register_builtins` 里 `CMD_TABLE_TEST_SUPPORT` 注册了两遍**
   （`registry.rs:747-750` 和 `:754-757`），第二次是空操作。这是当时没查到
   根因、再注册一次试试的痕迹。

**目标**

`info commands` 必须是命令表的枚举。rtcl 与 tclsh 的差异要么真实存在于命名
空间布局上（rtcl 扩展放在 `::rtcl::`，`::` 层与 tclsh 完全一致），要么就公开
可见。不允许“存在但不可见”。

**步骤**

1. 先确认 `::rtcl::` 方案可行：`526cdb52` 已经把全局 `debug` 迁到
   `::rtcl::debug` 并留了一个委托 proc。把 `rtcl_ext.tcl` 里的顶层 proc 全部
   定义在 `namespace eval ::rtcl {}` 下，再在 `::` 放委托（委托可见）或要求
   用户 `namespace import ::rtcl::*`。两种选哪种需要用户裁定：
   - 委托可见：`info commands` 比 oracle 多出若干名字，`info commands` 的
     逐字节对拍会红；
   - 必须 import：`::` 面与 oracle 逐字节一致，但老脚本会断。
2. 删掉 `TCL_INIT_CMD_ORDER`、`seed_command_order()`、`hidden_commands`、
   `hide_command`/`show_command`/`is_command_hidden`、`oo_hidden_ns_cmds`。
   这一步依赖 B1（迭代序），因为 `TCL_INIT_CMD_ORDER` 同时承担“按 tclsh 注册
   序排列”的职责。
3. `info commands` 改为：枚举当前命名空间的命令表（B1 的保序容器），按 pattern
   过滤，有 `interp hide` 标记的跳过；带 pattern 时按 Tcl 规则沿 `namespace
   path` 走查。
4. 宿主 `register_command` 不再默认隐藏；需要隐藏的桥接命令由宿主显式调
   `interp hide`（Tcl 语义）。
5. 清掉 `register_builtins` 里重复的 `CMD_TABLE_TEST_SUPPORT` 块（可立即做）。

**守卫**

- `judge/run.sh`、`judge/gates/probes-with-baseline.sh`：`info commands`
  相关钉形（`tclns`、`ic`、`cmds`、`topcmds`、`info2`、`split_family_matrix`）
  必须不新增 DIFF。
- 新增探针：`info commands` 对每个 `CMD_TABLE*` 表里的名字都列得出来
  （可写成一个 Rust 单测：遍历表，断言 `!is_command_hidden`）。
- acceptance：`assemble`/`error`/`grapheme` 三个文件的约束翻转情况。

#### A2 三个命令解析器，四张表 `P0` [止血已完成 a2e1156b]

> **实测（2026-12-05）**：path 臂归位 + 父链删除 + import 文案（a2e1156b）——judge 97/0、sweep 0、perf-gate 10/10、`cmd_lookup_order_matrix.tcl` 六段双引擎逐字节一致入库。结构项（§5 统一命令表）未动。

**结论**。同一个“把命令名解析成实现”的问题有三份实现，各自手拼回退链，在
`procs` / `commands` / `ensembles` / `import_aliases` 四张字符串键的表上用不同
拼写（裸名、`::` 前缀、限定名、冒号串归一）反复探测。三份实现互不一致，也与
Tcl 的规则不一致。

**证据** `[代码]`

| 解析器 | 位置 | 用途 |
|---|---|---|
| `dispatch_values_resolve` | `interp/eval.rs:1253-1700` | 实际分发（十几段 `or_else`） |
| `lookup_command_key` | `interp/commands/namespace.rs:3118-3185` | `namespace origin/which`、导入别名 |
| `resolve_command_key` | `interp/commands/proc.rs:1563` | `rename`；注释自述"mirroring dispatch's fallback chain" |
| `find_ensemble_key` | `interp/commands/namespace.rs:1949` | ensemble |

窗口内因“某处忘了查某张表”而修的 bug：

- `dd6969dc`：`resolve_command_key` 漏 `import_aliases`（`rename` 对导入命令失效）。
- `526cdb52` / `61e24b0f`：`namespace import` 候选集漏 `commands` 表。
- `697ad11a` ⑥：`find_ensemble_key/lookup_command_key` 漏 `namespace path`。
- `eb034cb3`：`lookup_command_key` 缺“父链走查”。

`namespace path` 在 `8f5701f9` 之前是 stub，这次“真实现”是在分发链里加了
两段 `or_else`（`eval.rs:1378-1394` proc 臂、`:1465-1483` 内建臂），外加
`ns_command_path: HashMap<String, Vec<String>>`（`mod.rs:966`）。

**实测一：`namespace path` 的次序错了** `[实测]`

```tcl
namespace eval ::z { proc p {} {return Z} }; proc p {} {return G}
namespace eval a { namespace path ::z; puts [catch {p} m]; puts $m }
```
```
oracle: 0|Z|
rtcl:   0|G|
```
把 `p` 的调用放进 proc 体里结果相同（`proc q {} { return [p] }` → oracle `Z`，
rtcl `G`）。Tcl 的规则（`.refer/tcl910/tcl9.1.0/doc/namespace.n` "NAME
RESOLUTION" 节，第 503-507 行）：当前命名空间 → `namespace path` 上的各命名
空间 → 全局。rtcl 在当前命名空间未命中后先查全局裸键，path 排在最后。

**实测二：父链走查不是 Tcl 的规则，而且与分发器矛盾** `[实测]`

```tcl
namespace eval a { proc p {} {return A} }
namespace eval a::b { puts [catch {p} m]; puts $m
                      puts [catch {namespace origin p} m2]; puts $m2 }
```
```
oracle: 1|invalid command name "p"|1|invalid command name "p"|
rtcl:   1|invalid command name "p"|0|::a::p|
```
Tcl 不沿父命名空间找命令（"The default command resolution path is always
empty"，`namespace.n:277`）。rtcl 的分发器也不走父链，但 `namespace origin`
走，于是内省说命令存在、调用说不存在。`namespace path` 在 `lookup_command_key`
里也排在父链之后（`namespace.rs:3164-3179`），次序同样不对。

**实测三：import 错误文案** `[实测]`

```tcl
namespace eval ::z { proc p {} {return Z} }
namespace eval a { namespace path ::z; catch {namespace import p} m; puts $m }
```
```
oracle: no namespace specified in import pattern "p"
rtcl:   import pattern "p" tries to import from namespace "a" into itself
```

**试错痕迹**。`526cdb52`（11:58）把 exports 检查改成“非通配 tail 不查
exports”，理由写“oracle 同形”；`61e24b0f`（12:51）改回无条件，理由写
“首版…曾使非导出命令可导入——test_import_errors 首钉即偏”。

**目标**。一个命名空间一张命令表，一个解析器。见 §5「统一命令表」。

**止血步骤**（不动架构，先修正确性）

1. `eval.rs` 两个 path 臂移到“全局裸键”臂之前（proc 臂：`self.procs.get(cmd_name)`
   之前；内建臂：`self.commands.get(cmd_name)` 之前）。
2. `lookup_command_key` 删掉父链循环（`namespace.rs:3135-3162`），保留
   “当前 ns → path → 全局”，次序与上一条一致。注意 `eb034cb3` 的动机
   （error.test：`::tcl::test::error` 里看不到全局导入的 `testConstraint`）
   应该由“全局回退”满足，而不是父链；改完跑 error.test 确认。
3. `lookup_command_key` 里 path 臂移到全局回退之前。

**守卫**

- 上面的三段对拍脚本写成 `judge/probes/cmd_lookup_order_matrix.tcl`，进
  `judge/probes.sh`。
- `mathop.test`（靠 `namespace path ::tcl::mathop`）、`error.test`、
  `namespace.test`。
- perf-gate：`eb034cb3` 记录过“走查前置曾致内建分发 +560%”，调整臂序后
  必须重跑 `tools/perf-gate.sh`。把 path 臂前置时加 `ns_command_path.is_empty()`
   短路（已有），保证不用 path 的脚本零额外成本。

#### A3 split 转发器与手抄名册 `P1`

**结论**。`48b16487` 为 197 个 `::tcl::<family>::<sub>` 拆分命令注册了一个通用
转发器 `cmd_ns_split_forward`，方向是对的（oracle 的拆分命令确实是独立注册）。
问题在“哪些子命令存在”这件事被手抄了三遍。

**证据** `[代码]`

- 转发器 `registry.rs:450-499`：`match fam { "array" => array::cmd_array(...) ... }`
  ——族名到入口函数的映射手写一份。
- 名册 `registry.rs:543-569`（无门槛族）和 `:609-662`（feature 门槛族）：
  每族一个子命令字面量数组。转发器每次调用都用
  `NS_SPLIT_FWD_SUBS.iter().chain(...).any(|(f, subs)| ...)` 线性扫一遍名册
  来判断子命令是否在册（`:461-464`），然后才转给真正的 ensemble 实现，后者
  再解析一次子命令。
- 命名空间 `mod.rs:804-847`：`ensure_ns_path("::tcl::file")` 等调用手写，
  顺序是“逆搜 oracle 枚举序”钉出来的（注释 `:797-803`）。新增一族要记得
  同时改三处。
- 导出模式 `registry.rs:818-823`（`::tcl::mathop` 导 `*`、`::tcl::mathfunc`
  导 `MATHFUNC_EXPORTS` 71 个名字，`:532-541` 手抄）、`:833-835`
  （`::tcl::unsupported` 导 `*`）。

子命令本体在各自实现里还有第四份清单（例如 `string_subcmd_usage`，
`commands/string_cmds.rs:375-401`；`CHAN_SUBCOMMANDS`，`commands/chan_io.rs:1222`）。

**目标**。每个 ensemble 定义一张表 `SubCmdSpec { name, min, max, usage, impl }`，
放在实现旁边。拆分命令注册、`-unknown` 文案里的 must-be 列表、usage 渲染、
`namespace export` 名单都从这张表派生。

**步骤**

1. 给每个 ensemble 写一个 `const SUBCMDS: &[SubCmdSpec]`（先做 string/file/
   chan/array/namespace/info 这五个被 sweep 过的）。
2. 用宏从 `SUBCMDS` 生成 `CMD_TABLE_NS_SPLIT_*`，删掉 `ns_split_parts!` 里
   手写的子命令数组。
3. 加一个单测：对每个 family，断言“名册 == `cmd_<fam>` 实际接受的子命令”
   （用 `-unknown` 错误的 must-be 列表，或者逐个调用到 wrong-args）。
4. `ensure_ns_path` 改为注册拆分命令时自动执行（按注册顺序，不手写）。

**守卫**：`judge/probes/split_family_matrix.tcl`、`mf_split91.tcl`、
`namespace children ::tcl` 枚举序探针（B1 落地前这个序仍然钉着）。

#### A4 `namespace import` 的候选集 `P1`

`namespace.rs:1359-1385`（`ns_import`）：每次调用都把四张表的全部键克隆成
`Vec<String>`（`interp.procs.keys().cloned().collect()` ×4），再用 glob 过滤。
表有几张、候选集就得改几处——这正是 `526cdb52` 修的那个 bug。随 §5 统一
命令表后这里自然变成“遍历一张表”。在那之前至少改成借用迭代
（`keys().filter(...)`，不收集）。

#### A5 分发器里的按名特判 `P1`

**证据** `[代码]`，`interp/eval.rs`：

- `:1270-1272`：`matches!(cmd_name, "my" | "myclass" | "self" | "next" |
  "nextto" | "classvariable")` ——OO helper 的名字硬编码在分发器里。
- `:1443-1453` `define_word_gate`：`::oo::define::<word>` 前缀拼接特判。
- `:1567-1579`：`::tcl::mathfunc::<name>` 前缀 → 直接调 `call_math_func`
  （“Expr functions double as commands”）。数学函数命令不是注册的。
- `:1584-1608`：`::tcl::unsupported::representation` / `disassemble` /
  `getbytecode` 按前缀匹配。`5b56b989` 已经把三者注册成实体，但
  representation 的漏斗分支被保留为“遮蔽态回退”（注释 `:1589-1592`），
  同一命令两条路径。
- `:1665-1668`：
  ```rust
  if !self.global_has("auto_index") {
      self.global_insert("auto_index".to_string(), Value::empty());
      self.global_mark_array("auto_index", None);
  }
  ```
  分发器在每次“命令未找到”时替 init.tcl 创建 `auto_index` 数组。注释说这是
  在模拟 init.tcl 的 `auto_load` 的副作用。现在跑的是真实的 `init.tcl`，
  这个副作用应该由脚本自己产生；引擎里这一份是旧标准库时代的遗留。
  `[推断]` 删掉后 judge 的 T6/oo_ai7 钉形是否会红需要实测。

**目标**。分发器的未命中分支只做两件事：调 `namespace unknown` handler；调
`::unknown`。其余都是命令表里的条目。

### B. 迭代序

#### B1 存储无序、查询时重放 `P0（止血）` / `P1（结构）` [止血已完成 54c91a8c]

> **实测（2026-12-05）**：oo_ns_events 事件史 → TclTableOwned 增量表（insert_find 保位/原位摘链/槽位回收）；`namespace delete ::oo::tmp` 残留 children 的 oracle 证伪修掉（删除钩子补齐）；churn 门 `judge/gates/bench/oo-churn.sh`——80k churn +16MB → **+7MB**（oracle +0MB；残余 ~90B/对象 = interner/creation_order，结构项 B1-a 目标）。ns delete 序列双引擎逐字节一致。耗时线（6.1s vs 0.8s）未动。

**结论**。rtcl 的实际存储是 FxHash 哈希表，无序。为了复现 tclsh 的迭代序
（`info commands`、`info vars`、`array names`、`chan names`、
`namespace children`、`dict info`、`info class methods`），每次查询都把活键
按插入序喂给一个模拟的 Tcl 哈希表重放一遍。要把删除也还原对，就得记住全部
历史。

**证据** `[代码]`

- `crates/rtcl-vm/src/interp/tclhash.rs`（全文 297 行）：`tcl_hash`
  （乘 9 加字节，与 9.1 的 `TclHashStringKey` 一致）、`TclTable`（头插、
  `count >= rebuildSize` 时桶数 ×4 重建、桶 0..N 链头到尾迭代）、
  `tcl_order()`（活键重放）、`tcl_order_events()`（插入/删除事件史重放）。
  文件头注释写的是"tclsh 8.6"，oracle 已是 9.1。
- 调用点：`commands/misc.rs` ×5、`interp/vars.rs` ×4、`commands/oo/info.rs`
  ×2、`commands/namespace.rs` ×2、`commands/dict.rs`、`commands/chan_io.rs`、
  `commands/array.rs` 各 ×1。
- 插入序日志：`Interp::command_order: Vec<String>`（`mod.rs:666`）、
  `Interp::ns_order: Vec<String>`（`mod.rs:676`）。
- **事件史** `OoState::oo_ns_events: Vec<(bool, String)>`
  （`commands/oo/model.rs:614`，`80dec0b4` 引入）：只 `push`，没有任何压实或
  裁剪路径（写入点 `model.rs:696-711`；另有两个漏斗 `mod.rs:2254`、
  `:2288`）。消费点 `namespace.rs:1041-1062` 每次 `namespace children ::oo`
  把整段历史拷成 `Vec<(bool, &str)>` 再重放。
- `TCL_INIT_CMD_ORDER` 还承担“按 tclsh 注册序先排 canonical 名”的职责
  （`registry.rs:994-1003`）。
- **字段注释自陈被这条红线卡住**（`mod.rs:1036-1070`）：
  “D1 步骤 5 决策：保留（解改名/前置重写层，非 per-Var 态——别名名可无表
  条目；收编需物化别名 Var 并动列举序红线）”。变量模型收不干净的直接原因
  就是迭代序模拟（见 C1）。
- `5dcc369f`：“命令注册序 = tclOODefineCmds.c defineCmds[] C 表序（模拟哈希
  重放出 oracle 清单）”、“info class methods 自有清单排序退役 → tcl_order
  重放”。

**实测** `[实测]`（load ≈ 15，单次）

对象 churn（`[C new]` → 调一个空方法 → `destroy`），脚本见附录 `churn.tcl`：

| 二进制 | n=80000 RSS 增量 | 耗时 |
|---|---|---|
| oracle tclsh9.1 | +0 MB | 0.12 s |
| 12-01 构建（8.6 时代） | +6 MB | 0.80 s |
| 12-04 14:44 构建（`eb75230c`，早于 `80dec0b4`） | +6 MB | 6.8 s |
| 现在 | +16 MB | 5.7 s |

每个对象生命周期留下约 200 字节簿记，其中约 130 字节是 `80dec0b4` 之后新增
的（对应 `oo_ns_events` 的两条 `(bool, String)`）。10 万个对象约 20 MB，
长期运行的嵌入场景（事件循环里每个事件建一个对象）会线性增长。耗时从
12-01 的 0.8 s 涨到 12-04 14:44 的 6.8 s，这发生在 `80dec0b4` 之前，具体
是哪个提交没有二分 `[推断]`。

**止血**（可以先做）

1. `oo_ns_events` 有界化。两个方案任选：
   - 压实：死条目占比超过一半时，把日志折叠成“当前活键按现有重放序插入”
     的一条新历史。折叠后的重放结果与折叠前逐位相同（活键的链序只取决于
       它们相对彼此的插入次序和当时的里程碑），这一点需要用现有 `dd1`
       快照钉形验证；
   - 或者把模拟表改成增量维护：插入/删除时直接在 `TclTable` 上操作，不再
     存事件。这其实就是下面的结构方案。
2. TODO.md 里已记的挂账（“`namespace delete` 命名子路径尚无 delete 事件
   钩子”）补上。
3. 加一个 churn 回归门：80k 次对象 churn 的 RSS 增量记入基线（perf 工具箱里
   已有 `alloc-probe`）。

**结构**。两条路，需要先量一下再选：

> **决策（1.1，2026-12-06）：B1-a**。测量：judge 语料裸迭代输出仅 2 处（dict keys ×2）、探针 8 文件；B1-b = 清零逐字节对齐主张（语料期望由 oracle 运行期生成），否决。落点 = §5 统一命令表（见 HANDOFF 1.1 节）。

- **B1-a 保序容器**。让统一命令表 / 变量表 / 子命名空间表本身就是
  Tcl 力学有序的哈希表（`tclhash.rs` 里的 `TclTable` 已经是它的模拟，改成
  真存储即可），或者保留 FxHash 表做查找、另维护一条增量更新的序链。然后
  删掉 `tcl_order*`、`command_order`、`ns_order`、`oo_ns_events`、
  `TCL_INIT_CMD_ORDER`。内存有界，每次操作 O(1) 摊销。
- **B1-b 放弃逐字节序**。把迭代序声明为不保证，依赖未排序输出的测试在
  期望侧排序。代价是 judge 语料里凡是没 `lsort` 就比较 `info commands` /
  `array names` 的用例都会红。先数一下有多少条再决定。

**守卫**：`tclhash.rs` 的单测 `matches_tclsh_array_names_order`、
`dict_info_buckets_match_tclsh`；judge 的 `oo4`、`tclns` 探针；probes 里的
迭代序钉形。

### C. 变量模型

#### C1 六张旁表模拟 Var 链接 `P0` [完成 2026-12-06：0f87712b（阶段 0 钉形）→ 94dca009（阶段 1 链接 Var 化）→ ec994bf0（阶段 2 六表物理退役）]

> **落地（2026-12-06，分支 feat/wave2-c1-varlinks，基点 45657f28）**。
> 阶段 0 = `var_link_matrix.tcl` 扩钉至 60 案（L 链接链与首匹配序 / E
> 已存在规则 / V 可见性面 / M 三命令×两层矩阵 / U unset·删除·存活窗
> 口，加原止血三组）——oracle 语义全量钉形，rtcl 现状红线 34 案立案。
> 阶段 1 = **链接 Var 化**：`VarTable` 条目 `Var.link =
> LinkTarget::Flat(目标平键 SymId)` + 表级 `link_count()`（oracle
> Var.linkPtr 的 Rust 移植——C 内建机器，架构红线内正当）；安装点随
> 链解析至末链 Var（无环构造，跳数上限 32 安全网）；解析咽喉
> `follow_flat_key` ~25 全局键位点原位换引擎；**绝对名读写随链**
> （oracle 语义 ①——原 set_var/store_var 绝对名臂不重定向是 s1/s3
> 红线根因）；来源标记退役（gen_upvar-7.1 的陈旧别名面构造性不可能：
> 链接只在别名条目上）；proc 级重链 = 帧级替换（语义 ②，M15 钉形，
> 6100403e 的全局别名改写退役）；unset 随链写穿 + 别名条目消耗（U1）；
> 死链派生（dead_flat 面——落点条目缺席 + 宿主 ns 已删 → 写报
> deleted namespace；ns 在席 unset 面 → 写重建，trv_p11 同律）；存活
> 窗口泛化（ns_delete 本树任一体帧仍开 → 全表 keep——oracle 体帧持
> ns 表，不只声明变量，U7-U10；重建体入口 keep 移交
> ns_eval_keep_rebuild（键 + 值快照），体退出仅清未重写键——
> ns_zombie_rebuild shape4 absV 面钉形）；可见性面（ns_which
> -variable 含 arena 条目 + 绝对名按键宿主 ns 查声明集）。阶段 2 =
> 五张旁表字段物理删除 + redirect 名目退役（源码 grep 零残留）。
>
> **验收**：var_link_matrix.tcl 60 案双引擎逐字节一致（34 红线全绿，
> 条目出 probe-baseline）；judge 97/0、sweep 0、workspace 1566/0、
> crash-gate 125/7（既有定谳集）、perf-gate rc=0（proc-dispatch
> 30→18µs、dict-ops 22→10、loop-parse 16→9——快径守卫换表级计数后
> 热径无回归）；acceptance var/namespace/upvar/autoMkindex 面对照基
> 线如实记账（见 HANDOFF C1 节）。
>
> **OO property 家迁移结论（随 C1 批对拍）**：oracle 9.1 **不存在**
> `::oo::define::property`/`::oo::objdefine::property`（定义词内调用
> 与直呼均 invalid command name "property"，双面实测）——非 oracle
> 脚本实现，「有 tcl 实现的不得 Rust 实现」红线不触发，无 oracle 家
> 可迁移。rtcl property = rtcl-only 扩展（36 项裁定内），
> `oo_hidden_ns_cmds` 隐藏集 = 清单面对齐机制（oo22 k4/oo4 p5 钉形：
> oracle 清单无此名）——**留任**。已知面：直呼错误文案（rtcl
> "may only be called from within…" vs oracle invalid command name）
> = A1 时代既有分歧，gen_oo.tcl 语料钉 rtcl 形——非 C1 项。

> **实测（2026-12-05，止血时点存档）**：ns_declared_globals → 引用计数 map（帧弹出回落 + ns delete 前缀清除——对象 churn 每对象一 String 的永驻增长消除，var-churn 门 d2 1MB→0MB）；global_note_phantom 双调去重；`var_link_matrix.tcl` 三组语义入库（语义 1/3 红线 = 结构项目标面，以 probe-baseline 立案）。**未做（已由结构项完成）**：ns_transient/ns_variable_links/flat_aliases 的 map 化 + 作用域栈（redirect_flat 首匹配序与跨 ns 泄漏面需先钉形——语义 1/3 的正确修法所在），归结构项。

**结论**。Tcl 里 `upvar`/`global`/`variable` 都是让一个 Var 成为另一个 Var
的链接（`Var.linkPtr`），链接有明确的生命周期（随 CallFrame）。rtcl 的 proc
帧是编译期槽位数组，没有链接 Var，于是用帧上的 `upvars` 覆盖层加六张
Interp 级旁表来模拟。窗口内的 `6100403e` 和 `8c09c18b` 又往里加了三张和一条
按“来源标记”改写绝对名的规则。

**证据** `[代码]`，`crates/rtcl-vm/src/interp/mod.rs:1036-1070`：

| 旁表 | 类型 | 作用 |
|---|---|---|
| `flat_aliases: Vec<(String,String)>` | 线性 | eval 级 `upvar`/`variable` 别名 |
| `dead_flat: Vec<String>` | 线性 | 目标已被命名空间删除的别名 |
| `ns_variable_links: Vec<String>` | 线性 | `variable` 在 eval 级声明的键（keep-alive） |
| `ns_declared_globals: FxHashedSet<String>` | 集合 | **`6100403e` 新增**，proc 内 `variable` 声明的来源标记 |
| `ns_transient: Vec<(String,String)>` | 线性 | `variable` 在 eval 级的瞬态链接 |
| `ns_eval_keep: Vec<String>` | 线性 | 命名空间自删后仍需存活的变量 |

具体问题：

1. **`ns_declared_globals` 只增不减**。全仓只有一处 `insert`
   （`commands/namespace.rs:364`）和两处 `contains`（`commands/proc.rs:1070`、
   `interp/vars.rs:1583`），没有任何 `remove`/`retain`/`clear`。每个“在
   proc 里执行过 `variable x` 的命名空间”都留下一个永久的 `String`。TclOO
   对象的命名空间各不相同，所以它随“历史上创建过的对象数”增长。
2. **绝对名被重定向**。`vars.rs:1582-1588`：
   ```rust
   fn redirect_flat_declared(&self, key: String) -> String {
       if self.ns_declared_globals.contains(&key) { self.redirect_flat(key) } else { key }
   }
   ```
   `resolve_loc`（`vars.rs:1537-1545`）对以 `::` 开头的名字也走它。提交说明
   自述：无条件改写会“跨案例泄漏陈旧别名”（judge gen_upvar-7.1），所以加了
   来源标记把影响面缩到一个用例。
3. **提交说明点名的用例并没有修好** `[实测]`。
   ```tcl
   namespace eval tt { variable temporaryDirectory
       namespace eval [namespace current] {upvar 0 Opt(-tmpdir) temporaryDirectory}
       set Opt(-tmpdir) /tmp/x }
   puts [catch {set ::tt::temporaryDirectory} m]; puts "nsX=<$m>"
   ```
   ```
   oracle: 0|nsX=</tmp/x>|
   rtcl:   1|nsX=<can't read "::tt::temporaryDirectory": no such variable>
   ```
   `ns_declared_globals` 只在 `cmd_variable` 的 proc 臂写入
   （`namespace.rs:361-372`），而 `8c09c18b` 的提交说明自己写着“9.1 tcltest
   全程 var_frame_idx=None 走 eval 臂”。tcltest 的 Option 机制在 eval 级
   跑，标记根本不会被填上。
4. **eval 级的 Tcl 语义没覆盖** `[实测]`。
   ```tcl
   namespace eval tt { variable v; upvar 0 other v }
   puts [catch {set ::tt::v} m]; puts "nsV=<$m>"; set ::tt::v 5; puts "other=[set ::tt::other]"
   ```
   ```
   oracle: 1|nsV=<can't read "::tt::v": no such variable>|other=5|
   rtcl:   1|nsV=<can't read "::tt::v": no such variable>|Error: can't read "::tt::other": no such variable|
   ```
   oracle 里绝对名 `::tt::v` 跟随了链接；rtcl 里它成了独立的变量。
5. **全局快径被旁表拖住**。`vars.rs` 里 `self.ns_transient.is_empty()` /
   `.iter().all(...)` / `.iter().any(...)` 出现在约 14 处快径守卫
   （`:2423, 2535, 2999, 3258, 3310, 3598, 3873, 4978, 5019` 等）。只要有一
   条瞬态链接在，全进程的快径都拒绝。`cmd_variable` 的注释
   （`namespace.rs:308-314`）记录过这个坑（`variable auto_execs_arr` 让
   eval 层循环的 `incr` 全价回落）。
6. **线性扫描**。`cmd_variable` 每次声明都对 `ns_transient`、
   `ns_variable_links` 做 `Vec` 线性查找（`namespace.rs:321-332`、
   `:368`）；命名空间删除时的变量枚举 `keys_with_prefix` +
   `bases.contains`（`namespace.rs:708-714`）对该命名空间的变量数是二次的。
7. **重复调用**。`cmd_variable` 在无值声明时调了两次
   `global_note_phantom`（`namespace.rs:282-285` 和 `:340-343`）。

`UNDEFINED` 位（`vars.rs:263-281`）是之前给 trace keep-alive 用的，
`8c09c18b` 把它复用给“已声明未定义”，这一处复用是合理的。

**目标**。命名空间的变量是真实的 `Var` 对象，可以作为链接的源和目标；
proc 帧的槽位数组只作为“未链接局部变量”的快径缓存，一旦被
`upvar/global/variable` 链接就降级为链接（`degrade_frame_link` 已经是这
个思路）。六张旁表和 `redirect_flat*` 全部删除。

**落地前必须先钉死的 oracle 语义**（现在仓库里没有）：

- eval 级 `variable v` 之后 `upvar X v`：绝对名 `::ns::v` 跟随到 X
  （上面的实测 4 和 1）。
- proc 内 `variable v` 之后 `upvar X v`：绝对名**不**跟随
  （`proc init {} { variable T; upvar 0 U T }` 后 `set ::tt::U uv`，
  `set ::tt::T` 仍报 no such variable——oracle 与 rtcl 一致）。
- 命名空间自删后声明的变量在体剩余段可读（`var-1.16/1.17`，已有钉形）。

对应源码：`generic/tclVar.c:505` `TclLookupVar`、`:4627` `TclPtrObjMakeUpvar`、
`:5047` 起的 `Tcl_VariableObjCmd`（`variable` 命令体；注册于
`generic/tclBasic.c:373`，编译期路径是 `TclCompileVariableCmd`）；
`generic/tclNamesp.c` 里命名空间变量相关的函数。先把上面三组
脚本和更多变体写成 `judge/probes/var_link_matrix.tcl`。

**止血步骤**（结构方案之前）

1. `ns_declared_globals` 的清理：proc 帧弹出时、命名空间删除时、`unset`
   时移除对应键；或者干脆改成 `frames[idx]` 上的标记（链接本来就在帧上）。
2. `ns_transient` / `ns_variable_links` / `flat_aliases` 从 `Vec` 换成
   `FxHashedMap` + 作用域栈（`ns_eval` 进出时 push/pop 栈标），消掉线性扫描
   和 `is_empty()` 之外的 `.iter().all()` 守卫。
3. 去掉重复的 `global_note_phantom`。
4. 加 churn + `variable` 的 RSS 回归门（见附录 `leak_var.tcl`；当前值：
   10000 个各带 100 KB 数据的对象建完销毁，RSS +4 MB——**值没有泄漏**，
   残留的是簿记）。

**守卫**：`var.test`、`upvar.test`、`namespace.test`、judge 的
`gen_upvar-7.1`、`gen_namespace-41.3`、`trv_p11`、`var-3.10`、`DIFF-8`、
`46.8` 这些在注释里被点名的钉形；`autoMkindex.test`（注意它现在的通过
不代表机制对了）。

### D. usage / objv

#### D1 调用名判别式与 usage 字符串手术 `P1` [主体完成 b2671c58+2ddd3a58+e8b2e416+f4af3380+49fbf13b]

> **实测（2026-12-06）**：ns_split 转发器挂 EnsRewrite + 就位渲染
> （restore 前渲染——后渲染则状态已清，首批回归案）——WrongNumArgs
> 族的拆分形头统一还原为调用名（string 修回、info/namespace 确认）；
> string_cmds 的 map/replace/413 三处判别式退役。**oracle 全族钉形**
> （12 家 split 形 wrong-args）：头恒 = 拆分调用名（array/chan/
> info/dict/namespace/binary/zlib/string）。**余量**：WrongArgsMsg
> 直通族（array/zlib/binary/dict 等——平面头 = 既存分歧，oracle 的
> split usage 按族手工成句、机械头换推不出）归 D1 主体逐族
> SubCmdSpec；chan wrong_usage! 自管面保持。

**结论**。Tcl 里 wrong-args 消息头就是 `objv[0]`，usage 是实现函数旁的
静态串。rtcl 里每条命令自己拼头，窗口内三个提交（`65228dd3`、`2e813808`、
`f0864c83`）把约 90 个位点逐个改成“看调用名后缀决定头怎么写”。

**证据** `[代码]`

- `commands/string_cmds.rs:413-417`：
  ```rust
  let head = if args[0].as_str().ends_with(&format!("::{}", subcmd)) {
      args[0].as_str().to_string()
  } else { format!("string {}", subcmd) };
  ```
  错误路径上先 `format!` 分配一次再做后缀比较。`string map/replace` 两处
  写成内联三元（`:682`、`:812`）。
- `commands/chan_io.rs:2007-2030` `wrong_usage!`（定义在分发函数体内）：
  ```rust
  if args[0].as_str() == "chan" { $usage.to_string() } else {
      let mut u: &str = $usage;
      if let Some(r) = u.strip_prefix("chan ") { u = r; }
      let sub_word = args[1].as_str();
      if let Some(r) = u.strip_prefix(sub_word) { u = r; }
      if let Some(r) = u.strip_prefix(' ') { u = r; }
      format!("{} {}", args[0].as_str(), u)
  }
  ```
  注释自述“站点字面混有 `chan <sub> …` 与裸 `<sub> …` 两式，逐段剥离”——
  运行时对字面量做字符串手术，因为各站点写法不统一。
- `commands/misc.rs:4866, 4880`：`invoked.ends_with("::convertto")`、
  `ends_with("::aliases")` 决定行为（不只是文案）。
- `interp/eval.rs:1532`：`cmd_name.ends_with("::my")`。
- `commands/array.rs:42`：`fn usage(cmd, sub, usage)`。
- `053820a4` 上 `commands/` 目录里含 `wrong # args` 字面的位点 111 处。
- `4340e01e`（chan seek / info frame / file atime 三个 wrong-args 次序分歧）
  是逐个修的，没有归到一张表。

**会出问题的地方**。判别式靠调用名的字符串形状。用户
`rename string mystr`、`namespace eval x {string ...}` 里 `args[0]` 的拼写、
`tailcall`、用户自己建一个叫 `::tcl::string::length` 的 proc，都会走到错误
的分支。`[推断]`：没有逐个实测，但 `cmd_name == "chan"` 这种全等比较对
`::chan` 已经走了 else 分支。

**目标：一个 argv 契约。**

1. 每条内建收到 `objv: &[Value]`，`objv[0]` 就是要打印的名字，实现不再看
   调用名。
2. 拆分调用形由**分发器统一重写一次**：分发的 argv = prefix 词 +
   parameters + 余下实参（`generic/tclEnsemble.c:1942-1977`），同时用
   `TclInitRewriteEnsemble`（`:1971`）登记重写状态，供
   `Tcl_WrongNumArgs`（`generic/tclIndexObj.c:810`）还原消息头。不在各站点
   判断。
3. usage 在子命令表里声明一次（与 A3 的 `SubCmdSpec` 同一张表），
   `wrong_num_args(objv, spec)` 一个助手出消息。Tcl 的方式是
   `Tcl_WrongNumArgs(interp, objc, objv, "usage")`，每个实现函数传自己的
   静态 usage（例：`tclFCmd.c:995`
   `Tcl_WrongNumArgs(interp, 1, objv, "name ?-option value ...?")`）。
4. 删掉：`ends_with("::` 的全部 5 处、`wrong_usage!`、`string_subcmd_usage`
   以外的各族渲染器、`ns_head` 类助手。

**步骤**。先做 string、file、chan 三族（它们已经有中心表或 per-sub 表，改成
`SubCmdSpec` 成本最低），验证拆分形/顶层形/`rename` 后三形的文案都与
oracle 一致，再按族推进剩下的。

**守卫**：已入库的 `judge/probes/split_family_matrix.tcl`、
`c38_alias_wrongargs_name.tcl`、`incr_window_p15_arity.tcl`、`mf_split91.tcl`；
`namespace-50.x`。注意：`4340e01e` / `2e813808` / `f0864c83` 提交说明里引用的
ua2/ua4/ua5 电池**没有入库**（全树搜不到），要么从当时的会话恢复，要么重写
并提交（见 H3）。新增探针：`rename string S` 与 `::string` 两种调用名下的
wrong-args 文案对拍。

#### D2 `ENS_REWRITE` 的载体 `P0` [已完成 d63b303a]

> **实测（2026-12-05）**：载体迁 `Interp::ens_rewrite`，Display 副作用删除，作用域出口即席渲染（render_ens_wrong_args——ens3-C 守卫同位迁移）。ens/ens2/ens3/ensstep_* 探针全绿；judge 97/0、sweep 0、perf-gate 10/10。「消息前缀判错型 → 错误变体」随 D1 批收口（未做，面窄）。

**证据** `[代码]`

- `crates/rtcl-vm/src/error.rs:11-24`：
  ```rust
  thread_local! {
      static ENS_REWRITE: std::cell::RefCell<Option<EnsRewrite>> =
          const { std::cell::RefCell::new(None) };
  }
  ```
  注释：“本线程单 interp 会话内 set/restore 配对”。
- `error.rs:687-710`：`Error::WrongNumArgs` 的 `Display::fmt` 调
  `Error::ens_rewrite_take()`——**渲染错误消息有副作用**，同一个 `Error`
  值在不同时刻 `to_string()` 得到不同文本。
- `commands/namespace.rs:2527-2535`、`:2592-2603`：因为 Display 是惰性的，
  分发器要在作用域内立刻 `e.to_string()` 固化成 `WrongArgsMsg`，并用消息
  前缀判错型：
  ```rust
  Error::WrongArgsMsg(m) => m.starts_with("wrong # args: should be \"")
  ```
  `interp/call.rs:1260-1271` 还有一套 take/restore。
- `55dea0ff` 的提交说明承认残留：“非 qualified 目标…状态载体需迁 Interp
  字段随链传递（入档）”，`namespace-50.2/50.3/50.4` 仍然不过。

Tcl 的载体是 Interp 字段：`iPtr->ensembleRewrite.sourceObjs /
numRemovedObjs / numInsertedObjs`（`generic/tclEnsemble.c:2074-2130`
`TclInitRewriteEnsemble` / `TclResetRewriteEnsemble`，`tclIndexObj.c`
`Tcl_WrongNumArgs` 读它）。

**问题**

- 多 Interp 实例同线程运行时互相可见（rtcl 的主目标是浏览器内嵌，README
  写“实例隔离”）。
- 协程/`interp`/嵌套 `catch` 路径上 set/restore 不配对就串味。
- 违反 `clippy.toml` 的 `disallowed-types`（`core::cell::RefCell`），且没有
  `#[expect]`（见 F3）。

**步骤**

1. `Interp` 加字段 `ens_rewrite: Option<EnsRewrite>`。
2. 构造错误时立即渲染：`Error::WrongNumArgs` 改成在构造点就带上最终消息
   （或在构造点调 `interp.ens_rewrite` 生成 `WrongArgsMsg`），`Display` 不再
   有副作用，`ens_rewrite_take` 删除。
3. `dispatch_ensemble_resolved` 用一个作用域守卫（RAII）restore，覆盖所有
   提前返回。
4. 删掉按消息前缀判错型的代码，改用一个错误变体/标志位。
5. 跑 `namespace-50.2/50.3/50.4`，看提交说明里的残留是否随之消失。

### E. 桩面

这一节的共同模式：探针拿了 oracle 对某一个输入的输出，实现就写成了只对
那个输入成立的常量或固定错误。处理原则只有四种，不许第五种：

- **实现**（有源码可移植就移植）；
- **显式不支持**：调用时报 `not supported by rtcl` 一类明确错误；
- **feature 门控**：默认不注册；
- **立案为已知分歧**：写进一个机器可读的 `KNOWN_STUBS` 清单，有测试守着它
  不会被当成已对齐。

#### E1 `::tcl::clock::ConvertLocalToUTC` 无条件报错 `P0` `[实测]` [已完成 b135ee6a]

> **实测（2026-12-05）**：源移植后七段对拍逐字节一致（成功形/DST 收敛/缺键/非整数/TZ 缺席/非 dict/arity）；clock_helper_matrix 探针扩至 12 钉形全绿。TZData 缺失错误透传修正（no such element in array 形）随批落地。

- `commands/clock.rs:2697-2708`：
  ```rust
  let _ = interp; let _ = args;
  Err(Error::Msg("key \"localseconds\" not found in dictionary".to_string()))
  ```
- 提交说明（`769a7f45`、`65228dd3`）：“五种构造形全部钉死错形”。探针用的
  键名是 `localseconds`（小写 s），真实键是 `localSeconds`：
  ```tcl
  set ::tcl::clock::TZData(:FOO) [list [list 0 0 0 [list FOO]]]
  set d  [::tcl::clock::GetDateFields 0 :FOO 0]
  set d2 [dict replace $d localSeconds 86400]
  puts [catch {::tcl::clock::ConvertLocalToUTC $d2 :FOO 0} m]; puts $m
  ```
  ```
  oracle: 0|localSeconds 0 seconds 0 tzName FOO tzOffset 0 julianDay 2440588 ... localseconds 86400|
  rtcl:   1|key "localseconds" not found in dictionary|
  ```
- 源码：`generic/tclClock.c:1401` `ClockConvertlocaltoutcObjCmd` → 内部
  `ConvertLocalToUTC`（声明 `:77`；读 `localSeconds`，查 `TZData`，二分找
  适用的行）。同文件 `:1490` 的 `ClockGetdatefieldsObjCmd` 已经移植了
  （`clock.rs:2617`），缺的是它的逆向。
- **做**：移植；把上面这段回灌脚本加进
  `judge/probes/clock_helper_matrix.tcl`，并把现有 24 个钉形里用错键名的
  那几条改掉。

#### E2 `icu::*` `P0` `[实测]` [已完成 b135ee6a]

> **实测（2026-12-05）**：loadIcu 前不注册（oracle 同形）+ 动态注册诚实最小面；`icu_load_matrix.tcl` 双引擎一致。K1-K4 立案于 specs/KNOWN-STUBS.md。

| 位置 | 现状 | oracle |
|---|---|---|
| `misc.rs:4841-4852` `cmd_icu_detect` | `Ok(Value::from_str("UTF-8"))`，`let _ = args;` | 按 ICU 探测返回编码名 |
| `misc.rs:4797-4803` `cmd_load_icu` | 空操作，返回空 | dlopen 系统 ICU，成功后才注册 `icu::*` |
| `misc.rs:4878-4899` `cmd_icu_converters` | 转给 `encoding names` | ICU 转换器名册 |
| `registry.rs:295-300` | `icu::*` 启动即注册 | 未 `loadIcu` 时不存在 |

```tcl
::tcl::unsupported::loadIcu
puts [::tcl::unsupported::icu::detect a]
puts [::tcl::unsupported::icu::detect [binary format H* e9e8]]
puts [llength [::tcl::unsupported::icu::converters]]
```
```
oracle: UTF-8|Shift_JIS|232|
rtcl:   UTF-8|UTF-8|95|
```
未调 `loadIcu` 时：oracle `invalid command name "::tcl::unsupported::icu::detect"`，
rtcl 可调用。

- **做**：rtcl 没有系统 ICU 是事实，不必伪装。建议：
  `loadIcu` 之前不注册 `icu::*`（与 oracle 同形）；`loadIcu` 在 rtcl 上要么
  报“rtcl 无系统 ICU 绑定”的明确错误，要么注册一个诚实的最小实现——
  `detect` 只对“合法 UTF-8”给 `{UTF-8 100}`、其余报无法判定；
  `converters`/`aliases` 直接报不支持。`normalize` 走 rtcl-unicode 是正当的，
  保留。
- 源码参考：`generic/tclIcu.c`（`TclLoadIcuObjCmd`、`IcuDetectObjCmd`）。

#### E3 `::tcl::unsupported::clock::configure` `P0` `[实测]` [已完成 b135ee6a]

> **实测（2026-12-05）**：per-Interp ClockConfig（初始值对齐——**validate 初始 = 开**，旧注释「初始 0」系错读）+ SET 形结果语义 + badOption ", or " 形 + `-validate` 接 clock scan 七形校验（`clock_scan_validate_matrix.tcl`）。24 段对拍逐字节一致。

- `commands/clock.rs:2845`：`static CLK_VALIDATE: AtomicU8 = AtomicU8::new(0);`
  ——进程级全局，不是 per-Interp。
- `clock.rs:2850-2946` `cmd_clock_configure`：11 个选项里 `-validate`
  写进 `CLK_VALIDATE`（`:2917`）后，唯一的读取方是它自己的查询臂（`:2924`），
  `clock scan` / `clock format` 从不读它；`-clear` 是 `=> {}`；其余选项
  跳过值后返回空，臂内留着一行死代码 `let _ = AtomicBool::new(false);`。
- 提交说明（`e0703274`）：“rtcl 的 clock 接受面无日期校验可反转——面在位即
  clock-ivm 解锁首步”。

```tcl
::tcl::unsupported::clock::configure -validate 1
puts [catch {clock scan {2024-02-30} -format {%Y-%m-%d}} m]; puts $m
```
```
oracle: 1|unable to convert input string: invalid day|
rtcl:   0|1709222400|
```
```tcl
::tcl::unsupported::clock::configure -default-locale fr_FR
puts [::tcl::unsupported::clock::configure -default-locale]
```
```
oracle: fr_FR|
rtcl:   (空)|
```
- **做**：配置状态放进 Interp（per-Interp 的 clock 配置结构）；
  `-validate` 接到 `clock scan` 的日期校验上（源码 `tclClock.c`
  `ClockScanObjCmd` 的 `CLF_VALIDATE`）；locale/年界选项至少要存取闭环。
  做不到的选项在 `KNOWN_STUBS` 里立案，不要静默返回空。

#### E4 `::tcl::unsupported::assemble` `P1` `[实测]` [已完成（诚实面路线）26937fc2 2026-12-06]

> **实测（2026-12-06，第 2 波 2.2）**：走「诚实最小面」路线——逐字
> 156 名候选清单退役，`bad instruction` must-be 只列实现集 11 拼写
> （`ASSEMBLE_MUST_BE`）；与 oracle 文案的分歧按 K15 立案（KNOWN-STUBS，
> 含反 advertise 哨兵与分歧实例实测）。守卫探针
> `assemble_honest_matrix.tcl`（先红后绿，b1-b4 对旧实现红）：段 A =
> 共同面字节一致（happy path / 共同错误形 / errorCode `TCL LOOKUP
> INDEX instruction`）；段 B = 经 `::tcl::build-info` 识别引擎后各自
> 自钉归一输出——b1 清单逐字、b2 反 advertise（add/dup/jumpFalse 不得
> 入清单）、b3 `add; done` 分叉、b4 add 可执行性分叉（oracle → 3 /
> rtcl 诚实拒绝）、b5 oracle 156 名逐一过机（rtcl 拒绝集恰 = 156−11，
> oracle 全收）。终态：judge 97/0、sweep 0、probes 543/2（基线内
> pkgconfig/var_link）、workspace 1566/0、crash-gate 125/7（既有）。
> 完整汇编器仍为独立项目；`getbytecode` 字节模型面（cmp_assemble
> a_getbc）未动；accept 语义未动。沿途记录（不顺手修）：裸名
> `tcl::unsupported::assemble` 调用时 rtcl 的 usage 串硬编码 `::` 前
> 缀而 oracle 回显调用形（D1 族 usage 面，探针注释已记）。

- `commands/misc.rs:2626` `const ASSEMBLE_OPCODES`：逐字抄自 9.1 的
  `bad instruction` 候选清单（约 170 条，`790a1c88`）。
- `misc.rs:2665-2790` `cmd_assemble` 实际实现了 `push / pop / swap / over /
  nop / invokeStk / jump|jump4 / beginCatch / endCatch / label` 十条，并且有
  自己的一个小栈机解释循环（`AsmIns`，`:2810-2960`）——不是编译到 rtcl
  的字节码。

```tcl
catch {::tcl::unsupported::assemble {push 1; push 2; add; done}} m; puts $m
```
```
oracle: bad instruction "done": must be push, add, ...
rtcl:   bad instruction "add": must be push, add, ...
```
清单里 advertise 了 `add`，实现不认。acceptance 里 `assemble.test` 281 条
过 31 条（`judge/acceptance/burndown.txt`）。

- **做**（需要裁定）：完整移植汇编器是一个独立项目；在此之前，错误清单
  只列真正实现的指令（与 oracle 文案不同但诚实），或者在
  `KNOWN_STUBS` 立案。两条都算“显式不支持”。不建议继续用逐字清单。

#### E5 身份与占位面 `P2`

`[实测]` oracle 与 rtcl 当前输出一致的占位，记录在案，依赖它们的地方要
知道它们是占位：

| 面 | rtcl | oracle | 说明 |
|---|---|---|---|
| `::tcl::build-info`（无参） | `9.1.0+unknown.rust.static` | `9.1.0+unknown.gcc-1502.static.tommath-0103` | 仿 Tcl 形状的指纹 |
| `::tcl::build-info no-*` | 0 | 0 | `369803a8` |
| `info sharedlibextension` | `.so` | `.so` | 字面（`2afc447e`） |
| `info loaded` | 空 | 空 | 恒空（rtcl 无 load） |

`info patchlevel` / `tcl_version` / `package provide tcl` 报 9.1.0 是让官方
标准库和 tcltest 能跑的必要条件。建议在 `tcl_platform` 里加一个 rtcl 自有的
版本/标识键并在文档里声明“rtcl 以 Tcl 9.1.0 身份运行”，其余照旧。

#### E6 `chan isbinary` 恒 0 `P0` `[实测]` [已完成 b135ee6a]

> **实测（2026-12-05）**：TclChanIsBinary 判据移植，`chan_isbinary_matrix.tcl` 十段（r/rb/-translation binary/w/stdout/cr/wb/缺席/arity/-encoding binary 除名形）逐字节一致。

- `commands/chan_io.rs:2238-2250`：校验完参数个数和通道存在后
  `Ok(Value::from_str("0"))`。注释：“stdout/file 恒 0…v1 恒 0”。

```tcl
set p /tmp/x.bin; set w [open $p wb]; puts -nonewline $w [binary format H* 00ff01fe]; close $w
set b [open $p r]; fconfigure $b -translation binary; puts [chan isbinary $b]; close $b
set c [open $p rb]; puts [chan isbinary $c]; close $c
```
```
oracle: 1|1|
rtcl:   0|0|
```
- **做**：按 `generic/tclIOCmd.c:902` `ChanIsBinaryCmd` →
  `generic/tclIO.c:7593` `TclChanIsBinary` 的判据实现——通道的输入翻译模式为 binary（或读到了 binary 数据）即 1。rtcl 的
  `fconfigure -translation binary` 已经存在，接上通道状态即可。

### F. 标准库装载与启动链

#### F1 每次 `Interp::new()` 重新装载整棵库 `P0` `[实测]` [止血已完成 60590400] [余项（求值复用/启动基线）已完成 2026-12-06 da10f45d+2074f07f，feat/wave1-stdlib-snapshot]

**证据** `[代码]`

- `interp/mod.rs:1432` `Interp::new()` → `:1651` `load_stdlib()` →
  `:1709-1777` `load_tcl_library()`：
  1. `tcl_library_dir()`（`interp/stdlib_data.rs:25-36`）返回目录 →
     `walk()` 递归读出全部文件进 `BTreeMap<String, Arc<Vec<u8>>>`
     （`mod.rs:1721-1741`；目录不存在时回落 `vendored_tcl_tree()`，
     它把整个 blob 切成 `Vec<u8>` 拷一遍，`stdlib_data.rs:93-104`）；
  2. `self.zipfs.mount_tree("//zipfs:/app/tcl_library", files.clone())`
     （整张表再克隆一次）；
  3. `eval_lib_script(init.tcl)`、`history.tcl`、`zipfs_procs.tcl`、
     `auto_path` 设置（`mod.rs:1764-1788`）；
  4. 然后 `rtcl_ext.tcl`（`:1688-1694`）。
- 以上每建一个 Interp 重做一遍。lint 豁免注释写的就是“once per
  interpreter construction”（`mod.rs:1740`）。
- vendored 树在 `053820a4` 是 844 个文件、3.33 MB（tzdata 597 个、msgs
  127 个、encoding 83 个）。

**实测**（100 次启动取 3 轮最小值，load ≈ 15）

| | 每次启动 |
|---|---|
| tclsh9.1（空 stdin） | 7.4 ms |
| rtcl，12-01 构建（手写 stdlib.tcl 时代） | 4.0 ms |
| rtcl 现在 | 10.1 ms |

`[推断]` wasm 上没有磁盘路径，每个实例都要 `vendored_tcl_tree()` 把
3.33 MB 从静态数据拷进线性内存、再为 844 个路径各分配一个 `String` 键。
没有构建 wasm 实测。

**目标**（✅ 全部落地 2026-12-06——机制见 HANDOFF「ARCH-TODO 1.5」节）

- 库数据进程级只物化一次：mount 表的值直接是 blob 的 `&'static [u8]`
  切片（`vendored_stdlib::INDEX` 已经是 `(name, off, len)`，不需要拷贝）。
  **余项续**：表本体再进一步——`vendored_tcl_tree_shared`/`override_
  tree_shared` 进程级 Rc 只读表，每 Interp 挂载 = 引用计数一跳（覆盖
  面每 Interp 844 文件磁盘重读一并退役）。
- `init.tcl` / `history.tcl` / `zipfs_procs.tcl` / `rtcl_ext.tcl` 的求值
  结果（proc 定义）跨 Interp 复用。rtcl-jit 在 `c556df3e` 已经做过
  “stdlib 预编译快照——进程级一次编译，跨 Interp 指纹复用”，把同样的
  机制搬进解释器，或者构建期预编译。
  **余项续（落地形）**：boot_snapshot——共享编译产物 + 逐 Interp 重放
  求值（保真按构造），child interp create+delete 2.95ms → 0.99ms
  （-66%），override 模式 5.93ms → 1.03ms（-83%）。
- 启动耗时进 perf-gate（现在 17 个面都是微基准，没有启动项）。
  **余项续**：第 18 面 `startup`（interp create+delete ×10 均值），
  基线行 startup: 815 仅此一面追加，25% 容差同裁。

**守卫**：judge 97/0 ✓；启动 ms 基线 ✓（perf-gate startup 面）；wasm
侧 `crash-wasm` + node test ✓（本批复跑，见 HANDOFF 1.5 节）；
实例隔离测试（两个 Interp 的 `auto_path`/`tcl_library` 互不影响）。

#### F2 磁盘目录优先的双数据源 `P1` `[代码]`

- `stdlib_data.rs:25-36`：`RTCL_TCL_LIBRARY` 环境变量 →
  `concat!(env!("CARGO_MANIFEST_DIR"), "/tcl-stdlib")`（**构建期写死的源码
  检出路径**）→ 内嵌 blob。
- 后果：
  1. dev 机上跑的 judge/acceptance 读的是源码目录里此刻的文件，发布二进制
     用的是构建时打包的 blob。“两条路径内容同一份”只是注释里的约定
     （`mod.rs:1719`）。`RTCL_TCL_LIBRARY` 还能指到 oracle 的库树
     （`tools/acceptance.sh:14` 就是这么做的）。
  2. 二进制被挪到别的机器后 `tcl_library_dir()` 返回 `None`，静默切到 blob
     ——测试过的路径和实际运行的路径不同。
  3. 装载失败 `panic!`（`mod.rs:1678-1680`、`:1692-1693`），在一个库 crate
     的构造函数里。
- `load_stdlib` 的文档注释（`mod.rs:1660-1670`）还在说“默认内嵌
  stdlib.tcl 照常先载…随后删除官方库有脚本实现的重叠 proc”，而
  `stdlib.tcl` 已在 `f7ab4339` 删除；同函数体内多处注释写“静默跳过”，
  实际是 `panic!`。

**做**

1. 默认一律用内嵌 blob；`RTCL_TCL_LIBRARY` 只作为显式的开发期覆盖，并在
   启动时打一条可关闭的诊断。
2. 加一个门禁：把 release 二进制拷到仓库外的临时目录、清掉环境变量跑
   judge——保证发布物被测到。
3. `Interp::new()` 不 `panic!`：提供返回 `Result` 的构造入口；现有
   `new()` 保留但在失败时回落到“仅内建、无标准库”的状态并记录错误。
4. 更新 `load_stdlib` 的注释。

#### F3 strict lint 对新代码失守 `P1` `[代码]` [首跑取证 + L1 可修层已完成 ddf9f71e]

> **实测（2026-12-05/06）**：enforce 全量 **FAIL**，层间级联遮蔽（build script → lib clippy → strict config）。已修：build.rs ×2、jit env/Rc ×3、wasm thread_local/RtclHandle 模块级 expect（BindgenedStruct 展开按展开项归因，item 级 expect 盖不住——实测）、oo/lifecycle never_loop（老问题）；抑制索引 203→193。**仍红（专项批）**：L1 裸 allow 禁令层全仓（rtcl-vm ~700 位点/parser 41/spencer 22/ir 13/unicode 1）+ L2 AST 105（jit 68/vm 33/wasm 4）；quick-gates 挂接以两层清零为前提。全量清单见 HANDOFF F3 节。

- `perf-lint.toml` 的 `[clippy] strict_packages` 含 `rtcl-vm`；
  `clippy.toml` 的 `disallowed-types` 禁 `alloc::sync::Arc` 和
  `core::cell::RefCell`，要求例外写 `#[expect(clippy::disallowed_types,
  reason = "...")]`。
- 窗口新增、没有 `#[expect]` 的用法：
  - `interp/mod.rs:1721-1747`（`Arc<Vec<u8>>`、`Arc::new`）；
  - `zipfs.rs:22, 55, 108, 274, 280`（同上）；
  - `error.rs:21-24`（`thread_local!` + `std::cell::RefCell`）；
  - `clock.rs:2845`（`static AtomicU8`，同文件已有先例 `PROCESS_AUTOPURGE`）。
- `judge/gates/perf-lint.sh` 不在 `quick-gates.sh` / `all-gates.sh` 里；
  窗口 76 个提交的说明没有一条给出 perf-lint 的结果。

`[推断]`：没有实际运行 `bash judge/gates/perf-lint.sh --mode enforce`，
以上用法是否被判违规需要跑一次确认。`Arc<Vec<u8>>` 在单线程解释器里没有
必要性（F1 的静态切片方案会一并消掉它）。

**做**：当前 tip 跑一次 enforce，把结果记进 HANDOFF；把 perf-lint 接进
`quick-gates.sh`。

#### F4 vendored 库没有完整性门禁 `P1` `[实测]` [已完成 bf5479e4]

> **实测（2026-12-05）**：MANIFEST.sha256（844 文件）+ sha256sum -c + 上游白名单 diff + zipfs_procs.tcl 与 tclZipfs.c findproc 内嵌串逐字对照（提取器 = 相邻 C 字面续串拼接）——全绿；接 quick-gates。feature 名修正（tcl91-stdlib → 默认构建）。

- 我用 `diff -rq` 比过 `053820a4` 的 `crates/rtcl-vm/tcl-stdlib/` 与
  `.refer/tcl910/tcl9.1.0/library/`：**逐字节一致**，仅多出 `VERSION`、
  `license.terms`、`zipfs_procs.tcl` 三个文件（后者是 `tclZipfs.c` 内嵌
  脚本的物化）。
- 但仓库里没有东西守住这一点：`judge/gates/tcl-stdlib.sh` 只做行为冒烟
  （约 25 个 `run_both`），没有校验和；它没有接进 `quick-gates.sh`；脚本里
  的错误提示还在引用不存在的 feature 名（`--features tcl91-stdlib`，
  实际叫 `tcl-stdlib`）。
- `54b694f4` 立的规矩是“不修改 9.1 测试/标准库任何文件”。

**做**

1. 生成 `tcl-stdlib/MANIFEST.sha256`（每个文件的哈希 + 上游 tag
   `core-9-1-0`），`tcl-stdlib.sh` 先 `sha256sum -c`，再跑行为冒烟。
2. `tcl-stdlib.sh` 接进 `quick-gates.sh`，修正 feature 名。
3. `zipfs_procs.tcl` 的来源（C 串）在文件头注明并加一条“与
   `tclZipfs.c` 内嵌串逐字一致”的检查脚本。

### G. 解析器

#### G1 五套边界扫描器 `P0（止血）` / `P1（收敛）` `[实测]` [止血已完成 60590400 后续提交] [收敛主体已完成 2026-12-06]

> **实测（2026-12-06，收敛主体 = wave 1 项 1.4）**：`rd/scan.rs` 新建
> 单一规则源（泛型 `ScanSrc`：`&[u8]` 与 `&[char]` 同一循环；skip_braced/
> skip_quoted/skip_comment/skip_command/skip_bracket_script/skip_var_ref/
> skip_var_index + ScanFail{message, offset, end, incomplete}）。
> 六消费点委托：word.rs（parse_cmd_sub/parse_braced_word/parse_dollar
> 的 `${}` 与下标）、completeness.rs（重写为 CommandComplete 语义
> = !incomplete）、expr_check.rs（scan_braced/括臂 + D3 门控 + 注释臂 +
> `$` 脚本律）、expr.rs（collect/braced_var_name）、expr_compile.rs
> （tokenize 三处——清单外的第六套）、misc.rs（scan_var_name/
> run_bracket_script/check_bracket_tree 重写于 skip_command）。
> **对拍出 12 处真分歧并修**（judge/probes/g1_scan_rules_matrix.tcl
> 电池，双引擎 + oracle 逐字节一致）：D1 嵌套 `]` 后非词首；D2 括内
> 注释（主扫描器/subst/expr 预检三处缺）；D3 expr 引号串 `$` 需名字
> 起始才解析（e4 钉形）；D5 括内 `$` 下标吞 `]`（x1 主扫描器曾
> missing )）；D6 词中 `{` 普通（z1/z6）；n6 subst -nobackslashes 不
> 传入 `[...]` 内部；p1a trailing-garbage = 硬解析错非 incomplete；
> n2/n8 缺 `)` incomplete/下标非法字符硬错；ec1 expr 的 `[..]` 内注释
> （tclCompExpr.c:958 直调 ParseCommand）；dd3 expr 括内 `$` 走脚本律；
> g1x/g7x/g8x/g9x 下标 9.1 文法（`(`/引号/花括号 = 硬解析错，主扫描
> 器/subst 的宽宏配对 + jimtcl backtrack 退役——六个旧自钉测试按
> 9.1 改写）。一致性模糊测试三面：expr_check scan_script ↔ 原语
> （语料+probes+变异 6000+ 用例）、expr collect ↔ 原语、is_complete
> 反向律（incomplete ⟹ parse 失败）。**门禁**：workspace 1557/0、
> judge 97/0、probes 540/2（基线内 pkgconfig/var_link）、sweep 0、
> perf-gate 全 ok（解析面 -31%~-60%）、crash-gate 125/7 = master
> 29b6bfde 既有（json/alias/wait 面，与 G1 无关）。

“`[...]` 到哪里结束、花括号/引号/`${}` 怎样配对”这条规则有五份独立实现
（外加 expr 自己的一份变量名扫描）：

| 实现 | 位置 | 说明 |
|---|---|---|
| `rd/word.rs` `parse_cmd_sub` / `skip_braced` / `skip_quoted_in_cmd` / `check_no_trailing_garbage` | `crates/rtcl-parser/src/rd/word.rs:489, 618, 665, 52` | 主扫描器（`startofword` + 开括号栈） |
| `completeness.rs` `is_complete` + 私有 `skip_braces/skip_quotes/skip_brackets` | `crates/rtcl-parser/src/completeness.rs:4-141` | `info complete` / REPL |
| `expr_check.rs` `scan_braced` / `scan_script` | `crates/rtcl-vm/src/types/expr_check.rs:753, 787` | expr 预检；注释同样写着“quoted and braced words start only at word boundaries…`{*}`…” |
| `expr.rs` `collect_bracket_command` | `crates/rtcl-vm/src/types/expr.rs:1046` | 按字符扫描，引号/花括号在任何位置都触发（不跟踪词首） |
| `misc.rs` `subst` 的 `run_bracket_script` / `check_bracket_tail` | `crates/rtcl-vm/src/interp/commands/misc.rs:2250, 2378`（`cmd_subst` 主体约 `:2000-2440`） | `subst` 自己逐字符走 `[...]`，把脚本文本攒进 `String` 再逐命令求值；`d51b370f` 在主扫描器里修的“close-brace 后多余字符”规则这里另有一份 |
| `expr.rs` 的操作数/变量名扫描 | `crates/rtcl-vm/src/types/expr.rs`（`parse_string` 一带） | `${name}` 的花括号配对自己实现 |

窗口内逐个扫描器打补丁的记录：

- `37377425`、`eb75230c`、`f7ab4339`：`${}` 嵌套、八进制溢出、CRLF——
  只落在 `rd/`。
- `d51b370f`：`[...]` 内 `extra characters after close-*` 的优先级 +
  `{*}` 特判 + 续行 `startofword`——`rd/word.rs`。
- `54b694f4`：`collect_bracket_command` 从“字符盲计”改成引号/花括号/转义
  感知——因为它此前一直是对的规则的反面（把字面区里的 `[` 当配对符），
  直到 tcltest 的 Skipped 面才暴露。
- `2ca318c3`：`{*}` 标记检查从 `peek_at`（每次克隆整个 tokenizer 状态）
  改成 `rest()` 字节直查。

- `37377425` 的 `${}` 嵌套只落在 `rd/word.rs`，`subst` 和 expr 的变量名
  扫描没有跟上（见下面的实测）。

**实测：29 个边界用例，5 个与 oracle 不一致** `[实测]`

脚本见附录 A 的 `scanners.tcl`（`info complete` +
`subst -nocommands -nobackslashes` 逐例对拍），三处规则分歧分别落在三套
不同的扫描器上：

1. **`is_complete`（`completeness.rs`）不认识注释，也不跟踪词首**

   ```tcl
   puts [info complete {# say "hello}]     ;# oracle: 1   rtcl: 0
   puts [info complete {llength a"b}]      ;# oracle: 1   rtcl: 0
   ```
   `# {`、`# "`、`# {\n` 三例同样不一致。它把注释里的引号/花括号当成真
   的开始，把词中间的 `"` 当成字符串开头。影响面：`info complete`、
   CLI 的交互式 REPL（`crates/rtcl-cli/src/repl.rs:61` 靠它决定是否继续
   等下一行）、wasm 导出的 `is_complete`（`crates/rtcl-wasm/src/lib.rs:
   272-274`，`www/` 下 12 个页面用它做多行输入）。用户在 REPL 里敲一行
   带引号的注释（`# 这里不用 "fast path`）就会一直停在续行提示符上。
   tty 路径本文没有实测，结论来自 `repl.rs` 的调用点。

2. **`subst` 的扫描器不做 `${}` 花括号嵌套**

   ```tcl
   set {a{b}c} 7
   puts ${a{b}c}                         ;# oracle: 7   rtcl: 7   （主扫描器，已修）
   puts [subst "\$\{a\{b\}c\}"]          ;# oracle: 7   rtcl: Error: can't read "a{b"
   ```

3. **expr 的变量名扫描不做 `${}` 花括号嵌套**

   ```tcl
   set {a{b}c} 7
   puts [expr {${a{b}c} + 1}]            ;# oracle: 8   rtcl: Error: can't read "a{b"
   ```

此前对拍的五段 expr 花括号用例（词中引号、嵌套、转义括号、`#"`）oracle 与
rtcl 一致，所以 G1 原先记的是“今天没有分歧”；补上 `info complete` /
`subst` / 变量名三族之后分歧就出来了。这正是结构问题的表现：同一条规则
修了几遍、漏了几处，没人知道。

**止血**（可以先做）

1. 把 `scanners.tcl` 提交为 `judge/probes/complete_subst_matrix.tcl`，
   进 `judge/probes.sh`——它现在就是红的，正好当基线。
2. `completeness.rs`：在词首且命令起始位置遇到 `#` 时按 Tcl 规则跳到行尾
   （处理注释内的反斜杠续行）；`"` / `{` 只在词首触发子扫描。改完之后
   这个文件就只剩“调用主扫描器并丢弃结果”一层。
3. `subst`（`misc.rs`）与 expr 变量名扫描的 `${}` 配对改成与
   `rd/word.rs` 同一套逻辑（花括号深度计数 + 反斜杠跳字）。
4. 非 TTY stdin 在 EOF 时缓冲区不完整的处理也与 oracle 不同（同一输入
   方式实测）：`printf 'set x {\n' | rtcl` 输出 `missing close-brace`，
   `set x "abc` 输出 `missing "`；oracle 两种输入都无输出（逐行配齐才
   求值，EOF 时剩余缓冲区直接丢弃）。归到 `0a222658` 的 `run_stdin`。

**做**

1. `rd/word.rs` 对外提供“从当前位置跳到一个词 / 一个 `[...]` / 一个
  `{...}` / 一个 `${...}` 的末尾”的无分配 API。
2. `completeness.rs`、`expr_check.rs::scan_script`、
   `expr.rs::collect_bracket_command`、`misc.rs` 的 `run_bracket_script` /
   `check_bracket_tail`、expr 的变量名扫描改为调用它，各自删除。
3. 加一个跨扫描器一致性测试：对 judge 语料 + 模糊生成的脚本，断言
   `is_complete`、`parse_cmd_sub`、`scan_script`、`collect_bracket_command`
   给出相同的边界；再加 `info complete` / `subst` 的 oracle 差分。现有的
   `tools/parse-audit.sh` 就是 oracle vs rtcl 的整文件对拍，但它的矩阵脚本
   A–F 放在仓库外的 `~/src.note/parse-audit/`，脚本里三个路径写死成
   `/home/nzinfo/...`（`tools/parse-audit.sh:17-19`）——换一棵 worktree 或
   换一台机器就跑不了。
4. 把矩阵 A–F 移进 `judge/parse-audit/`，脚本改成相对仓库根的路径，再接进
   `quick-gates.sh`。

### H. 流程与卫生

#### H1 门禁引用率 `P0` `[实测]` [已完成 d00b1362/f55aee1c]

> **实测（2026-12-05）**：8879c8b3 处 all-gates——judge 97/0、crash-gate 132/132、probes 536/1（名单内）、sweep 0 分歧、workspace 1538/0；**7 步同根因红**（`*_SUBS` 缺 cfg：embedded 空输出 rc=1、wasm-lib grep 假绿 rc=0、4 组合、wasm32）→ d00b1362 修复后 quick-gates 13/13（arch0fix）。wasm 面 crash-wasm 52/52 + node test-worker 3/3。Agent.md 提交门槛已改键值清单制。

Agent.md 规定的提交门槛：judge + crash-gate + sweep（双引擎差分，0 新增
DIFF）+ tests + wasm32 构建 + crash-wasm + node test。窗口 76 个提交的说明里：

| 门禁 | 被引用的提交数 |
|---|---|
| judge | 46 |
| probes | 35 |
| workspace 测试 | 31 |
| perf-gate | 13 |
| acceptance | 6 |
| **sweep** | **1**（`eb034cb3`，且那句话是在说“后台 sweep 争抢为假旗来源”） |
| crash-gate | 1（`9c9d72b4`，12-04 的清理提交） |
| crash-wasm | 1（`0f4ca5c5`，JIT） |
| wasm32 | 0 |
| perf-lint | 0 |

12-05 有 27 个提交改了核心执行路径（`interp/vars.rs`、`eval.rs`、`call.rs`、
`registry.rs`、`mod.rs` 或 `commands/*`），包括 `namespace path` 解析、
ensemble 分发改写、`throw` 错误载荷、upvar 重定向、phantom 槽、`run_stdin`。
它们的“门禁”行一律是 `judge 97/0、probes 536/1、workspace 1538/0、perf-gate
rc=0`。双引擎一致性（sweep）和 wasm 面在这批语义改动上**没有证据**。

**做（第一件事）**

1. 在当前 tip 跑 `bash judge/gates/all-gates.sh <tag>`（含 sweep 与
   workspace），以及 `cd crates/rtcl-wasm && ./build.sh && node
   judge/crash-wasm.mjs` 和 node test。结果原样记入 HANDOFF，红的话先修。
2. `Agent.md` 的提交模板把“门禁”行改成固定的键值清单（judge/sweep/
   crash-gate/crash-wasm/node/wasm32/workspace/perf-gate/perf-lint），
   缺项的提交不予合入。

#### H2 验收口径 `P1` `[实测]` `[代码]`

- `tools/acceptance.sh`（39 行）用**默认构建**的 `target/release/rtcl` 跑
  官方 `*.test`。默认构建不带 `--features test-support`，所以依赖
  `testbytestring` 等命令的用例全部 Skipped。`judge/acceptance/burndown.txt`
  里大量整文件 skip：`abstractlist 0/123`、`bigdata 0/113`、`brodnik 0/422`、
  `utf 148/399`、`winPipe 0/56`……首次统计（`369803a8`）是
  total 21859 / skipped 8115。**passed 是对 total 算的，没有扣掉 skip**。
- 176 个文件里 49 个 `ERR`（20 秒超时内没有输出汇总行）。
- 脚本头注释写“rtcl vs oracle”，但 oracle 根本没被调用（`ORACLE_BIN`
  定义后未使用）；`00361f74` 记的 oracle 基线（total 200380）是另外手工
  跑的，与 rtcl 的 total 35387 不可比（rtcl 有 49 个文件贡献 0）。
- `burndown.txt` 是自由文本，不是 `probe-baseline.txt` 那样的机器基线；
  没有回归门。脚本用 `timeout 20`，但每个文件的挂起点没有被自动记录。
- `2bd01e48` 建的 feature 链只在 `rtcl-cli`/`rtcl-core`/`rtcl-vm` 三处；
  `rtcl-wasm`、`rtcl-jit` 没有对应 feature。
- `test_support.rs` 的四个命令只移植了 `tclTest.c` 的一小部分；
  `testbytestring` 把字节塞进 `Vec<u8>` 之后怎么表示成 rtcl 的 `Value`
  需要核实 `[推断]`（rtcl 字符串是 UTF-8 `String`，非法 UTF-8 字节串的
  表示方式本文没有查）。

**做**

1. 验收用 `cargo build --release -p rtcl-cli --features test-support` 的
   二进制；汇总行增加 `runnable = total − skipped` 和
   `passed/runnable`。
2. `burndown.txt` 改成机器可读基线（`file total passed skipped failed
   status`），加一个像 `probes-with-baseline.sh` 那样的门：`failed` 或
   `ERR` 数比基线多就红。
3. 每个文件的 timeout、退出码、最后一行输出写进一个附带目录，挂点可查。
4. 把 oracle 的逐文件汇总也跑出来存档（同一脚本、同一个 `tests/` 目录），
   作为“这条用例在 oracle 上是否可运行”的参照。

#### H3 提交与仓库卫生 `P1` `[实测]`

| 事实 | 证据 |
|---|---|
| 866 文件 / +90634 行的标准库切换夹在标题为 `fix(parser): ${名} 花括号嵌套配对` 的提交里 | `git show --stat 37377425`：597 个 tzdata、127 个 msgs、83 个 encoding、`init.tcl`、`clock.tcl`、`http`…，同提交还有 `package.rs +524`、`interp/mod.rs +211`、`io.rs +119`、`judge/gates/tcl-stdlib.sh`、`tools/cmddoc`、`file5` |
| 仓根杂文件 `file5` 入库 | `37377425`；内容 1 行 |
| `tools/cmddoc/__pycache__/gen_docs.cpython-314.pyc` 入库 | `b5737200`；`.gitignore` 没有 `__pycache__/` |
| 标题为 parser 对齐的提交同时删了 `crates/rtcl-vm/src/stdlib.tcl`（573 行）并“接管停工 agent 的 vendored tcl-stdlib 切换” | `f7ab4339` 的提交说明与 diffstat（19 文件 / +901 −1196） |
| 两个同名提交相隔 53 分钟，第二个回退了第一个的 exports 条件化 | `526cdb52` 与 `61e24b0f`，标题都是 `fix(namespace): import 候选集加 commands 内建 + …` |
| `lremove` 空索引守卫的同一段改动出现在至少 5 个提交的说明里 | `20afd218`、`526cdb52`、`61e24b0f`、`14c3cffd`、`0fa4b43d` |
| 一个标题下混 5 个独立根因 | `8f5701f9`（删 bare 算术命令、`namespace path` 真实现、mathop 导出面、dispatch 编码对齐、浮点比较） |
| 没修到根因的提交 13 分钟后被下一个提交修掉 | `78a1ec6a` → `8f5701f9` ① |
| encoding 选项解析首版有 scoping 错误，26 分钟后重做 | `938a80ed` → `ef42cf47` |
| 仓根有未被 git 跟踪的空目录 `xx/`、`yy/`、`zz/` | `ls -la`（mtime 12-05 05:23） |
| 提交说明引用的探针没有入库 | `4340e01e` / `2e813808` / `f0864c83` 的 ua2/ua4/ua5 电池、`5b56b989` 的 `icu_matrix.tcl`：`git ls-tree -r 053820a4` 全树搜不到。Agent.md 自己警告过“探针放 /tmp 会被会话清理” |
| 入库脚本写死仓库外的绝对路径 | `tools/parse-audit.sh:17-19`（矩阵在 `~/src.note/parse-audit/`，oracle 与 rtcl 二进制路径都是 `/home/nzinfo/...`）；`tools/gen-grapheme-tables.py:10,130` |

**做**

1. `git rm file5 tools/cmddoc/__pycache__/gen_docs.cpython-314.pyc`；
   `.gitignore` 加 `__pycache__/`；找出写 `file5` 的测试，改用临时目录。
2. 提交规范写进 `Agent.md`：一个提交一个根因；标题必须覆盖 diff 的主体；
   超过约 500 行的非数据改动单独成提交； vendoring、数据表、语义改动三者
   不混。
3. 并行 worktree 合并前 `git log --oneline @{u}..` 去重，避免同名提交。
4. 把提交说明里引用但没入库的探针补进 `judge/probes/`（见上表）；
   `tools/parse-audit.sh` 和 `tools/gen-grapheme-tables.py` 的绝对路径改成
   相对仓库根。
5. 行尾混用（窗口前就有）：14 个 Rust 文件是 CRLF，包括
   `rtcl-parser/src/rd/` 的 `cursor.rs`、`token.rs`、`tokens.rs`、
   `token_test.rs`，而同目录的 `word.rs`、`escape.rs`、`mod.rs` 是 LF；
   另有 `completeness.rs`、`rtcl-parser/src/tests/*`、
   `rtcl-parser/examples/token_test.rs`、`rtcl-vm/src/context.rs`。仓库
   没有 `.gitattributes`。多代理并行改同一文件时，行尾不同会造成整文件
   diff 和无谓冲突。建议加 `.gitattributes`（`*.rs text eol=lf`），并在
   没有并行改动这些文件的窗口做一次性的归一化提交。
6. `.cargo/config.toml:1-3` 的 `[target.aarch64-linux-android]` 把 linker
   和 ar 写死成 `/home/nzinfo/android-sdk/ndk/29.0.14206865/...`，换机器
   这个 target 就编不了。改成环境变量（如 `ANDROID_NDK_HOME`）或移到
   未跟踪的本地覆盖文件。
7. 陈旧名字：`tools/cmddoc/gen_docs.py:138, 473` 还在说 `tcl91-stdlib`
   feature（不存在，实际叫 `tcl-stdlib`）；`:171-173` 的来源表指向
   `stdlib_ext.tcl:NN`（已改名为 `rtcl_ext.tcl`，行号也对不上）；
   `interp/registry.rs:161` 的注释同样提到 `stdlib_ext.tcl`。
8. 窗口新增的脚本没有可执行位（`judge/gates/minimal-default.sh`、
   `judge/gates/tcl-stdlib.sh`、`tools/setup-tcl91.sh`、
   `tools/cmddoc/*.py`）。都是用 `bash …` / `python3 …` 调用的，不影响
   使用，统一一下即可。窗口 diff 里有两处文件尾多余空行
   （`commands/mathop.rs:229`、vendored 的 `autoexecok.tcl:285`，后者与
   上游一致，不要动）。
9. `judge/crash-probes/d01_u16_const_pool.tcl`（1.4 MB）、
   `d02_u16_locals.tcl`（1.2 MB）、`d03_u16_word.tcl`（205 KB）是生成的
   压力脚本，却直接进了 git（`7daa6606`，窗口前）。可以让
   `crash-gate.sh` 运行时生成。

#### H4 文档陈旧 `P2` `[实测]`

- `README.md`、`Agent.md`：judge “88/88 语料文件”、探针 “317/437” 或
  “312/437”、tests “1481 个”。提交说明里是 judge 97/0、probes 536/1、
  workspace 1538–1554。Agent.md 的“已知边界”还写着 “rtcl-core 的
  embedded no_std 构建破损”，而 quick-gates 里 `vm-embedded` 已经是绿门。
- `TODO.md` 在 `053820a4` 是 1807 行 / 132 KB（窗口前 1169 行 / 84 KB）。
  「对标迁移」一节从第 7 行到第 799 行，里面混着架构裁定（脚本实现红线、
  pkgconfig 裁定）、每测试文件的 triage 笔记（“error.test 三角 triage
  入档”“clock-ivm DataDir 级联精化定标”）、会话叙事和计数。
- `tclhash.rs:1`、`mod.rs` 多处注释仍以 tclsh 8.6.17 为基准描述钉形。
- `Agent.md:33` 要求“用 `/home/nzinfo/src.note/rtcl-master`（不是
  ~/src.note/rtcl——那是旧检出）”，而 `rtcl-master` 这个目录并不存在，
  实际在用的就是 `~/src.note/rtcl`。新代理照着文档 `cd` 会直接失败。
- `Agent.md` 的提交门槛还写着 “judge 88/88”，提交说明实际用 “judge
  97/0”；两边的分母含义（语料文件数）没变，数字对不上。

**做**

1. README/Agent.md 里的数字改由脚本生成（`judge/run.sh` 等的输出落到一个
   `docs/STATUS.txt`），或者干脆不写具体数字，只写命令。
2. `TODO.md` 拆三份：`docs/ALIGNMENT-SPEC.md`（裁定与长期约束）、
   `docs/ACCEPTANCE.md`（按测试文件的缺口账，可由 acceptance 脚本生成）、
   `TODO.md`（只留可执行的任务）。
3. 修正 `Agent.md:33` 的检出行路径；`gen_docs.py` 里的 `tcl91-stdlib` 与
   `stdlib_ext.tcl:NN` 改成现名（证据见 H3 第 7 条）。

### I. 待核清单 `[推断]`

这些是读提交说明或代码时注意到、但没有验证的点。执行者接手前先证实或证伪。

1. **fileN 通道编号**。`3a3fb37e` 说“oracle 启动时 zipfs 挂载占用
   file3/file4，用户通道自 file5 起”。rtcl 是真的在启动时打开了两个通道，
   还是把计数器偏移了 4？
2. **`vm_exec` dispatch_site 的空 vector 守卫**。`0a222658` 附带
   “scratch 空 vector 守卫（basic-48.7 {*} 展开错误路径曾 panic index out
   of bounds）”。空 scratch 是合法状态，还是不变量被破坏后的遮盖？
3. **`fconfigure -profile` / `-stat`**（`3a3fb37e`）：`-profile tcl8` 是否
   真的影响解码，还是只存值？
4. **`strip_tcl_preserving_lines`**（`crates/rtcl-vm/build.rs`，窗口前就有）：
   按行剥 `#` 注释和缩进，不是 Tcl 感知的——多行花括号字符串里行首的 `#`
   会被抹掉。它只作用于 rtcl 自己的 5 个 `.tcl`。现在有真实 parser 了，
   可以不剥或者用 parser 剥。
5. **`encoding names` 的顺序**（`465fb88d`：“重排至本仓 oracle 构建序”）
   和 `init_special_vars` 的注释“must iterate exactly like tclsh 8.6.17's
   startup”：这两处是不是在按 8.6 的序钉 9.1 的 oracle？
6. **`::tcl::clock::GetDateFields` 的 tzName**：`526cdb52` 把 3 格行的
   tzName 定为空串，注释说 oracle 那里是未定义行为。核对 `tclClock.c`
   里对应的分支。
7. **`Interp::new()` 里的 `auto_index` 副作用**（A5）删掉后 judge 的哪些
   钉形会红。
8. **rtcl CLI 不支持脚本参数**（窗口前就有）：`rtcl -f s.tcl a b` 报
   usage；tclsh 设 `argv0/argc/argv`。官方测试里有用
   `[info nameofexecutable] $::tcltest::testsDir/x.tcl arg` 起子进程的
   用例，`basic.test`、`unixInit.test` 的失败可能与此有关。
9. **acceptance 的通过数被 skip 稀释**（H2）：用 test-support 构建重跑一次，
   看 runnable 的真实通过率。

## 4. 执行顺序

依赖关系：A1 和 C1 的结构方案都依赖 B1（迭代序红线）；A2/A3/A4/A5 的结构
方案是同一件事（§5）。建议分三波。

**第 0 波：止血与取证（低风险，不动架构，建议最先做）**（✅ 全 11 项完成 2026-12-05/06——245b4265..832ee4c1 + 60590400(F1/F2) + 49fbf13b 前 D1/G1 批，见 HANDOFF 各节）

| 序 | 条目 | 动作 |
|---|---|---|
| 0.1 | H1 | 当前 tip 跑 all-gates + crash-wasm + node + wasm32，结果入 HANDOFF |
| 0.2 | H3 | 删 `file5`、`.pyc`；`.gitignore` 加 `__pycache__/`；删重复的 `CMD_TABLE_TEST_SUPPORT` 注册块 |
| 0.3 | A2 | path 臂前置；删父链走查；三段对拍进 probes |
| 0.4 | E1/E2/E3/E6 | 四个被证伪的桩：实现，或改成显式不支持 + `KNOWN_STUBS` |
| 0.5 | D2 | `ENS_REWRITE` 迁到 `Interp` 字段；错误构造即渲染 |
| 0.6 | B1 止血 | `oo_ns_events` 有界化；补 `namespace delete` 的事件钩子；churn RSS 门 |
| 0.7 | C1 止血 | `ns_declared_globals` 清理；三张 `Vec` 旁表换 map + 作用域栈；去重复 `global_note_phantom`；把 §C1 的三组 oracle 语义写成探针 |
| 0.8 | F1/F2 | blob 静态切片（去掉 `Arc` 与每次拷贝）；默认只走内嵌；`Interp::new` 不 `panic!`；发布物门禁 |
| 0.9 | F3 | 当前 tip 跑一次 perf-lint enforce |
| 0.10 | F4 | `MANIFEST.sha256`；`tcl-stdlib.sh` 校验和 + 接门 + 修 feature 名 |
| 0.11 | G1 止血 | `is_complete` 认注释、跟踪词首；`subst` 与 expr 的 `${}` 嵌套；`complete_subst_matrix.tcl` 进 probes；`run_stdin` 的 EOF 处理 |

**第 1 波：机制收口 ✓ 全清**（2026-12-06：1.1 ✓ e21df8bc、1.2 §5 ✓（step-1 冷核 c06a45cf + step-2 统一命令表 34bb3482→43e3440c→4b14b309：B1-a 表 + 枚举切表序 + 三解析器同源 + A4 单表化）、1.3 D1 ✓ 主体 b2671c58→f4af3380+49fbf13b、1.4 G1 收敛主体 ✓（rd/scan.rs 单源 + 六消费点 + 12 分歧修复 + 三面一致性模糊测试）、1.5 F1 余项 ✓ da10f45d+2074f07f（boot 快照 + perf-gate 启动面）、1.6 H2 ✓ abdcd076）

| 序 | 条目 | 动作 |
|---|---|---|
| 1.1 | B1 | 先数 judge 语料里依赖未排序输出的用例数，决定 B1-a / B1-b |
| 1.2 | §5 | 统一命令表与单一解析器（吸收 A1–A5 的结构部分） |
| 1.3 | D1 | argv 契约；`SubCmdSpec` 表；删判别式与字符串手术 |
| 1.4 | G1 | 扫描器收敛 + 跨扫描器一致性测试 |
| 1.5 | F1 | 标准库预编译快照 / 跨 Interp 复用 |
| 1.6 | H2 | 验收改用 test-support 构建；机器基线 + 回归门 |

**第 2 波：结构 ✓ 全清**（进度 2026-12-06：2.1 C1 ✓ 0f87712b→94dca009→ec994bf0（链接 Var 化 + 六张旁表退役——var_link_matrix 60 案钉形、34 红线转绿、五表物理删除 grep 零残留；OO property 结论 = oracle 无此命令，无迁移面，隐藏集留任）、2.2 E4 ✓ 26937fc2（assemble 诚实面——must-be 只列实现集 11 拼写 + K15 立案 + assemble_honest_matrix 探针）、2.3 H4 ✓ c5c2eef5（TODO 拆三份 + README/Agent.md 数字与旧名修正））

| 序 | 条目 | 动作 |
|---|---|---|
| 2.1 | C1 | ✓ 链接 Var 化，删六张旁表（0f87712b→94dca009→ec994bf0——见 §C.变量模型 完成注记） |
| 2.2 | E4 | ✓ 诚实面落地（26937fc2）：must-be 只列实现集 11 拼写 + K15 立案 + assemble_honest_matrix 守卫探针；完整汇编器 = 独立项目 |
| 2.3 | H4 | ✓ 文档拆分（c5c2eef5） |

## 5. 统一命令表（A1–A5 的共同目标）

> **step-2 已落（2026-12-06，34bb3482→43e3440c→4b14b309，B1-a 命令
> 表）**：`Interp::cmd: CommandTable`（interp/cmd_table.rs）= 权威存储
> （procs/commands/ensembles/import_aliases 四 kind 子表——CmdEntry 物理
> 合并留后续融合面）+ 每命名空间 TclTableOwned 增量序表（键 = 尾名，
> insert_find 保位/原位摘链/槽位回收）+ 表世代（cmd_cache 老化代数）。
> 注册/定义/rename/ensemble/import/expose 的写入全走 note_insert/
> note_delete 漏斗（键四表全死才摘链，序表无墓碑）；枚举（info
> commands/procs）直读表序——command_order 账本 + 命令面 tcl_order
> 重放退役（TCL_INIT_CMD_ORDER 保留**序**职责 = 种子序灌表，白名单
> 职责 A1 已退）；A4 候选集单表化（源 ns 序表枚举）；三解析器同源
> = 公共核（dispatch 热链三串 or_else / find_ensemble 八臂 / which
> 手拼臂序全委托；新臂 = ③ 全局回退双形 facet 分组——:: 字面键裸
> 调用 oracle 钉形补口：origin/which/rename `::ghist` 矩阵探针第 10
> 段 + which 尊重 namespace path 钉形）。**step-3（::rtcl 迁移）仍待
> 用户裁定**（A1 面已退——rtcl 扩展 ::rtcl:: 家 + oo_hidden_ns_cmds
> 过滤面照旧，逐位未动）。
> **step-1 注记（2026-12-06，冷路径核 = c06a45cf 已落）**：
> `resolve_command_common`（namespace.rs）= 单一臂序（①当前 ns 限定
> ②path ③全局裸键 ④::foo ⑤abs-simple，每级四表，返回 (键,facet
> 四型)）；lookup_command_key/rename 委托（lookup 契约 = 恒 ::-限定
> 键；rename = 键按注册原形）。**序缺陷修正**：rename 的 path 臂曾
> 插位 bare 之后——双存在案（全局 p + ::z::p + path ::z）oracle
> 钉形 `rename p q` 迁 ::z::p，rtcl 曾错拿全局版（矩阵探针第 9 段
> 守卫）。dispatch 热路径链臂序已对齐（A2 批），同源化随 step-2
> 统一表。
> 原注记：
> 三解析器审计——dispatch（eval.rs）/lookup_command_key（origin/which/
> import）/resolve_command_key（rename）的臂序在 A2 止血后已一致
> （当前 ns → path → 全局），但**臂集仍是超集关系**：dispatch 含
> colon-runs 归一、`::pp` 裸键绝对名、import 链等臂，lookup 缺
> colon-runs/`::pp`，rename 缺 `::set` 剥前缀臂。step-1 = 抽公共核
> `resolve_command_all`（返回 key + facet：Proc/Builtin/Ensemble/
> Alias），三解析器全部委托（各保留自己的 facet 后处理：dispatch
> 的 cmd_cache/JIT 折叠、origin 的链跟进、rename 的 ensemble 键形）；
> 每个臂启用前先 oracle 钉形验证（arm 的新增只允许在「oracle 也
> 解析」的前提下发生——否则不启）。step-2 = B1-a 命令表（枚举序从
> 重放转增量，TCL_INIT_CMD_ORDER/hidden 随 A1 退役）。**step-3 =
> A1 的 ::rtcl:: 迁移【已裁定并落地，2026-12-06】**：用户裁定 =
> 必须 import（0490190d + cf192e4e：28 原生扩展名 + 10 proc 迁
> ::rtcl 全量导出、json 族迁 ::rtcl::json、hidden_commands 集退役、
> ext 测试 feature 门控）。本段旧文「委托可见 vs 必须 import 待裁定、
> 未裁定前 A1 不动」系裁定前的过时注记，留档于此仅作沿革。

**数据**

```rust
struct CmdEntry {
    kind: CmdKind,          // Builtin(fn) | Proc(ProcDef) | Ensemble(EnsDef) | Alias { target }
    flags: CmdFlags,        // EXPORTED | HIDDEN(interp hide)
}
// 每个命名空间一张；键一律是全限定名（"::set" 而不是 "set"）
```

**解析**（唯一入口，照 `tclNamesp.c:2636` `Tcl_FindCommand` 的顺序）

1. 名字以 `::` 开头 → 直接在目标命名空间的表里查；
2. 相对名：当前命名空间的表；
3. 当前命名空间 `commandPathArray` 上的每个命名空间的表；
4. 全局命名空间的表；
5. 都没有 → `namespace unknown` handler → `::unknown`。

没有裸键/`::` 前缀双拼写，没有父链走查。rtcl 现有的 `cmd_cache`（按
`(namespace, name, 表代数)` 缓存解析结果）保留，它只是这个解析器的缓存；
Tier-1 折叠用的 `canonical_builtin_fn` 改为问 `kind`。

**随之一并消失的东西**

- `lookup_command_key`、`resolve_command_key`、`find_ensemble_key`，
  `dispatch_values_resolve` 里的十几段 `or_else`；
- `ns_import` 的四表候选集（A4）；
- 分发器里的 `::tcl::mathfunc::`、`::oo::Helpers`、`::oo::define::` 名字
  特判（A5）——它们变成各自命名空间表里的条目；
- `TCL_INIT_CMD_ORDER` 与 `hidden_commands`（A1），前提是 B1 已让表的迭代序
  可控，且 rtcl 扩展已迁到 `::rtcl::`；
- `MATHFUNC_EXPORTS` 手抄名单——从 mathfunc 表生成。

**双引擎**。字节码 VM 在编译期解析命令（`CmdSite`、内联折叠），树遍历引擎在
运行期解析。两者必须调同一个解析器；sweep 是这条不变量的门。

## 附录 A：探针脚本

`churn.tcl`（B1 的回归门，rtcl 侧用 `-c "$(sed "s/.../set n N/" | paste -sd';')"`）

```tcl
proc rss {} { set f [open /proc/self/statm]; set d [read $f]; close $f; return [expr {[lindex $d 1] * 4 / 1024}] }
oo::class create C { method m {} { set x 1 } }
set n [lindex $argv 0]
set r0 [rss]; set t0 [clock milliseconds]
for {set i 0} {$i < $n} {incr i} { set o [C new]; $o m; $o destroy }
puts "n=$n rss0=${r0}MB rss1=[rss]MB delta=[expr {[rss]-$r0}]MB secs=[expr {([clock milliseconds]-$t0)/1000.0}]"
```

`scanners.tcl`（G1：`info complete` 与 `subst` 的边界差分。29 例里当前 5 例
与 oracle 不一致：`comment-brace-eof`、`comment-brace-newline`、
`comment-quote-eof`、`quote-mid-word-in-cmdsub` 的 `complete`，以及
`dollar-brace-nested` 的 `subst`）

```tcl
set c(lone-open-brace)          "\{"
set c(lone-close-brace)         "\}"
set c(empty-braces)             "\{\}"
set c(escaped-close-in-brace)   "\{\\\}"
set c(escaped-open-in-brace)    "\{\\\{"
set c(open-quote)               "\""
set c(escaped-quote-in-string)  "\"a\\\""
set c(string-closed-cmdsub)     "\"a\[b]c\""
set c(string-open-cmdsub)       "\"a\[b]c"
set c(trailing-one-backslash)   "a\\"
set c(trailing-two-backslashes) "a\\\\"
set c(comment-brace-newline)    "# \{\n"
set c(comment-brace-eof)        "# \{"
set c(comment-continuation)     "# \\\n\}\n"
set c(comment-quote-eof)        "# \""
set c(cmdsub-braced)            "set x \[list \{a\} b]"
set c(cmdsub-brace-open)        "set x \[list \{a\} b"
set c(nested-braces)            "set x \{a \{b \{c\}\}\} y"
set c(nested-brace-missing)     "set x \{a \{b \{c\}\} y"
set c(dollar-brace-nested)      "\$\{a\{b\}c\}"
set c(expand-marker)            "\{*\}\$x"
set c(quote-in-brace)           "set x \{a\"b\}"
set c(brace-in-quote)           "set x \"a\{b\""
set c(brace-in-quote-unclosed)  "set x \"a\{b"
set c(crlf-complete)            "set x \{\r\n\}\r\n"
set c(crlf-open)                "set x \{\r\n"
set c(quote-mid-word-in-cmdsub) "set x \[llength a\"b]"
set c(semicolon-split)          "set a 1; set b 2"
set c(backslash-newline-in-brace) "set x \{a\\\nb\}"
foreach name [lsort [array names c]] {
    set s $c($name)
    set ic [info complete $s]
    set code [catch {subst -nocommands -nobackslashes $s} m]
    puts "$name|complete=$ic|subst=$code|[string map {\n N \r R} [string range $m 0 40]]"
}
```

`leak_var.tcl`（C1：`variable` 声明的数据是否随对象销毁回收）

```tcl
proc rss {} { set f [open /proc/self/statm]; set d [read $f]; close $f; return [expr {[lindex $d 1] * 4 / 1024}] }
oo::class create C { method m {} { variable data; set data [string repeat x 100000] } }
set r0 [rss]
for {set i 0} {$i < 5000} {incr i} { set o [C new]; $o m; $o destroy }
set r1 [rss]
for {set i 0} {$i < 5000} {incr i} { set o [C new]; $o m; $o destroy }
set r2 [rss]
puts "rss0=${r0}MB rss1=${r1}MB (+[expr {$r1-$r0}]MB) rss2=${r2}MB (+[expr {$r2-$r1}]MB)"
```
当前值：oracle `+0MB / +0MB`；rtcl `+4MB / +2MB`（值不泄漏，见 C1）。

## 附录 B：已核实、不要追的“非问题”

| 疑点 | 核实结果 |
|---|---|
| `perf-lint-suppressions.json` 从 28 条涨到 203 条 | 全部来自合并 master 侧（合并提交 `55679ddc` 的第二父 `6fbecf9d` 本来就是 203 条）。窗口自己的提交只新增 5 条内联 `perf-lint:expect`（219 → 222），都在冷路径上，理由具体。**不是问题。** |
| vendored 库被改过 | `diff -rq` 对 `.refer/tcl910/tcl9.1.0/library`：零差异，仅多 `VERSION`/`license.terms`/`zipfs_procs.tcl`。**不是问题**（但缺门禁，见 F4）。 |
| `oo_ns_events` 以外，对象 `variable` 数据在销毁后泄漏 | 实测不泄漏（`leak_var.tcl`）。**不是问题。** |
| 定义 8000 个空 proc 超线性（0.07 → 0.21 → 0.83 s，oracle 0.01 s） | 11-28、12-01 的二进制同样如此。**窗口前就有**，与统一命令表的方向相关，但不是这两天的回归。 |
| `open "|cat > /dev/null" w` 报 `cat: '>': No such file or directory` | Tcl 不经 shell，`>` 原样传给 `cat`，oracle 同样。**不是问题。** |
| expr 的 `[...]` 收集器边界用例（词中引号、嵌套、转义括号、`#"`） | 五段对拍 oracle 与 rtcl 一致。这一族**今天没有分歧**；但补上 `info complete` / `subst` / 变量名三族后另有 5 例不一致，见 G1 |
| `ns_command_path: HashMap<...>` 违反禁用 SipHash 规则 | `interp/mod.rs:44` 把 `HashMap` 别名到了 `FxHashedMap`。**不是问题。** |
| `judge/gates/probe-baseline.txt` 被删 | 只是缩减了 64 行，文件仍在。**不是问题。** |
| `tools/repo-cleanup/0{1,2}-*.sh` 是破坏性脚本 | 默认 `--plan` 只读，`--execute` 在隔离镜像里跑并先导出 bundle，不自动 force-push。一次性运维脚本，跑完可以归档，低优先。 |

## 附录 C：提交分类

**正当，保留**：`0f4ca5c5`（JIT，未审）、`f451041e`（scan 定宽）、
`a7459719`（coroprobe/coroinject）、`0bad1595`（oo Helpers）、`37941051`
（normalize/Unicode 表）、`214677eb`（getbytecode 字节模型）、`b5737200`
（ZipFS 主体）、`eb75230c`（八进制溢出）、`2ca328c3`（`{*}` 字节化）、
`cfeef3d4`（close 半关闭、file tempdir）、`ad99d49e`（string is dict、
corotype、throw）、`cf40fa29`（grapheme）、`26a836bb`（zipfs find 脚本化、
file tail/dirname、glob -types）、`93e077b7`（require 下界）、`6bba4b12`
（throw 载荷）、`0a222658`（run_stdin 主体）、`465fb88d` 与 `f7ab4339` /
`d51b370f` / `37377425` 的 parser 部分、`8f5701f9` 的 ①③④⑤、`697ad11a` 的
①–⑤、`769a7f45` 的 GetDateFields/GetJulianDay*、`5dcc369f` 的 Slot 六操作、
`3a3fb37e` 的 EC 修正与文案、`89f90edf`（perf-gate 本身）。

**adhoc，按条目处理**：A1 → `5dcc369f`（`oo_hidden_ns_cmds`）、`7ec3ba45`、
`431fe17b`、`526cdb52`（debug 迁移方向对，但动因是白名单）；A2 →
`eb034cb3`、`dd6969dc`、`526cdb52`、`61e24b0f`、`8f5701f9` ②、`697ad11a` ⑥；
A3 → `48b16487`；A5 → `5b56b989`（留了死枝）；B1 → `80dec0b4`、`5dcc369f`、
`48b16487`（逆搜钉序）、`465fb88d`（encoding names 重排）；C1 → `6100403e`、
`8c09c18b`；D1 → `65228dd3`、`2e813808`、`f0864c83`、`4340e01e`；D2 →
`55dea0ff`；E1 → `769a7f45`/`65228dd3`；E2 → `6e94d779`；E3 → `e0703274`；
E4 → `790a1c88`；E5 → `369803a8`、`2afc447e`、`48b16487`（info loaded）；
E6 → `3a3fb37e`；F → `37377425`（夹带）、`f7ab4339`（混合提交）；G1 →
`54b694f4`、`d51b370f`、`37377425`（`${}` 嵌套只修了主扫描器）；H → 见 H1–H4。

**文档/数据/杂务**（无 adhoc 发现）：`67ef3621`、`9c9d72b4`、`f1b43043`、
`83f3e91c`、`454cc52a`、`4d37ef49`、`f80ef769`、`4ce1173e`、`0a4ab907`、
`5feecd0c`、`8428b40d`、`cb5bd60f`、`dd1ff4c7`、`d0da8ee1`、`00361f74`、
`14c3cffd`、`0fa4b43d`、`1fea4b74`、`6fcb8b2b`、`01d9fc5a`、`053820a4`。

---

# 第二轮审查（2026-12-07）——第一轮处理的复核、新架构问题、开放 bug 根因

> 这一轮回答三个问题：（1）第一轮的处理是否真的修好了；（2）还有哪些
> 上一轮没看到的架构问题；（3）仍然开放的 bug 在架构上的根因是什么。
> 条目编号用 `N`（新问题）、`X`（执行项），与第一轮的 A–I 不混用。
> 证据等级沿用 §0：`[代码]` / `[实测]` / `[推断]`。

## R0. 范围、基线与方法

- **审查对象**：`053820a4..25c4e85e`，66 个非合并提交（12-05 13 个、
  12-06 53 个）。HEAD `25c4e85e`，工作树干净。
- **实测二进制**：`target/release/rtcl`（12-06 22:38 构建，晚于最后一次改
  `crates/` 的提交 `ec994bf0` 22:30）。它是**裸构建**，不是 test-support
  构建（`strings` 里没有 `testgetplatform`/`testupvar`），所以
  `tools/acceptance.sh` 对它拒跑，本轮**没有重跑完整验收**；R4 的 ERR 复
  扫是逐文件直跑的结果，读数时记住这一点。
- **门禁实测**（12-07 04:37–04:40，load ≈ 4，四个门禁串行）：

| 门禁 | 结果 | 说明 |
|---|---|---|
| `judge/run.sh` | pass=97 fail=0 | 语料只有 97 个脚本，6 秒跑完 |
| `judge/sweep.sh` | total-diffs: 0 | 双引擎一致 |
| `judge/probes.sh` | pass=544 fail=1；known 6 过 / 9 DIFF（共 15） | DIFF 的是 `pkgconfig_probe.tcl` |
| `judge/crash-gate.sh` | 132 runs，125 pass，**7 fail** | 见 R4.4：7 个都是过期探针 |

- **方法**（本轮新增的 instrument，脚本见附录 R-A）：
  1. **带状态的差分模糊**：用固定种子的 LCG 生成操作序列，oracle 与 rtcl
     重放同一序列，比较最终状态（变量值、存在性、数组内容、trace 登记
     与触发日志、`info commands` 全序）。可重放，所以能用 **delta 调试**
     自动把分歧压到最小操作序列。单次 400 步不到 0.1 秒。
  2. **CLI 矩阵**：按 `tclMain.c` 的调用契约逐项对拍（45 个调用形式），外加
     真 pty 驱动的交互对拍。
  3. **验收 ERR 文件逐个重跑**：56 个文件，各取首个错误与崩溃点。
- **对拍模板要改**。第一轮附录里的模板用 `rtcl -c "$2"` 对
  `tclsh <<< "$2"`——`-c` 会回显末命令结果，tclsh 非 tty stdin 不回显，
  所以末命令不是 `puts` 的片段会出假 DIFF。本轮统一改成：脚本写文件，
  oracle 跑位置参数、rtcl 跑 `-f`，外层 `catch` 后 `puts`（附录 R-A.1）。
- 单代理完成，没有构建任何东西，没有改仓库代码。

## R1. 结论速览

1. **第一轮点名的桩和分歧确实修了**（R2.1 逐项复测）。但修法多数是
   “把点例钉绿”，规则没有回到结构上，所以同类输入换个形态就又分歧：
   本轮的手写探针加模糊测试共捞出 **4 处可达 panic、2 个栈溢出、1 个可
   独立复现的死循环、约 40 条语义分歧**，其中大多数落在这一轮刚重写的
   三块机制上（命令表、Var.link、`rd/scan`）。
2. **仓库自己的门禁基本是绿的**（97/0、0、125/7），而 56/176 个官方测试
   文件整体 ERR。差距不在门禁的阈值，在**测试资产的形态**：现有资产全是
   手写点例，没有带状态的随机序列，也没有 oracle 的官方套件在跑。
3. **上一轮漏掉了最大的一块：CLI**。`rtcl` 不是 `tclsh`：tclsh 支持的每
   一种“带脚本文件”的调用形式它都拒绝。这一条同时是官方套件里 6 个文
   件 ERR 的直接原因（N1）。
4. **解析器里有一个自创的语法**（jimtcl 的 `$[expr]`/`$(expr)`），和
   Tcl 9 的空名数组元素语法 `$()` 正面冲突（N2）。
5. **TclOO 的类和对象不在命令表里**（N11）。`namespace path ::oo`、
   `namespace import ::oo::class` 都拿不到命令，`oo.test` 及依赖它的文件
   全部起不来。第一轮 §5 的“统一命令表”漏了这一块。

## R2. 第一轮修复的复核

### R2.1 已确认为真修复

对当前二进制重跑第一轮的分歧用例，以下全部与 oracle 一致：A2（`namespace
path` 次序、父链不走查、import 报错文案）、A1 止血（扩展在 `::rtcl`
下，`namespace import ::rtcl::*` 可用，8 个 proc）、E1（`ConvertLocalToUTC`）、
E2（`loadIcu` 前不注册 icu 命令）、E3（`clock configure -validate` 拒
2 月 30 日、locale 读写）、E6（`chan isbinary` 返回 1）、C1 主干（`upvar`
/`global`/`variable` 链接的读、写、unset、数组元素链接；排除 R3.5 的几
类后 60 个种子 × 400 步有 **57 个最终状态完全一致**，含 trace 触发日志）、
G1 的 29 例手写电池、stdin EOF 残缺缓冲静默、expr/subst 的 `${}` 嵌套、
相对限定名回退、`::tcl::mathfunc::*` 登记 58 个、`::tcl::unsupported::*`
登记。仍在立案的桩只有 K1–K4（icu）和 K15（assemble）。

### R2.2 修复质量的 code review

| 位置 | 评价 | 问题 |
|---|---|---|
| `rd/scan.rs`（548 行） | **好**。无分配的字节级配对原语，`ScanFail` 带 `incomplete` 三态，注释逐条钉到 tclParse.c。 | 只覆盖“括号内部的规则”。`$` 引用名的文法在这里（`skip_var_ref`）和 `rd/word.rs::parse_dollar` 各写了一遍，已经开始漂移：`$(` 两边都不认（N2）。 |
| `completeness.rs::is_complete` | 语义注释对（结果 = `!incomplete`），但顶层循环是**第三个命令游走器**。 | 与 `scan::skip_command` 不是同一份代码，少了三条 oracle 规则（N3）。 |
| `interp/cmd_table.rs` + `resolve_command_common` | 方向对：解析集中到一个函数，返回 `CmdFacet`。 | 仍是四张 kind 子表；所有**变更**命令（`rename`/`hide`/`expose`/`proc`）和部分**查询**命令（`info cmdtype`）绕过它，各自按固定表序摸表（N4）。`import_aliases` 用的是 `std::collections::HashMap`（`cmd_table.rs:31`），`clippy.toml:19` 明令禁用——新文件带 lint 违规进来，因为 perf-lint 不在 quick-gates 里（第一轮 F3 原话）。`is_live` 每次未命中做 12 次探测加一次 `format!`。`TCL_INIT_CMD_ORDER` 还在当序表种子，新内建必漏。 |
| C1 `Var.link` | 主干状态机是对的（见 R2.1）。 | 链接的**创建**没有咽喉：`global`/`upvar`/`variable` 三个命令各自校验；变量核心里 17 处 `.expect()`，其中 7 处是 “array host” 类不变式，用户脚本可达（N5）；trace 分派按名字串匹配（N6）。 |
| F1 `boot_snapshot.rs` | 设计稳：共享编译产物、逐 Interp 重放执行，不克隆状态。 | `[推断]` 跨 Interp 共享的 `Rc<ByteCode>` 如果含 SymId 或内部可变缓存，正确性依赖各 Interp 的 arena 布局逐位相同。`tier1_epoch == 0` 的门是在防这个，但没有测试守它。本轮只做了行为抽查（子解释器在不同时刻创建行为一致），没有读 `ByteCode` 的字段逐个核。 |
| CLI | **第一轮没审**（只在“待核清单 I8”里记了一句“rtcl CLI 不接受脚本参数”，没有升级成条目）。 | 见 N1。这是第一轮审查最大的遗漏。 |
| 门禁 | 数字与 HANDOFF 的自述一致。 | `crash-gate` 的 7 个红项是永久红（R4.4）；`probes-known` 里 15 个有 9 个 DIFF。长期红的门禁等于没有门禁。 |

### R2.3 第一轮标了“已完成”但仍有余量的

- **A3/A5**：`eval.rs::dispatch_values_resolve` 里仍有按名字分派的特判
  （`matches!(cmd_name, "my" | "myclass" | …)`、`ends_with("::my")`、
  `::tcl::mathfunc::` 前缀、`unsupported::` 回退枝）。能跑，但结构没变。
- **D1**：usage 文案出现**子命令名重复**：`gets` 报 `should be "gets gets
  channel ?varName?"`，`zipfs.test` 里 `file volumes` 报 `"file volumes
  volumes name ?arg ...?"`。是拼接 usage 时把子命令名拼了两遍。
- **A1 vs `oo_hidden_ns_cmds`**：用户裁定是“必须 import”（扩展放
  `::rtcl`），但 `::oo::define::property` 仍走“存在但隐藏”的老路，与裁
  定不一致。`[推断]` 需要确认这是不是有意的例外。
- **B1-a**：静态解释器上序表与 oracle 一致，一有增删就不一致（N4.3/4.4）。

## R3. 新发现的架构问题

### N1. CLI 不是 tclsh（P0）

**事实** `[实测]`。按 `doc/tclsh.1` 与 `generic/tclMain.c` 的契约逐项对拍，
45 个调用形式里 36 个 DIFF（附录 R-A.2 的 `cli.py` 30 个全部 DIFF，其中
过半只差 `.tclshrc` 那一行；`cli2.py` 15 个里 6 个 DIFF），真 pty 下 8 个
全 DIFF：

| # | 调用 | tclsh 9.1 | rtcl |
|---|---|---|---|
| 1 | `rtcl script.tcl a b` | 位置参数是脚本，其余进 `argv` | `error: unexpected argument`，退出码 2 |
| 2 | `-encoding utf-8 script.tcl` | 支持 | 不支持，且**非 UTF-8 脚本直接读不了**（`stream did not contain valid UTF-8`） |
| 3 | 脚本参数 → `argc`/`argv` | 正常 | 命令行上没有任何办法让 `argv` 非空 |
| 4 | `-- a b`、`-c x`、`-zz` | 不以 `-encoding` 开头的参数一律进 `argv`，读 stdin | clap 报错退出 2 |
| 5 | 文件不存在 / 是目录 | `couldn't read file "x": no such file or directory`，rc=1 | `Error: cannot read file 'x': No such file or directory (os error 2)` |
| 6 | 脚本里的 `\x1A` | 作为文件结束标记，其后的内容不执行 | 不认 |
| 7 | 脚本跑完之后 | 求值 `exit %d`（被重定义的 `exit` 会再被调一次） | 直接退出 |
| 8 | 非 tty stdin | **不回显**结果 | 每段求值结果都回显（`run_stdin` → `eval_repl_line`，`main.rs:391-395`）。`main.rs:238` 的注释写着“非交互不回显结果”，实现相反 |
| 9 | `-c` | 不是 tclsh 选项 | rtcl 自创；回显结果；错误加 `Error: ` 前缀 |
| 10 | 无参数 + 终端 | 进入交互壳 | 打印一段命令帮助后退出 0；交互要加 `-i` |
| 11 | 无脚本时 | source `~/.tclshrc`（tty 与否都做） | 从不 source；`tcl_rcFileName` 变量设了但没人用 |
| 12 | 交互提示符 | `tcl_prompt1`/`tcl_prompt2` 脚本控制 | 固定 `% ` / `... `，变量被忽略 |
| 13 | 交互输入 | 进 Tcl | `.exit`/`.vars`/`.history` 等点命令被拦截（tclsh 报 `invalid command name ".vars"`） |
| 14 | 运行期 `set tcl_interactive 0` | 关掉提示符与回显 | 无效果 |
| 15 | `-i -q --no-bytecode` | 不是 tclsh 选项 | 占用了 argv 命名空间 |

`-i -q` 模式的基本循环（`% ` 提示、结果回显、错误消息走 stderr、继续执行）
是对的。

**oracle 律** `[代码]`：`tclMain.c:318-332` 只识别 `-encoding NAME FILE`
和“不以 `-` 开头的第一个参数”；`:348-364` 设 `argv0`/`argc`/`argv`/
`tcl_interactive`；`:405` 跑脚本、`:431` `Tcl_SourceRCFile`；stdin 循环
里 `:534` 只有 `is.tty` 才写结果；`:608` 最后求值 `exit %d`。

**rtcl 现状** `[代码]`：`crates/rtcl-cli/src/main.rs:107-131` 是 clap 结
构体，`:149-167` 是分派；`repl.rs` 文档写明行为基准是 **tclsh 8.6.17**，
`docs/REPL-TCLSH-PARITY.md` 也是。CLI 是照 8.6 加自创便利功能做的，没有
按 `Tcl_Main` 移植。

**影响**：shebang 脚本跑不了；仓库里 `$O <<< snippet` 对 `$R -c` 的比较
只对末命令是 `puts` 的片段成立（第一轮附录的模板就是这个问题）；官方套
件里 `io`/`chanio`/`process`/`unixInit`/`exec`/`socket` 六个文件 ERR 的首
个错误就是 `error: unexpected argument '…/tests/cat' found`——测试用
`[interpreter] 脚本 参数` 起子解释器，rtcl 拒绝，测试挂到超时。

### N2. 自创的 `$[expr]`/`$(expr)` 语法与 Tcl 9 空名数组冲突（P0）

**事实** `[实测]`：

```
set (x) 5; puts $(x)     oracle: 5            rtcl: invalid bareword "x" in expression "x"
puts $(1+2)              oracle: can't read "(1+2)": no such variable   rtcl: 3
set x $[list a b]        oracle: $a b         rtcl: invalid bareword "list" …
info complete {$(}       oracle: 0            rtcl: 1
subst {$(}               oracle: missing )   rtcl: 返回 "$("
```

Tcl 9 允许空名数组（`tclParse.c:1447-1487`，注释原文 “Support for empty
array names here”）：`$(x)` 就是 `${}(x)`，`$()` 是数组 `""` 的元素 `""`。
rtcl 的**变量层**已经支持（`set (x)`、`array names {}`、`upvar`、`incr`、
`unset` 都对），坏的是**脚本层**：`rd/word.rs:245` 和 `:274-281` 把 `$[`、
`$(` 接到 `Word::ExprSugar`，当表达式求值。这是 jimtcl 的语法，Tcl 没有，
2026-03-17（`31814c09`）引入，没有 feature 门。仓库自己的标准库、语料、
探针里**零处使用**；只有 `rtcl-parser` 的 40 处单测在钉它。

扫描器模糊（6000 例随机 token 串）239 例分歧里 224 例是这个家族：
`missing )` 108、`invalid character in array index` 78、`can't read "(…)"`
16、`missing close-bracket`（`$([`）19、其余 3。`scan.rs::skip_var_ref:243-245`
和 `parse_dollar` 的名字起始判定都不接受 `(`，只给 `$()` 开了一个特判。

### N3. `info complete` 是第三个命令游走器，缺三条 oracle 规则（P0）

同一轮模糊里 15 例与 `$(` 无关，最小化后三条规则，全部 `[实测]`：

| 最小输入 | oracle | rtcl | 缺的规则（tclParse.c） |
|---|---|---|---|
| `"a\<NL> "` | 1（完整） | 0 | `ParseAllWhiteSpace`（`:678`）：只有 `\<NL>` 是**最后两个字节**才算未完成 |
| `"# c\<NL>"` | 0 | 1 | `ParseComment`（`:966`）：注释以 `\<NL>` 结尾 = 未完成 |
| `"{}["`、`"{}\" \""` | 1 | 0 | 闭合成词后的多余字符是硬解析错，不是 incomplete（`CommandComplete` `:2424` 的结果是 `!incomplete`） |

`completeness.rs:27-130` 的顶层循环与 `scan::skip_command` 是两份代码；
后两条规则在 `skip_command` 里有、在顶层循环里没有。真实求值路径上这三
条都是对的（`eval "# c\<NL>"` 两边一致），只有 `info complete`（以及用
它的 REPL 续行判断）错。

### N4. 命令的变更没有统一咽喉（P0）

四张 kind 子表 + 每个变更命令各自摸表，以下每一条都是 `[实测]`，都压到
了最小输入：

| # | 最小输入 | oracle | rtcl |
|---|---|---|---|
| 4.1 | `proc set {args} {return P}; rename set myset` | `myset` 是 proc，`set` 消失 | **内建 `set` 被挪到 `myset`**，proc 留在 `set`。`interp hide {} set; interp expose {} set` 同病；带 trace 时 `trace info execution set` oracle 报 unknown，rtcl 回 0 |
| 4.2 | `proc a3 {args} {}`、`proc gg {args} {}`、`rename a3 gg` | `can't rename to "gg": command already exists`（`tclBasic.c:3179`） | 静默覆盖，`a3` 消失 |
| 4.3 | `proc a1 {args} {}`、`proc ii {args} {}`、再 `proc a1 {args} {}` | `a1` 保持原表位（排在 `ii` 前） | `cmd_table.rs:119` `note_insert` 先删后插，`a1` 挪到 `ii` 后面。纯序表 churn（只有全局 proc 的定义/改名/删除）40 个种子 **40 个** `info commands` 顺序不同；delta 调试后落在 4.2 和本条两条上 |
| 4.4 | `namespace eval ns [list rename lfilter r]`，`ns::r` 已存在 | `can't rename to "r": command already exists` | 返回成功。内建 `lfilter` 已被删时：覆盖 `ns::r`，全局 proc `lfilter` 从可见表消失；内建还在时：什么都没变，但也返回成功 |
| 4.5 | `namespace eval ns {rename lseq P1}` | `info cmdtype ns::P1` = `native` | 能调用，但 `info cmdtype` 报 `unknown command "P1"` |
| 4.6 | `info cmdtype string`（及另外 13 个内建 ensemble） | `ensemble` | `native`。`misc.rs:1738-1777`：`hit` 闭包探了四张表，判定类型时**不看 ensembles 表**，也不做命名空间解析 |

`cmd_rename`（`proc.rs:1343`）用 `resolve_command_key` 取键，**丢掉了
facet**，然后按 builtins → procs → ensembles → aliases 的固定顺序逐表删。
§5 里“CmdEntry 物理合并”被推迟，于是每个要改命令表的命令都得自己重新
推导一遍“哪个条目是当前可见的那个”。

### N5. 变量链接的创建没有咽喉，变量核心的 `expect()` 用户可达（P0）

**oracle 律** `[代码]`：`tclVar.c:4643-4688` `TclPtrObjMakeUpvarIdx`——
`upvar`/`global`/`variable` 创建链接**全部**经过这一个函数，在那里统一拒
绝“看起来像数组元素”的本地名，报 `bad variable name "x": can't create a
scalar variable that looks like an array element`，errorCode
`TCL UPVAR LOCAL_ELEMENT`。

**rtcl**：三个命令各自实现。以下 `[实测]`：

| # | 最小输入 | oracle | rtcl |
|---|---|---|---|
| 5.1 | `set arr(k) 1; proc p {} { global arr(k) }; p` | `bad variable name "arr(k)"…` | **panic** `vars.rs:462` `array host entry` |
| 5.2 | `set (k) 3; proc p {} { global (k) }; p` | 同上 | **panic**（同上） |
| 5.3 | `proc p {} { global x() }`（`x` 不存在） | 同上 | 静默接受 |
| 5.4 | `namespace eval ns {variable v 9}; proc S {} { upvar 0 ns::v y; set y 88 }; S; set ns::v` | `88` | `9`——相对限定名在 `upvar 0` 下没链上；`::ns::v`、`upvar #0`、`upvar 1` 都对 |
| 5.5 | `proc G {} { global ns::v; unset ns::v; info exists ns::v }` | `0`，之后 `ns::v` 不存在 | `1`，unset 没生效 |

`cmd_global`（`proc.rs:1260-1341`）没有名字合法性检查，元素形的名字带
着值进了 `frame_local_insert`，基名在帧表里没有宿主就 `expect`。
`vars.rs` 里 17 处 `.expect()`，7 处是 “array host” 类；`name(index)` 这种
用字符串编码的元素名在 VM 里被重新拆分 **32 次**（vars.rs 里 22 次）。
`upvar.test` 整文件 ERR 的 panic 就在 `vars.rs:315`（`global_elem_insert`）。

### N6. trace 分派的五条语义分歧（P1，含官方用例）

全部 `[实测]`：

| # | 输入 | oracle | rtcl |
|---|---|---|---|
| 6.1 | `trace add variable foo {read write unset} cb; upvar foo(c) x1; set x1` | 触发 `{x1 c read}`（**upvar-5.4/5.5/5.6**） | 不触发 |
| 6.2 | proc 帧销毁期的 unset trace，回调里 `info level`/`uplevel info vars` | level 1，列出全局变量 | level 2，垂死的帧还在栈上 |
| 6.3 | `array set {} {a 1}; trace add variable (a) read cb; set (a)` | 触发 | 不触发；数组级 `trace add variable {} array cb` 也不触发 |
| 6.4 | `set b 0; trace add variable b array cb; array size b` | 不触发 | 触发两次 |
| 6.5 | `proc cb args {}; trace add variable b write cb`，`b` 不存在 | `info vars` 不列 `b` | 列出 `b` |

`fire_traces(&mut self, base: &str, elem: Option<&str>, op)`（`vars.rs:4315`）
按名字串找 trace 集；空名数组的 `base` 是 `""`，在名字路径上被当成“没有
基名”。

### N7. interp 家族（P1）

`[实测]`：

| # | 输入 | oracle | rtcl |
|---|---|---|---|
| 7.1 | `interp create` → delete → `interp create` | 名字 `interp0`、`interp1`，旧路径 `interp0` 不存在 | **复用 `interp0`**，旧路径解析到新解释器（`$a eval` 返回新解释器的值） |
| 7.2 | `interp create` 后子解释器的 `info globals` | 没有 `argc`/`argv`/`argv0`/`tcl_rcFileName` | 有（父进程的 argv 被拷进子解释器，safe 子解释器同样） |
| 7.3 | `interp create -safe` 的命令集 | 可见 95，隐藏 76 | 可见 98（多 `zipfs`、`history`、`tclLog`），隐藏 19 |

### N8. 包发现走的不是 oracle 的路径（P1）

`[实测]`：`namespace eval ns { package require tcltest 2.5 }` 报
`can't find package tcltest`；在 proc 里、`uplevel #0`、全局层都成功。
`glob //zipfs:/app/tcl_library/*/pkgIndex.tcl`：oracle 列出 7 个，rtcl 报
错；`file exists //zipfs:/app/tcl_library/tcltest/pkgIndex.tcl`：oracle
1，rtcl 0；`auto_path` oracle 多一项 `<inst>/lib`。vendored 的
`tclPkgUnknown`（`crates/rtcl-vm/tcl-stdlib/package.tcl`）靠 glob 扫
`auto_path` 找索引文件，在 rtcl 上走不通，`package require` 能成功靠的是
别的路径，而那条路径对调用上下文敏感。`[推断]` “别的路径”在 Rust 侧的
`package` 命令实现里——这会把 `tclPkgUnknown` 的脚本语义再用 Rust 写一
遍，碰到“脚本实现的不得 Rust 重写”的红线，执行前先确认。官方
`fileSystem.test`、`fileSystemEncoding.test` 的加载序言就是在
`namespace eval ::tcl::test::…` 里 require，所以整文件 ERR。

### N9. 编译产物里的命令身份缓存不失效（P1）

`[实测]` 官方 **proc-7.3**（Bug 729692）：

```tcl
proc ugly::foo {} {
    set i 0
    while {1} {
        if {[incr i] > 3} { proc continue {} {return -code break} }
        continue
    }
    return $i
}
```

oracle 返回 4；rtcl **两个引擎都死循环**。在循环开始前重定义则正常。循环
体已经编译，`continue` 的内建身份在编译期定下，命令表变了之后没人让它失
效。`[推断]` 机制：内建命令的内联分派只看编译期的名字解析结果。同族的
官方用例 `ooProp-3.21`（getter 里 `return -code continue`）、`for-6.17`、
`timer-1.1.2` 在文件上下文里也挂死，单独跑不挂，需要带前置状态去压。

### N10. 测试资产与被测状态空间不匹配（P0，流程）

- 仓库门禁：97 个语料脚本 + 544 个探针 + 132 个崩溃探针，全是手写点例。
  本轮一个 150 行的 Tcl 模糊器，24 个种子里 **12 个让 rtcl panic**（50%）。
- 官方套件 56/176 整文件 ERR（R4），验收依赖 test-support 构建，而当前
  release 二进制不是，`tools/acceptance.sh` 拒跑——验收数字只存在于别人
  机器上 12-06 09:31 的 `burndown.txt`。
- `crash-gate` 的 7 个红项钉的是按迁移裁定已经去掉的东西（`wait`、
  json、裸 `alias`），永久红。

### N11. OO 的类和对象不在命令表里（P0，与 N4 同根）

Tcl 里每个对象、每个类**就是一个命令**，登记在它所在命名空间的命令表
里，所以 `namespace import`、`namespace path`、`rename`、`info cmdtype`
对它们和对别的命令一视同仁。rtcl 的 OO 子系统把它们放在另一张表
（`interp.oo`：`obj_insert`、`creation_order`、`record_ns_insert`，
`commands/oo/mod.rs:184-250`），靠枚举重放让 `info commands` 看得到，
靠按名字特判让全限定调用走得通。`[实测]`：

| 输入 | oracle | rtcl |
|---|---|---|
| `namespace eval ::oo {namespace export}` | `[a-z]*`（`tclOO.c:419`） | 空表 |
| `namespace eval user {namespace path ::oo; class create X}` | `::user::X` | `invalid command name "class"`（`object` 同） |
| `namespace eval user {namespace import ::oo::class; class create X}` | `::user::X` | `invalid command name "class"`（import 不报错，但什么都没导入） |
| `info cmdtype ::oo::class` | `object` | `native`（用户建的类同样） |

这是第一轮 §5“统一命令表”没覆盖到的最后一块，也是 `oo.test` 在
oo-0.6/0.7 就中止的原因（`invalid command name "class"` / `"object"`），
所有依赖 TclOO 的官方文件跟着废掉。

## R4. 开放 bug 的架构根因

### R4.1 官方套件 56 个 ERR 文件（当前二进制逐个重跑）

| 类 | 文件数 | 文件 | 根因 |
|---|---|---|---|
| A. CLI 拒绝传参，测试起不了子解释器，挂到超时 | 6 | chanio exec io process socket unixInit | **N1** |
| B. 崩溃（rc=134） | 5 | coroutine grapheme interp nre upvar | 见 R4.2 |
| C. 挂死（rc=124） | 11 | chan fCmd for http ioCmd ooProp proc timer unicodeNormalize unixFCmd zlib | 见 R4.3 |
| D. 加载期或前半段报错后中止（rc=1，无汇总行） | 18 | clock clock-ivm cmdAH encoding fileSystemEncoding fileSystem init msgcat oo package pkgMkIndex rename safe-stock safe-zipfs tcltest utfext winFCmd zipfs | 见下表 |
| E. 正常退出但没有汇总行 | 7 | clock-no-tzdata httpProxy ooNext2 ooUtil range safe-stock86 tailcall | 没有逐个查；`rtcl: RTCL_TCL_LIBRARY override active` 横幅打在 stderr 上，验收脚本没设 `RTCL_QUIET=1` |
| F. 现在已经能跑出汇总（12-06 之后修好的） | 9 | autoMkindex error execute fileName http11 icu listTypes mathop unicodeProperties | — |

D 类的首个错误：

| 文件 | 首个错误 | 归到 |
|---|---|---|
| clock、clock-ivm | `can't read "::tcl::clock::DataDir"` | K8（clock.tcl 初始化链没移植） |
| fileSystemEncoding、fileSystem | `namespace eval` 里 `can't find package tcltest` | **N8** |
| cmdAH | 首个失败是 `cd ~`：两边都失败，但文案不同——oracle `…: no such file or directory`，rtcl `…: No such file or directory (os error 2)`；之后 1793 例失败 | `cd` 的系统错误文案（其余 POSIX 错误文案两边一致）；1793 例的连锁待查 |
| encoding | `can't read "pos": no such variable`，73 例失败后中止 | 待查 |
| init | `can't read "varname"` | 待查 |
| msgcat | `::msgcat::mcloadedlocales subcommand` 的 usage | **D1 余量**（子命令 usage） |
| oo | oo-0.6/0.7：`invalid command name "class"` / `"object"` | **N11**，整个 oo.test 废掉 |
| package | 151 例失败 | **N8** |
| pkgMkIndex | `invalid command name "Puts"` | 待查 |
| rename | rename-2.1 把内建改名再改回后失败，`unknown` 连锁：`self-referential recursion in "unknown" for command "list"` | `[推断]` 关联 N4，待压 |
| tcltest | 33 例失败后中止（`exec [interpreter] test.tcl -h`） | **N1** |
| utfext | `encoding profiles` 子命令不存在 | 9.1 新子命令未移植 |
| zipfs | usage 文案 `"file volumes volumes name ?arg ...?"` | **D1 余量** |
| safe-stock、safe-zipfs、winFCmd | 没取到首个错误 | 待查 |

注意这批读数来自裸构建：`fileName` 的 `testgetplatform` 之类只在
test-support 构建里有，D/F 两类的个别文件在真验收里的归类可能不同。

### R4.2 崩溃类（5 个文件，全部 `[实测]`）

| 官方用例 | 现象 | 位置 |
|---|---|---|
| coroutine-2.6 `coroutine foo {yield; rename foo {}; yield 1; return 2}` | panic `record` | `commands/coro.rs:388`：协程运行中把自己删掉，记录已销毁还接着用 |
| coroutine-2.4 `return -code 100` 后再调一次 | `catch` 得 0，oracle 得 100 | 同一片：以非 0 码结束后的状态机 |
| nre-4.2 ensemble 映射里的 `tailcall` | 栈溢出 | N9 同族 |
| interp-15.8 `interp transfer` | 栈溢出 | 待查 |
| grapheme `next` 参数个数错之后 | panic | `commands/misc.rs:4727` |
| upvar-5.7（文件上下文） | panic `array host entry` | `vars.rs:315`，**N5/N6.1** |

### R4.3 挂死类

- proc-7.3：已独立复现（**N9**）。
- 其余 10 个文件是“某个用例 FAILED 之后再无输出直到超时”；用
  `tcltest::test` 包装定位到 for-6.17、ooProp-3.21、timer-1.1.2，单独跑
  不挂，要带着前面的状态压。

### R4.4 常红的门禁

`crash-gate` 7 个 FAIL：`b03_alias_loop`（裸 `alias`，9.1 没有）、
`b09_json_decode`/`b10_json_encode`（json 是 rtcl 扩展，oracle 没有）、
`d14_wait`（`wait` 9.1 已移除）。两边解释器对这些命令的行为一致（都报
`invalid command name`），探针钉的是已经裁掉的东西。

### R4.5 已立案未解的桩

`specs/KNOWN-STUBS.md` K1–K15：icu（K1–K4）、clock configure（K5–K8）、
clock scan 校验（K9–K13）、`namespace children ::tcl::unsupported`（K14，
解除条件写着“§5 统一命令表”，即 N4）、assemble（K15）。这些是诚实立案
的，不算新问题；K9–K13 值得注意——Tcl 9.1 的 `clock scan` 在 clock.tcl 里
是脚本，校验没跟过来，执行时别用 Rust 补。

## R5. 执行清单

按“先止血、再改结构”排。每项给证据位置、做法、验收。

| 优先级 | 项 | 做什么 | 验收 |
|---|---|---|---|
| **P0** | X1 CLI 对齐 tclsh | 把 `rtcl-cli` 按 `tclMain.c` 重做：只认 `-encoding NAME FILE` 和位置参数，其余进 `argv`；`argv0`/`argc`/`argv`/`tcl_interactive` 按 `:348-364`；无脚本时 source `tcl_rcFileName`；stdin 循环按 `:445-534`（只有 tty 回显、错误走 stderr 并继续）；脚本模式按 `Tcl_FSEvalFileEx`（编码、`\x1A`、`couldn't read file` 文案、rc=1）；结束时求值 `exit %d`。`-c/-f/-i/-q` 去留是裁定项（R6.2）：默认建议 `-f` 作为隐藏别名保留一个版本，`-c/-i/-q` 删除，`--no-bytecode` 已有环境变量等价物。交互层的点命令和 `... ` 续行提示符要么删，要么在 `REPL-TCLSH-PARITY.md` 里把 oracle 换成 9.1 重新裁定。 | 附录 R-A.2 的 CLI 矩阵全 SAME；pty 对拍 8 例 SAME；`io`/`chanio`/`process`/`unixInit`/`exec`/`socket` 不再因 `unexpected argument` ERR。仓库工具里 `-f` 有 28 处、`-c` 2 处要跟着改。 |
| **P0** | X2 去掉 `$[expr]`/`$(expr)` 语法糖 | 删 `rd/word.rs:245`、`:274-281` 的糖分支和 `try_parse_expr_sugar`；`parse_dollar` 的名字文法改为委托 `scan::skip_var_ref`；`skip_var_ref` 加 `tclParse.c:1450` 的空名数组臂（`(` 直接进下标扫描）；删 `Word::ExprSugar`、`compiler.rs:672`、`eval.rs:1793`；40 处单测改成钉 Tcl 9 的 `$()` 语义。 | N2 的五行全 SAME；扫描器模糊 6000 例 `$(` 家族归零；空名数组上补 `trace`、`global (k)` 的用例。 |
| **P0** | X3 `info complete` 并入 `scan` | 顶层循环改调 `scan::skip_command`（参数化终止符集），补 `ParseAllWhiteSpace`/`ParseComment` 的 `\<NL>` 规则和 trailing-garbage 检查。 | N3 的五个最小输入 SAME；扫描器模糊非 `$(` 分歧归零。 |
| **P0** | X4 命令表统一咽喉 | 新建 `cmd_mutate(resolve(source) → check(target) → unlink(source) → link(target))`，`rename`/`proc`/`hide`/`expose`/import/alias 全部走它。规则：`rename` 目标已存在报错（`tclBasic.c:3179`）；同名重定义保留表位（`:2926` 复用哈希条目——`note_insert` 不要先删后插）；定义即替换遮蔽的内建；`interp hide/expose` 作用于解析到的那个 facet；`info cmdtype` 改调 `resolve_command_common`。`import_aliases` 换 `FxHashedMap`。 | N4 的 6 行 SAME；命令 churn 模糊（40 种子 × 300 步）`info commands` 全序 SAME；`rename.test` 不再 ERR。 |
| **P0** | X5 OO 对象/类入命令表 | `::oo::class`、`object`、`configurable` 以及用户建的每个类和对象，作为真正的命令登记到所在命名空间的命令表（`interp.cmd`），分派走 `resolve_command_common` 的一个 facet；`::oo` 导出 `[a-z]*`；`interp.oo` 只留对象状态，不再兼做命令登记处；删掉 `oo_ns_events` 的枚举重放和 `oo_hidden_ns_cmds`。与 X4 同批做最省事（同一个咽喉）。 | N11 的四行 SAME；`oo.test` 过 oo-0.x；`namespace children ::tcl::unsupported`（K14）随之解除。 |
| **P0** | X6 变量链接统一咽喉 + 清掉可达 `expect` | `global`/`upvar`/`variable` 的创建合并到一个 `make_upvar`，先做 `tclVar.c:4670-4688` 的名字检查；`vars.rs` 里 “array host” 类 `.expect()` 改成返回错误或 debug 断言；相对限定名的链接目标解析归到统一的变量位置解析上。 | N5 的 5 行 SAME；变量模糊（24 种子 × 400 步）零 panic；`upvar.test` 整文件不 panic。 |
| **P0** | X7 trace 分派按 Var 定位 | trace 集挂在 Var 上、按 `(宿主位置, 元素)` 匹配，不按名字串；帧销毁期的 trace 回调在栈回退之后触发。 | N6 的 5 行 SAME；upvar-5.1–5.7 全过。 |
| **P0** | X8 协程与 grapheme 的 panic | `coro.rs:388` 的 `expect("record")`、`misc.rs:4727`。 | coroutine-2.4/2.6、grapheme.test 不崩。 |
| **P0** | X9 把本轮的 instrument 变成门禁 | 见本表下方。 | — |
| P1 | X10 编译产物失效 | 命令表变更（重定义/rename）让相关编译单元失效，或运行期校验内建身份。 | proc-7.3 返回 4；nre-4.2 不溢出。 |
| P1 | X11 interp 家族 | 名字不复用；子解释器不带 `argc`/`argv`/`argv0`/`tcl_rcFileName`；safe 隐藏集按 oracle。 | N7 三行 SAME。 |
| P1 | X12 包发现 | 让 `tclPkgUnknown` 的 glob 路径在 rtcl 上走得通（zipfs 下的 `glob`/`file exists`/`auto_path`），而不是另开一条 Rust 捷径。 | N8 两行 SAME；`package.test`、`fileSystem*.test` 能加载。 |
| P1 | X13 崩溃/挂死的剩余用例 | interp-15.8、for-6.17、ooProp-3.21、timer-1.1.2、chan/ioCmd/zlib/fCmd/unixFCmd/unicodeNormalize/http；`cd` 的系统错误文案。 | 各自最小复现 + 过。 |
| P1 | X14 门禁去常红 | crash-gate 的 4 个过期探针归档到 `crash-probes-known/`；probes-known 的 9 个 DIFF 逐个决定“修”还是“进 KNOWN-STUBS”；验收脚本设 `RTCL_QUIET=1`。 | crash-gate 0 fail 才算绿。 |
| P2 | X15 D1 余量、F3 lint | usage 文案子命令名重复；`cmd_table.rs` 的 std HashMap。 | perf-lint 进 quick-gates。 |

**X9 的具体形态**（本轮验证过是最便宜的杠杆）：把附录 R-A.3 的四个模糊
器（扫描器、变量链接、命令表）入库到 `judge/fuzz/`，每个是“固定种子生
成 → oracle 与 rtcl 各跑一遍 → `cmp` 输出”。不保存 oracle 基线，每次都现
跑（两边加起来不到 1 秒）。再入库 `tools/ddmin.py`，红的时候自动给出最小
操作序列。顺序建议：先把 X1–X8 做掉让它们变绿，再把“绿”钉成门禁。

## R6. 裁定与原则记录

1. **用户（2026-12-07）：** “非交互 tclsh 不回显命令结果，而 rtcl 的 `-c`
   会回显——这也是问题”；“标准 tclsh 形式 `tclsh script.tcl arg1` 和
   `rtcl -f script -- args`——这也是问题，**后面用同一原则判断**”。
   理解为：CLI 与解释器本体适用同一条原则——**与 oracle 9.1 不一致就是
   问题**，包括自创的便利功能。`docs/REPL-TCLSH-PARITY.md` 里以 8.6.17
   为基准记的“有意分歧”（续行提示符、Ctrl-C）需要按 9.1 重新裁定。
2. 待用户裁定：`-c/-f/-i/-q/--no-bytecode` 是否保留为隐藏别名。
3. 第一轮的两条红线不变：脚本实现的函数不得用 Rust 重写；拷贝 oracle 输
   出不算对齐。X11 和 K9–K13 的执行会碰到第一条。

## 附录 R-A：脚本与最小复现

本轮脚本的工作副本在 `/tmp/rtcl-review2/`（审查机器的临时目录，会被清
理），**源码已经原样嵌在附录 R-B**，以那里为准。每个脚本都不到 150 行。

### R-A.1 对拍模板（修正版）

```bash
# 用法：source lib.sh; both '标签' '脚本'   —— 两边都按文件跑，结果用 catch 包一层打印
O=/home/nzinfo/src.note/rtcl/.refer/tcl910/inst/bin/tclsh9.1
R=/home/nzinfo/src.note/rtcl/target/release/rtcl
PF=/tmp/body.tcl
both() { printf 'set code [catch {\n%s\n} r opts]\nputs "$code|[string map [list \\n |] $r]"\n' "$2" > $PF
  o=$(RTCL_QUIET=1 timeout 20 $O $PF 2>&1 | head -8); r=$(RTCL_QUIET=1 timeout 20 $R -f $PF 2>&1 | head -8)
  if [ "$o" = "$r" ]; then echo "SAME $1"; else echo "DIFF $1"; echo "  oracle: $o"; echo "  rtcl:   $r"; fi; }
```

注意：会把核心命令改名的用例（N4.1），`catch` 包装器要在改名之前求值，
否则 oracle 也会因为 `set` 没了自己的包装器出错。带未配对括号的输入用
`bcmp.py`（十六进制传参）。

### R-A.2 CLI 矩阵

`cli.py`（34 个调用形式，stdout/stderr/退出码三项对比）、`cli2.py`（脚本
模式内部行为）、`ptydrive.py`（真 pty，先等安静期再逐行喂）。N1 表里的 15
行就是这三个脚本的输出。

### R-A.3 模糊器

| 文件 | 内容 | 规模 | 本轮结果 |
|---|---|---|---|
| `fuzz_complete.tcl` | 随机 token 串喂 `info complete` 和 `subst -nocommands -nobackslashes` | 6000 例 | 239 DIFF（N2/N3） |
| `fuzz_vars2.tcl` | 变量链接状态机：`set`/`unset`/`upvar`/`global`/`variable`/数组/trace/命名空间删建，22 种操作，最终状态全量 dump | 400 步/种子 | 24 种子 12 panic；排除已知类后 60 种子 57 一致 |
| `fuzz_cmds.tcl` | 命令表 churn：定义/改名/删除/hide/expose/alias/import/命名空间删建，dump `info commands` 全序 | 300 步/种子 | 40 种子 34 DIFF |
| `fuzz_order.tcl` | 纯序表 churn（只有全局 proc 的定义/改名/删除） | 200 步/种子 | 40 种子 40 DIFF |
| `ddmin*.py` | delta 调试：对操作序列逐个删除，目标状态键仍分歧才接受 | — | 每个分歧 1–4 步 |

已知类别的排除靠 `EXCLUDE` 环境变量，修完一类就把对应的排除条件删掉。

### R-A.4 最小复现一览（都是一行，直接贴给执行者）

```
# N1  见 N1 表；最短的两条：rtcl script.tcl a b ；echo 'set x 1' | rtcl
# N2  set (x) 5; puts $(x)            ;  puts $(1+2)          ;  set x $[list a b]
# N3  info complete "a\<NL> " → 1    ;  info complete "# c\<NL>" → 0  ;  info complete {{}[ → 1
# N4.1  proc set {args} {return P}; rename set myset; myset x 1
# N4.2  proc a3 {args} {}; proc gg {args} {}; rename a3 gg
# N4.3  proc a1 {args} {}; proc ii {args} {}; proc a1 {args} {}; lsearch -exact [info procs] a1
# N4.4  proc lfilter {args} {return X}; rename lfilter {}; proc lfilter {args} {return X}; namespace eval ns [list rename lfilter r]
#       （ns::r 已存在：oracle 报 already exists；rtcl 返回成功并覆盖 ns::r）
# N4.5  namespace eval ns {}; namespace eval ns [list rename lseq P1]; namespace eval ns {info cmdtype P1}
# N4.6  info cmdtype string
# N5.1  set arr(k) 1; proc p {} {global arr(k)}; p
# N5.4  namespace eval ns {variable v 9}; proc S {} {upvar 0 ns::v y; set y 88}; S; set ns::v
# N5.5  namespace eval ns {variable v 9}; proc G {} {global ns::v; unset ns::v; info exists ns::v}; G
# N6.1  官方 upvar-5.4/5.5/5.6
# N6.3  array set {} {a 1}; proc cb args {puts fired}; trace add variable (a) read cb; set (a)
# N6.4  set b 0; proc cb args {puts fired}; trace add variable b array cb; array size b
# N6.5  proc cb args {}; trace add variable b write cb; lsearch -exact [info vars] b
# N7.1  set a [interp create]; interp delete $a; set b [interp create]; list $a $b
# N7.2  [interp create] eval {info globals}
# N7.3  interp create -safe → info commands / interp hidden
# N8  namespace eval ns { package require tcltest 2.5 }   ;   glob //zipfs:/app/tcl_library/*/pkgIndex.tcl
# N9  官方 proc-7.3
# N11 namespace eval user {namespace path ::oo; class create X}   ;   namespace eval ::oo {namespace export}
# R4.2  coroutine foo ::apply [list {} {yield; rename foo {}; yield 1; return 2}]; foo
```

## 附录 R-B：脚本源码（本轮用过的 instrument，原样）

> 下面是从审查目录原样拷来的脚本。路径常量按本机写死（oracle
> `.refer/tcl910/inst/bin/tclsh9.1`、被测 `target/release/rtcl`），入库到
> `judge/fuzz/` 时改成相对仓库根。运行方式见 R-A.3 的表：oracle 先跑一遍
> 生成操作序列（`DUMPOPS=文件`），然后两边用 `OPSFILE=文件` 各重放一遍，
> `cmp` 输出。已知类别的排除靠 `EXCLUDE` 环境变量。

### R-B.1 扫描器模糊 `fuzz_complete.tcl`

```tcl
# deterministic differential fuzz: info complete + subst -nocommands -nobackslashes
set seed 20261207
proc rnd {n} { global seed; set seed [expr {($seed * 1103515245 + 12345) & 0x7fffffff}]; return [expr {$seed % $n}] }
set chars [list \{ \} \[ \] \" \\ \# \; \$ x \n { } * \( \) : a \t]
for {set i 0} {$i < 6000} {incr i} {
    set n [expr {1 + [rnd 14]}]
    set s ""
    for {set j 0} {$j < $n} {incr j} { append s [lindex $chars [rnd [llength $chars]]] }
    if {$i % 3 == 1} { set s "# $s" }
    if {$i % 3 == 2} { set s "set x \[$s" }
    set c [catch {info complete $s} r]
    set d [catch {subst -nocommands -nobackslashes $s} r2]
    set ih [binary encode hex [encoding convertto utf-8 $s]]
    set h [binary encode hex [encoding convertto utf-8 $r2]]
    puts "$i|$ih|$c|$r|$d|$h"
}
```

### R-B.2 变量链接模糊 `fuzz_vars2.tcl`

```tcl
# stateful variable-link differential fuzz: generate (oracle) / replay (both) + final state dump
# env: SEED, STEPS, OPSFILE (replay mode: file with one "op|name|other|act" line per step)
set SEED [expr {[info exists ::env(SEED)] ? $::env(SEED) : 1}]
set STEPS [expr {[info exists ::env(STEPS)] ? $::env(STEPS) : 1200}]
proc rnd {n} { global seed; set seed [expr {($seed * 1103515245 + 12345) & 0x7fffffff}]; return [expr {$seed % $n}] }
proc pick {l} { lindex $l [rnd [llength $l]] }
set seed $SEED
array set arr {k init j init}
set a 0; set b 0; set c 0
namespace eval ns { variable v 0 ; variable w 0 ; variable a ; array set a {k 0} }
proc T {n e op} { global tlog; lappend tlog [list $n $e $op [catch {info exists [list $n]} r] $r] }
proc Q {target action val} {
    upvar 1 $target t
    switch -- $action {
        set     { return [set t $val] }
        get     { return [set t] }
        unset   { unset t ; return {} }
        exists  { return [info exists t] }
        names   { return [lsort [array names t]] }
        unsets  { unset -nocomplain -- t ; return {} }
        append  { return [append t $val] }
        relink  { upvar 0 $target u ; return [info exists u] }
        default { return bad }
    }
}
proc G {name action val} {
    global $name
    switch -- $action {
        set     { return [set $name $val] }
        unset   { catch {unset $name} ; return [info exists $name] }
        get     { return [set $name] }
        exists  { return [info exists $name] }
        default { return bad }
    }
}
proc S {a b action} {
    upvar 0 $a x
    upvar 0 $b y
    if {$action eq 1} { catch {set x 77} }
    if {$action eq 2} { catch {set y 88} }
    if {$action eq 3} { catch {unset -nocomplain -- x} }
    return [list [catch {set x}] [catch {set y}]]
}
set ALL {a b c arr(k) arr(j) arr() x() ns::v ns::w ns::a(k) ""}
set OPS {}
if {[info exists ::env(OPSFILE)]} {
    set f [open $::env(OPSFILE)]; set OPS [read -nonewline $f]; close $f
    set STEPS [llength [split $OPS \n]]
} else {
    for {set i 0} {$i < $STEPS} {incr i} {
        set name [pick $ALL]; set other [pick $ALL]
        set op [rnd 22]
        set act [pick {set get unset exists names size unsets append relink}]
        set gact [pick {set unset get exists}]
        set sact [pick {1 2 3}]
        set p1 [pick {{} k j *}] ; set p2 [pick {j l ""}] ; set p3 [pick {read write unset array}] ; set p4 [pick {read write unset array}]
        # EXCLUDE: known bugs kept out of the search (env EXCLUDE=1): op6 = upvar 0 <qualified>, op4 relink, op5 with element-shaped name
        set skip 0
        if {[info exists ::env(EXCLUDE)] && ($op == 6 || ($op == 4 && $act eq "relink") || ($op == 5 && [string match {*(*} $name]))} { set skip 1 }
        if {[info exists ::env(EXCLUDE)] && $::env(EXCLUDE) > 1 && (($op == 5 && [string match ns::* $name]) || ($op == 13 && ($p3 eq "array" || $name in {{(a)} {} x() arr() {}} || $name eq "")) || ($op == 4 && $act in {unset unsets} && [string match ns::* $name]))} { set skip 1 }
        if {$skip} { set i [expr {$i - 1}]; continue }
        append OPS "$op|$name|$other|$act|$gact|$sact|$p1|$p2|$p3|$p4\n"
    }
    if {[info exists ::env(DUMPOPS)]} { set f [open $::env(DUMPOPS) w]; puts -nonewline $f $OPS; close $f }
    catch {unset skip}
}
set tlog {}
set i 0
foreach line [split [string trimright $OPS \n] \n] {
    lassign [split $line |] op name other act gact sact p1 p2 p3 p4
    set v "v$i"
    switch -- $op {
        0  { catch {set $name $v} }
        1  { catch {set $name} }
        2  { catch {unset $name} }
        3  { catch {info exists $name} }
        4  { catch {Q $name $act $v} }
        5  { catch {G $name $gact $v} }
        6  { catch {S $name $other $sact} }
        7  { catch {namespace eval ns [list variable $name]} }
        8  { catch {array unset arr $p1} }
        9  { catch {array set arr [list k $v $p2 $v]} }
        10 { catch {incr $name} }
        11 { catch {array get arr} }
        12 { catch {array exists $name} }
        13 { catch {trace add variable $name $p3 T} }
        14 { catch {trace remove variable $name $p4 T} }
        15 { catch {trace info variable $name} }
        16 { catch {apply {{t} { upvar #0 $t u ; set u 5 }} $name} }
        17 { catch {array names arr} }
        18 { catch {info vars} }
        19 { catch { namespace delete ns ; namespace eval ns { variable v 9 ; variable w 9 ; variable a ; array set a {k 9} } } }
        20 { catch {array names {}} }
        21 { catch {lappend $name $v} }
    }
    incr i
}
# ---- final state dump
set out {}
foreach n $ALL { append out [list V $n [catch {set $n} r] $r [catch {array exists $n}] [catch {array size $n}] [catch {lsort [array names $n]}]] \n }
append out [list G [catch {lsort [array get arr]} r] $r] \n
append out [list E [catch {lsort [array get {}]} r] $r] \n
append out [list X [catch {lsort [array get x()} r] $r] \n
append out [list VARS [catch {lsort [info vars]} r] $r] \n
foreach n $ALL { append out [list TR $n [catch {trace info variable $n} r] [lsort $r]] \n }
append out [list TLOG [catch {lsort $tlog} r] $r] \n
puts $out
```

### R-B.3 命令表 churn `fuzz_cmds.tcl`

```tcl
# command-table churn differential fuzz (generate / replay) + full-order dump
set SEED [expr {[info exists ::env(SEED)] ? $::env(SEED) : 1}]
set STEPS [expr {[info exists ::env(STEPS)] ? $::env(STEPS) : 200}]
proc rnd {n} { global seed; set seed [expr {($seed * 1103515245 + 12345) & 0x7fffffff}]; return [expr {$seed % $n}] }
proc pick {l} { lindex $l [rnd [llength $l]] }
set seed $SEED
proc P1 {args} { return P1 }
proc p2 {args} { return p2 }
namespace eval ns { proc q {args} { return nsq } ; proc q2 {args} { return nsq2 } }
namespace eval ns2 { proc r {args} { return ns2r } }
# name universe: user procs (global), ns procs, imported aliases, a few builtins
set NAMES_U {P1 p2 z3 ns::q ns::q2 ns2::r}
set NAMES_B {lreverse lrepeat lfilter lseq lrtheme}
set NAMES [concat $NAMES_U $NAMES_B]
set OPS {}
if {[info exists ::env(OPSFILE)]} {
    set f [open $::env(OPSFILE)]; set OPS [read -nonewline $f]; close $f
} else {
    for {set i 0} {$i < $STEPS} {incr i} {
        set op [rnd 18]
        set name [pick $NAMES]
        set new [pick {P1 p2 z3 w4 ns::q ns::q2 ns2::r ns::w4 {} ns:: ns2:: ns::p2 lseq lseq2}]
        set pat [pick {{*} * P* p* ns::* ns2::* *q*}]
        append OPS "$op|$name|$new|$pat\n"
    }
    if {[info exists ::env(DUMPOPS)]} { set f [open $::env(DUMPOPS) w]; puts -nonewline $f $OPS; close $f }
}
set i 0
foreach line [split [string trimright $OPS \n] \n] {
    lassign [split $line |] op name new pat
    switch -- $op {
        0  { catch {proc $name {args} { return "def$i" }} }
        1  { catch {rename $name $new} }
        2  { catch {rename $name {}} }
        3  { catch {interp hide {} $name} }
        4  { catch {interp expose {} $name} }
        5  { catch {interp alias {} $name {} $new} }
        6  { catch {namespace import -force $pat} }
        7  { catch {namespace import $pat} }
        8  { catch {namespace forget $pat} }
        9  { catch {namespace eval ns [list proc [namespace tail $name] {args} { return nsdef$i }]} }
        10 { catch {trace add execution $name enter {apply {a {}}}} }
        11 { catch {trace remove execution $name enter {apply {a {}}}} }
        12 { catch {namespace delete ns2 ; namespace eval ns2 { proc r {args} { return ns2r } ; proc w4 {args} { return ns2w4 } }} }
        13 { catch {proc [namespace tail $name] {args} {return top$i}} }
        14 { catch {namespace eval ns [list rename [namespace tail $name] [namespace tail $new]]} }
        15 { catch {namespace eval ns [list interp hide {} [namespace tail $name]]} }
        16 { catch {auto_qualify $name ::} }
        17 { catch {namespace origin $name} }
    }
    incr i
}
# ---- dump
set out {}
foreach n $NAMES {
    append out [list C $n [catch {info command $n} r] $r [catch {info cmdtype $n} r2] $r2 [catch {$n} r3] $r3] \n
}
append out [list CMDS [catch {info commands} r] $r] \n
append out [list PROCS [catch {info procs} r] $r] \n
append out [list HIDDEN [catch {interp hidden {}} r] $r] \n
append out [list NSCMDS [catch {namespace eval ns {info commands}} r] $r] \n
append out [list NSPROCS [catch {namespace eval ns {info procs}} r] $r] \n
append out [list ALIASES [catch {interp aliases {}} r] $r] \n
puts $out
```

### R-B.4 纯序表 churn `fuzz_order.tcl`

```tcl
# pure command-order churn: define / rename / delete global procs and imported ns procs only
set SEED [expr {[info exists ::env(SEED)] ? $::env(SEED) : 1}]
set STEPS [expr {[info exists ::env(STEPS)] ? $::env(STEPS) : 200}]
proc rnd {n} { global seed; set seed [expr {($seed * 1103515245 + 12345) & 0x7fffffff}]; return [expr {$seed % $n}] }
proc pick {l} { lindex $l [rnd [llength $l]] }
set seed $SEED
set NAMES {aa bb cc dd ee ff gg hh ii jj kk a1 a2 a3 ns::p ns::q ns2::p ns2::q}
set OPS {}
if {[info exists ::env(OPSFILE)]} {
    set f [open $::env(OPSFILE)]; set OPS [read -nonewline $f]; close $f
} else {
    for {set i 0} {$i < $STEPS} {incr i} {
        set op [rnd 7]
        set name [pick $NAMES]
        set new "x[expr {$i * 2}][pick {aa bb cc dd}]"
        if {$op == 1 && $i % 5 == 4} { set new [pick {aa bb cc dd ee ff gg hh ii jj kk a1 a2 a3}] }
        append OPS "$op|$name|$new\n"
    }
    if {[info exists ::env(DUMPOPS)]} { set f [open $::env(DUMPOPS) w]; puts -nonewline $f $OPS; close $f }
}
namespace eval ns {}
namespace eval ns2 {}
foreach line [split [string trimright $OPS \n] \n] {
    lassign [split $line |] op name new
    switch -- $op {
        0 { catch {proc $name {args} {return 1}} }
        1 { catch {rename $name $new} }
        2 { catch {rename $name {}} }
        3 { catch {namespace eval ns [list proc [namespace tail $name] {args} {return 1}]} }
        4 { catch {namespace eval ns2 [list proc [namespace tail $name] {args} {return 1}]} }
        5 { catch {namespace import $name} }
        6 { catch {namespace forget $name} }
    }
}
set out {}
append out [list CMDS [catch {info commands} r] $r] \n
append out [list PROCS [catch {info procs} r] $r] \n
append out [list NS [catch {namespace eval ns {info commands}} r] $r] \n
append out [list NS2 [catch {namespace eval ns2 {info commands}} r] $r] \n
puts $out
```

### R-B.5 delta 调试 `ddmin2.py`

```python
#!/usr/bin/env python3
"""delta-debug a replayable op list until minimal: the same state-dump key still diverges."""
import subprocess, sys, os, tempfile
O = '/home/nzinfo/src.note/rtcl/.refer/tcl910/inst/bin/tclsh9.1'
R = '/home/nzinfo/src.note/rtcl/target/release/rtcl'
import importlib.util
F = '/tmp/rtcl-review2/probes/fuzz_vars2.tcl'
OPS = {'set','get','unset','exists','names','size','unsets','append','relink','set','unset','get','exists'}
DESC = {}
def describe(line):
    if '|' in line and len(line.split('|')) == 4:
        op, name, new, pat = line.split('|'); op = int(op)
        return {0: f'proc {name}', 1: f'rename {name} -> {new}', 2: f'rename {name} -> {{}}', 3: f'interp hide {{}} {name}',
                4: f'interp expose {{}} {name}', 5: f'interp alias {{}} {name} -> {new}', 6: f'namespace import -force {pat}',
                7: f'namespace import {pat}', 8: f'namespace forget {pat}', 9: f'proc ns::[tail {name}]', 10: f'trace add execution {name}',
                11: f'trace remove execution {name}', 12: 'namespace delete ns2; recreate', 13: f'proc [tail {name}]', 14: f'ns: rename [tail {name}] -> [tail {new}]',
                15: f'ns: interp hide {{}} [tail {name}]', 16: f'auto_qualify {name}', 17: f'namespace origin {name}'}[op]
    op, name, other, act, gact, sact, p1, p2, p3, p4 = line.split('|'); op = int(op)
    return {0: f'set {name} V', 1: f'set {name}', 2: f'unset {name}', 3: f'info exists {name}',
         4: f'upvar1 {name} -> t; t {act}', 5: f'global {name}; {gact}', 6: f'upvar0 {name}->x, {other}->y; act {sact}',
         7: f'namespace eval ns [list variable {name}]', 8: f'array unset arr {p1}', 9: f'array set arr {{k V {p2} V}}',
         10: f'incr {name}', 11: 'array get arr', 12: f'array exists {name}', 13: f'trace add variable {name} {p3}',
         14: f'trace remove variable {name} {p4}', 15: f'trace info variable {name}', 16: f'upvar #0 {name} -> u; set u 5',
         17: 'array names arr', 18: 'info vars', 19: 'namespace delete ns; recreate', 20: 'array names {}', 21: f'lappend {name} V'}[op]
def run(b, path, env):
    e = dict(os.environ); e.update(env)
    f = globals()['F']
    p = subprocess.run([b] + (['-f', f] if b == R else [f]), capture_output=True, text=True, errors='replace', env=e, timeout=60)
    return p.stdout, p.stderr, p.returncode
def compare(lines, seed):
    path = f'/tmp/rtcl-review2/tools/_ops_{os.getpid()}.txt'
    open(path, 'w').write('\n'.join(lines) + '\n')
    env = {'SEED': str(seed), 'OPSFILE': path, 'EXCLUDE': os.environ.get('EXCLUDE', '')}
    oo, oe, orc = run(O, path, env)
    ro, re, rrc = run(R, path, env)
    if 'panicked' in ro + re:
        raise SystemExit('oracle panicked?! ' + (oe + re)[:300])
    if orc != 0:
        raise SystemExit(f'oracle rc={orc}: {(oe)[:300]}')
    if 'panicked' in re:
        return ('PANIC', re.split('panicked at')[1].strip().splitlines()[0][:80])
    a, b = oo.splitlines(), ro.splitlines()
    if len(a) != len(b):
        return ('SHAPE', f'{len(a)} vs {len(b)}')
    keys = tuple(x.split(' ', 2)[0:2][0] + ' ' + (x.split(' ', 2)[1] if x.startswith(('V ', 'TR ')) else '')
                 for x, y in zip(a, b) if x != y)
    return ('DIFF', keys) if keys else ('SAME', ())
def minimize(lines, seed, want):
    """want: signature predicate on compare() result."""
    def ok(ls):
        try: r = compare(ls, seed)
        except SystemExit: return None
        return r if want(r) else None
    cur = lines
    r = ok(cur)
    if r is None: raise SystemExit('initial sequence does not reproduce')
    changed = True
    while changed:
        changed = False
        i = 0
        while i < len(cur):
            cand = cur[:i] + cur[i+1:]
            if cand and ok(cand) is not None:
                cur = cand; changed = True
            else:
                i += 1
    return cur, ok(cur)
if __name__ == '__main__':
    seed = int(sys.argv[1]); src = sys.argv[2]
    if len(sys.argv) > 3: F = sys.argv[3]
    if len(sys.argv) > 4: OPS = None
    lines = [l for l in open(src).read().split('\n') if l]
    full = compare(lines, seed)
    print('full:', full[0], full[1] if full[0] == 'PANIC' else full[1][:6], f'({len(lines)} ops)')
    if full[0] == 'SAME': raise SystemExit
    if full[0] == 'PANIC':
        want = lambda r: r[0] == 'PANIC'
    else:
        key = full[1][0]
        want = lambda r: r[0] == 'DIFF' and key in r[1]
        print('target key:', key)
    cur, r = minimize(lines, seed, want)
    print(f'minimal: {len(cur)} ops ->', r[0], r[1] if r[0] == 'PANIC' else r[1])
    for i, l in enumerate(cur): print(f'  {i}: {describe(l)}')
    open(f'/tmp/rtcl-review2/min-{seed}.txt', 'w').write('\n'.join(cur) + '\n')
```

### R-B.6 CLI 矩阵 `cli.py`

```python
#!/usr/bin/env python3
"""CLI differential: run oracle / rtcl with identical argv tail + stdin + env; show streams + rc."""
import subprocess, sys, os, tempfile
O = '/home/nzinfo/src.note/rtcl/.refer/tcl910/inst/bin/tclsh9.1'
R = '/home/nzinfo/src.note/rtcl/target/release/rtcl'
T = '/tmp/rtcl-review2/tools'
def run(b, args, stdin=None, env=None, cwd=None):
    e = dict(os.environ); e.update(env or {})
    p = subprocess.run([b] + args, input=stdin, capture_output=True, text=True, errors='replace', env=e, cwd=cwd, timeout=30)
    out = p.stdout.replace(O, 'BIN').replace(R, 'BIN')
    err = p.stderr.replace(O, 'BIN').replace(R, 'BIN')
    return out, err, p.returncode
def show(label, args, stdin=None, env=None, cwd=None):
    o = run(O, args, stdin, env, cwd); r = run(R, args, stdin, env, cwd)
    same = o == r
    print(f"{'SAME' if same else 'DIFF'} {label}")
    if not same:
        print(f"      oracle: out={o[0]!r} err={o[1]!r} rc={o[2]}")
        print(f"      rtcl:   out={r[0]!r} err={r[1]!r} rc={r[2]}")
    else:
        print(f"      both:   out={o[0]!r} rc={o[2]}")
open(f'{T}/s_vars.tcl', 'w').write('puts "argc=$argc argv=$argv argv0=$argv0"; puts "interp=$tcl_interactive script=[info script] name=[info nameofexecutable]"\n')
open(f'{T}/s_noecho.tcl', 'w').write('set x 1; set y 2\n')
open(f'{T}/s_err.tcl', 'w').write('puts out; error boom\n')
open(f'{T}/s_exit3.tcl', 'w').write('exit 3\n')
open(f'{T}/s_shebang.tcl', 'w').write('#!/usr/bin/env tclsh\nputs "hi argv=$argv"\n')
open(f'{T}/s_e1a.tcl', 'wb').write(b'puts A\x1aputs B\n')
open(f'{T}/s_dir_target', 'w').write('set f [open stdout w]; puts -nonewline $f "x"; flush $f; puts stderr "err"; exit 4\n')
rc = tempfile.mkdtemp(); open(rc + '/.tclshrc', 'w').write('puts "RC-SOURCED argv0=$argv0 interactive=$tcl_interactive"; set rcvar 7\n')
E = {'HOME': rc}
mode = sys.argv[1] if len(sys.argv) > 1 else 'all'
if mode in ('all', 'A'):
    show('A1 positional script + args', [f'{T}/s_vars.tcl', 'a', 'b'], '', E)
    show('A2 -encoding utf-8 script', ['-encoding', 'utf-8', f'{T}/s_vars.tcl', 'x'], '', E)
    show('A3 stdin + -- a b', ['--', 'a', 'b'], 'puts "argc=$argc argv=$argv argv0=$argv0 interp=$tcl_interactive"', E)
    show('A4 -c (rtcl flag; tclsh: plain argv)', ['-c', 'expr 1+2'], 'puts "stdin-mode argv=$argv"', E)
    show('A5 unknown option -zz', ['-zz'], 'puts "stdin-mode argv=$argv"', E)
    show('A6 -encoding alone (odd form)', ['-encoding', f'{T}/s_vars.tcl'], 'puts "stdin-mode argv=$argv"', E)
    show('A7 nonexistent script', [f'{T}/nope.tcl'], '', E)
    show('A8 directory as script', [rc], '', E)
    show('A9 relative script path', ['s_vars.tcl', 'q'], '', E, cwd=T)
    show('A10 file with NUL byte', [f'{T}/s_nul.tcl'], '', E) if open(f'{T}/s_nul.tcl','wb').write(b'puts A\x00puts B\n') else None
if mode in ('all', 'B'):
    show('B1 vars in script mode', [f'{T}/s_vars.tcl'], '', E)
    show('B2 no args, non-tty stdin', [], 'puts "argc=$argc argv=$argv argv0=$argv0 interp=$tcl_interactive"\n', E)
if mode in ('all', 'C'):
    show('C1 non-tty stdin: result echo', [], 'set x 1; set y 2\n', E)
    show('C2 non-tty stdin: two commands', [], 'set x 1\nset y 2\n', E)
    show('C3 non-tty stdin: error then continue', [], 'puts one\nerror boom\nputs two\n', E)
    show('C4 non-tty stdin: multi-line proc', [], 'proc p {} {\n  return 5\n}\nputs [p]\n', E)
    show('C5 non-tty stdin: incomplete at EOF', [], 'proc p {\n', E)
    show('C6 non-tty stdin: result of multiline cmd', [], 'expr {1 +\n 2}\n', E)
    show('C7 stdin: exit code', [], 'exit 3\n', E)
    show('C8 stdin: two statements on one line with error mid-way', [], 'set a 1; error x; set b 2\nputs "$a [info exists b]"\n', E)
if mode in ('all', 'D'):
    show('D1 .tclshrc sourced, stdin mode', [], 'puts "rcvar=[catch {set rcvar}] $rcvar"\n', E)
    show('D2 .tclshrc NOT sourced with script', [f'{T}/s_noecho.tcl'], '', E)
    show('D3 .tclshrc NOT sourced: -encoding form', ['-encoding', 'utf-8', f'{T}/s_noecho.tcl'], '', E)
if mode in ('all', 'E'):
    show('E1 script error: streams + rc', [f'{T}/s_err.tcl'], '', E)
    show('E2 exit 3', [f'{T}/s_exit3.tcl'], '', E)
    show('E3 no result echo in script mode', [f'{T}/s_noecho.tcl'], '', E)
    show('E4 shebang + args', [f'{T}/s_shebang.tcl', 'k'], '', E)
    show('E5 \\x1a in file', [f'{T}/s_e1a.tcl'], '', E)
    show('E6 stdout/stderr/exit', [f'{T}/s_dir_target.tcl'], '', E)
    show('E7 script reads stdin', [f'{T}/s_gets.tcl'], 'line-from-stdin\n', E) if open(f'{T}/s_gets.tcl','w').write('gets stdin l; puts "got=$l argv=$argv"') else None
```

### R-B.7 pty 驱动 `ptydrive.py`（`if __name__` 之后的调用段从略）

## 第三轮收敛实测（2026-12-09）

### 覆盖面与门禁数字

| 面 | 数字 |
|---|---|
| R-A.4 最小复现 30 项 | **29/30 逐字节 SAME**（余 N8 计数 8vs7 = vendored 库目录差异） |
| R4.2 崩溃文件 | **0/5**（coroutine/nre/interp/grapheme/upvar 全部正常出汇总；for/ooProp/timer 挂死自愈） |
| X9 四模糊器 | vars2/cmds/order **全 PASS**（20 种子 × 200–400 步）；complete 5999/6000 |
| X9 门禁 | `judge/fuzz/run-fuzz.sh` 入 quick-gates |
| 约束③ | `judge/gates/bench-compare.sh` 入 quick-gates（8 基准 × 结果值核对 + 中位数比值报告） |
| 约束②首批 | `commands/words.rs`（249 行）+ registry 5 entry 删除；`package.rs` pkgIndex 扫描器（130 行）删除 |
| 官方套件 | info 283/288（0 failed）、proc 29/38（0 failed）、subst 70/71（0）、upvar 62/70（0）、switch 144/144、coroutine 40/82（ec=0）、nre 4/29（ec=0）、interp 245/390（ec=0）、oo 168/388（可跑，余 property 编译面）、package 245/403（可跑） |
| 仓库门禁 | judge 97/97、crash-gate 132/132、tcl-stdlib 21/21、rtcl-ir 11/11、rtcl-parser 358/358、rtcl-vm 900/900（-9 = words.rs 单测随约束②退役）、minimal-default clean、perf-lint report 0 |

### 本轮落地的机制面（全部架构级，无按用例特判）

1. **TIP #280 全谱**（info.test 131→283/288，+152）：`ContLineLoc`/
   `clNext`（`ByteCode.cl_locs`/`const_cls` + `LineIndex` 合并物理换行与
   隐形续行）+ `lineLAPtr` 字面量实参溯源栈 + 独立 `CmdFrame` 栈与
   `phys_call_frame`（`framePtr` vs `varFramePtr` 分离）+ `eval`/`uplevel`
   规范列表直发 + `$args` 规范列表化（兼性能：fib24 -41%）。三套数据结构
   逐一对应 tclObj.c/tclBasic.c/tclCmdIL.c。
2. **Error::ControlFlow 拆 `ret_code: i32`**（对位 Interp 的 returnLevel/
   returnCode 双字段）+ proc 边界 Return 解码收口 `decode_proc_return`
   单咽喉（call.rs/JIT 直调/coro resume 三面共用）——替换 `-(ret_level*10+code)`
   脆弱编码（负码/大码算坏）。
3. **`namespace delete` 两阶段**（先全量解析 + NS_DYING 子树拒判，再执行
   删除——tclNamesp.c NamespaceDeleteCmd 同构）+ 命令 delete trace 单次
   触发不变式（注册先消费再触发）。
4. **协程自删正规路径**（`coroutines.get_mut` 两处 expect → 处理
   record 已销毁：截断帧 + 恢复深度 + 返回 yield 值——coro-2.6）。
5. **子解释器 in-flight 删除**：`Restore` 守卫重构（解除链接 + unwind 后
   安全 drop，对位 Tcl_Preserve/Release——interp-16.* tortures）+ `$path
   alias` 传真实路径深度（原恒 `&[]` → alias_target 回环栈溢出——nre-X.1）。
6. **帧销毁 trace 时序**（先弹帧/复原 ns/深度/CmdFrame → 再火 unset
   trace——tclPopCallFrame/TclDeleteVars 序，N6.2）+ 空名数组 trace
   (`split_elem` 开括号位放宽，N6.3)。
7. **子解释器 CLI 全局隔离**（argc/argv/argv0/tcl_rcFileName 不继承——
   Tcl_CreateInterp 律，N7.2）。
8. **N8/N12**：`zipfs.rs` 卷根 exists/is_dir + 分段 `glob_entries`；
   `glob -join` + `-directory //zipfs:`；`package require` 删 Rust 扫描器、
   委托 vendored `::tclPkgUnknown`（约束②）。
9. **N4.3**：`CommandTable::note_reinsert`（重定义摘链 + 桶头重插——
   tclBasic.c:2926 律）；**X4 部分**：`CommandTable::resolve_cmd_type`
   统一命令类型查询（info cmdtype 不再手拼多表探查链）。
10. **N11**：`CmdFacet::Alias` → `cmd.objects` 分派 + import 别名对象身份
    （`namespace import ::oo::class` 走通）。
11. **D1**：`read`/`gets`/`file <sub>` usage 重复命令名清除 + `file volumes`
    补齐。
12. **X3 大半**：`is_complete` 补齐 trailing-garbage-after-close-brace/
    close-quote 一般律（oracle `{}{`/`{}$`/`"a"x` 全 1）、`\`+EOF 与注释
    续行 lone-`\` 律、顶层 `]` 非词终止符律——fuzz_complete 232 diffs → 1。
13. **subst 空名数组**（`${}` braced 名永不带下标 + `$(idx)` Tcl 9 空名
    数组——N2 余量在 subst 面闭合）。

### 余项（下轮领取）

| 项 | 内容 | 规模 |
|---|---|---|
| X3 余量 | `is_complete` 引号扫描 token 级左到右化（引号内 `$(` 硬错先于未闭合引号——1/6000 形）；`skip_quoted` 的 `$` 臂接 skip_var_ref 错误传播（牵动主 parse 同函数，独立批） | 小-中 |
| X4 余量 | **已完成（1aa927f6 merge feat/x4-cmdentry-merge @ fea50a6d）**：CmdEntry {Proc/Builtin/Object/Ensemble/Alias} 单条目物化（五子表物理删除）、40 per-facet 访问器、cmd_mutate/cmd_take/cmd_link 单咽喉（rename 五臂/forget/interp hide/expose 收口）；合并前双 facet 探查实证五注册咽喉互斥；抓出 forget alias_retain × cmd_mutate 早退交互缺陷（钉形测试抓出修复）；行为收口一处向 oracle 靠拢（import -force 覆内建 = 换 facet，Tcl_CreateObjCommand 替换语义，corpus 无此用法全门禁绿）。门禁：unit 903/903、judge 97/97、sweep 0 分歧、crash 132/132、stdlib 21/21、fuzz 四 PASS、chan 42/42、bench 8 项全 OK（fib24 +4.7% < 5% 阈）。注：judge/sweep.sh 本环境坏已修（5ff8097e——uutils timeout 裸 VAR=val 前缀 exit 127 → env(1) 承载；配套架构律 = RTCL_* 实现旋钮自 env 脚本面遮蔽〔cmd_env 三臂 + $env 数组物化单规则〕，两臂 $env(*) 同视）——全 sweep 实测 total-diffs 0，常备门恢复在岗。 | 中 |
| X5 余量 | OO 的 `oo_hidden_ns_cmds` 退役（property 走 oracle 命令表位）；oo.test 余 118（1975a255 合入 feat/oo-mech-families @ 61000b02 后；基线 204，-42% 零回退，254 passed）——六族机制已落 tclOO.c 对应物：forward 解析 scope（lookupNsPtr 调用时解析 + wrongargs ensemble 累计律）34→2、改类全机制 22→0、variable 逐名链接手术（TclOO_Object_LinkVar；20.14 解析层链接咽喉 resolve_loc→follow_flat_key）20→0、TIP 500 私有语境链 20→0、基础面（PkgProvide/EMPTY_NAME/no-visible 裁决/TclOOUnknownDefinition 缩写）28→10、TIP 524 定义链/self 两形/GenerateErrorInfo 改名跟随/info methods -private/-scope/subclasses pattern。余量两轮收敛：feat/oo-mech-families-2 @ c0e2e02e 已合入（540fcd3c，254/118→**291/81**，+37 零回退）——slot 框架 methodtype 级建模（::oo::Slot 类级成员面 + 11 slot 对象 Get/Set/Resolver + MethodKind::Slot 槽操作算法臂）oo-34/32/33 全收 19 块、第三可见性位（internal）+ unknown 核心真表化（objMethods[]/clsMethods[] 声明序单源）oo-17/24 全收 8 块、info 清单机制重写（-all walk 遮蔽位/-scope 精确匹配/撤两处硬编码 hack）、info frame OO 帧（provenance 锚定）+ info coroutine、isa typeof mixin 双边递归。余簇（feat/oo-mech-families-3 @ 25524b94 已合入 3363518b，随 17f96782 推送；**291/81 → 310/62**，+19 零回退）：oo-22 协程语境冻结回放/多词形锚全收、oo-1 毁灭级联/子解释器边界完成码（顺带修 general bug：interp eval 边界 Return 逸出顶层静默 exit 0）、oo-6.16 forward→alias 链（TclInitRewriteEnsemble 同构）、oo-14 mixin/filter 类访问序重写（AddSimpleClassChainToCallContext 递归 + FILTER_HANDLING 状态机）、info frame file 键绝对化、source ENOENT 文案。**oo-1.18.4/5 已收敛（feat/oo-delegate-ctor @ 055aabfe 合入，315/57 +5 零回退）**：委托对象子系统落成（TclOO_Class_Constructor 对位——`<objns>:: oo ::delegate` 委托创建 + MixinClassDelegates 混入 + delegate-ns define 拦截 + 对象级槽存储；路由判据 = 类链用户构造器有无——无 = 直行词锚原样、有 = 构造器形经 next 落委托链，两路汇合同一 oracle 行为）；oracle 钉形 7 组（元类实例律/吞参面/委托补丁一次性/REPETITIOUS/CIRCULARITY/SELF_MIXIN 错误码/帧键）全部逐字节；连带 oo-37.5/37.6/40.1 转绿。**oo.test 现状：315 passed / 57 failed**；余量（下轮任务书候选）：oo::singleton mixin 面、-errorstack 合成帧、::oo::ObjN 跨 interp 全局计数、nextto 内建 usage 角落**fuzz 门立功记录**：新 oo 探针入种子集暴露潜伏扫描归因分歧（close-quote 续行 junk 面，expr 97 vs 原语 308）——已修（8a38aa1a：expr 预检词尾判定镜像原语 is_word_trailer）+ 防回归种子固化；附 queue：VT(0x0b) 词间空白面（rd/scan.rs is_word_trailer/skip_command 与 oracle tclCharTypeTable TYPE_SPACE 的偏差，现不可达，单独立调） | 中 |
| X6/X7 余量 | trace 按 Var 定位（空名数组 base="" 名字路径歧义）；变量 17 处 expect 清点 | 中 |
| X10 | 编译产物命令身份缓存失效（proc-7.3 已过 = loopctl_redefined 落过大半；nre-4.2 余 ensemble configure 重映射） | 小 |
| X11 余量 | N7.1 余量核对（名字不复用已 SAME）；safe 隐藏集 76 项序面（X9 同根哈希序） | 小 |
| X13 余量 | **ERR 第二轮收口（3dc1b76b 合入 feat/err-round-2 @ 3f6ed3b5，7 提交）**：① string_arena.rs:174 非确定性 panic 根因修复（**内存安全级**——cross_alias_dispatch 裸指针 target 上跑别名词 + mid-call `interp delete` = UAF；修法 = oracle Tcl_Preserve/Tcl_Release graveyard 语义移植 + PreserveGuard RAII；interp.test 13 连跑零 panic，crash-gate 扩容 134/134 含新崩溃探针 e2_alias_target_freed）；② zlib 20→8（-flush 设置面 ZlibTransformSetOption 移植/pkgconfig/多流 seek 回退/坏流 bgerror——余 8 块 = miniz-oxide 引擎内部：分块布局字节差/预置字典 FDICT/最后空读边沿，引擎替换级另案）；③ fCmd 整文件 ERR→199/32（CopyRenameOneFile 目录落入/EXDEV 回退/link 三形重写/mkdir/glob 9.1 契约——余 31 块长尾逐条在失败清单）；④ unixFCmd ERR→49/16/13（FIFO stat 挂死 = access(2) 探测替换 open 探测）；⑤ fileN 命名序 = 进程全局 fd 序（GLOBAL_CHANNEL_NAMES 名册 + lowest-free）；⑥ share 同名异本体构造性不可达；⑦ bgerror 缺省分发 proc 在席条件化。**http.test 挂面（自带 httpd + 事件泵）= 环境归因待 A 面后复测**。主体（89d887eb 合入 feat/x13-interp-share @ 61dc4c09）：：共享通道模型（ChanUnit Rc<RefCell> + per-表项 ChanHandlers + detach/share_clone/admit 咽喉 + 事件泵树面化电平语义 + interp share/transfer）与 io 阶段机语义合流（fd 面电平 + 缓冲残料边沿 io-57.1 锁存双律并存）；io-29.35/44.2/44.5/48.3/53.3/53.4 全 PASS、interp 15.x 全绿、ioCmd 0 fail；ERR 全量翻绿提交（open 访问面 TclGetOpenMode 移植/reflected 协议/rand LCG/变换通道/vwait 可等面/Reader EOF 律）。**余 = feat/err-round-2 在岗（正确性优先不计代价）**：zlib 20 块（-flush 面/变换通道 readable 驱动/multi-stream/pkgconfig/7.8 引擎 15 字节差）、fCmd 58 块长尾、unixFCmd/http、**string_arena.rs:174 非确定性 panic（UTF-8 损坏/range 越界，基线 1/3 概率——内存安全级）**、子 interp fileN 命名序（per-table vs fd 全局序）、share 同名异本体替换语义；原 interp transfer 细目：**io.test 推进至 io-44.6（2026-12-09，e31ef1ab）**：套件语境挂死四根因全清——① vwait 停旗相对名读（ns-eval 语境解析到 ::ns:: 旗恒空 → 永等；全局脚本相对≡绝对故旧门禁漏放）；② 非阻塞 gets 汇流律落地（oracle FilterInputBytes：通道窗口全量并入 filter 缓冲 → 行装配无竞窗，无行界 = -1 + blocked 位 + poll 静默兴趣摘除；io-6.56 `{} timeout foobarbaz timeout` 逐字节）；③ read_byte 空-表区分 EAGAIN/EOF——非阻塞不完整多字节序列持留（原形 flush_eof 字节值出字 = \xE7→ç）；④ fconfigure -encoding/-translation 行状态边沿补触发（CHANNEL_NEED_MORE_DATA 清除边）+ chan pending 计 filter 层（16.9 递增钉形）。附带清出：upvar 别名 trace 注册 ns 相对再解析（落帧局部随帧亡零触发——tcltest -match/-verbose 因此失效，已修 + 回归钉）。**挂点两连清（9e94a166）**：io-44.6 refchan 写侧 idle 泵根因 = `namespace upvar` 帧臂缺 degrade_frame_link（写落槽、读走链的二元分裂——variable 命令同律补齐 + 回归钉）；**io-48.3 已翻绿（1fa66ae3）**：管道 EOF 位非阻塞漏落（fill_buf 空表 = 真 EOF，阻塞旗无关——原形子进程退出后父侧 eof 恒假 POLLHUP 热旋）+ fblocked 成功收束面（成功的 gets 摘 EWOULDBLOCK 位）+ 汇流门 EOF 复查——`done {0 1 0 1 0 1 0 1 0 1 0 1 0 0}` 逐字节。**8bd7337f 合入 feat/io-output-stage @ 4aaecdf3（五提交）**：写管线重写为 tclIO.c 9.1 Write() 同构（write_stage_machine：行界分块编码 + output_eol_seq 行界原子翻译 + 满块隐式冲刷 + EOL 位次 savedLF/sawLF 等价物 + CheckFlush 单点裁决 + out_stage + 各面前置排空）——io-2.x/3.x/4.4/5.x 输出阶段机全簇翻绿；buffersize 钳位 [1,1048576]（39.12）；strict EILSEQ 判废面；后台写溢出对称面（emit_overflowable/FlushChannel EAGAIN/close 全队列律/copy_watch 兴趣位/目标强制非阻塞三路还原/bgerror 分发/fcopy argc/fileevent 前缀匹配/io-57.1 边沿/io-7.4 挂死根因）。**io.test 挂点 io-53.5 → io-bug-73bb43fb-4**（越过 53.4-9/54.x/55.1/57.x 全部旧挂点）；基线 25 块翻绿；新暴露 32 块原生缺陷（新达段 ~1900 行首执行）+ 52 基线仍红块 = feat/io-newreach-native 任务书在岗（正确性优先不计代价）。前情：io-44.2（variable 带值声明 write-trace 面——global_insert 裸插旁路 trace 机制，vwait 盯被声明变量永等；触发链 = io-29.35 interp share 不支持 mid-body abort 泄漏子解释器/socket）、io-44.5（|cmd 输入重定向面 << herestring/< file——原形 << 进词表当字面文件名）、io-53.3 体（后台 fcopy 非阻塞律——源通道拷贝期间内部转非阻塞 + pump 三态化 + OsStdin blocked 位；互等死锁解除，面余 line2 回显时序差）。全文件连跑现推至 io-53.4+（后台写溢出编排）；120 失败块 = 语义长尾（io-39.12 buffersize 钳位、io-4.x 输出翻译、io-5.x CheckFlush 行缓冲等）。 | 中 |
| X14 余量 | probes-known 9 DIFF 逐个裁定；acceptance 脚本 RTCL_QUIET=1 | 小 |
| X15 余量 | split 转发 usage 头全面普查（本轮修 read/gets/file 三处，同族剩余摸排） | 小 |
| 约束② clock.rs | **裁决 A 执行完毕（9f612c68 合入 feat/clock-rs-retire @ 445c5c68）**：时区链退役（libc-TZ 删除 → GetSystemTimeZone/SetupTimeZone 钩子 + TZData 表；:localtime mktime 形保留 = ConvertLocalToUTCUsingC）、locale 链退役（msgcat/EnterLocale/mcget/LocalizeFormat 三钩子）、引擎逐字节对齐（format/scan/add = tclClock.c/tclDate.c/tclClockFmt.c C 侧对应物；闰日 base 构图以 oracle 实跑裁定）、getenv 钩子真实现（env 遮蔽面单源）、通用裸名解析律（非 clock 族七家证明）、预存 clock_month_day day≥60 移植错修正；新门 judge/clock-gate（oracle-vs-rtcl 全套对拍 harness）——clock.test 83.2% 对拍（7281/8771；oracle 8763/8771）。**余差 1482 面 = feat/clock-retire-2 在岗（msgcat idx-tree 缓存序 / tclGetDate.y lexer 数字域整 port / %E 长尾 / DST-hole 相对秒中转 / debug 构建 tm::path 半初始化缺陷——正确性优先不计代价）** | 中 |
| 约束③ 深化 | bench-compare 已落（8 基准）；perf 预算线（比值红线）另案 perf-gate 接入 | 小 |

```python
#!/usr/bin/env python3
"""Drive a shell in a real pty: wait for a quiet period, send lines one by one, capture everything."""
import os, sys, time, select, subprocess, signal, fcntl, termios, pty
O = '/home/nzinfo/src.note/rtcl/.refer/tcl910/inst/bin/tclsh9.1'
R = '/home/nzinfo/src.note/rtcl/target/release/rtcl'
def drive(cmd, lines, env=None, settle=0.6, idle=0.5, total=8.0):
    e = dict(os.environ); e.update(env or {}); e.setdefault('TERM', 'xterm')
    master, slave = pty.openpty()
    def pre():
        os.setsid()
        fcntl.ioctl(slave, termios.TIOCSCTTY, 0)
    p = subprocess.Popen(cmd, stdin=slave, stdout=slave, stderr=slave, env=e, preexec_fn=pre, close_fds=False)
    os.close(slave)
    buf = b''
    def read_for(sec):
        nonlocal buf
        end = time.time() + sec
        while time.time() < end:
            r, _, _ = select.select([master], [], [], 0.05)
            if r:
                try:
                    d = os.read(master, 65536)
                except OSError:
                    return False
                if not d: return False
                buf += d
        return True
    read_for(settle)
    for l in lines:
        try: os.write(master, l.encode() + b'\n')
        except OSError: break
        read_for(idle)
    t0 = time.time()
    while time.time() - t0 < total and p.poll() is None and read_for(0.2):
        pass
    if p.poll() is None:
        try: os.write(master, b'\x04')  # EOF
        except OSError: pass
        try: p.wait(timeout=3)
        except subprocess.TimeoutExpired:
            p.kill(); p.wait()
    read_for(0.3)
    os.close(master)
    return buf.decode('utf-8', 'replace').replace('\r', ''), p.returncode
def show(label, lines, env=None, args=None):
    o = drive([O] + (args or []), lines, env); r = drive([R] + (args or []), lines, env)
    same = o == r
    print(f"{'SAME' if same else 'DIFF'} {label}")
    print(f"      oracle: {o[0]!r} rc={o[1]}")
    if not same: print(f"      rtcl:   {r[0]!r} rc={r[1]}")
```

## 第四轮收敛实测（2026-12-10）——io.test 挂面清零

### 门禁数字（全合并 master 实测）

| 面 | 数字 |
|---|---|
| io.test | **480 passed / 403 skipped / 1 failed**（起点：22 失败块 + 全文件连跑 10 分钟超时挂死） |
| judge / sweep | 97/97、total-diffs 0 |
| crash / stdlib / chan | 134/134、21/21、42/42 |
| unit / oo / clock | rtcl-vm 904/904、oo 315/57（不回退）、clock-gate pass=3 fail=0 |
| fuzz / bench | 四 PASS（plain 构建）、8 基准 OK |

### 本轮落地的机制面（全部对照 tclIO.c/tclMain.c/tclEvent.c，非按用例特判）

1. **stdin 脚本循环走 stdin 通道**（tclMain.c :445-534 `Tcl_GetsObj` 对位）：
   `run_stdin_loop` 原直读 OS fd，与 Tcl stdin 通道（OsStdin）双读者争
   `std::Stdin` 全局锁 → 子进程脚本 `fileevent stdin readable` 永不出队
   （io-53.9/53.10 挂死）。
2. **多向 fcopy**：`BUSY_STATE` 方向律（csPtrR/csPtrW）——读/puts/chan copy
   只与同方向占用冲突；拷贝泵每趟逐任务各推一步（原 LIFO+首个 Pending
   即 break → 先入队那路饿死热旋）。
3. **错误状态生命周期**：read 错误 -data 随错误消费即清（2 参 catch 也
   消费）；try 在体错误处快照 (raised, ::errorCode)，finally/handler 后
   重抛前恢复（命令分派每条复位 err_code_raised 会冲掉）；seek origin
   唯一前缀（`cur`）。
4. **编码面**：表编码（shiftjis 等）strict 增量判废；写 profile 判废单源
   到阶段机（strict 前缀入 stage 后 EILSEQ、tcl8/replace fallback）；
   `\x` 恰两位（expr 字面量 + subst 模板原形收满 8 位）；`-translation
   binary` 连带 encoding 已在位。
5. **eofchar**：[Bug 930851]——命中不消费该字节（位置停在 eofchar 前）、
   改 eofchar 复位 EOF/BLOCKED/编码 START 位。
6. **EOF 逻辑位**：eof 命令在 filter 缓冲非空时报 0；读入口清旗重试
   （[Bug 5adc350683] 新数据可读）；非阻塞汇流预读 EOF 只在缓冲含完整
   行界时清旗（无行界尾巴=EOF 前最后一行，须保留 EOF 收束）。
7. **gets 不冲写**：Tcl_GetsObj/Read 不调 FlushChannel（io-36.1.1）。
8. **reflected 通道**：非阻塞 gets 无行界=空串 HOLD（33.11-13）；同步
   copy 先消费 read_buf 残料再拉 handler、错误带通道名、EAGAIN 作阻塞
   信号重试、reflected 写目标走 handler（53.13-17）；pending input 计残料。
9. **标准流**：OsStdout/OsStderr 落 fd 层 O_NONBLOCK + 溢出队列 +
   watch_fds/poll_readiness（后台 fcopy 目标强制非阻塞时写溢出可续传）；
   退出 TIP#398 只冲刷阻塞通道；TcpChannel close 切回阻塞全量排空。
10. **事件循环**：vwait 停止旗按调用序号独占（嵌套 vwait 各自独立，
    tclEvent.c VwaitVarProc 对位）；处理器调用深度跟踪——handler 内可重入
    vwait/update 时缓冲 ready 面照常再通知（tclTimerProc 律），处理器外
    保持边沿一次律（io-57.1）。

### 余项

| 项 | 内容 | 归因 |
|---|---|---|
| io-60.1 | 非法 UTF-8 字节串写 stdout 应"前缀+EILSEQ" | **字节数组对象身份**：Tcl 9 的 Tcl_Obj 有 byte-array/string 双表示；rtcl Value 仅 UTF-8 串，`\xE2`/binary 读入被记为 U+00E2，写出时无法区分"原始字节"与 Unicode 字符。需 Value 级 byte-array rep（架构项） |
| zlib 余 8 块 | miniz-oxide 引擎内部分块布局/预置字典 | 引擎替换级（前轮已归档） |
| fCmd/unixFCmd 长尾 | 逐条失败清单 | 前轮已归档 |
| oo 余 57 | singleton mixin/-errorstack/跨 interp ObjN 计数/nextto usage | 前轮已归档 |
| clock 余差 | msgcat idx-tree/tclGetDate lexer 数字域/%E/DST | 前轮已归档 |
| socket 阻塞 connect 事件泵 | io-29.34 类（Tcl_OpenTcpConn 在 connect 等待中泵事件） | Tcl_OpenTcpClient 嵌套事件循环对位，本轮未展开 |

## 第五轮（2026-12-10）——zlib 预设字典 + miniz_oxide fork/vendor

### 变更

- **fork/vendor**：`coreseekdev/miniz_oxide` 分支 `rtcl-dictionary`
  （base b28c237 / 0.9.1）新增预设字典支持，vendor 至
  `vendor/miniz_oxide`（workspace 改 path 依赖）：
  - `CompressorOxide::set_dictionary`（deflateSetDictionary 语义：LZ
    历史 + 哈希链 + code_buf_dict_pos 对齐）；
  - `InflateState::set_dictionary`（窗口预置 + 距离历史；
    FINISH-first-call 直接输出路径在预置时禁用）；
  - `DecompressorOxide::set_dictionary_history`（State::Start 不再遮蔽
    预置历史）。
  - 同时把 0.8.9 → 0.9.1（>0.8.4，无 Rust 1.81 压缩性能回归问题）。
- rtcl zlib 面：压缩侧 -dictionary 真正使用字典历史；解压侧 FDICT
  头识别/剥离 + 引擎窗口预置；`fconfigure -dictionary` / `put
  -dictionary` 均落入引擎。

### 门禁

zlib.test **64/8 → 68/4**（8.5/8.8/8.9/8.10/8.11/8.12/8.13/8.14/8.15
诸字典面全绿）；其余全部原生门禁不回退：judge 97、sweep 0、crash
134、stdlib 21、chan 42、io 481/0、unit 904、oo 315/57、clock 3/0、
fuzz 4 PASS、bench 8 OK。

### 余项

| 项 | 内容 | 归因 |
|---|---|---|
| zlib 余 4 | zlib-7.8 / 12.1 / 12.2 / 8.16：压缩字节长与 oracle（系统 zlib）差 1–15 字节 / 8.16 比例差 0.65% | **deflate 算法输出布局**：miniz_oxide 与 zlib 的块划分/lazy 匹配不同；解压内容全等。需移植 zlib deflate 或换 zlib 兼容引擎（另案） |
| **wasm32 构建** | `cargo build -p rtcl-wasm --target wasm32-unknown-unknown` 在 **7b544a2d（合并基）即 73 错**（非本轮引入）：`commands/mod.rs:24` clock_date cfg 泄漏 17 处；`std::os::unix` 直用散在 channel/vars/vm_exec/oo/zlib 等 | 既有门禁缺口（Agent.md quick-gates 含 wasm32，实际长期红）；单独立项修复 |
