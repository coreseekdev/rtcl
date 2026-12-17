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

macro_rules! oo_fn_table {
    ($( $(#[$meta:meta])* $vis:vis $(extern $abi:literal)? fn $name:ident ($($arg:tt)*) $(-> $ret:ty)? { $($body:tt)* } )*) => {
        $( $(#[$meta])* #[inline] $vis $(extern $abi)? fn $name ($($arg)*) $(-> $ret)? { $($body)* } )*
    };
}

oo_fn_table! {
    pub(super) fn wrong_args(name: impl Into<String>, min: usize, got: usize, usage: impl Into<String>) -> Error { Error::wrong_args_with_usage(name, min, got, usage) }
}
#[inline]
pub(super) fn oo_error(interp: &mut Interp, code: &str, msg: impl Into<String>) -> Error {
    set_error_code(interp, code);
    Error::Msg(msg.into())
}

oo_fn_table! {
    pub(super) fn strs_value(items: &[String]) -> Value { Value::from_list(&items.iter().map(|v| Value::from_str(v)).collect::<Vec<_>>()) }
    pub(super) fn str_list(items: &[&str]) -> Value { Value::from_list(&items.iter().map(|s| Value::from_str(s)).collect::<Vec<_>>()) }
    pub(super) fn map_slot_word(interp: &mut Interp, key: &str, word: &str) { interp.oo.slot_words.insert(key.to_string(), word.to_string()); }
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

oo_fn_table! {
    pub(super) fn canonical_name(k: &str) -> String { if k.starts_with("::") { k.to_string() } else { format!("::{k}") } }
}

macro_rules! oo_fn_table_g {
    ($( $(#[$meta:meta])* $vis:vis fn $name:ident [ $($gen:tt)* ] ($($arg:tt)*) -> $ret:ty { $($body:tt)* } )*) => {
        $( $(#[$meta])* #[inline] $vis fn $name <$($gen)*> ($($arg)*) -> $ret { $($body)* } )*
    };
}

macro_rules! oo_rows {
    ($(($($item:expr),+)),* $(,)?) => { [$(($($item),+)),*] };
    (flat $($item:expr),+ $(,)?) => { [$($item),+] };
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

oo_fn_table! {
    fn builtin_method(interp: &Interp, name: &'static str) -> MethodDef { MethodDef::builtin(interp, name, true) }
    pub(crate) fn is_object_command_key(interp: &Interp, key: &str) -> bool { interp.oo.obj_contains(key) }
    fn method_body_name(interp: &Interp, def: MethodDef) -> String { interp.oo.name_of(def.body).to_string() }
    pub(crate) fn bytecode_lookup_object(interp: &Interp, typed: &str) -> Option<String> { resolve::resolve_object_key(interp, typed).map(|s| s.to_string()) }
    pub(crate) fn bytecode_lookup_class(interp: &mut Interp, typed: &str) -> Result<String> { info::resolve_class_arg(interp, typed) }
    pub(crate) fn bytecode_class_method_body(interp: &Interp, key: &str, meth: &str) -> Option<String> { info::class_method_def(interp, key, meth).map(|d| method_body_name(interp, d)) }
}

pub(crate) fn bytecode_obj_method_body(interp: &Interp, key: &str, meth: &str) -> Option<String> {
    let def = interp
        .oo
        .obj_get(key)
        .and_then(|o| {
            o.methods()
                .iter()
                .find(|(n, _)| n == meth)
                .map(|(_, d)| d.clone())
        })
        .or_else(|| info::class_method_def(interp, key, meth));
    def.map(|d| method_body_name(interp, d))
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
    let key = key.to_string();
    if interp.cmd.object_insert(key.clone(), func).is_none() {
        interp.note_new_command(&key);
    }
    interp.invalidate(InvalidationReason::TableMutated);
}

fn reg_oo(interp: &mut Interp, key: &str, usage: &'static str, func: CommandFunc) {
    let key = key.to_string();
    if interp.cmd.builtin_insert(key.clone(), func).is_none() {
        interp.note_new_command(&key);
    }
    interp
        .command_categories
        .insert(key.clone(), crate::command::CommandCategory::Extension);
    interp.command_meta.insert(
        key,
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
    let (ns, kid, class) = (
        interp.oo.intern_name(&ns_str),
        interp.oo.intern_name(key),
        interp.oo.intern_name("::oo::class"),
    );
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
    for ns in oo_rows! { flat
        boot_ns(7), boot_ns(6), "::oo::define".to_string(), boot_ns(10), "::oo::Helpers".to_string(),
        boot_ns(9), boot_ns(2), "::oo::InfoObject".to_string(), "::oo::InfoClass".to_string(), boot_ns(5),
        boot_ns(1), boot_ns(3), boot_ns(8), "::oo::objdefine".to_string(), boot_ns(4),
    } {
        interp.ensure_ns_path(&ns);
    }

    let _metaclass_id = interp.oo.intern_name("::oo::class");
    let root = ClassPart {
        defns_instance: Some("::oo::objdefine".to_string()),
        methods: builtin_methods(
            interp,
            &oo_rows! {
                ("<cloned>", false), ("destroy", true), ("eval", false),
                ("unknown", false), ("variable", false), ("varname", false),
            },
        ),
        ..Default::default()
    };
    register_boot_class(interp, base, 1, "::oo::object", root);

    let metaclass = ClassPart {
        superclasses: vec!["::oo::object".to_string()],
        defns_class: Some("::oo::define".to_string()),
        methods: builtin_methods(
            interp,
            &oo_rows! {
                ("<cloned>", false), ("create", true), ("new", true), ("createWithNamespace", false),
            },
        ),
        ..Default::default()
    };
    register_boot_class(interp, base, 2, "::oo::class", metaclass);

    let slot_methods = oo_rows! {
        ("Get", MethodDef::slot(interp, "Get", false)), ("Resolve", MethodDef::slot(interp, "Resolve", false)),
        ("Set", MethodDef::slot(interp, "Set", false)), ("-append", MethodDef::slot(interp, "-append", true)),
        ("-appendifnew", MethodDef::slot(interp, "-appendifnew", true)), ("-clear", MethodDef::slot(interp, "-clear", true)),
        ("-prepend", MethodDef::slot(interp, "-prepend", true)), ("-remove", MethodDef::slot(interp, "-remove", true)),
        ("-set", MethodDef::slot(interp, "-set", true)), ("unknown", MethodDef::slot(interp, "unknown", false)),
        ("--default-operation", MethodDef::slot_forward(interp, "-append")),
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
        let mut methods = vec![
            (
                "Get".to_string(),
                MethodDef::slot_accessor(interp, kid, word, SLOT_GETTER),
            ),
            (
                "Set".to_string(),
                MethodDef::slot_accessor(interp, kid, word, SLOT_SETTER),
            ),
        ];
        if resolver {
            methods.push((
                "Resolve".to_string(),
                MethodDef::slot_accessor(interp, kid, word, SLOT_RESOLVER),
            ));
            methods.push((
                "--default-operation".to_string(),
                MethodDef::slot_forward(interp, "-set"),
            ));
        }
        obj.extra_mut().methods = methods;
        interp.oo.obj_insert(key, obj);
        interp.oo.ns_to_owner.insert(nid, kid);
        interp.oo.creation_order.push(kid);
        interp.oo.record_ns_insert(&ns_str);
        map_slot_word(interp, key, word);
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

    init_define_words(interp, "::oo::define", DEFINE_WORDS, DEFINE_SLOTS);
    init_define_words(interp, "::oo::objdefine", OBJDEFINE_WORDS, OBJDEFINE_SLOTS);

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

    init_info_words(
        interp,
        "::oo::InfoClass",
        INFOCLASS_ORDER,
        cmd_oo_infoclass_sub,
    );
    init_info_words(
        interp,
        "::oo::InfoObject",
        INFOOBJECT_ORDER,
        cmd_oo_infoobject_sub,
    );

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
                .extend(["create", "createWithNamespace"].map(str::to_string));
        } else if key == "::oo::SingletonInstance" {
            cls_part.methods.push((
                "<cloned>".to_string(),
                MethodDef::unexported(interp, MethodKind::Builtin("singleton_cloned")),
            ));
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

oo_fn_table! {
    fn builtin_methods(interp: &Interp, rows: &[(&'static str, bool)]) -> Vec<(String, MethodDef)> { rows.iter().map(|&(name, exported)| (name.to_string(), MethodDef::builtin(interp, name, exported))).collect() }
}

fn init_info_words(interp: &mut Interp, prefix: &str, order: &str, func: CommandFunc) {
    for word in order.split_whitespace() {
        // perf-lint:expect(PERF012, reason = "once-per-command dispatch key construction")
        let key = format!("{prefix}::{word}");
        reg_oo(interp, &key, "?arg ...?", func);
        map_slot_word(interp, &key, word);
    }
}

fn init_define_words(interp: &mut Interp, ns: &str, words: &str, slots: &str) {
    for word in words.split_whitespace().chain(["property"]) {
        let key = format!("{ns}::{word}");
        if slots.split_whitespace().any(|s| s == word) {
            reg_obj(interp, &key, cmd_oo_slot);
        } else {
            register_define_word(interp, &key, word);
        }
    }
    // perf-lint:expect(PERF012, reason = "once-per-command dispatch key construction")
    interp
        .oo
        .oo_hidden_ns_cmds
        .insert(format!("{ns}::property"));
}

fn register_define_word(interp: &mut Interp, key: &str, word: &str) {
    reg_oo(interp, key, "?arg ...?", cmd_oo_define_word);
    map_slot_word(interp, key, word);
}

// ── tests ──────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use crate::interp::commands::compat::case_tests;
    use crate::interp::Interp;

    const CASES: &str = include_str!("../data/oo_cases.txt");
    case_tests!(CASES,
        test_oo_object_create_destroy => "test_oo_object_create_destroy",
        test_oo_9_1_bootstrap_objects => "test_oo_9_1_bootstrap_objects",
        test_oo_9_1_classvariable => "test_oo_9_1_classvariable", test_oo_9_1_properties => "test_oo_9_1_properties",
        test_oo_class_methods_and_inheritance => "test_oo_class_methods_and_inheritance",
        test_oo_inheritance_and_mixin => "test_oo_inheritance_and_mixin",
        test_oo_next_and_self => "test_oo_next_and_self",
        test_oo_copy_and_destroy_cascade => "test_oo_copy_and_destroy_cascade",
        test_oo_variable_linking => "test_oo_variable_linking",
    );

    #[test]
    fn test_oo_define_script_frames() {
        let mut interp = Interp::new();
        let out = interp
            .eval("catch {oo::define oo::object {error foo}} msg; set errorInfo")
            .unwrap();
        let out = out.as_str();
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
