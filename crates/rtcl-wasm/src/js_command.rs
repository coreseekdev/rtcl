// strict lint 豁免（模块级）：wasm 单线程 JS 互操作胶水——thread_local
// RefCell 回调桶 + HashMap 实例索引为 wasm-bindgen 标准模式，热路径无锁。
#![expect(
    clippy::disallowed_types,
    reason = "wasm 单线程 JS 互操作胶水：RefCell 回调桶 + HashMap 实例索引为 wasm-bindgen 标准模式"
)]

use rtcl_core::Value;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use wasm_bindgen::prelude::*;

thread_local! {
    static NEXT_ID: Cell<u64> = const { Cell::new(0) };
    /// JS callbacks bucketed per interpreter instance.  A dispatch reads
    /// the bucket of the interpreter it runs on (`Interp::host_instance_id`)
    /// — never one a script named: the id used to travel in the wrapper's
    /// body, where any script could type another instance's.
    static JS_COMMANDS: RefCell<HashMap<u64, HashMap<String, js_sys::Function>>> =
        RefCell::new(HashMap::new());
}

/// Allocate a unique id for a new interpreter instance.
pub fn next_interp_id() -> u64 {
    NEXT_ID.with(|id| {
        let v = id.get();
        id.set(v + 1);
        v
    })
}

/// Native command `_js_dispatch <slot> <name> <args...>` — dispatches to the
/// JS callback registered for `name` on *this* interpreter.
///
/// `<slot>` is ignored: it held the interpreter id, and with it a script
/// on one instance reached a callback registered on another
/// (`_js_dispatch <other id> <name>` — the host's callbacks, with their
/// return values). The bucket is now the calling interpreter's own.
///
/// ⑧ 重入哨兵：JIT wasm 调用期间此入口**允许**进入（JS 命令作为叶子
/// 调用是合法模式），但回调里对解释器的任何重入（`RtclHandle::exec`/
/// `dispatch_event`/`register_command` 等导出）会被 `rtcl_vm::interp::
/// jit_call_in_flight` 哨兵以明确错误拒绝——重入检测集中在导出层，
/// 此处不再重复拦截（JIT 于 wasm32 接线后如需收紧可在此补）。
#[expect(
    clippy::result_large_err,
    reason = "rtcl_core::Error 是全解释器统一错误通道——wasm-bindgen 边界直传，不改签名"
)]
pub fn js_dispatch_cmd(
    _interp: &mut rtcl_core::Interp,
    args: &[Value],
) -> rtcl_core::error::Result<Value> {
    if args.len() < 3 {
        return Err(rtcl_core::error::Error::wrong_args(
            "_js_dispatch",
            3,
            args.len(),
        ));
    }

    let interp_id = _interp.host_instance_id();
    let cmd_name = args[2].to_string();

    let callback = JS_COMMANDS.with(|cmds| {
        cmds.borrow()
            .get(&interp_id)
            .and_then(|b| b.get(&cmd_name))
            .cloned()
    });

    match callback {
        Some(func) => {
            let js_args = js_sys::Array::new();
            // __dynmodv2:*（v2 列表值单词协议）：wrapper 体 `{*}$args`
            // 直传——args[3..] 逐词入 JS 参数（\u0001/空白/全 Unicode
            // 保真）。__dynmod:*（v1 遗留形）保持 join 串拆分。
            // lazy-string（§6 转发面）：HostStr 参数直取池串零转码
            // （value_to_js 对原生值保持既有 String() 语义）。
            if cmd_name.starts_with("__dynmodv2:") {
                for arg in &args[3..] {
                    js_args.push(&crate::js_string::value_to_js(arg));
                }
            } else if cmd_name.starts_with("__dynmod:") && args.len() >= 3 {
                let joined = args[args.len() - 1].to_string();
                for part in joined.split('\u{0001}') {
                    js_args.push(&JsValue::from_str(part));
                }
                if js_args.length() == 0 {
                    js_args.push(&JsValue::from_str(""));
                }
            } else {
                for arg in &args[3..] {
                    js_args.push(&crate::js_string::value_to_js(arg));
                }
            }

            let result = func.apply(&JsValue::NULL, &js_args).map_err(|e| {
                let msg = js_error_message(&e);
                rtcl_core::error::Error::runtime(
                    format!("JS command '{}' error: {}", cmd_name, msg),
                    rtcl_core::error::ErrorCode::Generic,
                )
            })?;

            // lazy-string（§6）：JS 返回值免转码入池（HostStr 形态），
            // 含孤立代理的串经 value_from_js 的入口校验有损兜底。
            crate::js_string::value_from_js(&cmd_name, result)
        }
        None => Err(rtcl_core::error::Error::runtime(
            format!("No JS callback registered for '{}'", cmd_name),
            rtcl_core::error::ErrorCode::NotFound,
        )),
    }
}

/// Extract a human-readable message from a thrown JS value.
pub fn js_error_message(e: &JsValue) -> String {
    if let Some(s) = e.as_string() {
        return s;
    }
    if let Some(err) = e.dyn_ref::<js_sys::Error>() {
        if let Some(m) = err.message().as_string() {
            return m;
        }
    }
    // Fall back to JS String() conversion.
    if let Ok(sf) = js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str("String")) {
        if let Ok(s) = js_sys::Function::from(sf).call1(&JsValue::NULL, e) {
            if let Some(s) = s.as_string() {
                return s;
            }
        }
    }
    "unknown JS error".to_string()
}

/// Register a JS callback under `interpId` and create a Tcl proc wrapper that
/// dispatches back to this interpreter's bucket.  `false` when `name`
/// cannot be a command name (braces or backslashes in it: the wrapper
/// spells the name in a braced word).
pub fn register_js_command(
    interp: &mut rtcl_core::Interp,
    interp_id: u64,
    name: &str,
    func: js_sys::Function,
) -> bool {
    if name.is_empty() || name.contains(['{', '}', '\\']) {
        return false;
    }
    JS_COMMANDS.with(|cmds| {
        cmds.borrow_mut()
            .entry(interp_id)
            .or_default()
            .insert(name.to_string(), func);
    });

    // The name goes into the script as one braced word: it is spelled
    // verbatim, whatever else is in it.
    let wrapper = format!(
        "proc {{{name}}} {{args}} {{ _js_dispatch {id} {{{name}}} {{*}}$args }}",
        id = interp_id
    );
    let _ = interp.eval(&wrapper);
    true
}

/// Remove a JS callback and its Tcl proc wrapper. Returns true if it existed.
pub fn unregister_js_command(interp: &mut rtcl_core::Interp, interp_id: u64, name: &str) -> bool {
    if name.is_empty() || name.contains(['{', '}', '\\']) {
        return false;
    }
    let existed = JS_COMMANDS.with(|cmds| {
        cmds.borrow_mut()
            .get_mut(&interp_id)
            .map(|b| b.remove(name).is_some())
            .unwrap_or(false)
    });
    // `rename <name> ""` deletes a proc in Tcl semantics.
    let _ = interp.eval(&format!("rename {{{name}}} \"\""));
    existed
}

/// Drop an interpreter's whole callback bucket (handle drop path).
///
/// 内存审计 2026-11-20 B5 面：桶按 interpId 分隔，但此前没有任何
/// 终点清理——长跑 worker 反复建/弃 `RtclHandle` 时桶按 id 单调增长，
/// 桶里的 `js_sys::Function` 闭包把 JS 侧对象图钉住（GC 不可达回收）。
/// `RtclHandle::drop` 调用（wasm-bindgen 在 JS GC 回收 wrapper 时执行
/// Rust Drop）；显式 `unregister_command`/`unregister_module` 仍按条目
/// 即时清理，两者互补。
pub fn drop_interp_bucket(interp_id: u64) {
    JS_COMMANDS.with(|cmds| {
        cmds.borrow_mut().remove(&interp_id);
    });
}
