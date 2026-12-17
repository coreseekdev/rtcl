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

/// 统一命令条目（X4 物理合并）：同键在 [`CommandTable::entries`] 中
/// 恰一条目——facet 即条目身份（解析 facet 优先序 Proc > Alias >
/// Ensemble > Object > Builtin 由「单条目」构造性保证，不再靠多表
/// 探查序）。
#[derive(Clone)]
pub(crate) enum CmdEntry {
    Proc(Rc<ProcDef>),
    Builtin(CommandFunc),
    Object(CommandFunc),
    Ensemble(Rc<EnsembleDef>),
    /// import 别名（键恒全限定；值 = 源命令键）。
    Alias(String),
}

impl CmdEntry {
    pub(crate) fn as_proc(&self) -> Option<&Rc<ProcDef>> {
        match self {
            CmdEntry::Proc(p) => Some(p),
            _ => None,
        }
    }
    pub(crate) fn as_builtin(&self) -> Option<&CommandFunc> {
        match self {
            CmdEntry::Builtin(f) => Some(f),
            _ => None,
        }
    }
    pub(crate) fn as_object(&self) -> Option<&CommandFunc> {
        match self {
            CmdEntry::Object(f) => Some(f),
            _ => None,
        }
    }
    pub(crate) fn as_ensemble(&self) -> Option<&Rc<EnsembleDef>> {
        match self {
            CmdEntry::Ensemble(d) => Some(d),
            _ => None,
        }
    }
    pub(crate) fn as_alias(&self) -> Option<&String> {
        match self {
            CmdEntry::Alias(s) => Some(s),
            _ => None,
        }
    }
    #[allow(dead_code)]
    pub(crate) fn is_proc(&self) -> bool {
        matches!(self, CmdEntry::Proc(_))
    }
    #[allow(dead_code)]
    pub(crate) fn is_builtin(&self) -> bool {
        matches!(self, CmdEntry::Builtin(_))
    }
    #[allow(dead_code)]
    pub(crate) fn is_object(&self) -> bool {
        matches!(self, CmdEntry::Object(_))
    }
    #[allow(dead_code)]
    pub(crate) fn is_ensemble(&self) -> bool {
        matches!(self, CmdEntry::Ensemble(_))
    }
    #[allow(dead_code)]
    pub(crate) fn is_alias(&self) -> bool {
        matches!(self, CmdEntry::Alias(_))
    }
}

/// 键 → (命名空间, 尾名)。全表唯一的拆分律（枚举 split 的单源——
/// `::n1::b` → ("::n1","b")、裸键 "set" → ("::","set")、裸带 :: 的
/// 相对形 "e1::p" → ("::e1","p")；命令键不存在第四种形）。
pub(crate) fn split_ns_tail(key: &str) -> (String, String) {
    match key.strip_prefix("::") {
        Some(rest) => match rest.rfind("::") {
            None => ("::".to_string(), rest.to_string()),
            Some(i) => (format!("::{}", &rest[..i]), rest[i + 2..].to_string()),
        },
        None => match key.rfind("::") {
            Some(i) => (format!("::{}", &key[..i]), key[i + 2..].to_string()),
            None => ("::".to_string(), key.to_string()),
        },
    }
}

/// 统一命令表（见模块注）。
#[derive(Clone)]
pub(crate) struct CommandTable {
    /// X4 物理合并的单一值表：键 = 注册原形（proc 全局裸键 / 命名
    /// 空间限定键；builtin 裸键为主；object/alias 键恒全限定；
    /// ensemble 限定键——各 facet 的键形契约不变，仅存储合体）。
    pub(crate) entries: VarMap<CmdEntry>,
    /// 每命名空间的 Tcl 力学序表（键 = 尾名）。ns 键与
    /// `namespaces` 表的键形一致（"::" / "::n1"）。
    pub(crate) order: FxHashedMap<String, TclTableOwned>,
    /// 表世代：一切解析结果缓存（cmd_cache / CmdSite token）的老化
    /// 代数——任何解析面突变 +1（与旧 `cmd_generation` 同义迁入）。
    pub(crate) generation: u64,
    /// X10（tclsh INST_CONTINUE_SC/BREAK_SC 律，proc-7.3/Bug 729692）：
    /// 循环控制叶（continue/break/return）曾被**任何**注册面（proc
    /// 定义/rename/import/ensemble 注册——note_insert 单漏斗）重定义
    /// 的闩。置位后 op_continue/op_break 运行期按名分派（折叠跳转
    /// 失效——重定义体在运行中的 while 循环内生效，编译期 epoch 检查
    /// 不可达）。interp 生命周期闩（tclsh 的 per-unit epoch 同不回
    /// 落——语义超集：其他 ns 无重定义时分派仍解析回内建，仅多一次
    /// 解析路径）。
    pub(crate) loopctl_redefined: bool,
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
    pub(crate) fn new() -> Self {
        Self {
            entries: VarMap::default(),
            order: FxHashedMap::default(),
            generation: 0,
            loopctl_redefined: false,
            reg_seq: Vec::new(),
            seeded: false,
            seed_ns_seq: FxHashedMap::default(),
        }
    }

    /// 引擎内权威活性律：键（或其 `::` 双形变体）在表在席。
    /// 与旧枚举的 live() 过滤同一律（键形按注册原形记账，双形探测
    /// 是账本时代的兼容面——序表时代键仍在表，活性判定不变）。
    pub(crate) fn is_live(&self, key: &str) -> bool {
        let hit = |k: &str| self.entries.contains_key(k);
        hit(key) || (key.starts_with("::") && hit(&key[2..])) || hit(&format!("::{}", key))
    }

    /// 统一条目读取（facet 分岔单源——旧五表探查链的合并面）。
    #[inline]
    pub(crate) fn entry_get(&self, k: &str) -> Option<&CmdEntry> {
        self.entries.get(k)
    }

    // ── Proc facet（X4 机械映射：旧 procs 子表的 op 面）────────────

    #[inline]
    pub(crate) fn proc_contains(&self, k: &str) -> bool {
        matches!(self.entries.get(k), Some(CmdEntry::Proc(_)))
    }

    #[inline]
    pub(crate) fn proc_get(&self, k: &str) -> Option<&Rc<ProcDef>> {
        match self.entries.get(k) {
            Some(CmdEntry::Proc(p)) => Some(p),
            _ => None,
        }
    }

    #[inline]
    pub(crate) fn proc_get_mut(&mut self, k: &str) -> Option<&mut Rc<ProcDef>> {
        match self.entries.get_mut(k) {
            Some(CmdEntry::Proc(p)) => Some(p),
            _ => None,
        }
    }

    /// proc 注册/重定义：**整条目替换**（旧五表时代 proc 定义先摘
    /// 内建/ensemble/alias 同键条目再插 proc——X4 后单条目天然互斥，
    /// 覆写即换 facet，序面同「重建」律）。返回旧 **Proc** 载荷（仅
    /// 当旧条目是 proc——proc.rs 的 note_new/note_reinsert 分岔键）。
    #[inline]
    pub(crate) fn proc_insert(
        &mut self,
        k: impl Into<String>,
        v: Rc<ProcDef>,
    ) -> Option<Rc<ProcDef>> {
        match self.entries.insert(k.into(), CmdEntry::Proc(v)) {
            Some(CmdEntry::Proc(old)) => Some(old),
            Some(_) => None,
            None => None,
        }
    }

    /// 仅摘 Proc 条目（他 facet 条目原样保留并回 None——旧
    /// procs.remove 对非 proc 键回 None 的机械映射）。
    #[inline]
    pub(crate) fn proc_remove(&mut self, k: &str) -> Option<Rc<ProcDef>> {
        if matches!(self.entries.get(k), Some(CmdEntry::Proc(_))) {
            match self.entries.remove(k) {
                Some(CmdEntry::Proc(p)) => Some(p),
                _ => unreachable!("facet 探测后条目形变"),
            }
        } else {
            None
        }
    }

    #[inline]
    pub(crate) fn proc_iter(&self) -> impl Iterator<Item = (&String, &Rc<ProcDef>)> {
        self.entries
            .iter()
            .filter_map(|(k, e)| e.as_proc().map(|p| (k, p)))
    }

    #[inline]
    pub(crate) fn proc_keys(&self) -> impl Iterator<Item = &String> {
        self.entries
            .iter()
            .filter_map(|(k, e)| e.as_proc().map(|_| k))
    }

    #[inline]
    pub(crate) fn proc_values(&self) -> impl Iterator<Item = &Rc<ProcDef>> {
        self.entries.iter().filter_map(|(_, e)| e.as_proc())
    }

    /// 只摘本 facet（他 facet 条目原样保留——旧 procs.retain 的机械
    /// 映射：闭包只对 proc 载荷求值）。
    #[inline]
    pub(crate) fn proc_retain(&mut self, mut f: impl FnMut(&String, &Rc<ProcDef>) -> bool) {
        self.entries.retain(|k, e| match e {
            CmdEntry::Proc(p) => f(k, p),
            _ => true,
        });
    }

    #[inline]
    #[allow(dead_code)]
    pub(crate) fn proc_clear(&mut self) {
        self.entries.retain(|_, e| !e.is_proc());
    }

    // ── Builtin facet ────────────────────────────────────────────────

    #[inline]
    pub(crate) fn builtin_contains(&self, k: &str) -> bool {
        matches!(self.entries.get(k), Some(CmdEntry::Builtin(_)))
    }

    /// CommandFunc 是 fn 指针（Copy）——值返回（热径零间接）。
    #[inline]
    pub(crate) fn builtin_get(&self, k: &str) -> Option<CommandFunc> {
        match self.entries.get(k) {
            Some(CmdEntry::Builtin(f)) => Some(*f),
            _ => None,
        }
    }

    /// 整条目替换；回旧 **Builtin** 载荷（registry 的 is_none 记序键）。
    #[inline]
    pub(crate) fn builtin_insert(
        &mut self,
        k: impl Into<String>,
        v: CommandFunc,
    ) -> Option<CommandFunc> {
        match self.entries.insert(k.into(), CmdEntry::Builtin(v)) {
            Some(CmdEntry::Builtin(old)) => Some(old),
            _ => None,
        }
    }

    #[inline]
    pub(crate) fn builtin_remove(&mut self, k: &str) -> Option<CommandFunc> {
        if matches!(self.entries.get(k), Some(CmdEntry::Builtin(_))) {
            match self.entries.remove(k) {
                Some(CmdEntry::Builtin(f)) => Some(f),
                _ => unreachable!("facet 探测后条目形变"),
            }
        } else {
            None
        }
    }

    #[inline]
    pub(crate) fn builtin_keys(&self) -> impl Iterator<Item = &String> {
        self.entries
            .iter()
            .filter_map(|(k, e)| e.as_builtin().map(|_| k))
    }

    #[inline]
    #[allow(dead_code)]
    pub(crate) fn builtin_len(&self) -> usize {
        self.entries.values().filter(|e| e.is_builtin()).count()
    }

    #[inline]
    #[allow(dead_code)]
    pub(crate) fn builtin_clear(&mut self) {
        self.entries.retain(|_, e| !e.is_builtin());
    }

    // ── Object facet ─────────────────────────────────────────────────

    #[inline]
    pub(crate) fn object_contains(&self, k: &str) -> bool {
        matches!(self.entries.get(k), Some(CmdEntry::Object(_)))
    }

    #[inline]
    pub(crate) fn object_get(&self, k: &str) -> Option<CommandFunc> {
        match self.entries.get(k) {
            Some(CmdEntry::Object(f)) => Some(*f),
            _ => None,
        }
    }

    #[inline]
    pub(crate) fn object_insert(
        &mut self,
        k: impl Into<String>,
        v: CommandFunc,
    ) -> Option<CommandFunc> {
        match self.entries.insert(k.into(), CmdEntry::Object(v)) {
            Some(CmdEntry::Object(old)) => Some(old),
            _ => None,
        }
    }

    #[inline]
    pub(crate) fn object_remove(&mut self, k: &str) -> Option<CommandFunc> {
        if matches!(self.entries.get(k), Some(CmdEntry::Object(_))) {
            match self.entries.remove(k) {
                Some(CmdEntry::Object(f)) => Some(f),
                _ => unreachable!("facet 探测后条目形变"),
            }
        } else {
            None
        }
    }

    #[inline]
    pub(crate) fn object_keys(&self) -> impl Iterator<Item = &String> {
        self.entries
            .iter()
            .filter_map(|(k, e)| e.as_object().map(|_| k))
    }

    #[inline]
    #[allow(dead_code)]
    pub(crate) fn object_clear(&mut self) {
        self.entries.retain(|_, e| !e.is_object());
    }

    // ── Ensemble facet ───────────────────────────────────────────────

    #[inline]
    pub(crate) fn ensemble_contains(&self, k: &str) -> bool {
        matches!(self.entries.get(k), Some(CmdEntry::Ensemble(_)))
    }

    #[inline]
    pub(crate) fn ensemble_get(&self, k: &str) -> Option<&Rc<EnsembleDef>> {
        match self.entries.get(k) {
            Some(CmdEntry::Ensemble(d)) => Some(d),
            _ => None,
        }
    }

    #[inline]
    pub(crate) fn ensemble_get_mut(&mut self, k: &str) -> Option<&mut Rc<EnsembleDef>> {
        match self.entries.get_mut(k) {
            Some(CmdEntry::Ensemble(d)) => Some(d),
            _ => None,
        }
    }

    #[inline]
    pub(crate) fn ensemble_insert(
        &mut self,
        k: impl Into<String>,
        v: Rc<EnsembleDef>,
    ) -> Option<Rc<EnsembleDef>> {
        match self.entries.insert(k.into(), CmdEntry::Ensemble(v)) {
            Some(CmdEntry::Ensemble(old)) => Some(old),
            _ => None,
        }
    }

    #[inline]
    pub(crate) fn ensemble_remove(&mut self, k: &str) -> Option<Rc<EnsembleDef>> {
        if matches!(self.entries.get(k), Some(CmdEntry::Ensemble(_))) {
            match self.entries.remove(k) {
                Some(CmdEntry::Ensemble(d)) => Some(d),
                _ => unreachable!("facet 探测后条目形变"),
            }
        } else {
            None
        }
    }

    #[inline]
    pub(crate) fn ensemble_keys(&self) -> impl Iterator<Item = &String> {
        self.entries
            .iter()
            .filter_map(|(k, e)| e.as_ensemble().map(|_| k))
    }

    #[inline]
    pub(crate) fn ensemble_retain(&mut self, mut f: impl FnMut(&String, &Rc<EnsembleDef>) -> bool) {
        self.entries.retain(|k, e| match e {
            CmdEntry::Ensemble(d) => f(k, d),
            _ => true,
        });
    }

    #[inline]
    #[allow(dead_code)]
    pub(crate) fn ensemble_clear(&mut self) {
        self.entries.retain(|_, e| !e.is_ensemble());
    }

    // ── Alias facet（import_aliases）────────────────────────────────

    #[inline]
    pub(crate) fn alias_contains(&self, k: &str) -> bool {
        matches!(self.entries.get(k), Some(CmdEntry::Alias(_)))
    }

    #[inline]
    pub(crate) fn alias_get(&self, k: &str) -> Option<&String> {
        match self.entries.get(k) {
            Some(CmdEntry::Alias(s)) => Some(s),
            _ => None,
        }
    }

    /// 整条目替换；回旧 **Alias** 载荷。
    #[inline]
    pub(crate) fn alias_insert(&mut self, k: impl Into<String>, v: String) -> Option<String> {
        match self.entries.insert(k.into(), CmdEntry::Alias(v)) {
            Some(CmdEntry::Alias(old)) => Some(old),
            _ => None,
        }
    }

    #[inline]
    pub(crate) fn alias_remove(&mut self, k: &str) -> Option<String> {
        if matches!(self.entries.get(k), Some(CmdEntry::Alias(_))) {
            match self.entries.remove(k) {
                Some(CmdEntry::Alias(s)) => Some(s),
                _ => unreachable!("facet 探测后条目形变"),
            }
        } else {
            None
        }
    }

    #[inline]
    pub(crate) fn alias_iter(&self) -> impl Iterator<Item = (&String, &String)> {
        self.entries.iter().filter_map(|(k, e)| match e {
            CmdEntry::Alias(s) => Some((k, s)),
            _ => None,
        })
    }

    #[inline]
    pub(crate) fn alias_keys(&self) -> impl Iterator<Item = &String> {
        self.entries
            .iter()
            .filter_map(|(k, e)| e.as_alias().map(|_| k))
    }

    #[inline]
    pub(crate) fn alias_retain(&mut self, mut f: impl FnMut(&String, &String) -> bool) {
        self.entries.retain(|k, e| match e {
            CmdEntry::Alias(s) => f(k, s),
            _ => true,
        });
    }

    #[inline]
    #[allow(dead_code)]
    pub(crate) fn alias_clear(&mut self) {
        self.entries.retain(|_, e| !e.is_alias());
    }

    /// 统一命令类型查询（ARCH-TODO X4/X5）：单源解析 `name` 的真实命令
    /// 身份（`proc`/`import`/`ensemble`/`object`/`privateObject`/`alias`/
    /// `interp`/`zlibStream`/`coroutine`/`native`），供 `info cmdtype`
    /// 直接委托，不再在命令层手拼多表探查链。
    pub(crate) fn resolve_cmd_type(interp: &super::Interp, name: &str) -> Option<&'static str> {
        use super::commands::namespace::{
            ens_family_subs, qualify, resolve_command_common, CmdFacet,
        };
        if let Some((key, facet)) = resolve_command_common(interp, name) {
            let kind = match facet {
                CmdFacet::Proc => "proc",
                CmdFacet::Alias => "import",
                CmdFacet::Ensemble => "ensemble",
                CmdFacet::Object => "object",
                CmdFacet::Builtin => {
                    let bare = key.trim_start_matches("::");
                    let fq = if key.starts_with("::") {
                        key.clone()
                    } else {
                        format!("::{}", key)
                    };
                    let in_map = |contains: &dyn Fn(&str) -> bool| {
                        contains(&key) || contains(bare) || contains(&fq)
                    };
                    if in_map(&|k| {
                        interp.aliases.contains_key(k) || interp.sub.cross_aliases.contains_key(k)
                    }) {
                        "alias"
                    } else if in_map(&|k| interp.sub.interp_path_names.contains_key(k)) {
                        "interp"
                    } else if in_map(&|k| interp.zlib.zlib_streams.contains_key(k)) {
                        "zlibStream"
                    } else if in_map(&|k| interp.coro.coroutines.contains_key(k)) {
                        "coroutine"
                    } else {
                        let leaf = key.rsplit("::").next().unwrap_or(key.as_str());
                        if ens_family_subs(leaf).is_some() {
                            "ensemble"
                        } else {
                            "native"
                        }
                    }
                }
            };
            return Some(kind);
        }
        let cur_ns = interp
            .syms
            .borrow()
            .get(interp.current_namespace)
            .to_string();
        let fq = qualify(&cur_ns, name);
        if crate::interp::object_system::has_virtual_my_owner(interp, &fq) {
            return Some("privateObject");
        }
        None
    }

    /// 注册漏斗：键新入任一子表后调（旧 note_new_command 的序面）。
    /// 尾名 **摘链 + 桶头重插**——在席保位（尾名不在表 = 纯新插）；
    /// 删后重建 / 跨子表重注册换位（桶头）。与旧账本重放的
    /// dedup-to-last 喂序生成的桶布局逐位一致（单测钉形）。
    pub(crate) fn note_insert(&mut self, key: &str) {
        if !self.seeded {
            self.reg_seq.push(key.to_string());
        } else {
            // X10（INST_CONTINUE_SC 律——见 loopctl_redefined 字注）。
            // **post-seed 才置闩**：boot 种子序列本身含
            // continue/break/return（内建 = canonical 本体，非重定义）
            // ——开机置闩会让一切折叠 continue 永远走分派（workspace
            // 套件热循环面慢 10x 的根因）。
            let (_, tail) = split_ns_tail(key);
            if matches!(tail.as_str(), "continue" | "break" | "return") {
                self.loopctl_redefined = true;
            }
        }
        let (ns, tail) = split_ns_tail(key);
        let table = self.order.entry(ns).or_default();
        table.insert_find(&tail, ());
    }

    /// 重定义漏斗（`tclBasic.c:Tcl_CreateObjCommand`，ARCH-TODO N4.3）：
    /// 同名 proc 重定义在 Tcl 中先删旧哈希条目再于桶头新建，使被重定义
    /// 命令移至同桶首位（`proc a1; proc ii; proc a1` → `a1` 排 `ii` 前）。
    pub(crate) fn note_reinsert(&mut self, key: &str) {
        let (ns, tail) = split_ns_tail(key);
        let table = self.order.entry(ns).or_default();
        table.delete(&tail);
        table.insert_find(&tail, ());
    }

    /// 注销漏斗：键出子表后调。四表全死（含 `::` 双形变体）才摘链
    /// ——影子残留（proc 覆写 builtin 后 proc 被摘、builtin 仍在）
    /// 期间尾名保持可枚举，与旧枚举的活性过滤逐位同律。
    pub(crate) fn note_delete(&mut self, key: &str) {
        if !self.is_live(key) {
            let (ns, tail) = split_ns_tail(key);
            if let Some(table) = self.order.get_mut(&ns) {
                table.delete(&tail);
            }
        }
    }

    /// 表序枚举：某命名空间的活命令尾名，Tcl 迭代序（桶 0..N 链
    /// 头→尾）。ns 无表 = 空序。命名空间注销面（namespace delete）
    /// 经 note_delete 逐键摘链——序表只剩活键，无账本时代的墓碑。
    /// 注册序账的只读借用（种子序重排的输入面——见 reg_seq 字段注）。
    #[allow(dead_code)]
    pub(crate) fn registration_sequence(&self) -> &[String] {
        &self.reg_seq
    }

    /// 种子灌毕后的账面清空（reseed_order 自带；seed 序重排需先只读
    /// 取账再灌，故单独暴露）。
    pub(crate) fn drain_registration_sequence(&mut self) -> Vec<String> {
        std::mem::take(&mut self.reg_seq)
    }

    pub(crate) fn order_tails(&self, ns: &str) -> Vec<&str> {
        match self.order.get(ns) {
            Some(t) => t.iteration_order_keys(),
            None => Vec::new(),
        }
    }

    /// 种子：按给定键序列**重建**各 ns 序表（fresh 表逐键 insert_find
    /// ——与对同序列做 tcl_order 重放生成的桶布局逐位一致；启动期
    /// 一次性，canonical 名的 tclsh 注册序由此灌入）。
    pub(crate) fn reseed_order<I: IntoIterator<Item = String>>(&mut self, seq: I) {
        self.order = FxHashedMap::default();
        self.seed_ns_seq = FxHashedMap::default();
        for key in seq {
            let (ns, tail) = split_ns_tail(&key);
            self.seed_ns_seq
                .entry(ns.clone())
                .or_default()
                .push(tail.clone());
            let table = self.order.entry(ns).or_default();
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
    pub(crate) fn prune_order_replay(&mut self, keys: &[String]) {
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
            let pruned_tails: Vec<String> = pruned.remove(&ns).unwrap_or_default();
            let seeded: FxHashedSet<String> = self
                .seed_ns_seq
                .get(&ns)
                .map(|seq| seq.iter().cloned().collect())
                .unwrap_or_default();
            // 现存表里种子外的键（post-seed 注册）按当前桶序尾随；
            // 摘除键排除在重灌面之外（表残键不因「种子外」回流）。
            let post: Vec<String> = self
                .order
                .get(&ns)
                .map(|t| {
                    t.iteration_order_keys()
                        .into_iter()
                        .map(String::from)
                        .filter(|tail| !seeded.contains(tail) && !pruned_tails.contains(tail))
                        .collect()
                })
                .unwrap_or_default();
            // 输入律与旧枚举同构：账本残序 − 摘除键 → **活性过滤** →
            // 重放（旧枚举的 live() 过滤在重放前——死键不进重放输入，
            // 里程碑因此不同）。seed_ns_seq 存尾名；活性按全键双形判。
            let mut input: Vec<String> = Vec::new();
            if let Some(seq) = self.seed_ns_seq.get(&ns) {
                for tail in seq {
                    let full = if ns == "::" {
                        format!("::{}", tail)
                    } else {
                        format!("{}::{}", ns, tail)
                    };
                    if self.is_live(&full) {
                        input.push(tail.clone());
                    }
                }
            }
            let table = self.order.entry(ns.clone()).or_default();
            *table = TclTableOwned::new();
            for tail in &input {
                table.insert_find(tail, ());
            }
            for tail in &post {
                table.insert_find(tail, ());
            }
        }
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
    pub(crate) fn cmd_take(&mut self, src_key: &str) -> Option<CmdEntry> {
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
    pub(crate) fn cmd_link(&mut self, dst_key: &str, entry: CmdEntry) -> crate::error::Result<()> {
        if self.cmd.entries.contains_key(dst_key) {
            crate::interp::commands::list::set_error_code(self, ec::TCL_COMMAND_EXISTS);
            return Err(Error::runtime(
                format!("can't rename to \"{}\": command already exists", dst_key),
                ErrorCode::Generic,
            ));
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
    pub(crate) fn cmd_mutate(&mut self, src_key: &str, dst_key: &str) -> crate::error::Result<()> {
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
            crate::interp::commands::list::set_error_code(self, ec::TCL_COMMAND_EXISTS);
            return Err(Error::runtime(
                format!("can't rename to \"{}\": command already exists", dst_key),
                ErrorCode::Generic,
            ));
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

impl Default for CommandTable {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use crate::interp::Interp;

    /// 表序枚举的序事实（oracle 钉形——judge/probes/cmd_table_order_churn.tcl
    /// 的对拍面冻结为单测；tclsh 9.1.0 实测序）：
    /// - 在席重定义保位；删后重建换位（尾部落表尾段）；
    /// - rename = 摘旧插新（新名落桶头位）；
    /// - ensemble/别名/forget 进出；
    /// - namespace delete 摘链无墓碑。
    #[test]
    fn order_pins_oracle_facts() {
        let script = r#"
            namespace eval ::n1 { proc b {} {}; proc a {} {}; proc c {} {} }
            namespace eval ::n1 { proc b {} {} }
            namespace eval ::n1 { rename b {} }
            namespace eval ::n1 { proc b {} {} }
            namespace eval ::n1 { rename c d }
            namespace eval ::n1 {
                namespace ensemble create -command ::n1::ens -map {s {return S}}
            }
            rename ::n1::ens {}
            namespace eval ::n2 { proc q {} {}; namespace export q }
            namespace eval ::n1 { namespace import ::n2::q }
            namespace eval ::n1 { namespace forget ::n2::q }
            namespace eval ::n3 { proc p1 {} {}; proc p2 {} {} }
            namespace delete ::n3
            proc ::top1 {} {}
        "#;
        let mut interp = Interp::new();
        interp.eval(script).unwrap();
        let tails = |interp: &Interp, ns: &str| -> Vec<String> {
            interp
                .cmd
                .order_tails(ns)
                .into_iter()
                .map(String::from)
                .collect()
        };
        // oracle 实测序（churn 探针段 9：rename 后 d 落桶头位）。
        assert_eq!(tails(&interp, "::n1"), ["d", "a", "b"]);
        // 注销面：序表无墓碑；别名 forget 后无残留。
        assert!(!tails(&interp, "::n3").contains(&"p1".to_string()));
        assert!(!tails(&interp, "::n1").contains(&"ens".to_string()));
        assert!(!tails(&interp, "::n1").contains(&"q".to_string()));
        // 活性律：四表全死才失活（:: 双形同律）。
        assert!(interp.cmd.is_live("::n1::b"));
        assert!(interp.cmd.is_live("::top1"));
        assert!(!interp.cmd.is_live("::n3::p1"));
        assert!(!interp.cmd.is_live("::n1::ens"));
        // 种子序（boot 面）：:: 表的桶序 = tclsh `info commands` 顶层
        // 枚举（oracle 9.1.0 实测逐字节——judge topcmds/tclns 探针的
        // 序面对；桶序非插入序，头部为 tell socket subst …）。
        let glob = tails(&interp, "::");
        let canon: Vec<&str> = glob.iter().map(|s| s.as_str()).collect();
        // oracle 序头钉形的管辖面 = 完整注册集：`socket` 挂
        // `#[cfg(feature = "net")]`，embedded 组合缺席 → 桶头自然偏移
        // （2026-12-06 合并验收实证：该钉形在 embedded 曾误红）。
        #[cfg(feature = "net")]
        assert!(
            canon.starts_with(&["tell", "socket", "subst", "open"][..]),
            ":: 桶序头部 = {:?}（oracle 实测头 tell socket subst open）",
            &canon[..canon.len().min(8)]
        );
        let _ = canon;
        assert!(canon.contains(&"set"));
        // :: 面集合 = `info commands` 列出面（oracle 逐字节——judge
        // cmds/topcmds 对拍；CLI 文件模式 drop_stdin_history 后 116，
        // 库内 Interp::new 带交互面 history 族 118——同构异载荷）。
        let listed: Vec<String> = interp
            .eval("lsort [info commands]")
            .unwrap()
            .as_str()
            .split_whitespace()
            .map(String::from)
            .collect();
        let mut a: Vec<&str> = canon.clone();
        let mut b: Vec<&str> = listed.iter().map(|s| s.as_str()).collect();
        a.sort();
        b.sort();
        assert_eq!(a, b, ":: 序表面 = info commands 列出面");
    }

    /// 序表 vs 枚举集合的体检：序表项必须全部通过枚举 kind 律
    /// （列出面一致）——抓漏斗漏钩（order 有、表无 = 幽灵）。
    #[test]
    fn order_table_has_no_ghosts() {
        let mut interp = Interp::new();
        interp.eval("proc zz {} {}").unwrap();
        let listed: Vec<String> = interp
            .eval("lsort [info commands]")
            .unwrap()
            .as_str()
            .split_whitespace()
            .map(String::from)
            .collect();
        let raw: Vec<String> = interp
            .cmd
            .order_tails("::")
            .into_iter()
            .map(String::from)
            .collect();
        for t in &raw {
            let full = format!("::{}", t);
            let ok = interp.cmd.proc_contains(t)
                || interp.cmd.proc_contains(&full)
                || interp.cmd.alias_contains(&full)
                || interp.cmd.ensemble_contains(&full)
                || interp.cmd.builtin_contains(t)
                || interp.cmd.builtin_contains(&full)
                || interp.cmd.object_contains(&full);
            assert!(ok, ":: 序表幽灵项：{}（全表无）", t);
        }
        // 列出面 ⊆ 序表面（裸 pattern 的列出形 = 尾名；除 ns 内合成面
        // my/myclass）。
        for l in &listed {
            let bare = l.trim_start_matches("::").to_string();
            assert!(
                raw.contains(&bare),
                "列出面缺序表项：{}（序表 {} 项）",
                l,
                raw.len()
            );
        }
    }

    /// 注册序账（种子输入面）：boot 后 drain 恒空（post-seed 注册不
    /// 入账——与退役的全生命周期 command_order 账本的本质区别）。
    #[test]
    fn registration_sequence_empty_after_seed() {
        let mut interp = Interp::new();
        assert!(interp.cmd.registration_sequence().is_empty());
        interp.eval("proc zz {} {}").unwrap();
        assert!(interp.cmd.registration_sequence().is_empty());
        assert!(interp.cmd.is_live("::zz"));
    }

    /// X4 合并不变式 battery：覆盖注册/遮蔽/rename/hide/expose/import/
    /// forget/ensemble/oo/coroutine/unknown/namespace delete 的脚本
    /// battery，逐 interp 验证「entries 同键恰一条目」（物理构造保证）
    /// 与「活性律 = 序表律」一致（entries 全员 live；live 键全在
    /// entries——含 :: 双形）。合并前本测试枚举五表双 facet（实证：
    /// 五咽喉互斥，无同键多 facet 状态）。
    #[test]
    fn probe_dual_facet_keys() {
        // 依赖成组的片段各自一个 fresh Interp（set/unset 遮蔽会破坏
        // oo 内部的单参 set 调用，不能与 oo 组共 interp）。
        let groups: Vec<(&str, &str)> = vec![
            (
                "遮蔽面",
                r#"
                proc set {a b} { return "shadowed $a $b" }
                proc ::unset {x} { return "u $x" }
                proc unknown {args} { return "u" }
                proc ::unknown {args} { return "u2" }
                rename unknown {}
                proc dup {a} { return $a }
                proc dup {a} { return $a }
                proc objname {} {}
                rename objname {}
                proc ::oo::ObjShadow {} { return x }
            "#,
            ),
            (
                "rename/import/ensemble 面",
                r#"
                proc p1 {} {}
                rename p1 p2
                proc q1 {} {}
                namespace eval ::n1 { proc p1 {} {} }
                namespace eval ::n1 { namespace ensemble create -command ::n1::ens -map {s {return S}} }
                namespace eval ::n1 { namespace export p1 }
                namespace eval ::n2 { proc q1 {} {}; namespace export q1 }
                namespace eval ::n1 { namespace import ::n2::q1 }
                namespace eval ::n1 { namespace forget ::n2::q1 }
                namespace eval ::n3 { proc gone {} {} }
                namespace delete ::n3
            "#,
            ),
            (
                "oo 面",
                r#"
                oo::class create ::ooN::C { method m1 {} { return 1 } }
                ::ooN::C create o1
                oo::copy o1 o2
                rename o2 o3
                o3 destroy
                ::ooN::C create o4
                o4 destroy
            "#,
            ),
            (
                "coroutine 面",
                r#"
                proc gen {} { yield; return done }
                coroutine cor1 gen
                cor1
                catch { rename cor1 {} }
            "#,
            ),
            (
                "interp hide/expose 面",
                r#"
                interp create child
                child eval { proc pp {} { return 1 } }
                child eval { rename pp qq }
                interp hide child qq
                interp expose child qq
                child eval { qq }
                interp delete child
            "#,
            ),
            (
                "proc/object 互相覆盖面",
                r#"
                oo::class create ::Ko { method m {} { return m } }
                ::Ko create ox
                proc ox {} { return px }
                proc p9 {} { return p9 }
                catch { ::Ko create p9 }
            "#,
            ),
        ];
        let mut failed: Vec<String> = Vec::new();
        for (label, script) in &groups {
            let mut interp = Interp::new();
            if let Err(e) = interp.eval(script) {
                failed.push(format!("{}: {}", label, e));
            }
            // entries 同键恰一条目（单 VarMap 构造性保证——此断言只钉
            // 活性律的一致面：entries 全员 live、live 键全在 entries）。
            for k in interp.cmd.entries.keys() {
                assert!(
                    interp.cmd.is_live(k),
                    "[{}] entries 键 {} 失活（活性律断裂）",
                    label,
                    k
                );
            }
            for t in interp.cmd.order_tails("::") {
                let full = format!("::{}", t);
                assert!(
                    interp.cmd.is_live(&full) || interp.cmd.is_live(t),
                    "[{}] 序表项 ::{} 无 entries 残体（幽灵）",
                    label,
                    t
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
