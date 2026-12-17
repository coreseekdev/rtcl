//! 解释器树共享运行时与启动蓝图。
//!
//! `RuntimeShared` 由同一解释器树共享：保存 OO 命名计数器与一份从根解释器
//! 启动期捕获的不可变 `BootBlueprint`。子解释器通过 `Interp::fork_child`
//! 构造骨架后直接套用蓝图（命令表/ProcDef/ByteCode 以 `Rc` 共享、命名空间
//! 元数据/包表/变量表按本解释器隔离复制），跳过标准库脚本重放。

use std::cell::Cell;
use std::cell::RefCell;
use std::rc::Rc;

use crate::command::{CommandCategory, CommandMeta};
use crate::interp::cmd_table::CommandTable;
use crate::interp::commands::namespace::NamespaceInfo;
use crate::interp::vararena::VarArena;
use crate::interp::varmap::FxHashedMap;
use crate::interp::Interp;

/// 同一解释器树共享的运行时资源。
pub(crate) struct RuntimeShared {
    /// 跨子树共享的 `::oo::ObjN` / `creationid` 分配器。
    pub(crate) oo_counter: Rc<Cell<usize>>,
    /// 根解释器启动完成后的标准库蓝图（只读、所有子解释器共享模板）。
    boot: RefCell<Option<Rc<BootBlueprint>>>,
}

impl RuntimeShared {
    pub(crate) fn new(oo_counter: Rc<Cell<usize>>) -> Self {
        Self {
            oo_counter,
            boot: RefCell::new(None),
        }
    }

    pub(crate) fn set_boot(&self, blueprint: Rc<BootBlueprint>) {
        *self.boot.borrow_mut() = Some(blueprint);
    }

    pub(crate) fn boot(&self) -> Option<Rc<BootBlueprint>> {
        self.boot.borrow().as_ref().map(Rc::clone)
    }
}

/// 启动脚本求值前的状态摘要（用于计算标准库增量）。
pub(crate) struct BootPre {
    ns_order: Vec<String>,
    ns_unknown: FxHashedMap<String, String>,
    ns_command_path: FxHashedMap<String, Vec<String>>,
}

impl BootPre {
    pub(crate) fn capture(interp: &Interp) -> Self {
        Self {
            ns_order: interp.ns.ns_order.clone(),
            ns_unknown: interp.ns.ns_unknown.clone(),
            ns_command_path: interp.ns.ns_command_path.clone(),
        }
    }
}

/// 标准库启动完成的不可变模板。`CommandTable` 克隆共享 `Rc<ProcDef>` /
/// `Rc<EnsembleDef>` / `Rc<ByteCode>`；命名空间表与变量表按子解释器复制
/// （保留各自解释器隔离，并避开随 `oo_counter` 变化的 ::oo::ObjN 命名）。
pub(crate) struct BootBlueprint {
    cmd: CommandTable,
    ns_namespaces: Vec<(String, NamespaceInfo)>,
    ns_new_order: Vec<String>,
    ns_unknown_delta: Vec<(String, String)>,
    ns_command_path_delta: Vec<(String, Vec<String>)>,
    #[cfg(feature = "package")]
    pkg: crate::interp::components::PackageState,
    var_arena: VarArena,
    arrays_env_only: bool,
    const_globals: Vec<String>,
    command_categories: FxHashedMap<String, CommandCategory>,
    command_meta: FxHashedMap<String, CommandMeta>,
    cmd_traces: FxHashedMap<String, Vec<(Vec<String>, String, String)>>,
    tier1_epoch: u64,
    stdlib_load_error: Option<String>,
}

impl BootBlueprint {
    pub(crate) fn capture(pre: BootPre, interp: &Interp) -> Option<Self> {
        if interp.stdlib_load_error.is_some() {
            return None;
        }
        // Non-OO namespaces are base-independent; ::oo::ObjN names depend on
        // the shared oo_counter and are rebuilt by each child's oo::init.
        let ns_namespaces = interp
            .ns
            .namespaces
            .iter()
            .filter(|(name, _)| !name.starts_with("::oo"))
            .map(|(name, info)| (name.clone(), info.clone()))
            .collect();
        let ns_new_order = interp
            .ns
            .ns_order
            .iter()
            .filter(|name| !name.starts_with("::oo") && !pre.ns_order.contains(name))
            .cloned()
            .collect();
        let ns_unknown_delta = interp
            .ns
            .ns_unknown
            .iter()
            .filter(|(k, v)| pre.ns_unknown.get(*k) != Some(*v))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let ns_command_path_delta = interp
            .ns
            .ns_command_path
            .iter()
            .filter(|(k, v)| pre.ns_command_path.get(*k) != Some(*v))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        Some(Self {
            cmd: interp.cmd.clone(),
            ns_namespaces,
            ns_new_order,
            ns_unknown_delta,
            ns_command_path_delta,
            #[cfg(feature = "package")]
            pkg: interp.pkg.clone(),
            var_arena: interp.var_arena.clone(),
            arrays_env_only: interp.arrays_env_only,
            const_globals: interp.const_globals.clone(),
            command_categories: interp.command_categories.clone(),
            command_meta: interp.command_meta.clone(),
            cmd_traces: interp.debug.cmd_traces.clone(),
            tier1_epoch: interp.tier1_epoch,
            stdlib_load_error: interp.stdlib_load_error.clone(),
        })
    }

    /// Apply this startup blueprint onto a bare `Interp` skeleton.
    pub(crate) fn apply(&self, interp: &mut Interp) {
        interp.cmd = self.cmd.clone();
        interp.cmd_cache.clear();
        interp.cmd_cache_root.clear();
        interp.cmd_cache_len = 0;
        interp.tier1_epoch = self.tier1_epoch;
        interp.debug.cmd_traces = self.cmd_traces.clone();

        // Merge non-OO namespace metadata/order into the child's fresh
        // skeleton (which already owns its base-dependent ::oo::ObjN names).
        for (name, info) in &self.ns_namespaces {
            interp.ns.namespaces.insert(name.clone(), info.clone());
        }
        for name in &self.ns_new_order {
            if !interp.ns.ns_order.iter().any(|n| n == name) {
                interp.ns.ns_order.push(name.clone());
            }
        }
        for (k, v) in &self.ns_unknown_delta {
            interp.ns.ns_unknown.insert(k.clone(), v.clone());
        }
        for (k, v) in &self.ns_command_path_delta {
            interp.ns.ns_command_path.insert(k.clone(), v.clone());
        }

        #[cfg(feature = "package")]
        {
            let prefer = interp.pkg.package_prefer.clone();
            interp.pkg = self.pkg.clone();
            interp.pkg.package_prefer = prefer;
        }

        // Variables: clone the startup table, but keep the fresh child's
        // env/tcl_platform arrays (bound to environment at child creation).
        let fresh_env = interp.var_arena.root().get("env").cloned();
        let fresh_platform = interp.var_arena.root().get("tcl_platform").cloned();
        interp.var_arena = self.var_arena.clone();
        if let (Some(env), Some(slot)) = (fresh_env, interp.var_arena.root_mut().get_mut("env")) {
            *slot = env;
        }
        if let (Some(platform), Some(slot)) = (
            fresh_platform,
            interp.var_arena.root_mut().get_mut("tcl_platform"),
        ) {
            *slot = platform;
        }
        interp.arrays_env_only = self.arrays_env_only;
        interp.const_globals = self.const_globals.clone();
        interp.command_categories = self.command_categories.clone();
        interp.command_meta = self.command_meta.clone();
        interp.stdlib_load_error = self.stdlib_load_error.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fork_child_shares_blueprint_and_isolates_state() {
        let mut parent = Interp::new();
        parent
            .eval("proc only_parent {} { return parent }")
            .unwrap();
        let mut child = Interp::fork_child(&parent);
        let parent_unknown = Rc::clone(
            parent
                .cmd
                .proc_get("unknown")
                .or_else(|| parent.cmd.proc_get("::unknown"))
                .expect("stdlib unknown proc"),
        );
        let child_unknown = Rc::clone(
            child
                .cmd
                .proc_get("unknown")
                .or_else(|| child.cmd.proc_get("::unknown"))
                .expect("child stdlib unknown proc"),
        );
        assert!(
            Rc::ptr_eq(&parent_unknown, &child_unknown),
            "stdlib ProcDef/ByteCode template must be shared across forked children"
        );
        // Child gets the pristine startup surface, not parent user state.
        assert_eq!(child.eval("info exists only_parent").unwrap().as_str(), "0");
        assert_eq!(child.eval("info exists tcl_library").unwrap().as_str(), "1");
        // Mutating the child does not leak back into the parent.
        child
            .eval("set child_only 42; proc unknown {args} { return child }")
            .unwrap();
        assert_eq!(parent.eval("info exists child_only").unwrap().as_str(), "0");
        let child_unknown2 = Rc::clone(
            child
                .cmd
                .proc_get("unknown")
                .or_else(|| child.cmd.proc_get("::unknown"))
                .unwrap(),
        );
        assert!(!Rc::ptr_eq(&parent_unknown, &child_unknown2));
        let parent_unknown2 = Rc::clone(
            parent
                .cmd
                .proc_get("unknown")
                .or_else(|| parent.cmd.proc_get("::unknown"))
                .unwrap(),
        );
        assert!(Rc::ptr_eq(&parent_unknown, &parent_unknown2));
        // OO creation ids continue the shared counter sequence.
        let a = child
            .eval("oo::class create K {}; set o [K new]; info object creationid $o")
            .unwrap();
        let b = parent
            .eval("oo::class create P {}; set o [P new]; info object creationid $o")
            .unwrap();
        assert_ne!(a.as_str(), b.as_str());
    }
}
