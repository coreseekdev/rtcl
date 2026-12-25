use rtcl_vm::command::CommandFunc;
use rtcl_vm::error::{Error, ErrorCode, Result};
use rtcl_vm::interp::commands::list::set_error_code;
use rtcl_vm::interp::commands::misc;
use rtcl_vm::interp::commands::namespace::{normalise, qualify};
use rtcl_vm::interp::{ExtRegistryEntry, Interp, InvalidationReason, ProcDef};
use rtcl_vm::value::Value;
use std::rc::Rc;

use rtcl_vm::interp::varmap::FxHashedMap as HashMap;
type FxMapK<K, V> = rtcl_vm::interp::varmap::FxHashedMap<K, V>;

use rtcl_vm::interp::varmap::FxHashedSet as HashSet;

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
pub(super) const TBL_SLOT_WORDS: &str = "ext.oo.slot_words";
pub(super) const TBL_MY_COMMANDS: &str = "ext.oo.my_commands";
pub(super) const TBL_MYCLASS_COMMANDS: &str = "ext.oo.myclass_commands";
const TBL_LINKED_CMDS: &str = "ext.oo.linked_cmds";

fn linked_key(key: &str) -> (String, String) {
    (key.to_string(), String::new())
}
pub(super) fn linked_owner(interp: &Interp, table: &str, key: &str) -> Option<String> {
    interp.module_table_value(table, key, "")
}
fn linked_insert(interp: &mut Interp, table: &str, key: &str, owner: &str) {
    interp.module_table_insert(table, linked_key(key), owner.to_string());
}
fn linked_remove(interp: &mut Interp, table: &str, key: &str) -> Option<String> {
    let owner = linked_owner(interp, table, key)?;
    interp.module_table_remove(table, &linked_key(key));
    Some(owner)
}
fn linked_keys_for_owner(interp: &Interp, table: &str, owner: &str) -> Vec<String> {
    interp
        .module_table_entries(table)
        .into_iter()
        .filter(|(_, v)| v == owner)
        .map(|((k, _), _)| k)
        .collect()
}
pub(super) fn oo_empty_id(interp: &Interp) -> u32 {
    oo_lookup_name(interp, "").unwrap_or(0)
}
pub(super) fn oo_root_ns_id(interp: &Interp) -> u32 {
    oo_lookup_name(interp, "::").unwrap_or(0)
}
pub(super) fn slot_word(interp: &Interp, key: &str) -> Option<String> {
    interp.module_table_value(TBL_SLOT_WORDS, key, "")
}
pub(super) fn linked_cmds_get(interp: &Interp, owner: &str) -> Vec<String> {
    interp
        .module_table_value(TBL_LINKED_CMDS, owner, "")
        .and_then(|raw| Value::from_str(&raw).as_list())
        .map(|items| items.iter().map(|v| v.as_str().to_string()).collect())
        .unwrap_or_default()
}
fn linked_cmds_set(interp: &mut Interp, owner: &str, cmds: &[String]) {
    let key = linked_key(owner);
    if cmds.is_empty() {
        interp.module_table_remove(TBL_LINKED_CMDS, &key);
    } else {
        let vals: Vec<Value> = cmds.iter().map(|s| Value::from_str(s)).collect();
        interp.module_table_insert(
            TBL_LINKED_CMDS,
            key,
            Value::from_list(&vals).as_str().to_string(),
        );
    }
}
pub(super) fn linked_cmds_add(interp: &mut Interp, owner: &str, cmd: &str) {
    let mut cmds = linked_cmds_get(interp, owner);
    if !cmds.iter().any(|x| x == cmd) {
        cmds.push(cmd.to_string());
        linked_cmds_set(interp, owner, &cmds);
    }
}
pub(super) fn linked_cmds_take(interp: &mut Interp, owner: &str) -> Vec<String> {
    let cmds = linked_cmds_get(interp, owner);
    linked_cmds_set(interp, owner, &[]);
    cmds
}
pub(super) fn linked_cmds_owners(interp: &Interp) -> Vec<String> {
    interp
        .module_table_entries(TBL_LINKED_CMDS)
        .into_iter()
        .map(|((owner, _), _)| owner)
        .collect()
}
const TBL_DEFINE_STATE: &str = "ext.oo.define_state";
fn define_state_key(field: &str) -> (String, String) {
    (field.to_string(), String::new())
}
fn define_state_raw(interp: &Interp, field: &str) -> Option<String> {
    interp.module_table_value(TBL_DEFINE_STATE, field, "")
}
fn define_state_set(interp: &mut Interp, field: &str, value: String) {
    interp.module_table_insert(TBL_DEFINE_STATE, define_state_key(field), value);
}
fn define_state_remove(interp: &mut Interp, field: &str) {
    interp.module_table_remove(TBL_DEFINE_STATE, &define_state_key(field));
}
fn encode_define_target(target: &DefineTarget) -> Value {
    let (kind, name) = match target {
        DefineTarget::Class(name) => ("class", name),
        DefineTarget::Object(name) => ("object", name),
    };
    Value::from_list(&[Value::from_str(kind), Value::from_str(name)])
}
fn decode_define_target(raw: &Value) -> Option<DefineTarget> {
    let elems = raw.as_list()?;
    let kind = elems.first()?.as_str();
    let name = elems.get(1)?.as_str().to_string();
    match kind {
        "class" => Some(DefineTarget::Class(name)),
        "object" => Some(DefineTarget::Object(name)),
        _ => None,
    }
}
fn define_stack_get(interp: &Interp) -> Vec<DefineTarget> {
    let Some(raw) = define_state_raw(interp, "stack") else {
        return Vec::new();
    };
    Value::from_str(&raw)
        .as_list()
        .unwrap_or_default()
        .iter()
        .filter_map(decode_define_target)
        .collect()
}
fn define_stack_set(interp: &mut Interp, stack: &[DefineTarget]) {
    let vals: Vec<Value> = stack.iter().map(encode_define_target).collect();
    if vals.is_empty() {
        define_state_remove(interp, "stack");
    } else {
        define_state_set(
            interp,
            "stack",
            Value::from_list(&vals).as_str().to_string(),
        );
    }
}
pub(super) fn define_stack_is_empty(interp: &Interp) -> bool {
    define_stack_get(interp).is_empty()
}
pub(super) fn define_stack_last(interp: &Interp) -> Option<DefineTarget> {
    define_stack_get(interp).last().cloned()
}
pub(super) fn define_stack_push(interp: &mut Interp, target: DefineTarget) {
    let mut stack = define_stack_get(interp);
    stack.push(target);
    define_stack_set(interp, &stack);
}
pub(super) fn define_stack_pop(interp: &mut Interp) -> Option<DefineTarget> {
    let mut stack = define_stack_get(interp);
    let last = stack.pop();
    define_stack_set(interp, &stack);
    last
}
pub(super) fn define_stack_rename(interp: &mut Interp, old: &str, new: &str) {
    let mut stack = define_stack_get(interp);
    for target in &mut stack {
        let key = match target {
            DefineTarget::Class(k) | DefineTarget::Object(k) => k,
        };
        if key == old {
            *key = new.to_string();
        }
    }
    define_stack_set(interp, &stack);
}
fn define_deleted_get(interp: &Interp) -> Vec<Vec<String>> {
    let Some(raw) = define_state_raw(interp, "deleted") else {
        return Vec::new();
    };
    Value::from_str(&raw)
        .as_list()
        .unwrap_or_default()
        .iter()
        .map(|set| {
            set.as_list()
                .map(|items| items.iter().map(|v| v.as_str().to_string()).collect())
                .unwrap_or_default()
        })
        .collect()
}
fn define_deleted_set(interp: &mut Interp, sets: &[Vec<String>]) {
    if sets.is_empty() {
        define_state_remove(interp, "deleted");
        return;
    }
    let vals: Vec<Value> = sets
        .iter()
        .map(|set| {
            let items: Vec<Value> = set.iter().map(|s| Value::from_str(s)).collect();
            Value::from_list(&items)
        })
        .collect();
    define_state_set(
        interp,
        "deleted",
        Value::from_list(&vals).as_str().to_string(),
    );
}
pub(super) fn define_deleted_push(interp: &mut Interp) {
    let mut sets = define_deleted_get(interp);
    sets.push(Vec::new());
    define_deleted_set(interp, &sets);
}
pub(super) fn define_deleted_pop(interp: &mut Interp) {
    let mut sets = define_deleted_get(interp);
    sets.pop();
    define_deleted_set(interp, &sets);
}
pub(super) fn define_deleted_add(interp: &mut Interp, key: &str) {
    let mut sets = define_deleted_get(interp);
    if let Some(set) = sets.last_mut() {
        if !set.iter().any(|x| x == key) {
            set.push(key.to_string());
        }
        define_deleted_set(interp, &sets);
    }
}
pub(super) fn define_deleted_contains_last(interp: &Interp, key: &str) -> bool {
    define_deleted_get(interp)
        .last()
        .is_some_and(|set| set.iter().any(|x| x == key))
}
fn define_depths_get(interp: &Interp) -> Vec<usize> {
    define_state_raw(interp, "depths")
        .and_then(|raw| {
            Value::from_str(&raw).as_list().map(|items| {
                items
                    .iter()
                    .filter_map(|v| v.as_int().and_then(|n| usize::try_from(n).ok()))
                    .collect()
            })
        })
        .unwrap_or_default()
}
pub(super) fn define_depth_push(interp: &mut Interp, depth: usize) {
    let mut depths = define_depths_get(interp);
    depths.push(depth);
    let vals: Vec<Value> = depths.iter().map(|&d| Value::from_int(d as i64)).collect();
    define_state_set(
        interp,
        "depths",
        Value::from_list(&vals).as_str().to_string(),
    );
}
pub(super) fn define_depth_pop(interp: &mut Interp) {
    let mut depths = define_depths_get(interp);
    depths.pop();
    if depths.is_empty() {
        define_state_remove(interp, "depths");
    } else {
        let vals: Vec<Value> = depths.iter().map(|&d| Value::from_int(d as i64)).collect();
        define_state_set(
            interp,
            "depths",
            Value::from_list(&vals).as_str().to_string(),
        );
    }
}
pub(super) fn define_depth_last(interp: &Interp) -> Option<usize> {
    define_depths_get(interp).last().copied()
}
const TBL_FLAGS: &str = "ext.oo.flags";
fn flag_contains(interp: &Interp, key: &str, kind: &str) -> bool {
    interp.module_table_value(TBL_FLAGS, key, kind).is_some()
}
fn flag_insert(interp: &mut Interp, key: &str, kind: &str) -> bool {
    if flag_contains(interp, key, kind) {
        return false;
    }
    interp.module_table_insert(
        TBL_FLAGS,
        (key.to_string(), kind.to_string()),
        "1".to_string(),
    );
    true
}
fn flag_remove(interp: &mut Interp, key: &str, kind: &str) -> bool {
    if !flag_contains(interp, key, kind) {
        return false;
    }
    interp.module_table_remove(TBL_FLAGS, &(key.to_string(), kind.to_string()));
    true
}
fn scalar_get(interp: &Interp, name: &str) -> Option<String> {
    interp.module_table_value(TBL_FLAGS, "", name)
}
fn scalar_set(interp: &mut Interp, name: &str, value: &str) {
    interp.module_table_insert(
        TBL_FLAGS,
        (String::new(), name.to_string()),
        value.to_string(),
    );
}
fn scalar_remove(interp: &mut Interp, name: &str) {
    interp.module_table_remove(TBL_FLAGS, &(String::new(), name.to_string()));
}
fn scalar_flag(interp: &Interp, name: &str) -> bool {
    scalar_get(interp, name).is_some()
}
fn scalar_flag_set(interp: &mut Interp, name: &str, value: bool) {
    if value {
        scalar_set(interp, name, "1");
    } else {
        scalar_remove(interp, name);
    }
}
fn scalar_u32(interp: &Interp, name: &str) -> Option<u32> {
    scalar_get(interp, name).and_then(|raw| raw.parse().ok())
}
fn scalar_u32_set(interp: &mut Interp, name: &str, value: Option<u32>) {
    match value {
        Some(v) => scalar_set(interp, name, &v.to_string()),
        None => scalar_remove(interp, name),
    }
}
fn scalar_u64(interp: &Interp, name: &str) -> u64 {
    scalar_get(interp, name)
        .and_then(|raw| raw.parse().ok())
        .unwrap_or(0)
}
fn scalar_u64_set(interp: &mut Interp, name: &str, value: u64) {
    scalar_set(interp, name, &value.to_string());
}
fn scalar_usize(interp: &Interp, name: &str) -> Option<usize> {
    scalar_get(interp, name).and_then(|raw| raw.parse().ok())
}
fn scalar_usize_set(interp: &mut Interp, name: &str, value: Option<usize>) {
    match value {
        Some(v) => scalar_set(interp, name, &v.to_string()),
        None => scalar_remove(interp, name),
    }
}
fn scalar_usize_list(interp: &Interp, name: &str) -> Vec<usize> {
    scalar_get(interp, name)
        .and_then(|raw| Value::from_str(&raw).as_list())
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v.as_int().and_then(|n| usize::try_from(n).ok()))
                .collect()
        })
        .unwrap_or_default()
}
fn scalar_usize_list_set(interp: &mut Interp, name: &str, values: &[usize]) {
    if values.is_empty() {
        scalar_remove(interp, name);
    } else {
        let vals: Vec<Value> = values.iter().map(|&v| Value::from_int(v as i64)).collect();
        scalar_set(interp, name, Value::from_list(&vals).as_str());
    }
}
fn scalar_string_list(interp: &Interp, name: &str) -> Vec<String> {
    scalar_get(interp, name)
        .and_then(|raw| Value::from_str(&raw).as_list())
        .map(|items| items.iter().map(|v| v.as_str().to_string()).collect())
        .unwrap_or_default()
}
fn scalar_string_list_set(interp: &mut Interp, name: &str, values: &[String]) {
    if values.is_empty() {
        scalar_remove(interp, name);
    } else {
        let vals: Vec<Value> = values.iter().map(|s| Value::from_str(s)).collect();
        scalar_set(interp, name, Value::from_list(&vals).as_str());
    }
}
pub(super) fn creation_order_get(interp: &Interp) -> Vec<String> {
    scalar_string_list(interp, "creation_order")
}
pub(super) fn creation_order_push(interp: &mut Interp, key: &str) {
    let mut order = creation_order_get(interp);
    order.push(key.to_string());
    scalar_string_list_set(interp, "creation_order", &order);
}
pub(super) fn creation_order_remove(interp: &mut Interp, key: &str) {
    let mut order = creation_order_get(interp);
    order.retain(|k| k != key);
    scalar_string_list_set(interp, "creation_order", &order);
}
fn creation_order_rename(interp: &mut Interp, old: &str, new: &str) {
    let mut order = creation_order_get(interp);
    if let Some(slot) = order.iter_mut().find(|k| k.as_str() == old) {
        *slot = new.to_string();
        scalar_string_list_set(interp, "creation_order", &order);
    }
}
const TBL_MY_DETACHED: &str = "ext.oo.my_detached";
const TBL_MYCLASS_DETACHED: &str = "ext.oo.myclass_detached";
fn detached_key(ns: &str) -> (String, String) {
    (ns.to_string(), String::new())
}
fn is_detached(interp: &Interp, ns: &str, myclass: bool) -> bool {
    let table = if myclass {
        TBL_MYCLASS_DETACHED
    } else {
        TBL_MY_DETACHED
    };
    interp.module_table_value(table, ns, "").is_some()
}
fn set_detached(interp: &mut Interp, ns: &str, myclass: bool) {
    let table = if myclass {
        TBL_MYCLASS_DETACHED
    } else {
        TBL_MY_DETACHED
    };
    interp.module_table_insert(table, detached_key(ns), "1".to_string());
}
fn clear_detached(interp: &mut Interp, ns: &str) {
    interp.module_table_remove(TBL_MY_DETACHED, &detached_key(ns));
    interp.module_table_remove(TBL_MYCLASS_DETACHED, &detached_key(ns));
}
const TBL_NS_OWNER: &str = "ext.oo.ns_owner";
fn ns_owner_key(ns: &str) -> (String, String) {
    (ns.to_string(), String::new())
}
pub(super) fn ns_owner(interp: &Interp, ns: &str) -> Option<String> {
    {
        if let Some(id) = oo_lookup_name(interp, ns) {
            if oo_obj_get_by_id(interp, id).is_some_and(|o| o.ns == id) {
                return Some(oo_name_of(interp, id).to_string());
            }
        }
    }
    interp.module_table_value(TBL_NS_OWNER, ns, "")
}
fn ns_owner_set(interp: &mut Interp, ns: &str, owner: &str) {
    interp.module_table_insert(TBL_NS_OWNER, ns_owner_key(ns), owner.to_string());
}
fn ns_owner_remove(interp: &mut Interp, ns: &str) {
    interp.module_table_remove(TBL_NS_OWNER, &ns_owner_key(ns));
}
fn ns_owner_namespaces(interp: &Interp) -> Vec<String> {
    interp
        .module_table_entries(TBL_NS_OWNER)
        .into_iter()
        .map(|((ns, _), _)| ns)
        .collect()
}
pub(super) fn oo_is_object_ns(interp: &Interp, ns: &str) -> bool {
    ns_owner(interp, ns).is_some()
}

/// TclOO default command-resolution path for an object namespace:
/// instances/objects see `::oo::Helpers`, classes additionally see `::oo`.
/// Only seeds a namespace that has no path entry yet (a user-set path,
/// including the empty list, is authoritative).
pub(super) fn ensure_object_ns_path(interp: &mut Interp, ns: &str) {
    if interp.ns.ns_command_path.contains_key(ns) {
        return;
    }
    let Some(owner) = ns_owner(interp, ns) else {
        return;
    };
    let path = if oo_is_class(interp, &owner) {
        vec!["::oo::Helpers".to_string(), "::oo".to_string()]
    } else {
        vec!["::oo::Helpers".to_string()]
    };
    interp.ns.ns_command_path.insert(ns.to_string(), path);
}
pub(super) fn oo_ns_has_delegate_child(interp: &Interp, ns: &str) -> bool {
    let Some(owner) = ns_owner(interp, ns) else {
        return false;
    };
    oo_class_of(interp, &owner).is_some_and(|c| c.delegate.is_some())
}
pub(super) fn oo_is_delegate_parent_ns(interp: &Interp, ns: &str) -> bool {
    ns.strip_suffix(":: oo ")
        .is_some_and(|p| oo_ns_has_delegate_child(interp, p))
}
pub(super) fn oo_has_virtual_my(interp: &Interp, ns: &str) -> bool {
    oo_is_object_ns(interp, ns) && !is_detached(interp, ns, false)
}
fn resolve_virtual_owner(
    interp: &Interp,
    qualified_cmd: &str,
    suffix: &str,
    myclass: bool,
) -> Option<String> {
    let ns = qualified_cmd.strip_suffix(suffix)?;
    if is_detached(interp, ns, myclass) {
        return None;
    }
    ns_owner(interp, ns)
}
pub(super) fn resolve_virtual_my_owner(interp: &Interp, qualified_cmd: &str) -> Option<String> {
    resolve_virtual_owner(interp, qualified_cmd, "::my", false)
}
pub(super) fn resolve_virtual_myclass_owner(
    interp: &Interp,
    qualified_cmd: &str,
) -> Option<String> {
    resolve_virtual_owner(interp, qualified_cmd, "::myclass", true)
}
#[inline]
pub(super) fn map_slot_word(interp: &mut Interp, key: &str, word: &str) {
    interp.module_table_insert(TBL_SLOT_WORDS, linked_key(key), word.to_string());
}

pub(super) fn capture_define_caller(interp: &mut Interp) -> Option<u32> {
    let ns_name = interp.current_ns_name_str().to_string();
    let caller_id = oo_intern_name(interp, &ns_name);
    {
        let prev = scalar_u32(interp, "define_caller_ns");
        scalar_u32_set(interp, "define_caller_ns", Some(caller_id));
        prev
    }
}

pub(super) fn enter_namespace(interp: &mut Interp, ns_name: &str) -> perf_guard::SymId {
    let new_ns = interp.sym_intern(ns_name);
    interp.replace_current_namespace(new_ns)
}

pub(super) fn push_unique(list: &mut Vec<String>, name: &str) {
    if !list.iter().any(|x| x == name) {
        list.push(name.to_string());
    }
}

#[inline]
pub(super) fn canonical_name(k: &str) -> String {
    if k.starts_with("::") {
        k.to_string()
    } else {
        format!("::{k}")
    }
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

#[inline]
pub(super) fn current_ns_str(interp: &Interp) -> String {
    interp.current_ns_name_str().to_string()
}
#[inline]
pub(super) fn class_delegate(interp: &Interp, class_key: &str) -> Option<u32> {
    oo_class_of(interp, class_key).and_then(|c| c.delegate)
}
#[inline]
pub(super) fn class_delegate_key(interp: &Interp, class_key: &str) -> Option<String> {
    class_delegate(interp, class_key).map(|id| oo_name_of(interp, id).to_string())
}

macro_rules! does_not_refer {
    ($interp:expr, $kind_obj:expr, $typed:expr) => {{
        let typed: &str = $typed;
        if $kind_obj {
            set_error_code(
                $interp,
                &ec::lookup_object(&rtcl_vm::value::tcl_quote(typed)),
            );
            Error::Msg(format!("{} does not refer to an object", typed))
        } else {
            set_error_code(
                $interp,
                &ec::lookup_class(&rtcl_vm::value::tcl_quote(typed)),
            );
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
    oo_ctx_resume, oo_ctx_suspend, ActiveMethod, OoPages,
};

use defwords::*;
use dispatch::*;
use info::*;
use lifecycle::*;
use model::*;
use resolve::*;

#[inline]
fn builtin_method(interp: &Interp, name: &'static str) -> MethodDef {
    MethodDef::builtin(interp, name, true)
}
#[inline]
fn method_body_name(interp: &Interp, def: MethodDef) -> String {
    oo_name_of(interp, def.body).to_string()
}
#[inline]
pub(crate) fn bytecode_lookup_object(interp: &mut Interp, typed: &str) -> Option<String> {
    resolve::resolve_object_key(interp, typed).map(|s| s.to_string())
}
#[inline]
pub(crate) fn bytecode_lookup_class(interp: &mut Interp, typed: &str) -> Result<String> {
    info::resolve_class_arg(interp, typed)
}
#[inline]
pub(crate) fn bytecode_class_method_body(interp: &Interp, key: &str, meth: &str) -> Option<String> {
    info::class_method_def(interp, key, meth).map(|d| method_body_name(interp, d))
}

pub(crate) fn bytecode_obj_method_body(interp: &Interp, key: &str, meth: &str) -> Option<String> {
    let def = oo_obj_get(interp, key)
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
    let cp = oo_class_of(interp, key)?.clone();
    let m = if ctor {
        cp.constructor.as_ref()
    } else {
        cp.destructor.as_ref()
    }?;
    Some(oo_name_of(interp, m.body).to_string())
}

fn reg_obj(interp: &mut Interp, key: &str, func: CommandFunc) {
    let key = key.to_string();
    if interp.cmd.object_insert(key.clone(), func).is_none() {
        interp.note_new_command(&key);
    }
    register_object_emitter(interp, &key);
    interp.invalidate(InvalidationReason::TableMutated);
}

/// 编译期守卫：仅当该名字此刻解析为 OO 对象/内建命令 facet 时才把 emitter
/// 给编译器（被 proc/alias 覆盖或已卸载时回落 DynCall/正常分派）。
fn object_command_guard(interp: &Interp, name: &str) -> bool {
    use rtcl_vm::interp::commands::namespace::{resolve_command_common, CmdFacet};
    matches!(
        resolve_command_common(interp, name),
        Some((_, CmdFacet::Object | CmdFacet::Builtin))
    )
}

/// 为对象命令登记 ExtCall emitter（按名 guard；模块卸载随 owner 撤销）。
pub(super) fn register_object_emitter(interp: &mut Interp, key: &str) {
    let ext_id = scalar_get(interp, "obj_ext_id")
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    if ext_id == 0 {
        return;
    }
    interp.register_command_emitter_guarded("oo", key, ext_id, object_command_guard);
    let bare = key.trim_start_matches(':');
    if !bare.is_empty() && bare != key {
        interp.register_command_emitter_guarded("oo", bare, ext_id, object_command_guard);
    }
}

fn reg_oo(interp: &mut Interp, key: &str, usage: &'static str, func: CommandFunc) {
    let key = key.to_string();
    if interp.cmd.builtin_insert(key.clone(), func).is_none() {
        interp.note_new_command(&key);
    }
    interp.cmd_category_insert(&key, rtcl_vm::command::CommandCategory::Extension);
    interp.cmd_meta_insert(
        &key,
        rtcl_vm::command::CommandMeta {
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
        oo_intern_name(interp, &ns_str),
        oo_intern_name(interp, key),
        oo_intern_name(interp, "::oo::class"),
    );
    oo_obj_insert(
        interp,
        key,
        OoObject::new_class(ns, base + offset, class, part),
    );
    creation_order_push(interp, key);

    ns_owner_set(interp, &ns_str, key);
    ensure_object_ns_path(interp, &ns_str);
}

const DEFINE_WORDS: &str = "classmethod constructor definitionnamespace deletemethod destructor export forward initialise initialize method private renamemethod self unexport filter mixin superclass variable";
const DEFINE_SLOTS: &str = "mixin superclass variable filter";
const OBJDEFINE_WORDS: &str = "class deletemethod export forward method private renamemethod self unexport filter mixin variable";
const OBJDEFINE_SLOTS: &str = "filter variable mixin";
const INFOCLASS_ORDER: &str = "instances mixins subclasses variables definition filters methodtype call forward superclasses constructor destructor methods properties definitionnamespace";
const INFOOBJECT_ORDER: &str = "mixins definition filters variables methodtype call forward isa namespace methods vars class creationid properties";

/// Lightweight native-surface bootstrap (before module load): top namespace
/// and its Tcl-visible bootstrap variables, matching the eager-init surface
/// without allocating OoState/classes/commands.
pub(crate) fn init_surface(interp: &mut Interp) {
    interp.ensure_ns_path("::oo");
    if let Some(info) = interp.ns.namespaces.get_mut("::oo") {
        info.export_patterns = vec!["[a-z]*".to_string()];
    }
    let _ = interp.set_var("::oo::version", Value::from_str("1.3"));
    let _ = interp.set_var("::oo::patchlevel", Value::from_str("1.3.1"));
}

pub(crate) fn init(interp: &mut Interp) {
    interp.ensure_ns_path("::oo");
    if let Some(info) = interp.ns.namespaces.get_mut("::oo") {
        info.export_patterns = vec!["[a-z]*".to_string()];
    }
    let base = oo_cur_obj_id(interp);
    let boot_ns = |offset: usize| format!("::oo::Obj{}", base + offset);
    for ns in oo_rows! { flat
        boot_ns(7), boot_ns(6), "::oo::define".to_string(), boot_ns(10), "::oo::Helpers".to_string(),
        boot_ns(9), boot_ns(2), "::oo::InfoObject".to_string(), "::oo::InfoClass".to_string(), boot_ns(5),
        boot_ns(1), boot_ns(3), boot_ns(8), "::oo::objdefine".to_string(), boot_ns(4),
    } {
        interp.ensure_ns_path(&ns);
    }

    let _metaclass_id = oo_intern_name(interp, "::oo::class");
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
    let slot_class_id = oo_intern_name(interp, "::oo::Slot");
    for &(key, offset, word, resolver) in &slots {
        let ns_str = boot_ns(offset);
        let nid = oo_intern_name(interp, &ns_str);
        let kid = oo_intern_name(interp, key);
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
        oo_obj_insert(interp, key, obj);
        ns_owner_set(interp, &ns_str, key);
        creation_order_push(interp, key);

        map_slot_word(interp, key, word);
    }

    for &(key, _, _, _) in &slots[7..] {
        reg_obj(interp, key, cmd_oo_slot);
    }

    let bootstrap = Rc::new(
        rtcl_ir::decode_unit(include_bytes!(concat!(
            env!("OUT_DIR"),
            "/oo_bootstrap.rtbc"
        )))
        .expect("decode oo bootstrap AOT unit"),
    );
    interp.register_module_bytecode_unit("oo.bootstrap", bootstrap);
    // 表面预置（CLI lazy 路径）已提供 version/patchlevel：跳过 bootstrap
    // 求值，避免首次 OO dispatch 触发惰性装载时在 trace 中冒出内部 set/
    // info exists 命令并扰动行锚（无表面/卸载后重装才会执行）。
    if interp.get_var("::oo::version").is_err() || interp.get_var("::oo::patchlevel").is_err() {
        interp
            .eval_module_bytecode_unit("oo.bootstrap")
            .expect("oo bootstrap unit registered")
            .expect("oo bootstrap unit executes");
    }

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

    if let Some(counter) = interp.shared_data::<std::cell::Cell<usize>>("oo.ns_counter") {
        counter.set(base + 19);
    }
}

#[inline]
fn builtin_methods(interp: &Interp, rows: &[(&'static str, bool)]) -> Vec<(String, MethodDef)> {
    rows.iter()
        .map(|&(name, exported)| (name.to_string(), MethodDef::builtin(interp, name, exported)))
        .collect()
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
    interp.cmd.insert_hidden(format!("{ns}::property"));
}

fn register_define_word(interp: &mut Interp, key: &str, word: &str) {
    reg_oo(interp, key, "?arg ...?", cmd_oo_define_word);
    map_slot_word(interp, key, word);
}

// ── tests ──────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::{inspect_proc_memo, is_oo_cmd_key, oo_class_of, MethodDefId};
    use rtcl_vm::interp::Interp;

    const CASES: &str = include_str!("../data/oo_cases.txt");

    fn new_interp() -> Interp {
        let mut interp = Interp::new();
        crate::register_and_load(&mut interp).expect("install oo module");
        interp
    }

    fn unescape(s: &str) -> String {
        let mut out = String::new();
        let mut it = s.chars();
        while let Some(c) = it.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            match it.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some('\\') => out.push('\\'),
                Some(o) => {
                    out.push('\\');
                    out.push(o);
                }
                None => out.push('\\'),
            }
        }
        out
    }

    fn run_cases(data: &str, tag: &str) {
        let mut interp = Interp::new();
        for line in data.lines() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut parts = line.splitn(4, '\t');
            if parts.next() != Some(tag) {
                continue;
            }
            let op = parts.next().unwrap();
            let script = unescape(parts.next().unwrap());
            let want = unescape(parts.next().unwrap_or(""));
            match op {
                "e" | "r" | "x" | "n" | "c" | "m" | "q" | "i" | "ip" => {
                    interp = new_interp();
                    if matches!(op, "i" | "ip") {
                        let _ =
                            interp.eval("namespace import ::rtcl::*; namespace import ::rtcl::*");
                    }
                }
                _ => {}
            }
            match op {
                "e" | "s" | "i" => assert_eq!(
                    interp.eval(&script).unwrap().as_str(),
                    want,
                    "case: {script}"
                ),
                "p" | "q" | "ip" => {
                    let _ = interp.eval(&script).unwrap();
                }
                "r" | "E" => assert_eq!(
                    interp.eval(&script).unwrap_err().to_string(),
                    want,
                    "case: {script}"
                ),
                "x" | "X" => assert!(interp.eval(&script).is_err(), "case: {script}"),
                "n" => assert!(
                    !interp.eval(&script).unwrap().as_str().is_empty(),
                    "case: {script}"
                ),
                "c" => assert!(
                    interp.eval(&script).unwrap().as_str().contains(&want),
                    "case: {script}"
                ),
                "m" => {
                    let e = interp.eval(&script).unwrap_err().to_string();
                    assert!(e.contains(&want), "case: {script}: {e}");
                }
                other => panic!("bad case op {other}"),
            }
        }
    }

    macro_rules! case_tests {
        ($data:expr, $( $(#[$m:meta])* $name:ident => $tag:literal ),* $(,)?) => {
            $( $(#[$m])* #[test] fn $name() { run_cases($data, $tag); } )*
        };
    }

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
        let mut interp = new_interp();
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

    #[test]
    fn module_install_loads_via_runtime_registry_and_unloads() {
        let mut interp = Interp::new();
        assert!(!interp.runtime_module_loaded("oo"));
        crate::register(&mut interp);
        assert!(interp.load_runtime_module("oo").unwrap());
        assert!(interp.runtime_module_loaded("oo"));
        assert_eq!(
            interp.eval("package require TclOO").unwrap().as_str(),
            "1.3.1"
        );
        assert_eq!(
            interp
                .eval("set o [oo::object new]; info object creationid $o")
                .unwrap()
                .as_str(),
            "20"
        );
        assert!(interp.load_runtime_module("oo").unwrap());
        assert!(interp
            .eval_module_bytecode_unit("oo.info")
            .is_some_and(|r| r.is_ok()));
    }

    #[test]
    fn package_require_autoloads_registered_module() {
        let mut interp = Interp::new();
        crate::register(&mut interp);
        assert_eq!(
            interp.eval("package require TclOO").unwrap().as_str(),
            "1.3.1"
        );
        assert!(interp.runtime_module_loaded("oo"));
        let amb = interp.eval("info com").unwrap_err().to_string();
        assert!(amb.contains("class") && amb.contains("object"), "{amb}");
    }

    #[test]
    fn object_commands_register_guarded_extcall_emitters() {
        let mut interp = new_interp();
        interp.eval("oo::object create ob_demo").unwrap();
        let emitters = interp.command_emitters();
        assert!(
            emitters.iter().any(|e| e.name == "::ob_demo")
                && emitters.iter().any(|e| e.name == "ob_demo"),
            "object command emitter registered in canonical and bare forms"
        );
        assert!(interp.command_emitter_for("::oo::define").is_some());
        assert!(interp.command_emitter_for("oo::class").is_some());
        assert!(interp.command_emitter_for("oo::nosuch").is_none());
        // Object command call still routes through the same OO dispatch.
        interp
            .eval("oo::objdefine ob_demo method ping {} { return pong }")
            .unwrap();
        assert_eq!(interp.eval("ob_demo ping").unwrap().as_str(), "pong");
        interp.eval("ob_demo destroy").unwrap();
        let after = interp.command_emitters();
        assert!(!after
            .iter()
            .any(|e| e.name == "ob_demo" || e.name == "::ob_demo"));
        assert!(interp.eval("ob_demo ping").is_err());
    }

    #[test]
    fn core_invalidation_rows_for_oo_behaviour() {
        for (setup, scenario, want_epoch, want_gen) in [
            (&[][..], "oo::object create ob1", 0u64, 1u64),
            (&["rename set set_orig"][..], "oo::object create set", 1, 1),
            (&["oo::object create ob2"][..], "ob2 destroy", 0, 1),
        ] {
            let mut interp = new_interp();
            for s in setup {
                interp.eval(s).unwrap();
            }
            let e0 = interp.tier1_epoch;
            let g0 = interp.cmd.generation;
            interp.eval(scenario).unwrap();
            assert_eq!(interp.tier1_epoch - e0, want_epoch, "{scenario}");
            assert_eq!(interp.cmd.generation - g0, want_gen, "{scenario}");
        }
    }

    #[test]
    fn method_and_next_bodies_are_procbody_units() {
        let mut interp = new_interp();
        interp
            .eval(
                "oo::class create Base { method m {} { return base } }\n\
                 oo::class create Sub { superclass Base; method m {} { next } }\n\
                 set o [Sub new]\n\
                 $o m",
            )
            .expect("base/next method chain");
        let ids: Vec<(&str, MethodDefId)> = {
            ["::Base", "::Sub"]
                .iter()
                .map(|cls| {
                    let c = oo_class_of(&interp, cls).expect("class");
                    let id = c
                        .methods
                        .iter()
                        .find(|(n, _)| n == "m")
                        .expect("method m")
                        .1
                        .id;
                    (*cls, id)
                })
                .collect()
        };
        for (cls, id) in ids {
            let addr = inspect_proc_memo(&interp, id, |memo| {
                assert!(!memo.is_empty(), "{cls} method body not compiled");
                memo[0].def.compiled.expect("compiled proc body")
            })
            .expect("method proc memo present");
            let code = interp
                .pages
                .bytecode(addr)
                .expect("compiled proc body in code pages");
            assert_eq!(code.kind, rtcl_vm::UnitKind::ProcBody, "{cls}");
        }
    }

    #[test]
    fn redefined_method_drops_stale_proc_memo() {
        let mut interp = new_interp();
        interp
            .eval("oo::class create C { method m {} { return 1 } }; set o [C new]; $o m")
            .unwrap();
        let old_id = {
            oo_class_of(&interp, "::C")
                .unwrap()
                .methods
                .iter()
                .find(|(n, _)| n == "m")
                .unwrap()
                .1
                .id
        };
        assert!(inspect_proc_memo(&interp, old_id, |memo| !memo.is_empty()).unwrap_or(false));
        interp
            .eval("oo::define C { method m {} { return 2 } }")
            .unwrap();
        assert!(inspect_proc_memo(&interp, old_id, |_| ()).is_none());
        assert_eq!(interp.eval("$o m").unwrap().as_str(), "2");
    }

    #[test]
    fn dual_facet_groups_with_oo() {
        for script in [
            include_str!("../data/probe_dual_facet_2.tcl"),
            include_str!("../data/probe_dual_facet_5.tcl"),
        ] {
            let mut interp = new_interp();
            interp.eval(script).expect("oo facet probe");
            assert!(interp.cmd.entries.keys().all(|k| interp.cmd.is_live(k)));
            for t in interp.cmd.order_tails("::") {
                let full = format!("::{t}");
                assert!(interp.cmd.is_live(&full) || interp.cmd.is_live(t));
            }
        }
    }

    #[test]
    fn module_unload_removes_extension_hooks_and_state() {
        let mut interp = Interp::new();
        crate::register_and_load(&mut interp).unwrap();
        let obj_ns = interp
            .eval("info object namespace ::oo::object")
            .unwrap()
            .as_str()
            .to_string();
        assert!(interp
            .module_table_value("ext.namespace.virtual", &obj_ns, "")
            .is_some());
        assert_eq!(
            interp
                .module_table_value("ext.virtual.local", &obj_ns, "my")
                .as_deref(),
            Some("oo.my")
        );
        assert!(interp.virtual_command("oo.my").is_some());
        assert!(interp.virtual_command("oo.internal").is_some());
        assert!(interp.module_bytecode_unit("oo.bootstrap").is_some());
        assert!(interp.module_bytecode_unit("ext.info.entry").is_some());
        assert!(interp
            .module_bytecode_unit("ext.bytecode.resolve_type")
            .is_some());
        assert!(interp.module_bytecode_unit("ext.coro.suspend").is_some());
        assert!(interp
            .module_bytecode_unit("ext.info.subcommands")
            .is_some());
        assert!(interp
            .module_bytecode_unit("ext.ensemble.target_override")
            .is_some());
        assert!(interp.unload_runtime_module("oo").unwrap());
        assert!(interp.module_bytecode_unit("oo.bootstrap").is_none());
        assert!(interp
            .module_bytecode_unit("ext.info.subcommands")
            .is_none());
        assert!(interp
            .module_bytecode_unit("ext.ensemble.target_override")
            .is_none());
        assert!(interp
            .module_table_value("ext.namespace.virtual", &obj_ns, "")
            .is_none());
        assert!(interp
            .module_table_value("ext.virtual.local", &obj_ns, "my")
            .is_none());
        assert!(interp.virtual_command("oo.my").is_none());
        assert!(interp.virtual_command("oo.internal").is_none());
        assert!(interp.module_bytecode_unit("ext.info.entry").is_none());
        assert!(interp
            .module_bytecode_unit("ext.bytecode.resolve_type")
            .is_none());
        assert!(interp.module_bytecode_unit("ext.coro.suspend").is_none());
        assert!(interp
            .module_table_value("ext.virtual.qualified", "::oo::internal", "")
            .is_none());
        assert!(interp.module_root_page("oo").is_none());
    }

    #[test]
    fn renaming_my_clears_virtual_resolution() {
        let mut interp = Interp::new();
        crate::register_and_load(&mut interp).unwrap();
        let ns = interp
            .eval("oo::object create obj\ninfo object namespace obj")
            .unwrap()
            .as_str()
            .to_string();
        assert_eq!(
            interp
                .module_table_value("ext.virtual.local", &ns, "my")
                .as_deref(),
            Some("oo.my")
        );
        interp
            .eval(&format!("rename {ns}::my {ns}::renamed_my"))
            .unwrap();
        assert!(interp
            .module_table_value("ext.virtual.local", &ns, "my")
            .is_none());
        assert!(interp
            .module_table_value("ext.virtual.qualified", &format!("{ns}::my"), "")
            .is_none());
        assert_eq!(
            interp
                .eval(&format!("info commands {ns}::my"))
                .unwrap()
                .as_str(),
            ""
        );
        assert!(interp.eval(&format!("{ns}::my")).is_err());
    }

    #[test]
    fn replacing_my_with_proc_detaches_virtual_command() {
        let mut interp = Interp::new();
        crate::register_and_load(&mut interp).unwrap();
        let ns = interp
            .eval("oo::class create C\nC new\nset o [C new]\ninfo object namespace $o")
            .unwrap()
            .as_str()
            .to_string();
        interp
            .eval(&format!("proc {ns}::my {{}} {{return custom}}"))
            .unwrap();
        assert_eq!(
            interp.eval(&format!("{ns}::my")).unwrap().as_str(),
            "custom"
        );
        interp
            .eval(&format!("rename {ns}::my {ns}::renamed_my"))
            .unwrap();
        assert_eq!(
            interp
                .eval(&format!("info commands {ns}::my"))
                .unwrap()
                .as_str(),
            ""
        );
        assert!(interp.eval(&format!("{ns}::my")).is_err());
    }

    #[test]
    fn object_namespace_default_path_exposes_helpers_without_fallback() {
        let mut interp = Interp::new();
        crate::register_and_load(&mut interp).unwrap();
        let ns = interp
            .eval("oo::class create C\nset o [C new]\ninfo object namespace $o")
            .unwrap()
            .as_str()
            .to_string();
        let class_ns = interp
            .eval("info object namespace C")
            .unwrap()
            .as_str()
            .to_string();
        assert_eq!(
            interp
                .eval(&format!("namespace eval {ns} {{namespace path}}"))
                .unwrap()
                .as_str(),
            "::oo::Helpers"
        );
        assert_eq!(
            interp
                .eval(&format!("namespace eval {class_ns} {{namespace path}}"))
                .unwrap()
                .as_str(),
            "::oo::Helpers ::oo"
        );
        assert_eq!(
            interp
                .eval(&format!("namespace eval {ns} {{info commands self}}"))
                .unwrap()
                .as_str(),
            "self"
        );
        assert_eq!(
            interp
                .eval(&format!(
                    "namespace eval {ns} {{namespace which -command self}}"
                ))
                .unwrap()
                .as_str(),
            "::oo::Helpers::self"
        );
        assert_eq!(
            interp
                .eval(&format!(
                    "namespace eval {ns} {{namespace path {{}}; namespace which -command self}}"
                ))
                .unwrap()
                .as_str(),
            ""
        );
        assert_eq!(
            interp
                .eval(&format!(
                    "oo::class create D {{method m {{}} {{namespace path {{}}; catch {{self}} e; set e}}}}"
                ))
                .unwrap()
                .as_str(),
            "::D"
        );
        assert_eq!(
            interp.eval("set d [D new]\n$d m").unwrap().as_str(),
            "invalid command name \"self\""
        );
        let listed = interp
            .eval(&format!("info commands {ns}::*"))
            .unwrap()
            .as_str()
            .to_string();
        assert!(listed.contains(&format!("{ns}::my")), "listed={listed:?}");
        assert!(
            listed.contains(&format!("{ns}::myclass")),
            "listed={listed:?}"
        );
        assert!(!listed.contains("::oo::Helpers::"), "listed={listed:?}");
        assert_eq!(
            interp
                .eval(&format!("info cmdtype {ns}::my"))
                .unwrap()
                .as_str(),
            "privateObject"
        );
        assert_eq!(
            interp
                .eval(&format!("info cmdtype {ns}::myclass"))
                .unwrap()
                .as_str(),
            "privateClass"
        );
    }

    #[test]
    fn namespace_children_lists_virtual_object_namespaces() {
        let mut interp = Interp::new();
        crate::register_and_load(&mut interp).unwrap();
        let class_ns = interp
            .eval("oo::class create E\ninfo object namespace E")
            .unwrap()
            .as_str()
            .to_string();
        let inst_ns = interp
            .eval("set e [E new]\ninfo object namespace $e")
            .unwrap()
            .as_str()
            .to_string();
        let children = interp
            .eval("namespace children ::oo")
            .unwrap()
            .as_str()
            .to_string();
        assert!(
            children.split_whitespace().any(|c| c == class_ns),
            "{children}"
        );
        assert!(
            children.split_whitespace().any(|c| c == inst_ns),
            "{children}"
        );
    }

    #[test]
    fn core_without_oo_module_has_no_oo_surface() {
        let mut interp = Interp::new();
        assert!(interp.loaded_runtime_modules().is_empty());
        assert!(interp.runtime_module_names().is_empty());
        assert!(interp.eval("oo::class create X {}").is_err());
        assert!(interp.eval("info class superclasses ::oo::object").is_err());
        assert!(interp.eval("package require TclOO").is_err());
        assert_eq!(interp.eval("namespace exists ::oo").unwrap().as_str(), "0");
        assert_eq!(interp.eval("info commands ::oo::*").unwrap().as_str(), "");
    }

    #[test]
    fn module_unload_removes_all_oo_surface_and_reinstalls() {
        let mut interp = Interp::new();
        crate::register_and_load(&mut interp).unwrap();
        interp
            .eval(
                "oo::class create Widget { variable n 3; method get {} { return $n } }\
                 ; set w [Widget new]\
                 ; namespace eval ::oo { set marker 1 }\
                 ; package require TclOO",
            )
            .unwrap();
        let wns = interp
            .eval("info object namespace $w")
            .unwrap()
            .as_str()
            .to_string();
        interp.eval(&format!("set {}::secret 9", wns)).unwrap();
        assert!(interp.cmd.object_keys().next().is_some());
        assert!(interp.cmd.builtin_keys().any(|k| is_oo_cmd_key(k)));

        assert!(interp.unload_runtime_module("oo").unwrap());
        assert!(!interp.runtime_module_loaded("oo"));
        assert!(interp.pkg.packages.get("TclOO").is_none());
        assert!(interp.pkg.packages.get("oo").is_none());
        assert!(interp.module_root_page("oo").is_none());
        assert!(interp.cmd.object_keys().next().is_none());
        assert!(interp.cmd.entries.keys().all(|k| !is_oo_cmd_key(k)));
        assert_eq!(interp.eval("info commands ::oo::*").unwrap().as_str(), "");
        assert_eq!(interp.eval("namespace exists ::oo").unwrap().as_str(), "0");
        assert_eq!(
            interp.eval("info exists ::oo::marker").unwrap().as_str(),
            "0"
        );
        assert_eq!(
            interp.eval("info exists ::oo::version").unwrap().as_str(),
            "0"
        );
        assert_eq!(
            interp
                .eval(&format!("info exists {}::secret", wns))
                .unwrap()
                .as_str(),
            "0"
        );
        assert!(interp.eval("Widget new").is_err());
        let children = interp.eval("namespace children ::").unwrap();
        let children_s = children.as_str().to_string();
        assert!(
            !children_s.split_whitespace().any(|n| n == "::oo"),
            "children={children_s:?} namespaces={:?} order={:?}",
            interp.ns.namespaces.keys().collect::<Vec<_>>(),
            interp.ns.ns_order
        );

        // `package require` triggers reinstall even after a full unload.
        assert_eq!(
            interp.eval("package require TclOO").unwrap().as_str(),
            "1.3.1"
        );
        assert!(interp.runtime_module_loaded("oo"));
        assert_eq!(
            interp
                .eval("oo::class create K { method m {} { return ok } }; [K new] m")
                .unwrap()
                .as_str(),
            "ok"
        );

        // Explicit `load oo` reloads too.
        assert!(interp.unload_runtime_module("oo").unwrap());
        interp.eval("load oo").unwrap();
        assert!(interp.runtime_module_loaded("oo"));
        assert!(interp
            .eval("oo::object new")
            .unwrap()
            .as_str()
            .starts_with("::oo::Obj"));
    }

    #[test]
    fn package_require_oo_and_autoload_triggers() {
        let mut interp = Interp::new();
        crate::register(&mut interp);
        assert_eq!(interp.eval("package require oo").unwrap().as_str(), "1.3.1");
        assert!(interp.runtime_module_loaded("oo"));
        assert!(!interp
            .eval("package names")
            .unwrap()
            .as_str()
            .split_whitespace()
            .any(|n| n == "oo"));

        let mut interp = Interp::new();
        crate::register(&mut interp);
        assert_eq!(
            interp
                .eval("info class superclasses ::oo::class")
                .unwrap()
                .as_str()
                .contains("::oo::object"),
            true
        );
        assert!(interp.runtime_module_loaded("oo"));

        let mut interp = Interp::new();
        crate::register(&mut interp);
        assert_eq!(
            interp
                .eval("oo::class create Lazy { method m {} { return lazy } }; [Lazy new] m")
                .unwrap()
                .as_str(),
            "lazy"
        );
        assert!(interp.runtime_module_loaded("oo"));
    }

    #[test]
    fn rtcl_module_command_drives_registry() {
        let mut interp = Interp::new();
        crate::register(&mut interp);
        assert_eq!(interp.eval("::rtcl::module list").unwrap().as_str(), "oo");
        assert_eq!(interp.eval("::rtcl::module loaded").unwrap().as_str(), "");
        interp.eval("::rtcl::module load oo").unwrap();
        assert!(interp.runtime_module_loaded("oo"));
        assert_eq!(interp.eval("::rtcl::module loaded").unwrap().as_str(), "oo");
        assert!(interp
            .eval("::rtcl::module services")
            .unwrap()
            .as_str()
            .contains("oo.info"));
        interp.eval("::rtcl::module unload oo").unwrap();
        assert!(!interp.runtime_module_loaded("oo"));
        assert!(interp.eval("::rtcl::module bogus").is_err());
    }

    #[test]
    fn fork_child_reloads_oo_with_shared_counter() {
        let mut parent = Interp::new();
        crate::register_and_load(&mut parent).unwrap();
        let p_id = parent
            .eval("oo::class create P { method m {} { return p } }; info object creationid [P new]")
            .unwrap()
            .as_str()
            .to_string();
        let mut child = Interp::fork_child(&parent);
        assert!(child.runtime_module_loaded("oo"));
        let obj_ns = child
            .eval("info object namespace ::oo::object")
            .unwrap()
            .as_str()
            .to_string();
        assert!(child
            .module_table_value("ext.namespace.virtual", &obj_ns, "")
            .is_some());
        assert!(child.module_root_page("oo").is_some());
        assert_eq!(child.eval("info commands ::P").unwrap().as_str(), "");
        let c_id = child
            .eval("oo::class create C { method m {} { return c } }; info object creationid [C new]")
            .unwrap()
            .as_str()
            .to_string();
        assert_ne!(p_id, c_id);
        let p_id2 = parent
            .eval("info object creationid [P new]")
            .unwrap()
            .as_str()
            .to_string();
        assert_ne!(p_id, p_id2);
        assert_ne!(c_id, p_id2);
    }

    #[test]
    fn surface_registration_is_lazy_and_preserves_queries() {
        let mut interp = Interp::new();
        crate::register_with_surface(&mut interp);
        assert!(!interp.runtime_module_loaded("oo"));
        assert_eq!(interp.eval("namespace exists ::oo").unwrap().as_str(), "1");
        assert_eq!(interp.eval("set ::oo::version").unwrap().as_str(), "1.3");
        assert!(!interp.runtime_module_loaded("oo"));
        assert_eq!(
            interp
                .eval("llength [info commands ::oo::*]")
                .unwrap()
                .as_str(),
            "14"
        );
        assert!(interp.runtime_module_loaded("oo"));

        let mut interp = Interp::new();
        crate::register_with_surface(&mut interp);
        assert!(interp
            .eval("package names")
            .unwrap()
            .as_str()
            .split_whitespace()
            .any(|n| n == "TclOO"));
        assert!(interp.runtime_module_loaded("oo"));

        let mut interp = Interp::new();
        crate::register_with_surface(&mut interp);
        assert_eq!(
            interp
                .eval("namespace children ::oo")
                .unwrap()
                .as_str()
                .contains("::oo::Obj1"),
            true
        );
        assert!(interp.runtime_module_loaded("oo"));

        let mut interp = Interp::new();
        crate::register_with_surface(&mut interp);
        assert_eq!(
            interp
                .eval("proc ::oo::class {} {return shadowed}; ::oo::class")
                .unwrap()
                .as_str(),
            "shadowed"
        );
        assert!(interp.runtime_module_loaded("oo"));
        assert!(interp
            .eval("info gorp")
            .unwrap_err()
            .to_string()
            .contains("class"));
    }

    #[test]
    fn renamemethod_reports_self_and_target_conflicts() {
        let mut interp = new_interp();
        interp
            .eval(
                "oo::class create Z {
                    method m {} { return m }
                    method n {} { return n }
                }
                oo::object create zo
                oo::objdefine zo {
                    method a {} { return a }
                    method b {} { return b }
                }",
            )
            .unwrap();
        assert_eq!(
            interp
                .eval("oo::define Z renamemethod m m")
                .unwrap_err()
                .to_string(),
            "cannot rename method to itself"
        );
        assert_eq!(
            interp
                .eval("oo::define Z renamemethod m n")
                .unwrap_err()
                .to_string(),
            "method called n already exists"
        );
        assert_eq!(
            interp
                .eval("oo::define Z renamemethod nosuch nosuch")
                .unwrap_err()
                .to_string(),
            "method nosuch does not exist"
        );
        assert_eq!(
            interp
                .eval("oo::objdefine zo renamemethod a a")
                .unwrap_err()
                .to_string(),
            "cannot rename method to itself"
        );
        assert_eq!(
            interp
                .eval("oo::objdefine zo renamemethod a b")
                .unwrap_err()
                .to_string(),
            "method called b already exists"
        );
        interp
            .eval("oo::define Z unexport inherited; oo::define Z renamemethod n inherited")
            .unwrap_err();
        assert_eq!(
            interp
                .eval("oo::define Z renamemethod n inherited")
                .unwrap_err()
                .to_string(),
            "method called inherited already exists"
        );
    }

    #[test]
    fn bytecode_unit_hooks_preserve_oo_entry_and_lifecycle_queries() {
        let mut interp = new_interp();
        assert_eq!(
            interp
                .eval(
                    "oo::class create C {
                        constructor {x} { set ::cx $x }
                        method m {} { return 7 }
                    }
                    set o [C new 1]
                    info object class $o
                "
                )
                .unwrap()
                .as_str(),
            "::C"
        );
        assert_eq!(
            interp
                .eval("string trim [lindex [info class definition C m] 1]")
                .unwrap()
                .as_str(),
            "return 7"
        );
        assert_eq!(
            interp
                .eval("dict get [tcl::unsupported::getbytecode method C m] script")
                .unwrap()
                .as_str()
                .trim(),
            "return 7"
        );
        interp.eval("oo::object create z; rename z z2").unwrap();
        assert_eq!(
            interp.eval("info object class z2").unwrap().as_str(),
            "::oo::object"
        );
        interp
            .eval("oo::object create ::nsz::victim; namespace delete ::nsz")
            .unwrap();
        assert_eq!(
            interp
                .eval("info object isa object ::nsz::victim")
                .unwrap()
                .as_str(),
            "0"
        );
    }

    #[test]
    fn frame_metadata_is_projected_for_oo_methods() {
        let mut interp = new_interp();
        assert_eq!(
            interp
                .eval(
                    "oo::class create C {
                        method m {} {
                            list [dict get [info frame 0] method] [dict get [info frame 0] class]
                        }
                    }
                    [C new] m"
                )
                .unwrap()
                .as_str(),
            "m ::C"
        );
        assert_eq!(
            interp
                .eval(
                    "proc helper {} { dict get [info frame 2] method }
                    oo::class create D {
                        method m {} { helper }
                    }
                    [D new] m"
                )
                .unwrap()
                .as_str(),
            "m"
        );
        assert_eq!(
            interp
                .eval(
                    "oo::class create E {
                        method m {} {
                            oo::define C { dict exists [info frame 0] method }
                        }
                    }
                    [E new] m"
                )
                .unwrap()
                .as_str(),
            "0"
        );
    }

    #[test]
    fn coroutine_round_trip_preserves_method_context() {
        let mut interp = new_interp();
        let out = interp
            .eval(
                "oo::class create C {
                    method body {} {
                        set before [self object]
                        yield $before
                        list $before [self object] [self method]
                    }
                }
                set o [C new]
                set first [coroutine co $o body]
                set second [co]
                list $first $second $o",
            )
            .unwrap();
        let words = out.as_list().unwrap();
        assert_eq!(words[0].as_str(), words[2].as_str());
        let after = words[1].as_list().unwrap();
        assert_eq!(after[0].as_str(), words[2].as_str());
        assert_eq!(after[1].as_str(), words[2].as_str());
        assert_eq!(after[2].as_str(), "body");
    }
}
// ── 通用扩展点钩子实现（模块装载时由 install 注册）────────────────────

const TBL_NS_VIRTUAL: &str = "ext.namespace.virtual";
const TBL_NS_ALIAS_PARENT: &str = "ext.namespace.alias_parent";
const TBL_VIRTUAL_LOCAL: &str = "ext.virtual.local";
const TBL_VIRTUAL_QUALIFIED: &str = "ext.virtual.qualified";
const TBL_FRAME_METADATA: &str = "ext.frame.metadata";
const TBL_NEXT_FRAME_ACTIVE: &str = "ext.frame.next_active";
const TBL_SUSPENDED_BUSY: &str = "ext.coro.suspended_busy";
const TBL_DEFINE_BODY_ACTIVE: &str = "ext.define.body_active";
const TBL_DEFINE_PREFIX_ACTIVE: &str = "ext.define.prefix_active";
const TBL_ERROR_FRAME_LABEL: &str = "ext.error.frame_label";
const TBL_CMD_TYPE_FALLBACK: &str = "ext.command.type_fallback";
const TBL_CMD_NAME_AUGMENT: &str = "ext.command.name_augment";
const TBL_NS_CHILDREN: &str = "ext.namespace.children";

fn predicate_key(ns: &str) -> (String, String) {
    (ns.to_string(), String::new())
}

fn set_namespace_predicate(interp: &mut Interp, table: &str, ns: &str, present: bool) {
    let key = predicate_key(ns);
    if present {
        interp.module_table_insert(table, key, "1".to_string());
    } else {
        interp.module_table_remove(table, &key);
    }
}

fn sync_namespace_predicates(interp: &mut Interp, ns: &str) {
    let (is_virtual, has_delegate_child, is_delegate_parent) = (
        oo_is_object_ns(interp, ns),
        oo_ns_has_delegate_child(interp, ns),
        oo_is_delegate_parent_ns(interp, ns),
    );
    set_namespace_predicate(interp, TBL_NS_VIRTUAL, ns, is_virtual);
    set_namespace_predicate(interp, TBL_NS_ALIAS_PARENT, ns, is_delegate_parent);
    let derived = format!("{ns}:: oo ");
    set_namespace_predicate(interp, TBL_NS_ALIAS_PARENT, &derived, has_delegate_child);
    sync_virtual_commands(interp, ns);
    sync_namespace_children(interp, ns);
}

fn oo_children_list(interp: &Interp) -> String {
    const PREFIX: &str = "::oo::";
    let mut seen = std::collections::BTreeSet::new();
    let mut tails: Vec<&str> = interp
        .ns
        .ns_order
        .iter()
        .rev()
        .filter(|key| {
            key.as_str() != "::oo"
                && key
                    .strip_prefix(PREFIX)
                    .is_some_and(|tail| !tail.contains("::"))
                && interp.ns.namespaces.contains_key(key.as_str())
                && seen.insert(key.as_str())
        })
        .map(|key| key.strip_prefix(PREFIX).unwrap_or(key))
        .collect();
    tails.reverse();
    if let Some(map) = oo_object_map(interp) {
        for obj in map.values() {
            let name = oo_name_of(interp, obj.ns);
            if let Some(tail) = name.strip_prefix(PREFIX) {
                if !tail.contains("::") && seen.insert(name) {
                    tails.push(tail);
                }
            }
        }
    }
    let words: Vec<Value> = rtcl_vm::interp::tclhash::tcl_order(tails)
        .into_iter()
        .map(Value::from_str)
        .collect();
    Value::from_list(&words).as_str().to_string()
}

fn sync_namespace_children(interp: &mut Interp, ns: &str) {
    let has_delegate_child = oo_ns_has_delegate_child(interp, ns);
    let oo_children = ns.starts_with("::oo::").then(|| oo_children_list(interp));
    if let Some(children) = oo_children {
        interp.module_table_insert(
            TBL_NS_CHILDREN,
            ("::oo".to_string(), String::new()),
            children,
        );
    }
    let key = (ns.to_string(), "extra".to_string());
    if has_delegate_child {
        let extra = Value::from_list(&[Value::from_str(" oo ")])
            .as_str()
            .to_string();
        interp.module_table_insert(TBL_NS_CHILDREN, key, extra);
    } else {
        interp.module_table_remove(TBL_NS_CHILDREN, &key);
    }
}

fn set_virtual_entry(
    interp: &mut Interp,
    table: &str,
    first: String,
    second: String,
    target: Option<&str>,
) {
    let key = (first, second);
    match target {
        Some(target) => interp.module_table_insert(table, key, target.to_string()),
        None => interp.module_table_remove(table, &key),
    }
}

fn sync_virtual_commands(interp: &mut Interp, ns: &str) {
    let (is_object_ns, has_my) = (oo_is_object_ns(interp, ns), oo_has_virtual_my(interp, ns));
    let local = [
        ("my", has_my.then_some("oo.my")),
        ("myclass", is_object_ns.then_some("oo.myclass")),
    ];
    for (cmd, target) in local {
        set_virtual_entry(
            interp,
            TBL_VIRTUAL_LOCAL,
            ns.to_string(),
            cmd.to_string(),
            target,
        );
    }
    for (suffix, target) in [
        ("my", has_my.then_some("oo.my")),
        ("myclass", is_object_ns.then_some("oo.myclass")),
    ] {
        set_virtual_entry(
            interp,
            TBL_VIRTUAL_QUALIFIED,
            format!("{ns}::{suffix}"),
            String::new(),
            target,
        );
    }
    set_virtual_entry(
        interp,
        TBL_CMD_TYPE_FALLBACK,
        format!("{ns}::my"),
        String::new(),
        has_my.then_some("privateObject"),
    );
    set_virtual_entry(
        interp,
        TBL_CMD_TYPE_FALLBACK,
        format!("{ns}::myclass"),
        String::new(),
        (is_object_ns && !is_detached(interp, ns, true)).then_some("privateClass"),
    );
    let augment = if is_object_ns {
        Some(if has_my { "my myclass" } else { "myclass" })
    } else {
        None
    };
    set_virtual_entry(
        interp,
        TBL_CMD_NAME_AUGMENT,
        ns.to_string(),
        String::new(),
        augment,
    );
}

fn set_define_cmd_prefix(interp: &mut Interp, prefix: Option<String>) -> Option<String> {
    let previous = scalar_get(interp, "define_cmd_prefix");
    match &prefix {
        Some(prefix) => scalar_set(interp, "define_cmd_prefix", prefix),
        None => scalar_remove(interp, "define_cmd_prefix"),
    }
    let key = (String::new(), String::new());
    if prefix.is_some() {
        interp.module_table_insert(TBL_DEFINE_PREFIX_ACTIVE, key, "1".to_string());
    } else {
        interp.module_table_remove(TBL_DEFINE_PREFIX_ACTIVE, &key);
    }
    previous
}

fn sync_frame_label(interp: &mut Interp) {
    let top = active_stack(interp).last().cloned();
    let depth = top.as_ref().map(|a| a.frame_depth);
    let old = scalar_usize(interp, "frame_label_depth");
    if let Some(old) = old {
        interp.module_table_remove(TBL_ERROR_FRAME_LABEL, &(old.to_string(), String::new()));
        if old != depth.unwrap_or(usize::MAX) {
            interp.module_table_remove(TBL_FRAME_METADATA, &("top".to_string(), String::new()));
        }
    }
    scalar_usize_set(interp, "frame_label_depth", depth);
    if let (Some(depth), Some(active)) = (depth, top) {
        if let Some(tag) = method_exit_tag_for(interp, &active) {
            interp.module_table_insert(
                TBL_ERROR_FRAME_LABEL,
                (depth.to_string(), String::new()),
                tag,
            );
        }
        if old != Some(depth) {
            interp.module_table_insert(
                TBL_FRAME_METADATA,
                ("top".to_string(), String::new()),
                depth.to_string(),
            );
        }
    } else if old.is_some() {
        interp.module_table_remove(TBL_FRAME_METADATA, &("top".to_string(), String::new()));
    }
    sync_frame_metadata(interp, false);
}

fn encode_frame_meta((method, kind, owner): &(String, &'static str, String)) -> String {
    format!("{}:{}:{}:{}", method.len(), method, kind, owner)
}

fn set_frame_meta(interp: &mut Interp, depth: usize, meta: Option<(String, &'static str, String)>) {
    let key = (depth.to_string(), "meta".to_string());
    match meta {
        Some(meta) => interp.module_table_insert(TBL_FRAME_METADATA, key, encode_frame_meta(&meta)),
        None => interp.module_table_remove(TBL_FRAME_METADATA, &key),
    }
}

fn frame_active_meta(
    interp: &Interp,
    index: usize,
) -> (usize, Option<(String, &'static str, String)>) {
    let active = &active_stack(interp)[index];
    (active.frame_depth, frame_keys_for(interp, active))
}

fn sync_frame_metadata(interp: &mut Interp, force_full: bool) {
    let new_len = active_stack(interp).len();
    let mut depths = scalar_usize_list(interp, "frame_meta_depths");
    let old_len = depths.len();
    let prefix_ok = !force_full && {
        let active = active_stack(interp);
        (0..new_len.min(old_len)).all(|i| depths[i] == active[i].frame_depth)
    };
    if !prefix_ok {
        for depth in depths.drain(..) {
            set_frame_meta(interp, depth, None);
        }
        for i in 0..new_len {
            let (depth, meta) = frame_active_meta(interp, i);
            depths.push(depth);
            set_frame_meta(interp, depth, meta);
        }
    } else if new_len > old_len {
        for i in old_len..new_len {
            let (depth, meta) = frame_active_meta(interp, i);
            depths.push(depth);
            set_frame_meta(interp, depth, meta);
        }
    } else if new_len < old_len {
        let removed = depths.split_off(new_len);
        let mut seen = Vec::new();
        for depth in removed {
            if seen.contains(&depth) {
                continue;
            }
            seen.push(depth);
            let mut found = None;
            {
                let active = active_stack(interp);
                for i in (0..active.len()).rev() {
                    if active[i].frame_depth == depth {
                        found = Some(i);
                        break;
                    }
                }
            }
            let meta = found.and_then(|i| frame_active_meta(interp, i).1);
            set_frame_meta(interp, depth, meta);
        }
    }
    scalar_usize_list_set(interp, "frame_meta_depths", &depths);
    let define_active = !define_stack_is_empty(interp);
    let define_key = ("define".to_string(), String::new());
    let has_define = interp
        .module_table_value(TBL_FRAME_METADATA, "define", "")
        .is_some();
    if define_active && !has_define {
        interp.module_table_insert(TBL_FRAME_METADATA, define_key, "1".to_string());
    } else if !define_active && has_define {
        interp.module_table_remove(TBL_FRAME_METADATA, &define_key);
    }
}

fn sync_define_body_active(interp: &mut Interp) {
    let depth = define_depth_last(interp);
    let old = scalar_usize(interp, "define_active_depth");
    if old == depth {
        return;
    }
    scalar_usize_set(interp, "define_active_depth", depth);
    if let Some(old) = old {
        interp.module_table_remove(TBL_DEFINE_BODY_ACTIVE, &(old.to_string(), String::new()));
    }
    if let Some(depth) = depth {
        interp.module_table_insert(
            TBL_DEFINE_BODY_ACTIVE,
            (depth.to_string(), String::new()),
            "1".to_string(),
        );
    }
}

fn sync_active_tables(interp: &mut Interp, force_meta: bool) {
    sync_next_frame_active(interp);
    sync_frame_label(interp);
    if force_meta {
        sync_frame_metadata(interp, true);
    }
}

fn sync_next_frame_active(interp: &mut Interp) {
    let depth = active_stack(interp).last().map(|a| a.frame_depth);
    let old = scalar_usize(interp, "next_active_depth");
    if old == depth {
        return;
    }
    scalar_usize_set(interp, "next_active_depth", depth);
    if let Some(old) = old {
        interp.module_table_remove(TBL_NEXT_FRAME_ACTIVE, &(old.to_string(), String::new()));
    }
    if let Some(depth) = depth {
        interp.module_table_insert(
            TBL_NEXT_FRAME_ACTIVE,
            (depth.to_string(), String::new()),
            "1".to_string(),
        );
    }
}

fn refresh_virtual_commands(interp: &mut Interp) {
    let mut namespaces: std::collections::BTreeSet<String> = {
        let mut out = std::collections::BTreeSet::new();
        if let Some(map) = oo_object_map(&interp) {
            for obj in map.values() {
                out.insert(oo_name_of(interp, obj.ns).to_string());
            }
        }
        out
    };
    namespaces.extend(ns_owner_namespaces(interp));
    let namespaces: Vec<String> = namespaces.into_iter().collect();
    let mut local_table = std::collections::BTreeMap::new();
    let mut qualified_table = std::collections::BTreeMap::new();
    let mut type_fallback_table = std::collections::BTreeMap::new();
    let mut name_augment_table = std::collections::BTreeMap::new();
    for ns in namespaces {
        let (is_object_ns, has_my) = (oo_is_object_ns(interp, &ns), oo_has_virtual_my(interp, &ns));
        let local = [
            ("my", has_my.then_some("oo.my")),
            ("myclass", is_object_ns.then_some("oo.myclass")),
        ];
        for (cmd, target) in local {
            if let Some(target) = target {
                local_table.insert((ns.clone(), cmd.to_string()), target.to_string());
            }
        }
        if let Some(target) = has_my.then_some("oo.my") {
            qualified_table.insert((format!("{ns}::my"), String::new()), target.to_string());
        }
        if let Some(target) = is_object_ns.then_some("oo.myclass") {
            qualified_table.insert(
                (format!("{ns}::myclass"), String::new()),
                target.to_string(),
            );
        }
        if let Some(target) = has_my.then_some("privateObject") {
            type_fallback_table.insert((format!("{ns}::my"), String::new()), target.to_string());
        }
        if is_object_ns && !is_detached(interp, &ns, true) {
            type_fallback_table.insert(
                (format!("{ns}::myclass"), String::new()),
                "privateClass".to_string(),
            );
        }
        if is_object_ns {
            let augment = if has_my { "my myclass" } else { "myclass" };
            name_augment_table.insert((ns.clone(), String::new()), augment.to_string());
        }
    }
    qualified_table.insert(
        ("::oo::internal".to_string(), String::new()),
        "oo.internal".to_string(),
    );
    interp.register_module_table(TBL_VIRTUAL_LOCAL, local_table);
    interp.register_module_table(TBL_VIRTUAL_QUALIFIED, qualified_table);
    interp.register_module_table(TBL_CMD_TYPE_FALLBACK, type_fallback_table);
    interp.register_module_table(TBL_CMD_NAME_AUGMENT, name_augment_table);
    interp.register_module_table(TBL_FRAME_METADATA, std::collections::BTreeMap::new());
    interp.register_module_table(TBL_NEXT_FRAME_ACTIVE, std::collections::BTreeMap::new());
    interp.register_module_table(TBL_SUSPENDED_BUSY, std::collections::BTreeMap::new());
    interp.register_module_table(TBL_DEFINE_BODY_ACTIVE, std::collections::BTreeMap::new());
    interp.register_module_table(TBL_DEFINE_PREFIX_ACTIVE, std::collections::BTreeMap::new());
    interp.register_module_table(TBL_ERROR_FRAME_LABEL, std::collections::BTreeMap::new());
}

fn set_suspended_busy_table(interp: &mut Interp, busy: bool) {
    let key = (String::new(), String::new());
    if busy {
        interp.module_table_insert(TBL_SUSPENDED_BUSY, key, "1".to_string());
    } else {
        interp.module_table_remove(TBL_SUSPENDED_BUSY, &key);
    }
}

fn refresh_namespace_predicates(interp: &mut Interp) {
    let mut namespaces: std::collections::BTreeSet<String> = {
        let mut out = std::collections::BTreeSet::new();
        if let Some(map) = oo_object_map(&interp) {
            for obj in map.values() {
                out.insert(oo_name_of(interp, obj.ns).to_string());
            }
        }
        out
    };
    namespaces.extend(ns_owner_namespaces(interp));
    let rows: Vec<(String, bool, bool, bool)> = namespaces
        .into_iter()
        .map(|ns| {
            let is_virtual = oo_is_object_ns(interp, &ns);
            let has_child = oo_ns_has_delegate_child(interp, &ns);
            let is_parent = oo_is_delegate_parent_ns(interp, &ns);
            (ns, is_virtual, has_child, is_parent)
        })
        .collect();
    let mut virtual_table = std::collections::BTreeMap::new();
    let mut parent_table = std::collections::BTreeMap::new();
    let mut children_table = std::collections::BTreeMap::new();
    for (ns, is_virtual, has_child, is_parent) in rows {
        if is_virtual {
            virtual_table.insert(predicate_key(&ns), "1".to_string());
        }
        if has_child {
            parent_table.insert(predicate_key(&format!("{ns}:: oo ")), "1".to_string());
            children_table.insert(
                (ns.clone(), "extra".to_string()),
                Value::from_list(&[Value::from_str(" oo ")])
                    .as_str()
                    .to_string(),
            );
        }
        if is_parent {
            parent_table.insert(predicate_key(&ns), "1".to_string());
        }
    }
    let oo_children = oo_children_list(interp);
    if !oo_children.is_empty() {
        children_table.insert(("::oo".to_string(), String::new()), oo_children);
    }
    interp.register_module_table(TBL_NS_VIRTUAL, virtual_table);
    interp.register_module_table(TBL_NS_ALIAS_PARENT, parent_table);
    interp.register_module_table(TBL_NS_CHILDREN, children_table);
}

fn h_rename_prepare(interp: &mut Interp, old_name: &str) {
    materialize_virtual_my(interp, old_name);
    materialize_virtual_myclass(interp, old_name);
}
fn h_rename_claim(interp: &mut Interp, old_key: &str, new_key: &str) -> Result<bool> {
    let alt = qualify("::", old_key);
    if oo_obj_contains(interp, alt.as_str()) {
        oo_rename(interp, old_key, new_key)?;
        Ok(true)
    } else {
        Ok(false)
    }
}
fn h_rename_detach_aux(interp: &mut Interp, old_key: &str, alt_key: &str, deleting: bool) -> Value {
    let my_owner = linked_remove(interp, TBL_MY_COMMANDS, old_key)
        .or_else(|| linked_remove(interp, TBL_MY_COMMANDS, alt_key));
    let myclass_owner = linked_remove(interp, TBL_MYCLASS_COMMANDS, old_key)
        .or_else(|| linked_remove(interp, TBL_MYCLASS_COMMANDS, alt_key));
    if my_owner.is_some() || myclass_owner.is_some() {
        scalar_flag_set(interp, "has_renamed_my", true);
    }
    if deleting {
        if let Some(owner) = &my_owner {
            cleanup_linked_cmds(interp, owner);
        }
        return Value::from_list(&[Value::from_int(0)]);
    }
    if my_owner.is_none() && myclass_owner.is_none() {
        return Value::from_list(&[Value::from_int(0)]);
    }
    let mut out = vec![
        Value::from_int(1),
        Value::from_int(i64::from(my_owner.is_some())),
    ];
    if let Some(owner) = my_owner {
        out.push(Value::from_str(&owner));
    }
    out.push(Value::from_int(i64::from(myclass_owner.is_some())));
    if let Some(owner) = myclass_owner {
        out.push(Value::from_str(&owner));
    }
    Value::from_list(&out)
}
fn h_rename_attach_aux(interp: &mut Interp, canon_new: &str, aux: &Value) {
    let elems = aux.as_list().unwrap_or_default();
    if elems.first().and_then(|v| v.as_int()) != Some(1) {
        return;
    }
    let mut i = 1usize;
    if elems.get(i).and_then(|v| v.as_int()) == Some(1) {
        i += 1;
        if let Some(owner) = elems.get(i) {
            linked_insert(interp, TBL_MY_COMMANDS, canon_new, owner.as_str());
        }
        i += 1;
    } else {
        i += 1;
    }
    if elems.get(i).and_then(|v| v.as_int()) == Some(1) {
        if let Some(owner) = elems.get(i + 1) {
            linked_insert(interp, TBL_MYCLASS_COMMANDS, canon_new, owner.as_str());
        }
    }
}
fn h_command_replaced(interp: &mut Interp, qualified: &str) -> Result<()> {
    if oo_obj_contains(interp, qualified) {
        oo_rename(interp, qualified, "")?;
    }
    for (suffix, myclass) in [("::my", false), ("::myclass", true)] {
        if let Some(ns) = qualified.strip_suffix(suffix) {
            if oo_is_object_ns(interp, ns) {
                set_detached(interp, ns, myclass);
                sync_namespace_predicates(interp, ns);
            }
        }
    }
    Ok(())
}
fn h_bytecode_resolve_type(interp: &mut Interp, typed: &str, on_object: bool) -> Result<String> {
    if on_object {
        bytecode_lookup_object(interp, typed)
            .ok_or_else(|| Error::Msg(format!("{typed} does not refer to an object")))
    } else {
        bytecode_lookup_class(interp, typed)
    }
}
fn h_bytecode_member_body(
    interp: &Interp,
    key: &str,
    meth: &str,
    on_object: bool,
) -> Option<String> {
    if on_object {
        bytecode_obj_method_body(interp, key, meth)
    } else {
        bytecode_class_method_body(interp, key, meth)
    }
}
fn h_bytecode_ctor_dtor_body(interp: &Interp, key: &str, ctor: bool) -> Option<String> {
    bytecode_ctor_dtor_body(interp, key, ctor)
}
fn h_info_entry(interp: &mut Interp, args: &[Value]) -> Option<Result<Value>> {
    if args.len() >= 2 {
        match args[1].as_str() {
            "object" | "o" | "ob" | "obj" | "obje" | "objec" | "class" => {
                return Some(cmd_info_entry(interp, args));
            }
            _ => {}
        }
    }
    None
}
fn h_namespace_entry(interp: &mut Interp, args: &[Value]) -> Option<Result<Value>> {
    Some(cmd_namespace_entry(interp, args))
}
fn coro_store(interp: &Interp, state: &[ActiveMethod]) -> String {
    encode_coro_state(interp, state)
}
fn coro_take_state(interp: &mut Interp, token: &str) -> Option<Vec<ActiveMethod>> {
    decode_coro_state(interp, token)
}

const OO_INTERNAL_SERVICE_UNITS: &[(&str, &str)] = &[
    (
        "ext.info.entry",
        "::oo::internal info_entry {*}$::rtcl_module_args",
    ),
    (
        "ext.namespace.entry",
        "::oo::internal namespace_entry {*}$::rtcl_module_args",
    ),
    ("ext.coro.take", "::oo::internal coro_take"),
    (
        "ext.coro.restore",
        "::oo::internal coro_restore {*}$::rtcl_module_args",
    ),
    (
        "ext.coro.suspend",
        "::oo::internal coro_suspend {*}$::rtcl_module_args",
    ),
    (
        "ext.coro.resume",
        "::oo::internal coro_resume {*}$::rtcl_module_args",
    ),
    (
        "ext.bytecode.resolve_type",
        "::oo::internal bytecode_resolve_type {*}$::rtcl_module_args",
    ),
    (
        "ext.bytecode.member_body",
        "::oo::internal bytecode_member_body {*}$::rtcl_module_args",
    ),
    (
        "ext.bytecode.ctor_dtor_body",
        "::oo::internal bytecode_ctor_dtor_body {*}$::rtcl_module_args",
    ),
    (
        "ext.rename.prepare",
        "::oo::internal rename_prepare {*}$::rtcl_module_args",
    ),
    (
        "ext.rename.claim",
        "::oo::internal rename_claim {*}$::rtcl_module_args",
    ),
    (
        "ext.command.replaced",
        "::oo::internal command_replaced {*}$::rtcl_module_args",
    ),
    (
        "ext.rename.detach_aux",
        "::oo::internal rename_detach_aux {*}$::rtcl_module_args",
    ),
    (
        "ext.rename.attach_aux",
        "::oo::internal rename_attach_aux {*}$::rtcl_module_args",
    ),
];

fn register_internal_service_units(interp: &mut Interp) -> std::result::Result<(), String> {
    for (name, source) in OO_INTERNAL_SERVICE_UNITS {
        let mut unit = rtcl_parser::Compiler::compile_script(source).map_err(|e| e.to_string())?;
        unit.source = std::rc::Rc::from(*source);
        interp.register_module_bytecode_unit(name, std::rc::Rc::new(unit));
    }
    Ok(())
}

fn cmd_oo_internal(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let op = args.get(1).map(Value::as_str).unwrap_or("");
    match op {
        "info_entry" => {
            let out = match h_info_entry(interp, args.get(2..).unwrap_or(&[])) {
                Some(Ok(v)) => vec![Value::from_int(1), v],
                Some(Err(e)) => return Err(e),
                None => vec![Value::from_int(0)],
            };
            Ok(Value::from_list(&out))
        }
        "namespace_entry" => {
            let out = match h_namespace_entry(interp, args.get(2..).unwrap_or(&[])) {
                Some(Ok(v)) => vec![Value::from_int(1), v],
                Some(Err(e)) => return Err(e),
                None => vec![Value::from_int(0)],
            };
            Ok(Value::from_list(&out))
        }
        "coro_take" => {
            let state = active_stack_mut(interp)
                .map(std::mem::take)
                .unwrap_or_default();
            sync_active_tables(interp, false);
            let token = coro_store(interp, &state);
            Ok(Value::from_list(&[
                Value::from_int(1),
                Value::from_str(&token),
            ]))
        }
        "coro_restore" => {
            let token = args.get(2).map(Value::as_str).unwrap_or("");
            if let Some(state) = coro_take_state(interp, token) {
                if let Some(active) = active_stack_mut(interp) {
                    *active = state;
                }
                sync_active_tables(interp, true);
            }
            Ok(Value::empty())
        }
        "coro_suspend" => {
            let base = args.get(2).and_then(Value::as_int).unwrap_or(0).max(0) as usize;
            let state = oo_ctx_suspend(interp, base);
            sync_active_tables(interp, false);
            let token = coro_store(interp, &state);
            Ok(Value::from_list(&[
                Value::from_int(1),
                Value::from_str(&token),
            ]))
        }
        "coro_resume" => {
            let base = args.get(2).and_then(Value::as_int).unwrap_or(0).max(0) as usize;
            let token = args.get(3).map(Value::as_str).unwrap_or("");
            if let Some(state) = coro_take_state(interp, token) {
                oo_ctx_resume(interp, base, state);
                sync_active_tables(interp, false);
            }
            Ok(Value::empty())
        }
        "bytecode_resolve_type" => {
            let typed = args.get(2).map(Value::as_str).unwrap_or("");
            let on_object = args.get(3).is_some_and(|v| v.as_str() == "1");
            h_bytecode_resolve_type(interp, typed, on_object).map(|s| Value::from_str(&s))
        }
        "bytecode_member_body" => {
            let key = args.get(2).map(Value::as_str).unwrap_or("");
            let meth = args.get(3).map(Value::as_str).unwrap_or("");
            let on_object = args.get(4).is_some_and(|v| v.as_str() == "1");
            let out = match h_bytecode_member_body(interp, key, meth, on_object) {
                Some(body) => vec![Value::from_int(1), Value::from_str(&body)],
                None => vec![Value::from_int(0)],
            };
            Ok(Value::from_list(&out))
        }
        "bytecode_ctor_dtor_body" => {
            let key = args.get(2).map(Value::as_str).unwrap_or("");
            let ctor = args.get(3).is_some_and(|v| v.as_str() == "1");
            let out = match h_bytecode_ctor_dtor_body(interp, key, ctor) {
                Some(body) => vec![Value::from_int(1), Value::from_str(&body)],
                None => vec![Value::from_int(0)],
            };
            Ok(Value::from_list(&out))
        }
        "rename_prepare" => {
            let old = args.get(2).map(Value::as_str).unwrap_or("");
            h_rename_prepare(interp, old);
            Ok(Value::empty())
        }
        "rename_claim" => {
            let old = args.get(2).map(Value::as_str).unwrap_or("");
            let new = args.get(3).map(Value::as_str).unwrap_or("");
            h_rename_claim(interp, old, new).map(Value::from_bool)
        }
        "command_replaced" => {
            let q = args.get(2).map(Value::as_str).unwrap_or("");
            h_command_replaced(interp, q).map(|_| Value::empty())
        }
        "rename_detach_aux" => {
            let old = args.get(2).map(Value::as_str).unwrap_or("");
            let alt = args.get(3).map(Value::as_str).unwrap_or("");
            let deleting = args.get(4).is_some_and(|v| v.as_str() == "1");
            Ok(h_rename_detach_aux(interp, old, alt, deleting))
        }
        "rename_attach_aux" => {
            let canon_new = args.get(2).map(Value::as_str).unwrap_or("");
            if let Some(aux) = args.get(3) {
                h_rename_attach_aux(interp, canon_new, aux);
            }
            Ok(Value::empty())
        }
        _ => Err(Error::Msg(format!(
            "unknown OO internal operation \"{op}\""
        ))),
    }
}

/// Install TclOO state, commands, namespaces and extension hooks.
pub(crate) fn install(interp: &mut Interp) -> std::result::Result<(), String> {
    if interp.module_root_page("oo").is_some() {
        return Ok(());
    }
    let counter = interp
        .shared_data_or_init::<std::cell::Cell<usize>>("oo.ns_counter", || std::cell::Cell::new(0));
    let active_page = interp
        .pages
        .alloc_typed_page_id(rtcl_vm::interp::PageKind::Data, Vec::<ActiveMethod>::new());
    let proc_memo_page = interp.pages.alloc_typed_page_id(
        rtcl_vm::interp::PageKind::Data,
        crate::oo::model::MethodCacheData::default(),
    );
    let objects_page = interp.pages.alloc_typed_page_id(
        rtcl_vm::interp::PageKind::Object,
        crate::oo::model::OoObjectMap::default(),
    );
    let interner_page = interp.pages.alloc_typed_page_id(
        rtcl_vm::interp::PageKind::Data,
        crate::oo::model::OoInterner::new(),
    );
    let caches_page = interp
        .pages
        .alloc_typed_page_id(rtcl_vm::interp::PageKind::Data, OoCaches::default());
    let method_ids_page = interp
        .pages
        .alloc_typed_page_id(rtcl_vm::interp::PageKind::Data, std::cell::Cell::new(1u64));
    let root_page = interp.pages.alloc_typed_page_id(
        rtcl_vm::interp::PageKind::Data,
        OoPages {
            interner_page,
            objects_page,
            active_page,
            proc_memo_page,
            caches_page,
            method_ids_page,
        },
    );
    interp.set_module_root_page("oo", root_page);
    let _ = crate::oo::model::oo_intern_name(interp, "::");
    let _ = crate::oo::model::oo_intern_name(interp, "");
    for table in [
        TBL_SLOT_WORDS,
        TBL_MY_COMMANDS,
        TBL_MYCLASS_COMMANDS,
        TBL_LINKED_CMDS,
        TBL_NS_OWNER,
        TBL_MY_DETACHED,
        TBL_MYCLASS_DETACHED,
        TBL_FLAGS,
        TBL_DEFINE_STATE,
    ] {
        interp.register_module_table(table, std::collections::BTreeMap::new());
    }
    let mut dispatch_unit = rtcl_ir::ByteCode::new();
    dispatch_unit.source = std::rc::Rc::from("{*}$::rtcl_module_args");
    let dispatch_args = dispatch_unit.add_const("::rtcl_module_args");
    dispatch_unit.emit(rtcl_ir::OpCode::ExpandMark, 1);
    dispatch_unit.emit(rtcl_ir::OpCode::LoadVar(dispatch_args), 1);
    dispatch_unit.emit(rtcl_ir::OpCode::ExpandList, 1);
    dispatch_unit.emit(rtcl_ir::OpCode::DynCallExpand { argc: 1 }, 1);
    let ext_id = interp
        .alloc_ext_dispatch(ExtRegistryEntry::TransparentBytecode(std::rc::Rc::new(
            dispatch_unit,
        )))
        .map_err(|e| format!("oo: {e}"))?;
    scalar_set(interp, "obj_ext_id", &ext_id.to_string());
    for prefix in ["::oo::", "oo::", "::tcl::oo::", "tcl::oo::"] {
        interp.register_command_emitter_prefix("oo", prefix, ext_id, object_command_guard);
    }
    interp.register_internal_virtual_command("oo.internal", cmd_oo_internal);
    interp.module_table_insert(
        TBL_VIRTUAL_QUALIFIED,
        ("::oo::internal".to_string(), String::new()),
        "oo.internal".to_string(),
    );
    register_internal_service_units(interp)?;

    let family_targets_source = r#"
        set fam [lindex $::rtcl_module_args 0]
        set sub [lindex $::rtcl_module_args 1]
        if {$fam eq "info" && $sub eq "object"} {
            list 1 ::oo::InfoObject
        } elseif {$fam eq "info" && $sub eq "class"} {
            list 1 ::oo::InfoClass
        } else {
            list 0
        }
    "#;
    let mut family_targets =
        rtcl_parser::Compiler::compile_script(family_targets_source).map_err(|e| e.to_string())?;
    family_targets.source = std::rc::Rc::from(family_targets_source);
    interp.register_module_bytecode_unit(
        "ext.ensemble.target_override",
        std::rc::Rc::new(family_targets),
    );
    let info_subcommands_source = "list object class";
    let mut info_subcommands = rtcl_parser::Compiler::compile_script(info_subcommands_source)
        .map_err(|e| e.to_string())?;
    info_subcommands.source = std::rc::Rc::from(info_subcommands_source);
    interp
        .register_module_bytecode_unit("ext.info.subcommands", std::rc::Rc::new(info_subcommands));
    interp.register_virtual_command("oo.my", cmd_oo_my_fn());
    interp.register_virtual_command("oo.myclass", cmd_oo_myclass_fn());
    init(interp);
    for name in ["TclOO", "tcl::oo"] {
        interp
            .pkg
            .packages
            .insert(name.to_string(), "1.3.1".to_string());
        interp
            .pkg
            .packages_ifneeded
            .entry(name.to_string())
            .or_default()
            .push((
                "1.3.1".to_string(),
                "# Already present, OK?".to_string(),
                None,
            ));
    }
    // `package require oo` is a non-enumerated alias trigger for the module
    // (oracle `package names` stays TclOO/tcl::oo only).
    interp
        .pkg
        .package_aliases
        .insert("oo".to_string(), "TclOO".to_string());
    let oo_info_source = "list TclOO 1.3.1";
    let mut oo_info =
        rtcl_parser::Compiler::compile_script(oo_info_source).map_err(|e| e.to_string())?;
    oo_info.source = std::rc::Rc::from(oo_info_source);
    interp.register_module_bytecode_unit("oo.info", std::rc::Rc::new(oo_info));
    interp.register_module_bytecode_service(
        rtcl_vm::interp::runtime_modules::ServiceDescriptor {
            name: "oo.info".to_string(),
            abi_version: 1,
            capabilities: vec!["module".to_string(), "version".to_string()],
        },
        "oo.info",
    );
    refresh_namespace_predicates(interp);
    refresh_virtual_commands(interp);
    Ok(())
}

fn is_oo_cmd_key(key: &str) -> bool {
    let trimmed = key.trim_start_matches("::");
    trimmed == "oo"
        || trimmed.starts_with("oo::")
        || trimmed == "tcl::oo"
        || trimmed.starts_with("tcl::oo::")
}

fn is_oo_namespace(ns: &str) -> bool {
    ns == "::oo" || ns.starts_with("::oo::") || ns == "::tcl::oo" || ns.starts_with("::tcl::oo::")
}

/// Unload TclOO completely: commands, namespaces, variables, packages,
/// module bytecode units/services and module-owned state.
#[cfg(feature = "unload")]
pub(crate) fn uninstall(interp: &mut Interp) {
    use std::collections::BTreeSet;

    // 1. Remove method-link aliases owned by active/current objects.
    for owner in linked_cmds_owners(interp) {
        cleanup_linked_cmds(interp, &owner);
    }

    // 2. Collect every command entry owned by the OO module:
    //    - all Object-facet commands (TclOO objects/classes/boot classes),
    //    - builtins under ::oo:: / ::tcl::oo:: (define/info word tables),
    //    - materialized virtual `my`/`myclass` commands,
    //    - aliases whose key or origin points into the OO command tree.
    let mut keys: BTreeSet<String> = BTreeSet::new();
    let mut alias_keys: BTreeSet<String> = BTreeSet::new();
    for k in interp.cmd.object_keys() {
        keys.insert(k.clone());
    }
    for k in interp.cmd.builtin_keys() {
        if is_oo_cmd_key(k) {
            keys.insert(k.clone());
        }
    }
    for k in interp.cmd.proc_keys() {
        if is_oo_cmd_key(k) {
            keys.insert(k.clone());
        }
    }
    for k in interp.cmd.ensemble_keys() {
        if is_oo_cmd_key(k) {
            keys.insert(k.clone());
        }
    }
    let aliases: Vec<(String, String)> = interp
        .cmd
        .alias_iter()
        .map(|(a, o)| (a.clone(), o.clone()))
        .collect();
    for (a, o) in aliases {
        if is_oo_cmd_key(&a) || is_oo_cmd_key(&o) {
            keys.insert(a.clone());
            alias_keys.insert(a);
        }
    }
    for table in [TBL_MY_COMMANDS, TBL_MYCLASS_COMMANDS] {
        for ((k, _), _) in interp.module_table_entries(table) {
            keys.insert(k);
        }
    }
    for k in interp.cmd.hidden_keys() {
        keys.insert(k.clone());
    }
    let dead_aliases: Vec<String> = interp
        .aliases
        .iter()
        .filter(|(k, info)| is_oo_cmd_key(k) || is_oo_cmd_key(&info.target))
        .map(|(k, _)| k.clone())
        .collect();
    for k in &dead_aliases {
        alias_keys.insert(k.clone());
        keys.insert(k.clone());
    }
    for k in &keys {
        let _ = interp.cmd_mutate(k, "");
        interp.cmd.remove_hidden(k);
        interp.cmd_category_remove(k);
        interp.cmd_meta_remove(k);
        if alias_keys.contains(k) {
            interp.aliases.remove(k);
        }
    }
    if !alias_keys.is_empty() {
        interp
            .sub
            .alias_tokens
            .retain(|_, target| !alias_keys.contains(target) && !keys.contains(target));
    }

    // 3. Drop all ::oo::* namespaces and any metadata/path entries that
    //    point at them.  TclOO creates all object namespaces beneath ::oo.
    let ns_keys: Vec<String> = interp
        .ns
        .namespaces
        .keys()
        .filter(|k| is_oo_namespace(k))
        .cloned()
        .collect();
    for ns in &ns_keys {
        interp.bump_ns_epoch(ns);
        interp.ns.namespaces.remove(ns);
        interp.ns.ns_dying.remove(ns);
        interp.ns.ns_deferred_delete.retain(|n| n != ns);
        interp.ns.ns_deferred_inside.remove(ns);
        interp.ns.ns_unknown.remove(ns);
        interp.ns.ns_command_path.remove(ns);
        interp.ns.ns_epochs.remove(ns);
        interp.cmd.order.remove(ns);
    }
    interp.ns.ns_order.retain(|n| !is_oo_namespace(n));
    interp.ns.ns_unknown.retain(|k, _| !is_oo_namespace(k));
    interp.ns.ns_command_path.retain(|k, _| !is_oo_namespace(k));
    for path in interp.ns.ns_command_path.values_mut() {
        path.retain(|n| !is_oo_namespace(n));
    }
    interp.ns.ns_eval_keep.retain(|k| {
        let ns = k.split("::").next().unwrap_or("");
        !(ns == "oo" || ns.starts_with("oo::"))
    });

    // 4. Remove global variables in ::oo::* (oo::version/patchlevel and
    //    all object-namespace variables).
    interp.global_purge_prefix("oo::");
    interp.global_purge_prefix("::oo::");

    // 5. Package entries, module service, and module state.
    interp.unregister_service("oo.info");
    for name in ["TclOO", "tcl::oo"] {
        if interp.pkg.packages.get(name).map(String::as_str) == Some("1.3.1") {
            interp.pkg.packages.remove(name);
        }
        interp.pkg.packages_ifneeded.remove(name);
    }
    interp.pkg.package_aliases.remove("oo");
    let pages = crate::oo::model::oo_pages(interp);
    let interner_string_pages: Vec<rtcl_vm::interp::page_table::PageId> = interp
        .pages
        .typed_by_id::<crate::oo::model::OoInterner>(pages.interner_page)
        .map(|interner| interner.string_pages.clone())
        .unwrap_or_default();
    let (active_page, proc_memo_page, objects_page, interner_page, caches_page, method_ids_page) = (
        pages.active_page,
        pages.proc_memo_page,
        pages.objects_page,
        pages.interner_page,
        pages.caches_page,
        pages.method_ids_page,
    );
    if let Some(active) = interp
        .pages
        .typed_mut_by_id::<Vec<ActiveMethod>>(active_page)
    {
        active.clear();
    }
    interp.pages.retire_page(active_page.page_no());
    interp.pages.release_retired(active_page.page_no());
    interp.pages.recycle_released(active_page.page_no());
    if let Some(cache) = interp
        .pages
        .typed_mut_by_id::<crate::oo::model::MethodCacheData>(proc_memo_page)
    {
        cache.clear();
    }
    interp.pages.retire_page(proc_memo_page.page_no());
    interp.pages.release_retired(proc_memo_page.page_no());
    interp.pages.recycle_released(proc_memo_page.page_no());
    if let Some(objects) = interp
        .pages
        .typed_mut_by_id::<crate::oo::model::OoObjectMap>(objects_page)
    {
        objects.clear();
    }
    interp.pages.retire_page(objects_page.page_no());
    interp.pages.release_retired(objects_page.page_no());
    interp.pages.recycle_released(objects_page.page_no());
    interp.pages.retire_page(interner_page.page_no());
    interp.pages.release_retired(interner_page.page_no());
    interp.pages.recycle_released(interner_page.page_no());
    if let Some(caches) = interp.pages.typed_mut_by_id::<OoCaches>(caches_page) {
        caches.clear_all();
    }
    interp.pages.retire_page(caches_page.page_no());
    interp.pages.release_retired(caches_page.page_no());
    interp.pages.recycle_released(caches_page.page_no());
    if let Some(next) = interp
        .pages
        .typed_mut_by_id::<std::cell::Cell<u64>>(method_ids_page)
    {
        next.set(1);
    }
    interp.pages.retire_page(method_ids_page.page_no());
    interp.pages.release_retired(method_ids_page.page_no());
    interp.pages.recycle_released(method_ids_page.page_no());
    for page in interner_string_pages {
        let page_no = page.page_no();
        interp.pages.retire_page(page_no);
        interp.pages.release_retired(page_no);
        interp.pages.recycle_released(page_no);
    }
    if let Some(root_page) = interp.module_root_page("oo") {
        interp.pages.retire_page(root_page.page_no());
        interp.pages.release_retired(root_page.page_no());
        interp.pages.recycle_released(root_page.page_no());
    }
    interp.remove_module_root_page("oo");

    interp.invalidate(InvalidationReason::TableMutated);
    interp.invalidate(InvalidationReason::Sweep);
    interp.clear_compile_caches();
}
