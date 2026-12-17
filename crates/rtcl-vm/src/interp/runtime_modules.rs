//! 通用运行时模块与服务注册表（不含任何 TclOO 概念）。
//!
//! 宿主或独立模块在运行时注册 `RuntimeModule` 定义；`load_runtime_module`
//! 按需调用其安装函数，`unload_runtime_module` 调用对应的卸载函数。解释器
//! 服务通过命名动态服务表注册/发现/调用，外部模块在装载时按名协商所需
//! 能力（std/wasm 共用同一服务契约；未注册服务时返回明确错误）。

use crate::error::{Error, ErrorCode, Result};
use crate::interp::varmap::FxHashedMap;
use crate::interp::Interp;
use crate::value::Value;
use std::rc::Rc;

/// 动态服务处理器：模块经命名服务调用解释器能力。
pub type ServiceHandler = Rc<dyn Fn(&mut Interp, &[Value]) -> Result<Value>>;

/// 运行时模块装载描述。
#[derive(Clone)]
pub struct RuntimeModuleDef {
    pub name: String,
    pub install: fn(&mut Interp) -> std::result::Result<(), String>,
    pub uninstall: Option<fn(&mut Interp)>,
}

#[derive(Default)]
pub(crate) struct RuntimeModuleState {
    // perf-lint:expect(PERF006, reason = "cold administrative state — module lookup per host call")
    modules: FxHashedMap<String, RuntimeModuleDef>,
    // perf-lint:expect(PERF006, reason = "cold administrative state — loaded-module membership per host call")
    loaded: FxHashedMap<String, ()>,
    // perf-lint:expect(PERF006, reason = "cold administrative state — named service lookup per module call")
    services: FxHashedMap<String, ServiceHandler>,
}

impl RuntimeModuleState {
    pub(crate) fn register_module(&mut self, def: RuntimeModuleDef) {
        self.modules.insert(def.name.clone(), def);
    }

    pub(crate) fn is_loaded(&self, name: &str) -> bool {
        self.loaded.contains_key(name)
    }

    pub(crate) fn module_names(&self) -> Vec<String> {
        self.modules.keys().cloned().collect()
    }

    pub(crate) fn loaded_names(&self) -> Vec<String> {
        self.loaded.keys().cloned().collect()
    }

    pub(crate) fn register_service(&mut self, name: &str, handler: ServiceHandler) {
        self.services.insert(name.to_string(), handler);
    }

    pub(crate) fn unregister_service(&mut self, name: &str) -> bool {
        self.services.remove(name).is_some()
    }

    pub(crate) fn service_names(&self) -> Vec<String> {
        self.services.keys().cloned().collect()
    }

    pub(crate) fn service(&self, name: &str) -> Option<ServiceHandler> {
        self.services.get(name).cloned()
    }
}

impl Interp {
    /// Register (or replace) a runtime module definition. Registration does
    /// not install commands or hooks; call [`Self::load_runtime_module`].
    pub fn register_runtime_module(&mut self, def: RuntimeModuleDef) {
        self.runtime_modules.register_module(def);
    }

    /// Dynamically load a registered runtime module on demand. Idempotent:
    /// loading an already-loaded module is a no-op returning `Ok(true)`.
    pub fn load_runtime_module(&mut self, name: &str) -> std::result::Result<bool, String> {
        let bare = name.trim_start_matches("::");
        if self.runtime_modules.is_loaded(bare) {
            return Ok(true);
        }
        let Some(def) = self.runtime_modules.modules.get(bare).cloned() else {
            return Err(format!("runtime module \"{}\" is not registered", name));
        };
        (def.install)(self)?;
        self.runtime_modules.loaded.insert(bare.to_string(), ());
        Ok(true)
    }

    /// Unload a runtime module if it provides an uninstaller.
    pub fn unload_runtime_module(&mut self, name: &str) -> std::result::Result<bool, String> {
        let bare = name.trim_start_matches("::");
        if !self.runtime_modules.is_loaded(bare) {
            return Ok(false);
        }
        let uninstall = self
            .runtime_modules
            .modules
            .get(bare)
            .and_then(|d| d.uninstall);
        if let Some(f) = uninstall {
            f(self);
        }
        self.runtime_modules.loaded.remove(bare);
        Ok(true)
    }

    pub fn runtime_module_loaded(&self, name: &str) -> bool {
        self.runtime_modules
            .is_loaded(name.trim_start_matches("::"))
    }

    pub fn runtime_module_names(&self) -> Vec<String> {
        self.runtime_modules.module_names()
    }

    pub fn loaded_runtime_modules(&self) -> Vec<String> {
        self.runtime_modules.loaded_names()
    }

    /// Register a named dynamic service callable by runtime modules/hosts.
    pub fn register_dynamic_service(&mut self, name: &str, handler: ServiceHandler) {
        self.runtime_modules.register_service(name, handler);
    }

    pub fn unregister_dynamic_service(&mut self, name: &str) -> bool {
        self.runtime_modules.unregister_service(name)
    }

    pub fn dynamic_service_names(&self) -> Vec<String> {
        self.runtime_modules.service_names()
    }

    /// Invoke a dynamically registered service by name.
    pub fn call_dynamic_service(&mut self, name: &str, args: &[Value]) -> Result<Value> {
        let Some(handler) = self.runtime_modules.service(name) else {
            return Err(Error::runtime(
                format!("dynamic service \"{}\" is not registered", name),
                ErrorCode::Generic,
            ));
        };
        handler(self, args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn install_counter(interp: &mut Interp) -> std::result::Result<(), String> {
        interp.global_insert("runtime_module_loaded".to_string(), Value::from_int(1));
        Ok(())
    }

    fn uninstall_counter(interp: &mut Interp) {
        let _ = interp.global_remove("runtime_module_loaded");
    }

    #[test]
    fn runtime_module_loads_on_demand_and_dynamic_service_dispatches() {
        let mut interp = Interp::new();
        interp.register_runtime_module(RuntimeModuleDef {
            name: "demo".to_string(),
            install: install_counter,
            uninstall: Some(uninstall_counter),
        });
        assert_eq!(
            interp
                .eval("info exists runtime_module_loaded")
                .unwrap()
                .as_str(),
            "0"
        );
        assert!(!interp.runtime_module_loaded("demo"));
        assert!(interp.load_runtime_module("demo").unwrap());
        assert!(interp.runtime_module_loaded("demo"));
        assert_eq!(
            interp.eval("set runtime_module_loaded").unwrap().as_str(),
            "1"
        );
        assert!(interp.load_runtime_module("demo").unwrap());

        let handler: ServiceHandler = Rc::new(|interp, args| {
            let _ = interp;
            Ok(Value::from_str(&format!(
                "svc:{}",
                args.first().map(|v| v.as_str()).unwrap_or("")
            )))
        });
        interp.register_dynamic_service("demo.echo", handler);
        assert!(interp
            .dynamic_service_names()
            .contains(&"demo.echo".to_string()));
        let v = interp
            .call_dynamic_service("demo.echo", &[Value::from_str("hi")])
            .unwrap();
        assert_eq!(v.as_str(), "svc:hi");
        assert!(interp.call_dynamic_service("missing.svc", &[]).is_err());
        assert!(interp.unregister_dynamic_service("demo.echo"));
        assert!(interp.call_dynamic_service("demo.echo", &[]).is_err());

        assert!(interp.unload_runtime_module("demo").unwrap());
        assert!(!interp.runtime_module_loaded("demo"));
        assert_eq!(
            interp
                .eval("info exists runtime_module_loaded")
                .unwrap()
                .as_str(),
            "0"
        );
    }
}
