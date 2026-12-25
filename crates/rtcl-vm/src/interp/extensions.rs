//! 通用运行时扩展点表（核心不认识任何具体扩展子系统）。
//!
//! 模块可在装载时通过 `Interp::install_extension_hooks` 安装处理器，在
//! 卸载时取回/清空。未装载时全部槽位为 `None`，核心调用点退化为原有的
//! 无扩展行为（只付一次 Option 判空）。

use crate::command::CommandFunc;
use crate::error::Result;
use crate::interp::Interp;
use crate::value::Value;

const SVC_NAMESPACE_VIRTUAL: &str = "ext.namespace.virtual";
const SVC_NAMESPACE_ALIAS_PARENT: &str = "ext.namespace.alias_parent";

/// Evaluate a read-only module query ByteCode unit in a fresh interpreter.
/// `&self` query paths cannot borrow the main interpreter mutably, so a
/// module can encode a computation as a ByteCode unit; core runs it in an
/// isolated child interpreter with the module register file and returns data.
fn eval_isolated_query(interp: &Interp, unit: &str, args: &[Value]) -> Option<Result<Value>> {
    let code = interp.module_bytecode_unit(unit)?;
    let mut child = Interp::new();
    child.register_module_bytecode_unit(unit, code);
    child.eval_module_bytecode_unit_with_args(unit, args, "::")
}

fn tagged_query_string(v: Value) -> Option<String> {
    let elems = v.as_list()?;
    if elems.first()?.as_int() != Some(1) {
        return None;
    }
    elems.get(1).map(|x| x.as_str().to_string())
}

/// Read-only module table query asking whether `ns` has the named
/// classification; falls back to an isolated ByteCode query unit.
fn namespace_predicate(interp: &Interp, svc: &str, ns: &str) -> bool {
    if let Some(present) = interp.module_table_value(svc, ns, "") {
        return present == "1";
    }
    let args = [Value::from_str(ns)];
    eval_isolated_query(interp, svc, &args)
        .is_some_and(|result| result.is_ok_and(|v| v.as_str() == "1"))
}

pub fn namespace_virtual(interp: &Interp, ns: &str) -> bool {
    namespace_predicate(interp, SVC_NAMESPACE_VIRTUAL, ns)
}
pub fn namespace_alias_parent(interp: &Interp, ns: &str) -> bool {
    namespace_predicate(interp, SVC_NAMESPACE_ALIAS_PARENT, ns)
}
const SVC_HELPER_COMMAND_NAME: &str = "ext.namespace.helper_command_name";

const SVC_NAMESPACE_CHILDREN: &str = "ext.namespace.children";
const SVC_INFO_ENTRY: &str = "ext.info.entry";
const SVC_NAMESPACE_ENTRY: &str = "ext.namespace.entry";

pub fn namespace_children_override(
    interp: &mut Interp,
    ns: &str,
    normal: &[String],
) -> Option<Vec<String>> {
    if let Some(children) = interp.module_table_value(SVC_NAMESPACE_CHILDREN, ns, "") {
        let out = Value::from_str(&children).as_list().unwrap_or_default();
        return Some(out.iter().map(|x| x.as_str().to_string()).collect());
    }
    if let Some(extra) = interp.module_table_value(SVC_NAMESPACE_CHILDREN, ns, "extra") {
        let mut v = normal.to_vec();
        if let Some(list) = Value::from_str(&extra).as_list() {
            for x in list {
                v.push(x.as_str().to_string());
            }
        }
        return Some(
            crate::interp::tclhash::tcl_order(v.iter().map(|s| s.as_str()))
                .into_iter()
                .map(String::from)
                .collect(),
        );
    }
    let list_val = Value::from_list(
        &normal
            .iter()
            .map(|s| Value::from_str(s))
            .collect::<Vec<_>>(),
    );
    let args = [Value::from_str(ns), list_val];
    let v = eval_isolated_query(interp, SVC_NAMESPACE_CHILDREN, &args)?.ok()?;
    let elems = v.as_list()?;
    if elems.first().and_then(|x| x.as_int()) != Some(1) {
        return None;
    }
    let out = elems.get(1)?.as_list().unwrap_or_default();
    Some(out.iter().map(|x| x.as_str().to_string()).collect())
}

fn service_entry_hook(interp: &mut Interp, service: &str, args: &[Value]) -> Option<Result<Value>> {
    match interp.eval_module_bytecode_unit_with_args(service, args, "::")? {
        Ok(v) => {
            let elems = v.as_list().unwrap_or_default();
            if elems.first().and_then(|x| x.as_int()) == Some(1) {
                Some(Ok(elems.get(1).cloned().unwrap_or_else(Value::empty)))
            } else {
                None
            }
        }
        Err(e) => Some(Err(e)),
    }
}

const SVC_VIRTUAL_LOCAL: &str = "ext.virtual.local";
const SVC_VIRTUAL_QUALIFIED: &str = "ext.virtual.qualified";
const SVC_VIRTUAL_FALLBACK: &str = "ext.virtual.fallback";

/// Resolve a peeled module's virtual command answer: the query service returns
/// `[1, builtinName]` (or `[0]` / no service), and the core looks the builtin
/// command up in its own table.  The bool marks an internal bridge command
/// (errors stay attributed to the calling command).
fn lookup_virtual_target(interp: &Interp, name: &str) -> Option<(CommandFunc, bool)> {
    if let Some(f) = interp.virtual_command(name) {
        return Some((f, interp.virtual_command_is_internal(name)));
    }
    interp.cmd.builtin_get(name).map(|f| (f, false))
}

fn query_virtual_command(
    interp: &Interp,
    svc: &str,
    args: &[Value],
) -> Option<(CommandFunc, bool)> {
    let first = args.first().map(Value::as_str).unwrap_or("");
    let second = args.get(1).map(Value::as_str).unwrap_or("");
    if let Some(name) = interp.module_table_value(svc, first, second) {
        return lookup_virtual_target(interp, &name);
    }
    let v = eval_isolated_query(interp, svc, args)?.ok()?;
    let name = match v.as_list() {
        Some(elems) if elems.first().and_then(|x| x.as_int()) == Some(1) => {
            elems.get(1)?.as_str().to_string()
        }
        Some(elems) if elems.first().and_then(|x| x.as_int()) == Some(0) => return None,
        _ => v.as_str().to_string(),
    };
    if name.is_empty() {
        return None;
    }
    lookup_virtual_target(interp, &name)
}

pub fn local_virtual_command(
    interp: &Interp,
    cur_ns: &str,
    cmd_name: &str,
) -> Option<(CommandFunc, bool)> {
    let args = [Value::from_str(cur_ns), Value::from_str(cmd_name)];
    query_virtual_command(interp, SVC_VIRTUAL_LOCAL, &args)
}
pub fn qualified_virtual_command(interp: &Interp, cmd_name: &str) -> Option<(CommandFunc, bool)> {
    let norms: Vec<String> = if cmd_name.starts_with("::") {
        vec![cmd_name.to_string()]
    } else {
        let q = super::commands::namespace::qualify(interp.current_ns_name_str(), cmd_name);
        vec![q, format!("::{cmd_name}")]
    };
    for norm in &norms {
        if let Some(name) = interp.module_table_value(SVC_VIRTUAL_QUALIFIED, norm, "") {
            return lookup_virtual_target(interp, &name);
        }
    }
    let args = [Value::from_str(cmd_name)];
    query_virtual_command(interp, SVC_VIRTUAL_QUALIFIED, &args)
}
pub fn fallback_command(interp: &Interp, cur_ns: &str, cmd_name: &str) -> Option<CommandFunc> {
    if let Some(target) = interp.module_table_value(SVC_VIRTUAL_FALLBACK, cmd_name, "") {
        return lookup_virtual_target(interp, &target).map(|(f, _)| f);
    }
    let args = [Value::from_str(cur_ns), Value::from_str(cmd_name)];
    query_virtual_command(interp, SVC_VIRTUAL_FALLBACK, &args).map(|(f, _)| f)
}
pub fn helper_command_name(interp: &mut Interp, cur_ns: &str, name: &str) -> Option<String> {
    if let Some(helper) = interp.module_table_value(SVC_HELPER_COMMAND_NAME, cur_ns, name) {
        return Some(helper);
    }
    let args = [Value::from_str(cur_ns), Value::from_str(name)];
    let v = eval_isolated_query(interp, SVC_HELPER_COMMAND_NAME, &args)?.ok()?;
    tagged_query_string(v)
}
const SVC_COMMAND_TYPE_FALLBACK: &str = "ext.command.type_fallback";
const SVC_COMMAND_NAME_AUGMENT: &str = "ext.command.name_augment";
const SVC_FAMILY_TARGET_OVERRIDE: &str = "ext.ensemble.target_override";
const SVC_INFO_SUBCOMMANDS: &str = "ext.info.subcommands";

fn tagged_string_result(v: Value) -> Option<String> {
    let elems = v.as_list()?;
    if elems.first().and_then(|x| x.as_int()) == Some(1) {
        elems.get(1).map(|x| x.as_str().to_string())
    } else {
        None
    }
}

pub fn command_type_fallback(interp: &mut Interp, name: &str) -> Option<String> {
    if let Some(kind) = interp.module_table_value(SVC_COMMAND_TYPE_FALLBACK, name, "") {
        return Some(kind);
    }
    let args = [Value::from_str(name)];
    let v = eval_isolated_query(interp, SVC_COMMAND_TYPE_FALLBACK, &args)?.ok()?;
    tagged_query_string(v)
}
pub fn command_name_augment(interp: &mut Interp, ns: &str) -> Vec<String> {
    if let Some(names) = interp.module_table_value(SVC_COMMAND_NAME_AUGMENT, ns, "") {
        return names.split_whitespace().map(str::to_string).collect();
    }
    let args = [Value::from_str(ns)];
    let Some(Ok(v)) = eval_isolated_query(interp, SVC_COMMAND_NAME_AUGMENT, &args) else {
        return Vec::new();
    };
    v.as_list()
        .unwrap_or_default()
        .iter()
        .map(|x| x.as_str().to_string())
        .collect()
}
pub fn family_target_override(fam: &str, sub: &str) -> Option<String> {
    // family rewrite has no &Interp at the pure formatting helper; see
    // `family_target_override_interp` for the dispatch-site form.
    let _ = (fam, sub);
    None
}
pub fn family_target_override_interp(interp: &mut Interp, fam: &str, sub: &str) -> Option<String> {
    let result = interp.eval_module_bytecode_unit_with_args(
        SVC_FAMILY_TARGET_OVERRIDE,
        &[Value::from_str(fam), Value::from_str(sub)],
        "::",
    )?;
    tagged_string_result(result.ok()?)
}

const SVC_RENAME_PREPARE: &str = "ext.rename.prepare";
const SVC_RENAME_CLAIM: &str = "ext.rename.claim";
const SVC_COMMAND_REPLACED: &str = "ext.command.replaced";

pub fn rename_prepare(interp: &mut Interp, old_name: &str) {
    let args = [Value::from_str(old_name)];
    let _ = interp.eval_module_bytecode_unit_with_args(SVC_RENAME_PREPARE, &args, "::");
}
pub fn rename_claim(interp: &mut Interp, old_key: &str, new_key: &str) -> Result<bool> {
    let args = [Value::from_str(old_key), Value::from_str(new_key)];
    let Some(result) = interp.eval_module_bytecode_unit_with_args(SVC_RENAME_CLAIM, &args, "::")
    else {
        return Ok(false);
    };
    let v = result?;
    Ok(v.as_str() == "1")
}
const SVC_RENAME_DETACH_AUX: &str = "ext.rename.detach_aux";
const SVC_RENAME_ATTACH_AUX: &str = "ext.rename.attach_aux";

pub fn rename_detach_aux(
    interp: &mut Interp,
    old_key: &str,
    alt_key: &str,
    deleting: bool,
) -> Option<Value> {
    let args = [
        Value::from_str(old_key),
        Value::from_str(alt_key),
        Value::from_bool(deleting),
    ];
    interp
        .eval_module_bytecode_unit_with_args(SVC_RENAME_DETACH_AUX, &args, "::")
        .and_then(|result| result.ok())
}
pub fn rename_attach_aux(interp: &mut Interp, canon_new: &str, aux: Option<Value>) {
    let Some(aux) = aux else { return };
    let args = [Value::from_str(canon_new), aux];
    let _ = interp.eval_module_bytecode_unit_with_args(SVC_RENAME_ATTACH_AUX, &args, "::");
}
pub fn command_replaced(interp: &mut Interp, qualified: &str) -> Result<()> {
    let args = [Value::from_str(qualified)];
    match interp.eval_module_bytecode_unit_with_args(SVC_COMMAND_REPLACED, &args, "::") {
        Some(result) => result.map(|_| ()),
        None => Ok(()),
    }
}

const TBL_FRAME_METADATA: &str = "ext.frame.metadata";
const SVC_ERROR_FRAME_LABEL: &str = "ext.error.frame_label";
const SVC_DEFINE_BODY_ACTIVE: &str = "ext.define.body_active";
const SVC_SUSPENDED_BUSY: &str = "ext.coro.suspended_busy";

fn decode_frame_metadata(raw: &str) -> Option<(String, &'static str, String)> {
    let (len_part, rest) = raw.split_once(':')?;
    let method_len: usize = len_part.parse().ok()?;
    let method = rest.get(..method_len)?;
    let rest = rest.get(method_len..)?.strip_prefix(':')?;
    let (kind, owner) = rest.split_once(':')?;
    let kind = match kind {
        "class" => "class",
        "object" => "object",
        _ => return None,
    };
    Some((method.to_string(), kind, owner.to_string()))
}

pub fn frame_metadata(
    interp: &Interp,
    frame_idx: Option<usize>,
) -> Option<(String, &'static str, String)> {
    match frame_idx {
        None => {
            let depth: usize = interp
                .module_table_value(TBL_FRAME_METADATA, "top", "")?
                .parse()
                .ok()?;
            if depth + 1 != interp.frames.len() {
                return None;
            }
            if interp
                .module_table_value(TBL_FRAME_METADATA, "define", "")
                .is_some()
            {
                return None;
            }
            let raw = interp.module_table_value(TBL_FRAME_METADATA, &depth.to_string(), "meta")?;
            decode_frame_metadata(&raw)
        }
        Some(idx) => {
            let raw = interp.module_table_value(TBL_FRAME_METADATA, &idx.to_string(), "meta")?;
            decode_frame_metadata(&raw)
        }
    }
}
pub fn error_frame_label(interp: &mut Interp) -> Option<String> {
    let depth = interp.frames.len().checked_sub(1)?;
    interp.module_table_value(SVC_ERROR_FRAME_LABEL, &depth.to_string(), "")
}
pub fn define_body_active(interp: &mut Interp, frame_len: usize) -> bool {
    interp
        .module_table_value(SVC_DEFINE_BODY_ACTIVE, &frame_len.to_string(), "")
        .is_some_and(|active| active == "1")
}
const SVC_DEFINE_PREFIX_ACTIVE: &str = "ext.define.prefix_active";
const SVC_NEXT_FRAME_ACTIVE: &str = "ext.frame.next_active";

fn table_flag(interp: &Interp, table: &str, first: &str) -> bool {
    interp
        .module_table_value(table, first, "")
        .is_some_and(|value| value == "1")
}
pub fn define_prefix_active(interp: &mut Interp) -> bool {
    table_flag(interp, SVC_DEFINE_PREFIX_ACTIVE, "")
}
pub fn suspended_busy(interp: &mut Interp) -> bool {
    table_flag(interp, SVC_SUSPENDED_BUSY, "")
}
pub fn next_frame_active(interp: &mut Interp, frame_depth: usize) -> bool {
    table_flag(interp, SVC_NEXT_FRAME_ACTIVE, &frame_depth.to_string())
}
const SVC_BYTECODE_RESOLVE_TYPE: &str = "ext.bytecode.resolve_type";
const SVC_BYTECODE_MEMBER_BODY: &str = "ext.bytecode.member_body";
const SVC_BYTECODE_CTOR_DTOR_BODY: &str = "ext.bytecode.ctor_dtor_body";

pub fn bytecode_resolve_type(interp: &mut Interp, typed: &str, on_object: bool) -> Result<String> {
    if interp
        .module_bytecode_unit(SVC_BYTECODE_RESOLVE_TYPE)
        .is_none()
    {
        // 类/对象字节码检视需要类系统模块（TclOO）提供服务；按 class 触发
        // 器的通用 autoload 先装载，错误词面才与 oracle 一致（含 nosuchclass）。
        let _ = interp.try_autoload_info_subcommand("class");
    }
    if let Some(result) = interp.eval_module_bytecode_unit_with_args(
        SVC_BYTECODE_RESOLVE_TYPE,
        &[Value::from_str(typed), Value::from_bool(on_object)],
        "::",
    ) {
        let v = result?;
        return Ok(v.as_str().to_string());
    }
    Err(if on_object {
        crate::error::Error::Msg(format!("{typed} does not refer to an object"))
    } else {
        crate::error::Error::runtime(
            format!("{typed} does not refer to a class"),
            crate::error::ErrorCode::NotFound,
        )
    })
}
pub fn bytecode_member_body(
    interp: &mut Interp,
    key: &str,
    method: &str,
    on_object: bool,
) -> Option<String> {
    let args = [
        Value::from_str(key),
        Value::from_str(method),
        Value::from_bool(on_object),
    ];
    let result =
        interp.eval_module_bytecode_unit_with_args(SVC_BYTECODE_MEMBER_BODY, &args, "::")?;
    let v = result.ok()?;
    let elems = v.as_list()?;
    (elems.first().is_some_and(|f| f.as_str() == "1"))
        .then(|| elems.get(1).map(|b| b.as_str().to_string()))
        .flatten()
}
pub fn bytecode_ctor_dtor_body(interp: &mut Interp, key: &str, ctor: bool) -> Option<String> {
    let args = [Value::from_str(key), Value::from_bool(ctor)];
    let result =
        interp.eval_module_bytecode_unit_with_args(SVC_BYTECODE_CTOR_DTOR_BODY, &args, "::")?;
    let v = result.ok()?;
    let elems = v.as_list()?;
    (elems.first().is_some_and(|f| f.as_str() == "1"))
        .then(|| elems.get(1).map(|b| b.as_str().to_string()))
        .flatten()
}

/// 把 `raw` 相对/绝对限定名归一化为绝对名；不含 `::` 的裸名返回 None。
fn qualified_abs_name(interp: &Interp, raw: &str) -> Option<String> {
    if !raw.contains("::") {
        return None;
    }
    if raw.starts_with("::") {
        return Some(raw.to_string());
    }
    let cur = interp.current_ns_name();
    if cur == "::" {
        Some(format!("::{raw}"))
    } else {
        Some(format!("{cur}::{raw}"))
    }
}

/// 惰性命名空间扩展（如 OO）可见性钩子：参数落入某未装载模块声明的
/// NamespacePrefix 时先装载该模块，随后重查扩展服务/正常 dispatch。
pub fn autoload_for_qualified_arg(interp: &mut Interp, raw: &str) -> Result<bool> {
    let Some(abs) = qualified_abs_name(interp, raw) else {
        return Ok(false);
    };
    let Some(module) = interp.runtime_modules.namespace_autoload_target(&abs) else {
        return Ok(false);
    };
    interp
        .load_runtime_module(&module)
        .map_err(|e| crate::error::Error::runtime(e, crate::error::ErrorCode::Generic))?;
    Ok(true)
}

/// 声明 InfoSubcommand 触发器的惰性模块在 info 子命令错误清单/解析前装载。
pub fn autoload_info_subcommands(interp: &mut Interp) -> Result<()> {
    while let Some(module) = interp.runtime_modules.info_subcommand_autoload_target() {
        interp
            .load_runtime_module(&module)
            .map_err(|e| crate::error::Error::runtime(e, crate::error::ErrorCode::Generic))?;
    }
    Ok(())
}

/// package 查询面惰性模块装载（PackageQuery 触发器）。
pub fn autoload_package_query(interp: &mut Interp) -> Result<()> {
    while let Some(module) = interp.runtime_modules.package_query_autoload_target() {
        interp
            .load_runtime_module(&module)
            .map_err(|e| crate::error::Error::runtime(e, crate::error::ErrorCode::Generic))?;
    }
    Ok(())
}

pub fn cmd_info_entry(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if let Some(r) = service_entry_hook(interp, SVC_INFO_ENTRY, args) {
        return r;
    }
    let mut loaded = false;
    if args.len() >= 2 {
        match interp.try_autoload_info_subcommand(args[1].as_str()) {
            Ok(true) => loaded = true,
            Ok(false) => {}
            Err(e) => {
                return Err(crate::error::Error::runtime(
                    e,
                    crate::error::ErrorCode::Generic,
                ))
            }
        }
    }
    for arg in args.get(2..).unwrap_or(&[]) {
        if autoload_for_qualified_arg(interp, arg.as_str())? {
            loaded = true;
        }
    }
    if loaded {
        if let Some(r) = service_entry_hook(interp, SVC_INFO_ENTRY, args) {
            return r;
        }
    }
    crate::interp::commands::misc::cmd_info(interp, args)
}
pub fn info_subcommands(interp: &mut Interp) -> Option<Vec<String>> {
    let result = interp.eval_module_bytecode_unit(SVC_INFO_SUBCOMMANDS)?;
    let v = result.ok()?;
    let elems = v.as_list()?;
    Some(elems.iter().map(|x| x.as_str().to_string()).collect())
}

pub fn cmd_namespace_entry(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if let Some(r) = service_entry_hook(interp, SVC_NAMESPACE_ENTRY, args) {
        return r;
    }
    // `namespace exists` 对已实体化的顶层命名空间（如 CLI 预建的 ::oo）
    // 直接由核心回答，不为单纯存在性查询物化整个扩展。
    if args.len() >= 3 && args[1].as_str() == "exists" && interp.ns_exists(args[2].as_str()) {
        return crate::interp::commands::namespace::cmd_namespace(interp, args);
    }
    let mut loaded = false;
    for arg in args.get(2..).unwrap_or(&[]) {
        if autoload_for_qualified_arg(interp, arg.as_str())? {
            loaded = true;
        }
    }
    if loaded {
        if let Some(r) = service_entry_hook(interp, SVC_NAMESPACE_ENTRY, args) {
            return r;
        }
    }
    crate::interp::commands::namespace::cmd_namespace(interp, args)
}

const SVC_CORO_TAKE: &str = "ext.coro.take";
const SVC_CORO_RESTORE: &str = "ext.coro.restore";
const SVC_CORO_SUSPEND: &str = "ext.coro.suspend";
const SVC_CORO_RESUME: &str = "ext.coro.resume";

fn coro_token_reply(v: Value) -> Option<String> {
    let elems = v.as_list()?;
    if elems.first()?.as_int() != Some(1) {
        return None;
    }
    elems.get(1).map(|x| x.as_str().to_string())
}

pub fn coro_take(interp: &mut Interp) -> Option<String> {
    let v = interp
        .eval_module_bytecode_unit_with_args(SVC_CORO_TAKE, &[], "::")?
        .ok()?;
    coro_token_reply(v)
}
pub fn coro_restore(interp: &mut Interp, state: Option<String>) {
    let Some(tok) = state else { return };
    let args = [Value::from_str(&tok)];
    let _ = interp.eval_module_bytecode_unit_with_args(SVC_CORO_RESTORE, &args, "::");
}
pub fn coro_suspend(interp: &mut Interp, frames_base: usize) -> Option<String> {
    let args = [Value::from_int(frames_base as i64)];
    let v = interp
        .eval_module_bytecode_unit_with_args(SVC_CORO_SUSPEND, &args, "::")?
        .ok()?;
    coro_token_reply(v)
}
pub fn coro_resume(interp: &mut Interp, frames_base: usize, state: Option<String>) {
    let Some(tok) = state else { return };
    let args = [Value::from_int(frames_base as i64), Value::from_str(&tok)];
    let _ = interp.eval_module_bytecode_unit_with_args(SVC_CORO_RESUME, &args, "::");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    fn dummy_virtual(_interp: &mut Interp, _args: &[Value]) -> Result<Value> {
        Ok(Value::from_str("dummy"))
    }

    fn wrong_args_internal(_interp: &mut Interp, _args: &[Value]) -> Result<Value> {
        Err(crate::error::Error::wrong_args_with_usage(
            "info object creationid",
            4,
            3,
            "objName",
        ))
    }

    #[test]
    fn isolated_query_bytecode_unit_computes_result() {
        let mut interp = Interp::new();
        let source = "string equal [lindex $::rtcl_module_args 0] ::virt";
        let mut unit = rtcl_parser::Compiler::compile_script(source).unwrap();
        unit.source = Rc::from(source);
        interp.register_module_bytecode_unit("ext.namespace.virtual", Rc::new(unit));
        assert!(namespace_virtual(&interp, "::virt"));
        assert!(!namespace_virtual(&interp, "::other"));
        assert!(interp.get_var("::rtcl_module_args").is_err());
    }

    #[test]
    fn internal_virtual_command_keeps_caller_error_attribution() {
        let mut interp = Interp::new();
        interp.register_internal_virtual_command("test.internal", wrong_args_internal);
        interp.module_table_insert(
            "ext.virtual.qualified",
            ("::test::internal".to_string(), String::new()),
            "test.internal".to_string(),
        );
        let err = interp.eval("::test::internal").unwrap_err();
        assert_eq!(
            err.message_text(),
            "wrong # args: should be \"info object creationid objName\""
        );
        assert!(
            !interp
                .error_state
                .info()
                .unwrap_or("")
                .contains("::test::internal"),
            "internal bridge frame leaked into errorInfo: {:?}",
            interp.error_state.info()
        );
    }

    #[test]
    fn isolated_virtual_query_returns_main_virtual_command_token() {
        let mut interp = Interp::new();
        interp.register_virtual_command("test.virtual", dummy_virtual);
        let source = "list 1 test.virtual";
        let mut unit = rtcl_parser::Compiler::compile_script(source).unwrap();
        unit.source = Rc::from(source);
        interp.register_module_bytecode_unit("ext.virtual.local", Rc::new(unit));
        assert!(local_virtual_command(&interp, "::ns", "x").is_some());
        assert!(interp.get_var("::rtcl_module_args").is_err());
    }
}
