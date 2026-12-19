//! Prototype Tcl 9.1 compatible C API (Tcl_Obj compatibility layer).
//!
//! The public layouts Tcl_Obj / Tcl_ObjInternalRep / Tcl_ObjType match the
//! Tcl 9.1 generic/tcl.h ABI.  Rust internals remain rtcl Value/Interp; a
//! TclObjBox carries a C-visible Tcl_Obj header plus engine-owned metadata.

#![allow(non_camel_case_types)]
#![allow(clippy::missing_safety_doc)]

use std::alloc::{alloc as rust_alloc, dealloc as rust_dealloc, Layout};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_long, c_ulong, c_void};
use std::ptr;

use rtcl_core::interp::Interp;
use rtcl_core::{Error, Value};

pub type TclSize = isize;
pub type TclWideInt = i64;

mod stubs_generated;

pub type TclFreeInternalRepProc = Option<unsafe extern "C" fn(*mut TclObj)>;
pub type TclDupInternalRepProc = Option<unsafe extern "C" fn(*mut TclObj, *mut TclObj)>;
pub type TclUpdateStringProc = Option<unsafe extern "C" fn(*mut TclObj)>;
pub type TclSetFromAnyProc =
    Option<unsafe extern "C" fn(*mut TclInterp, *mut TclObj) -> c_int>;
pub type TclFreeProc = Option<unsafe extern "C" fn(*mut c_void)>;
pub type TclObjCmdProc =
    Option<unsafe extern "C" fn(*mut c_void, *mut TclInterp, c_int, *const *mut TclObj) -> c_int>;
pub type TclCmdDeleteProc = Option<unsafe extern "C" fn(*mut c_void)>;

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
    pub in_oper_proc: Option<
        unsafe extern "C" fn(*mut TclInterp, *mut TclObj, *mut TclObj, *mut c_int) -> c_int,
    >,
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

#[repr(C)]
pub struct TclObjBox {
    pub obj: TclObj,
    owned_bytes: bool,
}

#[repr(C)]
pub struct TclInterp {
    interp: Interp,
    result: *mut TclObj,
    scratch_objs: Vec<*mut TclObj>,
    scratch_arrays: Vec<*mut *mut TclObj>,
}

pub const TCL_OK: c_int = 0;
pub const TCL_ERROR: c_int = 1;

const ALLOC_HEADER: usize = 16;
const ALLOC_ALIGN: usize = 16;
const TCL_STATIC: usize = 0;
const TCL_VOLATILE: usize = 1;
const TCL_DYNAMIC: usize = 3;

thread_local! {
    static INTERP_BY_INNER: RefCell<HashMap<usize, *mut TclInterp>> =
        RefCell::new(HashMap::new());
    static COMMANDS: RefCell<HashMap<usize, HashMap<String, CCommandEntry>>> =
        RefCell::new(HashMap::new());
    static OBJ_TYPES: RefCell<Vec<*const TclObjType>> = const { RefCell::new(Vec::new()) };
}

#[derive(Clone, Copy)]
struct CCommandEntry {
    proc: TclObjCmdProc,
    client_data: *mut c_void,
    delete_proc: TclCmdDeleteProc,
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
    });
    Box::into_raw(boxed) as *mut TclObj
}

unsafe fn new_obj_from_str(s: &str) -> *mut TclObj {
    new_obj_from_bytes(s.as_bytes())
}

unsafe fn ensure_bytes(obj: *mut TclObj) {
    if obj.is_null() {
        return;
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
    if obj.is_null() {
        return;
    }
    let bx = obj_box(obj);
    if bx.owned_bytes && !bx.obj.bytes.is_null() {
        free_bytes(bx.obj.bytes as *mut c_void);
    }
    let (bytes, len) = alloc_string_bytes(s.as_bytes());
    bx.obj.bytes = bytes;
    bx.obj.length = len;
    bx.owned_bytes = !bytes.is_null();
    bx.obj.type_ptr = ptr::null();
    bx.obj.internal_rep = TclObjInternalRep::zero();
}

unsafe fn obj_to_value(obj: *mut TclObj) -> Value {
    Value::from_str(&obj_string(obj))
}

unsafe fn value_to_new_obj(v: &Value) -> *mut TclObj {
    new_obj_from_str(v.as_str())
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
    if bx.owned_bytes && !bx.obj.bytes.is_null() {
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
pub unsafe extern "C" fn Tcl_NewIntObj(value: c_int) -> *mut TclObj {
    new_obj_from_str(&value.to_string())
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
pub unsafe extern "C" fn Tcl_NewBooleanObj(value: c_int) -> *mut TclObj {
    new_obj_from_str(if value != 0 { "1" } else { "0" })
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DuplicateObj(src: *mut TclObj) -> *mut TclObj {
    if src.is_null() {
        return ptr::null_mut();
    }
    ensure_bytes(src);
    let bx = obj_box(src);
    let dup = new_obj_from_bytes(std::slice::from_raw_parts(
        bx.obj.bytes as *const u8,
        bx.obj.length.max(0) as usize,
    ));
    let dbx = obj_box(dup);
    dbx.obj.type_ptr = bx.obj.type_ptr;
    dbx.obj.internal_rep = bx.obj.internal_rep;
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
    if bx.owned_bytes && !bx.obj.bytes.is_null() {
        free_bytes(bx.obj.bytes as *mut c_void);
    }
    bx.obj.bytes = ptr::null_mut();
    bx.obj.length = 0;
    bx.owned_bytes = false;
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetString(obj: *mut TclObj) -> *mut c_char {
    Tcl_GetStringFromObj(obj, ptr::null_mut())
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
        unsafe {
            let obj = new_obj_from_str(s);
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
    let boxed = Box::new(TclInterp {
        interp: Interp::new(),
        result: ptr::null_mut(),
        scratch_objs: Vec::new(),
        scratch_arrays: Vec::new(),
    });
    let ptr = Box::into_raw(boxed);
    let key = inner_key(ptr);
    INTERP_BY_INNER.with(|m| {
        m.borrow_mut().insert(key, ptr);
    });
    (*ptr).set_result_str("");
    ptr
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DeleteInterp(interp: *mut TclInterp) {
    if interp.is_null() {
        return;
    }
    let key = inner_key(interp);
    INTERP_BY_INNER.with(|m| {
        m.borrow_mut().remove(&key);
    });
    let cmds = COMMANDS.with(|m| m.borrow_mut().remove(&key).unwrap_or_default());
    for (_, entry) in cmds {
        if let Some(del) = entry.delete_proc {
            del(entry.client_data);
        }
    }
    let mut bx = Box::from_raw(interp);
    for obj in bx.scratch_objs.drain(..) {
        if !obj.is_null() {
            Tcl_DecrRefCount(obj);
        }
    }
    for arr in bx.scratch_arrays.drain(..) {
        if !arr.is_null() {
            Tcl_Free(arr as *mut c_void);
        }
    }
    if !bx.result.is_null() {
        Tcl_DecrRefCount(bx.result);
        bx.result = ptr::null_mut();
    }
    drop(bx);
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_Eval(interp: *mut TclInterp, script: *const c_char) -> c_int {
    if interp.is_null() || script.is_null() {
        return TCL_ERROR;
    }
    let s = CStr::from_ptr(script).to_string_lossy().into_owned();
    Tcl_EvalEx(interp, script, s.len() as TclSize, 0)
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
    let text = String::from_utf8_lossy(bytes).into_owned();
    let raw = interp as *mut TclInterp;
    let result = {
        let t = &mut *raw;
        t.interp.eval(&text)
    };
    match result {
        Ok(v) => {
            (*raw).set_result_str(v.as_str());
            TCL_OK
        }
        Err(e) => {
            let msg = e.to_string();
            (*raw).set_result_str(&msg);
            TCL_ERROR
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_EvalObj(interp: *mut TclInterp, obj: *mut TclObj) -> c_int {
    if obj.is_null() {
        return TCL_ERROR;
    }
    let text = obj_string(obj);
    let c = CString::new(text).unwrap_or_default();
    Tcl_Eval(interp, c.as_ptr())
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_EvalObjEx(
    interp: *mut TclInterp,
    obj: *mut TclObj,
    _flags: c_int,
) -> c_int {
    Tcl_EvalObj(interp, obj)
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
pub unsafe extern "C" fn Tcl_SetResult(
    interp: *mut TclInterp,
    result: *mut c_char,
    free_proc: TclFreeProc,
) {
    if interp.is_null() {
        return;
    }
    let text = if result.is_null() {
        String::new()
    } else {
        CStr::from_ptr(result).to_string_lossy().into_owned()
    };
    (*interp).set_result_str(&text);
    if !result.is_null() {
        let fp = free_proc.map_or(0usize, |f| f as usize);
        if fp == TCL_DYNAMIC {
            Tcl_Free(result as *mut c_void);
        } else if fp != TCL_STATIC && fp != TCL_VOLATILE {
            if let Some(f) = free_proc {
                f(result as *mut c_void);
            }
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetStringResult(interp: *mut TclInterp) -> *const c_char {
    let obj = Tcl_GetObjResult(interp);
    if obj.is_null() {
        return b"\0".as_ptr() as *const c_char;
    }
    Tcl_GetStringFromObj(obj, ptr::null_mut()) as *const c_char
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_ResetResult(interp: *mut TclInterp) {
    if let Some(t) = tcl_interp_from_ptr(interp) {
        t.set_result_str("");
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
        None => set_error(interp, &format!("expected floating-point number but got \"{s}\"")),
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetBooleanFromObj(
    interp: *mut TclInterp,
    obj: *mut TclObj,
    out: *mut c_int,
) -> c_int {
    if out.is_null() {
        return set_error(interp, "Tcl_GetBooleanFromObj: null output pointer");
    }
    let s = obj_string(obj);
    match parse_bool(&s) {
        Some(v) => {
            *out = c_int::from(v);
            TCL_OK
        }
        None => set_error(interp, &format!("expected boolean value but got \"{s}\"")),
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

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetBoolean(
    interp: *mut TclInterp,
    src: *const c_char,
    out: *mut c_int,
) -> c_int {
    if src.is_null() {
        return set_error(interp, "Tcl_GetBoolean: null string");
    }
    let obj = new_obj_from_bytes(CStr::from_ptr(src).to_bytes());
    Tcl_IncrRefCount(obj);
    let ret = Tcl_GetBooleanFromObj(interp, obj, out);
    Tcl_DecrRefCount(obj);
    ret
}

// ---------------------------------------------------------------------------
// List object helpers
// ---------------------------------------------------------------------------

unsafe fn list_values(obj: *mut TclObj) -> Option<Vec<Value>> {
    Value::from_str(&obj_string(obj)).as_list()
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_NewListObj(
    objc: TclSize,
    objv: *const *mut TclObj,
) -> *mut TclObj {
    let mut vals = Vec::new();
    if objc > 0 && !objv.is_null() {
        for i in 0..objc as usize {
            let item = *objv.add(i);
            vals.push(if item.is_null() {
                Value::empty()
            } else {
                obj_to_value(item)
            });
        }
    }
    let list = Value::from_list(&vals);
    new_obj_from_str(list.as_str())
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
    match list_values(list_ptr) {
        Some(vals) => {
            *length_ptr = vals.len() as TclSize;
            TCL_OK
        }
        None => set_error(
            interp,
            &format!("expected list but got \"{}\"", obj_string(list_ptr)),
        ),
    }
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
    let Some(vals) = list_values(list_ptr) else {
        return set_error(
            interp,
            &format!("expected list but got \"{}\"", obj_string(list_ptr)),
        );
    };
    let t = &mut *interp;
    let mut elems: Vec<*mut TclObj> = Vec::with_capacity(vals.len());
    for v in &vals {
        let o = value_to_new_obj(v);
        if !o.is_null() {
            (*o).ref_count = 1;
            t.scratch_objs.push(o);
        }
        elems.push(o);
    }
    let bytes = elems.len() * std::mem::size_of::<*mut TclObj>();
    let arr = if elems.is_empty() {
        ptr::null_mut()
    } else {
        let p = alloc_bytes(bytes) as *mut *mut TclObj;
        for (i, o) in elems.iter().enumerate() {
            p.add(i).write(*o);
        }
        t.scratch_arrays.push(p);
        p
    };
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
    let mut vals = match list_values(list_ptr) {
        Some(v) => v,
        None => {
            return set_error(
                interp,
                &format!("expected list but got \"{}\"", obj_string(list_ptr)),
            )
        }
    };
    vals.push(if elem_ptr.is_null() {
        Value::empty()
    } else {
        obj_to_value(elem_ptr)
    });
    let list = Value::from_list(&vals);
    set_obj_string(list_ptr, list.as_str());
    TCL_OK
}

// ---------------------------------------------------------------------------
// Command registration / C callback trampoline
// ---------------------------------------------------------------------------

fn capi_command_trampoline(interp: &mut Interp, args: &[Value]) -> Result<Value, Error> {
    let key = interp as *mut Interp as usize;
    let tcl_ptr = INTERP_BY_INNER.with(|m| m.borrow().get(&key).copied());
    let Some(tcl_ptr) = tcl_ptr else {
        return Err(Error::Msg(
            "C API trampoline invoked for unregistered interpreter".to_string(),
        ));
    };
    let invoked = args.first().map(|v| v.as_str()).unwrap_or("");
    let entry = COMMANDS.with(|m| {
        let map = m.borrow();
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
        return Err(Error::Msg(format!(
            "invalid command name \"{invoked}\""
        )));
    };
    let Some(proc_fn) = entry.proc else {
        return Err(Error::Msg(format!(
            "C command \"{invoked}\" has a null callback"
        )));
    };
    unsafe {
        (*tcl_ptr).set_result_str("");
        let mut objs: Vec<*mut TclObj> = Vec::with_capacity(args.len());
        for a in args {
            let o = new_obj_from_str(a.as_str());
            (*o).ref_count = 1;
            objs.push(o);
        }
        let ret = proc_fn(
            entry.client_data,
            tcl_ptr,
            objs.len() as c_int,
            objs.as_ptr() as *const *mut TclObj,
        );
        let result_obj = (*tcl_ptr).result;
        let result_value = obj_to_value(result_obj);
        for o in objs {
            Tcl_DecrRefCount(o);
        }
        if ret == TCL_OK {
            Ok(result_value)
        } else {
            let msg = result_value.as_str().to_string();
            Err(Error::Msg(if msg.is_empty() {
                "error".to_string()
            } else {
                msg
            }))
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
    let name = CStr::from_ptr(cmd_name).to_string_lossy().into_owned();
    let key = inner_key(interp);
    let old = COMMANDS.with(|m| {
        let mut map = m.borrow_mut();
        let cmds = map.entry(key).or_default();
        cmds.insert(
            name.clone(),
            CCommandEntry {
                proc: proc_fn,
                client_data,
                delete_proc,
            },
        )
    });
    if let Some(old) = old {
        if let Some(del) = old.delete_proc {
            del(old.client_data);
        }
    }
    (*interp)
        .interp
        .register_command(&name, capi_command_trampoline);
    interp as *mut c_void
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
    let key = inner_key(interp);
    let entry = COMMANDS.with(|m| {
        m.borrow_mut()
            .get_mut(&key)
            .and_then(|cmds| cmds.remove(&name))
    });
    let Some(entry) = entry else {
        return -1;
    };
    let _ = (*interp).interp.delete_command(&name);
    if let Some(del) = entry.delete_proc {
        del(entry.client_data);
    }
    0
}

// ---------------------------------------------------------------------------
// Variables
// ---------------------------------------------------------------------------

unsafe fn cstr_opt(p: *const c_char) -> Option<String> {
    if p.is_null() {
        None
    } else {
        Some(CStr::from_ptr(p).to_string_lossy().into_owned())
    }
}

unsafe fn var_name(part1: *const c_char, part2: *const c_char) -> Option<String> {
    let p1 = cstr_opt(part1)?;
    Some(match cstr_opt(part2) {
        Some(p2) => format!("{p1}({p2})"),
        None => p1,
    })
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetVar2Ex(
    interp: *mut TclInterp,
    part1: *const c_char,
    part2: *const c_char,
    _flags: c_int,
) -> *mut TclObj {
    let Some(t) = tcl_interp_from_ptr(interp) else {
        return ptr::null_mut();
    };
    let Some(name) = var_name(part1, part2) else {
        return ptr::null_mut();
    };
    match t.interp.get_var(&name) {
        Ok(v) => {
            let obj = value_to_new_obj(v);
            if !obj.is_null() {
                (*obj).ref_count = 1;
                t.scratch_objs.push(obj);
            }
            obj
        }
        Err(e) => {
            t.set_result_str(&e.to_string());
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
    _flags: c_int,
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
    let val = obj_to_value(new_value);
    match t.interp.set_var(&name, val) {
        Ok(_) => new_value,
        Err(e) => {
            t.set_result_str(&e.to_string());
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
    let Some(t) = tcl_interp_from_ptr(interp) else {
        return ptr::null();
    };
    let val = match cstr_opt(new_value) {
        Some(s) => s,
        None => String::new(),
    };
    let obj = new_obj_from_str(&val);
    (*obj).ref_count = 1;
    let ret = Tcl_SetVar2Ex(interp, part1, part2, obj, flags);
    if ret.is_null() {
        Tcl_DecrRefCount(obj);
        ptr::null()
    } else {
        t.scratch_objs.push(obj);
        Tcl_GetStringFromObj(obj, ptr::null_mut()) as *const c_char
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetVar(
    interp: *mut TclInterp,
    var_name_c: *const c_char,
    flags: c_int,
) -> *const c_char {
    Tcl_GetVar2(interp, var_name_c, ptr::null(), flags)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_SetVar(
    interp: *mut TclInterp,
    var_name_c: *const c_char,
    new_value: *const c_char,
    flags: c_int,
) -> *const c_char {
    Tcl_SetVar2(interp, var_name_c, ptr::null(), new_value, flags)
}

// ---------------------------------------------------------------------------
// ObjType registry and stub init
// ---------------------------------------------------------------------------

#[no_mangle]
pub unsafe extern "C" fn Tcl_RegisterObjType(type_ptr: *const TclObjType) {
    if type_ptr.is_null() {
        return;
    }
    OBJ_TYPES.with(|v| {
        let mut v = v.borrow_mut();
        if !v.contains(&type_ptr) {
            v.push(type_ptr);
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetObjType(type_name: *const c_char) -> *const TclObjType {
    if type_name.is_null() {
        return ptr::null();
    }
    let needle = CStr::from_ptr(type_name).to_bytes();
    OBJ_TYPES.with(|v| {
        for &tp in v.borrow().iter() {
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

#[allow(non_snake_case)]
mod stubs_impl {
    use super::*;
    use std::sync::OnceLock;
    use crate::stubs_generated::{empty_stubs, fill_implemented, TclStubs, TCL_STUB_MAGIC};

    static STUBS: OnceLock<usize> = OnceLock::new();

    pub fn table() -> *const TclStubs {
        let p = *STUBS.get_or_init(|| {
            let mut s = empty_stubs();
            fill_implemented(&mut s);
            Box::into_raw(Box::new(s)) as usize
        });
        p as *const TclStubs
    }

    pub unsafe fn init_stubs(magic: c_int) -> bool {
        if magic != TCL_STUB_MAGIC {
            return false;
        }
        tclStubsPtr = table();
        true
    }

}

#[no_mangle]
pub static mut tclStubsPtr: *const stubs_generated::TclStubs = ptr::null();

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
pub unsafe extern "C" fn Tcl_DbCkfree(
    ptr: *mut c_void,
    _file: *const c_char,
    _line: c_int,
) {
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
pub unsafe extern "C" fn Tcl_DbDecrRefCount(
    obj: *mut TclObj,
    _file: *const c_char,
    _line: c_int,
) {
    Tcl_DecrRefCount(obj);
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DbIncrRefCount(
    obj: *mut TclObj,
    _file: *const c_char,
    _line: c_int,
) {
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
pub unsafe extern "C" fn Tcl_AppendToObj(
    obj: *mut TclObj,
    bytes: *const c_char,
    length: TclSize,
) {
    if obj.is_null() || bytes.is_null() {
        return;
    }
    let extra = if length < 0 {
        CStr::from_ptr(bytes).to_bytes()
    } else {
        std::slice::from_raw_parts(bytes as *const u8, length as usize)
    };
    let mut cur = obj_string(obj).into_bytes();
    cur.extend_from_slice(extra);
    let s = String::from_utf8_lossy(&cur).into_owned();
    set_obj_string(obj, &s);
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_ConcatObj(
    objc: TclSize,
    objv: *const *mut TclObj,
) -> *mut TclObj {
    let mut vals: Vec<Value> = Vec::new();
    if objc > 0 && !objv.is_null() {
        for i in 0..objc as usize {
            let o = *objv.add(i);
            if o.is_null() {
                continue;
            }
            let s = obj_string(o);
            if let Some(items) = Value::from_str(&s).as_list() {
                vals.extend(items);
            } else {
                vals.push(Value::from_str(&s));
            }
        }
    }
    let list = Value::from_list(&vals);
    new_obj_from_str(list.as_str())
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_SetStringObj(
    obj: *mut TclObj,
    bytes: *const c_char,
    length: TclSize,
) {
    if obj.is_null() {
        return;
    }
    if bytes.is_null() {
        set_obj_string(obj, "");
        return;
    }
    let slice = if length < 0 {
        CStr::from_ptr(bytes).to_bytes()
    } else {
        std::slice::from_raw_parts(bytes as *const u8, length as usize)
    };
    let s = String::from_utf8_lossy(slice).into_owned();
    set_obj_string(obj, &s);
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
pub unsafe extern "C" fn Tcl_SetListObj(
    obj: *mut TclObj,
    objc: TclSize,
    objv: *const *mut TclObj,
) {
    if obj.is_null() {
        return;
    }
    let tmp = Tcl_NewListObj(objc, objv);
    let s = obj_string(tmp);
    Tcl_DecrRefCount(tmp);
    set_obj_string(obj, &s);
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_SetObjLength(obj: *mut TclObj, length: TclSize) {
    if obj.is_null() || length < 0 {
        return;
    }
    ensure_bytes(obj);
    let n = length as usize;
    let old = obj_string(obj).into_bytes();
    let mut buf = vec![0u8; n];
    let copy_n = old.len().min(n);
    buf[..copy_n].copy_from_slice(&old[..copy_n]);
    let s = String::from_utf8_lossy(&buf).into_owned();
    set_obj_string(obj, &s);
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_ListObjAppendList(
    interp: *mut TclInterp,
    list_ptr: *mut TclObj,
    elem_list: *mut TclObj,
) -> c_int {
    let Some(mut base) = list_values(list_ptr) else {
        return set_error(interp, "expected list for Tcl_ListObjAppendList");
    };
    let Some(extra) = list_values(elem_list) else {
        return set_error(interp, "expected list for Tcl_ListObjAppendList element");
    };
    base.extend(extra);
    let list = Value::from_list(&base);
    set_obj_string(list_ptr, list.as_str());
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
    let Some(vals) = list_values(list_ptr) else {
        return set_error(interp, "expected list for Tcl_ListObjIndex");
    };
    if index < 0 || index as usize >= vals.len() {
        *out = ptr::null_mut();
        return TCL_OK;
    }
    let o = value_to_new_obj(&vals[index as usize]);
    if !o.is_null() {
        (*o).ref_count = 1;
        if let Some(t) = tcl_interp_from_ptr(interp) {
            t.scratch_objs.push(o);
        } else {
            Tcl_DecrRefCount(o);
            *out = ptr::null_mut();
            return TCL_OK;
        }
    }
    *out = o;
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
    let Some(mut vals) = list_values(list_ptr) else {
        return set_error(interp, "expected list for Tcl_ListObjReplace");
    };
    let len = vals.len() as TclSize;
    let f = first.clamp(0, len) as usize;
    let c = count.max(0).min(len - first.clamp(0, len)) as usize;
    let mut repl: Vec<Value> = Vec::new();
    if objc > 0 && !objv.is_null() {
        for i in 0..objc as usize {
            let o = *objv.add(i);
            repl.push(if o.is_null() {
                Value::empty()
            } else {
                obj_to_value(o)
            });
        }
    }
    vals.splice(f..f + c, repl);
    let list = Value::from_list(&vals);
    set_obj_string(list_ptr, list.as_str());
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
    let bytes = script.as_str().as_bytes();
    let c = CString::new(bytes).unwrap_or_default();
    Tcl_EvalEx(interp, c.as_ptr(), bytes.len() as TclSize, flags)
}

#[no_mangle]
pub unsafe extern "C" fn legacy_get_string_from_obj(
    obj: *mut TclObj,
    length_ptr: *mut c_void,
) -> *mut c_char {
    let mut len: TclSize = 0;
    let p = Tcl_GetStringFromObj(obj, &mut len);
    if !length_ptr.is_null() {
        *(length_ptr as *mut c_int) = len as c_int;
    }
    p
}

#[no_mangle]
pub unsafe extern "C" fn legacy_list_obj_get_elements(
    interp: *mut TclInterp,
    list_ptr: *mut TclObj,
    objc_ptr: *mut c_void,
    objv_ptr: *mut *mut *mut TclObj,
) -> c_int {
    let mut n: TclSize = 0;
    let rc = Tcl_ListObjGetElements(interp, list_ptr, &mut n, objv_ptr);
    if rc == TCL_OK && !objc_ptr.is_null() {
        *(objc_ptr as *mut c_int) = n as c_int;
    }
    rc
}

#[no_mangle]
pub unsafe extern "C" fn legacy_list_obj_length(
    interp: *mut TclInterp,
    list_ptr: *mut TclObj,
    length_ptr: *mut c_void,
) -> c_int {
    let mut n: TclSize = 0;
    let rc = Tcl_ListObjLength(interp, list_ptr, &mut n);
    if rc == TCL_OK && !length_ptr.is_null() {
        *(length_ptr as *mut c_int) = n as c_int;
    }
    rc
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
            assert!(Tcl_InitStubs(
                interp,
                b"9.1\0".as_ptr() as *const c_char,
                0,
                crate::stubs_generated::TCL_STUB_MAGIC
            )
            .is_null() == false);
            let table = tclStubsPtr;
            assert!(!table.is_null());
            let stubs = &*table;
            assert_eq!(stubs.magic, stubs_generated::TCL_STUB_MAGIC);
            assert_eq!(stubs.hooks, ptr::null());
            let non_null = stubs.slots.iter().filter(|p| !p.is_null()).count();
            assert!(non_null >= 60, "populated slots={non_null}");
            for slot in [3usize, 4, 5, 55, 56, 96, 235, 291, 306, 317, 651, 661, 662] {
                assert!(!stubs.slots[slot].is_null(), "slot {slot} empty");
            }
            assert!(Tcl_InitStubs(
                interp,
                b"9.1\0".as_ptr() as *const c_char,
                0,
                0x1234
            )
            .is_null());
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
}
