//! Tcl 9.1 error/result state and return-options C API.

use std::ffi::CStr;
use std::os::raw::{c_char, c_int, c_void};

use super::*;
use crate::stubs_generated::TclStubs;
use rtcl_core::error::ControlFlow;

impl TclInterp {
    pub(crate) fn reset_error_state(&mut self) {
        self.error_info = None;
        self.error_code = None;
        self.error_line = 0;
        self.return_code = 0;
        self.return_level = 0;
        self.return_options_extra.clear();
    }

    pub(crate) fn record_error_state(&mut self, err: &Error) {
        let message = err.message_text();
        self.error_code = Some(err.tcl_error_code());
        let (info, line) = match err {
            Error::ControlFlow {
                error_info: Some(info),
                error_code: _,
                ..
            } => (info.to_string(), self.error_line.max(1)),
            Error::Syntax { line, .. } => (message.clone(), (*line).max(1) as c_int),
            _ => (message.clone(), self.error_line.max(1)),
        };
        self.error_info = Some(info);
        self.error_line = line;
        if let Error::ControlFlow {
            error_code: Some(code),
            ..
        } = err
        {
            self.error_code = Some(code.to_string());
        }
        self.return_code = err.return_code();
        self.return_level = match err {
            Error::ControlFlow {
                kind: ControlFlow::Return,
                level,
                ..
            } => *level,
            _ => 0,
        };
    }

    pub(crate) fn record_control_state(&mut self, err: &Error) {
        self.return_code = err.return_code();
        self.return_level = match err {
            Error::ControlFlow {
                kind: ControlFlow::Return,
                level,
                ..
            } => *level,
            _ => 0,
        };
    }

    pub(crate) fn set_return_option_extra(&mut self, key: &str, value: Value) {
        if let Some(slot) = self
            .return_options_extra
            .iter_mut()
            .find(|(k, _)| k.as_str() == key)
        {
            slot.1 = value;
        } else {
            self.return_options_extra.push((key.to_string(), value));
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_SetErrorCode(interp: *mut TclInterp, mut args: ...) {
    let Some(t) = tcl_interp_from_ptr(interp) else {
        return;
    };
    let mut items: Vec<Value> = Vec::new();
    loop {
        let p: *const c_char = args.next_arg();
        if p.is_null() {
            break;
        }
        items.push(Value::from_str(&bytes_to_value_string(
            CStr::from_ptr(p).to_bytes(),
        )));
    }
    let list = Value::from_list(&items);
    t.error_code = Some(list.as_str().to_string());
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_SetObjErrorCode(interp: *mut TclInterp, error_obj: *mut TclObj) {
    let Some(t) = tcl_interp_from_ptr(interp) else {
        return;
    };
    t.error_code = Some(if error_obj.is_null() {
        String::new()
    } else {
        bytes_to_value_string(obj_bytes(error_obj))
    });
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_AppendObjToErrorInfo(interp: *mut TclInterp, obj: *mut TclObj) {
    let Some(t) = tcl_interp_from_ptr(interp) else {
        return;
    };
    if obj.is_null() {
        return;
    }
    let message = bytes_to_value_string(obj_bytes(obj));
    Tcl_IncrRefCount(obj);
    if t.error_info.is_none() {
        let current = if t.result.is_null() {
            String::new()
        } else {
            bytes_to_value_string(obj_bytes(t.result))
        };
        t.error_info = Some(current);
        if t.error_code.is_none() {
            t.error_code = Some("NONE".to_string());
        }
    }
    if !message.is_empty() {
        if let Some(info) = t.error_info.as_mut() {
            info.push_str(&message);
        }
    }
    Tcl_DecrRefCount(obj);
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetErrorLine(interp: *mut TclInterp) -> c_int {
    if interp.is_null() {
        return 0;
    }
    (*interp).error_line
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_SetErrorLine(interp: *mut TclInterp, line_num: c_int) {
    if !interp.is_null() {
        (*interp).error_line = line_num;
    }
}

fn return_options_value(t: &TclInterp, result: c_int) -> Value {
    let mut pairs: Vec<Value> = Vec::new();
    for (k, v) in &t.return_options_extra {
        pairs.push(Value::from_str(k));
        pairs.push(v.clone());
    }
    pairs.push(Value::from_str("-code"));
    pairs.push(Value::from_str(
        &if result == 2 { t.return_code } else { result }.to_string(),
    ));
    pairs.push(Value::from_str("-level"));
    pairs.push(Value::from_str(
        &if result == 2 { t.return_level } else { 0 }.to_string(),
    ));
    if result == TCL_ERROR {
        if let Some(info) = &t.error_info {
            pairs.push(Value::from_str("-errorinfo"));
            pairs.push(Value::from_str(info));
            pairs.push(Value::from_str("-errorline"));
            pairs.push(Value::from_str(&t.error_line.max(1).to_string()));
        }
        if let Some(code) = &t.error_code {
            pairs.push(Value::from_str("-errorcode"));
            pairs.push(Value::from_str(code));
        }
    }
    let pairs = canonical_dict_pairs(pairs);
    Value::from_list(&pairs)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetReturnOptions(
    interp: *mut TclInterp,
    result: c_int,
) -> *mut TclObj {
    let list = if interp.is_null() {
        let pairs = vec![
            Value::from_str("-code"),
            Value::from_str(&result.to_string()),
            Value::from_str("-level"),
            Value::from_str("0"),
        ];
        Value::from_list(&pairs)
    } else {
        return_options_value(&*interp, result)
    };
    new_obj_from_value_str(list.as_str())
}

fn parse_ret_int(v: &Value) -> Option<i32> {
    Value::from_str(v.as_str())
        .as_int()
        .and_then(|n| i32::try_from(n).ok())
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_SetReturnOptions(
    interp: *mut TclInterp,
    options: *mut TclObj,
) -> c_int {
    if interp.is_null() {
        return TCL_ERROR;
    }
    if options.is_null() {
        return set_error(interp, "Tcl_SetReturnOptions: null options");
    }
    let Some(raw) = list_values(options) else {
        return set_error(
            interp,
            &format!("expected dict but got \"{}\"", obj_string(options)),
        );
    };
    if raw.len() % 2 != 0 {
        return set_error(
            interp,
            &format!("expected dict but got \"{}\"", obj_string(options)),
        );
    }
    let vals = canonical_dict_pairs(raw);
    let t = &mut *interp;
    let mut code: Option<c_int> = None;
    let mut level: Option<c_int> = None;
    let mut new_error_info: Option<Option<String>> = None;
    let mut new_error_code: Option<Option<String>> = None;
    let mut new_error_line: Option<c_int> = None;
    let mut extras: Vec<(String, Value)> = Vec::new();
    for pair in vals.chunks(2) {
        let key = pair[0].as_str().to_string();
        let val = pair[1].clone();
        match key.as_str() {
            "-code" => match parse_ret_int(&val) {
                Some(c) => code = Some(c),
                None => {
                    return set_error(
                        interp,
                        &format!("bad -code value \"{}\": expected integer", val.as_str()),
                    )
                }
            },
            "-level" => match parse_ret_int(&val) {
                Some(l) if l >= 0 => level = Some(l),
                Some(l) => {
                    return set_error(
                        interp,
                        &format!("bad -level value \"{l}\": must be non-negative"),
                    )
                }
                None => {
                    return set_error(
                        interp,
                        &format!("bad -level value \"{}\": expected integer", val.as_str()),
                    )
                }
            },
            "-errorinfo" => new_error_info = Some(Some(val.as_str().to_string())),
            "-errorcode" => new_error_code = Some(Some(val.as_str().to_string())),
            "-errorline" => match parse_ret_int(&val) {
                Some(l) => new_error_line = Some(l),
                None => {
                    return set_error(
                        interp,
                        &format!(
                            "bad -errorline value \"{}\": expected integer",
                            val.as_str()
                        ),
                    )
                }
            },
            _ => extras.push((key, val)),
        }
    }
    let code = code.unwrap_or(TCL_OK);
    let level = level.unwrap_or(0);
    if let Some(info) = new_error_info {
        t.error_info = info;
    }
    if let Some(code_val) = new_error_code {
        t.error_code = code_val;
    }
    if let Some(line) = new_error_line {
        t.error_line = line;
    }
    for (key, val) in extras {
        t.set_return_option_extra(&key, val);
    }
    if code == TCL_ERROR {
        if t.error_info.is_none() {
            t.error_info = Some(if t.result.is_null() {
                String::new()
            } else {
                obj_string(t.result)
            });
        }
        if t.error_code.is_none() {
            t.error_code = Some("NONE".to_string());
        }
    }
    t.return_code = code;
    t.return_level = level;
    if level != 0 {
        TCL_RETURN
    } else {
        code
    }
}

pub fn fill_errors(s: &mut TclStubs) {
    let slots: &[(usize, *const c_void)] = &[
        (228, Tcl_SetErrorCode as *const () as *const c_void),
        (234, Tcl_SetObjErrorCode as *const () as *const c_void),
        (538, Tcl_SetReturnOptions as *const () as *const c_void),
        (539, Tcl_GetReturnOptions as *const () as *const c_void),
        (574, Tcl_AppendObjToErrorInfo as *const () as *const c_void),
        (605, Tcl_GetErrorLine as *const () as *const c_void),
        (606, Tcl_SetErrorLine as *const () as *const c_void),
    ];
    for &(idx, fp) in slots {
        s.slots[idx] = fp;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    unsafe fn init() -> *mut TclInterp {
        let interp = Tcl_CreateInterp();
        assert!(!Tcl_InitStubs(
            interp,
            b"9.1\0".as_ptr() as *const c_char,
            0,
            crate::stubs_generated::TCL_STUB_MAGIC,
        )
        .is_null());
        interp
    }

    unsafe fn opt(interp: *mut TclInterp, options: *mut TclObj, key: &str) -> Option<String> {
        let k = new_obj_from_str(key);
        Tcl_IncrRefCount(k);
        let mut out: *mut TclObj = ptr::null_mut();
        let rc = crate::Tcl_DictObjGet(interp, options, k, &mut out);
        Tcl_DecrRefCount(k);
        if rc != TCL_OK || out.is_null() {
            None
        } else {
            Some(obj_string(out))
        }
    }

    #[test]
    fn error_state_and_return_options_follow_tcl() {
        unsafe {
            let interp = init();
            assert_eq!(Tcl_GetErrorLine(interp), 0);
            assert_eq!(
                Tcl_EvalEx(interp, b"set x 1\0".as_ptr() as *const c_char, -1, 0),
                TCL_OK
            );
            Tcl_ResetResult(interp);
            Tcl_SetErrorLine(interp, 7);
            assert_eq!(Tcl_GetErrorLine(interp), 7);
            Tcl_AppendObjToErrorInfo(
                interp,
                Tcl_NewStringObj(b"base\0".as_ptr() as *const c_char, -1),
            );
            let detail = new_obj_from_str("detail");
            Tcl_IncrRefCount(detail);
            Tcl_AppendObjToErrorInfo(interp, detail);
            Tcl_DecrRefCount(detail);
            let code = new_obj_from_str("MY CODE");
            Tcl_IncrRefCount(code);
            Tcl_SetObjErrorCode(interp, code);
            Tcl_DecrRefCount(code);
            let opts = Tcl_GetReturnOptions(interp, TCL_ERROR);
            Tcl_IncrRefCount(opts);
            assert_eq!(opt(interp, opts, "-code").as_deref(), Some("1"));
            assert_eq!(opt(interp, opts, "-level").as_deref(), Some("0"));
            assert_eq!(
                opt(interp, opts, "-errorinfo").as_deref(),
                Some("basedetail")
            );
            assert_eq!(opt(interp, opts, "-errorcode").as_deref(), Some("MY CODE"));
            assert_eq!(opt(interp, opts, "-errorline").as_deref(), Some("7"));
            Tcl_DecrRefCount(opts);

            let a = CString::new("A").unwrap();
            let b = CString::new("B").unwrap();
            Tcl_SetErrorCode(
                interp,
                a.as_ptr() as *const c_char,
                b.as_ptr() as *const c_char,
                ptr::null::<c_char>(),
            );
            let opts = Tcl_GetReturnOptions(interp, TCL_ERROR);
            Tcl_IncrRefCount(opts);
            assert_eq!(opt(interp, opts, "-errorcode").as_deref(), Some("A B"));
            Tcl_DecrRefCount(opts);

            let ro = Tcl_NewDictObj();
            Tcl_IncrRefCount(ro);
            let put = |k: &str, v: &str| {
                let ko = new_obj_from_str(k);
                let vo = new_obj_from_str(v);
                Tcl_IncrRefCount(ko);
                Tcl_IncrRefCount(vo);
                assert_eq!(crate::Tcl_DictObjPut(interp, ro, ko, vo), TCL_OK);
                Tcl_DecrRefCount(vo);
                Tcl_DecrRefCount(ko);
            };
            put("-code", "7");
            put("-level", "0");
            assert_eq!(Tcl_SetReturnOptions(interp, ro), 7);
            let opts = Tcl_GetReturnOptions(interp, 7);
            Tcl_IncrRefCount(opts);
            assert_eq!(opt(interp, opts, "-code").as_deref(), Some("7"));
            assert_eq!(opt(interp, opts, "-level").as_deref(), Some("0"));
            Tcl_DecrRefCount(opts);

            let ro2 = Tcl_NewDictObj();
            Tcl_IncrRefCount(ro2);
            for (k, v) in [
                ("-code", "9"),
                ("-level", "2"),
                ("-errorinfo", "boom"),
                ("-errorcode", "E C"),
            ] {
                let ko = new_obj_from_str(k);
                let vo = new_obj_from_str(v);
                Tcl_IncrRefCount(ko);
                Tcl_IncrRefCount(vo);
                assert_eq!(crate::Tcl_DictObjPut(interp, ro2, ko, vo), TCL_OK);
                Tcl_DecrRefCount(vo);
                Tcl_DecrRefCount(ko);
            }
            assert_eq!(Tcl_SetReturnOptions(interp, ro2), TCL_RETURN);
            let opts = Tcl_GetReturnOptions(interp, TCL_RETURN);
            Tcl_IncrRefCount(opts);
            assert_eq!(opt(interp, opts, "-code").as_deref(), Some("9"));
            assert_eq!(opt(interp, opts, "-level").as_deref(), Some("2"));
            Tcl_DecrRefCount(opts);

            let bad = new_obj_from_str("a b c");
            Tcl_IncrRefCount(bad);
            assert_eq!(Tcl_SetReturnOptions(interp, bad), TCL_ERROR);
            Tcl_DecrRefCount(bad);

            Tcl_ResetResult(interp);
            let opts = Tcl_GetReturnOptions(interp, TCL_ERROR);
            Tcl_IncrRefCount(opts);
            assert!(opt(interp, opts, "-errorinfo").is_none());
            assert!(opt(interp, opts, "-errorcode").is_none());
            Tcl_DecrRefCount(opts);
            Tcl_DecrRefCount(ro2);
            Tcl_DecrRefCount(ro);
            Tcl_DeleteInterp(interp);
        }
    }

    unsafe extern "C" fn cmd_error(
        _cd: *mut c_void,
        interp: *mut TclInterp,
        _objc: c_int,
        _objv: *const *mut TclObj,
    ) -> c_int {
        Tcl_SetObjResult(interp, new_obj_from_str("bad"));
        let code = new_obj_from_str("MY CODE");
        Tcl_IncrRefCount(code);
        Tcl_SetObjErrorCode(interp, code);
        Tcl_DecrRefCount(code);
        let detail = new_obj_from_str("detail");
        Tcl_IncrRefCount(detail);
        Tcl_AppendObjToErrorInfo(interp, detail);
        Tcl_DecrRefCount(detail);
        TCL_ERROR
    }

    unsafe extern "C" fn cmd_code(
        _cd: *mut c_void,
        interp: *mut TclInterp,
        _objc: c_int,
        _objv: *const *mut TclObj,
    ) -> c_int {
        Tcl_SetObjResult(interp, new_obj_from_str("rv"));
        TCL_RETURN
    }

    unsafe extern "C" fn cmd_break(
        _cd: *mut c_void,
        _interp: *mut TclInterp,
        _objc: c_int,
        _objv: *const *mut TclObj,
    ) -> c_int {
        TCL_BREAK
    }

    unsafe extern "C" fn cmd_cont(
        _cd: *mut c_void,
        _interp: *mut TclInterp,
        _objc: c_int,
        _objv: *const *mut TclObj,
    ) -> c_int {
        TCL_CONTINUE
    }

    unsafe extern "C" fn cmd_custom(
        _cd: *mut c_void,
        interp: *mut TclInterp,
        _objc: c_int,
        _objv: *const *mut TclObj,
    ) -> c_int {
        Tcl_SetObjResult(interp, new_obj_from_str("seven"));
        7
    }

    #[test]
    fn eval_and_command_return_codes_and_error_state() {
        unsafe {
            let interp = init();
            Tcl_CreateObjCommand(
                interp,
                b"cerr\0".as_ptr() as *const c_char,
                Some(cmd_error),
                ptr::null_mut(),
                None,
            );
            Tcl_CreateObjCommand(
                interp,
                b"cret\0".as_ptr() as *const c_char,
                Some(cmd_code),
                ptr::null_mut(),
                None,
            );
            Tcl_CreateObjCommand(
                interp,
                b"cbrk\0".as_ptr() as *const c_char,
                Some(cmd_break),
                ptr::null_mut(),
                None,
            );
            Tcl_CreateObjCommand(
                interp,
                b"ccont\0".as_ptr() as *const c_char,
                Some(cmd_cont),
                ptr::null_mut(),
                None,
            );
            Tcl_CreateObjCommand(
                interp,
                b"ccustom\0".as_ptr() as *const c_char,
                Some(cmd_custom),
                ptr::null_mut(),
                None,
            );
            assert_eq!(
                Tcl_EvalEx(interp, b"cerr\0".as_ptr() as *const c_char, -1, 0),
                TCL_ERROR
            );
            assert_eq!(obj_string(Tcl_GetObjResult(interp)), "bad");
            let opts = Tcl_GetReturnOptions(interp, TCL_ERROR);
            Tcl_IncrRefCount(opts);
            assert_eq!(opt(interp, opts, "-errorcode").as_deref(), Some("MY CODE"));
            assert!(opt(interp, opts, "-errorinfo")
                .unwrap_or_default()
                .contains("baddetail"));
            Tcl_DecrRefCount(opts);

            assert_eq!(
                Tcl_EvalEx(interp, b"cret\0".as_ptr() as *const c_char, -1, 0),
                TCL_RETURN
            );
            assert_eq!(obj_string(Tcl_GetObjResult(interp)), "rv");
            assert_eq!(
                Tcl_EvalEx(interp, b"cbrk\0".as_ptr() as *const c_char, -1, 0),
                TCL_BREAK
            );
            assert_eq!(
                Tcl_EvalEx(interp, b"ccont\0".as_ptr() as *const c_char, -1, 0),
                TCL_CONTINUE
            );
            assert_eq!(
                Tcl_EvalEx(interp, b"ccustom\0".as_ptr() as *const c_char, -1, 0),
                7
            );
            assert_eq!(obj_string(Tcl_GetObjResult(interp)), "seven");
            Tcl_DeleteInterp(interp);
        }
    }
}
