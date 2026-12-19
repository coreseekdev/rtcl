use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};
use std::ptr;

use rtcl_capi::*;

unsafe fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        CStr::from_ptr(p).to_string_lossy().into_owned()
    }
}

unsafe fn result_string(interp: *mut TclInterp) -> String {
    cstr(Tcl_GetStringResult(interp))
}

#[test]
fn eval_and_result_roundtrip() {
    unsafe {
        let interp = Tcl_CreateInterp();
        assert!(!interp.is_null());
        assert_eq!(Tcl_Eval(interp, b"set x 40\0".as_ptr() as *const c_char), TCL_OK);
        assert_eq!(result_string(interp), "40");
        assert_eq!(Tcl_Eval(interp, b"expr {$x + 2}\0".as_ptr() as *const c_char), TCL_OK);
        assert_eq!(result_string(interp), "42");
        let ro = Tcl_GetObjResult(interp);
        let mut n: c_int = 0;
        assert_eq!(Tcl_GetIntFromObj(interp, ro, &mut n), TCL_OK);
        assert_eq!(n, 42);

        let bad = CString::new("set 1 2 3").unwrap();
        assert_eq!(Tcl_Eval(interp, bad.as_ptr()), TCL_ERROR);
        assert!(!result_string(interp).is_empty());
        Tcl_DeleteInterp(interp);
    }
}

#[test]
fn variables_and_lists() {
    unsafe {
        let interp = Tcl_CreateInterp();
        let ok = Tcl_SetVar(interp, b"v\0".as_ptr() as *const c_char, b"hello\0".as_ptr() as *const c_char, 0);
        assert!(!ok.is_null());
        assert_eq!(cstr(ok), "hello");
        let obj = Tcl_GetVar2Ex(interp, b"v\0".as_ptr() as *const c_char, ptr::null(), 0);
        assert!(!obj.is_null());
        let mut len: TclSize = 0;
        let s = Tcl_GetStringFromObj(obj, &mut len);
        assert_eq!(cstr(s), "hello");
        assert_eq!(len, 5);

        let list = Tcl_NewListObj(0, ptr::null());
        Tcl_IncrRefCount(list);
        let a = Tcl_NewStringObj(b"alpha\0".as_ptr() as *const c_char, -1);
        let b = Tcl_NewStringObj(b"beta gamma\0".as_ptr() as *const c_char, -1);
        assert_eq!(Tcl_ListObjAppendElement(interp, list, a), TCL_OK);
        assert_eq!(Tcl_ListObjAppendElement(interp, list, b), TCL_OK);
        Tcl_DecrRefCount(a);
        Tcl_DecrRefCount(b);
        let mut count: TclSize = 0;
        assert_eq!(Tcl_ListObjLength(interp, list, &mut count), TCL_OK);
        assert_eq!(count, 2);
        let mut c2: TclSize = 0;
        let mut elems: *mut *mut TclObj = ptr::null_mut();
        assert_eq!(Tcl_ListObjGetElements(interp, list, &mut c2, &mut elems), TCL_OK);
        assert_eq!(c2, 2);
        assert_eq!(cstr(Tcl_GetStringFromObj(*elems.add(0), ptr::null_mut())), "alpha");
        assert_eq!(cstr(Tcl_GetStringFromObj(*elems.add(1), ptr::null_mut())), "beta gamma");
        Tcl_DecrRefCount(list);
        Tcl_DeleteInterp(interp);
    }
}

unsafe extern "C" fn c_sum(
    _client: *mut c_void,
    interp: *mut TclInterp,
    objc: c_int,
    objv: *const *mut TclObj,
) -> c_int {
    if objc != 3 {
        Tcl_SetResult(
            interp,
            br#"wrong # args: should be "csum a b""#.as_ptr() as *mut c_char,
            None,
        );
        return TCL_ERROR;
    }
    let mut a: c_int = 0;
    let mut b: c_int = 0;
    if Tcl_GetIntFromObj(interp, *objv.add(1), &mut a) != TCL_OK
        || Tcl_GetIntFromObj(interp, *objv.add(2), &mut b) != TCL_OK
    {
        return TCL_ERROR;
    }
    let out = Tcl_NewIntObj(a + b);
    Tcl_SetObjResult(interp, out);
    TCL_OK
}

unsafe extern "C" fn c_echo_list(
    _client: *mut c_void,
    interp: *mut TclInterp,
    objc: c_int,
    objv: *const *mut TclObj,
) -> c_int {
    let mut items: Vec<*mut TclObj> = Vec::new();
    for i in 1..objc as usize {
        let o = *objv.add(i);
        Tcl_IncrRefCount(o);
        items.push(o);
    }
    let list = Tcl_NewListObj(items.len() as TclSize, items.as_ptr());
    for o in items {
        Tcl_DecrRefCount(o);
    }
    Tcl_SetObjResult(interp, list);
    TCL_OK
}

#[test]
fn c_command_callbacks_and_client_lifetime() {
    unsafe {
        let interp = Tcl_CreateInterp();
        Tcl_CreateObjCommand(
            interp,
            b"csum\0".as_ptr() as *const c_char,
            Some(c_sum),
            ptr::null_mut(),
            None,
        );
        Tcl_CreateObjCommand(
            interp,
            b"clist\0".as_ptr() as *const c_char,
            Some(c_echo_list),
            ptr::null_mut(),
            None,
        );
        assert_eq!(Tcl_Eval(interp, b"csum 20 22\0".as_ptr() as *const c_char), TCL_OK);
        assert_eq!(result_string(interp), "42");
        assert_eq!(
            Tcl_Eval(interp, b"clist a {b c} d\0".as_ptr() as *const c_char),
            TCL_OK
        );
        assert_eq!(result_string(interp), "a {b c} d");
        assert_eq!(Tcl_DeleteCommand(interp, b"csum\0".as_ptr() as *const c_char), 0);
        assert_eq!(Tcl_Eval(interp, b"csum 1 2\0".as_ptr() as *const c_char), TCL_ERROR);
        Tcl_DeleteInterp(interp);
    }
}
