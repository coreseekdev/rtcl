//! 统一命令表（ARCH-TODO §5 step-2 / B1-a，2026-12-06）。
//!
//! 一个解释器一张命令表：值存储（procs / commands / ensembles /
//! import_aliases 四张子表——kind 面的分立保留，§5 的 CmdEntry 物理合并
//! 是后续融合面）+ **每命名空间一张 Tcl 力学增量序表**（键 = 命令尾名，
//! [`TclTableOwned`]——insert_find 保位 / 删除原位摘链 / 槽位回收，
//! B1 止血验证过的机制先例）+ 表世代计数（cmd_cache 的解析缓存老化代数）。
//!
//! **权威面**（本步落定的契约）：
//! - 注册/定义/rename/ensemble/import/expose 的**一切写入**经
//!   [`CommandTable::note_insert`]（键入任一子表即记序）；一切注销经
//!   [`CommandTable::note_delete`]（键四表全死才摘链——影子残留仍在表
//!   时保位，与旧枚举 live() 过滤逐位同律）。
//! - `info commands` / `info procs` 的枚举序 = 本表的表序
//!   （[`CommandTable::order_tails`]）——tclsh 的命名空间表本就按尾名
//!   散列（namespace.n），每 ns 一张序表即其精确同构；旧
//!   `command_order` 账本 + `tcl_order` 重放随读路径切换退役。
//! - 序语义 = Tcl 哈希力学：在席重定义保位（insert_find 找到即返）；
//!   删后重建换位（桶头）；跨子表重注册（影子键 proc→builtin 覆写）
//!   同「重建」换位——与旧重放的 dedup-to-last 喂序逐位一致（两者对
//!   同一注册史生成同一桶布局，单测 [`tests::order_matches_replay`] 钉）。
//!
//! 种子序：`TCL_INIT_CMD_ORDER` 保留**序**的职责（canonical 名按
//! tclsh 注册序灌入表）——白名单职责已随 A1 退役；[`Interp::seed_command_order`]
//! 把同一目标序列灌入旧账本与本表（读路径切换后只剩本表）。

use super::tclhash::TclTableOwned;
use super::varmap::{FxHashedMap, VarMap};
use super::{EnsembleDef, ProcDef, Rc};
use crate::command::CommandFunc;
use std::collections::HashMap;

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
pub(crate) struct CommandTable {
    /// 用户 proc（全局裸键 / 命名空间限定键——注册原形键）。
    pub(crate) procs: VarMap<Rc<ProcDef>>,
    /// 内建与注册命令（裸键为主；拆分族/oo 对象等限定键）。
    pub(crate) commands: VarMap<CommandFunc>,
    /// ensemble 定义（限定键）。
    pub(crate) ensembles: VarMap<Rc<EnsembleDef>>,
    /// import 别名（键恒全限定；值 = 源命令键）。
    pub(crate) import_aliases: HashMap<String, String>,
    /// 每命名空间的 Tcl 力学序表（键 = 尾名）。ns 键与
    /// `namespaces` 表的键形一致（"::" / "::n1"）。
    pub(crate) order: FxHashedMap<String, TclTableOwned>,
    /// 表世代：一切解析结果缓存（cmd_cache / CmdSite token）的老化
    /// 代数——任何解析面突变 +1（与旧 `cmd_generation` 同义迁入）。
    pub(crate) generation: u64,
}

impl CommandTable {
    pub(crate) fn new() -> Self {
        Self {
            procs: VarMap::default(),
            commands: VarMap::default(),
            ensembles: VarMap::default(),
            import_aliases: HashMap::default(),
            order: FxHashedMap::default(),
            generation: 0,
        }
    }

    /// 引擎内权威活性律：键（或其 `::` 双形变体）在任一子表在席。
    /// 与旧枚举的 live() 过滤同一律（键形按注册原形记账，双形探测
    /// 是账本时代的兼容面——序表时代键仍在四子表，活性判定不变）。
    pub(crate) fn is_live(&self, key: &str) -> bool {
        let hit = |k: &str| {
            self.procs.contains_key(k)
                || self.import_aliases.contains_key(k)
                || self.ensembles.contains_key(k)
                || self.commands.contains_key(k)
        };
        hit(key)
            || (key.starts_with("::") && hit(&key[2..]))
            || hit(&format!("::{}", key))
    }

    /// 注册漏斗：键新入任一子表后调（旧 note_new_command 的序面）。
    /// 尾名 **摘链 + 桶头重插**——在席保位（尾名不在表 = 纯新插）；
    /// 删后重建 / 跨子表重注册换位（桶头）。与旧账本重放的
    /// dedup-to-last 喂序生成的桶布局逐位一致（单测钉形）。
    pub(crate) fn note_insert(&mut self, key: &str) {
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
        for key in seq {
            let (ns, tail) = split_ns_tail(&key);
            let table = self.order.entry(ns).or_default();
            table.insert_find(&tail, ());
        }
    }
}

impl Default for CommandTable {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interp::Interp;

    /// 旧账本枚举（live 过滤 + dedup-to-last + per-ns 切分 + tcl_order
    /// 重放）——序表等价性的对照基准（切读前的旧路径）。
    fn legacy_order(interp: &Interp, ns: &str) -> Vec<String> {
        let live = |key: &str| -> bool { interp.cmd.is_live(key) };
        let mut seen: FxHashedMap<&str, usize> = FxHashedMap::default();
        for (i, key) in interp.command_order.iter().enumerate() {
            if live(key) {
                seen.insert(key.as_str(), i);
            }
        }
        let mut tails: Vec<String> = Vec::new();
        for (i, key) in interp.command_order.iter().enumerate() {
            if seen.get(key.as_str()) != Some(&i) {
                continue;
            }
            let (kns, tail) = split_ns_tail(key);
            if kns == ns {
                tails.push(tail);
            }
        }
        crate::interp::tclhash::tcl_order(tails.iter().map(|t| t.as_str()))
            .into_iter()
            .map(String::from)
            .collect()
    }

    /// 序表枚举 == 旧重放枚举（同注册史同桶布局）——churn 矩阵：
    /// 定义/重定义/删除重建/rename/ensemble/import/forget/oo 对象/
    /// coroutine/namespace delete/hide-expose。
    #[test]
    fn order_matches_replay() {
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
            oo::class create ::K
            set o [::K new]
            coroutine cr1 apply {{} {yield 1; return 2}}
            cr1
            proc ::top1 {} {}
            proc top2 {} {}
            rename top2 {}
            proc top2 {} {}
        "#;
        let mut interp = Interp::new();
        interp.eval(script).unwrap();
        for ns in ["::", "::n1", "::n2", "::K", "::oo"] {
            let legacy = legacy_order(&interp, ns);
            let table: Vec<String> = interp
                .cmd
                .order_tails(ns)
                .into_iter()
                .map(String::from)
                .collect();
            assert_eq!(
                table,
                legacy,
                "ns {ns}: 表序与旧重放序分歧（表 {table:?} vs 重放 {legacy:?}）"
            );
        }
        // 注销面：序表无墓碑（旧账本有，活性过滤抹平）。
        assert!(!interp.cmd.order_tails("::n3").contains(&"p1"));
        assert!(interp.cmd.is_live("::n1::b"));
        assert!(!interp.cmd.is_live("::n3::p1"));
    }
}
