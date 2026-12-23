//! VarArena — D1 变量表重写（specs/ARCH-DESIGN-20261126.md D1）的基础
//! 设施：generation-guarded 句柄 arena + 有序 Var 表。
//!
//! 目标形状（D1 节）：三类表——全局表（每命名空间一张）、帧变量表、
//! 数组元素表——都是真实哈希容器（桶链 + 插入序向量，顺序天然，删除
//! 留洞标记）；表项 = [`Var`]；「解析一次返回句柄」——[`VarRef`] =
//! 表 + 槽 + 代数，之后的读/写/存在/删除/数组/trace 全部对句柄操作。
//!
//! 本文件是纯数据结构层（不依赖 [`super::Interp`]）：
//!
//! - **generation guard**：槽删除只置洞 + 代数 +1，槽地址永不搬移——
//!   `&Var` 指针在表生命期内稳定；空洞槽位可复用（新条目继承递增后
//!   的代数，旧句柄代数不符 → [`VarTable::get_ref`] 返回 None，ABA
//!   防护）。
//! - **有序性**：插入序向量记录槽下标序列，删除置洞标记、枚举跳洞；
//!   「删除后重建的键取新位、纯覆盖保持原位」——与既有平表 + 插入日
//!   志重放（`var_order` + `tclhash::tcl_order`）的顺序语义逐字节一致
//!   （D1 步骤 1 的对拍由 `vars.rs` 的读路径在 debug 下断言）。
//! 表实例身份：每张 [`VarTable`] 携带自己的 [`TableId`]——0 号根表
//! （`::`，平键域与现 `globals` 同域）为 [`TableId::Global`]；步骤 2
//! 的帧表驻 [`super::CallFrame`]（池化归还时 [`VarTable::reset`] 清空
//! + 代数递增；协程排水随帧整体进出 record），实例携带
//! [`TableId::Frame`]（帧栈下标，推栈时刷新）——句柄的读/写对帧表经
//! 帧自身（arena 不持有帧表；[`VarArena::get`] 的 Frame 臂保持 None
//! 占位）。

use super::varmap::VarHasher;
use crate::interp::varmap::FxHashedSet as HistSet;
use std::hash::Hasher as _;
use std::string::String;
use std::vec::Vec;

use crate::value::Value;

use core::cell::Cell;

macro_rules! expr_fns {
    ($( $(#[$meta:meta])* $vis:vis fn $name:ident($($params:tt)*) $(-> $ret:ty)? { $($body:tt)* } )*) => {$(
        $(#[$meta])* $vis fn $name($($params)*) $(-> $ret)? { $($body)* }
    )*};
}

/// 空槽/空桶/序洞哨兵（`u32::MAX`）。
const NO_SLOT: u32 = u32::MAX;

/// 基槽提示的组相联路数（2 路覆盖常见的「两个数组交替访问」形）。
const BASE_HINT_WAYS: usize = 2;
const NO_HINT: (u32, u32) = (NO_SLOT, 0);

/// 槽键形态（key-adopt 批 + 短键内联）：标准构建是短键内联 / 长键收编
/// 的混合形。
///
/// - [`SlotKey::Small`]：≤7B 键的字节**内联驻槽**——不产 Value 箱、无
///   指针追逐（键字节与 gen/hash/next 同处槽内存，探测命中免一次 32B
///   箱的 cache miss）。`&str` 落地径（`set a($i)` 等脚本热径）走此形。
/// - [`SlotKey::Boxed`]：长键或 key-adopt 径（`land_element_kv` 收编
///   既有 `Value`）与传入 Value **共享同一箱**（same_allocation——objv
///   零拷贝）。
#[derive(Clone, Debug)]
pub enum SlotKey {
    /// ≤[`INLINE_KEY_MAX`] 字节的键，字节内联。
    Small { len: u8, buf: [u8; INLINE_KEY_MAX] },
    /// 长键 / adopt 径：与 `Value` 共享箱体。
    Boxed(Value),
}
/// 内联键最大字节数（7 字节：索引串、短变量名；长键走 `Boxed`）。
const INLINE_KEY_MAX: usize = 7;

impl SlotKey {}

/// 槽键的字节读（探测/枚举共用）。内联键直接从槽内存切片（源为 `&str`
/// 字节，UTF-8 有效性由构造不变式保证）；箱键走 `as_materialized_str`。
#[inline(always)]
pub fn key_bytes(k: &SlotKey) -> &str {
    match k {
        // `Small` 只在 `key_from*` 里由 `&str`/`String` 的字节复制而来，
        // 始终是合法 UTF-8；安全校验替代 unchecked。
        SlotKey::Small { len, buf } => core::str::from_utf8(&buf[..*len as usize]).unwrap_or(""),
        SlotKey::Boxed(v) => v.as_materialized_str(),
    }
}

// ---------------------------------------------------------------------------
// 句柄
// ---------------------------------------------------------------------------

/// 表身份（D1：三类表）。`Global(0)` = arena 根表；`Frame(i)` = 帧表
/// （步骤 2：表实例驻 [`super::CallFrame`]，i = 帧栈下标）；`Array`
/// = 数组元素表（步骤 3：宿主基 Var 的子表，按宿主 [`VarRef`] 寻址
/// ——宿主在全局/帧表里，子表实例驻宿主 [`Var::elements`]）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TableId {
    /// 全局（命名空间）表：[`VarArena::tables`] 的下标。
    Global(u32),
    /// 帧变量表（步骤 2 迁移；表实例驻帧，句柄经帧侧访问）。
    Frame(u32),
    /// 数组元素表（步骤 3）——基变量的句柄（寻址经宿主 Var 的
    /// `elements` 子表；生命周期随宿主：宿主摘除/帧池重置即回收）。
    Array(Box<VarRef>),
}

impl TableId {}

/// 「解析一次」返回的句柄：表 + 槽 + 代数。槽删除后代数递增，持旧
/// 句柄的读取一律 miss（返回 None）——指针稳定与 ABA 防护并存。
/// （步骤 3 起 `Array` 身份的句柄寻址宿主 Var 的子表。）
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct VarRef {
    pub table: TableId,
    pub slot: u32,
    pub gen: u32,
}

// ---------------------------------------------------------------------------
// Var
// ---------------------------------------------------------------------------

/// Var 形态位（D1：ARRAY / UNDEFINED / LINKED）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VarFlags(u8);

impl VarFlags {
    /// 数组容器。全局平键域的数组基标记（镜像 `array_globals`）；
    /// 帧域随步骤 2 迁入（帧表的数组基同位——帧 `array_locals` 的
    /// debug 镜像；帧元素计数仍归帧 `elem_counts`，步骤 3 并入）。
    pub const ARRAY: Self = Self(1 << 0);
    /// 无值条目（phantom：trace/`global`/`upvar #0` 链接占位——镜像
    /// `phantom_globals`）。与「有值」独立：链接目标先 phantom 后
    /// `set` 的重叠态下两位同置（对拍逐位镜像，vars.rs 双写层维护）。
    pub const UNDEFINED: Self = Self(1 << 1);
}

/// 变量 trace 集（D1 步骤 4，specs/ARCH-DESIGN-20261126.md D1）：
/// `trace add variable` 的挂靠点 = Var 上的直接字段（[`Var::traces`]，
/// `Option<Box<TraceSet>>`——只有被追踪的 Var 付堆侧成本）。两个族：
///
/// - **整变量族**（`var`）：`trace add variable <name>`（标量/数组基
///   同域）——注册序存放，触发时组内 latest-first。
/// - **元素族**（`elem`）：`trace add variable <base>(<idx>)`——挂
///   **宿主（数组基）Var**，元素名 → 该元素名下的 trace（注册序）。
///   挂宿主而非元素 Var 是生命周期语义：元素摘除（unset/整数组扫除）
///   后 trace 仍在（再 set 仍触发——基线钉形）、phantom 元素（trace
///   注册在从未落值的元素上，子表无条目）同域存放——与旧
///   `elem_traces`（stamp 键 → 元素名 → traces）的触发生命周期逐字
///   同，键字符串退役。
///
/// 本结构只承载数据；收集/触发的语义层在 `vars.rs`（fire 核心）。
#[derive(Debug, Clone, Default)]
pub struct TraceSet {
    /// 整变量族（注册序）。
    pub var: Vec<super::VarTrace>,
    /// 整变量族「键在册」位：首次整变量注册置位，此后**不随记录摘除
    /// 复位**（旧 var_traces 字符串键的 lingering 语义——摘净后
    /// upvar-8.7 的 contains_key 判定仍拦，基线钉形 probe8c）；宿主
    /// 整体消亡（快照 take）随之消失。元素族注册不置位（upvar-8.7
    /// 只看整变量族——元素 trace 走 exists 检查，oracle upvar_levels
    /// u24 钉形）。
    pub var_linger: bool,
    /// 元素族：元素名（`Interp::syms` 4 字节 `SymId`）→ 该元素名下的 trace（注册序）。
    pub elem: Vec<(perf_guard::SymId, Vec<super::VarTrace>)>,
}

impl TraceSet {
    /// 元素族摘除指定元素的第一条精确匹配；vec 摘空后条目一并退场。
    /// 返回是否摘到。
    pub fn remove_first_elem(
        &mut self,
        elem: perf_guard::SymId,
        ops: &[String],
        script: &str,
    ) -> bool {
        let Some(pos) = self.elem.iter().position(|(k, _)| *k == elem) else {
            return false;
        };
        let v = &mut self.elem[pos].1;
        let Some(i) = v.iter().position(|t| t.ops == ops && t.script == script) else {
            return false;
        };
        v.remove(i);
        if v.is_empty() {
            self.elem.remove(pos);
        }
        true
    }

    /// 触发收集（`op` 下的脚本快照）：（整变量组, 元素组）——各按注册
    /// （最旧在前）序产出；触发序（latest-first、整组先于元素组 A1E1）
    /// 由 vars.rs 的火循环统一施加。
    pub fn firing_scripts(
        &self,
        elem: Option<perf_guard::SymId>,
        op: &str,
    ) -> (Vec<String>, Vec<String>) {
        let scripts = |trs: &[super::VarTrace]| -> Vec<String> {
            trs.iter()
                .filter(|t| t.ops.iter().any(|o| o == op))
                .map(|t| t.script.clone())
                .collect()
        };
        let whole = scripts(&self.var);
        let elems = elem
            .and_then(|e| self.elem_vec(e))
            .map(scripts)
            .unwrap_or_default();
        (whole, elems)
    }
}

/// 链接目标（C1 链接 Var 化，2026-12-06）：别名 Var 指向的目标平键。
/// rtcl 的全局域是单一平键表（canonical 键，无 `::` 前缀），oracle 的
/// `Var.linkPtr` 指针在这里落地为「目标键的 SymId」——链随读写在解析
/// 层逐跳跟随（[`VarTable::link_of`]），安装点已随链解析至末链（无环
/// 构造；解析层另设跳数上限作安全网）。
#[derive(Debug, Clone)]
pub enum LinkTarget {
    /// 全局平键域内的目标（interned——`Interp::syms`）。
    Flat(perf_guard::SymId),
}

/// 表项（D1 目标形状）：值 + 形态位 + 存活元素数 + 元素子表 +
/// trace/链接占位。
#[derive(Debug, Clone)]
pub struct Var {
    /// 值。无值条目为 [`Value::unset`] 哨兵——「有值 ⟺ 旧路径
    /// `globals` 含键」独立于 [`VarFlags::UNDEFINED`]（后者只镜像
    /// phantom 成员位）。
    pub value: Value,
    pub flags: VarFlags,
    /// ARRAY 时：存活元素数（T7 `elem_counts` 的 Var 内化——全局域步
    /// 骤 1、帧域步骤 3 并入；镜像 `elem_counts` 退 debug 对拍域）。
    pub elem_count: u32,
    /// ARRAY 时：本数组的元素表（步骤 3——D1 的第三类表，按宿主
    /// [`VarRef`] 寻址：子表实例携带 `TableId::Array(宿主句柄)` 身份，
    /// 句柄读写经 [`VarArena::get`] 的 Array 臂或宿主所在表的
    /// [`VarTable::get_ref`]。生命周期随宿主 Var：数组 unset（宿主摘
    /// 除）、帧池重置（[`VarTable::reset`] 清槽）、 ARRAY 位撤销时
    /// 整表回收）。不变式：`is_array() ⟺ elements.is_some()`——
    /// [`VarTable`] 的写槽路径统一维护（见 `sync_elements`）。
    pub elements: Option<Box<VarTable>>,
    /// 变量/元素 trace 集（D1 步骤 4 挂载——`Box` 嵌套保持 `Var` 的
    /// 尺寸增量为一个指针宽：只有被追踪的 Var 付堆侧 TraceSet 成本）。
    pub traces: Option<Box<TraceSet>>,
    /// 链接目标（C1 链接 Var 化——`upvar`/`variable` 在 eval 级装的
    /// 别名 = 本表条目上的链接记录；oracle 的 `Var.linkPtr`。帧域链接
    /// 不走这里（帧的 `CallFrame.upvars`）。
    pub link: Option<LinkTarget>,
}

impl Var {}

// ---------------------------------------------------------------------------
// 槽
// ---------------------------------------------------------------------------

/// arena 槽：删除只置洞 + 代数 +1——槽地址永不搬移，`&Var` 指针稳定；
/// 空洞槽位可复用（代数防护旧句柄）。
#[derive(Debug, Clone)]
struct Slot {
    /// 代数：分配时从 0 起；每次 remove +1。句柄命中要求
    /// `ref.gen == gen`；复用槽的新条目继承递增后的代数。
    gen: u32,
    /// 键（`None` = 洞）。key-adopt 批：[`SlotKey`] 型——标准构建为
    /// Value 型键槽（键 Value 句柄收编，短键字节内联于回收箱）。
    key: Option<SlotKey>,
    /// 表项（`None` = 洞；与 `key` 同步生死）。
    var: Option<Var>,
    /// 桶链 next（槽下标；[`NO_SLOT`] = 链尾）。
    next: u32,
    /// 插入序向量中的位置（删除时置洞标记用）。
    order_pos: u32,
    /// 键的**全宽**哈希（`hash_of` 的 finish 原值，桶号 = hash 掩低位）。
    /// 入槽时算一次存档；倍增重挂/摘链免重哈希（大表构造面 rehash_to
    /// 的逐键 Fx 重算退役——exists-80k 剖析 ~4.9% cycles）。
    hash: u64,
}

// ---------------------------------------------------------------------------
// VarTable
// ---------------------------------------------------------------------------

/// 一张有序 Var 表：generation-guarded 槽 arena + 桶链键索引 + 插入序
/// 向量。D1 的三类表（全局/帧/数组元素）共用此形状。
///
/// 顺序语义：插入序向量 + 跳洞枚举 = 「每个活键恰一次，在它最后一次
/// 创建的位置」——与 `var_order` 日志的 liveness 过滤 + 保留末次出现
/// （`global_var_order`/`compact_order` 的既有语义）一致，经
/// `tclhash::tcl_order` 重放即 tclsh 的表枚举序。
#[derive(Debug, Clone)]
pub struct VarTable {
    /// 表身份（句柄产出与句柄读的归属校验）。根表 = Global(0)；帧表
    /// = Frame(帧栈下标，推栈时刷新——池化帧可换深度复用）。
    owner: TableId,
    /// 槽 arena（只增；删除置洞，空洞槽位入 free 复用）。
    slots: Vec<Slot>,
    /// 桶链头（槽下标；[`NO_SLOT`] = 空桶）。
    buckets: Vec<u32>,
    /// 插入序：槽下标序列；删除置 [`NO_SLOT`] 洞标记，枚举跳洞。
    order: Vec<u32>,
    /// 活条目数。
    live: usize,
    /// 空洞槽复用队列。
    free: Vec<u32>,
    /// **元素表专属**：曾经插入过的键（下标）序——`array statistics`
    /// 的桶轨迹重放（tclsh 的元素表保留其长成的桶）。语义 = 「自
    /// （重）建以来插入过的每个键恰一次，在它最后一次创建的位置」，
    /// 与共享插入日志的历史面（旧 `array_elements(live_only=false)`
    /// 的重放域）同形；压缩按标准触发形（`len > 2*live + 64`）保留
    /// 末次出现、活性过滤（删除键落档——桶数由此回落，与旧共享日志
    /// 压缩后的统计面同形）。非元素表恒空。
    /// 历史键（元素表专属；[`SlotKey`] 型——与槽键共享句柄，入档仅引计
    /// 克隆，零新增分配）。
    history: Vec<SlotKey>,
    /// ARRAY 标记条目数（`!array_globals.is_empty()` 守卫的 O(1) 等价）。
    arrays: u32,
    /// 带链接条目数（C1 链接 Var 化——快径守卫「本表无链接」的 O(1)
    /// 探测 + 枚举/清扫的扫描界；与 `arrays` 同款的记账位）。
    links: u32,
    /// 数组基快索引：基键 → 槽下标。**访问路径，非平行存储**——ARRAY
    /// 位与元素计数只存在 Var 上，本索引只把它们做成 O(1) 小表探测
    /// （旧 `array_globals`/`elem_counts` 是 1-2 条目的微小集合，探测
    /// 近乎免费；元素平键与基键同表期间（步骤 3 拆元素表前），对 8 万
    /// 元素大表探测基键是 T7 快径的成本回退——本索引保持旧成本形）。
    /// 维护点：mark/unmark/remove（位变化即同步）。
    arr_index: super::varmap::VarMap<u32>,
    /// 基槽提示（根表元素访问面用）：最近解析到的基名槽下标+代数，2 路
    /// 轮替（单数组命中 1 拍；交替两数组各占一路，避免单条被顶掉抖动）。
    /// 每次访问以（代数 + 键字节）复核，命中即跳过根表 `slot_of` 的
    /// 哈希/桶链。纯提示（复核兜底）→ 重入/覆写/换键都安全；`Cell`
    /// 零开销（非 RefCell 运行时借计）。
    base_cache: Cell<[(u32, u32); BASE_HINT_WAYS]>,
    base_next: Cell<u8>,
}

impl Default for VarTable {
    fn default() -> Self {
        Self::new()
    }
}

impl VarTable {
    /// 指定身份的空表。
    pub fn with_owner(owner: TableId) -> Self {
        Self {
            owner,
            slots: Vec::new(),
            buckets: vec![NO_SLOT; 8],
            order: Vec::new(),
            live: 0,
            free: Vec::new(),
            history: Vec::new(),
            arrays: 0,
            links: 0,
            arr_index: super::varmap::VarMap::default(),
            base_cache: Cell::new([NO_HINT; BASE_HINT_WAYS]),
            base_next: Cell::new(0),
        }
    }

    /// 整表清空（**池化重置语义**——帧归还/尾调重绑/trace 清场共用的
    /// 「表清空」）：全部条目摘除、代数逐槽 +1（旧句柄即使槽号被复用
    /// 也因代数不符 miss——「代数不冲突」）、桶链/插入序/数组基索引/
    /// 复用队复位；槽与桶的分配容量保留（池化帧的表重置成本 = 逐槽
    /// gen 自增 + 桶清零 + 复用队重填，均为 O(槽数) 无重分配）。
    /// 从未插入过任何条目：reset 无需 bump 代数/清桶（池化帧最常见）。
    #[inline]
    pub(crate) fn is_pristine(&self) -> bool {
        self.live == 0
            && self.slots.is_empty()
            && self.order.is_empty()
            && self.history.is_empty()
            && self.free.is_empty()
            && self.arrays == 0
            && self.links == 0
            && self.arr_index.is_empty()
    }

    pub fn reset(&mut self) {
        for slot in &mut self.slots {
            slot.gen = slot.gen.wrapping_add(1);
            slot.key = None;
            slot.var = None;
            slot.next = NO_SLOT;
            slot.order_pos = NO_SLOT;
        }
        self.buckets.fill(NO_SLOT);
        self.order.clear();
        self.live = 0;
        self.free.clear();
        self.history.clear();
        // 复用队重填（栈序：0 号槽最先复用——局部性友好；插入序语义
        // 不依赖槽号，只依赖 order 向量）。
        self.free.extend((0..self.slots.len() as u32).rev());
        self.arrays = 0;
        self.links = 0;
        self.arr_index.clear();
        self.base_cache.set([NO_HINT; BASE_HINT_WAYS]);
        self.base_next.set(0);
    }

    /// 在 `key` 条目上装/换链接记录（C1 链接 Var 化的安装咽喉）。
    /// 缺席条目先建无值占位（UNDEFINED 位——列举面 = `variable` 无值
    /// 声明的 phantom 同形：info vars 即列、info exists 0）。已是指向
    /// 同一目标 → 原样返回 false（oracle `linkPtr == otherPtr` 提前
    /// 返回的静默无操作）。返回本条目**是否新带链接**（供调用方维护
    /// UNDEFINED 位外的记账——计数已在此维护）。
    pub fn set_link(&mut self, key: &str, target: perf_guard::SymId) -> bool {
        let existing = self.get(key).and_then(|v| v.link_target());
        if existing == Some(target) {
            return false;
        }
        let had_link = existing.is_some();
        {
            let var = self.entry_ensure(key);
            // 新链接条目：无值占位语义（UNDEFINED 位 = 「已声明未定义」
            // 的列举/存在面——与 global_note_phantom 同形）。已带值/已带
            // 位的条目（variable 声明过的 phantom、有值条目经安装点
            // already-exists 拒绝后到不了这里）位保持。
            if !had_link && !var.has_value() {
                var.flags.insert(VarFlags::UNDEFINED);
            }
            var.link = Some(LinkTarget::Flat(target));
        }
        if !had_link {
            self.links += 1;
        }
        true
    }

    /// 数组基标记（位 + 计数；快索引对账；子表随 ARRAY 位建立——
    /// `sync_elements`）。无条目时建无值 Var（启动窗口：标记先于基
    /// 键落表——插入序红线不动）。已标记时只更新计数。
    pub fn mark_array(&mut self, key: &str, count: Option<u32>) {
        if let Some(&sidx) = self.arr_index.get(key) {
            if let Some(n) = count {
                self.slot_var_mut(sidx).elem_count = n;
            }
            return;
        }
        let Some(sidx) = self.slot_of(key) else {
            let mut var = Var::with_value(Value::unset());
            var.flags.insert(VarFlags::ARRAY);
            if let Some(n) = count {
                var.elem_count = n;
            }
            // 走 insert（ARRAY 条目入表时快索引自动对账 + 子表建立）。
            self.insert(key_from(key), var);
            return;
        };
        let was = {
            let var = self.slot_var_mut(sidx);
            let was = var.is_array();
            var.flags.insert(VarFlags::ARRAY);
            if let Some(n) = count {
                var.elem_count = n;
            }
            was
        };
        if !was {
            self.arrays += 1;
            self.arr_index.insert(key.to_string(), sidx);
            self.sync_elements(sidx);
        }
    }

    // -- 元素子表同步（步骤 3）------------------------------------------
    //
    // 不变式：`is_array() ⟺ elements.is_some()`。所有「槽内 Var 整体
    // 换入」的路径（insert/land_value/insert_moving）换入后统一过
    // [`Self::sync_elements`]：ARRAY 条目补建子表（携带宿主句柄身份）、
    // 换入前先从旧 Var **接管**子表（纯覆盖不得丢元素——元素读写走子
    // 表后，宿主覆盖只发生在数组基键的空值落地，接管即保真）；非
    // ARRAY 条目子表归 None（回收）。

    /// history 压缩（活性过滤 + 末次出现保留——触发形 `len > 2*live
    /// + 64`；桶轨迹统计面的边界行为与旧日志重放一致）。
    fn history_compact(&mut self) {
        if self.history.len() > 2 * self.live + 64 {
            // 活性集先行（不可变阶段——history 的借用随块收口），
            // retain 前放借用。
            let keep: Vec<bool> = {
                let mut seen: HistSet<&str> = HistSet::default();
                let mut keep = vec![false; self.history.len()];
                for (i, k) in self.history.iter().enumerate().rev() {
                    let ks = key_bytes(k);
                    if self.contains(ks) && seen.insert(ks) {
                        keep[i] = true;
                    }
                }
                keep
            };
            let mut i = 0;
            self.history.retain(|_| {
                let k = keep[i];
                i += 1;
                k
            });
        }
    }

    // -- 键索引 ------------------------------------------------------------

    /// 基名 → 宿主 Var（读）。命中 `base_cache` 某一路（槽代数 + 键字节
    /// 复核）即跳过 `slot_of` 的哈希/桶链；未命中走一次 `slot_of` 并
    /// 轮替写入一路。复核兜底使缓存只是提示：槽删除/复用（代数变）或
    /// 换键都判失效，重入/覆写安全。
    #[inline]
    pub fn host_for_read(&self, key: &str) -> Option<&Var> {
        for hint in self.base_cache.get() {
            if let Some(slot) = self.hint_hit(key, hint) {
                return self.slots[slot as usize].var.as_ref();
            }
        }
        let slot = self.slot_of(key)?;
        self.record_base_hint(slot, self.slots[slot as usize].gen);
        self.slots[slot as usize].var.as_ref()
    }

    /// 基名 → 宿主 Var（写）。同 [`Self::host_for_read`] 的缓存路径，
    /// 复核后经槽下标取可变引用（`&mut self`，无重入窗口）。
    #[inline]
    pub fn host_for_write(&mut self, key: &str) -> Option<&mut Var> {
        for hint in self.base_cache.get() {
            if let Some(slot) = self.hint_hit(key, hint) {
                return self.slots[slot as usize].var.as_mut();
            }
        }
        let slot = self.slot_of(key)?;
        self.record_base_hint(slot, self.slots[slot as usize].gen);
        self.slots[slot as usize].var.as_mut()
    }

    /// 站点级写提示（同 [`Self::host_for_read_site`] 的复核，经槽下标取
    /// 可变引用）。
    #[inline]
    pub fn host_for_write_site(&mut self, key: &str, cell: &Cell<(u32, u32)>) -> Option<&mut Var> {
        if let Some(slot) = self.hint_hit(key, cell.get()) {
            return self.slots[slot as usize].var.as_mut();
        }
        let slot = self.slot_of(key)?;
        cell.set((slot, self.slots[slot as usize].gen));
        self.slots[slot as usize].var.as_mut()
    }

    // -- 读写 ----------------------------------------------------------------

    /// 插入/覆盖。已存在的键：原地替换值，**保持槽位与插入序位置**
    /// （tclsh 哈希条目语义：纯 re-set 不动位置）；新键：分配槽（复用
    /// 空洞或追加）、桶链头插、插入序追加（删除后重建的键取新位）。
    /// 返回句柄。key-adopt 批：键收编 [`SlotKey`]（标准构建 = Value
    /// 型键槽——调用点的 `Rc::from(key)` 改 `key_from(key)`，短键字节
    /// 内联驻留回收箱）。
    pub fn insert(&mut self, key: SlotKey, var: Var) -> VarRef {
        let ks = key_bytes(&key);
        let h = hash_of(ks);
        if let Some(idx) = self.find_slot_hash(ks, h) {
            let new_is_array = var.is_array();
            let was_array = self.slots[idx as usize]
                .var
                .as_ref()
                .is_some_and(|v| v.is_array());
            // 步骤 3：接管旧 Var 的子表（纯覆盖不丢元素——元素读写已
            // 迁子表，宿主覆盖只发生在基键空值落地等少数路径；换入
            // Var 自带子表时以换入为准）。步骤 4：trace 集同法接管（值
            // 落地不得断 trace——phantom/占位宿主上值的主径）。
            Self::replace_var_preserving(&mut self.slots[idx as usize], var);
            if was_array != new_is_array {
                self.arrays += u32::from(new_is_array);
                self.arrays -= u32::from(was_array);
                self.reconcile_arr_index(ks, idx, was_array);
            }
            self.sync_elements(idx);
            return self.ref_of(idx);
        }
        let key_arr = var.is_array().then(|| ks.to_string());
        let sidx = self.alloc_slot(key, h);
        let is_array = {
            self.slots[sidx as usize].var = Some(var);
            self.slot_var(sidx).is_array()
        };
        if is_array {
            self.arrays += 1;
            if let Some(k) = key_arr {
                self.arr_index.insert(k, sidx);
            }
        }
        self.sync_elements(sidx);
        self.finish_new_slot(sidx);
        self.ref_of(sidx)
    }

    /// 上值到既有**无值**条目（phantom 占位/启动数组标记）：序位按新
    /// 建处理——移到插入序末尾、旧位留洞。与平表镜像的日志语义逐字
    /// 同（map-insert-new 必进插入日志；无值条目不列——它此前从未在
    /// 列举域出现过）。槽与代数不动（指针稳定不变式）。
    #[allow(dead_code)] // land_value 单探测接管新键；本形为占位上值/启动数组径
    pub fn insert_moving(&mut self, key: SlotKey, var: Var) -> VarRef {
        let ks = key_bytes(&key);
        if let Some(sidx) = self.slot_of(ks) {
            let old_pos = self.slots[sidx as usize].order_pos as usize;
            self.order[old_pos] = NO_SLOT;
            let was_array = self.slot_var(sidx).is_array();
            Self::replace_var_preserving(&mut self.slots[sidx as usize], var);
            self.reconcile_arr_index(ks, sidx, was_array);
            self.sync_elements(sidx);
            self.push_order(sidx);
            self.maybe_compact_order();
            return self.ref_of(sidx);
        }
        self.insert(key, var)
    }

    /// 既有条目的值落地核心（land_value 三形共用）：返回是否新建序位
    /// （无值占位上值 = 移位新建；有值覆盖原位）。
    fn land_existing(
        &mut self,
        sidx: u32,
        v: Value,
        flags: VarFlags,
        elem_count: u32,
        was_valued: bool,
        clear_undef: bool,
    ) -> bool {
        let old_var = self.slot_var_mut(sidx);
        if was_valued && old_var.traces.is_none() && old_var.link.is_none() {
            old_var.value = v;
            return false;
        }
        // 值落地清 UNDEFINED 位（有值 ⟺ 非未定义——位语义注：phantom
        // 上值后 has_value=true，info exists 同步翻正；namespace delete
        // 后同键重建的 variable 声明面依赖此翻转，gen_namespace-41.3
        // 钉形）。
        let mut var = Var::with_value(v);
        var.flags = flags;
        if clear_undef {
            var.flags.remove(VarFlags::UNDEFINED);
        }
        // 步骤 3：元素计数与子表随条目接管（ARRAY 基键的值落地不得清
        // 账——计数/子表挂宿主 Var）。步骤 4：trace 集同法接管（值落地
        // 不得断 trace）。
        var.elem_count = elem_count;
        let old = self.slot_var_mut(sidx);
        if var.elements.is_none() {
            var.elements = old.elements.take();
        }
        var.traces = old.traces.take();
        self.slots[sidx as usize].var = Some(var);
        self.sync_elements(sidx);
        if was_valued {
            return false;
        }
        let old_pos = self.slots[sidx as usize].order_pos as usize;
        self.order[old_pos] = NO_SLOT;
        self.push_order(sidx);
        self.maybe_compact_order();
        true
    }

    /// key-adopt 真零分配咽喉（`land_element_kv` 专用）：键 [`Value`]
    /// 整值进入，新键臂直接把 `key` 收编入 `Slot::key`（零新分配、零
    /// 拷贝、零旧箱销毁）；`key.as_str()` 先物化字节（含 imm 升级），
    /// 槽驻留期间受 Value COW 语义保护，字节永不改写。
    fn land_value_adopted(&mut self, key: Value, v: Value) -> Option<u32> {
        // mem_epoch 变量写 + 键收编守卫（census §4.1 族 2/族 4，幂等）：
        // 新键臂把 `key` 箱收编为 SlotKey::Boxed 零拷贝——区箱不得收编
        // （键寿命跨任意多轮分派，census §5.2.3），提升后收编（提升后
        // 位清，收编的即堆箱）；`v` 同写守卫。
        let mut key = key;
        key.promote_if_region();
        let mut v = v;
        v.promote_if_region();
        let ks = key.as_str();
        let h = hash_of(ks);
        if let Some(sidx) = self.find_slot_hash(ks, h) {
            let (was_valued, flags, elem_count) = {
                let var = self.slot_var(sidx);
                (var.has_value(), var.flags, var.elem_count)
            };
            return self
                .land_existing(sidx, v, flags, elem_count, was_valued, false)
                .then_some(sidx);
        }
        Some(self.land_new(SlotKey::Boxed(key), h, v))
    }

    /// 删除核心（remove/remove_value 共用）：摘链、置洞、代数 +1、序位
    /// 洞标记、回收槽。
    fn remove_at(&mut self, sidx: u32, key: &str) -> Var {
        self.unlink_from_bucket(sidx);
        let (var, was_array) = {
            let slot = &mut self.slots[sidx as usize];
            let var = slot.var.take().expect("live slot");
            let was = var.is_array();
            slot.key = None;
            slot.gen += 1;
            (var, was)
        };
        if was_array {
            self.arrays -= 1;
            self.arr_index.remove(key);
        }
        self.order[self.slots[sidx as usize].order_pos as usize] = NO_SLOT;
        self.live -= 1;
        self.free.push(sidx);
        self.maybe_compact_order();
        var
    }

    /// 句柄读（表归属 + 代数守卫：不符/空洞 → None）。步骤 3：`Array`
    /// 身份的句柄寻址宿主 Var 的元素子表——宿主在本表时经子表下钻
    /// （子表的归属/代数守卫照常；`TableId::matches` 的 Array 同形
    /// 判定 + 宿主句柄校验双重防张冠李戴）。
    #[allow(dead_code)] // 句柄 API——步骤 2/3 接线
    pub fn get_ref(&self, r: &VarRef) -> Option<&Var> {
        if self.owns(r) {
            let slot = self.slots.get(r.slot as usize)?;
            if slot.gen != r.gen {
                return None;
            }
            return slot.var.as_ref();
        }
        if let TableId::Array(host) = &r.table {
            if self.owns(host) {
                return self.get_ref(host)?.elements().and_then(|t| t.get_ref(r));
            }
        }
        None
    }

    /// 句柄写（守卫同上；Array 句柄经宿主子表下钻）。
    #[allow(dead_code)] // 句柄 API——步骤 2/3 接线
    pub fn get_ref_mut(&mut self, r: &VarRef) -> Option<&mut Var> {
        if self.owns(r) {
            let slot = self.slots.get_mut(r.slot as usize)?;
            if slot.gen != r.gen {
                return None;
            }
            return slot.var.as_mut();
        }
        if let TableId::Array(host) = &r.table {
            let host = host.as_ref().clone();
            if self.owns(&host) {
                return self
                    .get_ref_mut(&host)?
                    .elements
                    .as_deref_mut()
                    .and_then(|t| t.get_ref_mut(r));
            }
        }
        None
    }

    // -- 枚举 ---------------------------------------------------------------

    // -- 内部维护 ------------------------------------------------------------

    /// 分配槽（复用空洞或追加；键入槽、桶链接入）。`hash` = 键的全宽
    /// 哈希（调用点的探测已算过——存档免重算，重挂/摘链复用）。
    fn alloc_slot(&mut self, key: SlotKey, hash: u64) -> u32 {
        let bidx = hash as usize & (self.buckets.len() - 1);
        let next = self.buckets[bidx];
        match self.free.pop() {
            Some(sidx) => {
                let slot = &mut self.slots[sidx as usize];
                slot.key = Some(key);
                slot.next = next;
                slot.hash = hash;
                self.buckets[bidx] = sidx;
                sidx
            }
            None => {
                let sidx = self.slots.len() as u32;
                self.slots.push(Slot {
                    gen: 0,
                    key: Some(key),
                    var: None,
                    next,
                    order_pos: NO_SLOT,
                    hash,
                });
                self.buckets[bidx] = sidx;
                sidx
            }
        }
    }

    /// 桶链摘除（remove 前置）。桶号取槽存的**全宽哈希**（入槽已算
    /// ——免重哈希；槽位兼作索引面，见 [`Slot::hash`]）。
    fn unlink_from_bucket(&mut self, sidx: u32) {
        let bidx = self.slots[sidx as usize].hash as usize & (self.buckets.len() - 1);
        let mut cur = self.buckets[bidx];
        let mut prev: u32 = NO_SLOT;
        while cur != NO_SLOT {
            if cur == sidx {
                let next = self.slots[cur as usize].next;
                if prev == NO_SLOT {
                    self.buckets[bidx] = next;
                } else {
                    self.slots[prev as usize].next = next;
                }
                self.slots[cur as usize].next = NO_SLOT;
                return;
            }
            prev = cur;
            cur = self.slots[cur as usize].next;
        }
    }

    /// arr-list 批：批量落地前的桶数预配（array set 一批 n 对——
    /// 逐对 maybe_grow_buckets 的 17 级倍增 + 全表重挂在 80k 面上
    /// 白付 ~30M ins；一次扩到位，重挂语义同上）。
    /// arr-list 批：槽/插入序向量预配（同上——逐对 push 的倍增搬移
    /// 退役；capacity 直达，序语义无涉）。
    pub fn reserve_slots(&mut self, n: usize) {
        let target = self.live as usize + n;
        if target > self.slots.len() {
            self.slots.reserve(target - self.slots.len());
        }
        if target > self.order.len() {
            self.order.reserve(target - self.order.len());
        }
        if self.history.len() == 0 && n > self.history.capacity() {
            self.history.reserve(n);
        }
    }

    /// 桶表重建到 new_len（槽不搬移；链头插按槽下标升序——确定性，
    /// 与 maybe_grow_buckets 同形）。桶号取槽存的**全宽哈希**掩低位
    /// （入槽已算——逐键重哈希退役）。
    /// 插入序向量压缩（洞数超阈值——与 compact_order 同触发形：
    /// `len > 2 * live + 64`）。只重建 `order` 并回填 `order_pos`；
    /// 槽与桶链不动（指针稳定不变式）。
    fn maybe_compact_order(&mut self) {
        if self.order.len() <= 2 * self.live + 64 {
            return;
        }
        let mut order = core::mem::take(&mut self.order);
        let mut pos = 0usize;
        for i in 0..order.len() {
            let sidx = order[i];
            if sidx == NO_SLOT {
                continue;
            }
            self.slots[sidx as usize].order_pos = pos as u32;
            order[pos] = sidx;
            pos += 1;
        }
        order.truncate(pos);
        self.order = order;
    }
}

/// 键的**全宽**哈希（桶号 = 掩低位；全值入槽存档——重挂/摘链免重算，
/// 探测链先比全宽哈希免不匹配节点解引用槽键，见 [`Slot::hash`]）。
/// 键相等（探测链逐节点比较）。`str == str` 对任意长度都外调 libc
/// memcmp——脚本元素键多在个位数字节，调用开销大于比较本体（T7
/// exists/write 剖析：__memcmp_evex_movbe ~10% cycles，逐元素 3-5
/// 发）。≤8 字节内联比较（两个定宽 u32 字拍，越界位恒 0——全展开
/// 无循环无外调），长键回退原生比较。
#[inline]
fn key_eq(a: &str, b: &str) -> bool {
    let (x, y) = (a.as_bytes(), b.as_bytes());
    let n = x.len();
    if n != y.len() {
        return false;
    }
    if n <= 8 {
        let w = |s: &[u8], i: usize| -> u32 {
            let b0 = if i < s.len() { s[i] } else { 0 };
            let b1 = if i + 1 < s.len() { s[i + 1] } else { 0 };
            let b2 = if i + 2 < s.len() { s[i + 2] } else { 0 };
            let b3 = if i + 3 < s.len() { s[i + 3] } else { 0 };
            u32::from_le_bytes([b0, b1, b2, b3])
        };
        w(x, 0) == w(y, 0) && w(x, 4) == w(y, 4)
    } else {
        x == y
    }
}

// ---------------------------------------------------------------------------
// VarArena
// ---------------------------------------------------------------------------

/// 句柄 arena：**全局表**集合 + 按 [`TableId`] 分派的句柄读/写。步骤 1
/// 装配根表（`::`，平键域与现 `globals` 同域）；每命名空间一张的拆分
/// 随后续步骤接入。步骤 2 的帧表不驻此处——它们随
/// [`super::CallFrame`] 生命周期（池化 reset / 协程整体进出 record），
/// Frame 句柄的读/写经帧自身的 [`VarTable`]（此处的 Frame 臂保持
/// None 占位）；`Array` 臂步骤 3 接线。
#[derive(Clone)]
pub struct VarArena {
    tables: Vec<VarTable>,
}

impl Default for VarArena {
    fn default() -> Self {
        Self::new()
    }
}

impl VarArena {
    /// 句柄写（代数守卫同上；Array 臂同 [`Self::get`] 的寻址形）。
    #[allow(dead_code)] // 句柄 API——步骤 3 接线
    pub fn get_mut(&mut self, r: &VarRef) -> Option<&mut Var> {
        match &r.table {
            TableId::Global(i) => self.tables.get_mut(*i as usize)?.get_ref_mut(r),
            TableId::Array(host) => {
                let host = host.clone();
                let TableId::Global(i) = host.table else {
                    return None;
                };
                let t = self.tables.get_mut(i as usize)?.get_ref_mut(&host)?;
                t.elements.as_deref_mut()?.get_ref_mut(r)
            }
            _ => None,
        }
    }
}

impl SlotKey {
    #[allow(dead_code)]
    #[inline]
    pub fn same_allocation(&self, v: &Value) -> bool {
        matches!(self, SlotKey::Boxed(x) if x.same_allocation(v))
    }
}

impl TraceSet {
    /// 元素族追加（注册）。返回该元素的 vec（无则新建尾条目）。
    pub fn elem_entry_mut(&mut self, elem: perf_guard::SymId) -> &mut Vec<super::VarTrace> {
        if let Some(pos) = self.elem.iter().position(|(k, _)| *k == elem) {
            return &mut self.elem[pos].1;
        }
        self.elem.push((elem, Vec::new()));
        let pos = self.elem.len() - 1;
        &mut self.elem[pos].1
    }
    /// 整变量族摘除第一条精确匹配（ops+script——remove 逐条删语义）。返回是否摘到。
    pub fn remove_first_var(&mut self, ops: &[String], script: &str) -> bool {
        if let Some(i) = self
            .var
            .iter()
            .position(|t| t.ops == ops && t.script == script)
        {
            self.var.remove(i);
            true
        } else {
            false
        }
    }
    /// 元素族的整条摘除（缺失元素 unset 抹记录——trace-14.17 族）。返回摘掉的记录数。
    pub fn remove_elem_entry(&mut self, elem: perf_guard::SymId) -> usize {
        let Some(pos) = self.elem.iter().position(|(k, _)| *k == elem) else {
            return 0;
        };
        let n = self.elem[pos].1.len();
        self.elem.remove(pos);
        n
    }
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.var.is_empty() && self.elem.is_empty()
    }
    /// 整变量族追加（注册；键在册位随之置位——lingering）。
    pub fn push_var(&mut self, t: super::VarTrace) {
        self.var.push(t);
        self.var_linger = true;
    }
    #[inline]
    pub fn elem_vec(&self, elem: perf_guard::SymId) -> Option<&[super::VarTrace]> {
        self.elem
            .iter()
            .find(|(k, _)| *k == elem)
            .map(|(_, v)| v.as_slice())
    }
}

impl VarFlags {
    #[inline]
    pub fn contains(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }
    #[inline]
    pub fn insert(&mut self, other: Self) {
        self.0 |= other.0
    }
    #[inline]
    pub fn remove(&mut self, other: Self) {
        self.0 &= !other.0
    }
}

impl Var {
    /// 带值的表项（其余位为默认）。
    pub fn with_value(v: Value) -> Self {
        Self {
            value: v,
            flags: VarFlags::default(),
            elem_count: 0,
            elements: None,
            traces: None,
            link: None,
        }
    }
    /// 有值元素（数组宿主 + 元素在席且有值）。
    #[inline]
    pub fn elem_value(&self, index: &str) -> Option<&Value> {
        if !self.is_array() {
            return None;
        }
        let e = self.elements.as_deref()?.get(index)?;
        e.has_value().then_some(&e.value)
    }
    /// 有值元素的可变格。
    #[inline]
    pub fn elem_value_mut(&mut self, index: &str) -> Option<&mut Value> {
        if !self.is_array() {
            return None;
        }
        let e = self.elements.as_deref_mut()?.get_mut(index)?;
        e.has_value().then_some(&mut e.value)
    }
    /// 有值元素在席判定。
    #[inline]
    pub fn elem_contains(&self, index: &str) -> bool {
        self.is_array()
            && self
                .elements
                .as_deref()
                .and_then(|t| t.get(index))
                .is_some_and(|v| v.has_value())
    }
    /// 元素落地（子表咽喉）：新建时计数 +1。返回是否新建。
    pub fn elem_insert(&mut self, index: &str, v: Value) -> bool {
        let new = self
            .elements
            .as_deref_mut()
            .map(|t| t.land_element(index, v))
            .unwrap_or(false);
        self.elem_count += new as u32;
        new
    }
    /// 元素整值落地（键收编形，`array set` 批径）：新建时计数 +1。
    pub fn elem_insert_kv(&mut self, key: Value, v: Value) -> bool {
        let new = self
            .elements
            .as_deref_mut()
            .map(|t| t.land_element_kv(key, v))
            .unwrap_or(false);
        self.elem_count += new as u32;
        new
    }
    /// 元素摘除（子表咽喉，不动计数）。返回被摘元素值。
    pub fn elem_remove(&mut self, index: &str) -> Option<Value> {
        if !self.is_array() {
            return None;
        }
        self.elements.as_deref_mut()?.remove(index).map(|x| x.value)
    }
    /// 元素摘除并计数 −1（子表咽喉：global/frame/loc 删除共用）。
    pub fn elem_take(&mut self, index: &str) -> Option<Value> {
        let v = self.elem_remove(index)?;
        self.elem_count = self.elem_count.saturating_sub(1);
        Some(v)
    }
    #[inline]
    pub fn trace_set(&self) -> Option<&TraceSet> {
        self.traces.as_deref()
    }
    #[inline]
    pub fn has_value(&self) -> bool {
        !self.value.is_unset()
    }
    #[inline]
    pub fn is_array(&self) -> bool {
        self.flags.contains(VarFlags::ARRAY)
    }
    #[inline]
    pub fn is_undefined(&self) -> bool {
        self.flags.contains(VarFlags::UNDEFINED)
    }
    #[inline]
    pub fn link_target(&self) -> Option<perf_guard::SymId> {
        match &self.link {
            Some(LinkTarget::Flat(t)) => Some(*t),
            None => None,
        }
    }
    #[inline]
    pub fn elements(&self) -> Option<&VarTable> {
        self.elements.as_deref()
    }
    #[inline]
    #[cfg(test)]
    pub fn elements_mut(&mut self) -> Option<&mut VarTable> {
        self.elements.as_deref_mut()
    }
}

impl VarTable {
    #[inline]
    fn slot_var(&self, sidx: u32) -> &Var {
        self.slots[sidx as usize].var.as_ref().expect("live slot")
    }
    #[inline]
    fn slot_var_mut(&mut self, sidx: u32) -> &mut Var {
        self.slots[sidx as usize].var.as_mut().expect("live slot")
    }
    fn push_order(&mut self, sidx: u32) {
        self.order.push(sidx);
        self.slots[sidx as usize].order_pos = (self.order.len() - 1) as u32;
    }
    fn finish_new_slot(&mut self, sidx: u32) {
        self.push_order(sidx);
        self.live += 1;
        self.maybe_grow_buckets();
        self.maybe_compact_order();
    }
    /// 摘除 `key` 条目的链接记录（重链换目标前旧目标清理 / unset 链面）。无链接 → no-op。
    pub fn clear_link(&mut self, key: &str) {
        let had = self.get(key).is_some_and(|v| v.link.is_some());
        if had {
            if let Some(var) = self.get_mut(key) {
                var.link = None;
            }
            self.links -= 1;
        }
    }
    /// 数组基的 Var 访问（经快索引 → 槽）。计数读写走这条单探测路径。
    #[inline]
    pub fn array_var(&self, key: &str) -> Option<&Var> {
        let &sidx = self.arr_index.get(key)?;
        Some(self.slot_var(sidx))
    }
    /// 数组基摘标（计数随位同清；快索引对账；子表随 ARRAY 位撤销整表回收）。
    pub fn unmark_array(&mut self, key: &str) {
        if let Some(&sidx) = self.arr_index.get(key) {
            let var = self.slot_var_mut(sidx);
            var.flags.remove(VarFlags::ARRAY);
            var.elem_count = 0;
            var.elements = None;
            self.arrays -= 1;
            self.arr_index.remove(key);
        }
    }
    /// 元素条目落地（子表咽喉——元素写位点共用）：`&str` 下标直落（键 [`SlotKey`] 只在新键臂构造——覆盖写零分配），新键入档 history（推槽键的引计克隆——零新增分配）并按触发形压缩。返回是否新建。
    pub fn land_element(&mut self, index: &str, v: Value) -> bool {
        let Some(sidx) = self.land_value_str(index, v) else {
            return false;
        };
        self.note_new_element(sidx)
    }
    /// 新元素入档 history + 触发形压缩（land_element/land_element_kv 共用）。
    fn note_new_element(&mut self, sidx: u32) -> bool {
        if let Some(k) = self.slots[sidx as usize].key.clone() {
            self.history.push(k);
        }
        self.history_compact();
        true
    }
    /// 元素条目落地（键整值形——`array set` 批径单探测直落 + key-adopt 真零分配收口）：键以 [`Value`] 整值进入，新键臂直接把 `key` 收编进槽（标准构建 `SlotKey = Value`：零新分配、零字节拷贝、零旧箱销毁，tcl objv 零拷贝共享同构）；覆盖写原位覆值；history 共享槽键句柄（引计克隆零分配）。
    pub fn land_element_kv(&mut self, key: Value, v: Value) -> bool {
        let Some(sidx) = self.land_value_adopted(key, v) else {
            return false;
        };
        self.note_new_element(sidx)
    }
    /// 元素键入档（元素表专属；新键才推——调用方在元素新建位点调用），超限压缩（活性过滤 + 末次出现保留——共享日志压缩同形，桶轨迹统计面的边界行为与旧日志重放一致）。
    #[allow(dead_code)]
    pub fn history_push(&mut self, index: &str) {
        self.history.push(key_from(index));
        self.history_compact();
    }
    /// 键 → 槽下标（仅活条目，`h` = 已算好的全宽哈希）。
    fn find_slot_hash(&self, key: &str, h: u64) -> Option<u32> {
        let mut idx = self.buckets[h as usize & (self.buckets.len() - 1)];
        while idx != NO_SLOT {
            let slot = &self.slots[idx as usize];
            if slot.hash == h && slot.key.as_ref().is_some_and(|k| key_eq(key_bytes(k), key)) {
                return Some(idx);
            }
            idx = slot.next;
        }
        None
    }
    /// 轮替记录一条基槽提示（2 路）。
    #[inline]
    fn record_base_hint(&self, slot: u32, gen: u32) {
        let mut c = self.base_cache.get();
        let k = self.base_next.get() as usize & (BASE_HINT_WAYS - 1);
        c[k] = (slot, gen);
        self.base_cache.set(c);
        self.base_next.set(((k + 1) & (BASE_HINT_WAYS - 1)) as u8);
    }
    /// 槽下标 → VarRef（表身份 + 代数入柄）。
    fn ref_of(&self, idx: u32) -> VarRef {
        VarRef {
            table: self.owner.clone(),
            slot: idx,
            gen: self.slots[idx as usize].gen,
        }
    }
    /// 快索引与 ARRAY 位对账（位变化点共用）：`was` = 换入前该槽的 ARRAY 位，`now` 取自刚换入的 Var。
    #[inline]
    fn reconcile_arr_index(&mut self, key: &str, sidx: u32, was: bool) {
        let now = self.slots[sidx as usize]
            .var
            .as_ref()
            .is_some_and(|v| v.is_array());
        if now && !was {
            self.arr_index.insert(key.to_string(), sidx);
        } else if !now && was {
            self.arr_index.remove(key);
        }
    }
    /// 新键落地收尾：建槽 + 值 + 序位记账。
    fn land_new(&mut self, key: SlotKey, h: u64, v: Value) -> u32 {
        let sidx = self.alloc_slot(key, h);
        self.slots[sidx as usize].var = Some(Var::with_value(v));
        self.finish_new_slot(sidx);
        sidx
    }
    /// 值落地的**单探测**形（`global_insert` 咽喉专用）：一次桶链走同时产出 was_valued/flags 并按序位语义分派（有值 = 原位覆盖；无值 = 移位新建——`insert_moving` 语义；新键 = 追加）。ARRAY 位逐字保留（计数/索引不随值落地变化）。返回 `(句柄, 是否新建序位)`——后者 ⟺ 平表 map-insert-new（对拍位，调用方据此免掉一次先行存在性探测）。键 String 在新键臂被 `Rc::from` 挪用（零拷贝）。
    pub fn land_value(&mut self, key: String, v: Value) -> (VarRef, bool) {
        let mut v = v;
        v.promote_if_region();
        let h = hash_of(&key);
        if let Some(sidx) = self.find_slot_hash(&key, h) {
            let (was_valued, flags, elem_count) = self.existing_state(sidx);
            let new_order = self.land_existing(sidx, v, flags, elem_count, was_valued, true);
            return (self.ref_of(sidx), new_order);
        }
        let sidx = self.land_new(key_from_string(key), h, v);
        (self.ref_of(sidx), true)
    }
    /// [`Self::land_value`] 的 `&str` 形（元素写热径）：键 [`SlotKey`] 只在新键臂构造——覆盖写零分配（与 String 形同序位语义）。返回 `Some(槽号)` = 新建（新键/占位上值的移位新建），`None` = 有值覆盖。
    pub fn land_value_str(&mut self, key: &str, v: Value) -> Option<u32> {
        let h = hash_of(key);
        if let Some(sidx) = self.find_slot_hash(key, h) {
            let (was_valued, flags, elem_count) = self.existing_state(sidx);
            return self
                .land_existing(sidx, v, flags, elem_count, was_valued, false)
                .then_some(sidx);
        }
        Some(self.land_new(key_from(key), h, v))
    }
    /// 有值条目的**单探测**摘除（`global_remove` 咽喉专用）：占位条目不动（归 forget_phantom 面）。返回被摘的值。
    pub fn remove_value(&mut self, key: &str) -> Option<Value> {
        let sidx = self.slot_of(key)?;
        if !self.slot_var(sidx).has_value() {
            return None;
        }
        Some(self.remove_at(sidx, key).value)
    }
    /// 「解析一次」：键 → 句柄（无条目 → None）。
    #[allow(dead_code)]
    pub fn resolve(&self, key: &str) -> Option<VarRef> {
        self.slot_of(key).map(|i| self.ref_of(i))
    }
    /// 就地确保条目（无则建无值占位 Var）——D1 步骤 4 的 trace 注册宿主（帧域）。占位条目按无值域过滤（列举/在席探针不可见）；插入序向量的占位条目位置随建随定（上值走 insert_moving 移位——与日志 map-insert-new 语义逐字同）。
    pub fn entry_ensure(&mut self, key: &str) -> &mut Var {
        if self.slot_of(key).is_none() {
            self.insert(key_from(key), Var::with_value(Value::unset()));
        }
        self.get_mut(key).expect("ensured entry")
    }
    /// 前缀匹配的活键（枚举序 = 插入序；purge 面用——调用方自行排序或无序消费，与旧 `globals.keys()` 扫描同构）。
    pub fn keys_with_prefix(&self, prefix: &str) -> Vec<String> {
        self.order_entries()
            .filter(|(k, _)| k.starts_with(prefix))
            .map(|(k, _)| k.to_string())
            .collect()
    }
    /// 桶数倍增（负载因子 1 触发）。桶链重挂按槽下标升序——确定性；槽不搬移（指针稳定不变式）。
    fn maybe_grow_buckets(&mut self) {
        if (self.live as usize) <= self.buckets.len() {
            return;
        }
        self.rehash_to((self.live as usize).next_power_of_two().max(8));
    }
    pub fn reserve_buckets(&mut self, n: usize) {
        let target = self.live as usize + n;
        if target <= self.buckets.len() {
            return;
        }
        self.rehash_to(target.next_power_of_two().max(8));
    }
    /// 桶表重建到 new_len（槽不搬移；链头插按槽下标升序——确定性，与 maybe_grow_buckets 同形）。桶号取槽存的**全宽哈希**掩低位（入槽已算——逐键重哈希退役）。
    fn rehash_to(&mut self, new_len: usize) {
        self.buckets = vec![NO_SLOT; new_len];
        for i in 0..self.slots.len() {
            if self.slots[i].key.is_none() {
                continue;
            }
            let b = self.slots[i].hash as usize & (new_len - 1);
            let head = self.buckets[b];
            self.slots[i].next = head;
            self.buckets[b] = i as u32;
        }
    }
    pub fn new() -> Self {
        Self::with_owner(TableId::Global(0))
    }
    #[allow(dead_code)]
    pub fn new_frame(frame_idx: u32) -> Self {
        Self::with_owner(TableId::Frame(frame_idx))
    }
    #[allow(dead_code)]
    pub fn new_array(host: VarRef) -> Self {
        Self::with_owner(TableId::Array(Box::new(host)))
    }
    pub fn set_owner(&mut self, owner: TableId) {
        self.owner = owner
    }
    #[inline]
    pub fn len(&self) -> usize {
        self.live
    }
    #[allow(dead_code)]
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.live == 0
    }
    #[inline]
    pub fn array_count(&self) -> u32 {
        self.arrays
    }
    #[inline]
    pub fn link_count(&self) -> u32 {
        self.links
    }
    #[inline]
    pub fn link_of(&self, key: &str) -> Option<perf_guard::SymId> {
        self.get(key).and_then(|v| v.link_target())
    }
    pub fn array_base_names(&self) -> impl Iterator<Item = &str> {
        self.arr_index.keys().map(|s| s.as_str())
    }
    pub fn arrays_all_startup(&self) -> bool {
        self.arr_index
            .keys()
            .all(|k| k == "env" || k == "tcl_platform")
    }
    #[inline]
    pub fn is_array_base(&self, key: &str) -> bool {
        self.arr_index.contains_key(key)
    }
    #[allow(dead_code)]
    pub fn contains(&self, key: &str) -> bool {
        self.slot_of(key).is_some()
    }
    #[allow(dead_code)]
    pub fn history_keys(&self) -> impl Iterator<Item = &str> {
        self.history.iter().map(key_bytes)
    }
    fn slot_of(&self, key: &str) -> Option<u32> {
        self.find_slot_hash(key, hash_of(key))
    }
    fn owns(&self, r: &VarRef) -> bool {
        self.owner.matches(&r.table)
    }
    pub fn get(&self, key: &str) -> Option<&Var> {
        Some(self.slot_var(self.slot_of(key)?))
    }
    pub fn get_mut(&mut self, key: &str) -> Option<&mut Var> {
        Some(self.slot_var_mut(self.slot_of(key)?))
    }
    pub fn remove(&mut self, key: &str) -> Option<Var> {
        Some(self.remove_at(self.slot_of(key)?, key))
    }
    pub fn values(&self) -> impl Iterator<Item = &Var> {
        self.slots.iter().filter_map(|s| s.var.as_ref())
    }
}

impl VarArena {
    pub fn new() -> Self {
        Self {
            tables: vec![VarTable::new()],
        }
    }
    #[inline]
    pub fn root(&self) -> &VarTable {
        &self.tables[0]
    }
    #[inline]
    pub fn table(&self, i: u32) -> Option<&VarTable> {
        self.tables.get(i as usize)
    }
    #[inline]
    pub fn root_mut(&mut self) -> &mut VarTable {
        &mut self.tables[0]
    }

    /// 用 src 根表内容替换本根表（保留 preserve 列出的既有键，如子解释
    /// 器新建的 env/tcl_platform 数组）——避免克隆源表中的环境数组再丢弃。
    pub fn replace_root_preserving(&mut self, src: &VarArena, preserve: &[&str]) {
        let stale: Vec<String> = self.tables[0]
            .order_entries()
            .filter(|(k, _)| !preserve.contains(k))
            .map(|(k, _)| k.to_string())
            .collect();
        for k in stale {
            self.tables[0].remove(&k);
        }
        let entries: Vec<(String, Var)> = src.tables[0]
            .order_entries()
            .filter(|(k, _)| !preserve.contains(k))
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect();
        for (k, v) in entries {
            self.tables[0].insert(key_from(&k), v);
        }
    }
}

impl TableId {
    #[inline]
    pub fn matches(&self, other: &TableId) -> bool {
        self == other
    }
}

#[inline]
pub fn key_from(s: &str) -> SlotKey {
    small_key(s).unwrap_or_else(|| SlotKey::Boxed(Value::from_str(s)))
}
#[inline]
pub fn key_from_string(s: String) -> SlotKey {
    small_key(&s).unwrap_or_else(|| SlotKey::Boxed(Value::from_string(s)))
}
#[inline]
pub fn key_to_value(k: &SlotKey) -> Value {
    match k {
        SlotKey::Boxed(v) => v.clone(),
        SlotKey::Small { .. } => Value::from_str(key_bytes(k)),
    }
}
#[inline]
fn hash_of(key: &str) -> u64 {
    let mut h = VarHasher::default();
    h.write(key.as_bytes());
    h.finish()
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

impl Var {
    /// trace 集就地确保存在（注册位点）。返回是否**新建**了集合——
    /// `Interp` 层据此刻 n_trace_hosts 计数（宿主在席 = Box 在席，与旧
    /// 字符串表「键一旦建立即 linger」的守卫语义逐字同）。
    pub fn traces_ensure(&mut self) -> (bool, &mut TraceSet) {
        let created = self.traces.is_none();
        let set = self
            .traces
            .get_or_insert_with(|| Box::new(TraceSet::default()));
        (created, set)
    }
}

impl VarTable {
    /// 槽内 Var 整体替换前的代位接管：未带子表/trace 集的换入项接管
    /// 旧项的子表/trace 集（纯覆盖不丢元素、不断 trace）。
    fn replace_var_preserving(slot: &mut Slot, mut var: Var) {
        if let Some(old) = slot.var.as_mut() {
            if var.elements.is_none() {
                var.elements = old.elements.take();
            }
            if var.traces.is_none() {
                var.traces = old.traces.take();
            }
        }
        slot.var = Some(var);
    }
    /// 槽内 Var 的子表/ARRAY 位同步（写槽后调用）。宿主句柄只在补建
    /// 臂构造（元素/标量写热径零分配——TableId::Array 的 Box 克隆不
    /// 落在每次写上）。
    fn sync_elements(&mut self, sidx: u32) {
        let var = self.slot_var(sidx);
        if !var.is_array() {
            self.slot_var_mut(sidx).elements = None;
            return;
        }
        if var.elements.is_some() {
            return;
        }
        let host = self.ref_of(sidx);
        self.slot_var_mut(sidx).elements = Some(Box::new(VarTable::new_array(host)));
    }
    /// 提示格命中复核（槽代数 + 键字节），命中返回槽下标。
    #[inline]
    fn hint_hit(&self, key: &str, hint: (u32, u32)) -> Option<u32> {
        let s = self.slots.get(hint.0 as usize)?;
        (hint.0 != NO_SLOT
            && s.gen == hint.1
            && s.key.as_ref().is_some_and(|k| key_eq(key_bytes(k), key)))
        .then_some(hint.0)
    }
    /// 基名 → 宿主 Var（读，站点级单格提示）：`cell` 是该指令站点的私有
    /// 提示格（调用方按站点点位选取）。命中（槽代数 + 键字节复核）即跳过
    /// `slot_of`；未命中走一次并写回本格。复核兜底 → 任何人改写都安全。
    #[inline]
    pub fn host_for_read_site(&self, key: &str, cell: &Cell<(u32, u32)>) -> Option<&Var> {
        if let Some(slot) = self.hint_hit(key, cell.get()) {
            return self.slots[slot as usize].var.as_ref();
        }
        let slot = self.slot_of(key)?;
        cell.set((slot, self.slots[slot as usize].gen));
        self.slots[slot as usize].var.as_ref()
    }
    /// 值落地的**单探测**形（`global_insert` 咽喉专用）：一次桶链走
    /// 同时产出 was_valued/flags 并按序位语义分派（有值 = 原位覆盖；
    /// 无值 = 移位新建——`insert_moving` 语义；新键 = 追加）。ARRAY
    /// 位逐字保留（计数/索引不随值落地变化）。返回
    /// `(句柄, 是否新建序位)`——后者 ⟺ 平表 map-insert-new（对拍位，
    /// 调用方据此免掉一次先行存在性探测）。键 String 在新键臂被
    /// `Rc::from` 挪用（零拷贝）。
    #[inline]
    fn existing_state(&self, sidx: u32) -> (bool, VarFlags, u32) {
        let var = self.slot_var(sidx);
        (var.has_value(), var.flags, var.elem_count)
    }
    /// 句柄的键（守卫同上）。
    #[allow(dead_code)] // 句柄 API——步骤 2/3 接线
    pub fn key_of(&self, r: &VarRef) -> Option<&str> {
        if !self.owns(r) {
            return None;
        }
        let slot = self.slots.get(r.slot as usize)?;
        if slot.gen != r.gen {
            return None;
        }
        slot.key.as_ref().map(key_bytes)
    }
    /// 插入序枚举：跳洞，产出（键字节切片, 表项）。「每个活键恰一次，
    /// 在它最后一次创建的位置」——recreated 键的新位即此序（与 var_order
    /// 日志保留末次出现的重放语义一致）。
    pub fn order_entries(&self) -> impl Iterator<Item = (&str, &Var)> {
        self.order.iter().filter_map(|&sidx| {
            if sidx == NO_SLOT {
                return None;
            }
            let slot = &self.slots[sidx as usize];
            let key = slot.key.as_ref()?;
            let var = slot.var.as_ref()?;
            Some((key_bytes(key), var))
        })
    }
    /// 插入序枚举（槽键句柄形——`array_get_pairs` 零分配直出用）。
    pub fn order_slot_entries(&self) -> impl Iterator<Item = (&SlotKey, &Var)> {
        self.order.iter().filter_map(|&sidx| {
            if sidx == NO_SLOT {
                return None;
            }
            let slot = &self.slots[sidx as usize];
            let key = slot.key.as_ref()?;
            let var = slot.var.as_ref()?;
            Some((key, var))
        })
    }
}

impl VarArena {
    /// 句柄读（代数守卫在表内）。Frame 臂：帧表驻帧（见结构注），
    /// 经帧侧 [`VarTable::get_ref`] 访问——此处恒 None。Array 臂（步
    /// 骤 3）：宿主为全局（命名空间）表条目时经宿主 Var 的元素子表
    /// 访问（子表的归属/代数守卫照常）；帧宿主不可达（帧表驻帧——
    /// 元素句柄经帧侧访问），恒 None。
    #[allow(dead_code)] // 句柄 API——步骤 3 接线
    pub fn get(&self, r: &VarRef) -> Option<&Var> {
        match &r.table {
            TableId::Global(i) => self.tables.get(*i as usize).and_then(|t| t.get_ref(r)),
            TableId::Array(host) => self.table_host_elements(host).and_then(|t| t.get_ref(r)),
            _ => None,
        }
    }
    fn table_host_elements(&self, host: &VarRef) -> Option<&VarTable> {
        let TableId::Global(i) = &host.table else {
            return None;
        };
        self.tables
            .get(*i as usize)
            .and_then(|t| t.get_ref(host))
            .and_then(|v| v.elements())
    }
}

/// 短键内联构造（> [`INLINE_KEY_MAX`] 返回 None）。
#[inline]
fn small_key(s: &str) -> Option<SlotKey> {
    if s.len() > INLINE_KEY_MAX {
        return None;
    }
    let mut buf = [0u8; INLINE_KEY_MAX];
    buf[..s.len()].copy_from_slice(s.as_bytes());
    Some(SlotKey::Small {
        len: s.len() as u8,
        buf,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! one {
        ($name:ident, $($body:tt)*) => {
            #[test]
            fn $name() {
                $($body)*
            }
        };
    }

    fn v(s: &str) -> Var {
        Var::with_value(Value::from_str(s))
    }

    fn val<'a>(t: &'a VarTable, key: &str) -> Option<&'a str> {
        t.get(key).map(|v| v.value.as_str())
    }

    fn rval<'a>(t: &'a VarTable, r: &VarRef) -> Option<&'a str> {
        t.get_ref(r).map(|v| v.value.as_str())
    }

    fn seq(t: &VarTable) -> Vec<&str> {
        t.order_entries().map(|(k, _)| k).collect()
    }

    fn arr_v(s: &str, count: u32) -> Var {
        let mut var = v(s);
        var.flags.insert(VarFlags::ARRAY);
        var.elem_count = count;
        var
    }

    one!(insert_get_remove_roundtrip,
        let mut t = VarTable::new();
        let r = t.insert(key_from("x"), v("5"));
        assert_eq!(val(&t, "x"), Some("5"));
        assert_eq!(rval(&t, &r), Some("5"));
        assert_eq!(t.key_of(&r), Some("x"));
        let removed = t.remove("x").unwrap();
        assert_eq!(removed.value.as_str(), "5");
        assert!(t.get("x").is_none());
        assert!(t.get_ref(&r).is_none());
        assert!(t.key_of(&r).is_none());
    );

    one!(slot_reuse_keeps_old_handles_dead,
        let mut t = VarTable::new();
        let r1 = t.insert(key_from("a"), v("1"));
        let _ = t.remove("a");
        let r2 = t.insert(key_from("a"), v("2"));
        assert_eq!(r1.slot, r2.slot);
        assert_ne!(r1.gen, r2.gen);
        assert!(t.get_ref(&r1).is_none());
        assert_eq!(rval(&t, &r2), Some("2"));
        let r3 = t.insert(key_from("a"), v("3"));
        assert_eq!(r3.slot, r2.slot);
        assert_eq!(r3.gen, r2.gen);
        assert_eq!(rval(&t, &r2), Some("3"));
    );

    one!(order_semantics_recreate_takes_new_place,
        let mut t = VarTable::new();
        for k in ["a", "b", "c"] {
            t.insert(key_from(k), v(k));
        }
        assert_eq!(seq(&t), ["a", "b", "c"]);
        t.insert(key_from("b"), v("B"));
        assert_eq!(seq(&t), ["a", "b", "c"]);
        assert!(t.remove("b").is_some());
        assert_eq!(seq(&t), ["a", "c"]);
        t.insert(key_from("b"), v("b2"));
        assert_eq!(seq(&t), ["a", "c", "b"]);
    );

    one!(order_compaction_preserves_sequence,
        let mut t = VarTable::new();
        for i in 0..64u32 {
            let k = format!("k{i}");
            t.insert(key_from(&k), v("x"));
            t.remove(&k);
        }
        t.insert(key_from("live"), v("L"));
        assert_eq!(seq(&t), ["live"]);
        assert_eq!(t.len(), 1);
    );

    one!(flags_and_array_count,
        let mut t = VarTable::new();
        t.insert(key_from("arr"), arr_v("arr", 3));
        t.insert(key_from("s"), v("1"));
        assert_eq!(t.array_count(), 1);
        assert!(t.get("arr").unwrap().is_array());
        assert_eq!(t.get("arr").unwrap().elem_count, 3);
        let mut uv = v("p");
        uv.flags.insert(VarFlags::UNDEFINED);
        t.insert(key_from("p"), uv);
        assert!(t.get("p").unwrap().is_undefined());
        t.insert(key_from("arr"), v("scalar now"));
        assert_eq!(t.array_count(), 0);
        assert!(t.remove("arr").is_some());
        assert_eq!(t.array_count(), 0);
    );

    one!(keys_with_prefix_and_values,
        let mut t = VarTable::new();
        for k in ["n::a", "n::b(1)", "solo", "n::b(2)"] {
            t.insert(key_from(k), v("x"));
        }
        assert_eq!(t.keys_with_prefix("n::"), ["n::a", "n::b(1)", "n::b(2)"]);
        assert_eq!(t.values().count(), 4);
        assert!(t.resolve("n::a").is_some_and(|r| t.get_ref(&r).is_some()));
        assert!(t.resolve("missing").is_none());
    );

    one!(arena_handle_dispatch,
        let mut a = VarArena::new();
        let r = a.root_mut().insert(key_from("g"), v("9"));
        assert_eq!(a.get(&r).map(|v| v.value.as_str()), Some("9"));
        a.get_mut(&r).unwrap().value = Value::from_int(10);
        assert_eq!(a.root().get("g").map(|v| v.value.as_str()), Some("10"));
        let fr = VarRef { table: TableId::Frame(0), slot: 0, gen: 0 };
        assert!(a.get(&fr).is_none());
        assert!(a.get_mut(&fr).is_none());
    );

    one!(frame_table_identity_and_handle,
        let mut t = VarTable::new_frame(2);
        let r = t.insert(key_from("x"), v("1"));
        assert!(matches!(r.table, TableId::Frame(2)));
        assert_eq!(rval(&t, &r), Some("1"));
        assert_eq!(t.key_of(&r), Some("x"));
        t.set_owner(TableId::Frame(5));
        assert!(t.get_ref(&r).is_none());
        let g = VarRef { table: TableId::Global(0), slot: r.slot, gen: r.gen };
        assert!(t.get_ref(&g).is_none());
    );

    one!(reset_clears_and_kills_stale_handles,
        let mut t = VarTable::new_frame(0);
        let ra = t.insert(key_from("a"), v("1"));
        let rb = t.insert(key_from("b"), v("2"));
        t.insert(key_from("arr"), arr_v("arr", 3));
        assert_eq!(t.len(), 3);
        assert_eq!(t.array_count(), 1);
        t.reset();
        assert_eq!(t.len(), 0);
        assert_eq!(t.array_count(), 0);
        assert_eq!(t.order_entries().count(), 0);
        assert_eq!(t.slots.len(), 3);
        assert!(t.get_ref(&ra).is_none());
        assert!(t.get_ref(&rb).is_none());
        assert!(t.key_of(&ra).is_none());
        let ra2 = t.insert(key_from("a"), v("A"));
        assert_eq!(ra2.slot, ra.slot);
        assert_ne!(ra2.gen, ra.gen);
        assert_eq!(rval(&t, &ra2), Some("A"));
        assert_eq!(seq(&t), ["a"]);
    );

    one!(insert_moving_matches_log_semantics,
        let mut t = VarTable::new();
        let mut marker = Var::with_value(Value::unset());
        marker.flags.insert(VarFlags::ARRAY);
        t.insert(key_from("env"), marker);
        t.insert(key_from("a"), v("A"));
        t.insert(key_from("b"), v("B"));
        let live: Vec<&str> = t.order_entries().filter(|(_, v)| v.has_value()).map(|(k, _)| k).collect();
        assert_eq!(live, ["a", "b"]);
        t.insert_moving(key_from("env"), arr_v("ENV", 0));
        let live: Vec<&str> = t.order_entries().filter(|(_, v)| v.has_value()).map(|(k, _)| k).collect();
        assert_eq!(live, ["a", "b", "env"]);
        t.insert(key_from("a"), v("A2"));
        assert_eq!(val(&t, "a"), Some("A2"));
        assert!(t.get("env").unwrap().is_array());
    );

    one!(bucket_growth_no_rehash_loss,
        let mut t = VarTable::new();
        let n = 500u32;
        for i in 0..n {
            t.insert(key_from(&format!("k{i}")), v("x"));
        }
        assert_eq!(t.len(), n as usize);
        for i in 0..n {
            assert!(t.get(&format!("k{i}")).is_some(), "k{i}");
        }
        assert_eq!(seq(&t), (0..n).map(|i| format!("k{i}")).collect::<Vec<_>>());
    );

    // -- D1 步骤 3：数组元素子表 ------------------------------------------
    one!(array_subtable_lifecycle,
        let mut t = VarTable::new();
        t.mark_array("a", Some(0));
        let host = t.resolve("a").expect("marked");
        assert!(matches!(host.table, TableId::Global(0)));
        let sub = t.get("a").unwrap().elements().expect("subtable");
        assert_eq!(sub.owner, TableId::Array(Box::new(host.clone())));
        {
            let sub = t.get_mut("a").unwrap().elements_mut().unwrap();
            let e1 = sub.insert(key_from("k1"), v("1"));
            let e2 = sub.insert(key_from("k2"), v("2"));
            assert_eq!(seq(sub), ["k1", "k2"]);
            assert!(sub.remove("k1").is_some());
            sub.insert(key_from("k1"), v("1b"));
            assert_eq!(seq(sub), ["k2", "k1"]);
            assert!(t.get_ref(&e1).is_none());
            assert_eq!(rval(&t, &e2), Some("2"));
        }
        assert!(t.remove("a").is_some());
        t.mark_array("a", Some(0));
        let host2 = t.resolve("a").unwrap();
        assert_ne!(host.gen, host2.gen);
        assert_eq!(t.get("a").unwrap().elements().unwrap().len(), 0);
    );

    one!(land_value_preserves_subtable_and_arena_array_arm,
        let mut a = VarArena::new();
        a.root_mut().mark_array("a", Some(0));
        let host = a.root().resolve("a").unwrap();
        {
            let sub = a.root_mut().get_mut("a").unwrap().elements_mut().unwrap();
            let er = sub.insert(key_from("k"), v("9"));
            assert_eq!(a.get(&er).map(|x| x.value.as_str()), Some("9"));
            let mut er2 = er.clone();
            er2.gen += 1;
            assert!(a.get(&er2).is_none());
            let mut fr = er;
            fr.table = TableId::Frame(0);
            assert!(a.get(&fr).is_none());
        }
        let (r, is_new) = a.root_mut().land_value("a".to_string(), Value::empty());
        assert_eq!(r.slot, host.slot);
        assert!(is_new);
        let var = a.root().get("a").unwrap();
        assert_eq!(var.elem_count, 0);
        assert_eq!(var.elements().unwrap().get("k").unwrap().value.as_str(), "9");
        a.root_mut().unmark_array("a");
        let var = a.root().get("a").unwrap();
        assert!(!var.is_array());
        assert!(var.elements.is_none());
        assert_eq!(var.elem_count, 0);
    );

    one!(subtable_history_and_reset,
        let mut t = VarTable::new();
        t.mark_array("a", Some(0));
        for i in 0..100u32 {
            let k = format!("k{i}");
            let sub = t.get_mut("a").unwrap().elements_mut().unwrap();
            sub.insert(key_from(&k), v("x"));
            sub.history_push(&k);
        }
        for i in 0..100u32 {
            let sub = t.get_mut("a").unwrap().elements_mut().unwrap();
            sub.remove(&format!("k{i}"));
        }
        {
            let sub = t.get_mut("a").unwrap().elements_mut().unwrap();
            sub.insert(key_from("live"), v("L"));
            sub.history_push("live");
            assert_eq!(sub.history_keys().collect::<Vec<_>>(), ["live"]);
            assert_eq!(seq(sub), ["live"]);
        }
        let mut f = VarTable::new_frame(0);
        f.mark_array("a", Some(0));
        let h = f.resolve("a").unwrap();
        let er = {
            let sub = f.get_mut("a").unwrap().elements_mut().unwrap();
            sub.insert(key_from("k"), v("1"))
        };
        assert!(f.get_ref(&er).is_some());
        f.reset();
        assert!(f.get_ref(&er).is_none());
        assert!(f.get_ref(&h).is_none());
        assert!(f.get("a").is_none());
    );

    one!(key_adopt_reuses_value_allocation_short_and_long,
        let mut t = VarTable::new();
        let short_k = Value::from_str("k12345");
        let short_probe = short_k.clone();
        let long_k = Value::from_str("a_long_array_element_key_beyond_23_bytes_001");
        let long_probe = long_k.clone();
        assert!(t.land_element_kv(short_k, Value::from_int(1)));
        assert!(t.land_element_kv(long_k, Value::from_int(2)));
        let entries: Vec<(&SlotKey, &Var)> = t.order_slot_entries().collect();
        assert_eq!(entries.len(), 2);
        assert!(entries[0].0.same_allocation(&short_probe));
        assert!(entries[1].0.same_allocation(&long_probe));
    );
}
