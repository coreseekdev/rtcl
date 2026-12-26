# ByteCode 规范与统一执行链（2026-12-18）

> 状态：**规范定稿 + 现状审计；实现分阶段进行**（阶段账见 `ARCH-TODO.md`）。
> 形式化伴随规范：`specs/bytecode.allium`（`allium check specs/interp.allium
> specs/bytecode.allium` 0 诊断）。本文是该 allium 规范的规范性展开：单元
> 格式、操作数与编码约束、源映射、诊断/调试模式、`tcl → bytecode → executor`
> 单一执行链，以及删除 `--no-bytecode` 替代方案的落地步骤。

## 0. 规范用语

- **MUST / 必须**：违反即需要门禁拦截或回退修正。
- **ByteCodeUnit（单元）**：一条语句、一个过程体/lambda 体、一个表达式或一
  段汇编代码编译后的最小自包含执行单元。
- **Executor（执行器）**：唯一的字节码虚拟机（`rtcl-vm/src/interp/vm_exec.rs`）。
- **Site（命令站点）**：单元内一条命令的源文本跨度、行号与词跨度记录。

## 1. 总原则（不变量）

| # | 不变量 | 说明 |
|---|---|---|
| I1 | **单一执行链** | 任何 Tcl 语句/表达式/脚本体的求值路径必须是 `Tcl 源 → Compiler（或等价前端）→ ByteCodeUnit → Executor`。不得存在绕开单元的第二解释器（AST 树遍历、字符级 expr 求值器、私有汇编栈机都只能作为编译/诊断辅助，不能直接作为执行路径）。 |
| I2 | **单元自包含** | 单元的指令流、常量池、局部变量表、站点表、源码文本/引用、foreach 元数据全部归单元所有；跨单元共享仅限解释器显式对象（全局变量、命令表、模块状态）。 |
| I3 | **指令可定位到源** | 每条指令带源行；命令边界及带源语义的指令必须经 `Site` 指向 `(source, span, line, word spans)`。TIP280、errorInfo/frame、trace、breakpoint、单步、`disassemble` 共用同一份映射。 |
| I4 | **诊断是字节码/VM 的模式** | 单步/断点/trace/反汇编是同一 Executor 在 `diagnostic_mode` 下的数据视图；不是另一套解释器，也不要求另一份源码/另一套单元。诊断模式下的等价性只允许关闭超指令融合与缓存（`no-fuse`），语义 MUST 逐字节一致。 |
| I5 | **格式版本化** | 单元格式有显式版本与标志位；同一编码同时服务 VM 缓存、AOT（stdlib boot 字节码/wasm）、JIT 桥、`assemble`/`disassemble` 与调试信息。 |
| I6 | **无静默降级** | 编译期不支持或操作数溢出 MUST 明确报错或走规范定义的宽编码；不得用 `fallback` 标志把整单元静默交给另一执行器。 |

`specs/bytecode.allium` 中对应的规则/不变量：
`EveryExecutionHasACompiledUnit`、`CompileProducesAWholeUnit`、
`DynamicScriptCompilesBeforeRunning`、`ExpressionAlsoExecutesAsUnit`、
`AssembledCodeUsesTheSameUnitShape`、`EveryInstructionMapsToSource`、
`DiagnosticModeIsABytecodeMode`、`DiagnosticObservationLinksToSource`、
`SitesAreWellFormed`、`UnitsAreSelfContained`、
`DiagnosticNeverNeedsAlternateEngine`。

## 2. 现状审计（2026-12-18，改动前）

**已经是纯字节码主路径**：`Interp::eval` → `eval_impl_cl`（parse/bytecode 缓存）
→ 编译 → `exec_unit_restore` → `vm_exec::exec_bytecode`（`eval.rs:216`、
`eval.rs:278`）。`proc` 体（`compile_proc_body_cl`）、`apply` lambda 体、
`eval`/`uplevel`/`namespace eval`、`source` 增量逐命令编译
（`eval_single_command_unit`，`eval.rs:917`）都编译成单元后执行同一 VM。
旧 AST 树遍历引擎已删除：`--no-bytecode` / `RTCL_NO_BYTECODE` 现在只是 F4
诊断模式（跳过融合/缓存、按请求编译后仍跑 VM，`vm_diag_mode`，`vm_exec.rs:149`）；
`judge/sweep.sh` 注释与 `Agent.md` 的“双引擎/tree arm”表述已过时。
`ByteCode.fallback` 仅在 `compiler.rs:630` 的溢出/白名单防御分支置位，
D2 宽操作数落地后事实上不可达。

**仍偏离 I1/I3/I5 的路径**（必须收敛）：

| 偏差 | 位置 | 现状 |
|---|---|---|
| expr 双轨 | `rtcl-parser/src/expr_compile.rs`、`rtcl-vm/src/types/expr.rs`、`vm_exec.rs:3036` | `try_compile_expr` 仅内联简单表达式；`&&`/`||`、函数调用、三元、`eq/ne`+数字、含空格字符串、动态词等回落 `PushConst + EvalExpr(EvalExprCond)`；执行时 `eval_expr_op` 调字符级 `Interp::eval_expr`（每次重建 `Vec<char>` 逐字符解析）。`cmd_expr`（`misc.rs:1389`）与 `if/while/for/foreach` 宿主的条件判断都走该字符求值器（`control.rs:147,187`、`loops.rs:104`）。 |
| 控制流宿主循环 | `compiler.rs:1019-1027`、`commands/control.rs`、`commands/loops.rs` | `if/while/for/foreach/lmap/try/catch` 仅在 body 为 verbatim braced 且 inlinable、非 trace、且 `foreach/lmap` 非 `toplevel_slots` 时编为字节码跳转/region；否则 `DynCall` 回 Rust 命令实现，用宿主循环 + `eval_expr_cond_arg` + `eval_body_value` 逐次执行。`dict for`、`switch` 无编译臂。同一语句有两种执行形态。 |
| 私有汇编执行器 | `misc.rs:3738`（`AsmIns`）、`4027+` | `::tcl::unsupported::assemble` 生成私有 `AsmIns` 栈机循环执行，不经 `ByteCodeUnit`/Executor；`disassemble` 却输出 VM 字节码，两套指令面。 |
| `subst` 直接扫描 | `misc.rs:2821,2901,3174` | 自带字符扫描器解释模板，再回调 `eval_site_script_prov`。 |
| `eval` canonical-list 快径 | `commands/proc.rs:388`、`dispatch_pure_list_tagged` | 单命令元素直接派发，不经单元编译。 |
| 诊断模式命名/文档 | `vm_exec.rs:129-155`、`judge/sweep.sh`、`Agent.md` | `--no-bytecode`/`RTCL_NO_BYTECODE` 名称误导；`fallback` 字段与“双引擎”文档残留。 |
| 单元无稳定格式 | `rtcl-ir/src/bytecode.rs:282` | 内存结构（`Vec<OpCode>` 带负载枚举、`line_map`、`sites`、`constants`、`locals`、`params_aligned`、`epoch`…）无版本头/编码/校验，无序列化供 AOT/JIT/调试器共用；opcode 元数据分散于 `opspec::OPS`、`OpCode` 枚举、`op_hot_lane.inc`、`exec_op`。 |

## 3. ByteCodeUnit 规范

### 3.1 单元种类与生命周期

- `kind`: `script`（脚本/单命令求值单元）| `proc_body` | `lambda_body` |
  `expr`（表达式单元）| `assembled`（`assemble` 产出）。
- 编译元数据：`epoch`（Tier1 折叠失效代）、`locals_mode`、`toplevel_slots`、
  `lexical_ctx`、`params_aligned`、source 绑定；这些是单元身份的一部分，
  缓存/装载时必须匹配当前解释器状态，失配即重编译（不得树回退）。
- 单元一旦构造不可变；运行时状态（pc、操作数栈、区域栈、循环帧）在
  `VmState`/`CallFrame` 中，不得写回单元。

### 3.2 逻辑结构（规范性）

| 段 | 内容 | 约束 |
|---|---|---|
| Header | 格式版本（major/minor）、flags（kind、locals/toplevel/lexical/params_aligned、trace）、计数（ops/constants/locals/sites/foreach_infos） | MUST 可校验；未知 major 拒绝装载；minor 向后兼容扩展 |
| Source | 源码文本（或 `source_id` + 长度/摘要，AOT 可外置） | 所有 span 以该文本为坐标系；MUST 参与源定位 |
| Sites | `CmdSite{text span, line, line_rel, line_delta, word_srcs[], count_cmd}` | 至少每命令一个；span 必须落在 Source 内且 `end >= start`；行号 1-based |
| Instructions | 指令序列；每条含源行（当前 `line_map`） | 操作数编码见 §3.3；命令边界/源相关指令带 site 索引 |
| Constants | 字符串常量池（去重，索引引用） | 可序列化；顺序不参与语义（仅索引） |
| Locals | 局部槽名表（索引=槽号） | 槽号顺序即声明序；`params_aligned` 与表一致 |
| ForeachInfos | foreach/lmap 循环形态元数据 | 仅被 `Foreach*` 类指令引用 |
| Debug（强制段，见 §3.4） | Source 摘要/文本、Sites（含 word_spans/line_delta/count_cmd）、LineMap、Locals 名表、`cl_locs`、`const_cls` | 与执行段同生共存，逐字段校验（§3.4.1）；调试/诊断/错误帧/info frame/TIP280 都只读这份数据 |

### 3.3 指令与编码

- **单一元数据源**：`rtcl-ir::opspec::OPS` 每行定义 opcode 名称、操作数
  模式、栈效应、类别（Pure/Branch/…）、`emittable`、`site_open`。VM 分派、
  超指令融合表、编码/解码器、`disassemble`、JIT 桥与检查工具都 MUST 从
  该表生成或校验（census 测试钉死“枚举/热径/opspec/编码器”四表齐全）。
- **操作数类型**：`u8/u16/u32` 索引（常量/局部/站点/foreach/跳转目标）、
  立即数（`i64`/`f64` bit pattern）、无符号计数；所有索引 MUST 在对应表
  范围内（装载/编译校验，不在执行期截断）。超限时 MUST 使用宽编码或编译
  报错（对应 I6，取代 `fallback`）。
- **规范编码 v1（序列化契约）**：小端定长字流：`magic "RTBC"` + 版本 +
  header/flags/计数 + 段长度前缀的段表（source、sites、constants、locals、
  foreach、instructions、line_map、debug）。指令 = `[u32 opcode_word]`（高
  位版本内 opcode id、低位立即数标记）+ 每操作数一个 `u32`/`i64`/`f64` 字；
  具体位宽由 opspec 操作数模式决定。该编码是缓存、AOT、JIT、`assemble`/
  `disassemble`、调试器快照的唯一交换格式（运行时内存表示可另设加速形，
  但 MUST 与编码往返等价）。
- **AOT 使用（2026-12-18 落地）**：stdlib boot 脚本（init/history/
  zipfs_procs/rtcl_ext）由 `rtcl-vm/build.rs` 按 boot 编译形状（全局 ns、
  空遮蔽/无 trace/非诊断、默认深度、`raw_strings=false`）编成 v1 单元并
  装入构建期 `RTBA` 容器（`OUT_DIR/tcl_stdlib_aot.bin`）；运行时按源文本
  长度+FNV64 匹配、校验编译形状/源文本/epoch 后 decode 直交同一 VM。
  容器只含单元（无第二解释器）；形状不匹配（诊断模式、`RTCL_TCL_LIBRARY`
  覆盖内容变化、遮蔽/trace/深度改变）时按需重新编译为同一 ByteCode 单元。
  OO 相关 stdlib 包（msgcat/cookiejar/auto_mkindex 钩子）不进入无条件
  boot AOT。
  **通用 stdlib AOT（2026-12-19）**：RTBA 条目带 shape 字节（0=boot/toplevel，
  1=source/eval 普通单元形）；tcl-stdlib 通用脚本在 build 期预编译并由
  `stdlib_aot::lookup_general` 在 source/eval 普通形状下直交 VM。
  **运行时字节码模块（2026-12-19）**：`RuntimeModuleBytecode` 允许模块纯由
  ByteCodeUnit 构成（install/uninstall 单元在 VM 直接执行，脚本创建命令随
  owner 自动卸载）；`ui/http/log/rules` 命令层已改为构建期 AOT 字节码模块，
  支持按需注册/装载/卸载/重装，不需要 Rust 回调或跨 wasm `host_call`。
  **wasm 默认轨**（tcl-stdlib 关闭）内嵌最小 stdlib 预置脚本（parray/readfile/
  writefile/foreachline）的 **general 形（shape=1）AOT 单元**，启动
  `load_stdlib_inner` 经 `lookup_general` 解码后直接以 VM 执行（`AOT_MINI_SCRIPTS`）。
- **追加式单元流（`RTBS` v1，REPL/调试快照）**：`magic "RTBS"` +
  `u16 version=1` + `u16 flags=0`；随后为可变数量的 `RTBU` 帧（`"RTBU"` +
  `u32 len` + 该帧完整 `RTBC` 单元字节）。帧可只追加（append-only）：已有
  前缀字节不重写，REPL 每完成一条输入把新单元追加到流尾；解码逐帧复用
  `decode_unit` 校验（拒绝截断/坏 magic/尾字节）。实现：
  `rtcl_ir::{encode_stream, append_unit_stream, decode_stream}`；运行时
  `Interp::eval_record_unit` 捕获顶层单元、`eval_record_stream` 追加编码
  （解析失败不追加）；CLI 设 `RTCL_BC_STREAM=<path>` 在交互/stdin 主循环
  逐输入追加并保留已有前缀（测试 `crates/rtcl-vm/tests/rtbs_repl.rs`）。
- **扩展命令 opcode（`EXT_CALL`）**：`ExtCall { ext_id: u16, argc: u16 }`
  从操作数栈取下 `argc` 个词（首词为命令词），经 `ext_registry[ext_id]`
  分派给模块的 `ByteCodeUnit`（同一 VM 执行）或通用服务入口；未登记/
  已卸载表项显式报 unknown extension id，不进入第二解释器。核心并不认识
  OO 名字；OO 模块剥离见 `specs/OO-BYTECODE-PEEL-2026-12.md`。
- **融合（peephole/superinstruction）**：是单元之上的可选改写 pass；语义
  必须与未融合形一致；诊断模式 MUST 可获取未融合形或等价的 site/line 映射
  （融合指令继承组成指令的 site/line 范围，至少首指令的 site 可达）。

### 3.4 调试信息格式（Debug Info Format，规范性）

调试信息不是可选附属物：errorInfo/TIP280/info frame 语义已经依赖它，因此
**静态调试段是每个单元编码的强制段**；诊断/调试模式只读同一段数据。

#### 3.4.1 静态调试段（随单元编码）

| 记录 | 字段（逻辑布局） | 语义与 MUST 约束 |
|---|---|---|
| Source | `source_len: u32`，`source_fnv64: u64`，`bytes[source_len]`（或 `source_id` + 摘要引用） | UTF-8 源文本；所有 span 是半开字节区间 `[start, end)`、0-based、落在 `[0, source_len]`；FNV-1a 64 摘要必须匹配（AOT/外部 source 用 `source_id` 解析到同一文本） |
| Site × N | `text_start: u32`，`text_end: u32`，`line: u32`，`line_rel: u32`，`line_delta: u32`，`word_count: u32`，`word_spans[word_count]: (start:u32,end:u32)`，`flags: u8`（bit0=`count_cmd`） | 站点 i 的文本跨度指向 Source；`line` = 单元绝对 1-based 行；`line_rel` = 当前编译文本相对行（inline body 基址 1）；`line_delta` = 该命令分派期间安装的 `line_offset` 基（顶层 0，内联体为其基行）；`word_spans` 为按词序、互不重叠、位于 Source 内（通常位于 `text` 内）的原始词跨度（braced 词含定界符）；`count_cmd` 参与 `info cmdcount`/命令数 limit |
| LineMap | `u32[instruction_count]` | 第 i 项 = 指令 i 的 1-based 源行；长度 MUST 等于指令数；融合指令继承组成指令的行（至少首组成指令的行/站点可达） |
| Locals | `local_count: u32`，逐项 `name_len: u16 + name_utf8` | 下标即槽号；顺序=声明序（参数在前）；`params_aligned` 与表前缀一致；调试器显示槽名只读此表 |
| `cl_locs`（TIP280） | `count: u32` + `u32[count]` | `source` 内不可见续行（反斜杠换行折叠）的字节偏移，升序、每个小于 `source_len`；行号算法见 §3.4.2 |
| `const_cls`（TIP280） | 逐项 `const_idx: u32`，`count: u32`，`u32[count]` | 仅对自带续行映射的常量池字面量稀疏登记；`const_idx < constant_count`，偏移升序且在其字面量文本范围内 |
| ForeachInfo × M | 逻辑字段：groups（循环变量的槽/名目标表）、`lmap: bool`、`framed: bool` | 被 `Foreach*` 指令按索引引用；具体二进制布局随 §3.3 指令编码由 `opspec` 固定并在 P1 校验码表 |

**调试段校验（装载/编译时否定即拒绝，不允许执行期猜测）**：

- `line_map.len == instruction_count`；每个 `BeginCmd(site)` 及所有带
  站点语义的指令，其 site 索引必须小于 `site_count`。
- 每个 Site：`text_end >= text_start` 且不超过 `source_len`；`line >= 1`；
  `line_rel >= 0`（正常命令从 1 起，合成站点可为 0）；`line_delta >= 0`；
  `word_spans` 的每对 `start <= end <= source_len` 且按 `start` 单调。
- 每条指令都有 `line_map[i] >= 1` 且不超过该 source 总行数（物理换行 +
  `cl_locs` 增量）。
- `source_fnv64` 必须等于 Source 字节串的 FNV-1a 64；外部 source 需
  `source_id` 可解析且摘要相同。
- 单元编码**不得**剥离上述静态调试段（`errorInfo`、TIP280、`info frame`
  是语义面）；只有可由 `opspec::OPS` 重建的助记符/反汇编文本不落盘。

#### 3.4.2 源定位算法（规范性）

- **站点安装**（对应 `BeginCmd`）：分派命令时安装
  `cur_source = unit.source`；`cur_cmd_text = text 跨度`；
  `cur_cmd_line = line_rel`；`line_offset = entry_offset + line_delta`；
  `cur_cmd_line_abs = entry_offset + line`；`cur_cmd_base_pos = text.start`；
  `cur_cmd_base_line = entry_offset + line`；`cur_cmd_word_srcs = word_spans`。
- **行号计算**：`lines_in(a, b) = count('\n' in source[a..b]) + (cl_locs 落在 (a, b] 的条数)`；
  `line_of(pos) = base_line + lines_in(unit_start, pos)`；顶级 unit 的
  `line = 1 + lines_in(0, text.start)`；内联体的
  `line = 1 + lines_in(body_start, text.start)`；`line_rel` 由当前编译文本
  起点计算；`line_delta` 记录该文本起点对应的 `line_offset` 值。
- **错误/帧**：帧行号 = `base_line + rel_line - 1`；`CmdFrame` 快照
  `(file, base_line, line, line_rel, line_delta, text span, word spans)` 全部由
  Site/Source 派生；`info frame` 字典键（`type line file cmd proc lambda
  method level`）是该记录的 Tcl 视图；`info level 0` 的词序列来自
  `word_spans` 对 Source 的切片渲染。
- **TIP280 参数溯源**：字面量参数的行由 `word_spans[word_idx]` 的起点经
  `line_of`（含 `cl_locs` / 该常量的 `const_cls`）计算；`line_la`
  登记与传播只消费该映射。

#### 3.4.3 运行时诊断/观察记录（DiagnosticRecord v1）

诊断模式对外暴露的记录为统一结构（字段名即 API/序列化键；Tcl 侧可用
dict 呈现，键同名）：

| 字段 | 类型 | 含义 |
|---|---|---|
| `version` | u16 | 记录格式版本（=1） |
| `kind` | enum | `step` / `breakpoint` / `trace_enter` / `trace_enterstep` / `trace_leave` / `trace_leavestep` / `disassemble` / `error` |
| `unit_id` | u64 | 单元 identity（现有 `serial`）+ `unit_kind`（script/proc_body/lambda_body/expr/assembled） |
| `pc` | u32 | 指令下标（`disassemble` 记录为被列下标） |
| `opcode` | u16 + ascii 助记符 | 来自 `opspec::OPS`；解码操作数按该行操作数模式一并给出 |
| `site` | u32? | 当前命令站点索引；无站点语义的指令为缺省 |
| `line` / `line_rel` / `line_delta` | u32 | 当前指令行（LineMap）与所属 site 的 `line_rel` / `line_delta` |
| `cmd_span` / `word_spans` | 可选 | 当前 site 的 `text` 与词跨度（或由 `site` 查表） |
| `stack_depth` / `frame_depth` | u32 | 操作数栈深度 / 调用帧深度（只读寄存器视图） |
| `frames` | 列表 | 当前调用帧摘要：`id, kind(source/eval/proc), file?, base_line, line, proc_name?, lambda_term?, level`（与 `info frame` 同源） |
| `locals` | 列表 | `(slot, name, state: set/unset, value_text?)`；`name` 来自 Locals 表；值为可选呈现，不改变执行语义 |
| `source_ref` / `source_excerpt` | 可选 | 单元 Source 引用/摘要，或当前行文本片段（供显示） |

**模式定义（全部复用同一 Executor/单元）**：

- **step**：正常逐 pc 执行，每条指令执行前（或后）发出
  `DiagnosticRecord{kind=step}`；必须给出 `pc`、`line`、`site`（若有）与
  栈/帧深度。
- **breakpoint**：断点地址为 `(source_id, line[, word_index])`，装载/设置时按
  `line_map` / `site.line` 解析为 `{(unit_id, pc)}` 集合；命中在指令执行前
  报告并暂停；`source_id` 解析不到或行不存在 MUST 显式报错。
- **trace**：`enter` / `enterstep` / `leave` / `leavestep` 记录与上述字段
  同源（命令级事件带 site/line/cmd_span；步级事件带 pc/line/site）；Tcl 侧
  `trace add execution` 的观察文本/行号从同一条记录派生，不得另算。
- **disassemble**：输出单元头（kind、各计数、source 摘要）+ 每条指令的
  `(pc, opcode 助记符, 解码操作数, line, site?, cmd_span?)`；与编码器往返
  等价（decode→disassemble→encode 可重现）；`assemble` 消费同一格式（§4 R4）。
- **error**：错误事件携带出错 pc 的 `line`、site 与帧列表（`errorInfo` 帧
  的生成只读这些字段）。

记录中任何 `pc` 必须小于 `instruction_count`、`site` 必须小于
`site_count`、`line` 必须与 `line_map[pc]`（带 site 时与
`site.line` 派生值）一致；诊断模式 MUST 不改变正常执行的观测结果
（关闭融合/缓存除外）。

#### 3.4.4 调试信息在单元编码中的位置与完整性

- 调试段作为单元编码的段表项（段 tag `DBG1` + `u32 length`）包含：
  Source 摘要、Site 表、LineMap、Locals 名表、`cl_locs`、`const_cls`；
  顺序与计数以 Header 为准（`site_count/instruction_count/local_count` 与段内容
  必须一致，否则拒绝装载）。
- Header flags 必须包含 `debug_present`；所有语义必需映射（Site、LineMap、
  Locals、Source 摘要）不得因 AOT/wasm 体积裁剪而删除（可外置 Source 文本，
  但摘要/ID 必在）。具体编码：`FL_SOURCE_EXTERNAL`（header flags bit6）表示
  source 字节段省略、header 的 `source_len/source_fnv64` 保留；装载必须由
  调用方以匹配长度+FNV 的文本供给（`encode_unit_external_source` /
  `decode_unit_with_source`；普通 `decode_unit` 遇该标志拒绝装载）。stdlib
  boot AOT 用此形复用已内嵌脚本源，容器 53,633→24,289 B（−29,344 B）。
- 诊断记录（§3.4.3）是运行时派生数据，不落盘；调试器快照若序列化，使用同一
  记录版本与字段名。观察记录的稳定交换帧为 `RTDR` v1（`DiagnosticRecordOwned`
  encode/decode：version/kind/unit_id/unit_kind/pc/opcode/site/line/line_rel/
  line_delta/cmd_span/stack_depth/frame_depth/source；实现
  `rtcl_vm::interp::diag_codec`）。
- 已接入的运行时事件：`step`（每指令前）、`breakpoint`（按
  `(source_fnv, line[, word_index])` 匹配当前单元/站点）、`trace_enter` /
  `trace_leave`（CALL 类指令分派前后）、`error`（指令返回 Tcl error 时携带
  出错 pc/site/line）、`disassemble`（单元逐指令观察记录）；全部共用同一
  site/line/source 映射且仅在诊断模式+注册钩子时产生。

### 3.5 诊断/调试模式（替代 `--no-bytecode`）

- 执行模式枚举：`Normal | Diagnostic{step, trace, breakpoints}`。诊断模式
  是 Executor 的模式位，**不是**另一解释器/另一编译形态；唯一允许的变化
  是关闭超指令融合与跨调用单元缓存复用（按请求编译同一编码单元）。
- 诊断输出是 `(pc, instruction, site, source line/span, stack depth,
  frame chain, locals)` 的只读数据视图；单步/断点/进入-离开跟踪经该视图
  驱动，与正常执行共用 `exec_bytecode` 分派循环（调试钩子检查必须数据化，
  例如单元头 `debug_watch` 位而非每命令特判代码）。
- **删除**：旧 `--no-bytecode` 旗标名、`RTCL_NO_BYTECODE` 环境变量及
  `BYTECODE_FORCED_OFF` 静态；替换为 `RTCL_DIAG=1` 环境变量与
  `Interp::set_diagnostic_mode(bool)`（CLI 参数空间保持 tclsh 契约，不新增
  位置敏感的旗标）；step 观察通过 `set_diagnostic_hook(Some(fn(&DiagnosticRecord)))`
  （§3.4.3 记录字段，零分配回调，诊断模式且注册钩子时才触发）。原“双变体/
  sweep 对照”改为“正常融合形 vs 诊断未融合形（同一单元编码、同一 VM）”的
  等价门禁，并保留 golden 单元往返（encode→decode→disassemble）校验。
- `Agent.md`、`judge/sweep.sh` 等“tree arm/双引擎”表述同步改为诊断模式。

## 4. 统一执行链（必须收敛的路径）

| 规则 | 要求 | 现状改法 |
|---|---|---|
| R1 语句→单元 | 任意 `Command`/`ScriptUnit`/过程体/lambda 体/表达式都可独立编译为单元；`eval_body_value` 等动态体 MUST 经“编译→单元→Executor”，不得再出现字符/树执行 | 保留 `compile_eval_unit`/`eval_single_command_unit` 入口为唯一编译面 |
| R2 expr 入链 | `try_compile_expr` 补全为完整 expr→指令序列：`&&`/`||` 短路、`?:`、函数调用、字符串/数字字面量、`eq/ne`、数组/变量下标等；动态表达式文本经 `EvalExpr` 定义为“编译为 `kind=expr` 的单元并执行该单元”（递归计入嵌套上限），`types/expr.rs` 仅保留给编译期检查/错误文案，不再作为直接执行器 | **动态字面量/可编译表达式已入链（2026-12-18）**：`eval_expr_checked` 先 `try_compile_expr_with_options` 生成 `kind=Expr` ByteCodeUnit 经 VM 执行；**续**：`&&`/`||` 短路与 `?:` 由 `JUMP_RAW`/`JUMP_TRUE_RAW`/`JUMP_FALSE_RAW`（无区域栈副作用，不开启/弹出 inline body region）编译，短路结果归一 0/1，opspec/编码/peephole 目标重映射全覆盖；**续2**：`in`/`ni`（`IN`/`NI` + `strict_list`）与数学函数调用（`EXPR_FUNC` + `call_math_func`，多参逗号）入链；`CANON_EXPR` 在 expr 值语境末做数值规范化（中间结果保留原串比较语义）；`nan`/`inf` 由编译器按字符串常量入链；**续3**：字词关系符 `lt`/`le`/`gt`/`ge` 编译为 `STR_REL cc`（字典序）；**续6**：布尔字面量词在含动态操作数的表达式中编译，全常量**字符串**表达式（含单字符串与字符串运算符）编译入链；布尔字面量词与前导零十进制整数（Tcl 9：`017`=`17`）同样编译入链（单布尔词/算术错误帧与 oracle 一致）；数字字面量与 `eq/ne` 混用按原始拼写压字符串常量（`01 eq 1`、`0x10 eq 16`、`$x eq 02` 均入链）；单数值/单变量表达式亦入链；不可解析表达式语法在运行时也编译为 `kind=Expr` 单元并由 `EXPR_SYNTAX_ERROR` VM op 产生同样 expr_check 错误状态（不再走 `types/expr` 执行器）；动态表达式中的 `[cmd]` operands 经 `ByteCode` ExprSink 发射 `PushConst+EvalScript`（含单 bracket 表达式），动态表达式错误帧与 oracle 一致；C99 `nan(payload)` 字面量与 `inf/infinity/nan` 大小写别名编译入链；`inf(...)`/`nan(非法 payload)` 等 parser 重写错误由 `EXPR_SYNTAX_ERROR` VM op 产生；嵌套花括号/反斜杠 braced 字面量入链；**续7（2026-12-19）**：多词表达式中的裸 `nan`/`inf` 编译为字符串常量，由 `CANON_EXPR`/数值操作决定域错误/非数值浮点错误；`nan(...)`/`inf(...)` 调用形由 `EXPR_SYNTAX_ERROR`/词法规则给出同形错误；**续8（2026-12-19 收口）**：`eval_expr_checked` 无条件执行 `compile_runtime_expr_unit` 产出的 `kind=Expr` 单元（不再调用 `types/expr` 执行器）——词法补齐 Tcl ParseLexeme 规则（两位词符在非字母边界生效，`3eq2`/`0x10>=+0x3`；前导小数点/无点指数浮点 `.1`/`1e2147483647`；任意精度整数以原拼写常量入链；表达式 `#` 到行尾注释；双引号内畸形变量/数组索引交语法错单元；括号内完整三元式）；新增 unary `+` 的 `POS` op（9.1 数值断言/错误分类）；数字字面量补齐 9.1 语法（`0d` 十进制前缀、数字间 `_` 分隔、任意精度整数原拼写常量）；新增 `EXPR_PURE_BEGIN/END` 标记与 VM fold 错误 frame 分类（纯常量子表达式错误 `invoked from within`，含动态事件/函数调用/条件转换保持 `while executing`）；运行时栈/解析/编译器全覆盖，`types/expr` 仅剩测试与错误文案辅助；**续5**：`=*`/`=~` 经 `EXPR_MATCH kind`（glob / compile_engine_cached；无 regexp feature 同运行时 InvalidOp）；**续4**：双引号替换串编译（`InterpStr` → 字面量/转义/`var_read`/内联 `[cmd]` + `Concat(n)`） |
| R3 控制流入链 | `if/while/for/foreach/lmap/catch/try/switch/dict for` 的字节码编译覆盖动态 body 之外的常见形状；body 不可内联时编译为子单元并由 VM 语句（循环/调用/条件 op）驱动；禁止 Rust 命令实现里自带脚本求值循环 | 移除 `commands/loops.rs`/`control.rs` 中的宿主执行循环，改为编译单元；`dict for`/`switch` 增加 compiler 臂 |
| R4 汇编同形 | `assemble` 产出 `kind=assembled` 的 ByteCodeUnit（经同一编码与 Executor）；`disassemble` 与它双向可逆；删除 `AsmIns` 私有执行器 | **已落地（2026-12-18）**：`cmd_assemble` 将 11 拼写翻译为 PushConst/Pop/Swap/Over/DynCall/Jump/CatchStart/CatchEnd/CheckStack，encode→decode 后 `exec_bytecode`；无独立执行循环（`AsmIns` 仅留编译期校验 IR） |
| R5 动态求值入链 | `subst` 模板编译为单元（或 VM 指令序列）；`eval`/`uplevel` canonical-list 快径按元素值经合成 `DynCall` 单元执行（`exec_value_words`：词值种子栈、同一 VM/帧/错误链，保持 Value 身份与 `cl_locs`）；`source` 保持逐命令单元 | **list 快径已入链（2026-12-18）**；剩余去掉 `subst` 私有扫描执行器 |
| R6 ✅ 无 fallback | `ByteCode.fallback` / `index_overflow` 旗标与校验已删除；溢出/不可发射 op 由编码期 `validate_unit` 拒绝；缓存/JIT/诊断不再以 fallback 分支门控 | `bytecode.rs`/`codec.rs`/`compiler.rs`/`eval.rs`/`call.rs` 已清理 |
| R7 文档/工具对齐 | `Agent.md`、`sweep.sh`、`specs/DIVERGENCES.md` 等去除“双引擎/树走查”遗留 | 随删除 flag 同步 |

## 5. 迁移阶段（与 ARCH-TODO 对应）

| 阶段 | 内容 | 门禁 |
|---|---|---|
| P0（本轮） | 规范文档 + `specs/bytecode.allium` + ARCH-TODO 记账 | `allium check specs/interp.allium specs/bytecode.allium` |
| P1 | 单元格式 v1 编码/解码（含 §3.4 调试段：Sites/LineMap/Locals/cl_locs/const_cls/Source 摘要）+ 装载校验（§3.4.1 全部 MUST；`rtcl-ir` encoder/decoder，`disassemble` 走同一路径）+ census 四表测试；`ByteCode` 内部字段不改语义 | encode/decode 往返对拍所有单元 golden；vm-lib/judge/sweep |
| P2 | 诊断模式：删 `--no-bytecode`/`RTCL_NO_BYTECODE`，加 `--diag`/`Interp` API；`no_fuse` 归入诊断模式；sweep 改为诊断未融合形对照 | sweep 0 分歧；judge；crash-gate/crash-wasm |
| P3 ✅ | `assemble` 改产 ByteCodeUnit（删 AsmIns 执行器）；`disassemble` 同源 | assemble.test/unsupported 套件、judge（cmp_assemble/unsupported/honest/gen_assemble 0 diff） |
| P4 ✅ | expr 编译补全；`cmd_expr`/条件走单元；`types/expr` 退出直接执行（2026-12-19 收口：动态表达式无回退，judge 97/0 + gen_expr/expr-old/parseExpr/uplevel 全过，probes 基线门 0 新增 DIFF，c16_expr_fold_frames/digits91/bn3 与 oracle 逐字节一致） | judge/sweep、expr 套件、fib/apply/args bench 不回退 |
| P5（部分已落 2026-12-18） | 控制流编译化（含 `dict for`/`switch`）；移除宿主循环；`subst` 单元化。**已落**：`dict for {k v} $dict body` 字面量形状在 proc/eval/顶层 slot 编译单元内联（`DICT_FOR_START`：parse_dict 快照 + Foreach frame kind=2 标签/空结果/break/continue）；**续**：多字面量 `switch ?-exact|-glob|--? string pattern body ...` 编译为 VM 内联分支（`SWITCH_ARM_MARK`/`Region::SwitchArm` 复刻 `("pattern" arm line N)` 帧）；**续3**：`switch -nocase/-regexp`（字面量 pattern）经 `EXPR_MATCH` kind 2/3/4/5（exact-N/glob-N/regexp strict/regexp-N strict）编译，strict regexp 编译错误透传（缺失 regexp feature 同运行时错误）；剩余 `-matchvar/-indexvar`/动态 pattern；**续4**：`switch -integer`（字面量 pattern/多词与列表形；`EXPR_MATCH` kind 6 整数相等，与 `-nocase` 组合按运行时错误回落，oracle 钉形一致；`-matchvar/-indexvar` 需 regexp 捕获组仍走运行时）；**续2**：单列表字面量 `switch ... string {pattern body ...}` 同样内联（列表元素 body 源跨度重基、framed 上下文 arm 帧按匹配 pattern/- fallthrough）；**续8（2026-12-19）**：`switch` 动态 pattern（多词形任意非字面模式词）编译入链：模式词按词序先求值压栈，`Over` 复制 subject/pattern 匹配，动态 arm 记 `SWITCH_ARM_MARK_DYN` 实际匹配值帧，fallthrough/default/选项与 oracle 一致；**续6（2026-12-19）**：`switch -regexp -matchvar/-indexvar` 编译入链（新增 `EXPR_MATCH_VARS` op：kind 位 nocase/matchvar/indexvar，命中写入捕获变量，default 臂清空；解释形 body 帧/命令行使 proc 内帧与 oracle 一致）；**续7（2026-12-19）**：literal `subst ?options? template` 的变量/反斜杠模板编译为 `LoadVar`/`PushConst`+`Concat`（选项缩写/正负组合校验，命令替换 `[` 编译为 `SUBST_BRACKET` op（多命令/控制流完整在 VM 内执行并按 subst 语义捕获 Return/Continue/Break；`yield` 挂起沿用 VM 机制），动态模板/选项值在运行时由 `compile_subst_unit` 编成同一 VM 的 `ByteCode` 单元执行（变量/转义/`[cmd]`/控制流）；**续9（2026-12-19）**：`SubstRunner` 运行时扫描器整体删除——模板内的数组下标命令替换/`$a(idx)` 编译为下标子模板 + `LOAD_VAR_DYN`，下标内 `return`/`continue`/`break` 经 `SUBST_INDEX_BRACKET`（展开栈上界/返回与中止目标）保持 subst 语义，未闭合/畸形 bracket 分段编译已完成命令后以 `SUBST_ERROR` 收口（5.5–5.7/8.6–8.8/11.4–11.5/12.3–12.5 与 oracle 一致）；**续5（2026-12-19）**：dynamic varlist `dict for $vars $d body` 编译入链（varlist/dict 按词序求值，`DictForStart` 空 groups 标记运行时解析二名列表并校验优先级，按名绑定；解释形 body 帧/loop-variable 错误装饰按 oracle 钉形） | judge/sweep、crash、unit；bench |
| P6 ✅ | 删 `fallback`/`index_overflow` 旗标与 `SubstRunner` 运行时回退；清理文档 | quick-gates 全绿；字节码 AOT 可接编码格式 |

> 构建裁剪旋钮：`diagnostic-hooks`（默认 native 开；wasm/perf-size 轨可关，去除 step/breakpoint/trace/error/disassemble 发射点）、`diag-serialize`（RTDR v1 记录编解码，依赖 hooks）、`unsupported-assemble`（`::tcl::unsupported::assemble`）、`unsupported-inspect`（`::tcl::unsupported::{disassemble,getbytecode,representation}` / `::rtcl::disassemble`）、`unsupported-misc`（`grapheme/corotype/loadIcu`）与 `rtcl-debug`（`::rtcl::debug`）——均默认 native 开/wasm 尺寸轨关；语义/ByteCode 格式不变，仅影响观察/可选工具 API 面。

## 6. 参考

- 行为规范：`specs/bytecode.allium`（allium v3）、`specs/interp.allium`、
  `specs/control-flow.allium`、`specs/expr.allium`
- 实现：`crates/rtcl-ir/src/{bytecode.rs,opspec.rs,opcode.rs}`、
  `crates/rtcl-parser/src/{compiler.rs,expr_compile.rs}`、
  `crates/rtcl-vm/src/interp/{vm_exec.rs,eval.rs,eval_site.rs,types/expr.rs}`、
  `crates/rtcl-vm/src/interp/commands/{misc.rs,control.rs,loops.rs,proc.rs}`
- 门禁：`judge/run.sh`、`judge/sweep.sh`、`judge/gates/quick-gates.sh`、
  `judge/gates/rest-gates.sh`、`judge/crash-gate.sh`、`judge/crash-wasm.mjs`

## 7. 统一页表/代码身份/符号表收口（2026-12-25，`refactor/delete-oo-state`）

- `Interp.pages: PageTable`（原 `code_pages`）承载代码页（ByteCode/Wasm 多入口）、typed data/object/string/stack 页；`PageId { page_no, epoch }` 提供代际安全句柄，`page_by_id`/`typed_by_id` 拒绝 retired/旧 epoch；非代码页支持 `release_retired` + `recycle_released` 槽位复用（复用 bump epoch），代码页号保持单调。
- 代码页多入口：`Page.entries` + `install_bytecode_entries`/`install_wasm_entries`、`bytecode_entry`/`wasm_entry`；`exec_bytecode_at` 按入口 pc 起始执行；`replace_*`/`retire` 校验入口表。
- 字面量池：页装 proc 体/lambda/OO 方法常量缓存按 `CodeAddr` 存入 `const_pool_pages`（`exec_bytecode_at` 使用），重编译替换前 `const_pool_evict_at` 失效旧常量；eval/boot/module 非页装单元保留指针池过渡。
- 符号表：`SymStore` 封装 `Rc<RefCell<StringPages>>`，`Interp.syms`/`RuntimeShared.syms`/`CallFrame`/`vars.rs` 经 `lookup`/`intern`/`get_owned`/`with_pages` 访问，调用方不再持有 RefCell guard；audit 由 243 降至 14（strict PASS），剩余站点全部位于受控封装内部。
- TIP #280 命令帧栈：`Interp.cmd_frames_page: Option<PageId>` 指向统一 `PageTable` 的 `PageKind::Stack` typed 页（载荷 `Vec<tip280::CmdFrame>`），替代内联 `Vec<CmdFrame>`；`Interp::{cmd_frames,cmd_frame_count,cmd_frame_top,cmd_frame_get,cmd_frames_is_empty,cmd_frames_push,cmd_frames_push_many,cmd_frame_pop,cmd_frame_top_mut,cmd_frames_take,cmd_frames_restore,cmd_frames_drain_above}` 为唯一访问面，tip280 push/pop/rebind、debug `info frame`、eval root 判定、uplevel 来源与协程 CmdFrame 冻结/回放全部走页 API。
- 命名空间求值帧栈：`NsState.ns_frames_page: Option<PageId>` 指向统一 `PageTable` 的 `PageKind::Stack` typed 页（载荷 `Vec<NsEvalFrame>`，字段 `namespace/frame_id/level0/call_text` 同帧），替代 `ns_stack`/`ns_frame_ids`/`ns_level0`/`ns_call_text` 四平行向量；`Interp::{ns_frames,ns_push_frame,ns_pop_frame,ns_take_frames,ns_restore_frames,ns_split_off_frames,ns_extend_frames,ns_replace_frame_namespace}` 为唯一访问面，`in_ns_body_scope`、OO `run_define_script`、uplevel 裁剪、协程 floor、package/event 全局快照、test_support 隔离、debug/TIP280 视图全部走页 API。
- 帧栈原型：`interp/frame_stack.rs` 提供 `FrameDesc`/`FrameHeader`/`FrameStack`（push/pop、`push_call`/参数窗、`return_frame` 返回窗、tailcall、unwind、snapshot、Stack typed 页、按需增长操作数区 Growable 帧 `FrameDesc::growable`/`FRAME_FLAG_GROWABLE`，返回槽容量按子帧弹出后计算），尚未接入 `CallFrame`/协程/OO active；布局对照见 `specs/WASM-ABI-FRAMES-2026-12.md` §4。
- `CmdSites` 已迁 typed Data 页（`PageId` 句柄），`shadow_fold_cache` 已迁 typed Data 页；`oo.internal` 标记为内部虚拟命令（错误归因透明，不写入 cmd cache，不重写 wrong-args 头、不落 trampoline errorInfo 帧）。
- 门禁（2026-12-26）：judge 97/0、sweep 0 分歧、probes 630/0、crash-gate 127/7（基线 `13d40751` 119/15；残留 4 项既有基线）、wasm crash gate 52/52 PASS、workspace 测试全绿、rtcl-vm 1007+/0、rtcl-oo 36/0；acceptance 目标回归已修复（basic/info/namespace/namespace-old/oo/http11/interp 直跑 0 failed；unicodeNormalize 单机 160s 80728/0，acceptance 150s 窗口超时属环境，httpProxy 外网 ERR 属既有环境项）。
- 未完成项：`oo.internal` 仍为内部虚拟命令 Rust 回调（`my`/`myclass` 已实体化为对象命名空间 builtin 命令）；`RuntimeModuleDef` native install/uninstall 未替换；`Interp.frames` 仍为 `Vec<Box<CallFrame>>`；`tk-nsh`/`capi` 等 14 个受控 borrow 站点待页表化。
