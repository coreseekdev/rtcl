# 树引擎回落触发点全清单（T13 产出，2026-11-26）

> 只列不改。这是 git history（原 HANDOFF「审计后续轮」§3.3）（树引擎去留）的决策输入：
> 每个触发点给出触发条件、复现、VM 补齐还缺什么。基线 migrate/ns91
> （perf/wave2 + T1/T2）。扫源：`RTCL_NO_BYTECODE`、`bytecode_applicable`、
> `fallback`、`mark_index_overflow`、`PARSE_CACHE_MAX_SCRIPT`、
> `exec_traces`、`tier1_epoch`、`body_memo`。

## 结论先行

编译单元走字节码的全部门槛是四个条件的与：**`!code.fallback` &&
`code.epoch == tier1_epoch` && `bytecode_applicable()` && 缓存命中**。
`code.fallback` 由编译器置位（`compiler.rs:228`：`index_overflow()` 或
op 白名单外）；`bytecode_applicable` = 无 exec trace && 无手动关断
（`vm_exec.rs:98`）。四个缓存入口：proc 体（call.rs Site A/B）、
parse-cache 单元（eval.rs:252）、循环体 memo（eval.rs:361）、
`EvalScript` 嵌套单元。

**白名单条件实际恒真**：编译器当前只发白名单内的 op；枚举里其余 14
个变体（`AppendVar`/`CallProc`/`CatchStart`/`Global`/`Line`/
`LoadArrayElem`/`MakeList`/`PushFrame`/`ReturnCode`/`StoreArrayElem`/
`TailCallProc`/`UnsetVar`/`UpVar`/`VarExists`）在 compiler.rs 零发射，
只服务 `::tcl::unsupported::assemble` 手组码（assemble 产物本就标
fallback）。**故真实回落面 = F2/F3/F4/F5/F6；F1 已收（D2 宽操作
数，2026-11-26）；F3/F5/F6 已收（D3 第一批，task/d3-fallback1
2026-11-28）；F2 已收（D3 第二批，task/d3-f2 2026-11-28——见 F2 节
新状态）；F4 已收（D3 第三批，2026-11-29——见 F4 节新状态）。
**F 系列清单全收：钉回面清零，树遍历执行器进入可删状态（D3 步骤
6，sweep 比对面随之改造）。**

## F1. u16 操作数溢出（= C55）——已收（D2 第二步，2026-11-26）

- **触发**：任一操作数超 u16——(a) 常量池超 65535 条
  （`bytecode.rs:294` add_const）；(b) 局部表超 65535 名
  （`:315` add_local）；(c) 单命令超 65535 词
  （`compiler.rs:1176` note_argc_overflow）；(d) 跳转/行号等手记数
  （同 `mark_index_overflow` 通路）。置 `fallback=true`，整单元落树。
- **复现**：`bash judge/audit-cases/big-unit.sh`（约 5900 个 for；
  小单元 errorInfo 同 tclsh、大单元多一层 `invoked from within "set x …"`）。
- **VM 补齐**：码表第二步（git history（原 HANDOFF §3.2））——跳转改宽形或相对 i32；
  `Call`/`DynCall` 的 argc 宽形；常量索引已有 `PushConstWide` 但
  `get_const` 仍 u16 通路。补齐后 F1 消失（大单元照常编译）。
- **tclsh 对照**：tclsh 9.1.0 同场景照常编译执行（经典字节码引擎，
  操作数 4 字节起步）。

## F2. 执行 trace 钉回——已收（D3 第二批，task/d3-f2，2026-11-28）

- **原触发**：`exec_traces` 非空 → `bytecode_applicable=false` →
  proc 体/缓存单元全部树引擎（call.rs 四站点、eval.rs 缓存门）。
- **机制（三件，零新运行时协议）**：
  1) 编译器 `trace_mode` 位（rtcl-parser `Compiler::trace_mode`，解释
     器按「exec trace 在册」传入）：Tier1 折叠名（`TIER1_FOLD_LEAVES`
     单源名单）一律 `DynCall`——tclsh 对一切命令触发 exec trace，折叠
     op 绕过分派即漏触发（trace-deep D-39① 精化项定谳的缺口）。trace
     态单元与树走查同形：每条命令经 dispatch 站点，VM 既有三层括号
     （`dispatch_dynamic` enterstep/leavestep、`invoke_builtin_traced`
     内建 enter/leave、`call_proc` proc enter/leave + exec_step_stack
     动态域）照发，与树引擎逐字节同语义；
  2) 世界切换：`trace add execution` bump tier1_epoch（M3 既有）+
     `trace remove execution` 补 bump 对称（F2）——既有单元失配走 F3
     失配重编译（trace_mode 重盖形），单元中途 add 走 exec_bytecode
     逐 op epoch 检查放弃余段树走查（tclsh INST_START_CMD abandon 同
     款，e1-e3 机制复用）；ts 顶层槽建立守卫 + 逐 op 降级面收
     `exec_traces`（槽 op 绕分派，漏 enterstep/enter）；
  3) `bytecode_applicable` 摘 exec_traces 钉。
- **验收**：`bash judge/audit-cases/f2-exectrace.sh`——21 场景
  （proc/嵌套/循环/动态名/顶层/中途 add/remove 对称/enterstep 动态域/
  leave 错误码）三引擎逐字节一致（tclsh 9.1 == 字节码 == 树）；
  judge 95/95、crash-gate、probes、sweep 全绿。oracle 钉形补充：mid-unit
  add 后余段全部触发（tclsh 重解释余段）、enterstep 先于 enter、
  cmdtext = 求值词 list 联接（braced 字段保留花括号 repr）。
- **性能面**：trace 态单元全分派（无折叠/槽快径）——诊断用途，慢即
  正确；无 trace 世界零变化（编译入口多传一个 bool，产物同形）。

## F3. Tier1 epoch 失配

- **触发**：编译后 Tier1 内建被 rename/遮蔽/重定义
  （`code.epoch != self.tier1_epoch`）→ 该单元在重新编译前落树。
- **复现**：`rename dict x; x create a b` 类（judge 语料有 rename
  遮蔽用例，两 oracle 88/88 内）。
- **VM 补齐**：失配时**重编译**该单元（失效缓存 + 再编译）而不是
  回落——成本在编译期一次，不在执行期。树引擎收掉后这一步是必做
  （否则 rename 后语义面换引擎）。

## F4. 手动关字节码——已收（D3 第三批，2026-11-29）

- **原触发**：`--no-bytecode` 旗标（cli main.rs）、`RTCL_NO_BYTECODE`
  env、宿主 programmatic forced-off（vm_exec.rs `BYTECODE_FORCED_OFF`）
  → `bytecode_applicable=false` → 整面钉回树。
- **机制（诊断模式位，ARCH-DESIGN §D3 步骤 5）**：`vm_diag_mode()`
  承接三信号（旗标/env/宿主）——不再是钉回面，而是字节码 VM 的
  no-cache/no-fusion 运行方式：
  1) 不缓存：parse_cache/bytecode_cache 查取+存入旁路、body_memo
     全旁路、lambda_code_cache 全旁路——eval 单元每 eval 重新
     parse+编译即弃（F5 同款按请求入口）；proc 体编译保留（定义
     产物非 eval 缓存）；
  2) 不融合：编译产物 `unfused()` 展开回规范窗口
     （compile_proc_body/compile_eval_unit 两处取形；融合是纯重写，
     unfused 形逐字节同语义）；
  3) JIT 关：`run_proc_precompile_hook` 与 `proc_body_executor`
     （Site A 执行器探针）诊断模式拒绝。
- **验收**：`bash judge/audit-cases/f4-diag.sh`——judge 全语料 95/95
  在 RTCL_NO_BYTECODE=1 下与 tclsh 9.1 逐字节一致（dbg 面 unit>0、
  tf=0——F4 前关断把整面压进树 unit=0）；`--no-bytecode` ==
  `RTCL_NO_BYTECODE`；循环体/apply/trace 态组合在诊断模式语义不变。
- **sweep 语义变化**：差分轴从「树 vs 字节码」变为「VM 默认（缓存+
  融合）vs VM 诊断（无缓存+unfused）」——缓存/融合失效面差分；树
  引擎删除批（D3 步骤 6）随之改比对面或退役。

## F5. 大脚本不走 parse-cache（>256KB→现 1MiB 可配）——已收（D3 第一批，2026-11-28）

- **触发**：`script.len() > PARSE_CACHE_MAX_SCRIPT`（262144，
  eval.rs:151）→ 顶层 eval 的字节码快路径（缓存查取+存入）整段跳过，
  走 `eval_commands` 树路径。
- **复现**：>256KB 的脚本文件 `rtcl -f`（行为 = C55 同款 errorInfo
  差，若其中命令出错）。
- **VM 补齐**：大单元直接编译入口（不经 parse-cache 键，按请求编译
  一次执行），或把缓存键改成内容指纹。与 F1 叠加时上限更低。

## F6. 循环体 memo 未命中——已收（容量 4→32，2026-11-28）

- **触发**：`body_memo` 指针驻留是 FIFO 有界（eval.rs:352-361）——
  多层嵌套循环 + 大体把更早的体挤出后，挤出的体落树。
- **复现**：三层以上嵌套循环、每层大体（无固定最小复现，属容量
  形状问题）。
- **VM 补齐**：memo 容量提升，或体单元持久化进单元级编译缓存。

## 澄清（不是回落，列出防止再误判）

- **vm_exec 内的 "fallback ladder"**（名路径慢路径、slot 失效降级）：
  op 内的回退，仍在字节码引擎里。
- **jitsh 的接受集**（rtcl-jit）：A 族之外的 op 回落**字节码 VM**，
  不是树引擎；jitsh 单元里 trace add 之类直接拒绝编译（proc_exec.rs:156）。
- **Site A 的 extra 条件**（`current_statics` 空、`params_aligned`、
  locals 非空）：只决定 slot-快路径是否可用，不满足时走 Site B 的
  名路径字节码，不落树。

## 对 §3.3 决策的含义

树引擎钉回面 **F1-F6 全收**（F4 已转为 VM 诊断运行方式，不再是钉
回）。**D3 步骤 6 已收（2026-11-29，c805961，单引擎达成）**：
eval_command 树命令执行器删除（eval.rs 净 -402 行，src 调用面零）、
四面全部收敛（A 流式=eval 整体门+前缀流式字节码化、B 回落点=按请
求编译、C catch=lexical_ctx 编译面、D 余段=eval_command_units_
from）、C39 §3.5 合一记账（proc 帧 + eval 层共享 recursionlimit，
c40 新探针钉深套 eval 的 catchable 面）。sweep 比对面 = 「VM 默认
vs VM 诊断」（已实作，0 DIFF）。**rtcl 自此为单执行器解释器：字节
码 VM。** loops.rs 的分派构造面（cmd_while/for/foreach 同_unit 臂）
保留——它们是分派命令实现而非树执行器（trace 态/不可内联形状仍在
用）。
