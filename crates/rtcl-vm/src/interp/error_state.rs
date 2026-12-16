//! In-flight error state — the single owner of the mutable error protocol
//! (`errorInfo` accumulation, errorstack, pending frames, options payload).
//!
//! Ownership rule (docs/ARCH-BOUNDARIES.md): this module owns the fields.
//! Other modules access them through `Interp::error_state` during the
//! migration window; new code must use the methods below.  The state is
//! **cold** (only touched on an error path); it must never be embedded in
//! `Error`, `Value`, or `CallFrame` (see tests/arch_budgets.rs).

use crate::value::Value;

/// Saved log-event window (trace callback / eval isolation): the six
/// fields constructs save around nested evaluation.  Missing variants
/// (subst/raised) are restored only when the caller asked to save them.
#[derive(Debug, Default, Clone)]
pub(crate) struct SavedLogState {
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
pub(crate) enum InnerEntry {
    Text(String),
    List(Vec<Value>),
}

/// `-errorstack` accumulator (INNER/CALL/UP) — owned by ErrorState.
#[derive(Debug)]
pub(crate) struct ErrorStack {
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

/// 新编译一律宽形，errorstack 词随指令形走（9.1 `tclCompile.c` 指令
/// 表：`loadScalar1`→`loadScalar`、`storeScalar1`→`storeScalar`、
/// `incrScalar1Imm`→`incrScalarImm`、`invokeStk1`→`invokeStk`；8.6
/// 的词形随 8.6 编译器走）。只认已知的操作码词族——`syntax`/
/// `returnImm`/命令词列表原样返回。
pub(crate) fn op_word_91(w: &str) -> String {
    const FAMILIES: &[&str] = &[
        "loadScalar",
        "loadArray",
        "storeScalar",
        "storeArray",
        "incrScalar",
        "incrArray",
        "lappendScalar",
        "lappendArray",
        "unsetScalar",
        "unsetArray",
        "invokeStk",
    ];
    for f in FAMILIES {
        let rest = match w.strip_prefix(f) {
            Some(r) => r,
            None => continue,
        };
        if rest == "1" || rest == "4" {
            return f.to_string();
        }
        if rest == "1Imm" || rest == "4Imm" {
// perf-lint:expect(PERF012, reason = "flag-name construction in cold trace introspection")
            return format!("{}Imm", f);
        }
    }
    w.to_string()
}


impl ErrorStack {
    fn new() -> Self {
        Self {
            inner: None,
            pending_inner: None,
            calls: Vec::new(),
            call_body: false,
            uplevel: Vec::new(),
        }
    }

    pub(crate) fn set_inner(&mut self, v: Option<String>) {
        self.inner = v.map(InnerEntry::Text);
    }
    /// Trace-callback direct-eval INNER shape adaptation: strip a leading
    /// `invokeStk`/`invokeStk1` opcode word so the recorded inner context
    /// is the plain command words (lazy for the List representation).
    pub(crate) fn strip_invoke_stk_prefix(&mut self) {
        match &mut self.inner {
            Some(InnerEntry::Text(s)) => {
                if let Some(rest) = s.strip_prefix("invokeStk ") {
                    *s = rest.to_string();
                } else if let Some(rest) = s.strip_prefix("invokeStk1 ") {
                    *s = rest.to_string();
                }
            }
            Some(InnerEntry::List(vs)) => {
                if let Some(first) = vs.first() {
                    let f = first.as_str();
                    if f == "invokeStk" || f == "invokeStk1" {
                        vs.remove(0);
                    }
                }
            }
            None => {}
        }
    }
    pub(crate) fn pending_inner_deref(&self) -> Option<&str> {
        self.pending_inner.as_deref()
    }
    #[allow(dead_code)]
    pub(crate) fn take_pending_inner(&mut self) -> Option<String> {
        self.pending_inner.take()
    }
    pub(crate) fn set_pending_inner(&mut self, v: Option<String>) {
        self.pending_inner = v;
    }
    pub(crate) fn clear_calls(&mut self) {
        self.calls.clear();
    }
    pub(crate) fn push_call(&mut self, v: String) {
        self.calls.push(v);
    }
    pub(crate) fn call_body(&self) -> bool {
        self.call_body
    }
    pub(crate) fn set_call_body(&mut self, v: bool) {
        self.call_body = v;
    }
    pub(crate) fn push_uplevel(&mut self, v: (usize, usize)) {
        self.uplevel.push(v);
    }
    pub(crate) fn pop_uplevel(&mut self) {
        self.uplevel.pop();
    }
    pub(crate) fn uplevel_last(&self) -> Option<&(usize, usize)> {
        self.uplevel.last()
    }

    /// Single owner of the log event's INNER entry: an explicit
    /// raise-site form (`pending_inner`, returnImm/syntax) wins, else the
    /// caller-selected hint/default (`invokeStk <words|text>`).
    pub(crate) fn record_inner<F: FnOnce() -> InnerEntry>(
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

    /// `-errorstack` value: flat `[INNER, body, CALL, name, ...]`.
    pub(crate) fn render(&self) -> String {
        let mut el: Vec<Value> = Vec::new();
        if let Some(inner) = &self.inner {
            el.push(Value::from_str("INNER"));
            el.push(match inner {
                InnerEntry::Text(s) => Value::from_str(s),
                InnerEntry::List(vs) => Value::from_list(vs),
            });
        }
        for c in &self.calls {
            el.push(Value::from_str(c));
        }
        Value::from_list(&el).as_str().to_string()
    }
}

/// Mutable error state carried by one interpreter.
///
/// Field names are historical (kept during the mechanical migration) and
/// mirror tclBasic.c's `errInfo` / error-stack machinery.  A later batch
/// makes them private and moves the writers behind methods.
#[derive(Debug)]
pub(crate) struct ErrorState {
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
    pub(crate) stack: ErrorStack,
    /// Skip the next error log event (`return -level 0 -errorinfo` site).
    err_skip_log: bool,
    /// Next log event must set INNER and clear the stack.
    err_force_inner: bool,
    /// Next errorInfo frame uses `while executing` rather than `invoked`.
    err_while_exec: bool,
}

impl ErrorState {
    pub(crate) fn new() -> Self {
        Self {
            err_info: None,
            err_fresh: false,
            err_code_raised: false,
            err_data: None,
            return_extra: Vec::new(),
            err_during: None,
            err_line: 1,
            err_from_subst: false,
            err_pending_top: None,
            err_pending_chain: Vec::new(),
            err_pending_unit_frame: false,
            err_expr_origin: false,
            stack: ErrorStack::new(),
            err_skip_log: false,
            err_force_inner: false,
            err_while_exec: false,
        }
    }
}

impl ErrorState {
    pub(crate) fn info(&self) -> Option<&str> {
        self.err_info.as_deref()
    }
    pub(crate) fn info_clone(&self) -> Option<String> {
        self.err_info.clone()
    }
    pub(crate) fn info_slot(&self) -> &Option<String> {
        &self.err_info
    }
    pub(crate) fn info_mut(&mut self) -> &mut Option<String> {
        &mut self.err_info
    }
    pub(crate) fn take_info(&mut self) -> Option<String> {
        self.err_info.take()
    }
    pub(crate) fn set_err_info(&mut self, v: Option<String>) {
        self.err_info = v;
    }
    pub(crate) fn info_is_some(&self) -> bool {
        self.err_info.is_some()
    }
    pub(crate) fn info_is_none(&self) -> bool {
        self.err_info.is_none()
    }
    #[allow(dead_code)]
    pub(crate) fn err_while_exec(&self) -> bool {
        self.err_while_exec
    }
    pub(crate) fn set_err_while_exec(&mut self, v: bool) {
        self.err_while_exec = v;
    }
    pub(crate) fn take_err_while_exec(&mut self) -> bool {
        std::mem::take(&mut self.err_while_exec)
    }
    pub(crate) fn err_skip_log(&self) -> bool {
        self.err_skip_log
    }
    pub(crate) fn set_err_skip_log(&mut self, v: bool) {
        self.err_skip_log = v;
    }
    pub(crate) fn take_err_skip_log(&mut self) -> bool {
        std::mem::take(&mut self.err_skip_log)
    }
    #[allow(dead_code)]
    pub(crate) fn err_pending_unit_frame(&self) -> bool {
        self.err_pending_unit_frame
    }
    pub(crate) fn set_err_pending_unit_frame(&mut self, v: bool) {
        self.err_pending_unit_frame = v;
    }
    pub(crate) fn take_err_pending_unit_frame(&mut self) -> bool {
        std::mem::take(&mut self.err_pending_unit_frame)
    }
    #[allow(dead_code)]
    pub(crate) fn err_force_inner(&self) -> bool {
        self.err_force_inner
    }
    pub(crate) fn set_err_force_inner(&mut self, v: bool) {
        self.err_force_inner = v;
    }
    pub(crate) fn take_err_force_inner(&mut self) -> bool {
        std::mem::take(&mut self.err_force_inner)
    }
    #[allow(dead_code)]
    pub(crate) fn err_from_subst(&self) -> bool {
        self.err_from_subst
    }
    pub(crate) fn set_err_from_subst(&mut self, v: bool) {
        self.err_from_subst = v;
    }
    pub(crate) fn take_err_from_subst(&mut self) -> bool {
        std::mem::take(&mut self.err_from_subst)
    }
    #[allow(dead_code)]
    pub(crate) fn pending_top(&self) -> Option<&(String, usize, Option<usize>)> {
        self.err_pending_top.as_ref()
    }
    pub(crate) fn pending_top_line(&self) -> Option<usize> {
        self.err_pending_top.as_ref().map(|p| p.1)
    }
    pub(crate) fn pending_top_rel_line(&self) -> Option<usize> {
        self.err_pending_top.as_ref().and_then(|p| p.2)
    }
    pub(crate) fn pending_top_is_some(&self) -> bool {
        self.err_pending_top.is_some()
    }
    pub(crate) fn take_pending_top(&mut self) -> Option<(String, usize, Option<usize>)> {
        self.err_pending_top.take()
    }
    pub(crate) fn set_pending_top(&mut self, v: Option<(String, usize, Option<usize>)>) {
        self.err_pending_top = v;
    }
    pub(crate) fn clear_pending_top(&mut self) {
        self.err_pending_top = None;
    }
    #[allow(dead_code)]
    pub(crate) fn pending_chain(&self) -> &[(String, usize)] {
        &self.err_pending_chain
    }
    pub(crate) fn clear_pending_chain(&mut self) {
        self.err_pending_chain.clear();
    }
    pub(crate) fn take_pending_chain(&mut self) -> Vec<(String, usize)> {
        std::mem::take(&mut self.err_pending_chain)
    }
    pub(crate) fn set_pending_chain(&mut self, v: Vec<(String, usize)>) {
        self.err_pending_chain = v;
    }
    pub(crate) fn push_pending_chain(&mut self, v: (String, usize)) {
        self.err_pending_chain.push(v);
    }
    pub(crate) fn err_fresh(&self) -> bool {
        self.err_fresh
    }
    pub(crate) fn set_err_fresh(&mut self, v: bool) {
        self.err_fresh = v;
    }
    pub(crate) fn take_err_fresh(&mut self) -> bool {
        std::mem::take(&mut self.err_fresh)
    }
    pub(crate) fn err_code_raised(&self) -> bool {
        self.err_code_raised
    }
    pub(crate) fn set_err_code_raised(&mut self, v: bool) {
        self.err_code_raised = v;
    }
    #[allow(dead_code)]
    pub(crate) fn take_err_code_raised(&mut self) -> bool {
        std::mem::take(&mut self.err_code_raised)
    }
    /// Save/restore the log bits transferred with cross-interp results.
    pub(crate) fn restore_info_fresh_raised(
        &mut self,
        (info, fresh, raised): (Option<String>, bool, bool),
    ) {
        self.err_info = info;
        self.err_fresh = fresh;
        self.err_code_raised = raised;
    }
    pub(crate) fn err_line(&self) -> usize {
        self.err_line
    }
    pub(crate) fn set_err_line(&mut self, v: usize) {
        self.err_line = v;
    }
    #[allow(dead_code)]
    pub(crate) fn err_expr_origin(&self) -> bool {
        self.err_expr_origin
    }
    pub(crate) fn set_err_expr_origin(&mut self, v: bool) {
        self.err_expr_origin = v;
    }
    pub(crate) fn take_err_expr_origin(&mut self) -> bool {
        std::mem::take(&mut self.err_expr_origin)
    }
    /// Save the log-event fields around a nested evaluation window.
    pub(crate) fn save_log_state(
        &mut self,
        with_subst: bool,
        with_raised: bool,
    ) -> SavedLogState {
        SavedLogState {
            info: self.err_info.take(),
            fresh: std::mem::take(&mut self.err_fresh),
            subst: if with_subst {
                Some(std::mem::take(&mut self.err_from_subst))
            } else {
                None
            },
            raised: if with_raised {
                Some(std::mem::take(&mut self.err_code_raised))
            } else {
                None
            },
            pending_top: self.err_pending_top.take(),
            pending_chain: std::mem::take(&mut self.err_pending_chain),
        }
    }

    pub(crate) fn restore_log_state(&mut self, s: SavedLogState) {
        self.err_info = s.info;
        self.err_fresh = s.fresh;
        if let Some(v) = s.subst {
            self.err_from_subst = v;
        }
        if let Some(v) = s.raised {
            self.err_code_raised = v;
        }
        self.err_pending_top = s.pending_top;
        self.err_pending_chain = s.pending_chain;
    }

    /// One-shot `-data` / `-during` payload views and setters (fields are
    /// private: the cold payload lifecycle belongs to this module).
    pub(crate) fn data(&self) -> Option<&str> {
        self.err_data.as_deref()
    }
    pub(crate) fn during(&self) -> Option<&str> {
        self.err_during.as_deref()
    }
    pub(crate) fn take_data(&mut self) -> Option<String> {
        self.err_data.take()
    }
    pub(crate) fn set_data(&mut self, v: Option<String>) {
        self.err_data = v;
    }

    /// `return` 的合并剩余选项（returnOpts）——catch 渲染消费。
    pub(crate) fn set_return_extra(&mut self, v: Vec<(String, Value)>) {
        // mem_epoch 错误 Value 面守卫（census §4.3 专节）：return_extra
        // 跨 ≥1 个命令边界活到 catch 渲染——逐值判别提升（幂等；漏斗
        // Err 臂已提升的零成本穿透）。
        let mut v = v;
        for (_, val) in v.iter_mut() {
            val.promote_if_region();
        }
        self.return_extra = v;
    }

    pub(crate) fn take_return_extra(&mut self) -> Vec<(String, Value)> {
        std::mem::take(&mut self.return_extra)
    }

    /// -errorstack 直设（return -errorstack：iPtr->errorStack 整体替换
    /// ——INNER 面同时清空，info errorstack = 给定列表原样）。
    pub(crate) fn set_errorstack_raw(&mut self, entries: Vec<String>) {
        self.stack = ErrorStack::new();
        for e in entries {
            self.stack.push_call(e);
        }
    }
    pub(crate) fn set_during(&mut self, v: Option<String>) {
        self.err_during = v;
    }

    /// Consume the one-shot `-data`/`-during` payload exactly once
    /// (catch/try option binding).  Leaving them installed lets a later
    /// unrelated error inherit stale values.
    pub(crate) fn take_payload(&mut self) -> (Option<String>, Option<String>) {
        (self.err_data.take(), self.err_during.take())
    }
}

impl Default for ErrorState {
    fn default() -> Self {
        Self::new()
    }
}
