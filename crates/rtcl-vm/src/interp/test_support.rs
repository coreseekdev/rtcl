//! tcltest 支持命令（feature flag `test-support` 门控——默认不注册）。
//!
//! 来源：tclTest.c 的 C 测试面命令（testbytestring/testobj/testevalex
//! 等）——tcl 9.1 验收套件的约束机制依赖这些命令的存在与否（
//! `testConstraint testbytestring [expr {[info commands
//! testbytestring] ne ""}]`）。标准构建无这些命令 → 合法跳过；开启
//! feature 后约束翻转 → 跳过测试解锁为可跑。
//!
//! 架构红线：这些是**测试基础设施**（非 tcl 9.1 用户面命令），Rust
//! 实现正当（oracle 为 tclTest.c C 内建——同层级对应）。

use crate::error::{Error, Result};
use crate::interp::Interp;
use crate::value::Value;

/// `testbytestring bytearray` — tclTest.c TestbytestringCmd:
/// `Tcl_GetBytesFromObj` 取字节（串表示逐码点必须 ≤0xff，否则报
/// `expected code point values below 0xff but value at byte offset <n>
/// was 0x<cp>`——offset = 已产出的字节数/码点数，tclBinary.c
/// MakeByteArray），再 `Tcl_NewStringObj(p, n)` 回落为带原始字节载荷
/// 的字符串值（lenient 串形 + raw bytes rep）。
pub fn cmd_testbytestring(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 2 {
        return Err(Error::wrong_args_with_usage(
            args[0].as_str(),
            2,
            args.len(),
            "bytearray",
        ));
    }
    let s = args[1].as_str();
    let mut out_idx = 0usize;
    for c in s.chars() {
        let cp = rtcl_unicode::internal_to_external_cp(c);
        if cp > 0xFF {
            crate::interp::commands::list::set_error_code(
                interp,
                crate::interp::error_code::TCL_VALUE_BYTES,
            );
            return Err(Error::Msg(format!(
                "expected code point values below 0xff but value at byte offset {out_idx} was 0x{cp:x}"
            )));
        }
        out_idx += 1;
    }
    let out: Vec<u8> = match args[1].bytes_rep() {
        Some(b) => b.to_vec(),
        None => s.chars().map(|c| c as u8).collect(),
    };
    Ok(Value::from_string_bytes(out))
}

/// Register test-support commands behind the feature flag.

/// `testevalex script ?global?` — tclTest.c TestevalexCmd：强制 eval
/// 语境（compiled/global），验收套件的编译语境差异测试依赖。
pub fn cmd_testevalex(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 || args.len() > 3 {
        return Err(Error::wrong_args_with_usage(
            args[0].as_str(),
            2,
            args.len(),
            "script ?global?",
        ));
    }
    if args.len() == 3 && args[2].as_str() != "global" {
        return Err(Error::Msg(format!(
            "bad value \"{}\": must be global",
            args[2].as_str()
        )));
    }
    let cl = args[1].cl_locs();
    // Tcl_EvalEx evaluates the top-level commands directly (no bytecode
    // inline compilation of constructs like for/while); arm the direct
    // evaluation context so body frames/line numbers match.
    interp.arm_file_script();
    if args.len() == 3 {
        // TCL_EVAL_GLOBAL: evaluate at global scope with no call frames.
        let saved_frames = std::mem::take(&mut interp.frames);
        let saved_ns_stack = std::mem::take(&mut interp.ns.ns_stack);
        let saved_ns_fids = std::mem::take(&mut interp.ns.ns_frame_ids);
        let saved_ns_l0 = std::mem::take(&mut interp.ns.ns_level0);
        let saved_phys = std::mem::replace(&mut interp.phys_call_frame, (0, None, None));
        let saved_ns = std::mem::replace(&mut interp.current_namespace, interp.ns_root);
        let r = interp.eval_site_script_prov(
            crate::interp::eval_site::EvalSite::EvalString,
            args[1].as_str(),
            cl,
            crate::interp::tip280::CmdFrameKind::Eval,
            None,
            1,
        );
        interp.current_namespace = saved_ns;
        interp.phys_call_frame = saved_phys;
        interp.ns.ns_level0 = saved_ns_l0;
        interp.ns.ns_frame_ids = saved_ns_fids;
        interp.ns.ns_stack = saved_ns_stack;
        interp.frames = saved_frames;
        return r;
    }
    interp.eval_site_script_prov(
        crate::interp::eval_site::EvalSite::EvalString,
        args[1].as_str(),
        cl,
        crate::interp::tip280::CmdFrameKind::Eval,
        None,
        1,
    )
}

/// `testsetplatform platform` — tclTest.c TestsetplatformCmd：平台
/// 标识覆写（unix/windows 切换——路径分隔符等平台面测试依赖）。
/// rtcl 承载 = 无操作（平台恒 unix；oracle 同值——unix 平台覆写无
/// 可观测差）。rtcl 主机面非虚拟化平台。
pub fn cmd_testsetplatform(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 2 {
        return Err(Error::wrong_args_with_usage(
            args[0].as_str(),
            2,
            args.len(),
            "platform",
        ));
    }
    let p = args[1].as_str();
    // tclTest.c TestsetplatformCmd: strncmp against the full names, so any
    // prefix of "unix" / "windows" is accepted (`testsetplatform win`).
    if "unix".starts_with(p) {
        interp.virtual_platform_windows = false;
    } else if "windows".starts_with(p) {
        interp.virtual_platform_windows = true;
    } else {
        return Err(Error::Msg(
            "unsupported platform: should be one of unix, or windows".to_string(),
        ));
    }
    Ok(Value::empty())
}

/// `testgetplatform` — tclTest.c TestgetplatformCmd: returns the current
/// (possibly test-switched) platform name.
pub fn cmd_testgetplatform(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 1 {
        return Err(Error::wrong_args_with_usage(
            args[0].as_str(),
            1,
            args.len(),
            "",
        ));
    }
    Ok(Value::from_str(if interp.virtual_platform_windows {
        "windows"
    } else {
        "unix"
    }))
}

/// `testbytelength string` — 字节长度（非字符长度——binary 面的字
/// 节级测试依赖）。
pub fn cmd_testbytelength(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 2 {
        return Err(Error::wrong_args_with_usage(
            args[0].as_str(),
            2,
            args.len(),
            "string",
        ));
    }
    Ok(Value::from_int(args[1].as_str().len() as i64))
}

/// 注册 test 支持命令（feature flag `test-support` 门控，registry 调
/// 用）：note_new_command 维护 command_order（info commands 可列性 =
/// tcltest testConstraint 检测依赖）。


/// `testpreferstable` — tclTest.c TestpreferstableCmd：当前 interp 的
/// `package prefer` 置回 stable（无条件覆盖，无视粘性下移——测试装置
/// 语义，非 `package prefer stable` 的粘性面）。存在动机（tclTest.c
/// 注释）：环境里 TCL_PKG_PREFER_LATEST 在席时仍可测 stable 路径。
/// package.test 的 testConstraint 依其在席性解锁 15.x 族。
#[cfg(feature = "package")]
pub fn cmd_testpreferstable(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 1 {
        return Err(Error::wrong_args_with_usage(
            args[0].as_str(),
            1,
            args.len(),
            "",
        ));
    }
    interp.pkg.package_prefer = "stable".to_string();
    Ok(Value::empty())
}

/// Tcltest 静态库 init proc（tclTest.c Tcltest_Init/SafeInit 的
/// TestCommonInit 段对应物，dynmod::static_libraries 引用）：
/// `package provide tcl::test <patchlevel>`（tclTest.c:544
/// Tcl_PkgProvideEx，core-9-1-0 的 TCL_PATCH_LEVEL = "9.1.0"）+
/// test 命令表注册（registry::register_test_support 单源双入口）。
/// SafeInit 同面（tclTest.c:833-839 SafeInit 同走 TestCommonInit）。
#[cfg(all(feature = "test-support", feature = "package"))]
pub(crate) fn tcltest_init(interp: &mut Interp) -> Result<()> {
    interp
        .pkg
        .packages
        .insert("tcl::test".to_string(), "9.1.0".to_string());
    interp.register_test_support();
    Ok(())
}
