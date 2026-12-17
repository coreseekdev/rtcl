//! 对象系统（TclOO）核心钩子边界。
//!
//! 解释器内核只通过这里声明的钩子访问对象系统：命名空间/命令生命周期、
//! 方法帧语境、协程挂起恢复、字节码与 info 页面。TclOO 实现位于
//! `commands::oo`（`oo` feature，默认开启）；关闭时所有钩子退化为 no-op，
//! 核心解释器不携带任何 TclOO 状态/命令（`Interp.oo` 为 ZST）。

use std::cell::Cell;
use std::rc::Rc;

use crate::command::CommandFunc;
#[cfg(not(feature = "oo"))]
use crate::error::Error;
use crate::error::Result;
use crate::interp::Interp;
use crate::value::Value;

#[cfg(not(feature = "oo"))]
#[derive(Default)]
pub(crate) struct NoObjectSystem;

/// Core-facing hook interface of the optional object system. Every method
/// has a safe no-op default so `NoObjectSystem` needs no implementation.
pub(crate) trait ObjectSystem {
    fn is_object_ns(&self, _ns: &str) -> bool {
        false
    }
    fn is_delegate_parent_ns(&self, _ns: &str) -> bool {
        false
    }
    fn ns_has_delegate_child(&self, _ns: &str) -> bool {
        false
    }
    fn record_ns_insert(&mut self, _ns: &str) {}
    fn record_ns_delete(&mut self, _ns: &str) {}
    fn oo_namespace_children_keys(&self) -> Vec<String> {
        Vec::new()
    }
    fn has_virtual_my(&self, _ns: &str) -> bool {
        false
    }
    fn has_virtual_my_owner(&self, _qualified: &str) -> bool {
        false
    }
    fn has_virtual_myclass_owner(&self, _qualified: &str) -> bool {
        false
    }
    fn prelink_ns_name(&self, _ns_id: u32) -> String {
        String::new()
    }
    fn in_define_body_at(&self, _frame_len: usize) -> bool {
        false
    }
    fn define_cmd_prefix_active(&self) -> bool {
        false
    }
    fn prop_cfg_busy(&self) -> bool {
        false
    }
    fn next_frame_active_at(&self, _frame_depth: usize) -> bool {
        false
    }
    fn take_active_methods(&mut self) -> Vec<ObjectActiveMethod> {
        Vec::new()
    }
    fn restore_active_methods(&mut self, _entries: Vec<ObjectActiveMethod>) {}
    fn obj_contains(&self, _key: &str) -> bool {
        false
    }
    fn is_hidden_ns_cmd(&self, _key: &str) -> bool {
        false
    }
    fn take_renamed_my_commands(
        &mut self,
        _old_key: &str,
        _oo_old: &str,
    ) -> (Option<String>, Option<String>) {
        (None, None)
    }
    fn restore_renamed_my_commands(
        &mut self,
        _canon_new: &str,
        _my_owner: Option<String>,
        _myclass_owner: Option<String>,
    ) {
    }
}

#[cfg(feature = "oo")]
impl ObjectSystem for crate::interp::commands::oo::OoState {
    fn is_object_ns(&self, ns: &str) -> bool {
        crate::interp::commands::oo::OoState::is_object_ns(self, ns)
    }
    fn is_delegate_parent_ns(&self, ns: &str) -> bool {
        crate::interp::commands::oo::OoState::is_delegate_parent_ns(self, ns)
    }
    fn ns_has_delegate_child(&self, ns: &str) -> bool {
        crate::interp::commands::oo::OoState::ns_has_delegate_child(self, ns)
    }
    fn record_ns_insert(&mut self, ns: &str) {
        crate::interp::commands::oo::OoState::record_ns_insert(self, ns);
    }
    fn record_ns_delete(&mut self, ns: &str) {
        crate::interp::commands::oo::OoState::record_ns_delete(self, ns);
    }
    fn oo_namespace_children_keys(&self) -> Vec<String> {
        self.oo_ns_table
            .iteration_order_keys()
            .into_iter()
            .map(str::to_string)
            .collect()
    }
    fn has_virtual_my(&self, ns: &str) -> bool {
        self.has_virtual_my(ns)
    }
    fn has_virtual_my_owner(&self, qualified: &str) -> bool {
        self.resolve_virtual_my_owner(qualified).is_some()
    }
    fn has_virtual_myclass_owner(&self, qualified: &str) -> bool {
        self.resolve_virtual_myclass_owner(qualified).is_some()
    }
    fn prelink_ns_name(&self, ns_id: u32) -> String {
        self.name_of(ns_id).to_string()
    }
    fn in_define_body_at(&self, frame_len: usize) -> bool {
        !self.define_frame_depths.is_empty() && self.define_frame_depths.last() == Some(&frame_len)
    }
    fn define_cmd_prefix_active(&self) -> bool {
        self.define_cmd_prefix.is_some()
    }
    fn prop_cfg_busy(&self) -> bool {
        self.prop_cfg_busy
    }
    fn next_frame_active_at(&self, frame_depth: usize) -> bool {
        self.active
            .last()
            .map(|a| a.frame_depth == frame_depth)
            .unwrap_or(false)
    }
    fn take_active_methods(&mut self) -> Vec<ObjectActiveMethod> {
        std::mem::take(&mut self.active)
    }
    fn restore_active_methods(&mut self, entries: Vec<ObjectActiveMethod>) {
        self.active = entries;
    }
    fn obj_contains(&self, key: &str) -> bool {
        crate::interp::commands::oo::OoState::obj_contains(self, key)
    }
    fn is_hidden_ns_cmd(&self, key: &str) -> bool {
        self.oo_hidden_ns_cmds.contains(key)
    }
    fn take_renamed_my_commands(
        &mut self,
        old_key: &str,
        oo_old: &str,
    ) -> (Option<String>, Option<String>) {
        let my_owner = self
            .my_commands
            .remove(old_key)
            .or_else(|| self.my_commands.remove(oo_old));
        let myclass_owner = self
            .myclass_commands
            .remove(old_key)
            .or_else(|| self.myclass_commands.remove(oo_old));
        if my_owner.is_some() || myclass_owner.is_some() {
            self.has_renamed_my = true;
        }
        (my_owner, myclass_owner)
    }
    fn restore_renamed_my_commands(
        &mut self,
        canon_new: &str,
        my_owner: Option<String>,
        myclass_owner: Option<String>,
    ) {
        if let Some(owner) = my_owner {
            self.my_commands.insert(canon_new.to_string(), owner);
        }
        if let Some(owner) = myclass_owner {
            self.myclass_commands.insert(canon_new.to_string(), owner);
        }
    }
}

#[cfg(not(feature = "oo"))]
impl ObjectSystem for NoObjectSystem {}

#[cfg(feature = "oo")]
pub(crate) type ObjectState = crate::interp::commands::oo::OoState;
#[cfg(not(feature = "oo"))]
pub(crate) type ObjectState = NoObjectSystem;

#[cfg(feature = "oo")]
pub(crate) type ObjectActiveMethod = crate::interp::commands::oo::ActiveMethod;
#[cfg(not(feature = "oo"))]
#[derive(Clone, Debug)]
pub(crate) struct ObjectActiveMethod;

pub(crate) fn new_state(oo_counter: Rc<Cell<usize>>) -> ObjectState {
    #[cfg(feature = "oo")]
    {
        crate::interp::commands::oo::OoState::new_with_counter(oo_counter)
    }
    #[cfg(not(feature = "oo"))]
    {
        let _ = oo_counter;
        NoObjectSystem
    }
}

pub(crate) fn init_interp(interp: &mut Interp) {
    #[cfg(feature = "oo")]
    crate::interp::commands::oo::init(interp);
    #[cfg(not(feature = "oo"))]
    let _ = interp;
}

pub(crate) fn is_object_ns(interp: &Interp, ns: &str) -> bool {
    ObjectSystem::is_object_ns(&interp.oo, ns)
}

pub(crate) fn is_delegate_parent_ns(interp: &Interp, ns: &str) -> bool {
    ObjectSystem::is_delegate_parent_ns(&interp.oo, ns)
}

pub(crate) fn record_ns_insert(interp: &mut Interp, ns: &str) {
    ObjectSystem::record_ns_insert(&mut interp.oo, ns);
}

pub(crate) fn record_ns_delete(interp: &mut Interp, ns: &str) {
    ObjectSystem::record_ns_delete(&mut interp.oo, ns);
}

pub(crate) fn ns_has_delegate_child(interp: &Interp, ns: &str) -> bool {
    ObjectSystem::ns_has_delegate_child(&interp.oo, ns)
}

pub(crate) fn oo_namespace_children_keys(interp: &Interp) -> Vec<String> {
    ObjectSystem::oo_namespace_children_keys(&interp.oo)
}

pub(crate) fn has_virtual_my(interp: &Interp, ns: &str) -> bool {
    ObjectSystem::has_virtual_my(&interp.oo, ns)
}

pub(crate) fn has_virtual_my_owner(interp: &Interp, qualified: &str) -> bool {
    ObjectSystem::has_virtual_my_owner(&interp.oo, qualified)
}

pub(crate) fn has_virtual_myclass_owner(interp: &Interp, qualified: &str) -> bool {
    ObjectSystem::has_virtual_myclass_owner(&interp.oo, qualified)
}

pub(crate) fn prelink_ns_name(interp: &Interp, ns_id: u32) -> String {
    ObjectSystem::prelink_ns_name(&interp.oo, ns_id)
}

pub(crate) fn oo_method_exit_tag(interp: &Interp) -> Option<String> {
    #[cfg(feature = "oo")]
    {
        crate::interp::commands::oo::oo_method_exit_tag(interp)
    }
    #[cfg(not(feature = "oo"))]
    {
        let _ = interp;
        None
    }
}

pub(crate) fn method_context_live(interp: &Interp) -> bool {
    #[cfg(feature = "oo")]
    {
        crate::interp::commands::oo::method_context_live(interp)
    }
    #[cfg(not(feature = "oo"))]
    {
        let _ = interp;
        false
    }
}

pub(crate) fn cmd_my_fn() -> Option<CommandFunc> {
    #[cfg(feature = "oo")]
    {
        Some(crate::interp::commands::oo::cmd_oo_my_fn())
    }
    #[cfg(not(feature = "oo"))]
    {
        None
    }
}

pub(crate) fn cmd_myclass_fn() -> Option<CommandFunc> {
    #[cfg(feature = "oo")]
    {
        Some(crate::interp::commands::oo::cmd_oo_myclass_fn())
    }
    #[cfg(not(feature = "oo"))]
    {
        None
    }
}

pub(crate) fn bytecode_lookup_class(interp: &mut Interp, typed: &str) -> Result<String> {
    #[cfg(feature = "oo")]
    {
        crate::interp::commands::oo::bytecode_lookup_class(interp, typed)
    }
    #[cfg(not(feature = "oo"))]
    {
        let _ = interp;
        Err(Error::runtime(
            format!("{} does not refer to a class", typed),
            crate::error::ErrorCode::NotFound,
        ))
    }
}

pub(crate) fn bytecode_lookup_object(interp: &Interp, typed: &str) -> Option<String> {
    #[cfg(feature = "oo")]
    {
        crate::interp::commands::oo::bytecode_lookup_object(interp, typed)
    }
    #[cfg(not(feature = "oo"))]
    {
        let _ = (interp, typed);
        None
    }
}

pub(crate) fn bytecode_class_method_body(interp: &Interp, key: &str, meth: &str) -> Option<String> {
    #[cfg(feature = "oo")]
    {
        crate::interp::commands::oo::bytecode_class_method_body(interp, key, meth)
    }
    #[cfg(not(feature = "oo"))]
    {
        let _ = (interp, key, meth);
        None
    }
}

pub(crate) fn bytecode_obj_method_body(interp: &Interp, key: &str, meth: &str) -> Option<String> {
    #[cfg(feature = "oo")]
    {
        crate::interp::commands::oo::bytecode_obj_method_body(interp, key, meth)
    }
    #[cfg(not(feature = "oo"))]
    {
        let _ = (interp, key, meth);
        None
    }
}

pub(crate) fn bytecode_ctor_dtor_body(interp: &Interp, key: &str, ctor: bool) -> Option<String> {
    #[cfg(feature = "oo")]
    {
        crate::interp::commands::oo::bytecode_ctor_dtor_body(interp, key, ctor)
    }
    #[cfg(not(feature = "oo"))]
    {
        let _ = (interp, key, ctor);
        None
    }
}

pub(crate) fn frame_keys(interp: &Interp) -> Option<(String, &'static str, String)> {
    #[cfg(feature = "oo")]
    {
        crate::interp::commands::oo::oo_frame_keys(interp)
    }
    #[cfg(not(feature = "oo"))]
    {
        let _ = interp;
        None
    }
}

pub(crate) fn frame_keys_at(
    interp: &Interp,
    frames_idx: usize,
) -> Option<(String, &'static str, String)> {
    #[cfg(feature = "oo")]
    {
        crate::interp::commands::oo::oo_frame_keys_at(interp, frames_idx)
    }
    #[cfg(not(feature = "oo"))]
    {
        let _ = (interp, frames_idx);
        None
    }
}

pub(crate) fn in_define_body_at(interp: &Interp, frame_len: usize) -> bool {
    ObjectSystem::in_define_body_at(&interp.oo, frame_len)
}

pub(crate) fn define_cmd_prefix_active(interp: &Interp) -> bool {
    ObjectSystem::define_cmd_prefix_active(&interp.oo)
}

pub(crate) fn prop_cfg_busy(interp: &Interp) -> bool {
    ObjectSystem::prop_cfg_busy(&interp.oo)
}

pub(crate) fn take_active_methods(interp: &mut Interp) -> Vec<ObjectActiveMethod> {
    ObjectSystem::take_active_methods(&mut interp.oo)
}

pub(crate) fn restore_active_methods(interp: &mut Interp, entries: Vec<ObjectActiveMethod>) {
    ObjectSystem::restore_active_methods(&mut interp.oo, entries);
}

pub(crate) fn ctx_suspend(interp: &mut Interp, frames_base: usize) -> Vec<ObjectActiveMethod> {
    #[cfg(feature = "oo")]
    {
        crate::interp::commands::oo::oo_ctx_suspend(interp, frames_base)
    }
    #[cfg(not(feature = "oo"))]
    {
        let _ = (interp, frames_base);
        Vec::new()
    }
}

pub(crate) fn ctx_resume(
    interp: &mut Interp,
    frames_base: usize,
    entries: Vec<ObjectActiveMethod>,
) {
    #[cfg(feature = "oo")]
    {
        crate::interp::commands::oo::oo_ctx_resume(interp, frames_base, entries);
    }
    #[cfg(not(feature = "oo"))]
    {
        let _ = (interp, frames_base, entries);
    }
}

pub(crate) fn is_object_command_key(interp: &Interp, key: &str) -> bool {
    #[cfg(feature = "oo")]
    {
        crate::interp::commands::oo::is_object_command_key(interp, key)
    }
    #[cfg(not(feature = "oo"))]
    {
        let _ = (interp, key);
        false
    }
}

pub(crate) fn obj_contains(interp: &Interp, key: &str) -> bool {
    ObjectSystem::obj_contains(&interp.oo, key)
}

pub(crate) fn is_hidden_ns_cmd(interp: &Interp, key: &str) -> bool {
    ObjectSystem::is_hidden_ns_cmd(&interp.oo, key)
}

pub(crate) fn oo_rename(interp: &mut Interp, old_key: &str, new_key: &str) -> Result<()> {
    #[cfg(feature = "oo")]
    {
        crate::interp::commands::oo::oo_rename(interp, old_key, new_key)
    }
    #[cfg(not(feature = "oo"))]
    {
        let _ = (interp, old_key, new_key);
        Ok(())
    }
}

pub(crate) fn materialize_virtual_my(interp: &mut Interp, old_name: &str) {
    #[cfg(feature = "oo")]
    crate::interp::commands::oo::materialize_virtual_my(interp, old_name);
    #[cfg(not(feature = "oo"))]
    let _ = (interp, old_name);
}

pub(crate) fn materialize_virtual_myclass(interp: &mut Interp, old_name: &str) {
    #[cfg(feature = "oo")]
    crate::interp::commands::oo::materialize_virtual_myclass(interp, old_name);
    #[cfg(not(feature = "oo"))]
    let _ = (interp, old_name);
}

pub(crate) fn cleanup_linked_cmds(interp: &mut Interp, owner: &str) {
    #[cfg(feature = "oo")]
    crate::interp::commands::oo::cleanup_linked_cmds(interp, owner);
    #[cfg(not(feature = "oo"))]
    let _ = (interp, owner);
}

pub(crate) fn take_renamed_my_commands(
    interp: &mut Interp,
    old_key: &str,
    oo_old: &str,
) -> (Option<String>, Option<String>) {
    ObjectSystem::take_renamed_my_commands(&mut interp.oo, old_key, oo_old)
}

pub(crate) fn restore_renamed_my_commands(
    interp: &mut Interp,
    canon_new: &str,
    my_owner: Option<String>,
    myclass_owner: Option<String>,
) {
    ObjectSystem::restore_renamed_my_commands(&mut interp.oo, canon_new, my_owner, myclass_owner);
}

pub(crate) fn next_frame_active_at(interp: &Interp, frame_depth: usize) -> bool {
    ObjectSystem::next_frame_active_at(&interp.oo, frame_depth)
}

pub(crate) fn cmd_namespace_entry(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    #[cfg(feature = "oo")]
    {
        crate::interp::commands::oo::cmd_namespace_entry(interp, args)
    }
    #[cfg(not(feature = "oo"))]
    {
        crate::interp::commands::namespace::cmd_namespace(interp, args)
    }
}

pub(crate) fn cmd_info_entry(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    #[cfg(feature = "oo")]
    {
        crate::interp::commands::oo::cmd_info_entry(interp, args)
    }
    #[cfg(not(feature = "oo"))]
    {
        crate::interp::commands::misc::cmd_info(interp, args)
    }
}

#[cfg(test)]
mod tests {
    use crate::interp::Interp;

    #[cfg(feature = "oo")]
    #[test]
    fn object_system_hooks_expose_tcloo_surface() {
        let mut interp = Interp::new();
        let r = interp
            .eval(
                "oo::class create HookC { method m {} { return hooked } }\n\
                 set o [HookC new]\n\
                 list [$o m] [llength [info commands ::oo::class]] [llength [info class methods HookC]]",
            )
            .unwrap();
        assert_eq!(r.as_str(), "hooked 1 1");
        assert!(super::is_object_ns(&interp, "::oo::Obj1"));
    }

    #[cfg(not(feature = "oo"))]
    #[test]
    fn object_system_hooks_are_noop_without_oo_feature() {
        let mut interp = Interp::new();
        assert_eq!(
            interp
                .eval("llength [info commands ::oo::*]")
                .unwrap()
                .as_str(),
            "0"
        );
        assert!(interp.eval("oo::class create X {}").is_err());
        assert!(!super::is_object_ns(&interp, "::oo::Obj1"));
        assert_eq!(
            interp
                .eval("info object")
                .unwrap_err()
                .to_string()
                .contains("unknown"),
            true
        );
    }
}
