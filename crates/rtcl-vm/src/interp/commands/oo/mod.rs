use crate::command::CommandFunc;
use crate::error::{Error, ErrorCode, Result};
use crate::interp::commands::list::set_error_code;
use crate::interp::commands::misc;
use crate::interp::commands::namespace::{normalise, qualify};
use crate::interp::{Interp, InvalidationReason, ProcDef, Rc};
use crate::value::Value;
use core::cell::RefCell;

use crate::interp::varmap::FxHashedMap as HashMap;
type FxMapK<K, V> = crate::interp::varmap::FxHashedMap<K, V>;

use crate::interp::varmap::FxHashedSet as HashSet;

#[inline]
pub(super) fn wrong_args(
    name: impl Into<String>,
    min: usize,
    got: usize,
    usage: impl Into<String>,
) -> Error {
    Error::wrong_args_with_usage(name, min, got, usage)
}

#[inline]
pub(super) fn oo_error(interp: &mut Interp, code: &str, msg: impl Into<String>) -> Error {
    set_error_code(interp, code);
    Error::Msg(msg.into())
}

#[inline]
pub(super) fn strs_value(items: &[String]) -> Value {
    Value::from_list(&items.iter().map(|v| Value::from_str(v)).collect::<Vec<_>>())
}

#[inline]
pub(super) fn str_list(items: &[&str]) -> Value {
    Value::from_list(&items.iter().map(|s| Value::from_str(s)).collect::<Vec<_>>())
}

pub(super) fn capture_define_caller(interp: &mut Interp) -> Option<u32> {
    let caller_id = interp
        .oo
        .intern_name(interp.syms.borrow().get(interp.current_namespace));
    core::mem::replace(&mut interp.oo.define_caller_ns, Some(caller_id))
}

pub(super) fn enter_namespace(interp: &mut Interp, ns_name: &str) -> perf_guard::SymId {
    let prev = interp.current_namespace;
    let mut new_ns = interp.syms.borrow_mut().intern(ns_name);
    core::mem::swap(&mut interp.current_namespace, &mut new_ns);
    prev
}

pub(super) fn push_unique(list: &mut Vec<String>, name: &str) {
    if !list.iter().any(|x| x == name) {
        list.push(name.to_string());
    }
}

pub(super) fn canonical_name(k: &str) -> String {
    if k.starts_with("::") {
        k.to_string()
    } else {
        format!("::{k}")
    }
}

macro_rules! oo_fn_table {
    ($( $(#[$meta:meta])* $vis:vis $(extern $abi:literal)? fn $name:ident ($($arg:tt)*) $(-> $ret:ty)? { $($body:tt)* } )*) => {
        $( $(#[$meta])* #[inline] $vis $(extern $abi)? fn $name ($($arg)*) $(-> $ret)? { $($body)* } )*
    };
}

macro_rules! oo_fn_table_g {
    ($( $(#[$meta:meta])* $vis:vis $(extern $abi:literal)? fn $name:ident [ $($gen:tt)* ] ($($arg:tt)*) $(-> $ret:ty)? { $($body:tt)* } )*) => {
        $( $(#[$meta])* #[inline] $vis $(extern $abi)? fn $name <$($gen)*> ($($arg)*) $(-> $ret)? { $($body)* } )*
    };
}

macro_rules! oo_fn_table_c {
    ($( $(#[$meta:meta])* $vis:vis const fn $name:ident ($($arg:tt)*) -> $ret:ty { $($body:tt)* } )*) => {
        $( $(#[$meta])* #[inline] const fn $name ($($arg)*) -> $ret { $($body)* } )*
    };
}

macro_rules! oo_rows {
    ($(($($item:expr),+)),* $(,)?) => { [$(($($item),+)),*] };
}

macro_rules! oo_bail {
    ($interp:expr; $code:expr; $msg:expr $(;)?) => {
        return Err(oo_error($interp, $code, $msg))
    };
    (msg $msg:expr $(;)?) => {
        return Err(Error::Msg($msg))
    };
    (wrong $name:expr; $min:expr; $got:expr; $usage:expr $(;)?) => {
        return Err(wrong_args($name, $min, $got, $usage))
    };
    (invalid $cmd:expr $(;)?) => {
        return Err(Error::invalid_command($cmd))
    };
    (raw $err:expr $(;)?) => {
        return Err($err)
    };
}

macro_rules! oo_match {
    ($scrut:expr; $($pat:pat $(if $guard:expr)? => $body:expr),* $(,)?) => {
        match $scrut {
            $($pat $(if $guard)? => $body,)*
        }
    };
}

macro_rules! oo_reg_oo {
    ($interp:expr; $($key:expr => $usage:expr, $func:expr);* $(;)?) => {
        $(reg_oo($interp, $key, $usage, $func);)*
    };
}

oo_fn_table! {
    pub(super) fn current_ns_str(interp: &Interp) -> String { interp.syms.borrow().get(interp.current_namespace).to_string() }
    pub(super) fn class_delegate(interp: &Interp, class_key: &str) -> Option<u32> { interp.oo.class_of(class_key).and_then(|c| c.delegate) }
    pub(super) fn class_delegate_key(interp: &Interp, class_key: &str) -> Option<String> { class_delegate(interp, class_key).map(|id| interp.oo.name_of(id).to_string()) }
}

macro_rules! does_not_refer {
    ($interp:expr, $kind_obj:expr, $typed:expr) => {{
        let typed: &str = $typed;
        if $kind_obj {
            set_error_code($interp, &ec::lookup_object(&crate::value::tcl_quote(typed)));
            Error::Msg(format!("{} does not refer to an object", typed))
        } else {
            set_error_code($interp, &ec::lookup_class(&crate::value::tcl_quote(typed)));
            Error::Msg(format!("{} does not refer to a class", typed))
        }
    }};
}

mod defwords;
mod dispatch;
mod info;
mod lifecycle;
mod model;
mod resolve;

pub(crate) use dispatch::cleanup_linked_cmds;
pub(crate) use info::cmd_info_entry;
pub(crate) use lifecycle::{cmd_namespace_entry, oo_rename};
pub(crate) use model::{
    cmd_oo_my_fn, cmd_oo_myclass_fn, materialize_virtual_my, materialize_virtual_myclass,
    oo_ctx_resume, oo_ctx_suspend, oo_frame_keys, oo_frame_keys_at, oo_method_exit_tag,
    ActiveMethod, OoState,
};
pub(crate) use resolve::method_context_live;

use defwords::*;
use dispatch::*;
use info::*;
use lifecycle::*;
use model::*;
use resolve::*;

fn builtin_method(interp: &Interp, name: &'static str) -> MethodDef {
    MethodDef::builtin(interp, name, true)
}

pub(crate) fn is_object_command_key(interp: &Interp, key: &str) -> bool {
    interp.oo.obj_contains(key)
}

pub(crate) fn bytecode_lookup_object(interp: &Interp, typed: &str) -> Option<String> {
    resolve::resolve_object_key(interp, typed).map(|s| s.to_string())
}

pub(crate) fn bytecode_lookup_class(interp: &mut Interp, typed: &str) -> Result<String> {
    info::resolve_class_arg(interp, typed)
}

pub(crate) fn bytecode_class_method_body(interp: &Interp, key: &str, meth: &str) -> Option<String> {
    info::class_method_def(interp, key, meth).map(|d| interp.oo.name_of(d.body).to_string())
}

pub(crate) fn bytecode_obj_method_body(interp: &Interp, key: &str, meth: &str) -> Option<String> {
    if let Some(o) = interp.oo.obj_get(key) {
        if let Some((_, d)) = o.methods().iter().find(|(n, _)| n == meth) {
            return Some(interp.oo.name_of(d.body).to_string());
        }
    }
    info::class_method_def(interp, key, meth).map(|d| interp.oo.name_of(d.body).to_string())
}

pub(crate) fn bytecode_ctor_dtor_body(interp: &Interp, key: &str, ctor: bool) -> Option<String> {
    let cp = interp.oo.class_of(key)?;
    let m = if ctor {
        cp.constructor.as_ref()
    } else {
        cp.destructor.as_ref()
    }?;
    Some(interp.oo.name_of(m.body).to_string())
}

fn reg_obj(interp: &mut Interp, key: &str, func: CommandFunc) {
    if interp.cmd.object_insert(key.to_string(), func).is_none() {
        interp.note_new_command(key);
    }
    interp.invalidate(InvalidationReason::TableMutated);
}

fn reg_oo(interp: &mut Interp, key: &str, usage: &'static str, func: CommandFunc) {
    if interp.cmd.builtin_insert(key.to_string(), func).is_none() {
        interp.note_new_command(key);
    }
    interp
        .command_categories
        .insert(key.to_string(), crate::command::CommandCategory::Extension);
    interp.command_meta.insert(
        key.to_string(),
        crate::command::CommandMeta {
            usage,
            help: "TclOO command",
            split: None,
        },
    );
    interp.invalidate(InvalidationReason::TableMutated);
}

fn register_boot_class(
    interp: &mut Interp,
    base: usize,
    offset: usize,
    key: &str,
    part: ClassPart,
) {
    let ns_str = format!("::oo::Obj{}", base + offset);
    let ns = interp.oo.intern_name(&ns_str);
    let kid = interp.oo.intern_name(key);
    let class = interp.oo.intern_name("::oo::class");
    interp
        .oo
        .obj_insert(key, OoObject::new_class(ns, base + offset, class, part));
    interp.oo.creation_order.push(kid);
    interp.oo.record_ns_insert(&ns_str);
    interp.oo.ns_to_owner.insert(ns, kid);
}

const DEFINE_WORDS: &str = "classmethod constructor definitionnamespace deletemethod destructor export forward initialise initialize method private renamemethod self unexport filter mixin superclass variable";
const DEFINE_SLOTS: &str = "mixin superclass variable filter";
const OBJDEFINE_WORDS: &str = "class deletemethod export forward method private renamemethod self unexport filter mixin variable";
const OBJDEFINE_SLOTS: &str = "filter variable mixin";
const INFOCLASS_ORDER: &str = "instances mixins subclasses variables definition filters methodtype call forward superclasses constructor destructor methods properties definitionnamespace";
const INFOOBJECT_ORDER: &str = "mixins definition filters variables methodtype call forward isa namespace methods vars class creationid properties";

pub(crate) fn init(interp: &mut Interp) {
    interp.ensure_ns_path("::oo");
    if let Some(info) = interp.ns.namespaces.get_mut("::oo") {
        info.export_patterns = vec!["[a-z]*".to_string()];
    }
    let base = interp.oo.cur_obj_id();
    let boot_ns = |offset: usize| format!("::oo::Obj{}", base + offset);
    for ns in [
        boot_ns(7),
        boot_ns(6),
        "::oo::define".to_string(),
        boot_ns(10),
        "::oo::Helpers".to_string(),
        boot_ns(9),
        boot_ns(2),
        "::oo::InfoObject".to_string(),
        "::oo::InfoClass".to_string(),
        boot_ns(5),
        boot_ns(1),
        boot_ns(3),
        boot_ns(8),
        "::oo::objdefine".to_string(),
        boot_ns(4),
    ] {
        interp.ensure_ns_path(&ns);
    }

    let _metaclass_id = interp.oo.intern_name("::oo::class");
    let mut root = ClassPart {
        defns_instance: Some("::oo::objdefine".to_string()),
        ..Default::default()
    };
    for (core, exported) in oo_rows! {
        ("<cloned>", false), ("destroy", true), ("eval", false),
        ("unknown", false), ("variable", false), ("varname", false),
    } {
        root.methods
            .push((core.to_string(), MethodDef::builtin(interp, core, exported)));
    }
    register_boot_class(interp, base, 1, "::oo::object", root);

    let mut metaclass = ClassPart {
        superclasses: vec!["::oo::object".to_string()],
        defns_class: Some("::oo::define".to_string()),
        ..Default::default()
    };
    for (core, exported) in oo_rows! {
        ("<cloned>", false), ("create", true), ("new", true), ("createWithNamespace", false),
    } {
        metaclass
            .methods
            .push((core.to_string(), MethodDef::builtin(interp, core, exported)));
    }
    register_boot_class(interp, base, 2, "::oo::class", metaclass);

    let slot_op = |n: &'static str| {
        MethodDef::new(
            Vec::new().into(),
            interp.oo.empty_id,
            true,
            false,
            MethodKind::Slot(n),
            None,
        )
    };
    fn slot_core(interp: &Interp, n: &'static str) -> MethodDef {
        MethodDef::unexported(interp, MethodKind::Slot(n))
    }
    fn slot_defop(interp: &Interp, target: &'static str) -> MethodDef {
        MethodDef::forward(
            interp,
            "my".to_string(),
            vec![target.to_string()],
            false,
            false,
        )
    }
    let slot_methods = oo_rows! {
        ("Get", slot_core(interp, "Get")), ("Resolve", slot_core(interp, "Resolve")),
        ("Set", slot_core(interp, "Set")), ("-append", slot_op("-append")),
        ("-appendifnew", slot_op("-appendifnew")), ("-clear", slot_op("-clear")),
        ("-prepend", slot_op("-prepend")), ("-remove", slot_op("-remove")),
        ("-set", slot_op("-set")), ("unknown", slot_core(interp, "unknown")),
        ("--default-operation", slot_defop(interp, "-append")),
    }
    .into_iter()
    .map(|(n, d)| (n.to_string(), d))
    .collect();
    register_boot_class(
        interp,
        base,
        3,
        "::oo::Slot",
        ClassPart {
            superclasses: vec!["::oo::object".to_string()],
            methods: slot_methods,
            hidden: vec!["destroy".to_string()],
            ..Default::default()
        },
    );

    fn slot_accessor(interp: &Interp, kid: u32, which: u8, word: &'static str) -> MethodDef {
        MethodDef::unexported(
            interp,
            MethodKind::SlotAccessor {
                slot: kid,
                word,
                which,
            },
        )
    }
    let slots = oo_rows! {
        ("::oo::define::filter", 4, "filter", false),
        ("::oo::define::mixin", 5, "mixin", true),
        ("::oo::define::superclass", 6, "superclass", true),
        ("::oo::define::variable", 7, "variable", false),
        ("::oo::objdefine::filter", 8, "filter", false),
        ("::oo::objdefine::mixin", 9, "mixin", true),
        ("::oo::objdefine::variable", 10, "variable", false),
        ("::oo::configuresupport::readableproperties", 11, "readableproperties", false),
        ("::oo::configuresupport::writableproperties", 12, "writableproperties", false),
        ("::oo::configuresupport::objreadableproperties", 13, "objreadableproperties", false),
        ("::oo::configuresupport::objwritableproperties", 14, "objwritableproperties", false),
    };
    interp.ensure_ns_path("::oo::configuresupport");
    let slot_class_id = interp.oo.intern_name("::oo::Slot");
    for &(key, offset, word, resolver) in &slots {
        let ns_str = boot_ns(offset);
        let nid = interp.oo.intern_name(&ns_str);
        let kid = interp.oo.intern_name(key);
        let mut obj = OoObject::new(nid, base + offset, slot_class_id);
        let mut methods: Vec<(String, MethodDef)> = oo_rows! {
            ("Get", slot_accessor(interp, kid, SLOT_GETTER, word)),
            ("Set", slot_accessor(interp, kid, SLOT_SETTER, word)),
        }
        .into_iter()
        .map(|(n, d)| (n.to_string(), d))
        .collect();
        if resolver {
            methods.push((
                "Resolve".to_string(),
                slot_accessor(interp, kid, SLOT_RESOLVER, word),
            ));
            methods.push((
                "--default-operation".to_string(),
                slot_defop(interp, "-set"),
            ));
        }
        obj.extra_mut().methods = methods;
        interp.oo.obj_insert(key, obj);
        interp.oo.ns_to_owner.insert(nid, kid);
        interp.oo.creation_order.push(kid);
        interp.oo.record_ns_insert(&ns_str);
        interp
            .oo
            .slot_words
            .insert(key.to_string(), word.to_string());
    }

    for &(key, _, _, _) in &slots[7..] {
        reg_obj(interp, key, cmd_oo_slot);
    }

    interp.global_insert("oo::version".to_string(), Value::from_str("1.3"));
    interp.global_insert("oo::patchlevel".to_string(), Value::from_str("1.3.1"));

    oo_reg_oo! {
        interp;
        "::oo::UnknownDefinition" => "?arg ...?", cmd_oo_unknown_definition;
    }
    for ns in ["::oo::define", "::oo::objdefine"] {
        interp
            .ns
            .ns_unknown
            .insert(ns.to_string(), "::oo::UnknownDefinition".to_string());
    }
    reg_obj(interp, "::oo::class", cmd_oo_object);
    oo_reg_oo! {
        interp;
        "::oo::objdefine" => "objectName arg ?arg ...?", cmd_oo_objdefine;
        "::oo::InfoClass" => "subcommand ?arg ...?", cmd_oo_infoclass;
    }
    reg_obj(interp, "::oo::Slot", cmd_oo_object);
    reg_obj(interp, "::oo::object", cmd_oo_object);
    oo_reg_oo! {
        interp;
        "::oo::define" => "className arg ?arg ...?", cmd_oo_define;
        "::oo::copy" => "sourceName ?targetName? ?targetNamespace?", cmd_oo_copy;
        "::oo::InfoObject" => "subcommand ?arg ...?", cmd_oo_infoobject;
        "::oo::DelegateName" => "class", cmd_oo_delegate_name;
        "::tcl::oo::def" => "word ?arg ...?", cmd_oo_def;
    }

    for word in DEFINE_WORDS.split_whitespace() {
        // perf-lint:expect(PERF012, reason = "once-per-command dispatch key construction")
        let key = format!("::oo::define::{}", word);
        if DEFINE_SLOTS.split_whitespace().any(|s| s == word) {
            reg_obj(interp, &key, cmd_oo_slot);
        } else {
            register_define_word(interp, "::oo::define", word);
        }
    }
    register_define_word(interp, "::oo::define", "property");
    for path in ["::oo::define::property", "::oo::objdefine::property"] {
        interp.oo.oo_hidden_ns_cmds.insert(path.to_string());
    }
    for word in OBJDEFINE_WORDS.split_whitespace() {
        // perf-lint:expect(PERF012, reason = "once-per-command dispatch key construction")
        let key = format!("::oo::objdefine::{}", word);
        if OBJDEFINE_SLOTS.split_whitespace().any(|s| s == word) {
            reg_obj(interp, &key, cmd_oo_slot);
        } else {
            register_define_word(interp, "::oo::objdefine", word);
        }
    }
    register_define_word(interp, "::oo::objdefine", "property");

    oo_reg_oo! {
        interp;
        "::oo::Helpers::nextto" => "className ?arg ...?", cmd_oo_nextto;
        "::oo::Helpers::callback" => "cmd ?arg ...?", cmd_oo_callback;
        "::oo::Helpers::mymethod" => "name ?arg ...?", cmd_oo_mymethod;
        "::oo::Helpers::link" => "?name...?", cmd_oo_link;
        "::oo::Helpers::self" => "subcommand ?arg ...?", cmd_oo_self;
        "::oo::Helpers::next" => "?arg ...?", cmd_oo_next;
        "::oo::Helpers::classvariable" => "variableName ?arg ...?", cmd_oo_classvariable;
    }

    for (prefix, order, func) in [
        (
            "::oo::InfoClass",
            INFOCLASS_ORDER,
            cmd_oo_infoclass_sub as CommandFunc,
        ),
        (
            "::oo::InfoObject",
            INFOOBJECT_ORDER,
            cmd_oo_infoobject_sub as CommandFunc,
        ),
    ] {
        for word in order.split_whitespace() {
            // perf-lint:expect(PERF012, reason = "once-per-command dispatch key construction")
            let key = format!("{prefix}::{word}");
            reg_oo(interp, &key, "?arg ...?", func);
            interp.oo.slot_words.insert(key, word.to_string());
        }
    }

    for (key, offset, superclass) in oo_rows! {
        ("::oo::singleton", 15, "::oo::class"),
        ("::oo::SingletonInstance", 16, "::oo::object"),
        ("::oo::abstract", 17, "::oo::class"),
        ("::oo::configuresupport::configurable", 18, "::oo::object"),
        ("::oo::configurable", 19, "::oo::class"),
    } {
        let mut cls_part = ClassPart {
            superclasses: vec![superclass.to_string()],
            ..Default::default()
        };
        if key == "::oo::singleton" {
            cls_part
                .methods
                .push(("new".to_string(), builtin_method(interp, "new")));
            cls_part
                .hidden
                .extend(["create".to_string(), "createWithNamespace".to_string()]);
        } else if key == "::oo::SingletonInstance" {
            let m_cloned = MethodDef::unexported(interp, MethodKind::Builtin("singleton_cloned"));
            cls_part.methods.push(("<cloned>".to_string(), m_cloned));
            cls_part.methods.push((
                "destroy".to_string(),
                builtin_method(interp, "singleton_destroy"),
            ));
        }
        register_boot_class(interp, base, offset, key, cls_part);
        reg_obj(interp, key, cmd_oo_object);
    }

    interp.oo.ns_counter.set(base + 19);
}

fn register_define_word(interp: &mut Interp, ns: &str, word: &str) {
    let key = format!("{}::{}", ns, word);
    reg_oo(interp, &key, "?arg ...?", cmd_oo_define_word);
    interp.oo.slot_words.insert(key, word.to_string());
}

// ── tests ──────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use crate::interp::Interp;

    fn eval(script: &str) -> String {
        let mut interp = Interp::new();
        interp.eval(script).unwrap().as_str().to_string()
    }

    fn eval_err(script: &str) -> String {
        let mut interp = Interp::new();
        interp.eval(script).unwrap_err().to_string()
    }

    macro_rules! eval_cases {
        ($($script:expr => $expected:expr;)*) => { $(assert_eq!(eval($script), $expected);)* };
    }

    macro_rules! eval_err_cases {
        ($($script:expr => $expected:expr;)*) => { $(assert_eq!(eval_err($script), $expected);)* };
    }

    #[test]
    fn test_oo_object_create_destroy() {
        eval_cases! {
            "set r [list [oo::object create foo]]; foo destroy; lappend r [info commands foo]; set r" => "::foo {}";
            "oo::object new" => "::oo::Obj20";
        }
    }

    #[test]
    fn test_oo_9_1_bootstrap_objects() {
        // Obj11-14 property slots, Obj15-19 additional classes.
        eval_cases! {
            "list [info object creationid ::oo::configuresupport::readableproperties] [info object creationid ::oo::configuresupport::writableproperties] [info object creationid ::oo::configuresupport::objreadableproperties] [info object creationid ::oo::configuresupport::objwritableproperties]" => "11 12 13 14";
            "list [info object creationid oo::singleton] [info object creationid oo::SingletonInstance] [info object creationid oo::abstract] [info object creationid oo::configuresupport::configurable] [info object creationid oo::configurable]" => "15 16 17 18 19";
            "list [info class superclasses oo::singleton] [info class superclasses oo::SingletonInstance] [info class superclasses oo::abstract] [info class superclasses oo::configurable] [info class superclasses oo::configuresupport::configurable]" => "::oo::class ::oo::object ::oo::class ::oo::class ::oo::object";
            "llength [info class instances oo::Slot]" => "11";
            "oo::singleton create S {}; expr {[S new] eq [S new]}" => "1";
        }
        eval_err_cases! {
            "oo::abstract create A {}; A create x" => "unknown method \"create\": must be destroy";
        }
    }

    #[test]
    fn test_oo_9_1_classvariable() {
        eval_cases! {
            "oo::class create Counted {variable number; constructor {} {classvariable count; set number [incr count]}; method report {} {classvariable count; list $number $count}}; set a [Counted new]; set b [Counted new]; list [$a report] [$b report]" => "{1 2} {2 2}";
        }
    }

    #[test]
    fn test_oo_9_1_properties() {
        eval_cases! {
            "oo::configurable create K {property a -kind readable; property b -kind writable; property c -kind readwrite}; list [info class properties K] [info class properties K -readable] [info class properties K -writable]" => "{-a -c} {-a -c} {-b -c}";
            "oo::configurable create C {property p}; C create c; set w [c configure -p 1]; list $w [c configure -p] [c configure]" => "{} 1 {-p 1}";
            "oo::configurable create Q {property p}; Q create q; catch {q configure -q 1} m; set m" => "bad property \"-q\": must be -p";
            "oo::configurable create G {property x -get {return 9} -set {set ::setv $value}}; G create g; list [g configure -x] [g configure -x 5] $::setv" => "9 {} 5";
        }
        eval_err_cases! {
            "oo::class create P {property x}" => "invalid command name \"property\"";
        }
    }

    #[test]
    fn test_oo_class_methods_and_inheritance() {
        eval_cases! {
            "oo::class create A {method m {a b} {return \"$a-$b\"}}; A create i; i m x y" => "x-y";
        }
        eval_err_cases! {
            "oo::class create A {method m {a b} {}}; A create i; i m x" => "wrong # args: should be \"i m a b\"";
            "oo::class create A {method pub {} {return 1}; method priv {} {return 2}}; A create i; i nosuch" => "unknown method \"nosuch\": must be destroy, priv or pub";
        }
    }

    #[test]
    fn test_oo_inheritance_and_mixin() {
        eval_cases! {
            "oo::class create B {method bm {} {return bm}}; oo::class create D {superclass B; method dm {} {return dm}}; D create i; list [i bm] [i dm]" => "bm dm";
            "oo::class create M {method mm {} {return mm}}; oo::class create C {mixin M; method cc {} {return cc}}; C create i; list [i mm] [i cc]" => "mm cc";
            "oo::class create M {method who {} {return mixin}}; oo::class create S {method who {} {return class}}; oo::class create U {superclass S; mixin M}; U create i; i who" => "mixin";
        }
    }

    #[test]
    fn test_oo_next_and_self() {
        eval_cases! {
            "oo::class create A {method m {} {return A}}; oo::class create N {superclass A; method m {} {return \"N<[next]>\"}}; N create i; i m" => "N<A>";
            "oo::class create A {method m {} {return [self object]}}; A create obj; obj m" => "::obj";
        }
    }

    #[test]
    fn test_oo_copy_and_destroy_cascade() {
        eval_cases! {
            "oo::class create C {method t {} {return [self object]}}; C create a; oo::copy a b; b t" => "::b";
            "oo::class create B {}; oo::class create D {superclass B}; D create di; B destroy; list [info commands D] [info commands di]" => "{} {}";
        }
        eval_err_cases! {
            "oo::copy" => "wrong # args: should be \"oo::copy sourceName ?targetName? ?targetNamespace?\"";
        }
    }

    #[test]
    fn test_oo_variable_linking() {
        eval_cases! {
            "oo::class create V {variable x; constructor {} {set x 5}; method get {} {return $x}}; V create v; v get" => "5";
        }
        eval_err_cases! {
            "oo::class create W {variable wx; method get {} {return $wx}}; W create w; w get" => "can't read \"wx\": no such variable";
        }
    }

    #[test]
    fn test_oo_define_script_frames() {
        let mut interp = Interp::new();
        let r = interp.eval("catch {oo::define oo::object {error foo}} msg; set errorInfo");
        let out = r.unwrap().as_str().to_string();
        assert!(
            out.contains("(in definition script for class \"::oo::object\" line 1)"),
            "{out}"
        );
        assert!(
            out.contains("invoked from within\n\"oo::define oo::object {error foo}\""),
            "{out}"
        );
    }
}
