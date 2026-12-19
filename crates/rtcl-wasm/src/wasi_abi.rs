//! WASI (wasm32-wasip1) C ABI surface — merged from the former `rtcl-wasi`
//! crate. Active only under `#[cfg(target_os = "wasi")]`; the browser/Node
//! JS surface (`js` modules) is compiled out on this target.
//!
//! ABI v0（UTF-8 字节跨界，句柄式调用）：
//! - `rtcl_abi_version() -> u32`
//! - `rtcl_alloc(len) -> *mut u8` / `rtcl_free(ptr, len)`
//! - `rtcl_init(abi) -> u32`（handle；0 = 失败）
//! - `rtcl_eval(h, ptr, len) -> i32`（0=ok / 1=error / 2=参数或状态错）
//! - `rtcl_result_len(h) -> usize` / `rtcl_result_copy(h, out, cap) -> usize`
//! - `rtcl_error_len(h) -> usize` / `rtcl_error_copy(h, out, cap) -> usize`
//! - `rtcl_is_exit(h) -> u32` / `rtcl_exit_code(h) -> i32`
//!
//! JIT（feature `jit`）：宿主以 `rtcl_jit_host` import 模块提供
//! `jit_caps / jit_compile / jit_free / jit_invoke` 四函数（unkernel 式
//! Wasm-in-Wasm；caps==0 干净回落解释器）。

use crate::RTCL_ABI_VERSION;
use rtcl_core::host::HostClock;
use rtcl_core::Interp;

#[cfg(feature = "jit")]
pub(crate) mod jit {
    // NOTE: the 25 bare `rtcl_jit_*` ABI exports are emitted once at the
    // crate root (lib.rs → `rtcl_jit::export_wasm_abi!()`), shared by both
    // wasm targets. This module is the WASI bridge only.

    #[cfg(target_family = "wasm")]
    #[link(wasm_import_module = "rtcl_jit_host")]
    extern "C" {
        pub fn jit_caps() -> u32;
        pub fn jit_compile(ptr: *const u8, len: usize, table_slot: u32, flags: u32) -> i32;
        pub fn jit_free(table_slot: u32);
        pub fn jit_invoke(table_slot: u32, entry_idx: i32) -> i32;
        pub fn jit_invoke_fast(entry: i32, slot: i32, argc: i32, argv: i32) -> i64;
    }

    pub fn install(interp: &mut rtcl_core::Interp) {
        #[cfg(target_family = "wasm")]
        {
            fn bridge_caps() -> u32 {
                unsafe { jit_caps() }
            }
            fn bridge_compile(ptr: *const u8, len: usize, slot: u32, flags: u32) -> i32 {
                unsafe { jit_compile(ptr, len, slot, flags) }
            }
            fn bridge_free(slot: u32) {
                unsafe { jit_free(slot) }
            }
            fn bridge_invoke(slot: u32, entry_idx: i32) -> i32 {
                unsafe { jit_invoke(slot, entry_idx) }
            }
            fn bridge_invoke_fast(entry: i32, slot: i32, argc: i32, argv: i32) -> i64 {
                unsafe { jit_invoke_fast(entry, slot, argc, argv) }
            }
            rtcl_jit::wasm_host::install(rtcl_jit::wasm_host::HostBridge {
                caps: bridge_caps,
                compile: bridge_compile,
                free: bridge_free,
            });
            rtcl_jit::wasm_host::set_trampoline_invoke(bridge_invoke);
            rtcl_jit::wasm_abi::set_fast_invoke(bridge_invoke_fast);
        }
        rtcl_jit::wasm_host::register_jit_command(interp);
    }
}

/// examine bridge 词表（guest 内 Tcl；http 字节码模块由 `load_runtime_module("http")` 提供）。
const WASI_BRIDGE: &str = include_str!("../tcl/wasi-bridge.tcl");

const STATUS_OK: i32 = 0;
const STATUS_ERROR: i32 = 1;
const STATUS_INVALID: i32 = 2;

struct WasiClock;

impl HostClock for WasiClock {
    fn now_ms(&self) -> f64 {
        host::host_call(&[b"clock.now-ms"])
            .ok()
            .and_then(|b| String::from_utf8_lossy(&b).parse().ok())
            .unwrap_or(0.0)
    }

    fn sleep_ms(&self, ms: u64) -> Result<(), String> {
        host::host_call(&[b"clock.sleep", ms.to_string().as_bytes()])
            .map(|_| ())
            .map_err(|e| format!("clock.sleep: {e}"))
    }
}

struct State {
    interp: Interp,
    result: String,
    error: String,
    /// 最近一次 `rtcl_eval` 是否以 Tcl `exit` 结束，以及退出码。
    exit: Option<i32>,
}

thread_local! {
    static STATE: std::cell::RefCell<Option<State>> = const { std::cell::RefCell::new(None) };
}

/// 解释器 ABI 版本（宿主加载时必须相等）。
///
/// v0 语义：单整数即**主版本**（接受 `== 1`）。将来扩展时低 16 位作次版本、
/// 高 16 位作主版本。与 JS 面（js 模块）共用 crate 根的 [`crate::RTCL_ABI_VERSION`]。
#[no_mangle]
pub extern "C" fn rtcl_abi_version() -> u32 {
    RTCL_ABI_VERSION
}

/// 共享线性缓冲基址（fast 接线：宿主据此初始化 site_cache_base 全局、
/// 基址相对写 mailbox）。非 jit 轨无共享缓冲——恒 0。
#[no_mangle]
pub extern "C" fn rtcl_guest_mem_base() -> u32 {
    #[cfg(feature = "jit")]
    {
        rtcl_jit::wasm_abi::jit_mem_base()
    }
    #[cfg(not(feature = "jit"))]
    {
        0
    }
}

/// 分配 `len` 字节缓冲（宿主把脚本/数据写进去后交回）。
#[no_mangle]
pub extern "C" fn rtcl_alloc(len: usize) -> *mut u8 {
    let mut buf = Vec::<u8>::with_capacity(len);
    let ptr = buf.as_mut_ptr();
    std::mem::forget(buf);
    ptr
}

/// 释放 [`rtcl_alloc`] 的缓冲（`len` 必须与分配时一致）。
#[no_mangle]
pub extern "C" fn rtcl_free(ptr: *mut u8, len: usize) {
    if ptr.is_null() {
        return;
    }
    unsafe {
        drop(Vec::from_raw_parts(ptr, 0, len));
    }
}

/// 初始化解释器：`abi` 必须等于 [`RTCL_ABI_VERSION`]；返回 handle（v0 恒为 1），
/// 0 = 失败。同时装配 guest 词层：http.tcl（native 契约）+ `__rtcl_http` 桥 +
/// `host::*` 原语；JIT 构建下注册 Wasm-in-Wasm 运行时（caps==0 回落解释器）。
#[no_mangle]
pub extern "C" fn rtcl_init(abi: u32) -> u32 {
    if abi != RTCL_ABI_VERSION {
        return 0;
    }
    STATE.with(|s| {
        let mut interp = Interp::new();
        host::register(&mut interp);
        interp.set_clock(Box::new(WasiClock));
        #[cfg(feature = "jit")]
        jit::install(&mut interp);
        // 词层失败仅警告（对齐 rtcl-native::net::install 的纪律：不静默但也
        // 不因可选词层失败阻断解释器本体）。
        if let Err(e) = interp.load_runtime_module("http").map(|_| ()) {
            eprintln!("rtcl-wasi: warning: http word layer failed to load: {e}");
        }
        if let Err(e) = interp.eval(WASI_BRIDGE) {
            eprintln!("rtcl-wasi: warning: http guest bridge failed to load: {e}");
        }
        *s.borrow_mut() = Some(State {
            interp,
            result: String::new(),
            error: String::new(),
            exit: None,
        });
    });
    1
}

/// 求值一段脚本（UTF-8 字节）。状态码见模块头。
#[no_mangle]
pub extern "C" fn rtcl_eval(_handle: u32, ptr: *const u8, len: usize) -> i32 {
    if ptr.is_null() {
        return STATUS_INVALID;
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let script = match std::str::from_utf8(bytes) {
        Ok(s) => s,
        Err(_) => return STATUS_INVALID,
    };
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        let Some(st) = s.as_mut() else {
            return STATUS_INVALID;
        };
        match st.interp.eval(script) {
            Ok(v) => {
                st.result = v.as_str().to_string();
                st.error.clear();
                st.exit = None;
                STATUS_OK
            }
            Err(e) => {
                // `exit` 是控制流，不应把错误文本当成普通错误打印；宿主可
                // 在 `rtcl_eval` 返回非零后查 `rtcl_is_exit` / `rtcl_exit_code`。
                st.exit = if e.is_exit() {
                    Some(e.message_text().trim().parse::<i32>().unwrap_or(0))
                } else {
                    None
                };
                st.error = e.to_string();
                st.result.clear();
                STATUS_ERROR
            }
        }
    })
}

/// 结果文本长度（字节）。
#[no_mangle]
pub extern "C" fn rtcl_result_len(_handle: u32) -> usize {
    STATE.with(|s| s.borrow().as_ref().map_or(0, |st| st.result.len()))
}

/// 拷贝结果文本到 `out`（最多 `cap` 字节）；返回实际写入长度。
#[no_mangle]
pub extern "C" fn rtcl_result_copy(_handle: u32, out: *mut u8, cap: usize) -> usize {
    copy_out(|st| &st.result, out, cap)
}

/// 错误文本长度（字节）。
#[no_mangle]
pub extern "C" fn rtcl_error_len(_handle: u32) -> usize {
    STATE.with(|s| s.borrow().as_ref().map_or(0, |st| st.error.len()))
}

/// 最近一次求值是否以 Tcl `exit` 结束（1 = 是，0 = 否）。
#[no_mangle]
pub extern "C" fn rtcl_is_exit(_handle: u32) -> u32 {
    STATE.with(|s| {
        s.borrow()
            .as_ref()
            .map_or(0, |st| u32::from(st.exit.is_some()))
    })
}

/// 最近一次 Tcl `exit ?code?` 的退出码（非 exit 错误返回 0）。
#[no_mangle]
pub extern "C" fn rtcl_exit_code(_handle: u32) -> i32 {
    STATE.with(|s| s.borrow().as_ref().and_then(|st| st.exit).unwrap_or(0))
}

/// 拷贝错误文本到 `out`（最多 `cap` 字节）；返回实际写入长度。
#[no_mangle]
pub extern "C" fn rtcl_error_copy(_handle: u32, out: *mut u8, cap: usize) -> usize {
    copy_out(|st| &st.error, out, cap)
}

fn copy_out(pick: impl Fn(&State) -> &String, out: *mut u8, cap: usize) -> usize {
    STATE.with(|s| {
        let s = s.borrow();
        let Some(st) = s.as_ref() else {
            return 0;
        };
        let bytes = pick(st).as_bytes();
        let n = bytes.len().min(cap);
        if out.is_null() || n == 0 {
            return n;
        }
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, n);
        }
        n
    })
}

pub(crate) use crate::wasi_host as host;
