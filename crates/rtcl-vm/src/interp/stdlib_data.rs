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

/// `RTCL_TCL_LIBRARY` 显式开发期覆盖（ARCH-TODO F2，2026-12-06：
/// 原 `tcl_library_dir` 的「env → 构建期写死的源码检出路径 → blob」
/// 三级回退退役——默认一律走内嵌 blob（测试的路径 = 实际运行的
/// 路径），磁盘目录只作显式覆盖，装载时打一条可关闭的诊断）。
/// 仅认环境变量；空值视同未设。
#[cfg(feature = "tcl-stdlib")]
pub fn tcl_library_override() -> Option<String> {
    #[expect(
        clippy::disallowed_methods,
        reason = "启动期一次性配置读取（库目录覆盖），非计算热路径"
    )]
    if let Ok(d) = std::env::var("RTCL_TCL_LIBRARY") {
        if !d.is_empty() {
            return Some(d);
        }
    }
    None
}

/// `::tcl_library`/pkgconfig scriptdir 的生效报告值：tcl-stdlib feature
/// 下 vendored blob 恒在（build.rs 打包仓内 vendored 树）→ oracle
/// 同形 zipfs 面 `//zipfs:/app/tcl_library`。
#[cfg(feature = "tcl-stdlib")]
pub fn tcl_library_report() -> Option<String> {
    if vendored_tcl_tree_static().is_empty() {
        None
    } else {
        Some("//zipfs:/app/tcl_library".to_string())
    }
}

/// Build/reuse the process-wide container image for the embedded Tcl
/// standard library, mounted at `//zipfs:/app` (tclsh 9.1 layout).  The
/// file has a 64-byte executable-like prefix so `zipfs info //zipfs:/app`
/// reports a non-zero archive offset and the extracted tail is a valid ZIP.
#[cfg(feature = "tcl-stdlib")]
pub fn tcl_library_container(
    table: &std::collections::BTreeMap<String, &'static [u8]>,
    deterministic_key: bool,
) -> Option<(String, Vec<u8>)> {
    thread_local! {
        static CACHE: std::cell::RefCell<Option<(String, Vec<u8>)>> =
            const { std::cell::RefCell::new(None) };
    }
    CACHE.with(|c| {
        let mut slot = c.borrow_mut();
        if slot.is_none() {
            let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
            for (name, bytes) in table.iter() {
                entries.push((format!("tcl_library/{}", name), bytes.to_vec()));
            }
            // Oracle's installed zipfs tree carries the generated root
            // package manifest (unix/libtcl9.1.0.zip tcl_library/pkgIndex.tcl);
            // the source library dir does not.  Supply it for the mounted
            // view so package resolution matches the oracle installation.
            if !table.contains_key("pkgIndex.tcl") {
                entries.push((
                    "tcl_library/pkgIndex.tcl".to_string(),
                    br#"###
# Package manifest for all Tcl packages included in the /library file system
###
apply {{dir} {
  set isafe [interp issafe]
  foreach {safe package version file} {
    0 http            2.10.2 {http http.tcl}
    1 msgcat          1.7.1  {msgcat msgcat.tcl}
    1 opt             0.4.10 {opt optparse.tcl}
    0 cookiejar       0.2.0  {cookiejar cookiejar.tcl}
    0 tcl::idna       1.0.1  {cookiejar idna.tcl}
    0 platform        1.2.0  {platform platform.tcl}
    0 platform::shell 1.1.4  {platform shell.tcl}
    1 tcltest         2.6.0 {tcltest tcltest.tcl}
  } {
    if {$isafe && !$safe} continue
    package ifneeded $package $version  [list source [file join $dir {*}$file]]
  }
}} $dir
"#
                    .to_vec(),
                ));
            }
            let zip = crate::zipfs::build_stored_zip(&entries);
            let mut data = vec![0u8; 64];
            let hdr = b"rtcl zipfs embedded tcl library\n";
            let n = hdr.len().min(data.len());
            data[..n].copy_from_slice(&hdr[..n]);
            data.extend_from_slice(&zip);
            let pid = std::process::id();
            // Content-addressed path keyed by the stdlib build hash: every process shares
            // one file and reuses it while the size matches.  Per-pid paths leaked 3.6MB
            // per rtcl invocation and eventually filled /tmp, breaking auto_load tests.
            let path = if deterministic_key {
                std::env::temp_dir().join(format!(
                    "rtcl_zipfs_app_{:016x}_{}.zip",
                    vendored_stdlib::BLOB_HASH,
                    data.len()
                ))
            } else {
                std::env::temp_dir().join(format!("rtcl_zipfs_app_{pid}.zip"))
            };
            let path_s = path.to_string_lossy().to_string();
            let up_to_date = std::fs::metadata(&path)
                .map(|m| m.len() == data.len() as u64)
                .unwrap_or(false);
            if up_to_date {
                *slot = Some((path_s, data));
            } else {
                let tmp = path.with_extension(format!("tmp{pid}"));
                if std::fs::write(&tmp, &data).is_ok() && std::fs::rename(&tmp, &path).is_ok() {
                    *slot = Some((path_s, data));
                } else {
                    let _ = std::fs::remove_file(&tmp);
                }
            }
        }
        slot.clone()
    })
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
        (
            "http.tcl",
            include_str!(concat!(env!("OUT_DIR"), "/http.tcl")),
        ),
        (
            "log.tcl",
            include_str!(concat!(env!("OUT_DIR"), "/log.tcl")),
        ),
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

/// vendored 树的零拷贝面（ARCH-TODO F1）：`<相对路径> → 'static 字节
/// 切片`——直接切 BLOB 静态（INDEX 已是 (name, off, len)），装载路径
/// 不再每文件一份堆拷贝。
#[cfg(feature = "tcl-stdlib")]
pub fn vendored_tcl_tree_static() -> std::collections::BTreeMap<String, &'static [u8]> {
    use vendored_stdlib::{BLOB, INDEX};
    INDEX
        .iter()
        .map(|(name, off, len)| {
            (
                (*name).to_string(),
                &BLOB[*off as usize..(*off + *len) as usize],
            )
        })
        .collect()
}

/// vendored 树的进程级共享表（F1 余项——库数据进程级只物化一次）：
/// 表首次构建后驻留，每 Interp 装载 = `Rc` 克隆（挂载入卷后只读，
/// zipfs mount/unmount 以引用计数为界——卷间隔离不变）。Rc 世界
/// （解释器单线程），thread_local 承载。
#[cfg(feature = "tcl-stdlib")]
pub fn vendored_tcl_tree_shared() -> std::rc::Rc<std::collections::BTreeMap<String, &'static [u8]>>
{
    // perf-lint:expect(PERF001, reason = "进程级一次物化的库表——内容以 vendored 标准库体积为界（~3.3MB/844 键），非无界增长")
    thread_local! {
        static SHARED: std::cell::RefCell<
            Option<std::rc::Rc<std::collections::BTreeMap<String, &'static [u8]>>>,
        > = const { std::cell::RefCell::new(None) };
    }
    SHARED.with(|c| {
        let mut slot = c.borrow_mut();
        if slot.is_none() {
            *slot = Some(std::rc::Rc::new(vendored_tcl_tree_static()));
        }
        std::rc::Rc::clone(slot.as_ref().expect("just populated"))
    })
}

/// `RTCL_TCL_LIBRARY` 覆盖目录的进程级共享表（F1 余项）：每目录 walk
/// 一次（844 文件 × 每 Interp 的磁盘重读退役——dev 覆盖面也按
/// 「进程级物化一次」口径），键 = 目录路径。目录内容进程内的后续
/// 变更不重读（walk 结果一次性物化——开发期覆盖语义，见 F2）。
#[cfg(feature = "tcl-stdlib")]
pub fn override_tree_shared(
    dir: &str,
) -> Result<std::rc::Rc<std::collections::BTreeMap<String, &'static [u8]>>, String> {
    // perf-lint:expect(PERF012, reason = "dev-override disk walk — explicit env only, once per process per dir")
    fn walk(
        d: &std::path::Path,
        rel: &str,
        files: &mut std::collections::BTreeMap<String, &'static [u8]>,
    ) -> std::io::Result<()> {
        for entry in std::fs::read_dir(d)? {
            let p = entry?.path();
            let name = if rel.is_empty() {
                p.file_name().unwrap().to_string_lossy().to_string()
            } else {
                format!("{rel}/{}", p.file_name().unwrap().to_string_lossy())
            };
            if p.is_dir() {
                walk(&p, &name, files)?;
            } else {
                let bytes: &'static [u8] = Box::leak(std::fs::read(&p)?.into_boxed_slice());
                files.insert(name, bytes);
            }
        }
        Ok(())
    }
    thread_local! {
        static OVERRIDES: std::cell::RefCell<
            std::collections::BTreeMap<String, std::rc::Rc<std::collections::BTreeMap<String, &'static [u8]>>>,
        > = std::cell::RefCell::new(std::collections::BTreeMap::new());
    }
    if let Some(t) = OVERRIDES.with(|m| m.borrow().get(dir).cloned()) {
        return Ok(t);
    }
    let mut files = std::collections::BTreeMap::new();
    walk(std::path::Path::new(dir), "", &mut files)
        .map_err(|e| format!("can't read library dir {dir}: {e}"))?;
    // 一次性诊断（F2：覆盖生效可见；RTCL_QUIET=1 关）——walk 每次
    // 进程只发生一次，诊断随之一次（原每 Interp 一条）。
    #[expect(
        clippy::disallowed_methods,
        reason = "启动期一次性覆盖诊断（boot-time，进程级一次）"
    )]
    if std::env::var("RTCL_QUIET")
        .map(|v| v != "1" && !v.is_empty())
        .unwrap_or(true)
    {
        eprintln!(
            "rtcl: RTCL_TCL_LIBRARY override active: {dir} (dev mode; embedded blob bypassed; set RTCL_QUIET=1 to silence)"
        );
    }
    let table = std::rc::Rc::new(files);
    if !table.is_empty() {
        OVERRIDES.with(|m| {
            m.borrow_mut()
                .insert(dir.to_string(), std::rc::Rc::clone(&table))
        });
    }
    Ok(table)
}

#[cfg(not(feature = "tcl-stdlib"))]
#[allow(dead_code)]
pub fn vendored_tcl_tree_static() -> std::collections::BTreeMap<String, &'static [u8]> {
    std::collections::BTreeMap::new()
}

/// `//zipfs:/app/rtcl_ext/<name>` 命中内嵌树？（file exists 面——
/// rtcl 扩展层专属挂载，标准库面走 vendored 卷）。
#[allow(dead_code)]
pub fn embedded_exists(path: &str) -> bool {
    let prefix = "app/rtcl_ext/";
    let Some(rel) = path.strip_prefix(prefix) else {
        return false;
    };
    embedded_tcl_tree().iter().any(|(n, _)| *n == rel)
}

/// 内嵌脚本内容（`file read`/`source` 面的支撑；未命中 = None）。
#[allow(dead_code)]
pub fn embedded_read(path: &str) -> Option<&'static str> {
    let prefix = "app/rtcl_ext/";
    let rel = path.strip_prefix(prefix)?;
    embedded_tcl_tree()
        .iter()
        .find(|(n, _)| *n == rel)
        .map(|(_, c)| *c)
}
