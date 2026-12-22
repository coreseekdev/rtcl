//! 真实原生扩展装载器（`load` / `unload` 的 dlopen 后端）。
//!
//! 架构：rtcl-vm 的 `load` 命令不依赖任何 C ABI，只调用进程级
//! [`rtcl_core::interp::ExtensionLoader`] 接缝；本模块在
//! `Tcl_CreateInterp` 首次调用时注册真实实现。扩展入口遵循 Tcl 约定：
//! `<Prefix>_Init(Tcl_Interp *) -> int`，符号名由显式 prefix 或文件名
//! 推导（去目录、去 `lib`、取首个 `.` 前段、首字母大写）。
//!
//! 句柄按解释器归属记账：`Tcl_DeleteInterp` 关闭该解释器装载的全部
//! 库；显式 `unload` 立即 dlclose。库内注册的 C 命令由既有 C API
//! 命令表持有，随解释器销毁一并清理。

use crate::{inner_key, tcl_interp_from_ptr, TclInterp, TCL_OK, INTERP_BY_INNER};
use rtcl_core::interp::{Interp, ExtensionLoader, ExtensionUnloader};
use rtcl_core::{Error, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::os::raw::{c_int, c_void};
use std::sync::Once;

/// 平台动态装载后端（unix dlopen / Windows LoadLibrary）。
mod sys {
    use std::os::raw::{c_char, c_void};

    #[cfg(unix)]
    pub unsafe fn open(path: *const c_char) -> *mut c_void {
        libc::dlopen(path, libc::RTLD_NOW | libc::RTLD_LOCAL)
    }
    #[cfg(unix)]
    pub unsafe fn sym(handle: *mut c_void, name: *const c_char) -> *mut c_void {
        libc::dlsym(handle, name)
    }
    #[cfg(unix)]
    pub unsafe fn close(handle: *mut c_void) {
        libc::dlclose(handle);
    }
    #[cfg(unix)]
    pub unsafe fn error() -> String {
        let e = libc::dlerror();
        if e.is_null() {
            "unknown dlopen error".to_string()
        } else {
            std::ffi::CStr::from_ptr(e).to_string_lossy().into_owned()
        }
    }

    #[cfg(windows)]
    extern "system" {
        fn LoadLibraryA(name: *const c_char) -> *mut c_void;
        fn GetProcAddress(handle: *mut c_void, name: *const c_char) -> *mut c_void;
        fn FreeLibrary(handle: *mut c_void) -> i32;
        fn GetLastError() -> u32;
    }
    #[cfg(windows)]
    pub unsafe fn open(path: *const c_char) -> *mut c_void {
        LoadLibraryA(path)
    }
    #[cfg(windows)]
    pub unsafe fn sym(handle: *mut c_void, name: *const c_char) -> *mut c_void {
        GetProcAddress(handle, name)
    }
    #[cfg(windows)]
    pub unsafe fn close(handle: *mut c_void) {
        FreeLibrary(handle);
    }
    #[cfg(windows)]
    pub unsafe fn error() -> String {
        format!("Win32 error {}", GetLastError())
    }
}

struct LoadedExt {
    handle: *mut c_void,
    /// 本库 Init 期间新注册的 C 命令（unload/teardown 先删命令再 dlclose）。
    commands: Vec<String>,
}

thread_local! {
    /// (解释器 inner 地址, 装载路径) → dlopen 句柄。
    static LOADED: RefCell<HashMap<(usize, String), LoadedExt>> =
        RefCell::new(HashMap::new());
    /// 每个解释器已装载的路径（按装载顺序，便于 teardown）。
    static PER_INTERP: RefCell<HashMap<usize, Vec<String>>> =
        RefCell::new(HashMap::new());
}

static REGISTER: Once = Once::new();

/// 进程级注册真实装载/卸载器（幂等）。
pub(crate) fn install() {
    REGISTER.call_once(|| {
        rtcl_core::interp::set_extension_loader(Some(LOADER));
        rtcl_core::interp::set_extension_unloader(Some(UNLOADER));
    });
}

/// 文件名 → Tcl 约定的 Init 符号（`<Pkg>_Init`）。
fn init_symbol(path: &str, prefix: Option<&str>) -> String {
    if let Some(p) = prefix {
        let mut chars = p.chars();
        let name = match chars.next() {
            Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
            None => String::new(),
        };
        return format!("{name}_Init");
    }
    let stem = std::path::Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(path);
    let stem = stem.split('.').next().unwrap_or(stem);
    let stem = stem.strip_prefix("lib").unwrap_or(stem);
    let mut chars = stem.chars();
    let pkg = match chars.next() {
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
        None => stem.to_string(),
    };
    format!("{pkg}_Init")
}

fn loader_fn(interp: &mut Interp, path: &str, prefix: Option<&str>) -> Result<Value, Error> {
    let key = interp as *mut Interp as usize;
    let sym = init_symbol(path, prefix);
    let cpath = CString::new(path)
        .map_err(|_| Error::Msg("load: path contains NUL".to_string()))?;
    let csym = CString::new(sym.as_str())
        .map_err(|_| Error::Msg("load: symbol contains NUL".to_string()))?;

    // 已装载则幂等返回（同 Tcl 对同路径重复 load 的宽容面）。
    let already = LOADED.with(|m| {
        m.try_borrow()
            .ok()
            .is_some_and(|m| m.contains_key(&(key, path.to_string())))
    });
    if already {
        return Ok(Value::empty());
    }

    unsafe {
        let handle = sys::open(cpath.as_ptr());
        if handle.is_null() {
            let msg = sys::error();
            return Err(Error::Msg(format!(
                "couldn't load file \"{path}\": {msg}"
            )));
        }
        let sym_ptr = sys::sym(handle, csym.as_ptr());
        if sym_ptr.is_null() {
            sys::close(handle);
            return Err(Error::Msg(format!(
                "couldn't find symbol \"{sym}\" in \"{path}\""
            )));
        }
        let tcl_ptr = INTERP_BY_INNER.with(|m| m.try_borrow().ok().and_then(|m| m.get(&key).copied()));
        let Some(tcl_ptr) = tcl_ptr else {
            sys::close(handle);
            return Err(Error::Msg(
                "load: interpreter is not registered with the C API".to_string(),
            ));
        };
        let before = crate::commands::command_proc_map(key);
        let init: unsafe extern "C" fn(*mut TclInterp) -> c_int = std::mem::transmute(sym_ptr);
        let rc = init(tcl_ptr);
        if rc != TCL_OK {
            let msg = result_string(tcl_ptr);
            sys::close(handle);
            let detail = if msg.is_empty() {
                format!("initialization returned code {rc}")
            } else {
                msg
            };
            return Err(Error::Msg(format!(
                "couldn't load file \"{path}\": {detail}"
            )));
        }
        let commands: Vec<String> = crate::commands::command_proc_map(key)
            .into_iter()
            .filter(|(name, addr)| before.get(name) != Some(addr))
            .map(|(name, _)| name)
            .collect();
        LOADED.with(|m| {
            if let Ok(mut m) = m.try_borrow_mut() {
                m.insert((key, path.to_string()), LoadedExt { handle, commands });
            }
        });
        PER_INTERP.with(|m| {
            if let Ok(mut m) = m.try_borrow_mut() {
                m.entry(key).or_default().push(path.to_string());
            }
        });
    }
    Ok(Value::empty())
}

fn unloader_fn(interp: &mut Interp, path: &str, _prefix: &str) -> Result<bool, Error> {
    let key = interp as *mut Interp as usize;
    let loaded = LOADED.with(|m| {
        m.try_borrow_mut()
            .ok()
            .and_then(|mut m| m.remove(&(key, path.to_string())))
    });
    let Some(entry) = loaded else {
        return Ok(false);
    };
    PER_INTERP.with(|m| {
        if let Ok(mut m) = m.try_borrow_mut() {
            if let Some(list) = m.get_mut(&key) {
                list.retain(|p| p != path);
            }
        }
    });
    unsafe {
        delete_owned_commands(key, &entry.commands);
        sys::close(entry.handle);
    }
    Ok(true)
}


fn result_string(interp: *mut TclInterp) -> String {
    unsafe {
        let Some(t) = tcl_interp_from_ptr(interp) else {
            return String::new();
        };
        let obj = t.result;
        if obj.is_null() {
            return String::new();
        }
        let p = crate::Tcl_GetStringFromObj(obj, std::ptr::null_mut());
        if p.is_null() {
            String::new()
        } else {
            CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    }
}

/// 卸载前删除本库注册的命令（避免 dlclose 后悬空函数指针）。
unsafe fn delete_owned_commands(key: usize, commands: &[String]) {
    let tcl_ptr = crate::INTERP_BY_INNER.with(|m| m.borrow().get(&key).copied());
    let Some(tcl_ptr) = tcl_ptr else { return };
    for name in commands {
        if let Ok(c) = CString::new(name.as_str()) {
            crate::Tcl_DeleteCommand(tcl_ptr, c.as_ptr());
        }
    }
}

/// 解释器销毁：关闭该解释器装载的全部库。
pub(crate) unsafe fn teardown(interp: *mut TclInterp) {
    if interp.is_null() {
        return;
    }
    let key = inner_key(interp);
    let paths = PER_INTERP.with(|m| m.borrow_mut().remove(&key));
    let Some(paths) = paths else { return };
    for path in paths {
        if let Some(entry) = LOADED.with(|m| m.borrow_mut().remove(&(key, path))) {
            delete_owned_commands(key, &entry.commands);
            sys::close(entry.handle);
        }
    }
}

// 钩子签名与 [`ExtensionLoader`] / [`ExtensionUnloader`] 对齐（fn pointer）。
pub(crate) const LOADER: ExtensionLoader = loader_fn;
pub(crate) const UNLOADER: ExtensionUnloader = unloader_fn;
