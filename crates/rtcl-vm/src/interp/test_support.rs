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
    // \xNN；其余字节原样通过。
    let raw: Vec<u8> = match args[1].bytes_rep() {
        Some(b) => b.to_vec(),
        None => args[1].as_str().as_bytes().to_vec(),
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
    // Tcl_NewStringObj(p, n)（tclTest.c TestbytestringCmd）：字节经
    // Tcl 宽表 UTF-8 解码成**字符串**值——宽容表（C0 80 过长形 →
    // U+0000、ED A0-BF 代理三字节、F0-F7 四字节；截断/坏续字节落
    // latin1 单字节）。utf.test 1.x/10.x 的
    // `testbytestring \xC3\xA0 eq "\xE0"` 钉形依赖；byte-array 面
    // （解析器 ByteLiteral）不走此路径。
    let mut out_s = String::new();
    let mut i = 0usize;
    let n = out.len();
    while i < n {
        let b = out[i];
        let (cp, adv) = if b < 0x80 {
            (b as u32, 1usize)
        } else if (0xC0..=0xDF).contains(&b)
            && i + 1 < n
            && (0x80..=0xBF).contains(&out[i + 1])
        {
            ((((b & 0x1F) as u32) << 6) | (out[i + 1] & 0x3F) as u32, 2)
        } else if (0xE0..=0xEF).contains(&b)
            && i + 2 < n
            && (0x80..=0xBF).contains(&out[i + 1])
            && (0x80..=0xBF).contains(&out[i + 2])
        {
            (
                (((b & 0x0F) as u32) << 12)
                    | (((out[i + 1] & 0x3F) as u32) << 6)
                    | (out[i + 2] & 0x3F) as u32,
                3,
            )
        } else if (0xF0..=0xF4).contains(&b)
            && i + 3 < n
            && (0x80..=0xBF).contains(&out[i + 1])
            && (0x80..=0xBF).contains(&out[i + 2])
            && (0x80..=0xBF).contains(&out[i + 3])
            // 过长/溢出 4 字节形拒收（Tcl_UtfToUniChar：F0 首续 ≥ 0x90、
            // F4 首续 ≤ 0x8F；utf-2.10/2.11——拒收后逐字节回落）。
            && match b {
                0xF0 => out[i + 1] >= 0x90,
                0xF4 => out[i + 1] <= 0x8F,
                _ => true,
            }
        {
            (
                (((b & 0x07) as u32) << 18)
                    | (((out[i + 1] & 0x3F) as u32) << 12)
                    | (((out[i + 2] & 0x3F) as u32) << 6)
                    | (out[i + 3] & 0x3F) as u32,
                4,
            )
        } else {
            (b as u32, 1)
        };
        out_s.push(rtcl_unicode::surrogate_to_internal(cp));
        i += adv;
    }
    // 双表示：串形 = 解码文本（eq 面——utf.test 钉形）；Bytes rep =
    // 原始字节（binary 面 + 写路径的 EILSEQ 判废——io-60.1 的
    // `puts ABC[testbytestring \xE2]` 写失败面）。tclsh 的
    // TestbytestringCmd 是纯 Tcl_NewStringObj——rtcl 的双表示是
    // superset（写判废需要字节侧在案）。
    Ok(Value::from_bytes_decoded(out, out_s))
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
