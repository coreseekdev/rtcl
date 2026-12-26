# ARCH-TODO — 架构清欠清单（状态账）

> **2026-12-10 整理**：已完成条目压缩为一行；每轮长篇叙事、附录脚本、
> 探针原文均已删除（脚本已入库 `judge/fuzz/`、`judge/gates/`，细节在
> git history 与本文件旧版）。本文件只保留**当前状态**与**未闭项**。

## 0. 口径

- 判定以 oracle 实测为准：`.refer/tcl910/inst/bin/tclsh9.1`；
  judge / sweep / probes / crash-gate 数字必须用当轮新构建的二进制。
- 「已完成」= 机制层落地并有提交与门禁数字；「余项」= 已知仍红的
  测试文件/块或明确未做的结构项。
- **禁止 ADHOC 修正**：任何修复必须落在统一机制/咽喉（命令解析、
  错误帧、变量链接、编译/表示层、门禁口径），不得按测试用例或命令
  名特判。已知且不修的差异必须走「skip + self-oracle + reopen 条件」
  （见 `judge/acceptance/known-skips.txt`、`specs/DIVERGENCES.md`）。
- 当前门禁基线（2026-12-16，`fix/acceptance-cleanup` 批；acceptance
  `failed=0` / `err=1`（httpProxy 环境网络超时），`passed/runnable=162420/162420`）：

| 门 | 数字 |
|---|---|
| judge（语料文件） | 97 / 0 |
| sweep（双引擎差分） | 0 分歧 |
| probes（新增 DIFF） | 0（基线内 pkgconfig 1 名；探针回归已清） |
| crash-gate | 134 / 134 |
| acceptance --gate | failed=0 / err=1（httpProxy 环境超时；known-skips = zlib 4 + IR 豁免） |
| unit（rtcl-vm） | 949 / 949 |
| coroutine / subst / package | 79/3/0、71/0、402/1/0 |
| oo / tailcall / exec | 372/0、29/11/0、97/101/0 |
| expr / regexp / history / lrange | 2137/31/0、253/4/0、62/0、1764/2/0 |
| binary / trace / namespace / basic | 665/86/0、273/17/0、310/4/0、113/34/0 |
| zlib | 68 / 0（4 例引擎布局差 skip + self-oracle，用户裁定不 reopen） |
| tcl-stdlib / chan | 21 / 21、42 / 42 |
| io / error / info | 481/0、318/0、285/3/0 |
| bench（8 项） | quick-gates 门禁（比值核对值一致） |
| wasm | unknown-unknown（默认/core）、wasip1（wasi）三轨构建绿 |
| build warnings | release / test-support / workspace check 全 0 |

## 1. 当前余项

| 项 | 内容 | 归因 / 下一步 |
| --- | --- | --- |
| zlib 编码器布局（已裁定） | 官方 4 例（7.8 +15B、12.1 −9B、12.2 −1B、8.16 +377B）断言系统 zlib 长度；解压内容/长度全等 | **已按引擎差异处置**：`judge/acceptance/known-skips.txt` 经官方 tcltest `-skip` 跳过（不改 `.refer`）；`judge/gates/zlib-layout.sh` 以 miniz 输出为 self-oracle 钉形。reopen = 移植 zlib deflate/换兼容引擎（**用户裁定 2026-12-14：本轮不 reopen**——skip + self-oracle 为终态口径） |
| IR/字节码格式（已裁定） | opcode/编号/汇编文本/getbytecode 指令名/IR 形状属引擎内部表示；`assemble.test`、`namespace-55.2`、`compExpr-8.1..8.4` 断言 Tcl ISA 名/形态 | **2026-12-12 用户裁定豁免**：known-skips 经官方 tcltest -skip；self-oracle = rtcl-parser/rtcl-ir ISA 往返单测 + judge。reopen = 实现 Tcl-ISA 兼容视图 |
| 环境 ERR | `httpProxy` 访问外网超时（唯一 ERR）；`httpPipeline`/`utfext`/`testobj` 等 skip 属平台/约束面 | 环境不可得，旧基线亦 ERR；平台约束不伪造结果 |
| Unicode 18 类别/大小写表 | normalize 表已 Unicode 18.0，probe5/6（Adlam 等）对齐；类别表仍是旧版子集（例 U+1E6C0：oracle `string is alpha`=1 / rtcl=0） | 生成 Unicode 18 Data 全类别/大小写表并回归 utf/unicodeProperties 约束面 |
| test-support 约束面（ARCH） | 已补 `teststringbytes`/`testutfnext`/`testutfprev`/`testnumutfchars`/`testgetunichar`/`testfindfirst`/`testfindlast`（utf.test 389/10/0，encoding.test 213/21/0）；仍缺 `testencoding`/`testregexp`/`testchannel`/`testlistapi`/`testobj` 与 `namespace import -force ::tcltest::*` 可见性；`serverNeeded` 需兼容 HTTP 服务且慢测分段 | 按约束解锁批补齐测试专用 C 对应物 + 可见性单源；每批只注册完整可过的命令（避免翻转约束后新失败），并同步 baseline skip 数字 |
| ByteCode 规范与统一执行链（2026-12-18，P0 文档） | **新增**：`specs/BYTECODE-SPEC-2026-12.md` + `specs/bytecode.allium`（allium v3；`allium check specs/interp.allium specs/bytecode.allium` 0 诊断）。规范：I1 单一执行链 Tcl→ByteCodeUnit→VM（无第二解释器）；I2 单元自包含（ops/constants/locals/sites/source/foreach）；I3 指令→Site→source span/line（TIP280/errorInfo/trace/断点/disassemble 共用）；I4 诊断/调试为同一 VM/字节码的 `diagnostic_mode`（非 alt 解释器）；I5 版本化单元编码 v1（magic/version/flags/段表，供缓存/AOT/JIT/汇编/调试）；I6 无 fallback 静默降级。审计偏差：expr 字符求值器 + expr_compile 子集（`EvalExpr` 直调 `types/expr.rs`）、控制流门失败走宿主循环（`dict for`/`switch` 无编译臂）、`assemble` 私有 `AsmIns` 栈机、`subst` 直扫、`eval` list 快径直派、`--no-bytecode`/`RTCL_NO_BYTECODE` 实为 F4 诊断（`Agent.md`/`sweep.sh` 的“双引擎/tree arm”已过时）、`ByteCode.fallback` 事实上不可达；**调试信息格式已入 spec（2026-12-18 追加）**：spec §3.4 定义静态调试段（Source FNV64/长度、Site 含 text span/line/line_rel/line_delta/word_spans/count_cmd、LineMap、Locals 名表、cl_locs/const_cls TIP280 表、ForeachInfo）及其二进制记录与装载校验/行号算法、DiagnosticRecord v1（step/breakpoint/trace/disassemble/error 记录字段、断点解析 source_id+line→PC、帧/locals 视图）；allium 同步 ByteCodeUnit.sites/line_map_entries/local_names/continuation_line_count + SourceSite/SourceSpan/DiagnosticObservation 与规则；P1 编码含调试段校验，P2 诊断模式输出该记录 | **P1 已落地（本轮）**：rtcl-ir bytecode/codec.rs encode/decode/validate（RTBC v1、头/段布局、FNV-1a64 source 摘要、opspec 操作数种类校验、sites/word_spans/line_map/cl_locs/const_cls/Foreach/byte_consts 校验、拒绝 fallback/index_overflow）；UnitKind + ByteCode.kind（proc/lambda/OO 方法编译点标注）；disassemble 走 encode→decode 同一编码路径；附带编译器 line_map 修复（命令间清理 Pop 行号 0→前一命令行；内联括号 SubMark/SubEnd 误用内层 line_base）。测试：rtcl-ir codec 单测 2 + rtcl-parser 真实编译单元往返。**P2 已落地（本轮）**：删除 `--no-bytecode`/`RTCL_NO_BYTECODE`/`BYTECODE_FORCED_OFF`/`set_bytecode_disabled`，换 `RTCL_DIAG` + `set_diagnostic_mode`；VM 增加 `DiagnosticRecord` v1 step 回调 `set_diagnostic_hook`（pc/opcode/site/line/line_rel/line_delta/cmd_span/stack_depth/frame_depth/source，仅诊断模式+已注册时才触发）；sweep/crash-gate/bench/audit-scripts 改用 RTCL_DIAG，Agent.md/docs/PRODUCTION/BYTECODE-SPEC 同步；测试 rtcl-vm/tests/diag_hook.rs 验证源码关联。**本轮续（2026-12-18）**：诊断记录扩展（version + breakpoint/trace_enter/trace_leave/error/disassemble 事件；`set_diagnostic_breakpoints` 按 source_fnv+line[,word] 匹配；`DiagnosticRecordOwned` `RTDR` v1 序列化往返；`RTBS` v1 append-only 单元流支持 REPL 追加；测试 diag_hook 2 例/rtcl-ir stream 例/RTDR 例）；**P3 已落地（本轮）**：`::tcl::unsupported::assemble` 改为产出 `kind=assembled` ByteCodeUnit（PushConst/Pop/Swap/Over/DynCall/Jump/CatchStart/CatchEnd/CheckStack，经 encode→decode 同一 v1 格式后 `exec_bytecode` 执行）；删除私有 `AsmIns` 执行循环（仅保留编译期 IR/异常语境校验）；新增 SWAP/OVER/CHECK_STACK opcode，CatchStart/CatchEnd VM 执行与错误展开，Pop/DynCall 栈下溢检查；cmp_assemble/unsupported_assemble/assemble_honest_matrix/gen_assemble 与 oracle 全 0 diff。**P4 部分已落（2026-12-18）**：运行时 `eval_expr_checked` 先将可编译表达式字符串用 `try_compile_expr_with_options` 编成 `kind=Expr` ByteCodeUnit 由同一 VM 执行（括号/复杂语法仍回落 `types/expr`）；`eval`/`uplevel` canonical-list 快径已改走合成 ByteCodeUnit（`exec_value_words`）；**P4 续（2026-12-18）**：expr 编译器补 `&&`/`||` 短路与 `?:` 三目（新增 `JUMP_RAW`/`JUMP_TRUE_RAW`/`JUMP_FALSE_RAW` 无区域跳转 ops，避免未取分支被当成 inline body；opspec/census/display/classification/peephole 目标重映射同步；parser 测试更新，expr 逻辑/短路/三目与 oracle 0 diff）；**P4 续2（2026-12-18）**：expr 编译器补 `in`/`ni`（新增 `IN`/`NI` opcode，`strict_list` 成员判定）与数学函数调用（`EXPR_FUNC` opcode 调 `call_math_func`，支持逗号分隔多参），新增 `CANON_EXPR` 在 expr 值语境末规范化结果（保留中间字符串比较语义；nan/inf 回退运行时错误改写）；**P4 续3（2026-12-18）**：expr 编译器补字词关系符 `lt`/`le`/`gt`/`ge`（新增 `STR_REL cc` opcode，与数值 `<`/`>`/`<=`/`>=` 分开，按字典序比较）；保留裸标识符/布尔字面量回退运行时（避免 `true+1` 折叠错误帧差异与 invalid bareword 的 expr_check 校验缺口）；**P4 续4（2026-12-18）**：双引号替换串编译（`InterpStr`：字面量/反斜杠转义/`$var`/`[cmd]` 片段经 `Concat(n)` 拼接，单段/多段及独立字符串 expr 均走 VM，与 oracle 0 diff）；**P4 续5（2026-12-18）**：expr 编译 `=*`（glob）/`=~`（regexp，缺 regexp feature 时同运行时 InvalidOp）经 `EXPR_MATCH kind` opcode 入链；**P4 续6**：布尔字面量词（true/false/yes/no/on/off 唯一前缀）在含动态操作数的表达式中编译为常量，保留全常量表达式回退运行时（expr_check invalid bareword 与 `invoked from within` 折叠帧）；嵌套花括号/反斜杠 braced 字面量按运行时 `cook_braced_bsnl` 规则入链；**REPL RTBS 已接入（2026-12-18）**：`Interp::eval_record_unit`/`eval_record_stream` 捕获顶层单元并 append `RTBS` 流（前缀不改写；解析错误不追加）；CLI `RTCL_BC_STREAM=<path>` 在 `eval_interactive`/stdin mainloop 逐输入追加并保留既有文件前缀；单元取 `exec_unit_restore` 执行前捕获；集成测试 `crates/rtcl-vm/tests/rtbs_repl.rs`；剩余 P4 `nan`/`inf` 与全常量折叠帧特例保留运行时回退；**P5 部分已落（2026-12-18）**：`dict for {k v} $dict body` 字面量 varlist/body 在 proc/eval/顶层 slot 单元内联编译（新增 `DICT_FOR_START` opcode：严格 dict 解析+插入序快照后复用 Foreach 循环帧，kind=2 产生 `("dict for" body line N)`/loop-variable 标签，结果恒空、支持 break/continue/inline body/局部槽）；**P5 续（2026-12-18）**：`switch ?-exact|-glob|--? string pattern body ...` 多字面量形状编译为 VM 内联分支（值留栈 + `Dup`/`StrEq` 或 `ExprMatch(0)` + `JumpTrueRaw`/`JumpRaw`，body inline，`-` fallthrough，最后 `default` 兜底，无匹配 PushEmpty）；新增 `SWITCH_ARM_MARK { pat, line }` 与 `Region::SwitchArm` 复刻 tclsh `("<pattern>" arm line N)` 错误帧（匹配 pattern 而非组尾，line 按 arm body 相对行）；选项解析/单列表形式/dynamic 模式仍落运行时；**P5 续3（2026-12-19）**：`switch` 增加 `-nocase`（exact/glob 顺序折叠）与 `-regexp`（无 matchvar/indexvar 的 strict 编译错误透传；无 regexp feature 同运行时错误）编译，`EXPR_MATCH` 扩展 kind 2/3/4/5；剩余 `-matchvar/-indexvar/-integer`、动态 pattern、dynamic `dict for` 与 `subst` 入链仍待实施。**P5 续2（2026-12-19）**：`switch` 单列表字面量形式（`switch ?-exact|-glob|--? string {pattern body ...}`）也编译为 VM 内联分支：列表元素按源偏移重基 body 跨度（`compile_body_inline_span`），framed 上下文（顶层/eval）发射 `SwitchArmMark` 复刻 `("pattern" arm line N)`（含 `-` fallthrough 命中 pattern），proc 内 locals 路径与 oracle 一致（无 arm 帧）；剩余 `switch` 选项（-nocase/-integer/-regexp/动态 pattern）、dynamic `dict for` 与 `subst` 入链仍待实施；旧 `--no-bytecode`/`RTCL_NO_BYTECODE`/`BYTECODE_FORCED_OFF`，加诊断模式（`--diag`/`Interp` API、`no_fuse` 归诊断、sweep 改同 VM 未融合形对照）；P4 expr 全量编译入链（`types/expr` 仅编译期/错误面）；P5 控制流（含 `dict for`/`switch`）与 `subst` 入链、删宿主循环（`eval`/`uplevel` list 快径已入链）；P6 删 `fallback` + 文档清理 + 接 AOT 编码 |
| OO 可剥离（Bytecode Emitter 设计，2026-12-18） | `ExtensionHooks` 40+ 具名 OO 槽 + 对象命令/方法分派经 `CommandFunc` 回调；`rtcl-oo` 方法体已产 `ProcBody` 单元但对象命令仍 Rust 回调再 `eval` | **设计已落**：`specs/OO-BYTECODE-PEEL-2026-12.md` + `specs/oo-bytecode.allium`（allium 0 诊断）：`CommandEmitter` 数据表（command == bc emitter）+ 单一 `OpCode::ExtCall`/ext_registry（Bytecode 或 Service 两形），OO 方法/对象命令表数据化、卸载撤销表项+epoch 失效、OO 包自带字节码 AOT 且不入核心无条件 boot AOT。**S0 已落地（2026-12-18）**：`OpCode::ExtCall { ext_id, argc }`（opspec/census/display/stack-effect/编码）+ `ext_registry`（Bytecode/Service，owner 清理）+ VM 执行 + 编译期 `CommandEmitter` 表（eval/proc/OO 方法体编译路径，注册/注销 bump epoch，含 3 单测）；**S1 部分已落地（2026-12-18）**：OO 对象命令精确 guarded emitter + 安装期 4 条前缀规则（`::oo::`/`oo::`/`::tcl::oo::`/`tcl::oo::`，guard=Object/Builtin）覆盖静态内建；模块 owner 卸载清表；单个 FxHashedMap + `CommandEmitterSource` O(1)/前缀 查询免扫表复制 → ExtCall 到单一 `oo` 服务（dispatch_values 重解析，缓存不悬垂），方法体仍 ProcBody 单元；oo crate 21/21、39 OO 探针 0 diff；**待实施**：方法调用链/next 单元化、S2 清 `ExtensionHooks` 具名槽、S3 模块字节码包、S4 核心去 OO 残留。**S2 部分已落（2026-12-18）**：bytecode 3 + rename/command_replaced 3 + rename_detach/attach_aux 2 + frame/error/define/suspended 4 + define_prefix/next_frame/prelink 3 + namespace_inserted/deleted/helper_command_name 3 + namespace_children/info_entry/namespace_entry 3 + command_type_fallback/command_name_augment/family_target_override/info_subcommands 4 共 29 个具名钩子移除（另 hidden 键入 CommandTable `hidden_keys`、Object facet usage/help/category 数据派生），改 `ext.*` 动态服务/数据表（`ExtensionHooks` 余 10 槽：namespace 虚拟性 3 / 虚拟命令 3 / coro 4；**续（2026-12-19）**：namespace 虚拟性 3 槽迁只读查询服务 `ext.namespace.*`，虚拟命令 3 槽迁 `ext.virtual.*` + 虚拟命令 token 数据表（owner 清理/fork_child 复制），coro 4 槽迁 `ext.coro.*` + 模块 token 状态表；`ExtensionHooks` 类型/安装面已整体删除；core coro token 字段改名 ext_state） |
| 性能 backlog（ARCH） | wasm 共享线性内存、perf-lint 存量、JIT 原生 lower、call_proc 帧缓存、foreach 路由、dloop/OO/set 元素存储、AOT 载荷压缩/source 外置、`ExtensionHooks` 数据化等 | 按 `TODO.md` 性能节与 `bench/BASELINE.md` 数据驱动；非验收阻塞 |
| panic 零化 / 诊断段裁剪（2026-12-22，新） | release 8.36MB / RSS 8.56MB vs tclsh 7.30MB；stable `panic=abort` 下仍保留 `.data.rel.ro` 286KB（约 8,395 条 `Location{file,line,col}`，~200KB 为源文件路径/行号，`OPS` 仅 11.2KB）+ `.eh_frame` 402KB + `.eh_frame_hdr` 52KB + std `gimli/backtrace_rs`（`-C force-unwind-tables=no` 不能删 std，tiny 仍 157 gimli 符号）。这些是同一项诊断/panic 元数据；依赖路径主要来自 `regex-syntax`/`regex-automata`/`aho-corasick`/`rustyline`/`miniz_oxide` 等（及 rtcl 自身 `panic!/unwrap/expect`/索引检查）。 | **新 ARCH 项（用户 2026-12-22 定调）**：① 机会成熟时 vendor 关键依赖（regex 栈/aho-corasick/rustyline/miniz_oxide 等）及 std 替代面，逐个处理 panic 产生点，把 fallible/内部不变量改为 `Result`/显式错误/受控 abort，争取整个 rtcl core（ir/parser/unicode/vm/oo）no-panic（不靠隐藏崩溃面换取体积）；② 每批以 crash-gate/crash-wasm/fuzz + probes/judge/sweep 验证不 panic，并记录 `.data.rel.ro`/`.eh_frame`/RSS 收益；③ 过渡期可保留 nightly 可选尺寸轨（`-Z location-detail=none`、`panic="immediate-abort"` + `-Z build-std=std,panic_abort`），但默认 stable 构建不以 nightly/objcopy 破坏 backtrace 为终态；④ 仓库侧可先加 panic 点清单/静态扫描与 no-panic 边界测试，vendor 后逐 crate 收敛。 |
| JIT / Tk / 审计基础设施 | JIT 暂停（路线 C + TASK-JIT-WASM.md）；Tk/nsh 渲染/a11y/IME/跨平台；审计余项、sysctl perf_event_paranoid、clippy 文件棘轮 | 独立路线图批次，bench/门禁数据驱动 |

### 全面审查：性能 / 数据耦合 / wasm 体积（2026-12-18）

基线：`judge/gates/bench-compare.sh`（tclsh9.1 比值）、native 启动、twiggy 符号化归因
（命名构建 `STRIP=false DEBUG=1`：无 OO 29.25 MB vs 链入 OO 33.66 MB，只比代码段/数据段）。

| 项 | 证据（定位） | 状态 / 下一步 |
| --- | --- | --- |
| crc32 逐位循环（每字节 8 轮） | `zlib::crc32` ← zipfs 标准库容器打包对 2.1 MB 84 文件 CRC；启动 `container=55–68 ms`（总 60–80 ms，tclsh 10 ms） | **[x] 已修（0d339592）**：4 路切片查表（const 表 4 KiB）→ container 11.5–14 ms，启动 20–30 ms（比值 6.6×→2.4×） |
| 内嵌族表逐行扫描 | `ens_family_subs` 每次命令类型判定与 `note_builtin_ensemble_cmd_count`（每个 builtin 分派）都 `include_str!.lines().find_map` 扫 11 行 | **[x] 已修（0d339592）**：const fn 编译期建表（无 LazyLock，embedded 可用）；300k args 基准 422→265 ms（args_20k 4.66×→2.80×） |
| 族根判定仍是每调用字符串比较 | `note_builtin_ensemble_cmd_count`/`resolve_cmd_type` 查 11 项 | 待办：family 标记落到命令登记（CmdEntry/内建分派描述）数据里，分派时零查表（数据耦合替代查表代码） |
| expr 求值是逐字符解释器 | `types/expr.rs::eval_expr_gen`：每次调用重建 `Vec<char>` 解析；`[cmd]` 经 `collect_bracket_command` 拼新 `String` 再 `interp.eval`（每层 bracket 一次 parse+编译装配）；fib24 1.64× | **待办（收益最大）**：expr 文本→AST 缓存（或直接编成字节码），bracket 命令直接复用编译单元 |
| proc 调用帧准备开销 | fib 剖析：`call_proc` 与 `exec_bytecode_with` 各 ~23% self（帧池取帧/`phys_*` Rc 克隆/`push_cmd_frame`/槽绑定/`decode_proc_return`） | 待办：按 `perf script` 栈逐项分解后做帧准备缓存（TODO 已挂 `call_proc` 帧准备缓存余项） |
| OO `uninstall` 在 wasm 静态链接 OO 时不可达（已裁） | `rtcl-oo` 卸载面（`uninstall` 17.8 KB + 清理助手）只被 `unload_runtime_module` 调；wasm 的模块装卸用于 JS dynmod，宿主/测试不卸 `oo`（静态 OO 随引擎实例生命周期） | **[x] 已修（本轮）**：`rtcl-oo` feature `unload`（native 默认开；`rtcl-wasm` 以 `default-features = false` 取）；默认 wasm raw 4,478,660→4,454,508、opt 3,518,651→3,497,233、gzip 1,407,359→1,402,326。API 注记：wasm 上 `unloadRuntimeModule("oo")` 只走通用层，不再清理 OO 命令表（宿主不调用） |
| `info frame` 渲染为文本后被 `dict get` 重扫 | `frame()` 逐个 `format!` 拼文本 `Value`；`dict get [info frame 0] line` 需再按 list 解析（scan_element/parse_elements_viewed）——tip280 负载 2.4–3.3× | **[x] 已修（本轮）**：`info frame` 直接构造 `Value::from_list` 键值对（`tcl_quote` 本就是 list 元素序列化同一 convert_element，输出逐字节等价，judge 97/0）；tip280 负载 instructions 1.535e9→0.922e9（−40%），bench tip280_5k 2.39×→**1.33×**（16.7→8.9 ms）。这就是“数据耦合替代文本往返”的直接例子 |
| OO 体积压档实验（负结果，保留为旋钮） | `[profile.release.package.rtcl-oo] opt-level = "z"`：默认 wasm opt 3,518,998→3,376,389（−142.6 KB，gzip −41 KB），但原生 `bench/scripts/oo_bench2.tcl` 2.63→3.29 s（+25%）；`opt-level = "s"`：3,480,799（−38 KB）且 +10% | **已回退**（性能目标优先）；若部署以体积优先可在发布配方按包启用该档，代价按上数字计。结构性 OO 缩小仍需代码级（冷管理面/`format!` 归并） |
| `has_ns_sep` 双遍扫描 | 每次变量名访问 `strip_paren`（find_paren 扫描）+ 前缀 `windows(2)` 查 `::`；dict 负载 2.85% self + 调用面 | **[x] 已修（本轮）**：单遍字节扫描（遇 `(` 即假、见 `::` 即真，同 `strip_paren` 语义）；实现更短且无迭代器开销（bench 噪声内） |
| string 子命令解析/usage 线性扫表 + `string map` 单字符走 StrSearcher + `info frame` 每字段 `format!` | string 负载：`cmd_string` 10.7% self（每调用扫 `STRING_EXTRA_SUBCMDS`/`STRING_SUBCMDS`/usage 表）+ `StrSearcher::new` 9.5%+`next_match_back` 3.6%（`string map` 单字节键 `str::replace` 通用模式器）；tip280：`frame()` `push_str(&format!(..))` 每字段一次临时 String 分配 | **[x] 已修（本轮）**：`resolve_string_subcmd` 精确名一次建 Fx 索引（前缀/错误回落原表）、`string_subcmd_usage` Fx 索引、`invoked_leaf` 用 `ns_leaf`、`string map` 单字节键手写字节扫描；`frame()` 改 `write!` 直写。机器指令数（同负载 `perf stat instructions:u`）：字符串基准 1.252e9→1.183e9（−5.5%），tip280 基准 1.535e9→1.421e9（−7.4%） |
| 局部剖析结论（未修，挂账） | dict 负载：`get_var_at`/`set_var_at`/`slot_index_of` 各 2.6–3.3%（`dict for`/`foreach` 体变量走按名路径，`slot_index_of` 线性扫 locals；`slot_table` 已带编译 locals 表 → 可加 name→slot 数据索引）；`unit_line_at` 2.4%（每命令换行计数）；tip280 负载余量：malloc 4.5%（`info frame` 的 Value/list 构造分配仍在） | 下一轮方向：数据索引（locals name→slot）/单字节模式快径/`info frame` 懒字段 |
| `apply` 每调用 list 克隆 + level0 Vec 分配（已续修） | memo 命中后仍每调用 `as_list()` 克隆 lambda 元素 Vec、`param.as_list()`、`frame_level0_args = Some(args.to_vec())` 分配 | **[x] 已修（本轮续）**：`as_list_ref()` 借用已落箱 List rep（未落箱仍按原路解析落箱）；`frame_level0_args` 改 `Option<Level0View>` 借用 args 切片（`Level0View` 加 `Deref<[Value]>` 保持 OO 读面），仅挂起/物化时转 owned。apply 负载 instructions 592M→555M（−6.2%，100k 次） |
| `apply` 每调用重建 lambda 定义（已修） | `cmd_apply`：每次调用 `parse_param_specs` + `body.to_string()` + `ProcDef` 装配（编译/代码已有 `lambda_code_cache`，定义没有）；apply_20k 3.8–4.1× | **[x] 已修（本轮）**：`lambda_def_cache`（term 文本 → `Rc<ProcDef>`，仅运行期非锚定 term；与 `lambda_code_cache` 同预算/清除点）→ apply_20k 3.77×→2.57×（22.1→14.6 ms） |
| TIP#280 逐调用登记 | `enter_arg_locs`：非纯整数实参每调用 `line_la` HashMap insert+remove + `literal_word_line_and_span`（args 基准 ~5%） | 待办：字面量实参的来源行可由编译期站点携带（站点的行缓存）或在帧内延迟登记 |
| 启动：容器重建 CRC 占指令 22.8%（已修，AOT 内嵌） | 旧实现每进程重建 64B 头 + stored zip（844 文件、3.68 MB、逐文件 CRC）+ 写盘，`crc32` 占启动指令 22.8%；运行期缓存（~/.cache）已废弃 | **[x] 已修（本轮，AOT）**：build.rs 用共享 `zipstored`（与 zipfs 同源）在构建期生成 `tcl_stdlib_container.zip`（头+全量 zip 含 CRC）`include_bytes!` 内嵌；运行时只校验 64B 头魔数与 EOCD 尾签名（O(1)）即直接挂载，零重建/零 CRC/零临时文件/零缓存目录。启动 `instructions:u` 55.23M→**43.62M（−21%）**，启动中位 ~19 ms；`RTCL_TCL_LIBRARY` 覆盖仍现场打包（pid 临时文件）。余量：stdlib 启动脚本（init/history/zipfs_procs/ext）仍每进程 parse+compile+注册——可做 boot 字节码 AOT（见性能 backlog「stdlib AOT」） |
| 启动：boot 脚本仍每进程 parse+compile（已修，字节码 AOT） | init/history/zipfs_procs/rtcl_ext 每进程 parse+compile+注册；boot 快照只在首个 Interp 后进程内复用编译产物 | **[x] 已修（本轮）**：`rtcl-vm/build.rs` 以 boot 同形（全局 ns、空遮蔽/无 trace、非诊断、默认深度、非 foreach 顶层形）编译四脚本为 v1 单元容器 `RTBA`（`OUT_DIR/tcl_stdlib_aot.bin`）；运行时 `stdlib_aot::lookup` 按源文本长度+FNV64 命中、校验形状/源文本/epoch 后 `decode_unit` 缓存直交同一 VM；`RTCL_TCL_LIBRARY` 内容变化或诊断模式等形状不匹配时按需重新编译为同一 ByteCode 单元。启动 `instructions:u` 43.62M→**37.78M（−13.4%）**；AOT 载荷 53,633→**24,289 B（−29,344 B，−54.7%）**：`FL_SOURCE_EXTERNAL`（codec flags bit6）外置 source 字节段，运行时以脚本源文本长度+FNV 校验后 `decode_unit_with_source` 装载（普通 decode 拒绝缺源）。OO 相关包（msgcat/cookiejar/auto_mkindex 钩子）不入 boot AOT |
| 启动余量（部分已修） | 4 路 crc 仍占容器 3.68 MB 打包 8.5 ms 的 5.9 ms（串行查表链）；容器另有中间 `to_vec`/二次拷贝 | **[x] 本轮**：crc32 4 路→8 路（8 KiB 表，每 8 字节 1 轮；3.68 MB 5.9→0.34 ms）+ `build_stored_zip_into` 直接写入带 64B 前缀的 `data`、entries 借用切片零拷贝 → 空脚本启动独立中位 24.5→19.7 ms（门禁 bench-compare 24.5 ms，机载噪声大）。余量：mount/解析 2.4 ms、init.tcl 2.7 ms、history 1 ms、zip 头/目录（~2.5 ms）、每 Interp 克隆容器 3.68 MB；内嵌表可一次物化 / 容器读盘缓存（须带校验，/tmp 不可信） |
| 启动余量（历史记录） | 改前启动 60–80 ms：容器 55–68 ms（逐位 crc）→ 4 路后 11.5–14 ms | 见上（已并入） |
| OO 体积归因 | 链入 OO：代码 +585 KB raw（rtcl_oo 414 KB/335 函数；连带拉入 rtcl-vm 63 KB——主要是 `cmd_package` 族 35 KB〔解耦后不再链入〕；std/胶水 17 KB）；wasm-opt 后本轮实测 +411 KB。OO 自身 275 KB 源（高密度单行风格），top50 函数占 59%（uninstall 17.8 KB、info dispatch 7.8 KB、defwords 等） | 下一档：`uninstall`/冷管理面按 feature 门控（可省 ~20–30 KB）、`info dispatch`/`defwords` 多次 `format!` 归并；结构性额度要靠侧模块与共享内存（`specs/` 系列） |
| `package` feature 与 OO 强耦合 | `rtcl-oo` 只用 `interp.pkg.{packages,packages_ifneeded,package_aliases}` 三字段，却要求 `rtcl-vm` 的 `package` feature → wasm 默认去掉的 `cmd_package` 族被 OO 拉回 35 KB | **[x] 已修（本轮）**：`PackageState`/`Interp.pkg`/`BootBlueprint.pkg` 无条件编译，`package` feature 只门控命令表与内置 provide；`rtcl-oo` 正常/独立构建不再启用该 feature（测试目标用 dev-dependency 补齐 `package require` 面） |
| 默认 wasm 丢 OO（已修） | `f04fa3bf` 去 OO 后 `rtcl-wasm` 无 `rtcl-oo` 依赖、`test-core.js` 仅核心面无 OO，但 `judge/crash-wasm.mjs` 仍按默认可 OO 断言 → 4 例 `invalid command name "oo::class"` 失败（该提交未跑 crash-wasm） | **[x] 已修（本轮）**：`rtcl-wasm` 加 feature `oo`（`std-track` 默认含，`core`/`wasi` 不含）→ `rtcl_oo::register_and_load`；`crash-wasm` 52/52。同管线体积（release+wasm-opt -Oz）：默认 raw 4,473,060→opt 3,514,891→gzip 1,401,215（无 OO 时 3,982,912→3,103,691→1,239,641；含 OO 净增量 raw +490 KB / opt +411 KB）；独立侧模块 `rtcl_oo` 构建与装载仍待做 |
| 扩展钩子接口（36 字段 / 51 调用点） | `interp/extensions.rs` 全部走 `Option<fn>` + 薄分发 helper，空载每点一条判空；不在热点 | 记录：当前设计无需“寄存器/栈帧数值约定”改造；O 的耦合是 crate 源码级边界（见 `specs/LLM-VFS` 外放讨论），热替换按共享内存方案另案 |
| 剖析方法提醒 | `perf report` 合并图会把内联帧归到错误调用者（曾把 fib 热路径误显示为 `dispatch_dynamic`）；按 `perf script` 原始栈确认 | 记录 |
| 本轮验证（诊断/P3 assemble/eval 快径/OO S1/外置源 AOT，2026-12-18） | bytecode 诊断事件 + 记录/流序列化 + assemble 统一 ByteCodeUnit + eval list 快径 + OO 对象命令 guarded emitter（O(1) `CommandEmitterSource` 查询）+ AOT 外置 source | 门禁：judge 97/0、sweep 0、crash-gate 134/134、rtcl-vm lib 958、rtcl-ir 12、rtcl-oo 21/21、39 OO 探针 0 diff、assemble 探针 0 diff、tcl-stdlib 21/21、boundaries ok、allium 0 诊断；native 启动 `instructions:u` 37,913,845（前 43.62M，−13.1%）；native AOT 容器 24,289 B（外置源后；wasm ext AOT 1,803 B）；wasm perf 轨 raw **4,514,131** / opt **3,540,753** / gzip **1,407,462 B**（`./build.sh`；布尔/braced 字面量编译使 opt +1,953 B，仍较 P3/S1 前基线 3,546,905 **−6,152 B**；std-track 省略 jimtcl 11 命令并留 `--features ext_jimtcl` 可选；native 启动 `instructions:u` 38,029,842；native AOT 24,289 B；crash-wasm 52/52、judge 97/0、sweep 0、probes baseline 无新 DIFF、vm lib 958、parser 30、OO 探针 39/39、`ext.*` 服务化/数据表化共 29 槽移除，余 10） |

### 收官轮一行账（2026-12-13/15；详证见对应提交注与 specs/）

- [x] **region-arena**（77dc14a8→91012683）：区域分配器首期形——per-dispatch 子区栈（mem_epoch）+ REGION_PAYLOAD 位 + 箱恒堆窄区（仅 >16B 新鲜字节缓冲归区）+ 六提升咽喉族全落；acceptance failed=309、wasm32 0 err、unit 944/0；四负载分配净零如实入档（残留 = Tier1 融合 append + std String 排除面 → 二期：escape 标记/融合 append 归区/宽区案）
- [x] **N2**（9a5584e6→19b23a47）：icu_ffi.rs = tclIcu.c 对应物（FFI unix 非 wasm 门 = wasm 门控范本）icu 52→0、util 67→0、msgcat 15→0（三套件 oracle 同分）、encoding 25→1（余 24.3 std 通道 lazy-std 归因）；vars 相对限定名 9.1 定义-ns 律（四语境探针裁决）+ N1 元素键守卫回补
- [x] **P3**（00b4207c→845ef04b + 905ef3ab）：Value offset+len 子串视图 + 短径截断，分配收益 −25/−20/−12.5/−33%、bench 8 OK；wasm32 布局可移植化（FrozenStrBuf 去 _pad 两宽度同构 + ViewStr 关系形断言，check 4×E0080→0）
- [x] **ffi-unify**（9605456a→c0a06801）：动态面统一抽象（静态/dynmod/dlopen 三后端 + native_dlopen_available 谓词单源 + 24 形矩阵探针）+ wasm 链接真因（N3 波 exec/env 门缺失，非 c99.rs）+ oracle 形钉正 5 处；三轨 check 0 error + node 26/0
- [x] **N3**（d81b984b×9→0b2e69a1+cbc51dbd）：tcl::process 全语义/env environ 镜像/returnOpts 原位覆写（execute-8.4 七面矩阵复核）/lset 越界形/time·timerate C 算法；lset 21→0、process 10→0、env 14→0、cmdMZ 12→0、utf 18→0、exec 12→1、init 11→3
- [x] **load 静态臂整链**（9fed2c7f）：tclLoad.c 逐臂（静态注册表/NOTSTATIC·NOLIBRARY·UNSAFE·WHATLIBRARY 四错误形/per-interp 在册/Tcltest_Init 对应物/testpreferstable/TIP #268 prefer 初始化回归修复/选项窗·target 前置·prefix 猜测三律）；load.test 30/0、package 401/1、ioCmd 3→0
- [x] **区域普查批**（b0c626d4）：specs/region-arena-census.md——分配点 9 类/逃逸 14 项/候选 A 命令分派子区栈/ownership 位/P3 接口契约/9 开放问题（实现批全裁决）
- [x] **interp-gamma2**（38918d17→8c8d98aa，限额中断后调度方独立验证合入）：interp.test 64→4（355/31/4）——interp limit 全实现（命令数/墙钟 limit + granularity ticker + 回调/阻塞 after 截睡/vwait 到点轮）+ 别名/删除边界律（Bug #641195 顶掉断命令/aliasTable token/整树递归删+下一命令武装查）+ 完成码穿越/invokehidden -global/-namespace/选项面；余 34.4-34.7（cmd_count 边界 +2 vs +1）记录；acceptance failed=210（−60）、unit 947、probes 631/1、bench 8 OK
- [x] **rep-shimmer-tails + 合并后修复**（b99d23be→9c3bf8a4；af589fbb）：string→list 反向 SetListFromAny + bytearray repr 渲染分支 + imm 字面量撤 PushInt（字面量恒堆 pure string）；调度方补 compare -length 0 守卫并合并，随后合并后修复批——cmd_uplevel 单参无串 list 快捷分支（oracle TclNRUplevelObjCmd，uplevel-8.0 清）、run_eval Return 解码 gate（oracle TEOEx_ByteCodeCallback numLevels==0，safe-8.10 清→142/5）、数值 shimmer 缓存（SetIntFromAny/SetDoubleFromAny 双表示保留原串+清 no-str-rep 位；canonicalize_result 数值 rep 规范形 expr-13.2；try_set_imm_i64 堆 Int 槽→imm 恢复 incr 热路径：bench sum_loop 24.34→4.5ms、apply 37.4→26.7ms、全项零劣于合并前）+ boundaries 错误码单源化 43 处（boundaries ok）；acceptance failed=210（−2）、err=20（clock/io 60s 超时@host load 5.8，solo 78/81s 全过）、unit 947、probes 632/1、bench 8 OK
- [x] **顶层 const 槽值落全局**：top_slots_refresh_const_aliases 置 aliased 时把非空 ts 槽值转移回全局并清槽（与 top_flush 同律）——修复顶层 `const x 0; puts $x` 读不到（值留在 ts 槽、aliased 后走名路径）；unit 947、probes 基线、var/info/interp 保持
- [x] **interp-34.4-34.7 残面清零**：CmdSite::count_cmd（内联 `for` 头/起始脚本不入 `info cmdcount`——oracle INST_START_CMD 账）+ limit 检查移至命令分派完成点（oracle NRCommand post-command；op_begin_cmd 预检移除）+ `resource_limit_check` 报错以 exceeded 位为准 + limit 设置臂清 exceeded（Tcl_LimitSetCommands/SetTime 律——回调移除/重置 limit 不报错）；interp.test 355/4→359/0，limit 触发映射 k→a 与 oracle 逐点一致，acceptance failed 210→206、GATE-RED 0、unit 947+365、wasm32 check、probes/bench/boundaries 保持
- [x] **lseq-series**（92080058/b6030aa9/66c39aa7→8be96b18）：arithseries 表示保真——lseq 恒产 Series rep + lrange/lassign/lreverse 保真 + representation arithseries 形 + 10 命令族保 rep（lsearch/lmap/join/lsort/lreplace/concat/foreach/array for/expr in·ni/llength/lindex）+ NaN 角族（ARITH DOMAIN 三元列表抬升码/大写文案）；lseq.test 18→0（130/0）、探针 lseq_series91 38 用例 oracle diff 空、acceptance failed 270、unit 947、bench 8 OK
- [x] **string shimmer**（46352e57）：char 级 10 子命令（index/length/range/reverse/wordend/wordstart/first/last/map/replace）SetStringFromAny——list/dict/series/concat/int/big/float/path 整对象转 string 型（串物化+drop_rep+型位+path 位清；bytearray 例外不 shimmer；无字节表示态仅置型不落地）；探针 string_shimmer91 24 形 oracle diff 空；acceptance failed 288（−2）
- [x] **coro-suspend**（9a8bc2b5→d8280057）：挂起冻结四机制——帧归属位（frameless 单元不弹帧）/coro floor（resumer 帧链离栈）/入口单元化（合成 BeginCmd+DynCall）/Rust 循环续体（RustLoopResume 续体+pc 退回分派 op）；coroutine 35→11（24 族收：1.5/1.6/1.8-1.10/3.1/3.5/4.1-4.3/4.6/4.7/7.2/7.4/7.7/8.1.1-2/9.1/9.2/9.8/9.9/10.1-10.3）；余 11 族归因入账（subst 段截断/expr 中段状态 12.1=yieldto 删 ns 双机制/vwait 7.13 flaky/coroinject 末支）；acceptance failed=290、unit 944、wasm 0 err
- [x] **P1+β**（9aacdbb9/4353b373）：失效纪元统一（invalidate 单点 + 67 调用点 + 矩阵等价证明）+ OO 反射/property（ooNext2 21 块清零、ooProp 59/59 oracle 同分）
- [x] **N1**（b9787f70→ac32ae48）：package 149→2（tclPkg.c 逐函数移植）、safe 135→6、safe-stock 11→2（safe 链根因 + zipfs file 谓词 + 元素键分段单源）
- [x] **F2**（3e164ad4→e26cecee）：X15 usage 普查 392→1、oo 四小面（singleton/-errorstack/ObjN 树计数/nextto 全形）、file 普查缺口、fCmd 选项吞尽下溢 panic 补修
- [x] **G2**（feat/g2-smallfaces）：通道写孤立代理判废单源（EILSEQ + 出字表协调）+ VT(0x0b) 词间空白单律
- [x] **H2**（137a3e99）：chan usage 头全形单源（六站点收口）+ 通道写孤立代理复核零改动 + http.test 挂面解除（事件环路验收）
- [x] **IO2**（3d28471e→cafa8f8f）：fileName 121/0 oracle 同分（DoGlob 重写）、fileSystem oracle clean（PATH_REP_FLAG + INNER_FILE_SUB）、parser 续行律、反射写判废单源
- [x] **SV**（b74187f2）：binary 数值桥值面 + rep 位三面 + -profile tcl8 孤立代理接受面
- [x] **string-faces**（3f2c2338+4f1fa3e4）：孤立代理桥单源 + rep 纯度位——string 693/0 oracle 同分
- [x] **事件环路重构**（d25185a7）：线程级队列 + OwnerHandle + 分派单点（tclTimer.c ThreadSpecificData 对应物）——interp-29.3.10b/11b 转绿、http.test 挂面解除、event.rs 0 unsafe
- [x] **上层架构审查**（2026-12-12）：事件环路/编译形状/Interp 骨架/表示层四向勘定——除编译形状契约（IR 豁免口径已裁定）外全部落地（P1/P2/P3/事件环路各波）

## 2. 已完成（一行账）
- [x] **OO 生命周期二期 + 作用域/错误面机制（2026-12-11）**：`Tcl_BackgroundException` 空闲队列（`pending_bg_errors`）与 bgerror 分发单源，隐式销毁（rename 空名/namespace delete/类级联）析构错误转后台、显式 `destroy` 同步传播；析构器变量链接存活（frame teardown 不摘 `Var.link` 别名）；`my eval` 走 namespace-body 帧原语（`eval_namespace_body`：独立 level、level0=调用词、未限定变量落 ns、`upvar 0` 别名持久）；`CreateWithNamespace` 泛化 create 的 ns 选择；类/对象命令并入 namespace export 候选（oo-2.7/2.8）；`createWithNamespace` 实现（11.7/11.8/19.2）；`self method/target/call` 按链条目身份（`ChainEntry.name`）报告；destroy 过滤（12.2/12.8）；teardown 顺序 = 析构→级联→`torn_down` 窗口→ns 子对象→ns 表/变量（unset trace 先于对象释放，oo-11.8/35.7）；`proc_arity_error` 的 EnsRewrite 状态配对与过程体入口清根改写（嵌套 ensemble 头词）；`varname` 跟随链接并落 ghost Var。oo.test 315→372（全绿）：15.6/15.14 `oo::copy` 命名空间命令复制；7.6/7.10 `next` 同层帧（`level_transparent`、`chain_invalid`、词法 helper 回退）；27.x 方法合成名参隐藏与 prelink 链接建名日志；18.x eval/define errorInfo 出口与 rename 跟随/删除墓碑；43.11 definitionnamespace 绝对名 not-found 形；16.10 `info object vars ?pattern?` 与有值过滤；36.9/36.10 定义脚本 Tcl 作用域（`uplevel 1` 回到定义语境）；28.1 定义词经 ns-body 派发；43.7 定义命名空间 unknown 前缀解析；15.9 `<cloned>` 独立求值语境与规范帧头；`next` 同层/链条失效、方法合成名参隐藏、DCM internal 续接与公开入口拒绝、prelink 链接建名日志；TIP500 私有变量子系统（`<epoch> : name` 私有存储、per-entry 方法帧 prelink、`my variable/varname` 私有解析、对象变量内省面）；`rename` 的对象/类级 mixin 自引用迁移；私有视图绕过类级 unexport。另：private 命令多词形执行普通命令（37.1/37.3）、export/unexport 清除 TIP500 private 位（40.2/40.3）、eval 方法虚拟 ActiveMethod 语境（`self` in `foo eval`，18.12）。


- [x] **OO 生命周期首簇（2026-12-11）**：`constructing/stillborn` 观察窗（destroy during constructor → `TCL OO STILLBORN`，oo-30.1/2）；`info object class obj ?className?` 可选布尔形（TIP 486，oo-35.1）。oo.test 315→324：stillborn constructor（30.1/2）、`info object class ?class?`（35.1/2）、unexport 后重定义恢复导出（4.6）、元类空 superclass 默认、改名 `my`/`myclass` 物化与析构清理（3.4/3.4a/41.2）、`namespace which -var` 前缀选项。
- [x] **namespace 解析/可见性批（2026-12-11）**：`resolve_command_common` 全局本地命令优先于 `namespace path`；path 条目 `::` 用 `qualify` 归一；ns 删除同时清理所有 path 列表条目；`info commands`/`info procs` 并入当前 ns path（本地→path→全局，尾名去重）；`namespace children` pattern 含 `::` 时匹配全限定名；`namespace export` 无参去重；`namespace import` 仅 `-force` 为空操作、导入环 `TCL IMPORT LOOP`；`namespace forget` 简单 pattern 按本地名、全限定按 original/first-link 链；`namespace which -variable` 不再做未限定全局回退；非全局空 ns eval 按 oracle 报错；ensemble 候选集并入嵌套 ensemble 命令，嵌套 `ns x0 z` 可派发；EnsRewrite 增 `arg_positions`（root 目标参数索引链），嵌套 ensemble 的动态/缩写子命令在根 source 位置落解析名；map 目标非 proc（builtin/ensemble）在 rewrite 作用域内分发；ensemble `-parameters` 必需词/usage 头与 as-invoked 命令名；`namespace unknown` setter 严格 list 解析；`namespace ensemble create` 替换同名命令（含全局裸键）；region pop 统一走 `pop_region`（vars 窗口不再旁路 CmdFrame/层级）。namespace.test 273→302（53.8/9 已由 unknown 改参后按新配置重算参数/子命令收口；余 52.11 unknown invoke、55.2 safe、7.7/8.7 teardown）。
- [x] **独立 Tcl nesting 度量（2026-12-11）**：新增 `tcl_nesting`；语义层数 = 活跃 proc 帧（`frames.len()`）+ 显式脚本求值层（root/eval/uplevel/namespace eval/文件体），inline catch/try/switch 与 proc 内联循环体不计。移除 `call_depth+eval_depth` 与 VM 逐命令 `call_depth>=max` 两道旧门；物理安全仍由 stack guard。`interp recursionlimit` 在目标为自身且当前层数 > 新 limit 时当场返回 `TCL RECURSION`。`interp-29.3.1-3/5` 对齐；C39 五形（998/499/998/998/998）逐形同 oracle；unit 914/914。
- [x] **mathop 编译形 + 命令解析优先级（2026-12-11）**：新增 ISA `Reverse n`；解释器按当前 namespace path/import 计算“字面头解析到 `::tcl::mathop`”的集合传入编译器，结合律算子（`+ * & | ^`）≥3 参编译为“参数左序求值 → REVERSE → 结合 op”（tclsh `CompileAssociativeBinaryOpCmd` 形），runtime 动态调用保持左折叠两形并存；path/import/遮蔽变更 bump epoch 重编译。同时修正 `resolve_command_common`：全局命名空间的本地命令先于 `namespace path`，调用与 rename 同 oracle。mathop 错误朝向/值、遮蔽、path 失效探针全同 oracle；`mathop.test` 385/385（原 379/6）。
- [x] **语义核验（2026-12-11）**：`array default` set/get/exists/unset（不物化、unset 后消失、append/lappend 缺元素）与 `array for`/size/exists/get 同 oracle；`namespace import` 自导入错误文本、导入链 origin、`info vars` 初始集、import 后 `info commands` 同 oracle；expr `$foo(...)` 下标边界/错误口径同 oracle。均无需改码，相关 ARCH 行改为性能/编译特化余量。
- [x] **TIP280 文件语境体帧（2026-12-11）**：顶层文件命令的 `if`/`while`/`for`/`foreach` 字面体在 tclsh 是独立脚本求值（多一层 `info frame`，`frame 1` = 所属构造）；rtcl 内联体改由 region 生命周期拥有 CmdFrame：`tip280::push/pop_inline_body_frame` + `in_file_script` + `file_body_depth`（仅最外层体建帧，嵌套体属于该体编译单元）。VM 的 Body/BodyFramed 区域与 `EvalSite` 循环体共用同一 owner；区域 pop/truncate（Jump/break/continue/loop-exit/error unwind）按并行 `region_frames` 精确退帧。proc/eval 体不增层。frame/嵌套/错误/break 探针与 oracle 逐字节一致。
- [x] **命令替换 lappend 结果 + ISA 栈效应单源（2026-12-11）**：根因纠正为槽结果回读越界——`LappendLocal` 的 fast path 分别写 call-frame 槽或顶层 `top_slots`，结果却只从 `frames.last()` 回读，顶层单元第二次 `[lappend]` 得到空值；改由唯一访问器 `frame_slot_value` 读取。同时 `rtcl_ir::opspec::stack_effect` 成为 ISA 栈效应单一来源（JIT 委托），新增普查：每个融合 op 的净栈效应必须等于其规范展开的净效应。`list [lappend x first] [lappend x second]` 与 oracle 一致；unit 910/910。
- [x] **P0 执行器深度机制化（2026-12-11）**：子 interp `inherit_from` 继承 `gauge_budget`/`max_call_depth`；`interp eval` 不再用父 limit 覆盖子 `recursionlimit`；新增 `proc_depth + nest_level`（Tcl 语义）与 `call_depth/eval_depth`（物理栈/编译模式）分离；VM per-command 递归门移除（由 unit/proc 入口统一核算）。29.3.1–3 过，uplevel 深递归为可捕获错误而非崩溃。
- [x] **架构治理 P0–P4（2026-12-11，`1351eaad`）**：ReturnOptions 消费点收口、ErrorState 19 字段全私有、TraceGuards/错误信封、record_inner + INNER provenance（call_body/in_callback）、EvalSite 全量入口、usage/错误码单源、trace/H2/boundaries 门禁；quick 23 步、sweep 0、workspace 0、acceptance 基线 err 28/failed 1492。

### 第一轮审查（2026-12-04/05）

- [x] A1 `info commands` 白名单 → 枚举（0490190d+后续批）。
- [x] A2 三命令解析器/四表 → 单表（止血 a2e1156b；X4 命令咽喉收口）。
- [x] B1 存储无序查询重放 → 事件史/插入序（止血 54c91a8c；X4 结构面主体）。
- [x] C1 六张旁表模拟 Var 链接 → Var.link 单一链接模型，六表物理退役（0f87712b → 94dca009 → ec994bf0）。
- [x] D2 `ENS_REWRITE` 载体 → 规范载体（d63b303a）。
- [x] E1/E2/E3 `::tcl::clock::ConvertLocalToUTC`、`icu::*`、unsupported clock configure 桩面（b135ee6a）。
- [x] E4 `::tcl::unsupported::assemble` 诚实面路线（26937fc2）。
- [x] E6 `chan isbinary` 恒 0（b135ee6a）。
- [x] F1 `Interp::new()` 重装整棵库 → 快照/复用（60590400；余项 da10f45d+2074f07f）。
- [x] F4 vendored 库完整性门禁（bf5479e4；`judge/gates/tcl-stdlib.sh`）。
- [x] G1 五套边界扫描器 → 收敛（60590400 后续；`is_complete` 最终走 rd 单源）。
- [x] H1 门禁引用率（d00b1362/f55aee1c）。
- [x] H4 文档陈旧 → 文档分工（本文件=架构账；TODO=可执行；ACCEPTANCE=缺口账；DIVERGENCES=语义账）。

### 第二轮审查（2026-12-07）

- [x] N1 CLI 对齐 tclsh（X1，beb634c8）：tclMain.c 契约、CLI 矩阵 30/30。
- [x] N2 去 `$[expr]`/`$(expr)` 自创糖（X2，fe01745f）。
- [x] N3 `info complete` 第三游走器（X3；后续 R 系列改为 rd `parse_partial` 单源）。
- [x] N4 命令变更无统一咽喉（X4：facet 尊重 rename / rename 冲突 / 保位重插 / 定义即替换；1aa927f6 单条目物化 + `cmd_mutate`）。
- [x] N5 变量链接创建无咽喉/用户可达 expect（X6：`check_link_local_name`、限定名帧解析、元素别名守卫）。
- [x] N6 trace 五条语义分歧（X7 三环：元素别名 loc 域、槽快径门控、name1 律）。
- [x] N7 interp 家族（子解释器全局隔离等；N7.1 余量见 §1）。
- [x] N8 包发现路径对齐 oracle（zipfs 卷根 + vendored `::tclPkgUnknown`）。
- [x] N9 编译产物命令身份缓存失效（X10；proc-7.3 已过，余量见 §1）。
- [x] N10 测试资产与被测状态空间（X9：四模糊器入门禁，PASS）。
- [x] N11 OO 类/对象不入命令表（X5：objects facet，`info cmdtype` 全谱）。

### 第三轮（2026-12-09）机制面

- [x] TIP #280 全谱（ContLineLoc/lineLAPtr/CmdFrame 分离；info.test 283/288）。
- [x] `Error::ControlFlow` 拆 `ret_code` + `decode_proc_return` 单咽喉。
- [x] `namespace delete` 两阶段；命令 delete trace 单次触发。
- [x] 协程自删正规路径、子解释器 in-flight 删除（Tcl_Preserve/Release 语义）、`$path alias` 真实深度。
- [x] 帧销毁 trace 时序 + 空名数组 trace。
- [x] 子解释器 CLI 全局隔离（argc/argv/argv0/tcl_rcFileName）。
- [x] `cmd_mutate`/`cmd_take`/`cmd_link` 单咽喉；`resolve_cmd_type` 单源。
- [x] `is_complete` trailing-garbage / `\`+EOF / 注释续行 / 顶层 `]` 律（fuzz 232→1）。
- [x] subst 空名数组（`${}` + `$(idx)` Tcl 9 语义）。
- [x] error-2.3/2.6：catch 字面体（bare/braced/quoted 无替换）按 tclsh `TclWordKnownAtCompileTime` 判据内联——不再追加 `invoked from within "catch …"` 帧；动态体（`$s`）保持 oracle 帧。`word_is_compile_time_literal` 单源，vm_exec `src_word_is_literal` 共用。

### 第四轮（2026-12-10）io.test 挂面清零

- [x] stdin 脚本循环走 stdin 通道（`Tcl_GetsObj` 对位）。
- [x] fcopy 方向律（BUSY_STATE csPtrR/csPtrW）+ 每趟逐任务推进。
- [x] 错误状态生命周期（2 参 catch 消费 -data；try/finally 快照恢复 errorCode）。
- [x] 编码面：表编码 strict 增量判废、写 profile 判废单源、`\x` 恰两位。
- [x] eofchar（Bug 930851）：命中不消费字节、改 eofchar 复位 EOF/BLOCKED/编码位。
- [x] EOF 逻辑位（Bug 5adc350683 读入口清旗；非阻塞汇流行界律）。
- [x] gets 不冲写；reflected 通道非阻塞 HOLD/残料/写目标路由；pending 计残料。
- [x] 标准流 fd 层非阻塞 + 溢出队列 + TIP#398 只冲刷阻塞通道。
- [x] vwait 停止旗按调用序号独占 + 处理器深度递归再通知。
- [x] Value byte-array 双表示（io-60.1 前缀+EILSEQ；`\x`/binary 字节身份）。
- [x] 解析/替换收敛 R1–R7：byte-array rep、单反斜杠引擎、canonical `is_complete`、单 CL 烹饪引擎、读操作策略合并。

### 第五轮（2026-12-10）zlib 预设字典 + miniz_oxide fork/vendor

- [x] fork/vendor `coreseekdev/miniz_oxide` 分支 `rtcl-dictionary`（0.9.1 > 0.8.4，规避 Rust 1.81 压缩性能回归）。
- [x] deflate `set_dictionary`（LZ 历史/哈希链/code_buf_dict_pos）与 inflate 窗口预置/history-at-Start。
- [x] rtcl 侧 `-dictionary` / FDICT 头识别剥离 / `fconfigure -dictionary` 全链路；zlib 68/0（4 例系统 zlib 压缩长用例裁定为引擎布局差：acceptance known-skip + `judge/gates/zlib-layout.sh` self-oracle）。

### 第六轮（2026-12-10，本轮）wasm 三轨 + flush 顺序

- [x] wasm32-unknown-unknown 默认/core、wasm32-wasip1 wasi 三轨构建归零：clock_date 随 clock 特性门、std 下 host_fs 在席、file/io 专属面按特性门收口、unix fd/libc 按 libc 提供特性（clock/net/exec）分档、非 unix `open |…` 清晰不可用（`40cda3a5`）。
- [x] `flush` 顺序改正为 Tcl_Flush 语义（先排 stage 再 flush 通道本体）——修复 zlib push `-checksum` 初值滞留与 async socket 死路 flush 报错错位（chan_io_p23/pushchan_* 探针回归共因）。
- [x] zlib 解压前置 FDICT 判定加 RFC1950 头合法性——garbage 回 data error，不再误报 need dictionary。
- [x] quick-gates 当时 20/20（现 22/22，含 fcmd/error/boundaries）；io,file / regexp-lite,io,file / regexp,io,file 组合构建绿。
- [x] **error.test 318/0**：15.10 coverage 全绿——try 体完成 options 的 `-level` 用 ControlFlow 待决层数（非 0），处理器 `return -options` 不再吞层；errorstack 4.6/6.10 由 `info errorstack ?interp?` 落地；4.8 执行 trace 回调按 direct-eval 记 INNER 命令词（非 invokeStk）；7.1 proc 边界把累加 errorInfo 写回全局变量（写 trace 在 proc 帧仍在时触发，catch 再写一次，双触发与 `info level -1` 对齐）。
- [x] **X10**：编译产物命令身份缓存——`nre-4.2` 已过（nre.test 5/0，双引擎一致），X4/X5 单条目命令表收口后无余量。
- [x] **X11**：safe 隐藏集序面——interp-21 全簇 9/0（rtcl 与 oracle 双跑一致），哈希序同根已随命令表插入序收口。
- [x] **X14**：probes-known 15→9（cases/cases2/probe_round3/smallface_p24_open/trv_p11/dbg_basic 双跑 SAME 移回 active）；9 DIFF 定调——6 名既有条目 + oo1/oo4/trv_p10 唯一差异为 `::rtcl` 扩展命名空间出现在 `namespace children ::`。
- [x] **fCmd.test 231/0**（file copy/rename/delete/link 机制面对齐 tclFCmd.c/tclUnixFCmd.c）：
  - `-force` 类型不兼容守卫（目录↔文件，fCmd-6.13/6.14/9.15/9.16/10.9/10.10）；
  - 目录拷贝不合并（`TclpObjCopyDirectory` 目标必须不存在，fCmd-21.12/6.27）；
  - errfile 形状文案 `error copying|renaming "src"( to "dst")(: "inner"): posix`（6.23/6.24/6.26/6.28/8.3）；
  - `delete -force` 仅对本层目录 chmod `u+rwx`（子目录保持原权限，4.14/9.1/20.1 三面同 oracle）；
  - 符号链接按本体复制（dangling/link-in-dir，21.7.2/21.8.2/21.9）；`file link` ENOENT 分类（28.10.1）；
  - rename EINVAL → “trying to rename a volume or move a directory into itself”（9.14.3）；目录目标拼名去尾斜杠（3.15）。
  门禁：`judge/gates/fcmd.sh`（官方 all.tcl 单文件，Failed=0）。
- [x] 约束③：`tools/perf-gate.sh` 提供比值预算线（`record` 基线 + 回归 >25% 非零退出 + load≥4 跳过计时 + ≥3µs 面裁决），Agent 提交门槛已引用；quick-gates 因计时噪声不挂。
- [x] X3 引号扫描余量：complete 模糊 6000/6000 逐字节 PASS（R 系列 canonical `parse_partial` 后；run-fuzz 常驻）。
- [x] try 机制收口（error.test 36→10）：`-during` 异常链（处理器/finally 错误链到被处理完成 options，嵌套 `-during` 保持）、`-` fallthrough（共享 found，跨 on/trap 不再按 code 匹配）、末个非 finally 体禁 `-`（TRY BADFALLTHROUGH）、`on 0x…` 整数完成码、处理器变量写失败仍执行 finally（预扫描 finally）。
- [x] namespace import 机制：`-force` 自导入也报 SELF（9.1）、空/无限定/未知 ns/自导入的 errorCode（TCL IMPORT EMPTY/ORIGIN/LOOKUP NAMESPACE/SELF）。
- [x] seek 错误分层（io.rs `seek_error`）：有 SeekProc 的 stdio/file 通道 ESPIPE 原文（"illegal seek"+POSIX ESPIPE）；无 SeekProc 的 PipeChannel/socket/reflected 才 EINVAL（io-34.8 钉形）。修复 stdio 为管道时 `seek stdin`/`tell stdout` 的 9.1 分叉。
- [x] **unixFCmd.test 30/0**（tclUnixFCmd.c 特殊文件/属性面）：
  - FIFO 复制用 `mkfifo` 重建（绝不 open 读——原形 `file copy fifo` 永久阻塞，套件挂死根因）；`file type` 补 characterSpecial/blockSpecial/fifo/socket；
  - `file attributes` 设置顺序：`-group/-owner` 先校验名字再 chown（不存在文件报 `could not set ...`）；`-permissions` 数字串直接 chmod、符号串才 stat（`could not read`）；
  - `-permissions` 取值格式 `%0#5o`（0 → `00000`；非 0 → `0o740`/`0o001`）；
  - rename/copy 源 stat 失败使用真实 errno（EACCES 不再误报 ENOENT）。

### 第七轮（架构治理，进行中）

- [x] **JIT 直调完全合并**：删除 `jit_call_proc_direct`（392 行独立 proc 调用实现），rtcl-jit host/fast 统一 `dispatch_values → call_proc`；JIT 直调现在与解释器同源触发 trace/statics/errorInfo。`cargo test -p rtcl-jit` 全绿。
- [x] **ReturnOptions 单源**：`interp/return_opts.rs` 唯一渲染 `-code/-level/-errorcode/-errorinfo/-errorline/-errorstack/-data/-during`，layout 策略（raise/payload-first/parse-stack-last/return-with-ec/no-ec）内聚；catch/try/error 全部直接构造（`return_options_dict`/`error_options_dict{,_with_ec}` 已删，boundaries 禁止回流）。
- [x] **ErrorState 收拢**：19 个 `err_*` 字段迁入 `interp/error_state.rs`（单 owner），删除只写不读的 `err_boundary_line`；`take_payload()` 统一一次性消费 `-data/-during`；`-errorstack` 的 INNER/pending/calls/call_body/uplevel 收进子结构 `ErrorStack` 并由其唯一渲染。
- [x] **trace 9.0 移除面**：`trace variable|vdelete|vinfo` 子命令删除（~98 行 legacy 实现），bad-option 表回归 `add, info, remove`；`trace info` wrong-args usage 按 type 动态渲染。trace.test 50→0（EXEC_OPS 9.1 序；read/write 共享 VAR_TRACE_ACTIVE 目标位、unset 独立；活火链逐条现取（回调删除的后续 trace 哑火）；元素 unset 先摘记录后火、直接/编译单元 name1 分界；整数组删除重建按 Var 身份判读/写结果；lappend 读阶段发 read trace、append 不发；命令 trace 前置火（rename/delete 可重入）且 delete 在摘链后火；执行 trace 入口快照（动态新增不参与本帧）；成员 trace 经真实分派（string ensemble）；别名目标在全局上下文求值）。
- [x] **ErrorState 全量私有化**：19 个 `err_*` 字段全部私有（bool/line/fresh/raised/pending_top/pending_chain/info 均经 getter/setter/take 访问；跨 interp 三元组经 `restore_info_fresh_raised`）；模块外直接字段访问已不可编译。
- [x] **门禁环境固定（首片）**：probes 两侧固定 `</dev/null`（消除 stdin 类型导致的 seek/tell 假 DIFF）；sweep 排除恒挂 bn14（`1<<99999999`，probes 门已覆盖）。H2 test-support 探针已修（`info commands` 判据）并按隔离 test-support 构建重录基线（files=176 err=28；`baseline.txt.old` 供 --gate 比较）。
- [x] **info 子命令名册单源**：`interp/cmd_meta.rs` 提供 canonical/ensemble 两视图（同集合、序不同）；misc/namespace 引用同一常量；`roster_matches_registry` 测试绑定 registry 静态拆分表，漂移即红。
- [x] **H2 acceptance 探针 + 基线重录**：`catch {testbytestring}` 两构建同返 1 的无效判据改为 `llength [info commands testbytestring] == 1`；`target/ts` 隔离 test-support 构建重录基线（ERR 56→28，passed/runnable 19370/20862），`--gate` 以新基线比较。
- [x] **trace 文件门**：`judge/gates/trace.sh`（官方 trace.test，Failed=0）挂 quick-gates（23 步），防变量/命令/执行 trace 生命周期回归；README 门禁清单同步。
- [x] **INNER provenance 显式化**：trace 回调不再按脚本首词猜 proc——proc 边界记录的 `call_body` 判定 invokeStk 保留；cmd_error 的 returnImm 装配改用 `TraceGuards::in_callback`（不再推断 exec_step_running）。
- [x] **usage 单源**：注册命令经 `registry::usage`（CmdEntry）；静态/动态命名命令字面量入 `interp/usage.rs`（wrong_args + U_* 常量）；OO/ensemble 动态 usage 由本地表提供。调用点不再裸写 usage 字面量。
- [x] **错误码单源（两片）**：`interp/error_code.rs` 收纳 87 个精确 TCL/NONE 常量 + TCL LOOKUP 动态构造器（60 处简单 format! 迁移）；全族错误码已单源：固定 TCL/NONE/ARITH/POSIX/CLOCK/REGEXP 常量；TCL LOOKUP 与 POSIX/CLOCK/VALUE/ASSEM/ENCODING/ZLIB 动态构造器；boundaries 禁模块外裸写/重抄。
- [x] **fconfigure 文案单源**：bad-option 候选列表由 `FCONFIGURE_SET_OPTIONS` 生成，不再手抄。
- [x] **变量 trace 错误策略收口**：unset 的 errorInfo/errorCode 信封（begin/end_variable_trace_envelope）与 read/write 的 `(trace on "n")` 专帧 + `TCL READ|WRITE VARNAME`（variable_trace_error_frame）迁入 trace_invoke；vars 火循环只留流程。
- [x] **TraceGuards 收口（P3B 主体）**：变量 trace 活动位/unset 深度与执行 step running/栈迁入 `trace_invoke::TraceGuards`；vars/trace/eval/ensemble/call 全部经组件方法。
- [x] **ErrorStack 私有 + record_inner（P3C 主体）**：inner/pending_inner/calls/call_body/uplevel 全私有；INNER 物化（raise-site 优先、hint/invokeStk 回退）收进 `ErrorStack::record_inner`。
- [x] **边界门**：`judge/gates/boundaries.sh`（禁 jit_call_proc_direct 残留、call_proc 单定义、返回选项格式仅 return_opts.rs、尺寸测试在位）挂 quick-gates；TraceInvoker 组合单源（`trace_invoke::compose_callback`）、EvalSite 全量入口（try/catch/switch/loops/dict/lmap/lfilter/array-for/subst/namespace/interp/eval-string）落地；boundaries 禁直呼 eval_arg_*/eval_body_value/eval_with_cl。
- [x] 错误热路径尺寸红线：`Error` 80→64B、`Result<Value,Error>` 80→64B（`ControlFlow.error_info/error_code` 与 `WrongNumArgs.usage` 改 `Box<str>`）；`crates/rtcl-vm/tests/arch_budgets.rs` 硬断言；`docs/ARCH-BOUNDARIES.md` 所有权矩阵。
- [x] **const/VAR_CONSTANT 机制统一（2026-12-12）**：常量属主 = 变量解析落点（tclsh 的 Var 旗）——`resolve_loc` 驱动 `const_mark`/`is_const_marked`（`global x`/`variable x`/upvar 链接标在目标；`::y`/`y`/ns 体裸名同一 canonical 键）；全局名规范化后 `const ::y` 拦 `set y`。写屏障覆盖全部槽快径：top-slots 把常量槽并入 `aliased`（setup/invalidate/新标三处刷新）、帧内 `consts` 在席即退名路径（store/move/lappend/incr 快径）、`with_var_slot`（append/lappend/dict set 的全链原地改）过 `is_const_marked`、链接直写检查目标常量。Flag 生命周期随存储：`global_remove` 唯一摘口（`namespace delete`/OO destroy/root teardown 自动清标）。`info consts` 按 TclInfoConstsCmd：无帧 = 当前 ns 表 + 全局回退（同名遮蔽）；带限定 pattern = 该 ns 表、全限定名；proc/OO 方法帧 = 帧常标 + 方法声明上下文变量（目标常量；方法体显式 `variable`/`global`/`upvar` 建本地项后遮蔽）。`interp set path varName ?value?` 加 9.1 子命令：目标解释器全局语境读写、报错名按写出拼写（`can't set "x"`）。收益：var 180→194（余 6 为既有数组/限定变量面）、info 283/0、interp 276/83。

- [x] **JIT 单一构造路径 + wasm-only 运行时边界（2026-12-20）**：`Module` 仅在 `assemble::run` / `bundle::finish_module` 构造，二者共用 `emit_unit_bodies`；新增 `bundle::tests::single_unit_and_bundle_share_function_bodies` 逐字节证明。运行时 JIT 生产面限定 wasm（`wasm-host`/`jit-wasm`），native 误开直接 `compile_error!`；`jit-exec`/`jit-native` 保留为 dev/oracle。计划与门禁：`specs/JIT-SINGLE-PATH-WASM-ONLY-2026-12.md`。

- [x] **直接 expr 求值器遗存清理（2026-12-20）**：删除 `types::expr` 的递归下降 `ExprParser` 与 `eval_expr/eval_expr_cond/eval_expr_gen`（仓库内无调用者；运行时 expr 已经 `compile_runtime_expr_unit` → `exec_bytecode`）。保留 `canonicalize_result`、`expr_parser_rewrite_error`、`apply_expr_syntax_error`、`floor_div/floor_mod`；`expr_tests` 夹具改为走 `Interp::eval_expr`（活字节码路径）。`call.rs/eval.rs` 的 “tree-walk” 历史注释改为 “uncached eval”，`eval_word` 标注 assemble 专用。

## 3. 历史入口
- 第一/二轮条目原文、R-A/R-B 探针脚本、第三/四/五轮逐项叙事：git history（`git log -- ARCH-TODO.md`，旧版至 `7b544a2d`）。
- 工程时间线：`docs/HISTORY.md`（一行一轮，取代原 docs/HISTORY.md）。
- 语义分歧权威账：`specs/DIVERGENCES.md`；验收缺口：`docs/ACCEPTANCE.md`；
  性能：`bench/BASELINE.md`；生产状态：`docs/PRODUCTION.md`。
