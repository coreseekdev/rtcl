//! 通用运行时扩展点表（核心不认识任何具体扩展子系统）。
//!
//! 模块可在装载时通过 `Interp::install_extension_hooks` 安装处理器，在
//! 卸载时取回/清空。未装载时全部槽位为 `None`，核心调用点退化为原有的
//! 无扩展行为（只付一次 Option 判空）。

use crate::command::{CommandCategory, CommandFunc};
use crate::error::Result;
use crate::interp::Interp;
use crate::value::Value;

/// 模块动态注册的扩展点处理器表（全部可缺省）。
#[derive(Clone, Default)]
pub struct ExtensionHooks {
    /// namespace 分类：虚拟/惰性命名空间。
    pub namespace_virtual: Option<fn(&Interp, &str) -> bool>,
    /// namespace 分类：委托父命名空间。
    pub namespace_alias_parent: Option<fn(&Interp, &str) -> bool>,
    /// namespace 分类：是否存在委托子节点。
    pub namespace_alias_child: Option<fn(&Interp, &str) -> bool>,

    /// 当前命名空间内的虚拟/词法命令解析（核心完成本地 proc/builtin 优先检查后调用）。
    pub local_virtual_command: Option<fn(&Interp, &str, &str) -> Option<CommandFunc>>,
    /// 限定名虚拟命令解析（`...::my` / `...::myclass` 等）。
    pub qualified_virtual_command: Option<fn(&Interp, &str) -> Option<CommandFunc>>,
    /// 公共解析失败后的扩展兜底命令解析（cur_ns, cmd_name）。
    pub fallback_command: Option<fn(&Interp, &str, &str) -> Option<CommandFunc>>,

    /// 命令类型扩展（`info cmdtype` 等）。
    pub command_type_fallback: Option<fn(&Interp, &str) -> Option<&'static str>>,
    pub command_usage_fallback: Option<fn(&Interp, &str) -> Option<String>>,
    pub command_help_fallback: Option<fn(&Interp, &str) -> Option<String>>,
    pub command_category_fallback: Option<fn(&Interp, &str) -> Option<CommandCategory>>,
    /// 列表过滤：隐藏命令。
    pub command_hidden: Option<fn(&Interp, &str) -> bool>,
    /// `info commands` 在每个命名空间追加的虚拟尾名（按返回序插入）。
    pub command_name_augment: Option<fn(&Interp, &str) -> Vec<String>>,
    /// 标准 ensemble 子命令改写的目标覆盖（`info object` 等）。
    pub family_target_override: Option<fn(&str, &str) -> Option<String>>,




    /// 模块向核心 `info` 子命令词表补充的词（如 class/object）；核心只做
    /// 通用合并/排序/歧义渲染，不解释其语义。
    pub info_subcommands: Option<fn(&Interp) -> Vec<&'static str>>,

    /// 协程扩展上下文快照（随帧链冻结/恢复，不透明）：
    /// take/restore 用于切换协程环境，suspend/resume 用于帧栈边界裁剪。
    pub coro_take: Option<fn(&mut Interp) -> Option<Box<dyn std::any::Any>>>,
    pub coro_restore: Option<fn(&mut Interp, Option<Box<dyn std::any::Any>>)>,
    pub coro_suspend: Option<fn(&mut Interp, usize) -> Option<Box<dyn std::any::Any>>>,
    pub coro_resume:
        Option<fn(&mut Interp, usize, Option<Box<dyn std::any::Any>>)>,
}

impl ExtensionHooks {
    /// Overlay non-`None` slots from an earlier/lower-precedence table.
    pub fn overlay_from(&mut self, other: &ExtensionHooks) {
        macro_rules! overlay {
            ($($field:ident),* $(,)?) => {
                $(if other.$field.is_some() { self.$field = other.$field; })*
            };
        }
        overlay!(
            namespace_virtual,
            namespace_alias_parent,
            namespace_alias_child,
            local_virtual_command,
            qualified_virtual_command,
            fallback_command,
            command_type_fallback,
            command_usage_fallback,
            command_help_fallback,
            command_category_fallback,
            command_hidden,
            command_name_augment,
            family_target_override,
            info_subcommands,
            coro_take,
            coro_restore,
            coro_suspend,
            coro_resume,
        );
    }

    pub fn is_empty(&self) -> bool {
        self.namespace_virtual.is_none()
            && self.namespace_alias_parent.is_none()
            && self.namespace_alias_child.is_none()
            && self.local_virtual_command.is_none()
            && self.qualified_virtual_command.is_none()
            && self.fallback_command.is_none()
            && self.command_type_fallback.is_none()
            && self.command_usage_fallback.is_none()
            && self.command_help_fallback.is_none()
            && self.command_category_fallback.is_none()
            && self.command_hidden.is_none()
            && self.command_name_augment.is_none()
            && self.family_target_override.is_none()
            && self.info_subcommands.is_none()
            && self.coro_take.is_none()
            && self.coro_restore.is_none()
            && self.coro_suspend.is_none()
            && self.coro_resume.is_none()
    }
}

fn invoke<'a, T, R>(
    interp: &'a Interp,
    pick: impl FnOnce(&ExtensionHooks) -> Option<fn(&Interp, T) -> R>,
    arg: T,
) -> Option<R> {
    pick(&interp.extensions).map(|f| f(interp, arg))
}

pub fn namespace_virtual(interp: &Interp, ns: &str) -> bool {
    invoke(interp, |h| h.namespace_virtual, ns).unwrap_or(false)
}
pub fn namespace_alias_parent(interp: &Interp, ns: &str) -> bool {
    invoke(interp, |h| h.namespace_alias_parent, ns).unwrap_or(false)
}
pub fn namespace_alias_child(interp: &Interp, ns: &str) -> bool {
    invoke(interp, |h| h.namespace_alias_child, ns).unwrap_or(false)
}
const SVC_NAMESPACE_INSERTED: &str = "ext.namespace.inserted";
const SVC_NAMESPACE_DELETED: &str = "ext.namespace.deleted";
const SVC_HELPER_COMMAND_NAME: &str = "ext.namespace.helper_command_name";

pub fn namespace_inserted(interp: &mut Interp, ns: &str) {
    if interp.has_dynamic_service(SVC_NAMESPACE_INSERTED) {
        let args = [Value::from_str(ns)];
        let _ = interp.call_dynamic_service(SVC_NAMESPACE_INSERTED, &args);
    }
}
pub fn namespace_deleted(interp: &mut Interp, ns: &str) {
    if interp.has_dynamic_service(SVC_NAMESPACE_DELETED) {
        let args = [Value::from_str(ns)];
        let _ = interp.call_dynamic_service(SVC_NAMESPACE_DELETED, &args);
    }
}
const SVC_NAMESPACE_CHILDREN: &str = "ext.namespace.children";
const SVC_INFO_ENTRY: &str = "ext.info.entry";
const SVC_NAMESPACE_ENTRY: &str = "ext.namespace.entry";

pub fn namespace_children_override(
    interp: &mut Interp,
    ns: &str,
    normal: &[String],
) -> Option<Vec<String>> {
    if !interp.has_dynamic_service(SVC_NAMESPACE_CHILDREN) {
        return None;
    }
    let list_val = Value::from_list(&normal.iter().map(|s| Value::from_str(s)).collect::<Vec<_>>());
    let args = [Value::from_str(ns), list_val];
    let v = interp.call_dynamic_service(SVC_NAMESPACE_CHILDREN, &args).ok()?;
    let elems = v.as_list()?;
    if elems.first().and_then(|x| x.as_int()) != Some(1) {
        return None;
    }
    let out = elems.get(1)?.as_list().unwrap_or_default();
    Some(out.iter().map(|x| x.as_str().to_string()).collect())
}

fn service_entry_hook(
    interp: &mut Interp,
    service: &str,
    args: &[Value],
) -> Option<Result<Value>> {
    if !interp.has_dynamic_service(service) {
        return None;
    }
    match interp.call_dynamic_service(service, args) {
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

pub fn local_virtual_command(
    interp: &Interp,
    cur_ns: &str,
    cmd_name: &str,
) -> Option<CommandFunc> {
    let f = interp.extensions.local_virtual_command?;
    f(interp, cur_ns, cmd_name)
}
pub fn qualified_virtual_command(interp: &Interp, cmd_name: &str) -> Option<CommandFunc> {
    let f = interp.extensions.qualified_virtual_command?;
    f(interp, cmd_name)
}
pub fn fallback_command(
    interp: &Interp,
    cur_ns: &str,
    cmd_name: &str,
) -> Option<CommandFunc> {
    let f = interp.extensions.fallback_command?;
    f(interp, cur_ns, cmd_name)
}
pub fn helper_command_name(
    interp: &mut Interp,
    cur_ns: &str,
    name: &str,
) -> Option<String> {
    if !interp.has_dynamic_service(SVC_HELPER_COMMAND_NAME) {
        return None;
    }
    let args = [Value::from_str(cur_ns), Value::from_str(name)];
    let v = interp
        .call_dynamic_service(SVC_HELPER_COMMAND_NAME, &args)
        .ok()?;
    let elems = v.as_list()?;
    (elems.first().and_then(|x| x.as_int()) == Some(1))
        .then(|| elems.get(1).map(|x| x.as_str().to_string()))
        .flatten()
}
pub fn command_type_fallback(interp: &Interp, name: &str) -> Option<&'static str> {
    let f = interp.extensions.command_type_fallback?;
    f(interp, name)
}
pub fn command_usage_fallback(interp: &Interp, name: &str) -> Option<String> {
    let f = interp.extensions.command_usage_fallback?;
    f(interp, name)
}
pub fn command_help_fallback(interp: &Interp, name: &str) -> Option<String> {
    let f = interp.extensions.command_help_fallback?;
    f(interp, name)
}
pub fn command_category_fallback(
    interp: &Interp,
    name: &str,
) -> Option<CommandCategory> {
    let f = interp.extensions.command_category_fallback?;
    f(interp, name)
}
pub fn command_hidden(interp: &Interp, key: &str) -> bool {
    invoke(interp, |h| h.command_hidden, key).unwrap_or(false)
}
pub fn command_name_augment(interp: &Interp, ns: &str) -> Vec<String> {
    interp
        .extensions
        .command_name_augment
        .map(|f| f(interp, ns))
        .unwrap_or_default()
}
pub fn family_target_override(fam: &str, sub: &str) -> Option<String> {
    // family rewrite has no &Interp at the pure formatting helper; see
    // `family_target_override_interp` for the dispatch-site form.
    let _ = (fam, sub);
    None
}
pub fn family_target_override_interp(
    interp: &Interp,
    fam: &str,
    sub: &str,
) -> Option<String> {
    let f = interp.extensions.family_target_override?;
    f(fam, sub)
}

const SVC_RENAME_PREPARE: &str = "ext.rename.prepare";
const SVC_RENAME_CLAIM: &str = "ext.rename.claim";
const SVC_COMMAND_REPLACED: &str = "ext.command.replaced";

pub fn rename_prepare(interp: &mut Interp, old_name: &str) {
    if interp.has_dynamic_service(SVC_RENAME_PREPARE) {
        let args = [Value::from_str(old_name)];
        let _ = interp.call_dynamic_service(SVC_RENAME_PREPARE, &args);
    }
}
pub fn rename_claim(
    interp: &mut Interp,
    old_key: &str,
    new_key: &str,
) -> Result<bool> {
    if !interp.has_dynamic_service(SVC_RENAME_CLAIM) {
        return Ok(false);
    }
    let args = [Value::from_str(old_key), Value::from_str(new_key)];
    let v = interp.call_dynamic_service(SVC_RENAME_CLAIM, &args)?;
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
    if !interp.has_dynamic_service(SVC_RENAME_DETACH_AUX) {
        return None;
    }
    let args = [
        Value::from_str(old_key),
        Value::from_str(alt_key),
        Value::from_bool(deleting),
    ];
    interp
        .call_dynamic_service(SVC_RENAME_DETACH_AUX, &args)
        .ok()
}
pub fn rename_attach_aux(interp: &mut Interp, canon_new: &str, aux: Option<Value>) {
    let Some(aux) = aux else { return };
    if !interp.has_dynamic_service(SVC_RENAME_ATTACH_AUX) {
        return;
    }
    let args = [Value::from_str(canon_new), aux];
    let _ = interp.call_dynamic_service(SVC_RENAME_ATTACH_AUX, &args);
}
pub fn command_replaced(interp: &mut Interp, qualified: &str) -> Result<()> {
    if !interp.has_dynamic_service(SVC_COMMAND_REPLACED) {
        return Ok(());
    }
    let args = [Value::from_str(qualified)];
    interp
        .call_dynamic_service(SVC_COMMAND_REPLACED, &args)
        .map(|_| ())
}

const SVC_FRAME_METADATA: &str = "ext.frame.metadata";
const SVC_ERROR_FRAME_LABEL: &str = "ext.error.frame_label";
const SVC_DEFINE_BODY_ACTIVE: &str = "ext.define.body_active";
const SVC_SUSPENDED_BUSY: &str = "ext.coro.suspended_busy";

pub fn frame_metadata(
    interp: &mut Interp,
    frame_idx: Option<usize>,
) -> Option<(String, &'static str, String)> {
    if !interp.has_dynamic_service(SVC_FRAME_METADATA) {
        return None;
    }
    let args = match frame_idx {
        Some(idx) => vec![Value::from_int(1), Value::from_int(idx as i64)],
        None => vec![Value::from_int(0)],
    };
    let v = interp.call_dynamic_service(SVC_FRAME_METADATA, &args).ok()?;
    let elems = v.as_list()?;
    if elems.first().and_then(|x| x.as_int()) != Some(1) {
        return None;
    }
    let method = elems.get(1)?.as_str().to_string();
    let kind = match elems.get(2)?.as_str() {
        "class" => "class",
        _ => "object",
    };
    Some((method, kind, elems.get(3)?.as_str().to_string()))
}
pub fn error_frame_label(interp: &mut Interp) -> Option<String> {
    if !interp.has_dynamic_service(SVC_ERROR_FRAME_LABEL) {
        return None;
    }
    let v = interp
        .call_dynamic_service(SVC_ERROR_FRAME_LABEL, &[])
        .ok()?;
    let elems = v.as_list()?;
    (elems.first().and_then(|x| x.as_int()) == Some(1))
        .then(|| elems.get(1).map(|x| x.as_str().to_string()))
        .flatten()
}
pub fn define_body_active(interp: &mut Interp, frame_len: usize) -> bool {
    if !interp.has_dynamic_service(SVC_DEFINE_BODY_ACTIVE) {
        return false;
    }
    let args = [Value::from_int(frame_len as i64)];
    interp
        .call_dynamic_service(SVC_DEFINE_BODY_ACTIVE, &args)
        .is_ok_and(|v| v.as_str() == "1")
}
const SVC_DEFINE_PREFIX_ACTIVE: &str = "ext.define.prefix_active";
const SVC_NEXT_FRAME_ACTIVE: &str = "ext.frame.next_active";
const SVC_PRELINK_NS_NAME: &str = "ext.prelink.ns_name";

pub fn define_prefix_active(interp: &mut Interp) -> bool {
    if !interp.has_dynamic_service(SVC_DEFINE_PREFIX_ACTIVE) {
        return false;
    }
    interp
        .call_dynamic_service(SVC_DEFINE_PREFIX_ACTIVE, &[])
        .is_ok_and(|v| v.as_str() == "1")
}
pub fn suspended_busy(interp: &mut Interp) -> bool {
    if !interp.has_dynamic_service(SVC_SUSPENDED_BUSY) {
        return false;
    }
    interp
        .call_dynamic_service(SVC_SUSPENDED_BUSY, &[])
        .is_ok_and(|v| v.as_str() == "1")
}
pub fn next_frame_active(interp: &mut Interp, frame_depth: usize) -> bool {
    if !interp.has_dynamic_service(SVC_NEXT_FRAME_ACTIVE) {
        return false;
    }
    let args = [Value::from_int(frame_depth as i64)];
    interp
        .call_dynamic_service(SVC_NEXT_FRAME_ACTIVE, &args)
        .is_ok_and(|v| v.as_str() == "1")
}
pub fn prelink_ns_name(interp: &mut Interp, ns_id: u32) -> String {
    if !interp.has_dynamic_service(SVC_PRELINK_NS_NAME) {
        return String::new();
    }
    let args = [Value::from_int(ns_id as i64)];
    interp
        .call_dynamic_service(SVC_PRELINK_NS_NAME, &args)
        .map(|v| v.as_str().to_string())
        .unwrap_or_default()
}

const SVC_BYTECODE_RESOLVE_TYPE: &str = "ext.bytecode.resolve_type";
const SVC_BYTECODE_MEMBER_BODY: &str = "ext.bytecode.member_body";
const SVC_BYTECODE_CTOR_DTOR_BODY: &str = "ext.bytecode.ctor_dtor_body";

pub fn bytecode_resolve_type(
    interp: &mut Interp,
    typed: &str,
    on_object: bool,
) -> Result<String> {
    if interp.has_dynamic_service(SVC_BYTECODE_RESOLVE_TYPE) {
        let args = [Value::from_str(typed), Value::from_bool(on_object)];
        let v = interp.call_dynamic_service(SVC_BYTECODE_RESOLVE_TYPE, &args)?;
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
    if !interp.has_dynamic_service(SVC_BYTECODE_MEMBER_BODY) {
        return None;
    }
    let args = [
        Value::from_str(key),
        Value::from_str(method),
        Value::from_bool(on_object),
    ];
    let v = interp.call_dynamic_service(SVC_BYTECODE_MEMBER_BODY, &args).ok()?;
    let elems = v.as_list()?;
    (elems.first().is_some_and(|f| f.as_str() == "1"))
        .then(|| elems.get(1).map(|b| b.as_str().to_string()))
        .flatten()
}
pub fn bytecode_ctor_dtor_body(
    interp: &mut Interp,
    key: &str,
    ctor: bool,
) -> Option<String> {
    if !interp.has_dynamic_service(SVC_BYTECODE_CTOR_DTOR_BODY) {
        return None;
    }
    let args = [Value::from_str(key), Value::from_bool(ctor)];
    let v = interp
        .call_dynamic_service(SVC_BYTECODE_CTOR_DTOR_BODY, &args)
        .ok()?;
    let elems = v.as_list()?;
    (elems.first().is_some_and(|f| f.as_str() == "1"))
        .then(|| elems.get(1).map(|b| b.as_str().to_string()))
        .flatten()
}

pub fn cmd_info_entry(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if let Some(r) = service_entry_hook(interp, SVC_INFO_ENTRY, args) {
        return r;
    }
    if args.len() >= 2 {
        match interp.try_autoload_info_subcommand(args[1].as_str()) {
            Ok(true) => {
                if let Some(r) = service_entry_hook(interp, SVC_INFO_ENTRY, args) {
                    return r;
                }
            }
            Ok(false) => {}
            Err(e) => {
                return Err(crate::error::Error::runtime(
                    e,
                    crate::error::ErrorCode::Generic,
                ))
            }
        }
    }
    crate::interp::commands::misc::cmd_info(interp, args)
}
pub fn info_subcommands(interp: &Interp) -> Option<Vec<&'static str>> {
    let f = interp.extensions.info_subcommands?;
    Some(f(interp))
}

pub fn cmd_namespace_entry(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if let Some(r) = service_entry_hook(interp, SVC_NAMESPACE_ENTRY, args) {
        return r;
    }
    crate::interp::commands::namespace::cmd_namespace(interp, args)
}

pub fn coro_take(interp: &mut Interp) -> Option<Box<dyn std::any::Any>> {
    interp.extensions.coro_take.and_then(|f| f(interp))
}
pub fn coro_restore(interp: &mut Interp, state: Option<Box<dyn std::any::Any>>) {
    if let Some(f) = interp.extensions.coro_restore {
        f(interp, state);
    }
}
pub fn coro_suspend(
    interp: &mut Interp,
    frames_base: usize,
) -> Option<Box<dyn std::any::Any>> {
    interp
        .extensions
        .coro_suspend
        .and_then(|f| f(interp, frames_base))
}
pub fn coro_resume(
    interp: &mut Interp,
    frames_base: usize,
    state: Option<Box<dyn std::any::Any>>,
) {
    if let Some(f) = interp.extensions.coro_resume {
        f(interp, frames_base, state);
    }
}
