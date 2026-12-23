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

use crate::types::fn_rows;

type TclTree = std::collections::BTreeMap<String, &'static [u8]>;

/// `::tcl_library` 的报告值（embed-stdlib 开 = zipfs 虚拟布局）。
#[cfg(feature = "embed-stdlib")]
pub const TCL_LIBRARY_PATH: &str = "//zipfs:/app/tcl_library";
#[cfg(not(feature = "embed-stdlib"))]
pub const TCL_LIBRARY_PATH: &str = "/usr/share/tcltk/tcl8.6";

// `RTCL_TCL_LIBRARY` 显式开发期覆盖（ARCH-TODO F2，2026-12-06：
// 原 `tcl_library_dir` 的「env → 构建期写死的源码检出路径 → blob」
// 三级回退退役——默认一律走内嵌 blob（测试的路径 = 实际运行的
// 路径），磁盘目录只作显式覆盖，装载时打一条可关闭的诊断）。
// 仅认环境变量；空值视同未设。
#[cfg(feature = "tcl-stdlib")]
pub fn tcl_library_override() -> Option<String> {
    #[expect(
        clippy::disallowed_methods,
        reason = "启动期一次性配置读取（库目录覆盖），非计算热路径"
    )]
    let d = std::env::var("RTCL_TCL_LIBRARY").ok();
    d.filter(|d| !d.is_empty())
}

// `::tcl_library`/pkgconfig scriptdir 的生效报告值：tcl-stdlib feature
// 下 vendored blob 恒在（build.rs 打包仓内 vendored 树）→ oracle
// 同形 zipfs 面 `//zipfs:/app/tcl_library`。
#[cfg(feature = "tcl-stdlib")]
pub fn tcl_library_report() -> Option<String> {
    vendored_available().then(|| "//zipfs:/app/tcl_library".to_string())
}

/// 构建期（build.rs）生成的 AOT 标准库容器：64B 头 + stored ZIP 全量
/// （条目 + CRC 在构建期一次算好）。运行时校验头/尾魔数后直接挂载。
#[cfg(feature = "tcl-stdlib")]
const EMBEDDED_CONTAINER: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/tcl_stdlib_container.zip"));
const EMBEDDED_HEADER: &[u8] = b"rtcl zipfs embedded tcl library\n";

/// 轻量校验（O(1)）：64B 头魔数 + 末尾 EOCD 签名 `PK\x05\x06`。
/// 容器随二进制内嵌，构建期即固定，无需运行期 CRC/重建。
#[cfg(feature = "tcl-stdlib")]
fn embedded_container_valid(bytes: &[u8]) -> bool {
    bytes.len() >= 64 + 22
        && bytes.starts_with(EMBEDDED_HEADER)
        && &bytes[bytes.len() - 22..bytes.len() - 18] == b"PK\x05\x06"
}

fn_rows! {
    /// Container image mounted at `//zipfs:/app` (tclsh 9.1 layout).  The
    /// file has a 64-byte executable-like prefix so `zipfs info //zipfs:/app`
    /// reports a non-zero archive offset and the extracted tail is a valid ZIP.
    /// 默认 vendored 标准库走构建期 AOT 容器（校验头后直接使用）；仅
    /// `RTCL_TCL_LIBRARY` 覆盖（`deterministic_key=false`）时按给定表现场打包。
    #[cfg(feature = "tcl-stdlib")]
    pub fn tcl_library_container(table: &std::collections::BTreeMap<String, &'static [u8]>,
    deterministic_key: bool,) -> Option<(String, std::borrow::Cow<'static, [u8]>)> {
        if deterministic_key && embedded_container_valid(EMBEDDED_CONTAINER) {
            return Some((
                "<embedded:tcl_library>".to_string(),
                std::borrow::Cow::Borrowed(EMBEDDED_CONTAINER),
            ));
        }
        thread_local! {
            static CACHE: std::cell::Cell<Option<(String, Vec<u8>)>> =
                const { std::cell::Cell::new(None) };
        }
        CACHE.with(|c| {
            let mut slot = c.take();
            if slot.is_none() {
                let mut entries: Vec<(String, &'static [u8])> = table
                    .iter()
                    .map(|(name, bytes)| (format!("tcl_library/{name}"), *bytes))
                    .collect();
                if !table.contains_key("pkgIndex.tcl") {
                    entries.push((
                        "tcl_library/pkgIndex.tcl".to_string(),
                        &include_bytes!("../../data/stdlib_pkg_index.tcl")[..],
                    ));
                }
                let mut data = vec![0u8; 64];
                let hdr = b"rtcl zipfs embedded tcl library\n";
                let n = hdr.len().min(data.len());
                data[..n].copy_from_slice(&hdr[..n]);
                crate::zipfs::build_stored_zip_into(&mut data, &entries);
                let pid = std::process::id();
                let path = std::env::temp_dir().join(format!("rtcl_zipfs_app_{pid}.zip"));
                let path_s = path.to_string_lossy().to_string();
                let up_to_date =
                    std::fs::metadata(&path).is_ok_and(|m| m.len() == data.len() as u64);
                if !up_to_date {
                    let tmp = path.with_extension(format!("tmp{pid}"));
                    if std::fs::write(&tmp, &data).is_ok() && std::fs::rename(&tmp, &path).is_ok() {
                    } else {
                        let _ = std::fs::remove_file(&tmp);
                    }
                }
                slot = Some((path_s, data));
            }
            let out = slot
                .clone()
                .map(|(p, d)| (p, std::borrow::Cow::Owned(d)));
            c.set(slot);
            out
        })
    }
}

// 内嵌脚本树：`<库相对路径>` → 剥注释后的脚本全文（与启动预置同源）。
// tcl-stdlib 默认后本树 = **rtcl 扩展层**（rtcl_ext + ui/http/log/
// rules），挂 `//zipfs:/app/rtcl_ext`——标准库面来自 vendored 真实库
// （`vendored_tcl_tree`，挂 `//zipfs:/app/tcl_library`），两者不混。
#[cfg(feature = "embed-stdlib")]
pub fn embedded_tcl_tree() -> &'static [(&'static str, &'static str)] {
    macro_rules! scripts { ($($name:literal => $file:literal),* $(,)?) => { &[$(($name, include_str!(concat!(env!("OUT_DIR"), "/", $file)))),*] }; }
    scripts!("rtcl_core.tcl" => "rtcl_core.tcl", "rtcl_ext.tcl" => "rtcl_ext.tcl", "ui.tcl" => "ui.tcl", "http.tcl" => "http.tcl", "log.tcl" => "log.tcl", "rules.tcl" => "rules.tcl")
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

/// 内嵌标准库是否可用（index 非空——不再为判空构建整棵 845 键表）。
#[cfg(feature = "tcl-stdlib")]
pub fn vendored_available() -> bool {
    !vendored_stdlib::INDEX.is_empty()
}

/// 按名直查内嵌标准库字节（线性扫 INDEX；仅启动装载 init/history/
/// zipfs_procs 等少数几次，免去整棵进程级 BTreeMap 物化）。
/// stored 条目借用静态切片；压缩 .tcl 条目按需 raw-inflate 成 Cow。
#[cfg(feature = "tcl-stdlib")]
pub fn vendored_lookup(name: &str) -> Option<std::borrow::Cow<'static, [u8]>> {
    use vendored_stdlib::{BLOB, INDEX};
    let &(_, off, csize, usize_, method) = INDEX.iter().find(|(n, ..)| *n == name)?;
    let off = off as usize;
    let raw = &BLOB[off..off + csize as usize];
    if method == 0 {
        Some(std::borrow::Cow::Borrowed(raw))
    } else {
        let out = miniz_oxide::inflate::decompress_to_vec(raw).ok()?;
        (out.len() == usize_ as usize).then_some(std::borrow::Cow::Owned(out))
    }
}

#[cfg(not(feature = "tcl-stdlib"))]
pub fn vendored_lookup(_name: &str) -> Option<std::borrow::Cow<'static, [u8]>> {
    None
}

/// 内嵌容器（校验头/尾魔数后借用静态切片）。
#[cfg(feature = "tcl-stdlib")]
pub fn embedded_tcl_library_container() -> Option<(String, std::borrow::Cow<'static, [u8]>)> {
    embedded_container_valid(EMBEDDED_CONTAINER).then(|| {
        (
            "<embedded:tcl_library>".to_string(),
            std::borrow::Cow::Borrowed(EMBEDDED_CONTAINER),
        )
    })
}

// vendored 树的静态面（ARCH-TODO F1）：`<相对路径> → 'static 字节
// 切片`——stored 条目直接切 BLOB 静态；压缩条目仅在此冷接口物化一次
// （Box::leak，进程级表缓存）。
#[cfg(feature = "tcl-stdlib")]
pub fn vendored_tcl_tree_static() -> TclTree {
    use vendored_stdlib::INDEX;
    INDEX
        .iter()
        .map(|(name, ..)| {
            let b = vendored_lookup(name).expect("indexed stdlib entry missing");
            let slice: &'static [u8] = match b {
                std::borrow::Cow::Borrowed(s) => s,
                std::borrow::Cow::Owned(v) => Box::leak(v.into_boxed_slice()),
            };
            ((*name).to_string(), slice)
        })
        .collect()
}

// vendored 树的进程级共享表（F1 余项——库数据进程级只物化一次）：
// 表首次构建后驻留，每 Interp 装载 = `Rc` 克隆（挂载入卷后只读，
// zipfs mount/unmount 以引用计数为界——卷间隔离不变）。Rc 世界
// （解释器单线程），thread_local 承载。
#[cfg(feature = "tcl-stdlib")]
pub fn vendored_tcl_tree_shared() -> std::rc::Rc<TclTree> {
    // perf-lint:expect(PERF001, reason = "进程级一次物化的库表——内容以 vendored 标准库体积为界（~3.3MB/844 键），非无界增长")
    thread_local! { static SHARED: std::cell::Cell<Option<std::rc::Rc<TclTree>>> = const { std::cell::Cell::new(None) }; }
    SHARED.with(|c| {
        let mut slot = c.take();
        if slot.is_none() {
            slot = Some(std::rc::Rc::new(vendored_tcl_tree_static()));
        }
        let out = std::rc::Rc::clone(slot.as_ref().expect("just populated"));
        c.set(slot);
        out
    })
}

// `RTCL_TCL_LIBRARY` 覆盖目录的进程级共享表（F1 余项）：每目录 walk
// 一次（844 文件 × 每 Interp 的磁盘重读退役——dev 覆盖面也按
// 「进程级物化一次」口径），键 = 目录路径。目录内容进程内的后续
// 变更不重读（walk 结果一次性物化——开发期覆盖语义，见 F2）。
#[cfg(feature = "tcl-stdlib")]
fn walk_override_tree(d: &std::path::Path, rel: &str, files: &mut TclTree) -> std::io::Result<()> {
    for entry in std::fs::read_dir(d)? {
        let p = entry?.path();
        let base = p.file_name().unwrap().to_string_lossy().to_string();
        let name = if rel.is_empty() {
            base
        } else {
            format!("{rel}/{base}")
        };
        if p.is_dir() {
            walk_override_tree(&p, &name, files)?;
        } else {
            files.insert(name, Box::leak(std::fs::read(&p)?.into_boxed_slice()));
        }
    }
    Ok(())
}
#[cfg(feature = "tcl-stdlib")]
pub fn override_tree_shared(dir: &str) -> Result<std::rc::Rc<TclTree>, String> {
    // perf-lint:expect(PERF012, reason = "dev-override disk walk — explicit env only, once per process per dir")
    thread_local! { static OVERRIDES: std::cell::Cell<std::collections::BTreeMap<String, std::rc::Rc<TclTree>>> = const { std::cell::Cell::new(std::collections::BTreeMap::new()) }; }
    if let Some(t) = OVERRIDES.with(|m| {
        let mut map = m.take();
        let hit = map.get(dir).cloned();
        m.set(map);
        hit
    }) {
        return Ok(t);
    }
    let mut files = std::collections::BTreeMap::new();
    walk_override_tree(std::path::Path::new(dir), "", &mut files)
        .map_err(|e| format!("can't read library dir {dir}: {e}"))?;
    #[expect(
        clippy::disallowed_methods,
        reason = "启动期一次性覆盖诊断（boot-time，进程级一次）"
    )]
    let quiet = std::env::var("RTCL_QUIET")
        .map(|v| v != "1" && !v.is_empty())
        .unwrap_or(true);
    if quiet {
        eprintln!("rtcl: RTCL_TCL_LIBRARY override active: {dir} (dev mode; embedded blob bypassed; set RTCL_QUIET=1 to silence)");
    }
    let table = std::rc::Rc::new(files);
    if !table.is_empty() {
        OVERRIDES.with(|m| {
            let mut map = m.take();
            map.insert(dir.to_string(), std::rc::Rc::clone(&table));
            m.set(map);
        });
    }
    Ok(table)
}

#[cfg(not(feature = "tcl-stdlib"))]
#[allow(dead_code)]
pub fn vendored_tcl_tree_static() -> TclTree {
    std::collections::BTreeMap::new()
}
