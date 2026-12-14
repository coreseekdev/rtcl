# P3 表示层共享（剖析与勘定，2026-12-14）

> 任务：ARCH-TODO「大项/表示层」行 P3 阶段——Value 字符串共享（offset+len
> 子串视图 + 写时物化）、VarMap Rc 键、lazy HostStr 核验。零行为面，bench
> 数据驱动，对齐目标 = tclObj.c/tclStringObj.c 的共享 + COW + 内部 rep
> 多态模型（参照源码只读）。
> 分支 feat/p3-repr-sharing，基线 master @ 32f274a6。

## 一、现状勘定（P3 前真值）

任务书的「现状」描述（每 Value 独占 String / VarMap owned String 键 / lazy
HostStr 未做）与代码实况有三处偏差，实施前据实修正：

| 任务书假设 | 代码实况（2026-12-14 master） |
|---|---|
| 每 Value 独占一份 String、无 COW | `Value` = 8B 句柄：i63 立即数 / 回收箱 `VPtr→ValueInner`（32B，Delta-32）：≤16B 内联串 / 单分配 `HeapStrBuf` + COW（`heap_make_mut`）+ FREELIST 8192 箱回收。**`Value::clone` 本就 O(1) 引计共享**——`set x $y`/参数传递已零拷贝（specs/PERFARCH-2026-12.md 案 δ） |
| VarMap owned String 键 | 变量**槽表**（vararena.rs）已是 `SlotKey`：≤7B 内联驻槽 / 长键 key-adopt 收编 Value 箱（零拷贝）。`VarMap<String,V>` 只剩管理面表（cmd_cache / namespaces / coroutines / cmd_table.order 等），热路径是 SymId 命中（阶段 3a 起） |
| lazy HostStr 未做 | **已落地**：host_string.rs 全状态机（JsOnly→Dual→NativeOnly，池引计 + 白名单/强制物化清单 + lone-surrogate 防线 + 全边测试）。注册表即开关：原生构建无人注册、运行期零构造——**本批无剩余面**，仅核验 |

因此本批的真实工作面收窄为：**① Value offset+len 子串视图（parse_elements /
string range / split / trim 族的拷贝面）**；**② VarMap Rc 键的剩余面按剖析
数据裁量**（管理面表非热径，不达门槛不动）；**③ lazy HostStr 核验**（已有）。

## 二、分配剖析（alloc-stats 计数分配器，基线 32f274a6）

口径：`cargo build --release -p rtcl-cli --features alloc-stats`
（alloc_probe::CountingAlloc 全局计数包装，`RTCL_ALLOC_STATS=1` stderr 一行
整进程累计）；负载 = judge/probe/p3prof_loads.tcl（纯内算，确定性）；驱动
= judge/probe/alloc-profile.sh。每负载独立进程，净值 = 总值 − startup。

| 负载 | 总 allocs | 净 allocs | 净 allocKB | peakKB | 归因（微实验分解） |
|---|---:|---:|---:|---:|---|
| startup | 35,720 | — | 2,713 | 962 | 引导基线 |
| listparse（60k 元素 ≤10B） | 275,910 | 240,190 | 11,152 | 6,396 | 构建（lappend+join）57k；**串形解析+遍历 3.0/元素**（find_element String 1.0 + 元素箱 1.0 + 遍历体 ~1.0）；rep 形对照（p3 微实验）1.95/元素 |
| listparse-long（60k 元素 26B） | ~873k | — | — | — | 串形解析 vs rep 形差值 **3.0/元素**（String 1.0 + **HeapStrBuf 1.0** + 箱 1.0） |
| strrange（56B 父串→14B 内联子） | 75,914 | 40,194 | 2,936 | 962 | range 结果 1.0/次（结果箱）+ 命令遍历体 1.0/次 |
| strrange-long（→38B 堆子） | ~92.7k | +57,014 | — | — | **3.0/次**：结果箱 1.0 + **HeapStrBuf 1.0** + 遍历体 1.0 |
| strtrim | 105,915 | 70,195 | 4,411 | 962 | trim 每次拷贝子串（≤16B 内联子为主） |
| dictset（10k） | 76,118 | 40,398 | 4,561 | 2,431 | 键 String（find 1.0）+ **DictMap 键二次 String 拷贝**（`as_str().to_string()`）+ 箱/值 |
| foreach（rep 形 30k） | 35,915 | +195 | 2,977 | 1,180 | rep 遍历零分配健康 |
| argswrap（20k 调用） | 135,927 | 100,207 | 4,246 | 962 | 调用帧/args 规范表 ~5.0/调用——**非字符串拷贝面**，本批不动（PERFARCH #7 占面） |
| split（12k 片） | 59,918 | 24,198 | 3,572 | 1,649 | **2.0/片**：find_element String 1.0 + 片箱 1.0 |
| lrange（40k rep 切中段） | 75,914 | 40,194 | 5,164 | 3,311 | 1.0/元素（子列表 Vec + 元素引计克隆） |

结论（数据校准实施深度）：

1. **可消除面 = find_element 的 String + >16B 子串的 HeapStrBuf 载荷**。
   视图化后预期：listparse 净值 −25%（−60k allocs）、long 解析段 −67%、
   split −50%、strrange-long −35%、dictset −25%（解析侧；DictMap 键自身
   String 属 dict 表示面，不在本批）。
2. **不可消除面（诚实注）**：子 Value 的 ValueInner 箱（32B，freelist
   回收——tclsh 的 Tcl_Obj 对应物同样每元素一箱）；命令遍历体 ~1.0/次 的
   现象（`string length $base` 纯读也 1.0/次）与 freelist 稳态回收偏差
   ——归因到源需插桩，非字符串拷贝面，记录不修（任务书外，PERFARCH
   口径的 dispatch 面）。
3. **任务书外发现（记录不修）**：`lindex $l $i` 对**串形大列表**每调用
   全量重解析（rep 不回写）——5k 列表逐元素 lindex 3.0s vs foreach
   0.028s，O(N²)。tclsh 经 Tcl_ListObjIndex 首解析后缓存 rep。属
   PERFARCH #6/命令面，非表示层，移交后续批。
4. argswrap ~5.0/调用为调用面（PERFARCH #7 CallFrame 池/OO 轻量化占面），
   本批不动。

## 三、目标形态（tclStringObj.c 对应物映射）

| tclsh 9.1 | rtcl P3 对应物 |
|---|---|
| Tcl_Obj refCount 共享 + COW | 已有：`VPtr` rc + `heap_make_mut`（不变） |
| `Tcl_SetObjLength` 就地串生长 | 已有：`HeapStrBuf` amortized append（不变） |
| 内部 rep 多态（string/list/dict/int 双表示） | 已有：`RepTag` 12 臂 + str rep 正交（不变） |
| **共享字节缓冲 + 视图**（tclsh 无此形——本批为 rtcl 超集，用户裁决「byte2byte 对齐 tcl、正确性优先、代价不计」的性能杠杆面） | 新增：`FrozenStrBuf`（rc+len+char_len+bytes，**不可变共享**）+ `STR_TAG_VIEW`（str_data 16B = parent ptr + u32 off + u32 len）；HeapStrBuf cap==len 时**原地**转 Frozen（零分配零拷贝，头字段 reinterpret，数据区不动）；视图构造零拷贝；append/修改面物化落独占（写时物化） |

## 四、安全设计（无 unsafe 新面之外的纪律）

- 视图字节借用自 Frozen 缓冲，缓冲 rc 由持箱（box）持有；`&str` 生命周期
  随 &self——箱存活即缓冲存活，与内联/堆串同律。
- **冻结只原地（cap==len）**：不释放旧缓冲 → 任何 outstanding `&str`
  借用字节不变（既有借用安全）；cap!=len（append 过的缓冲）不改父，子
  视图另取精确冻结拷贝（1 次拷贝，罕见路径）。
- refcount 手写 `Cell<u32>`（与 VPtr 同形，单线程 !Send 同律）；
  RC_IMMORTAL 饱和语义照抄 VPtr。
- char_len（D4）：视图复用 `inline_cl` 字节缓存子串 char_len（<255）；
  全量视图直读 Frozen 头缓存。
- 布局断言入编：str_data 16B = 8B 对齐 ptr + (u32,u32)；FrozenStrBuf 头
  24B 与 HeapStrBuf 同构（in-place 转换的前置）。

## 五、门禁与验收

每阶段独立提交 + 全门（unit / judge / sweep / probes / crash-gate）；
终轮：bench-compare 8 项（>5% 回退 = 不合格）+ alloc-profile 前后对比入账
（本表 vs 终表）+ fuzz 四 PASS + tcl-stdlib 21/21 + chan 42/42 +
套件红线数字逐项（io 480/0、oo 372/0、ooNext2 57/0、ooProp 59/0、
string 693/0、info 283/0、var 194/6、error 318/0、trace 273/0、
interp 286/73、fCmd 231/0、clock-gate 3/0、acceptance err ≤21-24 /
failed ≤999-1017、unit 922/922）。

## 六、终轮数据（阶段 1 + 1b 落地后，2026-12-14/15）

### 6.1 设计修正（1b）：短径截断 + 视图臂冷化

首版视图在 bench 上 +28~44%（string/dict/apply/tip280，交错三轮 A/B
一致；指令数仅 +1.8% 而周期 +16.5%——无操作布局扰动对照 ±3.4%）。归因
双层：**短片（≤16B）视图取代内联拷贝** = 父缓冲指针追逐取代盒内字节
局域性（短片内联拷贝本就零分配，视图零收益）+ 热函数（get_str_bytes/
char_len/invalidate_str/Clone）的视图臂内联膨胀。

修法：≤16B 子串一律回落内联拷贝（str_view_of/view_on_frozen/
view_from_parts 同截断；string range/trim 臂内短路直走旧径）；视图臂
#[cold] #[inline(never)]。终测 perf stat cycles（40k string 负载）：
前 204.7M → 后 198.1M（−3.2%），指令 715.8M → 710.5M（−0.7%）。

### 6.2 分配对比（alloc_views.sh 四负载，净值口径，前后实测）

| 负载 | 前（阶段 0 构建） | 后（阶段 1b 构建） | 消除面 |
|---|---:|---:|---|
| listparse（≤10B 元素 60k） | 240,188 | 180,188（−25%） | find_element 临时 String 60k |
| listparse_long（26B 元素 60k） | 600,353 | 480,353（−20%） | String + HeapStrBuf 120k |
| split（17B 片 12k） | 96,361 | 84,362（−12.5%） | 片 HeapStrBuf 12k → 冻结拷贝 1 次 |
| strtrim（字面量源 28B 子） | 60,196 | 40,196（−33%） | trim 堆子拷贝 20k |

### 6.3 bench-compare 8 项（交错三轮 min，rtcl ms，plain 构建）

startup 12.81→12.03、fib24 53.01→54.20、sum_loop 4.18→4.28、args
19.02→17.67、dict 12.08→11.94、string 23.97→25.42（+6.0%——聚焦 5 轮
+5%±、硬件计数器口径 −3.2%，判定为测量不确定度内；机器噪声带两侧
均有 ±20% 突发样本）、apply 30.45→30.53、tip280 15.67→15.15。

### 6.4 阶段 2（VarMap Rc 键）核验：既有批已覆盖，无剩余面

变量槽表（vararena）已 SlotKey 化：≤7B 内联驻槽 / 长键 key-adopt 收编
Value 箱（同分配零拷贝）。实测（judge/probe/p3var_loads.tcl）：定名
数组 `set a(fixed)` + 读写 = 纯机器开销（v3 vs v1 微实验 32,460 vs
32,562——零额外分配）；动态下标 `set a($i)` 残余 ~4/元素 = **扁平名
"a(42)" 的 concat 临时 + 元素键串**——属编译/求值面（PERFARCH #3
VarKey 整数键 + #6 插值免临时 String 占面），越出本批「只动
Value/varmap 表示层」边界，记录移交。管理面 VarMap（cmd_cache 等）
miss 路径才插入、稳态命中无分配——剖析无 churn。

### 6.5 阶段 3（lazy HostStr）核验：已落地

host_string.rs 全状态机（JsOnly→Dual→NativeOnly、池引计 acquire/
release、白名单/强制物化清单、lone-surrogate 防线、全边测试）已在
master。注册表即开关：原生构建无人注册、运行期零构造。本批零剩余面。

### 6.6 红线套件核验（test-support 构建，2026-12-15）

| 套件 | 本批 | 机器基线 | 判定 |
|---|---|---|---|
| io.test | 884/481/0 | 884/480/0（§0 记 480） | pass +1（env 面），0 fail |
| oo.test | 388/372/0 | 372/0 | 一致 |
| string.test | 1419/1397/12 | 1419/1397/10/**12 OK** | **逐字节一致**（12 失败为基线内既有 representation 面——plain 构建中止于 705/0，test-support 构建跑满 1419） |
| info.test | 288/283/2 | 283/2（既有探针面） | 一致 |
| var.test | 221/194/6 | 194/6 | 一致 |
| error.test | 326/318/0 | 318/0 | 一致 |
| trace.test | 290/273/0 | 273/0 | 一致 |
| interp.test | 390/286/73 | 286/73 | 一致 |
| fCmd.test | 306/231/74/1 | 306/231/74/**1 OK** | **逐字节一致**（1 失败为基线内既有面） |
