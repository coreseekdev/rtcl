//! Variable access methods on [`Interp`].
//!
//! All variable reads/writes are scope-aware: at global level they use
//! `Interp::globals`; inside a proc they use the current `CallFrame`'s
//! locals (or follow upvar links to globals / other frames).

use super::util::{has_ns_sep, is_array_element_name, split_array_ref};
use super::vararena::{TableId, Var, VarFlags, VarRef};
use super::{glob_match, tclhash, CallFrame, Interp, UpvarLink};
use crate::error::{Error, ErrorCode, Result};
use crate::interp::error_code as ec;
use crate::value::Value;

impl Interp {
    // ── D1 步骤 5：全局表 arena 单一权威（镜像/对拍退役）─────────
    //
    // 三合一（globals 平表 + phantom_globals + array_globals，连带
    // 全局域 elem_counts）自步骤 1 起落 var_arena 的 :: 表；步骤 1-4
    // 的平表/位集/计数镜像与 debug 双读对拍（顺序/presence 逐项一致）
    // 经全部语料逐字节验证后于本步退役——读写单一权威 = arena，
    // 位语义：有值 = Var.has_value、UNDEFINED = Var.is_undefined（与
    // 有值独立——链接目标先 phantom 后 set 的重叠态两位同置）、
    // ARRAY = Var.is_array（快索引同步维护）。arena 键 = 平键字符串
    // （链接/死链面——本域键域与链接记录天然兼容，见各面记账）。

    // ── 读（arena 权威）───────────────────────────────────────────

    /// 全局标量读值（无值条目/缺席 → None——phantom 语义：读 miss）。
    /// 元素形键（`base(index)`）路由到宿主 Var 的子表——平键域不持
    /// 元素键。
    #[inline]
    pub(crate) fn global_get(&self, key: &str) -> Option<&Value> {
        if let Some((base, index)) = super::util::split_array_ref(key) {
            return self
                .var_arena
                .root()
                .get(base)
                .filter(|v| v.is_array())
                .and_then(|v| v.elements())
                .and_then(|t| t.get(index))
                .filter(|v| v.has_value())
                .map(|v| &v.value);
        }
        self.var_arena
            .root()
            .get(key)
            .filter(|v| v.has_value())
            .map(|v| &v.value)
    }

    /// 全局有值条目判定。元素形键经子表。
    #[inline]
    pub(crate) fn global_has(&self, key: &str) -> bool {
        if let Some((base, index)) = super::util::split_array_ref(key) {
            return self
                .var_arena
                .root()
                .get(base)
                .filter(|v| v.is_array())
                .and_then(|v| v.elements())
                .and_then(|t| t.get(index))
                .is_some_and(|v| v.has_value());
        }
        self.var_arena
            .root()
            .get(key)
            .is_some_and(|v| v.has_value())
    }

    /// 无值占位条目判定（UNDEFINED 位）。
    #[inline]
    /// 帧顶 upvar 链接的落点全局键（链接链解析至 Global；非全局落点
    /// → None）。trace 挂载用——oracle 的 variable 链接共享同一 Var，
    /// `trace add variable X`（X 为 `variable` 声明的帧别名）落在
    /// ::ns::X 本体，qualified 读同触发（9.1 tcltest Option 机制钉形）。
    pub(crate) fn frame_upvar_global(&self, name: &str) -> Option<String> {
        let sym = self.syms.borrow_mut().intern(name);
        let mut link = self.frames.last()?.upvars.get(&sym)?.clone();
        for _ in 0..=self.frames.len() {
            let next = match &link {
                super::UpvarLink::Frame {
                    frame_index,
                    var_name,
                } => self
                    .frames
                    .get(*frame_index)
                    .and_then(|f| f.upvars.get(var_name))
                    .cloned(),
                _ => None,
            };
            match next {
                Some(l) => link = l,
                None => break,
            }
        }
        match link {
            super::UpvarLink::Global(g) => {
                let key = self.syms.borrow().get(g).to_string();
                // 绝对形返回：链接落点已越过 ns 语境（upvar #0 的根 ns
                // 臂存**裸**键 "P(k)"；`variable` 链存限定键）——若按
                // 裸形交还，trace add 的下游 resolve_loc 会把 "P(k)" 再
                // 次 ns 相对解析（proc 帧内落帧局部 vt，随帧亡——9.1
                // tcltest Option 的 upvar 0 Option(-match) match 钉形：
                // trace 必须落 ::tcltest 本体）。绝对形令 resolve_loc
                // 走 split_global 直达 arena 键。
                if key.starts_with("::") {
                    Some(key)
                } else {
                    Some(format!("::{}", key))
                }
            }
            _ => None,
        }
    }

    pub(crate) fn global_is_undefined(&self, key: &str) -> bool {
        self.var_arena
            .root()
            .get(key)
            .is_some_and(|v| v.is_undefined())
    }

    /// 数组基标记判定。经 VarTable 的数组基快索引（访问路径非平行
    /// 存储——位真值在 Var 上，索引同步维护；成本形 = 旧 array_globals
    /// 微小集合探测——T7 钉形）。
    #[inline]
    pub(crate) fn global_is_array(&self, key: &str) -> bool {
        self.var_arena.root().is_array_base(key)
    }

    /// 「存在任一数组基」守卫（旧 `!array_globals.is_empty()` 的
    /// O(1) 等价——arena 记账的 ARRAY 条目数）。
    #[inline]
    pub(crate) fn global_any_array(&self) -> bool {
        self.var_arena.root().array_count() != 0
    }

    /// 全局数组存活元素数（T7 语义保持：计数随元素写/删位点维护；
    /// 旧 `elem_counts` 平表的 arena 内化——`None` 与旧「计数未跟踪」
    /// 同形，调用方回落扫描）。
    #[inline]
    pub(crate) fn global_elem_count(&self, key: &str) -> Option<usize> {
        self.var_arena
            .root()
            .array_var(key)
            .filter(|v| v.is_array())
            .map(|v| v.elem_count as usize)
    }

    // ── 写（arena 权威）──────────────────────────────────────────

    /// Insert into the global var table.  D1 步骤 1：arena 权威插入/
    /// 覆盖（已有 Var 的 ARRAY/UNDEFINED 位保留——数组基覆盖、phantom
    /// 重叠态）；步骤 5：平表镜像/共享插入日志退役——全局列举序
    /// （`info globals`/`info vars`/`array names`）由 arena 插入序
    /// 向量 + `tcl_order` 重放承载（序语义同日志重放，步骤 1-4 对拍
    /// 逐字节验证）。
    /// 返回是否新建序位（⟅ 平表 map-insert-new；元素创建径据此免掉
    /// 先行存在性探测）。
    pub(crate) fn global_insert(&mut self, key: String, v: Value) -> bool {
        // D1 步骤 3：元素形键 → 宿主 Var 子表（计数/历史在
        // global_elem_insert 内）。
        if let Some((base, index)) = split_array_ref(&key) {
            return self.global_elem_insert(base, &index, v);
        }

        // 序位语义（land_value 单探测）：有值条目覆盖 = 原位；无值
        // 占位（phantom/启动标记）上值 = 新建序位（与旧平表重放逐字
        // 同）。
        let (_, arena_new) = self.var_arena.root_mut().land_value(key, v);
        arena_new
    }

    /// [`Self::global_insert`] 的 `&str` 形（ts flush 咽喉——边界每
    /// 命令一次，键 String 的逐界重分配是 t7 剖析的常驻项）：覆盖写
    /// 零分配（land_value_str 的有值覆写快径），新键仍一处 Rc 分配。
    /// 序位语义与 String 形逐字同。
    pub(crate) fn global_insert_str(&mut self, key: &str, v: Value) -> bool {
        if let Some((base, index)) = split_array_ref(key) {
            return self.global_elem_insert(base, &index, v);
        }
        self.var_arena.root_mut().land_value_str(key, v).is_some()
    }

    /// Remove from the global var table.  D1 步骤 1：arena 只摘有值
    /// 条目——占位条目归 [`Self::global_forget_phantom`]。D1 步骤 3：
    /// 元素形键经子表摘除（计数 −1）；宿主摘除（未经撤位的路径）时
    /// 子表随之回收。
    pub(crate) fn global_remove(&mut self, key: &str) -> Option<Value> {
        if let Some((base, index)) = split_array_ref(key) {
            let removed = self
                .var_arena
                .root_mut()
                .get_mut(base)
                .filter(|v| v.is_array())
                .and_then(|var| {
                    var.elements
                        .as_deref_mut()
                        .and_then(|t| t.remove(index))
                        .map(|x| x.value)
                });
            if removed.is_some() {
                self.global_elem_bump(base, -1);
            }
            return removed;
        }
        // 单探测：arena 有值才摘（remove_value）。占位条目（无值）不
        // 经此臂（remove_value 不动——归 forget_phantom 面）。
        let removed = self.var_arena.root_mut().remove_value(key);
        // The storage is gone, so its VAR_CONSTANT flag is too (tclsh:
        // the flag lives on the Var).  Every deletion funnel funnels
        // through here — `namespace delete`, OO destroy, root teardown.
        if removed.is_some() && !self.const_globals.is_empty() {
            self.const_globals.retain(|c| c != key);
        }
        removed
    }

    /// 原地覆盖（存在有值条目才写；`set_var`/`store_var` 的链接写与
    /// 覆写快径共用）。arena 权威。D1 步骤 3：元素形键经子表格覆盖。
    /// Returns whether the write landed.
    pub(crate) fn global_overwrite(&mut self, key: &str, value: &Value) -> bool {
        if let Some((base, index)) = split_array_ref(key) {
            return self
                .var_arena
                .root_mut()
                .get_mut(base)
                .filter(|v| v.is_array())
                .and_then(|var| var.elements.as_deref_mut())
                .and_then(|t| t.get_mut(index))
                .filter(|v| v.has_value())
                .map(|v| v.value = value.clone())
                .is_some();
        }
        match self.var_arena.root_mut().get_mut(key) {
            Some(var) if var.has_value() => {
                var.value = value.clone();
                true
            }
            _ => false,
        }
    }

    /// 全局标量格的原地值变更（`incr`/`lappend`/`append`/`dict set` 的
    /// arena 权威格路径）。D1 步骤 3：元素形键经子表格。
    pub(crate) fn global_cell<R>(
        &mut self,
        key: &str,
        f: impl FnOnce(&mut Value) -> R,
    ) -> Option<R> {
        if let Some((base, index)) = split_array_ref(key) {
            let has = self
                .var_arena
                .root()
                .get(base)
                .filter(|v| v.is_array())
                .and_then(|v| v.elements())
                .and_then(|t| t.get(index))
                .is_some_and(|v| v.has_value());
            if !has {
                return None;
            }
            let var = self.var_arena.root_mut().get_mut(base).expect("checked");
            let cell = var
                .elements
                .as_deref_mut()
                .expect("array subtable")
                .get_mut(index)
                .expect("checked");
            return Some(f(&mut cell.value));
        }
        let has = self
            .var_arena
            .root()
            .get(key)
            .is_some_and(|v| v.has_value());
        if !has {
            return None;
        }
        let var = self.var_arena.root_mut().get_mut(key).expect("checked");
        Some(f(&mut var.value))
    }

    /// 无值占位条目入表（trace/`global`/`upvar #0` 链接的 keep-alive）。
    /// 已有 Var（有值/占位）时只补 UNDEFINED 位。
    pub(crate) fn global_note_phantom(&mut self, key: &str) {
        match self.var_arena.root_mut().get_mut(key) {
            Some(var) => var.flags.insert(VarFlags::UNDEFINED),
            None => {
                let mut var = Var::with_value(Value::unset());
                var.flags.insert(VarFlags::UNDEFINED);
                self.var_arena
                    .root_mut()
                    .insert(super::vararena::key_from(key), var);
            }
        }
    }

    /// 无值占位条目出表（变量 unset / 末条 trace 摘除）。重叠态（有值
    /// + phantom）下只撤 UNDEFINED 位，值条目保留。
    pub(crate) fn global_forget_phantom(&mut self, key: &str) {
        match self.var_arena.root_mut().get_mut(key) {
            Some(var) if var.has_value() => var.flags.remove(VarFlags::UNDEFINED),
            Some(_) => {
                self.var_arena.root_mut().remove(key);
            }
            None => {}
        }
    }

    /// 数组基标记（`count: Some(n)` 同时落存活元素计数——`loc_mark_array`
    /// 与启动种子；`None` 只落位——oo clone / auto_index 的 flag-only
    /// 面，与旧「只插 array_globals 不落计数」逐字同）。无条目时先建
    /// 无值 Var（启动窗口：标记先于基键落表——`init_special_vars` 的
    /// 插入序红线不得重排）。D1 步骤 3：标记即建元素子表（ARRAY ⟺
    /// 子表 Some——VarTable 写槽路径统一同步）。
    pub(crate) fn global_mark_array(&mut self, key: &str, count: Option<u32>) {
        self.var_arena.root_mut().mark_array(key, count);
        if key != "env" && key != "tcl_platform" {
            self.arrays_env_only = false;
        }
    }

    // ── 元素子表读写（D1 步骤 3：全局域）────────────────────────
    //
    // 元素形键（`base(index)`）的平键咽喉分派：权威 = 宿主 Var 的子
    // 表（TableId::Array(host) 寻址）；计数挂宿主 Var.elem_count。宿主
    // 必须已是数组（set_var/link 安装路径先 mark——debug 断言守审计）。

    /// 数组元素写入（全局域咽喉）：子表插入/覆盖（land_element——
    /// 覆盖写零分配、新键 history 零新增分配），新建时计数 +1（宿主
    /// Var 直加——免二次探测）。返回是否新建。
    fn global_elem_insert(&mut self, base: &str, index: &str, v: Value) -> bool {
        let var = self
            .var_arena
            .root_mut()
            .get_mut(base)
            .expect("array host entry");
        debug_assert!(
            var.is_array(),
            "D1 步骤 3: element insert into non-array host {base:?}"
        );
        let new = var
            .elements
            .as_deref_mut()
            .expect("array subtable")
            .land_element(index, v);
        if new {
            var.elem_count += 1;
        }
        new
    }

    /// 数组基摘标（整数组 unset / purge 面；元素计数随标同清；子表
    /// 随位撤销整表回收；`arrays_env_only` 经 arena 的数组基快索引
    /// 重算——快索引 ⟺ ARRAY 位，与旧全等式「镜像集全为启动数组」
    /// 逐字同域）。
    pub(crate) fn global_unmark_array(&mut self, key: &str) {
        self.var_arena.root_mut().unmark_array(key);
        self.arrays_env_only = self.var_arena.root().arrays_all_startup();
    }

    /// 全局数组存活元素计数增减（元素写/删位点）。
    pub(crate) fn global_elem_bump(&mut self, key: &str, delta: i64) {
        if let Some(var) = self.var_arena.root_mut().array_var_mut(key) {
            var.elem_count = ((var.elem_count as i64) + delta).max(0) as u32;
        }
    }

    /// 前缀下的（键, 值）快照（oo clone 的复制面）。
    pub(crate) fn global_entries_with_prefix(&self, prefix: &str) -> Vec<(String, Value)> {
        self.var_arena
            .root()
            .order_entries()
            .filter(|(_, v)| v.has_value())
            .filter(|(k, _)| k.starts_with(prefix))
            .map(|(k, v)| (k.to_string(), v.value.clone()))
            .collect()
    }

    /// 前缀清除（namespace delete / oo destroy 的 purge 面）：arena
    /// 枚举 + 逐键删除，数组位/元素计数随键清理。
    /// 返回被清的键（枚举序 = 插入序；调用方自行排序或无序消费）。
    pub(crate) fn global_purge_prefix(&mut self, prefix: &str) -> Vec<String> {
        let keys = self.var_arena.root().keys_with_prefix(prefix);
        let mut out = Vec::with_capacity(keys.len());
        for k in keys {
            if self.global_is_array(&k) {
                self.global_unmark_array(&k);
            }
            // 命名空间删除先摘条目再火 unset trace（Bug 708422：
            // tclsh 的 TclDeleteVars 面）。别名条目不抢目标 trace（链接
            // 解析会落到目标 Var），直接随表离场。
            let linked = self.var_arena.root().link_of(&k).is_some();
            if !linked {
                let given = format!("::{}", k);
                let (stamp, snap) = self.take_trace_set(&given);
                self.global_remove(&k);
                if snap.is_some() {
                    let _ = self.fire_trace_snapshot(
                        &stamp,
                        &given,
                        None,
                        "unset",
                        snap.as_deref(),
                        true,
                    );
                }
            } else {
                self.global_remove(&k);
            }
            out.push(k);
        }
        out
    }
}

// ── D1 步骤 2/5：帧名键面——vt 单一权威（镜像/对拍退役）─────────
//
// CallFrame.vt（TableId::Frame，形状 = 步骤 1 的 VarTable）是帧名键
// 面的权威存储。步骤 2-4 的平表镜像（locals/array_locals/elem_counts）
// 与 debug 双读对拍经全部语料逐字节验证后于步骤 5 退役。
//
// 位语义：有值 = vt 条目 has_value（帧域无值条目只有数组基占位——
// upvar 元素链对缺宿主的占位，proc.rs 的 flag-only mark）；ARRAY =
// vt 的 ARRAY 位。插入日志（locals_order）保持既有权威（release——
// T3 直列仍读它重放；链接条目只入日志 frame_log_link，不入 vt）。

/// Frame-table read: the value of `key` (absent/valueless → None —
/// phantom semantics).  元素形键（`base(index)`）经宿主 Var 的子表。
#[inline]
pub(crate) fn frame_local_get<'a>(f: &'a CallFrame, key: &str) -> Option<&'a Value> {
    if let Some((base, index)) = split_array_ref(key) {
        return f
            .vt
            .get(base)
            .filter(|v| v.is_array())
            .and_then(|v| v.elements())
            .and_then(|t| t.get(index))
            .filter(|v| v.has_value())
            .map(|v| &v.value);
    }
    f.vt.get(key).filter(|v| v.has_value()).map(|v| &v.value)
}

/// Frame-table write cell: `key`'s value for in-place mutation.
/// 元素形键经子表格。
#[inline]
pub(crate) fn frame_local_get_mut<'a>(f: &'a mut CallFrame, key: &str) -> Option<&'a mut Value> {
    if let Some((base, index)) = split_array_ref(key) {
        return f
            .vt
            .get_mut(base)
            .filter(|v| v.is_array())
            .and_then(|v| v.elements.as_deref_mut())
            .and_then(|t| t.get_mut(index))
            .filter(|v| v.has_value())
            .map(|v| &mut v.value);
    }
    f.vt.get_mut(key)
        .filter(|v| v.has_value())
        .map(|v| &mut v.value)
}

/// Frame-table element remove (D1 步骤 3 帧域咽喉——子表摘除；计数
/// −1 归调用方 [`Interp::loc_elem_remove`]，此形供平键咽喉
/// [`frame_local_remove`] 复用——计数亦在其内结清)。
fn frame_elem_remove(f: &mut CallFrame, base: &str, index: &str) -> bool {
    f.vt.get_mut(base)
        .filter(|v| v.is_array())
        .and_then(|var| {
            var.elements
                .as_deref_mut()
                .and_then(|t| t.remove(index))
                .map(|x| x.value)
        })
        .is_some()
}

/// Frame-table presence（「有值条目在表」）。元素形键经子表。
#[inline]
pub(crate) fn frame_local_contains(f: &CallFrame, key: &str) -> bool {
    if let Some((base, index)) = split_array_ref(key) {
        return f
            .vt
            .get(base)
            .filter(|v| v.is_array())
            .and_then(|v| v.elements())
            .and_then(|t| t.get(index))
            .is_some_and(|v| v.has_value());
    }
    f.vt.get(key).is_some_and(|v| v.has_value())
}

/// Frame-table element write (D1 步骤 3 帧域咽喉)：子表插入/覆盖，新
/// 建时计数 +1、历史入档。返回是否新建。宿主必须已是数组（set_var/
/// link 安装路径先 mark——debug 断言守审计）。
fn frame_elem_insert(f: &mut CallFrame, base: &str, index: &str, v: Value) -> bool {
    let var = f.vt.get_mut(base).expect("array host entry");
    debug_assert!(
        var.is_array(),
        "D1 步骤 3: element insert into non-array host {base:?}"
    );
    let new = var
        .elements
        .as_deref_mut()
        .expect("array subtable")
        .land_element(index, v);
    if new {
        var.elem_count += 1;
    }
    new
}

/// Frame-table array-base mark.  经 vt 的数组基快索引（T7 成本形保持
/// ——访问路径非平行存储）。
#[inline]
pub(crate) fn frame_local_is_array(f: &CallFrame, key: &str) -> bool {
    f.vt.is_array_base(key)
}

/// Insert into a frame's var table (vt 权威 land_value 单探测——有值
/// 覆盖原位、无值占位上值 = 移位新建序位、新键追加；ARRAY/占位位逐
/// 字保留), maintaining the frame's Tcl-order log.
/// 返回是否新建（⟅ 插入序新增——调用方可免先行存在性探测）。
/// 元素形键经宿主 Var 子表（frame_elem_insert）。
pub(crate) fn frame_local_insert(f: &mut CallFrame, key: String, v: Value) -> bool {
    if let Some((base, index)) = split_array_ref(&key) {
        let base = base.to_string();
        return frame_elem_insert(f, &base, index, v);
    }
    let (_, arena_new) = f.vt.land_value(key.clone(), v);
    if arena_new {
        f.locals_order.push(key.clone());
    }
    // 日志压缩（release 直列源——T3 重放读它）：日志只收宿主键，
    // 触发/活性按 vt。
    if f.locals_order.len() > 2 * f.vt.len() + 64 {
        // 活性集先行收集（vt 有值键），日志压缩期间不再借用 vt
        // （compact_order 的 &str 谓词形保持）。
        let live: crate::interp::varmap::FxHashedSet<String> =
            f.vt.order_entries()
                .filter(|(_, v)| v.has_value())
                .map(|(k, _)| k.to_string())
                .collect();
        let livef = |k: &str| live.contains(k);
        compact_order(&mut f.locals_order, &livef);
    }
    arena_new
}

/// Remove from a frame's var table (log entry goes stale, as above).
/// 旧平表 map-remove 的逐字对应：返回值 = 被摘的**值**（有值条目才
/// Some——旧 locals 无占位条目，flag-only 数组基占位摘除返回 None）；
/// 终态 = 无条目（vt 的占位条目一并摘除）。
/// 元素形键经子表摘除（计数 −1）。
pub(crate) fn frame_local_remove(f: &mut CallFrame, key: &str) -> Option<Value> {
    if let Some((base, index)) = split_array_ref(key) {
        let removed = f.vt.get_mut(base).filter(|v| v.is_array()).and_then(|var| {
            var.elements
                .as_deref_mut()
                .and_then(|t| t.remove(index))
                .map(|x| x.value)
        });
        if removed.is_some() {
            let var = f.vt.get_mut(base).expect("array host");
            var.elem_count = var.elem_count.saturating_sub(1);
        }
        return removed;
    }
    let had_value = f.vt.get(key).is_some_and(|v| v.has_value());
    if had_value {
        Some(f.vt.remove(key).expect("valued entry").value)
    } else {
        // 占位条目（数组基 flag-only）一并摘——终态同（无条目）；返
        // 回 None 与旧 map-remove 对无条目同形。
        f.vt.remove(key);
        None
    }
}

// ── T4 命名空间体快路径的键拼装 ─────────────────────────────────
//
// 体里裸名的解析键 = `<ns>::<名字>`（`canonical_global_in` 平名分支
// `format!("{}::{}", ns, name)` 后剥 `::` 的产出）。快路径把键拼在
// 调用方的栈缓冲里——每次读写零堆分配；两段都已是 UTF-8，拼接仍必
// 是 UTF-8。64 字节封顶：更长的名字回落全链（正确性不变，慢一点）。

/// 拼出 `<ns>::<name>`（`ns` 恒规整形 `::x`——与 ns_var_declared 的
/// `&self.syms.borrow().get(self.current_namespace)[2..]` 同一拆法），返回入缓冲的切片。
fn stack_ns_key<'b>(ns: &str, name: &str, buf: &'b mut [u8]) -> Option<&'b str> {
    let base = &ns[2..];
    let len = base.len() + 2 + name.len();
    if len > buf.len() {
        return None;
    }
    buf[..base.len()].copy_from_slice(base.as_bytes());
    buf[base.len()..base.len() + 2].copy_from_slice(b"::");
    buf[base.len() + 2..len].copy_from_slice(name.as_bytes());
    Some(unsafe { std::str::from_utf8_unchecked(&buf[..len]) })
}

/// Log a frame-table entry whose creation did not go through
/// [`frame_local_insert`] — a `global`/`upvar`/`variable` link with
/// nothing to mirror: tclsh's frame table holds the entry all the same
/// (`global nosuch; info vars` lists nosuch), and the hash-order replay
/// needs it in the creation sequence.  A name already logged keeps its
/// entry (tclsh: a re-link keeps the table position).
/// （D1 步骤 2：链接条目仍只入日志不入 vt——链接面步骤 3/4 迁移；
/// 列举重放的 in_table 过滤含 upvars 键，行为不变。）
pub(crate) fn frame_log_link(f: &mut CallFrame, key: &str) {
    if !f.locals_order.iter().any(|o| o == key) {
        f.locals_order.push(key.to_string());
    }
}

/// 数组基标记（帧域）：vt 位 + 快索引 + 元素计数（步骤 3 全并入
/// Var——计数 Some(0) 落宿主 Var.elem_count）。无条目时 vt 建无值占
/// 位 Var（ARRAY 位先行——基键随后由 loc_insert 落表，vt 的移位插入
/// 语义与日志 map-insert-new 逐字同）。
pub(crate) fn frame_local_mark_array(f: &mut CallFrame, key: &str) {
    f.vt.mark_array(key, Some(0));
}

/// 数组基摘标（位随标清——快索引/计数/子表对账在 vt 内）。D1 步骤
/// 3：子表随位撤销整表回收。
pub(crate) fn frame_local_unmark_array(f: &mut CallFrame, key: &str) {
    f.vt.unmark_array(key);
}

/// Bring an insertion log back to what the replay reads of it: the keys
/// still in the table, one entry each.  What remains replays to the same
/// order; the stale entries and the other occurrences were skipped anyway.
/// They were kept for ever: a loop making and unsetting variables grew the
/// log without end, and every listing walked all of it.
///
/// The entry kept is the last occurrence — a key made again after a
/// delete takes a new place in the table.  A frame local too: the listing
/// replays the creation sequence through the hash mechanics, so the
/// recreated key must sit at its recreated place (a compiled local is not
/// in this replay at all — it lists at its slot position).
fn compact_order(order: &mut Vec<String>, live: &dyn Fn(&str) -> bool) {
    let mut seen: crate::interp::varmap::FxHashedSet<&str> =
        crate::interp::varmap::fx_set_with_cap(order.len());
    let mut keep = vec![false; order.len()];
    // Walking back from the end, the first occurrence met is the last.
    for (i, k) in order.iter().enumerate().rev() {
        if live(k) && seen.insert(k.as_str()) {
            keep[i] = true;
        }
    }
    drop(seen);
    let mut i = 0;
    order.retain(|_| {
        let k = keep[i];
        i += 1;
        k
    });
}

/// [`Interp::var_frame_idx`] over the frame stack and the number of open
/// `namespace eval` bodies.
fn scope_frame_idx(frames: &[Box<CallFrame>], ns_open: usize) -> Option<usize> {
    let idx = frames.len().checked_sub(1)?;
    match frames.get(idx) {
        Some(f) if f.ns_depth >= ns_open => Some(idx),
        _ => None,
    }
}

/// Where a resolved variable lives, after following upvar links and
/// `::`-qualification to its *owning* scope.
#[derive(Debug, Clone)]
enum VarLoc {
    /// Global scope: the :: table's entry `<name>` (canonical, no `::`).
    Global(String),
    /// Frame slot: `frames[i].vt[<name>]` — name interned (SymId).
    Frame(usize, perf_guard::SymId),
}

impl VarLoc {
    fn base_name<'a>(&'a self, syms: &'a perf_guard::StringArena) -> &'a str {
        match self {
            VarLoc::Global(n) => n.as_str(),
            VarLoc::Frame(_, n) => syms.get(*n),
        }
    }
}

/// Classify an error produced while reading a variable: Tcl treats a
/// missing variable differently from a type conflict in several commands
/// (`incr` starts from 0 for missing, but propagates type errors).
pub(crate) fn is_type_conflict(err: &Error) -> bool {
    let msg = err.to_string();
    msg.contains("variable is array") || msg.contains("variable isn't array")
}

/// Canonical identity key for a variable location (scope-aware).
fn stamp_key(loc: &VarLoc, syms: &std::cell::RefCell<perf_guard::StringArena>) -> String {
    fn push_usize(s: &mut String, mut v: usize) {
        if v == 0 {
            s.push('0');
            return;
        }
        let mut buf = [0u8; 20];
        let mut i = buf.len();
        while v > 0 {
            i -= 1;
            buf[i] = b'0' + (v % 10) as u8;
            v /= 10;
        }
        s.push_str(unsafe { std::str::from_utf8_unchecked(&buf[i..]) });
    }
    match loc {
        VarLoc::Global(n) => {
            let mut s = String::with_capacity(2 + n.len());
            s.push_str("G:");
            s.push_str(n);
            s
        }
        // String content, NOT SymId index — the trace registration stamp
        // (call.rs traced vec) uses the name string, so the check must
        // use the same format or traces never fire.
        VarLoc::Frame(i, n) => {
            let arena = syms.borrow();
            let name = arena.get(*n);
            let mut s = String::with_capacity(16 + name.len());
            s.push('F');
            push_usize(&mut s, *i);
            s.push(':');
            s.push_str(name);
            s
        }
    }
}

impl Interp {
    // ── internal helpers ────────────────────────────────────────

    // ── E2 slot-locals aliasing ───────────────────────────────────
    //
    // tclsh's compiledLocals array and its locals hash table alias the
    // same Var entries.  rtcl models that with slots as the canonical
    // store of table names plus these consults on every name-keyed path:
    // an uncompiled writer (foreach var, lappend, catch result, `global`
    // mirror…) observes the same variable the compiled ops touch.

    /// Value of slot `slot` in the current frame, when it holds one
    /// (unset slots and name-keyed frames both miss — the callers fall
    /// back to the name path).
    /// 顶层 slot 边界（C2'）：ts set 槽 → 全局（分派读/链接写见最新）。
    ///
    /// t7 剖析改形：原 `Vec<(String, Value)>` 收集臂逐边界重分配键串
    /// 与值（read-50k/micro 面每迭代一发）——就地按下标迭代 + 值克隆
    /// 一发一槽，落表走 [`Self::global_insert_str`]（覆盖零分配）。
    pub(crate) fn top_flush(&mut self) {
        // 整体摘下（Option 指针移动，零堆分配）再放回：flush 体免
        // ts 借用与 self.global_insert_str 的 &mut 冲突。
        let ts = match self.top_slots.take() {
            Some(ts) => ts,
            None => return,
        };
        let pending = ts.values.iter().filter(|v| !v.is_unset()).count();
        crate::interp::dbgtrace::event("flush", &pending.to_string());
        for i in 0..ts.names.len() {
            if ts.values[i].is_unset() {
                continue;
            }
            let v = ts.values[i].clone();
            let name = ts.names[i].as_str();
            self.global_insert_str(name, v);
        }
        self.top_slots = Some(ts);
    }

    /// 顶层 slot 边界（C2'）：全槽 invalidate（分派可能改全局——槽读
    /// 回落全局拉新）。数组名标记 aliased（槽写回落名路径 → is-array
    /// 错误归属全链）。
    ///
    /// t7 剖析改形：原 `Vec<bool>` 收集臂逐边界分配（数组在场即发
    /// ——bench 循环恒中）——就地重探（探测面语义逐字同：仅数组在场
    /// 才付 per-name 探测，缺席全 false），零分配。
    pub(crate) fn top_invalidate(&mut self) {
        crate::interp::dbgtrace::event("invalidate", "");
        // D1 步骤 1：数组位读经 arena（global_any_array/global_is_array
        // ——守卫语义与旧 `!array_globals.is_empty()` 全等）。整体摘下
        // 再放回（同 top_flush——探测/写分离免借用冲突，零分配）。
        let any_array = self.global_any_array();
        let mut ts = match self.top_slots.take() {
            Some(ts) => ts,
            None => return,
        };
        for i in 0..ts.names.len() {
            ts.aliased[i] = false;
            ts.values[i] = Value::unset();
        }
        if any_array {
            // `aliased ⟺ name ∈ arr_index`.  The array-base set is usually
            // tiny, so scan it against the (also small) top-slot names
            // instead of hashing every slot name once per dispatch
            // boundary (the eager per-name `global_is_array` probe here
            // was ~5% of an 80k-element read/write loop).  When there are
            // many arrays, keep the bounded per-name probe.
            let root = self.var_arena.root();
            if root.array_count() as usize <= 64 {
                for name in root.array_base_names() {
                    if let Some(i) = ts.names.iter().position(|n| n == name) {
                        ts.aliased[i] = true;
                    }
                }
            } else {
                for i in 0..ts.names.len() {
                    ts.aliased[i] = root.is_array_base(&ts.names[i]);
                }
            }
        }
        self.top_slots = Some(ts);
        self.top_slots_refresh_const_aliases();
    }

    /// 顶层 slot 单元（C2'）：单槽失效（纯 op 回落名路径写全局后——
    /// 下一次槽读拉回全局真值）。
    pub(crate) fn top_slot_invalidate_one(&mut self, slot: usize) {
        crate::interp::dbgtrace::event("inv1", "");
        let Some(ts) = self.top_slots.as_mut() else {
            return;
        };
        if let Some(cell) = ts.values.get_mut(slot) {
            *cell = Value::unset();
        }
    }

    /// 顶层 slot 单元（C2'）：名路径读后填槽（cache-fill）。
    pub(crate) fn top_slot_fill(&mut self, slot: usize, value: &Value) {
        crate::interp::dbgtrace::event("fill", "");
        let Some(ts) = self.top_slots.as_mut() else {
            return;
        };
        let Some(cell) = ts.values.get_mut(slot) else {
            return;
        };
        if cell.is_unset() {
            *cell = value.clone();
        }
    }

    /// The frame that bare-name variable operations act on, and its
    /// index: the innermost proc frame — unless a `namespace eval` body is
    /// open above it, which is `None`.  tclsh gives the body its own
    /// variable frame (`TclPushStackFrame` on the namespace, not a call
    /// frame): the proc's locals are not visible in the body, and a bare
    /// name is the namespace's variable.  A frame's `ns_depth` records how
    /// many bodies were open when it was pushed; one more open now means
    /// the body is the innermost scope.  The proc frame still counts as a
    /// call level for `info level` and `uplevel`, which keep reading
    /// `frames` itself.
    ///
    /// This used to be `frames.last()` everywhere: a body evaluated from
    /// inside a proc read and wrote the proc's locals —
    /// `proc Q {} { set x secret; namespace eval n { set x 1 } }` left
    /// `x` at 1 — and never saw the namespace's variables.
    pub(crate) fn var_frame_idx(&self) -> Option<usize> {
        scope_frame_idx(&self.frames, self.ns.ns_stack.len())
    }

    pub(crate) fn var_frame(&self) -> Option<&CallFrame> {
        self.var_frame_idx().map(|i| &*self.frames[i])
    }

    pub(crate) fn var_frame_mut(&mut self) -> Option<&mut CallFrame> {
        match self.var_frame_idx() {
            Some(i) => self.frames.get_mut(i).map(|f| &mut **f),
            None => None,
        }
    }

    #[inline(always)]
    pub(crate) fn frame_slot_value(&self, slot: usize) -> Option<Value> {
        // 顶层 slot 单元（C2'）：ts 权威读；unset → 名路径（全局拉取/
        // 错误归属）。冷臂拆出，proc 帧热路径仅剩单次 frames.last() + 槽读。
        if self.top_slots.is_some() {
            return self.frame_slot_value_top(slot);
        }
        let f = self.frames.last()?;
        if f.has_aliased {
            return self.frame_slot_value_aliased(f, slot);
        }
        let v = f.slots.get(slot)?;
        if v.is_unset() {
            return None;
        }
        Some(v.clone())
    }

    #[cold]
    #[inline(never)]
    fn frame_slot_value_top(&self, slot: usize) -> Option<Value> {
        let ts = self.top_slots.as_ref()?;
        let v = ts.values.get(slot)?;
        if v.is_unset() || ts.aliased.get(slot).copied().unwrap_or(false) {
            return None;
        }
        Some(v.clone())
    }

    #[cold]
    #[inline(never)]
    fn frame_slot_value_aliased(&self, f: &CallFrame, slot: usize) -> Option<Value> {
        if f.slot_aliased.get(slot).copied().unwrap_or(false) {
            // X7（upvar-5.4-5.6/N6.1，2026-12-07）：trace 宿主在席 =
            // 降级名路径（read_var 的触发律——单探测快径绕过别名读的
            // fire 面）。无 trace 会话保持单探测（热径零新增）。
            if self.debug.n_trace_hosts != 0 {
                return None;
            }
            // Global link: ONE probe with the canonical key (the name
            // path would pay upvars + globals = two hashes).
            let key_id = (*f.link_keys.get(slot)?)?;
            return self.global_get(self.sym_str(key_id).as_str()).cloned();
        }
        let v = f.slots.get(slot)?;
        if v.is_unset() {
            return None;
        }
        Some(v.clone())
    }

    /// 借用式立即数槽读（比较/算术融合 op 热径）：非别名、无 top_slots、
    /// 槽值为 i63 imm 时直返 i64——零 Value 克隆、零 cmp_bool 外调。
    #[inline(always)]
    pub(crate) fn frame_slot_imm(&self, slot: usize) -> Option<i64> {
        if let Some(ts) = &self.top_slots {
            if ts.aliased.get(slot).copied().unwrap_or(false) {
                return None;
            }
            return ts.values.get(slot)?.as_imm_i64();
        }
        let f = self.frames.last()?;
        if f.has_aliased {
            return None;
        }
        f.slots.get(slot)?.as_imm_i64()
    }

    /// 双槽立即数直读（单次 frames.last() 解引用，供 AddSlotSlot /
    /// CmpSlotSlotJump* 热径）。
    #[inline(always)]
    pub(crate) fn frame_slot_imm_pair(&self, a: usize, b: usize) -> Option<(i64, i64)> {
        if let Some(ts) = &self.top_slots {
            if ts.aliased.get(a).copied().unwrap_or(false)
                || ts.aliased.get(b).copied().unwrap_or(false)
            {
                return None;
            }
            let va = ts.values.get(a)?.as_imm_i64()?;
            let vb = ts.values.get(b)?.as_imm_i64()?;
            return Some((va, vb));
        }
        let f = self.frames.last()?;
        if f.has_aliased {
            return None;
        }
        let va = f.slots.get(a)?.as_imm_i64()?;
        let vb = f.slots.get(b)?.as_imm_i64()?;
        Some((va, vb))
    }

    /// Write `value` into slot `slot` of the current frame.  `false` when
    /// the frame is not slot-compiled (or has degraded) — the caller then
    /// takes the name path.  Takes the value by reference: the refcount
    /// bump happens only on the write, so a caller whose fallback consumes
    /// the value pays nothing extra on the attempt.
    /// Whether the compiled local at `slot` is const-marked in the
    /// current frame (the VM's slot stores route such writes to `set_var`,
    /// whose guard owns the can't-set error).  `None` consts — the common
    /// frame — pays one Option probe.
    pub(crate) fn frame_local_is_const(&self, slot: usize, code: &rtcl_parser::ByteCode) -> bool {
        let Some(cs) = self.frames.last().and_then(|f| f.consts.as_ref()) else {
            return false;
        };
        code.locals()
            .get(slot)
            .map(|n| cs.iter().any(|c| c == n))
            .unwrap_or(false)
    }

    pub(crate) fn frame_slot_write(&mut self, slot: usize, value: &Value) -> bool {
        // 顶层 slot 单元（C2'）：ts 写（数组化槽 → 名路径，is-array
        // 错误归属全链）。
        if let Some(ts) = self.top_slots.as_mut() {
            let Some(cell) = ts.values.get_mut(slot) else {
                return false;
            };
            if ts.aliased.get(slot).copied().unwrap_or(false) {
                return false;
            }
            *cell = value.clone();
            return true;
        }
        // A frame that declared constants may not take slot stores at
        // all: the name path owns the barrier (`consts` present is rare;
        // the precise per-slot test lives in `frame_local_is_const`).
        if self.frames.last().is_some_and(|f| f.consts.is_some()) {
            return false;
        }
        let aliased = self
            .frames
            .last()
            .map(|f| f.has_aliased && f.slot_aliased.get(slot).copied().unwrap_or(false))
            .unwrap_or(true);
        if aliased {
            // D-37⑧：链接写（global/upvar 别名）在有 trace 时回落名路径
            // ——set_var 以别名名触发 trace 并承担写后重读语义（tclsh
            // name1=别名名）。被 trace 的帧局部在注册时已移出槽模型，
            // 此处只有链接直写需要拦。move 变体的 Err(value) 就是调用方
            // 名路径的值句柄。
            if self.debug.n_trace_hosts != 0 {
                return false;
            }
            // Global link: write the target directly through the cached
            // canonical key (one probe; creation goes through the name
            // path — the link install seeded the variable, so the hot
            // case is always the hit).
            let key_id = self
                .frames
                .last()
                .and_then(|f| f.link_keys.get(slot))
                .and_then(|k| *k);
            if let Some(key_id) = key_id {
                // A link may target a constant (a `global`/`variable`
                // alias): the name path owns that barrier.
                if self.with_sym_str(key_id, |this, key| {
                    this.const_globals.iter().any(|c| c == key)
                }) {
                    return false;
                }
                if self.with_sym_str(key_id, |this, key| this.global_overwrite(key, &value)) {
                    return true;
                }
                let name = self.frames.last().and_then(|f| {
                    f.slot_table
                        .as_ref()
                        .and_then(|t| t.locals().get(slot).cloned())
                });
                if let Some(name) = name {
                    let _ = self.set_var(&name, value.clone());
                    return true;
                }
            }
            return false;
        }
        match self.frames.last_mut().and_then(|f| f.slots.get_mut(slot)) {
            Some(cell) => {
                *cell = value.clone();
                true
            }
            None => false,
        }
    }

    /// `StoreLocalPop` 单跳合并快径：单次 `frames.last_mut()` 同时完成
    /// `consts.is_none() && !has_aliased` 判定与槽写入（原路径 `frame_local_is_const`
    /// + `frame_slot_write_move` 内部双查共 3 次 `frames.last()` 间接解引用）。
    /// 命中 const/aliased/top_slots/非槽帧时退冷臂 `frame_slot_write_move_slow`。
    #[inline(always)]
    pub(crate) fn frame_slot_write_move_checked(
        &mut self,
        slot: usize,
        value: Value,
        code: &rtcl_parser::ByteCode,
    ) -> core::result::Result<(), Value> {
        // mem_epoch 变量写守卫（census §4.1 族 2，幂等）：槽格寿命跨分派。
        let mut value = value;
        value.promote_if_region();
        if self.top_slots.is_none() {
            if let Some(f) = self.frames.last_mut() {
                if f.consts.is_none() && !f.has_aliased {
                    if let Some(cell) = f.slots.get_mut(slot) {
                        *cell = value;
                        return Ok(());
                    }
                    return Err(value);
                }
            }
        }
        self.frame_slot_write_move_slow(slot, value, code)
    }

    #[cold]
    #[inline(never)]
    fn frame_slot_write_move_slow(
        &mut self,
        slot: usize,
        value: Value,
        code: &rtcl_parser::ByteCode,
    ) -> core::result::Result<(), Value> {
        if self.frame_local_is_const(slot, code) {
            return Err(value);
        }
        self.frame_slot_write_move(slot, value)
    }

    /// The `StoreLocalPop` storage arm: same fast path and delegation
    /// points as [`Self::frame_slot_write`], but the caller's only
    /// remaining handle to `value` moves into the cell — the discarded
    /// result never pays a clone.  `Err(value)` returns that handle to
    /// the caller (which then takes the name path, exactly the `false`
    /// branch of the cloning write).
    pub(crate) fn frame_slot_write_move(
        &mut self,
        slot: usize,
        value: Value,
    ) -> core::result::Result<(), Value> {
        // mem_epoch 变量写守卫（幂等——checked 形已提升过的零成本穿透）。
        let mut value = value;
        value.promote_if_region();
        if let Some(ts) = self.top_slots.as_mut() {
            let Some(cell) = ts.values.get_mut(slot) else {
                return Err(value);
            };
            if ts.aliased.get(slot).copied().unwrap_or(false) {
                return Err(value);
            }
            *cell = value;
            return Ok(());
        }
        // Same const rule as `frame_slot_write`: a frame with declared
        // constants writes through the name path.
        if self.frames.last().is_some_and(|f| f.consts.is_some()) {
            return Err(value);
        }
        let aliased = self
            .frames
            .last()
            .map(|f| f.has_aliased && f.slot_aliased.get(slot).copied().unwrap_or(false))
            .unwrap_or(true);
        if aliased {
            // D-37⑧：链接写（global/upvar 别名）在有 trace 时回落名路径
            // ——set_var 以别名名触发 trace 并承担写后重读语义（tclsh
            // name1=别名名）。被 trace 的帧局部在注册时已移出槽模型，
            // 此处只有链接直写需要拦。
            if self.debug.n_trace_hosts != 0 {
                return Err(value);
            }
            // Global link: write the target directly through the cached
            // canonical key (one probe; creation goes through the name
            // path — the link install seeded the variable, so the hot
            // case is always the hit).
            let key_id = self
                .frames
                .last()
                .and_then(|f| f.link_keys.get(slot))
                .and_then(|k| *k);
            if let Some(key_id) = key_id {
                // Constant link target: leave the value to the name path.
                if self.with_sym_str(key_id, |this, key| {
                    this.const_globals.iter().any(|c| c == key)
                }) {
                    return Err(value);
                }
                if self.with_sym_str(key_id, |this, key| this.global_overwrite(key, &value)) {
                    return Ok(());
                }
                let name = self.frames.last().and_then(|f| {
                    f.slot_table
                        .as_ref()
                        .and_then(|t| t.locals().get(slot).cloned())
                });
                if let Some(name) = name {
                    let _ = self.set_var(&name, value);
                    return Ok(());
                }
            }
            return Err(value);
        }
        match self.frames.last_mut().and_then(|f| f.slots.get_mut(slot)) {
            Some(cell) => {
                *cell = value;
                Ok(())
            }
            None => Err(value),
        }
    }

    /// `lappend` on a frame slot's list — the compiled-op fast path.
    /// Appends `value` to the slot's list in place when every guard the
    /// real `lappend` enforces holds: no traces, not aliased/linked, the
    /// cell holds a list rep.  `false` = take the dispatched command
    /// (creation, string-rep parse, link write-through — its exact
    /// semantics).
    pub(crate) fn lappend_slot_fast(&mut self, slot: usize, value: &Value) -> bool {
        if self.debug.n_trace_hosts != 0 {
            return false;
        }
        // 顶层 slot 单元（C2'）：ts 读改写——**仅 list rep 直推**。
        // unset/string-rep 槽一律回落名路径（边界 invalidate 后全局是
        // 最新——lappend 的 CREATE 从零建表会丢全局累积元素，while
        // llength 恒 1 死循环实证）；名路径读写全局后槽保持 unset，
        // 下一次 LoadLocal 再拉回 ✓。
        if let Some(ts) = self.top_slots.as_mut() {
            let Some(cell) = ts.values.get_mut(slot) else {
                return false;
            };
            if ts.aliased.get(slot).copied().unwrap_or(false) {
                return false; // 链接退化 → 名路径（链接语义归属）
            }
            if cell.is_unset() {
                return false; // invalidate 后：全局是最新 → 名路径
            }
            if let Some(items) = cell.as_list_mut() {
                let mut v = value.clone();
                v.promote_if_region();
                items.push(v);
                return true;
            }
            return false; // string rep：名路径（严格解析错误归属）
        }
        let Some(f) = self.frames.last_mut() else {
            return false;
        };
        if f.consts.is_some() || f.has_aliased && f.slot_aliased.get(slot).copied().unwrap_or(false)
        {
            return false;
        }
        let Some(cell) = f.slots.get_mut(slot) else {
            return false;
        };
        if cell.is_unset() {
            return false; // unset: creation is the dispatched command's job
        }
        let Some(items) = cell.as_list_mut() else {
            return false; // non-list rep: the strict parse owns the errors
        };
        let mut v = value.clone();
        v.promote_if_region();
        items.push(v);
        true
    }

    /// `incr` on a frame slot, mutating the int rep in place
    /// (the slot analogue of [`Interp::incr_var_fast`]; `None` falls back
    /// to the real `incr`, which owns creation and the exact errors).
    #[inline(always)]
    pub(crate) fn frame_slot_incr(&mut self, slot: usize, amount: i64) -> Option<Value> {
        if self.debug.n_trace_hosts != 0 {
            return None;
        }
        if self.top_slots.is_none() {
            let f = self.frames.last_mut()?;
            if !f.has_aliased && f.consts.is_none() {
                let cell = f.slots.get_mut(slot)?;
                if let Some(cur) = cell.as_imm_i64() {
                    let next = cur.checked_add(amount)?;
                    if cell.try_set_imm_i64(next) {
                        return Some(Value::from_imm(next));
                    }
                }
                if cell.is_unset() {
                    return None;
                }
                let current = cell.as_int()?;
                let next = current.checked_add(amount)?;
                cell.set_int_rep(next);
                return Some(cell.clone());
            }
        }
        self.frame_slot_incr_slow(slot, amount)
    }

    /// 丢弃结果形 `incr`（`ForNextIncrLocal` / `IncrLocalPop` /
    /// `BeginCmdIncrLocalPop`）：原地改写 i63 imm，免返回克隆；非立即数慢路径外提。
    #[inline(always)]
    pub(crate) fn frame_slot_incr_discard(&mut self, slot: usize, amount: i64) -> bool {
        if self.debug.n_trace_hosts == 0 && self.top_slots.is_none() {
            if let Some(f) = self.frames.last_mut() {
                if !f.has_aliased && f.consts.is_none() {
                    if let Some(cell) = f.slots.get_mut(slot) {
                        if let Some(cur) = cell.as_imm_i64() {
                            if let Some(next) = cur.checked_add(amount) {
                                if cell.try_set_imm_i64(next) {
                                    return true;
                                }
                            }
                        }
                    }
                }
            }
        }
        self.frame_slot_incr_discard_slow(slot, amount)
    }

    #[cold]
    #[inline(never)]
    fn frame_slot_incr_discard_slow(&mut self, slot: usize, amount: i64) -> bool {
        if self.debug.n_trace_hosts != 0 {
            return false;
        }
        if self.top_slots.is_none() {
            let Some(f) = self.frames.last_mut() else {
                return false;
            };
            if !f.has_aliased {
                let Some(cell) = f.slots.get_mut(slot) else {
                    return false;
                };
                if cell.is_unset() {
                    return false;
                }
                let Some(current) = cell.as_int() else {
                    return false;
                };
                let Some(next) = current.checked_add(amount) else {
                    return false;
                };
                cell.set_int_rep(next);
                return true;
            }
        }
        self.frame_slot_incr_slow(slot, amount).is_some()
    }

    /// `incr <slot> $<amt_slot>` 合并单跳快径：单次 `frames.last_mut()` 同时
    /// 读立即数增量与原地改写目标槽——免 `load_local_value` 克隆、免
    /// `bignum::int_rep` 外调与 `IntRep` 大返回、免 `set_int_rep` 外调。
    #[inline(always)]
    pub(crate) fn frame_slot_incr_local(&mut self, slot: usize, amt_slot: usize) -> Option<Value> {
        if self.debug.n_trace_hosts != 0 {
            return None;
        }
        if self.top_slots.is_none() {
            let f = self.frames.last_mut()?;
            if !f.has_aliased {
                let amt = f.slots.get(amt_slot)?.as_imm_i64()?;
                let cell = f.slots.get_mut(slot)?;
                if let Some(cur) = cell.as_imm_i64() {
                    let next = cur.checked_add(amt)?;
                    if cell.try_set_imm_i64(next) {
                        return Some(Value::from_imm(next));
                    }
                }
            }
        }
        None
    }

    #[cold]
    #[inline(never)]
    fn frame_slot_incr_slow(&mut self, slot: usize, amount: i64) -> Option<Value> {
        if let Some(ts) = self.top_slots.as_mut() {
            let cell = ts.values.get_mut(slot)?;
            if cell.is_unset() || ts.aliased.get(slot).copied().unwrap_or(false) {
                return None;
            }
            if let Some(cur) = cell.as_imm_i64() {
                let next = cur.checked_add(amount)?;
                if cell.try_set_imm_i64(next) {
                    return Some(Value::from_imm(next));
                }
            }
            let current = cell.as_int()?;
            let next = current.checked_add(amount)?;
            cell.set_int_rep(next);
            return Some(cell.clone());
        }
        {
            // D1 步骤 1/5：全局链接臂——f 的借用先收口（键拷出），
            // arena 权威格单次施加。
            let aliased = self
                .frames
                .last()
                .map(|f| f.has_aliased && f.slot_aliased.get(slot).copied().unwrap_or(false))
                .unwrap_or(false);
            if aliased {
                let key_id = self
                    .frames
                    .last()
                    .and_then(|f| f.link_keys.get(slot))
                    .and_then(|k| *k)?;
                // A constant link target: the name path owns that barrier.
                if self.with_sym_str(key_id, |this, key| {
                    this.const_globals.iter().any(|c| c == key)
                }) {
                    return None;
                }
                return self
                    .with_sym_str(key_id, |this, key| {
                        this.global_cell(key, |cell| {
                            let current = cell.as_int()?;
                            let next = current.checked_add(amount)?;
                            cell.set_int_rep(next);
                            Some(cell.clone())
                        })
                    })
                    .flatten();
            }
            if self.frames.last().is_some_and(|f| f.consts.is_some()) {
                return None;
            }
        }
        let cell = self.frames.last_mut()?.slots.get_mut(slot)?;
        if cell.is_unset() {
            return None;
        }
        let current = cell.as_int()?;
        // Overflow（含 bignum 现值）属于真 `incr`——cmd_incr 的
        // BigInt 精确和（D5：9.1 任意精度默认，不回绕）。
        let next = current.checked_add(amount)?;
        cell.set_int_rep(next);
        Some(cell.clone())
    }

    /// Degrade `frames[frame_idx]` back to the name-keyed store — but
    /// only when `name` actually lives in its slot table (otherwise the
    /// exceptional structure being installed coexists with the slots
    /// fine, and the frame keeps its fast paths).  Slot values migrate in
    /// slot order: params first, then `set`-discovered names in
    /// compilation order — the same sequence in which the tree-walk
    /// inserts them at runtime, so hash iteration order (and anything
    /// derived from it after a later degrade) matches too.
    pub(crate) fn degrade_frame_local(&mut self, frame_idx: usize, name: &str) {
        let base = super::util::strip_paren(name);
        let Some(f) = self.frames.get_mut(frame_idx) else {
            return;
        };
        if f.slots.is_empty() || f.slot_index_of(base).is_none() {
            return;
        }
        if let Some(table) = f.slot_table.take() {
            for (i, name) in table.locals().iter().enumerate() {
                if let Some(cv) = f.slots.get_mut(i) {
                    if !cv.is_unset() {
                        let taken = std::mem::replace(cv, Value::unset());
                        // D1 步骤 2：名键面落 vt（权威）；序位语义与旧
                        // 「map-insert-new + 日志查重」逐字同（vt land_value
                        // 单探测）。
                        frame_local_insert(f, name.clone(), taken);
                    }
                }
            }
        }
        f.slots.clear();
        f.slot_aliased.clear();
        f.link_keys.clear();
        f.has_aliased = false;
    }

    /// Link-only aliasing of ONE slot: move the cell's value into
    /// `locals` and mark the slot aliased, so slot ops on that name defer
    /// to the name path (which resolves the link) while every OTHER slot
    /// keeps its compiled fast path.  Used by `upvar` / `global` /
    /// `variable` — the links a hot method body re-installs per call —
    /// where the old whole-frame flush demoted every variable of the
    /// frame to name-keyed lookups.  Traces / array-ification / unset
    /// keep [`Self::degrade_frame_local`]'s wholesale flush (their
    /// storage-kind change is frame-wide by nature, and they are cold).
    pub(crate) fn degrade_frame_link(
        &mut self,
        frame_idx: usize,
        name: &str,
        link: &crate::interp::UpvarLink,
    ) {
        self.degrade_frame_link_at(frame_idx, name, None, link)
    }

    /// [`Self::degrade_frame_link`] with a precomputed slot index (the OO
    /// dispatcher's prelink knows it from the compiled body's locals
    /// table, and the frame it installs into is that same body's — the
    /// scan is skipped; a stale/foreign index falls back).
    pub(crate) fn degrade_frame_link_at(
        &mut self,
        frame_idx: usize,
        name: &str,
        slot: Option<u32>,
        link: &crate::interp::UpvarLink,
    ) {
        degrade_frame_link_inner(&mut self.frames, frame_idx, name, slot, link);
    }

    pub(crate) fn degrade_frame_link_sym(
        &mut self,
        frame_idx: usize,
        name: perf_guard::SymId,
        slot: Option<u32>,
        link: &crate::interp::UpvarLink,
    ) {
        let name_s = self.syms.borrow().get(name).to_string();
        degrade_frame_link_inner(&mut self.frames, frame_idx, &name_s, slot, link);
    }
}

fn degrade_frame_link_inner(
    frames: &mut [Box<CallFrame>],
    frame_idx: usize,
    name: &str,
    slot: Option<u32>,
    link: &crate::interp::UpvarLink,
) {
    let base = super::util::strip_paren(name);
    let Some(f) = frames.get_mut(frame_idx) else {
        return;
    };
    if f.slots.is_empty() {
        return;
    }
    let i = match slot {
        Some(s) if (s as usize) < f.slots.len() => {
            debug_assert_eq!(
                f.slot_table
                    .as_ref()
                    .and_then(|t| t.locals().get(s as usize))
                    .map(|l| l.as_str()),
                Some(base),
                "prelink slot must name the same local"
            );
            s as usize
        }
        _ => match f.slot_index_of(base) {
            Some(i) => i,
            None => return,
        },
    };
    if !f.slots[i].is_unset() {
        let taken = std::mem::replace(&mut f.slots[i], Value::unset());
        // D1 步骤 2：名键面落 vt（degrade_frame_local 同款单探测）。
        frame_local_insert(f, base.to_string(), taken);
    }
    if f.slot_aliased.len() != f.slots.len() {
        f.slot_aliased.clear();
        f.slot_aliased.resize(f.slots.len(), false);
    }
    f.slot_aliased[i] = true;
    f.has_aliased = true;
    // Global links get the direct-key fast path: slot ops on this
    // name resolve through ONE globals probe with the canonical key
    // (frame/dead links keep None — their name paths handle the
    // indirection).
    if f.link_keys.len() != f.slots.len() {
        f.link_keys.clear();
        f.link_keys.resize(f.slots.len(), None);
    }
    f.link_keys[i] = match link {
        // Target key is already an interned 4-byte `SymId` (zero Rc<str>, zero hash).
        crate::interp::UpvarLink::Global(g) => Some(*g),
        _ => None,
    };
}

impl Interp {
    /// Frame-local names in tclsh's listing order, read straight off the
    /// slot storage — the frame is NOT degraded (the old
    /// `degrade_frame_all` on every listing demoted each proc frame that
    /// ever asked for one to the name-keyed store for the rest of its
    /// life, for nothing: the slots plus the compiled locals table are a
    /// complete view on their own).
    pub(crate) fn list_frame_locals(&self, include_links: bool) -> Vec<String> {
        match self.var_frame_idx() {
            Some(i) => self.list_frame_locals_at(i, include_links),
            None => Vec::new(),
        }
    }

    /// [`Self::list_frame_locals`] for an arbitrary frame (`info frame`
    /// takes a level).  The order is tclsh's `AppendLocals`: the compiled
    /// locals first — in the slot table's order, parameters first, an
    /// undefined one not listed — then the frame's dynamic (hash) table,
    /// replayed through the Tcl hash mechanics over the creation log.
    /// A `global`/`upvar`/`variable` link is a hash-table entry, so with
    /// `include_links` it sorts among the dynamic names by hash — never
    /// with the compiled section.
    pub(crate) fn list_frame_locals_at(&self, idx: usize, include_links: bool) -> Vec<String> {
        let Some(frame) = self.frames.get(idx) else {
            return Vec::new();
        };
        // Any kind of upvar link is a link: `info locals` skips it
        // (tclsh `TclIsVarLink`), `info vars`/`info frame` list it.
        let linked = |name: &str| frame.upvar_contains(&self.syms, name);
        let hidden = |name: &str| {
            frame
                .hide_local
                .is_some_and(|h| self.syms.borrow().lookup(name) == Some(h))
        };
        let mut names: Vec<String> = Vec::new();
        // 1. Compiled locals, in the slot table's order.  Listed while a
        //    value is attached: the slot cell, an aliased slot's
        //    name-keyed cell, an array container, or (in a non-slot
        //    frame — tree walk, degraded unit) the plain map entry.
        let compiled: &[String] = frame.compiled.as_ref().map(|t| t.locals()).unwrap_or(&[]);
        for (i, name) in compiled.iter().enumerate() {
            if hidden(name) || (!include_links && linked(name)) {
                continue;
            }
            let exists = if frame.has_aliased && frame.slot_aliased.get(i).copied().unwrap_or(false)
            {
                // Link-aliased slot: the cell moved to the name-keyed
                // store (`degrade_frame_link_at`); the link itself is
                // the existence (tclsh lists `global nosuch` with no
                // value at all).
                frame_local_contains(frame, name.as_str())
                    || frame.upvar_contains(&self.syms, name.as_str())
            } else {
                match frame.slots.get(i) {
                    Some(v) => !v.is_unset(),
                    // Name-keyed frame (tree walk / degraded unit): the
                    // map holds what exists, and a link exists by itself.
                    None => {
                        frame_local_contains(frame, name.as_str())
                            || frame_local_is_array(frame, name.as_str())
                            || frame.upvar_contains(&self.syms, name.as_str())
                    }
                }
            };
            if exists {
                names.push(name.clone());
            }
        }
        // 2. The frame's dynamic table: replay the creation log through
        //    the Tcl hash mechanics.  Array elements live in their
        //    array's own table, never in the frame's, and compiled-local
        //    names list in the compiled section (a recreated one returns
        //    to its old place) — both stay out of the replay, which must
        //    otherwise see the same population tclsh's table held
        //    (rebuild thresholds are entry-counted).  A link with
        //    nothing to mirror is a table entry all the same (logged at
        //    link time), and the link filter applies to the replayed
        //    output, not to the replayed population.
        //    D1 步骤 5：日志重放保留为 release 直列源（T3 语义红线：
        //    链接条目只入日志不入 vt，槽表序+建名序逐字节——vt 插入序
        //    单独承载需合流链接条目，迁移期对拍已证两序等价；重放源
        //    留任 + 见 BASELINE 记账）。
        let is_compiled: crate::interp::varmap::FxHashedSet<&str> =
            compiled.iter().map(|s| s.as_str()).collect();
        let in_table =
            |k: &str| frame_local_contains(frame, k) || frame.upvar_contains(&self.syms, k);
        let dyn_keys: Vec<&str> = frame
            .locals_order
            .iter()
            .map(|s| s.as_str())
            .filter(|k| !is_array_element_name(k) && !is_compiled.contains(k) && in_table(k))
            .collect();
        for k in tclhash::tcl_order(dyn_keys) {
            if include_links || !linked(k) {
                names.push(k.to_string());
            }
        }
        names
    }

    /// [`Self::degrade_frame_local`] on the current frame (no-op at the
    /// global level, where there is nothing to degrade).
    pub(crate) fn degrade_frame_local_here(&mut self, name: &str) {
        if let Some(i) = self.var_frame_idx() {
            self.degrade_frame_local(i, name);
        }
    }

    /// Resolve the owning scope of a variable name (upvar links followed).
    fn resolve_loc(&self, name: &str) -> VarLoc {
        if let Some(gname) = Self::split_global(name) {
            // Leading `::` is absolute: the canonical key addresses the
            // arena entry directly——链接随链解析（oracle 语义 ①：绝对
            // 名落到链接 Var 即跟随——9.1 tcltest Option 机制钉形：
            // $::tt::temporaryDirectory 读经链接落 Opt(-tmpdir)）。
            return VarLoc::Global(self.follow_flat_key(gname));
        }
        if let Some(idx) = self.var_frame_idx() {
            // X6（tclsh TclObjLookupVar 帧语境律，2026-12-07）：含 ::
            // 的名字恒走命名空间解析（相对 current ns——proc 帧即定义
            // ns），帧链接表只承载局部名、限定名不作 compiledLocal。
            // unset/array/trace 的位置解析同源（set/get 自有的 ns_sep
            // 路由与此对齐；oracle：proc 内 `unset ns::v` 直达 ns 变量
            // ——N5.5 钉形）。
            if name.contains("::") {
                return VarLoc::Global(self.follow_flat_key(self.canonical_global(name)));
            }
            let frame = &self.frames[idx];
            if let Some(link) = frame.upvar_get(&self.syms, name) {
                return match link {
                    UpvarLink::Global(gname) => VarLoc::Global(
                        self.follow_flat_key(self.syms.borrow().get(*gname).to_string()),
                    ),
                    UpvarLink::Frame {
                        frame_index,
                        var_name,
                    } => VarLoc::Frame(*frame_index, *var_name),
                    // A dead link reads (and exists) against the alias's
                    // seeded local copy; writes are rejected in set_var.
                    UpvarLink::Dead { .. } => {
                        VarLoc::Frame(idx, self.syms.borrow_mut().intern(name))
                    }
                };
            }
            return VarLoc::Frame(idx, self.syms.borrow_mut().intern(name));
        }
        // No proc variable frame: the current namespace's own table —
        // Tcl 9 resolved the bare name with TCL_NAMESPACE_ONLY whenever
        // the current namespace is not :: (tclVar.c
        // TclLookupSimpleVar), so there is no fallback to the :: table.
        // Everything that asks where a variable lives goes through
        // here, so the array commands and the trace tables follow the
        // same single rule.
        VarLoc::Global(self.follow_flat_key(self.canonical_global(name)))
    }

    /// 解析平键的链接落点（C1 链接 Var 化，2026-12-06）：别名 = 根表
    /// 条目上的链接记录（[`vararena::Var::link`]——oracle
    /// `Var.linkPtr`），本函数 = 链接链跟随的咽喉（六张链接旁表与旧
    /// redirect 改写名目已退役——旁表改写时代的
    /// 「来源标记判据」「陈旧别名跨案泄漏」面构造性不可能：链接只在
    /// 别名条目上存在，解析落到链接 Var 即跟随 = oracle 语义 ①）。
    pub(crate) fn follow_flat_key(&self, key: String) -> String {
        self.link_follow(&key).unwrap_or(key)
    }

    /// 跟随平键的链接链（逐跳 `Var::link`）。键不带链接 → `None`。
    /// 链在安装点随链解析至末链（无环构造），跳数上限是安全网。
    pub(crate) fn link_follow(&self, key: &str) -> Option<String> {
        let mut cur = key.to_string();
        let mut followed = false;
        for _ in 0..32 {
            match self.var_arena.root().link_of(&cur) {
                Some(next) => {
                    cur = self.syms.borrow().get(next).to_string();
                    followed = true;
                }
                None => break,
            }
        }
        followed.then_some(cur)
    }

    /// Whether the :: table has an entry for the bare global `key`, with
    /// a value or without.  One without a value is there from the moment
    /// a trace is put on the variable (D1 步骤 4 的注册宿主占位) or
    /// the `variable` command declares it in `::`; tclsh keeps such a Var
    /// undefined but present.  Asked by the valueless-entry errorCode
    /// probe for bare names at the :: level: reads and `info exists` of
    /// a valueless entry still miss.
    fn global_entry_exists(&self, key: &str) -> bool {
        if self.global_has(key) {
            return true;
        }
        if key.contains('(') || key.contains("::") {
            return false;
        }
        self.global_is_undefined(key)
            || self
                .ns
                .namespaces
                .get("::")
                .is_some_and(|i| i.variables.contains(key))
    }

    /// The same for a key known to be a scalar of the :: table — the
    /// target of a proc's `global` or `upvar #0` link.
    pub(crate) fn note_global_key(&mut self, key: &str) {
        if !key.contains('(') && !key.contains("::") && !self.global_has(key) {
            self.global_note_phantom(key);
        }
    }

    /// tclsh：`global`/`upvar #0` 链接只在链接存活期间保住目标的未定义
    /// Var——链接随帧消亡时，仍无值的目标连条目一起离表（d27 p21：proc
    /// 返回后再读 `::gx` 是普通 LOOKUP miss，不是 READ）。帧弹出前对
    /// 本帧的 Global 链接调用；仍被其他存活帧链接的目标留下。
    /// D1 步骤 5 决策：**保留**为过程（非数据面收编）——keep-alive
    /// 语义需要「目标被哪些帧链接」的扇入记账，Var.link 是链接*目标*
    /// 指针而非引用计数；UNDEFINED 位 + upvars 扫描已零平行存储地实现
    /// 同语义（步骤 4 的 trace 感知臂保留）。
    pub(crate) fn drop_frame_global_links(&mut self, frame_idx: usize) {
        let mut keys: Vec<String> = Vec::new();
        if let Some(f) = self.frames.get(frame_idx) {
            for link in f.upvars.values() {
                if let UpvarLink::Global(g) = link {
                    // 无值才谈得上瞬态条目；不在 phantom 表的键没有要
                    // 清的东西（有值的变量本来就该留下）。
                    if !self.global_has(self.syms.borrow().get(*g))
                        && self.global_is_undefined(self.syms.borrow().get(*g))
                        // Aliases are namespace variables in their own right
                        // (tnode/Var.link): only the *unlinked* placeholder
                        // a `global` made is transient.  Dropping a linked
                        // entry destroys a namespace-level `upvar 0` alias
                        // that outlives the frame (oo-3.5a).
                        && self.var_arena.root().link_of(self.syms.borrow().get(*g)).is_none()
                        && !keys.iter().any(|k| k == self.syms.borrow().get(*g))
                    {
                        keys.push(self.syms.borrow().get(*g).to_string());
                    }
                }
            }
        }
        for k in keys {
            let still_linked = self.frames.iter().enumerate().any(|(i, f)| {
                i != frame_idx
                    && f.upvars.values().any(|l| {
                        matches!(
                            l,
                            UpvarLink::Global(g)
                                if self.syms.borrow().get(*g) == k.as_str()
                        )
                    })
            });
            if still_linked {
                continue;
            }
            // D1 步骤 4：链接目标仍承载 trace 注册时只撤 UNDEFINED 位、
            // 条目随 trace 留存（旧形：phantom 位随链接离场、trace 记录
            // 独立存活——值less 可见性与 trace 存活性分别复刻）。
            let traced = self
                .var_arena
                .root()
                .get(&k)
                .is_some_and(|v| v.traces.is_some());
            if traced {
                self.trace_host_relax(&k);
            } else if self.key_is_ns_declared(&k) {
                // `variable` 声明的 keep-alive（C1：判据 = 声明集
                // `NamespaceInfo.variables` 声明集——旁表已退役）：ns
                // 变量随帧退出存续（oracle
                // 9.1 tcltest Option 机制钉形——Option proc 的 upvar 链
                // 接临时指向 temporaryDirectory，proc 返回后
                // ::tcltest::temporaryDirectory 本体留存）。
                continue;
            } else {
                self.global_forget_phantom(&k);
            }
        }
    }

    /// 平键是否为其宿主 ns 的 `variable` 声明变量（keep-alive 判据——
    /// oracle 的 NSPVAR 位面：声明的 ns Var 存续到 ns 销毁/unset）。
    /// 根键（无 `::`）查 `::` 的声明集。
    fn key_is_ns_declared(&self, key: &str) -> bool {
        let ns_full = match key.rfind("::") {
            Some(pos) => format!("::{}", &key[..pos]),
            None => "::".to_string(),
        };
        self.ns
            .namespaces
            .get(&ns_full)
            .map(|info| info.variables.contains(key))
            .unwrap_or(false)
    }

    /// Dead-link write check (tclsh 8.6.17): only WRITES through an alias
    /// whose target was destroyed error; reads/`info exists`/unset keep the
    /// pre-deletion behavior against the seeded local copy.  Returns
    /// `Some(is_element_error)` when the write must fail.
    /// C1 链接 Var 化：eval 级死链由解析面派生——链接链落点的目标条目
    /// 缺席且目标宿主 ns 已删（死链旁表退役，由本判定派生）。目标仅 unset（ns
    /// 仍在）→ 非「死链」——写随链接在目标键上重建（trv_p11
    /// upvar-scalar-unset-then-write 钉形）；元素目标宿主亡 → 元素死链
    /// （var-1.17 面不重建）。
    fn dead_link_error(&self, name: &str) -> Option<bool> {
        // Every `set_var` pays this first: nothing linked (the common
        // case) means nothing can be dead — skip the paren scan AND the
        // upvar hash probe entirely.
        if let Some(frame) = self.var_frame() {
            if frame.upvars.is_empty() {
                return None;
            }
            let base = super::util::strip_paren(name);
            match frame.upvar_get(&self.syms, base) {
                Some(UpvarLink::Dead { array, .. }) => Some(*array),
                _ => None,
            }
        } else {
            if self.var_arena.root().link_count() == 0 {
                return None;
            }
            let key = self.canonical_global(super::util::strip_paren(name));
            let target = self.link_follow(&key)?;
            if self.var_arena.root().get(&target).is_some() {
                return None;
            }
            if let Some((base_key, _)) = split_array_ref(&target) {
                // 元素目标：宿主数组亡 = 元素死链（写不得重建——oracle
                // var-1.17）；宿主在（可能只是元素 unset）→ 非死链。
                let host_dead = !self.global_is_array(&base_key);
                return host_dead.then_some(true);
            }
            // 标量目标：条目缺席 = 宿主 ns 已删（ns 在席的 unset 不摘
            // 链接目标键的 ns——写会经 global_insert 重建）。
            let ns_gone = !self.eval_link_target_ns_exists(&target);
            ns_gone.then_some(false)
        }
    }

    /// 链接目标平键的宿主 ns 存在判定（死链派生面）。根键（无 `::`）
    /// 恒在席；ns 前缀按「键剥尾段」反查 `namespaces`。
    fn eval_link_target_ns_exists(&self, key: &str) -> bool {
        let Some(pos) = key.rfind("::") else {
            return true;
        };
        self.ns
            .namespaces
            .contains_key(&format!("::{}", &key[..pos]))
    }

    /// Is the variable at `loc` an array?  (Authoritative registry; the
    /// empty base-key value is only an enumeration marker.)
    fn loc_is_array(&self, loc: &VarLoc) -> bool {
        match loc {
            VarLoc::Global(n) => self.global_is_array(n),
            // D1 步骤 2：数组基位走 vt（frame_local_is_array——T7 成本
            // 形保持）。
            VarLoc::Frame(i, n) => self
                .frames
                .get(*i)
                .map(|f| frame_local_is_array(f, self.syms.borrow().get(*n)))
                .unwrap_or(false),
        }
    }

    /// Does a variable slot exist at `loc` at all (scalar marker, array
    /// marker, or otherwise)?
    fn loc_base_exists(&self, loc: &VarLoc) -> bool {
        match loc {
            VarLoc::Global(n) => self.global_has(n),
            VarLoc::Frame(i, n) => self
                .frames
                .get(*i)
                .map(|f| {
                    // D1 步骤 2：在席判定走 vt（frame_local_contains）。
                    frame_local_contains(f, self.syms.borrow().get(*n))
                        || f.slot_value(self.syms.borrow().get(*n)).is_some()
                })
                .unwrap_or(false),
        }
    }

    // -- D1 步骤 3：元素直访（loc 域分派——免平键构建/再拆）--------

    /// X6（oracle upvar-8.8 钉形族，2026-12-07）：基经链接解析到
    /// **元素**键（含 '('——`upvar x(a) b` 的 b）再作数组访问 =
    /// 元素不可数组化，统一 `… "b(2)": variable isn't array`
    /// （TCL LOOKUP VARNAME）。原形把元素键当宿主标记/直插——
    /// loc/global 两层键形不对称，array-host expect 用户可达
    /// （upvar.test panic 根因）。纯函数（读路径在 &self 语境——
    /// errorCode 由 &mut 调用方补设）。
    fn elem_alias_array_err(base_key: &str, name: &str, verb: &str) -> Option<(String, String)> {
        base_key.contains('(').then(|| {
            let base = name.split('(').next().unwrap_or(name).to_string();
            (
                base,
                format!("can't {} \"{}\": variable isn't array", verb, name),
            )
        })
    }

    /// 元素读（loc 域）：宿主 Var 子表直取（省平键构建）。
    fn loc_elem_get(&self, loc: &VarLoc, index: &str) -> Option<&Value> {
        let v = match loc {
            VarLoc::Global(n) => self
                .var_arena
                .root()
                .get(n)
                .filter(|v| v.is_array())
                .and_then(|v| v.elements())
                .and_then(|t| t.get(index))
                .filter(|v| v.has_value())
                .map(|v| &v.value),
            VarLoc::Frame(i, n) => self
                .frames
                .get(*i)
                .and_then(|f| f.vt.get(self.syms.borrow().get(*n)))
                .filter(|v| v.is_array())
                .and_then(|v| v.elements())
                .and_then(|t| t.get(index))
                .filter(|v| v.has_value())
                .map(|v| &v.value),
        };
        v
    }

    /// 元素插入（loc 域）：子表 land_element（计数/历史随新建在咽喉
    /// 内）。返回是否新建。
    fn loc_elem_insert(&mut self, loc: &VarLoc, index: &str, value: Value) -> bool {
        match loc {
            VarLoc::Global(n) => self.global_elem_insert(n, index, value),
            VarLoc::Frame(i, _) => match self.frames.get_mut(*i) {
                Some(f) => frame_elem_insert(f, loc.base_name(&self.syms.borrow()), index, value),
                None => false,
            },
        }
    }

    /// 元素摘除（loc 域）：子表 remove + 计数 −1（咽喉内）。返回摘除
    /// 前是否在席。
    fn loc_elem_remove(&mut self, loc: &VarLoc, index: &str) -> bool {
        let removed = match loc {
            VarLoc::Global(n) => self
                .var_arena
                .root_mut()
                .get_mut(n)
                .filter(|v| v.is_array())
                .and_then(|var| {
                    var.elements
                        .as_deref_mut()
                        .and_then(|t| t.remove(index))
                        .map(|x| x.value)
                })
                .is_some(),
            VarLoc::Frame(i, _) => match self.frames.get_mut(*i) {
                Some(f) => frame_elem_remove(f, loc.base_name(&self.syms.borrow()), index),
                None => false,
            },
        };
        if removed {
            match loc {
                VarLoc::Global(n) => self.global_elem_bump(n, -1),
                VarLoc::Frame(i, n) => {
                    if let Some(f) = self.frames.get_mut(*i) {
                        if let Some(var) = f.vt.get_mut(self.syms.borrow().get(*n)) {
                            var.elem_count = var.elem_count.saturating_sub(1);
                        }
                    }
                }
            }
        }
        removed
    }

    /// Insert a flat key in the scope owning `loc`; returns whether the
    /// key was NEW (callers drop a prior existence probe with it).
    fn loc_insert(&mut self, loc: &VarLoc, key: String, value: Value) -> bool {
        match loc {
            VarLoc::Global(_) => self.global_insert(key, value),
            VarLoc::Frame(i, _) => match self.frames.get_mut(*i) {
                Some(f) => frame_local_insert(f, key, value),
                None => false,
            },
        }
    }

    /// Mark the variable at `loc` as an array.
    fn loc_mark_array(&mut self, loc: &VarLoc) {
        // Container generation bump (see loc_remove_array): recreation
        // counts as a container change for in-flight `array get` reads.
        self.array_generation = self.array_generation.wrapping_add(1);
        match loc {
            VarLoc::Global(n) => {
                // D1 步骤 1：arena 位 + 计数（(Re)creation 从 0 起数
                // ——P5）。
                self.global_mark_array(n, Some(0));
            }
            VarLoc::Frame(i, n) => {
                if let Some(f) = self.frames.get_mut(*i) {
                    // D1 步骤 2/3：数组基位走 vt（frame_local_mark_array
                    // ——权威位 + 计数 + 子表）。
                    frame_local_mark_array(f, self.syms.borrow().get(*n));
                }
            }
        }
    }

    /// 元素别名写/删的落点解析形 env 同步（hl = resolve 后的落点）。
    #[cfg(feature = "env")]
    fn env_sync_resolved(&mut self, hl: &VarLoc, ti: &str, value: Option<&Value>) {
        match hl {
            VarLoc::Global(b) => {
                if b.trim_start_matches(':') == "env" {
                    self.env_proc_sync(b, ti, value);
                }
            }
            VarLoc::Frame(_, n) => {
                let nm = self.syms.borrow().get(*n).to_string();
                if nm.trim_start_matches(':') == "env" {
                    self.env_proc_sync(&nm, ti, value);
                }
            }
        }
    }

    /// `$env` 镜像同步（B2 登记项，E1 批）：env 数组元素 set/unset 直通
    /// 进程环境——tclsh 的 env 写落 putenv/unsetenv，exec / open |cmd
    /// 的子进程即时可见（oracle 钉形：set 后 printenv 可见、空值也算
    /// "已设置"；unset 后子进程不可见）。非法键/值（空键、含 '=' 或
    /// NUL）Rust 会 panic——静默跳过，tcl 端数组语义不变。
    #[cfg(feature = "env")]
    fn env_proc_sync(&mut self, base: &str, index: &str, value: Option<&Value>) {
        // 本 interp 已 detach（`unset env` 断开管理——env-5.2）：不再
        // 同步进程环境。
        if self.env_detached {
            return;
        }
        // `::env` 限定名 = 同一全局数组（oracle 同步面——clock-38.x 的
        // env(TZ) 切换依赖进程环境落位）。
        if base.trim_start_matches(':') != "env" {
            return;
        }
        let sane = !index.is_empty()
            && !index.bytes().any(|b| b == b'=' || b == 0)
            && value.map_or(true, |v| !v.as_str().bytes().any(|b| b == 0));
        if !sane {
            return;
        }
        match value {
            Some(v) => std::env::set_var(index, v.as_str()),
            None => std::env::remove_var(index),
        }
    }

    /// 非 env 构建桩：无进程环境可同步（wasm）。
    #[cfg(not(feature = "env"))]
    fn env_proc_sync(&mut self, _base: &str, _index: &str, _value: Option<&Value>) {}

    /// env 元素读的 environ 权威面（tclEnv.c EnvTraceProc 的 READ 臂对
    /// 应物：读 trace 每发都回拉 environ 并物化——子 interp 的 env 写
    /// 经 putenv 后父/兄弟 interp 的元素读即时可见，env.test 1.1/5.3/
    /// 5.4/7.7 钉形）。environ 无此键 → `can't read "env(k)": no such
    /// variable`（trace 文本包成读错——tclsh 逐字）。None = 非 env 元
    /// 素（正常变量链）。
    #[cfg(feature = "env")]
    fn env_element_read(&mut self, name: &str) -> Option<Result<Value>> {
        // 本 interp 已 detach（`unset env` 断开管理——env-5.2）：纯本地面。
        if self.env_detached {
            return None;
        }
        let (base, idx) = crate::interp::util::split_array_ref(name)?;
        if base.trim_start_matches(':') != "env" {
            return None;
        }
        // environ 权威面（tclEnv.c EnvTraceProc READ 臂：env 元素读
        // 每发都回拉 environ——父/子 interp 任意一侧的写/删即时互见，
        // env-1.1/5.3/5.4/7.7 钉形；rtcl 的全写路径均同步 putenv，本
        // 地子表与 environ 一致）。物化进本 interp 子表。
        match std::env::var_os(idx) {
            Some(v) => {
                // perf-lint:expect(PERF012, reason = "per-env-read element key construction — environ lookup dominates")
                let val = Value::from_str(&v.to_string_lossy());
                self.global_insert(format!("env({})", idx), val.clone());
                Some(Ok(val))
            }
            // environ 无此键 = 读失败（trace 文本包形：can't read
            // "env(k)": no such variable——tclsh 逐字）。
            None => Some(Err(Error::runtime(
                format!("can't read \"{}\": no such variable", name),
                ErrorCode::NotFound,
            ))),
        }
    }

    #[cfg(not(feature = "env"))]
    fn env_element_read(&mut self, _name: &str) -> Option<Result<Value>> {
        None
    }

    /// `info exists env(k)` 的 environ 面（READ trace 臂同源：有键 =
    /// 物化 + 1；无键 = 0）。
    #[cfg(feature = "env")]
    fn env_element_exists(&mut self, name: &str) -> Option<bool> {
        if self.env_detached {
            return None;
        }
        let (base, idx) = crate::interp::util::split_array_ref(name)?;
        if base.trim_start_matches(':') != "env" {
            return None;
        }
        // 本地在席已由调用方的 var_exists 先查（true 早返）；此处只补
        // environ 面。
        match std::env::var_os(idx) {
            Some(v) => {
                self.global_insert(
                    format!("env({})", idx),
                    Value::from_str(&v.to_string_lossy()),
                );
                Some(true)
            }
            None => Some(false),
        }
    }

    #[cfg(not(feature = "env"))]
    fn env_element_exists(&mut self, _name: &str) -> Option<bool> {
        None
    }

    /// env 数组枚举刷新（TclSetupEnv 对应物）：`array names env`/
    /// `array get env` 先整表重建为当前 environ（子 interp 写入经
    /// putenv 后父面的 array names 即时可见，env.test 1.3/envrestore/
    /// envprep 钉形）。重建 = 清元素 + 按 environ 序重插。
    #[cfg(feature = "env")]
    pub(crate) fn env_array_refresh(&mut self) {
        if self.env_detached {
            return;
        }
        self.global_mark_array("env", Some(0));
        // 清当前元素（数组宿主保留），再按 environ 重插。
        let names = self.array_element_names("env");
        for n in names {
            self.global_remove(&format!("env({})", n));
        }
        for (k, v) in std::env::vars_os() {
            let key = k.to_string_lossy().to_string();
            if key.starts_with("RTCL_") {
                continue;
            }
            self.global_insert(
                format!("env({})", key),
                Value::from_str(&v.to_string_lossy()),
            );
        }
    }

    #[cfg(not(feature = "env"))]
    pub(crate) fn env_array_refresh(&mut self) {}

    /// Remove an entire array: all element keys, the array marker, and the
    /// base key (tclsh: `unset arr` kills the array itself).
    /// D1 步骤 3：元素表 = 宿主 Var 的子表——宿主摘除/撤位即整表回收
    /// （逐元素平键摘除循环退役：平键域不再持有元素键——撤位/宿主摘
    /// 除见 global_unmark_array / frame_local_unmark_array /
    /// frame_local_remove）。
    fn loc_remove_array(&mut self, loc: &VarLoc) {
        // (generation bump at the end of this function)
        match loc {
            VarLoc::Global(_) => {
                let base = loc.base_name(&self.syms.borrow()).to_string();
                // env 数组整体删除 = 本 interp 的 env 管理 detach
                // （tclEnv.c：C 级 trace 随 Var 删除——env-5.2 钉形：
                // detach 后的 env 写不再入进程环境）。
                #[cfg(feature = "env")]
                if base.trim_start_matches(':') == "env" {
                    self.env_detached = true;
                }
                // A deleted array's default dies with it (probe: unset
                // then recreate -> no default).
                if !self.array_defaults.is_empty() {
                    self.array_defaults.remove(&stamp_key(loc, &self.syms));
                }
                self.global_unmark_array(&base);
                self.global_remove(&base);
            }
            VarLoc::Frame(i, _) => {
                if let Some(f) = self.frames.get_mut(*i) {
                    let base = loc.base_name(&self.syms.borrow()).to_string();
                    frame_local_unmark_array(f, &base);
                    frame_local_remove(f, &base);
                }
                if !self.array_defaults.is_empty() {
                    self.array_defaults.remove(&stamp_key(loc, &self.syms));
                }
            }
        }
        // Container generation bump: a destroyed array's snapshot entries
        // are invisible to an in-flight `array get` even when a callback
        // recreates same-named elements (tclsh holds the old Var).
        self.array_generation = self.array_generation.wrapping_add(1);
    }

    /// Resolve a variable name, following upvar links.
    /// Returns `Some(&Value)` if found.
    /// A leading `::` qualifies a variable as global regardless of the
    /// current call frame (Tcl namespace-qualified variable access).
    fn split_global(name: &str) -> Option<String> {
        let rest = name.strip_prefix("::")?;
        if rest.is_empty() {
            return None;
        }
        // tclsh 前导规则：`::` 后**整串冒号**一并吞掉（`::::z` → 全局
        // `z`——TclGetNamespaceForQualName 的 leading skip）；随后按
        // 变量面分段（split_ns_tail）：分隔 = `::` 串、尾段单冒号属
        // 名字（`::a::b:` → ns ::a 的 `b:`）、尾 `::` 串 = 空名变量
        // （`::t4::` ≡ `::t4:::` → t4 的空名——双端实测钉形）。旧
        // normalise+ends_with 修补对混合形（`::a::b:`）把空名错安到
        // `::a::b` 上。
        let rest = rest.trim_start_matches(':');
        // N1（safe-Opt 链钉形 2026-12-14）：数组元素形的 ns 分段只作用
        // 于 base——括号内是不透明元素键（`::x::a(p::q)` 的元素 `p::q`
        // 含 `::` 不是 ns 限定名；元素部分逐字，oracle 双端钉形）。
        Some(super::commands::namespace::split_ns_tail_elem(rest))
    }

    /// Canonical key for a variable name reached at the global frame
    /// level: a name (plain or relative-qualified) inside a namespace is
    /// that namespace's variable (`set x` in `namespace eval n` writes
    /// `n::x`, visible as `set n::x` — namespace-old-5.5); colon runs
    /// collapse.  Plain names concatenate verbatim (a single `:` is a
    /// name character — var-1.14); names at the global level pass
    /// through.
    pub(crate) fn canonical_global(&self, name: &str) -> String {
        self.canonical_global_in(&self.syms.borrow().get(self.current_namespace), name)
    }

    /// [`Self::split_global`] for callers outside `vars.rs` (`global`'s
    /// link targets follow the same normalization as `set`).
    pub(crate) fn global_key(name: &str) -> Option<String> {
        Self::split_global(name)
    }

    /// [`Interp::canonical_global`] against an explicit namespace (the
    /// caller's context — a proc's own `current_namespace` is its
    /// definition namespace, not the `namespace eval` it was called
    /// from).
    pub(crate) fn canonical_global_in(&self, ns: &str, name: &str) -> String {
        if ns == "::" {
            // C1：绝对名的 canonical 键无 `::`（arena 键域）——**前导
            // `::` 分隔串**吞掉（split_global 同律：双冒号起才算分隔——
            // 单冒号是名字字符，var-6.4 的 `:v` 直通），尾段逐字（
            // `::t4::` = t4 的空名，尾串不得吞）。裸名直通。
            return match name.strip_prefix("::") {
                Some(rest) => rest.trim_start_matches(':').to_string(),
                None => name.to_string(),
            };
        }
        let qualified = if name.contains("::") {
            // tclsh 分段结构拼接：quals 并入 ns 路径、tail 逐字（尾 `::`
            // 串 = 空名变量——`set q::` 在 ns w7 建的是 w7::q 的空名，
            // 键 `w7::q::`；qualify 的整体 normalise 会把尾段吞成
            // `w7::q`）。N1：数组元素形（`OptDesc(::k)`）的元素键逐字
            // ——ns 分段只作用于 base（同 split_global）。
            let elem = split_array_ref(name);
            let (quals, tail) = match elem {
                Some((base, _)) => super::commands::namespace::split_ns_tail(base),
                None => super::commands::namespace::split_ns_tail(name),
            };
            let ns_path = if name.starts_with("::") {
                super::commands::namespace::normalise(quals)
            } else if quals.is_empty() {
                ns.to_string()
            } else {
                super::commands::namespace::qualify(ns, quals)
            };
            let base = ns_path.strip_prefix("::").unwrap_or(&ns_path);
            let mut key = if base.is_empty() {
                tail.to_string()
            } else {
                format!("{}::{}", base, tail)
            };
            if let Some((_, e)) = elem {
                key.push('(');
                key.push_str(e);
                key.push(')');
            }
            key
        } else {
            format!("{}::{}", ns, name)
        };
        qualified
            .strip_prefix("::")
            .unwrap_or(&qualified)
            .to_string()
    }

    fn resolve_var(&self, name: &str) -> Option<&Value> {
        if let Some(gname) = Self::split_global(name) {
            // :: 限定的全局读同样过 flat alias——仅 variable 声明的
            // ns 别名（判据同上；oracle 9.1 tcltest Option 机制钉形：
            // `$::tt::temporaryDirectory` 读经链接落 Opt(-tmpdir)）。
            return self.global_get(self.follow_flat_key(gname).as_str());
        }
        if let Some(frame) = self.var_frame() {
            if let Some(link) = frame.upvar_get(&self.syms, name) {
                return match link {
                    // A `variable`-linked name whose namespace variable was
                    // deleted mid-proc still reads the local copy the
                    // `variable` command seeded (tclsh: the linked Var is
                    // refcounted; 46.8 `info exist x` → 1 after
                    // `namespace delete [namespace current]`).
                    UpvarLink::Global(gname) => self
                        .global_get(
                            self.follow_flat_key(self.syms.borrow().get(*gname).to_string())
                                .as_str(),
                        )
                        .or_else(|| frame_local_get(frame, name)),
                    UpvarLink::Frame {
                        frame_index,
                        var_name,
                    } => {
                        // Link installation degrades the target frame, so
                        // the map probe is the live path; the slot consult
                        // is defense in depth.  An ELEMENT link's miss is
                        // answered by the host array's default — but only
                        // on reads (get_var); var_exists must stay 0 (the
                        // default never materializes), so the fallback
                        // lives in get_var's tail, not here.
                        self.frames.get(*frame_index).and_then(|f| {
                            f.slot_value(self.syms.borrow().get(*var_name))
                                .or_else(|| frame_local_get(f, self.syms.borrow().get(*var_name)))
                        })
                    }
                    UpvarLink::Dead {
                        target, was_global, ..
                    } => {
                        // 全局死链回退 globals（目标已 unset 的 `variable`
                        // 链读穿全局）；帧局部死链**不得**回退——占位元素
                        // 宿主已亡，同名全局元素不属于这条链（trv_p11
                        // ③④：帧占位 arr(1) vs 全局 arr(1)=2）。
                        if *was_global {
                            self.global_get(target.as_str())
                                .or_else(|| frame_local_get(frame, name))
                        } else {
                            frame_local_get(frame, name)
                        }
                    }
                };
            }
            // Slotted name: the slot is the canonical store (unset slots
            // fall through — the map never holds a table name).
            // 相对 ns 限定名(n::v,非 :: 开头)不属于 proc 局部——9.1
            // 按帧命名空间解析（TclLookupSimpleVar 相对 current ns——
            // oracle 实跑钉形 2026-12-14，N2/msgcat 15.2：deep::r2 内
            // `$n::v` 读 ::deep::n::v，不落全局 ::n::v；旧 8.6 全局根
            // 钉形退役）。X6/resolve_loc 同律，variable 链接已由
            // upvars 臂处理。
            if name.contains("::") {
                let key = self.follow_flat_key(self.canonical_global(name));
                return self.global_get(key.as_str());
            }
            frame
                .slot_value(name)
                .or_else(|| frame_local_get(frame, name))
        } else {
            // Outside procs an unqualified name resolves ONLY in the
            // current namespace's own table (Tcl 9: TclLookupSimpleVar
            // passes TCL_NAMESPACE_ONLY whenever the current namespace
            // is not :: — the :: table is no longer on the chain).  A
            // valueless `variable` declaration reads as absent, and a
            // same-named global is invisible from here (S7: reading a
            // global-only name inside a namespace body errors).
            let key = self.follow_flat_key(self.canonical_global(name));
            self.global_get(key.as_str())
        }
    }

    /// Is `name` (plain, no `::`) declared by the current namespace's
    /// `variable` command?
    fn ns_var_declared(&self, name: &str) -> bool {
        let key = format!(
            "{}::{}",
            &self.syms.borrow().get(self.current_namespace)[2..],
            name
        );
        self.ns
            .namespaces
            .get(self.syms.borrow().get(self.current_namespace))
            .map(|info| info.variables.contains(&key))
            .unwrap_or(false)
    }

    /// Set a variable in the current scope, following upvar links.
    pub(crate) fn store_var(&mut self, name: &str, value: Value) {
        if let Some(gname) = Self::split_global(name) {
            // C1：绝对名写随链（oracle 语义 ①——::ns::v 落链接 Var 即
            // 写穿目标；旁表时代绝对名写不重定向——gen_upvar-7.1 的
            // 陈旧别名面由「链接只在别名条目」构造消除）。
            let key = self.follow_flat_key(gname);
            self.global_insert(key, value);
            return;
        }
        if self.var_frame_idx().is_none() {
            // Bare names in a namespace eval body write the current
            // namespace's own table (Tcl 9: no fallback to :: — an
            // existing global of the same name is not written; S1
            // `set g 2` in a body creates ::n::g).  A new name is
            // created there too (`variable y` + `set y 9` → ::n::y).
            let key = self.follow_flat_key(self.canonical_global(name));
            self.global_insert(key, value);
            return;
        }
        let frame_idx = self.frames.len() - 1;
        if let Some(link) = self.frames[frame_idx].upvar_get(&self.syms, name).cloned() {
            match link {
                UpvarLink::Global(gname) => {
                    // A link write lands on the SAME global every time:
                    // probe in place first (one hash, no key churn) — the
                    // unconditional insert dropped and re-stored the key
                    // String per write.
                    let key = self.follow_flat_key(self.syms.borrow().get(gname).to_string());
                    if !self.global_overwrite(&key, &value) {
                        self.global_insert(key, value);
                    }
                }
                UpvarLink::Frame {
                    frame_index,
                    var_name,
                } => {
                    if let Some(f) = self.frames.get_mut(frame_index) {
                        frame_local_insert(f, self.syms.borrow().get(var_name).to_string(), value);
                    }
                }
                // Writes through dead links error in set_var before
                // reaching here; keep the write local for safety.
                UpvarLink::Dead { .. } => {
                    frame_local_insert(&mut self.frames[frame_idx], name.to_string(), value);
                }
            }
        } else if name.contains("::") {
            // 相对 ns 限定名按帧命名空间解析（X6/resolve_loc/
            // check_parent_ns 同律——oracle 9.1 实跑钉形 2026-12-14，
            // N2/msgcat：proc 内 `set n::v 9` 落 ::deep::n::v；全局语境
            // 帧（ns = ::）canonical 即裸词，旧全局根形不变）。局部名
            // 不含 `::`，字面 frame 写不适用。
            let key = self.follow_flat_key(self.canonical_global(name));
            self.global_insert(key, value);
        } else {
            let f = &mut self.frames[frame_idx];
            match f.slot_index_of(name) {
                // Slotted name: the slot is the canonical store.
                Some(i) => f.slots[i] = value.clone(),
                None => {
                    frame_local_insert(f, name.to_string(), value);
                }
            }
        }
    }

    /// Does `name` resolve (through upvar/flat aliases) to an ELEMENT slot
    /// rather than an array base?  A link whose target keeps the `a(e)`
    /// shape addresses a scalar element even though the written name has
    /// no parentheses (set-old-8.38.3: `upvar 0 a(e) x; array set x {}`
    /// → "variable isn't array").
    pub(crate) fn resolves_to_element(&self, name: &str) -> bool {
        if name.contains('(') {
            return true;
        }
        if let Some(frame) = self.var_frame() {
            match frame.upvar_get(&self.syms, name) {
                Some(UpvarLink::Global(g)) => {
                    let key = self.syms.borrow().get(*g).to_string();
                    self.link_follow(&key).unwrap_or(key).contains('(')
                }
                _ => false,
            }
        } else {
            // C1：eval 级别名 = 根表条目上的链接记录（旁表退役）。
            let key = self.canonical_global(name);
            self.link_follow(&key).unwrap_or(key).contains('(')
        }
    }

    /// Drop the seeded mirror copies for every frame's alias to a scalar
    /// global that was just unset, KEEPING the links (set-old-7.7..7.9
    /// probed semantics: after the target's deletion a `global` link
    /// dangles — reads/`info exists` see nothing (7.7), but a WRITE
    /// through the still-live link recreates the global, visible outside
    /// (7.8/7.9) — so only the stale seed must go, not the link).
    fn drop_global_seeds(&mut self, key: &str) {
        // C1：镜像 = 链接链跟随（&self）——先收集（帧下标, 名）再摘
        // 种子（resolve_loc 重定向镜像：全局级 upvar 的别名平键同比较）。
        let mut dead: Vec<(usize, String)> = Vec::new();
        for (fi, f) in self.frames.iter().enumerate() {
            for (n, l) in f.upvars.iter() {
                if let UpvarLink::Global(g) = l {
                    let gk = self.syms.borrow().get(*g).to_string();
                    let flat = self.link_follow(&gk).unwrap_or(gk);
                    if flat == key {
                        dead.push((fi, self.syms.borrow().get(*n).to_string()));
                    }
                }
            }
        }
        for (fi, n) in dead {
            if let Some(f) = self.frames.get_mut(fi) {
                // D1 步骤 2：种子摘除走 vt（全量——有值/占位皆去）+
                // 数组基位摘标。
                frame_local_remove(f, &n);
                frame_local_unmark_array(f, &n);
            }
        }
    }

    /// Remove a variable from the current scope, following upvar links.
    fn remove_var(&mut self, name: &str) {
        if let Some(gname) = Self::split_global(name) {
            // C1：unset 写穿链接（remove_var 与 store_var 同一随链律——
            // 调用方已按解析落点做 trace/seed 面，这里落目标键）。
            let key = self.follow_flat_key(gname);
            self.global_remove(key.as_str());
            return;
        }
        // X6（tclsh TclObjLookupVar 帧语境律，2026-12-07）：含 :: 的
        // 名字恒 ns 解析——帧内 unset 直达 ns 变量（N5.5 钉形：
        // `global ns::v; unset ns::v` 真删 ::ns::v；原形落帧字面名
        // no-op，全局条目滞留）。variable 声明随 unset 摘除，宿主 ns
        // 按名字自身 quals 段（与 resolve_var_link 注册键同形）。
        if name.contains("::") {
            let key = self.follow_flat_key(self.canonical_global(name));
            self.global_remove(key.as_str());
            let (quals, _) =
                super::commands::namespace::split_ns_tail(name.strip_prefix("::").unwrap_or(name));
            let cur = self.syms.borrow().get(self.current_namespace).to_string();
            let host = if quals.is_empty() {
                cur
            } else if name.starts_with("::") {
                super::commands::namespace::normalise(quals)
            } else {
                super::commands::namespace::qualify(&cur, &quals)
            };
            if let Some(info) = self.ns.namespaces.get_mut(&host) {
                info.variables.remove(&key);
            }
            return;
        }
        if self.var_frame_idx().is_none() {
            let key = self.follow_flat_key(self.canonical_global(name));
            self.global_remove(key.as_str());
            // Unsetting also forgets the `variable` declaration (tclsh:
            // `namespace which -variable` afterwards is empty).  Tcl 9:
            // a later read does NOT fall through to a same-named global
            // — the name is simply absent from the namespace's table.
            if let Some(info) = self
                .ns
                .namespaces
                .get_mut(self.syms.borrow().get(self.current_namespace))
            {
                info.variables.remove(&key);
            }
            return;
        }
        let frame_idx = self.frames.len() - 1;
        if let Some(link) = self.frames[frame_idx].upvar_get(&self.syms, name).cloned() {
            match link {
                UpvarLink::Global(gname) => {
                    let gname = self.follow_flat_key(self.syms.borrow().get(gname).to_string());
                    self.global_remove(gname.as_str());
                }
                UpvarLink::Frame {
                    frame_index,
                    var_name,
                } => {
                    if let Some(f) = self.frames.get_mut(frame_index) {
                        frame_local_remove(f, self.syms.borrow().get(var_name));
                    }
                }
                // Unset through a dead alias keeps its pre-deletion
                // behavior (removes the seeded local copy).
                UpvarLink::Dead { .. } => {
                    frame_local_remove(&mut self.frames[frame_idx], name);
                }
            }
        } else {
            let f = &mut self.frames[frame_idx];
            match f.slot_index_of(name) {
                // Unset of a slotted name empties the cell (tclsh: the
                // compiledLocal's Var is cleared, the table entry stays).
                Some(i) => f.slots[i] = Value::unset(),
                None => {
                    frame_local_remove(f, name);
                }
            }
        }
    }

    // ── public API ─────────────────────────────────────────────

    pub fn get_var(&self, name: &str) -> Result<&Value> {
        self.get_var_at(name, super::NO_VAR_SITE)
    }

    /// 站点化读（P2″）：`site` = 执行点位 `pc`（`NO_VAR_SITE` = 非站点面，
    /// 走根表 2 路提示）。站点面按 `site & (WAYS-1)` 选私有提示格，命中
    /// 跳过根表 `slot_of`。
    pub(crate) fn get_var_at(&self, name: &str, site: u32) -> Result<&Value> {
        crate::interp::dbgtrace::event("get_var", name);
        // P2：名字只解析一次——括号拆分与 `::` 扫描在本函数多处需要
        // （顶层槽数组归属判定 + 元素分支），原形逐分支重扫，元素读热
        // 径重复付 find_paren + rfind(')') + windows 扫描。
        let split = split_array_ref(name);
        let ns_sep = has_ns_sep(name);
        // 顶层 slot 单元（C2'）：ts 分支——标量直读 / 数组-标量归属 /
        // ::-资格读（顶层槽 = 全局，::leaf 同名可见）。
        if let Some(ts) = &self.top_slots {
            if !ns_sep {
                if let Some((base, _)) = split {
                    // 数组读：base 在 ts 且 set（标量）→ is-array 错误。
                    if let Some(i) = ts.names.iter().position(|n| n == base) {
                        if !ts.aliased[i] && !ts.values[i].is_unset() {
                            return Err(Error::runtime(
                                format!("can't read \"{}\": variable isn't array", name),
                                crate::error::ErrorCode::Generic,
                            ));
                        }
                    }
                } else if !name.contains('(') {
                    // 标量槽名：直读（unset → 落全局链）。
                    if let Some(i) = ts.names.iter().position(|n| n == name) {
                        if !ts.aliased[i] {
                            let v = &ts.values[i];
                            if !v.is_unset() {
                                return Ok(v);
                            }
                        }
                    }
                }
            } else {
                // ::-资格读：仅**根限定**（::leaf——leaf 与槽同名 = 同一
                // 全局变量）→ ts 值。非根 ns::leaf 是别的变量，leaf 撞名
                // 不得劫持（nr4 P1 实证：$d7::s 读成槽 s 的值 1）。
                if let Some(leaf) = name
                    .strip_prefix("::")
                    .filter(|rest| !rest.contains("::") && !rest.contains('('))
                {
                    if let Some(i) = ts.names.iter().position(|n| n == leaf) {
                        if !ts.aliased[i] {
                            let v = &ts.values[i];
                            if !v.is_unset() {
                                return Ok(v);
                            }
                        }
                    }
                }
            }
        }
        // T4 vars：根限定单叶 `::leaf`（无内层 `::`、无 `(`）——任何语
        // 境直读 :: 表（split_global 臂，无重定向；限定名父 ns 检查对
        // 单叶是空转）。命中即读；miss 与数组标记都留给下方全链
        // （valueless 条目的 errorCode、is-array 文本、父 ns 检查归
        // 它）。ts 分支在其上（槽叶优先，语义原样）。
        if let Some(leaf) = name
            .strip_prefix("::")
            .filter(|rest| !rest.contains("::") && !rest.contains('('))
        {
            if self.global_any_array() && self.global_is_array(leaf) {
                // 数组语义（is-array 错误文本归属全链）。
            } else if let Some(v) = self.global_get(leaf) {
                return Ok(v);
            }
        }
        // 限定名父 ns 不存在 → 变量不可见（D-2：ns delete——含体中自
        // 删——后的帧视图对限定访问不可见，sd1-B/sd3 实证；裸名
        // keep-alive 链接不受影响）。
        if ns_sep {
            // 宿主 ns 由 tclsh 分段给出（`::t4:::` 的宿主是 ::t4——尾
            // 串冒号 = 空名变量；旧 rsplit_once 把宿主算成 `::t4:` 恒
            // miss——读在查表前就报 no such variable，trv_p11 ②根因）。
            // 相对限定名按 current ns 解析（9.1 实跑钉形 2026-12-14，
            // N2/msgcat：X6/resolve_var 同律；绝对名 canonical 吞前导
            // `::` 同形）。proc 帧的 current_namespace = 定义 ns
            // （canonical_global_in 契约）——oracle 四语境探针钉形
            // （2026-12-15）：proc 帧（定义 ns ≠ 调用 ns）读定义 ns
            // 根、ns eval 体读当前 ns、顶层面读全局根（= current ::
            // 同值）；旧 8.6 全局根形退役。
            let key = self.canonical_global(name);
            // N1：数组元素形（`::x::a(p::q)`）的宿主 ns 分段只作用于
            // base——括号内元素键含 `::` 不是 ns 限定（元素键逐字，
            // oracle 双端钉形；本预检曾对整串分段把宿主算成
            // `::x::a(p` → 恒 no such variable，safe-Opt 链根因之一）。
            let base = match split_array_ref(&key) {
                Some((b, _)) => b,
                None => &key,
            };
            let (quals, _) = super::commands::namespace::split_ns_tail(base);
            if !quals.is_empty() {
                let containing = super::commands::namespace::normalise(quals);
                if containing != "::" && !self.ns_exists(&containing) {
                    return Err(Error::runtime(
                        format!("can't read \"{}\": no such variable", name),
                        ErrorCode::NotFound,
                    ));
                }
            }
        }
        if let Some((array_name, index)) = split {
            // Fast path (T7 vars): a plain base+index whose flat element
            // key IS the name as spelled — a frame array-local, or a
            // global array at "::" — with nothing that reroutes
            // resolution (dead marks, flat/ns aliases, ts slots are all
            // handled above or guarded).  One hash probe, zero
            // allocation; every guard miss keeps the full resolution
            // below (same errors, same traces).
            // C1：链接 = 根表条目记录——基名带链接（含死链）即回全链。
            if self.var_arena.root().link_of(array_name).is_none() {
                if let Some(frame) = self.var_frame() {
                    if frame.upvars.is_empty() || !frame.upvar_contains(&self.syms, array_name) {
                        // D1 步骤 3：宿主单探测（vt 位 + 子表——T7 快径
                        // 两跳，is_array 预探测并入宿主探测）。
                        if let Some(host) = frame.vt.get(array_name) {
                            if host.is_array() {
                                let hit = host
                                    .elements()
                                    .and_then(|t| t.get(index))
                                    .filter(|v| v.has_value())
                                    .map(|v| &v.value);
                                // array default（TIP 508）：元素**缺**且宿主数
                                // 组带默认值 -> 返回默认（不物化：info exists/
                                // array size 不动；append/incr/lappend 的读同获
                                // 默认）。已有元素永远优先。
                                if let Some(v) = hit {
                                    return Ok(v);
                                }
                                if let Some(dv) = self.array_default_ref(array_name) {
                                    return Ok(dv);
                                }
                                return Err(Error::runtime(
                                    format!("can't read \"{}\": no such element in array", name),
                                    ErrorCode::NotFound,
                                ));
                            }
                        }
                    }
                } else if self.syms.borrow().get(self.current_namespace) == "::" {
                    // D1 步骤 3：宿主单探测（arena 位 + 子表）。P2″：站点面
                    // 用该 pc 的私有提示格，命中跳过根表 slot_of；非站点面
                    // 回落根表 2 路提示。
                    let host = if site != super::NO_VAR_SITE {
                        let cell =
                            &self.base_site_hints[(site as usize) & (super::BASE_SITE_WAYS - 1)];
                        self.var_arena.root().host_for_read_site(array_name, cell)
                    } else {
                        self.var_arena.root().host_for_read(array_name)
                    };
                    if let Some(host) = host {
                        if host.is_array() {
                            let hit = host
                                .elements()
                                .and_then(|t| t.get(index))
                                .filter(|v| v.has_value())
                                .map(|v| &v.value);
                            if let Some(v) = hit {
                                return Ok(v);
                            }
                            if let Some(dv) = self.array_default_ref(array_name) {
                                return Ok(dv);
                            }
                            return Err(Error::runtime(
                                format!("can't read \"{}\": no such element in array", name),
                                ErrorCode::NotFound,
                            ));
                        }
                    }
                } else if self.syms.borrow().get(self.current_namespace) != "::"
                    && !has_ns_sep(array_name)
                    && self.var_arena.root().link_count() == 0
                {
                    // T4 vars：ns 体平键数组读——宿主键栈上拼（元素键
                    // 构建退役——子表按 index 直取）。宿主数组在 ns 表
                    // 才进：miss = 元素缺（宿主已确证数组，全链同错文
                    // 本）；宿主缺席时全链的 alt 判定（全局数组可见性
                    // ——S8 已收敛为 ns-only）原样保留。
                    let mut buf = [0u8; 64];
                    if let Some(host) = stack_ns_key(
                        self.syms.borrow().get(self.current_namespace),
                        array_name,
                        &mut buf,
                    ) {
                        // 宿主不是死链别名（deaden 后的裸名读不得穿到旧
                        // 目标——T7 守卫同款，对 canonical 键再查一遍）。
                        if self.var_arena.root().link_of(host).is_none() {
                            if let Some(h) = self.var_arena.root().get(host) {
                                if h.is_array() {
                                    let hit = h
                                        .elements()
                                        .and_then(|t| t.get(index))
                                        .filter(|v| v.has_value())
                                        .map(|v| &v.value);
                                    if let Some(v) = hit {
                                        return Ok(v);
                                    }
                                    if let Some(dv) = self.array_default_ref(host) {
                                        return Ok(dv);
                                    }
                                    return Err(Error::runtime(
                                        format!(
                                            "can't read \"{}\": no such element in array",
                                            name
                                        ),
                                        ErrorCode::NotFound,
                                    ));
                                }
                            }
                        }
                    }
                }
            }
            let loc = self.resolve_loc(array_name);
            // Tcl 9（S8 读侧收尾）：裸名数组基只落当前 ns 的表——元素
            // 读与元素写/info exists 同一落点（后两者已是 ns-only），
            // 同名全局数组在体里不可见（tclVar.c：TCL_NAMESPACE_ONLY）。
            if let Some((_, msg)) = Self::elem_alias_array_err(
                &loc.base_name(&self.syms.borrow()).to_string(),
                name,
                "read",
            ) {
                return Err(Error::runtime(msg, ErrorCode::Generic));
            }
            if self.loc_is_array(&loc) {
                // D1 步骤 3：元素读经子表直取（loc_elem_get——免平键
                // 构建）。
                if self.loc_elem_get(&loc, index).is_none() {
                    // Element miss: the host array's default answers the
                    // read (owned ref into the defaults table — a borrow
                    // of self, same shape as the table entries).
                    if let Some(dv) = self.array_default_ref(array_name) {
                        return Ok(dv);
                    }
                    return Err(Error::runtime(
                        format!("can't read \"{}\": no such element in array", name),
                        ErrorCode::NotFound,
                    ));
                }
                return Ok(self.loc_elem_get(&loc, index).unwrap());
            } else if self.loc_base_exists(&loc) {
                Err(Error::runtime(
                    format!("can't read \"{}\": variable isn't array", name),
                    ErrorCode::Generic,
                ))
            } else {
                Err(Error::var_not_found(name))
            }
        } else {
            // Fast path: unqualified scalar in the innermost frame (no
            // `::` qualifier, no upvar link) — the proc-local and
            // loop-variable case.  One hash probe, no allocation; the
            // slow path below keeps the full scope-chain semantics.
            // The upvar/array sidecar probes are guarded by emptiness:
            // an empty set can't contain the name, and the common frame
            // (no upvars, no local arrays) then pays probes only for
            // `locals` itself.
            if !has_ns_sep(name) {
                if let Some(frame) = self.var_frame() {
                    if frame.upvars.is_empty() || !frame.upvar_contains(&self.syms, name) {
                        // Slotted name: the slot is the canonical store (a
                        // table name is never in the map).  An empty cell is
                        // the unset state — the map probe below must not run.
                        if let Some(i) = frame.slot_index_of(name) {
                            let sv = &frame.slots[i];
                            if sv.is_unset() {
                                return Err(Error::var_undefined(name));
                            }
                            return Ok(sv);
                        }
                        if let Some(v) = frame_local_get(frame, name) {
                            if frame_local_is_array(frame, name) {
                                return Err(Error::runtime(
                                    format!("can't read \"{}\": variable is array", name),
                                    ErrorCode::Generic,
                                ));
                            }
                            return Ok(v);
                        }
                    }
                } else if self.syms.borrow().get(self.current_namespace) == "::"
                    && self.var_arena.root().link_count() == 0
                {
                    if let Some(v) = self.global_get(name) {
                        if self.global_any_array() && self.global_is_array(name) {
                            return Err(Error::runtime(
                                format!("can't read \"{}\": variable is array", name),
                                ErrorCode::Generic,
                            ));
                        }
                        return Ok(v);
                    }
                } else if self.syms.borrow().get(self.current_namespace) != "::"
                    && self.var_arena.root().link_count() == 0
                {
                    // T4 vars：ns 体裸名读（cmd_set/incr/append 的命令
                    // 径）——键栈上拼（与 read_var_scalar_top 同构造），
                    // 命中即读；miss 与数组标记命中都留给下方全链
                    // （valueless 条目的 errorCode、is-array 文本）。
                    let mut buf = [0u8; 64];
                    if let Some(key) = {
                        let cns = self.syms.borrow().get(self.current_namespace).to_string();
                        stack_ns_key(&cns, name, &mut buf)
                    } {
                        if let Some(v) = self.global_get(key) {
                            if self.global_any_array() && self.global_is_array(key) {
                                return Err(Error::runtime(
                                    format!("can't read \"{}\": variable is array", name),
                                    ErrorCode::Generic,
                                ));
                            }
                            return Ok(v);
                        }
                    }
                }
            }
            let loc = self.resolve_loc(name);
            if self.loc_is_array(&loc) {
                return Err(Error::runtime(
                    format!("can't read \"{}\": variable is array", name),
                    ErrorCode::Generic,
                ));
            }
            match self.resolve_var(name) {
                Some(v) => Ok(v),
                None => {
                    // An element LINK's miss (`upvar ary(c) c`) reads the
                    // host array's default; the link target is the flat
                    // element name (var-24.15).
                    if let Some(frame) = self.var_frame() {
                        if let Some(link) = frame.upvar_get(&self.syms, name) {
                            let target = match link {
                                UpvarLink::Frame { var_name, .. } => {
                                    Some(self.syms.borrow().get(*var_name).to_string())
                                }
                                UpvarLink::Global(g) => {
                                    Some(self.syms.borrow().get(*g).to_string())
                                }
                                _ => None,
                            };
                            if let Some(t) = target {
                                if let Some((base, _)) = split_array_ref(&t) {
                                    if let Some(dv) = self.array_default_ref(base) {
                                        return Ok(dv);
                                    }
                                }
                            }
                        }
                    }
                    Err(self.read_error(name))
                }
            }
        }
    }

    /// The error for a read that found no value: the same message either
    /// way, another errorCode.  A variable whose entry is in its table
    /// without a value is `TCL READ VARNAME` (tclsh finds the Var); a name
    /// no table knows is `TCL LOOKUP VARNAME <name>`.
    fn read_error(&self, name: &str) -> Error {
        if self.has_valueless_entry(name) {
            Error::var_undefined(name)
        } else {
            Error::var_not_found(name)
        }
    }

    /// Does `name` have an entry in its table that holds no value — a
    /// traced variable, the target of a link, a `variable` declaration
    /// without one, a proc's compiled local before its first `set` or
    /// after `unset`?  Such an entry is found (tclsh keeps an undefined
    /// Var), which shows in the errorCode of a read or of an `unset`.
    fn has_valueless_entry(&self, name: &str) -> bool {
        if name.contains('(') {
            false
        } else if let Some(idx) = self.var_frame_idx() {
            let frame = &self.frames[idx];
            frame.is_compiled_local(name) || frame.upvar_contains(&self.syms, name)
        } else if name.contains("::") {
            // That namespace's own table.
            Self::split_global(name).is_some_and(|key| {
                key.contains("::")
                    || self.global_is_undefined(&key)
                    || self
                        .ns
                        .namespaces
                        .get("::")
                        .is_some_and(|i| i.variables.contains(&key))
            })
        } else if self.syms.borrow().get(self.current_namespace) == "::" {
            self.global_entry_exists(name)
        } else {
            // Inside a namespace: only that namespace's own entries
            // count (Tcl 9: the :: table is not on the chain).
            self.ns_var_declared(name)
        }
    }

    /// tclsh: a WRITE to a namespace-qualified variable requires the
    /// variable's namespace to exist (`can't set "bogus::x": parent
    /// namespace doesn't exist`, errorCode TCL LOOKUP VARNAME).  A trailing
    /// colon run names the EMPTY variable in that namespace — the namespace
    /// to check is then the qualifiers part itself (`set ::pns::` is legal,
    /// `set ::nope2::` is not — var-1.12).  Reads, `info exists`, and unset
    /// stay plain misses.
    pub(crate) fn check_parent_ns(&mut self, name: &str) -> Result<()> {
        // Fast reject: a name with no `::` anywhere cannot name a
        // namespace-scoped variable (stripping an element suffix can't
        // add one either) — the scan below is for qualified names only.
        if !super::util::has_ns_sep(name) {
            return Ok(());
        }
        let var = super::util::strip_paren(name);
        if !super::util::has_ns_sep(var) {
            return Ok(());
        }
        // 变量宿主 ns 按 tclsh 分段（split_ns_tail）：quals 为空 = 无
        // ns 部件（单冒号名 `a:b` 是当前 ns 的普通名字）；否则 = 分段
        // 的 quals 路径（尾 `::` 串 → 空名的宿主就是该 ns；尾单冒号
        // 属名字、宿主在更浅一层——旧 ends_with(':') 二分把 `::a::b:`
        // 的宿主错算成 `::a::b:`，trv_p11 ①族）。绝对名根全局、相对名
        // 沿用现基（与 qualify 现行为一致——帧内相对限定名的全局根由
        // store_var/resolve_var 承担，本预检语义不变）。
        let (quals, _) = super::commands::namespace::split_ns_tail(var);
        if quals.is_empty() {
            return Ok(());
        }
        let ns_to_check = if var.starts_with("::") {
            super::commands::namespace::normalise(quals)
        } else {
            super::commands::namespace::qualify(
                self.syms.borrow().get(self.current_namespace),
                quals,
            )
        };
        if ns_to_check == "::" || self.ns_exists(&ns_to_check) {
            return Ok(());
        }
        crate::interp::commands::list::set_error_code(self, &ec::lookup_varname(&name));
        Err(Error::runtime(
            format!("can't set \"{}\": parent namespace doesn't exist", name),
            ErrorCode::Generic,
        ))
    }

    pub fn set_var(&mut self, name: &str, value: Value) -> Result<Value> {
        self.set_var_at(name, value, super::NO_VAR_SITE)
    }

    /// 站点化写（P2″）：语义同 [`Self::set_var`]，元素 arena 臂按站点
    /// 提示格复用基槽（复核兜底）。
    pub(crate) fn set_var_at(&mut self, name: &str, value: Value, site: u32) -> Result<Value> {
        // mem_epoch 变量写守卫（census §4.1 族 2，幂等）：变量存储寿命
        // 跨分派——区箱写前提升；结果漏斗已提升的值零成本穿透（一次位测）。
        let mut value = value;
        value.promote_if_region();
        crate::interp::dbgtrace::event("set_var", name);
        // P2：名字只解析一次（同 get_var）——顶层槽数组归属判定、元素
        // 分支与 fast-path 守卫共用一次拆分/扫描。
        let split = split_array_ref(name);
        let ns_sep = has_ns_sep(name);
        // const 守卫（9.1 VAR_CONSTANT）：先于一切路径（ts 槽写也算写）。
        if let Some(e) = self.const_write_err(name) {
            return Err(e);
        }
        // Tcl_Main's `Tcl_LinkVar(interp, "tcl_interactive", &is.tty,
        // TCL_LINK_BOOLEAN)` write validation (main-5.1): a write to the
        // linked global must parse as a Tcl boolean; the raw text is still
        // stored (oracle reads back `yes`), and the live flag follows it.
        if self.interactive_link.is_some()
            && !name.contains('(')
            && matches!(self.resolve_loc(name), VarLoc::Global(ref g) if g == "tcl_interactive")
        {
            match value.as_bool() {
                Some(b) => self.interactive_link = Some(b),
                None => {
                    crate::interp::commands::list::set_error_code(self, ec::TCL_WRITE_VARNAME);
                    return Err(Error::runtime(
                        "can't set \"tcl_interactive\": variable must have boolean value",
                        ErrorCode::Generic,
                    ));
                }
            }
        }
        // 顶层 slot 单元（C2'）：ts 分支——标量写 / 数组-标量归属 /
        // ::-leaf 写（顶层槽 = 全局）。
        // E 批守卫补：ts 装配后注册的 trace 宿主（vm_exec 的 top_active
        // 守卫只在单元入口看 n_trace_hosts）——槽直写会绕过写 trace。
        // 宿主在席 = 命中槽让位（现值落全局真值、aliased + unset，读写
        // 自此走名域），本写落名域慢径（写 trace 随之）。整体摘下再放
        // 回（同 top_flush——让位体的 global 写免借用冲突）。
        let slot_yield: Option<(String, Value)> = 'outer: {
            let Some(ts) = self.top_slots.as_mut() else {
                break 'outer None;
            };
            if !ns_sep {
                if let Some((base, _)) = split {
                    if let Some(i) = ts.names.iter().position(|n| n == base) {
                        if !ts.aliased[i] && !ts.values[i].is_unset() {
                            return Err(Error::runtime(
                                format!("can't set \"{}\": variable isn't array", name),
                                crate::error::ErrorCode::Generic,
                            ));
                        }
                    }
                    break 'outer None;
                } else if !name.contains('(') {
                    if let Some(i) = ts.names.iter().position(|n| n == name) {
                        if !ts.aliased[i] {
                            if self.debug.n_trace_hosts == 0 {
                                ts.values[i] = value.clone();
                                return Ok(value);
                            }
                            let prior = std::mem::replace(&mut ts.values[i], Value::unset());
                            ts.aliased[i] = true;
                            break 'outer (!prior.is_unset()).then(|| (name.to_string(), prior));
                        }
                    }
                    break 'outer None;
                }
                break 'outer None;
            }
            // ::-资格写：仅**根限定**（::leaf）→ ts 写（同读臂——
            // 非根 ns::leaf 是别的变量，leaf 撞名不得劫持）。
            if let Some(leaf) = name
                .strip_prefix("::")
                .filter(|rest| !rest.contains("::") && !rest.contains('('))
            {
                if let Some(i) = ts.names.iter().position(|n| n == leaf) {
                    if !ts.aliased[i] {
                        if self.debug.n_trace_hosts == 0 {
                            ts.values[i] = value.clone();
                            return Ok(value);
                        }
                        let prior = std::mem::replace(&mut ts.values[i], Value::unset());
                        ts.aliased[i] = true;
                        break 'outer (!prior.is_unset()).then(|| (leaf.to_string(), prior));
                    }
                }
            }
            break 'outer None;
        };
        if let Some((slot_name, prior)) = slot_yield {
            self.global_insert_str(&slot_name, prior);
        }
        // A write through an alias whose target namespace/array was
        // destroyed errors (var-1.15/1.16/1.17); reads keep working.
        // 括号形分流（E1/var-1.15 钉形）：死**元素**链上的括号写 =
        // 别名被当数组名 → `variable isn't array`（NEEDARRAY 先于
        // dangling——元素 Var 已随宿主消亡、别名退化为未定义标量）；
        // 死 ns 变量链（元素/裸名）一律 dangling-namespace（Var 仍在、
        // 宿主 ns 失效——tclsh 的 DANGLINGVAR 先于数组形态判定）。
        if let Some(elem) = self.dead_link_error(name) {
            if elem && name.contains('(') {
                return Err(Error::runtime(
                    format!("can't set \"{}\": variable isn't array", name),
                    ErrorCode::Generic,
                ));
            }
            let what = if elem {
                "element in deleted array"
            } else {
                "variable in deleted namespace"
            };
            return Err(Error::runtime(
                format!("can't set \"{}\": upvar refers to {}", name, what),
                ErrorCode::Generic,
            ));
        }
        self.check_parent_ns(name)?;
        if let Some((array_name, index)) = split {
            // 顶层 slot 单元（C2'）：ts 名数组化 → 槽标记 aliased（后续
            // 槽写回落名路径——`set x 7` 的 is-array 错误归属与 tclsh
            // 一致；标记漏发会让槽写静默覆盖）。（快径同做——base 命中
            // ts 名表才标，未命中零成本。）
            if let Some(ts) = self.top_slots.as_mut() {
                if let Some(i) = ts.names.iter().position(|n| n == array_name) {
                    ts.aliased[i] = true;
                }
            }
            // Fast path (T7 vars): OVERWRITE of an existing element whose
            // flat key is the name as spelled (frame array-local, or a
            // global array at "::") — one get_mut probe, zero
            // allocation.  Creation, rerouted resolution (links, dead
            // marks, aliases) and the error shapes keep the full path
            // below; degrade is a no-op here (the base already carries
            // this scope's array marker, so its slot left the frame when
            // the marker was set).
            // C1：基名带链接（含死链）即回全链。
            if self.var_arena.root().link_of(array_name).is_none() && !ns_sep {
                let mut wrote = false;
                let mut new_elem = false;
                let mut new_elem_scope_global = false;
                let array_sym = self.syms.borrow().lookup(array_name);
                if let Some(frame) = self.var_frame_mut() {
                    if frame.upvars.is_empty()
                        || !array_sym.is_some_and(|s| frame.upvars.contains_key(&s))
                    {
                        // D1 步骤 3：宿主单探测（vt 位 + 子表格——T7 快
                        // 径两跳）。arr-list 批：元素**新建**同径（镜像
                        // 下方 arena 臂）——原形 proc 局部数组的新建一律
                        // 落全链（base/idx 两次 to_string + resolve_loc
                        // 全解析），setup 循环面每元素 ~3× 于 arena 新
                        // 建。stamp 门控 + env 同步在写尾统走（frame 借
                        // 用活着不能调 &mut self——挪出 if let）。
                        if let Some(host) = frame.vt.get_mut(array_name) {
                            if host.is_array() {
                                // 元素喉单探测直落（有值覆写原位 / 无格与
                                // 占位格 land 新建——get_mut 预探测的那趟
                                // 链走与 land_element 内部重合，新建面免
                                // 双走链；键为名字的下标切片，无整值可移
                                // 交，照走 &str 形）。占位上值 = 新建序位，
                                // 同 land_value_str 语义。
                                let new = host
                                    .elements
                                    .as_deref_mut()
                                    .map(|t| t.land_element(index, value.clone()))
                                    .unwrap_or(false);
                                if new {
                                    host.elem_count += 1;
                                }
                                new_elem = new;
                                wrote = true;
                            }
                        }
                    }
                } else if self.syms.borrow().get(self.current_namespace) == "::" {
                    // D1 步骤 3：arena 权威子表格写（宿主单探测）。
                    // t7 数组批（步 4）：元素**新建**同径——原形只覆盖
                    // 既有元素，新建一律落下方全链（base/idx 两次
                    // to_string + resolve_loc + bump_stamp 的 resolve）
                    // ——write-new 面每迭代三配。子表 land_element 与
                    // global_elem_insert 同一咽喉（计数/历史随新建在咽
                    // 喉内）；stamp 只在有搜索/戳账本在席时 bump（账本
                    // 空 = 无捕获戳可失效，跳过不可观察——array search
                    // 首启即建账，此后 bump 恢复）；env 同步照慢径。
                    let host_opt = if site != super::NO_VAR_SITE {
                        let cell =
                            &self.base_site_hints[(site as usize) & (super::BASE_SITE_WAYS - 1)];
                        self.var_arena
                            .root_mut()
                            .host_for_write_site(array_name, cell)
                    } else {
                        self.var_arena.root_mut().host_for_write(array_name)
                    };
                    let outcome = match host_opt {
                        Some(host) if host.is_array() => {
                            // 元素喉单探测直落（帧域孪生臂同形——有值
                            // 覆写原位 / 无格与占位格 land 新建，新建
                            // 面免 get_mut 预探测的双走链）。
                            let new = host
                                .elements
                                .as_deref_mut()
                                .map(|t| t.land_element(index, value.clone()))
                                .unwrap_or(false);
                            if new {
                                host.elem_count += 1;
                                new_elem_scope_global = true;
                            }
                            true
                        }
                        _ => false,
                    };
                    if outcome {
                        new_elem = new_elem_scope_global;
                        wrote = true;
                    }
                }
                if new_elem {
                    // 两域新建尾注记（stamp 门控同前——账本空跳过；
                    // env 同步照快径 New 臂）。
                    if !self.array_searches.is_empty() || !self.array_stamps.is_empty() {
                        let loc = if new_elem_scope_global {
                            VarLoc::Global(array_name.to_string())
                        } else {
                            let fi = self.var_frame_idx().unwrap_or(usize::MAX);
                            VarLoc::Frame(fi, self.syms.borrow_mut().intern(array_name))
                        };
                        self.bump_stamp(&loc);
                    }
                }
                if wrote {
                    // env 同步：写尾统走（覆写与新建成子同面——
                    // clock-38.x 的 foreach env(TZ) 迭代覆写依赖此）。
                    self.env_proc_sync(array_name, index, Some(&value));
                    // Same tail as the slow path: traces fire after the
                    // write; a fired write trace returns the variable's
                    // new value (D-36).  无宿主（n_trace_hosts == 0）时
                    // fire 一趟是可证空转且白付 resolve_loc/stamp_key 的
                    // 两次分配——read_var 同款门控前置（t7 micro-write
                    // 每迭代一发）。
                    let host_before = if self.debug.n_trace_hosts != 0 {
                        self.array_host_ref(&self.resolve_loc(array_name))
                    } else {
                        None
                    };
                    let fired = if self.debug.n_trace_hosts != 0 {
                        self.fire_traces(array_name, Some(index), "write")
                            .map_err(|e| {
                                Error::runtime(
                                    format!("can't set \"{}\": {}", name, e),
                                    ErrorCode::Generic,
                                )
                            })?
                    } else {
                        false
                    };
                    if fired {
                        // 写回调把整个数组删除并重建：tclsh 的 set 结果
                        // 为空串（trace-16.14；请求的写不再落到新数组）。
                        if let Some(h0) = host_before {
                            let h1 = self.array_host_ref(&self.resolve_loc(array_name));
                            if h1.as_ref() != Some(&h0) {
                                return Ok(Value::empty());
                            }
                        }
                        return Ok(self.get_var(name).map(|v| v.clone()).unwrap_or_default());
                    }
                    return Ok(value);
                }
            }
            // Array-ification of a slotted name migrates the frame back to
            // the name-keyed store (element keys are flat map entries; the
            // slot model has no element form).
            self.degrade_frame_local_here(array_name);
            let base = array_name.to_string();
            let idx = index.to_string();
            // 数组基解析走 resolve_loc（Tcl 9：裸名只落当前 ns 的表，
            // 不再链到全局；元素读写同键）。
            let loc = self.resolve_loc(array_name);
            let base_key_owned = loc.base_name(&self.syms.borrow()).to_string();
            if let Some((base, msg)) = Self::elem_alias_array_err(&base_key_owned, name, "set") {
                crate::interp::commands::list::set_error_code(self, &ec::lookup_varname(&base));
                return Err(Error::runtime(msg, ErrorCode::Generic));
            }
            if self.loc_is_array(&loc) {
                // D1 步骤 1/3：存在性 = 插入的新建位；元素经子表直落
                // （loc_elem_insert——免平键构建/再拆；计数/历史随新建
                // 在咽喉内——计数位点与旧 elem_counts 同面）。
                let existed = !self.loc_elem_insert(&loc, index, value.clone());
                if !existed {
                    // New element: element-set mutation invalidates searches.
                    self.bump_stamp(&loc);
                }
                self.env_proc_sync(&base, &idx, Some(&value));
            } else if self.loc_base_exists(&loc) {
                let base = name.split('(').next().unwrap_or(name);
                crate::interp::commands::list::set_error_code(self, &ec::lookup_varname(&base));
                return Err(Error::runtime(
                    format!("can't set \"{}\": variable isn't array", name),
                    ErrorCode::Generic,
                ));
            } else {
                // Create the array: marker + base key (for enumeration and
                // `info exists`) + the first element.
                let base_key = loc.base_name(&self.syms.borrow()).to_string();
                self.loc_mark_array(&loc);
                self.loc_insert(&loc, base_key, Value::empty());
                self.loc_elem_insert(&loc, index, value.clone());
                self.env_proc_sync(&base, &idx, Some(&value));
            }
            // Write traces fire after the write lands; a trace error is
            // reported as the set's failure (trace-0.0) but the write
            // itself persists.  门控同快径（无宿主不付 resolve/stamp 分配）。
            let host_before = if self.debug.n_trace_hosts != 0 {
                self.array_host_ref(&self.resolve_loc(&base))
            } else {
                None
            };
            if self.debug.n_trace_hosts != 0 {
                self.fire_traces(&base, Some(&idx), "write").map_err(|e| {
                    Error::runtime(format!("can't set \"{}\": {}", name, e), ErrorCode::Generic)
                })?;
                if let Some(h0) = host_before {
                    let h1 = self.array_host_ref(&self.resolve_loc(&base));
                    if h1.as_ref() != Some(&h0) {
                        return Ok(Value::empty());
                    }
                }
            }
        } else {
            // Fast path: unqualified scalar write hitting an existing
            // variable in the innermost frame (or the global table at
            // "::" top level) — no upvar/dead link, not an array.  One
            // get_mut probe, zero allocations; creation, links, arrays
            // and qualified names keep the slow path below (same errors,
            // same trace firing).
            if !has_ns_sep(name) && self.var_arena.root().link_count() == 0 {
                let mut wrote = false;
                let nsym = self.syms.borrow().lookup(name);
                if let Some(frame) = self.var_frame_mut() {
                    if (frame.upvars.is_empty()
                        || !nsym.is_some_and(|s| frame.upvars.contains_key(&s)))
                        && !frame_local_is_array(frame, name)
                    {
                        match frame.slot_index_of(name) {
                            // Slotted name: write the cell (creation of an
                            // unset slot reaches here via the slow path's
                            // store_var, which consults the same table).
                            Some(i) => {
                                frame.slots[i] = value.clone();
                                wrote = true;
                            }
                            None => {
                                // D1 步骤 2：vt 权威格写。
                                let landed = match frame_local_get_mut(frame, name) {
                                    Some(cell) => {
                                        *cell = value.clone();
                                        true
                                    }
                                    None => false,
                                };
                                wrote = landed;
                            }
                        }
                    }
                } else if self.syms.borrow().get(self.current_namespace) == "::"
                    && self.var_arena.root().link_count() == 0
                    && (self.arrays_env_only || !self.global_is_array(name))
                {
                    if self.global_overwrite(name, &value) {
                        wrote = true;
                    }
                } else if self.syms.borrow().get(self.current_namespace) != "::"
                    && self.var_arena.root().link_count() == 0
                {
                    // T4 vars：ns 体裸名覆写（命令径）——键栈上拼，键已
                    // 存在才原地写；新建（含 variable 声明无值目标）落
                    // 点归下方全链（store_var 的 9.1 落点）。
                    let mut buf = [0u8; 64];
                    if let Some(key) = {
                        let cns = self.syms.borrow().get(self.current_namespace).to_string();
                        stack_ns_key(&cns, name, &mut buf)
                    } {
                        if self.global_any_array() && self.global_is_array(key) {
                            // 数组语义（is-array 错误文本归属全链）。
                        } else if self.global_overwrite(key, &value) {
                            wrote = true;
                        }
                    }
                }
                if wrote {
                    if self.debug.n_trace_hosts != 0 {
                        let fired = self.fire_traces(name, None, "write").map_err(|e| {
                            Error::runtime(
                                format!("can't set \"{}\": {}", name, e),
                                ErrorCode::Generic,
                            )
                        })?;
                        // tclsh：write trace 改写后返回改写值（D-36）。
                        if fired {
                            return Ok(self.get_var(name).map(|v| v.clone()).unwrap_or_default());
                        }
                    }
                    return Ok(value);
                }
            }
            // Tcl 9：裸名写只落当前 ns 的表（无全局链；同名全局不写、
            // 其上的写 trace 也不触发——S9/S14）。落点由 resolve_loc 决定。
            let loc = self.resolve_loc(name);
            // 链接/别名目标为元素形式（深水 DIFF-6：upvar 0 ::a(e) x 的
            // 链接写原按裸键直插，数组标记/元素路由全失）——以限定元素
            // 名重入，走数组元素写全链，与直接 `set ::a(e)` 同形。良构
            // 守卫：须以 ) 收尾（set-old-4.5 的 `a(bcd` 半开名是标量，
            // 递归即无穷）。
            // X7（upvar-5.5/N6.1 本体）：元素别名写的 fire 换目标
            // 基/元素，name1 = 调用词——Global 落点走限定量形重入，
            // Frame 字面落点（`upvar foo(c) x1` 的跨帧形）走 loc 域
            // fire（名字面对跨帧宿主不可达）。
            {
                let elem_target: Option<(VarLoc, String)> = match &loc {
                    VarLoc::Global(k) if k.ends_with(')') && k.contains('(') => split_array_ref(k)
                        .map(|(b, i)| (VarLoc::Global(b.to_string()), i.to_string())),
                    VarLoc::Frame(i, k) => {
                        let ks = self.syms.borrow().get(*k).to_string();
                        if ks.ends_with(')') && ks.contains('(') {
                            split_array_ref(&ks).map(|(b, ti)| {
                                let bid = self.syms.borrow_mut().intern(b);
                                (VarLoc::Frame(*i, bid), ti.to_string())
                            })
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                if let Some((hl, ti)) = elem_target {
                    // 元素别名写的 environ 同步（tclEnv 写 trace 面目标
                    // 解析形——upvar #0 env(k) x 的 `set x` 与直写
                    // env(k) 同律，env-7.5/7.7 钉形）。env 门内（同
                    // icu_ffi 门）：无 env feature 的构建组合无此同步面。
                    #[cfg(feature = "env")]
                    self.env_sync_resolved(&hl, &ti, Some(&value));
                    // tclsh 序：写先落地、fire 后行、改写后重读（D-36）。
                    self.store_var(name, value.clone());
                    let fired = self.fire_traces_loc(&hl, &ti, "write", name);
                    if let Err(e) = fired {
                        return Err(Error::runtime(
                            format!("can't set \"{}\": {}", name, e),
                            ErrorCode::Generic,
                        ));
                    }
                    if fired.unwrap_or(false) {
                        return Ok(self.get_var(name).map(|v| v.clone()).unwrap_or_default());
                    }
                    return Ok(value);
                }
            }
            if let VarLoc::Global(k) = &loc {
                if k.ends_with(')') && k.contains('(') {
                    let q = format!("::{}", k);
                    // X7（upvar-5.5/N6.1）：元素别名写的 fire name1 =
                    // 调用词（x1）——重入即换道，目标面取用即清。
                    self.debug.trace_name1 = Some(name.to_string());
                    return self.set_var(&q, value);
                }
            }
            if self.loc_is_array(&loc) {
                return Err(Error::runtime(
                    format!("can't set \"{}\": variable is array", name),
                    ErrorCode::Generic,
                ));
            }
            self.store_var(name, value.clone());
            let fired = self.fire_traces(name, None, "write").map_err(|e| {
                Error::runtime(format!("can't set \"{}\": {}", name, e), ErrorCode::Generic)
            })?;
            // tclsh：write trace 改写变量后 set 返回改写后的值（trace
            // 落地后重读；trace 若删了变量则回空串）。
            return Ok(if fired {
                self.get_var(name).map(|v| v.clone()).unwrap_or_default()
            } else {
                value
            });
        }
        Ok(value)
    }

    /// arr-list 批：`array set` 批量直插（tclsh objv 直插的对应面）。
    ///
    /// 原形逐对 `format!("{}({})")` + 全链 `set_var`：80k 对 ~420M ins
    /// （oracle ~48M，8.7×）——每对付一次名字拼接 + 两次哈希探测 +
    /// 守卫链扫描。批径把宿主解析上提一次、错误形状前置复刻、元素对
    /// 直落子表（有值覆写格 / land_element 新建——与逐对快径同咽喉，
    /// 计数/历史/插入序随之）。
    ///
    /// 前提（语义门控，任一不满足回逐对慢径 Ok(false)）：
    /// - `n_trace_hosts == 0`（每对 write-fire 可证空转——慢径同门）；
    /// - 无常量标记（const_globals/帧 consts 空——每对 const 检查空转）；
    /// - 名字无 `::` 限定（check_parent_ns 对非限定名空转，前置已查）；
    /// - 宿主解析只走 frame 域 / 顶层 :: 域（其余形态逐对慢径原样）；
    /// - 死链/别名/瞬态不含基名（set_var 快径同守卫）。
    /// 错误形状前置复刻（逐对语义首对报错即中止、无落对）：ts 槽标量
    /// （`can't set "a(k)": variable isn't array`——set-old-8.35 面）。
    /// 标量宿主回逐对（慢径给出 TCL LOOKUP VARNAME 形）。
    ///
    /// 返回 Ok(true)=批量完成；Ok(false)=回逐对慢径；Err=前置错误。
    /// `env` 数组整批回逐对（env 同步逐对语义原样）。
    ///
    /// `pairs: &mut [Value]`：批内键/值对以**移交**消费（键 Value 经
    /// [`Value::into_key_rc`] 移交给新键槽——tcl objv 语义：表保留计
    /// 算所得对象；消费位以 unset 占位回填，调用方在 Ok(false) 回逐对
    /// 时不会再读它们——Ok(false) 只在任何批内消费前返回）。
    pub(crate) fn array_set_batch(
        &mut self,
        array_name: &str,
        pairs: &mut [Value],
    ) -> Result<bool> {
        if pairs.is_empty() || array_name == "env" || has_ns_sep(array_name) {
            return Ok(false);
        }
        // C1：基名带链接（含死链）→ 批量回逐对。
        if !self.const_globals.is_empty() || self.var_arena.root().link_of(array_name).is_some() {
            return Ok(false);
        }
        if let Some(frame) = self.var_frame() {
            if frame.consts.is_some() {
                return Ok(false);
            }
            if !frame.upvars.is_empty() && frame.upvar_contains(&self.syms, array_name) {
                return Ok(false);
            }
        }
        // ts 槽位前置复刻（镜像 set_var 首臂：基名在席且未别名化且有
        // 值 → 首对报错即中止；别名化/无值槽 → 落名域写）。无 pairs
        // 空守卫已在函数头（ts 臂取 pairs[0] 需非空）。
        if let Some(ts) = self.top_slots.as_mut() {
            if let Some(i) = ts.names.iter().position(|n| n == array_name) {
                if !ts.aliased[i] && !ts.values[i].is_unset() {
                    let first = format!("{}({})", array_name, pairs[0].as_str());
                    return Err(Error::runtime(
                        format!("can't set \"{}\": variable isn't array", first),
                        ErrorCode::Generic,
                    ));
                }
                ts.aliased[i] = true;
            }
        }
        // 宿主定位：一次 resolve_loc（ns 体帧等重定向形态与逐对慢径
        // 同址——set_var 慢径同样以 loc 落写；裸名+帧域错位会让创建
        // 与复查分家）。宿主形态：缺席 → 同 set_var 慢径建数组
        // （degrade + mark + 空基值——数组化世代/插入序随之）；标量
        // → 回逐对（慢径错误形状原样：TCL LOOKUP VARNAME + can't
        // set）。
        let loc = self.resolve_loc(array_name);
        let (scope_i, base) = match &loc {
            VarLoc::Frame(i, n) => (Some(*i), self.syms.borrow().get(*n).to_string()),
            VarLoc::Global(n) => (None, n.clone()),
        };
        let host_is_array = match scope_i {
            Some(i) => self.frames[i].vt.get(&base).map(|v| v.is_array()),
            None => self.var_arena.root().get(&base).map(|v| v.is_array()),
        };
        match host_is_array {
            Some(true) => {}
            Some(false) => return Ok(false),
            None => {
                self.degrade_frame_local_here(array_name);
                let base_key = loc.base_name(&self.syms.borrow()).to_string();
                self.loc_mark_array(&loc);
                self.loc_insert(&loc, base_key, Value::empty());
            }
        }
        let host = match scope_i {
            Some(i) => self.frames[i]
                .vt
                .get_mut(&base)
                .expect("array host just verified"),
            None => self
                .var_arena
                .root_mut()
                .get_mut(&base)
                .expect("array host just verified"),
        };
        // 桶数/槽/插入序预配（一次到位——逐对倍增的重挂与搬移退役）。
        if let Some(t) = host.elements.as_deref_mut() {
            t.reserve_slots(pairs.len() / 2);
            t.reserve_buckets(pairs.len() / 2);
        }
        let mut any_new = false;
        // 键整值移交直落（键散值→key 元素喉单探测——get_mut 预探测的
        // 那趟链走与 land_element 内部重合，新建/占位面免双走链；键
        // Value 移交新键槽，覆盖面旧值原位覆写）。占位格上值 = 新建
        // 序位，与逐对快径语义逐字同（插入序 = 对序）。
        for pair in pairs.chunks_exact_mut(2) {
            let k = std::mem::replace(&mut pair[0], Value::unset());
            let v = std::mem::replace(&mut pair[1], Value::unset());
            let new = host
                .elements
                .as_deref_mut()
                .map(|t| t.land_element_kv(k, v))
                .unwrap_or(false);
            if new {
                host.elem_count += 1;
            }
            any_new |= new;
        }
        if any_new && (!self.array_searches.is_empty() || !self.array_stamps.is_empty()) {
            // 逐对新建的 stamp 失效合并为一次 bump——stamp 只承载等值
            // 比较（搜索戳 vs 现戳），次数不可观察；搜索清空/计数归零
            // 幂等。env 已整批回逐对（门控），无逐对 env 同步面。
            self.bump_stamp(&loc);
        }
        Ok(true)
    }

    /// The slot a change to the scalar `name` writes, for making the
    /// change in place (tclsh: mutate the refcnt==1 object in the
    /// variable's own table entry).  `f` runs on the resolved cell when
    /// every guard for the mutation fast path holds: unqualified scalar
    /// name, no upvar/dead link, not an array, no variable traces
    /// registered anywhere, and the variable currently exists; `None`
    /// (f never runs) otherwise — callers fall back to the commands' own
    /// paths, which go through `set_var`.  Nothing is taken out of a
    /// table — a value lifted out and put back used to leave a second
    /// entry in the scope's insertion log, and a listing replays a
    /// second entry as a variable made anew: it jumped to the head of
    /// its bucket.
    ///
    /// D1 步骤 5：全局臂的 `f` 单次施加于 arena 权威格（[`Self::
    /// global_cell`]——镜像退役后无需可重放）；ts/帧臂同。返回值取
    /// arena 施加的产出。
    ///
    /// 返回形的分层：外层 `None` = 无格可施（守卫拦截/变量缺席——
    /// 调用方回落全链）；内层 `None` = 格在席但 `f` 婉拒（[`Self::
    /// with_dict_slot`] 据此**不**再试 link 臂——旧 with_dict_slot 的
    /// 语义）。[`Self::with_var_slot`] 是拍平的便利形。
    pub(crate) fn with_var_slot_res<R>(
        &mut self,
        name: &str,
        mut f: impl FnMut(&mut Value) -> Option<R>,
    ) -> Option<Option<R>> {
        if has_ns_sep(name)
            || name.contains('(')
            || (self.debug.n_trace_hosts != 0 && self.trace_set_of(name).is_some())
        {
            return None;
        }
        // The in-place cell mutation (`append`/`lappend`/`dict set`/…)
        // must not pass a constant's write barrier; the command's name
        // path raises the tclsh can't-set error.
        if self.is_const_marked(name) {
            return None;
        }
        // 顶层 slot 单元（C2'）：名路径——ts 权威。
        if let Some(ts) = self.top_slots.as_ref() {
            if self.frames.is_empty() && self.syms.borrow().get(self.current_namespace) == "::" {
                if let Some(i) = ts.names.iter().position(|n| n == name) {
                    if ts.aliased[i] {
                        return None;
                    }
                    if !ts.values[i].is_unset() {
                        // 若 ts 槽与全局表双持同一堆箱（如 FlushOnly 或
                        // LoadLocal cache-fill 留下的镜像拷贝），在就地变更前
                        // 释放全局镜像的冗余引用（rc 2→1 免整表 COW）。ts 槽
                        // 非 unset 时 ts 即权威存储，下次 top_flush 会写回真值；
                        // 以立即数 0 占位（零分配，保持 has_value() 与插入序）。
                        let shared_bits = ts.values[i].shared_heap_bits();
                        if shared_bits != 0 {
                            if let Some(var) = self.var_arena.root_mut().get_mut(name) {
                                if var.has_value() && var.value.shared_heap_bits() == shared_bits {
                                    var.value = Value::from_int(0);
                                }
                            }
                        }
                        let cell = &mut self.top_slots.as_mut().unwrap().values[i];
                        return Some(f(cell));
                    }
                    // unset 槽（分派边界 invalidate 后的首个名路径触达）：
                    // 槽 unset ⟺ 全局真值（invalidate 恒随 flush 后）。
                    // - 立即数（如 incr 循环计数器 i）：拉回 ts 槽后就地闭包，
                    //   零引用计数共享，后续 LoadLocal 命中槽快径（保 t7 热径）；
                    // - 堆箱值（Dict/List/String 等）：若克隆拉回 ts 会导致
                    //   ts 与全局双持同一 VPtr（rc==2 → 每次就地改写触发整表
                    //   COW 克隆，顶层 dict set/lappend/append 退化 O(N²)）；
                    //   直接经 global_cell 原地修改全局唯一所有权格，槽维持 unset
                    //   （后续 LoadLocal 回落全局拉新、flush 跳过 unset 槽）。
                    if self.var_arena.root().link_of(name).is_some() {
                        return None;
                    }
                    if !self.arrays_env_only && self.global_is_array(name) {
                        return None;
                    }
                    match self.global_get(name) {
                        Some(v) if v.is_imm() => {
                            let pulled = v.clone();
                            let ts = self.top_slots.as_mut().unwrap();
                            ts.values[i] = pulled;
                            let cell = &mut ts.values[i];
                            return Some(f(cell));
                        }
                        Some(_) => {
                            return self.global_cell(name, f);
                        }
                        None => return None,
                    }
                }
                // 非槽名 → 落下方全局路径
            }
        }
        // The predicate over the two fields, not [`Self::var_frame_idx`]:
        // this function returns a reference into one table or the other,
        // and a method call on the whole interpreter does not borrow that
        // way.
        let frame = scope_frame_idx(&self.frames, self.ns.ns_stack.len())
            .and_then(|i| self.frames.get_mut(i));
        if let Some(frame) = frame {
            if !frame.upvars.is_empty() && frame.upvar_contains(&self.syms, name) {
                return None;
            }
            // D1 步骤 2：数组基位读走 vt（frame_local_is_array——权威
            // 位；成本形 = 旧 array_locals 空集守卫的快索引探测）。
            if frame_local_is_array(frame, name) {
                return None;
            }
            match frame.slot_index_of(name) {
                // Slotted name: the slot is the canonical store; an unset
                // cell is the undefined variable.
                Some(i) => {
                    let cell = frame.slots.get_mut(i)?;
                    if cell.is_unset() {
                        return None;
                    }
                    Some(f(cell))
                }
                // D1 步骤 2：vt 权威格。
                None => frame_local_get_mut(frame, name).map(|cell| f(cell)),
            }
        } else {
            if self.syms.borrow().get(self.current_namespace) == "::" {
                if self.var_arena.root().link_of(name).is_some() {
                    return None;
                }
                if !self.arrays_env_only && self.global_is_array(name) {
                    return None;
                }
                return self.global_cell(name, f);
            }
            // T4 vars：ns 体裸名（incr 热径）——键栈上拼，与 scalar
            // 直写守卫同一构造；数组语义与超长回落真 incr（其建名、
            // 非整数与溢出错误文本归它）。
            let mut buf = [0u8; 64];
            let key = {
                let cns = self.syms.borrow().get(self.current_namespace).to_string();
                stack_ns_key(&cns, name, &mut buf)
            }?;
            if self.var_arena.root().link_of(key).is_some() {
                return None;
            }
            if !self.arrays_env_only && self.global_is_array(key) {
                return None;
            }
            self.global_cell(key, f)
        }
    }

    /// [`Self::with_var_slot_res`] 拍平形（无格与婉拒同形 `None`——
    /// `incr`/`lappend`/`append` 的回落不区分二者）。
    pub(crate) fn with_var_slot<R>(
        &mut self,
        name: &str,
        f: impl FnMut(&mut Value) -> Option<R>,
    ) -> Option<R> {
        self.with_var_slot_res(name, f).flatten()
    }

    /// [`Self::with_var_slot`] where plain frame-local travel won't do:
    /// the proc-level `variable` link (`UpvarLink::Global` — the alias a
    /// `variable` declaration installs to the owning namespace's
    /// variable), qualified names (`::m …`), and bare/relative-qualified
    /// names at eval level under the namespace's canonical write key.
    /// Same guards; nothing is taken out of a table (see
    /// [`Self::with_var_slot`]).
    ///
    /// The store keys here mirror `store_var`/`resolve_loc` exactly
    /// (`follow_flat_key` over the split/canonical forms).  全局臂同
    /// [`Self::with_var_slot_res`]（arena 权威格）。返回形分层同上。
    pub(crate) fn with_var_slot_link_res<R>(
        &mut self,
        name: &str,
        f: impl FnMut(&mut Value) -> Option<R>,
    ) -> Option<Option<R>> {
        if name.contains('(')
            || (self.debug.n_trace_hosts != 0 && self.trace_set_of(name).is_some())
        {
            return None;
        }
        // A guard rejection in with_var_slot_res (constant) must not be
        // retried through this link/qualified fallback arm: the command's
        // generic path owns the can't-set error.
        if self.is_const_marked(name) {
            return None;
        }

        // (0) Leading-`::` names are frame-independent: even inside a
        //     proc they address the global table (resolve_loc's
        //     split_global arm short-circuits the frame walk).
        if let Some(gname) = Self::split_global(name) {
            let key = gname;
            if !self.arrays_env_only && self.global_is_array(&key) {
                return None;
            }
            return self.global_cell(&key, f);
        }

        // (1) Proc level: only the `variable` command's namespace link.
        //     Unlinked proc locals are handled by with_var_slot.
        if let Some(frame) = self.var_frame() {
            let target = match frame.upvar_get(&self.syms, name) {
                Some(UpvarLink::Global(g)) => self.syms.borrow().get(*g).to_string(),
                _ => return None,
            };
            // The link target is the owning namespace's qualified name;
            // keep the eval-level flat-alias redirect in step with
            // resolve_var's read path.
            let key = self.follow_flat_key(target);
            if !self.arrays_env_only && self.global_is_array(&key) {
                return None; // element/array target: scalar writes take the generic path
            }
            // Release the `variable` command's seeded local hold as well:
            // the seed shares the same Value rep as the global, and
            // leaving it in place pins the old rep so every in-place
            // write COW-copies the whole dict (the O(n)-per-op hotspot in
            // hot `variable`+`dict set` loops).  Reads refresh from the
            // global (resolve_var consults the global first); the seed
            // only keeps a mid-proc-deleted namespace variable readable.
            if let Some(frame) = self.var_frame_mut() {
                // D1 步骤 2：种子持有摘除走 vt（全量摘除）。
                frame_local_remove(frame, name);
            }
            return self.global_cell(&key, f);
        }

        // (2) Eval level: qualified (`::m`), relative-qualified (`sub::m`)
        //     and bare names all canonicalize to the namespace's
        //     canonical WRITE key (store_var's eval arm), through the
        //     flat-alias redirect exactly as resolve_loc computes it.
        let key = self.follow_flat_key(self.canonical_global(name));
        if !self.arrays_env_only && self.global_is_array(&key) {
            return None;
        }
        self.global_cell(&key, f)
    }

    /// Run `f` on the slot `dict set` changes in place — an ordinary
    /// local or global, else through a `variable` link or a qualified
    /// name (see [`Self::with_var_slot_res`] and
    /// [`Self::with_var_slot_link_res`]) — and return what it returned;
    /// `None` when no guard let the change in place, or when `f`
    /// declined (it returns `None` — the link arm is then NOT tried,
    /// exactly as the old raw-&mut resolver behaved).
    pub(crate) fn with_dict_slot<R>(
        &mut self,
        name: &str,
        f: impl FnMut(&mut Value) -> Option<R>,
    ) -> Option<R> {
        self.with_var_slot_any(name, f)
    }

    /// Generic in-place mutation slot: ordinary local/global cell first,
    /// else a proc `variable` namespace link or qualified eval name (the
    /// same resolver `dict set` uses).  Used by lappend/append so list/string
    /// accumulation through `variable` declarations stays linear.
    pub(crate) fn with_var_slot_any<R>(
        &mut self,
        name: &str,
        mut f: impl FnMut(&mut Value) -> Option<R>,
    ) -> Option<R> {
        // `f` 单次施加于权威格；首臂**有格**即止（含婉拒）——无格才
        // 走 link 臂。
        match self.with_var_slot_res(name, |cell| f(cell)) {
            Some(r) => r,
            None => match self.with_var_slot_link_res(name, |cell| f(cell)) {
                Some(r) => r,
                None => None,
            },
        }
    }

    /// The live keys of the :: table in Tcl hash-table order — bare
    /// globals and namespace variables (`n::x`), array elements left out:
    /// what `info globals` and `info vars` list from, and what the
    /// element keys of an array ride along with.
    ///
    /// D1 步骤 5：arena 插入序向量跳洞枚举（有值条目——无值 phantom
    /// 不列，与旧「globals 含键」过滤一致），经调用方的 tcl_order 重放
    /// 产出 tclsh 表序；`var_order` 插入日志的迁移期对拍退役（步骤 1-4
    /// 逐字节验证后单一来源）。
    pub(crate) fn global_var_order(&self) -> Vec<&str> {
        // An element key `n::a(k)` or `a(k)`: the array's name has a
        // parenthesised tail.
        let not_element = |k: &str| !k.rsplit("::").next().is_some_and(|last| last.contains('('));
        self.var_arena
            .root()
            .order_entries()
            // UNDEFINED 占位（`variable` 无值声明 / trace keep-alive）
            // 也在列——oracle：`variable X` 后 info vars 即列 X
            //（9.1 tcltest temporaryDirectory 钉形）；info exists 仍 0
            //（has_value 语义独立）。
            .filter(|(_, v)| v.has_value() || v.is_undefined())
            .map(|(k, _)| k.as_ref())
            .filter(|k| not_element(k))
            .collect()
    }

    /// `incr` fast path: read-modify-write an integer scalar in one slot
    /// lookup, mutating the stored value in place when it is unshared
    /// (tclsh: TclIncrObj on a refcnt==1 object — no allocation, no string
    /// rendering).  `None` whenever any guard fails — the caller falls
    /// back to the real `incr`, which owns the exact errors (undefined
    /// variable, non-integer value, overflow), creation, and trace
    /// semantics.
    pub(crate) fn incr_var_fast(&mut self, name: &str, amount: i64) -> Option<Value> {
        let r = self.incr_var_fast_impl(name, amount);
        if r.is_some() {
            crate::interp::dbgtrace::event("fast_ok", "");
        } else {
            crate::interp::dbgtrace::event("fast_none", name);
        }
        r
    }

    /// 语句窗口四 op 的执行体（exec_op 的单一分派臂转入）。整段实现
    /// 屈居 vars.rs 而非 vm_exec——后者是热径分派单元，代码增量会挪动
    /// LLVM 的内联预算（micro 矩阵 +2-5% 指令数漂移的定位与修复，见
    /// BASELINE 深水区节）。VmState 的 stack/bodies/cur_site 已
    /// pub(crate) 化以支撑此布局。
    pub(crate) fn exec_window_stmt(
        &mut self,
        code: &rtcl_parser::ByteCode,
        st: &mut super::vm_exec::VmState,
        op: &rtcl_parser::OpCode,
    ) -> Result<Value> {
        use rtcl_parser::OpCode::*;
        // SubEnd 前置（融合形）：关括号区域并还原属主命令现场——
        // op_sub_end 的逐字（vars.rs 布局下 st 字段已可见）。
        if matches!(op, SubEndIncrVarStack(_) | SubEndIncrLocalStack(_)) {
            if let Some(region) = super::vm_exec::pop_region(self, st) {
                st.cur_site = region.site();
            }
        }
        let amount = st.stack.pop().unwrap_or_else(Value::empty);
        let v = match op {
            IncrVarStack(idx) => {
                let name = code.get_const(*idx).unwrap_or("");
                self.incr_var_fast_stack(name, amount)?
            }
            SubEndIncrVarStack(idx) => {
                let name = code.get_const(u32::from(*idx)).unwrap_or("");
                self.incr_var_fast_stack(name, amount)?
            }
            IncrLocalStack(slot) => self.incr_local_slot_stack(*slot as usize, amount, code)?,
            SubEndIncrLocalStack(slot) => {
                self.incr_local_slot_stack(u32::from(*slot) as usize, amount, code)?
            }
            _ => unreachable!("exec_window_stmt"),
        };
        st.stack.push(v);
        Ok(Value::empty())
    }

    /// 语句窗口 `incr var [script]` 的名路径阶梯（`IncrVarStack` op 体
    /// 屈居 vars.rs 而非 vm_exec——vm_exec 是热径分派单元，代码增量会
    /// 挪动 LLVM 内联预算，micro 矩阵实测 +2-5% 指令数）。快径 = 小整
    /// 数量 + `incr_var_fast` 守卫集；其余一律委托真 `incr`——创建、
    /// bignum 提升、trace、`(reading increment)` 帧与精确错误全归它，
    /// 与 DynCall 形的分派逐字同。
    pub(crate) fn incr_var_fast_stack(&mut self, name: &str, amount: Value) -> Result<Value> {
        if let Some(k) = amount.as_int() {
            if let Some(v) = self.incr_var_fast(name, k) {
                return Ok(v);
            }
        }
        // dispatch 的 builtin 臂先复位（fresh error state）；回落同款。
        self.error_state.set_err_code_raised(false);
        let args = [Value::from_str("incr"), Value::from_str(name), amount];
        super::commands::misc::cmd_incr(self, &args)
    }

    /// [`Self::incr_var_fast_stack`] 的槽孪生（`IncrLocalStack` op 体）：
    /// 同 `IncrLocal` 的回落阶梯（槽快径 → 降级帧名快径 → 真 `incr`），
    /// 增量取自栈上括号结果。
    pub(crate) fn incr_local_slot_stack(
        &mut self,
        slot: usize,
        amount_v: Value,
        code: &rtcl_parser::ByteCode,
    ) -> Result<Value> {
        let name = || code.locals().get(slot).map(String::as_str).unwrap_or("");
        if self.frame_local_is_const(slot, code) {
            self.error_state.set_err_code_raised(false);
            let args = [Value::from_str("incr"), Value::from_str(name()), amount_v];
            return super::commands::misc::cmd_incr(self, &args);
        }
        if let Some(k) = amount_v.as_int() {
            if let Some(v) = self.frame_slot_incr(slot, k) {
                return Ok(v);
            }
            if let Some(v) = self.incr_var_fast(name(), k) {
                // 同 incr_local_value：incr_var_fast 成功 = 新值已落权威
                // 存储（ts 槽格或全局格），此处失效槽会把刚写的新值丢掉
                // （全局保 stale → for 条件永不达界——见 vm_exec
                // incr_local_value 内注）。
                return Ok(v);
            }
        }
        self.error_state.set_err_code_raised(false);
        let args = [Value::from_str("incr"), Value::from_str(name()), amount_v];
        super::commands::misc::cmd_incr(self, &args)
    }

    fn incr_var_fast_impl(&mut self, name: &str, amount: i64) -> Option<Value> {
        // const 标记名走真 incr（cmd_incr 顶部的 const 守卫持有其错误形）。
        if !self.const_globals.is_empty() && self.const_globals.iter().any(|c| c == name) {
            return None;
        }
        if let Some(f) = self.frames.last() {
            if f.consts.is_some() && f.consts.as_ref().unwrap().iter().any(|c| c == name) {
                return None;
            }
        }
        // T7 vars: element fast path — existing element, flat key is the
        // name as spelled, no traces registered (the command's read is
        // then silent either way), integer value.  Everything else
        // (missing element, non-int current, overflow, links, namespaces)
        // falls back to `incr` itself, which produces the same errors
        // from the same read (cmd_incr's missing-element creation, TCL
        // VALUE INTEGER, bignum widening all replay unchanged).
        if let Some((array_name, index)) = split_array_ref(name) {
            if has_ns_sep(name)
                || self.debug.n_trace_hosts != 0
                || self.var_arena.root().link_of(array_name).is_some()
            {
                return None;
            }
            let array_sym = self.syms.borrow().lookup(array_name);
            let next;
            if let Some(frame) = self.var_frame_mut() {
                if !(frame.upvars.is_empty()
                    || !array_sym.is_some_and(|s| frame.upvars.contains_key(&s)))
                {
                    return None;
                }
                // D1 步骤 3：宿主单探测（vt 位 + 子表格——T7 快径两跳）。
                let cell = match frame
                    .vt
                    .get_mut(array_name)
                    .filter(|v| v.is_array())
                    .and_then(|v| v.elements.as_deref_mut())
                    .and_then(|t| t.get_mut(index))
                    .filter(|v| v.has_value())
                {
                    Some(c) => c,
                    None => return None,
                };
                let current = cell.value.as_int()?;
                next = current.checked_add(amount)?;
                cell.value.set_int_rep(next);
            } else {
                if self.syms.borrow().get(self.current_namespace) != "::" {
                    return None;
                }
                // D1 步骤 3：arena 权威子表格（宿主单探测；P2′ 基槽提示）。
                let host = match self.var_arena.root_mut().host_for_write(array_name) {
                    Some(h) if h.is_array() => h,
                    _ => return None,
                };
                let cell = match host
                    .elements
                    .as_deref_mut()
                    .and_then(|t| t.get_mut(index))
                    .filter(|v| v.has_value())
                {
                    Some(c) => c,
                    None => return None,
                };
                let current = cell.value.as_int()?;
                next = current.checked_add(amount)?;
                cell.value.set_int_rep(next);
            }
            return Some(Value::from_int(next));
        }
        // D1 步骤 1：with_var_slot（全局臂 arena 权威格）。
        self.with_var_slot(name, |slot| {
            let current = slot.as_int()?;
            // Overflow（含 bignum 现值）属于真 `incr`——cmd_incr 的
            // BigInt 精确和（D5：9.1 任意精度默认，不回绕）。
            let next = current.checked_add(amount)?;
            slot.set_int_rep(next);
            Some(slot.clone())
        })
    }

    pub fn unset_var(&mut self, name: &str) -> Result<()> {
        self.unset_var_form(name, true)
    }

    /// `elem_trace_full=false`：整数组 unset 的逐元素扫描（array
    /// unset / unset 的数组整体路径）——元素 unset trace 的 name1 用裸
    /// 数组名（9.1 实测：`array unset tb` 的 tb(j) trace 是
    /// {tb j unset}，而 `unset tb(j)` 直接元素 unset 是
    /// {tb(j) j unset}、`unset ::tc(k)` 是 {::tc(k) k unset}——name1 =
    /// unset 写下的全名，C 阶段钉形）。
    pub fn unset_var_form(&mut self, name: &str, elem_trace_full: bool) -> Result<()> {
        // unset 一个链接名后：**保留链接**（set-old-7.9/upvar-3.6：
        // 后续写经链接重建目标），但清掉别名自己的帧局部值（trace-16.x
        // 的“空值幻影”根因：目标已删而缓存值仍在，read 返回 ""）。
        let alias = self.var_frame_idx().and_then(|fi| {
            let sym = self.syms.borrow().lookup(name)?;
            self.frames
                .get(fi)?
                .upvars
                .contains_key(&sym)
                .then_some((fi, sym))
        });
        let r = self.unset_var_form_inner(name, elem_trace_full);
        if r.is_ok() {
            if let Some((fi, _)) = alias {
                if let Some(f) = self.frames.get_mut(fi) {
                    let _ = frame_local_remove(f, name);
                }
            }
        }
        r
    }

    fn unset_var_form_inner(&mut self, name: &str, elem_trace_full: bool) -> Result<()> {
        // const 守卫（tclVar.c 2547：unset 路径的 ISCONST）。
        if let Some(e) = self.const_unset_err(name) {
            return Err(e);
        }
        if let Some((array_name, index)) = split_array_ref(name) {
            let base = array_name.to_string();
            let idx = index.to_string();
            // 数组基解析走 resolve_loc（Tcl 9：裸名只落当前 ns 的表）。
            let loc = self.resolve_loc(array_name);
            let base_key_owned = loc.base_name(&self.syms.borrow()).to_string();
            if let Some((base, msg)) = Self::elem_alias_array_err(&base_key_owned, name, "unset") {
                crate::interp::commands::list::set_error_code(self, &ec::lookup_varname(&base));
                return Err(Error::runtime(msg, ErrorCode::Generic));
            }
            if self.loc_is_array(&loc) {
                if self.loc_elem_remove(&loc, index) {
                    // Removed element: mutation invalidates searches
                    // （D1 步骤 3：计数 −1 在摘除咽喉内）。
                    self.bump_stamp(&loc);
                    self.env_proc_sync(&base, &idx, None);
                    // Unset traces fire after deletion; errors are
                    // discarded (tclsh: the unset still succeeds).
                    // 9.1：元素 unset 的 name1 = unset 写下的全名
                    // （ta(k) / ::ta(k)），n2 = 元素。先快照并摘除元素
                    // 记录，再火——回调内 trace info 不再看到自身
                    // （trace-10.3）。
                    let (whole, elems) = self.take_elem_firing(&base, &idx, "unset");
                    // 用删除前解析的 loc（局部数组=Frame → name1=base；
                    // 全局数组=写下的全名）——删除后重解析会误导到同名
                    // 全局（trace-4.4/4.5 vs c_trace 探针）。
                    let stamp = stamp_key(&loc, &self.syms);
                    // 9.1：全局数组的直元素 unset name1=写下的全名
                    // （ta(k)/::tc(k)）；帧局部数组 name1=base
                    // （trace-4.4/4.5 的 test 体局部形）。n2=元素。
                    // tclsh 的编译单元把字面 `x(1)` 拆成 base/elem 传给
                    // trace（name1=裸名）；只有最外层直接 eval（脚本
                    // 顶层）才保留写下的全名。eval_depth 就是这条分界。
                    let name1 = match &loc {
                        VarLoc::Global(_) if self.eval_depth <= 1 && self.frames.is_empty() => {
                            Some(name.to_string())
                        }
                        _ => None,
                    };
                    let _ = self.fire_scripts(
                        &stamp,
                        &base,
                        Some(&idx),
                        "unset",
                        true,
                        name1.as_deref(),
                        whole,
                        elems,
                        false,
                        None,
                    );
                    let _ = elem_trace_full;
                    Ok(())
                } else {
                    // tclsh：对缺失元素的 unset 仍触发 unset trace（且抹
                    // 该元素的记录——trace-14.17 族，D-37⑤）。name1 形
                    // 同上（全名 / 裸名按调用方）。宿主在席（在席火），
                    // 火后抹该元素的记录。
                    let (whole, elems) = self.take_elem_firing(&base, &idx, "unset");
                    // 用删除前解析的 loc（局部数组=Frame → name1=base；
                    // 全局数组=写下的全名）——删除后重解析会误导到同名
                    // 全局（trace-4.4/4.5 vs c_trace 探针）。
                    let stamp = stamp_key(&loc, &self.syms);
                    // tclsh 的编译单元把字面 `x(1)` 拆成 base/elem 传给
                    // trace（name1=裸名）；只有最外层直接 eval（脚本
                    // 顶层）才保留写下的全名。eval_depth 就是这条分界。
                    let name1 = match &loc {
                        VarLoc::Global(_) if self.eval_depth <= 1 && self.frames.is_empty() => {
                            Some(name.to_string())
                        }
                        _ => None,
                    };
                    let _ = self.fire_scripts(
                        &stamp,
                        &base,
                        Some(&idx),
                        "unset",
                        true,
                        name1.as_deref(),
                        whole,
                        elems,
                        false,
                        None,
                    );
                    let _ = elem_trace_full;
                    crate::interp::commands::list::set_error_code(self, &ec::lookup_element(&idx));
                    Err(Error::runtime(
                        format!("can't unset \"{}\": no such element in array", name),
                        ErrorCode::NotFound,
                    ))
                }
            } else if self.loc_base_exists(&loc) {
                crate::interp::commands::list::set_error_code(self, &ec::lookup_varname(&base));
                Err(Error::runtime(
                    format!("can't unset \"{}\": variable isn't array", name),
                    ErrorCode::Generic,
                ))
            } else {
                crate::interp::commands::list::set_error_code(self, &ec::lookup_varname(&base));
                Err(Error::runtime(
                    format!("can't unset \"{}\": no such variable", name),
                    ErrorCode::NotFound,
                ))
            }
        } else {
            let given = name.to_string();
            // C1 链接 Var 化：解析随链（resolve_loc 内 follow）——unset
            // 写穿目标。别名条目（链接记录）随成功的 unset 一并消耗
            // （oracle U1：unset 别名 = 目标 unset + 别名 Var 出表）；
            // key0 = 跟链前的本域平键（eval 级才有帧外链接记录）。
            let key0 = if self.var_frame_idx().is_none() {
                Some(self.canonical_global(name))
            } else {
                None
            };
            let loc = self.resolve_loc(name);
            if self.loc_is_array(&loc) {
                // tclsh：整数组 unset 逐元素触发 {a k unset}（D-37③，
                // per-Var 销毁序——元素 trace 先于整变量 trace）。元素名
                // 必须在删除前枚举。D1 步骤 4：快照先行——TraceSet 随宿
                // 主摘除离场，逐元素/整变量火从快照触发（记录在自身
                // unset 触发期间对 trace info 不可见——oracle 钉形）。
                let (sk, snap) = self.take_trace_set(&given);
                let has_elem_unset = snap.as_ref().is_some_and(|s| {
                    s.elem
                        .iter()
                        .any(|(_, ts)| ts.iter().any(|t| t.ops.iter().any(|o| o == "unset")))
                });
                // 元素名先枚举；元素 unset trace 在**删除之后**火
                // （trace-4.6：回调读元素必须 already gone）。
                let elem_names = if has_elem_unset {
                    self.array_element_names(&given)
                } else {
                    Vec::new()
                };
                // D1 步骤 3：搜索/戳键 = 宿主 VarRef——宿主句柄须在摘
                // 除前解出（摘除后代数即失效）。
                let host = self.array_host_ref(&loc);
                self.loc_remove_array(&loc);
                // Element aliases into this array now error on write
                // (var-1.17: `upvar 0 arr(1) foo; unset arr; set foo(3)` →
                // "element in deleted array").
                self.deaden_element_links(&loc);
                // Whole-array unset kills its searches and stamp. Unset
                // traces fire after the deletion.
                if let Some(r) = &host {
                    self.array_searches.remove(r);
                    self.array_stamps.remove(r);
                }
                for e in elem_names {
                    let _ = self.fire_trace_snapshot(
                        &sk,
                        &given,
                        Some(&e),
                        "unset",
                        snap.as_deref(),
                        false,
                    );
                }
                let _ = self.fire_trace_snapshot(&sk, &given, None, "unset", snap.as_deref(), true);
                self.unset_consume_alias(&key0, &loc);
                Ok(())
            } else if self.loc_base_exists(&loc) {
                // D1 步骤 4：快照先行（值条目随 remove_var 离场——trace
                // 记录挂在它上面），火从快照触发。
                let (sk, snap) = self.take_trace_set(&given);
                self.remove_var(name);
                // X7（upvar-5.6/N6.1 本体）：别名落点为**元素形**——
                // fire 换目标基/元素（loc 域——跨帧帧局部宿主名字面
                // 不可达），name1 = 调用词；删除**之后**火（tclsh unset
                // 序）。oracle：`unset x1` fires {x1 c unset}。宿主
                // TraceSet 随元素摘除留存（基线钉形）。
                {
                    let elem_target: Option<(VarLoc, String)> = match &loc {
                        VarLoc::Global(k) if k.ends_with(')') && k.contains('(') => {
                            split_array_ref(k)
                                .map(|(b, i)| (VarLoc::Global(b.to_string()), i.to_string()))
                        }
                        VarLoc::Frame(i, k) => {
                            let ks = self.syms.borrow().get(*k).to_string();
                            if ks.ends_with(')') && ks.contains('(') {
                                split_array_ref(&ks).map(|(b, ti)| {
                                    let bid = self.syms.borrow_mut().intern(b);
                                    (VarLoc::Frame(*i, bid), ti.to_string())
                                })
                            } else {
                                None
                            }
                        }
                        _ => None,
                    };
                    if let Some((hl, ti)) = elem_target {
                        let _ = self.fire_traces_loc(&hl, &ti, "unset", &given);
                    }
                }
                // set-old-7.7..7.9: removing the target retires every
                // frame's seeded mirror (stale reads) while the links
                // stay live so writes recreate the global.
                if let VarLoc::Global(k) = &loc {
                    let k = k.clone();
                    self.drop_global_seeds(&k);
                    // The entry goes with its traces (a traced variable
                    // that was never set leaves the table).
                    self.global_forget_phantom(&k);
                }
                // The key from where the variable WAS: by name it would
                // no longer resolve there (the chain needs the variable).
                let _ = self.fire_trace_snapshot(&sk, &given, None, "unset", snap.as_deref(), true);
                self.unset_consume_alias(&key0, &loc);
                Ok(())
            } else if self.syms.borrow().get(self.current_namespace) != "::"
                && self.ns_var_declared(&given)
            {
                // `variable`-declared but valueless (or declared with the
                // value living in the namespace's own slot): unset removes
                // the declaration and succeeds (tclsh 8.6.17).  占位条目
                // 经 global_remove（只摘有值）原样保留——trace 宿主随条
                // 目留存（与旧字符串表留痕逐字同）。
                self.remove_var(&given);
                Ok(())
            } else {
                // tclsh deletes a missing variable's trace records too
                // (`unset` on an untraced-existence variable still wipes
                // its registrations — trace-14.17/14.19/33.1) AND fires
                // the unset traces on the way (D-37⑤).
                // An entry without a value was found — it goes with this
                // `unset` — and tclsh's code is then the bare
                // `TCL UNSET VARNAME`; a name no table knows is
                // `TCL LOOKUP VARNAME <name>`.
                let found_entry = self.has_valueless_entry(name);
                let (sk, snap) = self.take_trace_set(&given);
                let _ = self.fire_trace_snapshot(&sk, &given, None, "unset", snap.as_deref(), true);
                // The failed `unset` still takes the valueless entry with
                // it, traces and declaration alike: the next read or
                // `unset` of the name is a lookup failure.  By where the
                // name resolved to, not by the name: the entry may be a
                // global reached from inside a namespace body.
                if let VarLoc::Global(k) = &loc {
                    let k = k.clone();
                    self.global_forget_phantom(&k);
                    if let Some(info) = self.ns.namespaces.get_mut("::") {
                        info.variables.remove(&k);
                    }
                }
                let code = if found_entry {
                    "TCL UNSET VARNAME".to_string()
                } else {
                    ec::lookup_varname(&name)
                };
                crate::interp::commands::list::set_error_code(self, &code);
                Err(Error::runtime(
                    format!("can't unset \"{}\": no such variable", name),
                    ErrorCode::NotFound,
                ))
            }
        }
    }

    /// unset 写穿链接后的别名条目消耗（C1——oracle U1：unset 别名 =
    /// 目标 unset + 别名 Var 出表）。`key0`（跟链前平键）与解析落点
    /// 不同 = 本域有链接记录。trace 宿主留存（relax——与
    /// drop_frame_global_links 同律）。
    fn unset_consume_alias(&mut self, key0: &Option<String>, loc: &VarLoc) {
        let (Some(key0), VarLoc::Global(k)) = (key0, loc) else {
            return;
        };
        if k == key0 || !self.var_arena.root().link_of(key0).is_some() {
            return;
        }
        let key0 = key0.clone();
        self.var_arena.root_mut().clear_link(&key0);
        let traced = self
            .var_arena
            .root()
            .get(&key0)
            .is_some_and(|v| v.traces.is_some());
        if traced {
            self.trace_host_relax(&key0);
        } else {
            self.global_forget_phantom(&key0);
        }
    }

    pub fn var_exists(&self, name: &str) -> bool {
        // 限定名父 ns 不存在 → 不存在（D-2：同 get_var 守卫——tclsh
        // `info exists e::y` 对已删 ns 恒 0，sd1-B/C/sd2 实证）。宿主
        // ns 按 tclsh 分段（`::t4:::` 的宿主是 ::t4——旧 rsplit 把
        // verbatim 键的尾串切出 `::t4:` 恒 0，trv_p11 ①族）。
        // **元素形守卫只看 base**（index 是不透明键——
        // `auto_index(::tcl::tm::path)` 的下标 `::` 不是 ns 限定；
        // 整名守卫曾把守卫键切坏 → 存在性误 0 → 真实 auto_load 对
        // `::` 键条目全盲）。
        let guard_name = crate::interp::util::strip_paren(name);
        if guard_name.contains("::") {
            let key = self.canonical_global(guard_name);
            let key = key.strip_prefix("::").unwrap_or(&key);
            let (quals, _) = super::commands::namespace::split_ns_tail(key);
            if !quals.is_empty() {
                let containing = super::commands::namespace::normalise(quals);
                if containing != "::" && !self.ns_exists(&containing) {
                    return false;
                }
            }
        }
        if let Some((array_name, index)) = split_array_ref(name) {
            // Fast path (T7 vars): same flat-key-is-the-name guard set as
            // get_var/set_var — one contains probe, zero allocation
            // (this sits on `incr`'s hot path via cmd_incr).
            // D1 步骤 3：宿主单探测（位 + 子表——is_array 预探测并入）。
            if !has_ns_sep(name) && self.var_arena.root().link_of(array_name).is_none() {
                if let Some(frame) = self.var_frame() {
                    if frame.upvars.is_empty() || !frame.upvar_contains(&self.syms, array_name) {
                        if let Some(host) = frame.vt.get(array_name) {
                            if host.is_array() {
                                return host
                                    .elements()
                                    .and_then(|t| t.get(index))
                                    .is_some_and(|v| v.has_value());
                            }
                        }
                    }
                } else if self.syms.borrow().get(self.current_namespace) == "::" {
                    if let Some(host) = self.var_arena.root().host_for_read(array_name) {
                        if host.is_array() {
                            return host
                                .elements()
                                .and_then(|t| t.get(index))
                                .is_some_and(|v| v.has_value());
                        }
                    }
                }
            }
            // Tcl 9: a bare array base is the current namespace's own
            // (resolve_loc already lands there; no global fallback).
            let loc = self.resolve_loc(array_name);
            if self.loc_is_array(&loc) {
                self.loc_elem_get(&loc, index).is_some()
            } else {
                // Element of a scalar / of a missing variable: never exists.
                false
            }
        } else {
            // 「已声明未定义」槽（UNDEFINED 位、Value::unset 哨兵）不算
            // 存在——oracle：`variable X` 后 info exists X = 0（9.1
            // tcltest Option 机制钉形：info exists=0 使 `unset $varName`
            // 不触发、keep-alive 得以存续）。
            self.resolve_var(name)
                .map(|v| !v.is_unset())
                .unwrap_or(false)
        }
    }

    /// `incr varName ?amount?` — Tcl reads first: a missing variable starts
    /// at 0, but a type conflict (scalar where element expected, or array
    /// read as scalar) is an error.
    pub fn incr_var(&mut self, name: &str, amount: i64) -> Result<Value> {
        let current: i64 = match self.get_var(name) {
            Ok(v) => v
                .as_int()
                .ok_or_else(|| Error::type_mismatch("integer", v.as_str()))?,
            Err(e) => {
                if is_type_conflict(&e) {
                    return Err(e);
                }
                0
            }
        };
        self.set_var(name, Value::from_int(current + amount))
    }

    /// Is `name` (whole-name form) an array in the scope that owns it?
    /// Quiet existence check (scalar or array; no read traces fired) —
    /// the `array default` subcommands' name probe.
    pub(crate) fn var_exists_quiet(&self, name: &str) -> bool {
        let loc = self.resolve_loc(name);
        self.loc_base_exists(&loc)
    }

    pub(crate) fn is_array_semantic(&self, name: &str) -> bool {
        let loc = self.resolve_loc(name);
        self.loc_is_array(&loc)
    }

    /// The `array default` value of the array `name` resolves to (TIP
    /// 508).  Consulted on element-miss reads only — the default is
    /// never materialized, so `info exists`/`array size` stay untouched.
    pub(crate) fn array_default_ref(&self, base: &str) -> Option<&Value> {
        if self.array_defaults.is_empty() {
            return None;
        }
        self.array_defaults
            .get(&stamp_key(&self.resolve_loc(base), &self.syms))
    }

    pub(crate) fn array_default_of(&self, base: &str) -> Option<Value> {
        self.array_default_ref(base).cloned()
    }

    pub(crate) fn set_array_default(&mut self, base: &str, value: Value) {
        self.array_defaults
            .insert(stamp_key(&self.resolve_loc(base), &self.syms), value);
    }

    pub(crate) fn unset_array_default(&mut self, base: &str) {
        if !self.array_defaults.is_empty() {
            self.array_defaults
                .remove(&stamp_key(&self.resolve_loc(base), &self.syms));
        }
    }

    /// Whether `name` is const-marked in the scope a write would land in.
    /// The mark belongs to the resolved variable (tclsh's VAR_CONSTANT on
    /// the Var), so it is looked up at the storage [`VarLoc::resolve_loc`]
    /// lands on: an upvar/`global` link asks its target's scope, and a
    /// global name is canonicalised (`::y`, `y` and a namespace body's
    /// bare `y` are one variable).  Interps with no constants anywhere
    /// pay one emptiness pass.
    pub(crate) fn is_const_marked(&self, name: &str) -> bool {
        if self.const_globals.is_empty() && !self.frames.iter().any(|f| f.consts.is_some()) {
            return false;
        }
        match self.resolve_loc(name) {
            VarLoc::Global(key) => self.const_globals.iter().any(|c| c == &key),
            VarLoc::Frame(idx, sym) => {
                let Some(consts) = self.frames.get(idx).and_then(|f| f.consts.as_ref()) else {
                    return false;
                };
                let syms = self.syms.borrow();
                let local = syms.get(sym);
                consts.iter().any(|c| c == local)
            }
        }
    }

    /// Mark `name` constant in the scope a write lands in — the resolved
    /// owner, not the alias (`const y` after `global y` flags the global
    /// `y`, which is where `info consts` at the global level then reports
    /// it).  Idempotent; the caller has already refused non-constant
    /// existing variables.
    pub(crate) fn const_mark(&mut self, name: &str) {
        match self.resolve_loc(name) {
            VarLoc::Global(key) => {
                if !self.const_globals.iter().any(|c| c == &key) {
                    self.const_globals.push(key);
                }
                self.top_slots_refresh_const_aliases();
            }
            VarLoc::Frame(idx, sym) => {
                let name = self.syms.borrow().get(sym).to_string();
                if let Some(frame) = self.frames.get_mut(idx) {
                    let consts = frame.consts.get_or_insert_with(Vec::new);
                    if !consts.iter().any(|c| c == &name) {
                        consts.push(name);
                    }
                }
            }
        }
    }

    /// The constants `info consts` reports outside a proc frame: the
    /// current namespace's own table (leaf names), then — when that is
    /// not `::` — the global table's, minus names the namespace's table
    /// already holds (tclsh TclInfoConstsCmd's fallback scan).
    pub(crate) fn current_namespace_const_names(&self) -> Vec<String> {
        let ns = self.syms.borrow().get(self.current_namespace).to_string();
        let mut names: Vec<String> = Vec::new();
        let own = |key: &str, prefix: &str| -> Option<String> {
            let leaf = key.strip_prefix(prefix)?;
            (!leaf.contains("::")).then(|| leaf.to_string())
        };
        if ns == "::" {
            for key in &self.const_globals {
                if let Some(leaf) = own(key, "") {
                    names.push(leaf);
                }
            }
            return names;
        }
        let prefix = format!("{}::", &ns[2..]);
        for key in &self.const_globals {
            if let Some(leaf) = own(key, &prefix) {
                names.push(leaf);
            }
        }
        for key in &self.const_globals {
            if own(key, "").is_some() {
                // Hidden when the effective namespace defines any
                // variable of that name (constant or not).
                if !self.global_has(&format!("{}{}", prefix, key)) {
                    names.push(key.clone());
                }
            }
        }
        names
    }

    /// Constants of one namespace table, matching `simple` (a leaf-name
    /// glob), rendered as fully-qualified `::ns::name` — an
    /// `info consts` pattern that carries namespace qualifiers addresses
    /// exactly that table (tclsh's `specificNsInPattern` branch), no
    /// proc frame or global fallback involved.
    pub(crate) fn const_names_in_table(&self, ns: &str, simple: &str) -> Vec<String> {
        let prefix = if ns == "::" {
            String::new()
        } else {
            format!("{}::", ns.trim_start_matches(':'))
        };
        self.const_globals
            .iter()
            .filter_map(|key| {
                let leaf = key.strip_prefix(&prefix)?;
                (!leaf.contains("::") && glob_match(simple, leaf)).then(|| format!("::{}", key))
            })
            .collect()
    }

    /// A user link (`variable`/`global`/`upvar`) of `name` takes the
    /// name out of the frame's OO context-variable list: tclsh's frame
    /// then carries a real local entry, which shadows the class/object
    /// entry `info consts` would otherwise report.
    pub(crate) fn shadow_prelink_var(&mut self, frame_idx: usize, name: &str) {
        if let Some(f) = self.frames.get_mut(frame_idx) {
            if !f.prelink_vars.is_empty() {
                f.prelink_vars.retain(|n| n != name);
            }
        }
    }

    /// Top-level slot units must not let a const global be written through
    /// the slot (the store ops bypass `set_var`'s barrier); mark their
    /// slots as name-path-only, exactly as arrays and links are.
    pub(crate) fn top_slots_refresh_const_aliases(&mut self) {
        if self.const_globals.is_empty() {
            return;
        }
        let Some(mut ts) = self.top_slots.take() else {
            return;
        };
        let mut pending: Vec<(String, Value)> = Vec::new();
        for i in 0..ts.names.len() {
            let nm = ts.names[i].as_str();
            let leaf = nm
                .strip_prefix("::")
                .map(|r| r.trim_start_matches(':'))
                .unwrap_or(nm);
            if self.const_globals.iter().any(|c| c == leaf) {
                ts.aliased[i] = true;
                // 槽值落全局：aliased 后槽读改走名路径（frame_slot_value_top
                // 见 aliased 返 None）；若值仅在 ts 槽（set_var_at 的 ts 写臂
                // 命中，如 `const x 0` 随后 const_mark），不先 flush 会
                // can't read（顶层 const 读回归）。
                if !ts.values[i].is_unset() {
                    let v = std::mem::replace(&mut ts.values[i], Value::unset());
                    pending.push((nm.to_string(), v));
                }
            }
        }
        self.top_slots = Some(ts);
        for (name, v) in pending {
            // 与 top_flush 同律：ts 名直落全局表（:: 前缀同键规范）。
            self.global_insert_str(&name, v);
        }
    }

    /// A write (`set`/`append`/`lappend`) onto a constant variable's
    /// error (tclsh tclVar.c ISCONST via the "set" path).
    pub(crate) fn const_write_err(&mut self, name: &str) -> Option<Error> {
        if self.is_const_marked(name) {
            crate::interp::commands::list::set_error_code(self, ec::TCL_WRITE_VARNAME);
            return Some(Error::runtime(
                format!("can't set \"{}\": variable is a constant", name),
                ErrorCode::Generic,
            ));
        }
        None
    }

    /// `unset` onto a constant variable (tclVar.c line 2547: the "unset"
    /// path reports ISCONST with TCL UNSET CONST).
    pub(crate) fn const_unset_err(&mut self, name: &str) -> Option<Error> {
        if self.is_const_marked(name) {
            crate::interp::commands::list::set_error_code(self, ec::TCL_UNSET_CONST);
            return Some(Error::runtime(
                format!("can't unset \"{}\": variable is a constant", name),
                ErrorCode::Generic,
            ));
        }
        None
    }

    /// `incr` onto a constant variable (tclVar.c line 2310: the "incr"
    /// path reports ISCONST with TCL WRITE CONST).
    pub(crate) fn const_incr_err(&mut self, name: &str) -> Option<Error> {
        if self.is_const_marked(name) {
            crate::interp::commands::list::set_error_code(self, ec::TCL_WRITE_CONST);
            return Some(Error::runtime(
                format!("can't incr \"{}\": variable is a constant", name),
                ErrorCode::Generic,
            ));
        }
        None
    }

    /// The element keys ever inserted into the array at `name` since its
    /// (re)creation, for `array statistics`: tclsh's element table keeps
    /// the buckets it grew into as elements were deleted, and starts over
    /// when the array is unset and made again.
    pub(crate) fn array_element_history(&self, name: &str) -> Vec<String> {
        self.array_elements(name, false)
    }

    /// Locate the scope that owns the array `name` refers to, following
    /// upvar links to the ultimate owner: returns `(frame_index, base)`
    /// where `frame_index = None` means the global table and `base` is
    /// the array's key there (`upvar a x` at eval level names the
    /// aliased target, ns-qualified).  Callers enumerate elements with
    /// `base(`-prefixed keys in the returned table.
    pub(crate) fn array_owner(&self, name: &str) -> (Option<usize>, String) {
        // An absolute name (`::a`) is the global table's, under the key it
        // goes by there — it used to be taken as spelled, so `array size
        // ::a` and `array get ::a` looked for `::a(` and found nothing.
        let (mut scope, mut base) = match Self::split_global(name) {
            Some(key) => (None, key),
            None => match self.var_frame_idx() {
                Some(frame) => (Some(frame), name.to_string()),
                // Tcl 9: a bare array name is the current namespace's.
                None => (None, self.follow_flat_key(self.canonical_global(name))),
            },
        };
        // Follow upvar links transitively (with a hop bound so a link
        // cycle can't spin).
        for _ in 0..=self.frames.len() {
            let next = match scope {
                Some(fi) => self
                    .frames
                    .get(fi)
                    .and_then(|f| f.upvar_get(&self.syms, base.as_str()))
                    .cloned(),
                // C1：eval 级别名 = 根表条目链接记录（旁表退役）。
                None => self
                    .link_follow(base.as_str())
                    .map(|t| UpvarLink::Global(self.syms.borrow_mut().intern(t.as_str()))),
            };
            match next {
                Some(UpvarLink::Global(g)) => {
                    scope = None;
                    base = self.syms.borrow().get(g).to_string();
                }
                Some(UpvarLink::Frame {
                    frame_index,
                    var_name,
                }) => {
                    scope = Some(frame_index);
                    base = self.syms.borrow().get(var_name).to_string();
                }
                // A dead link terminates the chain (var-1.17 semantics:
                // the alias stands on its own seeded copy).
                Some(UpvarLink::Dead { .. }) => break,
                None => break,
            }
        }
        (scope, base)
    }

    // ── D1 步骤 4：trace 挂 Var（vars.rs 的语义层）────────────────
    //
    // 挂靠点：整变量族与元素族都在**基 Var** 的 [`vararena::TraceSet`]
    // 上（元素族挂宿主是生命周期语义：元素摘除后 trace 仍在——基线钉
    // 形；phantom 元素与已落值元素同域存放——旧 elem_traces 逐字同）。
    // 「解析一次」：收集走 `resolve_loc(base)` → Var.trace_set()，键字
    // 符串退役；重入守卫键（VAR_TRACE_ACTIVE，D-36）保持 stamp 串形——
    // 守卫语义（整/元素独立、per-exact-target）逐字不变。
    //
    // 移除后火的形态（unset 四臂 + ns delete + 帧清场）：**快照火**——
    // 先 `take_trace_set` 把 TraceSet 摘出（记录随摘除离场），再从快照
    // 触发。oracle 实测（2026-11-28 probe6b/probe7）：trace 记录在自身
    // unset 触发期间对 `trace info` 已不可见（tclsh 随 Var 摘除先行撤
    // 记录）；基线的字符串表形态（火中可见）为预存分歧，本形态随迁移
    // 收敛到 oracle（未钉路径，judge/probes 双绿验证）。

    /// 名字的 trace 守卫键（stamp）——注册时算定的 F{idx}: 形与清场时
    /// 重解析形（跟链后可能已变 G:) 的对拍用。
    pub(crate) fn trace_stamp_of(&self, name: &str) -> String {
        stamp_key(&self.resolve_loc(name), &self.syms)
    }

    /// base 的宿主 TraceSet（在席 Var；缺席 → None——注册面保证有
    /// trace 必有宿主）。
    fn trace_set_of(&self, base: &str) -> Option<&super::vararena::TraceSet> {
        match self.resolve_loc(base) {
            VarLoc::Global(n) => self.var_arena.root().get(&n).and_then(|v| v.trace_set()),
            VarLoc::Frame(i, n) => self
                .frames
                .get(i)
                .and_then(|f| f.vt.get(self.syms.borrow().get(n)))
                .and_then(|v| v.trace_set()),
        }
    }

    /// X7（upvar-5.4-5.6 本体，2026-12-07）：**loc 域** trace 集探取
    /// ——元素别名的宿主（跨帧帧局部 `foo` / 全局元素键 `foo(c)` 剥
    /// 基）按 Var 位置直达，不经名字解析（p2 语境拿不到 p1 帧的
    /// `foo` 名——名字面 fire 对跨帧宿主不可达）。
    fn trace_set_of_loc(&self, loc: &VarLoc) -> Option<&super::vararena::TraceSet> {
        match loc {
            VarLoc::Global(n) => self.var_arena.root().get(n).and_then(|v| v.trace_set()),
            VarLoc::Frame(i, n) => self
                .frames
                .get(*i)
                .and_then(|f| f.vt.get(self.syms.borrow().get(*n)))
                .and_then(|v| v.trace_set()),
        }
    }

    /// [`Self::fire_traces`] 的 **loc 域**形（元素别名换道面）：
    /// host_loc = 剥基后的宿主 Var 位置，elem = 目标元素，name1 =
    /// 调用词（oracle `{x1 c read}` 形）。stamp/帧文本的基名 = 宿主
    /// 名（tclsh 的 trace 挂宿主 Var 同形）。
    fn fire_traces_loc(
        &mut self,
        host_loc: &VarLoc,
        elem: &str,
        op: &str,
        name1: &str,
    ) -> Result<bool> {
        let stamp = stamp_key(host_loc, &self.syms);
        let elem_id = self.syms.borrow().lookup(elem);
        let (whole, elems) = match self.trace_set_of_loc(host_loc) {
            Some(set) => set.firing_scripts(elem_id, op),
            None => (Vec::new(), Vec::new()),
        };
        let base = host_loc.base_name(&self.syms.borrow()).to_string();
        self.fire_scripts(
            &stamp,
            &base,
            Some(elem),
            op,
            true,
            Some(name1),
            whole,
            elems,
            true,
            Some(host_loc),
        )
    }

    /// base 的宿主 TraceSet 就地确保（注册面）：全局域建无值 UNDEFINED
    /// 占位条目（bare-:: 与旧 note_global_entry 同形；限定名/ns 体裸名
    /// 为本步扩展——host 必须在席），帧域建无值 vt 条目（列举/在席探
    /// 针按有值域过滤——不可见）。返回（stamp 守卫键, &mut TraceSet）。
    /// `phantom`：true = 新式 `trace add` 的 keep-alive 占位（无值宿主
    /// 置 UNDEFINED 位——bare-:: 与旧 note_global_entry 同形；有值宿主
    /// 不动——旧 note_global_key 的 `!global_has` 守卫）；false = legacy
    /// `trace variable` 的 plain 无值宿主（基线不建 phantom——`info
    /// exists`/unset errorCode 形逐字同）。
    fn trace_set_ensure(
        &mut self,
        base: &str,
        phantom: bool,
    ) -> (String, &mut super::vararena::TraceSet) {
        // upvar 链接跟随：帧落点的 trace 落**链接目标**（oracle 的
        // variable 链接共享同一 Var——9.1 tcltest Option 机制钉形：
        // Establish 的 `trace add variable temporaryDirectory` 须落
        // ::tcltest::temporaryDirectory 本体，qualified 读同触发）。
        let mut loc = self.resolve_loc(base);
        if let VarLoc::Frame(i0, n0) = &loc {
            let mut cur = (*i0, *n0);
            for _ in 0..=self.frames.len() {
                let next = self
                    .frames
                    .get(cur.0)
                    .and_then(|f| f.upvars.get(&cur.1))
                    .cloned();
                match next {
                    Some(super::UpvarLink::Frame {
                        frame_index,
                        var_name,
                    }) => {
                        cur = (frame_index, var_name);
                    }
                    Some(super::UpvarLink::Global(g)) => {
                        loc = VarLoc::Global(self.syms.borrow().get(g).to_string());
                        break;
                    }
                    _ => break,
                }
            }
        }
        let stamp = stamp_key(&loc, &self.syms);
        match loc {
            VarLoc::Global(n) => {
                // phantom：新式 `trace add` 的 keep-alive 注记（缺席才记）。
                // 宿主确保**无条件补齐**——`variable` 预链声明与 phantom
                // 注记都不保证 arena 物化（tcltest.tcl 的
                // `variable $v; trace add variable $v` 组合曾在此
                // expect("host ensured") 崩溃）。
                if phantom && !self.global_has(&n) {
                    self.global_note_phantom(&n);
                }
                if self.var_arena.root().get(&n).is_none() {
                    self.var_arena.root_mut().entry_ensure(&n);
                }
                let var = self.var_arena.root_mut().get_mut(&n).expect("host ensured");
                let (created, set) = var.traces_ensure();
                if created {
                    self.debug.n_trace_hosts += 1;
                }
                (stamp, set)
            }
            VarLoc::Frame(i, n) => {
                let var = self
                    .frames
                    .get_mut(i)
                    .expect("frame alive at registration")
                    .vt
                    .entry_ensure(self.syms.borrow().get(n));
                let (created, set) = var.traces_ensure();
                if created {
                    self.debug.n_trace_hosts += 1;
                }
                (stamp, set)
            }
        }
    }

    /// 快照火：把 base 的 TraceSet 摘出（记录随摘离场；宿主计数随
    /// Some→None 结清）。返回（stamp 守卫键, 快照——None = 本就无
    /// 记录）。
    pub(crate) fn take_trace_set(
        &mut self,
        base: &str,
    ) -> (String, Option<Box<super::vararena::TraceSet>>) {
        let stamp = stamp_key(&self.resolve_loc(base), &self.syms);
        let taken = match self.resolve_loc(base) {
            VarLoc::Global(n) => self
                .var_arena
                .root_mut()
                .get_mut(&n)
                .and_then(|v| v.traces.take()),
            VarLoc::Frame(i, n) => self
                .frames
                .get_mut(i)
                .and_then(|f| f.vt.get_mut(self.syms.borrow().get(n)))
                .and_then(|v| v.traces.take()),
        };
        if taken.is_some() {
            debug_assert!(self.debug.n_trace_hosts > 0, "trace 宿主计数下溢");
            self.debug.n_trace_hosts -= 1;
        }
        (stamp, taken)
    }

    /// 在席火的统一入口：`op` 在 (base, elem) 上的变量 trace。回调脚本
    /// 以 `name1 name2 op` 尾参求值（tclsh 整变量 op 的 name2 为空串）。
    ///
    /// 返回是否确有脚本触发（调用方据此重读写入值——tclsh write trace
    /// 改写变量后 set 返回改写值，D-36）。
    ///
    /// 重入守卫（tclsh VAR_TRACE_ACTIVE）：目标在火中时同目标再火被跳
    /// 过——回调写自己的被追踪变量不再递归（D-36 原生栈溢出）。守卫按
    /// 精确目标：整变量/元素各自独立（tclsh per-Var）——元素回调里的
    /// 整变量写仍触发整组，反之亦然。
    pub(crate) fn fire_traces(&mut self, base: &str, elem: Option<&str>, op: &str) -> Result<bool> {
        let stamp = stamp_key(&self.resolve_loc(base), &self.syms);
        let elem_id = elem.and_then(|e| self.syms.borrow().lookup(e));
        let (whole, elems) = match self.trace_set_of(base) {
            Some(set) => set.firing_scripts(elem_id, op),
            None => (Vec::new(), Vec::new()),
        };
        // X7（元素别名换道面）：trace_name1 在席 = 调用词覆盖
        // （`upvar foo(c) x1` 的 fire name1 = x1——oracle upvar-5.4/5.5
        // 钉形）。take-on-use：回调内层自有 fire 看到已清。
        let name1 = self.debug.trace_name1.take();
        self.fire_scripts(
            &stamp,
            base,
            elem,
            op,
            true,
            name1.as_deref(),
            whole,
            elems,
            true,
            None,
        )
    }

    /// [`Self::fire_traces`] with an explicit trace-callback name1
    /// override（元素 unset 的全名形 ta(k)/::ta(k)，9.1 钉形）。
    pub(crate) fn fire_traces_name1(
        &mut self,
        base: &str,
        elem: Option<&str>,
        op: &str,
        name1: &str,
    ) -> Result<bool> {
        let stamp = stamp_key(&self.resolve_loc(base), &self.syms);
        let elem_id = elem.and_then(|e| self.syms.borrow().lookup(e));
        let (whole, elems) = match self.trace_set_of(base) {
            Some(set) => set.firing_scripts(elem_id, op),
            None => (Vec::new(), Vec::new()),
        };
        self.fire_scripts(
            &stamp,
            base,
            elem,
            op,
            true,
            Some(name1),
            whole,
            elems,
            true,
            None,
        )
    }

    /// Element-only fire：不触发整变量组（tclsh 整数组 unset 的逐元素
    /// 扫描只发元素 Var 的 trace——2026-11-05 实测：trace on a(unset)
    /// 在 `array unset a`/`unset a` 时恰一次 {a {} unset}、来自末尾的
    /// 整变量 fire，元素扫描不发整组，D-37③）。
    #[allow(dead_code)]
    pub(crate) fn fire_traces_elem_only(
        &mut self,
        base: &str,
        elem: &str,
        op: &str,
    ) -> Result<bool> {
        let stamp = stamp_key(&self.resolve_loc(base), &self.syms);
        let elem_id = self.syms.borrow().lookup(elem);
        let (_, elems) = match self.trace_set_of(base) {
            Some(set) => set.firing_scripts(elem_id, op),
            None => (Vec::new(), Vec::new()),
        };
        self.fire_scripts(
            &stamp,
            base,
            Some(elem),
            op,
            false,
            None,
            Vec::new(),
            elems,
            true,
            None,
        )
    }

    /// 快照火（移除后）：整变量组 + 指定元素组，从已摘除的快照触发。
    /// `include_whole=false` = 元素扫描专用（D-37③）。触发序语义与在
    /// 席火逐字同（组内 latest-first、整组先于元素组 A1E1）。
    pub(crate) fn fire_trace_snapshot(
        &mut self,
        stamp: &str,
        n1: &str,
        elem: Option<&str>,
        op: &str,
        snap: Option<&super::vararena::TraceSet>,
        include_whole: bool,
    ) -> Result<bool> {
        let elem_id = elem.and_then(|e| self.syms.borrow().lookup(e));
        let (whole, elems) = match snap {
            Some(set) => set.firing_scripts(elem_id, op),
            None => (Vec::new(), Vec::new()),
        };
        self.fire_scripts(
            stamp,
            n1,
            elem,
            op,
            include_whole,
            Some(n1),
            whole,
            elems,
            false,
            None,
        )
    }

    /// 注册（整变量族）：宿主确保 + 记录入集（注册序）+ 计数器 +1。
    pub(crate) fn trace_register_var(
        &mut self,
        name: &str,
        t: crate::interp::VarTrace,
        phantom: bool,
    ) {
        let (_, set) = self.trace_set_ensure(name, phantom);
        set.push_var(t);
    }

    /// 注册（元素族）：宿主 = 基 Var。新式 `trace add` 的元素形先
    /// mark_array（宿主在席）；legacy `trace variable a(k)` 不标数组——
    /// 宿主缺席时建 **plain** 无值条目承载记录（`array exists`/在席探
    /// 针不动——基线钉形），后续 `set a(k)` 的建组路径在既有条目上落
    /// ARRAY 位。宿主计数随集合新建 +1。
    pub(crate) fn trace_register_elem(
        &mut self,
        base: &str,
        elem: &str,
        t: crate::interp::VarTrace,
    ) {
        match self.resolve_loc(base) {
            VarLoc::Global(n) => {
                if self.var_arena.root().get(&n).is_none() {
                    self.var_arena.root_mut().entry_ensure(&n);
                }
                let elem_id = self.syms.borrow_mut().intern(elem);
                let var = self
                    .var_arena
                    .root_mut()
                    .get_mut(&n)
                    .expect("array host entry");
                let (created, set) = var.traces_ensure();
                if created {
                    self.debug.n_trace_hosts += 1;
                }
                set.elem_entry_mut(elem_id).push(t);
            }
            VarLoc::Frame(i, n) => {
                let elem_id = self.syms.borrow_mut().intern(elem);
                let var = self
                    .frames
                    .get_mut(i)
                    .expect("frame alive at registration")
                    .vt
                    .entry_ensure(self.syms.borrow().get(n));
                let (created, set) = var.traces_ensure();
                if created {
                    self.debug.n_trace_hosts += 1;
                }
                set.elem_entry_mut(elem_id).push(t);
            }
        }
    }

    /// 末条 trace 摘净后的 keep-alive 撤位：宿主的 UNDEFINED 位（旧
    /// forget_global_entry 的 bare-:: 域；限定名占位宿主同位撤——
    /// 值less 可见性两域一致）。条目本体与（已空的）trace 集留存——
    /// upvar-8.7 的「被追踪」判定按在席记录键（lingering 键形，基线
    /// 钉形；oracle 9.1 摘净即允许为预存分歧）。
    pub(crate) fn trace_host_relax(&mut self, name: &str) {
        match self.resolve_loc(name) {
            VarLoc::Global(n) => {
                if let Some(var) = self.var_arena.root_mut().get_mut(&n) {
                    var.flags.remove(VarFlags::UNDEFINED);
                }
            }
            // 帧域无 UNDEFINED 占位（宿主为 plain/有值条目）；旧
            // forget_global_entry 在帧内本就是 no-op。
            VarLoc::Frame(..) => {}
        }
    }

    /// 摘除（整变量族，remove 逐条删语义）：第一条精确匹配（ops+
    /// script）。返回是否摘到（计数器 −1 由调用方据返回值处理——不，
    /// 这里直接结清：返回值供「末条摘净」判定）。
    pub(crate) fn trace_unregister_var(
        &mut self,
        name: &str,
        ops: &[String],
        script: &str,
    ) -> bool {
        let removed = match self.resolve_loc(name) {
            VarLoc::Global(n) => self
                .var_arena
                .root_mut()
                .get_mut(&n)
                .and_then(|v| v.traces.as_deref_mut())
                .is_some_and(|set| set.remove_first_var(ops, script)),
            VarLoc::Frame(i, n) => self
                .frames
                .get_mut(i)
                .and_then(|f| f.vt.get_mut(self.syms.borrow().get(n)))
                .and_then(|v| v.traces.as_deref_mut())
                .is_some_and(|set| set.remove_first_var(ops, script)),
        };
        let _ = removed;
        removed
    }

    /// 摘除（元素族，remove 逐条删语义）。
    pub(crate) fn trace_unregister_elem(
        &mut self,
        base: &str,
        elem: &str,
        ops: &[String],
        script: &str,
    ) -> bool {
        let Some(elem_id) = self.syms.borrow().lookup(elem) else {
            return false;
        };
        let removed = match self.resolve_loc(base) {
            VarLoc::Global(n) => self
                .var_arena
                .root_mut()
                .get_mut(&n)
                .and_then(|v| v.traces.as_deref_mut())
                .is_some_and(|set| set.remove_first_elem(elem_id, ops, script)),
            VarLoc::Frame(i, n) => self
                .frames
                .get_mut(i)
                .and_then(|f| f.vt.get_mut(self.syms.borrow().get(n)))
                .and_then(|v| v.traces.as_deref_mut())
                .is_some_and(|set| set.remove_first_elem(elem_id, ops, script)),
        };
        let _ = removed;
        removed
    }

    /// 元素族整条摘除（缺失元素 unset 抹记录——trace-14.17 族）。
    /// 返回摘掉的记录数。
    pub(crate) fn trace_wipe_elem(&mut self, base: &str, elem: &str) -> usize {
        let Some(elem_id) = self.syms.borrow().lookup(elem) else {
            return 0;
        };
        let removed = match self.resolve_loc(base) {
            VarLoc::Global(n) => self
                .var_arena
                .root_mut()
                .get_mut(&n)
                .and_then(|v| v.traces.as_deref_mut())
                .map(|set| set.remove_elem_entry(elem_id))
                .unwrap_or(0),
            VarLoc::Frame(i, n) => self
                .frames
                .get_mut(i)
                .and_then(|f| f.vt.get_mut(self.syms.borrow().get(n)))
                .and_then(|v| v.traces.as_deref_mut())
                .map(|set| set.remove_elem_entry(elem_id))
                .unwrap_or(0),
        };
        removed
    }

    /// 元素 unset 的“先摘后火”：快照该元素的 (whole, elems) 脚本，
    /// 摘除元素记录，再由调用方 fire_scripts——回调内 `trace info
    /// variable x(k)` 不再看到自身（trace-10.3/10.4 钉形）。
    fn take_elem_firing(&mut self, base: &str, elem: &str, op: &str) -> (Vec<String>, Vec<String>) {
        let elem_id = self.syms.borrow().lookup(elem);
        let (whole, elems) = match (elem_id, self.trace_set_of(base)) {
            (Some(id), Some(set)) => set.firing_scripts(Some(id), op),
            _ => (Vec::new(), Vec::new()),
        };
        let _ = self.trace_wipe_elem(base, elem);
        (whole, elems)
    }

    /// base 的整变量族信息读取（trace info / vinfo——注册序）。
    pub(crate) fn trace_info_var(&self, name: &str) -> Vec<crate::interp::VarTrace> {
        self.trace_set_of(name)
            .map(|s| s.var.clone())
            .unwrap_or_default()
    }

    /// base 的指定元素族信息读取（注册序）。
    pub(crate) fn trace_info_elem(&self, base: &str, elem: &str) -> Vec<crate::interp::VarTrace> {
        let Some(elem_id) = self.syms.borrow().lookup(elem) else {
            return Vec::new();
        };
        self.trace_set_of(base)
            .and_then(|s| s.elem_vec(elem_id).map(|v| v.to_vec()))
            .unwrap_or_default()
    }

    /// base 的宿主是否仍持有任何 trace 记录（末条摘净判定）。
    pub(crate) fn trace_set_empty_at(&self, name: &str) -> bool {
        self.trace_set_of(name).is_none_or(|s| s.is_empty())
    }

    /// 活火链上的记录是否仍在册（trace-13.1：回调删后续 trace）。
    /// 精确 (组, op, script) 命中即火——重复注册的同一脚本删掉一条时
    /// 另一条仍在，tclsh 也会调用它。
    fn trace_script_registered(
        &self,
        base: &str,
        elem: Option<&str>,
        op: &str,
        whole_group: bool,
        script: &str,
    ) -> bool {
        let elem_id = elem.and_then(|e| self.syms.borrow().lookup(e));
        let Some(set) = self.trace_set_of(base) else {
            return false;
        };
        if whole_group {
            set.var
                .iter()
                .any(|t| t.script == script && t.ops.iter().any(|o| o == op))
        } else {
            elem_id.is_some_and(|e| {
                set.elem_vec(e).is_some_and(|trs| {
                    trs.iter()
                        .any(|t| t.script == script && t.ops.iter().any(|o| o == op))
                })
            })
        }
    }

    fn trace_script_registered_loc(
        &self,
        host_loc: &VarLoc,
        elem: Option<&str>,
        op: &str,
        whole_group: bool,
        script: &str,
    ) -> bool {
        let elem_id = elem.and_then(|e| self.syms.borrow().lookup(e));
        let Some(set) = self.trace_set_of_loc(host_loc) else {
            return false;
        };
        if whole_group {
            set.var
                .iter()
                .any(|t| t.script == script && t.ops.iter().any(|o| o == op))
        } else {
            elem_id.is_some_and(|e| {
                set.elem_vec(e).is_some_and(|trs| {
                    trs.iter()
                        .any(|t| t.script == script && t.ops.iter().any(|o| o == op))
                })
            })
        }
    }

    /// 火循环（收集已完成）：守卫 + 组序 + 求值。整变量组先于元素组
    /// （A1E1，D-37⑦），组内 latest-first（T2 T1）；name1 缺省 = 裸基
    /// 名（元素 unset 全名形由调用方显式传，9.1 钉形）。
    fn fire_scripts(
        &mut self,
        stamp: &str,
        base: &str,
        elem: Option<&str>,
        op: &str,
        include_whole: bool,
        name1: Option<&str>,
        whole: Vec<String>,
        elems: Vec<String>,
        live: bool,
        host_loc: Option<&VarLoc>,
    ) -> Result<bool> {
        // 重入守卫按 (变量, 元素, op) 精确：tclsh 在同一 Var 的读/写
        // trace 活跃期间仍允许 unset trace（trace-16.x 钉形：read/write
        // 回调 unset 必须触发 unset 处理器），同 op 自递归才跳过。
        // read/write 共享同一目标活动位（tclsh VAR_TRACE_ACTIVE：write
        // 回调里读同变量不再触发 read trace），unset 独立（read/write
        // 回调可 unset——trace-16.x）。
        let guard = match op {
            "read" | "write" => super::trace_invoke::GuardKey::new(b'V', stamp, elem, None),
            _ => match elem {
                Some(e) => super::trace_invoke::GuardKey::new(b'E', stamp, Some(e), Some(op)),
                None => super::trace_invoke::GuardKey::new(b'W', stamp, None, Some(op)),
            },
        };
        if !self.debug.trace_guards.enter_key(&guard) {
            return Ok(false);
        }
        let whole: Vec<String> = if include_whole { whole } else { Vec::new() };
        let fired = !(whole.is_empty() && elems.is_empty());
        // The script string gets the args appended (so scripts can end in
        // `;#` to swallow them) and is evaluated as a script.  name1
        // override：元素 unset 的全名形（ta(k)/::ta(k)——unset 写下的名
        // 字，9.1 钉形）；缺省 = 裸基名。
        let n1 = name1.unwrap_or(base);
        // 守卫位恒撤（旧形：fire_traces_inner 的 Result 原样回传，守卫
        // 在外层摘）——回调出错也不得把 VAR_TRACE_ACTIVE 留在场（留场
        // 即永久哑火：trace-5.6→5.8 序列实证）。
        // unset 面（errframe 批 2026-12-01，oracle 9.1 钉形 f1c/f1d）：
        // unset 的 handler 报错**整吞且全状态恢复**——errorInfo/errorCode
        // 不留痕（oracle 吞后 `info exists errorCode` → 0、errorInfo 空
        // ——SaveInterpState/RestoreInterpState 形；h_teardown 3 旧钉形
        // 因归一化掩蔽了残留面）。信封只套 op=unset（write/read 的错误
        // 照常上抛、array 面在 array.rs 自包）。
        let policy = crate::interp::trace_invoke::variable_op(op);
        let envelope = self.begin_variable_trace_envelope(policy);
        let run = || -> Result<bool> {
            // unset traces fire in registration order (tclsh trace-8.4：
            // tag 先于其后的报错 handler)；read/write 仍 latest-first。
            let whole: Vec<String> = if op == "unset" {
                whole
            } else {
                whole.into_iter().rev().collect()
            };
            let elems: Vec<String> = if op == "unset" {
                elems
            } else {
                elems.into_iter().rev().collect()
            };
            for (group, s) in whole
                .into_iter()
                .map(|s| (true, s))
                .chain(elems.into_iter().map(|s| (false, s)))
            {
                // tclsh 在触发链上**逐条现取**：回调里 trace remove 掉
                // 的后续记录不再调用（trace-13.1：5 与 1 仍火，2/3/4
                // 被 delTraces 摘除即哑）。快照火（unset 等记录已整体
                // 摘除）不查。
                if live {
                    let registered = match host_loc {
                        Some(hl) => self.trace_script_registered_loc(hl, elem, op, group, &s),
                        None => self.trace_script_registered(base, elem, op, group, &s),
                    };
                    if !registered {
                        continue;
                    }
                }
                // perf-lint:expect(PERF012, reason = "trace callback command construction — once per trace fire, eval dominates")
                let cmd = crate::interp::trace_invoke::compose_callback(
                    &s,
                    &[n1, elem.unwrap_or("")],
                    op,
                );
                // The callback writes another traced variable, which fires
                // again from inside this frame: one nesting level per fire.
                self.enter_nested()?;
                let r = self.eval(&cmd);
                self.leave_nested();
                if let Err(e) = r {
                    // 专帧族（errframe 批 2026-12-01，oracle 9.1 逐字节
                    // 钉形）：write/read 的 handler 报错在回调调用帧与
                    // 触发命令帧之间落 `(write trace on "nn")` /
                    // `(read trace on "nn")`（元素形 `"a(k)"`），且
                    // errorCode 收敛为三词列表 `TCL WRITE VARNAME` /
                    // `TCL READ VARNAME`（oracle 实测不含变量名参）。
                    // unset 的 handler 报错 oracle **整吞**（unset 照常
                    // 完成、无帧无 ec 痕迹——h_teardown 3 钉形），array
                    // 面由 array.rs 触发点自包（帧 `(array trace on …)`
                    // + `can't trace array` 包裹、ec 不装）——此处两者
                    // 不落痕迹。
                    self.variable_trace_error_frame(policy, n1, elem);
                    return Err(e);
                }
                // read trace handler 删除了被追踪变量（trace-16.21/22）：
                // tclsh 不再调用后续 read 处理器（快照已失效）。
                if op == "read" && self.trace_set_of(base).is_none() {
                    break;
                }
            }
            Ok(fired)
        };
        let result = run();
        self.debug.trace_guards.leave_key(&guard);
        self.end_variable_trace_envelope(envelope);
        result
    }

    /// Trace scripts registered for `op` on (base, optional element):
    /// (whole-var scripts, element scripts), each in stored (oldest-first)
    /// order.
    fn collect_trace_scripts(
        &self,
        base: &str,
        elem: Option<&str>,
        op: &str,
    ) -> (Vec<String>, Vec<String>) {
        let elem_id = elem.and_then(|e| self.syms.borrow().lookup(e));
        match self.trace_set_of(base) {
            Some(set) => set.firing_scripts(elem_id, op),
            None => (Vec::new(), Vec::new()),
        }
    }

    /// Read one element for `array get`: fire its read traces one script
    /// at a time (pt1: `array get x` fires `{x a read} {x b read}`) with
    /// tclsh's interleaved checks (probes P1-P7, trace-1.11..14):
    ///  - the array container gone right after a script → the whole get
    ///    aborts `can't read "base(elem)": no such variable` and later
    ///    traces never run (1.13/1.14: the set-foo trace after unset-x
    ///    never fires, x stays gone);
    ///  - the container destroyed AND recreated by the callbacks (fresh
    ///    base-key value) → the snapshot element is skipped even when a
    ///    same-named element exists again (P2: recreated `bar 9` invisible);
    ///  - a callback error is swallowed and skips the element (P6:
    ///    `error BOOM` trace → get returns {}) without firing the rest;
    ///  - otherwise the element's CURRENT value is used (P5: trace set
    ///    `bar 5` → get shows 5), a simply-unset element is skipped (P1).
    pub(crate) fn array_get_element(
        &mut self,
        owner_fi: Option<usize>,
        base: &str,
        elem: &str,
    ) -> std::result::Result<Option<Value>, Error> {
        let gen0 = self.array_generation;
        let alive = |t: &Self| match owner_fi {
            // D1 步骤 2：宿主在席判定走 vt（frame_local_contains）。
            Some(i) => t.frames.get(i).map(|f| frame_local_contains(f, base)),
            None => Some(t.global_has(base)),
        };
        // D1 步骤 4：收集走宿主 Var 的 TraceSet（键字符串退役）。
        let (whole, elems) = self.collect_trace_scripts(base, Some(elem), "read");
        let mut recreated = false;
        // 元素读取 trace：整变量组先、元素组后（A1E1 同序），组内
        // latest-first（tclsh per-Var 触发、Tcl 列表序）。
        let q = |v: &str| Value::from_list(&[Value::from_str(v)]).as_str().to_string();
        for s in whole.into_iter().rev().chain(elems.into_iter().rev()) {
            // perf-lint:expect(PERF012, reason = "trace callback command construction — once per trace fire, eval dominates")
            let cmd = format!("{} {} {} {}", s, q(base), q(elem), "read");
            if self.eval(&cmd).is_err() {
                return Ok(None);
            }
            match alive(self) {
                None | Some(false) => {
                    crate::interp::commands::list::set_error_code(self, ec::TCL_READ_VARNAME);
                    return Err(Error::runtime(
                        format!("can't read \"{}({})\": no such variable", base, elem),
                        ErrorCode::Generic,
                    ));
                }
                Some(true) => {}
            }
            if self.array_generation != gen0 {
                recreated = true;
            }
        }
        if recreated {
            return Ok(None);
        }
        let ekey = format!("{}({})", base, elem);
        Ok(match owner_fi {
            // D1 步骤 2：元素读走 vt（frame_local_get）。
            Some(i) => self
                .frames
                .get(i)
                .and_then(|f| frame_local_get(f, &ekey))
                .cloned(),
            None => self.global_get(&ekey).cloned(),
        })
    }

    /// arr-list 批：`array get` 无 trace 批径的借用域装配——子表借用
    /// 内一次完成 Tcl 序枚举 + 模式过滤 + 直读 + 元素对产出（零中间
    /// String：键 Value 由 &str 内联构造、值随重排列直取、无重探测）。
    /// 序/过滤语义与 array_element_names → array_get_element 慢径逐
    /// 位一致（live_only 过滤 + tcl_order 重放 + 模式过滤保序）。
    /// 调用方门控 `n_trace_hosts == 0`（无 trace 才可绕逐元素触达径）。
    pub(crate) fn array_get_pairs(&self, array_name: &str, pattern: Option<&str>) -> Vec<Value> {
        let (owner_fi, base) = self.array_owner(array_name);
        let sub = match owner_fi {
            Some(i) => self
                .frames
                .get(i)
                .and_then(|f| f.vt.get(&base))
                .filter(|v| v.is_array())
                .and_then(|v| v.elements()),
            None => self
                .var_arena
                .root()
                .get(&base)
                .filter(|v| v.is_array())
                .and_then(|v| v.elements()),
        };
        let Some(sub) = sub else {
            return Vec::new();
        };
        // 活性键值列（插入序日志），Tcl 哈希序重放时 (槽键句柄, 值格)
        // 整列直排——key-adopt 批：标准构建下槽键为 Value 句柄，出列直
        // 接引计克隆（零新箱、零拷贝）。
        let items: Vec<(&super::vararena::SlotKey, &Var)> = sub
            .order_slot_entries()
            .filter(|(_, v)| v.has_value())
            .collect();
        let mut out = Vec::with_capacity(items.len() * 2);
        for (k, v) in tclhash::tcl_order_payload(&items, |(k, _)| super::vararena::key_bytes(k)) {
            if let Some(pat) = pattern {
                if !glob_match(pat, super::vararena::key_bytes(k)) {
                    continue;
                }
            }
            out.push(super::vararena::key_to_value(k));
            out.push(v.value.clone());
        }
        out
    }

    pub(crate) fn bump_stamp_by_name(&mut self, name: &str) {
        let loc = self.resolve_loc(name);
        self.bump_stamp(&loc);
    }

    /// Mark every upvar alias pointing INTO the array at `loc` (any
    /// element of it) dead: writes through those aliases now error with
    /// "upvar refers to element in deleted array" (var-1.17).
    fn deaden_element_links(&mut self, loc: &VarLoc) {
        let (scope_idx, base) = match loc {
            VarLoc::Global(n) => (None, n.clone()),
            VarLoc::Frame(i, n) => (Some(*i), self.syms.borrow().get(*n).to_string()),
        };
        let elem_prefix = format!("{}(", base);
        for f in self.frames.iter_mut() {
            for link in f.upvars.values_mut() {
                match link {
                    UpvarLink::Frame {
                        frame_index,
                        var_name,
                    } if Some(*frame_index) == scope_idx
                        && self.syms.borrow().get(*var_name).starts_with(&elem_prefix) =>
                    {
                        *link = UpvarLink::Dead {
                            array: true,
                            was_global: false,
                            target: self.syms.borrow().get(*var_name).to_string(),
                        };
                    }
                    UpvarLink::Global(g)
                        if scope_idx.is_none()
                            && self.syms.borrow().get(*g).starts_with(&elem_prefix) =>
                    {
                        *link = UpvarLink::Dead {
                            array: true,
                            was_global: true,
                            target: self.syms.borrow().get(*g).to_string(),
                        };
                    }
                    _ => {}
                }
            }
        }
    }

    /// `namespace delete <prefix>`: every alias (frame upvar or eval-level
    /// flat alias) whose target lives under the deleted namespace turns
    /// dead — reads keep the seeded copy, writes error (var-1.15/1.16).
    /// Variables a `variable` command declared at eval level are exempt:
    /// the declaring scope still references them.
    /// Seed every frame's `variable`/`global` link under `var_prefix`
    /// with the target's live value — the prelink path installs links
    /// WITHOUT an install-time seed (a per-call copy), so this dead-time
    /// materialisation is what reads after the purge fall back to
    /// (tclsh keeps the linked Var refcounted; 46.8).  Callers purge the
    /// namespace's globals right after (namespace delete) or destroy the
    /// object's storage (OO destroy).  Prefix forms with or without the
    /// leading `::` both match (the two call sites spell it differently).
    pub(crate) fn materialize_frame_links(&mut self, var_prefix: &str) {
        let norm_prefix = var_prefix.trim_start_matches(':');
        // perf-lint:expect(PERF001, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
        let mut to_seed: Vec<(usize, String, String)> = Vec::new();
        for (fi, f) in self.frames.iter().enumerate() {
            for (name, link) in f.upvars.iter() {
                if let UpvarLink::Global(g) = link {
                    if self
                        .syms
                        .borrow()
                        .get(*g)
                        .trim_start_matches(':')
                        .starts_with(norm_prefix)
                        && !frame_local_contains(f, self.syms.borrow().get(*name))
                    {
                        to_seed.push((
                            fi,
                            self.syms.borrow().get(*name).to_string(),
                            self.syms.borrow().get(*g).to_string(),
                        ));
                    }
                }
            }
        }
        for (fi, name, target) in to_seed {
            // The same lookup a read through the link performs — the
            // seeded copy is exactly what the later fallback returns.
            let key = self.follow_flat_key(target.clone());
            // D1 步骤 1：读经 arena（global_get 是全 self 借用——值先
            // 拷出再进帧插入，借用收口）。
            let v = self
                .global_get(key.as_str())
                .or_else(|| self.global_get(target.trim_start_matches(':')))
                .cloned();
            if let Some(v) = v {
                frame_local_insert(&mut self.frames[fi], name.to_string(), v);
            }
        }
    }

    pub(crate) fn deaden_links_under(&mut self, var_prefix: &str, inside_tree: bool) {
        // C1 链接 Var 化：eval 级别名 = 根表条目上的链接记录，死链由解
        // 析面派生（链接链落点条目缺席 + 宿主 ns 已删 → 读 miss、写报
        // deleted namespace——死链/别名旁表退役，别名条目
        // 的存亡归命名空间删除的键清扫）。这里只剩**帧域**链接的死化。
        // Frame links under the dying tree keep their value as a seeded
        // local copy — **only for a delete initiated from inside the
        // tree**: tclsh's teardown is then deferred (activationCount > 0
        // — the var table outlives the delete for the frames inside),
        // so reads through the link still resolve (namespace-46.8 S1 钉
        // 形 `variable ::dn::v seed` + `namespace delete [namespace
        // current]` → read seed)。An outside delete tears the table
        // down immediately: no seed — reads through the alias fail
        // (`can't read "fv": no such variable`、unset 同、exists 0——
        // trv_p11 var-alias-after-del/W 钉形), writes keep the
        // dangling-namespace guard. Writes error either way (the links
        // go dead below).
        if inside_tree {
            self.materialize_frame_links(var_prefix);
        }
        for f in self.frames.iter_mut() {
            let dead: Vec<String> = f
                .upvars
                .iter()
                .filter_map(|(n, l)| match l {
                    UpvarLink::Global(g) => self
                        .syms
                        .borrow()
                        .get(*g)
                        .starts_with(var_prefix)
                        .then(|| self.syms.borrow().get(*n).to_string()),
                    _ => None,
                })
                .collect();
            for link in f.upvars.values_mut() {
                if let UpvarLink::Global(g) = link {
                    if self.syms.borrow().get(*g).starts_with(var_prefix) {
                        *link = UpvarLink::Dead {
                            array: false,
                            was_global: true,
                            target: self.syms.borrow().get(*g).to_string(),
                        };
                    }
                }
            }
            // An outside delete tears the table down immediately: the
            // install-time mirror (cmd_variable's `info vars` placeholder,
            // a copy of the target) is now stale — tclsh's alias reads
            // THROUGH the link and the target is gone.  Drop the mirrors
            // so read/unset/exists report the dead target (trv_p11 ⑤:
            // `can't read/unset "fv": no such variable`、exists 0).
            if !inside_tree {
                for n in dead {
                    // D1 步骤 2：死链种子摘除走 vt（全量）+ 数组基位摘标。
                    frame_local_remove(f, &n);
                    frame_local_unmark_array(f, &n);
                }
            }
        }
    }

    /// Read a variable, firing read traces the way tclsh does: scalar
    /// reads fire even when the variable is missing; element reads fire
    /// when the element exists OR the array itself exists — a missing
    /// element read on a live array fires the whole-var read trace, whose
    /// callback may create the element (trace-1.7).  No fire when the
    /// array is missing or the base is a scalar (trace-1.8).
    pub fn read_var(&mut self, name: &str) -> Result<Value> {
        self.read_var_at(name, super::NO_VAR_SITE)
    }

    /// 站点化读（P2″）：把指令点位 `site` 透传给 [`Self::get_var_at`]，
    /// 元素快径得以复用该站点的基槽提示。
    pub(crate) fn read_var_at(&mut self, name: &str, site: u32) -> Result<Value> {
        // env 元素读 = environ 权威面（每读回拉——tclEnv.c READ trace
        // 臂对应物；在 trace 面之前拦截，读错文本 = trace 包形）。
        if let Some(r) = self.env_element_read(name) {
            return r;
        }
        // T4 vars：两张 trace 表全空 → fire 一趟是可证空转（fire 也会
        // 为 stamp key 白付两次 resolve_loc 分配），base/index 拆分与
        // is-array 判定一并跳过——元素读走 get_var 的快径守卫。
        if self.debug.n_trace_hosts == 0 {
            return self.get_var_at(name, site).cloned();
        }
        // Fast path: scalar read with no variable traces registered — the
        // loop-body `$x` case.  The base-name allocation and the read
        // trace pass are both no-ops without traces, so skip them whole
        // (tclsh: scalar reads take the var-table direct hit).
        if !name.contains('(') && self.debug.n_trace_hosts == 0 {
            return self.get_var_at(name, site).cloned();
        }
        let (base, idx) = match split_array_ref(name) {
            Some((b, i)) => (b.to_string(), Some(i.to_string())),
            None => (name.to_string(), None),
        };
        // X7（upvar-5.4/N6.1 本体）：标量词经链接落到**元素形**目标 =
        // 元素别名读——fire 走 loc 域（跨帧帧局部宿主不可由名字面到
        // 达——trace_set_of_loc 直达），name1 = 调用词。oracle：
        // `upvar foo(c) x1; set x1` fires {x1 c read}。
        let mut alias_fire: Option<(VarLoc, String)> = None;
        if idx.is_none() {
            let loc0 = self.resolve_loc(&base);
            let target: Option<(VarLoc, String)> = match &loc0 {
                VarLoc::Global(k) if k.ends_with(')') && k.contains('(') => {
                    split_array_ref(k).map(|(b, i)| (VarLoc::Global(b.to_string()), i.to_string()))
                }
                VarLoc::Frame(i, k) => {
                    let ks = self.syms.borrow().get(*k).to_string();
                    if ks.ends_with(')') && ks.contains('(') {
                        split_array_ref(&ks).map(|(b, ti)| {
                            let bid = self.syms.borrow_mut().intern(b);
                            (VarLoc::Frame(*i, bid), ti.to_string())
                        })
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if let Some(t) = target {
                alias_fire = Some(t);
            }
        }
        let fire = match &alias_fire {
            Some((_, _)) => true,
            None => match &idx {
                None => true,
                Some(_) => self.is_array_semantic(&base),
            },
        };
        let host_before = idx
            .as_ref()
            .and_then(|_| self.array_host_ref(&self.resolve_loc(&base)));
        if fire {
            if let Some((hl, ti)) = &alias_fire {
                if let Err(e) = self.fire_traces_loc(hl, ti, "read", name) {
                    return Err(Error::runtime(
                        format!("can't read \"{}\": {}", name, e),
                        ErrorCode::Generic,
                    ));
                }
            } else if let Err(e) = self.fire_traces_name1(&base, idx.as_deref(), "read", &base) {
                // name1 = **基名**（oracle t7 钉形：直读元素 `set ta(k)`
                // 的 name1 = ta、elem = k——全名形是 unset 专属；别名读
                // （上方 loc 臂）才用调用词）。
                return Err(Error::runtime(
                    format!("can't read \"{}\": {}", name, e),
                    ErrorCode::Generic,
                ));
            }
        }
        // 读回调把整个数组删除并重建：tclsh 对原元素读报 no such
        // element（新数组是另一个 Var——trace-16.7）；元素级删除/重
        // 建（宿主不变）仍读新值（trace-16.5）。
        if let Some(h0) = host_before {
            if let Some(h1) = self.array_host_ref(&self.resolve_loc(&base)) {
                if h1 != h0 {
                    return Err(Error::runtime(
                        format!("can't read \"{}\": no such element in array", name),
                        ErrorCode::NotFound,
                    ));
                }
            }
            // 数组整体消失（未重建）：get_var 给出 no such variable。
        }
        self.get_var_at(name, site).cloned()
    }

    /// 顶层标量直读快路径（name-keyed 热循环专用，var_read 咽喉）：
    /// 单次括号扫描 + 单次哈希探测，跳过 eval_var_ref/get_var 的重复
    /// 下标检查与 scope-chain 步进。守卫集 = 全语义路径可能分岔的全
    /// 部条件；任一命中返回 None（调用方走 eval_var_ref 全链）。
    ///
    /// T4：三条臂——(1) `::` 顶层裸名（原样）；(2) 命名空间体裸名
    /// （无 proc 帧：键 = `<ns>::<名字>` 在栈上拼装、单次探测，命中即
    /// 全部答案，miss/数组语义回落全链——T1 的 9.1 规则：体里裸名只
    /// 查当前 ns 自己的表，`canonical_global`+`follow_flat_key` 的落点
    /// 由守卫等价替代）；(3) 根限定单叶 `::leaf`（split_global 的落
    /// 点，ts 单元缺席时直读 :: 表）。
    pub(crate) fn read_var_scalar_top(&self, name: &str) -> Option<&Value> {
        crate::interp::dbgtrace::event("read_top", name);
        self.read_var_scalar_top_inner(name)
    }

    fn read_var_scalar_top_inner(&self, name: &str) -> Option<&Value> {
        if name.contains('(')
            || self.debug.n_trace_hosts != 0
            || self.var_arena.root().link_count() != 0
            || !self.frames.is_empty()
        {
            return None;
        }
        // 根限定单叶（`::leaf`，无内层 `::`）：任何语境直读 :: 表
        // （resolve_loc 的 split_global 臂，无重定向）。ts 单元的
        // ::leaf 读由 ts 分支权威（槽叶与全局叶同名同一变量，读槽
        // 新鲜度）——ts 在席即让路。
        if let Some(leaf) = name.strip_prefix("::") {
            if leaf.contains("::") || self.top_slots.is_some() {
                return None;
            }
            if self.global_any_array() && self.global_is_array(leaf) {
                return None; // 数组语义（is-array 错误文本归属全链）
            }
            return self.global_get(leaf);
        }
        if has_ns_sep(name) {
            return None;
        }
        if self.syms.borrow().get(self.current_namespace) == "::" {
            // 原 `::` 顶层裸名臂（守卫原样）。
            if self.var_arena.root().link_count() != 0 {
                return None;
            }
            if self.global_any_array() && self.global_is_array(name) {
                return None; // 数组语义（is-array 错误文本归属全链）
            }
            return self.global_get(name);
        }
        // T4 命名空间体裸名臂：键栈上拼（超长回落），平键重定向缺席
        // 时 `<ns>::<名字>` 与 canonical_global+follow_flat_key 的产出逐
        // 字同（平名分支无 `::`/`(`，键构造不歧义）。命中即读；miss
        // 与数组语义回落全链（valueless 条目 errorCode、is-array 文本
        // 归它）。
        if self.var_arena.root().link_count() != 0 {
            return None;
        }
        let mut buf = [0u8; 64];
        let key = {
            let cns = self.syms.borrow().get(self.current_namespace).to_string();
            stack_ns_key(&cns, name, &mut buf)
        }?;
        if self.global_any_array() && self.global_is_array(key) {
            return None; // 数组语义（is-array 错误文本归属全链）
        }
        self.global_get(key)
    }

    /// 顶层标量直写实守卫（set_var_scalar_top 前置；分离以避免 value
    /// 在守卫失败时被移动）。守卫集 = set_var 全链可能分岔的条件。
    ///
    /// T4：命名空间体裸名臂（覆写语义）——键已存在才放行（新建落点
    /// 与数组语义归慢链，与读侧同一键构造）；`contains_key` 探测后
    /// set_var_scalar_top 的 `get_mut` 必中（两调用相邻、中间无 interp
    /// 变异）。
    pub(crate) fn scalar_top_write_ok(&self, name: &str) -> bool {
        if name.contains('(')
            || has_ns_sep(name)
            || self.debug.n_trace_hosts != 0
            || self.var_arena.root().link_count() != 0
            || !self.frames.is_empty()
        {
            return false;
        }
        // const 标记名走 set_var（其顶部守卫持有 can't set 错误形）。
        if !self.const_globals.is_empty() && self.const_globals.iter().any(|c| c == name) {
            return false;
        }
        if self.syms.borrow().get(self.current_namespace) == "::" {
            // 旧形 `array_globals.is_empty() || !contains(name)` 的等价
            // （启动数组在场时 is_empty 恒假——守卫即 `!contains`）。
            return self.var_arena.root().link_count() == 0
                && !(self.global_any_array() && self.global_is_array(name));
        }
        // T4 命名空间体裸名覆写臂。
        if self.var_arena.root().link_count() != 0 {
            return false;
        }
        let mut buf = [0u8; 64];
        let cns = self.syms.borrow().get(self.current_namespace).to_string();
        let Some(key) = stack_ns_key(&cns, name, &mut buf) else {
            return false;
        };
        !(self.global_any_array() && self.global_is_array(key)) && self.global_has(key)
    }

    /// 顶层标量直写（守卫由 scalar_top_write_ok 前置；写 trace 已被
    /// trace 空守卫（n_trace_hosts——宿主在席形，含 lingering 空集）排除）。set_var 返回语义 = Ok(新值)。
    ///
    /// T4：ns 体臂按守卫同一构造取 `get_mut` 原地写（键已存在，键串
    /// 不动、不进堆）；防御臂 store_var 即 9.1 的落点语义。
    pub(crate) fn set_var_scalar_top(&mut self, name: &str, value: Value) {
        // mem_epoch 变量写守卫（census §4.1 族 2，幂等——同 set_var_at）。
        let mut value = value;
        value.promote_if_region();
        if self.syms.borrow().get(self.current_namespace) != "::" {
            let mut buf = [0u8; 64];
            if let Some(key) = {
                let cns = self.syms.borrow().get(self.current_namespace).to_string();
                stack_ns_key(&cns, name, &mut buf)
            } {
                if self.global_overwrite(key, &value) {
                    return;
                }
            }
            // 守卫已确认键存在——此处不可达；store_var 即同一落点。
            self.store_var(name, value);
            return;
        }
        self.global_insert(name.to_string(), value);
    }

    /// `info exists`, which fires read traces (tclsh probe: yes, even for
    /// missing scalars) but swallows trace errors.
    pub fn exists_firing(&mut self, name: &str) -> bool {
        let (base, idx) = match split_array_ref(name) {
            Some((b, i)) => (b.to_string(), Some(i.to_string())),
            None => (name.to_string(), None),
        };
        let fire = match &idx {
            None => true,
            Some(_) => self.is_array_semantic(&base),
        };
        if fire {
            let _ = self.fire_traces(&base, idx.as_deref(), "read");
        }
        let local = self.var_exists(name);
        if local {
            return true;
        }
        // 本地缺席 → environ 面（tclEnv READ trace 臂：有键 = 物化 + 1）。
        self.env_element_exists(name).unwrap_or(local)
    }

    /// 元素形链接目标的 base 数组化（在目标 scope 的 loc 上，幂等）——
    /// tclsh 的链接安装本身建数组基（`upvar 0 b(k) y` 未写前
    /// `info exists b`=1 且 info locals 列 b；betest 定谳）。Global 面
    /// 的 mark_array(base) 既有，此为 Frame 面补口。
    pub(crate) fn mark_frame_array_base(&mut self, frame_index: usize, base: &str) {
        let loc = VarLoc::Frame(frame_index, self.syms.borrow_mut().intern(base));
        if !self.loc_is_array(&loc) {
            self.loc_mark_array(&loc);
        }
        // 存在锚（标记在席也可能缺锚——链接机制预置标记而无锚，即
        // d27 前置 betest 的 info exists b=0 面）；mark_array 同款。
        let base_key = loc.base_name(&self.syms.borrow()).to_string();
        self.loc_insert(&loc, base_key, Value::empty());
    }

    /// Force array semantics at `name` (marker + base key) without adding
    /// elements — `array set x {}` on a missing variable still creates it.
    pub(crate) fn mark_array(&mut self, name: &str) -> Result<()> {
        self.check_parent_ns(name)?;
        // Array-ification degrades (element keys are flat map entries).
        self.degrade_frame_local_here(name);
        let loc = self.resolve_loc(name);
        if !self.loc_is_array(&loc) {
            let base_key = loc.base_name(&self.syms.borrow()).to_string();
            self.loc_mark_array(&loc);
            self.loc_insert(&loc, base_key, Value::empty());
        }
        Ok(())
    }

    /// Current mutation stamp of the array at `name` (0 if never mutated).
    /// D1 步骤 3：键 = 宿主 VarRef（resolve 宿主；缺席 → 无戳 0——
    /// 搜索/戳只对在席数组有意义）。
    pub(crate) fn array_stamp(&self, name: &str) -> u64 {
        self.array_stamp_ref(name)
            .map(|r| self.array_stamps.get(&r).copied().unwrap_or(0))
            .unwrap_or(0)
    }

    /// The array at `name`'s host handle (search/stamp map key; `None`
    /// when the host entry is absent).
    pub(crate) fn array_stamp_ref(&self, name: &str) -> Option<VarRef> {
        self.array_host_ref(&self.resolve_loc(name))
    }

    /// The host [`VarRef`] of the array living at `loc`（搜索/戳的键）。
    fn array_host_ref(&self, loc: &VarLoc) -> Option<VarRef> {
        match loc {
            VarLoc::Global(n) => self.var_arena.root().resolve(n),
            VarLoc::Frame(i, n) => self
                .frames
                .get(*i)
                .and_then(|f| f.vt.resolve(self.syms.borrow().get(*n))),
        }
    }

    /// 搜索/戳条目的宿主名反查（ns delete 清扫面）：全局宿主经 arena
    /// 表 key_of；帧宿主/他类宿主 → None（调用方区分——帧宿主不归 ns
    /// 树清扫，随帧出清）；宿主已亡 → None。
    pub(crate) fn array_search_host_name(&self, r: &VarRef) -> Option<String> {
        let TableId::Array(host) = &r.table else {
            return None;
        };
        let TableId::Global(i) = &host.table else {
            return None;
        };
        self.var_arena
            .table(*i)
            .and_then(|t| t.key_of(host))
            .map(|s| s.to_string())
    }

    fn bump_stamp(&mut self, loc: &VarLoc) {
        // D1 步骤 3：搜索戳键 = 宿主 VarRef。元素位点宿主必在席
        // （set/unset 先过 loc_is_array）；trace-add 面先 mark_array。
        if let Some(k) = self.array_host_ref(loc) {
            *self.array_stamps.entry(k.clone()).or_insert(0) += 1;
            // tclsh: any element-set change kills every search on the array;
            // an emptied search list also resets the id counter.
            if let Some(list) = self.array_searches.get_mut(&k) {
                list.active.clear();
                list.ctr = 0;
            }
        }
    }

    /// Snapshot of the element names of the array at `name`, in Tcl
    /// hash-table order (the element keys ride the scope's insertion log;
    /// replaying their subsequence reproduces tclsh's `array names`).
    pub(crate) fn array_element_names(&self, name: &str) -> Vec<String> {
        self.array_elements(name, true)
    }

    /// Live element count of the array at `name` (P5), kept per scope by
    /// the element write/remove sites.  `None` when the name's count is
    /// not tracked (no count entry — no array was ever created there, or
    /// an element key slipped in without the marker machinery): callers
    /// fall back to the table scan, so a hole degrades speed, not
    /// correctness.
    /// D1 步骤 3：两域计数统一挂宿主 Var.elem_count（T7 语义保持——
    /// None 形与旧「计数未跟踪」同观）。
    pub(crate) fn array_element_count(&self, name: &str) -> Option<usize> {
        let (owner_fi, base) = self.array_owner(name);
        match owner_fi {
            Some(i) => self
                .frames
                .get(i)
                .and_then(|f| f.vt.get(&base))
                .filter(|v| v.is_array())
                .map(|v| v.elem_count as usize),
            None => self.global_elem_count(&base),
        }
    }

    /// The element keys of the array at `name`: the live ones (in the
    /// element table's insertion order — tclsh's bucket-walk replay), or
    /// with `live_only` off every key ever inserted since the array's
    /// (re)creation — once, at its last occurrence (what the table's size
    /// and bucket statistics were built from; `array statistics`).
    /// D1 步骤 3/5：元素表 = 宿主 Var 的子表——活性面走子表插入序
    /// 向量，历史面走子表 history 入档（曾插入键各一次、末次出现位
    /// ——与旧共享日志的历史重放同形；日志对拍步骤 5 退役）。
    fn array_elements(&self, name: &str, live_only: bool) -> Vec<String> {
        let loc = self.resolve_loc(name);
        let base = loc.base_name(&self.syms.borrow()).to_string();
        let sub = match &loc {
            VarLoc::Global(_) => self
                .var_arena
                .root()
                .get(&base)
                .filter(|v| v.is_array())
                .and_then(|v| v.elements()),
            VarLoc::Frame(i, _) => self
                .frames
                .get(*i)
                .and_then(|f| f.vt.get(&base))
                .filter(|v| v.is_array())
                .and_then(|v| v.elements()),
        };
        let Some(sub) = sub else {
            return Vec::new();
        };
        if live_only {
            let keys: Vec<&str> = sub
                .order_entries()
                .filter(|(_, v)| v.has_value())
                .map(|(k, _)| k.as_ref())
                .collect();
            tclhash::tcl_order(keys.iter().copied())
                .into_iter()
                .map(str::to_string)
                .collect()
        } else {
            // 历史面（array statistics）：子表 history 入档（曾插入键
            // 各一次、末次出现位；压缩活性过滤落档——桶轨迹与旧共享
            // 日志压缩后的重放同形）。
            let keys: Vec<&str> = sub.history_keys().collect();
            tclhash::tcl_order(keys.iter().copied())
                .into_iter()
                .map(str::to_string)
                .collect()
        }
    }

    pub fn result(&self) -> &Value {
        &self.result
    }

    #[cfg(feature = "std")]
    pub fn set_script_name(&mut self, name: &str) {
        self.script_name = name.to_string();
    }

    /// `$argv0` 文件模式覆写（tclsh Tcl_Main 语义：脚本运行时 argv0 =
    /// 脚本路径；stdin/-c/交互 = 二进制路径，启动种子见
    /// [`Interp::init_special_vars`]）。原位覆写保持 `info globals` 序。
    pub fn set_argv0(&mut self, v: &str) {
        self.global_insert_str("argv0", crate::value::Value::from_str(v));
    }

    #[cfg(feature = "std")]
    pub fn script_name(&self) -> &str {
        &self.script_name
    }
}

#[cfg(test)]
mod tests {
    use crate::interp::Interp;

    // -- `::name` global qualification (tclsh 8.6.17) --

    #[test]
    fn test_global_qualification_read() {
        let mut interp = Interp::new();
        assert_eq!(interp.eval("set x 5; set ::x").unwrap().as_str(), "5");
    }

    #[test]
    fn test_global_qualification_write() {
        let mut interp = Interp::new();
        assert_eq!(interp.eval("set ::y 7; set y").unwrap().as_str(), "7");
    }

    #[test]
    fn test_global_qualification_from_proc() {
        let mut interp = Interp::new();
        assert_eq!(
            interp
                .eval("set e 1; proc p {} { return $::e }; p")
                .unwrap()
                .as_str(),
            "1"
        );
    }

    #[test]
    fn test_global_qualification_never_sees_locals() {
        // ::z inside a proc is always the global, even when a local z exists.
        let mut interp = Interp::new();
        let r = interp
            .eval("proc q {} { set ::z 9; set z 8; return [list $z $::z] }; q")
            .unwrap();
        assert_eq!(r.as_str(), "8 9");
        assert_eq!(interp.eval("set z").unwrap().as_str(), "9");
    }

    #[test]
    fn test_global_qualification_unset_and_exists() {
        assert_eq!(interp_eval("set k 1; unset ::k; info exists k"), "0");
        assert_eq!(interp_eval("set k2 1; unset k2; info exists ::k2"), "0");
    }

    fn interp_eval(script: &str) -> String {
        let mut interp = Interp::new();
        interp.eval(script).unwrap().as_str().to_string()
    }

    // -- ::errorCode observability (tclsh 8.6.17) --

    #[test]
    fn test_errorcode_from_strict_list_error() {
        // 9.1 重钉（digits91 批）：`09` 已是合法整数，换一个真正非数的
        // 元素来钉 strict 整数比较的 TCL VALUE NUMBER。
        let mut interp = Interp::new();
        let r = interp
            .eval("catch {lsort -integer {09x 8}} m; set ::errorCode")
            .unwrap();
        assert_eq!(r.as_str(), "TCL VALUE NUMBER");
    }

    #[test]
    fn test_errorcode_none_after_bare_error() {
        let mut interp = Interp::new();
        let r = interp.eval("catch {error foo} m; set ::errorCode").unwrap();
        assert_eq!(r.as_str(), "NONE");
    }

    #[test]
    fn test_errorcode_from_error_third_arg() {
        let mut interp = Interp::new();
        let r = interp
            .eval("catch {error msg {} {CUSTOM X}} m; set ::errorCode")
            .unwrap();
        assert_eq!(r.as_str(), "CUSTOM X");
    }

    #[test]
    fn test_errorcode_persists_after_successful_command() {
        let mut interp = Interp::new();
        let r = interp
            .eval("catch {lsort -index -1 x} m; set unused 1; set ::errorCode")
            .unwrap();
        assert_eq!(r.as_str(), "TCL VALUE INDEX OUTOFRANGE");
    }

    // -- scalar/array distinction (tclsh 8.6.17 oracle probes) --

    fn eval_err(script: &str) -> String {
        let mut interp = Interp::new();
        interp.eval(script).unwrap_err().to_string()
    }

    #[test]
    fn test_element_set_on_scalar_errors() {
        assert_eq!(
            eval_err("set x {}; set x(0) 44"),
            "can't set \"x(0)\": variable isn't array"
        );
    }

    #[test]
    fn test_element_read_on_scalar_errors() {
        assert_eq!(
            eval_err("set y 5; set y(0)"),
            "can't read \"y(0)\": variable isn't array"
        );
    }

    #[test]
    fn test_scalar_set_on_array_errors() {
        assert_eq!(
            eval_err("set a(0) 1; set a 5"),
            "can't set \"a\": variable is array"
        );
    }

    #[test]
    fn test_scalar_read_of_array_errors() {
        assert_eq!(
            eval_err("set b(0) 1; set b"),
            "can't read \"b\": variable is array"
        );
    }

    #[test]
    fn test_append_element_on_scalar_and_array() {
        assert_eq!(
            eval_err("set z 1; append z(2) a"),
            "can't set \"z(2)\": variable isn't array"
        );
        assert_eq!(
            eval_err("set c(0) 1; append c 5"),
            "can't set \"c\": variable is array"
        );
    }

    #[test]
    fn test_append_element_creates_missing_array() {
        // tclsh: append nm(0) z → nm becomes an array
        assert_eq!(interp_eval("append nm(0) z; set nm(0)"), "z");
    }

    #[test]
    fn test_array_survives_last_element_unset() {
        // tclsh: unset of the last element keeps the array alive
        assert_eq!(interp_eval("set d(0) 1; unset d(0); array exists d"), "1");
        assert_eq!(
            eval_err("set d2(0) 1; unset d2(0); set d2 5"),
            "can't set \"d2\": variable is array"
        );
        assert_eq!(interp_eval("set e(0) 1; unset e(0); info exists e"), "1");
    }

    #[test]
    fn test_unset_whole_array_removes_everything() {
        assert_eq!(
            interp_eval("set g(0) 1; set g(1) 2; unset g; list [info exists g] [array exists g]"),
            "0 0"
        );
    }

    #[test]
    fn test_element_read_error_kinds() {
        assert_eq!(
            eval_err("set a2(0) 1; set a2(5)"),
            "can't read \"a2(5)\": no such element in array"
        );
        assert_eq!(
            eval_err("set zz(5)"),
            "can't read \"zz(5)\": no such variable"
        );
    }

    #[test]
    fn test_element_unset_error_kinds() {
        assert_eq!(
            eval_err("set u9 5; unset u9(3)"),
            "can't unset \"u9(3)\": variable isn't array"
        );
        assert_eq!(
            eval_err("set a3(0) 1; unset a3(5)"),
            "can't unset \"a3(5)\": no such element in array"
        );
        assert_eq!(
            eval_err("unset zz2(5)"),
            "can't unset \"zz2(5)\": no such variable"
        );
    }

    #[test]
    fn test_proc_local_array_shadows_global_scalar() {
        // tclsh: inside a proc, set gs(0) creates a LOCAL array gs even
        // though a global scalar gs exists.
        assert_eq!(
            interp_eval("set gs 5; proc pp {} {set gs(0) 1; return [array exists gs]}; pp"),
            "1"
        );
        assert_eq!(
            interp_eval("set gs 5; proc pp {} {set gs(0) 1; return [array exists gs]}; pp; set gs"),
            "5"
        );
    }

    #[test]
    fn test_upvar_element_uses_alias_name_in_errors() {
        // tclsh: upvar to a scalar, element write errors naming the ALIAS.
        assert_eq!(
            eval_err("set us 5; proc up2 {} {upvar 1 us b; set b(0) y}; up2"),
            "can't set \"b(0)\": variable isn't array"
        );
    }

    #[test]
    fn test_upvar_element_read_and_write() {
        // upvar to an array: element ops follow the link.
        assert_eq!(
            interp_eval("set ua(0) x; proc up {} {upvar 1 ua b; set b(0) y; return $b(0)}; up"),
            "y"
        );
        assert_eq!(
            interp_eval("set ua2(0) x; proc up2 {} {upvar 1 ua2 b; return $b(0)}; up2"),
            "x"
        );
    }

    #[test]
    fn test_array_set_on_scalar() {
        // tclsh quirk: empty pairs → "can't array set", non-empty →
        // first element write error.
        assert_eq!(
            eval_err("set s9 5; array set s9 {}"),
            "can't array set \"s9\": variable isn't array"
        );
        assert_eq!(
            eval_err("set arr3 5; array set arr3 {0 1}"),
            "can't set \"arr3(0)\": variable isn't array"
        );
    }

    #[test]
    fn test_incr_element_on_scalar_reads_first() {
        assert_eq!(
            eval_err("set ii 5; incr ii(0)"),
            "can't read \"ii(0)\": variable isn't array"
        );
    }

    #[test]
    fn test_info_exists_element_of_scalar_is_false() {
        assert_eq!(interp_eval("set is2 5; info exists is2(0)"), "0");
    }

    #[test]
    fn test_global_element_access_from_proc() {
        assert_eq!(
            interp_eval("set ga(0) 1; proc gp {} {set ::ga(0) 2; return $::ga(0)}; gp"),
            "2"
        );
    }

    #[test]
    fn test_array_exists_and_size_on_scalar() {
        assert_eq!(interp_eval("set as2 5; array exists as2"), "0");
        assert_eq!(interp_eval("set as2 5; array size as2"), "0");
        assert_eq!(interp_eval("set aw(0) 1; array size aw"), "1");
    }

    #[test]
    fn test_builtin_arrays_exist() {
        assert_eq!(interp_eval("array exists tcl_platform"), "1");
        assert_eq!(interp_eval("array exists env"), "1");
    }

    // -- ARITH errorCode on arithmetic errors (tclsh 8.6.17) --

    #[test]
    fn test_arith_divzero_errorcode() {
        assert_eq!(
            interp_eval("catch {expr {1/0}} m; set ::errorCode"),
            "ARITH DIVZERO {divide by zero}"
        );
        assert_eq!(
            interp_eval("catch {expr {1%0}} m; set ::errorCode"),
            "ARITH DIVZERO {divide by zero}"
        );
    }

    #[test]
    fn test_arith_domain_errorcode() {
        assert_eq!(
            interp_eval("catch {expr {sqrt(-1)}} m; set ::errorCode"),
            "ARITH DOMAIN {domain error: argument not in valid range}"
        );
    }

    #[test]
    fn test_arith_errorcode_in_catch_options() {
        // tclsh: the optionVar is a dict; element syntax is an error.
        assert_eq!(
            interp_eval("catch {expr {1/0}} m o; dict get $o -errorcode"),
            "ARITH DIVZERO {divide by zero}"
        );
    }

    #[test]
    fn test_no_errorcode_write_for_plain_lookup_errors() {
        // tclsh: a missing variable read stamps `TCL LOOKUP VARNAME` (no
        // ARITH code); a missing variable WRITE doesn't exist (set
        // creates), and a wholly fresh interp has no errorCode at all.
        assert_eq!(
            interp_eval("catch {set nosuchvar} m; set ::errorCode"),
            "TCL LOOKUP VARNAME nosuchvar"
        );
        assert_eq!(
            interp_eval("set created 5; catch {set ::errorCode} m; set m"),
            "can't read \"::errorCode\": no such variable"
        );
    }

    // -- trailing-colon / colon-run variable names (tclsh 8.6.17,
    //    trv_p11 ①②钉形：绝对名分段 = `::` 串分隔 + 尾串冒号空名 +
    //    尾单冒号属名字；`variable :` 的名字就是 `:`) --

    #[test]
    fn test_trailing_run_names_empty_variable() {
        // `::t4::` 与 `::t4:::` 同一变量：t4 的**空名**变量
        // （info vars 列表里的 `{}` 条目）。
        assert_eq!(
            interp_eval("namespace eval t4 {}; set ::t4:: 5; list [set ::t4::] [set ::t4:::] [info exists ::t4:::]"),
            "5 5 1"
        );
        assert_eq!(
            interp_eval("namespace eval t5 {}; set ::t5::: 6; list [set ::t5::] [set ::t5:::]"),
            "6 6"
        );
        assert_eq!(
            // 空名变量在本 ns 的 info vars 里以 `{}` 条目现身。
            interp_eval("namespace eval t6 {}; set ::t6:: 1; namespace eval t6 {lappend v [lindex [info vars] 0]; set v}"),
            "{}"
        );
    }

    #[test]
    fn test_colon_name_variable_is_plain_name() {
        // `variable :`：名字是 `:`（var-7.13）——相对 `:` 可读写、which
        // 打印 `::tnv:::`；绝对 `::tnv:::` 是 tnv 的空名变量（≠ `:`），
        // tclsh 的解析/打印不闭环原样保留。
        assert_eq!(
            interp_eval(
                "namespace eval tnv {variable : X1}; \
                 list [namespace eval tnv {set :}] \
                       [namespace eval tnv {info exists :}] \
                       [namespace eval tnv {namespace which -variable :}]"
            ),
            "X1 1 ::tnv:::"
        );
        assert_eq!(
            interp_eval("namespace eval tnv {variable : X1}; info exists ::tnv:::"),
            "0"
        );
        assert_eq!(
            interp_eval("namespace eval tnv {variable : X1}; namespace which -variable ::tnv:::"),
            ""
        );
    }

    #[test]
    fn test_single_trailing_colon_is_name_char() {
        // `::a::b:`：ns ::a 的名字 `b:`（尾**单**冒号属名字）；它与
        // `::a::b::`（::a::b 的空名）不是同一变量。
        assert_eq!(
            interp_eval(
                "namespace eval a {}; set ::a::b: 7; \
                 list [set ::a::b:] [info exists ::a::b:] [info exists ::a::b::]"
            ),
            "7 1 0"
        );
        // 名字中段单冒号同样是名字字符：`a:b`、`::d:e`。
        assert_eq!(
            interp_eval("set a:b 7; namespace which -variable a:b"),
            "::a:b"
        );
        assert_eq!(
            interp_eval("set ::d:e 8; list [set ::d:e] [namespace which -variable ::d:e]"),
            "8 ::d:e"
        );
    }

    #[test]
    fn test_pure_colon_names_are_global_empty_variable() {
        // `:::` 与 `::::` 都是全局 ns 的空名变量（同一键）。
        assert_eq!(
            interp_eval("set ::: 5; set :::: 6; list [set :::] [set ::::] [info exists {}]"),
            "6 6 1"
        );
    }

    #[test]
    fn test_leading_run_skipped_to_global() {
        // `::::z`：前导整串冒号吞掉 → 全局 `z`。
        assert_eq!(
            interp_eval("set ::::z 5; list [set ::z] [set ::::z]"),
            "5 5"
        );
    }

    #[test]
    fn test_write_parent_check_with_trailing_shapes() {
        // 写路径宿主检查：尾串冒号形查 quals 路径（`::nope2::` 报
        // 宿主缺失）；尾单冒号形查更浅一层（`::a::b:` 只要求 ::a）。
        assert_eq!(
            eval_err("set ::nope2:: 5"),
            "can't set \"::nope2::\": parent namespace doesn't exist"
        );
        assert_eq!(
            eval_err("set ::nope3::x 5"),
            "can't set \"::nope3::x\": parent namespace doesn't exist"
        );
        assert_eq!(
            interp_eval("namespace eval ok {}; set ::ok::leaf: 5; set ::ok::leaf:"),
            "5"
        );
        assert_eq!(
            eval_err("namespace eval pns {}; namespace eval pns {set sub:: 1}"),
            "can't set \"sub::\": parent namespace doesn't exist"
        );
    }

    #[test]
    fn test_relative_read_with_trailing_run_finds_ns_var() {
        // ns 语境相对名：尾串冒号 = 空、名字逐字（canonical 拼接不吞
        // 尾段）——ns eval 体里的 `set q:: 5` 建的是 w7::q 的空名变量
        // （宿主 ns 必须已存在——tclsh 同）。`set w6::` 在全局对缺失
        // ns 同报宿主缺失。
        assert_eq!(
            eval_err("namespace eval w7 {set q:: 5}"),
            "can't set \"q::\": parent namespace doesn't exist"
        );
        assert_eq!(
            interp_eval(
                "namespace eval w7 {}; namespace eval w7::q {}; \
                 namespace eval w7 {set q:: 5}; \
                 list [set w7::q::] [info exists w7::q]"
            ),
            "5 0"
        );
        assert_eq!(
            eval_err("set w6:: 5"),
            "can't set \"w6::\": parent namespace doesn't exist"
        );
    }

    // -- upvar 数组元素别名生命周期（tclsh 8.6.17，var-1.17/trv_p11
    //    ③④钉形：upvar 0 元素形的链落**帧局部占位**、宿主 unset 后
    //    别名转 dangling）--

    #[test]
    fn test_upvar_element_placeholder_and_dangling() {
        assert_eq!(
            interp_eval(
                "set arr(1) 2; \
                 proc pA {} { upvar 0 arr(1) foo; set r {}; \
                     lappend r [catch {set foo} m] $m; \
                     unset arr; \
                     lappend r [catch {set foo 3} m2] $m2; \
                     lappend r [catch {set foo(3) 3} m3] $m3; \
                     lappend r [info exists foo]; set r }; pA"
            ),
            "1 {can't read \"foo\": no such variable} 1 {can't set \"foo\": upvar refers to element in deleted array} 1 {can't set \"foo(3)\": variable isn't array} 0"
        );
        // 全局 arr 不被帧占位顶替：pA 的 unset 只删帧局部占位。
        assert_eq!(
            interp_eval(
                "set arr(1) 2; proc pA {} {upvar 0 arr(1) foo; unset arr}; catch pA; set arr(1)"
            ),
            "2"
        );
    }

    #[test]
    fn test_upvar_element_scalar_base_and_missing_base() {
        // S1：基是帧局部标量 → 建链即报；S2：缺基建帧局部占位数组。
        assert_eq!(
            eval_err("proc pS {} {set x 5; upvar 0 x(1) foo}; pS"),
            "can't access \"x(1)\": variable isn't array"
        );
        assert_eq!(
            interp_eval(
                "proc pM {} {upvar 0 nosuch(1) foo; list [array exists nosuch] [info exists foo]}; pM"
            ),
            "1 0"
        );
    }

    #[test]
    fn test_var_alias_after_outside_ns_delete() {
        // trv_p11 ⑤（W/var-1.15 钉形）：外部删除 → 读/删 no such
        // variable、exists 0、写 dangling-namespace。
        assert_eq!(
            interp_eval(
                "namespace eval dn {variable fv 9}; \
                 proc pV {} {variable ::dn::fv; set r {}; \
                     lappend r [set fv]; namespace delete ::dn; \
                     lappend r [catch {set fv} m1] $m1; \
                     lappend r [catch {unset fv} m2] $m2; \
                     lappend r [catch {set fv 7} m3] $m3; \
                     lappend r [info exists fv]; set r }; pV"
            ),
            "9 1 {can't read \"fv\": no such variable} 1 {can't unset \"fv\": no such variable} 1 {can't set \"fv\": upvar refers to variable in deleted namespace} 0"
        );
    }

    #[test]
    fn test_var_alias_self_delete_still_reads() {
        // namespace-46.8 形（S1）：在自己 ns 里删自己——teardown 延迟
        // 语义（帧语境种子），读仍通。
        assert_eq!(
            interp_eval(
                "namespace eval dn5 {variable fv2 9; proc p {} { \
                     variable ::dn5::fv2 seed; namespace delete ::dn5; \
                     list [set fv2] [info exists fv2] }; set r [p]; set r}"
            ),
            "seed 1"
        );
    }
}
