//! Procedure-related commands: proc, eval, uplevel, upvar, global, rename.

use super::super::vars;
use super::compat::{bail, eq_arity, err, fail, min_arity, range_arity, ret_if, when};
use super::io::{check, continue_if, ok_if};
use crate::error::{Error, Result};
use crate::interp::eval_site::EvalSite;
use crate::interp::tip280::CmdFrameKind;
use crate::interp::{Interp, InvalidationReason, ProcDef, UpvarLink};
use crate::value::Value;

use super::super::Rc;

use super::list::{set_error_code, strict_list, tcl_get_int};

use crate::interp::error_code as ec;
use crate::interp::varmap::FxHashedMap as HashMap;

fn sym_text(interp: &Interp, id: perf_guard::SymId) -> String {
    interp.sym_str(id)
}
fn intern_sym(interp: &mut Interp, s: &str) -> perf_guard::SymId {
    interp.sym_intern(s)
}
fn coded_msg(interp: &mut Interp, code: &str, msg: impl Into<String>) -> Error {
    set_error_code(interp, code);
    Error::Msg(msg.into())
}
fn upvar_self_err(interp: &mut Interp) -> Error {
    coded_msg(
        interp,
        ec::TCL_UPVAR_SELF,
        "can't upvar from variable to itself",
    )
}
fn upvar_traced_err(interp: &mut Interp, local: &str) -> Error {
    coded_msg(
        interp,
        ec::TCL_UPVAR_TRACED,
        format!("variable \"{local}\" has traces: can't use for upvar"),
    )
}
fn upvar_exists_err(interp: &mut Interp, local: &str) -> Error {
    coded_msg(
        interp,
        ec::TCL_UPVAR_EXISTS,
        format!("variable \"{local}\" already exists"),
    )
}

/// Parse a proc/lambda parameter list into (name, default) pairs.
/// Tcl validates the specifiers at definition time, per parameter, in
/// this order (probed on 8.6.17): too many fields → contains `::` →
/// contains `(` → empty (`a::b(1)` reports "not a simple name", not
/// "array element").
fn parse_param_specs(params: &[Value]) -> Result<Vec<(String, Option<String>)>> {
    let mut specs = Vec::new();
    for param in params {
        let parts = param.as_list().unwrap_or_else(|| vec![param.clone()]);
        if parts.len() > 2 {
            let msg = format!(
                "too many fields in argument specifier \"{}\"",
                param.as_str()
            );
            return Err(Error::Msg(msg));
        }
        let Some(first) = parts.first() else {
            return Err(Error::Msg("argument with no name".to_string()));
        };
        let name = first.as_str();
        if name.contains("::") {
            return Err(Error::Msg(format!(
                "formal parameter \"{name}\" is not a simple name"
            )));
        }
        if name.contains('(') {
            return Err(Error::Msg(format!(
                "formal parameter \"{name}\" is an array element"
            )));
        }
        specs.push((
            name.to_string(),
            parts.get(1).map(|v| v.as_str().to_string()),
        ));
    }
    Ok(specs)
}

/// X15/info-30：info body 的 cooked 渲染（body_braced 帧调用——
/// `\`+`\n`+随缘空白 → 单空格）。
pub fn cook_body_value(raw: &str) -> String {
    cook_braced_bsnl(raw)
}
/// X15/info-frame（oracle info-30 律）：braced 词值 cooking。
fn cook_braced_bsnl(content: &str) -> String {
    rtcl_parser::cook_braced_bsnl(content)
}

/// TIP #280 provenance for `proc` / `apply` body arguments: resolves source
/// `(file, abs_line)` from the active `Source` `CmdFrame` + literal word span
/// (including `{*}` literal expansion), falling back to `lineLAPtr` if the
/// literal was forwarded through wrapper procs.
pub fn body_provenance(
    interp: &Interp,
    word_idx: usize,
    body_val: &Value,
    total_args: usize,
) -> (Option<Rc<str>>, usize, bool) {
    if let Some(top) = interp.cmd_frames.last() {
        if top.kind == CmdFrameKind::Source && top.saved_cmd_val.is_none() {
            if let Some((wl, _)) =
                interp.literal_word_line_and_span(word_idx, body_val.as_str(), total_args)
            {
                if let Some(file) = &top.file {
                    return (Some(Rc::clone(file)), top.base_line + wl.max(1) - 1, true);
                }
            }
        }
    }
    when!(let Some((file, line)) = interp.get_arg_loc(body_val), return (Some(file), line, false));
    (None, 0, false)
}

fn compile_body_cl(
    interp: &mut Interp,
    defaults: &[(String, Option<String>)],
    body: &str,
    shadows: &[String],
    cl: Option<Rc<[u32]>>,
    kind: rtcl_ir::UnitKind,
) -> Option<Rc<rtcl_parser::ByteCode>> {
    let mathop_folds = interp.mathop_fold_heads();
    super::super::vm_exec::compile_proc_body_cl(
        defaults,
        body,
        interp.tier1_epoch,
        shadows,
        &mathop_folds,
        !interp.debug.exec_traces.is_empty(),
        cl,
        rtcl_parser::CompileDepth {
            base_levels: interp.num_levels,
            max_depth: interp.limits.max_call_depth,
        },
        interp.raw_strings,
        kind,
        &*interp,
    )
}

pub fn cmd_proc(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // 3-arg form: proc name argList body
    // 4-arg form: proc name argList statics body  (jimtcl-compatible
    // extension kept for compatibility; the arity error still quotes
    // tclsh 8.6's standard usage — proc-old-5.1..5.3).
    range_arity!(args, "proc", 4, 5, "name args body");

    let raw_name = args[1].as_str();
    crate::interp::extensions::autoload_for_qualified_arg(interp, raw_name)?;
    // Qualify the proc name if it names a namespace path or we're inside a
    // namespace context — `proc e1::cmd` at global and `namespace eval e1
    // {proc cmd}` must land on the SAME registered key (`::e1::cmd`,
    // tclsh), otherwise redefinition splits into two commands.
    // A trailing `::` run names the empty-tail command of that namespace
    // (`proc ns:: ...` -> key `::ns::`; `proc {}` in ns -> `::ns::`;
    // namespace-old-1.27/2.1/2.2): preserve that empty tail instead of
    // collapsing it away in `normalise`.
    let ns_s = sym_text(interp, interp.current_namespace);
    let name = if !raw_name.contains("::") && ns_s == "::" {
        raw_name.to_string()
    } else {
        let joined = if raw_name.starts_with("::") {
            raw_name.to_string()
        } else if ns_s == "::" {
            format!("::{raw_name}")
        } else {
            format!("{ns_s}::{raw_name}")
        };
        let cut = joined.trim_end_matches(':').len();
        let trailing = joined.len() - cut >= 2;
        let head = if trailing { &joined[..cut] } else { &joined };
        let mut norm = super::namespace::normalise(head);
        when!(trailing && norm != "::", norm.push_str("::"));
        norm
    };
    let param_arg = &args[2];
    let (statics_arg, body_arg) = if args.len() == 5 {
        // 4-arg form: proc name argList statics body
        (Some(&args[3]), &args[4])
    } else {
        // 3-arg form: proc name argList body
        (None, &args[3])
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
    let body_word_idx = args.len() - 1;
    let mut body = body_arg.as_str().to_string();
    let mut body_braced = false;
    let mut body_cl = body_arg.cl_locs();
    if let Some((span, sl)) = interp
        .cur_cmd_word_srcs
        .get(body_word_idx)
        .map(|span| (*span, span.slice(&interp.cur_source)))
    {
        let inner = sl.strip_prefix('{').and_then(|s| s.strip_suffix('}'));
        if let Some(raw_inner) = inner.filter(|s| cook_braced_bsnl(s) == body_arg.as_str()) {
            let sliced = rtcl_ir::bytecode::slice_cl(
                interp.cur_cl_locs.as_deref(),
                span.start + 1,
                span.end - 1,
            );
            let outer_cl = (!sliced.is_empty()).then(|| Rc::from(sliced));
            if raw_inner != body_arg.as_str() {
                body = raw_inner.to_string();
                body_braced = true;
                body_cl = outer_cl;
            } else {
                body_cl = body_cl.or(outer_cl);
            }
        }
    }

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
        for item in &statics_val.as_list().unwrap_or_default() {
            let parts = item.as_list().unwrap_or_else(|| vec![item.clone()]);
            let init = parts
                .get(1)
                .map_or_else(Value::empty, |v| Value::from_str(v.as_str()));
            statics.insert(parts[0].as_str().to_string(), init);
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
    let compiled = if body_cl.is_none() && interp.boot_snapshot_eligible() {
        let params_key = super::super::boot_snapshot::proc_params_key(&defaults);
        if let Some(code) =
            super::super::boot_snapshot::proc_body_lookup(&params_key, &body, interp.tier1_epoch)
        {
            Some(code)
        } else {
            let code = compile_body_cl(
                interp,
                &defaults,
                &body,
                &shadows,
                None,
                rtcl_ir::UnitKind::ProcBody,
            );
            if let Some(code) = &code {
                super::super::boot_snapshot::proc_body_insert(&params_key, &body, code);
            }
            code
        }
    } else {
        compile_body_cl(
            interp,
            &defaults,
            &body,
            &shadows,
            body_cl.clone(),
            rtcl_ir::UnitKind::ProcBody,
        )
    };
    let compiled = match compiled {
        Some(code) => {
            super::super::vm_exec::run_proc_precompile_hook(interp, &code);
            let addr = interp.pages.install_bytecode(Rc::clone(&code));
            interp.const_pool_insert_at(addr, &code);
            Some(addr)
        }
        None => None,
    };
    let qname: Rc<str> = Rc::from(super::namespace::qualify("::", &name));
    let (src_file, body_base, src_anchored) =
        body_provenance(interp, body_word_idx, body_arg, args.len());
    let proc_def = ProcDef {
        params: Rc::from(defaults),
        body: Rc::from(body),
        statics: Rc::new(statics),
        compiled,
        // X15/info-frame：定义点锚定（体词字面量 → 文件 + 绝对基线）。
        src_file,
        body_base,
        lambda_term: None,
        synthetic_method_param: false,
        body_braced,
        src_anchored,
        body_cl,
        qualified_name: Some(qname.clone()),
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
            names.contains(&name)
                && (name == ns.as_str()
                    || name
                        .strip_prefix(ns.as_str())
                        .is_some_and(|r| r.starts_with("::")))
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
            bail!(
                NotFound,
                "can't create procedure \"{}\": unknown namespace",
                raw_name
            );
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
    crate::interp::extensions::command_replaced(interp, qname.as_ref())?;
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
    check!(args.len() < 2, Error::wrong_args("eval", 2, args.len()));

    // TIP #280 pure-list fast path (`TclEvalObjEx` / info-37.0): when given a
    // single canonical list (built by `list`/`lrange`/etc.), execute its
    // element values as a synthetic ByteCodeUnit (`DynCall` with the elements
    // seeded on the operand stack — vm_exec::exec_value_words) without
    // stringification or re-parsing — preserves `ValueInner` identity,
    // `line_la` provenance, and `cl_locs` across `eval [list ...]`, and stays
    // on the single source→ByteCodeUnit→VM chain.
    if args.len() == 2 {
        if let Some(elems) = args[1].canonical_list_elems() {
            ok_if!(elems.is_empty(), Value::empty());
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
        (CmdFrameKind::Eval, None, 1)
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
    let r = crate::interp::vm_exec::exec_value_words(interp, elems);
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
    let r = interp.eval_site_plain(EvalSite::EvalString, script, cl_locs);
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
    min_arity!(args, "apply", 2, "lambdaExpr ?arg ...?");

    let bad_lambda = || {
        err!(
            Generic,
            "can't interpret \"{}\" as a lambda expression",
            args[1].as_str()
        )
    };
    // 列表表示已在箱上时借用（`$lam` 首次 as_list 落 List rep 后每次调用
    // 不再克隆整张元素表）；未落箱时按原路解析并落箱。
    let lambda_owned: Vec<Value>;
    let lambda: &[Value] = match args[1].as_list_ref() {
        Some(l) => l,
        None => {
            lambda_owned = args[1].as_list().ok_or_else(bad_lambda)?;
            &lambda_owned
        }
    };
    check!(lambda.len() < 2 || lambda.len() > 3, bad_lambda());

    let term = args[1].as_str();
    let term_cl = args[1].cl_locs();
    let (prov_file, prov_base, prov_anchored) = body_provenance(interp, 1, &args[1], args.len());
    // 运行期 lambda（词元非源字面量、无 cl 映射、无第三元 ns）的参数表解析、
    // 体编译与 ProcDef 装配对同一 term 文本恒定 → 整份 `Rc<ProcDef>` 记忆
    // （lambda_def_cache）；命中时每次调用只余 call_proc。源锚定 lambda
    // （字面量，体基线依调用点）不进此缓存。
    let memo_ok = prov_file.is_none()
        && term_cl.is_none()
        && lambda.len() == 2
        && !super::super::vm_exec::diagnostic_mode();
    let mut ns_override: Option<String> = None;
    let proc_def: Rc<ProcDef> = match memo_ok
        .then(|| interp.cc.lambda_def_cache.get(term).cloned())
        .flatten()
    {
        Some(def) => def,
        None => {
            let param_list = lambda[0].as_list().unwrap_or_default();
            let body = lambda[1].as_str().to_string();
            // Optional third element: namespace in which the lambda body runs
            // (tclsh: `apply {{args} {body} ::ns}` — must already exist).
            ns_override = if let Some(ns) = lambda.get(2) {
                let qualified =
                    super::namespace::qualify(interp.current_ns_name_str(), ns.as_str());
                if !interp.ns_exists(&qualified) {
                    super::list::set_error_code(
                        interp,
                        &ec::lookup_namespace(&crate::value::tcl_quote(&qualified)),
                    );
                    bail!(NotFound, "namespace \"{}\" not found", qualified);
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
            // （unfused 形由 compile_proc_body 按 diagnostic_mode 取形）。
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
                (!sliced.is_empty()).then(|| Rc::from(sliced))
            };
            let cacheable = body_cl.is_none() && !super::super::vm_exec::diagnostic_mode();
            let compiled = match cacheable
                .then(|| interp.cc.lambda_code_cache.get(term).copied())
                .flatten()
            {
                Some(addr) => Some(addr),
                None => {
                    let shadows = interp.shadowed_tier1_folds_any_ns();
                    let c = compile_body_cl(
                        interp,
                        &defaults,
                        &body,
                        &shadows,
                        body_cl.clone(),
                        rtcl_ir::UnitKind::LambdaBody,
                    );
                    match c {
                        Some(code) => {
                            if cacheable {
                                let cost = code.estimated_heap_size() + term.len() * 2 + 64;
                                if interp.cc.lambda_code_cache.len() >= 1024
                                    || interp.cc.lambda_code_cache_bytes + cost
                                        > crate::interp::LAMBDA_CACHE_BYTE_BUDGET
                                {
                                    interp.cc.lambda_code_cache.clear();
                                    interp.cc.lambda_code_cache_bytes = 0;
                                }
                                let addr = interp.pages.install_bytecode(Rc::clone(&code));
                                interp.const_pool_insert_at(addr, &code);
                                interp.cc.lambda_code_cache.insert(term.to_string(), addr);
                                interp.cc.lambda_code_cache_bytes += cost;
                                Some(addr)
                            } else {
                                Some(interp.pages.install_bytecode(code))
                            }
                        }
                        None => None,
                    }
                }
            };

            let (src_file, mut body_base, src_anchored) = (prov_file, prov_base, prov_anchored);
            if src_file.is_some() {
                body_base +=
                    rtcl_ir::bytecode::count_lines_with_cl(term, term_cl.as_deref(), 0, body_off);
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
            let proc_def = Rc::new(proc_def);
            if memo_ok {
                let cost = term.len() * 2 + proc_def.body.len() * 2 + 128;
                if interp.cc.lambda_def_cache.len() >= 1024
                    || interp.cc.lambda_code_cache_bytes + cost
                        > crate::interp::LAMBDA_CACHE_BYTE_BUDGET
                {
                    interp.cc.lambda_code_cache.clear();
                    interp.cc.lambda_code_cache_bytes = 0;
                    interp.cc.lambda_def_cache.clear();
                }
                interp
                    .cc
                    .lambda_def_cache
                    .insert(term.to_string(), Rc::clone(&proc_def));
                interp.cc.lambda_code_cache_bytes += cost;
            }
            proc_def
        }
    };

    // Create args for call_proc: [invokedWord, arg1, arg2, ...].
    // The proc name renders in arity errors as "apply lambdaExpr"
    // (Tcl-compatible); the actual apply invocation word feeds the
    // lambda frame's Tcl_WrongNumArgs rewrite source and info level 0.
    let call_args: Vec<Value> = [args[0].clone()]
        .into_iter()
        .chain(args[2..].iter().cloned())
        .collect();

    // `info level 0` inside the lambda shows `<apply word> {<term>} <args...>`:
    // the term as ONE list element (brace-wrapped) plus the arguments.
    // CALL 条目也取这一渲染（err_log_call 用帧 level0）。
    {
        let mut l0 = super::super::Level0View::new();
        l0.set_borrowed(args);
        interp.frame_level0_args = Some(l0);
    }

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
            let term = if term.chars().count() > 60 {
                format!("{}...", term.chars().take(60).collect::<String>())
            } else {
                term.to_string()
            };
            interp.err_exit_frame(&format!("lambda term \"{}\"", term));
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
    min_arity!(args, "uplevel", 2, "?level? command ?arg ...?");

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
    };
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
            check!(*n < 0, bad_level(interp, word));
            let m = *n as usize;
            check!(m > scopes_total, bad_level(interp, word));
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
    check!(
        script_start >= args.len(),
        Error::wrong_args_with_usage("uplevel", 2, args.len(), "?level? command ?arg ...?")
    );

    let single = args.len() - script_start == 1;
    let pure_elems = single
        .then(|| args[script_start].canonical_list_elems())
        .flatten();
    let prov = if pure_elems.is_none() && single {
        interp.resolve_script_provenance(script_start, &args[script_start], args.len())
    } else {
        (CmdFrameKind::Eval, None, 1)
    };
    let (script, script_cl) = if pure_elems.is_some() {
        (String::new(), None)
    } else if single {
        (
            args[script_start].as_str().to_string(),
            args[script_start].cl_locs(),
        )
    } else {
        let joined = args[script_start..]
            .iter()
            .map(|a| a.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        (joined, None)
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
    let target_ns_sym = intern_sym(interp, &target_ns);
    interp.set_current_namespace(target_ns_sym);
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
    when!(up_delta > 0, interp.error_state.stack.pop_uplevel());
    interp.set_current_namespace(saved_ns);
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
        .and_then(|f| f.ns.map(|id| sym_text(interp, id)))
        .unwrap_or_else(|| "::".to_string())
}
/// Check that a `::`-qualified key's parent namespace exists, reporting
/// tclsh's `can't access "<display>": parent namespace doesn't exist` with
/// `TCL LOOKUP VARNAME <display>`.
fn check_parent_ns(interp: &mut Interp, key: &str, display: &str) -> Result<()> {
    let (quals, _) = crate::interp::commands::namespace::split_ns_tail(key);
    if !quals.is_empty() {
        let parent = crate::interp::commands::namespace::normalise(quals);
        if parent != "::" && !interp.ns_exists(&parent) {
            fail!(
                interp,
                &ec::lookup_varname(display),
                "can't access \"{}\": parent namespace doesn't exist",
                display
            );
        }
    }
    Ok(())
}

/// A local link name is blocked when it already exists as a value, array
/// container, or defined slot (unless it is itself already a link).
fn local_link_blocked(
    interp: &Interp,
    frame_idx: usize,
    local: &str,
    local_sym: perf_guard::SymId,
) -> bool {
    let f = &interp.frames[frame_idx];
    !f.upvars.contains_key(&local_sym)
        && (vars::frame_local_contains(f, local)
            || vars::frame_local_is_array(f, local)
            || f.slot_value(local, &interp.pages).is_some())
}

fn ensure_global_array(
    interp: &mut Interp,
    base: &str,
    mark: Option<u32>,
    note: bool,
    always_insert: bool,
) {
    if interp.is_array_semantic(base) || interp.var_exists(base) {
        return;
    };
    interp.global_mark_array(base, mark);
    when!(note, interp.note_global_key(base));
    if always_insert || !interp.global_has(base) {
        interp.global_insert(base.to_string(), Value::empty());
    }
}

fn ensure_frame_link_array(
    interp: &mut Interp,
    fi: usize,
    base: &str,
    other_var: &str,
) -> Result<()> {
    use super::super::vars as v;
    let Some(f) = interp.frames.get_mut(fi) else {
        return Ok(());
    };
    if v::frame_local_contains(f, base) && !v::frame_local_is_array(f, base) {
        fail!(
            interp,
            &ec::lookup_varname(base),
            "can't access \"{}\": variable isn't array",
            other_var
        );
    }
    if !v::frame_local_is_array(f, base) {
        v::frame_local_mark_array(f, base);
        v::frame_log_link(f, base);
    }
    Ok(())
}

fn follow_upvar_link(interp: &Interp, mut link: UpvarLink) -> UpvarLink {
    for _ in 0..=interp.frames.len() {
        let Some(next) = (match &link {
            UpvarLink::Frame {
                frame_index,
                var_name,
            } => interp
                .frames
                .get(*frame_index)
                .and_then(|f| f.upvars.get(var_name))
                .cloned(),
            _ => None,
        }) else {
            break;
        };
        link = next;
    }
    link
}

pub fn cmd_upvar(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    min_arity!(args, "upvar", 3, crate::interp::registry::usage("upvar"));
    let has_level = args.len().is_multiple_of(2)
        && (!interp.frames.is_empty()
            || !interp.ns.ns_stack.is_empty()
            || level_shaped_global(args[1].as_str()));
    let spec = if !has_level {
        LevelSpec::Rel(1, "1".to_string())
    } else {
        match parse_level(args[1].as_str()) {
            Ok(s) => s,
            Err(w) => {
                let bad = if !w.starts_with('#')
                    && interp.frames.is_empty()
                    && interp.ns.ns_stack.is_empty()
                {
                    "1"
                } else {
                    &w
                };
                return Err(bad_level(interp, bad));
            }
        }
    };
    let start = 1 + usize::from(has_level);
    min_arity!(args, "upvar", 3, crate::interp::registry::usage("upvar"));
    let scopes_total = interp
        .frames
        .iter()
        .filter(|f| !f.level_transparent)
        .count()
        + interp.ns.ns_stack.len();
    let scope = match &spec {
        LevelSpec::Abs(n, w) => match *n {
            0 => TargetScope::Global,
            n if n > scopes_total => return Err(bad_level(interp, w)),
            n => TargetScope::Idx(n - 1),
        },
        LevelSpec::Rel(n, w) => {
            check!(*n < 0 || *n as usize > scopes_total, bad_level(interp, w));
            let m = *n as usize;
            if m == 0 {
                TargetScope::Current
            } else {
                match scopes_total as isize - m as isize - 1 {
                    t if t < 0 => TargetScope::Bottom,
                    t => TargetScope::Idx(t as usize),
                }
            }
        }
    };

    if interp.var_frame_idx().is_none() {
        let mut proc_target = false;
        let target_ns = match scope {
            TargetScope::Global | TargetScope::Bottom => "::".to_string(),
            TargetScope::Current => sym_text(interp, interp.current_namespace),
            TargetScope::Idx(k) => match upvar_target(interp, k) {
                UpvarTarget::Frame(_) => {
                    proc_target = true;
                    "::".to_string()
                }
                UpvarTarget::GlobalNs => "::".to_string(),
                UpvarTarget::Ns(ns) => sym_text(interp, ns),
            },
        };
        for pair in args[start..].chunks_exact(2) {
            let (other_var, local_var) = (pair[0].as_str(), pair[1].as_str());
            check_link_local_name(interp, local_var)?;
            if proc_target && !other_var.starts_with("::") {
                fail!(interp, ec::TCL_UPVAR_INVERTED, "bad variable name \"{}\": can't create namespace variable that refers to procedure variable", local_var);
            }
            let target_key = if target_ns == "::" {
                let key = other_var.strip_prefix("::").unwrap_or(other_var);
                check_parent_ns(interp, key, other_var)?;
                key.to_string()
            } else {
                interp.canonical_global_in(&target_ns, other_var)
            };
            let target_key = interp.link_follow(&target_key).unwrap_or(target_key);
            let alias_key = interp.canonical_global(local_var);
            if let Some(pos) = alias_key.rfind("::") {
                let parent = format!("::{}", &alias_key[..pos]);
                if !interp.ns_exists(&parent) {
                    fail!(
                        interp,
                        &ec::lookup_varname(local_var),
                        "can't create \"{}\": parent namespace doesn't exist",
                        local_var
                    );
                }
            }
            if let Some(paren) = target_key.find('(') {
                ensure_global_array(interp, &target_key[..paren], Some(0), false, false);
            }
            check!(target_key == alias_key, upvar_self_err(interp));
            if interp
                .var_arena
                .root()
                .get(&alias_key)
                .is_some_and(|v| v.trace_set().is_some_and(|s| s.var_linger))
            {
                return Err(upvar_traced_err(interp, local_var));
            }
            if interp
                .var_arena
                .root()
                .get(&alias_key)
                .is_some_and(|v| v.has_value() || v.is_array())
            {
                return Err(upvar_exists_err(interp, local_var));
            }
            when!(target_ns == "::", interp.note_global_key(&target_key));
            let target_sym = intern_sym(interp, &target_key);
            interp.var_arena.root_mut().set_link(&alias_key, target_sym);
            interp.top_flush();
            interp.top_slots = None;
        }
        return Ok(Value::empty());
    }

    let current_idx = interp.frames.len() - 1;
    let target = match scope {
        TargetScope::Global => UpvarTarget::GlobalNs,
        TargetScope::Bottom => {
            let mut base = current_idx;
            while base > 0 && interp.frames[base].level_transparent {
                base -= 1;
            }
            UpvarTarget::Ns(interp.frames[base].call_ns.unwrap_or(interp.ns_root))
        }
        TargetScope::Idx(k) => upvar_target(interp, k),
        TargetScope::Current => UpvarTarget::Frame(current_idx),
    };
    for pair in args[start..].chunks_exact(2) {
        let (other_var, local_var) = (pair[0].as_str().to_string(), pair[1].as_str().to_string());
        check_link_local_name(interp, &local_var)?;
        let link = match &target {
            UpvarTarget::GlobalNs => {
                let key = other_var.strip_prefix("::").unwrap_or(&other_var);
                check_parent_ns(interp, key, &other_var)?;
                UpvarLink::Global(intern_sym(interp, key))
            }
            UpvarTarget::Ns(ns) => {
                let ns_name = sym_text(interp, *ns);
                let canonical = interp.canonical_global_in(&ns_name, &other_var);
                UpvarLink::Global(intern_sym(interp, &canonical))
            }
            UpvarTarget::Frame(fi) => {
                if let Some(key) = other_var.strip_prefix("::") {
                    check_parent_ns(interp, key, &other_var)?;
                    UpvarLink::Global(intern_sym(interp, key))
                } else if other_var.contains("::") {
                    let frame_ns = interp
                        .frames
                        .get(*fi)
                        .and_then(|f| f.ns)
                        .map_or_else(|| "::".to_string(), |id| sym_text(interp, id));
                    let canonical = interp.canonical_global_in(&frame_ns, &other_var);
                    check_parent_ns(interp, &other_var, &other_var)?;
                    UpvarLink::Global(intern_sym(interp, &canonical))
                } else {
                    let element_base = if other_var.contains('(') {
                        let mut found = None;
                        if let Some((base, _)) = crate::interp::util::split_array_ref(&other_var) {
                            let base_sym = intern_sym(interp, base);
                            if let Some(UpvarLink::Global(g)) =
                                interp.frames.get(*fi).and_then(|f| f.upvars.get(&base_sym))
                            {
                                found = Some(sym_text(interp, *g));
                            }
                        }
                        found
                    } else {
                        None
                    };
                    if let Some(gbase) = element_base {
                        let open = other_var.find('(').unwrap();
                        let gkey =
                            format!("{}({})", gbase, &other_var[open + 1..other_var.len() - 1]);
                        UpvarLink::Global(intern_sym(interp, &gkey))
                    } else {
                        UpvarLink::Frame {
                            frame_index: *fi,
                            var_name: intern_sym(interp, &other_var),
                        }
                    }
                }
            }
        };
        let link = follow_upvar_link(interp, link);
        if let UpvarLink::Frame {
            frame_index,
            var_name,
        } = &link
        {
            let vn = sym_text(interp, *var_name);
            interp.degrade_frame_local(*frame_index, &vn);
            if let Some(paren) = vn.find('(') {
                ensure_frame_link_array(interp, *frame_index, &vn[..paren], &other_var)?;
            }
            if *frame_index == current_idx && vn == local_var {
                return Err(upvar_self_err(interp));
            }
        }
        if interp.frames[current_idx]
            .vt
            .get(local_var.as_str())
            .is_some_and(|v| v.trace_set().is_some_and(|s| s.var_linger))
        {
            return Err(upvar_traced_err(interp, &local_var));
        }
        let local_sym = intern_sym(interp, &local_var);
        if local_link_blocked(interp, current_idx, &local_var, local_sym) {
            return Err(upvar_exists_err(interp, &local_var));
        }
        if let UpvarLink::Global(gname) = &link {
            let gs = sym_text(interp, *gname);
            interp.note_global_key(&gs);
        }
        interp.degrade_frame_link(current_idx, &local_var, &link);
        interp.frames[current_idx]
            .upvars
            .insert(local_sym, link.clone());
        let mirror: Option<Value> = match &link {
            UpvarLink::Global(gname) => {
                let gs = sym_text(interp, *gname);
                if let Some(paren) = super::super::util::find_paren(&gs) {
                    ensure_global_array(interp, &gs[..paren], None, true, true);
                }
                interp.global_get(&gs).cloned()
            }
            UpvarLink::Frame {
                frame_index,
                var_name,
            } => {
                let vn = sym_text(interp, *var_name);
                if let Some(paren) = super::super::util::find_paren(&vn) {
                    interp.mark_frame_array_base(*frame_index, &vn[..paren]);
                }
                interp
                    .frames
                    .get(*frame_index)
                    .and_then(|f| vars::frame_local_get(f, &vn))
                    .cloned()
            }
            UpvarLink::Dead { .. } => None,
        };
        if let Some(v) = mirror {
            vars::frame_local_insert(&mut interp.frames[current_idx], local_var, v);
        } else {
            vars::frame_local_remove(&mut interp.frames[current_idx], &local_var);
            vars::frame_log_link(&mut interp.frames[current_idx], &local_var);
        }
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
    let ns_len = interp.ns.ns_stack.len();
    for i in 0..interp.frames.len() {
        let (transparent, depth) = {
            let f = &interp.frames[i];
            (f.level_transparent, f.ns_depth)
        };
        continue_if!(transparent);
        let below = depth.min(ns_len);
        if idx < below {
            let name = interp.ns.ns_stack[idx].clone();
            return UpvarTarget::Ns(intern_sym(interp, &name));
        }
        idx -= below;
        ret_if!(idx == 0, UpvarTarget::Frame(i));
        idx -= 1;
    }
    if idx < ns_len {
        let name = interp.ns.ns_stack[idx].clone();
        UpvarTarget::Ns(intern_sym(interp, &name))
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
pub fn check_link_local_name(interp: &mut Interp, local: &str) -> Result<()> {
    if local.contains('(') && local.ends_with(')') {
        crate::interp::commands::list::set_error_code(interp, ec::TCL_UPVAR_LOCAL_ELEMENT);
        bail!("bad variable name \"{local}\": can't create a scalar variable that looks like an array element");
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
    ok_if!(interp.var_frame_idx().is_none(), Value::empty());

    let current_idx = interp.frames.len() - 1;
    // fast-tier 哨兵：global 链接到全局帧（proc 深度>0 时必跨帧）。
    if interp.frames.len() > 1 {
        crate::interp::jit_note_cross_frame();
    };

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
        let glink = UpvarLink::Global(intern_sym(interp, target.as_str()));
        // A defined local (map entry, array container, or a defined
        // slot — the compiler registers `global` names as locals, so a
        // preceding `set x` lands in the slot) blocks the link, exactly
        // like `upvar` (tclsh TclPtrObjMakeUpvarIdx "variable already
        // exists").  Checked before the alias touches the slot.
        let local_sym = intern_sym(interp, local.as_str());
        if local_link_blocked(interp, current_idx, &local, local_sym) {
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
                vars::frame_local_insert(&mut interp.frames[current_idx], local.clone(), v);
            }
            None => {
                vars::frame_log_link(&mut interp.frames[current_idx], &local);
            }
        }
    }

    Ok(Value::empty())
}

pub fn cmd_rename(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    eq_arity!(args, "rename", 3, crate::interp::registry::usage("rename"));

    let old_name = args[1].as_str().to_string();
    let new_name = args[2].as_str().to_string();
    crate::interp::extensions::autoload_for_qualified_arg(interp, &old_name)?;
    crate::interp::extensions::autoload_for_qualified_arg(interp, &new_name)?;

    // Materialise a virtual lazy `::oo::ObjN::my` before command lookup so
    // `rename [info object namespace o]::my newname` (oo-1.20) works
    // identically to eager registration.
    crate::interp::extensions::rename_prepare(interp, &old_name);

    // Command names resolve through the same fallback chain dispatch uses:
    // exact, namespace-qualified, then `::`-prefixed (tclsh: `rename
    // nb::pp nb::qq` finds the proc registered as `::nb::pp`).
    let old_key = match resolve_command_key(interp, &old_name) {
        Some(k) => k,
        None => {
            // tclsh: can't rename "name": command doesn't exist
            super::list::set_error_code(interp, &ec::lookup_command(&old_name));
            let act = if new_name.is_empty() {
                "delete"
            } else {
                "rename"
            };
            return Err(err!(
                NotFound,
                "can't {} \"{}\": command doesn't exist",
                act,
                old_name
            ));
        }
    };
    let new_key = if new_name.is_empty() {
        String::new()
    } else if new_name.contains("::") || interp.current_ns_name_str() != "::" {
        // Namespace-qualified targets store fully-qualified, exactly like
        // `proc` definition does (basic-18.6: `rename q test_ns_basic::p`
        // must land on the key the ns-first dispatch — and the namespace
        // deletion sweep — looks up: ::test_ns_basic::p).
        super::namespace::qualify(interp.current_ns_name_str(), &new_name)
    } else {
        new_name.clone()
    };

    // Renaming into a namespace creates it, including intermediates
    // (tclsh probed: `rename q deep::nest::p` → `namespace exists
    // deep::nest` = 1).
    if !new_key.is_empty() && new_key.contains("::") {
        let cut = new_key.rfind("::").unwrap();
        interp.ensure_ns_path(if cut == 0 { "::" } else { &new_key[..cut] });
    }

    // 目标已存在 = 报错（tclBasic.c:3179——oracle `can't rename to
    // "gg": command already exists`，N4.2/4.4 钉形 X4）；同名自迁
    // （rename x x）静默 no-op。
    if !new_key.is_empty()
        && new_key != old_key
        && (interp.cmd.entries.contains_key(&new_key) || interp.aliases.contains_key(&new_key))
    {
        fail!(
            interp,
            ec::TCL_COMMAND_EXISTS,
            "can't rename to \"{}\": command already exists",
            new_name
        );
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
        ok_if!(!interp.cmd.entries.contains_key(&old_key), Value::empty());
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
    if crate::interp::extensions::rename_claim(interp, &old_key, &new_key)? {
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
    let is_coro_resume = interp.cmd.builtin_get(&old_key).is_some_and(|f| {
        core::ptr::fn_addr_eq(
            f,
            super::coro::cmd_coro_resume as crate::command::CommandFunc,
        )
    });
    if is_coro_resume {
        let record_key = [
            old_key.clone(),
            format!("::{}", old_key.trim_start_matches("::")),
            super::namespace::qualify(interp.current_ns_name_str(), &old_name),
        ]
        .into_iter()
        .find(|k| interp.coro.coroutines.contains_key(k));
        if let Some(record_key) = record_key {
            if new_key.is_empty() {
                super::coro::destroy_record(interp, &record_key);
            } else {
                let new_record_key =
                    super::namespace::qualify(interp.current_ns_name_str(), &new_name);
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
        super::interp_cmd::rename_bound(interp, &old_key, &new_key, func)?;
        // Zlib stream commands carry state in `interp.zlib.zlib_streams` keyed by
        // qualified command name — move/delete with `rename` (`info-40.14`).
        let ns_name = sym_text(interp, interp.current_namespace);
        let zold = [
            old_key.clone(),
            super::namespace::qualify(&ns_name, &old_name),
        ]
        .into_iter()
        .find(|k| interp.zlib.zlib_streams.contains_key(k));
        if let Some(zk) = zold {
            if let Some(state) = interp.zlib.zlib_streams.remove(&zk) {
                if !new_key.is_empty() {
                    interp
                        .zlib
                        .zlib_streams
                        .insert(super::namespace::qualify(&ns_name, &new_name), state);
                }
            }
        }
        let aux_old = super::namespace::qualify("::", &old_key);
        let rename_aux = crate::interp::extensions::rename_detach_aux(
            interp,
            &old_key,
            &aux_old,
            new_key.is_empty(),
        );
        let cat = interp.cmd_category_remove(&old_key);
        let meta = interp.cmd_meta_remove(&old_key);
        interp.cmd_mutate(&old_key, &new_key)?;
        if !new_key.is_empty() {
            let canon_new = if new_key.starts_with("::") {
                new_key.clone()
            } else {
                format!("::{}", new_key)
            };
            crate::interp::extensions::rename_attach_aux(interp, &canon_new, rename_aux);
            when!(let Some(c) = cat, interp.cmd_category_insert(&new_key, c));
            when!(let Some(m) = meta, interp.cmd_meta_insert(&new_key, m));
        }
        finish_cmd_rename(interp, &old_key, &new_key);
        return Ok(Value::empty());
    }

    // Rename in procs / namespace ensemble commands（cmd_mutate 承载
    // qualified_name 重写 / 删除侧 purge_proc_artifacts——载荷随条目走）。
    if let Some(super::namespace::CmdFacet::Proc | super::namespace::CmdFacet::Ensemble) = facet {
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
        // Aliases imported from this alias follow it; deleting it deletes
        // its dependent re-imports too (namespace-old-9.18).
        move_alias_origins(interp, &old_key, &new_alias_key);
        return Ok(Value::empty());
    }

    // tclsh: can't rename "name": command doesn't exist
    super::list::set_error_code(
        interp,
        &ec::lookup_command(&crate::value::tcl_quote(&old_name)),
    );
    Err(err!(
        NotFound,
        "can't rename \"{}\": command doesn't exist",
        old_name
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
pub fn move_alias_origins(interp: &mut Interp, old_key: &str, new_key: &str) {
    when!(old_key == new_key, return);
    if new_key.is_empty() {
        // Deleting the origin deletes the imported alias with it (48.2:
        // `rename foo::bar2 {}` → exist spong = 0) — and transitively,
        // aliases imported *from* that alias (namespace-old-9.18:
        // renaming `test_ns_import::cmd1` {} removes the global `::cmd1`
        // and `test_ns_import_use::cmd1` re-imports of it).
        let mut removed_keys: Vec<String> = vec![old_key.to_string()];
        let mut at = 0;
        while at < removed_keys.len() {
            let origin_key = removed_keys[at].clone();
            at += 1;
            let doomed: Vec<String> = interp
                .cmd
                .alias_iter()
                .filter(|(_, origin)| origin.as_str() == origin_key)
                .map(|(a, _)| a.clone())
                .collect();
            for alias in doomed {
                interp.cmd.alias_remove(&alias);
                removed_keys.push(alias);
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
pub fn resolve_command_key(interp: &Interp, name: &str) -> Option<String> {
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
    use crate::interp::commands::compat::case_tests;
    const CASES: &str = include_str!("data/proc_cases.txt");
    case_tests!(
        CASES,
        test_proc_statics_counter,
        test_proc_statics_multiple,
        test_proc_statics_default_empty,
        test_proc_statics_persists_across_calls,
        test_proc_statics_with_args,
        test_proc_no_statics_unchanged,
        test_info_statics_shows_values,
        test_args_variable_roundtrips_quote_and_brace_words,
        test_apply_non_lambda_message,
        test_apply_one_element_lambda_message,
        test_apply_four_element_lambda_message,
        test_apply_runs_in_named_namespace,
        test_apply_ns_resolves_procs_of_that_ns,
        test_apply_ns_must_exist,
        test_rename_qualified_proc,
        test_rename_qualified_delete,
        test_rename_missing_message
    );

    #[test]
    fn compiled_proc_const_pool_is_page_keyed() {
        use std::rc::Rc;
        let mut interp = crate::interp::Interp::new();
        interp
            .eval("proc page_pool_probe {} { set x 111; return $x }")
            .unwrap();
        let def = interp
            .cmd
            .proc_get("page_pool_probe")
            .or_else(|| interp.cmd.proc_get("::page_pool_probe"))
            .expect("proc")
            .clone();
        let addr = def.compiled.expect("compiled proc body");
        let code = interp.pages.bytecode_rc(addr).expect("compiled unit");
        assert!(interp.cc.const_pool_pages.contains_key(&addr));
        assert!(!interp
            .cc
            .const_pool
            .contains_key(&(Rc::as_ptr(&code) as usize)));
        let sites = interp
            .cc
            .const_pool_pages
            .get(&addr)
            .expect("page const entry")
            .sites;
        assert!(interp
            .pages
            .typed_by_id::<Vec<(u32, crate::interp::CmdSite)>>(sites)
            .is_some());
        assert_eq!(interp.eval("page_pool_probe").unwrap().as_int(), Some(111));
        interp.eval("rename page_pool_probe {}").unwrap();
        assert!(!interp.cc.const_pool_pages.contains_key(&addr));
        assert!(interp
            .pages
            .typed_by_id::<Vec<(u32, crate::interp::CmdSite)>>(sites)
            .is_none());
    }
}
