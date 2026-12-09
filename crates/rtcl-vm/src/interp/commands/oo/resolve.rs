//! TclOO name resolution, C3 linearisation, method chains, active-method
//! stack helpers, and unknown-method error formatting.

use super::*;

// ── namespace helpers ──────────────────────────────────────────────────

/// Ensure a namespace and its ancestors exist (local copy of the namespace
/// module's `ensure_namespace`, which is private).
/// Canonical candidates for an as-typed object name.
pub(super) fn object_key_candidates(interp: &Interp, typed: &str) -> Vec<String> {
    if typed.starts_with("::") {
        vec![normalise(typed)]
    } else {
        vec![qualify(lookup_ns(interp).as_str(), typed), format!("::{}", typed)]
    }
}

/// The namespace a command word is being resolved in: the current one — or,
/// for a `tailcall` target, the one its command was looked up in
/// ([`Interp::cmd_lookup_in`]).  tclsh resolves a command once; the
/// command then knows where it lives, however far the caller's namespace
/// is from that.  The OO dispatchers resolve their word a second time
/// (`my` for its object, the object commands for their key), and that
/// second resolution belongs to the first one's namespace.
#[inline]
pub(super) fn lookup_ns(interp: &Interp) -> String {
    interp
        .cmd_lookup_in
        .map(|id| interp.syms.borrow().get(id).to_string())
        .unwrap_or_else(|| interp.syms.borrow().get(interp.current_namespace).to_string())
}

/// Resolve an as-typed name to a canonical interned object/class `NameId` (`u32`).
pub(super) fn resolve_object_key_id(interp: &Interp, typed: &str) -> Option<u32> {
    if typed.starts_with("::") && !typed.contains(":::") {
        if let Some(id) = interp.oo.lookup_name(typed) {
            if interp.oo.objects.contains_key(&id) {
                return Some(id);
            }
        }
    }
    // X5（N11 修复）：通过命令表公共核解析对象身份，覆盖直接对象命令与
    // `namespace import` 导入的对象别名（`namespace import ::oo::class`）。
    {
        use crate::interp::commands::namespace::{origin_of, resolve_command_common, CmdFacet};
        if let Some((key, facet)) = resolve_command_common(interp, typed) {
            let target_key = match facet {
                CmdFacet::Object => Some(key),
                CmdFacet::Alias => origin_of(interp, &key),
                _ => None,
            };
            if let Some(obj_key) = target_key {
                if let Some(id) = interp.oo.lookup_name(&obj_key) {
                    if interp.oo.objects.contains_key(&id) {
                        return Some(id);
                    }
                }
            }
        }
    }
    let ns_id = interp.oo.lookup_name(lookup_ns(interp).as_str());
    let typed_id = interp.oo.lookup_name(typed);
    if let (Some(ns_id), Some(typed_id)) = (ns_id, typed_id) {
        let memo = interp.oo.caches.keys.borrow();
        if let Some(&(stamp, kid)) = memo.get(&(ns_id, typed_id)) {
            if stamp == interp.oo.mutation_ctr {
                return Some(kid);
            }
        }
    }
    let resolved: Option<u32> = (|| {
        for cand in object_key_candidates(interp, typed) {
            if let Some(id) = interp.oo.lookup_name(cand.as_str()) {
                if interp.oo.objects.contains_key(&id) {
                    return Some(id);
                }
            }
        }
        None
    })();
    if let (Some(res), Some(ns_id), Some(typed_id)) = (resolved, ns_id, typed_id) {
        let mut memo = interp.oo.caches.keys.borrow_mut();
        if memo.len() >= KEYS_CACHE_MAX && !memo.contains_key(&(ns_id, typed_id)) {
            memo.clear();
            interp.oo.caches.has_oo_ns_key.set(false);
        }
        if lookup_ns(interp) == "::oo" {
            interp.oo.caches.has_oo_ns_key.set(true);
        }
        memo.insert((ns_id, typed_id), (interp.oo.mutation_ctr, res));
    }
    resolved
}

/// Resolve an as-typed name to a canonical interned object/class key (`&str`,
/// borrowing `interp.oo.interner` with zero `Box::leak`).
pub(super) fn resolve_object_key<'a>(interp: &'a Interp, typed: &str) -> Option<&'a str> {
    let id = resolve_object_key_id(interp, typed)?;
    Some(interp.oo.name_of(id))
}

/// Does a command (builtin, proc, ensemble, alias or object) exist under
/// this canonical key?
pub(super) fn command_exists_any(interp: &Interp, canonical: &str) -> bool {
    if interp.cmd.entries.contains_key(canonical)
        || interp.aliases.contains_key(canonical)
    {
        return true;
    }
    if interp.oo.resolve_virtual_my_owner(canonical).is_some()
        || interp.oo.resolve_virtual_myclass_owner(canonical).is_some()
    {
        return true;
    }
    let bare = canonical.trim_start_matches(':');
    if !bare.contains("::") && bare != canonical {
        return interp.cmd.builtin_contains(bare) || interp.cmd.proc_contains(bare);
    }
    false
}

// ── C3 linearisation ───────────────────────────────────────────────────

pub(super) fn linearize(interp: &Interp, class: &str) -> Vec<String> {
// perf-lint:expect(PERF006, reason = "content-keyed cache with bounded eviction — interning keys into a non-evicting arena is an anti-pattern")
    let mut cache: HashMap<String, Vec<String>> = HashMap::default();
    lin_rec(interp, class, &mut cache, 0)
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
    // Superclasses only: TclOO prepends each class's mixins per class in
    // build_chain; folding mixins into the C3 merge can deadlock it.
    let parents: Vec<String> = match interp.oo.class_of(class) {
        Some(cls) => cls.superclasses.clone(),
        None => vec![],
    };
    let mut lists: Vec<Vec<String>> =
        parents.iter().map(|p| lin_rec(interp, p, cache, depth + 1)).collect();
    lists.push(parents.clone());

    let mut out = vec![class.to_string()];
    loop {
        // Pick the first head that appears in no tail.
        let mut picked: Option<String> = None;
        'outer: for list in &lists {
            if let Some(head) = list.first() {
                let in_tail = lists.iter().any(|l| l.iter().skip(1).any(|x| x == head));
                if !in_tail {
                    picked = Some(head.clone());
                    break 'outer;
                }
            }
        }
        if picked.is_none() {
            // Inconsistent C3 order (e.g. Tcl 9.1 delegate superclasses list
            // `::oo::object` ahead of superclass delegates): pick the first
            // remaining non-root head so ancestors are never silently dropped.
            picked = lists
                .iter()
                .filter_map(|l| l.first())
                .find(|h| h.as_str() != "::oo::object")
                .or_else(|| lists.iter().filter_map(|l| l.first()).next())
                .cloned();
        }
        match picked {
            Some(p) => {
                for list in lists.iter_mut() {
                    list.retain(|x| *x != p);
                }
                out.push(p);
            }
            None => break,
        }
    }
    cache.insert(class.to_string(), out.clone());
    out
}

// ── method chains ──────────────────────────────────────────────────────

/// 空记录旗标名单（tclOO ExportMethod 的 blank record 面，oo-20 机制
/// 映射）：`export` 非自有方法（核心私有 variable/varname/eval、继承
/// 名）在对象/类上装的 PUBLIC 旗标——链构建时**更具体实体先访问**，
/// 其旗标反转更深处（继承）实现的可见性。union 语义：链上任一 blank
/// PUBLIC 即强制可见（unexport-blank 走 hidden 单独裁决）。
pub(super) fn forced_export_names(interp: &Interp, key: &str) -> HashSet<String> {
    let mut forced: HashSet<String> = HashSet::default();
    if let Some(o) = interp.oo.obj_get(key) {
        forced.extend(o.exported_extra().iter().cloned());
        let mut classes: Vec<String> = Vec::new();
        for m in o.mixins() {
            classes.extend(linearize(interp, m));
        }
        classes.extend(linearize(interp, interp.oo.name_of(o.class)));
        for c in classes {
            if let Some(cl) = interp.oo.class_of(&c) {
                forced.extend(cl.exported_extra.iter().cloned());
            }
        }
    }
    forced
}

/// Push one class's method-table match, honouring the `hidden` set.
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
    let cls = match interp.oo.class_of(class) {
        Some(c) => c,
        None => return,
    };
    if cls.hidden.iter().any(|h| h == method) {
        hidden.insert(method.to_string());
    }
    if hidden.contains(method) {
        return;
    }
    if let Some((_, def)) = cls.methods.iter().find(|(n, _)| n == method) {
        let cid = interp.oo.lookup_name(class).expect("class interned");
        if (def.exported || forced.contains(method) || include_private)
            && !out.iter().any(|e| e.owner == Owner::Class(cid))
        {
            out.push(ChainEntry {
                vars: Some(Rc::clone(&cls.variables)),
                owner: Owner::Class(cid),
                def: def.clone(),
            });
            hidden.remove(method);
        }
    }
}

/// Build the resolution chain for `method` on object/class `key`.
/// First match wins; the whole chain is kept for `next`.
pub(super) fn build_chain(interp: &Interp, key: &str, method: &str, include_private: bool) -> Vec<ChainEntry> {
    let mut out: Vec<ChainEntry> = Vec::new();
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    let mut hidden: HashSet<String> = HashSet::default();
    let forced = forced_export_names(interp, key);

    if let Some(obj) = interp.oo.obj_get(key) {
        // `oo::objdefine o unexport m` makes the method private to the
        // object: an outside call does not find it, `my m` still does.
        // The object's list feeds the same set the class-level `unexport`
        // uses for the chain, and gates the object's own table too.
        let obj_hides = |m: &str| !include_private && obj.hidden().iter().any(|h| h == m);
        hidden.extend(obj.hidden().iter().filter(|_| !include_private).cloned());
        // tclsh 8.6.17 解析序（实测钉形）：**对象 mixin 先于对象自有
        // 方法**，再类链——`oo::objdefine o method m` 与 mixin 同名时
        // mixin 的 m 先跑，其 `next` 落到对象自有方法（随后类链）。
        // 类对象与普通实例共用同一实体模型，沿其元类 `obj.class` 展开。
        for m in obj.mixins() {
            for c in linearize(interp, m) {
                push_class_entry(interp, &c, method, include_private, &mut hidden, &forced, &mut out);
            }
        }
        if let Some((_, def)) = obj.methods().iter().find(|(n, _)| n == method) {
            if (def.exported || include_private) && !obj_hides(method) {
                out.push(ChainEntry {
                    vars: obj.variables_opt().cloned(),
                    owner: Owner::Object,
                    def: def.clone(),
                });
            }
        }
        for c in linearize(interp, interp.oo.name_of(obj.class)) {
            let mixins = interp.oo.class_of(&c).map(|x| x.mixins.clone()).unwrap_or_default();
            for mx in &mixins {
                for c2 in linearize(interp, mx) {
                    push_class_entry(interp, &c2, method, include_private, &mut hidden, &forced, &mut out);
                }
            }
            push_class_entry(interp, &c, method, include_private, &mut hidden, &forced, &mut out);
        }
    }
    out
}

/// All (name, entry) pairs reachable from `key`, in resolution order.
pub(super) fn full_walk(interp: &Interp, key: &str) -> Vec<(String, ChainEntry)> {
    let mut out: Vec<(String, ChainEntry)> = Vec::new();
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    let mut hidden: HashSet<String> = HashSet::default();

    macro_rules! take_class {
        ($class:expr) => {
            if let Some(cls) = interp.oo.class_of(&$class) {
                for h in &cls.hidden {
                    if !out.iter().any(|(n, _)| n == h) {
                        hidden.insert(h.clone());
                    }
                }
                for (name, def) in &cls.methods {
                    if !out.iter().any(|(n, _)| n == name) && !hidden.contains(name) {
                        out.push((name.clone(), ChainEntry {
                            vars: Some(Rc::clone(&cls.variables)),
                            owner: Owner::Class(interp.oo.lookup_name(&$class).expect("linearized class interned")),
                            def: def.clone(),
                        }));
                        hidden.remove(name);
                    }
                }
            }
        };
    }

    if let Some(obj) = interp.oo.obj_get(key) {
        for m in obj.mixins() {
            for c in linearize(interp, m) {
                take_class!(c);
            }
        }
        for (name, def) in obj.methods() {
            if !out.iter().any(|(n, _)| n == name) {
                out.push((name.clone(), ChainEntry {
                    vars: obj.variables_opt().cloned(),
                    owner: Owner::Object,
                    def: def.clone(),
                }));
            }
        }
        for c in linearize(interp, interp.oo.name_of(obj.class)) {
            let mixins = interp.oo.class_of(&c).map(|x| x.mixins.clone()).unwrap_or_default();
            for mx in &mixins {
                for c2 in linearize(interp, mx) {
                    take_class!(c2);
                }
            }
            take_class!(c);
        }
    }
    out
}

/// Owner-specific variable declarations for a chain entry.
pub(super) fn owner_variables<'a>(
    interp: &'a Interp,
    owner: &'a Owner,
    key: &str,
// perf-lint:expect(PERF009, reason = "returns Rc identity for O(1) pointer-eq memo lookup")
) -> Option<&'a Rc<[String]>> {
    match owner {
        Owner::Object => interp.oo.obj_get(key).and_then(|o| o.variables_opt()),
        Owner::Class(cid) => interp.oo.class_of(interp.oo.name_of(*cid)).map(|cls| &cls.variables),
    }
}

// ── active-method context ──────────────────────────────────────────────

/// Topmost live active-method entry (dropping stale ones).
pub(super) fn top_active(interp: &mut Interp) -> Option<ActiveMethod> {
    loop {
        let a = interp.oo.active.last()?;
        if interp.frames.len() > a.frame_depth {
            return Some(a.clone());
        }
        interp.oo.active.pop();
    }
}

pub(super) fn cleanup_active(interp: &mut Interp) {
    let len = interp.frames.len();
    while let Some(a) = interp.oo.active.last() {
        if a.frame_depth >= len {
            interp.oo.active.pop();
        } else {
            break;
        }
    }
}

// ── messages ───────────────────────────────────────────────────────────

pub(super) fn render_or_list(items: &[String]) -> String {
    match items.len() {
        0 => String::new(),
        1 => items[0].clone(),
        n => format!("{} or {}", items[..n - 1].join(", "), items[n - 1]),
    }
}

/// Tcl_GetIndexFromObj-style alternatives: an Oxford comma for 3+ items
/// (`a, b, or c`), no comma for 2.  TclOO's hand-built "unknown method"
/// list instead uses [`render_or_list`] (no Oxford comma).
pub(super) fn render_or_list_oxford(items: &[String]) -> String {
    match items.len() {
        0 => String::new(),
        1 => items[0].clone(),
        2 => format!("{} or {}", items[0], items[1]),
        n => format!("{}, or {}", items[..n - 1].join(", "), items[n - 1]),
    }
}

/// `unknown method "x": must be ...` — exported chain names + `destroy`,
/// with `new` suppressed on `::oo::class` itself.
///
/// `include_private`（`my` 分派）：清单是**私有视图**——链上全部方法名
/// （含 unexport / 对象级 hidden）、核心私有方法（`<cloned>`/`eval`/
/// `variable`/`varname`）与始终存在的 `unknown`（tclsh 8.6.17 实测：
/// `<cloned>, a, destroy, eval, own, unknown, variable or varname`，
/// 字节序排序）；外部调用只见导出方法 + destroy。
pub(super) fn unknown_method_error(
    interp: &mut Interp,
    key: &str,
    typed: &str,
    method: &str,
    include_private: bool,
) -> Error {
    let hidden: Vec<String> = interp
        .oo.obj_get(key)
        .map(|o| o.hidden().to_vec())
        .unwrap_or_default();
    let forced = forced_export_names(interp, key);
    let walk = full_walk(interp, key);
    let fw: Vec<String> = walk.iter().map(|(n, _)| n.clone()).collect();
    let mut names: Vec<String> = Vec::new();
    for (name, entry) in &walk {
        // 空记录旗标面（forced）：export 非自有方法反转继承实现的
        // 可见性（oo-20.3/20.6/20.13 的 export variable/varname 面）。
        let visible = (entry.def.exported || forced.contains(name)) && !hidden.contains(name);
        if (visible || include_private) && !names.contains(name) {
            names.push(name.clone());
        }
    }
    if include_private {
        // 核心私有方法与全部链名已由上面的 include_private 分支收齐；
        // `unknown` 无实体也进清单（`my` 的转调兜底名）。
        names.push("unknown".to_string());
    } else if fw.iter().any(|n| n == "destroy") && !hidden.iter().any(|n| n == "destroy") {
        // destroy 的可见性与 full_walk 一致——类链 hidden（unexport
        // destroy）已在 walk 里排除，这里不能凭对象 hidden 无条件重推
        // （否则全隐藏判定永不触发——实测回归点）；对象级 hidden
        // （oo::objdefine o unexport destroy，oo-1.6）同样要排除——
        // tclOOBasic.c TclOOUnknownMethod：可见方法集为空时的消息裁决。
        names.push("destroy".to_string());
    }
    if key == "::oo::class" {
        names.retain(|n| n != "new");
    }
    names.sort();
    names.dedup();
    // D-41⑥：全部可见方法被隐藏（如 unexport destroy）时的消息
    // （tclOOBasic.c "Special message when there are no visible methods
    // at all"：public 调用 = "has no visible methods"，private（my）
    // 调用 = "has no methods"）。键用 canonical（tclsh ::o）。
    if names.is_empty() {
        return Error::Msg(format!(
            "object \"{}\" has no {}",
            key,
            if include_private { "methods" } else { "visible methods" }
        ));
    }
    let _ = typed;
    // tclsh's core `unknown` method raises this error with that code —
    // for an object command and for `my` alike, the name as typed.
    crate::interp::commands::list::set_error_code(interp, &format!("TCL LOOKUP METHOD {}", method));
    Error::Msg(format!(
        "unknown method \"{}\": must be {}",
        method,
        render_or_list(&names)
    ))
}

