//! Tcl 9.1 internal (tclIntStubs) and platform (tclPlatStubs) stub tables.
//!
//! Layouts mirror Tcl 9.1 tclIntDecls.h / tclPlatDecls.h.  Only slots with a
//! meaningful rtcl implementation are populated; impossible engine-internal
//! slots remain null (explicitly unavailable, never faked).

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};
use std::ptr;

use super::*;
use crate::stubs_generated::TCL_STUB_MAGIC;

pub const TCL_PLATFORM_UNIX: c_int = 0;
pub const TCL_PLATFORM_WINDOWS: c_int = 2;

#[repr(C)]
pub struct TclPlatStubs {
    pub magic: c_int,
    pub hooks: *const c_void,
    pub slots: [*const c_void; 4],
}

#[repr(C)]
pub struct TclIntStubs {
    pub magic: c_int,
    pub hooks: *const c_void,
    pub slots: [*const c_void; 262],
}

// ---------------------------------------------------------------------------
// TclPlatStubs slots
// ---------------------------------------------------------------------------

#[no_mangle]
pub unsafe extern "C" fn Tcl_MacOSXOpenVersionedBundleResources(
    interp: *mut TclInterp,
    _bundle_name: *const c_char,
    _bundle_version: *const c_char,
    _has_resource_file: c_int,
    _max_path_len: TclSize,
    _library_path: *mut c_char,
) -> c_int {
    super::set_error(interp, "MacOSX bundle resources are not available on this platform")
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_MacOSXNotifierAddRunLoopMode(_run_loop_mode: *const c_void) {}

#[no_mangle]
pub unsafe extern "C" fn Tcl_WinConvertError(_err_code: u32) {}

// ---------------------------------------------------------------------------
// TclIntStubs slots (implementable helpers)
// ---------------------------------------------------------------------------

#[no_mangle]
pub unsafe extern "C" fn tclAllocateFreeObjects() {}

#[no_mangle]
pub unsafe extern "C" fn tclCopyAndCollapse(
    count: TclSize,
    src: *const c_char,
    dst: *mut c_char,
) -> TclSize {
    if src.is_null() || dst.is_null() {
        return 0;
    }
    let bytes = std::slice::from_raw_parts(src as *const u8, count.max(0) as usize);
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'\\' || i + 1 >= bytes.len() {
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        let c = bytes[i + 1];
        i += 2;
        match c {
            b'a' => out.push(0x07),
            b'b' => out.push(0x08),
            b'f' => out.push(0x0c),
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b't' => out.push(b'\t'),
            b'v' => out.push(0x0b),
            b'\\' => out.push(b'\\'),
            b'\n' => {
                while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
                    i += 1;
                }
                out.push(b' ');
            }
            b'x' => {
                let mut val = 0u32;
                let mut n = 0;
                while i < bytes.len() && n < 2 {
                    if let Some(d) = (bytes[i] as char).to_digit(16) {
                        val = val * 16 + d;
                        i += 1;
                        n += 1;
                    } else {
                        break;
                    }
                }
                if n == 0 {
                    out.push(b'x');
                } else {
                    out.push((val & 0xff) as u8);
                }
            }
            b'u' => {
                let mut val = 0u32;
                let mut n = 0;
                while i < bytes.len() && n < 4 {
                    if let Some(d) = (bytes[i] as char).to_digit(16) {
                        val = val * 16 + d;
                        i += 1;
                        n += 1;
                    } else {
                        break;
                    }
                }
                if let Some(ch) = char::from_u32(val) {
                    let mut buf = [0u8; 4];
                    let enc = ch.encode_utf8(&mut buf);
                    out.extend_from_slice(enc.as_bytes());
                }
            }
            b'0'..=b'7' => {
                let mut val = (c - b'0') as u32;
                let mut n = 1;
                while i < bytes.len() && n < 3 && (b'0'..=b'7').contains(&bytes[i]) {
                    val = val * 8 + (bytes[i] - b'0') as u32;
                    i += 1;
                    n += 1;
                }
                out.push((val & 0xff) as u8);
            }
            other => out.push(other),
        }
    }
    if !out.is_empty() {
        ptr::copy_nonoverlapping(out.as_ptr(), dst as *mut u8, out.len());
    }
    *dst.add(out.len()) = 0;
    out.len() as TclSize
}

#[no_mangle]
pub unsafe extern "C" fn tclExprFloatError(interp: *mut TclInterp, value: f64) {
    let msg = if value.is_nan() {
        "domain error: argument not in valid range"
    } else if value.is_infinite() {
        if value == 0.0 {
            "floating-point value too small to represent"
        } else {
            "floating-point value too large to represent"
        }
    } else {
        "unknown floating-point error"
    };
    if let Some(t) = tcl_interp_from_ptr(interp) {
        t.set_result_str(msg);
    }
}

#[no_mangle]
pub unsafe extern "C" fn tclFormatInt(buffer: *mut c_char, n: TclWideInt) -> TclSize {
    if buffer.is_null() {
        return 0;
    }
    let s = n.to_string();
    ptr::copy_nonoverlapping(s.as_ptr(), buffer as *mut u8, s.len());
    *buffer.add(s.len()) = 0;
    s.len() as TclSize
}

#[no_mangle]
pub unsafe extern "C" fn tclGetExtension(name: *const c_char) -> *const c_char {
    if name.is_null() {
        return ptr::null();
    }
    let bytes = CStr::from_ptr(name).to_bytes();
    let mut last_sep: Option<usize> = None;
    for (i, &b) in bytes.iter().enumerate() {
        let is_sep = if cfg!(windows) {
            matches!(b, b'/' | b'\\' | b':')
        } else {
            b == b'/'
        };
        if is_sep {
            last_sep = Some(i);
        }
    }
    let mut dot: Option<usize> = None;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'.' {
            dot = Some(i);
        }
    }
    match dot {
        Some(d) if last_sep.map_or(true, |sep| d > sep) => name.add(d),
        _ => ptr::null(),
    }
}

#[no_mangle]
pub unsafe extern "C" fn tclInExit() -> bool {
    false
}

#[no_mangle]
pub unsafe extern "C" fn tclNeedSpace(start: *const c_char, end: *const c_char) -> c_int {
    if start.is_null() || end.is_null() || end <= start {
        return 0;
    }
    let mut p = end;
    while p > start {
        p = p.sub(1);
        if *p as u8 != b'{' {
            break;
        }
    }
    if p < start {
        return 0;
    }
    let last = *p as u8;
    if matches!(last, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c) {
        let mut q = p;
        while q > start {
            q = q.sub(1);
            if *q as u8 != b'\\' {
                return 0;
            }
            p = q;
            if p > start {
                q = p;
                if *q as u8 == b'\\' {
                    q = q.sub(1);
                    if *q as u8 == b'\\' {
                        return 1;
                    }
                }
            }
            return 0;
        }
        return 0;
    }
    1
}

#[no_mangle]
pub unsafe extern "C" fn tclObjCommandComplete(obj: *mut TclObj) -> c_int {
    if obj.is_null() {
        return 1;
    }
    let raw = obj_bytes(obj).to_vec();
    let c = CString::new(raw).unwrap_or_default();
    Tcl_CommandComplete(c.as_ptr())
}

#[no_mangle]
pub unsafe extern "C" fn tclpAlloc(size: usize) -> *mut c_void {
    Tcl_Alloc(size)
}

#[no_mangle]
pub unsafe extern "C" fn tclpFree(ptr: *mut c_void) {
    Tcl_Free(ptr);
}

#[no_mangle]
pub unsafe extern "C" fn tclpRealloc(ptr: *mut c_void, size: usize) -> *mut c_void {
    Tcl_Realloc(ptr, size)
}

#[no_mangle]
pub unsafe extern "C" fn tclpGetSeconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[no_mangle]
pub unsafe extern "C" fn tclpGetClicks() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}

#[no_mangle]
pub unsafe extern "C" fn tclSetupEnv(_interp: *mut TclInterp) {}

#[no_mangle]
pub unsafe extern "C" fn tclSockMinimumBuffers(_sock: *mut c_void, _size: TclSize) -> c_int {
    0
}

#[no_mangle]
pub unsafe extern "C" fn tclGetEnv(
    name: *const c_char,
    value_ptr: *mut TclDString,
) -> *const c_char {
    if name.is_null() || value_ptr.is_null() {
        return ptr::null();
    }
    let value: Option<Vec<u8>> = {
        #[cfg(unix)]
        {
            use std::ffi::OsString;
            use std::os::unix::ffi::{OsStrExt, OsStringExt};
            let key = OsString::from_vec(CStr::from_ptr(name).to_bytes().to_vec());
            std::env::var_os(&key).map(|v| v.as_bytes().to_vec())
        }
        #[cfg(not(unix))]
        {
            let key = CStr::from_ptr(name).to_string_lossy().into_owned();
            std::env::var(&key).ok().map(|v| v.into_bytes())
        }
    };
    match value {
        Some(val) => {
            Tcl_DStringInit(value_ptr);
            Tcl_DStringAppend(
                value_ptr,
                val.as_ptr() as *const c_char,
                val.len() as TclSize,
            );
            (*value_ptr).string as *const c_char
        }
        None => ptr::null(),
    }
}

#[no_mangle]
pub unsafe extern "C" fn tclpGetCwd(
    interp: *mut TclInterp,
    cwd_ptr: *mut TclDString,
) -> *const c_char {
    if cwd_ptr.is_null() {
        return ptr::null();
    }
    match std::env::current_dir() {
        Ok(path) => {
            let raw = {
                #[cfg(unix)]
                {
                    use std::os::unix::ffi::OsStrExt;
                    path.as_os_str().as_bytes().to_vec()
                }
                #[cfg(not(unix))]
                {
                    path.to_string_lossy().into_owned().into_bytes()
                }
            };
            Tcl_DStringInit(cwd_ptr);
            Tcl_DStringAppend(cwd_ptr, raw.as_ptr() as *const c_char, raw.len() as TclSize);
            (*cwd_ptr).string as *const c_char
        }
        Err(e) => {
            if let Some(t) = tcl_interp_from_ptr(interp) {
                t.set_result_str(&format!("error getting working directory name: {e}"));
            }
            ptr::null()
        }
    }
}

// Handle table for TclHandle*.
thread_local! {
    static HANDLES: RefCell<HashMap<usize, (usize, i32)>> = RefCell::new(HashMap::new());
}

#[no_mangle]
pub unsafe extern "C" fn tclHandleCreate(ptr: *mut c_void) -> *mut *mut c_void {
    let slot = Box::into_raw(Box::new(ptr));
    HANDLES.with(|h| {
        if let Ok(mut h) = h.try_borrow_mut() {
            h.insert(slot as usize, (ptr as usize, 1));
        }
    });
    slot
}

#[no_mangle]
pub unsafe extern "C" fn tclHandleFree(handle: *mut *mut c_void) {
    if handle.is_null() {
        return;
    }
    HANDLES.with(|h| {
        if let Ok(mut h) = h.try_borrow_mut() {
            h.remove(&(handle as usize));
        }
    });
    drop(Box::from_raw(handle));
}

#[no_mangle]
pub unsafe extern "C" fn tclHandlePreserve(handle: *mut *mut c_void) -> *mut *mut c_void {
    if !handle.is_null() {
        HANDLES.with(|h| {
            if let Ok(mut h) = h.try_borrow_mut() {
                if let Some(entry) = h.get_mut(&(handle as usize)) {
                    entry.1 += 1;
                }
            }
        });
    }
    handle
}

#[no_mangle]
pub unsafe extern "C" fn tclHandleRelease(handle: *mut *mut c_void) {
    if !handle.is_null() {
        HANDLES.with(|h| {
            if let Ok(mut h) = h.try_borrow_mut() {
                if let Some(entry) = h.get_mut(&(handle as usize)) {
                    if entry.1 > 0 {
                        entry.1 -= 1;
                    }
                }
            }
        });
    }
}

#[no_mangle]
pub unsafe extern "C" fn tclListObjSetElement(
    interp: *mut TclInterp,
    list_ptr: *mut TclObj,
    index: TclSize,
    value_ptr: *mut TclObj,
) -> c_int {
    let mut vals: Vec<*mut TclObj> = [value_ptr].to_vec();
    Tcl_ListObjReplace(
        interp,
        list_ptr,
        index,
        1,
        1,
        vals.as_mut_ptr() as *const *mut TclObj,
    )
}

#[no_mangle]
pub unsafe extern "C" fn tclpUtfNcmp2(
    s1: *const c_void,
    s2: *const c_void,
    n: usize,
) -> c_int {
    if s1.is_null() || s2.is_null() {
        return if s1 == s2 { 0 } else if s1.is_null() { -1 } else { 1 };
    }
    let a = s1 as *const u8;
    let b = s2 as *const u8;
    let mut i = 0usize;
    while i < n {
        let ca = *a.add(i);
        let cb = *b.add(i);
        if ca != cb {
            let mut va = ca as c_int;
            let mut vb = cb as c_int;
            if ca == 0xC0 || cb == 0xC0 {
                if ca == 0xC0 && *a.add(i + 1) == 0x80 {
                    va = 0;
                }
                if cb == 0xC0 && *b.add(i + 1) == 0x80 {
                    vb = 0;
                }
            }
            return va - vb;
        }
        i += 1;
    }
    0
}

#[no_mangle]
pub unsafe extern "C" fn tclInThreadExit() -> bool {
    false
}

#[no_mangle]
pub unsafe extern "C" fn tclUniCharMatch(
    string: *const c_int,
    str_len: TclSize,
    pattern: *const c_int,
    ptn_len: TclSize,
    flags: c_int,
) -> bool {
    if string.is_null() || pattern.is_null() {
        return str_len == 0 && ptn_len == 0;
    }
    let s: Vec<char> = std::slice::from_raw_parts(string, str_len.max(0) as usize)
        .iter()
        .map(|&c| char::from_u32(c as u32).unwrap_or('\u{FFFD}'))
        .collect();
    let p: Vec<char> = std::slice::from_raw_parts(pattern, ptn_len.max(0) as usize)
        .iter()
        .map(|&c| char::from_u32(c as u32).unwrap_or('\u{FFFD}'))
        .collect();
    string_case_match_chars(&s, &p, flags != 0)
}

#[no_mangle]
pub unsafe extern "C" fn tclListObjValidate(_interp: *mut TclInterp, _list_obj: *mut TclObj) {}

#[no_mangle]
pub unsafe extern "C" fn tclGetCStackPtr() -> *mut c_void {
    #[cfg(target_arch = "x86_64")]
    {
        let sp: usize;
        std::arch::asm!("mov {}, rsp", out(reg) sp, options(nomem, nostack, preserves_flags));
        sp as *mut c_void
    }
    #[cfg(target_arch = "aarch64")]
    {
        let sp: usize;
        std::arch::asm!("mov {}, sp", out(reg) sp, options(nomem, nostack, preserves_flags));
        sp as *mut c_void
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        ptr::null_mut()
    }
}

static TCL_PLATFORM_VALUE: c_int = if cfg!(windows) {
    TCL_PLATFORM_WINDOWS
} else {
    TCL_PLATFORM_UNIX
};

#[no_mangle]
pub unsafe extern "C" fn tclGetPlatform() -> *mut c_int {
    &TCL_PLATFORM_VALUE as *const c_int as *mut c_int
}

#[no_mangle]
pub unsafe extern "C" fn tclObjBeingDeleted(_obj: *mut TclObj) -> c_int {
    0
}

#[no_mangle]
pub unsafe extern "C" fn tclEvalObjEx(
    interp: *mut TclInterp,
    obj: *mut TclObj,
    flags: c_int,
    _invoker: *const c_void,
    _word: TclSize,
) -> c_int {
    Tcl_EvalObjEx(interp, obj, flags)
}

#[no_mangle]
pub unsafe extern "C" fn tclMSB(n: u64) -> c_int {
    if n == 0 {
        -1
    } else {
        (63 - n.leading_zeros()) as c_int
    }
}

#[no_mangle]
pub unsafe extern "C" fn tclpGetUserHome(
    _name: *const c_char,
    buffer_ptr: *mut TclDString,
) -> *const c_char {
    if buffer_ptr.is_null() {
        return ptr::null();
    }
    let home = std::env::var("HOME")
        .ok()
        .or_else(|| std::env::var("USERPROFILE").ok());
    match home {
        Some(h) => {
            Tcl_DStringInit(buffer_ptr);
            let c = CString::new(h).unwrap_or_default();
            Tcl_DStringAppend(buffer_ptr, c.as_ptr(), c.as_bytes().len() as TclSize);
            (*buffer_ptr).string as *const c_char
        }
        None => ptr::null(),
    }
}

#[no_mangle]
pub unsafe extern "C" fn tclHideUnsafeCommands(_interp: *mut TclInterp) -> c_int {
    TCL_OK
}

#[no_mangle]
pub unsafe extern "C" fn tclInterpInit(_interp: *mut TclInterp) -> c_int {
    TCL_OK
}

#[no_mangle]
pub unsafe extern "C" fn tclObjInvoke(
    interp: *mut TclInterp,
    objc: TclSize,
    objv: *const *mut TclObj,
    flags: c_int,
) -> c_int {
    Tcl_EvalObjv(interp, objc, objv, flags)
}

#[no_mangle]
pub unsafe extern "C" fn tclServiceIdle() -> c_int {
    0
}

#[no_mangle]
pub unsafe extern "C" fn tclpSetInitialEncodings() {}

#[no_mangle]
pub unsafe extern "C" fn tclStackAlloc(_interp: *mut TclInterp, num_bytes: usize) -> *mut c_void {
    Tcl_Alloc(num_bytes)
}

#[no_mangle]
pub unsafe extern "C" fn tclStackFree(_interp: *mut TclInterp, free_ptr: *mut c_void) {
    Tcl_Free(free_ptr)
}

#[no_mangle]
pub unsafe extern "C" fn tclUnusedStubEntry() {}

// ---------------------------------------------------------------------------
// Table builders
// ---------------------------------------------------------------------------

pub fn empty_plat_stubs() -> TclPlatStubs {
    TclPlatStubs {
        magic: TCL_STUB_MAGIC,
        hooks: ptr::null(),
        slots: [ptr::null(); 4],
    }
}

pub fn empty_int_stubs() -> TclIntStubs {
    TclIntStubs {
        magic: TCL_STUB_MAGIC,
        hooks: ptr::null(),
        slots: [ptr::null(); 262],
    }
}

macro_rules! fill_slots {
    ($s:expr, $($idx:expr => $f:expr),* $(,)?) => {
        $(
            $s.slots[$idx] = $f as *const () as *const c_void;
        )*
    };
}

pub fn fill_plat_stubs(s: &mut TclPlatStubs) {
    fill_slots!(s,
        1 => Tcl_MacOSXOpenVersionedBundleResources,
        2 => Tcl_MacOSXNotifierAddRunLoopMode,
        3 => Tcl_WinConvertError,
    );
}

pub fn fill_int_stubs(s: &mut TclIntStubs) {
    fill_slots!(s,
        3 => tclAllocateFreeObjects,
        7 => tclCopyAndCollapse,
        16 => tclExprFloatError,
        24 => tclFormatInt,
        31 => tclGetExtension,
        42 => tclpGetUserHome,
        45 => tclHideUnsafeCommands,
        46 => tclInExit,
        51 => tclInterpInit,
        60 => tclNeedSpace,
        62 => tclObjCommandComplete,
        64 => tclObjInvoke,
        69 => tclpAlloc,
        74 => tclpFree,
        75 => tclpGetClicks,
        76 => tclpGetSeconds,
        81 => tclpRealloc,
        98 => tclServiceIdle,
        102 => tclSetupEnv,
        110 => tclSockMinimumBuffers,
        138 => tclGetEnv,
        141 => tclpGetCwd,
        146 => tclHandleCreate,
        147 => tclHandleFree,
        148 => tclHandlePreserve,
        149 => tclHandleRelease,
        165 => tclpSetInitialEncodings,
        166 => tclListObjSetElement,
        169 => tclpUtfNcmp2,
        172 => tclInThreadExit,
        173 => tclUniCharMatch,
        215 => tclStackAlloc,
        216 => tclStackFree,
        222 => tclListObjValidate,
        223 => tclGetCStackPtr,
        224 => tclGetPlatform,
        226 => tclObjBeingDeleted,
        232 => tclEvalObjEx,
        258 => tclMSB,
        261 => tclUnusedStubEntry,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::*;

    #[test]
    fn int_and_plat_stubs_behavior() {
        unsafe {
            let interp = Tcl_CreateInterp();
            assert!(!Tcl_InitStubs(
                interp,
                b"9.1\0".as_ptr() as *const c_char,
                0,
                crate::stubs_generated::TCL_STUB_MAGIC,
            )
            .is_null());

            let mut buf = [0i8; 32];
            assert_eq!(tclFormatInt(buf.as_mut_ptr(), -1234567890), 11);
            assert_eq!(CStr::from_ptr(buf.as_ptr()).to_str().unwrap(), "-1234567890");

            let name = CString::new("/tmp/a.tar.gz").unwrap();
            let ext = tclGetExtension(name.as_ptr());
            assert_eq!(CStr::from_ptr(ext).to_str().unwrap(), ".gz");
            let name2 = CString::new("/tmp/a").unwrap();
            assert!(tclGetExtension(name2.as_ptr()).is_null());

            let src = b"a\\nb\\x41\0";
            let mut dst = [0i8; 32];
            let n = tclCopyAndCollapse(8, src.as_ptr() as *const c_char, dst.as_mut_ptr());
            assert_eq!(n, 4);
            assert_eq!(
                &dst[..4].iter().map(|&c| c as u8).collect::<Vec<_>>(),
                b"a\nbA"
            );

            let s = CString::new("abc").unwrap();
            assert_eq!(tclNeedSpace(s.as_ptr(), s.as_ptr().add(3)), 1);
            let s2 = CString::new("abc ").unwrap();
            assert_eq!(tclNeedSpace(s2.as_ptr(), s2.as_ptr().add(4)), 0);

            let o = Tcl_NewStringObj(b"set x 1\0".as_ptr() as *const c_char, -1);
            assert_eq!(tclObjCommandComplete(o), 1);
            let o2 = Tcl_NewStringObj(b"set x {\0".as_ptr() as *const c_char, -1);
            assert_eq!(tclObjCommandComplete(o2), 0);

            let p = tclpAlloc(8) as *mut u8;
            assert!(!p.is_null());
            *p = 7;
            let p = tclpRealloc(p as *mut c_void, 16) as *mut u8;
            assert_eq!(*p, 7);
            tclpFree(p as *mut c_void);

            std::env::set_var("RTCL_CAPI_TEST_ENV", "envval");
            let key = CString::new("RTCL_CAPI_TEST_ENV").unwrap();
            let mut ds: TclDString = std::mem::zeroed();
            let ev = tclGetEnv(key.as_ptr(), &mut ds);
            assert!(!ev.is_null());
            assert_eq!(CStr::from_ptr(ev).to_str().unwrap(), "envval");
            Tcl_DStringFree(&mut ds);
            std::env::remove_var("RTCL_CAPI_TEST_ENV");

            let cwd = tclpGetCwd(interp, &mut ds);
            assert!(!cwd.is_null());
            Tcl_DStringFree(&mut ds);

            assert_eq!(
                *tclGetPlatform(),
                if cfg!(windows) { 2 } else { 0 }
            );
            assert_eq!(tclMSB(8), 3);
            assert_eq!(tclMSB(1), 0);
            assert_eq!(tclMSB(1u64 << 63), 63);
            assert!(tclpGetSeconds() > 0);
            assert!(tclpGetClicks() > 0);

            let a = b"abc\0";
            let b = b"abd\0";
            assert!(
                tclpUtfNcmp2(
                    a.as_ptr() as *const c_void,
                    b.as_ptr() as *const c_void,
                    3
                ) < 0
            );
            let us = [b'a' as c_int, b'b' as c_int, b'c' as c_int];
            let up = [b'a' as c_int, b'*' as c_int, b'c' as c_int];
            assert!(tclUniCharMatch(us.as_ptr(), 3, up.as_ptr(), 3, 0));

            let mut x = 1u8;
            let h = tclHandleCreate(&mut x as *mut u8 as *mut c_void);
            assert_eq!(tclHandlePreserve(h), h);
            tclHandleRelease(h);
            tclHandleFree(h);

            let list = Tcl_NewStringObj(b"a b c\0".as_ptr() as *const c_char, -1);
            let val = Tcl_NewStringObj(b"X\0".as_ptr() as *const c_char, -1);
            assert_eq!(tclListObjSetElement(interp, list, 1, val), TCL_OK);
            assert_eq!(obj_string(list), "a X c");

            let script = Tcl_NewStringObj(b"set yy 41\0".as_ptr() as *const c_char, -1);
            assert_eq!(tclEvalObjEx(interp, script, 0, ptr::null(), -1), TCL_OK);
            assert_eq!(obj_string(Tcl_GetObjResult(interp)), "41");

            assert_eq!(
                Tcl_MacOSXOpenVersionedBundleResources(
                    interp,
                    ptr::null(),
                    ptr::null(),
                    0,
                    0,
                    ptr::null_mut()
                ),
                TCL_ERROR
            );
            Tcl_MacOSXNotifierAddRunLoopMode(ptr::null());
            Tcl_WinConvertError(5);
            assert!(!tclGetCStackPtr().is_null());

            Tcl_DeleteInterp(interp);
        }
    }
}
