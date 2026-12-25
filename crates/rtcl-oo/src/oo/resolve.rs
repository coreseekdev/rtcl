use super::*;
use rtcl_vm::interp::error_code as ec;

#[inline]
pub(super) fn object_key_candidates_in(ns: &str, typed: &str) -> Vec<String> {
    if typed.starts_with("::") {
        vec![normalise(typed)]
    } else {
        vec![qualify(ns, typed), format!("::{typed}")]
    }
}
#[inline]
pub(super) fn make_private_map(list: &[String], epoch: usize) -> Option<Rc<[(String, usize)]>> {
    if list.is_empty() {
        None
    } else {
        Some(Rc::from(
            list.iter().map(|n| (n.clone(), epoch)).collect::<Vec<_>>(),
        ))
    }
}
#[inline]
pub(super) fn lookup_ns(interp: &Interp) -> String {
    interp.lookup_ns_name().to_string()
}
#[inline]
pub(super) fn lookup_ns_sym(interp: &Interp) -> perf_guard::SymId {
    interp.cmd_lookup_in.unwrap_or(interp.current_namespace)
}
#[inline]
pub(super) fn resolve_object_key_id(interp: &Interp, typed: &str) -> Option<u32> {
    // 快径避免每对象方法调用分配 namespace String：<=64B 名复制到栈缓冲，
    // 与 lookup_ns 同源（cmd_lookup_in 优先，否则 current_namespace）。
    let sym = lookup_ns_sym(interp);
    let mut buf = [0u8; 64];
    let len = {
        let syms = interp.syms.borrow();
        let s = syms.get(sym);
        if s.len() <= buf.len() {
            buf[..s.len()].copy_from_slice(s.as_bytes());
            Some(s.len())
        } else {
            None
        }
    };
    match len {
        Some(n) => match core::str::from_utf8(&buf[..n]) {
            Ok(ns) => resolve_object_key_id_in(interp, ns, typed),
            Err(_) => {
                let ns = interp.syms.borrow().get(sym).to_string();
                resolve_object_key_id_in(interp, &ns, typed)
            }
        },
        None => {
            let ns = interp.syms.borrow().get(sym).to_string();
            resolve_object_key_id_in(interp, &ns, typed)
        }
    }
}

#[inline]
pub(super) fn resolve_object_key(interp: &Interp, typed: &str) -> Option<String> {
    resolve_object_key_id(interp, typed).map(|id| oo!(interp).name_of(id).to_string())
}

fn object_id(interp: &Interp, key: &str) -> Option<u32> {
    oo!(interp)
        .lookup_name(key)
        .filter(|id| oo!(interp).objects.contains_key(id))
}

pub(super) fn resolve_object_key_id_in(interp: &Interp, ns: &str, typed: &str) -> Option<u32> {
    if typed.starts_with("::") && !typed.contains(":::") {
        if let Some(id) = object_id(interp, typed) {
            return Some(id);
        }
    }
    let same_ns = {
        let sym = lookup_ns_sym(interp);
        interp.syms.borrow().get(sym) == ns
    };
    if same_ns {
        use rtcl_vm::interp::commands::namespace::{origin_of, resolve_command_common, CmdFacet};
        if let Some((key, facet)) = resolve_command_common(interp, typed) {
            let target = match facet {
                CmdFacet::Object => Some(key),
                CmdFacet::Alias => origin_of(interp, &key),
                _ => None,
            };
            if let Some(id) = target.and_then(|k| object_id(interp, &k)) {
                return Some(id);
            }
        }
    }
    let (ns_id, typed_id) = (oo!(interp).lookup_name(ns), oo!(interp).lookup_name(typed));
    if let (Some(ns_id), Some(typed_id)) = (ns_id, typed_id) {
        let keys = oo!(interp).caches.keys.take();
        let cached = keys.get(&(ns_id, typed_id)).copied();
        oo!(interp).caches.keys.set(keys);
        if let Some((stamp, kid)) = cached {
            if stamp == scalar_u64(interp, "mutation_ctr") {
                return Some(kid);
            }
        }
    }
    let resolved = object_key_candidates_in(ns, typed)
        .into_iter()
        .find_map(|c| object_id(interp, &c));
    if let (Some(res), Some(ns_id), Some(typed_id)) = (resolved, ns_id, typed_id) {
        let mctr = scalar_u64(interp, "mutation_ctr");
        let st = oo!(interp);
        let mut memo = st.caches.keys.take();
        if memo.len() >= KEYS_CACHE_MAX && !memo.contains_key(&(ns_id, typed_id)) {
            memo.clear();
            st.caches.has_oo_ns_key.set(false);
        }
        if ns == "::oo" {
            st.caches.has_oo_ns_key.set(true);
        }
        memo.insert((ns_id, typed_id), (mctr, res));
        st.caches.keys.set(memo);
    }
    resolved
}

#[inline]
pub(super) fn command_exists_any(interp: &Interp, canonical: &str) -> bool {
    let bare = canonical.trim_start_matches(':');
    interp.cmd.entries.contains_key(canonical)
        || interp.aliases.contains_key(canonical)
        || resolve_virtual_my_owner(interp, canonical).is_some()
        || resolve_virtual_myclass_owner(interp, canonical).is_some()
        || (!bare.contains("::")
            && bare != canonical
            && (interp.cmd.builtin_contains(bare) || interp.cmd.proc_contains(bare)))
}

pub(super) fn linearize(interp: &Interp, class: &str) -> Vec<String> {
    // perf-lint:expect(PERF006, reason = "content-keyed cache with bounded eviction — interning keys into a non-evicting arena is an anti-pattern")
    lin_rec(interp, class, &mut HashMap::default(), 0)
}

fn next_linearized(lists: &[Vec<String>]) -> Option<String> {
    let heads = || lists.iter().filter_map(|l| l.first());
    let not_in_tail = |h: &&String| !lists.iter().any(|l| l.iter().skip(1).any(|x| x == *h));
    heads()
        .find(not_in_tail)
        .or_else(|| heads().find(|h| h.as_str() != "::oo::object"))
        .or_else(|| heads().next())
        .cloned()
}

pub(super) fn lin_rec(
    interp: &Interp,
    class: &str,
    // perf-lint:expect(PERF006, reason = "content-keyed cache with bounded eviction — interning keys into a non-evicting arena is an anti-pattern")
    cache: &mut HashMap<String, Vec<String>>,
    depth: usize,
) -> Vec<String> {
    if depth > 64 {
        return vec![class.to_string()];
    }
    if let Some(cached) = cache.get(class) {
        return cached.clone();
    }
    let parents = oo!(interp)
        .class_of(class)
        .map(|cls| cls.superclasses.clone())
        .unwrap_or_default();
    let mut lists: Vec<Vec<String>> = parents
        .iter()
        .map(|p| lin_rec(interp, p, cache, depth + 1))
        .collect();
    lists.push(parents);
    let mut out = vec![class.to_string()];
    while let Some(p) = next_linearized(&lists) {
        for list in &mut lists {
            list.retain(|x| *x != p);
        }
        out.push(p);
    }
    cache.insert(class.to_string(), out.clone());
    out
}

fn walk_class_tree(
    interp: &Interp,
    class: &str,
    depth: usize,
    f: &mut impl FnMut(&str, Option<&ClassPart>),
) {
    if depth > 64 {
        f(class, None);
        return;
    }
    if let Some(c) = oo!(interp).class_of(class) {
        for m in &c.mixins {
            walk_class_tree(interp, m, depth + 1, f);
        }
        f(class, Some(c));
        for sup in &c.superclasses {
            walk_class_tree(interp, sup, depth + 1, f);
        }
    } else {
        f(class, None);
    }
}

#[inline]
pub(super) fn class_walk_order(interp: &Interp, class: &str, depth: usize, out: &mut Vec<String>) {
    walk_class_tree(interp, class, depth, &mut |c, _| out.push(c.to_string()))
}

pub(super) fn collect_filter_names(
    interp: &Interp,
    class: &str,
    depth: usize,
    seen: &mut Vec<(String, String)>,
) {
    walk_class_tree(interp, class, depth, &mut |c, part| {
        let Some(cl) = part else { return };
        for f in &cl.filters {
            if !seen.iter().any(|(n, _)| n == f) {
                seen.push((f.clone(), c.to_string()));
            }
        }
    });
}

pub(super) fn forced_export_names(interp: &Interp, key: &str) -> HashSet<String> {
    let mut forced: HashSet<String> = HashSet::default();
    let st = oo!(interp);
    if let Some(o) = st.obj_get(key) {
        forced.extend(o.exported_extra().iter().cloned());
        let mut chains: Vec<Vec<String>> = Vec::new();
        for m in o.mixins() {
            chains.push(linearize(interp, m));
        }
        chains.push(linearize(interp, st.name_of(o.class)));
        for chain in chains {
            for c in chain {
                if let Some(cl) = st.class_of(&c) {
                    forced.extend(cl.exported_extra.iter().cloned());
                }
            }
        }
    }
    forced
}

pub(super) fn push_class_entry(
    interp: &Interp,
    class: &str,
    method: &str,
    include_private: bool,
    hidden: &mut HashSet<String>,
    forced: &HashSet<String>,
    out: &mut Vec<ChainEntry>,
) {
    let st = oo!(interp);
    let Some(cls) = st.class_of(class) else {
        return;
    };
    if !include_private && (cls.hidden.iter().any(|h| h == method) || hidden.contains(method)) {
        hidden.insert(method.to_string());
        return;
    }
    let Some((_, def)) = cls.methods.iter().find(|(n, _)| n == method) else {
        return;
    };
    let cid = oo!(interp).lookup_name(class).expect("class interned");
    let internal = !def.exported
        && !def.private
        && !forced.contains(method)
        && matches!(&def.kind, MethodKind::Builtin(b) if *b != "unknown");
    if def.private || !(def.exported || forced.contains(method) || include_private || internal) {
        return;
    }
    if let Some(pos) = out.iter().position(|e| e.owner == Owner::Class(cid)) {
        let e = out.remove(pos);
        out.push(e);
        return;
    }
    let private_vars = make_private_map(
        &cls.private_variables,
        oo!(interp).objects.get(&cid).map_or(0, |o| o.epoch),
    );
    out.push(class_entry(
        cid,
        def,
        method,
        &cls.variables,
        internal,
        private_vars,
    ));
}

fn class_entry(
    cid: u32,
    def: &MethodDef,
    method: &str,
    vars: &Rc<[String]>,
    internal: bool,
    private_vars: Option<Rc<[(String, usize)]>>,
) -> ChainEntry {
    ChainEntry {
        internal,
        private_vars,
        ..ChainEntry::new(
            Owner::Class(cid),
            def.clone(),
            method,
            Some(Rc::clone(vars)),
        )
    }
}

#[inline]
fn private_def(methods: &[(String, MethodDef)], method: &str) -> Option<MethodDef> {
    methods
        .iter()
        .find(|(n, d)| n == method && d.private)
        .map(|(_, d)| d.clone())
}

fn prepend_private_entry(
    interp: &Interp,
    key: &str,
    method: &str,
    owner: Owner,
    out: &mut Vec<ChainEntry>,
) -> bool {
    let entry = match owner {
        Owner::Object => oo!(interp).obj_get(key).and_then(|o| {
            let def = private_def(o.methods(), method)?;
            Some((def, o.variables_opt().cloned()))
        }),
        Owner::Class(cid) => oo!(interp)
            .class_of(oo!(interp).name_of(cid))
            .and_then(|c| {
                private_def(&c.methods, method).map(|def| (def, Some(Rc::clone(&c.variables))))
            }),
    };
    let Some((def, vars)) = entry else {
        return false;
    };
    if out.iter().any(|e| e.owner == owner) {
        return true;
    }
    out.push(ChainEntry::new(owner, def, method, vars));
    true
}

fn push_class_walk(
    interp: &Interp,
    class: &str,
    method: &str,
    include_private: bool,
    hidden: &mut HashSet<String>,
    forced: &HashSet<String>,
    out: &mut Vec<ChainEntry>,
) {
    let mut walk = Vec::new();
    class_walk_order(interp, class, 0, &mut walk);
    walk.into_iter()
        .for_each(|c| push_class_entry(interp, &c, method, include_private, hidden, forced, out));
}

pub(super) fn build_chain(
    interp: &Interp,
    key: &str,
    method: &str,
    include_private: bool,
    ctx: Option<Owner>,
) -> Vec<ChainEntry> {
    let mut out: Vec<ChainEntry> = Vec::new();
    let mut hidden: HashSet<String> = HashSet::default();
    let forced = forced_export_names(interp, key);
    let st = oo!(interp);
    let Some(obj) = st.obj_get(key) else {
        return out;
    };
    let walk_class = |class: &str, hidden: &mut HashSet<String>, out: &mut Vec<ChainEntry>| {
        push_class_walk(interp, class, method, include_private, hidden, &forced, out)
    };
    if let Some(ctx_owner) = ctx {
        let prepend = match ctx_owner {
            Owner::Object => true,
            Owner::Class(ctx_cid) => {
                let in_class = |classes: &[String]| {
                    classes
                        .iter()
                        .any(|c| oo!(interp).lookup_name(c) == Some(ctx_cid))
                };
                let classes = obj
                    .mixins()
                    .iter()
                    .map(|m| linearize(interp, m))
                    .find(|chain| in_class(chain))
                    .unwrap_or_else(|| linearize(interp, oo!(interp).name_of(obj.class)));
                in_class(&classes)
            }
        };
        if prepend {
            prepend_private_entry(interp, key, method, ctx_owner, &mut out);
        }
    }
    hidden.extend(obj.hidden().iter().filter(|_| !include_private).cloned());
    let base_hidden = hidden.clone();
    for m in obj.mixins() {
        let mut h = base_hidden.clone();
        walk_class(m, &mut h, &mut out);
    }
    hidden = base_hidden;
    if let Some((_, def)) = obj.methods().iter().find(|(n, _)| n == method) {
        let obj_private_ok =
            !def.private || (include_private && matches!(ctx, Some(Owner::Object)));
        if (def.exported || include_private) && obj_private_ok && !hidden.contains(method) {
            let entry = ChainEntry::new(
                Owner::Object,
                def.clone(),
                method,
                obj.variables_opt().cloned(),
            );
            out.push(entry);
        }
    }
    let cls_name = st.name_of(obj.class).to_string();
    drop(st);
    walk_class(&cls_name, &mut hidden, &mut out);
    out
}

fn full_walk_class(
    interp: &Interp,
    class: &str,
    hidden: &mut HashSet<String>,
    out: &mut Vec<(String, ChainEntry)>,
) {
    let st = oo!(interp);
    let Some(cls) = st.class_of(class) else {
        return;
    };
    cls.hidden.iter().for_each(|h| {
        if !out.iter().any(|(n, _)| n == h) {
            hidden.insert(h.clone());
        }
    });
    let cid = st.lookup_name(class).expect("linearized class interned");
    for (name, def) in &cls.methods {
        if out.iter().any(|(n, _)| n == name) || hidden.contains(name) {
            continue;
        }
        let entry = ChainEntry::new(
            Owner::Class(cid),
            def.clone(),
            name,
            Some(Rc::clone(&cls.variables)),
        );
        out.push((name.clone(), entry));
    }
}

pub(super) fn full_walk(interp: &Interp, key: &str) -> Vec<(String, ChainEntry)> {
    let mut out: Vec<(String, ChainEntry)> = Vec::new();
    let mut hidden: HashSet<String> = HashSet::default();
    let st = oo!(interp);
    let Some(obj) = st.obj_get(key) else {
        return out;
    };
    for m in obj.mixins() {
        for c in linearize(interp, m) {
            full_walk_class(interp, &c, &mut hidden, &mut out);
        }
    }
    for (name, def) in obj.methods() {
        if !out.iter().any(|(n, _)| n == name) {
            let entry = ChainEntry::new(
                Owner::Object,
                def.clone(),
                name,
                obj.variables_opt().cloned(),
            );
            out.push((name.clone(), entry));
        }
    }
    for c in linearize(interp, oo!(interp).name_of(obj.class)) {
        let mixins = oo!(interp)
            .class_of(&c)
            .map(|x| x.mixins.clone())
            .unwrap_or_default();
        for mx in &mixins {
            for c2 in linearize(interp, mx) {
                full_walk_class(interp, &c2, &mut hidden, &mut out);
            }
        }
        full_walk_class(interp, &c, &mut hidden, &mut out);
    }
    out
}

pub(super) fn owner_private_variables(
    interp: &Interp,
    owner: &Owner,
    key: &str,
) -> Option<Rc<[(String, usize)]>> {
    let st = oo!(interp);
    let (list, epoch) = match owner {
        Owner::Object => {
            let o = st.obj_get(key)?;
            (o.private_variables(), o.epoch)
        }
        Owner::Class(cid) => {
            let cls = st.class_of(st.name_of(*cid))?;
            (
                &cls.private_variables[..],
                st.objects.get(cid).map_or(0, |o| o.epoch),
            )
        }
    };
    make_private_map(list, epoch)
}

#[inline]
pub(super) fn owner_variables(interp: &Interp, owner: &Owner, key: &str) -> Option<Rc<[String]>> {
    match owner {
        Owner::Object => oo!(interp)
            .obj_get(key)
            .and_then(|o| o.variables_opt().cloned()),
        Owner::Class(cid) => oo!(interp)
            .class_of(oo!(interp).name_of(*cid))
            .map(|c| Rc::clone(&c.variables)),
    }
}

pub(super) fn top_active(interp: &mut Interp) -> Option<ActiveMethod> {
    loop {
        let a = active_stack(interp).last().cloned()?;
        if interp.frames.len() > a.frame_depth
            || (a.virtual_frame && interp.frames.len() >= a.frame_depth)
        {
            return Some(a);
        }
        if let Some(active) = active_stack_mut(interp) {
            active.pop();
        }
        sync_fallback_commands(interp);
        sync_next_frame_active(interp);
        sync_frame_label(interp);
    }
}

#[inline]
pub(crate) fn method_context_live(interp: &Interp) -> bool {
    let len = interp.frames.len();
    active_stack(interp)
        .iter()
        .rev()
        .any(|a| len > a.frame_depth || (a.virtual_frame && len >= a.frame_depth))
}

pub(super) fn cleanup_active(interp: &mut Interp) {
    let len = interp.frames.len();
    while active_stack(interp)
        .last()
        .is_some_and(|a| a.frame_depth > len || (a.frame_depth == len && !a.virtual_frame))
    {
        if let Some(active) = active_stack_mut(interp) {
            active.pop();
        }
    }
    sync_fallback_commands(interp);
    sync_next_frame_active(interp);
    sync_frame_label(interp);
}

#[inline]
pub(super) fn render_or_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} or {last}", rest.join(", ")),
    }
}
#[inline]
pub(super) fn render_or_list_oxford(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [a, b] => format!("{a} or {b}"),
        [rest @ .., last] => format!("{}, or {last}", rest.join(", ")),
    }
}
#[inline]
pub(super) fn render_words_oxford(list: &str) -> String {
    render_or_list_oxford(
        &list
            .split_whitespace()
            .map(str::to_string)
            .collect::<Vec<_>>(),
    )
}

pub(super) fn unknown_method_error(
    interp: &mut Interp,
    key: &str,
    method: &str,
    include_private: bool,
    ctx: Option<Owner>,
) -> Error {
    let hidden = oo!(interp)
        .obj_get(key)
        .map_or_else(Vec::new, |o| o.hidden().to_vec());
    let forced = forced_export_names(interp, key);
    let walk = full_walk(interp, key);
    let mut names: Vec<String> = walk
        .iter()
        .filter_map(|(name, entry)| {
            let ctx_private = entry.def.private
                && ctx.is_some_and(|c| match (c, entry.owner) {
                    (Owner::Object, Owner::Object) => true,
                    (Owner::Class(cid), Owner::Class(c2)) => c2 == cid,
                    _ => false,
                });
            let visible = !hidden.contains(name)
                && (entry.def.exported
                    || forced.contains(name)
                    || (include_private && !entry.def.private)
                    || ctx_private);
            visible.then(|| name.clone())
        })
        .collect();
    if include_private {
        names.push("unknown".to_string());
    } else if walk.iter().any(|(n, _)| n == "destroy") && !hidden.iter().any(|n| n == "destroy") {
        names.push("destroy".to_string());
    }
    if key == "::oo::class" {
        names.retain(|n| n != "new");
    }
    names.sort();
    names.dedup();
    if names.is_empty() {
        let what = if include_private {
            "methods"
        } else {
            "visible methods"
        };
        return Error::Msg(format!("object \"{key}\" has no {what}"));
    }
    let code = ec::lookup_method(method);
    oo_error(
        interp,
        &code,
        format!(
            "unknown method \"{method}\": must be {}",
            render_or_list(&names)
        ),
    )
}
