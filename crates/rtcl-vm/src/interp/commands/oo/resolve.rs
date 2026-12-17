use super::*;
use crate::interp::error_code as ec;

oo_fn_table! {
    pub(super) fn object_key_candidates_in(ns: &str, typed: &str) -> Vec<String> { if typed.starts_with("::") { vec![normalise(typed)] } else { vec![qualify(ns, typed), format!("::{typed}")] } }
    pub(super) fn make_private_map(list: &[String], epoch: usize) -> Option<Rc<[(String, usize)]>> { if list.is_empty() { None } else { Some(Rc::from(list.iter().map(|n| (n.clone(), epoch)).collect::<Vec<_>>())) } }
}

oo_fn_table! {
    pub(super) fn lookup_ns(interp: &Interp) -> String { interp.cmd_lookup_in.map(|id| interp.syms.borrow().get(id).to_string()).unwrap_or_else(|| interp.syms.borrow().get(interp.current_namespace).to_string()) }
    pub(super) fn resolve_object_key_id(interp: &Interp, typed: &str) -> Option<u32> { resolve_object_key_id_in(interp, &lookup_ns(interp), typed) }
}

pub(super) fn resolve_object_key<'a>(interp: &'a Interp, typed: &str) -> Option<&'a str> {
    resolve_object_key_id(interp, typed).map(|id| interp.oo.name_of(id))
}

pub(super) fn resolve_object_key_id_in(interp: &Interp, ns: &str, typed: &str) -> Option<u32> {
    if typed.starts_with("::") && !typed.contains(":::") {
        if let Some(id) = interp
            .oo
            .lookup_name(typed)
            .filter(|id| interp.oo.objects.contains_key(id))
        {
            return Some(id);
        }
    }
    if lookup_ns(interp) == ns {
        use crate::interp::commands::namespace::{origin_of, resolve_command_common, CmdFacet};
        if let Some((key, facet)) = resolve_command_common(interp, typed) {
            let target_key = match facet {
                CmdFacet::Object => Some(key),
                CmdFacet::Alias => origin_of(interp, &key),
                _ => None,
            };
            if let Some(obj_key) = target_key {
                if let Some(id) = interp
                    .oo
                    .lookup_name(&obj_key)
                    .filter(|id| interp.oo.objects.contains_key(id))
                {
                    return Some(id);
                }
            }
        }
    }
    let ns_id = interp.oo.lookup_name(ns);
    let typed_id = interp.oo.lookup_name(typed);
    if let (Some(ns_id), Some(typed_id)) = (ns_id, typed_id) {
        let memo = interp.oo.caches.keys.borrow();
        if let Some(&(stamp, kid)) = memo.get(&(ns_id, typed_id)) {
            if stamp == interp.oo.mutation_ctr {
                return Some(kid);
            }
        }
    }
    let resolved = object_key_candidates_in(ns, typed)
        .into_iter()
        .find_map(|cand| {
            interp
                .oo
                .lookup_name(&cand)
                .filter(|id| interp.oo.objects.contains_key(id))
        });
    if let (Some(res), Some(ns_id), Some(typed_id)) = (resolved, ns_id, typed_id) {
        let mut memo = interp.oo.caches.keys.borrow_mut();
        if memo.len() >= KEYS_CACHE_MAX && !memo.contains_key(&(ns_id, typed_id)) {
            memo.clear();
            interp.oo.caches.has_oo_ns_key.set(false);
        }
        if ns == "::oo" {
            interp.oo.caches.has_oo_ns_key.set(true);
        }
        memo.insert((ns_id, typed_id), (interp.oo.mutation_ctr, res));
    }
    resolved
}

pub(super) fn command_exists_any(interp: &Interp, canonical: &str) -> bool {
    let bare = canonical.trim_start_matches(':');
    interp.cmd.entries.contains_key(canonical)
        || interp.aliases.contains_key(canonical)
        || interp.oo.resolve_virtual_my_owner(canonical).is_some()
        || interp.oo.resolve_virtual_myclass_owner(canonical).is_some()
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
        .or_else(|| {
            heads()
                .find(|h| h.as_str() != "::oo::object")
                .or_else(|| heads().next())
        })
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
    let parents = interp
        .oo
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

pub(super) fn class_walk_order(interp: &Interp, class: &str, depth: usize, out: &mut Vec<String>) {
    if depth > 64 {
        out.push(class.to_string());
        return;
    }
    if let Some(c) = interp.oo.class_of(class) {
        for m in &c.mixins {
            class_walk_order(interp, m, depth + 1, out);
        }
        out.push(class.to_string());
        for sup in &c.superclasses {
            class_walk_order(interp, sup, depth + 1, out);
        }
    } else {
        out.push(class.to_string());
    }
}

pub(super) fn collect_filter_names(
    interp: &Interp,
    class: &str,
    depth: usize,
    seen: &mut Vec<(String, String)>,
) {
    if depth > 64 {
        return;
    }
    if let Some(c) = interp.oo.class_of(class) {
        for m in &c.mixins {
            collect_filter_names(interp, m, depth + 1, seen);
        }
        for f in &c.filters {
            if !seen.iter().any(|(n, _)| n == f) {
                seen.push((f.clone(), class.to_string()));
            }
        }
        for sup in &c.superclasses {
            collect_filter_names(interp, sup, depth + 1, seen);
        }
    }
}

pub(super) fn forced_export_names(interp: &Interp, key: &str) -> HashSet<String> {
    let mut forced: HashSet<String> = HashSet::default();
    if let Some(o) = interp.oo.obj_get(key) {
        forced.extend(o.exported_extra().iter().cloned());
        let classes = o
            .mixins()
            .iter()
            .flat_map(|m| linearize(interp, m))
            .chain(linearize(interp, interp.oo.name_of(o.class)));
        for c in classes {
            if let Some(cl) = interp.oo.class_of(&c) {
                forced.extend(cl.exported_extra.iter().cloned());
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
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    hidden: &mut HashSet<String>,
    forced: &HashSet<String>,
    out: &mut Vec<ChainEntry>,
) {
    let Some(cls) = interp.oo.class_of(class) else {
        return;
    };
    if !include_private {
        if cls.hidden.iter().any(|h| h == method) {
            hidden.insert(method.to_string());
        }
        if hidden.contains(method) {
            return;
        }
    }
    let Some((_, def)) = cls.methods.iter().find(|(n, _)| n == method) else {
        return;
    };
    let cid = interp.oo.lookup_name(class).expect("class interned");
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
        interp.oo.objects.get(&cid).map_or(0, |o| o.epoch),
    );
    out.push(ChainEntry {
        internal,
        private_vars,
        ..ChainEntry::new(
            Owner::Class(cid),
            def.clone(),
            method,
            Some(Rc::clone(&cls.variables)),
        )
    });
    hidden.remove(method);
}

fn private_def(methods: &[(String, MethodDef)], method: &str) -> Option<MethodDef> {
    if !methods.iter().any(|(n, d)| n == method && d.private) {
        return None;
    }
    Some(
        methods
            .iter()
            .find(|(n, _)| n == method)
            .expect("private presence checked")
            .1
            .clone(),
    )
}

fn prepend_private_entry(
    interp: &Interp,
    key: &str,
    method: &str,
    owner: Owner,
    ctx_owner: Owner,
    out: &mut Vec<ChainEntry>,
) -> bool {
    let entry = match owner {
        Owner::Object => interp.oo.obj_get(key).and_then(|o| {
            let def = private_def(o.methods(), method)?;
            Some((def, o.variables_opt().cloned()))
        }),
        Owner::Class(cid) => {
            if owner != ctx_owner {
                return false;
            }
            let c = interp.oo.class_of(interp.oo.name_of(cid));
            let Some(c) = c else {
                return false;
            };
            let Some(def) = private_def(&c.methods, method) else {
                return false;
            };
            Some((def, Some(Rc::clone(&c.variables))))
        }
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
    for c in walk {
        push_class_entry(interp, &c, method, include_private, hidden, forced, out);
    }
}

pub(super) fn build_chain(
    interp: &Interp,
    key: &str,
    method: &str,
    include_private: bool,
    ctx: Option<Owner>,
) -> Vec<ChainEntry> {
    let mut out: Vec<ChainEntry> = Vec::new();
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    let mut hidden: HashSet<String> = HashSet::default();
    let forced = forced_export_names(interp, key);
    let Some(obj) = interp.oo.obj_get(key) else {
        return out;
    };
    if let Some(ctx_owner) = ctx {
        match ctx_owner {
            Owner::Object => {
                prepend_private_entry(interp, key, method, Owner::Object, ctx_owner, &mut out);
            }
            Owner::Class(ctx_cid) => {
                let in_class = |classes: &[String]| {
                    classes
                        .iter()
                        .any(|c| interp.oo.lookup_name(c) == Some(ctx_cid))
                };
                let mut classes: Option<Vec<String>> = None;
                for m in obj.mixins() {
                    let chain = linearize(interp, m);
                    if in_class(&chain) {
                        classes = Some(chain);
                        break;
                    }
                }
                let classes =
                    classes.unwrap_or_else(|| linearize(interp, interp.oo.name_of(obj.class)));
                if in_class(&classes) {
                    prepend_private_entry(
                        interp,
                        key,
                        method,
                        Owner::Class(ctx_cid),
                        ctx_owner,
                        &mut out,
                    );
                }
            }
        }
    }
    let obj_hides = |m: &str| !include_private && obj.hidden().iter().any(|h| h == m);
    hidden.extend(obj.hidden().iter().filter(|_| !include_private).cloned());
    let base_hidden = hidden.clone();
    for m in obj.mixins() {
        let mut h = base_hidden.clone();
        push_class_walk(
            interp,
            m,
            method,
            include_private,
            &mut h,
            &forced,
            &mut out,
        );
    }
    hidden = base_hidden;
    if let Some((_, def)) = obj.methods().iter().find(|(n, _)| n == method) {
        let obj_private_ok =
            !def.private || (include_private && matches!(ctx, Some(Owner::Object)));
        if (def.exported || include_private) && obj_private_ok && !obj_hides(method) {
            out.push(ChainEntry::new(
                Owner::Object,
                def.clone(),
                method,
                obj.variables_opt().cloned(),
            ));
        }
    }
    push_class_walk(
        interp,
        interp.oo.name_of(obj.class),
        method,
        include_private,
        &mut hidden,
        &forced,
        &mut out,
    );
    out
}

fn full_walk_class(
    interp: &Interp,
    class: &str,
    hidden: &mut HashSet<String>,
    out: &mut Vec<(String, ChainEntry)>,
) {
    let Some(cls) = interp.oo.class_of(class) else {
        return;
    };
    for h in &cls.hidden {
        if !out.iter().any(|(n, _)| n == h) {
            hidden.insert(h.clone());
        }
    }
    for (name, def) in &cls.methods {
        if out.iter().any(|(n, _)| n == name) || hidden.contains(name) {
            continue;
        }
        let cid = interp
            .oo
            .lookup_name(class)
            .expect("linearized class interned");
        out.push((
            name.clone(),
            ChainEntry::new(
                Owner::Class(cid),
                def.clone(),
                name.clone(),
                Some(Rc::clone(&cls.variables)),
            ),
        ));
        hidden.remove(name);
    }
}

pub(super) fn full_walk(interp: &Interp, key: &str) -> Vec<(String, ChainEntry)> {
    let mut out: Vec<(String, ChainEntry)> = Vec::new();
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    let mut hidden: HashSet<String> = HashSet::default();
    let Some(obj) = interp.oo.obj_get(key) else {
        return out;
    };
    for m in obj.mixins() {
        for c in linearize(interp, m) {
            full_walk_class(interp, &c, &mut hidden, &mut out);
        }
    }
    for (name, def) in obj.methods() {
        if !out.iter().any(|(n, _)| n == name) {
            out.push((
                name.clone(),
                ChainEntry::new(
                    Owner::Object,
                    def.clone(),
                    name.clone(),
                    obj.variables_opt().cloned(),
                ),
            ));
        }
    }
    for c in linearize(interp, interp.oo.name_of(obj.class)) {
        let mixins = interp
            .oo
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
    let (list, epoch) = match owner {
        Owner::Object => {
            let o = interp.oo.obj_get(key)?;
            (o.private_variables(), o.epoch)
        }
        Owner::Class(cid) => {
            let cls = interp.oo.class_of(interp.oo.name_of(*cid))?;
            let epoch = interp.oo.objects.get(cid).map_or(0, |o| o.epoch);
            (&cls.private_variables[..], epoch)
        }
    };
    make_private_map(list, epoch)
}

pub(super) fn owner_variables<'a>(
    interp: &'a Interp,
    owner: &'a Owner,
    key: &str,
    // perf-lint:expect(PERF009, reason = "returns Rc identity for O(1) pointer-eq memo lookup")
) -> Option<&'a Rc<[String]>> {
    match owner {
        Owner::Object => interp.oo.obj_get(key).and_then(|o| o.variables_opt()),
        Owner::Class(cid) => interp
            .oo
            .class_of(interp.oo.name_of(*cid))
            .map(|c| &c.variables),
    }
}

pub(super) fn top_active(interp: &mut Interp) -> Option<ActiveMethod> {
    loop {
        let a = interp.oo.active.last()?;
        if interp.frames.len() > a.frame_depth
            || (a.virtual_frame && interp.frames.len() >= a.frame_depth)
        {
            return Some(a.clone());
        }
        interp.oo.active.pop();
    }
}

oo_fn_table! {
    pub(crate) fn method_context_live(interp: &Interp) -> bool { let len = interp.frames.len(); interp.oo.active.iter().rev().any(|a| len > a.frame_depth || (a.virtual_frame && len >= a.frame_depth)) }
}

pub(super) fn cleanup_active(interp: &mut Interp) {
    let len = interp.frames.len();
    while let Some(a) = interp.oo.active.last() {
        if a.frame_depth > len || (a.frame_depth == len && !a.virtual_frame) {
            interp.oo.active.pop();
        } else {
            break;
        }
    }
}

pub(super) fn render_or_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} or {last}", rest.join(", ")),
    }
}

pub(super) fn render_or_list_oxford(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [a, b] => format!("{a} or {b}"),
        [rest @ .., last] => format!("{}, or {last}", rest.join(", ")),
    }
}

oo_fn_table! {
    pub(super) fn render_words_oxford(list: &str) -> String { render_or_list_oxford(&list.split_whitespace().map(str::to_string).collect::<Vec<_>>()) }
}

pub(super) fn unknown_method_error(
    interp: &mut Interp,
    key: &str,
    method: &str,
    include_private: bool,
    ctx: Option<Owner>,
) -> Error {
    let hidden = interp
        .oo
        .obj_get(key)
        .map(|o| o.hidden().to_vec())
        .unwrap_or_default();
    let forced = forced_export_names(interp, key);
    let walk = full_walk(interp, key);
    let mut names: Vec<String> = Vec::new();
    for (name, entry) in &walk {
        let ctx_private = entry.def.private
            && match ctx {
                Some(Owner::Object) => matches!(entry.owner, Owner::Object),
                Some(Owner::Class(cid)) => matches!(entry.owner, Owner::Class(c2) if c2 == cid),
                None => false,
            };
        let visible = !hidden.contains(name)
            && (entry.def.exported
                || forced.contains(name)
                || (include_private && !entry.def.private)
                || ctx_private);
        if visible && !names.contains(name) {
            names.push(name.clone());
        }
    }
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
        return Error::Msg(format!(
            "object \"{}\" has no {}",
            key,
            if include_private {
                "methods"
            } else {
                "visible methods"
            }
        ));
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
