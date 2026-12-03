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
use crate::ir::{FailInfo, L2, L3, RemapOff};
use crate::pass::{self, assemble, EmitConfig};
use rtcl_ir::bytecode::{ByteCode, ForeachInfo, SrcSpan};
use std::borrow::Cow;
use std::fmt::Write as _;
use std::rc::Rc;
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
    /// 统一表重映射偏移（bundle 开启直连统一时 Some；宿主据此把
    /// `l2.vars.const_idx` 映到统一池构建共享 l2_consts / 模板）。
    pub remap: Option<RemapOff>,
    /// 本单元发射的直连边数（自递归 + 跨成员；manifest 遥测）。
    pub direct_edges: u32,
}

/// Member proc that could not be compiled to Wasm (kept on interpreter).
#[derive(Debug, Clone)]
pub struct SkippedMember {
    pub name: String,
    pub reason: String,
}

/// 跨成员直连统一表（bundle 级共享 `SessionTemplate` 的原料）。
///
/// Module/App bundle 把全部成员的常量池 / locals 伪常量段 / 站点表 /
/// foreach info 表 / fails 合并为单一池：各成员发射用 [`RemapOff`]
/// 重映射索引，宿主按此构建一份共享 SessionTemplate——名字柄跨成员
/// 一致后，会话单栈（with_top）解析在被直连进入的成员体内同样正确。
/// 实常量段尾追加全部直连调用词（失败帧 `(procedure "词")` 的词源）。
#[derive(Debug, Clone)]
pub struct BundleUnified {
    pub consts: Vec<String>,
    pub locals: Vec<String>,
    pub sites: Vec<SrcSpan>,
    pub lines: Vec<u32>,
    pub source: Rc<str>,
    pub infos: Vec<ForeachInfo>,
    pub fails: Vec<FailInfo>,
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
    /// 统一表（直连边存在时 Some；宿主据此构建共享 SessionTemplate）。
    pub unified: Option<BundleUnified>,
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

    // 3b. 直连边检测（自递归 + 跨成员，bundle 布局期静态判定）：站点
    //     首词按名匹配本 bundle 成员（与运行期 dispatch 按名解析同判
    //     据）。跨成员直连前置：统一常量池（RemapOff）+ 共享
    //     SessionTemplate——名字柄/站点/info 跨成员一致后，会话单栈
    //     （with_top）解析在被直连进入的成员体内同样正确。安全门：
    //     - RTCL_JIT_NO_CROSS_DIRECT=1 关跨边（自边保留）；
    //     - 调用方/被调方均无 foreach（bind 的循环变量名字写依赖
    //       interp 帧；直连无帧单元写不到自己的帧）；
    //     - 调用方无 EvalScript、无上下文改写站点（namespace/eval/
    //       uplevel/interp 首词）——裸名匹配的解析语境一致性；
    //     - 跨边另需全体成员同源（合并站点表切片同一 source）且同
    //       命名空间；仅自边且源不一致 → 退回遗留编码（成员 id 作
    //       cur_proc，行为与直连落地版一致，无帧词）。
    //     任何直连边 + 门全过 → 统一表 Some：成员发射带 RemapOff，
    //     宿主按 `WasmBundle.unified` 构建共享模板。
    // 零成员 bundle（纯顶层 App）：无直连边可检，直接走原表路径。
    let cross_allowed = !lowered_members.is_empty()
        && !crate::env_enabled("RTCL_JIT_NO_CROSS_DIRECT");
    let name_keys: Vec<(String, String)> = lowered_members
        .iter()
        .map(|(n, _, _, _, _)| {
            let bare = n.trim_start_matches("::").to_string();
            let short = bare.rsplit("::").next().unwrap_or("").to_string();
            (bare, short)
        })
        .collect();
    let ns_of = |bare: &str| -> String {
        match bare.rfind("::") {
            Some(p) => bare[..p].to_string(),
            None => String::new(),
        }
    };
    let same_ns = name_keys
        .iter()
        .all(|(b, _)| ns_of(b) == ns_of(&name_keys[0].0));
    let dead_source: Rc<str> = Rc::from("");
    let base_src: &Rc<str> = match lowered_members.first() {
        Some((_, u, _, _, _)) => &u.source,
        None => &dead_source,
    };
    let same_source = lowered_members
        .iter()
        .all(|(_, u, _, _, _)| Rc::ptr_eq(&u.source, base_src) || *u.source == **base_src);
    let l3_has = |l3: &L3, pred: &dyn Fn(&L3) -> bool| -> bool {
        let mut hit = false;
        assemble::walk(l3, &mut |n| {
            if pred(n) {
                hit = true;
            }
        });
        hit
    };
    let has_foreach = |l3: &L3| -> bool {
        l3_has(l3, &|n| {
            matches!(
                n,
                L3::Instr(crate::ir::Instr::ForeachStart { .. })
                    | L3::Instr(crate::ir::Instr::ForeachBind { .. })
            )
        })
    };
    let foreach_free: Vec<bool> = lowered_members
        .iter()
        .map(|(_, _, _, l3, _)| !has_foreach(l3))
        .collect();
    let has_evalscript = |l3: &L3| -> bool {
        l3_has(l3, &|n| matches!(n, L3::Instr(crate::ir::Instr::EvalScript { .. })))
    };
    let has_risky_sites = |u: &ByteCode| -> bool {
        u.sites.iter().any(|s| {
            let w = s
                .text
                .slice(u.source.as_ref())
                .split_whitespace()
                .next()
                .unwrap_or("");
            matches!(w, "namespace" | "eval" | "uplevel" | "interp")
        })
    };
    // fast 资格的目标参数量（跨边静态 argc 匹配 = 目标 np + 1）。
    let np_of: Vec<Option<usize>> = lowered_members
        .iter()
        .map(|(_, u, l2, l3, fk)| if *fk { assemble::fast_nparams(l2, l3, u) } else { None })
        .collect();

    // 边收集：edges[i] = [(site, target_j, word, slot_arg 占位 0)]；
    // target_j == i 即自边。匹配序：全限定裸名 → 短名（同 ns bundle
    // 才启用短名——全限定匹配不受 ns 门约束）。
    let mut edges: Vec<Vec<(u32, usize, String, i32)>> =
        vec![Vec::new(); lowered_members.len()];
    for (mi, (_, u, _l2, l3, fast_ok)) in lowered_members.iter().enumerate() {
        if !*fast_ok {
            continue;
        }
        assemble::walk(l3, &mut |n| {
            if let L3::Instr(crate::ir::Instr::CallSite { site, .. }) = n {
                let word = u
                    .sites
                    .get(*site as usize)
                    .map(|sp| {
                        sp.text
                            .slice(u.source.as_ref())
                            .split_whitespace()
                            .next()
                            .unwrap_or("")
                            .to_string()
                    })
                    .unwrap_or_default();
                if word.is_empty() {
                    return;
                }
                let wtrim = word.trim_start_matches("::");
                let (bare_i, short_i) = &name_keys[mi];
                if wtrim == bare_i.as_str() {
                    edges[mi].push((*site, mi, word, 0));
                    return;
                }
                if let Some((tj, _)) = name_keys
                    .iter()
                    .enumerate()
                    .find(|(j, (b, _))| *j != mi && b.as_str() == wtrim)
                {
                    edges[mi].push((*site, tj, word, 0));
                    return;
                }
                // 短名匹配：bundle 级 same_ns 已保证全体同 ns（裸名
                // 解析语境一致）；短名歧义风险与运行期 dispatch 同级。
                if same_ns {
                    if let Some((tj, _)) = name_keys
                        .iter()
                        .enumerate()
                        .find(|(_, (b, s))| s.as_str() == wtrim && b.as_str() != bare_i.as_str())
                    {
                        edges[mi].push((*site, tj, word, 0));
                        return;
                    }
                    if short_i.as_str() == wtrim {
                        edges[mi].push((*site, mi, word, 0));
                    }
                }
            }
        });
    }
    // 门过滤：跨边要求 cross_allowed + 同源 + 同 ns + 双端 foreach
    // 自由 + 调用方 eval 自由 + 被调 fast（fast_ok 已保证——边只在
    // fast 调用方收集，目标资格在下面 layout 时复核 np_of）。
    for (mi, es) in edges.iter_mut().enumerate() {
        let caller_ok = cross_allowed
            && same_source
            && same_ns
            && foreach_free[mi]
            && !has_evalscript(&lowered_members[mi].3)
            && !has_risky_sites(&lowered_members[mi].1);
        es.retain(|(_, tj, _, _)| {
            if *tj == mi {
                return true; // 自边恒保留
            }
            caller_ok && foreach_free[*tj] && np_of[*tj].is_some()
        });
    }
    let has_direct = edges.iter().any(|e| !e.is_empty());
    let unified_on = has_direct && same_source;

    // 统一表构建 + 每成员 RemapOff + 直连词柄追加（实常量段尾）。
    let mut unified: Option<BundleUnified> = None;
    let mut remaps: Vec<Option<RemapOff>> = vec![None; lowered_members.len()];
    if unified_on {
        let mut consts: Vec<String> = Vec::new();
        let mut locals: Vec<String> = Vec::new();
        let mut sites: Vec<SrcSpan> = Vec::new();
        let mut lines: Vec<u32> = Vec::new();
        let mut infos: Vec<ForeachInfo> = Vec::new();
        let mut fails: Vec<FailInfo> = Vec::new();
        let mut offsets: Vec<RemapOff> = Vec::with_capacity(lowered_members.len());
        for (mi, (_, u, l2, _l3, _fk)) in lowered_members.iter().enumerate() {
            let consts_pfx = consts.len() as u32;
            let locals_pfx = locals.len() as u32;
            let sites_pfx = sites.len() as u32;
            let infos_pfx = infos.len() as u32;
            consts.extend(u.constants().iter().cloned());
            locals.extend(u.locals().iter().cloned());
            sites.extend(u.sites.iter().map(|s| s.text));
            lines.extend(u.sites.iter().map(|s| s.line));
            for ii in 0..u.foreach_info_len() {
                if let Some(fi) = u.foreach_info(ii) {
                    infos.push(fi.clone());
                }
            }
            fails.extend(l2.fails.iter().cloned());
            offsets.push(RemapOff {
                consts_len: u.constants().len() as u32,
                consts_pfx,
                locals_pfx,
                total_consts: 0, // 第二遍回填
                sites_pfx,
                infos_pfx,
            });
            remaps[mi] = Some(offsets[mi]);
            let _ = mi;
        }
        let total_consts = consts.len() as u32;
        for o in &mut offsets {
            o.total_consts = total_consts;
        }
        for (mi, o) in offsets.iter().enumerate() {
            remaps[mi] = Some(*o);
        }
        // 直连词追加：每条边首词（统一池尾；帧装饰 const_name 词源）。
        // 统一池共享——词在任何成员会话语境下解析一致（同一份 consts
        // 表）；wrapper slot 参数 = 词柄 + DIRECT_WORD_BASE（与宿主
        // 表槽 0..127 数值域分离）。
        let mut word_idx: rustc_hash::FxHashMap<String, u32> = rustc_hash::FxHashMap::default();
        for es in edges.iter_mut() {
            for (_, _, word, handle) in es.iter_mut() {
                let idx = *word_idx.entry(word.clone()).or_insert_with(|| {
                    let i = consts.len() as u32;
                    consts.push(word.clone());
                    i
                });
                *handle = crate::abi::const_handle(idx) as i32 + assemble::DIRECT_WORD_BASE;
            }
        }
        unified = Some(BundleUnified {
            consts,
            locals,
            sites,
            lines,
            source: Rc::clone(&lowered_members[0].1.source),
            infos,
            fails,
        });
    }
    if !unified_on {
        // 遗留自边编码：slot 参数 = 成员 id（cur_proc 旧语义；帧词
        // 不可用——< DIRECT_WORD_BASE 被 proc_exit_frame 忽略）。
        for (mi, es) in edges.iter_mut().enumerate() {
            for e in es.iter_mut() {
                if e.1 == mi {
                    e.3 = mi as i32;
                }
            }
        }
    }

    // 4. Build TypeSection: standard ABI types (0..25, 24=FRAME_ENTER
    //    25=FRAME_LEAVE) + bundle dispatch types:
    //    - TY_MOD_ENTRY (26): (i32) -> (i32)
    //    - TY_MOD_FAST  (27): (i32, i32, i32, i32) -> (i64, i32)
    let mut types = assemble::build_types();
    // 分派类型下标 = build_types 的 24（FRAME_ENTER）之后追加。
    let ty_mod_entry: u32 = 26;
    let ty_mod_fast: u32 = 27;
    types.ty().function(vec![I32], vec![I32]);
    types.ty().function(vec![I32, I32, I32, I32], vec![I64, I32]);

    let imports = assemble::build_imports(any_fast, cfg.import_memory, cfg.handler_table);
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
        // 顶层单元无注册名语境（App 顶层 / script），无直连站点；
        // 顶层保持原表（独立 SessionTemplate，见 compile_and_run_app）。
        let emitted = assemble::emit_unit_bodies(
            &l3,
            &l2,
            &unfused,
            cfg,
            fast_impl_idx,
            cur_site_global,
            &assemble::DirectSpec::default(),
            None,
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
    // 索引预分配 + 直连边→发射参数装配（DirectSpec）。直连 `call
    // <wrapper>` 需要在发射调用方 fast 体**之前**知道被调方 wrapper 的
    // 函数段下标——先按确定性顺序分配全部索引，再逐成员发射。
    // fast-eligible 成员才启用。
    let mut layout: Vec<(u32, u32, u32, assemble::DirectSpec)> =
        Vec::with_capacity(lowered_members.len());
    {
        let mut next = next_func_idx;
        let mut wrap_of: Vec<u32> = vec![0; lowered_members.len()];
        for (mi, (_m_name, _unfused, _l2, _l3, fast_ok)) in lowered_members.iter().enumerate() {
            next += 1;
            let impl_idx = next;
            let mut wrap_idx = 0u32;
            if *fast_ok {
                next += 2;
                wrap_idx = impl_idx + 1;
            }
            wrap_of[mi] = wrap_idx;
        }
        let mut next2 = next_func_idx;
        for (mi, (_m_name, _unfused, _l2, _l3, fast_ok)) in lowered_members.iter().enumerate() {
            let run_idx = next2;
            next2 += 1;
            let impl_idx = next2;
            if *fast_ok {
                next2 += 2;
            }
            let mut spec = assemble::DirectSpec::default();
            spec.self_entry_id = mi as i32;
            if *fast_ok {
                for (site, tj, _word, slot_arg) in &edges[mi] {
                    if *tj == mi {
                        // 自边：wrapper 下标发射期补全（fast_impl+1），
                        // argc = 本单元 np+1。
                        spec.self_sites.insert(*site, *slot_arg);
                    } else if let Some(tnp) = np_of[*tj] {
                        // 跨边：目标 wrapper 下标 + 静态 argc 门（不匹配
                        // 交宿主分派给 wrong#args 规范错误）。
                        spec.cross.insert(
                            *site,
                            assemble::DirectEdge {
                                wrap_idx: wrap_of[*tj],
                                entry_id: *tj as i32,
                                slot_arg: *slot_arg,
                                argc: tnp as u32 + 1,
                            },
                        );
                    }
                }
            }
            layout.push((run_idx, impl_idx, wrap_of[mi], spec));
        }
        next_func_idx = next;
    }

    for (idx, (m_name, unfused, l2, l3, _fast_ok)) in lowered_members.into_iter().enumerate() {
        let id = idx as u32;
        let (run_idx, fast_impl_idx, _wrap_idx, direct_spec) = layout[idx].clone();
        let direct_edges = (direct_spec.self_sites.len() + direct_spec.cross.len()) as u32;
        let emitted = assemble::emit_unit_bodies(
            &l3,
            &l2,
            &unfused,
            cfg,
            fast_impl_idx,
            cur_site_global,
            &direct_spec,
            remaps[idx],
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
            debug_assert_eq!(_wrap_idx, fast_impl_idx + 1);
            let wrap_idx = _wrap_idx;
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
            remap: remaps[idx],
            direct_edges,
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
        unified,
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
    #[cfg(feature = "wasm-host")]
    fn probe_lin_direct_frame_validation() {
        // lin：expr 内位自调（fast 直连边）——C2a 帧协议发射的 wasmi 校验。
        let bc = proc_bc(
            &["n"],
            "if {$n <= 0} { return 0 }; expr {1 + [lin [expr {$n - 1}]]}",
        );
        // handler_table 轨（wasm-host 同配置）——C2a 帧协议发射路径。
        let cfg = EmitConfig {
            mem_base: crate::wasm_abi::jit_mem_base(),
            import_memory: true,
            handler_table: true,
            ..EmitConfig::default()
        };
        let b = compile_fn("lin", &bc, &cfg).expect("compile fn lin");
        let engine = wasmi::Engine::default();
        match wasmi::Module::new(&engine, &b.bytes) {
            Ok(_) => eprintln!("lin module validates OK"),
            Err(e) => eprintln!("lin module VALIDATION FAIL: {e}"),
        }
        std::fs::write("/tmp/lin-ht.wasm", &b.bytes).expect("dump module");
        // 指令级 dump：impl 体（code section 第 2 个 body = 函数 #28）
        // 0xa40..0xb20 区间的操作符 + 偏移。
        use wasmparser::{Parser, Payload, Operator};
        let mut body_idx = -1i64;
        for payload in Parser::new(0).parse_all(&b.bytes) {
            if let Payload::CodeSectionEntry(body) = payload.expect("parse") {
                body_idx += 1;
                let rd = match body.get_operators_reader() {
                    Ok(rd) => rd,
                    Err(_) => continue,
                };
                let mut ops: Vec<(u64, String)> = Vec::new();
                for item in rd.into_iter_with_offsets() {
                    let (op, o) = match item {
                        Ok(pair) => pair,
                        Err(e) => {
                            eprintln!("  READ ERR: {e}");
                            break;
                        }
                    };
                    ops.push((o, format!("{op:?}")));
                    if matches!(op, Operator::End) {
                        break;
                    }
                }
                let base = ops.first().map(|x| x.0).unwrap_or(0);
                let opn = ops.len();
                eprintln!("  [body {body_idx}] ops={opn} base={base:#x}");
                for (o, txt) in &ops {
                    eprintln!("    {o:#06x} {} {}", o - base, txt);
                }
            }
        }
    }

    #[test]
    fn probe_self_recursion_with_slot_writes_eligibility() {
        std::env::set_var("JIT_FT", "1");
        // 形状盘点：自递归 × 槽写 × fast 闸。eval_script（命令替换在
        // set 词位/未知命令）会把体打成经典层——直连覆盖需要真正的
        // fast 形状。
        let shapes: &[(&str, &str)] = &[
            // rsum 实测形状：eval_script 拒绝（经典层）。
            ("set_call", "if {$n <= 0} { return 0 }; set r [sr [expr {$n - 1}]]; return [expr {$n + $r}]"),
            // 语句位自调 + 简单变量实参（sum_sq 的 CallSite 形状）。
            ("stmt_call", "if {$n <= 0} { return 0 }; set m [expr {$n - 1}]; sr $m; return 1"),
            // set + 简单变量实参的自调（sum_sq 同构、自指）。
            ("set_call_var", "if {$n <= 0} { return 0 }; set v [sr $n]; return $v"),
            // 尾递归累加器（纯参读——无槽写对照组）。
            ("tail_acc", "if {$n < 2} { return $n }; sr [expr {$n - 1}] [expr {$n + $n}]"),
            // 可运行的直连自递归×槽写形状（dsr(n) = Σn；set + var 实参
            // 自调——test-jit 4d 用）。
            ("dsr", "if {$n <= 0} { return 0 }; set m [expr {$n - 1}]; set v [dsr $m]; return [expr {$n + $v}]"),
        ];
        for (label, body) in shapes {
            let bc = proc_bc(&["n"], body);
            match compile_fn("sr", &bc, &EmitConfig::default()) {
                Ok(b) => eprintln!(
                    "{label}: fast={} unified={} edges={}",
                    b.entries[0].fast.is_some(),
                    b.unified.is_some(),
                    b.entries[0].direct_edges,
                ),
                Err(e) => eprintln!("{label}: rejected {e:?}"),
            }
        }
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

    #[test]
    fn compile_app_zero_members_validates() {
        // 纯顶层 App（无成员 proc）：直连检测步的 name_keys/same_source
        // 对空成员表曾索引越界 panic（demo_app 实测）——零成员回归钉。
        let top_src = "set acc 0; for {set i 1} {$i <= 4} {incr i} { incr acc $i }";
        let top_unit = ScriptUnit::parse(top_src).expect("parse top");
        let top_bc = Compiler::compile_unit(Rc::clone(&top_unit.source), &top_unit.commands, false);
        let b = compile_app("solo_app", &top_bc, &[], &EmitConfig::default())
            .expect("compile zero-member app");
        assert_eq!(b.kind, UnitKind::App);
        assert!(b.has_top_run);
        assert!(b.entries.is_empty());
        assert!(b.unified.is_none(), "无成员即无直连边 → 无统一表");
        let engine = wasmi::Engine::default();
        wasmi::Module::new(&engine, &b.bytes).expect("wasmi validates zero-member app wasm");
    }
}
