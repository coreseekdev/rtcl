//! Embed the Tcl 9.1 stdlib script tree + wasm prelude scripts into a
//! generated static blob/index for the separately built stdlib wasm module.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn collect(
    dir: &Path,
    rel: &str,
    keep: &dyn Fn(&Path, &str) -> bool,
    out: &mut Vec<(String, Vec<u8>)>,
) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        let name = if rel.is_empty() {
            p.file_name().unwrap().to_string_lossy().to_string()
        } else {
            format!("{rel}/{}", p.file_name().unwrap().to_string_lossy())
        };
        if p.is_dir() {
            collect(&p, &name, keep, out);
        } else if keep(&p, &name) {
            if let Ok(data) = fs::read(&p) {
                out.push((name, data));
            }
        }
    }
}

fn main() {
    let manifest_dir = env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR");
    let out_dir = env::var("OUT_DIR").expect("OUT_DIR");
    let root = Path::new(&manifest_dir);
    let stdlib_dir = root.join("../rtcl-vm/tcl-stdlib");
    let src_dir = root.join("../rtcl-vm/src");

    println!("cargo:rerun-if-changed={}", stdlib_dir.display());
    println!("cargo:rerun-if-changed={}", src_dir.display());
    for f in ["rtcl_ext.tcl", "ui.tcl", "http.tcl", "log.tcl", "rules.tcl"] {
        println!("cargo:rerun-if-changed={}", src_dir.join(f).display());
    }

    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    collect(
        &stdlib_dir,
        "tcl_library",
        &|p, _name| {
            let fname = p.file_name().and_then(|f| f.to_str()).unwrap_or("");
            fname.ends_with(".tcl") || fname == "tclIndex" || fname == "VERSION"
        },
        &mut files,
    );
    let mut prelude: Vec<(String, Vec<u8>)> = Vec::new();
    for f in ["rtcl_ext.tcl", "ui.tcl", "http.tcl", "log.tcl", "rules.tcl"] {
        let path = src_dir.join(f);
        if let Ok(data) = fs::read(&path) {
            prelude.push((format!("lib/{f}"), data));
        }
    }
    files.extend(prelude);
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let version = fs::read_to_string(stdlib_dir.join("VERSION"))
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "unknown".into());

    let mut blob: Vec<u8> = Vec::new();
    let mut index = String::new();
    index.push_str("pub(crate) static BLOB: &[u8] = include_bytes!(concat!(env!(\"OUT_DIR\"), \"/stdlib_blob\"));\n");
    index.push_str("pub(crate) static INDEX: &[(&str, u32, u32)] = &[\n");
    for (name, data) in &files {
        index.push_str(&format!("({:?}, {}, {}),\n", name, blob.len(), data.len()));
        blob.extend_from_slice(data);
    }
    index.push_str("];\n");
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in &blob {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    index.push_str(&format!(
        "pub(crate) const FILES_HASH: u64 = 0x{hash:016x};\n"
    ));
    index.push_str(&format!(
        "pub(crate) const VERSION: &str = {:?};\n",
        version
    ));
    index.push_str(&format!(
        "pub(crate) const FILE_COUNT: usize = {};\n",
        files.len()
    ));
    index.push_str(&format!(
        "pub(crate) const TOTAL_BYTES: usize = {};\n",
        blob.len()
    ));

    let out = Path::new(&out_dir);
    fs::write(out.join("stdlib_blob"), &blob).expect("write stdlib_blob");
    fs::write(out.join("stdlib_index.rs"), index).expect("write stdlib_index.rs");
}
