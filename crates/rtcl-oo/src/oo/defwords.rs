use super::*;
use rtcl_vm::interp::commands::list::set_error_code;
use rtcl_vm::interp::commands::namespace::{dispatch_in_namespace_body, qualify};
use rtcl_vm::interp::commands::proc::body_provenance;
use rtcl_vm::interp::error_code as ec;
use rtcl_vm::interp::usage::wrong_args as tcl_wrong_args;
use rtcl_vm::value::tcl_quote;

#[inline]
fn require_defns_ns(interp: &mut Interp, target_key: &str, for_class: bool) -> Result<String> {
    resolve_defns_ns(interp, target_key, for_class).ok_or_else(|| {
        oo_error(
            interp,
            ec::TCL_OO_MONKEY_BUSINESS,
            "no definition namespace available",
        )
    })
}
#[inline]
fn with_class_mut(interp: &mut Interp, target: &DefineTarget, f: impl FnOnce(&mut ClassPart)) {
    let mut st = oo_mut!(interp);
    if let DefineTarget::Class(name) = target {
        if let Some(c) = st.class_of_mut(name) {
            f(c);
        }
    }
}
#[inline]
fn check_define_deleted(interp: &mut Interp) -> Result<()> {
    if let Some(target) = define_stack_last(interp) {
        if define_deleted_contains_last(interp, &def_target_name(&target)) {
            oo_bail!(interp; ec::TCL_OO_MONKEY_BUSINESS; "this command cannot be called when the object has been deleted");
        }
    }
    Ok(())
}
#[inline]
fn append_define_prefix(interp: &mut Interp, word: &str) -> Option<String> {
    let prev = scalar_get(interp, "define_cmd_prefix");
    let joined = match prev.as_deref() {
        Some(p) if !p.is_empty() => format!("{p} {word}"),
        _ => word.to_string(),
    };
    set_define_cmd_prefix(interp, Some(joined));
    prev
}
#[inline]
pub(super) fn run_define_script(
    interp: &mut Interp,
    target: DefineTarget,
    script_val: &Value,
    tag_kind: &str,
    script_word_idx: usize,
    script_total_args: usize,
    call_override: Option<String>,
) -> Result<Value> {
    let name = def_target_name(&target);
    let for_class = matches!(target, DefineTarget::Class(_));
    let ns_name = require_defns_ns(interp, &name, for_class)?;
    let ns_id = oo!(interp).obj_get(&name).map(|o| o.ns);
    define_stack_push(interp, target);
    define_deleted_push(interp);
    let define_body_depth = interp.frames.len();
    define_depth_push(interp, define_body_depth);
    sync_define_body_active(interp);
    sync_frame_metadata(interp, false);
    let prev = interp.current_namespace;
    enter_namespace(interp, &ns_name);
    let ns_fid = interp.alloc_frame_id();
    interp.ns.ns_stack.push(ns_name.clone());
    interp.ns.ns_frame_ids.push(ns_fid);
    interp.record_ns_frame_epoch(&ns_name, ns_fid);
    let level0_text =
        call_override.unwrap_or_else(|| interp.cur_cmd_text.slice(&interp.cur_source).to_string());
    interp.ns.ns_level0.push(level0_text.clone());
    interp.ns.ns_call_text.push(level0_text);
    let saved_phys = std::mem::replace(&mut interp.phys_call_frame, (ns_fid, None, None));
    if interp.top_slots.is_some() {
        interp.top_flush();
    }
    let saved_ts = interp.top_slots.take();
    let r = interp.eval_site_arg(
        rtcl_vm::interp::eval_site::EvalSite::ScriptArgument,
        script_word_idx,
        script_val,
        script_total_args,
    );
    interp.phys_call_frame = saved_phys;
    interp.top_slots = saved_ts;
    if interp.top_slots.is_some() {
        interp.top_invalidate();
    }
    interp.ns.ns_stack.pop();
    interp.ns.ns_frame_ids.pop();
    interp.ns.ns_level0.pop();
    interp.ns.ns_call_text.pop();
    interp.set_current_namespace(prev);
    interp.finish_deferred_ns_deletes();
    define_depth_pop(interp);
    define_stack_pop(interp);
    sync_define_body_active(interp);
    sync_frame_metadata(interp, false);
    define_deleted_pop(interp);
    if let Err(e) = &r {
        if interp.err_is_error(e) {
            let cur_name = match ns_id {
                Some(nid) => current_key_of_ns(interp, nid).unwrap_or_else(|| name.clone()),
                None => name.clone(),
            };
            let shown = if cur_name.len() > 30 {
                format!("{}...", &cur_name[..30])
            } else {
                cur_name.clone()
            };
            let tag = format!("in definition script for {tag_kind} \"{shown}\"");
            interp.err_exit_frame(&tag);
        }
    }
    r
}
#[inline]
fn current_key_of_ns(interp: &Interp, ns_id: u32) -> Option<String> {
    let ns = oo!(interp).name_of(ns_id).to_string();
    if let Some(owner) = ns_owner(interp, &ns) {
        return Some(owner);
    }
    oo!(interp).objects.contains_key(&ns_id).then(|| ns)
}

#[inline]
fn outer_caller_ns(interp: &Interp, default: &str) -> String {
    scalar_u32(interp, "define_caller_ns")
        .map(|id| oo!(interp).name_of(id).to_string())
        .unwrap_or_else(|| default.to_string())
}
#[inline]
fn in_define_context(interp: &Interp) -> bool {
    !define_stack_is_empty(interp)
        && define_depth_last(interp).is_some_and(|d| d == interp.frames.len())
}
#[inline]
fn defns_push_late(chain: &mut Vec<String>, k: String) {
    if let Some(pos) = chain.iter().position(|x| x == &k) {
        let e = chain.remove(pos);
        chain.push(e);
    } else {
        chain.push(k);
    }
}
#[inline]
fn defns_collect(interp: &Interp, cls_key: &str, chain: &mut Vec<String>) {
    let Some(c) = oo!(interp).class_of(cls_key).cloned() else {
        return;
    };
    for m in &c.mixins {
        defns_collect(interp, m, chain);
    }
    defns_push_late(chain, cls_key.to_string());
    for s in &c.superclasses {
        defns_collect(interp, s, chain);
    }
}
#[inline]
pub(super) fn resolve_defns_ns(
    interp: &Interp,
    target_key: &str,
    for_class: bool,
) -> Option<String> {
    let mut chain: Vec<String> = Vec::new();
    let mixins: Vec<String> = oo!(interp)
        .obj_get(target_key)
        .map(|o| o.mixins().to_vec())
        .unwrap_or_default();
    for m in &mixins {
        defns_collect(interp, m, &mut chain);
    }
    if let Some(o) = oo!(interp).obj_get(target_key) {
        let cls = oo!(interp).name_of(o.class).to_string();
        defns_collect(interp, &cls, &mut chain);
    }
    for cls in &chain {
        let defns = oo!(interp).class_of(cls).and_then(|c| {
            if for_class {
                c.defns_class.clone()
            } else {
                c.defns_instance.clone()
            }
        });
        if let Some(ns) = defns.filter(|ns| interp.ns_exists(ns)) {
            return Some(ns);
        }
    }
    None
}

#[inline]
fn make_define_target(canonical: String, is_class: bool) -> DefineTarget {
    if is_class {
        DefineTarget::Class(canonical)
    } else {
        DefineTarget::Object(canonical)
    }
}
#[inline]
fn oo_define_cmd(interp: &mut Interp, args: &[Value], is_class: bool) -> Result<Value> {
    let (cmd, usage, tag) = if is_class {
        ("oo::define", "className arg ?arg ...?", "class")
    } else {
        ("oo::objdefine", "objectName arg ?arg ...?", "object")
    };
    if args.len() < 3 {
        oo_bail!(wrong cmd; 3; args.len(); usage);
    }
    let typed = args[1].as_str().to_string();
    let canonical = match resolve_object_key(interp, &typed) {
        Some(k) if !is_class || oo!(interp).is_class(&k) => k,
        Some(_) => return Err(does_not_refer!(interp, false, &typed)),
        None => return Err(does_not_refer!(interp, true, &typed)),
    };
    if args.len() == 3 {
        let prev_caller = capture_define_caller(interp);
        let r = run_define_script(
            interp,
            make_define_target(canonical, is_class),
            &args[2],
            tag,
            2,
            args.len(),
            None,
        );
        scalar_u32_set(interp, "define_caller_ns", prev_caller);
        return r;
    }
    let target = make_define_target(canonical.clone(), is_class);
    define_stack_push(interp, target);
    let prev_prefix = set_define_cmd_prefix(interp, Some(format!("{cmd} {typed}")));
    let prev = interp.current_namespace;
    let ns_name = require_defns_ns(interp, &canonical, is_class)?;
    enter_namespace(interp, &ns_name);
    let caller_id = {
        let mut st = oo_mut!(interp);
        st.intern_name(interp.syms.borrow().get(prev))
    };
    let prev_caller = {
        let prev = scalar_u32(interp, "define_caller_ns");
        scalar_u32_set(interp, "define_caller_ns", Some(caller_id));
        prev
    };
    let saved_srcs = if interp.cur_cmd_word_srcs.len() == args.len() && args.len() > 2 {
        let sliced = interp.cur_cmd_word_srcs.offset_skip(2);
        Some(std::mem::replace(&mut interp.cur_cmd_word_srcs, sliced))
    } else {
        None
    };
    define_depth_push(interp, interp.frames.len());
    sync_define_body_active(interp);
    sync_frame_metadata(interp, false);
    define_deleted_push(interp);
    let level0 = Value::from_list(&args[2..]).as_str().to_string();
    let saved_unknown = interp.ns.ns_unknown.get(&ns_name).cloned();
    interp
        .ns
        .ns_unknown
        .insert(ns_name.clone(), "::oo::UnknownDefinition".to_string());
    let r = dispatch_in_namespace_body(interp, &ns_name, &args[2..], level0.clone(), level0);
    if let Some(v) = saved_unknown {
        interp.ns.ns_unknown.insert(ns_name.clone(), v);
    } else {
        interp.ns.ns_unknown.remove(&ns_name);
    }
    define_deleted_pop(interp);
    define_depth_pop(interp);
    define_stack_pop(interp);
    sync_define_body_active(interp);
    sync_frame_metadata(interp, false);
    if let Some(saved) = saved_srcs {
        interp.cur_cmd_word_srcs = saved;
    }
    scalar_u32_set(interp, "define_caller_ns", prev_caller);
    interp.set_current_namespace(prev);
    set_define_cmd_prefix(interp, prev_prefix);
    r
}
pub(super) extern "Rust" fn cmd_oo_define(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    oo_define_cmd(interp, args, true)
}

pub(super) extern "Rust" fn cmd_oo_objdefine(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    oo_define_cmd(interp, args, false)
}

pub(super) extern "Rust" fn cmd_oo_def(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(tcl_wrong_args("::tcl::oo::def", 2, args.len()));
    }
    let word = args[1].as_str().to_string();
    match def_dispatch(interp, &word, &args[2..]) {
        Ok(v) => Ok(v),
        Err(e) => {
            if interp.err_is_error(&e) {
                interp.error_state.set_err_info(None);
                interp.error_state.stack.clear_calls();
                interp.error_state.stack.set_inner(None);
                interp.error_state.set_err_fresh(false);
                interp.error_state.set_err_from_subst(false);
                interp.error_state.set_err_skip_log(true);
            }
            Err(e)
        }
    }
}

pub(super) const DEF_CONTEXT_ERR: &str = "this command may only be called from within the context of an ::oo::define or ::oo::objdefine command";

#[inline]
pub(super) extern "Rust" fn cmd_oo_define_word(
    interp: &mut Interp,
    args: &[Value],
) -> Result<Value> {
    let key = args[0].as_str();
    let word = slot_word(interp, key)
        .unwrap_or_else(|| key.rsplit("::").next().unwrap_or(key).to_string());
    check_define_deleted(interp)?;
    if !in_define_context(interp) {
        let n = args.len() - 1;
        if let Some(spec) = def_word_spec(&word) {
            if !spec.context_first && spec.arity_bad(n) {
                oo_bail!(wrong key; spec.min + 1; args.len(); spec.usage);
            }
        }
        oo_bail!(interp; ec::TCL_OO_MONKEY_BUSINESS; DEF_CONTEXT_ERR);
    }
    let cur_ns = current_ns_str(interp);
    let class_side = key.starts_with("::oo::define::") || cur_ns == "::oo::define";
    if class_side {
        let misuse = match define_stack_last(interp) {
            Some(DefineTarget::Object(_)) => true,
            Some(DefineTarget::Class(c)) => !oo!(interp).is_class(c.as_str()),
            None => false,
        };
        if misuse {
            oo_bail!(interp; ec::TCL_OO_MONKEY_BUSINESS; "attempt to misuse API");
        }
    }
    run_def_word(interp, &word, &args[1..])
}

#[inline]
pub(super) fn resolve_object_key_in_outer_context(interp: &Interp, typed: &str) -> Option<String> {
    let outer = scalar_u32(interp, "define_caller_ns")
        .map(|id| oo!(interp).name_of(id).to_string())
        .unwrap_or_else(|| current_ns_str(interp));
    resolve_object_key_id_in(interp, &outer, typed).map(|id| oo!(interp).name_of(id).to_string())
}

#[inline]
pub(super) fn resolve_class_in_outer_context(interp: &Interp, typed: &str) -> Option<String> {
    resolve_object_key_in_outer_context(interp, typed).filter(|k| oo!(interp).is_class(k))
}

enum TargetMut<'a> {
    Class(&'a mut ClassPart),
    Object(&'a mut OoObjectExtra),
}

macro_rules! target_accessors {
    ($($name:ident() -> $ret:ty => $field:ident),* $(,)?) => {
        impl<'a> TargetMut<'a> {
            $(fn $name(&mut self) -> $ret { match self { TargetMut::Class(c) => &mut c.$field, TargetMut::Object(o) => &mut o.$field } })*
        }
    };
}

target_accessors! {
    methods_mut() -> &mut Vec<(String, MethodDef)> => methods,
    hidden_mut() -> &mut Vec<String> => hidden,
    mentioned_mut() -> &mut Vec<String> => mentioned,
    exported_extra_mut() -> &mut Vec<String> => exported_extra,
    filters_mut() -> &mut Vec<String> => filters,
    mixins_mut() -> &mut Vec<String> => mixins,
    private_variables_mut() -> &mut Vec<String> => private_variables,
}

impl<'a> TargetMut<'a> {
    fn set_variables(&mut self, vars: Rc<[String]>) {
        match self {
            TargetMut::Class(c) => c.variables = vars,
            TargetMut::Object(o) => o.variables = Some(vars),
        }
    }

    fn properties_mut(&mut self) -> &mut PropertyStorage {
        match self {
            TargetMut::Class(c) => &mut c.properties,
            TargetMut::Object(o) => &mut o.properties,
        }
    }
}

fn with_target_mut<R>(
    interp: &mut Interp,
    target: &DefineTarget,
    f: impl FnOnce(&mut TargetMut) -> R,
) -> Option<R> {
    let mut st = oo_mut!(interp);
    let mut part = match target {
        DefineTarget::Class(c) => TargetMut::Class(st.class_of_mut(c)?),
        DefineTarget::Object(o) => TargetMut::Object(st.obj_get_mut(o.as_str())?.extra_mut()),
    };
    Some(f(&mut part))
}

fn update_target(interp: &mut Interp, target: &DefineTarget, f: impl FnOnce(&mut TargetMut)) {
    with_target_mut(interp, target, f);
    bump_mutation_stamp(interp);
}
#[inline]
pub(super) fn slot_read_storage(
    interp: &Interp,
    target: &DefineTarget,
    word: &str,
) -> Result<Value> {
    let st = oo!(interp);
    let cls = |c: &str| st.class_of(c);
    let obj = |o: &str| st.obj_get(o);
    let private = scalar_flag(interp, "define_private");
    let items: Vec<String> = match (word, target) {
        ("filter", DefineTarget::Class(c)) => cls(c).map(|cl| cl.filters.clone()),
        ("filter", DefineTarget::Object(o)) => obj(o).map(|ob| ob.filters().to_vec()),
        ("mixin", DefineTarget::Class(c)) => cls(c).map(|cl| cl.mixins.clone()),
        ("mixin", DefineTarget::Object(o)) => obj(o).map(|ob| ob.mixins().to_vec()),
        ("superclass", DefineTarget::Class(c)) => cls(c).map(|cl| cl.superclasses.clone()),
        ("variable", DefineTarget::Class(c)) => cls(c).map(|cl| {
            if private {
                cl.private_variables.clone()
            } else {
                cl.variables.to_vec()
            }
        }),
        ("variable", DefineTarget::Object(o)) => obj(o).map(|ob| {
            if private {
                ob.private_variables().to_vec()
            } else {
                ob.variables_opt().map_or_else(Vec::new, |v| v.to_vec())
            }
        }),
        ("readableproperties", DefineTarget::Class(c)) => {
            cls(c).map(|cl| cl.properties.readable.clone())
        }
        ("writableproperties", DefineTarget::Class(c)) => {
            cls(c).map(|cl| cl.properties.writable.clone())
        }
        ("objreadableproperties", DefineTarget::Object(o)) => obj(o).map(|ob| {
            ob.properties()
                .map_or_else(Vec::new, |p| p.readable.clone())
        }),
        ("objwritableproperties", DefineTarget::Object(o)) => obj(o).map(|ob| {
            ob.properties()
                .map_or_else(Vec::new, |p| p.writable.clone())
        }),
        _ => None,
    }
    .unwrap_or_default();
    Ok(strs_value(&items))
}

#[inline]
fn check_repetitious(interp: &mut Interp, canon: &[String], what: &str) -> Result<()> {
    for (i, item) in canon.iter().enumerate().skip(1) {
        if canon[..i].contains(item) {
            oo_bail!(interp; ec::TCL_OO_REPETITIOUS; format!("class should only be a direct {what} once"));
        }
    }
    Ok(())
}

#[inline]
fn canon_class_items(interp: &mut Interp, items: &[String], word: &str) -> Result<Vec<String>> {
    let bad = if word == "mixin" {
        "may only mix in classes"
    } else {
        "only a class can be a superclass"
    };
    let mut canon = Vec::with_capacity(items.len());
    for typed in items {
        let Some(key) = resolve_object_key_in_outer_context(interp, typed) else {
            return Err(does_not_refer!(interp, true, typed));
        };
        if !oo!(interp).is_class(&key) {
            set_error_code(interp, &ec::lookup_class(typed));
            return Err(Error::Msg(bad.to_string()));
        }
        canon.push(key);
    }
    Ok(canon)
}

#[inline]
fn mixin_cycle_to_self(interp: &Interp, cname: &str, canon: &[String]) -> bool {
    let (mut seen, mut frontier) = (Vec::new(), canon.to_vec());
    for _ in 0..64 {
        if frontier.iter().any(|c| c == cname) {
            return true;
        }
        let mut next = Vec::new();
        for c in &frontier {
            if let Some(cls) = oo!(interp).class_of(c) {
                for m in cls.mixins.iter().chain(&cls.superclasses) {
                    if !seen.contains(m) {
                        seen.push(m.clone());
                        next.push(m.clone());
                    }
                }
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    false
}

#[inline]
fn write_slot_mixin(interp: &mut Interp, target: &DefineTarget, canon: Vec<String>) -> Result<()> {
    let target_name = def_target_name(target);
    let self_mixin =
        canon.iter().any(|c| c == &target_name) && matches!(target, DefineTarget::Class(_));
    if self_mixin
        || matches!(target, DefineTarget::Class(cname) if mixin_cycle_to_self(interp, cname, &canon))
    {
        oo_bail!(interp; ec::TCL_OO_SELF_MIXIN; "may not mix a class into itself");
    }
    check_repetitious(interp, &canon, "mixin")?;
    update_target(interp, target, |part| *part.mixins_mut() = canon);
    Ok(())
}

#[inline]
fn write_slot_superclass(
    interp: &mut Interp,
    target: &DefineTarget,
    canon: Vec<String>,
) -> Result<()> {
    let target_name = def_target_name(target);
    if canon
        .iter()
        .any(|c| c == &target_name || linearize(interp, c).contains(&target_name))
    {
        oo_bail!(interp; ec::TCL_OO_CIRCULARITY; "attempt to form circular dependency graph");
    }
    check_repetitious(interp, &canon, "superclass")?;
    if let DefineTarget::Class(name) = target {
        let mut supers = canon;
        if supers.is_empty() {
            let default = if class_hierarchy_contains(interp, name, "::oo::class") {
                "::oo::class"
            } else {
                "::oo::object"
            };
            supers.push(default.to_string());
        }
        update_target(interp, target, |part| {
            if let TargetMut::Class(c) = part {
                c.superclasses = supers;
            }
        });
        return Ok(());
    }
    bump_mutation_stamp(interp);
    Ok(())
}

#[inline]
pub(super) fn slot_write_storage(
    interp: &mut Interp,
    target: &DefineTarget,
    word: &str,
    items: Vec<String>,
) -> Result<()> {
    match word {
        "filter" => update_target(interp, target, |part| *part.filters_mut() = items),
        "mixin" | "superclass" => {
            let canon = canon_class_items(interp, &items, word)?;
            if word == "mixin" {
                write_slot_mixin(interp, target, canon)?;
            } else {
                write_slot_superclass(interp, target, canon)?;
            }
        }
        "variable" => {
            for name in &items {
                if name.contains("::") {
                    oo_bail!(msg format!("invalid declared variable name \"{name}\": must not contain namespace separators"));
                }
                if name.contains('(') {
                    oo_bail!(msg format!("invalid declared variable name \"{name}\": must not refer to an array element"));
                }
            }
            let (uniq, in_private_ctx) =
                (dedup_in_order(items), scalar_flag(interp, "define_private"));
            update_target(interp, target, |part| {
                if in_private_ctx {
                    uniq.iter()
                        .for_each(|name| push_unique(part.private_variables_mut(), name));
                } else {
                    part.set_variables(uniq.into());
                }
            });
        }
        "readableproperties"
        | "writableproperties"
        | "objreadableproperties"
        | "objwritableproperties" => {
            let readable = word.contains("readable");
            update_target(interp, target, |part| {
                part.properties_mut().set_list(readable, items)
            });
        }
        _ => {}
    }
    Ok(())
}

#[inline]
pub(super) extern "Rust" fn cmd_oo_slot(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let typed = args[0].as_str();
    let key = if oo!(interp).obj_contains(typed) {
        typed.to_string()
    } else {
        let tail = typed.rsplit("::").next().unwrap_or(typed);
        let prefix = if current_ns_str(interp) == "::oo::objdefine" {
            "::oo::objdefine"
        } else {
            "::oo::define"
        };
        format!("{prefix}::{tail}")
    };
    if args.len() < 2 {
        return invoke_unknown_chain(interp, &key, typed, false, None, 1);
    }
    let (method, typed_val, mv) = (args[1].as_str(), args[0].clone(), args[1].clone());
    invoke_method(
        interp,
        &key,
        method,
        &mv,
        &args[2..],
        &key,
        &typed_val,
        false,
        None,
    )
}

#[inline]
pub(super) fn run_def_word(interp: &mut Interp, word: &str, rest: &[Value]) -> Result<Value> {
    def_dispatch(interp, word, rest)
}
#[inline]
fn missing_method(name: &str) -> Error {
    Error::Msg(format!("method {name} does not exist"))
}
#[inline]
fn target_kind(target: &DefineTarget) -> &'static str {
    if matches!(target, DefineTarget::Class(_)) {
        "class"
    } else {
        "object"
    }
}
#[inline]
fn class_root_message(cname: &str) -> &'static str {
    if cname == "::oo::object" {
        "may not modify the class of the root object class"
    } else {
        "may not modify the class of the class of classes"
    }
}
#[inline]
fn tcl_method_def(
    interp: &mut Interp,
    params: Vec<(String, Option<String>)>,
    body: &str,
    exported: bool,
    private: bool,
    src: Option<(Rc<str>, usize)>,
) -> MethodDef {
    MethodDef::new(
        params.into(),
        oo_mut!(interp).intern_name(body),
        exported,
        private,
        MethodKind::Tcl,
        src,
    )
}
#[inline]
pub(super) extern "Rust" fn cmd_oo_unknown_definition(
    interp: &mut Interp,
    args: &[Value],
) -> Result<Value> {
    if args.len() < 2 {
        oo_bail!(interp; ec::TCL_OO_BAD_UNKNOWN; "bad call of unknown handler");
    }
    check_define_deleted(interp)?;
    if !in_define_context(interp) {
        oo_bail!(interp; ec::TCL_OO_MONKEY_BUSINESS; DEF_CONTEXT_ERR);
    }
    let sought = args[1].as_str();
    let no_match = |interp: &mut Interp| -> Error {
        set_error_code(interp, &ec::lookup_command(sought));
        Error::InvalidCommand {
            name: sought.to_string(),
        }
    };
    if sought.is_empty() || sought.contains("::") {
        return Err(no_match(interp));
    }
    let cur_ns = current_ns_str(interp);
    let prefix = format!("{cur_ns}::");
    let mut matches: Vec<String> = Vec::new();
    let consider = |key: &str, matches: &mut Vec<String>| {
        if let Some(tail) = key.strip_prefix(prefix.as_str()) {
            if !tail.contains("::")
                && !interp.cmd.is_hidden(key)
                && tail.starts_with(sought)
                && !matches.contains(&tail.to_string())
            {
                matches.push(tail.to_string());
            }
        }
    };
    for key in interp.cmd.proc_keys() {
        consider(key, &mut matches);
    }
    for key in interp.cmd.builtin_keys() {
        consider(key, &mut matches);
    }
    for key in interp.cmd.ensemble_keys() {
        consider(key, &mut matches);
    }
    for key in interp.cmd.object_keys() {
        consider(key, &mut matches);
    }
    for key in interp.cmd.alias_keys() {
        consider(key, &mut matches);
    }
    if matches.len() != 1 {
        return Err(no_match(interp));
    }
    let full = format!("{prefix}{}", matches[0]);
    let mut a: Vec<Value> = Vec::with_capacity(args.len());
    a.push(Value::from_str(&full));
    a.extend_from_slice(&args[2..]);
    interp.dispatch_values(&a)
}

#[inline]
pub(super) fn parse_param_list(
    interp: &mut Interp,
    text: &str,
) -> Result<Vec<(String, Option<String>)>> {
    let items = Value::from_str(text)
        .as_list()
        .unwrap_or_else(|| vec![Value::from_str(text)]);
    let mut specs: Vec<(String, Option<String>)> = Vec::new();
    let formal_error = |interp: &mut Interp, msg: String| -> Result<()> {
        set_error_code(interp, ec::TCL_OPERATION_PROC_FORMALARGUMENTFORMAT);
        Err(Error::Msg(msg))
    };
    for item in items {
        let parts = item.as_list().unwrap_or_else(|| vec![item.clone()]);
        if parts.len() > 2 {
            formal_error(
                interp,
                format!(
                    "too many fields in argument specifier \"{}\"",
                    item.as_str()
                ),
            )?;
        }
        if parts.is_empty() || parts[0].as_str().is_empty() {
            formal_error(interp, "argument with no name".to_string())?;
        }
        let name = parts[0].as_str();
        let bytes = name.as_bytes();
        let last = bytes.len().saturating_sub(1);
        for i in 0..last {
            if bytes[i] == b'(' && bytes[last] == b')' {
                formal_error(
                    interp,
                    format!("formal parameter \"{name}\" is an array element"),
                )?;
            }
            if bytes[i] == b':' && bytes.get(i + 1) == Some(&b':') {
                formal_error(
                    interp,
                    format!("formal parameter \"{name}\" is not a simple name"),
                )?;
            }
        }
        let name = name.to_string();
        let default = parts.get(1).map(|v| v.as_str().to_string());
        specs.push((name, default));
    }
    Ok(specs)
}

#[inline]
pub(super) fn resolve_kind_arg(interp: &mut Interp, arg: &str) -> Result<&'static str> {
    const KINDS: &str = "-class -instance";
    match resolve_sub(arg, KINDS) {
        Some(k) if k == "-class" => Ok("-class"),
        Some(_) => Ok("-instance"),
        None => Err(oo_error(
            interp,
            &ec::lookup_index_kind(arg),
            format!("bad kind \"{arg}\": must be -class or -instance"),
        )),
    }
}

#[inline]
pub(super) fn parse_export_flag(interp: &mut Interp, word: &str) -> Result<bool> {
    const MODES: &str = "-export -private -unexport";
    if let Some(m) = resolve_sub(word, MODES) {
        return Ok(m == "-export");
    }
    let kind = if MODES.split_whitespace().any(|m| m.starts_with(word)) {
        "ambiguous"
    } else {
        "bad"
    };
    let code = format!("TCL LOOKUP INDEX {{export flag}} {}", tcl_quote(word));
    let msg = format!("{kind} export flag \"{word}\": must be -export, -private, or -unexport");
    Err(oo_error(interp, &code, msg))
}

#[inline]
pub(super) fn name_exports(name: &str) -> bool {
    matches!(name.as_bytes().first(), Some(c) if c.is_ascii_lowercase())
}

#[inline]
pub(super) fn record_mention(interp: &mut Interp, target: &DefineTarget, name: &str) {
    if take_method_place(interp, target, name) {
        return;
    }
    with_target_mut(interp, target, |part| {
        push_unique(part.mentioned_mut(), name)
    });
}

#[inline]
pub(super) fn take_mention(interp: &mut Interp, target: &DefineTarget, name: &str) -> bool {
    with_target_mut(interp, target, |part| {
        let m = part.mentioned_mut();
        if let Some(p) = m.iter().position(|x| x == name) {
            m.remove(p);
            return true;
        }
        false
    })
    .unwrap_or(false)
}

#[inline]
pub(super) fn take_method_place(interp: &mut Interp, target: &DefineTarget, name: &str) -> bool {
    match target {
        DefineTarget::Class(c) => oo!(interp).obj_get(c).is_some_and(|o| {
            o.as_class()
                .is_some_and(|cl| cl.methods.iter().any(|(n, _)| n == name))
                || o.methods().iter().any(|(n, _)| n == name)
        }),
        DefineTarget::Object(o) => oo!(interp)
            .obj_get(o.as_str())
            .is_some_and(|ob| ob.methods().iter().any(|(n, _)| n == name)),
    }
}
#[derive(Clone, Copy)]
pub(super) struct DefWordSpec {
    min: usize,
    max: Option<usize>,
    bad_arity: Option<usize>,
    usage: &'static str,
    context_first: bool,
    class_only: bool,
    root_guard_first: bool,
    obj_max: Option<usize>,
}

impl DefWordSpec {
    const fn simple(
        min: usize,
        max: Option<usize>,
        usage: &'static str,
        context_first: bool,
    ) -> Self {
        Self {
            min,
            max,
            bad_arity: None,
            usage,
            context_first,
            class_only: false,
            root_guard_first: false,
            obj_max: None,
        }
    }

    #[inline]
    fn arity_bad(&self, n: usize) -> bool {
        self.arity_bad_for_target(n, false)
    }
    #[inline]
    fn arity_bad_for_target(&self, n: usize, is_obj: bool) -> bool {
        n < self.min
            || self.bad_arity == Some(n)
            || (if is_obj {
                self.obj_max.or(self.max)
            } else {
                self.max
            })
            .map_or(false, |m| n > m)
    }
}

pub(super) fn def_word_spec(word: &str) -> Option<DefWordSpec> {
    oo_rows! {
        ("method", DefWordSpec::simple(3, Some(4), "name ?option? args body", false)),
        ("forward", DefWordSpec::simple(2, None, "name cmdName ?arg ...?", false)),
        ("export", DefWordSpec::simple(1, None, "name ?name ...?", false)),
        ("unexport", DefWordSpec::simple(1, None, "name ?name ...?", false)),
        ("deletemethod", DefWordSpec::simple(1, None, "name ?name ...?", false)),
        ("renamemethod", DefWordSpec::simple(2, Some(2), "oldName newName", false)),
        ("classmethod", DefWordSpec { class_only: true, bad_arity: Some(2), ..DefWordSpec::simple(1, Some(3), "name ?args body?", false) }),
        ("initialise", DefWordSpec { class_only: true, ..DefWordSpec::simple(1, Some(1), "body", false) }),
        ("initialize", DefWordSpec { class_only: true, ..DefWordSpec::simple(1, Some(1), "body", false) }),
        ("constructor", DefWordSpec { class_only: true, ..DefWordSpec::simple(2, Some(2), "arguments body", true) }),
        ("destructor", DefWordSpec { class_only: true, ..DefWordSpec::simple(1, Some(1), "body", true) }),
        ("superclass", DefWordSpec { class_only: true, ..DefWordSpec::simple(0, None, "?className ...?", true) }),
        ("definitionnamespace", DefWordSpec { class_only: true, root_guard_first: true, ..DefWordSpec::simple(1, Some(2), "?kind? namespace", true) }),
        ("self", DefWordSpec { obj_max: Some(0), ..DefWordSpec::simple(0, None, "", true) }),
        ("private", DefWordSpec::simple(0, None, "", true)),
        ("mixin", DefWordSpec::simple(0, None, "", true)),
        ("variable", DefWordSpec::simple(0, None, "", true)),
        ("filter", DefWordSpec::simple(0, None, "", true)),
        ("property", DefWordSpec::simple(0, None, "", true)),
    }
    .into_iter()
    .find(|(w, _)| *w == word)
    .map(|(_, spec)| spec)
}

#[inline]
fn class_demotion_victims(interp: &Interp, cname: &str, cid: u32) -> Vec<String> {
    let st = oo!(interp);
    creation_order_get(interp)
        .into_iter()
        .rev()
        .filter(|kn| {
            if kn == cname {
                return false;
            }
            let Some(o) = st.obj_get(kn) else {
                return false;
            };
            let is_sub = o.as_class().is_some_and(|c| {
                c.superclasses
                    .iter()
                    .any(|s| st.lookup_name(s) == Some(cid))
            });
            is_sub || (o.class == cid && !o.is_class())
        })
        .collect()
}

#[inline]
fn arm_method(interp: &mut Interp, target: &DefineTarget, rest: &[Value]) -> Result<Value> {
    let name = rest[0].as_str();
    let explicit_export = rest.len() == 4;
    let exported = if explicit_export {
        parse_export_flag(interp, rest[1].as_str())?
    } else {
        !scalar_flag(interp, "define_private") && name_exports(name)
    };
    let arg_idx = rest.len() - 2;
    let params = parse_param_list(interp, rest[arg_idx].as_str())?;
    let body_val = &rest[arg_idx + 1];
    let (file, line, _) = body_provenance(interp, rest.len(), body_val, rest.len() + 1);
    let src = file.map(|f| (f, line));
    let private = scalar_flag(interp, "define_private")
        || (!exported && explicit_export && rest[1].as_str() == "-private");
    let def = tcl_method_def(interp, params, body_val.as_str(), exported, private, src);
    set_method(interp, target, name, def)
}

#[inline]
fn arm_constructor(
    interp: &mut Interp,
    target: &DefineTarget,
    ctor: bool,
    rest: &[Value],
) -> Result<Value> {
    if ctor && rest[1].as_str().is_empty() {
        let mut old = None;
        with_class_mut(interp, target, |c| old = c.constructor.take());
        if let Some(old) = old {
            oo_mut!(interp).drop_proc_memo(old.id);
        }
        bump_mutation_stamp(interp);
        return Ok(Value::empty());
    }
    let (params, body_idx) = if ctor {
        (parse_param_list(interp, rest[0].as_str())?, 1)
    } else {
        (Vec::new(), 0)
    };
    let private = scalar_flag(interp, "define_private");
    let def = tcl_method_def(
        interp,
        params,
        rest[body_idx].as_str(),
        false,
        private,
        None,
    );
    let mut old_id = None;
    with_class_mut(interp, target, |c| {
        let slot = if ctor {
            &mut c.constructor
        } else {
            &mut c.destructor
        };
        old_id = slot.take().map(|old| old.id);
        *slot = Some(def);
    });
    if let Some(old_id) = old_id {
        oo_mut!(interp).drop_proc_memo(old_id);
    }
    bump_mutation_stamp(interp);
    Ok(Value::empty())
}

#[inline]
fn arm_self(interp: &mut Interp, target: DefineTarget, rest: &[Value]) -> Result<Value> {
    if rest.is_empty() {
        return Ok(Value::from_str(&def_target_name(&target)));
    }
    let DefineTarget::Class(cname) = target else {
        return Ok(Value::empty());
    };
    let obj_target = DefineTarget::Object(cname.clone());
    let outer_target = define_stack_pop(interp).unwrap_or_else(|| obj_target.clone());
    let prev_prefix = if rest.len() == 1 {
        set_define_cmd_prefix(interp, None)
    } else {
        append_define_prefix(interp, "self")
    };
    if rest.len() == 1 {
        let r = run_define_script(interp, obj_target, &rest[0], "class object", 1, 2, None);
        set_define_cmd_prefix(interp, prev_prefix);
        define_stack_push(interp, outer_target);
        sync_frame_metadata(interp, false);
        return r;
    }
    let Some(ns_name) = resolve_defns_ns(interp, &cname, false) else {
        define_stack_push(interp, outer_target);
        sync_frame_metadata(interp, false);
        oo_bail!(interp; ec::TCL_OO_MONKEY_BUSINESS; "no definition namespace available");
    };
    define_stack_push(interp, obj_target);
    sync_frame_metadata(interp, false);
    let prev = enter_namespace(interp, &ns_name);
    let r = interp.dispatch_values(rest);
    interp.set_current_namespace(prev);
    define_stack_pop(interp);
    set_define_cmd_prefix(interp, prev_prefix);
    define_stack_push(interp, outer_target);
    sync_frame_metadata(interp, false);
    r
}

#[inline]
fn arm_class(
    interp: &mut Interp,
    target: &DefineTarget,
    rest: &[Value],
    cmd_name: &str,
) -> Result<Value> {
    let cname = def_target_name(target);
    if matches!(cname.as_str(), "::oo::object" | "::oo::class") {
        oo_bail!(interp; ec::TCL_OO_MONKEY_BUSINESS; class_root_message(&cname));
    }
    if rest.len() != 1 {
        oo_bail!(wrong cmd_name; 2; rest.len() + 1; "className");
    }
    let caller = outer_caller_ns(interp, "::");
    let typed_cls = rest[0].as_str();
    let Some(new_id) = resolve_object_key_id_in(interp, &caller, typed_cls) else {
        return Err(does_not_refer!(interp, true, typed_cls));
    };
    let new_cls = oo!(interp).name_of(new_id).to_string();
    if !oo!(interp).is_class(&new_cls) {
        oo_bail!(interp; &ec::lookup_class(typed_cls); "the class of an object must be a class");
    }
    if cname == new_cls {
        oo_bail!(interp; ec::TCL_OO_MONKEY_BUSINESS; "may not change classes into an instance of themselves");
    }
    let old_cls = oo!(interp).obj_get(&cname).map(|o| o.class);
    let was_class = oo!(interp).obj_get(&cname).is_some_and(|o| o.is_class());
    let will_be_class = class_hierarchy_contains(interp, &new_cls, "::oo::class");
    if let Some(old_id) = old_cls {
        let same_name = oo!(interp).name_of(old_id) == new_cls;
        if !same_name {
            if was_class && !will_be_class {
                let cid = oo_mut!(interp).intern_name(&cname);
                for k in class_demotion_victims(interp, &cname, cid) {
                    destroy_object_implicit(interp, &k, false)?;
                }
                if let Some(o) = oo_mut!(interp).obj_get_mut(&cname) {
                    o.class_part = None;
                }
            } else if !was_class && will_be_class {
                if let Some(o) = oo_mut!(interp).obj_get_mut(&cname) {
                    o.class_part = Some(Box::new(ClassPart {
                        superclasses: vec!["::oo::object".to_string()],
                        ..Default::default()
                    }));
                }
            }
            let new_id = oo_mut!(interp).intern_name(&new_cls);
            if let Some(o) = oo_mut!(interp).obj_get_mut(&cname) {
                o.class = new_id;
            }
            bump_mutation_stamp(interp);
        }
    }
    Ok(Value::empty())
}

#[inline]
fn arm_definitionnamespace(
    interp: &mut Interp,
    target: &DefineTarget,
    rest: &[Value],
) -> Result<Value> {
    let kind = if rest.len() == 2 {
        resolve_kind_arg(interp, rest[0].as_str())?
    } else {
        "-class"
    };
    let ns_arg = rest[rest.len() - 1].as_str();
    let ns_value = if ns_arg.is_empty() {
        None
    } else {
        let caller = outer_caller_ns(interp, "");
        let canon = if ns_arg.starts_with("::") {
            ns_arg.to_string()
        } else {
            qualify(&caller, ns_arg)
        };
        if !interp.ns_exists(&canon) {
            let msg = if ns_arg.starts_with("::") {
                format!("namespace \"{ns_arg}\" not found")
            } else {
                format!("namespace \"{ns_arg}\" not found in \"{caller}\"")
            };
            oo_bail!(interp; &ec::lookup_namespace(ns_arg); msg);
        }
        Some(canon)
    };
    with_class_mut(interp, target, |c| match kind {
        "-class" => c.defns_class = ns_value,
        _ => c.defns_instance = ns_value,
    });
    Ok(Value::empty())
}

#[inline]
fn arm_private(interp: &mut Interp, target: DefineTarget, rest: &[Value]) -> Result<Value> {
    if rest.is_empty() {
        return Ok(Value::from_bool(scalar_flag(interp, "define_private")));
    }
    let saved = scalar_flag(interp, "define_private");
    scalar_flag_set(interp, "define_private", true);
    if rest.len() == 1 {
        let tag = target_kind(&target);
        let prev_prefix = set_define_cmd_prefix(interp, None);
        let r = run_define_script(interp, target, &rest[0], tag, 1, 2, None);
        set_define_cmd_prefix(interp, prev_prefix);
        scalar_flag_set(interp, "define_private", saved);
        return r;
    }
    let prev_prefix = append_define_prefix(interp, "private");
    let r = if def_word_spec(rest[0].as_str()).is_some() {
        def_dispatch(interp, rest[0].as_str(), &rest[1..])
    } else {
        interp.dispatch_values(rest)
    };
    set_define_cmd_prefix(interp, prev_prefix);
    scalar_flag_set(interp, "define_private", saved);
    r
}

#[inline]
fn arm_classmethod(interp: &mut Interp, target: &DefineTarget, rest: &[Value]) -> Result<Value> {
    let cname = def_target_name(target);
    let del_key = class_delegate_key(interp, &cname);
    if rest.len() == 1 {
        if let Some(dk) = del_key.filter(|_| !scalar_flag(interp, "define_private")) {
            let dtarget = DefineTarget::Class(dk);
            if take_method_place(interp, &dtarget, rest[0].as_str()) {
                set_export(interp, &dtarget, rest[0].as_str(), true);
            }
        }
        return Ok(Value::empty());
    }
    let name = rest[0].as_str();
    let exported = !scalar_flag(interp, "define_private") && name_exports(name);
    let params = parse_param_list(interp, rest[1].as_str())?;
    let private = scalar_flag(interp, "define_private");
    let def = tcl_method_def(interp, params, rest[2].as_str(), exported, private, None);
    let dest = del_key.map_or_else(|| DefineTarget::Object(cname.clone()), DefineTarget::Class);
    set_method(interp, &dest, name, def)?;
    let fwd = MethodDef::forward(
        interp,
        "myclass".to_string(),
        vec![name.to_string()],
        exported,
        private,
    );
    set_method(interp, &DefineTarget::Class(cname), name, fwd)
}

#[inline]
fn arm_forward(interp: &mut Interp, target: &DefineTarget, rest: &[Value]) -> Result<Value> {
    let name = rest[0].as_str();
    let exported = !scalar_flag(interp, "define_private") && name_exports(name);
    let def = MethodDef::forward(
        interp,
        rest[1].as_str().to_string(),
        rest[2..].iter().map(|v| v.as_str().to_string()).collect(),
        exported,
        scalar_flag(interp, "define_private"),
    );
    set_method(interp, target, name, def)
}
#[inline]
fn arm_define_slot(
    interp: &mut Interp,
    target: &DefineTarget,
    word: &str,
    rest: &[Value],
) -> Result<Value> {
    let base = if matches!(target, DefineTarget::Class(_)) {
        "::oo::define"
    } else {
        "::oo::objdefine"
    };
    let obj_key = format!("{base}::{word}");
    if rest.is_empty() {
        return invoke_unknown_chain(interp, &obj_key, &obj_key, false, None, 1);
    }
    let typed_val = Value::from_str(&obj_key);
    let mv = rest[0].clone();
    invoke_method(
        interp,
        &obj_key,
        rest[0].as_str(),
        &mv,
        &rest[1..],
        &obj_key,
        &typed_val,
        false,
        None,
    )
}
#[inline]
fn arm_export(
    interp: &mut Interp,
    target: &DefineTarget,
    rest: &[Value],
    exported: bool,
) -> Result<Value> {
    for arg in rest {
        if !set_export(interp, target, arg.as_str(), exported) && !exported {
            with_target_mut(interp, target, |part| {
                push_unique(part.hidden_mut(), arg.as_str())
            });
        }
        record_mention(interp, target, arg.as_str());
    }
    if !exported {
        bump_mutation_stamp(interp);
    }
    Ok(Value::empty())
}
#[inline]
fn arm_delete_method(interp: &mut Interp, target: &DefineTarget, rest: &[Value]) -> Result<Value> {
    for arg in rest {
        let name = arg.as_str();
        if take_method(interp, target, name).is_none() && !take_mention(interp, target, name) {
            return Err(missing_method(name));
        }
        delete_method(interp, target, name);
    }
    Ok(Value::empty())
}
fn has_method_or_mention(interp: &mut Interp, target: &DefineTarget, name: &str) -> bool {
    with_target_mut(interp, target, |part| {
        part.methods_mut().iter().any(|(n, _)| n == name)
            || part.mentioned_mut().iter().any(|m| m == name)
    })
    .unwrap_or(false)
}
#[inline]
fn arm_rename_method(interp: &mut Interp, target: &DefineTarget, rest: &[Value]) -> Result<Value> {
    let from = rest[0].as_str();
    let to = rest[1].as_str();
    if !has_method_or_mention(interp, target, from) {
        return Err(missing_method(from));
    }
    if from == to {
        oo_bail!(interp; "TCL OO RENAME_TO_SELF"; "cannot rename method to itself");
    }
    if has_method_or_mention(interp, target, to) {
        oo_bail!(interp; "TCL OO RENAME_OVER"; format!("method called {to} already exists"));
    }
    match take_method(interp, target, from) {
        Some(mut def) => {
            def.exported = name_exports(to);
            set_method(interp, target, to, def)?;
        }
        None if take_mention(interp, target, from) => {}
        None => return Err(missing_method(from)),
    }
    Ok(Value::empty())
}
#[inline]
fn arm_initialise(interp: &mut Interp, target: &DefineTarget, rest: &[Value]) -> Result<Value> {
    let cname = def_target_name(target);
    let class_ns_id = object_ns_id_of(interp, &cname);
    with_oo_name(interp, class_ns_id, |interp, class_ns| {
        interp.ensure_ns_materialized(class_ns);
        let lambda =
            Value::from_list(&[Value::empty(), rest[0].clone(), Value::from_str(class_ns)]);
        interp.dispatch_values(&[Value::from_str("apply"), lambda])
    })
}

pub(super) fn def_dispatch(interp: &mut Interp, word: &str, rest: &[Value]) -> Result<Value> {
    let Some(target) = define_stack_last(interp) else {
        return Err(Error::invalid_command(word));
    };
    let cmd_name = scalar_get(interp, "define_cmd_prefix")
        .map_or_else(|| word.to_string(), |prefix| format!("{prefix} {word}"));
    if let Some(spec) = def_word_spec(word) {
        let is_obj = matches!(target, DefineTarget::Object(_));
        if spec.class_only && is_obj {
            return Err(Error::invalid_command(word));
        }
        if spec.root_guard_first
            && matches!(
                def_target_name(&target).as_str(),
                "::oo::object" | "::oo::class"
            )
        {
            set_error_code(interp, ec::TCL_OO_MONKEY_BUSINESS);
            return Err(Error::Msg(
                "may not modify the definition namespace of the root classes".to_string(),
            ));
        }
        if spec.arity_bad_for_target(rest.len(), is_obj) {
            oo_bail!(wrong &cmd_name; spec.min + 1; rest.len() + 1; spec.usage);
        }
    }
    oo_match! {
        word;
        "method" => arm_method(interp, &target, rest),
        "forward" => arm_forward(interp, &target, rest),
        "constructor" | "destructor" => arm_constructor(interp, &target, word == "constructor", rest),
        "mixin" | "superclass" | "variable" | "filter" => arm_define_slot(interp, &target, word, rest),
        "export" | "unexport" => arm_export(interp, &target, rest, word == "export"),
        "deletemethod" => arm_delete_method(interp, &target, rest),
        "renamemethod" => arm_rename_method(interp, &target, rest),
        "self" => arm_self(interp, target, rest),
        "class" => arm_class(interp, &target, rest, &cmd_name),
        "definitionnamespace" => arm_definitionnamespace(interp, &target, rest),
        "private" => arm_private(interp, target, rest),
        "classmethod" => arm_classmethod(interp, &target, rest),
        "initialise" | "initialize" => arm_initialise(interp, &target, rest),
        "property" => def_property(interp, &target, rest),
        _ => Err(Error::invalid_command(word)),
    }
}

#[inline]
pub(super) fn index_from_obj(
    interp: &mut Interp,
    typed: &str,
    table: &[&str],
    msg: &str,
) -> Result<usize> {
    if let Some(pos) = table.iter().position(|t| *t == typed) {
        return Ok(pos);
    }
    let hits: Vec<usize> = table
        .iter()
        .enumerate()
        .filter(|(_, t)| t.starts_with(typed))
        .map(|(i, _)| i)
        .collect();
    if hits.len() == 1 {
        return Ok(hits[0]);
    }
    let menu = render_or_list_oxford(&table.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    let err = if hits.len() > 1 {
        format!("ambiguous {msg} \"{typed}\": must be {menu}")
    } else if table.is_empty() {
        format!("bad {msg} \"{typed}\": no valid options")
    } else {
        format!("bad {msg} \"{typed}\": must be {menu}")
    };
    Err(oo_error(interp, &ec::lookup_index(msg, typed), err))
}

#[inline]
fn prop_name_error(name: &str) -> Option<&'static str> {
    if name.starts_with('-') {
        Some("must not begin with -")
    } else if !is_simple_list_word(name) {
        Some("must be a simple word")
    } else if name.contains("::") {
        Some("must not contain namespace separators")
    } else if name.contains('(') || name.contains(')') {
        Some("must not contain parentheses")
    } else {
        None
    }
}

#[inline]
fn is_simple_list_word(s: &str) -> bool {
    const FORBIDDEN: &[u8] = b" \t\n\r;\"{}[\\";
    !s.is_empty() && !s.bytes().any(|b| FORBIDDEN.contains(&b))
}

#[inline]
fn install_prop_script(
    interp: &mut Interp,
    target: &DefineTarget,
    name: &str,
    is_getter: bool,
    params: &str,
    body: &str,
) -> Result<Value> {
    let def = MethodDef::tcl(
        parse_param_list(interp, params)?,
        oo_mut!(interp).intern_name(body),
        false,
        false,
    );
    let side = if is_getter { "Read" } else { "Write" };
    set_method(interp, target, &format!("<{side}Prop-{name}>"), def)
}

#[inline]
pub(super) fn def_property(
    interp: &mut Interp,
    target: &DefineTarget,
    rest: &[Value],
) -> Result<Value> {
    let configurable = match target {
        DefineTarget::Class(c) => oo!(interp).class_of(c).is_some_and(|x| x.configurable),
        DefineTarget::Object(o) => oo!(interp).obj_get(o.as_str()).is_some_and(|obj| {
            oo!(interp)
                .class_of(oo!(interp).name_of(obj.class))
                .is_some_and(|c| c.configurable)
                || obj.as_class().is_some_and(|c| c.configurable)
        }),
    };
    if !configurable {
        return Err(Error::invalid_command("property"));
    }
    const OPTIONS: [&str; 3] = ["-get", "-kind", "-set"];
    const KINDS: [&str; 3] = ["readable", "readwrite", "writable"];
    let mut i = 0;
    while i < rest.len() {
        let prop_obj = rest[i].as_str().to_string();
        i += 1;
        let (mut kind_idx, mut getter_script, mut setter_script) =
            (1usize, None::<String>, None::<String>);
        while i < rest.len() && rest[i].as_str().starts_with('-') {
            let oi = index_from_obj(interp, rest[i].as_str(), &OPTIONS, "option")?;
            if i + 1 >= rest.len() {
                let what = if oi == 1 { "kind value" } else { "body" };
                oo_bail!(interp; ec::TCL_WRONGARGS; format!("missing {what} to go with {} option", OPTIONS[oi]));
            }
            let arg = rest[i + 1].as_str();
            i += 2;
            match oi {
                0 => getter_script = Some(arg.to_string()),
                1 => kind_idx = index_from_obj(interp, arg, &KINDS, "kind")?,
                _ => setter_script = Some(arg.to_string()),
            }
        }
        let (kind_ro, kind_wo) = (kind_idx == 0, kind_idx == 2);
        if let Some(reason) = prop_name_error(&prop_obj) {
            oo_bail!(interp; ec::TCL_OO_PROPERTY_FORMAT; format!("bad property name \"{prop_obj}\": {reason}"));
        }
        let stripped = prop_obj.trim_start_matches('-');
        for (is_getter, want) in [
            (true, !kind_wo && getter_script.is_none()),
            (false, !kind_ro && setter_script.is_none()),
        ] {
            if !want {
                continue;
            }
            let kind = MethodKind::PropAccessor {
                var: stripped.to_string(),
                is_getter,
            };
            let side = if is_getter { "Read" } else { "Write" };
            let _ = set_method(
                interp,
                target,
                &format!("<{side}Prop-{stripped}>"),
                MethodDef::unexported(interp, kind),
            );
        }
        with_target_mut(interp, target, |part| {
            part.properties_mut()
                .register(&format!("-{stripped}"), !kind_wo, !kind_ro);
        });
        if let Some(body) = getter_script {
            install_prop_script(interp, target, stripped, true, "", &body)?;
        }
        if let Some(body) = setter_script {
            install_prop_script(interp, target, stripped, false, "value", &body)?;
        }
    }
    bump_mutation_stamp(interp);
    Ok(Value::empty())
}

#[inline]
pub(super) fn def_target_name(target: &DefineTarget) -> String {
    match target {
        DefineTarget::Class(c) | DefineTarget::Object(c) => c.clone(),
    }
}
#[inline]
pub(super) fn set_method(
    interp: &mut Interp,
    target: &DefineTarget,
    name: &str,
    def: MethodDef,
) -> Result<Value> {
    let exported = def.exported;
    let mut old_id = None;
    update_target(interp, target, |part| {
        let methods = part.methods_mut();
        if let Some(slot) = methods.iter_mut().find(|(n, _)| n == name) {
            old_id = Some(slot.1.id);
            slot.1 = def;
        } else {
            methods.push((name.to_string(), def));
        }
        if exported {
            part.hidden_mut().retain(|h| h != name);
            part.mentioned_mut().retain(|m| m != name);
        }
    });
    if let Some(old_id) = old_id {
        oo_mut!(interp).drop_proc_memo(old_id);
    }
    Ok(Value::empty())
}

#[inline]
pub(super) fn set_export(
    interp: &mut Interp,
    target: &DefineTarget,
    name: &str,
    exported: bool,
) -> bool {
    bump_mutation_stamp(interp);
    if let DefineTarget::Object(_) = target {
        return with_target_mut(interp, target, |part| {
            if let Some(slot) = part.methods_mut().iter_mut().find(|(n, _)| n == name) {
                slot.1.exported = exported;
                slot.1.private = false;
                if exported {
                    part.hidden_mut().retain(|h| h != name);
                }
                return true;
            }
            if exported {
                part.hidden_mut().retain(|h| h != name);
                push_unique(part.exported_extra_mut(), name);
            } else {
                part.exported_extra_mut().retain(|x| x != name);
                push_unique(part.hidden_mut(), name);
            }
            true
        })
        .unwrap_or(false);
    }
    if let DefineTarget::Class(cn) = target {
        let has_own = oo!(interp)
            .class_of(cn)
            .is_some_and(|c| c.methods.iter().any(|(n, _)| n == name));
        if has_own {
            let hit = with_target_mut(interp, target, |part| {
                if let Some(slot) = part.methods_mut().iter_mut().find(|(n, _)| n == name) {
                    slot.1.exported = exported;
                    slot.1.private = false;
                    return true;
                }
                false
            })
            .unwrap_or(false);
            if hit {
                return true;
            }
        }
        return with_target_mut(interp, target, |part| {
            if exported {
                push_unique(part.exported_extra_mut(), name);
                return true;
            }
            part.exported_extra_mut().retain(|x| x != name);
            false
        })
        .unwrap_or(false);
    }
    false
}

#[inline]
pub(super) fn take_method(
    interp: &mut Interp,
    target: &DefineTarget,
    name: &str,
) -> Option<MethodDef> {
    bump_mutation_stamp(interp);
    let taken = with_target_mut(interp, target, |part| {
        let table = part.methods_mut();
        let pos = table.iter().position(|(n, _)| n == name)?;
        Some(table.remove(pos).1)
    })
    .flatten();
    if let Some(def) = &taken {
        oo_mut!(interp).drop_proc_memo(def.id);
    }
    taken
}

#[inline]
pub(super) fn delete_method(interp: &mut Interp, target: &DefineTarget, name: &str) {
    bump_mutation_stamp(interp);
    let removed = with_target_mut(interp, target, |part| {
        let table = part.methods_mut();
        let pos = table.iter().position(|(n, _)| n == name)?;
        Some(table.remove(pos).1)
    })
    .flatten();
    if let Some(def) = &removed {
        oo_mut!(interp).drop_proc_memo(def.id);
    }
}
