//! TclOO name resolution, C3 linearisation, method chains, active-method
//! stack helpers, and unknown-method error formatting.

use super::*;
use crate::interp::error_code as ec;

// ── namespace helpers ──────────────────────────────────────────────────

/// Ensure a namespace and its ancestors exist (local copy of the namespace
/// module's `ensure_namespace`, which is private).
/// Candidate keys for `typed` resolved in namespace `ns`: relative first,
/// then the global fallback (tclsh command lookup order).
pub(super) fn object_key_candidates_in(ns: &str, typed: &str) -> Vec<String> {
    if typed.starts_with("::") {
        vec![normalise(typed)]
    } else {
        vec![qualify(ns, typed), format!("::{}", typed)]
    }
}

/// TIP 500 private-variable snapshot for one owner (chain-build cold path).
pub(super) fn make_private_map(list: &[String], epoch: usize) -> Option<Rc<[(String, usize)]>> {
    if list.is_empty() {
        None
    } else {
        Some(Rc::from(
            list.iter().map(|n| (n.clone(), epoch)).collect::<Vec<_>>(),
        ))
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
        .unwrap_or_else(|| {
            interp
                .syms
                .borrow()
                .get(interp.current_namespace)
                .to_string()
        })
}

/// Resolve an as-typed name to a canonical interned object/class `NameId` (`u32`).
pub(super) fn resolve_object_key_id(interp: &Interp, typed: &str) -> Option<u32> {
    resolve_object_key_id_in(interp, &lookup_ns(interp), typed)
}

/// Resolve `typed` in an explicit namespace context (`GetClassInOuterContext`
/// 等：解析语境的 ns 由调用方给出，而非当前 ns)。
pub(super) fn resolve_object_key_id_in(interp: &Interp, ns: &str, typed: &str) -> Option<u32> {
    if typed.starts_with("::") && !typed.contains(":::") {
        if let Some(id) = interp.oo.lookup_name(typed) {
            if interp.oo.objects.contains_key(&id) {
                return Some(id);
            }
        }
    }
    // X5（N11 修复）：通过命令表公共核解析对象身份，覆盖直接对象命令与
    // `namespace import` 导入的对象别名（`namespace import ::oo::class`）。
    // 命令表解析按当前查找 ns 进行——仅在与目标解析语境一致时使用，
    // 否则外层语境（GetClassInOuterContext）会被当前 ns 的全局回退
    // 抢先（oo-34.10：::516b vs ::516test::516b）。
    if lookup_ns(interp) == ns {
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
    let resolved: Option<u32> = (|| {
        for cand in object_key_candidates_in(ns, typed) {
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
        if ns == "::oo" {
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
    if interp.cmd.entries.contains_key(canonical) || interp.aliases.contains_key(canonical) {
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
    let mut lists: Vec<Vec<String>> = parents
        .iter()
        .map(|p| lin_rec(interp, p, cache, depth + 1))
        .collect();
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

/// tclOOCall.c AddSimpleClassChainToCallContext 的类访问序（oo-14.6/7/8
/// 机制映射）：每类 **mixins 先序**（递归全链——mixin 的 mixin 参与），
/// 本类自有，superclasses 递归。方法链与 filter 名收集共用（oracle 的
/// 方法链不走 C3——本走序 + AddMethodToCallChain 的「同实现条目尽可能
/// 晚」移尾律合成；单继承两者同形）。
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

/// AddClassFiltersToCallContext 的 filter 名收集序（oo-14.3/5/7 机制
/// 映射）：每类 mixins 先序递归 → 本类 filters → superclasses 尾递归；
/// 调用方以名字集去重（doneFilters 的 isNew 律——同名 filter 只解析
/// 一次，实现条目由全链展开给出）。条目 = (filter 名, 声明类键)——
/// 声明类 = filterDeclarer（`self filter` 的报告语境）。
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
    // 类级 unexport/hidden 只约束**公开**视图；`my` 私有视图仍可
    // 取到被隐藏的继承实现（oo-23.1：M unexport create new 后
    // `my new` 在 M 的方法内可用）。
    if !include_private {
        if cls.hidden.iter().any(|h| h == method) {
            hidden.insert(method.to_string());
        }
        if hidden.contains(method) {
            return;
        }
    }
    if let Some((_, def)) = cls.methods.iter().find(|(n, _)| n == method) {
        let cid = interp.oo.lookup_name(class).expect("class interned");
        // TIP 500：真私有记录**永不**走标准链（AddSimpleClassChain…
        // 的 !IS_PRIVATE 门）——只经语境先序面入链（AddPrivatesFrom…）。
        // 显式 export（对象/类空记录旗标 forced）把继承的核心方法转正，
        // 不再算 internal（oo-19.2 `objdefine inst export eval` 等）。
        let internal = !def.exported
            && !def.private
            && !forced.contains(method)
            && matches!(&def.kind, MethodKind::Builtin(b) if *b != "unknown");
        if !def.private && (def.exported || forced.contains(method) || include_private || internal)
        {
            // AddMethodToCallChain 的移尾律（oo-14.8 机制映射）：
            // "methods come as *late* in the call chain as possible"——
            // 同实现条目已在链上时，**既有条目移到链尾**（首次语义位
            // 次序重排，条目数不变），而非跳过。
            if let Some(pos) = out.iter().position(|e| e.owner == Owner::Class(cid)) {
                let e = out.remove(pos);
                out.push(e);
                return;
            }
            let private_map = make_private_map(
                &cls.private_variables,
                interp.oo.objects.get(&cid).map(|o| o.epoch).unwrap_or(0),
            );
            out.push(ChainEntry {
                vars: Some(Rc::clone(&cls.variables)),
                owner: Owner::Class(cid),
                def: def.clone(),
                name: method.to_string(),
                internal,
                private_vars: private_map,
                is_filter: false,
                filter_declarer: None,
            });
            hidden.remove(method);
        }
    }
}

/// Build the resolution chain for `method` on object/class `key`.
/// First match wins; the whole chain is kept for `next`. `ctx` = TIP 500
/// 私有调用语境（调用方声明 owner；None = 公用调用）。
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

    if let Some(obj) = interp.oo.obj_get(key) {
        // TIP 500 私有记录先序（tclOOCall.c 驱动序，oo-39 机制映射）：
        // ① 调用方对象 == 本对象 且对象自有表有真私有方法 → 先入链
        //（AddInstancePrivateToCallContext）；② mixin 类链 → 类链
        // （selfCls linearize 序）**走到语境类自身**（classPtr ==
        // contextCls）且其自有表有真私有方法 → 先入链并终止私有两遍
        //（AddPrivatesFromClassChainToCallContext 的 contextCls 恰点
        // 命中）。语境类不在链上则私有记录永不入链（可达性天然由
        // 走链承载）。语境臂对**公用调用**同样生效（oo-39.5 钉形：
        // $other x 从同类方法可调他对象私有方法——contextCls 不分
        // 公用/私有）。
        {
            if let Some(ctx_owner) = ctx {
                let ctx_id = match ctx_owner {
                    Owner::Object => interp.oo.lookup_name(key),
                    Owner::Class(cid) => Some(cid),
                };
                if let Some(ctx_id) = ctx_id {
                    let _ctx_name = interp.oo.name_of(ctx_id).to_string();
                    let prepend = |interp: &Interp, owner: Owner, out: &mut Vec<ChainEntry>| {
                        let tbl_ok = match owner {
                            Owner::Object => interp
                                .oo
                                .obj_get(key)
                                .and_then(|o| {
                                    o.methods().iter().find(|(n, d)| n == method && d.private)
                                })
                                .is_some(),
                            Owner::Class(cid) => {
                                let cn = interp.oo.name_of(cid);
                                let is_ctx = owner == ctx_owner;
                                is_ctx
                                    && interp
                                        .oo
                                        .class_of(cn)
                                        .and_then(|c| {
                                            c.methods.iter().find(|(n, d)| n == method && d.private)
                                        })
                                        .is_some_and(|_| true)
                            }
                        };
                        if !tbl_ok {
                            return false;
                        }
                        if out.iter().any(|e| e.owner == owner) {
                            return true;
                        }
                        let entry = match owner {
                            Owner::Object => interp.oo.obj_get(key).map(|o| ChainEntry {
                                vars: o.variables_opt().cloned(),
                                owner: Owner::Object,
                                name: method.to_string(),
                                internal: false,
                                private_vars: None,
                                def: o
                                    .methods()
                                    .iter()
                                    .find(|(n, _)| n == method)
                                    .expect("private presence checked")
                                    .1
                                    .clone(),
                                is_filter: false,
                                filter_declarer: None,
                            }),
                            Owner::Class(cid) => {
                                let cn = interp.oo.name_of(cid);
                                interp.oo.class_of(cn).map(|c| ChainEntry {
                                    vars: Some(Rc::clone(&c.variables)),
                                    owner: Owner::Class(cid),
                                    name: method.to_string(),
                                    internal: false,
                                    private_vars: None,
                                    def: c
                                        .methods
                                        .iter()
                                        .find(|(n, _)| n == method)
                                        .expect("private presence checked")
                                        .1
                                        .clone(),
                                    is_filter: false,
                                    filter_declarer: None,
                                })
                            }
                        };
                        match entry {
                            Some(e) => {
                                out.push(e);
                                true
                            }
                            None => false,
                        }
                    };
                    // ① 对象自有私有（AddInstancePrivateToCallContext）。
                    if matches!(ctx_owner, Owner::Object) {
                        prepend(interp, Owner::Object, &mut out);
                    }
                    // ② mixin 类链 → 类链走到语境类（privates 两遍的净序
                    // ：mixin 段在前）。
                    'privates: {
                        let ctx_cid = match ctx_owner {
                            Owner::Class(cid) => Some(cid),
                            Owner::Object => None,
                        };
                        let walk_chain = |classes: &[String], out: &mut Vec<ChainEntry>| -> bool {
                            for c in classes {
                                if let Some(cid) = interp.oo.lookup_name(c) {
                                    if Some(cid) == ctx_cid {
                                        return prepend(interp, Owner::Class(cid), out);
                                    }
                                }
                            }
                            false
                        };
                        for m in obj.mixins() {
                            if ctx_cid.is_some() && walk_chain(&linearize(interp, m), &mut out) {
                                break 'privates;
                            }
                        }
                        if ctx_cid.is_some() {
                            let cls_chain = linearize(interp, interp.oo.name_of(obj.class));
                            walk_chain(&cls_chain, &mut out);
                        }
                    }
                }
            }
        }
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
        // 类链访问序 = AddSimpleClassChainToCallContext 递归（mixins
        // 先序全链 → 本类 → superclasses；oo-14.6 的 mixin-of-mixin
        // 参与面）——非 C3（oracle 方法链无 C3；菱形由移尾律重排）。
        // 类级 unexport/hidden 只在**该 mixin 组内**遮蔽其继承面；组间
        // 不泄漏（oo-23.1 `self mixin SELF`：SELF 的 unexport create/new
        // 不应遮蔽随后 selfCls ::oo::class 的实现）。对象级 hidden 保留
        // 贯穿（对象 unexport 继承名对全链生效）。
        let base_hidden = hidden.clone();
        for m in obj.mixins() {
            hidden = base_hidden.clone();
            let mut walk: Vec<String> = Vec::new();
            class_walk_order(interp, m, 0, &mut walk);
            for c in walk {
                push_class_entry(
                    interp,
                    &c,
                    method,
                    include_private,
                    &mut hidden,
                    &forced,
                    &mut out,
                );
            }
        }
        hidden = base_hidden;
        if let Some((_, def)) = obj.methods().iter().find(|(n, _)| n == method) {
            // 对象自有**真私有**方法仅 AddInstancePrivateToCallContext
            // 语境（调用方对象 == 本对象）可见（oo-39.4 钉形：clsA 的
            // act 里 my step 不见 obj 私有 step，obj 自有 act 才见）。
            let obj_private_ok =
                !def.private || (include_private && matches!(ctx, Some(Owner::Object)));
            if (def.exported || include_private) && obj_private_ok && !obj_hides(method) {
                out.push(ChainEntry {
                    vars: obj.variables_opt().cloned(),
                    owner: Owner::Object,
                    def: def.clone(),
                    name: method.to_string(),
                    internal: false,
                    private_vars: None,
                    is_filter: false,
                    filter_declarer: None,
                });
            }
        }
        let mut walk: Vec<String> = Vec::new();
        class_walk_order(interp, interp.oo.name_of(obj.class), 0, &mut walk);
        for c in walk {
            push_class_entry(
                interp,
                &c,
                method,
                include_private,
                &mut hidden,
                &forced,
                &mut out,
            );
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
                        out.push((
                            name.clone(),
                            ChainEntry {
                                vars: Some(Rc::clone(&cls.variables)),
                                owner: Owner::Class(
                                    interp
                                        .oo
                                        .lookup_name(&$class)
                                        .expect("linearized class interned"),
                                ),
                                def: def.clone(),
                                name: name.clone(),
                                internal: false,
                                private_vars: None,
                                is_filter: false,
                                filter_declarer: None,
                            },
                        ));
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
                out.push((
                    name.clone(),
                    ChainEntry {
                        vars: obj.variables_opt().cloned(),
                        owner: Owner::Object,
                        def: def.clone(),
                        name: name.clone(),
                        internal: false,
                        private_vars: None,
                        is_filter: false,
                        filter_declarer: None,
                    },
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
                    take_class!(c2);
                }
            }
            take_class!(c);
        }
    }
    out
}

/// Owner-specific variable declarations for a chain entry.
/// TIP 500 private-variable snapshot for a non-chain caller (fallback;
/// rebuilt per call — chain entries hand their prebuilt `Rc` instead).
pub(super) fn owner_private_variables(
    interp: &Interp,
    owner: &Owner,
    key: &str,
) -> Option<Rc<[(String, usize)]>> {
    match owner {
        Owner::Object => interp
            .oo
            .obj_get(key)
            .and_then(|o| make_private_map(o.private_variables(), o.epoch)),
        Owner::Class(cid) => {
            let cn = interp.oo.name_of(*cid);
            interp.oo.class_of(cn).and_then(|cls| {
                make_private_map(
                    &cls.private_variables,
                    interp.oo.objects.get(cid).map(|o| o.epoch).unwrap_or(0),
                )
            })
        }
    }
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
            .map(|cls| &cls.variables),
    }
}

// ── active-method context ──────────────────────────────────────────────

/// Topmost live active-method entry (dropping stale ones).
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

/// Is there a live OO method context for the current frame stack (without
/// consuming stale entries)? Used by the lexical helper-command fallback
/// (`next`/`self`/... after the object namespace is gone).
pub(crate) fn method_context_live(interp: &Interp) -> bool {
    let len = interp.frames.len();
    interp
        .oo
        .active
        .iter()
        .rev()
        .any(|a| len > a.frame_depth || (a.virtual_frame && len >= a.frame_depth))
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
    ctx: Option<Owner>,
) -> Error {
    let hidden: Vec<String> = interp
        .oo
        .obj_get(key)
        .map(|o| o.hidden().to_vec())
        .unwrap_or_default();
    let forced = forced_export_names(interp, key);
    let walk = full_walk(interp, key);
    let fw: Vec<String> = walk.iter().map(|(n, _)| n.clone()).collect();
    // TIP 500 清单语境（TclOOGetSortedMethodList 的 contextObj/contextCls
    // 面，oo-39.5/6/7/9/10 机制映射）：**私有**记录只在语境可达时入列
    // ——语境 = 调用方声明类（在 key 的类链/mixin 链上）或调用方对象
    // （== key），且入列的是**语境自身表**的私有名（祖先私有不入，
    // 39.9/39.10 钉形：cls2 语境不列 cls 的私有 x）。语境可达时私有名
    // 对**公用调用**同样入列（39.6：$other y 的 must-be 含私有 x）。
    let _ctx_reachable = match ctx {
        None => false,
        Some(Owner::Object) => true,
        Some(Owner::Class(cid)) => {
            let cn = interp.oo.name_of(cid).to_string();
            let mut classes: Vec<String> = Vec::new();
            if let Some(o) = interp.oo.obj_get(key) {
                for m in o.mixins() {
                    classes.extend(linearize(interp, m));
                }
                classes.extend(linearize(interp, interp.oo.name_of(o.class)));
            }
            classes.iter().any(|c| c == &cn)
        }
    };
    let mut names: Vec<String> = Vec::new();
    for (name, entry) in &walk {
        // 空记录旗标面（forced）：export 非自有方法反转继承实现的
        // 可见性（oo-20.3/20.6/20.13 的 export variable/varname 面）。
        let ctx_private = entry.def.private
            && match ctx {
                Some(Owner::Object) => matches!(entry.owner, Owner::Object),
                Some(Owner::Class(cid)) => matches!(entry.owner, Owner::Class(c2) if c2 == cid),
                None => false,
            };
        let visible = (entry.def.exported || forced.contains(name)) && !hidden.contains(name);
        if ((visible || (include_private && !entry.def.private) || ctx_private)
            && !hidden.contains(name))
            && !names.contains(name)
        {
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
            if include_private {
                "methods"
            } else {
                "visible methods"
            }
        ));
    }
    let _ = typed;
    // tclsh's core `unknown` method raises this error with that code —
    // for an object command and for `my` alike, the name as typed.
    crate::interp::commands::list::set_error_code(interp, &ec::lookup_method(&method));
    Error::Msg(format!(
        "unknown method \"{}\": must be {}",
        method,
        render_or_list(&names)
    ))
}
