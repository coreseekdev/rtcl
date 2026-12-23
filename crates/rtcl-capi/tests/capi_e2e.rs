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
    cstr(get_string(Tcl_GetObjResult(interp)))
}

unsafe fn get_string(obj: *mut TclObj) -> *mut c_char {
    Tcl_GetStringFromObj(obj, ptr::null_mut())
}

unsafe fn eval_script(interp: *mut TclInterp, script: *const c_char) -> c_int {
    Tcl_EvalEx(interp, script, -1, 0)
}

#[test]
fn eval_and_result_roundtrip() {
    unsafe {
        let interp = Tcl_CreateInterp();
        assert!(!interp.is_null());
        assert_eq!(
            eval_script(interp, b"set x 40\0".as_ptr() as *const c_char),
            TCL_OK
        );
        assert_eq!(result_string(interp), "40");
        assert_eq!(
            eval_script(interp, b"expr {$x + 2}\0".as_ptr() as *const c_char),
            TCL_OK
        );
        assert_eq!(result_string(interp), "42");
        let ro = Tcl_GetObjResult(interp);
        let mut n: c_int = 0;
        assert_eq!(Tcl_GetIntFromObj(interp, ro, &mut n), TCL_OK);
        assert_eq!(n, 42);

        let bad = CString::new("set 1 2 3").unwrap();
        assert_eq!(eval_script(interp, bad.as_ptr()), TCL_ERROR);
        assert!(!result_string(interp).is_empty());
        Tcl_DeleteInterp(interp);
    }
}

#[test]
fn variables_and_lists() {
    unsafe {
        let interp = Tcl_CreateInterp();
        let ok = Tcl_SetVar2(
            interp,
            b"v\0".as_ptr() as *const c_char,
            ptr::null(),
            b"hello\0".as_ptr() as *const c_char,
            0,
        );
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
        Tcl_IncrRefCount(a);
        Tcl_IncrRefCount(b);
        assert_eq!(Tcl_ListObjAppendElement(interp, list, a), TCL_OK);
        assert_eq!(Tcl_ListObjAppendElement(interp, list, b), TCL_OK);
        Tcl_DecrRefCount(a);
        Tcl_DecrRefCount(b);
        let mut count: TclSize = 0;
        assert_eq!(Tcl_ListObjLength(interp, list, &mut count), TCL_OK);
        assert_eq!(count, 2);
        let mut c2: TclSize = 0;
        let mut elems: *mut *mut TclObj = ptr::null_mut();
        assert_eq!(
            Tcl_ListObjGetElements(interp, list, &mut c2, &mut elems),
            TCL_OK
        );
        assert_eq!(c2, 2);
        assert_eq!(
            cstr(Tcl_GetStringFromObj(*elems.add(0), ptr::null_mut())),
            "alpha"
        );
        assert_eq!(
            cstr(Tcl_GetStringFromObj(*elems.add(1), ptr::null_mut())),
            "beta gamma"
        );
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
        Tcl_SetObjResult(
            interp,
            Tcl_NewStringObj(
                br#"wrong # args: should be "csum a b""#.as_ptr() as *mut c_char,
                -1,
            ),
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
    let out = Tcl_NewWideIntObj((a + b) as TclWideInt);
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
        assert_eq!(
            eval_script(interp, b"csum 20 22\0".as_ptr() as *const c_char),
            TCL_OK
        );
        assert_eq!(result_string(interp), "42");
        assert_eq!(
            eval_script(interp, b"clist a {b c} d\0".as_ptr() as *const c_char),
            TCL_OK
        );
        assert_eq!(result_string(interp), "a {b c} d");
        assert_eq!(
            Tcl_DeleteCommand(interp, b"csum\0".as_ptr() as *const c_char),
            0
        );
        assert_eq!(
            eval_script(interp, b"csum 1 2\0".as_ptr() as *const c_char),
            TCL_ERROR
        );
        Tcl_DeleteInterp(interp);
    }
}

#[test]
fn extended_generic_apis_match_tcl_91() {
    unsafe {
        let interp = Tcl_CreateInterp();
        let mut major = 0;
        let mut minor = 0;
        let mut patch = 0;
        let mut rel = 0;
        Tcl_GetVersion(&mut major, &mut minor, &mut patch, &mut rel);
        assert_eq!((major, minor, patch), (9, 1, 0));

        assert_eq!(
            Tcl_CommandComplete(b"set x 1\0".as_ptr() as *const c_char),
            1
        );
        assert_eq!(
            Tcl_CommandComplete(b"set x {\0".as_ptr() as *const c_char),
            0
        );

        let mut b = 1;
        assert_eq!(
            Tcl_ExprBoolean(interp, b"1 && 0\0".as_ptr() as *const c_char, &mut b),
            TCL_OK
        );
        assert_eq!(b, 0);
        let mut l: std::os::raw::c_long = 0;
        assert_eq!(
            Tcl_ExprLong(interp, b"6 * 7\0".as_ptr() as *const c_char, &mut l),
            TCL_OK
        );
        assert_eq!(l, 42);
        let mut d = 0.0f64;
        assert_eq!(
            Tcl_ExprDouble(interp, b"1.5 + 2.5\0".as_ptr() as *const c_char, &mut d),
            TCL_OK
        );
        assert_eq!(d, 4.0);
        assert_eq!(
            Tcl_ExprString(interp, b"\"hello\"\0".as_ptr() as *const c_char),
            TCL_OK
        );
        assert_eq!(result_string(interp), "hello");
        let expr_obj = Tcl_NewStringObj(b"2 + 3\0".as_ptr() as *const c_char, -1);
        let mut expr_out: *mut TclObj = ptr::null_mut();
        assert_eq!(Tcl_ExprObj(interp, expr_obj, &mut expr_out), TCL_OK);
        assert!(!expr_out.is_null());
        assert_eq!(cstr(get_string(expr_out)), "5");
        let mut eb = 0;
        assert_eq!(Tcl_ExprBooleanObj(interp, expr_obj, &mut eb), TCL_ERROR);

        let mut idx: TclSize = 0;
        let end = Tcl_NewStringObj(b"end\0".as_ptr() as *const c_char, -1);
        assert_eq!(Tcl_GetIntForIndex(interp, end, 9, &mut idx), TCL_OK);
        assert_eq!(idx, 9);
        let endm = Tcl_NewStringObj(b"end-2\0".as_ptr() as *const c_char, -1);
        assert_eq!(Tcl_GetIntForIndex(interp, endm, 9, &mut idx), TCL_OK);
        assert_eq!(idx, 7);
        let bad_idx = Tcl_NewStringObj(b"bogus\0".as_ptr() as *const c_char, -1);
        assert_eq!(Tcl_GetIntForIndex(interp, bad_idx, 9, &mut idx), TCL_ERROR);

        let dict = Tcl_NewStringObj(b"a 1 b 2\0".as_ptr() as *const c_char, -1);
        let mut dsize: TclSize = 0;
        assert_eq!(Tcl_DictObjSize(interp, dict, &mut dsize), TCL_OK);
        assert_eq!(dsize, 2);

        let uni = Tcl_NewStringObj("αβγ\0".as_bytes().as_ptr() as *const c_char, -1);
        assert_eq!(Tcl_GetCharLength(uni), 3);
        let range = Tcl_GetRange(uni, 1, 2);
        assert_eq!(cstr(get_string(range)), "βγ");

        let types = [TclObjType {
            name: b"slot-test\0".as_ptr() as *const c_char,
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
        }];
        let tp = &types[0] as *const TclObjType;
        Tcl_RegisterObjType(tp);
        assert_eq!(Tcl_GetObjType(b"slot-test\0".as_ptr() as *const c_char), tp);
        let o = Tcl_NewObj();
        Tcl_IncrRefCount(o);
        assert_eq!(Tcl_HasStringRep(o), 0);
        Tcl_StoreInternalRep(o, tp, ptr::null());
        assert!(std::ptr::eq(
            Tcl_FetchInternalRep(o, tp),
            &mut (*o).internal_rep
        ));
        assert_eq!(Tcl_HasStringRep(o), 0);
        let _ = get_string(o);
        assert_eq!(Tcl_HasStringRep(o), 1);
        Tcl_DecrRefCount(o);

        assert_eq!(
            Tcl_PkgProvideEx(
                interp,
                b"demo\0".as_ptr() as *const c_char,
                b"1.2\0".as_ptr() as *const c_char,
                ptr::null()
            ),
            TCL_OK
        );
        let mut cd: *mut c_void = ptr::null_mut();
        let ver = Tcl_PkgRequireEx(
            interp,
            b"demo\0".as_ptr() as *const c_char,
            b"1.2\0".as_ptr() as *const c_char,
            1,
            &mut cd as *mut *mut c_void as *mut c_void,
        );
        assert_eq!(cstr(ver), "1.2");
        assert!(Tcl_PkgRequireEx(
            interp,
            b"missing\0".as_ptr() as *const c_char,
            ptr::null(),
            0,
            ptr::null_mut()
        )
        .is_null());

        Tcl_DeleteInterp(interp);
    }
}

unsafe extern "C" fn c_legacy_sum(
    _client: *mut c_void,
    interp: *mut TclInterp,
    argc: c_int,
    argv: *const *const c_char,
) -> c_int {
    if argc != 3 {
        Tcl_SetObjResult(
            interp,
            Tcl_NewStringObj(
                b"wrong # args: should be \"lsum a b\"".as_ptr() as *mut c_char,
                -1,
            ),
        );
        return TCL_ERROR;
    }
    let mut total = 0i64;
    for i in 1..argc as usize {
        let s = CStr::from_ptr(*argv.add(i)).to_string_lossy();
        total += s.parse::<i64>().unwrap_or(0);
    }
    let text = CString::new(total.to_string()).unwrap();
    let out = Tcl_NewStringObj(text.as_ptr(), -1);
    Tcl_SetObjResult(interp, out);
    TCL_OK
}

#[test]
fn newly_added_tcl91_apis_work() {
    unsafe {
        let interp = Tcl_CreateInterp();

        // Bool conversion with Tcl 9.1 width flags.
        let no = Tcl_NewStringObj(b"no\0".as_ptr() as *const c_char, -1);
        let mut bi: c_int = 1;
        assert_eq!(
            Tcl_GetBoolFromObj(interp, no, 4, &mut bi as *mut c_int as *mut c_char),
            TCL_OK
        );
        assert_eq!(bi, 0);
        let mut bc: c_char = 1;
        let yes = Tcl_NewStringObj(b"yes\0".as_ptr() as *const c_char, -1);
        assert_eq!(Tcl_GetBoolFromObj(interp, yes, 0, &mut bc), TCL_OK);
        assert_eq!(bc, 1);
        let empty = Tcl_NewStringObj(b"\0".as_ptr() as *const c_char, 0);
        let mut bn: c_int = 0;
        assert_eq!(
            Tcl_GetBoolFromObj(interp, empty, 32 | 4, &mut bn as *mut c_int as *mut c_char),
            TCL_OK
        );
        assert_eq!(bn, -1);
        let mut bsrc: c_char = 0;
        assert_eq!(
            Tcl_GetBool(interp, b"yes\0".as_ptr() as *const c_char, 0, &mut bsrc),
            TCL_OK
        );
        assert_eq!(bsrc, 1);
        let mut bleg: c_int = 1;
        assert_eq!(
            Tcl_GetBoolFromObj(interp, no, 4, &mut bleg as *mut c_int as *mut c_char),
            TCL_OK
        );
        assert_eq!(bleg, 0);

        // Variadic append APIs.
        Tcl_SetVar2(
            interp,
            b"dummy\0".as_ptr() as *const c_char,
            ptr::null(),
            b"x\0".as_ptr() as *const c_char,
            0,
        );
        Tcl_ResetResult(interp);
        Tcl_AppendResult(
            interp,
            b"a\0".as_ptr() as *const c_char,
            b"b\0".as_ptr() as *const c_char,
            b"c\0".as_ptr() as *const c_char,
            ptr::null::<c_char>(),
        );
        assert_eq!(result_string(interp), "abc");
        let o = Tcl_NewStringObj(b"x\0".as_ptr() as *const c_char, -1);
        Tcl_AppendStringsToObj(
            o,
            b"-\0".as_ptr() as *const c_char,
            b"y\0".as_ptr() as *const c_char,
            ptr::null::<c_char>(),
        );
        let extra = Tcl_NewStringObj(b"z\0".as_ptr() as *const c_char, -1);
        Tcl_AppendObjToObj(o, extra);
        assert_eq!(cstr(get_string(o)), "x-yz");

        // Wide int object setters.
        let wi = Tcl_NewObj();
        Tcl_SetWideIntObj(wi, 9_000_000_000i64);
        assert_eq!(cstr(get_string(wi)), "9000000000");
        let wi2 = Tcl_DbNewWideIntObj(-1234567890123i64, ptr::null(), 0);
        assert_eq!(cstr(get_string(wi2)), "-1234567890123");

        // Tcl_ObjGetVar2 / Tcl_ObjSetVar2 / Tcl_UnsetVar2.
        let p1 = Tcl_NewStringObj(b"ov\0".as_ptr() as *const c_char, -1);
        let val = Tcl_NewStringObj(b"42\0".as_ptr() as *const c_char, -1);
        let set = Tcl_ObjSetVar2(interp, p1, ptr::null_mut(), val, 0);
        assert!(!set.is_null());
        let got = Tcl_ObjGetVar2(interp, p1, ptr::null_mut(), 0);
        assert!(!got.is_null());
        assert_eq!(cstr(get_string(got)), "42");
        assert_eq!(
            Tcl_UnsetVar2(interp, b"ov\0".as_ptr() as *const c_char, ptr::null(), 0),
            TCL_OK
        );
        assert!(Tcl_ObjGetVar2(interp, p1, ptr::null_mut(), 0).is_null());

        // Dict object get/put/remove.
        let dict = Tcl_NewStringObj(b"a 1 b 2\0".as_ptr() as *const c_char, -1);
        let key_b = Tcl_NewStringObj(b"b\0".as_ptr() as *const c_char, -1);
        let mut dv: *mut TclObj = ptr::null_mut();
        assert_eq!(Tcl_DictObjGet(interp, dict, key_b, &mut dv), TCL_OK);
        assert_eq!(cstr(get_string(dv)), "2");
        let key_c = Tcl_NewStringObj(b"c\0".as_ptr() as *const c_char, -1);
        let val_3 = Tcl_NewStringObj(b"3\0".as_ptr() as *const c_char, -1);
        assert_eq!(Tcl_DictObjPut(interp, dict, key_c, val_3), TCL_OK);
        let mut dsize: TclSize = 0;
        assert_eq!(Tcl_DictObjSize(interp, dict, &mut dsize), TCL_OK);
        assert_eq!(dsize, 3);
        let val_9 = Tcl_NewStringObj(b"9\0".as_ptr() as *const c_char, -1);
        assert_eq!(Tcl_DictObjPut(interp, dict, key_b, val_9), TCL_OK);
        assert_eq!(Tcl_DictObjGet(interp, dict, key_b, &mut dv), TCL_OK);
        assert_eq!(cstr(get_string(dv)), "9");
        let key_a = Tcl_NewStringObj(b"a\0".as_ptr() as *const c_char, -1);
        assert_eq!(Tcl_DictObjRemove(interp, dict, key_a), TCL_OK);
        assert_eq!(Tcl_DictObjSize(interp, dict, &mut dsize), TCL_OK);
        assert_eq!(dsize, 2);
        assert_eq!(Tcl_DictObjGet(interp, dict, key_a, &mut dv), TCL_OK);
        assert!(dv.is_null());

        // Legacy Tcl_CmdProc command.
        assert!(!Tcl_CreateCommand(
            interp,
            b"lsum\0".as_ptr() as *const c_char,
            Some(c_legacy_sum),
            ptr::null_mut(),
            None
        )
        .is_null());
        assert_eq!(
            eval_script(interp, b"lsum 19 23\0".as_ptr() as *const c_char),
            TCL_OK
        );
        assert_eq!(result_string(interp), "42");

        Tcl_DeleteInterp(interp);
    }
}

#[test]
fn dstring_list_string_index_utf_apis_work() {
    unsafe {
        let interp = Tcl_CreateInterp();

        // Tcl_DString operations.
        let mut ds: TclDString = std::mem::zeroed();
        Tcl_DStringInit(&mut ds);
        assert_eq!(cstr(ds.string), "");
        let p = Tcl_DStringAppend(&mut ds, b"abc\0".as_ptr() as *const c_char, 3);
        assert_eq!(cstr(p), "abc");
        Tcl_DStringAppend(&mut ds, b"def\0".as_ptr() as *const c_char, -1);
        assert_eq!(ds.length, 6);
        assert_eq!(cstr(ds.string), "abcdef");
        Tcl_DStringAppendElement(&mut ds, b"c d\0".as_ptr() as *const c_char);
        assert_eq!(cstr(ds.string), "abcdef {c d}");
        Tcl_DStringSetLength(&mut ds, 3);
        assert_eq!(cstr(ds.string), "abc");
        Tcl_DStringResult(interp, &mut ds);
        assert_eq!(result_string(interp), "abc");
        assert_eq!(ds.length, 0);
        assert_eq!(cstr(ds.string), "");
        Tcl_DStringFree(&mut ds);

        Tcl_ResetResult(interp);
        Tcl_AppendResult(
            interp,
            b"xyz\0".as_ptr() as *const c_char,
            ptr::null::<c_char>(),
        );
        Tcl_DStringGetResult(interp, &mut ds);
        assert_eq!(cstr(ds.string), "xyz");
        assert_eq!(result_string(interp), "");
        Tcl_DStringFree(&mut ds);

        // Tcl_SplitList / Tcl_Merge.
        let mut argc: TclSize = 0;
        let mut argv: *const *const c_char = ptr::null();
        assert_eq!(
            Tcl_SplitList(
                interp,
                b"a {b c} d\0".as_ptr() as *const c_char,
                &mut argc,
                &mut argv
            ),
            TCL_OK
        );
        assert_eq!(argc, 3);
        assert_eq!(cstr(*argv.add(0)), "a");
        assert_eq!(cstr(*argv.add(1)), "b c");
        assert_eq!(cstr(*argv.add(2)), "d");
        let merged = Tcl_Merge(argc, argv);
        assert_eq!(cstr(merged), "a {b c} d");
        Tcl_Free(merged as *mut c_void);
        Tcl_Free(argv as *mut c_void);

        // Tcl_StringCaseMatch.
        assert_eq!(
            Tcl_StringCaseMatch(
                b"Hello World\0".as_ptr() as *const c_char,
                b"h*Wor?d\0".as_ptr() as *const c_char,
                1
            ),
            1
        );
        assert_eq!(
            Tcl_StringCaseMatch(
                b"Hello World\0".as_ptr() as *const c_char,
                b"h*Wor?d\0".as_ptr() as *const c_char,
                0
            ),
            0
        );
        assert_eq!(
            Tcl_StringCaseMatch(
                b"abc\0".as_ptr() as *const c_char,
                b"[a-c]??\0".as_ptr() as *const c_char,
                0
            ),
            1
        );
        assert_eq!(
            Tcl_StringCaseMatch(
                b"xyz\0".as_ptr() as *const c_char,
                b"[^a-c]??\0".as_ptr() as *const c_char,
                0
            ),
            1
        );

        // Tcl_GetIndexFromObjStruct (int / uint8 / NULL_OK / error).
        let table = [
            b"alpha\0".as_ptr() as *const c_char,
            b"beta\0".as_ptr() as *const c_char,
            b"gamma\0".as_ptr() as *const c_char,
            ptr::null::<c_char>(),
        ];
        let off = std::mem::size_of::<*const c_char>() as TclSize;
        let obj_bet = Tcl_NewStringObj(b"bet\0".as_ptr() as *const c_char, -1);
        let mut idx: c_int = -1;
        assert_eq!(
            Tcl_GetIndexFromObjStruct(
                interp,
                obj_bet,
                table.as_ptr() as *const c_void,
                off,
                b"option\0".as_ptr() as *const c_char,
                8,
                &mut idx as *mut c_int as *mut c_void
            ),
            TCL_OK
        );
        assert_eq!(idx, 1);
        let obj_g = Tcl_NewStringObj(b"gamma\0".as_ptr() as *const c_char, -1);
        let mut idx8: u8 = 0;
        assert_eq!(
            Tcl_GetIndexFromObjStruct(
                interp,
                obj_g,
                table.as_ptr() as *const c_void,
                off,
                b"option\0".as_ptr() as *const c_char,
                2,
                &mut idx8 as *mut u8 as *mut c_void
            ),
            TCL_OK
        );
        assert_eq!(idx8, 2);
        let obj_empty = Tcl_NewStringObj(b"\0".as_ptr() as *const c_char, 0);
        let mut idx_null: c_int = 0;
        assert_eq!(
            Tcl_GetIndexFromObjStruct(
                interp,
                obj_empty,
                table.as_ptr() as *const c_void,
                off,
                b"option\0".as_ptr() as *const c_char,
                32 | 8,
                &mut idx_null as *mut c_int as *mut c_void
            ),
            TCL_OK
        );
        assert_eq!(idx_null, -1);
        let obj_bad = Tcl_NewStringObj(b"nope\0".as_ptr() as *const c_char, -1);
        assert_eq!(
            Tcl_GetIndexFromObjStruct(
                interp,
                obj_bad,
                table.as_ptr() as *const c_void,
                off,
                b"option\0".as_ptr() as *const c_char,
                8,
                &mut idx as *mut c_int as *mut c_void
            ),
            TCL_ERROR
        );
        assert!(result_string(interp).contains("bad option \"nope\""));

        // Dict / empty / bytes / chars.
        let d = Tcl_NewDictObj();
        assert_eq!(Tcl_IsEmpty(d), 1);
        Tcl_AppendToObj(d, b"a 1\0".as_ptr() as *const c_char, -1);
        assert_eq!(Tcl_IsEmpty(d), 0);
        let mut nbytes: TclSize = 0;
        let bytes = Tcl_GetBytesFromObj(interp, d, &mut nbytes);
        assert!(!bytes.is_null());
        assert_eq!(nbytes, 3);
        assert_eq!(&std::slice::from_raw_parts(bytes, 3), b"a 1");

        let uni = Tcl_NewStringObj("αβγ\0".as_bytes().as_ptr() as *const c_char, -1);
        assert_eq!(Tcl_GetUniChar(uni, 1), 'β' as c_int);
        let mut cp: c_int = 0;
        let consumed = Tcl_UtfToUniChar("βx\0".as_bytes().as_ptr() as *const c_char, &mut cp);
        assert_eq!(cp, 0x3b2);
        assert_eq!(consumed, 2);
        let mut buf = [0 as c_char; 4];
        assert_eq!(Tcl_UniCharToUtf(0x3b2, buf.as_mut_ptr()), 2);
        assert_eq!(
            &buf[..2].iter().map(|&c| c as u8).collect::<Vec<_>>(),
            "β".as_bytes()
        );
        assert_eq!(
            Tcl_NumUtfChars("αβγ\0".as_bytes().as_ptr() as *const c_char, -1),
            3
        );
        let at1 = Tcl_UtfAtIndex("αβγ\0".as_bytes().as_ptr() as *const c_char, 1);
        assert_eq!(cstr(at1), "βγ");

        Tcl_DeleteInterp(interp);
    }
}
