//! TclOO introspection: `info object`, `info class`, `::oo::InfoObject`, and `::oo::InfoClass`.

use super::*;
use crate::interp::commands::list::set_error_code;
use crate::interp::error_code as ec;
use crate::interp::tclhash::tcl_order;

fn dispatch_info_entry(
    interp: &mut Interp,
    args: &[Value],
    kind: &str,
    is_class: bool,
    with_sub: bool,
) -> Result<Value> {
    let mut sub: Vec<Value> = vec![args[0].clone(), Value::from_str(kind)];
    if with_sub {
        let key = args[0].as_str();
        let word = interp
            .oo
            .slot_words
            .get(key)
            .cloned()
            .unwrap_or_else(|| key.rsplit("::").next().unwrap_or(key).to_string());
        sub.push(Value::from_str(&word));
    }
    sub.extend_from_slice(&args[1..]);
    let prefix = args[0].as_str().to_string();
    if is_class {
        info_class(interp, &sub, &prefix)
    } else {
        info_object(interp, &sub, &prefix)
    }
}

pub(super) extern "Rust" fn cmd_oo_infoclass(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    dispatch_info_entry(interp, args, "class", true, false)
}

pub(super) extern "Rust" fn cmd_oo_infoclass_sub(
    interp: &mut Interp,
    args: &[Value],
) -> Result<Value> {
    dispatch_info_entry(interp, args, "class", true, true)
}

/// `::oo::InfoObject` — see [`cmd_oo_infoclass`].
pub(super) extern "Rust" fn cmd_oo_infoobject(
    interp: &mut Interp,
    args: &[Value],
) -> Result<Value> {
    dispatch_info_entry(interp, args, "object", false, false)
}

/// `::oo::InfoObject::<sub>` — see [`cmd_oo_infoclass_sub`].
pub(super) extern "Rust" fn cmd_oo_infoobject_sub(
    interp: &mut Interp,
    args: &[Value],
) -> Result<Value> {
    dispatch_info_entry(interp, args, "object", false, true)
}

pub(super) extern "Rust" fn cmd_oo_delegate_name(
    interp: &mut Interp,
    args: &[Value],
) -> Result<Value> {
    if args.len() != 2 {
        return Err(wrong_args("oo::DelegateName", 2, args.len(), "class"));
    }
    let key = resolve_class_arg(interp, args[1].as_str())?;
    Ok(Value::from_str(&format!(
        "{}:: oo ::delegate",
        object_ns_of(interp, &key)
    )))
}

pub(super) const OBJECT_SUBCMDS: &str =
    "call class creationid definition filters forward isa methods methodtype mixins namespace properties variables vars";

pub(super) const CLASS_SUBCMDS: &str =
    "call constructor definition definitionnamespace destructor filters forward instances methods methodtype mixins properties subclasses superclasses variables";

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

fn sub_err(prefix: &str, sub: &str, min: usize, got: usize, usage: &str) -> Error {
    wrong_args(usage_of(prefix, sub), min, got, usage)
}

fn raw_sub_err(prefix: &str, sub: &str, min: usize, got: usize, usage: &str) -> Error {
    wrong_args(format!("{prefix} {sub}"), min, got, usage)
}

macro_rules! arity_eq {
    ($p:expr, $n:expr, $sub:expr, $eq:expr, $usage:expr) => {
        if $n != $eq {
            return Err(sub_err($p, $sub, $eq, $n, $usage));
        }
    };
    ($p:expr, $n:expr, $sub:expr, $eq:expr, $min:expr, $usage:expr) => {
        if $n != $eq {
            return Err(sub_err($p, $sub, $min, $n, $usage));
        }
    };
}

macro_rules! arity_min {
    ($p:expr, $n:expr, $sub:expr, $min:expr, $usage:expr) => {
        if $n < $min {
            return Err(sub_err($p, $sub, $min, $n, $usage));
        }
    };
    ($p:expr, $n:expr, $sub:expr, $min:expr, $usage:expr, raw) => {
        if $n < $min {
            return Err(raw_sub_err($p, $sub, $min, $n, $usage));
        }
    };
}

macro_rules! arity_range {
    ($p:expr, $n:expr, $sub:expr, $lo:expr, $hi:expr, $usage:expr) => {
        if $n < $lo || $n > $hi {
            return Err(sub_err($p, $sub, $lo, $n, $usage));
        }
    };
    ($p:expr, $n:expr, $sub:expr, $lo:expr, $hi:expr, $usage:expr, raw) => {
        if $n < $lo || $n > $hi {
            return Err(raw_sub_err($p, $sub, $lo, $n, $usage));
        }
    };
}

macro_rules! raw_arity_eq {
    ($p:expr, $n:expr, $sub:expr, $eq:expr, $usage:expr) => {
        if $n != $eq {
            return Err(raw_sub_err($p, $sub, $eq, $n, $usage));
        }
    };
}

pub(super) fn unknown_sub_error(word: &str, list: &str) -> Error {
    Error::Msg(format!(
        "unknown or ambiguous subcommand \"{}\": must be {}",
        word,
        render_words_oxford(list)
    ))
}

#[derive(Default)]
struct MethodFlags {
    all: bool,
    private: bool,
    local_private: bool,
    scope: Option<String>,
}

fn parse_method_flags(args: &[Value]) -> Result<MethodFlags> {
    let mut flags = MethodFlags::default();
    let mut i = 4;
    while i < args.len() {
        match args[i].as_str() {
            "-all" => flags.all = true,
            "-private" => flags.private = true,
            "-localprivate" => flags.local_private = true,
            "-scope" => {
                let v = args
                    .get(i + 1)
                    .map(Value::as_str)
                    .ok_or_else(|| Error::Msg("missing option for -scope".to_string()))?;
                if !matches!(v, "public" | "unexported" | "private") {
                    return Err(Error::Msg(format!(
                        "bad scope \"{v}\": must be private, public, or unexported"
                    )));
                }
                flags.scope = Some(v.to_string());
                i += 1;
            }
            other => {
                return Err(Error::Msg(format!(
                    "bad option \"{other}\": must be -all, -localprivate, -private, or -scope"
                )))
            }
        }
        i += 1;
    }
    Ok(flags)
}

fn parse_property_flags(flags: &[Value]) -> Result<(bool, bool)> {
    let (mut all, mut writable) = (false, false);
    for flag in flags {
        match flag.as_str() {
            "-all" => all = true,
            "-readable" => writable = false,
            "-writable" => writable = true,
            other => {
                return Err(Error::Msg(format!(
                    "bad option \"{other}\": must be -all, -readable, or -writable"
                )))
            }
        }
    }
    Ok((all, writable))
}

fn private_flag(args: &[Value]) -> Result<bool> {
    match args.get(4).map(Value::as_str) {
        None => Ok(false),
        Some("-private") => Ok(true),
        Some(opt) => Err(Error::Msg(format!(
            "option \"{opt}\" is not exactly \"-private\""
        ))),
    }
}

fn sorted_own_props(interp: &Interp, key: &str, writable: bool, is_class: bool) -> Vec<String> {
    let mut own = if is_class {
        class_fields(interp, key, |cl| cl.properties.side(writable).clone())
    } else {
        object_fields(interp, key, |o| {
            o.properties()
                .map_or(Vec::new(), |p| p.side(writable).clone())
        })
    };
    own.sort();
    own
}

pub(super) fn resolve_object_arg(
    interp: &mut Interp,
    typed: &str,
) -> std::result::Result<String, Error> {
    resolve_object_key(interp, typed)
        .map(|k| k.to_string())
        .ok_or_else(|| does_not_refer!(interp, true, typed))
}

/// 对象/类的 creation epoch（`info object creationid`）。0 只会出现在 非法键上——调用方先做对象解析。
pub(super) fn object_epoch(interp: &Interp, key: &str) -> usize {
    interp.oo.obj_get(key).map(|o| o.epoch).unwrap_or(0)
}

fn methods_replay(methods: &[(String, MethodDef)], hidden: &[String], private: bool) -> Value {
    let mut replay: Vec<(String, bool, bool)> = methods
        .iter()
        .map(|(n, d)| (n.clone(), d.exported, d.private))
        .collect();
    replay.extend(hidden.iter().map(|h| (h.clone(), false, false)));
    let mut names: Vec<String> = Vec::new();
    for name in tcl_order(replay.iter().map(|(n, _, _)| n.as_str())) {
        if let Some((_, exported, def_private)) = replay.iter().find(|(n, _, _)| n.as_str() == name)
        {
            if !def_private && (*exported || private) && !names.iter().any(|x| x == name) {
                names.push(name.to_string());
            }
        }
    }
    strs_value(&names)
}

fn all_methods_value(
    interp: &Interp,
    key: &str,
    private: bool,
    walk: Vec<(String, ChainEntry, bool)>,
) -> Value {
    let forced = forced_export_names(interp, key);
    let mut names: Vec<String> = Vec::new();
    for (name, entry, masked) in walk {
        if (masked && !private) || entry.def.private {
            continue;
        }
        if !private && !entry.def.exported && !forced.contains(&name) {
            continue;
        }
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names.sort();
    names.dedup();
    strs_value(&names)
}

pub(super) fn methods_listing(interp: &Interp, key: &str, all: bool, private: bool) -> Value {
    if !all {
        let (methods, hidden): (&[(String, MethodDef)], &[String]) = match interp.oo.obj_get(key) {
            Some(o) => (o.methods(), o.hidden()),
            None => (&[], &[]),
        };
        return methods_replay(methods, hidden, private);
    }
    all_methods_value(interp, key, private, walk_visible(interp, key))
}

fn scope_matches(scope: &str, exported: bool, private: bool) -> bool {
    match scope {
        "public" => exported && !private,
        "unexported" => !exported && !private,
        _ => private,
    }
}

fn scope_listing<'a>(entries: impl Iterator<Item = (&'a str, bool, bool)>, scope: &str) -> Value {
    let mut names: Vec<String> = Vec::new();
    for (name, exported, private) in entries {
        if scope_matches(scope, exported, private) && !names.iter().any(|n| n == name) {
            names.push(name.to_string());
        }
    }
    let ordered: Vec<String> = tcl_order(names.iter().map(String::as_str))
        .into_iter()
        .map(str::to_string)
        .collect();
    strs_value(&ordered)
}

/// `-scope public|unexported|private` 清单面（Tcl 9.1 TIP 500）； `-scope` 强制 recurse=false（`-all` 被忽略）——自有表精确匹配。
pub(super) fn methods_scope(interp: &Interp, key: &str, _all: bool, scope: &str) -> Value {
    let entries = interp.oo.obj_get(key).into_iter().flat_map(|o| {
        o.methods()
            .iter()
            .map(|(n, d)| (n.as_str(), d.exported, d.private))
    });
    scope_listing(entries, scope)
}

/// 类侧 `-scope` 清单（TIP 500）。
pub(super) fn class_methods_scope(interp: &Interp, key: &str, _all: bool, scope: &str) -> Value {
    let entries = interp.oo.class_of(key).into_iter().flat_map(|cl| {
        cl.methods
            .iter()
            .map(|(n, d)| (n.as_str(), d.exported, d.private))
    });
    scope_listing(entries, scope)
}

/// Instance-method names of a class (own, or the full chain with `-all`).
pub(super) fn class_methods_listing(
    interp: &Interp,
    key: &str,
    all: bool,
    private: bool,
    local_private: bool,
) -> Value {
    if local_private {
        return Value::from_list(&[]);
    }
    if !all {
        let (methods, hidden): (&[(String, MethodDef)], &[String]) = match interp.oo.class_of(key) {
            Some(cl) => (&cl.methods, &cl.hidden),
            None => (&[], &[]),
        };
        return methods_replay(methods, hidden, private);
    }
    all_methods_value(interp, key, private, class_walk_visible(interp, key))
}

fn push_masked(masked: &mut Vec<String>, hidden: &[String]) {
    for h in hidden {
        push_unique(masked, h);
    }
}

fn push_walk_methods(
    methods: &[(String, MethodDef)],
    owner: Owner,
    vars: Option<Rc<[String]>>,
    masked: &[String],
    seen: &mut Vec<String>,
    out: &mut Vec<(String, ChainEntry, bool)>,
) {
    for (name, def) in methods {
        if def.private || seen.iter().any(|s| s == name) {
            continue;
        }
        seen.push(name.clone());
        out.push((
            name.clone(),
            ChainEntry::new(owner, def.clone(), name.clone(), vars.clone()),
            masked.contains(name),
        ));
    }
}

pub(super) fn walk_visible(interp: &Interp, key: &str) -> Vec<(String, ChainEntry, bool)> {
    let mut out: Vec<(String, ChainEntry, bool)> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut masked: Vec<String> = Vec::new();
    if let Some(obj) = interp.oo.obj_get(key) {
        push_masked(&mut masked, obj.hidden());
        push_walk_methods(
            obj.methods(),
            Owner::Object,
            obj.variables_opt().cloned(),
            &masked,
            &mut seen,
            &mut out,
        );
        for m in obj.mixins() {
            class_walk_push(interp, m, &mut masked, &mut seen, &mut out);
        }
        let cls = interp.oo.name_of(obj.class).to_string();
        class_walk_push(interp, &cls, &mut masked, &mut seen, &mut out);
    }
    out
}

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
        push_masked(masked, &cls.hidden);
        for mx in &cls.mixins {
            for c2 in linearize(interp, mx) {
                if let Some(mcls) = interp.oo.class_of(&c2) {
                    let m2 = interp.oo.lookup_name(&c2).expect("mixin class interned");
                    push_masked(masked, &mcls.hidden);
                    push_walk_methods(
                        &mcls.methods,
                        Owner::Class(m2),
                        Some(Rc::clone(&mcls.variables)),
                        masked,
                        seen,
                        out,
                    );
                }
            }
        }
        push_walk_methods(
            &cls.methods,
            Owner::Class(cid),
            Some(Rc::clone(&cls.variables)),
            masked,
            seen,
            out,
        );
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

pub(super) fn call_chain_item(kind: &str, name: &str, owner: &str, detail: &str) -> Value {
    str_list(&[kind, name, owner, detail])
}

/// Core-behaviour descriptor word (`None` for Tcl/forward methods).
fn method_kind_desc(interp: &Interp, kind: &MethodKind) -> Option<String> {
    match kind {
        MethodKind::Builtin(b) => Some(format!("core method: \"{b}\"")),
        MethodKind::Slot(n) => Some(format!("core method: {n} slot")),
        MethodKind::SlotAccessor { slot, which, .. } => {
            let name = interp.oo.name_of(*slot);
            let decl = name.strip_prefix("::oo::").unwrap_or(name);
            let which = match *which {
                SLOT_GETTER => "Getter",
                SLOT_SETTER => "Setter",
                _ => "Resolver",
            };
            Some(format!("core method: {decl} {which}"))
        }
        _ => None,
    }
}

pub(super) fn call_entry_detail(interp: &Interp, def: &MethodDef) -> String {
    method_kind_desc(interp, &def.kind).unwrap_or_else(|| "method".to_string())
}

pub(super) fn owner_word<'a>(interp: &'a Interp, owner: &Owner) -> &'a str {
    match owner {
        Owner::Object => "object",
        Owner::Class(cid) => interp.oo.name_of(*cid),
    }
}

pub(super) fn class_call_chain(
    interp: &Interp,
    key: &str,
    method: &str,
    include_private: bool,
) -> Vec<ChainEntry> {
    let mut out: Vec<ChainEntry> = Vec::new();
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    let mut hidden: HashSet<String> = HashSet::default();
    let forced: HashSet<String> = linearize(interp, key)
        .iter()
        .filter_map(|c| interp.oo.class_of(c))
        .flat_map(|cl| cl.exported_extra.iter().cloned())
        .collect();
    let mut push = |class: &str| {
        push_class_entry(
            interp,
            class,
            method,
            include_private,
            &mut hidden,
            &forced,
            &mut out,
        );
    };
    if let Some(cls) = interp.oo.class_of(key) {
        for c in cls.mixins.iter().flat_map(|m| linearize(interp, m)) {
            push(&c);
        }
    }
    for c in linearize(interp, key) {
        if let Some(cl) = interp.oo.class_of(&c) {
            for c2 in cl.mixins.iter().flat_map(|mx| linearize(interp, mx)) {
                push(&c2);
            }
        }
        push(&c);
    }
    out
}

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
    let blank = cls.exported_extra.iter().any(|n| n == method);
    match cls.methods.iter().find(|(n, _)| n == method) {
        Some((_, def)) if !def.private => {
            if flags & WALK_KNOWN_STATE == 0 {
                if !def.exported && public {
                    return;
                }
                flags |= WALK_KNOWN_STATE;
            }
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
    out.push(ChainEntry::new(owner, def, method, vars));
}

fn pub_view_chain(interp: &Interp, key: &str, method: &str) -> Vec<ChainEntry> {
    let Some(obj) = interp.oo.obj_get(key) else {
        return Vec::new();
    };
    let self_cls = interp.oo.name_of(obj.class).to_string();
    let obj_blank = obj.exported_extra().iter().any(|n| n == method);
    let mut out: Vec<ChainEntry> = Vec::new();
    for pass in [WALK_BUILDING_MIXINS, 0] {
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
        for m in obj.mixins() {
            pub_class_walk(interp, m, method, true, flags | 1, &mut out, 0);
        }
        if !blocked {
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
            pub_class_walk(interp, &self_cls, method, true, flags, &mut out, 0);
        }
    }
    out
}

fn pub_view_chain_class(interp: &Interp, class_key: &str, method: &str) -> Vec<ChainEntry> {
    let mut out: Vec<ChainEntry> = Vec::new();
    for pass in [WALK_BUILDING_MIXINS, 0] {
        pub_class_walk(interp, class_key, method, true, pass, &mut out, 0);
    }
    out
}

fn merge_filter_declarers(interp: &Interp, class: &str, out: &mut Vec<(String, String)>) {
    let mut seen: Vec<(String, String)> = Vec::new();
    collect_filter_names(interp, class, 0, &mut seen);
    for pf in seen {
        if !out.iter().any(|(n, _)| n == &pf.0) {
            out.push(pf);
        }
    }
}

pub(super) fn filter_declarers(
    interp: &Interp,
    key: &str,
    class_instance: bool,
) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    if class_instance {
        merge_filter_declarers(interp, key, &mut out);
        return out;
    }
    if let Some(o) = interp.oo.obj_get(key) {
        for m in o.mixins() {
            merge_filter_declarers(interp, m, &mut out);
        }
        for f in o.filters() {
            if !out.iter().any(|(n, _)| n == f) {
                out.push((f.clone(), key.to_string()));
            }
        }
        merge_filter_declarers(interp, interp.oo.name_of(o.class), &mut out);
    }
    out
}

fn chain_item(interp: &Interp, kind: &str, name: &str, e: &ChainEntry) -> Value {
    call_chain_item(
        kind,
        name,
        owner_word(interp, &e.owner),
        &call_entry_detail(interp, &e.def),
    )
}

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
    for (fname, _) in filter_declarers(interp, key, class_instance) {
        for e in unrestricted(&fname) {
            items.push(chain_item(interp, "filter", &fname, &e));
        }
    }
    let chain = if class_instance {
        pub_view_chain_class(interp, key, method)
    } else {
        pub_view_chain(interp, key, method)
    };
    if chain.is_empty() {
        for e in unrestricted("unknown") {
            items.push(chain_item(interp, "unknown", "unknown", &e));
        }
    } else {
        for e in &chain {
            items.push(chain_item(interp, "method", method, e));
        }
    }
    Value::from_list(&items)
}

/// Definition of a method looked up on an object's dispatch chain.
pub(super) fn object_method_def(interp: &Interp, key: &str, method: &str) -> Option<MethodDef> {
    interp.oo.obj_get(key).and_then(|o| {
        o.methods()
            .iter()
            .find(|(n, _)| n == method)
            .map(|(_, d)| d.clone())
    })
}

/// methodtype/definition/forward 的类侧：只查**自有**方法表（含核心 方法——mt8/mt9 的 `core method: "…"` 形依赖此处不跳过 Builtin）。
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

fn params_value(params: &[(String, Option<String>)]) -> Value {
    let params: Vec<Value> = params
        .iter()
        .map(|(name, default)| match default {
            Some(d) => Value::from_list(&[Value::from_str(name), Value::from_str(d)]),
            None => Value::from_str(name),
        })
        .collect();
    Value::from_list(&params)
}

fn method_info_result(
    interp: &Interp,
    def: Option<MethodDef>,
    name: &str,
    methodtype: bool,
) -> Result<Value> {
    match def {
        Some(def) if methodtype => Ok(method_type_value(interp, &def)),
        Some(def) => Ok(method_def_value(interp, &def)),
        None => Err(Error::Msg(format!("unknown method \"{name}\""))),
    }
}

fn forward_info_result(interp: &Interp, def: Option<MethodDef>, name: &str) -> Result<Value> {
    match def {
        Some(def) => Ok(method_forward_words(interp, &def)),
        None => Err(Error::Msg(format!("unknown method \"{name}\""))),
    }
}

pub(super) fn method_def_value(interp: &Interp, def: &MethodDef) -> Value {
    Value::from_list(&[
        params_value(&def.params),
        Value::from_str(interp.oo.name_of(def.body)),
    ])
}

/// usage 前缀拼接：`info class` + sub → "info class forward"； `::oo::InfoClass::forward`（自带 sub 尾）→ 原样（di8：不重复）。
pub(super) fn usage_of(prefix: &str, sub: &str) -> String {
    if prefix.ends_with(sub) {
        prefix.to_string()
    } else {
        format!("{} {}", prefix, sub)
    }
}

/// methodtype 的结果值：自有核心方法 = `core method: "<name>"`（mt8/ mt9 oracle 形），其余按 method_def_type。
pub(super) fn method_type_value(interp: &Interp, def: &MethodDef) -> Value {
    match method_kind_desc(interp, &def.kind) {
        Some(s) => Value::from_str(&s),
        None => Value::from_str(method_def_type(def)),
    }
}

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
        MethodKind::Builtin(_) => "core method",
        MethodKind::Forward { .. } => "forward",
    }
}

pub(super) fn resolve_class_arg(
    interp: &mut Interp,
    typed: &str,
) -> std::result::Result<String, Error> {
    let key = resolve_object_key(interp, typed)
        .map(str::to_string)
        .ok_or_else(|| does_not_refer!(interp, true, typed))?;
    if interp.oo.is_class(&key) {
        Ok(key)
    } else {
        let code = ec::lookup_class(typed);
        Err(oo_error(
            interp,
            &code,
            format!("\"{typed}\" is not a class"),
        ))
    }
}

fn class_fields<F: FnOnce(&ClassPart) -> Vec<String>>(
    interp: &Interp,
    key: &str,
    f: F,
) -> Vec<String> {
    interp.oo.class_of(key).map(f).unwrap_or_default()
}

fn object_fields<F: FnOnce(&OoObject) -> Vec<String>>(
    interp: &Interp,
    key: &str,
    f: F,
) -> Vec<String> {
    interp.oo.obj_get(key).map(f).unwrap_or_default()
}

fn resolve_typed(interp: &mut Interp, typed: &str, class_mode: bool) -> Result<String> {
    if class_mode {
        resolve_class_arg(interp, typed)
    } else {
        resolve_object_arg(interp, typed)
    }
}

fn object_vars(interp: &Interp, key: &str, pattern: Option<&str>) -> Vec<String> {
    let ns = object_ns_of(interp, key);
    let prefix = format!("{}::", ns.trim_start_matches(':'));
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
            if let Some(t) = v.strip_prefix(&prefix) {
                if !names.iter().any(|n| n == t) {
                    names.push(t.to_string());
                }
            }
        }
    }
    names.retain(|n| {
        let k = interp.follow_flat_key(format!("{prefix}{n}"));
        interp.global_has(&k) || interp.global_is_array(&k)
    });
    if let Some(pat) = pattern {
        names.retain(|n| crate::interp::glob_match(pat, n));
    }
    names.sort();
    names.dedup();
    names
}

pub(super) fn info_object(interp: &mut Interp, args: &[Value], prefix: &str) -> Result<Value> {
    info_dispatch(interp, args, prefix, false)
}

pub(super) fn info_class(interp: &mut Interp, args: &[Value], prefix: &str) -> Result<Value> {
    info_dispatch(interp, args, prefix, true)
}

fn info_dispatch(
    interp: &mut Interp,
    args: &[Value],
    prefix: &str,
    class_mode: bool,
) -> Result<Value> {
    let n = args.len();
    if n < 3 {
        return Err(wrong_args(prefix, 3, n, "subcommand ?arg ...?"));
    }
    let word = args[2].as_str();
    let subs = if class_mode {
        CLASS_SUBCMDS
    } else {
        OBJECT_SUBCMDS
    };
    let Some(sub) = resolve_sub(word, subs) else {
        return Err(unknown_sub_error(word, subs));
    };
    match sub {
        "namespace" => {
            arity_eq!(prefix, n, sub, 4, "objName");
            let key = resolve_object_arg(interp, args[3].as_str())?;
            Ok(Value::from_str(object_ns_of(interp, &key)))
        }
        "class" => {
            arity_range!(prefix, n, sub, 4, 5, "objName ?className?");
            let key = resolve_object_arg(interp, args[3].as_str())?;
            let cls = object_class_of(interp, &key);
            if n == 5 {
                let want = resolve_class_arg(interp, args[4].as_str())?;
                Ok(Value::from_bool(class_hierarchy_contains(
                    interp, &cls, &want,
                )))
            } else {
                Ok(Value::from_str(&cls))
            }
        }
        "vars" => {
            arity_range!(prefix, n, sub, 4, 5, "objName ?pattern?");
            let key = resolve_object_arg(interp, args[3].as_str())?;
            Ok(strs_value(&object_vars(
                interp,
                &key,
                args.get(4).map(Value::as_str),
            )))
        }
        "methods" => {
            if class_mode {
                arity_min!(prefix, n, sub, 4, "className", raw);
            } else {
                arity_min!(prefix, n, sub, 4, "objName");
            }
            let key = resolve_typed(interp, args[3].as_str(), class_mode)?;
            let flags = parse_method_flags(args)?;
            if let Some(sc) = flags.scope.as_deref() {
                return Ok(if class_mode {
                    class_methods_scope(interp, &key, flags.all, sc)
                } else {
                    methods_scope(interp, &key, flags.all, sc)
                });
            }
            Ok(if class_mode {
                class_methods_listing(interp, &key, flags.all, flags.private, flags.local_private)
            } else {
                methods_listing(
                    interp,
                    &key,
                    flags.all,
                    flags.private || flags.local_private,
                )
            })
        }
        "mixins" | "filters" => {
            let usage = if class_mode { "className" } else { "objName" };
            arity_eq!(prefix, n, sub, 4, usage);
            let key = resolve_typed(interp, args[3].as_str(), class_mode)?;
            let mixins = sub == "mixins";
            let items = if class_mode {
                class_fields(interp, &key, |c| {
                    if mixins {
                        c.mixins.clone()
                    } else {
                        c.filters.clone()
                    }
                })
            } else {
                object_fields(interp, &key, |o| {
                    if mixins {
                        o.mixins().to_vec()
                    } else {
                        o.filters().to_vec()
                    }
                })
            };
            Ok(strs_value(&items))
        }
        "variables" => {
            let usage = if class_mode {
                "className ?-private?"
            } else {
                "objName ?-private?"
            };
            arity_range!(prefix, n, sub, 4, 5, usage);
            let private = private_flag(args)?;
            let key = resolve_typed(interp, args[3].as_str(), class_mode)?;
            let items = if class_mode {
                class_fields(interp, &key, |c| {
                    if private {
                        c.private_variables.clone()
                    } else {
                        (*c.variables).to_vec()
                    }
                })
            } else {
                object_fields(interp, &key, |o| {
                    if private {
                        o.private_variables().to_vec()
                    } else {
                        o.variables_opt().map(|v| v.to_vec()).unwrap_or_default()
                    }
                })
            };
            Ok(strs_value(&items))
        }
        "properties" => {
            if class_mode {
                arity_min!(
                    prefix,
                    n,
                    sub,
                    4,
                    "className ?-all|-readable|-writable?",
                    raw
                );
            } else {
                arity_min!(prefix, n, sub, 4, "objName ?options...?");
            }
            let key = resolve_typed(interp, args[3].as_str(), class_mode)?;
            let (all, writable) = parse_property_flags(&args[4..])?;
            let out = if all {
                if class_mode {
                    all_class_props(interp, &key, writable)
                } else {
                    all_object_props(interp, key.as_str(), writable)
                }
            } else {
                sorted_own_props(interp, &key, writable, class_mode)
            };
            Ok(strs_value(&out))
        }
        "creationid" => {
            arity_eq!(prefix, n, sub, 4, "objName");
            let key = resolve_object_arg(interp, args[3].as_str())?;
            Ok(Value::from_str(&object_epoch(interp, &key).to_string()))
        }
        "isa" => {
            arity_min!(prefix, n, sub, 5, "category objName ?arg ...?", raw);
            const ISA_CATS: &str = "class metaclass mixin object typeof";
            let cat = args[3].as_str();
            let Some(category) = resolve_sub(cat, ISA_CATS) else {
                let msg = format!(
                    "bad category \"{cat}\": must be {}",
                    render_words_oxford(ISA_CATS)
                );
                return Err(Error::Msg(msg));
            };
            let (min_args, usage) = match category {
                "mixin" | "typeof" => (6usize, "objName className"),
                _ => (5usize, "objName"),
            };
            if n != min_args {
                let name = format!("{} {}", usage_of(prefix, sub), category);
                return Err(wrong_args(name, min_args, n, usage));
            }
            let Some(key) = resolve_object_key(interp, args[4].as_str()) else {
                return Ok(Value::from_str("0"));
            };
            let key = key.to_string();
            let result = match category {
                "class" => interp.oo.is_class(&key),
                "object" => interp.oo.obj_contains(key.as_str()),
                "metaclass" => {
                    key == "::oo::class"
                        || interp.oo.is_class(&key)
                            && linearize(interp, &key).iter().any(|c| c == "::oo::class")
                }
                "mixin" => resolve_object_key(interp, args[5].as_str()).is_some_and(|t| {
                    interp
                        .oo
                        .obj_get(&key)
                        .is_some_and(|o| o.mixins().iter().any(|m| m.as_str() == t))
                }),
                "typeof" => resolve_object_key(interp, args[5].as_str()).is_some_and(|t| {
                    interp.oo.obj_get(&key).is_some_and(|o| {
                        class_hierarchy_contains(interp, interp.oo.name_of(o.class), t)
                    })
                }),
                _ => false,
            };
            Ok(Value::from_bool(result))
        }
        "superclasses" => {
            arity_eq!(prefix, n, sub, 4, "className");
            let key = resolve_class_arg(interp, args[3].as_str())?;
            let supers = class_fields(interp, &key, |c| c.superclasses.clone());
            Ok(strs_value(&supers))
        }
        "subclasses" => {
            arity_range!(prefix, n, sub, 4, 5, "className ?pattern?", raw);
            let key = resolve_class_arg(interp, args[3].as_str())?;
            let pattern = args.get(4).map(Value::as_str);
            let out: Vec<String> = interp
                .oo
                .creation_order
                .iter()
                .filter_map(|&kid| {
                    let kname = interp.oo.name_of(kid);
                    if kname == key.as_str()
                        || pattern.is_some_and(|p| !crate::interp::util::glob_match(p, kname))
                    {
                        return None;
                    }
                    let c = interp.oo.class_of(kname)?;
                    (c.superclasses.iter().any(|s| s == &key) || c.mixins.iter().any(|m| m == &key))
                        .then(|| kname.to_string())
                })
                .collect();
            Ok(strs_value(&out))
        }
        "instances" => {
            raw_arity_eq!(prefix, n, sub, 4, "className");
            let key = resolve_class_arg(interp, args[3].as_str())?;
            let key_id = interp.oo.intern_name(&key);
            let out: Vec<String> = interp
                .oo
                .creation_order
                .iter()
                .filter_map(|&kid| {
                    let kname = interp.oo.name_of(kid);
                    interp
                        .oo
                        .obj_get(kname)
                        .is_some_and(|o| o.class == key_id || o.mixins().iter().any(|m| *m == key))
                        .then(|| kname.to_string())
                })
                .collect();
            Ok(strs_value(&out))
        }
        "definitionnamespace" => {
            arity_range!(prefix, n, sub, 4, 5, "className ?kind?");
            let key = resolve_class_arg(interp, args[3].as_str())?;
            let kind = if n == 5 {
                resolve_kind_arg(interp, args[4].as_str())?
            } else {
                "-class"
            };
            let ns = interp.oo.class_of(&key).and_then(|c| {
                if kind == "-class" {
                    c.defns_class.clone()
                } else {
                    c.defns_instance.clone()
                }
            });
            Ok(ns.map_or_else(Value::empty, |s| Value::from_str(&s)))
        }
        "constructor" | "destructor" => {
            arity_eq!(prefix, n, sub, 4, "className");
            let key = resolve_class_arg(interp, args[3].as_str())?;
            let cls = interp.oo.class_of(&key);
            if sub == "destructor" {
                return Ok(cls
                    .and_then(|c| c.destructor.as_ref())
                    .map_or_else(Value::empty, |d| Value::from_str(interp.oo.name_of(d.body))));
            }
            Ok(match cls.and_then(|c| c.constructor.as_ref()) {
                Some(d) => Value::from_list(&[
                    params_value(&d.params),
                    Value::from_str(interp.oo.name_of(d.body)),
                ]),
                None => Value::from_list(&[]),
            })
        }
        "call" => {
            let usage = if class_mode {
                "className methodName"
            } else {
                "objName methodName"
            };
            arity_eq!(prefix, n, sub, 5, 3, usage);
            let key = resolve_typed(interp, args[3].as_str(), class_mode)?;
            Ok(call_chain_desc(interp, &key, args[4].as_str(), class_mode))
        }
        "methodtype" | "definition" => {
            let usage = if class_mode {
                "className methodName"
            } else {
                "objName methodName"
            };
            arity_eq!(prefix, n, sub, 5, usage);
            let key = resolve_typed(interp, args[3].as_str(), class_mode)?;
            let name = args[4].as_str();
            let def = if class_mode {
                own_class_method_def(interp, &key, name)
            } else {
                object_method_def(interp, &key, name)
            };
            method_info_result(interp, def, name, sub == "methodtype")
        }
        "forward" => {
            let usage = if class_mode {
                "className methodName"
            } else {
                "objName methodName"
            };
            arity_eq!(prefix, n, sub, 5, usage);
            let key = resolve_typed(interp, args[3].as_str(), class_mode)?;
            let name = args[4].as_str();
            let def = if class_mode {
                own_class_method_def(interp, &key, name)
            } else {
                object_method_def(interp, &key, name)
            };
            forward_info_result(interp, def, name)
        }
        _ => Err(unknown_sub_error(word, subs)),
    }
}
