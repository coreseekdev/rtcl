use rtcl_lint::{lint_paths, Baseline, Diagnostic, Tier, RELAXED_CRATES, STRICT_CRATES};
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Report,
    Enforce,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    Text,
    Json,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TierArg {
    Strict,
    Relaxed,
    All,
}

fn usage() -> &'static str {
    "Usage: rtcl-lint [OPTIONS]
Options:
  --workspace <DIR>        Workspace root (default: current directory)
  --tier strict|relaxed|all  Crate tier to scan (default: strict)
  --paths <PATH...>        Scan explicit file/dir paths (uses --tier strict|relaxed)
  --mode report|enforce    report exits 0; enforce exits 1 on violations (default: enforce)
  --format text|json       Output format (default: text)
  --include-tests          Also scan #[cfg(test)] modules and tests/ dirs
  --baseline <FILE>        Ratchet mode: only fail on regressions above baseline counts
  --write-baseline <FILE>  Write current counts to baseline JSON (for future freeze)
  -h, --help               Show this help"
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut workspace = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut tier_arg = TierArg::Strict;
    let mut explicit_paths: Vec<PathBuf> = Vec::new();
    let mut mode = Mode::Enforce;
    let mut format = Format::Text;
    let mut include_tests = false;
    let mut baseline_path: Option<PathBuf> = None;
    let mut write_baseline_path: Option<PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!("{}", usage());
                return ExitCode::SUCCESS;
            }
            "--workspace" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("error: --workspace requires a path");
                    return ExitCode::from(2);
                }
                workspace = PathBuf::from(&args[i]);
            }
            "--tier" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("error: --tier requires strict|relaxed|all");
                    return ExitCode::from(2);
                }
                tier_arg = match args[i].as_str() {
                    "strict" => TierArg::Strict,
                    "relaxed" => TierArg::Relaxed,
                    "all" => TierArg::All,
                    other => {
                        eprintln!("error: unknown --tier '{other}'");
                        return ExitCode::from(2);
                    }
                };
            }
            "--paths" => {
                i += 1;
                while i < args.len() && !args[i].starts_with("--") {
                    explicit_paths.push(PathBuf::from(&args[i]));
                    i += 1;
                }
                continue;
            }
            "--mode" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("error: --mode requires report|enforce");
                    return ExitCode::from(2);
                }
                mode = match args[i].as_str() {
                    "report" => Mode::Report,
                    "enforce" => Mode::Enforce,
                    other => {
                        eprintln!("error: unknown --mode '{other}'");
                        return ExitCode::from(2);
                    }
                };
            }
            "--format" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("error: --format requires text|json");
                    return ExitCode::from(2);
                }
                format = match args[i].as_str() {
                    "text" => Format::Text,
                    "json" => Format::Json,
                    other => {
                        eprintln!("error: unknown --format '{other}'");
                        return ExitCode::from(2);
                    }
                };
            }
            "--include-tests" => include_tests = true,
            "--baseline" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("error: --baseline requires a file path");
                    return ExitCode::from(2);
                }
                baseline_path = Some(PathBuf::from(&args[i]));
            }
            "--write-baseline" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("error: --write-baseline requires a file path");
                    return ExitCode::from(2);
                }
                write_baseline_path = Some(PathBuf::from(&args[i]));
            }
            other => {
                eprintln!("error: unknown option '{other}'\n{}", usage());
                return ExitCode::from(2);
            }
        }
        i += 1;
    }

    let mut all_diags: Vec<Diagnostic> = Vec::new();
    let run_scan = |roots: &[PathBuf], tier: Tier| -> Result<Vec<Diagnostic>, String> {
        lint_paths(&workspace, roots, tier, include_tests)
    };

    let scan_result: Result<(), String> = (|| {
        if !explicit_paths.is_empty() {
            let t = match tier_arg {
                TierArg::Relaxed => Tier::Relaxed,
                TierArg::Strict | TierArg::All => Tier::Strict,
            };
            all_diags.extend(run_scan(&explicit_paths, t)?);
        } else {
            if matches!(tier_arg, TierArg::Strict | TierArg::All) {
                let roots: Vec<PathBuf> = STRICT_CRATES
                    .iter()
                    .map(|p| workspace.join(p))
                    .collect();
                all_diags.extend(run_scan(&roots, Tier::Strict)?);
            }
            if matches!(tier_arg, TierArg::Relaxed | TierArg::All) {
                let roots: Vec<PathBuf> = RELAXED_CRATES
                    .iter()
                    .map(|p| workspace.join(p))
                    .collect();
                all_diags.extend(run_scan(&roots, Tier::Relaxed)?);
            }
        }
        Ok(())
    })();

    if let Err(err) = scan_result {
        eprintln!("rtcl-lint error: {err}");
        return ExitCode::from(2);
    }

    if let Some(out_path) = write_baseline_path {
        let base = Baseline::from_diagnostics(&all_diags);
        let json = serde_json::to_string_pretty(&base).expect("serialize baseline");
        if let Err(e) = fs::write(&out_path, json) {
            eprintln!("failed to write baseline {}: {e}", out_path.display());
            return ExitCode::from(2);
        }
        eprintln!("wrote baseline ({} total findings) to {}", all_diags.len(), out_path.display());
        return ExitCode::SUCCESS;
    }

    let effective_diags = if let Some(base_path) = baseline_path {
        let raw = match fs::read_to_string(&base_path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("failed to read baseline {}: {e}", base_path.display());
                return ExitCode::from(2);
            }
        };
        let base: Baseline = match serde_json::from_str(&raw) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("failed to parse baseline {}: {e}", base_path.display());
                return ExitCode::from(2);
            }
        };
        base.filter_regressions(&all_diags)
    } else {
        all_diags
    };

    let out = io::stdout();
    let mut handle = out.lock();
    let write_res = match format {
        Format::Json => writeln!(
            handle,
            "{}",
            serde_json::to_string_pretty(&effective_diags).expect("serialize diagnostics")
        ),
        Format::Text => print_text_report(&mut handle, &effective_diags),
    };
    if let Err(e) = write_res {
        if e.kind() != io::ErrorKind::BrokenPipe {
            eprintln!("rtcl-lint write error: {e}");
            return ExitCode::from(2);
        }
    }

    if mode == Mode::Enforce && !effective_diags.is_empty() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn print_text_report(w: &mut impl Write, diags: &[Diagnostic]) -> io::Result<()> {
    if diags.is_empty() {
        writeln!(w, "rtcl-lint: 0 violations")?;
        return Ok(());
    }

    let mut by_rule: BTreeMap<&str, usize> = BTreeMap::new();
    let mut by_crate: BTreeMap<&str, usize> = BTreeMap::new();
    for d in diags {
        *by_rule.entry(&d.rule).or_insert(0) += 1;
        let mut parts = d.file.split('/');
        let first = parts.next().unwrap_or("");
        let second = parts.next().unwrap_or("");
        let key = if first == "crates" && !second.is_empty() {
            second
        } else {
            first
        };
        *by_crate.entry(key).or_insert(0) += 1;
    }

    writeln!(w, "=== rtcl-lint summary: {} violations ===", diags.len())?;
    writeln!(w, "By rule:")?;
    for (rule, cnt) in &by_rule {
        writeln!(w, "  {rule:<10} {cnt:>5}")?;
    }
    writeln!(w, "By crate:")?;
    for (krate, cnt) in &by_crate {
        writeln!(w, "  {krate:<24} {cnt:>5}")?;
    }
    writeln!(w)?;
    for d in diags {
        writeln!(w, "{}:{}: [{}] {}", d.file, d.line, d.rule, d.message)?;
        writeln!(w, "  help: {}", d.help)?;
    }
    Ok(())
}
