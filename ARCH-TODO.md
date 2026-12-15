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
- 当前门禁基线（2026-12-12，master `7b544a2d` 后的未提交批；acceptance 基线 err 24/failed 1386）：

| 门 | 数字 |
|---|---|
| judge（语料文件） | 97 / 0 |
| sweep（双引擎差分） | 0 分歧 |
| probes（新增 DIFF） | 0（基线内 pkgconfig 1 名） |
| zlib-layout（self-oracle） | pinned（miniz_oxide engine） |
| crash-gate | 134 / 134 |
| tcl-stdlib / chan | 21 / 21、42 / 42 |
| io.test | 481 / 0（**2026-12-14 当前树全文件复测：884 总 / 480 passed / 0 failed / rc=0 无挂点——A2 轮的 22 残余块已全部被后续合并收编**） |
| zlib.test | 68 / 0（4 例引擎布局差 → acceptance skip + self-oracle，见 §1） |
| unit（rtcl-vm） | 914 / 914 |
| error.test | 318 / 0 |
| trace.test | 273 / 0（17 约束跳过：memory/testcmdtrace/testevalobjv/emptyTest） |
| oo.test | 372 / 0 ✅（acceptance gate / archq23 绿） |
| info.test | 283 / 0（标准构建；test-support 283/2 为既有探针面） |
| var.test | 194 / 6（余 6 为既有数组/限定变量面） |
| interp.test | 281 / 78（acceptance 基线；余含 unsupported/assemble 族） |
| acceptance --gate | err 24 / failed 1386（passed/runnable 19620/21006） |
| clock-gate | 3 / 0（对拍覆盖 83%，余差见 §1） |
| fuzz（4 件套） | PASS |
| bench（8 项） | 全部 OK（比值带内） |
| wasm | unknown-unknown（默认/core）、wasip1（wasi）三轨构建绿 |

## 1. 当前余项

| 项 | 内容 | 归因 / 下一步 |
|---|---|---|
| zlib 编码器布局（已裁定） | 官方 4 例（7.8 +15B、12.1 −9B、12.2 −1B、8.16 +377B）断言系统 zlib 长度；解压内容/长度全等 | **已按引擎差异处置**：`judge/acceptance/known-skips.txt` 经官方 tcltest `-skip` 跳过（不改 `.refer`）；`judge/gates/zlib-layout.sh` 以 miniz 输出为 self-oracle 钉形。reopen = 移植 zlib deflate/换兼容引擎（**用户裁定 2026-12-14：本轮不 reopen**——skip + self-oracle 为终态口径） |

| clock 余差 | clock.test 对拍余 1482 面：msgcat idx-tree 缓存序、tclGetDate lexer 数字域、%E 长尾、DST-hole 相对秒、debug 构建 tm::path | `judge/clock-gate` 在岗 |
| socket 阻塞 connect 事件泵 | `io-29.34` 类：connect 等待中的嵌套事件循环（Tcl_OpenTcpClient 对位）未展开 | 需事件泵在阻塞连接期间可重入 |
| X3 余量 | VT(0x0b) 词间空白面（现不可达；理论边界） | parser token 级，暂不触达 |
| X6/X7 余量 | 变量核心类余量（用户可达面已闭）；空基名数组 trace 的 `""`/`":"` 键域悖论 | trace 按 Var 定位；模糊门禁盯守 |
| X15 余量 | split 转发 usage 头全面普查（本轮已修 read/gets/file 三处） | 小 |
| A3/A4/A5/D1 余量 | split 转发器的**成员校验旁路与名字拼解回退**已退役：族/子命令唯一来源 = 注册期写入并随 rename/hide 迁移的 `CommandMeta.split`，名册外 name 直接 InvalidCommand（`NS_SPLIT_FWD_SUBS` 仅保留注册盖章职责）。余：`namespace import` 候选集、其余分发器按名特判审计、usage 字符串手术残余 | 命令表统一咽喉的收尾（X4 主体已落） |
| B1 结构 / E5 / F2 / F3 / H3 | 迭代序结构面、身份占位面、磁盘目录双数据源、strict lint 余量、验收口径、提交卫生 | P1-P2，按需排期 |
| 递归 nesting 余量（ARCH） | `num_levels`（tclsh `iPtr->numLevels`）已落：每条**分派**命令占一层至其完成，编译器内联 op（tier1 set/incr/循环等）不计——分配点 = `dispatch_values`、`dispatch_call` 快径、VM 站点快径（Builtin/Proc/Ensemble）；file 语境命令替换占一层（c39 探针 998/499/998/998/998 同 oracle）；catch 按 TclCompileCatchCmd 形状计层（全局无结果变量 / proc 内局部标量结果名 = inline 形，不计）——单源谓词 `control::catch_inlines` + 核心命令身份校验。proc 入口旧 `frames+tcl_nesting` 门退役（`tcl_nesting` 删除），`interp recursionlimit` 自降比较 `num_levels > limit`。29.3.4/5/6/7a/8a/9a/9b、29.4.1/2 对齐（余 29.1.7/12 大整数文案、29.3.7c/8b/10b/11b 事件期） | 余 B：update 事件期跨解释器 limit 生效面 = 线程级事件队列（见下一行），属事件环路架构；29.1.7/12 属整数解析文案面 |

| 编译器路由/表示层（ARCH） | foreach 在 uplevel/ns eval 的 lexical 路由；`Value` 字符串共享表示；`VarMap` Rc 键 | 编译/表示层改造，bench 数据驱动 |
| 变量/数组存储（性能，ARCH） | 语义面已核验：`array default`（set/get/exists/unset、default 不物化、unset 后消失）与 `array for`/size/exists/get 同 oracle。余仅为元素键/基址缓存与全表扫描性能 | `interp/vararena.rs`/`vars.rs` 的 Var/元素 API（bench 驱动）；语义不再扩 |
| 命令解析/元数据余量（ARCH） | 余 `split` wrong-args argv0 与 ensemble/unknown 余量；mathop 编译形 REVERSE、全局命令优先于 path、path 条目 `::` 归一/删除清理、`info commands` path 可见性、forget 简单名/first-link、import loop、export uniq、children 全限定 pattern、空 ns eval 错形均已落（namespace.test 310/1：ensemble `-map` 字典语义（42.10）、命令 trace 记录声明命名空间并在其语境求值、ns teardown 对别名/ensemble 触发删除 trace、path 延迟清理、别名删除 trace 先于依赖拆除（7.9/51.13/56.6/57.0）、拆分转发命令的注册身份随 rename/hide 迁移（7.7）、root teardown 保全 errorInfo/errorCode 与跨 interp errorCode raised 语义（8.7）、cross-alias 目标在目标解释器全局语境求值（52.11）已落；余 55.2（`dict for` 未编译特化为 dictFirst/dictNext，属编译器特化面） | 命令表/ensemble/编译期 literal-head 元数据；禁止按命令名在 runtime 特判 |
| 通道/事件/解码策略（ARCH） | socket 阻塞 connect 嵌套泵、ioSock accept/event、通道同步空壳→HostExec、source/chan 严格解码策略 | channel/event/encoding 解码策略单源；禁止逐测试命令轮询 |
| 编译/IR 表示（ARCH） | **IR/字节码格式豁免（用户裁定 2026-12-12）**：opcode 集/编号/汇编文本/getbytecode 指令名属引擎内部表示，允许与 tclsh 不同；`assemble.test`（ISA 名断言）与 `namespace-55.2`（dictFirst）走 known-skips（`specs/DIVERGENCES.md` 2026-12-12，self-oracle = rtcl-parser/rtcl-ir ISA 往返单测 + judge，reopen = Tcl-ISA 兼容视图）。余语义面：Tier1 折叠计步、编译形状驱动行为（已由 `num_levels`/`catch_inlines` 对齐） | rtcl-ir/rtcl-parser 编译规则；禁止在文本层逐指令对照 |
| Prelink/OO 生命周期（ARCH） | ctor/dtor prelink 已随统一链/私有变量快照落位；余 `oo::objdefine renamemethod` 静默成功面、PrelinkEntry 的 ns 重建重注册 | OO prelink 生命周期 owner；禁止按 objdefine/rename 补分支 |
| Interp 状态骨架（ARCH） | **P1 已落（9aacdbb9 合入 061861c1）**：失效行为矩阵 36 行等价证明 + 单点 `invalidate(reason)` + 67 调用点改写/note_* 三函数退役；**P2 已落（d8b60955 合入 99450b92）**：Interp 字段 157 → 97（9 组件 PackageState/ZlibState/HostServices/CompileCache/LimitState/ChildInterpState/CoroState/TraceState/NsState 迁入 components.rs，~850 访问改写）+ eval 上下文 RAII 五守卫（ctx_guard.rs）+ 勘定报告 specs/P2-INTERP-COMPONENTS.md（剩余蓝图 4 耦合域 ~64 字段记账：命令解析辅助/变量辅助/求值站点/事件 IO 杂项，归属与红线就绪供后续批次）。验证纪律达成：全套件字节面零变化 + bench 8 项 OK 每阶段 | `interp` 状态组件；禁止继续散落字段/第二套失效机制 |
| 大项 | JIT 重启（TASK-JIT-WASM.md）；**表示层共享（用户已批准 2026-12-14，P3）**：Value 字符串共享（offset+len 子串视图/写时物化/lazy HostStr）+ VarMap Rc 键——零行为面，每阶段 bench 数据入账；**字段消减批（2026-12-15 蓝图，候 P3 后批次序域4→域1→域2→域3）**：P2 蓝图四域不止迁移——① 派生消除（cmd_cache_len 自 cmd_cache.len() 派生；num_levels 候帧栈深度核验）② 同生命周期合并（域3 cur_*/line_*/abs 族 ~10 字段 → 单 CurCmdCtx 结构：ctx_guard 守卫变一次结构体拷贝=热路径更省；域4 pending_exit/pending_bg_dumps/pending_bg_errors → ExitState、dyn_modules+static_loaded → DynLoadState）③ 表归一（command_categories+command_meta 与 CMD_TABLE 三处重复 → 单描述符表；array_stamps 折入 array_searches 值侧）。四域 ~69 → 预期 ~45；域3 = P4 级（tclInt.h ExecContext/CallFrame 聚合形对应物），与 bench 同步裁决，候 P3 合并（mod.rs 单写者纪律） | 独立批，bench 数据驱动 |
| 性能杠杆排序（用户裁定 2026-12-14） | **1. P3 字符串共享/COW**（最大杠杆——对齐 tclsh Tcl_Obj 共享模型，P2 后启动）；**2. VarMap Rc 键**（哈希探针减负，bench 数据驱动）；**3. Tier1 覆盖面扩展**（编译器折叠面）；**4. wasm 分配器调优**（分配器选型，非语言层改动）。**5. tracing GC = 用户裁定排除**：tclsh 本体即 refCount（Tcl_Preserve/Release，无 tracing GC——对齐其内部模型）；rtcl 作为 Rust 代码 move 语义已消大半 rc 流量（C tclsh 的 incr/decr rtcl 用 move 免费获得）；wasm 上 tracing GC 堆高水位不回缩 vs rc 即时释放（4GB 硬上限平台对峰值驻留敏感）；停顿（无线程增量）在交互 REPL 用户可见；全 Value 消费面重写月级成本不修任何行为面。**测量闭环**：P3 落地后分配剖析（native heaptrack/massif 看 alloc+rc 流量占比）——<10% 议题关闭；>30% 且 P3 后仍主导 → 评估**区域分配器**（per-epoch arena：命令结果进区域、命令结束整区回收——无 tracing 无停顿的 bump 分配混合方案，非 tracing GC）。**区域分配器 = 用户裁定批准执行（2026-12-15）**：per-epoch arena（命令结果进区域、命令结束整区回收，bump 分配速度——LuaJIT 类实现的实际做法）；执行序 = 普查/设计批先行（分配点/逃逸点清单、epoch 边界候选：命令分派 vs proc 调用 vs 语句、逃逸提升机制 = 跨边界值拷出/提升的写屏障面、与 P3 表示层共享的接口勘定——区域回收不得撕毁共享视图），实现批候 P3 合并后落地（剖析数据为设计输入非决策门）。oracle 对应面 = tclObj.c/tclThreadAlloc.c 分配器层（C 侧实现层，约束②合规） | 性能批，bench+剖析数据驱动；普查批与 P3 并行（只读不碰 crates/），实现批候 P3 |

### region-arena 轮已合入（feat/region-arena @ 77dc14a8，91012683 合入 2026-12-15）

- **区域分配器首期形（用户裁定批准执行，普查批 census 设计落地）**：per-dispatch 子区栈（mem_epoch 命名避让 tier1_epoch/字节码 Region）+ REGION_PAYLOAD ownership 位（tip280_flags bit5）+ **箱恒堆窄区形**（ValueInner/FREELIST/VmPool 恒堆；仅 >16B 新鲜字节缓冲归区 bump——单块 native 1MiB/wasm 64KiB 驻留复用，越限回退堆档）。
- 归区面 opt-in：concat pair/concat_slow/format/subst/join/string cat·byterange·case/expr 字面串；**六提升咽喉族全落**（结果漏斗 5 臂统一 funnel_settle（Ok=promote+回卷/Err=载荷提升+帧冻结——错误展开不回卷比 census 更保守）、变量写守卫族 5 点、容器插入 3 点、coro park 批量提升、level0 克隆臂、错误 Value 面）；P3 契约落地（视图/冻结缓冲恒堆、区箱拒收编）。
- **如实入档：四负载分配净零**（区路径开火且逃逸即提升，但 P3 后残留可吸收面 = Tier1 融合 append（绕 Value::concat）+ census 排除的 std String 中间量——归区点未落其热径）。二期面：escape 标记 + 融合 append 归区 + 宽区案。
- 过程真回归两起已修（promote 丢行为位——string-type/no-str-rep/path/TIP280+PathNorm 随迁；O(n²) 驻留扫描），bench 全项 ≤5% A/B 达标；region.rs unsafe 收口单模块。
- 门禁：unit **944**/0（+14 区单测）、run 97、sweep 0、probes 627/1（pkgconfig 既有）、fuzz 4、crash 134、stdlib 21、bench 8 OK、acceptance **failed=309** 无 GATE-RED；**wasm32 check 0 error**（905ef3ab 布局基准合并重验——其分支预存 4 断言错已随基线消失）。

### N2 轮已合入（feat/n2-util-icu-msgcat @ 9a5584e6×6 提交，19b23a47 合入 2026-12-15）

- **icu 面 = tclIcu.c 对应物**（icu_ffi.rs 新建）：库名环（libicuuc/libicui18n 同版 79..60）+ 裸名→名_NN 粘性律 + detect/converters/normalize/convertto-from 六命令 + FFI 按 **unix 非 wasm 门控**（rtcl-wasm 可编译——wasm 门控范本）；icu.test 52→**0**（58/0 oracle 同分，本机 ICU 78 同源逐字节）。
- **vars 相对限定名 9.1 律**：proc 帧读**定义 ns**（8.6 全局根形退役）——合流时调度方 oracle 四语境探针裁决（proc 帧/ns eval 体/顶层三面分根），并回补 N1 数组元素键守卫（split_array_ref base）。
- **msgcat 15→0**（135/0 oracle 同分：interp `::ns::path` 短名调用绑定/相对 ns 变量/arity 头词调用形）、**util 67→0**（462/0 同分：binary format 宽位/scan u 旗 bignum/NaN 载荷）、**encoding 25→1**（余 24.3 = std 通道 lazy-std 面，oracle skip 归因）、testbytestring 双表示取 from_string_bytes 形（cp1252 裸尾字节律 = encoding-24.17 钉形）+ **C0 80 Modified-UTF-8 NUL 特例臂补齐**（utf-1.2 钉形，N2×N3 合流 union）。
- 合流冲突五块（19b23a47 提交注）：vars 根律探针裁决 union / call.rs 头词链 union（synthetic_method→调用词→proc_name）/ testbytestring 构造器取一+补臂 / interp_cmd 短名先试+.sub. 路由。
- 门禁：acceptance failed 310（N2 前 521）、GATE-RED 0；unit 922、run 97、sweep 0、probes 624/1、fuzz 4、crash 134、stdlib 21、bench 8 OK、chan 42、clock 3/0。

### P3 轮已合入（feat/p3-repr-sharing @ 00b4207c×4 提交，845ef04b 合入 2026-12-15）

- **Value offset+len 子串视图**（阶段 1）：共享冻结缓冲 FrozenStrBuf（手写 rc，原地冻结 reinterpret = 头同构前提）+ STR_TAG_VIEW 视图态 + 写时物化（materialize 冷径）；**短径截断**（阶段 1b：≤16B 子串内联拷贝零载荷分配）；阶段 2（VarMap Rc 键）/阶段 3（lazy HostStr）核验为既有批已覆盖。
- **分配收益**（alloc_views.sh 四负载）：−25% / −20% / −12.5% / −33%；bench 8 项 OK（无回退）；acceptance failed 310 零变化。
- 勘定移交：specs/P3-REPR-SHARING.md §6（lindex 串形大列表 O(N²)、动态下标扁平名临时串等越界发现）。
- **wasm32 布局可移植化（905ef3ab，调度方合流后补）**：FrozenStrBuf 去显式 `_pad`（自然对齐下 64/32 位头同构——显式 pad 在 32 位撑爆同构，冻结 reinterpret 槽位漂移 = 视图长度真错）+ ViewStr 断言关系形（off 紧随指针宽/len = off+4，写读全走 repr(C) 字段面）+ 头 = 3×usize 断言。wasm check 修前 4×E0080 → 0 error。

### ffi-unify 轮已合入（feat/ffi-unify @ 9605456a，c0a06801+905ef3ab 合入 2026-12-15）

- **动态面统一抽象**（用户裁定）：`load` 单 front 三后端——静态注册表（目标无关）/ host-declared dynmod（wasm 主机制）/ native dlopen（`native_dlopen_available()` 谓词单源 = unix 且非 wasm32）；统一错误臂 24 形矩阵探针（load_unify_shapes）oracle 逐字节。
- **wasm 链接失败真因修正**：非 c99.rs dlopen（wasm target 无 unix family，`cfg(unix)` 本已排除）——是 N3 波两处 feature 门缺失（channel.rs 管线方法无条件引 exec 面/vars.rs 无条件调 env 面），补 `#[cfg(feature)]` 门；c99 门形对齐 icu_ffi（防未来 wasi 系打 unix 旗）。三轨 wasm check 0 error + node test.js 26/0。
- oracle 形钉正 5 处：load `/nonexistent/` prefix 猜测末元素律、unload NEVERLOADED errorCode、unload bad option 窗、load -bogus errorCode 选项词、unload -- fileName 取位。
- 未修（记录）：GetIndexFromObj unique-prefix 匹配（`load -glob` 接受 `-global` 唯一前缀——通用律，超本批范围）。
- 过程事故：系统负载峰值 10+（并行 agent 无界 cargo test）+ 磁盘配额耗尽 → 全会话 shell 层损伤（exit 1 无输出）；清六 worktree target + 主 target/debug 释 80G 恢复。ffi-merge 首验链 chan/io 族 7 probes + bench + 3 GATE-RED 经干净串行复跑全绿裁定 = 压力窗暂态污染（chanio 393/0、aaa_exit 2/0、fCmd 231/1 = 基线本值、acceptance failed=310 无 GATE-RED）。

### H2 轮已合入（feat/h2-chan-misc @ 137a3e99，三件全收 2026-12-14）

- **chan 家族 wrong-args usage 头全形单源**（X15 唯一余项 `::tcl::chan::pipe` 尾空格 + `::chan <sub>`/改名族缺子命令词 38 形 + or 双子句第二子句头改写 + 含空白改名 Tcl-引用——oracle 机制：Tcl_WrongNumArgs message="" 闭引号前尾空格 + ensemble rewrite source 调用词）：`chan_usage_head` 单源收口六站点 + `rewrite_wrong_args_clause` 抽取 + 别名多词内建目标双子句剥前缀；探针 h2_chan_usage_heads 176 行先红（48 DIFF）后绿逐字节。
- **通道写孤立代理报错形复核**：G2 面与 oracle 逐字节（含 EC POSIX EILSEQ/errorInfo 帧/写后 hex）——验收通过零改动。
- **http.test 挂面解除（事件环路重构验收）**：test-support 构建 rc=0，150/144/6/0 与 oracle 逐字节一致；http11.test 98/86/12/0 逐字节一致——重构前与 master 自身二进制同点挂死，重构后解除。
- 门禁：unit 919/919、judge 97/97、sweep 0、crash 134/134、fuzz 四 PASS、stdlib 21/21、bench 8 OK、clock-gate 3/0、acceptance 基线行零回退。

### IO2 轮已合入（feat/io-file-faces @ 3d28471e，io/file 命令族勘定收敛 2026-12-14）

- **fileName.test 121/0 = oracle 同分**（自 51/70）：glob 选项面（GetIndexFromObj 前缀匹配/-types 校验/-path 折算/-tails）、DoGlob 引擎重写（大括号交替/转义分隔符/尾分隔符保形/hidden/mode 位类型/空 pattern/matchHidden）、file nativename/pathtype/system/separator/	link 尾分隔符剥除/rootname 扩展名界/normalize 链解析（`..` 弹已解析前缀/末分量保链名）/NUL 路径 EFAULT/ENOTTY 矩阵/file type-mtime 错误形/link 双动作。
- **fileSystem.test 120/43/0 = oracle clean**（自 80/38）：normalize 链解析归一 + PATH_REP_FLAG 表示位（tip280_flags bit6）+ INNER_FILE_SUB 错误帧哨兵（`invokeStk ::tcl::file::<sub> <args>`，wrong-args 与 rename/copy/attributes 族 invokeReplace 保持 oracle 同形）。
- **parser 裸词续行律**（word.rs/tokens.rs：backslash-newline 产出 token 即终止词——ParseTokens numTokens==originalTokens 对位）——fileName-11.17 族根因。
- **反射通道写面接入编码判废单源**（strict EILSEQ 前缀留存 + written 按字符数 drain——is_char_boundary panic 修复；encode_output_chunk 与写阶段机同一单源）。
- 门禁：unit 919/919（+rtcl-parser）、judge 97/97、sweep 0、probes 603/1（pkgconfig 既有）、crash 134/134、fuzz 四 PASS、stdlib 21/21、bench 8 OK、clock-gate 3/0、chan 42/42、oo 372/0、string 693/0、fCmd 231/0、io 480/0 全保持。移交记录：string-4.16 子句形/format %x 桥字符渲染/chan create handler 过程名拼写（X15 面）——三小面已列清单。

### N1 轮已合入（feat/n1-package-safe @ b9787f70 经 ac32ae48 合流，2026-12-14）

- **package.test 149 失败 → 2**（403/393/8/2；oracle 395/0）：tclPkg.c 逐函数移植（check_version 段位语法/compare_versions 兼容下界/requirement 语法/require SelectPackage 三态+循环依赖+最高满足/unknown 链原文拼接/provide 冲突/present 不装载/ifneeded 等值/prefer 粘性/names 含 ifneeded/-exact 严格/错误码五形）。
- **safe.test 135 → 6、safe-stock 11 → 2**：safe 链总根因修复（//zipfs: file 谓词走挂载表——file exists/readable 探测链总根因）、var 元素键 `::` ns 分段错切（split_ns_tail_elem 单源）、别名 `::` 调用词双引擎、孙 owner=holder 直持者、BadEnsembleSubcommand backstop、make_safe boot 泄漏摘除、encoding system 限设、InitAutoPath。
- 冲突合流纪律实例：N1 的 tclPkg.c 移植语义 × P2 的 PackageState 组件结构（状态访问路由 interp.pkg.*）；mod.rs 字段区两处小改（package_inprogress + prefer env 默认）与 P2 组件族文本冲突按行保真解。
- 门禁：package 393/2、unit 922/922、judge 97/97、sweep 0、crash 134/134、fuzz 四 PASS、stdlib 21/21、bench 8 OK、clock-gate 3/0、string 693/0、oo 372/0、io 480/0 全保持。
- 移交记录：package-3.54（yield 在 ifneeded 脚本内——N3 占用面）；safe 余 6/2 = 套件态+安装布局环境归因（已记录）。

### N1 轮已合入（feat/n1-package-safe @ b9787f70 经 ac32ae48 合流，2026-12-14）

- **package.test 149 失败 → 2**（403/393/8/2；oracle 395/0）：tclPkg.c 逐函数移植（check_version 段位语法/compare_versions 兼容下界/requirement 语法/require SelectPackage 三态+循环依赖+最高满足/unknown 链原文拼接/provide 冲突/present 不装载/ifneeded 等值/prefer 粘性/names 含 ifneeded/-exact 严格/错误码五形）。
- **safe.test 135 → 6、safe-stock 11 → 2**：safe 链总根因修复（//zipfs: file 谓词走挂载表——file exists/readable 探测链总根因）、var 元素键 `::` ns 分段错切（split_ns_tail_elem 单源）、别名 `::` 调用词双引擎、孙 owner=holder 直持者、BadEnsembleSubcommand backstop、make_safe boot 泄漏摘除、encoding system 限设、InitAutoPath。
- 冲突合流纪律实例：N1 的 tclPkg.c 移植语义 × P2 的 PackageState 组件结构（状态访问路由 interp.pkg.*）；mod.rs 字段区两处小改（package_inprogress + prefer env 默认）与 P2 组件族文本冲突按行保真解。
- 门禁：package 393/2、unit 922/922、judge 97/97、sweep 0、crash 134/134、fuzz 四 PASS、stdlib 21/21、bench 8 OK、clock-gate 3/0、string 693/0、oo 372/0、io 480/0 全保持。
- 移交记录：package-3.54（yield 在 ifneeded 脚本内——N3 占用面）；safe 余 6/2 = 套件态+安装布局环境归因（已记录）。

### G2 轮已合入（三面全收，2026-12-13/14）

- **通道写孤立代理判废单源**：字节透明编码面写桥字符 → EILSEQ（strict EILSEQ + tcl8/replace 出字表协调）；**VT(0x0b) 归位词间空白**（tclCharTypeTable TYPE_SPACE 单律——原语 skip_command/is_word_trailer 与 expr mirror 同步对齐 oracle）；探针 g2_chan_surrogate_write/g2_vt_word_space/g2_buffered_readevent 先红后绿。
- 门禁：unit 919/919、judge 97/97、sweep 0、crash 134/134、stdlib 21/21、bench 8 OK、clock-gate 3/0、chan 42/42、string 693/0、oo 372/0 保持。
- **http.test 归因复测**：待最终报告（G2 收尾项，事件环路重构后）。

### F2 轮已合入（3e164ad4 经 e26cecee 合入 master，2026-12-14）

- **X15 全命令 usage 普查 DIFF 392→1**（431 用例 430 逐字节一致；唯一余 `::tcl::chan::pipe` 尾空格在 chan_io.rs——chan 面本轮空闲，随手收口）；单源机制 = fill_wrong_args registry usage 补齐 + argv0 调用名改写冻结 WrongArgsMsg + split 转发器头规范化 + alias TclInitRewriteEnsemble 对齐。
- **oo 四小面全收**：oo::singleton（SingletonInstance mixin 前置 + destroy/cloned SINGLETON 错误码 + 活实例复查）、-errorstack 合成帧（`CALL {::oo::define ::C {...}}` + info level 0）、ObjN 树共享计数（Rc<Cell> 跨 interp 递进，oracle Obj20/40/41 面）、nextto 全形（CONTEXT_REQUIRED/LOOKUP OBJECT/CLASS 区分/CLASS_NOT_REACHABLE/THERE + args[2..] 转发）。ooNext2 +9、ooUtil +3。
- **file 命令普查缺口**：file link 读链名/校验序、file 全子命令严格 arity、glob 零参/-path/选项面、vwait 零参=update、timerate 选项面+8 元列表、encoding profiles/user、array default 上限、info hostname、if 缺表达式、assemble 指令级 arity。
- **合流后补修**：file rename/copy 选项吞尽无源 usize 下溢 panic（fCmd.test abort 根因）——oracle 四钉形对齐。
- 门禁：unit 919/919、fCmd 231/0、unixFCmd 30/0、judge 97/97、sweep 0、fuzz 四 PASS、crash 134/134、stdlib 21/21、bench 8 OK、clock-gate 3/0、string 693/0、oo 372/0、io 480/0。

### F2 轮运行中（限额中断后 resume 2026-12-14）

- **G2（feat/g2-smallfaces）**：通道写孤立代理判废单源（strict EILSEQ + tcl8/replace 出字表）与 VT(0x0b) 归位词间空白（tclCharTypeTable TYPE_SPACE 单律）两提交已落，余 http.test 归因复测 + 全门禁。
- **F2（feat/f2-tails）**：X15 usage 全命令普查 + fCmd 31 长尾 + oo 四小面进行中（中断恢复，盘点未提交 WIP 后续做）。

### P1 + β 轮已合入（P1 @ 9aacdbb9 经 merge；β @ 4353b373 经 merge 2026-12-14）

- **P1 失效纪元统一**：三阶段（失效行为矩阵 36 行钉形 → `InvalidationReason`/`invalidate` 单点入口（白名单裁决收进）→ 调用点全树改写 67 处/note_* 三函数退役）——三分支保持各自单纪元语义不合并（任务书核对项），矩阵重构前后逐行等价（unit 922/922 含 3 矩阵测试）。quick-gates 23 段 rc=0（nostd/embedded/wasm/checks/relocated/zlib-layout/boundaries/perf-lint）。acceptance err 21 与基线账逐名一致。
- **β OO 反射/property**：oo-call 反射面收敛（tclOOCall.c 两遍 pass/移尾律/PUBLIC_METHOD stop + self call 族命名律）——ooNext2 **21 块全收清零**（36/21 → 57/0）；**ooProp 42 块全收 = oracle 同分**（tclOOProp.c 单源重构：PropertyStorage 双列 + PropAccessor + configure 协议，59/59/0）；实现层归属勘定 = C 侧（tclOOProp.c 在席，Rust 对应物合规）。
- **E 批 2 保守行为钉形定谳**：rename 句柄 = 删除解释器（事件字面求值失败）；单进程共享事件队列（child vwait 泵 master timer）——五形 oracle 与 rtcl 逐字节一致 = **一致行为非分歧**（钉形 evloop_interp_event.tcl 在案）。
- **sweep 时序抖动记录**：合并后首次 sweep 在并发负载下 30 DIFF（时序敏感探针抖动——sweep.sh 头注同型现象），串行复跑 **total-diffs 0** 稳定。

### N3 轮已合入（feat/n3-coroutine-misc @ d81b984b×9 提交，0b2e69a1+cbc51dbd 两波合入 2026-12-15）

- **tcl::process 全语义**（tclProcess.c 对应物）：进程登记表（exec/detached/open| 归属）、list/status/purge/autopurge 双观察形、-encoding、stdin last-wins、U+FFFD、管道非末段 stderr 并段、>@ 前冲刷。
- **env 数组 = environ 权威镜像**（tclEnv.c 对应物）：元素读回拉物化、别名写落 putenv、枚举先刷新、info exists 补面、unset detach 位（env_detached）。
- **return 选项族全语义**：returnOpts 未知键/-options 展开、-code 范围、-errorstack 整体替换、try 处理器同面；time/timerate = tclCmdMZ.c 逐语义（threshold 指数探测 + 0.975 收束 + break/continue 两态常规完成）。
- **lset 越界形**（tclCmdIL.c）：`index "<raw>" out of range` + TCL VALUE INDEX OUTOFRANGE；读走 read_var（trace 中断律）。
- **testbytestring 双表示**：串形 = Tcl 宽表 UTF-8 解码（过长形/代理桥逐字节回落）+ Bytes rep 原始字节。
- 收编：lset 21→0、process 10→0、env 14→0、cmdMZ 12→0、utf 18→0、exec 12→1（余 17.1 fd 舞面）、init 11→3（余 0.2 重引导/4.6.0 字节界截断/InitAutoPath）。
- **d81b984b（第 9 提交，第二波 cbc51dbd 合入）**：returnOpts extras 渲染对计算键（-errorinfo/-errorcode/-errorstack/-errorline）由「跳过」改「**原位覆写**」——Tcl_GetReturnOptions 字典 put 语义（既有键保词序位、值以 interp 计算面为准）。修复面：重抛（`return -options $o $m`）的 -errorinfo 滞留内层帧文本、丢外层重算 (procedure/invoked) 帧——acceptance execute-8.4 钉形（调度方七面矩阵 b/F1/F2/C 复核逐字节回绿 + execute 79/0；F1/F2 分叉判据 = catch options 的 -level 恒 0，就地物化有 procedure 行/TIP90 延迟转换无行）。
- **架构面余量 → 后续任务书（非终态 skip）**：coroutine 35（eval 边界 yield 冻结 = AST 走查器挂起机制，对标字节码侧 SuspendedState）、lseq 18（arithseries 表示保真族）。
- 同轮 load 静态臂整链（9fed2c7f，tclLoad.c 逐臂）：静态注册表 + NOTSTATIC/NOLIBRARY/UNSAFE/WHATLIBRARY 四错误形 + per-interp 在册（static_loaded）+ Tcltest_Init 对应物（tcl::test 9.1.0 provide）+ testpreferstable（解锁 package 15.x）+ TIP #268 prefer 初始化恢复（N1 合并回归）+ 选项窗/target 前置/prefix 猜测三律。load.test 30/0（基线 8 失败）、package 401/1、ioCmd 3→0。
- 门禁（合并树）：unit 922/922、judge 97/97、sweep 0、probes 617/2（evloop_interp_event/pkgconfig 双既有归因）、fuzz 四、crash 134/134、stdlib 21/21、chan 42/42、bench 8 OK、clock 3/0。

### 区域分配器普查批已合（feat/region-census @ b0c626d4，2026-12-15）

- 用户裁定批准执行（tracing GC 排除维持）：per-epoch arena，命令结果进区域、命令结束整区回收（LuaJIT 形）。oracle 对应面 = tclObj.c/tclThreadAlloc.c 分配器层（约束②合规）。
- 普查结论：分配点 9 类/19 项；逃逸出口 14 项（需提升 7 类 = 6 咽喉族；天然堆上 7 类）；**epoch 边界推荐 = 命令分派子区栈**（Result<Value> 回栈处为唯一热提升漏斗）；判别机制 = ownership 位（tip280_flags bit5 REGION_PAYLOAD）+ **箱恒堆窄区首期形**（仅 >16B 新鲜字节缓冲归区，ValueInner/FREELIST/VmPool 不动）。
- P3 接口契约：FrozenStrBuf 恒堆、STR_TAG_VIEW 箱恒堆、SlotKey::Boxed 拒收区箱——共享视图不得拥有区内存。实现批候 P3 合并落地；9 开放问题（§7）移交实现批探针钉形。命名避让：内存代 = mem_epoch（既有 tier1_epoch/字节码 Region 不动）。

### SV 轮已合入（feat/string-rep-tails @ b74187f2，三面全收 2026-12-14）

- **binary 数值格式桥值面**：w/s/i 等数值格式对孤立代理桥字符经桥映回代理码点（rtcl-unicode 单源桥，oracle 语义 = 内部概念字符串为码点序列）。
- **rep 位未标三面**：string insert/concat/regexp `-inline` 匹配元素的结果构造位按 oracle 逐操作钉形落位（REP_FLAG 机制延续）。
- **`-profile tcl8` 孤立代理接受面**（既有缺口补齐）：encode/decode 双向 + 错误面按 oracle 钉形（tcl8 兼容 = 孤立代理合法）。
- 探针 rep_result_bits91/enc_profile_tcl891/binary_bridge_num91 先红后绿（oracle 逐字节）。门禁：unit 919/919、judge 97/97、sweep 0、crash 134/134、fuzz 四 PASS、stdlib 21/21、bench 8 OK、clock-gate 3/0、string 693/0、oo 372/0、chan 42/42 保持。

### string.test 693/0 oracle 同分（feat/string-faces @ 3f2c2338+4f1fa3e4 合入 2026-12-13）

- **孤立代理桥单源**（rtcl-unicode `surrogate_to_internal/from_internal` +0x800 平移双射）：\u/\U 词解析/scan_backslash/regexp 模式+主体/format %c/scan %c/binary hex/convertto（cesu-8 豁免）/encoding 全面收口——此前词解析器与 value 侧成对折叠分叉。
- **rep 纯度位**（tclStringObj.c SetStringFromAny 生命周期移植）：char 级子命令标 string 型/字节级子命令清位/结果构造位/regexp match 变量面——`tcl::unsupported::representation` 逐位 oracle。
- wordend/wordstart 词字符表（rtcl-unicode::is_word L+Nd+Pc）、`string is list -failindex`（dict 类单源）、`tcl::prefix` 底层 list 解析错误原样传播。
- 五探针先红后绿（judge/probes/string_*91.tcl）。**余（记录面）**：通道写孤立代理报错形（channel 归 A3c 已收官，下轮）；桥区 PUA 真字符不可区分（映射固有代价，套件无数据）；binary w/s/i 桥值面；-profile tcl8 孤立代理接受面（既有缺口）。

### 上层架构审查（2026-12-12，本轮 REVIEW 产出）

以下问题都在单个模块之上，改动会重塑所有权/边界，按约定先与用户确认方向：

- **事件环路所有权（最高杠杆，用户两原则裁决 2026-12-13：「尽可能对齐 tclsh 行为」+「不允许跨解释器 callback，跨解释器经事件队列机制」→ 架构唯一确定 = 线程级事件队列 + 所有者句柄 + 顺序分派**）：队列从 Interp 内上移线程级（thread_local，graveyard 先例）；事件携带所有者 interp 句柄（id + Weak 存活检查，亡 interp 事件自弃 = tclsh Tcl_InterpDeleted bail 律）；分派单点顺序（任意 interp 的 update/vwait = 向线程队列要下一事件 → 句柄查所有者 → **在所有者上**求值——Tcl_DoOneEvent 语义，io-29.35 钉形自然成立）；消灭 `unsafe { &*src }` 裸指针树遍历泵；channel/fileevent 处理器保留为注册、触发改入队。解锁：interp-29.3.10b/11b 事件期 limit、io-29.34 嵌套泵、跨 interp vwait、http.test 泵集成面。**已落地（feat/event-loop-owner @ d25185a7 合入 2026-12-14）**：eventloop.rs 线程级队列（tclTimer.c ThreadSpecificData 对应物）+ OwnerHandle 句柄（AfterAssocData 对应物——id + path 链，亡 interp 事件自弃 = Tcl_InterpDeleted 律，Interp::drop 注销）+ 分派单点（任一 interp 的 update/vwait 消费全树到期事件、跨 interp 事件在所有者语境求值）+ 通道泵入队化（fire→enqueue，泵不再当场跨 interp 派发）；`unsafe { &*src }` 树遍历泵消灭（event.rs 0 unsafe，chan_io 仅余 libc FFI）。**验收锚全落**：interp-29.3.10b/11b 事件期 limit 按 owner 裁决转绿（281/78 → **286/73**）、evloop_owner_vwait/limit 探针双引擎逐字节、io.test 481/0、八门全绿（unit 917/917）。顺手修：vars.rs ts 槽写绕 trace 宿主守卫（vwait 写 trace 即返律失效根因，任务书外既有缺陷）。**余**：http.test 挂面未解除（master 自身二进制同点挂死——既有问题，单独归因）；事件入队后 interp rename 的句柄 path 失效自弃（保守行为无钉形）；在飞 interp 不参与他人泵程 sweep（保守差异无钉形）。
- **编译形状契约**：tclsh 由 compileProc 决定哪些命令 inline（`catch` 无结果变量/局部标量、`set/if/while`、`dict for`→dictFirst 特化）；rtcl 目前以运行期谓词对齐（`num_levels` 分派记账 + `control::catch_inlines`），行为已对齐但编译器未承担形状。**IR/字节码格式（opcode 集/编号/汇编文本/getbytecode 指令名）经用户裁定属可豁免对齐范围**：`assemble.test` 与 `namespace-55.2` 已入 known-skips（reopen = Tcl-ISA 兼容视图），不作为架构债务计量。
- **Interp 状态骨架**：~130 字段单结构、`cmd_generation`/`tier1_epoch` 双失效纪元、eval 上下文散落；与事件可重入目标叠合（重构后重入面才可控）。
- **表示层**：`Value` 无字符串共享/offset+len/延迟 host 串，`VarMap` Rc 键——bench 数据驱动。
- **验收口径**：余 24 ERR + 1386 failed 的主族 = unsupported/assemble、clock 余差、interp 剩余面；字面「全部通过」需先完成上述编译/IR 与事件环路两项。
- **小项**：X6/X7 变量核心余量、X15/A4/A5 usage/候选集审计、B1/E5/F2/F3/H3 卫生项。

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

## 3. 历史入口

- 第一/二轮条目原文、R-A/R-B 探针脚本、第三/四/五轮逐项叙事：git history（`git log -- ARCH-TODO.md`，旧版至 `7b544a2d`）。
- 工程时间线：`docs/HISTORY.md`（一行一轮，取代原 docs/HISTORY.md）。
- 语义分歧权威账：`specs/DIVERGENCES.md`；验收缺口：`docs/ACCEPTANCE.md`；
  性能：`bench/BASELINE.md`；生产状态：`docs/PRODUCTION.md`。
