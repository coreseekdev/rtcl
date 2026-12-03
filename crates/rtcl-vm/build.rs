//! Build-time comment and whitespace stripping for embedded `.tcl` scripts.
//!
//! Replaces full-line `#` comments and blank lines with bare `\n` and trims
//! leading/trailing horizontal indentation on code lines.  Keeping one `\n`
//! per original line preserves exact line numbers for `errorInfo` while
//! shrinking `.rodata` by ~37 KiB across stdlib/ui/http/log/rules.

use std::env;
use std::fs;
use std::path::Path;

const EMBEDDED_TCL: &[&str] = &[
    "stdlib.tcl",
    "stdlib_ext.tcl",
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
