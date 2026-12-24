//! 通用模块扩展命令分派表（S0：OO 可剥离字节码路线，见
//! specs/OO-BYTECODE-PEEL-2026-12.md）。
//!
//! 核心只认识 `OpCode::ExtCall { ext_id, argc }` 与一张按 ext_id 索引的
//! 数据表；表项要么是模块拥有的 `ByteCodeUnit`（同一 VM 执行），要么是
//! 既有动态服务闭包（`ServiceHandler`）。核心不出现任何 OO 专用类型或
//! 具名回调槽；模块卸载时按 owner 撤销自己的表项。

use std::rc::Rc;

use rtcl_parser::ByteCode;

use crate::error::{Error, Result};
use crate::value::Value;

use super::runtime_modules::ServiceHandler;
use super::Interp;

/// 扩展命令表项：字节码单元（优先）或通用服务回调。
#[derive(Clone)]
pub enum ExtRegistryEntry {
    /// 以同一 ByteCode VM 执行的单元（seed = 调用实参）。
    Bytecode(Rc<ByteCode>),
    /// 重新走核心命令分派（对象命令的通用入口；核心无模块知识）。
    Dispatch,
    /// 需要模块 Rust 状态时的单入口服务（经既有动态服务面）。
    Service(ServiceHandler),
}

impl Interp {
    /// 登记/替换一个扩展命令表项（owner = 当前 loading 模块）。
    pub fn register_ext_dispatch(&mut self, ext_id: u16, entry: ExtRegistryEntry) {
        self.runtime_modules.register_ext(ext_id, entry);
    }

    /// 分配空闲 ext_id 并登记（owner = 当前 loading 模块）。
    pub fn alloc_ext_dispatch(
        &mut self,
        entry: ExtRegistryEntry,
    ) -> std::result::Result<u16, String> {
        self.runtime_modules
            .alloc_ext(entry)
            .ok_or_else(|| "extension dispatch table full".to_string())
    }

    /// 撤销一个扩展命令表项。
    pub fn unregister_ext_dispatch(&mut self, ext_id: u16) -> Option<ExtRegistryEntry> {
        self.runtime_modules.unregister_ext(ext_id)
    }

    /// 调用扩展命令表项（缺失时报标准 unknown/not found 错误，不 panic）。
    pub fn call_ext_dispatch(&mut self, ext_id: u16, args: &[Value]) -> Result<Value> {
        let Some(entry) = self.runtime_modules.ext_entry(ext_id) else {
            return Err(Error::runtime(
                format!("unknown extension command id {ext_id}"),
                crate::error::ErrorCode::NotFound,
            ));
        };
        match entry {
            ExtRegistryEntry::Dispatch => self.dispatch_values(args),
            ExtRegistryEntry::Service(handler) => handler(self, args),
            ExtRegistryEntry::Bytecode(code) => {
                if args.is_empty() {
                    super::vm_exec::exec_bytecode(self, &code)
                } else {
                    super::vm_exec::exec_bytecode_seeded(self, &code, args)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interp::runtime_modules::RuntimeModuleDef;
    use rtcl_ir::{ByteCode, CmdSite, OpCode, SrcSpan};

    #[test]
    fn ext_call_service_and_bytecode_entries() {
        let mut interp = Interp::new();
        interp.register_ext_dispatch(
            7,
            ExtRegistryEntry::Service(Rc::new(|_i, args| {
                Ok(Value::from_str(&format!("n={}", args.len())))
            })),
        );
        let mut bc = ByteCode::new();
        bc.source = Rc::from("extcall");
        bc.sites.push(CmdSite {
            text: SrcSpan { start: 0, end: 7 },
            line: 1,
            line_rel: 1,
            line_delta: 0,
            word_srcs: Rc::from(vec![SrcSpan { start: 0, end: 7 }]),
            count_cmd: true,
        });
        let c_cmd = bc.add_const("extcmd");
        let c_arg = bc.add_const("arg");
        bc.emit(OpCode::BeginCmd(0), 1);
        bc.emit(OpCode::PushConst(c_cmd as u16), 1);
        bc.emit(OpCode::PushConst(c_arg as u16), 1);
        bc.emit(OpCode::ExtCall { ext_id: 7, argc: 2 }, 1);
        let out = crate::interp::vm_exec::exec_bytecode(&mut interp, &Rc::new(bc))
            .expect("ExtCall executes");
        assert_eq!(out.as_str(), "n=2");

        // Bytecode entry runs on the same VM; missing id fails closed.
        let mut script = rtcl_parser::Compiler::compile_script("set __ext_bc 42").unwrap();
        script.source = Rc::from("set __ext_bc 42");
        interp.register_ext_dispatch(8, ExtRegistryEntry::Bytecode(Rc::new(script)));
        let out = interp.call_ext_dispatch(8, &[]).expect("bytecode entry");
        assert_eq!(out.as_str(), "42");
        assert!(interp.call_ext_dispatch(99, &[]).is_err());
        assert!(interp.unregister_ext_dispatch(7).is_some());
        assert!(interp.call_ext_dispatch(7, &[]).is_err());
    }

    #[test]
    fn module_unit_receives_input_registers() {
        let mut interp = Interp::new();
        let source =
            "list $::rtcl_module_ns [lindex $::rtcl_module_args 1] $::rtcl_module_command $::rtcl_module_frame_depth";
        let mut unit = rtcl_parser::Compiler::compile_script(source).unwrap();
        unit.source = Rc::from(source);
        interp.register_module_bytecode_unit("test.module.args", Rc::new(unit));
        let out = interp
            .eval_module_bytecode_unit_with_args(
                "test.module.args",
                &[Value::from_str("a"), Value::from_str("b")],
                "::demo",
            )
            .expect("unit registered")
            .expect("unit runs");
        let words = out.as_list().expect("list result");
        assert_eq!(words[0].as_str(), "::demo");
        assert_eq!(words[1].as_str(), "b");
        assert_eq!(words[2].as_str(), "a");
        assert_eq!(words[3].as_str(), "0");
        assert!(interp.get_var("::rtcl_module_args").is_err());
        assert!(interp.get_var("::rtcl_module_ns").is_err());
        assert!(interp.get_var("::rtcl_module_command").is_err());
        assert!(interp.get_var("::rtcl_module_frame_depth").is_err());
    }

    fn install_demo(interp: &mut Interp) -> std::result::Result<(), String> {
        interp.register_ext_dispatch(
            9,
            ExtRegistryEntry::Service(Rc::new(|_i, _args| Ok(Value::empty()))),
        );
        Ok(())
    }

    #[test]
    fn command_emitter_compiles_to_extcall() {
        let mut interp = Interp::new();
        interp.register_ext_dispatch(
            11,
            ExtRegistryEntry::Service(Rc::new(|_i, args| {
                let joined = args
                    .iter()
                    .map(|v| v.as_str())
                    .collect::<Vec<_>>()
                    .join("|");
                Ok(Value::from_str(&joined))
            })),
        );
        interp.register_command_emitter("myextcmd", 11);
        let out = interp.eval("myextcmd a b").expect("ExtCall command");
        assert_eq!(out.as_str(), "myextcmd|a|b");
        // proc body compile path carries the same emitter table.
        let out = interp
            .eval("proc pe {x} {myextcmd $x z}\npe q")
            .expect("ExtCall in proc body");
        assert_eq!(out.as_str(), "myextcmd|q|z");
        assert!(interp.unregister_command_emitter("myextcmd"));
        assert!(interp.eval("myextcmd a").is_err());
    }

    #[test]
    fn ext_entry_removed_with_owning_module() {
        let mut interp = Interp::new();
        interp.register_runtime_module(RuntimeModuleDef {
            name: "extdemo".to_string(),
            packages: Vec::new(),
            requires: Vec::new(),
            autoload: Vec::new(),
            install: install_demo,
            uninstall: None,
        });
        interp.load_runtime_module("extdemo").expect("load");
        assert!(interp.call_ext_dispatch(9, &[]).is_ok());
        interp.unload_runtime_module("extdemo").expect("unload");
        assert!(interp.call_ext_dispatch(9, &[]).is_err());
    }
}
