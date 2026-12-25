//! Prototype Tcl 9.1 compatible C API (Tcl_Obj compatibility layer).
//!
//! The public layouts Tcl_Obj / Tcl_ObjInternalRep / Tcl_ObjType match the
//! Tcl 9.1 generic/tcl.h ABI.  Rust internals remain rtcl Value/Interp; a
//! TclObjBox carries a C-visible Tcl_Obj header plus engine-owned metadata.

#![allow(non_camel_case_types)]
#![allow(clippy::missing_safety_doc)]

use std::alloc::{alloc as rust_alloc, dealloc as rust_dealloc, Layout};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_long, c_short, c_ulong, c_void};
use std::ptr;

use rtcl_core::interp::Interp;
use rtcl_core::{Error, Value};

pub type TclSize = isize;
pub type TclWideInt = i64;
pub type TclDict = *mut c_void;

mod channel;
mod commands;
mod dict;
mod errors;
mod events;
mod extras;
mod hash;
mod int_plat;
#[cfg(any(unix, windows))]
mod loader;
mod namespace;
mod stubs_generated;
mod substubs;
pub use commands::*;
pub use dict::*;
pub use errors::*;
pub use extras::*;
pub use hash::*;

pub type TclFreeInternalRepProc = Option<unsafe extern "C" fn(*mut TclObj)>;
pub type TclDupInternalRepProc = Option<unsafe extern "C" fn(*mut TclObj, *mut TclObj)>;
pub type TclUpdateStringProc = Option<unsafe extern "C" fn(*mut TclObj)>;
pub type TclSetFromAnyProc = Option<unsafe extern "C" fn(*mut TclInterp, *mut TclObj) -> c_int>;
pub type TclFreeProc = Option<unsafe extern "C" fn(*mut c_void)>;
pub type TclObjCmdProc =
    Option<unsafe extern "C" fn(*mut c_void, *mut TclInterp, c_int, *const *mut TclObj) -> c_int>;
pub type TclCmdDeleteProc = Option<unsafe extern "C" fn(*mut c_void)>;
pub type TclCmdProc =
    Option<unsafe extern "C" fn(*mut c_void, *mut TclInterp, c_int, *const *const c_char) -> c_int>;
pub type TclObjCmdProc2 =
    Option<unsafe extern "C" fn(*mut c_void, *mut TclInterp, TclSize, *const *mut TclObj) -> c_int>;

#[repr(C)]
pub struct TclCmdInfo {
    pub is_native_object_proc: c_int,
    pub obj_proc: TclObjCmdProc,
    pub obj_client_data: *mut c_void,
    pub proc_fn: TclCmdProc,
    pub client_data: *mut c_void,
    pub delete_proc: TclCmdDeleteProc,
    pub delete_data: *mut c_void,
    pub namespace_ptr: *mut c_void,
    pub obj_proc2: TclObjCmdProc2,
    pub obj_client_data2: *mut c_void,
}

#[repr(C)]
pub struct TclObjType {
    pub name: *const c_char,
    pub free_int_rep_proc: TclFreeInternalRepProc,
    pub dup_int_rep_proc: TclDupInternalRepProc,
    pub update_string_proc: TclUpdateStringProc,
    pub set_from_any_proc: TclSetFromAnyProc,
    pub version: usize,
    pub length_proc: Option<unsafe extern "C" fn(*mut TclObj) -> TclSize>,
    pub index_proc: Option<
        unsafe extern "C" fn(*mut TclInterp, *mut TclObj, TclSize, *mut *mut TclObj) -> c_int,
    >,
    pub slice_proc: Option<
        unsafe extern "C" fn(
            *mut TclInterp,
            *mut TclObj,
            TclSize,
            TclSize,
            *mut *mut TclObj,
        ) -> c_int,
    >,
    pub reverse_proc:
        Option<unsafe extern "C" fn(*mut TclInterp, *mut TclObj, *mut *mut TclObj) -> c_int>,
    pub get_elements_proc: Option<
        unsafe extern "C" fn(
            *mut TclInterp,
            *mut TclObj,
            *mut TclSize,
            *mut *mut *mut TclObj,
        ) -> c_int,
    >,
    pub set_element_proc: Option<
        unsafe extern "C" fn(
            *mut TclInterp,
            *mut TclObj,
            TclSize,
            *const *mut TclObj,
            *mut TclObj,
        ) -> *mut TclObj,
    >,
    pub replace_proc: Option<
        unsafe extern "C" fn(
            *mut TclInterp,
            *mut TclObj,
            TclSize,
            TclSize,
            TclSize,
            *const *mut TclObj,
        ) -> c_int,
    >,
    pub in_oper_proc:
        Option<unsafe extern "C" fn(*mut TclInterp, *mut TclObj, *mut TclObj, *mut c_int) -> c_int>,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct TclTwoPtrValue {
    pub ptr1: *mut c_void,
    pub ptr2: *mut c_void,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct TclPtrAndLongRep {
    pub ptr: *mut c_void,
    pub value: c_ulong,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct TclPtrAndSize {
    pub ptr: *mut c_void,
    pub size: TclSize,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub union TclObjInternalRep {
    pub long_value: c_long,
    pub double_value: f64,
    pub other_value_ptr: *mut c_void,
    pub wide_value: TclWideInt,
    pub two_ptr_value: TclTwoPtrValue,
    pub ptr_and_long_rep: TclPtrAndLongRep,
    pub ptr_and_size: TclPtrAndSize,
}

impl TclObjInternalRep {
    fn zero() -> Self {
        Self {
            ptr_and_size: TclPtrAndSize {
                ptr: ptr::null_mut(),
                size: 0,
            },
        }
    }
}

#[repr(C)]
pub struct TclObj {
    pub ref_count: TclSize,
    pub bytes: *mut c_char,
    pub length: TclSize,
    pub type_ptr: *const TclObjType,
    pub internal_rep: TclObjInternalRep,
}

#[derive(Clone, Copy)]
pub(crate) struct TclDictEntryCache {
    pub key: *mut TclObj,
    pub value: *mut TclObj,
}

#[repr(C)]
pub struct TclObjBox {
    pub obj: TclObj,
    owned_bytes: bool,
    pub(crate) list_elems: Option<Vec<*mut TclObj>>,
    pub(crate) list_export_array: *mut *mut TclObj,
    pub(crate) dict_entries: Option<Vec<TclDictEntryCache>>,
    pub(crate) dict_epoch: usize,
}

pub const TCL_DSTRING_STATIC_SIZE: usize = 200;

#[repr(C)]
pub struct TclDString {
    pub string: *mut c_char,
    pub length: TclSize,
    pub space_avl: TclSize,
    pub static_space: [c_char; TCL_DSTRING_STATIC_SIZE],
}

#[repr(C)]
pub(crate) struct VarBinding {
    pub(crate) obj: *mut TclObj,
    pub(crate) last_engine: String,
}

#[repr(C)]
pub struct TclInterp {
    // Tcl 9.1 `Interp` 前缀布局（tclStubLib.c 直接读 `iPtr->stubTable`）：
    // 预编译扩展静态链接自己的 tclStubLib 时按固定偏移读取，偏移不可变。
    // 64 位：legacyResult@0 / legacyFreeProc@8 / errorLine@16 / pad@20 /
    // stubTable@24。宿主只需保证 stubTable 指向 ABI v2.1 stub 表。
    legacy_result: *const c_char,
    legacy_free_proc: *mut c_void,
    legacy_error_line: c_int,
    _legacy_pad: c_int,
    pub(crate) stub_table: *const stubs_generated::TclStubs,
    interp: Interp,
    result: *mut TclObj,
    packages: HashMap<String, (CString, *mut c_void)>,
    pub(crate) var_objs: HashMap<String, VarBinding>,
    pub(crate) error_info: Option<String>,
    pub(crate) error_code: Option<String>,
    pub(crate) error_line: c_int,
    pub(crate) return_code: c_int,
    pub(crate) return_level: c_int,
    pub(crate) return_options_extra: Vec<(String, Value)>,
}

pub const TCL_OK: c_int = 0;
pub const TCL_ERROR: c_int = 1;
pub const TCL_RETURN: c_int = 2;
pub const TCL_BREAK: c_int = 3;
pub const TCL_CONTINUE: c_int = 4;
pub const TCL_GLOBAL_ONLY: c_int = 1;
pub const TCL_NAMESPACE_ONLY: c_int = 2;
pub const TCL_APPEND_VALUE: c_int = 4;
pub const TCL_LIST_ELEMENT: c_int = 8;
pub const TCL_LEAVE_ERR_MSG: c_int = 0x200;

const ALLOC_HEADER: usize = 16;
const ALLOC_ALIGN: usize = 16;

thread_local! {
    static INTERP_BY_INNER: RefCell<HashMap<usize, *mut TclInterp>> =
        RefCell::new(HashMap::new());
    static COMMANDS: RefCell<HashMap<usize, HashMap<String, CCommandEntry>>> =
        RefCell::new(HashMap::new());
    static OBJ_TYPES: RefCell<Vec<*const TclObjType>> = const { RefCell::new(Vec::new()) };
    static BUILTIN_TYPES_DONE: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn with_local_mut<T, R>(
    key: &'static std::thread::LocalKey<RefCell<T>>,
    f: impl FnOnce(&mut T) -> R,
) -> R {
    key.with(|cell| f(&mut cell.borrow_mut()))
}

pub(crate) fn with_local<T, R>(
    key: &'static std::thread::LocalKey<RefCell<T>>,
    f: impl FnOnce(&T) -> R,
) -> R {
    key.with(|cell| f(&cell.borrow()))
}

pub(crate) fn with_commands_mut<R>(
    f: impl FnOnce(&mut HashMap<usize, HashMap<String, CCommandEntry>>) -> R,
) -> R {
    with_local_mut(&COMMANDS, f)
}

pub(crate) fn with_commands<R>(
    f: impl FnOnce(&HashMap<usize, HashMap<String, CCommandEntry>>) -> R,
) -> R {
    with_local(&COMMANDS, f)
}

fn with_obj_types_mut<R>(f: impl FnOnce(&mut Vec<*const TclObjType>) -> R) -> R {
    with_local_mut(&OBJ_TYPES, f)
}

fn with_obj_types<R>(f: impl FnOnce(&[*const TclObjType]) -> R) -> R {
    with_local(&OBJ_TYPES, |types| f(types.as_slice()))
}

#[derive(Clone, Copy)]
pub(crate) struct CCommandEntry {
    proc: TclObjCmdProc,
    legacy_proc: TclCmdProc,
    proc2: TclObjCmdProc2,
    client_data: *mut c_void,
    obj_client_data: *mut c_void,
    delete_proc: TclCmdDeleteProc,
    delete_data: *mut c_void,
}

impl CCommandEntry {
    /// 当前 C 命令回调地址（loader 归属判定）。
    fn obj_proc_addr(&self) -> usize {
        if let Some(f) = self.proc {
            return f as usize;
        }
        if let Some(f) = self.proc2 {
            return f as usize;
        }
        0
    }
}

// ---------------------------------------------------------------------------
// Allocator exported as Tcl_Alloc / Tcl_Free / Tcl_Realloc
// ---------------------------------------------------------------------------

unsafe fn alloc_bytes(size: usize) -> *mut c_void {
    let total = size.saturating_add(ALLOC_HEADER);
    let Ok(layout) = Layout::from_size_align(total.max(1), ALLOC_ALIGN) else {
        return ptr::null_mut();
    };
    let base = rust_alloc(layout);
    if base.is_null() {
        return ptr::null_mut();
    }
    (base as *mut usize).write(total);
    base.add(ALLOC_HEADER) as *mut c_void
}

unsafe fn free_bytes(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    let base = (ptr as *mut u8).sub(ALLOC_HEADER);
    let total = (base as *const usize).read();
    if let Ok(layout) = Layout::from_size_align(total.max(1), ALLOC_ALIGN) {
        rust_dealloc(base, layout);
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_Alloc(size: usize) -> *mut c_void {
    alloc_bytes(size)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_Free(ptr: *mut c_void) {
    free_bytes(ptr);
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_Realloc(ptr: *mut c_void, size: usize) -> *mut c_void {
    if ptr.is_null() {
        return alloc_bytes(size);
    }
    if size == 0 {
        free_bytes(ptr);
        return ptr::null_mut();
    }
    let base = (ptr as *mut u8).sub(ALLOC_HEADER);
    let old_total = (base as *const usize).read();
    let old_size = old_total.saturating_sub(ALLOC_HEADER);
    let out = alloc_bytes(size);
    if out.is_null() {
        return ptr::null_mut();
    }
    let n = old_size.min(size);
    ptr::copy_nonoverlapping(ptr as *const u8, out as *mut u8, n);
    free_bytes(ptr);
    out
}

// ---------------------------------------------------------------------------
// Tcl_Obj allocation / refcount / string rep
// ---------------------------------------------------------------------------

unsafe fn obj_box<'a>(obj: *mut TclObj) -> &'a mut TclObjBox {
    &mut *(obj as *mut TclObjBox)
}

unsafe fn alloc_string_bytes(data: &[u8]) -> (*mut c_char, TclSize) {
    let len = data.len();
    let raw = alloc_bytes(len + 1) as *mut u8;
    if !raw.is_null() {
        if len > 0 {
            ptr::copy_nonoverlapping(data.as_ptr(), raw, len);
        }
        raw.add(len).write(0);
    }
    (raw as *mut c_char, len as TclSize)
}

unsafe fn new_obj_from_bytes(data: &[u8]) -> *mut TclObj {
    let (bytes, len) = alloc_string_bytes(data);
    let boxed = Box::new(TclObjBox {
        obj: TclObj {
            ref_count: 0,
            bytes,
            length: len,
            type_ptr: ptr::null(),
            internal_rep: TclObjInternalRep::zero(),
        },
        owned_bytes: !bytes.is_null(),
        list_elems: None,
        list_export_array: ptr::null_mut(),
        dict_entries: None,
        dict_epoch: 0,
    });
    Box::into_raw(boxed) as *mut TclObj
}

unsafe fn new_obj_from_str(s: &str) -> *mut TclObj {
    new_obj_from_bytes(s.as_bytes())
}

const BYTE_ESC_MARK: char = '\u{E000}';
const BYTE_ESC_RANGE_START: u32 = 0xE100;
const BYTE_ESC_RANGE_END: u32 = 0xE1FF;

/// Map arbitrary byte strings into valid Rust strings without loss, escaping
/// invalid UTF-8 bytes and any colliding private-use characters.
fn bytes_to_value_string(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len());
    let mut rest = data;
    while !rest.is_empty() {
        match std::str::from_utf8(rest) {
            Ok(valid) => {
                for c in valid.chars() {
                    push_escaped_char(&mut out, c);
                }
                break;
            }
            Err(e) => {
                let valid_up_to = e.valid_up_to();
                if valid_up_to > 0 {
                    let valid = unsafe { std::str::from_utf8_unchecked(&rest[..valid_up_to]) };
                    for c in valid.chars() {
                        push_escaped_char(&mut out, c);
                    }
                }
                let bad = e.error_len().unwrap_or(rest.len() - valid_up_to);
                for &b in &rest[valid_up_to..valid_up_to + bad] {
                    out.push(BYTE_ESC_MARK);
                    out.push(char::from_u32(BYTE_ESC_RANGE_START + b as u32).unwrap());
                }
                rest = &rest[valid_up_to + bad..];
            }
        }
    }
    out
}

fn push_escaped_char(out: &mut String, c: char) {
    if c == BYTE_ESC_MARK {
        out.push(BYTE_ESC_MARK);
        out.push('M');
    } else if (c as u32) >= BYTE_ESC_RANGE_START && (c as u32) <= BYTE_ESC_RANGE_END {
        out.push(BYTE_ESC_MARK);
        out.push('C');
        out.push(c);
    } else {
        out.push(c);
    }
}

fn value_string_to_bytes(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    let mut it = s.chars();
    let mut buf = [0u8; 4];
    while let Some(c) = it.next() {
        if c == BYTE_ESC_MARK {
            match it.next() {
                Some('M') => out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes()),
                Some('C') => {
                    if let Some(c2) = it.next() {
                        out.extend_from_slice(c2.encode_utf8(&mut buf).as_bytes());
                    }
                }
                Some(c2)
                    if (c2 as u32) >= BYTE_ESC_RANGE_START && (c2 as u32) <= BYTE_ESC_RANGE_END =>
                {
                    out.push((c2 as u32 - BYTE_ESC_RANGE_START) as u8);
                }
                Some(c2) => {
                    out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                    out.extend_from_slice(c2.encode_utf8(&mut buf).as_bytes());
                }
                None => out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes()),
            }
        } else {
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        }
    }
    out
}

unsafe fn new_obj_from_value_str(s: &str) -> *mut TclObj {
    new_obj_from_bytes(&value_string_to_bytes(s))
}

unsafe fn ensure_bytes(obj: *mut TclObj) {
    if obj.is_null() {
        return;
    }
    if obj_box(obj).obj.bytes.is_null() {
        let has_dict = obj_box(obj).dict_entries.is_some();
        let has_list = obj_box(obj).list_elems.is_some();
        if has_dict {
            sync_dict_string(obj);
        } else if has_list {
            sync_list_string(obj);
        }
    }
    let bx = obj_box(obj);
    if bx.obj.bytes.is_null() {
        if !bx.obj.type_ptr.is_null() {
            if let Some(update) = (*bx.obj.type_ptr).update_string_proc {
                update(obj);
            }
        }
        if bx.obj.bytes.is_null() {
            let (bytes, len) = alloc_string_bytes(b"");
            bx.obj.bytes = bytes;
            bx.obj.length = len;
            bx.owned_bytes = true;
        } else {
            bx.owned_bytes = true;
        }
    } else if !bx.owned_bytes {
        // Tcl contract: bytes on a Tcl_Obj are Tcl_Alloc storage.
        bx.owned_bytes = true;
    }
}

unsafe fn obj_bytes<'a>(obj: *mut TclObj) -> &'a [u8] {
    if obj.is_null() {
        return &[];
    }
    ensure_bytes(obj);
    let bx = obj_box(obj);
    let len = bx.obj.length.max(0) as usize;
    if bx.obj.bytes.is_null() || len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(bx.obj.bytes as *const u8, len)
    }
}

unsafe fn write_obj_bytes_only(obj: *mut TclObj, data: &[u8]) {
    if obj.is_null() {
        return;
    }
    let bx = obj_box(obj);
    if !bx.obj.bytes.is_null() {
        free_bytes(bx.obj.bytes as *mut c_void);
    }
    let (bytes, len) = alloc_string_bytes(data);
    bx.obj.bytes = bytes;
    bx.obj.length = len;
    bx.owned_bytes = !bytes.is_null();
}

unsafe fn clear_list_export(obj: *mut TclObj) {
    if obj.is_null() {
        return;
    }
    let bx = obj_box(obj);
    if !bx.list_export_array.is_null() {
        free_bytes(bx.list_export_array as *mut c_void);
        bx.list_export_array = ptr::null_mut();
    }
}

unsafe fn invalidate_container_caches(obj: *mut TclObj) {
    if obj.is_null() {
        return;
    }
    clear_list_export(obj);
    let bx = obj_box(obj);
    if let Some(elems) = bx.list_elems.take() {
        for e in elems {
            if !e.is_null() {
                Tcl_DecrRefCount(e);
            }
        }
    }
    if let Some(entries) = bx.dict_entries.take() {
        bx.dict_epoch = bx.dict_epoch.wrapping_add(1);
        for entry in entries {
            if !entry.value.is_null() {
                Tcl_DecrRefCount(entry.value);
            }
            if !entry.key.is_null() {
                Tcl_DecrRefCount(entry.key);
            }
        }
    }
}

unsafe fn set_obj_bytes(obj: *mut TclObj, data: &[u8]) {
    if obj.is_null() {
        return;
    }
    invalidate_container_caches(obj);
    write_obj_bytes_only(obj, data);
    let bx = obj_box(obj);
    bx.obj.type_ptr = ptr::null();
    bx.obj.internal_rep = TclObjInternalRep::zero();
}

unsafe fn obj_string(obj: *mut TclObj) -> String {
    if obj.is_null() {
        return String::new();
    }
    ensure_bytes(obj);
    let bx = obj_box(obj);
    let len = bx.obj.length.max(0) as usize;
    if bx.obj.bytes.is_null() || len == 0 {
        return String::new();
    }
    let slice = std::slice::from_raw_parts(bx.obj.bytes as *const u8, len);
    String::from_utf8_lossy(slice).into_owned()
}

unsafe fn set_obj_string(obj: *mut TclObj, s: &str) {
    set_obj_bytes(obj, s.as_bytes());
}

unsafe fn obj_to_value(obj: *mut TclObj) -> Value {
    Value::from_str(&bytes_to_value_string(obj_bytes(obj)))
}

unsafe fn value_to_new_obj(v: &Value) -> *mut TclObj {
    new_obj_from_value_str(v.as_str())
}

#[no_mangle]
pub unsafe extern "C" fn TclFreeObj(obj: *mut TclObj) {
    if obj.is_null() {
        return;
    }
    let bx_ptr = obj as *mut TclObjBox;
    let bx = &mut *bx_ptr;
    if !bx.obj.type_ptr.is_null() {
        if let Some(free_ir) = (*bx.obj.type_ptr).free_int_rep_proc {
            free_ir(obj);
        }
    }
    invalidate_container_caches(obj);
    let bx = &mut *bx_ptr;
    if !bx.obj.bytes.is_null() {
        free_bytes(bx.obj.bytes as *mut c_void);
        bx.obj.bytes = ptr::null_mut();
        bx.owned_bytes = false;
    }
    drop(Box::from_raw(bx_ptr));
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_IncrRefCount(obj: *mut TclObj) {
    if !obj.is_null() {
        (*obj).ref_count += 1;
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DecrRefCount(obj: *mut TclObj) {
    if obj.is_null() {
        return;
    }
    let rc = (*obj).ref_count;
    if rc <= 1 {
        (*obj).ref_count = rc - 1;
        TclFreeObj(obj);
    } else {
        (*obj).ref_count = rc - 1;
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_IsShared(obj: *mut TclObj) -> c_int {
    if obj.is_null() {
        0
    } else if (*obj).ref_count > 1 {
        1
    } else {
        0
    }
}

unsafe fn new_empty_obj() -> *mut TclObj {
    let boxed = Box::new(TclObjBox {
        obj: TclObj {
            ref_count: 0,
            bytes: ptr::null_mut(),
            length: 0,
            type_ptr: ptr::null(),
            internal_rep: TclObjInternalRep::zero(),
        },
        owned_bytes: false,
        list_elems: None,
        list_export_array: ptr::null_mut(),
        dict_entries: None,
        dict_epoch: 0,
    });
    Box::into_raw(boxed) as *mut TclObj
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_NewObj() -> *mut TclObj {
    new_empty_obj()
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_NewStringObj(bytes: *const c_char, length: TclSize) -> *mut TclObj {
    if bytes.is_null() {
        return new_obj_from_bytes(b"");
    }
    let slice = if length < 0 {
        CStr::from_ptr(bytes).to_bytes()
    } else {
        std::slice::from_raw_parts(bytes as *const u8, length as usize)
    };
    new_obj_from_bytes(slice)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_NewWideIntObj(value: TclWideInt) -> *mut TclObj {
    new_obj_from_str(&value.to_string())
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_NewDoubleObj(value: f64) -> *mut TclObj {
    new_obj_from_str(&Value::from_float(value).as_str().to_string())
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DuplicateObj(src: *mut TclObj) -> *mut TclObj {
    if src.is_null() {
        return ptr::null_mut();
    }
    let bx = obj_box(src);
    let dup = if bx.obj.bytes.is_null() {
        new_empty_obj()
    } else {
        new_obj_from_bytes(std::slice::from_raw_parts(
            bx.obj.bytes as *const u8,
            bx.obj.length.max(0) as usize,
        ))
    };
    let dbx = obj_box(dup);
    dbx.obj.type_ptr = bx.obj.type_ptr;
    dbx.obj.internal_rep = bx.obj.internal_rep;
    dbx.dict_epoch = bx.dict_epoch;
    dbx.list_export_array = ptr::null_mut();
    if let Some(elems) = &bx.list_elems {
        let mut copy = Vec::with_capacity(elems.len());
        for &e in elems {
            if !e.is_null() {
                Tcl_IncrRefCount(e);
            }
            copy.push(e);
        }
        dbx.list_elems = Some(copy);
    }
    if let Some(entries) = &bx.dict_entries {
        let mut copy = Vec::with_capacity(entries.len());
        for e in entries {
            if !e.key.is_null() {
                Tcl_IncrRefCount(e.key);
            }
            if !e.value.is_null() {
                Tcl_IncrRefCount(e.value);
            }
            copy.push(*e);
        }
        dbx.dict_entries = Some(copy);
    }
    if !bx.obj.type_ptr.is_null() {
        if let Some(dup_ir) = (*bx.obj.type_ptr).dup_int_rep_proc {
            dup_ir(src, dup);
        }
    }
    dup
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetStringFromObj(
    obj: *mut TclObj,
    length_ptr: *mut TclSize,
) -> *mut c_char {
    if obj.is_null() {
        if !length_ptr.is_null() {
            *length_ptr = 0;
        }
        return ptr::null_mut();
    }
    ensure_bytes(obj);
    let bx = obj_box(obj);
    if !length_ptr.is_null() {
        *length_ptr = bx.obj.length;
    }
    bx.obj.bytes
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_InvalidateStringRep(obj: *mut TclObj) {
    if obj.is_null() {
        return;
    }
    let bx = obj_box(obj);
    if !bx.obj.bytes.is_null() {
        free_bytes(bx.obj.bytes as *mut c_void);
    }
    bx.obj.bytes = ptr::null_mut();
    bx.obj.length = 0;
    bx.owned_bytes = false;
}

// ---------------------------------------------------------------------------
// Interp / result / eval
// ---------------------------------------------------------------------------

impl TclInterp {
    fn set_result_obj(&mut self, obj: *mut TclObj) {
        if self.result == obj {
            return;
        }
        unsafe {
            if !obj.is_null() {
                Tcl_IncrRefCount(obj);
            }
            let old = self.result;
            self.result = obj;
            if !old.is_null() {
                Tcl_DecrRefCount(old);
            }
        }
    }

    fn set_result_str(&mut self, s: &str) {
        self.set_result_bytes(s.as_bytes());
    }

    fn set_result_bytes(&mut self, data: &[u8]) {
        unsafe {
            let obj = new_obj_from_bytes(data);
            self.set_result_obj(obj);
        }
    }
}

unsafe fn tcl_interp_from_ptr(interp: *mut TclInterp) -> Option<&'static mut TclInterp> {
    if interp.is_null() {
        None
    } else {
        Some(&mut *interp)
    }
}

unsafe fn inner_key(interp: *mut TclInterp) -> usize {
    (&mut (*interp).interp) as *mut Interp as usize
}

unsafe fn set_error(interp: *mut TclInterp, msg: &str) -> c_int {
    if let Some(t) = tcl_interp_from_ptr(interp) {
        t.set_result_str(msg);
    }
    TCL_ERROR
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_CreateInterp() -> *mut TclInterp {
    #[cfg(any(unix, windows))]
    loader::install();
    let stub_table = stubs_impl::table() as *const stubs_generated::TclStubs;
    let boxed = Box::new(TclInterp {
        legacy_result: ptr::null(),
        legacy_free_proc: ptr::null_mut(),
        legacy_error_line: 0,
        _legacy_pad: 0,
        stub_table,
        interp: Interp::new(),
        result: ptr::null_mut(),
        packages: HashMap::new(),
        var_objs: HashMap::new(),
        error_info: None,
        error_code: None,
        error_line: 0,
        return_code: 0,
        return_level: 0,
        return_options_extra: Vec::new(),
    });
    let inner_ptr = (&boxed.interp) as *const Interp as usize;
    let ptr = Box::into_raw(boxed);
    channel::note_interp(inner_ptr);
    let key = inner_key(ptr);
    INTERP_BY_INNER.with(|m| {
        if let Ok(mut m) = m.try_borrow_mut() {
            m.insert(key, ptr);
        }
    });
    (*ptr).set_result_str("");
    ptr
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DeleteInterp(interp: *mut TclInterp) {
    if interp.is_null() {
        return;
    }
    #[cfg(any(unix, windows))]
    loader::teardown(interp);
    namespace::teardown(interp);
    channel::teardown(interp);
    let key = inner_key(interp);
    INTERP_BY_INNER.with(|m| {
        if let Ok(mut m) = m.try_borrow_mut() {
            m.remove(&key);
        }
    });
    crate::commands::clear_interp_tokens(key);
    let cmds = COMMANDS.with(|m| {
        m.try_borrow_mut()
            .ok()
            .and_then(|mut m| m.remove(&key))
            .unwrap_or_default()
    });
    for (_, entry) in cmds {
        if let Some(del) = entry.delete_proc {
            del(entry.client_data);
        }
    }
    let mut bx = Box::from_raw(interp);
    for (_, binding) in bx.var_objs.drain() {
        if !binding.obj.is_null() {
            Tcl_DecrRefCount(binding.obj);
        }
    }
    if !bx.result.is_null() {
        Tcl_DecrRefCount(bx.result);
        bx.result = ptr::null_mut();
    }
    drop(bx);
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_EvalEx(
    interp: *mut TclInterp,
    script: *const c_char,
    num_bytes: TclSize,
    _flags: c_int,
) -> c_int {
    if interp.is_null() || script.is_null() {
        return TCL_ERROR;
    }
    let bytes = if num_bytes < 0 {
        CStr::from_ptr(script).to_bytes()
    } else {
        std::slice::from_raw_parts(script as *const u8, num_bytes as usize)
    };
    let text = bytes_to_value_string(bytes);
    let raw = interp as *mut TclInterp;
    let result = {
        let t = &mut *raw;
        t.set_result_str("");
        t.reset_error_state();
        t.sync_var_bindings_to_engine();
        t.interp.eval(&text)
    };
    match result {
        Ok(v) => {
            let t = &mut *raw;
            let want = v.as_str();
            if t.result.is_null() || bytes_to_value_string(obj_bytes(t.result)) != want {
                let obj = value_to_new_obj(&v);
                t.set_result_obj(obj);
            }
            TCL_OK
        }
        Err(e) => {
            let rc = e.return_code();
            let msg = e.message_text();
            let t = &mut *raw;
            if t.result.is_null() || bytes_to_value_string(obj_bytes(t.result)) != msg {
                t.set_result_bytes(&value_string_to_bytes(&msg));
            }
            if rc == TCL_ERROR {
                t.record_error_state(&e);
                TCL_ERROR
            } else {
                t.record_control_state(&e);
                rc
            }
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_EvalObjEx(
    interp: *mut TclInterp,
    obj: *mut TclObj,
    flags: c_int,
) -> c_int {
    if interp.is_null() || obj.is_null() {
        return TCL_ERROR;
    }
    let raw = obj_bytes(obj).to_vec();
    Tcl_EvalEx(
        interp,
        raw.as_ptr() as *const c_char,
        raw.len() as TclSize,
        flags,
    )
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_SetObjResult(interp: *mut TclInterp, obj: *mut TclObj) {
    if let Some(t) = tcl_interp_from_ptr(interp) {
        if obj.is_null() {
            t.set_result_str("");
        } else {
            t.set_result_obj(obj);
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetObjResult(interp: *mut TclInterp) -> *mut TclObj {
    if interp.is_null() {
        return ptr::null_mut();
    }
    let t = &mut *interp;
    if t.result.is_null() {
        t.set_result_str("");
    }
    t.result
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_ResetResult(interp: *mut TclInterp) {
    if let Some(t) = tcl_interp_from_ptr(interp) {
        t.set_result_str("");
        t.reset_error_state();
    }
}

// ---------------------------------------------------------------------------
// Numeric/boolean conversions
// ---------------------------------------------------------------------------

fn parse_i64(s: &str) -> Option<i64> {
    Value::from_str(s.trim()).as_int()
}

fn parse_f64(s: &str) -> Option<f64> {
    Value::from_str(s.trim()).as_float()
}

fn parse_bool(s: &str) -> Option<bool> {
    match s.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetIntFromObj(
    interp: *mut TclInterp,
    obj: *mut TclObj,
    out: *mut c_int,
) -> c_int {
    if out.is_null() {
        return set_error(interp, "Tcl_GetIntFromObj: null output pointer");
    }
    let s = obj_string(obj);
    match parse_i64(&s).and_then(|v| i32::try_from(v).ok()) {
        Some(v) => {
            *out = v;
            TCL_OK
        }
        None => set_error(interp, &format!("expected integer but got \"{s}\"")),
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetLongFromObj(
    interp: *mut TclInterp,
    obj: *mut TclObj,
    out: *mut c_long,
) -> c_int {
    if out.is_null() {
        return set_error(interp, "Tcl_GetLongFromObj: null output pointer");
    }
    let s = obj_string(obj);
    match parse_i64(&s).and_then(|v| c_long::try_from(v).ok()) {
        Some(v) => {
            *out = v;
            TCL_OK
        }
        None => set_error(interp, &format!("expected integer but got \"{s}\"")),
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetWideIntFromObj(
    interp: *mut TclInterp,
    obj: *mut TclObj,
    out: *mut TclWideInt,
) -> c_int {
    if out.is_null() {
        return set_error(interp, "Tcl_GetWideIntFromObj: null output pointer");
    }
    let s = obj_string(obj);
    match parse_i64(&s) {
        Some(v) => {
            *out = v;
            TCL_OK
        }
        None => set_error(interp, &format!("expected integer but got \"{s}\"")),
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetDoubleFromObj(
    interp: *mut TclInterp,
    obj: *mut TclObj,
    out: *mut f64,
) -> c_int {
    if out.is_null() {
        return set_error(interp, "Tcl_GetDoubleFromObj: null output pointer");
    }
    let s = obj_string(obj);
    match parse_f64(&s) {
        Some(v) => {
            *out = v;
            TCL_OK
        }
        None => set_error(
            interp,
            &format!("expected floating-point number but got \"{s}\""),
        ),
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetInt(
    interp: *mut TclInterp,
    src: *const c_char,
    out: *mut c_int,
) -> c_int {
    if src.is_null() {
        return set_error(interp, "Tcl_GetInt: null string");
    }
    let obj = new_obj_from_bytes(CStr::from_ptr(src).to_bytes());
    Tcl_IncrRefCount(obj);
    let ret = Tcl_GetIntFromObj(interp, obj, out);
    Tcl_DecrRefCount(obj);
    ret
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetDouble(
    interp: *mut TclInterp,
    src: *const c_char,
    out: *mut f64,
) -> c_int {
    if src.is_null() {
        return set_error(interp, "Tcl_GetDouble: null string");
    }
    let obj = new_obj_from_bytes(CStr::from_ptr(src).to_bytes());
    Tcl_IncrRefCount(obj);
    let ret = Tcl_GetDoubleFromObj(interp, obj, out);
    Tcl_DecrRefCount(obj);
    ret
}

// ---------------------------------------------------------------------------
// List object helpers
// ---------------------------------------------------------------------------

unsafe fn list_values(obj: *mut TclObj) -> Option<Vec<Value>> {
    Value::from_str(&bytes_to_value_string(obj_bytes(obj))).as_list()
}

unsafe fn list_cache_ensure(obj: *mut TclObj) -> bool {
    if obj.is_null() {
        return false;
    }
    if obj_box(obj).list_elems.is_some() {
        return true;
    }
    let Some(vals) = list_values(obj) else {
        return false;
    };
    let mut elems = Vec::with_capacity(vals.len());
    for v in &vals {
        let o = value_to_new_obj(v);
        if !o.is_null() {
            Tcl_IncrRefCount(o);
        }
        elems.push(o);
    }
    obj_box(obj).list_elems = Some(elems);
    true
}

unsafe fn list_cache_snapshot(obj: *mut TclObj) -> Option<Vec<*mut TclObj>> {
    if !list_cache_ensure(obj) {
        return None;
    }
    obj_box(obj).list_elems.clone()
}

unsafe fn sync_list_string(obj: *mut TclObj) {
    let Some(elems) = obj_box(obj).list_elems.clone() else {
        return;
    };
    let mut vals = Vec::with_capacity(elems.len());
    for e in elems {
        vals.push(if e.is_null() {
            Value::empty()
        } else {
            obj_to_value(e)
        });
    }
    let list = Value::from_list(&vals);
    write_obj_bytes_only(obj, &value_string_to_bytes(list.as_str()));
    let bx = obj_box(obj);
    bx.obj.type_ptr = ptr::null();
    bx.obj.internal_rep = TclObjInternalRep::zero();
}

/// Tcl dictionary semantics for an alternating key/value list: unique keys
/// keep their first occurrence position while the last value wins.
fn canonical_dict_pairs(vals: Vec<Value>) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::with_capacity(vals.len());
    for pair in vals.chunks_exact(2) {
        let key = pair[0].as_str();
        let mut found = None;
        for (i, existing) in out.chunks_exact(2).enumerate() {
            if existing[0].as_str() == key {
                found = Some(i);
                break;
            }
        }
        if let Some(i) = found {
            out[i * 2 + 1] = pair[1].clone();
        } else {
            out.push(pair[0].clone());
            out.push(pair[1].clone());
        }
    }
    out
}

unsafe fn dict_cache_ensure(obj: *mut TclObj) -> Result<(), &'static str> {
    if obj.is_null() {
        return Err("expected dictionary");
    }
    if obj_box(obj).dict_entries.is_some() {
        return Ok(());
    }
    let Some(vals) = list_values(obj) else {
        return Err("expected dictionary");
    };
    if vals.len() % 2 != 0 {
        return Err("missing value to go with key");
    }
    let pairs = canonical_dict_pairs(vals);
    let mut entries = Vec::with_capacity(pairs.len() / 2);
    for pair in pairs.chunks_exact(2) {
        let k = value_to_new_obj(&pair[0]);
        let v = value_to_new_obj(&pair[1]);
        if k.is_null() || v.is_null() {
            if !k.is_null() {
                Tcl_DecrRefCount(k);
            }
            if !v.is_null() {
                Tcl_DecrRefCount(v);
            }
            return Err("expected dictionary");
        }
        Tcl_IncrRefCount(k);
        Tcl_IncrRefCount(v);
        entries.push(TclDictEntryCache { key: k, value: v });
    }
    obj_box(obj).dict_entries = Some(entries);
    Ok(())
}

unsafe fn dict_cache_snapshot(obj: *mut TclObj) -> Option<Vec<TclDictEntryCache>> {
    dict_cache_ensure(obj).ok()?;
    obj_box(obj).dict_entries.clone()
}

unsafe fn sync_dict_string(obj: *mut TclObj) {
    let Some(entries) = obj_box(obj).dict_entries.clone() else {
        return;
    };
    let mut vals = Vec::with_capacity(entries.len() * 2);
    for e in entries {
        vals.push(if e.key.is_null() {
            Value::empty()
        } else {
            obj_to_value(e.key)
        });
        vals.push(if e.value.is_null() {
            Value::empty()
        } else {
            obj_to_value(e.value)
        });
    }
    let list = Value::from_list(&vals);
    write_obj_bytes_only(obj, &value_string_to_bytes(list.as_str()));
    let bx = obj_box(obj);
    bx.obj.type_ptr = ptr::null();
    bx.obj.internal_rep = TclObjInternalRep::zero();
    bx.dict_epoch = bx.dict_epoch.wrapping_add(1);
}

unsafe fn dict_find_index(obj: *mut TclObj, key: &[u8]) -> Option<usize> {
    let entries = obj_box(obj).dict_entries.as_ref()?;
    entries
        .iter()
        .position(|e| !e.key.is_null() && obj_bytes(e.key) == key)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_NewListObj(objc: TclSize, objv: *const *mut TclObj) -> *mut TclObj {
    let mut vals = Vec::new();
    let mut elems = Vec::new();
    if objc > 0 && !objv.is_null() {
        for i in 0..objc as usize {
            let item = *objv.add(i);
            let elem = if item.is_null() {
                let empty = new_empty_obj();
                Tcl_IncrRefCount(empty);
                empty
            } else {
                Tcl_IncrRefCount(item);
                item
            };
            vals.push(if elem.is_null() {
                Value::empty()
            } else {
                obj_to_value(elem)
            });
            elems.push(elem);
        }
    }
    let list = Value::from_list(&vals);
    let raw = value_string_to_bytes(list.as_str());
    let obj = new_obj_from_bytes(&raw);
    obj_box(obj).list_elems = Some(elems);
    obj
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_ListObjLength(
    interp: *mut TclInterp,
    list_ptr: *mut TclObj,
    length_ptr: *mut TclSize,
) -> c_int {
    if length_ptr.is_null() {
        return set_error(interp, "Tcl_ListObjLength: null output pointer");
    }
    if list_ptr.is_null() || !list_cache_ensure(list_ptr) {
        return set_error(
            interp,
            &format!("expected list but got \"{}\"", obj_string(list_ptr)),
        );
    }
    *length_ptr = obj_box(list_ptr).list_elems.as_ref().map_or(0, |v| v.len()) as TclSize;
    TCL_OK
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_ListObjGetElements(
    interp: *mut TclInterp,
    list_ptr: *mut TclObj,
    objc_ptr: *mut TclSize,
    objv_ptr: *mut *mut *mut TclObj,
) -> c_int {
    if objc_ptr.is_null() || objv_ptr.is_null() {
        return set_error(interp, "Tcl_ListObjGetElements: null output pointer");
    }
    let Some(elems) = list_cache_snapshot(list_ptr) else {
        return set_error(
            interp,
            &format!("expected list but got \"{}\"", obj_string(list_ptr)),
        );
    };
    let arr = if elems.is_empty() {
        ptr::null_mut()
    } else {
        let existing = obj_box(list_ptr).list_export_array;
        if !existing.is_null() {
            existing
        } else {
            let bytes = elems.len() * std::mem::size_of::<*mut TclObj>();
            let p = alloc_bytes(bytes) as *mut *mut TclObj;
            for (i, o) in elems.iter().enumerate() {
                p.add(i).write(*o);
            }
            obj_box(list_ptr).list_export_array = p;
            p
        }
    };
    let _ = interp;
    *objc_ptr = elems.len() as TclSize;
    *objv_ptr = arr;
    TCL_OK
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_ListObjAppendElement(
    interp: *mut TclInterp,
    list_ptr: *mut TclObj,
    elem_ptr: *mut TclObj,
) -> c_int {
    if list_ptr.is_null() {
        return set_error(interp, "Tcl_ListObjAppendElement: null list");
    }
    if !list_cache_ensure(list_ptr) {
        return set_error(
            interp,
            &format!("expected list but got \"{}\"", obj_string(list_ptr)),
        );
    }
    let elem = if elem_ptr.is_null() {
        let empty = new_empty_obj();
        Tcl_IncrRefCount(empty);
        empty
    } else {
        Tcl_IncrRefCount(elem_ptr);
        elem_ptr
    };
    clear_list_export(list_ptr);
    if let Some(elems) = obj_box(list_ptr).list_elems.as_mut() {
        elems.push(elem);
    }
    sync_list_string(list_ptr);
    TCL_OK
}

// ---------------------------------------------------------------------------
// Command registration / C callback trampoline
// ---------------------------------------------------------------------------

fn capi_command_trampoline(interp: &mut Interp, args: &[Value]) -> Result<Value, Error> {
    let key = interp as *mut Interp as usize;
    let tcl_ptr = INTERP_BY_INNER.with(|m| m.try_borrow().ok().and_then(|m| m.get(&key).copied()));
    let Some(tcl_ptr) = tcl_ptr else {
        return Err(Error::Msg(
            "C API trampoline invoked for unregistered interpreter".to_string(),
        ));
    };
    let invoked = args.first().map(|v| v.as_str()).unwrap_or("");
    let entry = COMMANDS.with(|m| {
        let map = m.try_borrow().ok()?;
        let cmds = map.get(&key)?;
        if let Some(e) = cmds.get(invoked) {
            return Some(*e);
        }
        let bare = invoked.trim_start_matches(':');
        if let Some(e) = cmds.get(bare) {
            return Some(*e);
        }
        let qualified = format!("::{bare}");
        cmds.get(&qualified).copied()
    });
    let Some(entry) = entry else {
        return Err(Error::Msg(format!("invalid command name \"{invoked}\"")));
    };
    unsafe {
        (*tcl_ptr).set_result_str("");
        (*tcl_ptr).reset_error_state();
        let ret;
        if entry.proc.is_some() || entry.proc2.is_some() {
            let mut objs: Vec<*mut TclObj> = Vec::with_capacity(args.len());
            for a in args {
                let o = new_obj_from_str(a.as_str());
                (*o).ref_count = 1;
                objs.push(o);
            }
            if let Some(proc2) = entry.proc2 {
                ret = proc2(
                    entry.obj_client_data,
                    tcl_ptr,
                    objs.len() as TclSize,
                    objs.as_ptr() as *const *mut TclObj,
                );
            } else {
                let proc_fn = entry.proc.unwrap();
                ret = proc_fn(
                    entry.obj_client_data,
                    tcl_ptr,
                    objs.len() as c_int,
                    objs.as_ptr() as *const *mut TclObj,
                );
            }
            for o in objs {
                Tcl_DecrRefCount(o);
            }
        } else if let Some(legacy) = entry.legacy_proc {
            let cstrs: Vec<CString> = args
                .iter()
                .map(|a| CString::new(a.as_str()).unwrap_or_default())
                .collect();
            let mut ptrs: Vec<*const c_char> = cstrs.iter().map(|c| c.as_ptr()).collect();
            ptrs.push(ptr::null());
            ret = legacy(
                entry.client_data,
                tcl_ptr,
                args.len() as c_int,
                ptrs.as_ptr(),
            );
        } else {
            return Err(Error::Msg(format!(
                "C command \"{invoked}\" has a null callback"
            )));
        }
        let result_obj = (*tcl_ptr).result;
        let result_value = obj_to_value(result_obj);
        match ret {
            TCL_OK => Ok(result_value),
            TCL_ERROR => {
                let msg = result_value.as_str().to_string();
                let msg = if msg.is_empty() {
                    "error".to_string()
                } else {
                    msg
                };
                let t = &*tcl_ptr;
                Err(Error::ControlFlow {
                    kind: rtcl_core::error::ControlFlow::Error,
                    value: Some(Value::from_str(&msg)),
                    level: 0,
                    ret_code: 1,
                    error_info: t.error_info.clone().map(Into::into),
                    error_code: t.error_code.clone().map(Into::into),
                })
            }
            TCL_RETURN => Err(Error::ret(Some(result_value))),
            TCL_BREAK => Err(Error::brk()),
            TCL_CONTINUE => Err(Error::cont()),
            other => {
                let t = &*tcl_ptr;
                Err(Error::return_materialized(
                    other,
                    Some(result_value),
                    t.error_info.clone(),
                    t.error_code.clone(),
                ))
            }
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_CreateObjCommand(
    interp: *mut TclInterp,
    cmd_name: *const c_char,
    proc_fn: TclObjCmdProc,
    client_data: *mut c_void,
    delete_proc: TclCmdDeleteProc,
) -> *mut c_void {
    if interp.is_null() || cmd_name.is_null() {
        return ptr::null_mut();
    }
    let name = bytes_to_value_string(CStr::from_ptr(cmd_name).to_bytes());
    let key = inner_key(interp);
    let old = with_commands_mut(|map| {
        let cmds = map.entry(key).or_default();
        cmds.insert(
            name.clone(),
            CCommandEntry {
                proc: proc_fn,
                legacy_proc: None,
                proc2: None,
                client_data,
                obj_client_data: client_data,
                delete_proc,
                delete_data: client_data,
            },
        )
    });
    if let Some(old) = old {
        if let Some(del) = old.delete_proc {
            del(old.delete_data);
        }
    }
    (*interp)
        .interp
        .register_command(&name, capi_command_trampoline);
    crate::commands::assign_command_token(interp, &name)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DeleteCommand(
    interp: *mut TclInterp,
    cmd_name: *const c_char,
) -> c_int {
    if interp.is_null() || cmd_name.is_null() {
        return -1;
    }
    let name = CStr::from_ptr(cmd_name).to_string_lossy().into_owned();
    if crate::commands::delete_named_command(interp, &name) {
        0
    } else {
        -1
    }
}

// ---------------------------------------------------------------------------
// Variables
// ---------------------------------------------------------------------------

unsafe fn cstr_opt(p: *const c_char) -> Option<String> {
    if p.is_null() {
        None
    } else {
        Some(bytes_to_value_string(CStr::from_ptr(p).to_bytes()))
    }
}

unsafe fn var_name(part1: *const c_char, part2: *const c_char) -> Option<String> {
    let p1 = cstr_opt(part1)?;
    Some(match cstr_opt(part2) {
        Some(p2) => format!("{p1}({p2})"),
        None => p1,
    })
}

impl TclInterp {
    unsafe fn var_binding_remove(&mut self, name: &str) {
        if let Some(b) = self.var_objs.remove(name) {
            if !b.obj.is_null() {
                Tcl_DecrRefCount(b.obj);
            }
        }
    }

    unsafe fn var_binding_store(&mut self, name: &str, obj: *mut TclObj) {
        if obj.is_null() {
            return;
        }
        let last_engine = bytes_to_value_string(obj_bytes(obj));
        Tcl_IncrRefCount(obj);
        self.var_binding_remove(name);
        self.var_objs
            .insert(name.to_string(), VarBinding { obj, last_engine });
    }

    unsafe fn sync_var_bindings_to_engine(&mut self) {
        let entries: Vec<(String, *mut TclObj, String)> = self
            .var_objs
            .iter()
            .filter(|(_, b)| !b.obj.is_null())
            .map(|(n, b)| (n.clone(), b.obj, b.last_engine.clone()))
            .collect();
        for (name, obj, last) in entries {
            let current = bytes_to_value_string(obj_bytes(obj));
            if current != last {
                if self
                    .interp
                    .set_var(&name, Value::from_str(&current))
                    .is_ok()
                {
                    if let Some(b) = self.var_objs.get_mut(&name) {
                        b.last_engine = current;
                    }
                }
            }
        }
    }

    unsafe fn var_get_cached(&mut self, name: &str, engine_value: &Value) -> *mut TclObj {
        let current = engine_value.as_str().to_string();
        let mut cached = ptr::null_mut();
        let mut mutated = false;
        let mut return_cached = false;
        if let Some(b) = self.var_objs.get(name) {
            if !b.obj.is_null() {
                let s = bytes_to_value_string(obj_bytes(b.obj));
                cached = b.obj;
                if s != b.last_engine && current == b.last_engine {
                    mutated = true;
                } else if s == b.last_engine && current == b.last_engine {
                    return_cached = true;
                }
            }
        }
        if return_cached {
            return cached;
        }
        if mutated {
            let s = bytes_to_value_string(obj_bytes(cached));
            let _ = self.interp.set_var(name, Value::from_str(&s));
            if let Some(b) = self.var_objs.get_mut(name) {
                b.last_engine = s;
            }
            return cached;
        }
        self.var_binding_remove(name);
        let obj = value_to_new_obj(engine_value);
        if !obj.is_null() {
            self.var_binding_store(name, obj);
        }
        obj
    }
}

unsafe fn var_error_result(t: &mut TclInterp, flags: c_int, err: &Error) {
    if flags & TCL_LEAVE_ERR_MSG != 0 {
        t.set_result_str(&err.to_string());
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetVar2Ex(
    interp: *mut TclInterp,
    part1: *const c_char,
    part2: *const c_char,
    flags: c_int,
) -> *mut TclObj {
    let Some(t) = tcl_interp_from_ptr(interp) else {
        return ptr::null_mut();
    };
    let Some(name) = var_name(part1, part2) else {
        return ptr::null_mut();
    };
    match t.interp.get_var(&name) {
        Ok(v) => {
            let current = v.clone();
            t.var_get_cached(&name, &current)
        }
        Err(e) => {
            t.var_binding_remove(&name);
            var_error_result(t, flags, &e);
            ptr::null_mut()
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_SetVar2Ex(
    interp: *mut TclInterp,
    part1: *const c_char,
    part2: *const c_char,
    new_value: *mut TclObj,
    flags: c_int,
) -> *mut TclObj {
    let Some(t) = tcl_interp_from_ptr(interp) else {
        return ptr::null_mut();
    };
    if new_value.is_null() {
        return ptr::null_mut();
    }
    let Some(name) = var_name(part1, part2) else {
        return ptr::null_mut();
    };
    let new_str = bytes_to_value_string(obj_bytes(new_value));
    let append_like = flags & (TCL_APPEND_VALUE | TCL_LIST_ELEMENT) != 0;
    let append_elem = flags & TCL_LIST_ELEMENT != 0;
    let append_str = flags & TCL_APPEND_VALUE != 0;
    let val = if append_elem {
        let current = match t.interp.get_var(&name) {
            Ok(v) => Some(v.as_str().to_string()),
            Err(_) => None,
        };
        let mut elems = match current.as_deref() {
            Some(s) => match Value::from_str(s).as_list() {
                Some(v) => v,
                None => {
                    let err = Error::Msg(format!("expected list but got \"{s}\""));
                    var_error_result(t, flags, &err);
                    return ptr::null_mut();
                }
            },
            None => Vec::new(),
        };
        elems.push(Value::from_str(&new_str));
        Value::from_list(&elems)
    } else if append_str {
        let mut combined = match t.interp.get_var(&name) {
            Ok(v) => v.as_str().to_string(),
            Err(_) => String::new(),
        };
        combined.push_str(&new_str);
        Value::from_str(&combined)
    } else {
        obj_to_value(new_value)
    };
    let result_obj = if append_like {
        let rv = val.clone();
        let obj = value_to_new_obj(&rv);
        Some(obj)
    } else {
        None
    };
    match t.interp.set_var(&name, val) {
        Ok(_) => {
            if let Some(obj) = result_obj {
                if obj.is_null() {
                    return ptr::null_mut();
                }
                t.var_binding_store(&name, obj);
                obj
            } else {
                t.var_binding_store(&name, new_value);
                new_value
            }
        }
        Err(e) => {
            if let Some(obj) = result_obj {
                if !obj.is_null() {
                    Tcl_DecrRefCount(obj);
                }
            }
            var_error_result(t, flags, &e);
            ptr::null_mut()
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetVar2(
    interp: *mut TclInterp,
    part1: *const c_char,
    part2: *const c_char,
    flags: c_int,
) -> *const c_char {
    let obj = Tcl_GetVar2Ex(interp, part1, part2, flags);
    if obj.is_null() {
        ptr::null()
    } else {
        Tcl_GetStringFromObj(obj, ptr::null_mut()) as *const c_char
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_SetVar2(
    interp: *mut TclInterp,
    part1: *const c_char,
    part2: *const c_char,
    new_value: *const c_char,
    flags: c_int,
) -> *const c_char {
    if interp.is_null() {
        return ptr::null();
    }
    let raw = if new_value.is_null() {
        Vec::new()
    } else {
        CStr::from_ptr(new_value).to_bytes().to_vec()
    };
    let obj = new_obj_from_bytes(&raw);
    (*obj).ref_count = 1;
    let ret = Tcl_SetVar2Ex(interp, part1, part2, obj, flags);
    if ret.is_null() {
        Tcl_DecrRefCount(obj);
        ptr::null()
    } else {
        Tcl_DecrRefCount(obj);
        Tcl_GetStringFromObj(ret, ptr::null_mut()) as *const c_char
    }
}

// ---------------------------------------------------------------------------
// ObjType registry and stub init
// ---------------------------------------------------------------------------

#[no_mangle]
pub unsafe extern "C" fn Tcl_RegisterObjType(type_ptr: *const TclObjType) {
    if type_ptr.is_null() {
        return;
    }
    with_obj_types_mut(|v| {
        if !v.contains(&type_ptr) {
            v.push(type_ptr);
        }
    });
}

unsafe fn ensure_builtin_obj_types() {
    let done = BUILTIN_TYPES_DONE.with(|c| c.get());
    if done {
        return;
    }
    BUILTIN_TYPES_DONE.with(|c| c.set(true));
    for name in [
        "boolean",
        "bytearray",
        "dict",
        "double",
        "int",
        "list",
        "string",
    ] {
        let cname = CString::new(name).unwrap().into_raw();
        let tp = Box::new(TclObjType {
            name: cname,
            free_int_rep_proc: None,
            dup_int_rep_proc: None,
            update_string_proc: None,
            set_from_any_proc: None,
            version: 0,
            length_proc: None,
            index_proc: None,
            slice_proc: None,
            reverse_proc: None,
            get_elements_proc: None,
            set_element_proc: None,
            replace_proc: None,
            in_oper_proc: None,
        });
        let leaked: *const TclObjType = Box::leak(tp);
        with_obj_types_mut(|v| v.push(leaked));
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetObjType(type_name: *const c_char) -> *const TclObjType {
    if type_name.is_null() {
        return ptr::null();
    }
    ensure_builtin_obj_types();
    let needle = CStr::from_ptr(type_name).to_bytes();
    with_obj_types(|v| {
        for &tp in v.iter() {
            if tp.is_null() || (*tp).name.is_null() {
                continue;
            }
            if CStr::from_ptr((*tp).name).to_bytes() == needle {
                return tp;
            }
        }
        ptr::null()
    })
}

unsafe fn eval_script_text(interp: *mut TclInterp, script: &str) -> c_int {
    let c = CString::new(script).unwrap_or_default();
    Tcl_EvalEx(interp, c.as_ptr(), script.len() as TclSize, 0)
}

unsafe fn eval_expr_text(interp: *mut TclInterp, expr: &str) -> Result<Value, Error> {
    let script = Value::from_list(&[Value::from_str("expr"), Value::from_str(expr)]);
    let raw = interp as *mut TclInterp;
    (*raw).interp.eval(script.as_str())
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_PkgProvideEx(
    interp: *mut TclInterp,
    name: *const c_char,
    version: *const c_char,
    client_data: *const c_void,
) -> c_int {
    let Some(t) = tcl_interp_from_ptr(interp) else {
        return TCL_ERROR;
    };
    let (Some(n), Some(v)) = (cstr_opt(name), cstr_opt(version)) else {
        return set_error(interp, "Tcl_PkgProvideEx: null name/version");
    };
    let Ok(vc) = CString::new(v) else {
        return set_error(interp, "Tcl_PkgProvideEx: interior NUL in version");
    };
    t.packages.insert(n, (vc, client_data as *mut c_void));
    TCL_OK
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_PkgRequireEx(
    interp: *mut TclInterp,
    name: *const c_char,
    version: *const c_char,
    exact: c_int,
    client_data_ptr: *mut c_void,
) -> *const c_char {
    let Some(t) = tcl_interp_from_ptr(interp) else {
        return ptr::null();
    };
    let Some(n) = cstr_opt(name) else {
        return ptr::null();
    };
    let req = cstr_opt(version);
    let Some((stored, cd)) = t.packages.get(&n) else {
        return ptr::null();
    };
    if exact != 0 {
        if let Some(r) = &req {
            if stored.to_str().ok() != Some(r.as_str()) {
                return ptr::null();
            }
        }
    }
    if !client_data_ptr.is_null() {
        *(client_data_ptr as *mut *mut c_void) = *cd;
    }
    stored.as_ptr()
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_PkgPresentEx(
    interp: *mut TclInterp,
    name: *const c_char,
    version: *const c_char,
    exact: c_int,
    client_data_ptr: *mut c_void,
) -> *const c_char {
    Tcl_PkgRequireEx(interp, name, version, exact, client_data_ptr)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_CommandComplete(cmd: *const c_char) -> c_int {
    if cmd.is_null() {
        return 1;
    }
    let text = bytes_to_value_string(CStr::from_ptr(cmd).to_bytes());
    c_int::from(rtcl_core::rtcl_parser::is_complete_with_options(
        &text,
        rtcl_core::rtcl_parser::ParseOptions { raw_strings: false },
    ))
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_EvalFile(interp: *mut TclInterp, file_name: *const c_char) -> c_int {
    let Some(path) = cstr_opt(file_name) else {
        return TCL_ERROR;
    };
    let script = Value::from_list(&[Value::from_str("source"), Value::from_str(&path)]);
    eval_script_text(interp, script.as_str())
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_FSEvalFile(interp: *mut TclInterp, path_obj: *mut TclObj) -> c_int {
    if path_obj.is_null() {
        return TCL_ERROR;
    }
    let path = obj_string(path_obj);
    let c = CString::new(path).unwrap_or_default();
    Tcl_EvalFile(interp, c.as_ptr())
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetVersion(
    major: *mut c_int,
    minor: *mut c_int,
    patch_level: *mut c_int,
    release_type: *mut c_int,
) {
    if !major.is_null() {
        *major = 9;
    }
    if !minor.is_null() {
        *minor = 1;
    }
    if !patch_level.is_null() {
        *patch_level = 0;
    }
    if !release_type.is_null() {
        *release_type = 2;
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_ExprBoolean(
    interp: *mut TclInterp,
    expr: *const c_char,
    out: *mut c_int,
) -> c_int {
    let Some(text) = cstr_opt(expr) else {
        return set_error(interp, "Tcl_ExprBoolean: null expression");
    };
    if out.is_null() {
        return set_error(interp, "Tcl_ExprBoolean: null output pointer");
    }
    match eval_expr_text(interp, &text) {
        Ok(v) => match parse_bool(v.as_str()) {
            Some(b) => {
                *out = c_int::from(b);
                TCL_OK
            }
            None => set_error(
                interp,
                &format!("expected boolean value but got \"{}\"", v.as_str()),
            ),
        },
        Err(e) => set_error(interp, &e.to_string()),
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_ExprBooleanObj(
    interp: *mut TclInterp,
    obj: *mut TclObj,
    out: *mut c_int,
) -> c_int {
    let text = obj_string(obj);
    let c = CString::new(text).unwrap_or_default();
    Tcl_ExprBoolean(interp, c.as_ptr(), out)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_ExprDouble(
    interp: *mut TclInterp,
    expr: *const c_char,
    out: *mut f64,
) -> c_int {
    let Some(text) = cstr_opt(expr) else {
        return set_error(interp, "Tcl_ExprDouble: null expression");
    };
    if out.is_null() {
        return set_error(interp, "Tcl_ExprDouble: null output pointer");
    }
    match eval_expr_text(interp, &text) {
        Ok(v) => match parse_f64(v.as_str()) {
            Some(f) => {
                *out = f;
                TCL_OK
            }
            None => set_error(
                interp,
                &format!("expected floating-point number but got \"{}\"", v.as_str()),
            ),
        },
        Err(e) => set_error(interp, &e.to_string()),
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_ExprDoubleObj(
    interp: *mut TclInterp,
    obj: *mut TclObj,
    out: *mut f64,
) -> c_int {
    let text = obj_string(obj);
    let c = CString::new(text).unwrap_or_default();
    Tcl_ExprDouble(interp, c.as_ptr(), out)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_ExprLong(
    interp: *mut TclInterp,
    expr: *const c_char,
    out: *mut c_long,
) -> c_int {
    let Some(text) = cstr_opt(expr) else {
        return set_error(interp, "Tcl_ExprLong: null expression");
    };
    if out.is_null() {
        return set_error(interp, "Tcl_ExprLong: null output pointer");
    }
    match eval_expr_text(interp, &text) {
        Ok(v) => match parse_i64(v.as_str()).and_then(|n| c_long::try_from(n).ok()) {
            Some(n) => {
                *out = n;
                TCL_OK
            }
            None => set_error(
                interp,
                &format!("expected integer but got \"{}\"", v.as_str()),
            ),
        },
        Err(e) => set_error(interp, &e.to_string()),
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_ExprLongObj(
    interp: *mut TclInterp,
    obj: *mut TclObj,
    out: *mut c_long,
) -> c_int {
    let text = obj_string(obj);
    let c = CString::new(text).unwrap_or_default();
    Tcl_ExprLong(interp, c.as_ptr(), out)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_ExprString(interp: *mut TclInterp, expr: *const c_char) -> c_int {
    let Some(text) = cstr_opt(expr) else {
        return set_error(interp, "Tcl_ExprString: null expression");
    };
    match eval_expr_text(interp, &text) {
        Ok(v) => {
            if let Some(t) = tcl_interp_from_ptr(interp) {
                t.set_result_str(v.as_str());
            }
            TCL_OK
        }
        Err(e) => set_error(interp, &e.to_string()),
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_ExprObj(
    interp: *mut TclInterp,
    obj: *mut TclObj,
    result_ptr: *mut *mut TclObj,
) -> c_int {
    if result_ptr.is_null() {
        return set_error(interp, "Tcl_ExprObj: null result pointer");
    }
    let text = obj_string(obj);
    match eval_expr_text(interp, &text) {
        Ok(v) => {
            let o = value_to_new_obj(&v);
            if !o.is_null() {
                (*o).ref_count = 1;
            }
            *result_ptr = o;
            TCL_OK
        }
        Err(e) => {
            *result_ptr = ptr::null_mut();
            set_error(interp, &e.to_string())
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetIntForIndex(
    interp: *mut TclInterp,
    obj: *mut TclObj,
    end_value: TclSize,
    out: *mut TclSize,
) -> c_int {
    if out.is_null() {
        return set_error(interp, "Tcl_GetIntForIndex: null output pointer");
    }
    let s = obj_string(obj);
    let t = s.trim();
    let low = t.to_ascii_lowercase();
    if low == "end" {
        *out = end_value;
        return TCL_OK;
    }
    if let Some(rest) = low.strip_prefix("end") {
        if let Some(num) = rest.strip_prefix('-') {
            if let Ok(v) = num.trim().parse::<i64>() {
                *out = end_value - v as TclSize;
                return TCL_OK;
            }
        } else if let Some(num) = rest.strip_prefix('+') {
            if let Ok(v) = num.trim().parse::<i64>() {
                *out = end_value + v as TclSize;
                return TCL_OK;
            }
        }
    }
    match parse_i64(t) {
        Some(v) => {
            *out = v as TclSize;
            TCL_OK
        }
        None => set_error(
            interp,
            &format!("bad index \"{s}\": must be integer?[+-]integer? or end?[+-]integer?"),
        ),
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetBoolFromObj(
    interp: *mut TclInterp,
    obj: *mut TclObj,
    flags: c_int,
    out: *mut c_char,
) -> c_int {
    if out.is_null() {
        return set_error(interp, "Tcl_GetBoolFromObj: null output pointer");
    }
    let allow_null = (flags & 32) != 0;
    let text = if obj.is_null() {
        None
    } else {
        Some(obj_string(obj))
    };
    let result: c_int = match text {
        None if allow_null => -1,
        None => {
            return set_error(interp, "expected boolean value or \"\"");
        }
        Some(t) if t.is_empty() && allow_null => -1,
        Some(t) => match parse_bool(&t) {
            Some(b) => c_int::from(b),
            None => {
                return set_error(interp, &format!("expected boolean value but got \"{t}\""));
            }
        },
    };
    let width = flags & (32 - 2);
    if width == std::mem::size_of::<c_int>() as c_int {
        *(out as *mut c_int) = result;
    } else if width == std::mem::size_of::<c_short>() as c_int {
        *(out as *mut c_short) = result as c_short;
    } else if width == 0 {
        *out = result as c_char;
    } else {
        return set_error(interp, "Tcl_GetBoolFromObj: unsupported bool width");
    }
    TCL_OK
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetBool(
    interp: *mut TclInterp,
    src: *const c_char,
    flags: c_int,
    out: *mut c_char,
) -> c_int {
    if src.is_null() {
        return Tcl_GetBoolFromObj(interp, ptr::null_mut(), flags, out);
    }
    let bytes = CStr::from_ptr(src).to_bytes();
    let obj = new_obj_from_bytes(bytes);
    Tcl_IncrRefCount(obj);
    let rc = Tcl_GetBoolFromObj(interp, obj, flags, out);
    Tcl_DecrRefCount(obj);
    rc
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_AppendResult(interp: *mut TclInterp, mut args: ...) {
    let mut add: Vec<u8> = Vec::new();
    loop {
        let p: *const c_char = args.next_arg();
        if p.is_null() {
            break;
        }
        add.extend_from_slice(CStr::from_ptr(p).to_bytes());
    }
    if let Some(t) = tcl_interp_from_ptr(interp) {
        let mut cur = if t.result.is_null() {
            Vec::new()
        } else {
            obj_bytes(t.result).to_vec()
        };
        cur.extend_from_slice(&add);
        t.set_result_bytes(&cur);
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_AppendStringsToObj(obj: *mut TclObj, mut args: ...) {
    let mut add: Vec<u8> = Vec::new();
    loop {
        let p: *const c_char = args.next_arg();
        if p.is_null() {
            break;
        }
        add.extend_from_slice(CStr::from_ptr(p).to_bytes());
    }
    if !obj.is_null() {
        let mut cur = obj_bytes(obj).to_vec();
        cur.extend_from_slice(&add);
        set_obj_bytes(obj, &cur);
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_AppendObjToObj(obj: *mut TclObj, append_obj: *mut TclObj) {
    if obj.is_null() || append_obj.is_null() {
        return;
    }
    let extra = obj_bytes(append_obj).to_vec();
    let mut cur = obj_bytes(obj).to_vec();
    cur.extend_from_slice(&extra);
    set_obj_bytes(obj, &cur);
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_SetWideIntObj(obj: *mut TclObj, value: TclWideInt) {
    if obj.is_null() {
        return;
    }
    set_obj_string(obj, &value.to_string());
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DbNewWideIntObj(
    value: TclWideInt,
    _file: *const c_char,
    _line: c_int,
) -> *mut TclObj {
    new_obj_from_str(&value.to_string())
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_ObjGetVar2(
    interp: *mut TclInterp,
    part1: *mut TclObj,
    part2: *mut TclObj,
    flags: c_int,
) -> *mut TclObj {
    if part1.is_null() {
        return ptr::null_mut();
    }
    let p1c = CString::new(obj_bytes(part1).to_vec()).unwrap_or_default();
    let part2_c = if part2.is_null() {
        None
    } else {
        Some(CString::new(obj_bytes(part2).to_vec()).unwrap_or_default())
    };
    let ptr2 = part2_c.as_ref().map_or(ptr::null(), |c| c.as_ptr());
    Tcl_GetVar2Ex(interp, p1c.as_ptr(), ptr2, flags)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_ObjSetVar2(
    interp: *mut TclInterp,
    part1: *mut TclObj,
    part2: *mut TclObj,
    new_value: *mut TclObj,
    flags: c_int,
) -> *mut TclObj {
    if part1.is_null() || new_value.is_null() {
        return ptr::null_mut();
    }
    let p1c = CString::new(obj_bytes(part1).to_vec()).unwrap_or_default();
    let part2_c = if part2.is_null() {
        None
    } else {
        Some(CString::new(obj_bytes(part2).to_vec()).unwrap_or_default())
    };
    let ptr2 = part2_c.as_ref().map_or(ptr::null(), |c| c.as_ptr());
    Tcl_SetVar2Ex(interp, p1c.as_ptr(), ptr2, new_value, flags)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UnsetVar2(
    interp: *mut TclInterp,
    part1: *const c_char,
    part2: *const c_char,
    flags: c_int,
) -> c_int {
    let Some(t) = tcl_interp_from_ptr(interp) else {
        return TCL_ERROR;
    };
    let Some(name) = var_name(part1, part2) else {
        return set_error(interp, "Tcl_UnsetVar2: null variable name");
    };
    match t.interp.unset_var(&name) {
        Ok(()) => {
            t.var_binding_remove(&name);
            TCL_OK
        }
        Err(e) => {
            t.var_binding_remove(&name);
            var_error_result(t, flags, &e);
            TCL_ERROR
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_CreateCommand(
    interp: *mut TclInterp,
    cmd_name: *const c_char,
    proc_fn: TclCmdProc,
    client_data: *mut c_void,
    delete_proc: TclCmdDeleteProc,
) -> *mut c_void {
    if interp.is_null() || cmd_name.is_null() {
        return ptr::null_mut();
    }
    let name = bytes_to_value_string(CStr::from_ptr(cmd_name).to_bytes());
    let key = inner_key(interp);
    let old = with_commands_mut(|map| {
        let cmds = map.entry(key).or_default();
        cmds.insert(
            name.clone(),
            CCommandEntry {
                proc: None,
                legacy_proc: proc_fn,
                proc2: None,
                client_data,
                obj_client_data: client_data,
                delete_proc,
                delete_data: client_data,
            },
        )
    });
    if let Some(old) = old {
        if let Some(del) = old.delete_proc {
            del(old.delete_data);
        }
    }
    (*interp)
        .interp
        .register_command(&name, capi_command_trampoline);
    crate::commands::assign_command_token(interp, &name)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DictObjGet(
    interp: *mut TclInterp,
    dict_ptr: *mut TclObj,
    key_ptr: *mut TclObj,
    value_ptr_ptr: *mut *mut TclObj,
) -> c_int {
    if value_ptr_ptr.is_null() {
        return set_error(interp, "Tcl_DictObjGet: null output pointer");
    }
    *value_ptr_ptr = ptr::null_mut();
    if dict_ptr.is_null() || key_ptr.is_null() {
        return set_error(interp, "Tcl_DictObjGet: null argument");
    }
    if let Err(msg) = dict_cache_ensure(dict_ptr) {
        return set_error(
            interp,
            if msg == "missing value to go with key" {
                msg
            } else {
                "expected dictionary for Tcl_DictObjGet"
            },
        );
    }
    let key = obj_bytes(key_ptr).to_vec();
    if let Some(idx) = dict_find_index(dict_ptr, &key) {
        let entry = obj_box(dict_ptr).dict_entries.as_ref().unwrap()[idx];
        *value_ptr_ptr = entry.value;
    }
    TCL_OK
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DictObjPut(
    interp: *mut TclInterp,
    dict_ptr: *mut TclObj,
    key_ptr: *mut TclObj,
    value_ptr: *mut TclObj,
) -> c_int {
    if dict_ptr.is_null() || key_ptr.is_null() || value_ptr.is_null() {
        return set_error(interp, "Tcl_DictObjPut: null argument");
    }
    if (*dict_ptr).ref_count > 1 {
        return set_error(interp, "Tcl_DictObjPut called with shared object");
    }
    if let Err(msg) = dict_cache_ensure(dict_ptr) {
        return set_error(
            interp,
            if msg == "missing value to go with key" {
                msg
            } else {
                "expected dictionary for Tcl_DictObjPut"
            },
        );
    }
    let key = obj_bytes(key_ptr).to_vec();
    if let Some(idx) = dict_find_index(dict_ptr, &key) {
        Tcl_IncrRefCount(value_ptr);
        let old = {
            let entries = obj_box(dict_ptr).dict_entries.as_mut().unwrap();
            let old = entries[idx].value;
            entries[idx].value = value_ptr;
            old
        };
        if !old.is_null() {
            Tcl_DecrRefCount(old);
        }
    } else {
        Tcl_IncrRefCount(key_ptr);
        Tcl_IncrRefCount(value_ptr);
        obj_box(dict_ptr)
            .dict_entries
            .as_mut()
            .unwrap()
            .push(TclDictEntryCache {
                key: key_ptr,
                value: value_ptr,
            });
    }
    sync_dict_string(dict_ptr);
    TCL_OK
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DictObjRemove(
    interp: *mut TclInterp,
    dict_ptr: *mut TclObj,
    key_ptr: *mut TclObj,
) -> c_int {
    if dict_ptr.is_null() || key_ptr.is_null() {
        return set_error(interp, "Tcl_DictObjRemove: null argument");
    }
    if (*dict_ptr).ref_count > 1 {
        return set_error(interp, "Tcl_DictObjRemove called with shared object");
    }
    if let Err(msg) = dict_cache_ensure(dict_ptr) {
        return set_error(
            interp,
            if msg == "missing value to go with key" {
                msg
            } else {
                "expected dictionary for Tcl_DictObjRemove"
            },
        );
    }
    let key = obj_bytes(key_ptr).to_vec();
    if let Some(idx) = dict_find_index(dict_ptr, &key) {
        let removed = {
            let entries = obj_box(dict_ptr).dict_entries.as_mut().unwrap();
            entries.remove(idx)
        };
        if !removed.key.is_null() {
            Tcl_DecrRefCount(removed.key);
        }
        if !removed.value.is_null() {
            Tcl_DecrRefCount(removed.value);
        }
        sync_dict_string(dict_ptr);
    }
    TCL_OK
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DStringInit(ds: *mut TclDString) {
    if ds.is_null() {
        return;
    }
    let d = &mut *ds;
    d.string = d.static_space.as_mut_ptr();
    d.length = 0;
    d.space_avl = TCL_DSTRING_STATIC_SIZE as TclSize;
    d.static_space[0] = 0;
}

unsafe fn dstring_free_buf(d: &mut TclDString) {
    if !d.string.is_null() && d.string != d.static_space.as_mut_ptr() {
        free_bytes(d.string as *mut c_void);
    }
    d.string = d.static_space.as_mut_ptr();
    d.length = 0;
    d.space_avl = TCL_DSTRING_STATIC_SIZE as TclSize;
    d.static_space[0] = 0;
}

unsafe fn dstring_ensure(d: &mut TclDString, needed: usize) {
    if needed <= d.space_avl.max(0) as usize {
        return;
    }
    let mut cap = d.space_avl.max(TCL_DSTRING_STATIC_SIZE as TclSize) as usize;
    while cap < needed {
        cap = cap.saturating_mul(2).max(needed);
    }
    if d.string == d.static_space.as_mut_ptr() {
        let raw = alloc_bytes(cap) as *mut c_char;
        if raw.is_null() {
            return;
        }
        let old = d.length.max(0) as usize;
        if old > 0 {
            ptr::copy_nonoverlapping(d.static_space.as_ptr(), raw, old);
        }
        d.string = raw;
    } else {
        let raw = Tcl_Realloc(d.string as *mut c_void, cap) as *mut c_char;
        if raw.is_null() {
            return;
        }
        d.string = raw;
    }
    d.space_avl = cap as TclSize;
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DStringFree(ds: *mut TclDString) {
    if ds.is_null() {
        return;
    }
    dstring_free_buf(&mut *ds);
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DStringAppend(
    ds: *mut TclDString,
    bytes: *const c_char,
    length: TclSize,
) -> *mut c_char {
    if ds.is_null() {
        return ptr::null_mut();
    }
    let d = &mut *ds;
    let slice = if bytes.is_null() {
        &[][..]
    } else if length < 0 {
        CStr::from_ptr(bytes).to_bytes()
    } else {
        std::slice::from_raw_parts(bytes as *const u8, length as usize)
    };
    let old_len = d.length.max(0) as usize;
    let add = slice.len();
    dstring_ensure(d, old_len + add + 1);
    if add > 0 && !d.string.is_null() {
        ptr::copy_nonoverlapping(slice.as_ptr(), d.string.add(old_len) as *mut u8, add);
    }
    d.length = (old_len + add) as TclSize;
    if !d.string.is_null() {
        *d.string.add(old_len + add) = 0;
    }
    d.string
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DStringAppendElement(
    ds: *mut TclDString,
    element: *const c_char,
) -> *mut c_char {
    if ds.is_null() {
        return ptr::null_mut();
    }
    let d = &mut *ds;
    let elem = if element.is_null() {
        String::new()
    } else {
        CStr::from_ptr(element).to_string_lossy().into_owned()
    };
    let mut need_space = false;
    if d.length > 0 && !d.string.is_null() {
        let last = *d.string.add(d.length.max(0) as usize - 1) as u8;
        need_space = !matches!(last, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c);
    }
    if need_space {
        Tcl_DStringAppend(ds, b" \0".as_ptr() as *const c_char, 1);
    }
    let quoted = Value::from_list(&[Value::from_str(&elem)]);
    let q = quoted.as_str();
    let qbuf = CString::new(q).unwrap_or_default();
    let d = &mut *ds;
    let old_len = d.length.max(0) as usize;
    let add = q.len();
    dstring_ensure(d, old_len + add + 1);
    if add > 0 && !d.string.is_null() {
        ptr::copy_nonoverlapping(
            qbuf.as_ptr() as *const u8,
            d.string.add(old_len) as *mut u8,
            add,
        );
    }
    d.length = (old_len + add) as TclSize;
    if !d.string.is_null() {
        *d.string.add(old_len + add) = 0;
    }
    d.string
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DStringSetLength(ds: *mut TclDString, length: TclSize) {
    if ds.is_null() || length < 0 {
        return;
    }
    let d = &mut *ds;
    let new_len = length as usize;
    dstring_ensure(d, new_len + 1);
    let old_len = d.length.max(0) as usize;
    if new_len > old_len && !d.string.is_null() {
        ptr::write_bytes(d.string.add(old_len) as *mut u8, 0, new_len - old_len);
    }
    d.length = length;
    if !d.string.is_null() {
        *d.string.add(new_len) = 0;
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DStringResult(interp: *mut TclInterp, ds: *mut TclDString) {
    if ds.is_null() {
        return;
    }
    let d = &mut *ds;
    let bytes = if d.string.is_null() || d.length <= 0 {
        Vec::new()
    } else {
        std::slice::from_raw_parts(d.string as *const u8, d.length as usize).to_vec()
    };
    if let Some(t) = tcl_interp_from_ptr(interp) {
        t.set_result_bytes(&bytes);
    }
    dstring_free_buf(d);
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DStringGetResult(interp: *mut TclInterp, ds: *mut TclDString) {
    if ds.is_null() {
        return;
    }
    let bytes = if let Some(t) = tcl_interp_from_ptr(interp) {
        let s = if t.result.is_null() {
            Vec::new()
        } else {
            obj_bytes(t.result).to_vec()
        };
        t.set_result_bytes(&[]);
        s
    } else {
        Vec::new()
    };
    dstring_free_buf(&mut *ds);
    if !bytes.is_empty() {
        Tcl_DStringAppend(ds, bytes.as_ptr() as *const c_char, bytes.len() as TclSize);
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_SplitList(
    interp: *mut TclInterp,
    list_str: *const c_char,
    argc_ptr: *mut TclSize,
    argv_ptr: *mut *const *const c_char,
) -> c_int {
    if argc_ptr.is_null() || argv_ptr.is_null() || list_str.is_null() {
        return set_error(interp, "Tcl_SplitList: null argument");
    }
    let text = bytes_to_value_string(CStr::from_ptr(list_str).to_bytes());
    let vals = Value::from_str(&text).as_list().unwrap_or_default();
    let n = vals.len();
    let mut total = (n + 1) * std::mem::size_of::<*const c_char>();
    let strings: Vec<Vec<u8>> = vals
        .iter()
        .map(|v| {
            let mut b = value_string_to_bytes(v.as_str());
            b.push(0);
            b
        })
        .collect();
    for b in &strings {
        total += b.len();
    }
    let block = alloc_bytes(total) as *mut u8;
    if block.is_null() {
        return set_error(interp, "Tcl_SplitList: out of memory");
    }
    let ptrs = block as *mut *const c_char;
    let mut data = block.add((n + 1) * std::mem::size_of::<*const c_char>());
    for (i, b) in strings.iter().enumerate() {
        *ptrs.add(i) = data as *const c_char;
        ptr::copy_nonoverlapping(b.as_ptr(), data, b.len());
        data = data.add(b.len());
    }
    *ptrs.add(n) = ptr::null();
    *argc_ptr = n as TclSize;
    *argv_ptr = ptrs as *const *const c_char;
    TCL_OK
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_Merge(argc: TclSize, argv: *const *const c_char) -> *mut c_char {
    let mut vals = Vec::new();
    if argc > 0 && !argv.is_null() {
        for i in 0..argc as usize {
            let p = *argv.add(i);
            let s = if p.is_null() {
                String::new()
            } else {
                bytes_to_value_string(CStr::from_ptr(p).to_bytes())
            };
            vals.push(Value::from_str(&s));
        }
    }
    let list = Value::from_list(&vals);
    let bytes = value_string_to_bytes(list.as_str());
    let out = alloc_bytes(bytes.len() + 1) as *mut c_char;
    if !out.is_null() {
        ptr::copy_nonoverlapping(bytes.as_ptr(), out as *mut u8, bytes.len());
        *out.add(bytes.len()) = 0;
    }
    out
}

unsafe fn fold_ch(c: char, nocase: bool) -> char {
    if nocase {
        c.to_lowercase().next().unwrap_or(c)
    } else {
        c
    }
}

unsafe fn string_case_match_chars(s: &[char], p: &[char], nocase: bool) -> bool {
    let mut si = 0usize;
    let mut pi = 0usize;
    while pi < p.len() {
        match p[pi] {
            '*' => {
                while pi < p.len() && p[pi] == '*' {
                    pi += 1;
                }
                if pi == p.len() {
                    return true;
                }
                while si <= s.len() {
                    if string_case_match_chars(&s[si..], &p[pi..], nocase) {
                        return true;
                    }
                    si += 1;
                }
                return false;
            }
            '?' => {
                if si >= s.len() {
                    return false;
                }
                si += 1;
                pi += 1;
            }
            '\\' => {
                pi += 1;
                if pi >= p.len() {
                    return si >= s.len();
                }
                if si >= s.len() || fold_ch(s[si], nocase) != fold_ch(p[pi], nocase) {
                    return false;
                }
                si += 1;
                pi += 1;
            }
            '[' => {
                if si >= s.len() {
                    return false;
                }
                let mut j = pi + 1;
                let mut negate = false;
                if j < p.len() && p[j] == '^' {
                    negate = true;
                    j += 1;
                }
                let mut matched = false;
                let target = fold_ch(s[si], nocase);
                let mut first = true;
                while j < p.len() && (first || p[j] != ']') {
                    first = false;
                    let mut lo = p[j];
                    j += 1;
                    if j + 1 < p.len() && p[j] == '-' && p[j + 1] != ']' {
                        let hi = p[j + 1];
                        j += 2;
                        let lo_f = fold_ch(lo, nocase);
                        let hi_f = fold_ch(hi, nocase);
                        if target >= lo_f && target <= hi_f {
                            matched = true;
                        }
                        let _ = &mut lo;
                    } else if fold_ch(lo, nocase) == target {
                        matched = true;
                    }
                }
                if j >= p.len() || p[j] != ']' {
                    if fold_ch('[', nocase) != target {
                        return false;
                    }
                    si += 1;
                    pi += 1;
                    continue;
                }
                if matched == negate {
                    return false;
                }
                si += 1;
                pi = j + 1;
            }
            c => {
                if si >= s.len() || fold_ch(s[si], nocase) != fold_ch(c, nocase) {
                    return false;
                }
                si += 1;
                pi += 1;
            }
        }
    }
    si == s.len()
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_StringCaseMatch(
    str_ptr: *const c_char,
    pattern: *const c_char,
    nocase: c_int,
) -> c_int {
    if str_ptr.is_null() || pattern.is_null() {
        return c_int::from(str_ptr.is_null() && pattern.is_null());
    }
    let s: Vec<char> = CStr::from_ptr(str_ptr).to_string_lossy().chars().collect();
    let p: Vec<char> = CStr::from_ptr(pattern).to_string_lossy().chars().collect();
    c_int::from(string_case_match_chars(&s, &p, nocase != 0))
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetIndexFromObjStruct(
    interp: *mut TclInterp,
    obj: *mut TclObj,
    table_ptr: *const c_void,
    offset: TclSize,
    msg: *const c_char,
    flags: c_int,
    index_ptr: *mut c_void,
) -> c_int {
    if offset < std::mem::size_of::<*const c_char>() as TclSize || table_ptr.is_null() {
        return set_error(interp, "Invalid struct offset value.");
    }
    let key = if obj.is_null() {
        String::new()
    } else {
        obj_string(obj)
    };
    let exact_flag = (flags & 1) != 0;
    let null_ok = (flags & 32) != 0;
    let entries: Vec<String> = {
        let mut out = Vec::new();
        let mut i = 0usize;
        loop {
            let slot = (table_ptr as *const u8).add(i * offset as usize) as *const *const c_char;
            let ep = *slot;
            if ep.is_null() {
                break;
            }
            out.push(CStr::from_ptr(ep).to_string_lossy().into_owned());
            i += 1;
            if i > 100_000 {
                break;
            }
        }
        out
    };
    let mut index: TclSize = -1;
    if key.is_empty() && null_ok {
        // TCL_INDEX_NONE with TCL_NULL_OK
    } else {
        let mut num_abbrev = 0;
        let mut abbrev_idx: TclSize = -1;
        let mut exact_idx: Option<TclSize> = None;
        for (idx, entry) in entries.iter().enumerate() {
            if entry == &key {
                exact_idx = Some(idx as TclSize);
                break;
            }
            if entry.starts_with(&key) && !key.is_empty() {
                num_abbrev += 1;
                abbrev_idx = idx as TclSize;
            }
        }
        if let Some(i) = exact_idx {
            index = i;
        } else if !exact_flag && !key.is_empty() && num_abbrev == 1 {
            index = abbrev_idx;
        } else {
            if let Some(t) = tcl_interp_from_ptr(interp) {
                let label = if msg.is_null() {
                    "option".to_string()
                } else {
                    CStr::from_ptr(msg).to_string_lossy().into_owned()
                };
                let mut text = if num_abbrev > 1 && !exact_flag {
                    format!("ambiguous {label} \"{key}\": must be ")
                } else {
                    format!("bad {label} \"{key}\": must be ")
                };
                let opts: Vec<String> = entries
                    .iter()
                    .filter(|e| !e.is_empty())
                    .map(|e| format!("\"{e}\""))
                    .collect();
                if opts.is_empty() {
                    text.push_str("no valid options");
                } else if opts.len() == 1 {
                    text.push_str(&opts[0]);
                } else {
                    let last = opts.last().unwrap();
                    let head = opts[..opts.len() - 1].join(", ");
                    text.push_str(&format!("{head}, or {last}"));
                }
                if null_ok {
                    text.push_str(", or \"\"");
                }
                t.set_result_str(&text);
            }
            return TCL_ERROR;
        }
    }
    if !index_ptr.is_null() {
        let mut f = flags & (30 - ((std::mem::size_of::<c_int>() as c_int) << 1));
        if f != 0 {
            if f == (std::mem::size_of::<u16>() as c_int) << 1 {
                *(index_ptr as *mut u16) = index as u16;
                f = -1;
            } else if f == (std::mem::size_of::<u8>() as c_int) << 1 {
                *(index_ptr as *mut u8) = index as u8;
                f = -1;
            } else if f == (std::mem::size_of::<i64>() as c_int) << 1 {
                *(index_ptr as *mut i64) = index as i64;
                f = -1;
            }
        }
        if f != -1 {
            *(index_ptr as *mut c_int) = index as c_int;
        }
    }
    TCL_OK
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_NewDictObj() -> *mut TclObj {
    let obj = new_empty_obj();
    obj_box(obj).dict_entries = Some(Vec::new());
    obj
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_IsEmpty(obj: *mut TclObj) -> c_int {
    if obj.is_null() {
        return 1;
    }
    c_int::from(obj_bytes(obj).is_empty())
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetBytesFromObj(
    _interp: *mut TclInterp,
    obj: *mut TclObj,
    num_bytes_ptr: *mut TclSize,
) -> *mut u8 {
    if obj.is_null() {
        if !num_bytes_ptr.is_null() {
            *num_bytes_ptr = 0;
        }
        return ptr::null_mut();
    }
    ensure_bytes(obj);
    let bx = obj_box(obj);
    if !num_bytes_ptr.is_null() {
        *num_bytes_ptr = bx.obj.length;
    }
    bx.obj.bytes as *mut u8
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetUniChar(obj: *mut TclObj, index: TclSize) -> c_int {
    if obj.is_null() || index < 0 {
        return -1;
    }
    let s = obj_string(obj);
    s.chars().nth(index as usize).map_or(-1, |c| c as c_int)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UtfToUniChar(src: *const c_char, ch_ptr: *mut c_int) -> TclSize {
    if src.is_null() {
        if !ch_ptr.is_null() {
            *ch_ptr = 0;
        }
        return 0;
    }
    let bytes = CStr::from_ptr(src).to_bytes();
    let first = bytes[0];
    let (cp, used) = match first {
        0x00 => (0u32, 1usize),
        0x01..=0x7f => (first as u32, 1),
        0xc2..=0xdf if bytes.len() >= 2 => {
            let b1 = bytes[1];
            if (b1 & 0xc0) == 0x80 {
                ((((first & 0x1f) as u32) << 6) | (b1 & 0x3f) as u32, 2)
            } else {
                (first as u32, 1)
            }
        }
        0xe0..=0xef if bytes.len() >= 3 => {
            let b1 = bytes[1];
            let b2 = bytes[2];
            if (b1 & 0xc0) == 0x80 && (b2 & 0xc0) == 0x80 {
                (
                    (((first & 0x0f) as u32) << 12)
                        | (((b1 & 0x3f) as u32) << 6)
                        | (b2 & 0x3f) as u32,
                    3,
                )
            } else {
                (first as u32, 1)
            }
        }
        0xf0..=0xf7 if bytes.len() >= 4 => {
            let b1 = bytes[1];
            let b2 = bytes[2];
            let b3 = bytes[3];
            if (b1 & 0xc0) == 0x80 && (b2 & 0xc0) == 0x80 && (b3 & 0xc0) == 0x80 {
                (
                    (((first & 0x07) as u32) << 18)
                        | (((b1 & 0x3f) as u32) << 12)
                        | (((b2 & 0x3f) as u32) << 6)
                        | (b3 & 0x3f) as u32,
                    4,
                )
            } else {
                (first as u32, 1)
            }
        }
        _ => (first as u32, 1),
    };
    if !ch_ptr.is_null() {
        *ch_ptr = cp as c_int;
    }
    used as TclSize
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UniCharToUtf(ch: c_int, buf: *mut c_char) -> TclSize {
    if buf.is_null() {
        return 0;
    }
    let cp = ch as u32;
    let valid = char::from_u32(cp).unwrap_or('\u{FFFD}');
    let mut tmp = [0u8; 4];
    let enc = valid.encode_utf8(&mut tmp);
    ptr::copy_nonoverlapping(enc.as_ptr(), buf as *mut u8, enc.len());
    enc.len() as TclSize
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_NumUtfChars(src: *const c_char, length: TclSize) -> TclSize {
    if src.is_null() {
        return 0;
    }
    let bytes = if length < 0 {
        CStr::from_ptr(src).to_bytes()
    } else {
        std::slice::from_raw_parts(src as *const u8, length as usize)
    };
    String::from_utf8_lossy(bytes).chars().count() as TclSize
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_UtfAtIndex(src: *const c_char, index: TclSize) -> *const c_char {
    if src.is_null() {
        return ptr::null();
    }
    if index <= 0 {
        return src;
    }
    let bytes = CStr::from_ptr(src).to_bytes();
    let mut i = 0usize;
    let mut chars = 0i64;
    while i < bytes.len() && chars < index as i64 {
        let b = bytes[i];
        let step = if b < 0x80 {
            1
        } else if (b & 0xe0) == 0xc0 {
            2
        } else if (b & 0xf0) == 0xe0 {
            3
        } else if (b & 0xf8) == 0xf0 {
            4
        } else {
            1
        };
        i = (i + step).min(bytes.len());
        chars += 1;
    }
    src.add(i)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DictObjSize(
    interp: *mut TclInterp,
    dict_ptr: *mut TclObj,
    size_ptr: *mut TclSize,
) -> c_int {
    if size_ptr.is_null() {
        return set_error(interp, "Tcl_DictObjSize: null output pointer");
    }
    if dict_ptr.is_null() {
        return set_error(interp, "Tcl_DictObjSize: null dictionary");
    }
    if let Err(msg) = dict_cache_ensure(dict_ptr) {
        return set_error(
            interp,
            if msg == "missing value to go with key" {
                msg
            } else {
                "expected dictionary for Tcl_DictObjSize"
            },
        );
    }
    *size_ptr = obj_box(dict_ptr)
        .dict_entries
        .as_ref()
        .map_or(0, |v| v.len()) as TclSize;
    TCL_OK
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetCharLength(obj: *mut TclObj) -> TclSize {
    obj_string(obj).chars().count() as TclSize
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetRange(
    obj: *mut TclObj,
    first: TclSize,
    last: TclSize,
) -> *mut TclObj {
    if obj.is_null() {
        return new_obj_from_bytes(b"");
    }
    let chars: Vec<char> = obj_string(obj).chars().collect();
    let len = chars.len() as TclSize;
    if first > last || first >= len || last < 0 {
        return new_obj_from_bytes(b"");
    }
    let a = first.max(0) as usize;
    let b = (last.min(len - 1)) as usize;
    if a > b {
        return new_obj_from_bytes(b"");
    }
    let s: String = chars[a..=b].iter().collect();
    new_obj_from_str(&s)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_StoreInternalRep(
    obj: *mut TclObj,
    type_ptr: *const TclObjType,
    rep: *const TclObjInternalRep,
) {
    if obj.is_null() {
        return;
    }
    let bx = obj_box(obj);
    if !bx.obj.type_ptr.is_null() && bx.obj.type_ptr != type_ptr {
        if let Some(free_ir) = (*bx.obj.type_ptr).free_int_rep_proc {
            free_ir(obj);
        }
    }
    bx.obj.type_ptr = type_ptr;
    bx.obj.internal_rep = if rep.is_null() {
        TclObjInternalRep::zero()
    } else {
        *rep
    };
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_FetchInternalRep(
    obj: *mut TclObj,
    type_ptr: *const TclObjType,
) -> *mut TclObjInternalRep {
    if obj.is_null() || (*obj).type_ptr != type_ptr {
        return ptr::null_mut();
    }
    &mut (*obj).internal_rep
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_HasStringRep(obj: *mut TclObj) -> c_int {
    if obj.is_null() {
        return 0;
    }
    c_int::from(!(*obj).bytes.is_null())
}

#[allow(non_snake_case)]
mod stubs_impl {
    use super::*;
    use crate::stubs_generated::{empty_stubs, fill_implemented, TclStubs, TCL_STUB_MAGIC};
    use std::sync::OnceLock;

    static STUBS: OnceLock<usize> = OnceLock::new();
    static HOOKS: OnceLock<usize> = OnceLock::new();
    static PLAT: OnceLock<usize> = OnceLock::new();
    static INT: OnceLock<usize> = OnceLock::new();
    static INT_PLAT: OnceLock<usize> = OnceLock::new();

    pub fn table() -> *const TclStubs {
        let p = *STUBS.get_or_init(|| {
            let mut plat = crate::substubs::empty_plat_stubs();
            crate::substubs::fill_plat_stubs(&mut plat);
            let plat_ptr = *PLAT.get_or_init(|| Box::into_raw(Box::new(plat)) as usize)
                as *const crate::substubs::TclPlatStubs;
            let mut ints = crate::substubs::empty_int_stubs();
            crate::substubs::fill_int_stubs(&mut ints);
            let int_ptr = *INT.get_or_init(|| Box::into_raw(Box::new(ints)) as usize)
                as *const crate::substubs::TclIntStubs;
            let mut int_plat = crate::int_plat::empty_int_plat_stubs();
            crate::int_plat::fill_int_plat_stubs(&mut int_plat);
            let int_plat_ptr = *INT_PLAT.get_or_init(|| Box::into_raw(Box::new(int_plat)) as usize)
                as *const crate::int_plat::TclIntPlatStubs;
            let hooks = Box::new(crate::stubs_generated::TclStubHooks {
                tcl_plat_stubs: plat_ptr as *const c_void,
                tcl_int_stubs: int_ptr as *const c_void,
                tcl_int_plat_stubs: int_plat_ptr as *const c_void,
            });
            let hooks_ptr = *HOOKS.get_or_init(|| Box::into_raw(hooks) as usize)
                as *const crate::stubs_generated::TclStubHooks;
            let mut s = empty_stubs();
            fill_implemented(&mut s);
            crate::extras::fill_extra(&mut s);
            crate::hash::fill_hash(&mut s);
            crate::dict::fill_dict(&mut s);
            crate::errors::fill_errors(&mut s);
            crate::commands::fill_commands(&mut s);
            crate::namespace::fill_namespace(&mut s);
            crate::channel::fill_channel(&mut s);
            crate::events::fill_events(&mut s);
            s.hooks = hooks_ptr;
            Box::into_raw(Box::new(s)) as usize
        });
        p as *const TclStubs
    }

    pub unsafe fn init_stubs(magic: c_int) -> bool {
        if magic != TCL_STUB_MAGIC {
            return false;
        }
        let table = table();
        tclStubsPtr = table;
        let hooks = (*table).hooks;
        if !hooks.is_null() {
            tclPlatStubsPtr = (*hooks).tcl_plat_stubs as *const crate::substubs::TclPlatStubs;
            tclIntStubsPtr = (*hooks).tcl_int_stubs as *const crate::substubs::TclIntStubs;
            tclIntPlatStubsPtr =
                (*hooks).tcl_int_plat_stubs as *const crate::int_plat::TclIntPlatStubs;
        }
        true
    }
}

#[no_mangle]
pub static mut tclStubsPtr: *const stubs_generated::TclStubs = ptr::null();
#[no_mangle]
pub static mut tclPlatStubsPtr: *const substubs::TclPlatStubs = ptr::null();
#[no_mangle]
pub static mut tclIntStubsPtr: *const substubs::TclIntStubs = ptr::null();
#[no_mangle]
pub static mut tclIntPlatStubsPtr: *const int_plat::TclIntPlatStubs = ptr::null();

#[no_mangle]
pub unsafe extern "C" fn Tcl_InitStubs(
    _interp: *mut TclInterp,
    version: *const c_char,
    _exact: c_int,
    magic: c_int,
) -> *const c_char {
    if version.is_null() {
        return ptr::null();
    }
    let v = CStr::from_ptr(version).to_string_lossy();
    if !(v.starts_with("9.") || v.starts_with("8.")) {
        return ptr::null();
    }
    if !stubs_impl::init_stubs(magic) {
        return ptr::null();
    }
    b"9.1\0".as_ptr() as *const c_char
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DbCkalloc(
    size: usize,
    _file: *const c_char,
    _line: c_int,
) -> *mut c_void {
    Tcl_Alloc(size)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DbCkfree(ptr: *mut c_void, _file: *const c_char, _line: c_int) {
    Tcl_Free(ptr);
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DbCkrealloc(
    ptr: *mut c_void,
    size: usize,
    _file: *const c_char,
    _line: c_int,
) -> *mut c_void {
    Tcl_Realloc(ptr, size)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DbDecrRefCount(obj: *mut TclObj, _file: *const c_char, _line: c_int) {
    Tcl_DecrRefCount(obj);
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DbIncrRefCount(obj: *mut TclObj, _file: *const c_char, _line: c_int) {
    Tcl_IncrRefCount(obj);
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DbIsShared(
    obj: *mut TclObj,
    _file: *const c_char,
    _line: c_int,
) -> c_int {
    Tcl_IsShared(obj)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DbNewObj(_file: *const c_char, _line: c_int) -> *mut TclObj {
    Tcl_NewObj()
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DbNewStringObj(
    bytes: *const c_char,
    length: TclSize,
    _file: *const c_char,
    _line: c_int,
) -> *mut TclObj {
    Tcl_NewStringObj(bytes, length)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DbNewDoubleObj(
    value: f64,
    _file: *const c_char,
    _line: c_int,
) -> *mut TclObj {
    Tcl_NewDoubleObj(value)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DbNewListObj(
    objc: TclSize,
    objv: *const *mut TclObj,
    _file: *const c_char,
    _line: c_int,
) -> *mut TclObj {
    Tcl_NewListObj(objc, objv)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_AppendToObj(obj: *mut TclObj, bytes: *const c_char, length: TclSize) {
    if obj.is_null() || bytes.is_null() {
        return;
    }
    let extra = if length < 0 {
        CStr::from_ptr(bytes).to_bytes()
    } else {
        std::slice::from_raw_parts(bytes as *const u8, length as usize)
    };
    let mut cur = obj_bytes(obj).to_vec();
    cur.extend_from_slice(extra);
    set_obj_bytes(obj, &cur);
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_ConcatObj(objc: TclSize, objv: *const *mut TclObj) -> *mut TclObj {
    let mut vals: Vec<Value> = Vec::new();
    if objc > 0 && !objv.is_null() {
        for i in 0..objc as usize {
            let o = *objv.add(i);
            if o.is_null() {
                continue;
            }
            let s = bytes_to_value_string(obj_bytes(o));
            if let Some(items) = Value::from_str(&s).as_list() {
                vals.extend(items);
            } else {
                vals.push(Value::from_str(&s));
            }
        }
    }
    let list = Value::from_list(&vals);
    new_obj_from_value_str(list.as_str())
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_SetStringObj(obj: *mut TclObj, bytes: *const c_char, length: TclSize) {
    if obj.is_null() {
        return;
    }
    if bytes.is_null() {
        set_obj_bytes(obj, &[]);
        return;
    }
    let slice = if length < 0 {
        CStr::from_ptr(bytes).to_bytes()
    } else {
        std::slice::from_raw_parts(bytes as *const u8, length as usize)
    };
    set_obj_bytes(obj, slice);
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_SetDoubleObj(obj: *mut TclObj, value: f64) {
    if obj.is_null() {
        return;
    }
    let s = Value::from_float(value).as_str().to_string();
    set_obj_string(obj, &s);
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_SetListObj(obj: *mut TclObj, objc: TclSize, objv: *const *mut TclObj) {
    if obj.is_null() {
        return;
    }
    let tmp = Tcl_NewListObj(objc, objv);
    let bytes = obj_bytes(tmp).to_vec();
    let new_cache = obj_box(tmp).list_elems.take();
    Tcl_DecrRefCount(tmp);
    invalidate_container_caches(obj);
    write_obj_bytes_only(obj, &bytes);
    let bx = obj_box(obj);
    bx.list_elems = new_cache;
    bx.obj.type_ptr = ptr::null();
    bx.obj.internal_rep = TclObjInternalRep::zero();
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_SetObjLength(obj: *mut TclObj, length: TclSize) {
    if obj.is_null() || length < 0 {
        return;
    }
    ensure_bytes(obj);
    let n = length as usize;
    let mut buf = vec![0u8; n];
    let old = obj_bytes(obj);
    let copy_n = old.len().min(n);
    buf[..copy_n].copy_from_slice(&old[..copy_n]);
    set_obj_bytes(obj, &buf);
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_ListObjAppendList(
    interp: *mut TclInterp,
    list_ptr: *mut TclObj,
    elem_list: *mut TclObj,
) -> c_int {
    if !list_cache_ensure(list_ptr) {
        return set_error(interp, "expected list for Tcl_ListObjAppendList");
    }
    let Some(extra) = list_cache_snapshot(elem_list) else {
        return set_error(interp, "expected list for Tcl_ListObjAppendList element");
    };
    clear_list_export(list_ptr);
    for e in extra {
        if !e.is_null() {
            Tcl_IncrRefCount(e);
        }
        if let Some(elems) = obj_box(list_ptr).list_elems.as_mut() {
            elems.push(e);
        }
    }
    sync_list_string(list_ptr);
    TCL_OK
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_ListObjIndex(
    interp: *mut TclInterp,
    list_ptr: *mut TclObj,
    index: TclSize,
    out: *mut *mut TclObj,
) -> c_int {
    if out.is_null() {
        return set_error(interp, "Tcl_ListObjIndex: null output pointer");
    }
    let Some(elems) = list_cache_snapshot(list_ptr) else {
        return set_error(interp, "expected list for Tcl_ListObjIndex");
    };
    if index < 0 || index as usize >= elems.len() {
        *out = ptr::null_mut();
        return TCL_OK;
    }
    *out = elems[index as usize];
    let _ = interp;
    TCL_OK
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_ListObjReplace(
    interp: *mut TclInterp,
    list_ptr: *mut TclObj,
    first: TclSize,
    count: TclSize,
    objc: TclSize,
    objv: *const *mut TclObj,
) -> c_int {
    if list_ptr.is_null() {
        return set_error(interp, "Tcl_ListObjReplace: null list");
    }
    if !list_cache_ensure(list_ptr) {
        return set_error(interp, "expected list for Tcl_ListObjReplace");
    }
    let len = obj_box(list_ptr).list_elems.as_ref().map_or(0, |v| v.len()) as TclSize;
    let start = first.clamp(0, len);
    let f = start as usize;
    let c = count.max(0).min(len - start) as usize;
    let mut repl: Vec<*mut TclObj> = Vec::new();
    if objc > 0 && !objv.is_null() {
        for i in 0..objc as usize {
            let o = *objv.add(i);
            let elem = if o.is_null() {
                let empty = new_empty_obj();
                Tcl_IncrRefCount(empty);
                empty
            } else {
                Tcl_IncrRefCount(o);
                o
            };
            repl.push(elem);
        }
    }
    clear_list_export(list_ptr);
    let mut elems = obj_box(list_ptr).list_elems.take().unwrap_or_default();
    let removed: Vec<*mut TclObj> = elems.drain(f..f + c).collect();
    elems.splice(f..f, repl);
    obj_box(list_ptr).list_elems = Some(elems);
    for old in removed {
        if !old.is_null() {
            Tcl_DecrRefCount(old);
        }
    }
    sync_list_string(list_ptr);
    let _ = interp;
    TCL_OK
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_EvalObjv(
    interp: *mut TclInterp,
    objc: TclSize,
    objv: *const *mut TclObj,
    flags: c_int,
) -> c_int {
    if interp.is_null() || objv.is_null() || objc <= 0 {
        return TCL_ERROR;
    }
    let mut vals: Vec<Value> = Vec::new();
    for i in 0..objc as usize {
        let o = *objv.add(i);
        vals.push(if o.is_null() {
            Value::empty()
        } else {
            obj_to_value(o)
        });
    }
    let script = Value::from_list(&vals);
    let raw = value_string_to_bytes(script.as_str());
    Tcl_EvalEx(
        interp,
        raw.as_ptr() as *const c_char,
        raw.len() as TclSize,
        flags,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tcl_obj_layout_matches_tcl91() {
        assert_eq!(std::mem::size_of::<TclObj>(), 48);
        assert_eq!(std::mem::align_of::<TclObj>(), 8);
        let o = TclObj {
            ref_count: 0,
            bytes: ptr::null_mut(),
            length: 0,
            type_ptr: ptr::null(),
            internal_rep: TclObjInternalRep::zero(),
        };
        assert_eq!(std::mem::offset_of!(TclObj, bytes), 8);
        assert_eq!(std::mem::offset_of!(TclObj, length), 16);
        assert_eq!(std::mem::offset_of!(TclObj, type_ptr), 24);
        assert_eq!(std::mem::offset_of!(TclObj, internal_rep), 32);
        let _ = o;
    }

    #[test]
    fn complete_stub_table_layout_and_init() {
        assert_eq!(
            std::mem::size_of::<stubs_generated::TclStubs>(),
            16 + 703 * std::mem::size_of::<usize>()
        );
        unsafe {
            let interp = Tcl_CreateInterp();
            assert!(
                Tcl_InitStubs(
                    interp,
                    b"9.1\0".as_ptr() as *const c_char,
                    0,
                    crate::stubs_generated::TCL_STUB_MAGIC
                )
                .is_null()
                    == false
            );
            let table = tclStubsPtr;
            assert!(!table.is_null());
            let stubs = &*table;
            assert_eq!(stubs.magic, stubs_generated::TCL_STUB_MAGIC);
            assert!(!stubs.hooks.is_null());
            let hooks = &*stubs.hooks;
            assert!(!hooks.tcl_plat_stubs.is_null());
            assert!(!hooks.tcl_int_stubs.is_null());
            assert!(!hooks.tcl_int_plat_stubs.is_null());
            assert_eq!(
                tclPlatStubsPtr as *const _,
                hooks.tcl_plat_stubs as *const _
            );
            assert_eq!(tclIntStubsPtr as *const _, hooks.tcl_int_stubs as *const _);
            assert_eq!(
                tclIntPlatStubsPtr as *const _,
                hooks.tcl_int_plat_stubs as *const _
            );
            assert!(!tclPlatStubsPtr.is_null());
            assert!(!tclIntStubsPtr.is_null());
            assert!(!tclIntPlatStubsPtr.is_null());
            assert_eq!((*tclPlatStubsPtr).magic, stubs_generated::TCL_STUB_MAGIC);
            assert_eq!((*tclIntStubsPtr).magic, stubs_generated::TCL_STUB_MAGIC);
            assert_eq!((*tclIntPlatStubsPtr).magic, stubs_generated::TCL_STUB_MAGIC);
            assert_eq!(std::mem::size_of::<substubs::TclPlatStubs>(), 48);
            assert_eq!(
                std::mem::size_of::<substubs::TclIntStubs>(),
                16 + 262 * std::mem::size_of::<usize>()
            );
            assert_eq!(
                std::mem::size_of::<int_plat::TclIntPlatStubs>(),
                16 + 31 * std::mem::size_of::<usize>()
            );
            assert_eq!(
                (*tclIntPlatStubsPtr)
                    .slots
                    .iter()
                    .filter(|p| !p.is_null())
                    .count(),
                18
            );
            for slot in [1usize, 3, 5, 7, 9, 15, 16, 17, 24, 29, 30] {
                assert!(
                    !(*tclIntPlatStubsPtr).slots[slot].is_null(),
                    "int-plat slot {slot} empty"
                );
            }
            assert_eq!(
                (*tclPlatStubsPtr)
                    .slots
                    .iter()
                    .filter(|p| !p.is_null())
                    .count(),
                3
            );
            assert!(
                (*tclIntStubsPtr)
                    .slots
                    .iter()
                    .filter(|p| !p.is_null())
                    .count()
                    >= 25
            );
            for slot in [1usize, 2, 3] {
                assert!(
                    !(*tclPlatStubsPtr).slots[slot].is_null(),
                    "plat slot {slot} empty"
                );
            }
            for slot in [
                3usize, 16, 24, 31, 46, 60, 62, 69, 74, 138, 141, 166, 169, 173, 224, 232, 258,
            ] {
                assert!(
                    !(*tclIntStubsPtr).slots[slot].is_null(),
                    "int slot {slot} empty"
                );
            }
            let non_null = stubs.slots.iter().filter(|p| !p.is_null()).count();
            assert!(non_null >= 60, "populated slots={non_null}");
            for slot in [3usize, 4, 5, 55, 56, 96, 235, 291, 306, 317, 651, 661, 662] {
                assert!(!stubs.slots[slot].is_null(), "slot {slot} empty");
            }
            assert!(Tcl_InitStubs(interp, b"9.1\0".as_ptr() as *const c_char, 0, 0x1234).is_null());
            Tcl_DeleteInterp(interp);
        }
    }

    #[test]
    fn obj_refcount_and_string_roundtrip() {
        unsafe {
            let o = Tcl_NewStringObj(b"hello\0".as_ptr() as *const c_char, 5);
            assert_eq!((*o).ref_count, 0);
            assert_eq!(obj_string(o), "hello");
            Tcl_IncrRefCount(o);
            assert_eq!(Tcl_IsShared(o), 0);
            Tcl_IncrRefCount(o);
            assert_eq!(Tcl_IsShared(o), 1);
            Tcl_DecrRefCount(o);
            Tcl_DecrRefCount(o);
        }
    }

    #[test]
    fn custom_obj_type_update_and_free_are_invoked() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static UPDATES: AtomicUsize = AtomicUsize::new(0);
        static FREES: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "C" fn update(obj: *mut TclObj) {
            UPDATES.fetch_add(1, Ordering::SeqCst);
            let s = b"typed-value";
            let raw = Tcl_Alloc(s.len() + 1) as *mut u8;
            ptr::copy_nonoverlapping(s.as_ptr(), raw, s.len());
            raw.add(s.len()).write(0);
            (*obj).bytes = raw as *mut c_char;
            (*obj).length = s.len() as TclSize;
        }
        unsafe extern "C" fn free_ir(_obj: *mut TclObj) {
            FREES.fetch_add(1, Ordering::SeqCst);
        }
        let tp = TclObjType {
            name: b"testtype\0".as_ptr() as *const c_char,
            free_int_rep_proc: Some(free_ir),
            dup_int_rep_proc: None,
            update_string_proc: Some(update),
            set_from_any_proc: None,
            version: 0,
            length_proc: None,
            index_proc: None,
            slice_proc: None,
            reverse_proc: None,
            get_elements_proc: None,
            set_element_proc: None,
            replace_proc: None,
            in_oper_proc: None,
        };
        unsafe {
            Tcl_RegisterObjType(&tp);
            let found = Tcl_GetObjType(b"testtype\0".as_ptr() as *const c_char);
            assert_eq!(found, &tp as *const _);
            let o = Tcl_NewObj();
            (*o).type_ptr = &tp;
            assert_eq!(obj_string(o), "typed-value");
            assert_eq!(UPDATES.load(Ordering::SeqCst), 1);
            Tcl_IncrRefCount(o);
            Tcl_DecrRefCount(o);
            assert_eq!(FREES.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn variable_flags_and_leave_err_msg() {
        unsafe {
            let interp = Tcl_CreateInterp();
            let r = Tcl_SetVar2(
                interp,
                b"v\0".as_ptr() as *const c_char,
                ptr::null(),
                b"a\0".as_ptr() as *const c_char,
                0,
            );
            assert_eq!(CStr::from_ptr(r).to_str().unwrap(), "a");
            let b = new_obj_from_str("b");
            Tcl_IncrRefCount(b);
            let ret = Tcl_SetVar2Ex(
                interp,
                b"v\0".as_ptr() as *const c_char,
                ptr::null(),
                b,
                TCL_APPEND_VALUE,
            );
            assert_eq!(obj_string(ret), "ab");
            let got = Tcl_GetVar2Ex(interp, b"v\0".as_ptr() as *const c_char, ptr::null(), 0);
            assert_eq!(got, ret);
            Tcl_DecrRefCount(b);

            let elem = new_obj_from_str("c d");
            Tcl_IncrRefCount(elem);
            let r2 = Tcl_SetVar2Ex(
                interp,
                b"v\0".as_ptr() as *const c_char,
                ptr::null(),
                elem,
                TCL_LIST_ELEMENT,
            );
            assert!(!r2.is_null());
            assert_eq!(obj_string(r2), "ab {c d}");
            let r3 = Tcl_SetVar2(
                interp,
                b"v\0".as_ptr() as *const c_char,
                ptr::null(),
                b"x\0".as_ptr() as *const c_char,
                TCL_LIST_ELEMENT | TCL_APPEND_VALUE,
            );
            assert_eq!(CStr::from_ptr(r3).to_str().unwrap(), "ab {c d} x");

            let r4 = Tcl_SetVar2Ex(
                interp,
                b"fresh\0".as_ptr() as *const c_char,
                ptr::null(),
                elem,
                TCL_LIST_ELEMENT,
            );
            assert_eq!(obj_string(r4), "{c d}");
            Tcl_DecrRefCount(elem);

            let t = &mut *interp;
            t.set_result_str("keep");
            assert!(Tcl_GetVar2Ex(
                interp,
                b"missing\0".as_ptr() as *const c_char,
                ptr::null(),
                0
            )
            .is_null());
            assert_eq!(obj_string(Tcl_GetObjResult(interp)), "keep");
            assert!(Tcl_GetVar2Ex(
                interp,
                b"missing\0".as_ptr() as *const c_char,
                ptr::null(),
                TCL_LEAVE_ERR_MSG
            )
            .is_null());
            assert!(obj_string(Tcl_GetObjResult(interp)).contains("no such variable"));

            t.set_result_str("keep");
            assert_eq!(
                Tcl_UnsetVar2(
                    interp,
                    b"missing\0".as_ptr() as *const c_char,
                    ptr::null(),
                    0
                ),
                TCL_ERROR
            );
            assert_eq!(obj_string(Tcl_GetObjResult(interp)), "keep");
            assert_eq!(
                Tcl_UnsetVar2(
                    interp,
                    b"missing\0".as_ptr() as *const c_char,
                    ptr::null(),
                    TCL_LEAVE_ERR_MSG
                ),
                TCL_ERROR
            );
            assert!(!obj_string(Tcl_GetObjResult(interp)).is_empty());

            assert_eq!(
                Tcl_UnsetVar2(interp, b"v\0".as_ptr() as *const c_char, ptr::null(), 0),
                TCL_OK
            );
            assert!(
                Tcl_GetVar2Ex(interp, b"v\0".as_ptr() as *const c_char, ptr::null(), 0).is_null()
            );

            // Top-level C API current namespace is global: GLOBAL_ONLY and
            // NAMESPACE_ONLY resolve to the same global variable.
            let g = Tcl_SetVar2(
                interp,
                b"gv\0".as_ptr() as *const c_char,
                ptr::null(),
                b"gval\0".as_ptr() as *const c_char,
                TCL_GLOBAL_ONLY,
            );
            assert_eq!(CStr::from_ptr(g).to_str().unwrap(), "gval");
            let gg = Tcl_GetVar2Ex(
                interp,
                b"gv\0".as_ptr() as *const c_char,
                ptr::null(),
                TCL_NAMESPACE_ONLY,
            );
            assert!(!gg.is_null());
            assert_eq!(obj_string(gg), "gval");
            let gg2 = Tcl_GetVar2Ex(
                interp,
                b"gv\0".as_ptr() as *const c_char,
                ptr::null(),
                TCL_GLOBAL_ONLY,
            );
            assert_eq!(gg2, gg);
            Tcl_DeleteInterp(interp);
        }
    }

    #[test]
    fn byte_safe_strings_lists_dicts_and_vars() {
        unsafe {
            let interp = Tcl_CreateInterp();
            let raw = [0x41u8, 0xFF, 0xFE, 0x42];
            let o = Tcl_NewStringObj(raw.as_ptr() as *const c_char, raw.len() as TclSize);
            let mut len: TclSize = 0;
            let p = Tcl_GetStringFromObj(o, &mut len);
            assert_eq!(len, 4);
            assert_eq!(std::slice::from_raw_parts(p as *const u8, 4), &raw);
            let extra = [0x80u8];
            Tcl_AppendToObj(o, extra.as_ptr() as *const c_char, 1);
            assert_eq!(obj_bytes(o), &[0x41, 0xFF, 0xFE, 0x42, 0x80]);
            let c = Tcl_DuplicateObj(o);
            assert_eq!(obj_bytes(c), obj_bytes(o));
            Tcl_DecrRefCount(c);
            Tcl_SetObjLength(o, 7);
            assert_eq!(obj_bytes(o), &[0x41, 0xFF, 0xFE, 0x42, 0x80, 0, 0]);
            Tcl_SetStringObj(o, raw.as_ptr() as *const c_char, 4);
            assert_eq!(obj_bytes(o), &raw);

            let ba = Tcl_NewByteArrayObj(raw.as_ptr(), 4);
            let mut blen: TclSize = 0;
            let bp = Tcl_GetBytesFromObj(interp, ba, &mut blen);
            assert_eq!(blen, 4);
            assert_eq!(std::slice::from_raw_parts(bp, 4), &raw);

            Tcl_IncrRefCount(o);
            let set = Tcl_SetVar2Ex(
                interp,
                b"bin\0".as_ptr() as *const c_char,
                ptr::null(),
                o,
                0,
            );
            assert_eq!(set, o);
            let got = Tcl_GetVar2Ex(interp, b"bin\0".as_ptr() as *const c_char, ptr::null(), 0);
            assert_eq!(got, o);
            assert_eq!(obj_bytes(got), &raw);
            Tcl_DecrRefCount(o);

            let script = b"set fromraw \"A\xffB\"\0";
            assert_eq!(
                Tcl_EvalEx(interp, script.as_ptr() as *const c_char, -1, 0),
                TCL_OK
            );
            let fr = Tcl_GetVar2Ex(
                interp,
                b"fromraw\0".as_ptr() as *const c_char,
                ptr::null(),
                0,
            );
            assert_eq!(obj_bytes(fr), &[b'A', 0xFF, b'B']);

            let list = Tcl_NewListObj(0, ptr::null());
            Tcl_IncrRefCount(list);
            let elem = Tcl_NewStringObj(raw.as_ptr() as *const c_char, 4);
            Tcl_IncrRefCount(elem);
            assert_eq!(Tcl_ListObjAppendElement(interp, list, elem), TCL_OK);
            Tcl_DecrRefCount(elem);
            let mut objc: TclSize = 0;
            let mut objv: *mut *mut TclObj = ptr::null_mut();
            assert_eq!(
                Tcl_ListObjGetElements(interp, list, &mut objc, &mut objv),
                TCL_OK
            );
            assert_eq!(objc, 1);
            let e0 = *objv;
            assert_eq!(e0, elem);
            assert_eq!(obj_bytes(e0), &raw);
            let mut llen: TclSize = 0;
            let lptr = Tcl_GetStringFromObj(list, &mut llen);
            let lcopy = Tcl_NewStringObj(lptr, llen);
            Tcl_IncrRefCount(lcopy);
            let mut c2: TclSize = 0;
            let mut v2: *mut *mut TclObj = ptr::null_mut();
            assert_eq!(
                Tcl_ListObjGetElements(interp, lcopy, &mut c2, &mut v2),
                TCL_OK
            );
            assert_eq!(c2, 1);
            assert_eq!(obj_bytes(*v2), &raw);
            Tcl_DecrRefCount(lcopy);
            Tcl_DecrRefCount(list);

            let d = Tcl_NewDictObj();
            Tcl_IncrRefCount(d);
            let dk = Tcl_NewStringObj([0xFFu8].as_ptr() as *const c_char, 1);
            let dv = Tcl_NewStringObj(raw.as_ptr() as *const c_char, 4);
            Tcl_IncrRefCount(dk);
            Tcl_IncrRefCount(dv);
            assert_eq!(Tcl_DictObjPut(interp, d, dk, dv), TCL_OK);
            let probe = Tcl_NewStringObj([0xFFu8].as_ptr() as *const c_char, 1);
            let mut out: *mut TclObj = ptr::null_mut();
            assert_eq!(Tcl_DictObjGet(interp, d, probe, &mut out), TCL_OK);
            assert_eq!(out, dv);
            assert_eq!(obj_bytes(out), &raw);
            let mut dlen: TclSize = 0;
            let dptr = Tcl_GetStringFromObj(d, &mut dlen);
            let dcopy = Tcl_NewStringObj(dptr, dlen);
            Tcl_IncrRefCount(dcopy);
            assert_eq!(Tcl_DictObjGet(interp, dcopy, probe, &mut out), TCL_OK);
            assert!(!out.is_null());
            assert_eq!(obj_bytes(out), &raw);
            Tcl_DecrRefCount(dcopy);
            Tcl_DecrRefCount(dv);
            Tcl_DecrRefCount(dk);
            Tcl_DecrRefCount(d);

            let a = std::ffi::CString::new("a").unwrap();
            let arg = [a.as_ptr(), ptr::null()];
            let merged = Tcl_Merge(1, arg.as_ptr());
            let mut argc: TclSize = 0;
            let mut argv: *const *const c_char = ptr::null();
            assert_eq!(Tcl_SplitList(interp, merged, &mut argc, &mut argv), TCL_OK);
            assert_eq!(argc, 1);
            assert_eq!(CStr::from_ptr(*argv).to_bytes(), b"a");
            Tcl_Free(merged as *mut c_void);
            Tcl_DeleteInterp(interp);
        }
    }

    #[test]
    fn identity_and_internal_rep_preserved_across_boundaries() {
        unsafe {
            let interp = Tcl_CreateInterp();
            let ty = TclObjType {
                name: b"identity\0".as_ptr() as *const c_char,
                free_int_rep_proc: None,
                dup_int_rep_proc: None,
                update_string_proc: None,
                set_from_any_proc: None,
                version: 0,
                length_proc: None,
                index_proc: None,
                slice_proc: None,
                reverse_proc: None,
                get_elements_proc: None,
                set_element_proc: None,
                replace_proc: None,
                in_oper_proc: None,
            };
            let mk = || {
                let o = Tcl_NewStringObj(b"objval\0".as_ptr() as *const c_char, -1);
                (*o).type_ptr = &ty;
                (*o).internal_rep.ptr_and_long_rep.value = 0x1234;
                o
            };

            // List element identity and duplicate sharing.
            let elem = mk();
            Tcl_IncrRefCount(elem);
            let list = Tcl_NewListObj(0, ptr::null());
            Tcl_IncrRefCount(list);
            assert_eq!(Tcl_ListObjAppendElement(interp, list, elem), TCL_OK);
            Tcl_DecrRefCount(elem);
            let mut objc: TclSize = 0;
            let mut objv: *mut *mut TclObj = ptr::null_mut();
            assert_eq!(
                Tcl_ListObjGetElements(interp, list, &mut objc, &mut objv),
                TCL_OK
            );
            assert_eq!(*objv, elem);
            assert!((*elem).type_ptr == &ty as *const TclObjType);
            assert_eq!((*elem).internal_rep.ptr_and_long_rep.value, 0x1234);
            let dup = Tcl_DuplicateObj(list);
            Tcl_IncrRefCount(dup);
            let mut c2: TclSize = 0;
            let mut v2: *mut *mut TclObj = ptr::null_mut();
            assert_eq!(
                Tcl_ListObjGetElements(interp, dup, &mut c2, &mut v2),
                TCL_OK
            );
            assert_eq!(c2, 1);
            assert_eq!(*v2, elem);
            Tcl_DecrRefCount(dup);
            Tcl_InvalidateStringRep(list);
            assert_eq!(Tcl_HasStringRep(list), 0);
            let ls = Tcl_GetStringFromObj(list, ptr::null_mut());
            assert_eq!(CStr::from_ptr(ls).to_str().unwrap(), "objval");
            Tcl_DecrRefCount(list);

            // Dict key/value identity, iteration, duplicate and type cache.
            let d = Tcl_NewDictObj();
            assert_eq!(Tcl_HasStringRep(d), 0);
            Tcl_IncrRefCount(d);
            let key = Tcl_NewStringObj(b"k\0".as_ptr() as *const c_char, -1);
            let val = mk();
            Tcl_IncrRefCount(key);
            Tcl_IncrRefCount(val);
            assert_eq!(Tcl_DictObjPut(interp, d, key, val), TCL_OK);
            Tcl_DecrRefCount(val);
            Tcl_DecrRefCount(key);
            let mut out: *mut TclObj = ptr::null_mut();
            let probe = Tcl_NewStringObj(b"k\0".as_ptr() as *const c_char, -1);
            assert_eq!(Tcl_DictObjGet(interp, d, probe, &mut out), TCL_OK);
            assert_eq!(out, val);
            assert!((*out).type_ptr == &ty as *const TclObjType);
            assert_eq!((*out).internal_rep.ptr_and_long_rep.value, 0x1234);
            let mut search: TclDictSearch = std::mem::zeroed();
            let mut kout: *mut TclObj = ptr::null_mut();
            let mut vout: *mut TclObj = ptr::null_mut();
            let mut done = 0;
            assert_eq!(
                Tcl_DictObjFirst(interp, d, &mut search, &mut kout, &mut vout, &mut done),
                TCL_OK
            );
            assert_eq!(kout, key);
            assert_eq!(vout, val);
            Tcl_DictObjDone(&mut search);
            let ddup = Tcl_DuplicateObj(d);
            Tcl_IncrRefCount(ddup);
            assert_eq!(Tcl_DictObjGet(interp, ddup, probe, &mut out), TCL_OK);
            assert_eq!(out, val);
            Tcl_DecrRefCount(ddup);
            Tcl_InvalidateStringRep(d);
            let ds = Tcl_GetStringFromObj(d, ptr::null_mut());
            assert_eq!(CStr::from_ptr(ds).to_str().unwrap(), "k objval");
            Tcl_DecrRefCount(d);

            // Variable identity, mutation propagation and external replacement.
            let vobj = mk();
            Tcl_IncrRefCount(vobj);
            assert_eq!(
                Tcl_SetVar2Ex(
                    interp,
                    b"v\0".as_ptr() as *const c_char,
                    ptr::null(),
                    vobj,
                    0
                ),
                vobj
            );
            let got = Tcl_GetVar2Ex(interp, b"v\0".as_ptr() as *const c_char, ptr::null(), 0);
            assert_eq!(got, vobj);
            assert_eq!((*got).internal_rep.ptr_and_long_rep.value, 0x1234);
            Tcl_SetStringObj(vobj, b"changed\0".as_ptr() as *const c_char, -1);
            let got2 = Tcl_GetVar2Ex(interp, b"v\0".as_ptr() as *const c_char, ptr::null(), 0);
            assert_eq!(got2, vobj);
            assert_eq!(obj_string(got2), "changed");
            assert_eq!(
                Tcl_EvalEx(interp, b"set v\0".as_ptr() as *const c_char, -1, 0),
                TCL_OK
            );
            assert_eq!(obj_string(Tcl_GetObjResult(interp)), "changed");
            assert_eq!(
                Tcl_EvalEx(interp, b"set v scripted\0".as_ptr() as *const c_char, -1, 0),
                TCL_OK
            );
            let got3 = Tcl_GetVar2Ex(interp, b"v\0".as_ptr() as *const c_char, ptr::null(), 0);
            assert_ne!(got3, vobj);
            assert_eq!(obj_string(got3), "scripted");
            Tcl_DecrRefCount(vobj);

            assert!(Tcl_GetObjType(b"dict\0".as_ptr() as *const c_char) != ptr::null());
            assert!(Tcl_GetObjType(b"list\0".as_ptr() as *const c_char) != ptr::null());
            Tcl_DeleteInterp(interp);
        }
    }

    #[test]
    fn eval_preserves_callback_result_object() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static LAST_RESULT: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "C" fn cmd_custom(
            cd: *mut c_void,
            interp: *mut TclInterp,
            _objc: c_int,
            _objv: *const *mut TclObj,
        ) -> c_int {
            let o = Tcl_NewStringObj(b"typed-result\0".as_ptr() as *const c_char, -1);
            (*o).type_ptr = cd as *const TclObjType;
            (*o).internal_rep.ptr_and_long_rep.value = 0x7777;
            LAST_RESULT.store(o as usize, Ordering::SeqCst);
            Tcl_SetObjResult(interp, o);
            TCL_OK
        }
        unsafe {
            let interp = Tcl_CreateInterp();
            let ty = TclObjType {
                name: b"evalres\0".as_ptr() as *const c_char,
                free_int_rep_proc: None,
                dup_int_rep_proc: None,
                update_string_proc: None,
                set_from_any_proc: None,
                version: 0,
                length_proc: None,
                index_proc: None,
                slice_proc: None,
                reverse_proc: None,
                get_elements_proc: None,
                set_element_proc: None,
                replace_proc: None,
                in_oper_proc: None,
            };
            Tcl_CreateObjCommand(
                interp,
                b"cobj\0".as_ptr() as *const c_char,
                Some(cmd_custom),
                &ty as *const TclObjType as *mut c_void,
                None,
            );
            assert_eq!(
                Tcl_EvalEx(interp, b"cobj\0".as_ptr() as *const c_char, -1, 0),
                TCL_OK
            );
            let got = Tcl_GetObjResult(interp);
            let expected = LAST_RESULT.load(Ordering::SeqCst) as *mut TclObj;
            assert_eq!(got, expected);
            assert!((*got).type_ptr == &ty as *const TclObjType);
            assert_eq!((*got).internal_rep.ptr_and_long_rep.value, 0x7777);
            assert_eq!(obj_string(got), "typed-result");
            Tcl_DeleteInterp(interp);
        }
    }

    #[test]
    fn list_export_array_recycled_and_cache_invalidation() {
        unsafe {
            let interp = Tcl_CreateInterp();
            let list = Tcl_NewListObj(0, ptr::null());
            Tcl_IncrRefCount(list);
            let e1 = Tcl_NewStringObj(b"a\0".as_ptr() as *const c_char, -1);
            Tcl_IncrRefCount(e1);
            assert_eq!(Tcl_ListObjAppendElement(interp, list, e1), TCL_OK);
            Tcl_DecrRefCount(e1);
            let mut n: TclSize = 0;
            let mut arr: *mut *mut TclObj = ptr::null_mut();
            assert_eq!(
                Tcl_ListObjGetElements(interp, list, &mut n, &mut arr),
                TCL_OK
            );
            let arr1 = arr;
            assert_eq!(n, 1);
            assert!(!arr1.is_null());
            assert_eq!(*arr1, e1);
            assert_eq!(
                Tcl_ListObjGetElements(interp, list, &mut n, &mut arr),
                TCL_OK
            );
            assert_eq!(arr, arr1);

            let e2 = Tcl_NewStringObj(b"b\0".as_ptr() as *const c_char, -1);
            Tcl_IncrRefCount(e2);
            assert_eq!(Tcl_ListObjAppendElement(interp, list, e2), TCL_OK);
            Tcl_DecrRefCount(e2);
            assert_eq!(
                Tcl_ListObjGetElements(interp, list, &mut n, &mut arr),
                TCL_OK
            );
            let arr2 = arr;
            assert_ne!(arr2, arr1);
            assert_eq!(n, 2);
            assert_eq!(*arr2, e1);
            assert_eq!(*arr2.add(1), e2);

            // String mutation invalidates the list cache and export array.
            Tcl_SetStringObj(list, b"x y\0".as_ptr() as *const c_char, -1);
            assert_eq!(
                Tcl_ListObjGetElements(interp, list, &mut n, &mut arr),
                TCL_OK
            );
            let arr3 = arr;
            assert_ne!(arr3, arr2);
            assert_eq!(n, 2);
            assert_ne!(*arr3, e1);

            // Exercise repeated mutation + element-array export/free.
            for i in 0..2000 {
                let e = Tcl_NewStringObj(format!("v{i}\0").as_ptr() as *const c_char, -1);
                Tcl_IncrRefCount(e);
                assert_eq!(Tcl_ListObjAppendElement(interp, list, e), TCL_OK);
                Tcl_DecrRefCount(e);
                assert_eq!(
                    Tcl_ListObjGetElements(interp, list, &mut n, &mut arr),
                    TCL_OK
                );
                assert_eq!(n, (i + 3) as TclSize);
                assert!(!arr.is_null());
            }
            Tcl_DecrRefCount(list);
            Tcl_DeleteInterp(interp);
        }
    }
}
