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

/// `testbytestring hexEscapes` — tclTest.c：从 `\xNN` 转义序列创建
/// 字节串（不需合法 UTF-8——字节级操作面，binary.test/string 测试
/// 的字节保真依赖）。
pub fn cmd_testbytestring(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 2 {
        return Err(Error::wrong_args_with_usage(
            args[0].as_str(),
            2,
            args.len(),
            "hexEscapes",
        ));
    }
    // 输入按**字节**扫描：byte-array 实参取其原始字节（不重编码），
    // 普通字符串取 UTF-8 串表示字节——tclTest.c 同层面对字节串解析
    // \xNN；其余字节原样通过。>0xFF 码点报
    // `expected code point values below 0xff but value at byte offset <i>
    // was 0x<cp>`（EC TCL VALUE BYTES——encoding-24.16 钉形 2026-12-14；
    // offset = 源 UTF-8 字节偏，与 encoding convertfrom 的 GetBytes
    // 判废同一机制族）。
    let raw: Vec<u8> = match args[1].bytes_rep() {
        Some(b) => b.to_vec(),
        None => {
            let s = args[1].as_str();
            for (bi, c) in s.char_indices() {
                let cp = rtcl_unicode::surrogate_from_internal(c)
                    .unwrap_or_else(|| c as u32);
                if cp > 0xFF {
                    return Err(Error::Msg(format!(
                        "expected code point values below 0xff but value at byte offset {bi} was 0x{cp:x}"
                    )));
                }
            }
            s.as_bytes().to_vec()
        }
    };
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < raw.len() {
        if raw[i] == b'\\' && i + 1 < raw.len() && raw[i + 1] == b'x' {
            i += 2;
            let mut byte = 0u8;
            let mut digits = 0;
            while i < raw.len() && digits < 2 {
                if let Some(d) = (raw[i] as char).to_digit(16) {
                    byte = byte * 16 + d as u8;
                    i += 1;
                    digits += 1;
                } else {
                    break;
                }
            }
            if digits > 0 {
                out.push(byte);
            }
        } else {
            out.push(raw[i]);
            i += 1;
        }
    }
    // 原始字节 → **字符串载荷** 值（tclTest.c 造的是带非法 UTF-8 的
    // 字符串对象——串面走 Tcl_UtfToUniChar 宽容律，字节面 bytes_rep
    // 取原始字节；encoding-24.17 钉形 2026-12-14）。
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
    interp.eval(args[1].as_str())
}

/// `testsetplatform platform` — tclTest.c TestsetplatformCmd：平台
/// 标识覆写（unix/windows 切换——路径分隔符等平台面测试依赖）。
/// rtcl 承载 = 无操作（平台恒 unix；oracle 同值——unix 平台覆写无
/// 可观测差）。rtcl 主机面非虚拟化平台。
pub fn cmd_testsetplatform(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 2 {
        return Err(Error::wrong_args_with_usage(
            args[0].as_str(),
            2,
            args.len(),
            "platform",
        ));
    }
    let p = args[1].as_str();
    if p != "unix" && p != "windows" {
        return Err(Error::Msg(format!(
            "bad platform \"{}\": must be unix, or windows",
            p
        )));
    }
    Ok(Value::from_str(p))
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


/// registry CMD_TABLE 条目（register_entry 正规路径——command_order =
/// info commands 可列性 = tcltest testConstraint 检测依赖）。
pub fn cmd_test_bytelength_entry(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    cmd_testbytelength(interp, args)
}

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
