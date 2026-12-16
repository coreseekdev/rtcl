//! wasm32 JIT 接线（feature `jit`）：Unkernel-style Wasm-in-Wasm 宿主桥。
//!
//! - 25 个裸 `rtcl_jit_*` ABI 导出由 crate 根统一发射（lib.rs →
//!   `rtcl_jit::export_wasm_abi!()`，与 WASI target 共享）——本模块只是
//!   JS-target 桥：inline_js 四函数（caps/compile/free/invoke）转发到
//!   `globalThis.__rtclJitHost`，以及 `RtclHandle` 上的
//!   `jit_compile_fn / jit_compile_module / jit_compile_app / jit_cost /
//!   jit_set_mode / jit_stats` 方法面。
//! - 旧的手工 `rtcl_jit_session_begin/end` + `jit_import_spec` +
//!   `jit_session_bind` 遗留面（legacy_abi，~371 行）已删除——被
//!   `rtcl-jit::wasm_abi` 的会话栈完全取代（2026-12-03，无外部用户，
//!   不做兼容保留）。

#[cfg(feature = "jit")]
use crate::RtclHandle;
#[cfg(feature = "jit")]
use wasm_bindgen::prelude::*;

// ── Unkernel-style Wasm-in-Wasm host bridge (`feature = "jit"`) ──────────────
// NOTE: the 25 bare `rtcl_jit_*` ABI exports are emitted once at the crate
// root (lib.rs → `rtcl_jit::export_wasm_abi!()`) so the WASI target surface
// shares them; this module is the JS-target bridge only.

#[cfg(all(feature = "jit", target_family = "wasm"))]
#[wasm_bindgen(inline_js = "
export function rtcl_jit_host_caps() {
    const h = globalThis.__rtclJitHost;
    return h ? (h.caps() >>> 0) : 0;
}
export function rtcl_jit_host_compile(ptr, len, slot, flags) {
    const h = globalThis.__rtclJitHost;
    return h ? (h.compile(ptr >>> 0, len >>> 0, slot >>> 0, flags >>> 0) | 0) : -1;
}
export function rtcl_jit_host_free(slot) {
    const h = globalThis.__rtclJitHost;
    if (h) h.free(slot >>> 0);
}
export function rtcl_jit_host_invoke(slot, entry_idx) {
    const h = globalThis.__rtclJitHost;
    return h ? (h.invoke(slot >>> 0, entry_idx | 0) | 0) : -1;
}
export function rtcl_jit_host_invoke_fast(entry, slot, argc, argv) {
    const h = globalThis.__rtclJitHost;
    if (!h) return 0n;
    return h.invokeFast(entry | 0, slot >>> 0, argc | 0, argv >>> 0);
}
")]
extern "C" {
    fn rtcl_jit_host_caps() -> u32;
    fn rtcl_jit_host_compile(ptr: usize, len: usize, slot: u32, flags: u32) -> i32;
    fn rtcl_jit_host_free(slot: u32);
    fn rtcl_jit_host_invoke(slot: u32, entry_idx: i32) -> i32;
    fn rtcl_jit_host_invoke_fast(entry: i32, slot: i32, argc: i32, argv: i32) -> i64;
}

#[cfg(feature = "jit")]
pub(crate) fn install_wasm_jit() {
    #[cfg(target_family = "wasm")]
    {
        fn bridge_caps() -> u32 {
            rtcl_jit_host_caps()
        }
        fn bridge_compile(ptr: *const u8, len: usize, slot: u32, flags: u32) -> i32 {
            rtcl_jit_host_compile(ptr as usize, len, slot, flags)
        }
        fn bridge_free(slot: u32) {
            rtcl_jit_host_free(slot)
        }
        fn bridge_invoke(slot: u32, entry_idx: i32) -> i32 {
            // SAFETY: `rtcl_jit_host_invoke` is the inline-JS dispatcher — a
            // pure JS call into the bound compiled entry, no guest state.
            #[allow(unsafe_code)]
            unsafe {
                rtcl_jit_host_invoke(slot, entry_idx)
            }
        }
        rtcl_jit::wasm_host::install(rtcl_jit::wasm_host::HostBridge {
            caps: bridge_caps,
            compile: bridge_compile,
            free: bridge_free,
        });
        rtcl_jit::wasm_host::set_trampoline_invoke(bridge_invoke);
        fn bridge_invoke_fast(entry: i32, slot: i32, argc: i32, argv: i32) -> i64 {
            // SAFETY: inline-JS dispatcher——调绑定 module_fast_entry 多值
            // 导出，rc 经 mailbox+4 回传，返回 val BigInt。
            #[allow(unsafe_code)]
            unsafe {
                rtcl_jit_host_invoke_fast(entry, slot, argc, argv)
            }
        }
        rtcl_jit::wasm_abi::set_fast_invoke(bridge_invoke_fast);
    }
}

#[cfg(feature = "jit")]
#[wasm_bindgen]
impl RtclHandle {
    /// Compile a single Tcl `proc` (`fn`) into an independent `.wasm` module
    /// and bind it into the guest `__indirect_function_table` slot pool.
    pub fn jit_compile_fn(&mut self, proc_name: &str) -> Result<JsValue, JsValue> {
        let sum = rtcl_jit::wasm_host::compile_fn_in_interp(&mut self.interp, proc_name)
            .map_err(|e| JsValue::from_str(&e))?;
        Ok(JsValue::from_str(&format!(
            "unit fn name {} bytes {} entries {} slot {}",
            sum.name,
            sum.bytes,
            sum.compiled_entries,
            sum.slot.map(|s| s as i64).unwrap_or(-1),
        )))
    }

    /// Compile all eligible procs in a Tcl namespace into **one** independent
    /// `module` `.wasm` binary and bind every member proc to its slot entry.
    pub fn jit_compile_module(&mut self, namespace: &str) -> Result<JsValue, JsValue> {
        let sum = rtcl_jit::wasm_host::compile_module_in_interp(&mut self.interp, namespace)
            .map_err(|e| JsValue::from_str(&e))?;
        Ok(JsValue::from_str(&format!(
            "unit module name {} bytes {} entries {} skipped {} slot {}",
            sum.name,
            sum.bytes,
            sum.compiled_entries,
            sum.skipped_entries,
            sum.slot.map(|s| s as i64).unwrap_or(-1),
        )))
    }

    /// Compile a full Tcl application script (`app`: top-level + procs) into
    /// **one** independent `.wasm` binary and execute its top-level entry.
    pub fn jit_compile_app(&mut self, name: &str, script: &str) -> Result<JsValue, JsValue> {
        let (_sum, val) = rtcl_jit::wasm_host::compile_and_run_app(&mut self.interp, name, script)
            .map_err(|e| JsValue::from_str(&e))?;
        Ok(crate::js_string::value_to_js(&val))
    }

    /// Query the dual-version cost model report for a named `proc`.
    pub fn jit_cost(&mut self, proc_name: &str) -> Result<JsValue, JsValue> {
        let report = rtcl_jit::wasm_host::cost_report_for_proc(&mut self.interp, proc_name)
            .map_err(|e| JsValue::from_str(&e))?;
        Ok(JsValue::from_str(&report))
    }

    /// Set JIT routing mode: `"auto"`, `"interp"`, or `"wasm"`.
    pub fn jit_set_mode(&mut self, mode: &str) -> Result<(), JsValue> {
        let m = match mode {
            "auto" => rtcl_jit::cost::JitMode::Auto,
            "interp" => rtcl_jit::cost::JitMode::ForceInterpret,
            "wasm" => rtcl_jit::cost::JitMode::ForceWasm,
            other => {
                return Err(JsValue::from_str(&format!(
                    "unknown jit mode '{other}': expected auto|interp|wasm"
                )));
            }
        };
        rtcl_jit::wasm_host::set_mode(m);
        Ok(())
    }

    /// Return current JIT runtime stats as a Tcl-dict-formatted string.
    pub fn jit_stats(&self) -> JsValue {
        let st = rtcl_jit::wasm_host::stats();
        let mode_s = match st.mode {
            rtcl_jit::cost::JitMode::Auto => "auto",
            rtcl_jit::cost::JitMode::ForceInterpret => "interp",
            rtcl_jit::cost::JitMode::ForceWasm => "wasm",
        };
        JsValue::from_str(&format!(
            "available {} caps {} mode {} compiled_fns {} compiled_modules {} \
             compiled_apps {} compile_failures {} active_slots {} evictions {} \
             wasm_calls {} interp_calls {} demotions {} total_bytes {} stdlib_procs {}",
            if (st.caps & rtcl_jit::wasm_host::CAP_AVAILABLE) != 0 {
                1
            } else {
                0
            },
            st.caps,
            mode_s,
            st.compiled_fns,
            st.compiled_modules,
            st.compiled_apps,
            st.compile_failures,
            st.active_slots,
            st.evictions,
            st.wasm_calls,
            st.interp_calls,
            st.demotions,
            st.total_bytes,
            st.stdlib_procs,
        ))
    }
}
