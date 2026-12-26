//! 通用模块扩展命令分派表（S0：OO 可剥离字节码路线，见
//! specs/OO-BYTECODE-PEEL-2026-12.md）。
//!
//! 核心只认识 `OpCode::ExtCall { ext_id, argc }` 与一张按 ext_id 索引的
//! 数据表；表项是模块拥有的 `ByteCodeUnit`（同一 VM 执行，输入寄存器
//! 由调用边界提供）。核心不出现任何 OO 专用类型或具名回调槽；模块
//! 卸载时按 owner 撤销自己的表项。

use std::rc::Rc;

use rtcl_parser::ByteCode;

use crate::error::{Error, Result};
use crate::value::Value;

use super::Interp;

/// 扩展命令表项：以同一 ByteCode VM 执行的单元（seed = 调用实参）。
#[derive(Clone)]
pub enum ExtRegistryEntry {
    /// 以同一 ByteCode VM 执行的单元（输入寄存器 + seed 调用实参）。
    Bytecode(Rc<ByteCode>),
    /// 无种子、无自身错误帧的透明分派单元：单元从输入寄存器取实参并
    /// 直接分派（`{*}$::rtcl_module_args` 形态），错误归因给调用方命令。
    TransparentBytecode(Rc<ByteCode>),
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
        let (code, seed, transparent) = match entry {
            ExtRegistryEntry::Bytecode(code) => (code, true, false),
            ExtRegistryEntry::TransparentBytecode(code) => (code, false, true),
        };
        let namespace = self.current_ns_name();
        let saved_transparent = self.next_unit_transparent_prov;
        if transparent {
            self.next_unit_transparent_prov = true;
        }
        let out = self.exec_bytecode_unit_with_args(&code, args, &namespace, seed);
        self.next_unit_transparent_prov = saved_transparent;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interp::runtime_modules::RuntimeModuleDef;
    use rtcl_ir::{ByteCode, CmdSite, OpCode, SrcSpan};

    #[test]
    fn ext_call_bytecode_entries() {
        let mut interp = Interp::new();
        let mut entry7 = rtcl_parser::Compiler::compile_script("set _r n2").unwrap();
        entry7.source = Rc::from("set _r n2");
        interp.register_ext_dispatch(7, ExtRegistryEntry::Bytecode(Rc::new(entry7)));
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
        assert_eq!(out.as_str(), "n2");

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
    fn ext_call_bytecode_receives_input_registers() {
        let mut interp = Interp::new();
        let source = "list $::rtcl_module_command [lindex $::rtcl_module_args 1] $::rtcl_module_ns";
        let mut unit = rtcl_parser::Compiler::compile_script(source).unwrap();
        unit.source = Rc::from(source);
        interp.register_ext_dispatch(12, ExtRegistryEntry::Bytecode(Rc::new(unit)));
        let out = interp
            .call_ext_dispatch(12, &[Value::from_str("ocmd"), Value::from_str("oarg")])
            .expect("bytecode ext entry");
        let words = out.as_list().expect("list result");
        assert_eq!(words[0].as_str(), "ocmd");
        assert_eq!(words[1].as_str(), "oarg");
        assert_eq!(words[2].as_str(), "::");
        assert!(interp.get_var("::rtcl_module_args").is_err());
        assert!(interp.get_var("::rtcl_module_command").is_err());
        assert!(interp.get_var("::rtcl_module_ns").is_err());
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
        let mut unit = rtcl_parser::Compiler::compile_script("set _r ok").unwrap();
        unit.source = Rc::from("set _r ok");
        interp.register_ext_dispatch(9, ExtRegistryEntry::Bytecode(Rc::new(unit)));
        Ok(())
    }

    #[test]
    fn transparent_ext_dispatch_unit_is_frameless() {
        let mut interp = Interp::new();
        let mut unit = rtcl_ir::ByteCode::new();
        unit.source = Rc::from("{*}$::rtcl_module_args");
        let args_const = unit.add_const("::rtcl_module_args");
        unit.emit(OpCode::ExpandMark, 1);
        unit.emit(OpCode::LoadVar(args_const), 1);
        unit.emit(OpCode::ExpandList, 1);
        unit.emit(OpCode::DynCallExpand { argc: 1 }, 1);
        interp.register_ext_dispatch(13, ExtRegistryEntry::TransparentBytecode(Rc::new(unit)));
        interp.register_command_emitter("transcmd", 13);
        interp.eval("proc transcmd {x} {return $x}").unwrap();
        assert_eq!(interp.eval("transcmd 7").unwrap().as_str(), "7");
        let err = interp.eval("transcmd a b c").unwrap_err();
        assert_eq!(err.message_text(), "wrong # args: should be \"transcmd x\"");
        let info = interp.error_state.info().unwrap_or("");
        assert!(
            !info.contains("rtcl_module_args"),
            "trampoline frame leaked into errorInfo: {info:?}"
        );
    }

    #[test]
    fn command_emitter_compiles_to_extcall() {
        let mut interp = Interp::new();
        let mut unit = rtcl_parser::Compiler::compile_script("set _r ok").unwrap();
        unit.source = Rc::from("set _r ok");
        interp.register_ext_dispatch(11, ExtRegistryEntry::Bytecode(Rc::new(unit)));
        interp.register_command_emitter("myextcmd", 11);
        let out = interp.eval("myextcmd a b").expect("ExtCall command");
        assert_eq!(out.as_str(), "ok");
        // proc body compile path carries the same emitter table.
        let out = interp
            .eval("proc pe {x} {myextcmd $x z}\npe q")
            .expect("ExtCall in proc body");
        assert_eq!(out.as_str(), "ok");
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
