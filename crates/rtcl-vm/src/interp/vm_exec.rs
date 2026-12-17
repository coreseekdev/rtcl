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

use super::util::has_ns_sep;
use super::{CmdSites, Interp, Rc};
use crate::error::{Error, Result};
use crate::value::Value;
use rtcl_parser::{ByteCode, Compiler, OpCode};

use crate::interp::error_code as ec;
use core::fmt::Write as _;
use std::sync::OnceLock;

/// Compile a proc body once, at definition time.  `None` when the body
/// does not parse — the tree-walk reproduces the per-call parse error
/// exactly (`seed_parse_error` runs on every uncached `eval`).
/// `params` seed the compiled locals table (slot i = the i-th name), the
/// contract the frame-side positional binding relies on.
/// `skip_folds`：编译时已被遮蔽的 Tier1 叶名（M3，`Interp::
/// shadowed_tier1_folds`）——这些名字不内联折叠，分派活绑定。epoch 戳
/// 保证「编译后」的遮蔽经失效代退役；既有遮蔽必须在此点名，否则折叠
/// op 绕过分派、遮蔽体不可见（h1 探针定谳的正确性缺口：interp 字节码
/// 与 JIT proc 钩子双方输出 6，tclsh/树遍历报 can't read "x"）。
#[allow(dead_code)]
pub(crate) fn compile_proc_body(
    params: &[(String, Option<String>)],
    body: &str,
    epoch: u64,
    skip_folds: &[String],
    mathop_folds: &[String],
    trace_mode: bool,
) -> Option<Rc<ByteCode>> {
    compile_proc_body_cl(
        params,
        body,
        epoch,
        skip_folds,
        mathop_folds,
        trace_mode,
        None,
        rtcl_parser::CompileDepth::UNLIMITED,
        false,
    )
}

/// TIP #280 variant of [`compile_proc_body`] accepting invisible
/// continuation-line offsets `cl_locs`.
pub(crate) fn compile_proc_body_cl(
    params: &[(String, Option<String>)],
    body: &str,
    epoch: u64,
    skip_folds: &[String],
    mathop_folds: &[String],
    trace_mode: bool,
    cl_locs: Option<Rc<[u32]>>,
    depth: rtcl_parser::CompileDepth,
    raw_strings: bool,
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
    let no_fuse = vm_diag_mode();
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
pub(crate) fn recompile_stale_body(
    interp: &mut Interp,
    // perf-lint:expect(PERF009, reason = "keys stale_recompiles by Rc::ptr_eq and pins Rc::clone")
    stale: &Rc<ByteCode>,
    params: &[(String, Option<String>)],
    body: &str,
) -> Option<Rc<ByteCode>> {
    const STALE_RECOMPILE_MAX: usize = 32;
    if let Some((_, fresh)) = interp
        .cc
        .stale_recompiles
        .iter()
        .find(|(s, _)| Rc::ptr_eq(s, stale))
    {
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

/// Programmatic engine switch (the CLI's `--no-bytecode`, embedders'
/// escape hatch): same effect as the `RTCL_NO_BYTECODE` env var without
/// setting a process env var — the env var materialises into `$env(*)`
/// at startup and shows up in every variable enumeration, which
/// differential probes compare byte-exactly.  Call before the first
/// `Interp::new` (stdlib loading already consults it).
pub fn set_bytecode_disabled(disabled: bool) {
    BYTECODE_FORCED_OFF.store(disabled, core::sync::atomic::Ordering::Relaxed);
}

static BYTECODE_FORCED_OFF: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// F4 诊断模式位（`--no-bytecode` / `RTCL_NO_BYTECODE` / 宿主
/// programmatic 关断的同族信号）：不再是「钉回树引擎」——字节码 VM
/// 的一种运行方式：不缓存（parse_cache/bytecode_cache/body_memo/
/// lambda_code_cache 全旁路，eval 单元按请求编译即弃）+ 不融合
/// （编译产物 `unfused()` 展开回规范窗口）+ JIT 关（预编译钩子与
/// Site A 执行器探针拒绝）。诊断用途保留：sweep 的差分轴从
/// 「树 vs 字节码」变为「VM 默认 vs VM 诊断」（缓存/融合失效面）。
pub(crate) fn vm_diag_mode() -> bool {
    if BYTECODE_FORCED_OFF.load(core::sync::atomic::Ordering::Relaxed) {
        return true;
    }
    static DIAG: OnceLock<bool> = OnceLock::new();
    *DIAG.get_or_init(|| std::env::var_os("RTCL_NO_BYTECODE").is_some())
}

/// 脚本运行类内建的层级豁免（C39 eval-form 重钉）：eval/uplevel 的分
/// 派括号 call_depth +1 与其**脚本**的 eval_depth +1 对同一逻辑层双
/// 重计数（3/层 → c39 eval-form 333 ≠ oracle 499 = 2/层）。豁免后
/// 该面的栈防线由原生栈量规承担（56MB 预算，重面前先于 64MB 溢出）。
pub(crate) fn dispatch_counts_level(name: &str) -> bool {
    !matches!(name, "eval" | "uplevel")
}

/// May the current call run its body through the bytecode executor?
/// F2 后执行 trace 不再钉回（trace 态单元按 trace_mode 编译，Tier1
/// 折叠名一律分派——traceev 批后事件层成立：step 面 = 分派站点
/// `dispatch_dynamic` 的 exec_step_begin/end 括号，per-invocation 面 =
/// dispatch_values → invoke_builtin_traced 的 enter/leave 括号 + 在册
/// builtin 的 step 栈推入，见 DIVERGENCES.md D-39①）；F4 后手动关
/// 断不再是钉回面（`vm_diag_mode` 承接为 no-cache/no-fusion 运行方
/// 式）——本门恒真，保留为「可否字节码」的单一问询点（fallback 白
/// 名单与 epoch 失配由各消费门自理）。
pub(crate) fn bytecode_applicable(_interp: &Interp) -> bool {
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
pub(crate) enum Region {
    Body(usize),
    /// A foreach body region in a FRAMED unit (compiled outside a proc
    /// body): body errors crossing it gain the `("foreach" body line N)`
    /// exit frame — the dispatched foreach's shape, which tclsh shows at
    /// top level.  The bool is the lmap flag (the frame text differs).
    BodyFramed(usize, bool),
    Next(usize),
    /// A for/while loop's *condition* script region (X13 for-6.17)：
    /// break/continue raised inside it escape the loop entirely (the
    /// for/while surfaces the completion to its caller — oracle catch
    /// =3/4 钉形)，unlike body/next signals which the loop consumes.
    Cond(usize),
    Sub(usize),
    Expr(usize),
}

impl Region {
    pub(crate) fn site(self) -> usize {
        match self {
            Region::Body(s)
            | Region::BodyFramed(s, _)
            | Region::Next(s)
            | Region::Cond(s)
            | Region::Sub(s)
            | Region::Expr(s) => s,
        }
    }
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
    let body = matches!(region, Region::Body(_) | Region::BodyFramed(_, _));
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
    st.bodies.push(region);
    st.region_frames.push(owns);
}

/// Close the innermost region (and its body CmdFrame, if it opened one).
#[inline]
pub(crate) fn pop_region(interp: &mut Interp, st: &mut VmState) -> Option<Region> {
    debug_assert_eq!(st.bodies.len(), st.region_frames.len());
    let owns = st.region_frames.pop().unwrap_or(false);
    let region = st.bodies.pop();
    if owns {
        interp.pop_inline_body_frame();
    }
    if let Some(r) = region {
        if region_owns_tcl_level(interp, r) {
            interp.num_levels = interp.num_levels.saturating_sub(1);
        }
    }
    region
}

/// Truncate regions to `len` (break/continue/loop-exit unwinds), retiring
/// every body CmdFrame those regions opened.
#[inline]
fn truncate_regions(interp: &mut Interp, st: &mut VmState, len: usize) {
    debug_assert_eq!(st.bodies.len(), st.region_frames.len());
    while st.bodies.len() > len {
        let owns = st.region_frames.pop().unwrap_or(false);
        let popped = st.bodies.pop();
        if let Some(r) = popped {
            if owns {
                interp.pop_inline_body_frame();
            }
            if region_owns_tcl_level(interp, r) {
                interp.num_levels = interp.num_levels.saturating_sub(1);
            }
        } else if owns {
            interp.pop_inline_body_frame();
        }
    }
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
    let Some((bodies_len, stack_len, cond_start, cond_end, brk, cont, owner)) =
        st.loops.last().map(|l| {
            (
                l.bodies_len,
                l.stack_len,
                l.cond_start,
                l.cond_end,
                l.brk,
                l.cont,
                l.owner,
            )
        })
    else {
        return Err(e);
    };
    // X13/for-6.17（tclsh Tcl_ForObjCmd 条件律）：条件位 raise 的
    // break/continue **外传**（oracle `for {} {[break]} {} {}`
    // → catch 3、`{[continue]}` → 4）——体/next 位信号才归本循
    // 环消费。pc 范围判定（LoopCond 声明的 [cond_start, cond_end)，
    // st.pc 已越触发 op 一格）。
    if std::env::var_os("RTCL_X13_DBG").is_some() {
        let regions: Vec<String> = st.bodies[bodies_len..]
            .iter()
            .map(|r| match r {
                Region::Body(_) => "B".into(),
                Region::BodyFramed(_, _) => "BF".into(),
                Region::Next(_) => "N".into(),
                Region::Cond(_) => "C".into(),
                Region::Sub(_) => "S".into(),
                Region::Expr(_) => "E".into(),
            })
            .collect();
        eprintln!(
            "X13SIG pc={} cond=[{}, {}) is_brk={} regions={:?} bodies_len={}",
            st.pc,
            cond_start,
            cond_end,
            e.is_break(),
            regions,
            bodies_len
        );
    }
    if cond_start != 0
        && st.pc.wrapping_sub(1) >= cond_start as usize
        && st.pc.wrapping_sub(1) < cond_end as usize
    {
        truncate_regions(interp, st, bodies_len);
        st.stack.truncate(stack_len);
        st.loops.pop();
        return Err(e);
    }
    // A continue raised inside this loop's NEXT region escapes the
    // loop entirely (for-8.2: the compiled next script has no
    // in-loop continue target, so `eval continue` there unwinds
    // the `for` too).  A break from anywhere in the loop — body
    // or next — ends it (for-8.1).
    if !is_brk
        && st.bodies[bodies_len..]
            .iter()
            .any(|r| matches!(r, Region::Next(_)))
    {
        truncate_regions(interp, st, bodies_len);
        st.stack.truncate(stack_len);
        st.loops.pop();
        // The escaped signal surfaces where the `for` command
        // itself sits (for-8.10: an inner for's next script runs
        // `eval continue`; the OUTER loop continues from its own
        // step).  Hand it to the enclosing inline loop — unless
        // the for sat in *that* loop's next region, which has no
        // continue target either: escape it too, and so on until
        // a body region or the unit boundary.
        loop {
            let Some((enc_bodies, enc_stack, enc_cont, enc_owner)) = st
                .loops
                .last()
                .map(|l| (l.bodies_len, l.stack_len, l.cont, l.owner))
            else {
                return Err(e);
            };
            let in_next = st.bodies[enc_bodies..]
                .iter()
                .any(|r| matches!(r, Region::Next(_)));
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
pub(crate) fn src_word_is_literal(src: &str) -> bool {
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

fn store_name(code: &ByteCode, is_array: bool, slot: Option<usize>) -> &'static str {
    if code.locals_mode {
        match (is_array, local4(slot)) {
            (false, false) => "storeScalar1",
            (false, true) => "storeScalar4",
            (true, false) => "storeArray1",
            (true, true) => "storeArray4",
        }
    } else if is_array {
        "storeArrayStk"
    } else {
        "storeStk"
    }
}

fn incr_name(code: &ByteCode, is_array: bool, slot: Option<usize>, imm: bool) -> &'static str {
    if code.locals_mode {
        match (is_array, local4(slot), imm) {
            (false, false, true) => "incrScalar1Imm",
            (false, false, false) => "incrScalar1",
            (false, true, true) => "incrStkImm",
            (false, true, false) => "incrStk",
            (true, false, true) => "incrArray1Imm",
            (true, false, false) => "incrArray1",
            (true, true, true) => "incrArrayStkImm",
            (true, true, false) => "incrArrayStk",
        }
    } else {
        match (is_array, imm) {
            (false, true) => "incrStkImm",
            (false, false) => "incrStk",
            (true, true) => "incrArrayStkImm",
            (true, false) => "incrArrayStk",
        }
    }
}

fn lappend_name(code: &ByteCode, is_array: bool, slot: Option<usize>) -> &'static str {
    if code.locals_mode {
        match (is_array, local4(slot)) {
            (false, false) => "lappendScalar1",
            (false, true) => "lappendScalar4",
            (true, false) => "lappendArray1",
            (true, true) => "lappendArray4",
        }
    } else if is_array {
        "lappendListArrayStk"
    } else {
        "lappendListStk"
    }
}

fn append_name(code: &ByteCode, is_array: bool, slot: Option<usize>) -> &'static str {
    if code.locals_mode {
        match (is_array, local4(slot)) {
            (false, false) => "appendScalar1",
            (false, true) => "appendScalar4",
            (true, false) => "appendArray1",
            (true, true) => "appendArray4",
        }
    } else if is_array {
        "appendArrayStk"
    } else {
        "appendStk"
    }
}

fn unset_name(code: &ByteCode, is_array: bool) -> &'static str {
    match (code.locals_mode, is_array) {
        (true, false) => "unsetScalar",
        (true, true) => "unsetArray",
        (false, false) => "unsetStk",
        (false, true) => "unsetArrayStk",
    }
}

fn array_base_slot(code: &ByteCode, name: &str) -> Option<usize> {
    let base = name.split('(').next().unwrap_or(name);
    local_slot_of(code, base)
}

/// 写类 op（store/incr/lappend 及其融合形）失败时的 INNER 名。
fn write_op_inner_hint(code: &ByteCode, op: &OpCode) -> Option<&'static str> {
    let name_at = |i: u32| code.get_const(i).unwrap_or("");
    let is_array = |n: &str| n.contains('(') && n.ends_with(')');
    match op {
        OpCode::StoreLocal(s) => Some(store_name(code, false, Some(*s as usize))),
        OpCode::StoreLocalPop(s) | OpCode::SubEndStoreLocalPop(s) => {
            Some(store_name(code, false, Some(u32::from(*s) as usize)))
        }
        OpCode::StoreVar(i) => {
            let name = name_at(*i);
            let arr = is_array(name);
            let slot = if arr {
                array_base_slot(code, name)
            } else {
                local_slot_of(code, name)
            };
            Some(store_name(code, arr, slot))
        }
        OpCode::StoreVarPop(i) | OpCode::SubEndStoreVarPop(i) => {
            let name = name_at(u32::from(*i));
            let arr = is_array(name);
            let slot = if arr {
                array_base_slot(code, name)
            } else {
                local_slot_of(code, name)
            };
            Some(store_name(code, arr, slot))
        }
        OpCode::IncrLocal(s, _) | OpCode::IncrLocalStack(s) => {
            Some(incr_name(code, false, Some(*s as usize), true))
        }
        OpCode::IncrLocalLocal(s, _) => Some(incr_name(code, false, Some(*s as usize), true)),
        OpCode::IncrLocalPop(s, _)
        | OpCode::SubEndIncrLocalStack(s)
        | OpCode::BeginCmdIncrLocalPop(_, s, _)
        | OpCode::ForNextIncrLocal(_, s, _, _) => {
            Some(incr_name(code, false, Some(u32::from(*s) as usize), true))
        }
        OpCode::IncrVar(i, _) | OpCode::IncrVarStack(i) => {
            let name = name_at(*i);
            let arr = is_array(name);
            let slot = if arr {
                array_base_slot(code, name)
            } else {
                local_slot_of(code, name)
            };
            Some(incr_name(code, arr, slot, true))
        }
        OpCode::IncrVarPop(i, _)
        | OpCode::SubEndIncrVarStack(i)
        | OpCode::BeginCmdIncrVarPop(_, i, _)
        | OpCode::ForNextIncrVar(_, i, _, _) => {
            let name = name_at(u32::from(*i));
            let arr = is_array(name);
            let slot = if arr {
                array_base_slot(code, name)
            } else {
                local_slot_of(code, name)
            };
            Some(incr_name(code, arr, slot, true))
        }
        OpCode::LappendLocal(s) => Some(lappend_name(code, false, Some(*s as usize))),
        OpCode::LappendSlotSlot(_, s) => {
            Some(lappend_name(code, false, Some(u32::from(*s) as usize)))
        }
        OpCode::LappendVar(i) => {
            let name = name_at(*i);
            let arr = is_array(name);
            let slot = if arr {
                array_base_slot(code, name)
            } else {
                local_slot_of(code, name)
            };
            Some(lappend_name(code, arr, slot))
        }
        OpCode::LappendVarVar(_, i) => {
            let name = name_at(u32::from(*i));
            let arr = is_array(name);
            let slot = if arr {
                array_base_slot(code, name)
            } else {
                local_slot_of(code, name)
            };
            Some(lappend_name(code, arr, slot))
        }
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
        let src = ws.slice(source);
        match src.strip_prefix("{*}") {
            Some(rest) => !(rest.starts_with('{') && rest.ends_with('}')),
            None => false,
        }
    });
    if expanded_dynamic {
        return Some("invokeExpanded");
    }
    let cmd_name = words.first().map(|v| v.as_str()).unwrap_or("");
    let literal_cmd = word_srcs
        .first()
        .map(|ws| src_word_is_literal(ws.slice(source)))
        .unwrap_or(false);
    if literal_cmd && super::eval::is_ensemble_name(cmd_name) {
        // file 数据错误面：oracle 把子命令解析名记为调用帧
        // （`invokeStk ::tcl::file::<sub> <args...>`）；wrong-args 与
        // rename/copy/attributes 族仍是 invokeReplace（oracle 钉形
        // 2026-12-14，f7/f8 探针矩阵）。
        if cmd_name == "file" && !msg.starts_with("wrong # args") {
            let sub = words.get(1).map(|v| v.as_str()).unwrap_or("");
            if matches!(
                sub,
                "separator"
                    | "system"
                    | "type"
                    | "atime"
                    | "mtime"
                    | "size"
                    | "stat"
                    | "lstat"
                    | "readlink"
                    | "mkdir"
                    | "link"
                    | "delete"
            ) {
                return Some(super::eval::INNER_FILE_SUB);
            }
        }
        return Some("invokeReplace");
    }
    if !literal_cmd {
        return None;
    }
    let literal_word = |i: usize| {
        word_srcs
            .get(i)
            .map(|ws| src_word_is_literal(ws.slice(source)))
            .unwrap_or(false)
    };
    let word = |i: usize| words.get(i).map(|v| v.as_str()).unwrap_or("");
    match cmd_name {
        "regexp" => {
            if msg.starts_with("cannot compile regular expression pattern") {
                Some(super::eval::INNER_RAW_WORDS)
            } else {
                None
            }
        }
        "unset" => {
            let quoted = msg.strip_prefix("can't unset \"")?.split('"').next()?;
            let arr = quoted.contains('(') && quoted.ends_with(')');
            Some(unset_name(code, arr))
        }
        "append" => {
            if msg.starts_with("can't set \"") && literal_word(1) {
                let name = word(1);
                let arr = name.contains('(') && name.ends_with(')');
                let slot = if arr {
                    array_base_slot(code, name)
                } else {
                    local_slot_of(code, name)
                };
                Some(append_name(code, arr, slot))
            } else {
                None
            }
        }
        "incr" => {
            if words.len() == 3 && literal_word(1) && !literal_word(2) {
                let name = word(1);
                let arr = name.contains('(') && name.ends_with(')');
                let slot = if arr {
                    array_base_slot(code, name)
                } else {
                    local_slot_of(code, name)
                };
                Some(incr_name(code, arr, slot, false))
            } else {
                None
            }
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
    if code.locals_mode || code.lexical_ctx {
        match local_slot_of(code, name) {
            Some(slot) if slot >= 256 => "loadScalar4",
            _ => "loadScalar1",
        }
    } else {
        "loadStk"
    }
}

/// 数组元素整体读取失败的 opcode 名（locals 单元槽位 >255 → loadArray）。
fn array_load_name(code: &ByteCode, name: &str) -> &'static str {
    let base = name.split('(').next().unwrap_or(name);
    match local_slot_of(code, base) {
        Some(slot) if slot >= 256 => "loadArray4",
        _ => "loadArray1",
    }
}

/// 变量读取失败的操作码名（vm 局部槽位 / 名键单元直接由 op 决定）。
fn word_op_inner_hint(code: &ByteCode, op: &OpCode, msg: &str) -> Option<&'static str> {
    if let Some(h) = write_op_inner_hint(code, op) {
        return Some(h);
    }
    let quoted = msg.strip_prefix("can't read \"")?.split('"').next()?;
    match op {
        OpCode::LoadLocal(slot) => Some(if *slot < 256 {
            "loadScalar1"
        } else {
            "loadScalar4"
        }),
        OpCode::LoadArrayElem(slot) => Some(if *slot < 256 {
            "loadArray1"
        } else {
            "loadArray4"
        }),
        OpCode::LappendLocal(slot) => Some(if *slot < 256 {
            "loadScalar1"
        } else {
            "loadScalar4"
        }),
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
            let qualified = name.contains("::");
            let array_ref = name.contains('(') && name.ends_with(')');
            if qualified {
                // 限定名永远走通用变量装载（loadStk）。
                Some("loadStk")
            } else if array_ref && name == quoted {
                // 数组元素整体读取失败：locals 单元隐式局部数组槽。
                if code.locals_mode || code.lexical_ctx {
                    Some(array_load_name(code, name))
                } else {
                    Some("loadArrayStk")
                }
            } else if code.locals_mode || code.lexical_ctx {
                // 普通标量 / 下标变量读取失败。
                Some(scalar_load_name(code, name))
            } else {
                Some("loadStk")
            }
        }
        _ => None,
    }
}

fn unwind_subs(interp: &mut Interp, code: &ByteCode, st: &mut VmState, e: &Error, flow: bool) {
    // expr 抑制臂出现过（本 unwind 内任一 Expr 区写了抑制 pending）
    // ——其后所有 Sub 越界提交跳过（tclsh 对替换源错误不落 expr 帧，
    // 其内层/外层替换帧一并抑制——E 钉形）。
    let mut suppressed = false;
    while let Some(region) = pop_region(interp, st) {
        match region {
            Region::Sub(site_idx) => {
                let site = &code.sites[site_idx];
                let text = site.text.slice(&code.source);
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
                if !flow && !suppressed {
                    interp.err_pending_supersede();
                } else if !flow {
                    // expr 抑制后的覆写：旧 pending（抑制帧）丢弃。
                    interp.error_state.clear_pending_top();
                    interp.error_state.set_err_pending_unit_frame(false);
                }
                // 行号随帧走（append 时才更新 err_line）。err_line =
                // 内层失败命令的**单元相对行**（X15 行基律 2026-12-07：
                // 内联括号内容行 = 单元绝对行——flip 后 err_line 已是
                // 体/单元相对真值，旧「属主行 + 括号相对内容行 - 1」折
                // 叠双计平移——we5/D 双钉形 = err_line 直取（两形皆 2）。
                interp.error_state.set_pending_top(Some((
                    text.to_string(),
                    st.entry_offset + site.line as usize,
                    Some(interp.error_state.err_line().max(site.line as usize)),
                )));
                interp.error_state.set_err_pending_unit_frame(true);
                // A word/operand bracket error is a substitution-origin
                // error: an enclosing expr region must not append its own
                // `expr {...}` frame (tclsh suppresses it).
                interp.error_state.set_err_from_subst(true);
            }
            Region::Expr(site_idx) => {
                let site = &code.sites[site_idx];
                let text = site.text.slice(&code.source);
                let line = st.entry_offset + site.line as usize;
                // An expr region appends its `expr {...}` frame only for
                // the expr evaluator's own errors (no accumulated frames
                // yet).  An error that already logged a frame came from a
                // command substitution (or a nested expr), and tclsh
                // suppresses every enclosing expr frame in that case.
                let substitution_origin =
                    interp.error_state.info_is_some() || interp.error_state.take_err_from_subst();
                if flow || substitution_origin {
                    interp.error_state.set_pending_top(Some((
                        text.to_string(),
                        line,
                        Some(site.line as usize),
                    )));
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
            Region::Body(site_idx) | Region::Next(site_idx) | Region::Cond(site_idx) => {
                if flow {
                    let site = &code.sites[site_idx];
                    interp.error_state.set_pending_top(Some((
                        site.text.slice(&code.source).to_string(),
                        st.entry_offset + site.line as usize,
                        Some(site.line as usize),
                    )));
                } else if interp.in_file_script
                    && !st.bodies.iter().any(|r| {
                        matches!(
                            r,
                            Region::Body(_) | Region::Next(_) | Region::BodyFramed(_, _)
                        )
                    })
                {
                    // 文件执行语境（tclsh TclEvalEx 逐命令）：文件级
                    // if/while/for 字面体经 TEOV 分派，体错误在命令边界
                    // 记帧——while/for 先挂 ("while"/"for" body line N)
                    // / ("for" loop-end command) 出口帧，再由本帧的
                    // harness append 记命令 invoker 帧（外层命令的帧走
                    // 既有 Sub defer）。只有**最外层**体区域记帧：嵌套
                    // 在别的体内的构造属于其编译单元（tclsh 内联），
                    // 无帧（p20d 实测钉形）。
                    let site = &code.sites[site_idx];
                    let text = site.text.slice(&code.source);
                    let first = site
                        .word_srcs
                        .first()
                        .map(|sp| sp.slice(&code.source).to_string());
                    let is_next = matches!(region, Region::Next(_));
                    // 体帧行基（fuzz f000054 族，perf/wave2）：err_line 是
                    // **最内层日志命令**的行——rtcl 的词括号失败在内层新
                    // 单元记**括号相对**行（tclsh 文件语境的 errorLine 同
                    // 为内层单元相对——k2 钉形 -errorline=1），但 tclsh 的
                    // 体是编译单元、括号词内联进同单元，体出口帧读到的
                    // errorLine 恰为体相对行。结构差下 rtcl 改用本次错误
                    // 的词括号 defer 行（属主命令的绝对行——exec_inner 的
                    // word-op defer 与下方 Sub 臂同源同值）作基，减体首行
                    // 还原体相对行；无 defer（体内直接失败，err_line 已
                    // 是绝对行）回落 err_line。跨行括号的最内层内联命令
                    // 行残差（l1 钉形）双引擎同形（jit fi.site 同取属主）。
                    let pending_line = interp.error_state.pending_top_line();
                    match first.as_deref() {
                        Some("while") if !is_next => {
                            // 体相对行 = 行基 - 体首行 + 1（体首字 =
                            // 最后一个词的源跨度）。
                            let n = site
                                .word_srcs
                                .last()
                                .map(|sp| {
                                    let start = (sp.start as usize).min(code.source.len());
                                    let open_line = 1 + code.source[..start]
                                        .bytes()
                                        .filter(|b| *b == b'\n')
                                        .count();
                                    pending_line
                                        .unwrap_or(interp.error_state.err_line())
                                        .saturating_sub(open_line - 1)
                                })
                                .unwrap_or_else(|| {
                                    pending_line.unwrap_or(interp.error_state.err_line())
                                });
                            if let Some(info) = interp.error_state.info_mut() {
                                let _ = write!(info, "\n    (\"while\" body line {})", n);
                            }
                            let line = st.entry_offset + site.line as usize;
                            interp.err_harness_frame_words(
                                e.message_text().as_str(),
                                text,
                                line,
                                None,
                                None,
                            );
                        }
                        Some("for") => {
                            if is_next {
                                // tclsh 的 loop-end 出口帧无行号
                                // （p20a 实测钉形）。
                                interp.err_exit_frame_raw("\"for\" loop-end command");
                            } else {
                                let n = site
                                    .word_srcs
                                    .last()
                                    .map(|sp| {
                                        let start = (sp.start as usize).min(code.source.len());
                                        let open_line = 1 + code.source[..start]
                                            .bytes()
                                            .filter(|b| *b == b'\n')
                                            .count();
                                        pending_line
                                            .unwrap_or(interp.error_state.err_line())
                                            .saturating_sub(open_line - 1)
                                    })
                                    .unwrap_or_else(|| {
                                        pending_line.unwrap_or(interp.error_state.err_line())
                                    });
                                if let Some(info) = interp.error_state.info_mut() {
                                    let _ = write!(info, "\n    (\"for\" body line {})", n);
                                }
                            }
                            let line = st.entry_offset + site.line as usize;
                            interp.err_harness_frame_words(
                                e.message_text().as_str(),
                                text,
                                line,
                                None,
                                None,
                            );
                        }
                        Some("if") => {
                            // if 只有命令 invoker 帧，无体帧（tclsh
                            // Tcl_IfObjCmd 无 body appender；p6a/p20d）。
                            let line = st.entry_offset + site.line as usize;
                            interp.err_harness_frame_words(
                                e.message_text().as_str(),
                                text,
                                line,
                                None,
                                None,
                            );
                        }
                        _ => {}
                    }
                }
            }
            Region::BodyFramed(site_idx, lmap) => {
                let site = &code.sites[site_idx];
                let text = site.text.slice(&code.source);
                let line = st.entry_offset + site.line as usize;
                if flow {
                    interp.error_state.set_pending_top(Some((
                        text.to_string(),
                        line,
                        Some(site.line as usize),
                    )));
                } else {
                    // 体帧行基 = 词括号 defer 行（见上方 Body/Next 臂注）：
                    // foreach 体内词括号失败的 err_line 是内层括号单元的
                    // 括号相对行（fuzz f000246），defer 行（属主命令绝对
                    // 行）减体首行才是 tclsh 体相对行。仅文件语境（proc
                    // 体编译语境的 err_line 已是单元绝对行，保持原口径）。
                    if interp.in_file_script {
                        let base = interp.error_state.pending_top_line();
                        let n = site.word_srcs.last().map(|sp| {
                            let start = (sp.start as usize).min(code.source.len());
                            let open_line =
                                1 + code.source[..start].bytes().filter(|b| *b == b'\n').count();
                            base.unwrap_or(interp.error_state.err_line())
                                .saturating_sub(open_line - 1)
                        });
                        if let Some(n) = n {
                            interp.error_state.set_err_line(n);
                        }
                    }
                    let tag = if lmap {
                        "\"lmap\" body"
                    } else {
                        "\"foreach\" body"
                    };
                    interp.err_exit_frame(tag);
                    // The foreach command's own harness frame follows
                    // immediately (`invoked from within`) — tclsh logs it
                    // before the error escapes the foreach command.
                    interp.err_harness_frame_words(
                        e.message_text().as_str(),
                        text,
                        line,
                        None,
                        None,
                    );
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
        let site = &code.sites[st.cur_site];
        interp.error_state.set_pending_top(Some((
            site.text.slice(&code.source).to_string(),
            st.entry_offset + site.line as usize,
            Some(site.line as usize),
        )));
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

#[cfg(target_family = "wasm")]
static PROC_BODY_EXECUTOR: std::sync::OnceLock<Option<ProcBodyExecutor>> =
    std::sync::OnceLock::new();

/// Register the proc-body JIT hook (Wasm targets only — wasm32/wasm64).
/// Native builds always execute via the interpreter (failsafe branch) and
/// ignore hook registration with zero runtime overhead.
pub fn set_proc_body_executor(executor: Option<ProcBodyExecutor>) {
    #[cfg(target_family = "wasm")]
    {
        let _ = PROC_BODY_EXECUTOR.set(executor);
    }
    #[cfg(not(target_family = "wasm"))]
    {
        let _ = executor;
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
    if let Ok(mut hooks) = hooks.lock() {
        hooks.push(hook);
    }
}

/// Backward-compatible registration: `Some` adds a hook, `None` is a no-op.
pub fn set_interp_teardown_hook(hook: Option<InterpTeardownHook>) {
    if let Some(hook) = hook {
        add_interp_teardown_hook(hook);
    }
}

pub(crate) fn run_interp_teardown_hook(interp: *mut Interp) {
    if let Some(hooks) = INTERP_TEARDOWN_HOOKS.get() {
        if let Ok(hooks) = hooks.lock() {
            for f in hooks.iter() {
                f(interp);
            }
        }
    }
}

/// Retired-compiled-unit hook: called when a proc's `ByteCode` is dropped
/// by the interpreter (redefinition/deletion/local-proc pop), so an
/// external engine can evict module/pool entries keyed by that pointer
/// instead of retaining them until its cache cap.
pub type ByteCodeRetireHook = fn(*const ByteCode);

static BYTECODE_RETIRE_HOOK: std::sync::OnceLock<Option<ByteCodeRetireHook>> =
    std::sync::OnceLock::new();

pub fn set_bytecode_retire_hook(hook: Option<ByteCodeRetireHook>) {
    let _ = BYTECODE_RETIRE_HOOK.set(hook);
}

pub(crate) fn run_bytecode_retire_hook(code: *const ByteCode) {
    if let Some(Some(f)) = BYTECODE_RETIRE_HOOK.get() {
        f(code);
    }
}

/// M4「定义即编译」seam（Chez/Racket CS 模式）：named proc 定义点
/// （`cmd_proc`，bytecode 编译之后）调用，JIT 引擎（若注册）就地发射
/// 并缓存 wasm 模块——首调用免编译延迟；编译拒绝的体落负缓存，调用
/// 面不再每调用重试 emit。单线程同步执行（rtcl 语义）；定义线程 =
/// 执行线程。运行门与 Site A 调用门同构（fallback/epoch/
/// bytecode_applicable）——只有后续调用可能真正执行的体才值得预编译，
/// 门失败的体静默跳过（解释器兜底，零风险面）。
pub type ProcPrecompileHook = fn(&mut Interp, &Rc<ByteCode>);

#[cfg(target_family = "wasm")]
static PROC_PRECOMPILE_HOOK: std::sync::OnceLock<Option<ProcPrecompileHook>> =
    std::sync::OnceLock::new();

/// Register the definition-point precompile hook (Wasm targets only —
/// wasm32/wasm64). Native builds always interpret and treat this as a no-op.
pub fn set_proc_precompile_hook(hook: Option<ProcPrecompileHook>) {
    #[cfg(target_family = "wasm")]
    {
        let _ = PROC_PRECOMPILE_HOOK.set(hook);
    }
    #[cfg(not(target_family = "wasm"))]
    {
        let _ = hook;
    }
}

/// JIT 定义点钩子在席？（wasm 面——native 恒否。）进程级编译快照
/// （boot_snapshot）以它为整层旁路门：共享单元的 `serial`/`jit_skip`
/// 位是单元身份态，JIT 在席时预置层不做跨 Interp 共享。
pub(crate) fn proc_precompile_hook_registered() -> bool {
    #[cfg(target_family = "wasm")]
    {
        matches!(PROC_PRECOMPILE_HOOK.get(), Some(Some(_)))
    }
    #[cfg(not(target_family = "wasm"))]
    {
        false
    }
}

// perf-lint:expect(PERF009, reason = "forwards ByteCode Rc identity to JIT precompile hook")
pub(crate) fn run_proc_precompile_hook(interp: &mut Interp, code: &Rc<ByteCode>) {
    #[cfg(not(target_family = "wasm"))]
    {
        let _ = (interp, code);
        return;
    }
    #[cfg(target_family = "wasm")]
    {
        if code.fallback
            || code.epoch != interp.tier1_epoch
            || !bytecode_applicable(interp)
            // F4 诊断模式：JIT 关（诊断面 = 纯字节码 VM）。
            || vm_diag_mode()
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
}

/// Site A hook probe: returns the JIT executor's result when one is
/// installed on a Wasm target (wasm32/wasm64) and it accepts this body;
/// always `None` on native builds (native is the failsafe interpreter branch).
#[inline]
pub(crate) fn proc_body_executor(
    interp: &mut Interp,
    // perf-lint:expect(PERF009, reason = "forwards ByteCode Rc identity to JIT executor hook")
    code: &Rc<ByteCode>,
) -> Option<crate::error::Result<Value>> {
    #[cfg(not(target_family = "wasm"))]
    {
        let _ = (interp, code);
        None
    }
    #[cfg(target_family = "wasm")]
    {
        // F4 诊断模式：JIT 关（诊断面 = 纯字节码 VM）。
        if vm_diag_mode() {
            return None;
        }
        let f = (*PROC_BODY_EXECUTOR.get().unwrap_or(&None))?;
        f(interp, code)
    }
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
pub(crate) struct SuspendedState {
    inner: Box<VmState>,
}

impl SuspendedState {
    fn take(self) -> Box<VmState> {
        self.inner
    }
    /// Push the resumed value onto the frozen operand stack — it becomes
    /// the suspended command's return value (yield's resume result).
    pub(crate) fn stack_push(&mut self, v: crate::value::Value) {
        self.inner.stack.push(v);
    }

    /// mem_epoch park 守卫（census R5/§4.1 族 5）：协程挂起冻结的执行
    /// 状态（操作数栈 + scratch）寿命任意长——批量判别提升（幂等；
    /// consts = 池驻 Rc，恒堆不触）。
    pub(crate) fn promote_region_values(&mut self) {
        for v in self.inner.stack.iter_mut() {
            v.promote_if_region();
        }
        for v in self.inner.scratch.iter_mut() {
            v.promote_if_region();
        }
    }

    /// Whether this frozen level owns the CallFrame above its base (a
    /// proc body level): the resume replay pops the level's frame on
    /// completion only when this is true.
    pub(crate) fn owns_frame(&self) -> bool {
        self.inner.owns_frame
    }
    /// Whether this level froze at a dispatched-Rust-loop op (pc points
    /// AT the op; the replay re-runs it): the resume feed is routed into
    /// the loop resume, not the operand stack.
    pub(crate) fn is_rust_resume(&self) -> bool {
        self.inner.rust_resume.is_some()
    }
    /// Route the resume feed into the loop resume (the innermost level's
    /// completion value the loop command consumes on re-entry).
    pub(crate) fn set_resume_feed(&mut self, v: crate::value::Value) {
        if let Some(rr) = self.inner.rust_resume.as_mut() {
            rr.feed = v;
        }
    }
}

/// Run `code`, adopting a previously frozen state instead of a pooled
/// fresh one (coroutine resume).  On [`Error::Suspend`] the state freezes
/// into [`Interp::coro_chain`] instead of returning to the pool.
pub(crate) fn exec_bytecode(
    interp: &mut Interp,
    // perf-lint:expect(PERF009, reason = "borrows ByteCode Rc for const_pool lookup and conditional clone")
    code: &Rc<ByteCode>,
) -> Result<Value> {
    crate::interp::dbgtrace::event("unit", "");
    exec_bytecode_with(interp, code, None, None)
}

pub(crate) fn exec_bytecode_adopt(
    interp: &mut Interp,
    // perf-lint:expect(PERF009, reason = "borrows ByteCode Rc for const_pool lookup and conditional clone")
    code: &Rc<ByteCode>,
    state: SuspendedState,
) -> Result<Value> {
    exec_bytecode_with(interp, code, Some(state.take()), None)
}

/// Execute the coroutine's synthetic ENTRY unit: the invocation values
/// are seeded onto the (otherwise empty) operand stack verbatim — value
/// identity preserved — and the unit's `DynCall` dispatches them.  A
/// mid-command suspend freezes THIS unit (frameless level: the entry
/// command may itself be a `yield` — coroutine-1.5/1.6).
pub(crate) fn exec_bytecode_seeded(
    interp: &mut Interp,
    // perf-lint:expect(PERF009, reason = "forwards shared ByteCode Rc identity to exec_bytecode")
    code: &Rc<ByteCode>,
    words: &[Value],
) -> Result<Value> {
    exec_bytecode_with(interp, code, None, Some(words))
}

fn exec_bytecode_with(
    interp: &mut Interp,
    // perf-lint:expect(PERF009, reason = "borrows ByteCode Rc for const_pool lookup and conditional clone")
    code: &Rc<ByteCode>,
    adopt: Option<Box<VmState>>,
    seed: Option<&[Value]>,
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
    let saved_source = std::mem::replace(&mut interp.cur_source, Rc::clone(&code.source));
    let saved_cl_locs = std::mem::replace(&mut interp.cur_cl_locs, code.cl_locs.clone());
    let saved_text = std::mem::replace(
        &mut interp.cur_cmd_text,
        rtcl_parser::SrcSpan { start: 0, end: 0 },
    );
    let saved_line = std::mem::replace(&mut interp.cur_cmd_line, 0);
    let saved_srcs = std::mem::replace(
        &mut interp.cur_cmd_word_srcs,
        super::util::WordSrcs::empty(),
    );
    // The unit "acts at" this offset: nested evals (EvalScript →
    // `Interp::eval`) must see the same base the tree-walk would have
    // left installed (e.g. a `while` body rebased by cmd_while).
    interp.line_offset = entry_offset;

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
        && interp.syms.borrow().get(interp.current_namespace) == "::"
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
                let mut st = interp.vm_pool.take(entry_offset);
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
        let same = st
            .consts_code
            .as_ref()
            .map(|c| Rc::ptr_eq(c, code))
            .unwrap_or(false);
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
            refresh_unit_consts(interp, code, &mut st);
        }
        let r = exec_inner(interp, code, &mut st);
        if r.as_ref().err().map(|e| e.is_suspend()).unwrap_or(false) {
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
fn top_slots_setup(interp: &mut Interp, code: &ByteCode) -> bool {
    let top_active = code.toplevel_slots
        && interp.frames.is_empty()
        && interp.syms.borrow().get(interp.current_namespace) == "::"
        && interp.interactive_link.is_none()
        && interp.debug.n_trace_hosts == 0
        // F2：exec trace 在席时槽 op 绕过分派（漏 enterstep/enter）——
        // 降级名路径，与变量 trace 宿主同一守卫面。
        && interp.debug.exec_traces.is_empty()
        // C1：eval 级链接（根表条目 Var.link）在席 → 槽装配降级名路径。
        && interp.var_arena.root().link_count() == 0;
    if !top_active {
        return false;
    }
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
    true
}

/// 池取 miss 的字面量池/站点表装配（原 exec_bytecode_with 内联块逐字
/// 保持）：字面量池封顶溢出即整族清空，miss 惰性回插——调用方恒持
/// `Rc`，回插后必命中。
#[inline(never)]
// perf-lint:expect(PERF009, reason = "const_pool lookup by Rc::as_ptr and pins Rc::clone into VmState")
fn refresh_unit_consts(interp: &mut Interp, code: &Rc<ByteCode>, st: &mut VmState) {
    let (consts, cmd_sites) = match interp.const_pool_get(code) {
        Some((v, s)) => (Some(v), Some(s)),
        None => {
            interp.const_pool_insert(code);
            interp
                .const_pool_get(code)
                .map(|(v, s)| (Some(v), Some(s)))
                .unwrap_or((None, None))
        }
    };
    st.consts = consts;
    st.cmd_sites = cmd_sites;
    st.consts_code = Some(Rc::clone(code));
}

/// BeginCmd 系 op（含全部 PR#2 融合形态）的 site 下标——命令边界。
/// D2 第一步：成员判定与 site 提取改读 [`rtcl_ir::opspec::OPS`] 行
/// （`site_open` = 字段 0 是 Site32 操作数），不再各持一份 match。
fn begin_cmd_site(op: &OpCode) -> Option<u32> {
    let (idx, fields) = rtcl_ir::opspec::decompose(op);
    let spec = &rtcl_ir::opspec::OPS[idx as usize];
    if spec.site_open {
        Some(fields[0] as u32)
    } else {
        None
    }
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

fn exec_inner(interp: &mut Interp, code: &ByteCode, st: &mut VmState) -> Result<Value> {
    let ops = code.ops();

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
        // SAFETY: the check above proves `st.pc` in-bounds.
        let op = unsafe { ops.get_unchecked(st.pc) };
        st.pc += 1;
        // ④ Tier1 中途重定义（e1-e3 探针）：bump 后本单元的折叠 op 失效
        // ——从当前命令起改走树走查（上下文保持：namespace/词法/
        // line_offset 已由 exec_bytecode 就位；083537a 实验的
        // eval(remaining) 因重置单元上下文回退）。site 起点非顶层命令
        // 起点（命令中段的 bump——括号/体内重定义）时维持现状（记录
        // 分歧：重进入点只支持命令边界）。
        if interp.tier1_epoch != code.epoch {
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
        // largest single item on the loop benches.  Each arm runs the same
        // shared helper `exec_op` runs for that variant — or, for the
        // one-liners, its verbatim body — so the two dispatch paths stay
        // one semantic source; every other op, and every fallback inside a
        // helper, funnels through `exec_op` exactly as before.
        let r: Result<()> = match op {
            // ── Stack ───────────────────────────────────────────────────
            OpCode::PushConst(idx) => {
                op_push_const(st, code, *idx);
                Ok(())
            }
            OpCode::PushConstWide(idx) => {
                op_push_const_wide(st, code, *idx);
                Ok(())
            }
            OpCode::PushEmpty => {
                st.stack.push(Value::empty());
                Ok(())
            }
            OpCode::PushInt(n) => {
                st.stack.push(Value::from_int(*n));
                Ok(())
            }
            OpCode::PushTrue => {
                st.stack.push(Value::from_bool(true));
                Ok(())
            }
            OpCode::PushFalse => {
                st.stack.push(Value::from_bool(false));
                Ok(())
            }
            OpCode::Pop => {
                st.stack.pop();
                Ok(())
            }
            OpCode::Dup => {
                let v = st.top_val();
                st.stack.push(v);
                Ok(())
            }

            // ── Variables ───────────────────────────────────────────────
            OpCode::LoadVar(idx) => op_load_var(interp, code, st, *idx),
            OpCode::StoreVar(idx) => op_store_var(interp, code, st, *idx, true),
            OpCode::StoreVarStk => op_store_var_stk(interp, st),
            OpCode::StoreVarPop(idx) => op_store_var(interp, code, st, u32::from(*idx), false),
            OpCode::IncrVar(idx, amount) => op_incr_var(interp, code, st, *idx, *amount),
            // 语句窗口四 op 不进热径 match——`_` 兜底已把它们路由到
            // exec_op 的表分派臂。本 match 的形状与基线逐字节同（代码
            // 增量会挪动 LLVM 内联预算：micro 矩阵 +2-5% 指令数漂移的
            // 定位，见 BASELINE 深水区节），窗口 op 每迭代至多一次，
            // exec_op 的 call+二次分派可忽略。
            OpCode::LoadLocal(slot) => op_load_local(interp, code, st, *slot),
            OpCode::StoreLocal(slot) => op_store_local(interp, code, st, *slot),
            OpCode::StoreLocalPop(slot) => op_store_local_pop(interp, code, st, *slot),
            OpCode::IncrLocal(slot, amount) => op_incr_local(interp, code, st, *slot, *amount),
            OpCode::IncrLocalLocal(slot, amount_slot) => {
                op_incr_local_local(interp, code, st, *slot, *amount_slot)
            }

            // ── Slot superinstructions ──────────────────────────────────
            OpCode::AddSlotSlot(a, b) => op_add_slot_slot(interp, code, st, *a, *b),
            OpCode::AddSlotImm(a, k) => op_add_slot_imm(interp, code, st, *a, *k),
            OpCode::CmpSlotSlot(a, b, cc) => op_cmp_slot_slot(interp, code, st, *a, *b, *cc),
            OpCode::CmpSlotImm(a, k, cc) => op_cmp_slot_imm(interp, code, st, *a, *k, *cc),
            OpCode::AddVarVar(a, b) => op_add_var_var(interp, code, st, *a, *b),
            OpCode::AddVarImm(a, k) => op_add_var_imm(interp, code, st, *a, *k),
            OpCode::CmpVarVar(a, b, cc) => op_cmp_var_var(interp, code, st, *a, *b, *cc),
            OpCode::CmpVarImm(a, k, cc) => op_cmp_var_imm(interp, code, st, *a, *k, *cc),

            // ── Fused slot pairs (the `fuse_slot_pairs` windows) ────────
            // One dispatch covers the producer and its consumer; the
            // helpers are the same ones `exec_op` routes to.
            OpCode::CmpSlotSlotJumpTrue(a, b, cc, t) => {
                op_cmp_ss_jump(interp, code, st, *a, *b, *cc, *t, true)
            }
            OpCode::CmpSlotSlotJumpFalse(a, b, cc, t) => {
                op_cmp_ss_jump(interp, code, st, *a, *b, *cc, *t, false)
            }
            OpCode::CmpSlotImmJumpTrue(a, k, cc, t) => {
                op_cmp_si_jump(interp, code, st, *a, *k, *cc, *t, true)
            }
            OpCode::CmpSlotImmJumpFalse(a, k, cc, t) => {
                op_cmp_si_jump(interp, code, st, *a, *k, *cc, *t, false)
            }
            OpCode::CmpVarVarJumpTrue(a, b, cc, t) => {
                op_cmp_vv_jump(interp, code, st, *a, *b, *cc, *t, true)
            }
            OpCode::CmpVarVarJumpFalse(a, b, cc, t) => {
                op_cmp_vv_jump(interp, code, st, *a, *b, *cc, *t, false)
            }
            OpCode::CmpVarImmJumpTrue(a, k, cc, t) => {
                op_cmp_vi_jump(interp, code, st, *a, *k, *cc, *t, true)
            }
            OpCode::CmpVarImmJumpFalse(a, k, cc, t) => {
                op_cmp_vi_jump(interp, code, st, *a, *k, *cc, *t, false)
            }
            OpCode::LappendSlotSlot(src, dst) => op_lappend_slot_slot(interp, code, *src, *dst),
            OpCode::LappendVarVar(src, dst) => op_lappend_var_var(interp, code, *src, *dst),
            OpCode::IncrVarPop(idx, amount) => op_incr_var_pop(interp, code, *idx, *amount),
            OpCode::BeginCmdSubMark(site) => op_begin_cmd_sub_mark(interp, code, st, *site),
            OpCode::ExprMarkBeginCmd(site) => op_expr_mark_begin_cmd(interp, code, st, *site),
            OpCode::BeginCmdPushConst(site, idx) => {
                op_begin_cmd_push_const(interp, code, st, *site, *idx)
            }
            OpCode::SubEndStoreLocalPop(slot) => {
                op_sub_end_store_local_pop(interp, code, st, *slot)
            }
            OpCode::SubEndStoreVarPop(idx) => op_sub_end_store_var_pop(interp, code, st, *idx),
            OpCode::SubEndReturn => op_sub_end_return(interp, code, st),
            OpCode::SwapToNextMark => {
                op_swap_to_next_mark(interp, code, st);
                Ok(())
            }
            OpCode::ForNextIncrLocal(site, slot, amount, t) => {
                op_for_next_incr_local(interp, code, st, *site, *slot, *amount, *t)
            }
            OpCode::ForNextIncrVar(site, idx, amount, t) => {
                op_for_next_incr_var(interp, code, st, *site, *idx, *amount, *t)
            }
            OpCode::NextMarkBeginCmd(site) => op_next_mark_begin_cmd(interp, code, st, *site),
            OpCode::BeginCmdIncrLocalPop(site, slot, amount) => {
                op_begin_cmd_incr_local_pop(interp, code, st, *site, *slot, *amount)
            }
            OpCode::BeginCmdIncrVarPop(site, idx, amount) => {
                op_begin_cmd_incr_var_pop(interp, code, st, *site, *idx, *amount)
            }
            OpCode::ForeachNextClose(info, body) => {
                op_foreach_next_close(interp, code, st, *info, *body)
            }
            OpCode::SlotSetAddSS {
                set_site,
                expr_site,
                a,
                b,
                dst,
            } => op_slot_set_add_ss(interp, code, st, *set_site, *expr_site, *a, *b, *dst),
            OpCode::VarSetAddVV {
                set_site,
                expr_site,
                a,
                b,
                dst,
            } => op_var_set_add_vv(interp, code, st, *set_site, *expr_site, *a, *b, *dst),
            // fib's per-call windows (×2/call) stay in the hot lane; the
            // rest of the fib family rides `exec_op` (keeping the hot-lane
            // match small measured faster for the fe/build loops).
            OpCode::PushConstSubMark(idx) => {
                op_push_const_sub_mark(interp, st, code, *idx);
                Ok(())
            }
            OpCode::SubSlotImm(a, k) => op_sub_slot_imm(interp, code, st, *a, *k),
            OpCode::SubEndDynCall(argc) => {
                sync_interp_site(interp, code, st);
                let r = op_sub_end_dyn_call(interp, code, st, *argc);
                st.guard_ok = false;
                r
            }
            OpCode::IncrLocalPop(slot, amount) => {
                if !interp.frame_slot_incr_discard(usize::from(*slot), *amount) {
                    let _ = incr_local_value(interp, code, u32::from(*slot), *amount)?;
                }
                Ok(())
            }

            // ── Arithmetic / comparison ─────────────────────────────────
            OpCode::Add => arith(st, '+'),
            OpCode::Sub => arith(st, '-'),
            OpCode::Mul => arith(st, '*'),
            OpCode::Div => arith(st, '/'),
            OpCode::Mod => op_int_mod(st),
            OpCode::Neg => {
                let a = st.pop_val();
                // 不用 `?`：一元操作数错误（`-$a` 的 cannot use …）与其他
                // 算术 op 一样走循环底部的错误处理器记命令帧——`?` 会从
                // exec_inner 直接返回，帧整体丢失（9.1：`expr {-$a}` 的
                // errorInfo 带 `while executing "expr {-$a}"` 帧，C16）。
                crate::types::expr_ops::op_neg(&a).map(|v| {
                    st.stack.push(v);
                })
            }
            OpCode::Eq => {
                let (a, b) = pop_pair(st);
                st.stack.push(crate::types::expr_ops::op_eq(&a, &b));
                Ok(())
            }
            OpCode::Ne => {
                let (a, b) = pop_pair(st);
                st.stack.push(crate::types::expr_ops::op_ne(&a, &b));
                Ok(())
            }
            OpCode::Lt => rel(st, "<"),
            OpCode::Gt => rel(st, ">"),
            OpCode::Le => rel(st, "<="),
            OpCode::Ge => rel(st, ">="),
            OpCode::StrEq => {
                let (a, b) = pop_pair(st);
                st.stack.push(crate::types::expr_ops::op_str_eq(&a, &b));
                Ok(())
            }
            OpCode::StrNe => {
                let (a, b) = pop_pair(st);
                st.stack.push(crate::types::expr_ops::op_str_ne(&a, &b));
                Ok(())
            }
            OpCode::Concat(n) => {
                op_concat(st, *n);
                Ok(())
            }

            // ── Control flow ────────────────────────────────────────────
            OpCode::Jump(t) => op_jump(interp, st, *t),
            OpCode::JumpTrue(t) => op_jump_if(interp, code, st, *t, true),
            OpCode::JumpFalse(t) => op_jump_if(interp, code, st, *t, false),

            // ── Loops / regions ─────────────────────────────────────────
            OpCode::LoopEnter { cont, brk } => {
                op_loop_enter(st, *cont, *brk);
                Ok(())
            }
            OpCode::LoopCond { start, end } => {
                if let Some(l) = st.loops.last_mut() {
                    l.cond_start = *start;
                    l.cond_end = *end;
                }
                Ok(())
            }
            OpCode::LoopExit => {
                // X13/for-6.17：循环离场截场兜底——条件域（CondMark 后
                // 置 SubEnd 的假出口路径）与任何区域泄漏截到入场基线。
                if let Some(l) = st.loops.last() {
                    let bl = l.bodies_len;
                    truncate_regions(interp, st, bl);
                }
                st.loops.pop();
                Ok(())
            }
            OpCode::BodyMark => {
                push_region(interp, code, st, Region::Body(st.cur_site));
                Ok(())
            }
            OpCode::BodyMarkFramed => {
                op_body_mark_framed(interp, code, st);
                Ok(())
            }
            OpCode::NextMark => {
                push_region(interp, code, st, Region::Next(st.cur_site));
                Ok(())
            }
            OpCode::CondMark => {
                push_region(interp, code, st, Region::Cond(st.cur_site));
                Ok(())
            }
            OpCode::SubMark => {
                push_region(interp, code, st, Region::Sub(st.cur_site));
                Ok(())
            }
            OpCode::ExprMark => {
                push_region(interp, code, st, Region::Expr(st.cur_site));
                Ok(())
            }
            OpCode::SubEnd => {
                op_sub_end(interp, code, st);
                Ok(())
            }
            OpCode::BeginCmd(site_idx) => op_begin_cmd(interp, code, st, *site_idx),

            // ── Inline foreach / break / continue ───────────────────────
            OpCode::ForeachStart { info, next, end } => {
                op_foreach_start(interp, code, st, *info, *next, *end)
            }
            OpCode::ForeachNext { info, body } => op_foreach_next(interp, code, st, *info, *body),
            OpCode::ForeachCollect => {
                op_foreach_collect(st);
                Ok(())
            }
            OpCode::ForeachEnd => {
                op_foreach_end(st);
                Ok(())
            }
            OpCode::Break => op_break(interp, st),
            OpCode::Continue => op_continue(interp, st),

            // ── Return / exit / meta ────────────────────────────────────
            // (Control-flow completions: the shared error handler below
            // propagates them framelessly, unchanged.)
            OpCode::Return => {
                interp.error_state.set_return_extra(Vec::new());
                let v = st.pop_val();
                Err(Error::ret(Some(v)))
            }
            OpCode::Exit(c) => Err(Error::exit(Some(*c))),
            OpCode::Nop | OpCode::Line(_) => Ok(()),

            // Everything else takes the table dispatch.
            _ => {
                sync_interp_site(interp, code, st);
                let r = exec_op(interp, code, op, st);
                st.guard_ok = false;
                r
            }
        };
        if let Err(e) = r {
            sync_interp_site(interp, code, st);
            // Control-flow completions propagate framelessly — except
            // break/continue that crossed a *dispatched command* or
            // *nested script* boundary inside an inline loop: exactly
            // what cmd_while/cmd_for catch from their body evals.
            // Level 1 belongs to this loop (jump); deeper levels
            // propagate decremented (loops.rs parity).
            if !interp.err_is_error(&e) && (e.is_break() || e.is_continue()) {
                if std::env::var_os("RTCL_X13_DBG").is_some() {
                    let fo = st.pc.checked_sub(1).map(|p| format!("pc{}", p));
                    eprintln!(
                        "X13CALL pc={} is_brk={} failop={:?}",
                        st.pc,
                        e.is_break(),
                        fo
                    );
                }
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
            if !interp.err_is_error(&e) {
                if e.is_suspend() {
                    // Coroutine suspension: the bytecode levels unwind
                    // WITHOUT deferring script-body frames — each
                    // exec_bytecode wrapper freezes its state into the
                    // suspend chain (see exec_bytecode_with).
                    return Err(e);
                }
                defer_flow_frame(interp, code, st, &e);
                return Err(e);
            }
            // D-3 残差：expr 错误的 INNER 条目 = syntax 特形（tclsh：
            // `INNER {syntax {msg} {完整 options 形}}`）。DivisionByZero
            // 是 expr 专属变体——在此预装；其他 expr 错误（非法函数等）
            // 仍走 invokeStk 形（诊断面残差记台账）。
            if matches!(e, crate::error::Error::DivisionByZero) && st.cur_site != usize::MAX {
                let site = &code.sites[st.cur_site];
                let line = st.entry_offset + site.line as usize;
                let msg = "divide by zero";
                let tec = "ARITH DIVZERO {divide by zero}";
                // opts 以列表构造（errorcode 三元素自动括引——与 tclsh
                // 的 dict 渲染一致）。
                let opts = crate::value::Value::from_list(&[
                    crate::value::Value::from_str("-code"),
                    crate::value::Value::from_str("1"),
                    crate::value::Value::from_str("-level"),
                    crate::value::Value::from_str("0"),
                    crate::value::Value::from_str("-errorcode"),
                    crate::value::Value::from_str(tec),
                    crate::value::Value::from_str("-errorinfo"),
                    crate::value::Value::from_str(msg),
                    crate::value::Value::from_str("-errorline"),
                    crate::value::Value::from_int(line as i64),
                ])
                .as_str()
                .to_string();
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
            if st.bodies.last().is_some_and(|r| r.site() == st.cur_site) {
                unwind_subs(interp, code, st, &e, false);
                return Err(e);
            }
            // Everything else appends this command's harness frame —
            // word-op failures through the substitution-aware branch,
            // dispatch/expr failures through the plain one.
            let site = &code.sites[st.cur_site];
            let text = site.text.slice(&code.source);
            let line = st.entry_offset + site.line as usize;
            let is_word_op = matches!(
                op,
                OpCode::LoadVar(_)
                    | OpCode::LoadLocal(_)
                    | OpCode::LoadArrayElem(_)
                    | OpCode::LappendLocal(_)
                    | OpCode::LappendVar(_)
                    | OpCode::LappendVarVar(_, _)
                    | OpCode::EvalScript
                    | OpCode::EvalExpr
                    | OpCode::EvalExprCond
            );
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
                let is_call_op = matches!(
                    op,
                    OpCode::Call { .. }
                        | OpCode::CallExpand { .. }
                        | OpCode::CallProc { .. }
                        | OpCode::DynCall { .. }
                        | OpCode::DynCallExpand { .. }
                        | OpCode::SubEndDynCall(_)
                        | OpCode::SubEndCall { .. }
                );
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

pub(crate) struct VmState {
    pub(crate) stack: Vec<Value>,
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
    pub(crate) bodies: Vec<Region>,
    /// Parallel to [`Self::bodies`]: whether that region pushed a TIP #280
    /// body CmdFrame (file-script inline bodies only).  Pop/truncate must
    /// retire exactly the frames the matching push created.
    region_frames: Vec<bool>,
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
    pub(crate) cur_site: usize,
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
        VmState {
            stack: Vec::with_capacity(16),
            owns_frame: false,
            rust_resume: None,
            loops: Vec::new(),
            foreaches: Vec::new(),
            bodies: Vec::new(),
            region_frames: Vec::new(),
            scratch: Vec::new(),
            consts: None,
            cmd_sites: None,
            consts_code: None,
            expand_base: 0,
            expand_base_stack: Vec::new(),
            cur_site: usize::MAX,
            pending_site: usize::MAX,
            guard_ok: false,
            limit_tick: 0,
            entry_offset,
            pc: 0,
        }
    }

    fn pop_val(&mut self) -> Value {
        self.stack.pop().unwrap_or_else(Value::empty)
    }

    fn top_val(&self) -> Value {
        self.stack.last().cloned().unwrap_or_else(Value::empty)
    }

    /// Move the current command's arguments off the stack into `scratch`
    /// (splicing `{*}` expansions), leaving the stack truncated at
    /// `from`.  Borrowing, not owning: the dispatch helpers take the
    /// buffer by reference and the buffer survives for the next command.
    fn collect_args_into_scratch(&mut self, from: usize) {
        self.scratch.clear();
        self.scratch.extend(self.stack.drain(from..));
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
pub(crate) struct VmPool {
    // Deliberate Box (see struct doc): pool pop/push must move an
    // 8-byte pointer, not the ~168-byte state.
    #[allow(clippy::vec_box)]
    // perf-lint:expect(PERF004, reason = "VmState pool pop/push moves an 8B pointer, not the ~168B state — deliberate Box (clippy vec_box whitelisted)")
    spare: Vec<Box<VmState>>,
}

impl VmPool {
    pub(crate) fn new() -> Self {
        VmPool { spare: Vec::new() }
    }

    fn take(&mut self, entry_offset: usize) -> Box<VmState> {
        match self.spare.pop() {
            Some(mut st) => {
                st.expand_base = 0;
                st.expand_base_stack.clear();
                st.cur_site = usize::MAX;
                st.pending_site = usize::MAX;
                st.guard_ok = false;
                st.entry_offset = entry_offset;
                st.pc = 0;
                st
            }
            None => Box::new(VmState::new(entry_offset)),
        }
    }

    fn give(&mut self, mut st: Box<VmState>) {
        st.stack.clear();
        st.expand_base = 0;
        st.expand_base_stack.clear();
        st.loops.clear();
        st.foreaches.clear();
        st.bodies.clear();
        st.region_frames.clear();
        st.scratch.clear();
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
}

// ---------------------------------------------------------------------------
// Shared op bodies
// ---------------------------------------------------------------------------
//
// The ops that make up a compiled loop's body are dispatched from two call
// sites — `exec_inner`'s inline hot lane and the `exec_op` table — and both
// run these bodies: one semantic source per op, `#[inline]` so the split is
// a code-shape device, not an abstraction boundary.

#[inline]
fn op_push_const(st: &mut VmState, code: &ByteCode, idx: u16) {
    let v = st
        .consts
        .as_deref()
        .and_then(|vs| vs.get(idx as usize))
        .cloned()
        .unwrap_or_else(|| {
            const_value(
                code,
                u32::from(idx),
                code.get_const(u32::from(idx)).unwrap_or(""),
            )
        });
    st.stack.push(v);
}

#[inline]
fn op_push_const_wide(st: &mut VmState, code: &ByteCode, idx: u32) {
    let v = st
        .consts
        .as_deref()
        .and_then(|vs| vs.get(idx as usize))
        .cloned()
        .unwrap_or_else(|| const_value(code, idx, code.get_const_wide(idx).unwrap_or("")));
    st.stack.push(v);
}

/// 常量池取值的单源：字节常量 → `Value::from_bytes`（串表示逐字节
/// Latin-1），其余 → 普通字符串。
#[inline]
pub(crate) fn const_value(code: &ByteCode, idx: u32, s: &str) -> Value {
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
    match interp.incr_var_fast(name, amount) {
        Some(v) => st.stack.push(v),
        None => {
            let args = [
                Value::from_str("incr"),
                Value::from_str(name),
                Value::from_int(amount),
            ];
            // dispatch's builtin arm resets first (fresh error state);
            // the fallback owns its errors the same way.
            interp.error_state.set_err_code_raised(false);
            let v = super::commands::misc::cmd_incr(interp, &args)?;
            st.stack.push(v);
        }
    }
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
    let v = load_local_value(interp, code, slot)?;
    st.stack.push(v);
    Ok(())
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

/// `[BeginCmd s, SubMark]`: set the site, then open the bracket region of
/// the just-set site.
#[inline]
fn op_begin_cmd_sub_mark(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    site: u32,
) -> Result<()> {
    op_begin_cmd(interp, code, st, site)?;
    push_region(interp, code, st, Region::Sub(st.cur_site));
    Ok(())
}

/// `[ExprMark, BeginCmd s]`: open the expression-operand region, then set
/// the site.
#[inline]
fn op_expr_mark_begin_cmd(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    site: u32,
) -> Result<()> {
    push_region(interp, code, st, Region::Expr(st.cur_site));
    op_begin_cmd(interp, code, st, site)
}

/// `[BeginCmd s, PushConst i]`: set the site, then push the constant (the
/// dispatch shape's name push).
#[inline]
fn op_begin_cmd_push_const(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    site: u32,
    idx: u16,
) -> Result<()> {
    op_begin_cmd(interp, code, st, site)?;
    op_push_const(st, code, idx);
    Ok(())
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
fn op_swap_to_next_mark(interp: &mut Interp, code: &ByteCode, st: &mut VmState) {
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
    push_region(interp, code, st, Region::Next(st.cur_site));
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
    push_region(interp, code, st, Region::Next(st.cur_site));
    op_begin_cmd(interp, code, st, site)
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
    op_begin_cmd(interp, code, st, site)?;
    if !interp.frame_slot_incr_discard(usize::from(slot), amount) {
        let _ = incr_local_value(interp, code, u32::from(slot), amount)?;
    }
    Ok(())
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
    op_begin_cmd(interp, code, st, site)?;
    op_incr_var_pop(interp, code, idx, amount)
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
    push_region(interp, code, st, Region::Sub(st.cur_site));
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
    push_region(interp, code, st, Region::Sub(st.cur_site));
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
    push_region(interp, code, st, Region::Sub(st.cur_site));
}

/// `[SubMark, BeginCmd s]` — the argument-bracket entry.
#[inline]
fn op_sub_mark_begin_cmd(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    site: u32,
) -> Result<()> {
    push_region(interp, code, st, Region::Sub(st.cur_site));
    op_begin_cmd(interp, code, st, site)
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
    push_region(interp, code, st, Region::Expr(st.cur_site));
    op_begin_cmd(interp, code, st, site)?;
    op_push_const(st, code, idx);
    Ok(())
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
    if let Some(va) = interp.frame_slot_imm(a as usize) {
        if let Some(diff) = va.checked_sub(k) {
            if ((i64::MIN >> 1)..=(i64::MAX >> 1)).contains(&diff) {
                st.stack.push(Value::from_imm(diff));
                return Ok(());
            }
        }
    }
    let va = slot_read_or_name(interp, code, a as usize)?;
    let vb = Value::from_int(k);
    let v = crate::types::expr_ops::numeric_binop(&va, &vb, '-')?;
    st.stack.push(v);
    Ok(())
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
    let va = slot_read_or_name(interp, code, a as usize)?;
    let vb = slot_read_or_name(interp, code, b as usize)?;
    let v = crate::types::expr_ops::numeric_binop(&va, &vb, '-')?;
    st.stack.push(v);
    Ok(())
}

/// `[SubEnd, DynCall argc]` — close the bracket region, then dispatch the
/// bracket-result call (the `DynCall` arm's exact body; the site cache
/// keys on `st.pc - 1`, which now names this fused op — the first
/// execution backfills it, every later one hits).
#[inline]
fn op_sub_end_dyn_call(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    argc: u16,
) -> Result<()> {
    op_sub_end(interp, code, st);
    let from = st.stack.len() - argc as usize;
    st.collect_args_into_scratch(from);
    let v = dispatch_site(interp, st, dispatch_dynamic)?;
    st.stack.push(v);
    Ok(())
}

/// `[SubEnd, Call { cmd_id, argc }]` — the cached-builtin twin.
#[inline]
fn op_sub_end_call(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    argc: u16,
) -> Result<()> {
    op_sub_end(interp, code, st);
    let from = st.stack.len() - argc as usize;
    st.collect_args_into_scratch(from);
    let v = dispatch_site(interp, st, dispatch_call)?;
    st.stack.push(v);
    Ok(())
}

/// `[SubEnd, Add]` — close the bracket region, then add.
#[inline]
fn op_sub_end_add(interp: &mut Interp, code: &ByteCode, st: &mut VmState) -> Result<()> {
    op_sub_end(interp, code, st);
    arith(st, '+')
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
    let info_ref = code.foreach_info(info).expect("foreach info index");
    let (idx, max) = {
        let ff = st.foreaches.last().expect("foreach frame");
        (ff.idx + 1, ff.iters)
    };
    if idx < max {
        interp.charge_step()?;
        st.foreaches.last_mut().unwrap().idx = idx;
        foreach_bind(interp, code, info_ref, st, idx)?;
        let (framed, lmap) = {
            let ff = st.foreaches.last().expect("foreach frame");
            (ff.framed, ff.lmap)
        };
        if framed {
            push_region(interp, code, st, Region::BodyFramed(st.cur_site, lmap));
        } else {
            push_region(interp, code, st, Region::Body(st.cur_site));
        }
        st.pc = body as usize;
    }
    // done → fall through to the closing ForeachEnd
    Ok(())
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
            None => {
                let args = [
                    Value::from_str("incr"),
                    Value::from_str(name()),
                    Value::from_int(amount),
                ];
                // dispatch's builtin arm resets first (fresh error state);
                // the fallback owns its errors the same way.
                interp.error_state.set_err_code_raised(false);
                super::commands::misc::cmd_incr(interp, &args)
            }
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
    let v = incr_local_value(interp, code, slot, amount)?;
    st.stack.push(v);
    Ok(())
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
    interp.error_state.set_err_code_raised(false);
    super::commands::misc::cmd_incr(
        interp,
        &[Value::from_str("incr"), Value::from_str(name), amount],
    )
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
    if let Some((va, vb)) = interp.frame_slot_imm_pair(a as usize, b as usize) {
        if let Some(sum) = va.checked_add(vb) {
            if ((i64::MIN >> 1)..=(i64::MAX >> 1)).contains(&sum) {
                st.stack.push(Value::from_imm(sum));
                return Ok(());
            }
        }
    }
    let va = slot_read_or_name(interp, code, a as usize)?;
    let vb = slot_read_or_name(interp, code, b as usize)?;
    let v = crate::types::expr_ops::numeric_binop(&va, &vb, '+')?;
    st.stack.push(v);
    Ok(())
}

#[inline]
fn op_add_slot_imm(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    a: u16,
    k: i64,
) -> Result<()> {
    if let Some(va) = interp.frame_slot_imm(a as usize) {
        if let Some(sum) = va.checked_add(k) {
            if ((i64::MIN >> 1)..=(i64::MAX >> 1)).contains(&sum) {
                st.stack.push(Value::from_imm(sum));
                return Ok(());
            }
        }
    }
    let va = slot_read_or_name(interp, code, a as usize)?;
    let vb = Value::from_int(k);
    let v = crate::types::expr_ops::numeric_binop(&va, &vb, '+')?;
    st.stack.push(v);
    Ok(())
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
    let va = slot_read_or_name(interp, code, a as usize)?;
    let vb = slot_read_or_name(interp, code, b as usize)?;
    st.stack.push(cmp_values(&va, &vb, cc));
    Ok(())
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
    let va = slot_read_or_name(interp, code, a as usize)?;
    let vb = Value::from_int(k);
    st.stack.push(cmp_values(&va, &vb, cc));
    Ok(())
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
    // 顶层标量直读快路径（单扫描+单探测）；None → 全语义链
    //（下标替换/数组/traces/namespace）。
    if let Some(v) = interp.read_var_scalar_top(name) {
        return Ok(v.clone());
    }
    let v = interp.eval_var_ref_at(name, site)?;
    Ok(v)
}

#[inline]
fn op_add_var_var(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    a: u16,
    b: u16,
) -> Result<()> {
    let va = var_read(interp, code, u32::from(a))?;
    let vb = var_read(interp, code, u32::from(b))?;
    let v = crate::types::expr_ops::numeric_binop(&va, &vb, '+')?;
    st.stack.push(v);
    Ok(())
}

#[inline]
fn op_add_var_imm(
    interp: &mut Interp,
    code: &ByteCode,
    st: &mut VmState,
    a: u16,
    k: i64,
) -> Result<()> {
    let va = var_read(interp, code, u32::from(a))?;
    let vb = Value::from_int(k);
    let v = crate::types::expr_ops::numeric_binop(&va, &vb, '+')?;
    st.stack.push(v);
    Ok(())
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
    let va = var_read(interp, code, u32::from(a))?;
    let vb = var_read(interp, code, u32::from(b))?;
    st.stack.push(cmp_values(&va, &vb, cc));
    Ok(())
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
    let va = var_read(interp, code, u32::from(a))?;
    st.stack.push(cmp_values(&va, &Value::from_int(k), cc));
    Ok(())
}

/// Fused `[CmpVarVar, JumpTrue/JumpFalse]` — the name-keyed twin of
/// [`op_cmp_ss_jump`].
#[inline]
#[allow(clippy::too_many_arguments)] // interp/code/st + the op's five operands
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
    let va = var_read(interp, code, u32::from(a))?;
    let vb = var_read(interp, code, u32::from(b))?;
    let cond = crate::types::expr_ops::cmp_bool(&va, &vb, cc);
    jump_if_bool(interp, code, st, cond, t, want, st.pc)?;
    Ok(())
}

/// Fused `[CmpVarImm, JumpTrue/JumpFalse]` — [`op_cmp_vv_jump`] with the
/// immediate operand.
#[inline]
#[allow(clippy::too_many_arguments)] // interp/code/st + the op's five operands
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
    let va = var_read(interp, code, u32::from(a))?;
    let cond = crate::types::expr_ops::cmp_bool(&va, &Value::from_int(k), cc);
    jump_if_bool(interp, code, st, cond, t, want, st.pc)?;
    Ok(())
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
    value: Value,
) -> Result<Value> {
    let name = code.get_const(name_idx).unwrap_or("");
    let mut value = value;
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

/// Fused `[LoadVar src, LappendVar dst, Pop]` — the name-keyed
/// `lappend <var> $value` statement: read the source (LoadVar's exact
/// path), append through [`lappend_var_impl`], discard the result.
#[inline]
fn op_lappend_var_var(interp: &mut Interp, code: &ByteCode, src: u16, dst: u16) -> Result<()> {
    let value = var_read(interp, code, u32::from(src))?;
    let _ = lappend_var_impl(interp, code, u32::from(dst), value)?;
    Ok(())
}

/// Fused `[IncrVar idx, Pop]` — [`op_incr_var`]'s ladder with the
/// discarded result.
#[inline]
fn op_incr_var_pop(interp: &mut Interp, code: &ByteCode, idx: u16, amount: i64) -> Result<()> {
    let name = code.get_const(u32::from(idx)).unwrap_or("");
    match interp.incr_var_fast(name, amount) {
        Some(_) => Ok(()),
        None => {
            let args = [
                Value::from_str("incr"),
                Value::from_str(name),
                Value::from_int(amount),
            ];
            // dispatch's builtin arm resets first (fresh error state);
            // the fallback owns its errors the same way.
            interp.error_state.set_err_code_raised(false);
            let _ = super::commands::misc::cmd_incr(interp, &args)?;
            // Pure 重分类补偿（步 2；合并验收修同 op_store_var）：fast
            // 回落 = cmd_incr 全链——限定名（`incr ::x`）经 set_var 的
            // ::leaf ts 臂写**槽格** → 必须 flush（落 pending）+ invalidate
            // （全局写面兜底），只 invalidate 会丢写。非限定名：cmd_incr
            // → set_var 的 ts 臂本就写槽格（pending 纪律），无需边界。
            if interp.top_slots.is_some() && has_ns_sep(name) {
                interp.top_flush();
                interp.top_invalidate();
            }
            Ok(())
        }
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
        let cond = match cc {
            0 => va < vb,
            1 => va > vb,
            2 => va <= vb,
            3 => va >= vb,
            4 => va == vb,
            _ => va != vb,
        };
        jump_if_bool(interp, code, st, cond, t, want, st.pc)?;
        return Ok(());
    }
    let va = slot_read_or_name(interp, code, a as usize)?;
    let vb = slot_read_or_name(interp, code, b as usize)?;
    // The comparison's truth directly — no boolean `Value` round-trip
    // (see `cmp_bool`).
    let cond = crate::types::expr_ops::cmp_bool(&va, &vb, cc);
    // The fused op compacted the pair into one slot: `st.pc` already
    // points at the op after the pair, so the not-taken fall-through is
    // simply "leave `st.pc` alone" (the charge parity below still uses
    // `st.pc + 1`, the pair's original jump-op index).
    jump_if_bool(interp, code, st, cond, t, want, st.pc)?;
    Ok(())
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
        let cond = match cc {
            0 => va < k,
            1 => va > k,
            2 => va <= k,
            3 => va >= k,
            4 => va == k,
            _ => va != k,
        };
        jump_if_bool(interp, code, st, cond, t, want, st.pc)?;
        return Ok(());
    }
    let va = slot_read_or_name(interp, code, a as usize)?;
    let cond = crate::types::expr_ops::cmp_bool(&va, &Value::from_int(k), cc);
    jump_if_bool(interp, code, st, cond, t, want, st.pc)?;
    Ok(())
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
    if interp.lappend_slot_fast(dst, &value) {
        return Ok(());
    }
    let name = code.locals().get(dst).map(String::as_str).unwrap_or("");
    // 回落 = cmd_lappend 全语义——同 LappendLocal 臂：ts 激活先全量
    // 同步（flush + invalidate），槽 pending 值落全局，名路径纯全局。
    if interp.top_slots.is_some() {
        interp.top_flush();
        interp.top_invalidate();
    }
    let args = [Value::from_str("lappend"), Value::from_str(name), value];
    // dispatch's builtin arm resets first (fresh error state); the
    // fallback owns its errors the same way.
    interp.error_state.set_err_code_raised(false);
    let _ = super::commands::list::cmd_lappend(interp, &args)?;
    Ok(())
}

#[inline]
fn op_jump(interp: &mut Interp, st: &mut VmState, t: u32) -> Result<()> {
    // `st.pc` is the jump op's own index + 1 (the dispatch incremented).
    op_jump_from(interp, st, t, st.pc - 1)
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
        push_region(interp, code, st, Region::Body(st.cur_site));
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
    st.loops.push(LoopFrame {
        cont,
        brk,
        cond_start: 0,
        cond_end: 0,
        bodies_len: st.bodies.len(),
        stack_len: st.stack.len(),
        owner: st.cur_site,
    });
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
    // Pop the group data values (last group on top), strict-parse each
    // exactly like cmd_foreach — same errors, same errorCode.  A value
    // already carrying a list rep iterates by reference (zero-copy); other
    // reps materialise an owned Vec through the strict parse.  A list-rep
    // value never fails the strict parse, so the error surface is identical
    // to the always-owned form.
    for _ in 0..ngroups {
        let v = st.pop_val();
        if let Some(s) = v.series() {
            lists.push(ForeachList::Series(s));
        } else if v.concat_rep().is_some() {
            lists.push(ForeachList::Concat(v));
        } else if v.as_list_ref().is_some() {
            lists.push(ForeachList::Rep(v));
        } else {
            lists.push(ForeachList::Owned(super::commands::list::strict_list(
                interp, &v,
            )?));
        }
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
    st.foreaches.push(ForeachFrame {
        lists,
        idx: 0,
        iters: max,
        collected,
        framed: info_ref.framed,
        lmap: info_ref.lmap,
    });
    // The loop frame rides the ordinary machinery: compiled Break/Continue
    // and error-form signals route through it.
    st.loops.push(LoopFrame {
        cont: next,
        brk: end,
        cond_start: 0,
        cond_end: 0,
        bodies_len: st.bodies.len(),
        stack_len: st.stack.len(),
        owner: st.cur_site,
    });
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
    let info_ref = code.foreach_info(info).expect("foreach info index");
    let (idx, max) = {
        let ff = st.foreaches.last().expect("foreach frame");
        (ff.idx + 1, ff.iters)
    };
    if idx < max {
        // A1 step budget: taken iteration edge = one step.
        interp.charge_step()?;
        crate::interp::dbgtrace::event("foreach_next", "");
        st.foreaches.last_mut().unwrap().idx = idx;
        foreach_bind(interp, code, info_ref, st, idx)?;
        st.pc = body as usize;
    }
    // done → fall through to the closing ForeachEnd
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

#[inline]
fn op_break(interp: &mut Interp, st: &mut VmState) -> Result<()> {
    if std::env::var_os("RTCL_X13_DBG").is_some() {
        let l = st.loops.last();
        let (_cs, _ce, _bl) = l
            .map(|x| (x.cond_start, x.cond_end, x.bodies_len))
            .unwrap_or((0, 0, 0));
    }
    // X13/for-6.17（条件域外传律——oracle `for {} {[break]} {} {}` =
    // catch 3）：折叠 break 在**条件域** raise = 信号外传（体/next 位
    // 才归本循环消费）。见 op_continue 的 Cond 臂同构。
    if cond_fold_escape(st) {
        return Err(Error::brk());
    }
    // X10（tclsh INST_BREAK_SC 律，proc-7.3 同族）：break 曾被重定义 =
    // 折叠跳转失效——按名分派（重定义体的 -code/正常返回经控制流
    // 传播；单 bool 闩门控，无重定义史零新增）。
    if interp.cmd.loopctl_redefined {
        interp.dispatch_values(&[Value::from_str("break")])?;
    }
    match st
        .loops
        .last()
        .map(|l| (l.bodies_len, l.stack_len, l.owner, l.brk))
    {
        Some((bodies_len, stack_len, owner, brk)) => {
            truncate_regions(interp, st, bodies_len);
            st.stack.truncate(stack_len);
            st.cur_site = owner;
            if brk < st.pc as u32 {
                interp.charge_step()?;
            }
            st.pc = brk as usize;
            Ok(())
        }
        None => Err(Error::brk()),
    }
}

#[inline]
/// X13/for-6.17：条件域外传判定——区域栈在**最内层循环** base 之上
/// 出现 Cond 区 = 信号发自条件（或其内嵌套域），调用方截场外传。
fn cond_in_range(l: &LoopFrame, pc: usize) -> bool {
    l.cond_start != 0 && pc >= l.cond_start as usize && pc < l.cond_end as usize
}

/// X13/for-6.17：条件域外传判定（**pc 范围法**）——st.pc 已越过触发
/// op 一格；触发点 = st.pc - 1 落在条件域 [cond_start, cond_end) 内
/// （end = JumpFalse 之后一处，覆盖条件全部 op 与条件跳转）。
#[inline]
fn cond_signal_escape(st: &VmState) -> bool {
    match st.loops.last() {
        Some(l) => cond_in_range(l, st.pc.wrapping_sub(1)),
        None => false,
    }
}

/// 折叠 Break/Continue op 的条件域判定：op 自身 pc = st.pc - 1 同上。
#[inline]
fn cond_fold_escape(st: &VmState) -> bool {
    cond_signal_escape(st)
}

fn op_continue(interp: &mut Interp, st: &mut VmState) -> Result<()> {
    // X13/for-6.17（条件域外传律——oracle `for {} {[continue]} {} {}`
    // = catch 4）：折叠 continue 在条件域 raise = 信号外传（原形跳
    // l.cont → next → 条件 → 无限循环）。
    if cond_fold_escape(st) {
        return Err(Error::cont());
    }
    // X10（tclsh INST_CONTINUE_SC 律，Bug 729692/proc-7.3）：continue
    // 曾被重定义 = 折叠跳转失效——按名分派：重定义体 -code break →
    // 控制流外传（循环截获退出）；-code continue/正常返回 → 落回折
    // 叠跳转（本轮继续）。
    if interp.cmd.loopctl_redefined {
        interp.dispatch_values(&[Value::from_str("continue")])?;
    }
    match st
        .loops
        .last()
        .map(|l| (l.bodies_len, l.stack_len, l.owner, l.cont))
    {
        Some((bodies_len, stack_len, owner, cont)) => {
            truncate_regions(interp, st, bodies_len);
            st.stack.truncate(stack_len);
            st.cur_site = owner;
            // A1 step budget: continue jumps back to the loop's condition —
            // a backward transfer IS the iteration edge when the body ends
            // in `continue` (no plain Jump runs).
            if cont < st.pc as u32 {
                interp.charge_step()?;
            }
            st.pc = cont as usize;
            Ok(())
        }
        None => Err(Error::cont()),
    }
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
        .map(|s| s.count_cmd)
        .unwrap_or(true)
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
    // known true here — `lmap` is the only per-iteration input.
    let lmap = st.foreaches.last().map(|ff| ff.lmap).unwrap_or(false);
    push_region(interp, code, st, Region::BodyFramed(st.cur_site, lmap));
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
    // eval_var_ref, not a raw read: `$a($i)` words compile to LoadVar with
    // the raw reference text and need the same index-substitution dance
    // eval_word does.（var_read = 同体 + 顶层标量直读快路径）
    let v = var_read_at(interp, code, idx, st.pc as u32)?;
    st.stack.push(v);
    Ok(())
}

/// 诊断门（RTCL_CONCAT_DBG）进程级缓存——原形每次 concat 一发
/// `env::var_os`（走一遍 environ），大循环面（k$i/v$i 每迭代两发）
/// 在剖析里占 ~3.6%。进程内 env 不变，OnceLock 同 RTCL_NO_BYTECODE 形。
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
        // ── Stack ───────────────────────────────────────────────────────
        // Literals come from the unit's pooled constants (one Rc bump);
        // a pool miss re-materialises from the string table, which is
        // exactly what the pool was built from — same bytes either way.
        OpCode::PushConst(idx) => op_push_const(st, code, *idx),
        OpCode::PushConstWide(idx) => op_push_const_wide(st, code, *idx),
        OpCode::PushEmpty => st.stack.push(Value::empty()),
        OpCode::PushInt(n) => st.stack.push(Value::from_int(*n)),
        // float_value renders Tcl-exact (expr-52.x precision rules), not
        // Rust's default float formatting.
        OpCode::PushFloat(f) => {
            st.stack.push(crate::types::expr_funcs::float_value(*f));
        }
        OpCode::PushTrue => st.stack.push(Value::from_bool(true)),
        OpCode::PushFalse => st.stack.push(Value::from_bool(false)),
        OpCode::Pop => {
            st.stack.pop();
        }
        OpCode::Dup => {
            let v = st.top_val();
            st.stack.push(v);
        }
        OpCode::Reverse(n) => op_reverse(st, *n),

        // ── Variables ───────────────────────────────────────────────────
        OpCode::LoadVar(idx) => op_load_var(interp, code, st, *idx)?,
        OpCode::StoreVar(idx) => op_store_var(interp, code, st, *idx, true)?,
        OpCode::StoreVarStk => op_store_var_stk(interp, st)?,
        OpCode::StoreVarPop(idx) => op_store_var(interp, code, st, u32::from(*idx), false)?,
        OpCode::IncrVar(idx, amount) => op_incr_var(interp, code, st, *idx, *amount)?,
        // 语句窗口四 op（`incr var [script]`）：单一表分派臂。刻意不进
        // exec_inner 的热径 match——本文件热径代码的任何增量都会挪动
        // LLVM 内联预算（micro 矩阵 +2-5% 指令数漂移的定位与修复，见
        // BASELINE 深水区节）；窗口 op 每迭代至多一次，exec_op 的
        // call+二次分派相对省下的整次 incr 分派（DynCall 解析 +
        // scratch + cmd_incr 咽喉）可忽略。
        // ── Slot locals (E2) ────────────────────────────────────────────
        // The slot ops only fire on slot-compiled frames; every fallback
        // goes through the name-keyed path, which consults the same table
        // (degraded, statics, unset cells, traces) — so the two storage
        // forms alias one variable set either way.
        OpCode::LoadLocal(slot) => op_load_local(interp, code, st, *slot)?,
        OpCode::StoreLocal(slot) => op_store_local(interp, code, st, *slot)?,
        OpCode::StoreLocalPop(slot) => op_store_local_pop(interp, code, st, *slot)?,
        // ── Folded lappend ──────────────────────────────────────────────
        // `lappend <literal-var> <value>`: the fast path appends through
        // the variable's canonical slot storage (cmd_lappend's take/
        // append/restore, slot-indexed — no name probes).  EVERY
        // divergence risk (traces, aliased/linked slots, non-list rep
        // needing the strict parse, creation) delegates to the real
        // `cmd_lappend` with the assembled [cmd, name, value] args —
        // identical errors, identical frames.
        OpCode::LappendLocal(slot) => {
            let slot = *slot as usize;
            let value = st.pop_val();
            if interp.lappend_slot_fast(slot, &value) {
                // The fast path may have written either a call-frame slot or
                // a top-level slot cache entry — frame_slot_value is the one
                // accessor that owns both storage forms.
                let result = interp.frame_slot_value(slot).unwrap_or_else(Value::empty);
                st.stack.push(result);
            } else {
                // 回落 = cmd_lappend 全语义（var_slot_fast 原地追加，
                // 或 set_var）——ts 激活时先全量同步（flush + invalidate）：
                // 槽 pending 值落全局（stale-base 写丢 lappend 的实证
                // w2），失效后名路径纯全局运行。
                if interp.top_slots.is_some() {
                    interp.top_flush();
                    interp.top_invalidate();
                }
                // The name is only needed on the fallback path — keep the
                // hot path free of the per-iteration String materialization.
                let name = code.locals().get(slot).map(String::as_str).unwrap_or("");
                let args = [Value::from_str("lappend"), Value::from_str(name), value];
                let v = super::commands::list::cmd_lappend(interp, &args)?;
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
        OpCode::IncrLocal(slot, amount) => op_incr_local(interp, code, st, *slot, *amount)?,
        OpCode::IncrLocalLocal(slot, amount_slot) => {
            op_incr_local_local(interp, code, st, *slot, *amount_slot)?
        }

        // ── Expansion ───────────────────────────────────────────────────
        OpCode::ExpandMark => {
            st.expand_base_stack.push(st.expand_base);
            st.expand_base = st.stack.len();
        }
        OpCode::ExpandList => {
            let v = st.pop_val();
            match v.as_list_strict() {
                // Flatten: the elements join the stack individually —
                // the call ops collect the whole `expand_base..` range,
                // so per-expansion grouping is unnecessary.
                Ok(items) => st.stack.extend(items),
                Err(e) => {
                    super::commands::list::set_error_code(interp, e.code);
                    return Err(Error::Msg(e.message));
                }
            }
        }
        OpCode::Concat(n) => op_concat(st, *n),

        // ── Control flow ────────────────────────────────────────────────
        OpCode::Jump(t) => op_jump(interp, st, *t)?,
        OpCode::JumpTrue(t) => op_jump_if(interp, code, st, *t, true)?,
        OpCode::JumpFalse(t) => op_jump_if(interp, code, st, *t, false)?,

        // ── Loops ───────────────────────────────────────────────────────
        OpCode::LoopEnter { cont, brk } => op_loop_enter(st, *cont, *brk),
        OpCode::LoopExit => {
            st.loops.pop();
        }

        // ── Inline foreach/lmap (D) ────────────────────────────────────
        OpCode::ForeachStart { info, next, end } => {
            op_foreach_start(interp, code, st, *info, *next, *end)?
        }
        OpCode::ForeachNext { info, body } => op_foreach_next(interp, code, st, *info, *body)?,
        OpCode::ForeachCollect => op_foreach_collect(st),
        OpCode::ForeachEnd => op_foreach_end(st),
        OpCode::Break => op_break(interp, st)?,
        OpCode::Continue => op_continue(interp, st)?,

        // ── Return / exit ───────────────────────────────────────────────
        OpCode::Return => {
            // A `return` is the *completion*, not the value: catch reports
            // code 2, subst's bracket walker matches the ControlFlow, and
            // `call_proc` decodes it — so raise exactly what cmd_return
            // raises for a plain return.  裸 return 无 returnOpts——
            // 既有 returnOpts（returnExtra 面料）就此清空（tclsh 的
            // returnImm 每次返回都整置 returnOpts）。
            interp.error_state.set_return_extra(Vec::new());
            let v = st.pop_val();
            return Err(Error::ret(Some(v)));
        }
        OpCode::Exit(c) => {
            return Err(Error::exit(Some(*c)));
        }

        // ── Commands ────────────────────────────────────────────────────
        OpCode::BeginCmd(site_idx) => op_begin_cmd(interp, code, st, *site_idx)?,
        OpCode::BodyMark => {
            push_region(interp, code, st, Region::Body(st.cur_site));
        }
        OpCode::BodyMarkFramed => op_body_mark_framed(interp, code, st),
        OpCode::NextMark => {
            push_region(interp, code, st, Region::Next(st.cur_site));
        }
        OpCode::SubMark => {
            push_region(interp, code, st, Region::Sub(st.cur_site));
        }
        OpCode::ExprMark => {
            push_region(interp, code, st, Region::Expr(st.cur_site));
        }
        OpCode::SubEnd => op_sub_end(interp, code, st),
        OpCode::Call { argc, .. } => {
            let from = st.stack.len() - *argc as usize;
            st.collect_args_into_scratch(from);
            let v = dispatch_site(interp, st, dispatch_call)?;
            st.stack.push(v);
        }
        OpCode::CallExpand { .. } => {
            let base = st.expand_base;
            st.expand_base = st.expand_base_stack.pop().unwrap_or(0);
            st.collect_args_into_scratch(base);
            let v = if st.scratch.is_empty() {
                Value::empty()
            } else {
                dispatch_site(interp, st, dispatch_call)?
            };
            st.stack.push(v);
        }
        OpCode::DynCall { argc } => {
            let from = st.stack.len() - *argc as usize;
            st.collect_args_into_scratch(from);
            let v = dispatch_site(interp, st, dispatch_dynamic)?;
            st.stack.push(v);
        }
        OpCode::DynCallExpand { .. } => {
            let base = st.expand_base;
            st.expand_base = st.expand_base_stack.pop().unwrap_or(0);
            st.collect_args_into_scratch(base);
            let v = if st.scratch.is_empty() {
                Value::empty()
            } else {
                dispatch_site(interp, st, dispatch_dynamic)?
            };
            st.stack.push(v);
        }

        // ── Evaluation ──────────────────────────────────────────────────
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
            interp.line_offset = base.max(1) - 1;
            let sub_cl = script.cl_locs();
            // A nested eval of bracket text nests native frames without a
            // proc call: one level of the nesting budget.
            interp.enter_nested()?;
            let nested = interp.eval_bracket_with_cl(script.as_str(), sub_cl);
            interp.leave_nested();
            interp.line_offset = saved_offset;
            match nested {
                Ok(v) => st.stack.push(v),
                Err(e) => {
                    // Word context: the nested eval logged its own frames;
                    // the enclosing command's frame defers to the top
                    // level (eval_word's CommandSub arm).
                    interp.error_state.set_err_from_subst(true);
                    return Err(e);
                }
            }
        }
        OpCode::EvalExprCond => {
            // 条件语境（if/elseif/while/for 的 jumpFalse 操作数）：不做
            // 结果规范化——tclsh 的转换先行（C16 9.1 钉形）。
            // 注（coro-suspend 批）：括号词中段挂起（coroutine-12.1 的
            // `while {[set v [yield $val]] ne ""}`）在 tclsh 冻结整个 C
            // 续体自然续走；rtcl 的式求值是单 Rust 调用，挂起即失式中
            // 段状态——重入重估整式会把已完成括号的 yield 再分派一次
            // （每次 resume 的值序错位）。机制归档：式引擎走查位置冻结
            // （真正的「AST 走查器挂起」残面），记录为后续架构项。
            let expr = st.pop_val();
            let v = interp.eval_expr_cond(expr.as_str())?;
            st.stack.push(v);
        }
        OpCode::ExprFoldError(op, a, b) => op_expr_fold_error(interp, code, st, *op, *a, *b)?,
        OpCode::EvalExpr => {
            let expr = st.pop_val();
            let v = interp.eval_expr(expr.as_str())?;
            st.stack.push(v);
        }

        // ── Arithmetic / comparison (expr_ops = the expr parser's own
        //    semantics — overflow widening, floor division, exact error
        //    text) ──────────────────────────────────────────────────────
        OpCode::Add => arith(st, '+')?,
        // ── Slot superinstructions (peephole loop unrolling) ────────────
        // The fused [LoadLocal, LoadLocal/PushInt, ARITH-or-CMP] triples.
        // Operand reads replicate LoadLocal exactly: the slot cell when
        // set, `eval_var_ref` on the table name otherwise (linked slots,
        // globals fallback, canonical errors — all owned by the same
        // name path).  Comparisons run through op_rel/op_eq so string
        // operands and error shapes are identical to the unfused ops.
        OpCode::AddSlotSlot(a, b) => op_add_slot_slot(interp, code, st, *a, *b)?,
        OpCode::AddSlotImm(a, k) => op_add_slot_imm(interp, code, st, *a, *k)?,
        OpCode::CmpSlotSlot(a, b, cc) => op_cmp_slot_slot(interp, code, st, *a, *b, *cc)?,
        OpCode::CmpSlotImm(a, k, cc) => op_cmp_slot_imm(interp, code, st, *a, *k, *cc)?,
        OpCode::CmpSlotSlotJumpTrue(a, b, cc, t) => {
            op_cmp_ss_jump(interp, code, st, *a, *b, *cc, *t, true)?
        }
        OpCode::CmpSlotSlotJumpFalse(a, b, cc, t) => {
            op_cmp_ss_jump(interp, code, st, *a, *b, *cc, *t, false)?
        }
        OpCode::CmpSlotImmJumpTrue(a, k, cc, t) => {
            op_cmp_si_jump(interp, code, st, *a, *k, *cc, *t, true)?
        }
        OpCode::CmpSlotImmJumpFalse(a, k, cc, t) => {
            op_cmp_si_jump(interp, code, st, *a, *k, *cc, *t, false)?
        }
        OpCode::LappendSlotSlot(src, dst) => op_lappend_slot_slot(interp, code, *src, *dst)?,
        OpCode::LappendVarVar(src, dst) => op_lappend_var_var(interp, code, *src, *dst)?,
        OpCode::IncrVarPop(idx, amount) => op_incr_var_pop(interp, code, *idx, *amount)?,
        OpCode::BeginCmdSubMark(site) => op_begin_cmd_sub_mark(interp, code, st, *site)?,
        OpCode::ExprMarkBeginCmd(site) => op_expr_mark_begin_cmd(interp, code, st, *site)?,
        OpCode::BeginCmdPushConst(site, idx) => {
            op_begin_cmd_push_const(interp, code, st, *site, *idx)?
        }
        OpCode::SubEndStoreLocalPop(slot) => op_sub_end_store_local_pop(interp, code, st, *slot)?,
        OpCode::SubEndStoreVarPop(idx) => op_sub_end_store_var_pop(interp, code, st, *idx)?,
        OpCode::SubEndReturn => op_sub_end_return(interp, code, st)?,
        OpCode::SwapToNextMark => op_swap_to_next_mark(interp, code, st),
        OpCode::ForNextIncrLocal(site, slot, amount, t) => {
            op_for_next_incr_local(interp, code, st, *site, *slot, *amount, *t)?
        }
        OpCode::ForNextIncrVar(site, idx, amount, t) => {
            op_for_next_incr_var(interp, code, st, *site, *idx, *amount, *t)?
        }
        OpCode::NextMarkBeginCmd(site) => op_next_mark_begin_cmd(interp, code, st, *site)?,
        OpCode::BeginCmdIncrLocalPop(site, slot, amount) => {
            op_begin_cmd_incr_local_pop(interp, code, st, *site, *slot, *amount)?
        }
        OpCode::BeginCmdIncrVarPop(site, idx, amount) => {
            op_begin_cmd_incr_var_pop(interp, code, st, *site, *idx, *amount)?
        }
        OpCode::ForeachNextClose(info, body) => {
            op_foreach_next_close(interp, code, st, *info, *body)?
        }
        OpCode::SlotSetAddSS {
            set_site,
            expr_site,
            a,
            b,
            dst,
        } => op_slot_set_add_ss(interp, code, st, *set_site, *expr_site, *a, *b, *dst)?,
        OpCode::VarSetAddVV {
            set_site,
            expr_site,
            a,
            b,
            dst,
        } => op_var_set_add_vv(interp, code, st, *set_site, *expr_site, *a, *b, *dst)?,
        OpCode::PushConstSubMark(idx) => op_push_const_sub_mark(interp, st, code, *idx),
        OpCode::SubMarkBeginCmd(site) => op_sub_mark_begin_cmd(interp, code, st, *site)?,
        OpCode::ExprMarkBeginPushConst(site, idx) => {
            op_expr_mark_begin_push_const(interp, code, st, *site, *idx)?
        }
        OpCode::SubSlotImm(a, k) => op_sub_slot_imm(interp, code, st, *a, *k)?,
        OpCode::SubSlotSlot(a, b) => op_sub_slot_slot(interp, code, st, *a, *b)?,
        OpCode::SubEndDynCall(argc) => op_sub_end_dyn_call(interp, code, st, *argc)?,
        OpCode::SubEndCall { argc, .. } => op_sub_end_call(interp, code, st, *argc)?,
        OpCode::SubEndAdd => op_sub_end_add(interp, code, st)?,
        OpCode::AddVarVar(a, b) => op_add_var_var(interp, code, st, *a, *b)?,
        OpCode::AddVarImm(a, k) => op_add_var_imm(interp, code, st, *a, *k)?,
        OpCode::CmpVarVar(a, b, cc) => op_cmp_var_var(interp, code, st, *a, *b, *cc)?,
        OpCode::CmpVarImm(a, k, cc) => op_cmp_var_imm(interp, code, st, *a, *k, *cc)?,
        OpCode::CmpVarVarJumpTrue(a, b, cc, t) => {
            op_cmp_vv_jump(interp, code, st, *a, *b, *cc, *t, true)?
        }
        OpCode::CmpVarVarJumpFalse(a, b, cc, t) => {
            op_cmp_vv_jump(interp, code, st, *a, *b, *cc, *t, false)?
        }
        OpCode::CmpVarImmJumpTrue(a, k, cc, t) => {
            op_cmp_vi_jump(interp, code, st, *a, *k, *cc, *t, true)?
        }
        OpCode::CmpVarImmJumpFalse(a, k, cc, t) => {
            op_cmp_vi_jump(interp, code, st, *a, *k, *cc, *t, false)?
        }
        OpCode::IncrLocalPop(slot, amount) => {
            let _ = incr_local_value(interp, code, u32::from(*slot), *amount)?;
        }
        OpCode::Sub => arith(st, '-')?,
        OpCode::Mul => arith(st, '*')?,
        OpCode::Div => arith(st, '/')?,
        OpCode::Mod => op_int_mod(st)?,
        OpCode::Pow => {
            let b = st.pop_val();
            let a = st.pop_val();
            let v = crate::types::expr_ops::op_pow(a, b)?;
            st.stack.push(v);
        }
        OpCode::Neg => {
            let a = st.pop_val();
            let v = crate::types::expr_ops::op_neg(&a)?;
            st.stack.push(v);
        }
        OpCode::Not => {
            let a = st.pop_val();
            let v = crate::types::expr_ops::op_not(&a)?;
            st.stack.push(v);
        }
        OpCode::BitNot => {
            let a = st.pop_val();
            let v = crate::types::expr_ops::op_bitnot(&a)?;
            st.stack.push(v);
        }
        OpCode::Eq => {
            let (a, b) = pop_pair(st);
            st.stack.push(crate::types::expr_ops::op_eq(&a, &b));
        }
        OpCode::Ne => {
            let (a, b) = pop_pair(st);
            st.stack.push(crate::types::expr_ops::op_ne(&a, &b));
        }
        OpCode::Lt => rel(st, "<")?,
        OpCode::Gt => rel(st, ">")?,
        OpCode::Le => rel(st, "<=")?,
        OpCode::Ge => rel(st, ">=")?,
        OpCode::StrEq => {
            let (a, b) = pop_pair(st);
            st.stack.push(crate::types::expr_ops::op_str_eq(&a, &b));
        }
        OpCode::StrNe => {
            let (a, b) = pop_pair(st);
            st.stack.push(crate::types::expr_ops::op_str_ne(&a, &b));
        }
        OpCode::BitAnd => bits(st, '&')?,
        OpCode::BitOr => bits(st, '|')?,
        OpCode::BitXor => bits(st, '^')?,
        OpCode::Shl => shift(st, true)?,
        OpCode::Shr => shift(st, false)?,

        // ── Meta ────────────────────────────────────────────────────────
        OpCode::Nop | OpCode::Line(_) => {}
        other => {
            // The compiler's fallback gate excludes everything else; a
            // unit reaching here is a compiler/executor contract bug, not
            // a runtime condition.
            let _ = other;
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
                                // FRAMED unit: the dispatched foreach's
                                // decoration rides between the message
                                // and the command frame (tclsh top-level
                                // shape).
                                let what = if info.lmap { "lmap" } else { "foreach" };
                                // perf-lint:expect(PERF012, reason = "cold error decoration")
                                let deco =
                                    format!("\n    (setting {} loop variable \"{}\")", what, name);
                                if interp.error_state.info_is_none() {
                                    interp.error_state.set_err_info(Some(e.message_text()));
                                }
                                if let Some(info_s) = interp.error_state.info_mut() {
                                    info_s.push_str(&deco);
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

fn dispatch_site(
    interp: &mut Interp,
    st: &mut VmState,
    full: fn(&mut Interp, &[Value]) -> Result<Value>,
) -> Result<Value> {
    crate::interp::dbgtrace::event("dispatch", "");
    // A1 step budget: the single choke point for every compiled command
    // dispatch (builtin fn-pointer fast path, cached proc token, and the
    // `full` fallback all pass through here — one charge per dispatch,
    // never doubled: `dispatch_values`/`call_proc` don't route through
    // the tree-walk's `eval_command`).
    interp.charge_step()?;
    let pc = (st.pc - 1) as u32;
    if interp.debug.exec_traces.is_empty() {
        if let Some(slots) = st.cmd_sites.clone() {
            // scratch 空 = 畸形序列（{*} 展开 error 路径 basic-48.7 钉形）
            // ——防御性直落 full 分发，不 panic。
            let name = st.scratch.first().map(|v| v.as_str()).unwrap_or("");
            let (hit, site_def, site_ens_def) = {
                let slots = slots.borrow();
                match slots.binary_search_by_key(&pc, |(p, _)| *p) {
                    Ok(i) => {
                        let s = &slots[i].1;
                        let valid = s.gen == interp.cmd.generation
                            && s.name.as_ref() == name
                            && s.ns == interp.current_namespace;
                        if valid {
                            (Some(s.target.clone()), s.def.clone(), s.ens_def.clone())
                        } else {
                            (None, None, None)
                        }
                    }
                    Err(_) => (None, None, None),
                }
            };
            match hit {
                Some(super::ResolvedCmd::Builtin(f)) => {
                    // dispatch_values' prologue + dispatch_call's builtin
                    // arm, verbatim: fresh error state, depth bracket,
                    // wrong-#-args post-fill. eval/uplevel 豁免（脚本层
                    // 由 eval_depth 计，见 dispatch_counts_level）。
                    interp.error_state.set_err_code_raised(false);
                    interp.note_builtin_ensemble_cmd_count(name, st.scratch.len());
                    let skip_level = interp.inline_builtin_level_skip(f, &st.scratch);
                    if !skip_level {
                        interp.enter_command_level()?;
                    }
                    // mem_epoch 区帧（census §4.1 族 1——dispatch_site 命中
                    // 臂）：命令体归区构造 >16B 新鲜串 → settle Ok 臂提升
                    // 回堆后整区回卷；Err 臂错误 Value 载荷提升 + 帧冻结。
                    crate::region::region_frame_enter();
                    let r = if dispatch_counts_level(name) {
                        interp.limits.call_depth += 1;
                        let r = f(interp, &st.scratch);
                        interp.limits.call_depth -= 1;
                        r
                    } else {
                        f(interp, &st.scratch)
                    };
                    let r = interp.fill_wrong_args(name, r);
                    let r = crate::region::funnel_settle(r);
                    if !skip_level {
                        interp.leave_command_level();
                    }
                    return limit_post_dispatch(interp, r);
                }
                Some(super::ResolvedCmd::Proc(key_id)) => {
                    let def = site_def.or_else(|| {
                        let ks = interp.syms.borrow().get(key_id).to_string();
                        interp.cmd.proc_get(ks.as_str()).cloned()
                    });
                    if let Some(def) = def {
                        interp.error_state.set_err_code_raised(false);
                        interp.enter_command_level()?;
                        // mem_epoch 区帧（结果漏斗——proc 命中臂）。
                        crate::region::region_frame_enter();
                        let r = interp.with_sym_str(key_id, |this, key| {
                            this.call_proc(&def, &st.scratch, key, None)
                        });
                        let r = crate::region::funnel_settle(r);
                        interp.leave_command_level();
                        return limit_post_dispatch(interp, r);
                    }
                }
                Some(super::ResolvedCmd::Ensemble(key_id)) => {
                    let def = site_ens_def.or_else(|| {
                        let ks = interp.syms.borrow().get(key_id).to_string();
                        interp.cmd.ensemble_get(ks.as_str()).cloned()
                    });
                    if let Some(def) = def {
                        interp.error_state.set_err_code_raised(false);
                        interp.enter_command_level()?;
                        // mem_epoch 区帧（结果漏斗——ensemble 命中臂）。
                        crate::region::region_frame_enter();
                        let r = interp.with_sym_str(key_id, |this, key| {
                            super::commands::namespace::dispatch_ensemble(
                                this,
                                key,
                                def,
                                &st.scratch,
                            )
                        });
                        let r = crate::region::funnel_settle(r);
                        interp.leave_command_level();
                        return limit_post_dispatch(interp, r);
                    }
                }
                None => {}
            }
        }
    }
    // scratch 空 = 畸形序列（同 dispatch_site 首臂守卫）——full 分发的
    // 词向量也需非空才合法；空时按无词错误直返（不 panic）。
    if st.scratch.is_empty() {
        return Err(Error::runtime(
            "invalid command: empty command word",
            crate::error::ErrorCode::Generic,
        ));
    }
    let name = st.scratch[0].as_str();
    let r = full(interp, &st.scratch);
    // Backfill the token from the resolution the full path just cached
    // (proc/builtin wins only — matching cmd_cache's policy).
    if interp.debug.exec_traces.is_empty() {
        if let Some(target) = interp.cmd_cache_get(name) {
            // A proc verdict carries its def: the probe runs on the miss
            // path only (cold), while every hit skips it forever.
            let (def, ens_def) = match &target {
                super::ResolvedCmd::Proc(key_id) => (
                    interp
                        .cmd
                        .proc_get(interp.syms.borrow().get(*key_id))
                        .cloned(),
                    None,
                ),
                super::ResolvedCmd::Ensemble(key_id) => (
                    None,
                    interp
                        .cmd
                        .ensemble_get(interp.syms.borrow().get(*key_id))
                        .cloned(),
                ),
                _ => (None, None),
            };
            if let Some(slots) = &st.cmd_sites {
                let site = super::CmdSite {
                    gen: interp.cmd.generation,
                    name: Rc::from(name),
                    ns: interp.current_namespace,
                    target,
                    def,
                    ens_def,
                };
                let mut v = slots.borrow_mut();
                match v.binary_search_by_key(&pc, |(p, _)| *p) {
                    Ok(i) => v[i].1 = site,
                    Err(i) => v.insert(i, (pc, site)),
                }
            }
        }
    }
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
        let hit = match interp.cmd_cache_get(args[0].as_str()) {
            Some(super::ResolvedCmd::Builtin(f)) => Some(f),
            _ => None,
        };
        if let Some(f) = hit {
            let name = args[0].as_str();
            interp.note_builtin_ensemble_cmd_count(name, args.len());
            let skip_level = interp.inline_builtin_level_skip(f, args);
            if !skip_level {
                interp.enter_command_level()?;
            }
            // mem_epoch 区帧（census §4.1 族 1——dispatch_call builtin
            // 命中臂）：settle Ok 臂 = 结果提升 + 整区回卷。
            crate::region::region_frame_enter();
            let r = if dispatch_counts_level(name) {
                interp.limits.call_depth += 1;
                let r = f(interp, args);
                interp.limits.call_depth -= 1;
                r
            } else {
                f(interp, args)
            };
            let r = interp.fill_wrong_args(name, r);
            let r = crate::region::funnel_settle(r);
            if !skip_level {
                interp.leave_command_level();
            }
            return limit_post_dispatch(interp, r);
        }
    }
    dispatch_dynamic(interp, args)
}

/// Full dispatch — `dispatch_values` with the execution-step trace
/// bracketing `eval_command` provides.  D-39① ensstep 批起 ensemble 分派
/// 面共用（用户 ensemble 的改写形步事件括号 = 本函数）。
pub(crate) fn dispatch_dynamic(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // errframe 批：改写形窗（ens_step_dispatch 置位）只属**本次**分派
    // 的专帧——入口即取、不回填：被派发命令动态范围内的更深分派
    // （proc 体命令等）各自取自己的源码片段（oracle f2g B 臂钉形：
    // 体命令帧 = 体源码，非改写形文本）。
    let own_frame = interp.step_frame_override.take();
    let step = match interp.exec_step_begin(args, own_frame.as_deref()) {
        Ok(s) => s,
        Err(e) => {
            interp.step_frame_override = None;
            return Err(e);
        }
    };
    let r = interp.dispatch_values(args);
    let r = match &step {
        Some(ctx) => match &r {
            Ok(v) => {
                let res = v.as_str().to_string();
                // D-39③：leavestep handler 错误替换命令结果。
                match interp.exec_step_end(ctx, "0", &res) {
                    Ok(()) => r,
                    Err(le) => Err(le),
                }
            }
            Err(e) if interp.err_is_error(e) => {
                let msg = e.message_text().to_string();
                match interp.exec_step_end(ctx, "1", &msg) {
                    Ok(()) => r,
                    Err(le) => Err(le),
                }
            }
            // D-39 精化项（oracle 钉形 d39_flow*/dbg_trace 28.2，2026-11-29）：
            // 流程完成也走 leavestep。命令层完成码：**一切 return 命令
            // 都以 TCL_RETURN(2) 完成**（-code error/ok/3/4/未知码在
            // proc 边界才转换——`return -code error boom` → `2 boom`、
            // `return -code 4 cv` → `2 cv` 实测）；result = 返回值文本。
            // break/continue 命令 = 3/4、空结果（J 钉形）。
            Err(e) if e.is_return() => {
                let res = e.message_text().to_string();
                match interp.exec_step_end(ctx, "2", &res) {
                    Ok(()) => r,
                    Err(le) => Err(le),
                }
            }
            Err(e) if e.is_break() => match interp.exec_step_end(ctx, "3", "") {
                Ok(()) => r,
                Err(le) => Err(le),
            },
            Err(e) if e.is_continue() => match interp.exec_step_end(ctx, "4", "") {
                Ok(()) => r,
                Err(le) => Err(le),
            },
            _ => r,
        },
        None => r,
    };
    r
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
fn pop_pair(st: &mut VmState) -> (Value, Value) {
    let b = st.pop_val();
    let a = st.pop_val();
    (a, b)
}

#[inline]
fn arith(st: &mut VmState, op: char) -> Result<()> {
    let (a, b) = pop_pair(st);
    let v = crate::types::expr_ops::numeric_binop(&a, &b, op)?;
    st.stack.push(v);
    Ok(())
}

#[inline]
fn rel(st: &mut VmState, op: &'static str) -> Result<()> {
    let (a, b) = pop_pair(st);
    let v = crate::types::expr_ops::op_rel(&a, &b, op);
    st.stack.push(v);
    Ok(())
}

#[inline]
fn bits(st: &mut VmState, op: char) -> Result<()> {
    let (a, b) = pop_pair(st);
    let v = crate::types::expr_ops::int_bitop(&a, &b, op)?;
    st.stack.push(v);
    Ok(())
}

#[inline]
fn shift(st: &mut VmState, shl: bool) -> Result<()> {
    let (a, b) = pop_pair(st);
    let v = crate::types::expr_ops::int_shift(&a, &b, shl)?;
    st.stack.push(v);
    Ok(())
}

#[cfg(test)]
mod sub_inline_tests {
    use crate::interp::Interp;

    fn ev(script: &str) -> String {
        let mut interp = Interp::new();
        interp.eval(script).unwrap().as_str().to_string()
    }

    #[test]
    fn test_sub_inline_values() {
        // Whole-word brackets compile inline (SubMark/SubEnd) — values,
        // nesting and empties all agree with the tree-walk.
        assert_eq!(ev("set x [expr {6 * 7}]; set x"), "42");
        // tclsh: an empty bracket substitutes to the empty command name.
        assert_eq!(
            ev("catch {set x [[]]} m; set m"),
            "invalid command name \"\""
        );
        assert_eq!(ev("set x [list]; set x"), "");
        assert_eq!(
            ev("proc f n { expr {$n + 1} }; set x [f [f [f 0]]]; set x"),
            "3"
        );
        // The bracket result is the LAST command's value; earlier results
        // are discarded like any script.
        assert_eq!(ev("set x [list a; list b]; set x"), "b");
    }

    #[test]
    fn file_context_bodies_get_one_info_frame() {
        // tclsh evaluates a top-level file command's body as a separate
        // script (one extra info frame); constructs nested in that body
        // and proc/eval bodies share the compiled unit and add none.
        let mut interp = Interp::new();
        interp.arm_file_script();
        let r = interp
            .eval(
                "set outer [info frame]\n\
                 while {1} { set inner [info frame]; break }\n\
                 if {1} { set ifn [info frame] }\n\
                 foreach x {a} { set fn [info frame] }\n\
                 for {set i 0} {$i < 1} {incr i} { set for_n [info frame] }\n\
                 list $outer $inner $ifn $fn $for_n",
            )
            .unwrap();
        assert_eq!(r.as_str(), "1 2 2 2 2");
    }

    #[test]
    fn lappend_slot_result_reads_top_level_slot_cache() {
        // LappendLocal's fast path writes the authoritative slot storage:
        // a call-frame slot inside a proc, the top-level slot cache in a
        // top-level unit. The result must be read through the same
        // accessor, or the second bracket (where the variable already has
        // a list rep and takes the fast path) substitutes to empty.
        assert_eq!(
            ev(r#"set x ""; set r [list [lappend x first] [lappend x second]]; list $r $x"#),
            "{first {first second}} {first second}"
        );
    }

    /// The fused `[cmp, jcc]` superinstruction must not skip the op that
    /// follows the pair: the fused op occupies the pair's head slot, so
    /// the not-taken fall-through is `st.pc` itself (a stray `pc + 1` once
    /// swallowed the body's first `BeginCmd`, making every body error look
    /// like the construct's own — the inner command frames vanished from
    /// errorInfo; caught by judge gen/gen_proc-old).
    #[test]
    fn fused_branch_fallthrough_keeps_site() {
        let mut interp = Interp::new();
        interp
            .eval(
                "proc t {} {\n    set x 44\n    while {$x < 100} {\n        error \"boom\"\n    }\n}",
            )
            .unwrap();
        interp.eval("catch {t} m").unwrap();
        let info = interp.eval("set ::errorInfo").unwrap().as_str().to_string();
        assert!(
            info.contains("error \"boom\""),
            "inner frame missing: {info}"
        );
        assert!(
            info.contains("(procedure \"t\" line 4)"),
            "procedure frame missing: {info}"
        );
    }

    #[test]
    fn test_sub_inline_expr_partial_rollback() {
        // `1 && 0` makes the expression compiler emit PushInt(1) and THEN
        // bail on `&&`.  Inline in a word, the orphan would misalign the
        // stack (invalid command name "1") — the compiler must roll back
        // to the EvalExpr fallback.
        assert_eq!(ev("set q [expr {1 && 0}]; set q"), "0");
        // Tcl logical ops normalise to 1/0.
        assert_eq!(ev("set q [expr {0 || 7}]; set q"), "1");
        assert_eq!(ev("set q [expr {1 && 0}]; set q"), "0");
    }

    #[test]
    fn test_sub_inline_error_framing() {
        // An error inside an inlined bracket gets the failing command's
        // frame plus the deferral of the bracket-owning command — the
        // tree-walk's CommandSub word boundary.
        let mut interp = Interp::new();
        let r = interp.eval("set x [nosuch a]");
        assert!(r.is_err());
        let info = interp.error_state.take_info().unwrap_or_default();
        assert!(info.contains("\"nosuch a\""), "inner frame in {info}");
        assert_eq!(
            interp.error_state.pending_top().map(|(t, _, _)| t.as_ref()),
            Some("set x [nosuch a]")
        );

        // Nested: the outermost bracket's deferral wins.
        let mut interp = Interp::new();
        let r = interp.eval("set x [string length [nosuch a]]");
        assert!(r.is_err());
        assert_eq!(
            interp.error_state.pending_top().map(|(t, _, _)| t.as_ref()),
            Some("set x [string length [nosuch a]]")
        );
    }

    #[test]
    fn test_expr_inline_values() {
        // Brackets as expression operands compile inline — values agree
        // with the tree-walk, including nesting and the fib recursion.
        assert_eq!(ev("set a [expr {[expr {6 * 7}] + 1}]; set a"), "43");
        assert_eq!(
            ev("proc f x { expr {$x + 10} }; set d [expr {[f 5] + [f 6]}]; set d"),
            "31"
        );
        assert_eq!(
            ev("proc f x { expr {$x + 10} }; set e [expr {-[f 6]}]; set e"),
            "-16"
        );
        assert_eq!(
            ev("proc h {} { list 1 2 }; set i [expr {[llength [h]] == 2}]; set i"),
            "1"
        );
        assert_eq!(
            ev("proc fib n { if {$n < 2} { return $n }; expr {[fib [expr {$n - 1}]] + [fib [expr {$n - 2}]]} }; fib 12"),
            "144"
        );
        // A condition's brackets re-run every iteration (while/if).
        assert_eq!(
            ev("set L {}; set n 0; while {[llength $L] < 3} { lappend L [incr n] }; set L"),
            "1 2 3"
        );
        // Control flow through expr-embedded brackets.
        assert_eq!(
            ev("set hits 0; for {set i 0} {$i < 3} {incr i} { set t [expr {[continue] + 1}]; incr hits }; set hits"),
            "0"
        );
        assert_eq!(ev("proc r {} { expr {1 + [return 42]} }; r"), "42");
    }

    #[test]
    fn test_expr_inline_error_framing() {
        // An error crossing an expr-operand bracket does NOT append the
        // owning `expr {...}` frame: tclsh treats it as a substitution
        // error (deferred), exactly like a word bracket.
        let mut interp = Interp::new();
        let r = interp.eval("expr {[nosuch a]}");
        assert!(r.is_err());
        assert_eq!(
            r.unwrap_err().message_text(),
            "invalid command name \"nosuch\""
        );
        let info = interp.error_state.take_info().unwrap_or_default();
        assert!(info.contains("\"nosuch a\""), "inner frame in {info}");
        assert!(
            !info.contains("expr {[nosuch a]}"),
            "no expr frame in {info}"
        );
        assert_eq!(
            interp.error_state.pending_top().map(|(t, _, _)| t.as_ref()),
            Some("expr {[nosuch a]}")
        );

        // Mixed: word bracket defers, and the expr inside it does too.
        let mut interp = Interp::new();
        let r = interp.eval("set x [expr {[nosuch a]}]");
        assert!(r.is_err());
        let info = interp.error_state.take_info().unwrap_or_default();
        assert!(info.contains("\"nosuch a\""), "inner frame in {info}");
        assert!(
            !info.contains("expr {[nosuch a]}"),
            "no expr frame in {info}"
        );
        assert_eq!(
            interp.error_state.pending_top().map(|(t, _, _)| t.as_ref()),
            Some("set x [expr {[nosuch a]}]")
        );

        // Transparent-body suppression: `if`'s body error adds no if frame
        // and no enclosing expr frame.
        let mut interp = Interp::new();
        let r = interp.eval("expr {1 + [if {1} {error mid}]}");
        assert!(r.is_err());
        assert_eq!(r.unwrap_err().message_text(), "mid");
        let info = interp.error_state.take_info().unwrap_or_default();
        assert!(info.contains("\"error mid\""), "inner frame in {info}");
        assert!(!info.contains("expr {1 +"), "no expr frame: {info}");
        assert!(
            !info.contains("\"if {1} {error mid}\""),
            "no if frame: {info}"
        );
    }

    #[test]
    fn test_if_arm_body_line_rebase() {
        // tclsh numbers an if arm against the enclosing script's single
        // line table: with the `if` on the proc body's line 2, an else-
        // body error reports `(procedure "b1" line 2)` — not the body
        // text's own line 1.
        let mut interp = Interp::new();
        let r = interp.eval(
            "proc b1 {} {\n    if {0} { puts a } else { nosuch }\n}\ncatch {b1} m\nset ::errorInfo",
        );
        let info = r.unwrap().as_str().to_string();
        assert!(
            info.contains("(procedure \"b1\" line 2)"),
            "line 2 in {info}"
        );
        assert!(info.contains("\"nosuch\""), "inner frame in {info}");
    }

    #[test]
    fn test_control_flow_does_not_leak_fresh() {
        // A control-flow completion out of an if arm (the `continue`) must
        // not arm the harness-frame suppression: the NEXT error in the
        // interp keeps all of its frames — here both expr frames of the
        // nested-bracket error (expr_bracket_control's `deep` case).
        let mut interp = Interp::new();
        let r = interp.eval(concat!(
            "set out {}\n",
            "for {set i 0} {$i < 4} {incr i} {\n",
            "    if {[expr {$i % 2}] == 0} { lappend out even-$i ; continue }\n",
            "    lappend out odd-$i\n",
            "}\n",
            "proc deep n { expr {[expr {[nosuch $n]}] + 1} }\n",
            "catch {deep 3} m\nset ::errorInfo\n",
        ));
        let info = r.unwrap().as_str().to_string();
        assert!(info.contains("\"nosuch $n\""), "inner frame: {info}");
        assert!(
            !info.contains("\"expr {[nosuch $n]}\""),
            "no inner expr frame: {info}"
        );
        assert!(
            !info.contains("\"expr {[expr"),
            "no outer expr frame: {info}"
        );
    }

    #[test]
    fn test_incr_fast_paths() {
        // incr mutates the int rep in place; the string rendering follows.
        assert_eq!(ev("set x 5; incr x; set x"), "6");
        assert_eq!(ev("set x 1000000; incr x 41; set x"), "1000041");
        // Undefined variable starts at 0 (real incr via fallback).
        assert_eq!(ev("incr fresh; set fresh"), "1");
        // Non-integer value: the real incr's error.
        assert_eq!(
            ev("set s abc; catch {incr s} m; set m"),
            "expected integer but got \"abc\""
        );
        // Array element: qualified shape, fallback to the real incr.
        assert_eq!(ev("set a(1) 7; incr a(1) 2; set a(1)"), "9");
        // Lazy ints still render exactly.
        assert_eq!(ev("set x [expr {1000000 + 2}]; set x"), "1000002");
        assert_eq!(ev("set x -5; set x"), "-5");
    }
}

#[cfg(test)]
mod foreach_inline_tests {
    //! Item D — foreach/lmap inlined into compiled proc bodies
    //! (tclsh's compiledLocals shape).  The tree-walk twin (lexical
    //! arm) runs under RTCL_NO_BYTECODE in the external sweep; these
    //! in-process cases pin the bytecode engine's compiled shape.

    use crate::interp::Interp;

    fn ev(script: &str) -> String {
        let mut interp = Interp::new();
        interp.eval(script).unwrap().as_str().to_string()
    }

    fn caught(script: &str) -> (String, String, String) {
        // (message, errorCode, errorInfo) of the caught error.
        let mut interp = Interp::new();
        let r = interp
            .eval(&format!(
                "catch {{{script}}} m; list $m $::errorCode $::errorInfo"
            ))
            .unwrap();
        let list = r.as_list().unwrap();
        (
            list[0].as_str().to_string(),
            list[1].as_str().to_string(),
            list[2].as_str().to_string(),
        )
    }

    #[test]
    fn test_foreach_inline_values() {
        assert_eq!(
            ev("proc p {} { set r {}; foreach i {a b c} { lappend r $i }; return $r }; p"),
            "a b c",
        );
        // Multi-var groups and ragged tails (missing elements read empty).
        assert_eq!(
            ev("proc p {} { set r {}; foreach {x y} {1 2 3} { lappend r $x-$y }; return $r }; p"),
            "1-2 3-",
        );
        // Two groups in lockstep.
        assert_eq!(
            ev("proc p {} { set r {}; foreach a {1 2} b {x y} { lappend r $a$b }; return $r }; p"),
            "1x 2y",
        );
        // Empty data list: zero iterations, empty result.
        assert_eq!(
            ev("proc p {} { set hit 0; foreach i {} { incr hit }; return $hit }; p"),
            "0",
        );
        // Empty body word inlines too.
        assert_eq!(
            ev("proc p {} { foreach i {1 2} {}; return done }; p"),
            "done",
        );
        // The loop variable binds a slot the rest of the body reads.
        assert_eq!(
            ev("proc p {} { set s 0; foreach i {1 2 3 4} { incr s $i }; return $s }; p"),
            "10",
        );
        // Nested inline foreach.
        assert_eq!(
            ev("proc p {} { set r {}; foreach a {1 2} { foreach b {x y} { lappend r $a$b } }; return $r }; p"),
            "1x 1y 2x 2y",
        );
    }

    #[test]
    fn test_foreach_inline_break_continue() {
        assert_eq!(
            ev("proc p {} { set r {}; foreach i {1 2 3 4} { if {$i == 3} break; lappend r $i }; return $r }; p"),
            "1 2",
        );
        assert_eq!(
            ev("proc p {} { set r {}; foreach i {1 2 3 4} { if {$i == 2} continue; lappend r $i }; return $r }; p"),
            "1 3 4",
        );
        // Level-2 break passes the loop through: catch reports code 2 and
        // the result variable stays empty (probed tclsh: p=2, resc=,,).
        assert_eq!(
            ev("proc p {} { set c [catch {foreach i {1} { return -code break -level 2 }}]; return $c }; p"),
            "2",
        );
        assert_eq!(
            ev("proc q {} { catch {foreach i {1} { return -code break -level 2 }} c; return ,$c, }; q"),
            ",,",
        );
        // return unwinds the proc with its value.
        assert_eq!(ev("proc p {} { foreach i {1 2} { return $i } }; p"), "1",);
    }

    #[test]
    fn test_lmap_inline_values() {
        assert_eq!(
            ev("proc p {} { lmap i {1 2 3} { expr {$i * 2} } }; p"),
            "2 4 6",
        );
        // break keeps the results collected so far; continue skips one.
        assert_eq!(
            ev("proc p {} { lmap i {1 2 3 4} { if {$i == 2} break; expr {$i * 10} } }; p"),
            "10",
        );
        assert_eq!(
            ev("proc p {} { lmap i {1 2 3} { if {$i == 2} continue; expr {$i * 10} } }; p"),
            "10 30",
        );
        // return -level 0 completes as an ordinary command: collected.
        assert_eq!(
            ev("proc p {} { lmap i {1 2} { return -level 0 v$i } }; p"),
            "v1 v2",
        );
        // lmap with a multi-var group.
        assert_eq!(
            ev("proc p {} { lmap {a b} {1 2 3 4} { expr {$a + $b} } }; p"),
            "3 7",
        );
    }

    #[test]
    fn test_foreach_inline_error_framing() {
        // Compiled shape (probed tclsh): the body error names no foreach
        // frame — innermost command frame + absolute procedure line.
        let (m, _c, info) =
            caught("proc p {} {\n    foreach x {1 2 3} {\n        nosuchcmd\n    }\n}\np");
        assert_eq!(m, "invalid command name \"nosuchcmd\"");
        assert!(info.contains("\"nosuchcmd\""), "inner frame in {info}");
        assert!(
            info.contains("(procedure \"p\" line 3)"),
            "absolute line in {info}"
        );
        assert!(!info.contains("\"foreach\" body"), "no body frame: {info}");
        assert!(!info.contains("\"foreach x"), "no foreach frame: {info}");

        // Var-write failure in compiled context: PLAIN (no decoration) but
        // with the foreach command's harness frame + TCL WRITE VARNAME.
        let (m, c, info) =
            caught("proc p {} {\n    set a(0) 44\n    foreach a {1 2 3} { set x 1 }\n}\np");
        assert_eq!(m, "can't set \"a\": variable is array");
        assert_eq!(c, "TCL WRITE VARNAME");
        assert!(
            info.contains("\"foreach a {1 2 3} { set x 1 }\""),
            "cmd frame in {info}"
        );
        assert!(
            info.contains("(procedure \"p\" line 3)"),
            "line 3 in {info}"
        );
        assert!(
            !info.contains("(setting foreach loop variable"),
            "no decoration: {info}"
        );
    }

    #[test]
    fn test_foreach_dispatched_error_framing() {
        // Top level (no compiledLocals): the dispatched shape — body exit
        // frame + decoration, body-relative lines (foreach-1.14 shape).
        let (m, c, info) = caught("unset -nocomplain a; set a(0) 44; foreach a {1 2 3} {}");
        assert_eq!(m, "can't set \"a\": variable is array");
        assert_eq!(c, "TCL WRITE VARNAME");
        assert!(
            info.contains("(setting foreach loop variable \"a\")"),
            "decoration in {info}"
        );

        let (m, _c, info) = caught("foreach i {1 2 3} { nosuchcmd }");
        assert_eq!(m, "invalid command name \"nosuchcmd\"");
        assert!(
            info.contains("(\"foreach\" body line 1)"),
            "exit frame in {info}"
        );
        assert!(
            info.contains("\"foreach i {1 2 3} { nosuchcmd }\""),
            "harness in {info}"
        );
    }

    #[test]
    fn test_lmap_dispatched_error_framing() {
        // The dispatched-lmap fixes: decoration + errorCode, body exit
        // frame, loop-level handling (probed tclsh 8.6.17).
        let (m, c, info) = caught("unset -nocomplain a; set a(0) 44; lmap a {1 2 3} {set x 1}");
        assert_eq!(m, "can't set \"a\": variable is array");
        assert_eq!(c, "TCL WRITE VARNAME");
        assert!(
            info.contains("(setting lmap loop variable \"a\")"),
            "decoration in {info}"
        );

        let (m, _c, info) = caught("lmap i {1 2 3} { nosuchcmd }");
        assert_eq!(m, "invalid command name \"nosuchcmd\"");
        assert!(
            info.contains("(\"lmap\" body line 1)"),
            "exit frame in {info}"
        );
        assert!(
            info.contains("\"lmap i {1 2 3} { nosuchcmd }\""),
            "harness in {info}"
        );

        // A level-2 break escapes the dispatched lmap (catch sees 2), and
        // the multi-line body frame counts body-relative lines.
        let (_m, _c, info) = caught("lmap i {1 2} {\n    set t $i\n    nosuchcmd2\n}");
        assert!(
            info.contains("(\"lmap\" body line 3)"),
            "body-relative line in {info}"
        );
    }

    #[test]
    fn test_foreach_slots_and_degrade() {
        // The loop variable lands in a slot the compiled body reads; a
        // later `set` of the same name sees the same storage.
        assert_eq!(
            ev("proc p {} { set last 0; foreach i {5 6 7} { set last $i }; return $last }; p"),
            "7",
        );
        // upvar to a loop variable degrades the frame: iteration still
        // writes through the name path.
        assert_eq!(
            ev("proc inner {n} { upvar 1 $n s; set s 99 }\nproc p {} { set r {}; foreach i {1 2} { inner i; lappend r $i }; return $r }; p"),
            "99 99",
        );
        // unset mid-loop recreates the variable on the next binding.
        assert_eq!(
            ev("proc p {} { set r {}; foreach i {1 2 3} { lappend r [info exists i]; unset i }; return $r }; p"),
            "1 1 1",
        );
        // Non-candidate loop names (qualified) bind through set_var.
        assert_eq!(
            ev("proc p {} { set r {}; foreach ::g {1 2} { lappend r $::g }; return $r }; p"),
            "1 2",
        );
    }

    #[test]
    fn test_foreach_in_noninline_shapes_stay_dispatched() {
        // Quoted body word: the compiler requires braces-only verbatim —
        // dispatched, so the body error gains the exit frame.
        let mut interp = Interp::new();
        let r = interp
            .eval("proc p {} { foreach i {1} \"nosuchcmd\" }\ncatch {p} m\nset ::errorInfo")
            .unwrap();
        let info = r.as_str();
        assert!(
            info.contains("(\"foreach\" body line 1)"),
            "dispatched shape: {info}"
        );
        // A body from a variable: dispatched as well.
        let mut interp = Interp::new();
        let r = interp
            .eval("proc p {b} { foreach i {1} $b }\ncatch {p nosuchcmd} m\nset ::errorInfo")
            .unwrap();
        let info = r.as_str();
        assert!(
            info.contains("(\"foreach\" body line 1)"),
            "var body dispatched: {info}"
        );
    }

    #[test]
    fn test_catch_body_shapes_by_context() {
        // tclsh inlines a braces-only catch body into proc-context units
        // (procs, lambdas) and leaves it a dispatched unit everywhere
        // else.  Probed shapes:
        // - dispatched: `(setting lmap loop variable …)` + `invoked
        //   from within`;
        // - inlined: plain write + `while executing` (the compiled
        //   var-write frame).
        assert_eq!(
            ev("set a(0) 44; catch {lmap a {1 2 3} {}} m; set ::errorInfo"),
            "can't set \"a\": variable is array\n    (setting lmap loop variable \"a\")\n    invoked from within\n\"lmap a {1 2 3} {}\"",
        );
        assert_eq!(
            ev("proc p {} { set a(0) 44; catch {lmap a {1 2 3} {}} m; set ::errorInfo }; p"),
            "can't set \"a\": variable is array\n    while executing\n\"lmap a {1 2 3} {}\"",
        );
        // Apply bodies compile like proc bodies — same inlined shape.
        assert_eq!(
            ev("apply {{} { set a(0) 44; catch {lmap a {1 2 3} {}} m; set ::errorInfo }}"),
            "can't set \"a\": variable is array\n    while executing\n\"lmap a {1 2 3} {}\"",
        );
        // An eval'd string inside a proc is a fresh unit — the catch
        // body inside it is dispatched again.
        assert_eq!(
            ev("proc p {} { set a(0) 44; eval {catch {lmap a {1 2 3} {}} m}; set ::errorInfo }; p"),
            "can't set \"a\": variable is array\n    (setting lmap loop variable \"a\")\n    invoked from within\n\"lmap a {1 2 3} {}\"",
        );
        // A non-braces-only body word (quoted / from a variable) stays
        // dispatched even inside a proc.
        assert_eq!(
            ev("proc p {} { set a(0) 44; catch \"lmap a {1 2 3} {}\" m; set ::errorInfo }; p"),
            "can't set \"a\": variable is array\n    (setting lmap loop variable \"a\")\n    invoked from within\n\"lmap a {1 2 3} {}\"",
        );
        assert_eq!(
            ev("proc p {b} { set a(0) 44; catch $b m; set ::errorInfo }; p {lmap a {1 2 3} {}}"),
            // 动态体脚本的错误在 proc 帧内多记一次 invoker 帧（tclsh
            // 8.6.17 实测：`invoked from within "catch $b m"`）。
            "can't set \"a\": variable is array\n    (setting lmap loop variable \"a\")\n    invoked from within\n\"lmap a {1 2 3} {}\"\n    invoked from within\n\"catch $b m\"",
        );
    }

    #[test]
    fn test_apply_lambda_compiles() {
        // tclsh compiles lambda bodies like proc bodies; the inline
        // foreach/lmap now applies to them (defaults, args, slots).
        assert_eq!(
            ev("apply {{x} { set r {}; foreach i $x { lappend r [expr {$i * 2}] }; return $r }} {1 2 3}"),
            "2 4 6",
        );
        assert_eq!(
            ev("apply {{} { lmap i {1 2 3} { expr {$i * $i} } }}"),
            "1 4 9"
        );
        assert_eq!(ev("apply {{a {b 10}} { expr {$a + $b} }} 5"), "15");
        assert_eq!(ev("apply {{args} { llength $args }} a b c"), "3");
        // The lambda boundary frame survives compilation.
        let mut interp = Interp::new();
        let r = interp
            .eval("catch {apply {{} { nosuchcmd }}} m\nset ::errorInfo")
            .unwrap();
        let info = r.as_str().to_string();
        assert!(info.contains("\"nosuchcmd\""), "inner frame in {info}");
        assert!(
            info.contains("(lambda term \"{} { nosuchcmd }\" line 1)"),
            "lambda frame in {info}"
        );
        // A non-parsing lambda body keeps the per-call parse-error path.
        assert_eq!(
            ev("catch {apply {{} { set x \"unterm}} } m; set m"),
            "missing \""
        );
    }

    #[test]
    fn test_foreach_inside_loop_constructs() {
        // A foreach in an inlined while/if body of a compiled proc is part
        // of the same unit (compiled shape); in a while with a non-literal
        // condition the body is a nested unit (dispatched shape).
        let mut interp = Interp::new();
        let r = interp
            .eval(concat!(
                "proc a {} { set c 1; while $c { foreach i {1} { nosuchcmd } ; set c 0 } }\n",
                "catch {a} m\nset ::errorInfo\n",
            ))
            .unwrap();
        assert!(
            r.as_str().contains("(\"foreach\" body line 1)"),
            "nested-unit dispatched: {}",
            r.as_str()
        );

        let mut interp = Interp::new();
        let r = interp
            .eval(concat!(
                "proc b {} { if {1} { foreach i {1} { nosuchcmd } } }\n",
                "catch {b} m\nset ::errorInfo\n",
            ))
            .unwrap();
        let info = r.as_str();
        assert!(info.contains("\"nosuchcmd\""), "inner frame in {info}");
        assert!(
            !info.contains("\"foreach\" body"),
            "same-unit compiled: {info}"
        );
        assert!(
            info.contains("(procedure \"b\" line 1)"),
            "abs line in {info}"
        );
    }
}

#[cfg(test)]
mod slot_locals_tests {
    //! E2 slot-resolved proc locals: slots are the canonical store of the
    //! compiled locals table's names; every name-keyed path aliases them.

    use crate::interp::Interp;

    fn ev(script: &str) -> String {
        let mut interp = Interp::new();
        interp.eval(script).unwrap().as_str().to_string()
    }

    fn assert_both(script: &str, want: &str) {
        // (named assert_both for the historical two-engine form; the
        // tree-walk half lives in the external sweep — env-var toggling
        // here would race the OnceLock under parallel tests)
        assert_eq!(ev(script), want, "{script}");
    }

    #[test]
    fn test_slot_basics() {
        assert_both(
            "proc p {a b} { set c [expr {$a + $b}] ; incr c ; return $c }; p 1 2",
            "4",
        );
        assert_both("proc q {} { set x 5; set x }; q", "5");
        assert_both("proc r {a} { set a 9; return $a }; r 1", "9");
        assert_both(
            "proc s {x args} { return $x|[llength $args] }; s 1 2 3",
            "1|2",
        );
        assert_both("proc d {a {b 7}} { return $a+$b }; d 1", "1+7");
    }

    #[test]
    fn test_slot_use_before_set_error() {
        assert_both(
            "proc p {} { puts $never }; catch p m; set m",
            "can't read \"never\": no such variable",
        );
        assert_both(
            "proc p {a} { unset a; set a }; catch {p 1} m; set m",
            "can't read \"a\": no such variable",
        );
    }

    #[test]
    fn test_slot_uncompiled_writer_aliasing() {
        // foreach writes a table name through the name path.
        assert_both(
            "proc f {} { set total 0; foreach i {1 2 3} { incr total $i }; return $total }; f",
            "6",
        );
        // catch stores its result into a table name.
        assert_both(
            "proc c {} { set msg old; catch {error boom} msg; return $msg }; c",
            "boom",
        );
        // lappend mutates a table name.
        assert_both("proc l {} { set v a; lappend v b; return $v }; l", "a b");
        // append / unset / recreate cycles.
        assert_both("proc a {} { set v 1; unset v; set v 2; return $v }; a", "2");
        // info exists sees slot state.
        assert_both("proc e {x} { return [info exists x] }; e 1", "1");
        assert_both("proc e2 {x} { unset x; return [info exists x] }; e2 1", "0");
        // expr reads the slot (loop-condition shape).
        assert_both(
            "proc w {} { set i 0; while {$i < 4} { incr i }; return $i }; w",
            "4",
        );
    }

    #[test]
    fn test_slot_degrade_upvar() {
        // upvar to a caller local: both frames observe one variable.
        assert_both(
            "proc inner {n} { upvar 1 $n s; incr s }; proc outer {} { set shared 41; inner shared; return $shared }; outer",
            "42",
        );
        // upvar onto an existing local name errors (exists check consults
        // the migrated map).
        assert_both(
            "proc p {} { set x 1; upvar 0 y x }; catch p m; set m",
            "variable \"x\" already exists",
        );
    }

    #[test]
    fn test_slot_degrade_global() {
        assert_both(
            "set g 10; proc p {} { global g; incr g; return $g }; p; set g",
            "11",
        );
        // A global'd name that was already written compiled: tclsh
        // errors (`global` on a defined local, TclPtrObjMakeUpvarIdx's
        // "variable already exists"); the undefined slot still links.
        assert_both(
            "proc p {} { set g2 3; global g2 }; catch {p} m; set m",
            "variable \"g2\" already exists",
        );
        assert_both("proc p {} { global g3; set g3 3; return $g3 }; p", "3");
    }

    #[test]
    fn test_slot_degrade_array() {
        assert_both("proc p {} { set a(0) x; return [array exists a] }; p", "1");
        // Element read/write through the map after array-ification.
        assert_both(
            "proc p {} { set a(0) 1; set a(1) 2; return $a(0)$a(1) }; p",
            "12",
        );
    }

    #[test]
    fn test_slot_degrade_trace() {
        assert_both(
            "proc p {} { set t 1; trace add variable t write {apply {args {set ::hit 1}}}; set t 2; return [list $t [info exists ::hit]] }; p",
            "2 1",
        );
    }

    #[test]
    fn test_slot_enumeration_degrades() {
        assert_both(
            "proc p {a b} { set loc1 1; set loc2 2; lsort [info locals] }; p 1 2",
            "a b loc1 loc2",
        );
        assert_both("proc p {z} { set w 9; lsort [info vars] }; p 5", "w z");
        assert_both(
            "proc p {q} { set inner 3; info frame 0 }; p 9",
            // X15（oracle 键序钉形 2026-12-07）：dict 序 = type proc
            // line cmd proc level（键集 line/proc/cmd——旧桩形
            // locals/空 cmd 随 info frame 真形退役）。
            "type proc line 1 cmd {info frame 0} proc ::p level 0",
        );
    }

    #[test]
    fn test_slot_tailcall_rebind() {
        // The tailcall loop re-gates per iteration; slot binding follows
        // the new proc's table.
        assert_both(
            "proc tc {n acc} { if {$n <= 0} { return $acc }; tailcall tc [expr {$n - 1}] [expr {$n + $acc}] }; tc 5 0",
            "15",
        );
        assert_both(
            "proc a {n} { if {$n <= 0} { return a }; tailcall b [expr {$n - 1}] }; proc b {n} { if {$n <= 0} { return b }; tailcall a [expr {$n - 1}] }; a 4",
            "a",
        );
    }

    #[test]
    fn test_slot_epoch_fallback() {
        // Shadowing an inline-folded command bumps the epoch: the compiled
        // body goes stale and the call runs tree-walked, where the frame
        // is name-keyed (slot gate consults the same epoch) and the body's
        // slot ops take their name fallbacks.  The shadow forwards to the
        // renamed builtin, so the observable result is unchanged.
        // D3 F3: the stale body is now RECOMPILED at the call gate (same
        // source text, live binding surface) and runs bytecode — the
        // tree-walk below is only the recompile-refused backstop.
        let script = "proc p {a} { set b [expr {$a + 1}]; return $b }; \
rename set myset; \
proc set {args} { uplevel 1 [linsert $args 0 myset] }; \
p 1";
        assert_eq!(ev(script), "2");
    }

    #[test]
    fn test_f3_stale_proc_body_recompiles() {
        // D3 F3：定义后遮蔽 Tier1 折叠名的 proc 体不再落树——失配体在
        // 消费门重编译（memo 键 = 失配单元，重编译产物 epoch 对齐当前
        // 代），遮蔽体经分派活绑定可见。memo 在席 = 走了重编译 →
        // exec_bytecode（它只在 F3 门填充）。
        let mut interp = Interp::new();
        interp.eval("proc p {a} { incr a 10; return $a }").unwrap();
        assert_eq!(interp.tier1_epoch, 0);
        // `incr` 遮蔽（rename away + 重定义，Tier1 折叠名）→ bump。
        interp.eval("rename incr myincr").unwrap();
        interp
            .eval("proc incr {args} { uplevel 1 [linsert $args 0 myincr] }")
            .unwrap_or_else(|e| panic!("shadow proc must define: {e}"));
        assert!(interp.tier1_epoch > 0, "redefining a Tier1 leaf must bump");
        let r = interp.eval("p 5").unwrap();
        assert_eq!(r.as_str(), "15");
        assert!(
            !interp.cc.stale_recompiles.is_empty(),
            "stale body must be recompiled (F3), not tree-walked"
        );
        // 每世代一次：同体同代重复调用不再重编译（memo 命中，条目数不变）。
        let memo_len = interp.cc.stale_recompiles.len();
        assert_eq!(interp.eval("p 6").unwrap().as_str(), "16");
        assert_eq!(interp.cc.stale_recompiles.len(), memo_len);
    }

    // embedded 组合不装载标准库（本测的 unknown→auto_load 链依赖
    // init.tcl 的 unknown/auto_load_index proc）——同 mod.rs 门控。
    #[cfg(feature = "tcl-stdlib")]
    #[test]
    fn test_f3_stale_eval_unit_recompiles() {
        // D3 F3：eval 单元失配重编译并换入 bytecode_cache——同文本再次
        // eval 走字节码（条目 epoch 对齐当前代），不再整单元落树。
        let mut interp = Interp::new();
        interp.eval("incr x 3").unwrap();
        assert_eq!(interp.eval("set x").unwrap().as_str(), "3");
        let before_epoch = interp.tier1_epoch;
        // rename away `incr`（Tier1 折叠名）→ bump；同文本 eval 的是缓存
        // 单元——重编译后分派活绑定（incr 不存在 → 报错形状与树遍历同）。
        interp.eval("rename incr gone_incr").unwrap();
        assert!(interp.tier1_epoch > before_epoch);
        // 失配重编译只换条目不新增：eval 前后缓存条目数不变（同键换值）。
        let _units_before_recomp = interp.cc.bytecode_cache.len();
        let err = interp.eval("incr x 3").unwrap_err();
        // 9.1 oracle 钉形（2026-12-04 复核）：rename 后 dispatch miss
        // → unknown → auto_load 链（内层 incr i -1 再入 unknown →
        // UnknownPending 自引用守卫），最终 msg/EC =
        // invalid command name "incr" / TCL LOOKUP COMMAND incr，
        // errorInfo 含 (autoloading "incr") 链帧。
        // （断言改查 message_text——Debug 转义形态对引号子串脆弱。）
        // 9.1 oracle 对本序列的钉形：auto_load_index 体（定义时编译、
        // INCR 操作码固化）内的 incr i -1 照常工作 → auto_load 0 →
        // ::unknown 报 clean invalid command。rtcl 现行 = 惰性编译 +
        // runtime fold-degrade → UnknownPending 自引用错误——已知
        // 架构差（proc 体编译时机：惰性 vs 定义时），错误语义等价
        // （incr 调用失败、x 不变），独立项目对齐。
        assert!(
            err.message_text().contains("incr"),
            "incr 调用必须失败（fold 不命中旧绑定）: {err:?}"
        );
        assert!(
            format!("{err:?}").contains("TCL LOOKUP COMMAND incr")
                || format!("{err:?}").contains("NONE"),
            "stale fold must not fire, dispatch must: {err:?}"
        );
        // vendored init.tcl（9.1）：miss 期间 unknown/auto_load 链**合法
        // 编译并缓存**新单元（auto_load_index 等）——旧的「缓存计数不
        // 变」钉形随之退役；键驻留断言（下方 get("incr x 3")）保留。
        let m = interp.eval("catch {incr x 3} m; set m").unwrap();
        assert_eq!(m.as_str(), "invalid command name \"incr\"");
        // 缓存条目已被重编译产物换入（epoch 对齐当前代）。
        let recompiled = interp
            .cc
            .bytecode_cache
            .get("incr x 3")
            .expect("unit stays cached");
        assert_eq!(recompiled.epoch, interp.tier1_epoch);
        // rename 回来（另一个 bump）→ 同文本再次重编译，字节码恢复原语义。
        interp.eval("rename gone_incr incr").unwrap();
        assert_eq!(interp.eval("incr x 4").unwrap().as_str(), "7");
        assert_eq!(interp.eval("set x").unwrap().as_str(), "7");
    }

    #[test]
    fn test_f3_shadowed_at_compile_time_runs_bytecode() {
        // D3 F3：epoch > 0 的世界里新编译的 eval 单元按当前遮蔽面折叠
        // （遮蔽名分派），epoch 戳对齐消费门——快路径不再「一次遮蔽全
        // 灭」。遮蔽体经分派可见（树遍历同语义）。
        let mut interp = Interp::new();
        interp.eval("rename incr myincr").unwrap();
        interp
            .eval("proc incr {args} { uplevel 1 [linsert $args 0 myincr] }")
            .unwrap();
        let epoch = interp.tier1_epoch;
        assert!(epoch > 0);
        assert_eq!(
            interp.eval("set y 0; incr y 5; set y").unwrap().as_str(),
            "5"
        );
        let unit = interp
            .cc
            .bytecode_cache
            .get("set y 0; incr y 5; set y")
            .expect("eval unit cached");
        assert_eq!(unit.epoch, epoch, "fresh unit stamped with current epoch");
    }

    #[test]
    fn test_f5_big_script_compiles_per_request() {
        // D3 F5：超 parse-cache 门（默认 1MiB）的顶层 eval 按请求编译
        // 执行——不再落树；按请求单元不进 parse_cache/bytecode_cache。
        let mut interp = Interp::new();
        let mut big = String::from("set acc {}\n");
        let line = "lappend acc [expr {2 ** 3}]\n";
        while big.len() <= 1_048_576 {
            big.push_str(line);
        }
        big.push_str("llength $acc");
        let big_len = big.len();
        assert!(big_len > 1_048_576);
        let r = interp.eval(&big).unwrap();
        // 列表项数 = lappend 行数——结果正确即全单元执行完毕。
        let n = big.matches(line).count();
        assert_eq!(r.as_str(), n.to_string());
        // 按请求单元不缓存（F5 门绕过键/存入）。
        assert!(
            !interp.cc.parse_cache.contains_key(big.as_str()),
            "big text must not enter parse_cache"
        );
        assert!(
            !interp.cc.bytecode_cache.contains_key(big.as_str()),
            "big text must not enter bytecode_cache"
        );
        // 错误路径的字节一致形（>1MiB errorInfo 与小单元逐字节一致）由
        // judge/audit-cases/f5-bigscript.sh 在 CLI 层验证（error_report
        // 的文件语境帧归属），进程内不重复。
    }

    #[test]
    fn test_f6_body_memo_capacity_nested_loops() {
        // D3 F6：深嵌套 + 多互异动态体（非 braced 字面量才进
        // eval_body_value/memo——braced 体被编译器内联进外层单元）。
        // 驻集 10（5 体 + 5 next）> 旧 4 槽：容量 32 覆盖深嵌套驻集；
        // 淘汰永不落树（F3/F5 不变式：miss 经 eval 缓存门回字节码）。
        let mut interp = Interp::new();
        interp
            .eval(
                r#"
set acc 0
set b1 {incr acc 1}
set b2 {incr acc 2}
set b3 {incr acc 3}
set b4 {incr acc 4}
set b5 {incr acc 5}
for {set i 0} {$i < 2} {incr i} {
    for {set j 0} {$j < 1} {incr j} $b1
    for {set j 0} {$j < 1} {incr j} $b2
    for {set j 0} {$j < 1} {incr j} $b3
    for {set j 0} {$j < 1} {incr j} $b4
    for {set j 0} {$j < 1} {incr j} $b5
}
set acc
"#,
            )
            .unwrap();
        // 2 × (1+2+3+4+5) = 30——全部动态体/next 执行完毕且语义正确。
        assert_eq!(interp.eval("set acc").unwrap().as_str(), "30");
        assert!(
            interp.cc.body_memo.len() > 4,
            "nested-loop resident set must exceed the old 4-slot capacity, got {}",
            interp.cc.body_memo.len()
        );
        // 淘汰路径的语义面：挤出后同体仍字节码执行（结果一致）——此处
        // 靠 10+ 驻集循环的正确性间接钉住；tf 事件由 f6-bodymemo.sh 在
        // dbg 构建下钉 0。
    }

    #[test]
    fn test_slot_statics_stay_name_keyed() {
        assert_both("proc p {} { set c 5; return $c }; p", "5");
    }

    #[test]
    fn test_slot_duplicate_param_names_stay_name_keyed() {
        // Duplicate parameter names dedup in the compiled locals table
        // (params {old - -} → table len 2), so the positional slot binding
        // would write past the table: the slot gate must detect the
        // misalignment and keep the frame name-keyed (tclsh rejects such
        // procs at definition; rtcl accepts them with map semantics).
        assert_both(
            "proc cb {old - -} { return [list $old [info level 0]] }; cb a b c",
            "a {cb a b c}",
        );
        // rtcl's map binding is last-wins for a readable duplicate (tclsh
        // 8.6.17 is first-wins — a recorded divergence class, not slot
        // business); both engines must agree on it.
        assert_both("proc dq {x x} { return $x }; dq 7 8", "8");
        // (Non-candidate formal names — qualified, array-element, empty —
        // are rejected at `proc` definition in both rtcl and tclsh, so
        // duplicates are the only reachable misalignment; the gate's zip
        // alignment also covers them defensively, e.g. for apply lambdas.)
    }

    #[test]
    fn test_slot_exotic_param_names() {
        // Non-candidate parameter names bind through the map; the frame
        // forgoes slots entirely and stays correct.
        assert_both("proc p {a b} { return [list $a $b] }; p 1 2", "1 2");
        assert_both(
            "proc p {n} { set n [expr {$n * 2}]; return $n }; p 21",
            "42",
        );
    }

    #[test]
    fn test_for_tail_fusion_continue_landing() {
        // The for-tail fusion (ForNextIncrLocal/Var) owns the next-script
        // region head — a `continue` in the body now lands ON the fused
        // op, which must run the next script and take the backedge with
        // the same step-count charging as the 3-op form.
        assert_both(
            "proc p {} { set acc {}; for {set i 0} {$i < 5} {incr i} { \
             if {$i == 1 || $i == 3} continue; lappend acc $i }; return $acc }; p",
            "0 2 4",
        );
        // Same shape with a variable-name next script (top-level loop →
        // name-keyed incr → ForNextIncrVar).
        assert_both(
            "set acc {}; for {set i 0} {$i < 4} {incr i} { if {$i == 2} continue; lappend acc $i }; set acc",
            "0 1 3",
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
    pub(crate) fn shadowed_tier1_folds(&self) -> Vec<String> {
        self.shadowed_tier1_folds_in(Some(self.syms.borrow().get(self.current_namespace)))
    }

    /// [`Self::shadowed_tier1_folds`] 的保守口径（任意命名空间的叶名
    /// 都算遮蔽）。供**跨命名空间移动的体**使用：apply lambda 体按词
    /// 元缓存（lambda_code_cache），无第三元时随调用者命名空间运行
    /// （proc.rs ns_override 臂）——定义时点无法钉住运行语境，按
    /// any-ns 收窄折叠。保守正确（少折叠 = 多分派，语义不缺）。
    #[allow(dead_code)]
    pub(crate) fn shadowed_tier1_folds_any_ns(&self) -> Vec<String> {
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
    pub(crate) fn boot_snapshot_eligible(&self) -> bool {
        self.in_rt_prelude
            && !self.raw_strings
            && !vm_diag_mode()
            && self.tier1_epoch == 0
            && self.debug.exec_traces.is_empty()
            && !super::boot_snapshot::jit_precompile_hook_registered()
    }

    fn shadowed_tier1_folds_in(&self, cur: Option<&str>) -> Vec<String> {
        const SHADOW_FOLD_CACHE_MAX: usize = 64;
        let epoch = self.tier1_epoch;
        {
            let cache = self.cc.shadow_fold_cache.borrow();
            if let Some((_, _, vals)) = cache
                .iter()
                .find(|(e, k, _)| *e == epoch && k.as_deref() == cur)
            {
                return vals.clone();
            }
        }
        let mut out: Vec<String> = Vec::new();
        let mut shadowed = |key: &str, is_canonical_builtin: bool| {
            let leaf = key.rsplit("::").next().unwrap_or(key);
            if !rtcl_parser::compiler::TIER1_FOLD_LEAVES.contains(&leaf) {
                return;
            }
            let ns = match key.rfind("::") {
                // `::leaf`（绝对全局）与 `a::leaf`（限定）分野。
                Some(0) => "::",
                Some(i) => &key[..i],
                None => "::", // 裸键 = 全局
            };
            let visible = match cur {
                Some(c) => ns == "::" || ns == c,
                None => true,
            };
            // commands 表条目 fn == 内建本体 = register_builtins 的自身
            // 注册（内建即折叠目标，非遮蔽）；!= = 注册后覆盖（宿主
            // register_command / alias dispatcher / oo 对象命令）。
            if visible && !is_canonical_builtin && !out.iter().any(|s| s == leaf) {
                out.push(leaf.to_string());
            }
        };
        for k in self.cmd.proc_keys() {
            shadowed(k, false);
        }
        for k in self.cmd.builtin_keys() {
            // 叶名不在折叠名单先剪枝：无论 fn 与内建本体异同都进不了
            // out——先探内建再筛叶会把每条注册命令键都送进底表探针
            // （oo 每实例一条 `::oo::ObjN` 命令时，n 键 × 探针即编译缝
            // 的 O(存活对象数) 面；task/ooperf）。剪枝后非折叠叶名的
            // 键零探针，语义不变（`shadowed` 对这些键本就早退）。
            let leaf0 = k.rsplit("::").next().unwrap_or(k);
            if !rtcl_parser::compiler::TIER1_FOLD_LEAVES.contains(&leaf0) {
                continue;
            }
            let shadow = match (self.cmd.builtin_get(k), self.canonical_builtin_fn(k)) {
                (Some(f), Some(c)) => !core::ptr::fn_addr_eq(f, c),
                _ => true,
            };
            shadowed(k, !shadow);
        }
        for k in self.aliases.keys() {
            shadowed(k, false);
        }
        // X5：对象/类命令（objects 子表）永非内建本体——折叠名单内
        // 叶名的对象键一律分派（`oo::class create incr` 后编译单元
        // 不得把 `incr` 折成内建）；名单外叶名本就不折叠，剪枝零探针
        // （ooperf 律同 commands 环）。
        for k in self.cmd.object_keys() {
            let leaf0 = k.rsplit("::").next().unwrap_or(k);
            if !rtcl_parser::compiler::TIER1_FOLD_LEAVES.contains(&leaf0) {
                continue;
            }
            shadowed(k, false);
        }
        for k in self.cmd.alias_keys() {
            shadowed(k, false);
        }
        for k in self.cmd.ensemble_keys() {
            shadowed(k, false);
        }
        // A hidden command must not be folded into compiled code either:
        // the fold would keep `set` working after `interp hide … set`.
        for k in self.sub.hidden_cmds.keys() {
            shadowed(k, false);
        }
        // F3 配套（rename-away 面）：折叠名单内、当前语境裸名解析链
        // 解析不到内建本体的叶名也一律分派。名字整体消失（`rename incr
        // gone`）时上面的表键在席扫描看不见它——编译照折叠发射，折叠
        // op 运行期绕过分派静默执行内建，而树遍历/tclsh 报 invalid
        // command（旧世界里这类单元靠 epoch-0 戳被消费门整体拒绝才没
        // 跑错；F3 盖章/重编译后单元会真跑，缺口必须在此闭合）。缺失
        // 名走分派 = 错误形状与树遍历逐字节同形。
        for leaf in rtcl_parser::compiler::TIER1_FOLD_LEAVES {
            if out.iter().any(|s| s == leaf) {
                continue;
            }
            let missing = match cur {
                Some(_) => {
                    match crate::interp::commands::proc::resolve_command_key(self, leaf) {
                        // 解析到的键不是内建本体（proc/alias/ensemble/
                        // hidden 在席）即活遮蔽——与扫描判定同基准。
                        Some(key) => {
                            self.cmd.proc_contains(&key)
                                || self.aliases.contains_key(&key)
                                || self.cmd.alias_contains(&key)
                                || self.cmd.ensemble_contains(&key)
                                || self.sub.hidden_cmds.contains_key(&key)
                                || !match (
                                    self.cmd.builtin_get(&key),
                                    self.canonical_builtin_fn(&key),
                                ) {
                                    (Some(f), Some(c)) => core::ptr::fn_addr_eq(f, c),
                                    (None, None) => true,
                                    _ => false,
                                }
                        }
                        None => true,
                    }
                }
                // any-ns 口径：任意命名空间都无此叶名键 → 解析必然失败。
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
        {
            let mut cache = self.cc.shadow_fold_cache.borrow_mut();
            if cache.len() >= SHADOW_FOLD_CACHE_MAX {
                cache.remove(0);
            }
            cache.push((epoch, cur.map(|s| s.to_string()), out.clone()));
        }
        out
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
    use rtcl_ir::OpCode as O;

    fn census() -> Vec<O> {
        vec![
            O::PushConst(7),
            O::PushConstWide(70001),
            O::PushEmpty,
            O::PushInt(-5),
            O::PushFloat(1.5),
            O::PushTrue,
            O::PushFalse,
            O::Pop,
            O::Dup,
            O::LoadVar(11),
            O::StoreVar(12),
            O::StoreVarPop(13),
            O::LoadLocal(14),
            O::StoreLocal(15),
            O::StoreLocalPop(16),
            O::LoadArrayElem(17),
            O::StoreArrayElem(18),
            O::IncrVar(19, -20),
            O::IncrVarPop(21, 22),
            O::IncrLocal(23, -24),
            O::IncrLocalPop(25, 26),
            O::AppendVar(27),
            O::UnsetVar(28),
            O::VarExists(29),
            O::PushFrame(30),
            O::PopFrame,
            O::UpVar {
                level: 31,
                src: 32,
                dst: 33,
            },
            O::Global(34),
            O::Jump(35),
            O::JumpTrue(36),
            O::JumpFalse(37),
            O::LoopEnter { cont: 38, brk: 39 },
            O::LoopExit,
            O::ForeachStart {
                info: 40,
                next: 41,
                end: 42,
            },
            O::ForeachNext { info: 43, body: 44 },
            O::ForeachCollect,
            O::ForeachEnd,
            O::Break,
            O::Continue,
            O::Return,
            O::ReturnCode(45),
            O::Exit(3),
            O::Add,
            O::Sub,
            O::LappendLocal(46),
            O::LappendVar(47),
            O::LappendVarVar(48, 49),
            O::LappendSlotSlot(50, 51),
            O::BodyMarkFramed,
            O::AddSlotSlot(52, 53),
            O::AddSlotImm(54, -55),
            O::CmpSlotSlot(56, 57, 2),
            O::CmpSlotImm(58, -59, 4),
            O::AddVarVar(60, 61),
            O::AddVarImm(62, -63),
            O::CmpVarVar(64, 65, 1),
            O::CmpVarImm(66, -67, 5),
            O::CmpSlotSlotJumpTrue(68, 69, 3, 70),
            O::CmpSlotSlotJumpFalse(71, 72, 0, 73),
            O::CmpSlotImmJumpTrue(74, -75, 2, 76),
            O::CmpSlotImmJumpFalse(77, -78, 4, 79),
            O::CmpVarVarJumpTrue(80, 81, 1, 82),
            O::CmpVarVarJumpFalse(83, 84, 5, 85),
            O::CmpVarImmJumpTrue(86, -87, 0, 88),
            O::CmpVarImmJumpFalse(89, -90, 3, 91),
            O::Mul,
            O::Div,
            O::Mod,
            O::Pow,
            O::Neg,
            O::Eq,
            O::Ne,
            O::Lt,
            O::Gt,
            O::Le,
            O::Ge,
            O::StrEq,
            O::StrNe,
            O::And,
            O::Or,
            O::Not,
            O::BitAnd,
            O::BitOr,
            O::BitXor,
            O::BitNot,
            O::Shl,
            O::Shr,
            O::Concat(92),
            O::MakeList(93),
            O::ListAppend,
            O::ListIndex,
            O::ListLength,
            O::StrLen,
            O::StrIndex,
            O::ExpandList,
            O::ExpandMark,
            O::Call {
                cmd_id: 94,
                argc: 95,
            },
            O::CallExpand {
                cmd_id: 96,
                argc: 97,
            },
            O::DynCall { argc: 98 },
            O::DynCallExpand { argc: 99 },
            O::CallProc {
                proc_id: 100,
                argc: 101,
            },
            O::TailCallProc {
                proc_id: 102,
                argc: 103,
            },
            O::EvalScript,
            O::EvalExpr,
            O::CatchStart(104),
            O::CatchEnd,
            O::Line(105),
            O::BeginCmd(106),
            O::BeginCmdSubMark(107),
            O::ExprMarkBeginCmd(108),
            O::BeginCmdPushConst(109, 110),
            O::SubEndStoreLocalPop(111),
            O::SubEndStoreVarPop(112),
            O::SubEndReturn,
            O::SwapToNextMark,
            O::NextMarkBeginCmd(113),
            O::BeginCmdIncrLocalPop(114, 115, -116),
            O::BeginCmdIncrVarPop(117, 118, -119),
            O::ForNextIncrLocal(120, 121, -122, 123),
            O::ForNextIncrVar(124, 125, -126, 127),
            O::ForeachNextClose(128, 129),
            O::SlotSetAddSS {
                set_site: 130,
                expr_site: 131,
                a: 132,
                b: 133,
                dst: 134,
            },
            O::VarSetAddVV {
                set_site: 135,
                expr_site: 136,
                a: 137,
                b: 138,
                dst: 139,
            },
            O::PushConstSubMark(140),
            O::SubMarkBeginCmd(141),
            O::ExprMarkBeginPushConst(142, 143),
            O::SubSlotImm(144, -145),
            O::SubSlotSlot(146, 147),
            O::SubEndDynCall(148),
            O::SubEndCall {
                cmd_id: 149,
                argc: 150,
            },
            O::SubEndAdd,
            O::IncrVarStack(151),
            O::SubEndIncrVarStack(152),
            O::IncrLocalStack(153),
            O::SubEndIncrLocalStack(154),
            O::BodyMark,
            O::NextMark,
            O::SubMark,
            O::SubEnd,
            O::ExprMark,
            O::Nop,
        ]
    }

    #[test]
    fn classification_golden() {
        let golden: &[&str] = &[
            "CLS|0|false|None|PUSH_CONST 7",
            "CLS|0|false|None|PUSH_CONST_WIDE [70001]",
            "CLS|0|false|None|PUSH_EMPTY",
            "CLS|0|false|None|PUSH_INT -5",
            "CLS|0|false|None|PUSH_FLOAT 1.5",
            "CLS|0|false|None|PUSH_TRUE",
            "CLS|0|false|None|PUSH_FALSE",
            "CLS|0|false|None|POP",
            "CLS|0|false|None|DUP",
            "CLS|0|false|None|LOAD_VAR 11",
            "CLS|0|false|None|STORE_VAR 12",
            "CLS|0|false|None|STORE_VAR_POP 13",
            "CLS|0|false|None|LOAD_LOCAL 14",
            "CLS|0|false|None|STORE_LOCAL 15",
            "CLS|0|false|None|STORE_LOCAL_POP 16",
            "CLS|1|false|None|LOAD_ARRAY_ELEM 17",
            "CLS|2|false|None|STORE_ARRAY_ELEM 18",
            "CLS|0|false|None|INCR_VAR 19 -20",
            "CLS|0|false|None|INCR_VAR_POP 21 22",
            "CLS|0|false|None|INCR_LOCAL 23 -24",
            "CLS|0|false|None|INCR_LOCAL_POP 25 26",
            "CLS|2|false|None|APPEND_VAR 27",
            "CLS|2|false|None|UNSET_VAR 28",
            "CLS|1|false|None|VAR_EXISTS 29",
            "CLS|2|false|None|PUSH_FRAME 30",
            "CLS|2|false|None|POP_FRAME",
            "CLS|2|false|None|UPVAR level=31 src=32 dst=33",
            "CLS|2|false|None|GLOBAL 34",
            "CLS|0|false|None|JUMP 35",
            "CLS|0|false|None|JUMP_TRUE 36",
            "CLS|0|false|None|JUMP_FALSE 37",
            "CLS|0|false|None|LOOP_ENTER cont=38 brk=39",
            "CLS|0|false|None|LOOP_EXIT",
            "CLS|2|false|None|FOREACH_START info=40 next=41 end=42",
            "CLS|2|false|None|FOREACH_NEXT info=43 body=44",
            "CLS|2|false|None|FOREACH_COLLECT",
            "CLS|2|false|None|FOREACH_END",
            "CLS|0|false|None|BREAK",
            "CLS|0|false|None|CONTINUE",
            "CLS|0|false|None|RETURN",
            "CLS|0|false|None|RETURN_CODE 45",
            "CLS|2|false|None|EXIT 3",
            "CLS|0|false|None|ADD",
            "CLS|0|false|None|SUB",
            "CLS|0|false|None|LAPPEND_L 46",
            "CLS|2|false|None|LAPPEND_V 47",
            "CLS|2|false|None|LAPPEND_VV 48 49",
            "CLS|0|false|None|LAPPEND_SS 50 51",
            "CLS|0|false|None|BODY_MARK_FRAMED",
            "CLS|0|false|None|ADD_SS 52 53",
            "CLS|0|false|None|ADD_SI 54 -55",
            "CLS|0|false|None|CMP_SS 56 57 cc=2",
            "CLS|0|false|None|CMP_SI 58 -59 cc=4",
            "CLS|1|false|None|ADD_VV 60 61",
            "CLS|1|false|None|ADD_VI 62 -63",
            "CLS|1|false|None|CMP_VV 64 65 cc=1",
            "CLS|1|false|None|CMP_VI 66 -67 cc=5",
            "CLS|0|false|None|CMP_SS_JT 68 69 cc=3 -> 70",
            "CLS|0|false|None|CMP_SS_JF 71 72 cc=0 -> 73",
            "CLS|0|false|None|CMP_SI_JT 74 -75 cc=2 -> 76",
            "CLS|0|false|None|CMP_SI_JF 77 -78 cc=4 -> 79",
            "CLS|1|false|None|CMP_VV_JT 80 81 cc=1 -> 82",
            "CLS|1|false|None|CMP_VV_JF 83 84 cc=5 -> 85",
            "CLS|1|false|None|CMP_VI_JT 86 -87 cc=0 -> 88",
            "CLS|1|false|None|CMP_VI_JF 89 -90 cc=3 -> 91",
            "CLS|0|false|None|MUL",
            "CLS|0|false|None|DIV",
            "CLS|0|false|None|MOD",
            "CLS|0|false|None|POW",
            "CLS|0|false|None|NEG",
            "CLS|0|false|None|EQ",
            "CLS|0|false|None|NE",
            "CLS|0|false|None|LT",
            "CLS|0|false|None|GT",
            "CLS|0|false|None|LE",
            "CLS|0|false|None|GE",
            "CLS|0|false|None|STR_EQ",
            "CLS|0|false|None|STR_NE",
            "CLS|0|false|None|AND",
            "CLS|0|false|None|OR",
            "CLS|0|false|None|NOT",
            "CLS|0|false|None|BIT_AND",
            "CLS|0|false|None|BIT_OR",
            "CLS|0|false|None|BIT_XOR",
            "CLS|0|false|None|BIT_NOT",
            "CLS|0|false|None|SHL",
            "CLS|0|false|None|SHR",
            "CLS|0|false|None|CONCAT 92",
            "CLS|0|false|None|MAKE_LIST 93",
            "CLS|0|false|None|LIST_APPEND",
            "CLS|0|false|None|LIST_INDEX",
            "CLS|0|false|None|LIST_LENGTH",
            "CLS|0|false|None|STR_LEN",
            "CLS|0|false|None|STR_INDEX",
            "CLS|0|false|None|EXPAND_LIST",
            "CLS|0|false|None|EXPAND_MARK",
            "CLS|2|false|None|CALL cmd=94 argc=95",
            "CLS|2|false|None|CALL_EXPAND cmd=96 argc=97",
            "CLS|2|false|None|DYNCALL argc=98",
            "CLS|2|false|None|DYNCALL_EXPAND argc=99",
            "CLS|2|false|None|CALL_PROC proc=100 argc=101",
            "CLS|2|false|None|TAIL_CALL_PROC proc=102 argc=103",
            "CLS|2|false|None|EVAL_SCRIPT",
            "CLS|1|false|None|EVAL_EXPR",
            "CLS|2|false|None|CATCH_START 104",
            "CLS|2|false|None|CATCH_END",
            "CLS|0|false|None|LINE 105",
            "CLS|0|true|Some(106)|BEGIN_CMD 106",
            "CLS|0|false|None|BEGIN_CMD_SUB 107",
            "CLS|0|true|Some(108)|EXPR_MARK_BEGIN 108",
            "CLS|0|true|Some(109)|BEGIN_CMD_PUSH_CONST 109 110",
            "CLS|0|false|None|SUB_END_STORE_L_POP 111",
            "CLS|2|false|None|SUB_END_STORE_V_POP 112",
            "CLS|0|false|None|SUB_END_RETURN",
            "CLS|0|false|None|SWAP_TO_NEXT_MARK",
            "CLS|0|true|Some(113)|NEXT_MARK_BEGIN_CMD 113",
            "CLS|0|true|Some(114)|BEGIN_CMD_INCR_L_POP 114 115 -116",
            "CLS|2|true|Some(117)|BEGIN_CMD_INCR_V_POP 117 118 -119",
            "CLS|0|true|Some(120)|FOR_NEXT_INCR_L 120 121 -122 -> 123",
            "CLS|0|true|Some(124)|FOR_NEXT_INCR_V 124 125 -126 -> 127",
            "CLS|2|false|None|FOREACH_NEXT_CLOSE 128 -> 129",
            "CLS|0|false|None|SET_SS_ADD 130 131 132 133 -> 134",
            "CLS|2|false|None|SET_VV_ADD 135 136 137 138 -> 139",
            "CLS|0|false|None|PUSH_CONST_SUB 140",
            "CLS|0|true|Some(141)|SUB_MARK_BEGIN 141",
            "CLS|0|true|Some(142)|EXPR_MARK_BEGIN_PUSH 142 143",
            "CLS|0|false|None|SUB_SI 144 -145",
            "CLS|0|false|None|SUB_SS 146 147",
            "CLS|2|false|None|SUB_END_DYNCALL 148",
            "CLS|2|false|None|SUB_END_CALL 149 150",
            "CLS|0|false|None|SUB_END_ADD",
            "CLS|2|false|None|INCR_V_STACK 151",
            "CLS|2|false|None|SUB_END_INCR_V_STACK 152",
            "CLS|0|false|None|INCR_L_STACK 153",
            "CLS|0|false|None|SUB_END_INCR_L_STACK 154",
            "CLS|0|false|None|BODY_MARK",
            "CLS|0|false|None|NEXT_MARK",
            "CLS|0|false|None|SUB_MARK",
            "CLS|0|false|None|SUB_END",
            "CLS|0|false|None|EXPR_MARK",
            "CLS|0|false|None|NOP",
        ];
        let census = census();
        assert_eq!(census.len(), golden.len());
        for (op, want) in census.iter().zip(golden) {
            let site = begin_cmd_site(op);
            let got = format!(
                "CLS|{}|{}|{:?}|{}",
                top_op_class(op),
                site.is_some(),
                site,
                op
            );
            assert_eq!(got, *want, "classification drifted for {}", op);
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
