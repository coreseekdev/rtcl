//! Trace callback invocation — the single owner of how a trace script is
//! turned into an evaluable command and which guard/error policy applies.
//!
//! Slices: callback text composition + variable-op error policy + the
//! variable trace guards (`TraceGuards`: active-target set and unset
//! callback depth).  `exec_step_running`/exec step stack still live on
//! Interp and move here in the next slice; new trace code must call this
//! module.

use crate::interp::varmap::FxHashedSet;
use crate::value::{tcl_quote, Value};

/// Variable-trace reentrancy state (tclsh VAR_TRACE_ACTIVE):
/// `active` keys are `V\0<stamp>[\0<elem>]` for read/write and
/// `E\0<stamp>\0<elem>\0<op>` for unset; `unset_depth` counts unset
/// callbacks in flight so proc boundaries can swallow their errors.
#[derive(Debug, Default)]
pub(crate) struct TraceGuards {
    active: FxHashedSet<String>,
    unset_depth: usize,
    exec_running: u32,
    exec_stack: Vec<(String, Vec<u64>)>,
}

impl TraceGuards {
    pub(crate) fn enter(&mut self, key: &str) -> bool {
        self.active.insert(key.to_string())
    }
    pub(crate) fn leave(&mut self, key: &str) {
        self.active.remove(key);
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
    let mut cmd = script.to_string();
    for a in args {
        cmd.push(' ');
        cmd.push_str(&tcl_quote(a));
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
pub(crate) fn quote_word(v: &str) -> String {
    Value::from_list(&[Value::from_str(v)]).as_str().to_string()
}
