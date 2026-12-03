//! AST-based high-performance Rust linter for `rtcl`.
//!
//! Complements Clippy's `disallowed-types` (which cannot match generic arguments such as
//! `Rc<str>`, `Rc<Vec<T>>`, `Vec<Box<T>>`, or `HashMap<String, V>`) with exact `syn` AST
//! checks, cache-line layout tag enforcement, anti-bypass `#[allow]` detection, and
//! optional ratchet-baseline support.

pub mod rules;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

/// Crates subject to the strictest performance & memory-layout discipline.
pub const STRICT_CRATES: &[&str] = &[
    "crates/rtcl-vm",
    "crates/rtcl-ir",
    "crates/rtcl-parser",
    "crates/rtcl-core",
    "crates/rtcl-regexp-spencer",
    "crates/rtcl-unicode",
    "crates/rtcl-native",
    "crates/rtcl-perf-guard",
];

/// Crates subject to the relaxed tier (still bans leaks, Rc<str>, double indirection, LinkedList).
pub const RELAXED_CRATES: &[&str] = &[
    "crates/rtcl-cli",
    "crates/rtcl-expect",
    "crates/rtcl-data",
    "crates/rtcl-wasm",
    "crates/rtcl-jit",
    "crates/rtcl-towasm",
    "crates/rtcl-tk-core",
    "crates/rtcl-tk-runtime",
    "crates/rtcl-tk-nsh",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    Strict,
    Relaxed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub file: String,
    pub line: usize,
    pub rule: String,
    pub message: String,
    pub help: String,
}

/// Optional ratchet baseline: maps `file -> rule -> allowed_count`.
/// Not committed during active refactors; ready to enable once a branch stabilizes.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Baseline {
    pub counts: BTreeMap<String, BTreeMap<String, usize>>,
}

impl Baseline {
    pub fn from_diagnostics(diags: &[Diagnostic]) -> Self {
        let mut counts: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new();
        for d in diags {
            *counts
                .entry(d.file.clone())
                .or_default()
                .entry(d.rule.clone())
                .or_insert(0) += 1;
        }
        Self { counts }
    }

    /// Filter diagnostics to only those representing regressions beyond the baseline.
    pub fn filter_regressions(&self, diags: &[Diagnostic]) -> Vec<Diagnostic> {
        let mut seen: BTreeMap<(&str, &str), usize> = BTreeMap::new();
        let mut regressions = Vec::new();
        for d in diags {
            let allowed = self
                .counts
                .get(&d.file)
                .and_then(|m| m.get(&d.rule))
                .copied()
                .unwrap_or(0);
            let entry = seen.entry((&d.file, &d.rule)).or_insert(0);
            *entry += 1;
            if *entry > allowed {
                regressions.push(d.clone());
            }
        }
        regressions
    }
}

pub fn lint_source(
    file_label: &str,
    source: &str,
    tier: Tier,
    include_tests: bool,
) -> Result<Vec<Diagnostic>, String> {
    let syntax =
        syn::parse_file(source).map_err(|e| format!("failed to parse {file_label}: {e}"))?;
    Ok(rules::check_file(file_label, source, &syntax, tier, include_tests))
}

pub fn collect_rs_files(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for root in roots {
        if root.is_file() {
            if root.extension().is_some_and(|e| e == "rs") {
                files.push(root.clone());
            }
            continue;
        }
        if !root.exists() {
            continue;
        }
        for entry in WalkDir::new(root)
            .into_iter()
            .filter_entry(|e| {
                let name = e.file_name().to_string_lossy();
                name != "target" && name != ".git"
            })
            .flatten()
        {
            let p = entry.path();
            if p.is_file() && p.extension().is_some_and(|e| e == "rs") {
                files.push(p.to_path_buf());
            }
        }
    }
    files.sort();
    files
}

pub fn lint_paths(
    workspace_root: &Path,
    roots: &[PathBuf],
    tier: Tier,
    include_tests: bool,
) -> Result<Vec<Diagnostic>, String> {
    let files = collect_rs_files(roots);
    let mut all = Vec::new();
    for path in files {
        // Skip integration test directories unless explicitly requested.
        if !include_tests
            && path
                .components()
                .any(|c| c.as_os_str() == "tests" || c.as_os_str() == "benches")
        {
            continue;
        }
        let source = fs::read_to_string(&path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        let label = path
            .strip_prefix(workspace_root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let mut diags = lint_source(&label, &source, tier, include_tests)?;
        all.append(&mut diags);
    }
    Ok(all)
}
