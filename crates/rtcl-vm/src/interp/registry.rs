//! Command registry — single-source command table, built-in registration, and
//! CmdId dispatch.

use super::eval;
use super::{Interp, InvalidationReason};
use crate::command::{CommandCategory, CommandFunc, CommandMeta};
use crate::error::{Error, ErrorCode, Result};
use crate::value::Value;
use rtcl_parser::CmdId;

use super::commands::*;
use CommandCategory::*;

fn data_lines(text: &'static str) -> impl Iterator<Item = &'static str> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
}

/// tclsh 9.1.0's command-table registration order, stored in
/// `data/init_cmd_order.txt` and parsed once (order only; names absent
/// from the current feature build are skipped by the seeder).
fn tcl_init_cmd_order() -> &'static [&'static str] {
    use std::sync::OnceLock;
    static ORDER: OnceLock<Vec<&'static str>> = OnceLock::new();
    ORDER
        .get_or_init(|| data_lines(include_str!("../../data/init_cmd_order.txt")).collect())
        .as_slice()
}

/// A row in the master command table.
struct CmdEntry {
    name: &'static str,
    func: CommandFunc,
    cat: CommandCategory,
    /// `Some(id)` when the compiler can emit `Call(CmdId)` for this command.
    cmd_id: Option<u16>,
    /// Usage signature shown by `info usage`.
    usage: &'static str,
    /// One-line help text shown by `info help`.
    help: &'static str,
}

/// Compact one-line command-table row (all six metadata fields explicit).
macro_rules! row {
    ($name:literal => $func:path, $cat:ident, $id:expr, $usage:literal, $help:literal) => {
        CmdEntry {
            name: $name,
            func: $func,
            cat: $cat,
            cmd_id: $id,
            usage: $usage,
            help: $help,
        }
    };
}

/// 内建名 → 内建 fn 的合并底表（[`Interp::canonical_builtins` 的值类型]）：
/// 全命令表一次性合并，键为表内 `&'static str`。embedded（no_std）轨
/// 保序对数探针，语义同。
pub(crate) type CanonMap = crate::interp::varmap::FxHashedMap<&'static str, CommandFunc>;

include!("../../data/command_tables.inc");

/// `tcl::dict::*` ensemble (tclsh exposes every dict subcommand under the
/// tcl::dict namespace) plus the tcl::mathop operators the corpus uses.

/// `::tcl::mathfunc::*` — 9.1.0 BuiltinFuncTable 的全命令化（TIP 745/
/// 521 后 58 名；表序按 tclsh 9.1.0 `info functions` 实测钉形，名字列
/// 表存 `data/mathfunc_names.txt`）。每个 expr 数学函数在 tclsh 里同时
/// 是真命令（可 rename/namespace which），rtcl 同构：命令形态统一分派
/// [`misc::cmd_mathfunc`] → 与 expr 共用的
/// [`crate::types::expr_funcs::call_math_func`]。
fn mathfunc_table() -> &'static [CmdEntry] {
    use std::sync::OnceLock;
    static TABLE: OnceLock<Vec<CmdEntry>> = OnceLock::new();
    TABLE
        .get_or_init(|| {
            data_lines(include_str!("../../data/mathfunc_names.txt"))
                .map(|name| CmdEntry {
                    name,
                    func: misc::cmd_mathfunc,
                    cat: Standard,
                    cmd_id: None,
                    usage: "?arg ...?",
                    help: "Expr math function (command form)",
                })
                .collect()
        })
        .as_slice()
}

/// `::tcl::mathop::*` operator command table (metadata in data file).
fn mathop_table() -> &'static [CmdEntry] {
    use std::sync::OnceLock;
    static TABLE: OnceLock<Vec<CmdEntry>> = OnceLock::new();
    TABLE
        .get_or_init(|| {
            data_lines(include_str!("../../data/mathop_commands.tsv"))
                .map(|line| {
                    let mut p = line.split('\t');
                    CmdEntry {
                        name: p.next().unwrap(),
                        func: mathop::cmd_mathop,
                        cat: Standard,
                        cmd_id: None,
                        usage: p.next().unwrap(),
                        help: p.next().unwrap(),
                    }
                })
                .collect()
        })
        .as_slice()
}

/// Commands gated behind `feature = "clock"`.

/// Package system — gated behind `feature = "package"` (implies `file`).

/// File system commands gated behind `feature = "file"`.

/// Channel I/O commands gated behind `feature = "io"`.

/// Process execution commands gated behind `feature = "exec"`.

/// Regular expression commands gated behind `feature = "regexp"` or `feature = "regexp-lite"`.

/// Signal/process control commands gated behind `feature = "signal"`.

/// Environment variable command gated behind `feature = "env"`.

/// Event loop commands gated behind `feature = "std"`.

// ── ::tcl::<family>::<sub> 平行拆分命令族（T10 清单面，2026-12-04）────
//
// tclsh 把全局 ensemble 同时以名字空间拆分命令形态注册（`::tcl::
// string::length abc` 直接可调）。钉形（oracle 9.1）：拆分命令是
// **独立命令**——坏子命令 = 普通 `invalid command name "::tcl::
// string::lengt"`（非 ensemble bad-option），usage 消息嵌**调用名**
// （`wrong # args: should be "::tcl::string::length string"`）。
//
// 实现 = 单一通用转发器（::tcl::mathop 的「多行一 fn、调用名派生」
// 同构）：调用名剥 `::tcl::<fam>::` 得 sub，argv[0] 保调用名、argv[1]
// 插 sub 复调家族 ensemble 本体——usage/error 拼写自动随 objv[0]。
// 子命令实现缺口（file home/tempdir、array default/for、info const
// 族等）随拆分注册变为**调用面可见**，语义补齐归 T4 对应条目。

/// `::tcl::<family>::<sub>` 通用转发——家族分派表见下方 match。
///
/// 裸名解析律（tclsh Tcl_GetCommandFromToken 尾回退，X 级通用缺陷
/// 修正 2026-12-09）：命名空间内裸名命中本族拆分命令时调用名是未限定
/// 形（`namespace eval ::tcl::string {length abc}`——oracle 全族钉形）
/// ——fam/sub 派生用 **current_namespace 限定后的键**，a[0] 保调用原
/// 形（wrong-args 头嵌调用原形：`should be "length string"`，oracle
/// ns_split_barename 探针钉形）。
fn cmd_ns_split_forward(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let invoked = args[0].as_str();
    let cur = interp.current_ns_name();
    let lookup_key = if invoked.starts_with("::") {
        invoked.to_string()
    } else if super::util::has_double_colon(invoked) || cur == "::" {
        format!("::{invoked}")
    } else {
        format!("{cur}::{invoked}")
    };
    // 注册身份 = 唯一名册来源：`command_meta.split` 在注册时盖章、随
    // rename/hide 迁移（拆分身份批）。名册外的 `::tcl::array::def` 从未
    // 注册 → 无 meta → 与未注册形态逐字节同形（InvalidCommand 的 TCL
    // LOOKUP COMMAND 同路）；不再旁路解析名字拼出族/子命令。
    let Some((fam, sub)) = interp
        .command_meta
        .get(&lookup_key)
        .or_else(|| interp.command_meta.get(lookup_key.trim_start_matches(':')))
        .and_then(|m| m.split)
    else {
        return Err(Error::InvalidCommand {
            name: invoked.to_string(),
        });
    };
    let mut a: Vec<Value> = Vec::with_capacity(args.len() + 1);
    a.push(args[0].clone());
    a.push(Value::from_str(sub));
    a.extend_from_slice(&args[1..]);
    // D1 argv 契约（ARCH-TODO，2026-12-06）：split 形的 wrong-args 头
    // 由**分发器统一重写一次**（EnsRewrite——头 = 拆分调用名），实现
    // 面不再看调用名形状（原逐位点 ends_with 判别式退役）。set/
    // restore 配对（A1-b 后载体 = Interp::ens_rewrite）；actual <
    // inserted 的放弃守卫由 render 侧同律。
    // P2 目标形态 3：根 ensemble 改写 + 拆分形头双语境改嵌套块级
    // RAII 守卫。两字段不相交、恢复点后无读取（out 直接返回）——
    // 嵌套退出序与原恢复序无观察差；wrong-args 的即席渲染仍在
    // map_err 内、守卫在席时执行（原注释约束逐字保持）。
    let mut rw_ctx = crate::interp::ctx_guard::EnsRewriteGuard::arm(interp);
    let interp = &mut *rw_ctx;
    interp.ens_rewrite = Some(crate::error::EnsRewrite {
        source: vec![invoked.to_string()],
        removed: 1,
        inserted: 1,
        arg_positions: Vec::new(),
    });
    let mut head_ctx = crate::interp::ctx_guard::NsSplitHeadGuard::arm(interp);
    let interp = &mut *head_ctx;
    interp.ns_split_head = Some(invoked.to_string());
    match fam {
        "array" => array::cmd_array(interp, &a),
        "binary" => binary::cmd_binary(interp, &a),
        "info" => oo::cmd_info_entry(interp, &a),
        "namespace" => oo::cmd_namespace_entry(interp, &a),
        "string" => string_cmds::cmd_string(interp, &a),
        "unicode" => misc::cmd_unicode(interp, &a),
        "zipfs" => misc::cmd_zipfs(interp, &a),
        "prefix" => misc::cmd_tcl_prefix(interp, &a),
        "zlib" => zlib::cmd_zlib(interp, &a),
        #[cfg(feature = "clock")]
        "clock" => clock::cmd_clock(interp, &a),
        #[cfg(feature = "file")]
        "file" => io::cmd_file(interp, &a),
        #[cfg(feature = "file")]
        "encoding" => io::cmd_encoding(interp, &a),
        #[cfg(feature = "io")]
        "chan" => chan_io::cmd_chan(interp, &a),
        #[cfg(feature = "exec")]
        "process" => exec_cmd::cmd_tcl_process(interp, &a),
        #[cfg(feature = "std")]
        "timer" => event::cmd_timer(interp, &a),
        _ => Err(Error::runtime(
            format!("invalid namespace-split command name \"{invoked}\""),
            ErrorCode::NotFound,
        )),
    }
    .map_err(|e| {
        let normalized = normalize_split_error(e, fam, sub, invoked);
        super::commands::namespace::render_ens_wrong_args(interp, normalized)
    })
}

/// Normalise wrong-args errors from a namespace-split command to its split name.
fn normalize_split_error(e: Error, fam: &str, sub: &str, invoked: &str) -> Error {
    match e {
        Error::WrongNumArgs {
            mut command,
            expected,
            actual,
            mut usage,
        } => {
            if command == fam {
                let rest = usage.as_deref().and_then(|u| {
                    if u == sub {
                        Some("")
                    } else {
                        u.strip_prefix(sub).and_then(|r| r.strip_prefix(' '))
                    }
                });
                if let Some(rest) = rest {
                    command = format!("{fam} {sub}");
                    usage = Some(rest.into());
                }
            }
            Error::WrongNumArgs {
                command,
                expected,
                actual,
                usage,
            }
        }
        Error::WrongArgsMsg(m) => {
            const PREFIX: &str = "wrong # args: should be \"";
            let fam_sub = format!("{fam} {sub}");
            let after = m
                .strip_prefix(PREFIX)
                .and_then(|s| s.strip_suffix('"'))
                .and_then(|inner| {
                    if inner == fam_sub {
                        Some("")
                    } else {
                        inner
                            .strip_prefix(&fam_sub)
                            .and_then(|r| r.strip_prefix(' '))
                    }
                });
            match after {
                Some(after) => {
                    let tail = if after.is_empty() {
                        String::new()
                    } else {
                        format!(" {after}")
                    };
                    Error::WrongArgsMsg(format!(
                        "{PREFIX}{}{tail}\"",
                        crate::value::tcl_quote(invoked)
                    ))
                }
                None => Error::WrongArgsMsg(m),
            }
        }
        other => other,
    }
}

/// Comma-separated subcommand list of one namespace-split family (from
/// `data/ns_split_families.txt`; `iter` yields the pieces on demand).
#[allow(dead_code)]
#[derive(Clone, Copy)]
pub(crate) struct NsSplitSubs(&'static str);

#[allow(dead_code)]
impl NsSplitSubs {
    pub(crate) fn iter(&self) -> impl Iterator<Item = &'static str> {
        let s = self.0;
        s.split(',').map(str::trim).filter(|t| !t.is_empty())
    }
}

/// One namespace-split family row: family, usage, help, subcommands CSV,
/// full command names CSV (parallel order).
type NsSplitSpec = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
);

fn ns_split_specs() -> &'static [NsSplitSpec] {
    use std::sync::OnceLock;
    static SPECS: OnceLock<Vec<NsSplitSpec>> = OnceLock::new();
    SPECS
        .get_or_init(|| {
            data_lines(include_str!("../../data/ns_split_families.txt"))
                .map(|line| {
                    let p: Vec<&str> = line.split('\t').collect();
                    (p[0], p[1], p[2], p[3], p[4])
                })
                .collect()
        })
        .as_slice()
}

fn ns_split_gated(fam: &str) -> bool {
    matches!(
        fam,
        "clock" | "file" | "encoding" | "chan" | "process" | "timer"
    )
}

fn ns_split_family_enabled(fam: &str) -> bool {
    match fam {
        "clock" => cfg!(feature = "clock"),
        "file" => cfg!(feature = "file"),
        "encoding" => cfg!(all(feature = "file", feature = "encoding")),
        "chan" => cfg!(feature = "io"),
        "process" => cfg!(feature = "exec"),
        "timer" => cfg!(feature = "std"),
        _ => true,
    }
}

fn ns_split_entries() -> &'static [CmdEntry] {
    use std::sync::OnceLock;
    static ENTRIES: OnceLock<Vec<CmdEntry>> = OnceLock::new();
    ENTRIES
        .get_or_init(|| {
            let mut out = Vec::new();
            for &(fam, usage, help, subs_csv, names_csv) in ns_split_specs() {
                if !ns_split_family_enabled(fam) {
                    continue;
                }
                debug_assert_eq!(
                    subs_csv.split(',').count(),
                    names_csv.split(',').count(),
                    "ns split roster drift for {fam}"
                );
                out.extend(
                    names_csv
                        .split(',')
                        .map(str::trim)
                        .filter(|t| !t.is_empty())
                        .map(|name| CmdEntry {
                            name,
                            func: cmd_ns_split_forward,
                            cat: Standard,
                            cmd_id: None,
                            usage,
                            help,
                        }),
                );
            }
            out
        })
        .as_slice()
}

/// Test/metadata view of the un-gated namespace-split roster (single
/// source check).
#[allow(dead_code)]
pub(crate) fn ns_split_families() -> &'static [(&'static str, NsSplitSubs)] {
    use std::sync::OnceLock;
    static BASE: OnceLock<Vec<(&'static str, NsSplitSubs)>> = OnceLock::new();
    BASE.get_or_init(|| {
        ns_split_specs()
            .iter()
            .filter(|spec| !ns_split_gated(spec.0))
            .map(|&(fam, _, _, subs, _)| (fam, NsSplitSubs(subs)))
            .collect()
    })
    .as_slice()
}

// testpreferstable 触碰 interp.pkg（package feature 门控字段）——双门
// （test-support 实用构建恒与 package 同开；单独开 test-support 不破坏
// 编译）。

macro_rules! core_cmd_tables {
    () => {{
        const TABLES: &[&[CmdEntry]] = &[
            CMD_TABLE,
            #[cfg(feature = "package")]
            CMD_TABLE_PKG,
            #[cfg(feature = "clock")]
            CMD_TABLE_CLOCK,
            #[cfg(feature = "file")]
            CMD_TABLE_FILE,
            #[cfg(feature = "io")]
            CMD_TABLE_IO,
            #[cfg(feature = "exec")]
            CMD_TABLE_EXEC,
            #[cfg(any(feature = "regexp", feature = "regexp-lite"))]
            CMD_TABLE_REGEXP,
            #[cfg(feature = "signal")]
            CMD_TABLE_SIGNAL,
            #[cfg(feature = "env")]
            CMD_TABLE_ENV,
            #[cfg(feature = "std")]
            CMD_TABLE_EVENT,
        ];
        TABLES
    }};
}

fn ensemble_cmd_tables() -> [&'static [CmdEntry]; 2] {
    [CMD_TABLE_ENSEMBLE, mathop_table()]
}

macro_rules! resolve_cmd_tables {
    () => {{
        const TABLES: &[&[CmdEntry]] = &[
            CMD_TABLE,
            #[cfg(feature = "file")]
            CMD_TABLE_FILE,
            #[cfg(feature = "io")]
            CMD_TABLE_IO,
            #[cfg(feature = "exec")]
            CMD_TABLE_EXEC,
            #[cfg(any(feature = "regexp", feature = "regexp-lite"))]
            CMD_TABLE_REGEXP,
            #[cfg(feature = "package")]
            CMD_TABLE_PKG,
            #[cfg(feature = "std")]
            CMD_TABLE_EVENT,
        ];
        TABLES
    }};
}

impl Interp {
    /// test-support 命令表注册（tclTest.c TestCommonInit 对应物——
    /// 双入口同源单表：① interp 构造点（oracle 静态构建
    /// TcltestStaticInit 后置回调「所有 interp」面，rtcl 静态二进制
    /// 同形）② `load {} Tcltest`（dynmod::static_libraries 的
    /// Tcltest_Init，oracle 共享构建 tclAppInit 面）。
    pub(crate) fn register_test_support(&mut self) {
        #[cfg(feature = "test-support")]
        self.register_table(CMD_TABLE_TEST_SUPPORT);
        #[cfg(all(feature = "test-support", feature = "package"))]
        self.register_table(CMD_TABLE_TEST_SUPPORT_PKG);
    }

    short_unit_methods! {
        fn register_table(&mut self, table: &[CmdEntry]) { for entry in table { self.register_entry(entry); } }
    }

    /// Insert a `CmdEntry` into the interpreter tables.
    fn register_entry(&mut self, entry: &CmdEntry) {
        if self
            .cmd
            .builtin_insert(entry.name.to_string(), entry.func)
            .is_none()
        {
            self.note_new_command(entry.name);
        }
        self.command_categories
            .insert(entry.name.to_string(), entry.cat);
        self.command_meta.insert(
            entry.name.to_string(),
            CommandMeta {
                usage: entry.usage,
                help: entry.help,
                split: None,
            },
        );
        self.invalidate(InvalidationReason::TableMutated);
    }

    fn ensure_ns_export(&mut self, ns: &str) {
        if let Some(info) = self.ns.namespaces.get_mut(ns) {
            if info.export_patterns.is_empty() {
                info.export_patterns.push("*".to_string());
            }
        }
    }

    fn set_ns_exports(&mut self, ns: &str, patterns: Vec<String>) {
        if let Some(info) = self.ns.namespaces.get_mut(ns) {
            info.export_patterns = patterns;
        }
    }

    /// Register all built-in commands from the master table.
    pub(super) fn register_builtins(&mut self) {
        // ::rtcl 命名空间（ARCH-TODO A1，2026-12-06 用户裁定 = 必须
        // import）：rtcl 专属命令面（原 :: 顶层白名单隐藏面）的家。
        // 命名空间在席（info commands 的 pattern 解析按 ns 走查）+
        // 全量导出（namespace import ::rtcl::* 的前提——注册的内建
        // 不自动导出）。
        for ns in ["::rtcl", "::rtcl::json"] {
            self.ensure_ns_path(ns);
            self.ensure_ns_export(ns);
        }
        for &table in core_cmd_tables!() {
            self.register_table(table);
        }
        // tcltest 支持命令（test-support feature 门控——CMD_TABLE 正规
        // 路径：register_entry 维护 command_order = info commands 可列）。
        self.register_test_support();
        for table in ensemble_cmd_tables() {
            self.register_table(table);
        }
        self.register_table(mathfunc_table());
        // T10 平行拆分族（2026-12-04）：::tcl::<family>::<sub> 转发注册
        // ——独立命令形态（oracle 钉形：坏子命令 = invalid command name
        // 非 ensemble bad-option），usage 嵌调用名。
        self.register_table(ns_split_entries());
        // 拆分命令身份写入**条目元数据**（单表身份）：转发器不再只靠
        // 调用名反推族/子命令，rename/hide 由 meta 载体自然跟随。
        for &(fam, _, _, subs_csv, _) in ns_split_specs()
            .iter()
            .filter(|s| ns_split_family_enabled(s.0))
        {
            for sub in subs_csv.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                if let Some(m) = self.command_meta.get_mut(&format!("::tcl::{fam}::{sub}")) {
                    m.split = Some((fam, sub));
                }
            }
        }
        // tclsh 的 BuiltinFuncTable 注册即创建 ::tcl::mathfunc 名字空间
        // ——没有它 `info commands ::tcl::mathfunc::*` 列出 0 项（命令
        // 在、可调用，唯独不可列；oracle 58 项）。::tcl::dict/::tcl::
        // mathop/::tcl::unsupported 同理（stdlib.tcl 的 namespace eval
        // 退役后由注册面直接建——ensemble 表命令的可列性依赖）。
        //
        // 序红线（2026-12-04）：`namespace children ::tcl` 的枚举 =
        // tcl_order 重放本表**插入序**（Pkg 由 vendored init.tcl 尾
        // 插）——oracle 枚举序 `file timer zipfs clock info binary
        // namespace array encoding mathop zlib unsupported Pkg chan
        // dict mathfunc prefix unicode process string` 经 tcl_order
        // 逆搜钉得本序（三段：file/namespace 先行 → dict/mathop/
        // mathfunc 原组 → 其余族尾段；feature 缺席的族自然跳过）。
        let namespaces = [
            #[cfg(feature = "file")]
            "::tcl::file",
            "::tcl::namespace",
            "::tcl::dict",
            "::tcl::mathop",
            "::tcl::mathfunc",
            "::tcl::prefix",
            "::tcl::string",
            "::tcl::info",
            "::tcl::zlib",
            #[cfg(feature = "std")]
            "::tcl::timer",
            "::tcl::unsupported",
            #[cfg(all(feature = "file", feature = "encoding"))]
            "::tcl::encoding",
            #[cfg(feature = "exec")]
            "::tcl::process",
            #[cfg(feature = "clock")]
            "::tcl::clock",
            "::tcl::unicode",
            "::tcl::array",
            "::tcl::binary",
            "::tcl::zipfs",
            #[cfg(feature = "io")]
            "::tcl::chan",
        ];
        for ns in namespaces {
            self.ensure_ns_path(ns);
        }
        self.set_ns_exports("::tcl::mathop", vec!["*".to_string()]);
        self.set_ns_exports(
            "::tcl::mathfunc",
            mathfunc_table()
                .iter()
                .map(|e| e.name.trim_start_matches("::tcl::mathfunc::").to_string())
                .collect(),
        );
        self.set_ns_exports("::tcl::unsupported", vec!["*".to_string()]);
    }

    /// 内建名 → 内建本体 fn（M3 遮蔽感知折叠的判别基准）：`commands`
    /// 表的同名条目 fn 与此相同 = 内建自身注册（register_builtins 落
    /// 表，非遮蔽）；不同 = 注册后的覆盖（宿主 register_command /
    /// alias dispatcher / oo 对象命令——都会经
    /// invalidate(Tier1LeafRenamed) bump，扫描期仍在册者即活遮蔽）。
    /// 与 register_builtins 同表集
    /// 同 cfg 门。
    ///
    /// 探针走 [`Interp::canonical_builtins`] 合并底表（首探惰性构建
    /// 一次，其后 O(1)）；旧实现逐表 `iter().find`——未中名扫到表尾，
    /// ~600 名 × 10 表，每未中键数千次字节比对。OO 每实例一条命令键
    /// 的场景下，每次编译缝的遮蔽扫描对全表做 n 遍——task/ooperf 剖析
    /// 75% 周期聚在此，O(存活对象数) 分派退化的第二元。
    pub(crate) fn canonical_builtin_fn(&self, name: &str) -> Option<CommandFunc> {
        if let Some(map) = self.canonical_builtins.borrow().as_ref() {
            return map.get(name).copied();
        }
        // 未中底表：构建一次（表集进程内静态，永不失效）。fill 顺序 =
        // 原 `or_else` 链顺序，`entry().or_insert` 即首表优先。
        fn fill(map: &mut CanonMap, table: &[CmdEntry]) {
            for e in table {
                map.entry(e.name).or_insert(e.func);
            }
        }
        let mut map = CanonMap::default();
        for &table in core_cmd_tables!() {
            fill(&mut map, table);
        }
        for table in ensemble_cmd_tables() {
            fill(&mut map, table);
        }
        fill(&mut map, mathfunc_table());
        let built = super::Rc::new(map);
        *self.canonical_builtins.borrow_mut() = Some(super::Rc::clone(&built));
        built.get(name).copied()
    }

    /// tclsh 9.1.0's `::` command-table registration sequence, recovered
    /// from tclBasic.c 9.1.0 (builtInCmds[] generic core + OS interface,
    /// ensembleCommands[], TclInterpInit) + init.tcl + tclsh's stdin
    /// `history add` auto-load, validated by replaying the Tcl hash-table
    /// mechanics against the oracle's `info commands` (specs/tclhash/
    /// fit_model.py; the 9.1 replay reproduces the oracle listing
    /// byte-for-byte once every name in this list is registered).
    /// `info commands`/`info procs` replay the iteration order from this
    /// sequence, so it must match tclsh exactly. 8.6.17's sequence (git
    /// history) differed: `case` (removed in 9.1) sat after `gets`, and
    /// the const/coroinject/coroprobe/divmod/fpclassify/frexp/ledit/
    /// lfilter/lpop/lremove/lseq/modf/remquo/timer/unicode/zipfs/
    /// timerate names were absent.

    /// Seed the command iteration order from [`tcl_init_cmd_order()`]
    /// (present builtins in tclsh sequence), then append rtcl's superset
    /// commands and hide them from `info commands`.
    pub(crate) fn seed_command_order(&mut self) {
        // 种子序（ARCH-TODO §5 step-2 / B1-a）：目标序列 = canonical
        // 名按 tclsh 注册序（TCL_INIT_CMD_ORDER——保留**序**职责，白
        // 名单职责已随 A1 退役）先行，其余注册序条目随后（::tcl::
        // mathop 表的迭代序须与 tclsh 的 mathOpCmds[] 逐位同）。序列
        // 直接灌入统一表的每命名空间序表（fresh 重建 = 对同序列做
        // tcl_order 重放的桶布局）；旧 command_order 账本随表序切读
        // 退役。
        //
        // 注册序账 = 注册漏斗（note_insert）的 boot 期追加序（注册原
        // 形键，与旧 command_order 账本同源同序——种子重排的消费面，
        // seed 灌毕 drain，post-seed 不再入账）。
        let old_log = self.cmd.drain_registration_sequence();

        // Table keys may be stored bare or `::`-prefixed (stdlib
        // `proc ::history` keeps its leading colons).
        fn stored_key(interp: &Interp, k: &str) -> bool {
            let alt = format!("::{}", k);
            interp.cmd.entries.contains_key(k) || interp.cmd.entries.contains_key(&alt)
        }

        // Canonical pass: present canonical names in tclsh's sequence
        // (the seed text is the CANONICAL form; the listing walk maps
        // stored `::`-prefixed variants back onto it).
        let mut seq: Vec<String> = Vec::new();
        let mut canonical_logged: Vec<String> = Vec::new();
        for name in tcl_init_cmd_order() {
            if stored_key(self, name) {
                seq.push(name.to_string());
                canonical_logged.push(name.to_string());
            }
        }
        // Registration-order pass: every pre-seed live command joins the
        // sequence in its original registration order, canonical names
        // skipped (already placed); dead keys dropped (seed-time
        // liveness — the old log pass's is_live filter).
        let canonical_names: crate::interp::varmap::FxHashedSet<&str> =
            tcl_init_cmd_order().iter().copied().collect();
        let mut seen: crate::interp::varmap::FxHashedSet<String> =
            canonical_logged.iter().cloned().collect();
        for k in &old_log {
            if canonical_names.contains(k.as_str()) || seen.contains(k) {
                continue;
            }
            if !self.cmd.is_live(k) {
                continue;
            }
            seen.insert(k.clone());
            seq.push(k.clone());
        }
        // 统一表序种子：目标序列灌入每命名空间序表（fresh 重建 = 对
        // 同序列做 tcl_order 重放的桶布局）；注册序账随之清空。
        self.cmd.reseed_order(seq);
    }

    // -- Command registration ------------------------------------------------

    /// Register an external command (always categorised as Extension).
    /// ARCH-TODO A1（2026-12-06）：宿主扩展不再默认隐藏——:: 面如实
    /// 列举（oracle 语义：存在即可见）；宿主要不可见走 oracle 的
    /// interp hide 面（hidden_cmds）。
    pub fn register_command(&mut self, name: &str, func: CommandFunc) {
        self.register_external(name, func, None);
    }

    /// Register an external command with metadata (usage + help).
    pub fn register_command_with_meta(&mut self, name: &str, func: CommandFunc, meta: CommandMeta) {
        self.register_external(name, func, Some(meta));
    }

    fn register_external(&mut self, name: &str, func: CommandFunc, meta: Option<CommandMeta>) {
        if self.cmd.builtin_insert(name.to_string(), func).is_none() {
            self.note_new_command(name);
        }
        self.command_categories
            .insert(name.to_string(), CommandCategory::Extension);
        if let Some(meta) = meta {
            self.command_meta.insert(name.to_string(), meta);
        }
        self.invalidate(InvalidationReason::Tier1LeafRenamed { key: name });
        self.invalidate(InvalidationReason::TableMutated);
    }

    pub fn delete_command(&mut self, name: &str) -> Result<()> {
        if self.cmd.builtin_remove(name).is_none() {
            return Err(Error::invalid_command(name));
        }
        self.command_categories.remove(name);
        self.command_meta.remove(name);
        self.invalidate(InvalidationReason::Tier1LeafRenamed { key: name });
        self.invalidate(InvalidationReason::TableMutated);
        Ok(())
    }

    /// Return the usage signature for a command (e.g. `"lsort ?options? list"`).
    ///
    /// For procs, the usage is auto-generated from the parameter list.
    /// Returns `None` if the command does not exist.
    pub fn command_usage(&self, name: &str) -> Option<String> {
        // Check proc definitions first — auto-generate usage from arglist
        if let Some(proc_def) = self.cmd.proc_get(name) {
            let parts: Vec<String> = proc_def
                .params
                .iter()
                .map(|(p, d)| {
                    if p == "args" {
                        "?arg ...?".to_string()
                    } else if d.is_some() {
                        format!("?{p}?")
                    } else {
                        p.clone()
                    }
                })
                .collect();
            return Some(parts.join(" "));
        }
        // Then check native command metadata
        if let Some(meta) = self.command_meta.get(name) {
            return Some(meta.usage.to_string());
        }
        // OO object commands omit per-instance command_meta entries to
        // avoid O(instances) metadata memory overhead.
        if crate::interp::commands::oo::is_object_command_key(self, name) {
            return Some("methodName ?arg ...?".to_string());
        }
        // Command exists but has no metadata
        if self.cmd.builtin_contains(name) {
            return Some(String::new());
        }
        None
    }

    /// Return the help text for a command.
    ///
    /// Returns `None` if the command does not exist.
    pub fn command_help(&self, name: &str) -> Option<String> {
        if let Some(meta) = self.command_meta.get(name) {
            return Some(meta.help.to_string());
        }
        if crate::interp::commands::oo::is_object_command_key(self, name) {
            return Some("Object command".to_string());
        }
        if self.cmd.builtin_contains(name) || self.cmd.proc_contains(name) {
            return Some(String::new());
        }
        None
    }

    // -- Call dispatch (by numeric CmdId) ------------------------------------

    /// Map a `CmdId` (u16) to the corresponding command function.
    /// Derived from the same master table as `register_builtins()`.
    pub(crate) fn resolve_cmd(&self, cmd_id: u16) -> Option<CommandFunc> {
        for &table in resolve_cmd_tables!() {
            if let Some(entry) = table.iter().find(|e| e.cmd_id == Some(cmd_id)) {
                return Some(entry.func);
            }
        }
        None
    }

    /// Return the category for a command, if it exists.
    pub fn command_category(&self, name: &str) -> Option<CommandCategory> {
        if let Some(c) = self.command_categories.get(name).copied() {
            return Some(c);
        }
        // OO object commands omit per-instance command_categories entries
        // (task/oomem) — they are TclOO Extension commands.
        if crate::interp::commands::oo::is_object_command_key(self, name) {
            return Some(crate::command::CommandCategory::Extension);
        }
        None
    }
    short_ret_methods! {
        pub fn command_exists(&self, name: &str) -> bool { self.cmd.builtin_contains(name) || self.cmd.proc_contains(name) }
    }
}

/// Usage string of a registered command (single source: CmdEntry).
pub(crate) fn usage(name: &str) -> &'static str {
    let tables = core_cmd_tables!()
        .iter()
        .copied()
        .chain(ensemble_cmd_tables())
        .chain(std::iter::once(mathfunc_table()));
    for table in tables {
        if let Some(e) = table.iter().find(|e| e.name == name) {
            return e.usage;
        }
    }
    panic!("usage: unregistered command {name}");
}

#[cfg(all(test, feature = "io", feature = "file"))]
mod usage_tests {
    use super::usage;

    #[test]
    fn usage_lookup_covers_sites() {
        for n in include_str!("../../data/tests/usage_lookup_names.txt").lines() {
            assert!(!usage(n).is_empty(), "usage for {n}");
        }
    }
}
