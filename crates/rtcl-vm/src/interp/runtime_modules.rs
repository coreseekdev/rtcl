//! 通用运行时模块装载器与动态服务注册表。
//!
//! 模块定义只是函数指针表（无核心侧子系统类型）；模块自己的状态由模块
//! 放在解释器的通用 `module_states` 槽位中，核心不解释其内容。
//! 命名服务供模块与宿主在运行时动态协商能力，不预置固定服务清单。

use crate::command::CommandFunc;
use crate::error::{Error, ErrorCode, Result};
use crate::interp::ext_registry::ExtRegistryEntry;
use crate::interp::varmap::FxHashedMap;
use crate::interp::Interp;
use crate::value::Value;
use rtcl_parser::CommandEmitter;
use std::collections::BTreeMap;
use std::rc::Rc;

pub type ServiceHandler = Rc<dyn Fn(&mut Interp, &[Value]) -> Result<Value>>;
/// Read-only query handler: receives `&Interp` only (no state mutation /
/// evaluation), so `&self` hot-path queries can consult a module without
/// taking `&mut Interp`.  The generic `&self` query entry for peeled
/// modules (e.g. OO namespace classification).
pub type QueryServiceHandler = Rc<dyn Fn(&Interp, &[Value]) -> Result<Value>>;

#[derive(Clone, Debug)]
pub struct ServiceRequirement {
    pub name: String,
    pub min_abi: u32,
}

#[derive(Clone, Debug)]
pub struct ServiceDescriptor {
    pub name: String,
    pub abi_version: u32,
    pub capabilities: Vec<String>,
}

/// Generic lazy-load triggers declared by a module definition. Core only
/// matches names/prefixes; it never interprets module-specific semantics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutoloadTrigger {
    /// Load when a command whose canonical name starts with this prefix is
    /// dispatched without an existing binding (e.g. `"::oo::"`).
    CommandPrefix(String),
    /// Load when `info <subcommand>` reaches an unrecognized subcommand.
    InfoSubcommand(String),
    /// Load when a namespace query/mutation touches this canonical namespace
    /// (or a descendant), or a qualified pattern/name resolves into it.
    NamespacePrefix(String),
    /// Load when a package introspection/query subcommand runs (package
    /// names/present/ifneeded/... surface must include this module's
    /// declared packages before load).
    PackageQuery,
}

/// Command-table backend of a runtime module (JS callbacks / wasm command
/// proxies). Each command entry is `(canonical full command name, dispatch
/// words)`; loading installs Tcl wrapper procs that forward arguments by
/// words (`{*}$args`), unloading removes them.
#[derive(Clone, Debug)]
pub struct RuntimeModuleCommands {
    pub name: String,
    pub commands: Vec<(String, Vec<String>)>,
}

/// Registration payload accepted by [`Interp::register_runtime_module`]:
/// either a native module definition with install/uninstall functions or a
/// command-table backend for host-provided runtime modules.
pub enum RuntimeModuleRegistration {
    Def(RuntimeModuleDef),
    Commands(RuntimeModuleCommands),
    Bytecode(RuntimeModuleBytecode),
}

impl From<RuntimeModuleDef> for RuntimeModuleRegistration {
    fn from(def: RuntimeModuleDef) -> Self {
        Self::Def(def)
    }
}

impl From<RuntimeModuleBytecode> for RuntimeModuleRegistration {
    fn from(def: RuntimeModuleBytecode) -> Self {
        Self::Bytecode(def)
    }
}

impl From<RuntimeModuleCommands> for RuntimeModuleRegistration {
    fn from(def: RuntimeModuleCommands) -> Self {
        Self::Commands(def)
    }
}

#[derive(Clone)]
struct CommandModuleEntry {
    commands: Rc<Vec<(String, Vec<String>)>>,
    installed: Vec<String>,
}

#[derive(Clone)]
pub struct RuntimeModuleDef {
    pub name: String,
    /// Tcl package names this module provides (for `package require` lazy load).
    pub packages: Vec<String>,
    pub requires: Vec<ServiceRequirement>,
    /// Generic lazy-load triggers (host policy may also keep them empty).
    pub autoload: Vec<AutoloadTrigger>,
    pub install: fn(&mut Interp) -> std::result::Result<(), String>,
    pub uninstall: Option<fn(&mut Interp)>,
}

/// Runtime module implemented purely as ByteCodeUnits (no Rust command
/// callbacks, no host_call ABI): install registers its units into the
/// module bytecode table and runs the init units on the same VM; uninstall
/// runs teardown units before the core clears owned units/services/commands.
#[derive(Clone)]
pub struct RuntimeModuleBytecode {
    pub name: String,
    pub packages: Vec<String>,
    pub requires: Vec<ServiceRequirement>,
    pub autoload: Vec<AutoloadTrigger>,
    /// (unit_name, unit) available in the module bytecode table while loaded.
    pub units: Vec<(String, Rc<rtcl_parser::ByteCode>)>,
    /// Unit names executed in order on install.
    pub init: Vec<String>,
    /// Unit names executed in order on uninstall (usually namespace cleanup).
    pub uninstall: Vec<String>,
}

#[derive(Clone)]
struct ServiceEntry {
    descriptor: ServiceDescriptor,
    handler: ServiceHandler,
    /// Module that registered this service while loading (`None` = host).
    owner: Option<String>,
}

/// Service whose implementation is a module ByteCode unit (no Rust closure).
#[derive(Clone)]
struct StaticServiceEntry {
    descriptor: ServiceDescriptor,
    unit: String,
    owner: Option<String>,
}

#[derive(Clone)]
struct BytecodeUnitEntry {
    owner: Option<String>,
    unit: Rc<rtcl_parser::ByteCode>,
}

/// Module-owned read-only data table.  Core looks up a key and never
/// executes module code, so pure mappings need no Rust callback/service.
#[derive(Clone)]
struct ModuleTableEntry {
    owner: Option<String>,
    values: Rc<BTreeMap<(String, String), String>>,
}

#[derive(Clone)]
struct QueryServiceEntry {
    descriptor: ServiceDescriptor,
    handler: QueryServiceHandler,
    /// Module that registered this service while loading (`None` = host).
    owner: Option<String>,
}

#[derive(Clone)]
struct RegisteredEmitter {
    ext_id: u16,
    owner: Option<String>,
    guard: Option<fn(&Interp, &str) -> bool>,
}

#[derive(Clone)]
struct PrefixEmitter {
    prefix: String,
    ext_id: u16,
    owner: Option<String>,
    guard: fn(&Interp, &str) -> bool,
}

#[derive(Default)]
pub struct RuntimeModuleState {
    modules: Rc<FxHashedMap<String, RuntimeModuleDef>>,
    loaded: FxHashedMap<String, ()>,
    services: Rc<FxHashedMap<String, ServiceEntry>>,
    /// Services implemented by module ByteCode units (no Rust closure).
    static_services: Rc<FxHashedMap<String, StaticServiceEntry>>,
    /// Read-only query services (`&Interp` handlers for `&self` callers).
    query_services: Rc<FxHashedMap<String, QueryServiceEntry>>,
    /// Opaque virtual-command tokens → builtin dispatch functions (no Tcl
    /// command-table entry; owner cleaned on module unload).
    virtual_commands: Rc<FxHashedMap<String, (Option<String>, CommandFunc)>>,
    /// Module-owned bytecode units (unit name → Rc<ByteCode>; owner cleaned
    /// on unload).  Generic module bytecode-package payload table.
    bytecode_units: Rc<FxHashedMap<String, BytecodeUnitEntry>>,
    /// Module-owned read-only lookup tables (pure data mappings).
    module_tables: Rc<FxHashedMap<String, ModuleTableEntry>>,
    /// Module currently executing `install` (assigns hook/service ownership).
    loading: Option<String>,
    /// Module currently executing `uninstall` (host-module teardown).
    unloading: Option<String>,
    /// Commands registered through `Interp::register_command*` while this
    /// module was loading (auto-removed on unload/rollback).
    module_commands: FxHashedMap<String, Vec<String>>,
    /// Command-table backend definitions/installed wrappers (JS/wasm modules).
    command_modules: FxHashedMap<String, CommandModuleEntry>,
    /// Bytecode-only module payloads (registered, loaded on demand).
    bytecode_modules: Rc<FxHashedMap<String, Rc<RuntimeModuleBytecode>>>,
    /// 通用扩展命令表（S0：ext_id -> (owner module, 字节码/服务表项)）。
    ext_registry: Rc<FxHashedMap<u16, (Option<String>, ExtRegistryEntry)>>,
    /// 编译期扩展命令 emitter 表（name -> entry：ext_id/owner/可选解析守卫）。
    command_emitters: Rc<FxHashedMap<String, RegisteredEmitter>>,
    /// 前缀 emitter 规则（命名空间整族命令：前缀 -> ext_id/owner/guard），
    /// 启动期 O(1) 注册，查询按记录数线性判定。
    prefix_emitters: Rc<Vec<PrefixEmitter>>,
}

impl RuntimeModuleState {
    pub(crate) fn clone_for_child(&self) -> Self {
        Self {
            modules: Rc::clone(&self.modules),
            loaded: FxHashedMap::default(),
            services: Rc::clone(&self.services),
            static_services: Rc::clone(&self.static_services),
            query_services: Rc::clone(&self.query_services),
            virtual_commands: Rc::clone(&self.virtual_commands),
            bytecode_units: Rc::clone(&self.bytecode_units),
            module_tables: Rc::clone(&self.module_tables),
            ext_registry: Rc::clone(&self.ext_registry),
            command_emitters: Rc::clone(&self.command_emitters),
            prefix_emitters: Rc::clone(&self.prefix_emitters),
            loading: None,
            unloading: None,
            module_commands: FxHashedMap::default(),
            bytecode_modules: Rc::clone(&self.bytecode_modules),
            command_modules: self
                .command_modules
                .iter()
                .map(|(k, v)| {
                    (
                        k.clone(),
                        CommandModuleEntry {
                            commands: Rc::clone(&v.commands),
                            installed: Vec::new(),
                        },
                    )
                })
                .collect(),
        }
    }

    pub(crate) fn loading_module(&self) -> Option<String> {
        self.loading.clone()
    }

    fn operating_module(&self) -> Option<String> {
        self.loading.clone().or_else(|| self.unloading.clone())
    }

    fn command_def(&self, name: &str) -> Option<Vec<(String, Vec<String>)>> {
        self.command_modules
            .get(name)
            .map(|e| (*e.commands).clone())
    }

    fn set_command_installed(&mut self, name: &str, installed: Vec<String>) {
        if let Some(entry) = self.command_modules.get_mut(name) {
            entry.installed = installed;
        }
    }

    fn take_command_installed(&mut self, name: &str) -> Vec<String> {
        self.command_modules
            .get_mut(name)
            .map(|e| std::mem::take(&mut e.installed))
            .unwrap_or_default()
    }

    fn command_installed(&self, name: &str) -> Vec<String> {
        self.command_modules
            .get(name)
            .map(|e| e.installed.clone())
            .unwrap_or_default()
    }

    fn command_internal_commands(&self, name: &str) -> Vec<String> {
        self.command_modules
            .get(name)
            .map(|e| {
                e.commands
                    .iter()
                    .filter_map(|(_, words)| {
                        words
                            .first()
                            .is_some_and(|w| w == "_js_dispatch")
                            .then(|| words.get(2).cloned())
                            .flatten()
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn resolve_module_name(&self, arg: &str) -> Option<String> {
        let bare = arg.trim_start_matches("::");
        if self.modules.contains_key(bare) {
            return Some(bare.to_string());
        }
        let stem = arg.rsplit('/').next().unwrap_or(arg);
        let stem = [".so", ".dll", ".wasm", ".dylib"]
            .iter()
            .find_map(|suf| stem.strip_suffix(suf))
            .unwrap_or(stem)
            .trim_start_matches("::");
        self.modules.contains_key(stem).then(|| stem.to_string())
    }

    /// Record a command registered via the public external-command API while
    /// a runtime module is loading.
    pub fn note_command(&mut self, name: &str) {
        if let Some(module) = self.loading.clone() {
            let list = self.module_commands.entry(module).or_default();
            if !list.iter().any(|k| k == name) {
                list.push(name.to_string());
            }
        }
    }

    pub(crate) fn take_commands(&mut self, name: &str) -> Vec<String> {
        self.module_commands.remove(name).unwrap_or_default()
    }

    fn cleanup_module(&mut self, name: &str) {
        self.loaded.remove(name);
        self.module_commands.remove(name);
        if let Some(entry) = self.command_modules.get_mut(name) {
            entry.installed.clear();
        }
        let owned_services: Vec<String> = self
            .services
            .iter()
            .filter(|(_, e)| e.owner.as_deref() == Some(name))
            .map(|(k, _)| k.clone())
            .collect();
        for svc in owned_services {
            Rc::make_mut(&mut self.services).remove(&svc);
        }
        let owned_static: Vec<String> = self
            .static_services
            .iter()
            .filter(|(_, e)| e.owner.as_deref() == Some(name))
            .map(|(k, _)| k.clone())
            .collect();
        for svc in owned_static {
            Rc::make_mut(&mut self.static_services).remove(&svc);
        }
        let owned_queries: Vec<String> = self
            .query_services
            .iter()
            .filter(|(_, e)| e.owner.as_deref() == Some(name))
            .map(|(k, _)| k.clone())
            .collect();
        for svc in owned_queries {
            Rc::make_mut(&mut self.query_services).remove(&svc);
        }
        let owned_virtual: Vec<String> = self
            .virtual_commands
            .iter()
            .filter(|(_, (owner, _))| owner.as_deref() == Some(name))
            .map(|(k, _)| k.clone())
            .collect();
        for tok in owned_virtual {
            Rc::make_mut(&mut self.virtual_commands).remove(&tok);
        }
        let owned_units: Vec<String> = self
            .bytecode_units
            .iter()
            .filter(|(_, e)| e.owner.as_deref() == Some(name))
            .map(|(k, _)| k.clone())
            .collect();
        for u in owned_units {
            Rc::make_mut(&mut self.bytecode_units).remove(&u);
        }
        let owned_tables: Vec<String> = self
            .module_tables
            .iter()
            .filter(|(_, e)| e.owner.as_deref() == Some(name))
            .map(|(k, _)| k.clone())
            .collect();
        for table in owned_tables {
            Rc::make_mut(&mut self.module_tables).remove(&table);
        }
        let owned_ext: Vec<u16> = self
            .ext_registry
            .iter()
            .filter(|(_, (owner, _))| owner.as_deref() == Some(name))
            .map(|(id, _)| *id)
            .collect();
        for id in owned_ext {
            Rc::make_mut(&mut self.ext_registry).remove(&id);
        }
        let owned_emitters: Vec<String> = self
            .command_emitters
            .iter()
            .filter(|(_, e)| e.owner.as_deref() == Some(name))
            .map(|(n, _)| n.clone())
            .collect();
        for n in owned_emitters {
            Rc::make_mut(&mut self.command_emitters).remove(&n);
        }
        Rc::make_mut(&mut self.prefix_emitters).retain(|e| e.owner.as_deref() != Some(name));
        if self.loading.as_deref() == Some(name) {
            self.loading = None;
        }
        if self.unloading.as_deref() == Some(name) {
            self.unloading = None;
        }
    }

    fn dependent_on(&self, module: &str) -> Option<(String, String)> {
        for dep in self.loaded.keys() {
            if dep == module {
                continue;
            }
            let Some(def) = self.modules.get(dep) else {
                continue;
            };
            for req in &def.requires {
                if self
                    .services
                    .get(&req.name)
                    .is_some_and(|e| e.owner.as_deref() == Some(module))
                {
                    return Some((dep.clone(), req.name.clone()));
                }
            }
        }
        None
    }

    pub fn register_module(&mut self, def: RuntimeModuleDef) {
        Rc::make_mut(&mut self.modules).insert(def.name.clone(), def);
    }

    pub fn register_bytecode_module(&mut self, def: RuntimeModuleBytecode) {
        let bare = def.name.trim_start_matches("::").to_string();
        let payload = Rc::new(RuntimeModuleBytecode {
            name: bare.clone(),
            ..def
        });
        let module_def = RuntimeModuleDef {
            name: bare.clone(),
            packages: payload.packages.clone(),
            requires: payload.requires.clone(),
            autoload: payload.autoload.clone(),
            install: bytecode_module_install,
            uninstall: Some(bytecode_module_uninstall),
        };
        Rc::make_mut(&mut self.bytecode_modules).insert(bare, payload);
        Rc::make_mut(&mut self.modules).insert(module_def.name.clone(), module_def);
    }

    pub fn bytecode_module(&self, name: &str) -> Option<Rc<RuntimeModuleBytecode>> {
        self.bytecode_modules.get(name).cloned()
    }

    pub fn module_defs(&self) -> Vec<RuntimeModuleDef> {
        self.modules.values().cloned().collect()
    }

    pub fn loaded_names(&self) -> Vec<String> {
        self.loaded.keys().cloned().collect()
    }

    pub fn is_loaded(&self, name: &str) -> bool {
        self.loaded.contains_key(name)
    }

    pub fn register_service(&mut self, desc: ServiceDescriptor, handler: ServiceHandler) {
        Rc::make_mut(&mut self.services).insert(
            desc.name.clone(),
            ServiceEntry {
                descriptor: desc,
                handler,
                owner: self.loading.clone(),
            },
        );
    }

    pub fn unregister_service(&mut self, name: &str) -> bool {
        let removed = Rc::make_mut(&mut self.services).remove(name).is_some();
        let removed_static = Rc::make_mut(&mut self.static_services)
            .remove(name)
            .is_some();
        removed || removed_static
    }

    pub fn register_static_service(&mut self, desc: ServiceDescriptor, unit: &str) {
        Rc::make_mut(&mut self.static_services).insert(
            desc.name.clone(),
            StaticServiceEntry {
                descriptor: desc,
                unit: unit.to_string(),
                owner: self.loading.clone(),
            },
        );
    }

    pub fn static_service_unit(&self, name: &str) -> Option<String> {
        self.static_services.get(name).map(|e| e.unit.clone())
    }

    pub fn register_query_service(
        &mut self,
        desc: ServiceDescriptor,
        handler: QueryServiceHandler,
    ) {
        Rc::make_mut(&mut self.query_services).insert(
            desc.name.clone(),
            QueryServiceEntry {
                descriptor: desc,
                handler,
                owner: self.loading.clone(),
            },
        );
    }

    pub fn unregister_query_service(&mut self, name: &str) -> bool {
        Rc::make_mut(&mut self.query_services)
            .remove(name)
            .is_some()
    }

    pub fn query_service_handler(&self, name: &str) -> Option<QueryServiceHandler> {
        self.query_services.get(name).map(|e| Rc::clone(&e.handler))
    }

    pub fn register_virtual_command(&mut self, token: &str, func: CommandFunc) {
        Rc::make_mut(&mut self.virtual_commands)
            .insert(token.to_string(), (self.loading.clone(), func));
    }

    pub fn virtual_command(&self, token: &str) -> Option<CommandFunc> {
        self.virtual_commands.get(token).map(|(_, f)| *f)
    }

    pub fn register_bytecode_unit(&mut self, name: &str, unit: Rc<rtcl_parser::ByteCode>) {
        Rc::make_mut(&mut self.bytecode_units).insert(
            name.to_string(),
            BytecodeUnitEntry {
                owner: self.loading.clone(),
                unit,
            },
        );
    }

    pub fn bytecode_unit(&self, name: &str) -> Option<Rc<rtcl_parser::ByteCode>> {
        self.bytecode_units.get(name).map(|e| Rc::clone(&e.unit))
    }

    pub fn bytecode_unit_names(&self) -> Vec<String> {
        self.bytecode_units.keys().cloned().collect()
    }

    pub fn register_table(&mut self, name: &str, values: BTreeMap<(String, String), String>) {
        Rc::make_mut(&mut self.module_tables).insert(
            name.to_string(),
            ModuleTableEntry {
                owner: self.loading.clone(),
                values: Rc::new(values),
            },
        );
    }

    pub fn table_value(&self, name: &str, first: &str, second: &str) -> Option<String> {
        self.module_tables
            .get(name)?
            .values
            .get(&(first.to_string(), second.to_string()))
            .cloned()
    }

    pub fn table_insert(&mut self, name: &str, key: (String, String), value: String) {
        if let Some(entry) = Rc::make_mut(&mut self.module_tables).get_mut(name) {
            Rc::make_mut(&mut entry.values).insert(key, value);
        } else {
            let mut values = BTreeMap::new();
            values.insert(key, value);
            Rc::make_mut(&mut self.module_tables).insert(
                name.to_string(),
                ModuleTableEntry {
                    owner: self.loading.clone(),
                    values: Rc::new(values),
                },
            );
        }
    }

    pub fn table_remove(&mut self, name: &str, key: &(String, String)) {
        if let Some(entry) = Rc::make_mut(&mut self.module_tables).get_mut(name) {
            Rc::make_mut(&mut entry.values).remove(key);
        }
    }

    pub fn query_service_descriptors(&self) -> Vec<ServiceDescriptor> {
        self.query_services
            .values()
            .map(|e| e.descriptor.clone())
            .collect()
    }

    /// 登记/替换扩展命令表项（owner = 当前 loading 模块）。
    pub fn register_ext(&mut self, ext_id: u16, entry: ExtRegistryEntry) {
        Rc::make_mut(&mut self.ext_registry).insert(ext_id, (self.loading.clone(), entry));
    }

    /// 分配一个空闲的扩展命令 id 并登记（owner = 当前 loading 模块）。
    pub fn alloc_ext(&mut self, entry: ExtRegistryEntry) -> Option<u16> {
        for id in 1..=u16::MAX {
            if !self.ext_registry.contains_key(&id) {
                Rc::make_mut(&mut self.ext_registry).insert(id, (self.loading.clone(), entry));
                return Some(id);
            }
        }
        None
    }

    /// 撤销扩展命令表项。
    pub fn unregister_ext(&mut self, ext_id: u16) -> Option<ExtRegistryEntry> {
        Rc::make_mut(&mut self.ext_registry)
            .remove(&ext_id)
            .map(|(_, e)| e)
    }

    /// 查询扩展命令表项（克隆 Rc；不存在 = None）。
    pub fn ext_entry(&self, ext_id: u16) -> Option<ExtRegistryEntry> {
        self.ext_registry.get(&ext_id).map(|(_, e)| e.clone())
    }

    /// 登记/替换编译期命令 emitter（owner = 当前 loading 模块）。
    pub fn register_command_emitter(&mut self, name: &str, ext_id: u16) {
        self.put_command_emitter(name, ext_id, self.loading.clone(), None);
    }

    /// 登记带解析守卫的 emitter（owner = 指定模块；不 bump epoch）。
    pub fn register_command_emitter_guarded(
        &mut self,
        module: &str,
        name: &str,
        ext_id: u16,
        guard: fn(&Interp, &str) -> bool,
    ) {
        self.put_command_emitter(name, ext_id, Some(module.to_string()), Some(guard));
    }

    fn put_command_emitter(
        &mut self,
        name: &str,
        ext_id: u16,
        owner: Option<String>,
        guard: Option<fn(&Interp, &str) -> bool>,
    ) {
        Rc::make_mut(&mut self.command_emitters).insert(
            name.to_string(),
            RegisteredEmitter {
                ext_id,
                owner,
                guard,
            },
        );
    }

    /// 移除编译期命令 emitter。
    pub fn unregister_command_emitter(&mut self, name: &str) -> bool {
        Rc::make_mut(&mut self.command_emitters)
            .remove(name)
            .is_some()
    }

    /// 登记整族前缀 emitter 规则（模块拥有；卸载清表）。
    pub fn register_command_emitter_prefix(
        &mut self,
        module: &str,
        prefix: &str,
        ext_id: u16,
        guard: fn(&Interp, &str) -> bool,
    ) {
        let emitters = Rc::make_mut(&mut self.prefix_emitters);
        if let Some(e) = emitters.iter_mut().find(|e| e.prefix == prefix) {
            e.ext_id = ext_id;
            e.owner = Some(module.to_string());
            e.guard = guard;
            return;
        }
        emitters.push(PrefixEmitter {
            prefix: prefix.to_string(),
            ext_id,
            owner: Some(module.to_string()),
            guard,
        });
    }

    /// 编译期 emitter 查询：精确名字表优先，再按前缀规则；O(1)+规则数。
    pub fn lookup_command_emitter(&self, interp: &Interp, name: &str) -> Option<u16> {
        if let Some(e) = self.command_emitters.get(name) {
            return match e.guard {
                Some(guard) if !guard(interp, name) => None,
                _ => Some(e.ext_id),
            };
        }
        self.prefix_emitters.iter().find_map(|e| {
            (name.starts_with(&e.prefix) && (e.guard)(interp, name)).then_some(e.ext_id)
        })
    }

    /// 当前编译期命令 emitter 表（经守卫过滤；测试/诊断用快照）。
    pub fn resolve_command_emitters(&self, interp: &Interp) -> Vec<CommandEmitter> {
        self.command_emitters
            .iter()
            .filter(|(name, e)| match e.guard {
                Some(guard) => guard(interp, name),
                None => true,
            })
            .map(|(name, e)| CommandEmitter {
                name: name.clone(),
                ext_id: e.ext_id,
            })
            .collect()
    }

    pub fn service_descriptors(&self) -> Vec<ServiceDescriptor> {
        self.services
            .values()
            .map(|e| e.descriptor.clone())
            .chain(self.static_services.values().map(|e| e.descriptor.clone()))
            .collect()
    }

    pub fn check_requirement(&self, req: &ServiceRequirement) -> std::result::Result<(), String> {
        let descriptor = self
            .services
            .get(&req.name)
            .map(|e| &e.descriptor)
            .or_else(|| self.static_services.get(&req.name).map(|e| &e.descriptor));
        let Some(descriptor) = descriptor else {
            return Err(format!(
                "required dynamic service \"{}\" is not registered",
                req.name
            ));
        };
        if descriptor.abi_version < req.min_abi {
            return Err(format!(
                "dynamic service \"{}\" ABI {} < required {}",
                req.name, descriptor.abi_version, req.min_abi
            ));
        }
        Ok(())
    }

    pub fn service_handler(&self, name: &str) -> Option<ServiceHandler> {
        self.services.get(name).map(|e| Rc::clone(&e.handler))
    }

    /// Find an unloaded runtime module that declares `pkg` in its package list.
    pub fn package_provider(&self, pkg: &str) -> Option<String> {
        self.modules
            .values()
            .find(|d| {
                !self.loaded.contains_key(&d.name)
                    && (d.name == pkg || d.packages.iter().any(|p| p == pkg))
            })
            .map(|d| d.name.clone())
    }

    pub fn command_autoload_target(&self, name: &str) -> Option<String> {
        if self.loading.is_some() {
            return None;
        }
        let canonical = name.trim_start_matches("::");
        for (module, def) in self.modules.iter() {
            if self.loaded.contains_key(module) {
                continue;
            }
            for trigger in &def.autoload {
                if let AutoloadTrigger::CommandPrefix(prefix) = trigger {
                    let p = prefix.trim_start_matches("::");
                    if !p.is_empty() && canonical.starts_with(p) {
                        return Some(module.clone());
                    }
                }
            }
        }
        None
    }

    pub fn info_autoload_target(&self, subcommand: &str) -> Option<String> {
        if self.loading.is_some() {
            return None;
        }
        for (module, def) in self.modules.iter() {
            if self.loaded.contains_key(module) {
                continue;
            }
            if def.autoload.iter().any(
                |trigger| matches!(trigger, AutoloadTrigger::InfoSubcommand(s) if s == subcommand),
            ) {
                return Some(module.clone());
            }
        }
        None
    }

    /// 已登记 NamespacePrefix 触发器的模块中，路径落入其命名空间的模块。
    /// `abs_name` 可为确切命名空间（`::oo`）、后代（`::oo::Obj1`）、
    /// 命令/变量全名（`::oo::class`）或带模式的限定名（`::oo::*`）。
    pub fn namespace_autoload_target(&self, abs_name: &str) -> Option<String> {
        if self.loading.is_some() {
            return None;
        }
        for (module, def) in self.modules.iter() {
            if self.loaded.contains_key(module) {
                continue;
            }
            for trigger in &def.autoload {
                if let AutoloadTrigger::NamespacePrefix(prefix) = trigger {
                    let p = prefix.trim_end_matches("::");
                    if abs_name == p
                        || abs_name.starts_with(&format!("{p}::"))
                        || abs_name.starts_with(&format!("{p}*"))
                    {
                        return Some(module.clone());
                    }
                    // 变量/命令形 `::oo` 前缀后直接接 '*' 的宽松形已覆盖；
                    // 相对形需调用方先归一化到绝对路径。
                }
            }
        }
        None
    }

    /// 任意声明了 InfoSubcommand 触发器且尚未装载的模块（info 未知/
    /// 歧义子命令错误清单需含模块贡献词——class/object 等）。
    pub fn info_subcommand_autoload_target(&self) -> Option<String> {
        if self.loading.is_some() {
            return None;
        }
        for (module, def) in self.modules.iter() {
            if self.loaded.contains_key(module) {
                continue;
            }
            if def
                .autoload
                .iter()
                .any(|trigger| matches!(trigger, AutoloadTrigger::InfoSubcommand(_)))
            {
                return Some(module.clone());
            }
        }
        None
    }

    /// package 查询面（names/present/ifneeded/...）需先装载的模块。
    pub fn package_query_autoload_target(&self) -> Option<String> {
        if self.loading.is_some() {
            return None;
        }
        for (module, def) in self.modules.iter() {
            if self.loaded.contains_key(module) {
                continue;
            }
            if def
                .autoload
                .iter()
                .any(|trigger| matches!(trigger, AutoloadTrigger::PackageQuery))
            {
                return Some(module.clone());
            }
        }
        None
    }

    pub fn service_capabilities(&self, name: &str) -> Option<Vec<String>> {
        self.services
            .get(name)
            .map(|e| e.descriptor.capabilities.clone())
            .or_else(|| {
                self.static_services
                    .get(name)
                    .map(|e| e.descriptor.capabilities.clone())
            })
    }
}

pub(crate) fn bytecode_module_install(interp: &mut Interp) -> std::result::Result<(), String> {
    let Some(module) = interp.runtime_modules.loading_module() else {
        return Err("bytecode module install outside module loading".to_string());
    };
    let Some(payload) = interp.runtime_modules.bytecode_module(&module) else {
        return Err(format!(
            "runtime module \"{module}\" has no bytecode payload"
        ));
    };
    for (name, unit) in &payload.units {
        interp.register_module_bytecode_unit(name, Rc::clone(unit));
    }
    for unit_name in &payload.init {
        match interp.eval_module_bytecode_unit(unit_name) {
            Some(Ok(_)) => {}
            Some(Err(e)) => {
                return Err(format!(
                    "bytecode module \"{module}\" init unit \"{unit_name}\" failed: {e}"
                ))
            }
            None => {
                return Err(format!(
                    "bytecode module \"{module}\" missing init unit \"{unit_name}\""
                ))
            }
        }
    }
    Ok(())
}

pub(crate) fn bytecode_module_uninstall(interp: &mut Interp) {
    let Some(module) = interp.runtime_modules.operating_module() else {
        return;
    };
    let Some(payload) = interp.runtime_modules.bytecode_module(&module) else {
        return;
    };
    for unit_name in &payload.uninstall {
        let _ = interp.eval_module_bytecode_unit(unit_name);
    }
}

fn command_module_install(interp: &mut Interp) -> std::result::Result<(), String> {
    let Some(module) = interp.runtime_modules.loading_module() else {
        return Err("command module install outside module loading".to_string());
    };
    let Some(commands) = interp.runtime_modules.command_def(&module) else {
        return Err(format!("runtime module \"{module}\" has no command table"));
    };
    let mut installed: Vec<String> = Vec::new();
    for (cmd, words) in &commands {
        let full: String = if cmd.starts_with("::") {
            cmd.clone()
        } else {
            format!("::{cmd}")
        };
        if let Some((parent, _)) = full.rsplit_once("::") {
            if !parent.is_empty() && parent != "::" {
                interp.ensure_ns_path(parent);
            }
        }
        let mut parts: Vec<String> = words.iter().map(|w| crate::value::tcl_quote(w)).collect();
        parts.push("{*}$args".to_string());
        if let Err(e) = interp.eval(&format!(
            "proc {} {{args}} {{ {} }}",
            crate::value::tcl_quote(&full),
            parts.join(" ")
        )) {
            for key in &installed {
                let _ = interp.eval(&format!("rename {} \"\"", crate::value::tcl_quote(key)));
            }
            return Err(e.to_string());
        }
        installed.push(full);
    }
    interp
        .runtime_modules
        .set_command_installed(&module, installed);
    Ok(())
}

fn command_module_uninstall(interp: &mut Interp) {
    let Some(module) = interp.runtime_modules.operating_module() else {
        return;
    };
    let installed = interp.runtime_modules.take_command_installed(&module);
    for key in installed {
        let _ = interp.eval(&format!("rename {} \"\"", crate::value::tcl_quote(&key)));
    }
}

impl Interp {
    fn remove_tracked_module_commands(&mut self, name: &str) {
        let commands = self.runtime_modules.take_commands(name);
        if commands.is_empty() {
            return;
        }
        for key in commands {
            let removed = self.cmd.builtin_remove(&key).is_some()
                || self.cmd.object_remove(&key).is_some()
                || self.cmd.proc_remove(&key).is_some()
                || self.cmd.ensemble_remove(&key).is_some()
                || self.cmd.alias_remove(&key).is_some();
            self.cmd_category_remove(&key);
            self.cmd_meta_remove(&key);
            if removed {
                self.note_delete_command(&key);
            }
        }
        self.invalidate(crate::interp::InvalidationReason::TableMutated);
    }

    /// Register (or replace) a runtime module. Native modules pass a
    /// [`RuntimeModuleDef`] (install/uninstall hooks); host-provided modules
    /// pass [`RuntimeModuleCommands`] (command table backend). Both live in
    /// the same runtime-module registry and lifecycle.
    pub fn register_runtime_module<M: Into<RuntimeModuleRegistration>>(&mut self, module: M) {
        match module.into() {
            RuntimeModuleRegistration::Def(def) => {
                self.runtime_modules.register_module(def);
            }
            RuntimeModuleRegistration::Commands(def) => {
                self.register_command_module(def);
            }
            RuntimeModuleRegistration::Bytecode(def) => {
                self.runtime_modules.register_bytecode_module(def);
            }
        }
    }

    fn register_command_module(&mut self, def: RuntimeModuleCommands) {
        let bare = def.name.trim_start_matches("::").to_string();
        if self.runtime_module_loaded(&bare) {
            let _ = self.unload_runtime_module(&bare);
        }
        self.runtime_modules.command_modules.insert(
            bare.clone(),
            CommandModuleEntry {
                commands: Rc::new(def.commands),
                installed: Vec::new(),
            },
        );
        self.runtime_modules.register_module(RuntimeModuleDef {
            name: bare,
            packages: Vec::new(),
            requires: Vec::new(),
            autoload: Vec::new(),
            install: command_module_install,
            uninstall: Some(command_module_uninstall),
        });
    }

    /// Remove a runtime module definition (unloading it first if loaded).
    pub fn unregister_runtime_module(&mut self, name: &str) -> bool {
        let bare = name.trim_start_matches("::").to_string();
        let existed = self.runtime_modules.modules.contains_key(&bare)
            || self.runtime_modules.command_modules.contains_key(&bare);
        if !existed {
            return false;
        }
        if self.runtime_module_loaded(&bare) && self.unload_runtime_module(&bare).is_err() {
            return false;
        }
        Rc::make_mut(&mut self.runtime_modules.modules).remove(&bare);
        self.runtime_modules.command_modules.remove(&bare);
        Rc::make_mut(&mut self.runtime_modules.bytecode_modules).remove(&bare);
        true
    }

    /// Resolve an exact module name or a file-style path stem (`/x/myext.wasm`
    /// → `myext`) against the single runtime-module registry.
    pub fn resolve_runtime_module_name(&self, arg: &str) -> Option<String> {
        self.runtime_modules.resolve_module_name(arg)
    }

    pub fn runtime_module_installed_commands(&self, name: &str) -> Vec<String> {
        self.runtime_modules
            .command_installed(name.trim_start_matches("::"))
    }

    pub fn runtime_module_internal_commands(&self, name: &str) -> Vec<String> {
        self.runtime_modules
            .command_internal_commands(name.trim_start_matches("::"))
    }

    /// Load a registered runtime module on demand. Requirements are checked
    /// first; install failure rolls back via `uninstall` if provided and
    /// removes any hooks/services/state the module registered during install.
    pub fn load_runtime_module(&mut self, name: &str) -> std::result::Result<bool, String> {
        let bare = name.trim_start_matches("::");
        if self.runtime_modules.is_loaded(bare) {
            return Ok(true);
        }
        if let Some(active) = &self.runtime_modules.loading {
            return Err(format!(
                "cannot load runtime module \"{bare}\" while \"{active}\" is loading"
            ));
        }
        let def = if let Some(def) = self.runtime_modules.modules.get(bare).cloned() {
            def
        } else if super::builtin_bytecode_modules::ensure_registered(self, bare) {
            match self.runtime_modules.modules.get(bare).cloned() {
                Some(def) => def,
                None => return Err(format!("runtime module \"{}\" is not registered", name)),
            }
        } else {
            return Err(format!("runtime module \"{}\" is not registered", name));
        };
        for req in &def.requires {
            self.runtime_modules.check_requirement(req)?;
        }
        self.runtime_modules.loading = Some(bare.to_string());
        let result = (def.install)(self);
        if self.runtime_modules.loading.as_deref() == Some(bare) {
            self.runtime_modules.loading = None;
        }
        if let Err(e) = result {
            self.runtime_modules.unloading = Some(bare.to_string());
            if let Some(un) = def.uninstall {
                un(self);
            }
            self.runtime_modules.unloading = None;
            self.remove_tracked_module_commands(bare);
            self.runtime_modules.cleanup_module(bare);
            self.module_states.remove(bare);
            return Err(e);
        }
        self.runtime_modules.loaded.insert(bare.to_string(), ());
        Ok(true)
    }

    /// Unload a loaded runtime module after checking that no other loaded
    /// module still requires a dynamic service it owns.
    pub fn unload_runtime_module(&mut self, name: &str) -> std::result::Result<bool, String> {
        let bare = name.trim_start_matches("::");
        if !self.runtime_modules.is_loaded(bare) {
            return Ok(false);
        }
        if let Some((dependent, service)) = self.runtime_modules.dependent_on(bare) {
            return Err(format!(
                "runtime module \"{bare}\" is required by loaded module \"{dependent}\" (service \"{service}\")"
            ));
        }
        self.runtime_modules.unloading = Some(bare.to_string());
        if let Some(un) = self
            .runtime_modules
            .modules
            .get(bare)
            .and_then(|d| d.uninstall)
        {
            un(self);
        }
        self.runtime_modules.unloading = None;
        self.remove_tracked_module_commands(bare);
        self.runtime_modules.cleanup_module(bare);
        self.module_states.remove(bare);
        Ok(true)
    }

    /// Load a module whose generic lazy trigger matches `name` (if any).
    pub fn try_autoload_command(&mut self, name: &str) -> std::result::Result<bool, String> {
        let Some(module) = self.runtime_modules.command_autoload_target(name) else {
            return Ok(false);
        };
        self.load_runtime_module(&module)
    }

    /// Load a module whose generic lazy trigger matches an info subcommand.
    pub fn try_autoload_info_subcommand(
        &mut self,
        subcommand: &str,
    ) -> std::result::Result<bool, String> {
        let Some(module) = self.runtime_modules.info_autoload_target(subcommand) else {
            return Ok(false);
        };
        self.load_runtime_module(&module)
    }

    pub fn runtime_module_loaded(&self, name: &str) -> bool {
        self.runtime_modules
            .is_loaded(name.trim_start_matches("::"))
    }

    /// Generic helper for package system: load a registered module that
    /// declares `pkg` in its `packages` list, if not loaded yet.
    pub fn ensure_package_module(&mut self, pkg: &str) -> std::result::Result<bool, String> {
        let Some(module) = self.runtime_modules.package_provider(pkg) else {
            return Ok(false);
        };
        self.load_runtime_module(&module)
    }

    pub fn runtime_module_names(&self) -> Vec<String> {
        self.runtime_modules.modules.keys().cloned().collect()
    }

    pub fn loaded_runtime_modules(&self) -> Vec<String> {
        self.runtime_modules.loaded_names()
    }

    pub fn register_dynamic_service(
        &mut self,
        descriptor: ServiceDescriptor,
        handler: ServiceHandler,
    ) {
        self.runtime_modules.register_service(descriptor, handler);
    }

    pub fn unregister_dynamic_service(&mut self, name: &str) -> bool {
        self.runtime_modules.unregister_service(name)
    }

    /// Register a service implemented by a module ByteCode unit (no closure).
    pub fn register_module_bytecode_service(
        &mut self,
        descriptor: ServiceDescriptor,
        unit_name: &str,
    ) {
        self.runtime_modules
            .register_static_service(descriptor, unit_name);
    }

    /// Register a read-only dynamic query service (`&Interp` handler).
    pub fn register_dynamic_query_service(
        &mut self,
        descriptor: ServiceDescriptor,
        handler: QueryServiceHandler,
    ) {
        self.runtime_modules
            .register_query_service(descriptor, handler);
    }

    pub fn unregister_dynamic_query_service(&mut self, name: &str) -> bool {
        self.runtime_modules.unregister_query_service(name)
    }

    pub fn has_dynamic_query_service(&self, name: &str) -> bool {
        self.runtime_modules.query_service_handler(name).is_some()
    }

    /// Register a module-owned bytecode unit (owner = loading module).
    pub fn register_module_bytecode_unit(&mut self, name: &str, unit: Rc<rtcl_parser::ByteCode>) {
        self.runtime_modules.register_bytecode_unit(name, unit);
    }

    pub fn module_bytecode_unit(&self, name: &str) -> Option<Rc<rtcl_parser::ByteCode>> {
        self.runtime_modules.bytecode_unit(name)
    }

    pub fn module_bytecode_unit_names(&self) -> Vec<String> {
        self.runtime_modules.bytecode_unit_names()
    }

    /// Execute a registered module bytecode unit on the same VM.
    pub fn eval_module_bytecode_unit(&mut self, name: &str) -> Option<Result<Value>> {
        let unit = self.runtime_modules.bytecode_unit(name)?;
        Some(crate::interp::vm_exec::exec_bytecode(self, &unit))
    }

    fn restore_module_registers(&mut self, regs: &[(&'static str, Option<Value>)]) {
        for (name, previous) in regs {
            match previous {
                Some(v) => {
                    let _ = self.set_var(name, v.clone());
                }
                None => {
                    let _ = self.unset_var(name);
                }
            }
        }
    }

    /// Execute a module bytecode unit with the input register file:
    /// `::rtcl_module_args`, `::rtcl_module_ns`, `::rtcl_module_command`,
    /// and `::rtcl_module_frame_depth`.  The previous register values are
    /// restored on success and on error (the module sees a saved/restored
    /// register window, not interpreter globals).
    pub fn eval_module_bytecode_unit_with_args(
        &mut self,
        name: &str,
        args: &[Value],
        namespace: &str,
    ) -> Option<Result<Value>> {
        let unit = self.runtime_modules.bytecode_unit(name)?;
        const ARGS_REG: &'static str = "::rtcl_module_args";
        const NS_REG: &'static str = "::rtcl_module_ns";
        const CMD_REG: &'static str = "::rtcl_module_command";
        const FRAME_REG: &'static str = "::rtcl_module_frame_depth";
        let previous = [
            (ARGS_REG, self.get_var(ARGS_REG).ok().cloned()),
            (NS_REG, self.get_var(NS_REG).ok().cloned()),
            (CMD_REG, self.get_var(CMD_REG).ok().cloned()),
            (FRAME_REG, self.get_var(FRAME_REG).ok().cloned()),
        ];
        let command = args.first().map(Value::as_str).unwrap_or("");
        let values = [
            (ARGS_REG, Value::from_list(args)),
            (NS_REG, Value::from_str(namespace)),
            (CMD_REG, Value::from_str(command)),
            (FRAME_REG, Value::from_int(self.frames.len() as i64)),
        ];
        for (reg, value) in values {
            if let Err(e) = self.set_var(reg, value) {
                self.restore_module_registers(&previous);
                return Some(Err(e));
            }
        }
        let out = crate::interp::vm_exec::exec_bytecode(self, &unit);
        self.restore_module_registers(&previous);
        Some(out)
    }

    /// Register a module-owned read-only lookup table (owner = loading module).
    pub fn register_module_table(
        &mut self,
        name: &str,
        values: std::collections::BTreeMap<(String, String), String>,
    ) {
        self.runtime_modules.register_table(name, values);
    }

    /// Look up a value in a module-owned read-only table.
    pub fn module_table_value(&self, name: &str, first: &str, second: &str) -> Option<String> {
        self.runtime_modules.table_value(name, first, second)
    }

    pub fn module_table_insert(&mut self, name: &str, key: (String, String), value: String) {
        self.runtime_modules.table_insert(name, key, value);
    }

    pub fn module_table_remove(&mut self, name: &str, key: &(String, String)) {
        self.runtime_modules.table_remove(name, key);
    }

    /// Register an opaque virtual-command token (no Tcl visible command).
    pub fn register_virtual_command(&mut self, token: &str, func: CommandFunc) {
        self.runtime_modules.register_virtual_command(token, func);
    }

    pub fn virtual_command(&self, token: &str) -> Option<CommandFunc> {
        self.runtime_modules.virtual_command(token)
    }

    pub fn call_dynamic_query_service(&self, name: &str, args: &[Value]) -> Result<Value> {
        let Some(handler) = self.runtime_modules.query_service_handler(name) else {
            return Err(Error::runtime(
                format!("dynamic query service \"{}\" is not registered", name),
                ErrorCode::Generic,
            ));
        };
        handler(self, args)
    }

    /// 登记/替换编译期扩展命令 emitter（name -> ExtCall ext_id）。
    pub fn register_command_emitter(&mut self, name: &str, ext_id: u16) {
        self.runtime_modules.register_command_emitter(name, ext_id);
        self.invalidate(crate::interp::InvalidationReason::Sweep);
    }

    /// 移除编译期扩展命令 emitter。
    pub fn unregister_command_emitter(&mut self, name: &str) -> bool {
        let removed = self.runtime_modules.unregister_command_emitter(name);
        if removed {
            self.invalidate(crate::interp::InvalidationReason::Sweep);
        }
        removed
    }

    /// 登记带解析守卫的 emitter（模块拥有；不 bump epoch；编译期过滤）。
    pub fn register_command_emitter_guarded(
        &mut self,
        module: &str,
        name: &str,
        ext_id: u16,
        guard: fn(&Interp, &str) -> bool,
    ) {
        self.runtime_modules
            .register_command_emitter_guarded(module, name, ext_id, guard);
    }

    /// 登记整族前缀 emitter 规则（模块拥有；卸载清表）。
    pub fn register_command_emitter_prefix(
        &mut self,
        module: &str,
        prefix: &str,
        ext_id: u16,
        guard: fn(&Interp, &str) -> bool,
    ) {
        self.runtime_modules
            .register_command_emitter_prefix(module, prefix, ext_id, guard);
    }

    /// 当前解析有效的编译期扩展命令 emitter 表（测试/诊断快照）。
    pub fn command_emitters(&self) -> Vec<CommandEmitter> {
        self.runtime_modules.resolve_command_emitters(self)
    }

    /// 查询某命令名的解析有效 emitter id（精确表优先，再前缀规则）。
    pub fn command_emitter_for(&self, name: &str) -> Option<u16> {
        self.runtime_modules.lookup_command_emitter(self, name)
    }

    pub fn dynamic_service_descriptors(&self) -> Vec<ServiceDescriptor> {
        self.runtime_modules.service_descriptors()
    }

    pub fn dynamic_service_capabilities(&self, name: &str) -> Option<Vec<String>> {
        self.runtime_modules.service_capabilities(name)
    }

    /// 是否已注册某动态服务（缺失时不报错，走扩展回退）。
    pub fn has_dynamic_service(&self, name: &str) -> bool {
        self.runtime_modules.service_handler(name).is_some()
            || self.runtime_modules.static_service_unit(name).is_some()
    }

    pub fn call_dynamic_service(&mut self, name: &str, args: &[Value]) -> Result<Value> {
        if let Some(handler) = self.runtime_modules.service_handler(name) {
            return handler(self, args);
        }
        if let Some(unit) = self.runtime_modules.static_service_unit(name) {
            if let Some(result) = self.eval_module_bytecode_unit_with_args(&unit, args, "::") {
                return result;
            }
        }
        Err(Error::runtime(
            format!("dynamic service \"{}\" is not registered", name),
            ErrorCode::Generic,
        ))
    }

    /// Store opaque module-owned state in this interpreter.
    pub fn set_module_state<T: 'static>(&mut self, name: &str, state: T) {
        self.module_states.insert(name.to_string(), Box::new(state));
    }

    pub fn module_state<T: 'static>(&self, name: &str) -> Option<&T> {
        self.module_states.get(name)?.downcast_ref::<T>()
    }

    pub fn module_state_mut<T: 'static>(&mut self, name: &str) -> Option<&mut T> {
        self.module_states.get_mut(name)?.downcast_mut::<T>()
    }

    pub fn take_module_state<T: 'static>(&mut self, name: &str) -> Option<T> {
        let boxed = self.module_states.remove(name)?;
        boxed.downcast::<T>().ok().map(|b| *b)
    }

    /// Shared per interpreter-tree module data (e.g. counters/blueprints).
    pub fn shared_data<T: 'static>(&self, key: &str) -> Option<Rc<T>> {
        self.shared.shared_data(key)
    }

    pub fn shared_data_or_init<T: 'static>(&self, key: &str, init: impl FnOnce() -> T) -> Rc<T> {
        self.shared.shared_data_or_init(key, init)
    }
}

impl rtcl_parser::CommandEmitterSource for Interp {
    fn lookup_command_emitter(&self, name: &str) -> Option<u16> {
        self.runtime_modules.lookup_command_emitter(self, name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn install_demo(interp: &mut Interp) -> std::result::Result<(), String> {
        interp.set_module_state("demo", 7u32);
        Ok(())
    }
    fn uninstall_demo(interp: &mut Interp) {
        let _ = interp.take_module_state::<u32>("demo");
    }

    #[test]
    fn runtime_module_loads_on_demand_and_services_dispatch() {
        let mut interp = Interp::new();
        interp.register_runtime_module(RuntimeModuleDef {
            name: "demo".into(),
            packages: Vec::new(),
            autoload: Vec::new(),
            requires: vec![ServiceRequirement {
                name: "demo.echo".into(),
                min_abi: 1,
            }],
            install: install_demo,
            uninstall: Some(uninstall_demo),
        });
        assert!(!interp.runtime_module_loaded("demo"));
        let handler: ServiceHandler = Rc::new(|_interp, args| {
            Ok(Value::from_str(&format!(
                "svc:{}",
                args.first().map(|v| v.as_str()).unwrap_or("")
            )))
        });
        assert!(interp.load_runtime_module("demo").is_err());
        assert!(!interp.runtime_module_loaded("demo"));
        interp.register_dynamic_service(
            ServiceDescriptor {
                name: "demo.echo".into(),
                abi_version: 1,
                capabilities: vec!["echo".into()],
            },
            handler,
        );
        assert!(interp
            .call_dynamic_service("demo.echo", &[Value::from_str("hi")])
            .is_ok());
        assert!(interp.load_runtime_module("demo").unwrap());
        assert_eq!(interp.module_state::<u32>("demo"), Some(&7));
        assert!(interp.unload_runtime_module("demo").unwrap());
        assert!(interp.module_state::<u32>("demo").is_none());
        assert!(interp.call_dynamic_service("missing", &[]).is_err());
    }

    fn install_ok(interp: &mut Interp) -> std::result::Result<(), String> {
        interp.set_module_state("ok", 1u8);
        interp.register_dynamic_service(
            ServiceDescriptor {
                name: "ok.svc".into(),
                abi_version: 2,
                capabilities: vec!["cap".into()],
            },
            Rc::new(|_interp, _args| Ok(Value::from_str("ok"))),
        );
        interp.register_dynamic_query_service(
            ServiceDescriptor {
                name: "ok.query".into(),
                abi_version: 1,
                capabilities: Vec::new(),
            },
            Rc::new(|_interp, _args| Ok(Value::from_str("q"))),
        );
        Ok(())
    }

    fn uninstall_ok(interp: &mut Interp) {
        interp.take_module_state::<u8>("ok");
    }

    fn demo_cmd(_interp: &mut Interp, _args: &[Value]) -> Result<Value> {
        Ok(Value::from_str("demo-cmd"))
    }

    fn install_cmdmod(interp: &mut Interp) -> std::result::Result<(), String> {
        interp.register_command("::demo::cmd", demo_cmd);
        Ok(())
    }

    fn install_cmdfail(interp: &mut Interp) -> std::result::Result<(), String> {
        interp.register_command("::demo::failcmd", demo_cmd);
        Err("fail after command registration".into())
    }

    fn install_fail(interp: &mut Interp) -> std::result::Result<(), String> {
        interp.set_module_state("fail", 2u8);
        interp.register_dynamic_service(
            ServiceDescriptor {
                name: "fail.svc".into(),
                abi_version: 1,
                capabilities: Vec::new(),
            },
            Rc::new(|_interp, _args| Ok(Value::empty())),
        );
        interp.register_dynamic_query_service(
            ServiceDescriptor {
                name: "fail.query".into(),
                abi_version: 1,
                capabilities: Vec::new(),
            },
            Rc::new(|_interp, _args| Ok(Value::from_str("q"))),
        );
        Err("boom".into())
    }

    fn uninstall_fail(interp: &mut Interp) {
        interp.take_module_state::<u8>("fail");
    }

    #[test]
    fn rollback_and_dependency_cleanup() {
        let mut interp = Interp::new();
        interp.register_runtime_module(RuntimeModuleDef {
            name: "fail".into(),
            packages: Vec::new(),
            requires: Vec::new(),
            autoload: Vec::new(),
            install: install_fail,
            uninstall: Some(uninstall_fail),
        });
        assert!(interp.load_runtime_module("fail").is_err());
        assert!(!interp.runtime_module_loaded("fail"));
        assert!(interp.module_state::<u8>("fail").is_none());
        assert!(interp.call_dynamic_service("fail.svc", &[]).is_err());
        assert!(!interp.has_dynamic_query_service("fail.query"));

        interp.register_runtime_module(RuntimeModuleDef {
            name: "base".into(),
            packages: vec!["BasePkg".into()],
            requires: Vec::new(),
            autoload: Vec::new(),
            install: install_ok,
            uninstall: Some(uninstall_ok),
        });
        interp.register_runtime_module(RuntimeModuleDef {
            name: "dep".into(),
            packages: Vec::new(),
            requires: vec![ServiceRequirement {
                name: "ok.svc".into(),
                min_abi: 2,
            }],
            autoload: vec![AutoloadTrigger::CommandPrefix("::demo::".into())],
            install: |interp| {
                interp.set_module_state("dep", 3u8);
                Ok(())
            },
            uninstall: Some(|interp| {
                let _ = interp.take_module_state::<u8>("dep");
            }),
        });
        assert!(interp.load_runtime_module("base").unwrap());
        assert!(interp.has_dynamic_query_service("ok.query"));
        assert_eq!(
            interp.dynamic_service_capabilities("ok.svc"),
            Some(vec!["cap".to_string()])
        );
        assert!(interp.try_autoload_command("::demo::x").unwrap());
        assert!(interp.runtime_module_loaded("dep"));
        assert!(interp
            .unload_runtime_module("base")
            .unwrap_err()
            .contains("required by loaded module \"dep\""));
        assert!(interp.unload_runtime_module("dep").unwrap());
        assert!(interp.unload_runtime_module("base").unwrap());
        assert!(interp.call_dynamic_service("ok.svc", &[]).is_err());
        assert!(!interp.has_dynamic_query_service("ok.query"));
        assert!(!crate::interp::extensions::namespace_virtual(
            &interp, "::virt"
        ));

        // Version negotiation rejects a too-new ABI requirement.
        interp.register_runtime_module(RuntimeModuleDef {
            name: "abanew".into(),
            packages: Vec::new(),
            requires: vec![ServiceRequirement {
                name: "ok.svc".into(),
                min_abi: 3,
            }],
            autoload: Vec::new(),
            install: install_ok,
            uninstall: Some(uninstall_ok),
        });
        let err = interp.load_runtime_module("base").unwrap();
        assert!(err);
        assert!(interp
            .load_runtime_module("abanew")
            .unwrap_err()
            .contains("ABI 2 < required 3"));
        assert!(!interp.runtime_module_loaded("abanew"));
        assert!(interp.unload_runtime_module("base").unwrap());

        // In-flight service call keeps its cloned handler across unregister.
        interp.register_dynamic_service(
            ServiceDescriptor {
                name: "self.svc".into(),
                abi_version: 1,
                capabilities: vec!["self".into()],
            },
            Rc::new(|interp, _args| {
                let removed = interp.unregister_dynamic_service("self.svc");
                Ok(Value::from_bool(removed))
            }),
        );
        assert_eq!(
            interp
                .call_dynamic_service("self.svc", &[])
                .unwrap()
                .as_str(),
            "1"
        );
        assert!(interp
            .call_dynamic_service("self.svc", &[])
            .unwrap_err()
            .to_string()
            .contains("not registered"));

        // Commands registered through the public API during install are
        // removed automatically on unload and on failed-install rollback.
        interp.register_runtime_module(RuntimeModuleDef {
            name: "cmdmod".into(),
            packages: Vec::new(),
            requires: Vec::new(),
            autoload: Vec::new(),
            install: install_cmdmod,
            uninstall: None,
        });
        assert!(interp.load_runtime_module("cmdmod").unwrap());
        assert_eq!(interp.eval("::demo::cmd").unwrap().as_str(), "demo-cmd");
        assert!(interp.unload_runtime_module("cmdmod").unwrap());
        assert!(!interp.cmd.builtin_contains("::demo::cmd"));
        assert!(interp.eval("::demo::cmd").is_err());

        interp.register_runtime_module(RuntimeModuleDef {
            name: "cmdfail".into(),
            packages: Vec::new(),
            requires: Vec::new(),
            autoload: Vec::new(),
            install: install_cmdfail,
            uninstall: None,
        });
        assert!(interp.load_runtime_module("cmdfail").is_err());
        assert!(!interp.cmd.builtin_contains("::demo::failcmd"));
    }

    #[test]
    fn bytecode_module_registers_runs_and_unloads() {
        let mut interp = Interp::new();
        let init = Rc::new(
            rtcl_parser::Compiler::compile_script(
                "proc bc_demo {x} { return [expr {$x * 2}] }
namespace eval ::bcdemo_ns { proc f {} { return nsok } }
",
            )
            .expect("compile init unit"),
        );
        let unload = Rc::new(
            rtcl_parser::Compiler::compile_script(
                "namespace delete ::bcdemo_ns
",
            )
            .expect("compile unload unit"),
        );
        interp.register_runtime_module(RuntimeModuleBytecode {
            name: "bcdemo".to_string(),
            packages: vec!["bcDemo".to_string()],
            requires: Vec::new(),
            autoload: Vec::new(),
            units: vec![
                ("bcdemo.init".to_string(), init),
                ("bcdemo.unload".to_string(), unload),
            ],
            init: vec!["bcdemo.init".to_string()],
            uninstall: vec!["bcdemo.unload".to_string()],
        });
        assert!(interp.load_runtime_module("bcdemo").expect("load"));
        assert_eq!(interp.eval("bc_demo 21").expect("bc_demo").as_str(), "42");
        assert_eq!(interp.eval("::bcdemo_ns::f").expect("f").as_str(), "nsok");
        assert!(interp.module_bytecode_unit("bcdemo.init").is_some());
        assert!(interp.unload_runtime_module("bcdemo").expect("unload"));
        assert!(interp.eval("bc_demo 1").is_err());
        assert!(interp.eval("::bcdemo_ns::f").is_err());
        assert!(
            interp
                .eval("namespace exists ::bcdemo_ns")
                .unwrap()
                .as_str()
                == "0"
        );
        assert!(interp.module_bytecode_unit("bcdemo.init").is_none());
        assert!(interp.load_runtime_module("bcdemo").expect("reload"));
        assert_eq!(interp.eval("bc_demo 4").expect("bc_demo").as_str(), "8");
    }
}
