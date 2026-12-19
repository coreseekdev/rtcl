//! Build-time ByteCodeUnit modules for the embedded Tcl command layers
//! (ui/http/log/rules). Each module is a normal runtime module whose install
//! unit is a precompiled ByteCodeUnit executed by the same VM; unload runs a
//! precompiled namespace teardown unit and the core clears owned commands.

use std::cell::RefCell;
use std::rc::Rc;

use rtcl_parser::ByteCode;

use super::runtime_modules::RuntimeModuleBytecode;
use super::Interp;

struct BuiltinEntry {
    name: &'static str,
    init: &'static [u8],
    uninstall: &'static [u8],
}

const BUILTINS: &[BuiltinEntry] = &[
    BuiltinEntry {
        name: "ui",
        init: include_bytes!(concat!(env!("OUT_DIR"), "/ui.rtbc")),
        uninstall: include_bytes!(concat!(env!("OUT_DIR"), "/ui.unload.rtbc")),
    },
    BuiltinEntry {
        name: "http",
        init: include_bytes!(concat!(env!("OUT_DIR"), "/http.rtbc")),
        uninstall: include_bytes!(concat!(env!("OUT_DIR"), "/http.unload.rtbc")),
    },
    BuiltinEntry {
        name: "log",
        init: include_bytes!(concat!(env!("OUT_DIR"), "/log.rtbc")),
        uninstall: include_bytes!(concat!(env!("OUT_DIR"), "/log.unload.rtbc")),
    },
    BuiltinEntry {
        name: "rules",
        init: include_bytes!(concat!(env!("OUT_DIR"), "/rules.rtbc")),
        uninstall: include_bytes!(concat!(env!("OUT_DIR"), "/rules.unload.rtbc")),
    },
];

thread_local! {
    static DEFS: RefCell<Option<Vec<RuntimeModuleBytecode>>> = const { RefCell::new(None) };
}

fn decoded_defs() -> Vec<RuntimeModuleBytecode> {
    DEFS.with(|cell| {
        if cell.borrow().is_none() {
            let mut out = Vec::with_capacity(BUILTINS.len());
            for entry in BUILTINS {
                let init: Rc<ByteCode> = Rc::new(
                    rtcl_ir::decode_unit(entry.init)
                        .unwrap_or_else(|e| panic!("decode {} module unit: {e}", entry.name)),
                );
                let uninstall: Rc<ByteCode> = Rc::new(
                    rtcl_ir::decode_unit(entry.uninstall).unwrap_or_else(|e| {
                        panic!("decode {} unload unit: {e}", entry.name)
                    }),
                );
                let init_name = format!("{}.init", entry.name);
                let unload_name = format!("{}.unload", entry.name);
                out.push(RuntimeModuleBytecode {
                    name: entry.name.to_string(),
                    packages: Vec::new(),
                    requires: Vec::new(),
                    autoload: Vec::new(),
                    units: vec![
                        (init_name.clone(), init),
                        (unload_name.clone(), uninstall),
                    ],
                    init: vec![init_name],
                    uninstall: vec![unload_name],
                });
            }
            *cell.borrow_mut() = Some(out);
        }
        cell.borrow().as_ref().cloned().unwrap_or_default()
    })
}

/// Register all built-in ByteCodeUnit command modules (definitions only;
/// none are loaded until requested). Idempotent.
pub(crate) fn register_all(interp: &mut Interp) {
    let existing = interp.runtime_module_names();
    for def in decoded_defs() {
        if !existing.iter().any(|n| n == &def.name) {
            interp.register_runtime_module(def);
        }
    }
}

/// Register one built-in bytecode module if present in the build and not yet
/// registered. Returns true when the module is registered afterwards.
pub(crate) fn ensure_registered(interp: &mut Interp, name: &str) -> bool {
    if interp.runtime_module_names().iter().any(|n| n == name) {
        return true;
    }
    if let Some(def) = decoded_defs().into_iter().find(|d| d.name == name) {
        interp.register_runtime_module(def);
        return true;
    }
    false
}

/// Register (if needed) and dynamically load one built-in bytecode module.
pub(crate) fn load(interp: &mut Interp, name: &str) -> std::result::Result<(), String> {
    if !ensure_registered(interp, name) {
        return Err(format!("unknown builtin bytecode module \"{name}\""));
    }
    interp.load_runtime_module(name).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_command_modules_load_and_unload_as_bytecode() {
        let mut interp = Interp::new();
        assert!(interp.runtime_module_names().is_empty());
        for name in ["ui", "http", "log", "rules"] {
            let ns = format!("::{}::*", name);
            assert!(!interp.runtime_module_loaded(name));
            assert!(interp.eval(&format!("info commands {ns}")).unwrap().as_str().is_empty());
            interp.load_runtime_module(name).expect("load module");
            assert!(interp.runtime_module_loaded(name));
            assert!(!interp.eval(&format!("info commands {ns}")).unwrap().as_str().is_empty());
            assert!(interp.module_bytecode_unit(&format!("{name}.init")).is_some());
            assert!(interp.unload_runtime_module(name).expect("unload module"));
            assert!(!interp.runtime_module_loaded(name));
            assert_eq!(interp.eval(&format!("namespace exists ::{name}")).unwrap().as_str(), "0");
            assert!(interp.module_bytecode_unit(&format!("{name}.init")).is_none());
        }
    }
}
