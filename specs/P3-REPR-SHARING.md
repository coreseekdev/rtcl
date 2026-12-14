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
