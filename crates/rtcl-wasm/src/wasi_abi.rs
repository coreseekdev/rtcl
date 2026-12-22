//! WASI (wasm32-wasip1) C ABI surface — merged from the former `rtcl-wasi`
//! crate. Active only under `#[cfg(target_os = "wasi")]`; the browser/Node
//! JS surface (`js` modules) is compiled out on this target.
//!
//! ABI v0（UTF-8 字节跨界，句柄式调用）：
//! - `rtcl_abi_version() -> u32`
//! - `rtcl_alloc(len) -> *mut u8` / `rtcl_free(ptr, len)`
//! - `rtcl_init(abi) -> u32`（handle；0 = 失败；支持多 handle）
//! - `rtcl_destroy(h) -> i32` / `rtcl_handle_count() -> u32`
//! - `rtcl_eval(h, ptr, len) -> i32`（0=ok / 1=error / 2=参数或状态错）
//! - `rtcl_result_len(h) -> usize` / `rtcl_result_copy(h, out, cap) -> usize`
//! - `rtcl_error_len(h) -> usize` / `rtcl_error_copy(h, out, cap) -> usize`
//! - `rtcl_is_exit(h) -> u32` / `rtcl_exit_code(h) -> i32`
//! - `rtcl_set_step_budget(h, steps) -> i32` / `rtcl_set_recursion_limit(h, depth) -> i32`
//! - `rtcl_resource_stats_len(h) -> usize` / `rtcl_resource_stats_copy(h, out, cap) -> usize`（JSON 快照）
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
    /// 最近一次 rtcl_resource_stats_len 生成的 JSON 快照。
    stats: String,
}

thread_local! {
    /// handle = slot index + 1；释放槽位可复用，首 handle 恒为 1。
    static STATES: std::cell::RefCell<Vec<Option<State>>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn slot_index(handle: u32) -> Option<usize> {
    if handle == 0 {
        None
    } else {
        Some((handle - 1) as usize)
    }
}

fn with_state<R>(handle: u32, f: impl FnOnce(&State) -> R, default: R) -> R {
    let Some(idx) = slot_index(handle) else {
        return default;
    };
    STATES.with(|s| {
        let Ok(s) = s.try_borrow() else {
            return default;
        };
        match s.get(idx).and_then(|slot| slot.as_ref()) {
            Some(st) => f(st),
            None => default,
        }
    })
}

fn with_state_mut<R>(handle: u32, f: impl FnOnce(&mut State) -> R, default: R) -> R {
    let Some(idx) = slot_index(handle) else {
        return default;
    };
    // Take the state out of the slot before running `f`: `f` may execute
    // Tcl and re-enter the WASI ABI (same handle -> slot is None -> default;
    // other handles remain usable). No RefCell borrow is held across `f`.
    let taken = STATES.with(|s| {
        s.try_borrow_mut()
            .ok()
            .and_then(|mut s| s.get_mut(idx).and_then(|slot| slot.take()))
    });
    let Some(mut st) = taken else {
        return default;
    };
    let r = f(&mut st);
    STATES.with(|s| {
        if let Ok(mut s) = s.try_borrow_mut() {
            if let Some(slot) = s.get_mut(idx) {
                *slot = Some(st);
            }
        }
    });
    r
}

fn opt_json(v: Option<u64>) -> String {
    match v {
        Some(n) => n.to_string(),
        None => "null".to_string(),
    }
}

fn resource_stats_json(st: &State) -> String {
    let r = st.interp.debug_view().resource_registers();
    #[cfg(target_arch = "wasm32")]
    let pages = core::arch::wasm32::memory_size(0) as u32;
    #[cfg(not(target_arch = "wasm32"))]
    let pages = 0u32;
    let bytes = u64::from(pages) * 65536;
    let mut issues: Vec<&str> = Vec::new();
    if r.step_budget.is_none() {
        issues.push("step_budget_unlimited");
    }
    if r.stack_used_bytes > r.stack_budget_bytes {
        issues.push("stack_budget_exceeded");
    }
    if r.recursion_limit > 0
        && r.call_depth.saturating_mul(10) >= r.recursion_limit.saturating_mul(8)
    {
        issues.push("recursion_near_limit");
    }
    if r.tcl_limit_exceeded != 0 {
        issues.push("tcl_limit_exceeded");
    }
    if bytes >= 256 * 1024 * 1024 {
        issues.push("memory_high");
    }
    let issue_json = issues
        .iter()
        .map(|i| format!("\"{i}\""))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"abi_version\":{},\"cmd_count\":{},\"step_budget\":{},\"steps_used\":{},\"steps_remaining\":{},\"recursion_limit\":{},\"call_depth\":{},\"nest_depth\":{},\"stack_budget_bytes\":{},\"stack_used_bytes\":{},\"tcl_limit_active\":{},\"tcl_limit_exceeded\":{},\"tcl_command_limit\":{},\"tcl_time_limit_ms\":{},\"memory_pages\":{},\"memory_bytes\":{},\"issues\":[{}]}}",
        RTCL_ABI_VERSION,
        r.cmd_count,
        opt_json(r.step_budget),
        r.steps_used,
        opt_json(r.steps_remaining),
        r.recursion_limit,
        r.call_depth,
        r.nest_depth,
        r.stack_budget_bytes,
        r.stack_used_bytes,
        r.tcl_limit_active,
        r.tcl_limit_exceeded,
        opt_json(r.tcl_command_limit),
        opt_json(r.tcl_time_limit_ms),
        pages,
        bytes,
        issue_json
    )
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
    let state = State {
        interp,
        result: String::new(),
        error: String::new(),
        exit: None,
        stats: String::new(),
    };
    STATES.with(|s| {
        let Ok(mut slots) = s.try_borrow_mut() else {
            return 0;
        };
        if let Some(idx) = slots.iter().position(|slot| slot.is_none()) {
            if let Some(handle) = u32::try_from(idx + 1).ok() {
                slots[idx] = Some(state);
                return handle;
            }
        }
        match u32::try_from(slots.len() + 1) {
            Ok(handle) if handle != 0 => {
                slots.push(Some(state));
                handle
            }
            _ => 0,
        }
    })
}

/// 销毁一个 WASI 解释器 handle；1 = 成功，0 = 无效/已销毁。
#[no_mangle]
pub extern "C" fn rtcl_destroy(handle: u32) -> i32 {
    let Some(idx) = slot_index(handle) else {
        return 0;
    };
    STATES.with(|s| {
        let Ok(mut slots) = s.try_borrow_mut() else {
            return 0;
        };
        match slots.get_mut(idx) {
            Some(slot) if slot.is_some() => {
                *slot = None;
                1
            }
            _ => 0,
        }
    })
}

/// 当前存活 handle 数量（诊断/测试用）。
#[no_mangle]
pub extern "C" fn rtcl_handle_count() -> u32 {
    STATES.with(|s| {
        s.try_borrow()
            .ok()
            .map(|s| s.iter().filter(|slot| slot.is_some()).count() as u32)
            .unwrap_or(0)
    })
}

/// 设置 handle 的 step budget（0 = 不限）；1 = 成功，0 = 无效 handle。
#[no_mangle]
pub extern "C" fn rtcl_set_step_budget(handle: u32, steps: u32) -> i32 {
    with_state_mut(
        handle,
        |st| {
            st.interp.set_max_steps(if steps == 0 {
                None
            } else {
                Some(u64::from(steps))
            });
            1
        },
        0,
    )
}

/// 设置 handle 的递归/嵌套上限；负值视为 1；1 = 成功，0 = 无效 handle。
#[no_mangle]
pub extern "C" fn rtcl_set_recursion_limit(handle: u32, depth: u32) -> i32 {
    with_state_mut(
        handle,
        |st| {
            st.interp.set_max_call_depth(depth as usize);
            1
        },
        0,
    )
}

/// 求值一段脚本（UTF-8 字节）。状态码见模块头。
#[no_mangle]
pub extern "C" fn rtcl_eval(handle: u32, ptr: *const u8, len: usize) -> i32 {
    if ptr.is_null() {
        return STATUS_INVALID;
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let script = match std::str::from_utf8(bytes) {
        Ok(s) => s,
        Err(_) => return STATUS_INVALID,
    };
    with_state_mut(
        handle,
        |st| match st.interp.eval(script) {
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
        },
        STATUS_INVALID,
    )
}

/// 结果文本长度（字节）。
#[no_mangle]
pub extern "C" fn rtcl_result_len(handle: u32) -> usize {
    with_state(handle, |st| st.result.len(), 0)
}

/// 拷贝结果文本到 `out`（最多 `cap` 字节）；返回实际写入长度。
#[no_mangle]
pub extern "C" fn rtcl_result_copy(handle: u32, out: *mut u8, cap: usize) -> usize {
    copy_out(handle, |st| &st.result, out, cap)
}

/// 错误文本长度（字节）。
#[no_mangle]
pub extern "C" fn rtcl_error_len(handle: u32) -> usize {
    with_state(handle, |st| st.error.len(), 0)
}

/// 最近一次求值是否以 Tcl `exit` 结束（1 = 是，0 = 否）。
#[no_mangle]
pub extern "C" fn rtcl_is_exit(handle: u32) -> u32 {
    with_state(handle, |st| u32::from(st.exit.is_some()), 0)
}

/// 最近一次 Tcl `exit ?code?` 的退出码（非 exit 错误返回 0）。
#[no_mangle]
pub extern "C" fn rtcl_exit_code(handle: u32) -> i32 {
    with_state(handle, |st| st.exit.unwrap_or(0), 0)
}

/// 拷贝错误文本到 `out`（最多 `cap` 字节）；返回实际写入长度。
#[no_mangle]
pub extern "C" fn rtcl_error_copy(handle: u32, out: *mut u8, cap: usize) -> usize {
    copy_out(handle, |st| &st.error, out, cap)
}

/// 资源调试快照 JSON 长度（字节）；同时刷新 handle 的快照。
#[no_mangle]
pub extern "C" fn rtcl_resource_stats_len(handle: u32) -> usize {
    with_state_mut(
        handle,
        |st| {
            st.stats = resource_stats_json(st);
            st.stats.len()
        },
        0,
    )
}

/// 拷贝资源调试快照 JSON 到 `out`。
#[no_mangle]
pub extern "C" fn rtcl_resource_stats_copy(handle: u32, out: *mut u8, cap: usize) -> usize {
    copy_out(handle, |st| &st.stats, out, cap)
}

fn copy_out(
    handle: u32,
    pick: impl Fn(&State) -> &String,
    out: *mut u8,
    cap: usize,
) -> usize {
    with_state(
        handle,
        |st| {
            let bytes = pick(st).as_bytes();
            let n = bytes.len().min(cap);
            if out.is_null() || n == 0 {
                return n;
            }
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, n);
            }
            n
        },
        0,
    )
}

pub(crate) use crate::wasi_host as host;
