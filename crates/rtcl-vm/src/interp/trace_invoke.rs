//! Trace callback invocation — the single owner of how a trace script is
//! turned into an evaluable command and which guard/error policy applies.
//!
//! Slices: callback text composition + variable-op error policy + the
//! variable trace guards (`TraceGuards`: active-target set and unset
//! callback depth).  `exec_step_running`/exec step stack still live on
//! Interp and move here in the next slice; new trace code must call this
//! module.

use crate::value::{append_tcl_quoted, Value};

use super::Interp;

/// Variable-trace reentrancy state (tclsh VAR_TRACE_ACTIVE):
/// `active` keys are `V\0<stamp>[\0<elem>]` for read/write and
/// `E\0<stamp>\0<elem>\0<op>` for unset; `unset_depth` counts unset
/// callbacks in flight so proc boundaries can swallow their errors.
#[derive(Debug, Default)]
pub(crate) struct TraceGuards {
    active: Vec<GuardKey>,
    unset_depth: usize,
    exec_running: u32,
    exec_stack: Vec<(String, Vec<u64>)>,
}

/// Inline-safe guard key for an active variable-trace callback target.
/// Most keys are tiny (`V\0F1:x`); keeping them inline avoids two heap
/// allocations per fired trace.
#[derive(Clone, Debug)]
pub(crate) enum GuardKey {
    Inline { buf: [u8; 96], len: u8 },
    Heap(String),
}

impl GuardKey {
    pub(crate) fn new(prefix: u8, stamp: &str, elem: Option<&str>, op: Option<&str>) -> Self {
        let total =
            2 + stamp.len() + elem.map_or(0, |e| e.len() + 1) + op.map_or(0, |o| o.len() + 1);
        if total <= 96 {
            let mut buf = [0u8; 96];
            let mut n = 0usize;
            buf[n] = prefix;
            n += 1;
            buf[n] = 0;
            n += 1;
            buf[n..n + stamp.len()].copy_from_slice(stamp.as_bytes());
            n += stamp.len();
            if let Some(e) = elem {
                buf[n] = 0;
                n += 1;
                buf[n..n + e.len()].copy_from_slice(e.as_bytes());
                n += e.len();
            }
            if let Some(o) = op {
                buf[n] = 0;
                n += 1;
                buf[n..n + o.len()].copy_from_slice(o.as_bytes());
                n += o.len();
            }
            GuardKey::Inline { buf, len: n as u8 }
        } else {
            let mut s = String::with_capacity(total);
            s.push(prefix as char);
            s.push('\0');
            s.push_str(stamp);
            if let Some(e) = elem {
                s.push('\0');
                s.push_str(e);
            }
            if let Some(o) = op {
                s.push('\0');
                s.push_str(o);
            }
            GuardKey::Heap(s)
        }
    }
    fn bytes(&self) -> &[u8] {
        match self {
            GuardKey::Inline { buf, len } => &buf[..*len as usize],
            GuardKey::Heap(s) => s.as_bytes(),
        }
    }
}

impl TraceGuards {
    pub(crate) fn enter_key(&mut self, key: &GuardKey) -> bool {
        if self.active.iter().any(|k| k.bytes() == key.bytes()) {
            false
        } else {
            self.active.push(key.clone());
            true
        }
    }
    pub(crate) fn leave_key(&mut self, key: &GuardKey) {
        if let Some(i) = self.active.iter().position(|k| k.bytes() == key.bytes()) {
            self.active.remove(i);
        }
    }
    pub(crate) fn unset_depth(&self) -> usize {
        self.unset_depth
    }
    pub(crate) fn enter_unset(&mut self) {
        self.unset_depth += 1;
    }
    pub(crate) fn leave_unset(&mut self) {
        self.unset_depth -= 1;
    }
    pub(crate) fn step_running(&self) -> u32 {
        self.exec_running
    }
    /// True while an execution-trace callback itself is being evaluated
    /// (explicit callback context — replaces the old `exec_step_running`
    /// inference at error sites).
    pub(crate) fn in_callback(&self) -> bool {
        self.exec_running > 0
    }
    pub(crate) fn enter_step_run(&mut self) {
        self.exec_running += 1;
    }
    pub(crate) fn leave_step_run(&mut self) {
        self.exec_running -= 1;
    }
    pub(crate) fn step_stack(&self) -> &[(String, Vec<u64>)] {
        &self.exec_stack
    }
    pub(crate) fn step_stack_empty(&self) -> bool {
        self.exec_stack.is_empty()
    }
    pub(crate) fn push_step(&mut self, v: (String, Vec<u64>)) {
        self.exec_stack.push(v);
    }
    pub(crate) fn pop_step(&mut self) {
        self.exec_stack.pop();
    }
    pub(crate) fn last_step_mut(&mut self) -> Option<&mut (String, Vec<u64>)> {
        self.exec_stack.last_mut()
    }
}

/// Compose `script <quoted args...> <op>` — tclsh appends the trace
/// arguments to the *script text* (so a handler may end in `;#` to
/// swallow them).  One place, so callbacks cannot drift in quoting.
pub(crate) fn compose_callback(script: &str, args: &[&str], op: &str) -> String {
    let extra: usize = args.iter().map(|a| a.len() + 3).sum::<usize>() + op.len() + 1;
    let mut cmd = String::with_capacity(script.len() + extra);
    cmd.push_str(script);
    for a in args {
        cmd.push(' ');
        append_tcl_quoted(&mut cmd, a);
    }
    cmd.push(' ');
    cmd.push_str(op);
    cmd
}

/// Variable-trace operation policy: which ops swallow callback errors
/// (unset = background), and the error frame/code shape for write/read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VariableTraceOp {
    Unset,
    Write,
    Read,
    Other,
}

impl VariableTraceOp {
    pub(crate) fn swallows_errors(self) -> bool {
        matches!(self, Self::Unset)
    }
    /// Frame prefix word for the `(<op> trace on "name")` exit frame.
    pub(crate) fn error_frame_word(self) -> Option<&'static str> {
        match self {
            Self::Write => Some("write"),
            Self::Read => Some("read"),
            _ => None,
        }
    }
    pub(crate) fn error_code(self) -> Option<&'static str> {
        match self {
            Self::Write => Some("TCL WRITE VARNAME"),
            Self::Read => Some("TCL READ VARNAME"),
            _ => None,
        }
    }
}

pub(crate) fn variable_op(op: &str) -> VariableTraceOp {
    match op {
        "unset" => VariableTraceOp::Unset,
        "write" => VariableTraceOp::Write,
        "read" => VariableTraceOp::Read,
        _ => VariableTraceOp::Other,
    }
}

/// Quote one word as a Tcl list element (trace argument form).
#[allow(dead_code)]
pub(crate) fn quote_word(v: &str) -> String {
    Value::from_list(&[Value::from_str(v)]).as_str().to_string()
}

/// State saved around an unset-trace callback (tclsh
/// SaveInterpState/RestoreInterpState): handler errors are swallowed and
/// leave no errorInfo/errorCode residue.
pub(crate) struct UnsetEnvelope {
    info: Option<String>,
    code: Option<Value>,
    raised: bool,
}

impl Interp {
    /// Begin the unset-trace error envelope; `None` for read/write ops
    /// (their errors propagate and are framed by
    /// [`Self::variable_trace_error_frame`]).
    pub(crate) fn begin_variable_trace_envelope(
        &mut self,
        policy: VariableTraceOp,
    ) -> Option<UnsetEnvelope> {
        if !policy.swallows_errors() {
            return None;
        }
        let info = self.error_state.take_info();
        let code = self.global_get("errorCode").map(|v| v.clone());
        let raised = self.error_state.err_code_raised();
        self.trace.trace_guards.enter_unset();
        Some(UnsetEnvelope { info, code, raised })
    }

    pub(crate) fn end_variable_trace_envelope(&mut self, env: Option<UnsetEnvelope>) {
        let Some(env) = env else { return };
        self.trace.trace_guards.leave_unset();
        self.error_state.set_err_info(env.info);
        match (env.code, env.raised) {
            (Some(v), raised) => {
                self.global_insert("errorCode".to_string(), v);
                self.error_state.set_err_code_raised(raised);
            }
            (None, raised) => {
                self.global_remove("errorCode");
                self.error_state.set_err_code_raised(raised);
            }
        }
    }

    /// read/write handler error decoration: `(read|write trace on "n1")`
    /// frame plus `TCL READ|WRITE VARNAME`; unset swallows (no frame).
    pub(crate) fn variable_trace_error_frame(
        &mut self,
        policy: VariableTraceOp,
        name1: &str,
        elem: Option<&str>,
    ) {
        let Some(word) = policy.error_frame_word() else {
            return;
        };
        let display = match elem {
            // perf-lint:expect(PERF012, reason = "per-command element-name construction — once per trace fire")
            Some(el) => format!("{}({})", name1, el),
            None => name1.to_string(),
        };
        // perf-lint:expect(PERF012, reason = "cold error-exit construction")
        self.err_exit_frame_raw(&format!("{} trace on \"{}\"", word, display));
        if let Some(code) = policy.error_code() {
            crate::interp::commands::list::set_error_code(self, code);
        }
    }
}
