//! Trace callback invocation — the single owner of how a trace script is
//! turned into an evaluable command and which guard/error policy applies.
//!
//! First slice (2026-12-10): callback text composition.  The guard sets
//! (`trace_active`, `exec_step_running`, `enter_nested`) and the unset
//! swallow policy still live at the call sites and move here in the next
//! slice; new trace code must call this module.

use crate::value::{tcl_quote, Value};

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
