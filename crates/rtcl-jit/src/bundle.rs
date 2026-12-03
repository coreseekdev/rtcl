//! Multi-granularity independent `.wasm` module builder (`fn | module | app`).
//!
//! Inspired by `unkernel`'s multi-block Region modules, `rtcl` can package not
//! only a single `proc` (`Fn`), but also an entire Tcl namespace (`Module`) or
//! a full Tcl application (`App`: top-level script + all member procs) into
//! **one self-contained independent `.wasm` module**.
//!
//! Every emitted module:
//! - Conforms to ABI v2 (`crate::abi`, exporting `rtcl_abi_version() -> i32`).
//! - Exports `rtcl_jit_warm() -> i32` (instant `0` return for V8 Liftoff
//!   warm-up inside the host compile window, matching `unkernel`'s `WARM`).
//! - For `Module` / `App`, packs all accepted member procs behind a single
//!   `br_table` dispatcher (`module_entry` and, when fast-eligible members
//!   exist, `module_fast_entry`) plus named per-proc exports, sharing one
//!   import section, memory, and globals.
//! - Embeds an `rtcl.manifest` Wasm custom section describing the unit kind,
//!   compiled members, cost estimates, and skipped procs.

use crate::abi::{self, code, import, ty};
use crate::cost::{CostEstimate, CostOracle, ExecTier, FnFeatures, JitMode, RuntimeProfile};
use crate::emit::{FastMeta, Unsupported};
use crate::ir::{L2, L3};
use crate::pass::{self, assemble, EmitConfig};
use rtcl_ir::bytecode::ByteCode;
use std::borrow::Cow;
use std::fmt::Write as _;
use wasm_encoder::{
    BlockType, CodeSection, CustomSection, ExportKind, ExportSection, Function, FunctionSection,
    GlobalSection, GlobalType, Instruction, MemorySection, MemoryType, Module, ValType,
};

const I32: ValType = ValType::I32;
const I64: ValType = ValType::I64;

/// Granularity of an independent compiled `.wasm` artifact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitKind {
    /// A single Tcl `proc` compiled to an independent `.wasm` module.
    Fn,
    /// A Tcl namespace / cooperating set of procs compiled into one `.wasm` module.
    Module,
    /// A full Tcl application (top-level script + member procs) compiled into one `.wasm` module.
    App,
}

impl UnitKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            UnitKind::Fn => "fn",
            UnitKind::Module => "module",
            UnitKind::App => "app",
        }
    }
}

/// Input descriptor for one Tcl `proc` included in a `Fn` / `Module` / `App` bundle.
#[derive(Debug, Clone)]
pub struct BundleMember {
    /// Registered Tcl name (e.g. `fib` or `::math::dot`).
    pub name: String,
    /// Compiled `ByteCode` for the proc body (may be fused; bundler unfuses).
    pub code: ByteCode,
}

/// Per-member compilation & cost metadata recorded inside [`WasmBundle`].
#[derive(Debug, Clone)]
pub struct CompiledEntry {
    /// Index in `module_entry` / `module_fast_entry` dispatch tables.
    pub id: u32,
    /// Original Tcl proc name.
    pub name: String,
    /// Exported classic `run` function name (e.g. `proc_0`).
    pub export_run: String,
    /// Exported fast-tier `proc_main` function name, if fast-eligible.
    pub export_fast: Option<String>,
    /// Fast-tier metadata (`nparams`, `epoch`) if fast-eligible.
    pub fast: Option<FastMeta>,
    /// Unfused bytecode kept for host error-frame / const-pool binding.
    pub unfused: ByteCode,
    /// Lowered L2/L3 metadata for host arena & fail-table binding.
    pub l2: L2,
    pub l3: L3,
    /// Static cost features & initial `CostOracle` evaluation.
    pub features: FnFeatures,
    pub cost: CostEstimate,
}

/// Member proc that could not be compiled to Wasm (kept on interpreter).
#[derive(Debug, Clone)]
pub struct SkippedMember {
    pub name: String,
    pub reason: String,
}

/// Compiled independent `.wasm` module for `Fn`, `Module`, or `App`.
#[derive(Debug, Clone)]
pub struct WasmBundle {
    pub kind: UnitKind,
    pub name: String,
    /// Complete `.wasm` binary bytes (including `rtcl.manifest` custom section).
    pub bytes: Vec<u8>,
    /// True if top-level `run() -> i32` was emitted (`App`, or standalone script).
    pub has_top_run: bool,
    /// True if the module imports shared fast-tier memory/table/globals.
    pub has_fast: bool,
    /// Top-level lowered metadata (present for `App` when top-level accepted).
    pub top: Option<(ByteCode, L2, L3)>,
    /// Successfully compiled member procs inside this `.wasm` module.
    pub entries: Vec<CompiledEntry>,
    /// Member procs rejected by the emitter (gracefully stay interpreted).
    pub skipped: Vec<SkippedMember>,
    /// UTF-8 manifest text embedded in the `rtcl.manifest` custom section.
    pub manifest: String,
}

/// Sanitize a Tcl proc name into a deterministic Wasm export identifier suffix.
fn sanitize_export_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "anon".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Compile a single Tcl `proc` (`UnitKind::Fn`) into an independent `.wasm` module.
pub fn compile_fn(
    name: &str,
    code: &ByteCode,
    cfg: &EmitConfig,
) -> Result<WasmBundle, Unsupported> {
    compile_bundle(
        UnitKind::Fn,
        name,
        None,
        &[BundleMember {
            name: name.to_string(),
            code: code.clone(),
        }],
        cfg,
    )
}

/// Compile a Tcl namespace / set of procs (`UnitKind::Module`) into **one**
/// independent `.wasm` module.
pub fn compile_module(
    module_name: &str,
    members: &[BundleMember],
    cfg: &EmitConfig,
) -> Result<WasmBundle, Unsupported> {
    compile_bundle(UnitKind::Module, module_name, None, members, cfg)
}

/// Compile a complete Tcl application (`UnitKind::App`: top-level script +
/// member procs) into **one** self-contained `.wasm` module.
pub fn compile_app(
    app_name: &str,
    top_level: &ByteCode,
    members: &[BundleMember],
    cfg: &EmitConfig,
) -> Result<WasmBundle, Unsupported> {
    compile_bundle(UnitKind::App, app_name, Some(top_level), members, cfg)
}

/// Core multi-unit assembler shared by `Fn`, `Module`, and `App`.
pub fn compile_bundle(
    kind: UnitKind,
    bundle_name: &str,
    top_level: Option<&ByteCode>,
    members: &[BundleMember],
    cfg: &EmitConfig,
) -> Result<WasmBundle, Unsupported> {
    let oracle = CostOracle::default();

    // 1. Lower top-level script (App mode) if provided.
    let top_lowered = match top_level {
        Some(bc) => {
            let unfused = bc.unfused();
            let (l2, l3) = pass::lower_to_l3(&unfused, cfg)?;
            Some((unfused, l2, l3))
        }
        None => None,
    };

    // 2. Lower every member proc; collect accepted members and record skips.
    let member_names: Vec<&str> = members.iter().map(|m| m.name.as_str()).collect();
    let mut lowered_members = Vec::with_capacity(members.len());
    let mut skipped = Vec::new();

    for m in members {
        let unfused = m.code.unfused();
        match pass::lower_to_l3(&unfused, cfg) {
            Ok((l2, l3)) => {
                let fast_ok = assemble::is_fast_eligible(&l2, &l3, &unfused);
                lowered_members.push((m.name.clone(), unfused, l2, l3, fast_ok));
            }
            Err(e) => {
                if kind == UnitKind::Fn {
                    return Err(e);
                }
                skipped.push(SkippedMember {
                    name: m.name.clone(),
                    reason: e.0,
                });
            }
        }
    }

    if top_lowered.is_none() && lowered_members.is_empty() {
        return Err(Unsupported(format!(
            "{} '{}' has no compilable units",
            kind.as_str(),
            bundle_name
        )));
    }

    // 3. Determine whether any unit in this module needs fast-tier imports.
    let top_fast_ok = top_lowered
        .as_ref()
        .is_some_and(|(bc, l2, l3)| assemble::is_fast_eligible(l2, l3, bc));
    let any_fast = top_fast_ok || lowered_members.iter().any(|m| m.4);
    let cur_site_global = if any_fast { 7 } else { 3 };

    // 4. Build TypeSection: standard ABI v2 types (0..23) + bundle dispatch types:
    //    - TY_MOD_ENTRY (24): (i32) -> (i32)
    //    - TY_MOD_FAST  (25): (i32, i32, i32, i32) -> (i64, i32)
    let mut types = assemble::build_types();
    let ty_mod_entry: u32 = 24;
    let ty_mod_fast: u32 = 25;
    types.ty().function(vec![I32], vec![I32]);
    types.ty().function(vec![I32, I32, I32, I32], vec![I64, I32]);

    let imports = assemble::build_imports(any_fast, cfg.import_memory);
    let import_mem = any_fast || cfg.import_memory;

    // 5. Assign function indices sequentially after the 27 imported functions.
    let mut next_func_idx: u32 = import::COUNT;
    let mut funcs = FunctionSection::new();
    let mut code_section = CodeSection::new();
    let mut exports = ExportSection::new();

    // 5a. Top-level `run` (for App, or single Fn's `run` alias).
    let mut top_run_idx: Option<u32> = None;
    let mut top_out = None;
    if let Some((unfused, l2, l3)) = top_lowered {
        let run_idx = next_func_idx;
        next_func_idx += 1;
        let fast_impl_idx = next_func_idx;
        // 顶层单元无注册名语境（App 顶层 / script），无自递归直连站点。
        let emitted = assemble::emit_unit_bodies(
            &l3,
            &l2,
            &unfused,
            cfg,
            fast_impl_idx,
            cur_site_global,
            &[],
            0,
        );
        funcs.function(ty::RUN);
        code_section.function(&emitted.run_body);
        exports.export("run", ExportKind::Func, run_idx);
        top_run_idx = Some(run_idx);
        if let Some((fb, fw, _meta)) = emitted.fast {
            funcs.function(ty::PROC_IMPL);
            funcs.function(ty::PROC_MAIN);
            code_section.function(&fb);
            code_section.function(&fw);
            exports.export("top_proc_main", ExportKind::Func, next_func_idx + 1);
            next_func_idx += 2;
        }
        top_out = Some((unfused, l2, l3));
    }

    // 5b. Emit each member proc's `run` and optional `(fast_impl, proc_main)`.
    let mut run_indices: Vec<u32> = Vec::with_capacity(lowered_members.len());
    let mut fast_indices: Vec<Option<u32>> = Vec::with_capacity(lowered_members.len());
    let mut entries: Vec<CompiledEntry> = Vec::with_capacity(lowered_members.len());
    let mut used_export_names = rustc_hash::FxHashSet::default();
    used_export_names.insert("run".to_string());
    used_export_names.insert("proc_main".to_string());
    used_export_names.insert("module_entry".to_string());
    used_export_names.insert("module_fast_entry".to_string());
    used_export_names.insert("rtcl_abi_version".to_string());
    used_export_names.insert("rtcl_jit_warm".to_string());

    // 索引预分配 + 自递归直连站点检测：直连 `call <wrapper>` 需要在发射
    // 调用方 fast 体**之前**知道被调方 wrapper 的函数段下标——先按确定性
    // 顺序分配全部索引，并扫出每个成员的「站点首词 == 自身裸名」的
    // DynCall 站点（自递归；与运行期 dispatch 按名解析同判据），再逐成员
    // 发射。fast-eligible 成员才启用（fast 体槽读为 PARAMS 直取，纯参
    // 读形状下宿主名字柄解析不被触发）。
    let mut layout: Vec<(u32, u32, u32, Vec<u32>)> = Vec::with_capacity(lowered_members.len());
    {
        let mut next = next_func_idx;
        for (m_name, unfused, _l2, l3, fast_ok) in &lowered_members {
            let run_idx = next;
            next += 1;
            let impl_idx = next;
            let mut wrap_idx = 0u32;
            if *fast_ok {
                next += 2;
                wrap_idx = impl_idx + 1;
            }
            let bare = m_name.trim_start_matches("::");
            let self_sites: Vec<u32> = if *fast_ok {
                let mut sites = Vec::new();
                assemble::walk(l3, &mut |n| {
                    if let crate::ir::L3::Instr(crate::ir::Instr::CallSite { site, .. }) = n {
                        let t = unfused
                            .sites
                            .get(*site as usize)
                            .map(|sp| sp.text.slice(&unfused.source))
                            .unwrap_or("");
                        let first = t.trim_start().split_whitespace().next().unwrap_or("");
                        if first.trim_start_matches("::") == bare {
                            sites.push(*site);
                        }
                    }
                });
                sites
            } else {
                Vec::new()
            };
            layout.push((run_idx, impl_idx, wrap_idx, self_sites));
        }
        next_func_idx = next;
    }

    for (idx, (m_name, unfused, l2, l3, _fast_ok)) in lowered_members.into_iter().enumerate() {
        let id = idx as u32;
        let (run_idx, fast_impl_idx, wrap_idx, self_sites) = layout[idx].clone();
        let emitted = assemble::emit_unit_bodies(
            &l3,
            &l2,
            &unfused,
            cfg,
            fast_impl_idx,
            cur_site_global,
            &self_sites,
            id as i32,
        );

        funcs.function(ty::RUN);
        code_section.function(&emitted.run_body);
        run_indices.push(run_idx);

        let export_run = format!("proc_{id}");
        exports.export(&export_run, ExportKind::Func, run_idx);
        used_export_names.insert(export_run.clone());

        // For single-Fn bundles, also export standard `run` and `proc_main`
        // so single-proc hosts can instantiate `Fn` modules interchangeably.
        if kind == UnitKind::Fn && id == 0 && top_run_idx.is_none() {
            exports.export("run", ExportKind::Func, run_idx);
            top_run_idx = Some(run_idx);
        }

        // Export sanitized human-readable alias `fn_<name>` if unique.
        let alias = format!("fn_{}", sanitize_export_name(&m_name));
        if used_export_names.insert(alias.clone()) {
            exports.export(&alias, ExportKind::Func, run_idx);
        }

        let (export_fast, fast_meta) = if let Some((fb, fw, meta)) = emitted.fast {
            // wrap/impl/run 三连下标来自 layout 预分配（next_func_idx 已含
            // 全部成员位——循环内不得再递增，否则导出下标越界）。
            debug_assert_eq!(wrap_idx, fast_impl_idx + 1);
            funcs.function(ty::PROC_IMPL);
            funcs.function(ty::PROC_MAIN);
            code_section.function(&fb);
            code_section.function(&fw);

            let fexp = format!("proc_fast_{id}");
            exports.export(&fexp, ExportKind::Func, wrap_idx);
            used_export_names.insert(fexp.clone());
            if kind == UnitKind::Fn && id == 0 {
                exports.export("proc_main", ExportKind::Func, wrap_idx);
            }
            fast_indices.push(Some(wrap_idx));
            (Some(fexp), Some(meta))
        } else {
            fast_indices.push(None);
            (None, None)
        };

        // Analyze cost with intra-module co-location targets (Module/App discount).
        let intra: &[&str] = if kind == UnitKind::Fn { &[] } else { &member_names };
        let features = FnFeatures::analyze(
            &unfused,
            Some(&m_name),
            intra,
            fast_meta.is_some(),
            None,
        );
        let cost = oracle.evaluate(
            &features,
            &RuntimeProfile::default(),
            true,
            JitMode::Auto,
            false,
        );

        entries.push(CompiledEntry {
            id,
            name: m_name,
            export_run,
            export_fast,
            fast: fast_meta,
            unfused,
            l2,
            l3,
            features,
            cost,
        });
    }

    // 5c. `module_entry(entry_idx: i32) -> i32` br_table dispatcher.
    //     When `top_run_idx` is present (`App`), `entry_idx == -1` dispatches
    //     top-level `run()`; `0..K` dispatch member procs.
    if !run_indices.is_empty() || top_run_idx.is_some() {
        let disp_idx = next_func_idx;
        next_func_idx += 1;
        funcs.function(ty_mod_entry);
        let disp_body = emit_classic_dispatch(&run_indices, top_run_idx);
        code_section.function(&disp_body);
        exports.export("module_entry", ExportKind::Func, disp_idx);
    }

    // 5d. `module_fast_entry(entry_idx, slot, argc, argv) -> (i64, i32)` dispatcher.
    if fast_indices.iter().any(|f| f.is_some()) {
        let fdisp_idx = next_func_idx;
        next_func_idx += 1;
        funcs.function(ty_mod_fast);
        let fdisp_body = emit_fast_dispatch(&fast_indices);
        code_section.function(&fdisp_body);
        exports.export("module_fast_entry", ExportKind::Func, fdisp_idx);
    }

    // 5e. `rtcl_abi_version() -> i32` and `rtcl_jit_warm() -> i32`.
    let ver_idx = next_func_idx;
    next_func_idx += 1;
    funcs.function(ty::RUN);
    let mut ver_body = Function::new(vec![]);
    ver_body.instruction(&Instruction::I32Const(abi::ABI_VERSION));
    ver_body.instruction(&Instruction::End);
    code_section.function(&ver_body);
    exports.export("rtcl_abi_version", ExportKind::Func, ver_idx);

    let warm_idx = next_func_idx;
    funcs.function(ty::RUN);
    let mut warm_body = Function::new(vec![]);
    warm_body.instruction(&Instruction::I32Const(0));
    warm_body.instruction(&Instruction::End);
    code_section.function(&warm_body);
    exports.export("rtcl_jit_warm", ExportKind::Func, warm_idx);

    // 6. Globals, Memory, and remaining Exports.
    let mut globals = GlobalSection::new();
    globals.global(
        GlobalType {
            val_type: I32,
            mutable: true,
            shared: false,
        },
        &wasm_encoder::ConstExpr::i32_const(-1),
    );
    exports.export("cur_site", ExportKind::Global, cur_site_global);
    exports.export("memory", ExportKind::Memory, 0);
    if any_fast {
        exports.export("cur_proc", ExportKind::Global, 3);
    }

    let mut memory = MemorySection::new();
    if !import_mem {
        memory.memory(MemoryType {
            minimum: 1,
            maximum: None,
            memory64: false,
            shared: false,
            page_size_log2: None,
        });
    }

    // 7. Build structured `rtcl.manifest` custom section.
    let manifest = build_manifest_text(
        kind,
        bundle_name,
        top_run_idx.is_some(),
        any_fast,
        &entries,
        &skipped,
    );

    // 8. Assemble final Wasm module binary.
    let mut module = Module::new();
    module.section(&types);
    module.section(&imports);
    module.section(&funcs);
    if !import_mem {
        module.section(&memory);
    }
    module.section(&globals);
    module.section(&exports);
    module.section(&code_section);
    module.section(&CustomSection {
        name: Cow::Borrowed("rtcl.manifest"),
        data: Cow::Borrowed(manifest.as_bytes()),
    });
    let bytes = module.finish();

    Ok(WasmBundle {
        kind,
        name: bundle_name.to_string(),
        bytes,
        has_top_run: top_run_idx.is_some(),
        has_fast: any_fast,
        top: top_out,
        entries,
        skipped,
        manifest,
    })
}

/// Emit `module_entry(entry_idx: i32) -> i32` as an $O(1)$ `br_table`.
/// When `top_run_idx` is `Some(idx)`, `entry_idx == -1` dispatches top-level `run()`.
fn emit_classic_dispatch(run_indices: &[u32], top_run_idx: Option<u32>) -> Function {
    let mut f = Function::new(vec![]);
    // Probe guard: any entry < -1 (e.g. the JIT slot probe -31337) must
    // return cleanly instead of trapping on an out-of-range br_table index.
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(-1));
    f.instruction(&Instruction::I32LtS);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(code::ERROR));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
    if let Some(top_idx) = top_run_idx {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(-1));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::Call(top_idx));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
    }
    let k = run_indices.len();
    // Outer `$default` block + one block per entry.
    for _ in 0..=k {
        f.instruction(&Instruction::Block(BlockType::Empty));
    }
    f.instruction(&Instruction::LocalGet(0));
    let targets: Vec<u32> = (0..k as u32).collect();
    f.instruction(&Instruction::BrTable(Cow::Owned(targets), k as u32));
    for &fn_idx in run_indices {
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::Call(fn_idx));
        f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End); // $default
    f.instruction(&Instruction::I32Const(code::ERROR));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
    f
}

/// Emit `module_fast_entry(entry_idx, slot, argc, argv) -> (i64, i32)` as a `br_table`.
fn emit_fast_dispatch(fast_indices: &[Option<u32>]) -> Function {
    let mut f = Function::new(vec![]);
    // Probe guard (same contract as classic dispatch): entry < -1 → STALE pair.
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(-1));
    f.instruction(&Instruction::I32LtS);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I64Const(abi::ERR_SENTINEL));
    f.instruction(&Instruction::I32Const(code::STALE));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
    let k = fast_indices.len();
    for _ in 0..=k {
        f.instruction(&Instruction::Block(BlockType::Empty));
    }
    f.instruction(&Instruction::LocalGet(0));
    let targets: Vec<u32> = (0..k as u32).collect();
    f.instruction(&Instruction::BrTable(Cow::Owned(targets), k as u32));
    for opt_idx in fast_indices {
        f.instruction(&Instruction::End);
        if let Some(fn_idx) = *opt_idx {
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::Call(fn_idx));
            f.instruction(&Instruction::Return);
        } else {
            // Non-fast entry: signal STALE/hand-back so caller falls back to classic/interp.
            f.instruction(&Instruction::I64Const(abi::ERR_SENTINEL));
            f.instruction(&Instruction::I32Const(code::STALE));
            f.instruction(&Instruction::Return);
        }
    }
    f.instruction(&Instruction::End); // $default
    f.instruction(&Instruction::I64Const(abi::ERR_SENTINEL));
    f.instruction(&Instruction::I32Const(code::STALE));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
    f
}

fn build_manifest_text(
    kind: UnitKind,
    name: &str,
    has_top_run: bool,
    has_fast: bool,
    entries: &[CompiledEntry],
    skipped: &[SkippedMember],
) -> String {
    let mut out = String::new();
    out.push_str("# rtcl.manifest v1\n");
    out.push_str("unit=");
    out.push_str(kind.as_str());
    out.push('\n');
    out.push_str("name=");
    out.push_str(name);
    out.push('\n');
    let _ = writeln!(out, "abi=0x{:08x}", abi::ABI_VERSION);
    out.push_str("has_run=");
    out.push_str(if has_top_run { "1" } else { "0" });
    out.push('\n');
    out.push_str("has_fast=");
    out.push_str(if has_fast { "1" } else { "0" });
    out.push('\n');
    for e in entries {
        let tier = match e.cost.recommended_tier {
            ExecTier::CallWasm => "wasm",
            ExecTier::Interpret => "interp",
        };
        let nparams = e.fast.map(|m| m.nparams).unwrap_or(e.features.nparams as usize);
        let fexp = e.export_fast.as_deref().unwrap_or("-");
        let _ = writeln!(
            out,
            "entry id={} name={} run={} fast={} nparams={} c_interp={} c_wasm={} tier={}",
            e.id,
            e.name,
            e.export_run,
            fexp,
            nparams,
            e.cost.interp_cost,
            e.cost.wasm_cost,
            tier,
        );
    }
    for s in skipped {
        let _ = writeln!(out, "skipped name={} reason={}", s.name, s.reason);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtcl_parser::{Compiler, ScriptUnit};
    use std::rc::Rc;

    fn proc_bc(params: &[&str], body: &str) -> ByteCode {
        let unit = ScriptUnit::parse(body).expect("parse proc body");
        Compiler::compile_unit_locals(Rc::clone(&unit.source), &unit.commands, params)
    }

    #[test]
    fn compile_fn_produces_valid_wasm_with_manifest() {
        let bc = proc_bc(
            &["n"],
            "set s 0; for {set i 1} {$i <= $n} {incr i} { set s [expr {$s + $i}] }; return $s",
        );
        let b = compile_fn("sum_to", &bc, &EmitConfig::default()).expect("compile fn");
        assert_eq!(b.kind, UnitKind::Fn);
        assert_eq!(&b.bytes[..4], b"\0asm");
        assert_eq!(b.entries.len(), 1);
        assert!(b.manifest.contains("unit=fn"));
        assert!(b.manifest.contains("name=sum_to"));
        assert_eq!(b.entries[0].cost.recommended_tier, ExecTier::CallWasm);
        // Validate via wasmi parser/validator (dev-dependency).
        let engine = wasmi::Engine::default();
        wasmi::Module::new(&engine, &b.bytes).expect("wasmi validates fn wasm");
    }

    #[test]
    fn compile_module_packs_multiple_procs_with_dispatch() {
        let m1 = BundleMember {
            name: "::math::square".into(),
            code: proc_bc(&["x"], "expr {$x * $x}"),
        };
        let m2 = BundleMember {
            name: "::math::sum_sq".into(),
            code: proc_bc(
                &["n"],
                "set s 0; for {set i 1} {$i <= $n} {incr i} { set s [expr {$s + [::math::square $i]}] }; return $s",
            ),
        };
        let b = compile_module("::math", &[m1, m2], &EmitConfig::default()).expect("compile module");
        assert_eq!(b.kind, UnitKind::Module);
        assert_eq!(b.entries.len(), 2);
        assert!(b.manifest.contains("unit=module"));
        assert!(b.manifest.contains("name=::math::square"));
        assert!(b.manifest.contains("name=::math::sum_sq"));
        let engine = wasmi::Engine::default();
        wasmi::Module::new(&engine, &b.bytes).expect("wasmi validates module wasm");
    }

    #[test]
    fn compile_app_packs_top_level_and_procs_into_one_wasm() {
        let top_src = "set total 0; for {set i 1} {$i <= 10} {incr i} { incr total $i }";
        let top_unit = ScriptUnit::parse(top_src).expect("parse top");
        let top_bc = Compiler::compile_unit(Rc::clone(&top_unit.source), &top_unit.commands, false);
        let helper = BundleMember {
            name: "double".into(),
            code: proc_bc(&["x"], "expr {$x + $x}"),
        };
        let b = compile_app("demo_app", &top_bc, &[helper], &EmitConfig::default())
            .expect("compile app");
        assert_eq!(b.kind, UnitKind::App);
        assert!(b.has_top_run);
        assert_eq!(b.entries.len(), 1);
        assert!(b.manifest.contains("unit=app"));
        let engine = wasmi::Engine::default();
        wasmi::Module::new(&engine, &b.bytes).expect("wasmi validates app wasm");
    }
}
