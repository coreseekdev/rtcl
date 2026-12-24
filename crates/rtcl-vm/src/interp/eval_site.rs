//! Script-fragment evaluation sites — one owner for "which eval mode and
//! provenance does this construct use".
//!
//! Slice 1 (2026-12-10): the two TIP #280 argument evaluators moved here
//! from tip280.rs, plus the construct-facing [`EvalSite`] dispatcher.

use crate::error::Result;
use crate::types::mut_methods;
use crate::value::Value;

use super::tip280::CmdFrameKind;
use super::{Interp, Rc};

/// The construct requesting a script-fragment evaluation.  The variant
/// (not scattered booleans) decides body-memo vs plain eval and the
/// provenance frame shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EvalSite {
    TryBody,
    TryHandler,
    TryFinally,
    ScriptArgument,
    CatchBody,
    SwitchArm,
    LoopBody,
    LoopArg,
    ArrayForBody,
    LmapBody,
    LfilterBody,
    DictArg,
    SubstSegment,
    NamespaceBody,
    InterpEval,
    EvalString,
    ForStart,
}

impl Interp {
    // Evaluate a construct's script word with provenance.  `TryBody`
    // keeps the body-memo path; handler/finally run the plain eval path
    // (tclsh's return-level decoding there).
    mut_methods! {
        /// Evaluate a construct's script word with provenance.  `TryBody`
        /// keeps the body-memo path; handler/finally run the plain eval path
        /// (tclsh's return-level decoding there).
        pub fn eval_site_word(s, site: EvalSite, word_idx: usize, body_val: &Value, total_args: usize) -> Result<Value> {
            match site {
                EvalSite::ScriptArgument
                | EvalSite::NamespaceBody
                | EvalSite::InterpEval
                | EvalSite::TryHandler
                | EvalSite::TryFinally
                | EvalSite::CatchBody
                | EvalSite::SwitchArm
                | EvalSite::SubstSegment => {
                    s.eval_arg_script_with_cmd_frame(word_idx, body_val, total_args)
                }
                EvalSite::TryBody
                | EvalSite::LoopArg
                | EvalSite::DictArg
                | EvalSite::EvalString
                | EvalSite::ForStart => s.eval_arg_with_cmd_frame(word_idx, body_val, total_args),
                EvalSite::LoopBody
                | EvalSite::ArrayForBody
                | EvalSite::LmapBody
                | EvalSite::LfilterBody => s.eval_loop_body(body_val),
            }
        }
    }
}

impl Interp {
    mut_methods! {
        /// Evaluate `body_val` (loops/lmap/lfilter/array-for): mode decision
        /// is the site, the body memo path is shared.
        pub fn eval_site_body(s, _site: EvalSite, body: &Value) -> Result<Value> {
            s.eval_loop_body(body)
        }
        /// Plain string evaluation (no CmdFrame push).
        pub fn eval_site_plain(s, _site: EvalSite, script: &str, cl: Option<Rc<[u32]>>) -> Result<Value> {
            s.eval_with_cl(script, cl)
        }
        /// Argument-script evaluation entry.
        pub fn eval_site_arg(s, _site: EvalSite, word_idx: usize, body_val: &Value, total_args: usize) -> Result<Value> {
            s.eval_arg_with_cmd_frame(word_idx, body_val, total_args)
        }
    }

    // Loop bodies in the file-execution context own an `info frame` level.
    mut_methods! {
        /// Loop bodies in the file-execution context own an `info frame` level.
        fn eval_loop_body(s, body: &Value) -> Result<Value> {
            if !s.push_inline_body_frame() {
                return s.eval_body_value(body);
            }
            let r = s.eval_body_value(body);
            s.pop_inline_body_frame();
            r
        }
    }

    mut_methods! {
        fn in_cmd_frame(s, kind: CmdFrameKind, file: Option<Rc<str>>, base_line: usize, f: impl FnOnce(&mut Self) -> Result<Value>) -> Result<Value> {
            let saved_offset = s.line_offset;
            s.line_offset = 0;
            s.push_cmd_frame(kind, file, base_line);
            let r = f(s);
            s.pop_cmd_frame();
            s.line_offset = saved_offset;
            r
        }
    }

    // Script evaluation with caller-supplied provenance.
    mut_methods! {
        /// Script evaluation with caller-supplied provenance.
        pub fn eval_site_script_prov(s, _site: EvalSite, script: &str, cl: Option<Rc<[u32]>>, kind: CmdFrameKind, file: Option<Rc<str>>, base_line: usize) -> Result<Value> {
            s.in_cmd_frame(kind, file, base_line, |s| s.eval_with_cl(script, cl))
        }
    }

    mut_methods! {
        pub fn eval_arg_with_cmd_frame(s, word_idx: usize, body_val: &Value, total_args: usize) -> Result<Value> {
            let (kind, file, base) = s.resolve_script_provenance(word_idx, body_val, total_args);
            s.in_cmd_frame(kind, file, base, |s| s.eval_body_value(body_val))
        }
    }

    // try handler/finally script evaluation: provenance frame +
    // `eval_with_cl`, bypassing the body memo path.
    mut_methods! {
        /// try handler/finally script evaluation: provenance frame +
        /// `eval_with_cl`, bypassing the body memo path.
        pub fn eval_arg_script_with_cmd_frame(s, word_idx: usize, body_val: &Value, total_args: usize) -> Result<Value> {
            let (kind, file, base) = s.resolve_script_provenance(word_idx, body_val, total_args);
            let cl = body_val.cl_locs();
            s.in_cmd_frame(kind, file, base, |s| s.eval_with_cl(body_val.as_str(), cl))
        }
    }
}
