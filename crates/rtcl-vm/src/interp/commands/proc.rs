//! Procedure-related commands: proc, eval, uplevel, upvar, global, rename.

use crate::error::{Error, Result};
use crate::interp::{Interp, InvalidationReason, ProcDef, UpvarLink};
use crate::value::Value;

use super::super::Rc;

use super::list::{set_error_code, strict_list, tcl_get_int};

use crate::interp::error_code as ec;
use crate::interp::varmap::FxHashedMap as HashMap;

/// Parse a proc/lambda parameter list into (name, default) pairs.
/// Tcl validates the specifiers at definition time, per parameter, in
/// this order (probed on 8.6.17): too many fields → contains `::` →
/// contains `(` → empty (`a::b(1)` reports "not a simple name", not
/// "array element").
fn parse_param_specs(params: &[Value]) -> Result<Vec<(String, Option<String>)>> {
    let mut specs: Vec<(String, Option<String>)> = Vec::new();
    for param in params {
        let parts = param.as_list().unwrap_or_else(|| vec![param.clone()]);
        if parts.len() > 2 {
            return Err(Error::Msg(format!(
                "too many fields in argument specifier \"{}\"",
                param.as_str()
            )));
        }
        if !parts.is_empty() {
            let name = parts[0].as_str();
            if name.contains("::") {
                return Err(Error::Msg(format!(
                    "formal parameter \"{}\" is not a simple name",
                    name
                )));
            }
            if name.contains('(') {
                return Err(Error::Msg(format!(
                    "formal parameter \"{}\" is an array element",
                    name
                )));
            }
        }
        if parts.is_empty() {
            return Err(Error::Msg("argument with no name".to_string()));
        }
        if parts.len() == 2 {
            specs.push((
                parts[0].as_str().to_string(),
                Some(parts[1].as_str().to_string()),
            ));
        } else {
            specs.push((parts[0].as_str().to_string(), None));
        }
    }
    Ok(specs)
}

/// X15/info-frame（oracle 锚定律 2026-12-07）：命令第 idx 个词的文件绝
/// 对行——词 span 起点前换行数 + 命令基线（X15 词级行增量基线同源）。
/// 词源缺席（None）= None（调用方落命令行近似）。
#[allow(dead_code)]
pub(super) fn word_abs_line(interp: &Interp, idx: usize) -> Option<usize> {
    let span = interp.cur_cmd_word_srcs.get(idx)?;
    let pos = (span.start as usize).min(interp.cur_source.len());
    let base_pos = interp.cur_cmd_base_pos;
    let src_len = interp.cur_source.len();
    let nl = if pos >= base_pos && base_pos <= src_len {
        rtcl_ir::bytecode::count_lines_with_cl(
            &interp.cur_source,
            interp.cur_cl_locs.as_deref(),
            base_pos,
            pos,
        )
    } else {
        rtcl_ir::bytecode::count_lines_with_cl(
            &interp.cur_source,
            interp.cur_cl_locs.as_deref(),
            0,
            pos,
        )
    };
    Some(interp.cur_cmd_base_line + nl)
}

/// X15/info-frame：定义现场的单元文件锚（CmdFrame 栈顶 provenance；顶层
/// = script_name——sourced 文件面）。`Rc<str>`：定义时一次分配。
#[allow(dead_code)]
pub(super) fn cur_unit_file(interp: &Interp) -> Option<Rc<str>> {
    if let Some(cf) = interp.cmd_frames.last() {
        return cf.file.clone();
    }
    if interp.script_name.is_empty() {
        None
    } else {
        Some(Rc::from(interp.script_name.as_str()))
    }
}

/// X15/info-30：info body 的 cooked 渲染（body_braced 帧调用——
/// `\`+`\n`+随缘空白 → 单空格）。
pub(crate) fn cook_body_value(raw: &str) -> String {
    cook_braced_bsnl(raw)
}

/// X15/info-frame（oracle info-30 律 2026-12-08）：braced 词值的
/// cooking——`\`+`\n`+随缘空白 → 单空格（info body 两侧同 len 钉
/// 形）。锚定比较前对词切片内容同灶。
fn cook_braced_bsnl(content: &str) -> String {
    rtcl_parser::cook_braced_bsnl(content)
}

/// TIP #280 provenance for `proc` / `apply` body arguments: resolves source
/// `(file, abs_line)` from the active `Source` `CmdFrame` + literal word span
/// (including `{*}` literal expansion), falling back to `lineLAPtr` if the
/// literal was forwarded through wrapper procs.
pub(super) fn body_provenance(
    interp: &Interp,
    word_idx: usize,
    body_val: &Value,
    total_args: usize,
) -> (Option<Rc<str>>, usize, bool) {
    if let Some(top) = interp.cmd_frames.last() {
        if top.kind == crate::interp::tip280::CmdFrameKind::Source && top.saved_cmd_val.is_none() {
            if let Some((wl, _)) =
                interp.literal_word_line_and_span(word_idx, body_val.as_str(), total_args)
            {
                if let Some(file) = &top.file {
                    return (Some(Rc::clone(file)), top.base_line + wl.max(1) - 1, true);
                }
            }
        }
    }
    if let Some((file, line)) = interp.get_arg_loc(body_val) {
        return (Some(file), line, false);
    }
    (None, 0, false)
}

pub fn cmd_proc(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // 3-arg form: proc name argList body
    // 4-arg form: proc name argList statics body  (jimtcl-compatible
    // extension kept for compatibility; the arity error still quotes
    // tclsh 8.6's standard usage — proc-old-5.1..5.3).
    if args.len() < 4 || args.len() > 5 {
        return Err(Error::wrong_args_with_usage(
            "proc",
            4,
            args.len(),
            "name args body",
        ));
    }

    let raw_name = args[1].as_str();
    // Qualify the proc name if it names a namespace path or we're inside a
    // namespace context — `proc e1::cmd` at global and `namespace eval e1
    // {proc cmd}` must land on the SAME registered key (`::e1::cmd`,
    // tclsh), otherwise redefinition splits into two commands.
    // A trailing `::` run names the empty-tail command of that namespace
    // (`proc ns:: ...` -> key `::ns::`; `proc {}` in ns -> `::ns::`;
    // namespace-old-1.27/2.1/2.2): preserve that empty tail instead of
    // collapsing it away in `normalise`.
    let name =
        if raw_name.contains("::") || interp.syms.borrow().get(interp.current_namespace) != "::" {
            let ns_s = interp
                .syms
                .borrow()
                .get(interp.current_namespace)
                .to_string();
            let joined = if raw_name.starts_with("::") {
                raw_name.to_string()
            } else if ns_s == "::" {
                format!("::{}", raw_name)
            } else {
                format!("{}::{}", ns_s, raw_name)
            };
            let bytes = joined.as_bytes();
            let mut colon_start = bytes.len();
            while colon_start > 0 && bytes[colon_start - 1] == b':' {
                colon_start -= 1;
            }
            let trailing_sep = bytes.len() - colon_start >= 2;
            if trailing_sep {
                let mut norm = super::namespace::normalise(&joined[..colon_start]);
                if norm != "::" {
                    norm.push_str("::");
                }
                norm
            } else {
                super::namespace::normalise(&joined)
            }
        } else {
            raw_name.to_string()
        };

    let (param_arg, statics_arg, body_arg) = if args.len() == 5 {
        // 4-arg form: proc name argList statics body
        (&args[2], Some(&args[3]), &args[4])
    } else {
        // 3-arg form: proc name argList body
        (&args[2], None, &args[3])
    };

    // The argument list is split with Tcl_SplitList: a malformed list
    // (`proc t {a` …) errors at definition time with the list-parse
    // message and `TCL VALUE LIST …` errorCode (proc-old-5.4).
    let params = strict_list(interp, param_arg)?;
    // X15/info-30（oracle 续行律 + TIP #280）：
    // - 直接 braced 字面量且含原始 `\<newline>`：保留 RAW 词内容以计物理行，
    //   并同步切片继承外层 `cur_cl_locs`（`body_braced = true` 供 info body 渲染 cooked）。
    // - 已折叠的外层 braced 体（如 `test -body { proc ... }`）或动态体：取 cooked 文本
    //   并携带 `body_arg.cl_locs()`（由外层 `const_cls` 派生）。
    let body_word_idx = if args.len() == 5 { 4 } else { 3 };
    let (body, body_braced, body_cl): (String, bool, Option<Rc<[u32]>>) = match interp
        .cur_cmd_word_srcs
        .get(body_word_idx)
        .map(|span| (*span, span.slice(&interp.cur_source)))
    {
        Some((span, sl))
            if sl.len() >= 2
                && sl.starts_with('{')
                && sl.ends_with('}')
                && cook_braced_bsnl(&sl[1..sl.len() - 1]) == body_arg.as_str() =>
        {
            let raw_inner = &sl[1..sl.len() - 1];
            let sliced = rtcl_ir::bytecode::slice_cl(
                interp.cur_cl_locs.as_deref(),
                span.start + 1,
                span.end - 1,
            );
            let outer_cl = if sliced.is_empty() {
                None
            } else {
                Some(Rc::from(sliced))
            };
            if raw_inner != body_arg.as_str() {
                (raw_inner.to_string(), true, outer_cl)
            } else {
                (
                    body_arg.as_str().to_string(),
                    false,
                    body_arg.cl_locs().or(outer_cl),
                )
            }
        }
        _ => (body_arg.as_str().to_string(), false, body_arg.cl_locs()),
    };

    // Definition-time parameter errors carry a `(creating proc "name")`
    // frame: pre-seed errorInfo so the harness logs the `proc` command
    // as `invoked from within` (tclsh ERR_ALREADY_LOGGED). Malformed
    // per-argument specifiers also raise
    // `TCL OPERATION PROC FORMALARGUMENTFORMAT` (proc-old-5.5..5.7).
    let defaults = match parse_param_specs(&params) {
        Ok(d) => d,
        Err(e) => {
            if let Error::Msg(_) = &e {
                set_error_code(interp, ec::TCL_OPERATION_PROC_FORMALARGUMENTFORMAT);
            }
            interp.error_state.set_err_info(Some(format!(
                "{}\n    (creating proc \"{}\")",
                e,
                args[1].as_str()
            )));
            return Err(e);
        }
    };

    // Parse statics list: each element is {varName ?initialValue?}
    let mut statics = HashMap::default();
    if let Some(statics_val) = statics_arg {
        let static_list = statics_val.as_list().unwrap_or_default();
        for item in &static_list {
            let parts = item.as_list().unwrap_or_else(|| vec![item.clone()]);
            let var_name = parts[0].as_str().to_string();
            let init_val = if parts.len() >= 2 {
                Value::from_str(parts[1].as_str())
            } else {
                Value::empty()
            };
            statics.insert(var_name, init_val);
        }
    }

    // M3：先扫描当前遮蔽的 Tier1 折叠名再编译——epoch 戳防「编译后」
    // 遮蔽（bump 退役），既有遮蔽在此点名（分派活绑定）。
    // ARCH-TODO F1 boot 快照：预置窗口（复用门内——形状指纹固定）的
    // proc 体编译产物进程级存底/直取——首个 Interp 编译，后续 Interp
    // 按 (参数表, 体文本) 指纹复用同一 Rc<ByteCode>（定义→注册只重放
    // 指针级工作；`compiled` 内容物执行期只读，per-Interp statics 仍
    // 每定义新建——隔离不变）。门外（用户脚本/任何形状漂移）走常规
    // 编译，现状不变。
    let shadows = interp.shadowed_tier1_folds();
    let mathop_folds = interp.mathop_fold_heads();
    let trace_mode = !interp.trace.exec_traces.is_empty();
    let compiled = if body_cl.is_none() && interp.boot_snapshot_eligible() {
        let params_key = super::super::boot_snapshot::proc_params_key(&defaults);
        match super::super::boot_snapshot::proc_body_lookup(&params_key, &body, interp.tier1_epoch)
        {
            Some(code) => Some(code),
            None => {
                let depth = rtcl_parser::CompileDepth {
                    base_levels: interp.num_levels,
                    max_depth: interp.limits.max_call_depth,
                };
                let code = super::super::vm_exec::compile_proc_body_cl(
                    &defaults,
                    &body,
                    interp.tier1_epoch,
                    &shadows,
                    &mathop_folds,
                    trace_mode,
                    None,
                    depth,
                    interp.raw_strings,
                );
                if let Some(code) = &code {
                    super::super::boot_snapshot::proc_body_insert(&params_key, &body, code);
                }
                code
            }
        }
    } else {
        super::super::vm_exec::compile_proc_body_cl(
            &defaults,
            &body,
            interp.tier1_epoch,
            &shadows,
            &mathop_folds,
            trace_mode,
            body_cl.clone(),
            rtcl_parser::CompileDepth {
                base_levels: interp.num_levels,
                max_depth: interp.limits.max_call_depth,
            },
            interp.raw_strings,
        )
    };
    if let Some(code) = &compiled {
        interp.const_pool_insert(code);
        // M4「定义即编译」：JIT 引擎（若注册）就地发射 wasm 模块并缓存
        // （拒绝落负缓存）——首调用零编译延迟。门在钩子运行侧
        // （fallback/epoch/bytecode_applicable 与 Site A 同构）；无钩子
        // 注册时此处零开销（解释器构建零变化）。
        super::super::vm_exec::run_proc_precompile_hook(interp, code);
    }
    let qname: Rc<str> = if name.starts_with("::") {
        Rc::from(name.as_str())
    } else {
        Rc::from(format!("::{}", name))
    };
    let proc_def = ProcDef {
        params: Rc::from(defaults),
        body: Rc::from(body),
        statics: Rc::new(statics),
        compiled,
        // X15/info-frame：定义点锚定（体词字面量 → 文件 + 绝对基线）。
        // 体词下标：3 参形 = 3，4 参形（statics）= 4。
        src_file: None,
        body_base: 0,
        lambda_term: None,
        synthetic_method_param: false,
        body_braced: false,
        src_anchored: false,
        body_cl,
        qualified_name: Some(qname),
    };
    let (src_file, body_base, src_anchored) =
        body_provenance(interp, body_word_idx, body_arg, args.len());
    let proc_def = ProcDef {
        src_file,
        body_base,
        body_braced,
        src_anchored,
        ..proc_def
    };

    // 自删体帧窗口的复活（basic-15.3 钉形；oracle n7/n8 实测）：窗口
    // 内重建的命令名若在 ns 自删时的命令名单上，整个 ns 以**新空表**
    // 归位（exists→1，旧命令不复返），本次定义落进复活后的 ns。名单
    // 外的新名字无此效果（tclsh 只活到体帧退出，ns_eval 出口清扫）。
    let resurrect_ns = interp
        .ns
        .ns_resurrect_cmds
        .iter()
        .find(|(ns, names)| {
            (name.starts_with(&format!("{}::", ns.as_str())) || name.as_str() == ns.as_str())
                && names.contains(&name)
        })
        .map(|(ns, _)| ns.clone());
    if let Some(dead_ns) = resurrect_ns {
        interp.ns.ns_resurrect_cmds.remove(&dead_ns);
        super::namespace::resurrect_deferred_namespace(interp, &dead_ns);
        super::namespace::ensure_namespace(interp, &dead_ns);
    } else if raw_name.contains("::") {
        // Tcl 9.1 `Tcl_ProcObjCmd` (`proc-1.2`): parent namespace specified in
        // proc name must already exist. Only check when `raw_name` itself has
        // `::` (a bare name like `q:` in `proc-1.6` lives in the current ns).
        let parent = super::namespace::parent_ns(&name);
        if parent != "::" && !interp.ns_exists(&parent) {
            return Err(Error::runtime(
                format!("can't create procedure \"{}\": unknown namespace", raw_name),
                crate::error::ErrorCode::NotFound,
            ));
        }
    }

    // 9.1：重定义 = delete+create，且**触发旧命令的 delete trace**
    // （trace-20.3 钉形；8.6 的静默口径作废）。trace 脚本先消费。
    if interp.cmd.entries.contains_key(&name) {
        interp.fire_cmd_traces(&name, &name, "", "delete");
        interp.wipe_cmd_exec_traces(&name);
        if let Some(old) = interp.cmd.proc_get(&name).cloned() {
            interp.purge_proc_artifacts(&old);
        }
    }
    // X5（oracle A3 钉形 2026-12-07）：proc 定义覆写对象/类命令 =
    // 对象连带销毁（类毁 → 实例级联、`namespace which obj1` 归空）——
    // tclsh 命令条目释放触发对象 deleteProc，对象命令不是特权条目。
    // 析构器错误随覆写传播（rtcl oo_rename 的 delete 语义同形）。
    {
        let oo_canon = if name.starts_with("::") {
            name.clone()
        } else {
            format!("::{}", name)
        };
        if interp.oo.obj_contains(oo_canon.as_str()) {
            super::oo::oo_rename(interp, &oo_canon, "")?;
        }
    }
    // A delete trace fired by replacing the old command may have deleted
    // the parent namespace; the replacement proc's registration recreates
    // it (basic-15.2 / Tcl_CreateObjCommand ordering).
    if raw_name.contains("::") {
        let parent = super::namespace::parent_ns(&name);
        if parent != "::" && !interp.ns_exists(&parent) {
            super::namespace::ensure_namespace(interp, &parent);
        }
    }
    // A proc named like an inline-folded Tier1 command (`proc set {...}`)
    // invalidates every compiled body that folded that command.
    interp.invalidate(InvalidationReason::Tier1LeafRenamed { key: &name });
    interp.invalidate(InvalidationReason::TableMutated);
    // X4 定义即替换（tclBasic.c Tcl_CreateObjCommand 释放被覆盖条目——
    // rtcl 原影子模型在 proc 摘除后让内建复活，oracle 无此复活：
    // `proc set {}` + `rename set myset` 后 `set q 5` = invalid（N4.1
    // 带影形）。X4 物理合并后 proc_insert 整条目覆写 = 被遮内建/
    // ensemble/alias 条目定义即摘（旧的三路 remove 被覆写律吸收——
    // 同键恰一条目）。is_none 分岔 = 旧 procs 表记序律（新键入序 =
    // note_new；proc 重定义 = note_reinsert 换位）。
    if interp
        .cmd
        .proc_insert(name.clone(), super::super::Rc::new(proc_def))
        .is_none()
    {
        interp.note_new_command(&name);
    } else {
        interp.cmd.note_reinsert(&name);
    }
    Ok(Value::empty())
}

pub fn cmd_eval(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(Error::wrong_args("eval", 2, args.len()));
    }

    // TIP #280 pure-list fast path (`TclEvalObjEx` / info-37.0): when given a
    // single canonical list (built by `list`/`lrange`/etc.), dispatch its
    // elements directly without stringification or re-parsing — preserves
    // `ValueInner` identity, `line_la` provenance, and `cl_locs` across
    // `eval [list ...]`.
    if args.len() == 2 {
        if let Some(elems) = args[1].canonical_list_elems() {
            if elems.is_empty() {
                return Ok(Value::empty());
            }
            let saved_offset = interp.line_offset;
            interp.line_offset = 0;
            interp.push_pure_list_cmd_frame(args[1].clone());
            let r = dispatch_pure_list_tagged(interp, &elems, "eval");
            interp.pop_cmd_frame();
            interp.line_offset = saved_offset;
            return r;
        }
    }

    let (kind, file, base_line) = if args.len() == 2 {
        interp.resolve_script_provenance(1, &args[1], args.len())
    } else {
        (crate::interp::tip280::CmdFrameKind::Eval, None, 1)
    };
    let saved_offset = interp.line_offset;
    interp.line_offset = 0;
    interp.push_cmd_frame(kind, file, base_line);
    let r = if args.len() == 2 {
        eval_tagged_cl(interp, args[1].as_str(), args[1].cl_locs(), "eval")
    } else {
        let script: String = args[1..]
            .iter()
            .map(|a| a.as_str())
            .collect::<Vec<&str>>()
            .join(" ");
        eval_tagged_cl(interp, &script, None, "eval")
    };
    interp.pop_cmd_frame();
    interp.line_offset = saved_offset;
    r
}

/// Dispatch a canonical-list command for `eval`/`uplevel` with the exact
/// construct exit-frame error semantics of [`eval_tagged_cl`].
fn dispatch_pure_list_tagged(interp: &mut Interp, elems: &[Value], tag: &str) -> Result<Value> {
    let saved_source = std::mem::replace(&mut interp.cur_source, Rc::from(""));
    let saved_text = std::mem::replace(
        &mut interp.cur_cmd_text,
        rtcl_parser::SrcSpan { start: 0, end: 0 },
    );
    let saved_line = std::mem::replace(&mut interp.cur_cmd_line, 1);
    let saved_line_abs = std::mem::replace(&mut interp.cur_cmd_line_abs, 1);
    let saved_srcs = std::mem::replace(
        &mut interp.cur_cmd_word_srcs,
        crate::interp::util::WordSrcs::empty(),
    );
    let r = interp.dispatch_values(elems);
    interp.cur_source = saved_source;
    interp.cur_cmd_text = saved_text;
    interp.cur_cmd_line = saved_line;
    interp.cur_cmd_line_abs = saved_line_abs;
    interp.cur_cmd_word_srcs = saved_srcs;
    if let Err(e) = &r {
        if interp.err_is_error(e) {
            if interp.error_state.info_is_none() {
                let cmd_str = Value::from_list(elems).as_str().to_string();
                interp.error_state.set_err_info(Some(format!(
                    "{}\n    while executing\n\"{}\"",
                    e,
                    crate::interp::eval::tcl_log_excerpt(&cmd_str)
                )));
            }
            // 帧行 = 本脚本自身的最末命令行（cur_cmd_line——嵌套单元
            // 出口已复原到本层；err_line 是最内层失败命令的行，跨 proc
            // 边界泄漏——oracle：`("uplevel" body line 1)`，init-4.x 的
            // unknown trim 依赖此行匹配 $expect）。
            interp.err_exit_frame_at(&format!("\"{}\" body", tag), interp.cur_cmd_line.max(1));
        }
    }
    r
}

/// Evaluate a nested script for `eval`/`uplevel`: a body error gains the
/// construct's exit frame — `("eval" body line N)` (F3) / `("uplevel"
/// body line N)` (N1) — before the enclosing harness names the command.
fn eval_tagged_cl(
    interp: &mut Interp,
    script: &str,
    cl_locs: Option<Rc<[u32]>>,
    tag: &str,
) -> Result<Value> {
    // Tcl_EvalEx parses one command at a time; an early command's output
    // survives a later syntax error.
    let r = interp.eval_site_plain(
        super::super::eval_site::EvalSite::EvalString,
        script,
        cl_locs,
    );
    if let Err(e) = &r {
        if interp.err_is_error(e) {
            if interp.error_state.info_is_none() {
                if let Error::Syntax { .. } = e {
                    // A parse failure inside eval/uplevel has no parsed
                    // command to name: tclsh logs the SCRIPT text itself
                    // as the failing "command", with TclMaxLogLength
                    // truncation (parseOld-10.14).
                    interp.error_state.set_err_info(Some(format!(
                        "{}\n    while executing\n\"{}\"",
                        e,
                        crate::interp::eval::tcl_log_excerpt(script)
                    )));
                }
            }
            interp.err_exit_frame(&format!("\"{}\" body", tag));
        }
    }
    r
}

/// apply lambdaExpr ?arg ...?
/// lambdaExpr is a two-element list: {params body}
pub fn cmd_apply(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(Error::wrong_args_with_usage(
            "apply",
            2,
            args.len(),
            "lambdaExpr ?arg ...?",
        ));
    }

    let lambda = args[1].as_list().ok_or_else(|| {
        Error::runtime(
            format!(
                "can't interpret \"{}\" as a lambda expression",
                args[1].as_str()
            ),
            crate::error::ErrorCode::Generic,
        )
    })?;

    if lambda.len() < 2 || lambda.len() > 3 {
        return Err(Error::runtime(
            format!(
                "can't interpret \"{}\" as a lambda expression",
                args[1].as_str()
            ),
            crate::error::ErrorCode::Generic,
        ));
    }

    let param_list = lambda[0].as_list().unwrap_or_default();
    let body = lambda[1].as_str().to_string();

    // Optional third element: namespace in which the lambda body runs
    // (tclsh: `apply {{args} {body} ::ns}` — must already exist).
    let ns_override = if lambda.len() == 3 {
        let qualified = super::namespace::qualify(
            interp.syms.borrow().get(interp.current_namespace),
            lambda[2].as_str(),
        );
        if !interp.ns_exists(&qualified) {
            super::list::set_error_code(
                interp,
                &ec::lookup_namespace(&crate::value::tcl_quote(&qualified)),
            );
            return Err(Error::runtime(
                format!("namespace \"{}\" not found", qualified),
                crate::error::ErrorCode::NotFound,
            ));
        }
        Some(qualified)
    } else {
        None
    };

    // Build param defaults (same logic as cmd_proc).  Parse errors carry
    // a `(parsing lambda expression "<term>")` frame between the message
    // and the caller's harness frame: pre-seed errorInfo so the harness
    // logs the command as `invoked from within` (tclsh ERR_ALREADY_LOGGED).
    let defaults = match parse_param_specs(&param_list) {
        Ok(d) => d,
        Err(e) => {
            interp.error_state.set_err_info(Some(format!(
                "{}\n    (parsing lambda expression \"{}\")",
                e,
                args[1].as_str()
            )));
            return Err(e);
        }
    };

    // tclsh compiles lambda bodies like proc bodies (a proc-context unit
    // with compiledLocals): inline foreach/lmap, frameless construct-body
    // errors, plain loop-variable writes.  Memoised by the term string —
    // the term IS the lambda's identity — and gated per call by the same
    // epoch/trace checks as proc bodies in `call_proc`.
    // F4 诊断模式：lambda_code_cache 全旁路——每 apply 重新编译
    // （unfused 形由 compile_proc_body 按 vm_diag_mode 取形）。
    let term = args[1].as_str();
    let term_cl = args[1].cl_locs();
    let body_off = rtcl_parser::scan::list_element_byte_span(term, 1)
        .map(|(s, _)| s)
        .unwrap_or(0)
        .min(term.len());
    let body_cl: Option<Rc<[u32]>> = {
        let sliced = rtcl_ir::bytecode::slice_cl(
            term_cl.as_deref(),
            body_off as u32,
            (body_off + body.len()).min(term.len()) as u32,
        );
        if sliced.is_empty() {
            None
        } else {
            Some(Rc::from(sliced))
        }
    };
    let compiled = match if body_cl.is_some() || super::super::vm_exec::vm_diag_mode() {
        None
    } else {
        interp.cc.lambda_code_cache.get(term)
    } {
        Some(c) => Some(Rc::clone(c)),
        None => {
            let shadows = interp.shadowed_tier1_folds_any_ns();
            let mathop_folds = interp.mathop_fold_heads();
            let c = super::super::vm_exec::compile_proc_body_cl(
                &defaults,
                &body,
                interp.tier1_epoch,
                &shadows,
                &mathop_folds,
                !interp.trace.exec_traces.is_empty(),
                body_cl.clone(),
                rtcl_parser::CompileDepth {
                    base_levels: interp.num_levels,
                    max_depth: interp.limits.max_call_depth,
                },
                interp.raw_strings,
            );
            if let Some(code) = &c {
                // F4 诊断模式：编译即用，不驻 lambda_code_cache。
                if body_cl.is_none() && !super::super::vm_exec::vm_diag_mode() {
                    let cost = code.estimated_heap_size() + term.len() * 2 + 64;
                    if interp.cc.lambda_code_cache.len() >= 1024
                        || interp.cc.lambda_code_cache_bytes + cost
                            > crate::interp::LAMBDA_CACHE_BYTE_BUDGET
                    {
                        interp.cc.lambda_code_cache.clear();
                        interp.cc.lambda_code_cache_bytes = 0;
                    }
                    interp.const_pool_insert(code);
                    interp
                        .cc
                        .lambda_code_cache
                        .insert(term.to_string(), Rc::clone(code));
                    interp.cc.lambda_code_cache_bytes += cost;
                }
            }
            c
        }
    };

    // X15/info-frame：apply 帧锚定 + lambda 键原文。词元字面量 → 文件
    // + 绝对基线（body 元素行 = 词元行 + 词元内进位换行）；运行时词元
    // （`apply $lam`）= 未锚 type proc（oracle C 钉形）。
    let (src_file, mut body_base, src_anchored) = body_provenance(interp, 1, &args[1], args.len());
    if src_file.is_some() {
        body_base += rtcl_ir::bytecode::count_lines_with_cl(term, term_cl.as_deref(), 0, body_off);
    }
    let proc_def = ProcDef {
        params: Rc::from(defaults),
        body: Rc::from(body),
        statics: Rc::new(HashMap::default()),
        compiled,
        src_file,
        body_base,
        lambda_term: Some(Rc::from(term)),
        synthetic_method_param: false,
        body_braced: false,
        src_anchored,
        body_cl,
        qualified_name: None,
    };

    // Create args for call_proc: [invokedWord, arg1, arg2, ...].
    // The proc name renders in arity errors as "apply lambdaExpr"
    // (Tcl-compatible); the actual apply invocation word feeds the
    // lambda frame's Tcl_WrongNumArgs rewrite source and info level 0.
    let mut call_args = vec![args[0].clone()];
    for arg in &args[2..] {
        call_args.push(arg.clone());
    }

    // `info level 0` inside the lambda shows `<apply word> {<term>} <args...>`:
    // the term as ONE list element (brace-wrapped) plus the arguments.
    // CALL 条目也取这一渲染（err_log_call 用帧 level0）。
    let mut level0 = vec![args[0].clone(), args[1].clone()];
    level0.extend(args[2..].iter().cloned());
    interp.frame_level0_args = Some(level0);

    let r = interp.call_proc(
        &proc_def,
        &call_args,
        "apply lambdaExpr",
        ns_override.as_deref(),
    );
    if let Err(e) = &r {
        if interp.err_is_error(e) {
            // F5: `(lambda term "{} {boomap}" line N)` — the lambda TERM's
            // value renders in the tag.  tclsh caps THIS frame at 60
            // chars (empirical: for-8.2/for-8.8 both truncate there —
            // a different budget than the 150-char log excerpt).
            let term = args[1].as_str();
            let term: std::borrow::Cow<str> = if term.chars().count() > 60 {
                let mut s: String = term.chars().take(60).collect();
                s.push_str("...");
                s.into()
            } else {
                term.into()
            };
            let tag = format!("lambda term \"{}\"", term);
            interp.err_exit_frame(&tag);
        }
    }
    r
}

/// A parsed `upvar`/`uplevel` level word.  `#N` is absolute (chain index
/// above the global scope), plain integers are relative to the innermost
/// scope.  The original word is kept for `bad level` messages.
enum LevelSpec {
    Rel(i64, String),
    Abs(usize, String),
}

/// A word is a level candidate iff its first char is `#`, `+`, `-` or a
/// digit (tclsh's TclGetLevelFromArg inspects the first byte only:
/// `uplevel .2 {}` runs `.2 {}` as the script).
fn level_shaped(w: &str) -> bool {
    matches!(
        w.as_bytes().first(),
        Some(b'#') | Some(b'+') | Some(b'-') | Some(b'0'..=b'9')
    )
}

/// The stricter shape `upvar` requires at the true global level: `#`
/// (with anything after it), a digit, or a sign followed by a digit.
/// A word that fails this is NOT a level there — `upvar a x y` and
/// `upvar - x y` fall back to pairs at the default level (bad level
/// "1"), while `upvar 0x x y` and `upvar 1.5 x y` error as-typed.
fn level_shaped_global(w: &str) -> bool {
    let b = w.as_bytes();
    match b.first() {
        Some(b'#') => true,
        Some(b'0'..=b'9') => true,
        Some(b'+') | Some(b'-') => matches!(b.get(1), Some(b'0'..=b'9')),
        _ => false,
    }
}

/// Parse a level word with Tcl's integer grammar (`#-1` and `#0.2` fail,
/// `#010` is octal 8, `+2` is relative 2).  Failure yields the word
/// verbatim for the error message.
fn parse_level(spec: &str) -> std::result::Result<LevelSpec, String> {
    if let Some(rest) = spec.strip_prefix('#') {
        return match tcl_get_int(rest) {
            Some(n) if n >= 0 => Ok(LevelSpec::Abs(n as usize, spec.to_string())),
            _ => Err(spec.to_string()),
        };
    }
    match tcl_get_int(spec) {
        Some(n) => Ok(LevelSpec::Rel(n, spec.to_string())),
        None => Err(spec.to_string()),
    }
}

/// Tcl's `bad level` error with its `TCL LOOKUP LEVEL <word>` errorCode.
fn bad_level(interp: &mut Interp, spec: &str) -> Error {
    set_error_code(interp, &ec::lookup_level(&spec));
    Error::Msg(format!("bad level \"{}\"", spec))
}

pub fn cmd_uplevel(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(Error::wrong_args_with_usage(
            "uplevel",
            2,
            args.len(),
            "?level? command ?arg ...?",
        ));
    }

    // The level word is present iff args[1] merely LOOKS like a level —
    // shape only, no arity check (`uplevel .2 {}` executes ".2 {}") —
    // AND parses as one: `0.2`/`1a` fail Tcl's integer grammar →
    // TclObjGetFrame result=0 → the word is a SCRIPT word (apply/proc
    // 内 `uplevel 0.2 {}` → `invalid command name "0.2"`，corpus
    // 4.29/4.31/4.35；global 的隐式层级 1 落到下方 m>scopes_total 的
    // bad level "1"，oracle u2 g-direct 同形)。`#0.2` 等 # 形失败仍
    // 是 as-typed 的 bad level（4.30/4.32/4.34）。
    // oracle TclNRUplevelObjCmd 单参快捷分支（uplevel-8.0）：
    // `!TclHasStringRep(objv[1]) && objc == 2` 且 TclListObjLength>1 →
    // 首参按 script（level 1）处理，**不生成 string rep**。
    let mut has_level = if args.len() == 2 && args[1].list_length_no_string().is_some_and(|n| n > 1)
    {
        false
    } else {
        level_shaped(args[1].as_str())
    };
    let spec = if has_level {
        match parse_level(args[1].as_str()) {
            Ok(s) => s,
            Err(w) if w.starts_with('#') => return Err(bad_level(interp, &w)),
            Err(_) => {
                has_level = false;
                LevelSpec::Rel(1, "1".to_string())
            }
        }
    } else {
        LevelSpec::Rel(1, "1".to_string())
    };
    // fast-tier 跨帧写哨兵：任何 upvar 链接（相对层级≥1 即跨帧；upvar 0
    // 是本帧别名，无跨帧写风险）。
    if !matches!(&spec, LevelSpec::Rel(0, _)) {
        crate::interp::jit_note_cross_frame();
    }
    let script_start = if has_level { 2usize } else { 1usize };

    // tclsh counts every varFrame — proc frames AND open `namespace
    // eval`s — as one level.  Rebuild that chain (bottom→top) from the
    // proc frames' `ns_depth` markers and the live ns-eval stack:
    // [ns evals below frame 0] frame 0 [ns evals between 0 and 1] …
    // X15/B 批：ns 真帧不入计数（帧 + 其 scope 同一层级——原和式
    // 双计，NE-uplevel-lvl 钉形）。
    let scopes_total =
        interp.frames.iter().filter(|f| !f.is_ns_frame).count() + interp.ns.ns_stack.len();
    let (num_to_pop_frames, ns_trim, target_ns, target_is_ns) = match &spec {
        LevelSpec::Abs(n, word) => {
            // `#N` names the absolute Nth scope above the global level
            // (#0 = the global scope itself); past the top: bad level.
            if *n == 0 {
                (interp.frames.len(), 0usize, "::".to_string(), false)
            } else if *n > scopes_total {
                return Err(bad_level(interp, word));
            } else {
                uplevel_resolve(interp, n - 1)
            }
        }
        LevelSpec::Rel(n, word) => {
            // Relative levels count OUT from the innermost scope; past
            // the top: bad level（引原词）。负层级：tclsh
            // TclObjGetFrame 整数形 w<0 → 直接 bad level（引**原词**
            // ——`-0xffffffff` 原样、`[expr -0xffffffff]` 的规范十进制
            // "-4294967295"；corpus 4.17/4.19/4.21/4.23）。
            if *n < 0 {
                return Err(bad_level(interp, word));
            }
            let m = *n as usize;
            if m > scopes_total {
                return Err(bad_level(interp, word));
            }
            let target = scopes_total as isize - m as isize - 1;
            if target < 0 {
                (interp.frames.len(), 0usize, "::".to_string(), false)
            } else {
                uplevel_resolve(interp, target as usize)
            }
        }
    };

    // Range resolution precedes the empty-command arity check
    // (`uplevel 9` at global → bad level, not wrong # args).
    if script_start >= args.len() {
        return Err(Error::wrong_args_with_usage(
            "uplevel",
            2,
            args.len(),
            "?level? command ?arg ...?",
        ));
    }

    let pure_elems = if args.len() - script_start == 1 {
        args[script_start].canonical_list_elems()
    } else {
        None
    };
    let prov = if pure_elems.is_none() && args.len() - script_start == 1 {
        interp.resolve_script_provenance(script_start, &args[script_start], args.len())
    } else {
        (crate::interp::tip280::CmdFrameKind::Eval, None, 1)
    };
    let (script, script_cl) = if pure_elems.is_some() {
        (String::new(), None)
    } else if args.len() - script_start == 1 {
        (
            args[script_start].as_str().to_string(),
            args[script_start].cl_locs(),
        )
    } else {
        (
            args[script_start..]
                .iter()
                .map(|a| a.as_str())
                .collect::<Vec<&str>>()
                .join(" "),
            None,
        )
    };

    // Pop proc frames and trim ns evals down to the target scope, eval,
    // then restore everything.  TIP #280: `phys_call_frame` stays unchanged
    // across `uplevel` (matching Tcl 9.1 `framePtr` vs `varFramePtr`), so
    // the pushed CmdFrame records the caller's proc while hiding its `level`.
    let split_point = interp.frames.len() - num_to_pop_frames;
    let saved_frames: Vec<_> = interp.frames.split_off(split_point);
    // 目标是 ns eval 帧：split_off 保留到目标本体（含）——目标条目
    // 存活（info level / info level 0 可见）；仅其上的 ns eval 随帧弹出。
    let ns_keep = ns_trim + usize::from(target_is_ns);
    let saved_ns_stack: Vec<_> = interp.ns.ns_stack.split_off(ns_keep);
    let saved_ns_fids: Vec<_> = interp.ns.ns_frame_ids.split_off(ns_keep);
    let saved_l0: Vec<_> = interp.ns.ns_level0.split_off(ns_keep);
    let saved_ns = interp.current_namespace;
    interp.current_namespace = interp.syms.borrow_mut().intern(&target_ns);
    if std::env::var_os("RTCL_X12_DBG").is_some() {
        eprintln!(
            "X12DBG uplevel-set ns={} target_ns={}",
            interp.syms.borrow().get(interp.current_namespace),
            target_ns
        );
    }
    // D-3 -errorstack：uplevel 求值期间的错误日志事件记
    // `UP <framePtr.level - varFramePtr.level>`（tclsh Tcl_LogCommandInfo
    // 的 varFramePtr 分支），delta = 弹出的作用域数（proc 帧 + ns eval
    // ——split_off 之前算，saved_ns_stack.len() 即被裁掉的数量）。
    let up_delta = num_to_pop_frames + saved_ns_stack.len();
    if up_delta > 0 {
        // (delta, 帧基)：UP 条目只在 frames.len() == 帧基（当前帧仍是
        // uplevel 帧）时记——uplevel 脚本里调用的 proc 帧记 CALL。
        interp
            .error_state
            .stack
            .push_uplevel((up_delta, interp.frames.len()));
    }
    let saved_offset = interp.line_offset;
    interp.line_offset = 0;
    let result = if let Some(elems) = pure_elems {
        if elems.is_empty() {
            Ok(Value::empty())
        } else {
            interp.push_pure_list_cmd_frame(args[script_start].clone());
            let r = dispatch_pure_list_tagged(interp, &elems, "uplevel");
            interp.pop_cmd_frame();
            r
        }
    } else {
        interp.push_cmd_frame(prov.0, prov.1, prov.2);
        let r = eval_tagged_cl(interp, &script, script_cl, "uplevel");
        interp.pop_cmd_frame();
        r
    };
    interp.line_offset = saved_offset;
    if up_delta > 0 {
        interp.error_state.stack.pop_uplevel();
    }
    interp.current_namespace = saved_ns;
    interp.ns.ns_level0.extend(saved_l0);
    interp.ns.ns_frame_ids.extend(saved_ns_fids);
    interp.ns.ns_stack.extend(saved_ns_stack);
    interp.frames.extend(saved_frames);
    result
}

/// Locate the scope at chain index `target` (bottom→top over interleaved
/// proc frames and open `namespace eval`s): returns the proc-frame split
/// point or the ns-eval stack position plus the scope's namespace.
fn uplevel_resolve(interp: &Interp, target: usize) -> (usize, usize, String, bool) {
    let r = uplevel_resolve_inner(interp, target);
    if std::env::var_os("RTCL_X12_DBG").is_some() {
        eprintln!("X12DBG resolve-ret {:?}", r);
    }
    r
}

fn uplevel_resolve_inner(interp: &Interp, target: usize) -> (usize, usize, String, bool) {
    // X12 三环（oracle 位置链律，2026-12-07 归并走）：链 = 两创建序列表
    // 的归并——ns 作用域（ns_stack 序）与 proc 帧（frames 序）交错，
    // 位置自底向顶 0..。scope si 的位置 = si + (si 前的帧数)；frame fi
    // 的位置 = fi + fi 前的作用域数（= frames[fi].ns_depth——其创建时
    // 已开 ns eval 计数 ✓ 归并不变式自洽）。
    let ns_len = interp.ns.ns_stack.len();
    let mut si = 0usize;
    let mut fi = 0usize;
    let mut pos = 0usize;
    loop {
        // X15/B 批：ns 真帧 = 位置链**透明**（tclsh varFrame ≠ call
        // frame——uplevel 1 自 ns 体出体、NE-uplevel-lvl 0 钉形）；fi
        // 照常物理推进（弹帧计数物理），pos 不进。
        while fi < interp.frames.len() && interp.frames[fi].is_ns_frame {
            fi += 1;
        }
        // 下一占位者：scope si（若其创建序在帧 fi 之前）或帧 fi。
        let take_scope = si < ns_len
            && (fi >= interp.frames.len() || si < interp.frames[fi].ns_depth.min(ns_len).max(si));
        if take_scope {
            if target == pos {
                // 目标 = ns 作用域 si：其上的帧（fi..）全弹，其下作用域
                // 全保留（oracle ln2 钉形：ln2 的 -1 帧 = `type eval
                // line 1 cmd ln2 level 1`——level = 链位 + 1）。
                let ns = interp.ns.ns_stack[si].clone();
                return (interp.frames.len() - fi, si, ns, true);
            }
            si += 1;
            pos += 1;
        } else if fi < interp.frames.len() {
            if target == pos {
                // 目标 = 帧 fi 本体：其下作用域保留、其上帧弹。
                let ns = f_ns_of(interp, fi);
                let ns_trim = interp.frames[fi].ns_depth.min(ns_len);
                return (interp.frames.len() - fi - 1, ns_trim, ns, false);
            }
            fi += 1;
            pos += 1;
        } else {
            break;
        }
    }
    // 全局兜底（链走完未命中——不越界时不应达）。
    (interp.frames.len(), 0, "::".to_string(), false)
}

#[inline]
fn f_ns_of(interp: &Interp, fi: usize) -> String {
    interp
        .frames
        .get(fi)
        .and_then(|f| f.ns.map(|id| interp.syms.borrow().get(id).to_string()))
        .unwrap_or_else(|| "::".to_string())
}
pub fn cmd_upvar(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 3 {
        return Err(Error::wrong_args_with_usage(
            "upvar",
            3,
            args.len(),
            crate::interp::registry::usage("upvar"),
        ));
    }

    // Level-word detection: PARITY decides everywhere — an even argument
    // count nominates args[1] as the level, an odd count makes it the
    // first otherVar (`upvar 0 x` at global is the pair ("0", "x")).  A
    // nominated word parses STRICTLY inside any enclosing scope (`upvar
    // a b c` → bad level "a"); at the TRUE global level (no frames, no
    // ns evals) a word that doesn't look like a level falls back to
    // pairs at the default level instead (`upvar a x y` → bad level
    // "1", but `upvar 0x x y` → bad level "0x").
    let has_level = if args.len().is_multiple_of(2) {
        !interp.frames.is_empty()
            || !interp.ns.ns_stack.is_empty()
            || level_shaped_global(args[1].as_str())
    } else {
        false
    };
    let spec = if has_level {
        match parse_level(args[1].as_str()) {
            Ok(s) => s,
            // `#0.2` 等 # 形失败 → as-typed bad level；非整数词
            // （1a/2.5/0.2/0x）→ TclObjGetFrame result=0：真全局（隐式
            // 层级 1 无效）→ bad level "1"（oracle upvar_levels
            // u12/u13/u15/u30）；帧内 → as-typed（corpus upvar-8.3
            // `proc p1 {upvar a b c}` → bad level "a"）。
            Err(w) if w.starts_with('#') => return Err(bad_level(interp, &w)),
            Err(_) if interp.frames.is_empty() && interp.ns.ns_stack.is_empty() => {
                return Err(bad_level(interp, "1"));
            }
            Err(w) => return Err(bad_level(interp, &w)),
        }
    } else {
        LevelSpec::Rel(1, "1".to_string())
    };
    let start = if has_level { 2usize } else { 1usize };
    if start >= args.len() {
        return Err(Error::wrong_args_with_usage(
            "upvar",
            3,
            args.len(),
            crate::interp::registry::usage("upvar"),
        ));
    }

    // `next` 帧对调用方不可见（tclOO InvokeNext 同层）——层号计数跳过。
    let scopes_total = interp
        .frames
        .iter()
        .filter(|f| !f.level_transparent)
        .count()
        + interp.ns.ns_stack.len();
    let scope: TargetScope = match &spec {
        LevelSpec::Abs(n, word) => {
            if *n == 0 {
                TargetScope::Global
            } else if *n > scopes_total {
                return Err(bad_level(interp, word));
            } else {
                TargetScope::Idx(n - 1)
            }
        }
        LevelSpec::Rel(n, word) => {
            // 负层级直接 bad level（引原词——tclsh TclObjGetFrame 整数
            // 形 w<0 即 -1；upvar_levels u16）。
            if *n < 0 {
                return Err(bad_level(interp, word));
            }
            let m = *n as usize;
            if m > scopes_total {
                return Err(bad_level(interp, word));
            }
            // Level 0 = 当前帧本身（`next` 帧仍是自己的 level 0）。
            if m == 0 {
                TargetScope::Current
            } else {
                let t = scopes_total as isize - m as isize - 1;
                if t < 0 {
                    TargetScope::Bottom
                } else {
                    TargetScope::Idx(t as usize)
                }
            }
        }
    };

    // At the global level (no call frames) upvar still links two
    // variables — the link is an eval-level flat alias (var-3.10:
    // `namespace eval {} { variable bar 0; namespace eval foo { upvar
    // bar bar } }` links foo::bar → bar).  The scope is the innermost one
    // without a proc variable frame — a body called from a proc too
    // (`var_frame_idx`).
    if interp.var_frame_idx().is_none() {
        // The scope the level names: an open body's namespace, the global
        // namespace — or a proc frame below the body.
        let mut proc_target = false;
        let target_ns = match scope {
            TargetScope::Global | TargetScope::Bottom => "::".to_string(),
            TargetScope::Current => interp
                .syms
                .borrow()
                .get(interp.current_namespace)
                .to_string(),
            TargetScope::Idx(k) => match upvar_target(interp, k) {
                UpvarTarget::Frame(_) => {
                    proc_target = true;
                    "::".to_string()
                }
                UpvarTarget::GlobalNs => "::".to_string(),
                UpvarTarget::Ns(ns) => interp.syms.borrow().get(ns).to_string(),
            },
        };
        let mut i = start;
        while i + 1 < args.len() {
            let other_var = args[i].as_str();
            let local_var = args[i + 1].as_str();
            // X6 咽喉（oracle N5 6b 钉形 `upvar 0 foo arr(k2)`）：元素形
            // 本地名统一拒绝（ObjMakeUpvarIdx 首检先于目标查找）。
            check_link_local_name(interp, local_var)?;
            // A link made from a namespace table cannot point at a
            // procedure's variable: the variable dies with the proc's
            // frame and the link would dangle.  A `::`-qualified name
            // is a namespace's variable and links fine.
            if proc_target && !other_var.starts_with("::") {
                set_error_code(interp, ec::TCL_UPVAR_INVERTED);
                return Err(Error::runtime(
                    format!(
                        "bad variable name \"{}\": can't create namespace variable that refers to procedure variable",
                        local_var
                    ),
                    crate::error::ErrorCode::Generic,
                ));
            }
            let target_key = if target_ns == "::" {
                // 根 ns 目标：同帧路径的规范化 + 死父 ns 检查（宿主 ns
                // 按 tclsh 分段——尾 `::` 串 = 空名变量，宿主是 quals
                // 路径本身，旧 rsplit 对 `::t4:::` 算出 `::t4:`）。
                let key = other_var.strip_prefix("::").unwrap_or(other_var);
                let (quals, _) = crate::interp::commands::namespace::split_ns_tail(key);
                if !quals.is_empty() {
                    let parent = crate::interp::commands::namespace::normalise(quals);
                    if parent != "::" && !interp.ns_exists(&parent) {
                        set_error_code(interp, &ec::lookup_varname(&other_var));
                        return Err(Error::runtime(
                            format!(
                                "can't access \"{}\": parent namespace doesn't exist",
                                other_var
                            ),
                            crate::error::ErrorCode::Generic,
                        ));
                    }
                }
                key.to_string()
            } else {
                interp.canonical_global_in(&target_ns, other_var)
            };
            // C1 链接 Var 化：目标查找随链解析至末链 Var（oracle
            // TclObjLookupVar 的链接跟随——链式别名落终极目标、二元环
            // 由此撞 self 检查）。
            let target_key = interp.link_follow(&target_key).unwrap_or(target_key);
            let alias_key = interp.canonical_global(local_var);
            // 别名名不得形似数组元素（oracle TclPtrObjMakeUpvarIdx 的
            // Bug 600812/TIP 184 检查——eval 臂与帧臂同律）。
            if super::super::util::split_array_ref(local_var).is_some() {
                set_error_code(interp, ec::TCL_UPVAR_LOCAL_ELEMENT);
                return Err(Error::runtime(
                    format!(
                        "bad variable name \"{}\": can't create a scalar variable that looks like an array element",
                        local_var
                    ),
                    crate::error::ErrorCode::Generic,
                ));
            }
            // 限定别名名的宿主 ns 必须存在（裸名宿主 = 当前 ns——自删
            // 体窗口在席，不检）。oracle：can't create "deep::al"。
            if let Some(pos) = alias_key.rfind("::") {
                let parent = format!("::{}", &alias_key[..pos]);
                if !interp.ns_exists(&parent) {
                    set_error_code(interp, &ec::lookup_varname(&local_var));
                    return Err(Error::runtime(
                        format!(
                            "can't create \"{}\": parent namespace doesn't exist",
                            local_var
                        ),
                        crate::error::ErrorCode::Generic,
                    ));
                }
            }
            // Same container creation as the frame path: an element link
            // makes the ARRAY exist (`upvar 0 a(e) x` → array exists a).
            if let Some(paren) = target_key.find('(') {
                let base = &target_key[..paren];
                // C1：base 已是 canonical 键——直接落 arena 数组位
                // （[`Interp::mark_array`] 的 check_parent_ns 对无 `::`
                // 前缀的 canonical 键按**相对**名解析——体内误判
                // `::cur::cur` 恒 Err；本键由 target 解析产出，宿主 ns
                // 存在性已由目标臂的父检查背书）。
                if !interp.is_array_semantic(base) && !interp.var_exists(base) {
                    interp.global_mark_array(base, Some(0));
                    // 容器条目落**空值**（oracle：`upvar 0 a(e) x` 后
                    // `info exists a` = 1——mark_array 的 loc_insert 同
                    // 律；只置位无值的条目 info exists 0）。
                    if !interp.global_has(base) {
                        interp.global_insert(base.to_string(), Value::empty());
                    }
                }
            }
            // Level 0 at the global level names the current scope
            // itself: `upvar 0 zz zz` is a self-reference (tclsh
            // 8.6.17).  目标已随链解析（L8 的二元环在此撞出）。
            if target_key == alias_key {
                set_error_code(interp, ec::TCL_UPVAR_SELF);
                return Err(Error::Msg(
                    "can't upvar from variable to itself".to_string(),
                ));
            }
            // 被追踪的别名拒链（oracle TclIsVarTraced——帧臂同款）。
            if interp
                .var_arena
                .root()
                .get(&alias_key)
                .is_some_and(|v| v.trace_set().is_some_and(|s| s.var_linger))
            {
                set_error_code(interp, ec::TCL_UPVAR_TRACED);
                return Err(Error::Msg(format!(
                    "variable \"{}\" has traces: can't use for upvar",
                    local_var
                )));
            }
            // 有值/数组容器在席拒链（oracle：!TclIsVarUndefined →
            // "already exists"——variable 无值声明的 phantom/旧链接静默
            // 转链/换链）。
            if interp
                .var_arena
                .root()
                .get(&alias_key)
                .is_some_and(|v| v.has_value() || v.is_array())
            {
                set_error_code(interp, ec::TCL_UPVAR_EXISTS);
                return Err(Error::Msg(format!(
                    "variable \"{}\" already exists",
                    local_var
                )));
            }
            // The link puts its target in the table, value or not: a
            // write to the bare name inside the body then finds it.
            if target_ns == "::" {
                interp.note_global_key(&target_key);
            }
            // C1：链接落别名条目（Var.link = 目标平键——oracle
            // Var.linkPtr）。同目标 = 静默无操作（set_link false）。
            let target_sym = interp.syms.borrow_mut().intern(target_key.as_str());
            interp.var_arena.root_mut().set_link(&alias_key, target_sym);
            // The top-level slot cache holds detached copies of the
            // unit's globals; an eval-level alias redirects reads and
            // writes of its name, which the slot ops bypass (`set g 0;
            // upvar 0 g q; set q 5` left g at 0). Flush what the slots
            // hold and drop them: nothing later in the unit uses a slot.
            interp.top_flush();
            interp.top_slots = None;
            i += 2;
        }
        return Ok(Value::empty());
    }

    let current_idx = interp.frames.len() - 1;

    // Map the scope to the upvar target over the tclsh varFrame chain
    // (proc frames + open namespace evals, one level each).
    let target: UpvarTarget = match scope {
        TargetScope::Global => UpvarTarget::GlobalNs,
        TargetScope::Bottom => {
            // Fell off every scope: the CALLER's namespace context
            // (var-15.1: `namespace eval test A ...` + `upvar $name`
            // lands in ::test, not the proc's own ns).
            // `next` 透明帧与外层方法同层：调用方 ns 取透明段的基帧。
            let mut base = current_idx;
            while base > 0 && interp.frames[base].level_transparent {
                base -= 1;
            }
            let ns = interp.frames[base].call_ns.unwrap_or(interp.ns_root);
            UpvarTarget::Ns(ns)
        }
        TargetScope::Idx(k) => upvar_target(interp, k),
        TargetScope::Current => UpvarTarget::Frame(current_idx),
    };

    // Create upvar links
    let mut i = start;
    while i + 1 < args.len() {
        let other_var = args[i].as_str().to_string();
        let local_var = args[i + 1].as_str().to_string();
        // X6 咽喉（oracle N5 6b 钉形）：元素形本地名统一拒绝（帧臂
        // 同款——ObjMakeUpvarIdx 首检先于目标查找）。
        check_link_local_name(interp, &local_var)?;

        // Resolve the named variable through any existing upvar links in
        // the target scope, so aliasing an alias lands on the ULTIMATE
        // target (upvar-4.2: p3 aliases p2's alias of p1's local;
        // upvar-8.5: the reverse link closes a cycle onto itself).
        let mut link = match &target {
            UpvarTarget::GlobalNs => {
                // 根 ns 目标键规范化：剥前导 ::——元素形式 a(e) 的下游
                // 写路径按无 :: 的全局键路由（深水探针 DIFF-6：
                // `upvar 0 ::a(e) x` 原落到 "::a(e)" 键，元素写丢失）。
                let key = other_var.strip_prefix("::").unwrap_or(&other_var);
                // 建链目标的宿主 ns 必须存在（tclsh：can't access
                // "::d::v": parent namespace doesn't exist——深水探针
                // DIFF-7：原对已删 ns 静默建链；宿主按 tclsh 分段，
                // 尾 `::` 串 = 空名变量、宿主是 quals 路径）。
                let (quals, _) = crate::interp::commands::namespace::split_ns_tail(key);
                if !quals.is_empty() {
                    let parent = crate::interp::commands::namespace::normalise(quals);
                    if parent != "::" && !interp.ns_exists(&parent) {
                        set_error_code(interp, &ec::lookup_varname(&other_var));
                        return Err(Error::runtime(
                            format!(
                                "can't access \"{}\": parent namespace doesn't exist",
                                other_var
                            ),
                            crate::error::ErrorCode::Generic,
                        ));
                    }
                }
                UpvarLink::Global(interp.syms.borrow_mut().intern(key))
            }
            UpvarTarget::Ns(ns) => {
                let canonical =
                    interp.canonical_global_in(interp.syms.borrow().get(*ns), &other_var);
                UpvarLink::Global(interp.syms.borrow_mut().intern(&canonical))
            }
            UpvarTarget::Frame(fi) => {
                // 帧目标的**根限定**名穿 ns 规则解析（tclsh level-N 帧
                // 的 ::x = 全局变量，不是帧局部字面名——深水探针
                // DIFF-6/7 公共根因：`upvar 0 ::d::v l` 原 Rel(0) 落
                // Frame{var_name: "::d::v"} 静默建帧局部，ns 检查与
                // 元素路由全被绕过）。
                match other_var.strip_prefix("::") {
                    Some(key) => {
                        let (quals, _) = crate::interp::commands::namespace::split_ns_tail(key);
                        if !quals.is_empty() {
                            let parent = crate::interp::commands::namespace::normalise(quals);
                            if parent != "::" && !interp.ns_exists(&parent) {
                                set_error_code(interp, &ec::lookup_varname(&other_var));
                                return Err(Error::runtime(
                                    format!(
                                        "can't access \"{}\": parent namespace doesn't exist",
                                        other_var
                                    ),
                                    crate::error::ErrorCode::Generic,
                                ));
                            }
                        }
                        UpvarLink::Global(interp.syms.borrow_mut().intern(key))
                    }
                    None => {
                        // tclsh 律（TclObjLookupVar 帧语境，X6/N5.4 修复
                        // 2026-12-07）：含 :: 的 otherVar 恒为**命名空间
                        // 变量**——按目标帧的命名空间相对解析（proc 帧
                        // ns = 定义 ns），绝不作 compiledLocal 字面名。
                        // oracle 钉形：`upvar 0 ns::v y`（level 0 = 当前
                        // 帧）链 ::ns::v——原形落 Frame 字面名，链接静默
                        // 失效（写落死帧、读回旧值）。
                        if other_var.contains("::") {
                            let frame_ns = interp
                                .frames
                                .get(*fi)
                                .and_then(|f| f.ns)
                                .map(|id| interp.syms.borrow().get(id).to_string())
                                .unwrap_or_else(|| "::".to_string());
                            let canonical = interp.canonical_global_in(&frame_ns, &other_var);
                            let (quals, _) =
                                crate::interp::commands::namespace::split_ns_tail(&other_var);
                            if !quals.is_empty() {
                                let parent = crate::interp::commands::namespace::normalise(quals);
                                if parent != "::" && !interp.ns_exists(&parent) {
                                    set_error_code(interp, &ec::lookup_varname(&other_var));
                                    return Err(Error::runtime(
                                        format!(
                                            "can't access \"{}\": parent namespace doesn't exist",
                                            other_var
                                        ),
                                        crate::error::ErrorCode::Generic,
                                    ));
                                }
                            }
                            UpvarLink::Global(interp.syms.borrow_mut().intern(&canonical))
                        } else {
                            // 数元素形基的帧内链接解析：`Opt(-tmpdir)` 的基
                            // `Opt` 若是帧 upvar（`variable Option` 链接），
                            // 目标 = 该全局数组的元素（oracle 9.1 tcltest
                            // Option 机制钉形：upvar 0 Opt(-tmpdir) 的链接
                            // 目标 = ::tcltest::Opt(-tmpdir)，非帧局部）。
                            let element_base_global: Option<String> = if other_var.contains('(') {
                                crate::interp::util::split_array_ref(&other_var)
                                    .and_then(|(base, _)| {
                                        let base_sym = interp.syms.borrow_mut().intern(base);
                                        interp.frames.get(*fi).and_then(|f| f.upvars.get(&base_sym))
                                    })
                                    .and_then(|l| match l {
                                        UpvarLink::Global(g) => {
                                            Some(interp.syms.borrow().get(*g).to_string())
                                        }
                                        _ => None,
                                    })
                            } else {
                                None
                            };
                            if let Some(gbase) = element_base_global {
                                let open = other_var.find('(').unwrap();
                                let close = other_var.len() - 1;
                                let gkey = format!("{}({})", gbase, &other_var[open + 1..close]);
                                UpvarLink::Global(interp.syms.borrow_mut().intern(&gkey))
                            } else {
                                UpvarLink::Frame {
                                    frame_index: *fi,
                                    var_name: interp.syms.borrow_mut().intern(&other_var),
                                }
                            }
                        }
                    }
                }
            }
        };
        for _ in 0..=interp.frames.len() {
            let next = match &link {
                UpvarLink::Frame {
                    frame_index,
                    var_name,
                } => interp
                    .frames
                    .get(*frame_index)
                    .and_then(|f| f.upvars.get(var_name))
                    .cloned(),
                UpvarLink::Global(_) | UpvarLink::Dead { .. } => None,
            };
            match next {
                Some(l) => link = l,
                None => break,
            }
        }

        // A frame-target link must land in the target's name-keyed store
        // (slot cells and upvar links do not alias): degrade the target
        // frame when the linked name sits in its slot table.
        if let UpvarLink::Frame {
            frame_index,
            var_name,
        } = &link
        {
            let vn = interp.syms.borrow().get(*var_name).to_string();
            interp.degrade_frame_local(*frame_index, &vn);
            // tclsh ObjMakeUpvar 的 otherVar 帧内解析（createPart1/2=1）：
            // 元素形的基缺**帧局部**容器时建占位数组——容器存在、元素
            // 未定义（S2 钉形：`upvar 0 nosuch(1) foo` → array exists
            // nosuch=1、read foo=no such variable）；基是帧局部**标量**
            // 则建链即报 `can't access "x(1)": variable isn't array`
            // （S1 钉形）；全局同名不顶替（S3：链落帧局部占位）。宿主
            // unset 后别名转 dangling（deaden_element_links → Dead），
            // 写报 element in deleted array（var-1.17/trv_p11 ③④）。
            let vn_c = interp.syms.borrow().get(*var_name).to_string();
            if let Some(paren) = vn_c.find('(') {
                let base = vn_c[..paren].to_string();
                if let Some(f) = interp.frames.get_mut(*frame_index) {
                    // D1 步骤 2：在席/数组基位走帧 vt 咽喉（debug 双
                    // 读对拍）。占位（flag-only 数组基）入日志——
                    // 日志 ⊇ vt 条目不变式恢复（array_elements 的
                    // 快径守卫 log.len == 活条目数在占位在场时不再
                    // 误判；重放的 in_table 过滤按有值域把占位滤
                    // 出——列举输出不变）。
                    if super::super::vars::frame_local_contains(f, &base)
                        && !super::super::vars::frame_local_is_array(f, &base)
                    {
                        set_error_code(interp, &ec::lookup_varname(&base));
                        return Err(Error::runtime(
                            format!("can't access \"{}\": variable isn't array", other_var),
                            crate::error::ErrorCode::Generic,
                        ));
                    }
                    if !super::super::vars::frame_local_is_array(f, &base) {
                        super::super::vars::frame_local_mark_array(f, &base);
                        super::super::vars::frame_log_link(f, &base);
                    }
                }
            }
        }

        // Self-reference, direct or through a link chain.
        if let UpvarLink::Frame {
            frame_index,
            var_name,
        } = &link
        {
            if *frame_index == current_idx && interp.syms.borrow().get(*var_name) == local_var {
                set_error_code(interp, ec::TCL_UPVAR_SELF);
                return Err(Error::Msg(
                    "can't upvar from variable to itself".to_string(),
                ));
            }
        }

        // A traced variable can't be turned into an alias (upvar-8.7).
        // Whole-var traces only: an element trace (`trace add variable
        // a(1) ...`) marks `a` as an existing array instead, so the
        // exists check below reports it (probed on 8.6.17).
        // D1 步骤 4：被追踪的帧局部 = 帧 vt 条目上的 TraceSet（注册面
        // 建 host——含摘净后的 lingering 空集，键形 contains_key 逐字同
        // ——「摘净后仍拦」是基线钉形）。
        if interp.frames[current_idx]
            .vt
            .get(local_var.as_str())
            .is_some_and(|v| v.trace_set().is_some_and(|s| s.var_linger))
        {
            set_error_code(interp, ec::TCL_UPVAR_TRACED);
            return Err(Error::Msg(format!(
                "variable \"{}\" has traces: can't use for upvar",
                local_var
            )));
        }

        // An existing local that is not itself an alias blocks the link;
        // replacing an existing alias is silent (upvar-6.1 re-links `x`
        // once per loop iteration).  Existence spans every store: the
        // name-keyed map, an array container, and a defined slot (a
        // `set x` before `global x` errors, tclsh TclPtrObjMakeUpvarIdx
        // "variable already exists" — an undefined slot links fine).
        // Checked BEFORE the link aliases the slot, so the error leaves
        // the variable as it was.  The alias name leaves the slot model
        // after the check (links and slot cells don't alias) —
        // link-only aliasing: the frame's other slots keep their
        // compiled fast path, and this frame's own reads/writes of the
        // alias re-resolve through the upvar guards.
        let local_sym = interp.syms.borrow_mut().intern(local_var.as_str());
        let has_link = interp.frames[current_idx].upvars.contains_key(&local_sym);
        if !has_link
            && (super::super::vars::frame_local_contains(&interp.frames[current_idx], &local_var)
                || super::super::vars::frame_local_is_array(
                    &interp.frames[current_idx],
                    &local_var,
                )
                || interp.frames[current_idx].slot_value(&local_var).is_some())
        {
            set_error_code(interp, ec::TCL_UPVAR_EXISTS);
            return Err(Error::Msg(format!(
                "variable \"{}\" already exists",
                local_var
            )));
        }
        if let UpvarLink::Global(gname) = &link {
            // The global has an entry from now on, value or not.
            let gname_owned = interp.syms.borrow().get(*gname).to_string();
            interp.note_global_key(&gname_owned);
        }
        interp.degrade_frame_link(current_idx, &local_var, &link);

        // C1 链接 Var 化（2026-12-06）：`variable` 声明名的 upvar 重链
        // = **帧级**替换（oracle 语义 ②——proc 级链接不触碰 ns 变量本
        // 体：`variable w; upvar 0 g w` 后绝对名 ::ns::w 不跟随（M15
        // 钉形）。6100403e 的全局别名改写面随六张旁表退役——ns 变量
        // 在 arena 是独立条
        // 目，帧链接覆写不使其「悬空」。tcltest Option 机制的写穿面在
        // **eval 级**（ns 变量本体转链，语义 ①——var_link_matrix s3）。

        interp.frames[current_idx]
            .upvars
            .insert(local_sym, link.clone());
        // Linking to an ELEMENT of a missing array still creates the
        // array container (not the element) in tclsh (probed:
        // `upvar 0 a(e) x` → `array exists a` = 1, `info exists x` = 0).
        // X7（upvar-8.8 cleanup 钉形 2026-12-07）：容器落点 = 链接目标
        // 的宿主域——Global 链恒全局（原 mark_array 经 resolve_loc 从
        // proc 帧落 Frame，帧亡容器丢，cleanup `unset x` no-such）。
        if let UpvarLink::Global(gname) = &link {
            let gname_s = interp.syms.borrow().get(*gname).to_string();
            if let Some(paren) = super::super::util::find_paren(&gname_s) {
                let base = gname_s[..paren].to_string();
                if !interp.is_array_semantic(&base) && !interp.var_exists(&base) {
                    interp.global_mark_array(&base, None);
                    interp.note_global_key(&base);
                    interp.global_insert(base.clone(), Value::empty());
                }
            }
        }
        // Frame 元素链接同面（in-proc `upvar 0 b(k) y`：upvar 0 = 当前
        // 层，链接落 Frame 域——base 数组化此前只盖 Global 面，tclsh
        // 安装即建基：info exists b=1 + info locals 列 b）。
        if let UpvarLink::Frame {
            frame_index,
            var_name,
        } = &link
        {
            let vn_a = interp.syms.borrow().get(*var_name).to_string();
            if let Some(paren) = super::super::util::find_paren(&vn_a) {
                interp.mark_frame_array_base(*frame_index, &vn_a[..paren]);
            }
        }
        // The linked name is in the proc's variable table (tclsh `info
        // vars` lists it): mirror the current value of the ULTIMATE
        // target when one exists; reads/writes still go through the
        // link.
        let mirror: Option<Value> = match &link {
            // D1 步骤 1：读经 arena。
            UpvarLink::Global(gname) => {
                interp.global_get(interp.syms.borrow().get(*gname)).cloned()
            }
            // D1 步骤 2：帧目标值读走 vt（frame_local_get）。
            UpvarLink::Frame {
                frame_index,
                var_name,
            } => interp
                .frames
                .get(*frame_index)
                .and_then(|f| {
                    super::super::vars::frame_local_get(f, interp.syms.borrow().get(*var_name))
                })
                .cloned(),
            UpvarLink::Dead { .. } => None,
        };
        if let Some(v) = mirror {
            super::super::vars::frame_local_insert(
                &mut interp.frames[current_idx],
                local_var.clone(),
                v,
            );
        } else {
            // D1 步骤 2：种子摘除走 vt（全量）。
            super::super::vars::frame_local_remove(&mut interp.frames[current_idx], &local_var);
            // Nothing to mirror, but the link is a frame-table entry all
            // the same (tclsh: `upvar #0 alsomissing y; info vars` lists
            // y): log its creation for the hash-order replay.
            super::super::vars::frame_log_link(&mut interp.frames[current_idx], &local_var);
        }
        i += 2;
    }

    Ok(Value::empty())
}

/// Which scope an `upvar` level names at the top of the chain.
enum TargetScope {
    /// Fell off every scope: the caller's namespace context inside a
    /// proc, the true global namespace at eval level.
    Bottom,
    /// The true global namespace (`upvar #0`).
    Global,
    /// A scope-chain index (bottom→top over frames + ns evals).
    Idx(usize),
    /// The current frame itself (`upvar 0`).
    Current,
}

/// Which scope an `upvar` level names.
enum UpvarTarget {
    /// The true global namespace (`upvar #0`, fell off everything).
    GlobalNs,
    /// An open `namespace eval`'s (or fallen-off caller's) variable table.
    Ns(perf_guard::SymId),
    /// A proc frame by absolute index.
    Frame(usize),
}

/// Map a scope-chain index (bottom→top) to its upvar target.
fn upvar_target(interp: &mut Interp, target: usize) -> UpvarTarget {
    let mut idx = target;
    for (i, f) in interp.frames.iter().enumerate() {
        if f.level_transparent {
            continue;
        }
        let below = f.ns_depth.min(interp.ns.ns_stack.len());
        if idx < below {
            return UpvarTarget::Ns(
                interp
                    .syms
                    .borrow_mut()
                    .intern(interp.ns.ns_stack[idx].as_str()),
            );
        }
        idx -= below;
        if idx == 0 {
            return UpvarTarget::Frame(i);
        }
        idx -= 1;
    }
    if idx < interp.ns.ns_stack.len() {
        UpvarTarget::Ns(
            interp
                .syms
                .borrow_mut()
                .intern(interp.ns.ns_stack[idx].as_str()),
        )
    } else {
        UpvarTarget::GlobalNs
    }
}

/// X6 变量链接统一咽喉的**本地名合法性单源**（tclVar.c:4670-4688
/// TclPtrObjMakeUpvarIdx 律）：链接的本地名不可元素形（含 "(" 且以 ")"
/// 收尾——TIP 184 Bug 600812：形似数组引用的标量不可达）。`global` /
/// `upvar` 创建链接全走本检查；oracle 钉形 `global arr(k)` /
/// `upvar 0 foo arr(k2)` → `bad variable name "…": can't create a
/// scalar variable that looks like an array element`（TCL UPVAR
/// LOCAL_ELEMENT）。`variable` 命令自带定义面检查（Tcl_VariableObjCmd
/// "can't define"形——namespace.rs）不入本咽喉。
pub(crate) fn check_link_local_name(interp: &mut Interp, local: &str) -> Result<()> {
    if local.contains('(') && local.ends_with(')') {
        crate::interp::commands::list::set_error_code(interp, ec::TCL_UPVAR_LOCAL_ELEMENT);
        return Err(Error::runtime(
            format!(
                "bad variable name \"{local}\": can't create a scalar variable that looks like an array element"
            ),
            crate::error::ErrorCode::Generic,
        ));
    }
    Ok(())
}

pub fn cmd_global(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        // Bare `global` is a no-op (var-6.5, var-6.6).
        return Ok(Value::empty());
    }

    // At global level, global is a no-op — inside a `namespace eval`
    // body as well, called from a proc or not.
    if interp.var_frame_idx().is_none() {
        return Ok(Value::empty());
    }

    let current_idx = interp.frames.len() - 1;
    // fast-tier 哨兵：global 链接到全局帧（proc 深度>0 时必跨帧）。
    if interp.frames.len() > 1 {
        crate::interp::jit_note_cross_frame();
    }

    for arg in &args[1..] {
        let name = arg.as_str();
        // The local alias is the tail after the last `::` run
        // (`global a::b` binds `b` — tclsh), `ns::` binds the empty name.
        let local = super::namespace::split_var_tail(name).to_string();
        // X6 咽喉（oracle N5.1-5.3 钉形）：元素形本地名 = 统一拒绝
        // （TclPtrObjMakeUpvarIdx 律——`global arr(k)` 曾穿到
        // frame_elem_insert 的 array-host expect 上 panic）。
        check_link_local_name(interp, &local)?;
        // Every `global` name resolves against the TRUE global namespace:
        // `::`-qualified targets normalise exactly like `set` does (colon
        // runs collapse, a trailing run survives — var-6.3's
        // `global ::test_ns_var::test_ns_nested::` links the empty-named
        // variable), plain names are verbatim.
        let target = crate::interp::Interp::global_key(name).unwrap_or_else(|| name.to_string());
        // The alias name leaves the slot model (links and slot cells
        // don't alias); link-only aliasing keeps the frame's other slots
        // on their compiled fast path — the frame's own ops on the name
        // re-resolve through the upvar guards, the way tclsh's linked
        // compiledLocal does.
        let glink = UpvarLink::Global(interp.syms.borrow_mut().intern(target.as_str()));
        // A defined local (map entry, array container, or a defined
        // slot — the compiler registers `global` names as locals, so a
        // preceding `set x` lands in the slot) blocks the link, exactly
        // like `upvar` (tclsh TclPtrObjMakeUpvarIdx "variable already
        // exists").  Checked before the alias touches the slot.
        let local_sym = interp.syms.borrow_mut().intern(local.as_str());
        let has_link = interp.frames[current_idx].upvars.contains_key(&local_sym);
        if !has_link
            && (super::super::vars::frame_local_contains(&interp.frames[current_idx], &local)
                || super::super::vars::frame_local_is_array(&interp.frames[current_idx], &local)
                || interp.frames[current_idx].slot_value(&local).is_some())
        {
            set_error_code(interp, ec::TCL_UPVAR_EXISTS);
            return Err(Error::Msg(format!("variable \"{}\" already exists", local)));
        }
        // The global has an entry from now on, value or not.
        interp.note_global_key(&target);
        interp.degrade_frame_link(current_idx, &local, &glink);
        interp.frames[current_idx].upvars.insert(local_sym, glink);
        interp.shadow_prelink_var(current_idx, &local);
        // The linked name lives in the proc's variable table (tclsh's
        // `info vars` lists it) — mirror the current value when one
        // exists; reads/writes still go through the link.  With no
        // value to mirror the link is still a table entry: log its
        // creation so the hash-order replay lists it (tclsh:
        // `global nosuch; info vars` lists nosuch).
        // D1 步骤 1：读经 arena。
        match interp.global_get(&target) {
            Some(v) => {
                let v = v.clone();
                super::super::vars::frame_local_insert(
                    &mut interp.frames[current_idx],
                    local.clone(),
                    v,
                );
            }
            None => {
                super::super::vars::frame_log_link(&mut interp.frames[current_idx], &local);
            }
        }
    }

    Ok(Value::empty())
}

pub fn cmd_rename(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 3 {
        return Err(Error::wrong_args_with_usage(
            "rename",
            3,
            args.len(),
            crate::interp::registry::usage("rename"),
        ));
    }

    let old_name = args[1].as_str().to_string();
    let new_name = args[2].as_str().to_string();

    // Materialise a virtual lazy `::oo::ObjN::my` before command lookup so
    // `rename [info object namespace o]::my newname` (oo-1.20) works
    // identically to eager registration.
    super::oo::materialize_virtual_my(interp, &old_name);
    super::oo::materialize_virtual_myclass(interp, &old_name);

    // Command names resolve through the same fallback chain dispatch uses:
    // exact, namespace-qualified, then `::`-prefixed (tclsh: `rename
    // nb::pp nb::qq` finds the proc registered as `::nb::pp`).
    let old_key = resolve_command_key(interp, &old_name).ok_or_else(|| {
        // tclsh: can't rename "name": command doesn't exist
        super::list::set_error_code(interp, &ec::lookup_command(&old_name));
        Error::runtime(
            format!(
                "can't {} \"{}\": command doesn't exist",
                if new_name.is_empty() {
                    "delete"
                } else {
                    "rename"
                },
                old_name
            ),
            crate::error::ErrorCode::NotFound,
        )
    })?;
    let new_key = if new_name.is_empty() {
        String::new()
    } else if new_name.contains("::") || interp.syms.borrow().get(interp.current_namespace) != "::"
    {
        // Namespace-qualified targets store fully-qualified, exactly like
        // `proc` definition does (basic-18.6: `rename q test_ns_basic::p`
        // must land on the key the ns-first dispatch — and the namespace
        // deletion sweep — looks up: ::test_ns_basic::p).
        super::namespace::qualify(
            interp.syms.borrow().get(interp.current_namespace),
            &new_name,
        )
    } else {
        new_name.clone()
    };

    // Renaming into a namespace creates it, including intermediates
    // (tclsh probed: `rename q deep::nest::p` → `namespace exists
    // deep::nest` = 1).
    if !new_key.is_empty() && new_key.contains("::") {
        let cut = new_key.rfind("::").unwrap();
        let ns = if cut == 0 { "::" } else { &new_key[..cut] };
        interp.ensure_ns_path(ns);
    }

    // 目标已存在 = 报错（tclBasic.c:3179——oracle `can't rename to
    // "gg": command already exists`，N4.2/4.4 钉形 X4）；同名自迁
    // （rename x x）静默 no-op。
    if !new_key.is_empty() && new_key != old_key {
        if interp.cmd.entries.contains_key(&new_key) || interp.aliases.contains_key(&new_key) {
            super::list::set_error_code(interp, ec::TCL_COMMAND_EXISTS);
            return Err(Error::runtime(
                format!("can't rename to \"{}\": command already exists", new_name),
                crate::error::ErrorCode::Generic,
            ));
        }
    }

    // Command traces fire BEFORE the rename/delete (tclsh TclRenameCommand):
    // the callback sees the command still in place and may itself rename or
    // delete it (trace-20.8/20.9/20.10).  Names are fully qualified.
    let fire_key = old_key.clone();
    let display_old = super::namespace::qualify("::", &old_key);
    let display_new = if new_key.is_empty() {
        String::new()
    } else {
        super::namespace::qualify("::", &new_key)
    };
    if !new_key.is_empty() {
        interp.fire_cmd_traces(&fire_key, &display_old, &display_new, "rename");
        // 回调已把源命令改名/删除：本次 rename 无事可做（trace-20.9/20.10）。
        if !interp.cmd.entries.contains_key(&old_key) {
            return Ok(Value::empty());
        }
    }

    // A rename touching a Tier1-named command — either end — invalidates
    // compiled bodies (the old binding's fold may now be shadowed, or a
    // shadow just went away; the bump only costs those bodies the VM).
    interp.invalidate(InvalidationReason::Tier1LeafRenamed { key: &old_key });
    if !new_key.is_empty() {
        interp.invalidate(InvalidationReason::Tier1LeafRenamed { key: &new_key });
    }
    // The rename moves entries across every resolution table (commands,
    // procs, ensembles, import aliases) — age the resolution cache out.
    interp.invalidate(InvalidationReason::TableMutated);

    // OO objects/classes（D-42①②）：命令注册在 builtins 表，但 oo 侧
    // 状态（objects/classes/creation_order/引用边）必须随键迁移——空
    // 新名 = destroy（析构器照跑）。必须在 builtins 通用路径之前拦截。
    let oo_old = if old_key.starts_with("::") {
        old_key.clone()
    } else {
        format!("::{}", old_key)
    };
    if interp.oo.obj_contains(oo_old.as_str()) {
        super::oo::oo_rename(interp, &old_key, &new_key)?;
        finish_cmd_rename(interp, &old_key, &new_key);
        return Ok(Value::empty());
    }

    // Coroutine records（内存审计 2026-11-20 A7 面）：resume 命令与
    // 挂起 record 同生命周期——tclsh 语义：rename away = 协程删除
    // （record/帧/冻结链释放，深度单元归还）；rename 新名 = record
    // 随键平移（新名可续，tclsh 实测钉形）。此前两条路径都不触碰
    // `interp.coro.coroutines`——挂起 record 成孤儿（可脚本化无界增长，
    // 帧链+冻结字节码滞留）且新名 resume 失效。必须在 builtins 通用
    // 路径之前拦截（resume 命令注册在 commands 表）。
    let is_coro_resume = interp
        .cmd
        .builtin_get(&old_key)
        .map(|f| {
            core::ptr::fn_addr_eq(
                f,
                super::coro::cmd_coro_resume as crate::command::CommandFunc,
            )
        })
        .unwrap_or(false);
    if is_coro_resume {
        let record_key = [
            old_key.clone(),
            format!("::{}", old_key.trim_start_matches("::")),
            super::namespace::qualify(
                interp.syms.borrow().get(interp.current_namespace),
                &old_name,
            ),
        ]
        .into_iter()
        .find(|k| interp.coro.coroutines.contains_key(k));
        if let Some(record_key) = record_key {
            if new_key.is_empty() {
                super::coro::destroy_record(interp, &record_key);
            } else {
                let new_record_key = super::namespace::qualify(
                    interp.syms.borrow().get(interp.current_namespace),
                    &new_name,
                );
                if let Some(rec) = interp.coro.coroutines.remove(&record_key) {
                    interp.coro.coroutines.insert(new_record_key.clone(), rec);
                }
                // X4：resume 命令条目的表搬移走 cmd_mutate 单咽喉。
                interp.cmd_mutate(&old_key, &new_key)?;
            }
            finish_cmd_rename(interp, &old_key, &new_key);
            return Ok(Value::empty());
        }
    }

    // X4 facet 尊重（N4.1）：解析面命名**当前可见**的条目——proc 遮
    // 蔽内建时 rename 动 proc（oracle：myset = proc、set 复原为内建）。
    // 各臂按条目 facet 命中走；表搬移段统一走 cmd_mutate 单咽喉
    // （unlink 源 → 占位律 link 目标 → tier1 双端 → 世代老化 → 序漏
    // 斗），facet 连带面（alias 绑定/oo 状态/zlib 流/categories/meta/
    // alias 级联/trace）留本臂。
    let facet = super::namespace::command_facet_of(interp, &old_key);
    if let Some(super::namespace::CmdFacet::Builtin) = facet {
        // Rename in builtins。绑定平移先行（X4：条目尚未离表——
        // rename_bound 失败时表无净变化，旧代码的摘除回滚面随之退役）。
        let func = interp
            .cmd
            .builtin_get(&old_key)
            .expect("facet 分岔后条目在席");
        // `interp alias` 创建的是 alias_dispatch 内建：删除 trace 必须在
        // 别名定义/命令条目尚在席时触发（导入别名在回调内仍可经
        // token 调用——namespace-57.0）。
        if new_key.is_empty()
            && std::ptr::fn_addr_eq(
                func,
                super::introspect::alias_dispatch as crate::command::CommandFunc,
            )
        {
            let display = super::namespace::qualify("::", &old_key);
            interp.fire_cmd_traces(&old_key, &display, "", "delete");
        }
        if let Err(e) = super::interp_cmd::rename_bound(interp, &old_key, &new_key, func) {
            return Err(e);
        }
        // Zlib stream commands carry state in `interp.zlib.zlib_streams` keyed by
        // qualified command name — move/delete with `rename` (`info-40.14`).
        let zold = if interp.zlib.zlib_streams.contains_key(&old_key) {
            Some(old_key.clone())
        } else {
            let q = super::namespace::qualify(
                interp.syms.borrow().get(interp.current_namespace),
                &old_name,
            );
            interp.zlib.zlib_streams.contains_key(&q).then_some(q)
        };
        if let Some(zk) = zold {
            if let Some(state) = interp.zlib.zlib_streams.remove(&zk) {
                if !new_key.is_empty() {
                    let znew = super::namespace::qualify(
                        interp.syms.borrow().get(interp.current_namespace),
                        &new_name,
                    );
                    interp.zlib.zlib_streams.insert(znew, state);
                }
            }
        }
        let my_owner = interp
            .oo
            .my_commands
            .remove(&old_key)
            .or_else(|| interp.oo.my_commands.remove(&oo_old));
        let myclass_owner = interp
            .oo
            .myclass_commands
            .remove(&old_key)
            .or_else(|| interp.oo.myclass_commands.remove(&oo_old));
        if my_owner.is_some() || myclass_owner.is_some() {
            interp.oo.has_renamed_my = true;
        }
        if new_key.is_empty() {
            if let Some(owner) = &my_owner {
                super::oo::cleanup_linked_cmds(interp, owner);
            }
        }
        let cat = interp.command_categories.remove(&old_key);
        let meta = interp.command_meta.remove(&old_key);
        interp.cmd_mutate(&old_key, &new_key)?;
        if !new_key.is_empty() {
            let canon_new = if new_key.starts_with("::") {
                new_key.clone()
            } else {
                format!("::{}", new_key)
            };
            if let Some(owner) = my_owner {
                interp.oo.my_commands.insert(canon_new.clone(), owner);
            }
            if let Some(owner) = myclass_owner {
                interp.oo.myclass_commands.insert(canon_new, owner);
            }
            if let Some(c) = cat {
                interp.command_categories.insert(new_key.clone(), c);
            }
            if let Some(m) = meta {
                interp.command_meta.insert(new_key.clone(), m);
            }
        }
        finish_cmd_rename(interp, &old_key, &new_key);
        return Ok(Value::empty());
    }

    // Rename in procs（cmd_mutate 承载 qualified_name 重写 / 删除侧
    // purge_proc_artifacts——载荷随条目走）。
    if let Some(super::namespace::CmdFacet::Proc) = facet {
        interp.cmd_mutate(&old_key, &new_key)?;
        move_alias_origins(interp, &old_key, &new_key);
        finish_cmd_rename(interp, &old_key, &new_key);
        return Ok(Value::empty());
    }

    // Rename a namespace ensemble command
    if let Some(super::namespace::CmdFacet::Ensemble) = facet {
        interp.cmd_mutate(&old_key, &new_key)?;
        move_alias_origins(interp, &old_key, &new_key);
        finish_cmd_rename(interp, &old_key, &new_key);
        return Ok(Value::empty());
    }

    // Rename an import alias: the alias entry itself moves (the origin
    // keeps its key; alias-table keys are always fully qualified).
    if let Some(super::namespace::CmdFacet::Alias) = facet {
        let new_alias_key = if new_key.is_empty() {
            String::new()
        } else if new_key.starts_with("::") {
            new_key.clone()
        } else {
            format!("::{}", new_key)
        };
        if new_alias_key.is_empty() {
            // 别名删除：delete trace 在命令/依赖重导入仍可达时触发
            // （tclsh 的 alias 命令 token 在 trace 期间仍可经导入别名
            // 调用——namespace-57.0）。
            let display = super::namespace::qualify("::", &old_key);
            interp.fire_cmd_traces(&old_key, &display, "", "delete");
            interp.cmd_mutate(&old_key, &new_alias_key)?;
        } else {
            interp.cmd_mutate(&old_key, &new_alias_key)?;
            finish_cmd_rename(interp, &old_key, &new_alias_key);
        }
        if !new_alias_key.is_empty() {
            // Aliases imported *from* this alias track the origin command,
            // not its name, so they follow the rename.
            let moved: Vec<String> = interp
                .cmd
                .alias_iter()
                .filter(|(_, o)| o.as_str() == old_key)
                .map(|(a, _)| a.clone())
                .collect();
            for dep in moved {
                if interp
                    .cmd
                    .alias_insert(dep.clone(), new_alias_key.clone())
                    .is_none()
                {
                    interp.note_new_command(&dep);
                }
            }
        } else {
            // Deleting the alias deletes its dependent re-imports too
            // (namespace-old-9.18).
            move_alias_origins(interp, &old_key, "");
        }
        return Ok(Value::empty());
    }

    // tclsh: can't rename "name": command doesn't exist
    super::list::set_error_code(
        interp,
        &ec::lookup_command(&crate::value::tcl_quote(&old_name)),
    );
    Err(Error::runtime(
        format!("can't rename \"{}\": command doesn't exist", old_name),
        crate::error::ErrorCode::NotFound,
    ))
}

/// Post-rename bookkeeping shared by the builtin and proc paths: rename
/// traces already fired before the operation, so only the registration
/// moves; delete traces fire once the command is unlinked (callback
/// errors are background errors and never fail the rename).
fn finish_cmd_rename(interp: &mut Interp, old_key: &str, new_key: &str) {
    // Rename traces fired before the operation and only the registration
    // moves with the command; delete traces fire after the command is
    // unlinked (a callback that renames it cannot resurrect a name:
    // trace-20.12), consuming the registration.
    if new_key.is_empty() {
        let display = super::namespace::qualify("::", old_key);
        interp.fire_cmd_traces(old_key, &display, "", "delete");
    } else {
        interp.rekey_cmd_traces(old_key, new_key);
    }
}

/// Import aliases follow renames of their origin (tclsh 48.2: renaming
/// `foo::bar` keeps the imported `bar` dispatching).
pub(crate) fn move_alias_origins(interp: &mut Interp, old_key: &str, new_key: &str) {
    if old_key == new_key {
        return;
    }
    if new_key.is_empty() {
        // Deleting the origin deletes the imported alias with it (48.2:
        // `rename foo::bar2 {}` → exist spong = 0) — and transitively,
        // aliases imported *from* that alias (namespace-old-9.18:
        // renaming `test_ns_import::cmd1` {} removes the global `::cmd1`
        // and `test_ns_import_use::cmd1` re-imports of it).
        let mut removed_keys: Vec<String> = vec![old_key.to_string()];
        loop {
            let doomed: Vec<String> = interp
                .cmd
                .alias_iter()
                .filter(|(_, origin)| removed_keys.iter().any(|k| origin == &k))
                .map(|(a, _)| a.clone())
                .collect();
            if doomed.is_empty() {
                break;
            }
            for alias in &doomed {
                interp.cmd.alias_remove(alias);
                removed_keys.push(alias.clone());
            }
        }
        // 统一表序（§5 step-2）：级联摘除的别名同走注销漏斗。
        for alias in &removed_keys {
            interp.note_delete_command(alias);
        }
    } else {
        let moved: Vec<String> = interp
            .cmd
            .alias_iter()
            .filter(|(_, origin)| origin.as_str() == old_key)
            .map(|(a, _)| a.clone())
            .collect();
        for alias in moved {
            if interp
                .cmd
                .alias_insert(alias.clone(), new_key.to_string())
                .is_none()
            {
                interp.note_new_command(&alias);
            }
        }
    }
    // An ensemble renaming onto/away from an alias-resolved key is handled
    // by find_ensemble_key's alias chain at dispatch time.
}

/// Resolve a command name to its registered key, mirroring dispatch's
/// fallback chain (namespace-qualified → exact → `::`-prefixed).
pub(crate) fn resolve_command_key(interp: &Interp, name: &str) -> Option<String> {
    // §5 step-1（2026-12-06）：委托公共核（臂序单源——原形含独立
    // 的 qualified/bare/path/::foo/colon-runs/::pp/ensembles/alias
    // 八臂，其中 path 臂曾插位 bare 之后——双存在案 oracle 钉形
    // `rename p q`（全局 p + ::z::p + path ::z）应迁 ::z::p，rtcl
    // 曾错拿全局版）。键按注册原形（::set → 裸 "set"——rename 的
    // 键消费契约）。
    super::namespace::resolve_command_common(interp, name).map(|(key, _facet)| key)
}

#[cfg(test)]
mod tests {
    use crate::interp::Interp;

    #[test]
    fn test_proc_statics_counter() {
        let mut interp = Interp::new();
        interp
            .eval("proc counter {} {{count 0}} { incr count; return $count }")
            .unwrap();
        assert_eq!(interp.eval("counter").unwrap().as_str(), "1");
        assert_eq!(interp.eval("counter").unwrap().as_str(), "2");
        assert_eq!(interp.eval("counter").unwrap().as_str(), "3");
    }

    #[test]
    fn test_proc_statics_multiple() {
        let mut interp = Interp::new();
        interp.eval("proc accum {val} {{sum 0} {n 0}} { incr n; set sum [expr {$sum + $val}]; return \"$sum $n\" }").unwrap();
        assert_eq!(interp.eval("accum 10").unwrap().as_str(), "10 1");
        assert_eq!(interp.eval("accum 20").unwrap().as_str(), "30 2");
        assert_eq!(interp.eval("accum 5").unwrap().as_str(), "35 3");
    }

    #[test]
    fn test_proc_statics_default_empty() {
        let mut interp = Interp::new();
        // Static with no initial value defaults to empty string
        interp
            .eval("proc setter {} {x} { if {$x eq {}} { set x hello }; return $x }")
            .unwrap();
        assert_eq!(interp.eval("setter").unwrap().as_str(), "hello");
        assert_eq!(interp.eval("setter").unwrap().as_str(), "hello");
    }

    #[test]
    fn test_proc_statics_persists_across_calls() {
        let mut interp = Interp::new();
        interp
            .eval("proc tracker {} {{items {}}} { append items x; return $items }")
            .unwrap();
        assert_eq!(interp.eval("tracker").unwrap().as_str(), "x");
        assert_eq!(interp.eval("tracker").unwrap().as_str(), "xx");
        assert_eq!(interp.eval("tracker").unwrap().as_str(), "xxx");
    }

    #[test]
    fn test_proc_statics_with_args() {
        let mut interp = Interp::new();
        interp
            .eval(
                "proc add_to {val} {{total 0}} { set total [expr {$total + $val}]; return $total }",
            )
            .unwrap();
        assert_eq!(interp.eval("add_to 5").unwrap().as_str(), "5");
        assert_eq!(interp.eval("add_to 3").unwrap().as_str(), "8");
        assert_eq!(interp.eval("add_to 2").unwrap().as_str(), "10");
    }

    #[test]
    fn test_proc_no_statics_unchanged() {
        // Standard 3-arg proc still works
        let mut interp = Interp::new();
        interp.eval("proc double {x} { expr {$x * 2} }").unwrap();
        assert_eq!(interp.eval("double 5").unwrap().as_str(), "10");
    }

    #[test]
    fn test_info_statics_shows_values() {
        let mut interp = Interp::new();
        interp
            .eval("proc counter {} {{count 0}} { incr count; return $count }")
            .unwrap();
        interp.eval("counter").unwrap();
        interp.eval("counter").unwrap();
        let r = interp.eval("info statics counter").unwrap();
        assert_eq!(r.as_str(), "count 2");
    }

    #[test]
    fn test_args_variable_roundtrips_quote_and_brace_words() {
        // tclsh：`$args` 持有规范 Tcl list，元素按 TclScanElement 规则
        // 加引号后可被 lassign/lindex 无损重解析。此前手写 join 只有
        // 空白词加 {}，行级 JSON 一类词即碎。
        let mut interp = Interp::new();
        interp
            .eval(r#"proc peek {sub args} { lassign $args path value; list [llength $args] $sub $path $value }"#)
            .unwrap();
        assert_eq!(
            interp
                .eval(r#"peek set /pods/42 {"name":"pod-42","status":"Running"}"#)
                .unwrap()
                .as_str(),
            r#"2 set /pods/42 {"name":"pod-42","status":"Running"}"#
        );
        // display 形式与 tclsh 一致：[list a {…}] 规范化保留引号包装，
        // `$args` 同一形式（可再往返）。注意 args 不含已绑定的 sub。
        let d = interp
            .eval(r#"proc disp {sub args} { return $args }; disp set /pods/42 {"name":"x","y"}"#)
            .unwrap();
        assert_eq!(d.as_str(), r#"/pods/42 {"name":"x","y"}"#);
        assert_eq!(
            interp
                .eval(r#"set d [list a {"name":"x","y"}]; set d"#)
                .unwrap()
                .as_str(),
            r#"a {"name":"x","y"}"#
        );
    }
}

#[cfg(test)]
mod apply_rename_tests {
    use crate::interp::Interp;

    // -- apply lambdaExpr shapes (tclsh 8.6.17) --

    #[test]
    fn test_apply_non_lambda_message() {
        let mut interp = Interp::new();
        let e = interp.eval("apply xx").unwrap_err().to_string();
        assert_eq!(e, "can't interpret \"xx\" as a lambda expression");
    }

    #[test]
    fn test_apply_one_element_lambda_message() {
        let mut interp = Interp::new();
        let e = interp.eval("apply {x}").unwrap_err().to_string();
        assert_eq!(e, "can't interpret \"x\" as a lambda expression");
    }

    #[test]
    fn test_apply_four_element_lambda_message() {
        let mut interp = Interp::new();
        let e = interp
            .eval(r#"apply {{a} {set a} ::NN extra} 1"#)
            .unwrap_err()
            .to_string();
        assert_eq!(
            e,
            "can't interpret \"{a} {set a} ::NN extra\" as a lambda expression"
        );
    }

    // -- apply namespace element --

    #[test]
    fn test_apply_runs_in_named_namespace() {
        let mut interp = Interp::new();
        assert_eq!(
            interp
                .eval("namespace eval NN10 {}; apply {{} {namespace current} ::NN10}")
                .unwrap()
                .as_str(),
            "::NN10"
        );
        // relative name qualifies against the current namespace
        assert_eq!(
            interp
                .eval("namespace eval NN13 {}; apply {{} {namespace current} NN13}")
                .unwrap()
                .as_str(),
            "::NN13"
        );
    }

    #[test]
    fn test_apply_ns_resolves_procs_of_that_ns() {
        let mut interp = Interp::new();
        assert_eq!(
            interp
                .eval("namespace eval NN11 {proc helper {} {return H}}; apply {{} {helper} ::NN11}")
                .unwrap()
                .as_str(),
            "H"
        );
    }

    #[test]
    fn test_apply_ns_must_exist() {
        let mut interp = Interp::new();
        let e = interp
            .eval(r#"apply [list x {set x 1} ::NONEXIST::FOR::SURE] x"#)
            .unwrap_err()
            .to_string();
        assert_eq!(e, "namespace \"::NONEXIST::FOR::SURE\" not found");
        let e2 = interp
            .eval("apply {{a} {set a} NOPE} 1")
            .unwrap_err()
            .to_string();
        assert_eq!(e2, "namespace \"::NOPE\" not found");
    }

    // -- rename of namespace-qualified procs --

    #[test]
    fn test_rename_qualified_proc() {
        // tclsh: rename test_ns_basic::p test_ns_basic::q works
        let mut interp = Interp::new();
        assert_eq!(
            interp
                .eval("namespace eval nb {proc pp {} {return 1}}; rename nb::pp nb::qq; nb::qq")
                .unwrap()
                .as_str(),
            "1"
        );
    }

    #[test]
    fn test_rename_qualified_delete() {
        let mut interp = Interp::new();
        let r = interp
            .eval(
                "namespace eval nb2 {proc pp {} {return 1}}; rename nb2::pp {}; info procs nb2::*",
            )
            .unwrap()
            .as_str()
            .to_string();
        assert_eq!(r, "");
    }

    #[test]
    fn test_rename_missing_message() {
        // tclsh: can't rename "name": command doesn't exist
        let mut interp = Interp::new();
        let e = interp
            .eval("catch {rename nosuch::cmd other} m; set m")
            .unwrap()
            .as_str()
            .to_string();
        assert_eq!(e, "can't rename \"nosuch::cmd\": command doesn't exist");
    }
}
