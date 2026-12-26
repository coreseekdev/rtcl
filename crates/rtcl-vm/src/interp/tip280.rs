//! TIP #280 (`info frame`): command-frame stack, literal-argument provenance
//! (`lineLAPtr`), and list-element offset scanning.
//!
//! Mirrors Tcl 9.1's `CmdFrame` + `TclArgumentEnter`/`TclArgumentRelease`/
//! `TclArgumentGet` (`tclBasic.c`, `tclCmdIL.c`).

use std::rc::Rc;

use rtcl_ir::bytecode::{count_lines_with_cl, SrcSpan};

use crate::interp::Interp;
use crate::types::{fn_rows, mut_methods, ref_methods};
use crate::value::Value;

/// Origin kind of an executing [`CmdFrame`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmdFrameKind {
    /// Sourced script file or literal script/body anchored to a source file.
    Source,
    /// Dynamic script (`eval`, `uplevel`, `namespace eval`, `if`, `switch`, …).
    Eval,
    /// Unanchored `proc` or `apply` body (no source file).
    Proc,
}

/// One active script-execution frame on [`Interp::cmd_frames`].
#[derive(Debug, Clone)]
pub struct CmdFrame {
    pub kind: CmdFrameKind,
    /// Source file path (`Some` iff `kind == CmdFrameKind::Source`).
    pub file: Option<Rc<str>>,
    /// 1-based line number of line 1 of this script/body inside `file` (or `1`
    /// for `Eval`/`Proc`).  Reported line = `base_line + rel_line - 1`.
    pub base_line: usize,
    /// Unit-relative line snapshotted when a child frame was pushed on top.
    pub saved_line: usize,
    /// Command source text snapshotted when a child frame was pushed on top.
    pub saved_cmd_src: Option<Rc<str>>,
    pub saved_cmd_span: SrcSpan,
    /// For canonical-list `eval`/`uplevel` frames (Tcl 9.1 pure-list fast
    /// path): lazily stringified only if `info frame` inspects this frame.
    pub saved_cmd_val: Option<Value>,
    /// Physical `CallFrame` identity (`0` = global/root, `> 0` = proc/ns
    /// `frame_id`), matching Tcl 9.1's `CmdFrame.framePtr` — NOT popped by
    /// `uplevel`.
    pub call_frame_id: u64,
    /// Associated qualified proc name (`None` for global, `namespace eval`,
    /// or `apply` lambda).
    pub proc_name: Option<Rc<str>>,
    /// Associated `apply` lambda term (`None` for named procs / non-lambdas).
    pub lambda_term: Option<Rc<str>>,
}

/// Entry in [`Interp::line_la`] (`lineLAPtr` in `tclBasic.c`).
#[derive(Debug, Clone)]
pub struct LiteralArgLoc {
    pub file: Rc<str>,
    pub line: usize,
    pub ref_count: u32,
}

/// Stack-backed handle of object IDs registered by [`Interp::enter_arg_locs`]
/// — zero heap allocation for the overwhelming case (0..=4 literal args).
pub struct EnteredArgLocs {
    len: u8,
    inline: [usize; 4],
    spill: Vec<usize>,
}

impl EnteredArgLocs {
    #[inline]
    pub const fn empty() -> Self {
        Self {
            len: 0,
            inline: [0; 4],
            spill: Vec::new(),
        }
    }

    ref_methods! {
        #[inline]
        pub fn is_empty(s) -> bool {
            s.len == 0 && s.spill.is_empty()
        }
    }
    mut_methods! {
        #[inline]
        fn push(s, id: usize) -> () {
            let n = s.len as usize;
            if n < s.inline.len() {
                s.inline[n] = id;
                s.len += 1;
            } else {
                s.spill.push(id);
            }
        }
    }
}

impl Interp {
    mut_methods! {
        /// Allocate a fresh non-zero `CallFrame` / `ns_eval` frame identity.
        #[inline]
        pub fn alloc_frame_id(s) -> u64 {
            let id = s.next_frame_id;
            s.next_frame_id = s.next_frame_id.wrapping_add(1).max(1);
            id
        }
    }

    mut_methods! {
        /// Push a script-execution [`CmdFrame`], snapshotting the caller's active
        /// command site onto the previous top frame (if any).
        #[inline]
        fn push_cmd_frame_with(s, kind: CmdFrameKind, file: Option<Rc<str>>, base_line: usize, saved_cmd_val: Option<Value>) -> () {
            let saved_line = s.cur_cmd_line_abs.max(1);
            let cur_source = Rc::clone(&s.cur_source);
            let cur_text = s.cur_cmd_text;
            let frame = CmdFrame {
                kind,
                file,
                base_line: base_line.max(1),
                saved_line: 1,
                saved_cmd_src: None,
                saved_cmd_span: SrcSpan { start: 0, end: 0 },
                saved_cmd_val,
                call_frame_id: s.phys_call_frame.0,
                proc_name: s.phys_call_frame.1.clone(),
                lambda_term: s.phys_call_frame.2.clone(),
            };
            let page = s.ensure_cmd_frames_page();
            if let Some(frames) = s.pages.typed_mut_by_id::<Vec<CmdFrame>>(page) {
                if let Some(top) = frames.last_mut().filter(|t| t.saved_cmd_val.is_none()) {
                    top.saved_line = saved_line;
                    if !top
                        .saved_cmd_src
                        .as_ref()
                        .is_some_and(|r| Rc::ptr_eq(r, &cur_source))
                    {
                        top.saved_cmd_src = Some(cur_source);
                    }
                    top.saved_cmd_span = cur_text;
                }
                frames.push(frame);
            }
        }
    }

    mut_methods! {
        #[inline]
        pub fn push_cmd_frame(s, kind: CmdFrameKind, file: Option<Rc<str>>, base_line: usize) -> () {
            s.push_cmd_frame_with(kind, file, base_line, None);
        }
        #[inline]
        pub fn push_pure_list_cmd_frame(s, list_val: Value) -> () {
            s.push_cmd_frame_with(CmdFrameKind::Eval, None, 1, Some(list_val));
        }
        #[inline]
        pub fn pop_inline_body_frame(s) -> () {
            if s.file_body_depth > 0 {
                s.file_body_depth -= 1;
            }
            s.pop_cmd_frame();
        }
        #[inline]
        pub fn pop_cmd_frame(s) -> () {
            let popped = s.cmd_frame_pop();
            if let Some(park) = s.coro.coro_suspend_park.as_mut() {
                if let Some(f) = popped {
                    park.push(f);
                }
            }
        }
    }

    // Push the CmdFrame of an *inlined* body script in the file-execution
    // context.  tclsh dispatches top-level file `if`/`while`/`for` bodies
    // through Tcl_EvalObjEx, so each active body is its own `info frame`
    // level (`frame 1` = the containing construct); rtcl compiles those
    // bodies inline, so the VM opens the equivalent frame around the body
    // region.  Proc/eval units compile bodies inline in tclsh too and must
    // NOT gain a level — `in_file_script` is exactly that discriminator.
    mut_methods! {
        /// Push the CmdFrame of an *inlined* body script in the file-execution
        /// context.  tclsh dispatches top-level file `if`/`while`/`for` bodies
        /// through Tcl_EvalObjEx, so each active body is its own `info frame`
        /// level (`frame 1` = the containing construct); rtcl compiles those
        /// bodies inline, so the VM opens the equivalent frame around the body
        /// region.  Proc/eval units compile bodies inline in tclsh too and must
        /// NOT gain a level — `in_file_script` is exactly that discriminator.
        #[inline]
        pub fn push_inline_body_frame(s) -> bool {
            if !s.in_file_script || s.file_body_depth != 0 {
                return false;
            }
            let (kind, file) = match s.cmd_frame_top() {
                Some(top) => (top.kind, top.file.clone()),
                None => return false,
            };
            s.push_cmd_frame(kind, file, 1);
            s.file_body_depth += 1;
            true
        }
    }

    // Push a pure-list `eval`/`uplevel` frame (line 1, `type eval`, lazily
    // rendered from `list_val` without eager stringification).
    // Pop the innermost [`CmdFrame`].
    // Update the innermost [`CmdFrame`] when `tailcall` rebinds the current
    // `CallFrame` to a new proc definition.
    mut_methods! {
        pub fn rebind_top_cmd_frame(s, kind: CmdFrameKind, file: Option<Rc<str>>, base_line: usize, proc_name: Option<Rc<str>>, lambda_term: Option<Rc<str>>) -> () {
            s.phys_call_frame.1 = proc_name.clone();
            s.phys_call_frame.2 = lambda_term.clone();
            if let Some(top) = s.cmd_frame_top_mut() {
                top.kind = kind;
                top.file = file;
                top.base_line = base_line.max(1);
                top.proc_name = proc_name;
                top.lambda_term = lambda_term;
            }
        }
    }

    // Unit-relative 1-based line of byte offset `pos` in `self.cur_source`
    // (counting both physical `\n` and TIP #280 `self.cur_cl_locs`).
    ref_methods! {
        /// Unit-relative 1-based line of byte offset `pos` in `self.cur_source`
        /// (counting both physical `\n` and TIP #280 `self.cur_cl_locs`).
        #[inline]
        pub fn unit_line_at(s, pos: usize) -> usize {
            let pos = pos.min(s.cur_source.len());
            let bp = s.cur_cmd_base_pos;
            let locs = s.cur_cl_locs.as_deref();
            if pos >= bp && bp <= s.cur_source.len() {
                s.cur_cmd_base_line + count_lines_with_cl(&s.cur_source, locs, bp, pos)
            } else {
                1 + count_lines_with_cl(&s.cur_source, locs, 0, pos)
            }
        }
    }

    ref_methods! {
        #[inline]
        fn literal_word_span(s, src: &str, span: SrcSpan, val_str: &str) -> Option<(usize, Option<(u32, u32)>)> {
            let line = s.unit_line_at(span.start as usize);
            let inner_ok = |inner: &str| {
                inner == val_str
                    || (inner.contains('\\') && rtcl_parser::cook_braced_bsnl(inner) == val_str)
            };
            let inner = src
                .strip_prefix('{')
                .and_then(|x| x.strip_suffix('}'))
                .map(|i| (i, true))
                .or_else(|| {
                    src.strip_prefix('"')
                        .and_then(|x| x.strip_suffix('"'))
                        .map(|i| (i, !i.contains(['$', '['])))
                });
            if let Some((i, ok)) = inner {
                return (ok && inner_ok(i)).then(|| (line, Some((span.start + 1, span.end - 1))));
            }
            (src == val_str && !src.contains(['$', '[', '\\']))
                .then(|| (line, Some((span.start, span.end))))
        }
    }

    // Locate the unit-relative 1-based line (and optional `(inner_start,
    // inner_end)` byte span in `self.cur_source`) of argument `word_idx` if
    // it was written as a literal word (braced, simple quoted, bare, or
    // expanded from a `{*}` literal word) of the currently executing command.
    ref_methods! {
        /// Locate the unit-relative 1-based line (and optional `(inner_start,
        /// inner_end)` byte span in `self.cur_source`) of argument `word_idx` if
        /// it was written as a literal word (braced, simple quoted, bare, or
        /// expanded from a `{*}` literal word) of the currently executing command.
        pub fn literal_word_line_and_span(s, word_idx: usize, val_str: &str, total_args: usize) -> Option<(usize, Option<(u32, u32)>)> {
            if s.cur_cmd_word_srcs.is_empty() || s.cur_source.is_empty() {
                return None;
            }
            if s.cur_cmd_word_srcs.len() == total_args {
                let span = *s.cur_cmd_word_srcs.get(word_idx)?;
                if (span.end as usize) > s.cur_source.len() || span.start > span.end {
                    return None;
                }
                let src = span.slice(&s.cur_source);
                if !src.starts_with("{*}") {
                    return s.literal_word_span(src, span, val_str);
                }
            }
            s.expanded_literal_word_line(word_idx, val_str)
        }
    }

    /// Resolve `word_idx` when the current command used `{*}` argument
    /// expansion (`info-33.*`). Only simple literal `{*}{...}` / `{*}"..."`
    /// words (no `$`, `[`, or non-continuation `\` escapes in quotes) anchor
    /// their expanded elements to source lines.
    fn expanded_literal_word_line(
        &self,
        target_arg: usize,
        val_str: &str,
    ) -> Option<(usize, Option<(u32, u32)>)> {
        let mut cur_arg = 0usize;
        for span in self.cur_cmd_word_srcs.iter() {
            if (span.end as usize) > self.cur_source.len() || span.start > span.end {
                return None;
            }
            let src = span.slice(&self.cur_source);
            let Some(rest) = src.strip_prefix("{*}") else {
                if cur_arg == target_arg {
                    return self.literal_word_span(src, *span, val_str);
                }
                cur_arg += 1;
                continue;
            };
            let off = span.start as usize + 4;
            let (inner, is_simple) =
                if let Some(b) = rest.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
                    (b, true)
                } else if let Some(q) = rest.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
                    (q, !q.contains(['\\', '$', '[']))
                } else {
                    return None;
                };
            let cooked = if inner.contains('\\') {
                rtcl_parser::cook_braced_bsnl(inner)
            } else {
                inner.to_string()
            };
            let elems = Value::from_str(&cooked).as_list()?;
            let n = elems.len();
            if target_arg >= cur_arg + n {
                cur_arg += n;
                continue;
            }
            if !is_simple {
                return None;
            }
            let idx = target_arg - cur_arg;
            if elems.get(idx).map(|v| v.as_str()) != Some(val_str) {
                return None;
            }
            let (rel_s, rel_e) = rtcl_parser::scan::list_element_byte_span(inner, idx)?;
            let (abs_s, abs_e) = (off + rel_s, off + rel_e);
            return Some((self.unit_line_at(abs_s), Some((abs_s as u32, abs_e as u32))));
        }
        None
    }
    /// TIP #280 (`TclArgumentEnter`): register literal arguments of an
    /// about-to-be-invoked proc in [`Interp::line_la`], returning the list of
    /// entered object IDs to pass to [`Interp::release_arg_locs`] on return.
    ///
    /// Fast path: zero allocations when `args.len() <= 1`, all args are
    /// immediate ints, or no literal/tracked args are present.
    #[inline]
    pub fn enter_arg_locs(&mut self, args: &[Value]) -> EnteredArgLocs {
        if args.len() <= 1 || args[1..].iter().all(|a| a.is_imm() || a.is_unset()) {
            return EnteredArgLocs::empty();
        }
        self.enter_arg_locs_slow(args)
    }

    #[inline(never)]
    fn enter_arg_locs_slow(&mut self, args: &[Value]) -> EnteredArgLocs {
        let source_ctx = self.cmd_frame_top().and_then(|top| {
            (top.kind == CmdFrameKind::Source && top.saved_cmd_val.is_none())
                .then(|| top.file.clone().map(|f| (f, top.base_line)))
                .flatten()
        });
        let mut entered = EnteredArgLocs::empty();
        let file_ref = source_ctx.as_ref().map(|(f, _)| Rc::clone(f));
        for (i, arg) in args.iter().enumerate().skip(1) {
            if arg.is_imm() || arg.is_unset() || arg.is_canonical_list() || arg.lazy_len().is_some()
            {
                continue;
            }
            let Some(id) = arg.obj_id() else {
                continue;
            };
            if arg.has_la() {
                if let Some(entry) = self.line_la.get_mut(&id) {
                    entry.ref_count += 1;
                    entered.push(id);
                    continue;
                }
            }
            let Some((_, base_line)) = source_ctx else {
                continue;
            };
            if let Some((wl, _)) = self.literal_word_line_and_span(i, arg.as_str(), args.len()) {
                let loc = LiteralArgLoc {
                    file: Rc::clone(file_ref.as_ref().unwrap()),
                    line: base_line + wl.max(1) - 1,
                    ref_count: 1,
                };
                self.line_la.insert(id, loc);
                arg.mark_la();
                entered.push(id);
            }
        }
        entered
    }

    // TIP #280 (`TclArgumentRelease`): decrement refcounts for all object IDs
    // registered by the matching [`Interp::enter_arg_locs`] call.
    mut_methods! {
        #[inline]
        pub fn release_arg_locs(s, entered: EnteredArgLocs) -> () {
            if !entered.is_empty() {
                s.release_arg_locs_slow(entered);
            }
        }
    }

    mut_methods! {
        #[inline(never)]
        fn release_arg_locs_slow(s, entered: EnteredArgLocs) -> () {
            for &id in entered.inline[..entered.len as usize]
                .iter()
                .chain(entered.spill.iter())
            {
                if let Some(entry) = s.line_la.get_mut(&id) {
                    if entry.ref_count > 1 {
                        entry.ref_count -= 1;
                    } else {
                        s.line_la.remove(&id);
                    }
                }
            }
        }
    }

    // TIP #280 (`TclArgumentGet`): look up source provenance `(file, line)`
    // for a `Value` passed through wrapper procs (e.g. `uplevel 1 $script`).
    ref_methods! {
        /// TIP #280 (`TclArgumentGet`): look up source provenance `(file, line)`
        /// for a `Value` passed through wrapper procs (e.g. `uplevel 1 $script`).
        pub fn get_arg_loc(s, val: &Value) -> Option<(Rc<str>, usize)> {
            if !val.has_la() || !val.has_str_rep() || val.is_canonical_list() {
                return None;
            }
            let entry = s.line_la.get(&val.obj_id()?)?;
            Some((Rc::clone(&entry.file), entry.line))
        }
    }

    // Resolve the `(CmdFrameKind, file, base_line)` provenance for a script
    // argument `args[word_idx]` (`val`) about to be executed by `eval`,
    // `uplevel`, `namespace eval`, `catch`, `if`, `while`, `for`, `foreach`,
    // `switch`, `interp eval`, etc.
    ref_methods! {
        pub fn resolve_script_provenance(s, word_idx: usize, val: &Value, total_args: usize) -> (CmdFrameKind, Option<Rc<str>>, usize) {
            if let Some(top) = s
                .cmd_frame_top()
                .filter(|t| t.kind == CmdFrameKind::Source && t.saved_cmd_val.is_none())
            {
                if let Some((wl, _)) = s.literal_word_line_and_span(word_idx, val.as_str(), total_args) {
                    return (
                        CmdFrameKind::Source,
                        top.file.clone(),
                        top.base_line + wl.max(1) - 1,
                    );
                }
            }
            if let Some((file, line)) = s.get_arg_loc(val) {
                return (CmdFrameKind::Source, Some(file), line);
            }
            (CmdFrameKind::Eval, None, 1)
        }
    }

    // TIP #280: evaluate a condition expression `args[word_idx]` with
    // `cur_cmd_line_abs` temporarily shifted to the literal/expanded word's
    // line so `[...]` inside `{*}` condition words reports the right line.
    mut_methods! {
        pub fn eval_expr_cond_arg(s, word_idx: usize, expr_val: &Value, total_args: usize) -> crate::error::Result<Value> {
            let (saved_abs, saved_line) = (s.cur_cmd_line_abs, s.cur_cmd_line);
            if let Some((wl, _)) = s.literal_word_line_and_span(word_idx, expr_val.as_str(), total_args) {
                s.cur_cmd_line_abs = wl;
                s.cur_cmd_line = wl;
            }
            let r = s.eval_expr_cond(expr_val.as_str());
            (s.cur_cmd_line_abs, s.cur_cmd_line) = (saved_abs, saved_line);
            r
        }
    }

    // Build the bottom-to-top list of currently visible `varFrame` IDs
    // (`[0, ...]` — global frame `0`, interleaved with visible proc frames
    // and open `namespace eval` scopes), matching Tcl 9.1's `varFramePtr`
    // chain (`tclCmdIL.c:1409-1423`).
    ref_methods! {
        pub fn visible_var_frame_ids(s) -> Vec<u64> {
            let ns_frames = s.ns_frames();
            let mut out = Vec::with_capacity(1 + s.frames.len() + ns_frames.len());
            out.push(0u64);
            let mut ni = 0usize;
            for f in s.frames.iter().filter(|f| !f.is_ns_frame) {
                let target_ns = f.ns_depth.min(ns_frames.len());
                if target_ns > ni {
                    for frame in &ns_frames[ni..target_ns] {
                        out.push(frame.frame_id);
                    }
                    ni = target_ns;
                }
                out.push(f.frame_id);
            }
            for frame in &ns_frames[ni..] {
                out.push(frame.frame_id);
            }
            out
        }
    }
}
