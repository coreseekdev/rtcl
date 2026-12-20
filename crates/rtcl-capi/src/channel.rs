//! `Tcl_Channel` 核心子集：把 rtcl 的通道命令（`open`/`read`/`puts`/
//! `flush`/`eof`/`gets`/`seek`/`tell`/`fconfigure`/`close`）映射为 C API。
//!
//! `Tcl_Channel` 是本层稳定句柄（按 (interp, 通道名) 去重）；真正的通道
//! 状态仍归解释器的通道表。自定义 `Tcl_ChannelType` 实装（CreateChannel /
//! GetChannelType）不在本子集内，对应槽保持 null（不伪造）。

use crate::{
    inner_key, tcl_interp_from_ptr, TclDString, TclInterp, TclObj, TCL_ERROR, TCL_OK,
};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int};
use std::ptr;

/// Tcl 通道模式位。
pub const TCL_READABLE: c_int = 1 << 1;
pub const TCL_WRITABLE: c_int = 1 << 2;
pub const TCL_STDIN: c_int = 0;
pub const TCL_STDOUT: c_int = 1;
pub const TCL_STDERR: c_int = 2;

#[repr(C)]
pub struct TclChannel {
    interp_key: usize,
    name: CString,
    mode: c_int,
}

thread_local! {
    static CH_CACHE: RefCell<HashMap<(usize, String), *mut TclChannel>> =
        RefCell::new(HashMap::new());
    /// 最近创建的解释器（`Tcl_GetStdChannel` 无 interp 参数时使用）。
    static CURRENT_INTERP: Cell<usize> = const { Cell::new(0) };
}

pub(crate) fn note_interp(key: usize) {
    CURRENT_INTERP.with(|c| c.set(key));
}

fn interp_for(key: usize) -> Option<*mut TclInterp> {
    crate::INTERP_BY_INNER.with(|m| m.borrow().get(&key).copied())
}

pub(crate) fn current_interp() -> Option<*mut TclInterp> {
    let key = CURRENT_INTERP.with(|c| c.get());
    interp_for(key)
}

unsafe fn result_obj_string(interp: *mut TclInterp) -> Option<String> {
    let t = tcl_interp_from_ptr(interp)?;
    if t.result.is_null() {
        return Some(String::new());
    }
    let p = crate::Tcl_GetStringFromObj(t.result, ptr::null_mut());
    if p.is_null() {
        None
    } else {
        Some(CStr::from_ptr(p).to_string_lossy().into_owned())
    }
}

/// 执行 objv 形式的命令，返回 (rc, result string)。
unsafe fn eval_words(interp: *mut TclInterp, words: &[&[u8]]) -> (c_int, String) {
    let mut objs: Vec<*mut TclObj> = words
        .iter()
        .map(|w| crate::Tcl_NewStringObj(w.as_ptr() as *const c_char, w.len() as crate::TclSize))
        .collect();
    let rc = crate::Tcl_EvalObjv(
        interp,
        objs.len() as crate::TclSize,
        objs.as_mut_ptr(),
        0,
    );
    let out = result_obj_string(interp).unwrap_or_default();
    for o in objs {
        crate::Tcl_DecrRefCount(o);
    }
    (rc, out)
}

unsafe fn eval_words_rc(interp: *mut TclInterp, words: &[&[u8]]) -> c_int {
    let (rc, _) = eval_words(interp, words);
    if rc == TCL_OK {
        TCL_OK
    } else {
        TCL_ERROR
    }
}

unsafe fn intern(interp: *mut TclInterp, name: &str, mode: c_int) -> *mut TclChannel {
    let key = inner_key(interp);
    CH_CACHE.with(|m| {
        if let Some(p) = m.borrow().get(&(key, name.to_string())) {
            if mode != 0 {
                (**p).mode = mode;
            }
            return *p;
        }
        let p = Box::into_raw(Box::new(TclChannel {
            interp_key: key,
            name: CString::new(name).unwrap_or_default(),
            mode,
        }));
        m.borrow_mut().insert((key, name.to_string()), p);
        p
    })
}

unsafe fn chan_name(chan: *mut TclChannel) -> Option<&'static [u8]> {
    if chan.is_null() {
        return None;
    }
    // SAFETY: CString 生命周期与本句柄同长；返回给 C 的读取面。
    let bytes = (*chan).name.to_bytes();
    Some(std::slice::from_raw_parts(bytes.as_ptr(), bytes.len()))
}

unsafe fn chan_interp(chan: *mut TclChannel) -> Option<*mut TclInterp> {
    if chan.is_null() {
        return None;
    }
    interp_for((*chan).interp_key)
}

fn special_mode(name: &[u8]) -> c_int {
    match name {
        b"stdin" => TCL_READABLE,
        b"stdout" | b"stderr" => TCL_WRITABLE,
        _ => 0,
    }
}

/// `open` modeString → 模式位。
fn open_mode(mode: &[u8]) -> c_int {
    let plus = mode.contains(&b'+');
    let mut m = 0;
    if mode.contains(&b'r') {
        m |= TCL_READABLE;
        if plus {
            m |= TCL_WRITABLE;
        }
    } else if mode.contains(&b'w') || mode.contains(&b'a') {
        m |= TCL_WRITABLE;
        if plus {
            m |= TCL_READABLE;
        }
    }
    m
}

unsafe fn channel_exists(interp: *mut TclInterp, name: &[u8]) -> bool {
    let (rc, names) = eval_words(interp, &[b"chan".as_ref(), b"names".as_ref()]);
    rc == TCL_OK && names.split_whitespace().any(|n| n.as_bytes() == name)
}

unsafe fn cached_mode(interp: *mut TclInterp, name: &[u8]) -> c_int {
    let key = inner_key(interp);
    let n = String::from_utf8_lossy(name).into_owned();
    CH_CACHE.with(|m| {
        m.borrow()
            .get(&(key, n))
            .map(|p| (**p).mode)
            .unwrap_or(0)
    })
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_OpenFileChannel(
    interp: *mut TclInterp,
    file_name: *const c_char,
    mode_string: *const c_char,
    _permissions: c_int,
) -> *mut TclChannel {
    if interp.is_null() || file_name.is_null() || mode_string.is_null() {
        return ptr::null_mut();
    }
    let file = CStr::from_ptr(file_name).to_bytes();
    let mode = CStr::from_ptr(mode_string).to_bytes();
    let (rc, name) = eval_words(interp, &[b"open".as_ref(), file, mode]);
    if rc != TCL_OK || name.is_empty() {
        return ptr::null_mut();
    }
    intern(interp, &name, open_mode(mode))
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetChannel(
    interp: *mut TclInterp,
    chan_name: *const c_char,
    mode_ptr: *mut c_int,
) -> *mut TclChannel {
    if interp.is_null() || chan_name.is_null() {
        return ptr::null_mut();
    }
    let raw = CStr::from_ptr(chan_name).to_bytes();
    if !channel_exists(interp, raw) {
        return ptr::null_mut();
    }
    let mode = special_mode(raw);
    let mode = if mode != 0 { mode } else { cached_mode(interp, raw) };
    if !mode_ptr.is_null() {
        *mode_ptr = mode;
    }
    let name = String::from_utf8_lossy(raw).into_owned();
    intern(interp, &name, mode)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetChannelName(chan: *mut TclChannel) -> *const c_char {
    match chan_name(chan) {
        Some(b) => b.as_ptr() as *const c_char,
        None => ptr::null(),
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetChannelMode(chan: *mut TclChannel) -> c_int {
    match chan_name(chan) {
        Some(name) => {
            let special = special_mode(name);
            if special != 0 {
                special
            } else {
                (*chan).mode
            }
        }
        None => 0,
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetStdChannel(ty: c_int) -> *mut TclChannel {
    let name = match ty {
        TCL_STDIN => "stdin",
        TCL_STDOUT => "stdout",
        TCL_STDERR => "stderr",
        _ => return ptr::null_mut(),
    };
    match current_interp() {
        Some(interp) => intern(interp, name, special_mode(name.as_bytes())),
        None => ptr::null_mut(),
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_CloseEx(
    interp: *mut TclInterp,
    chan: *mut TclChannel,
    _flags: c_int,
) -> c_int {
    if interp.is_null() || chan.is_null() {
        return TCL_ERROR;
    }
    let Some(name) = chan_name(chan) else {
        return TCL_ERROR;
    };
    let rc = eval_words_rc(interp, &[b"close".as_ref(), name]);
    let key = inner_key(interp);
    let ns = String::from_utf8_lossy(name).into_owned();
    let removed = CH_CACHE.with(|m| m.borrow_mut().remove(&(key, ns)));
    if let Some(p) = removed {
        if p == chan {
            drop(Box::from_raw(chan));
        } else {
            // 句柄已被替换：保留旧盒，避免 use-after-free。
        }
    }
    rc
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_Read(
    chan: *mut TclChannel,
    buf: *mut c_char,
    to_read: crate::TclSize,
) -> crate::TclSize {
    let (Some(interp), Some(name)) = (chan_interp(chan), chan_name(chan)) else {
        return -1;
    };
    if buf.is_null() {
        return -1;
    }
    let (rc, data) = if to_read < 0 {
        eval_words(interp, &[b"read".as_ref(), name])
    } else {
        let n = to_read.to_string();
        eval_words(interp, &[b"read".as_ref(), name, n.as_bytes()])
    };
    if rc != TCL_OK {
        return -1;
    }
    let bytes = data.as_bytes();
    let n = bytes.len().min(to_read.max(0) as usize);
    ptr::copy_nonoverlapping(bytes.as_ptr() as *const c_char, buf, n);
    n as crate::TclSize
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_Write(
    chan: *mut TclChannel,
    s: *const c_char,
    slen: crate::TclSize,
) -> crate::TclSize {
    let (Some(interp), Some(name)) = (chan_interp(chan), chan_name(chan)) else {
        return -1;
    };
    if s.is_null() || slen < 0 {
        return -1;
    }
    let data = std::slice::from_raw_parts(s as *const u8, slen as usize);
    let rc = eval_words_rc(
        interp,
        &[b"puts".as_ref(), b"-nonewline".as_ref(), name, data],
    );
    if rc != TCL_OK {
        -1
    } else {
        slen
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_Flush(chan: *mut TclChannel) -> c_int {
    let (Some(interp), Some(name)) = (chan_interp(chan), chan_name(chan)) else {
        return TCL_ERROR;
    };
    eval_words_rc(interp, &[b"flush".as_ref(), name])
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_Eof(chan: *mut TclChannel) -> c_int {
    let (Some(interp), Some(name)) = (chan_interp(chan), chan_name(chan)) else {
        return 1;
    };
    let (rc, v) = eval_words(interp, &[b"eof".as_ref(), name]);
    if rc != TCL_OK {
        return 1;
    }
    if v.trim() == "1" {
        1
    } else {
        0
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_Gets(chan: *mut TclChannel, ds: *mut TclDString) -> crate::TclSize {
    let (Some(interp), Some(name)) = (chan_interp(chan), chan_name(chan)) else {
        return -1;
    };
    let (rc, line) = eval_words(interp, &[b"gets".as_ref(), name]);
    if rc != TCL_OK || ds.is_null() {
        return -1;
    }
    crate::Tcl_DStringAppend(ds, line.as_ptr() as *const c_char, line.len() as crate::TclSize);
    line.len() as crate::TclSize
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_Seek(
    chan: *mut TclChannel,
    offset: std::os::raw::c_longlong,
    mode: c_int,
) -> std::os::raw::c_longlong {
    let (Some(interp), Some(name)) = (chan_interp(chan), chan_name(chan)) else {
        return -1;
    };
    let off = offset.to_string();
    let origin = match mode {
        1 => "current",
        2 => "end",
        _ => "start",
    };
    let (rc, _) = eval_words(
        interp,
        &[b"seek".as_ref(), name, off.as_bytes(), origin.as_bytes()],
    );
    if rc != TCL_OK {
        return -1;
    }
    // Tcl 的 `seek` 返回空串；C API 返回新位置。
    let (trc, v) = eval_words(interp, &[b"tell".as_ref(), name]);
    if trc != TCL_OK {
        return -1;
    }
    v.trim().parse::<i64>().unwrap_or(-1)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_Tell(chan: *mut TclChannel) -> std::os::raw::c_longlong {
    let (Some(interp), Some(name)) = (chan_interp(chan), chan_name(chan)) else {
        return -1;
    };
    let (rc, v) = eval_words(interp, &[b"tell".as_ref(), name]);
    if rc != TCL_OK {
        return -1;
    }
    v.trim().parse::<i64>().unwrap_or(-1)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_SetChannelOption(
    interp: *mut TclInterp,
    chan: *mut TclChannel,
    option: *const c_char,
    value: *const c_char,
) -> c_int {
    if interp.is_null() || option.is_null() || value.is_null() {
        return TCL_ERROR;
    }
    let Some(name) = chan_name(chan) else {
        return TCL_ERROR;
    };
    eval_words_rc(
        interp,
        &[
            b"fconfigure".as_ref(),
            name,
            CStr::from_ptr(option).to_bytes(),
            CStr::from_ptr(value).to_bytes(),
        ],
    )
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetChannelOption(
    interp: *mut TclInterp,
    chan: *mut TclChannel,
    option: *const c_char,
    ds: *mut TclDString,
) -> c_int {
    if interp.is_null() || ds.is_null() {
        return TCL_ERROR;
    }
    let Some(name) = chan_name(chan) else {
        return TCL_ERROR;
    };
    let (rc, v) = if option.is_null() || *option == 0 {
        eval_words(interp, &[b"fconfigure".as_ref(), name])
    } else {
        eval_words(
            interp,
            &[
                b"fconfigure".as_ref(),
                name,
                CStr::from_ptr(option).to_bytes(),
            ],
        )
    };
    if rc != TCL_OK {
        return TCL_ERROR;
    }
    crate::Tcl_DStringAppend(ds, v.as_ptr() as *const c_char, v.len() as crate::TclSize);
    TCL_OK
}


#[no_mangle]
pub unsafe extern "C" fn Tcl_InputBuffered(chan: *mut TclChannel) -> c_int {
    let (Some(interp), Some(name)) = (chan_interp(chan), chan_name(chan)) else {
        return 0;
    };
    let (rc, v) = eval_words(
        interp,
        &[b"chan".as_ref(), b"pending".as_ref(), b"input".as_ref(), name],
    );
    if rc != TCL_OK {
        return 0;
    }
    v.trim().parse::<c_int>().unwrap_or(0)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_InputBlocked(chan: *mut TclChannel) -> c_int {
    let (Some(interp), Some(name)) = (chan_interp(chan), chan_name(chan)) else {
        return 0;
    };
    let (rc, v) = eval_words(interp, &[b"chan".as_ref(), b"blocked".as_ref(), name]);
    if rc != TCL_OK {
        return 0;
    }
    if v.trim() == "1" { 1 } else { 0 }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetChannelBufferSize(chan: *mut TclChannel) -> crate::TclSize {
    let (Some(interp), Some(name)) = (chan_interp(chan), chan_name(chan)) else {
        return 0;
    };
    let (rc, v) = eval_words(
        interp,
        &[b"fconfigure".as_ref(), name, b"-buffersize".as_ref()],
    );
    if rc != TCL_OK {
        return 0;
    }
    v.trim().parse::<crate::TclSize>().unwrap_or(0)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_SetChannelBufferSize(chan: *mut TclChannel, sz: crate::TclSize) {
    let (Some(interp), Some(name)) = (chan_interp(chan), chan_name(chan)) else {
        return;
    };
    let val = sz.to_string();
    let _ = eval_words(
        interp,
        &[
            b"fconfigure".as_ref(),
            name,
            b"-buffersize".as_ref(),
            val.as_bytes(),
        ],
    );
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_RegisterChannel(interp: *mut TclInterp, chan: *mut TclChannel) {
    if interp.is_null() || chan.is_null() {
        return;
    }
    let Some(name) = chan_name(chan) else { return };
    let name = String::from_utf8_lossy(name).into_owned();
    let mode = (*chan).mode;
    intern(interp, &name, mode);
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UnregisterChannel(
    interp: *mut TclInterp,
    chan: *mut TclChannel,
) -> c_int {
    if interp.is_null() || chan.is_null() {
        return -1;
    }
    let Some(name) = chan_name(chan) else {
        return -1;
    };
    let key = inner_key(interp);
    let ns = String::from_utf8_lossy(name).into_owned();
    let removed = CH_CACHE.with(|m| m.borrow_mut().remove(&(key, ns)));
    match removed {
        Some(p) if p == chan => {
            let rc = eval_words_rc(interp, &[b"close".as_ref(), name]);
            drop(Box::from_raw(chan));
            rc
        }
        Some(p) => {
            // 属于其它解释器的句柄：仅撤销本解释器映射。
            CH_CACHE.with(|m| m.borrow_mut().insert((key, String::from_utf8_lossy(name).into_owned()), p));
            0
        }
        None => -1,
    }
}

/// 解释器销毁：释放该解释器的全部通道句柄（不关闭底层通道——解释器
/// 自身的通道表随销毁清理）。
pub(crate) unsafe fn teardown(interp: *mut TclInterp) {
    if interp.is_null() {
        return;
    }
    let key = inner_key(interp);
    let ptrs: Vec<*mut TclChannel> = CH_CACHE.with(|m| {
        let mut map = m.borrow_mut();
        let keep: Vec<(String, *mut TclChannel)> = map
            .iter()
            .filter(|((k, _), _)| *k == key)
            .map(|((_, n), p)| (n.clone(), *p))
            .collect();
        for (n, _) in &keep {
            map.remove(&(key, n.clone()));
        }
        keep.into_iter().map(|(_, p)| p).collect()
    });
    for p in ptrs {
        if !p.is_null() {
            drop(Box::from_raw(p));
        }
    }
}

/// 填充通道相关 TclStubs 槽位。
pub(crate) fn fill_channel(s: &mut crate::stubs_generated::TclStubs) {
    use std::os::raw::c_void;
    s.slots[126] = Tcl_Eof as *const () as *const c_void;
    s.slots[146] = Tcl_Flush as *const () as *const c_void;
    s.slots[151] = Tcl_GetChannel as *const () as *const c_void;
    s.slots[155] = Tcl_GetChannelMode as *const () as *const c_void;
    s.slots[156] = Tcl_GetChannelName as *const () as *const c_void;
    s.slots[157] = Tcl_GetChannelOption as *const () as *const c_void;
    s.slots[152] = Tcl_GetChannelBufferSize as *const () as *const c_void;
    s.slots[169] = Tcl_Gets as *const () as *const c_void;
    s.slots[173] = Tcl_GetStdChannel as *const () as *const c_void;
    s.slots[182] = Tcl_InputBlocked as *const () as *const c_void;
    s.slots[183] = Tcl_InputBuffered as *const () as *const c_void;
    s.slots[198] = Tcl_OpenFileChannel as *const () as *const c_void;
    s.slots[206] = Tcl_Read as *const () as *const c_void;
    s.slots[210] = Tcl_RegisterChannel as *const () as *const c_void;
    s.slots[224] = Tcl_SetChannelBufferSize as *const () as *const c_void;
    s.slots[225] = Tcl_SetChannelOption as *const () as *const c_void;
    s.slots[252] = Tcl_UnregisterChannel as *const () as *const c_void;
    s.slots[263] = Tcl_Write as *const () as *const c_void;
    s.slots[491] = Tcl_Seek as *const () as *const c_void;
    s.slots[492] = Tcl_Tell as *const () as *const c_void;
    s.slots[624] = Tcl_CloseEx as *const () as *const c_void;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::raw::c_char;

    #[test]
    fn channel_file_roundtrip_and_std() {
        unsafe {
            let interp = crate::Tcl_CreateInterp();
            let path = b"/tmp/rtcl_capi_chan_rs.txt\0";
            let ch = Tcl_OpenFileChannel(
                interp,
                path.as_ptr() as *const c_char,
                b"w+\0".as_ptr() as *const c_char,
                0o644,
            );
            assert!(!ch.is_null());
            assert_eq!(Tcl_Write(ch, b"hello\nworld".as_ptr() as *const c_char, 11), 11);
            assert_eq!(Tcl_Flush(ch), TCL_OK);
            assert_eq!(Tcl_Seek(ch, 0, 0), 0);
            let mut buf = [0u8; 8];
            assert_eq!(Tcl_Read(ch, buf.as_mut_ptr() as *mut c_char, 5), 5);
            assert_eq!(&buf[..5], b"hello");
            let mut ds = crate::TclDString {
                string: std::ptr::null_mut(),
                length: 0,
                space_avl: 0,
                static_space: [0; crate::TCL_DSTRING_STATIC_SIZE],
            };
            crate::Tcl_DStringInit(&mut ds);
            let n = Tcl_Gets(ch, &mut ds);
            assert_eq!(n, 0);
            assert_eq!(ds.length, 0);
            crate::Tcl_DStringFree(&mut ds);
            assert_eq!(Tcl_Seek(ch, 6, 0), 6);
            let mut ds2 = crate::TclDString {
                string: std::ptr::null_mut(),
                length: 0,
                space_avl: 0,
                static_space: [0; crate::TCL_DSTRING_STATIC_SIZE],
            };
            crate::Tcl_DStringInit(&mut ds2);
            let n2 = Tcl_Gets(ch, &mut ds2);
            assert_eq!(n2, 5);
            assert_eq!(std::ffi::CStr::from_ptr(ds2.string).to_bytes(), b"world");
            assert_eq!(ds2.length, 5);
            crate::Tcl_DStringFree(&mut ds2);
            assert_eq!(Tcl_Tell(ch), 11);
            assert_eq!(Tcl_Eof(ch), 1);
            assert_eq!(Tcl_CloseEx(interp, ch, 0), TCL_OK);
            let _ = std::fs::remove_file("/tmp/rtcl_capi_chan_rs.txt");

            let mut mode = 0;
            let out = Tcl_GetChannel(interp, b"stdout\0".as_ptr() as *const c_char, &mut mode);
            assert!(!out.is_null());
            assert!(mode & TCL_WRITABLE != 0);
            assert_eq!(Tcl_GetChannelMode(out) & TCL_WRITABLE, TCL_WRITABLE);
            assert!(!Tcl_GetStdChannel(TCL_STDERR).is_null());
            crate::Tcl_DeleteInterp(interp);
        }
    }
}

#[cfg(test)]
mod tests_extra {
    use super::*;
    use std::os::raw::c_char;

    #[test]
    fn channel_buffer_size_pending_and_register() {
        unsafe {
            let interp = crate::Tcl_CreateInterp();
            let ch = Tcl_OpenFileChannel(
                interp,
                b"/tmp/rtcl_capi_chan_extra.txt\0".as_ptr() as *const c_char,
                b"w+\0".as_ptr() as *const c_char,
                0o644,
            );
            assert!(!ch.is_null());
            Tcl_SetChannelBufferSize(ch, 4096);
            assert_eq!(Tcl_GetChannelBufferSize(ch), 4096);
            assert_eq!(Tcl_InputBuffered(ch), 0);
            assert_eq!(Tcl_InputBlocked(ch), 0);
            Tcl_RegisterChannel(interp, ch);
            let mut mode = 0;
            let got = Tcl_GetChannel(
                interp,
                Tcl_GetChannelName(ch) as *const c_char,
                &mut mode,
            );
            assert_eq!(got, ch, "register must preserve handle identity");
            assert_eq!(Tcl_UnregisterChannel(interp, ch), TCL_OK);
            let _ = std::fs::remove_file("/tmp/rtcl_capi_chan_extra.txt");
            crate::Tcl_DeleteInterp(interp);
        }
    }
}
