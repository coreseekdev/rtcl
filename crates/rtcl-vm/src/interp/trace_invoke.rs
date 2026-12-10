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

/// Quote one word as a Tcl list element (trace argument form).
pub(crate) fn quote_word(v: &str) -> String {
    Value::from_list(&[Value::from_str(v)]).as_str().to_string()
}
