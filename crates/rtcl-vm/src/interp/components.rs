//! P2 组件分解（specs/P2-INTERP-COMPONENTS.md）：`Interp` 单体字段的
//! 组件化载体。
//!
//! 纪律（任务书红线）：
//! - 纯内部结构重构——组件化不改变任何行为（全套件字节面逐字节不变）。
//! - 耦合族保持同组件（勘定报告 §2）；组件内字段直访 = 同成本，
//!   热路径不新增间接。
//! - 组件字段保持 `pub(crate)`：访问面仍是 crate 内直访
//!   `interp.<组件>.<字段>`，不设 getter 墙。
//!
//! 每个组件一个迁出提交，提交内含全门（unit/judge/sweep）。

use super::commands;
use crate::interp::varmap::FxHashedMap as HashMap;

/// `package` 命令族的注册面（勘定报告批次 A，2026-12-14 自 Interp 迁入）。
/// 六字段一体（同一 `#[cfg(feature = "package")]` 门、同一命令文件
/// 读写面——耦合族清单第 6 条）。
#[cfg(feature = "package")]
pub(crate) struct PackageState {
    /// Package registry: name → version string.
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) packages: HashMap<String, String>,
    /// `package ifneeded` 登记：name → [(version, script,
    /// source_pkgindex)]（**注册序**——`package versions` 按 oracle 语义
    /// 回放注册序，specs/package.allium
    /// PackageIfneededVersionsListsRegistered；第三元 = 注册发生时正在
    /// source 的 pkgIndex（`package files` 的归属凭证，oracle 跨 require
    /// 归属同形）。require 在 provided 未命中时按最高满足版本取脚本执行。
    pub(crate) packages_ifneeded:
        HashMap<String, Vec<(String, String, Option<String>)>>,
    /// pkgIndex 递归扫描的当前 source 对象（`package ifneeded` 登记时
    /// 捕捉归属——扫描循环置位/清位）。
    pub(crate) pkg_sourcing_pkgindex: Option<String>,
    /// `package prefer`（latest|stable；oracle 默认 stable）。
    pub(crate) package_prefer: String,
    /// `package files` 追踪：name → 装载路径上 source 的文件（pkgIndex
    /// 在前、包主脚本在后——oracle `package files msgcat` 钉形）。
    pub(crate) package_files: HashMap<String, Vec<String>>,
    /// `package unknown ?script?` —— 找不到包时的兜底处理器（init.tcl
    /// 设 `::tcl::tm::UnknownHandler ::tclPkgUnknown`，tm 集成入口）。
    pub(crate) package_unknown_handler: Option<String>,
}

#[cfg(feature = "package")]
impl Default for PackageState {
    fn default() -> Self {
        Self {
            packages: HashMap::default(),
            packages_ifneeded: HashMap::default(),
            pkg_sourcing_pkgindex: None,
            package_prefer: "stable".to_string(),
            package_files: HashMap::default(),
            package_unknown_handler: None,
        }
    }
}

/// `zlib stream` 对象面（勘定报告批次 B-1，2026-12-14 自 Interp 迁入）。
/// 流表 + 命名序号一体（耦合族清单第 8 条：名字 = `streamcmd_{seq}`
/// 由同族计数器产出）。
pub(crate) struct ZlibState {
    /// `zlib stream` objects keyed by their instance command name
    /// (`::tcl::zlib::streamcmd_N`); `close` removes both the entry and
    /// the command.  Unconditional: the zlib command family is a
    /// Standard-cat builtin (no feature gating).
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) zlib_streams: HashMap<String, commands::zlib::ZStreamState>,
    /// `zlib stream` creation counter — names run streamcmd_1, _2, ...
    /// (oracle-pinned: the first stream in an interp is streamcmd_1).
    pub(crate) zlib_stream_seq: u64,
}

impl Default for ZlibState {
    fn default() -> Self {
        Self {
            zlib_streams: HashMap::default(),
            zlib_stream_seq: 0,
        }
    }
}
