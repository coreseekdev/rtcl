//! Coroutines — `coroutine`/`yield`/`yieldto` (tclsh 8.6 semantics).
//!
//! Architecture note: rtcl's bytecode executor recurses per unit (one
//! Rust frame per `exec_bytecode`), so a suspension cannot freeze the
//! Rust continuation.  Instead each bytecode level that unwinds on
//! [`Error::Suspend`] freezes its executor state (`pc` mid-loop, operand
//! stack, loop/foreach frames) into [`Interp::coro_chain`]; the frames
//! above the coroutine base move into the record; the proc epilogues are
//! skipped entirely.  Resuming replays the chain from the innermost
//! level outward — each level's loop re-enters with its frozen state,
//! the resume argument becomes the suspended `yield`'s return value, and
//! a level that finishes feeds its result to the level below, exactly
//! mirroring the return path that unwound it.
//!
//! Known divergence (documented in DIVERGENCES.md): a `yield` inside a
//! nested `eval`'d AST script (an `EvalScript` fallback or the tree-walk
//! path) cannot freeze the AST continuation — it surfaces as the runtime
//! error below instead of suspending.  Bytecode-level yields (proc
//! bodies, loop bodies, `if` arms) suspend at any depth.

use crate::error::{Error, ErrorCode, Result};
use crate::interp::{Interp, InvalidationReason};
use crate::value::Value;

/// What the suspended `yield`/`yieldto` handed across the boundary.
pub(crate) enum Pending {
    /// `yield ?value?` — the resume command's result.
    Yield(Value),
    /// `yieldto command ?arg ...?` — on suspend, `command` runs in the
    /// OUTER context; its result is the resume command's result, and the
    /// next resume argument becomes `yieldto`'s return inside the body.
    YieldTo(Vec<Value>),
}

/// The resume command's accepted arity while the coroutine sits in THIS
/// suspension (tclsh's COROUTINE_ARGUMENTS_SINGLE_OPTIONAL vs
/// COROUTINE_ARGUMENTS_ARBITRARY): a plain `yield` takes ONE OPTIONAL
/// argument (`wrong # args` past two words — coroutine-6.3); a `yieldto`
/// takes any count (they become the yieldto's return list — 7.2).
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum ResumeArity {
    SingleOptional,
    Arbitrary,
}

/// A DISPATCHED Rust loop command's in-flight iteration state, frozen
/// alongside the innermost bytecode level on a suspension from inside
/// its condition/body.  The resume replay re-enters the loop command's
/// dispatch op (the frozen pc points AT it) and the command continues
/// from the recorded position instead of restarting — the loop command
/// below the frozen bytecode state keeps its Rust-side iteration state
/// (tclsh's NRE replay keeps the whole C continuation; rtcl's freeze
/// per bytecode level needs this explicit counterpart).
pub(crate) struct RustLoopResume {
    /// Where inside the loop command the suspension happened, and what
    /// the command does with the replay's feed (the innermost level's
    /// completion result).
    pub kind: RustLoopKind,
    /// The loop command's own invocation words (re-entry re-parses from
    /// them — Values are Rc-cloned, no re-expansion).
    pub args: Vec<Value>,
    /// The innermost level's completion result, routed here (NOT onto
    /// the operand stack — the re-run dispatch consumes its own args):
    /// the resumed cond/body unit's value.
    pub feed: Value,
}

/// Resume positions per loop command.
#[allow(dead_code)]
pub(crate) enum RustLoopKind {
    /// `while`: the condition's eval suspended mid-command — the feed is
    /// the condition's value.
    WhileCondPending,
    /// `while`: the body's eval suspended mid-command — the feed (body
    /// result) is discarded; continue at the condition.
    WhileBodyPending,
    /// `for` — condition pending (feed = condition value).
    ForCondPending,
    /// `for` — body pending (feed discarded; continue at the next script).
    ForBodyPending,
    /// `for` — next script pending (feed discarded; continue at condition).
    ForNextPending,
    /// `foreach` dispatched: the var-binding of iteration `idx` suspended
    /// — redo iteration `idx` from the var writes (feed discarded).
    ForeachVarBind { idx: usize },
    /// `foreach` dispatched: the body of iteration `idx` suspended — feed
    /// (body result) discarded; continue at `idx + 1`.
    ForeachBodyDone { idx: usize },
    /// `lmap` (lexical or dispatched — identical shape here): the body of
    /// iteration `idx` suspended; on resume the feed is COLLECTED, then
    /// continue at `idx + 1`.
    LmapBodyDone { idx: usize, collected: Vec<Value> },
    /// `lmap` var-bind of iteration `idx` suspended — redo the bindings.
    LmapVarBind { idx: usize, collected: Vec<Value> },
    /// `package require` suspended inside the ifneeded script (Tcl's
    /// Tcl_PkgRequireEx NRE continuation): on replay the ifneeded script's
    /// completion result feeds select_package_final.
    PkgRequire {
        name: String,
        version_to_provide: String,
        reqs: Vec<String>,
        script: String,
    },
    /// `package require` suspended inside the package unknown handler:
    /// on replay the handler's completion result feeds the unknown-step
    /// completion path.
    PkgUnknown { name: String, reqs: Vec<String> },
    /// `subst` suspended inside a bracketed command substitution: on
    /// replay the bracket segment's result feeds the saved template scan
    /// state.
    Subst(Box<super::misc::SubstResume>),
}

/// Arm the in-flight loop resume (called by the loop command right
/// before propagating a Suspend that escaped its condition/body).
pub(crate) fn arm_rust_loop_resume(interp: &mut Interp, kind: RustLoopKind, args: &[Value]) {
    interp.coro.rust_resume = Some(RustLoopResume {
        kind,
        args: args.to_vec(),
        feed: Value::empty(),
    });
}

/// Take an in-flight loop resume that MATCHES this invocation shape
/// (kind + same arg words).  A stale entry from a dead loop is dropped
/// here — the signal can never leak across unrelated dispatches.
pub(crate) fn take_rust_loop_resume(
    interp: &mut Interp,
    is_kind: impl Fn(&RustLoopKind) -> bool,
    args: &[Value],
) -> Option<RustLoopResume> {
    match interp.coro.rust_resume.take() {
        Some(rr) if is_kind(&rr.kind) && rr.args.len() == args.len() => Some(rr),
        _ => None,
    }
}

/// Context of the coroutine currently running on the interpreter.
pub(crate) struct CoroCtx {
    #[allow(dead_code)]
    pub name: String,
    /// `interp.frames.len()` when the coroutine's (or the resume's) body
    /// started — frames above belong to the coroutine and move into the
    /// record on suspension.
    #[allow(dead_code)]
    pub frames_base: usize,
    /// `interp.cmd_frames.len()` at the same boundary — the coroutine's
    /// CmdFrames live above this line (oo-22.3-6/X15 冻结面).
    pub cmd_base: usize,
    /// resumer 语境的 current_namespace（边界入口捕获——ns eval 体不推
    /// CallFrame，帧下方的 ns 不可靠；挂起/终态边界按此复位）。
    pub resumer_ns: perf_guard::SymId,
    /// `interp.limits.call_depth` at the same boundary — the suspension moves
    /// the outstanding chain's depth units off the stack into the
    /// record (memory audit 2026-11-20: a suspended-forever coroutine
    /// used to leak its whole call_depth contribution, exhausting the
    /// recursion budget after ~1000 create/suspend cycles).
    #[allow(dead_code)]
    pub depth_base: usize,
    pub pending: Option<Pending>,
}

/// One entry on a suspended coroutine's continuation stack: either a
/// frozen bytecode executor level, or a queued TIP383 coroinject command
/// spliced onto the stack (its result becomes the next entry's resume
/// feed; it may itself yield and freeze new levels above the remaining
/// stack).
pub(crate) enum LevelEntry {
    Code(
        Rc<rtcl_parser::ByteCode>,
        crate::interp::vm_exec::SuspendedState,
    ),
    Inject {
        cmd_vals: Vec<Value>,
        suspend_cmd: String,
    },
}

/// One suspended coroutine.
pub(crate) struct Coroutine {
    /// Frames above the entry base, moved out at suspension and pushed
    /// back on resume (empty while running).
    // perf-lint:expect(PERF004, reason = "coroutine suspend/resume moves frame lists by 8B pointer — deliberate Box (clippy vec_box whitelisted)")
    pub frames: Vec<Box<crate::interp::CallFrame>>,
    /// Frozen continuation entries, innermost LAST (resume pops the
    /// tail).
    pub levels: Vec<LevelEntry>,
    /// Call-depth units the record's frame chain still owns: the stack
    /// was restored at suspension, so these units live HERE, not on
    /// [`Interp::call_depth`].  Resume moves them back onto the stack;
    /// destroy releases them if the chain is still on-stack (resume
    /// replay pops frames without the call_proc epilogue's depth
    /// decrement — the subtraction happens once, at destroy).
    pub depth: usize,
    /// Whether the frame chain currently sits on `interp.frames` (resume
    /// replay in flight) versus frozen in the record (suspended).
    pub on_stack: bool,
    /// TIP383 coroinject 队列（栈语义：后注入先执行）；每项 =
    /// [cmd, ?arg...?]（resume 时追加 <suspendCmd, resumptionValue>
    /// 两尾参后于协程语境执行，结果作为该次 yield 的返回）。
    pub injections: Vec<Vec<Value>>,
    /// 挂起时的暂停命令名（"yield"/"yieldto"）——注入命令的两个
    /// 追加尾参之一。
    pub suspend_cmd: String,
    /// 协程帧链的 OO 活跃方法语境（ActiveMethod，frame_depth 已平移到
    /// 记录坐标；空 = 不在方法内挂起）。oo-22.3-6（Bug 87271f7cd6）
    /// 机制映射：tclOOMethod.c 的 procPtr->cmdPtr（ExtraFrameInfo）随
    /// 协程帧走——resume 回放时 `my`/`next` 私有语境与 info frame 的
    /// method/class 键照常可见。
    pub oo_active: Vec<crate::interp::object_system::ObjectActiveMethod>,
    /// 协程帧链的 CmdFrame（tip280，底→顶序）。挂起展开经各边界弹出时
    /// 由 coro_suspend_park 改道收集——tclsh 的 CmdFrame 随 ExecEnv 冻结
    /// 同构：resume 回放压回 cmd_frames，info frame 的 type/file/line 面
    /// （含 oo-22.3-6 协程帧的 source 锚）照常可见。
    pub cmd_frames_frozen: Vec<crate::interp::tip280::CmdFrame>,
    /// 创建语境的 current_namespace（cmd_coroutine 入场捕获）——无帧
    /// 回放（frameless 单元挂起）的 resume ns 恢复源。
    pub body_ns: perf_guard::SymId,
    /// 本次挂起的 resume 命令元数（yield = 单可选参 / yieldto = 任意个
    /// ——coroutine-6.3 的 wrong # args 形随挂命令而定）。
    pub resume_arity: ResumeArity,
}

use crate::interp::error_code as ec;
use std::rc::Rc;

/// `coroutine name cmd ?arg ...?` — create the coroutine, register the
/// resume command `name` (deleted on completion), then run the first
/// invocation: its result is the first yield value, or the body's return
/// when the body completes without suspending (the command is deleted in
/// that case, tclsh coro-2.7).
pub fn cmd_coroutine(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 3 {
        return Err(Error::wrong_args_with_usage(
            "coroutine",
            3,
            args.len(),
            "name cmd ?arg ...?",
        ));
    }
    let raw_name = args[1].as_str();
    let name = super::namespace::qualify(
        &interp.syms.borrow().get(interp.current_namespace),
        raw_name,
    );
    // tclsh allows re-creating a live coroutine of the same name: the
    // new one replaces the old (its resume command is overwritten too).
    interp.coro.coroutines.insert(
        name.clone(),
        Coroutine {
            frames: Vec::new(),
            levels: Vec::new(),
            depth: 0,
            on_stack: false,
            injections: Vec::new(),
            suspend_cmd: String::new(),
            oo_active: Vec::new(),
            cmd_frames_frozen: Vec::new(),
            body_ns: interp.current_namespace,
            resume_arity: ResumeArity::SingleOptional,
        },
    );
    // Register the resume command (visible, like any user command). Keep
    // leading `::` for non-global namespace paths (matching `cmd_proc`).
    let resume_name = if name.starts_with("::") && name[2..].contains("::") {
        name.clone()
    } else {
        name.trim_start_matches("::").to_string()
    };
    if interp
        .cmd
        .builtin_insert(resume_name.clone(), cmd_coro_resume)
        .is_none()
    {
        interp.note_new_command(&resume_name);
    }
    interp.invalidate(InvalidationReason::TableMutated);
    // The resume command is a real command under that name: a coroutine
    // called `set` shadows the builtin exactly like `proc set` does, so
    // bodies compiled with an inlined `set` must stop trusting the fold
    // (`coroutine set apply {{} {yield 99}}` then `proc p {} {set x 1}`
    // still ran the builtin inline where tclsh reports the wrong # args).
    interp.invalidate(InvalidationReason::Tier1LeafRenamed { key: &resume_name });

    let mut invocation: Vec<Value> = vec![args[2].clone()];
    invocation.extend(args[3..].iter().cloned());
    // 入场单元的 source = **本命令原文**（cur_cmd_text 站点跨度）——
    // info frame 0 的 cmd 键 = 外层 coroutine 命令全文（coroutine-3.7
    // 钉形：`coroutine X coroutine Y info frame 0`）。
    let entry_text = interp.cur_cmd_text.slice(&interp.cur_source).to_string();
    let saved_ctx = interp.coro.coro_ctx.take();
    let entry_res = run_coro_entry(interp, &name, invocation, entry_text);
    interp.coro.coro_ctx = saved_ctx;
    match entry_res {
        Ok(v) => Ok(v),
        Err(e) => {
            // Body errored (or a failed dispatch): the coroutine is gone
            // — tclsh deletes it (coro-4.1: the command name vanishes).
            destroy_record(interp, &name);
            Err(e)
        }
    }
}

/// The resumer's execution state popped for the duration of a coroutine
/// run (tclsh's "coro floor": the coroutine's frames are the WHOLE
/// visible varFrame stack — `uplevel #0` shape).  `info level`, name-key
/// variable resolution and `upvar 1` inside the coroutine see only the
/// coroutine's own chain; the resumer's frames/ns-eval scopes/depth
/// units come back at every exit (coroutine-3.1/4.6/4.7/7.12).
pub(crate) struct CoroFloor {
    frames: Vec<Box<crate::interp::CallFrame>>,
    ns_stack: Vec<String>,
    ns_frame_ids: Vec<u64>,
    ns_level0: Vec<String>,
    depth: usize,
    /// Resumer's active OO method contexts — hidden while the coroutine
    /// runs (they belong to the outer frame chain) and restored on exit.
    oo_active: Vec<crate::interp::object_system::ObjectActiveMethod>,
    /// Resumer's physical proc-frame identity.
    phys: (u64, Option<Rc<str>>, Option<Rc<str>>),
}

fn coro_floor_take(interp: &mut Interp) -> CoroFloor {
    CoroFloor {
        frames: std::mem::take(&mut interp.frames),
        ns_stack: std::mem::take(&mut interp.ns.ns_stack),
        ns_frame_ids: std::mem::take(&mut interp.ns.ns_frame_ids),
        ns_level0: std::mem::take(&mut interp.ns.ns_level0),
        depth: std::mem::take(&mut interp.limits.call_depth),
        oo_active: crate::interp::object_system::take_active_methods(interp),
        phys: std::mem::replace(&mut interp.phys_call_frame, (0, None, None)),
    }
}

fn coro_floor_restore(interp: &mut Interp, floor: CoroFloor) {
    interp.frames = floor.frames;
    interp.ns.ns_stack = floor.ns_stack;
    interp.ns.ns_frame_ids = floor.ns_frame_ids;
    interp.ns.ns_level0 = floor.ns_level0;
    interp.limits.call_depth = floor.depth;
    crate::interp::object_system::restore_active_methods(interp, floor.oo_active);
    interp.phys_call_frame = floor.phys;
}

/// Build the coroutine's ENTRY unit: `[BeginCmd(0), DynCall { argc }]` —
/// the invocation values ride the operand stack (seeded verbatim, value
/// identity preserved), the unit freezes on a mid-command suspend
/// (coroutine-1.5/1.6: the entry command IS a `yield`; 7.7 invokehidden).
/// Source = the `coroutine` command's original text (info frame 0's
/// `cmd` key = the outer command verbatim — coroutine-3.7).
fn build_entry_unit(
    interp: &Interp,
    invocation: &[Value],
    text: &str,
) -> Rc<rtcl_parser::ByteCode> {
    use rtcl_ir::bytecode::{ByteCode, CmdSite};
    let mut code = ByteCode::new();
    code.source = Rc::from(text);
    code.sites.push(CmdSite {
        text: rtcl_parser::SrcSpan {
            start: 0,
            end: text.len() as u32,
        },
        line: 1,
        line_rel: 1,
        line_delta: 0,
        word_srcs: Rc::from(Vec::new()),
        count_cmd: true,
    });
    code.emit(rtcl_ir::OpCode::BeginCmd(0), 1);
    code.emit(
        rtcl_ir::OpCode::DynCall {
            argc: invocation.len() as u32,
        },
        1,
    );
    code.epoch = interp.tier1_epoch;
    Rc::new(code)
}

/// Run the coroutine's FIRST invocation (`coroutine`'s body start): the
/// invocation dispatches INSIDE a compiled unit (a mid-command suspend
/// freezes it — the entry command may itself be a `yield`), on the coro
/// floor.
fn run_coro_entry(
    interp: &mut Interp,
    name: &str,
    invocation: Vec<Value>,
    entry_text: String,
) -> Result<Value> {
    let floor = coro_floor_take(interp);
    interp.coro.coro_ctx = Some(CoroCtx {
        name: name.to_string(),
        frames_base: 0,
        cmd_base: interp.cmd_frames.len(),
        resumer_ns: interp.current_namespace,
        depth_base: 0,
        pending: None,
    });
    let code = build_entry_unit(interp, &invocation, &entry_text);
    let r = crate::interp::vm_exec::exec_bytecode_seeded(interp, &code, &invocation);
    collect_suspend(interp, name, r, floor)
}

/// 挂起/终态边界语境复位（oo-22.3-6 + X15 语境律）：摘出 `frames_base`
/// 之上的 OO 活跃方法语境（随帧链冻结，返回待存记录的条目）并把
/// `current_namespace` 复位为 `resumer_ns`（边界入口捕获——ns eval 体
/// 不推 CallFrame，帧下方栈顶帧的 ns 不可靠）。tclsh：协程帧的 ns
/// 语境随帧走，resumer 语境不动。
fn boundary_ctx(
    interp: &mut Interp,
    frames_base: usize,
    resumer_ns: perf_guard::SymId,
) -> Vec<crate::interp::object_system::ObjectActiveMethod> {
    let moved = crate::interp::object_system::ctx_suspend(interp, frames_base);
    interp.current_namespace = resumer_ns;
    moved
}

/// `cmd_base` 之上的 CmdFrame 弹出（协程终态——回放压回的帧随帧链
/// 终止离栈；oo-22.3-6/X15）。返回被弹出的帧（coroprobe 原样归还记录）。
fn drain_cmd_above(interp: &mut Interp, cmd_base: usize) -> Vec<crate::interp::tip280::CmdFrame> {
    let above = interp.cmd_frames.len().saturating_sub(cmd_base);
    interp
        .cmd_frames
        .drain(interp.cmd_frames.len() - above..)
        .collect()
}

/// Common suspend/completion/error collector for the entry run:
/// converts [`Error::Suspend`] into the resumer's result and finalizes
/// the record on completion or error.  `floor` (the resumer's popped
/// state) comes back at every exit — before the pending yieldto
/// dispatch, which runs in the resumer's context.
fn collect_suspend(
    interp: &mut Interp,
    name: &str,
    r: Result<Value>,
    floor: CoroFloor,
) -> Result<Value> {
    let ctx = interp.coro.coro_ctx.take();
    match r {
        Err(e) if e.is_suspend() => {
            let ctx = ctx.expect("suspend without context");
            let chain = std::mem::take(&mut interp.coro.coro_chain);
            let pending = ctx.pending;
            // 挂起展开结束：停放栈（内顶先弹）反转 + cmd_base 之上的
            // 残余帧（首挂起 = 空——全部在展开途中弹出停放）= 协程帧链
            // 的完整 CmdFrame 集（底→顶序），随记录冻结（oo-22.3-6/X15
            // ——tclsh 的 CmdFrame 随 ExecEnv 冻结同构）。
            let parked = interp.coro.coro_suspend_park.take();
            let above = interp.cmd_frames.len().saturating_sub(ctx.cmd_base);
            let mut frozen_cf = interp
                .cmd_frames
                .drain(interp.cmd_frames.len() - above..)
                .collect::<Vec<_>>();
            if let Some(mut p) = parked {
                p.reverse();
                frozen_cf.extend(p);
            }
            // OO 活跃方法语境随帧链冻结（oo-22.3-6）；ns 语境复位
            // （boundary_ctx 在帧离栈前读下方栈顶帧——floor 坐标：
            // frames_base = 0）。
            let oo_moved = boundary_ctx(interp, 0, ctx.resumer_ns);
            if chain.is_empty() {
                // No bytecode level froze (a yield with no bytecode
                // boundary in flight): the continuation is unrecoverable.
                let dead = std::mem::take(&mut interp.frames);
                interp.limits.call_depth = 0;
                coro_floor_restore(interp, floor);
                destroy_coro_frames(interp, dead);
                destroy_record(interp, name);
                return Err(Error::runtime(
                    "yield cannot suspend across an eval boundary",
                    ErrorCode::Generic,
                ));
            }
            // The coroutine's own frames move into the record (the floor
            // coordinate makes that everything on the stack), then the
            // resumer's state comes back for the pending dispatch.
            let mut coro_frames = std::mem::take(&mut interp.frames);
            // mem_epoch park 守卫（census 提升规则——floor 坐标下全栈 = 协程帧链）：
            // 帧链 slots/level0 判别提升。
            for f in coro_frames.iter_mut() {
                for v in f.slots.iter_mut() {
                    v.promote_if_region();
                }
                for v in f.level0.as_mut_slice() {
                    v.promote_if_region();
                }
            }
            let coro_depth = std::mem::take(&mut interp.limits.call_depth);
            coro_floor_restore(interp, floor);
            let Some(record) = interp.coro.coroutines.get_mut(name) else {
                // Coroutine deleted itself (e.g. `rename foo {}`) before
                // yielding (`coroutine-2.6`): discard its frames/continuation,
                // restore call depth, and return the yielded value.
                return match pending {
                    Some(Pending::Yield(v)) => Ok(v),
                    Some(Pending::YieldTo(vals)) => interp.dispatch_values(&vals),
                    None => Ok(Value::empty()),
                };
            };
            record.suspend_cmd = match &pending {
                Some(Pending::Yield(_)) => "yield".to_string(),
                Some(Pending::YieldTo(_)) => "yieldto".to_string(),
                None => String::new(),
            };
            record.resume_arity = match &pending {
                Some(Pending::Yield(_)) | None => ResumeArity::SingleOptional,
                Some(Pending::YieldTo(_)) => ResumeArity::Arbitrary,
            };
            // The chain unwound innermost-first; store outermost-first so
            // resume pops the INNERMOST from the tail.
            let mut chain = chain;
            chain.reverse();
            // mem_epoch park 守卫（census R5/§4.1 族 5——冷路径批量提升）：
            // 帧链 + 冻结执行状态移出 interp.frames 寿命不定——slots/
            // level0/冻结栈四面判别提升（vt 值已由写守卫族提升；Pending
            // 的 Value 经外层漏斗 settle 提升）。
            for (_, s) in chain.iter_mut() {
                s.promote_region_values();
            }
            record.levels = chain
                .into_iter()
                .map(|(c, s)| LevelEntry::Code(c, s))
                .collect();
            record.oo_active = oo_moved;
            record.cmd_frames_frozen = frozen_cf;
            record.frames = coro_frames;
            // 深度位随帧走（内存审计 2026-11-20）：挂起链的 call_depth
            // 单元移交 record（floor 坐标：栈上的深度单元全部属于协程
            // 帧链），floor 恢复已把 resumer 的深度位放回。
            record.depth = coro_depth;
            record.on_stack = false;
            match pending {
                Some(Pending::Yield(v)) => Ok(v),
                Some(Pending::YieldTo(vals)) => {
                    // tclsh: the yieldto command runs in the OUTER
                    // context right now; its result is what the
                    // invoking/resuming command returns.
                    interp.dispatch_values(&vals)
                }
                None => Ok(Value::empty()),
            }
        }
        Ok(v) => {
            // Body completed: the coroutine is done, its command deleted
            // (tclsh coro-2.7).
            interp.coro.coro_suspend_park = None;
            let dead = std::mem::take(&mut interp.frames);
            interp.limits.call_depth = 0;
            if let Some(ctx) = ctx {
                drain_cmd_above(interp, ctx.cmd_base);
                let _ = boundary_ctx(interp, 0, ctx.resumer_ns);
            }
            coro_floor_restore(interp, floor);
            destroy_coro_frames(interp, dead);
            destroy_record(interp, name);
            Ok(v)
        }
        Err(e) => {
            interp.coro.coro_suspend_park = None;
            let dead = std::mem::take(&mut interp.frames);
            interp.limits.call_depth = 0;
            if let Some(ctx) = ctx {
                drain_cmd_above(interp, ctx.cmd_base);
                let _ = boundary_ctx(interp, 0, ctx.resumer_ns);
            }
            // Floor first, then destroy: the resume command's deletion
            // logs with the resumer's stack back in place.
            coro_floor_restore(interp, floor);
            destroy_coro_frames(interp, dead);
            destroy_record(interp, name);
            Err(e)
        }
    }
}

/// 协程帧链的析构（coroutine-4.1/4.2/4.3，tclsh `DeleteCoroutine` →
/// `RewindCoroutine` 让各帧经 `TclPopCallFrame` 展开）：每帧的 trace
/// 宿主局部变量快照 → 帧弃置（链接清理 + 状态复位 + 池归还）→ unset
/// trace 在帧离栈后补发（回调见 resumer 语境；trace 错误整吞不扰展开
/// ——call_proc 出口同律）。帧序 = 内顶先亡（链自内向外展开）。frames
/// 以 floor 坐标（0 基）持有——链接/table 身份即栈位。
fn destroy_coro_frames(interp: &mut Interp, frames: Vec<Box<crate::interp::CallFrame>>) {
    for (pos, mut f) in frames.into_iter().enumerate().rev() {
        // Trace 宿主快照（帧还在手时取走 TraceSet——fire 在弃置后）。
        let traced: Vec<(String, String, Box<crate::interp::vararena::TraceSet>, bool)> =
            if interp.debug.n_trace_hosts != 0 {
                let keys: Vec<Rc<str>> =
                    f.vt.order_entries()
                        .filter(|(_, v)| v.traces.is_some())
                        .map(|(k, _)| Rc::from(k))
                        .collect();
                let mut out = Vec::new();
                for k in keys {
                    // local 判据（call_proc 出口 stamp 律的**离栈形**）：
                    // 链接名（global/upvar）的 trace 宿主不是本帧条目
                    // ——by-name 补发；其余 = 本帧注册 → 快照补发。
                    let kid = interp.syms.borrow_mut().intern(k.as_ref());
                    let is_local = !f.link_keys.iter().any(|l| *l == Some(kid));
                    let stamp = format!("F{}:{}", pos, k);
                    if let Some(t) = f.vt.get_mut(k.as_ref()).and_then(|v| v.traces.take()) {
                        out.push((k.to_string(), stamp, t, is_local));
                    }
                }
                interp.debug.n_trace_hosts -= out.len();
                out
            } else {
                Vec::new()
            };
        // 链接清场 + 状态复位 + 池归还（call_proc 出口同款清单）。
        interp.drop_frame_global_links(pos);
        let popped_idx = pos;
        if !interp.array_defaults.is_empty() {
            let prefix = format!("F{}:", popped_idx);
            interp.array_defaults.retain(|k, _| !k.starts_with(&prefix));
        }
        f.reset_var_state();
        f.consts = None;
        f.upvars.clear();
        f.local_procs.clear();
        f.deferred_scripts.clear();
        f.slots.clear();
        f.slot_aliased.clear();
        f.has_aliased = false;
        f.link_keys.clear();
        f.slot_table = None;
        f.compiled = None;
        f.is_ns_frame = false;
        f.level0.clear();
        if f.tailcall.is_some() {
            f.tailcall = None;
        }
        if interp.frame_pool.len() < 32 {
            interp.frame_pool.push(f);
        }
        if !interp.array_searches.is_empty() || !interp.array_stamps.is_empty() {
            let dead_idx = pos as u32;
            let frame_host = |k: &crate::interp::vararena::VarRef| match &k.table {
                crate::interp::vararena::TableId::Frame(i) => *i == dead_idx,
                crate::interp::vararena::TableId::Array(h) => {
                    matches!(&h.table, crate::interp::vararena::TableId::Frame(i) if *i == dead_idx)
                }
                _ => false,
            };
            interp.array_searches.retain(|k, _| !frame_host(k));
            interp.array_stamps.retain(|k, _| !frame_host(k));
        }
        // unset trace 补发（帧已离栈；错误整吞）。
        if !traced.is_empty() {
            let saved_log = interp.error_state.save_log_state(false, true);
            for (name, stamp, set, is_local) in &traced {
                if *is_local {
                    let _ = interp.fire_trace_snapshot(stamp, name, None, "unset", Some(set), true);
                } else {
                    let _ = interp.fire_traces(name, None, "unset");
                }
            }
            interp.error_state.restore_log_state(saved_log);
        }
    }
}

/// Delete the coroutine record and its resume command.
pub(crate) fn destroy_record(interp: &mut Interp, name: &str) {
    if let Some(mut rec) = interp.coro.coroutines.remove(name) {
        // Resume replay pops frames without the call_proc epilogue's
        // depth decrement, so the outstanding units come back here —
        // exactly once, for a chain that was on-stack.  A suspended
        // (off-stack) record had its units restored at suspension.
        if rec.on_stack {
            interp.limits.call_depth = interp.limits.call_depth.saturating_sub(rec.depth);
        }
        // 挂起记录的帧链析构：trace 宿主局部变量的 unset trace 补发
        // （coroutine-4.3 的 `rename a {}`——帧随记录亡，trace 先补）。
        let frames = std::mem::take(&mut rec.frames);
        destroy_coro_frames(interp, frames);
    }
    let bare = name.trim_start_matches("::");
    let mut removed = false;
    if interp.cmd.builtin_remove(name).is_some() {
        interp.note_delete_command(name);
        removed = true;
    }
    if interp.cmd.builtin_remove(bare).is_some() {
        interp.note_delete_command(bare);
        removed = true;
    }
    if removed {
        interp.invalidate(InvalidationReason::TableMutated);
    }
}

/// The resume command installed under the coroutine's name.
pub fn cmd_coro_resume(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let word = args[0].as_str();
    let name = resolve_record(interp, word);
    let Some(name) = name else {
        return Err(Error::InvalidCommand {
            name: word.to_string(),
        });
    };
    // tclsh 的 resume 元数律（coroutine-6.3/7.2）：yield 挂起后单可选参
    // （两个以上词 = wrong # args）；yieldto 挂起后任意个——全部实参成
    // 为被挂 yield/yieldto 的返回值（按一个 LIST）。
    let arity = interp
        .coro
        .coroutines
        .get(&name)
        .map(|r| r.resume_arity)
        .unwrap_or(ResumeArity::SingleOptional);
    if arity == ResumeArity::SingleOptional && args.len() > 2 {
        return Err(Error::wrong_args_msg(format!(
            "wrong # args: should be \"{} ?arg?\"",
            word
        )));
    }
    // tclsh: the resume command accepts ?arg ...? — all extra arguments
    // become the suspended yield/yieldto's return as ONE LIST
    // (coroutine-7.2: `[a y z]` resumes the `yield $a` with {y z}).
    let resume_arg = match arity {
        // TclNRInterpCoroutine: ARBITRARY (suspended at yieldto) wraps all
        // trailing arguments as ONE list, even a single argument
        // (`yieldto target {a b}` resumes a yieldto with list `a b`).
        ResumeArity::Arbitrary => {
            if args.len() <= 1 {
                Value::empty()
            } else {
                Value::from_list(&args[1..])
            }
        }
        // SINGLE_OPTIONAL (yield): one optional argument verbatim.
        ResumeArity::SingleOptional => {
            if args.len() == 2 {
                args[1].clone()
            } else {
                Value::empty()
            }
        }
    };
    let record_frames = match interp.coro.coroutines.get_mut(&name) {
        Some(rec) if rec.levels.is_empty() => {
            // No frozen levels: either still running (cannot happen —
            // dispatch is re-entrant only via explicit resume) or a
            // record left behind; treat as gone.
            return Err(Error::InvalidCommand {
                name: word.to_string(),
            });
        }
        Some(_) => {}
        None => {
            return Err(Error::InvalidCommand {
                name: word.to_string(),
            })
        }
    };
    let _ = record_frames;
    let saved_ctx = interp.coro.coro_ctx.take();
    let r = resume_coro(interp, &name, resume_arg);
    interp.coro.coro_ctx = saved_ctx;
    r
}

fn resolve_record(interp: &Interp, word: &str) -> Option<String> {
    let mut cands = vec![
        word.to_string(),
        format!("::{}", word.trim_start_matches("::")),
    ];
    // 相对名按当前 ns 限定（tclsh：协程命令 = 注册在创建 ns 的命令，
    // 相对调用走 `namespace which` 同款限定解析——pns3 钉形：ns eval
    // 体内 `coroutine c ...` 后 `c` 恢复）。
    if !word.contains("::") {
        let q =
            super::namespace::qualify(&interp.syms.borrow().get(interp.current_namespace), word);
        cands.push(q);
    }
    for cand in cands {
        if interp.coro.coroutines.contains_key(&cand) {
            return Some(cand);
        }
    }
    None
}

/// Replay the frozen chain: run the innermost level with the resume
/// argument as the suspended `yield`'s return; a finishing level feeds
/// its result to the level below.
fn resume_coro(interp: &mut Interp, name: &str, resume_arg: Value) -> Result<Value> {
    let levels = interp
        .coro
        .coroutines
        .get(name)
        .map(|r| r.levels.len())
        .unwrap_or(0);
    if levels == 0 {
        return Err(Error::InvalidCommand {
            name: name.to_string(),
        });
    }
    // Coro floor (tclsh 同构)：回放期间 resumer 的帧/ns 作用域/深度位
    // 整体离栈——协程帧链 = 全部可见 varFrame 栈（coroutine-3.1 的
    // info level、7.12 的 coro floor 绝缘）。全部出口经
    // coro_floor_restore 归还。
    let floor = coro_floor_take(interp);
    // Push ALL frozen frames back; the base sits below the whole stack
    // (taken BEFORE the extend — frames above it belong to the coroutine).
    // 深度位随帧回栈（内存审计 2026-11-20）：挂起时移交 record 的单元
    // 重新上栈——adopted replay 的手工弹帧不带 epilogue 深度递减，单元
    // 由 destroy 在终态一次性归还。
    let (frames, depth) = {
        let rec = interp.coro.coroutines.get_mut(name).unwrap();
        (rec.frames.drain(..).collect::<Vec<_>>(), rec.depth)
    };
    let _depth_base = 0;
    interp.limits.call_depth = depth;
    let frames_base = 0;
    interp.frames.extend(frames);
    // D1 步骤 2：帧表身份随栈位刷新（resume 的栈位不必与挂起时同——
    // 池化/协程帧换深度复用同款语义）。
    for (i, f) in interp.frames.iter_mut().enumerate().skip(frames_base) {
        f.bind_var_table(i);
    }
    {
        let rec = interp.coro.coroutines.get_mut(name).unwrap();
        rec.on_stack = true;
    }
    // 语境回放（oo-22.3-6，Bug 87271f7cd6）：冻结的 OO 活跃方法语境回栈
    // （`my`/`next` 私有语境 + info frame 的 method/class 键——
    // tclOOMethod.c procPtr->cmdPtr 随帧走的对应物）；冻结的 CmdFrame
    // 压回（info frame 的 type/file/line 帧面照常可见——tclsh 的
    // CmdFrame 随 ExecEnv 冻结同构）。
    let resumer_ns = interp.current_namespace;
    let (oo_moved, frozen_cf, body_ns) = {
        let rec = interp.coro.coroutines.get_mut(name).unwrap();
        (
            std::mem::take(&mut rec.oo_active),
            std::mem::take(&mut rec.cmd_frames_frozen),
            rec.body_ns,
        )
    };
    crate::interp::object_system::ctx_resume(interp, frames_base, oo_moved);
    let cmd_base = interp.cmd_frames.len();
    for cf in frozen_cf {
        interp.cmd_frames.push(cf);
    }
    // 回放语境 ns：栈顶帧的 ns（proc 帧——call_proc 推进器维护的语境）；
    // 无帧回放（frameless 单元挂起）→ 创建语境 ns（body_ns）。
    interp.current_namespace = interp.frames.last().and_then(|f| f.ns).unwrap_or(body_ns);
    interp.coro.coro_ctx = Some(CoroCtx {
        name: name.to_string(),
        frames_base: 0,
        cmd_base,
        resumer_ns,
        depth_base: 0,
        pending: None,
    });
    // TIP383 coroinject：注入命令于恢复时在协程语境执行（栈序——后
    // 注入先执行），追加 <suspendCmd, 当前续值> 两尾参；前一支的
    // 结果即下一支的续值，末支结果为被挂起 yield 的返回。注入内可
    // 再 yield（coro_ctx 在席，挂起机制自然接管）。
    let mut feed = resume_arg;
    {
        let (inject_cmd, injected) = {
            let rec = interp.coro.coroutines.get_mut(name).unwrap();
            (
                rec.suspend_cmd.clone(),
                rec.injections.drain(..).collect::<Vec<_>>(),
            )
        };
        if !injected.is_empty() {
            let rec = interp.coro.coroutines.get_mut(name).unwrap();
            // Storage order = queue order; the tail is popped first, so
            // the last-injected command runs first (TIP383 stack).
            for cmd_vals in injected {
                rec.levels.push(LevelEntry::Inject {
                    cmd_vals,
                    suspend_cmd: inject_cmd.clone(),
                });
            }
        }
    }
    loop {
        // Adopt the innermost continuation entry.  Keep the physical
        // proc-frame identity in step with the top coroutine frame (the
        // call_proc epilogue that normally maintains it is not on the
        // Rust stack during replay).
        interp.phys_call_frame = match interp.frames.last() {
            Some(f) => (f.frame_id, f.phys_proc.clone(), f.phys_lambda.clone()),
            None => (0, None, None),
        };
        let level = interp
            .coro
            .coroutines
            .get_mut(name)
            .and_then(|r| r.levels.pop());
        let Some(entry) = level else {
            // Nothing frozen left but the body never signalled
            // completion — impossible (the innermost run either
            // suspends, errors, or completes).  Treat as done-empty.
            // 回栈帧随终态丢弃（防残留帧钉住作用域/深度）。
            let ctx_ref = interp.coro.coro_ctx.as_ref();
            let (cb, rns) = ctx_ref
                .map(|c| (Some(c.cmd_base), c.resumer_ns))
                .unwrap_or((None, interp.ns_root));
            if let Some(cb) = cb {
                drain_cmd_above(interp, cb);
            }
            let _ = boundary_ctx(interp, 0, rns);
            let dead = std::mem::take(&mut interp.frames);
            interp.limits.call_depth = 0;
            interp.coro.coro_ctx = None;
            coro_floor_restore(interp, floor);
            if let Some(rec) = interp.coro.coroutines.get_mut(name) {
                rec.on_stack = false;
            }
            destroy_coro_frames(interp, dead);
            destroy_record(interp, name);
            return Ok(Value::empty());
        };
        let (code, mut state) = match entry {
            LevelEntry::Inject {
                mut cmd_vals,
                suspend_cmd,
            } => {
                cmd_vals.push(Value::from_str(&suspend_cmd));
                cmd_vals.push(feed.clone());
                match interp.dispatch_values(&cmd_vals) {
                    Ok(v) => {
                        feed = v;
                        continue;
                    }
                    Err(e) if e.is_suspend() => {
                        return finish_resuspend(interp, name, floor, true);
                    }
                    Err(e) => {
                        return finish_coro_error(interp, name, floor, e);
                    }
                }
            }
            LevelEntry::Code(code, state) => (code, state),
        };
        // The resume argument is the suspended command's return value —
        // except at a dispatched-Rust-loop level: there the feed is the
        // innermost level's completion value the loop command consumes
        // on re-entry (the dispatch op re-runs and drains its own args).
        let own = state.owns_frame();
        let rr = state.is_rust_resume();
        if rr {
            state.set_resume_feed(feed);
        } else {
            state.stack_push(feed);
        }
        let r = crate::interp::vm_exec::exec_bytecode_adopt(interp, &code, state);
        // Adopted replays have no proc machinery above them: decode the
        // proc-boundary Return completions via `decode_proc_return` so
        // `-code 100` (`coroutine-2.4`), `-code error`, `-code -5`, and
        // `-level N` preserve their exact completion codes.
        let r = match r {
            Err(e) if e.is_return() => interp.decode_proc_return(e),
            other => other,
        };
        match r {
            Err(e) if e.is_suspend() => {
                return finish_resuspend(interp, name, floor, false);
            }
            Err(e) if e.is_tail_call() => {
                // A tailcall executed in a replayed level: the normal
                // proc epilogue that consumes tailcall completions is not
                // on the stack during replay, so emulate its tailcall
                // splice here (pop the owning frame, dispatch the target
                // in this coroutine context, feed its result onward).
                let tc_args = match interp.frames.last_mut().and_then(|f| f.tailcall.take()) {
                    Some(a) => a,
                    None => e.into_tail_call_args().unwrap_or_default(),
                };
                if own {
                    if let Some(f) = interp.frames.pop() {
                        destroy_coro_frames(interp, vec![f]);
                    }
                }
                interp.phys_call_frame = match interp.frames.last() {
                    Some(f) => (f.frame_id, f.phys_proc.clone(), f.phys_lambda.clone()),
                    None => (0, None, None),
                };
                if tc_args.is_empty() {
                    feed = Value::empty();
                } else {
                    match interp.dispatch_values(&tc_args) {
                        Ok(v) => feed = v,
                        Err(e2) if e2.is_suspend() => {
                            return finish_resuspend(interp, name, floor, true);
                        }
                        Err(e2) => return finish_coro_error(interp, name, floor, e2),
                    }
                }
                if interp
                    .coro
                    .coroutines
                    .get(name)
                    .map(|r| r.levels.is_empty())
                    .unwrap_or(true)
                {
                    return finish_coro_done(interp, name, floor, cmd_base, resumer_ns, feed);
                }
            }
            Ok(v) => {
                // This level finished: its result is the pending call's
                // return for the level below.  Frameless levels (eval /
                // while-cond / dispatched loop-body units) share the
                // caller's frame — popping per finished level dropped the
                // level below's frame mid-continuation
                // (coroutine-1.8/1.9): pop only when this level owns one
                // (proc/lambda/method body via call_proc).
                if own {
                    // 本帧亡：trace 宿主局部变量的 unset trace 补发
                    // （coroutine-4.1——协程帧没有 epilogue，帧的
                    // TclPopCallFrame 律由这里承担）。
                    if let Some(f) = interp.frames.pop() {
                        destroy_coro_frames(interp, vec![f]);
                    }
                    interp.finish_deferred_ns_deletes();
                }
                if interp
                    .coro
                    .coroutines
                    .get(name)
                    .map(|r| r.levels.is_empty())
                    .unwrap_or(true)
                {
                    // 终态：回放的 CmdFrame 弹出（协程帧链已终）、OO 活跃
                    // 方法语境摘出丢弃，ns 语境复位（oo-22.3-6——resumer
                    // 在自己的语境里继续）。
                    drain_cmd_above(interp, cmd_base);
                    let _ = boundary_ctx(interp, 0, resumer_ns);
                    let dead = std::mem::take(&mut interp.frames);
                    interp.limits.call_depth = 0;
                    interp.coro.coro_ctx = None;
                    coro_floor_restore(interp, floor);
                    // floor 归还把深度计数覆写为 resumer 基线（协程
                    // 单元随 own-pop/覆写离账）——on_stack 在席标记随
                    // 之清零：destroy_record 的单元返还只属于「链在栈
                    // 上、无 floor 覆写」的 destruction，不清位会二次
                    // 递减（debug 构建下 call_depth 下溢——unit 测试
                    // probe_dual_facet_keys 钉形）。
                    if let Some(rec) = interp.coro.coroutines.get_mut(name) {
                        rec.on_stack = false;
                    }
                    destroy_coro_frames(interp, dead);
                    destroy_record(interp, name);
                    return Ok(v);
                }
                feed = v;
            }
            Err(e) => {
                return finish_coro_error(interp, name, floor, e);
            }
        }
    }
}

/// Finalize a coroutine whose body completed normally with result `v`.
fn finish_coro_done(
    interp: &mut Interp,
    name: &str,
    floor: CoroFloor,
    cmd_base: usize,
    resumer_ns: perf_guard::SymId,
    v: Value,
) -> Result<Value> {
    drain_cmd_above(interp, cmd_base);
    let _ = boundary_ctx(interp, 0, resumer_ns);
    let dead = std::mem::take(&mut interp.frames);
    interp.limits.call_depth = 0;
    interp.coro.coro_ctx = None;
    coro_floor_restore(interp, floor);
    if let Some(rec) = interp.coro.coroutines.get_mut(name) {
        rec.on_stack = false;
    }
    destroy_coro_frames(interp, dead);
    destroy_record(interp, name);
    Ok(v)
}

/// Re-suspend a running coroutine (its frozen levels have just unwound
/// into `coro_chain`; for an injected command the chain may be empty —
/// the queued continuation entries below provide the resume handling).
fn finish_resuspend(
    interp: &mut Interp,
    name: &str,
    floor: CoroFloor,
    allow_empty_chain: bool,
) -> Result<Value> {
    let ctx = interp.coro.coro_ctx.take();
    let ctx = ctx.expect("suspend without context");
    let chain = std::mem::take(&mut interp.coro.coro_chain);
    let pending = ctx.pending;
    let oo_moved = boundary_ctx(interp, 0, ctx.resumer_ns);
    let parked = interp.coro.coro_suspend_park.take();
    let above = interp.cmd_frames.len().saturating_sub(ctx.cmd_base);
    let mut frozen_cf = interp
        .cmd_frames
        .drain(interp.cmd_frames.len() - above..)
        .collect::<Vec<_>>();
    if let Some(mut p) = parked {
        p.reverse();
        frozen_cf.extend(p);
    }
    if chain.is_empty() && !allow_empty_chain {
        let dead = std::mem::take(&mut interp.frames);
        interp.limits.call_depth = 0;
        interp.coro.coro_ctx = None;
        coro_floor_restore(interp, floor);
        destroy_coro_frames(interp, dead);
        destroy_record(interp, name);
        return Err(Error::runtime(
            "yield cannot suspend across an eval boundary",
            ErrorCode::Generic,
        ));
    }
    let coro_frames = std::mem::take(&mut interp.frames);
    let coro_depth = std::mem::take(&mut interp.limits.call_depth);
    interp.coro.coro_ctx = None;
    coro_floor_restore(interp, floor);
    let Some(record) = interp.coro.coroutines.get_mut(name) else {
        return match pending {
            Some(Pending::Yield(v)) => Ok(v),
            Some(Pending::YieldTo(vals)) => interp.dispatch_values(&vals),
            None => Ok(Value::empty()),
        };
    };
    record.suspend_cmd = match &pending {
        Some(Pending::Yield(_)) => "yield".to_string(),
        Some(Pending::YieldTo(_)) => "yieldto".to_string(),
        None => String::new(),
    };
    record.resume_arity = match &pending {
        Some(Pending::Yield(_)) | None => ResumeArity::SingleOptional,
        Some(Pending::YieldTo(_)) => ResumeArity::Arbitrary,
    };
    let mut chain = chain;
    chain.reverse();
    record
        .levels
        .extend(chain.into_iter().map(|(c, s)| LevelEntry::Code(c, s)));
    record.oo_active = oo_moved;
    record.cmd_frames_frozen = frozen_cf;
    record.frames = coro_frames;
    record.depth = coro_depth;
    record.on_stack = false;
    match pending {
        Some(Pending::Yield(v)) => Ok(v),
        Some(Pending::YieldTo(vals)) => interp.dispatch_values(&vals),
        None => Ok(Value::empty()),
    }
}

/// Tear down a coroutine whose running body (or injected command)
/// raised a real error; the error propagates to the resumer.
fn finish_coro_error(interp: &mut Interp, name: &str, floor: CoroFloor, e: Error) -> Result<Value> {
    let mut dead: Vec<Box<crate::interp::CallFrame>> = Vec::new();
    if let Some(c) = interp.coro.coro_ctx.as_ref() {
        let (cb, rns) = (c.cmd_base, c.resumer_ns);
        drain_cmd_above(interp, cb);
        let _ = boundary_ctx(interp, 0, rns);
        dead = std::mem::take(&mut interp.frames);
        interp.limits.call_depth = 0;
    }
    interp.coro.coro_ctx = None;
    coro_floor_restore(interp, floor);
    if let Some(rec) = interp.coro.coroutines.get_mut(name) {
        rec.on_stack = false;
    }
    destroy_coro_frames(interp, dead);
    destroy_record(interp, name);
    Err(e)
}

/// `yield ?value?` — suspend; returns the next resume's single argument.
pub fn cmd_yield(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let value = match args.len() {
        1 => Value::empty(),
        2 => args[1].clone(),
        _ => {
            return Err(Error::wrong_args_with_usage(
                "yield",
                1,
                args.len(),
                crate::interp::registry::usage("yield"),
            ));
        }
    };
    let oo_busy = crate::interp::object_system::prop_cfg_busy(interp);
    let c_busy = interp.coro.c_stack_busy > 0;
    match interp.coro.coro_ctx.as_mut() {
        Some(ctx) => {
            // TIP 558（ooProp-5.1-5.4 钉形）+ c_stack_busy 同律
            // （coroutine-7.4）：非 yieldable 语境（configure 属性
            // 帧/无续体的 Rust 回调——lsort -command 比较器等）禁
            // yield——普通错误，可 catch。判序 = 协程语境在先（无
            // 协程时 oracle 报 can only be called in a coroutine）。
            if oo_busy || c_busy {
                return Err(Error::Msg("cannot yield: C stack busy".to_string()));
            }
            ctx.pending = Some(Pending::Yield(value));
            // 挂起展开开始：停放位就位——展开途中各边界的 pop_cmd_frame
            // 改道入停放栈（协程帧链的 CmdFrame 随记录冻结，oo-22.3-6）。
            if interp.coro.coro_suspend_park.is_none() {
                interp.coro.coro_suspend_park = Some(Vec::new());
            }
            Err(Error::Suspend)
        }
        None => Err(Error::runtime(
            "yield can only be called in a coroutine",
            ErrorCode::Generic,
        )),
    }
}

/// `yieldto command ?arg ...?` — suspend; `command` runs in the outer
/// context (its result is the resume command's result) and the next
/// resume argument becomes `yieldto`'s return value.
pub fn cmd_yieldto(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(Error::wrong_args_with_usage(
            "yieldto",
            2,
            args.len(),
            "command ?arg ...?",
        ));
    }
    if interp.coro.coro_ctx.is_none() {
        return Err(Error::runtime(
            "yieldto can only be called in a coroutine",
            ErrorCode::Generic,
        ));
    }
    if interp.current_ns_dying() {
        super::list::set_error_code(interp, ec::TCL_COROUTINE_YIELDTO_IN_DELETED);
        return Err(Error::Msg(
            "yieldto called in deleted namespace".to_string(),
        ));
    }
    let vals: Vec<Value> = args[1..].to_vec();
    let oo_busy = crate::interp::object_system::prop_cfg_busy(interp);
    let c_busy = interp.coro.c_stack_busy > 0;
    match interp.coro.coro_ctx.as_mut() {
        Some(ctx) => {
            // TIP 558 同律（configure 非 yieldable C 帧——ooProp-5.x
            // 面）；c_stack_busy 同（coroutine-7.4）。判序同 cmd_yield。
            if oo_busy || c_busy {
                return Err(Error::Msg("cannot yield: C stack busy".to_string()));
            }
            ctx.pending = Some(Pending::YieldTo(vals));
            // 挂起展开开始：停放位就位（与 cmd_yield 同律）。
            if interp.coro.coro_suspend_park.is_none() {
                interp.coro.coro_suspend_park = Some(Vec::new());
            }
            Err(Error::Suspend)
        }
        None => Err(Error::runtime(
            "yieldto can only be called in a coroutine",
            ErrorCode::Generic,
        )),
    }
}

/// `coroprobe coroName cmd ?arg ...?`（TIP383）——于**活挂起协程**
/// 语境立即执行 `cmd ?arg...?`，结果即 coroprobe 结果；协程粗状态
/// 不变（仍挂起于原 yield/yieldto，变量可被改动）。
/// 语境 = 冻结帧链临时回栈（变量/名字空间解析走协程自身帧），
/// 执行后原样归还记录。
/// `::tcl::unsupported::corotype coroName` — tclBasic.c:9662
/// CoroTypeObjCmd 源移植（2026-12-04）：非协程命令（含不存在名）→
/// `can only get coroutine type of a coroutine` + `TCL LOOKUP
/// COROUTINE <name>`；运行中（帧链在栈上，COR_IS_SUSPENDED 否）→
/// "active"；挂起 → 按挂命令形态 yield/yieldto（suspend_cmd 同源）；
/// 其余形态 → "unknown coroutine type"。
pub fn cmd_coro_type(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 2 {
        return Err(Error::wrong_args_with_usage(
            args[0].as_str(),
            2,
            args.len(),
            "coroName",
        ));
    }
    let raw = args[1].as_str();
    // 协程注册表键 = 限定名——resume 同源规范化（resolve_record）。
    let Some(key) = resolve_record(interp, raw) else {
        super::list::set_error_code(interp, &ec::lookup_coroutine(&crate::value::tcl_quote(raw)));
        return Err(Error::Msg(
            "can only get coroutine type of a coroutine".to_string(),
        ));
    };
    let rec = &interp.coro.coroutines[&key];
    if rec.on_stack {
        // 运行中：无法预知其未来的挂起形态（源注释 "Can't tell what it
        // might do in the future"）。
        return Ok(Value::from_str("active"));
    }
    Ok(Value::from_str(match rec.suspend_cmd.as_str() {
        "yield" | "yieldto" => &rec.suspend_cmd,
        _ => "unknown coroutine type",
    }))
}

pub fn cmd_coroprobe(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 3 {
        return Err(Error::wrong_args_with_usage(
            "coroprobe",
            3,
            args.len(),
            "coroName cmd ?arg1 arg2 ...?",
        ));
    }
    let raw_name = args[1].as_str();
    let name = match resolve_record(interp, raw_name) {
        Some(n) if !interp.coro.coroutines.get(&n).unwrap().levels.is_empty() => n,
        _ => {
            return Err(Error::runtime(
                "can only inject a probe command into a coroutine",
                ErrorCode::Generic,
            ))
        }
    };
    let cmd_vals: Vec<Value> = args[2..].to_vec();
    // 冻结帧回栈（不触 levels/on_stack——非 resume，重放状态原样）。
    // OO 活跃方法语境随帧回栈（oo-22.3-6 同律——probe 命令内 `my`/
    // `next`/info frame 的 OO 键在协程语境可见）；冻结 CmdFrame 同步
    // 压回（info frame 的 type/file/line 帧面）。
    let (frames, depth, oo_moved, frozen_cf) = {
        let rec = interp.coro.coroutines.get_mut(&name).unwrap();
        (
            rec.frames.drain(..).collect::<Vec<_>>(),
            rec.depth,
            std::mem::take(&mut rec.oo_active),
            std::mem::take(&mut rec.cmd_frames_frozen),
        )
    };
    // coro floor（coro-suspend 批，与 resume 同律）：probe 于协程语境
    // 执行——resumer 的帧/ns 作用域/深度位/CmdFrame 基线整体离栈
    // （coroutine-9.9 的 info level 2 / info frame 3 = 协程链 + probe
    // 自身帧，resumer 栈面不入计数）。
    let saved_cmd_frames = std::mem::take(&mut interp.cmd_frames);
    let saved_depth = interp.limits.call_depth;
    interp.limits.call_depth = saved_depth + depth;
    let frames_base = interp.frames.len();
    interp.frames.extend(frames);
    for (i, f) in interp.frames.iter_mut().enumerate().skip(frames_base) {
        f.bind_var_table(i);
    }
    crate::interp::object_system::ctx_resume(interp, frames_base, oo_moved);
    for cf in frozen_cf {
        interp.cmd_frames.push(cf);
    }
    // 协程语境 = 运行中协程（info coroutine = 协程名——tclsh 的
    // COR_IS_SUSPENDED 探针语境同形）+ 栈顶帧的 ns（帧推进器维护）。
    interp.coro.coro_ctx = Some(CoroCtx {
        name: name.clone(),
        frames_base: 0,
        cmd_base: 0,
        resumer_ns: interp.current_namespace,
        depth_base: 0,
        pending: None,
    });
    let saved_ns = interp.current_namespace;
    if let Some(ns) = interp.frames.last().and_then(|f| f.ns) {
        interp.current_namespace = ns;
    }
    let r = interp.dispatch_values(&cmd_vals);
    // 原样归还：帧（**回到记录**——drain 走的帧必须归还，否则记录
    // 失帧，后续 probe/resume 全空）/深度/名字空间/OO 语境（frame_depth
    // 平移回记录坐标）/CmdFrame（本语境压回的帧弹出）/coro_ctx 摘除
    // /resumer 栈面（floor）归还。
    let oo_back = crate::interp::object_system::ctx_suspend(interp, frames_base);
    let cf_back = drain_cmd_above(interp, 0);
    let restored = interp.frames.drain(frames_base..).collect::<Vec<_>>();
    interp.coro.coro_ctx = None;
    interp.limits.call_depth = saved_depth;
    interp.current_namespace = saved_ns;
    interp.cmd_frames = saved_cmd_frames;
    if let Some(rec) = interp.coro.coroutines.get_mut(&name) {
        rec.frames = restored;
        rec.oo_active = oo_back;
        rec.cmd_frames_frozen = cf_back;
    }
    r
}

/// `coroinject coroName cmd ?arg ...?`（TIP383）——把命令**入队**（不
/// 立即恢复；多次注入按栈序 = 后注入先执行）。恢复时于协程语境执
/// 行，追加 <suspendCmd, 当前续值> 两尾参；注入结果取代该次 yield/
/// yieldto 的返回值。注入一次性，执行后不保留。
pub fn cmd_coroinject(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 3 {
        return Err(Error::wrong_args_with_usage(
            "coroinject",
            3,
            args.len(),
            "coroName cmd ?arg1 arg2 ...?",
        ));
    }
    let raw_name = args[1].as_str();
    let name = match resolve_record(interp, raw_name) {
        Some(n) if !interp.coro.coroutines.get(&n).unwrap().levels.is_empty() => n,
        _ => {
            return Err(Error::runtime(
                "can only inject a command into a coroutine",
                ErrorCode::Generic,
            ))
        }
    };
    let rec = interp.coro.coroutines.get_mut(&name).unwrap();
    rec.injections.push(args[2..].to_vec());
    Ok(Value::empty())
}
