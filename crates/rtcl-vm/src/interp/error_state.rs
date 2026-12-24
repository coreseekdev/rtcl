//! In-flight error state — the single owner of the mutable error protocol
//! (`errorInfo` accumulation, errorstack, pending frames, options payload).
//!
//! Ownership rule (docs/ARCH-BOUNDARIES.md): this module owns the fields.
//! Other modules access them through `Interp::error_state` during the
//! migration window; new code must use the methods below.  The state is
//! **cold** (only touched on an error path); it must never be embedded in
//! `Error`, `Value`, or `CallFrame` (see tests/arch_budgets.rs).

use crate::types::{fn_rows, mut_methods, ref_methods};
use crate::value::Value;

/// Saved log-event window (trace callback / eval isolation): the six
/// fields constructs save around nested evaluation.  Missing variants
/// (subst/raised) are restored only when the caller asked to save them.
#[derive(Debug, Default, Clone)]
pub struct SavedLogState {
    info: Option<String>,
    fresh: bool,
    subst: Option<bool>,
    raised: Option<bool>,
    pending_top: Option<(String, usize, Option<usize>)>,
    pending_chain: Vec<(String, usize)>,
}

/// One INNER-entry payload.  Tcl keeps the inner context as a Tcl list of
/// object references (`TclGetInnerContext` appends the operand-stack
/// objects without stringifying them); stringification happens only when
/// the errorstack is actually rendered.  Keeping the words as Values here
/// avoids eagerly serializing huge argument lists on the error path.
#[derive(Debug)]
pub enum InnerEntry {
    Text(String),
    List(Vec<Value>),
}

/// `-errorstack` accumulator (INNER/CALL/UP) — owned by ErrorState.
#[derive(Debug, Default)]
pub struct ErrorStack {
    /// INNER entry body.
    inner: Option<InnerEntry>,
    /// One-shot INNER form parked by `error`/`return -level 0`.
    pending_inner: Option<String>,
    /// CALL/UP entries accumulated while unwinding.
    calls: Vec<String>,
    /// Whether the last call_proc error came from body execution.
    call_body: bool,
    /// Active `uplevel` level deltas (stack).
    uplevel: Vec<(usize, usize)>,
}

// 新编译一律宽形，errorstack 词随指令形走（9.1 `tclCompile.c` 指令
// 表：`loadScalar1`→`loadScalar`、`storeScalar1`→`storeScalar`、
// `incrScalar1Imm`→`incrScalarImm`、`invokeStk1`→`invokeStk`；8.6
// 的词形随 8.6 编译器走）。只认已知的操作码词族——`syntax`/
// `returnImm`/命令词列表原样返回。
pub fn op_word_91(w: &str) -> String {
    const FAMILIES: &str = "loadScalar loadArray storeScalar storeArray incrScalar incrArray lappendScalar lappendArray unsetScalar unsetArray invokeStk";
    for f in FAMILIES.split(' ') {
        match w.strip_prefix(f) {
            Some("1" | "4") => return f.to_string(),
            // perf-lint:expect(PERF012, reason = "flag-name construction in cold trace introspection")
            Some("1Imm" | "4Imm") => return format!("{f}Imm"),
            _ => {}
        }
    }
    w.to_string()
}

impl ErrorStack {
    mut_methods! {
        pub fn set_inner(s, v: Option<String>) -> () {
            s.inner = v.map(InnerEntry::Text);
        }
    }

    // Trace-callback direct-eval INNER shape adaptation: strip a leading
    // `invokeStk`/`invokeStk1` opcode word so the recorded inner context
    // is the plain command words (lazy for the List representation).
    mut_methods! {
        /// Trace-callback direct-eval INNER shape adaptation: strip a leading
        /// `invokeStk`/`invokeStk1` opcode word so the recorded inner context
        /// is the plain command words (lazy for the List representation).
        pub fn strip_invoke_stk_prefix(s) -> () {
            match &mut s.inner {
                Some(InnerEntry::Text(text)) => {
                    for p in ["invokeStk ", "invokeStk1 "] {
                        if let Some(rest) = text.strip_prefix(p) {
                            *text = rest.to_string();
                            break;
                        }
                    }
                }
                Some(InnerEntry::List(vs)) => {
                    if vs
                        .first()
                        .is_some_and(|f| matches!(f.as_str(), "invokeStk" | "invokeStk1"))
                    {
                        vs.remove(0);
                    }
                }
                None => {}
            }
        }
    }

    ref_methods! {
        pub fn pending_inner_deref(s) -> Option<&str> {
            s.pending_inner.as_deref()
        }
        pub fn call_body(s) -> bool {
            s.call_body
        }
        pub fn uplevel_last(s) -> Option<&(usize, usize)> {
            s.uplevel.last()
        }
    }
    mut_methods! {
        pub fn set_pending_inner(s, v: Option<String>) -> () {
            s.pending_inner = v;
        }
        pub fn clear_calls(s) -> () {
            s.calls.clear();
        }
        pub fn push_call(s, v: String) -> () {
            s.calls.push(v);
        }
        pub fn set_call_body(s, v: bool) -> () {
            s.call_body = v;
        }
        pub fn push_uplevel(s, v: (usize, usize)) -> () {
            s.uplevel.push(v);
        }
        pub fn pop_uplevel(s) -> () {
            s.uplevel.pop();
        }
    }

    /// Single owner of the log event's INNER entry: an explicit
    /// raise-site form (`pending_inner`, returnImm/syntax) wins, else the
    /// caller-selected hint/default (`invokeStk <words|text>`).
    /// Single owner of the log event's INNER entry: an explicit
    /// raise-site form (`pending_inner`, returnImm/syntax) wins, else the
    /// caller-selected hint/default (`invokeStk <words|text>`).
    pub fn record_inner<F: FnOnce() -> InnerEntry>(
        &mut self,
        hint: Option<InnerEntry>,
        default: F,
    ) {
        let form = match self.pending_inner.take() {
            Some(p) => InnerEntry::Text(op_word_91(&p)),
            None => hint.unwrap_or_else(default),
        };
        self.inner = Some(form);
    }

    // `-errorstack` value: flat `[INNER, body, CALL, name, ...]`.
    ref_methods! {
        /// `-errorstack` value: flat `[INNER, body, CALL, name, ...]`.
        pub fn render(s) -> String {
            let mut el: Vec<Value> = Vec::new();
            if let Some(inner) = &s.inner {
                el.push(Value::from_str("INNER"));
                el.push(match inner {
                    InnerEntry::Text(text) => Value::from_str(text),
                    InnerEntry::List(vs) => Value::from_list(vs),
                });
            }
            for c in &s.calls {
                el.push(Value::from_str(c));
            }
            Value::from_list(&el).as_str().to_string()
        }
    }
}

/// Mutable error state carried by one interpreter.
///
/// Field names are historical (kept during the mechanical migration) and
/// mirror tclBasic.c's `errInfo` / error-stack machinery.  A later batch
/// makes them private and moves the writers behind methods.
#[derive(Debug, Default)]
pub struct ErrorState {
    /// Accumulated `errorInfo` of the currently propagating error.
    err_info: Option<String>,
    /// Suppress the next script-harness frame append.
    err_fresh: bool,
    /// Raise site installed ::errorCode itself.
    err_code_raised: bool,
    /// `-data` partial-read payload (consumed once by catch/options).
    err_data: Option<String>,
    /// `return` 的合并剩余选项（returnOpts——C 同名物：-code/-level 摘
    /// 除后的未知键与 -errorstack/-errorinfo 显式形，词序在案）。catch
    /// 渲染 options 时前置消费（Tcl_GetReturnOptions 的 DuplicateObj
    /// 面）；下一次 `return` 整体重置。
    return_extra: Vec<(String, Value)>,
    /// `-during` chained completion options (consumed once).
    err_during: Option<String>,
    /// Line of the last erroring command recorded by a harness.
    err_line: usize,
    /// Error came through a command-substitution unit boundary.
    err_from_subst: bool,
    /// Deferred enclosing-command frame (text, unit line, unit-relative).
    err_pending_top: Option<(String, usize, Option<usize>)>,
    /// Chain carrier when a pending top is displaced (e8/e9).
    err_pending_chain: Vec<(String, usize)>,
    /// Source marker for `err_pending_top` (unit boundary vs expr).
    err_pending_unit_frame: bool,
    /// Error originated in the runtime expr evaluator's bracket operand.
    err_expr_origin: bool,
    /// `-errorstack` accumulator (single owner).
    pub stack: ErrorStack,
    /// Skip the next error log event (`return -level 0 -errorinfo` site).
    err_skip_log: bool,
    /// Next log event must set INNER and clear the stack.
    err_force_inner: bool,
    /// Next errorInfo frame uses `while executing` rather than `invoked`.
    err_while_exec: bool,
}

impl ErrorState {
    pub fn new() -> Self {
        Self {
            err_line: 1,
            ..Self::default()
        }
    }
}

impl ErrorState {
    ref_methods! {
        pub fn err_fresh(s) -> bool {
            s.err_fresh
        }
        pub fn err_code_raised(s) -> bool {
            s.err_code_raised
        }
        pub fn err_skip_log(s) -> bool {
            s.err_skip_log
        }
        pub fn info(s) -> Option<&str> {
            s.err_info.as_deref()
        }
        pub fn info_clone(s) -> Option<String> {
            s.err_info.clone()
        }
        pub fn info_slot(s) -> &Option<String> {
            &s.err_info
        }
        pub fn info_is_some(s) -> bool {
            s.err_info.is_some()
        }
        pub fn info_is_none(s) -> bool {
            s.err_info.is_none()
        }
        pub fn pending_top_line(s) -> Option<usize> {
            s.err_pending_top.as_ref().map(|p| p.1)
        }
        pub fn pending_top_rel_line(s) -> Option<usize> {
            s.err_pending_top.as_ref().and_then(|p| p.2)
        }
        pub fn pending_top_is_some(s) -> bool {
            s.err_pending_top.is_some()
        }
        pub fn err_line(s) -> usize {
            s.err_line
        }
        pub fn data(s) -> Option<&str> {
            s.err_data.as_deref()
        }
        pub fn during(s) -> Option<&str> {
            s.err_during.as_deref()
        }
    }
    #[allow(dead_code)]
    pub fn pending_top(&self) -> Option<&(String, usize, Option<usize>)> {
        self.err_pending_top.as_ref()
    }
    mut_methods! {
        pub fn set_err_fresh(s, v: bool) -> () {
            s.err_fresh = v;
        }
        pub fn take_err_fresh(s) -> bool {
            std::mem::take(&mut s.err_fresh)
        }
        pub fn set_err_code_raised(s, v: bool) -> () {
            s.err_code_raised = v;
        }
        pub fn set_err_skip_log(s, v: bool) -> () {
            s.err_skip_log = v;
        }
        pub fn take_err_skip_log(s) -> bool {
            std::mem::take(&mut s.err_skip_log)
        }
        pub fn set_err_while_exec(s, v: bool) -> () {
            s.err_while_exec = v;
        }
        pub fn take_err_while_exec(s) -> bool {
            std::mem::take(&mut s.err_while_exec)
        }
        pub fn set_err_pending_unit_frame(s, v: bool) -> () {
            s.err_pending_unit_frame = v;
        }
        pub fn take_err_pending_unit_frame(s) -> bool {
            std::mem::take(&mut s.err_pending_unit_frame)
        }
        pub fn set_err_force_inner(s, v: bool) -> () {
            s.err_force_inner = v;
        }
        pub fn take_err_force_inner(s) -> bool {
            std::mem::take(&mut s.err_force_inner)
        }
        pub fn set_err_from_subst(s, v: bool) -> () {
            s.err_from_subst = v;
        }
        pub fn take_err_from_subst(s) -> bool {
            std::mem::take(&mut s.err_from_subst)
        }
        pub fn set_err_expr_origin(s, v: bool) -> () {
            s.err_expr_origin = v;
        }
        pub fn take_err_expr_origin(s) -> bool {
            std::mem::take(&mut s.err_expr_origin)
        }
        pub fn info_mut(s) -> &mut Option<String> {
            &mut s.err_info
        }
        pub fn take_info(s) -> Option<String> {
            s.err_info.take()
        }
        pub fn set_err_info(s, v: Option<String>) -> () {
            s.err_info = v;
        }
        pub fn take_pending_top(s) -> Option<(String, usize, Option<usize>)> {
            s.err_pending_top.take()
        }
        pub fn set_pending_top(s, v: Option<(String, usize, Option<usize>)>) -> () {
            s.err_pending_top = v;
        }
        pub fn clear_pending_top(s) -> () {
            s.err_pending_top = None;
        }
        pub fn clear_pending_chain(s) -> () {
            s.err_pending_chain.clear();
        }
        pub fn take_pending_chain(s) -> Vec<(String, usize)> {
            std::mem::take(&mut s.err_pending_chain)
        }
        pub fn set_pending_chain(s, v: Vec<(String, usize)>) -> () {
            s.err_pending_chain = v;
        }
        pub fn push_pending_chain(s, v: (String, usize)) -> () {
            s.err_pending_chain.push(v);
        }
        pub fn set_err_line(s, v: usize) -> () {
            s.err_line = v;
        }
        pub fn take_data(s) -> Option<String> {
            s.err_data.take()
        }
        pub fn set_data(s, v: Option<String>) -> () {
            s.err_data = v;
        }
        pub fn take_return_extra(s) -> Vec<(String, Value)> {
            std::mem::take(&mut s.return_extra)
        }
        pub fn set_during(s, v: Option<String>) -> () {
            s.err_during = v;
        }
        pub fn take_payload(s) -> (Option<String>, Option<String>) {
            (s.err_data.take(), s.err_during.take())
        }
    }
    /// Save/restore the log bits transferred with cross-interp results.
    /// Save/restore the log bits transferred with cross-interp results.
    pub fn restore_info_fresh_raised(
        &mut self,
        (info, fresh, raised): (Option<String>, bool, bool),
    ) -> () {
        self.err_info = info;
        self.err_fresh = fresh;
        self.err_code_raised = raised;
    }

    // Save the log-event fields around a nested evaluation window.
    mut_methods! {
        /// Save the log-event fields around a nested evaluation window.
        pub fn save_log_state(s, with_subst: bool, with_raised: bool) -> SavedLogState {
            SavedLogState {
                info: s.err_info.take(),
                fresh: std::mem::take(&mut s.err_fresh),
                subst: with_subst.then(|| std::mem::take(&mut s.err_from_subst)),
                raised: with_raised.then(|| std::mem::take(&mut s.err_code_raised)),
                pending_top: s.err_pending_top.take(),
                pending_chain: std::mem::take(&mut s.err_pending_chain),
            }
        }
    }

    mut_methods! {
        pub fn restore_log_state(s, prev: SavedLogState) -> () {
            s.err_info = prev.info;
            s.err_fresh = prev.fresh;
            s.err_from_subst = prev.subst.unwrap_or(s.err_from_subst);
            s.err_code_raised = prev.raised.unwrap_or(s.err_code_raised);
            s.err_pending_top = prev.pending_top;
            s.err_pending_chain = prev.pending_chain;
        }
    }

    // `return` 的合并剩余选项（returnOpts）——catch 渲染消费。
    mut_methods! {
        /// `return` 的合并剩余选项（returnOpts）——catch 渲染消费。
        pub fn set_return_extra(s, v: Vec<(String, Value)>) -> () {
            let mut v = v;
            for (_, val) in v.iter_mut() {
                val.promote_if_region();
            }
            s.return_extra = v;
        }
    }

    // -errorstack 直设（return -errorstack：iPtr->errorStack 整体替换
    // ——INNER 面同时清空，info errorstack = 给定列表原样）。
    mut_methods! {
        /// -errorstack 直设（return -errorstack：iPtr->errorStack 整体替换
        /// ——INNER 面同时清空，info errorstack = 给定列表原样）。
        pub fn set_errorstack_raw(s, entries: Vec<String>) -> () {
            s.stack = ErrorStack {
                calls: entries,
                ..ErrorStack::default()
            };
        }
    }
}
