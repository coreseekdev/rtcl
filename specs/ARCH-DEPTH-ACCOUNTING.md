# 架构分析：求值深度记账的三计数器缺陷与统一设计（2026-11-30）

## 1. 缺陷陈述（架构级）

rtcl 的递归/重入防护由**三套并行计数器**承担，各自独立门限（同为
`max_call_depth`），各自计数不同重入子面：

| 计数器 | 递增面 | 门位置 |
|---|---|---|
| `call_depth` | proc 调用（call_proc）+ 内建分派括号（dispatch_site/call/dynamic） | call.rs 两处 |
| `eval_depth` | `Interp::eval` 调用（eval 内建/eval_tagged/EvalScript…） | eval_impl 入口 |
| `nest_depth` | `enter_nested` 面（词内括号/EvalScript/数组 trace 触发…） | enter_nested |

**缺陷一：三计数器各自为政，无单一权威。** 复合链（如 ::unknown 自
引 → namespace eval → uplevel → 递归）每逻辑层消耗原生栈 = 各子面
成本之和，但三个计数器各只计一个子面——**没有任何计数器能约束复合
链的原生栈消耗**。实证：b01 复合面在自限 40000 层内栈溢出
（RTCL_NO_LIMITS 下；子面单测 458–970B/层）；移除任一计数器的门
（6e 后置批的 enter_nested 门移除实验）即 b01/b02 栈溢出 abort——
该面终止依赖的是 nest 门按其计数速率的**巧合**截停，非设计保证。

**缺陷二：层数记账与原生栈防线耦合。** `call_depth` 身兼两职：递归
层数记账 + 每分派括号的原生栈防线（dispatch_dynamic/call/site 三处
分派括号 +1）。步骤 6 的 eval/uplevel 豁免实验移除记账即同时移除栈
防线 → 诊断模式（no-fuse 逐 eval 重建）下 31 语料面崩（深层 eval 链
失去分派括号防线后原生溢出）。

**缺陷三：门限语义漂移。** 同一 `max_call_depth`（1000）被三个门共
用，但各计数器的每逻辑层增速不同：eval-form（proc+eval+词内括号
= 3/层）→ 333 触发；proc-form（1/层）→ 997 触发。oracle（tclsh：
call+eval = 2/层）→ 499。**用户可见的「递归层数」因面而异**——同一
limit 值在不同形状下的完成层数比 tclsh 少 33–50%。

## 2. 实证测量（release 构建 @ 8MB 主线程栈，RTCL_NO_LIMITS 全门旁
路，二分溢出深度；fb_<face>.tcl 驱动）

| 面 | 溢出深度 | ≈字节/层 | 相对 proc |
|---|---|---|---|
| proc 直递归 | 18,306 | 458 | 1.0× |
| namespace eval 体 | 18,306 | 458 | 1.0× |
| catch 体（lexical_ctx 单元） | 11,239 | 746 | 1.63× |
| eval 内建 | 9,034 | 928 | 2.03× |
| uplevel | 8,643 | 970 | 2.12× |
| ::unknown 复合链 | <40,000（自限前溢出） | 未定（多面子面和） | — |

方法注记：测量桩 = `RTCL_NO_LIMITS` env（三处层数门旁路，
`Interp::no_limit_dbg`，临时保留为测量基建）；二分 [1, 400000]；
abort（SIGABRT/134）= 溢出，rc 0/1 = 完成。debug 构建帧尺寸
2–5× release，测量以 release 为准。

**推论**：复合链的每逻辑层原生栈 = 子面成本之和。::unknown 链 =
dispatch（~458）+ proc 帧 + namespace eval（~458）+ uplevel（~970）
+ …≈ 每逻辑层 1.5–3KB。limit 1000 的层门在原生栈 ~2–3MB 处触发，
复合链在 8MB 前溢出当且仅当其逻辑层数 × 子面和 > 8MB——计数器速率
与栈消耗速率不匹配即溢出。b01/b02 即此。

## 3. oracle 深度模型（tclsh 9.1.0 实测）

| 形 | tclsh max | 每逻辑层计数 |
|---|---|---|
| proc 直递归（expr 参） | 998 | call 1 |
| eval 体递归（`eval {R [expr…]}`） | 499 | call 1 + eval 1 = 2 |
| while/foreach 体递归（编译内联） | 998 | call 1（体不求值） |
| 命令替换 `[R …]` | ~998 | call 1（tclsh 编译面内联不另计） |

tclsh 的 numLevels：**每次 Tcl_EvalEx/EvalObj +1**——proc 体、eval
脚本各 +1；编译面内联的命令替换括号不另计（其求值走同一
TclExecuteByteCode 帧）。

## 4. 统一设计（提案）

**双门架构：原生栈量规（硬安全）+ 加权层数门（oracle 对齐）。**

1. **原生栈量规（byte gauge）**：interp 构造时记录栈基址（构造线程
   栈上局部变量地址）；每个重入面入口取当前栈指针（局部地址），
   消耗 = 基址 − 当前。门：消耗 > 字节预算（native 8MB − 2MB 余量；
   wasm 无地址探测——保留层数门兜底）即拒。**零记账漏洞**：量规测
   的是真实栈消耗，与面混合无关，复合链自动覆盖。三计数器的栈防线
   职责全部移交量规。
2. **加权层数门（oracle 深度）**：单一 `eval_levels` 计数器，每面按
   oracle 模型计权：proc/namespace eval 体 +1、eval/uplevel 脚本 +1、
   词内括号 +0（tclsh 编译面内联不另计）。门：levels ≥ limit
   （oracle 对齐 proc 998 / eval 499）。三旧计数器的**记账**职责收
   敛至此；其栈防线职责移交量规。
3. **迁移序**（每步独立门禁）：
   a. 量规落地（mod.rs 内联 stack_ptr/stack_guard，~60 行）+ 三处
      层数门入口 + BeginCmd 递归点插点——旧三门暂留双保险；
   b. 加权层数计数器替换三旧记账（三门删除）；
   c. wasm 面：量规降级（wasm 栈指针探测在 shadow-stack 语义下待
      验证）——wasm 保留层数门为唯一防线（150 现行值不变）。

**落地实况（2026-11-30，本批 §6）**：量规 + eval/uplevel 分派豁免 +
`>` 门限 + enter_nested 门恢复四件齐入——**c39_recursion_forms 五形
（998/499/998/998/998）与 oracle 逐字节一致，探针出 DIFF 名单**
（74 既有 -1）。b01/b02/c40 三 crash 面同过（量规在重面前截停）。
nest 门限（enter_nested 的 max）恢复原值并保留——b01 类复合面的终
止机制（量规预算 2MB 实验以 31 面崩证伪后回退；56MB 预算 + 旧三门
共存为现行定稿）。
4. **风险与红线**：
   - 量规假定调用栈向同一方向生长（x86_64/aarch64 ✓）；
   - 协程/coroutine resume 的栈基址切换——resume 面重新锚定基址；
   - 数字红线不变：oracle 深度按本表复测校准（proc 998 / eval 499）。

## 5. 重入面盘点（量规插点清单）

| # | 面 | 入口 fn | 现计数器 |
|---|---|---|---|
| 1 | proc 调用 | call_proc（call.rs:44 门） | call_depth |
| 2 | eval 内建 | eval_tagged → eval | eval_depth |
| 3 | uplevel | cmd_uplevel → eval_tagged | call_depth（分派）+ eval_depth |
| 4 | catch/try 体 | cmd_catch → eval_lexical_unit/eval | eval_depth |
| 5 | 词内括号（EvalScript op） | vm_exec.rs:3481 | nest_depth + eval_depth |
| 6 | 词内括号（tree 面残余） | eval_word_ctx CommandSub | nest_depth |
| 7 | namespace eval 体 | ns_eval_body | eval_depth（体）+ nest? |
| 8 | 数组 trace 触发 | vars.rs:3834 | nest_depth |
| 9 | trace 触发 eval | eval_isolated | eval_depth |
| 10 | ::unknown 分派链 | dispatch_dynamic → call_proc | call_depth |
| 11 | body memo | eval_body_value → eval | eval_depth |
| 12 | coroutine resume | exec_bytecode adopt | （resume 不增层） |

## 6. 本批处置（回归修复已入）

- **C1 frames 门**（保留）：余段器 proc 语境非顶层槽形——p9g/p10
  oracle 逐字节一致；
- **enter_nested 门恢复**（保留）：b01/b02 的终止机制——移除即栈溢
  出（见 §1 缺陷一实证）；
- **eval/uplevel 分派豁免 + `>` 门限实验**（回退）：诊断模式 31 面
  崩 + b01/b02 栈溢出——豁免移除了分派括号的栈防线（§1 缺陷二）；
- **eval-form 333 vs 499**：挂账 §4.2 的 oracle 对齐批（3/层 vs
  2/层的计权差）；
- c39_recursion_forms 探针：暂入既有 DIFF 名单（§4.2 收口时按新门
  重钉）。
