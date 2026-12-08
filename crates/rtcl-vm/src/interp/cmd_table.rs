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
use super::varmap::{FxHashedMap, FxHashedSet, VarMap};
use super::{EnsembleDef, ProcDef, Rc};
use crate::command::CommandFunc;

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
    /// 内建与注册命令（裸键为主；拆分族等限定键）。
    pub(crate) commands: VarMap<CommandFunc>,
    /// OO 对象/类命令（X5 facet 迁移，2026-12-07）：键恒全限定
    /// （`::oo::class` / 用户类 `::C` / 对象 `::oo::ObjN`）——`info
    /// cmdtype` 回 `object` 的那一族（oracle tclOO 律：对象命令 =
    /// 命令表一等条目，仅 facet/标签异）。裸名解析走全局回退双形
    /// 探测（resolve_command_common ③），注册端不再双键灌表。
    pub(crate) objects: VarMap<CommandFunc>,
    /// ensemble 定义（限定键）。
    pub(crate) ensembles: VarMap<Rc<EnsembleDef>>,
    /// import 别名（键恒全限定；值 = 源命令键）。X15/D1：std SipHash
    /// → FxHash（fast-hash 纪律——clippy.toml 禁 std HashMap 面；
    /// import_aliases 的解析热径每次命令分派两探）。
    pub(crate) import_aliases: FxHashedMap<String, String>,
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
            procs: VarMap::default(),
            commands: VarMap::default(),
            objects: VarMap::default(),
            ensembles: VarMap::default(),
            import_aliases: FxHashedMap::default(),
            order: FxHashedMap::default(),
            generation: 0,
            loopctl_redefined: false,
            reg_seq: Vec::new(),
            seeded: false,
            seed_ns_seq: FxHashedMap::default(),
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
                || self.objects.contains_key(k)
                || self.commands.contains_key(k)
        };
        hit(key)
            || (key.starts_with("::") && hit(&key[2..]))
            || hit(&format!("::{}", key))
    }

    /// 统一命令类型查询（ARCH-TODO X4/X5）：单源解析 `name` 的真实命令
    /// 身份（`proc`/`import`/`ensemble`/`object`/`privateObject`/`alias`/
    /// `interp`/`zlibStream`/`coroutine`/`native`），供 `info cmdtype`
    /// 直接委托，不再在命令层手拼多表探查链。
    pub(crate) fn resolve_cmd_type(interp: &super::Interp, name: &str) -> Option<&'static str> {
        use super::commands::namespace::{ens_family_subs, qualify, resolve_command_common, CmdFacet};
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
                        interp.aliases.contains_key(k) || interp.cross_aliases.contains_key(k)
                    }) {
                        "alias"
                    } else if in_map(&|k| interp.interp_path_names.contains_key(k)) {
                        "interp"
                    } else if in_map(&|k| interp.zlib_streams.contains_key(k)) {
                        "zlibStream"
                    } else if in_map(&|k| interp.coroutines.contains_key(k)) {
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
        let cur_ns = interp.syms.borrow().get(interp.current_namespace).to_string();
        let fq = qualify(&cur_ns, name);
        if interp.oo.resolve_virtual_my_owner(&fq).is_some() {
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
            let ok = interp.cmd.procs.contains_key(t)
                || interp.cmd.procs.contains_key(&full)
                || interp.cmd.import_aliases.contains_key(&full)
                || interp.cmd.ensembles.contains_key(&full)
                || interp.cmd.commands.contains_key(t)
                || interp.cmd.commands.contains_key(&full);
            assert!(ok, ":: 序表幽灵项：{}（四表全无）", t);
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
}
