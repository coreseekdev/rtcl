//! Bytecode execution driving the real interpreter state.
//!
//! This is the seam between [`ProcDef`]'s definition-time compilation and
//! the tree-walk: a proc body compiled once at `proc` time runs here
//! op-by-op, eliminating the per-call re-parse + AST walk.  Every op's
//! semantics are the tree-walk's — arithmetic goes through
//! `types::expr_ops`, variable reads through
//! [`Interp::eval_var_ref`], dispatches through
//! [`Interp::dispatch_values`] — so the two paths are interchangeable
//! down to errorInfo frames.
//!
//! Error-frame protocol (mirrors `eval_command` + the loop constructs):
//! each compiled command opens a site with `BeginCmd`.  A failing op is
//! frameless iff it belongs to the *body* of the current command's own
//! inline construct (`if` arm / `while` body — tracked via not-taken
//! condition jumps and [`OpCode::BodyMark`] for taken-jump else entries);
//! body errors propagate frameless exactly like the constructs' `err_fresh`
//! suppression in the tree-walk.  Everything else appends the site's
//! harness frame — through the word-error branch (`LoadVar`/`EvalScript`,
//! honouring `err_from_subst`) or the dispatch branch (everything else).

use super::eval::CompletionMode;
use super::util::has_ns_sep;
use super::{CmdSites, Interp, Rc};
use crate::error::{Error, Result};
use crate::value::Value;
use rtcl_parser::{ByteCode, Compiler, OpCode};

use crate::interp::error_code as ec;
use core::fmt::Write as _;
use std::sync::{Mutex, OnceLock};

/// TIP #280 variant of proc-body compilation accepting invisible
/// continuation-line offsets `cl_locs`.
pub fn compile_proc_body_cl(
    params: &[(String, Option<String>)],
    body: &str,
    epoch: u64,
    skip_folds: &[String],
    mathop_folds: &[String],
    trace_mode: bool,
    cl_locs: Option<Rc<[u32]>>,
    depth: rtcl_parser::CompileDepth,
    raw_strings: bool,
    kind: rtcl_ir::UnitKind,
    ext_emitters: &dyn rtcl_parser::CommandEmitterSource,
) -> Option<Rc<ByteCode>> {
    let unit = rtcl_parser::ScriptUnit::parse_with_options(
        body,
        rtcl_parser::ParseOptions { raw_strings },
    )
    .ok()?;
    let names: Vec<&str> = params.iter().map(|(n, _)| n.as_str()).collect();
    // F4 诊断模式：no_fuse——编译期跳过超指令融合（规范窗口形状）；
    // 不用 fused→unfused 的展开产物（展开形与编译期不融合在 BeginCmd
    // 站点结构上不同形，sweep p47 族实证 errorInfo 帧面分歧）。
    let no_fuse = diagnostic_mode();
    let mut code = Compiler::compile_unit_locals_skipping_cl_depth_raw(
        Rc::clone(&unit.source),
        &unit.commands,
        &names,
        skip_folds,
        mathop_folds,
        trace_mode,
        no_fuse,
        cl_locs,
        depth,
        raw_strings,
        ext_emitters,
    );
    if std::env::var_os("JIT_FT").is_some() {
        eprintln!(
            "[cg] params={:?} aligned={:?} nlocals={}",
            names,
            code.params_aligned,
            code.locals().len()
        );
    }
    if std::env::var_os("RTCL_DUMP_BODY").is_some() {
        eprintln!(
            "[dump] consts={:?}\n[dump] ops={:?}",
            code.constants(),
            code.ops().iter().take(24).collect::<Vec<_>>()
        );
    }
    code.epoch = epoch;
    code.kind = kind;
    Some(Rc::new(code))
}

/// F3：epoch 失配缓存体的重编译（失效 + 再编译，不再落树）。
///
/// 消费门（`code.epoch == tier1_epoch`）拒绝一个已编译体时，同一源文本
/// 按 [`compile_proc_body`] 重走编译（当前遮蔽面 + 当前 epoch 戳），产物
/// memo 进 [`Interp::stale_recompiles`]：键 = 失配单元的 `Rc` 身份（stale
/// 副本被条目钉住，键不悬垂；体重定义后旧键随 FIFO 有界驻留）——同一
/// 失配体每个 epoch 世代只重编译一次，成本在编译期一次，不在执行期。
///
/// `None` = 同文本重解析失败（理论不达：原编译成功过，parse 是文本的
/// 纯函数）；调用方落树 = 旧行为兜底。**绝不把 stale 体交回执行**——
/// 它的折叠面可能对当前世界是错的（失效的原因）。
pub fn recompile_stale_body(
    interp: &mut Interp,
    stale: &Rc<ByteCode>,
    params: &[(String, Option<String>)],
    body: &str,
) -> Option<Rc<ByteCode>> {
    const STALE_RECOMPILE_MAX: usize = 32;
    let cached = interp
        .cc
        .stale_recompiles
        .iter()
        .find(|(s, _)| Rc::ptr_eq(s, stale));
    if let Some((_, fresh)) = cached {
        if fresh.epoch == interp.tier1_epoch {
            return Some(Rc::clone(fresh));
        }
    }
    let shadows = interp.shadowed_tier1_folds();
    let mathop_folds = interp.mathop_fold_heads();
    let depth = rtcl_parser::CompileDepth {
        base_levels: interp.num_levels,
        max_depth: interp.limits.max_call_depth,
    };
    let fresh = compile_proc_body_cl(
        params,
        body,
        interp.tier1_epoch,
        &shadows,
        &mathop_folds,
        !interp.debug.exec_traces.is_empty(),
        stale.cl_locs.clone(),
        depth,
        interp.raw_strings,
        stale.kind,
        &*interp,
    )?;
    crate::interp::dbgtrace::event("recompile_body", "");
    match interp
        .cc
        .stale_recompiles
        .iter_mut()
        .find(|(s, _)| Rc::ptr_eq(s, stale))
    {
        Some(slot) => slot.1 = Rc::clone(&fresh),
        None => {
            if interp.cc.stale_recompiles.len() >= STALE_RECOMPILE_MAX {
                interp.cc.stale_recompiles.pop_front();
            }
            interp
                .cc
                .stale_recompiles
                .push_back((Rc::clone(stale), Rc::clone(&fresh)));
        }
    }
    Some(fresh)
}

/// 诊断/调试模式开关（BYTECODE-SPEC §3.5）：关闭单元缓存复用与超指令
/// 融合（按请求编译同一 v1 编码单元），JIT/预编译钩子关；不改变语义、
/// 不引入第二解释器。也可用 RTCL_DIAG=1 环境变量打开。
pub fn set_diagnostic_mode(on: bool) -> () {
    DIAG_ON.store(on, core::sync::atomic::Ordering::Relaxed)
}

static DIAG_ON: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// 诊断/调试模式位（RTCL_DIAG / set_diagnostic_mode）：字节码 VM 的一种
/// 运行方式——不缓存（parse_cache/bytecode_cache/body_memo/lambda_code_cache
/// 全旁路，eval 单元按请求编译即弃）+ 不融合（规范窗口形）+ JIT 关（预编译
/// 钩子与 Site A 执行器探针拒绝）。sweep 差分轴 = VM 默认(缓存/融合) vs
/// VM 诊断(按请求/未融合)，同一字节码引擎。
pub fn diagnostic_mode() -> bool {
    if DIAG_ON.load(core::sync::atomic::Ordering::Relaxed) {
        return true;
    }
    static DIAG: OnceLock<bool> = OnceLock::new();
    *DIAG.get_or_init(|| std::env::var_os("RTCL_DIAG").is_some_and(|v| !v.is_empty() && v != "0"))
}

/// 诊断/调试观察记录（BYTECODE-SPEC §3.4.3 v1；step/breakpoint/trace/
/// disassemble/error 事件）。字段与源码关联全部来自当前 ByteCodeUnit 的
/// 调试段（sites/line_map/source）。
#[derive(Debug)]
pub struct DiagnosticRecord<'a> {
    pub version: u16,
    pub kind: &'static str,
    pub unit_id: u64,
    pub unit_kind: rtcl_ir::UnitKind,
    pub pc: u32,
    pub opcode: &'static str,
    pub site: Option<u32>,
    pub line: u32,
    pub line_rel: u32,
    pub line_delta: u32,
    pub cmd_span: Option<(u32, u32)>,
    pub stack_depth: u32,
    pub frame_depth: u32,
    pub source: &'a str,
}

/// 诊断记录回调（无分配；仅诊断模式且注册钩子时调用）。
pub type DiagnosticHook = for<'a> fn(&DiagnosticRecord<'a>);

/// 断点地址（BYTECODE-SPEC §3.4.3）：`source_fnv` = 单元源码 FNV-1a 64，
/// `line` = 源码绝对 1-based 行；可选 `word_index` 要求该行命令站点含该词。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiagnosticBreakpoint {
    pub source_fnv: u64,
    pub line: u32,
    pub word_index: Option<u32>,
}

/// 源码文本的诊断摘要（与 codec source_fnv64 同式）。
pub fn diagnostic_source_fnv(source: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in source.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

static DIAG_HOOK: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
static DIAG_BREAKPOINTS: OnceLock<Mutex<Vec<DiagnosticBreakpoint>>> = OnceLock::new();

/// 注册/清除诊断钩子（进程级；解释器单线程）。
pub fn set_diagnostic_hook(hook: Option<DiagnosticHook>) {
    DIAG_HOOK.store(
        hook.map_or(0, |f| f as usize),
        core::sync::atomic::Ordering::Relaxed,
    );
}

/// 设置断点集合（诊断模式下按源码摘要+行解析；空集合清除）。
pub fn set_diagnostic_breakpoints(breakpoints: Vec<DiagnosticBreakpoint>) {
    let m = DIAG_BREAKPOINTS.get_or_init(|| Mutex::new(Vec::new()));
    match m.lock() {
        Ok(mut g) => *g = breakpoints,
        Err(p) => *p.into_inner() = breakpoints,
    }
}

/// 清除全部诊断断点。
pub fn clear_diagnostic_breakpoints() {
    set_diagnostic_breakpoints(Vec::new());
}

fn diag_hook_active() -> Option<DiagnosticHook> {
    if !diagnostic_mode() {
        return None;
    }
    let p = DIAG_HOOK.load(core::sync::atomic::Ordering::Relaxed);
    if p == 0 {
        None
    } else {
        Some(unsafe { core::mem::transmute::<usize, DiagnosticHook>(p) })
    }
}

fn diag_breakpoints_for(source: &str) -> Vec<DiagnosticBreakpoint> {
    let Some(m) = DIAG_BREAKPOINTS.get() else {
        return Vec::new();
    };
    let g = match m.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    if g.is_empty() {
        return Vec::new();
    }
    let h = diagnostic_source_fnv(source);
    g.iter().copied().filter(|b| b.source_fnv == h).collect()
}

struct DiagLoc {
    opcode: &'static str,
    site: Option<u32>,
    line: u32,
    line_rel: u32,
    line_delta: u32,
    cmd_span: Option<(u32, u32)>,
}

fn diag_loc_at(code: &ByteCode, op: &OpCode, pc: u32, cur_site: usize) -> DiagLoc {
    let (opidx, fields) = rtcl_ir::opspec::decompose(op);
    let spec = rtcl_ir::opspec::OPS.get(opidx as usize);
    let opcode = spec.map_or("?", |sp| sp.name);
    let site = if spec.is_some_and(|sp| sp.site_open) {
        Some(fields[0] as u32)
    } else if cur_site != usize::MAX {
        Some(cur_site as u32)
    } else {
        None
    };
    let line = code.line_at(pc as usize);
    let (line_rel, line_delta, cmd_span) = match site.and_then(|si| code.sites.get(si as usize)) {
        Some(site_rec) => (
            site_rec.line_rel,
            site_rec.line_delta,
            Some((site_rec.text.start, site_rec.text.end)),
        ),
        None => (line, 0, None),
    };
    DiagLoc {
        opcode,
        site,
        line,
        line_rel,
        line_delta,
        cmd_span,
    }
}

fn emit_diag_record(
    hook: DiagnosticHook,
    kind: &'static str,
    code: &ByteCode,
    pc: u32,
    loc: &DiagLoc,
    stack_depth: u32,
    frame_depth: u32,
) {
    let rec = DiagnosticRecord {
        version: 1,
        kind,
        unit_id: code.serial,
        unit_kind: code.kind,
        pc,
        opcode: loc.opcode,
        site: loc.site,
        line: loc.line,
        line_rel: loc.line_rel,
        line_delta: loc.line_delta,
        cmd_span: loc.cmd_span,
        stack_depth,
        frame_depth,
        source: code.source.as_ref(),
    };
    hook(&rec);
}

fn diag_breakpoint_hits(bps: &[DiagnosticBreakpoint], code: &ByteCode, loc: &DiagLoc) -> bool {
    bps.iter().any(|b| {
        b.line == loc.line
            && b.word_index.map_or(true, |wi| {
                loc.site
                    .and_then(|si| code.sites.get(si as usize))
                    .is_some_and(|s| (wi as usize) < s.word_srcs.len())
            })
    })
}

/// 发出 `disassemble` 诊断记录（逐指令；诊断模式且注册钩子时）。
/// 与 vm_exec 的 step/breakpoint/error 共用同一 bytecode+site+line 映射。
pub fn emit_disassemble_records(code: &ByteCode) {
    let Some(hook) = diag_hook_active() else {
        return;
    };
    for (i, op) in code.ops().iter().enumerate() {
        let pc = i as u32;
        let loc = diag_loc_at(code, op, pc, usize::MAX);
        emit_diag_record(hook, "disassemble", code, pc, &loc, 0, 0);
    }
}

/// 脚本运行类内建的层级豁免（C39 eval-form 重钉）：eval/uplevel 的分
/// 派括号 call_depth +1 与其**脚本**的 eval_depth +1 对同一逻辑层双
/// 重计数（3/层 → c39 eval-form 333 ≠ oracle 499 = 2/层）。豁免后
/// 该面的栈防线由原生栈量规承担（56MB 预算，重面前先于 64MB 溢出）。
pub fn dispatch_counts_level(name: &str) -> bool {
    !matches!(name, "eval" | "uplevel")
}

/// May the current call run its body through the bytecode executor?
/// F2 后执行 trace 不再钉回（trace 态单元按 trace_mode 编译，Tier1
/// 折叠名一律分派——traceev 批后事件层成立：step 面 = 分派站点
/// `dispatch_dynamic` 的 exec_step_begin/end 括号，per-invocation 面 =
/// dispatch_values → invoke_builtin_traced 的 enter/leave 括号 + 在册
/// builtin 的 step 栈推入，见 DIVERGENCES.md D-39①）；F4 后手动关
/// 断不再是钉回面（`diagnostic_mode` 承接为 no-cache/no-fusion 运行方
/// 式）——本门恒真，保留为「可否字节码」的单一问询点（fallback 白
/// 名单与 epoch 失配由各消费门自理）。
pub fn bytecode_applicable(_interp: &Interp) -> bool {
    true
}

// ---------------------------------------------------------------------------
// Executor state
// ---------------------------------------------------------------------------

/// One active bytecode loop (`LoopEnter` … `LoopExit`).
struct LoopFrame {
    cont: u32,
    brk: u32,
    /// X13/for-6.17：条件域 pc 范围 [cond_start, cond_end)——0/0 = 无
    /// 条件（foreach）。条件位 raise 的 break/continue 外传（体/next
    /// 位信号归本循环消费）；pc 范围判定不经区域栈（Cond 区整迭代
    /// 存活会把体位信号误路由——leaktest3 钉形）。
    cond_start: u32,
    cond_end: u32,
    /// `bodies` depth at `LoopEnter` — a `break`/`continue` jumping out of
    /// the loop pops every body region opened inside it.
    bodies_len: usize,
    /// Stack depth at `LoopEnter` — a `break`/`continue` can jump out from
    /// the middle of a body command whose value is still on the stack
    /// (`set y 1; break`); the tree-walk has no stack, so the jump must
    /// discard the partial command's leftovers.
    stack_len: usize,
    /// Site of the looping construct (`while`/`for`) — a `break`/`continue`
    /// truncates the body regions without their closing jumps, so the
    /// executor must re-attribute to the loop itself: the ops at the jump
    /// target (a re-checked condition, the next script) belong to it.
    owner: usize,
}

/// One active inline foreach/lmap (`ForeachStart` … `ForeachEnd`): the
/// strict-parsed data lists and the current iteration index; `collected`
/// is `Some` for an lmap (body results so far — kept across a `break`,
/// skipped by a `continue`).
struct ForeachFrame {
    lists: Vec<ForeachList>,
    idx: usize,
    /// Iteration count, fixed at start (max over groups) — ForeachNext
    /// used to recompute this per iteration over every group's list.
    iters: usize,
    collected: Option<Vec<Value>>,
    /// FRAMED unit (compiled outside a proc body): body errors gain the
    /// `("foreach"/"lmap" body line N)` exit frame and loop-var write
    /// failures gain the `(setting ... loop variable)` decoration — the
    /// dispatched foreach's tclsh shape at top level.
    framed: bool,
    lmap: bool,
    /// 0 = foreach, 1 = lmap, 2 = dict for (framed label / loop-var errors).
    kind: u8,
    /// Runtime-parsed `dict for` variable names when the compiled varlist
    /// word was non-literal (empty `ForeachInfo.groups` marker).
    dyn_names: Option<(String, String)>,
}

/// One foreach varlist: borrowed from a cached list rep, or owned.
///
/// A value that already carries a list internal rep is held by reference
/// (one Rc bump — tclsh's foreach keeps a refcount on the list object and
/// reads elements in place, and so does the tree engine's `strict_list_cow`
/// fast path).  Lists materialised from a string/dict rep are owned
/// vectors, exactly what `strict_list` produced before.  A mid-loop
/// mutation of the source (`lappend` on the iterated variable) copies
/// under COW, so iteration proceeds over the start snapshot in both
/// forms — matching tclsh, whose shared list is duplicated on first
/// write.
enum ForeachList {
    Rep(Value),
    Owned(Vec<Value>),
    Series(crate::value::SeriesRep),
    Concat(Value),
}

impl ForeachList {
    fn len(&self) -> usize {
        match self {
            ForeachList::Rep(v) => v.as_list_ref().map_or(0, <[Value]>::len),
            ForeachList::Owned(v) => v.len(),
            ForeachList::Series(s) => usize::try_from(s.len.max(0)).unwrap_or(usize::MAX),
            ForeachList::Concat(v) => v.concat_rep().map_or(0, |c| c.len),
        }
    }

    fn get(&self, i: usize) -> Option<Value> {
        match self {
            ForeachList::Rep(v) => v.as_list_ref().and_then(|s| s.get(i)).cloned(),
            ForeachList::Owned(v) => v.get(i).cloned(),
            ForeachList::Series(s) => {
                let i = i as i64;
                if i < s.len {
                    Some(s.element(i))
                } else {
                    None
                }
            }
            ForeachList::Concat(v) => v.concat_rep().and_then(|c| c.get(i)),
        }
    }
}

/// One inline body region currently executing — which command's construct
/// owns it (`BeginCmd` site index), and for a `for` loop's next script
/// that it IS the next region: a `continue` signal raised there escapes
/// the loop (for-8.2).
///
/// `Sub` marks an inlined `[...]` word: not a body (errors inside it are
/// NOT frameless) — it records which command's word the bracket belongs
/// to, so an error crossing it defers that command's frame to the top
/// level (the tree-walk's `eval_word` CommandSub boundary).
///
/// `Expr` marks an inlined `[...]` *operand of a compiled expression*
/// (`expr {[fib $n] + 1}`): eval_expr's bracket runs a plain nested eval
/// that sets no `err_from_subst`, so an error crossing it makes the
/// expression-owning command **append** its harness frame instead of
/// deferring.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Region {
    Body(u32),
    /// A foreach body region in a FRAMED unit (compiled outside a proc
    /// body): body errors crossing it gain the `("foreach" body line N)`
    /// exit frame — the dispatched foreach's shape, which tclsh shows at
    /// top level.  The bool is the lmap flag (the frame text differs).
    /// kind: 0 = foreach, 1 = lmap, 2 = dict for.
    BodyFramed(u32, u8),
    /// Compiled multi-word `switch` arm body: (site, pattern const idx, body word source offset).
    SwitchArm(u32, u32, u32),
    /// Dynamic-pattern switch arm: (site, dyn pattern table idx, line base).
    SwitchArmDyn(u32, u32, u32),
    Next(u32),
    /// A for/while loop's *condition* script region (X13 for-6.17)：
    /// break/continue raised inside it escape the loop entirely (the
    /// for/while surfaces the completion to its caller — oracle catch
    /// =3/4 钉形)，unlike body/next signals which the loop consumes.
    Cond(u32),
    Sub(u32),
    Expr(u32),
}

impl Region {
    pub fn site(self) -> usize {
        match self {
            Region::Body(s)
            | Region::BodyFramed(s, _)
            | Region::SwitchArm(s, _, _)
            | Region::SwitchArmDyn(s, _, _)
            | Region::Next(s)
            | Region::Cond(s)
            | Region::Sub(s)
            | Region::Expr(s) => s as usize,
        }
    }
}

/// Region stack entry: the open region plus whether it pushed a TIP #280
/// body CmdFrame (file-script inline bodies only).  One Vec instead of two
/// parallel pushes keeps the per-command region push/pop to a single
/// allocation-free write.
#[derive(Debug, Clone, Copy)]
pub struct RegionEntry {
    pub region: Region,
    owns: bool,
}

/// Open a region.  A body region entered in the file-execution context also
/// opens the TIP #280 CmdFrame that tclsh's per-body Tcl_EvalObjEx would
/// have pushed; the parallel flag lets the matching pop/truncate retire it.
/// A top-level file command's inline `[...]` is a separate
/// Tcl_EvalObjEx level in tclsh (its compiled proc/eval brackets are
/// not) — observable at the recursion boundary (c39 probe), so it holds
/// one `num_levels` while it runs.
#[inline]
fn region_owns_tcl_level(interp: &Interp, region: Region) -> bool {
    matches!(region, Region::Sub(_)) && interp.in_file_script && interp.file_body_depth == 0
}

#[inline]
fn push_region(interp: &mut Interp, code: &ByteCode, st: &mut VmState, region: Region) {
    let body = matches!(
        region,
        Region::Body(_)
            | Region::BodyFramed(_, _)
            | Region::SwitchArm(_, _, _)
            | Region::SwitchArmDyn(_, _, _)
    );
    // The region ops are pure and normally skip the lazy site sync; a
    // file-context body frame snapshots the construct command, so flush
    // the pending site first (only on the rare outermost-body edge).
    if body && interp.in_file_script && interp.file_body_depth == 0 {
        sync_interp_site(interp, code, st);
    }
    let owns = body && interp.push_inline_body_frame();
    if region_owns_tcl_level(interp, region) {
        interp.num_levels += 1;
    }
    st.bodies.push(RegionEntry { region, owns });
}

/// Close the innermost region (and its body CmdFrame, if it opened one).
#[inline]
pub fn pop_region(interp: &mut Interp, st: &mut VmState) -> Option<Region> {
    let entry = st.bodies.pop();
    if let Some(e) = entry {
        if e.owns {
            interp.pop_inline_body_frame();
        }
        let r = e.region;
        if matches!(r, Region::SwitchArmDyn(_, _, _)) {
            st.dyn_pats.pop();
        }
        if region_owns_tcl_level(interp, r) {
            interp.num_levels = interp.num_levels.saturating_sub(1);
        }
        return Some(r);
    }
    None
}

/// Truncate regions to `len` (break/continue/loop-exit unwinds), retiring
/// every body CmdFrame those regions opened.
#[inline]
fn truncate_regions(interp: &mut Interp, st: &mut VmState, len: usize) {
    while st.bodies.len() > len {
        pop_region(interp, st);
    }
}

fn next_region_open(regions: &[RegionEntry]) -> bool {
    regions.iter().any(|e| matches!(e.region, Region::Next(_)))
}

/// Route a break/continue that surfaced as an *error* (it crossed a
/// dispatched command or nested-script boundary — the compiled Break /
/// Continue ops jump directly) to the innermost inline loop, mirroring
/// cmd_while/cmd_for's body-eval handling.  With no inline loop of our
/// own the signal belongs to an enclosing tree-walk construct: propagate
/// unchanged.
fn loop_signal(interp: &mut Interp, st: &mut VmState, e: Error) -> Result<()> {
    if e.loop_level() > 1 {
        return Err(e.with_decremented_loop_level());
    }
    let is_brk = e.is_break();
    let Some(l) = st.loops.last() else {
        return Err(e);
    };
    let (bodies_len, stack_len, brk, cont, owner) =
        (l.bodies_len, l.stack_len, l.brk, l.cont, l.owner);
    // Condition-position signal escapes the enclosing loop (for-6.17).
    if cond_in_range(l, st.pc.wrapping_sub(1)) {
        truncate_regions(interp, st, bodies_len);
        st.stack.truncate(stack_len);
        st.loops.pop();
        return Err(e);
    }
    // A continue raised in a loop's next region escapes the loop too.
    if !is_brk && next_region_open(&st.bodies[bodies_len..]) {
        truncate_regions(interp, st, bodies_len);
        st.stack.truncate(stack_len);
        st.loops.pop();
        loop {
            let Some(l) = st.loops.last() else {
                return Err(e);
            };
            let (enc_bodies, enc_stack, enc_cont, enc_owner) =
                (l.bodies_len, l.stack_len, l.cont, l.owner);
            let in_next = next_region_open(&st.bodies[enc_bodies..]);
            truncate_regions(interp, st, enc_bodies);
            st.stack.truncate(enc_stack);
            if in_next {
                st.loops.pop();
                continue;
            }
            st.cur_site = enc_owner;
            st.pc = enc_cont as usize;
            return Ok(());
        }
    }
    truncate_regions(interp, st, bodies_len);
    st.stack.truncate(stack_len);
    st.cur_site = owner;
    st.pc = if is_brk { brk as usize } else { cont as usize };
    Ok(())
}

/// Deferred/appended frames for the inlined `[...]` regions an error
/// crosses on its way out of the unit: pop the region stack — a word
/// bracket (`Sub`) defers its owning command's frame to the top level
/// (the tree-walk's `eval_word` CommandSub boundary, outermost deferral
/// winning); an expression operand (`Expr`) APPENDS its owning command's
/// harness frame (eval_expr's bracket is a plain nested eval that marks
/// no `err_from_subst` — the command's frame is logged; err_harness_
/// frame's fresh-suppression branch reproduces the transparent-body
/// case, `expr {[if {1} {error x}]}`).  Body/next regions crossed add
/// nothing (their constructs log no frames of their own, the err_fresh
/// suppression).
///
/// `flow=true` marks a control-flow completion that will become an error
/// at the top level (D-11): tclsh logs the frame of the command whose
/// dispatch saw the completion, so EVERY region kind overwrites the
/// pending slot with its owner command's text (outermost wins) instead
/// of the error-path's suppress/append behaviour.
// ── D-3 残差：INNER 的 bytecode 操作码形（vm 路径）─────────────────

/// 命令词的源码是否编译期已知字面（tclsh TclWordKnownAtCompileTime 近似）。
pub fn src_word_is_literal(src: &str) -> bool {
    if src.len() >= 2 && src.starts_with('{') && src.ends_with('}') {
        return true;
    }
    if src.len() >= 2 && src.starts_with('"') && src.ends_with('"') {
        let inner = &src[1..src.len() - 1];
        return !inner.contains('$') && !inner.contains('[');
    }
    !src.contains('$') && !src.contains('[') && !src.contains('\\') && !src.starts_with("{*}")
}

/// 编译特化命令（set/incr/lappend/append/unset）的运行期失败操作码名。
/// 槽宽规则（tclsh 8.6.17 实测）：store/lappend/append 按槽 <256 用 1、
/// ≥256 用 4；incr 只在槽 <256 用 1，≥256 落入 Stk 名；unset 无宽度。
fn local4(slot: Option<usize>) -> bool {
    matches!(slot, Some(s) if s >= 256)
}

macro_rules! flat_name_fns {
    ($( $name:ident => [$s1:literal, $s4:literal, $a1:literal, $a4:literal, $stk:literal, $astk:literal] );* $(;)?) => {$(
        fn $name(code: &ByteCode, is_array: bool, slot: Option<usize>) -> &'static str {
            if code.locals_mode {
                const T: [[&str; 2]; 2] = [[$s1, $s4], [$a1, $a4]];
                T[is_array as usize][local4(slot) as usize]
            } else if is_array {
                $astk
            } else {
                $stk
            }
        }
    )*};
}

flat_name_fns! {
    store_name => ["storeScalar1", "storeScalar4", "storeArray1", "storeArray4", "storeStk", "storeArrayStk"];
    lappend_name => ["lappendScalar1", "lappendScalar4", "lappendArray1", "lappendArray4", "lappendListStk", "lappendListArrayStk"];
    append_name => ["appendScalar1", "appendScalar4", "appendArray1", "appendArray4", "appendStk", "appendArrayStk"];
}

fn incr_name(code: &ByteCode, is_array: bool, slot: Option<usize>, imm: bool) -> &'static str {
    const T: [[[&str; 2]; 2]; 2] = [
        [["incrScalar1", "incrScalar1Imm"], ["incrStk", "incrStkImm"]],
        [
            ["incrArray1", "incrArray1Imm"],
            ["incrArrayStk", "incrArrayStkImm"],
        ],
    ];
    let wide = !code.locals_mode || local4(slot);
    T[is_array as usize][wide as usize][imm as usize]
}

fn unset_name(code: &ByteCode, is_array: bool) -> &'static str {
    const T: [[&str; 2]; 2] = [["unsetStk", "unsetArrayStk"], ["unsetScalar", "unsetArray"]];
    T[code.locals_mode as usize][is_array as usize]
}

fn array_base_slot(code: &ByteCode, name: &str) -> Option<usize> {
    let base = name.split('(').next().unwrap_or(name);
    local_slot_of(code, base)
}

/// Array flag and slot lookup for a named variable operand.
fn name_layout(code: &ByteCode, name: &str) -> (bool, Option<usize>) {
    let arr = name.contains('(') && name.ends_with(')');
    let slot = if arr {
        array_base_slot(code, name)
    } else {
        local_slot_of(code, name)
    };
    (arr, slot)
}

/// 写类 op（store/incr/lappend 及其融合形）失败时的 INNER 名。
fn write_op_inner_hint(code: &ByteCode, op: &OpCode) -> Option<&'static str> {
    let named = |i: u32, f: fn(&ByteCode, bool, Option<usize>) -> &'static str| {
        let (arr, slot) = name_layout(code, code.get_const(i).unwrap_or(""));
        Some(f(code, arr, slot))
    };
    let var_incr = |i: u32| {
        let (arr, slot) = name_layout(code, code.get_const(i).unwrap_or(""));
        Some(incr_name(code, arr, slot, true))
    };
    match op {
        OpCode::StoreLocal(s) => Some(store_name(code, false, Some(*s as usize))),
        OpCode::StoreLocalPop(s) | OpCode::SubEndStoreLocalPop(s) => {
            Some(store_name(code, false, Some(u32::from(*s) as usize)))
        }
        OpCode::StoreVar(i) => named(*i, store_name),
        OpCode::StoreVarPop(i) | OpCode::SubEndStoreVarPop(i) => named(u32::from(*i), store_name),
        OpCode::IncrLocal(s, _) | OpCode::IncrLocalLocal(s, _) => {
            Some(incr_name(code, false, Some(*s as usize), true))
        }
        OpCode::IncrLocalStack(s) => Some(incr_name(code, false, Some(*s as usize), true)),
        OpCode::IncrLocalPop(s, _)
        | OpCode::SubEndIncrLocalStack(s)
        | OpCode::BeginCmdIncrLocalPop(_, s, _)
        | OpCode::ForNextIncrLocal(_, s, _, _) => {
            Some(incr_name(code, false, Some(u32::from(*s) as usize), true))
        }
        OpCode::IncrVar(i, _) | OpCode::IncrVarStack(i) => var_incr(*i),
        OpCode::IncrVarPop(i, _)
        | OpCode::SubEndIncrVarStack(i)
        | OpCode::BeginCmdIncrVarPop(_, i, _)
        | OpCode::ForNextIncrVar(_, i, _, _) => var_incr(u32::from(*i)),
        OpCode::LappendLocal(s) => Some(lappend_name(code, false, Some(*s as usize))),
        OpCode::LappendSlotSlot(_, s) => {
            Some(lappend_name(code, false, Some(u32::from(*s) as usize)))
        }
        OpCode::LappendVar(i) => named(*i, lappend_name),
        OpCode::LappendVarVar(_, i) => named(u32::from(*i), lappend_name),
        _ => None,
    }
}

/// 命令调用面的 INNER 形：动态 `{*}` 展开优先（invokeExpanded），其次
/// 字面命令词 + ensemble（invokeReplace）；否则 None → invokeStk1。
fn call_inner_hint(
    code: &ByteCode,
    word_srcs: &[rtcl_parser::SrcSpan],
    words: &[Value],
    msg: &str,
) -> Option<&'static str> {
    let source = &code.source;
    let expanded_dynamic = word_srcs.iter().any(|ws| {
        ws.slice(source)
            .strip_prefix("{*}")
            .is_some_and(|r| !(r.starts_with('{') && r.ends_with('}')))
    });
    if expanded_dynamic {
        return Some("invokeExpanded");
    }
    let cmd_name = words.first().map(|v| v.as_str()).unwrap_or("");
    let literal_word = |i: usize| {
        word_srcs
            .get(i)
            .is_some_and(|ws| src_word_is_literal(ws.slice(source)))
    };
    let literal_cmd = literal_word(0);
    if literal_cmd && super::eval::is_ensemble_name(cmd_name) {
        const FILE_SUBS: &[&str] = &[
            "separator",
            "system",
            "type",
            "atime",
            "mtime",
            "size",
            "stat",
            "lstat",
            "readlink",
            "mkdir",
            "link",
            "delete",
        ];
        if cmd_name == "file"
            && !msg.starts_with("wrong # args")
            && FILE_SUBS.contains(&words.get(1).map(|v| v.as_str()).unwrap_or(""))
        {
            return Some(super::eval::INNER_FILE_SUB);
        }
        return Some("invokeReplace");
    }
    if !literal_cmd {
        return None;
    }
    let word = |i: usize| words.get(i).map(|v| v.as_str()).unwrap_or("");
    match cmd_name {
        "regexp" => msg
            .starts_with("cannot compile regular expression pattern")
            .then_some(super::eval::INNER_RAW_WORDS),
        "unset" => {
            let quoted = msg.strip_prefix("can't unset \"")?.split('"').next()?;
            Some(unset_name(
                code,
                quoted.contains('(') && quoted.ends_with(')'),
            ))
        }
        "append" if msg.starts_with("can't set \"") && literal_word(1) => {
            let (arr, slot) = name_layout(code, word(1));
            Some(append_name(code, arr, slot))
        }
        "incr" if words.len() == 3 && literal_word(1) && !literal_word(2) => {
            let (arr, slot) = name_layout(code, word(1));
            Some(incr_name(code, arr, slot, false))
        }
        _ => None,
    }
}

/// 局部表里该名字的槽位（有则按 1/4 字节操作数选 loadScalar1/loadScalar）。
fn local_slot_of(code: &ByteCode, name: &str) -> Option<usize> {
    code.locals().iter().position(|l| l == name)
}

/// 标量读取失败的 opcode 名：locals 单元查槽位（>=256 → loadScalar），
/// 名键单元 loadStk。步骤 6b：catch 词法体单元（lexical_ctx，非
/// locals 编译的名键面）同取 locals 命名——tclsh 的 catch 体是
/// compiledLocals 语境的内联形状（d27 v12 钉形：oracle loadScalar）。
fn scalar_load_name(code: &ByteCode, name: &str) -> &'static str {
    if !(code.locals_mode || code.lexical_ctx) {
        return "loadStk";
    }
    if local_slot_of(code, name).is_some_and(|slot| slot >= 256) {
        "loadScalar4"
    } else {
        "loadScalar1"
    }
}

/// 数组元素整体读取失败的 opcode 名（locals 单元槽位 >255 → loadArray）。
fn array_load_name(code: &ByteCode, name: &str) -> &'static str {
    if local_slot_of(code, name.split('(').next().unwrap_or(name)).is_some_and(|slot| slot >= 256) {
        "loadArray4"
    } else {
        "loadArray1"
    }
}

fn slot_name(slot: u32, narrow: &'static str, wide: &'static str) -> &'static str {
    if slot < 256 {
        narrow
    } else {
        wide
    }
}

/// 变量读取失败的操作码名（vm 局部槽位 / 名键单元直接由 op 决定）。
fn word_op_inner_hint(code: &ByteCode, op: &OpCode, msg: &str) -> Option<&'static str> {
    if let Some(h) = write_op_inner_hint(code, op) {
        return Some(h);
    }
    let quoted = msg.strip_prefix("can't read \"")?.split('"').next()?;
    match op {
        OpCode::LoadLocal(slot) | OpCode::LappendLocal(slot) => {
            Some(slot_name(u32::from(*slot), "loadScalar1", "loadScalar4"))
        }
        OpCode::LoadArrayElem(slot) => {
            Some(slot_name(u32::from(*slot), "loadArray1", "loadArray4"))
        }
        OpCode::LappendVar(idx) => {
            let name = code.get_const(*idx).unwrap_or("");
            Some(scalar_load_name(code, name))
        }
        OpCode::LappendVarVar(src, _) => {
            let name = code.get_const(u32::from(*src)).unwrap_or("");
            Some(scalar_load_name(code, name))
        }
        OpCode::LoadVar(idx) => {
            let name = code.get_const(*idx).unwrap_or("");
            let locals = code.locals_mode || code.lexical_ctx;
            if name.contains("::") || !locals {
                Some("loadStk")
            } else if name.contains('(') && name.ends_with(')') && name == quoted {
                Some(array_load_name(code, name))
            } else {
                Some(scalar_load_name(code, name))
            }
        }
        _ => None,
    }
}

fn body_word_line(
    interp: &Interp,
    code: &ByteCode,
    site: &rtcl_parser::bytecode::CmdSite,
    base: Option<usize>,
) -> Option<usize> {
    site.word_srcs.last().map(|sp| {
        let start = (sp.start as usize).min(code.source.len());
        let open_line = 1 + code.source[..start].bytes().filter(|b| *b == b'\n').count();
        base.unwrap_or(interp.error_state.err_line())
            .saturating_sub(open_line - 1)
    })
}

fn log_body_harness(interp: &mut Interp, e: &Error, text: &str, line: usize) -> () {
    interp.err_harness_frame_words(e.message_text().as_str(), text, line, None, None)
}

/// Record a site's command text as the deferred top-level harness frame.
#[inline]
fn defer_site_top(interp: &mut Interp, code: &ByteCode, site_idx: usize, line: usize) {
    let site = &code.sites[site_idx];
    let top = (
        site.text.slice(&code.source).to_string(),
        line,
        Some(site.line as usize),
    );
    interp.error_state.set_pending_top(Some(top));
}

fn unwind_subs(interp: &mut Interp, code: &ByteCode, st: &mut VmState, e: &Error, flow: bool) {
    // expr 抑制臂出现过（本 unwind 内任一 Expr 区写了抑制 pending）
    // ——其后所有 Sub 越界提交跳过（tclsh 对替换源错误不落 expr 帧，
    // 其内层/外层替换帧一并抑制——E 钉形）。
    let mut suppressed = false;
    loop {
        let dyn_pat = match st.bodies.last().map(|e| e.region) {
            Some(Region::SwitchArmDyn(_, idx, _)) => st.dyn_pats.get(idx as usize).cloned(),
            _ => None,
        };
        let Some(region) = pop_region(interp, st) else {
            break;
        };
        let _ = &dyn_pat;
        let site_idx = region.site();
        let site = &code.sites[site_idx];
        let text = site.text.slice(&code.source);
        let line = st.entry_offset + site.line as usize;
        match region {
            Region::Sub(_) => {
                // 顶替纪律（e8/e9 链式载体）：弹出 Sub 区 = 用本区属主
                // 命令文本覆写 pending——在位的**单元边界帧**（内层单元
                // 词级 defer 留下的 `[[a]b]` 的 "[a]b"、`[list [a]b]` 的
                // "list [a]b"）先移入 err_pending_chain，由文件级退出逐
                // 帧兑现（`set x [[ [[a]b]c]d]` 五帧序）。early-commit
                //（在此落账）会穿透 catch/proc/while 边界——tclsh 的
                // catch 形三帧不含替换帧（P4/P6/P9 钉形），否决。
                // expr 抑制臂写的 pending（unit_frame=false）不属单元
                // 帧，按旧口径丢弃。pending 为空无帧可移。仅错误流
                //（flow=true——控制流完成不走 errorInfo，链不参与）。
                if !flow {
                    if suppressed {
                        interp.error_state.clear_pending_top();
                        interp.error_state.set_err_pending_unit_frame(false);
                    } else {
                        interp.err_pending_supersede();
                    }
                }
                // 行号随帧走（append 时才更新 err_line）。err_line =
                // 内层失败命令的**单元相对行**（X15 行基律 2026-12-07：
                // 内联括号内容行 = 单元绝对行——flip 后 err_line 已是
                // 体/单元相对真值，旧「属主行 + 括号相对内容行 - 1」折
                // 叠双计平移——we5/D 双钉形 = err_line 直取（两形皆 2）。
                interp.error_state.set_pending_top(Some((
                    text.to_string(),
                    line,
                    Some(interp.error_state.err_line().max(site.line as usize)),
                )));
                interp.error_state.set_err_pending_unit_frame(true);
                // A word/operand bracket error is a substitution-origin
                // error: an enclosing expr region must not append its own
                // `expr {...}` frame (tclsh suppresses it).
                interp.error_state.set_err_from_subst(true);
            }
            Region::Expr(_) => {
                // An expr region appends its `expr {...}` frame only for
                // the expr evaluator's own errors (no accumulated frames
                // yet).  An error that already logged a frame came from a
                // command substitution (or a nested expr), and tclsh
                // suppresses every enclosing expr frame in that case.
                let substitution_origin =
                    interp.error_state.info_is_some() || interp.error_state.take_err_from_subst();
                if flow || substitution_origin {
                    defer_site_top(interp, code, site_idx, line);
                    // expr 抑制帧：tclsh 对替换源错误不落 `expr {...}`
                    // 帧——本 unwind 内后续 Sub 区的越界提交全部跳过
                    // （e8/e9 与 expr 帧抑制的正交性；flag 同时标记
                    // pending 非单元边界帧）。
                    suppressed = true;
                    interp.error_state.set_err_pending_unit_frame(false);
                    if substitution_origin {
                        interp.error_state.set_err_from_subst(true);
                    }
                } else {
                    let msg = e.message_text();
                    interp.err_harness_frame_words(&msg, text, line, None, None);
                }
            }
            Region::Body(_) | Region::Next(_) | Region::Cond(_) => {
                if flow {
                    defer_site_top(interp, code, site_idx, line);
                } else if interp.in_file_script
                    && !st.bodies.iter().any(|e| {
                        matches!(
                            e.region,
                            Region::Body(_)
                                | Region::Next(_)
                                | Region::BodyFramed(_, _)
                                | Region::SwitchArm(_, _, _)
                                | Region::SwitchArmDyn(_, _, _)
                        )
                    })
                {
                    let first = site.word_srcs.first().map(|sp| sp.slice(&code.source));
                    let is_next = matches!(region, Region::Next(_));
                    let pending_line = interp.error_state.pending_top_line();
                    match first {
                        Some("for") if is_next => {
                            interp.err_exit_frame_raw("\"for\" loop-end command");
                            log_body_harness(interp, e, text, line);
                        }
                        Some(kind @ ("while" | "for")) if !(kind == "while" && is_next) => {
                            let n = body_word_line(interp, code, site, pending_line)
                                .unwrap_or_else(|| {
                                    pending_line.unwrap_or(interp.error_state.err_line())
                                });
                            if let Some(info) = interp.error_state.info_mut() {
                                let _ = write!(info, "\n    (\"{}\" body line {})", kind, n);
                            }
                            log_body_harness(interp, e, text, line);
                        }
                        Some("if") => log_body_harness(interp, e, text, line),
                        _ => {}
                    }
                }
            }
            Region::SwitchArm(_, pat_idx, line_base) => {
                if flow {
                    defer_site_top(interp, code, site_idx, line);
                } else {
                    let pat = code.get_const(pat_idx).unwrap_or("");
                    let n = interp
                        .error_state
                        .err_line()
                        .saturating_sub(st.entry_offset)
                        .saturating_sub(line_base as usize)
                        .max(1);
                    let tag = format!("\"{pat}\" arm");
                    interp.err_exit_frame_at(&tag, n);
                    log_body_harness(interp, e, text, line);
                }
            }
            Region::SwitchArmDyn(_, _, line_base) => {
                if flow {
                    defer_site_top(interp, code, site_idx, line);
                } else {
                    let pat = dyn_pat.unwrap_or_default();
                    let n = interp
                        .error_state
                        .err_line()
                        .saturating_sub(st.entry_offset)
                        .saturating_sub(line_base as usize)
                        .max(1);
                    let tag = format!("\"{pat}\" arm");
                    interp.err_exit_frame_at(&tag, n);
                    log_body_harness(interp, e, text, line);
                }
            }
            Region::BodyFramed(_, kind) => {
                if flow {
                    defer_site_top(interp, code, site_idx, line);
                } else {
                    // 体帧行基 = 词括号 defer 行（见上方 Body/Next 臂注）：
                    // foreach 体内词括号失败的 err_line 是内层括号单元的
                    // 括号相对行（fuzz f000246），defer 行（属主命令绝对
                    // 行）减体首行才是 tclsh 体相对行。文件/ eval / catch /
                    // namespace eval 的 nested unit 均按单元内坐标归一；
                    // framed 只出现在非 proc 语境（proc 内 foreach 不建体帧）。
                    let base = interp.error_state.pending_top_line();
                    if let Some(n) = body_word_line(interp, code, site, base) {
                        interp.error_state.set_err_line(n);
                    }
                    let tag = match kind {
                        1 => "\"lmap\" body",
                        2 => "\"dict for\" body",
                        _ => "\"foreach\" body",
                    };
                    interp.err_exit_frame(tag);
                    // The foreach command's own harness frame follows
                    // immediately (`invoked from within`) — tclsh logs it
                    // before the error escapes the foreach command.
                    log_body_harness(interp, e, text, line);
                }
            }
        }
    }
}

/// D-11: a control-flow completion that will become an error at the top
/// level (bare break/continue, deferred `return -code error/break/
/// continue`) defers its converting-command frame — tclsh logs the frame
/// of the command whose dispatch saw the completion (outermost deferral
/// wins, same discipline as word-subst frames; catch/try consumption
/// clears the pending slot).  Open Sub regions keep overwriting via
/// `unwind_subs` with the substitution owner's command text.
fn defer_flow_frame(interp: &mut Interp, code: &ByteCode, st: &mut VmState, e: &Error) {
    let flow = e.is_break()
        || e.is_continue()
        || (e.is_return()
            && (e.deferred_ret_level() >= 2
                || e.deferred_ret_level() == 0
                || e.deferred_code() != 0));
    if !flow {
        return;
    }
    if st.cur_site != usize::MAX {
        let line = st.entry_offset + code.sites[st.cur_site].line as usize;
        defer_site_top(interp, code, st.cur_site, line);
    }
    unwind_subs(interp, code, st, e, true);
}

/// Process-level JIT hook for proc bodies (M2 seam).
///
/// [`Interp::call_proc`]'s Site A consults this after its own gates
/// (`!fallback`, epoch match, `bytecode_applicable`) pass: `Some(r)`
/// replaces the `exec_bytecode` result (ret decoding, `(procedure …)`
/// frames and break→error conversion all stay in call_proc); `None`
/// keeps the bytecode executor.  A fn pointer — no closure state, the
/// engine registers once at process start (`set_proc_body_executor`).
pub type ProcBodyExecutor = fn(&mut Interp, &Rc<ByteCode>) -> Option<crate::error::Result<Value>>;

static PROC_BODY_EXECUTOR: std::sync::OnceLock<Option<ProcBodyExecutor>> =
    std::sync::OnceLock::new();

/// Register the proc-body JIT hook (Wasm targets only — wasm32/wasm64).
/// Native builds always execute via the interpreter (failsafe branch) and
/// ignore hook registration with zero runtime overhead.
pub fn set_proc_body_executor(executor: Option<ProcBodyExecutor>) {
    if cfg!(target_family = "wasm") {
        let _ = PROC_BODY_EXECUTOR.set(executor);
    }
}

/// Interpreter-teardown hook (optional JIT seam): called from
/// `impl Drop for Interp` with the interpreter pointer, so an engine can
/// drop thread-local pools/modules keyed by that interpreter.  A fn
/// pointer (no closure state), registered once like the executor hook.
pub type InterpTeardownHook = fn(*mut Interp);

static INTERP_TEARDOWN_HOOKS: std::sync::OnceLock<std::sync::Mutex<Vec<InterpTeardownHook>>> =
    std::sync::OnceLock::new();

/// Register an interpreter-teardown hook.  Hooks accumulate (JIT pools,
/// the native Tk runtime, host extensions); every hook runs on Drop.
pub fn add_interp_teardown_hook(hook: InterpTeardownHook) {
    let hooks = INTERP_TEARDOWN_HOOKS.get_or_init(|| std::sync::Mutex::new(Vec::new()));
    drop(hooks.lock().map(|mut hooks| hooks.push(hook)));
}

/// Backward-compatible registration: `Some` adds a hook, `None` is a no-op.
pub fn set_interp_teardown_hook(hook: Option<InterpTeardownHook>) -> () {
    hook.into_iter().for_each(add_interp_teardown_hook)
}

/// 原生扩展装载钩子（`load` 命令的真实 dlopen 后端接缝）。
///
/// rtcl-vm 本身不依赖任何 C ABI 宿主；嵌入方（`rtcl-capi`）在进程初始化
/// 时注册真实的装载器。返回 `Ok(Value)` = 已处理（成功装载），
/// `Err` = 装载失败；未注册时 `load` 走既有 tclsh 错误形 stub。
pub type ExtensionLoader =
    fn(&mut Interp, path: &str, prefix: Option<&str>) -> crate::error::Result<Value>;

/// 卸载钩子：`Ok(true)` = 已卸载，`Ok(false)` = 该库未由本装载器装载。
pub type ExtensionUnloader =
    fn(&mut Interp, path: &str, prefix: &str) -> crate::error::Result<bool>;

static EXTENSION_LOADER: std::sync::OnceLock<Option<ExtensionLoader>> = std::sync::OnceLock::new();
static EXTENSION_UNLOADER: std::sync::OnceLock<Option<ExtensionUnloader>> =
    std::sync::OnceLock::new();

/// 注册真实扩展装载器（进程级一次；`rtcl-capi` 嵌入时使用）。
pub fn set_extension_loader(loader: Option<ExtensionLoader>) {
    let _ = EXTENSION_LOADER.set(loader);
}

/// 注册真实扩展卸载器。
pub fn set_extension_unloader(unloader: Option<ExtensionUnloader>) {
    let _ = EXTENSION_UNLOADER.set(unloader);
}

/// 当前进程注册的扩展装载器。
pub fn extension_loader() -> Option<ExtensionLoader> {
    EXTENSION_LOADER.get().copied().flatten()
}

/// 当前进程注册的扩展卸载器。
pub fn extension_unloader() -> Option<ExtensionUnloader> {
    EXTENSION_UNLOADER.get().copied().flatten()
}

pub fn run_interp_teardown_hook(interp: *mut Interp) {
    drop(INTERP_TEARDOWN_HOOKS.get().map(|hooks| {
        hooks
            .lock()
            .map(|hooks| hooks.iter().for_each(|f| f(interp)))
    }));
}

/// Retired-compiled-unit hook: called when a proc's `ByteCode` is dropped
/// by the interpreter (redefinition/deletion/local-proc pop), so an
/// external engine can evict module/pool entries keyed by that pointer
/// instead of retaining them until its cache cap.
pub type ByteCodeRetireHook = fn(*const ByteCode);

static BYTECODE_RETIRE_HOOK: std::sync::OnceLock<Option<ByteCodeRetireHook>> =
    std::sync::OnceLock::new();

pub fn set_bytecode_retire_hook(hook: Option<ByteCodeRetireHook>) -> () {
    BYTECODE_RETIRE_HOOK.set(hook).ok().unwrap_or(())
}

pub fn run_bytecode_retire_hook(code: *const ByteCode) -> () {
    BYTECODE_RETIRE_HOOK
        .get()
        .and_then(|h| *h)
        .map(|f| f(code))
        .unwrap_or(())
}

/// M4「定义即编译」seam（Chez/Racket CS 模式）：named proc 定义点
/// （`cmd_proc`，bytecode 编译之后）调用，JIT 引擎（若注册）就地发射
/// 并缓存 wasm 模块——首调用免编译延迟；编译拒绝的体落负缓存，调用
/// 面不再每调用重试 emit。单线程同步执行（rtcl 语义）；定义线程 =
/// 执行线程。运行门与 Site A 调用门同构（fallback/epoch/
/// bytecode_applicable）——只有后续调用可能真正执行的体才值得预编译，
/// 门失败的体静默跳过（解释器兜底，零风险面）。
pub type ProcPrecompileHook = fn(&mut Interp, &Rc<ByteCode>);

static PROC_PRECOMPILE_HOOK: std::sync::OnceLock<Option<ProcPrecompileHook>> =
    std::sync::OnceLock::new();

/// Register the definition-point precompile hook (Wasm targets only —
/// wasm32/wasm64). Native builds always interpret and treat this as a no-op.
pub fn set_proc_precompile_hook(hook: Option<ProcPrecompileHook>) {
    if cfg!(target_family = "wasm") {
        let _ = PROC_PRECOMPILE_HOOK.set(hook);
    }
}

/// JIT 定义点钩子在席？（wasm 面——native 恒否。）进程级编译快照
/// （boot_snapshot）以它为整层旁路门：共享单元的 `serial`/`jit_skip`
/// 位是单元身份态，JIT 在席时预置层不做跨 Interp 共享。
pub fn proc_precompile_hook_registered() -> bool {
    cfg!(target_family = "wasm") && matches!(PROC_PRECOMPILE_HOOK.get(), Some(Some(_)))
}

// perf-lint:expect(PERF009, reason = "forwards ByteCode Rc identity to JIT precompile hook")
pub fn run_proc_precompile_hook(interp: &mut Interp, code: &Rc<ByteCode>) {
    if !cfg!(target_family = "wasm") {
        let _ = (interp, code);
        return;
    }
    if code.epoch != interp.tier1_epoch
        || !bytecode_applicable(interp)
        // F4 诊断模式：JIT 关（诊断面 = 纯字节码 VM）。
        || diagnostic_mode()
        // 预置层（stdlib/ui.tcl）排除：每进程重放的同批定义，预发射是
        // 纯启动税（见 in_rt_prelude 字段注）。字段在 Interp 构造器与
        // 两个加载器之外无写点。
        || interp.in_rt_prelude
    {
        return;
    }
    if let Some(Some(f)) = PROC_PRECOMPILE_HOOK.get() {
        f(interp, code);
    }
}

/// Site A hook probe: returns the JIT executor's result when one is
/// installed on a Wasm target (wasm32/wasm64) and it accepts this body;
/// always `None` on native builds (native is the failsafe interpreter branch).
#[inline]
pub fn proc_body_executor(
    interp: &mut Interp,
    code: &Rc<ByteCode>,
) -> Option<crate::error::Result<Value>> {
    if !cfg!(target_family = "wasm") {
        let _ = (interp, code);
        return None;
    }
    // F4 诊断模式：JIT 关（诊断面 = 纯字节码 VM）。
    if diagnostic_mode() {
        return None;
    }
    let f = (*PROC_BODY_EXECUTOR.get().unwrap_or(&None))?;
    f(interp, code)
}

/// Execute a proc body's compiled bytecode on `interp`.
///
/// Callers gate on [`bytecode_applicable`] and `!code.fallback`; errors
/// return identically shaped [`Error`]s to the tree-walk so `call_proc`'s
/// boundary handling (`(procedure …)` frames, return decoding, break →
/// error conversion) needs no changes.
/// One frozen bytecode level of a suspended coroutine: the unit plus its
/// executor state (pc mid-loop, operand stack, loop/foreach frames).
/// Opaque outside this module; the coroutine machinery moves these
/// between the suspend chain and the coroutine record.
pub struct SuspendedState {
    inner: Box<VmState>,
}

impl SuspendedState {
    /// mem_epoch park 守卫（census R5/§4.1 族 5）：协程挂起冻结的执行
    /// 状态（操作数栈 + scratch）寿命任意长——批量判别提升（幂等；
    /// consts = 池驻 Rc，恒堆不触）。
    pub fn promote_region_values(&mut self) {
        for v in self
            .inner
            .stack
            .iter_mut()
            .chain(self.inner.scratch.iter_mut())
        {
            v.promote_if_region();
        }
    }

    /// Route the resume feed into the loop resume (the innermost level's
    /// completion value the loop command consumes on re-entry).
    pub fn set_resume_feed(&mut self, v: crate::value::Value) {
        if let Some(rr) = self.inner.rust_resume.as_mut() {
            rr.feed = v;
        }
    }
    /// Push the resumed value onto the frozen operand stack — it becomes
    /// the suspended command's return value (yield's resume result).
    pub fn stack_push(&mut self, v: crate::value::Value) {
        self.inner.stack.push(v);
    }
    fn take(self) -> Box<VmState> {
        self.inner
    }
    /// Whether this frozen level owns the CallFrame above its base (a
    /// proc body level): the resume replay pops the level's frame on
    /// completion only when this is true.
    pub fn owns_frame(&self) -> bool {
        self.inner.owns_frame
    }
    /// Whether this level froze at a dispatched-Rust-loop op (pc points
    /// AT the op; the replay re-runs it): the resume feed is routed into
    /// the loop resume, not the operand stack.
    pub fn is_rust_resume(&self) -> bool {
        self.inner.rust_resume.is_some()
    }
}

/// Run `code`, adopting a previously frozen state instead of a pooled
/// fresh one (coroutine resume).  On [`Error::Suspend`] the state freezes
/// into [`Interp::coro_chain`] instead of returning to the pool.
pub fn exec_bytecode(interp: &mut Interp, code: &Rc<ByteCode>) -> Result<Value> {
    crate::interp::dbgtrace::event("unit", "");
    exec_bytecode_with(interp, code, None, None, None, 0)
}

pub fn exec_bytecode_adopt(
    interp: &mut Interp,
    code: &Rc<ByteCode>,
    state: SuspendedState,
) -> Result<Value> {
    exec_bytecode_with(interp, code, Some(state.take()), None, None, 0)
}

/// Execute the coroutine's synthetic ENTRY unit: the invocation values
/// are seeded onto the (otherwise empty) operand stack verbatim — value
/// identity preserved — and the unit's `DynCall` dispatches them.  A
/// mid-command suspend freezes THIS unit (frameless level: the entry
/// command may itself be a `yield` — coroutine-1.5/1.6).
pub fn exec_bytecode_seeded(
    interp: &mut Interp,
    code: &Rc<ByteCode>,
    words: &[Value],
) -> Result<Value> {
    exec_bytecode_with(interp, code, None, Some(words), None, 0)
}

/// 预求值词列表（`eval`/`uplevel` canonical-list 快径）经合成
/// ByteCodeUnit 执行：一个 `DynCall { argc = words.len() }` 单元，
/// 词列表作为种子栈值——同一 VM/分派/错误帧链，无旁路直派。
pub fn exec_value_words(interp: &mut Interp, words: &[Value]) -> Result<Value> {
    if words.is_empty() {
        return Ok(Value::empty());
    }
    let mut bc = ByteCode::new();
    bc.kind = rtcl_ir::UnitKind::Script;
    bc.source = Rc::from("");
    bc.sites.push(rtcl_ir::CmdSite {
        text: rtcl_ir::SrcSpan { start: 0, end: 0 },
        line: 1,
        line_rel: 1,
        line_delta: 0,
        word_srcs: Rc::from(Vec::<rtcl_ir::SrcSpan>::new()),
        count_cmd: true,
    });
    bc.emit(
        OpCode::DynCall {
            argc: words.len() as u32,
        },
        1,
    );
    exec_bytecode_seeded(interp, &Rc::new(bc), words)
}

pub fn exec_bytecode_at(
    interp: &mut Interp,
    code: &Rc<ByteCode>,
    addr: super::page_table::CodeAddr,
) -> Result<Value> {
    let start_pc = interp.pages.bytecode_entry(addr).map_or(0, |(_, pc)| pc);
    exec_bytecode_with(interp, code, None, None, Some(addr), start_pc)
}

fn exec_bytecode_with(
    interp: &mut Interp,
    code: &Rc<ByteCode>,
    adopt: Option<Box<VmState>>,
    seed: Option<&[Value]>,
    page_addr: Option<super::page_table::CodeAddr>,
    start_pc: u32,
) -> Result<Value> {
    // A compiled unit's DynCall'd foreach runs DISPATCHED (tclsh's
    // INST_CALL fallback): clear the lexical flag for the unit's
    // duration, restoring the enclosing unit's context afterwards.
    let saved_lexical = interp.lexical_body;
    interp.lexical_body = false;
    // Proc-context signal (tclsh's compiledLocals): a locals-mode unit
    // is where the compiler inlines braced catch bodies, so DynCall'd
    // commands inside it must see the proc context.  Non-locals units
    // (eval'd texts) clear it — their contents are fresh non-proc
    // contexts exactly like a tree-walked eval.  步骤 6b：catch 词法
    // 体单元（lexical_ctx）例外——内容是 proc 语境的编译体（名键变
    // 量解活帧），in_locals_unit 继承真值。
    let saved_inl = interp.in_locals_unit;
    let saved_body_depth = interp.file_body_depth;
    // 顶层 slot 单元：非 proc 语境（catch 内联/信号语义与 proc 区分
    // ——tclsh 顶层 catch 保持分派形状）。
    interp.in_locals_unit = code.lexical_ctx || (code.locals_mode && !code.toplevel_slots);
    // C 面信号：循环族分派 reader 的 same_unit 门（frameless 形）。
    let saved_lctx = interp.lexical_ctx_unit;
    interp.lexical_ctx_unit = code.lexical_ctx;
    // The unit is one "current script": command-substitution errors inside
    // it defer their enclosing-command frame via err_pending_top, and the
    // site lines are absolute already (entry_offset + site.line).
    let entry_offset = interp.line_offset;
    let keep_prov = interp.next_unit_transparent_prov;
    interp.next_unit_transparent_prov = false;
    let (
        saved_source,
        saved_cl_locs,
        saved_text,
        saved_line,
        saved_line_abs,
        saved_base_pos,
        saved_base_line,
        saved_srcs,
    ) = if keep_prov {
        (
            Rc::clone(&interp.cur_source),
            interp.cur_cl_locs.clone(),
            interp.cur_cmd_text,
            interp.cur_cmd_line,
            interp.cur_cmd_line_abs,
            interp.cur_cmd_base_pos,
            interp.cur_cmd_base_line,
            interp.cur_cmd_word_srcs,
        )
    } else {
        (
            std::mem::replace(&mut interp.cur_source, Rc::clone(&code.source)),
            std::mem::replace(&mut interp.cur_cl_locs, code.cl_locs.clone()),
            std::mem::replace(
                &mut interp.cur_cmd_text,
                rtcl_parser::SrcSpan { start: 0, end: 0 },
            ),
            std::mem::replace(&mut interp.cur_cmd_line, 0),
            std::mem::replace(&mut interp.cur_cmd_line_abs, 0),
            std::mem::replace(&mut interp.cur_cmd_base_pos, 0),
            std::mem::replace(&mut interp.cur_cmd_base_line, 0),
            std::mem::replace(
                &mut interp.cur_cmd_word_srcs,
                super::util::WordSrcs::empty(),
            ),
        )
    };
    // The unit "acts at" this offset: nested evals (EvalScript →
    // `Interp::eval`) must see the same base the tree-walk would have
    // left installed (e.g. a `while` body rebased by cmd_while).
    if !keep_prov {
        interp.line_offset = entry_offset;
    }

    // 顶层 slot 单元（C2'）：ts 建立（守卫集 = 全语义分岔条件；任一
    // 命中 → 槽 op 走 fallback 名路径 = C1 行为，正确不加速）。作用域
    // = 本单元：嵌套执行前 take 悬挂，退出恢复。悬挂前 flush——嵌套
    // 单元直写全局，其变更必须叠加在 pending 值之上（e.tcl 实证：缺
    // flush 时 restore 的 stale 槽副本会在下一边界反向覆盖嵌套写入）。
    if interp.top_slots.is_some() {
        interp.top_flush();
    }
    let ts_saved = interp.top_slots.take();
    let top_active = code.toplevel_slots
            && interp.frames.is_empty()
            && interp.current_ns_name_str() == "::"
            && interp.interactive_link.is_none()
            && interp.debug.n_trace_hosts == 0
            // F2：exec trace 在席时槽 op 绕过分派（漏 enterstep/enter）——
            // 降级名路径，与变量 trace 宿主同一守卫面。
            && interp.debug.exec_traces.is_empty()
            // C1：eval 级链接（根表条目 Var.link）在席 → 槽装配降级名路径。
            && interp.var_arena.root().link_count() == 0;
    if top_active {
        // 帧重优化批：ts 装配（aliased 探测 + names/values 两个 Vec）离
        // 驻留链（[`top_slots_setup`]）——顶层 slot 单元一次性装配，proc
        // 递归链每层不再为它保留活集位。
        top_slots_setup(interp, code);
    }

    // The executor state comes from the interp's pool: a proc call pays no
    // fresh allocations for the stack/loops/bodies/scratch Vecs (the pool
    // keeps their capacity).  Depth is naturally bounded by recursion —
    // a live VmState is never in the pool, so pooling cannot alias.
    let mut frozen: Option<Box<VmState>> = None;
    let r = {
        let mut st = match adopt {
            Some(mut s) => {
                s.guard_ok = false;
                s.pending_site = usize::MAX;
                // owns_frame is carried from the previous freeze of this
                // level — a replayed proc-body level re-freezes as a
                // proc-body level (coro resume replay).
                // Rust-loop resume re-arms before exec: the loop command
                // at the re-run dispatch op takes it at entry.
                if let Some(rr) = s.rust_resume.take() {
                    interp.coro.rust_resume = Some(rr);
                }
                s
            }
            None => {
                let mut st = interp.vm_pool.take(entry_offset, start_pc as usize);
                // The frame-ownership signal is armed by `call_proc`
                // right before it executes a body unit; every other
                // entry (eval/cond/body units) leaves it false.  Take
                // (not peek) so a signal never leaks into a later unit.
                st.owns_frame = std::mem::take(&mut interp.coro.unit_frame_pending);
                // Synthetic entry unit: the invocation values seed the
                // operand stack (the unit's lone DynCall dispatches them).
                if let Some(words) = seed {
                    st.stack.extend(words.iter().cloned());
                }
                st
            }
        };
        // Same-unit fast path: the state remembers which unit's literal
        // slice + call-site table it holds (recursion re-borrows its own
        // state).  A different unit (or a fresh state) falls to the pool
        // probe — which also lazily heals eviction (see below).
        let same = st.consts_code.as_ref().is_some_and(|c| Rc::ptr_eq(c, code));
        if !same {
            // The literal pool is capped and cleared on overflow: a unit
            // whose entry was evicted used to stay evicted forever —
            // every PushConst re-materialised its literals and every
            // dispatch took the full resolution chain (the dloop
            // profile: ~35% dispatch layer).  The caller always holds
            // the `Rc`, so a miss re-inserts lazily.
            // 帧重优化批：池取装配（consts/cmd_sites Rc 活集）拆出驻留
            // 链（[`refresh_unit_consts`]）——递归每层的池取 miss 同样
            // 不再把装配活集压进执行器热帧。
            refresh_unit_consts(interp, code, page_addr, &mut st);
        }
        let r = exec_inner(interp, code, &mut st);
        if matches!(&r, Err(e) if e.is_suspend()) {
            // Freeze this level; the tail restores below still run, and
            // the state joins the suspend chain AFTER them (the coroutine
            // collector moves it into the record).
            if let Some(rr) = interp.coro.rust_resume.take() {
                // A dispatched Rust loop command (while/for/foreach/lmap)
                // armed its resume: point the frozen pc back AT the
                // dispatch op (the resume re-runs it — the loop command
                // continues from its saved position) and hand the args
                // back to the operand stack (the op re-drains them).
                st.pc = st.pc.saturating_sub(1);
                st.rust_resume = Some(rr);
                st.stack.extend(st.scratch.drain(..));
            }
            frozen = Some(st);
        } else {
            // 非挂起出口：任何在飞 Rust 循环续体必已失效（挂起会被
            // 本层的 Err(Suspend) 出口携带）——弃置，防泄漏到无关冻结。
            interp.coro.rust_resume = None;
            interp.vm_pool.give(st);
        }
        r
    };
    if let Some(state) = frozen {
        interp
            .coro
            .coro_chain
            .push((Rc::clone(code), SuspendedState { inner: state }));
    }
    if top_active {
        // 单元退出 flush：槽写落全局（Ok/Err 双路——错误前写入持久，
        // REPL/下一条 eval 必须看见）。
        interp.top_flush();
    }
    interp.top_slots = ts_saved;
    // 恢复悬挂的 ts 后 invalidate：嵌套单元直写全局（绕过 ts）——恢复
    // 的槽副本已 stale，全槽回落全局拉新。此处**不可 flush**（stale
    // 副本反向覆盖嵌套写入——e.tcl 的 lappend 丢失实证）。
    if interp.top_slots.is_some() {
        interp.top_invalidate();
    }

    interp.cur_source = saved_source;
    interp.cur_cl_locs = saved_cl_locs;
    interp.cur_cmd_text = saved_text;
    interp.cur_cmd_line = saved_line;
    interp.cur_cmd_line_abs = saved_line_abs;
    interp.cur_cmd_base_pos = saved_base_pos;
    interp.cur_cmd_base_line = saved_base_line;
    interp.cur_cmd_word_srcs = saved_srcs;
    interp.line_offset = entry_offset;
    interp.lexical_body = saved_lexical;
    interp.in_locals_unit = saved_inl;
    interp.lexical_ctx_unit = saved_lctx;
    debug_assert_eq!(
        interp.file_body_depth, saved_body_depth,
        "file-context body frame leaked across the unit"
    );
    r
}

/// 帧重优化批（task/frame）：以下两个执行器装配助手从
/// [`exec_bytecode_with`] 的热帧拆出（`#[inline(never)]` 驻留链外）——
/// 装配活集（aliased/names/values 三个 Vec、consts/cmd_sites 的 Rc 对）
/// 不再压进深递归每层的执行器帧；热路径指令面不变（同一代码体，一次
/// 出口调用）。

/// 顶层 slot 单元（C2'）的 ts 装配：守卫集 = 全语义分岔条件（原
/// exec_bytecode_with 内联块逐字保持）。返回是否在席（原 top_active）。
#[inline(never)]
fn top_slots_setup(interp: &mut Interp, code: &ByteCode) {
    let n = code.locals().len();
    // aliased 初值 = 已是全局数组的名字（与 top_invalidate 同一规则
    // ——槽 op 对数组名一律回落名路径，is-array 错误归属全链）。
    // D1 步骤 1：数组位读经 arena（global_any_array/global_is_array
    // ——守卫语义与旧 is_empty 全等）。
    let aliased: Vec<bool> = if interp.global_any_array() {
        code.locals()
            .iter()
            .map(|nm| interp.global_is_array(nm.as_str()))
            .collect()
    } else {
        vec![false; n]
    };
    interp.top_slots = Some(crate::interp::TopSlots {
        names: code.locals().to_vec(),
        values: vec![crate::value::Value::unset(); n],
        aliased,
    });
    interp.top_slots_refresh_const_aliases();
}

/// 池取 miss 的字面量池/站点表装配（原 exec_bytecode_with 内联块逐字
/// 保持）：字面量池封顶溢出即整族清空，miss 惰性回插——调用方恒持
/// `Rc`，回插后必命中。
#[inline(never)]
// perf-lint:expect(PERF009, reason = "const_pool lookup by Rc::as_ptr and pins Rc::clone into VmState")
fn refresh_unit_consts(
    interp: &mut Interp,
    code: &Rc<ByteCode>,
    page_addr: Option<super::page_table::CodeAddr>,
    st: &mut VmState,
) {
    let parts = match page_addr {
        Some(addr) => interp.const_pool_get_at(addr).or_else(|| {
            interp.const_pool_insert_at(addr, code);
            interp.const_pool_get_at(addr)
        }),
        None => interp.const_pool_get(code).or_else(|| {
            interp.const_pool_insert(code);
            interp.const_pool_get(code)
        }),
    };
    st.consts = parts.as_ref().map(|p| Rc::clone(&p.0));
    st.cmd_sites = parts.map(|p| p.1);
    st.consts_code = Some(Rc::clone(code));
}

/// BeginCmd 系 op（含全部 PR#2 融合形态）的 site 下标——命令边界。
/// D2 第一步：成员判定与 site 提取改读 [`rtcl_ir::opspec::OPS`] 行
/// （`site_open` = 字段 0 是 Site32 操作数），不再各持一份 match。
fn begin_cmd_site(op: &OpCode) -> Option<u32> {
    let (idx, fields) = rtcl_ir::opspec::decompose(op);
    rtcl_ir::opspec::OPS[idx as usize]
        .site_open
        .then(|| fields[0] as u32)
}

/// ④ 重分派目标：site 的源起点对应**顶层**命令（span 起点相等——内联
/// 括号/体内子命令的起点落在顶层 span 内部，不等于任何顶层起点）→
/// (该单元的 ScriptUnit, 命令下标)。单元优先取 parse_cache（内容等值
/// 命中；proc 体首次走此路径时现解析并回填）。
fn redispatch_target(
    interp: &mut Interp,
    code: &ByteCode,
    site: u32,
) -> Option<(Rc<rtcl_parser::ScriptUnit>, usize)> {
    let span = code.sites.get(site as usize)?.text;
    // parse_cache 以 Rc<str> 为键（str Borrow）——按内容等值命中；proc 体
    // 首次走此路径时现解析并回填（key 共享 code.source 分配）。
    let unit = match interp.cc.parse_cache.get(&*code.source) {
        Some(u) => Rc::clone(u),
        None => {
            let u = Rc::new(
                rtcl_parser::ScriptUnit::parse_with_options(&code.source, interp.parse_options())
                    .ok()?,
            );
            interp
                .cc
                .parse_cache
                .insert(Rc::clone(&code.source), Rc::clone(&u));
            u
        }
    };
    let idx = unit
        .commands
        .iter()
        .position(|c| c.text.start == span.start)?;
    Some((unit, idx))
}

/// 顶层 slot 边界分类（C2'）：
/// - Pure(0)：栈/算术/比较/跳转/标记/槽变量及其全部融合形态——零全局
///   触达，ts 缓存不失效。回落链（unset/非整/非 list rep → 名路径或
///   分派）各自持 ts 臂或前置 flush（op_store_local/op_incr_local/
///   lappend 两臂），热路径零边界开销。
/// - FlushOnly(1)：名键读——flush 后全局完整，直通咽喉
///   （read_var_scalar_top）与 get_var ts 臂读到最新；读不写 → 无需
///   失效。
/// - FlushInvalidate(2)：可执行 Tcl 代码/按名写任意变量（分派、unset、
///   名写、数组化）——flush + 全槽失效（失效先于 op：名路径全部落
///   全局，嵌套树走查/分派体一致；槽读回落全局拉新）。
/// D2 第一步：分类改读 [`rtcl_ir::opspec::OPS`] 行（`top` 字段）——
/// 每 op 的类别是码表元数据，此处的穷举 match（新增变体在此编译
/// 失败的旧约束）由 opspec 普查测试（census 覆盖每行）承接。
fn top_op_class(op: &OpCode) -> u8 {
    use rtcl_ir::opspec::OpClass;
    match rtcl_ir::opspec::spec_of(op).top {
        OpClass::Pure => 0,
        OpClass::FlushOnly => 1,
        OpClass::FlushInvalidate => 2,
    }
}

macro_rules! hot_lane {
    ($op:expr; $($pat:pat => $body:expr),* $(,)?) => {
        match $op {
            // 每个臂包成一次调用 closure：臂内的 `?`/`return Err` 只能
            // 退出臂本身并交回外层统一错误漏斗（catch/frame/INNER/
            // errorInfo），不得直接 return 跳出 exec_inner 绕过记账。
            $($pat => (|| -> Result<()> { $body })(),)*
        }
    };
}

#[inline]
fn op_dup(st: &mut VmState) -> Result<()> {
    push_ok(st, st.top_val())
}

fn op_neg_stack(st: &mut VmState) -> Result<()> {
    crate::types::expr_ops::op_neg(&st.pop_val()).map(|v| st.stack.push(v))
}

fn op_pos_stack(st: &mut VmState) -> Result<()> {
    crate::types::expr_ops::op_pos(&st.pop_val()).map(|v| st.stack.push(v))
}

fn push_binop(st: &mut VmState, op: fn(&Value, &Value) -> Value) -> Result<()> {
    let (a, b) = pop_pair(st);
    push_ok(st, op(&a, &b))
}

fn op_in_ni(interp: &mut Interp, st: &mut VmState, want_in: bool) -> Result<()> {
    let (left, right) = pop_pair(st);
    let elems = crate::interp::commands::list::strict_list(interp, &right)?;
    let found = elems.iter().any(|v| v.as_str() == left.as_str());
    push_ok(st, Value::from_bool(want_in == found))
}

#[cfg(feature = "regexp")]
fn expr_regexp_match(
    interp: &mut Interp,
    pattern: &str,
    text: &str,
    nocase: bool,
    strict: bool,
) -> Result<bool> {
    match crate::interp::commands::regexp_cmds::compile_engine_cached(
        interp, pattern, nocase, false, false, false,
    ) {
        Ok(engine) => Ok(engine.is_match(text)),
        Err(msg) if strict => Err(Error::Msg(msg)),
        Err(_) => Ok(false),
    }
}

#[cfg(not(feature = "regexp"))]
fn expr_regexp_match(
    _interp: &mut Interp,
    _pattern: &str,
    _text: &str,
    _nocase: bool,
    strict: bool,
) -> Result<bool> {
    if strict {
        return Err(Error::Msg(
            "switch -regexp requires 'regexp' feature".to_string(),
        ));
    }
    Err(Error::runtime(
        "=~ operator requires 'regexp' feature",
        crate::error::ErrorCode::InvalidOp,
    ))
}

fn op_expr_match(interp: &mut Interp, st: &mut VmState, kind: u8) -> Result<()> {
    let (left, right) = pop_pair(st);
    let l = left.as_str();
    let r = right.as_str();
    let matched = match kind {
        0 => crate::interp::util::glob_match(r, l),
        1 => expr_regexp_match(interp, r, l, false, false)?,
        2 => l.to_ascii_lowercase() == r.to_ascii_lowercase(),
        3 => {
            let (ll, rr) = (l.to_ascii_lowercase(), r.to_ascii_lowercase());
            crate::interp::util::glob_match(&rr, &ll)
        }
        4 => expr_regexp_match(interp, r, l, false, true)?,
        5 => expr_regexp_match(interp, r, l, true, true)?,
        6 => {
            let a = crate::interp::commands::control::switch_int_value(interp, l)?;
            let b = crate::interp::commands::control::switch_int_value(interp, r)?;
            a == b
        }
        _ => false,
    };
    push_ok(st, Value::from_bool(matched))
}

/// `switch -regexp -matchvar/-indexvar` arm match in VM: `kind` bits are
/// bit0 = -nocase, bit1 = write matchvar, bit2 = write indexvar.  Stack is
/// `[text, pattern]` → bool; on a hit the capture lists are stored with the
/// same order/errors as the runtime switch arm.
fn op_expr_match_vars(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    kind: u8,
    matchvar: u16,
    indexvar: u16,
) -> Result<()> {
    #[cfg(feature = "regexp")]
    {
        let (left, right) = pop_pair(st);
        let l = left.as_str();
        let r = right.as_str();
        let nocase = kind & 1 != 0;
        let engine = crate::interp::commands::regexp_cmds::compile_engine_cached(
            interp, r, nocase, false, false, false,
        )
        .map_err(Error::Msg)?;
        let matched = engine.is_match(l);
        if matched {
            let mv = (kind & 2 != 0).then(|| {
                code.get_const(u32::from(matchvar))
                    .unwrap_or("")
                    .to_string()
            });
            let iv = (kind & 4 != 0).then(|| {
                code.get_const(u32::from(indexvar))
                    .unwrap_or("")
                    .to_string()
            });
            crate::interp::commands::control::set_regexp_match_vars(interp, &mv, &iv, &engine, l)?;
        }
        push_ok(st, Value::from_bool(matched))
    }
    #[cfg(not(feature = "regexp"))]
    {
        let _ = (interp, code, st, kind, matchvar, indexvar);
        Err(Error::Msg(
            "switch -regexp requires 'regexp' feature".to_string(),
        ))
    }
}

fn op_str_rel(st: &mut VmState, cc: u8) -> Result<()> {
    let (a, b) = pop_pair(st);
    let (l, r) = (a.as_str(), b.as_str());
    let res = match cc {
        0 => l < r,
        1 => l > r,
        2 => l <= r,
        3 => l >= r,
        4 => l == r,
        _ => l != r,
    };
    push_ok(st, Value::from_bool(res))
}

fn op_expr_func(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    func: u16,
    argc: u16,
) -> Result<()> {
    let argc = argc as usize;
    if argc > st.stack.len() {
        return Err(Error::runtime(
            "stack underflow",
            crate::error::ErrorCode::Generic,
        ));
    }
    let base = st.stack.len() - argc;
    let args: Vec<Value> = st.stack.drain(base..).collect();
    let name = code.get_const(u32::from(func)).unwrap_or("");
    let rand_seed = interp as *const Interp as usize;
    let v = crate::types::expr_funcs::call_math_func(name, args, rand_seed)?;
    push_ok(st, v)
}

fn op_loop_cond(st: &mut VmState, start: u32, end: u32) -> Result<()> {
    if let Some(l) = st.loops.last_mut() {
        l.cond_start = start;
        l.cond_end = end;
    }
    Ok(())
}

fn op_loop_exit(interp: &mut Interp, st: &mut VmState) -> Result<()> {
    // X13/for-6.17：循环离场截场兜底——条件域（CondMark 后置 SubEnd
    // 的假出口路径）与任何区域泄漏截到入场基线。
    if let Some(l) = st.loops.last() {
        let bl = l.bodies_len;
        truncate_regions(interp, st, bl);
    }
    st.loops.pop();
    Ok(())
}

fn mark_region(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    region: Region,
) -> Result<()> {
    Ok(push_region(interp, code, st, region))
}

fn hot_sub_end_dyn_call(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    argc: u16,
) -> Result<()> {
    sync_interp_site(interp, code, st);
    let r = op_sub_end_dyn_call(interp, code, st, argc);
    st.guard_ok = false;
    r
}

fn incr_local_discard(interp: &mut Interp, code: &ByteCode, slot: u16, amount: i64) -> Result<()> {
    if interp.frame_slot_incr_discard(usize::from(slot), amount) {
        return Ok(());
    }
    incr_local_value(interp, code, u32::from(slot), amount).map(|_| ())
}

#[inline]
fn op_incr_local_pop(interp: &mut Interp, code: &ByteCode, slot: u16, amount: i64) -> Result<()> {
    incr_local_discard(interp, code, slot, amount)
}

fn op_return(interp: &mut Interp, st: &mut VmState) -> Result<()> {
    interp.error_state.set_return_extra(Vec::new());
    Err(Error::ret(Some(st.pop_val())))
}

fn exec_op_fallback(
    interp: &mut Interp,
    code: &ByteCode,
    op: &OpCode,
    st: &mut VmState,
) -> Result<()> {
    sync_interp_site(interp, code, st);
    let r = exec_op(interp, code, op, st);
    st.guard_ok = false;
    r
}

/// Opcodes whose failure is a word-read/substitution error.
const WORD_FAILURE_OPS: &[&str] = &[
    "LOAD_VAR",
    "LOAD_LOCAL",
    "LOAD_ARRAY_ELEM",
    "LAPPEND_L",
    "LAPPEND_V",
    "LAPPEND_VV",
    "EVAL_SCRIPT",
    "SUBST_BRACKET",
    "SUBST_INDEX_BRACKET",
    "LOAD_VAR_DYN",
    "EVAL_EXPR",
    "EVAL_EXPR_COND",
];

const CALL_OPS: &[&str] = &[
    "CALL",
    "CALL_EXPAND",
    "CALL_PROC",
    "DYNCALL",
    "DYNCALL_EXPAND",
    "SUB_END_DYNCALL",
    "SUB_END_CALL",
    "EXT_CALL",
];

fn is_word_failure_op(op: &OpCode) -> bool {
    WORD_FAILURE_OPS.contains(&rtcl_ir::opspec::spec_of(op).name)
}
/// Opcodes that dispatch a command from evaluated words.
fn is_call_op(op: &OpCode) -> bool {
    CALL_OPS.contains(&rtcl_ir::opspec::spec_of(op).name)
}

fn exec_inner(interp: &mut Interp, code: &ByteCode, st: &mut VmState) -> Result<Value> {
    let ops = code.ops();
    // 单元代在单元生命周期内不变：折成本地值，热循环每 op 少一次
    // `code` 间接读（Rc<ByteCode> deref）。
    let code_epoch = code.epoch;
    #[cfg(feature = "diagnostic-hooks")]
    let diag_hook = diag_hook_active();
    #[cfg(feature = "diagnostic-hooks")]
    let diag_breakpoints = diag_hook.map_or_else(Vec::new, |_| diag_breakpoints_for(&code.source));

    let result = loop {
        // ── interp limit 指令级检查（oracle ASYNC_CHECK_COUNT=64 律）────
        // 纯字节码循环（`while {1} {}` / 时间 limit）每 64 op 一查；
        // active=0 = 一个可预测分支（bench 门约束③——量级无关）。
        if interp.resource_limits.active != 0 {
            st.limit_tick = st.limit_tick.wrapping_add(1);
            if st.limit_tick >= 64 {
                st.limit_tick = 0;
                if interp.resource_limits_ready() {
                    interp.resource_limit_check()?;
                }
            }
        }
        // Stream end: the tree-walk's result is the last command's, which
        // the stack discipline leaves on top (`set`/`incr` fast paths and
        // dispatches all push their result).
        // One bounds check per op, then an unchecked load: the `get`
        // Option cost sits on every dispatch of every loop (the profile's
        // `get<OpCode>` ~4% of the build loop).
        if st.pc >= ops.len() {
            break st.pop_val();
        }
        let cur_pc = st.pc as u32;
        let op = &ops[st.pc];
        st.pc += 1;
        #[cfg(feature = "diagnostic-hooks")]
        let diag_loc = diag_hook.map(|_| diag_loc_at(code, op, cur_pc, st.cur_site));
        #[cfg(feature = "diagnostic-hooks")]
        if let (Some(hook), Some(loc)) = (diag_hook, diag_loc.as_ref()) {
            let stack_depth = st.stack.len() as u32;
            let frame_depth = interp.frames.len() as u32;
            if !diag_breakpoints.is_empty() && diag_breakpoint_hits(&diag_breakpoints, code, loc) {
                emit_diag_record(
                    hook,
                    "breakpoint",
                    code,
                    cur_pc,
                    loc,
                    stack_depth,
                    frame_depth,
                );
            }
            emit_diag_record(hook, "step", code, cur_pc, loc, stack_depth, frame_depth);
        }
        // ④ Tier1 中途重定义（e1-e3 探针）：bump 后本单元的折叠 op 失效
        // ——从当前命令起改走树走查（上下文保持：namespace/词法/
        // line_offset 已由 exec_bytecode 就位；083537a 实验的
        // eval(remaining) 因重置单元上下文回退）。site 起点非顶层命令
        // 起点（命令中段的 bump——括号/体内重定义）时维持现状（记录
        // 分歧：重进入点只支持命令边界）。
        if interp.tier1_epoch != code_epoch {
            if let Some(site) = begin_cmd_site(op) {
                if let Some((unit, cmd_idx)) = redispatch_target(interp, code, site) {
                    // The rest of the unit runs on the tree-walk, past
                    // the per-op boundary checks below: hand it a clean
                    // slate. With the slots still live its `set_var` took
                    // the slot arm, which neither fires a write trace
                    // registered after the bump nor honours an alias.
                    sync_interp_site(interp, code, st);
                    interp.top_flush();
                    interp.top_slots = None;
                    break interp.eval_command_units_from(&unit, cmd_idx)?;
                }
            }
        }
        // ── 顶层 slot 边界（C2'）：非纯 op 前 flush+invalidate ─────────
        // 纯 op = 栈/算术/比较/跳转/槽变量——零全局触达。白名单外
        //（分派/名键读/eval…）先 flush（ts → 全局，分派读/链接写见
        // 最新）再 invalidate（槽读回落全局拉新——分派写不丢）。
        // fail-safe：未列举 op 默认非纯。另：变量 trace 宿主/exec
        // trace 注册（后者含单元中途 add——epoch 检查先行放弃本单元，
        // 此处兜残局）→ flush + 永久降级（ts 写绕过 trace 触发不可
        // 接受）。
        if interp.top_slots.is_some() {
            if interp.debug.n_trace_hosts != 0
                || !interp.debug.exec_traces.is_empty()
                || interp.var_arena.root().link_count() != 0
            {
                interp.top_flush();
                interp.top_slots = None;
            } else {
                match top_op_class(op) {
                    1 => interp.top_flush(),
                    2 => {
                        interp.top_flush();
                        interp.top_invalidate();
                    }
                    _ => {}
                }
            }
        }

        // ── Hot lane ────────────────────────────────────────────────────
        // The ops a compiled loop body is made of run inline: the
        // `exec_op` call + its second dispatch was the exec-side profile's
        // largest single item on the loop benches.  Each arm runs its
        // shared helper directly; every other op, and every fallback inside
        // a helper, funnels through `exec_op` exactly as before.
        #[cfg(feature = "diagnostic-hooks")]
        let diag_call_trace = diag_loc.is_some() && is_call_op(op);
        #[cfg(feature = "diagnostic-hooks")]
        if diag_call_trace {
            if let (Some(hook), Some(loc)) = (diag_hook, diag_loc.as_ref()) {
                emit_diag_record(
                    hook,
                    "trace_enter",
                    code,
                    cur_pc,
                    loc,
                    st.stack.len() as u32,
                    interp.frames.len() as u32,
                );
            }
        }
        let r: Result<()> = include!("../../data/op_hot_lane.inc");
        #[cfg(feature = "diagnostic-hooks")]
        if diag_call_trace {
            if let (Some(hook), Some(loc)) = (diag_hook, diag_loc.as_ref()) {
                emit_diag_record(
                    hook,
                    "trace_leave",
                    code,
                    cur_pc,
                    loc,
                    st.stack.len() as u32,
                    interp.frames.len() as u32,
                );
            }
        }
        if let Err(e) = r {
            let was_expr_pure = st.expr_pure;
            st.expr_pure = false;
            if was_expr_pure && interp.err_is_error(&e) && interp.error_state.info_is_none() {
                interp.error_state.set_err_info(Some(e.message_text()));
                interp.error_state.set_err_fresh(false);
                interp.error_state.set_err_force_inner(true);
            }
            if interp.err_is_error(&e) {
                if let Some((handler, depth)) = st.asm_catches.pop() {
                    st.stack.truncate(depth);
                    st.scratch.clear();
                    st.pc = handler as usize;
                    let _ = interp.error_state.take_info();
                    interp.error_state.clear_pending_top();
                    interp.error_state.clear_pending_chain();
                    continue;
                }
                #[cfg(feature = "diagnostic-hooks")]
                if let (Some(hook), Some(loc)) = (diag_hook, diag_loc.as_ref()) {
                    emit_diag_record(
                        hook,
                        "error",
                        code,
                        cur_pc,
                        loc,
                        st.stack.len() as u32,
                        interp.frames.len() as u32,
                    );
                }
            }
            sync_interp_site(interp, code, st);
            // Control-flow completions propagate framelessly — except
            // break/continue that crossed a *dispatched command* or
            // *nested script* boundary inside an inline loop: exactly
            // what cmd_while/cmd_for catch from their body evals.
            // Level 1 belongs to this loop (jump); deeper levels
            // propagate decremented (loops.rs parity).
            if !interp.err_is_error(&e) {
                if e.is_break() || e.is_continue() {
                    match loop_signal(interp, st, e) {
                        Ok(()) => continue,
                        // 无循环消费（顶层裸 break/continue）：D-11 帧延迟
                        // 与下方 gate 同款，再传播。
                        Err(e) => {
                            defer_flow_frame(interp, code, st, &e);
                            return Err(e);
                        }
                    }
                }
                // Coroutine suspension unwinds without script-body deferral.
                if !e.is_suspend() {
                    defer_flow_frame(interp, code, st, &e);
                }
                return Err(e);
            }
            // D-3 残差：expr 错误的 INNER 条目 = syntax 特形（tclsh：
            // `INNER {syntax {msg} {完整 options 形}}`）。DivisionByZero
            // 是 expr 专属变体——在此预装；其他 expr 错误（非法函数等）
            // 仍走 invokeStk 形（诊断面残差记台账）。
            if matches!(e, crate::error::Error::DivisionByZero) && st.cur_site != usize::MAX {
                let line = st.entry_offset + code.sites[st.cur_site].line as usize;
                let msg = "divide by zero";
                let opts = format!(
                    "-code 1 -level 0 -errorcode {{ARITH DIVZERO {{divide by zero}}}} -errorinfo {{divide by zero}} -errorline {line}"
                );
                // perf-lint:expect(PERF012, reason = "cold error decoration")
                interp.error_state.stack.set_pending_inner(Some(format!(
                    "syntax {} {}",
                    crate::value::tcl_quote(msg),
                    crate::value::tcl_quote(&opts)
                )));
            }
            // A unit whose FIRST `BeginCmd` failed the recursion guard
            // never opened a command: no site is current and no region is
            // open, so there is no frame to append — the error propagates
            // frameless to the call boundary (call_proc logs the procedure
            // frame, the caller's dispatch appends its harness frame),
            // exactly the tree-walk's eval_command-guard sequence.
            if st.cur_site == usize::MAX {
                return Err(e);
            }
            // A body error of the current command's own inline
            // construct propagates frameless (tree-walk: the
            // construct's err_fresh suppression).  A `for` next script
            // is one of those bodies too.
            if st
                .bodies
                .last()
                .is_some_and(|e| e.region.site() == st.cur_site)
            {
                unwind_subs(interp, code, st, &e, false);
                return Err(e);
            }
            // Everything else appends this command's harness frame —
            // word-op failures through the substitution-aware branch,
            // dispatch/expr failures through the plain one.
            let site = &code.sites[st.cur_site];
            let text = site.text.slice(&code.source);
            let line = st.entry_offset + site.line as usize;
            let is_word_op = is_word_failure_op(op);
            if is_word_op && interp.error_state.take_err_from_subst() {
                // 顶替纪律（e8/e9 链式载体）：在位单元边界帧先入链——
                // 嵌套替换单元的出口帧（depth-2 trace 钉形：`set x [[
                // [[a]b]c]d]` 的 [A]×3 → [B] → 报告五帧）。
                interp.err_pending_supersede();
                interp.error_state.set_pending_top(Some((
                    text.to_string(),
                    line,
                    Some(site.line as usize + interp.error_state.err_line().saturating_sub(1)),
                )));
                // expr 操作数括号（运行时求值器路径）的 EvalScript
                // defer：tclsh 对替换源错误不落 `expr {...}` 帧——该
                // pending 不是单元边界帧（下游 Sub 区的越界提交必须
                // 跳过；e8/e9 与 expr 帧抑制的正交性）。
                // expr 操作数括号（运行时求值器路径）的词级 defer：
                // tclsh 对替换源错误不落 `expr {...}` 帧——defer 的
                // pending（外层命令文本）不是单元边界帧（下游 Sub 区的
                // 越界提交必须跳过；e8/e9 与 expr 帧抑制的正交性）。
                let expr_origin = interp.error_state.take_err_expr_origin();
                interp.error_state.set_err_pending_unit_frame(!expr_origin);
            } else {
                let msg = e.message_text();
                // 调用类 op：INNER 的 invokeStk1 载荷用栈上**已求值
                // 词**（tclsh 的 pc/tos 内省），其余 op 回落源码片段。
                let is_call_op = is_call_op(op);
                let words: Option<&[Value]> = if is_call_op { Some(&st.scratch) } else { None };
                // D-3 残差：INNER 的 bytecode 操作码形。
                let hint = if is_call_op {
                    call_inner_hint(code, &site.word_srcs, &st.scratch, &msg)
                } else {
                    word_op_inner_hint(code, op, &msg)
                };
                interp.err_harness_frame_words(&msg, text, line, words, hint);
            }
            // The error then crosses every still-open inlined `[...]`
            // region: each word-bracket-owning command defers its frame to
            // the top level (the tree-walk's CommandSub word boundary, the
            // outermost deferral winning); each expression-operand owner
            // appends its harness frame.
            unwind_subs(interp, code, st, &e, false);
            return Err(e);
        }
    };

    interp.result = result.clone();
    Ok(result)
}

#[derive(Default)]
pub struct VmState {
    pub stack: Vec<Value>,
    pub expr_pure: bool,
    /// Whether the unit that owns this state was entered with a
    /// [`CallFrame`] pushed for it (a proc/lambda/method body via
    /// `call_proc`).  A coroutine suspension freezes the outstanding
    /// frame into the coroutine record WITHOUT the proc epilogue, so the
    /// resume replay pops the frame when this level finishes — but only
    /// when this level actually owns one: a frameless eval/cond unit
    /// shares the caller's frame, and popping per finished level would
    /// drop the level below's frame mid-continuation (coroutine-1.8/1.9).
    owns_frame: bool,
    /// In-flight dispatched-Rust-loop resume (coro-suspend batch): when
    /// set, the freeze pointed pc back AT the dispatch op (args restored
    /// from scratch) — the resume re-runs the op and the loop command
    /// continues from its saved position.
    rust_resume: Option<crate::interp::commands::coro::RustLoopResume>,
    loops: Vec<LoopFrame>,
    /// Active inline foreach/lmap frames (see [`ForeachFrame`]).
    foreaches: Vec<ForeachFrame>,
    /// Body regions currently executing, as the `BeginCmd` site index of
    /// the construct that owns each (`if` arm / `while` body / `for` next
    /// script).  Pushed by not-taken condition jumps and the region marks,
    /// popped by the plain `Jump` that ends every body.
    pub bodies: Vec<RegionEntry>,
    /// Dynamic switch-arm pattern strings (indexed by Region::SwitchArmDyn).
    dyn_pats: Vec<String>,
    /// Active assembled-unit catch ranges: `(handler_pc, stack_len_at_beginCatch)`.
    /// Used only by `kind=assembled` units (`CatchStart`/`CatchEnd`).
    asm_catches: Vec<(u32, usize)>,
    /// Reusable argument buffer for the dispatch ops: entries are MOVED
    /// off the stack into it (drain), not cloned — one buffer per executor
    /// state instead of a fresh Vec per dispatched command.
    scratch: Vec<Value>,
    /// The unit's pooled constants (see [`Interp::const_pool`]), taken at
    /// `exec_bytecode` entry — PushConst/PushConstWide then push an Rc
    /// bump (slice index + clone) instead of re-materialising the literal
    /// string per push.
    consts: Option<Rc<[Value]>>,
    /// The unit's call-site command tokens (same pool entry as `consts`):
    /// `Call`/`DynCall` ops resolve through their slot instead of the
    /// cmd_cache hash probe + dispatch chain, re-resolving on a
    /// generation/name/namespace mismatch.  Shared `Rc` — every depth
    /// executing this unit uses the one table.
    cmd_sites: Option<CmdSites>,
    /// The unit whose consts/cmd_sites are loaded (identity by the held
    /// `Rc`, `None` = none loaded).  `exec_bytecode` reuses the loaded pair
    /// when the SAME unit borrows this state again — recursion into one
    /// proc is exactly that — instead of re-hashing the const pool
    /// (fib profile: the per-call pool probe was ~7% of the bench).
    /// Correct regardless of pool residency: the state holds its own
    /// `Rc`s, and keying identity on the held `Rc` (not a borrowed
    /// address) closes the ABA window where a pool clear-all plus a
    /// same-address reallocation would alias a dead unit's tables.
    consts_code: Option<Rc<rtcl_parser::ByteCode>>,
    /// Stack base of the current command's `{*}` expansion region.
    expand_base: usize,
    /// Saved outer bases for nested inline commands that themselves use
    /// `{*}` expansion (ExpandMark/ExpandList inside an inlined `[...]`).
    expand_base_stack: Vec<usize>,
    /// Site index of the `BeginCmd` most recently executed.
    pub cur_site: usize,
    /// Site index recorded by lazy `op_begin_cmd` but not yet flushed to
    /// `interp.cur_cmd_*` (`usize::MAX` = already synced).
    pending_site: usize,
    /// True once `call_depth`/`stack_guard` passed inside this flat loop
    /// since entry or the most recent command dispatch (`exec_op`/`DynCall`).
    guard_ok: bool,
    /// `interp limit` 指令级 ticker（oracle ASYNC_CHECK_COUNT=64 律，
    /// γ2 批）：纯字节码循环（`while {1} {}`）里没有命令分派——每 64
    /// op 查一次 limit。active=0 时恒 0（一个分支的开销）。
    limit_tick: u32,
    entry_offset: usize,
    pc: usize,
}

impl VmState {
    fn new(entry_offset: usize) -> Self {
        Self {
            stack: Vec::with_capacity(16),
            cur_site: usize::MAX,
            pending_site: usize::MAX,
            entry_offset,
            ..Self::default()
        }
    }
    /// Move the current command's arguments off the stack into `scratch`
    /// (splicing `{*}` expansions), leaving the stack truncated at
    /// `from`.  Borrowing, not owning: the dispatch helpers take the
    /// buffer by reference and the buffer survives for the next command.
    fn collect_args_into_scratch(&mut self, from: usize) {
        self.scratch.clear();
        self.scratch.extend(self.stack.drain(from..));
    }
    fn pop_val(&mut self) -> Value {
        self.stack.pop().unwrap_or_else(Value::empty)
    }
    fn top_val(&self) -> Value {
        self.stack.last().cloned().unwrap_or_else(Value::empty)
    }
}

/// Recycled [`VmState`]s, owned by the interp: every `exec_bytecode` call
/// borrows one and gives it back emptied, so proc calls stop paying the
/// four Vec allocations.  Boxed: the struct is ~168 bytes and pool-pop/
/// pool-push moved it whole (a memcpy each, visible in the fib profile);
/// the box rides the pool instead, so only a fresh recursion level ever
/// allocates one.  The type is opaque outside this module (the pool
/// methods are the only API); spare depth is capped — deeper recursion
/// churn simply drops the excess states.
pub struct VmPool {
    // Deliberate Box (see struct doc): pool pop/push must move an
    // 8-byte pointer, not the ~168-byte state.
    #[allow(clippy::vec_box)]
    // perf-lint:expect(PERF004, reason = "VmState pool pop/push moves an 8B pointer, not the ~168B state — deliberate Box (clippy vec_box whitelisted)")
    spare: Vec<Box<VmState>>,
}

impl VmPool {
    fn take(&mut self, entry_offset: usize, start_pc: usize) -> Box<VmState> {
        match self.spare.pop() {
            Some(mut st) => {
                st.expand_base = 0;
                st.expand_base_stack.clear();
                st.cur_site = usize::MAX;
                st.pending_site = usize::MAX;
                st.guard_ok = false;
                st.entry_offset = entry_offset;
                st.pc = start_pc;
                st
            }
            None => {
                let mut st = Box::new(VmState::new(entry_offset));
                st.pc = start_pc;
                st
            }
        }
    }

    fn give(&mut self, mut st: Box<VmState>) {
        st.stack.clear();
        st.expand_base = 0;
        st.expand_base_stack.clear();
        st.loops.clear();
        st.foreaches.clear();
        st.bodies.clear();
        st.scratch.clear();
        st.asm_catches.clear();
        // consts/cmd_sites/consts_code deliberately stay: the next
        // execution of the SAME unit reuses them without touching the
        // const pool (the recursion hot path).
        // Match `frame_pool`'s cap (32) so recursion deeper than 4 levels
        // (e.g. fib26, max depth 26) reuses VmStates instead of allocating
        // Box<VmState> + stack/bodies/scratch Vecs on every oscillation.
        if self.spare.len() < 32 {
            self.spare.push(st);
        }
    }
    pub fn new() -> Self {
        VmPool { spare: Vec::new() }
    }
}

// ---------------------------------------------------------------------------
// Shared op bodies
// ---------------------------------------------------------------------------
//
// The ops that make up a compiled loop's body are dispatched from
// `exec_inner`'s inline hot lane; `exec_op` covers the remaining ops.  Both
// run these bodies: one semantic source per op, `#[inline]` so the split is
// a code-shape device, not an abstraction boundary.

#[inline(always)]
fn push_ok(st: &mut VmState, v: Value) -> Result<()> {
    st.stack.push(v);
    Ok(())
}

#[inline(always)]
fn push_res(st: &mut VmState, r: Result<Value>) -> Result<()> {
    st.stack.push(r?);
    Ok(())
}

#[inline]
fn push_const(st: &mut VmState, code: &ByteCode, idx: u32, s: Option<&str>) {
    let v = st
        .consts
        .as_deref()
        .and_then(|vs| vs.get(idx as usize))
        .cloned()
        .unwrap_or_else(|| const_value(code, idx, s.unwrap_or("")));
    st.stack.push(v);
}

#[inline]
fn op_push_const(st: &mut VmState, code: &ByteCode, idx: u16) -> () {
    push_const(st, code, u32::from(idx), code.get_const(u32::from(idx)))
}
#[inline]
fn op_push_const_wide(st: &mut VmState, code: &ByteCode, idx: u32) -> () {
    push_const(st, code, idx, code.get_const_wide(idx))
}

/// 常量池取值的单源：字节常量 → `Value::from_bytes`（串表示逐字节
/// Latin-1），其余 → 普通字符串。
#[inline]
pub fn const_value(code: &ByteCode, idx: u32, s: &str) -> Value {
    if code.is_byte_const(idx) {
        Value::from_bytes(s.chars().map(|c| c as u32 as u8).collect())
    } else {
        Value::from_str(s)
    }
}

#[inline]
fn op_store_var(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    idx: u32,
    keep: bool,
) -> Result<()> {
    let name = code.get_const(idx).unwrap_or("");
    let v = if keep { st.top_val() } else { st.pop_val() };
    // 顶层标量直写实路径（守卫前置分离——value 不因守卫失败被移动）。
    if interp.scalar_top_write_ok(name) {
        interp.set_var_scalar_top(name, v);
    } else {
        // set_var 的返回 = trace 落地后的变量值（tclsh：write trace
        // 改写变量会改 set 的结果，D-36）——keep 时回写栈顶。
        let r = interp.set_var_at(name, v, st.pc as u32)?;
        if keep {
            *st.stack.last_mut().expect("store keeps a value") = r;
        }
    }
    // Pure 重分类补偿（步 2，t7 数组批；合并验收修）：本 op 现为边界
    // 外运行——裸名写不触槽状态（槽名编译期即走槽形；数组基写只标
    // aliased 位）。限定名（`::x`）必须**全边界**（flush+invalidate）：
    // set_var 的 ::leaf ts 臂把值写进**槽格**（leaf 与槽同名 = 同一变
    // 量，pending 权威）——只 invalidate 不 flush 会把该写丢弃（
    // `set ::y 7; set y` 读空实证，judge 限定名钉形在案）；flush 落
    // pending 后 invalidate 兜住 set_var 其它臂的全局写面。
    if interp.top_slots.is_some() && has_ns_sep(name) {
        interp.top_flush();
        interp.top_invalidate();
    }
    Ok(())
}

/// `set <dyn-name> <value>`（StoreVarStk，步 3b）：名词/值词栈上取，
/// set 双词写的运行期语义面 = op_store_var 同体（运行期名）。编译器
/// 只对非 `{*}` 展开词折叠（arity 编译期已确证为 3 词）。
#[inline]
fn op_store_var_stk(interp: &mut Interp, st: &mut VmState) -> Result<()> {
    let value = st.pop_val();
    let name = st.pop_val();
    let n = name.as_str();
    if interp.scalar_top_write_ok(n) {
        // 顶层标量直写实路径（同 op_store_var）——`set` 返回写入值。
        interp.set_var_scalar_top(n, value.clone());
        st.stack.push(value);
    } else {
        // set_var 的返回 = trace 落地后的变量值（D-36）。
        let r = interp.set_var_at(n, value, st.pc as u32)?;
        st.stack.push(r);
    }
    Ok(())
}

/// `incr` command fallback shared by the compiled increment ops.
#[inline]
fn incr_fallback(interp: &mut Interp, name: &str, amount: Value) -> Result<Value> {
    interp.error_state.set_err_code_raised(false);
    super::commands::misc::cmd_incr(
        interp,
        &[Value::from_str("incr"), Value::from_str(name), amount],
    )
}

#[inline]
fn op_incr_var(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    idx: u32,
    amount: i64,
) -> Result<()> {
    let name = code.get_const(idx).unwrap_or("");
    // Fast path for the success case only; any failure (missing var,
    // non-integer value, overflow, traces, qualified/array names) falls
    // back to the real `incr`, whose errors it owns.
    let v = match interp.incr_var_fast(name, amount) {
        Some(v) => v,
        None => incr_fallback(interp, name, Value::from_int(amount))?,
    };
    st.stack.push(v);
    Ok(())
}

/// `LoadLocal`'s value, without the stack push — the fused
/// `LoadLocal + JumpTrue/JumpFalse` and `LoadLocal + LappendLocal` arms
/// consume it directly.
#[inline]
fn load_local_value(interp: &mut Interp, code: &ByteCode, slot: u32) -> Result<Value> {
    let slot = slot as usize;
    match interp.frame_slot_value(slot) {
        Some(v) => Ok(v),
        None => {
            let name = code.locals().get(slot).map(String::as_str).unwrap_or("");
            // ts 激活：名路径读后填槽（后续读命中 ts；边界 invalidate
            // 会清掉——分派写全局后重拉 ✓）。
            let filled = interp.top_slots.is_some();
            let v = interp.eval_var_ref(name)?;
            if filled {
                interp.top_slot_fill(slot, &v);
            }
            Ok(v)
        }
    }
}

#[inline]
fn op_load_local(interp: &mut Interp, code: &ByteCode, st: &mut VmState, slot: u32) -> Result<()> {
    push_res(st, load_local_value(interp, code, slot))
}

#[inline]
fn op_store_local(interp: &mut Interp, code: &ByteCode, st: &mut VmState, slot: u32) -> Result<()> {
    let slot = slot as usize;
    // `set` keeps its result: the value stays on the stack.
    let v = st.top_val();
    // const 标记的 frame 局部走 set_var（其守卫持有 can't set 错形——
    // const-free 帧 consts==None，一次 Option 探测）。
    if interp.frame_local_is_const(slot, code) || !interp.frame_slot_write(slot, &v) {
        let name = code.locals().get(slot).map(String::as_str).unwrap_or("");
        let r = interp.set_var(name, v)?;
        // set_var 的返回 = trace 落地后的变量值（tclsh：write trace 改
        // 写变量会改 set 的结果，D-36）——回写栈顶。
        *st.stack.last_mut().expect("store keeps a value") = r;
        // 名路径写全局 → ts 槽失效（下一次 LoadLocal 拉回全局真值）。
        interp.top_slot_invalidate_one(slot);
    }
    Ok(())
}

/// `StoreLocalPop`'s body: the result is discarded, so the popped value
/// moves into the slot (no clone) — the same delegation ladder as
/// [`op_store_local`], one stack round-trip shorter.
#[inline]
fn op_store_local_pop(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    slot: u16,
) -> Result<()> {
    let slot = slot as usize;
    let v = st.pop_val();
    if let Err(v) = interp.frame_slot_write_move_checked(slot, v, code) {
        let name = code.locals().get(slot).map(String::as_str).unwrap_or("");
        interp.set_var(name, v)?;
        // 名路径写全局 → ts 槽失效。
        interp.top_slot_invalidate_one(slot);
    }
    Ok(())
}

/// `SubEnd`'s region close (see [`op_sub_end`]) followed by a store —
/// the `set x [...]` statement tail in one dispatch.  The steps, their
/// order and every delegation are the pair's verbatim.
#[inline]
fn op_sub_end_store_local_pop(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    slot: u16,
) -> Result<()> {
    op_sub_end(interp, code, st);
    op_store_local_pop(interp, code, st, slot)
}

/// [`op_sub_end_store_local_pop`]'s name-keyed twin (`[SubEnd,
/// StoreVarPop]`).
#[inline]
fn op_sub_end_store_var_pop(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    idx: u16,
) -> Result<()> {
    op_sub_end(interp, code, st);
    op_store_var(interp, code, st, u32::from(idx), false)
}

/// `[SubEnd, Return]` — `return [...]`: close the bracket region, then
/// return the value (the `Return` arm's exact completion).
#[inline]
fn op_sub_end_return(interp: &mut Interp, code: &ByteCode, st: &mut VmState) -> Result<()> {
    op_sub_end(interp, code, st);
    let v = st.pop_val();
    Err(Error::ret(Some(v)))
}

fn region_then_cmd(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    region: Region,
    site: u32,
) -> Result<()> {
    push_region(interp, code, st, region);
    op_begin_cmd(interp, code, st, site)
}

/// `[BeginCmd s, SubMark]`: set the site, then open the bracket region.
#[inline]
fn op_begin_cmd_sub_mark(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    site: u32,
) -> Result<()> {
    op_begin_cmd(interp, code, st, site)
        .map(|_| push_region(interp, code, st, Region::Sub(st.cur_site as u32)))
}
/// `[ExprMark, BeginCmd s]`: open the expression-operand region, then set the site.
#[inline]
fn op_expr_mark_begin_cmd(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    site: u32,
) -> Result<()> {
    region_then_cmd(interp, code, st, Region::Expr(st.cur_site as u32), site)
}
/// `[BeginCmd s, PushConst i]`: set the site, then push the constant.
#[inline]
fn op_begin_cmd_push_const(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    site: u32,
    idx: u16,
) -> Result<()> {
    op_begin_cmd(interp, code, st, site).map(|_| op_push_const(st, code, idx))
}

/// `[Jump(t), NextMark]` (only fused when `t` is the mark itself — the
/// region-closing trampoline): normalize the region stack to the loop's
/// entry depth and open the next-script region of the loop's owner site.
/// Two entries reach this op: the body-end trampoline (the jump popped the
/// body region; `cur_site` is the body's site = the owner) and a compiled
/// `continue` (which already truncated to the same depth and set the
/// owner) — [`op_continue`]'s normalization covers both exactly.  No
/// backward-step charge: the trampoline's target is one past the jump,
/// and `continue` charged its own edge.
#[inline]
fn restore_region_owner(interp: &mut Interp, st: &mut VmState) {
    match st.loops.last().map(|l| (l.bodies_len, l.owner)) {
        Some((bodies_len, owner)) => {
            truncate_regions(interp, st, bodies_len);
            st.cur_site = owner;
        }
        None => {
            if let Some(region) = pop_region(interp, st) {
                st.cur_site = region.site();
            }
        }
    }
}

#[inline]
fn op_swap_to_next_mark(interp: &mut Interp, code: &ByteCode, st: &mut VmState) {
    restore_region_owner(interp, st);
    push_region(interp, code, st, Region::Next(st.cur_site as u32));
}

/// The `for` next-script tail `[SwapToNextMark, BeginCmdIncrLocalPop,
/// Jump]` in one dispatch: the swap's region normalization + next-region
/// open, the site set, the increment-and-discard, then the jump's region
/// close, step charge and transfer — the verbatim sequence, so entries at
/// the head (a compiled `continue`) and errors at any step see identical
/// state.  The window's Jump sat one past the fused head's next op, hence
/// `jump_pc = st.pc + 1` for the backward-charge parity.
#[allow(clippy::too_many_arguments)] // interp/code/st + the window's four operands
#[inline]
fn op_for_next_incr_local(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    site: u32,
    slot: u16,
    amount: i32,
    t: u32,
) -> Result<()> {
    // 快径：扁平循环内 guard 已过且槽内整数加成功——跳过 Region::Next
    // 的推入即弹出与 cur_site 的双写，直接截齐 bodies、恢复循环主站并回跳。
    // 任一条件不满足时回落原四步序列，错误帧与递归门语义逐字节同构。
    if st.guard_ok && interp.frame_slot_incr_discard(usize::from(slot), amount as i64) {
        restore_region_owner(interp, st);
        st.pending_site = site as usize;
        if i64::from(t) < (st.pc + 2) as i64 {
            interp.charge_step()?;
        }
        st.pc = t as usize;
        return Ok(());
    }
    op_swap_to_next_mark(interp, code, st);
    op_begin_cmd(interp, code, st, site)?;
    let _ = incr_local_value(interp, code, u32::from(slot), amount as i64)?;
    op_jump_from(interp, st, t, st.pc + 1)
}

/// The name-keyed twin of [`op_for_next_incr_local`].
#[allow(clippy::too_many_arguments)] // interp/code/st + the window's four operands
#[inline]
fn op_for_next_incr_var(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    site: u32,
    idx: u16,
    amount: i32,
    t: u32,
) -> Result<()> {
    // 快径与 op_for_next_incr_local 同构：扁平循环内 guard 已过且
    // name-keyed incr 走无 trace/链/数组的权威写——跳过 Next 区域
    // 推弹、BeginCmd 与 Jump 的四步序列，直接截齐 bodies、恢复循环
    // 主站并回跳；任一守卫不满足回落原四步，帧/错误语义逐字节同。
    if st.guard_ok {
        let name = code.get_const(u32::from(idx)).unwrap_or("");
        if interp.incr_var_fast(name, amount as i64).is_some() {
            restore_region_owner(interp, st);
            st.pending_site = site as usize;
            if i64::from(t) < (st.pc + 2) as i64 {
                interp.charge_step()?;
            }
            st.pc = t as usize;
            return Ok(());
        }
    }
    op_swap_to_next_mark(interp, code, st);
    op_begin_cmd(interp, code, st, site)?;
    op_incr_var_pop(interp, code, idx, amount as i64)?;
    op_jump_from(interp, st, t, st.pc + 1)
}

/// `[NextMark, BeginCmd s]`: open the next-script region, then set the
/// site.
#[inline]
fn op_next_mark_begin_cmd(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    site: u32,
) -> Result<()> {
    region_then_cmd(interp, code, st, Region::Next(st.cur_site as u32), site)
}

/// `[BeginCmd s, IncrLocalPop x k]` — the `for` next-script's `incr`
/// statement in one dispatch.
#[inline]
fn op_begin_cmd_incr_local_pop(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    site: u32,
    slot: u16,
    amount: i64,
) -> Result<()> {
    op_begin_cmd(interp, code, st, site)
        .and_then(|_| incr_local_discard(interp, code, slot, amount))
}

/// `[BeginCmd s, IncrVarPop i k]` — the name-keyed twin.
#[inline]
fn op_begin_cmd_incr_var_pop(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    site: u32,
    idx: u16,
    amount: i64,
) -> Result<()> {
    op_begin_cmd(interp, code, st, site).and_then(|_| op_incr_var_pop(interp, code, idx, amount))
}

/// The `set <slot> [expr {$a + $b}]` statement window, in one dispatch —
/// the exact step sequence of `[BeginCmdSubMark, BeginCmd, AddSlotSlot,
/// SubEndStoreLocalPop]` (see the opcode's docs).
#[allow(clippy::too_many_arguments)] // interp/code/st + the window's five operands
#[inline]
fn op_slot_set_add_ss(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    set_site: u32,
    expr_site: u32,
    a: u16,
    b: u16,
    dst: u16,
) -> Result<()> {
    op_begin_cmd(interp, code, st, set_site)?;
    push_region(interp, code, st, Region::Sub(st.cur_site as u32));
    op_begin_cmd(interp, code, st, expr_site)?;
    let va = slot_read_or_name(interp, code, a as usize)?;
    let vb = slot_read_or_name(interp, code, b as usize)?;
    let v = crate::types::expr_ops::numeric_binop(&va, &vb, '+')?;
    op_sub_end(interp, code, st);
    let dst = dst as usize;
    if let Err(v) = interp.frame_slot_write_move(dst, v) {
        let name = code.locals().get(dst).map(String::as_str).unwrap_or("");
        interp.set_var(name, v)?;
    }
    Ok(())
}

/// The name-keyed twin (`set <var> [expr {$a + $b}]`).
#[allow(clippy::too_many_arguments)] // interp/code/st + the window's five operands
#[inline]
fn op_var_set_add_vv(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    set_site: u32,
    expr_site: u32,
    a: u16,
    b: u16,
    dst: u16,
) -> Result<()> {
    op_begin_cmd(interp, code, st, set_site)?;
    push_region(interp, code, st, Region::Sub(st.cur_site as u32));
    op_begin_cmd(interp, code, st, expr_site)?;
    let va = var_read(interp, code, u32::from(a))?;
    let vb = var_read(interp, code, u32::from(b))?;
    let v = crate::types::expr_ops::numeric_binop(&va, &vb, '+')?;
    op_sub_end(interp, code, st);
    let name = code.get_const(u32::from(dst)).unwrap_or("");
    interp.set_var(name, v)?;
    Ok(())
}

/// `[PushConst i, SubMark]` — the name push plus the bracket region open.
#[inline]
fn op_push_const_sub_mark(interp: &mut Interp, st: &mut VmState, code: &ByteCode, idx: u16) {
    op_push_const(st, code, idx);
    push_region(interp, code, st, Region::Sub(st.cur_site as u32));
}

/// Half-range immediate accepted by [`Value::from_imm`], wrapped as a value.
#[inline(always)]
fn imm_half(v: i64) -> Option<Value> {
    ((i64::MIN >> 1)..=(i64::MAX >> 1))
        .contains(&v)
        .then(|| Value::from_imm(v))
}

/// Push the result of a numeric binary operation.
#[inline]
fn push_num(st: &mut VmState, va: Value, vb: Value, op: char) -> Result<()> {
    let v = crate::types::expr_ops::numeric_binop(&va, &vb, op)?;
    push_ok(st, v)
}

#[inline(always)]
fn push_cmp(st: &mut VmState, a: &Value, b: &Value, cc: u8) -> Result<()> {
    push_ok(st, cmp_values(a, b, cc))
}

#[inline(always)]
fn slot_pair(interp: &mut Interp, code: &ByteCode, a: usize, b: usize) -> Result<(Value, Value)> {
    let va = slot_read_or_name(interp, code, a)?;
    let vb = slot_read_or_name(interp, code, b)?;
    Ok((va, vb))
}

#[inline(always)]
fn var_pair(interp: &mut Interp, code: &ByteCode, a: u16, b: u16) -> Result<(Value, Value)> {
    let va = var_read(interp, code, u32::from(a))?;
    let vb = var_read(interp, code, u32::from(b))?;
    Ok((va, vb))
}

/// `[SubMark, BeginCmd s]` — the argument-bracket entry.
#[inline]
fn op_sub_mark_begin_cmd(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    site: u32,
) -> Result<()> {
    region_then_cmd(interp, code, st, Region::Sub(st.cur_site as u32), site)
}

/// `[ExprMark, BeginCmd s, PushConst i]` — an expression operand's region
/// open, command site and name push.
#[inline]
fn op_expr_mark_begin_push_const(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    site: u32,
    idx: u16,
) -> Result<()> {
    region_then_cmd(interp, code, st, Region::Expr(st.cur_site as u32), site)
        .map(|_| op_push_const(st, code, idx))
}

/// `[LoadLocal a, PushInt k, Sub]` — slot minus immediate.
#[inline]
fn op_sub_slot_imm(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    a: u16,
    k: i64,
) -> Result<()> {
    if let Some(v) = interp
        .frame_slot_imm(a as usize)
        .and_then(|va| va.checked_sub(k))
        .and_then(imm_half)
    {
        st.stack.push(v);
        return Ok(());
    }
    let va = slot_read_or_name(interp, code, a as usize)?;
    push_num(st, va, Value::from_int(k), '-')
}

/// `[LoadLocal a, LoadLocal b, Sub]` — slot minus slot.
#[inline]
fn op_sub_slot_slot(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    a: u16,
    b: u16,
) -> Result<()> {
    slot_pair(interp, code, a as usize, b as usize).and_then(|(va, vb)| push_num(st, va, vb, '-'))
}

/// `[SubEnd, DynCall argc]` — close the bracket region, then dispatch the
/// bracket-result call (the `DynCall` arm's exact body; the site cache
/// keys on `st.pc - 1`, which now names this fused op — the first
/// execution backfills it, every later one hits).
#[inline]
fn sub_end_dispatch(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    argc: u16,
    full: fn(&mut Interp, &[Value]) -> Result<Value>,
) -> Result<()> {
    op_sub_end(interp, code, st);
    let from = st.stack.len() - argc as usize;
    st.collect_args_into_scratch(from);
    let v = dispatch_site(interp, st, full)?;
    st.stack.push(v);
    Ok(())
}

/// `[SubEnd, DynCall argc]` — close the bracket region, dispatch the result.
#[inline]
fn op_sub_end_dyn_call(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    argc: u16,
) -> Result<()> {
    sub_end_dispatch(interp, code, st, argc, dispatch_dynamic)
}
/// `[SubEnd, Call { cmd_id, argc }]` — the cached-builtin twin.
#[inline]
fn op_sub_end_call(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    argc: u16,
) -> Result<()> {
    sub_end_dispatch(interp, code, st, argc, dispatch_call)
}

/// `[SubEnd, Add]` — close the bracket region, then add.
#[inline]
fn op_sub_end_add(interp: &mut Interp, code: &ByteCode, st: &mut VmState) -> Result<()> {
    op_sub_end(interp, code, st);
    arith(st, '+')
}

/// Advance a foreach/lmap iterator by one iteration, bind it and optionally
/// open the next body region (the fused `Jump+ForeachNext` trampoline).
#[inline]
fn foreach_advance(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    info: u32,
    body: u32,
    close: bool,
) -> Result<()> {
    let info_ref = code.foreach_info(info).expect("foreach info index");
    let (idx, max) = st
        .foreaches
        .last()
        .map(|ff| (ff.idx + 1, ff.iters))
        .expect("foreach frame");
    if idx < max {
        interp.charge_step()?;
        if !close {
            crate::interp::dbgtrace::event("foreach_next", "");
        }
        st.foreaches.last_mut().unwrap().idx = idx;
        foreach_bind(interp, code, info_ref, st, idx)?;
        if close {
            let (framed, kind) = st
                .foreaches
                .last()
                .map(|ff| (ff.framed, ff.kind))
                .expect("foreach frame");
            let region = if framed {
                Region::BodyFramed(st.cur_site as u32, kind)
            } else {
                Region::Body(st.cur_site as u32)
            };
            push_region(interp, code, st, region);
        }
        st.pc = body as usize;
    }
    Ok(())
}

/// `[Jump(t), ForeachNext]` (trampoline) with the body-mark folded in:
/// normalize the region stack to the foreach's entry depth (the body-end
/// jump popped the body region; a compiled `continue` truncated the same
/// way through its loop frame), then the iterator advance/bind (the taken
/// edge owns [`op_foreach_next`]'s step charge) and the body region open —
/// `body` already points *past* the branch's `BODY_MARK`, which only the
/// first iteration (entered by `ForeachStart`'s fall-through) executes.
/// The region kind mirrors [`op_body_mark_framed`].
#[inline]
fn op_foreach_next_close(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    info: u32,
    body: u32,
) -> Result<()> {
    restore_region_owner(interp, st);
    foreach_advance(interp, code, st, info, body, true)
}

/// `IncrLocal`'s value, without the stack push — the fused
/// `IncrLocal + Pop` arm consumes it directly.
#[inline]
fn incr_local_value(interp: &mut Interp, code: &ByteCode, slot: u32, amount: i64) -> Result<Value> {
    let slot = slot as usize;
    // Same fallback ladder as IncrVar: slot fast path, then the name fast
    // path (degraded frames), then the real `incr`, which owns creation
    // and the exact errors.
    let name = || code.locals().get(slot).map(String::as_str).unwrap_or("");
    match interp.frame_slot_incr(slot, amount) {
        Some(v) => Ok(v),
        None => match interp.incr_var_fast(name(), amount) {
            Some(v) => {
                // incr_var_fast 成功 = 新值已落**权威存储**：ts 槽名走
                // ts 槽格（with_var_slot 的 ts 臂——unset 槽拉回后就地
                // 加，挂 pending 纪律由边界 flush 落全局），非槽名走
                // 全局格（该名本无槽）。此处**不得**再失效槽——原
                // `top_slot_invalidate_one` 假设「名路径 = 写全局」，
                // 对 ts 臂是错的（写的是槽，失效即丢新值、全局保 stale
                // ——for 循环条件读全局旧值 → 永不达界死循环，t4/tf2
                // 实证）。aliased 槽名时 incr_var_fast 的 ts 臂婉拒、
                // 全局臂落格，槽读本就绕 ts——失效同样多余。
                Ok(v)
            }
            None => incr_fallback(interp, name(), Value::from_int(amount)),
        },
    }
}

#[inline]
fn op_incr_local(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    slot: u32,
    amount: i64,
) -> Result<()> {
    push_res(st, incr_local_value(interp, code, slot, amount))
}

/// `incr <local> $<local>`（IncrLocalLocal）：数量槽读取与字面量形
/// 同阶梯——i64 快径槽内加，其余（非整型/Big/trace 帧/槽不适用）
/// cmd_incr 兜底持有（错误/创建/bignum 语义与分派版同形）。
fn incr_local_local_value(
    interp: &mut Interp,
    code: &ByteCode,
    slot: u32,
    amount_slot: u32,
) -> Result<Value> {
    let amount = load_local_value(interp, code, amount_slot)?;
    if let Some(crate::types::bignum::IntRep::I64(a)) = crate::types::bignum::int_rep(&amount) {
        if let Some(v) = interp.frame_slot_incr(slot as usize, a) {
            return Ok(v);
        }
    }
    let name = code
        .locals()
        .get(slot as usize)
        .map(String::as_str)
        .unwrap_or("");
    incr_fallback(interp, name, amount)
}

#[inline]
fn op_incr_local_local(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    slot: u32,
    amount_slot: u32,
) -> Result<()> {
    if let Some(v) = interp.frame_slot_incr_local(slot as usize, amount_slot as usize) {
        st.stack.push(v);
        return Ok(());
    }
    let v = incr_local_local_value(interp, code, slot, amount_slot)?;
    st.stack.push(v);
    Ok(())
}

// The fused [LoadLocal, LoadLocal/PushInt, ARITH-or-CMP] superinstructions'
// bodies (see the executor arm docs for the fallback contract).

#[inline]
fn op_add_slot_slot(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    a: u16,
    b: u16,
) -> Result<()> {
    if let Some(v) = interp
        .frame_slot_imm_pair(a as usize, b as usize)
        .and_then(|(va, vb)| va.checked_add(vb))
        .and_then(imm_half)
    {
        st.stack.push(v);
        return Ok(());
    }
    let va = slot_read_or_name(interp, code, a as usize)?;
    let vb = slot_read_or_name(interp, code, b as usize)?;
    push_num(st, va, vb, '+')
}

#[inline]
fn op_add_slot_imm(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    a: u16,
    k: i64,
) -> Result<()> {
    if let Some(v) = interp
        .frame_slot_imm(a as usize)
        .and_then(|va| va.checked_add(k))
        .and_then(imm_half)
    {
        st.stack.push(v);
        return Ok(());
    }
    let va = slot_read_or_name(interp, code, a as usize)?;
    push_num(st, va, Value::from_int(k), '+')
}

#[inline]
fn op_cmp_slot_slot(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    a: u16,
    b: u16,
    cc: u8,
) -> Result<()> {
    slot_pair(interp, code, a as usize, b as usize).and_then(|(va, vb)| push_cmp(st, &va, &vb, cc))
}

#[inline]
fn op_cmp_slot_imm(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    a: u16,
    k: i64,
    cc: u8,
) -> Result<()> {
    slot_read_or_name(interp, code, a as usize)
        .and_then(|va| push_cmp(st, &va, &Value::from_int(k), cc))
}

/// `LoadVar`'s read for the name-keyed superinstructions — the exact
/// `eval_var_ref` path (array references, link indirection, canonical
/// errors) the unfused window's `LoadVar` would take.
#[inline]
fn var_read(interp: &mut Interp, code: &ByteCode, idx: u32) -> Result<Value> {
    var_read_at(interp, code, idx, crate::interp::NO_VAR_SITE)
}

/// 站点化变量读（P2″）：`site` = 当前执行点位，透传到元素快径的基槽提示。
#[inline]
fn var_read_at(interp: &mut Interp, code: &ByteCode, idx: u32, site: u32) -> Result<Value> {
    let name = code.get_const(idx).unwrap_or("");
    if let Some(v) = interp.read_var_scalar_top(name) {
        return Ok(v.clone());
    }
    interp.eval_var_ref_at(name, site)
}

#[inline]
fn op_add_var_var(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    a: u16,
    b: u16,
) -> Result<()> {
    var_pair(interp, code, a, b).and_then(|(va, vb)| push_num(st, va, vb, '+'))
}
#[inline]
fn op_add_var_imm(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    a: u16,
    k: i64,
) -> Result<()> {
    var_read(interp, code, u32::from(a)).and_then(|va| push_num(st, va, Value::from_int(k), '+'))
}
#[inline]
fn op_cmp_var_var(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    a: u16,
    b: u16,
    cc: u8,
) -> Result<()> {
    var_pair(interp, code, a, b).and_then(|(va, vb)| push_cmp(st, &va, &vb, cc))
}
#[inline]
fn op_cmp_var_imm(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    a: u16,
    k: i64,
    cc: u8,
) -> Result<()> {
    var_read(interp, code, u32::from(a)).and_then(|va| push_cmp(st, &va, &Value::from_int(k), cc))
}

fn jump_cmp(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    va: &Value,
    vb: &Value,
    cc: u8,
    t: u32,
    want: bool,
) -> Result<()> {
    let cond = crate::types::expr_ops::cmp_bool(va, vb, cc);
    jump_if_bool(interp, code, st, cond, t, want, st.pc).map(|_| ())
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn op_cmp_vv_jump(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    a: u16,
    b: u16,
    cc: u8,
    t: u32,
    want: bool,
) -> Result<()> {
    var_pair(interp, code, a, b)
        .and_then(|(va, vb)| jump_cmp(interp, code, st, &va, &vb, cc, t, want))
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn op_cmp_vi_jump(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    a: u16,
    k: i64,
    cc: u8,
    t: u32,
    want: bool,
) -> Result<()> {
    var_read(interp, code, u32::from(a))
        .and_then(|va| jump_cmp(interp, code, st, &va, &Value::from_int(k), cc, t, want))
}

/// `lappend <name> <value>`'s shared body (the `LappendVar` arm and the
/// `LappendVarVar` fusion): the in-place append to the list the slot
/// holds, through `var_slot_fast` (its own guards own
/// traces/links/arrays/qualifiers), or the dispatched `cmd_lappend` with
/// the assembled arguments for creation, strict parse and exact errors.
/// Returns the command's result — the caller pushes it or discards it.
#[inline]
fn lappend_var_impl(
    interp: &mut Interp,
    code: &ByteCode,
    name_idx: u32,
    mut value: Value,
) -> Result<Value> {
    let name = code.get_const(name_idx).unwrap_or("");
    value.promote_if_region();
    // D1 步骤 1：with_var_slot（全局臂双写 arena + 镜像重放——闭包对
    // 被捕获的 value 取 clone，重放确定性成立）。
    if let Some(v) = interp.with_var_slot(name, |cell| {
        let items = cell.as_list_mut()?;
        items.push(value.clone());
        Some(cell.clone())
    }) {
        return Ok(v);
    }
    let args = [Value::from_str("lappend"), Value::from_str(name), value];
    // dispatch's builtin arm resets first (fresh error state); the
    // fallback owns its errors the same way.
    interp.error_state.set_err_code_raised(false);
    super::commands::list::cmd_lappend(interp, &args)
}

fn lappend_slot_fallback(
    interp: &mut Interp,
    code: &ByteCode,
    slot: usize,
    value: Value,
    reset_err: bool,
) -> Result<Value> {
    if interp.top_slots.is_some() {
        interp.top_flush();
        interp.top_invalidate();
    }
    let name = code.locals().get(slot).map(String::as_str).unwrap_or("");
    if reset_err {
        interp.error_state.set_err_code_raised(false);
    }
    let args = [Value::from_str("lappend"), Value::from_str(name), value];
    super::commands::list::cmd_lappend(interp, &args)
}

/// Fused `[LoadVar src, LappendVar dst, Pop]` — the name-keyed
/// `lappend <var> $value` statement: read the source, append, discard.
#[inline]
fn op_lappend_var_var(interp: &mut Interp, code: &ByteCode, src: u16, dst: u16) -> Result<()> {
    var_read(interp, code, u32::from(src))
        .and_then(|v| lappend_var_impl(interp, code, u32::from(dst), v))
        .map(|_| ())
}

/// Fused `[IncrVar idx, Pop]` — [`op_incr_var`]'s ladder with the
/// discarded result.
#[inline]
fn op_incr_var_pop(interp: &mut Interp, code: &ByteCode, idx: u16, amount: i64) -> Result<()> {
    let name = code.get_const(u32::from(idx)).unwrap_or("");
    if interp.incr_var_fast(name, amount).is_none() {
        let _ = incr_fallback(interp, name, Value::from_int(amount))?;
        if interp.top_slots.is_some() && has_ns_sep(name) {
            interp.top_flush();
            interp.top_invalidate();
        }
    }
    Ok(())
}

fn imm_cmp(a: i64, b: i64, cc: u8) -> bool {
    match cc {
        0 => a < b,
        1 => a > b,
        2 => a <= b,
        3 => a >= b,
        4 => a == b,
        _ => a != b,
    }
}

/// Fused `[CmpSlotSlot, JumpTrue/JumpFalse]`: the comparison branches
/// directly through [`jump_if_value`] — no boolean is materialized.  The
/// operand read replicates [`op_cmp_slot_slot`]'s exact fallback.  At
/// entry `st.pc` points one past this op — the index the pair's jump op
/// would have had — which is the `jump_pc` the backward-edge step charge
/// tests against; the not-taken path falls through to `jump_pc + 1`.
#[inline]
#[allow(clippy::too_many_arguments)] // interp/code/st + the op's five operands
fn op_cmp_ss_jump(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    a: u16,
    b: u16,
    cc: u8,
    t: u32,
    want: bool,
) -> Result<()> {
    if let Some((va, vb)) = interp.frame_slot_imm_pair(a as usize, b as usize) {
        return jump_if_bool(interp, code, st, imm_cmp(va, vb, cc), t, want, st.pc).map(|_| ());
    }
    slot_pair(interp, code, a as usize, b as usize)
        .and_then(|(va, vb)| jump_cmp(interp, code, st, &va, &vb, cc, t, want))
}

/// Fused `[CmpSlotImm, JumpTrue/JumpFalse]` — [`op_cmp_ss_jump`] with the
/// immediate operand.
#[inline]
#[allow(clippy::too_many_arguments)] // interp/code/st + the op's five operands
fn op_cmp_si_jump(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    a: u16,
    k: i64,
    cc: u8,
    t: u32,
    want: bool,
) -> Result<()> {
    if let Some(va) = interp.frame_slot_imm(a as usize) {
        return jump_if_bool(interp, code, st, imm_cmp(va, k, cc), t, want, st.pc).map(|_| ());
    }
    slot_read_or_name(interp, code, a as usize)
        .and_then(|va| jump_cmp(interp, code, st, &va, &Value::from_int(k), cc, t, want))
}

/// Fused `[LoadLocal src, LappendLocal dst, Pop]` — the `lappend <var>
/// $value` statement shape: same fast/fallback ladder as the pair (the
/// `LappendLocal` arm's take/append/restore fast path; the dispatched
/// `cmd_lappend` fallback with identical arguments otherwise), without
/// the stack round-trip or the discarded result.
#[inline]
fn op_lappend_slot_slot(interp: &mut Interp, code: &ByteCode, src: u16, dst: u16) -> Result<()> {
    let value = load_local_value(interp, code, u32::from(src))?;
    let dst = dst as usize;
    if !interp.lappend_slot_fast(dst, &value) {
        let _ = lappend_slot_fallback(interp, code, dst, value, true)?;
    }
    Ok(())
}

#[inline]
fn op_jump(interp: &mut Interp, st: &mut VmState, t: u32) -> Result<()> {
    op_jump_from(interp, st, t, st.pc - 1)
}
#[inline]
fn op_jump_raw(interp: &mut Interp, st: &mut VmState, t: u32) -> Result<()> {
    op_jump_raw_from(interp, st, t, st.pc - 1)
}

/// 无区域栈副作用的表达式内部跳转（`&&`/`||`/`?:` 代码生成）：不 pop_region、
/// 不把未取分支当 inline body 开启 Body region，只做布尔归约/跳转与回边计步。
#[inline]
fn op_jump_raw_from(interp: &mut Interp, st: &mut VmState, t: u32, jump_pc: usize) -> Result<()> {
    if i64::from(t) < (jump_pc + 1) as i64 {
        interp.charge_step()?;
    }
    st.pc = t as usize;
    Ok(())
}

#[inline]
fn op_jump_if_raw(interp: &mut Interp, st: &mut VmState, t: u32, want: bool) -> Result<()> {
    let v = st.pop_val();
    let cond = crate::types::expr_funcs::strict_bool(&v)?;
    if cond == want {
        op_jump_raw_from(interp, st, t, st.pc - 1)?;
    }
    Ok(())
}

/// [`op_jump`] with the jump's *original* op index supplied: a fused
/// loop-tail op compacts several ops into the head, and the backward-step
/// charge tests against where the jump op sits (`jump_pc + 1`), exactly as
/// the dispatched `Jump` did.
#[inline]
fn op_jump_from(interp: &mut Interp, st: &mut VmState, t: u32, jump_pc: usize) -> Result<()> {
    // Every inline body ends with a plain Jump — close its region and
    // restore the owning construct as the current command: the words/bodies
    // inside may have opened commands of their own (inlined brackets), and
    // the construct's remaining ops (a re-checked loop condition, the
    // result push) must attribute to the construct, not to the last inner
    // command.
    if let Some(region) = pop_region(interp, st) {
        st.cur_site = region.site();
    }
    // A1 step budget: backward jump = loop back-edge — pure control flow
    // (`while {1} {}`) dispatches zero commands, only the back-edge can
    // charge it.
    if i64::from(t) < (jump_pc + 1) as i64 {
        interp.charge_step()?;
    }
    st.pc = t as usize;
    Ok(())
}

/// The branch semantic shared by `JumpTrue`/`JumpFalse` and the fused
/// `[cmp, jcc]` superinstructions: branch on `v` directly, without the
/// stack round-trip the unfused pair performs.  `jump_pc` is the index of
/// the *jump op* being realised — the backward-edge step charge
/// (`op_jump`'s loop-back parity) tests against it exactly as the
/// dispatched `op_jump_if` did with `st.pc == jump_pc + 1`.  Returns
/// whether the branch was taken; a not-taken branch leaves `st.pc`
/// untouched (callers fall through past the consumed jump) and opens the
/// construct's body region, exactly as the stack round-trip would.
#[inline]
fn jump_if_value(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    v: &Value,
    t: u32,
    want: bool,
    jump_pc: usize,
) -> Result<bool> {
    jump_if_bool(
        interp,
        code,
        st,
        crate::types::expr_funcs::strict_bool(v)?,
        t,
        want,
        jump_pc,
    )
}

/// [`jump_if_value`] for a caller that already holds the truth value (the
/// fused comparison branches compute it directly —
/// [`crate::types::expr_ops::cmp_bool`] — instead of materializing a
/// boolean `Value` and re-coercing it).
#[inline]
fn jump_if_bool(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    cond: bool,
    t: u32,
    want: bool,
    jump_pc: usize,
) -> Result<bool> {
    if cond == want {
        if (t as i64) < (jump_pc + 1) as i64 {
            interp.charge_step()?;
        }
        st.pc = t as usize;
        Ok(true)
    } else {
        // Not taken → entering an inline body of the current command's
        // construct.
        push_region(interp, code, st, Region::Body(st.cur_site as u32));
        Ok(false)
    }
}

#[inline]
fn op_jump_if(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    t: u32,
    want: bool,
) -> Result<()> {
    let v = st.pop_val();
    // The dispatch incremented past the jump op: its own index is
    // `st.pc - 1`.
    jump_if_value(interp, code, st, &v, t, want, st.pc - 1)?;
    Ok(())
}

#[inline]
fn op_loop_enter(st: &mut VmState, cont: u32, brk: u32) {
    let frame = LoopFrame {
        cont,
        brk,
        cond_start: 0,
        cond_end: 0,
        bodies_len: st.bodies.len(),
        stack_len: st.stack.len(),
        owner: st.cur_site,
    };
    st.loops.push(frame);
}

fn pop_foreach_list(interp: &mut Interp, st: &mut VmState) -> Result<ForeachList> {
    let v = st.pop_val();
    if let Some(s) = v.series() {
        Ok(ForeachList::Series(s))
    } else if v.concat_rep().is_some() {
        Ok(ForeachList::Concat(v))
    } else if v.as_list_ref().is_some() {
        Ok(ForeachList::Rep(v))
    } else {
        Ok(ForeachList::Owned(super::commands::list::strict_list(
            interp, &v,
        )?))
    }
}

#[inline]
fn op_foreach_start(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    info: u32,
    next: u32,
    end: u32,
) -> Result<()> {
    let info_ref = code.foreach_info(info).expect("foreach info index");
    let ngroups = info_ref.groups.len();
    let mut lists = Vec::with_capacity(ngroups);
    for _ in 0..ngroups {
        lists.push(pop_foreach_list(interp, st)?);
    }
    lists.reverse();
    let max = info_ref
        .groups
        .iter()
        .zip(&lists)
        .map(|(g, l)| l.len().div_ceil(g.len().max(1)))
        .max()
        .unwrap_or(0);
    let collected = info_ref.lmap.then(Vec::new);
    let kind = if info_ref.lmap { 1 } else { 0 };
    st.foreaches.push(ForeachFrame {
        lists,
        idx: 0,
        iters: max,
        collected,
        framed: info_ref.framed,
        lmap: info_ref.lmap,
        kind,
        dyn_names: None,
    });
    // The loop frame rides the ordinary machinery: compiled Break/Continue
    // and error-form signals route through it.
    op_loop_enter(st, next, end);
    if max == 0 {
        st.pc = end as usize;
    } else {
        foreach_bind(interp, code, info_ref, st, 0)?;
    }
    Ok(())
}

#[inline]
fn op_foreach_next(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    info: u32,
    body: u32,
) -> Result<()> {
    foreach_advance(interp, code, st, info, body, false)
}

/// Compiled `dict for {k v} dictionary body`: strict dict parse + snapshot
/// in insertion order, then the same inline our-loop machinery as foreach
/// (kind 2 for body/loop-variable framed labels; result always empty).
fn op_dict_for_start(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    info: u32,
    next: u32,
    end: u32,
) -> Result<()> {
    let info_ref = code.foreach_info(info).expect("dict for info index");
    let dict_val = st.pop_val();
    let dyn_names = if info_ref.groups.is_empty() {
        // Dynamic varlist shape: stack carries varlist below the dict
        // word (left-to-right command word substitution).  Validate the
        // two-variable-name list before parsing the dictionary, matching
        // the runtime `dict for` command's error precedence.
        let vars_val = st.pop_val();
        let (key_var, val_var) = crate::interp::commands::dict::dict_two_vars(
            interp,
            &vars_val,
            crate::interp::error_code::TCL_SYNTAX_DICT_FOR,
        )?;
        Some((key_var, val_var))
    } else {
        None
    };
    let entries = crate::interp::commands::dict::parse_dict(interp, &dict_val)?;
    let mut flat: Vec<Value> = Vec::with_capacity(entries.len() * 2);
    for (k, v) in entries {
        flat.push(Value::from_str(&k));
        flat.push(v);
    }
    let max = flat.len() / 2;
    let lists = vec![ForeachList::Owned(flat)];
    st.foreaches.push(ForeachFrame {
        lists,
        idx: 0,
        iters: max,
        collected: None,
        framed: info_ref.framed,
        lmap: false,
        kind: 2,
        dyn_names,
    });
    op_loop_enter(st, next, end);
    if max == 0 {
        st.pc = end as usize;
    } else {
        foreach_bind(interp, code, info_ref, st, 0)?;
    }
    Ok(())
}

#[inline]
fn op_foreach_collect(st: &mut VmState) {
    let v = st.pop_val();
    if let Some(ff) = st.foreaches.last_mut() {
        if let Some(c) = &mut ff.collected {
            c.push(v);
        }
    }
}

#[inline]
fn op_foreach_end(st: &mut VmState) {
    st.loops.pop();
    let ff = st.foreaches.pop();
    let v = match ff.and_then(|f| f.collected) {
        Some(c) => Value::from_list(&c),
        None => Value::empty(),
    };
    st.stack.push(v);
}

/// Shared loop-control transfer for compiled `break`/`continue`.
fn loop_escape_error(is_break: bool) -> Error {
    if is_break {
        Error::brk()
    } else {
        Error::cont()
    }
}

#[inline]
fn loop_transfer(interp: &mut Interp, st: &mut VmState, is_break: bool) -> Result<()> {
    // A folded control op raised inside a loop condition escapes the loop.
    if cond_signal_escape(st) {
        return Err(loop_escape_error(is_break));
    }
    // Redefined control command: dispatch by name so the redefinition wins.
    if interp.cmd.loopctl_redefined {
        let word = if is_break { "break" } else { "continue" };
        interp.dispatch_values(&[Value::from_str(word)])?;
    }
    let target = st.loops.last().map(|l| {
        let pc = if is_break { l.brk } else { l.cont };
        (l.bodies_len, l.stack_len, l.owner, pc)
    });
    let Some((bodies_len, stack_len, owner, pc)) = target else {
        return Err(loop_escape_error(is_break));
    };
    truncate_regions(interp, st, bodies_len);
    st.stack.truncate(stack_len);
    st.cur_site = owner;
    if pc < st.pc as u32 {
        interp.charge_step()?;
    }
    st.pc = pc as usize;
    Ok(())
}

#[inline]
fn op_break(interp: &mut Interp, st: &mut VmState) -> Result<()> {
    loop_transfer(interp, st, true)
}

/// X13/for-6.17：条件域外传判定——区域栈在**最内层循环** base 之上
/// 出现 Cond 区 = 信号发自条件（或其内嵌套域），调用方截场外传。
#[inline]
fn cond_in_range(l: &LoopFrame, pc: usize) -> bool {
    l.cond_start != 0 && pc >= l.cond_start as usize && pc < l.cond_end as usize
}

/// X13/for-6.17：条件域外传判定（**pc 范围法**）——st.pc 已越过触发
/// op 一格；触发点 = st.pc - 1 落在条件域 [cond_start, cond_end) 内
/// （end = JumpFalse 之后一处，覆盖条件全部 op 与条件跳转）。
#[inline]
fn cond_signal_escape(st: &VmState) -> bool {
    st.loops
        .last()
        .is_some_and(|l| cond_in_range(l, st.pc.wrapping_sub(1)))
}

#[inline]
fn op_continue(interp: &mut Interp, st: &mut VmState) -> Result<()> {
    loop_transfer(interp, st, false)
}

/// 把惰性 `op_begin_cmd` 挂起的站点信息同步到 `interp.cur_cmd_*`
/// （仅在分派 `exec_op`/`DynCall`、变量 trace 在席、epoch 回退或错误
/// 路径触发——热循环内联算术/比较/槽变量 op 零站点写入）。
#[inline]
fn sync_interp_site(interp: &mut Interp, code: &ByteCode, st: &mut VmState) {
    let idx = st.pending_site;
    if sync_interp_site_lines(interp, code, st) {
        interp.cur_cmd_word_srcs = super::util::WordSrcs::from_slice(&code.sites[idx].word_srcs);
    }
}

/// X15/info-frame 轻量行同步（2026-12-07 拆分）：行字段 4 个 int 写
/// （无分配——`WordSrcs` 物化只在全量同步臂）——每命令分派一次，
/// call_proc 调用点快照（`-1` line 律）与 def 面锚定捕获同源取真。
/// 返回 true = 本次消费了 pending_site（调用方补词源同步）。
#[inline]
fn sync_interp_site_lines(interp: &mut Interp, code: &ByteCode, st: &mut VmState) -> bool {
    let idx = st.pending_site;
    if idx == usize::MAX {
        return false;
    }
    let site = &code.sites[idx];
    interp.cur_cmd_text = site.text;
    interp.cur_cmd_line = site.line_rel as usize;
    interp.line_offset = st.entry_offset + site.line_delta as usize;
    interp.cur_cmd_line_abs = st.entry_offset + site.line as usize;
    // X15 词级行增量基线（命令头偏移 + 单元绝对行）。
    interp.cur_cmd_base_pos = site.text.start as usize;
    interp.cur_cmd_base_line = st.entry_offset + site.line as usize;
    st.pending_site = usize::MAX;
    true
}

#[inline(always)]
fn op_begin_cmd(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    site_idx: u32,
) -> Result<()> {
    if !st.guard_ok {
        // Physical-stack safety only; the Tcl `numLevels` limit is owned by
        // the command dispatch entry (`enter_command_level`), not by a
        // per-op call_depth comparison.
        interp.stack_guard()?;
        st.guard_ok = true;
    }
    // 只有可数命令才累计 cmd_count（内联编译的 for 头/起始脚本等
    // count_cmd=false——oracle tclsh INST_START_CMD 账）。limit 检查
    // 移至命令实际分派完成后的 dispatch 后置点（oracle NRCommand
    // post-command 律）与 64-instruction 节拍（exec_inner），不在
    // 命令执行前预检——否则回调触发早一命令（interp-34.4/34.7）。
    if code
        .sites
        .get(site_idx as usize)
        .map_or(true, |s| s.count_cmd)
    {
        interp.cmd_count += 1;
    }
    // 删除后武装查（oracle TEBC checkInterp 非局部返回再武装 +
    // TclInterpReady 的 DELETED 律，γ2 批 18.7-18.10）：别名/interp
    // eval 回程落在已删 interp 后武装，**下一命令分派**见位即断
    // IDELETE——脚本恰以该命令收尾则不查（16.0 = 0 {}）。
    if interp.sub.deleted_check_armed {
        interp.sub.deleted_check_armed = false;
        if interp.sub.deleted {
            crate::interp::commands::list::set_error_code(
                interp,
                "TCL IDELETE {attempt to call eval in deleted interpreter}",
            );
            return Err(Error::runtime(
                "attempt to call eval in deleted interpreter",
                crate::error::ErrorCode::Generic,
            ));
        }
    }
    st.cur_site = site_idx as usize;
    st.pending_site = site_idx as usize;
    if interp.debug.n_trace_hosts != 0 {
        sync_interp_site(interp, code, st);
    }
    Ok(())
}

#[inline]
fn op_body_mark_framed(interp: &mut Interp, code: &ByteCode, st: &mut VmState) {
    // The compiler only emits this op for framed units, so `framed` is
    // known true here — the loop kind is the only per-iteration input.
    let kind = st.foreaches.last().map(|ff| ff.kind).unwrap_or(0);
    push_region(
        interp,
        code,
        st,
        Region::BodyFramed(st.cur_site as u32, kind),
    );
}

#[inline]
fn op_sub_end(interp: &mut Interp, code: &ByteCode, st: &mut VmState) {
    crate::interp::dbgtrace::event("sub_end", "");
    // Close the bracket region and restore its owning command as current:
    // the bracket's inner commands clobbered cur_site, and the owner's
    // remaining words / its own dispatch must attribute to the owner (e.g.
    // `nosuch [list a]` logs `"nosuch [list a]"`, not `"list a"`).
    if let Some(region) = pop_region(interp, st) {
        st.cur_site = region.site();
        // X15/info-frame（owner 不变式，2026-12-07）：内层括号命令的分
        // 派同步消费 pending_site——owner 其后的词求值/自身分派（def 锚
        // 定捕获、call_proc 调用点行快照的源）必须见 owner 站点。重挂
        // + 即时同步（int 写 + 词源胖指针复制，零分配）。
        st.pending_site = st.cur_site;
        sync_interp_site(interp, code, st);
    }
}

#[inline]
fn op_load_var(interp: &mut Interp, code: &ByteCode, st: &mut VmState, idx: u32) -> Result<()> {
    push_res(st, var_read_at(interp, code, idx, st.pc as u32))
}

/// 诊断门（RTCL_CONCAT_DBG）进程级缓存——原形每次 concat 一发
/// `env::var_os`（走一遍 environ），大循环面（k$i/v$i 每迭代两发）
/// 在剖析里占 ~3.6%。进程内 env 不变，OnceLock 同 RTCL_DIAG 形。
#[inline]
fn concat_dbg_enabled() -> bool {
    static CONCAT_DBG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CONCAT_DBG.get_or_init(|| std::env::var_os("RTCL_CONCAT_DBG").is_some())
}

/// Reverse the top `n` operand values (tclsh's compiled mathop REVERSE).
#[inline]
fn op_reverse(st: &mut VmState, n: u16) {
    let n = n as usize;
    if n > 1 && n <= st.stack.len() {
        let from = st.stack.len() - n;
        st.stack[from..].reverse();
    }
}

#[inline]
fn op_concat(st: &mut VmState, n: u16) {
    let n = n as usize;
    let from = st.stack.len() - n;
    if concat_dbg_enabled() {
        let pieces: Vec<String> = st.stack[from..]
            .iter()
            .map(|v| format!("{:?}", v.as_str()))
            .collect();
        eprintln!("[dbg-concat] n={} from={} pieces={:?}", n, from, pieces);
    }
    let out = Value::concat_values(&st.stack[from..]);
    st.stack.truncate(from);
    st.stack.push(out);
}

#[inline]
fn op_int_mod(st: &mut VmState) -> Result<()> {
    let b = st.pop_val();
    let a = st.pop_val();
    let v = crate::types::expr_ops::int_mod(&a, &b)?;
    st.stack.push(v);
    Ok(())
}

fn call_op(
    interp: &mut Interp,
    st: &mut VmState,
    argc: usize,
    expanded: bool,
    full: fn(&mut Interp, &[Value]) -> Result<Value>,
) -> Result<()> {
    let base = if expanded {
        let base = st.expand_base;
        st.expand_base = st.expand_base_stack.pop().unwrap_or(0);
        base
    } else {
        if argc > st.stack.len() {
            return Err(Error::runtime(
                "stack underflow",
                crate::error::ErrorCode::Generic,
            ));
        }
        st.stack.len() - argc
    };
    st.collect_args_into_scratch(base);
    let v = if expanded && st.scratch.is_empty() {
        Value::empty()
    } else {
        dispatch_site(interp, st, full)?
    };
    st.stack.push(v);
    Ok(())
}

fn eval_expr_op(interp: &mut Interp, st: &mut VmState, cond: bool) -> Result<()> {
    let expr = st.pop_val();
    let r = if cond {
        interp.eval_expr_cond(expr.as_str())
    } else {
        interp.eval_expr(expr.as_str())
    };
    push_res(st, r)
}

/// Execute one instruction.  Errors carry the same shape the tree-walk
/// would produce for the same operation; the caller classifies them into
/// errorInfo frames.
fn exec_op(interp: &mut Interp, code: &ByteCode, op: &OpCode, st: &mut VmState) -> Result<()> {
    // 语句窗口族分派：枚举尾段连续 tag 的范围预检，先于主 match——
    // 主 match 保持与基线逐字节同形（决策树不被改写，热径零漂移）。
    // exec_op 只接热径未覆盖的 op（微基准热循环全程不进此函数），
    // 预检的 1-2 条比较在冷径上可忽略。
    if matches!(
        op,
        OpCode::IncrVarStack(_)
            | OpCode::SubEndIncrVarStack(_)
            | OpCode::IncrLocalStack(_)
            | OpCode::SubEndIncrLocalStack(_)
    ) {
        interp.exec_window_stmt(code, st, op)?;
        return Ok(());
    }
    match op {
        OpCode::PushFloat(f) => st.stack.push(crate::types::expr_funcs::float_value(*f)),
        OpCode::Reverse(n) => op_reverse(st, *n),
        OpCode::LappendLocal(slot) => {
            let slot = *slot as usize;
            let value = st.pop_val();
            if interp.lappend_slot_fast(slot, &value) {
                let result = interp.frame_slot_value(slot).unwrap_or_else(Value::empty);
                st.stack.push(result);
            } else {
                let v = lappend_slot_fallback(interp, code, slot, value, false)?;
                st.stack.push(v);
            }
        }
        OpCode::LappendVar(name_idx) => {
            // Fast path: append in place to the slot's list (cmd_lappend's
            // own fast body, minus the arg assembly + command prologue).
            // var_slot_fast owns every guard (traces, links, arrays, ns
            // qualifiers); anything else runs the full command (creation,
            // strict parse, exact errors).
            let value = st.pop_val();
            let v = lappend_var_impl(interp, code, *name_idx, value)?;
            st.stack.push(v);
        }
        OpCode::ExpandMark => {
            st.expand_base_stack.push(st.expand_base);
            st.expand_base = st.stack.len();
        }
        OpCode::ExpandList => {
            let v = st.pop_val();
            let items = v.as_list_strict().map_err(|e| {
                super::commands::list::set_error_code(interp, e.code);
                Error::Msg(e.message)
            })?;
            st.stack.extend(items);
        }
        OpCode::Call { argc, .. } => call_op(interp, st, *argc as usize, false, dispatch_call)?,
        OpCode::CallExpand { .. } => call_op(interp, st, 0, true, dispatch_call)?,
        OpCode::DynCall { argc } => call_op(interp, st, *argc as usize, false, dispatch_dynamic)?,
        OpCode::DynCallExpand { .. } => call_op(interp, st, 0, true, dispatch_dynamic)?,
        OpCode::EvalScript => {
            let script = st.pop_val();
            // TIP #280: `Compiler::emit_eval_script_at` stamps the exact
            // 1-based line (physical `\n` + `cl_locs`) of `[...]` onto this
            // `EvalScript` op in `code.line_map` and attaches any sliced
            // continuation offsets directly onto the `script` constant Value.
            // Works uniformly for whole-word `[...]`, `return [...]`, and
            // `[...]` embedded in quoted/array-index `Word::Concat` words.
            let saved_offset = interp.line_offset;
            let op_line = code.line_at(st.pc.saturating_sub(1)) as usize;
            let base = if op_line > 0 {
                st.entry_offset + op_line
            } else {
                interp.cur_cmd_line_abs.max(1)
            };
            interp.line_offset = base.saturating_sub(1);
            let sub_cl = script.cl_locs();
            // A nested eval of bracket text nests native frames without a
            // proc call: one level of the nesting budget.
            interp.enter_nested()?;
            let nested = interp.eval_bracket_with_cl(script.as_str(), sub_cl);
            interp.leave_nested();
            interp.line_offset = saved_offset;
            let v = nested.map_err(|e| {
                interp.error_state.set_err_from_subst(true);
                e
            })?;
            st.stack.push(v);
        }
        OpCode::SubstBracket(target) => {
            let script = st.pop_val();
            let saved_offset = interp.line_offset;
            let op_line = code.line_at(st.pc.saturating_sub(1)) as usize;
            let base = if op_line > 0 {
                st.entry_offset + op_line
            } else {
                interp.cur_cmd_line_abs.max(1)
            };
            interp.line_offset = base.saturating_sub(1);
            let sub_cl = script.cl_locs();
            interp.enter_nested()?;
            let nested = interp.eval_bracket_with_cl(script.as_str(), sub_cl);
            interp.leave_nested();
            interp.line_offset = saved_offset;
            match nested {
                Ok(v) => st.stack.push(v),
                Err(Error::ControlFlow {
                    kind: crate::error::ControlFlow::Return,
                    value,
                    ..
                }) => st.stack.push(value.unwrap_or_else(Value::empty)),
                Err(Error::ControlFlow {
                    kind: crate::error::ControlFlow::Break,
                    ..
                }) => {
                    st.pc = *target as usize;
                }
                Err(Error::ControlFlow {
                    kind: crate::error::ControlFlow::Continue,
                    ..
                }) => st.stack.push(Value::empty()),
                Err(e) => {
                    interp.error_state.set_err_from_subst(true);
                    return Err(e);
                }
            }
        }
        OpCode::LoadVarDyn => {
            let name = st.pop_val();
            let v = interp.eval_var_ref_at(name.as_str(), st.pc as u32)?;
            st.stack.push(v);
        }
        OpCode::SubstError => {
            let msg = st.pop_val();
            return Err(Error::Msg(msg.as_str().to_string()));
        }
        OpCode::SubstIndexBracket(ret, brk, unwind) => {
            let script = st.pop_val();
            let saved_offset = interp.line_offset;
            let op_line = code.line_at(st.pc.saturating_sub(1)) as usize;
            let base = if op_line > 0 {
                st.entry_offset + op_line
            } else {
                interp.cur_cmd_line_abs.max(1)
            };
            interp.line_offset = base.saturating_sub(1);
            let sub_cl = script.cl_locs();
            interp.enter_nested()?;
            let nested = interp.eval_bracket_with_cl(script.as_str(), sub_cl);
            interp.leave_nested();
            interp.line_offset = saved_offset;
            let unwind = *unwind as usize;
            let abort_to_accum = |st: &mut VmState| {
                let keep = st.stack.len().saturating_sub(unwind);
                st.stack.truncate(keep);
            };
            match nested {
                Ok(v) => st.stack.push(v),
                Err(Error::ControlFlow {
                    kind: crate::error::ControlFlow::Return,
                    value,
                    ..
                }) => {
                    abort_to_accum(st);
                    st.stack.push(value.unwrap_or_else(Value::empty));
                    st.pc = *ret as usize;
                }
                Err(Error::ControlFlow {
                    kind: crate::error::ControlFlow::Break,
                    ..
                }) => {
                    abort_to_accum(st);
                    st.pc = *brk as usize;
                }
                Err(Error::ControlFlow {
                    kind: crate::error::ControlFlow::Continue,
                    ..
                }) => {
                    abort_to_accum(st);
                    st.stack.push(Value::empty());
                    st.pc = *ret as usize;
                }
                Err(e) => {
                    interp.error_state.set_err_from_subst(true);
                    return Err(e);
                }
            }
        }
        OpCode::ExprSyntaxError => {
            let expr = st.pop_val();
            let text = expr.as_str().to_string();
            let msg = crate::types::expr::expr_parser_rewrite_error(&text)
                .or_else(|| {
                    crate::types::expr_check::check_expr_with_options(&text, interp.raw_strings())
                        .err()
                })
                .unwrap_or_else(|| {
                    format!(
                        "expression nested more than {} levels",
                        rtcl_parser::expr_compile::EXPR_NEST_LIMIT
                    )
                });
            crate::types::expr::apply_expr_syntax_error(interp, &text, &msg);
            return Err(Error::Msg(msg));
        }
        OpCode::EvalExprCond => eval_expr_op(interp, st, true)?,
        OpCode::ExprFoldError(op, a, b) => op_expr_fold_error(interp, code, st, *op, *a, *b)?,
        OpCode::EvalExpr => eval_expr_op(interp, st, false)?,
        OpCode::SubMarkBeginCmd(site) => op_sub_mark_begin_cmd(interp, code, st, *site)?,
        OpCode::ExprMarkBeginPushConst(site, idx) => {
            op_expr_mark_begin_push_const(interp, code, st, *site, *idx)?
        }
        OpCode::SubSlotSlot(a, b) => op_sub_slot_slot(interp, code, st, *a, *b)?,
        OpCode::SubEndCall { argc, .. } => op_sub_end_call(interp, code, st, *argc)?,
        OpCode::SubEndAdd => op_sub_end_add(interp, code, st)?,
        OpCode::Pow => {
            let b = st.pop_val();
            let a = st.pop_val();
            let v = crate::types::expr_ops::op_pow(a, b)?;
            st.stack.push(v);
        }
        OpCode::Not => unary(st, crate::types::expr_ops::op_not)?,
        OpCode::BitNot => unary(st, crate::types::expr_ops::op_bitnot)?,
        OpCode::BitAnd => bits(st, '&')?,
        OpCode::BitOr => bits(st, '|')?,
        OpCode::BitXor => bits(st, '^')?,
        OpCode::Shl => shift(st, true)?,
        OpCode::Shr => shift(st, false)?,
        OpCode::Over { depth } => {
            let d = *depth as usize;
            if d >= st.stack.len() {
                return Err(Error::runtime(
                    "stack underflow",
                    crate::error::ErrorCode::Generic,
                ));
            }
            let v = st.stack[st.stack.len() - 1 - d].clone();
            st.stack.push(v);
        }
        OpCode::Swap => {
            let n = st.stack.len();
            if n < 2 {
                return Err(Error::runtime(
                    "stack underflow",
                    crate::error::ErrorCode::Generic,
                ));
            }
            st.stack.swap(n - 1, n - 2);
        }
        OpCode::CheckStack => {
            if st.stack.len() > 1 {
                return Err(Error::runtime(
                    format!(
                        "stack is unbalanced on exit from the code (depth={})",
                        st.stack.len()
                    ),
                    crate::error::ErrorCode::Generic,
                ));
            }
        }
        OpCode::CatchStart(handler) => {
            st.asm_catches.push((*handler, st.stack.len()));
        }
        OpCode::CatchEnd => {
            st.asm_catches.pop();
        }
        OpCode::ExtCall { ext_id, argc } => {
            let argc = *argc as usize;
            if argc > st.stack.len() {
                return Err(Error::runtime(
                    "stack underflow",
                    crate::error::ErrorCode::Generic,
                ));
            }
            let base = st.stack.len() - argc;
            st.collect_args_into_scratch(base);
            interp.charge_step()?;
            let result = bracket_command(interp, false, |interp| {
                interp.call_ext_dispatch(*ext_id, &st.scratch)
            })?;
            st.scratch.clear();
            st.stack.push(result);
        }
        _ => {
            return Err(Error::runtime(
                "bytecode op not supported by the interpreter executor",
                crate::error::ErrorCode::Generic,
            ));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Inline foreach helpers
// ---------------------------------------------------------------------------

/// Bind iteration `idx`'s values of every group: the slot when the
/// current frame still holds one for the target (unset cells recreate —
/// tclsh clears the compiledLocal's Var, the table entry stays), the
/// name-keyed `set_var` otherwise (degraded frames, qualified/array
/// names, statics).  Compiled-context var-write failures are PLAIN — no
/// `(setting foreach loop variable)` decoration — but ::errorCode still
/// installs TCL WRITE VARNAME and the error still appends the enclosing
/// command's harness frame through the ordinary op-error path (probed
/// tclsh 8.6.17: `can't set "a": …` + `while executing "foreach …"` +
/// `(procedure "p" line N)`).
fn foreach_bind(
    interp: &mut Interp,
    code: &ByteCode,
    info: &rtcl_parser::bytecode::ForeachInfo,
    st: &VmState,
    idx: usize,
) -> Result<()> {
    let ff = st.foreaches.last().expect("foreach frame");
    let loop_kind = ff.kind;
    // Dynamic `dict for $vars` shape: groups is empty and the runtime
    // parsed names live on the loop frame.  Bind by name (same error
    // decoration as the name fallback below) for each key/value pair.
    if info.groups.is_empty() && loop_kind == 2 {
        let (dyn_names, k, v) = {
            let ff = st.foreaches.last().expect("foreach frame");
            let names = ff.dyn_names.clone();
            let list = ff.lists.first();
            let k = list
                .and_then(|l| l.get(idx * 2))
                .unwrap_or_else(Value::empty);
            let v = list
                .and_then(|l| l.get(idx * 2 + 1))
                .unwrap_or_else(Value::empty);
            (names, k, v)
        };
        if let Some((key_var, val_var)) = dyn_names {
            for (name, val) in [(key_var, k), (val_var, v)] {
                if let Err(e) = interp.set_var(&name, val) {
                    if interp.err_is_error(&e) {
                        super::commands::list::set_error_code(interp, ec::TCL_WRITE_VARNAME);
                        if info.framed {
                            if interp.error_state.info_is_none() {
                                interp.error_state.set_err_info(Some(e.message_text()));
                            }
                            if let Some(info_s) = interp.error_state.info_mut() {
                                let _ = write!(
                                    info_s,
                                    "\n    (setting dict for loop variable \"{}\")",
                                    name
                                );
                            }
                        }
                    }
                    return Err(e);
                }
            }
        }
        return Ok(());
    }
    // The dominant shape — one group, one variable, slot target — binds
    // through the frame slot directly, skipping the nested iteration (and
    // the empty-singleton's thread-local lookup, which only the
    // out-of-range branches need).
    if let [g] = info.groups.as_slice() {
        if let [t] = g.as_slice() {
            if let (Some(slot), [list]) = (t.slot, ff.lists.as_slice()) {
                let v = list.get(idx).unwrap_or_else(Value::empty);
                if interp.frame_slot_write(slot as usize, &v) {
                    return Ok(());
                }
            }
        }
    }
    // Out-of-range targets (multi-group lists of uneven length) bind the
    // empty value — one shared instance per bind, not per variable.
    let empty = Value::empty();
    for (g, list) in info.groups.iter().zip(&ff.lists) {
        let n = g.len();
        for (vi, t) in g.iter().enumerate() {
            let v: Value = list.get(idx * n + vi).unwrap_or_else(|| empty.clone());
            match t.slot {
                Some(s) if interp.frame_slot_write(s as usize, &v) => {}
                _ => {
                    let name = code.get_const(t.name_idx).unwrap_or("");
                    if let Err(e) = interp.set_var(name, v.clone()) {
                        if interp.err_is_error(&e) {
                            super::commands::list::set_error_code(interp, ec::TCL_WRITE_VARNAME);
                            if info.framed {
                                let what = match loop_kind {
                                    2 => "dict for",
                                    1 => "lmap",
                                    _ => "foreach",
                                };
                                if interp.error_state.info_is_none() {
                                    interp.error_state.set_err_info(Some(e.message_text()));
                                }
                                if let Some(info_s) = interp.error_state.info_mut() {
                                    let _ = write!(
                                        info_s,
                                        "\n    (setting {} loop variable \"{}\")",
                                        what, name
                                    );
                                }
                            }
                        }
                        return Err(e);
                    }
                }
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Dispatch helpers
// ---------------------------------------------------------------------------

/// `Call` — a known built-in.  The resolution cache already holds the
/// winner `dispatch_values`'s full chain would produce for this exact
/// invocation name (a proc/ensemble/import shadowing the builtin simply
/// caches a different variant or nothing), so a cached `Builtin` IS the
/// Dispatch `st.scratch` for the call op at `st.pc - 1`: through the
/// unit's call-site token when it is still valid, else the full resolver
/// `full` — then backfill the token from what the full path cached.
///
/// The token is the fib profile's missing tclsh step: every compiled
/// `Call`/`DynCall` paid `cmd_cache_get` inside `dispatch_call` AND again
/// inside `dispatch_values` (two Fx hash probes) plus the
/// `dispatch_dynamic`/`exec_step_begin` layers before `call_proc`.  A
/// valid token skips all of it: the builtin fn / proc key sits on the op
/// (indexed by op pc, no hashing), gated by the command-table generation,
/// the invocation name, and the resolving namespace — the exact key
/// `cmd_cache` uses.  Ensemble/unknown/unresolved names never cache, so
/// they keep the full path (as before); execution traces route through
/// `dispatch_dynamic`'s bracketing.
/// 命令实际分派后的 interp limit post-check（oracle NRCommand 律：
/// `result == TCL_OK && TclLimitReady` → Tcl_LimitCheck）。只挂在真正
/// 命令分派出口；内联编译 op 不经过此（oracle 内联 op 亦只靠
/// ASYNC_CHECK_COUNT 节拍）。
#[inline]
fn limit_post_dispatch(interp: &mut Interp, r: Result<Value>) -> Result<Value> {
    if r.is_ok() && interp.resource_limits.active != 0 && interp.resource_limits_ready() {
        interp.resource_limit_check()?;
    }
    r
}

/// Run a dispatched body under the common depth/region/limit brackets.
#[inline]
pub fn bracket_command(
    interp: &mut Interp,
    skip_level: bool,
    f: impl FnOnce(&mut Interp) -> Result<Value>,
) -> Result<Value> {
    if !skip_level {
        interp.enter_command_level()?;
    }
    crate::region::region_frame_enter();
    let r = crate::region::funnel_settle(f(interp));
    if !skip_level {
        interp.leave_command_level();
    }
    limit_post_dispatch(interp, r)
}

fn invoke_builtin_dispatch(
    interp: &mut Interp,
    name: &str,
    args: &[Value],
    f: crate::command::CommandFunc,
    reset_err: bool,
) -> Result<Value> {
    if reset_err {
        interp.error_state.set_err_code_raised(false);
    }
    interp.note_builtin_ensemble_cmd_count(name, args.len());
    let skip_level = interp.inline_builtin_level_skip(f, args);
    bracket_command(interp, skip_level, |interp| {
        let counted = dispatch_counts_level(name);
        if counted {
            interp.limits.call_depth += 1;
        }
        let r = f(interp, args);
        if counted {
            interp.limits.call_depth -= 1;
        }
        interp.fill_wrong_args(name, r)
    })
}

fn dispatch_bracketed(
    interp: &mut Interp,
    f: impl FnOnce(&mut Interp) -> Result<Value>,
) -> Result<Value> {
    interp.error_state.set_err_code_raised(false);
    bracket_command(interp, false, f)
}

/// Proc-call dispatch bracket: call_proc never mints region payloads in its
/// prologue (arg binding clones / frame setup are heap or moved values), and
/// the callee body's own ops open their own region frames — so the call-site
/// bracket can skip region enter/settle and keep only depth + limit.
fn dispatch_bracketed_proc(
    interp: &mut Interp,
    f: impl FnOnce(&mut Interp) -> Result<Value>,
) -> Result<Value> {
    interp.error_state.set_err_code_raised(false);
    interp.enter_command_level()?;
    let r = f(interp);
    interp.leave_command_level();
    limit_post_dispatch(interp, r)
}

fn proc_by_sym(interp: &mut Interp, id: perf_guard::SymId) -> Option<Rc<super::ProcDef>> {
    interp.with_sym_str(id, |interp, name| interp.cmd.proc_get(name).cloned())
}

fn ensemble_by_sym(interp: &mut Interp, id: perf_guard::SymId) -> Option<Rc<super::EnsembleDef>> {
    interp.with_sym_str(id, |interp, name| interp.cmd.ensemble_get(name).cloned())
}

/// Look up the valid call-site token at `pc` for invocation `name`.
fn lookup_cmd_site(
    interp: &Interp,
    st: &VmState,
    pc: u32,
    name: &str,
) -> Option<(
    super::ResolvedCmd,
    Option<Rc<super::ProcDef>>,
    Option<Rc<super::EnsembleDef>>,
)> {
    let page = st.cmd_sites?;
    let cells = interp
        .pages
        .typed_by_id::<Vec<(u32, super::CmdSite)>>(page)?;
    cells
        .binary_search_by_key(&pc, |(p, _)| *p)
        .ok()
        .and_then(|i| {
            let s = &cells[i].1;
            let valid = s.gen == interp.cmd.generation
                && s.name.as_ref() == name
                && s.ns == interp.current_namespace;
            valid.then(|| (s.target, s.def.clone(), s.ens_def.clone()))
        })
}

/// Backfill the call-site token from the resolution `full` just cached.
fn backfill_cmd_site(interp: &mut Interp, st: &VmState, pc: u32, name: &str) {
    if !interp.debug.exec_traces.is_empty() {
        return;
    }
    let Some(target) = interp.cmd_cache_get(name) else {
        return;
    };
    let def = match &target {
        super::ResolvedCmd::Proc(id) => proc_by_sym(interp, *id),
        _ => None,
    };
    let ens_def = match &target {
        super::ResolvedCmd::Ensemble(id) => ensemble_by_sym(interp, *id),
        _ => None,
    };
    let Some(page) = st.cmd_sites else {
        return;
    };
    let site = super::CmdSite {
        gen: interp.cmd.generation,
        name: Rc::from(name),
        ns: interp.current_namespace,
        target,
        def,
        ens_def,
    };
    let Some(cells) = interp
        .pages
        .typed_mut_by_id::<Vec<(u32, super::CmdSite)>>(page)
    else {
        return;
    };
    match cells.binary_search_by_key(&pc, |(p, _)| *p) {
        Ok(i) => cells[i].1 = site,
        Err(i) => cells.insert(i, (pc, site)),
    }
}

fn dispatch_site(
    interp: &mut Interp,
    st: &mut VmState,
    full: fn(&mut Interp, &[Value]) -> Result<Value>,
) -> Result<Value> {
    crate::interp::dbgtrace::event("dispatch", "");
    interp.charge_step()?;
    let pc = (st.pc - 1) as u32;
    if interp.debug.exec_traces.is_empty() {
        let name = st.scratch.first().map(|v| v.as_str()).unwrap_or("");
        if let Some((hit, site_def, site_ens_def)) = lookup_cmd_site(interp, st, pc, name) {
            match hit {
                super::ResolvedCmd::Builtin(f) => {
                    return invoke_builtin_dispatch(interp, name, &st.scratch, f, true);
                }
                super::ResolvedCmd::Proc(key_id) => {
                    let def = site_def.or_else(|| proc_by_sym(interp, key_id));
                    if let Some(def) = def {
                        return dispatch_bracketed_proc(interp, |this| {
                            this.with_sym_str(key_id, |this, key| {
                                this.call_proc(&def, &st.scratch, key, None)
                            })
                        });
                    }
                }
                super::ResolvedCmd::Ensemble(key_id) => {
                    let def = site_ens_def.or_else(|| ensemble_by_sym(interp, key_id));
                    if let Some(def) = def {
                        return dispatch_bracketed(interp, |this| {
                            this.with_sym_str(key_id, |this, key| {
                                super::commands::namespace::dispatch_ensemble(
                                    this,
                                    key,
                                    def,
                                    &st.scratch,
                                )
                            })
                        });
                    }
                }
            }
        }
    }
    if st.scratch.is_empty() {
        return Err(Error::runtime(
            "invalid command: empty command word",
            crate::error::ErrorCode::Generic,
        ));
    }
    let name = st.scratch[0].as_str();
    let r = full(interp, &st.scratch);
    backfill_cmd_site(interp, st, pc, name);
    r
}

/// dispatch outcome: call it directly.  Everything else — cache miss
/// (first call, ensemble/unknown resolution), a cached `Proc`, or
/// execution traces needing `dispatch_dynamic`'s bracketing — takes the
/// exact full dispatch.  `cmd_id` is no longer consulted: the cache is
/// keyed by the invoked name, a strictly stronger identity check than
/// the `CmdId` string match it replaced.
fn dispatch_call(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if interp.debug.exec_traces.is_empty() {
        if let Some(super::ResolvedCmd::Builtin(f)) = interp.cmd_cache_get(args[0].as_str()) {
            return invoke_builtin_dispatch(interp, args[0].as_str(), args, f, false);
        }
    }
    dispatch_dynamic(interp, args)
}

/// Full dispatch — `dispatch_values` with the execution-step trace
/// bracketing `eval_command` provides.  D-39① ensstep 批起 ensemble 分派
/// 面共用（用户 ensemble 的改写形步事件括号 = 本函数）。
pub fn dispatch_dynamic(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // errframe 批：改写形窗（ens_step_dispatch 置位）只属**本次**分派
    // 的专帧——入口即取、不回填：被派发命令动态范围内的更深分派
    // （proc 体命令等）各自取自己的源码片段（oracle f2g B 臂钉形：
    // 体命令帧 = 体源码，非改写形文本）。
    let own_frame = interp.step_frame_override.take();
    let step = if crate::interp::extensions::internal_virtual_command(interp, args[0].as_str()) {
        None
    } else {
        match interp.exec_step_begin(args, own_frame.as_deref()) {
            Ok(s) => s,
            Err(e) => {
                interp.step_frame_override = None;
                return Err(e);
            }
        }
    };
    let r = interp.dispatch_values(args);
    // D-39③：leavestep handler 错误替换命令结果。D-39 精化项（oracle
    // 钉形 d39_flow*/dbg_trace 28.2，2026-11-29）：流程完成也走
    // leavestep——命令层完成码：一切 return 命令都以 TCL_RETURN(2)
    // 完成（-code error/ok/3/4/未知码在 proc 边界才转换）；result =
    // 返回值文本；break/continue 命令 = 3/4、空结果（J 钉形）。
    match &step {
        Some(ctx) => match interp.completion(&r, CompletionMode::Step) {
            Some((code, res)) => match interp.exec_step_end(ctx, code, &res) {
                Ok(()) => r,
                Err(le) => Err(le),
            },
            None => r,
        },
        None => r,
    }
}

// ---------------------------------------------------------------------------
// Arithmetic helpers
// ---------------------------------------------------------------------------

/// Read slot `slot` with LoadLocal's exact fallback chain: the cell when
/// set, `eval_var_ref` on the table name otherwise (globals fallback,
/// linked-slot resolution, canonical errors — all owned by the name path).
#[inline(always)]
fn slot_read_or_name(interp: &mut Interp, code: &ByteCode, slot: usize) -> Result<Value> {
    // Both storage forms (call frame / top-level slot cache) are owned by
    // `frame_slot_value`; an unset or degraded slot falls back to the name
    // path, which owns global/link resolution and canonical errors.
    match interp.frame_slot_value(slot) {
        Some(v) => Ok(v),
        None => slot_read_name_fallback(interp, code, slot),
    }
}

#[cold]
#[inline(never)]
fn slot_read_name_fallback(interp: &mut Interp, code: &ByteCode, slot: usize) -> Result<Value> {
    let name = code.locals().get(slot).map(String::as_str).unwrap_or("");
    interp.eval_var_ref(name)
}

/// The comparison superinstruction's semantic: `op_rel` for the four
/// relational operators (numeric-then-string, NaN rules included), plus
/// eq/ne (numeric equality, then string equality — op_eq/op_ne's own
/// contract).
#[inline(always)]
fn cmp_values(a: &Value, b: &Value, cc: u8) -> Value {
    match cc {
        0 => crate::types::expr_ops::op_rel(a, b, "<"),
        1 => crate::types::expr_ops::op_rel(a, b, ">"),
        2 => crate::types::expr_ops::op_rel(a, b, "<="),
        3 => crate::types::expr_ops::op_rel(a, b, ">="),
        4 => crate::types::expr_ops::op_eq(a, b),
        _ => crate::types::expr_ops::op_ne(a, b),
    }
}

#[inline]
fn unary(st: &mut VmState, op: fn(&Value) -> crate::error::Result<Value>) -> Result<()> {
    let a = st.pop_val();
    push_res(st, op(&a))
}

#[inline]
fn pop_pair(st: &mut VmState) -> (Value, Value) {
    let b = st.pop_val();
    (st.pop_val(), b)
}

#[inline]
fn arith(st: &mut VmState, op: char) -> Result<()> {
    let (a, b) = pop_pair(st);
    push_res(st, crate::types::expr_ops::numeric_binop(&a, &b, op))
}

#[inline]
fn rel(st: &mut VmState, op: &'static str) -> Result<()> {
    let (a, b) = pop_pair(st);
    push_ok(st, crate::types::expr_ops::op_rel(&a, &b, op))
}

#[inline]
fn bits(st: &mut VmState, op: char) -> Result<()> {
    let (a, b) = pop_pair(st);
    push_res(st, crate::types::expr_ops::int_bitop(&a, &b, op))
}

#[inline]
fn shift(st: &mut VmState, shl: bool) -> Result<()> {
    let (a, b) = pop_pair(st);
    push_res(st, crate::types::expr_ops::int_shift(&a, &b, shl))
}

#[cfg(test)]
mod test_util {
    use crate::interp::Interp;

    pub fn ev_file(script: &str) -> String {
        let mut interp = Interp::new();
        interp.arm_file_script();
        interp.eval(script).unwrap().as_str().to_string()
    }

    pub fn err_state(script: &str) -> (String, String, Option<String>) {
        let mut interp = Interp::new();
        let msg = interp.eval(script).unwrap_err().message_text();
        let info = interp.error_state.take_info().unwrap_or_default();
        let pending = interp.error_state.pending_top().map(|(t, _, _)| t.clone());
        (msg, info, pending)
    }

    pub fn assert_pending(script: &str, want: &str) {
        let (_, _, pending) = err_state(script);
        assert_eq!(pending.as_deref(), Some(want), "{script}");
    }

    pub fn ast_fixture(name: &str) {
        let all = include_str!("../../data/tests/vm_exec_fixtures.tcl");
        let (prelude, sections) = all.split_once("\n#@ ").expect("fixture prelude");
        let body = sections
            .split("\n#@ ")
            .find_map(|sec| {
                let (title, body) = sec.split_once('\n')?;
                (title.trim() == name).then_some(body)
            })
            .unwrap_or_else(|| panic!("missing fixture section {name}"));
        for block in body.split("\n---\n").filter(|b| !b.trim().is_empty()) {
            let mut interp = Interp::new();
            interp.eval(prelude).unwrap();
            assert_eq!(
                interp.eval(block).unwrap().as_str(),
                "ok",
                "{name} fixture failed"
            );
        }
    }
}

#[cfg(test)]
macro_rules! fixture_tests {
    ($( $(#[$meta:meta])* fn $name:ident; )*) => {$(
        $(#[$meta])* #[test] fn $name() { super::test_util::ast_fixture(stringify!($name)); }
    )*};
}

#[cfg(test)]
mod sub_inline_tests {
    use super::test_util::{err_state, ev_file};

    fixture_tests! {
        fn test_sub_inline_values;
        fn lappend_slot_result_reads_top_level_slot_cache;
        fn fused_branch_fallthrough_keeps_site;
        fn test_sub_inline_expr_partial_rollback;
        fn test_expr_inline_values;
        fn test_if_arm_body_line_rebase;
        fn test_control_flow_does_not_leak_fresh;
        fn test_incr_fast_paths;
    }

    #[test]
    fn file_context_bodies_get_one_info_frame() {
        let out = ev_file(include_str!("../../data/tests/file_context_bodies.tcl"));
        assert_eq!(out, "1 2 2 2 2");
    }

    #[test]
    fn test_sub_inline_error_framing() {
        let (_m, info, _) = err_state("set x [nosuch a]");
        assert!(info.contains("\"nosuch a\""));
        super::test_util::assert_pending("set x [nosuch a]", "set x [nosuch a]");
        super::test_util::assert_pending(
            "set x [string length [nosuch a]]",
            "set x [string length [nosuch a]]",
        );
    }

    #[test]
    fn test_expr_inline_error_framing() {
        let (m, info, pending) = err_state("expr {[nosuch a]}");
        assert_eq!(m, "invalid command name \"nosuch\"");
        assert!(info.contains("\"nosuch a\"") && !info.contains("expr {[nosuch a]}"));
        assert_eq!(pending.as_deref(), Some("expr {[nosuch a]}"));
        let (_m, info, pending) = err_state("set x [expr {[nosuch a]}]");
        assert!(info.contains("\"nosuch a\"") && !info.contains("expr {[nosuch a]}"));
        assert_eq!(pending.as_deref(), Some("set x [expr {[nosuch a]}]"));
        let (m, info, _) = err_state("expr {1 + [if {1} {error mid}]}");
        assert_eq!(m, "mid");
        assert!(info.contains("\"error mid\"") && !info.contains("expr {1 +"));
        assert!(!info.contains("\"if {1} {error mid}\""));
    }
}

#[cfg(test)]
mod foreach_inline_tests {

    fixture_tests! {
        fn test_foreach_inline_values;
        fn test_foreach_inline_break_continue;
        fn test_lmap_inline_values;
        fn test_foreach_inline_error_framing;
        fn test_foreach_dispatched_error_framing;
        fn test_lmap_dispatched_error_framing;
        fn test_foreach_slots_and_degrade;
        fn test_foreach_in_noninline_shapes_stay_dispatched;
        fn test_catch_body_shapes_by_context;
        fn test_apply_lambda_compiles;
        fn test_foreach_inside_loop_constructs;
    }
}

#[cfg(test)]
mod slot_locals_tests {
    use crate::interp::Interp;

    fn eval_ok(interp: &mut Interp, script: &str) -> String {
        interp.eval(script).unwrap().as_str().to_string()
    }

    fixture_tests! {
        fn test_slot_basics;
        fn test_slot_use_before_set_error;
        fn test_slot_uncompiled_writer_aliasing;
        fn test_slot_degrade_upvar;
        fn test_slot_degrade_global;
        fn test_slot_degrade_array;
        fn test_slot_degrade_trace;
        fn test_slot_enumeration_degrades;
        fn test_slot_tailcall_rebind;
        fn test_slot_epoch_fallback;
        fn test_slot_statics_stay_name_keyed;
        fn test_slot_duplicate_param_names_stay_name_keyed;
        fn test_slot_exotic_param_names;
        fn test_for_tail_fusion_continue_landing;
    }

    #[test]
    fn test_f3_stale_proc_body_recompiles() {
        let mut interp = Interp::new();
        eval_ok(&mut interp, "proc p {a} { incr a 10; return $a }");
        assert_eq!(interp.tier1_epoch, 0);
        eval_ok(&mut interp, "rename incr myincr");
        eval_ok(
            &mut interp,
            "proc incr {args} { uplevel 1 [linsert $args 0 myincr] }",
        );
        assert!(interp.tier1_epoch > 0, "redefining a Tier1 leaf must bump");
        assert_eq!(eval_ok(&mut interp, "p 5"), "15");
        assert!(
            !interp.cc.stale_recompiles.is_empty(),
            "stale body must be recompiled"
        );
        let memo_len = interp.cc.stale_recompiles.len();
        assert_eq!(eval_ok(&mut interp, "p 6"), "16");
        assert_eq!(interp.cc.stale_recompiles.len(), memo_len);
    }

    #[cfg(feature = "tcl-stdlib")]
    #[test]
    fn test_f3_stale_eval_unit_recompiles() {
        let mut interp = Interp::new();
        eval_ok(&mut interp, "incr x 3");
        assert_eq!(eval_ok(&mut interp, "set x"), "3");
        let before_epoch = interp.tier1_epoch;
        eval_ok(&mut interp, "rename incr gone_incr");
        assert!(interp.tier1_epoch > before_epoch);
        let err = interp.eval("incr x 3").unwrap_err();
        assert!(err.message_text().contains("incr"));
        let dbg = format!("{err:?}");
        assert!(
            dbg.contains("TCL LOOKUP COMMAND incr") || dbg.contains("NONE"),
            "stale fold fired: {err:?}"
        );
        assert_eq!(
            eval_ok(&mut interp, "catch {incr x 3} m; set m"),
            "invalid command name \"incr\""
        );
        let recompiled = interp
            .cc
            .bytecode_cache
            .get("incr x 3")
            .expect("unit stays cached");
        assert_eq!(recompiled.epoch, interp.tier1_epoch);
        eval_ok(&mut interp, "rename gone_incr incr");
        assert_eq!(eval_ok(&mut interp, "incr x 4"), "7");
        assert_eq!(eval_ok(&mut interp, "set x"), "7");
    }

    #[test]
    fn test_f3_shadowed_at_compile_time_runs_bytecode() {
        let mut interp = Interp::new();
        eval_ok(&mut interp, "rename incr myincr");
        eval_ok(
            &mut interp,
            "proc incr {args} { uplevel 1 [linsert $args 0 myincr] }",
        );
        let epoch = interp.tier1_epoch;
        assert!(epoch > 0);
        assert_eq!(eval_ok(&mut interp, "set y 0; incr y 5; set y"), "5");
        let unit = interp
            .cc
            .bytecode_cache
            .get("set y 0; incr y 5; set y")
            .expect("cached");
        assert_eq!(unit.epoch, epoch, "fresh unit stamped with current epoch");
    }

    #[test]
    fn test_f5_big_script_compiles_per_request() {
        let mut interp = Interp::new();
        let mut big = String::from("set acc {}\n");
        let line = "lappend acc [expr {2 ** 3}]\n";
        while big.len() <= 1_048_576 {
            big.push_str(line);
        }
        big.push_str("llength $acc");
        assert!(big.len() > 1_048_576);
        let r = interp.eval(&big).unwrap();
        assert_eq!(r.as_str(), big.matches(line).count().to_string());
        assert!(
            !interp.cc.parse_cache.contains_key(big.as_str()),
            "parse_cache"
        );
        assert!(
            !interp.cc.bytecode_cache.contains_key(big.as_str()),
            "bytecode_cache"
        );
    }

    #[test]
    fn test_f6_body_memo_capacity_nested_loops() {
        let mut interp = Interp::new();
        eval_ok(
            &mut interp,
            include_str!("../../data/tests/f6_body_memo.tcl"),
        );
        assert_eq!(eval_ok(&mut interp, "set acc"), "30");
        assert!(
            interp.cc.body_memo.len() > 4,
            "body_memo resident set too small"
        );
    }
}

impl Interp {
    /// M3 遮蔽感知折叠的探测面：Tier1 折叠名单中**当前被遮蔽**的叶名。
    /// 遮蔽判定与 dispatch 的裸名解析链同构（procs → ensembles →
    /// builtins，procs/ensembles 先于内建命中）：键叶名命中折叠名单，
    /// **且键的命名空间是全局（裸键/`::leaf`）或当前命名空间**——
    /// 裸名解析只落在这两个语境（`::tcl::dict::incr` 一类全限定
    /// 子命令键与裸 `incr` 永不相交，不计入——初版漏此限定把
    /// foreach/while 折叠全体降级，rtcl-vm 内联帧族 3 测 + judge(jit)
    /// gen/gen_namespace、gen/gen_proc-old 实证）。命名 proc/OO 方法
    /// 体恒以定义命名空间运行（call_proc 设 def_ns），定义时点的
    /// cur 语义即运行语义；编译后新出现的遮蔽由 epoch bump 退役。
    /// 定义点非热路径。
    pub fn shadowed_tier1_folds(&mut self) -> Vec<String> {
        let cur = self.current_ns_name_str().to_string();
        self.shadowed_tier1_folds_in(Some(cur.as_str()))
    }

    /// [`Self::shadowed_tier1_folds`] 的保守口径（任意命名空间的叶名
    /// 都算遮蔽）。供**跨命名空间移动的体**使用：apply lambda 体按词
    /// 元缓存（lambda_code_cache），无第三元时随调用者命名空间运行
    /// （proc.rs ns_override 臂）——定义时点无法钉住运行语境，按
    /// any-ns 收窄折叠。保守正确（少折叠 = 多分派，语义不缺）。
    #[allow(dead_code)]
    pub fn shadowed_tier1_folds_any_ns(&mut self) -> Vec<String> {
        self.shadowed_tier1_folds_in(None)
    }

    /// 进程级编译快照（boot_snapshot，ARCH-TODO F1）的复用门：预置
    /// 窗口内、编译形状指纹固定的语境才查/存快照。全 O(1) 探测（本
    /// 门在 boot 期每单元求值/每 proc 定义各触发一次——不得扫表）。
    ///
    /// 形状指纹论证：`tier1_epoch == 0` ⟹ 本 Interp 无任何 Tier1 遮蔽
    /// 与 rename-away 缺名——一切遮蔽形态的登记（proc 定义/rename 双键/
    /// alias/hide/import/ensemble/namespace 清扫）都经
    /// [`Interp::invalidate`] bump（M3 单源纪律），
    /// 新 Interp 构造即 epoch 0。故门内条件（预置窗口 + epoch 0 + 无
    /// trace + 无诊断旁路 + JIT 钩子缺席）下 `compile_eval_unit`/
    /// `compile_proc_body` 的全部输入 = (键文本, 恒定形状)——编译输出
    /// 是键文本的纯函数，跨 Interp 复用按构造正确；快照条目自身恒带
    /// epoch 0 戳，任何世界漂移（用户遮蔽/trace/引擎切换）先 bump 本
    /// Interp 的 epoch 或退出预置窗口 → 门关 → 走常规编译。
    pub fn boot_snapshot_eligible(&self) -> bool {
        self.in_rt_prelude
            && !self.raw_strings
            && !diagnostic_mode()
            && self.tier1_epoch == 0
            && self.debug.exec_traces.is_empty()
            && !super::boot_snapshot::jit_precompile_hook_registered()
    }

    fn shadow_fold_cache_page(&mut self) -> super::page_table::PageId {
        if let Some(page) = self.cc.shadow_fold_page {
            return page;
        }
        let page = self.pages.alloc_typed_page_id(
            super::PageKind::Data,
            Vec::<(u64, Option<String>, Vec<String>)>::new(),
        );
        self.cc.shadow_fold_page = Some(page);
        page
    }

    fn shadowed_tier1_folds_in(&mut self, cur: Option<&str>) -> Vec<String> {
        const SHADOW_FOLD_CACHE_MAX: usize = 64;
        let epoch = self.tier1_epoch;
        let page = self.shadow_fold_cache_page();
        let hit = self
            .pages
            .typed_by_id::<Vec<(u64, Option<String>, Vec<String>)>>(page)
            .and_then(|cache| {
                cache
                    .iter()
                    .find(|(e, k, _)| *e == epoch && k.as_deref() == cur)
                    .map(|(_, _, v)| v.clone())
            });
        if let Some(vals) = hit {
            return vals;
        }
        let mut out: Vec<String> = Vec::new();
        let shadowed = |out: &mut Vec<String>, key: &str| {
            let leaf = key.rsplit("::").next().unwrap_or(key);
            if !rtcl_parser::compiler::TIER1_FOLD_LEAVES.contains(&leaf) {
                return;
            }
            let visible = match cur {
                None => true,
                Some(c) => match key.rfind("::") {
                    Some(0) | None => true,
                    Some(i) => &key[..i] == c,
                },
            };
            if visible && !out.iter().any(|s| s == leaf) {
                out.push(leaf.to_string());
            }
        };
        for k in self
            .cmd
            .proc_keys()
            .chain(self.cmd.alias_keys())
            .chain(self.cmd.ensemble_keys())
            .chain(self.aliases.keys())
            .chain(self.sub.hidden_cmds.keys())
        {
            shadowed(&mut out, k);
        }
        for k in self.cmd.builtin_keys() {
            if !rtcl_parser::compiler::TIER1_FOLD_LEAVES
                .contains(&k.rsplit("::").next().unwrap_or(k))
            {
                continue;
            }
            if !self.canonical_builtin_key(k) {
                shadowed(&mut out, k);
            }
        }
        for k in self.cmd.object_keys() {
            if rtcl_parser::compiler::TIER1_FOLD_LEAVES
                .contains(&k.rsplit("::").next().unwrap_or(k))
            {
                shadowed(&mut out, k);
            }
        }
        for leaf in rtcl_parser::compiler::TIER1_FOLD_LEAVES {
            if out.iter().any(|s| s == leaf) {
                continue;
            }
            let missing = match cur {
                Some(_) => match crate::interp::commands::proc::resolve_command_key(self, leaf) {
                    Some(key) => {
                        let other_binding = self.cmd.proc_contains(&key)
                            || self.aliases.contains_key(&key)
                            || self.cmd.alias_contains(&key)
                            || self.cmd.ensemble_contains(&key)
                            || self.sub.hidden_cmds.contains_key(&key);
                        other_binding || !self.canonical_builtin_key(&key)
                    }
                    None => true,
                },
                None => !self
                    .cmd
                    .entries
                    .keys()
                    .chain(self.aliases.keys())
                    .chain(self.sub.hidden_cmds.keys())
                    .any(|k| k.rsplit("::").next() == Some(*leaf)),
            };
            if missing {
                out.push((*leaf).to_string());
            }
        }
        let page = self.shadow_fold_cache_page();
        if let Some(cache) = self
            .pages
            .typed_mut_by_id::<Vec<(u64, Option<String>, Vec<String>)>>(page)
        {
            if cache.len() >= SHADOW_FOLD_CACHE_MAX {
                cache.remove(0);
            }
            cache.push((epoch, cur.map(|s| s.to_string()), out.clone()));
        }
        out
    }

    fn canonical_builtin_key(&self, key: &str) -> bool {
        match (self.cmd.builtin_get(key), self.canonical_builtin_fn(key)) {
            (Some(f), Some(c)) => core::ptr::fn_addr_eq(f, c),
            (None, None) => true,
            _ => false,
        }
    }

    /// ④ JIT 驱动的中途 bump 重分派（rtcl-jit 跨 crate 公共入口）：
    /// `site` = bump 命令自身的 site——找到包含它的顶层命令，从其
    /// **下一条**起树走查（上下文保持：proc 语境的帧/命名空间/
    /// line_offset 由调用链已就位）。返回 `(是否执行了命令, 结果)`；
    /// None = site 非顶层边界（命令中段 bump——维持现状的记录分歧）。
    pub fn jit_redispatch_after(
        &mut self,
        code: &ByteCode,
        site: u32,
    ) -> Option<(bool, crate::error::Result<crate::value::Value>)> {
        let (unit, idx) = redispatch_target(self, code, site)?;
        let next = idx + 1;
        if next >= unit.commands.len() {
            return Some((false, Ok(crate::value::Value::empty())));
        }
        Some((true, self.eval_command_units_from(&unit, next)))
    }
}

// D2 第一步：分类查表金样——`top_op_class`/`begin_cmd_site`（现读
// rtcl_ir::opspec::OPS 行）对 pre-table match 的逐 op 输出（类别、是否
// 命令边界、site 值），census 全 141 变体捕获于 D2 基线。注意金样里
// BeginCmdSubMark/SlotSetAddSS/VarSetAddVV 携带 site 操作数但**不是**
// 命令边界（旧 match 的精确形状，表按此复刻）。
#[cfg(test)]
mod classification_golden {
    use super::{begin_cmd_site, top_op_class};
    use rtcl_ir::opspec::compose;
    use rtcl_ir::OpCode as O;

    fn census() -> Vec<O> {
        include_str!("../../data/opcode_classification_census.txt")
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                let mut it = line.split_whitespace();
                let idx = it.next().expect("index").parse().expect("idx");
                let mut fields = [0u64; 5];
                for slot in &mut fields {
                    *slot = it.next().expect("field").parse().expect("field");
                }
                assert!(it.next().is_none(), "extra census field");
                compose(idx, &fields).expect("census op composes")
            })
            .collect()
    }

    #[test]
    fn classification_golden() {
        let golden: Vec<&str> = include_str!("../../data/opcode_classification_golden.txt")
            .lines()
            .collect();
        let census = census();
        assert_eq!(census.len(), golden.len());
        for (op, want) in census.iter().zip(golden.iter()) {
            let site = begin_cmd_site(op);
            let got = format!(
                "CLS|{}|{}|{:?}|{}",
                top_op_class(op),
                site.is_some(),
                site,
                op
            );
            assert_eq!(got, *want, "classification drifted for {op}");
        }
    }
}

/// `ExprFoldError(op, a, b)` — a compile-time constant fold the runtime
/// refuses, planted by the peephole in place of the failing
/// `[PushInt/PushFloat, PushInt/PushFloat, ArithOp]` window (C16).  The
/// shared expr_ops raise the exact runtime error for the window's
/// constants; the bare message is pre-logged (tclsh's double-log model)
/// so the expr command frame appends with 9.1's folded-literal keyword
/// `invoked from within`, and the INNER errorstack entry is the syntax
/// form — byte-identical to the runtime evaluator's fold path.
fn op_expr_fold_error(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    op: u16,
    a: u32,
    b: u32,
) -> Result<()> {
    // 操作数从常量池还原：十进制串 = int；`#f<bits>` = 精确 f64 位型
    // （rtcl-ir 无 tcl 规范浮点渲染器）。串值对 expr_ops 的分类/消息
    // 与原生值逐字节同形（as_str/as_float/int_rep 同判）。
    let fold_const_value = |s: &str| -> Value {
        match s.strip_prefix("#f") {
            Some(hex) => {
                let bits = u64::from_str_radix(hex, 16).unwrap_or(0);
                crate::types::expr_funcs::float_value(f64::from_bits(bits))
            }
            None => Value::from_str(s),
        }
    };
    let va = fold_const_value(code.get_const(a).unwrap_or(""));
    let vb = fold_const_value(code.get_const(b).unwrap_or(""));
    let r = {
        let op8 = op as u8;
        match op8 {
            b'/' => crate::types::expr_ops::numeric_binop(&va, &vb, '/'),
            b'%' => crate::types::expr_ops::int_mod(&va, &vb),
            b'P' => crate::types::expr_ops::op_pow(va, vb),
            b'<' => crate::types::expr_ops::int_shift(&va, &vb, true),
            b'>' => crate::types::expr_ops::int_shift(&va, &vb, false),
            b'&' => crate::types::expr_ops::int_bitop(&va, &vb, '&'),
            b'|' => crate::types::expr_ops::int_bitop(&va, &vb, '|'),
            b'~' => crate::types::expr_ops::op_bitnot(&va),
            _ => crate::types::expr_ops::int_bitop(&va, &vb, '^'),
        }
    };
    match r {
        // The compile-time would-error probe and the runtime disagree
        // (defensive — should not happen): keep the computed value.
        Ok(v) => st.stack.push(v),
        Err(e) => {
            if interp.error_state.info_is_none() {
                interp.error_state.set_err_info(Some(e.message_text()));
                interp.error_state.set_err_fresh(false);
                interp.error_state.set_err_force_inner(true);
            }
            interp.arm_expr_syntax_inner(&e);
            return Err(e);
        }
    }
    Ok(())
}

#[cfg(test)]
mod entry_point_tests {
    use super::{exec_bytecode_at, Interp};
    use crate::interp::page_table::CodeAddr;
    use rtcl_ir::{ByteCode, OpCode};
    use std::rc::Rc;

    #[test]
    fn exec_entry_point_starts_at_code_addr_offset() {
        let mut interp = Interp::new();
        let mut bc = ByteCode::new();
        bc.source = Rc::from("entry");
        let start = bc.add_const("start") as u16;
        let entry = bc.add_const("entry") as u16;
        bc.emit(OpCode::PushConst(start), 1);
        bc.emit(OpCode::Return, 1);
        bc.emit(OpCode::PushConst(entry), 1);
        bc.emit(OpCode::Return, 1);
        let code = Rc::new(bc);
        let page = interp
            .pages
            .install_bytecode_entries(Rc::clone(&code), &[0, 2])
            .expect("multi-entry code page");
        let first = CodeAddr::new(page, 0);
        let second = CodeAddr::new(page, 1);
        let result_str = |r: crate::error::Result<crate::value::Value>| match r {
            Ok(v) => v.as_str().to_string(),
            Err(crate::error::Error::ControlFlow { value: Some(v), .. }) => v.as_str().to_string(),
            Err(e) => panic!("unexpected error: {e:?}"),
        };
        assert_eq!(
            result_str(exec_bytecode_at(&mut interp, &code, first)),
            "start"
        );
        assert_eq!(
            result_str(exec_bytecode_at(&mut interp, &code, second)),
            "entry"
        );
    }
}
