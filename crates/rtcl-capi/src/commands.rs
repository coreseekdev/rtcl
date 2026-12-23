//! Tcl 9.1 command token and introspection C API.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::CString;
use std::os::raw::{c_char, c_int, c_void};
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::stubs_generated::TclStubs;

static NEXT_COMMAND_TOKEN: AtomicUsize = AtomicUsize::new(1);

#[derive(Clone)]
struct TokenInfo {
    interp_key: usize,
    interp: *mut TclInterp,
    key: String,
    name: CString,
}

thread_local! {
    static TOKENS: RefCell<HashMap<usize, TokenInfo>> = RefCell::new(HashMap::new());
    static NAME_TOKENS: RefCell<HashMap<usize, HashMap<String, usize>>> =
        RefCell::new(HashMap::new());
}

fn name_candidates(key: &str) -> Vec<String> {
    let mut out = vec![key.to_string()];
    if let Some(stripped) = key.strip_prefix("::") {
        if !stripped.is_empty() {
            out.push(stripped.to_string());
        }
    } else if !key.is_empty() {
        out.push(format!("::{key}"));
    }
    out
}

fn resolve_key(interp: *mut TclInterp, name: &str) -> Option<String> {
    if interp.is_null() {
        return None;
    }
    unsafe { rtcl_core::interp::commands::proc::resolve_command_key(&(*interp).interp, name) }
}

fn find_c_entry(interp_key: usize, key: &str) -> Option<CCommandEntry> {
    COMMANDS.with(|m| {
        let map = m.try_borrow().ok()?;
        let cmds = map.get(&interp_key)?;
        for cand in name_candidates(key) {
            if let Some(e) = cmds.get(&cand) {
                return Some(*e);
            }
        }
        None
    })
}

fn remove_c_entry(interp_key: usize, key: &str) -> Option<CCommandEntry> {
    COMMANDS.with(|m| {
        let mut map = m.try_borrow_mut().ok()?;
        let cmds = map.get_mut(&interp_key)?;
        for cand in name_candidates(key) {
            if let Some(e) = cmds.remove(&cand) {
                return Some(e);
            }
        }
        None
    })
}

fn invalidate_token_name(interp_key: usize, key: &str) {
    let id = NAME_TOKENS.with(|m| {
        m.try_borrow_mut()
            .ok()
            .and_then(|mut map| map.get_mut(&interp_key).and_then(|map| map.remove(key)))
    });
    if let Some(id) = id {
        TOKENS.with(|m| {
            if let Ok(mut m) = m.try_borrow_mut() {
                m.remove(&id);
            }
        });
    }
}

fn invalidate_token_candidates(interp_key: usize, key: &str) {
    for cand in name_candidates(key) {
        invalidate_token_name(interp_key, &cand);
    }
}

fn token_for_key(interp: *mut TclInterp, interp_key: usize, key: &str) -> *mut c_void {
    let existing = NAME_TOKENS.with(|m| {
        m.try_borrow()
            .ok()
            .and_then(|map| map.get(&interp_key).and_then(|map| map.get(key).copied()))
    });
    if let Some(id) = existing {
        let alive = TOKENS.with(|m| m.try_borrow().ok().is_some_and(|m| m.contains_key(&id)));
        if alive {
            return id as *mut c_void;
        }
    }
    let id = NEXT_COMMAND_TOKEN.fetch_add(1, Ordering::Relaxed);
    let tail = key
        .rsplit("::")
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(key);
    let name = CString::new(value_string_to_bytes(tail)).unwrap_or_default();
    TOKENS.with(|m| {
        if let Ok(mut m) = m.try_borrow_mut() {
            m.insert(
                id,
                TokenInfo {
                    interp_key,
                    interp,
                    key: key.to_string(),
                    name,
                },
            );
        }
    });
    NAME_TOKENS.with(|m| {
        if let Ok(mut m) = m.try_borrow_mut() {
            m.entry(interp_key).or_default().insert(key.to_string(), id);
        }
    });
    id as *mut c_void
}

pub(crate) unsafe fn assign_command_token(interp: *mut TclInterp, name: &str) -> *mut c_void {
    let interp_key = inner_key(interp);
    let key = resolve_key(interp, name).unwrap_or_else(|| name.to_string());
    invalidate_token_name(interp_key, name);
    invalidate_token_candidates(interp_key, &key);
    token_for_key(interp, interp_key, &key)
}

pub(crate) unsafe fn clear_interp_tokens(interp_key: usize) {
    let ids: Vec<usize> = NAME_TOKENS.with(|m| {
        m.try_borrow_mut()
            .ok()
            .and_then(|mut m| m.remove(&interp_key).map(|map| map.into_values().collect()))
            .unwrap_or_default()
    });
    if !ids.is_empty() {
        TOKENS.with(|m| {
            let Ok(mut tokens) = m.try_borrow_mut() else {
                return;
            };
            for id in ids {
                tokens.remove(&id);
            }
        });
    }
}

fn token_info(token: *mut c_void) -> Option<TokenInfo> {
    if token.is_null() {
        return None;
    }
    let id = token as usize;
    TOKENS.with(|m| m.try_borrow().ok().and_then(|m| m.get(&id).cloned()))
}

pub(crate) unsafe fn delete_by_key(interp: *mut TclInterp, key: &str) -> bool {
    if interp.is_null() {
        return false;
    }
    let interp_key = inner_key(interp);
    invalidate_token_candidates(interp_key, key);
    let entry = remove_c_entry(interp_key, key);
    let engine_key = resolve_key(interp, key);
    let engine_deleted = if let Some(ek) = engine_key {
        let args = [
            Value::from_str("rename"),
            Value::from_str(&ek),
            Value::from_str(""),
        ];
        rtcl_core::interp::commands::proc::cmd_rename(&mut (*interp).interp, &args).is_ok()
    } else {
        false
    };
    if let Some(e) = entry {
        if let Some(del) = e.delete_proc {
            del(e.delete_data);
        }
    }
    entry.is_some() || engine_deleted
}

pub(crate) unsafe fn delete_named_command(interp: *mut TclInterp, name: &str) -> bool {
    if interp.is_null() {
        return false;
    }
    let interp_key = inner_key(interp);
    invalidate_token_name(interp_key, name);
    let key = resolve_key(interp, name).unwrap_or_else(|| name.to_string());
    delete_by_key(interp, &key)
}

pub(crate) unsafe fn delete_from_token(interp: *mut TclInterp, token: *mut c_void) -> bool {
    let Some(info) = token_info(token) else {
        return false;
    };
    let interp_key = inner_key(interp);
    TOKENS.with(|m| {
        if let Ok(mut m) = m.try_borrow_mut() {
            m.remove(&(token as usize));
        }
    });
    NAME_TOKENS.with(|m| {
        if let Ok(mut m) = m.try_borrow_mut() {
            if let Some(map) = m.get_mut(&interp_key) {
                map.remove(&info.key);
            }
        }
    });
    delete_by_key(interp, &info.key)
}

fn fill_info_from_entry(entry: Option<CCommandEntry>) -> TclCmdInfo {
    let mut info = TclCmdInfo {
        is_native_object_proc: 0,
        obj_proc: None,
        obj_client_data: ptr::null_mut(),
        proc_fn: None,
        client_data: ptr::null_mut(),
        delete_proc: None,
        delete_data: ptr::null_mut(),
        namespace_ptr: ptr::null_mut(),
        obj_proc2: None,
        obj_client_data2: ptr::null_mut(),
    };
    if let Some(e) = entry {
        info.is_native_object_proc = if e.proc2.is_some() {
            2
        } else if e.proc.is_some() {
            1
        } else {
            0
        };
        info.obj_proc = e.proc;
        info.obj_client_data = e.obj_client_data;
        info.proc_fn = e.legacy_proc;
        info.client_data = e.client_data;
        info.delete_proc = e.delete_proc;
        info.delete_data = e.delete_data;
        info.obj_proc2 = e.proc2;
        info.obj_client_data2 = e.obj_client_data;
    }
    info
}

unsafe fn apply_cmd_info(interp_key: usize, key: &str, info: *const TclCmdInfo) -> bool {
    if info.is_null() {
        return false;
    }
    let inf = &*info;
    COMMANDS.with(|m| {
        let mut map = m.borrow_mut();
        let cmds = map.entry(interp_key).or_default();
        let entry = if let Some(k) = name_candidates(key)
            .into_iter()
            .find(|cand| cmds.contains_key(cand))
        {
            cmds.get_mut(&k).unwrap()
        } else {
            cmds.entry(key.to_string()).or_insert(CCommandEntry {
                proc: None,
                legacy_proc: None,
                proc2: None,
                client_data: ptr::null_mut(),
                obj_client_data: ptr::null_mut(),
                delete_proc: None,
                delete_data: ptr::null_mut(),
            })
        };
        entry.proc = inf.obj_proc;
        entry.proc2 = inf.obj_proc2;
        entry.obj_client_data = if inf.obj_proc2.is_some() {
            inf.obj_client_data2
        } else {
            inf.obj_client_data
        };
        entry.legacy_proc = inf.proc_fn;
        entry.client_data = inf.client_data;
        entry.delete_proc = inf.delete_proc;
        entry.delete_data = inf.delete_data;
    });
    true
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetCommandName(
    _interp: *mut TclInterp,
    command: *mut c_void,
) -> *const c_char {
    if command.is_null() {
        return b"\0".as_ptr() as *const c_char;
    }
    let id = command as usize;
    let ptr = TOKENS.with(|m| {
        m.borrow()
            .get(&id)
            .map(|info| info.name.as_ptr())
            .unwrap_or(ptr::null())
    });
    if ptr.is_null() {
        b"\0".as_ptr() as *const c_char
    } else {
        ptr
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetCommandFullName(
    interp: *mut TclInterp,
    command: *mut c_void,
    obj: *mut TclObj,
) {
    if obj.is_null() {
        return;
    }
    let Some(info) = token_info(command) else {
        return;
    };
    let key_raw = value_string_to_bytes(&info.key);
    let mut full = Vec::with_capacity(key_raw.len() + 2);
    if !key_raw.starts_with(b"::") {
        full.extend_from_slice(b"::");
    }
    full.extend_from_slice(&key_raw);
    let mut text = obj_bytes(obj).to_vec();
    text.extend_from_slice(&full);
    set_obj_bytes(obj, &text);
    let _ = interp;
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetCommandFromObj(
    interp: *mut TclInterp,
    obj: *mut TclObj,
) -> *mut c_void {
    if interp.is_null() || obj.is_null() {
        return ptr::null_mut();
    }
    let name = bytes_to_value_string(obj_bytes(obj));
    let Some(key) = resolve_key(interp, &name) else {
        return ptr::null_mut();
    };
    token_for_key(interp, inner_key(interp), &key)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_FindCommand(
    interp: *mut TclInterp,
    name: *const c_char,
    _context_ns: *mut c_void,
    _flags: c_int,
) -> *mut c_void {
    if interp.is_null() || name.is_null() {
        return ptr::null_mut();
    }
    let s = bytes_to_value_string(std::ffi::CStr::from_ptr(name).to_bytes());
    let Some(key) = resolve_key(interp, &s) else {
        return ptr::null_mut();
    };
    token_for_key(interp, inner_key(interp), &key)
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetCommandInfo(
    interp: *mut TclInterp,
    name: *const c_char,
    info_ptr: *mut TclCmdInfo,
) -> c_int {
    if interp.is_null() || name.is_null() || info_ptr.is_null() {
        return 0;
    }
    let s = bytes_to_value_string(std::ffi::CStr::from_ptr(name).to_bytes());
    let key = resolve_key(interp, &s);
    let ik = inner_key(interp);
    let entry = find_c_entry(ik, key.as_deref().unwrap_or(&s));
    if key.is_none() && entry.is_none() {
        return 0;
    }
    *info_ptr = fill_info_from_entry(entry);
    1
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetCommandInfoFromToken(
    token: *mut c_void,
    info_ptr: *mut TclCmdInfo,
) -> c_int {
    if info_ptr.is_null() {
        return 0;
    }
    let Some(info) = token_info(token) else {
        return 0;
    };
    if info.interp.is_null() {
        return 0;
    }
    let exists = resolve_key(info.interp, &info.key).is_some()
        || find_c_entry(info.interp_key, &info.key).is_some();
    if !exists {
        return 0;
    }
    *info_ptr = fill_info_from_entry(find_c_entry(info.interp_key, &info.key));
    1
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_SetCommandInfo(
    interp: *mut TclInterp,
    name: *const c_char,
    info_ptr: *const TclCmdInfo,
) -> c_int {
    if interp.is_null() || name.is_null() || info_ptr.is_null() {
        return 0;
    }
    let s = bytes_to_value_string(std::ffi::CStr::from_ptr(name).to_bytes());
    let key = match resolve_key(interp, &s) {
        Some(k) => k,
        None => {
            if find_c_entry(inner_key(interp), &s).is_none() {
                return 0;
            }
            s.to_string()
        }
    };
    if apply_cmd_info(inner_key(interp), &key, info_ptr) {
        1
    } else {
        0
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_SetCommandInfoFromToken(
    token: *mut c_void,
    info_ptr: *const TclCmdInfo,
) -> c_int {
    if info_ptr.is_null() {
        return 0;
    }
    let Some(info) = token_info(token) else {
        return 0;
    };
    if info.interp.is_null() {
        return 0;
    }
    if resolve_key(info.interp, &info.key).is_none()
        && find_c_entry(info.interp_key, &info.key).is_none()
    {
        return 0;
    }
    if apply_cmd_info(info.interp_key, &info.key, info_ptr) {
        1
    } else {
        0
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DeleteCommandFromToken(
    interp: *mut TclInterp,
    command: *mut c_void,
) -> c_int {
    if interp.is_null() || command.is_null() {
        return -1;
    }
    if delete_from_token(interp, command) {
        0
    } else {
        -1
    }
}

pub fn fill_commands(s: &mut TclStubs) {
    let slots: &[(usize, *const c_void)] = &[
        (
            104,
            Tcl_DeleteCommandFromToken as *const () as *const c_void,
        ),
        (159, Tcl_GetCommandInfo as *const () as *const c_void),
        (160, Tcl_GetCommandName as *const () as *const c_void),
        (226, Tcl_SetCommandInfo as *const () as *const c_void),
        (
            484,
            Tcl_GetCommandInfoFromToken as *const () as *const c_void,
        ),
        (
            485,
            Tcl_SetCommandInfoFromToken as *const () as *const c_void,
        ),
        (515, Tcl_FindCommand as *const () as *const c_void),
        (516, Tcl_GetCommandFromObj as *const () as *const c_void),
        (517, Tcl_GetCommandFullName as *const () as *const c_void),
    ];
    for &(idx, fp) in slots {
        s.slots[idx] = fp;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    static DELETE_CALLS: AtomicUsize = AtomicUsize::new(0);
    static LAST_DELETE_DATA: AtomicUsize = AtomicUsize::new(0);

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

    unsafe extern "C" fn cmd_one(
        _cd: *mut c_void,
        interp: *mut TclInterp,
        _objc: c_int,
        _objv: *const *mut TclObj,
    ) -> c_int {
        Tcl_SetObjResult(interp, new_obj_from_str("one"));
        TCL_OK
    }

    unsafe extern "C" fn cmd_two(
        _cd: *mut c_void,
        interp: *mut TclInterp,
        _objc: c_int,
        _objv: *const *mut TclObj,
    ) -> c_int {
        Tcl_SetObjResult(interp, new_obj_from_str("two"));
        TCL_OK
    }

    unsafe extern "C" fn legacy_cmd(
        _cd: *mut c_void,
        interp: *mut TclInterp,
        _argc: c_int,
        _argv: *const *const c_char,
    ) -> c_int {
        Tcl_SetObjResult(interp, new_obj_from_str("legacy"));
        TCL_OK
    }

    unsafe extern "C" fn delete_cb(data: *mut c_void) {
        DELETE_CALLS.fetch_add(1, Ordering::SeqCst);
        LAST_DELETE_DATA.store(data as usize, Ordering::SeqCst);
    }

    #[test]
    fn command_tokens_introspection_and_delete() {
        unsafe {
            DELETE_CALLS.store(0, Ordering::SeqCst);
            LAST_DELETE_DATA.store(0, Ordering::SeqCst);
            let interp = init();
            let cd1 = 0x1111usize as *mut c_void;
            let cd2 = 0x2222usize as *mut c_void;
            let tok1 = Tcl_CreateObjCommand(
                interp,
                b"c1\0".as_ptr() as *const c_char,
                Some(cmd_one),
                cd1,
                Some(delete_cb),
            );
            let tok2 = Tcl_CreateObjCommand(
                interp,
                b"c2\0".as_ptr() as *const c_char,
                Some(cmd_two),
                cd2,
                None,
            );
            assert!(!tok1.is_null() && !tok2.is_null() && tok1 != tok2);
            assert_eq!(
                CStr::from_ptr(Tcl_GetCommandName(interp, tok1))
                    .to_str()
                    .unwrap(),
                "c1"
            );
            assert_eq!(
                CStr::from_ptr(Tcl_GetCommandName(interp, tok2))
                    .to_str()
                    .unwrap(),
                "c2"
            );

            let mut info: TclCmdInfo = std::mem::zeroed();
            assert_eq!(Tcl_GetCommandInfoFromToken(tok1, &mut info), 1);
            assert_eq!(info.is_native_object_proc, 1);
            assert!(info.obj_proc.is_some());
            assert_eq!(info.obj_client_data, cd1);
            assert_eq!(info.client_data, cd1);
            assert!(info.delete_proc.is_some());
            assert_eq!(info.delete_data, cd1);
            assert_eq!(
                Tcl_GetCommandInfo(interp, b"c2\0".as_ptr() as *const c_char, &mut info),
                1
            );
            assert_eq!(info.obj_client_data, cd2);
            assert!(info.delete_proc.is_none());

            let mut untouched: TclCmdInfo = std::mem::zeroed();
            untouched.is_native_object_proc = 77;
            assert_eq!(
                Tcl_GetCommandInfo(
                    interp,
                    b"missing\0".as_ptr() as *const c_char,
                    &mut untouched
                ),
                0
            );
            assert_eq!(untouched.is_native_object_proc, 77);

            let name_obj = new_obj_from_str("c1");
            assert_eq!(Tcl_GetCommandFromObj(interp, name_obj), tok1);
            assert_eq!(
                Tcl_FindCommand(
                    interp,
                    b"c1\0".as_ptr() as *const c_char,
                    ptr::null_mut(),
                    0
                ),
                tok1
            );
            let full = new_obj_from_str("");
            Tcl_GetCommandFullName(interp, tok1, full);
            assert_eq!(obj_string(full), "::c1");
            Tcl_DecrRefCount(full);

            let cd3 = 0x3333usize as *mut c_void;
            let mut info2: TclCmdInfo = std::mem::zeroed();
            assert_eq!(Tcl_GetCommandInfoFromToken(tok1, &mut info2), 1);
            info2.obj_client_data = cd3;
            info2.client_data = cd3;
            info2.delete_data = cd3;
            assert_eq!(Tcl_SetCommandInfoFromToken(tok1, &info2), 1);
            let mut info3: TclCmdInfo = std::mem::zeroed();
            assert_eq!(
                Tcl_GetCommandInfo(interp, b"c1\0".as_ptr() as *const c_char, &mut info3),
                1
            );
            assert_eq!(info3.obj_client_data, cd3);
            assert_eq!(info3.delete_data, cd3);

            assert_eq!(Tcl_DeleteCommandFromToken(interp, tok1), 0);
            assert_eq!(DELETE_CALLS.load(Ordering::SeqCst), 1);
            assert_eq!(LAST_DELETE_DATA.load(Ordering::SeqCst), cd3 as usize);
            assert_eq!(Tcl_DeleteCommandFromToken(interp, tok1), -1);
            assert_eq!(Tcl_GetCommandInfoFromToken(tok1, &mut info), 0);
            assert_eq!(
                Tcl_EvalEx(interp, b"c1\0".as_ptr() as *const c_char, -1, 0),
                TCL_ERROR
            );
            assert_eq!(
                Tcl_DeleteCommand(interp, b"nope\0".as_ptr() as *const c_char),
                -1
            );

            // Script-defined commands also get tokens and can be deleted.
            assert_eq!(
                Tcl_EvalEx(
                    interp,
                    b"proc scriptcmd {} {return ok}\0".as_ptr() as *const c_char,
                    -1,
                    0
                ),
                TCL_OK
            );
            let stok = Tcl_FindCommand(
                interp,
                b"scriptcmd\0".as_ptr() as *const c_char,
                ptr::null_mut(),
                0,
            );
            assert!(!stok.is_null());
            let mut sinfo: TclCmdInfo = std::mem::zeroed();
            assert_eq!(Tcl_GetCommandInfoFromToken(stok, &mut sinfo), 1);
            assert_eq!(sinfo.is_native_object_proc, 0);
            assert_eq!(Tcl_DeleteCommandFromToken(interp, stok), 0);
            assert!(Tcl_FindCommand(
                interp,
                b"scriptcmd\0".as_ptr() as *const c_char,
                ptr::null_mut(),
                0
            )
            .is_null());
            assert_eq!(
                Tcl_EvalEx(interp, b"scriptcmd\0".as_ptr() as *const c_char, -1, 0),
                TCL_ERROR
            );

            // Legacy string command token/info/delete.
            let ltok = Tcl_CreateCommand(
                interp,
                b"c3\0".as_ptr() as *const c_char,
                Some(legacy_cmd),
                cd2,
                Some(delete_cb),
            );
            assert!(!ltok.is_null() && ltok != tok2 && ltok != tok1);
            let mut linfo: TclCmdInfo = std::mem::zeroed();
            assert_eq!(Tcl_GetCommandInfoFromToken(ltok, &mut linfo), 1);
            assert_eq!(linfo.is_native_object_proc, 0);
            assert!(linfo.proc_fn.is_some());
            assert_eq!(linfo.client_data, cd2);
            assert_eq!(
                Tcl_DeleteCommand(interp, b"c3\0".as_ptr() as *const c_char),
                0
            );
            assert_eq!(
                Tcl_DeleteCommand(interp, b"c3\0".as_ptr() as *const c_char),
                -1
            );
            assert_eq!(DELETE_CALLS.load(Ordering::SeqCst), 2);

            // Replacing a command creates a new token and calls old deleteProc.
            let rcd1 = 0x5555usize as *mut c_void;
            let rcd2 = 0x6666usize as *mut c_void;
            let r1 = Tcl_CreateObjCommand(
                interp,
                b"rep\0".as_ptr() as *const c_char,
                Some(cmd_one),
                rcd1,
                Some(delete_cb),
            );
            let r2 = Tcl_CreateObjCommand(
                interp,
                b"rep\0".as_ptr() as *const c_char,
                Some(cmd_two),
                rcd2,
                None,
            );
            assert_ne!(r1, r2);
            assert_eq!(DELETE_CALLS.load(Ordering::SeqCst), 3);
            assert_eq!(LAST_DELETE_DATA.load(Ordering::SeqCst), rcd1 as usize);
            let mut rinfo: TclCmdInfo = std::mem::zeroed();
            assert_eq!(Tcl_GetCommandInfoFromToken(r1, &mut rinfo), 0);
            assert_eq!(Tcl_GetCommandInfoFromToken(r2, &mut rinfo), 1);
            assert_eq!(rinfo.obj_client_data, rcd2);
            assert_eq!(
                Tcl_EvalEx(interp, b"rep\0".as_ptr() as *const c_char, -1, 0),
                TCL_OK
            );
            assert_eq!(obj_string(Tcl_GetObjResult(interp)), "two");

            Tcl_DeleteInterp(interp);
        }
    }
}

/// 命令名 → C proc 地址（扩展 loader 归属判定用：Init 前后比较，
/// 新增或被替换的命令都归本库所有）。
pub(crate) fn command_proc_map(key: usize) -> std::collections::HashMap<String, usize> {
    crate::COMMANDS.with(|m| {
        m.borrow()
            .get(&key)
            .map(|cmds| {
                cmds.iter()
                    .map(|(name, e)| {
                        let addr = e.obj_proc_addr();
                        (name.clone(), addr)
                    })
                    .collect()
            })
            .unwrap_or_default()
    })
}
