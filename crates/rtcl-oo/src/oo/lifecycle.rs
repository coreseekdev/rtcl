use super::*;
use rtcl_vm::interp::commands::event::queue_background_error;
use rtcl_vm::interp::commands::namespace::cmd_namespace;
use rtcl_vm::interp::ctx_guard::EnsRewriteGuard;
use rtcl_vm::interp::error_code as ec;
use rtcl_vm::interp::usage::U_CREATE_OBJECTNAME_ARG;
use rtcl_vm::interp::util::with_joined_str;
use rtcl_vm::interp::{EnsembleDef, InvalidationReason};
use rtcl_vm::value::tcl_quote;

#[inline]
pub(super) fn next_ns(interp: &mut Interp) -> u32 {
    let id = oo!(interp).alloc_obj_id();
    let mut buf = [0u8; 40];
    buf[..9].copy_from_slice(b"::oo::Obj");
    let mut n = id;
    let mut start = buf.len();
    loop {
        start -= 1;
        buf[start] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    let len = buf.len() - start;
    buf.copy_within(start.., 9);
    let s = core::str::from_utf8(&buf[..9 + len]).unwrap();
    oo_mut!(interp).intern_name(s)
}
#[inline]
pub(super) fn detach_object(interp: &mut Interp, key: &str, ns: &str, keep_ns: bool) {
    purge_ns_storage(interp, ns, keep_ns);
    detach_identity(interp, key, ns);
}
#[inline]
fn sweep_owned_commands(interp: &mut Interp, key: &str, myclass: bool) {
    let owned: Vec<String> = {
        let map = if myclass {
            &oo!(interp).myclass_commands
        } else {
            &oo!(interp).my_commands
        };
        if map.is_empty() {
            return;
        }
        map.iter()
            .filter(|(_, owner)| owner.as_str() == key)
            .map(|(k, _)| k.clone())
            .collect()
    };
    for k in owned {
        if myclass {
            oo_mut!(interp).myclass_commands.remove(&k);
        } else {
            oo_mut!(interp).my_commands.remove(&k);
        }
        interp.cmd.builtin_remove(&k);
        interp.note_delete_command(&k);
        if let Some(bare) = k.strip_prefix("::") {
            if !bare.contains("::") {
                interp.cmd.builtin_remove(bare);
                interp.note_delete_command(bare);
            }
        }
    }
}
#[inline]
pub(super) fn detach_identity(interp: &mut Interp, key: &str, ns: &str) {
    let was_class = oo!(interp).is_class(key);
    interp.invalidate(InvalidationReason::Tier1LeafRenamed { key });
    interp.invalidate(InvalidationReason::TableMutated);
    let kid = oo!(interp).lookup_name(key);
    oo_mut!(interp).caches.on_detach(kid, was_class);
    interp.cmd.object_remove(key);
    interp.note_delete_command(key);
    let nid = oo!(interp).lookup_name(ns);
    if let Some(nid) = nid {
        oo_mut!(interp).ns_to_owner.remove(&nid);
        oo_mut!(interp).my_detached.remove(&nid);
        oo_mut!(interp).myclass_detached.remove(&nid);
    }
    sweep_owned_commands(interp, key, false);
    sweep_owned_commands(interp, key, true);
    let has_renamed_my = oo!(interp).has_renamed_my;
    if has_renamed_my {
        let orphans: Vec<String> = interp
            .cmd
            .entries
            .iter()
            .filter_map(|(k, e)| e.as_builtin().map(|f| (k, *f)))
            .filter(|(k, f)| {
                let is_oo = *f as usize == cmd_oo_my as *const () as usize
                    || *f as usize == cmd_oo_myclass as *const () as usize
                    || *f as usize == cmd_oo_self as *const () as usize
                    || *f as usize == cmd_oo_next as *const () as usize
                    || *f as usize == cmd_oo_nextto as *const () as usize;
                is_oo
                    && !k.starts_with("::oo::Helpers::")
                    && !oo!(interp).my_commands.contains_key(*k)
                    && !oo!(interp).myclass_commands.contains_key(*k)
            })
            .map(|(k, _)| k.clone())
            .collect();
        for k in orphans {
            interp.cmd.builtin_remove(&k);
            interp.note_delete_command(&k);
        }
    }
    let key_id = oo!(interp).lookup_name(key);
    if let Some(key_id) = key_id {
        for a in oo_mut!(interp).active.iter_mut() {
            if a.obj == key_id {
                a.chain_invalid = true;
            }
        }
    }
    oo_mut!(interp).obj_remove(key);
    oo_mut!(interp).torn_down.remove(key);
    bump_mutation_stamp(interp);
    let kid = oo!(interp).lookup_name(key);
    if let Some(kid) = kid {
        oo_mut!(interp).creation_order.retain(|&k| k != kid);
    }
    sync_namespace_predicates(interp, ns);
}
#[inline]
pub(super) fn purge_ns_storage(interp: &mut Interp, ns: &str, keep_ns: bool) {
    let var_prefix = format!("{}::", ns.trim_start_matches(':'));
    interp.materialize_frame_links(&var_prefix);
    if !keep_ns {
        let nid = oo!(interp).lookup_name(ns);
        if let Some(nid) = nid {
            oo_mut!(interp).ns_to_owner.remove(&nid);
            oo_mut!(interp).my_detached.remove(&nid);
            oo_mut!(interp).myclass_detached.remove(&nid);
        }
        oo_mut!(interp).record_ns_delete(ns);
        interp.ns.namespaces.remove(ns);
        with_joined_str(ns, ":: oo ", |k| {
            interp.ns.namespaces.remove(k);
        });
    }
    interp.global_purge_prefix(&var_prefix);
}
#[inline]
pub(super) fn attach_object(interp: &mut Interp, key: &str, ns: &str, bump_cmd_gen: bool) {
    interp.invalidate(InvalidationReason::Tier1LeafRenamed { key });
    if bump_cmd_gen {
        interp.invalidate(InvalidationReason::TableMutated);
    }
    if interp
        .cmd
        .object_insert(key.to_string(), cmd_oo_object)
        .is_none()
    {
        interp.note_new_command(key);
    }
    super::register_object_emitter(interp, key);
    if key != ns {
        let nid = oo_mut!(interp).intern_name(ns);
        let kid = oo_mut!(interp).intern_name(key);
        oo_mut!(interp).ns_to_owner.insert(nid, kid);
    }
    if !ns.starts_with("::oo::Obj") {
        interp.ensure_ns_path(ns);
    }
    let kid = oo_mut!(interp).intern_name(key.as_ref());
    oo_mut!(interp).creation_order.push(kid);
    oo_mut!(interp).record_ns_insert(ns);
    sync_namespace_predicates(interp, ns);
}
#[inline]
pub(super) fn ensure_parent_namespaces(interp: &mut Interp, full: &str) {
    if let Some((parent, _)) = full.rsplit_once("::") {
        if !parent.is_empty() {
            interp.ensure_ns_path(parent);
        }
    }
}

#[inline]
pub(super) fn create_class_delegate(
    interp: &mut Interp,
    class_key: &str,
    class_ns: &str,
) -> (u32, u32) {
    let del_key_owned = format!("{class_ns}:: oo ::delegate");
    let del_key_id = oo_mut!(interp).intern_name(&del_key_owned);
    let del_ns_id = next_ns(interp);
    let del_epoch = oo!(interp).cur_obj_id();
    let oo_class_id = oo_mut!(interp).intern_name("::oo::class");
    oo_mut!(interp).objects.insert(
        del_key_id,
        OoObject::new_class(
            del_ns_id,
            del_epoch,
            oo_class_id,
            ClassPart {
                superclasses: vec!["::oo::object".to_string()],
                ..Default::default()
            },
        ),
    );
    with_oo_name(interp, del_ns_id, |interp, del_ns| {
        attach_object(interp, &del_key_owned, del_ns, false)
    });
    if let Some(o) = oo_mut!(interp).obj_get_mut(class_key) {
        if let Some(cp) = o.as_class_mut() {
            cp.delegate = Some(del_key_id);
        }
    }
    sync_namespace_predicates(interp, class_ns);
    (del_key_id, del_ns_id)
}
#[inline]
pub(super) fn install_delegate_mixin(interp: &mut Interp, class_key: &str) {
    let del_key = class_delegate_key(interp, class_key);
    if let Some(del_key) = del_key {
        if let Some(o) = oo_mut!(interp).obj_get_mut(class_key) {
            let mixins = &mut o.extra_mut().mixins;
            if !mixins.iter().any(|m| m == &del_key) {
                mixins.push(del_key);
            }
        }
    }
}
#[inline]
pub(super) fn mixin_class_delegates(interp: &mut Interp, class_key: &str) {
    let Some(del_id) = class_delegate(interp, class_key) else {
        return;
    };
    let supers_snapshot: Vec<String> = oo!(interp)
        .class_of(class_key)
        .map(|c| c.superclasses.clone())
        .unwrap_or_default();
    let super_delegates: Vec<String> = supers_snapshot
        .iter()
        .filter_map(|s| class_delegate(interp, s))
        .map(|id| oo!(interp).name_of(id).to_string())
        .collect();
    if let Some(del_cls) = oo_mut!(interp)
        .objects
        .get_mut(&del_id)
        .and_then(|o| o.as_class_mut())
    {
        for sd in super_delegates {
            if !del_cls.superclasses.contains(&sd) {
                del_cls.superclasses.push(sd);
            }
        }
    }
    install_delegate_mixin(interp, class_key);
    bump_mutation_stamp(interp);
}

#[inline]
pub(super) fn oo_class_builtin_ctor(
    interp: &mut Interp,
    key: &str,
    call_args: &[Value],
    typed: &str,
) -> Result<Value> {
    let via_next = std::mem::take(&mut interp.frame_next_call);
    let level0 = interp.frame_level0_args.take();
    if call_args.len() > 1 {
        let head = if via_next {
            typed.to_string()
        } else {
            let take = match level0.as_ref().and_then(|l0| l0.get(1)).map(|v| v.as_str()) {
                Some("new") => 2,
                _ => 3,
            };
            match level0.as_ref() {
                Some(l0) if !l0.is_empty() => l0
                    .iter()
                    .take(take.min(l0.len()))
                    .map(|v| tcl_quote(v.as_str()))
                    .collect::<Vec<_>>()
                    .join(" "),
                _ => typed.to_string(),
            }
        };
        return Err(Error::wrong_args_msg(format!(
            "wrong # args: should be \"{head} ?definitionScript?\""
        )));
    }
    let ns_str = object_ns_of(interp, key).to_string();
    let del_key = format!("{ns_str}:: oo ::delegate");
    if !oo!(interp).obj_contains(&del_key) {
        create_class_delegate(interp, key, &ns_str);
        bump_mutation_stamp(interp);
    }
    let r = match call_args.first() {
        Some(script) => {
            let prev_caller = capture_define_caller(interp);
            let synth_call = Value::from_list(&[
                Value::from_str("::oo::define"),
                Value::from_str(key),
                script.clone(),
            ])
            .as_str()
            .to_string();
            let r = run_define_script(
                interp,
                DefineTarget::Class(key.to_string()),
                script,
                "class",
                2,
                3,
                Some(synth_call),
            );
            oo_mut!(interp).define_caller_ns = prev_caller;
            r
        }
        None => Ok(Value::empty()),
    };
    mixin_class_delegates(interp, key);
    r
}

#[inline]
fn begin_construct(interp: &mut Interp, key: &str) {
    oo_mut!(interp).constructing.insert(key.to_string());
}
#[inline]
fn abandon_construct(interp: &mut Interp, key: &str) {
    oo_mut!(interp).constructing.remove(key);
    oo_mut!(interp).stillborn.remove(key);
}
#[inline]
fn finish_construct(interp: &mut Interp, key: &str) -> Result<()> {
    oo_mut!(interp).constructing.remove(key);
    if oo_mut!(interp).stillborn.remove(key) {
        oo_bail!(interp; ec::TCL_OO_STILLBORN; "object deleted in constructor");
    }
    Ok(())
}
#[allow(clippy::too_many_arguments)]
#[inline]
fn run_constructor(
    interp: &mut Interp,
    key_id: u32,
    chain: &Rc<[ChainEntry]>,
    call_args: &[Value],
    track_key: &str,
    exec_typed: &str,
    typed_val: &Value,
    typed: &str,
    mid: &[&str],
) -> Result<()> {
    let method_id = oo_mut!(interp).intern_name("constructor");
    begin_construct(interp, track_key);
    let r = exec_chain_simple(
        interp, key_id, method_id, chain, call_args, exec_typed, typed_val, false, None,
    );
    if let Err(e) = r {
        abandon_construct(interp, track_key);
        destroy_object_implicit(interp, track_key, false)?;
        if let Some(msg) = ctor_arity_rewrite(interp, e.to_string(), chain, typed, mid) {
            return Err(Error::WrongArgsMsg(msg));
        }
        return Err(e);
    }
    finish_construct(interp, track_key)
}
#[inline]
pub(super) fn oo_create(
    interp: &mut Interp,
    class_key: &str,
    rest: &[Value],
    typed: &str,
) -> Result<Value> {
    oo_create_inner(interp, class_key, rest, typed, None)
}
#[inline]
pub(super) fn oo_create_with_ns(
    interp: &mut Interp,
    class_key: &str,
    rest: &[Value],
    typed: &str,
) -> Result<Value> {
    if rest.len() < 2 {
        oo_bail!(wrong typed; 3; 2 + rest.len(); "objectName namespaceName ?arg ...?");
    }
    let ns = qualify(
        &interp.syms.borrow().get(interp.current_namespace),
        rest[1].as_str(),
    );
    if interp.ns_exists(&ns) {
        oo_bail!(msg format!("can't create namespace \"{ns}\": already exists"));
    }
    let mut inner_rest: Vec<Value> = Vec::with_capacity(rest.len() - 1);
    inner_rest.push(rest[0].clone());
    inner_rest.extend_from_slice(&rest[2..]);
    oo_create_inner(interp, class_key, &inner_rest, typed, Some(&ns))
}

#[inline]
fn create_object_for(
    interp: &mut Interp,
    class_key: &str,
    ns_id: u32,
    epoch: usize,
    class_id: u32,
    is_meta: bool,
) -> OoObject {
    if is_meta {
        let configurable = class_key == "::oo::configurable";
        let mut methods = Vec::new();
        if configurable {
            methods.push(("configure".to_string(), builtin_method(interp, "configure")));
        }
        OoObject::new_class(
            ns_id,
            epoch,
            class_id,
            ClassPart {
                superclasses: vec!["::oo::object".to_string()],
                abstract_class: class_key == "::oo::abstract",
                singleton_class: class_key == "::oo::singleton",
                configurable,
                methods,
                ..Default::default()
            },
        )
    } else {
        OoObject::new(ns_id, epoch, class_id)
    }
}
#[inline]
fn create_meta_definition(
    interp: &mut Interp,
    canonical: &str,
    rest: &[Value],
    ns_id: u32,
    typed: &str,
    name_typed: &str,
    ns_override: Option<&str>,
) -> Result<()> {
    if rest.len() > 2 {
        let e = wrong_args(
            typed,
            2,
            2 + rest.len(),
            format!("create {name_typed} ?definitionScript?"),
        );
        with_oo_name(interp, ns_id, |interp, ns| {
            detach_object(interp, canonical, ns, false)
        });
        return Err(e);
    }
    let created_delegate = with_oo_name(interp, ns_id, |interp, ns| {
        create_class_delegate(interp, canonical, ns)
    });
    bump_mutation_stamp(interp);
    if rest.len() > 1 {
        let prev_caller = capture_define_caller(interp);
        let shift = usize::from(ns_override.is_some());
        let synth_call = Value::from_list(&[
            Value::from_str("::oo::define"),
            Value::from_str(canonical),
            rest[1].clone(),
        ])
        .as_str()
        .to_string();
        let r = run_define_script(
            interp,
            DefineTarget::Class(canonical.to_string()),
            &rest[1],
            "class",
            rest.len() + 1 + shift,
            rest.len() + 2 + shift,
            Some(synth_call),
        );
        oo_mut!(interp).define_caller_ns = prev_caller;
        if let Err(e) = r {
            let (dk_id, dns_id) = created_delegate;
            with_oo_name(interp, dk_id, |interp, dk| {
                with_oo_name(interp, dns_id, |interp, dns| {
                    detach_object(interp, dk, dns, false)
                })
            });
            with_oo_name(interp, ns_id, |interp, ns| {
                detach_object(interp, canonical, ns, false)
            });
            return Err(e);
        }
    }
    mixin_class_delegates(interp, canonical);
    Ok(())
}
#[inline]
fn oo_create_inner(
    interp: &mut Interp,
    class_key: &str,
    rest: &[Value],
    typed: &str,
    ns_override: Option<&str>,
) -> Result<Value> {
    let is_meta =
        class_key == "::oo::class" || class_hierarchy_contains(interp, class_key, "::oo::class");
    let (abs_cls, single_cls) = {
        let st = oo!(interp);
        match st.class_of(class_key) {
            Some(c) => (c.abstract_class, c.singleton_class),
            None => (false, false),
        }
    };
    if abs_cls || single_cls {
        let msg = if abs_cls {
            "unknown method \"create\": must be destroy"
        } else {
            "unknown method \"create\": must be destroy or new"
        };
        oo_bail!(interp; &ec::lookup_method("create"); msg);
    }
    if rest.is_empty() {
        return Err(wrong_args(typed, 2, 2, U_CREATE_OBJECTNAME_ARG));
    }
    let name_typed = rest[0].as_str().to_string();
    if name_typed.is_empty() {
        oo_bail!(interp; ec::TCL_OO_EMPTY_NAME; "object name must not be empty");
    }
    let canonical = qualify(
        &interp.syms.borrow().get(interp.current_namespace),
        &name_typed,
    );
    ensure_parent_namespaces(interp, &canonical);
    if command_exists_any(interp, &canonical) {
        oo_bail!(interp; ec::TCL_OO_OVERWRITE_OBJECT; format!("can't create object \"{name_typed}\": command already exists with that name"));
    }
    let ns_id = match ns_override {
        Some(ns) => {
            let _ = oo!(interp).alloc_obj_id();
            oo_mut!(interp).intern_name(ns)
        }
        None => next_ns(interp),
    };
    let epoch = oo!(interp).cur_obj_id();
    let class_id = oo_mut!(interp).intern_name(class_key);
    let obj = create_object_for(interp, class_key, ns_id, epoch, class_id, is_meta);
    oo_mut!(interp).obj_insert(canonical.as_str(), obj);
    with_oo_name(interp, ns_id, |interp, ns| {
        attach_object(interp, &canonical, ns, true)
    });
    bump_mutation_stamp(interp);
    let meta_ctor_chain = is_meta.then(|| ctor_chain(interp, class_key)).flatten();
    let has_user_ctor = meta_ctor_chain.as_ref().is_some_and(|ch| {
        ch.iter()
            .any(|e| !matches!(&e.def.kind, MethodKind::Builtin(k) if *k == "class_ctor"))
    });
    if is_meta && !has_user_ctor {
        create_meta_definition(
            interp,
            &canonical,
            rest,
            ns_id,
            typed,
            &name_typed,
            ns_override,
        )?;
    }
    if let Some(chain) = if is_meta {
        meta_ctor_chain.filter(|_| has_user_ctor)
    } else {
        ctor_chain(interp, class_key)
    } {
        let typed_val = Value::from_str(&name_typed);
        let call_args: Vec<Value> = rest[1..].to_vec();
        let mut l0 = vec![Value::from_str(typed), Value::from_str("create")];
        l0.extend(rest.iter().cloned());
        interp.frame_level0_args = Some(rtcl_vm::interp::Level0View::from_owned(l0));
        let key_id = oo_mut!(interp).intern_name(&canonical);
        run_constructor(
            interp,
            key_id,
            &chain,
            &call_args,
            &canonical,
            &name_typed,
            &typed_val,
            typed,
            &["create", name_typed.as_str()],
        )?;
    }
    Ok(Value::from_str(&canonical))
}

#[inline]
pub(super) fn oo_new(
    interp: &mut Interp,
    class_key: &str,
    rest: &[Value],
    typed: &str,
) -> Result<Value> {
    if class_key == "::oo::class" {
        oo_bail!(msg "unknown method \"new\": must be create or destroy".to_string());
    }
    let (is_singleton, existing) = match oo!(interp).class_of(class_key) {
        Some(c) if c.abstract_class => {
            oo_bail!(msg "unknown method \"new\": must be destroy".to_string());
        }
        Some(c) => (c.singleton_class, c.singleton_instance.clone()),
        None => (false, None),
    };
    if let Some(inst) = existing {
        if oo!(interp).obj_contains(&inst) {
            return Ok(Value::from_str(&inst));
        }
    }
    let is_meta_new = !is_singleton && class_hierarchy_contains(interp, class_key, "::oo::class");
    let ns_id = next_ns(interp);
    let epoch = oo!(interp).cur_obj_id();
    let class_id = oo_mut!(interp).intern_name(class_key);
    with_oo_name(interp, ns_id, |interp, ns| {
        let tail = &ns[6..]; /* "ObjN" */
        let need_cmd_gen_bump =
            interp.cmd.entries.contains_key(ns) || interp.cmd.entries.contains_key(tail);
        let obj = if is_meta_new {
            OoObject::new_class(
                ns_id,
                epoch,
                class_id,
                ClassPart {
                    superclasses: vec!["::oo::object".to_string()],
                    ..Default::default()
                },
            )
        } else {
            OoObject::new(ns_id, epoch, class_id)
        };
        oo_mut!(interp).objects.insert(ns_id, obj);
        if let Some(oo_ns_id) = oo!(interp).lookup_name("::oo") {
            oo!(interp).caches.evict_oo_ns_keys(oo_ns_id);
        }
        attach_object(interp, ns, ns, need_cmd_gen_bump);
        if let Some(chain) = ctor_chain(interp, class_key) {
            let typed_val = Value::from_str(ns);
            let call_args: Vec<Value> = rest.to_vec();
            let mut l0 = vec![Value::from_str(typed), Value::from_str("new")];
            l0.extend(rest.iter().cloned());
            interp.frame_level0_args = Some(rtcl_vm::interp::Level0View::from_owned(l0));
            run_constructor(
                interp,
                ns_id,
                &chain,
                &call_args,
                ns,
                ns,
                &typed_val,
                typed,
                &["new"],
            )?;
        }
        if is_singleton {
            if let Some(c) = oo_mut!(interp).class_of_mut(class_key) {
                c.singleton_instance = Some(ns.to_string());
            }
            if let Some(o) = oo_mut!(interp).objects.get_mut(&ns_id) {
                let mixins = &mut o.extra_mut().mixins;
                if !mixins.iter().any(|m| m == "::oo::SingletonInstance") {
                    mixins.insert(0, "::oo::SingletonInstance".to_string());
                }
            }
            bump_mutation_stamp(interp);
        }
        Ok(Value::from_str(ns))
    })
}

#[inline]
pub(super) fn ctor_arity_rewrite(
    interp: &Interp,
    msg: String,
    chain: &[ChainEntry],
    typed: &str,
    mid: &[&str],
) -> Option<String> {
    if interp.global_get("errorCode").map(|v| v.as_str()) != Some("TCL WRONGARGS") {
        return None;
    }
    let head = chain.first()?;
    let has_args = head.def.params.last().map(|(p, _)| p.as_str()) == Some("args");
    let mut suffix = String::from(" constructor");
    let mut spec: Vec<String> = Vec::new();
    for (i, (p, d)) in head.def.params.iter().enumerate() {
        let word = if has_args && i == head.def.params.len() - 1 {
            "?arg ...?".to_string()
        } else if d.is_some() {
            /* perf-lint:expect(PERF012, reason = "once-per-object rename/migrate op") */
            format!("?{p}?")
        } else {
            p.clone()
        };
        suffix.push(' ');
        suffix.push_str(&word);
        spec.push(word);
    }
    let msg_inner = msg
        .strip_prefix("wrong # args: should be \"")
        .and_then(|m| m.strip_suffix('"'));
    if !msg_inner.is_some_and(|inner| inner.ends_with(&suffix)) {
        return None;
    }
    let mut parts: Vec<String> = vec![tcl_quote(typed)];
    parts.extend(mid.iter().map(|w| tcl_quote(w)));
    parts.extend(spec);
    Some(format!("wrong # args: should be \"{}\"", parts.join(" ")))
}
#[inline]
fn ctor_cache_key(target: u32) -> ChainCacheKey {
    ChainCacheKey {
        target,
        method: 0,
        kind: ChainKind::Ctor,
        ctx: 0,
    }
}
#[inline]
pub(super) fn ctor_chain(interp: &mut Interp, class_key: &str) -> Option<Rc<[ChainEntry]>> {
    if let Some(cid) = oo!(interp).lookup_name(class_key) {
        if let Some(chain) = oo!(interp)
            .caches
            .get_chain(ctor_cache_key(cid), oo!(interp).mutation_ctr)
        {
            return if chain.is_empty() { None } else { Some(chain) };
        }
    }
    let mut out = Vec::new();
    for c in linearize(interp, class_key) {
        let mut has_own_ctor = false;
        if let Some(cls) = oo!(interp).class_of(&c) {
            if let Some(def) = &cls.constructor {
                has_own_ctor = true;
                let owner = Owner::Class(oo!(interp).lookup_name(&c).expect("class interned"));
                out.push(ChainEntry::new(
                    owner,
                    def.clone(),
                    "<constructor>",
                    Some(Rc::clone(&cls.variables)),
                ));
            }
        }
        if c == "::oo::class" && !has_own_ctor {
            let oid = oo_mut!(interp).intern_name("::oo::class");
            out.push(ChainEntry::new(
                Owner::Class(oid),
                builtin_method(interp, "class_ctor"),
                "<constructor>",
                None,
            ));
        }
    }
    let chain = if out.is_empty() {
        Rc::clone(&oo!(interp).caches.empty_chain)
    } else {
        Rc::from(out)
    };
    let cid = oo_mut!(interp).intern_name(class_key);
    let mctr = oo!(interp).mutation_ctr;
    oo_mut!(interp)
        .caches
        .put_chain(ctor_cache_key(cid), mctr, Rc::clone(&chain));
    if chain.is_empty() {
        None
    } else {
        Some(chain)
    }
}
#[inline]
pub(super) fn bump_mutation_stamp(interp: &mut Interp) {
    oo_mut!(interp).mutation_ctr += 1;
    let any_cf = oo!(interp)
        .objects
        .values()
        .any(|o| o.as_class().is_some_and(|c| !c.filters.is_empty()));
    oo_mut!(interp).has_any_class_filter = any_cf;
}
#[inline]
pub(super) fn dtor_chain(interp: &Interp, class_key: &str) -> Vec<ChainEntry> {
    let mut out = Vec::new();
    for c in linearize(interp, class_key) {
        if let Some(cls) = oo!(interp).class_of(&c) {
            if let Some(def) = &cls.destructor {
                let owner = Owner::Class(oo!(interp).lookup_name(&c).expect("class interned"));
                out.push(ChainEntry::new(
                    owner,
                    def.clone(),
                    "<destructor>",
                    Some(Rc::clone(&cls.variables)),
                ));
            }
        }
    }
    out
}
#[inline]
pub(super) fn class_hierarchy_contains(interp: &Interp, class_key: &str, target: &str) -> bool {
    if !oo!(interp).is_class(class_key) {
        return false;
    }
    for c in linearize(interp, class_key) {
        if c == target {
            return true;
        }
        if let Some(cls) = oo!(interp).class_of(&c) {
            for m in &cls.mixins {
                if m == target || linearize(interp, m).iter().any(|x| x == target) {
                    return true;
                }
            }
        }
    }
    false
}
#[inline]
pub(super) fn object_is_instance_of(interp: &Interp, key: &str, class_key: &str) -> bool {
    let st = oo!(interp);
    let Some(obj) = st.obj_get(key) else {
        return false;
    };
    if class_hierarchy_contains(interp, st.name_of(obj.class), class_key) {
        return true;
    }
    obj.mixins()
        .iter()
        .any(|m| linearize(interp, m).iter().any(|c| c == class_key))
}
pub(super) enum DestroyMode {
    Explicit,
    Implicit,
}

#[inline]
pub(super) fn destroy_object(interp: &mut Interp, key: &str, keep_ns: bool) -> Result<Value> {
    destroy_object_mode(interp, key, keep_ns, DestroyMode::Explicit)
}
#[inline]
pub(super) fn destroy_object_implicit(
    interp: &mut Interp,
    key: &str,
    keep_ns: bool,
) -> Result<Value> {
    destroy_object_mode(interp, key, keep_ns, DestroyMode::Implicit)
}
#[inline]
fn collect_victims(
    interp: &Interp,
    key: &str,
    mut pred: impl FnMut(&OoObject, &str) -> bool,
) -> Vec<u32> {
    oo!(interp)
        .creation_order
        .iter()
        .copied()
        .filter(|&id| {
            let k = oo!(interp).name_of(id).to_string();
            k != key && oo!(interp).objects.get(&id).is_some_and(|o| pred(o, &k))
        })
        .collect()
}
#[inline]
fn destroy_object_mode(
    interp: &mut Interp,
    key: &str,
    keep_ns: bool,
    mode: DestroyMode,
) -> Result<Value> {
    if !oo!(interp).obj_contains(key) {
        return Ok(Value::empty());
    }
    if !oo_mut!(interp).destroying.insert(key.to_string()) {
        return Ok(Value::empty());
    }
    let constructing = oo!(interp).constructing.contains(key);
    if constructing {
        oo_mut!(interp).stillborn.insert(key.to_string());
    }
    let r = destroy_object_inner(interp, key, keep_ns, mode);
    oo_mut!(interp).destroying.remove(key);
    r
}

#[inline]
fn destroy_class_children(interp: &mut Interp, key: &str, delegate_key: Option<u32>) -> Result<()> {
    let victims = collect_victims(interp, key, |o, k| {
        !o.is_class() && object_is_instance_of(interp, k, key)
    });
    for vid in victims {
        with_oo_name(interp, vid, |interp, v| {
            destroy_object_implicit(interp, v, false)
        })?;
    }
    let subvictims = collect_victims(interp, key, |o, k| {
        o.is_class()
            && (class_hierarchy_contains(interp, k, key) || object_is_instance_of(interp, k, key))
    });
    for vid in subvictims {
        with_oo_name(interp, vid, |interp, v| {
            destroy_object_implicit(interp, v, false)
        })?;
    }
    if let Some(dk_id) = delegate_key {
        with_oo_name(interp, dk_id, |interp, dk| {
            destroy_object_implicit(interp, dk, false)
        })?;
    }
    Ok(())
}
#[inline]
fn destroy_nested_objects(interp: &mut Interp, key: &str) -> Result<()> {
    let ns_str = object_ns_of(interp, key).to_string();
    let prefix = format!("{ns_str}::");
    let victims: Vec<String> = oo!(interp)
        .creation_order
        .iter()
        .copied()
        .filter_map(|id| {
            let k = oo!(interp).name_of(id).to_string();
            (k.starts_with(&prefix) && oo!(interp).obj_contains(&k)).then(|| k.clone())
        })
        .collect();
    for v in victims {
        destroy_object_implicit(interp, &v, false)?;
    }
    Ok(())
}
#[inline]
pub(super) fn destroy_object_inner(
    interp: &mut Interp,
    key: &str,
    keep_ns: bool,
    mode: DestroyMode,
) -> Result<Value> {
    let Some((is_class, class_key, delegate_key)) = oo!(interp)
        .obj_get(key)
        .map(|o| (o.is_class(), o.class, o.as_class().and_then(|c| c.delegate)))
    else {
        return Ok(Value::empty());
    };
    let mut dtor_error: Option<Error> = None;
    let mut dtor_result = Value::empty();
    let chain: Rc<[ChainEntry]> = Rc::from(dtor_chain(interp, oo!(interp).name_of(class_key)));
    if !chain.is_empty() {
        let key_id = oo_mut!(interp).intern_name(key);
        let method_id = oo_mut!(interp).intern_name("destructor");
        let typed_val = Value::from_str(key);
        interp.frame_level0_empty = true;
        let saved_log = match mode {
            DestroyMode::Implicit => Some(interp.error_state.save_log_state(true, true)),
            DestroyMode::Explicit => None,
        };
        match exec_chain_simple(
            interp,
            key_id,
            method_id,
            &chain,
            &[],
            key,
            &typed_val,
            false,
            None,
        ) {
            Ok(v) => dtor_result = v,
            Err(e) => match mode {
                DestroyMode::Implicit => {
                    queue_background_error(interp, &e);
                }
                DestroyMode::Explicit => dtor_error = Some(e),
            },
        }
        if let Some(saved) = saved_log {
            interp.error_state.restore_log_state(saved);
        }
    }
    if is_class {
        destroy_class_children(interp, key, delegate_key)?;
    }
    oo_mut!(interp).torn_down.insert(key.to_string());
    if !keep_ns {
        destroy_nested_objects(interp, key)?;
    }
    let ns_id = object_ns_id_of(interp, key);
    with_oo_name(interp, ns_id, |interp, ns| {
        purge_ns_storage(interp, ns, keep_ns)
    });
    with_oo_name(interp, ns_id, |interp, ns| detach_identity(interp, key, ns));
    match dtor_error {
        Some(e) => Err(e),
        None => Ok(dtor_result),
    }
}

#[inline]
fn replace_refs(items: &mut [String], old: &str, new: &str) {
    for item in items {
        if item == old {
            *item = new.to_string();
        }
    }
}

#[inline]
fn move_renamed_cmd(interp: &mut Interp, old_key: &str, new_key: &str) {
    for ov in [old_key.to_string(), canonical_name(old_key)] {
        let removed = interp.cmd.object_remove(&ov);
        interp.note_delete_command(&ov);
        if let Some(func) = removed {
            let nv = new_key.to_string();
            if interp.cmd.object_insert(nv.clone(), func.clone()).is_none() {
                interp.note_new_command(&nv);
            }
            super::register_object_emitter(interp, &nv);
            if let Some(c) = interp.cmd_category_remove(&ov) {
                interp.cmd_category_insert(&nv, c);
            }
            if let Some(m) = interp.cmd_meta_remove(&ov) {
                interp.cmd_meta_insert(&nv, m);
            }
            break;
        }
    }
    let oo_old_c = canonical_name(old_key);
    let oo_new_c = canonical_name(new_key);
    for owner in oo_mut!(interp).my_commands.values_mut() {
        if *owner == oo_old_c {
            *owner = oo_new_c.clone();
        }
    }
    let old_id = oo!(interp).lookup_name(oo_old_c.as_str());
    if let Some(old_id) = old_id {
        let new_id = oo_mut!(interp).intern_name(oo_new_c.as_str());
        if let Some(p) = oo_mut!(interp)
            .creation_order
            .iter_mut()
            .find(|k| **k == old_id)
        {
            *p = new_id;
        }
    }
}
#[inline]
pub(crate) fn oo_rename(interp: &mut Interp, old_key: &str, new_key: &str) -> Result<()> {
    let oo_old = canonical_name(old_key);
    if new_key.is_empty() {
        if let Some(set) = oo_mut!(interp).define_deleted.last_mut() {
            set.insert(oo_old.clone());
        }
        destroy_object_implicit(interp, &oo_old, false)?;
        return Ok(());
    }
    let oo_new = canonical_name(new_key);
    for t in oo_mut!(interp).define_stack.iter_mut() {
        let (DefineTarget::Class(k) | DefineTarget::Object(k)) = t;
        if *k == oo_old {
            *k = oo_new.clone();
        }
    }
    bump_mutation_stamp(interp);
    oo_mut!(interp).caches.clear_all();
    let removed_obj = oo_mut!(interp).obj_remove(oo_old.as_str());
    if let Some(o) = removed_obj {
        let is_class = o.is_class();
        let ns_id = o.ns;
        let old_id = oo_mut!(interp).intern_name(oo_old.as_str());
        let new_id = oo_mut!(interp).intern_name(oo_new.as_str());
        let ns_matches_new = {
            let st = oo!(interp);
            oo_new.as_str() == st.name_of(ns_id)
        };
        if !is_class && ns_matches_new {
            oo_mut!(interp).ns_to_owner.remove(&ns_id);
        } else {
            oo_mut!(interp).ns_to_owner.insert(ns_id, new_id);
        }
        oo_mut!(interp).obj_insert(oo_new.as_str(), o);
        for ent in oo_mut!(interp).objects.values_mut() {
            if is_class && ent.class == old_id {
                ent.class = new_id;
            }
            if let Some(ex) = ent.extra.as_deref_mut() {
                replace_refs(&mut ex.mixins, &oo_old, &oo_new);
            }
            if is_class {
                if let Some(cl) = ent.as_class_mut() {
                    replace_refs(&mut cl.superclasses, &oo_old, &oo_new);
                    replace_refs(&mut cl.mixins, &oo_old, &oo_new);
                }
            }
        }
        move_renamed_cmd(interp, old_key, new_key);
        return Ok(());
    }
    Ok(())
}
fn command_tail<'a>(key: &'a str, src_pfx: &str) -> Option<&'a str> {
    key.strip_prefix(src_pfx)
        .filter(|rest| !rest.contains("::"))
}
#[inline]
fn rewrite_export_ensemble(
    d: &Rc<EnsembleDef>,
    dst_ns: &str,
    src_pfx: &str,
    dst_pfx: &str,
) -> EnsembleDef {
    let rewrite = |word: &str| -> String {
        if let Some(tail) = word.strip_prefix(src_pfx) {
            format!("{dst_pfx}{tail}")
        } else {
            word.to_string()
        }
    };
    let mut nd = (**d).clone();
    nd.namespace = dst_ns.to_string();
    nd.map = nd
        .map
        .iter()
        .map(|(sub, words)| {
            let mut w = words.clone();
            if let Some(first) = w.first_mut() {
                *first = rewrite(first);
            }
            (sub.clone(), w)
        })
        .collect();
    nd.map_vals = nd
        .map
        .iter()
        .map(|(_, words)| words.iter().map(|w| Value::from_str(w.as_str())).collect())
        .collect();
    if let Some(u) = nd.unknown.as_mut() {
        if let Some(first) = u.first_mut() {
            *first = rewrite(first);
        }
    }
    nd
}
#[inline]
fn copy_ns_commands(interp: &mut Interp, src_ns: &str, dst_ns: &str) {
    if src_ns == dst_ns {
        return;
    }
    interp.ensure_ns_materialized(dst_ns);
    let src_pfx = format!("{}::", src_ns.trim_end_matches(':'));
    let dst_pfx = format!("{}::", dst_ns.trim_end_matches(':'));
    if let Some(src) = interp.ns.namespaces.get(src_ns) {
        let pats = src.export_patterns.clone();
        if let Some(dst) = interp.ns.namespaces.get_mut(dst_ns) {
            dst.export_patterns = pats;
        }
    }
    let procs: Vec<(String, Rc<ProcDef>)> = interp
        .cmd
        .proc_keys()
        .filter_map(|k| {
            let rest = command_tail(k, &src_pfx)?;
            let def = interp.cmd.proc_get(k)?;
            Some((format!("{dst_pfx}{rest}"), Rc::clone(def)))
        })
        .collect();
    for (nk, def) in procs {
        if interp.cmd.proc_insert(nk.clone(), def).is_none() {
            interp.note_new_command(&nk);
        }
    }
    let aliases: Vec<(String, String)> = interp
        .cmd
        .alias_keys()
        .filter_map(|k| {
            let rest = command_tail(k, &src_pfx)?;
            let target = interp.cmd.alias_get(k).cloned().unwrap_or_default();
            Some((format!("{dst_pfx}{rest}"), target))
        })
        .collect();
    for (nk, target) in aliases {
        interp.cmd.alias_insert(nk, target);
    }
    let ensembles: Vec<(String, Rc<EnsembleDef>)> = interp
        .cmd
        .ensemble_keys()
        .filter_map(|k| {
            let rest = command_tail(k, &src_pfx)?;
            interp.cmd.ensemble_get(k).map(|d| {
                (
                    format!("{dst_pfx}{rest}"),
                    Rc::new(rewrite_export_ensemble(d, dst_ns, &src_pfx, &dst_pfx)),
                )
            })
        })
        .collect();
    for (nk, def) in ensembles {
        if interp.cmd.ensemble_insert(nk.clone(), def).is_none() {
            interp.note_new_command(&nk);
        }
    }
    interp.invalidate(InvalidationReason::TableMutated);
}

#[inline]
fn copy_object_globals(interp: &mut Interp, ns: &str, new_ns: &str) {
    let src_prefix = format!("{}::", ns.trim_start_matches(':'));
    let dst_prefix = format!("{}::", new_ns.trim_start_matches(':'));
    for (k, v) in interp.global_entries_with_prefix(&src_prefix) {
        /* perf-lint:expect(PERF012, reason = "once-per-object rename/migrate op") */
        let new_key = format!("{}{}", dst_prefix, &k[src_prefix.len()..]);
        let is_array = interp.global_is_array(&k);
        interp.global_insert(new_key.clone(), v);
        if !is_array {
            continue;
        }
        interp.global_mark_array(&new_key, None);
        let elems: Vec<(String, Value)> = interp
            .var_arena
            .root()
            .get(&k)
            .and_then(|v| v.elements())
            .map(|t| {
                t.order_entries()
                    .filter(|(_, ev)| ev.has_value())
                    .map(|(ek, ev)| (ek.to_string(), ev.value.clone()))
                    .collect()
            })
            .unwrap_or_default();
        for (idx, ev) in elems {
            /* perf-lint:expect(PERF012, reason = "once-per-object rename/migrate op") */
            interp.global_insert(format!("{new_key}({idx})"), ev);
        }
    }
}
#[inline]
pub(super) extern "Rust" fn cmd_oo_copy(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 || args.len() > 4 {
        oo_bail!(wrong "oo::copy"; 2; args.len(); "sourceName ?targetName? ?targetNamespace?");
    }
    let src_typed = args[1].as_str();
    let src_id = match resolve_object_key_id(interp, src_typed) {
        Some(id) if oo!(interp).objects.contains_key(&id) => id,
        _ => return Err(does_not_refer!(interp, true, src_typed)),
    };
    let (target_typed, full, ns_override) = if args.len() == 4 {
        let name = args[2].as_str().to_string();
        let ns = args[3].as_str().to_string();
        let canon_ns = canonical_name(&ns);
        if interp.ns_exists(&canon_ns) {
            oo_bail!(msg format!("{ns} refers to an existing namespace"));
        }
        let full = qualify(&interp.syms.borrow().get(interp.current_namespace), &name);
        (name, full, Some(canon_ns))
    } else if args.len() == 3 {
        let name = args[2].as_str().to_string();
        let full = qualify(&interp.syms.borrow().get(interp.current_namespace), &name);
        (name, full, None)
    } else {
        let id = oo!(interp).alloc_obj_id();
        let name = format!("::oo::Obj{id}");
        (name.clone(), name, None)
    };
    ensure_parent_namespaces(interp, &full);
    if command_exists_any(interp, &full) {
        oo_bail!(interp; ec::TCL_OO_OVERWRITE_OBJECT; format!("can't create object \"{target_typed}\": command already exists with that name"));
    }
    let (source, ns, is_class_src, src_del_key, src_del_part) = {
        let o = oo!(interp)
            .objects
            .get(&src_id)
            .expect("oo::copy source exists")
            .clone();
        let del_key = o
            .as_class()
            .and_then(|cl| cl.delegate)
            .map(|id| oo!(interp).name_of(id).to_string());
        let del_part = del_key
            .as_deref()
            .and_then(|dk| oo!(interp).class_of(dk).cloned());
        let ns = oo!(interp).name_of(o.ns).to_string();
        let ic = o.is_class();
        (o, ns, ic, del_key, del_part)
    };
    let copy_id = oo!(interp).alloc_obj_id();
    let new_ns = ns_override.unwrap_or_else(|| format!("::oo::Obj{copy_id}"));
    let mut copy = source;
    copy.ns = oo_mut!(interp).intern_name(new_ns.as_str());
    copy.epoch = copy_id;
    if let Some(cl) = copy.as_class_mut() {
        cl.delegate = None;
    }
    if let Some(old_dk) = src_del_key {
        if let Some(ex) = copy.extra.as_deref_mut() {
            ex.mixins.retain(|m| m != &old_dk);
        }
    }
    oo_mut!(interp).obj_insert(full.as_str(), copy);
    attach_object(interp, &full, &new_ns, true);
    if is_class_src {
        let (new_dk_id, _) = create_class_delegate(interp, &full, &new_ns);
        if let Some(mut dp) = src_del_part {
            dp.delegate = None;
            if let Some(new_dcls) = oo_mut!(interp)
                .objects
                .get_mut(&new_dk_id)
                .and_then(|o| o.as_class_mut())
            {
                *new_dcls = dp;
            }
        }
        install_delegate_mixin(interp, &full);
        copy_ns_commands(interp, &ns, &new_ns);
        bump_mutation_stamp(interp);
        return Ok(Value::from_str(&full));
    }
    copy_ns_commands(interp, &ns, &new_ns);
    bump_mutation_stamp(interp);
    copy_object_globals(interp, &ns, &new_ns);
    let chain: Rc<[ChainEntry]> = Rc::from(build_chain(interp, &full, "<cloned>", true, None));
    if !chain.is_empty() {
        let key_id = oo_mut!(interp).intern_name(&full);
        let method_id = oo_mut!(interp).intern_name("<cloned>");
        let src_val = Value::from_str(oo!(interp).name_of(src_id));
        let r = {
            let mut rw_ctx = EnsRewriteGuard::arm(interp);
            let interp = &mut *rw_ctx;
            let typed_val = Value::from_str(&full);
            exec_chain_simple(
                interp,
                key_id,
                method_id,
                &chain,
                &[src_val],
                &full,
                &typed_val,
                true,
                None,
            )
        };
        if let Err(e) = r {
            detach_object(interp, &full, &new_ns, false);
            return Err(e);
        }
    }
    Ok(Value::from_str(&full))
}

#[inline]
pub(crate) extern "Rust" fn cmd_namespace_entry(
    interp: &mut Interp,
    args: &[Value],
) -> Result<Value> {
    if args.len() >= 3 {
        let word = args[1].as_str();
        let is_delete = word == "delete"
            || ("delete".starts_with(word)
                && {
                    const NS_WORDS: &str = "children code current delete eval exists export forget import inscope origin parent path qualifiers similar tail upvar variable which";
                    !NS_WORDS
                        .split_whitespace()
                        .any(|w| w != "delete" && w.starts_with(word))
                });
        if is_delete {
            let mut victims: Vec<u32> = Vec::new();
            for arg in &args[2..] {
                let qualified = qualify(
                    &interp.syms.borrow().get(interp.current_namespace),
                    arg.as_str(),
                ); /* perf-lint:expect(PERF012, reason = "once-per-operation prefix construction") */
                let cmd_prefix = format!("{qualified}::");
                for &id in &oo!(interp).creation_order {
                    if victims.contains(&id) {
                        continue;
                    }
                    let k = oo!(interp).name_of(id).to_string();
                    let ns = object_ns_of(interp, &k);
                    let hit = ns == qualified.as_str()
                        || ns.starts_with(&cmd_prefix)
                        || k.as_str() == qualified.as_str()
                        || k.starts_with(&cmd_prefix);
                    if hit {
                        victims.push(id);
                    }
                }
            }
            for vid in victims {
                with_oo_name(interp, vid, |interp, v| {
                    let vns_id = object_ns_id_of(interp, v);
                    with_oo_name(interp, vns_id, |interp, vns| {
                        interp.ensure_ns_materialized(vns);
                    });
                    destroy_object_implicit(interp, v, true)
                })?;
            }
        }
    }
    cmd_namespace(interp, args)
}
