//! TclOO introspection: `info object`, `info class`, `::oo::InfoObject`,
//! and `::oo::InfoClass`.

use super::*;
use crate::interp::error_code as ec;

/// `::oo::InfoClass` — direct alias of `info class` with the invoked name
/// as the usage prefix (oracle ic2/a6).
pub(super) extern "Rust" fn cmd_oo_infoclass(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let mut sub: Vec<Value> = vec![args[0].clone(), Value::from_str("class")];
    sub.extend_from_slice(&args[1..]);
    info_class(interp, &sub, &args[0].as_str().to_string())
}

/// `::oo::InfoClass::<sub>` — delegation to the info-class machinery with
/// the invoked name as the usage prefix (oracle a5/a6/a7).
pub(super) extern "Rust" fn cmd_oo_infoclass_sub(
    interp: &mut Interp,
    args: &[Value],
) -> Result<Value> {
    let key = args[0].as_str();
    let word = interp
        .oo
        .slot_words
        .get(key)
        .map(|w| w.to_string())
        .unwrap_or_else(|| key.rsplit("::").next().unwrap_or(key).to_string());
    let mut sub: Vec<Value> = vec![
        args[0].clone(),
        Value::from_str("class"),
        Value::from_str(word.as_str()),
    ];
    sub.extend_from_slice(&args[1..]);
    info_class(interp, &sub, &args[0].as_str().to_string())
}

/// `::oo::InfoObject` — see [`cmd_oo_infoclass`].
pub(super) extern "Rust" fn cmd_oo_infoobject(
    interp: &mut Interp,
    args: &[Value],
) -> Result<Value> {
    let mut sub: Vec<Value> = vec![args[0].clone(), Value::from_str("object")];
    sub.extend_from_slice(&args[1..]);
    info_object(interp, &sub, &args[0].as_str().to_string())
}

/// `::oo::InfoObject::<sub>` — see [`cmd_oo_infoclass_sub`].
pub(super) extern "Rust" fn cmd_oo_infoobject_sub(
    interp: &mut Interp,
    args: &[Value],
) -> Result<Value> {
    let key = args[0].as_str();
    let word = interp
        .oo
        .slot_words
        .get(key)
        .map(|w| w.to_string())
        .unwrap_or_else(|| key.rsplit("::").next().unwrap_or(key).to_string());
    let mut sub: Vec<Value> = vec![
        args[0].clone(),
        Value::from_str("object"),
        Value::from_str(word.as_str()),
    ];
    sub.extend_from_slice(&args[1..]);
    info_object(interp, &sub, &args[0].as_str().to_string())
}

/// `::oo::DelegateName class` (Tcl 9.1): returns the canonical delegate class
/// command name (`<class_ns>:: oo ::delegate`) for `class`.
pub(super) extern "Rust" fn cmd_oo_delegate_name(
    interp: &mut Interp,
    args: &[Value],
) -> Result<Value> {
    if args.len() != 2 {
        return Err(Error::wrong_args_with_usage(
            "oo::DelegateName",
            2,
            args.len(),
            "class",
        ));
    }
    let key = resolve_class_arg(interp, args[1].as_str())?;
    Ok(Value::from_str(&format!(
        "{}:: oo ::delegate",
        object_ns_of(interp, &key)
    )))
}

// ── info object / info class ───────────────────────────────────────────

pub(super) const OBJECT_SUBCMDS: &[&str] = &[
    "call",
    "class",
    "creationid",
    "definition",
    "filters",
    "forward",
    "isa",
    "methods",
    "methodtype",
    "mixins",
    "namespace",
    "properties",
    "variables",
    "vars",
];

pub(super) const CLASS_SUBCMDS: &[&str] = &[
    "call",
    "constructor",
    "definition",
    "definitionnamespace",
    "destructor",
    "filters",
    "forward",
    "instances",
    "methods",
    "methodtype",
    "mixins",
    "properties",
    "subclasses",
    "superclasses",
    "variables",
];

pub(crate) extern "Rust" fn cmd_info_entry(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() >= 2 {
        match args[1].as_str() {
            "object" | "o" | "ob" | "obj" | "obje" | "objec" => {
                return info_object(interp, args, "info object")
            }
            "class" => return info_class(interp, args, "info class"),
            _ => {}
        }
    }
    misc::cmd_info(interp, args)
}

pub(super) fn unknown_sub_error(word: &str, list: &[&str]) -> Error {
    Error::Msg(format!(
        "unknown or ambiguous subcommand \"{}\": must be {}",
        word,
        render_or_list_oxford(&list.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    ))
}

pub(super) fn resolve_object_arg(
    interp: &mut Interp,
    typed: &str,
) -> std::result::Result<String, Error> {
    resolve_object_key(interp, typed)
        .map(|k| k.to_string())
        .ok_or_else(|| does_not_refer!(interp, true, typed))
}

/// 对象/类的 creation epoch（`info object creationid`）。0 只会出现在
/// 非法键上——调用方先做对象解析。
pub(super) fn object_epoch(interp: &Interp, key: &str) -> usize {
    interp.oo.obj_get(key).map(|o| o.epoch).unwrap_or(0)
}

pub(super) fn methods_listing(interp: &Interp, key: &str, all: bool, private: bool) -> Value {
    // InfoObjectMethodsCmd 机制映射（2026-12-10）：非 -all = 对象自有
    // 表（legacy 匹配：default = (flags & TRUE_PRIVATE) == PUBLIC，
    // -private = == 0 即非真私有——bug 36e5517a6850）；-all =
    // TclOOGetSortedMethodList（qsort 序 + 空记录遮蔽面，见
    // walk_visible）。
    if !all {
        // 自有方法清单 = Tcl 哈希序（tcl_order 重放——W-methods "zz
        // aa"、oo21 sl1 钉形）。重放键集 = **全自有表**（含 scope-0
        // 内部名与 hidden 空记录——真实表的桶布局由全键决定，6 键子集
        // 重放会错 sl1 的 -append 段序）。过滤按 legacy 匹配：
        // default = 导出且非真私有；-private = 非真私有（含 scope-0，
        // bug 36e5517a6850）；空记录（hidden 名，type2Ptr 空）不列。
        let (replay, _vis): (Vec<(String, bool, bool)>, Vec<String>) = match interp.oo.obj_get(key)
        {
            Some(o) => {
                let mut replay: Vec<(String, bool, bool)> = o
                    .methods()
                    .iter()
                    .map(|(n, d)| (n.clone(), d.exported, d.private))
                    .collect();
                let mut vis: Vec<String> = o.methods().iter().map(|(n, _)| n.clone()).collect();
                for h in o.hidden() {
                    replay.push((h.clone(), false, false));
                }
                vis.extend(o.hidden().iter().cloned());
                (replay, vis)
            }
            None => (Vec::new(), Vec::new()),
        };
        let mut names: Vec<String> = Vec::new();
        for name in crate::interp::tclhash::tcl_order(replay.iter().map(|(n, _, _)| n.as_str())) {
            let name = name.to_string();
            let Some((_, exported, def_private)) = replay
                .iter()
                .find(|(n, _, _)| n == &name)
                .map(|(_, e, p)| ((), *e, *p))
            else {
                continue;
            };
            if !def_private && (exported || private) && !names.contains(&name) {
                names.push(name);
            }
        }
        return Value::from_list(&names.iter().map(|n| Value::from_str(n)).collect::<Vec<_>>());
    }
    let mut names: Vec<String> = Vec::new();
    let forced = forced_export_names(interp, key);
    for (name, entry, masked) in walk_visible(interp, key) {
        // -all（flag=PUBLIC）：遮蔽名跳过（空记录 NO_IMPLEMENTATION 位
        // 对公用清单保持——更深实现不清除）；导出面 = 自有导出或
        // exported_extra 空记录 PUBLIC 旗标（oo-20 机制映射）。
        // -all -private（flag=0）：全部非真私有实现名（遮蔽被更深的
        // 实现清除——oo34 sc4/sc5 钉形）。
        if masked && !private {
            continue;
        }
        if entry.def.private {
            continue;
        }
        if !private && !entry.def.exported && !forced.contains(&name) {
            continue;
        }
        if !names.contains(&name) {
            names.push(name);
        }
    }
    // -all = qsort 序（TclOOGetSortedMethodList）。
    names.sort();
    names.dedup();
    Value::from_list(&names.iter().map(|n| Value::from_str(n)).collect::<Vec<_>>())
}

/// `-scope public|unexported|private` 清单面（Tcl 9.1 TIP 500，
/// oo-39.12 机制映射）：按 MethodDef 的 exported/private 位三分。
/// `-scope` 可与 `-all` 组合（缺省 scope=public）；`-scope` 缺值 →
/// `missing option for -scope`，坏值 → `bad scope "x": must be
/// private, public, or unexported`（oracle 实测 2026-12-09）。
pub(super) fn methods_scope(interp: &Interp, key: &str, all: bool, scope: &str) -> Value {
    // InfoObjectMethodsCmd 机制映射：-scope 强制 recurse=false（-all
    // 被忽略）——**自有表**精确 scope 匹配（(flags & SCOPE_FLAGS) ==
    // flag；type2Ptr 空记录不列）。
    let _ = all;
    let mut names: Vec<String> = Vec::new();
    let table: Vec<(String, bool, bool)> = interp
        .oo
        .obj_get(key)
        .map(|o| {
            o.methods()
                .iter()
                .map(|(n, d)| (n.clone(), d.exported, d.private))
                .collect()
        })
        .unwrap_or_default();
    for (name, exported, private) in table {
        let take = match scope {
            "public" => exported && !private,
            "unexported" => !exported && !private,
            _ => private,
        };
        if take && !names.contains(&name) {
            names.push(name);
        }
    }
    let ordered = crate::interp::tclhash::tcl_order(names.iter().map(|n| n.as_str()))
        .into_iter()
        .map(|n| n.to_string())
        .collect::<Vec<_>>();
    Value::from_list(
        &ordered
            .iter()
            .map(|n| Value::from_str(n))
            .collect::<Vec<_>>(),
    )
}

/// 类侧 `-scope` 清单（TIP 500）。
pub(super) fn class_methods_scope(interp: &Interp, key: &str, all: bool, scope: &str) -> Value {
    // InfoClassMethodsCmd 机制映射：-scope 强制 recurse=false——自有
    // classMethods 精确匹配。
    let _ = all;
    let mut names: Vec<String> = Vec::new();
    if let Some(cl) = interp.oo.class_of(key) {
        for (name, d) in &cl.methods {
            let take = match scope {
                "public" => d.exported && !d.private,
                "unexported" => !d.exported && !d.private,
                _ => d.private,
            };
            if take && !names.contains(name) {
                names.push(name.clone());
            }
        }
    }
    let ordered = crate::interp::tclhash::tcl_order(names.iter().map(|n| n.as_str()))
        .into_iter()
        .map(|n| n.to_string())
        .collect::<Vec<_>>();
    Value::from_list(
        &ordered
            .iter()
            .map(|n| Value::from_str(n))
            .collect::<Vec<_>>(),
    )
}

/// Instance-method names of a class (own, or the full chain with `-all`).
pub(super) fn class_methods_listing(
    interp: &Interp,
    key: &str,
    all: bool,
    private: bool,
    local_private: bool,
) -> Value {
    // InfoClassMethodsCmd 机制映射（2026-12-10）：-localprivate = flag
    // PRIVATE_METHOD（Itcl 位，rtcl 方法模型无此面——恒空清单，oracle
    // 同形）；非 -all = 自有 classMethods（legacy 匹配，哈希序）；-all
    // = TclOOGetSortedClassMethodList（qsort 序 + 空记录遮蔽面）。
    let mut names: Vec<String> = Vec::new();
    if local_private {
        // Itcl 私有（PRIVATE_METHOD 位）在 rtcl 无建模面 → 空。
        return Value::from_list(&[]);
    }
    if !all {
        // 哈希序重放 = 全自有 classMethods 键集（含 scope-0 内部名与
        // hidden 空记录；oo21 sl1 钉形）。legacy 过滤同对象侧。
        let (replay, vis): (Vec<(String, bool, bool)>, Vec<String>) = match interp.oo.class_of(key)
        {
            Some(cl) => {
                let mut replay: Vec<(String, bool, bool)> = cl
                    .methods
                    .iter()
                    .map(|(n, d)| (n.clone(), d.exported, d.private))
                    .collect();
                let mut vis: Vec<String> = cl.methods.iter().map(|(n, _)| n.clone()).collect();
                for h in &cl.hidden {
                    replay.push((h.clone(), false, false));
                }
                vis.extend(cl.hidden.iter().cloned());
                (replay, vis)
            }
            None => (Vec::new(), Vec::new()),
        };
        let mut names: Vec<String> = Vec::new();
        for name in crate::interp::tclhash::tcl_order(replay.iter().map(|(n, _, _)| n.as_str())) {
            let name = name.to_string();
            let Some((_, exported, def_private)) = replay
                .iter()
                .find(|(n, _, _)| n == &name)
                .map(|(_, e, p)| ((), *e, *p))
            else {
                continue;
            };
            let _ = &vis;
            if !def_private && (exported || private) && !names.contains(&name) {
                names.push(name);
            }
        }
        return Value::from_list(&names.iter().map(|n| Value::from_str(n)).collect::<Vec<_>>());
    }
    // -all：类链（含逐类 mixin）walk_visible 同款遮蔽律——hidden（
    // unexport 继承实现 = blank record）遮蔽公用清单的更深层实现；
    // flag=0（-all -private）时遮蔽被更深的实现清除（oo34 sc4 钉形：
    // Slot -all -private 含 destroy）。
    let forced = forced_export_names(interp, key);
    for (name, entry, masked) in class_walk_visible(interp, key) {
        if masked && !private {
            continue;
        }
        if entry.def.private {
            continue;
        }
        if !private && !entry.def.exported && !forced.contains(&name) {
            continue;
        }
        if !names.contains(&name) {
            names.push(name.clone());
        }
    }
    names.sort();
    names.dedup();
    Value::from_list(&names.iter().map(|n| Value::from_str(n)).collect::<Vec<_>>())
}

/// `-all` 清单的统一 walk（TclOOGetSortedMethodList 的 names 表机制，
/// oo34 探针矩阵单源）：most-derived 先行，逐类 mixin 先于类自身；每
/// 条目附 `masked` = walk 序上更早出现的 hidden（blank record）遮蔽位
/// ——公用清单（flag=PUBLIC）跳过遮蔽名，flag=0（-all -private）清除
///（NO_IMPLEMENTATION 位被更深实现复位）。真私有记录不入表
///（AddStandardMethodName 的 !IS_PRIVATE 门）。
pub(super) fn walk_visible(interp: &Interp, key: &str) -> Vec<(String, ChainEntry, bool)> {
    let mut out: Vec<(String, ChainEntry, bool)> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut masked: Vec<String> = Vec::new();
    if let Some(obj) = interp.oo.obj_get(key) {
        // 对象级 hidden（unexport 非自有名 = blank record）先注册。
        for h in obj.hidden() {
            if !masked.contains(h) {
                masked.push(h.clone());
            }
        }
        for (name, def) in obj.methods() {
            if def.private || seen.iter().any(|s| s == name) {
                continue;
            }
            seen.push(name.clone());
            out.push((
                name.clone(),
                ChainEntry {
                    owner: Owner::Object,
                    def: def.clone(),
                    name: name.clone(),
                    internal: false,
                    private_vars: None,
                    vars: obj.variables_opt().cloned(),
                    is_filter: false,
                    filter_declarer: None,
                },
                masked.iter().any(|m| m == name),
            ));
        }
        for m in obj.mixins() {
            class_walk_push(interp, m, &mut masked, &mut seen, &mut out);
        }
        let cls = interp.oo.name_of(obj.class).to_string();
        class_walk_push(interp, &cls, &mut masked, &mut seen, &mut out);
    }
    out
}

/// 类链段（walk_visible 与 class_walk_visible 共用）：linearize 序 +
/// 逐类 mixin 先行（AddClassMethodNames 的 mixin 位）；真私有记录不
/// 入表（AddStandardMethodName 的 !IS_PRIVATE 门）。
fn class_walk_push(
    interp: &Interp,
    class: &str,
    masked: &mut Vec<String>,
    seen: &mut Vec<String>,
    out: &mut Vec<(String, ChainEntry, bool)>,
) {
    for c in linearize(interp, class) {
        let Some(cls) = interp.oo.class_of(&c) else {
            continue;
        };
        let cid = interp
            .oo
            .lookup_name(&c)
            .expect("linearized class interned");
        for h in &cls.hidden {
            if !masked.contains(h) {
                masked.push(h.clone());
            }
        }
        for mx in &cls.mixins {
            for c2 in linearize(interp, mx) {
                if let Some(mcls) = interp.oo.class_of(&c2) {
                    let m2 = interp.oo.lookup_name(&c2).expect("mixin class interned");
                    for h in &mcls.hidden {
                        if !masked.contains(h) {
                            masked.push(h.clone());
                        }
                    }
                    for (name, def) in &mcls.methods {
                        if def.private || seen.iter().any(|s| s == name) {
                            continue;
                        }
                        seen.push(name.clone());
                        out.push((
                            name.clone(),
                            ChainEntry {
                                owner: Owner::Class(m2),
                                def: def.clone(),
                                name: name.clone(),
                                internal: false,
                                private_vars: None,
                                vars: Some(Rc::clone(&mcls.variables)),
                                is_filter: false,
                                filter_declarer: None,
                            },
                            masked.iter().any(|m| m == name),
                        ));
                    }
                }
            }
        }
        for (name, def) in &cls.methods {
            if def.private || seen.iter().any(|s| s == name) {
                continue;
            }
            seen.push(name.clone());
            out.push((
                name.clone(),
                ChainEntry {
                    owner: Owner::Class(cid),
                    def: def.clone(),
                    name: name.clone(),
                    internal: false,
                    private_vars: None,
                    vars: Some(Rc::clone(&cls.variables)),
                    is_filter: false,
                    filter_declarer: None,
                },
                masked.iter().any(|m| m == name),
            ));
        }
    }
}

/// 类侧 `-all` 清单 walk（TclOOGetSortedClassMethodList）。
pub(super) fn class_walk_visible(interp: &Interp, key: &str) -> Vec<(String, ChainEntry, bool)> {
    let mut out: Vec<(String, ChainEntry, bool)> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut masked: Vec<String> = Vec::new();
    class_walk_push(interp, key, &mut masked, &mut seen, &mut out);
    out
}

/// One `{call kind method owner kind}` element of an `info object call` /
/// `info class call` chain (tclsh 8.6 oo-call-1.x/2.x).  rtcl stores
/// `filter` declarations without executing them, but the descriptor still
/// lists them: each declared filter contributes a `filter` entry naming
/// the class that defines the filter method, followed by the `method`
/// entry for the method itself.  A name with no exported definition falls
/// through to the `::oo::object` core `unknown` dispatcher, which tclsh
/// reports as owner `::oo::object` with kind `{core method: "unknown"}`;
/// likewise core dispatchers report `{core method: "destroy"}` &c.
pub(super) fn call_chain_item(kind: &str, name: &str, owner: &str, detail: &str) -> Value {
    Value::from_list(&[
        Value::from_str(kind),
        Value::from_str(name),
        Value::from_str(owner),
        // tclsh appends the raw string (`core method: "destroy"`); the
        // braces seen in `puts` output are the enclosing list's quoting,
        // so they must NOT be part of the element value.
        Value::from_str(detail),
    ])
}

/// The 4th descriptor word for a chain entry: `method` for Tcl/forward
/// bodies, `core method: "B"` for a core behaviour B.
pub(super) fn call_entry_detail(interp: &Interp, def: &MethodDef) -> String {
    match &def.kind {
        MethodKind::Builtin(b) => format!("core method: \"{}\"", b),
        MethodKind::Slot(n) => format!("core method: {} slot", n),
        MethodKind::SlotAccessor { slot, which, .. } => {
            // methodtype 形用槽的**声明名**（SLOT("define::mixin",…)，
            // 无 ::oo:: 前缀——oo34 钉形 `core method: define::mixin
            // Getter`）。
            let decl = interp
                .oo
                .name_of(*slot)
                .strip_prefix("::oo::")
                .unwrap_or(interp.oo.name_of(*slot));
            format!(
                "core method: {} {}",
                decl,
                match *which {
                    SLOT_GETTER => "Getter",
                    SLOT_SETTER => "Setter",
                    _ => "Resolver",
                }
            )
        }
        _ => "method".to_string(),
    }
}

#[allow(dead_code)]
pub(super) fn call_unknown_item() -> Value {
    call_chain_item(
        "unknown",
        "unknown",
        "::oo::object",
        "core method: \"unknown\"",
    )
}

pub(super) fn owner_word<'a>(interp: &'a Interp, owner: &Owner) -> &'a str {
    match owner {
        Owner::Object => "object",
        Owner::Class(cid) => interp.oo.name_of(*cid),
    }
}

/// Instance-method chain of class `key` (`info class call`): the class's
/// own mixins, then the superclass chain with each class's mixins
/// interleaved — the walk instances use minus the per-object tables.
/// `unexport` hiding applies (an unexported name resolves to nothing).
/// `include_private` = 无限制视图（descriptor 的 filter/unknown 段——C
/// 走链 flags 无 PUBLIC 位：unexported 实现——含核心 unknown——照常
/// 入链；TIP500 真私有记录仍不入）。
pub(super) fn class_call_chain(
    interp: &Interp,
    key: &str,
    method: &str,
    include_private: bool,
) -> Vec<ChainEntry> {
    let mut out: Vec<ChainEntry> = Vec::new();
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    let mut hidden: HashSet<String> = HashSet::default();
    // 空记录旗标面（oo-20）：链上任一类的 export 空记录反转继承实现
    // 可见性——类侧调用链同律。
    let mut forced: HashSet<String> = HashSet::default();
    for c in linearize(interp, key) {
        if let Some(cl) = interp.oo.class_of(&c) {
            forced.extend(cl.exported_extra.iter().cloned());
        }
    }
    if let Some(cls) = interp.oo.class_of(key) {
        for m in &cls.mixins {
            for c in linearize(interp, m) {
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
    }
    for c in linearize(interp, key) {
        let mixins = interp
            .oo
            .class_of(&c)
            .map(|x| x.mixins.clone())
            .unwrap_or_default();
        for mx in &mixins {
            for c2 in linearize(interp, mx) {
                push_class_entry(
                    interp,
                    &c2,
                    method,
                    include_private,
                    &mut hidden,
                    &forced,
                    &mut out,
                );
            }
        }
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
    out
}

/// `filter` names that apply to method calls on `key`, in the order the
/// chain walks the declaring classes (declaration order within a class).
#[allow(dead_code)]
pub(super) fn call_filter_names(interp: &Interp, key: &str, class_instance: bool) -> Vec<String> {
    fn add_chain(interp: &Interp, class: &str, order: &mut Vec<String>) {
        for c in linearize(interp, class) {
            if !order.contains(&c) {
                order.push(c);
            }
        }
    }
    let mut order: Vec<String> = Vec::new();
    if class_instance {
        if let Some(cls) = interp.oo.class_of(key) {
            for m in &cls.mixins {
                add_chain(interp, m, &mut order);
            }
        }
        for c in linearize(interp, key) {
            for mx in interp
                .oo
                .class_of(&c)
                .map(|x| x.mixins.clone())
                .unwrap_or_default()
            {
                add_chain(interp, &mx, &mut order);
            }
            if !order.iter().any(|x| x == &c) {
                order.push(c);
            }
        }
    } else if let Some(obj) = interp.oo.obj_get(key) {
        for m in obj.mixins() {
            add_chain(interp, m, &mut order);
        }
        for c in linearize(interp, interp.oo.name_of(obj.class)) {
            for mx in interp
                .oo
                .class_of(&c)
                .map(|x| x.mixins.clone())
                .unwrap_or_default()
            {
                add_chain(interp, &mx, &mut order);
            }
            if !order.iter().any(|x| x == &c) {
                order.push(c);
            }
        }
    }
    let mut names: Vec<String> = Vec::new();
    for c in order {
        if let Some(cls) = interp.oo.class_of(&c) {
            for f in &cls.filters {
                if !names.contains(f) {
                    names.push(f.clone());
                }
            }
        }
    }
    names
}

/// 公用视图类走链（tclOOCall.c AddSimpleClassChainToCallContext 的
/// 机制对应物）：每类 mixins 先序递归（TRAVERSED_MIXIN 位）→ 本类自有
/// 表 → superclasses（单超尾递归形 = 多超循环同序）。`public` 位 =
/// PUBLIC_METHOD 语义：未见任何实现前遇 unexported 实现**终止本路径**
///（不续走 supers——不波及兄弟路径）；首个 exported 命中反转
/// KNOWN_STATE（沿路径下行、兄弟超链共享——C 的 flags 按值下行，帧内
/// 变异对后续尾递归/FOREACH 可见），其后 unexported 实现照常入链。
/// 空记录旗标（exported_extra——C 的 type2Ptr==NULL Method）反转
/// KNOWN_STATE 但不入链。真私有记录永不入链（!IS_PRIVATE 门）。
/// 条目按 (owner, 方法名) 同一性去重：同实现再遇 = AddMethodToCallChain
/// 的移尾律（既有条目移到链尾——"as *late* as possible"）。
fn pub_class_walk(
    interp: &Interp,
    class: &str,
    method: &str,
    public: bool,
    mut flags: u8,
    out: &mut Vec<ChainEntry>,
    depth: usize,
) {
    const WALK_TRAVERSED_MIXIN: u8 = 1;
    if depth > 64 {
        return;
    }
    let Some(cls) = interp.oo.class_of(class) else {
        return;
    };
    for m in &cls.mixins {
        pub_class_walk(
            interp,
            m,
            method,
            public,
            flags | WALK_TRAVERSED_MIXIN,
            out,
            depth + 1,
        );
    }
    // 空记录旗标（exported_extra——C 的 type2Ptr==NULL Method 记录）：
    // 自有表无此名时仍反转 KNOWN_STATE（后续 unexported 实现照入链），
    // 不入链、不终止。export 与自有实现互斥（ExportMethod 对自有实现
    // 原位置旗，不落空记录）。
    let blank = cls.exported_extra.iter().any(|n| n == method);
    match cls.methods.iter().find(|(n, _)| n == method) {
        Some((_, def)) if !def.private => {
            if flags & WALK_KNOWN_STATE == 0 {
                if !def.exported && public {
                    // PUBLIC_METHOD：未见实现前遇 unexported → 终止本
                    // 路径（supers 不续走，兄弟路径不波及）。
                    return;
                }
                flags |= WALK_KNOWN_STATE;
            }
            // MIXIN_CONSISTENT：!(BUILDING) == !(TRAVERSED)（descriptor
            // 的两遍 pass 由调用方给 flags；无 OBJECT_MIXIN 形）。
            if (flags & WALK_BUILDING_MIXINS == 0) == (flags & WALK_TRAVERSED_MIXIN == 0) {
                let cid = interp.oo.lookup_name(class);
                push_pub_entry(
                    Owner::Class(cid.expect("walk class interned")),
                    method,
                    def.clone(),
                    Some(Rc::clone(&cls.variables)),
                    out,
                );
            }
        }
        _ => {
            if blank && flags & WALK_KNOWN_STATE == 0 {
                flags |= WALK_KNOWN_STATE;
            }
        }
    }
    for sup in &cls.superclasses {
        pub_class_walk(interp, sup, method, public, flags, out, depth + 1);
    }
}

const WALK_BUILDING_MIXINS: u8 = 2;
const WALK_KNOWN_STATE: u8 = 4;

/// 公用视图的一个入链位（AddMethodToCallChain 移尾律）：同实现（同
/// owner 同名——rtcl 无独立 Method 指针，(owner, name) 即实现同一性）
/// 已在链上时把既有条目移到链尾，不再新增。
fn push_pub_entry(
    owner: Owner,
    method: &str,
    def: MethodDef,
    vars: Option<Rc<[String]>>,
    out: &mut Vec<ChainEntry>,
) {
    if let Some(pos) = out
        .iter()
        .position(|e| e.owner == owner && e.name == method)
    {
        let e = out.remove(pos);
        out.push(e);
        return;
    }
    out.push(ChainEntry {
        vars,
        owner,
        def,
        name: method.to_string(),
        internal: false,
        private_vars: None,
        is_filter: false,
        filter_declarer: None,
    });
}

/// 公用视图全链（tclOOCall.c TclOOGetCallContext 的非 SPECIAL 面，方法
/// 段视图；AddSimpleChainToCallContext 的对象级对应物）：两遍 pass
///（BUILDING_MIXINS、0）——首遍只入 mixin 派生（MIXIN_CONSISTENT 位
/// 反转），次遍入主层级并把 mixin 复遇条目移尾。每遍独立（C 的
/// blockedUnexported 局部量）：① 对象级可见性门先于 mixins（对象自有
/// unexported 实现 → blockedUnexported = 本遍对象实现与类链都不走；
/// exported 实现/空记录 → KNOWN_STATE 反转，mixins 与类链带位走链）；
/// ② mixins（TRAVERSED 位）；③ 对象自有实现（mixin 一致性门）；④
/// selfCls 类链（KNOWN 位贯穿）。
fn pub_view_chain(interp: &Interp, key: &str, method: &str) -> Vec<ChainEntry> {
    let Some(obj) = interp.oo.obj_get(key) else {
        return Vec::new();
    };
    let self_cls = interp.oo.name_of(obj.class).to_string();
    let obj_blank = obj.exported_extra().iter().any(|n| n == method);
    let mut out: Vec<ChainEntry> = Vec::new();
    for pass in [WALK_BUILDING_MIXINS, 0] {
        // ① 对象级可见性门（AddSimpleChainToCallContext 首块）。
        let mut flags = pass;
        let mut blocked = false;
        match obj.methods().iter().find(|(n, _)| n == method) {
            Some((_, def)) if !def.private => {
                if obj_blank || def.exported {
                    flags |= WALK_KNOWN_STATE;
                } else {
                    blocked = true;
                }
            }
            _ => {
                if obj_blank {
                    flags |= WALK_KNOWN_STATE;
                }
            }
        }
        // ② 对象 mixins（TRAVERSED 位；KNOWN 位贯穿）。
        for m in obj.mixins() {
            pub_class_walk(interp, m, method, true, flags | 1, &mut out, 0);
        }
        if !blocked {
            // ③ 对象自有实现入链（mixin 一致性门）。
            if let Some((_, def)) = obj.methods().iter().find(|(n, _)| n == method) {
                if !def.private && (flags & WALK_BUILDING_MIXINS == 0) == (flags & 1 == 0) {
                    push_pub_entry(
                        Owner::Object,
                        method,
                        def.clone(),
                        obj.variables_opt().cloned(),
                        &mut out,
                    );
                }
            }
            // ④ selfCls 类链（KNOWN 位贯穿）。
            pub_class_walk(interp, &self_cls, method, true, flags, &mut out, 0);
        }
    }
    out
}

/// `info class call` 的类侧公用视图（TclOOGetStereotypeCallChain 的
/// 立体对象：无对象自有表/mixins，selfCls = 该类）——pub_view_chain
/// 去掉对象级两臂。
fn pub_view_chain_class(interp: &Interp, class_key: &str, method: &str) -> Vec<ChainEntry> {
    let mut out: Vec<ChainEntry> = Vec::new();
    for pass in [WALK_BUILDING_MIXINS, 0] {
        pub_class_walk(interp, class_key, method, true, pass, &mut out, 0);
    }
    out
}

/// descriptor 的 filter 声明名单（AddClassFiltersToCallContext 序 +
/// dispatch filter 展开同源序）：对象侧 = 对象 mixin 类链的 filter →
/// 对象自有 filters → selfCls 类链 walk（每类 mixins 先序 → 本类
/// filters → supers）；条目 = (filter 名, 声明类键)；名字集跨段去重 =
/// doneFilters 的 isNew 律。类侧 = 立体对象（只走 selfCls 类链）。
pub(super) fn filter_declarers(
    interp: &Interp,
    key: &str,
    class_instance: bool,
) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let merge = |seen: Vec<(String, String)>, out: &mut Vec<(String, String)>| {
        for pf in seen {
            if !out.iter().any(|(n, _)| n == &pf.0) {
                out.push(pf);
            }
        }
    };
    if !class_instance {
        if let Some(o) = interp.oo.obj_get(key) {
            for m in o.mixins() {
                let mut seen: Vec<(String, String)> = Vec::new();
                collect_filter_names(interp, m, 0, &mut seen);
                merge(seen, &mut out);
            }
            for f in o.filters() {
                if !out.iter().any(|(n, _)| n == f) {
                    out.push((f.clone(), key.to_string()));
                }
            }
            let mut seen: Vec<(String, String)> = Vec::new();
            collect_filter_names(interp, interp.oo.name_of(o.class), 0, &mut seen);
            merge(seen, &mut out);
        }
        return out;
    }
    let mut seen: Vec<(String, String)> = Vec::new();
    collect_filter_names(interp, key, 0, &mut seen);
    merge(seen, &mut out);
    out
}

/// The full `info object call` / `info class call` descriptor list for
/// `method` as seen from `key` (`class_instance` selects the instance
/// chain of a class over the class-as-object chain).
///
/// tclOOCall.c TclOOGetCallContext + TclOORenderCallChain 机制对应物
///（β 轮 oo-call 收敛单源）：① filter 段 = 每个 filter 声明名一次，
/// **全实现**入链（无限制视图 = dispatch filter 展开同源链），条目名 =
/// filter 名；② 方法段 = 公用视图全链（pub_view_chain 的
/// stop-at-unexported 律）；③ 方法段空 = unknown 回退全链，链级
/// OO_UNKNOWN 旗标使全条目 kind = "unknown"。
pub(super) fn call_chain_desc(
    interp: &Interp,
    key: &str,
    method: &str,
    class_instance: bool,
) -> Value {
    let unrestricted = |name: &str| -> Vec<ChainEntry> {
        if class_instance {
            class_call_chain(interp, key, name, true)
        } else {
            build_chain(interp, key, name, true, None)
        }
    };
    let mut items: Vec<Value> = Vec::new();
    for (fname, _decl) in filter_declarers(interp, key, class_instance) {
        for e in unrestricted(&fname) {
            items.push(call_chain_item(
                "filter",
                &fname,
                owner_word(interp, &e.owner),
                &call_entry_detail(interp, &e.def),
            ));
        }
    }
    // 方法段：公用视图（PUBLIC_METHOD 语义——stop-at-unexported）。
    let chain = if class_instance {
        pub_view_chain_class(interp, key, method)
    } else {
        pub_view_chain(interp, key, method)
    };
    if chain.is_empty() {
        // unknown 回退（无限制视图全链；kind 词 = 链级 OO_UNKNOWN）。
        for e in unrestricted("unknown") {
            items.push(call_chain_item(
                "unknown",
                "unknown",
                owner_word(interp, &e.owner),
                &call_entry_detail(interp, &e.def),
            ));
        }
    } else {
        for e in &chain {
            items.push(call_chain_item(
                "method",
                method,
                owner_word(interp, &e.owner),
                &call_entry_detail(interp, &e.def),
            ));
        }
    }
    Value::from_list(&items)
}

/// Definition of a method looked up on an object's dispatch chain.
pub(super) fn object_method_def(interp: &Interp, key: &str, method: &str) -> Option<MethodDef> {
    // methodtype/definition/forward 的对象侧只看**对象自有**方法表
    // （mt-b1-m/mt-b1-destroy/x4-x6/x11：继承面一律 `unknown method`）。
    interp.oo.obj_get(key).and_then(|o| {
        o.methods()
            .iter()
            .find(|(n, _)| n == method)
            .map(|(_, d)| d.clone())
    })
}

/// methodtype/definition/forward 的类侧：只查**自有**方法表（含核心
/// 方法——mt8/mt9 的 `core method: "…"` 形依赖此处不跳过 Builtin）。
pub(super) fn own_class_method_def(
    interp: &Interp,
    class_key: &str,
    method: &str,
) -> Option<MethodDef> {
    interp.oo.class_of(class_key).and_then(|cl| {
        cl.methods
            .iter()
            .find(|(n, _)| n == method)
            .map(|(_, d)| d.clone())
    })
}

/// Definition of an instance method of `class_key` (its own table, then
/// the linearized superclass chain) — dispatch-side helper (skips core
/// builtins, which never enter the executable chain).
#[allow(dead_code)]
pub(super) fn class_method_def(
    interp: &Interp,
    class_key: &str,
    method: &str,
) -> Option<MethodDef> {
    for c in linearize(interp, class_key) {
        if let Some((_, def)) = interp
            .oo
            .class_of(&c)
            .and_then(|cl| cl.methods.iter().find(|(n, _)| n == method))
        {
            if !matches!(def.kind, MethodKind::Builtin(_)) {
                return Some(def.clone());
            }
        }
    }
    None
}

pub(super) fn method_def_value(interp: &Interp, def: &MethodDef) -> Value {
    let params: Vec<Value> = def
        .params
        .iter()
        .map(|(name, default)| match default {
            Some(d) => Value::from_list(&[Value::from_str(name), Value::from_str(d)]),
            None => Value::from_str(name),
        })
        .collect();
    Value::from_list(&[
        Value::from_list(&params),
        Value::from_str(interp.oo.name_of(def.body)),
    ])
}

/// usage 前缀拼接：`info class` + sub → "info class forward"；
/// `::oo::InfoClass::forward`（自带 sub 尾）→ 原样（di8：不重复）。
pub(super) fn usage_of(prefix: &str, sub: &str) -> String {
    if prefix.ends_with(sub) {
        prefix.to_string()
    } else {
        format!("{} {}", prefix, sub)
    }
}

/// methodtype 的结果值：自有核心方法 = `core method: "<name>"`（mt8/
/// mt9 oracle 形），其余按 method_def_type。
pub(super) fn method_type_value(interp: &Interp, def: &MethodDef) -> Value {
    if let MethodKind::Builtin(n) = def.kind {
        return Value::from_str(&format!("core method: \"{}\"", n));
    }
    if let MethodKind::Slot(n) = def.kind {
        // oo21 sl8 钉形：`core method: -clear slot`（无引号 + slot 尾词）
        return Value::from_str(&format!("core method: {} slot", n));
    }
    if let MethodKind::SlotAccessor { slot, which, .. } = def.kind {
        // oo34 钉形：`core method: define::mixin Getter`（无引号，声明
        // 名 = 规范键去 ::oo:: 前缀）。
        let decl = interp
            .oo
            .name_of(slot)
            .strip_prefix("::oo::")
            .unwrap_or(interp.oo.name_of(slot));
        return Value::from_str(&format!(
            "core method: {} {}",
            decl,
            match which {
                SLOT_GETTER => "Getter",
                SLOT_SETTER => "Setter",
                _ => "Resolver",
            }
        ));
    }
    Value::from_str(method_def_type(def))
}

/// forward 的目标词列表（fw2 = `::set k` / fw5 = `::set q`）；非
/// forward 定义在此不可达（forward 子命令只认自有 forward 名——其余
/// 名在 miss 路径已报错，plain/ctor/dtor 类名字不会进这里——防御性
/// 回退到 method_def_value）。
pub(super) fn method_forward_words(interp: &Interp, def: &MethodDef) -> Value {
    if let MethodKind::Forward { cmd, prefix } = &def.kind {
        let mut words = vec![Value::from_str(cmd)];
        words.extend(prefix.iter().map(|w| Value::from_str(w)));
        return Value::from_list(&words);
    }
    method_def_value(interp, def)
}

pub(super) fn method_def_type(def: &MethodDef) -> &'static str {
    match def.kind {
        MethodKind::Tcl
        | MethodKind::Slot(_)
        | MethodKind::SlotAccessor { .. }
        | MethodKind::PropAccessor { .. } => "method",
        // 自有核心方法的 methodtype 形（mt8/mt9 oracle）：`core method:
        // "destroy"` / `core method: "create"`——由调用方拼名字，此处
        // 标记种类。
        MethodKind::Builtin(_) => "core method",
        MethodKind::Forward { .. } => "forward",
    }
}

pub(super) fn info_object(interp: &mut Interp, args: &[Value], prefix: &str) -> Result<Value> {
    if args.len() < 3 {
        return Err(Error::wrong_args_with_usage(
            prefix,
            3,
            args.len(),
            "subcommand ?arg ...?",
        ));
    }
    let word = args[2].as_str();
    let sub = match resolve_sub(word, OBJECT_SUBCMDS) {
        Some(s) => s,
        None => return Err(unknown_sub_error(word, OBJECT_SUBCMDS)),
    };
    match sub {
        "namespace" | "class" | "methods" | "mixins" | "vars" => {
            let arity_ok = match sub {
                // TIP 486: `info object class obj ?className?`.
                "class" => (4..=5).contains(&args.len()),
                "methods" => args.len() >= 4,
                "vars" => (4..=5).contains(&args.len()),
                _ => args.len() == 4,
            };
            if !arity_ok {
                return Err(Error::wrong_args_with_usage(
                    usage_of(prefix, sub),
                    4,
                    args.len(),
                    if sub == "class" {
                        "objName ?className?"
                    } else if sub == "vars" {
                        "objName ?pattern?"
                    } else {
                        "objName"
                    },
                ));
            }
            let typed = args[3].as_str();
            let key = resolve_object_arg(interp, typed)?;
            match sub {
                "namespace" => Ok(Value::from_str(object_ns_of(interp, &key))),
                "class" => {
                    let cls = object_class_of(interp, &key);
                    if args.len() == 5 {
                        let want = resolve_class_arg(interp, args[4].as_str())?;
                        Ok(Value::from_bool(
                            super::lifecycle::class_hierarchy_contains(interp, &cls, &want),
                        ))
                    } else {
                        Ok(Value::from_str(&cls))
                    }
                }
                "methods" => {
                    // Tcl 9.1 TIP 500 选项面：-all + -scope
                    // public|unexported|private（oo-39.12 机制映射）；
                    // 旧 -private/-localprivate 面保留（oracle bad-option
                    // 名单含它们——2026-12-09 实测）。
                    let mut all = false;
                    let mut private = false;
                    let mut scope: Option<String> = None;
                    let mut i = 4;
                    while i < args.len() {
                        match args[i].as_str() {
                            "-all" => all = true,
                            "-private" => private = true,
                            "-localprivate" => private = true,
                            "-scope" => {
                                if i + 1 >= args.len() {
                                    return Err(Error::Msg(
                                        "missing option for -scope".to_string(),
                                    ));
                                }
                                let v = args[i + 1].as_str();
                                if !matches!(v, "public" | "unexported" | "private") {
                                    return Err(Error::Msg(format!(
                                        "bad scope \"{}\": must be private, public, or unexported",
                                        v
                                    )));
                                }
                                scope = Some(v.to_string());
                                i += 1;
                            }
                            _ => {
                                return Err(Error::Msg(format!(
                                    "bad option \"{}\": must be -all, -localprivate, -private, or -scope",
                                    args[i].as_str()
                                )))
                            }
                        }
                        i += 1;
                    }
                    if let Some(sc) = scope.as_deref() {
                        if private {
                            // -private + -scope 同给：scope 主导（oracle
                            // 组合面按 scope 裁决）。
                        }
                        Ok(methods_scope(interp, &key, all, sc))
                    } else {
                        Ok(methods_listing(interp, &key, all, private))
                    }
                }
                "mixins" => {
                    let m = interp
                        .oo
                        .obj_get(key.as_str())
                        .map(|o| o.mixins().to_vec())
                        .unwrap_or_default();
                    Ok(Value::from_list(
                        &m.iter().map(|v| Value::from_str(v)).collect::<Vec<_>>(),
                    ))
                }
                _ => {
                    // vars: live variable names in the object namespace.
                    let ns = object_ns_of(interp, &key);
                    let prefix = format!("{}::", ns.trim_start_matches(':'));
                    // D1 步骤 1：枚举经 arena 前缀扫描（值条目域同旧
                    // globals.keys()；序不承载语义——names 随后与 ns 表
                    // 并集去重）。
                    let mut names: Vec<String> = interp
                        .var_arena
                        .root()
                        .keys_with_prefix(&prefix)
                        .into_iter()
                        .map(|k| {
                            k[prefix.len()..]
                                .split('(')
                                .next()
                                .unwrap_or("")
                                .to_string()
                        })
                        .filter(|n| !n.is_empty())
                        .collect();
                    if let Some(nsi) = interp.ns.namespaces.get(ns) {
                        for v in &nsi.variables {
                            // perf-lint:expect(PERF012, reason = "once-per-operation prefix construction")
                            let ns_prefix = format!("{}::", ns.trim_start_matches(':'));
                            let tail = v.strip_prefix(&ns_prefix);
                            if let Some(t) = tail {
                                if !names.iter().any(|n| n == t) {
                                    names.push(t.to_string());
                                }
                            }
                        }
                    }
                    // tclsh 的 object vars 只列**有值**的命名空间变量：
                    // `variable e`（无值声明）不入表（oo-16.10）。
                    names.retain(|n| {
                        let k = format!("{}{}", prefix, n);
                        let k = interp.follow_flat_key(k);
                        interp.global_has(&k) || interp.global_is_array(&k)
                    });
                    if args.len() == 5 {
                        let pat = args[4].as_str().to_string();
                        names.retain(|n| crate::interp::glob_match(&pat, n));
                    }
                    names.sort();
                    names.dedup();
                    Ok(Value::from_list(
                        &names.iter().map(|n| Value::from_str(n)).collect::<Vec<_>>(),
                    ))
                }
            }
        }
        "variables" => {
            if args.len() < 4 || args.len() > 5 {
                return Err(Error::wrong_args_with_usage(
                    usage_of(prefix, "variables"),
                    4,
                    args.len(),
                    "objName ?-private?",
                ));
            }
            let private = if args.len() == 5 {
                let opt = args[4].as_str();
                if opt != "-private" {
                    return Err(Error::Msg(format!(
                        "option \"{}\" is not exactly \"-private\"",
                        opt
                    )));
                }
                true
            } else {
                false
            };
            let key = resolve_object_arg(interp, args[3].as_str())?;
            let items: Vec<String> = match interp.oo.obj_get(key.as_str()) {
                Some(o) if private => o.private_variables().to_vec(),
                Some(o) => o.variables_opt().map(|v| v.to_vec()).unwrap_or_default(),
                None => vec![],
            };
            Ok(Value::from_list(
                &items.iter().map(|v| Value::from_str(v)).collect::<Vec<_>>(),
            ))
        }
        "properties" => {
            if args.len() < 4 {
                return Err(Error::wrong_args_with_usage(
                    usage_of(prefix, "properties"),
                    4,
                    args.len(),
                    "objName ?options...?",
                ));
            }
            let key = resolve_object_arg(interp, args[3].as_str())?;
            let mut all = false;
            let mut mode = 0u8; // 0/1 = readable (default), 2 = writable
            for flag in &args[4..] {
                match flag.as_str() {
                    "-all" => all = true,
                    "-readable" => mode = 1,
                    "-writable" => mode = 2,
                    other => {
                        return Err(Error::Msg(format!(
                            "bad option \"{}\": must be -all, -readable, or -writable",
                            other
                        )))
                    }
                }
            }
            let writable = mode == 2;
            let out = if all {
                all_object_props(interp, key.as_str(), writable)
            } else {
                // 非 -all：对象自有侧列（TclOOGetPropertyList + 排序）。
                let mut own: Vec<String> = interp
                    .oo
                    .obj_get(key.as_str())
                    .and_then(|o| {
                        o.properties().map(|p| {
                            if writable {
                                p.writable.clone()
                            } else {
                                p.readable.clone()
                            }
                        })
                    })
                    .unwrap_or_default();
                own.sort();
                own
            };
            Ok(Value::from_list(
                &out.iter().map(|s| Value::from_str(s)).collect::<Vec<_>>(),
            ))
        }
        "creationid" => {
            // TIP500：`info object creationid objName`—— creationEpoch
            // 与 ObjN 命名同计数器（tclOO.c AllocateObject），errorInfo
            // 面：缺失 → `X does not refer to an object`（oo-16.17），
            // 元数 → `info object creationid objName`（oo-16.18/18.1）。
            if args.len() != 4 {
                return Err(Error::wrong_args_with_usage(
                    &usage_of(prefix, "creationid"),
                    4,
                    args.len(),
                    "objName",
                ));
            }
            let typed = args[3].as_str();
            let key = resolve_object_arg(interp, typed)?;
            Ok(Value::from_str(&object_epoch(interp, &key).to_string()))
        }
        "isa" => {
            if args.len() < 5 {
                return Err(Error::wrong_args_with_usage(
                    &format!("{} isa", prefix),
                    5,
                    args.len(),
                    "category objName ?arg ...?",
                ));
            }
            let cat = args[3].as_str();
            const ISA_CATS: &[&str] = &["class", "metaclass", "mixin", "object", "typeof"];
            let category = match resolve_sub(cat, ISA_CATS) {
                Some(c) => c,
                None => {
                    return Err(Error::Msg(format!(
                        "bad category \"{}\": must be {}",
                        cat,
                        render_or_list_oxford(
                            &ISA_CATS.iter().map(|s| s.to_string()).collect::<Vec<_>>()
                        )
                    )))
                }
            };
            let (min_args, usage) = match category {
                "mixin" => (6usize, "objName className"),
                "typeof" => (6usize, "objName className"),
                _ => (5usize, "objName"),
            };
            if args.len() != min_args {
                return Err(Error::wrong_args_with_usage(
                    format!("{} {}", usage_of(prefix, "isa"), category),
                    min_args,
                    args.len(),
                    usage,
                ));
            }
            let typed = args[4].as_str();
            // D-43①：缺失名 → 0（tclsh 不报错）。
            let key = match resolve_object_key(interp, typed) {
                Some(k) => k.to_string(),
                None => return Ok(Value::from_str("0")),
            };
            let result = match category {
                "class" => interp.oo.is_class(&key),
                "object" => interp.oo.obj_contains(key.as_str()),
                "metaclass" => {
                    key == "::oo::class"
                        || interp.oo.is_class(&key)
                            && linearize(interp, &key).iter().any(|c| c == "::oo::class")
                }
                "mixin" => {
                    let arg = args[5].as_str().to_string();
                    let target = resolve_object_key(interp, &arg);
                    match target {
                        Some(t) => interp
                            .oo
                            .obj_get(key.as_str())
                            .is_some_and(|o| o.mixins().iter().any(|m| m.as_str() == t)),
                        None => false,
                    }
                }
                "typeof" => {
                    let arg = args[5].as_str().to_string();
                    let target = resolve_object_key(interp, &arg);
                    match target {
                        Some(t) => {
                            // tclOOInfo.c:627-635 `IsType`：只看 `selfCls`
                            //（实例化类）的可达性——对象 mixins 不参与
                            //（2a 探针钉形：SingletonInstance mixin 实例
                            // `typeof ::oo::SingletonInstance` = 0）。
                            let obj = interp.oo.obj_get(&key);
                            match obj {
                                Some(o) => {
                                    class_hierarchy_contains(interp, interp.oo.name_of(o.class), t)
                                }
                                None => false,
                            }
                        }
                        None => false,
                    }
                }
                _ => false,
            };
            Ok(Value::from_bool(result))
        }
        // D-43⑦（部分）：object filters = 对象级 filter 名单。
        "filters" => {
            if args.len() != 4 {
                return Err(Error::wrong_args_with_usage(
                    &usage_of(prefix, "filters"),
                    4,
                    args.len(),
                    "objName",
                ));
            }
            let key_id = match resolve_object_key_id(interp, args[3].as_str()) {
                Some(id) => id,
                None => return Err(does_not_refer!(interp, true, args[3].as_str())),
            };
            let items = interp
                .oo
                .objects
                .get(&key_id)
                .map(|o| o.filters().to_vec())
                .unwrap_or_default();
            Ok(Value::from_list(
                &items.iter().map(|v| Value::from_str(v)).collect::<Vec<_>>(),
            ))
        }
        "call" => {
            // tclsh 8.6 `info object call objName methodName`: exactly two
            // arguments, and the arity error names that usage before any
            // object lookup happens (oo-call-1.14..1.16).  An unresolvable
            // name is "does not refer to an object" (oo-call-1.17).
            if args.len() != 5 {
                return Err(Error::wrong_args_with_usage(
                    &usage_of(prefix, "call"),
                    3,
                    args.len(),
                    "objName methodName",
                ));
            }
            let typed = args[3].as_str();
            let key_id = match resolve_object_key_id(interp, typed) {
                Some(id) => id,
                None => {
                    crate::interp::commands::list::set_error_code(
                        interp,
                        &ec::lookup_object(&typed),
                    );
                    return Err(does_not_refer!(interp, true, typed));
                }
            };
            let key = interp.oo.name_of(key_id);
            Ok(call_chain_desc(interp, key, args[4].as_str(), false))
        }
        "methodtype" | "definition" => {
            if args.len() != 5 {
                return Err(Error::wrong_args_with_usage(
                    usage_of(prefix, sub),
                    5,
                    args.len(),
                    "objName methodName",
                ));
            }
            let key_id = match resolve_object_key_id(interp, args[3].as_str()) {
                Some(id) => id,
                None => return Err(does_not_refer!(interp, true, args[3].as_str())),
            };
            let key = interp.oo.name_of(key_id);
            let name = args[4].as_str();
            match object_method_def(interp, key, name) {
                Some(def) if sub == "methodtype" => Ok(method_type_value(interp, &def)),
                Some(def) => Ok(method_def_value(interp, &def)),
                None => Err(Error::Msg(format!("unknown method \"{}\"", name))),
            }
        }
        // D-43⑦ 新收口：info object forward —— 1 参元数错误（fw4），
        // 命中 forward → 目标词（fw5 = `::set q`），miss → 错误（fw6）。
        "forward" => {
            if args.len() != 5 {
                return Err(Error::wrong_args_with_usage(
                    usage_of(prefix, "forward"),
                    5,
                    args.len(),
                    "objName methodName",
                ));
            }
            let key_id = match resolve_object_key_id(interp, args[3].as_str()) {
                Some(id) => id,
                None => return Err(does_not_refer!(interp, true, args[3].as_str())),
            };
            let key = interp.oo.name_of(key_id);
            let name = args[4].as_str();
            match object_method_def(interp, key, name) {
                Some(def) => Ok(method_forward_words(interp, &def)),
                None => Err(Error::Msg(format!("unknown method \"{}\"", name))),
            }
        }
        _ => Err(unknown_sub_error(word, OBJECT_SUBCMDS)),
    }
}

pub(super) fn resolve_class_arg(
    interp: &mut Interp,
    typed: &str,
) -> std::result::Result<String, Error> {
    let key = match resolve_object_key(interp, typed) {
        Some(k) => k,
        None => return Err(does_not_refer!(interp, true, typed)),
    };
    if interp.oo.is_class(key) {
        Ok(key.to_string())
    } else {
        // tclsh（TclOOGetClassFromObj）：存在但不是类 → `"X" is not a
        // class`（带引号；实测 p16，与 info class 全部子命令一致）。
        crate::interp::commands::list::set_error_code(interp, &ec::lookup_class(&typed));
        Err(Error::Msg(format!("\"{}\" is not a class", typed)))
    }
}

pub(super) fn info_class(interp: &mut Interp, args: &[Value], prefix: &str) -> Result<Value> {
    if args.len() < 3 {
        return Err(Error::wrong_args_with_usage(
            prefix,
            3,
            args.len(),
            "subcommand ?arg ...?",
        ));
    }
    let word = args[2].as_str();
    let sub = match resolve_sub(word, CLASS_SUBCMDS) {
        Some(s) => s,
        None => return Err(unknown_sub_error(word, CLASS_SUBCMDS)),
    };
    match sub {
        "properties" => {
            if args.len() < 4 {
                return Err(Error::wrong_args_with_usage(
                    &format!("{} properties", prefix),
                    4,
                    args.len(),
                    "className ?-all|-readable|-writable?",
                ));
            }
            let key = resolve_class_arg(interp, args[3].as_str())?;
            let mut all = false;
            let mut mode = 0u8; // 0 = readable (default), 1 = readable, 2 = writable
            for flag in &args[4..] {
                match flag.as_str() {
                    "-all" => all = true,
                    "-readable" => mode = 1,
                    "-writable" => mode = 2,
                    other => {
                        return Err(Error::Msg(format!(
                            "bad option \"{}\": must be -all, -readable, or -writable",
                            other
                        )))
                    }
                }
            }
            let writable = mode == 2;
            let out = if all {
                all_class_props(interp, &key, writable)
            } else {
                let mut own: Vec<String> = interp
                    .oo
                    .class_of(&key)
                    .map(|cl| {
                        if writable {
                            cl.properties.writable.clone()
                        } else {
                            cl.properties.readable.clone()
                        }
                    })
                    .unwrap_or_default();
                own.sort();
                own
            };
            Ok(Value::from_list(
                &out.iter().map(|s| Value::from_str(s)).collect::<Vec<_>>(),
            ))
        }
        "superclasses" => {
            if args.len() != 4 {
                return Err(Error::wrong_args_with_usage(
                    &usage_of(prefix, "superclasses"),
                    4,
                    args.len(),
                    "className",
                ));
            }
            let key = resolve_class_arg(interp, args[3].as_str())?;
            let supers = interp
                .oo
                .class_of(&key)
                .map(|c| c.superclasses.clone())
                .unwrap_or_default();
            Ok(Value::from_list(
                &supers
                    .iter()
                    .map(|v| Value::from_str(v))
                    .collect::<Vec<_>>(),
            ))
        }
        "subclasses" => {
            // `subclasses className ?pattern?`（oo-17.8 机制映射：pattern
            // 过滤面——TclOOInfo.c 的 TclOOClassSubclasses 同形）。
            if args.len() != 4 && args.len() != 5 {
                return Err(Error::wrong_args_with_usage(
                    &format!("{} subclasses", prefix),
                    4,
                    args.len(),
                    "className ?pattern?",
                ));
            }
            let key = resolve_class_arg(interp, args[3].as_str())?;
            let pattern = args.get(4).map(|v| v.as_str().to_string());
            // D-43②：直系子类/混入用户（不含自身——linearize 含自身）。
            let mut out: Vec<String> = Vec::new();
            for &kid in &interp.oo.creation_order {
                let kname = interp.oo.name_of(kid);
                if kname == key.as_str() {
                    continue;
                }
                if let Some(c) = interp.oo.class_of(kname) {
                    if c.superclasses.iter().any(|s| s == &key)
                        || c.mixins.iter().any(|m| m == &key)
                    {
                        if let Some(pat) = &pattern {
                            if !crate::interp::util::glob_match(pat, kname) {
                                continue;
                            }
                        }
                        out.push(kname.to_string());
                    }
                }
            }
            Ok(Value::from_list(
                &out.iter().map(|v| Value::from_str(v)).collect::<Vec<_>>(),
            ))
        }
        "instances" => {
            if args.len() != 4 {
                return Err(Error::wrong_args_with_usage(
                    &format!("{} instances", prefix),
                    4,
                    args.len(),
                    "className",
                ));
            }
            let key = resolve_class_arg(interp, args[3].as_str())?;
            let key_id = interp.oo.intern_name(key.as_str());
            let mut out: Vec<String> = Vec::new();
            for &kid in &interp.oo.creation_order {
                let kname = interp.oo.name_of(kid);
                // tclsh lists objects whose class is exactly this one, or
                // that carry it as an object mixin.  Classes are unified
                // entities whose `o.class` is their metaclass.
                if interp
                    .oo
                    .obj_get(kname)
                    .is_some_and(|o| o.class == key_id || o.mixins().iter().any(|m| *m == key))
                {
                    out.push(kname.to_string());
                }
            }
            Ok(Value::from_list(
                &out.iter().map(|v| Value::from_str(v)).collect::<Vec<_>>(),
            ))
        }
        "methods" => {
            if args.len() < 4 {
                return Err(Error::wrong_args_with_usage(
                    &format!("{} methods", prefix),
                    4,
                    args.len(),
                    "className",
                ));
            }
            let key = resolve_class_arg(interp, args[3].as_str())?;
            let mut all = false;
            let mut private = false;
            let mut local_private = false;
            let mut scope: Option<String> = None;
            let mut i = 4;
            while i < args.len() {
                match args[i].as_str() {
                    "-all" => all = true,
                    "-private" => private = true,
                    "-localprivate" => local_private = true,
                    "-scope" => {
                        if i + 1 >= args.len() {
                            return Err(Error::Msg("missing option for -scope".to_string()));
                        }
                        let v = args[i + 1].as_str();
                        if !matches!(v, "public" | "unexported" | "private") {
                            return Err(Error::Msg(format!(
                                "bad scope \"{}\": must be private, public, or unexported",
                                v
                            )));
                        }
                        scope = Some(v.to_string());
                        i += 1;
                    }
                    _ => {
                        return Err(Error::Msg(format!(
                            "bad option \"{}\": must be -all, -localprivate, -private, or -scope",
                            args[i].as_str()
                        )))
                    }
                }
                i += 1;
            }
            if let Some(sc) = scope.as_deref() {
                Ok(class_methods_scope(interp, &key, all, sc))
            } else {
                Ok(class_methods_listing(
                    interp,
                    &key,
                    all,
                    private,
                    local_private,
                ))
            }
        }
        // D-43⑦ 精化（2026-11-15 复测）：constructor/destructor 返回实体
        // ——ctor = {参数列表 体}（ct1 = `{a {b 2}} {set v $a}`），dtor =
        // {体}（ct2 = `my cleanup`）；未定义为空（ct3/ct4/ct5）。
        "definitionnamespace" => {
            // TIP524：`info class definitionnamespace className ?kind?`。
            // 元数（oo-42.5）→ kind（oo-42.4，`gorp` 无横杠也认 kind 名）
            // → 解析（缺失 → does not refer；非类 → "X" is not a class）
            // → 直读本类字段（不沿链——oo::Slot -instance → {}，p6）。
            if args.len() != 4 && args.len() != 5 {
                return Err(Error::wrong_args_with_usage(
                    &usage_of(prefix, "definitionnamespace"),
                    4,
                    args.len(),
                    "className ?kind?",
                ));
            }
            let key = resolve_class_arg(interp, args[3].as_str())?;
            let kind = if args.len() == 5 {
                const KINDS: &[&str] = &["-class", "-instance"];
                match resolve_sub(args[4].as_str(), KINDS) {
                    Some(k) => k,
                    None => {
                        crate::interp::commands::list::set_error_code(
                            interp,
                            &ec::lookup_index_kind(&args[4].as_str()),
                        );
                        return Err(Error::Msg(format!(
                            "bad kind \"{}\": must be -class or -instance",
                            args[4].as_str()
                        )));
                    }
                }
            } else {
                "-class"
            };
            Ok(
                match interp.oo.class_of(&key).map(|c| match kind {
                    "-class" => c.defns_class.clone(),
                    _ => c.defns_instance.clone(),
                }) {
                    Some(Some(ns)) => Value::from_str(&ns),
                    _ => Value::empty(),
                },
            )
        }
        "constructor" | "destructor" => {
            if args.len() != 4 {
                return Err(Error::wrong_args_with_usage(
                    usage_of(prefix, sub),
                    4,
                    args.len(),
                    "className",
                ));
            }
            let key = resolve_class_arg(interp, args[3].as_str())?;
            let cls = interp.oo.class_of(&key);
            // destructor 返回**体字符串**（ct2 = `my cleanup`，非单元素
            // 列表）；constructor = {参数 体} 两元素列表（ct1）。
            if sub == "destructor" {
                return match cls.and_then(|c| c.destructor.as_ref()) {
                    Some(d) => Ok(Value::from_str(interp.oo.name_of(d.body))),
                    None => Ok(Value::empty()),
                };
            }
            let items: Vec<String> = match (sub, cls) {
                ("constructor", Some(c)) => match &c.constructor {
                    // 参数列表逐参渲染（默认值保持 {name default} 形——
                    // ct1 = `{a {b 2}} {set v $a}`，join 会丢默认值）。
                    Some(d) => {
                        let params = Value::from_list(
                            &d.params
                                .iter()
                                .map(|(name, default)| match default {
                                    Some(v) => Value::from_list(&[
                                        Value::from_str(name),
                                        Value::from_str(v),
                                    ]),
                                    None => Value::from_str(name),
                                })
                                .collect::<Vec<_>>(),
                        );
                        vec![
                            params.as_str().to_string(),
                            interp.oo.name_of(d.body).to_string(),
                        ]
                    }
                    None => vec![],
                },
                _ => vec![],
            };
            Ok(Value::from_list(
                &items.iter().map(|v| Value::from_str(v)).collect::<Vec<_>>(),
            ))
        }
        // D-43⑦ 新收口：`info class forward className methodName` →
        // forward 的目标词列表（fw2 = `::set k`）；1 参 → 元数错误
        // （fw1）；miss（含继承 forward——x1/x7）→ 错误
        // `unknown method "…"`（探针 harness 内层 catch 后消息进 e，
        // 外层码 0——2026-11-15 复核确认为错误形）。
        "forward" => {
            if args.len() != 5 {
                return Err(Error::wrong_args_with_usage(
                    usage_of(prefix, "forward"),
                    5,
                    args.len(),
                    "className methodName",
                ));
            }
            let key = resolve_class_arg(interp, args[3].as_str())?;
            let name = args[4].as_str();
            match own_class_method_def(interp, &key, name) {
                Some(def) => Ok(method_forward_words(interp, &def)),
                None => Err(Error::Msg(format!("unknown method \"{}\"", name))),
            }
        }
        "variables" => {
            if args.len() < 4 || args.len() > 5 {
                return Err(Error::wrong_args_with_usage(
                    usage_of(prefix, "variables"),
                    4,
                    args.len(),
                    "className ?-private?",
                ));
            }
            let private = if args.len() == 5 {
                let opt = args[4].as_str();
                if opt != "-private" {
                    return Err(Error::Msg(format!(
                        "option \"{}\" is not exactly \"-private\"",
                        opt
                    )));
                }
                true
            } else {
                false
            };
            let key = resolve_class_arg(interp, args[3].as_str())?;
            let items: Vec<String> = match interp.oo.class_of(&key) {
                Some(c) if private => c.private_variables.clone(),
                Some(c) => (*c.variables).to_vec(),
                None => vec![],
            };
            Ok(Value::from_list(
                &items.iter().map(|v| Value::from_str(v)).collect::<Vec<_>>(),
            ))
        }
        "mixins" | "filters" => {
            if args.len() != 4 {
                return Err(Error::wrong_args_with_usage(
                    usage_of(prefix, sub),
                    4,
                    args.len(),
                    "className",
                ));
            }
            let key = resolve_class_arg(interp, args[3].as_str())?;
            let cls = interp.oo.class_of(&key);
            let items: Vec<String> = match (sub, cls) {
                ("mixins", Some(c)) => c.mixins.clone(),
                ("filters", Some(c)) => c.filters.clone(),
                _ => vec![],
            };
            Ok(Value::from_list(
                &items.iter().map(|v| Value::from_str(v)).collect::<Vec<_>>(),
            ))
        }
        "call" => {
            // tclsh 8.6 `info class call className methodName` (oo-call-2.8..2.10).
            // The name is resolved as an *object* first — an unknown name
            // says "does not refer to an object" (oo-call-2.11), and an
            // object that is not a class says `is not a class` — both
            // before any method lookup.
            if args.len() != 5 {
                return Err(Error::wrong_args_with_usage(
                    &usage_of(prefix, "call"),
                    3,
                    args.len(),
                    "className methodName",
                ));
            }
            let typed = args[3].as_str();
            let key_id = match resolve_object_key_id(interp, typed) {
                Some(id) => id,
                None => {
                    crate::interp::commands::list::set_error_code(
                        interp,
                        &ec::lookup_object(&typed),
                    );
                    return Err(does_not_refer!(interp, true, typed));
                }
            };
            if !interp.oo.objects.get(&key_id).is_some_and(|o| o.is_class()) {
                // Not-a-class: `TCL LOOKUP CLASS <name>` accompanies the
                // message.
                crate::interp::commands::list::set_error_code(interp, &ec::lookup_class(&typed));
                return Err(Error::Msg(format!("\"{}\" is not a class", typed)));
            }
            let key = interp.oo.name_of(key_id);
            Ok(call_chain_desc(interp, key, args[4].as_str(), true))
        }
        "methodtype" | "definition" => {
            if args.len() != 5 {
                return Err(Error::wrong_args_with_usage(
                    usage_of(prefix, sub),
                    5,
                    args.len(),
                    "className methodName",
                ));
            }
            let key = resolve_class_arg(interp, args[3].as_str())?;
            let name = args[4].as_str();
            // methodtype 只看**自有**方法表（含核心方法：mt8/mt9 的
            // `core method: "destroy"/"create"` 形）；继承一律 miss
            // （mt4：B 继承 A 的 forward fw → 错误；q1：继承 plain 同）。
            // definition（ic-def 钉形）与 miss 均为错误 `unknown method`。
            match own_class_method_def(interp, &key, name) {
                Some(def) if sub == "methodtype" => Ok(method_type_value(interp, &def)),
                Some(def) => Ok(method_def_value(interp, &def)),
                None => Err(Error::Msg(format!("unknown method \"{}\"", name))),
            }
        }
        _ => Err(unknown_sub_error(word, CLASS_SUBCMDS)),
    }
}
