//! Additional Tcl 9.1 public C API helpers (UTF/Unicode, bytes, time,
//! dynamic strings, environment/process utilities).

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_long, c_void};
use std::ptr;
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::*;
use crate::stubs_generated::TclStubs;

#[repr(C)]
pub struct TclTime {
    pub sec: i64,
    pub usec: c_long,
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_Sleep(ms: c_int) {
    if ms > 0 {
        std::thread::sleep(Duration::from_millis(ms as u64));
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_SleepMicroSeconds(micro_seconds: i64) {
    if micro_seconds > 0 {
        std::thread::sleep(Duration::from_micros(micro_seconds as u64));
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetDayTime() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as i64)
        .unwrap_or(0)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetMonotonicTime() -> i64 {
    static START: OnceLock<Instant> = OnceLock::new();
    let start = START.get_or_init(Instant::now);
    start.elapsed().as_micros() as i64
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetTime(time_buf: *mut TclTime) {
    if time_buf.is_null() {
        return;
    }
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => {
            (*time_buf).sec = d.as_secs() as i64;
            (*time_buf).usec = d.subsec_micros() as c_long;
        }
        Err(_) => {
            (*time_buf).sec = 0;
            (*time_buf).usec = 0;
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetHostName() -> *const c_char {
    static NAME: OnceLock<CString> = OnceLock::new();
    let name = NAME.get_or_init(|| {
        CString::new(
            std::env::var("HOSTNAME")
                .ok()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "localhost".to_string()),
        )
        .unwrap_or_default()
    });
    name.as_ptr()
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetNameOfExecutable() -> *const c_char {
    static EXE: OnceLock<Option<CString>> = OnceLock::new();
    EXE.get_or_init(|| {
        std::env::current_exe().ok().and_then(|p| {
            #[cfg(unix)]
            {
                use std::os::unix::ffi::OsStrExt;
                CString::new(p.as_os_str().as_bytes()).ok()
            }
            #[cfg(not(unix))]
            {
                CString::new(p.to_string_lossy().as_ref()).ok()
            }
        })
    })
    .as_ref()
    .map_or(ptr::null(), |c| c.as_ptr())
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_PutEnv(assignment: *const c_char) -> c_int {
    if assignment.is_null() {
        return 0;
    }
    let bytes = CStr::from_ptr(assignment).to_bytes();
    if let Some(pos) = bytes.iter().position(|&b| b == b'=') {
        let (name, value) = (&bytes[..pos], &bytes[pos + 1..]);
        if !name.is_empty() {
            #[cfg(unix)]
            {
                use std::ffi::OsString;
                use std::os::unix::ffi::OsStringExt;
                std::env::set_var(
                    OsString::from_vec(name.to_vec()),
                    OsString::from_vec(value.to_vec()),
                );
            }
            #[cfg(not(unix))]
            {
                let n = String::from_utf8_lossy(name);
                let v = String::from_utf8_lossy(value);
                std::env::set_var(n.as_ref(), v.as_ref());
            }
            return 0;
        }
    }
    -1
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetCwd(
    interp: *mut TclInterp,
    cwd_ptr: *mut TclDString,
) -> *mut c_char {
    if cwd_ptr.is_null() {
        return ptr::null_mut();
    }
    let p = crate::substubs::tclpGetCwd(interp, cwd_ptr);
    if p.is_null() {
        ptr::null_mut()
    } else {
        (*cwd_ptr).string
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_Chdir(dir_name: *const c_char) -> c_int {
    if dir_name.is_null() {
        return -1;
    }
    #[cfg(unix)]
    let path = {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        std::path::PathBuf::from(OsString::from_vec(
            CStr::from_ptr(dir_name).to_bytes().to_vec(),
        ))
    };
    #[cfg(not(unix))]
    let path = std::path::PathBuf::from(CStr::from_ptr(dir_name).to_string_lossy().into_owned());
    match std::env::set_current_dir(path) {
        Ok(()) => 0,
        Err(_) => -1,
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_Access(path: *const c_char, mode: c_int) -> c_int {
    if path.is_null() {
        return -1;
    }
    #[cfg(unix)]
    {
        extern "C" {
            fn access(path: *const c_char, mode: c_int) -> c_int;
        }
        access(path, mode)
    }
    #[cfg(not(unix))]
    {
        let _ = mode;
        let s = CStr::from_ptr(path).to_string_lossy().into_owned();
        if std::path::Path::new(&s).exists() {
            0
        } else {
            -1
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_Concat(argc: TclSize, argv: *const *const c_char) -> *mut c_char {
    let mut parts: Vec<Vec<u8>> = Vec::new();
    if argc > 0 && !argv.is_null() {
        for i in 0..argc as usize {
            let p = *argv.add(i);
            if p.is_null() {
                continue;
            }
            let raw = CStr::from_ptr(p).to_bytes();
            let mut start = 0usize;
            let mut end = raw.len();
            while start < end && (raw[start] as char).is_ascii_whitespace() {
                start += 1;
            }
            while end > start && (raw[end - 1] as char).is_ascii_whitespace() {
                end -= 1;
            }
            if start < end {
                parts.push(raw[start..end].to_vec());
            }
        }
    }
    let mut joined = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            joined.push(b' ');
        }
        joined.extend_from_slice(part);
    }
    let out = alloc_bytes(joined.len() + 1) as *mut c_char;
    if !out.is_null() {
        if !joined.is_empty() {
            ptr::copy_nonoverlapping(joined.as_ptr(), out as *mut u8, joined.len());
        }
        *out.add(joined.len()) = 0;
    }
    out
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_AppendElement(interp: *mut TclInterp, element: *const c_char) {
    let Some(t) = tcl_interp_from_ptr(interp) else {
        return;
    };
    if element.is_null() {
        return;
    }
    let elem = bytes_to_value_string(CStr::from_ptr(element).to_bytes());
    let cur = if t.result.is_null() {
        String::new()
    } else {
        bytes_to_value_string(obj_bytes(t.result))
    };
    let mut vals = Value::from_str(&cur).as_list().unwrap_or_default();
    vals.push(Value::from_str(&elem));
    let list = Value::from_list(&vals);
    t.set_result_bytes(&value_string_to_bytes(list.as_str()));
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_NewByteArrayObj(bytes: *const u8, num_bytes: TclSize) -> *mut TclObj {
    let slice = if bytes.is_null() || num_bytes <= 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts(bytes, num_bytes as usize)
    };
    new_obj_from_bytes(slice)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DbNewByteArrayObj(
    bytes: *const u8,
    num_bytes: TclSize,
    _file: *const c_char,
    _line: c_int,
) -> *mut TclObj {
    Tcl_NewByteArrayObj(bytes, num_bytes)
}

unsafe fn assign_obj_bytes(obj: *mut TclObj, data: &[u8]) {
    if obj.is_null() {
        return;
    }
    let bx = obj_box(obj);
    if !bx.obj.bytes.is_null() {
        free_bytes(bx.obj.bytes as *mut c_void);
    }
    let (raw, len) = alloc_string_bytes(data);
    bx.obj.bytes = raw;
    bx.obj.length = len;
    bx.owned_bytes = !raw.is_null();
    bx.obj.type_ptr = ptr::null();
    bx.obj.internal_rep = TclObjInternalRep::zero();
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_SetByteArrayObj(
    obj: *mut TclObj,
    bytes: *const u8,
    num_bytes: TclSize,
) {
    if obj.is_null() {
        return;
    }
    let slice = if bytes.is_null() || num_bytes <= 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts(bytes, num_bytes as usize)
    };
    assign_obj_bytes(obj, slice);
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_SetByteArrayLength(obj: *mut TclObj, num_bytes: TclSize) -> *mut u8 {
    if obj.is_null() {
        return ptr::null_mut();
    }
    let n = num_bytes.max(0) as usize;
    let mut data = vec![0u8; n];
    if n > 0 {
        ensure_bytes(obj);
        let bx = obj_box(obj);
        let old_len = bx.obj.length.max(0) as usize;
        let copy_n = old_len.min(n);
        if copy_n > 0 && !bx.obj.bytes.is_null() {
            ptr::copy_nonoverlapping(bx.obj.bytes as *const u8, data.as_mut_ptr(), copy_n);
        }
    }
    assign_obj_bytes(obj, &data);
    obj_box(obj).obj.bytes as *mut u8
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DStringStartSublist(ds: *mut TclDString) {
    if ds.is_null() {
        return;
    }
    let d = &mut *ds;
    let need = if d.length > 0 && !d.string.is_null() {
        let last = *d.string.add(d.length as usize - 1) as u8;
        !matches!(last, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
    } else {
        false
    };
    if need {
        Tcl_DStringAppend(ds, b" {\0".as_ptr() as *const c_char, 2);
    } else {
        Tcl_DStringAppend(ds, b"{\0".as_ptr() as *const c_char, 1);
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DStringEndSublist(ds: *mut TclDString) {
    if ds.is_null() {
        return;
    }
    Tcl_DStringAppend(ds, b"}\0".as_ptr() as *const c_char, 1);
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DStringToObj(ds: *mut TclDString) -> *mut TclObj {
    if ds.is_null() {
        return new_obj_from_bytes(b"");
    }
    let d = &mut *ds;
    let bytes: Vec<u8> = if d.string.is_null() || d.length <= 0 {
        Vec::new()
    } else {
        std::slice::from_raw_parts(d.string as *const u8, d.length as usize).to_vec()
    };
    let obj = new_obj_from_bytes(&bytes);
    dstring_free_buf(d);
    obj
}

// ---------------------------------------------------------------------------
// UTF / Unicode helpers
// ---------------------------------------------------------------------------

fn utf8_step(first: u8) -> usize {
    if first < 0x80 {
        1
    } else if (first & 0xe0) == 0xc0 {
        2
    } else if (first & 0xf0) == 0xe0 {
        3
    } else if (first & 0xf8) == 0xf0 {
        4
    } else {
        1
    }
}

unsafe fn utf_next_ptr(src: *const c_char) -> *const c_char {
    if src.is_null() {
        return ptr::null();
    }
    let first = *src as u8;
    if first == 0 {
        return src;
    }
    let step = utf8_step(first);
    for k in 1..step {
        if *src.add(k) == 0 {
            return src.add(k);
        }
    }
    src.add(step)
}

unsafe fn utf_prev_ptr(src: *const c_char, start: *const c_char) -> *const c_char {
    if src.is_null() || start.is_null() || src <= start {
        return start;
    }
    let mut p = src.sub(1);
    while p > start && (*p as u8 & 0xc0) == 0x80 {
        p = p.sub(1);
    }
    p
}

unsafe fn decode_one_char(src: *const c_char) -> (u32, usize) {
    let mut cp: c_int = 0;
    let used = Tcl_UtfToUniChar(src, &mut cp);
    (cp as u32, used.max(0) as usize)
}

#[no_mangle]
pub unsafe extern "C" fn TclUtfAtIndex(src: *const c_char, index: TclSize) -> *const c_char {
    if src.is_null() {
        return ptr::null();
    }
    if index <= 0 {
        return src;
    }
    let mut p = src;
    let mut n = 0;
    while n < index {
        if *p == 0 {
            return p;
        }
        p = utf_next_ptr(p);
        n += 1;
    }
    p
}

#[no_mangle]
pub unsafe extern "C" fn TclUtfCharComplete(src: *const c_char, length: TclSize) -> c_int {
    if src.is_null() || length <= 0 {
        return 0;
    }
    let need = utf8_step(*src as u8) as TclSize;
    c_int::from(length >= need)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UtfCharComplete(src: *const c_char, length: TclSize) -> c_int {
    TclUtfCharComplete(src, length)
}

#[no_mangle]
pub unsafe extern "C" fn TclUtfNext(src: *const c_char) -> *const c_char {
    utf_next_ptr(src)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UtfNext(src: *const c_char) -> *const c_char {
    utf_next_ptr(src)
}

#[no_mangle]
pub unsafe extern "C" fn TclUtfPrev(src: *const c_char, start: *const c_char) -> *const c_char {
    utf_prev_ptr(src, start)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UtfPrev(src: *const c_char, start: *const c_char) -> *const c_char {
    utf_prev_ptr(src, start)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UniCharAtIndex(src: *const c_char, index: TclSize) -> c_int {
    if src.is_null() || index < 0 {
        return -1;
    }
    let p = TclUtfAtIndex(src, index);
    if p.is_null() || *p == 0 {
        return 0;
    }
    let (cp, _) = decode_one_char(p);
    cp as c_int
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UniCharToLower(ch: c_int) -> c_int {
    char::from_u32(ch as u32)
        .and_then(|c| c.to_lowercase().next())
        .map_or(ch, |c| c as c_int)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UniCharToUpper(ch: c_int) -> c_int {
    char::from_u32(ch as u32)
        .and_then(|c| c.to_uppercase().next())
        .map_or(ch, |c| c as c_int)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UniCharToTitle(ch: c_int) -> c_int {
    Tcl_UniCharToUpper(ch)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UniCharLen(uni_str: *const c_int) -> TclSize {
    if uni_str.is_null() {
        return 0;
    }
    let mut n = 0;
    while *uni_str.add(n) != 0 {
        n += 1;
    }
    n as TclSize
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UniCharToUtfDString(
    uni_str: *const c_int,
    uni_length: TclSize,
    ds_ptr: *mut TclDString,
) -> *mut c_char {
    if uni_str.is_null() || ds_ptr.is_null() {
        return ptr::null_mut();
    }
    let len = if uni_length < 0 {
        Tcl_UniCharLen(uni_str)
    } else {
        uni_length
    };
    let mut out = Vec::new();
    for i in 0..len.max(0) as usize {
        let cp = *uni_str.add(i) as u32;
        let ch = char::from_u32(cp).unwrap_or('\u{FFFD}');
        let mut buf = [0u8; 4];
        let enc = ch.encode_utf8(&mut buf);
        out.extend_from_slice(enc.as_bytes());
    }
    let old_len = (*ds_ptr).length.max(0) as usize;
    Tcl_DStringSetLength(ds_ptr, (old_len + out.len()) as TclSize);
    let start = (*ds_ptr).string.add(old_len);
    if !out.is_empty() {
        ptr::copy_nonoverlapping(out.as_ptr(), start as *mut u8, out.len());
    }
    start
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UtfToUniCharDString(
    src: *const c_char,
    length: TclSize,
    ds_ptr: *mut TclDString,
) -> *mut c_int {
    if src.is_null() || ds_ptr.is_null() {
        return ptr::null_mut();
    }
    let bytes: Vec<u8> = if length < 0 {
        CStr::from_ptr(src).to_bytes().to_vec()
    } else {
        std::slice::from_raw_parts(src as *const u8, length as usize).to_vec()
    };
    let mut out: Vec<c_int> = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let first = bytes[i];
        let step = if first < 0x80 {
            1
        } else if (first & 0xe0) == 0xc0 {
            2
        } else if (first & 0xf0) == 0xe0 {
            3
        } else if (first & 0xf8) == 0xf0 {
            4
        } else {
            1
        }
        .min(bytes.len() - i);
        let s = std::str::from_utf8(&bytes[i..i + step]).ok();
        let cp = s
            .and_then(|s| s.chars().next())
            .map(|c| c as c_int)
            .unwrap_or(first as c_int);
        out.push(cp);
        i += step;
    }
    out.push(0);
    let byte_len = out.len() * std::mem::size_of::<c_int>();
    let old_len = (*ds_ptr).length.max(0) as usize;
    Tcl_DStringSetLength(ds_ptr, (old_len + byte_len) as TclSize);
    let start = (*ds_ptr).string.add(old_len) as *mut c_int;
    ptr::copy_nonoverlapping(out.as_ptr() as *const u8, start as *mut u8, byte_len);
    start
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UtfBackslash(
    src: *const c_char,
    read_ptr: *mut c_int,
    dst: *mut c_char,
) -> TclSize {
    if src.is_null() || *src == 0 {
        if !read_ptr.is_null() {
            *read_ptr = 0;
        }
        return 0;
    }
    let bytes = CStr::from_ptr(src).to_bytes();
    let mut out: Vec<u8> = Vec::new();
    let mut consumed = 1usize;
    if bytes[0] != b'\\' {
        out.push(bytes[0]);
    } else if bytes.len() == 1 {
        out.push(b'\\');
    } else {
        let c = bytes[1];
        consumed = 2;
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
                while consumed < bytes.len() && matches!(bytes[consumed], b' ' | b'\t') {
                    consumed += 1;
                }
                out.push(b' ');
            }
            b'x' => {
                let mut val = 0u32;
                let mut n = 0;
                while consumed < bytes.len() && n < 2 {
                    if let Some(d) = (bytes[consumed] as char).to_digit(16) {
                        val = val * 16 + d;
                        consumed += 1;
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
                while consumed < bytes.len() && n < 4 {
                    if let Some(d) = (bytes[consumed] as char).to_digit(16) {
                        val = val * 16 + d;
                        consumed += 1;
                        n += 1;
                    } else {
                        break;
                    }
                }
                if let Some(ch) = char::from_u32(val) {
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                }
            }
            b'0'..=b'7' => {
                let mut val = (c - b'0') as u32;
                let mut n = 1;
                while consumed < bytes.len() && n < 3 && (b'0'..=b'7').contains(&bytes[consumed]) {
                    val = val * 8 + (bytes[consumed] - b'0') as u32;
                    consumed += 1;
                    n += 1;
                }
                out.push((val & 0xff) as u8);
            }
            other => out.push(other),
        }
    }
    if !dst.is_null() {
        if !out.is_empty() {
            ptr::copy_nonoverlapping(out.as_ptr(), dst as *mut u8, out.len());
        }
        *dst.add(out.len()) = 0;
    }
    if !read_ptr.is_null() {
        *read_ptr = consumed as c_int;
    }
    out.len() as TclSize
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UtfFindFirst(src: *const c_char, ch: c_int) -> *const c_char {
    if src.is_null() {
        return ptr::null();
    }
    let target = ch as u32;
    let mut p = src;
    while *p != 0 {
        let (cp, used) = decode_one_char(p);
        if cp == target {
            return p;
        }
        p = p.add(used.max(1));
    }
    ptr::null()
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UtfFindLast(src: *const c_char, ch: c_int) -> *const c_char {
    if src.is_null() {
        return ptr::null();
    }
    let target = ch as u32;
    let mut p = src;
    let mut found: *const c_char = ptr::null();
    while *p != 0 {
        let (cp, used) = decode_one_char(p);
        if cp == target {
            found = p;
        }
        p = p.add(used.max(1));
    }
    found
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UtfToLower(src: *mut c_char) -> TclSize {
    let mut out_len = 0usize;
    if src.is_null() {
        return 0;
    }
    let mut p = src;
    let mut dst = src;
    while *p != 0 {
        let b1 = *p as u8;
        let len = utf8_step(b1);
        let mut actual = len;
        for k in 1..len {
            if *p.add(k) == 0 {
                actual = k;
                break;
            }
        }
        let slice = std::slice::from_raw_parts(p as *const u8, actual);
        let mut wrote = false;
        if let Ok(s) = std::str::from_utf8(slice) {
            if let Some(ch) = s.chars().next() {
                let mapped = ch.to_lowercase().next().unwrap_or(ch);
                let mut buf = [0u8; 4];
                let enc = mapped.encode_utf8(&mut buf);
                if enc.len() <= actual {
                    ptr::copy_nonoverlapping(enc.as_ptr(), dst as *mut u8, enc.len());
                    dst = dst.add(enc.len());
                    out_len += enc.len();
                    wrote = true;
                }
            }
        }
        if !wrote {
            ptr::copy_nonoverlapping(p, dst, actual);
            dst = dst.add(actual);
            out_len += actual;
        }
        p = p.add(actual);
    }
    *dst = 0;
    out_len as TclSize
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UtfToUpper(src: *mut c_char) -> TclSize {
    let mut out_len = 0usize;
    if src.is_null() {
        return 0;
    }
    let mut p = src;
    let mut dst = src;
    while *p != 0 {
        let b1 = *p as u8;
        let len = utf8_step(b1);
        let mut actual = len;
        for k in 1..len {
            if *p.add(k) == 0 {
                actual = k;
                break;
            }
        }
        let slice = std::slice::from_raw_parts(p as *const u8, actual);
        let mut wrote = false;
        if let Ok(s) = std::str::from_utf8(slice) {
            if let Some(ch) = s.chars().next() {
                let mapped = ch.to_uppercase().next().unwrap_or(ch);
                let mut buf = [0u8; 4];
                let enc = mapped.encode_utf8(&mut buf);
                if enc.len() <= actual {
                    ptr::copy_nonoverlapping(enc.as_ptr(), dst as *mut u8, enc.len());
                    dst = dst.add(enc.len());
                    out_len += enc.len();
                    wrote = true;
                }
            }
        }
        if !wrote {
            ptr::copy_nonoverlapping(p, dst, actual);
            dst = dst.add(actual);
            out_len += actual;
        }
        p = p.add(actual);
    }
    *dst = 0;
    out_len as TclSize
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UtfToTitle(src: *mut c_char) -> TclSize {
    let mut out_len = 0usize;
    if src.is_null() {
        return 0;
    }
    let mut p = src;
    let mut dst = src;
    let mut first = true;
    while *p != 0 {
        let b1 = *p as u8;
        let len = utf8_step(b1);
        let mut actual = len;
        for k in 1..len {
            if *p.add(k) == 0 {
                actual = k;
                break;
            }
        }
        let slice = std::slice::from_raw_parts(p as *const u8, actual);
        let mut wrote = false;
        if let Ok(s) = std::str::from_utf8(slice) {
            if let Some(ch) = s.chars().next() {
                let mapped = if first {
                    ch.to_uppercase().next().unwrap_or(ch)
                } else {
                    ch.to_lowercase().next().unwrap_or(ch)
                };
                let mut buf = [0u8; 4];
                let enc = mapped.encode_utf8(&mut buf);
                if enc.len() <= actual {
                    ptr::copy_nonoverlapping(enc.as_ptr(), dst as *mut u8, enc.len());
                    dst = dst.add(enc.len());
                    out_len += enc.len();
                    wrote = true;
                }
            }
        }
        if !wrote {
            ptr::copy_nonoverlapping(p, dst, actual);
            dst = dst.add(actual);
            out_len += actual;
        }
        p = p.add(actual);
        first = false;
    }
    *dst = 0;
    out_len as TclSize
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UtfNcmp(s1: *const c_char, s2: *const c_char, n: usize) -> c_int {
    if s1.is_null() || s2.is_null() {
        return if s1 == s2 {
            0
        } else if s1.is_null() {
            -1
        } else {
            1
        };
    }
    let mut p1 = s1;
    let mut p2 = s2;
    for _ in 0..n {
        let (c1, u1) = decode_one_char(p1);
        let (c2, u2) = decode_one_char(p2);
        if c1 != c2 {
            return c1 as c_int - c2 as c_int;
        }
        p1 = p1.add(u1.max(1));
        p2 = p2.add(u2.max(1));
    }
    0
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UtfNcasecmp(s1: *const c_char, s2: *const c_char, n: usize) -> c_int {
    if s1.is_null() || s2.is_null() {
        return if s1 == s2 {
            0
        } else if s1.is_null() {
            -1
        } else {
            1
        };
    }
    let mut p1 = s1;
    let mut p2 = s2;
    for _ in 0..n {
        let (c1, u1) = decode_one_char(p1);
        let (c2, u2) = decode_one_char(p2);
        if c1 != c2 {
            let l1 = Tcl_UniCharToLower(c1 as c_int);
            let l2 = Tcl_UniCharToLower(c2 as c_int);
            if l1 != l2 {
                return l1 - l2;
            }
        }
        p1 = p1.add(u1.max(1));
        p2 = p2.add(u2.max(1));
    }
    0
}

#[no_mangle]
pub unsafe extern "C" fn TclUtfNcmp(s1: *const c_char, s2: *const c_char, n: usize) -> c_int {
    Tcl_UtfNcmp(s1, s2, n)
}

#[no_mangle]
pub unsafe extern "C" fn TclUtfNcasecmp(s1: *const c_char, s2: *const c_char, n: usize) -> c_int {
    Tcl_UtfNcasecmp(s1, s2, n)
}

fn uni_char(ch: c_int) -> Option<char> {
    char::from_u32(ch as u32)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UniCharIsAlnum(ch: c_int) -> c_int {
    c_int::from(uni_char(ch).map_or(false, |c| c.is_alphanumeric()))
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UniCharIsAlpha(ch: c_int) -> c_int {
    c_int::from(uni_char(ch).map_or(false, |c| c.is_alphabetic()))
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UniCharIsDigit(ch: c_int) -> c_int {
    c_int::from(uni_char(ch).map_or(false, |c| c.is_numeric()))
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UniCharIsLower(ch: c_int) -> c_int {
    c_int::from(uni_char(ch).map_or(false, |c| c.is_lowercase()))
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UniCharIsSpace(ch: c_int) -> c_int {
    c_int::from(uni_char(ch).map_or(false, |c| c.is_whitespace()))
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UniCharIsUpper(ch: c_int) -> c_int {
    c_int::from(uni_char(ch).map_or(false, |c| c.is_uppercase()))
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UniCharIsWordChar(ch: c_int) -> c_int {
    c_int::from(uni_char(ch).map_or(false, |c| c.is_alphanumeric() || c == '_'))
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UniCharIsControl(ch: c_int) -> c_int {
    c_int::from(uni_char(ch).map_or(false, |c| c.is_control()))
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UniCharIsGraph(ch: c_int) -> c_int {
    c_int::from(uni_char(ch).map_or(false, |c| !c.is_control() && !c.is_whitespace()))
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UniCharIsPrint(ch: c_int) -> c_int {
    c_int::from(uni_char(ch).map_or(false, |c| !c.is_control()))
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UniCharIsPunct(ch: c_int) -> c_int {
    c_int::from(uni_char(ch).map_or(false, |c| {
        c.is_ascii_punctuation() || (!c.is_alphanumeric() && !c.is_whitespace() && !c.is_control())
    }))
}

pub fn fill_extra(s: &mut TclStubs) {
    let slots: &[(usize, *const c_void)] = &[
        (12, Tcl_Sleep as *const () as *const c_void),
        (23, Tcl_DbNewByteArrayObj as *const () as *const c_void),
        (50, Tcl_NewByteArrayObj as *const () as *const c_void),
        (58, Tcl_SetByteArrayLength as *const () as *const c_void),
        (59, Tcl_SetByteArrayObj as *const () as *const c_void),
        (69, Tcl_AppendElement as *const () as *const c_void),
        (77, Tcl_GetDayTime as *const () as *const c_void),
        (83, Tcl_Concat as *const () as *const c_void),
        (119, Tcl_DStringEndSublist as *const () as *const c_void),
        (125, Tcl_DStringStartSublist as *const () as *const c_void),
        (162, Tcl_GetHostName as *const () as *const c_void),
        (165, Tcl_GetNameOfExecutable as *const () as *const c_void),
        (203, Tcl_PutEnv as *const () as *const c_void),
        (320, Tcl_UniCharAtIndex as *const () as *const c_void),
        (321, Tcl_UniCharToLower as *const () as *const c_void),
        (322, Tcl_UniCharToTitle as *const () as *const c_void),
        (323, Tcl_UniCharToUpper as *const () as *const c_void),
        (325, TclUtfAtIndex as *const () as *const c_void),
        (326, TclUtfCharComplete as *const () as *const c_void),
        (327, Tcl_UtfBackslash as *const () as *const c_void),
        (328, Tcl_UtfFindFirst as *const () as *const c_void),
        (329, Tcl_UtfFindLast as *const () as *const c_void),
        (330, TclUtfNext as *const () as *const c_void),
        (331, TclUtfPrev as *const () as *const c_void),
        (334, Tcl_UtfToLower as *const () as *const c_void),
        (335, Tcl_UtfToTitle as *const () as *const c_void),
        (337, Tcl_UtfToUpper as *const () as *const c_void),
        (340, Tcl_GetMonotonicTime as *const () as *const c_void),
        (342, Tcl_SleepMicroSeconds as *const () as *const c_void),
        (345, Tcl_UniCharIsAlnum as *const () as *const c_void),
        (346, Tcl_UniCharIsAlpha as *const () as *const c_void),
        (347, Tcl_UniCharIsDigit as *const () as *const c_void),
        (348, Tcl_UniCharIsLower as *const () as *const c_void),
        (349, Tcl_UniCharIsSpace as *const () as *const c_void),
        (350, Tcl_UniCharIsUpper as *const () as *const c_void),
        (351, Tcl_UniCharIsWordChar as *const () as *const c_void),
        (365, Tcl_GetCwd as *const () as *const c_void),
        (366, Tcl_Chdir as *const () as *const c_void),
        (367, Tcl_Access as *const () as *const c_void),
        (369, TclUtfNcmp as *const () as *const c_void),
        (370, TclUtfNcasecmp as *const () as *const c_void),
        (372, Tcl_UniCharIsControl as *const () as *const c_void),
        (373, Tcl_UniCharIsGraph as *const () as *const c_void),
        (374, Tcl_UniCharIsPrint as *const () as *const c_void),
        (375, Tcl_UniCharIsPunct as *const () as *const c_void),
        (482, Tcl_GetTime as *const () as *const c_void),
        (647, Tcl_UniCharToUtfDString as *const () as *const c_void),
        (648, Tcl_UtfToUniCharDString as *const () as *const c_void),
        (654, Tcl_UtfCharComplete as *const () as *const c_void),
        (655, Tcl_UtfNext as *const () as *const c_void),
        (656, Tcl_UtfPrev as *const () as *const c_void),
        (668, Tcl_UniCharLen as *const () as *const c_void),
        (671, Tcl_UtfAtIndex as *const () as *const c_void),
        (685, Tcl_DStringToObj as *const () as *const c_void),
        (686, Tcl_UtfNcmp as *const () as *const c_void),
        (687, Tcl_UtfNcasecmp as *const () as *const c_void),
    ];
    for &(idx, fp) in slots {
        s.slots[idx] = fp;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::*;

    #[test]
    fn extra_c_api_helpers_work() {
        unsafe {
            let interp = Tcl_CreateInterp();
            assert!(!Tcl_InitStubs(
                interp,
                b"9.1\0".as_ptr() as *const c_char,
                0,
                crate::stubs_generated::TCL_STUB_MAGIC,
            )
            .is_null());

            // Time/sleep basics.
            let mut tm = TclTime { sec: 0, usec: 0 };
            Tcl_GetTime(&mut tm);
            assert!(tm.sec > 0);
            assert!(Tcl_GetDayTime() > 0);
            assert!(Tcl_GetMonotonicTime() >= 0);
            Tcl_Sleep(1);
            Tcl_SleepMicroSeconds(100);
            assert!(!Tcl_GetHostName().is_null());
            assert!(!CStr::from_ptr(Tcl_GetHostName()).to_bytes().is_empty());
            assert!(!Tcl_GetNameOfExecutable().is_null());

            // PutEnv and access/chdir.
            let assign = CString::new("RTCL_CAPI_EXTRA_ENV=val42").unwrap();
            assert_eq!(Tcl_PutEnv(assign.as_ptr()), 0);
            assert_eq!(std::env::var("RTCL_CAPI_EXTRA_ENV").unwrap(), "val42");
            let bad_assign = CString::new("NOEQUALS").unwrap();
            assert_eq!(Tcl_PutEnv(bad_assign.as_ptr()), -1);
            std::env::remove_var("RTCL_CAPI_EXTRA_ENV");

            let exe =
                CString::new(std::env::current_exe().unwrap().to_string_lossy().as_ref()).unwrap();
            assert_eq!(Tcl_Access(exe.as_ptr(), 0), 0);
            let missing = CString::new("/definitely/not/here_rtcl").unwrap();
            assert_eq!(Tcl_Access(missing.as_ptr(), 0), -1);

            let old_cwd = std::env::current_dir().unwrap();
            let tmp = std::env::temp_dir();
            let tmp_c = CString::new(tmp.to_string_lossy().as_ref()).unwrap();
            assert_eq!(Tcl_Chdir(tmp_c.as_ptr()), 0);
            let mut ds: TclDString = std::mem::zeroed();
            Tcl_DStringInit(&mut ds);
            let cwd = Tcl_GetCwd(interp, &mut ds);
            assert!(!cwd.is_null());
            assert!(!CStr::from_ptr(cwd).to_bytes().is_empty());
            Tcl_DStringFree(&mut ds);
            let old_c = CString::new(old_cwd.to_string_lossy().as_ref()).unwrap();
            assert_eq!(Tcl_Chdir(old_c.as_ptr()), 0);

            // Concat and AppendElement.
            let parts = [
                CString::new("  a  ").unwrap(),
                CString::new("b c").unwrap(),
                CString::new("   ").unwrap(),
                CString::new("d").unwrap(),
            ];
            let ptrs: Vec<*const c_char> = parts.iter().map(|c| c.as_ptr()).collect();
            let merged = Tcl_Concat(ptrs.len() as TclSize, ptrs.as_ptr());
            assert_eq!(CStr::from_ptr(merged).to_str().unwrap(), "a b c d");
            Tcl_Free(merged as *mut c_void);

            Tcl_ResetResult(interp);
            Tcl_AppendElement(interp, b"hello world\0".as_ptr() as *const c_char);
            Tcl_AppendElement(interp, b"tail\0".as_ptr() as *const c_char);
            assert_eq!(
                crate::obj_string(Tcl_GetObjResult(interp)),
                "{hello world} tail"
            );

            // DString sublist / ToObj.
            let mut ds: TclDString = std::mem::zeroed();
            Tcl_DStringInit(&mut ds);
            Tcl_DStringAppend(&mut ds, b"abc\0".as_ptr() as *const c_char, 3);
            Tcl_DStringStartSublist(&mut ds);
            Tcl_DStringAppend(&mut ds, b"d\0".as_ptr() as *const c_char, 1);
            Tcl_DStringEndSublist(&mut ds);
            assert_eq!(CStr::from_ptr(ds.string).to_str().unwrap(), "abc {d}");
            let dobj = Tcl_DStringToObj(&mut ds);
            assert_eq!(crate::obj_string(dobj), "abc {d}");
            assert_eq!(ds.length, 0);
            Tcl_DStringFree(&mut ds);

            // Byte array helpers.
            let raw = [0u8, 1, 2, 0xff];
            let bo = Tcl_NewByteArrayObj(raw.as_ptr(), raw.len() as TclSize);
            let mut nbytes: TclSize = 0;
            let bp = Tcl_GetBytesFromObj(interp, bo, &mut nbytes);
            assert_eq!(nbytes, 4);
            assert_eq!(&std::slice::from_raw_parts(bp, 4), &raw);
            let bp2 = Tcl_SetByteArrayLength(bo, 6);
            assert_eq!(obj_box(bo).obj.length, 6);
            assert_eq!(&std::slice::from_raw_parts(bp2, 4), &raw);
            assert_eq!(*bp2.add(5), 0);
            Tcl_SetByteArrayObj(bo, b"xy".as_ptr(), 2);
            let bp = Tcl_GetBytesFromObj(interp, bo, &mut nbytes);
            assert_eq!(nbytes, 2);
            assert_eq!(&std::slice::from_raw_parts(bp, 2), b"xy");

            // UTF / UniChar APIs.
            let uni = "αβγ\0".as_bytes();
            assert_eq!(
                Tcl_UniCharAtIndex(uni.as_ptr() as *const c_char, 1),
                'β' as c_int
            );
            let beta_ptr = TclUtfAtIndex(uni.as_ptr() as *const c_char, 1);
            assert_eq!(CStr::from_ptr(beta_ptr).to_str().unwrap(), "βγ");
            let nxt = TclUtfNext(uni.as_ptr() as *const c_char);
            assert_eq!(
                Tcl_UtfPrev(TclUtfNext(nxt), uni.as_ptr() as *const c_char),
                nxt
            );
            assert_eq!(TclUtfCharComplete(uni.as_ptr() as *const c_char, 1), 0);
            assert_eq!(TclUtfCharComplete(uni.as_ptr() as *const c_char, 2), 1);
            assert_eq!(Tcl_UniCharToLower('A' as c_int), 'a' as c_int);
            assert_eq!(Tcl_UniCharToUpper('a' as c_int), 'A' as c_int);
            assert_eq!(Tcl_UniCharToTitle('a' as c_int), 'A' as c_int);
            let unis = [b'A' as c_int, b'b' as c_int, 0];
            assert_eq!(Tcl_UniCharLen(unis.as_ptr()), 2);
            let mut ds: TclDString = std::mem::zeroed();
            Tcl_DStringInit(&mut ds);
            let up = Tcl_UniCharToUtfDString([0x3b1 as c_int, 0x3b2 as c_int].as_ptr(), 2, &mut ds);
            assert_eq!(CStr::from_ptr(up).to_str().unwrap(), "αβ");
            Tcl_DStringFree(&mut ds);
            Tcl_DStringInit(&mut ds);
            let back =
                Tcl_UtfToUniCharDString("αβγ\0".as_bytes().as_ptr() as *const c_char, -1, &mut ds);
            assert!(!back.is_null());
            assert_eq!(*back.add(0), 0x3b1 as c_int);
            assert_eq!(*back.add(2), 0x3b3 as c_int);
            assert_eq!(*back.add(3), 0);
            Tcl_DStringFree(&mut ds);

            let mut found = *b"abcabc\0";
            let _ = &mut found;
            let first = Tcl_UtfFindFirst(b"abcabc\0".as_ptr() as *const c_char, 'b' as c_int);
            assert_eq!(CStr::from_ptr(first).to_str().unwrap(), "bcabc");
            let last = Tcl_UtfFindLast(b"abcabc\0".as_ptr() as *const c_char, 'b' as c_int);
            assert_eq!(CStr::from_ptr(last).to_str().unwrap(), "bc");

            let mut ubuf = *b"aBc\0\0\0\0\0\0\0\0\0";
            let ulen = Tcl_UtfToUpper(ubuf.as_mut_ptr() as *mut c_char);
            assert_eq!(ulen, 3);
            assert_eq!(
                unsafe { CStr::from_ptr(ubuf.as_ptr() as *const c_char) }
                    .to_str()
                    .unwrap(),
                "ABC"
            );
            let mut lbuf = *b"aBc\0\0\0\0\0\0\0\0\0";
            Tcl_UtfToLower(lbuf.as_mut_ptr() as *mut c_char);
            assert_eq!(
                unsafe { CStr::from_ptr(lbuf.as_ptr() as *const c_char) }
                    .to_str()
                    .unwrap(),
                "abc"
            );
            let mut tbuf = *b"aBc\0\0\0\0\0\0\0\0\0";
            Tcl_UtfToTitle(tbuf.as_mut_ptr() as *mut c_char);
            assert_eq!(
                unsafe { CStr::from_ptr(tbuf.as_ptr() as *const c_char) }
                    .to_str()
                    .unwrap(),
                "Abc"
            );

            assert_eq!(
                Tcl_UtfNcmp(
                    "αβ\0".as_bytes().as_ptr() as *const c_char,
                    "αγ\0".as_bytes().as_ptr() as *const c_char,
                    1
                ),
                0
            );
            assert!(
                Tcl_UtfNcmp(
                    "αβ\0".as_bytes().as_ptr() as *const c_char,
                    "αγ\0".as_bytes().as_ptr() as *const c_char,
                    2
                ) < 0
            );
            assert_eq!(
                Tcl_UtfNcasecmp(
                    b"Abc\0".as_ptr() as *const c_char,
                    b"aBC\0".as_ptr() as *const c_char,
                    3
                ),
                0
            );

            let mut read: c_int = 0;
            let mut out = [0i8; 8];
            let n = Tcl_UtfBackslash(
                b"\\nX\0".as_ptr() as *const c_char,
                &mut read,
                out.as_mut_ptr(),
            );
            assert_eq!(n, 1);
            assert_eq!(read, 2);
            assert_eq!(out[0] as u8, b'\n');

            assert_eq!(Tcl_UniCharIsAlpha('A' as c_int), 1);
            assert_eq!(Tcl_UniCharIsUpper('A' as c_int), 1);
            assert_eq!(Tcl_UniCharIsLower('A' as c_int), 0);
            assert_eq!(Tcl_UniCharIsDigit('5' as c_int), 1);
            assert_eq!(Tcl_UniCharIsAlnum('5' as c_int), 1);
            assert_eq!(Tcl_UniCharIsSpace(' ' as c_int), 1);
            assert_eq!(Tcl_UniCharIsWordChar('_' as c_int), 1);
            assert_eq!(Tcl_UniCharIsControl('\n' as c_int), 1);
            assert_eq!(Tcl_UniCharIsGraph('\n' as c_int), 0);
            assert_eq!(Tcl_UniCharIsPrint('!' as c_int), 1);
            assert_eq!(Tcl_UniCharIsPunct('!' as c_int), 1);

            Tcl_DeleteInterp(interp);
        }
    }
}
