//! Iteration and timing commands: while, for, foreach, time, timerate, range.

use std::borrow::Cow;

use crate::error::{Error, Result};
use crate::interp::Interp;
use crate::value::{ConcatRep, SeriesRep, Value};

use super::list::{set_error_code, strict_list, strict_list_cow, tcl_err};
use crate::interp::commands::coro as c;
use crate::interp::error_code as ec;
use core::fmt::Write as _;

/// Foreach/lmap/lfilter source: an ordinary list slice, a lazy `lseq`
/// series, or a lazy concat (linsert/lreplace result).
pub(crate) enum ListData<'a> {
    Slice(Cow<'a, [Value]>),
    Series(SeriesRep),
    Concat(&'a ConcatRep),
}

impl ListData<'_> {
    pub(crate) fn len(&self) -> usize {
        match self {
            ListData::Slice(s) => s.len(),
            ListData::Series(s) => usize::try_from(s.len.max(0)).unwrap_or(usize::MAX),
            ListData::Concat(c) => c.len,
        }
    }

    pub(crate) fn get(&self, i: usize) -> Option<Value> {
        match self {
            ListData::Slice(s) => s.get(i).cloned(),
            ListData::Series(s) => {
                let i = i as i64;
                if i < s.len {
                    Some(s.element(i))
                } else {
                    None
                }
            }
            ListData::Concat(c) => c.get(i),
        }
    }
}

pub(crate) fn list_data<'a>(interp: &mut Interp, v: &'a Value) -> Result<ListData<'a>> {
    if let Some(s) = v.series() {
        Ok(ListData::Series(s))
    } else if let Some(c) = v.concat_rep() {
        Ok(ListData::Concat(c))
    } else {
        Ok(ListData::Slice(strict_list_cow(interp, v)?))
    }
}

pub fn cmd_while(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 3 {
        return Err(Error::wrong_args_with_usage(
            "while",
            3,
            args.len(),
            crate::interp::registry::usage("while"),
        ));
    }

    let test = args[1].as_str();
    let body = &args[2];

    // tclsh compiles the body inline against one absolute line table, so a
    // body command's `(procedure ... line N)` reports its line in the
    // enclosing script, not within the body text (proc-old-5.16: the error
    // sits on the line after `while {…} {`).  When the body word is a
    // verbatim braced/quoted literal its lines are relative to the while
    // command's own line: rebase the eval offset for the body's duration.
    // A body that came from a variable keeps the unshifted numbering (its
    // origin is unknowable; tclsh in that case also numbers from 1).
    let saved_offset = interp.line_offset;
    // 文件执行语境（tclsh TclEvalEx 逐命令）：while 经 TEOV 分派，体是
    // 独立编译单元——行号**体相对**（不重定基），体错误挂
    // ("while" body line N) 出口帧 + while 命令 invoker 帧。编译语境
    // （proc 体/顶层编译单元）保持体绝对行重定基 + 无体帧（内联）。
    let file_ctx = interp.in_file_script;
    let body_offset = if file_ctx {
        None
    } else {
        match interp.body_is_verbatim_script(2, body.as_str()) {
            Some(extra) => Some(saved_offset + interp.cur_cmd_line.max(1) - 1 + extra),
            None => None,
        }
    };

    // The compiler inlines this while (verbatim body + literal condition
    // word — `Compiler::compile_while`'s gates): the body is part of the
    // proc's unit, so each per-iteration eval keeps the lexical context
    // and a foreach dispatched from inside the body takes the compiled
    // semantics, matching the unit the compiler would have built.
    // inline_shape 不含 lexical_body：顶层脚本里字面体同样"内联"（无
    // 体帧），动态体则派发（`("while" body line N)` + invoker 帧）。
    let inline_shape = (interp.word_is_plain_literal(0, "while")
        || interp.word_is_plain_literal(0, "::while"))
        && interp.word_is_plain_literal(1, test)
        && interp.body_would_compile(2, body.as_str());
    // 步骤 6b：catch 词法体单元内分派的构造同取 frameless 形。
    let same_unit = (interp.lexical_body || interp.lexical_ctx_unit) && inline_shape;

    // 协程挂起续体（coro-suspend 批）：条件/体的求值挂起过（字节码
    // 冻结发生在这**下面**的单元——条件/体单元的中段冻结已由字节码侧
    // 承担），本命令的 Rust 循环位置 = 「条件值已到手」（feed 路由）/
    // 「体已完成」（落回循环顶重估条件）。
    let mut cond_feed: Option<Value> = super::super::commands::coro::take_rust_loop_resume(
        interp,
        |k| matches!(k, c::RustLoopKind::WhileCondPending),
        args,
    )
    .map(|rr| rr.feed);
    // BodyPending 条目按形状取走即弃（feed = 体结果，丢弃——落回循环
    // 顶 = 继续条件评估）。
    let _ = super::super::commands::coro::take_rust_loop_resume(
        interp,
        |k| matches!(k, c::RustLoopKind::WhileBodyPending),
        args,
    );

    loop {
        // A1 步数预算：每迭代计一步（回退兜底：即使此内建不被编译为
        // VM 回边，空体 while 也被覆盖）。
        interp.charge_step()?;
        // 条件语境不做结果规范化（eval_expr_cond，C16 9.1 钉形）。
        let cond = match cond_feed.take() {
            // 条件挂起恢复：条件值 = 内层单元完成的结果（feed 路由）。
            Some(v) => v,
            None => interp
                .eval_expr_cond_arg(1, &args[1], args.len())
                .map_err(|e| {
                    if e.is_suspend() {
                        super::super::commands::coro::arm_rust_loop_resume(
                            interp,
                            c::RustLoopKind::WhileCondPending,
                            args,
                        );
                    }
                    e
                })?,
        };
        if !crate::types::expr_funcs::strict_bool(&cond)? {
            break;
        }
        let pushed_cf = if let Some(off) = body_offset {
            interp.line_offset = off;
            false
        } else {
            let (kind, file, base_line) = interp.resolve_script_provenance(2, body, args.len());
            interp.line_offset = 0;
            interp.push_cmd_frame(kind, file, base_line);
            true
        };
        if same_unit {
            interp.next_eval_lexical = true;
        }
        let r = interp.eval_site_body(super::super::eval_site::EvalSite::LoopBody, body);
        if pushed_cf {
            interp.pop_cmd_frame();
        }
        interp.line_offset = saved_offset;
        match r {
            Ok(_) => {}
            // 协程挂起：体的求值单元在中段冻结——本命令记录「体挂起」
            // 位置后原样上抛；resume 重入本分派 op，循环落回条件。
            Err(e) if e.is_suspend() => {
                super::super::commands::coro::arm_rust_loop_resume(
                    interp,
                    c::RustLoopKind::WhileBodyPending,
                    args,
                );
                return Err(e);
            }
            Err(e) => {
                if e.is_break() {
                    if e.loop_level() > 1 {
                        return Err(e.with_decremented_loop_level());
                    }
                    break;
                }
                if e.is_continue() {
                    if e.loop_level() > 1 {
                        return Err(e.with_decremented_loop_level());
                    }
                    continue;
                }
                // tclsh compiles while inline: a body error names no frame
                // for the while command itself (N8).  Only true errors arm
                // the suppression — a return/exit completion never reaches
                // an append, and a leaked `fresh` would swallow a harness
                // frame of the NEXT error in the interp.
                // 仅**字面量体**（内联进同一单元）：动态体是独立求值的
                // 脚本，tclsh 给它挂 `("while" body line N)` 出口帧并在
                // while 命令站点记 invoker 帧。文件执行语境例外：字面体
                // 同样经 TEOV 分派（体 = 独立单元），帧形与动态体一致。
                if interp.err_is_error(&e) {
                    if inline_shape && !file_ctx {
                        interp.error_state.set_err_fresh(true);
                    } else {
                        interp.err_exit_frame("\"while\" body");
                    }
                }
                return Err(e);
            }
        }
    }

    // Tcl: loop commands always return the empty string
    Ok(Value::empty())
}

pub fn cmd_for(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 5 {
        return Err(Error::wrong_args_with_usage(
            "for",
            5,
            args.len(),
            crate::interp::registry::usage("for"),
        ));
    }

    let start = args[1].as_str();
    let test = args[2].as_str();
    let next = &args[3];
    let body = &args[4];

    // `Compiler::compile_for`'s inline gates: literal condition word +
    // inlinable start/next/body scripts — all four words belong to the
    // proc's unit, so their evals keep the lexical context.
    // inline_shape 不含 lexical_body（顶层同样内联字面体）。文件执行
    // 语境不重定基（体行号体相对——体是独立单元）。
    let file_ctx = interp.in_file_script;
    let inline_shape = !file_ctx
        && (interp.word_is_plain_literal(0, "for") || interp.word_is_plain_literal(0, "::for"))
        && interp.word_is_plain_literal(2, test)
        && interp.body_would_compile(1, start)
        && interp.body_would_compile(3, next.as_str())
        && interp.body_would_compile(4, body.as_str());
    // 步骤 6b：catch 词法体单元内分派的构造同取 frameless 形。
    let same_unit = (interp.lexical_body || interp.lexical_ctx_unit) && inline_shape;

    let saved_offset = interp.line_offset;
    let start_offset = match interp.body_is_verbatim_script(1, start) {
        Some(extra) => Some(saved_offset + interp.cur_cmd_line.max(1) - 1 + extra),
        None => None,
    };
    let next_offset = match interp.body_is_verbatim_script(3, next.as_str()) {
        Some(extra) => Some(saved_offset + interp.cur_cmd_line.max(1) - 1 + extra),
        None => None,
    };
    let body_offset = match interp.body_is_verbatim_script(4, body.as_str()) {
        Some(extra) => Some(saved_offset + interp.cur_cmd_line.max(1) - 1 + extra),
        None => None,
    };

    if same_unit {
        interp.next_eval_lexical = true;
    }
    // 协程挂起续体（coro-suspend 批，同 cmd_while）：start 已跑过的
    // 挂起恢复——CondPending=条件值已到手 / BodyPending / NextPending
    // = 对应脚本完成，落回下一站。
    let mut for_feed: Option<(c::RustLoopKind, Value)> =
        super::super::commands::coro::take_rust_loop_resume(
            interp,
            |k| {
                matches!(
                    k,
                    c::RustLoopKind::ForCondPending
                        | c::RustLoopKind::ForBodyPending
                        | c::RustLoopKind::ForNextPending
                )
            },
            args,
        )
        .map(|rr| (rr.kind, rr.feed));
    // 挂起恢复：start 脚本已跑过（重入 = 循环中段），跳过——start 的
    // 副作用不得重放（`for {set i 0} …` 重置计数）。
    if for_feed.is_none() {
        if let Some(off) = start_offset {
            interp.line_offset = off;
            let sr = interp.eval_site_plain(
                super::super::eval_site::EvalSite::ForStart,
                start,
                args[1].cl_locs(),
            );
            interp.line_offset = saved_offset;
            if let Err(e) = sr {
                if interp.err_is_error(&e) {
                    if !(inline_shape && !file_ctx) {
                        interp.err_exit_frame_raw("\"for\" initial command");
                    }
                }
                return Err(e);
            }
        } else {
            if let Err(e) = interp.eval_site_arg(
                super::super::eval_site::EvalSite::LoopArg,
                1,
                &args[1],
                args.len(),
            ) {
                if interp.err_is_error(&e) {
                    if !(inline_shape && !file_ctx) {
                        interp.err_exit_frame_raw("\"for\" initial command");
                    }
                }
                return Err(e);
            }
        }
    }

    loop {
        interp.charge_step()?;
        // 条件语境不做结果规范化（eval_expr_cond，C16 9.1 钉形）。
        let cond = match for_feed.take() {
            Some((c::RustLoopKind::ForCondPending, v)) => v,
            other => {
                let _ = other;
                interp
                    .eval_expr_cond_arg(2, &args[2], args.len())
                    .map_err(|e| {
                        if e.is_suspend() {
                            super::super::commands::coro::arm_rust_loop_resume(
                                interp,
                                c::RustLoopKind::ForCondPending,
                                args,
                            );
                        }
                        e
                    })?
            }
        };
        if !crate::types::expr_funcs::strict_bool(&cond)? {
            break;
        }

        let pushed_cf = if let Some(off) = body_offset {
            interp.line_offset = off;
            false
        } else {
            let (kind, file, base_line) = interp.resolve_script_provenance(4, body, args.len());
            interp.line_offset = 0;
            interp.push_cmd_frame(kind, file, base_line);
            true
        };
        if same_unit {
            interp.next_eval_lexical = true;
        }
        let body_res = interp.eval_site_body(super::super::eval_site::EvalSite::LoopBody, body);
        if pushed_cf {
            interp.pop_cmd_frame();
        }
        interp.line_offset = saved_offset;
        match body_res {
            Ok(_) => {}
            Err(e) if e.is_suspend() => {
                super::super::commands::coro::arm_rust_loop_resume(
                    interp,
                    c::RustLoopKind::ForBodyPending,
                    args,
                );
                return Err(e);
            }
            Err(e) => {
                if e.is_break() {
                    if e.loop_level() > 1 {
                        return Err(e.with_decremented_loop_level());
                    }
                    break;
                }
                if e.is_continue() {
                    if e.loop_level() > 1 {
                        return Err(e.with_decremented_loop_level());
                    }
                    /* fall through to next */
                } else {
                    // tclsh compiles for inline like while: frameless.
                    // True errors only — see the while-arm note above.
                    // 派发体（动态词）挂 `("for" body line N)` 出口帧，
                    // 由 for 命令站点的 harness 记 invoker 帧。文件执行
                    // 语境字面体同形（体 = 独立单元）。
                    if interp.err_is_error(&e) {
                        if inline_shape && !file_ctx {
                            interp.error_state.set_err_fresh(true);
                        } else {
                            interp.err_exit_frame("\"for\" body");
                        }
                    }
                    return Err(e);
                }
            }
        }

        if same_unit {
            interp.next_eval_lexical = true;
        }
        let next_res = if let Some(off) = next_offset {
            interp.line_offset = off;
            let r = interp.eval_site_body(super::super::eval_site::EvalSite::LoopBody, next);
            interp.line_offset = saved_offset;
            r
        } else {
            interp.eval_site_arg(
                super::super::eval_site::EvalSite::LoopArg,
                3,
                next,
                args.len(),
            )
        };
        match next_res {
            Ok(_) => {}
            Err(e) if e.is_suspend() => {
                super::super::commands::coro::arm_rust_loop_resume(
                    interp,
                    c::RustLoopKind::ForNextPending,
                    args,
                );
                return Err(e);
            }
            Err(e) => {
                if e.is_break() {
                    // `break` in the next script ends the loop (for-8.1).
                    if e.loop_level() > 1 {
                        return Err(e.with_decremented_loop_level());
                    }
                    break;
                }
                if e.is_continue() {
                    // Unlike a body continue, a `continue` raised by the
                    // next script escapes the `for` itself: tclsh's
                    // compiled next script has no in-loop continue target
                    // (for-8.2..for-8.12 — the enclosing loop sees the
                    // continue).
                    if e.loop_level() > 1 {
                        return Err(e.with_decremented_loop_level());
                    }
                    return Err(e);
                } else {
                    // True errors only — see the while-arm note above.
                    // 派发的 loop-end 脚本：tclsh 挂无行号的
                    // `("for" loop-end command)` 出口帧。文件执行语境
                    // 字面 next 同形。
                    if interp.err_is_error(&e) {
                        if inline_shape && !file_ctx {
                            interp.error_state.set_err_fresh(true);
                        } else {
                            interp.err_exit_frame_raw("\"for\" loop-end command");
                        }
                    }
                    return Err(e);
                }
            }
        }
    }

    // Tcl: loop commands always return the empty string
    Ok(Value::empty())
}

pub fn cmd_foreach(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 4 || !args.len().is_multiple_of(2) {
        return Err(Error::wrong_args_with_usage(
            "foreach",
            4,
            args.len(),
            "varList list ?varList list ...? command",
        ));
    }

    // The compiled shape (tclsh inlines foreach inside proc bodies — the
    // compiledLocals context): frameless body errors with absolute lines
    // and plain var-write errors.  Only when the invocation is exactly
    // what the compiler would inline.
    // 步骤 6b：catch 词法体单元内分派的 foreach 同取 frameless 形。
    if (interp.lexical_body || interp.lexical_ctx_unit) && foreach_inline_shape(interp, args) {
        return foreach_lexical(interp, args, LoopKind::Foreach);
    }

    let body = &args[args.len() - 1];

    // Collect (var_names, data_list) pairs
    // var_names is a list: single var "x" or multi-var "{a b c}"
    struct VarGroup<'a> {
        vars: Vec<String>,
        data: ListData<'a>,
    }
    let mut groups: Vec<VarGroup> = Vec::new();
    let mut i = 1;
    while i < args.len() - 1 {
        // tclsh parses each varlist/list strictly — malformed elements
        // raise the list scanner's error (foreach-1.12/1.13).
        let var_list = strict_list(interp, &args[i])?;
        let vars: Vec<String> = var_list.iter().map(|v| v.as_str().to_string()).collect();
        // tclsh: an empty varlist is an error, not zero iterations.
        if vars.is_empty() {
            set_error_code(interp, ec::TCL_OPERATION_FOREACH_NEEDVARS);
            return Err(tcl_err("foreach varlist is empty"));
        }
        // A value already carrying a list rep is viewed in place — the
        // iteration never mutates the source (tclsh hands the foreach
        // body pointers into the source list the same way).  A lazy lseq
        // series is indexed instead of materialized.
        let data = list_data(interp, &args[i + 1])?;
        groups.push(VarGroup { vars, data });
        i += 2;
    }

    // Compute max iterations: for each group, ceil(data.len() / vars.len())
    let max_iters = groups
        .iter()
        .map(|g| {
            let n = g.vars.len().max(1);
            g.data.len().div_ceil(n)
        })
        .max()
        .unwrap_or(0);

    // 协程挂起续体（coro-suspend 批）：体/变量绑定挂起恢复 = 重入迭代。
    let resume: Option<(c::RustLoopKind, Value)> =
        super::super::commands::coro::take_rust_loop_resume(
            interp,
            |k| {
                matches!(
                    k,
                    c::RustLoopKind::ForeachVarBind { .. }
                        | c::RustLoopKind::ForeachBodyDone { .. }
                )
            },
            args,
        )
        .map(|rr| (rr.kind, rr.feed));
    let start_idx = match &resume {
        // BodyDone：体已在挂起单元的回放中完成——跳到 idx+1。
        // VarBind：体未开始——本迭代整体重做（变量写幂等）。
        Some((c::RustLoopKind::ForeachBodyDone { idx }, _)) => idx + 1,
        Some((c::RustLoopKind::ForeachVarBind { idx }, _)) => *idx,
        _ => 0,
    };

    for idx in start_idx..max_iters {
        interp.charge_step()?;
        for g in &groups {
            let n = g.vars.len();
            for (vi, var) in g.vars.iter().enumerate() {
                let data_idx = idx * n + vi;
                let value = g.data.get(data_idx).unwrap_or_else(Value::empty);
                if let Err(e) = interp.set_var(var, value) {
                    // Tcl's compiled foreach appends a dedicated frame
                    // between the message and the enclosing command's
                    // frame when a loop-variable write fails
                    // (foreach-1.14: `(setting foreach loop variable "a")`),
                    // and installs TCL WRITE VARNAME as ::errorCode.
                    // 步骤 6b：catch 词法体（lexical_ctx）内联 foreach
                    // 的 var-write 失败 PLAIN（语料钉形 gen_lmap-4.15：
                    // proc 体直排=装饰 foreach-1.14，catch 体=plain）。
                    if interp.err_is_error(&e) && !interp.lexical_ctx_unit {
                        set_error_code(interp, ec::TCL_WRITE_VARNAME);
                        if interp.error_state.info_is_none() {
                            interp.error_state.set_err_info(Some(e.message_text()));
                        }
                        if let Some(info) = interp.error_state.info_mut() {
                            let _ =
                                write!(info, "\n    (setting foreach loop variable \"{}\")", var);
                        }
                    }
                    if e.is_suspend() {
                        super::super::commands::coro::arm_rust_loop_resume(
                            interp,
                            c::RustLoopKind::ForeachVarBind { idx },
                            args,
                        );
                    }
                    return Err(e);
                }
            }
        }
        let saved_offset = interp.line_offset;
        let body_idx = args.len() - 1;
        let body_offset = match interp.body_is_verbatim_script(body_idx, body.as_str()) {
            Some(extra) => Some(saved_offset + interp.cur_cmd_line.max(1) - 1 + extra),
            None => None,
        };
        let iter_res = if let Some(off) = body_offset {
            interp.line_offset = off;
            let r = interp.eval_site_body(super::super::eval_site::EvalSite::LoopBody, body);
            interp.line_offset = saved_offset;
            r
        } else {
            interp.eval_site_arg(
                super::super::eval_site::EvalSite::LoopArg,
                body_idx,
                body,
                args.len(),
            )
        };
        match iter_res {
            Ok(_) => {}
            Err(e) if e.is_suspend() => {
                super::super::commands::coro::arm_rust_loop_resume(
                    interp,
                    c::RustLoopKind::ForeachBodyDone { idx },
                    args,
                );
                return Err(e);
            }
            Err(e) => {
                if e.is_break() {
                    if e.loop_level() > 1 {
                        return Err(e.with_decremented_loop_level());
                    }
                    break;
                }
                if e.is_continue() {
                    if e.loop_level() > 1 {
                        return Err(e.with_decremented_loop_level());
                    }
                    continue;
                }
                // Unlike compiled while/for, foreach keeps its own command
                // frame and adds `("foreach" body line N)` (F1).
                interp.err_exit_frame("\"foreach\" body");
                return Err(e);
            }
        }
    }

    // Tcl: loop commands always return the empty string
    Ok(Value::empty())
}

/// Value-level mirror of `Compiler::compile_foreach`'s inline gates: even
/// arity >= 4, word/argument alignment (no `{*}` expansion — any word whose
/// source leads with `{*}`, or an argument-count mismatch against the
/// source words, means the compiler dispatched this invocation), every
/// varlist word a plain literal passing `split_varlist_simple` with at
/// least one name, and an inlinable body word.  Shared by `foreach` and
/// `lmap` (identical gates, `collect` the only difference).
pub(crate) fn foreach_inline_shape(interp: &Interp, args: &[Value]) -> bool {
    let n = args.len();
    if n < 4 || !n.is_multiple_of(2) {
        return false;
    }
    // `{*}` re-shapes the argument list at runtime — the compiler cannot
    // treat the invocation statically, and neither can this value-level
    // walk (indices past an expansion point to the wrong words).
    if interp.cur_cmd_word_srcs.len() != n {
        return false;
    }
    for ws in interp.cur_cmd_word_srcs.iter() {
        if ws.slice(&interp.cur_source).starts_with("{*}") {
            return false;
        }
    }
    for wi in (1..n - 1).step_by(2) {
        let value = args[wi].as_str();
        if !interp.word_is_plain_literal(wi, value) {
            return false;
        }
        match rtcl_parser::split_varlist_simple(value) {
            Some(names) if !names.is_empty() => {}
            _ => return false,
        }
    }
    interp.body_would_compile(n - 1, args[n - 1].as_str())
}

/// The three constructs that share tclsh's `EachloopCmd` shape: plain
/// foreach (no collection), lmap (collect the body result), lfilter
/// (TIP 735: collect the first variable's value when the body result is
/// a true boolean; 9.1's tclCmdAH.c `TCL_EACH_FILTER`).
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum LoopKind {
    Foreach,
    Lmap,
    Lfilter,
}

impl LoopKind {
    /// The lower-case name tclsh prints in NEEDVARS / body-exit frames.
    #[allow(dead_code)]
    fn name(self) -> &'static str {
        match self {
            LoopKind::Foreach => "foreach",
            LoopKind::Lmap => "lmap",
            LoopKind::Lfilter => "lfilter",
        }
    }
}

/// The compiled-shape foreach/lmap/lfilter body (tclsh's inlined form,
/// probed): body errors are FRAMELESS with absolute line attribution (no
/// `("foreach" body line N)`, the construct's own harness frame
/// suppressed — only the innermost failing command's frame remains), and
/// loop-variable writes fail PLAIN (no `(setting foreach loop variable)`
/// decoration; the enclosing command's harness frame and TCL WRITE
/// VARNAME errorCode are all tclsh's compiled form adds).  `kind`
/// selects the collection mode: lmap accumulates body results (surviving
/// a `break`, a `continue` skips), lfilter accumulates the first
/// variable's value while the body result is a true boolean.
pub(crate) fn foreach_lexical(
    interp: &mut Interp,
    args: &[Value],
    kind: LoopKind,
) -> Result<Value> {
    let n = args.len();
    let body = &args[n - 1];

    struct VarGroup<'a> {
        vars: Vec<String>,
        data: ListData<'a>,
    }
    let mut groups: Vec<VarGroup> = Vec::new();
    let mut i = 1;
    while i < n - 1 {
        // The varlist value passed the simple-split gate, so its names are
        // exactly the whitespace tokens (identical to strict_list's view
        // of the same text).
        let vars: Vec<String> = args[i]
            .as_str()
            .split_whitespace()
            .map(str::to_string)
            .collect();
        let data = list_data(interp, &args[i + 1])?;
        groups.push(VarGroup { vars, data });
        i += 2;
    }

    let max_iters = groups
        .iter()
        .map(|g| g.data.len().div_ceil(g.vars.len().max(1)))
        .max()
        .unwrap_or(0);

    // Compiled foreach numbers body commands absolutely (one line table):
    // rebase the body's lines onto the foreach command's own line, exactly
    // cmd_while's verbatim-body case.
    let saved_offset = interp.line_offset;
    let body_offset = match interp.body_is_verbatim_script(n - 1, body.as_str()) {
        Some(extra) => Some(saved_offset + interp.cur_cmd_line.max(1) - 1 + extra),
        None => None,
    };

    let mut collected: Vec<Value> = Vec::new();
    // 协程挂起续体（coro-suspend 批）：lmap/lfilter 收集态 + 迭代位。
    // Foreach 形无收集（feed 丢弃）。挂起发生体中段——字节码冻结在体
    // 单元；回放完成后 feed 路由到这里：Lmap 收集、Foreach/Lfilter 丢
    // 弃（lfilter 的 prime 随本迭代重做——挂起收集合未含本迭代判定）。
    let mut resumed = super::super::commands::coro::take_rust_loop_resume(
        interp,
        |k| {
            matches!(
                k,
                c::RustLoopKind::LmapBodyDone { .. } | c::RustLoopKind::LmapVarBind { .. }
            )
        },
        args,
    );
    let start_idx = match &mut resumed {
        Some(c::RustLoopResume {
            kind: c::RustLoopKind::LmapBodyDone { idx, collected: c2 },
            feed,
            ..
        }) => {
            collected = std::mem::take(c2);
            // 本迭代的体已在挂起单元的回放中完成——结果（feed）即刻
            // 收集（lfilter 的 prime 判定不可重放：该面记录为已知分
            // 歧，收集面不腐蚀——feed 丢弃）。
            if kind == LoopKind::Lmap {
                collected.push(std::mem::take(feed));
            }
            *idx + 1
        }
        Some(c::RustLoopResume {
            kind: c::RustLoopKind::LmapVarBind { idx, collected: c2 },
            ..
        }) => {
            collected = std::mem::take(c2);
            *idx
        }
        _ => 0,
    };
    for idx in start_idx..max_iters {
        // lfilter's collected value is the FIRST variable of the FIRST
        // varlist (tclCmdAH.c `primeValueObj`), captured at assignment
        // time — before the body runs.
        let mut prime: Option<Value> = None;
        for (gi, g) in groups.iter().enumerate() {
            let gn = g.vars.len();
            for (vi, var) in g.vars.iter().enumerate() {
                let value = g.data.get(idx * gn + vi).unwrap_or_else(Value::empty);
                if gi == 0 && vi == 0 && kind == LoopKind::Lfilter {
                    prime = Some(value.clone());
                }
                if let Err(e) = interp.set_var(var, value) {
                    // Plain failure: the error propagates to the enclosing
                    // command's ordinary harness frame; only the errorCode
                    // install is ours.
                    // 步骤 6b：catch 词法体（lexical_ctx）内联 foreach
                    // 的 var-write 失败 PLAIN（语料钉形 gen_lmap-4.15：
                    // proc 体直排=装饰 foreach-1.14，catch 体=plain）。
                    if interp.err_is_error(&e) && !interp.lexical_ctx_unit {
                        set_error_code(interp, ec::TCL_WRITE_VARNAME);
                    }
                    if e.is_suspend() {
                        let rk = match kind {
                            LoopKind::Lmap | LoopKind::Lfilter => c::RustLoopKind::LmapVarBind {
                                idx,
                                collected: collected.clone(),
                            },
                            LoopKind::Foreach => c::RustLoopKind::ForeachVarBind { idx },
                        };
                        super::super::commands::coro::arm_rust_loop_resume(interp, rk, args);
                    }
                    return Err(e);
                }
            }
        }
        // The body is part of the unit the compiler would have built —
        // keep the lexical context through its script.
        let pushed_cf = if let Some(off) = body_offset {
            interp.line_offset = off;
            false
        } else {
            let (kind, file, base_line) = interp.resolve_script_provenance(n - 1, body, args.len());
            interp.line_offset = 0;
            interp.push_cmd_frame(kind, file, base_line);
            true
        };
        interp.next_eval_lexical = true;
        let r = interp.eval_site_body(super::super::eval_site::EvalSite::LoopBody, body);
        if pushed_cf {
            interp.pop_cmd_frame();
        }
        interp.line_offset = saved_offset;
        match r {
            // 协程挂起（coro-suspend 批）：体单元冻结在下面——本命令记
            // 收集态/迭代位后上抛；resume 的 feed（体结果）已路由进
            // 续体，LmapBodyDone 收集、Foreach 丢弃。
            Err(e) if e.is_suspend() => {
                let rk = match kind {
                    LoopKind::Lmap | LoopKind::Lfilter => c::RustLoopKind::LmapBodyDone {
                        idx,
                        collected: collected.clone(),
                    },
                    LoopKind::Foreach => c::RustLoopKind::ForeachBodyDone { idx },
                };
                super::super::commands::coro::arm_rust_loop_resume(interp, rk, args);
                return Err(e);
            }
            Ok(v) => {
                match kind {
                    LoopKind::Lmap => collected.push(v),
                    LoopKind::Lfilter => {
                        // tclCmdAH.c ForeachLoopStep: TCL_OK converts the
                        // result to a boolean; only a TRUE one collects
                        // the prime value. `continue` never reaches here.
                        if let Some(p) = prime {
                            match crate::types::expr_funcs::strict_bool(&v) {
                                Ok(true) => collected.push(p),
                                Ok(false) => {}
                                Err(e) => return Err(e),
                            }
                        }
                    }
                    LoopKind::Foreach => {}
                }
            }
            Err(e) => {
                if e.is_break() {
                    if e.loop_level() > 1 {
                        return Err(e.with_decremented_loop_level());
                    }
                    break;
                }
                if e.is_continue() {
                    if e.loop_level() > 1 {
                        return Err(e.with_decremented_loop_level());
                    }
                    continue;
                }
                // Frameless: suppress the construct's own harness frame
                // (true errors only — a completion never reaches an
                // append, and a leaked `fresh` would eat the NEXT error's
                // frame).
                if interp.err_is_error(&e) {
                    interp.error_state.set_err_fresh(true);
                }
                return Err(e);
            }
        }
    }

    if matches!(kind, LoopKind::Lmap | LoopKind::Lfilter) {
        return Ok(Value::from_list(&collected));
    }
    Ok(Value::empty())
}

/// `time script ?count?`
/// Time the execution of a script, returns "N microseconds per iteration".
#[cfg(feature = "std")]
pub fn cmd_time(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 || args.len() > 3 {
        return Err(Error::wrong_args_with_usage(
            "time",
            2,
            args.len(),
            "command ?count?",
        ));
    }

    let script = &args[1];
    // 计数先于脚本校验（cmdMZ-5.3：`time a b` 的 b 先报
    // expected integer——脚本不得先执行）。负计数 = 0 次迭代照常
    // 完成（cmdMZ-5.4：`time bogusCmd -12456` 不执行）。
    let count: i64 = if args.len() == 3 {
        args[2].as_int().ok_or_else(|| {
            super::list::set_error_code(interp, &crate::interp::error_code::TCL_VALUE_NUMBER);
            Error::runtime(
                format!("expected integer but got \"{}\"", args[2].as_str()),
                crate::error::ErrorCode::Generic,
            )
        })?
    } else {
        1
    };

    let start_ms = interp.host.clock.now_ms();
    let mut i = count;
    while i > 0 {
        i -= 1;
        interp.charge_step()?;
        let _ = interp.eval_site_body(super::super::eval_site::EvalSite::LoopBody, script)?;
    }
    let elapsed_us = (interp.host.clock.now_ms() - start_ms) * 1000.0;
    // 计数 ≤ 1 = 整数面（Bug 1202178——非分数）；> 1 = 双精度除面。
    let per = if count <= 1 {
        Value::from_int(if count <= 0 { 0 } else { elapsed_us as i64 })
    } else {
        Value::from_float(elapsed_us / count as f64)
    };
    Ok(Value::from_str(&format!(
        "{} microseconds per iteration",
        per.as_str()
    )))
}

#[cfg(not(feature = "std"))]
pub fn cmd_time(_interp: &mut Interp, _args: &[Value]) -> Result<Value> {
    Err(Error::runtime(
        "time requires std feature",
        crate::error::ErrorCode::Generic,
    ))
}

/// `timerate ?-direct? ?-calibrate? ?-overhead double? command ?time ?max-count??`
/// Calibrated timing: runs script repeatedly for at least `duration` ms.
/// 选项/usage/结果格式按 tclCmdMZ.c Tcl_TimeRateObjCmd（f2/X15 普查）。
#[cfg(feature = "std")]
pub fn cmd_timerate(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    const TMR_USAGE: &str = "?-direct? ?-calibrate? ?-overhead double? command ?time ?max-count??";
    // 选项窗口（tclCmdMZ.c:4208-4239）：i+1<objc 才解析；TCL_EXACT；
    // -- 跳过后停。非选项词 break。
    let mut i = 1usize;
    let mut calibrate = false;
    let mut overhead: Option<f64> = None;
    while i + 1 < args.len() {
        let w = args[i].as_str();
        match w {
            "-direct" => i += 1,
            "-calibrate" => {
                calibrate = true;
                i += 1;
            }
            "-overhead" => {
                i += 1;
                // 4224-4226：++i 后 i+1>=objc → usage。
                if i + 1 >= args.len() {
                    return Err(Error::wrong_args_with_usage(
                        "timerate",
                        2,
                        args.len(),
                        TMR_USAGE,
                    ));
                }
                match args[i].as_str().parse::<f64>() {
                    Ok(v) => overhead = Some(v),
                    Err(_) => {
                        return Err(Error::runtime(
                            format!(
                                "expected floating-point number but got \"{}\"",
                                args[i].as_str()
                            ),
                            crate::error::ErrorCode::InvalidOp,
                        ))
                    }
                }
                i += 1;
            }
            "--" => {
                i += 1;
                break;
            }
            _ => break,
        }
    }
    // 4241：i>=objc || i+3<objc → usage。
    if i >= args.len() || i + 3 < args.len() {
        return Err(Error::wrong_args_with_usage(
            "timerate",
            2,
            args.len(),
            TMR_USAGE,
        ));
    }

    let script = &args[i];
    i += 1;
    // time/max-count（tclCmdMZ.c:4249-4263）：maxms 缺省 1000（4373）；
    // max-count ≤0 → 0（即不跑）。oracle 的 GetWideIntFromObj 失败直接
    // 上抛（expected integer but got ...；列表词 = but got a list 形）。
    let wide_int = |v: &Value| -> Result<i64> {
        v.as_int().ok_or_else(|| {
            Error::runtime(
                crate::value::value_report("integer", v.as_str()),
                crate::error::ErrorCode::InvalidOp,
            )
        })
    };
    let duration_ms: u64 = if i < args.len() {
        let v = wide_int(&args[i])?;
        if v < 0 {
            // oracle 负时长：stop=start+负 → 主循环条件 middle>=stop 首轮
            // 即 break——0 次迭代结果。映射为 0。
            0
        } else {
            v as u64
        }
    } else {
        1000
    };
    i += 1;
    let max_count: u64 = if i < args.len() {
        let v = wide_int(&args[i])?;
        if v > 0 {
            v as u64
        } else {
            0
        }
    } else {
        u64::MAX
    };

    // 主循环 = tclCmdMZ.c Tcl_TimeRateObjCmd 的 threshold 面逐语义移植
    // （µs 域；TR_SCALE=100——µs 点击的 10ns 分数）。时间检查按
    // threshold 批（指数探测），单迭代时长增长时 factor 收紧并在预估
    // 时长越剩余预算（0.975 系）时提前收束——cmdMZ-6.13 的 O(n²) 稳定
    // 面。break = 强制收束（threshold=1、maxcnt=0），continue = 继续
    // （cmdMZ-6.8/6.8.1：两态均转常规完成，量测结果照常）。
    const TR_SCALE: u64 = 100;
    const TR_MIN_FACTOR: u64 = 2;
    const TR_MAX_FACTOR: u64 = 50;
    const TR_FACT_SINGLE_ITER: u64 = 25;

    fn now_us_of(interp: &Interp) -> u64 {
        (interp.host.clock.now_ms() * 1000.0) as u64
    }
    let start_us = now_us_of(interp);
    let stop_us = start_us + duration_ms.saturating_mul(1000);
    let mut count: u64 = 0;
    let mut threshold: u64 = 1;
    let mut avg_iter_tm: u64 = 1;
    let mut last_iter_tm: u64 = 1;
    let mut est_iter_tm: f64 = 1.0;
    let mut factor: u64 = 16;
    let mut last_us = start_us;
    let mut last_count: u64 = 0;
    let mut middle_us = start_us;
    let mut done = false;
    let mut maxcnt = max_count;

    if maxcnt > 0 {
        loop {
            // An empty script dispatches nothing, so the per-command budget
            // never saw these iterations (`timerate {} 100000000` outran an
            // armed step budget).
            interp.charge_step()?;
            let r = interp.eval_site_body(super::super::eval_site::EvalSite::LoopBody, script);
            count += 1;
            match r {
                Ok(_) => {}
                Err(e) if e.is_break() => {
                    threshold = 1;
                    maxcnt = 0;
                }
                Err(e) if e.is_continue() => {}
                other => {
                    return other;
                }
            }
            // Don't check time up to threshold.
            threshold -= 1;
            if threshold > 0 {
                continue;
            }
            middle_us = now_us_of(interp);
            if middle_us >= stop_us || count >= maxcnt {
                break;
            }
            // Average iteration time (scaled) in µs fractions.
            threshold = (middle_us - start_us) * TR_SCALE / count;
            if threshold > avg_iter_tm {
                if threshold > avg_iter_tm * 2 {
                    factor *= 2;
                } else {
                    factor += 1;
                }
                if factor > TR_MAX_FACTOR {
                    factor = TR_MAX_FACTOR;
                }
            } else if factor > TR_MIN_FACTOR {
                if threshold < avg_iter_tm / 2 {
                    factor /= 2;
                    if factor < TR_MIN_FACTOR {
                        factor = TR_MIN_FACTOR;
                    }
                } else {
                    factor -= 1;
                }
            }
            if threshold == 0 {
                threshold = 1;
                continue;
            }
            avg_iter_tm = threshold;
            last_count = count - last_count;
            if last_us != start_us && last_count > 0 {
                let last_tm = (middle_us - last_us) * TR_SCALE / last_count;
                est_iter_tm = last_tm as f64
                    / (if last_iter_tm != 0 {
                        last_iter_tm
                    } else {
                        avg_iter_tm
                    }) as f64;
                last_iter_tm = last_tm.max(avg_iter_tm);
            } else {
                last_iter_tm = avg_iter_tm;
            }
            est_iter_tm *= last_iter_tm as f64;
            last_us = middle_us;
            last_count = count;
            threshold = (stop_us.saturating_sub(middle_us)) * TR_SCALE;
            if threshold as f64 / est_iter_tm < 0.975 {
                done = true;
                break;
            }
            threshold = (threshold as f64 / est_iter_tm) as u64;
            if count < 10 || factor >= TR_FACT_SINGLE_ITER {
                threshold = 1;
                continue;
            }
            threshold = threshold / factor + 1;
            if threshold > 100000 {
                threshold = 100000;
            }
            if threshold > maxcnt - count {
                threshold = maxcnt - count;
            }
        }
    }
    let _ = done;

    // 结果 8 元列表（tclCmdMZ.c:4591-4718）：
    //   {us_per_iter µs/# count # rate #/sec net_ms net-ms}
    // count==0：{0 µs/# 0 # 0 #/sec net_ms net-ms}；calibrate 臂标签
    // µs/#-overhead、无尾四元。rate = count*1e6/usec（usec==0 → ++）。
    let elapsed_us = middle_us.saturating_sub(start_us);
    let mut out: Vec<Value>;
    if !calibrate {
        if count == 0 {
            out = vec![
                Value::from_int(0),
                Value::from_str("\u{b5}s/#"),
                Value::from_int(0),
                Value::from_str("#"),
                Value::from_int(0),
                Value::from_str("#/sec"),
            ];
        } else {
            let mut usec = elapsed_us;
            if let Some(ov) = overhead {
                if ov > 0.0 {
                    let cur = (ov * count as f64) as u64;
                    usec = usec.saturating_sub(cur);
                }
            }
            let val = usec / count;
            let per_iter = if val >= 1_000_000 {
                Value::from_int(val as i64)
            } else {
                let digits = if val < 10 {
                    6
                } else if val < 100 {
                    4
                } else if val < 1000 {
                    3
                } else if val < 10000 {
                    2
                } else {
                    1
                };
                Value::from_str(&format!(
                    "{:.*}",
                    digits as usize,
                    usec as f64 / count as f64
                ))
            };
            let mut usec_rate = usec;
            if usec_rate == 0 {
                usec_rate = 1;
            }
            let rate = if count < (i64::MAX as u64) / 1_000_000 {
                let val = count * 1_000_000 / usec_rate;
                if val < 100_000 {
                    let digits = if val < 100 {
                        3
                    } else if val < 1000 {
                        2
                    } else {
                        1
                    };
                    Value::from_str(&format!(
                        "{:.*}",
                        digits as usize,
                        count as f64 * 1_000_000.0 / usec_rate as f64
                    ))
                } else {
                    Value::from_int(val as i64)
                }
            } else {
                Value::from_int((count / usec_rate * 1_000_000) as i64)
            };
            let net_ms = if usec >= 1 {
                Value::from_str(&format!("{:.3}", usec as f64 / 1000.0))
            } else {
                Value::from_int(0)
            };
            out = vec![
                per_iter,
                Value::from_str("\u{b5}s/#"),
                Value::from_int(count as i64),
                Value::from_str("#"),
                rate,
                Value::from_str("#/sec"),
                net_ms,
                Value::from_str("net-ms"),
            ];
        }
    } else {
        // -calibrate 臂（4642-4647）：本轮 overhead = usec/count，
        // 结果 {overhead µs/#-overhead count # rate #/sec net_ms net-ms}？
        // 4645-4647 只 objs[0]/objs[1] 换双元，其余同形。measureOverhead
        // 是进程级静态——rtcl 无跨调用静态（单 interp 语境），此处落
        // 本轮观测值。
        let ov = if count > 0 {
            elapsed_us as f64 / count as f64
        } else {
            0.0
        };
        let mut usec_rate = elapsed_us;
        if usec_rate == 0 {
            usec_rate = 1;
        }
        let rate = if count > 0 {
            Value::from_int((count * 1_000_000 / usec_rate) as i64)
        } else {
            Value::from_int(0)
        };
        out = vec![
            Value::from_str(&format!("{}", ov)),
            Value::from_str("\u{b5}s/#-overhead"),
            Value::from_int(count as i64),
            Value::from_str("#"),
            rate,
            Value::from_str("#/sec"),
            Value::from_int(0),
            Value::from_str("net-ms"),
        ];
    }
    // count==0 且非 calibrate 的尾四元：4696 retRes 在 objs[4] 之后
    // 继续 objs[6]/objs[7]——上面的 0 计数臂只填到 objs[4]。
    if count == 0 && !calibrate {
        let net_ms = if elapsed_us >= 1 {
            Value::from_str(&format!("{:.3}", elapsed_us as f64 / 1000.0))
        } else {
            Value::from_int(0)
        };
        out.push(net_ms);
        out.push(Value::from_str("net-ms"));
    }
    Ok(Value::from_list(&out))
}

#[cfg(not(feature = "std"))]
pub fn cmd_timerate(_interp: &mut Interp, _args: &[Value]) -> Result<Value> {
    Err(Error::runtime(
        "timerate requires std feature",
        crate::error::ErrorCode::Generic,
    ))
}

/// `range ?start? end ?step?`
/// Generate a list of integers. jimtcl extension — like Python's range().
pub fn cmd_range(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let (start, end, step) = match args.len() {
        2 => {
            // range end
            let end = args[1].as_int().ok_or_else(|| {
                Error::runtime("expected integer", crate::error::ErrorCode::Generic)
            })?;
            (0i64, end, 1i64)
        }
        3 => {
            // range start end
            let start = args[1].as_int().ok_or_else(|| {
                Error::runtime("expected integer", crate::error::ErrorCode::Generic)
            })?;
            let end = args[2].as_int().ok_or_else(|| {
                Error::runtime("expected integer", crate::error::ErrorCode::Generic)
            })?;
            let step = if end >= start { 1 } else { -1 };
            (start, end, step)
        }
        4 => {
            // range start end step
            let start = args[1].as_int().ok_or_else(|| {
                Error::runtime("expected integer", crate::error::ErrorCode::Generic)
            })?;
            let end = args[2].as_int().ok_or_else(|| {
                Error::runtime("expected integer", crate::error::ErrorCode::Generic)
            })?;
            let step = args[3].as_int().ok_or_else(|| {
                Error::runtime("expected integer", crate::error::ErrorCode::Generic)
            })?;
            if step == 0 {
                return Err(Error::runtime(
                    "step cannot be zero",
                    crate::error::ErrorCode::Generic,
                ));
            }
            (start, end, step)
        }
        _ => {
            return Err(Error::wrong_args_with_usage(
                "range",
                2,
                args.len(),
                "?start? end ?step?",
            ));
        }
    };

    let mut result = Vec::new();
    let mut i = start;
    if step > 0 {
        while i < end {
            result.push(Value::from_int(i));
            i += step;
        }
    } else {
        while i > end {
            result.push(Value::from_int(i));
            i += step;
        }
    }
    Ok(Value::from_list(&result))
}

/// `loop var ?first? limit ?incr? body` — Numeric for-loop (jimtcl extension).
///
/// Forms:
///   loop var limit body          — var goes from 0 to limit-1, step 1
///   loop var first limit body    — var goes from first to limit-1, step 1
///   loop var first limit incr body — var goes from first towards limit, step incr
pub fn cmd_loop(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let (var, mut i, limit, step) = match args.len() {
        // loop var limit body
        4 => {
            let var = args[1].as_str().to_string();
            let limit = args[2].as_int().ok_or_else(|| {
                Error::runtime(
                    format!("expected integer but got \"{}\"", args[2].as_str()),
                    crate::error::ErrorCode::Generic,
                )
            })?;
            (var, 0i64, limit, 1i64)
        }
        // loop var first limit body
        5 => {
            let var = args[1].as_str().to_string();
            let first = args[2].as_int().ok_or_else(|| {
                Error::runtime(
                    format!("expected integer but got \"{}\"", args[2].as_str()),
                    crate::error::ErrorCode::Generic,
                )
            })?;
            let limit = args[3].as_int().ok_or_else(|| {
                Error::runtime(
                    format!("expected integer but got \"{}\"", args[3].as_str()),
                    crate::error::ErrorCode::Generic,
                )
            })?;
            (var, first, limit, 1i64)
        }
        // loop var first limit incr body
        6 => {
            let var = args[1].as_str().to_string();
            let first = args[2].as_int().ok_or_else(|| {
                Error::runtime(
                    format!("expected integer but got \"{}\"", args[2].as_str()),
                    crate::error::ErrorCode::Generic,
                )
            })?;
            let limit = args[3].as_int().ok_or_else(|| {
                Error::runtime(
                    format!("expected integer but got \"{}\"", args[3].as_str()),
                    crate::error::ErrorCode::Generic,
                )
            })?;
            let step = args[4].as_int().ok_or_else(|| {
                Error::runtime(
                    format!("expected integer but got \"{}\"", args[4].as_str()),
                    crate::error::ErrorCode::Generic,
                )
            })?;
            if step == 0 {
                return Err(Error::runtime(
                    "step cannot be zero",
                    crate::error::ErrorCode::Generic,
                ));
            }
            (var, first, limit, step)
        }
        _ => {
            return Err(Error::wrong_args_with_usage(
                "loop",
                4,
                args.len(),
                "var ?first? limit ?incr? body",
            ));
        }
    };
    let body = &args[args.len() - 1];

    let mut result = Value::empty();

    loop {
        interp.charge_step()?;
        let done = if step > 0 { i >= limit } else { i <= limit };
        if done {
            break;
        }
        interp.set_var(&var, Value::from_int(i))?;
        match interp.eval_site_body(super::super::eval_site::EvalSite::LoopBody, body) {
            Ok(v) => result = v,
            Err(e) => {
                if e.is_break() {
                    if e.loop_level() > 1 {
                        return Err(e.with_decremented_loop_level());
                    }
                    break;
                }
                if e.is_continue() {
                    if e.loop_level() > 1 {
                        return Err(e.with_decremented_loop_level());
                    }
                    i += step;
                    continue;
                }
                return Err(e);
            }
        }
        i += step;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use crate::interp::Interp;

    #[cfg(feature = "ext")]
    #[test]
    fn test_loop_3arg() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        let _ = interp.eval("namespace import ::rtcl::*");
        let r = interp
            .eval("set r {}; loop i 5 { lappend r $i }; set r")
            .unwrap();
        assert_eq!(r.as_str(), "0 1 2 3 4");
    }

    #[cfg(feature = "ext")]
    #[test]
    fn test_loop_4arg() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        let _ = interp.eval("namespace import ::rtcl::*");
        let r = interp
            .eval("set r {}; loop i 2 5 { lappend r $i }; set r")
            .unwrap();
        assert_eq!(r.as_str(), "2 3 4");
    }

    #[cfg(feature = "ext")]
    #[test]
    fn test_loop_5arg() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        let _ = interp.eval("namespace import ::rtcl::*");
        let r = interp
            .eval("set r {}; loop i 0 10 3 { lappend r $i }; set r")
            .unwrap();
        assert_eq!(r.as_str(), "0 3 6 9");
    }

    #[cfg(feature = "ext")]
    #[test]
    fn test_loop_negative_step() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        let _ = interp.eval("namespace import ::rtcl::*");
        let r = interp
            .eval("set r {}; loop i 5 0 -2 { lappend r $i }; set r")
            .unwrap();
        assert_eq!(r.as_str(), "5 3 1");
    }

    #[test]
    fn test_loop_zero_step_error() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        let _ = interp.eval("namespace import ::rtcl::*");
        assert!(interp.eval("loop i 0 10 0 { }").is_err());
    }

    #[cfg(feature = "ext")]
    #[test]
    fn test_loop_break() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        let r = interp
            .eval("set r {}; loop i 10 { if {$i == 3} break; lappend r $i }; set r")
            .unwrap();
        assert_eq!(r.as_str(), "0 1 2");
    }

    #[cfg(feature = "ext")]
    #[test]
    fn test_loop_continue() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        let _ = interp.eval("namespace import ::rtcl::*");
        let r = interp
            .eval("set r {}; loop i 5 { if {$i == 2} continue; lappend r $i }; set r")
            .unwrap();
        assert_eq!(r.as_str(), "0 1 3 4");
    }

    #[cfg(feature = "ext")]
    #[test]
    fn test_loop_empty_body() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        // Should complete without error
        interp.eval("loop i 0 { }").unwrap();
    }

    #[test]
    fn test_loop_wrong_args() {
        let mut interp = Interp::new();
        assert!(interp.eval("loop i").is_err());
        assert!(interp.eval("loop").is_err());
    }

    // -- Tcl 8.6 break/continue semantics --

    #[test]
    fn test_break_no_args() {
        // `break` takes no arguments in Tcl 8.6 (for-3.1).
        let mut interp = Interp::new();
        let e = interp.eval("break foo").unwrap_err();
        assert_eq!(e.to_string(), "wrong # args: should be \"break\"");
        assert!(interp.eval("break 2").is_err());
    }

    #[test]
    fn test_continue_no_args() {
        // `continue` takes no arguments in Tcl 8.6 (for-2.1).
        let mut interp = Interp::new();
        let e = interp.eval("continue foo").unwrap_err();
        assert_eq!(e.to_string(), "wrong # args: should be \"continue\"");
        assert!(interp.eval("continue 2").is_err());
    }

    #[test]
    fn test_break_in_next_script_ends_loop() {
        let mut interp = Interp::new();
        let r = interp
            .eval(
                r#"
            set log {}
            for {set i 0} {$i < 5} {incr i; break} { lappend log $i }
            list [llength $log] $i
        "#,
            )
            .unwrap();
        // one body run (i=0), then incr i → 1 and the loop ends
        assert_eq!(r.as_str(), "1 1");
    }

    #[test]
    fn test_continue_in_next_script_escapes_for() {
        // Tcl's compiled `for` gives the next script no in-loop continue
        // target: the continue escapes to the enclosing loop (for-8.12).
        let mut interp = Interp::new();
        let r = interp
            .eval(
                r#"
            apply {{} {
                for {set k 0} {$k < 3} {incr k} {
                    set j 0
                    for {set i 0} {$i < 5} {incr i;continue} {
                        incr j
                    }
                    incr i
                }
                list $i $j $k
            }}
        "#,
            )
            .unwrap();
        assert_eq!(r.as_str(), "1 1 3");
    }

    #[test]
    fn test_return_level0_in_for_body_is_normal() {
        // `return -level 0` completes as an ordinary command: the body
        // script keeps running past it and the loop keeps iterating
        // (tclsh-probed: trailing commands still execute; tclsh loops
        // forever on `while {1} {return -level 0; puts}`).
        let mut interp = Interp::new();
        let r = interp
            .eval(
                r#"
            proc p {} { for {set i 0} {$i<3} {incr i} { return -level 0 $i } ; list after $i }
            p
        "#,
            )
            .unwrap();
        assert_eq!(r.as_str(), "after 3");
        let r = interp.eval(r#"
            proc q {} { set L {}; for {set i 0} {$i<3} {incr i} { return -level 0 $i; lappend L $i }; set L }
            q
        "#).unwrap();
        assert_eq!(r.as_str(), "0 1 2");
    }

    #[test]
    fn test_foreach_malformed_list_error() {
        // Strict list parsing on both the varlist and the data list
        // (foreach-1.12/1.13).
        let mut interp = Interp::new();
        let r = interp
            .eval(
                r#"
            catch {foreach a {{1 2}3} {}} m
            list $m $::errorCode
        "#,
            )
            .unwrap();
        assert_eq!(
            r.as_str(),
            "{list element in braces followed by \"3\" instead of space} {TCL VALUE LIST JUNK}"
        );
    }

    #[test]
    fn test_foreach_set_array_var_error_info() {
        // Failing to write a loop variable frames the write site
        // (foreach-1.14).
        let mut interp = Interp::new();
        let r = interp
            .eval(
                r#"
            unset -nocomplain a
            set a(0) 44
            catch {foreach a {1 2 3} {}} m
            list $m $::errorCode $::errorInfo
        "#,
            )
            .unwrap();
        assert_eq!(
            r.as_str(),
            "{can't set \"a\": variable is array} {TCL WRITE VARNAME} {can't set \"a\": variable is array\n    (setting foreach loop variable \"a\")\n    invoked from within\n\"foreach a {1 2 3} {}\"}"
        );
    }
}
