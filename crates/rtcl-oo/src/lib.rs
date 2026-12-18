//! Runtime-loadable TclOO object-system module for rtcl.
//!
//! The core interpreter (`rtcl-vm`) has no TclOO subsystem. This crate owns
//! all TclOO state/models/commands and installs them into an `Interp` on
//! demand via the generic runtime-module API:
//!
//! - `register(&mut interp)` registers the `"oo"` runtime module definition;
//! - `load(&mut interp)` installs state, commands and generic extension hooks;
//! - unloading removes hooks, state and the OO commands/namespaces.
macro_rules! oo {
    ($interp:expr) => {
        unsafe { &mut *$crate::oo::state_ptr($interp) }
    };
}

pub mod oo;

use rtcl_vm::interp::runtime_modules::RuntimeModuleDef;
use rtcl_vm::interp::Interp;

/// Register the `"oo"` runtime module on `interp` (does not load it).
pub fn register(interp: &mut Interp) {
    interp.register_runtime_module(module_def());
}

/// Build the runtime module definition for TclOO.
pub fn module_def() -> RuntimeModuleDef {
    RuntimeModuleDef {
        name: "oo".to_string(),
        packages: vec!["TclOO".to_string(), "tcl::oo".to_string(), "oo".to_string()],
        requires: Vec::new(),
        autoload: vec![
            rtcl_vm::interp::runtime_modules::AutoloadTrigger::CommandPrefix(
                "::oo::".to_string(),
            ),
            rtcl_vm::interp::runtime_modules::AutoloadTrigger::CommandPrefix(
                "::tcl::oo::".to_string(),
            ),
            rtcl_vm::interp::runtime_modules::AutoloadTrigger::InfoSubcommand(
                "class".to_string(),
            ),
            rtcl_vm::interp::runtime_modules::AutoloadTrigger::InfoSubcommand(
                "object".to_string(),
            ),
        ],
        install: |interp| oo::install(interp),
        #[cfg(feature = "unload")]
        uninstall: Some(oo::uninstall),
        #[cfg(not(feature = "unload"))]
        uninstall: None,
    }
}

/// Register and immediately load the `"oo"` module.
pub fn register_and_load(interp: &mut Interp) -> std::result::Result<(), String> {
    register(interp);
    interp.load_runtime_module("oo").map(|_| ())
}
