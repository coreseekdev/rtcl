# ARCH-BOUNDARIES — 一类问题一个拥有者

> 本文件是 `ARCH-TODO.md` §1 结构项与 `docs/HISTORY.md` 方法论的执行细则。
> 规则：同一类状态/逻辑只能有一个模块可写；其它模块经 API 访问。
> 新增代码若落不进下表，先改表再写代码。

| 问题类 | 唯一拥有者 | 迁移后禁止 |
|---|---|---|
| 完成码/返回选项（`-code/-level/-errorcode/-errorinfo/-errorline/-errorstack/-data/-during`） | `interp/return_opts.rs`（已落地） | 其他文件手拼这些键/字典 |
| 可变错误状态（`err_*`） | `interp/error_state.rs`（字段**全部私有**，仅经方法） | 模块外直接读写字段（编译器拒绝） |
| proc 出口/帧拆除/tailcall/deferred/statics/trace 拆除 | `interp/proc_exit.rs`（待抽取；JIT 私有实现已删、call_proc 唯一） | call.rs 与 JIT 各写一套出口 |
| 脚本片段求值入口/模式/provenance | `interp/eval_site.rs`（首片：TIP280 两求值器 + try 全站点） | 新增直呼 `eval_arg_*`/`eval_body_value`/`eval_with_cl` |
| trace 回调拼命令/守卫/错误策略 | `interp/trace_invoke.rs`（首片：组合 + 变量 op 策略） | vars.rs / commands/trace.rs 手拼 |
| 递归深度/栈量规 | `stack_guard` 物理栈预算（`set_stack_budget` 按承载线程，子 interp 继承）；Tcl 计数仍用 `call_depth+eval_depth`，独立 nesting 度量待建 | 在命令内加局部深度计数/按测试降 recursionlimit |
| 命令名解析次序（current ns → path → global） | `namespace::resolve_command_common` | 调用点/rename 各写一套 path/全局探测 |
| mathop literal-head 编译特化 | 解释器传入 `mathop_folds` 解析集 + 编译器 REVERSE 形；runtime 形归 `cmd_mathop` | 在 mathop 命令实现里嗅探调用来源/按测试改折叠序 |
| Tcl 递归层数（recursionlimit） | `tcl_nesting` + `frames.len()`：proc/eval 入口 `enter_tcl_eval`；物理安全归 `stack_guard` | 在命令/site 内比较 call_depth 或按测试改 limit |
| TIP280 文件语境体帧 | `tip280.rs`（`in_file_script` + `file_body_depth`：仅最外层文件体建 CmdFrame）；VM region/`EvalSite` 只报告体边界 | 在命令实现里按构造名补 `info frame` 层 |
| 槽值读取（call-frame 槽 / 顶层 slot 缓存） | `vars.rs::frame_slot_value`（唯一双存储访问器；未设/退化槽走名路径） | executor/pass 直读 `frames.last().slots` 或 `top_slots.values` |
| ISA 栈效应（pops/pushes） | `rtcl_ir::opspec::stack_effect`（穷举至每个 OpCode；融合 op 净效应 == 展开净效应由普查测试钉住） | JIT/pass 自带 per-op 栈效应表或 `(0,0)` 静默默认 |
| usage 字符串（wrong-args） | `interp/usage.rs`（静态命令）+ `registry::usage`（注册命令） | 调用点裸写 usage 字面量 |
| 错误码（全族） | `interp/error_code.rs`（固定常量 + LOOKUP/POSIX/CLOCK/VALUE/ASSEM/ENCODING/ZLIB 构造器） | 模块外 `format!("TCL/POSIX/…")` 或裸写固定码 |
| 命令元数据（info 子命令） | `interp/cmd_meta.rs`（已落地；registry 名册由一致性测试绑定） | misc.rs/namespace.rs 手抄名册 |
| 门禁环境（stdio/profile/超时） | `judge/gates/*` | 各探针各自假设 stdio 类型 |

## 热路径尺寸红线

- `Error` ≤ **64B**、`Result<Value, Error>` ≤ 64B、`Value` = 8B；
  由 `crates/rtcl-vm/tests/arch_budgets.rs` 硬断言。
- `ReturnOptions`/错误字典是冷侧状态，只能经 `ErrorState`/`Box` 持有，
  禁止嵌入 `Error`、`Value`、`CallFrame` 或每次成功路径分配。
- 冷载荷用 `Box<str>`/`Box<...>`；热变体（Msg/Runtime/Syntax）不变。

## 防复发

1. 所有权规则写入 `Agent.md` 提交纪律与 `ARCH-TODO.md`。
2. 源码边界检查（后续 `judge/gates/boundaries.sh`）：
   - 除 owner 外禁止出现返回选项键格式化；
   - 禁止第二套 proc 调用实现；
   - 禁止 info/子命令名册复制；
   - `ErrorState` 字段私有，模块外只经方法（2026-12-11 全部落地）。
3. JIT/解释器同一语义双跑探针（同一脚本分别走直调与解释路径）。
