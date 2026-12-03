mod js_command;
mod fs_bridge;
mod clock;
mod output;
pub mod jit_abi;
pub mod js_string;

use wasm_bindgen::prelude::*;
use rtcl_core::Interp;
use rtcl_vm::interp::capture::capture_event_script;
use rtcl_vm::interp::commands::dynmod::DynAbi;

/// ABI 版本 export（wasi 蓝本的版本协商模式移植，docs/ABI-OPT-NOTES.md
/// §3a）。pkg 模块与 `www/rtcl-worker.js` 的配对面：worker 加载后
/// 比对，不匹配 → init-error——防 HTTP 缓存旧模块 + 新 worker 的
/// 错配（`?v=` 参数只是缓解，这是硬校验）。
///
/// 编码约定与 `rtcl_jit::abi::ABI_VERSION` 同款：低 16 位 minor /
/// 高 16 位 major（`v2.0 = 0x0002_0000`）。pkg 的 wasm-bindgen 面与
/// JIT 发射面同仓同发布，取单一版本空间（同值常量，独立声明避免
/// 引擎依赖——jit_abi.rs 的 ERR_SENTINEL 同款处理）。
pub const RTCL_ABI_VERSION: u32 = (2 << 16) | 0;

#[wasm_bindgen]
pub fn rtcl_abi_version() -> u32 {
    RTCL_ABI_VERSION
}

/// wasm panic hook：panic 消息写 window.__wasm_panic（IAB 环境抓
/// console 困难；设计器调试口，release 保留无害）。
#[cfg(target_arch = "wasm32")]
fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let msg = info
            .to_string()
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n");
        // `globalThis` 同时覆盖 window 与 worker（设计器把解释器放进
        // module worker；worker 里没有 window，旧写法会静默丢掉 panic）。
        let _ = js_sys::eval(&format!("globalThis.__wasm_panic = \"{msg}\""));
    }));
}

#[wasm_bindgen]
pub struct RtclHandle {
    interp: Interp,
    id: u64,
    /// design_load 序号：给每次载入的脚本追加唯一尾注，强制
    /// parse/bytecode 缓存 miss——设计捕获必须走解释路径的分派尾
    /// （缓存命中在 wasm JIT 下绕过 dispatch_values，capture 为空，
    /// D-M3 画布实锤：命中 0 / miss 12）。设计加载非性能路径。
    design_seq: u64,
}

#[wasm_bindgen]
impl RtclHandle {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Result<RtclHandle, JsValue> {
        // lazy-string（§6）：进程级注册 JsStringBacking（幂等）——此后
        // JS 起源串保持 externref 形态，首次字节语义才物化；rtcl-wasm
        // 默认 on 的开关即此注册。
        js_string::ensure_backing();
        let mut handle = RtclHandle {
            interp: Interp::new(),
            id: js_command::next_interp_id(),
            design_seq: 0,
        };
        // The interpreter carries its own instance id: the JS dispatch
        // bridge finds its callbacks by it, not by anything a script says.
        handle.interp.set_host_instance_id(handle.id);
        #[cfg(target_arch = "wasm32")]
        install_panic_hook();
        handle.interp.register_command("_js_dispatch", js_command::js_dispatch_cmd);
        handle.interp.set_clock(Box::new(clock::JsClock));
        // wasm32 JIT 接线（feature `jit`）：进程级 proc-body 钩子——
        // wasmi 在 wasm32 内执行编译体（池/协议与原生路径同源；⑧
        // 重入哨兵在导出层拒绝 JIT 窗口内的 JS 重入）。
        #[cfg(feature = "jit")]
        rtcl_jit::proc_exec::install();
        // ui/http/log/rules/design 词表层是 std 轨（网页 dispatcher 全量面）的
        // 加载面：三者都依赖 json（http.tcl 桥 opts、log.tcl 解码、
        // ui.tcl 序列化）与 open——Core Profile（core feature，json/file
        // 关）构造即失败，故 core 轨只带 stdlib 预置层（Interp::new 的
        // stdlib.tcl）。宿主仍可经 interp() 显式 load_*（自行权衡面）。
        #[cfg(feature = "std-track")]
        {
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
            handle
                .interp
                .load_design()
                .map_err(|e| JsValue::from_str(&format!("design.tcl failed to load: {e}")))?;
        }
        Ok(handle)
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
    pub fn register_command(&mut self, name: &str, callback: js_sys::Function) -> Result<(), JsValue> {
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

    /// Declare a host-instantiated extension module (the wasm `load`).
    ///
    /// The side wasm module is instantiated by the JS host ahead of time
    /// (web assembly cannot dlopen); `exports` is an object whose
    /// function-valued properties become the module's commands.  A Tcl
    /// `load <name>` (or `load <name>.wasm`) then installs
    /// `::<name>::<export>` commands that dispatch to those functions —
    /// `unload <name>` removes them.  Function results convert to Tcl
    /// values via JS String(); arguments arrive as strings.
    pub fn register_module(&mut self, name: &str, exports: js_sys::Object) -> Result<(), JsValue> {
        if rtcl_vm::interp::jit_call_in_flight() {
            return Err(JsValue::from_str(
                "reentrant registration during JIT call is not supported",
            ));
        }
        let mut commands: Vec<(String, Vec<String>)> = Vec::new();
        let keys = js_sys::Object::keys(&exports);
        for i in 0..keys.length() {
            let key = keys.get(i);
            let fname = key.as_string().unwrap_or_default();
            let val = js_sys::Object::values(&exports).get(i);
            if !val.is_function() {
                continue;
            }
            let func = js_sys::Function::from(val);
            // Internal registration name: unique per module+command.
            // v2 前缀：dispatch 逐词透传（__dynmod: = v1 join 拆分，
            // 兼容旧宿主）。
            let internal = format!("__dynmodv2:{}:{}", name, fname);
            // The wrapper is only ever invoked through the words below.
            let _ = js_command::register_js_command(&mut self.interp, self.id, &internal, func);
            // The internal wrapper is invokable but invisible: not part
            // of the Tcl surface.  The dispatch words of the public face
            // (`::name::cmd`, installed by `load`); the second is a slot
            // the bridge ignores.
            self.interp.hide_command(&internal);
            commands.push((fname, vec![
                "_js_dispatch".to_string(),
                self.id.to_string(),
                internal,
            ]));
        }
        if commands.is_empty() {
            return Err(JsValue::from_str(
                "register_module: exports object has no function-valued properties",
            ));
        }
        // v2 协议（列表值单词 + 前置词数）——二进制/Unicode 安全
        self.interp.register_dyn_module_v2(name, rtcl_vm::interp::commands::dynmod::DynModuleDef { commands, abi: DynAbi::V2List });
        Ok(())
    }

    /// Drop a module declaration (and any commands a `load` installed).
    pub fn unregister_module(&mut self, name: &str) -> Result<bool, JsValue> {
        let bare = name.trim_start_matches("::").trim_end_matches(".wasm");
        // Free ALL internal JS callbacks the declaration carries —
        // `register_module` creates them eagerly, so a never-loaded (or
        // already-unloaded) declaration holds its exports' closures in
        // the JS_COMMANDS bucket; only cleaning `installed` entries left
        // those pinned forever (内存审计 2026-11-20 B5 面).
        for internal in self.interp.dyn_module_internal_commands(bare) {
            js_command::unregister_js_command(&mut self.interp, self.id, &internal);
        }
        Ok(self.interp.unregister_dyn_module(bare))
    }

    /// Inject the JS filesystem data plane (HANDOFF §10quinter): the
    /// object's methods serve `open`/`file`/`source`/`glob`/`cd`/`pwd`
    /// — see fs_bridge.rs for the method contract.  The channel protocol
    /// face stays native; a memory-fs or OPFS-worker implementation both
    /// fit the same contract.
    pub fn set_fs(&mut self, fs: js_sys::Object) -> Result<(), JsValue> {
        let impl_ = fs_bridge::JsFs::register(fs);
        self.interp.set_host_fs(Box::new(impl_));
        Ok(())
    }

    /// Remove a JS-registered command.
    pub fn unregister_command(&mut self, name: &str) -> Result<bool, JsValue> {
        if rtcl_vm::interp::jit_call_in_flight() {
            return Err(JsValue::from_str(
                "reentrant unregistration during JIT call is not supported",
            ));
        }
        Ok(js_command::unregister_js_command(&mut self.interp, self.id, name))
    }

    /// Tcl reader check: is `code` a complete script (braces, quotes and
    /// brackets balanced)?  Web REPLs call this to decide whether to keep
    /// reading continuation lines — the same oracle `info complete` and the
    /// native CLI REPL use (`rtcl_parser::is_complete`).
    pub fn is_complete(&self, code: &str) -> bool {
        rtcl_parser::is_complete(code)
    }

    /// Arm a step budget: `exec` fails with "eval step budget exceeded"
    /// (Tcl error code `TIMEOUT`) once a script has dispatched more than
    /// `steps` commands, loop iterations and bracket evaluations. `0`
    /// lifts the budget — the default, under which `while {1} {}` runs
    /// for as long as the page lives. Re-arming restarts the count, so
    /// hosts call it before each top-level `exec`. Waiting (`vwait`,
    /// `update`, timers) does not spend steps.
    pub fn set_step_budget(&mut self, steps: u32) {
        self.interp.set_max_steps(if steps == 0 { None } else { Some(u64::from(steps)) });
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

    /// 设计器加载（docs/UI-DESIGNER.md §3 天窗①③，D-M2a wasm 桥）：
    /// capture_arm_next 武装下一次顶层 eval → eval(script)（编译+VM
    /// 真实解释路径——树走查直呼对多行 braced 实参有既有参数错位分歧，
    /// 设计加载一律走 eval）→ capture_take 取记录 → 逐条
    /// capture_event_script 走 post_event + pump_events 泵入
    /// `::rtcl::design::__capture` 累积 IR → `::rtcl::design::to_json`
    /// 返回 JSON 数组串。eval/事件泵失败以 Err 带错误文本抛给 JS。
    pub fn design_load(&mut self, script: &str) -> Result<String, JsValue> {
        if rtcl_vm::interp::jit_call_in_flight() {
            return Err(JsValue::from_str(
                "reentrant execution during JIT call is not supported",
            ));
        }
        // 每轮载入 = 一份新 IR：先清 Tcl 侧累积（Rust 侧缓冲由
        // capture_take 自清）。
        self.interp
            .eval("::rtcl::design::reset")
            .map_err(|e| JsValue::from_str(&e.to_string()))?;
        self.interp.capture_arm_next();
        // 尾注唯一化：强制缓存 miss → 解释路径 → dispatch_values 分派尾
        // 捕获（wasm JIT 缓存命中绕过分派尾，见 RtclHandle.design_seq 注）。
        // 尾注是注释不产生命令/记录；字节 span 对原文全部有效（追加在尾）。
        self.design_seq += 1;
        let script = format!("{script}\n# design-load #{}\n", self.design_seq);
        let evaled = self.interp.eval(&script);
        // eval 失败也解除武装并取走缓冲——不留武装态污染下一次 exec。
        let records = self.interp.capture_take();
        evaled.map_err(|e| JsValue::from_str(&e.to_string()))?;
        for rec in &records {
            self.interp.post_event(&capture_event_script(rec));
        }
        let errors = self.interp.pump_events();
        if !errors.is_empty() {
            return Err(JsValue::from_str(&errors.join("\n")));
        }
        self.interp
            .eval("::rtcl::design::to_json")
            .map(|v| v.to_string())
            .map_err(|e| JsValue::from_str(&e.to_string()))
    }

    /// 设计器 catalog 出口（D-M2a wasm 桥）：`::ui::catalog_json` 的
    /// JSON 对象串——每个 kind 的 normspec 投影为
    /// `opt → {kind, meta, default}`（检视器 form schema 的源头）。
    pub fn design_catalog_json(&mut self) -> Result<String, JsValue> {
        if rtcl_vm::interp::jit_call_in_flight() {
            return Err(JsValue::from_str(
                "reentrant execution during JIT call is not supported",
            ));
        }
        self.interp
            .eval("::ui::catalog_json")
            .map(|v| v.to_string())
            .map_err(|e| JsValue::from_str(&e.to_string()))
    }
}

/// Handle 终点：清掉本解释器在 `JS_COMMANDS` 里的回调桶（内存审计
/// 2026-11-20 B5 面）。wasm-bindgen 在 JS GC 回收 wrapper 对象时执行
/// Rust Drop——桶里的 `js_sys::Function` 不再钉住 JS 侧对象图；长跑
/// worker 反复建/弃 handle 时桶不再按 id 单调增长。条目级即时清理
/// 仍由 `unregister_command`/`unregister_module` 提供，两者互补。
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
impl RtclHandle {
    /// Direct access to the underlying interpreter, e.g.
    /// `handle.interp().register_command("my.cmd", my_cmd_func)`.
    pub fn interp(&mut self) -> &mut Interp {
        &mut self.interp
    }
}

#[cfg(test)]
mod native_tests {
    use super::*;
    use rtcl_core::Value;

    // 设计器桥测试宿主：wasm 特性面无 regexp（外置 dynmod，页面经
    // regexpmod.js 注入）——原生测试用纯 Tcl 桩放行 ui::* 的路径校验；
    // _ui 桥同为 noop（本组测试只关心 capture/JSON 面，不接渲染器）。
    // new() 无差别装 JsClock（wasm 宿主时钟）——原生换回 NativeClock：
    // pump_events 的事件循环要读时钟，js_sys::Date::now 在非 wasm32 目标
    // 直接 panic（error 路径的 JsValue::from_str 同理——错误文本分支只
    // 能在 wasm/浏览器面验证）。
    fn design_handle() -> RtclHandle {
        let mut handle = RtclHandle::new().expect("handle");
        handle.interp().set_clock(Box::new(rtcl_vm::host::NativeClock));
        handle
            .interp()
            .eval("proc ::regexp {args} { return 1 }")
            .expect("stub regexp");
        handle
            .interp()
            .eval("proc _ui {args} { return }")
            .expect("noop _ui");
        handle
    }

    #[test]
    fn design_load_returns_ir_json() {
        let mut handle = design_handle();
        let json = handle
            .design_load("ui::surface .s -title Counter\nui::button .s.b -text Hi\n")
            .expect("design_load");
        assert!(json.starts_with('[') && json.ends_with(']'), "{json}");
        // 行号/原文/argv 投影（argv = 求值后的全量实参，含命令词——
        // capture 分派点的 argv 形状，IR/JSON 原样携带）
        assert!(json.contains("\"line\":1"), "{json}");
        assert!(json.contains("\"text\":\"ui::surface .s -title Counter\""), "{json}");
        assert!(
            json.contains("\"argv\":[\"ui::surface\",\".s\",\"-title\",\"Counter\"]"),
            "{json}"
        );
        assert!(json.contains("\"text\":\"ui::button .s.b -text Hi\""), "{json}");
        // 每轮载入重置累积：第二次只含本轮记录
        let json2 = handle
            .design_load("ui::text .s.t -text hi\n")
            .expect("reload");
        assert!(!json2.contains("ui::surface"), "{json2}");
        assert!(json2.contains("\"text\":\"ui::text .s.t -text hi\""), "{json2}");
    }

    #[test]
    fn design_load_empty_and_slot_gap() {
        let mut handle = design_handle();
        // 空脚本 → 空数组（每轮载入重置累积的空态形状）
        let json = handle.design_load("").expect("design_load");
        assert_eq!(json, "[]", "{json}");
        // 已知取舍（capture.rs 模块注）：顶层 slot 快路径（set/incr）
        // 不产生记录；argv 为求值后的值（$a → "1"），text 为原文。
        let json2 = handle
            .design_load("ui::surface .s\nset a 1\nui::text .s.t -text $a\n")
            .expect("design_load");
        assert!(!json2.contains("\"text\":\"set a 1\""), "{json2}");
        assert!(json2.contains("\"text\":\"ui::text .s.t -text $a\""), "{json2}");
        assert!(
            json2.contains("\"argv\":[\"ui::text\",\".s.t\",\"-text\",\"1\"]"),
            "{json2}"
        );
    }

    #[test]
    fn design_catalog_json_lists_kinds() {
        let mut handle = design_handle();
        let json = handle.design_catalog_json().expect("catalog_json");
        assert!(json.starts_with('{') && json.ends_with('}'), "{json}");
        assert!(
            json.contains("\"Button\":{\"text\":{\"kind\":\"string\",\"meta\":[],\"default\":\"\"}"),
            "{json}"
        );
        // enum 词表在 meta（kind 与 meta 是独立字段）
        assert!(
            json.contains("\"variant\":{\"kind\":\"enum\",\"meta\":[\"primary\",\"borderless\"],\"default\":\"\"}"),
            "{json}"
        );
        // 布局公共选项合入每个 kind 的 spec
        assert!(json.contains("\"weight\":{\"kind\":\"number\""), "{json}");
    }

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
            handle.interp().eval("hj_double 21").expect("eval").to_string(),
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
        handle
            .interp()
            .register_command("mk", |_interp, args| {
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
}
