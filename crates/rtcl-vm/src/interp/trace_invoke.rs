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
use crate::types::{mut_methods, ref_methods};

/// Variable-trace reentrancy state (tclsh VAR_TRACE_ACTIVE):
/// `active` keys are `V\0<stamp>[\0<elem>]` for read/write and
/// `E\0<stamp>\0<elem>\0<op>` for unset; `unset_depth` counts unset
/// callbacks in flight so proc boundaries can swallow their errors.
#[derive(Debug, Default)]
pub struct TraceGuards {
    active: Vec<GuardKey>,
    unset_depth: usize,
    exec_running: u32,
    exec_stack: Vec<(String, Vec<u64>)>,
}

/// Inline-safe guard key for an active variable-trace callback target.
/// Most keys are tiny (`V\0F1:x`); keeping them inline avoids two heap
/// allocations per fired trace.
#[derive(Clone, Debug)]
pub enum GuardKey {
    Inline { buf: [u8; 96], len: u8 },
    Heap(String),
}

impl GuardKey {
    pub fn new(prefix: u8, stamp: &str, elem: Option<&str>, op: Option<&str>) -> Self {
        let total =
            2 + stamp.len() + elem.map_or(0, |e| e.len() + 1) + op.map_or(0, |o| o.len() + 1);
        if total <= 96 {
            let (mut buf, mut n) = ([0u8; 96], 0);
            Self::put(&mut buf, &mut n, &[prefix, 0]);
            Self::put(&mut buf, &mut n, stamp.as_bytes());
            for part in [elem, op].into_iter().flatten() {
                Self::put(&mut buf, &mut n, &[0]);
                Self::put(&mut buf, &mut n, part.as_bytes());
            }
            GuardKey::Inline { buf, len: n as u8 }
        } else {
            let mut s = String::with_capacity(total);
            s.push(prefix as char);
            for part in [Some(stamp), elem, op].into_iter().flatten() {
                s.push('\0');
                s.push_str(part);
            }
            GuardKey::Heap(s)
        }
    }
    fn put(buf: &mut [u8], n: &mut usize, bytes: &[u8]) -> () {
        buf[*n..*n + bytes.len()].copy_from_slice(bytes);
        *n += bytes.len();
    }
    ref_methods! {
        fn bytes(s) -> &[u8] {
            match s {
                GuardKey::Inline { buf, len } => &buf[..*len as usize],
                GuardKey::Heap(s) => s.as_bytes(),
            }
        }
    }
}

impl TraceGuards {
    mut_methods! {
        pub fn enter_key(s, key: &GuardKey) -> bool {
            if s.active.iter().any(|k| k.bytes() == key.bytes()) {
                false
            } else {
                s.active.push(key.clone());
                true
            }
        }
        pub fn leave_key(s, key: &GuardKey) -> () {
            if let Some(i) = s.active.iter().position(|k| k.bytes() == key.bytes()) {
                s.active.remove(i);
            }
        }
    }
    ref_methods! {
        pub fn unset_depth(s) -> usize {
            s.unset_depth
        }
        pub fn step_running(s) -> u32 {
            s.exec_running
        }
        pub fn in_callback(s) -> bool {
            s.exec_running > 0
        }
        pub fn step_stack(s) -> &[(String, Vec<u64>)] {
            &s.exec_stack
        }
        pub fn step_stack_empty(s) -> bool {
            s.exec_stack.is_empty()
        }
    }
    mut_methods! {
        pub fn enter_unset(s) -> () {
            s.unset_depth += 1;
        }
        pub fn leave_unset(s) -> () {
            s.unset_depth -= 1;
        }
        pub fn enter_step_run(s) -> () {
            s.exec_running += 1;
        }
        pub fn leave_step_run(s) -> () {
            s.exec_running -= 1;
        }
        pub fn push_step(s, v: (String, Vec<u64>)) -> () {
            s.exec_stack.push(v);
        }
        pub fn pop_step(s) -> () {
            s.exec_stack.pop();
        }
        pub fn last_step_mut(s) -> Option<&mut (String, Vec<u64>)> {
            s.exec_stack.last_mut()
        }
    }
}

// Compose `script <quoted args...> <op>` — tclsh appends the trace
// arguments to the *script text* (so a handler may end in `;#` to
// swallow them).  One place, so callbacks cannot drift in quoting.
pub fn compose_callback(script: &str, args: &[&str], op: &str) -> String {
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
pub enum VariableTraceOp {
    Unset,
    Write,
    Read,
    Other,
}

impl VariableTraceOp {
    ref_methods! {
        fn meta(s) -> (bool, Option<&'static str>, Option<&'static str>) {
            match *s {
                Self::Unset => (true, None, None),
                Self::Write => (false, Some("write"), Some("TCL WRITE VARNAME")),
                Self::Read => (false, Some("read"), Some("TCL READ VARNAME")),
                Self::Other => (false, None, None),
            }
        }
    }
}

pub fn variable_op(op: &str) -> VariableTraceOp {
    match op {
        "unset" => VariableTraceOp::Unset,
        "write" => VariableTraceOp::Write,
        "read" => VariableTraceOp::Read,
        _ => VariableTraceOp::Other,
    }
}

/// State saved around an unset-trace callback (tclsh
/// SaveInterpState/RestoreInterpState): handler errors are swallowed and
/// leave no errorInfo/errorCode residue.
pub struct UnsetEnvelope {
    info: Option<String>,
    code: Option<Value>,
    raised: bool,
}

impl Interp {
    mut_methods! {
        /// Begin the unset-trace error envelope; `None` for read/write ops
        /// (their errors propagate and are framed by
        /// [`Self::variable_trace_error_frame`]).
        pub fn begin_variable_trace_envelope(s, policy: VariableTraceOp) -> Option<UnsetEnvelope> {
            if !policy.meta().0 {
                return None;
            }
            let info = s.error_state.take_info();
            let code = s.global_get("errorCode").map(|v| v.clone());
            let raised = s.error_state.err_code_raised();
            s.debug.trace_guards.enter_unset();
            Some(UnsetEnvelope { info, code, raised })
        }
    }

    mut_methods! {
        pub fn end_variable_trace_envelope(s, env: Option<UnsetEnvelope>) -> () {
            let Some(env) = env else { return };
            s.debug.trace_guards.leave_unset();
            s.error_state.set_err_info(env.info);
            if let Some(v) = env.code {
                s.global_insert("errorCode".to_string(), v);
            } else {
                s.global_remove("errorCode");
            }
            s.error_state.set_err_code_raised(env.raised);
        }
    }

    mut_methods! {
        /// read/write handler error decoration: `(read|write trace on "n1")`
        /// frame plus `TCL READ|WRITE VARNAME`; unset swallows (no frame).
        pub fn variable_trace_error_frame(s, policy: VariableTraceOp, name1: &str, elem: Option<&str>) -> () {
            let (_, frame_word, code) = policy.meta();
            let Some(word) = frame_word else {
                return;
            };
            let display = elem.map_or_else(|| name1.to_string(), |el| format!("{name1}({el})"));
            s.err_exit_frame_raw(&format!("{} trace on \"{}\"", word, display));
            if let Some(code) = code {
                crate::interp::commands::list::set_error_code(s, code);
            }
        }
    }
}
