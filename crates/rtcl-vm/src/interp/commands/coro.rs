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

/// Context of the coroutine currently running on the interpreter.
pub(crate) struct CoroCtx {
    #[allow(dead_code)]
    pub name: String,
    /// `interp.frames.len()` when the coroutine's (or the resume's) body
    /// started — frames above belong to the coroutine and move into the
    /// record on suspension.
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
    pub depth_base: usize,
    pub pending: Option<Pending>,
}

/// One suspended coroutine.
pub(crate) struct Coroutine {
    /// Frames above the entry base, moved out at suspension and pushed
    /// back on resume (empty while running).
// perf-lint:expect(PERF004, reason = "coroutine suspend/resume moves frame lists by 8B pointer — deliberate Box (clippy vec_box whitelisted)")
    pub frames: Vec<Box<crate::interp::CallFrame>>,
    /// Frozen bytecode levels, innermost LAST (resume pops the tail).
    pub levels: Vec<(Rc<rtcl_parser::ByteCode>, crate::interp::vm_exec::SuspendedState)>,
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
    pub oo_active: Vec<super::oo::ActiveMethod>,
    /// 协程帧链的 CmdFrame（tip280，底→顶序）。挂起展开经各边界弹出时
    /// 由 coro_suspend_park 改道收集——tclsh 的 CmdFrame 随 ExecEnv 冻结
    /// 同构：resume 回放压回 cmd_frames，info frame 的 type/file/line 面
    /// （含 oo-22.3-6 协程帧的 source 锚）照常可见。
    pub cmd_frames_frozen: Vec<crate::interp::tip280::CmdFrame>,
    /// 创建语境的 current_namespace（cmd_coroutine 入场捕获）——无帧
    /// 回放（frameless 单元挂起）的 resume ns 恢复源。
    pub body_ns: perf_guard::SymId,
}

use std::rc::Rc;
use crate::interp::error_code as ec;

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
    let name = super::namespace::qualify(&interp.syms.borrow().get(interp.current_namespace), raw_name);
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
    match run_coro_entry(interp, &name, invocation) {
        Ok(v) => Ok(v),
        Err(e) => {
            // Body errored (or a failed dispatch): the coroutine is gone
            // — tclsh deletes it (coro-4.1: the command name vanishes).
            destroy_record(interp, &name);
            Err(e)
        }
    }
}

/// Run the coroutine's FIRST invocation (`coroutine`'s body start).
fn run_coro_entry(interp: &mut Interp, name: &str, invocation: Vec<Value>) -> Result<Value> {
    interp.coro.coro_ctx = Some(CoroCtx {
        name: name.to_string(),
        frames_base: interp.frames.len(),
        cmd_base: interp.cmd_frames.len(),
        resumer_ns: interp.current_namespace,
        depth_base: interp.limits.call_depth,
        pending: None,
    });
    let r = interp.dispatch_values(&invocation);
    collect_suspend(interp, name, r)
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
) -> Vec<super::oo::ActiveMethod> {
    let moved = super::oo::oo_ctx_suspend(interp, frames_base);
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

/// Common suspend/completion/error collector for both the entry run and
/// an adopted replay: converts [`Error::Suspend`] into the resumer's
/// result and finalizes the record on completion or error.
fn collect_suspend(interp: &mut Interp, name: &str, r: Result<Value>) -> Result<Value> {
    let ctx = interp.coro.coro_ctx.take();
    match r {
        Err(e) if e.is_suspend() => {
            let ctx = ctx.expect("suspend without context");
            let frames_base = ctx.frames_base;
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
            // （boundary_ctx 在帧离栈前读下方栈顶帧）。
            let oo_moved = boundary_ctx(interp, frames_base, ctx.resumer_ns);
            if chain.is_empty() {
                // No bytecode level froze (AST-eval yield): the
                // continuation is unrecoverable.
                destroy_record(interp, name);
                return Err(Error::runtime(
                    "yield cannot suspend across an eval boundary",
                    ErrorCode::Generic,
                ));
            }
            let Some(record) = interp.coro.coroutines.get_mut(name) else {
                // Coroutine deleted itself (e.g. `rename foo {}`) before
                // yielding (`coroutine-2.6`): discard its frames/continuation,
                // restore call depth, and return the yielded value.
                interp.frames.truncate(frames_base);
                interp.limits.call_depth = ctx.depth_base;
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
            record.levels = chain;
            record.oo_active = oo_moved;
            record.cmd_frames_frozen = frozen_cf;
            let mut frames = interp.frames.drain(frames_base..).collect::<Vec<_>>();
            for f in frames.iter_mut() {
                for v in f.slots.iter_mut() {
                    v.promote_if_region();
                }
                for v in f.level0.iter_mut() {
                    v.promote_if_region();
                }
            }
            record.frames = frames;
            // 深度位随帧走（内存审计 2026-11-20）：挂起链的 call_depth
            // 单元移交 record，栈上恢复入口基线——挂起后永不 resume 的
            // record 不再钉住深度预算（此前每次挂起永久 +N，约 1000 个
            // 挂起即耗尽递归预算）。
            record.depth = interp.limits.call_depth.saturating_sub(ctx.depth_base);
            interp.limits.call_depth = ctx.depth_base;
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
            if let Some(ctx) = ctx {
                drain_cmd_above(interp, ctx.cmd_base);
                let _ = boundary_ctx(interp, ctx.frames_base, ctx.resumer_ns);
            }
            destroy_record(interp, name);
            Ok(v)
        }
        Err(e) => {
            interp.coro.coro_suspend_park = None;
            if let Some(ctx) = ctx {
                drain_cmd_above(interp, ctx.cmd_base);
                let _ = boundary_ctx(interp, ctx.frames_base, ctx.resumer_ns);
            }
            destroy_record(interp, name);
            Err(e)
        }
    }
}

/// Delete the coroutine record and its resume command.
pub(crate) fn destroy_record(interp: &mut Interp, name: &str) {
    if let Some(rec) = interp.coro.coroutines.remove(name) {
        // Resume replay pops frames without the call_proc epilogue's
        // depth decrement, so the outstanding units come back here —
        // exactly once, for a chain that was on-stack.  A suspended
        // (off-stack) record had its units restored at suspension.
        if rec.on_stack {
            interp.limits.call_depth = interp.limits.call_depth.saturating_sub(rec.depth);
        }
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
        return Err(Error::InvalidCommand { name: word.to_string() });
    };
    if args.len() > 2 {
        return Err(Error::wrong_args_msg(format!(
            "wrong # args: should be \"{} ?arg?\"",
            word
        )));
    }
    let resume_arg = args.get(1).cloned().unwrap_or_else(Value::empty);
    let record_frames = match interp.coro.coroutines.get_mut(&name) {
        Some(rec) if rec.levels.is_empty() => {
            // No frozen levels: either still running (cannot happen —
            // dispatch is re-entrant only via explicit resume) or a
            // record left behind; treat as gone.
            return Err(Error::InvalidCommand { name: word.to_string() });
        }
        Some(_) => {}
        None => return Err(Error::InvalidCommand { name: word.to_string() }),
    };
    let _ = record_frames;
    resume_coro(interp, &name, resume_arg)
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
        let q = super::namespace::qualify(
            &interp.syms.borrow().get(interp.current_namespace),
            word,
        );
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
    let levels = interp.coro.coroutines.get(name).map(|r| r.levels.len()).unwrap_or(0);
    if levels == 0 {
        return Err(Error::InvalidCommand { name: name.to_string() });
    }
    // Push ALL frozen frames back; the base sits below the whole stack
    // (taken BEFORE the extend — frames above it belong to the coroutine).
    // 深度位随帧回栈（内存审计 2026-11-20）：挂起时移交 record 的单元
    // 重新上栈——adopted replay 的手工弹帧不带 epilogue 深度递减，单元
    // 由 destroy 在终态一次性归还。
    let (frames, depth) = {
        let rec = interp.coro.coroutines.get_mut(name).unwrap();
        (rec.frames.drain(..).collect::<Vec<_>>(), rec.depth)
    };
    let depth_base = interp.limits.call_depth;
    interp.limits.call_depth += depth;
    let frames_base = interp.frames.len();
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
    super::oo::oo_ctx_resume(interp, frames_base, oo_moved);
    let cmd_base = interp.cmd_frames.len();
    for cf in frozen_cf {
        interp.cmd_frames.push(cf);
    }
    // 回放语境 ns：栈顶帧的 ns（proc 帧——call_proc 推进器维护的语境）；
    // 无帧回放（frameless 单元挂起）→ 创建语境 ns（body_ns）。
    interp.current_namespace = interp
        .frames
        .last()
        .and_then(|f| f.ns)
        .unwrap_or(body_ns);
    interp.coro.coro_ctx = Some(CoroCtx {
        name: name.to_string(),
        frames_base,
        cmd_base,
        resumer_ns,
        depth_base,
        pending: None,
    });
    // TIP383 coroinject：注入命令于恢复时在协程语境执行（栈序——后
    // 注入先执行），追加 <suspendCmd, 当前续值> 两尾参；前一支的
    // 结果即下一支的续值，末支结果为被挂起 yield 的返回。注入内可
    // 再 yield（coro_ctx 在席，挂起机制自然接管）。
    let mut feed = resume_arg;
    {
        let injected = interp.coro.coroutines.get_mut(name).unwrap().injections.drain(..).collect::<Vec<_>>();
        for mut cmd_vals in injected.into_iter().rev() {
            cmd_vals.push(Value::from_str(&interp
                .coro.coroutines
                .get(name)
                .map(|r| r.suspend_cmd.clone())
                .unwrap_or_default()));
            cmd_vals.push(feed.clone());
            // 注入错误不传播——错误**消息文本**即该支结果（oracle 钉形
            // 2026-12-04：coroinject string toupper ... 的 wrong#args
            // 文本成为续值喂给下一支，协程照常续走）。
            feed = match interp.dispatch_values(&cmd_vals) {
                Ok(v) => v,
                Err(e) => Value::from_str(e.message_text().as_str()),
            };
        }
    }
    loop {
        // Adopt the innermost frozen level.
        let level = interp
            .coro.coroutines
            .get_mut(name)
            .and_then(|r| r.levels.pop());
        let Some((code, mut state)) = level else {
            // Nothing frozen left but the body never signalled
            // completion — impossible (the innermost run either
            // suspends, errors, or completes).  Treat as done-empty.
            // 回栈帧随终态丢弃（防残留帧钉住作用域/深度）。
            let ctx_ref = interp.coro.coro_ctx.as_ref();
            let (fb, cb, rns) = ctx_ref.map(|c| (c.frames_base, Some(c.cmd_base), c.resumer_ns)).unwrap_or((0, None, interp.ns_root));
            if let Some(cb) = cb {
                drain_cmd_above(interp, cb);
            }
            let _ = boundary_ctx(interp, fb, rns);
            interp.frames.truncate(fb);
            interp.coro.coro_ctx = None;
            destroy_record(interp, name);
            return Ok(Value::empty());
        };
        // The resume argument is the suspended command's return value.
        state.stack_push(feed);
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
                // Suspended again: collect, hand the pending value (or
                // the yieldto command's result) to our resumer.
                let ctx = interp.coro.coro_ctx.take();
                let ctx = ctx.expect("suspend without context");
                let chain = std::mem::take(&mut interp.coro.coro_chain);
                let pending = ctx.pending;
                // 再挂起：OO 活跃方法语境随帧链再度冻结（oo-22.3-6）；
                // ns 语境复位（boundary_ctx 在帧离栈前读下方栈顶帧）；
                // CmdFrame 集 = 回放压回的帧（cmd_base 之上）+ 展开途中
                // 停放的帧（与首挂起同律，oo-22.3-6/X15）。
                let oo_moved = boundary_ctx(interp, ctx.frames_base, ctx.resumer_ns);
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
                if chain.is_empty() {
                    // 回栈帧整段丢弃（与错误臂同口径——跨 eval 边界的
                    // yield 不可恢复，协程即终态）。
                    interp.frames.truncate(ctx.frames_base);
                    destroy_record(interp, name);
                    return Err(Error::runtime(
                        "yield cannot suspend across an eval boundary",
                        ErrorCode::Generic,
                    ));
                }
                let Some(record) = interp.coro.coroutines.get_mut(name) else {
                    // Coroutine deleted itself while running before yielding
                    // (`coroutine-2.6`): discard frames & continuation,
                    // restore call depth, and return the yielded value.
                    interp.frames.truncate(ctx.frames_base);
                    interp.limits.call_depth = ctx.depth_base;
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
                let mut chain = chain;
                chain.reverse();
                record.levels.extend(chain);
                record.oo_active = oo_moved;
                record.cmd_frames_frozen = frozen_cf;
                record.frames = interp.frames.drain(ctx.frames_base..).collect();
                // 再挂起：深度单元再度移交 record（与首挂起同口径——
                // resume 回栈的单元 + replay 期间的净增量，一并离栈）。
                record.depth = interp.limits.call_depth.saturating_sub(ctx.depth_base);
                interp.limits.call_depth = ctx.depth_base;
                record.on_stack = false;
                return match pending {
                    Some(Pending::Yield(v)) => Ok(v),
                    Some(Pending::YieldTo(vals)) => interp.dispatch_values(&vals),
                    None => Ok(Value::empty()),
                };
            }
            Ok(v) => {
                // This level finished: its result is the pending call's
                // return for the level below.  Adopted levels have no
                // proc epilogue above them — pop the finished level's
                // frame here (the proc machinery below the coroutine
                // base owns the rest).
                interp.frames.pop();
                if interp.coro.coroutines.get(name).map(|r| r.levels.is_empty()).unwrap_or(true) {
                    // 终态：回放的 CmdFrame 弹出（协程帧链已终）、OO 活跃
                    // 方法语境摘出丢弃，ns 语境复位（oo-22.3-6——resumer
                    // 在自己的语境里继续）。
                    drain_cmd_above(interp, cmd_base);
                    let _ = boundary_ctx(interp, frames_base, resumer_ns);
                    interp.coro.coro_ctx = None;
                    destroy_record(interp, name);
                    return Ok(v);
                }
                feed = v;
            }
            Err(e) => {
                // Error inside the coroutine: it is done — the frames it
                // pushed at resume are discarded wholesale (tclsh: the
                // coroutine dies).  此前依赖「restored frames unwind
                // through their own epilogues」——实际外层 epilogue 逐层
                // 弹的是**别人的帧**：残留帧破坏作用域解析（一轮即可让
                // 顶层 `$var` 读失败）且无 epilogue 深度递减。truncate 回
                // frames_base 把协程帧整段丢弃，深度单元由 destroy 归还。
                if let Some(c) = interp.coro.coro_ctx.as_ref() {
                    let (fb, cb, rns) = (c.frames_base, c.cmd_base, c.resumer_ns);
                    drain_cmd_above(interp, cb);
                    let _ = boundary_ctx(interp, fb, rns);
                    interp.frames.truncate(fb);
                }
                interp.coro.coro_ctx = None;
                destroy_record(interp, name);
                return Err(e);
            }
        }
    }
}

/// `yield ?value?` — suspend; returns the next resume's single argument.
pub fn cmd_yield(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let value = match args.len() {
        1 => Value::empty(),
        2 => args[1].clone(),
        _ => {
            return Err(Error::wrong_args_with_usage("yield", 1, args.len(), crate::interp::registry::usage("yield")));
        }
    };
    // TIP 558（ooProp-5.1-5.4 钉形）：configure 的非 yieldable C 帧——
    // 属性 getter/setter（经 `my <ReadProp…>` 调用）体内的挂起 = C 栈忙。
    if interp.oo.prop_cfg_busy {
        return Err(Error::Msg("cannot yield: C stack busy".to_string()));
    }
    match interp.coro.coro_ctx.as_mut() {
        Some(ctx) => {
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
    // TIP 558 同律（configure 非 yieldable C 帧——ooProp-5.x 面）。
    if interp.oo.prop_cfg_busy {
        return Err(Error::Msg("cannot yield: C stack busy".to_string()));
    }
    let vals: Vec<Value> = args[1..].to_vec();
    match interp.coro.coro_ctx.as_mut() {
        Some(ctx) => {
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
        super::list::set_error_code(
            interp,
            &ec::lookup_coroutine(&crate::value::tcl_quote(raw)),
        );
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
    let saved_depth = interp.limits.call_depth;
    interp.limits.call_depth += depth;
    let frames_base = interp.frames.len();
    interp.frames.extend(frames);
    for (i, f) in interp.frames.iter_mut().enumerate().skip(frames_base) {
        f.bind_var_table(i);
    }
    super::oo::oo_ctx_resume(interp, frames_base, oo_moved);
    let cmd_base = interp.cmd_frames.len();
    for cf in frozen_cf {
        interp.cmd_frames.push(cf);
    }
    let saved_ns = interp.current_namespace;
    // 协程语境的名字空间 = 栈顶帧的 ns（帧推进器维护的语境）。
    if let Some(ns) = interp.frames.last().and_then(|f| f.ns) {
        interp.current_namespace = ns;
    }
    let r = interp.dispatch_values(&cmd_vals);
    // 原样归还：帧（**回到记录**——drain 走的帧必须归还，否则记录
    // 失帧，后续 probe/resume 全空）/深度/名字空间/OO 语境（frame_depth
    // 平移回记录坐标）/CmdFrame（cmd_base 之上弹出）。
    let oo_back = super::oo::oo_ctx_suspend(interp, frames_base);
    let cf_back = drain_cmd_above(interp, cmd_base);
    let restored = interp.frames.drain(frames_base..).collect::<Vec<_>>();
    interp.limits.call_depth = saved_depth;
    interp.current_namespace = saved_ns;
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
