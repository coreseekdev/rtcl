//! rtcl-pkg — package/debug tooling for the rtcl wasm world.
//!
//! Usage:
//!   rtcl-pkg inspect <package.zip | module.wasm>
//!   rtcl-pkg verify <package.zip>
//!   rtcl-pkg strip <in.wasm> <out.wasm>
//!   rtcl-pkg debug-info <module.wasm> [--json]
//!   rtcl-pkg resolve <module.wasm> <func-index>
//!   rtcl-pkg pack-stdlib --raw-wasm <stdlib.debug.wasm>
//!       --scripts-dir <crates/rtcl-vm/tcl-stdlib>
//!       --prelude-dir <crates/rtcl-vm/src>
//!       --version <9.1.0> --out <rtcl_stdlib.zip>
//!       [--engine-abi 0x00020000] [--extract-dir <pkg/world>]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rtcl_world::debug::{self, DebugEntry, DebugMap};
use rtcl_world::package::{Package, PackageManifest, ScriptSpec, WasmVariant};
use rtcl_world::{crc32, fnv1a64_hex, fnv1a64_hex as fnv_hex, WorldError};

fn usage() -> ! {
    eprintln!(
        "usage:\n  rtcl-pkg inspect <package.zip|module.wasm>\n  rtcl-pkg verify <package.zip>\n  \
         rtcl-pkg strip <in.wasm> <out.wasm>\n  rtcl-pkg debug-info <module.wasm>\n  \
         rtcl-pkg resolve <module.wasm> <func-index>\n  rtcl-pkg pack-stdlib --raw-wasm <f> \
         --scripts-dir <dir> --prelude-dir <dir> --version <v> --out <zip> [--extract-dir <dir>]"
    );
    std::process::exit(2);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first() else {
        usage();
    };
    let res: Result<(), WorldError> = match cmd.as_str() {
        "inspect" => {
            if args.len() != 2 {
                usage();
            }
            cmd_inspect(Path::new(&args[1]))
        }
        "verify" => {
            if args.len() != 2 {
                usage();
            }
            cmd_verify(Path::new(&args[1]))
        }
        "strip" => {
            if args.len() != 3 {
                usage();
            }
            cmd_strip(Path::new(&args[1]), Path::new(&args[2]))
        }
        "debug-info" => {
            if args.len() != 2 {
                usage();
            }
            cmd_debug_info(Path::new(&args[1]))
        }
        "resolve" => (|| -> Result<(), WorldError> {
            if args.len() != 3 {
                usage();
            }
            let idx: u32 = args[2]
                .parse()
                .map_err(|_| WorldError::new("func-index must be an integer"))?;
            let bytes = std::fs::read(&args[1])?;
            match debug::resolve_function_index(&bytes, idx)? {
                Some(s) => println!("{s}"),
                None => println!("(no function name for index {idx})"),
            }
            Ok(())
        })(),
        "pack-stdlib" => cmd_pack_stdlib(&args[1..]),
        other => Err(WorldError::new(format!("unknown command '{other}'"))),
    };
    if let Err(e) = res {
        eprintln!("rtcl-pkg: {e}");
        std::process::exit(1);
    }
}

fn cmd_inspect(path: &Path) -> Result<(), WorldError> {
    let bytes = std::fs::read(path)?;
    if bytes.starts_with(b"\0asm") {
        inspect_wasm(&bytes, &path.display().to_string())
    } else {
        let pkg = Package::from_bytes(&bytes)?;
        println!("package: {}", path.display());
        println!("name: {}", pkg.manifest.name);
        println!("version: {}", pkg.manifest.version);
        println!("kind: {}", pkg.manifest.kind);
        println!("engine_abi: 0x{:08x}", pkg.manifest.engine_abi);
        println!("module_id: {}", pkg.manifest.module_id);
        println!("module_abi: {}", pkg.manifest.module_abi);
        println!("content_hash: {}", pkg.content_hash());
        for w in &pkg.manifest.wasm {
            println!(
                "wasm: flavor={} path={} size={} crc32=0x{:08x} fnv={} debug_symbols={}",
                w.flavor, w.path, w.size, w.crc32, w.fnv, w.debug_symbols
            );
        }
        println!("scripts: {}", pkg.manifest.scripts.len());
        println!("init: {}", pkg.manifest.init.join(" "));
        for c in &pkg.manifest.commands {
            println!("command: {} -> {}", c.name, c.op);
        }
        match pkg.verify() {
            Ok(()) => println!("verify: OK"),
            Err(e) => println!("verify: FAIL ({e})"),
        }
        Ok(())
    }
}

fn inspect_wasm(bytes: &[u8], label: &str) -> Result<(), WorldError> {
    let custom = debug::custom_section_names(bytes)?;
    let summary = debug::summarize(bytes)?;
    let names = debug::function_names(bytes)?;
    println!("wasm: {label} ({} bytes)", bytes.len());
    println!("custom_sections: {}", custom.join(", "));
    println!("fnv: {}", fnv_hex(bytes));
    println!("crc32: 0x{:08x}", crc32(bytes));
    println!(
        "debug: name_section={} rtcl_debug={} named_functions={} entries={} sites={}",
        summary.has_name_section,
        summary.has_debug_section,
        summary.named_functions,
        summary.entries,
        summary.sites
    );
    if !names.is_empty() {
        let mut shown = 0;
        for (idx, name) in names.iter().take(8) {
            println!("func {idx}: {name}");
            shown += 1;
        }
        if names.len() > shown {
            println!("... {} more named functions", names.len() - shown);
        }
    }
    Ok(())
}

fn cmd_verify(path: &Path) -> Result<(), WorldError> {
    let bytes = std::fs::read(path)?;
    let pkg = Package::from_bytes(&bytes)?;
    pkg.verify()?;
    // Flavor equivalence: code/data sections identical between release and
    // debug variants, only custom debug sections differ.
    let rel = pkg.wasm_bytes(false)?;
    if let Ok(dbg) = pkg.wasm_bytes(true) {
        fn non_custom(w: &[u8]) -> Result<Vec<u8>, WorldError> {
            debug::strip_debug_sections(w)
        }
        let rel2 = non_custom(rel)?;
        let dbg2 = non_custom(dbg)?;
        if rel2 != dbg2 {
            return Err(WorldError::new(
                "release debug variant differs outside debug custom sections",
            ));
        }
    }
    println!(
        "verify OK: {} {} ({} files, {} wasm variants)",
        pkg.manifest.name,
        pkg.manifest.version,
        pkg.files.len(),
        pkg.manifest.wasm.len()
    );
    Ok(())
}

fn cmd_strip(input: &Path, output: &Path) -> Result<(), WorldError> {
    let bytes = std::fs::read(input)?;
    let stripped = debug::strip_debug_sections(&bytes)?;
    std::fs::write(output, &stripped)?;
    println!(
        "stripped {} -> {} ({} -> {} bytes)",
        input.display(),
        output.display(),
        bytes.len(),
        stripped.len()
    );
    Ok(())
}

fn cmd_debug_info(path: &Path) -> Result<(), WorldError> {
    let bytes = std::fs::read(path)?;
    let names = debug::custom_section_names(&bytes)?;
    println!("custom_sections: {}", names.join(", "));
    let summary = debug::summarize(&bytes)?;
    println!(
        "name_section={} rtcl_debug={} named_functions={} entries={} sites={}",
        summary.has_name_section,
        summary.has_debug_section,
        summary.named_functions,
        summary.entries,
        summary.sites
    );
    if let Some(map) = DebugMap::from_wasm(&bytes)? {
        println!(
            "module={} kind={} abi=0x{:08x} profile={}",
            map.module, map.kind, map.abi, map.profile
        );
        for e in &map.entries {
            println!(
                "entry kind={} name={} export={} fast={} source={} lines={}-{}",
                e.kind,
                e.name,
                e.export.as_deref().unwrap_or("-"),
                e.export_fast.as_deref().unwrap_or("-"),
                e.source.as_deref().unwrap_or("-"),
                e.line.map(|l| l.to_string()).unwrap_or_else(|| "-".into()),
                e.line_end
                    .map(|l| l.to_string())
                    .unwrap_or_else(|| "-".into())
            );
        }
        for s in &map.sites {
            println!(
                "site entry={} source={} line={} command={}",
                s.entry,
                s.source.as_deref().unwrap_or("-"),
                s.line,
                s.command
            );
        }
    }
    Ok(())
}

fn collect_files(
    dir: &Path,
    rel: &str,
    pred: &mut dyn FnMut(&Path, &str) -> bool,
    out: &mut Vec<(String, Vec<u8>)>,
) -> Result<(), WorldError> {
    if !dir.is_dir() {
        return Err(WorldError::new(format!(
            "not a directory: {}",
            dir.display()
        )));
    }
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    entries.sort();
    for p in entries {
        let name = if rel.is_empty() {
            p.file_name().unwrap().to_string_lossy().to_string()
        } else {
            format!("{rel}/{}", p.file_name().unwrap().to_string_lossy())
        };
        if p.is_dir() {
            collect_files(&p, &name, pred, out)?;
        } else if pred(&p, &name) {
            out.push((name, std::fs::read(&p)?));
        }
    }
    Ok(())
}

fn cmd_pack_stdlib(args: &[String]) -> Result<(), WorldError> {
    let mut raw_wasm: Option<PathBuf> = None;
    let mut scripts_dir: Option<PathBuf> = None;
    let mut prelude_dir: Option<PathBuf> = None;
    let mut version = "9.1.0".to_string();
    let mut out: Option<PathBuf> = None;
    let mut engine_abi: u32 = 0x0002_0000;
    let mut extract_dir: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        let next = |i: &mut usize| -> Result<String, WorldError> {
            *i += 1;
            args.get(*i)
                .cloned()
                .ok_or_else(|| WorldError::new(format!("missing value after {}", args[*i - 1])))
        };
        match args[i].as_str() {
            "--raw-wasm" => raw_wasm = Some(PathBuf::from(next(&mut i)?)),
            "--scripts-dir" => scripts_dir = Some(PathBuf::from(next(&mut i)?)),
            "--prelude-dir" => prelude_dir = Some(PathBuf::from(next(&mut i)?)),
            "--version" => version = next(&mut i)?,
            "--out" => out = Some(PathBuf::from(next(&mut i)?)),
            "--engine-abi" => {
                let v = next(&mut i)?;
                engine_abi = u32::from_str_radix(v.trim_start_matches("0x"), 16)
                    .map_err(|_| WorldError::new(format!("bad engine-abi '{v}'")))?;
            }
            "--extract-dir" => extract_dir = Some(PathBuf::from(next(&mut i)?)),
            other => {
                return Err(WorldError::new(format!(
                    "unknown pack-stdlib argument '{other}'"
                )))
            }
        }
        i += 1;
    }
    let raw_wasm = raw_wasm.ok_or_else(|| WorldError::new("--raw-wasm is required"))?;
    let scripts_dir = scripts_dir.ok_or_else(|| WorldError::new("--scripts-dir is required"))?;
    let prelude_dir = prelude_dir.ok_or_else(|| WorldError::new("--prelude-dir is required"))?;
    let out = out.ok_or_else(|| WorldError::new("--out is required"))?;

    // 1. Collect scripts.
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut script_specs: Vec<ScriptSpec> = Vec::new();
    let mut source_entries: Vec<DebugEntry> = Vec::new();

    let mut tcl_scripts: Vec<(String, Vec<u8>)> = Vec::new();
    collect_files(
        &scripts_dir,
        "tcl_library",
        &mut |p, name| {
            // Standard library scripts + index/version metadata. Large data
            // directories (tzdata/encoding/msgs) are not needed by the wasm
            // prelude and stay out of the wasm-world stdlib package.
            let fname = p.file_name().and_then(|f| f.to_str()).unwrap_or("");
            let in_heavy = name.starts_with("tcl_library/tzdata/")
                || name.starts_with("tcl_library/encoding/")
                || name.starts_with("tcl_library/msgs/");
            !in_heavy && (fname.ends_with(".tcl") || fname == "tclIndex" || fname == "VERSION")
        },
        &mut tcl_scripts,
    )?;
    let mut prelude_scripts: Vec<(String, Vec<u8>)> = Vec::new();
    collect_files(
        &prelude_dir,
        "lib",
        &mut |p, _name| {
            matches!(
                p.file_name().and_then(|f| f.to_str()).unwrap_or(""),
                "rtcl_ext.tcl" | "ui.tcl" | "http.tcl" | "log.tcl" | "rules.tcl"
            )
        },
        &mut prelude_scripts,
    )?;
    if prelude_scripts.is_empty() {
        return Err(WorldError::new(format!(
            "no prelude scripts found in {}",
            prelude_dir.display()
        )));
    }
    for (name, data) in tcl_scripts.into_iter().chain(prelude_scripts.into_iter()) {
        let role = if name.starts_with("lib/") {
            "prelude"
        } else {
            "tcl_library"
        };
        let crc = crc32(&data);
        let lines = data.iter().filter(|&&b| b == b'\n').count().max(1) as u32;
        script_specs.push(ScriptSpec {
            path: name.clone(),
            role: role.to_string(),
            size: data.len() as u64,
            crc32: crc,
        });
        source_entries.push(DebugEntry {
            kind: "script".into(),
            name: name.clone(),
            export: None,
            export_fast: None,
            source: Some(name.clone()),
            line: Some(1),
            line_end: Some(lines),
        });
        files.insert(name, data);
    }

    // 2. Build debug + stripped wasm variants from the same raw module.
    let raw = std::fs::read(&raw_wasm)?;
    if !debug::custom_section_names(&raw)?
        .iter()
        .any(|n| n == "name")
    {
        eprintln!(
            "rtcl-pkg: warning: {} has no name custom section; debug variant will lack function names",
            raw_wasm.display()
        );
    }
    let map = DebugMap {
        module: "stdlib".into(),
        kind: "stdlib".into(),
        abi: 1,
        profile: "debug".into(),
        entries: source_entries,
        sites: Vec::new(),
    };
    let debug_wasm = debug::attach_debug_info(&raw, &map, &[])?;
    let release_wasm = debug::strip_debug_sections(&debug_wasm)?;
    if debug_wasm.len() < release_wasm.len() {
        return Err(WorldError::new(
            "internal: debug variant smaller than stripped variant",
        ));
    }
    let mut wasm_variants = Vec::new();
    for (flavor, path, data, debug_symbols) in [
        ("release", "stdlib.wasm", &release_wasm, false),
        ("debug", "stdlib.debug.wasm", &debug_wasm, true),
    ] {
        wasm_variants.push(WasmVariant {
            flavor: flavor.into(),
            path: path.into(),
            size: data.len() as u64,
            crc32: crc32(data),
            fnv: fnv1a64_hex(data),
            debug_symbols,
        });
        files.insert(path.to_string(), data.clone());
    }

    // 3. Manifest + package.
    let manifest = PackageManifest {
        name: "stdlib".into(),
        version: version.clone(),
        kind: "stdlib".into(),
        engine_abi,
        module_id: "stdlib".into(),
        module_abi: 1,
        wasm: wasm_variants,
        scripts: script_specs,
        init: vec![
            "lib/ui.tcl".into(),
            "lib/http.tcl".into(),
            "lib/log.tcl".into(),
            "lib/rules.tcl".into(),
        ],
        commands: vec![
            rtcl_world::package::CommandSpec {
                name: "stdlib::version".into(),
                op: "version".into(),
            },
            rtcl_world::package::CommandSpec {
                name: "stdlib::info".into(),
                op: "manifest".into(),
            },
            rtcl_world::package::CommandSpec {
                name: "stdlib::list".into(),
                op: "list".into(),
            },
            rtcl_world::package::CommandSpec {
                name: "stdlib::read".into(),
                op: "read".into(),
            },
        ],
        metadata: vec![
            ("generator".into(), "rtcl-pkg pack-stdlib".into()),
            ("source".into(), "Tcl 9.1.0 stdlib scripts".into()),
        ],
    };
    let pkg = Package { manifest, files };
    pkg.verify()?;
    let bytes = pkg.to_bytes()?;
    let decoded = Package::from_bytes(&bytes)?;
    decoded.verify()?;
    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    std::fs::write(&out, &bytes)?;
    println!(
        "pack-stdlib: wrote {} ({} bytes, {} scripts, release {} B, debug {} B, hash {})",
        out.display(),
        bytes.len(),
        decoded.manifest.scripts.len(),
        release_wasm.len(),
        debug_wasm.len(),
        decoded.content_hash()
    );

    if let Some(dir) = extract_dir {
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("stdlib.wasm"), &release_wasm)?;
        std::fs::write(dir.join("stdlib.debug.wasm"), &debug_wasm)?;
        std::fs::write(dir.join("rtcl.package"), decoded.manifest.encode())?;
        println!("extracted wasm variants + manifest into {}", dir.display());
    }
    Ok(())
}
