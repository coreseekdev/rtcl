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
use crate::types::fn_rows;
use crate::value::Value;

fn wrong_usage(args: &[Value], expected: usize, usage: &str) -> Error {
    Error::wrong_args_with_usage(args[0].as_str(), expected, args.len(), usage)
}

// `testbytestring bytearray` — tclTest.c TestbytestringCmd:
// `Tcl_GetBytesFromObj` 取字节（串表示逐码点必须 ≤0xff，否则报
// `expected code point values below 0xff but value at byte offset <n>
// was 0x<cp>`——offset = 已产出的字节数/码点数，tclBinary.c
// MakeByteArray），再 `Tcl_NewStringObj(p, n)` 回落为带原始字节载荷
// 的字符串值（lenient 串形 + raw bytes rep）。
/// `testbytestring bytearray` — tclTest.c TestbytestringCmd:
/// `Tcl_GetBytesFromObj` 取字节（串表示逐码点必须 ≤0xff，否则报
/// `expected code point values below 0xff but value at byte offset <n>
/// was 0x<cp>`——offset = 已产出的字节数/码点数，tclBinary.c
/// MakeByteArray），再 `Tcl_NewStringObj(p, n)` 回落为带原始字节载荷
/// 的字符串值（lenient 串形 + raw bytes rep）。
pub fn cmd_testbytestring(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 2 {
        return Err(wrong_usage(args, 2, "bytearray"));
    }
    let s = args[1].as_str();
    for (out_idx, c) in s.chars().enumerate() {
        let cp = rtcl_unicode::internal_to_external_cp(c);
        if cp > 0xFF {
            crate::interp::commands::list::set_error_code(
                interp,
                crate::interp::error_code::TCL_VALUE_BYTES,
            );
            return Err(Error::Msg(format!("expected code point values below 0xff but value at byte offset {out_idx} was 0x{cp:x}")));
        }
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
        return Err(wrong_usage(args, 2, "script ?global?"));
    }
    if args.len() == 3 && args[2].as_str() != "global" {
        return Err(Error::Msg(format!(
            "bad value \"{}\": must be global",
            args[2].as_str()
        )));
    }
    let cl = args[1].cl_locs();
    interp.arm_file_script();
    let eval = |interp: &mut Interp, cl| {
        interp.eval_site_script_prov(
            crate::interp::eval_site::EvalSite::EvalString,
            args[1].as_str(),
            cl,
            crate::interp::tip280::CmdFrameKind::Eval,
            None,
            1,
        )
    };
    if args.len() == 3 {
        let saved = (
            interp.frames.take_vec(),
            interp.ns_take_frames(),
            std::mem::replace(&mut interp.phys_call_frame, (0, None, None)),
            interp.replace_current_namespace(interp.ns_root),
        );
        let r = eval(interp, cl);
        let (frames, ns_frames, phys, saved_ns) = saved;
        interp.frames.replace_vec(frames);
        interp.sync_frame_stack_depth();
        interp.ns_restore_frames(ns_frames);
        interp.phys_call_frame = phys;
        interp.replace_current_namespace(saved_ns);
        return r;
    }
    eval(interp, cl)
}

// `testsetplatform platform` — tclTest.c TestsetplatformCmd：平台
// 标识覆写（unix/windows 切换——路径分隔符等平台面测试依赖）。
// rtcl 承载 = 无操作（平台恒 unix；oracle 同值——unix 平台覆写无
// 可观测差）。rtcl 主机面非虚拟化平台。
pub fn cmd_testsetplatform(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 2 {
        return Err(wrong_usage(args, 2, "platform"));
    }
    let p = args[1].as_str();
    interp.virtual_platform_windows = if "unix".starts_with(p) {
        false
    } else if "windows".starts_with(p) {
        true
    } else {
        return Err(Error::Msg(
            "unsupported platform: should be one of unix, or windows".to_string(),
        ));
    };
    Ok(Value::empty())
}

// `testgetplatform` — tclTest.c TestgetplatformCmd: returns the current
// (possibly test-switched) platform name.
pub fn cmd_testgetplatform(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 1 {
        return Err(wrong_usage(args, 1, ""));
    }
    Ok(Value::from_str(if interp.virtual_platform_windows {
        "windows"
    } else {
        "unix"
    }))
}

// `testbytelength string` — 字节长度（非字符长度——binary 面的字
// 节级测试依赖）。
pub fn cmd_testbytelength(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 2 {
        return Err(wrong_usage(args, 2, "string"));
    }
    Ok(Value::from_int(args[1].as_str().len() as i64))
}

// 注册 test 支持命令（feature flag `test-support` 门控，registry 调
// 用）：note_new_command 维护 command_order（info commands 可列性 =
// tcltest testConstraint 检测依赖）。

// `testpreferstable` — tclTest.c TestpreferstableCmd：当前 interp 的
// `package prefer` 置回 stable（无条件覆盖，无视粘性下移——测试装置
// 语义，非 `package prefer stable` 的粘性面）。存在动机（tclTest.c
// 注释）：环境里 TCL_PKG_PREFER_LATEST 在席时仍可测 stable 路径。
// package.test 的 testConstraint 依其在席性解锁 15.x 族。
#[cfg(feature = "package")]
pub fn cmd_testpreferstable(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 1 {
        return Err(wrong_usage(args, 1, ""));
    }
    interp.pkg.package_prefer = "stable".to_string();
    Ok(Value::empty())
}

// Tcltest 静态库 init proc（tclTest.c Tcltest_Init/SafeInit 的
// TestCommonInit 段对应物，dynmod::static_libraries 引用）：
// `package provide tcl::test <patchlevel>`（tclTest.c:544
// Tcl_PkgProvideEx，core-9-1-0 的 TCL_PATCH_LEVEL = "9.1.0"）+
// test 命令表注册（registry::register_test_support 单源双入口）。
// SafeInit 同面（tclTest.c:833-839 SafeInit 同走 TestCommonInit）。
#[cfg(all(feature = "test-support", feature = "package"))]
pub fn tcltest_init(interp: &mut Interp) -> Result<()> {
    interp
        .pkg
        .packages
        .insert("tcl::test".to_string(), "9.1.0".to_string());
    interp.register_test_support();
    Ok(())
}

/// Tcl 9 内部字符串表示的字节：NUL 走 Modified-UTF-8 `C0 80`，孤立代理
/// 回 3 字节 ED.. 形；普通码点标准 UTF-8（utf.test / encoding-15.3）。
fn tcl_string_bytes(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() + 4);
    for c in s.chars() {
        if c == '\0' {
            out.extend_from_slice(&[0xC0, 0x80]);
        } else if let Some(sur) = rtcl_unicode::surrogate_from_internal(c) {
            out.push(0xE0 | (sur >> 12) as u8);
            out.push(0x80 | ((sur >> 6) & 0x3F) as u8);
            out.push(0x80 | (sur & 0x3F) as u8);
        } else {
            let mut buf = [0u8; 4];
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        }
    }
    out
}

/// 值的 Tcl 字符串表示字节（C `Tcl_GetStringFromObj` 对位）：字节/原样
/// 串 rep 保留原始字节，普通字符串走内部 Modified-UTF-8。
fn value_tcl_bytes(v: &Value) -> Vec<u8> {
    match v.bytes_rep() {
        Some(b) => b.to_vec(),
        None => tcl_string_bytes(v.as_str()),
    }
}

const UTF_TOTAL_BYTES: [u8; 256] = {
    let mut t = [1u8; 256];
    let mut i = 0;
    while i < 256 {
        t[i] = match i {
            0xC0 => 2,
            0xC1 => 1,
            0xC2..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF4 => 4,
            _ => 1,
        };
        i += 1;
    }
    t
};

fn utf_invalid(src: &[u8]) -> bool {
    let b = src[0];
    if (b & 0xC3) == 0xC0 {
        const BOUNDS: [u8; 28] = [
            0x80, 0x80, 0x80, 0xBF, 0x80, 0xBF, 0x80, 0xBF, 0x80, 0xBF, 0x80, 0xBF, 0x80, 0xBF,
            0x80, 0xBF, 0xA0, 0xBF, 0x80, 0xBF, 0x80, 0xBF, 0x80, 0xBF, 0x90, 0xBF, 0x80, 0x8F,
        ];
        let idx = ((b - 0xC0) >> 1) as usize;
        let next = src.get(1).copied().unwrap_or(0xA0);
        if next < BOUNDS[idx] || next > BOUNDS[idx + 1] {
            return true;
        }
    }
    false
}

fn tcl_utf_next(src: &[u8]) -> usize {
    let b = src.first().copied().unwrap_or(0);
    if (b & 0xC0) == 0x80 {
        let mut p = 1usize;
        if src.get(p).is_some_and(|x| x & 0xC0 == 0x80) {
            p += 1;
            if src.get(p).is_some_and(|x| x & 0xC0 == 0x80) {
                p += 1;
            }
        }
        return p;
    }
    let left = UTF_TOTAL_BYTES[b as usize] as usize;
    let mut next = 1usize;
    let mut remaining = left - 1;
    while remaining > 0 {
        remaining -= 1;
        if src.get(next).is_none_or(|x| x & 0xC0 != 0x80) {
            return 1;
        }
        next += 1;
    }
    if next == 1 || utf_invalid(src) {
        return 1;
    }
    next
}

fn tcl_utf_prev(bytes: &[u8], offset: usize) -> usize {
    if offset <= 1 {
        return 0;
    }
    let fallback = offset - 1;
    let mut look = fallback;
    let mut trail = 0usize;
    loop {
        let b = bytes[look];
        if b < 0x80 {
            return fallback;
        }
        if b >= 0xC0 {
            if trail == 0 || trail >= UTF_TOTAL_BYTES[b as usize] as usize {
                return fallback;
            }
            if utf_invalid(&bytes[look..]) {
                return fallback;
            }
            return look;
        }
        trail += 1;
        if look == 0 {
            return fallback;
        }
        look -= 1;
        if trail >= 4 {
            return fallback;
        }
    }
}

/// `teststringbytes value` — tclTest.c TeststringbytesCmd：返回参数
/// 字符串表示的字节序列（bytearray）。
pub fn cmd_teststringbytes(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 2 {
        return Err(wrong_usage(args, 2, "value"));
    }
    Ok(Value::from_bytes(value_tcl_bytes(&args[1])))
}

/// `testutfnext ?-bytestring? bytes` — tclTest.c TestUtfNextCmd：在带
/// A0 护栏的缓冲区上验证 Tcl_UtfNext 的步进字节数。
pub fn cmd_testutfnext(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 2 {
        return Err(wrong_usage(args, 2, "?-bytestring? bytes"));
    }
    let raw = value_tcl_bytes(&args[1]);
    if raw.len() > 28 {
        return Err(Error::Msg(
            "\"testutfnext\" can only handle 28 bytes".to_string(),
        ));
    }
    let mut padded = vec![0xA0u8; raw.len() + 8];
    padded[1..1 + raw.len()].copy_from_slice(&raw);
    Ok(Value::from_int(tcl_utf_next(&padded[1..]) as i64))
}

/// `testutfprev bytes ?offset?` — tclTest.c TestUtfPrevCmd 对位。
pub fn cmd_testutfprev(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 || args.len() > 3 {
        return Err(wrong_usage(args, 2, "bytes ?offset?"));
    }
    let raw = value_tcl_bytes(&args[1]);
    let offset = if args.len() == 3 {
        let s = args[2].as_str().trim();
        let n = crate::interp::commands::list::tcl_get_int(s)
            .ok_or_else(|| Error::Msg(format!("expected integer but got \"{}\"", s)))?;
        if n < 0 {
            0usize
        } else {
            (n as usize).min(raw.len())
        }
    } else {
        raw.len()
    };
    Ok(Value::from_int(tcl_utf_prev(&raw, offset) as i64))
}

fn tcl_index_value(s: &str, end_value: usize) -> Option<i64> {
    let t = s.trim();
    if t == "end" {
        return Some(end_value as i64);
    }
    for (op, base) in [("end-", end_value as i64), ("end+", end_value as i64)] {
        if let Some(rest) = t.strip_prefix(op) {
            let n: i64 = rest.trim().parse().ok()?;
            return Some(if op == "end-" { base - n } else { base + n });
        }
    }
    t.parse().ok()
}

fn tcl_complete(b: u8, remaining: usize) -> bool {
    let need = match b {
        0x80..=0xBF => 3,
        0xC0 => 2,
        0xC1 => 1,
        0xC2..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF4 => 4,
        _ => 1,
    };
    remaining >= need
}

fn decode_utf_char(bytes: &[u8], i: usize) -> (u32, usize) {
    let b = bytes.get(i).copied().unwrap_or(0);
    let cont = |j: usize| bytes.get(j).is_some_and(|x| x & 0xC0 == 0x80);
    match b {
        0x00..=0x7F => (b as u32, 1),
        0xC0 if bytes.get(i + 1) == Some(&0x80) => (0, 2),
        0xC2..=0xDF if cont(i + 1) => (
            (((b & 0x1F) as u32) << 6) | ((bytes[i + 1] & 0x3F) as u32),
            2,
        ),
        0xE0..=0xEF if cont(i + 1) && cont(i + 2) => (
            (((b & 0x0F) as u32) << 12)
                | (((bytes[i + 1] & 0x3F) as u32) << 6)
                | ((bytes[i + 2] & 0x3F) as u32),
            3,
        ),
        0xF0..=0xF4 if cont(i + 1) && cont(i + 2) && cont(i + 3) => (
            (((b & 0x07) as u32) << 18)
                | (((bytes[i + 1] & 0x3F) as u32) << 12)
                | (((bytes[i + 2] & 0x3F) as u32) << 6)
                | ((bytes[i + 3] & 0x3F) as u32),
            4,
        ),
        _ => (b as u32, 1),
    }
}

/// `testnumutfchars bytes ?limit?` — tclTest.c TestNumUtfCharsCmd。
pub fn cmd_testnumutfchars(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 || args.len() > 3 {
        return Err(wrong_usage(args, 2, "bytes ?limit?"));
    }
    let raw = value_tcl_bytes(&args[1]);
    let num_bytes = raw.len();
    let limit = if args.len() == 3 {
        let mut lim = tcl_index_value(args[2].as_str(), num_bytes)
            .ok_or_else(|| Error::Msg(format!("bad index \"{}\"", args[2].as_str())))?;
        if lim > (num_bytes + 1) as i64 {
            lim = (num_bytes + 1) as i64;
        }
        lim.max(0) as usize
    } else {
        num_bytes
    };
    let mut i = 0usize;
    let mut count = 0usize;
    while i < limit {
        let remaining = limit - i;
        let b = raw.get(i).copied().unwrap_or(0);
        if tcl_complete(b, remaining) {
            let (_, used) = decode_utf_char(&raw, i);
            i += used.min(remaining).max(1);
        } else {
            i += 1;
        }
        count += 1;
    }
    Ok(Value::from_int(count as i64))
}

/// `testgetunichar string index` — tclTest.c TestGetUniCharCmd。
pub fn cmd_testgetunichar(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 3 {
        return Err(wrong_usage(args, 3, "string index"));
    }
    let idx = crate::interp::commands::list::tcl_get_int(args[2].as_str())
        .ok_or_else(|| Error::Msg(format!("expected integer but got \"{}\"", args[2].as_str())))?;
    if idx < 0 {
        return Ok(Value::from_int(-1));
    }
    let s = args[1].as_str();
    match s.chars().nth(idx as usize) {
        Some(c) => Ok(Value::from_int(c as i64)),
        None => Ok(Value::from_int(-1)),
    }
}

fn test_find_bytes(args: &[Value], last: bool) -> Result<Value> {
    if args.len() < 2 {
        return Err(wrong_usage(args, 2, "string ?char?"));
    }
    let raw = value_tcl_bytes(&args[1]);
    let ch = if args.len() == 3 {
        crate::interp::commands::list::tcl_get_int(args[2].as_str()).ok_or_else(|| {
            Error::Msg(format!("expected integer but got \"{}\"", args[2].as_str()))
        })? as u32
    } else {
        -1i64 as u32
    };
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    let mut i = 0usize;
    let mut hit: Option<usize> = None;
    while i <= end {
        let (cp, used) = if i < end {
            decode_utf_char(&raw, i)
        } else {
            (0u32, 1)
        };
        if cp == ch {
            hit = Some(i);
            if !last {
                break;
            }
        }
        if i >= end {
            break;
        }
        i += used.max(1);
    }
    match hit {
        Some(pos) => Ok(Value::from_string_bytes(raw[pos..end].to_vec())),
        None => Ok(Value::from_str("")),
    }
}

/// `testfindfirst string ?char?` — Tcl_UtfFindFirst 探针。
pub fn cmd_testfindfirst(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    test_find_bytes(args, false)
}

/// `testfindlast string ?char?` — Tcl_UtfFindLast 探针。
pub fn cmd_testfindlast(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    test_find_bytes(args, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf_next_and_prev_match_tcl_edges() {
        assert_eq!(tcl_utf_next(&[0x41]), 1);
        assert_eq!(tcl_utf_next(&[0xD0, 0xA0]), 2);
        assert_eq!(tcl_utf_next(&[0xD0, 0x47]), 1);
        assert_eq!(tcl_utf_next(&[0xE8, 0xA0, 0xA0]), 3);
        assert_eq!(tcl_utf_next(&[0xA0, 0xA0, 0x00]), 2);
        assert_eq!(tcl_utf_prev(b"A\xF8", 2), 1);
        assert_eq!(tcl_utf_prev(b"A\xD0\xA0", 3), 1);
        assert_eq!(tcl_utf_prev(b"A\xF4\x90\x80\x80", 3), 2);
    }

    #[test]
    fn stringbytes_encodes_modified_nul() {
        let mut interp = Interp::new();
        let r = interp
            .eval("binary scan [teststringbytes \\x00] H* z; set z")
            .unwrap();
        assert_eq!(r.as_str(), "c080");
    }
}
