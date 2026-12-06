# ARCH-TODO — 架构清欠清单（2026-12-04/05 提交审查）

> 本文是审查产物，不是变更记录。每一条给出：证据（钉在提交 `053820a4` 的
> `文件:行`、oracle 对拍脚本与输出）、为什么是 ad hoc、目标架构、落地步骤、
> 守卫。执行者按 §4「执行顺序」领取；做完一条，在标题后标
> `[已完成 <commit>]`，并在条目末尾追加「实测」小节（跑了哪些门禁、数字多少）。
>
> 注意：`ARCH-TODO.md` 被 `.gitignore:25` 的 `*.md` 规则忽略（未进白名单）。
> 要让其他 worktree 的代理看到，需要在 `.gitignore` 追加 `!ARCH-TODO.md` 并提交。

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
