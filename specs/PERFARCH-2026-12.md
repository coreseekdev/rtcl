# 优化机会识别报告（perfarch 批，2026-12-01，基线 d14a70c）

> 分析型批产出：值表示模型现状 + 分配计数/ins 证据 + 按「收益×风险」排序的
> 7 项机会清单。测量口径：global allocator 计数包装（alloc/free 次数+字节）
> + perf stat ins 中位数同窗交错 + /usr/bin/time %M。

## 一、值表示模型现状（对照 Tcl_Obj）

Value = 8B 句柄：0=UNSET / 低位1=i63 立即整数（0 分配，[-2^62,2^62)）/
其余=VPtr→ValueInner 堆箱（~112B，死亡入 FREELIST 上限 8192）。

| 维度 | Tcl_Obj | rtcl | 差距 |
|---|---|---|---|
| 小整数 | 48B 堆对象 | 8B i63 立即数 | rtcl 优（expr100k 0 分配） |
| 堆箱体 | 48B | ~112B（InternalRep 内联 DictMap 56B/SeriesRep 48B 拖大） | **2.33× 膨胀** |
| 短串 ≤23B | 对象+串两次分配 | 一次 112B 箱（串内联）；但构造路径 v$i 额外 2 次临时 String | list160k_str 3.00 allocs/元素 |
| 数组键 | HashEntry 变长（键内联） | Slot.key Rc<str> 独立分配 + Slot 80B | array80k 3.00 allocs/元素、193.9B/元素 |
| imm 物化 | 只分配 bytes | 首次 as_str 单向升级 112B 箱 | 数字当键/插值即失零分配优势 |

## 二、分配/ins 实测（扣启动基线 13,891 allocs / 600KB）

| 负载 | 净 allocs | 均摊 | 净 peak | 均摊 | 特征 |
|---|---:|---:|---:|---:|---|
| expr100k | +166 | 0.002/次 | +76B | 0B | 立即数路径健康 |
| list160k_int | +145 | 0.001/元素 | +2.06MB | 12.9B | 仅 Vec 倍增 |
| list160k_str | +480k | 3.0/元素 | +20MB | 125.1B | ≤16B 临时串 2.0/elem |
| array80k | +240k | 3.0/元素 | +15.5MB | 193.9B | Rc<str> 键 1.0/elem |
| oo1000 | +100k | 100.4/对象 | +2.98MB | 2977B | realloc 11.1/对象 |
| dict10k_int 顶层 | **+50,065,195** | **5006/元素** | **+3.95GB** | O(N²) | 80k 超时 >30s |
| dict10k proc 内 | +50k | 5.0/元素 | 线性 | — | proc 内正常 |

hot ins（vs oracle）：read50k 0.74×✓ / infolocals 1.38×（9 allocs/call）/
ensloop 1.42×（18 allocs + 2 reallocs/call，malloc 系 11.1% CPU）/ fib26 1.03×。

wasm32 199B/元素构成：slots ~131B（其中元素 Var 死字段 20B）+ Rc<str> 键
24-32B + buckets/order 16-24B。

## 三、机会清单（收益×风险排序）

### 1.[P0-S→已落地] 顶层 dict set O(N²) COW 退化（缺陷级）【FIXED 2026-12-01】
> 实测终态：top10k allocs **50,079,219 → 44,220**（净 +50,065,186 → +30,187，3.02/元素，3.95GB → 1.11MB），ins **21.63B → 64.92M**（**333.2× 提速，0.484× oracle**）；top80k **>30s 超时 → 27.3ms**（净 +240,190 allocs = 3.00/元素线性，381.7M ins = **0.438× oracle**）；proc10k 净 allocs 4.03→3.03/元素（-1.0/元素）、ins 47.44M→47.06M（-0.80%，0.969× oracle）；t7 十案例 ins 最大漂移 +0.052%。
> 根因与修法：`with_var_slot_res` 顶层 unset 槽原将全局值 `.cloned()` 拉回 `ts.values[i]`，导致 `top_slots` 与 `var_arena.root` 双持同一 `VPtr`（`rc==2`）→ 每次 `as_dict_mut()` 触发整表 COW 克隆。现按值态分流：unset 槽遇堆箱直走 `global_cell` 就地修改唯一所有权格（槽维持 unset，flush 自动跳过、下次读回落拉新），立即数仍拉回槽保 t7 热径；非 unset 槽若与全局镜像共享同一堆箱则先释放全局冗余引用（rc 2→1）；`dict.rs:305/322` `Vec<&str>` 改 `SmallVec<[&str;4]>` 消单键临时 Vec。
with_dict_slot 未命中顶层槽位/top_slots 双持 Rc(rc==2) → 每迭代 parse_dict
+ dict_set_nested 整表重建。顶层 10k = 50M allocs/3.95GB、80k >30s；proc 内
线性 5.0 allocs/元素。修：优先就地借用 top_slots 唯一所有权槽（与 lappend
顶层快径对齐）+ SmallVec<[&str;4]> 替代 dict.rs:305 Vec<&str>。
收益：>300× 提速。风险低。文件：commands/dict.rs:281-331、vars.rs。

### 2.[P1-S→已落地（案 δ Delta-32）] ValueInner 瘦身（112B→32B，全箱 -71%）【FIXED 2026-12-01 a4b5910；Miri 实跑验证 2026-12-01】
> 案 δ（Delta-32）落地与 Miri 补课实跑：32B 双表示布局（`UnsafeCell<MaybeUninit<[u8; 16]>>` 三态内联/堆串 + 单分配 `HeapStrBuf` + `FREELIST` 回收 + 深 `dismantle`）此前离线期以 ASan+LSan 替代验证；现已解锁 `rustc 1.102.0-nightly (2be539647 2026-11-29)` + `miri 0.1.0`，补全覆盖测试 `test_delta32_miri_full_coverage` 并实跑 `cargo +nightly miri test -p rtcl-vm --lib value::`：
> - **Stacked Borrows（默认）**：**16 passed; 0 failed**（0 UB / 0 泄漏 / 0 未初始化读），覆盖 `UnsafeCell str_data` 三态转换与 `rc==2` 共享物化、`HeapStrBuf` alloc/realloc/COW clone/`into_key_rc`/dealloc、`FREELIST` 异构复用 + `FREELIST_CAP` 溢出直放 + 线程退出 `FreeList::drop`、深 `dismantle`（96 层混合 List/Ordered+Unordered Dict/HeapStrBuf/`RC_IMMORTAL`/共享子树 + `DROP_DEPTH==0`）。
> - **Tree Borrows + 符号对齐检查**（`-Zmiri-tree-borrows -Zmiri-symbolic-alignment-check -Zmiri-permissive-provenance`）：**16 passed; 0 failed**（0 UB / 0 泄漏 / 0 对齐违例）。
InternalRep::Dict/Series 改 Box 间接（最大臂降为 List 24B）；评估 StringRep
OnceCell 紧凑化确保 ≤64B cacheline。收益：list160k_str 20MB→~12MB、缓存
密度 1.7×、箱拷贝带宽减半。风险低（纯内部表示）。文件：value.rs:330-360、
610-698。

### 3.[P1-M] VarKey 整数键 + 轻量元素表（194B→~96-112B，-42~50%）
16B VarKey：Int(i64)/Inline([u8;14],u8)/Heap(Rc<str>)（与 Option<Rc<str>>
同宽）；整数下标直传 i64 免 format_int+Rc::from（写 3.0→0 allocs、读
4.0→0）；元素子表独立轻量 ElemTable（去 elements/traces/elem_count 死字段
20B）。注意 VarKey::Int(42) 与 "42" 哈希等价、"042"≠"42"。文件：
vararena.rs:286-430、vars.rs。

### 4.[P1-M→已落地] Ensemble 分派零分配（18 allocs+2 reallocs/call → 0）【FIXED 2026-12-01 perf2③；合并交汇缺口修复 2c68bd9】
> 实测终态：ensloop ins **0.632× oracle**（766.8M→369.2M）；perf2③×errframe
> 合并交汇缺口（trace 臂绕过 ens_step_dispatch 致改写专帧丢失）由 2c68bd9
> 修复（精确 -map 臂统一经 ens_step_dispatch 单入口，无 trace 热径零改动）。
> 主会话复核：16+7 钉形全 SAME、ensloop 0.632×/exists 0.834× 维持。
子命令目标缓存（subcmd→ResolvedTarget，cmd_epoch 失效）+ SmallVec<[Value;8]>
参数重写。文件：commands/namespace.rs、eval.rs。

### 5.[P2-S] info locals 快径（9 allocs/call → 1-2；1.38×→~1.0×）
编译帧静态局部名表 + slots 存活掩码直构 Vec<Value>（复用预建常量）；
无动态变量时跳过 tcl_order 临时哈希。文件：commands/info.rs、tclhash.rs。

### 6.[P2-S] 插值/下标免临时 String（list160k_str 3.0→1.0 allocs、read50k 读归零）
Concat/LoadArray/StoreArray 改栈上 SmallVec<[u8;23]> 拼接直构
Value::from_smallvec。文件：vm_exec.rs（Concat/LoadArray/StoreArray）、value.rs。

### 7.[P3-S/M] CallFrame 池容量 + OO 构造轻量化
fib26 46.5k×4 Vec 分配（池上限/复用未命中）；oo1000 100.4 allocs/对象
（惰性实例 ns/变量表可降至 <25）。文件：interp/mod.rs、commands/oo.rs。

## 四、推荐顺序

S 三连：#1 → #2 → #6（同 value.rs/dict 家族，高确定性）；
M：#3（打穿 199B/元素）→ #4；
热路径追平：#5 → #7。
