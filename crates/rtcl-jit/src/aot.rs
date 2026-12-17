//! AOT artifact line (`towasm`) — Tcl → independent `.wasm` products.
//!
//! 产品 = .wasm 字节 + rtcl.* 运行时契约：任意 WASM 引擎（浏览器
//! V8/JSC、wasmtime、wasmi、Node）拿到同一份产物皆可实例化执行，
//! 宿主以 `rtcl.*` 导入提供运行时（契约全文 = docs/JIT-WASM-GC.md
//! ABI v2；机器真值 = crates/rtcl-jit/src/abi.rs）。
//!
//! 与进程内 JIT 共享同一 emit 管线与 `bundle` 组装器；本模块只做
//! 产物封装（编译 + wasmparser 校验 + 清单），不承载执行机器。
//! 原独立 crate `rtcl-towasm` 已折入本 crate 的 `aot` feature；
//! `towasm` CLI = src/bin/towasm.rs（jitsh 先例）。
//!
//! `aot-core` feature 提供不含 wasmparser 的原始产物编译入口
//! [`compile_raw`]，供独立的 wasm 编译器模块（rtcl-compiler-module）
//! 复用同一发射管线；体积受限的内嵌编译器不必携带字节校验器。

use crate::bundle::{self, BundleMember, WasmBundle};
use crate::emit;
use crate::pass::EmitConfig;
use rtcl_parser::{ByteCode, Compiler, ScriptUnit, Word};
use std::rc::Rc;

/// Compiled multi-granularity artifact (`fn | module | app`) produced by `towasm`.
#[cfg(feature = "aot")]
pub struct BundleArtifact {
    pub bundle: WasmBundle,
    /// Full ABI + custom-section manifest parsed from the emitted `.wasm` bytes.
    pub manifest: String,
}

/// Raw compiler output (no wasmparser validation/manifest dependency): the
/// wasm bytes plus a compact metadata manifest derived from bundle state.
/// Used by the standalone wasm compiler module (`rtcl-compiler-module`).
pub struct RawArtifact {
    pub bytes: Vec<u8>,
    pub manifest: String,
}

/// Extract static `proc` and `namespace eval` definitions from a Tcl script
/// into [`BundleMember`] items suitable for [`compile_fn`], [`compile_module`],
/// or [`compile_app`].
pub fn extract_procs(script: &str, ns_prefix: &str) -> Result<Vec<BundleMember>, String> {
    let unit = ScriptUnit::parse(script).map_err(|e| format!("parse: {e:?}"))?;
    let mut out = Vec::new();
    for cmd in &unit.commands {
        let Some(Word::Literal(head)) = cmd.words.first() else {
            continue;
        };
        if head == "proc" && cmd.words.len() >= 4 {
            let (
                Some(Word::Literal(raw_name)),
                Some(Word::Literal(param_src)),
                Some(Word::Literal(body_src)),
            ) = (
                cmd.words.get(1),
                cmd.words.get(2),
                cmd.words.get(cmd.words.len() - 1),
            )
            else {
                continue;
            };
            let fq_name = qualify_name(ns_prefix, raw_name);
            let params = parse_simple_param_names(param_src);
            let param_refs: Vec<&str> = params.iter().map(String::as_str).collect();
            let body_unit =
                ScriptUnit::parse(body_src).map_err(|e| format!("parse proc {fq_name}: {e:?}"))?;
            let bc = Compiler::compile_unit_locals(
                Rc::clone(&body_unit.source),
                &body_unit.commands,
                &param_refs,
            )
            .unfused();
            out.push(BundleMember {
                name: fq_name,
                code: bc,
            });
        } else if head == "namespace" && cmd.words.len() >= 4 {
            if let (
                Some(Word::Literal(sub)),
                Some(Word::Literal(ns)),
                Some(Word::Literal(body_src)),
            ) = (cmd.words.get(1), cmd.words.get(2), cmd.words.get(3))
            {
                if sub == "eval" {
                    let child_ns = qualify_name(ns_prefix, ns);
                    let nested = extract_procs(body_src, &child_ns)?;
                    out.extend(nested);
                }
            }
        }
    }
    Ok(out)
}

fn qualify_name(ns: &str, name: &str) -> String {
    if name.starts_with("::") || ns.is_empty() || ns == "::" {
        name.to_string()
    } else {
        let norm_ns = ns.trim_start_matches("::").trim_end_matches("::");
        format!("::{norm_ns}::{}", name.trim_start_matches("::"))
    }
}

fn parse_simple_param_names(param_src: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut chars = param_src.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        if c == '{' {
            chars.next();
            let mut depth = 1usize;
            let mut inner = String::new();
            for ch in chars.by_ref() {
                if ch == '{' {
                    depth += 1;
                    inner.push(ch);
                } else if ch == '}' {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                    inner.push(ch);
                } else {
                    inner.push(ch);
                }
            }
            if let Some(first) = inner.split_whitespace().next() {
                names.push(first.to_string());
            }
        } else {
            let mut word = String::new();
            while let Some(&ch) = chars.peek() {
                if ch.is_whitespace() {
                    break;
                }
                word.push(ch);
                chars.next();
            }
            if !word.is_empty() {
                names.push(word);
            }
        }
    }
    names
}

fn compile_fn_bundle(
    script: &str,
    target_proc: Option<&str>,
    cfg: &EmitConfig,
) -> Result<WasmBundle, String> {
    let procs = extract_procs(script, "")?;
    let chosen = match target_proc {
        Some(want) => {
            let want_bare = want.trim_start_matches("::");
            procs
                .into_iter()
                .find(|m| m.name.trim_start_matches("::") == want_bare)
                .ok_or_else(|| format!("fn '{want}' not found in script"))?
        }
        None => procs
            .into_iter()
            .next()
            .ok_or_else(|| "no proc definition found in script".to_string())?,
    };
    bundle::compile_fn(&chosen.name, &chosen.code, cfg).map_err(|e| format!("emit fn: {e}"))
}

fn compile_module_bundle(
    module_name: &str,
    script: &str,
    cfg: &EmitConfig,
) -> Result<WasmBundle, String> {
    let procs = extract_procs(script, "")?;
    if procs.is_empty() {
        return Err(format!("module '{module_name}': no proc definitions found"));
    }
    bundle::compile_module(module_name, &procs, cfg).map_err(|e| format!("emit module: {e}"))
}

fn compile_app_bundle(
    app_name: &str,
    script: &str,
    cfg: &EmitConfig,
) -> Result<WasmBundle, String> {
    let unit = ScriptUnit::parse(script).map_err(|e| format!("parse: {e:?}"))?;
    let top_bc = Compiler::compile_unit(Rc::clone(&unit.source), &unit.commands, false).unfused();
    let procs = extract_procs(script, "")?;
    bundle::compile_app(app_name, &top_bc, &procs, cfg).map_err(|e| format!("emit app: {e}"))
}

fn compile_script_core(script: &str, cfg: &EmitConfig) -> Result<(ByteCode, emit::Module), String> {
    let unit = ScriptUnit::parse(script).map_err(|e| format!("parse: {e:?}"))?;
    // 解释器原生融合超指令展开回规范窗口（JIT 接受集契约，与
    // run_top_with 同款——docs/JIT-OPCODE-DELTA.md）。
    let bc = Compiler::compile_unit(Rc::clone(&unit.source), &unit.commands, false).unfused();
    let module = emit::compile(&bc, cfg).map_err(|e| format!("emit: {e:?}"))?;
    Ok((bc, module))
}

/// Compact metadata manifest for the standalone compiler module (no
/// wasmparser dependency). Native `towasm`/`aot` still emits the full
/// wasmparser-derived manifest in [`build_manifest`].
fn build_raw_manifest_bundle(unit: &str, bundle: &WasmBundle) -> String {
    let mut out = String::new();
    out.push_str("# towasm artifact manifest\n");
    out.push_str(&format!("unit={unit}\nname={}\n", bundle.name));
    out.push_str(&format!("bytes={}\n", bundle.bytes.len()));
    out.push_str(&format!("abi=0x{:08x}\n", crate::abi::ABI_VERSION as u32));
    out.push_str(&format!(
        "compiled={} skipped={}\n",
        bundle.entries.len(),
        bundle.skipped.len()
    ));
    for e in &bundle.entries {
        out.push_str(&format!(
            "entry name={} export={} fast={}\n",
            e.name,
            e.export_run,
            e.export_fast.as_deref().unwrap_or("-")
        ));
    }
    for s in &bundle.skipped {
        out.push_str(&format!("skipped name={} reason={}\n", s.name, s.reason));
    }
    out.push_str("abi-doc: docs/JIT-WASM-GC.md ABI v2 / crates/rtcl-jit/src/abi.rs\n");
    out
}

/// Raw compilation entry (aot-core): `unit` = `script|fn|module|app`.
/// Compiles Tcl source to wasm bytes and a compact metadata manifest
/// without pulling the wasmparser validation crate into the binary.
pub fn compile_raw(
    unit_kind: &str,
    name: &str,
    script: &str,
    cfg: &EmitConfig,
) -> Result<RawArtifact, String> {
    match unit_kind {
        "script" => {
            let (_bc, module) = compile_script_core(script, cfg)?;
            let bytes = module.bytes;
            let manifest = format!(
                "# towasm artifact manifest\nunit=script\nname={}\nbytes={}\nabi=0x{:08x}\ncompiled=0 skipped=0\nabi-doc: docs/JIT-WASM-GC.md ABI v2 / crates/rtcl-jit/src/abi.rs\n",
                if name.is_empty() { "script" } else { name },
                bytes.len(),
                crate::abi::ABI_VERSION as u32
            );
            Ok(RawArtifact { bytes, manifest })
        }
        "fn" => {
            let bundle =
                compile_fn_bundle(script, if name.is_empty() { None } else { Some(name) }, cfg)?;
            let manifest = build_raw_manifest_bundle("fn", &bundle);
            Ok(RawArtifact {
                bytes: bundle.bytes,
                manifest,
            })
        }
        "module" => {
            let module_name = if name.is_empty() { "module" } else { name };
            let bundle = compile_module_bundle(module_name, script, cfg)?;
            let manifest = build_raw_manifest_bundle("module", &bundle);
            Ok(RawArtifact {
                bytes: bundle.bytes,
                manifest,
            })
        }
        "app" => {
            let app_name = if name.is_empty() { "app" } else { name };
            let bundle = compile_app_bundle(app_name, script, cfg)?;
            let manifest = build_raw_manifest_bundle("app", &bundle);
            Ok(RawArtifact {
                bytes: bundle.bytes,
                manifest,
            })
        }
        other => Err(format!(
            "unknown unit '{other}' (expected script|fn|module|app)"
        )),
    }
}

/// Compile a single Tcl `proc` (`fn`) from `script` into an independent `.wasm` module.
#[cfg(feature = "aot")]
pub fn compile_fn(script: &str, target_proc: Option<&str>) -> Result<BundleArtifact, String> {
    compile_fn_with_config(script, target_proc, &EmitConfig::default())
}

/// Same as [`compile_fn`] with an explicit emitter config (e.g. `debug_info`).
#[cfg(feature = "aot")]
pub fn compile_fn_with_config(
    script: &str,
    target_proc: Option<&str>,
    cfg: &EmitConfig,
) -> Result<BundleArtifact, String> {
    let bundle = compile_fn_bundle(script, target_proc, cfg)?;
    validate_and_wrap(bundle)
}

/// Compile all procs / namespaces in `script` into **one** independent `module` `.wasm`.
#[cfg(feature = "aot")]
pub fn compile_module(module_name: &str, script: &str) -> Result<BundleArtifact, String> {
    compile_module_with_config(module_name, script, &EmitConfig::default())
}

#[cfg(feature = "aot")]
pub fn compile_module_with_config(
    module_name: &str,
    script: &str,
    cfg: &EmitConfig,
) -> Result<BundleArtifact, String> {
    let bundle = compile_module_bundle(module_name, script, cfg)?;
    validate_and_wrap(bundle)
}

/// Compile a complete Tcl application (`app`: top-level script + all member procs)
/// into **one** self-contained `.wasm` module.
#[cfg(feature = "aot")]
pub fn compile_app(app_name: &str, script: &str) -> Result<BundleArtifact, String> {
    compile_app_with_config(app_name, script, &EmitConfig::default())
}

#[cfg(feature = "aot")]
pub fn compile_app_with_config(
    app_name: &str,
    script: &str,
    cfg: &EmitConfig,
) -> Result<BundleArtifact, String> {
    let bundle = compile_app_bundle(app_name, script, cfg)?;
    validate_and_wrap(bundle)
}

#[cfg(feature = "aot")]
fn validate_and_wrap(bundle: WasmBundle) -> Result<BundleArtifact, String> {
    wasmparser::Validator::new()
        .validate_all(&bundle.bytes)
        .map_err(|e| format!("wasm validation failed: {e}"))?;
    let mut manifest = build_manifest(&bundle.bytes);
    manifest.push_str("\n# embedded rtcl.manifest\n");
    manifest.push_str(&bundle.manifest);
    Ok(BundleArtifact { bundle, manifest })
}

#[cfg(feature = "aot")]
pub struct Artifact {
    /// Tcl 语义体（执行引擎按名读帧/重分派需要）。
    pub bc: ByteCode,
    /// emit 管线全产物（bytes + l2/l3 + fast 元数据）。
    pub module: emit::Module,
    /// 产物的 .wasm 字节（module.bytes 的Owned副本，直接写盘）。
    pub bytes: Vec<u8>,
    /// ABI 契约清单（imports/exports/内存/表/提案需求）。
    pub manifest: String,
}

/// 编译 Tcl 脚本 → wasm 产物 + 清单。纯编译，不需要解释器实例
///（emit 管线只消费 ByteCode）。
#[cfg(feature = "aot")]
pub fn compile_script(script: &str) -> Result<Artifact, String> {
    compile_script_with_config(script, &EmitConfig::default())
}

#[cfg(feature = "aot")]
pub fn compile_script_with_config(script: &str, cfg: &EmitConfig) -> Result<Artifact, String> {
    let (bc, module) = compile_script_core(script, cfg)?;
    let bytes = module.bytes.clone();
    let manifest = build_manifest(&bytes);
    Ok(Artifact {
        bc,
        module,
        bytes,
        manifest,
    })
}

/// 从产物字节解析 imports/exports/内存/表 → 契约清单（wasmparser
/// 解析真值，不依赖手工同步 abi.rs 常量）。
#[cfg(feature = "aot")]
fn build_manifest(bytes: &[u8]) -> String {
    let mut out = String::from("# towasm artifact manifest\n");
    let mut imports = Vec::new();
    let mut exports = Vec::new();
    let mut memory = None::<(u64, Option<u64>)>;
    let mut table = None::<(u64, Option<u64>)>;
    let mut has_funcref_table = false;
    for payload in wasmparser::Parser::new(0).parse_all(bytes) {
        match payload.expect("wasm payload") {
            wasmparser::Payload::ImportSection(s) => {
                for imp in s.into_imports() {
                    let imp = imp.expect("import");
                    let kind = match imp.ty {
                        wasmparser::TypeRef::Func(_) => "func",
                        wasmparser::TypeRef::Memory(_) => "memory",
                        wasmparser::TypeRef::Global(_) => "global",
                        wasmparser::TypeRef::Table(_) => "table",
                        _ => "other",
                    };
                    imports.push(format!("  {} {}.{}", kind, imp.module, imp.name));
                    if let wasmparser::TypeRef::Table(t) = imp.ty {
                        has_funcref_table = true;
                        table = Some((t.initial, t.maximum));
                    }
                    if let wasmparser::TypeRef::Memory(m) = imp.ty {
                        memory = Some((m.initial, m.maximum));
                    }
                }
            }
            wasmparser::Payload::ExportSection(s) => {
                for exp in s {
                    let exp = exp.expect("export");
                    let kind = match exp.kind {
                        wasmparser::ExternalKind::Func => "func",
                        wasmparser::ExternalKind::Memory => "memory",
                        wasmparser::ExternalKind::Global => "global",
                        wasmparser::ExternalKind::Table => "table",
                        _ => "other",
                    };
                    exports.push(format!("  {} {}", kind, exp.name));
                }
            }
            wasmparser::Payload::MemorySection(s) => {
                for m in s {
                    let m = m.expect("memory");
                    memory = Some((m.initial, m.maximum));
                }
            }
            _ => {}
        }
    }
    out.push_str(&format!("imports({}):\n", imports.len()));
    out.push_str(&imports.join("\n"));
    out.push('\n');
    out.push_str(&format!("exports({}):\n", exports.len()));
    out.push_str(&exports.join("\n"));
    out.push('\n');
    if let Some((min, max)) = memory {
        out.push_str(&format!(
            "memory: min={min} max={}\n",
            max.map(|m| m.to_string()).unwrap_or("-".into())
        ));
    }
    if let Some((min, max)) = table {
        out.push_str(&format!(
            "table: funcref min={min} max={}\n",
            max.map(|m| m.to_string()).unwrap_or("-".into())
        ));
    }
    if has_funcref_table {
        out.push_str("proposals: reference-types (funcref table import)\n");
    }
    out.push_str("abi: docs/JIT-WASM-GC.md ABI v2 / crates/rtcl-jit/src/abi.rs\n");
    out.push_str(
        "proc-bodies: runtime-compiled (jiterpreter 模式——本产物仅含顶层单元；\\
proc 体在宿主执行 `proc` 定义命令时编译并挂 fast-tier funcref 表；\\
AOT 模块集 = towasm 路线图)\n",
    );
    out
}
