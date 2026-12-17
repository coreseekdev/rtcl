//! `::tcl::unsupported::icu::*` 的 C 侧对应物（N2/icu 面，2026-12-14）。
//!
//! oracle 的 tclIcu.c 对本机 ICU **dlopen**（libicuuc.so.NN + 同版
//! libicui18n.so.NN，NN 从 79 递减到 60——tclIcu.c:1307 TclIcuInit），
//! 装载成功即注册 6 个 C 侧命令（convertto/convertfrom/detect 需双库、
//! converters/aliases/normalize 仅 icuuc）。icu.tcl（stdlib Tcl 侧，
//! MANIFEST 冻结不可改）经 auto_index 装载后建 ensemble，tclToIcu/
//! icuToTcl 是 Tcl proc、经 C 侧 `aliases` 构映射——宿主侧只需 C 命令
//! 语义逐字节对齐（约束②：Tcl 侧实现不在 Rust 重复）。
//!
//! 本模块 = tclIcu.c 的 Rust 移植：符号表（IcuFindSymbol 的裸名→后缀
//! 粘性律）、IcuParseConvertOptions、convertto/convertfrom/normalize/
//! detect/converters/aliases 六命令。错误文本逐字节照抄（IcuError 的
//! "%s. ICU error (%d): %s" 形、errorCode `TCL ICU <u_errorName>`）。
//!
//! SAFETY：FFI 全部走 ICU C ABI 的文档签名（UChar = u16、UChar32 =
//! i32、显式长度）；句柄进程级常驻（oracle 的 TclIcuCleanup 引用计数
//! 在解释器生命周期内不触达 0——同一可观测形态），不在运行期卸载；
//! ICU 回调只取地址传给 ICU，不由 Rust 调用。

#![allow(non_snake_case, clippy::missing_safety_doc)]

use super::compat::{prefix_hit, render_choices};
use crate::error::{Error, ErrorCode, Result};
use crate::interp::commands::list::set_error_code;
use crate::interp::error_code as ec;
use crate::interp::Interp;
use crate::value::Value;
use std::os::raw::{c_char, c_int, c_void};

use super::fpmath::row_fns;

type UErrorCode = i32;
type UConverter = c_void;
type UNormalizer2 = c_void;
type UCharsetDetector = c_void;
type UCharsetMatch = c_void;
type UEnumeration = c_void;

row_fns! {
    fn icu_arity(args: &[Value], usage: &str) -> Error { Error::wrong_args_with_usage(args[0].as_str(), 1, args.len() - 1, usage) }
}

/// `UConverterFromUCallback` / `UConverterToUCallback` 的 ABI 形（只取
/// 地址传给 ICU，不由 Rust 调用）。
type UcnvCallback =
    unsafe extern "C" fn(*const c_void, *mut c_void, *const c_void, i32, i32, u32, *mut UErrorCode);

#[cfg(all(unix, not(target_arch = "wasm32")))]
extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

// glibc Linux 的 RTLD_NOW（Tcl_LoadFile 语义 = 立即解析）| RTLD_GLOBAL
//（C 侧同——ICU 数据加载有进程级全局态）。
#[allow(dead_code)]
const RTLD_NOW: c_int = 2;
#[allow(dead_code)]
const RTLD_GLOBAL: c_int = 0x100;

type CnvSetCallback = unsafe fn(
    *mut UConverter,
    Option<UcnvCallback>,
    *const c_void,
    *mut Option<UcnvCallback>,
    *mut *mut c_void,
    *mut UErrorCode,
);

macro_rules! syms_table {
    ($($field:ident : $ty:ty = $lib:ident $sym:literal),* $(,)?) => {
        struct Syms {
            $($field: $ty,)*
        }

        impl Syms {
            unsafe fn load(
                uc: *mut c_void,
                i18n: *mut c_void,
                suffix: &str,
            ) -> Option<Self> {
                $(
                    let ptr = if stringify!($lib) == "uc" { uc } else { i18n };
                    let $field: $ty =
                        std::mem::transmute(find_symbol(ptr, $sym, suffix)?);
                )*
                Some(Self { $($field,)* })
            }
        }
    };
}

syms_table! {
    u_errorName: unsafe fn(UErrorCode) -> *const c_char = uc "u_errorName",
    ucnv_open: unsafe fn(*const c_char, *mut UErrorCode) -> *mut UConverter = uc "ucnv_open",
    ucnv_close: unsafe fn(*mut UConverter) = uc "ucnv_close",
    ucnv_setFromUCallBack: CnvSetCallback = uc "ucnv_setFromUCallBack",
    ucnv_setToUCallBack: CnvSetCallback = uc "ucnv_setToUCallBack",
    ucnv_fromUChars: unsafe fn(*mut UConverter, *mut c_char, i32, *const u16, i32, *mut UErrorCode) -> i32 = uc "ucnv_fromUChars",
    ucnv_toUChars: unsafe fn(*mut UConverter, *mut u16, i32, *const c_char, i32, *mut UErrorCode) -> i32 = uc "ucnv_toUChars",
    ucnv_countAvailable: unsafe fn() -> i32 = uc "ucnv_countAvailable",
    ucnv_getAvailableName: unsafe fn(i32) -> *const c_char = uc "ucnv_getAvailableName",
    ucnv_countAliases: unsafe fn(*const c_char, *mut UErrorCode) -> u16 = uc "ucnv_countAliases",
    ucnv_getAlias: unsafe fn(*const c_char, u16, *mut UErrorCode) -> *const c_char = uc "ucnv_getAlias",
    from_u_stop: Option<UcnvCallback> = uc "UCNV_FROM_U_CALLBACK_STOP",
    to_u_stop: Option<UcnvCallback> = uc "UCNV_TO_U_CALLBACK_STOP",
    unorm2_getNFCInstance: unsafe fn(*mut UErrorCode) -> *const UNormalizer2 = uc "unorm2_getNFCInstance",
    unorm2_getNFDInstance: unsafe fn(*mut UErrorCode) -> *const UNormalizer2 = uc "unorm2_getNFDInstance",
    unorm2_getNFKCInstance: unsafe fn(*mut UErrorCode) -> *const UNormalizer2 = uc "unorm2_getNFKCInstance",
    unorm2_getNFKDInstance: unsafe fn(*mut UErrorCode) -> *const UNormalizer2 = uc "unorm2_getNFKDInstance",
    unorm2_normalize: unsafe fn(*const UNormalizer2, *const u16, i32, *mut u16, i32, *mut UErrorCode) -> i32 = uc "unorm2_normalize",
    uenum_close: unsafe fn(*mut UEnumeration) = uc "uenum_close",
    uenum_count: unsafe fn(*mut UEnumeration, *mut UErrorCode) -> i32 = uc "uenum_count",
    uenum_next: unsafe fn(*mut UEnumeration, *mut i32, *mut UErrorCode) -> *const c_char = uc "uenum_next",
    ucsdet_open: unsafe fn(*mut UErrorCode) -> *mut UCharsetDetector = i18n "ucsdet_open",
    ucsdet_close: unsafe fn(*mut UCharsetDetector) = i18n "ucsdet_close",
    ucsdet_setText: unsafe fn(*mut UCharsetDetector, *const c_char, i32, *mut UErrorCode) -> i32 = i18n "ucsdet_setText",
    ucsdet_detect: unsafe fn(*mut UCharsetDetector, *mut UErrorCode) -> *const UCharsetMatch = i18n "ucsdet_detect",
    ucsdet_detectAll: unsafe fn(*mut UCharsetDetector, *mut i32, *mut UErrorCode) -> *mut *const UCharsetMatch = i18n "ucsdet_detectAll",
    ucsdet_getName: unsafe fn(*const UCharsetMatch, *mut UErrorCode) -> *const c_char = i18n "ucsdet_getName",
    ucsdet_getAllDetectableCharsets: unsafe fn(*mut UCharsetDetector, *mut UErrorCode) -> *mut UEnumeration = i18n "ucsdet_getAllDetectableCharsets",
}

#[cfg(all(unix, not(target_arch = "wasm32")))]
unsafe fn dlopen_lib(name: &str) -> Option<*mut c_void> {
    let cname = std::ffi::CString::new(name).ok()?;
    let h = dlopen(cname.as_ptr(), RTLD_NOW | RTLD_GLOBAL);
    (!h.is_null()).then_some(h)
}

/// IcuFindSymbol 的裸名→`名+后缀` 粘性律（tclIcu.c:1258）：先试裸名
/// （无后缀构建），miss 再试 `名+NN`；粘性记忆省重试。
#[cfg(any(not(unix), target_arch = "wasm32"))]
fn find_symbol(_handle: *mut c_void, _name: &str, _suffix: &str) -> Option<*mut c_void> {
    None
}

#[cfg(all(unix, not(target_arch = "wasm32")))]
fn find_symbol(handle: *mut c_void, name: &str, suffix: &str) -> Option<*mut c_void> {
    use std::sync::atomic::{AtomicI8, Ordering};
    static STICKY: AtomicI8 = AtomicI8::new(0);
    let bare = std::ffi::CString::new(name).ok()?;
    let mode = STICKY.load(Ordering::Relaxed);
    unsafe {
        if mode <= 0 {
            let p = dlsym(handle, bare.as_ptr());
            if !p.is_null() {
                STICKY.store(-1, Ordering::Relaxed);
                return Some(p);
            }
        }
        if mode >= 0 {
            let full = std::ffi::CString::new(format!("{name}{suffix}")).ok()?;
            let p = dlsym(handle, full.as_ptr());
            if !p.is_null() {
                STICKY.store(1, Ordering::Relaxed);
                return Some(p);
            }
        }
    }
    None
}

/// oracle TclIcuInit 的库名环：libicuuc.so.NN + 同版 libicui18n.so.NN
/// （i18n 装载失败忽略——detect/convertto/from 只在双库齐时注册）。
/// 返回符号表 + 双库齐标志。
#[cfg(all(unix, not(target_arch = "wasm32")))]
unsafe fn load_library_pair(version: &str) -> Option<(Box<Syms>, bool)> {
    let uc = dlopen_lib(&format!("libicuuc.so.{version}"))?;
    let i18n = dlopen_lib(&format!("libicui18n.so.{version}"));
    let has_i18n = i18n.is_some();
    let i18n = i18n?;
    // tclIcu.c 的 icuversion = "_NN"（下划线在符号侧——ICU Linux 符号
    // = `名_NN`；文件名用 +1 偏移的 "NN"）。
    let syms = Syms::load(uc, i18n, &format!("_{version}"))?;
    Some((Box::new(syms), has_i18n))
}

#[cfg(all(unix, not(target_arch = "wasm32")))]
fn libs() -> Option<&'static Syms> {
    static L: std::sync::Mutex<Option<&'static Syms>> = std::sync::Mutex::new(None);
    let mut slot = L.lock().unwrap();
    if slot.is_none() {
        // TclIcuInit 的版本环：NN 从 79 递减到 60（tclIcu.c:1343）。
        let mut major = 79u8;
        loop {
            if let Some((syms, _)) = unsafe { load_library_pair(&major.to_string()) } {
                *slot = Some(Box::leak(syms));
                break;
            }
            if major <= 60 {
                break;
            }
            major -= 1;
        }
    }
    *slot
}

/// loadIcu 成功装载的系统 ICU 是否在席（misc.rs 的命令注册门禁——
/// oracle 同形：库缺席不注册命令）。非 unix/wasm 目标 = 恒否（dlopen
/// 面缺席——loadIcu 注册空，icu.test 的 icu 约束翻 0 = 跳过同形）。
#[cfg(all(unix, not(target_arch = "wasm32")))]
pub fn icu_available() -> bool {
    libs().is_some()
}

row_fns! {
    #[cfg(any(not(unix), target_arch = "wasm32"))]
    pub fn icu_available() -> bool { false }
}

// 非 unix/wasm 目标的符号表桩（命令不可达——icu_available 恒否 =
// loadIcu 不注册；Syms 类型体无 FFI，纯定义可编译）。
row_fns! {
    #[cfg(any(not(unix), target_arch = "wasm32"))]
    fn libs() -> Option<&'static Syms> { None }
}

/// IcuError（tclIcu.c:277）：`"%s. ICU error (%d): %s"`（无 message 时
/// 无 ". " 前缀）；errorCode = `TCL ICU <u_errorName>`。
fn icu_error(interp: &mut Interp, message: &str, code: UErrorCode) -> Error {
    let name = libs()
        .map(|s| unsafe { name_of(s, code) })
        .unwrap_or_default();
    set_error_code(interp, &ec::icu(&name));
    Error::Msg(format!(
        "{}{}ICU error ({code}): {name}",
        message,
        if message.is_empty() { "" } else { ". " }
    ))
}

unsafe fn name_of(s: &Syms, code: UErrorCode) -> String {
    let p = (s.u_errorName)(code);
    if p.is_null() {
        String::new()
    } else {
        cstr_owned(p)
    }
}

/// FunctionNotAvailableError（tclIcu.c:264）；errorCode
/// `TCL ICU UNSUPPORTED_OP`。
fn function_not_available(interp: &mut Interp) -> Error {
    set_error_code(interp, ec::TCL_ICU_UNSUPPORTED_OP);
    Error::runtime("ICU function not available", ErrorCode::Generic)
}

/// `Tcl_GetIndexFromObj` 的 unique-prefix 解析（exact 优先），错误文 =
/// `bad option "x": must be a, b, or c`（2 项 "a or b"——oracle 渲染形）。
fn get_index_from<'a>(
    word: &str,
    table: &[&'a str],
    msg: &str,
) -> std::result::Result<&'a str, Error> {
    prefix_hit(table, word).0.ok_or_else(|| {
        Error::Msg(format!(
            "bad {msg} \"{word}\": must be {}",
            render_choices(table)
        ))
    })
}

row_fns! {
    fn missing_option_value(args: &[Value], i: usize) -> Error { Error::Msg(format!("Missing value for option {}.", args[i - 1].as_str())) }
}

fn parse_profile(v: &str, strict: &mut bool) -> Result<()> {
    if v == "replace" {
        *strict = false;
    } else if v != "strict" {
        return Err(Error::Msg(format!("Invalid value \"{v}\" supplied for option \"-profile\". Must be \"strict\" or \"replace\".")));
    }
    Ok(())
}

/// IcuParseConvertOptions（tclIcu.c:967）：argc < 3 → WrongNumArgs
/// "?-profile PROFILE? ICUENCNAME STRING"；选项位于 args[1..len-2]
/// （C 的 objc -= 2 律——尾两词 = ICUENCNAME + STRING 固定位）；
/// `-failindex` 恒 "Option -failindex not implemented."；profile ∈
/// {strict, replace}。返回 (strict, 编码名, 数据词)。
fn parse_convert_options<'a>(args: &'a [Value]) -> Result<(bool, &'a str, &'a Value)> {
    if args.len() < 3 {
        return Err(icu_arity(args, "?-profile PROFILE? ICUENCNAME STRING"));
    }
    let mut strict = true;
    let mut i = 1usize;
    while i < args.len() - 2 {
        let opt = get_index_from(args[i].as_str(), &["-profile", "-failindex"], "option")?;
        i += 1;
        if i == args.len() - 2 {
            return Err(missing_option_value(args, i));
        }
        match opt {
            "-profile" => parse_profile(args[i].as_str(), &mut strict)?,
            _ => return Err(Error::Msg("Option -failindex not implemented.".into())),
        }
        i += 1;
    }
    Ok((strict, args[args.len() - 2].as_str(), &args[args.len() - 1]))
}

/// 字节承载（`Tcl_GetBytesFromObj`，tclCmdAH.c 同律）：byte-array rep
/// 取原始字节；**串**值按码点 latin1 出字节（>0xFF 码点报
/// `expected code point values below 0xff but value at byte offset <i>
/// was 0x<cp>`——encoding-24.16 同一机制族；rtcl 的 chan rb read 出
/// latin1 字符串值——串分支 latin1 化后与 oracle 的原始字节同域）。
fn bytes_of(v: &Value) -> std::result::Result<Vec<u8>, Error> {
    if let Some(b) = v.bytes_rep() {
        return Ok(b.to_vec());
    }
    v.as_str().chars().enumerate().map(|(i, c)| {
        let cp = rtcl_unicode::internal_to_external_cp(c);
        if cp > 0xFF { Err(Error::Msg(format!("expected code point values below 0xff but value at byte offset {i} was 0x{cp:x}"))) } else { Ok(cp as u8) }
    }).collect()
}

// utf-16 → String：replace 走 lossy（UCNV replace 同为 U+FFFD 注入），
// strict 遇未配对代理报错（编码层同款错文形状）。
row_fns! {
    fn utf16_to_string(units: &[u16], strict: bool) -> std::result::Result<String, Error> { match String::from_utf16(units) { Ok(s) => Ok(s), Err(_) if !strict => Ok(String::from_utf16_lossy(units)), Err(_) => Err(Error::Msg("unexpected byte sequence starting at index 0".into())) } }
}

/// ICU 输出缓冲的伸缩环（C 的 U_BUFFER_OVERFLOW 分支：以报告长度
/// 重试一次；仍错 = 真错误。警告（status < 0）按成功放行——C 的
/// U_STRING_NOT_TERMINATED_WARNING 同支）。UChar（u16）与字节版共用。
fn retry_buf<T: Copy + Default>(
    mut call: impl FnMut(*mut T, i32, *mut UErrorCode) -> i32,
) -> std::result::Result<Vec<T>, UErrorCode> {
    let mut cap: i32 = 64;
    loop {
        let mut buf = vec![T::default(); cap as usize];
        let mut status: UErrorCode = 0;
        let len = call(buf.as_mut_ptr(), cap, &mut status);
        if status <= 0 {
            buf.truncate(len.max(0) as usize);
            return Ok(buf);
        }
        if len > cap {
            cap = len;
        } else {
            return Err(status);
        }
    }
}

// 字节（char*，ucnv_fromUChars 的编码字节输出）版。
row_fns! {
    fn retry_u8(mut call: impl FnMut(*mut c_char, i32, *mut UErrorCode) -> i32) -> std::result::Result<Vec<u8>, UErrorCode> { retry_buf(|dst: *mut u8, cap, st| call(dst as *mut c_char, cap, st)) }
}

/// C 字符串化：内嵌 NUL 按首段截断（oracle 的 C 层 Tcl_GetString →
/// ucnv_open 同样在首个 NUL 截断）。
fn cstring_trunc(s: &str) -> std::ffi::CString {
    let bytes = s.as_bytes();
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    std::ffi::CString::new(&bytes[..end]).expect("prefix before NUL")
}

row_fns! {
    fn values_list(names: &[String]) -> Value { Value::from_list(&names.iter().map(|s| Value::from_str(s)).collect::<Vec<_>>()) }
}

unsafe fn cstr_owned(p: *const c_char) -> String {
    std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned()
}

unsafe fn cstr_value(p: *const c_char) -> Value {
    Value::from_str(&cstr_owned(p))
}

unsafe fn match_name(s: &Syms, m: *const UCharsetMatch) -> String {
    let mut status: UErrorCode = 0;
    let name = if m.is_null() {
        std::ptr::null()
    } else {
        (s.ucsdet_getName)(m, &mut status)
    };
    if name.is_null() || status > 0 {
        "unknown".to_string()
    } else {
        cstr_owned(name)
    }
}

struct Detector {
    syms: &'static Syms,
    ptr: *mut UCharsetDetector,
}

impl Drop for Detector {
    fn drop(&mut self) {
        unsafe { (self.syms.ucsdet_close)(self.ptr) };
    }
}

unsafe fn open_detector(interp: &mut Interp, s: &'static Syms) -> Result<Detector> {
    let mut status: UErrorCode = 0;
    let ptr = (s.ucsdet_open)(&mut status);
    if status > 0 || ptr.is_null() {
        return Err(icu_error(interp, "Could not open charset detector", status));
    }
    Ok(Detector { syms: s, ptr })
}

// ── 命令实现（tclIcu.c 对应物）───────────────────────────────────────

/// `IcuDetectObjCmd`（tclIcu.c:561）：
///   detect                    → 全部可探测字符集（DetectableEncodings）
///   detect BYTES ?-all?       → 最佳猜测 / 全部候选
pub fn cmd_detect(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() > 3 {
        return Err(icu_arity(args, "?bytes ?-all??"));
    }
    let Some(s) = libs() else {
        return Err(function_not_available(interp));
    };
    if args.len() == 1 {
        return detectable_encodings(interp, s);
    }
    let all = match args.get(2) {
        None => false,
        Some(v) if v.as_str() == "-all" => true,
        Some(v) => {
            return Err(Error::Msg(format!(
                "Invalid option {}, must be \"-all\"",
                v.as_str()
            )))
        }
    };
    // SAFETY: 指针域 = ICU 文档生命周期（open…close 界内使用）。
    let detector = unsafe { open_detector(interp, s)? };
    unsafe {
        let csd = detector.ptr;
        let mut status: UErrorCode = 0;
        let bytes = bytes_of(&args[1])?;
        (s.ucsdet_setText)(
            csd,
            bytes.as_ptr() as *const c_char,
            bytes.len() as i32,
            &mut status,
        );
        if status > 0 {
            return Err(icu_error(interp, "Could not set detection text", status));
        }
        let names: Vec<String> = if all {
            let mut n: i32 = 0;
            let matches = (s.ucsdet_detectAll)(csd, &mut n, &mut status);
            if status > 0 || n == 0 {
                return Err(icu_error(interp, "Could not detect character set", status));
            }
            collect_names(s, matches, n as usize)
        } else {
            let m = (s.ucsdet_detect)(csd, &mut status);
            if status > 0 || m.is_null() {
                return Err(icu_error(interp, "Could not detect character set", status));
            }
            // 单匹配 = 指针即匹配本体（非数组）——直接取名牌。
            vec![match_name(s, m)]
        };
        Ok(values_list(&names))
    }
}

/// ucsdet_getName 逐项（失败项落 "unknown"——C 同）。
unsafe fn collect_names(s: &Syms, matches: *mut *const UCharsetMatch, n: usize) -> Vec<String> {
    (0..n).map(|i| match_name(s, *matches.add(i))).collect()
}

/// `DetectableEncodings`（tclIcu.c:386）：全部可探测字符集枚举。
fn detectable_encodings(interp: &mut Interp, s: &'static Syms) -> Result<Value> {
    let detector = unsafe { open_detector(interp, s)? };
    unsafe {
        let csd = detector.ptr;
        let mut status: UErrorCode = 0;
        let en = (s.ucsdet_getAllDetectableCharsets)(csd, &mut status);
        if status > 0 || en.is_null() {
            return Err(icu_error(
                interp,
                "Could not get list of detectable encodings",
                status,
            ));
        }
        let count = (s.uenum_count)(en, &mut status);
        if status > 0 {
            (s.uenum_close)(en);
            return Err(icu_error(
                interp,
                "Could not get charset enumerator count",
                status,
            ));
        }
        let names: Vec<String> = (0..count)
            .map(|_| {
                let mut len: i32 = 0;
                let name = (s.uenum_next)(en, &mut len, &mut status);
                if name.is_null() || status > 0 {
                    status = 0;
                    "unknown".to_string()
                } else {
                    cstr_owned(name)
                }
            })
            .collect();
        (s.uenum_close)(en);
        Ok(values_list(&names))
    }
}

/// `IcuConverterNamesObjCmd`（tclIcu.c:607）：`icu converters` → 全部
/// 转换器名册（ucnv_countAvailable × getAvailableName）。
pub fn cmd_converters(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 1 {
        // Tcl_WrongNumArgs 的空 usage 渲染 = 尾空格（oracle 钉形
        // `should be "::tcl::unsupported::icu::converters "`——
        // icu_load_matrix 钉形；cmd_load_icu 同形）。
        set_error_code(interp, ec::TCL_WRONGARGS);
        return Err(Error::runtime(
            format!("wrong # args: should be \"{} \"", args[0].as_str()),
            ErrorCode::InvalidOp,
        ));
    }
    let Some(s) = libs() else {
        return Err(function_not_available(interp));
    };
    unsafe {
        let count = (s.ucnv_countAvailable)();
        if count <= 0 {
            return Ok(Value::empty());
        }
        let names: Vec<Value> = (0..count)
            .filter_map(|i| {
                let name = (s.ucnv_getAvailableName)(i);
                (!name.is_null()).then(|| cstr_value(name))
            })
            .collect();
        Ok(Value::from_list(&names))
    }
}

/// `IcuConverterAliasesObjCmd`（tclIcu.c:656）：`icu aliases name` →
/// 别名清单（歧义警告项跳过——C 同支）。
pub fn cmd_aliases(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 2 {
        return Err(icu_arity(args, "convertername"));
    }
    let Some(s) = libs() else {
        return Err(function_not_available(interp));
    };
    unsafe {
        let cname = cstring_trunc(args[1].as_str());
        let mut status: UErrorCode = 0;
        let count = (s.ucnv_countAliases)(cname.as_ptr(), &mut status);
        if status > 0 {
            return Err(icu_error(interp, "Could not get aliases", status));
        }
        if count == 0 {
            return Ok(Value::empty());
        }
        let out: Vec<Value> = (0..count)
            .filter_map(|i| {
                let mut st: UErrorCode = 0;
                let alias = (s.ucnv_getAlias)(cname.as_ptr(), i, &mut st);
                (st <= 0 && !alias.is_null()).then(|| cstr_value(alias))
            })
            .collect();
        Ok(Value::from_list(&out))
    }
}

/// `IcuNormalizeObjCmd`（tclIcu.c:1139）：
///   normalize ?-profile PROFILE? ?-mode MODE? STRING
/// profile strict（缺省）/replace 只影响 ill-formed 承载；mode 缺省
/// nfc（GetIndexFromObj normalizationForms）。
pub fn cmd_normalize(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(icu_arity(args, "?-profile PROFILE? ?-mode MODE? STRING"));
    }
    let Some(s) = libs() else {
        return Err(function_not_available(interp));
    };
    let mut strict = true;
    let mut mode = "nfc";
    let mut i = 1usize;
    while i < args.len() - 1 {
        let opt = get_index_from(args[i].as_str(), &["-profile", "-mode"], "option")?;
        i += 1;
        if i == args.len() - 1 {
            return Err(missing_option_value(args, i));
        }
        if opt == "-profile" {
            parse_profile(args[i].as_str(), &mut strict)?;
        } else {
            mode = get_index_from(
                args[i].as_str(),
                &["nfc", "nfd", "nfkc", "nfkd"],
                "normalization mode",
            )?;
        }
        i += 1;
    }
    let text = args[args.len() - 1].as_str();
    let utf16: Vec<u16> = text.encode_utf16().collect();
    // SAFETY: normalizer 实例由 ICU 进程级缓存持有（getNFCInstance 等），
    // 归 ICU 所有，不需释放。
    unsafe {
        let mut status: UErrorCode = 0;
        let normalizer = match mode {
            "nfc" => (s.unorm2_getNFCInstance)(&mut status),
            "nfd" => (s.unorm2_getNFDInstance)(&mut status),
            "nfkc" => (s.unorm2_getNFKCInstance)(&mut status),
            _ => (s.unorm2_getNFKDInstance)(&mut status),
        };
        if status > 0 || normalizer.is_null() {
            return Err(icu_error(interp, "Could not get ICU normalizer", status));
        }
        let norm = retry_buf(|dst: *mut u16, cap, st| {
            (s.unorm2_normalize)(normalizer, utf16.as_ptr(), utf16.len() as i32, dst, cap, st)
        })
        .map_err(|code| icu_error(interp, "String normalization failed", code))?;
        Ok(Value::from_str(&utf16_to_string(&norm, strict)?))
    }
}

/// `IcuConverttoObjCmd` / `IcuConvertfromObjCmd` (tclIcu.c): string ↔
/// ICU bytes through a converter, with strict STOP callbacks and the C
/// error messages.
fn cmd_convert(interp: &mut Interp, args: &[Value], to_bytes: bool) -> Result<Value> {
    let (strict, enc, data) = parse_convert_options(args)?;
    let Some(s) = libs() else {
        return Err(function_not_available(interp));
    };
    let (utf16, bytes): (Vec<u16>, Vec<u8>) = if to_bytes {
        (data.as_str().encode_utf16().collect(), Vec::new())
    } else {
        (Vec::new(), bytes_of(data)?)
    };
    // SAFETY: conv 生命周期 open…close 界内。
    unsafe {
        let cname = cstring_trunc(enc);
        let mut status: UErrorCode = 0;
        let conv = (s.ucnv_open)(cname.as_ptr(), &mut status);
        if conv.is_null() || status > 0 {
            return Err(icu_error(
                interp,
                "Could not get encoding converter",
                status,
            ));
        }
        if strict {
            status = 0;
            let _ = if to_bytes {
                (s.ucnv_setFromUCallBack)(
                    conv,
                    s.from_u_stop,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut status,
                )
            } else {
                (s.ucnv_setToUCallBack)(
                    conv,
                    s.to_u_stop,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut status,
                )
            };
            if status > 0 {
                (s.ucnv_close)(conv);
                return Err(icu_error(
                    interp,
                    "Could not set conversion callback",
                    status,
                ));
            }
        }
        let out = if to_bytes {
            retry_u8(|dst, cap, st| {
                (s.ucnv_fromUChars)(conv, dst, cap, utf16.as_ptr(), utf16.len() as i32, st)
            })
            .map(Value::from_bytes)
            .map_err(|code| icu_error(interp, "ICU error while encoding", code))
        } else {
            let raw = bytes.as_ptr() as *const c_char;
            retry_buf(|dst: *mut u16, cap, st| {
                (s.ucnv_toUChars)(conv, dst, cap, raw, bytes.len() as i32, st)
            })
            .map_err(|code| icu_error(interp, "ICU error while decoding", code))
            .and_then(|units| utf16_to_string(&units, strict).map(|t| Value::from_str(&t)))
        };
        (s.ucnv_close)(conv);
        out
    }
}

// `IcuConverttoObjCmd`（tclIcu.c:1095）：string → UTF-16 → ucnv → 字节
// （strict 装置 STOP 回调；错误文 = C 同名两支）。
row_fns! {
    pub fn cmd_convertto(interp: &mut Interp, args: &[Value]) -> Result<Value> { cmd_convert(interp, args, true) }
}

// `IcuConvertfromObjCmd`（tclIcu.c:1045）：bytes → ucnv → UTF-16 → string
// （strict 装置 STOP 回调；错误文 = C 同名两支）。
row_fns! {
    pub fn cmd_convertfrom(interp: &mut Interp, args: &[Value]) -> Result<Value> { cmd_convert(interp, args, false) }
}
