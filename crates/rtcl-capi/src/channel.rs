//! `Tcl_Channel` 核心子集：把 rtcl 的通道命令（`open`/`read`/`puts`/
//! `flush`/`eof`/`gets`/`seek`/`tell`/`fconfigure`/`close`）映射为 C API。
//!
//! `Tcl_Channel` 是本层稳定句柄（按 (interp, 通道名) 去重）；真正的通道
//! 状态仍归解释器的通道表。自定义 `Tcl_ChannelType` 实装（CreateChannel /
//! GetChannelType）不在本子集内，对应槽保持 null（不伪造）。

use crate::{inner_key, tcl_interp_from_ptr, TclDString, TclInterp, TclObj, TCL_ERROR, TCL_OK};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};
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
    type_ptr: *const TclChannelType,
    instance: *mut c_void,
    close_handlers: Vec<(TclCloseProc, *mut c_void)>,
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
    crate::INTERP_BY_INNER.with(|m| m.try_borrow().ok().and_then(|m| m.get(&key).copied()))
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
    let rc = crate::Tcl_EvalObjv(interp, objs.len() as crate::TclSize, objs.as_mut_ptr(), 0);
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
    let existing = CH_CACHE.with(|m| {
        m.try_borrow()
            .ok()
            .and_then(|m| m.get(&(key, name.to_string())).copied())
    });
    if let Some(p) = existing {
        if mode != 0 {
            unsafe { (*p).mode = mode };
        }
        return p;
    }
    let p = Box::into_raw(Box::new(TclChannel {
        interp_key: key,
        name: CString::new(name).unwrap_or_default(),
        mode,
        type_ptr: ptr::null(),
        instance: ptr::null_mut(),
        close_handlers: Vec::new(),
    }));
    CH_CACHE.with(|m| {
        if let Ok(mut m) = m.try_borrow_mut() {
            m.insert((key, name.to_string()), p);
        }
    });
    p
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
        m.try_borrow()
            .ok()
            .and_then(|m| m.get(&(key, n)).map(|p| (**p).mode))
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
    let mode = if mode != 0 {
        mode
    } else {
        cached_mode(interp, raw)
    };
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
    run_close_handlers(chan);
    let key = inner_key(interp);
    let ns = String::from_utf8_lossy(name).into_owned();
    let removed = CH_CACHE.with(|m| {
        m.try_borrow_mut()
            .ok()
            .and_then(|mut m| m.remove(&(key, ns)))
    });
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
    crate::Tcl_DStringAppend(
        ds,
        line.as_ptr() as *const c_char,
        line.len() as crate::TclSize,
    );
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
        &[
            b"chan".as_ref(),
            b"pending".as_ref(),
            b"input".as_ref(),
            name,
        ],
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
    if v.trim() == "1" {
        1
    } else {
        0
    }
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
    let removed = CH_CACHE.with(|m| {
        m.try_borrow_mut()
            .ok()
            .and_then(|mut m| m.remove(&(key, ns)))
    });
    match removed {
        Some(p) if p == chan => {
            let rc = eval_words_rc(interp, &[b"close".as_ref(), name]);
            run_close_handlers(chan);
            drop(Box::from_raw(chan));
            rc
        }
        Some(p) => {
            // 属于其它解释器的句柄：仅撤销本解释器映射。
            CH_CACHE.with(|m| {
                if let Ok(mut m) = m.try_borrow_mut() {
                    m.insert((key, String::from_utf8_lossy(name).into_owned()), p);
                }
            });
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
            run_close_handlers(p);
            drop(Box::from_raw(p));
        }
    }
}

/// 填充通道相关 TclStubs 槽位。
pub(crate) fn fill_channel(s: &mut crate::stubs_generated::TclStubs) {
    use std::os::raw::c_void;
    s.slots[88] = Tcl_CreateChannel as *const () as *const c_void;
    s.slots[90] = Tcl_CreateCloseHandler as *const () as *const c_void;
    s.slots[102] = Tcl_DeleteCloseHandler as *const () as *const c_void;
    s.slots[126] = Tcl_Eof as *const () as *const c_void;
    s.slots[146] = Tcl_Flush as *const () as *const c_void;
    s.slots[151] = Tcl_GetChannel as *const () as *const c_void;
    s.slots[153] = Tcl_GetChannelHandle as *const () as *const c_void;
    s.slots[154] = Tcl_GetChannelInstanceData as *const () as *const c_void;
    s.slots[155] = Tcl_GetChannelMode as *const () as *const c_void;
    s.slots[156] = Tcl_GetChannelName as *const () as *const c_void;
    s.slots[157] = Tcl_GetChannelOption as *const () as *const c_void;
    s.slots[158] = Tcl_GetChannelType as *const () as *const c_void;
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
    s.slots[398] = Tcl_ChannelName as *const () as *const c_void;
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
            assert_eq!(
                Tcl_Write(ch, b"hello\nworld".as_ptr() as *const c_char, 11),
                11
            );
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
            let got = Tcl_GetChannel(interp, Tcl_GetChannelName(ch) as *const c_char, &mut mode);
            assert_eq!(got, ch, "register must preserve handle identity");
            assert_eq!(Tcl_UnregisterChannel(interp, ch), TCL_OK);
            let _ = std::fs::remove_file("/tmp/rtcl_capi_chan_extra.txt");
            crate::Tcl_DeleteInterp(interp);
        }
    }
}

// ── 自定义通道（Tcl_ChannelType 驱动桥） ──────────────────────────────

pub type TclCloseProc = Option<unsafe extern "C" fn(*mut c_void)>;

pub type DriverBlockMode = Option<unsafe extern "C" fn(*mut c_void, c_int) -> c_int>;
pub type DriverClose2 = Option<unsafe extern "C" fn(*mut c_void, *mut TclInterp, c_int) -> c_int>;
pub type DriverInput =
    Option<unsafe extern "C" fn(*mut c_void, *mut c_char, c_int, *mut c_int) -> c_int>;
pub type DriverOutput =
    Option<unsafe extern "C" fn(*mut c_void, *const c_char, c_int, *mut c_int) -> c_int>;
pub type DriverSetOption = Option<
    unsafe extern "C" fn(*mut c_void, *mut TclInterp, *const c_char, *const c_char) -> c_int,
>;
pub type DriverGetOption = Option<
    unsafe extern "C" fn(*mut c_void, *mut TclInterp, *const c_char, *mut TclDString) -> c_int,
>;
pub type DriverWatch = Option<unsafe extern "C" fn(*mut c_void, c_int)>;
pub type DriverGetHandle =
    Option<unsafe extern "C" fn(*mut c_void, c_int, *mut *mut c_void) -> c_int>;
pub type DriverFlush = Option<unsafe extern "C" fn(*mut c_void) -> c_int>;
pub type DriverHandler = Option<unsafe extern "C" fn(*mut c_void, c_int) -> c_int>;
pub type DriverWideSeek = Option<unsafe extern "C" fn(*mut c_void, i64, c_int, *mut c_int) -> i64>;
pub type DriverThreadAction = Option<unsafe extern "C" fn(*mut c_void, c_int)>;
pub type DriverTruncate = Option<unsafe extern "C" fn(*mut c_void, i64) -> c_int>;

#[repr(C)]
pub struct TclChannelType {
    pub type_name: *const c_char,
    pub version: *mut c_void,
    pub close_proc: *mut c_void,
    pub input_proc: DriverInput,
    pub output_proc: DriverOutput,
    pub seek_proc: *mut c_void,
    pub set_option_proc: DriverSetOption,
    pub get_option_proc: DriverGetOption,
    pub watch_proc: DriverWatch,
    pub get_handle_proc: DriverGetHandle,
    pub close2_proc: DriverClose2,
    pub block_mode_proc: DriverBlockMode,
    pub flush_proc: DriverFlush,
    pub handler_proc: DriverHandler,
    pub wide_seek_proc: DriverWideSeek,
    pub thread_action_proc: DriverThreadAction,
    pub truncate_proc: DriverTruncate,
}

struct CChannel {
    ty: *const TclChannelType,
    instance: *mut c_void,
    mask: c_int,
    eof: bool,
    pending: Vec<u8>,
}

// C 驱动按 Tcl 约定只在所属解释器线程内使用。
unsafe impl Send for CChannel {}

impl CChannel {
    fn err(code: c_int) -> std::io::Error {
        if code == 0 {
            std::io::Error::new(std::io::ErrorKind::Other, "channel error")
        } else {
            std::io::Error::from_raw_os_error(code)
        }
    }

    unsafe fn input(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let Some(f) = (*self.ty).input_proc else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "no input",
            ));
        };
        let mut ec: c_int = 0;
        let n = f(
            self.instance,
            buf.as_mut_ptr() as *mut c_char,
            buf.len() as c_int,
            &mut ec,
        );
        if n < 0 {
            return Err(Self::err(ec));
        }
        if n == 0 {
            self.eof = true;
        }
        Ok(n as usize)
    }
}

impl rtcl_core::rtcl_vm::channel::Channel for CChannel {
    fn read_bytes(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if !self.pending.is_empty() {
            let n = self.pending.len().min(buf.len());
            buf[..n].copy_from_slice(&self.pending[..n]);
            self.pending.drain(..n);
            return Ok(n);
        }
        if self.eof {
            return Ok(0);
        }
        unsafe { self.input(buf) }
    }

    fn read_line(&mut self) -> std::io::Result<Option<String>> {
        loop {
            if let Some(pos) = self.pending.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.pending.drain(..=pos).collect();
                let mut s = String::from_utf8_lossy(&line[..line.len() - 1]).into_owned();
                return Ok(Some(std::mem::take(&mut s)));
            }
            if self.eof {
                if self.pending.is_empty() {
                    return Ok(None);
                }
                let line = std::mem::take(&mut self.pending);
                return Ok(Some(String::from_utf8_lossy(&line).into_owned()));
            }
            let mut tmp = [0u8; 1024];
            let n = unsafe { self.input(&mut tmp) }?;
            if n == 0 {
                if self.pending.is_empty() {
                    return Ok(None);
                }
                let line = std::mem::take(&mut self.pending);
                return Ok(Some(String::from_utf8_lossy(&line).into_owned()));
            }
            self.pending.extend_from_slice(&tmp[..n]);
        }
    }

    fn read_all(&mut self) -> std::io::Result<String> {
        let mut out = std::mem::take(&mut self.pending);
        loop {
            let mut tmp = [0u8; 4096];
            match unsafe { self.input(&mut tmp) } {
                Ok(0) => break,
                Ok(n) => out.extend_from_slice(&tmp[..n]),
                Err(e) => {
                    if !out.is_empty() {
                        break;
                    }
                    return Err(e);
                }
            }
        }
        Ok(String::from_utf8_lossy(&out).into_owned())
    }

    fn write_bytes(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let Some(f) = (unsafe { (*self.ty).output_proc }) else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "no output",
            ));
        };
        let mut written = 0;
        while written < data.len() {
            let mut ec: c_int = 0;
            let n = unsafe {
                f(
                    self.instance,
                    data[written..].as_ptr() as *const c_char,
                    (data.len() - written) as c_int,
                    &mut ec,
                )
            };
            if n < 0 {
                return Err(Self::err(ec));
            }
            if n == 0 {
                break;
            }
            written += n as usize;
        }
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match unsafe { (*self.ty).flush_proc } {
            Some(f) => {
                let rc = unsafe { f(self.instance) };
                if rc == 0 {
                    Ok(())
                } else {
                    Err(std::io::Error::new(
                        std::io::ErrorKind::Other,
                        "flush failed",
                    ))
                }
            }
            None => Ok(()),
        }
    }

    fn seek(&mut self, whence: std::io::SeekFrom) -> std::io::Result<u64> {
        let Some(f) = (unsafe { (*self.ty).wide_seek_proc }) else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "no seek",
            ));
        };
        let (offset, mode) = match whence {
            std::io::SeekFrom::Start(o) => (o as i64, 0),
            std::io::SeekFrom::Current(o) => (o, 1),
            std::io::SeekFrom::End(o) => (o, 2),
        };
        let mut ec: c_int = 0;
        let r = unsafe { f(self.instance, offset, mode, &mut ec) };
        if r < 0 {
            Err(Self::err(ec))
        } else {
            Ok(r as u64)
        }
    }

    fn tell(&mut self) -> std::io::Result<u64> {
        let Some(f) = (unsafe { (*self.ty).wide_seek_proc }) else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "no tell",
            ));
        };
        let mut ec: c_int = 0;
        let r = unsafe { f(self.instance, 0, 1, &mut ec) };
        if r < 0 {
            Err(Self::err(ec))
        } else {
            Ok(r as u64)
        }
    }

    fn eof(&self) -> bool {
        self.eof
    }

    fn close(self: Box<Self>) -> std::io::Result<()> {
        if let Some(f) = unsafe { (*self.ty).close2_proc } {
            let rc = unsafe { f(self.instance, std::ptr::null_mut(), 0) };
            if rc != 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Other,
                    "close failed",
                ));
            }
        }
        Ok(())
    }

    fn is_readable(&self) -> bool {
        self.mask & TCL_READABLE != 0
    }

    fn is_writable(&self) -> bool {
        self.mask & TCL_WRITABLE != 0
    }

    fn channel_type(&self) -> &'static str {
        "tclchannel"
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_CreateCloseHandler(
    chan: *mut TclChannel,
    proc_fn: TclCloseProc,
    client_data: *mut c_void,
) {
    if chan.is_null() {
        return;
    }
    if let Some(f) = proc_fn {
        (*chan).close_handlers.push((Some(f), client_data));
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DeleteCloseHandler(
    chan: *mut TclChannel,
    proc_fn: TclCloseProc,
    client_data: *mut c_void,
) {
    if chan.is_null() {
        return;
    }
    (*chan)
        .close_handlers
        .retain(|(p, c)| !(p == &proc_fn && *c == client_data));
}

/// 触发并清空 close handlers（Tcl 在关闭通道时调用）。
unsafe fn run_close_handlers(chan: *mut TclChannel) {
    if chan.is_null() {
        return;
    }
    let handlers = std::mem::take(&mut (*chan).close_handlers);
    for (p, c) in handlers {
        if let Some(f) = p {
            f(c);
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_CreateChannel(
    ty: *const TclChannelType,
    chan_name: *const c_char,
    instance: *mut c_void,
    mask: c_int,
) -> *mut TclChannel {
    if ty.is_null() {
        return ptr::null_mut();
    }
    let Some(interp) = current_interp() else {
        return ptr::null_mut();
    };
    let Some(t) = tcl_interp_from_ptr(interp) else {
        return ptr::null_mut();
    };
    let name = if chan_name.is_null() {
        String::new()
    } else {
        CStr::from_ptr(chan_name).to_string_lossy().into_owned()
    };
    let ch = Box::new(CChannel {
        ty,
        instance,
        mask,
        eof: false,
        pending: Vec::new(),
    });
    let id = if name.is_empty() {
        t.interp.channels.register_new(ch)
    } else {
        t.interp.channels.register(name.clone(), ch);
        name
    };
    let handle = intern(interp, &id, mask);
    if !handle.is_null() {
        (*handle).type_ptr = ty;
        (*handle).instance = instance;
    }
    handle
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetChannelType(chan: *mut TclChannel) -> *const TclChannelType {
    if chan.is_null() {
        ptr::null()
    } else {
        (*chan).type_ptr
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetChannelInstanceData(chan: *mut TclChannel) -> *mut c_void {
    if chan.is_null() {
        ptr::null_mut()
    } else {
        (*chan).instance
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_ChannelName(ty: *const TclChannelType) -> *const c_char {
    if ty.is_null() {
        ptr::null()
    } else {
        (*ty).type_name
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetChannelHandle(
    chan: *mut TclChannel,
    direction: c_int,
    handle_ptr: *mut *mut c_void,
) -> c_int {
    if chan.is_null() || handle_ptr.is_null() {
        return TCL_ERROR;
    }
    let ty = (*chan).type_ptr;
    if ty.is_null() {
        return TCL_ERROR;
    }
    match (*ty).get_handle_proc {
        Some(f) => f((*chan).instance, direction, handle_ptr),
        None => TCL_ERROR,
    }
}

#[cfg(test)]
mod tests_custom {
    use super::*;
    use std::ffi::CStr;

    struct Mem {
        buf: Vec<u8>,
        pos: usize,
        closed: bool,
    }

    unsafe extern "C" fn m_read(
        inst: *mut c_void,
        buf: *mut c_char,
        n: c_int,
        ec: *mut c_int,
    ) -> c_int {
        let m = &mut *(inst as *mut Mem);
        if m.pos >= m.buf.len() {
            *ec = 0;
            return 0;
        }
        let k = (m.buf.len() - m.pos).min(n.max(0) as usize);
        std::ptr::copy_nonoverlapping(m.buf[m.pos..].as_ptr(), buf as *mut u8, k);
        m.pos += k;
        k as c_int
    }
    unsafe extern "C" fn m_write(
        inst: *mut c_void,
        buf: *const c_char,
        n: c_int,
        _ec: *mut c_int,
    ) -> c_int {
        let m = &mut *(inst as *mut Mem);
        let s = std::slice::from_raw_parts(buf as *const u8, n.max(0) as usize);
        m.buf.extend_from_slice(s);
        n
    }
    unsafe extern "C" fn m_close(inst: *mut c_void, _i: *mut TclInterp, _f: c_int) -> c_int {
        (*(inst as *mut Mem)).closed = true;
        0
    }
    unsafe extern "C" fn m_flush(_inst: *mut c_void) -> c_int {
        0
    }
    unsafe extern "C" fn m_seek(inst: *mut c_void, off: i64, mode: c_int, ec: *mut c_int) -> i64 {
        let m = &mut *(inst as *mut Mem);
        let p = match mode {
            0 => off,
            1 => m.pos as i64 + off,
            _ => m.buf.len() as i64 + off,
        };
        if p < 0 {
            *ec = 22;
            return -1;
        }
        m.pos = p as usize;
        p
    }

    static CLOSE_HANDLER_CALLS: std::sync::atomic::AtomicUsize =
        std::sync::atomic::AtomicUsize::new(0);
    unsafe extern "C" fn on_close(_cd: *mut c_void) {
        CLOSE_HANDLER_CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    #[test]
    fn create_channel_bridges_driver() {
        CLOSE_HANDLER_CALLS.store(0, std::sync::atomic::Ordering::SeqCst);
        let mut ty = TclChannelType {
            type_name: b"memchan\0".as_ptr() as *const c_char,
            version: 5usize as *mut c_void,
            close_proc: std::ptr::null_mut(),
            input_proc: Some(m_read),
            output_proc: Some(m_write),
            seek_proc: std::ptr::null_mut(),
            set_option_proc: None,
            get_option_proc: None,
            watch_proc: None,
            get_handle_proc: None,
            close2_proc: Some(m_close),
            block_mode_proc: None,
            flush_proc: Some(m_flush),
            handler_proc: None,
            wide_seek_proc: Some(m_seek),
            thread_action_proc: None,
            truncate_proc: None,
        };
        let mut mem = Mem {
            buf: Vec::new(),
            pos: 0,
            closed: false,
        };
        unsafe {
            let interp = crate::Tcl_CreateInterp();
            let ch = Tcl_CreateChannel(
                &mut ty,
                b"mychan\0".as_ptr() as *const c_char,
                &mut mem as *mut Mem as *mut c_void,
                TCL_READABLE | TCL_WRITABLE,
            );
            assert!(!ch.is_null());
            assert!(std::ptr::eq(Tcl_GetChannelType(ch), &mut ty));
            assert!(std::ptr::eq(
                Tcl_GetChannelInstanceData(ch),
                &mut mem as *mut Mem as *mut c_void
            ));
            assert_eq!(
                CStr::from_ptr(Tcl_ChannelName(&mut ty)).to_bytes(),
                b"memchan"
            );
            assert_eq!(Tcl_Write(ch, b"abc".as_ptr() as *const c_char, 3), 3);
            assert_eq!(Tcl_Seek(ch, 0, 0), 0);
            let mut b = [0u8; 4];
            assert_eq!(Tcl_Read(ch, b.as_mut_ptr() as *mut c_char, 3), 3);
            assert_eq!(&b[..3], b"abc");
            Tcl_CreateCloseHandler(ch, Some(on_close), std::ptr::null_mut());
            assert_eq!(Tcl_CloseEx(interp, ch, 0), TCL_OK);
            assert!(mem.closed);
            assert_eq!(
                CLOSE_HANDLER_CALLS.load(std::sync::atomic::Ordering::SeqCst),
                1
            );
            crate::Tcl_DeleteInterp(interp);
        }
    }
}
