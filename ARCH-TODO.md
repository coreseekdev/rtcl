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
- 当前门禁基线（2026-12-11，master `1351eaad` 后；acceptance 基线 err 28/failed 1492）：

| 门 | 数字 |
|---|---|
| judge（语料文件） | 97 / 0 |
| sweep（双引擎差分） | 0 分歧 |
| probes（新增 DIFF） | 0（基线内 pkgconfig 1 名） |
| zlib-layout（self-oracle） | pinned（miniz_oxide engine） |
| crash-gate | 134 / 134 |
| tcl-stdlib / chan | 21 / 21、42 / 42 |
| io.test | 481 / 0 |
| zlib.test | 68 / 0（4 例引擎布局差 → acceptance skip + self-oracle，见 §1） |
| unit（rtcl-vm） | 907 / 907 |
| error.test | 318 / 0 |
| trace.test | 273 / 0（17 约束跳过：memory/testcmdtrace/testevalobjv/emptyTest） |
| oo.test | 315 / 57（余项见 §1） |
| clock-gate | 3 / 0（对拍覆盖 83%，余差见 §1） |
| fuzz（4 件套） | PASS |
| bench（8 项） | 全部 OK（比值带内） |
| wasm | unknown-unknown（默认/core）、wasip1（wasi）三轨构建绿 |

## 1. 当前余项

| 项 | 内容 | 归因 / 下一步 |
|---|---|---|
| zlib 编码器布局（已裁定） | 官方 4 例（7.8 +15B、12.1 −9B、12.2 −1B、8.16 +377B）断言系统 zlib 长度；解压内容/长度全等 | **已按引擎差异处置**：`judge/acceptance/known-skips.txt` 经官方 tcltest `-skip` 跳过（不改 `.refer`）；`judge/gates/zlib-layout.sh` 以 miniz 输出为 self-oracle 钉形。reopen = 移植 zlib deflate/换兼容引擎 |
| oo.test 余 57 | `oo::singleton` mixin、`-errorstack` 合成帧、`::oo::ObjN` 跨 interp 全局计数、`nextto` usage 角落 | 机制已建（类链/委托/槽/可见性），余为细节面 |
| clock 余差 | clock.test 对拍余 1482 面：msgcat idx-tree 缓存序、tclGetDate lexer 数字域、%E 长尾、DST-hole 相对秒、debug 构建 tm::path | `judge/clock-gate` 在岗 |
| socket 阻塞 connect 事件泵 | `io-29.34` 类：connect 等待中的嵌套事件循环（Tcl_OpenTcpClient 对位）未展开 | 需事件泵在阻塞连接期间可重入 |
| X3 余量 | VT(0x0b) 词间空白面（现不可达；理论边界） | parser token 级，暂不触达 |
| X6/X7 余量 | 变量核心类余量（用户可达面已闭）；空基名数组 trace 的 `""`/`":"` 键域悖论 | trace 按 Var 定位；模糊门禁盯守 |
| X15 余量 | split 转发 usage 头全面普查（本轮已修 read/gets/file 三处） | 小 |
| A3/A4/A5/D1 余量 | split 转发器手抄名册、`namespace import` 候选集、分发器按名特判、usage 字符串手术残余 | 命令表统一咽喉的收尾（X4 主体已落） |
| B1 结构 / E5 / F2 / F3 / H3 | 迭代序结构面、身份占位面、磁盘目录双数据源、strict lint 余量、验收口径、提交卫生 | P1-P2，按需排期 |
| 命令解析/元数据咽喉（ARCH） | usage/错误码单源已落；余 `namespace import` 自导入/父链/候选集、`encoding convertfrom` 单参 bad-option、split 调用 usage argv0（~93）、mathop ≥4 参 REVERSE | 单一命令解析/元数据机制；禁止按命令特判 |
| 变量/命令可见性（ARCH） | 空 ns eval 的全局初始变量集与 `info vars`；import 后 `info commands` 不可列（验收 skipped 解锁）；upvar autoMkindex read-trace 链 | 可见性来源统一（命令表/变量表） |
| 递归 nesting 余量（ARCH） | 栈溢出核心已修：子 interp 继承 stack budget/recursionlimit；`interp eval` 不再覆盖子 limit。余：子 interp 显式 limit 的计数 off-by-one（29.3.1-3 仍差1），内联 `[ ]`/if 体的 nesting 增量未逐形对齐 | 需在 EvalSite/内联区域边界建立独立 Tcl nesting 度量（不复用 `eval_depth`/`call_depth`）；禁止降 limit 或命令特判 |
| TIP280 帧栈（ARCH） | 顶层循环体（while/foreach）内 `info frame` 比 oracle 少一层；`frame 1` 未指向外层循环命令；循环体动态 catch 的 frame 计数同因 | `interp/tip280.rs` CmdFrame 栈：循环命令帧必须在体求值期间在席 |
| 命令替换结果/槽编译器（ARCH） | 同一命令内多个 `[lappend]` 的后续替换结果为空（append-4.2；顶层文件/tree 可见）；根因：顶层槽编译器在 value/substitution 上下文发出 statement 形融合 op（`LappendSlotSlot` 结果被丢弃），栈形与值上下文不符 | 编译/IR 层：融合 op 的 stack-effect 与 value/statement 上下文必须显式；禁止在 lappend/list 命令层特判 |
| 编译器路由/表示层（ARCH） | foreach 在 uplevel/ns eval 的 lexical 路由；`Value` 字符串共享表示；`VarMap` Rc 键 | 编译/表示层改造，bench 数据驱动 |
| 变量/数组存储语义（ARCH） | `array default`/`array for`；`array size/exists/get` 全表扫描；set 元素键存储与基址缓存 | `interp/vararena.rs`/`vars.rs` 的 Var/元素/default API；禁止在 append/incr/lappend/array 命令分别特判 |
| expr ↔ 变量引用（ARCH） | `$foo("x)` 等下标解析/错误口径 | parser 变量引用解析 + 运行时 var-ref 单源 |
| 通道/事件/解码策略（ARCH） | socket 阻塞 connect 嵌套泵、ioSock accept/event、通道同步空壳→HostExec、source/chan 严格解码策略 | channel/event/encoding 解码策略单源；禁止逐测试命令轮询 |
| 编译/IR 表示（ARCH） | unsupported assemble bytecode 形态/新指令、ISA `Op`/`OPS`/`lowers_to`、Tier1 折叠计步 | rtcl-ir/rtcl-parser 编译规则；禁止在文本层逐指令对照 |
| Prelink/OO 生命周期（ARCH） | ctor/dtor 未迁移 prelink、`oo::objdefine renamemethod` 静默成功、PrelinkEntry 无 ns 重建重注册 | OO prelink 生命周期 owner；禁止按 objdefine/rename 补分支 |
| Interp 状态骨架（ARCH） | 126 字段分解、eval 上下文 RAII、`cmd_generation`/`tier1_epoch` 合并为带原因 `invalidate()` | `interp` 状态组件；禁止继续散落字段/第二套失效机制 |
| 大项 | JIT 重启（TASK-JIT-WASM.md）；表示层共享（Value 字符串/VarMap Rc 键/lazy HostStr/offset+len） | 独立批，bench 数据驱动 |

## 2. 已完成（一行账）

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

## 3. 历史入口

- 第一/二轮条目原文、R-A/R-B 探针脚本、第三/四/五轮逐项叙事：git history（`git log -- ARCH-TODO.md`，旧版至 `7b544a2d`）。
- 工程时间线：`docs/HISTORY.md`（一行一轮，取代原 docs/HISTORY.md）。
- 语义分歧权威账：`specs/DIVERGENCES.md`；验收缺口：`docs/ACCEPTANCE.md`；
  性能：`bench/BASELINE.md`；生产状态：`docs/PRODUCTION.md`。
