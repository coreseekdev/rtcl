use super::*;
use rtcl_vm::interp::commands::list::set_error_code;
use rtcl_vm::interp::commands::namespace::{
    cmd_variable, eval_namespace_body, render_ens_wrong_args, resolve_var_link,
};
use rtcl_vm::interp::error_code as ec;
use rtcl_vm::interp::tip280::CmdFrameKind;
use rtcl_vm::interp::usage::U_DESTROY;
use rtcl_vm::interp::util::split_array_ref;
use rtcl_vm::interp::vars::{frame_local_get, frame_local_insert, frame_log_link};
use rtcl_vm::interp::vm_exec::compile_proc_body_cl;
use rtcl_vm::interp::{FramePrelink, MethodVarSpec, PrelinkEntry, UpvarLink};
use rtcl_vm::value::tcl_quote;

#[inline]
pub(super) fn slot_my_call(
    interp: &mut Interp,
    key: &str,
    method: &str,
    args: &[Value],
) -> Result<Value> {
    let typed_val = Value::from_str(key);
    let mv = Value::from_str(method);
    invoke_method(interp, key, method, &mv, args, "my", &typed_val, true, None)
}
#[inline]
fn slot_wrong_args(typed: &str, method: &str, usage: &str, got: usize, min: usize) -> Error {
    wrong_args(format!("{typed} {method}"), min, got, usage)
}
#[inline]
fn slot_no_args(typed: &str, method: &str, call_args: &[Value]) -> Result<()> {
    if call_args.is_empty() {
        Ok(())
    } else {
        Err(slot_wrong_args(typed, method, "", call_args.len() + 1, 1))
    }
}
#[inline]
fn slot_one_arg(typed: &str, method: &str, usage: &str, call_args: &[Value]) -> Result<()> {
    if call_args.len() == 1 {
        Ok(())
    } else {
        Err(slot_wrong_args(
            typed,
            method,
            usage,
            call_args.len() + 1,
            2,
        ))
    }
}
#[inline]
fn slot_resolve_class(interp: &Interp, arg: &Value) -> Value {
    match resolve_class_in_outer_context(interp, arg.as_str()) {
        Some(canonical) => Value::from_str(&canonical),
        None => arg.clone(),
    }
}
#[inline]
fn oo_runtime_error(interp: &mut Interp, code: &str, msg: impl Into<String>) -> Error {
    set_error_code(interp, code);
    Error::runtime(msg, ErrorCode::Generic)
}
// perf-lint:expect(PERF001, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
#[inline]
fn builtin_variable(interp: &mut Interp, key: &str, call_args: &[Value]) -> Result<Value> {
    let ns = object_ns_of(interp, key).to_string();
    oo_variable_method(interp, &ns, call_args)
}
#[inline]
fn builtin_varname(interp: &mut Interp, key: &str, call_args: &[Value]) -> Result<Value> {
    let ns = object_ns_of(interp, key).to_string();
    let name = call_args.first().map(|v| v.as_str()).unwrap_or("");
    if let Some(suffix) = active_private_suffix(interp, name) {
        let keyp = format!("{ns}::{suffix}");
        note_phantom_if_absent(interp, &keyp);
        return Ok(Value::from_str(&keyp));
    }
    let (base, elem) = split_array_ref(name)
        .map(|(b, i)| (b, Some(i)))
        .unwrap_or((name, None));
    let key0 = format!("{}::{}", ns.trim_start_matches(':'), base);
    let full = match interp.link_follow(&key0) {
        Some(t) => elem.map_or_else(|| format!("::{t}"), |i| format!("::{t}({i})")),
        None => {
            note_phantom_if_absent(interp, &key0);
            format!("{}::{}", ns, name)
        }
    };
    Ok(Value::from_str(&full))
}
#[inline]
fn builtin_singleton(interp: &mut Interp, name: &str) -> Error {
    let what = if name == "singleton_destroy" {
        "destroy"
    } else {
        "clone"
    };
    oo_error(
        interp,
        ec::TCL_OO_SINGLETON,
        format!("may not {what} a singleton object"),
    )
}
#[inline]
fn builtin_eval(
    interp: &mut Interp,
    key: &str,
    method: &str,
    call_args: &[Value],
    typed: &str,
    private_view: bool,
) -> Result<Value> {
    let ns_str = object_ns_of(interp, key).to_string();
    interp.ensure_ns_materialized(&ns_str);
    let script = call_args
        .iter()
        .map(|v| v.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let mut words = vec![Value::from_str(typed), Value::from_str(method)];
    words.extend(call_args.iter().cloned());
    let level0_text = Value::from_list(&words).as_str().to_string();
    let call_text = level0_text.clone();
    let body_cl = match call_args {
        [one] => one.cl_locs(),
        _ => None,
    };
    let eval_obj = oo_mut!(interp).intern_name(key);
    let eval_method = oo_mut!(interp).intern_name("eval");
    let eval_chain = Rc::clone(&oo!(interp).caches.empty_chain);
    let eval_depth = interp.frames.len();
    if let Some(active) = active_stack_mut(interp) {
        active.push(ActiveMethod {
            obj: eval_obj,
            method: eval_method,
            chain: eval_chain,
            index: 0,
            frame_depth: eval_depth,
            virtual_frame: true,
            chain_invalid: false,
            private_view: false,
            ctx: None,
            unknown_chain: false,
        });
    }
    set_fallback_live(interp, true);
    sync_next_frame_active(interp);
    sync_frame_label(interp);
    let r = eval_namespace_body(
        interp,
        &ns_str,
        &script,
        body_cl,
        (CmdFrameKind::Eval, None, 1),
        level0_text,
        call_text,
    );
    if let Some(active) = active_stack_mut(interp) {
        active.pop();
    }
    sync_fallback_commands(interp);
    sync_next_frame_active(interp);
    sync_frame_label(interp);
    if let Err(e) = &r {
        if interp.err_is_error(e) {
            let head = if private_view {
                "my eval".to_string()
            } else {
                format!("{key} eval")
            };
            let tag = format!("in \"{head}\" script");
            if let Some(n) = interp.error_state.pending_top_rel_line() {
                interp.err_exit_frame_at(&tag, n);
            } else {
                interp.err_exit_frame(&tag);
            }
        }
    }
    r
}
#[inline]
fn builtin_unknown(
    interp: &mut Interp,
    key: &str,
    method: &str,
    call_args: &[Value],
    typed: &str,
    private_view: bool,
    ctx: Option<Owner>,
    unknown_hdr: usize,
) -> Result<Value> {
    if call_args.is_empty() {
        let header = if unknown_hdr > 1 {
            format!("{typed} {method}")
        } else {
            typed.to_string()
        };
        return Err(wrong_args(&header, 2, 1, "method ?arg ...?"));
    }
    let name_arg = call_args[0].as_str().to_string();
    Err(unknown_method_error(
        interp,
        key,
        &name_arg,
        private_view,
        ctx,
    ))
}
#[inline]
fn exec_forward(
    interp: &mut Interp,
    key: &str,
    method: &str,
    cmd: &str,
    prefix: &[String],
    call_args: &[Value],
    typed: &str,
) -> Result<Value> {
    let ns_str = object_ns_of(interp, key).to_string();
    let ns_id = interp.syms.borrow_mut().intern(&ns_str);
    interp.cmd_lookup_ns = Some(ns_id);
    let to_insert = prefix.len() + 1;
    let saved = interp.ens_rewrite.take();
    interp.ens_rewrite = Some(match &saved {
        None => rtcl_vm::error::EnsRewrite {
            source: vec![Value::from_str(typed), Value::from_str(method)],
            removed: 2,
            inserted: to_insert,
            arg_positions: Vec::new(),
        },
        Some(rw) => {
            let mut n = rw.clone();
            if n.inserted < 2 {
                n.removed += 2 - n.inserted;
                n.inserted = to_insert;
            } else {
                n.inserted += to_insert - 2;
            }
            n
        }
    });
    let mut args: Vec<Value> = vec![Value::from_str(cmd)];
    args.extend(prefix.iter().map(|p| Value::from_str(p)));
    args.extend_from_slice(call_args);
    let r = interp
        .dispatch_values(&args)
        .map_err(|e| render_ens_wrong_args(interp, e));
    interp.ens_rewrite = saved;
    r
}
#[inline]
fn apply_slot_op(interp: &mut Interp, key: &str, op: &str, call_args: &[Value]) -> Result<Value> {
    if call_args.is_empty() && op != "-set" {
        return Ok(Value::empty());
    }
    let mut resolved: Vec<Value> = Vec::with_capacity(call_args.len());
    for item in call_args {
        resolved.push(slot_my_call(
            interp,
            key,
            "Resolve",
            std::slice::from_ref(item),
        )?);
    }
    let next_list: Vec<Value> = if op == "-set" {
        resolved
    } else {
        let cur = slot_my_call(interp, key, "Get", &[])?;
        let old: Vec<Value> = cur.as_list().unwrap_or_default();
        match op {
            "-append" => {
                let mut next = old;
                next.extend(resolved);
                next
            }
            "-prepend" => {
                let mut next = resolved;
                next.extend(old);
                next
            }
            "-appendifnew" => {
                let mut next = old;
                for r in resolved {
                    if !next.iter().any(|x| x.as_str() == r.as_str()) {
                        next.push(r);
                    }
                }
                next
            }
            _ => old
                .into_iter()
                .filter(|x| !resolved.iter().any(|r| r.as_str() == x.as_str()))
                .collect(),
        }
    };
    slot_my_call(interp, key, "Set", &[Value::from_list(&next_list)])
}
#[inline]
fn exec_slot_accessor(
    interp: &mut Interp,
    word: &'static str,
    which: u8,
    typed: &str,
    method: &str,
    call_args: &[Value],
) -> Result<Value> {
    let Some(target) = define_stack_last(interp) else {
        oo_bail!(interp; ec::TCL_OO_MONKEY_BUSINESS; DEF_CONTEXT_ERR);
    };
    match which {
        SLOT_GETTER => {
            slot_no_args(typed, method, call_args)?;
            slot_read_storage(interp, &target, word)
        }
        SLOT_SETTER => {
            slot_one_arg(typed, method, "list", call_args)?;
            let items: Vec<String> = call_args[0]
                .as_list()
                .unwrap_or_else(|| vec![call_args[0].clone()])
                .iter()
                .map(|v| v.as_str().to_string())
                .collect();
            slot_write_storage(interp, &target, word, items)?;
            Ok(Value::empty())
        }
        _ => {
            slot_one_arg(typed, method, "slotElement", call_args)?;
            Ok(slot_resolve_class(interp, &call_args[0]))
        }
    }
}
#[inline]
fn exec_prop_accessor(
    interp: &mut Interp,
    key: &str,
    var: &str,
    is_getter: bool,
    call_args: &[Value],
    typed: &str,
) -> Result<Value> {
    let ns_str = object_ns_of(interp, key).to_string();
    interp.ensure_ns_materialized(&ns_str);
    let var_key = format!("{ns_str}::{var}");
    if is_getter {
        match call_args {
            [] => interp
                .get_var(&var_key)
                .cloned()
                .map_err(|_| Error::Msg(format!("can't read \"{var}\": no such variable"))),
            _ => Err(wrong_args(typed, 2, 1 + call_args.len(), "")),
        }
    } else {
        match call_args {
            [value] => interp
                .set_var(&var_key, value.clone())
                .map(|_| Value::empty()),
            _ => Err(wrong_args(typed, 2, 1 + call_args.len(), "value")),
        }
    }
}
#[inline]
fn prepare_head_args(
    interp: &mut Interp,
    entry: &ChainEntry,
    typed: &str,
    typed_val: &Value,
    method_id: u32,
    method: &str,
    args: &mut Vec<Value>,
) {
    let mut hc = take_head_cache(interp, entry.def.id);
    match hc.as_mut() {
        Some((t, m, h0, h1)) if t.same_allocation(typed_val) && *m == method_id => {
            args.extend([h0.clone(), h1.clone()])
        }
        _ => {
            let h0 = Value::from_str(typed);
            let h1 = Value::from_str(method);
            args.extend([h0.clone(), h1.clone()]);
            hc = Some((typed_val.clone(), method_id, h0, h1));
        }
    }
    store_head_cache(interp, entry.def.id, hc);
}
#[inline]
fn push_active(
    interp: &mut Interp,
    obj: u32,
    method: u32,
    chain: &Rc<[ChainEntry]>,
    index: usize,
    private_view: bool,
    ctx: Option<Owner>,
    unknown_chain: bool,
) {
    let frame_depth = interp.frames.len();
    if let Some(active) = active_stack_mut(interp) {
        active.push(ActiveMethod {
            obj,
            method,
            chain: Rc::clone(chain),
            index,
            frame_depth,
            virtual_frame: false,
            chain_invalid: false,
            private_view,
            ctx,
            unknown_chain,
        });
    }
    set_fallback_live(interp, true);
    sync_next_frame_active(interp);
    sync_frame_label(interp);
}

fn exec_builtin(
    interp: &mut Interp,
    key: &str,
    method: &str,
    name: &'static str,
    call_args: &[Value],
    typed: &str,
    private_view: bool,
    ctx: Option<Owner>,
    unknown_hdr: usize,
) -> Result<Value> {
    oo_match! {
        name;
        "destroy" => { if !call_args.is_empty() { Err(wrong_args(typed, 2, 2 + call_args.len(), U_DESTROY)) } else { destroy_object(interp, key, false) } },
        "create" => oo_create(interp, key, call_args, typed),
        "createWithNamespace" => oo_create_with_ns(interp, key, call_args, typed),
        "new" => oo_new(interp, key, call_args, typed),
        "configure" => cmd_configure(interp, key, call_args, typed),
        "variable" => builtin_variable(interp, key, call_args),
        "varname" => builtin_varname(interp, key, call_args),
        "eval" => builtin_eval(interp, key, method, call_args, typed, private_view),
        "unknown" => builtin_unknown(interp, key, method, call_args, typed, private_view, ctx, unknown_hdr),
        "<cloned>" => Ok(Value::empty()),
        "singleton_destroy" | "singleton_cloned" => Err(builtin_singleton(interp, name)),
        "class_ctor" => oo_class_builtin_ctor(interp, key, call_args, typed),
        _ => Ok(Value::empty()),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn exec_chain_entry(
    interp: &mut Interp,
    key_id: u32,
    method_id: u32,
    index: usize,
    // perf-lint:expect(PERF009, reason = "conditionally clones chain Rc into ActiveMethod")
    chain: &Rc<[ChainEntry]>,
    call_args: &[Value],
    typed: &str,
    typed_val: &Value,
    fresh_chain: bool,
    private_view: bool,
    ctx: Option<Owner>,
    unknown_hdr: usize,
    unknown_chain: bool,
) -> Result<Value> {
    with_oo_name(interp, key_id, |interp, key| {
        with_oo_name(interp, method_id, |interp, method| {
            let entry = &chain[index];
            match entry.def.kind.clone() {
                MethodKind::Builtin(name) => exec_builtin(
                    interp,
                    key,
                    method,
                    name,
                    call_args,
                    typed,
                    private_view,
                    ctx,
                    unknown_hdr,
                ),
                MethodKind::Forward { cmd, prefix } => {
                    exec_forward(interp, key, method, &cmd, &prefix, call_args, typed)
                }
                MethodKind::Slot(op) => oo_match! {
                    op;
                    "-clear" => { slot_no_args(typed, method, call_args)?; slot_my_call(interp, key, "Set", &[Value::empty()]) },
                    "-append" | "-prepend" | "-appendifnew" | "-set" | "-remove" => apply_slot_op(interp, key, op, call_args),
                    "Get" | "Set" => Err(oo_error(interp, ec::TCL_OO_ABSTRACT_SLOT, "unimplemented")),
                    "Resolve" => { slot_one_arg(typed, method, "list", call_args)?; Ok(call_args[0].clone()) },
                    "ResolveClass" => { slot_one_arg(typed, method, "slotElement", call_args)?; Ok(slot_resolve_class(interp, &call_args[0])) },
                    "unknown" => {
                        if call_args.is_empty() || !call_args[0].as_str().starts_with('-') {
                            slot_my_call(interp, key, "--default-operation", call_args)
                        } else if index + 1 < chain.len() {
                            exec_chain_entry(interp, key_id, method_id, index + 1, chain, call_args, typed, typed_val, false, private_view, ctx, unknown_hdr, false)
                        } else {
                            Err(unknown_method_error(interp, key, method, private_view, ctx))
                        }
                    },
                    _ => Ok(Value::empty()),
                },
                MethodKind::SlotAccessor {
                    slot: _,
                    word,
                    which,
                } => exec_slot_accessor(interp, word, which, typed, method, call_args),
                MethodKind::PropAccessor { var, is_getter } => {
                    exec_prop_accessor(interp, key, &var, is_getter, call_args, typed)
                }
                MethodKind::Tcl => {
                    let ns_id = object_ns_id_of(interp, key);
                    let vars_hint = fresh_chain.then_some(entry.vars.as_ref()).flatten();
                    let (proc_def, prelink) = memoised_proc_def(
                        interp,
                        &entry.owner,
                        key,
                        &entry.def,
                        method_id,
                        ns_id,
                        vars_hint,
                        entry.private_vars.as_ref(),
                    );
                    if let Some(pl) = prelink {
                        interp.frame_prelink = Some(pl);
                    }
                    let mut args = Vec::new();
                    args.clear();
                    prepare_head_args(
                        interp, entry, typed, typed_val, method_id, method, &mut args,
                    );
                    args.extend_from_slice(call_args);
                    push_active(
                        interp,
                        key_id,
                        method_id,
                        chain,
                        index,
                        private_view,
                        ctx,
                        unknown_chain,
                    );
                    let was_fh_entry = scalar_flag(interp, "filter_handling");
                    scalar_flag_set(
                        interp,
                        "filter_handling",
                        entry.is_filter
                            || (was_fh_entry && !chain.first().is_some_and(|e| e.is_filter)),
                    );
                    let r = with_oo_name(interp, ns_id, |interp, ns| {
                        interp.call_proc(&proc_def, &args, typed, Some(ns))
                    });
                    scalar_flag_set(interp, "filter_handling", was_fh_entry);
                    cleanup_active(interp);
                    r
                }
            }
        })
    })
}

#[inline]
fn method_var_spec(
    name: perf_guard::SymId,
    target: Option<perf_guard::SymId>,
    slot: Option<u32>,
    has_colons: bool,
) -> MethodVarSpec {
    MethodVarSpec {
        target,
        name,
        slot,
        has_colons,
    }
}
#[allow(clippy::too_many_arguments)]
#[inline]
pub(super) fn exec_chain_simple(
    interp: &mut Interp,
    key_id: u32,
    method_id: u32,
    chain: &Rc<[ChainEntry]>,
    call_args: &[Value],
    typed: &str,
    typed_val: &Value,
    private_view: bool,
    ctx: Option<Owner>,
) -> Result<Value> {
    exec_chain_entry(
        interp,
        key_id,
        method_id,
        0,
        chain,
        call_args,
        typed,
        typed_val,
        false,
        private_view,
        ctx,
        2,
        false,
    )
}
#[allow(clippy::too_many_arguments)]
#[inline]
pub(super) fn exec_chain_cached(
    interp: &mut Interp,
    key_id: u32,
    method_id: u32,
    chain: &Rc<[ChainEntry]>,
    call_args: &[Value],
    typed: &str,
    typed_val: &Value,
    private_view: bool,
    ctx: Option<Owner>,
    unknown_chain: bool,
) -> Result<Value> {
    exec_chain_entry(
        interp,
        key_id,
        method_id,
        0,
        chain,
        call_args,
        typed,
        typed_val,
        true,
        private_view,
        ctx,
        2,
        unknown_chain,
    )
}
#[allow(clippy::too_many_arguments)]
#[inline]
pub(super) fn method_proc_def(
    body: &str,
    def_params: &[(String, Option<String>)],
    method: &str,
    src: Option<(Rc<str>, usize)>,
) -> ProcDef {
    let mut params: Vec<(String, Option<String>)> = vec![(method.to_string(), None)];
    params.extend(def_params.iter().cloned());
    ProcDef {
        params: Rc::from(params),
        body: Rc::from(body),
        statics: Rc::new(HashMap::default()),
        compiled: None,
        src_file: src.as_ref().map(|(f, _)| Rc::clone(f)),
        body_base: src.as_ref().map(|(_, l)| *l).unwrap_or(0),
        lambda_term: None,
        synthetic_method_param: true,
        body_braced: false,
        src_anchored: false,
        body_cl: None,
        qualified_name: Some(Rc::from(if method.starts_with("::") {
            method.to_string()
        } else {
            format!("::{method}")
        })),
    }
}
#[inline]
fn compile_method_proc(interp: &mut Interp, pd: &mut ProcDef, body: &str) {
    let shadows = interp.shadowed_tier1_folds();
    let mathop_folds = interp.mathop_fold_heads();
    let compiled = compile_proc_body_cl(
        &pd.params,
        body,
        interp.tier1_epoch,
        &shadows,
        &mathop_folds,
        !interp.debug.exec_traces.is_empty(),
        None,
        rtcl_parser::CompileDepth {
            base_levels: interp.num_levels,
            max_depth: interp.limits.max_call_depth,
        },
        interp.raw_strings,
        rtcl_vm::UnitKind::ProcBody,
        &*interp,
    );
    pd.compiled = compiled.map(|code| {
        interp.const_pool_insert(&code);
        interp.code_pages.install_bytecode(code)
    });
}
#[inline]
fn append_private_specs(
    interp: &mut Interp,
    specs: &mut Vec<MethodVarSpec>,
    names: &[&str],
    private: Option<&Rc<[(String, usize)]>>,
    pd: &ProcDef,
) {
    let compiled = pd
        .compiled
        .and_then(|addr| interp.code_pages.bytecode(addr));
    let slot_of = |name: &str| {
        compiled.and_then(|c| c.locals().iter().position(|l| l == name).map(|i| i as u32))
    };
    for (pname, epoch) in private.into_iter().flat_map(|p| p.iter()) {
        if names.contains(&pname.as_str())
            || specs
                .iter()
                .any(|s| interp.syms.borrow().get(s.name) == pname)
        {
            continue;
        }
        let suffix = format!("{epoch} : {pname}");
        let target = interp.syms.borrow_mut().intern(&suffix);
        let local = interp.syms.borrow_mut().intern(pname);
        specs.push(method_var_spec(local, Some(target), slot_of(pname), true));
    }
}
#[inline]
fn method_var_specs(
    interp: &mut Interp,
    def: &MethodDef,
    vars: Option<&Rc<[String]>>,
    private: Option<&Rc<[(String, usize)]>>,
    pd: &ProcDef,
) -> Vec<MethodVarSpec> {
    let names: Vec<&str> = def.params.iter().map(|(p, _)| p.as_str()).collect();
    let compiled = pd
        .compiled
        .and_then(|addr| interp.code_pages.bytecode(addr));
    let slot_of = |name: &str| {
        compiled.and_then(|c| c.locals().iter().position(|l| l == name).map(|i| i as u32))
    };
    let mut specs: Vec<MethodVarSpec> = vars
        .map(|v| &v[..])
        .unwrap_or(&[])
        .iter()
        .filter(|v| !names.contains(&v.as_str()))
        .map(|v| {
            let name_id = interp.syms.borrow_mut().intern(v);
            method_var_spec(name_id, None, slot_of(v), v.contains(':'))
        })
        .collect();
    append_private_specs(interp, &mut specs, &names, private, pd);
    specs
}
#[inline]
fn make_prelink_entry(interp: &mut Interp, ns: &str, spec: &MethodVarSpec) -> PrelinkEntry {
    let spec_name = interp.syms.borrow().get(spec.name).to_string();
    let (qualified, ns_part) = match spec.target {
        Some(suffix) => {
            let suf = interp.syms.borrow().get(suffix).to_string();
            let base = ns.strip_prefix("::").unwrap_or(ns);
            let q = if base.is_empty() {
                suf
            } else {
                format!("{base}::{suf}")
            };
            let q_id = interp.syms.borrow_mut().intern(&q);
            let ns_sym = interp.syms.borrow_mut().intern(ns);
            (q_id, ns_sym)
        }
        None => resolve_var_link(interp, ns, &spec_name),
    };
    PrelinkEntry {
        name: spec.name,
        qualified,
        ns_part,
        registered: core::cell::Cell::new(false),
        slot: spec.slot,
    }
}

pub(super) fn memoised_proc_def(
    interp: &mut Interp,
    owner: &Owner,
    key: &str,
    def: &MethodDef,
    method_id: u32,
    ns_id: u32,
    // perf-lint:expect(PERF009, reason = "memo keys on vars Rc pointer identity via Rc::ptr_eq")
    vars_hint: Option<&Rc<[String]>>,
    private_hint: Option<&Rc<[(String, usize)]>>,
) -> (Rc<ProcDef>, Option<FramePrelink>) {
    with_oo_name(interp, method_id, |interp, method| {
        with_oo_name(interp, ns_id, |interp, ns| {
            let vars = vars_hint
                .cloned()
                .or_else(|| owner_variables(interp, owner, key));
            let private = private_hint
                .cloned()
                .or_else(|| owner_private_variables(interp, owner, key));
            let same_identity = |e: &ProcMemoEntry| {
                e.method == method_id
                    && same_rc_opt(&e.vars, &vars)
                    && same_rc_opt(&e.private, &private)
            };
            let mut memo = take_proc_memo(interp, def.id);
            let mut promote: Option<(Rc<ProcDef>, Rc<[MethodVarSpec]>)> = None;
            let mut hit: Option<(Rc<ProcDef>, Option<FramePrelink>)> = None;
            if let Some(e) = memo.iter_mut().find(|e| same_identity(e)) {
                if e.var_specs.is_empty() {
                    hit = Some((Rc::clone(&e.def), None));
                } else if let Some((_, l)) = e.hot_links.iter().find(|(k, _)| *k == ns_id) {
                    hit = Some((Rc::clone(&e.def), Some(FramePrelink::Cached(Rc::clone(l)))));
                } else if e.last_miss_ns == Some(ns_id) {
                    e.last_miss_ns = None;
                    promote = Some((Rc::clone(&e.def), Rc::clone(&e.var_specs)));
                } else {
                    e.last_miss_ns = Some(ns_id);
                    hit = Some((
                        Rc::clone(&e.def),
                        Some(FramePrelink::Direct {
                            ns: ns.to_string(),
                            specs: Rc::clone(&e.var_specs),
                        }),
                    ));
                }
            }
            store_proc_memo(interp, def.id, memo);
            if let Some(hit) = hit {
                return hit;
            }
            let (proc_def, var_specs) = match promote {
                Some(pair) => pair,
                None => {
                    let body = oo!(interp).name_of(def.body).to_string();
                    let mut pd = method_proc_def(&body, &def.params, method, def.src.clone());
                    compile_method_proc(interp, &mut pd, &body);
                    let specs: Rc<[MethodVarSpec]> = Rc::from(method_var_specs(
                        interp,
                        def,
                        vars.as_ref(),
                        private.as_ref(),
                        &pd,
                    ));
                    let proc_def = Rc::new(pd);
                    let mut memo = take_proc_memo(interp, def.id);
                    if memo.len() >= PROC_MEMO_MAX {
                        memo.pop_front();
                    }
                    let empty_specs = specs.is_empty();
                    let entry = new_memo_entry(
                        vars.clone(),
                        private.clone(),
                        method_id,
                        Rc::clone(&proc_def),
                        Rc::clone(&specs),
                        (!empty_specs).then_some(ns_id),
                    );
                    memo.push_back(entry);
                    store_proc_memo(interp, def.id, memo);
                    if empty_specs {
                        return (proc_def, None);
                    }
                    return (
                        proc_def,
                        Some(FramePrelink::Direct {
                            ns: ns.to_string(),
                            specs,
                        }),
                    );
                }
            };
            let links: Rc<[PrelinkEntry]> = Rc::from(
                var_specs
                    .iter()
                    .map(|spec| make_prelink_entry(interp, ns, spec))
                    .collect::<Vec<_>>(),
            );
            {
                let mut memo = take_proc_memo(interp, def.id);
                if let Some(e) = memo.iter_mut().find(|e| same_identity(e)) {
                    if let Some(pos) = e.hot_links.iter().position(|(k, _)| *k == ns_id) {
                        e.hot_links.remove(pos);
                    }
                    if e.hot_links.len() >= PROC_HOT_LINKS_MAX {
                        e.hot_links.pop_front();
                    }
                    e.hot_links.push_back((ns_id, Rc::clone(&links)));
                }
                store_proc_memo(interp, def.id, memo);
            }
            (proc_def, Some(FramePrelink::Cached(links)))
        })
    })
}
#[inline]
fn note_phantom_if_absent(interp: &mut Interp, key: &str) {
    if !interp
        .var_arena
        .root()
        .contains(key.trim_start_matches(':'))
    {
        interp.global_note_phantom(key);
    }
}
#[inline]
fn active_private_suffix(interp: &mut Interp, name: &str) -> Option<String> {
    for a in active_stack(interp).iter().rev() {
        let Some(e) = a.chain.get(a.index) else {
            continue;
        };
        if matches!(&e.def.kind, MethodKind::Builtin("varname" | "variable")) {
            continue;
        }
        let list = e.private_vars.as_ref()?;
        return list
            .iter()
            .find(|(n, _)| n == name)
            .map(|(n, id)| format!("{} : {}", id, n));
    }
    None
}
#[inline]
fn link_private_var(interp: &mut Interp, fi: usize, name: &str, objkey: &str) -> bool {
    let name_sym = interp.syms.borrow_mut().intern(name);
    if let Some(UpvarLink::Global(g)) = interp.frames[fi].upvars.get(&name_sym).cloned() {
        if interp.syms.borrow().get(g) == objkey {
            return true;
        }
    }
    let slot = interp.frames[fi]
        .slot_index_of(name, &interp.code_pages)
        .map(|i| i as u32);
    let glink = UpvarLink::Global(interp.syms.borrow_mut().intern(objkey));
    interp.degrade_frame_link_sym(fi, name_sym, slot, &glink);
    if let Some(v) = interp
        .global_get(objkey)
        .cloned()
        .or_else(|| interp.global_get(name).cloned())
    {
        frame_local_insert(&mut interp.frames[fi], name.to_string(), v);
    }
    interp.frames[fi].upvars.insert(name_sym, glink);
    interp.shadow_prelink_var(fi, name);
    frame_log_link(&mut interp.frames[fi], name);
    false
}
#[inline]
pub(super) fn oo_variable_method(
    interp: &mut Interp,
    obj_ns: &str,
    call_args: &[Value],
) -> Result<Value> {
    let caller_ns = current_ns_str(interp);
    let objkey_prefix = format!("{obj_ns}::");
    for a in call_args {
        let name = a.as_str();
        let private_suffix = active_private_suffix(interp, name);
        if name.contains("::") {
            return Err(oo_runtime_error(
                interp,
                ec::TCL_UPVAR_INVERTED,
                format!("variable name \"{name}\" illegal: must not contain namespace separator"),
            ));
        }
        if split_array_ref(name).is_some() {
            return Err(oo_runtime_error(
                interp,
                ec::TCL_UPVAR_LOCAL_ELEMENT,
                format!("can't define \"{name}\": name refers to an element in an array"),
            ));
        }
        let frame_idx = interp.var_frame_idx();
        if let Some(fi) = frame_idx {
            let exists = interp
                .var_frame()
                .and_then(|f| frame_local_get(f, name))
                .is_some_and(|v| !v.is_unset());
            if exists {
                oo_bail!(interp; ec::TCL_UPVAR_EXISTS; format!("variable \"{name}\" already exists"));
            }
            let _ = fi;
        } else {
            let alias_key = interp.canonical_global_in(&caller_ns, name);
            if alias_key == format!("{objkey_prefix}{name}") {
                oo_bail!(interp; ec::TCL_UPVAR_SELF; "can't upvar from variable to itself");
            }
            if interp
                .var_arena
                .root()
                .get(&alias_key)
                .is_some_and(|v| v.has_value() || v.is_array())
            {
                oo_bail!(interp; ec::TCL_UPVAR_EXISTS; format!("variable \"{name}\" already exists"));
            }
        }
        let target_local = private_suffix.clone().unwrap_or_else(|| name.to_string());
        let objkey = if private_suffix.is_some() {
            format!("{}::{}", obj_ns.trim_start_matches(':'), target_local)
        } else {
            format!("{objkey_prefix}{target_local}")
        };
        interp.global_note_phantom(&objkey);
        if let Some(info) = interp.ns.namespaces.get_mut(obj_ns) {
            info.variables.insert(target_local.clone());
        }
        if let (Some(_), Some(fi)) = (&private_suffix, frame_idx) {
            if link_private_var(interp, fi, name, &objkey) {
                continue;
            }
        } else if let Some(_) = frame_idx {
            let ns_id = interp.syms.borrow_mut().intern(obj_ns);
            let prev = interp.replace_current_namespace(ns_id);
            let one = [Value::from_str("variable"), a.clone()];
            let r = interp.dispatch_values(&one);
            interp.set_current_namespace(prev);
            r?;
        } else {
            let alias_key = interp.canonical_global_in(&caller_ns, name);
            let target_sym = interp.syms.borrow_mut().intern(objkey.as_str());
            interp.var_arena.root_mut().set_link(&alias_key, target_sym);
            interp.top_flush();
            interp.top_slots = None;
        }
    }
    Ok(Value::empty())
}
pub(super) fn object_ns_of(interp: &Interp, key: &str) -> String {
    oo!(interp).obj_get(key).map_or_else(
        || "::".to_string(),
        |o| oo!(interp).name_of(o.ns).to_string(),
    )
}

#[inline]
pub(super) fn object_ns_id_of(interp: &Interp, key: &str) -> u32 {
    let root = oo_root_ns_id(interp);
    oo!(interp).obj_get(key).map_or(root, |o| o.ns)
}
#[inline]
pub(super) fn cache_entry_live(
    interp: &Interp,
    c: &OoCallCache,
    typed_val: &Value,
    method_val: &Value,
) -> bool {
    c.stamp == scalar_u64(interp, "mutation_ctr")
        && c.typed.same_allocation(typed_val)
        && c.method.same_allocation(method_val)
        && c.ns_sym == lookup_ns_sym(interp)
}
#[inline]
fn owner_ctx_id(interp: &Interp, owner: Option<Owner>, key: &str) -> u32 {
    owner
        .map(|o| match o {
            Owner::Object => oo!(interp).lookup_name(key).unwrap_or(0),
            Owner::Class(cid) => cid,
        })
        .unwrap_or(0)
}
#[inline]
fn current_method_owner(interp: &Interp) -> Option<Owner> {
    let act = active_stack(interp).last()?;
    if act.frame_depth + 1 != interp.frames.len() {
        return None;
    }
    act.chain.get(act.index).map(|e| e.owner)
}
#[inline]
pub(super) fn my_cache_hit(
    interp: &Interp,
    typed_val: &Value,
    method_val: &Value,
    ctx_id: u32,
) -> Option<usize> {
    for i in 0..2 {
        if let Some(c) = (&oo!(interp).caches.my_slots[i]).as_ref() {
            if c.ctx == ctx_id && cache_entry_live(interp, c, typed_val, method_val) {
                return Some(i);
            }
        }
    }
    None
}
#[inline]
pub(super) fn my_call_ctx(interp: &Interp, key: &str) -> Option<Owner> {
    let st = oo!(interp);
    let act = active_stack(interp).last()?;
    if act.frame_depth + 1 != interp.frames.len() {
        return None;
    }
    match act.chain.get(act.index).map(|e| e.owner) {
        Some(Owner::Object) => (st.name_of(act.obj) == key).then_some(Owner::Object),
        Some(Owner::Class(cid)) => Some(Owner::Class(cid)),
        None => None,
    }
}
#[inline]
pub(super) fn cache_entry(
    interp: &mut Interp,
    typed_val: &Value,
    method_val: &Value,
    key_id: u32,
    method_id: u32,
    ctx_id: u32,
    /* perf-lint:expect(PERF009, reason = "clones shared chain Rc into OoCallCache entry") */
    chain: &Rc<[ChainEntry]>,
) -> OoCallCache {
    OoCallCache {
        ns_sym: lookup_ns_sym(interp),
        stamp: scalar_u64(interp, "mutation_ctr"),
        typed: typed_val.clone(),
        method: method_val.clone(),
        key: key_id,
        method_id,
        ctx: ctx_id,
        chain: Rc::clone(chain),
    }
}
#[inline]
fn torn_down_error(interp: &mut Interp, method: &str) -> Error {
    set_error_code(interp, &ec::lookup_method(method));
    Error::Msg(format!(
        "impossible to invoke method \"{method}\": no defined method or unknown method"
    ))
}
#[inline]
fn dispatch_chain(
    interp: &mut Interp,
    key: &str,
    method: &str,
    chain0: Rc<[ChainEntry]>,
    include_private: bool,
    was_fh: bool,
) -> Rc<[ChainEntry]> {
    let public_internal = !include_private && chain0.first().is_some_and(|e| e.internal);
    if public_internal {
        return Rc::clone(&oo!(interp).caches.empty_chain);
    }
    if was_fh || matches!(method, "create" | "new" | "destructor" | "constructor") {
        return chain0;
    }
    let any_obj_filters = oo!(interp)
        .obj_get(key)
        .is_some_and(|o| !o.filters().is_empty());
    let fdecl = if any_obj_filters || scalar_flag(interp, "has_any_class_filter") {
        super::info::filter_declarers(interp, key, false)
    } else {
        Vec::new()
    };
    if fdecl.is_empty() {
        return chain0;
    }
    let mut entries: Vec<ChainEntry> = Vec::new();
    for (f, declarer) in &fdecl {
        let declarer_id = oo!(interp).lookup_name(declarer);
        let (fchain, _) = chain_for(interp, key, f, true, None);
        for mut e in fchain.iter().cloned() {
            e.is_filter = true;
            e.filter_declarer = declarer_id;
            e.name = f.clone();
            entries.push(e);
        }
    }
    if entries.is_empty() {
        chain0
    } else {
        entries.extend(chain0.iter().cloned());
        Rc::from(entries)
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn invoke_method(
    interp: &mut Interp,
    key: &str,
    method: &str,
    method_val: &Value,
    call_args: &[Value],
    typed: &str,
    typed_val: &Value,
    include_private: bool,
    ctx: Option<Owner>,
) -> Result<Value> {
    if flag_contains(interp, key, "torn_down") {
        return Err(torn_down_error(interp, method));
    }
    let lctx = ctx.or_else(|| my_call_ctx(interp, key));
    let (chain0, method_id) = chain_for(interp, key, method, include_private, lctx);
    let was_fh = scalar_flag(interp, "filter_handling");
    let chain = dispatch_chain(interp, key, method, chain0, include_private, was_fh);
    if chain.is_empty() {
        let mut uargs: Vec<Value> = vec![Value::from_str(method)];
        uargs.extend_from_slice(call_args);
        if let Some(v) = exec_unknown_chain(
            interp,
            key,
            typed,
            typed_val,
            &uargs,
            include_private,
            lctx,
            1,
        )? {
            return Ok(v);
        }
        return Err(unknown_method_error(
            interp,
            key,
            method,
            include_private,
            lctx,
        ));
    }
    let key_id = oo_mut!(interp).intern_name(key);
    let ctx_id = owner_ctx_id(interp, if include_private { ctx } else { lctx }, key);
    let entry = cache_entry(
        interp, typed_val, method_val, key_id, method_id, ctx_id, &chain,
    );
    if include_private {
        let idx = (oo!(interp).caches.my_slot_next & 1) as usize;
        oo_mut!(interp).caches.my_slot_next = (idx as u8 + 1) & 1;
        oo_mut!(interp).caches.my_slots[idx] = Some(entry);
    } else {
        oo_mut!(interp).caches.obj_slot = Some(entry);
    }
    exec_chain_cached(
        interp,
        key_id,
        method_id,
        &chain,
        call_args,
        typed,
        typed_val,
        include_private,
        lctx,
        false,
    )
}
#[inline]
fn exec_unknown_chain(
    interp: &mut Interp,
    key: &str,
    typed: &str,
    typed_val: &Value,
    call_args: &[Value],
    private_view: bool,
    ctx: Option<Owner>,
    unknown_hdr: usize,
) -> Result<Option<Value>> {
    let (uchain, umethod_id) = chain_for(interp, key, "unknown", true, None);
    if uchain.is_empty() {
        return Ok(None);
    }
    let key_id = oo_mut!(interp).intern_name(key);
    exec_chain_entry(
        interp,
        key_id,
        umethod_id,
        0,
        &uchain,
        call_args,
        typed,
        typed_val,
        false,
        private_view,
        ctx,
        unknown_hdr,
        true,
    )
    .map(Some)
}

#[inline]
pub(super) fn invoke_unknown_chain(
    interp: &mut Interp,
    key: &str,
    typed: &str,
    private_view: bool,
    ctx: Option<Owner>,
    unknown_hdr: usize,
) -> Result<Value> {
    if oo!(interp).lookup_name(key).is_none() {
        oo_bail!(invalid typed);
    }
    let typed_val = Value::from_str(typed);
    match exec_unknown_chain(
        interp,
        key,
        typed,
        &typed_val,
        &[],
        private_view,
        ctx,
        unknown_hdr,
    )? {
        Some(v) => Ok(v),
        None => Err(wrong_args(typed, 2, 1, "method ?arg ...?")),
    }
}

#[inline]
fn chain_kind(plain_class: bool, include_private: bool) -> ChainKind {
    match (plain_class, include_private) {
        (true, true) => ChainKind::ClassPrivate,
        (true, false) => ChainKind::ClassPublic,
        (false, true) => ChainKind::ObjPrivate,
        (false, false) => ChainKind::ObjPublic,
    }
}
#[inline]
pub(super) fn chain_for(
    interp: &mut Interp,
    key: &str,
    method: &str,
    include_private: bool,
    ctx: Option<super::Owner>,
) -> (Rc<[ChainEntry]>, u32) {
    let plain_class: Option<u32> = oo!(interp)
        .obj_get(key)
        .filter(|o| o.is_plain_dispatch())
        .map(|o| o.class);
    let kind = chain_kind(plain_class.is_some(), include_private);
    let ctxu = owner_ctx_id(interp, ctx, key);
    if let (Some(target), Some(method_id)) = (
        plain_class.or_else(|| oo!(interp).lookup_name(key)),
        oo!(interp).lookup_name(method),
    ) {
        let ck = ChainCacheKey {
            target,
            method: method_id,
            kind,
            ctx: ctxu,
        };
        if let Some(chain) = oo!(interp)
            .caches
            .get_chain(ck, scalar_u64(interp, "mutation_ctr"))
        {
            return (chain, method_id);
        }
    }
    let built = build_chain(interp, key, method, include_private, ctx);
    let chain = if built.is_empty() {
        Rc::clone(&oo!(interp).caches.empty_chain)
    } else {
        Rc::from(built)
    };
    let target = plain_class.unwrap_or_else(|| oo_mut!(interp).intern_name(key));
    let method_id = oo_mut!(interp).intern_name(method);
    let ck = ChainCacheKey {
        target,
        method: method_id,
        kind,
        ctx: ctxu,
    };
    let mctr = scalar_u64(interp, "mutation_ctr");
    oo_mut!(interp)
        .caches
        .put_chain(ck, mctr, Rc::clone(&chain));
    (chain, method_id)
}
pub(super) extern "Rust" fn cmd_oo_object(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let typed = args[0].as_str();
    let Some(key_id) = resolve_object_key_id(interp, typed) else {
        oo_bail!(invalid typed);
    };
    if args.len() >= 2 && flag_contains(interp, oo!(interp).name_of(key_id), "torn_down") {
        return Err(torn_down_error(interp, args[1].as_str()));
    }
    if args.len() >= 2 {
        let key_name = oo!(interp).name_of(key_id).to_string();
        let fast_ctx_id = match my_call_ctx(interp, &key_name) {
            Some(Owner::Class(cid)) => cid,
            _ => 0,
        };
        let cached_hit = {
            let st = oo!(interp);
            st.caches.obj_slot.as_ref().and_then(|c| {
                if c.ctx == fast_ctx_id && cache_entry_live(interp, c, &args[0], &args[1]) {
                    Some((c.key, c.method_id, Rc::clone(&c.chain)))
                } else {
                    None
                }
            })
        };
        if let Some((k, m, ch)) = cached_hit {
            return exec_chain_cached(
                interp,
                k,
                m,
                &ch,
                &args[2..],
                typed,
                &args[0],
                false,
                None,
                true,
            );
        }
    }
    if args.len() < 2 {
        return with_oo_name(interp, key_id, |interp, key| {
            invoke_unknown_chain(interp, key, typed, false, None, 1)
        });
    }
    let method = args[1].as_str();
    with_oo_name(interp, key_id, |interp, key| {
        invoke_method(
            interp,
            key,
            method,
            &args[1],
            &args[2..],
            typed,
            &args[0],
            false,
            None,
        )
    })
}
#[inline]
pub(super) fn find_class_props(
    interp: &Interp,
    class: &str,
    writable: bool,
    acc: &mut Vec<String>,
    depth: usize,
) {
    if depth > 64 {
        return;
    }
    let Some(cl) = oo!(interp).class_of(class).cloned() else {
        return;
    };
    for n in cl.properties.side(writable) {
        push_unique(acc, n);
    }
    if class == "::oo::object" {
        return;
    }
    for m in cl.mixins.iter().chain(&cl.superclasses) {
        find_class_props(interp, m, writable, acc, depth + 1);
    }
}
#[inline]
pub(super) fn all_object_props(interp: &Interp, key: &str, writable: bool) -> Vec<String> {
    let mut acc: Vec<String> = Vec::new();
    if let Some(o) = oo!(interp).obj_get(key) {
        if let Some(ps) = o.properties() {
            for n in ps.side(writable) {
                push_unique(&mut acc, n);
            }
        }
        for m in o.mixins() {
            find_class_props(interp, m, writable, &mut acc, 0);
        }
        find_class_props(interp, oo!(interp).name_of(o.class), writable, &mut acc, 0);
    }
    acc.sort();
    acc
}
#[inline]
pub(super) fn all_class_props(interp: &Interp, class_key: &str, writable: bool) -> Vec<String> {
    let mut acc: Vec<String> = Vec::new();
    find_class_props(interp, class_key, writable, &mut acc, 0);
    acc.sort();
    acc
}
#[inline]
fn index_pos(candidates: &[String], typed: &str) -> Option<usize> {
    if let Some(p) = candidates.iter().position(|c| c == typed) {
        return Some(p);
    }
    let mut hit = None;
    let mut count = 0;
    for (i, c) in candidates.iter().enumerate() {
        if c.starts_with(typed) {
            hit = Some(i);
            count += 1;
        }
    }
    (count == 1).then_some(hit).flatten()
}
#[inline]
fn prop_lookup(interp: &mut Interp, key: &str, typed: &str, writable: bool) -> Result<String> {
    let candidates = all_object_props(interp, key, writable);
    if let Some(i) = index_pos(&candidates, typed) {
        return Ok(candidates[i].clone());
    }
    let other = all_object_props(interp, key, !writable);
    if let Some(i) = index_pos(&other, typed) {
        oo_bail!(interp; &ec::lookup_index("property", typed); format!("property \"{}\" is {} only", other[i], if writable { "read" } else { "write" }));
    }
    let menu = render_or_list_oxford(&candidates);
    let msg = if candidates.is_empty() {
        format!("bad property \"{typed}\": no valid options")
    } else {
        format!("bad property \"{typed}\": must be {menu}")
    };
    Err(oo_error(interp, &ec::lookup_index("property", typed), msg))
}

#[inline]
fn cfg_call(
    interp: &mut Interp,
    obj_key: &str,
    stored: &str,
    value: Option<Value>,
    action: &str,
) -> Result<Value> {
    let prefix = if value.is_some() { "Write" } else { "Read" };
    let impl_name = format!("<{prefix}Prop{stored}>");
    let mycmd = format!("{}::my", object_ns_of(interp, obj_key));
    let mut words = vec![Value::from_str(&mycmd), Value::from_str(&impl_name)];
    words.extend(value);
    let r = interp.dispatch_values(&words);
    match r {
        Err(e) if e.is_continue() || e.is_break() => {
            let what = if e.is_continue() { "continue" } else { "break" };
            Err(Error::Msg(format!(
                "property {action} for {stored} did a {what}"
            )))
        }
        other => other,
    }
}

#[inline]
pub(super) fn cfg_get(interp: &mut Interp, obj_key: &str, stored: &str) -> Result<Value> {
    cfg_call(interp, obj_key, stored, None, "getter")
}
#[inline]
pub(super) fn cfg_set(
    interp: &mut Interp,
    obj_key: &str,
    stored: &str,
    value: Value,
) -> Result<Value> {
    cfg_call(interp, obj_key, stored, Some(value), "setter")
}
#[inline]
pub(super) fn cmd_configure(
    interp: &mut Interp,
    obj_key: &str,
    args: &[Value],
    typed: &str,
) -> Result<Value> {
    let saved = scalar_flag(interp, "prop_cfg_busy");
    scalar_flag_set(interp, "prop_cfg_busy", true);
    set_suspended_busy_table(interp, true);
    let r = configure_impl(interp, obj_key, args, typed);
    scalar_flag_set(interp, "prop_cfg_busy", saved);
    set_suspended_busy_table(interp, saved);
    r
}
#[inline]
fn configure_impl(
    interp: &mut Interp,
    obj_key: &str,
    args: &[Value],
    typed: &str,
) -> Result<Value> {
    if args.is_empty() {
        let mut out: Vec<Value> = Vec::new();
        for name in all_object_props(interp, obj_key, false) {
            let v = cfg_get(interp, obj_key, &name)?;
            out.push(Value::from_str(&name));
            out.push(v);
        }
        return Ok(Value::from_list(&out));
    }
    if args.len() == 1 {
        let stored = prop_lookup(interp, obj_key, args[0].as_str(), false)?;
        return cfg_get(interp, obj_key, &stored);
    }
    if args.len() % 2 != 0 {
        oo_bail!(wrong &format!("{typed} configure"); 2; args.len() + 1; "?-option value ...?");
    }
    let mut i = 0;
    while i < args.len() {
        let stored = prop_lookup(interp, obj_key, args[i].as_str(), true)?;
        cfg_set(interp, obj_key, &stored, args[i + 1].clone())?;
        i += 2;
    }
    Ok(Value::empty())
}

#[inline]
pub(super) extern "Rust" fn cmd_oo_classvariable(
    interp: &mut Interp,
    args: &[Value],
) -> Result<Value> {
    if args.len() < 2 {
        oo_bail!(wrong "classvariable"; 2; args.len(); "name ...");
    }
    let owner = active_stack(interp)
        .last()
        .and_then(|a| a.chain.get(a.index).map(|e| e.owner));
    let ns = match owner {
        Some(Owner::Class(cid)) => oo!(interp)
            .obj_get(oo!(interp).name_of(cid))
            .map(|x| oo!(interp).name_of(x.ns).to_string()),
        _ => None,
    };
    let Some(ns) = ns else {
        oo_bail!(interp; ec::TCL_OO_UNMATCHED_CONTEXT; "method not defined by a class");
    };
    for a in &args[1..] {
        let v = a.as_str();
        if v.find('(').is_some_and(|i| v[i + 1..].contains(')')) {
            oo_bail!(interp; ec::TCL_UPVAR_LOCAL_ELEMENT; format!("bad variable name \"{v}\": can't create a scalar variable that looks like an array element"));
        }
        if v.contains("::") {
            oo_bail!(interp; ec::TCL_UPVAR_LOCAL_ELEMENT; format!("bad variable name \"{v}\": can't create a local variable with a namespace separator in it"));
        }
    }
    let prev = interp.current_namespace;
    let target_ns = interp.syms.borrow_mut().intern(&ns);
    interp.set_current_namespace(target_ns);
    let mut r = Ok(Value::empty());
    for a in &args[1..] {
        let one = [Value::from_str("variable"), a.clone()];
        if let Err(e) = cmd_variable(interp, &one) {
            r = Err(e);
            break;
        }
    }
    interp.set_current_namespace(prev);
    r
}

#[inline]
pub(crate) fn active_obj_ns(interp: &Interp) -> Option<String> {
    let st = oo!(interp);
    let a = active_stack(interp).last()?;
    let o = st.obj_get(st.name_of(a.obj))?;
    Some(st.name_of(o.ns).to_string())
}
#[inline]
fn oo_callback_impl(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let typed = args[0].as_str();
    let ns = active_obj_ns(interp)
        .ok_or_else(|| Error::Msg(format!("{typed} may only be called from inside a method")))?;
    let mut out = vec![Value::from_str(&format!("{ns}::my"))];
    out.extend_from_slice(&args[1..]);
    Ok(Value::from_list(&out))
}
#[inline]
pub(crate) extern "Rust" fn cmd_oo_mymethod(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    oo_callback_impl(interp, args)
}
#[inline]
pub(crate) extern "Rust" fn cmd_oo_callback(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    oo_callback_impl(interp, args)
}
#[inline]
pub(crate) extern "Rust" fn cmd_oo_link(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let ctx_err = || Error::Msg("link may only be called from inside a method".to_string());
    let act = active_stack(interp).last().cloned().ok_or_else(ctx_err)?;
    let ns = active_obj_ns(interp).ok_or_else(ctx_err)?;
    let my_cmd = format!("{ns}::my");
    let my_exists = linked_owner(interp, TBL_MY_COMMANDS, &my_cmd).is_some()
        || resolve_virtual_my_owner(interp, &my_cmd).is_some();
    if !my_exists {
        oo_bail!(msg "cannot link to non-existent callback handle".to_string());
    }
    let owner = oo!(interp).name_of(act.obj).to_string();
    for raw in &args[1..] {
        let l = raw
            .as_list_strict()
            .map_err(|e| Error::runtime(e.message, ErrorCode::Generic))?;
        let (src, dst) = match l.as_slice() {
            [one] => (one.as_str().to_string(), one.as_str().to_string()),
            [a, b] => (a.as_str().to_string(), b.as_str().to_string()),
            _ => {
                oo_bail!(msg "bad link description; must only have one or two elements".to_string())
            }
        };
        let full_src = if src.starts_with("::") {
            src
        } else {
            format!("{ns}::{src}")
        };
        let alias_args = [
            Value::from_str("alias"),
            Value::from_str(&full_src),
            Value::from_str(&my_cmd),
            Value::from_str(&dst),
        ];
        rtcl_vm::interp::commands::introspect::cmd_alias(interp, &alias_args)?;
        linked_cmds_add(interp, &owner, &full_src);
    }
    Ok(Value::empty())
}

#[inline]
pub(crate) fn cleanup_linked_cmds(interp: &mut Interp, owner: &str) {
    let cmds = linked_cmds_take(interp, owner);
    if cmds.is_empty() {
        return;
    }
    for src in cmds {
        interp.aliases.remove(&src);
        if interp.cmd.builtin_remove(&src).is_some() {
            interp.cmd_category_remove(&src);
            interp.cmd_meta_remove(&src);
            interp.note_delete_command(&src);
        }
        interp
            .sub
            .alias_tokens
            .retain(|_, k| k.as_str() != src.as_str());
    }
    interp.invalidate(InvalidationReason::TableMutated);
}
#[inline]
fn my_command_key(interp: &Interp, typed: &str) -> Option<String> {
    let cmd_key = qualify(lookup_ns(interp).as_str(), typed);
    let q = format!("::{}", typed.trim_start_matches("::"));
    linked_owner(interp, TBL_MY_COMMANDS, &cmd_key)
        .or_else(|| resolve_virtual_my_owner(interp, &cmd_key))
        .or_else(|| linked_owner(interp, TBL_MY_COMMANDS, typed))
        .or_else(|| linked_owner(interp, TBL_MY_COMMANDS, &q))
}
#[inline]
pub(super) extern "Rust" fn cmd_oo_my(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let typed = args[0].as_str();
    let ctx = if args.len() >= 2 {
        match current_method_owner(interp) {
            None => None,
            Some(owner) => {
                let ctx_id = match owner {
                    Owner::Class(cid) => cid,
                    Owner::Object => 0,
                };
                my_cache_hit(interp, &args[0], &args[1], ctx_id).map(|i| {
                    let st = oo!(interp);
                    let c = st.caches.my_slots[i].as_ref().unwrap();
                    (c.key, c.method_id, Rc::clone(&c.chain), c.ctx)
                })
            }
        }
    } else {
        None
    };
    if let Some((key_id, method_id, chain, cctx)) = ctx {
        let cowner = match cctx {
            0 => None,
            id if id == key_id => Some(Owner::Object),
            id => Some(Owner::Class(id)),
        };
        return exec_chain_cached(
            interp,
            key_id,
            method_id,
            &chain,
            &args[2..],
            typed,
            &args[0],
            true,
            cowner,
            false,
        );
    }
    let key = my_command_key(interp, typed).ok_or_else(|| Error::invalid_command(typed))?;
    if args.len() < 2 {
        return invoke_unknown_chain(interp, &key, typed, true, my_call_ctx(interp, &key), 1);
    }
    let method = args[1].as_str();
    let ctx = my_call_ctx(interp, &key);
    invoke_method(
        interp,
        &key,
        method,
        &args[1],
        &args[2..],
        typed,
        &args[0],
        true,
        ctx,
    )
}

#[inline]
fn myclass_owner_key(interp: &Interp, typed: &str) -> Option<String> {
    let cmd_key = qualify(lookup_ns(interp).as_str(), typed);
    let qualified_typed = format!("::{}", typed.trim_start_matches("::"));
    linked_owner(interp, TBL_MYCLASS_COMMANDS, &cmd_key)
        .or_else(|| linked_owner(interp, TBL_MYCLASS_COMMANDS, typed))
        .or_else(|| linked_owner(interp, TBL_MYCLASS_COMMANDS, &qualified_typed))
        .or_else(|| resolve_virtual_myclass_owner(interp, &cmd_key))
}
#[inline]
pub(super) extern "Rust" fn cmd_oo_myclass(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let typed = args[0].as_str();
    if args.len() >= 2 {
        let ctx_id = match current_method_owner(interp) {
            Some(Owner::Class(cid)) => cid,
            _ => 0,
        };
        if let Some(i) = my_cache_hit(interp, &args[0], &args[1], ctx_id) {
            let (key_id, method_id, chain) = {
                let st = oo!(interp);
                let c = st.caches.my_slots[i].as_ref().unwrap();
                (c.key, c.method_id, Rc::clone(&c.chain))
            };
            let ctx = my_call_ctx(interp, oo!(interp).name_of(key_id));
            return exec_chain_cached(
                interp,
                key_id,
                method_id,
                &chain,
                &args[2..],
                typed,
                &args[0],
                true,
                ctx,
                false,
            );
        }
    }
    let owner = myclass_owner_key(interp, typed).ok_or_else(|| Error::invalid_command(typed))?;
    if args.len() < 2 {
        oo_bail!(wrong typed; 2; args.len(); "methodName ?arg ...?");
    }
    let class_id = oo!(interp)
        .obj_get(owner.as_str())
        .map(|o| o.class)
        .ok_or_else(|| Error::invalid_command(typed))?;
    let method = args[1].as_str();
    with_oo_name(interp, class_id, |interp, class_key| {
        invoke_method(
            interp,
            class_key,
            method,
            &args[1],
            &args[2..],
            typed,
            &args[0],
            true,
            my_call_ctx(interp, class_key),
        )
    })
}
pub(super) const SELF_SUBCMDS: &str =
    "call caller class filter method namespace next object target";

pub(super) fn resolve_sub<'a>(word: &str, list: &'a str) -> Option<&'a str> {
    let mut prefix_hit: Option<&'a str> = None;
    let mut prefix_count = 0usize;
    for item in list.split_whitespace() {
        if item == word {
            return Some(item);
        }
        if item.starts_with(word) {
            prefix_hit = Some(item);
            prefix_count += 1;
        }
    }
    (prefix_count == 1).then_some(prefix_hit).flatten()
}

#[inline]
pub(super) fn chain_desc(interp: &Interp, entry: &ChainEntry, unknown_chain: bool) -> Value {
    let owner = owner_word(interp, &entry.owner);
    let owner = owner.as_str();
    let kind = if entry.is_filter {
        "filter"
    } else if unknown_chain {
        "unknown"
    } else if entry.def.private {
        "private"
    } else {
        "method"
    };
    super::info::call_chain_item(
        kind,
        &entry.name,
        owner,
        &super::info::call_entry_detail(interp, &entry.def),
    )
}
#[inline]
fn filtering_entry(act: &ActiveMethod) -> Result<&ChainEntry> {
    let e = act
        .chain
        .get(act.index)
        .ok_or_else(|| Error::Msg("not inside a filtering context".to_string()))?;
    if e.is_filter {
        Ok(e)
    } else {
        Err(Error::Msg("not inside a filtering context".to_string()))
    }
}
#[inline]
fn self_class_value(interp: &mut Interp, act: &ActiveMethod, obj_name: &str) -> Result<Value> {
    match act.chain.get(act.index).map(|e| e.owner) {
        Some(Owner::Class(cid)) => Ok(Value::from_str(oo!(interp).name_of(cid))),
        Some(Owner::Object) => Err(oo_error(
            interp,
            ec::TCL_OO_UNMATCHED_CONTEXT,
            "method not defined by a class",
        )),
        None => Ok(Value::from_str(&object_class_of(interp, obj_name))),
    }
}
#[inline]
fn self_call_value(interp: &Interp, act: &ActiveMethod) -> Value {
    let uc = act.unknown_chain;
    let descs: Vec<Value> = act
        .chain
        .iter()
        .map(|e| chain_desc(interp, e, uc))
        .collect();
    Value::from_list(&[Value::from_list(&descs), Value::from_int(act.index as i64)])
}
#[inline]
fn self_next_value(interp: &Interp, act: &ActiveMethod) -> Value {
    let Some(e) = act.chain.get(act.index + 1) else {
        return Value::from_list(&[]);
    };
    let owner = match e.owner {
        Owner::Object => String::new(),
        Owner::Class(cid) => oo!(interp).name_of(cid).to_string(),
    };
    Value::from_list(&[Value::from_str(&owner), Value::from_str(&e.name)])
}
#[inline]
fn self_filter_value(
    interp: &Interp,
    act: &ActiveMethod,
    obj_name: &str,
    entry_name: &str,
) -> Result<Value> {
    let e = filtering_entry(act)?;
    let (dname, dtype) = match e
        .filter_declarer
        .filter(|id| oo!(interp).obj_get(oo!(interp).name_of(*id)).is_some())
    {
        Some(id) => (oo!(interp).name_of(id).to_string(), "class"),
        None => (obj_name.to_string(), "object"),
    };
    Ok(Value::from_list(&[
        Value::from_str(&dname),
        Value::from_str(dtype),
        Value::from_str(entry_name),
    ]))
}
#[inline]
fn self_target_value(interp: &Interp, act: &ActiveMethod) -> Result<Value> {
    filtering_entry(act)?;
    let t = act.chain[act.index..]
        .iter()
        .find(|e| !e.is_filter)
        .ok_or_else(|| Error::Msg("not inside a filtering context".to_string()))?;
    let owner = match t.owner {
        Owner::Object => String::new(),
        Owner::Class(cid) => oo!(interp).name_of(cid).to_string(),
    };
    Ok(Value::from_list(&[
        Value::from_str(&owner),
        Value::from_str(&t.name),
    ]))
}
#[inline]
pub(super) extern "Rust" fn cmd_oo_self(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return match top_active(interp) {
            Some(a) => Ok(Value::from_str(oo!(interp).name_of(a.obj))),
            None => Err(context_required(interp, "self")),
        };
    }
    let word = args[1].as_str();
    if args.len() > 2 {
        oo_bail!(wrong "self"; 2; args.len(); "subcommand");
    }
    let Some(sub) = resolve_sub(word, SELF_SUBCMDS) else {
        let msg = format!(
            "bad subcommand \"{word}\": must be {}",
            render_words_oxford(SELF_SUBCMDS)
        );
        return Err(Error::runtime(msg, ErrorCode::Generic));
    };
    let act = match top_active(interp) {
        Some(a) => a,
        None => return Err(context_required(interp, "self")),
    };
    let obj_name = oo!(interp).name_of(act.obj).to_string();
    let method_name = oo!(interp).name_of(act.method).to_string();
    let entry_name = act
        .chain
        .get(act.index)
        .map_or(method_name.as_str(), |e| e.name.as_str())
        .to_string();
    oo_match! { sub; "object" => Ok(Value::from_str(&obj_name)), "class" => self_class_value(interp, &act, &obj_name), "namespace" => Ok(Value::from_str(&object_ns_of(interp, &obj_name))), "method" => Ok(Value::from_str(&entry_name)), "call" => Ok(self_call_value(interp, &act)), "next" => Ok(self_next_value(interp, &act)), "filter" => self_filter_value(interp, &act, &obj_name, &entry_name), "target" => self_target_value(interp, &act), "caller" => Err(Error::Msg("caller is not an object".to_string())), _ => Err(Error::invalid_command("self")), }
}

#[inline]
pub(super) fn object_class_of(interp: &Interp, key: &str) -> String {
    oo!(interp)
        .obj_get(key)
        .map(|o| oo!(interp).name_of(o.class).to_string())
        .unwrap_or_default()
}
#[allow(clippy::too_many_arguments)]
#[inline]
fn run_next(
    interp: &mut Interp,
    act: &ActiveMethod,
    next_index: usize,
    call_args: &[Value],
    typed: &str,
    typed_val: &Value,
    unknown_hdr: usize,
) -> Result<Value> {
    let saved_ns = interp.current_namespace;
    if let Some(cn) = interp.frames.get(act.frame_depth).and_then(|f| f.call_ns) {
        interp.set_current_namespace(cn);
    }
    let r = exec_chain_entry(
        interp,
        act.obj,
        act.method,
        next_index,
        &act.chain,
        call_args,
        typed,
        typed_val,
        false,
        act.private_view,
        act.ctx,
        unknown_hdr,
        false,
    );
    interp.set_current_namespace(saved_ns);
    if let Err(e) = &r {
        if interp.err_is_error(e) && !interp.error_state.stack.call_body() {
            set_tcloo_next_inner(interp);
        }
    }
    r
}
#[inline]
pub(super) extern "Rust" fn cmd_oo_next(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let act = match top_active(interp) {
        Some(a) => a,
        None => return Err(context_required(interp, "next")),
    };
    let next_index = act.index + 1;
    if act.chain_invalid || next_index >= act.chain.len() {
        set_tcloo_next_inner(interp);
        let msg = match oo!(interp).name_of(act.method) {
            "destructor" => "no next destructor implementation",
            "constructor" => "no next constructor implementation",
            _ => "no next method implementation",
        };
        return Err(Error::Msg(msg.to_string()));
    }
    let call_args: Vec<Value> = args[1..].to_vec();
    let mut l0 = vec![Value::from_str("next")];
    l0.extend(args[1..].iter().cloned());
    interp.frame_level0_args = Some(rtcl_vm::interp::Level0View::from_owned(l0));
    interp.frame_next_call = true;
    let typed_val = Value::from_str("next");
    run_next(interp, &act, next_index, &call_args, "next", &typed_val, 1)
}
#[inline]
fn next_method_type(interp: &Interp, act: &ActiveMethod) -> &'static str {
    match oo!(interp).name_of(act.method) {
        "destructor" => "destructor",
        "constructor" => "constructor",
        _ => "method",
    }
}
#[inline]
pub(super) extern "Rust" fn cmd_oo_nextto(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let act = match top_active(interp) {
        Some(a) => a,
        None => return Err(context_required(interp, args[0].as_str())),
    };
    if args.len() < 2 {
        oo_bail!(wrong args[0].as_str(); 2; args.len(); "class ?arg...?");
    }
    let typed = args[1].as_str();
    let Some(target_id) = resolve_object_key_id(interp, typed) else {
        return Err(does_not_refer!(interp, true, typed));
    };
    if !oo!(interp)
        .objects
        .get(&target_id)
        .is_some_and(|o| o.is_class())
    {
        oo_bail!(interp; &ec::lookup_class(&tcl_quote(typed)); format!("\"{typed}\" is not a class"));
    }
    let start = act.index + 1;
    let hit = act.chain[start..]
        .iter()
        .position(|e| !e.is_filter && e.owner == Owner::Class(target_id))
        .map(|p| start + p);
    let next_index = match hit {
        Some(i) => i,
        None => {
            let method_type = next_method_type(interp, &act);
            let earlier = act.chain[..=act.index]
                .iter()
                .any(|e| !e.is_filter && e.owner == Owner::Class(target_id));
            if earlier {
                oo_bail!(interp; ec::TCL_OO_CLASS_NOT_REACHABLE; format!("{method_type} implementation by \"{typed}\" not reachable from here"));
            }
            oo_bail!(interp; ec::TCL_OO_CLASS_NOT_THERE; format!("{method_type} has no non-filter implementation by \"{typed}\""));
        }
    };
    let call_args: Vec<Value> = args[2..].to_vec();
    interp.frame_level0_args = Some(rtcl_vm::interp::Level0View::from_owned(args.to_vec()));
    interp.frame_next_call = true;
    let typed_head = format!("{} {}", tcl_quote(args[0].as_str()), tcl_quote(typed));
    let typed_val = Value::from_str(&typed_head);
    run_next(
        interp,
        &act,
        next_index,
        &call_args,
        &typed_head,
        &typed_val,
        2,
    )
}

#[inline]
pub(super) fn context_required(interp: &mut Interp, cmd: &str) -> Error {
    oo_error(
        interp,
        ec::TCL_OO_CONTEXT_REQUIRED,
        format!("{cmd} may only be called from inside a method"),
    )
}
#[inline]
pub(super) fn set_tcloo_next_inner(interp: &mut Interp) {
    interp
        .error_state
        .stack
        .set_pending_inner(Some("tclooNext".to_string()));
    interp.error_state.stack.set_call_body(false);
}
