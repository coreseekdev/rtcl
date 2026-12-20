//! `Tcl_DoOneEvent`：把 rtcl 的单步事件泵暴露给 C 宿主。
//!
//! `Tcl_CreateEventSource`/`QueueEvent` 等可插拔 notifier 面不在本子集内
//! （rtcl 的事件泵是内建实现，无外部 source 注册表），对应槽保持 null。
//! `Tcl_SetMaxBlockTime` 不影响 rtcl 的泵调度，未导出。

use std::os::raw::c_int;

pub const TCL_WINDOW_EVENTS: c_int = 1 << 2;
pub const TCL_FILE_EVENTS: c_int = 1 << 3;
pub const TCL_TIMER_EVENTS: c_int = 1 << 4;
pub const TCL_IDLE_EVENTS: c_int = 1 << 5;

#[no_mangle]
pub unsafe extern "C" fn Tcl_DoOneEvent(flags: c_int) -> c_int {
    let Some(interp) = crate::channel::current_interp() else {
        return 0;
    };
    let Some(t) = crate::tcl_interp_from_ptr(interp) else {
        return 0;
    };
    let non_idle = TCL_WINDOW_EVENTS | TCL_FILE_EVENTS | TCL_TIMER_EVENTS;
    let idle_only = flags & TCL_IDLE_EVENTS != 0 && flags & non_idle == 0;
    match rtcl_core::interp::commands::event::do_one_event(&mut t.interp, idle_only) {
        Ok(true) => 1,
        Ok(false) => 0,
        Err(_) => -1,
    }
}

pub(crate) fn fill_events(s: &mut crate::stubs_generated::TclStubs) {
    s.slots[115] = Tcl_DoOneEvent as *const () as *const std::os::raw::c_void;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    unsafe fn eval(interp: *mut crate::TclInterp, s: &str) -> String {
        let c = std::ffi::CString::new(s).unwrap();
        crate::Tcl_EvalEx(interp, c.as_ptr(), -1, 0);
        let o = crate::Tcl_GetObjResult(interp);
        let p = crate::Tcl_GetStringFromObj(o, std::ptr::null_mut());
        if p.is_null() {
            String::new()
        } else {
            CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    }

    #[test]
    fn do_one_event_fires_timer() {
        unsafe {
            let interp = crate::Tcl_CreateInterp();
            eval(interp, "after 0 {set ::ev_fired 1}");
            let mut fired = 0;
            for _ in 0..50 {
                fired += Tcl_DoOneEvent(0);
                if fired > 0 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            assert!(fired > 0, "no event fired");
            assert_eq!(eval(interp, "set ::ev_fired"), "1");
            crate::Tcl_DeleteInterp(interp);
        }
    }
}
