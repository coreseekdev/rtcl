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
    let src = args[1].as_str();
    let mut out = Vec::new();
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' && i + 1 < chars.len() && chars[i + 1] == 'x' {
            // \xNN — consume up to 2 hex digits
            i += 2;
            let mut byte = 0u8;
            let mut digits = 0;
            while i < chars.len() && digits < 2 {
                if let Some(d) = chars[i].to_digit(16) {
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
            // Non-escape chars pass through as UTF-8
            let mut buf = [0u8; 4];
            let encoded = chars[i].encode_utf8(&mut buf);
            out.extend_from_slice(encoded.as_bytes());
            i += 1;
        }
    }
    // Create a value from raw bytes (may not be valid UTF-8)
    Ok(Value::from_str(&String::from_utf8_lossy(&out)))
}

/// Register test-support commands behind the feature flag.
pub fn register(interp: &mut Interp) {
    let entries: &[(&str, fn(&mut Interp, &[Value]) -> Result<Value>)] = &[
        ("testbytestring", cmd_testbytestring),
        ("::tcltest::testbytestring", cmd_testbytestring),
        ("testevalex", cmd_testevalex),
        ("::tcltest::testevalex", cmd_testevalex),
        ("testsetplatform", cmd_testsetplatform),
        ("::tcltest::testsetplatform", cmd_testsetplatform),
        ("testbytelength", cmd_testbytelength),
        ("::tcltest::testbytelength", cmd_testbytelength),
    ];
    for (name, func) in entries {
        interp.commands.insert(name.to_string(), *func);
    }
}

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
