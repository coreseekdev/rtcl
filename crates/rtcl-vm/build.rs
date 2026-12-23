//! Build-time comment and whitespace stripping for embedded `.tcl` scripts.
//!
//! Replaces full-line `#` comments and blank lines with bare `\n` and trims
//! leading/trailing horizontal indentation on code lines.  Keeping one `\n`
//! per original line preserves exact line numbers for `errorInfo` while
//! shrinking `.rodata` by ~37 KiB across stdlib/ui/http/log/rules.

// Build script only: CARGO_* / feature env reads happen once at compile
// time; they never execute in the interpreter hot path.
#![expect(
    clippy::disallowed_methods,
    reason = "build script: CARGO_* env read once at compile time, not runtime hot path"
)]

use std::env;
use std::fmt::Write as _;

#[path = "src/zipstored.rs"]
mod zipstored;
use std::fs;
use std::path::Path;

const EMBEDDED_TCL: &[&str] = &[
    "rtcl_core.tcl",
    "rtcl_ext.tcl",
    "ui.tcl",
    "http.tcl",
    "log.tcl",
    "rules.tcl",
];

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

    build_stdlib_aot(&out_dir, &manifest_dir);
    build_embedded_bytecode_modules(&out_dir);
}

/// Build-time ByteCodeUnits for the embedded Tcl command modules
/// (ui/http/log/rules): install unit + namespace teardown unit.  The
/// runtime module loader executes these units directly on the VM — no
/// runtime eval/compile and no host_call ABI.
fn build_embedded_bytecode_modules(out_dir: &str) {
    let root = Path::new(out_dir);
    for name in ["ui", "http", "log", "rules"] {
        let src = fs::read_to_string(root.join(format!("{name}.tcl")))
            .unwrap_or_else(|e| panic!("failed to read {name}.tcl: {e}"));
        let code = rtcl_parser::Compiler::compile_script(&src)
            .unwrap_or_else(|e| panic!("compile {name}.tcl: {e}"));
        let bytes =
            rtcl_ir::encode_unit(&code).unwrap_or_else(|e| panic!("encode {name}.rtbc: {e}"));
        fs::write(root.join(format!("{name}.rtbc")), bytes)
            .unwrap_or_else(|e| panic!("write {name}.rtbc: {e}"));
        let unload = format!(
            "namespace delete ::{name}
"
        );
        let ucode = rtcl_parser::Compiler::compile_script(&unload)
            .unwrap_or_else(|e| panic!("compile {name} unload: {e}"));
        let ubytes =
            rtcl_ir::encode_unit(&ucode).unwrap_or_else(|e| panic!("encode {name} unload: {e}"));
        fs::write(root.join(format!("{name}.unload.rtbc")), ubytes)
            .unwrap_or_else(|e| panic!("write {name}.unload.rtbc: {e}"));
    }
}

/// FNV-1a 64 (与 rtcl-ir codec 的源码指纹同式).
fn aot_fnv1a64(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// boot 脚本编译形状的 mathop 折叠集（与 runtime `mathop_fold_heads`
/// 在全局命名空间的输出一致：qualified + relative 两形）。
fn canonical_mathop_folds() -> Vec<String> {
    let mut v = Vec::new();
    for &h in rtcl_parser::compiler::ASSOC_MATHOP_HEADS {
        v.push(format!("::tcl::mathop::{h}"));
        v.push(format!("tcl::mathop::{h}"));
    }
    v.sort();
    v
}

/// 编译一个 boot 脚本为 v1 单元字节码（形状与 boot 期 `compile_eval_unit`
/// 相同：无遮蔽/无 trace/非诊断/raw_strings=false/默认深度；非 foreach
/// 脚本走顶层 slot 形）。
fn compile_boot_unit(source: &str, max_depth: usize) -> Result<Vec<u8>, String> {
    use rtcl_parser::{CompileDepth, Compiler, ParseOptions, ScriptUnit, Word};
    let unit = ScriptUnit::parse_with_options(source, ParseOptions { raw_strings: false })
        .map_err(|e| format!("parse error: {e}"))?;
    let folds = canonical_mathop_folds();
    let has_foreach = unit.commands.iter().any(|c| {
        c.words
            .first()
            .map(|w| matches!(w, Word::Literal(n) if n == "foreach" || n == "lmap"))
            == Some(true)
    });
    let ScriptUnit { source, commands } = unit;
    let depth = CompileDepth {
        base_levels: 0,
        max_depth,
    };
    let code = if has_foreach {
        Compiler::compile_unit_skipping_cl_depth_raw(
            source,
            &commands,
            &[],
            &folds,
            false,
            false,
            None,
            depth,
            false,
            &rtcl_parser::NoCommandEmitters,
        )
    } else {
        Compiler::compile_unit_toplevel_skipping_cl_depth_raw(
            source,
            &commands,
            &[],
            &folds,
            false,
            false,
            None,
            depth,
            false,
            &rtcl_parser::NoCommandEmitters,
        )
    };
    rtcl_ir::encode_unit(&code)
}

/// 构建期 AOT：stdlib boot 脚本（init/history/zipfs_procs/rtcl_ext）直接
/// 编译成 ByteCodeUnit v1 容器（`RTBA`）内嵌产物——运行时按源文本指纹
/// 直取并执行同一 VM，不经 parse/compile。OO 相关 stdlib 包不在此列。
fn compile_general_unit(source: &str, max_depth: usize) -> Result<Vec<u8>, String> {
    use rtcl_parser::{CompileDepth, Compiler, ParseOptions, ScriptUnit};
    let unit = ScriptUnit::parse_with_options(source, ParseOptions { raw_strings: false })
        .map_err(|e| format!("parse error: {e}"))?;
    let folds = canonical_mathop_folds();
    let ScriptUnit { source, commands } = unit;
    let depth = CompileDepth {
        base_levels: 0,
        max_depth,
    };
    let code = Compiler::compile_unit_skipping_cl_depth_raw(
        source,
        &commands,
        &[],
        &folds,
        false,
        false,
        None,
        depth,
        false,
        &rtcl_parser::NoCommandEmitters,
    );
    rtcl_ir::encode_unit_external_source(&code)
}

fn collect_stdlib_tcl(root: &Path, rel: &mut String, out: &mut Vec<String>) {
    let Ok(rd) = fs::read_dir(root) else { return };
    let mut entries: Vec<_> = rd.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for ent in entries {
        let name = ent.file_name().to_string_lossy().to_string();
        let path = ent.path();
        if path.is_dir() {
            let saved = rel.len();
            if !rel.is_empty() {
                rel.push('/');
            }
            rel.push_str(&name);
            if !matches!(name.as_str(), "msgcat" | "cookiejar") && !name.contains("auto_mkindex") {
                collect_stdlib_tcl(&path, rel, out);
            }
            rel.truncate(saved);
        } else if name.ends_with(".tcl") && !name.contains("auto_mkindex") {
            out.push(if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            });
        }
    }
}

/// Build-time AOT: stdlib boot + general stdlib scripts (source/eval normal
/// shape).  Entries carry a shape byte: 0 = boot/toplevel shape, 1 = normal
/// (non-toplevel) shape for runtime-eval'd stdlib files.
fn build_stdlib_aot(out_dir: &str, manifest_dir: &str) {
    let stdlib_on = env::var("CARGO_FEATURE_TCL_STDLIB").is_ok();
    let ext_on = env::var("CARGO_FEATURE_EXT_RTCL").is_ok();
    let mut sources: Vec<(String, String, u8)> = Vec::new();
    let mut mini_sources: Vec<String> = Vec::new();
    if stdlib_on {
        let root = Path::new(manifest_dir).join("tcl-stdlib");
        for name in ["init.tcl", "history.tcl", "zipfs_procs.tcl"] {
            if let Ok(src) = fs::read_to_string(root.join(name)) {
                sources.push((name.to_string(), src, 0));
            }
        }
        let mut names = Vec::new();
        collect_stdlib_tcl(&root, &mut String::new(), &mut names);
        for name in names {
            if let Ok(src) = fs::read_to_string(root.join(&name)) {
                sources.push((name, src, 1));
            }
        }
    }
    if !stdlib_on && env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") {
        let root = Path::new(manifest_dir).join("tcl-stdlib");
        for name in [
            "parray.tcl",
            "readfile.tcl",
            "writefile.tcl",
            "foreachline.tcl",
        ] {
            if let Ok(src) = fs::read_to_string(root.join(name)) {
                mini_sources.push(src.clone());
                // General (non-toplevel) AOT shape: the wasm mini prelude is
                // executed through the same general stdlib lookup/decoder
                // path as native source/eval'd stdlib units.
                sources.push((name.to_string(), src, 1));
            }
        }
    }
    if let Ok(src) = fs::read_to_string(Path::new(out_dir).join("rtcl_core.tcl")) {
        sources.push(("rtcl_core.tcl".to_string(), src, 0));
    }
    if ext_on {
        let p = Path::new(out_dir).join("rtcl_ext.tcl");
        if let Ok(src) = fs::read_to_string(&p) {
            sources.push(("rtcl_ext.tcl".to_string(), src, 0));
        }
    }
    let max_depth = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("wasm32") => 150usize,
        _ => 1000usize,
    };
    // 多个 bytecode 容器：每个脚本一个独立 .rtbc 容器文件（boot 形自含
    // 源码——启动直接执行无需读 tcl-stdlib 原文；general 形外置源码以源
    // 文本指纹索引，供 source/eval 命中）。元数据表集中一处（一页），
    // 查取只触目标容器页。
    let aot_dir = Path::new(out_dir).join("aot");
    let _ = fs::create_dir_all(&aot_dir);
    let mut meta = String::from("pub(crate) const AOT_MATHOP_FOLDS: &[&str] = &[\n");
    for f in canonical_mathop_folds() {
        let _ = writeln!(meta, "    {:?},", f);
    }
    meta.push_str("];\n");
    meta.push_str("pub(crate) const AOT_MINI_SCRIPTS: &[&str] = &[\n");
    for src in &mini_sources {
        let _ = writeln!(meta, "    {:?},", src);
    }
    meta.push_str("];\n");
    meta.push_str("pub(crate) static AOT_ENTRIES: &[AotEntry] = &[\n");
    for (i, (name, src, kind)) in sources.iter().enumerate() {
        let unit = if *kind == 0 {
            compile_boot_unit(src, max_depth)
        } else {
            compile_general_unit(src, max_depth)
        }
        .unwrap_or_else(|e| panic!("stdlib AOT compile failed for {name}: {e}"));
        // general 容器（按需 source 命中）raw-DEFLATE 存储：std 库全部
        // 未用脚本的字节码/字符串表占 .rodata ~479KB，压缩后 ~146KB；
        // 启动路径的 boot 形容器保持裸存，零解压零临时堆峰值变化。
        let (stored, compressed) = if *kind == 1 {
            (miniz_oxide::deflate::compress_to_vec_zlib(&unit, 9), true)
        } else {
            (unit, false)
        };
        let file = format!("{i:02}.rtbc");
        fs::write(aot_dir.join(&file), &stored).unwrap_or_else(|e| panic!("write aot/{file}: {e}"));
        let hash = aot_fnv1a64(src.as_bytes());
        let _ = writeln!(
            meta,
            "    AotEntry {{ name: {:?}, kind: {}, compressed: {}, source_len: {}, source_hash: 0x{:016x}, unit: include_bytes!(concat!(env!(\"OUT_DIR\"), \"/aot/{file}\")) }},",
            name, kind, compressed, src.len(), hash
        );
    }
    meta.push_str("];\n");
    fs::write(Path::new(out_dir).join("tcl_stdlib_aot_meta.rs"), meta)
        .unwrap_or_else(|e| panic!("failed to write tcl_stdlib_aot_meta.rs: {e}"));
    if !sources.is_empty() {
        println!(
            "cargo:rerun-if-changed={}",
            Path::new(manifest_dir).join("tcl-stdlib").display()
        );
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

    // AOT zipfs 容器：构建期一次成型（64B 头 + stored ZIP 全量，含逐文件
    // CRC）。运行时只需校验头/尾魔数直接挂载——零重建、零 CRC、零临时
    // 文件/缓存。vendored 树的静态切片直接指向容器内数据区（单一副本，
    // 不再另嵌一份同样的 blob）。
    // 非脚本数据（encoding/*.enc、tzdata、msgs 等）逐条 raw-DEFLATE 存
    // （解压由 zipfs 读路径承担，二进制体积大减）；普通 .tcl 脚本同样
    // 压缩（AOT 执行不读源码；source/open 访问时 zipfs/vendored_lookup
    // 按需解压，只有被访问的脚本进入堆/RSS）。仅 boot 三脚本保持 stored
    // 作为形状不符/覆盖回退的零拷贝路径。
    let compress_entry = |n: &str, d: &[u8]| -> Option<Vec<u8>> {
        if matches!(n, "init.tcl" | "history.tcl" | "zipfs_procs.tcl") {
            return None;
        }
        let c = miniz_oxide::deflate::compress_to_vec(d, 9);
        (c.len() + 16 < d.len()).then_some(c)
    };
    let mut entries: Vec<(String, &[u8], Option<Vec<u8>>)> = files
        .iter()
        .map(|(n, d)| {
            let full = format!("tcl_library/{n}");
            let comp = compress_entry(n, d);
            (full, d.as_slice(), comp)
        })
        .collect();
    if !files.iter().any(|(n, _)| n == "pkgIndex.tcl") {
        entries.push((
            "tcl_library/pkgIndex.tcl".to_string(),
            &include_bytes!("data/stdlib_pkg_index.tcl")[..],
            None,
        ));
    }
    let mut container = vec![0u8; 64];
    let hdr = b"rtcl zipfs embedded tcl library\n";
    let n = hdr.len().min(container.len());
    container[..n].copy_from_slice(&hdr[..n]);
    zipstored::build_zip_into(&mut container, &entries);
    fs::write(&out_dir.join("tcl_stdlib_container.zip"), &container)
        .unwrap_or_else(|e| panic!("failed to write tcl_stdlib_container.zip: {e}"));

    // 容器本地头表 → (数据绝对偏移, 长度, 方法)（build_zip_into 只写
    // 无 extra 的标准本地头；顺序读到头表结束即停）。
    let mut offsets: std::collections::HashMap<String, (u32, u32, u32, u16)> =
        std::collections::HashMap::new();
    let mut p = 64usize;
    while p + 30 <= container.len() && &container[p..p + 4] == b"PK\x03\x04" {
        let method = u16::from_le_bytes(container[p + 8..p + 10].try_into().unwrap_or([0; 2]));
        let csize =
            u32::from_le_bytes(container[p + 18..p + 22].try_into().unwrap_or([0; 4])) as usize;
        let usize_ =
            u32::from_le_bytes(container[p + 22..p + 26].try_into().unwrap_or([0; 4])) as usize;
        let nlen =
            u16::from_le_bytes(container[p + 26..p + 28].try_into().unwrap_or([0; 2])) as usize;
        let xlen =
            u16::from_le_bytes(container[p + 28..p + 30].try_into().unwrap_or([0; 2])) as usize;
        let name_start = p + 30;
        let Ok(name) = std::str::from_utf8(&container[name_start..name_start + nlen]) else {
            break;
        };
        let data_start = name_start + nlen + xlen;
        offsets.insert(
            name.to_string(),
            (data_start as u32, csize as u32, usize_ as u32, method),
        );
        p = data_start + csize;
    }

    // 完整模块体：BLOB 借用容器静态 + 索引静态（stdlib_data::
    // vendored_stdlib 整文件 include）。INDEX 收全部条目（off, csize,
    // usize, method）：stored 走静态切片，压缩条目按需解压成 Cow。
    let mut index: String = String::new();
    index.push_str("pub(crate) static BLOB: &[u8] = super::EMBEDDED_CONTAINER;\n");
    index.push_str("pub(crate) static INDEX: &[(&str, u32, u32, u32, u16)] = &[\n");
    for (name, data) in &files {
        let key = format!("tcl_library/{name}");
        let Some(&(off, csize, usize_, method)) = offsets.get(&key) else {
            panic!("container missing entry {key}");
        };
        assert_eq!(
            usize_ as usize,
            data.len(),
            "container entry size drift for {key}"
        );
        if method == 0 {
            assert_eq!(csize, usize_, "stored entry size drift for {key}");
        }
        let _ = writeln!(
            index,
            "({:?}, {}, {}, {}, {}),",
            name, off, csize, usize_, method
        );
    }
    index.push_str("];\n");
    fs::write(&out_dir.join("tcl_stdlib_index.rs"), index)
        .unwrap_or_else(|e| panic!("failed to write tcl_stdlib_index.rs: {e}"));
    println!("cargo:rerun-if-changed={}", root.display());
    println!("cargo:rerun-if-changed=data/stdlib_pkg_index.tcl");
}
