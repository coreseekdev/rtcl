//! TclOO introspection: `info object`, `info class`, `::oo::InfoObject`, and `::oo::InfoClass`.

use super::*;
use rtcl_vm::interp::commands::list::set_error_code;
use rtcl_vm::interp::error_code as ec;
use rtcl_vm::interp::tclhash::tcl_order;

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
        let word = oo!(interp)
            .slot_words
            .get(key)
            .cloned()
            .unwrap_or_else(|| key.rsplit("::").next().unwrap_or(key).to_string());
        sub.push(Value::from_str(&word));
    }
    sub.extend_from_slice(&args[1..]);
    let prefix = args[0].as_str();
    if is_class {
        info_class(interp, &sub, prefix)
    } else {
        info_object(interp, &sub, prefix)
    }
}

macro_rules! info_class_range {
    ($interp:expr, $args:expr, $prefix:expr, $n:expr, $sub:expr, $hi:expr, $usage:expr; $key:ident => $body:expr) => {{
        arity_range_check($prefix, $sub, $n, 4, $hi, $usage, true)?;
        let $key = resolve_class_arg($interp, $args[3].as_str())?;
        Ok($body)
    }};
}

macro_rules! info_class4_raw {
    ($interp:expr, $args:expr, $prefix:expr, $n:expr, $sub:expr, $usage:expr; $key:ident => $body:expr) => {{
        arity_eq($prefix, $sub, $n, 4, 4, $usage)?;
        let $key = resolve_class_arg($interp, $args[3].as_str())?;
        Ok($body)
    }};
}

#[inline]
pub(super) extern "Rust" fn cmd_oo_infoclass(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    dispatch_info_entry(interp, args, "class", true, false)
}
#[inline]
pub(super) extern "Rust" fn cmd_oo_infoclass_sub(
    interp: &mut Interp,
    args: &[Value],
) -> Result<Value> {
    dispatch_info_entry(interp, args, "class", true, true)
}
/// `::oo::InfoObject` — see [`cmd_oo_infoclass`].
#[inline]
pub(super) extern "Rust" fn cmd_oo_infoobject(
    interp: &mut Interp,
    args: &[Value],
) -> Result<Value> {
    dispatch_info_entry(interp, args, "object", false, false)
}
/// `::oo::InfoObject::<sub>` — see [`cmd_oo_infoclass_sub`].
#[inline]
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

#[inline]
fn sub_err(prefix: &str, sub: &str, min: usize, got: usize, usage: &str) -> Error {
    wrong_args(usage_of(prefix, sub), min, got, usage)
}
#[inline]
fn raw_sub_err(prefix: &str, sub: &str, min: usize, got: usize, usage: &str) -> Error {
    wrong_args(format!("{prefix} {sub}"), min, got, usage)
}

#[inline]
fn arity_eq(prefix: &str, sub: &str, n: usize, eq: usize, min: usize, usage: &str) -> Result<()> {
    if n != eq {
        Err(sub_err(prefix, sub, min, n, usage))
    } else {
        Ok(())
    }
}
#[inline]
fn arity_min_check(
    prefix: &str,
    sub: &str,
    n: usize,
    min: usize,
    usage: &str,
    raw: bool,
) -> Result<()> {
    if n < min {
        Err(if raw {
            raw_sub_err(prefix, sub, min, n, usage)
        } else {
            sub_err(prefix, sub, min, n, usage)
        })
    } else {
        Ok(())
    }
}
#[inline]
fn arity_range_check(
    prefix: &str,
    sub: &str,
    n: usize,
    lo: usize,
    hi: usize,
    usage: &str,
    raw: bool,
) -> Result<()> {
    if n < lo || n > hi {
        Err(if raw {
            raw_sub_err(prefix, sub, lo, n, usage)
        } else {
            sub_err(prefix, sub, lo, n, usage)
        })
    } else {
        Ok(())
    }
}

macro_rules! info_obj4 {
    ($interp:expr, $args:expr, $prefix:expr, $n:expr, $sub:expr, $usage:expr; $key:ident => $body:expr) => {{
        arity_eq($prefix, $sub, $n, 4, 4, $usage)?;
        let $key = resolve_object_arg($interp, $args[3].as_str())?;
        Ok($body)
    }};
}

macro_rules! info_class4 {
    ($interp:expr, $args:expr, $prefix:expr, $n:expr, $sub:expr, $usage:expr; $key:ident => $body:expr) => {{
        arity_eq($prefix, $sub, $n, 4, 4, $usage)?;
        let $key = resolve_class_arg($interp, $args[3].as_str())?;
        Ok($body)
    }};
}

macro_rules! info_typed4 {
    ($interp:expr, $args:expr, $prefix:expr, $n:expr, $sub:expr, $class_mode:expr, $usage:expr; $key:ident => $body:expr) => {{
        arity_eq($prefix, $sub, $n, 4, 4, $usage)?;
        let $key = resolve_typed($interp, $args[3].as_str(), $class_mode)?;
        Ok($body)
    }};
}

#[inline]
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
                flags.scope = Some(method_scope(v)?);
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

#[inline]
fn parse_property_flags(flags: &[Value]) -> Result<(bool, bool)> {
    flags
        .iter()
        .try_fold((false, false), |(mut all, mut writable), flag| {
            match flag.as_str() {
                "-all" => {
                    all = true;
                    Ok((all, writable))
                }
                "-readable" => {
                    writable = false;
                    Ok((all, writable))
                }
                "-writable" => {
                    writable = true;
                    Ok((all, writable))
                }
                other => Err(Error::Msg(format!(
                    "bad option \"{other}\": must be -all, -readable, or -writable"
                ))),
            }
        })
}
#[inline]
fn private_flag(args: &[Value]) -> Result<bool> {
    match args.get(4).map(Value::as_str) {
        None => Ok(false),
        Some("-private") => Ok(true),
        Some(opt) => Err(Error::Msg(format!(
            "option \"{opt}\" is not exactly \"-private\""
        ))),
    }
}
#[inline]
fn method_scope(v: &str) -> Result<String> {
    if matches!(v, "public" | "unexported" | "private") {
        Ok(v.to_string())
    } else {
        Err(Error::Msg(format!(
            "bad scope \"{v}\": must be private, public, or unexported"
        )))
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

#[inline]
pub(super) fn resolve_object_arg(
    interp: &mut Interp,
    typed: &str,
) -> std::result::Result<String, Error> {
    resolve_object_key(interp, typed)
        .map(|k| k.to_string())
        .ok_or_else(|| does_not_refer!(interp, true, typed))
}
/// 对象/类的 creation epoch（`info object creationid`）。0 只会出现在 非法键上——调用方先做对象解析。
#[inline]
pub(super) fn object_epoch(interp: &Interp, key: &str) -> usize {
    oo!(interp).obj_get(key).map(|o| o.epoch).unwrap_or(0)
}

fn methods_replay(methods: &[(String, MethodDef)], hidden: &[String], private: bool) -> Value {
    let replay: Vec<(&str, bool, bool)> = methods
        .iter()
        .map(|(n, d)| (n.as_str(), d.exported, d.private))
        .chain(hidden.iter().map(|h| (h.as_str(), false, false)))
        .collect();
    let names: Vec<String> = tcl_order(replay.iter().map(|(n, _, _)| *n))
        .into_iter()
        .filter(|name| {
            replay
                .iter()
                .find(|(n, _, _)| n == name)
                .is_some_and(|(_, exported, def_private)| !*def_private && (*exported || private))
        })
        .map(str::to_string)
        .collect();
    strs_value(&names)
}

fn all_methods_value(
    interp: &Interp,
    key: &str,
    private: bool,
    walk: Vec<(String, ChainEntry, bool)>,
) -> Value {
    let forced = forced_export_names(interp, key);
    let mut names: Vec<String> = walk
        .into_iter()
        .filter_map(|(name, entry, masked)| {
            if (masked && !private) || entry.def.private {
                return None;
            }
            (!private && !entry.def.exported && !forced.contains(&name))
                .then_some(None)
                .unwrap_or(Some(name))
        })
        .collect();
    names.sort();
    names.dedup();
    strs_value(&names)
}

#[inline]
pub(super) fn methods_listing(interp: &Interp, key: &str, all: bool, private: bool) -> Value {
    if all {
        all_methods_value(interp, key, private, walk_visible(interp, key))
    } else {
        match oo!(interp).obj_get(key) {
            Some(o) => methods_replay(o.methods(), o.hidden(), private),
            None => methods_replay(&[], &[], private),
        }
    }
}

fn scope_matches(scope: &str, exported: bool, private: bool) -> bool {
    match scope {
        "public" => exported && !private,
        "unexported" => !exported && !private,
        _ => private,
    }
}

#[inline]
fn scope_listing<'a>(entries: impl Iterator<Item = (&'a str, bool, bool)>, scope: &str) -> Value {
    Value::from_list(
        &tcl_order(entries.filter_map(|(name, exported, private)| {
            scope_matches(scope, exported, private).then_some(name)
        }))
        .into_iter()
        .map(Value::from_str)
        .collect::<Vec<_>>(),
    )
}

// `-scope public|unexported|private` 清单面（Tcl 9.1 TIP 500）； `-scope` 强制 recurse=false（`-all` 被忽略）——自有表精确匹配。
#[inline]
pub(super) fn methods_scope(interp: &Interp, key: &str, _all: bool, scope: &str) -> Value {
    scope_listing(
        oo!(interp).obj_get(key).into_iter().flat_map(|o| {
            o.methods()
                .iter()
                .map(|(n, d)| (n.as_str(), d.exported, d.private))
        }),
        scope,
    )
}
#[inline]
pub(super) fn class_methods_scope(interp: &Interp, key: &str, _all: bool, scope: &str) -> Value {
    scope_listing(
        oo!(interp).class_of(key).into_iter().flat_map(|cl| {
            cl.methods
                .iter()
                .map(|(n, d)| (n.as_str(), d.exported, d.private))
        }),
        scope,
    )
}
#[inline]
pub(super) fn class_methods_listing(
    interp: &Interp,
    key: &str,
    all: bool,
    private: bool,
    local_private: bool,
) -> Value {
    if local_private {
        Value::from_list(&[])
    } else if all {
        all_methods_value(interp, key, private, class_walk_visible(interp, key))
    } else {
        match oo!(interp).class_of(key) {
            Some(cl) => methods_replay(&cl.methods, &cl.hidden, private),
            None => methods_replay(&[], &[], private),
        }
    }
}
#[inline]
fn push_masked(masked: &mut Vec<String>, hidden: &[String]) {
    hidden.iter().for_each(|h| push_unique(masked, h))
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
    let (mut out, mut seen, mut masked) = (Vec::new(), Vec::new(), Vec::new());
    let st = oo!(interp);
    let Some(obj) = st.obj_get(key) else {
        return out;
    };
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
    class_walk_push(
        interp,
        st.name_of(obj.class),
        &mut masked,
        &mut seen,
        &mut out,
    );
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
        let Some(cls) = oo!(interp).class_of(&c).cloned() else {
            continue;
        };
        let cid = oo!(interp)
            .lookup_name(&c)
            .expect("linearized class interned");
        push_masked(masked, &cls.hidden);
        for mx in &cls.mixins {
            for c2 in linearize(interp, mx) {
                if let Some(mcls) = oo!(interp).class_of(&c2).cloned() {
                    let m2 = oo!(interp).lookup_name(&c2).expect("mixin class interned");
                    push_masked(masked, &mcls.hidden);
                    let vars = Some(Rc::clone(&mcls.variables));
                    push_walk_methods(&mcls.methods, Owner::Class(m2), vars, masked, seen, out);
                }
            }
        }
        let vars = Some(Rc::clone(&cls.variables));
        push_walk_methods(&cls.methods, Owner::Class(cid), vars, masked, seen, out);
    }
}

/// 类侧 `-all` 清单 walk（TclOOGetSortedClassMethodList）。
pub(super) fn class_walk_visible(interp: &Interp, key: &str) -> Vec<(String, ChainEntry, bool)> {
    let (mut out, mut seen, mut masked) = (Vec::new(), Vec::new(), Vec::new());
    class_walk_push(interp, key, &mut masked, &mut seen, &mut out);
    out
}

#[inline]
pub(super) fn call_chain_item(kind: &str, name: &str, owner: &str, detail: &str) -> Value {
    str_list(&[kind, name, owner, detail])
}
/// Core-behaviour descriptor word (`None` for Tcl/forward methods).
#[inline]
fn method_kind_desc(interp: &Interp, kind: &MethodKind) -> Option<String> {
    match kind {
        MethodKind::Builtin(b) => Some(format!("core method: \"{b}\"")),
        MethodKind::Slot(n) => Some(format!("core method: {n} slot")),
        MethodKind::SlotAccessor { slot, which, .. } => {
            let name = oo!(interp).name_of(*slot).to_string();
            Some(format!(
                "core method: {} {}",
                name.strip_prefix("::oo::").unwrap_or(&name),
                match *which {
                    SLOT_GETTER => "Getter",
                    SLOT_SETTER => "Setter",
                    _ => "Resolver",
                }
            ))
        }
        _ => None,
    }
}
#[inline]
pub(super) fn call_entry_detail(interp: &Interp, def: &MethodDef) -> String {
    method_kind_desc(interp, &def.kind).unwrap_or_else(|| "method".to_string())
}

pub(super) fn owner_word(interp: &Interp, owner: &Owner) -> String {
    match owner {
        Owner::Object => "object".to_string(),
        Owner::Class(cid) => oo!(interp).name_of(*cid).to_string(),
    }
}

pub(super) fn class_call_chain(
    interp: &Interp,
    key: &str,
    method: &str,
    include_private: bool,
) -> Vec<ChainEntry> {
    let mut out: Vec<ChainEntry> = Vec::new();
    let mut hidden: HashSet<String> = HashSet::default();
    let forced: HashSet<String> = linearize(interp, key)
        .iter()
        .filter_map(|c| oo!(interp).class_of(c).cloned())
        .flat_map(|cl| cl.exported_extra.clone())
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
    let mixins = |class: &str| {
        oo!(interp)
            .class_of(class)
            .map(|c| c.mixins.clone())
            .unwrap_or_default()
    };
    for m in mixins(key) {
        for c in linearize(interp, &m) {
            push(&c);
        }
    }
    for c in linearize(interp, key) {
        for mx in mixins(&c) {
            for c2 in linearize(interp, &mx) {
                push(&c2);
            }
        }
        push(&c);
    }
    out
}

const WALK_BUILDING_MIXINS: u8 = 2;
const WALK_KNOWN_STATE: u8 = 4;

fn pub_class_walk(
    interp: &Interp,
    class: &str,
    method: &str,
    public: bool,
    mut flags: u8,
    out: &mut Vec<ChainEntry>,
    depth: usize,
) {
    const TRAVERSED_MIXIN: u8 = 1;
    if depth > 64 {
        return;
    }
    let Some(cls) = oo!(interp).class_of(class).cloned() else {
        return;
    };
    let recurse = |class: &str, flags: u8, out: &mut Vec<ChainEntry>| {
        pub_class_walk(interp, class, method, public, flags, out, depth + 1)
    };
    for m in &cls.mixins {
        recurse(m, flags | TRAVERSED_MIXIN, out);
    }
    let known = flags & WALK_KNOWN_STATE != 0;
    let def = cls
        .methods
        .iter()
        .find(|(n, _)| n == method)
        .map(|(_, d)| d)
        .filter(|d| !d.private);
    if let Some(def) = def {
        if !known {
            if !def.exported && public {
                return;
            }
            flags |= WALK_KNOWN_STATE;
        }
        if (flags & WALK_BUILDING_MIXINS == 0) == (flags & TRAVERSED_MIXIN == 0) {
            let cid = oo!(interp).lookup_name(class).expect("walk class interned");
            let vars = Some(Rc::clone(&cls.variables));
            push_pub_entry(Owner::Class(cid), method, def.clone(), vars, out);
        }
    } else if !known && cls.exported_extra.iter().any(|n| n == method) {
        flags |= WALK_KNOWN_STATE;
    }
    for sup in &cls.superclasses {
        recurse(sup, flags, out);
    }
}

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
    } else {
        out.push(ChainEntry::new(owner, def, method, vars));
    }
}

fn pub_view_chain(interp: &Interp, key: &str, method: &str) -> Vec<ChainEntry> {
    let st = oo!(interp);
    let Some(obj) = st.obj_get(key) else {
        return Vec::new();
    };
    let self_cls = st.name_of(obj.class).to_string();
    let obj_blank = obj.exported_extra().iter().any(|n| n == method);
    let obj_def = obj
        .methods()
        .iter()
        .find(|(n, _)| n == method)
        .map(|(_, d)| d);
    let mut out: Vec<ChainEntry> = Vec::new();
    for pass in [WALK_BUILDING_MIXINS, 0] {
        let mut flags = pass;
        let mut blocked = false;
        match obj_def {
            Some(def) if !def.private => {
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
            if let Some(def) = obj_def.filter(|d| !d.private) {
                if (flags & WALK_BUILDING_MIXINS == 0) == (flags & 1 == 0) {
                    let vars = obj.variables_opt().cloned();
                    push_pub_entry(Owner::Object, method, def.clone(), vars, &mut out);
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
    if let Some(o) = oo!(interp).obj_get(key) {
        for m in o.mixins() {
            merge_filter_declarers(interp, m, &mut out);
        }
        for f in o.filters() {
            if !out.iter().any(|(n, _)| n == f) {
                out.push((f.clone(), key.to_string()));
            }
        }
        merge_filter_declarers(interp, oo!(interp).name_of(o.class), &mut out);
    }
    out
}

#[inline]
fn chain_item(interp: &Interp, kind: &str, name: &str, e: &ChainEntry) -> Value {
    call_chain_item(
        kind,
        name,
        &owner_word(interp, &e.owner),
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
    let (kind, name, entries) = if chain.is_empty() {
        ("unknown", "unknown", unrestricted("unknown"))
    } else {
        ("method", method, chain)
    };
    for e in &entries {
        items.push(chain_item(interp, kind, name, e));
    }
    Value::from_list(&items)
}

// Definition of a method looked up on an object's dispatch chain.
#[inline]
pub(super) fn object_method_def(interp: &Interp, key: &str, method: &str) -> Option<MethodDef> {
    oo!(interp).obj_get(key).and_then(|o| {
        o.methods()
            .iter()
            .find(|(n, _)| n == method)
            .map(|(_, d)| d.clone())
    })
}
/// methodtype/definition/forward 的类侧：只查**自有**方法表（含核心 方法——mt8/mt9 的 `core method: "…"` 形依赖此处不跳过 Builtin）。
#[inline]
pub(super) fn own_class_method_def(
    interp: &Interp,
    class_key: &str,
    method: &str,
) -> Option<MethodDef> {
    oo!(interp).class_of(class_key).and_then(|cl| {
        cl.methods
            .iter()
            .find(|(n, _)| n == method)
            .map(|(_, d)| d.clone())
    })
}
#[inline]
pub(super) fn class_method_def(
    interp: &Interp,
    class_key: &str,
    method: &str,
) -> Option<MethodDef> {
    linearize(interp, class_key).into_iter().find_map(|c| {
        oo!(interp)
            .class_of(&c)
            .and_then(|cl| cl.methods.iter().find(|(n, _)| n == method))
            .filter(|(_, d)| !matches!(d.kind, MethodKind::Builtin(_)))
            .map(|(_, d)| d.clone())
    })
}
#[inline]
fn params_value(params: &[(String, Option<String>)]) -> Value {
    Value::from_list(
        &params
            .iter()
            .map(|(name, default)| match default {
                Some(d) => Value::from_list(&[Value::from_str(name), Value::from_str(d)]),
                None => Value::from_str(name),
            })
            .collect::<Vec<_>>(),
    )
}
#[inline]
fn method_info_result(
    interp: &Interp,
    def: Option<MethodDef>,
    name: &str,
    kind: &str,
) -> Result<Value> {
    match def {
        Some(def) => Ok(match kind {
            "methodtype" => method_type_value(interp, &def),
            "forward" => method_forward_words(interp, &def),
            _ => method_def_value(interp, &def),
        }),
        None => Err(Error::Msg(format!("unknown method \"{name}\""))),
    }
}
#[inline]
fn member_usage(class_mode: bool) -> &'static str {
    if class_mode {
        "className methodName"
    } else {
        "objName methodName"
    }
}
#[inline]
pub(super) fn method_def_value(interp: &Interp, def: &MethodDef) -> Value {
    Value::from_list(&[
        params_value(&def.params),
        Value::from_str(oo!(interp).name_of(def.body)),
    ])
}
/// usage 前缀拼接：`info class` + sub → "info class forward"； `::oo::InfoClass::forward`（自带 sub 尾）→ 原样（di8：不重复）。
#[inline]
pub(super) fn usage_of(prefix: &str, sub: &str) -> String {
    if prefix.ends_with(sub) {
        prefix.to_string()
    } else {
        format!("{} {}", prefix, sub)
    }
}
/// methodtype 的结果值：自有核心方法 = `core method: "<name>"`（mt8/ mt9 oracle 形），其余按 method_def_type。
#[inline]
pub(super) fn method_type_value(interp: &Interp, def: &MethodDef) -> Value {
    match method_kind_desc(interp, &def.kind) {
        Some(s) => Value::from_str(&s),
        None => Value::from_str(method_def_type(def)),
    }
}
#[inline]
pub(super) fn method_forward_words(interp: &Interp, def: &MethodDef) -> Value {
    if let MethodKind::Forward { cmd, prefix } = &def.kind {
        Value::from_list(
            &std::iter::once(Value::from_str(cmd))
                .chain(prefix.iter().map(|w| Value::from_str(w)))
                .collect::<Vec<_>>(),
        )
    } else {
        method_def_value(interp, def)
    }
}
#[inline]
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
#[inline]
pub(super) fn resolve_class_arg(
    interp: &mut Interp,
    typed: &str,
) -> std::result::Result<String, Error> {
    resolve_object_key(interp, typed)
        .ok_or_else(|| does_not_refer!(interp, true, typed))
        .and_then(|key| {
            if oo!(interp).is_class(&key) {
                Ok(key)
            } else {
                let code = ec::lookup_class(typed);
                Err(oo_error(
                    interp,
                    &code,
                    format!("\"{typed}\" is not a class"),
                ))
            }
        })
}

#[inline]
fn class_fields<F: FnOnce(&ClassPart) -> Vec<String>>(
    interp: &Interp,
    key: &str,
    f: F,
) -> Vec<String> {
    oo!(interp).class_of(key).map(f).unwrap_or_default()
}
#[inline]
fn object_fields<F: FnOnce(&OoObject) -> Vec<String>>(
    interp: &Interp,
    key: &str,
    f: F,
) -> Vec<String> {
    oo!(interp).obj_get(key).map(f).unwrap_or_default()
}

#[inline]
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
        .filter_map(|k| {
            let base = k[prefix.len()..].split('(').next().unwrap_or("");
            (!base.is_empty()).then(|| base.to_string())
        })
        .collect();
    if let Some(nsi) = interp.ns.namespaces.get(&ns) {
        for v in &nsi.variables {
            if let Some(t) = v.strip_prefix(&prefix) {
                if !names.iter().any(|n| n.as_str() == t) {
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
        names.retain(|n| rtcl_vm::interp::glob_match(pat, n));
    }
    names.sort();
    names.dedup();
    names
}

#[inline]
pub(super) fn info_object(interp: &mut Interp, args: &[Value], prefix: &str) -> Result<Value> {
    info_dispatch(interp, args, prefix, false)
}
#[inline]
pub(super) fn info_class(interp: &mut Interp, args: &[Value], prefix: &str) -> Result<Value> {
    info_dispatch(interp, args, prefix, true)
}
#[inline]
fn info_item_list(
    interp: &Interp,
    key: &str,
    class_mode: bool,
    class_fn: impl FnOnce(&ClassPart) -> Vec<String>,
    obj_fn: impl FnOnce(&OoObject) -> Vec<String>,
) -> Value {
    strs_value(&if class_mode {
        class_fields(interp, key, class_fn)
    } else {
        object_fields(interp, key, obj_fn)
    })
}
#[inline]
fn info_variable_list(interp: &Interp, key: &str, class_mode: bool, private: bool) -> Value {
    info_item_list(
        interp,
        key,
        class_mode,
        |c| {
            if private {
                c.private_variables.clone()
            } else {
                (*c.variables).to_vec()
            }
        },
        |o| {
            if private {
                o.private_variables().to_vec()
            } else {
                o.variables_opt().map_or_else(Vec::new, |v| v.to_vec())
            }
        },
    )
}
#[inline]
fn info_methods_value(
    interp: &Interp,
    key: &str,
    args: &[Value],
    class_mode: bool,
) -> Result<Value> {
    parse_method_flags(args).map(|flags| match flags.scope.as_deref() {
        Some(sc) => {
            if class_mode {
                class_methods_scope(interp, key, flags.all, sc)
            } else {
                methods_scope(interp, key, flags.all, sc)
            }
        }
        None => {
            if class_mode {
                class_methods_listing(interp, key, flags.all, flags.private, flags.local_private)
            } else {
                methods_listing(interp, key, flags.all, flags.private || flags.local_private)
            }
        }
    })
}
#[inline]
fn creation_names(interp: &Interp, pred: impl Fn(&str) -> bool) -> Vec<String> {
    oo!(interp)
        .creation_order
        .iter()
        .filter_map(|&kid| {
            pred(oo!(interp).name_of(kid)).then(|| oo!(interp).name_of(kid).to_string())
        })
        .collect()
}

fn info_isa(
    interp: &mut Interp,
    prefix: &str,
    n: usize,
    sub: &str,
    args: &[Value],
) -> Result<Value> {
    arity_min_check(prefix, sub, n, 5, "category objName ?arg ...?", true)?;
    const ISA_CATS: &str = "class metaclass mixin object typeof";
    let cat = args[3].as_str();
    let Some(category) = resolve_sub(cat, ISA_CATS) else {
        return Err(Error::Msg(format!(
            "bad category \"{cat}\": must be {}",
            render_words_oxford(ISA_CATS)
        )));
    };
    let (min_args, usage) = if matches!(category, "mixin" | "typeof") {
        (6usize, "objName className")
    } else {
        (5usize, "objName")
    };
    if n != min_args {
        return Err(wrong_args(
            format!("{} {}", usage_of(prefix, sub), category),
            min_args,
            n,
            usage,
        ));
    }
    let Some(key) = resolve_object_key(interp, args[4].as_str()) else {
        return Ok(Value::from_str("0"));
    };
    let key = key.to_string();
    let result = match category {
        "class" => oo!(interp).is_class(&key),
        "object" => oo!(interp).obj_contains(key.as_str()),
        "metaclass" => {
            key == "::oo::class"
                || oo!(interp).is_class(&key)
                    && linearize(interp, &key).iter().any(|c| c == "::oo::class")
        }
        "mixin" => resolve_object_key(interp, args[5].as_str()).is_some_and(|t| {
            oo!(interp)
                .obj_get(&key)
                .is_some_and(|o| o.mixins().iter().any(|m| m.as_str() == t))
        }),
        "typeof" => resolve_object_key(interp, args[5].as_str()).is_some_and(|t| {
            let cls_name = oo!(interp)
                .obj_get(&key)
                .map(|o| oo!(interp).name_of(o.class).to_string());
            cls_name.is_some_and(|cn| class_hierarchy_contains(interp, &cn, &t))
        }),
        _ => false,
    };
    Ok(Value::from_bool(result))
}

fn info_properties(
    interp: &mut Interp,
    prefix: &str,
    n: usize,
    sub: &str,
    args: &[Value],
    class_mode: bool,
) -> Result<Value> {
    arity_min_check(
        prefix,
        sub,
        n,
        4,
        if class_mode {
            "className ?-all|-readable|-writable?"
        } else {
            "objName ?options...?"
        },
        class_mode,
    )?;
    let key = resolve_typed(interp, args[3].as_str(), class_mode)?;
    let (all, writable) = parse_property_flags(&args[4..])?;
    Ok(strs_value(&if all {
        if class_mode {
            all_class_props(interp, &key, writable)
        } else {
            all_object_props(interp, &key, writable)
        }
    } else {
        sorted_own_props(interp, &key, writable, class_mode)
    }))
}

fn info_constructors(interp: &Interp, key: &str, sub: &str) -> Value {
    let cls = oo!(interp).class_of(key).cloned();
    if sub == "destructor" {
        match cls.as_ref().and_then(|c| c.destructor.as_ref()) {
            Some(d) => {
                let n = oo!(interp).name_of(d.body).to_string();
                Value::from_str(&n)
            }
            None => Value::empty(),
        }
    } else {
        match cls.as_ref().and_then(|c| c.constructor.as_ref()) {
            None => Value::from_list(&[]),
            Some(d) => {
                let n = oo!(interp).name_of(d.body).to_string();
                Value::from_list(&[params_value(&d.params), Value::from_str(&n)])
            }
        }
    }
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
            info_obj4!(interp, args, prefix, n, sub, "objName"; key => Value::from_str(&object_ns_of(interp, &key)))
        }
        "class" => {
            arity_range_check(prefix, sub, n, 4, 5, "objName ?className?", false)?;
            let key = resolve_object_arg(interp, args[3].as_str())?;
            let cls = object_class_of(interp, &key);
            Ok(if n == 5 {
                let want = resolve_class_arg(interp, args[4].as_str())?;
                Value::from_bool(class_hierarchy_contains(interp, &cls, &want))
            } else {
                Value::from_str(&cls)
            })
        }
        "vars" => {
            arity_range_check(prefix, sub, n, 4, 5, "objName ?pattern?", false)?;
            let key = resolve_object_arg(interp, args[3].as_str())?;
            Ok(strs_value(&object_vars(
                interp,
                &key,
                args.get(4).map(Value::as_str),
            )))
        }
        "methods" => {
            let usage = if class_mode { "className" } else { "objName" };
            arity_min_check(prefix, sub, n, 4, usage, class_mode)?;
            let key = resolve_typed(interp, args[3].as_str(), class_mode)?;
            info_methods_value(interp, &key, args, class_mode)
        }
        "mixins" | "filters" => {
            let usage = if class_mode { "className" } else { "objName" };
            let mixins = sub == "mixins";
            info_typed4!(interp, args, prefix, n, sub, class_mode, usage; key =>
                info_item_list(interp, &key, class_mode,
                    |c| if mixins { c.mixins.clone() } else { c.filters.clone() },
                    |o| if mixins { o.mixins().to_vec() } else { o.filters().to_vec() }))
        }
        "variables" => {
            let usage = if class_mode {
                "className ?-private?"
            } else {
                "objName ?-private?"
            };
            arity_range_check(prefix, sub, n, 4, 5, usage, false)?;
            let private = private_flag(args)?;
            let key = resolve_typed(interp, args[3].as_str(), class_mode)?;
            Ok(info_variable_list(interp, &key, class_mode, private))
        }
        "properties" => info_properties(interp, prefix, n, sub, args, class_mode),
        "creationid" => info_obj4!(interp, args, prefix, n, sub, "objName"; key =>
            Value::from_str(&object_epoch(interp, &key).to_string())),
        "isa" => info_isa(interp, prefix, n, sub, args),
        "superclasses" => info_class4!(interp, args, prefix, n, sub, "className"; key =>
            strs_value(&class_fields(interp, &key, |c| c.superclasses.clone()))),
        "subclasses" => info_class_range!(interp, args, prefix, n, sub, 5, "className ?pattern?";
        key => strs_value(&creation_names(interp, |kname| {
            let pattern = args.get(4).map(Value::as_str);
            kname != key.as_str()
                && !pattern.is_some_and(|p| !rtcl_vm::interp::util::glob_match(p, kname))
                && oo!(interp).class_of(kname).is_some_and(|c| {
                    c.superclasses.iter().any(|s| s == &key) || c.mixins.iter().any(|m| m == &key)
                })
        }))),
        "instances" => info_class4_raw!(interp, args, prefix, n, sub, "className"; key => {
            let key_id = oo_mut!(interp).intern_name(&key);
            strs_value(&creation_names(interp, |kname| {
                oo!(interp).obj_get(kname).is_some_and(|o| o.class == key_id || o.mixins().iter().any(|m| *m == key))
            }))
        }),
        "definitionnamespace" => {
            arity_range_check(prefix, sub, n, 4, 5, "className ?kind?", false)?;
            let key = resolve_class_arg(interp, args[3].as_str())?;
            let kind = if n == 5 {
                resolve_kind_arg(interp, args[4].as_str())?
            } else {
                "-class"
            };
            let ns = oo!(interp).class_of(&key).and_then(|c| {
                if kind == "-class" {
                    c.defns_class.clone()
                } else {
                    c.defns_instance.clone()
                }
            });
            Ok(ns.map_or_else(Value::empty, |s| Value::from_str(&s)))
        }
        "constructor" | "destructor" => {
            info_class4!(interp, args, prefix, n, sub, "className"; key =>
            info_constructors(interp, &key, sub))
        }
        "call" => {
            arity_eq(prefix, sub, n, 5, 3, member_usage(class_mode))?;
            let key = resolve_typed(interp, args[3].as_str(), class_mode)?;
            Ok(call_chain_desc(interp, &key, args[4].as_str(), class_mode))
        }
        "methodtype" | "definition" | "forward" => {
            arity_eq(prefix, sub, n, 5, 5, member_usage(class_mode))?;
            let key = resolve_typed(interp, args[3].as_str(), class_mode)?;
            let name = args[4].as_str();
            let def = if class_mode {
                own_class_method_def(interp, &key, name)
            } else {
                object_method_def(interp, &key, name)
            };
            method_info_result(interp, def, name, sub)
        }
        _ => Err(unknown_sub_error(word, subs)),
    }
}
