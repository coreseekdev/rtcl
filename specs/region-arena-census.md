# 区域分配器（per-epoch arena）普查与设计——实现批前置勘定（2026-12-15）

> 任务：性能杠杆 5（用户裁定 2026-12-15：tracing GC 排除、**区域分配器批准执行**）的
> 执行序第一步——纯普查与设计，**零代码改动**（本批不改 crates/、不改 judge/ 门禁）。
> 分支 `feat/region-census`（自 master @ 0b2e69a1 拉），唯一交付物 = 本文件。
> 落地时点约束：实现批候 **P3（feat/p3-repr-sharing，表示层共享）合并后** 才动工；
> 本文档按「P3 已落地」的目标形态写接口契约（§5）。
> oracle 对应面 = `tclObj.c`（Tcl_Obj 分配/共享/refCount）+ `tclThreadAlloc.c`
> （块分配器）——C 实现层，约束②合规（内存管理属实现层，非语言面）。

## 0. 现状基线：Value 内存模型速览（后文引用锚）

`crates/rtcl-vm/src/value.rs`（4145 行）：

- `Value` = 8B 句柄：bit0=1 为 **i63 立即数**（clone/drop 零成本，`[-2^62, 2^62)`）；
  否则指向 **`ValueInner` 回收箱**（`VPtr`，手写 Rc）。`ValueInner` = 精确 32B（Delta-32）：
  rc(u32) + rep_tag + str_tag + inline_cl + tip280_flags + rep_payload(u64) + 16B str_data。
- 字符串双档：≤16B **内联**驻 str_data（零次级分配）；>16B **单分配 `HeapStrBuf`**
  （24B 头 len/cap/char_len + 字节区，`std::alloc::alloc/realloc/dealloc` 手工管理）。
- rep 载荷 12 臂（`RepTag`）：`Box<Vec<Value>>`(List)、`Box<DictMap>`(Dict)、
  `Box<SeriesRep>`、`Rc<BigInt>`(Big)、`Rc<ConcatRep>`、HostStr(池 idx)、`Box<Vec<u8>>`(Bytes)、
  `Box<String>`(PathNorm)、Int/Float/Bool 装箱（i63 溢出时）。
- 箱回收 = thread_local **FREELIST**（native 8192 / wasm32 2048 上限）——箱体
  malloc/free 在热稳态已消失；**载荷**（串缓冲、list/dict Vec）仍逐个 drop + dealloc。
- 深列表拆除 = 迭代式 `dismantle`（DROP_RECURSION_LIMIT=64 后转 work 栈）。
- 缓存单例：`CACHED_EMPTY` / `CACHED_BOOL_TRUE/FALSE`（thread_local VPtr；
  `RC_IMMORTAL = u32::MAX` 只作饱和判别值，**当前无人置位**——单例靠「永有人持有」
  存活，见 §7 开放问题 8）。
- 惰性串：`as_str` 唯一入口（choke point），list/dict/rep → 串物化写回
  `init_str_bytes`；char_len（D4）缓存于箱内。
- P3 目标形态（`feat/p3-repr-sharing` @ add89890 已实现阶段 1）：第四态
  **`STR_TAG_VIEW = 0xFD`**——str_data 16B 装三元组 `ViewStr { parent: *const
  FrozenStrBuf, off: u32, len: u32 }`；父缓冲 **`FrozenStrBuf`**（24B 头 rc/pad/len/
  char_len + 字节区，与 HeapStrBuf 同构，**cap==len 时原地 reinterpret 转冻结**，
  零拷贝零分配）；父 rc 由持箱手工 inc/dec（`frozen_rc_inc/dec`）。
  写面（append/rep 变异）物化落独占。视图值逃逸/克隆 = 父 rc 加一，**零字节拷贝**。

执行层（热路径驻留池，全部已有）：

- `vm_exec.rs`：`VmState`（操作数栈 `stack: Vec<Value>` + **`scratch: Vec<Value>`
  命令参数缓冲——`collect_args_into_scratch` 移动收词，每执行体一份复用**）
  + `VmPool`（Box\<VmState\> 池，上限 32）；单元常量 `consts: Rc<[Value]>`（const_pool
  按 ByteCode 地址键，PushConst = Rc bump **零分配**）；`cmd_sites` 调用点 token 表。
- `call.rs`：`frame_pool`（CallFrame 池，全清归还）；slot 编译帧
  `slots: Vec<Value>`（`Value::unset()` 哨兵）；`level0` 池驻缓冲（rc bump 填充）。
- `vararena.rs`：变量槽表 `VarTable`（代数句柄、槽址稳定、`Var{value, flags,
  elements: Option<Box<VarTable>>, traces, link}`）；**键收编**：`SlotKey::Small`
  （≤7B 内联驻槽内存）/ `SlotKey::Boxed(Value)`（>7B **收编既有 Value 箱**零拷贝）。
- `mod.rs`：`syms: RefCell<perf_guard::StringArena>`（SymId 驻留串 arena，
  只增不减——**代码库既有的区形先例**）；`cmd_cache`（VarMap 嵌套，有界）。
- 树走查引擎（`eval.rs`）：`dispatch_values` 为全部分派漏斗；词求值
  `eval_word_ctx` 每次调用现场构造。

命名冲突预警（实现批必须避让）：
1. `vm_exec.rs:305` 已有 `enum Region`（**字节码体区域**——if 臂/while 体跟踪），
   与本方案无关；内存区概念不得复用 `Region` 名。
2. `mod.rs` 已有 `tier1_epoch`（编译失效代）与「epoch 失配」术语；
   内存代建议命名 **`mem_epoch` / 区代**，并避免与编译代混用。

---

## 1. 分配点普查（按命令分派一轮的生命周期）

一轮命令分派（双引擎同构）：`BeginCmd` 标记 → 词逐个求值压操作数栈 →
`collect_args_into_scratch`（移动收词）→ 解析（cmd_cache 探针 → 命中直调 /
miss 走 `dispatch_values_resolve` 全链）→ 命令体执行（builtin fn 或 `call_proc`）
→ `Result<Value>` 回压栈。暂态分配集中在 **词装配、命令体内部的中间量、结果构造**
三段；变量读/分派账面在稳态已近零分配。

### 1.2 分配点分类明细（函数位置 + 静态估计）

| # | 类 | 位置 | 每命令典型分配（静态推理） | payload 形态 |
|---|---|---|---|---|
| A1 | 树走查字面量词 | `eval.rs:1945` `eval_word_ctx`→`Value::from_str` | **每词每求值 1 箱**（不进常量池；循环体逐迭代重复付） | 32B 箱 + ≤16B 内联 |
| A2 | 拼接词（`v$i` 形） | `eval.rs:2012` Concat 臂 / `vm_exec.rs:3855` `op_concat` → `Value::concat_values`/`concat` | 树走查：1 中间 `Vec<Value>` + 1 箱；字节码：1 箱；>16B 再 +1 HeapStrBuf | String bytes（内联 / HeapStrBuf） |
| A3 | 字面量词（字节码） | `op_push_const`（`vm_exec.rs:2318`） | **0**（const_pool Rc bump；池 miss 冷径 1 箱） | — |
| B1 | 变量读 | `eval_var_ref_at`（`eval.rs:2059`）/ `op_load_var`/`op_load_local` | **0**（rc bump）；`$a(idx)` 全键形 +1 String（`format!("{}({})")`） | — / String |
| B2 | 命令解析 | `dispatch_values_body`（`eval.rs:1348`）/ `dispatch_site`（`vm_exec.rs:4414`） | 0（Fx 探针）；miss 冷径 1-2 String（`syms.get().to_string()`、`key.clone()`） | String |
| C1 | expr 求值（树走查） | `types/expr.rs` `ExprParser`（1627 行） | **1 `Vec<char>`（全式重收集）+ 每 token ~1 String**（`bareword_run`/数字/标识符收集）+ 结果值（int imm 0；float 1 箱；Big 1 Rc） | Vec\<char\> / String / 箱 |
| C2 | expr（字节码编译形） | `PushFloat`/expr ops（`vm_exec.rs:3902-3908`、`expr_ops.rs`） | imm 0；float 1 箱/次；运算中间值同形 | 箱 |
| D1 | list 解析（串形） | `parse_list_full`/`find_element`（`value.rs:3300,3427`） | **~3.0/元素**（P3 实测，见 1.4）：find_element String 1.0 + 元素箱 1.0 + 遍历体 ~1.0；`as_list`/`as_list_strict` 另整付 1 `Vec<Value>` | String + 32B 箱 + Vec\<Value\> |
| D2 | list 构建 | `from_list_cached`/`from_list`（`value.rs:1887,1905`） | 1 `Vec<Value>` + 1 `Box<Vec>`（into_raw）+ 1 箱 | Vec\<Value\> |
| D3 | dict 构建 | `from_dict_cached`/`from_dict_pairs`/`dict.rs` | **2.0 String/键**（P3 实测：find 1.0 + `as_str().to_string()` DictMap 键二次拷贝 1.0）+ IndexMap 桶/条目 + 1 箱 | IndexMap（桶+Vec）+ String 键 |
| D4 | list 串行化 | `serialize_list`/`convert_element`（`value.rs:3096,3205`） | 1 `Vec<u8>`（增长）+ 1 String | String |
| D5 | 切片族（lrange/linsert/lreplace/lassign） | `list.rs` | 1 结果 `Vec<Value>` + 元素 rc bump；lindex 单元素 0（命中 rep 时） | Vec\<Value\> |
| E1 | format | `cmd_format`（`io.rs:3259`） | 1 中间 `String` + 1 箱 + >16B 1 HeapStrBuf | String bytes |
| E2 | subst | `cmd_subst`（`misc.rs:2430`）/ eval.rs subst 径 | 中间 Vec\<Value\>/String 若干 + 1 结果 | String bytes |
| F1 | proc 调用装配 | `call_proc`（`call.rs:20`） | 位置绑定 **0**（rc bump 进槽/表）；**默认参每缺省位 1 箱**（`Value::from_str(d)`，`call.rs:415`）；`args` 形 **+2**（`to_vec` 1 Vec + `from_list_cached` 1 Box）；`level0` rc bump（池驻缓冲 0）；帧/槽 Vec 池摊销 0 | Vec\<Value\> + 箱 |
| F2 | append/lappend 快径 | `cmd_append`（`misc.rs:2874`）/ `lappend_slot_fast`（`vars.rs:1157`） | **0**（变量箱就地追加）；越 16B 档时 HeapStrBuf realloc（摊销） | HeapStrBuf realloc |
| G1 | 数字面 | `from_int`/`from_float`/`from_bigint` | imm **0**；i63 溢出 Int 1 箱；float 1 箱；Big 1 `Rc<BigInt>` | 箱 / Rc |
| G2 | 字节面 | `from_bytes`/`from_bytes_decoded`（`value.rs:1684,1695`） | 1 Latin-1 String + 1 `Box<Vec<u8>>` + 1 箱 | Vec\<u8\> + String |
| H1 | 错误路径（冷） | `format!`/`tcl_quote`/`Error::Msg` 装配族 | 错误消息 1-3 String/次（`errorInfo` 帧、errorCode 列表） | String |
| H2 | trace/事件（冷） | `exec_step_*`、`eventloop.rs schedule_event` | ctx/String 若干（命令结果 `as_str().to_string()` 等） | String |

### 1.3 按类聚合普查表

| 聚合类 | 站点数（构造器 × 代表调用面） | 稳态每命令量级 | 区方案可吸收度 |
|---|---|---|---|
| **String bytes 载荷**（A2/E1/E2/D1/D4/G2 + H） | 构造器 4（`from_str/from_string/from_bytes/new_string_no_rep`）+ 直拼 2（`concat`/`concat_values`）；调用面全命令体数百点 | 1-6 | **最高**（§5 窄区主对象） |
| **String 中间量**（C1 parser / D1 find_element / D4 serialize / E1 format） | 4 类各自独立装配 | 2-10（命令越复杂越高） | **最高**（纯暂态，死在命令内） |
| **32B 箱**（一切堆值） | `VPtr::new` 唯一构造点（`value.rs:1181`） | 0-FREELIST 命中（≈0 malloc） | **否**（FREELIST 已近零成本；§5 箱恒堆） |
| **Vec\<Value\>**（list/dict 载荷、args、scratch 短命形） | `from_list_cached`/`from_list`/`parse_*`/`to_vec` 族 | 0-2 | 首期**否**（§5 宽区案再议——级联提升复杂） |
| **IndexMap/HashMap**（DictMap） | `from_dict_cached` 族 | 0-1 | 首期否（同上） |
| **Vec\<char\>/token String**（expr parser） | `ExprParser::new` + token 收集族 | 树走查每式 1 + N | **高**（纯暂态） |
| **Rc\<BigInt\>/Rc\<ConcatRep\>** | `from_bigint`/`from_concat` | 稀疏 | 否（共享语义，天然堆） |
| **Vec\<u8\>**（Bytes rep） | `from_bytes` | 0-1 | 中（与串缓冲同类可归区；首期可不做） |
| **HeapStrBuf realloc**（append 增长） | `heap_str_append`（`value.rs:804`） | 0-摊销 | **否**（变异面必须堆上——区缓冲不可变前提，§5.2） |

量级结论（静态）：**双引擎稳态热命令（`set`/`incr`/比较/算术）已近零分配**
（imm + 池常量 + 槽读 + scratch 重用）；分配残留集中在
①串/列表**构造面**（拼接、parse、serialize、format、subst——每命令 1-6），
②**expr 树走查**（每式 1 Vec\<char\> + N String），③**proc 调用装配**
（args 形 2/默认参 1）。与 P3 实测（下）互证。

### 1.4 实测对照（P3 alloc-profile，基线 32f274a6——master+N1..N3 同口径）

`specs/P3-REPR-SHARING.md §二`（CountingAlloc 计数，净值 = 总值 − startup）：

| 负载 | 净 allocs | 归因 | 区可吸收部分（本方案口径） |
|---|---:|---|---|
| listparse（60k 元素） | 240,190 | **串形解析 3.0/元素**（String+箱+遍历） | ~2.0/元素（String 中间量+HeapStrBuf；箱留堆） |
| strrange-long | +57,014 | 3.0/次（结果箱+HeapStrBuf+遍历） | P3 视图已收编 HeapStrBuf 面；区吸收遍历/中间 String |
| split（12k 片） | 24,198 | 2.0/片 | ~1.0/片 |
| dictset（10k） | 40,398 | 键 String×2 + 箱/值 | ~1.0/键（解析侧 String） |
| argswrap（20k 调用） | 100,207 | ~5.0/调用（帧/args 规范表——PERFARCH #7） | args 规范表 Vec+Box **可归区**（proc 边界案）/ 命令边界案不可 |
| foreach（rep 形） | +195 | 已近零 | —（既有池化已达标） |

---

## 2. 逃逸点普查（「命令结束即死」边界的全部出口）

判据：出口处值（或其载荷）的寿命 > 当轮命令分派 ⇒ 该出口为**需提升（copy-out）**；
出口处天然持堆所有权形态（String/Rc/池句柄/编译期构造）⇒ **已天然堆上**。

| # | 出口 | 落点 | 判定 | 说明 |
|---|---|---|---|---|
| 1 | **命令结果回压调用方栈** | `dispatch_values`（`eval.rs:1260`）、`dispatch_site` 命中臂（`vm_exec.rs:4445-4511`）、`dispatch_call`（`vm_exec.rs:4568`） | **需提升（唯一热漏斗）** | 双引擎共 3 簇漏斗；栈与下游命令活在下一轮 |
| 2 | 标量变量写 | `set_var_at`（`vars.rs:3039`）/`set_var_scalar_top`（`vars.rs:5908`）/`op_store_var`/`op_store_local`/`with_var_slot` | 需提升（守卫形，幂等） | 写入值来自出口 1 已提升的结果——守卫幂等即可，多数路径零额外成本 |
| 3 | 数组元素写 | `vars.rs` 元素径（`host.elements` 子表） | 同 2 | 写屏障同一族 |
| 4 | upvar / `variable` / `global` 链接目标写 | `UpvarLink` 解析后落目标 Var（链接改写解析落点） | 同 2（写透传目标） | 目标寿命在区外，守卫同族覆盖 |
| 5 | return 回调用方（proc 返回值） | `call_proc` epilogue / `decode_proc_return`（`call.rs:1529`） | **零额外**（结果 = 出口 1 已提升值沿调用链上浮）；tailcall `owned_args: Option<Vec<Value>>` 跨迭代——区内态，随帧尾一并回收或提升 | tailcall 重绑 Vec 为帧生命周期 |
| 6 | 长寿容器插入（lappend/dict insert 到**堆上容器**） | `lappend_slot_fast`（`vars.rs:1157`）/`as_list_mut`/`as_dict_mut`（`value.rs:2660-2682`）/`dict.rs` 写面 | **需提升**（插入元素逐个判别） | 容器本身堆上（变量值）；元素若区态必须先提升——`heap_make_mut`（COW 入口）即写屏障对应物 |
| 7 | 事件队列载荷 | `OwnedEvent.script: String`（`eventloop.rs:60-78`）、通道事件拼串 | **已天然堆上** | 入队即 `String`（`as_str().to_string()` 物化），队列 thread_local 跨任意多轮分派 |
| 8 | 协程 park | `Coroutine { frames: Box<Vec<CallFrame>>, results, ... }`（`coro.rs:59-101`）+ `coro_suspend_park` | **需提升（批量）** | 整帧链移出 `interp.frames` 寿命不定——park 时对帧 slots/upvars/level0/results 做批量 copy-out（冷路径可接受）；resume 回放重新入区 |
| 9 | 别名 / token | ① `SlotKey::Boxed(Value)` **键收编**（`vararena.rs:88-108`、`land_element_kv`）② `cmd_sites` token `Rc<str>`（来自 syms 区，堆）③ `frame.level0`（**帧池驻留跨分派**）④ LINE_CL_MAP/tip280（按**箱地址**键） | ① **需提升**（收编前判别位——区箱不得收编）②天然堆上 ③**需提升** ④**纪律项**（§6 R6） | ①是最隐蔽的出口：键零拷贝共享既有箱 |
| 10 | trace 回调捕获 | `exec_traces`（冷）、`xtrace_callback: String`、`enter_arg_locs`（`tip280.rs:408`） | 已天然堆上（String/Rc\<[u32]\> 冷面） | 执行步进面全部 String 化 |
| 11 | 错误路径载荷 | `ErrorState`（`error_state.rs:161-197`）：`err_info/err_data/err_during: Option<String>`、`ErrorStack.calls: Vec<String>`、`SavedLogState`——**全 String**；`return_extra: Vec<(String, Value)>`；`Error::ControlFlow { value: Option<Value>, error_info/error_code: Option<Box<str>> }`（`error.rs:93`） | String/Box\<str\> 面**天然堆上**；**两个 Value 面需提升**：`return_extra`（catch 渲染消费）与 `ControlFlow.value`（沿传播链活到 catch/try 捕获点——跨越 ≥1 个命令边界） | §4.3 专节 |
| 12 | 常量池 / syms / cmd_cache / 表管理面 | `const_pool`（按 ByteCode 地址键 `Rc<[Value]>`）、`StringArena`、`cmd_table` | **已天然堆上**（编译/注册期构造，寿命 = 单元/解释器） | PushConst 恒 rc bump |
| 13 | JIT 边界 | `jit_frame_param_values`（`call.rs:1400`）/`vm_bridge.rs invoke_command`（`vm_bridge.rs:122`） | **需提升**（跨引擎移交即跨区） | rtcl-jit 消费 `&[Value]` |
| 14 | 跨 interp（`interp eval`/transfer/sendtarget） | `interp_cmd.rs` | **需提升**（目标 interp 无源区知识） | 与事件面同理 |

计数：**需提升出口 7 类**（1 命令结果热漏斗、2-4 变量写守卫族〔同屏障复用〕、
6 容器插入、8 协程 park 批量、9①键收编+9③level0、11 错误 Value 面、13/14 跨引擎跨解释器）；
**天然堆上 7 类**（7 事件、10 trace 串、12 管理面、11 的 String 面、HostStr 池、
缓存单例、syms）。

---

## 3. epoch 边界候选评估

统一量纲：**回收粒度**（区活多久）/ **区域峰值驻留**（区内同时存活的最大暂存量）/
**提升频率**（跨边界值的比例）/ **实现侵入面**（改动函数族数）。

### 3.1 候选 A：命令分派边界（每命令一个子区，区栈嵌套）

- 回收粒度：最细。每次分派（含循环体内嵌套命令、`[...]` 替换）推一个子区，
  `Result<Value>` 回栈即回卷。**循环天然安全**——while 体的内层命令各自成区，
  迭代暂存不累积（外层 `while` 命令自己的区只装它一层的装配量）。
- 区域峰值驻留：**最小且有界**（≤ 单命令装配量；O(词长+中间量)，与循环次数无关）。
- 提升频率：**最高**——每条命令的非 imm 结果都要过出口 1（估计：串形结果 100%
  过漏斗；imm/池常量/视图形 0 成本穿透）。P3 后成本可控（§4.2：仅 >16B 新鲜
  字节缓冲付一次拷贝，与今日「结果本来就堆上构造」成本同量级）。
- 实现侵入面：**中**。漏斗 3 簇（§2 出口 1）+ `Value` 分配器层判别位（§5）+
  `heap_str_*` 族加区档。树走查/字节码**对称**（漏斗都是「Result 回栈」一处）。

### 3.2 候选 B：proc 调用边界（每帧一个区，帧退出回卷）

- 回收粒度：中。帧内全部命令的暂存驻留至帧退。
- 区域峰值驻留：**循环下失控**——帧内 while/for/foreach 大迭代（10^5-10^6 次）
  的迭代暂存全驻留，峰值 O(迭代次数 × 每迭代暂存)。必须补**循环回边子区重置**
  （`JumpBack`/LoopFrame 处挂回卷），侵入面立涨；顶层脚本（帧 0 不退）同理
  必须靠回边重置兜底。
- 提升频率：**较低**——帧局部 slot 写免提升是唯一杀手锏（帧死区死，自洽）；
  但全局/upvar 写、args 参数、level0、返回值仍提升；且 `slots` 句柄驻帧池
  （堆上 Vec 装「句柄堆上、载荷区上」的半层混合态，reset 纪律复杂化）。
- 实现侵入面：**大**。call_proc 帧½进出 + 回边 op + 帧池 reset 契约 +
  协程 park 的区归属重定义（park = 区随帧迁出？还是整链提升？——两难，§6 R5）。
- 收益对 A 的增量：仅「帧局部写免提升」一项；而 P3 后串形提升本身近零成本
  （§4.2），增量收益**不抵**侵入与峰值风险。

### 3.3 候选 C：语句边界（每语句一区）

- 回收粒度：命令与 proc 之间；脚本一语句一区。
- 峰值驻留：语句内（多命令替换词串联）可多命令暂存共存，介于 A/B。
- 提升频率：介于 A/B（语句结果提升，语句内多命令互传免提升——但**语句内
  命令互传本来就是 A 案漏斗间 rc bump**，免提升增量小）。
- 实现侵入面：**最大**——解释器没有现成「语句」结构：树走查需在
  `eval_command` 序列处插桩、字节码需编译器标注语句界（ByteCode 布局变更，
  触碰 rtcl-ir/rtcl-parser 双 crate + 快照面）。双引擎对称成本最高。

### 3.4 推荐（结论）

**推荐候选 A：per-command-dispatch 子区栈，`Result<Value>` 回栈处为唯一热提升
漏斗；串字节缓冲（>16B 新鲜缓冲）与 parser/中间 String 归区，list/dict/箱/Rc
恒堆；imm、池常量、P3 视图值零成本穿透。** 理由：①循环/顶层/替换/嵌套全部被
「子区栈」一网打尽，峰值有界，无需回边特例；②提升只发生在既有漏斗一处
（双引擎各 1-2 点，对称落点清晰）；③与 P3 合流后提升成本收敛为「仅 >16B
新鲜缓冲一次拷贝」——视图/内联/imm 全免；④侵入面集中在 value.rs 分配器层
（区档 bump + 判别位）与三个漏斗，不触 rtcl-ir/编译器/帧池契约。
对齐 oracle：`tclObj.c` 的对象层 = per-thread allocCache 对象自由链 + 
`deletionStack` 推迟回收（rtcl FREELIST 对应物已就位，区方案**不替代**它——
箱层不动）；`tclThreadAlloc.c` 的块层 = NBUCKETS 尺寸类 + GetBlocks 批量取块 +
PutBlocks 批量归还（回收粒度 = 「批量块级」，与整区回卷同属「免逐对象记账」
一脉，但区方案走得更远：暂态**零** free 记账）。LuaJIT 形对应：其值栈 =
预分配槽数组（rtcl 已有对应物：slot locals + VmPool + scratch——已达标），
帧级 arena 形 = 进入 bump / 退出回卷——候选 A 的子区栈即其命令粒度变体
（LuaJIT 帧粒度对应本候选 B，其循环下失控正是本评估否决 B 的同一理由的
镜像；LuaJIT 以 GC 兜底而 rtcl 无 GC，故更必须选细粒度）。

---

## 4. 逃逸提升机制设计

### 4.1 写屏障对应物（函数族落点）

「区态值跨边界 ⇒ 提升」的挂钩族（每族列既有咽喉，提升钩子**收编进咽喉**
而非散布调用点）：

1. **结果漏斗族**（出口 1，热）：`eval.rs::dispatch_values` 返回前；
   `vm_exec.rs::dispatch_site` 三命中臂回栈前；`dispatch_call` 命中臂回栈前。
   形：`let r = promote_result(r)?`（`Ok` 臂判别位，`Err` 臂走 §4.3）。
2. **变量写族**（出口 2-4，守卫形）：`set_var_at`/`set_var_scalar_top`/
   `with_var_slot`/`lappend_slot_fast` 入口逐值 `promote_if_region`（幂等；
   出口 1 已提升的值在此零成本穿透——位测 1 字节）。
3. **容器插入族**（出口 6）：`as_list_mut`/`as_dict_mut` 的 push/insert 调用面
   （`list.rs`/`dict.rs`）在插入前判别元素——**或在 `Vec<Value>::push` 前的
   唯一收口**：容器写全部过 `heap_make_mut` 后的 `list_mut()/dict_mut()`，
   可做 `push_promoted(&mut Vec<Value>, v)` 咽喉函数统一收编。
4. **键收编族**（出口 9①）：`vararena.rs::key_from_string`/`land_element_kv`
   的 adopt 臂——`SlotKey::Boxed` 收编前判别位，区态回退拷贝形
   （`SlotKey::Small` 装不下时 `Value::from_str(key_bytes)`）。
5. **park/跨引擎族**（出口 8/13/14）：`coro_suspend_park` 对帧链批量
   `promote_frame(&mut CallFrame)`（slots/upvars/level0/results 四面遍历）；
   `jit_frame_param_values`/`vm_bridge::invoke_command`/跨 interp 入参同形。
6. **level0 帧（出口 9③）**：帧池驻留跨区——`call.rs:461`
   `frame.level0.extend(cur.iter().cloned())` 前对 cur 判别提升。

### 4.2 提升成本模型（何时值得提升 vs 直接堆上）

| 值形态 | 区内成本 | 提升成本 | 判定 |
|---|---|---|---|
| imm i63 / 缓存单例 / unset | 0 | 0（无堆引用） | **穿透**（位测免） |
| ≤16B 串（内联箱） | 0（**箱恒堆**——内联字节压根不进区） | 不适用 | **构造期直落堆箱**（`VPtr::new` 路径不变） |
| >16B 新鲜字节缓冲（concat/format/subst 结果） | 区 bump + memcpy | 1 次 `HeapStrBuf` 分配 + memcpy（今日方案本就这笔——**提升 = 结果按今日方式落堆**） | **可接受**；二阶段优化：漏斗可向「结果构造」下发 escape 标记免二次拷贝（§7 开放问题 4） |
| P3 视图（STR_TAG_VIEW） | 不适用——**父 Frozen 恒堆、视图箱恒堆**（§5.2） | 0（父 rc inc） | **天然穿透**（P3 的最大合流红利） |
| list/dict（Vec/DictMap 载荷） | 首期不进区 | 深拷 O(n)（若曾进区——**首期构造即堆，规避**） | **构造期直落堆**（宽区案 §7-2 再议） |
| float/Big/Concat/Bytes/HostStr | 箱堆 + 载荷堆/Rc/池 | — | 不进区 |

判据一句话：**提升只对「区内新鲜字节缓冲」发生，且发生在既有的漏斗一处；
其余形态要么不进区（构造期已堆），要么零成本穿透。** 危险的反模式（设计明令
禁止）：区内共享（rc>1 的区载荷）——区内引用一律**免 rc 记账**（§5.4 不变式
I2），跨区才记账；因此「提升」必然伴随所有权移交，不存在提升后仍共享区内存
的形态。

### 4.3 错误路径的逃逸面（error_state.rs 勘定）

`error_state.rs`（455 行）字段全勘：

- **String 面（天然堆上，区无关）**：`err_info`/`err_data`/`err_during: Option<String>`、
  `ErrorStack{inner, pending_inner, calls: Vec<String>}`、`SavedLogState`、
  `err_pending_top: Option<(String, usize, Option<usize>)>`、`err_pending_chain`。
  错误消息在 raise 点即 `String`（`format!`/`value_report`/`tcl_quote` 装配族），
  **不需要任何提升**——errorInfo/errorCode 的字节级语义面不受区回收影响。
- **Value 面（需提升）**：
  1. `ErrorState.return_extra: Vec<(String, Value)>`（`return -options`/未知键
     合并剩余项，`set_return_extra`/`take_return_extra` 咽喉）——catch 渲染消费，
     跨 ≥1 个命令边界；咽喉收口两处，入口 `promote_if_region` 即可。
  2. `Error::ControlFlow { kind, value: Option<Value>, level, ret_code,
     error_info/error_code: Option<Box<str>> }`（`error.rs:93-110`；另有
     `Error::TailCall { args: Vec<String> }` 与 `Error::Suspend`——均 String/
     无载荷，天然堆上）——错误值沿传播链活到 catch/try 捕获点。捕获点 =
     `cmd_catch`/`catch_inlines`/`inline_catch_dispatch`（`mod.rs:1743`）与
     `try` 族：**在捕获点提升**（而非每个传播帧提升）——传播中的 Error 载荷
     在区内多活几轮无妨（区只在其**出生命令**的子区回卷时才收，而错误传播
     意味着该子区不会在 catch 之前回卷——**前提不变式**：错误在飞期间，
     出生命令的子区不回卷。核实：候选 A 的回卷发生在 `dispatch_values`
     返回处，Err 臂**不回卷**（`Result` 携带值继续上浮，子区随最外层含
     catch 的命令的返回才回卷）——故 catch 捕获点提升是正确且充分的单点。
     **开放问题 5 留勘**：`unwind_subs`（`vm_exec.rs:882`）/`truncate_regions`
     （字节码体区域，非内存区）的错误展开路径上是否有子区提前回卷点。
  3. `-errorcode`/`-errorinfo` 显式形：String/Rc\<str\>，天然堆上。

---

## 5. 与 P3 表示层共享的接口（最关键节）

**核心矛盾**：区域整区回收 = 无 tracing、无逐对象判活；P3 的共享形态
（Frozen 父缓冲 + 视图三元组 + key 收编 + Rc\<BigInt/ConcatRep\>）是**跨对象
共享**——共享者寿命超出区 ⇒ 区回收**不得**撕毁共享视图。

### 5.1 区自有 payload vs 堆 payload 的判别机制（三案评估）

| 方案 | 形态 | 成本 | 评估 |
|---|---|---|---|
| ① enum 判别（`Value` 包 `RegionRef`/`HeapRef` 外壳） | 类型级区分 | `Value` 8B 布局破坏（pub 面全改）、双引擎全改 | **否**——违背最小侵入，P3 布局断言全废 |
| ② 指针区间判别（payload 指针 ∈ [base,end)?） | 运行期区间表 | 每逃逸点 2 次比较 + 活跃区链查找（嵌套区栈） | 备选（debug assert 用）；嵌套区栈查找 O(深度)，且区栈需 thread_local 登记 |
| ③ **ownership 位（推荐）** | `ValueInner.tip280_flags` **空闲 bit5**（现用 bit0-2 TIP280、bit3 string-type、bit4 no-str-rep、bit6 path——**bit5/bit7 空闲**）：箱出生区载荷时置位 `REGION_PAYLOAD = 1<<5` | **1 字节测**，零查表；位随箱走（FREELIST 回收箱需在复用时清位——`VPtr::new` 复用臂 +1 行清位） | **推荐**；②作 `debug_assert` 交叉验证（位 1 ⇔ 指针在当前区栈内） |

**先决形（推荐的第一落地形，收窄 unsafe 面）**：**箱恒堆、载荷分档**——
`ValueInner`/FREELIST/VmPool/frame_pool/`Value` 8B 句柄**全部不动**；只有
**>16B 新鲜字节缓冲**（今日 `heap_str_alloc/alloc_pair` 的直配面）与 parser/
中间 String 换成**区档 bump**（`RegionStrBuf`：与 HeapStrBuf 同 24B 头，
无 realloc 需求——区缓冲不可变前提，append 面拒绝区缓冲）。
判别位语义精确为「**本箱 payload 指向 mem_epoch 区内存**」。
收益/风险比：P3 实测可吸收面（§1.4）的 ~70% 由串中间量与新鲜缓冲构成；
list/dict/箱层维持现状（其分配面 FREELIST/Vec 已有缓解，宽区案留二期）。

### 5.2 P3 offset+len 共享视图在区上的表达

判据：**共享视图不得拥有区内存**（否则回收 = UAF）。逐形态裁定：

1. **FrozenStrBuf（父缓冲）**：**恒堆**。P3 的冻结只原地前提（cap==len
   reinterpret）**必须加守卫**：`freeze_str_for_view` 仅对堆缓冲原地转；
   源为区缓冲时（bit5=1）**先拷出**（1 次 HeapStrBuf 精确分配 + memcpy）
   再冻结——冻结是低频写面入口，冷成本可接受。父 rc（`frozen_rc_inc/dec`）
   由此天然只在堆对象间流转，与区回收解耦。
2. **视图箱（STR_TAG_VIEW 箱）**：**恒堆**（str_data 装 parent 指针+off+len，
   无区内存所有权——但箱若落区，区回卷跳过 drop 会漏 `frozen_rc_dec`）。
   实现形：`VPtr::new` 处对 VIEW 态箱走堆档（或区回卷时对区箱跑轻量 drop——
   二选一，推荐前者，理由见 6/R2）。视图值逃逸 = 父 rc inc + 句柄复制，
   **零字节拷贝零堆分配**——P3 落地后本方案最大合流红利。
3. **key 收编（SlotKey::Boxed）**：收编前判别位；区箱**不得收编**，回退
   `key_from(key_bytes)` 拷贝形（≤7B 内联零成本，长键 1 次 String——罕见径）。
4. **Rc\<BigInt\>/Rc\<ConcatRep\>/HostStr**：Rc 与宿主池自带独立计数，恒堆/
   池——构造器不走区档，天然合规（区回收不触它们：箱 drop 时才 dec）。

### 5.3 接口契约（分配 API 形 + 提升 API 形 + 回收 API 形，供实现批直接落地）

```rust
// ── 分配 API 形（value.rs 内部，pub 面零变化）─────────────────
/// 当前 mem_epoch 区 bump 分配（区栈顶；None = 区未启用/尺寸越限 → 调用方
/// 回退堆档。**分配失败必须回退，不得 panic**——区是优化不是正确性依赖）。
fn region_alloc_bytes(len: usize) -> Option<NonNull<u8>>;
/// 区档串缓冲构造（>16B 新鲜字节；≤16B 恒走堆箱内联，不进本入口）。
fn region_str_buf(bytes: &[u8]) -> *mut RegionStrBuf;   // 头置 REGION 位由调用方在箱上置
/// 判别：本箱载荷是否区内存（tip280 bit5）。
fn is_region_payload(&self) -> bool;                     // 1 字节测
/// 区栈（thread_local）：dispatch 漏斗推/弹。
fn mem_epoch_push() -> MemEpochGuard;   // RAII：Drop = 回卷（Err 传播臂不回卷，见 4.3）
fn mem_epoch_pop_and_rewind(guard: MemEpochGuard);

// ── 提升 API 形（幂等；咽喉收口见 §4.1）──────────────────────
/// 区载荷 → 堆克隆 + 清位（imm/内联/视图/堆形态零成本穿透）。
fn promote_if_region(&mut self);                         // 箱级，O(payload)
/// 值级（递归容器臂——首期 list/dict 不进区，本臂为宽区案预留）。
fn promote_into_heap(v: Value) -> Value;
/// 帧级批量（协程 park 用）：slots/upvars/level0/results 四面。
fn promote_frame(f: &mut CallFrame);

// ── 回收 API 形 ──────────────────────────────────────────────
/// 回卷：bump 指针回区底 + 区箱登记表清空。**前置不变式 I4**：
/// 此时已无活句柄指向本区载荷（漏斗 Err 臂不回卷保证），或句柄已按
/// drop 改形中和（bits=0，dismantle 先例）。
fn mem_epoch_rewind(region: *mut Region);

// ── clone/drop 改形（value.rs 两处 + VPtr 两处，各 +1 分支）──
impl Clone for Value:  位测 → 区箱免 rc bump（区内共享零记账）
impl Drop  for Value:  位测 → 区箱不跑 drop_in_place/不 recycle 箱体——
                       句柄置 bits=0 中和（载荷随区回卷消亡）
VPtr::new 复用臂:      清 REGION_PAYLOAD 位（异代复用防陈旧位）
```

### 5.4 不变式（实现批的验收锚）

- **I1 箱恒堆**：`ValueInner` 只出生在 FREELIST/Box；区只装字节缓冲与中间 String。
- **I2 区内免记账**：REGION 位箱 rc 恒读 1；跨区 clone 必过提升咽喉（位清）。
- **I3 视图/冻结恒堆**：`freeze_str_for_view` 区源先拷出；VIEW 箱不落区。
- **I4 回卷安全**：回卷点 = 漏斗 Ok 臂（结果已提升）或帧死清槽后；
  错误在飞期间出生子区不回卷（catch 捕获点提升，§4.3）。
- **I5 双引擎对称**：三个漏斗簇（§4.1.1）同形落地；`judge/sweep.sh` 0 分歧为硬门。
- **I6 单线程**：区栈 thread_local；`debug_assert_eq!(thread_id, region.owner)`。

---

## 6. 风险清单

- **R1 unsafe 面**：`RegionStrBuf` 别名/生命周期——与既有 `heap_str_*` 手工
  管理同基建（先例充分），但区缓冲**多一个「整体消亡」通道**：所有
  `&str` 借用必须短于回卷点。防线：借用只在命令体内（漏斗回卷点即借用
  作用域外沿）+ Miri（`test_delta32_miri_full_coverage` 扩区路径）+ ②区间
  交叉断言。**区内可变借用跨提升点**（promote 后旧借用悬挂）——提升只发生在
  咽喉（`&mut self`），借用冲突由借用检查器天然拦截。
- **R2 区箱地址复用与 tip280 旁表**：LINE_CL_MAP 按**箱地址**键（`value.rs:650`）。
  箱恒堆（I1）故地址不复用——**本风险被 I1 消解**；若二期走宽区（箱进区），
  此处是首个爆点（区回卷必须重放 drop 以清 cl_map_remove/池引计）。
- **R3 wasm 分配器联动（杠杆 4）**：wasm32 linear memory 不回缩——区回卷
  **复用**整块（指针重置，不还 OS），与 dlmalloc 免 free 记账正交友好；
  `FREELIST_CAP` wasm 2048 先例照抄区登记表上限。4GB 上限下峰值敏感：
  循环下峰值有界（候选 A 主卖点）+ 区块尺寸上限（越限回退堆档，§5.3）。
- **R4 bench 门禁（约束③ <5% 回归线）**：本方案验收线预期**大幅正向**
  （§1.4 可吸收面）；但提升漏斗对 imm 密集命令（`incr` 循环）是纯加位测
  （1 字节测/命令，~0.5% 量级风险）——bench 8 项逐项过 + micro 矩阵指令数
  漂移盯防（BASELINE 深水区节教训：热径任何增量挪 LLVM 内联预算）。
  perf-lint 基线（PERF001/002/004/006/012 期望注记）需随新代码滚动。
- **R5 协程 park 跨 epoch**：帧链整体移出 `interp.frames`，寿命任意长。
  首期裁定：**park = `promote_frame` 批量提升**（冷路径）；resume 回放帧
  重新按区内纪律运行。二期可议「park 区随帧迁出」（区所有权移交 Coroutine
  结构，resume 期满——复杂度高，非首期）。yieldto 的 `results` 同族。
- **R6 REPL/交互面**：顶层帧 0 不退——候选 A 下顶层每命令自成区，无积累
  面；`source`/`history` 等长命值走漏斗提升即堆。风险点：**REPL 单行
  超长输入**（区峰值 = 单命令装配量，仍 O(输入长)，有界）。交互延迟
  （无停顿是本方案的存在理由——回卷 = 指针重置 O(1)，无 stop-the-world）。
- **R7 常量池/单例污染**：const_pool 值、CACHED_* 单例、syms——构造期不走
  区档即合规；**新代码把区档串塞进池**是实现期最可能的静默错误——
  const_pool 构造点加 `debug_assert!(!is_region_payload)`。
- **R8 HostStr 池配平**：区箱若走「免 drop」通道（首期不会——箱恒堆）会漏
  `with_backing(release)`。I1 消解；宽区案重启时必查。

---

## 7. 开放问题（没把握，不臆断）

1. **错误展开路径的子区回卷点**：`unwind_subs`/`defer_flow_frame`
   （`vm_exec.rs:882,1115`）在错误展开时是否保证 4.3 前提（出生子区不回卷）
   ——需实现批以探针钉形（catch 内捕获跨 2 层替换词的错误值）验证。
2. **宽区案（list/dict 载荷进区）**：级联提升 O(n) 与容器共享语义（rc>1 的
   列表被区回收）——二期议题，需先有 list 密集负载的分配剖析定门槛。
3. **expr 编译形中间量归属**：Tier1 折叠（rtcl-parser compiler）产出的
   expr 子单元在字节码引擎的中间值是否需独立子区（现按命令区覆盖即可）——
   实现批以 expr 密集 micro bench 定。
4. **结果构造 escape 标记**（§4.2 二阶段优化）：漏斗向构造器下发
   「直接堆上」标记避免 >16B 结果二次拷贝——标记的传播面（concat_values/
   format/…每构造器 +1 参）值不值得，待一期落地后 heaptrack 定。
5. **`truncate_regions`（字节码体区域）与内存区栈的交互**：break/continue/
   错误回卷体内多命令——内存子区在体区域的 truncate 时点是否已随内层命令
   回卷完毕（预期是：是。需钉形验证）。
6. **区块来源与尺寸策略**：单一大块（Vec 复用）vs 每区独立小块；区登记表
   上限（wasm 2048 先例）与越限回退的抖动——实现批 bench 定参。
7. **`tcl::unsupported::representation` 面**：区态是否需要对齐 oracle 暴露
   （oracle 无对应概念——裁定预期：不暴露，rep 输出维持现状）。需钉形确认
   现有 rep 探针对区态值的输出不变。
8. **RC_IMMORTAL 无人置位**：缓存单例靠「永不最后释放」存活
   （`Value::empty()` rc 恒 ≥1 由常态持有兜住）；区方案的「免 drop」纪律若
   误伤单例会触发箱复用污染——实现批在 `VPtr::new` 清位纪律中加
   debug 断言（单例地址不进区登记表）。本批仅记录，不改（任务书外）。
9. **perf-lint 基线滚动**：新 unsafe/新热径分支的 PERF 检查注记口径——
   实现批与门禁维护者对齐后再动 baseline（本批只标注）。

---

## 附：普查计数汇总（报告口径）

- **分配点**：按类聚合 **9 类**（String bytes 载荷 / String 中间量 / 32B 箱 /
  Vec\<Value\> / IndexMap / Vec\<char\>+token String / Rc 族 / Vec\<u8\> /
  HeapStrBuf realloc），明细 19 项（§1.2 表 A1-G2）；实测对照 6 负载（P3 基线）。
- **epoch 边界**：3 候选评估（§3），**推荐候选 A（per-command-dispatch 子区栈）**，
  一段话结论见 §3.4。
- **逃逸提升点**：需提升出口 **7 类**、天然堆上 **7 类**（§2 计数）；
  写屏障咽喉族 6 族（§4.1）。
- **接口契约**：判别机制 3 案评估、推荐 ownership 位（tip280 bit5）+ 箱恒堆
  窄区首期形；分配/提升/回收 API 形 + 6 条不变式（§5.3/5.4）。
- **开放问题**：**9 条**（§7），全部「记录不臆断」，实现批逐条勘定。
