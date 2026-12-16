//! TclOO object/class lifecycle: `create`, `new`, real class delegate
//! creation, constructor/destructor chains, `destroy`, `rename`, `oo::copy`,
//! and the `namespace delete` hook.

use super::*;
use crate::interp::error_code as ec;
use crate::interp::InvalidationReason;

// ── create / new / destroy builtins ────────────────────────────────────

pub(super) fn next_ns(interp: &mut Interp) -> u32 {
    let id = interp.oo.alloc_obj_id();
    let mut buf = [0u8; 40];
    let prefix = b"::oo::Obj";
    buf[..9].copy_from_slice(prefix);
    let mut digits = [0u8; 20];
    let mut n = id;
    let mut dlen = 0;
    loop {
        digits[dlen] = b'0' + (n % 10) as u8;
        dlen += 1;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    for i in 0..dlen {
        buf[9 + i] = digits[dlen - 1 - i];
    }
    let s = core::str::from_utf8(&buf[..9 + dlen]).unwrap();
    interp.oo.intern_name(s)
}

/// Remove everything a create/new (or destroy) attached for `key`.
/// Two phases, because tclsh erases an object in this order: the command
/// and identity go first (`ObjectNamespaceDeleted` early-delete proc),
/// then the namespace's remaining commands (child objects), then the
/// namespace's variable storage.  Child destructors must observe the
/// owner as already gone (Bug 7842f33a5c, oo-35.7).
pub(super) fn detach_object(interp: &mut Interp, key: &str, ns: &str, keep_ns: bool) {
    purge_ns_storage(interp, ns, keep_ns);
    detach_identity(interp, key, ns);
}

/// Phase 1: command entries, OO identity and `my`/`myclass` sweep.
pub(super) fn detach_identity(interp: &mut Interp, key: &str, ns: &str) {
    let was_class = interp.oo.is_class(key);
    interp.invalidate(InvalidationReason::Tier1LeafRenamed { key: key });
    interp.invalidate(InvalidationReason::TableMutated);
    // Release the destroyed object/class's chains and method bodies now,
    // not at the next dispatch: the single-slot dispatcher caches and the
    // chain memos otherwise pin MethodDefs (body Rc<str>, proc_memo,
    // head_cache Values) of a dead object.  Destroying a class also
    // invalidates chains of its subclasses/instances, so clear both maps.
    let kid = interp.oo.lookup_name(key);
    interp.oo.caches.on_detach(kid, was_class);
    // X5 facet 迁移：命令条目在 objects facet，qualified 单键。
    interp.cmd.object_remove(key);
    interp.note_delete_command(key);
    if let Some(nid) = interp.oo.lookup_name(ns) {
        interp.oo.ns_to_owner.remove(&nid);
        interp.oo.my_detached.remove(&nid);
        interp.oo.myclass_detached.remove(&nid);
    }
    // Sweep any materialised/renamed `my` commands owned by `key`
    // (oo-1.20).  In the common case where `my` was never renamed,
    // `my_commands` is empty and this does zero work.
    if !interp.oo.my_commands.is_empty() {
        let owned: Vec<String> = interp
            .oo
            .my_commands
            .iter()
            .filter(|(_, owner)| owner.as_str() == key)
            .map(|(k, _)| k.clone())
            .collect();
        for k in owned {
            interp.oo.my_commands.remove(&k);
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
    if !interp.oo.myclass_commands.is_empty() {
        let owned: Vec<String> = interp
            .oo
            .myclass_commands
            .iter()
            .filter(|(_, owner)| owner.as_str() == key)
            .map(|(k, _)| k.clone())
            .collect();
        for k in owned {
            interp.oo.myclass_commands.remove(&k);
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
    if interp.oo.has_renamed_my {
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
                    && !interp.oo.my_commands.contains_key(*k)
                    && !interp.oo.myclass_commands.contains_key(*k)
            })
            .map(|(k, _)| k.clone())
            .collect();
        for k in orphans {
            interp.cmd.builtin_remove(&k);
            interp.note_delete_command(&k);
        }
    }
    // 方法体内对象被销毁：在席方法帧的链条目引用随对象释放失效，
    // `next` 按“已无下一实现”报告（oo-7.10）。
    if let Some(key_id) = interp.oo.lookup_name(key) {
        for a in interp.oo.active.iter_mut() {
            if a.obj == key_id {
                a.chain_invalid = true;
            }
        }
    }
    interp.oo.obj_remove(key);
    interp.oo.torn_down.remove(key);
    bump_mutation_stamp(interp);
    if let Some(kid) = interp.oo.lookup_name(key) {
        interp.oo.creation_order.retain(|&k| k != kid);
    }
}

/// Phase 2: namespace-scoped variable storage and (unless `keep_ns`) the
/// namespace table entry itself.
pub(super) fn purge_ns_storage(interp: &mut Interp, ns: &str, keep_ns: bool) {
    // Namespace-scoped storage.  A running method's `variable` links into
    // this namespace keep their value as a seeded local copy (tclsh: the
    // linked Var is refcounted — the destroy purge must not strand the
    // frame's reads).
    let var_prefix = format!("{}::", ns.trim_start_matches(':'));
    interp.materialize_frame_links(&var_prefix);
    if !keep_ns {
        // ::oo children-table delete event（audit oo4 x2）：真实子表的
        // 删除是原位摘链 + 计数回落——死键存活期间的计数曾推过 rebuild
        // 里程碑，事件史重放靠这条记录还原里程碑轨迹。命名空间表先于
        // 变量清扫离表：tclsh 的 unset trace 此刻 `namespace exists`
        // 已为 0，而对象实体尚未释放（oo-11.8）。
        // 对象命名空间的虚拟存在面（ns_to_owner）随表一并失效：
        // 变量 unset trace 里 `namespace exists` 应为 0（oo-11.8）。
        if let Some(nid) = interp.oo.lookup_name(ns) {
            interp.oo.ns_to_owner.remove(&nid);
            interp.oo.my_detached.remove(&nid);
            interp.oo.myclass_detached.remove(&nid);
        }
        interp.oo.record_ns_delete(ns);
        interp.ns.namespaces.remove(ns);
        crate::interp::util::with_joined_str(ns, ":: oo ", |k| {
            interp.ns.namespaces.remove(k);
        });
    }
    // D1 步骤 1：purge 经 global_purge_prefix（arena 枚举 + 逐键双删，
    // 数组位/元素计数随键清理；arrays_env_only 随 unmark 重算——与旧
    // 逐键重算同终值）。最后跑：unset trace 这时仍可重入 OO 面。
    interp.global_purge_prefix(&var_prefix);
}

/// Register a freshly created object/class in every table.  A global-scope
/// object also gets its bare key (`::foo` is callable as `foo` from the
/// global namespace — tclsh command lookup reaches `::name` unqualified).
///
/// Per-instance `::oo::ObjN` namespaces are lazy (materialised on first
/// namespace mutation / eval / variable / delete), and `my` + `::oo::Helpers`
/// (`self`/`next`/`nextto`/`classvariable`) resolve virtually without
/// eager per-instance command-table entries.
pub(super) fn attach_object(interp: &mut Interp, key: &str, ns: &str, bump_cmd_gen: bool) {
    interp.invalidate(InvalidationReason::Tier1LeafRenamed { key: key });
    if bump_cmd_gen {
        interp.invalidate(InvalidationReason::TableMutated);
    }
    // X5 facet 迁移：对象命令注册面 = objects 子表，**仅 qualified
    // 键单键**（tclsh 律：`::C` 一条命令条目；裸名 `C` 经全局回退
    // 双形探测命中——原 bare 键双插是 rename 残影的病根，oracle
    // `rename C D` 后 `namespace which C` 为空）。
    if interp
        .cmd
        .object_insert(key.to_string(), cmd_oo_object)
        .is_none()
    {
        interp.note_new_command(key);
    }
    if key != ns {
        let nid = interp.oo.intern_name(ns);
        let kid = interp.oo.intern_name(key);
        interp.oo.ns_to_owner.insert(nid, kid);
    }
    // `::oo::ObjN` namespaces are lazily materialised on demand; custom
    // target namespaces (e.g. `oo::copy src dst ::custom::ns`) still
    // ensure their ancestor chain eagerly.
    if !ns.starts_with("::oo::Obj") {
        interp.ensure_ns_path(ns);
    }
    let kid = interp.oo.intern_name(key.as_ref());
    interp.oo.creation_order.push(kid);
    interp.oo.record_ns_insert(ns);
}

/// Create the namespace path of a qualified object command's parent
/// (`::one::two::three` → ensures ::one and ::one::two; tclsh auto-creates
/// them for oo::object create / oo::copy).
pub(super) fn ensure_parent_namespaces(interp: &mut Interp, full: &str) {
    if let Some((parent, _)) = full.rsplit_once("::") {
        if !parent.is_empty() {
            interp.ensure_ns_path(parent);
        }
    }
}

/// 为用户类 `class_key`（命名空间 `class_ns`）创建 Tcl 9.1 真实的
/// `<class_ns>:: oo ::delegate` 类实体，并记入 `ClassPart.delegate`。
/// delegate 自身 `delegate = None`，不递归创建子 delegate。**不装
/// mixin**——oracle 的 InstallDelegateAsMixin 在类构造脚本之后
/// （MixinClassDelegates，PostClassConstructor 时点）经
/// [`mixin_class_delegates`] 落位。返回 `(delegate_key, delegate_ns)`。
pub(super) fn create_class_delegate(
    interp: &mut Interp,
    class_key: &str,
    class_ns: &str,
) -> (u32, u32) {
    let del_key_owned = format!("{}:: oo ::delegate", class_ns);
    let del_key_id = interp.oo.intern_name(&del_key_owned);
    let del_ns_id = next_ns(interp);
    let del_epoch = interp.oo.cur_obj_id();
    let oo_class_id = interp.oo.intern_name("::oo::class");
    interp.oo.objects.insert(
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
        attach_object(interp, &del_key_owned, del_ns, false);
    });
    if let Some(o) = interp.oo.obj_get_mut(class_key) {
        if let Some(cp) = o.as_class_mut() {
            cp.delegate = Some(del_key_id);
        }
    }
    (del_key_id, del_ns_id)
}

/// InstallDelegateAsMixin（tclOOBasic.c）：委托类实体尾插类对象的
/// mixin 名单（在席即幂等跳过——oracle 的 mixin 序扫描同律）。
pub(super) fn install_delegate_mixin(interp: &mut Interp, class_key: &str) {
    let del_key = interp
        .oo
        .class_of(class_key)
        .and_then(|c| c.delegate)
        .map(|id| interp.oo.name_of(id).to_string());
    if let Some(del_key) = del_key {
        if let Some(o) = interp.oo.obj_get_mut(class_key) {
            let mixins = &mut o.extra_mut().mixins;
            if !mixins.iter().any(|m| m == &del_key) {
                mixins.push(del_key);
            }
        }
    }
}

/// MixinClassDelegates（tclOOBasic.c，PostClassConstructor 时点）：
/// 类构造出口的委托补丁——SetDelegateSuperclasses（委托超类 =
/// **现有 ∪** 当前类超类的委托实体，去重；超类无委托 = 跳过，oracle
/// GetClassDelegate 查无即 continue）+ InstallDelegateAsMixin。
/// 创建脚本/构造器 next 定义之后成败皆跑（oracle SaveInterpState/
/// RestoreInterpState 形）；事后 `oo::define {superclass …}` **不**重入
/// 本补丁（oracle 钉形：重定义后委托超类保留旧委托）。
pub(super) fn mixin_class_delegates(interp: &mut Interp, class_key: &str) {
    let Some(del_id) = interp.oo.class_of(class_key).and_then(|c| c.delegate) else {
        return;
    };
    let supers_snapshot: Vec<String> = interp
        .oo
        .class_of(class_key)
        .map(|c| c.superclasses.clone())
        .unwrap_or_default();
    let super_delegates: Vec<String> = supers_snapshot
        .iter()
        .filter_map(|s| interp.oo.class_of(s).and_then(|sc| sc.delegate))
        .map(|id| interp.oo.name_of(id).to_string())
        .collect();
    if let Some(del_cls) = interp
        .oo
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

/// oo::class 内建构造器（tclOOBasic.c TclOO_Class_Constructor；D4
/// oo-1.18.4/5）：ctor_chain 在 linearize 的 ::oo::class 链位插入的
/// 条目；语境对象 = 元类实例（`B create C` 的 C——linearize(B) 含
/// ::oo::class，C 自身即类），`next` 穿透或链尾自跑。
///
/// 1. 元数：>1 脚本参 = wrong-args（`next` 穿透形 usage 词 = `next`；
///    create/new 链首形 = level0 头词 `M create X` / `M new`——oracle
///    钉形，Tcl_WrongNumArgs 的 objv 重建）。
/// 2. 委托实体 `<objns>:: oo ::delegate`：缺则建（Tcl_NewObjectInstance
///    时点）；已在 = oracle 二发重建同名失败被吞（静默幂等——观测面
///    逐字节同，oo_del1 d5-next-empty-twice 钉形）。
/// 3. 脚本在席：`oo::define <C> <script>` 语义（oracle invoke =
///    [oo::define, <C>, script] 的 TCL_EVAL_NOERR 求——定义出口帧在
///    run_define_script 内落、外层 oo::define 词级无帧；词锚 = 合成
///    3 词命令的 (2, 3)）。
/// 4. MixinClassDelegates（PostClassConstructor：成败皆跑）。
pub(super) fn oo_class_builtin_ctor(
    interp: &mut Interp,
    key: &str,
    call_args: &[Value],
    typed: &str,
) -> Result<Value> {
    // 帧旗标消费（call.rs 的 proc 帧入口同律——内建条目无 proc 帧，
    // 不取即泄漏进下一个无关帧）。
    let via_next = std::mem::take(&mut interp.frame_next_call);
    let level0 = interp.frame_level0_args.take();
    if call_args.len() > 1 {
        let head = if via_next {
            // 2d（tclOOBasic.c:254 Tcl_WrongNumArgs(interp, skip, objv, ...)）：
            // `next` 穿透 typed = "next"；`nextto` 穿透 typed = "nextto <class>"
            // （已逐词 tcl_quote）。
            typed.to_string()
        } else {
            // level0 头词数：new 形 = [类词, new]（无实例词）；create 形
            // = [类词, create, 实例词]。
            let take = match level0.as_ref().and_then(|l0| l0.get(1)).map(|v| v.as_str()) {
                Some("new") => 2,
                _ => 3,
            };
            match level0.as_ref() {
                Some(l0) if !l0.is_empty() => l0
                    .iter()
                    .take(take.min(l0.len()))
                    .map(|v| crate::value::tcl_quote(v.as_str()))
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
    let del_key = format!("{}:: oo ::delegate", ns_str);
    if !interp.oo.obj_contains(&del_key) {
        create_class_delegate(interp, key, &ns_str);
        bump_mutation_stamp(interp);
    }
    let r = match call_args.first() {
        Some(script) => {
            // 定义语境的调用方 ns（cmd_oo_define 同律——superclass 槽的
            // GetClassInOuterContext 按此解析）。
            let caller_id = interp
                .oo
                .intern_name(interp.syms.borrow().get(interp.current_namespace));
            let prev_caller = core::mem::replace(&mut interp.oo.define_caller_ns, Some(caller_id));
            // 2b（tclOOBasic.c:287-308）：合成 `{::oo::define <key> <script>}`
            // 驱动 info level 0 与 -errorstack CALL 条目。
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
            interp.oo.define_caller_ns = prev_caller;
            r
        }
        None => Ok(Value::empty()),
    };
    mixin_class_delegates(interp, key);
    r
}

fn begin_construct(interp: &mut Interp, key: &str) {
    interp.oo.constructing.insert(key.to_string());
}

fn abandon_construct(interp: &mut Interp, key: &str) {
    interp.oo.constructing.remove(key);
    interp.oo.stillborn.remove(key);
}

/// tclOO.c `AfterConstructor`: a constructor that deleted its own object
/// must surface `TCL OO STILLBORN` even when it returned normally.
fn finish_construct(interp: &mut Interp, key: &str) -> Result<()> {
    interp.oo.constructing.remove(key);
    if interp.oo.stillborn.remove(key) {
        crate::interp::commands::list::set_error_code(interp, ec::TCL_OO_STILLBORN);
        return Err(Error::Msg("object deleted in constructor".to_string()));
    }
    Ok(())
}

pub(super) fn oo_create(
    interp: &mut Interp,
    class_key: &str,
    rest: &[Value],
    typed: &str,
) -> Result<Value> {
    oo_create_inner(interp, class_key, rest, typed, None)
}

/// `createWithNamespace name namespaceName ?arg ...?`（TclOO_Class_CreateNs）：
/// 与 `create` 同一创建/构造机制，仅底层命名空间由调用方指定且必须
/// 不存在（oo-11.7）。定义脚本词锚按原始命令补一个词位。
pub(super) fn oo_create_with_ns(
    interp: &mut Interp,
    class_key: &str,
    rest: &[Value],
    typed: &str,
) -> Result<Value> {
    if rest.len() < 2 {
        return Err(Error::wrong_args_with_usage(
            typed,
            3,
            2 + rest.len(),
            "objectName namespaceName ?arg ...?",
        ));
    }
    let ns = qualify(
        &interp.syms.borrow().get(interp.current_namespace),
        rest[1].as_str(),
    );
    if interp.ns_exists(&ns) {
        return Err(Error::Msg(format!(
            "can't create namespace \"{}\": already exists",
            ns
        )));
    }
    let mut inner_rest: Vec<Value> = Vec::with_capacity(rest.len() - 1);
    inner_rest.push(rest[0].clone());
    inner_rest.extend_from_slice(&rest[2..]);
    let ns_owned = ns;
    oo_create_inner(interp, class_key, &inner_rest, typed, Some(&ns_owned))
}

fn oo_create_inner(
    interp: &mut Interp,
    class_key: &str,
    rest: &[Value],
    typed: &str,
    ns_override: Option<&str>,
) -> Result<Value> {
    let class_str: &str = class_key;
    // D-41④：元类判定 = 类链含 ::oo::class（用户元类 K{superclass
    // oo::class} 的 create 定义脚本照常求值；::oo::class 自身线性化
    // 含自身，天然为真）。
    let is_meta =
        class_str == "::oo::class" || class_hierarchy_contains(interp, class_str, "::oo::class");
    if let Some(c) = interp.oo.class_of(class_str) {
        if c.abstract_class {
            crate::interp::commands::list::set_error_code(interp, &ec::lookup_method("create"));
            return Err(Error::Msg(
                "unknown method \"create\": must be destroy".to_string(),
            ));
        }
        if c.singleton_class {
            crate::interp::commands::list::set_error_code(interp, &ec::lookup_method("create"));
            return Err(Error::Msg(
                "unknown method \"create\": must be destroy or new".to_string(),
            ));
        }
    }
    if rest.is_empty() {
        // tclsh names the create form identically for ordinary and meta
        // classes (`objectName ?arg ...?`), never `?definitionScript?`.
        return Err(Error::wrong_args_with_usage(
            typed,
            2,
            2,
            crate::interp::usage::U_CREATE_OBJECTNAME_ARG,
        ));
    }
    let name_typed = rest[0].as_str().to_string();
    // tclOOBasic.c TclOO_Class_Create（oo-1.4）：空对象名在创建前拒绝
    // （len == 0 → "object name must not be empty"，TCL OO EMPTY_NAME）。
    if name_typed.is_empty() {
        crate::interp::commands::list::set_error_code(interp, ec::TCL_OO_EMPTY_NAME);
        return Err(Error::Msg("object name must not be empty".to_string()));
    }
    let canonical = qualify(
        &interp.syms.borrow().get(interp.current_namespace),
        &name_typed,
    );
    ensure_parent_namespaces(interp, &canonical);
    if command_exists_any(interp, &canonical) {
        // tclsh raises this one with its own code (TclOOCreateObject).
        crate::interp::commands::list::set_error_code(interp, ec::TCL_OO_OVERWRITE_OBJECT);
        return Err(Error::Msg(format!(
            "can't create object \"{}\": command already exists with that name",
            name_typed
        )));
    }
    let ns_id = match ns_override {
        Some(ns) => {
            let _ = interp.oo.alloc_obj_id();
            interp.oo.intern_name(ns)
        }
        None => next_ns(interp),
    };
    let epoch = interp.oo.cur_obj_id();
    let class_id = interp.oo.intern_name(class_str);
    let mut created_delegate: Option<(u32, u32)> = None;
    if is_meta {
        let configurable = class_str == "::oo::configurable";
        let mut methods = Vec::new();
        if configurable {
            methods.push(("configure".to_string(), builtin_method(interp, "configure")));
        }
        interp.oo.obj_insert(
            canonical.as_str(),
            OoObject::new_class(
                ns_id,
                epoch,
                class_id,
                ClassPart {
                    superclasses: vec!["::oo::object".to_string()],
                    abstract_class: class_str == "::oo::abstract",
                    singleton_class: class_str == "::oo::singleton",
                    configurable,
                    methods,
                    ..Default::default()
                },
            ),
        );
        with_oo_name(interp, ns_id, |interp, ns| {
            attach_object(interp, &canonical, ns, true);
        });
    } else {
        interp
            .oo
            .obj_insert(canonical.as_str(), OoObject::new(ns_id, epoch, class_id));
        with_oo_name(interp, ns_id, |interp, ns| {
            attach_object(interp, &canonical, ns, true);
        });
    }
    bump_mutation_stamp(interp);

    // D4 路由（oo-1.18.4/5 委托对象子系统）：元类实例的创建链上**有用户
    // 构造器**（元类自身构造器 / 根 ::oo::object 构造器等）= 构造器形
    // ——create 的脚本实参只是构造器实参，定义脚本只经 oo::class 内建
    // 构造器落地（`next` 转发或链尾自跑；用户构造器不 next = 脚本被吞、
    // 委托实体不创建——oracle M-CTOR 面）。**无用户构造器** = 直行路径
    // （词锚，D3 钉面）：create 尾词即定义脚本，委托实体先建（oracle
    // Tcl_NewObjectInstance 时点）、mixin/supers 补丁在脚本出口
    // （PostClassConstructor 时点）。
    let meta_ctor_chain = if is_meta {
        ctor_chain(interp, class_str)
    } else {
        None
    };
    let has_user_ctor = meta_ctor_chain.as_ref().is_some_and(|ch| {
        ch.iter()
            .any(|e| !matches!(&e.def.kind, MethodKind::Builtin(k) if *k == "class_ctor"))
    });

    // Definition script (metaclass create only).
    if is_meta && !has_user_ctor {
        if rest.len() > 2 {
            // oracle TclOO_Class_Constructor：元数裁决先于委托实体创建。
            let e = Error::wrong_args_with_usage(
                typed,
                2,
                2 + rest.len(),
                format!("create {} ?definitionScript?", name_typed),
            );
            with_oo_name(interp, ns_id, |interp, ns| {
                detach_object(interp, &canonical, ns, false);
            });
            return Err(e);
        }
        // 委托实体（oracle TclOO_Class_Constructor：先建，后评脚本）。
        with_oo_name(interp, ns_id, |interp, ns| {
            created_delegate = Some(create_class_delegate(interp, &canonical, ns));
        });
        bump_mutation_stamp(interp);
        if rest.len() > 1 {
            // 定义脚本词锚（oo-22 机制；TIP 280 词位律）：create 形的全命令
            // = [classCmd, create, name, script]——脚本词位 = rest.len()+1，
            // 词总数 = rest.len()+2（此前沿用 oo::define 形的 2/rest.len()+1，
            // 与 4 词命令的字面量词序错位 → 锚落空 → type proc line 1）。
            // GetClassInOuterContext 语境：定义脚本里的类别名按**调用
            // 方** ns 解析（oo-2.8 `oo::class create t {superclass s}`
            // 于 `namespace eval k` 内）。
            let caller_id = interp
                .oo
                .intern_name(interp.syms.borrow().get(interp.current_namespace));
            let prev_caller = core::mem::replace(&mut interp.oo.define_caller_ns, Some(caller_id));
            let shift = usize::from(ns_override.is_some());
            // 2b（tclOOBasic.c:287-308）：oo::class create 同样经合成
            // `{::oo::define <canonical> <script>}` 记 info level 0 与
            // -errorstack CALL 条目。
            let synth_call = Value::from_list(&[
                Value::from_str("::oo::define"),
                Value::from_str(&canonical),
                rest[1].clone(),
            ])
            .as_str()
            .to_string();
            let r = run_define_script(
                interp,
                DefineTarget::Class(canonical.clone()),
                &rest[1],
                "class",
                rest.len() + 1 + shift,
                rest.len() + 2 + shift,
                Some(synth_call),
            );
            interp.oo.define_caller_ns = prev_caller;
            if let Err(e) = r {
                if let Some((dk_id, dns_id)) = created_delegate {
                    with_oo_name(interp, dk_id, |interp, dk| {
                        with_oo_name(interp, dns_id, |interp, dns| {
                            detach_object(interp, dk, dns, false);
                        });
                    });
                }
                with_oo_name(interp, ns_id, |interp, ns| {
                    detach_object(interp, &canonical, ns, false);
                });
                return Err(e);
            }
        }
        // PostClassConstructor 时点：无脚本形（objc == skip 臂）或脚本
        // 成功出口——委托 mixin/supers 补丁（失败路径实体随创建失败
        // 级联销毁，rtcl 以 detach 同面，补丁免落）。
        mixin_class_delegates(interp, &canonical);
    }

    // Constructor.  D-40②③：沿链找最具体的构造器（子类无 ctor 时继承
    // 链上的——create 参数不再静默丢弃），其 variable 链接到**定义该
    // 构造器的类**（memoised_proc_def 的 owner 路径），`next` 与普通
    // 方法同机制。D4：元类形 = 构造器链含 oo::class 内建尾（用户构造器
    // 在席才成链——直行路径已覆盖无构造器形的全部语义）。
    if let Some(chain) = if is_meta {
        meta_ctor_chain.filter(|_| has_user_ctor)
    } else {
        ctor_chain(interp, class_str)
    } {
        let key_id = interp.oo.intern_name(&canonical);
        let method_id = interp.oo.intern_name("constructor");
        let typed_val = Value::from_str(&name_typed);
        let call_args: Vec<Value> = rest[1..].to_vec();
        // tclsh 构造器帧的 level0 = **类命令调用词**（实测
        // `CC create xyz 5`），CALL 条目同源。
        {
            let mut l0 = vec![Value::from_str(typed), Value::from_str("create")];
            l0.extend(rest.iter().cloned());
            interp.frame_level0_args = Some(l0);
        }
        begin_construct(interp, &canonical);
        let r = exec_chain_entry(
            interp,
            key_id,
            method_id,
            0,
            &chain,
            &call_args,
            &name_typed,
            &typed_val,
            false,
            false,
            None,
            2,
            false,
        );
        if let Err(e) = r {
            abandon_construct(interp, &canonical);
            // 构造失败 = tclsh 对半成品对象的正常销毁（析构器链
            // 照跑——oo-2.9；元类委托随类级联）。析构器错误走
            // 后台面，创建结局仍为构造器错误。
            destroy_object_implicit(interp, &canonical, false)?;
            // 残差①：create 的链首构造器 arity 错误以 create 调用词
            // 渲染（tclsh：`should be "B create bb y z"`——类词 +
            // create + 实例词 + 谱，逐词 list 引号；内部
            // `"bb constructor y z"` 形不出 create）。同 new 的重写
            // 纪律：仅 wrong-args 形。旧消息头词 = 实例调用词（
            // call_proc 的 proc_name = name_typed）。
            if let Some(msg) = ctor_arity_rewrite(
                interp,
                e.to_string(),
                &chain,
                &name_typed,
                typed,
                &["create", name_typed.as_str()],
            ) {
                return Err(Error::WrongArgsMsg(msg));
            }
            return Err(e);
        }
        finish_construct(interp, &canonical)?;
    }
    Ok(Value::from_str(&canonical))
}

pub(super) fn oo_new(
    interp: &mut Interp,
    class_key: &str,
    rest: &[Value],
    typed: &str,
) -> Result<Value> {
    let class_str: &str = class_key;
    // D-41③：oo::class 自身只有 create/destroy——`oo::class new` 会
    // 造出非类对象（info object isa class = 0 的坏实例），tclsh 拒绝。
    if class_str == "::oo::class" {
        return Err(Error::Msg(
            "unknown method \"new\": must be create or destroy".to_string(),
        ));
    }
    // 9.1 abstract/singleton class semantics.
    let (is_abstract, is_singleton, existing) = match interp.oo.class_of(class_str) {
        Some(c) => (
            c.abstract_class,
            c.singleton_class,
            c.singleton_instance.clone(),
        ),
        None => (false, false, None),
    };
    if is_abstract {
        return Err(Error::Msg(
            "unknown method \"new\": must be destroy".to_string(),
        ));
    }
    if let Some(inst) = existing {
        // tclOOBasic.c:1993: 仅活实例复用（rename "" 销毁后下次 new 重建）。
        if interp.oo.obj_contains(&inst) {
            return Ok(Value::from_str(&inst));
        }
    }
    // D4：元类实例（类链含 ::oo::class——singleton 的 new 被
    // SingletonInstance 机制接管，不在此列）按类实体建模 + 构造器链
    // （含 oo::class 内建尾：无用户构造器 = 链尾自跑 → 委托实体 +
    // mixin 补丁；有 = `next` 穿透或脚本被吞，oracle new-arity 面）。
    let is_meta_new = !is_singleton && class_hierarchy_contains(interp, class_str, "::oo::class");
    let ns_id = next_ns(interp);
    let epoch = interp.oo.cur_obj_id();
    let class_id = interp.oo.intern_name(class_str);
    with_oo_name(interp, ns_id, |interp, ns| {
        let tail = &ns[6..]; // "ObjN"
        let need_cmd_gen_bump =
            interp.cmd.entries.contains_key(ns) || interp.cmd.entries.contains_key(tail);
        if is_meta_new {
            interp.oo.objects.insert(
                ns_id,
                OoObject::new_class(
                    ns_id,
                    epoch,
                    class_id,
                    ClassPart {
                        superclasses: vec!["::oo::object".to_string()],
                        ..Default::default()
                    },
                ),
            );
        } else {
            interp
                .oo
                .objects
                .insert(ns_id, OoObject::new(ns_id, epoch, class_id));
        }
        // Invalidate cached `::oo` namespace keys only if anything was cached under it.
        if let Some(oo_ns_id) = interp.oo.lookup_name("::oo") {
            interp.oo.caches.evict_oo_ns_keys(oo_ns_id);
        }
        attach_object(interp, ns, ns, need_cmd_gen_bump);

        // D-40②③：与 oo_create 同——链上最具体构造器 + owner 变量链接。
        if let Some(chain) = ctor_chain(interp, class_str) {
            let method_id = interp.oo.intern_name("constructor");
            let typed_val = Value::from_str(ns);
            let call_args: Vec<Value> = rest.to_vec();
            // tclsh 构造器帧的 level0 = 类命令调用词（`FF new 5`）。
            {
                let mut l0 = vec![Value::from_str(typed), Value::from_str("new")];
                l0.extend(rest.iter().cloned());
                interp.frame_level0_args = Some(l0);
            }
            begin_construct(interp, ns);
            let r = exec_chain_entry(
                interp, ns_id, method_id, 0, &chain, &call_args, ns, &typed_val, false, false,
                None, 2, false,
            );
            if let Err(e) = r {
                abandon_construct(interp, ns);
                destroy_object_implicit(interp, ns, false)?;
                if let Some(msg) =
                    ctor_arity_rewrite(interp, e.to_string(), &chain, ns, typed, &["new"])
                {
                    return Err(Error::WrongArgsMsg(msg));
                }
                return Err(e);
            }
            finish_construct(interp, ns)?;
        }
        if is_singleton {
            if let Some(c) = interp.oo.class_of_mut(class_str) {
                c.singleton_instance = Some(ns.to_string());
            }
            // 2a（tclOOBasic.c:2007-2034 MarkAsSingleton）：构造成功后把
            // `::oo::SingletonInstance` 前置入实例的 mixins 列表（保留构造器
            // 内设置的自定义 mixins 顺序），单源接入 destroy / <cloned> 守卫。
            if let Some(o) = interp.oo.objects.get_mut(&ns_id) {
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

/// `new`/`create` 的构造器 arity 错误重写（错误面三修③ + 残差①）：
/// 识别"链首构造器的 wrong-args"——errorCode = `TCL WRONGARGS` 且消息
/// 恰为该构造器帧的 arity 谱 `<调用头词> constructor <spec>`（call.rs
/// `proc_arity_error` 对合成方法帧的渲染；头词 new = 对象 ns，create =
/// 实例调用词）——重写为调用词形 `wrong # args: should be "<typed>
/// <mid...> <spec>"`（mid = ["new"] 或 ["create", 实例词]；逐词 list
/// 引号——oracle：`BB create {bb cc} y z`）。spec 逐参保序渲染：默认
/// 参 `?p?`、尾收集参 `?arg ...?`、必选参裸名；全空构造器谱为空（消
/// 息无尾空格，oracle：`should be "EC new"` / `should be "EC3 create
/// ee"`）。其他错误（`next` 调起的上游构造器 arity——消息以 `next`
/// 起头不匹配；构造器体内真实错误——EC 非 WRONGARGS 或谱不匹配）返
/// 回 None 原样传播。`chain` 非空（ctor_chain 只在有链时进 Err 臂）。
pub(super) fn ctor_arity_rewrite(
    interp: &Interp,
    msg: String,
    chain: &[ChainEntry],
    old_head: &str,
    typed: &str,
    mid: &[&str],
) -> Option<String> {
    if interp.global_get("errorCode").map(|v| v.as_str()) != Some("TCL WRONGARGS") {
        return None;
    }
    let head = chain.first()?;
    let has_args = head.def.params.last().map(|(p, _)| p.as_str()) == Some("args");
    // 链首构造器帧的旧 arity 消息：合成方法 proc 的 params[0] 是方法词
    // "constructor"（method_proc_def），def.params 是其后的形参谱——
    // 渲染同 `proc_arity_error`（名字词 list 引号，逐参 ?p?/?arg ...?）。
    let mut old = format!(
        "wrong # args: should be \"{} constructor",
        crate::value::tcl_quote(old_head)
    );
    let mut spec: Vec<String> = Vec::new();
    for (i, (p, d)) in head.def.params.iter().enumerate() {
        let word = if has_args && i == head.def.params.len() - 1 {
            "?arg ...?".to_string()
        } else if d.is_some() {
            // perf-lint:expect(PERF012, reason = "once-per-object rename/migrate op")
            format!("?{p}?")
        } else {
            p.clone()
        };
        old.push(' ');
        old.push_str(&word);
        spec.push(word);
    }
    old.push('"');
    // 帧头词在别名的 ensemble 语境下可能是外层调用词（"k s
    // constructor j"），而非本函数按 old_head 拼出的形——只认尾部
    // ` constructor <spec>` 谱面（errorCode 已限定 WRONGARGS）。
    const PFX: &str = "wrong # args: should be \"";
    let old_inner = &old[PFX.len()..old.len() - 1];
    let suffix = old_inner
        .strip_prefix(crate::value::tcl_quote(old_head).as_str())
        .unwrap_or("");
    let msg_inner = msg.strip_prefix(PFX).and_then(|m| m.strip_suffix('"'));
    match msg_inner {
        Some(inner) if suffix.starts_with(" constructor") && inner.ends_with(suffix) => {}
        _ => return None,
    }
    // 新消息 = 调用词列表（类词 + mid 词 + 谱）逐词 list 引号后空格连接
    // （tclsh 的 objv 词表重建——`BB create {bb cc} y z` 形）。
    let mut parts: Vec<String> = vec![crate::value::tcl_quote(typed)];
    parts.extend(mid.iter().map(|w| crate::value::tcl_quote(w)));
    parts.extend(spec);
    Some(format!("wrong # args: should be \"{}\"", parts.join(" ")))
}

/// Constructor chain: classes in linearisation order that define one.
/// Memoised per class under `OoCaches::chains` (`ChainKind::Ctor`, single
/// `mutation_ctr` generation) — the common no-constructor shape skips both
/// the linearize and the table walk on every `new` with zero allocations.
pub(super) fn ctor_chain(interp: &mut Interp, class_key: &str) -> Option<Rc<[ChainEntry]>> {
    if let Some(cid) = interp.oo.lookup_name(class_key) {
        let ck = ChainCacheKey {
            target: cid,
            method: 0,
            kind: ChainKind::Ctor,
            ctx: 0,
        };
        if let Some(chain) = interp.oo.caches.get_chain(ck, interp.oo.mutation_ctr) {
            return if chain.is_empty() { None } else { Some(chain) };
        }
    }
    let mut out = Vec::new();
    for c in linearize(interp, class_key) {
        let mut has_own_ctor = false;
        if let Some(cls) = interp.oo.class_of(&c) {
            if let Some(def) = &cls.constructor {
                has_own_ctor = true;
                out.push(ChainEntry {
                    vars: Some(Rc::clone(&cls.variables)),
                    owner: Owner::Class(interp.oo.lookup_name(&c).expect("class interned")),
                    def: def.clone(),
                    // tclOOMethod.c 的 procName：构造器实现名 =
                    // "<constructor>"（mPtr->namePtr；`self method`/`self
                    // next`/`self call` 描述符逐条目报告此名——oo-call-3.3
                    // 钉形）。
                    name: "<constructor>".to_string(),
                    internal: false,
                    private_vars: None,
                    is_filter: false,
                    filter_declarer: None,
                });
            }
        }
        // D4（oo-1.18.4/5）：oo::class 内建构造器（tclOOBasic.c
        // classConstructor / TclOO_Class_Constructor）——元类实例的类
        // （linearize 含 ::oo::class）在其链位获得内建条目（owner =
        // ::oo::class，`next`/`nextto` 穿透同普通条目）：创建委托实体 +
        // 语境对象定义脚本（TCL_EVAL_NOERR 形）+ MixinClassDelegates。
        // ::oo::class 自身的用户构造器**遮蔽**内建（同链位最具体者胜
        // ——p20 钉形：根构造器在席即无内建条目）。
        if c == "::oo::class" && !has_own_ctor {
            let oid = interp.oo.intern_name("::oo::class");
            out.push(ChainEntry {
                vars: None,
                owner: Owner::Class(oid),
                def: builtin_method(interp, "class_ctor"),
                name: "<constructor>".to_string(),
                internal: false,
                private_vars: None,
                is_filter: false,
                filter_declarer: None,
            });
        }
    }
    let chain = if out.is_empty() {
        Rc::clone(&interp.oo.caches.empty_chain)
    } else {
        Rc::from(out)
    };
    let cid = interp.oo.intern_name(class_key);
    let ck = ChainCacheKey {
        target: cid,
        method: 0,
        kind: ChainKind::Ctor,
        ctx: 0,
    };
    interp
        .oo
        .caches
        .put_chain(ck, interp.oo.mutation_ctr, Rc::clone(&chain));
    if chain.is_empty() {
        None
    } else {
        Some(chain)
    }
}

/// 结构变异戳 + 依赖缓存的一致性失效（单一 `mutation_ctr` 代数 + `has_any_class_filter`）。
/// 所有结构写入点统一经此——一处漏记即过期链服务，集中单点消除。
pub(super) fn bump_mutation_stamp(interp: &mut Interp) {
    interp.oo.mutation_ctr += 1;
    interp.oo.has_any_class_filter = interp
        .oo
        .objects
        .values()
        .any(|o| o.as_class().is_some_and(|c| !c.filters.is_empty()));
}

pub(super) fn dtor_chain(interp: &Interp, class_key: &str) -> Vec<ChainEntry> {
    let mut out = Vec::new();
    for c in linearize(interp, class_key) {
        if let Some(cls) = interp.oo.class_of(&c) {
            if let Some(def) = &cls.destructor {
                out.push(ChainEntry {
                    vars: Some(Rc::clone(&cls.variables)),
                    owner: Owner::Class(interp.oo.lookup_name(&c).expect("class interned")),
                    def: def.clone(),
                    // tclOOMethod.c 的 procName：析构器实现名 =
                    // "<destructor>"（原串误沿 ctor 形——oo-call-3.4 的
                    // `self method`/`self call` 报 `<destructor>`）。
                    name: "<destructor>".to_string(),
                    internal: false,
                    private_vars: None,
                    is_filter: false,
                    filter_declarer: None,
                });
            }
        }
    }
    out
}

/// Does class `class_key`'s **class hierarchy** (superclasses + class-level
/// mixins) reference `target`?
pub(super) fn class_hierarchy_contains(interp: &Interp, class_key: &str, target: &str) -> bool {
    // TclOOIsReachable（tclOO.c 机制映射）：superclasses **与 mixins**
    // 双边递归可达——mixin 的自身层级（mixin 的 superclass 链）同样
    // 计入（oo-16.9 钉形：Dc mixin Cc{superclass Bc} → F typeof Bc
    // = 1）。
    if !interp.oo.is_class(class_key) {
        return false;
    }
    for c in linearize(interp, class_key) {
        if c == target {
            return true;
        }
        if let Some(cls) = interp.oo.class_of(&c) {
            for m in &cls.mixins {
                if m == target || linearize(interp, m).iter().any(|x| x == target) {
                    return true;
                }
            }
        }
    }
    false
}

/// Is entity `key` (plain object OR class) an instance of `class_key` —
/// via its own class (`obj.class`) hierarchy or its per-object mixins?
pub(super) fn object_is_instance_of(interp: &Interp, key: &str, class_key: &str) -> bool {
    let Some(obj) = interp.oo.obj_get(key) else {
        return false;
    };
    if class_hierarchy_contains(interp, interp.oo.name_of(obj.class), class_key) {
        return true;
    }
    for m in obj.mixins() {
        if linearize(interp, m).iter().any(|c| c == class_key) {
            return true;
        }
    }
    false
}

/// Destructor-error routing, per tclOO.c:
/// * `Explicit` — the `destroy` method (`TclOO_Object_Destroy`) runs the
///   destructor inline and a failure is the method's result (oo-3.6).
/// * `Implicit` — erase driven by rename/namespace-delete/class cascade
///   (`TclOODestroyObject`) reports a destructor failure through
///   `Tcl_BackgroundException`; the erase itself still succeeds
///   (oo-3.7/3.8).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DestroyMode {
    Explicit,
    Implicit,
}

/// Explicit `destroy` (object/class method).
pub(super) fn destroy_object(interp: &mut Interp, key: &str, keep_ns: bool) -> Result<Value> {
    destroy_object_mode(interp, key, keep_ns, DestroyMode::Explicit)
}

/// Implicit teardown: rename-to-empty, namespace delete, class cascade.
pub(super) fn destroy_object_implicit(
    interp: &mut Interp,
    key: &str,
    keep_ns: bool,
) -> Result<Value> {
    destroy_object_mode(interp, key, keep_ns, DestroyMode::Implicit)
}

/// Destroy an object or class.  Classes cascade onto every object whose
/// chain contains them and every class (subclass or mixin user) whose
/// chain contains them.  Destructor errors are raised *after* removal
/// (tclsh: the object is gone either way).
fn destroy_object_mode(
    interp: &mut Interp,
    key: &str,
    keep_ns: bool,
    mode: DestroyMode,
) -> Result<Value> {
    if !interp.oo.obj_contains(key) {
        return Ok(Value::empty());
    }
    // Already in progress: nothing to do (see [`OoState::destroying`]).
    if !interp.oo.destroying.insert(key.to_string()) {
        return Ok(Value::empty());
    }
    if interp.oo.constructing.contains(key) {
        interp.oo.stillborn.insert(key.to_string());
    }
    let r = destroy_object_inner(interp, key, keep_ns, mode);
    interp.oo.destroying.remove(key);
    r
}

pub(super) fn destroy_object_inner(
    interp: &mut Interp,
    key: &str,
    keep_ns: bool,
    mode: DestroyMode,
) -> Result<Value> {
    let Some((is_class, class_key, delegate_key)) = interp
        .oo
        .obj_get(key)
        .map(|o| (o.is_class(), o.class, o.as_class().and_then(|c| c.delegate)))
    else {
        return Ok(Value::empty());
    };

    let mut dtor_error: Option<Error> = None;
    let mut dtor_result = Value::empty();
    // D-40①：只跑最具体一个析构器，`next` 沿链继续（tclsh 语义）。类若由
    // 带析构器的自定义元类创建，亦先执行元类析构器再级联实例/子类。
    let chain: Rc<[ChainEntry]> = Rc::from(dtor_chain(interp, interp.oo.name_of(class_key)));
    if !chain.is_empty() {
        let key_id = interp.oo.intern_name(key);
        let method_id = interp.oo.intern_name("destructor");
        let typed_val = Value::from_str(key);
        // tclsh 析构器帧是 **objc=0 特殊帧**（TclLogCommandInfo 的
        // "Special frame, nothing to report"）：info level 0 为空、
        // 错误日志事件不追加 CALL。
        interp.frame_level0_empty = true;
        // TclOODestroyObject 以 Tcl_SaveInterpState 包住析构调用：错误
        // 由 Tcl_BackgroundException 接管，interp 结果/错误状态复原。
        let saved_log = match mode {
            DestroyMode::Implicit => Some(interp.error_state.save_log_state(true, true)),
            DestroyMode::Explicit => None,
        };
        match exec_chain_entry(
            interp,
            key_id,
            method_id,
            0,
            &chain,
            &[],
            key,
            &typed_val,
            false,
            false,
            None,
            2,
            false,
        ) {
            Ok(v) => dtor_result = v,
            Err(e) => match mode {
                DestroyMode::Implicit => {
                    crate::interp::commands::event::queue_background_error(interp, &e);
                }
                DestroyMode::Explicit => dtor_error = Some(e),
            },
        }
        if let Some(saved) = saved_log {
            interp.error_state.restore_log_state(saved);
        }
    }
    if is_class {
        // Non-class instances first (creation order), then subclasses /
        // metaclass-instance classes, then the class's own delegate child.
        let victims: Vec<u32> = interp
            .oo
            .creation_order
            .iter()
            .copied()
            .filter(|&id| {
                let k = interp.oo.name_of(id);
                k != key
                    && interp.oo.objects.get(&id).is_some_and(|o| !o.is_class())
                    && object_is_instance_of(interp, k, key)
            })
            .collect();
        for vid in victims {
            with_oo_name(interp, vid, |interp, v| {
                destroy_object_implicit(interp, v, false)
            })?;
        }
        let subvictims: Vec<u32> = interp
            .oo
            .creation_order
            .iter()
            .copied()
            .filter(|&id| {
                let k = interp.oo.name_of(id);
                k != key
                    && interp.oo.objects.get(&id).is_some_and(|o| o.is_class())
                    && (class_hierarchy_contains(interp, k, key)
                        || object_is_instance_of(interp, k, key))
            })
            .collect();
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
    }

    // ns 删链级联（oo-1.22 机制映射：tclsh 的对象命名空间删除触发其内
    // 命令删除——OO 对象命令删除即对象毁灭，析构器先于本对象的 ns 清点
    // 跑，子对象的毁灭递归级联；two-children/chain3/child-then-base 探
    // 针钉形：父析构先、ns 子对象后、创建序）。类级 victims（实例/子
    // 类）走上面的既有面；此处只级联**本对象命名空间**内的对象命令。
    // 属主已进入 teardown 窗口（tclOO early-delete 已摘命令、释放
    // 自类；selfCls == NULL）：子对象析构器再调回本对象 → 方法查找
    // 失败（Bug 7842f33a5c）。torn_down 重现该窗口而不提前摘表——
    // 名字仍可解析，分派点统一报 "impossible to invoke method"。
    interp.oo.torn_down.insert(key.to_string());
    if !keep_ns {
        let ns_str = object_ns_of(interp, key).to_string();
        let prefix = format!("{}::", ns_str);
        let victims: Vec<String> = interp
            .oo
            .creation_order
            .iter()
            .copied()
            .filter_map(|id| {
                let k = interp.oo.name_of(id);
                (k.starts_with(&prefix) && interp.oo.obj_contains(k)).then(|| k.to_string())
            })
            .collect();
        for v in victims {
            destroy_object_implicit(interp, &v, false)?;
        }
    }
    let ns_id = object_ns_id_of(interp, key);
    with_oo_name(interp, ns_id, |interp, ns| {
        purge_ns_storage(interp, ns, keep_ns);
    });
    with_oo_name(interp, ns_id, |interp, ns| {
        detach_identity(interp, key, ns);
    });
    match dtor_error {
        Some(e) => Err(e),
        // tclsh's destroy returns the destructor chain's result (`next`
        // passes the superclass destructor's value through).
        None => Ok(dtor_result),
    }
}

// ── rename interop（D-42①②）───────────────────────────────────────────

/// `rename` 的 OO 侧：对象/类命令改名时 oo 侧表（objects/classes/
/// creation_order/引用边）随键迁移；新名为空 = destroy（析构器照跑，
/// 命令摘除）。类重键同时清扫实例 .class 与子类/混入引用边。
pub(crate) fn oo_rename(interp: &mut Interp, old_key: &str, new_key: &str) -> Result<()> {
    // oo 表键恒为 ::-canonical；对象命令键自 X5 facet 迁移起仅
    // qualified 单键（双键灌表已退役）。
    let canon = |k: &str| {
        if k.starts_with("::") {
            k.to_string()
        } else {
            format!("::{}", k)
        }
    };
    let oo_old = canon(old_key);
    if new_key.is_empty() {
        // 定义脚本内删除自身：定义语境目标转墓碑，后续定义词报
        // tclsh 的 deletion 错误（oo-18.11）。
        if let Some(set) = interp.oo.define_deleted.last_mut() {
            set.insert(oo_old.clone());
        }
        destroy_object_implicit(interp, &oo_old, false)?;
        return Ok(());
    }
    let oo_new = canon(new_key);
    // 定义脚本内改名：在席定义语境跟随新键（oo-18.8 self 脚本）。
    for t in interp.oo.define_stack.iter_mut() {
        match t {
            DefineTarget::Class(k) | DefineTarget::Object(k) if *k == oo_old => {
                *k = oo_new.clone();
            }
            _ => {}
        }
    }
    bump_mutation_stamp(interp);
    interp.oo.caches.clear_all();
    let move_cmd = |interp: &mut Interp, old_key: &str, new_key: &str| {
        for ov in [old_key.to_string(), canon(old_key)] {
            let removed = interp.cmd.object_remove(&ov);
            // 统一表序（§5 step-2）：旧键出表即走注销漏斗（key 别形
            // 与 canon 形各自判定——各表全死才摘链）。
            interp.note_delete_command(&ov);
            if let Some(func) = removed {
                // 原形 for nv in [new_key, canon(new_key)] 首轮尾即
                // 无条件 break（clippy::never_loop）——行为等价展开：
                // 只装 new_key 本字面。
                let nv = new_key.to_string();
                if interp.cmd.object_insert(nv.clone(), func.clone()).is_none() {
                    interp.note_new_command(&nv);
                }
                if let Some(c) = interp.command_categories.remove(&ov).clone() {
                    interp.command_categories.insert(nv.clone(), c);
                }
                if let Some(m) = interp.command_meta.remove(&ov).clone() {
                    interp.command_meta.insert(nv, m);
                }
                break;
            }
        }
        let oo_old_c = canon(old_key);
        let oo_new_c = canon(new_key);
        for owner in interp.oo.my_commands.values_mut() {
            if *owner == oo_old_c {
                *owner = oo_new_c.clone();
            }
        }
        {
            let old_id = interp.oo.lookup_name(oo_old_c.as_str());
            if let Some(old_id) = old_id {
                let new_id = interp.oo.intern_name(oo_new_c.as_str());
                if let Some(p) = interp.oo.creation_order.iter_mut().find(|k| **k == old_id) {
                    *p = new_id;
                }
            }
        }
    };
    if let Some(o) = interp.oo.obj_remove(oo_old.as_str()) {
        let is_class = o.is_class();
        let ns_id = o.ns;
        let old_id = interp.oo.intern_name(oo_old.as_str());
        let new_id = interp.oo.intern_name(oo_new.as_str());
        if !is_class && oo_new.as_str() == interp.oo.name_of(ns_id) {
            interp.oo.ns_to_owner.remove(&ns_id);
        } else {
            interp.oo.ns_to_owner.insert(ns_id, new_id);
        }
        // 引用边全实体迁移：类引用（仅类可能被 class 引用）与对象/
        // 类级 mixin 字符串（自 mixin 也随改名跟随——oo-23.1
        // `mixin $o` 后 rename，mixin 必须是新名）。
        interp.oo.obj_insert(oo_new.as_str(), o);
        for ent in interp.oo.objects.values_mut() {
            if is_class && ent.class == old_id {
                ent.class = new_id;
            }
            if let Some(ex) = ent.extra.as_deref_mut() {
                for m in ex.mixins.iter_mut() {
                    if m == &oo_old {
                        *m = oo_new.clone();
                    }
                }
            }
            if is_class {
                if let Some(cl) = ent.as_class_mut() {
                    for s in cl.superclasses.iter_mut() {
                        if s == &oo_old {
                            *s = oo_new.clone();
                        }
                    }
                    for m in cl.mixins.iter_mut() {
                        if m == &oo_old {
                            *m = oo_new.clone();
                        }
                    }
                }
            }
        }
        move_cmd(interp, old_key, new_key);
        return Ok(());
    }
    Ok(())
}

// ── oo::copy ───────────────────────────────────────────────────────────

/// 命名空间内容复制（tclOO Tcl_CopyObjectNamespace 面）：`oo::copy`
/// 连同源命名空间里的**命令**一起复制——proc/ensemble/导出模式；目标
/// 命名空间里的相对实现词按新 ns 重写（oo-15.6/15.14）。变量复制在
/// 调用方按 arena 序完成（含数组元素）。
fn copy_ns_commands(interp: &mut Interp, src_ns: &str, dst_ns: &str) {
    if src_ns == dst_ns {
        return;
    }
    interp.ensure_ns_materialized(dst_ns);
    let src_pfx = format!("{}::", src_ns.trim_end_matches(':'));
    let dst_pfx = format!("{}::", dst_ns.trim_end_matches(':'));
    let rewrite = |word: &str| -> String {
        if let Some(tail) = word.strip_prefix(&src_pfx) {
            format!("{}{}", dst_pfx, tail)
        } else {
            word.to_string()
        }
    };
    // 导出模式随命名空间内容走（ensemble 候选来自此）。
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
            k.strip_prefix(&src_pfx)
                .filter(|rest| !rest.contains("::"))
                .and_then(|rest| {
                    interp
                        .cmd
                        .proc_get(k)
                        .map(|d| (format!("{}{}", dst_pfx, rest), Rc::clone(d)))
                })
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
            k.strip_prefix(&src_pfx)
                .filter(|rest| !rest.contains("::"))
                .map(|rest| {
                    let target = interp.cmd.alias_get(k).cloned().unwrap_or_default();
                    (format!("{}{}", dst_pfx, rest), target)
                })
        })
        .collect();
    for (nk, target) in aliases {
        interp.cmd.alias_insert(nk, target);
    }
    let ensembles: Vec<(String, Rc<crate::interp::EnsembleDef>)> = interp
        .cmd
        .ensemble_keys()
        .filter_map(|k| {
            k.strip_prefix(&src_pfx)
                .filter(|rest| !rest.contains("::"))
                .and_then(|rest| {
                    interp.cmd.ensemble_get(k).map(|d| {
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
                            .map(|(_, words)| {
                                words.iter().map(|w| Value::from_str(w.as_str())).collect()
                            })
                            .collect();
                        if let Some(u) = nd.unknown.as_mut() {
                            if let Some(first) = u.first_mut() {
                                *first = rewrite(first);
                            }
                        }
                        (format!("{}{}", dst_pfx, rest), Rc::new(nd))
                    })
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

pub(super) extern "Rust" fn cmd_oo_copy(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 || args.len() > 4 {
        return Err(Error::wrong_args_with_usage(
            "oo::copy",
            2,
            args.len(),
            "sourceName ?targetName? ?targetNamespace?",
        ));
    }
    let src_typed = args[1].as_str().to_string();
    let src_id = match resolve_object_key_id(interp, &src_typed) {
        Some(id) if interp.oo.objects.contains_key(&id) => id,
        _ => return Err(does_not_refer!(interp, true, &src_typed)),
    };
    let (target_typed, full, ns_override) = if args.len() == 4 {
        let name = args[2].as_str().to_string();
        let ns = args[3].as_str().to_string();
        // D-42④：tclsh 语义——targetNamespace 必须不存在（存在即报），
        // 作为副本的**底层命名空间**；命令落在当前 ns。
        let canon_ns = if ns.starts_with("::") {
            ns.clone()
        } else {
            format!("::{}", ns)
        };
        if interp.ns_exists(&canon_ns) {
            return Err(Error::Msg(format!(
                "{} refers to an existing namespace",
                ns
            )));
        }
        let full = qualify(&interp.syms.borrow().get(interp.current_namespace), &name);
        (name, full, Some(canon_ns))
    } else if args.len() == 3 {
        let name = args[2].as_str().to_string();
        let full = qualify(&interp.syms.borrow().get(interp.current_namespace), &name);
        (name, full, None)
    } else {
        let id = interp.oo.alloc_obj_id();
        let name = format!("::oo::Obj{}", id);
        (name.clone(), name, None)
    };
    ensure_parent_namespaces(interp, &full);
    if command_exists_any(interp, &full) {
        crate::interp::commands::list::set_error_code(interp, ec::TCL_OO_OVERWRITE_OBJECT);
        return Err(Error::Msg(format!(
            "can't create object \"{}\": command already exists with that name",
            target_typed
        )));
    }

    // D-42③④：类与普通对象统一经同一复制入口（保留 class_part / extra；
    // 三参形的副本底层 ns = targetNamespace，命令在当前 ns）。类副本按
    // Tcl 9.1 语义创建独立的新 delegate 子对象并复制原 delegate 内容。
    let (source, ns, is_class_src, src_del_key, src_del_part) = {
        let o = interp
            .oo
            .objects
            .get(&src_id)
            .expect("oo::copy source exists");
        let del_key = o
            .as_class()
            .and_then(|cl| cl.delegate)
            .map(|id| interp.oo.name_of(id).to_string());
        let del_part = del_key
            .as_deref()
            .and_then(|dk| interp.oo.class_of(dk).cloned());
        (
            o.clone(),
            interp.oo.name_of(o.ns).to_string(),
            o.is_class(),
            del_key,
            del_part,
        )
    };
    let copy_id = interp.oo.alloc_obj_id();
    let new_ns = ns_override.unwrap_or_else(|| format!("::oo::Obj{}", copy_id));
    let mut copy = source;
    copy.ns = interp.oo.intern_name(new_ns.as_str());
    // tclOO.c：指定 ns 的分配路径也 `++nsCount` 记 epoch（与 ObjN
    // 名同计数器，指定名只是不渲染 ObjN 后缀）。
    copy.epoch = copy_id;
    if let Some(cl) = copy.as_class_mut() {
        cl.delegate = None;
    }
    if let Some(old_dk) = src_del_key {
        if let Some(ex) = copy.extra.as_deref_mut() {
            ex.mixins.retain(|m| m != &old_dk);
        }
    }
    interp.oo.obj_insert(full.as_str(), copy);
    attach_object(interp, &full, &new_ns, true);
    if is_class_src {
        let (new_dk_id, _) = create_class_delegate(interp, &full, &new_ns);
        if let Some(mut dp) = src_del_part {
            dp.delegate = None;
            if let Some(new_dcls) = interp
                .oo
                .objects
                .get_mut(&new_dk_id)
                .and_then(|o| o.as_class_mut())
            {
                *new_dcls = dp;
            }
        }
        // 委托实体装 mixin（原 create_class_delegate 的内联尾插——副本
        // 路径保留 D-42 面；create/renew 路径改走 MixinClassDelegates
        // 时点补丁）。
        install_delegate_mixin(interp, &full);
        copy_ns_commands(interp, &ns, &new_ns);
        bump_mutation_stamp(interp);
        return Ok(Value::from_str(&full));
    }
    copy_ns_commands(interp, &ns, &new_ns);
    bump_mutation_stamp(interp);

    // Copy namespace variables.
    let src_prefix = format!("{}::", ns.trim_start_matches(':'));
    let dst_prefix = format!("{}::", new_ns.trim_start_matches(':'));
    // D1 步骤 1/3：复制枚举经 arena（global_entries_with_prefix——镜像
    // 值词在 release 下可滞后于原地覆写，值读必须走 arena）；枚举序 =
    // arena 插入序（与旧映射迭代序不同源——judge 语料钉形验证）。数
    // 组位经 global_mark_array（flag-only），元素的值从源子表逐键复制
    // （插入序 = 源子表序——与旧平键复制面的元素序逐字同；计数随复
    // 制经元素写入的计数位点自然长成）。
    let moving: Vec<(String, Value)> = interp.global_entries_with_prefix(&src_prefix);
    for (k, v) in moving {
        // perf-lint:expect(PERF012, reason = "once-per-object rename/migrate op")
        let new_key = format!("{}{}", dst_prefix, &k[src_prefix.len()..]);
        let is_array = interp.global_is_array(&k);
        interp.global_insert(new_key.clone(), v);
        if is_array {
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
                // perf-lint:expect(PERF012, reason = "once-per-object rename/migrate op")
                interp.global_insert(format!("{new_key}({idx})"), ev);
            }
        }
    }

    // `<cloned>` hook on the copy, with the source name as the sole argument.
    let chain: Rc<[ChainEntry]> = Rc::from(build_chain(interp, &full, "<cloned>", true, None));
    if !chain.is_empty() {
        let key_id = interp.oo.intern_name(&full);
        let method_id = interp.oo.intern_name("<cloned>");
        let src_val = Value::from_str(interp.oo.name_of(src_id));
        // <cloned> 帧头 = 新对象的规范命令名（oo-15.9：arity 报
        // "::bar <cloned> a b"，不吃 alias 调用词）。
        // <cloned> 调用是复制自己的求值语境：外层 alias/ensemble 的
        // 头词改写不贯穿（oo-15.9 arity 报规范对象名）。
        // P2 目标形态 3：<cloned> 头语境改块级 RAII 守卫（恢复点 =
        // 块出口，与原恢复同点；错误路径 detach_object 在守卫外逐字）。
        let r = {
            let mut rw_ctx = crate::interp::ctx_guard::EnsRewriteGuard::arm(interp);
            let interp = &mut *rw_ctx;
            exec_chain_entry(
                interp,
                key_id,
                method_id,
                0,
                &chain,
                &[src_val],
                &full,
                &Value::from_str(&full),
                false,
                true,
                None,
                2,
                false,
            )
        };
        if let Err(e) = r {
            detach_object(interp, &full, &new_ns, false);
            return Err(e);
        }
    }
    Ok(Value::from_str(&full))
}

// ── namespace delete hook ──────────────────────────────────────────────

/// `namespace` wrapper: destroys objects whose namespace (or command name)
/// lives inside any deleted namespace, then delegates.
pub(crate) extern "Rust" fn cmd_namespace_entry(
    interp: &mut Interp,
    args: &[Value],
) -> Result<Value> {
    if args.len() >= 3 {
        let word = args[1].as_str();
        let is_delete = word == "delete"
            || ("delete".starts_with(word) && {
                // `d`/`de`/... must not also prefix another ns subcommand.
                const NS_WORDS: &[&str] = &[
                    "children",
                    "code",
                    "current",
                    "delete",
                    "eval",
                    "exists",
                    "export",
                    "forget",
                    "import",
                    "inscope",
                    "origin",
                    "parent",
                    "path",
                    "qualifiers",
                    "similar",
                    "tail",
                    "upvar",
                    "variable",
                    "which",
                ];
                !NS_WORDS
                    .iter()
                    .any(|w| *w != "delete" && w.starts_with(word))
            });
        if is_delete {
            let mut victims: Vec<u32> = Vec::new();
            for arg in &args[2..] {
                let qualified = qualify(
                    &interp.syms.borrow().get(interp.current_namespace),
                    arg.as_str(),
                );
                // perf-lint:expect(PERF012, reason = "once-per-operation prefix construction")
                let cmd_prefix = format!("{}::", qualified);
                for &id in &interp.oo.creation_order {
                    if victims.contains(&id) {
                        continue;
                    }
                    let k = interp.oo.name_of(id);
                    let ns = object_ns_of(interp, k);
                    let hit = ns == qualified.as_str()
                        || ns.starts_with(&cmd_prefix)
                        || k == qualified.as_str()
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
    crate::interp::commands::namespace::cmd_namespace(interp, args)
}
