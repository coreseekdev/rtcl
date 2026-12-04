//! 内嵌脚本库作为数据（`embed-stdlib` feature，9.1 zipfs 布局对齐）。
//!
//! tclsh 9.1 把标准库打包内嵌进二进制并挂载在 `//zipfs:/app/tcl_library`
//! （`tcl_library` 即此路径）。rtcl 的脚本库本就在构建期内嵌（build.rs
//! 剥注释 → OUT_DIR → include_str!，与启动预置 eval 同源）——本模块把
//! 同一份**数据**以“路径树”接口暴露：
//!
//! - [`TCL_LIBRARY_PATH`]：`::tcl_library`/pkgconfig scriptdir 的报告值；
//! - [`embedded_tcl_tree`]：`//zipfs:/app/tcl_library/<name>` → 脚本内容
//!   （`file exists`/`source` 面的支撑）。
//!
//! feature 关闭时路径回退 `/usr/share/tcltk/tcl8.6` 旧占位、树为空。

/// `::tcl_library` 的报告值（embed-stdlib 开 = zipfs 虚拟布局）。
#[cfg(feature = "embed-stdlib")]
pub const TCL_LIBRARY_PATH: &str = "//zipfs:/app/tcl_library";
#[cfg(not(feature = "embed-stdlib"))]
pub const TCL_LIBRARY_PATH: &str = "/usr/share/tcltk/tcl8.6";

/// vendored Tcl 标准库目录（`RTCL_TCL_LIBRARY` 覆盖；缺省仓内
/// `crates/rtcl-vm/tcl-stdlib/`——license.terms 随拷）。版本 = 目录内
/// VERSION 文件（可选变量，命名不钉版本）。不存在 → None（调用方
/// 回落 rtcl 自带 stdlib 路径——wasm 无磁盘构建同此）。
#[cfg(feature = "tcl-stdlib")]
pub fn tcl_library_dir() -> Option<String> {
    #[expect(
        clippy::disallowed_methods,
        reason = "启动期一次性配置读取（库目录覆盖），非计算热路径"
    )]
    if let Ok(d) = std::env::var("RTCL_TCL_LIBRARY") {
        if !d.is_empty() {
            return Some(d);
        }
    }
    let default = concat!(env!("CARGO_MANIFEST_DIR"), "/tcl-stdlib");
    if std::path::Path::new(default).join("init.tcl").exists() {
        Some(default.to_string())
    } else {
        None
    }
}

/// `::tcl_library`/pkgconfig scriptdir 的生效报告值：vendored 库可用
/// （磁盘目录**或**构建期内嵌 blob）即报 oracle 同形 zipfs 面
/// `//zipfs:/app/tcl_library`（卷由 load_tcl_library mount）。None =
/// 两者皆缺（回落 embed-stdlib 布局）。
#[cfg(feature = "tcl-stdlib")]
pub fn tcl_library_report() -> Option<String> {
    if tcl_library_dir().is_some() || !vendored_tcl_tree().is_empty() {
        Some("//zipfs:/app/tcl_library".to_string())
    } else {
        None
    }
}

/// 内嵌脚本树：`<库相对路径>` → 剥注释后的脚本全文（与启动预置同源）。
/// tcl-stdlib 默认后本树 = **rtcl 扩展层**（rtcl_ext + ui/http/log/
/// rules），挂 `//zipfs:/app/rtcl_ext`——标准库面来自 vendored 真实库
/// （`vendored_tcl_tree`，挂 `//zipfs:/app/tcl_library`），两者不混。
#[cfg(feature = "embed-stdlib")]
pub fn embedded_tcl_tree() -> &'static [(&'static str, &'static str)] {
    &[
        (
            "rtcl_ext.tcl",
            include_str!(concat!(env!("OUT_DIR"), "/rtcl_ext.tcl")),
        ),
        ("ui.tcl", include_str!(concat!(env!("OUT_DIR"), "/ui.tcl"))),
        ("http.tcl", include_str!(concat!(env!("OUT_DIR"), "/http.tcl"))),
        ("log.tcl", include_str!(concat!(env!("OUT_DIR"), "/log.tcl"))),
        (
            "rules.tcl",
            include_str!(concat!(env!("OUT_DIR"), "/rules.tcl")),
        ),
    ]
}

#[cfg(not(feature = "embed-stdlib"))]
pub fn embedded_tcl_tree() -> &'static [(&'static str, &'static str)] {
    &[]
}

/// vendored 真实 Tcl 标准库（build.rs `vendor_tcl_stdlib` 打包）：
/// `tcl-stdlib` feature 下从 blob/index 还原 `<相对路径> → 字节`。
/// native 有磁盘时 `tcl_library_dir` 优先，本树为 wasm/无磁盘回落。
// GENERATED（build.rs）：blob + (path, offset, len) 索引（模块级
// include——items 不能在表达式位置粘贴）。
#[cfg(feature = "tcl-stdlib")]
mod vendored_stdlib {
    include!(concat!(env!("OUT_DIR"), "/tcl_stdlib_index.rs"));
}

#[cfg(feature = "tcl-stdlib")]
pub fn vendored_tcl_tree() -> Vec<(String, Vec<u8>)> {
    use vendored_stdlib::{BLOB, INDEX};
    INDEX
        .iter()
        .map(|(name, off, len)| {
            (
                (*name).to_string(),
                BLOB[*off as usize..(*off + *len) as usize].to_vec(),
            )
        })
        .collect()
}

#[cfg(not(feature = "tcl-stdlib"))]
pub fn vendored_tcl_tree() -> Vec<(String, Vec<u8>)> {
    Vec::new()
}

/// `//zipfs:/app/rtcl_ext/<name>` 命中内嵌树？（file exists 面——
/// rtcl 扩展层专属挂载，标准库面走 vendored 卷）。
pub fn embedded_exists(path: &str) -> bool {
    let prefix = "app/rtcl_ext/";
    let Some(rel) = path.strip_prefix(prefix) else {
        return false;
    };
    embedded_tcl_tree().iter().any(|(n, _)| *n == rel)
}

/// 内嵌脚本内容（`file read`/`source` 面的支撑；未命中 = None）。
pub fn embedded_read(path: &str) -> Option<&'static str> {
    let prefix = "app/rtcl_ext/";
    let rel = path.strip_prefix(prefix)?;
    embedded_tcl_tree()
        .iter()
        .find(|(n, _)| *n == rel)
        .map(|(_, c)| *c)
}
