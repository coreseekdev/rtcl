//! 统一命令表（ARCH-TODO §5 step-2 / B1-a，2026-12-06；X4 物理合并
//! 2026-12-09）。
//!
//! 一个解释器一张命令表：值存储 = **单一 [`VarMap<CmdEntry>`]**（X4：
//! 原 procs / commands / objects / ensembles / import_aliases 五张平行
//! 子表物理合并——同键恰一条目，tclsh「一命令一 Var」的物理不变式；
//! 合并前全表探查证实五咽喉互斥，无同键多 facet 状态）+ **每命名空间
//! 一张 Tcl 力学增量序表**（键 = 命令尾名，[`TclTableOwned`]——
//! insert_find 保位 / 删除原位摘链 / 槽位回收，B1 止血验证过的机制
//! 先例）+ 表世代计数（cmd_cache 的解析缓存老化代数）。
//!
//! **权威面**（本步落定的契约）：
//! - 注册/定义/rename/ensemble/import/expose 的**一切写入**经
//!   [`CommandTable::note_insert`]（键入表即记序）；一切注销经
//!   [`CommandTable::note_delete`]（键全死（含 `::` 双形）才摘链——
//!   影子残留仍在表时保位，与旧枚举 live() 过滤逐位同律）。
//! - `info commands` / `info procs` 的枚举序 = 本表的表序
//!   （[`CommandTable::order_tails`]）——tclsh 的命名空间表本就按尾名
//!   散列（namespace.n），每 ns 一张序表即其精确同构。
//! - 序语义 = Tcl 哈希力学：在席重定义保位（insert_find 找到即返）；
//!   删后重建换位（桶头）；跨 facet 重注册（proc 覆写 builtin 等）
//!   同「重建」换位——与旧重放的 dedup-to-last 喂序逐位一致（单测
//!   [`tests::order_pins_oracle_facts`] 钉）。
//!
//! **表搬移类变异的单咽喉**（X4）：[`Interp::cmd_mutate`]（= unlink 源
//! → 占位律 link 目标 → tier1 双端失效 → 世代老化 → 序漏斗）承载
//! rename / namespace forget / interp hide·expose 的表搬移段；
//! [`Interp::cmd_take`]（纯注销，回载荷）与 [`Interp::cmd_link`]（纯
//! 挂表）是其分解面。facet 载荷的用户可见 trace（rename/delete）需
//! 用户敲入名（非注册键形），仍由 rename 的 finish_cmd_rename 统一
//! 触发——不属表机制面。
//!
//! 种子序：`TCL_INIT_CMD_ORDER` 保留**序**的职责（canonical 名按
//! tclsh 注册序灌入表）——白名单职责已随 A1 退役；[`Interp::seed_command_order`]
//! 把同一目标序列灌入本表。

use super::tclhash::TclTableOwned;
use super::varmap::{FxHashedMap, FxHashedSet, VarMap};
use super::{EnsembleDef, Interp, InvalidationReason, ProcDef, Rc};
use crate::command::CommandFunc;
use crate::error::{Error, ErrorCode};
use crate::interp::error_code as ec;

macro_rules! facet_common {
    ($variant:ident, $ty:ty, $contains:ident, $remove:ident, $keys:ident) => {
        #[inline]
        pub fn $contains(&self, k: &str) -> bool {
            matches!(self.entries.get(k), Some(CmdEntry::$variant(_)))
        }

        #[inline]
        pub fn $remove(&mut self, k: &str) -> Option<$ty> {
            match self.entries.get(k) {
                Some(CmdEntry::$variant(_)) => match self.entries.remove(k) {
                    Some(CmdEntry::$variant(v)) => Some(v),
                    _ => unreachable!("facet 探测后条目形变"),
                },
                _ => None,
            }
        }

        #[inline]
        pub fn $keys(&self) -> impl Iterator<Item = &String> {
            self.entries.iter().filter_map(|(k, e)| match e {
                CmdEntry::$variant(_) => Some(k),
                _ => None,
            })
        }
    };
}

macro_rules! facet_ref_accessors {
    (
        $variant:ident, $ty:ty,
        $contains:ident, $get:ident, $insert:ident, $remove:ident, $keys:ident
        $(, get_mut = $get_mut:ident)?
        $(, iter = $iter:ident)?
    ) => {
        facet_common!($variant, $ty, $contains, $remove, $keys);

        #[inline]
        pub fn $get(&self, k: &str) -> Option<&$ty> {
            match self.entries.get(k) {
                Some(CmdEntry::$variant(v)) => Some(v),
                _ => None,
            }
        }

        $(
            #[inline]
            pub fn $get_mut(&mut self, k: &str) -> Option<&mut $ty> {
                match self.entries.get_mut(k) {
                    Some(CmdEntry::$variant(v)) => Some(v),
                    _ => None,
                }
            }
        )?

        /// 整条目替换；回旧载荷。
        #[inline]
        pub fn $insert(&mut self, k: impl Into<String>, v: $ty) -> Option<$ty> {
            match self.entries.insert(k.into(), CmdEntry::$variant(v)) {
                Some(CmdEntry::$variant(old)) => Some(old),
                _ => None,
            }
        }

        $(
            #[inline]
            pub fn $iter(&self) -> impl Iterator<Item = (&String, &$ty)> {
                self.entries.iter().filter_map(|(k, e)| match e {
                    CmdEntry::$variant(v) => Some((k, v)),
                    _ => None,
                })
            }
        )?
    };
}

macro_rules! facet_value_accessors {
    (
        $variant:ident, $ty:ty,
        $contains:ident, $get:ident, $insert:ident, $remove:ident, $keys:ident
    ) => {
        facet_common!($variant, $ty, $contains, $remove, $keys);

        #[inline]
        pub fn $get(&self, k: &str) -> Option<$ty> {
            match self.entries.get(k) {
                Some(CmdEntry::$variant(f)) => Some(*f),
                _ => None,
            }
        }

        #[inline]
        pub fn $insert(&mut self, k: impl Into<String>, v: $ty) -> Option<$ty> {
            match self.entries.insert(k.into(), CmdEntry::$variant(v)) {
                Some(CmdEntry::$variant(old)) => Some(old),
                _ => None,
            }
        }
    };
}

macro_rules! facet_retain {
    ($name:ident, $variant:ident, $ty:ty) => {
        #[inline]
        pub fn $name(&mut self, mut f: impl FnMut(&String, &$ty) -> bool) {
            self.entries.retain(|k, e| match e {
                CmdEntry::$variant(d) => f(k, d),
                _ => true,
            });
        }
    };
}

/// 统一命令条目（X4 物理合并）：同键在 [`CommandTable::entries`] 中
/// 恰一条目——facet 即条目身份（解析 facet 优先序 Proc > Alias >
/// Ensemble > Object > Builtin 由「单条目」构造性保证，不再靠多表
/// 探查序）。
#[derive(Clone)]
pub enum CmdEntry {
    Proc(Rc<ProcDef>),
    Builtin(CommandFunc),
    Object(CommandFunc),
    Ensemble(Rc<EnsembleDef>),
    /// import 别名（键恒全限定；值 = 源命令键）。
    Alias(String),
}

macro_rules! cmd_entry_as {
    ($(fn $name:ident() -> Option<&$ty:ty> = $variant:ident;)*) => {
        $(
            pub fn $name(&self) -> Option<&$ty> {
                match self {
                    CmdEntry::$variant(v) => Some(v),
                    _ => None,
                }
            }
        )*
    };
}

impl CmdEntry {
    cmd_entry_as! {
        fn as_proc() -> Option<&Rc<ProcDef>> = Proc;
        fn as_builtin() -> Option<&CommandFunc> = Builtin;
        fn as_ensemble() -> Option<&Rc<EnsembleDef>> = Ensemble;
    }
}

/// 键 → (命名空间, 尾名)。全表唯一的拆分律（枚举 split 的单源——
/// `::n1::b` → ("::n1","b")、裸键 "set" → ("::","set")、裸带 :: 的
/// 相对形 "e1::p" → ("::e1","p")；命令键不存在第四种形）。
pub fn split_ns_tail(key: &str) -> (String, String) {
    let trimmed = key.strip_prefix("::").unwrap_or(key);
    match trimmed.rsplit_once("::") {
        Some((ns, tail)) => (format!("::{ns}"), tail.to_string()),
        None => ("::".to_string(), trimmed.to_string()),
    }
}

/// 统一命令表（见模块注）。
#[derive(Default, Clone)]
pub struct CommandTable {
    /// X4 物理合并的单一值表：键 = 注册原形（proc 全局裸键 / 命名
    /// 空间限定键；builtin 裸键为主；object/alias 键恒全限定；
    /// ensemble 限定键——各 facet 的键形契约不变，仅存储合体）。
    pub entries: super::varmap::OverlayMap<CmdEntry>,
    /// 每命名空间的 Tcl 力学序表（键 = 尾名）。ns 键与
    /// `namespaces` 表的键形一致（"::" / "::n1"）。
    pub order: super::varmap::OverlayMap<TclTableOwned>,
    /// 模块登记的内部隐藏命令键（如 `::oo::define::property`）：
    /// `info commands/procs` 枚举过滤用，模块卸载时按键撤销。
    hidden_keys: FxHashedSet<String>,
    /// 表世代：一切解析结果缓存（cmd_cache / CmdSite token）的老化
    /// 代数——任何解析面突变 +1（与旧 `cmd_generation` 同义迁入）。
    pub generation: u64,
    /// X10（tclsh INST_CONTINUE_SC/BREAK_SC 律，proc-7.3/Bug 729692）：
    /// 循环控制叶（continue/break/return）曾被**任何**注册面（proc
    /// 定义/rename/import/ensemble 注册——note_insert 单漏斗）重定义
    /// 的闩。置位后 op_continue/op_break 运行期按名分派（折叠跳转
    /// 失效——重定义体在运行中的 while 循环内生效，编译期 epoch 检查
    /// 不可达）。interp 生命周期闩（tclsh 的 per-unit epoch 同不回
    /// 落——语义超集：其他 ns 无重定义时分派仍解析回内建，仅多一次
    /// 解析路径）。
    pub loopctl_redefined: bool,
    /// 种子灌毕标记（reseed_order 置位）：其后 note_insert 不再入
    /// 账——注册序账是 boot 期一次性输入面。
    seeded: bool,
    /// 种子序列的每 ns 存档（reseed_order 时按 ns 切分留档，boot 面
    /// ~150 键，恒有界）：强制摘除路径（drop_stdin_history 的文件模
    /// 式 history 族面）需要**重放式摘除**——旧 command_order 账本时
    /// 代，账本 retain 后枚举重放 = 对「种子序 − 摘除键」重跑哈希力
    /// 学（里程碑移位、整表重排）；序表时代的原位摘链保留全史布局，
    /// 两者枚举序不同。本字段让强制摘除按同一重放语义重建受影响 ns
    /// 的表（见 [`CommandTable::prune_order_replay`]）。
    seed_ns_seq: FxHashedMap<String, Vec<String>>,
    /// 注册序账（**种子输入专用**，boot 期一次性）：note_insert 按序
    /// 追加键（注册原形），`reseed_order` 时 drain——种子序（canonical
    /// 名的 tclsh 位次重排）需要真插入序，而序表只承载桶序（同一键
    /// 集的不同插入序列可生成不同桶布局）。启动 seed 一次后恒空
    /// （post-seed 注册不再入账——枚举面从不读它，与退役的
    /// command_order 账本不同：那个是全生命周期 push + 每查询重放）。
    reg_seq: Vec<String>,
}

impl CommandTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// 启动蓝本捕获：把当前 entries 冻结为共享只读 base 并清空 delta，
    /// 之后父解释器的新增/删除只写小 delta（不再整表拷贝）。
    pub fn snapshot_for_blueprint(&mut self) -> Self {
        self.entries.snapshot();
        self.order.snapshot();
        self.clone()
    }

    /// 登记/撤销隐藏命令键（模块拥有；数据表，不回调）。
    pub fn insert_hidden(&mut self, key: String) {
        self.hidden_keys.insert(key);
    }
    pub fn remove_hidden(&mut self, key: &str) {
        self.hidden_keys.remove(key);
    }
    pub fn is_hidden(&self, key: &str) -> bool {
        self.hidden_keys.contains(key)
            || (!key.starts_with("::") && self.hidden_keys.contains(&format!("::{key}")))
            || (key.starts_with("::") && self.hidden_keys.contains(&key[2..]))
    }
    pub fn hidden_keys(&self) -> impl Iterator<Item = &String> {
        self.hidden_keys.iter()
    }

    /// Object facet 命令键查询（兼容 `::` 双形）。
    pub fn object_key_contains(&self, name: &str) -> bool {
        self.object_contains(name)
            || (!name.starts_with("::") && self.object_contains(&format!("::{name}")))
            || (name.starts_with("::") && self.object_contains(&name[2..]))
    }

    /// 引擎内权威活性律：键（或其 `::` 双形变体）在表在席。
    /// 与旧枚举的 live() 过滤同一律（键形按注册原形记账，双形探测
    /// 是账本时代的兼容面——序表时代键仍在表，活性判定不变）。
    pub fn is_live(&self, key: &str) -> bool {
        let hit = |k: &str| self.entries.contains_key(k);
        hit(key) || (key.starts_with("::") && hit(&key[2..])) || hit(&format!("::{}", key))
    }

    facet_ref_accessors! {
        Proc, Rc<ProcDef>,
        proc_contains, proc_get, proc_insert, proc_remove, proc_keys,
        get_mut = proc_get_mut, iter = proc_iter
    }

    // 只摘本 facet（他 facet 条目原样保留——旧 procs.retain 的机械
    // 映射：闭包只对 proc 载荷求值）。
    facet_retain! { proc_retain, Proc, Rc<ProcDef> }

    facet_value_accessors! {
        Builtin, CommandFunc,
        builtin_contains, builtin_get, builtin_insert, builtin_remove, builtin_keys
    }

    facet_value_accessors! {
        Object, CommandFunc,
        object_contains, object_get, object_insert, object_remove, object_keys
    }

    facet_ref_accessors! {
        Ensemble, Rc<EnsembleDef>,
        ensemble_contains, ensemble_get, ensemble_insert, ensemble_remove, ensemble_keys,
        get_mut = ensemble_get_mut
    }

    facet_retain! { ensemble_retain, Ensemble, Rc<EnsembleDef> }

    facet_ref_accessors! {
        Alias, String,
        alias_contains, alias_get, alias_insert, alias_remove, alias_keys,
        iter = alias_iter
    }

    facet_retain! { alias_retain, Alias, String }

    /// 统一命令类型查询（ARCH-TODO X4/X5）：单源解析 `name` 的真实命令
    /// 身份（`proc`/`import`/`ensemble`/`object`/`privateObject`/`alias`/
    /// `interp`/`zlibStream`/`coroutine`/`native`），供 `info cmdtype`
    /// 直接委托，不再在命令层手拼多表探查链。
    pub fn resolve_cmd_type(interp: &mut super::Interp, name: &str) -> Option<String> {
        use super::commands::namespace::{
            ens_family_subs, qualify, resolve_command_common, CmdFacet,
        };
        if let Some((key, facet)) = resolve_command_common(interp, name) {
            return Some(
                match facet {
                    CmdFacet::Proc => "proc",
                    CmdFacet::Alias => "import",
                    CmdFacet::Ensemble => "ensemble",
                    CmdFacet::Object => "object",
                    CmdFacet::Builtin => {
                        if let Some(kind) =
                            crate::interp::extensions::command_type_fallback(interp, &key)
                        {
                            return Some(kind);
                        }
                        let bare = key.trim_start_matches("::");
                        let fq = format!("::{}", bare);
                        let in_map = |contains: &dyn Fn(&str) -> bool| {
                            contains(&key) || contains(bare) || contains(&fq)
                        };
                        if in_map(&|k| {
                            interp.aliases.contains_key(k)
                                || interp.sub.cross_aliases.contains_key(k)
                        }) {
                            "alias"
                        } else if in_map(&|k| interp.sub.interp_path_names.contains_key(k)) {
                            "interp"
                        } else if in_map(&|k| interp.zlib.zlib_streams.contains_key(k)) {
                            "zlibStream"
                        } else if in_map(&|k| interp.coro.coroutines.contains_key(k)) {
                            "coroutine"
                        } else if ens_family_subs(key.rsplit("::").next().unwrap_or(key.as_str()))
                            .is_some()
                        {
                            "ensemble"
                        } else {
                            "native"
                        }
                    }
                }
                .to_string(),
            );
        }
        let fq = qualify(&interp.current_ns_name(), name);
        crate::interp::extensions::command_type_fallback(interp, &fq)
    }
    /// 注册漏斗：键新入任一子表后调（旧 note_new_command 的序面）。
    /// 尾名 **摘链 + 桶头重插**——在席保位（尾名不在表 = 纯新插）；
    /// 删后重建 / 跨子表重注册换位（桶头）。与旧账本重放的
    /// dedup-to-last 喂序生成的桶布局逐位一致（单测钉形）。
    pub fn note_insert(&mut self, key: &str) {
        let (ns, tail) = split_ns_tail(key);
        if !self.seeded {
            self.reg_seq.push(key.to_string());
        } else if matches!(tail.as_str(), "continue" | "break" | "return") {
            // X10（INST_CONTINUE_SC 律）：post-seed 重定义才置闩。
            self.loopctl_redefined = true;
        }
        self.order.get_or_default_mut(&ns).insert_find(&tail, ());
    }

    /// 重定义漏斗（`tclBasic.c:Tcl_CreateObjCommand`，ARCH-TODO N4.3）：
    /// 同名 proc 重定义在 Tcl 中先删旧哈希条目再于桶头新建，使被重定义
    /// 命令移至同桶首位（`proc a1; proc ii; proc a1` → `a1` 排 `ii` 前）。
    pub fn note_reinsert(&mut self, key: &str) {
        let (ns, tail) = split_ns_tail(key);
        let table = self.order.get_or_default_mut(&ns);
        table.delete(&tail);
        table.insert_find(&tail, ());
    }

    /// 注销漏斗：键出子表后调。四表全死（含 `::` 双形变体）才摘链
    /// ——影子残留（proc 覆写 builtin 后 proc 被摘、builtin 仍在）
    /// 期间尾名保持可枚举，与旧枚举的活性过滤逐位同律。
    pub fn note_delete(&mut self, key: &str) {
        if !self.is_live(key) {
            let (ns, tail) = split_ns_tail(key);
            if let Some(table) = self.order.get_mut(&ns) {
                table.delete(&tail);
            }
        }
    }

    pub fn order_tails(&self, ns: &str) -> Vec<&str> {
        self.order
            .get(ns)
            .map_or_else(Vec::new, |t| t.iteration_order_keys())
    }

    /// 种子：按给定键序列**重建**各 ns 序表（fresh 表逐键 insert_find
    /// ——与对同序列做 tcl_order 重放生成的桶布局逐位一致；启动期
    /// 一次性，canonical 名的 tclsh 注册序由此灌入）。
    pub fn reseed_order<I: IntoIterator<Item = String>>(&mut self, seq: I) {
        self.order.clear();
        self.seed_ns_seq = FxHashedMap::default();
        for key in seq {
            let (ns, tail) = split_ns_tail(&key);
            self.seed_ns_seq
                .entry(ns.clone())
                .or_default()
                .push(tail.clone());
            let table = self.order.get_or_default_mut(&ns);
            table.insert_find(&tail, ());
        }
        // 种子灌毕：注册序账 drain + 封账（boot 期一次性输入面，见字段注）。
        self.reg_seq = Vec::new();
        self.seeded = true;
    }

    /// 强制摘除的重放式重建（ARCH-TODO §5 step-2）：旧账本时代的
    /// `command_order.retain` 摘除后，枚举重放对「序 − 摘除键」重跑
    /// 哈希力学——受影响 ns 的桶布局整体重排。序表时代的原位摘链
    /// （note_delete）保留全史布局，两者枚举序不同；逐字节对拍面
    /// （tclns/topcmds/probe1）钉的是前者。本方法按旧语义重建受影响
    /// ns 的表：输入 = 种子序列 − 摘除键（**不看活性**——活性过滤在
    /// 插入后由枚举律承担——旧重放的输入也是账本残留序）＋ 种子外
    /// 的现存键（post-seed 注册，当前桶序——boot 窗口该集合恒空）。
    pub fn prune_order_replay(&mut self, keys: &[String]) {
        let mut affected: FxHashedSet<String> = FxHashedSet::default();
        let mut pruned: FxHashedMap<String, Vec<String>> = FxHashedMap::default();
        for key in keys {
            let (ns, tail) = split_ns_tail(key);
            affected.insert(ns.clone());
            pruned.entry(ns.clone()).or_default().push(tail.clone());
            if let Some(seq) = self.seed_ns_seq.get_mut(&ns) {
                seq.retain(|t| t != &tail);
            }
        }
        for ns in affected {
            let pruned_tails = pruned.remove(&ns).unwrap_or_default();
            let seeded = self.seed_ns_seq.get(&ns).cloned().unwrap_or_default();
            let mut table = TclTableOwned::new();
            let post: Vec<String> = self
                .order
                .get(&ns)
                .map(|t| t.iteration_order_keys())
                .unwrap_or_default()
                .into_iter()
                .map(String::from)
                .filter(|tail| !seeded.contains(tail) && !pruned_tails.contains(tail))
                .collect();
            for tail in &self.seed_ns_seq.get(&ns).cloned().unwrap_or_default() {
                let full = if ns == "::" {
                    format!("::{tail}")
                } else {
                    format!("{ns}::{tail}")
                };
                if self.is_live(&full) {
                    table.insert_find(tail, ());
                }
            }
            for tail in &post {
                table.insert_find(tail, ());
            }
            self.order.insert(ns, table);
        }
    }

    /// 统一条目读取（facet 分岔单源——旧五表探查链的合并面）。
    #[inline]
    pub fn entry_get(&self, k: &str) -> Option<&CmdEntry> {
        self.entries.get(k)
    }
    #[inline]
    pub fn proc_values(&self) -> impl Iterator<Item = &Rc<ProcDef>> {
        self.entries.iter().filter_map(|(_, e)| e.as_proc())
    }
    /// 表序枚举：某命名空间的活命令尾名，Tcl 迭代序（桶 0..N 链
    /// 头→尾）。ns 无表 = 空序。命名空间注销面（namespace delete）
    /// 经 note_delete 逐键摘链——序表只剩活键，无账本时代的墓碑。
    /// 注册序账的只读借用（种子序重排的输入面——见 reg_seq 字段注）。
    #[allow(dead_code)]
    pub fn registration_sequence(&self) -> &[String] {
        &self.reg_seq
    }
    /// 种子灌毕后的账面清空（reseed_order 自带；seed 序重排需先只读
    /// 取账再灌，故单独暴露）。
    pub fn drain_registration_sequence(&mut self) -> Vec<String> {
        std::mem::take(&mut self.reg_seq)
    }
}

// ── X4 表搬移单咽喉（cmd_mutate 家族）────────────────────────────────
//
// unlink 源 → 占位律 link 目标 → tier1 双端失效 → 世代老化 → 序漏斗
// （note_new/note_delete）。承载 rename 的表搬移段 / namespace forget /
// interp hide·expose；facet 侧的用户可见 trace（rename/delete——需用户
// 敲入名形，非注册键形）仍由 rename 的 finish_cmd_rename 统一触发。

impl Interp {
    /// 纯注销：键出 [`CommandTable::entries`]（原样返回条目载荷），
    /// 随后 tier1 失效 + 世代老化 + 序摘链（note_delete_command——
    /// 键全死含 `::` 双形才摘，序表无墓碑律同旧）。键不在表 = None，
    /// 零副作用。
    pub fn cmd_take(&mut self, src_key: &str) -> Option<CmdEntry> {
        let entry = self.cmd.entries.remove(src_key)?;
        self.invalidate(InvalidationReason::Tier1LeafRenamed { key: src_key });
        self.invalidate(InvalidationReason::TableMutated);
        self.note_delete_command(src_key);
        Some(entry)
    }

    /// 纯挂表：条目入 [`CommandTable::entries`]。占位律
    /// （tclBasic.c:3179）：目标键已被任何 facet 占用 = 错
    /// （`can't rename to "X": command already exists`——调用方有更
    /// 精确文案面时先自行预检，如 expose 的 TCL EXPOSE COMMAND
    /// EXISTS）。挂上后 note_new_command（序面 = 桶头位）+ tier1
    /// 失效 + 世代老化。
    fn cmd_exists_error(&mut self, dst_key: &str) -> Error {
        crate::interp::commands::list::set_error_code(self, ec::TCL_COMMAND_EXISTS);
        Error::runtime(
            format!("can't rename to \"{dst_key}\": command already exists"),
            ErrorCode::Generic,
        )
    }

    pub fn cmd_link(&mut self, dst_key: &str, entry: CmdEntry) -> crate::error::Result<()> {
        if self.cmd.entries.contains_key(dst_key) {
            return Err(self.cmd_exists_error(dst_key));
        }
        self.cmd.entries.insert(dst_key.to_string(), entry);
        self.note_new_command(dst_key);
        self.invalidate(InvalidationReason::Tier1LeafRenamed { key: dst_key });
        self.invalidate(InvalidationReason::TableMutated);
        Ok(())
    }

    /// 表搬移单咽喉：unlink 源 → 占位律 link 目标（空目标 = 纯注销）
    /// → tier1 双端失效 → 世代老化 → 序漏斗（源摘链 / 目标桶头位）。
    /// 占位冲突时源条目原样恢复（原子性——表无净变化）。
    ///
    /// proc 载荷的 qualified_name 随目标键重写（proc facet 的键形契约
    /// ——rename proc 臂同款）；目标空且载荷是 proc 时
    /// purge_proc_artifacts（statics/闭包连带清理，同款）。facet 侧的
    /// 连带面（alias 级联 move_alias_origins、oo 状态迁移、zlib 流、
    /// categories/meta 平移、rename/delete trace——需用户敲入名形）
    /// 仍属调用方。
    pub fn cmd_mutate(&mut self, src_key: &str, dst_key: &str) -> crate::error::Result<()> {
        let Some(mut entry) = self.cmd.entries.remove(src_key) else {
            return Ok(());
        };
        if dst_key.is_empty() {
            self.invalidate(InvalidationReason::Tier1LeafRenamed { key: src_key });
            self.invalidate(InvalidationReason::TableMutated);
            if let CmdEntry::Proc(p) = &entry {
                self.purge_proc_artifacts(p);
            }
            self.note_delete_command(src_key);
            return Ok(());
        }
        if self.cmd.entries.contains_key(dst_key) {
            self.cmd.entries.insert(src_key.to_string(), entry);
            return Err(self.cmd_exists_error(dst_key));
        }
        if let CmdEntry::Proc(p) = &mut entry {
            let new_qn: Rc<str> = if dst_key.starts_with("::") {
                Rc::from(dst_key)
            } else {
                Rc::from(format!("::{}", dst_key))
            };
            Rc::make_mut(p).qualified_name = Some(new_qn);
        }
        self.cmd.entries.insert(dst_key.to_string(), entry);
        // tier1 双端失效 + 世代老化 + 序漏斗（目标新表项 = 桶头位；
        // 源键全死即摘链——序表无墓碑律）。
        self.invalidate(InvalidationReason::Tier1LeafRenamed { key: src_key });
        self.note_new_command(dst_key);
        self.invalidate(InvalidationReason::TableMutated);
        self.note_delete_command(src_key);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::interp::Interp;

    fn tails(interp: &Interp, ns: &str) -> Vec<String> {
        interp
            .cmd
            .order_tails(ns)
            .into_iter()
            .map(String::from)
            .collect()
    }

    fn sorted_cmds(interp: &mut Interp) -> Vec<String> {
        let out = interp.eval("lsort [info commands]").unwrap();
        out.as_str().split_whitespace().map(String::from).collect()
    }

    /// 表序枚举的序事实（oracle 钉形——judge/probes/cmd_table_order_churn.tcl
    /// 的对拍面冻结为单测；tclsh 9.1.0 实测序）。
    #[test]
    fn order_pins_oracle_facts() {
        let mut interp = Interp::new();
        interp
            .eval(include_str!("../../data/tests/order_pins_oracle_facts.tcl"))
            .unwrap();
        // oracle 实测序（churn 探针段 9：rename 后 d 落桶头位）。
        assert_eq!(tails(&interp, "::n1"), ["d", "a", "b"]);
        // 注销面：序表无墓碑；别名 forget 后无残留。
        assert!(!tails(&interp, "::n3").contains(&"p1".to_string()));
        assert!(!tails(&interp, "::n1").contains(&"ens".to_string()));
        assert!(!tails(&interp, "::n1").contains(&"q".to_string()));
        // 活性律：四表全死才失活（:: 双形同律）。
        for (key, live) in [
            ("::n1::b", true),
            ("::top1", true),
            ("::n3::p1", false),
            ("::n1::ens", false),
        ] {
            assert_eq!(interp.cmd.is_live(key), live, "{key}");
        }
        // 种子序（boot 面）：:: 表的桶序 = tclsh `info commands` 顶层枚举。
        let canon = tails(&interp, "::");
        #[cfg(feature = "net")]
        assert!(
            canon
                .iter()
                .take(4)
                .map(String::as_str)
                .eq(["tell", "socket", "subst", "open"]),
            ":: 桶序头部 = {:?}",
            &canon[..canon.len().min(8)]
        );
        assert!(canon.iter().any(|s| s == "set"));
        let mut a = canon;
        a.sort();
        let mut b = sorted_cmds(&mut interp);
        b.sort();
        assert_eq!(a, b, ":: 序表面 = info commands 列出面");
    }

    /// 序表 vs 枚举集合的体检：序表项必须全部通过枚举 kind 律。
    #[test]
    fn order_table_has_no_ghosts() {
        let mut interp = Interp::new();
        interp.eval("proc zz {} {}").unwrap();
        let listed = sorted_cmds(&mut interp);
        let raw = tails(&interp, "::");
        for t in &raw {
            assert!(interp.cmd.is_live(t), ":: 序表幽灵项：{t}（全表无）");
        }
        // 列出面 ⊆ 序表面（裸 pattern 的列出形 = 尾名；除 ns 内合成面）。
        for l in &listed {
            assert!(
                raw.contains(&l.trim_start_matches("::").to_string()),
                "列出面缺序表项：{l}"
            );
        }
    }

    /// 注册序账（种子输入面）：boot 后 drain 恒空。
    #[test]
    fn registration_sequence_empty_after_seed() {
        let mut interp = Interp::new();
        assert!(interp.cmd.registration_sequence().is_empty());
        interp.eval("proc zz {} {}").unwrap();
        assert!(interp.cmd.registration_sequence().is_empty() && interp.cmd.is_live("::zz"));
    }

    macro_rules! probe_groups {
        ($(($label:literal, $file:literal)),* $(,)?) => {
            [$(($label, include_str!(concat!("../../data/tests/", $file)))),*]
        };
    }

    /// X4 合并不变式 battery：entries 同键恰一条目与活性律 = 序表律。
    #[test]
    fn probe_dual_facet_keys() {
        let groups = probe_groups![
            ("遮蔽面", "probe_dual_facet_0.tcl"),
            ("rename/import/ensemble 面", "probe_dual_facet_1.tcl"),
            ("coroutine 面", "probe_dual_facet_3.tcl"),
            ("interp hide/expose 面", "probe_dual_facet_4.tcl"),
        ];
        let mut failed: Vec<String> = Vec::new();
        for (label, script) in &groups {
            let mut interp = Interp::new();
            if let Err(e) = interp.eval(script) {
                failed.push(format!("{}: {}", label, e));
            }
            assert!(
                interp.cmd.entries.keys().all(|k| interp.cmd.is_live(k)),
                "[{label}] entries 失活"
            );
            for t in interp.cmd.order_tails("::") {
                let full = format!("::{t}");
                assert!(
                    interp.cmd.is_live(&full) || interp.cmd.is_live(t),
                    "[{label}] 序表幽灵 ::{t}"
                );
            }
        }
        assert!(
            failed.is_empty(),
            "分段求值失败（探针覆盖不全）：{:?}",
            failed
        );
    }
}
