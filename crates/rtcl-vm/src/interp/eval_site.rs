//! Script-fragment evaluation sites — one owner for "which eval mode and
//! provenance does this construct use".
//!
//! Slice 1 (2026-12-10): the two TIP #280 argument evaluators moved here
//! from tip280.rs, plus the construct-facing [`EvalSite`] dispatcher.

use crate::error::Result;
use crate::value::Value;

use super::Interp;

/// The construct requesting a script-fragment evaluation.  The variant
/// (not scattered booleans) decides body-memo vs plain eval and the
/// provenance frame shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EvalSite {
    TryBody,
    TryHandler,
    TryFinally,
    ScriptArgument,
    CatchBody,
    LoopBody,
    LoopArg,
    ArrayForBody,
    LmapBody,
    LfilterBody,
    DictArg,
}

impl Interp {
    /// Evaluate a construct's script word with provenance.  `TryBody`
    /// keeps the body-memo path; handler/finally run the plain eval path
    /// (tclsh's return-level decoding there).
    pub(crate) fn eval_site_word(
        &mut self,
        site: EvalSite,
        word_idx: usize,
        body_val: &Value,
        total_args: usize,
    ) -> Result<Value> {
        match site {
            EvalSite::TryHandler
            | EvalSite::TryFinally
            | EvalSite::ScriptArgument
            | EvalSite::CatchBody => {
                self.eval_arg_script_with_cmd_frame(word_idx, body_val, total_args)
            }
            EvalSite::TryBody
            | EvalSite::LoopArg
            | EvalSite::DictArg => {
                self.eval_arg_with_cmd_frame(word_idx, body_val, total_args)
            }
            EvalSite::LoopBody
            | EvalSite::ArrayForBody
            | EvalSite::LmapBody
            | EvalSite::LfilterBody => self.eval_body_value(body_val),
        }
    }
}

impl Interp {
    /// TIP #280: evaluate `body_val` (at `args[word_idx]` of `total_args`)
    /// inside a `CmdFrame` carrying its resolved source/eval provenance and
    /// `body_val.cl_locs()`.
    /// Body-script evaluation entry (loops/lmap/lfilter/array-for): the
    /// site name is the mode decision, the body memo path is shared.
    pub(crate) fn eval_site_body(&mut self, _site: EvalSite, body: &Value) -> Result<Value> {
        self.eval_body_value(body)
    }

    /// Argument-script evaluation entry (dict/loop start/next): provenance
    /// CmdFrame + `eval_with_cl` via the argument evaluator.
    pub(crate) fn eval_site_arg(
        &mut self,
        _site: EvalSite,
        word_idx: usize,
        body_val: &Value,
        total_args: usize,
    ) -> Result<Value> {
        self.eval_arg_with_cmd_frame(word_idx, body_val, total_args)
    }

    pub(crate) fn eval_arg_with_cmd_frame(
        &mut self,
        word_idx: usize,
        body_val: &Value,
        total_args: usize,
    ) -> crate::error::Result<Value> {
        let (kind, file, base_line) =
            self.resolve_script_provenance(word_idx, body_val, total_args);
        let saved_offset = self.line_offset;
        self.line_offset = 0;
        self.push_cmd_frame(kind, file, base_line);
        let r = self.eval_body_value(body_val);
        self.pop_cmd_frame();
        self.line_offset = saved_offset;
        r
    }

    /// try 处理器/finally 的脚本求值：与 catch 体同一路径（provenance
    /// 帧 + `eval_with_cl`，**不经** body memo/编译单元路径）。后者在
    /// 根帧对 `return -options -level N` 多做一次 level 解码，导致
    /// try 处理器返回的完成 level 比 oracle 少 1（error-15.10 coverage）。
    pub(crate) fn eval_arg_script_with_cmd_frame(
        &mut self,
        word_idx: usize,
        body_val: &Value,
        total_args: usize,
    ) -> crate::error::Result<Value> {
        let (kind, file, base_line) =
            self.resolve_script_provenance(word_idx, body_val, total_args);
        let cl = body_val.cl_locs();
        let saved_offset = self.line_offset;
        self.line_offset = 0;
        self.push_cmd_frame(kind, file, base_line);
        let r = self.eval_with_cl(body_val.as_str(), cl);
        self.pop_cmd_frame();
        self.line_offset = saved_offset;
        r
    }

}
