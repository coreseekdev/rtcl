//! Build-time comment and whitespace stripping for embedded `.tcl` scripts.
//!
//! Replaces full-line `#` comments and blank lines with bare `\n` and trims
//! leading/trailing horizontal indentation on code lines.  Keeping one `\n`
//! per original line preserves exact line numbers for `errorInfo` while
//! shrinking `.rodata` by ~37 KiB across stdlib/ui/http/log/rules.

use std::env;

#[path = "src/zipstored.rs"]
mod zipstored;
use std::fs;
use std::path::Path;

const EMBEDDED_TCL: &[&str] = &["rtcl_ext.tcl", "ui.tcl", "http.tcl", "log.tcl", "rules.tcl"];

fn ends_with_odd_backslashes(s: &str) -> bool {
    s.bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 1
}

/// Trim trailing ASCII spaces/tabs without eating an escaped space/tab (`\ `).
fn trim_end_safe(s: &str) -> &str {
    let trimmed = s.trim_end_matches([' ', '\t']);
    if trimmed.len() < s.len() && ends_with_odd_backslashes(trimmed) {
        // Keep the single escaped whitespace byte immediately after `\`.
        &s[..trimmed.len() + 1]
    } else {
        trimmed
    }
}

fn strip_tcl_preserving_lines(src: &str) -> String {
    let mut out = String::with_capacity(src.len() / 2);
    let mut prev_bs_cont = false;
    let mut in_comment_cont = false;

    for raw in src.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if in_comment_cont {
            in_comment_cont = ends_with_odd_backslashes(line);
            out.push('\n');
            continue;
        }
        let lead_trimmed = line.trim_start_matches([' ', '\t']);
        if !prev_bs_cont && (lead_trimmed.is_empty() || lead_trimmed.starts_with('#')) {
            if lead_trimmed.starts_with('#') {
                in_comment_cont = ends_with_odd_backslashes(lead_trimmed);
            }
            out.push('\n');
            continue;
        }
        let code = trim_end_safe(lead_trimmed);
        prev_bs_cont = ends_with_odd_backslashes(code);
        out.push_str(code);
        out.push('\n');
    }

    // `split('\n')` emits a trailing empty element when `src` ends with `\n`.
    if src.ends_with('\n') && out.ends_with('\n') {
        out.pop();
    }
    out
}

fn main() {
    #[expect(
        clippy::disallowed_methods,
        reason = "build script：cargo 注入的标准环境变量，编译期一次性读取"
    )]
    let out_dir = env::var("OUT_DIR").expect("OUT_DIR not set");
    #[expect(
        clippy::disallowed_methods,
        reason = "build script：cargo 注入的标准环境变量，编译期一次性读取"
    )]
    let manifest_dir = env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR not set");

    vendor_tcl_stdlib();

    for name in EMBEDDED_TCL {
        let src_path = Path::new(&manifest_dir).join("src").join(name);
        println!("cargo:rerun-if-changed={}", src_path.display());
        let src = fs::read_to_string(&src_path)
            .unwrap_or_else(|e| panic!("failed to read {}: {}", src_path.display(), e));
        let stripped = strip_tcl_preserving_lines(&src);
        let dst_path = Path::new(&out_dir).join(name);
        fs::write(&dst_path, stripped)
            .unwrap_or_else(|e| panic!("failed to write {}: {}", dst_path.display(), e));
    }
}

/// tcl-stdlib feature：vendored 真实 Tcl 标准库（../tcl-stdlib/）打包为
/// 单一 blob + 路径索引（wasm 统一 embed-stdlib 形——运行时无磁盘）。
/// 数据文件（tzdata/encoding/msgs/tclIndex/.enc）一并入卷；license.terms
/// /VERSION 除外。native 有磁盘时 load_tcl_library 优先走目录，blob 为
/// 回落面——两条路径内容同一份。
fn vendor_tcl_stdlib() {
    #[expect(
        clippy::disallowed_methods,
        reason = "build script：cargo 注入的 feature 开关环境变量，编译期一次性读取"
    )]
    let stdlib_on = std::env::var("CARGO_FEATURE_TCL_STDLIB").is_ok();
    if !stdlib_on {
        return;
    }
    #[expect(
        clippy::disallowed_methods,
        reason = "build script：cargo 注入的标准环境变量，编译期一次性读取"
    )]
    let manifest_dir = env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR not set");
    #[expect(
        clippy::disallowed_methods,
        reason = "build script：cargo 注入的标准环境变量，编译期一次性读取"
    )]
    let out_dir = env::var("OUT_DIR").expect("OUT_DIR not set");
    let out_dir = std::path::Path::new(&out_dir);
    let root = std::path::Path::new(&manifest_dir).join("tcl-stdlib");
    if !root.join("init.tcl").exists() {
        return;
    }
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    fn walk(dir: &std::path::Path, rel: &str, files: &mut Vec<(String, Vec<u8>)>) {
        let rd = match std::fs::read_dir(dir) {
            Ok(rd) => rd,
            Err(_) => return,
        };
        let mut entries: Vec<std::path::PathBuf> = rd.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            let name = if rel.is_empty() {
                p.file_name().unwrap().to_string_lossy().to_string()
            } else {
                format!("{rel}/{}", p.file_name().unwrap().to_string_lossy())
            };
            if p.is_dir() {
                walk(&p, &name, files);
            } else if let Ok(data) = std::fs::read(&p) {
                files.push((name, data));
            }
        }
    }
    walk(&root, "", &mut files);
    files.retain(|(n, _)| n != "license.terms" && n != "VERSION");
    // X12/N8（oracle zipfs 布局钉形 2026-12-07）：dde = Windows DDE
    // 扩展——oracle 的 unix 卷不含（glob
    // //zipfs:/app/tcl_library/*/pkgIndex.tcl = 7 项、无 dde）。unix
    // 目标打包面剔除。
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        files.retain(|(n, _)| !n.starts_with("dde/"));
    }

    let mut blob: Vec<u8> = Vec::with_capacity(6 << 20);
    let _index: String =
        String::from("// GENERATED by build.rs (vendor_tcl_stdlib) — vendored Tcl stdlib\n");
    // 完整模块体：blob 静态 + 索引静态（stdlib_data::vendored_stdlib
    // 整文件 include）。
    let mut index: String = String::new();
    index.push_str("pub(crate) static BLOB: &[u8] = include_bytes!(concat!(env!(\"OUT_DIR\"), \"/tcl_stdlib_blob\"));\n");
    index.push_str("pub(crate) static INDEX: &[(&str, u32, u32)] = &[\n");
    for (name, data) in &files {
        #[expect(
            clippy::format_push_string,
            reason = "build script 一次性索引生成——可读性优先，热路径规则不适用"
        )]
        index.push_str(&format!("({:?}, {}, {}),\n", name, blob.len(), data.len()));
        blob.extend_from_slice(data);
    }
    index.push_str("];\n");
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in &blob {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    index.push_str(&format!(
        "pub(crate) const BLOB_HASH: u64 = 0x{hash:016x};\n"
    ));
    fs::write(&out_dir.join("tcl_stdlib_blob"), &blob)
        .unwrap_or_else(|e| panic!("failed to write tcl_stdlib_blob: {e}"));
    fs::write(&out_dir.join("tcl_stdlib_index.rs"), index)
        .unwrap_or_else(|e| panic!("failed to write tcl_stdlib_index.rs: {e}"));
    // AOT zipfs 容器：构建期一次成型（64B 头 + stored ZIP 全量，含逐文件
    // CRC）。运行时只需校验头/尾魔数直接挂载——零重建、零 CRC、零临时
    // 文件/缓存。
    let mut entries: Vec<(String, &[u8])> = files
        .iter()
        .map(|(n, d)| (format!("tcl_library/{n}"), d.as_slice()))
        .collect();
    if !files.iter().any(|(n, _)| n == "pkgIndex.tcl") {
        entries.push((
            "tcl_library/pkgIndex.tcl".to_string(),
            include_bytes!("data/stdlib_pkg_index.tcl"),
        ));
    }
    let mut container = vec![0u8; 64];
    let hdr = b"rtcl zipfs embedded tcl library\n";
    let n = hdr.len().min(container.len());
    container[..n].copy_from_slice(&hdr[..n]);
    let est: usize = entries
        .iter()
        .map(|(nm, d)| 76 + 2 * nm.len() + d.len())
        .sum::<usize>()
        + 86;
    container.reserve(est);
    zipstored::build_stored_zip_into(&mut container, &entries);
    fs::write(&out_dir.join("tcl_stdlib_container.zip"), &container)
        .unwrap_or_else(|e| panic!("failed to write tcl_stdlib_container.zip: {e}"));
    println!("cargo:rerun-if-changed={}", root.display());
    println!("cargo:rerun-if-changed=data/stdlib_pkg_index.tcl");
}
