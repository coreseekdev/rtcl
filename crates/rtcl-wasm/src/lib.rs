//! rtcl-wasm —— 单一 cdylib，两个 wasm 目标产物（merged from rtcl-wasi）：
//!
//! - `wasm32-unknown-unknown`（浏览器/Node）：wasm-bindgen JS 面
//!   （`RtclHandle`、统一运行时模块/主机命令模块桥、externref lazy-string、
//!   OPFS fs 桥）。
//! - `wasm32-wasip1`（rogo/wasmtime 宿主）：裸 C ABI（`rtcl_init` /
//!   `rtcl_eval` / `rtcl_result_*`，`host.call` 帧协议）——原 rtcl-wasi。
//!
//! 构建轨道（build.sh）：默认轨 = JS 面；`--wasi` =
//! `--no-default-features --features wasi[,jit]` → `pkg/rtcl_wasi.wasm`
//! （产物名保留：外部宿主按名消费）。
//!
//! 共享：ABI 版本常量、JIT Wasm-in-Wasm 运行时（`rtcl-jit` wasm-host：
//! stub 池 / CostOracle / ::rtcl::jit 命令 / 25 个裸 `rtcl_jit_*` 导出）。

/// ABI 版本 export（wasi 蓝本的版本协商模式移植，docs/ABI-OPT-NOTES.md
/// §3a）。pkg 模块与 `www/rtcl-worker.js` 的配对面：worker 加载后
/// 比对，不匹配 → init-error——防 HTTP 缓存旧模块 + 新 worker 的
/// 错配（`?v=` 参数只是缓解，这是硬校验）。
///
/// 编码约定与 `rtcl_jit::abi::ABI_VERSION` 同款：低 16 位 minor /
/// 高 16 位 major（`v2.0 = 0x0002_0000`）。JS 面（wasm-bindgen）与
/// WASI 面（C ABI）共用本常量。
pub const RTCL_ABI_VERSION: u32 = (2 << 16) | 0;

// JIT 的 25 个裸 `extern "C"` `rtcl_jit_*` 导出：两个 wasm 目标共用
// （wasm-bindgen 与 C ABI 互不冲突——不同 target 从不同时链接）。
#[cfg(all(feature = "jit", target_family = "wasm"))]
rtcl_jit::export_wasm_abi!();

// ── JS 面（浏览器 / Node；wasm32-unknown-unknown + native 测试宿主）──────
#[cfg(not(target_os = "wasi"))]
mod clock;
#[cfg(not(target_os = "wasi"))]
mod fs_bridge;
#[cfg(not(target_os = "wasi"))]
pub mod jit_abi;
#[cfg(not(target_os = "wasi"))]
mod js_command;
#[cfg(not(target_os = "wasi"))]
pub mod js_string;
#[cfg(not(target_os = "wasi"))]
mod output;

// ── WASI 面（wasm32-wasip1；原 rtcl-wasi）───────────────────────────────
#[cfg(target_os = "wasi")]
mod wasi_abi;
#[cfg(target_os = "wasi")]
mod wasi_host;

#[cfg(not(target_os = "wasi"))]
use rtcl_core::Interp;
#[cfg(not(target_os = "wasi"))]
use rtcl_vm::interp::runtime_modules::RuntimeModuleCommands;
#[cfg(not(target_os = "wasi"))]
use wasm_bindgen::prelude::*;

#[cfg(not(target_os = "wasi"))]
#[wasm_bindgen]
pub fn rtcl_abi_version() -> u32 {
    RTCL_ABI_VERSION
}

/// 共享线性缓冲基址（fast 接线：宿主据此初始化 site_cache_base 全局、
/// 基址相对写 mailbox。guest 线性内存内偏移，地址生命周期 = 实例）。
#[cfg(all(not(target_os = "wasi"), feature = "jit"))]
#[wasm_bindgen]
pub fn rtcl_guest_mem_base() -> u32 {
    rtcl_jit::wasm_abi::jit_mem_base()
}

#[cfg(not(target_os = "wasi"))]
// strict lint 豁免（ARCH-TODO F3 实测）：wasm-bindgen 的 BindgenedStruct
// 展开条目含 Rc 且按展开项归因——item 级 #[expect] 盖不住（豁免恒
// unfulfilled、lint 照发）；模块级收敛。单线程 JS 互操作标准模式。
#[expect(
    clippy::disallowed_types,
    reason = "wasm-bindgen 宏展开簿记含 Rc：单线程 JS 互操作标准模式（展开项继承模块级 lint 层）"
)]
mod rtcl_handle {
    use super::*;

    /// Collect function-valued properties of a JS object in key order.
    fn js_object_functions(obj: &js_sys::Object) -> Vec<(String, js_sys::Function)> {
        let keys = js_sys::Object::keys(obj);
        let values = js_sys::Object::values(obj);
        let mut out = Vec::new();
        for i in 0..keys.length() {
            let name = keys.get(i).as_string().unwrap_or_default();
            let val = values.get(i);
            if name.is_empty() || !val.is_function() {
                continue;
            }
            out.push((name, js_sys::Function::from(val)));
        }
        out
    }

    /// Register JS callbacks as one runtime module (command-table backend).
    fn register_runtime_module_commands(
        interp: &mut rtcl_core::Interp,
        interp_id: u64,
        module_id: &str,
        entries: Vec<(String, js_sys::Function)>,
    ) -> Result<(), JsValue> {
        let bare = module_id.trim_start_matches("::");
        let mut commands: Vec<(String, Vec<String>)> = Vec::new();
        for (idx, (full_name, func)) in entries.into_iter().enumerate() {
            let internal = format!("__hostmodv2:{bare}:{idx}");
            let _ = js_command::register_js_command(interp, interp_id, &internal, func);
            interp.hide_command(&internal);
            commands.push((
                full_name,
                vec![
                    "_js_dispatch".to_string(),
                    interp_id.to_string(),
                    internal,
                ],
            ));
        }
        interp.register_runtime_module(RuntimeModuleCommands {
            name: bare.to_string(),
            commands,
        });
        Ok(())
    }
    #[cfg(not(target_os = "wasi"))]
    // strict lint 豁免：wasm-bindgen 宏展开的实例簿记含 Rc——单线程 JS
    // 互操作的标准模式，归因到本 item。
    #[expect(
        clippy::disallowed_types,
        reason = "wasm-bindgen 宏展开簿记含 Rc：单线程 JS 互操作标准模式"
    )]
    #[wasm_bindgen]
    pub struct RtclHandle {
        pub(crate) interp: rtcl_core::Interp,
        pub(crate) id: u64,
        /// World-state snapshot baseline (captured by the host after its
        /// stdlib/package prelude is installed, via `worldMarkBaseline`).
        pub(crate) world_baseline: Option<std::collections::BTreeMap<String, String>>,
    }

    #[cfg(not(target_os = "wasi"))]
    // 同上：BindgenedStruct 展开的实例簿记 Rc——单线程 JS 互操作标准模式。
    #[expect(
        clippy::disallowed_types,
        reason = "wasm-bindgen 宏展开簿记含 Rc：单线程 JS 互操作标准模式"
    )]
    #[wasm_bindgen]
    impl RtclHandle {
        #[wasm_bindgen(constructor)]
        pub fn new() -> Result<RtclHandle, JsValue> {
            build_handle(true)
        }

        /// Execute a Tcl script and return the result as a string.
        ///
        /// 返回类型是 JsValue（内容恒为 string，JS 调用方面不变）：lazy-string
        /// 的回传面——宿主起源串（HostStr）直取池中 JsString 零转码；原生串
        /// 走既有 String() 转码。
        pub fn exec(&mut self, code: &str) -> Result<JsValue, JsValue> {
            // ⑧ 重入哨兵：JIT wasm 调用进行中（JS 命令回调里再调 exec），
            // 外层 wasm 帧仍持有解释器——明确拒绝而非未定义行为。
            if rtcl_vm::interp::jit_call_in_flight() {
                return Err(JsValue::from_str(
                    "reentrant execution during JIT call is not supported",
                ));
            }
            self.interp
                .eval(code)
                .map(|v| js_string::value_to_js(&v))
                .map_err(|e| JsValue::from_str(&e.to_string()))
        }

        /// Register a JavaScript function as a Tcl command.
        pub fn register_command(
            &mut self,
            name: &str,
            callback: js_sys::Function,
        ) -> Result<(), JsValue> {
            if rtcl_vm::interp::jit_call_in_flight() {
                return Err(JsValue::from_str(
                    "reentrant registration during JIT call is not supported",
                ));
            }
            if !js_command::register_js_command(&mut self.interp, self.id, name, callback) {
                return Err(JsValue::from_str(
                    "register_command: the name cannot contain braces or backslashes",
                ));
            }
            Ok(())
        }

        /// Register a runtime module backed by JS callbacks. `commands` maps
        /// canonical full Tcl command names (`::ns::cmd`) to JS functions.
        /// Loading (`loadRuntimeModule(name)` or Tcl `load name`) installs
        /// the wrapper commands; unloading removes them. This is the single
        /// wasm module-registration entry (world/package modules and JS host
        /// modules alike).
        #[expect(
            clippy::needless_pass_by_value,
            reason = "JS ABI 面：wasm-bindgen 生成签名即 JS 契约，owned Object 为必要形态"
        )]
        #[wasm_bindgen(js_name = registerRuntimeModule)]
        pub fn register_runtime_module(
            &mut self,
            name: &str,
            commands: js_sys::Object,
        ) -> Result<(), JsValue> {
            if rtcl_vm::interp::jit_call_in_flight() {
                return Err(JsValue::from_str(
                    "reentrant registration during JIT call is not supported",
                ));
            }
            let entries = js_object_functions(&commands);
            register_runtime_module_commands(&mut self.interp, self.id, name, entries)
        }

        #[wasm_bindgen(js_name = loadRuntimeModule)]
        pub fn load_runtime_module(&mut self, name: &str) -> Result<(), JsValue> {
            if rtcl_vm::interp::jit_call_in_flight() {
                return Err(JsValue::from_str(
                    "reentrant module load during JIT call is not supported",
                ));
            }
            self.interp
                .load_runtime_module(name)
                .map(|_| ())
                .map_err(|e| JsValue::from_str(&e))
        }

        #[wasm_bindgen(js_name = unloadRuntimeModule)]
        pub fn unload_runtime_module(&mut self, name: &str) -> Result<bool, JsValue> {
            if rtcl_vm::interp::jit_call_in_flight() {
                return Err(JsValue::from_str(
                    "reentrant module unload during JIT call is not supported",
                ));
            }
            self.interp
                .unload_runtime_module(name)
                .map_err(|e| JsValue::from_str(&e))
        }

        #[wasm_bindgen(js_name = runtimeModules)]
        pub fn runtime_modules(&self) -> js_sys::Array {
            let out = js_sys::Array::new();
            let mut names = self.interp.runtime_module_names();
            names.sort();
            for name in names {
                let obj = js_sys::Object::new();
                let _ = js_sys::Reflect::set(
                    &obj,
                    &JsValue::from_str("name"),
                    &JsValue::from_str(&name),
                );
                let _ = js_sys::Reflect::set(
                    &obj,
                    &JsValue::from_str("loaded"),
                    &JsValue::from_bool(self.interp.runtime_module_loaded(&name)),
                );
                out.push(&obj);
            }
            out
        }

        /// Remove a runtime module declaration (unloading it first if loaded).
        #[wasm_bindgen(js_name = unregisterRuntimeModule)]
        pub fn unregister_runtime_module(&mut self, name: &str) -> Result<bool, JsValue> {
            let bare = name
                .trim_start_matches("::")
                .trim_end_matches(".wasm");
            // Free ALL internal JS callbacks the declaration carries —
            // registration creates them eagerly, so a never-loaded (or
            // already-unloaded) declaration holds its closures in the
            // JS_COMMANDS bucket; only cleaning installed entries left those
            // pinned forever (内存审计 2026-11-20 B5 面).
            let internals = self.interp.runtime_module_internal_commands(bare);
            let removed = self.interp.unregister_runtime_module(bare);
            for internal in internals {
                js_command::unregister_js_command(&mut self.interp, self.id, &internal);
            }
            Ok(removed)
        }

        /// Inject the JS filesystem data plane (git history（原 HANDOFF §10quinter）): the
        /// object's methods serve `open`/`file`/`source`/`glob`/`cd`/`pwd`
        /// — see fs_bridge.rs for the method contract.  The channel protocol
        /// face stays native; a memory-fs or OPFS-worker implementation both
        /// fit the same contract.
        pub fn set_fs(&mut self, fs: js_sys::Object) -> Result<(), JsValue> {
            let impl_ = fs_bridge::JsFs::register(fs);
            self.interp.set_host_fs(Box::new(impl_));
            Ok(())
        }

        /// Register a host-provided dynamic service (`RTCL runtime service
        /// registry`). The callback receives the call arguments as JS values
        /// and returns a Tcl-convertible value.
        #[expect(
            clippy::needless_pass_by_value,
            reason = "JS ABI 面：wasm-bindgen 生成签名即 JS 契约，owned Array 为必要形态"
        )]
        #[expect(
            clippy::result_large_err,
            reason = "rtcl_core::Error 是全解释器统一错误通道——wasm-bindgen 边界直传，不改签名"
        )]
        #[wasm_bindgen(js_name = registerDynamicService)]
        pub fn register_dynamic_service(
            &mut self,
            name: &str,
            abi_version: u32,
            capabilities: js_sys::Array,
            callback: js_sys::Function,
        ) -> Result<(), JsValue> {
            if name.is_empty() {
                return Err(JsValue::from_str("registerDynamicService: empty name"));
            }
            let mut caps = Vec::new();
            for i in 0..capabilities.length() {
                if let Some(s) = capabilities.get(i).as_string() {
                    caps.push(s);
                }
            }
            let owner_name = name.to_string();
            let handler: rtcl_vm::interp::runtime_modules::ServiceHandler =
                std::rc::Rc::new(move |_interp, args| {
                    let js_args = js_sys::Array::new();
                    for arg in args {
                        js_args.push(&js_string::value_to_js(arg));
                    }
                    let result = callback
                        .apply(&JsValue::NULL, &js_args)
                        .map_err(|e| {
                            rtcl_core::error::Error::runtime(
                                format!(
                                    "JS dynamic service '{}' error: {}",
                                    owner_name,
                                    js_command::js_error_message(&e)
                                ),
                                rtcl_core::error::ErrorCode::Generic,
                            )
                        })?;
                    js_string::value_from_js(&owner_name, result)
                });
            self.interp.register_dynamic_service(
                rtcl_vm::interp::runtime_modules::ServiceDescriptor {
                    name: name.to_string(),
                    abi_version,
                    capabilities: caps,
                },
                handler,
            );
            Ok(())
        }

        #[wasm_bindgen(js_name = unregisterDynamicService)]
        pub fn unregister_dynamic_service(&mut self, name: &str) -> bool {
            self.interp.unregister_dynamic_service(name)
        }

        #[wasm_bindgen(js_name = dynamicServices)]
        pub fn dynamic_services(&self) -> js_sys::Array {
            let out = js_sys::Array::new();
            for d in self.interp.dynamic_service_descriptors() {
                let obj = js_sys::Object::new();
                let _ = js_sys::Reflect::set(
                    &obj,
                    &JsValue::from_str("name"),
                    &JsValue::from_str(&d.name),
                );
                let _ = js_sys::Reflect::set(
                    &obj,
                    &JsValue::from_str("abiVersion"),
                    &JsValue::from_f64(d.abi_version as f64),
                );
                let caps = js_sys::Array::new();
                for c in &d.capabilities {
                    caps.push(&JsValue::from_str(c));
                }
                let _ = js_sys::Reflect::set(
                    &obj,
                    &JsValue::from_str("capabilities"),
                    &caps,
                );
                out.push(&obj);
            }
            out
        }

        #[expect(
            clippy::needless_pass_by_value,
            reason = "JS ABI 面：wasm-bindgen 生成签名即 JS 契约，owned Array 为必要形态"
        )]
        #[wasm_bindgen(js_name = callDynamicService)]
        pub fn call_dynamic_service(
            &mut self,
            name: &str,
            args: js_sys::Array,
        ) -> Result<JsValue, JsValue> {
            let mut vals = Vec::with_capacity(args.length() as usize);
            for i in 0..args.length() {
                vals.push(
                    js_string::value_from_js(name, args.get(i))
                        .map_err(|e| JsValue::from_str(&e.to_string()))?,
                );
            }
            let result = self
                .interp
                .call_dynamic_service(name, &vals)
                .map_err(|e| JsValue::from_str(&e.to_string()))?;
            Ok(js_string::value_to_js(&result))
        }

        /// Remove a JS-registered command.
        pub fn unregister_command(&mut self, name: &str) -> Result<bool, JsValue> {
            if rtcl_vm::interp::jit_call_in_flight() {
                return Err(JsValue::from_str(
                    "reentrant unregistration during JIT call is not supported",
                ));
            }
            Ok(js_command::unregister_js_command(
                &mut self.interp,
                self.id,
                name,
            ))
        }

        /// Tcl reader check: is `code` a complete script (braces, quotes and
        /// brackets balanced)?  Web REPLs call this to decide whether to keep
        /// reading continuation lines — the same oracle `info complete` and the
        /// native CLI REPL use (`rtcl_parser::is_complete`).
        pub fn is_complete(&self, code: &str) -> bool {
            rtcl_parser::is_complete_with_options(
                code,
                rtcl_parser::ParseOptions {
                    raw_strings: self.interp.raw_strings(),
                },
            )
        }

        /// Enable/disable the opt-in raw-string syntax on this handle.
        pub fn set_raw_strings(&mut self, enabled: bool) {
            self.interp.set_raw_strings(enabled);
        }

        /// Current raw-string parser mode for this handle.
        pub fn raw_strings(&self) -> bool {
            self.interp.raw_strings()
        }

        /// Arm a step budget: `exec` fails with "eval step budget exceeded"
        /// (Tcl error code `TIMEOUT`) once a script has dispatched more than
        /// `steps` commands, loop iterations and bracket evaluations. `0`
        /// lifts the budget — the default, under which `while {1} {}` runs
        /// for as long as the page lives. Re-arming restarts the count, so
        /// hosts call it before each top-level `exec`. Waiting (`vwait`,
        /// `update`, timers) does not spend steps.
        pub fn set_step_budget(&mut self, steps: u32) {
            self.interp.set_max_steps(if steps == 0 {
                None
            } else {
                Some(u64::from(steps))
            });
        }

        /// Bound recursion and script re-entry: proc calls, and the re-entry
        /// that happens without one (command substitution nesting, trace
        /// callbacks, `unknown` handlers). The default is what fits the
        /// instance's stack with margin — a deeper limit aborts with a stack
        /// overflow instead of the Tcl error, and that leaves the instance
        /// unusable. Lower it freely.
        pub fn set_recursion_limit(&mut self, depth: u32) {
            self.interp.set_max_call_depth(depth as usize);
        }

        /// Route `puts` (stdout) output to a JavaScript callback.
        ///
        /// 注入 rtcl-core 的 `HostConsole` 宿主控制台服务：无 `io` 特性构建
        /// 下 `puts` 的 stdout/stderr 都经该 trait 落到 JS。
        pub fn set_output_handler(&mut self, callback: js_sys::Function) -> Result<(), JsValue> {
            self.interp
                .set_console(Box::new(output::JsConsole::new(callback)));
            Ok(())
        }

        /// Inject an external event (UI action, host callback): queue the
        /// script and immediately pump all ready events. 事件回调脚本的错误
        /// 不静默——收集后以 `Err` 抛给 JS，供 shell 呈现（对应
        /// docs/UI-DSL.md 的 bgerror 回路）。
        pub fn dispatch_event(&mut self, script: &str) -> Result<(), JsValue> {
            if rtcl_vm::interp::jit_call_in_flight() {
                return Err(JsValue::from_str(
                    "reentrant dispatch during JIT call is not supported",
                ));
            }
            self.interp.post_event(script);
            let errors = self.interp.pump_events();
            if errors.is_empty() {
                Ok(())
            } else {
                Err(JsValue::from_str(&errors.join("\n")))
            }
        }

        /// Current interpreter compiled-code epoch (Tier1 fold generation).
        /// Module hot replacement bumps this (see `worldBumpEpoch`), which
        /// invalidates cached bytecode/JIT call sites.
        #[wasm_bindgen(js_name = worldEpoch)]
        pub fn world_epoch(&self) -> u32 {
            self.interp.tier1_epoch() as u32
        }

        /// Bump the compiled-code epoch and return the new value. Hosts call
        /// this on atomic module commit (Smalltalk-style generation swap).
        #[wasm_bindgen(js_name = worldBumpEpoch)]
        pub fn world_bump_epoch(&mut self) -> u32 {
            self.interp.bump_epoch() as u32
        }

        /// Evaluate a prelude/package init script inside the boot-snapshot
        /// window so its compiled bytecode is shared across worlds (parse/
        /// compile once per process; side effects still land in this handle).
        #[wasm_bindgen(js_name = evalPreludeScript)]
        pub fn eval_prelude_script(&mut self, code: &str) -> Result<JsValue, JsValue> {
            if rtcl_vm::interp::jit_call_in_flight() {
                return Err(JsValue::from_str(
                    "reentrant execution during JIT call is not supported",
                ));
            }
            self.interp
                .eval_prelude_script(code)
                .map(|v| js_string::value_to_js(&v))
                .map_err(|e| JsValue::from_str(&e.to_string()))
        }

        /// Capture the current Tcl state as the snapshot baseline. Called by
        /// the world host after package prelude scripts are installed; later
        /// `worldSnapshot` calls return only the delta from that baseline.
        #[wasm_bindgen(js_name = worldMarkBaseline)]
        pub fn world_mark_baseline(&mut self) -> Result<(), JsValue> {
            let map = rtcl_world::snapshot::capture_all(&mut self.interp)
                .map_err(|e| JsValue::from_str(&e.to_string()))?;
            self.world_baseline = Some(map);
            Ok(())
        }

        /// Capture the baseline using a process-wide template cache keyed by
        /// the host's package/init digest: first world computes, later worlds
        /// of the same boot shape clone in sub-millisecond time.
        #[wasm_bindgen(js_name = worldMarkBaselineCached)]
        pub fn world_mark_baseline_cached(&mut self, key: &str) -> Result<(), JsValue> {
            let map = rtcl_world::snapshot::capture_all_cached(&mut self.interp, key)
                .map_err(|e| JsValue::from_str(&e.to_string()))?;
            self.world_baseline = Some(map);
            Ok(())
        }

        /// Export the world's variable/proc delta as a portable Tcl script
        /// (empty when nothing changed since the baseline / first call).
        #[wasm_bindgen(js_name = worldSnapshot)]
        pub fn world_snapshot(&mut self) -> Result<String, JsValue> {
            if self.world_baseline.is_none() {
                self.world_mark_baseline()?;
                return Ok(String::new());
            }
            let base = self.world_baseline.as_ref().expect("baseline set");
            rtcl_world::snapshot::capture_delta(&mut self.interp, base)
                .map_err(|e| JsValue::from_str(&e.to_string()))
        }

        /// Restore a snapshot script produced by `worldSnapshot` into this
        /// handle (used by world restore/fork).
        #[wasm_bindgen(js_name = worldRestore)]
        pub fn world_restore(&mut self, state: &str) -> Result<(), JsValue> {
            rtcl_world::snapshot::restore(&mut self.interp, state)
                .map_err(|e| JsValue::from_str(&e.to_string()))
        }
    }

    /// Shared handle constructor: `load_layers = false` (`newBare`) skips the
    /// std-track word layers (ui/http/log/rules) so a World can source them
    /// from its separately built stdlib wasm package.
    pub(crate) fn build_handle(load_layers: bool) -> Result<RtclHandle, JsValue> {
        build_handle_with_interp_options(load_layers, rtcl_vm::interp::InterpOptions::default())
    }

    /// Build `InterpOptions` from the JS options object:
    /// `{ mounts: [{ prefix: string, fs: object }, ...] }`.  The mount table
    /// is fixed for the handle's lifetime (no runtime mount modification).
    pub(crate) fn build_handle_with_js_options(
        load_layers: bool,
        options: js_sys::Object,
    ) -> Result<RtclHandle, JsValue> {
        js_string::ensure_backing();
        let mounts_val = js_sys::Reflect::get(&options, &JsValue::from_str("mounts"))
            .map_err(|_| JsValue::from_str("rtcl options: failed to read mounts"))?;
        let mut mounts: Vec<(String, Box<dyn rtcl_vm::host::HostFs>)> = Vec::new();
        if !mounts_val.is_undefined() && !mounts_val.is_null() {
            if !js_sys::Array::is_array(&mounts_val) {
                return Err(JsValue::from_str(
                    "rtcl options: mounts must be an array of { prefix, fs }",
                ));
            }
            let arr = js_sys::Array::from(&mounts_val);
            for idx in 0..arr.length() {
                let entry = arr.get(idx);
                if !entry.is_object() {
                    return Err(JsValue::from_str(
                        "rtcl options: mount entry must be an object { prefix, fs }",
                    ));
                }
                let entry_obj: js_sys::Object = entry.into();
                let prefix_val = js_sys::Reflect::get(&entry_obj, &JsValue::from_str("prefix"))
                    .map_err(|_| JsValue::from_str("rtcl options: failed to read mount.prefix"))?;
                let prefix = prefix_val.as_string().ok_or_else(|| {
                    JsValue::from_str("rtcl options: mount.prefix must be a string")
                })?;
                let fs_val = js_sys::Reflect::get(&entry_obj, &JsValue::from_str("fs"))
                    .map_err(|_| JsValue::from_str("rtcl options: failed to read mount.fs"))?;
                if !fs_val.is_object() {
                    return Err(JsValue::from_str(
                        "rtcl options: mount.fs must be a filesystem object",
                    ));
                }
                let fs_obj: js_sys::Object = fs_val.into();
                let jsfs = fs_bridge::JsFs::register(fs_obj);
                mounts.push((prefix, Box::new(jsfs)));
            }
        }
        build_handle_with_interp_options(
            load_layers,
            rtcl_vm::interp::InterpOptions {
                mounts,
                ..Default::default()
            },
        )
    }

    pub(crate) fn build_handle_with_interp_options(
        load_layers: bool,
        options: rtcl_vm::interp::InterpOptions,
    ) -> Result<RtclHandle, JsValue> {
        // lazy-string（§6）：进程级注册 JsStringBacking（幂等）——此后
        // JS 起源串保持 externref 形态，首次字节语义才物化；rtcl-wasm
        // 默认 on 的开关即此注册。
        js_string::ensure_backing();
        let _ = load_layers;
        let mut interp = Interp::new_with_options(options)
            .map_err(|e| JsValue::from_str(&e.to_string()))?;
        // Embedded Tcl command layers are ByteCodeUnit runtime modules:
        // definitions registered here, loaded dynamically by host/Tcl.
        interp.register_builtin_bytecode_modules();
        #[cfg(feature = "oo")]
        // OO is registered as a runtime module but not loaded eagerly: hosts
        // add it on demand via `loadRuntimeModule("oo")` / Tcl `load oo` /
        // `::rtcl::module load oo`, or the first `oo::*` / `info class|object`
        // access autoloads it.  Unload removes the complete OO surface again.
        #[cfg(feature = "oo")]
        rtcl_oo::register(&mut interp);
        let mut handle = RtclHandle {
            interp,
            id: js_command::next_interp_id(),
            world_baseline: None,
        };
        // The interpreter carries its own instance id: the JS dispatch
        // bridge finds its callbacks by it, not by anything a script says.
        handle.interp.set_host_instance_id(handle.id);
        handle
            .interp
            .register_command("_js_dispatch", js_command::js_dispatch_cmd);
        handle.interp.set_clock(Box::new(clock::JsClock));
        // Unkernel-style Wasm-in-Wasm JIT (feature `jit`, wasm targets only):
        // registers the 3-import JS host bridge (`globalThis.__rtclJitHost`),
        // direct `__indirect_function_table` stub pool, CostOracle routing,
        // and the `::rtcl::jit` Tcl command. Falls back cleanly to the
        // interpreter whenever no host JIT is attached (`caps == 0`).
        #[cfg(feature = "jit")]
        {
            jit_abi::install_wasm_jit();
            rtcl_jit::wasm_host::register_jit_command(&mut handle.interp);
        }
        // ui/http/log/rules 词表层是 std 轨（网页 dispatcher 全量面）的
        // 加载面：三者都依赖 json（http.tcl 桥 opts、log.tcl 解码、
        // ui.tcl 序列化）与 open——Core Profile（core feature，json/file
        // 关）构造即失败，故 core 轨只带 stdlib 预置层（Interp::new 的
        // stdlib.tcl）。宿主仍可经 interp() 显式 load_*（自行权衡面）。
        #[cfg(feature = "std-track")]
        if load_layers {
            handle
                .interp
                .load_ui()
                .map_err(|e| JsValue::from_str(&format!("ui.tcl failed to load: {e}")))?;
            handle
                .interp
                .load_http()
                .map_err(|e| JsValue::from_str(&format!("http.tcl failed to load: {e}")))?;
            handle
                .interp
                .load_log()
                .map_err(|e| JsValue::from_str(&format!("log.tcl failed to load: {e}")))?;
            handle
                .interp
                .load_rules()
                .map_err(|e| JsValue::from_str(&format!("rules.tcl failed to load: {e}")))?;
        }
        Ok(handle)
    }
}

/// Construct a handle without the embedded ui/http/log/rules word layers
/// (World host loads them from the separately built stdlib wasm package).
#[cfg(not(target_os = "wasi"))]
#[wasm_bindgen]
pub fn rtcl_new_handle_bare() -> Result<RtclHandle, JsValue> {
    rtcl_handle::build_handle(false)
}

/// Construct a handle from a JS options object
/// (`{ mounts: [{ prefix, fs }, ...] }`).  Mounts are attached before
/// interpreter boot; the mount table is fixed for the handle's lifetime.
#[cfg(not(target_os = "wasi"))]
#[wasm_bindgen]
pub fn rtcl_new_handle_with_options(options: js_sys::Object) -> Result<RtclHandle, JsValue> {
    rtcl_handle::build_handle_with_js_options(true, options)
}

/// Bare handle variant of [`rtcl_new_handle_with_options`].
#[cfg(not(target_os = "wasi"))]
#[wasm_bindgen]
pub fn rtcl_new_handle_bare_with_options(options: js_sys::Object) -> Result<RtclHandle, JsValue> {
    rtcl_handle::build_handle_with_js_options(false, options)
}

#[cfg(not(target_os = "wasi"))]
pub use rtcl_handle::RtclHandle;

/// Handle 终点：清掉本解释器在 `JS_COMMANDS` 里的回调桶（内存审计
/// 2026-11-20 B5 面）。wasm-bindgen 在 JS GC 回收 wrapper 对象时执行
/// Rust Drop——桶里的 `js_sys::Function` 不再钉住 JS 侧对象图；长跑
/// worker 反复建/弃 handle 时桶不再按 id 单调增长。条目级即时清理
/// 仍由 `unregister_command`/`unregisterRuntimeModule` 提供，两者互补。
#[cfg(not(target_os = "wasi"))]
impl Drop for RtclHandle {
    fn drop(&mut self) {
        js_command::drop_interp_bucket(self.id);
    }
}

/// Native-side API (not exported to JS — this impl block deliberately carries
/// no `#[wasm_bindgen]`). Gives Rust hosts the same power the crate uses
/// internally in `RtclHandle::new()` — registering native `CommandFunc`s —
/// plus full interpreter configuration, so a host embedding rtcl does not
/// need to maintain a parallel binding stack.
#[cfg(not(target_os = "wasi"))]
impl RtclHandle {
    /// Direct access to the underlying interpreter, e.g.
    /// `handle.interp().register_command("my.cmd", my_cmd_func)`.
    pub fn interp(&mut self) -> &mut Interp {
        &mut self.interp
    }
}

#[cfg(all(test, not(target_os = "wasi")))]
mod native_tests {
    use super::*;
    use rtcl_core::Value;

    #[test]
    fn native_host_can_register_rust_commands() {
        let mut handle = RtclHandle::new().expect("handle");
        handle
            .interp()
            .register_command("hj_double", |_interp, args| {
                let n = args[1].as_int().unwrap_or(0);
                Ok(Value::from_int(n * 2))
            });
        // Rust 宿主面走 interp().eval：exec 的返回已是 JsValue（JS 边界
        // 面，非 wasm32 目标上 wasm-bindgen 的 cast 层不可用——0.2.129
        // 的非 wasm stub 对 JsValue 构造一律 panic，与本 crate 其余
        // js_sys 路径一致）。
        assert_eq!(
            handle
                .interp()
                .eval("hj_double 21")
                .expect("eval")
                .to_string(),
            "42"
        );
    }

    // wasm 面 utf-8 恒定钉（encsys 批）：wasm32 编译面 initial_system_encoding
    // 走 cfg(target_family = "wasm") 常量分支（"utf-8" 字面量，不读 env——
    // wasm32 无 locale 语义）。本测试在 native 窗验证 interp 构造后
    // `encoding system` 查询 = 推导函数值（同源一致性），wasm 分支本体由
    // wasm32 构建门（quick-gates run wasm32）+ 本 cfg 门测试双钉。
    #[test]
    fn system_encoding_face_is_consistent_and_utf8_on_wasm() {
        let mut handle = RtclHandle::new().expect("handle");
        let sys = handle
            .interp()
            .eval("fconfigure stdout -encoding")
            .expect("eval")
            .to_string();
        assert_eq!(sys, rtcl_vm::encoding::initial_system_encoding());
        // wasm32 目标的常量分支（编译期钉；native 构建为空）。
        #[cfg(target_family = "wasm")]
        assert_eq!(sys, "utf-8");
    }

    #[test]
    fn native_registration_is_isolated_from_js_bridge() {
        let mut handle = RtclHandle::new().expect("handle");
        handle.interp().register_command("mk", |_interp, args| {
            Ok(Value::from_str(&format!("native<{}>", args[1].as_str())))
        });
        assert_eq!(
            handle.interp().eval("mk x").expect("eval").to_string(),
            "native<x>"
        );
        // _js_dispatch (registered internally) still present: host
        // bridges register hidden from `info commands` (tclsh's visible
        // :: surface is the canonical 101), so probe the tables.
        assert_eq!(
            handle
                .interp()
                .eval("namespace which -command _js_dispatch")
                .expect("eval")
                .to_string(),
            "::_js_dispatch"
        );
    }

    #[cfg(feature = "oo")]
    #[test]
    fn oo_module_is_dynamically_addable_and_removable() {
        let mut handle = RtclHandle::new().expect("handle");
        let interp = handle.interp();
        assert!(!interp.runtime_module_loaded("oo"));
        assert_eq!(
            interp.eval("namespace exists ::oo").expect("eval").to_string(),
            "0"
        );
        assert!(interp.load_runtime_module("oo").expect("load oo"));
        assert!(interp.runtime_module_loaded("oo"));
        assert_eq!(
            interp
                .eval("oo::class create DynOo; set i [DynOo new]; info object class $i")
                .expect("eval")
                .to_string(),
            "::DynOo"
        );
        assert!(interp.unload_runtime_module("oo").expect("unload oo"));
        assert_eq!(
            interp.eval("namespace exists ::oo").expect("eval").to_string(),
            "0"
        );
        // First `oo::*` dispatch autoloads the registered module.
        assert_eq!(
            interp
                .eval("list [catch {oo::class create AutoOo}] [namespace exists ::oo]")
                .expect("eval")
                .to_string(),
            "0 1"
        );
    }

    #[test]
    fn raw_strings_handle_api_and_completeness() {
        let mut handle = RtclHandle::new().expect("handle");
        assert!(!handle.raw_strings());
        let script = "set s \"\"\"raw $x [bad] {\"\"\"";
        assert!(handle.interp().eval(script).is_err());
        assert!(handle.is_complete("\"\"\"abc"));
        handle.set_raw_strings(true);
        assert!(handle.raw_strings());
        assert!(!handle.is_complete("\"\"\"abc"));
        assert!(handle.is_complete("\"\"\"a\"\"\""));
        assert_eq!(
            handle.interp().eval(script).expect("eval").to_string(),
            "raw $x [bad] {"
        );
        handle.set_raw_strings(false);
        assert!(handle.interp().eval(script).is_err());
    }
}
