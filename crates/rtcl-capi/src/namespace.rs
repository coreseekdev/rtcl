//! `Tcl_Namespace` 子集：创建/删除/查找/当前/全局，以及 export/import。
//!
//! 语义经 Tcl 命令面承载（`namespace eval/exists/delete/export/...`），
//! 不复制一份命名空间表；`Tcl_Namespace *` 是本层的稳定句柄（按
//! (interp, canonical name) 去重），删除时触发 `Tcl_NamespaceDeleteProc`。
//! 相对名按 `contextNsPtr` 或当前命名空间解析；`TCL_GLOBAL_ONLY` 忽略
//! context。未实现的命名空间面（如 unknown handler）保持不导出。

use crate::{inner_key, tcl_interp_from_ptr, TclInterp, TclObj, TCL_ERROR, TCL_OK};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};
use std::ptr;

pub type TclNamespaceDeleteProc = Option<unsafe extern "C" fn(*mut c_void)>;

#[repr(C)]
pub struct TclNamespace {
    name: CString,
    interp_key: usize,
    client_data: *mut c_void,
    delete_proc: TclNamespaceDeleteProc,
}

thread_local! {
    static NS_CACHE: RefCell<HashMap<(usize, String), *mut TclNamespace>> =
        RefCell::new(HashMap::new());
}

fn quote_word(s: &str) -> String {
    let v = rtcl_core::Value::from_list(&[rtcl_core::Value::from_str(s)]);
    v.as_str().to_string()
}

fn result_string(interp: *mut TclInterp) -> String {
    unsafe {
        let Some(t) = tcl_interp_from_ptr(interp) else {
            return String::new();
        };
        if t.result.is_null() {
            return String::new();
        }
        let p = crate::Tcl_GetStringFromObj(t.result, ptr::null_mut());
        if p.is_null() {
            String::new()
        } else {
            CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    }
}

/// 在当前解释器执行脚本并返回结果串；非 OK 返回 Err(结果串)。
unsafe fn eval_capture(interp: *mut TclInterp, script: &str) -> Result<String, String> {
    let c = CString::new(script).map_err(|_| "script contains NUL".to_string())?;
    let rc = crate::Tcl_EvalEx(interp, c.as_ptr(), -1, 0);
    let out = result_string(interp);
    if rc == TCL_OK {
        Ok(out)
    } else {
        Err(out)
    }
}

unsafe fn intern(interp: *mut TclInterp, name: String) -> *mut TclNamespace {
    let key = inner_key(interp);
    let existing = NS_CACHE.with(|m| {
        m.try_borrow()
            .ok()
            .and_then(|m| m.get(&(key, name.clone())).copied())
    });
    if let Some(p) = existing {
        return p;
    }
    let ns = Box::new(TclNamespace {
        name: CString::new(name.clone()).unwrap_or_default(),
        interp_key: key,
        client_data: ptr::null_mut(),
        delete_proc: None,
    });
    let p = Box::into_raw(ns);
    NS_CACHE.with(|m| {
        if let Ok(mut m) = m.try_borrow_mut() {
            m.insert((key, name), p);
        }
    });
    p
}

/// 名称 → 规范全名（`::` / `::foo`）。
unsafe fn canonical(
    interp: *mut TclInterp,
    name: &str,
    context: *mut TclNamespace,
    global_only: bool,
) -> Option<String> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    if let Some(rest) = name.strip_prefix("::") {
        let rest = rest.trim_matches(':');
        return Some(format!("::{rest}"));
    }
    let base = if global_only {
        "::".to_string()
    } else if !context.is_null() {
        (*context).name.to_string_lossy().into_owned()
    } else {
        eval_capture(interp, "namespace current").ok()?
    };
    let base = base.trim_end_matches(':');
    if base == "::" || base.is_empty() {
        Some(format!("::{}", name.trim_matches(':')))
    } else {
        Some(format!("{}::{}", base, name.trim_matches(':')))
    }
}

unsafe fn exists(interp: *mut TclInterp, fq: &str) -> bool {
    let script = format!("namespace exists {}", quote_word(fq));
    matches!(eval_capture(interp, &script), Ok(s) if s.trim() == "1")
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetCurrentNamespace(interp: *mut TclInterp) -> *mut TclNamespace {
    if interp.is_null() {
        return ptr::null_mut();
    }
    match eval_capture(interp, "namespace current") {
        Ok(s) if !s.is_empty() => intern(interp, s),
        _ => ptr::null_mut(),
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_GetGlobalNamespace(interp: *mut TclInterp) -> *mut TclNamespace {
    if interp.is_null() {
        return ptr::null_mut();
    }
    intern(interp, "::".to_string())
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_FindNamespace(
    interp: *mut TclInterp,
    name: *const c_char,
    context: *mut TclNamespace,
    flags: c_int,
) -> *mut TclNamespace {
    if interp.is_null() || name.is_null() {
        return ptr::null_mut();
    }
    let raw = CStr::from_ptr(name).to_string_lossy().into_owned();
    let global_only = flags & crate::TCL_GLOBAL_ONLY != 0;
    let Some(fq) = canonical(interp, &raw, context, global_only) else {
        return ptr::null_mut();
    };
    if exists(interp, &fq) {
        intern(interp, fq)
    } else {
        ptr::null_mut()
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_CreateNamespace(
    interp: *mut TclInterp,
    name: *const c_char,
    client_data: *mut c_void,
    delete_proc: TclNamespaceDeleteProc,
) -> *mut TclNamespace {
    if interp.is_null() || name.is_null() {
        return ptr::null_mut();
    }
    let raw = CStr::from_ptr(name).to_string_lossy().into_owned();
    let Some(fq) = canonical(interp, &raw, ptr::null_mut(), false) else {
        return ptr::null_mut();
    };
    let script = format!("namespace eval {} {{namespace current}}", quote_word(&fq));
    let created = match eval_capture(interp, &script) {
        Ok(s) if !s.is_empty() => s,
        _ => return ptr::null_mut(),
    };
    let p = intern(interp, created);
    if !p.is_null() {
        (*p).client_data = client_data;
        (*p).delete_proc = delete_proc;
    }
    p
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_DeleteNamespace(ns: *mut TclNamespace) {
    if ns.is_null() {
        return;
    }
    let key = (*ns).interp_key;
    let name = (*ns).name.to_string_lossy().into_owned();
    let client = (*ns).client_data;
    let delete = (*ns).delete_proc;
    let interp =
        crate::INTERP_BY_INNER.with(|m| m.try_borrow().ok().and_then(|m| m.get(&key).copied()));
    if let Some(interp) = interp {
        let _ = eval_capture(interp, &format!("namespace delete {}", quote_word(&name)));
    }
    // 子孙命名空间句柄一并失效。
    NS_CACHE.with(|m| {
        let Ok(mut map) = m.try_borrow_mut() else {
            return;
        };
        let prefix = format!("{}::", name.trim_end_matches(':'));
        map.retain(|(k, n), _| *k != key || !(n == &name || n.starts_with(&prefix)));
    });
    if let Some(f) = delete {
        f(client);
    }
    drop(Box::from_raw(ns));
}

unsafe fn ns_script(
    interp: *mut TclInterp,
    ns: *mut TclNamespace,
    sub: &str,
) -> Result<String, String> {
    if interp.is_null() {
        return Err("null interp".to_string());
    }
    let name = if ns.is_null() {
        eval_capture(interp, "namespace current")?
    } else {
        (*ns).name.to_string_lossy().into_owned()
    };
    eval_capture(
        interp,
        &format!("namespace eval {} {{{}}}", quote_word(&name), sub),
    )
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_AppendExportList(
    interp: *mut TclInterp,
    ns: *mut TclNamespace,
    obj: *mut TclObj,
) -> c_int {
    match ns_script(interp, ns, "namespace export") {
        Ok(list) => {
            let tmp = crate::Tcl_NewStringObj(
                list.as_ptr() as *const c_char,
                list.len() as crate::TclSize,
            );
            let rc = crate::Tcl_ListObjAppendList(interp, obj, tmp);
            crate::Tcl_DecrRefCount(tmp);
            rc
        }
        Err(_) => TCL_ERROR,
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_Export(
    interp: *mut TclInterp,
    ns: *mut TclNamespace,
    pattern: *const c_char,
    reset_list_first: c_int,
) -> c_int {
    if pattern.is_null() {
        return TCL_ERROR;
    }
    let pat = CStr::from_ptr(pattern).to_string_lossy();
    let sub = if reset_list_first != 0 {
        format!("namespace export -clear {}", quote_word(&pat))
    } else {
        format!("namespace export {}", quote_word(&pat))
    };
    match ns_script(interp, ns, &sub) {
        Ok(_) => TCL_OK,
        Err(_) => TCL_ERROR,
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_Import(
    interp: *mut TclInterp,
    ns: *mut TclNamespace,
    pattern: *const c_char,
    _allow_overwrite: c_int,
) -> c_int {
    if pattern.is_null() {
        return TCL_ERROR;
    }
    let pat = CStr::from_ptr(pattern).to_string_lossy();
    match ns_script(
        interp,
        ns,
        &format!("namespace import {}", quote_word(&pat)),
    ) {
        Ok(_) => TCL_OK,
        Err(_) => TCL_ERROR,
    }
}

#[no_mangle]
pub unsafe extern "C" fn Tcl_ForgetImport(
    interp: *mut TclInterp,
    ns: *mut TclNamespace,
    pattern: *const c_char,
) -> c_int {
    if pattern.is_null() {
        return TCL_ERROR;
    }
    let pat = CStr::from_ptr(pattern).to_string_lossy();
    match ns_script(
        interp,
        ns,
        &format!("namespace forget {}", quote_word(&pat)),
    ) {
        Ok(_) => TCL_OK,
        Err(_) => TCL_ERROR,
    }
}

/// 解释器销毁：触发已创建命名空间的 delete 回调并释放句柄。
pub(crate) unsafe fn teardown(interp: *mut TclInterp) {
    if interp.is_null() {
        return;
    }
    let key = inner_key(interp);
    let ptrs: Vec<*mut TclNamespace> = NS_CACHE.with(|m| {
        let Ok(mut map) = m.try_borrow_mut() else {
            return Vec::new();
        };
        let keep = map
            .iter()
            .filter(|((k, _), _)| *k == key)
            .map(|((_, n), p)| (n.clone(), *p))
            .collect::<Vec<_>>();
        for (n, _) in &keep {
            map.remove(&(key, n.clone()));
        }
        keep.into_iter().map(|(_, p)| p).collect()
    });
    for p in ptrs {
        if !p.is_null() {
            if let Some(f) = (*p).delete_proc {
                f((*p).client_data);
            }
            drop(Box::from_raw(p));
        }
    }
}

/// 填充 TclStubs 槽位（506..=514）。
pub(crate) fn fill_namespace(s: &mut crate::stubs_generated::TclStubs) {
    s.slots[506] = Tcl_CreateNamespace as *const () as *const c_void;
    s.slots[507] = Tcl_DeleteNamespace as *const () as *const c_void;
    s.slots[508] = Tcl_AppendExportList as *const () as *const c_void;
    s.slots[509] = Tcl_Export as *const () as *const c_void;
    s.slots[510] = Tcl_Import as *const () as *const c_void;
    s.slots[511] = Tcl_ForgetImport as *const () as *const c_void;
    s.slots[512] = Tcl_GetCurrentNamespace as *const () as *const c_void;
    s.slots[513] = Tcl_GetGlobalNamespace as *const () as *const c_void;
    s.slots[514] = Tcl_FindNamespace as *const () as *const c_void;
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe fn obj_string(obj: *mut TclObj) -> String {
        if obj.is_null() {
            return String::new();
        }
        let p = crate::Tcl_GetStringFromObj(obj, ptr::null_mut());
        if p.is_null() {
            String::new()
        } else {
            CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    }

    #[test]
    fn namespace_create_find_export_delete() {
        unsafe {
            let interp = crate::Tcl_CreateInterp();
            assert!(!interp.is_null());
            let global = Tcl_GetGlobalNamespace(interp);
            assert!(!global.is_null());
            assert_eq!((*global).name.to_string_lossy(), "::");
            assert_eq!(Tcl_GetCurrentNamespace(interp), global);

            let created = Tcl_CreateNamespace(
                interp,
                b"::foo\0".as_ptr() as *const c_char,
                ptr::null_mut(),
                None,
            );
            assert!(!created.is_null());
            assert_eq!((*created).name.to_string_lossy(), "::foo");
            // 相对名解析 + 句柄身份
            let found = Tcl_FindNamespace(interp, b"foo\0".as_ptr() as *const c_char, global, 0);
            assert_eq!(found, created);
            let fq = Tcl_FindNamespace(
                interp,
                b"::foo\0".as_ptr() as *const c_char,
                ptr::null_mut(),
                0,
            );
            assert_eq!(fq, created);
            assert!(Tcl_FindNamespace(
                interp,
                b"::nope\0".as_ptr() as *const c_char,
                ptr::null_mut(),
                0
            )
            .is_null());

            assert_eq!(
                Tcl_Export(interp, created, b"*\0".as_ptr() as *const c_char, 1),
                TCL_OK
            );
            let list = crate::Tcl_NewObj();
            assert_eq!(Tcl_AppendExportList(interp, created, list), TCL_OK);
            assert_eq!(obj_string(list), "*");
            crate::Tcl_DecrRefCount(list);

            Tcl_DeleteNamespace(created);
            assert!(Tcl_FindNamespace(
                interp,
                b"::foo\0".as_ptr() as *const c_char,
                ptr::null_mut(),
                0
            )
            .is_null());
            crate::Tcl_DeleteInterp(interp);
        }
    }

    static TEARDOWN_CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    unsafe extern "C" fn on_delete(_cd: *mut c_void) {
        TEARDOWN_CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    #[test]
    fn namespace_teardown_runs_delete_proc() {
        TEARDOWN_CALLS.store(0, std::sync::atomic::Ordering::SeqCst);
        unsafe {
            let interp = crate::Tcl_CreateInterp();
            let ns = Tcl_CreateNamespace(
                interp,
                b"::bar\0".as_ptr() as *const c_char,
                ptr::null_mut(),
                Some(on_delete),
            );
            assert!(!ns.is_null());
            crate::Tcl_DeleteInterp(interp);
        }
        assert_eq!(TEARDOWN_CALLS.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
}
