//! TIP #280 (`info frame`): command-frame stack, literal-argument provenance
//! (`lineLAPtr`), and list-element offset scanning.
//!
//! Mirrors Tcl 9.1's `CmdFrame` + `TclArgumentEnter`/`TclArgumentRelease`/
//! `TclArgumentGet` (`tclBasic.c`, `tclCmdIL.c`).

use std::rc::Rc;

use rtcl_ir::bytecode::{count_lines_with_cl, SrcSpan};

use crate::interp::Interp;
use crate::value::Value;

/// Origin kind of an executing [`CmdFrame`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CmdFrameKind {
    /// Sourced script file or literal script/body anchored to a source file.
    Source,
    /// Dynamic script (`eval`, `uplevel`, `namespace eval`, `if`, `switch`, …).
    Eval,
    /// Unanchored `proc` or `apply` body (no source file).
    Proc,
}

/// One active script-execution frame on [`Interp::cmd_frames`].
#[derive(Debug, Clone)]
pub(crate) struct CmdFrame {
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
pub(crate) struct LiteralArgLoc {
    pub file: Rc<str>,
    pub line: usize,
    pub ref_count: u32,
}

/// Stack-backed handle of object IDs registered by [`Interp::enter_arg_locs`]
/// — zero heap allocation for the overwhelming case (0..=4 literal args).
pub(crate) struct EnteredArgLocs {
    len: u8,
    inline: [usize; 4],
    spill: Vec<usize>,
}

impl EnteredArgLocs {
    #[inline]
    pub(crate) const fn empty() -> Self {
        Self {
            len: 0,
            inline: [0; 4],
            spill: Vec::new(),
        }
    }

    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.len == 0 && self.spill.is_empty()
    }

    #[inline]
    fn push(&mut self, id: usize) {
        let n = self.len as usize;
        if n < self.inline.len() {
            self.inline[n] = id;
            self.len += 1;
        } else {
            self.spill.push(id);
        }
    }
}

impl Interp {
    /// Allocate a fresh non-zero `CallFrame` / `ns_eval` frame identity.
    #[inline]
    pub(crate) fn alloc_frame_id(&mut self) -> u64 {
        let id = self.next_frame_id;
        self.next_frame_id = self.next_frame_id.wrapping_add(1).max(1);
        id
    }

    /// Push a script-execution [`CmdFrame`], snapshotting the caller's active
    /// command site onto the previous top frame (if any).
    #[inline]
    pub(crate) fn push_cmd_frame(
        &mut self,
        kind: CmdFrameKind,
        file: Option<Rc<str>>,
        base_line: usize,
    ) {
        if let Some(top) = self.cmd_frames.last_mut() {
            if top.saved_cmd_val.is_none() {
                top.saved_line = self.cur_cmd_line_abs.max(1);
                top.saved_cmd_src = Some(Rc::clone(&self.cur_source));
                top.saved_cmd_span = self.cur_cmd_text;
            }
        }
        self.cmd_frames.push(CmdFrame {
            kind,
            file,
            base_line: base_line.max(1),
            saved_line: 1,
            saved_cmd_src: None,
            saved_cmd_span: SrcSpan { start: 0, end: 0 },
            saved_cmd_val: None,
            call_frame_id: self.phys_call_frame.0,
            proc_name: self.phys_call_frame.1.clone(),
            lambda_term: self.phys_call_frame.2.clone(),
        });
    }

    /// Push the CmdFrame of an *inlined* body script in the file-execution
    /// context.  tclsh dispatches top-level file `if`/`while`/`for` bodies
    /// through Tcl_EvalObjEx, so each active body is its own `info frame`
    /// level (`frame 1` = the containing construct); rtcl compiles those
    /// bodies inline, so the VM opens the equivalent frame around the body
    /// region.  Proc/eval units compile bodies inline in tclsh too and must
    /// NOT gain a level — `in_file_script` is exactly that discriminator.
    #[inline]
    pub(crate) fn push_inline_body_frame(&mut self) -> bool {
        // Only the outermost body of a file-context command is a separate
        // script evaluation in tclsh; a construct nested inside that body
        // belongs to the same compiled unit and adds no frame (the same
        // rule the Body/Next error-frame path encodes).
        if !self.in_file_script || self.file_body_depth != 0 {
            return false;
        }
        let Some(top) = self.cmd_frames.last() else {
            return false;
        };
        let (kind, file) = (top.kind, top.file.clone());
        // saved/current command lines are already absolute in the file
        // unit; a base of 1 keeps `base + rel - 1` from double-counting.
        self.push_cmd_frame(kind, file, 1);
        self.file_body_depth += 1;
        true
    }

    /// Retire a frame opened by [`Self::push_inline_body_frame`].
    #[inline]
    pub(crate) fn pop_inline_body_frame(&mut self) {
        if self.file_body_depth > 0 {
            self.file_body_depth -= 1;
        }
        self.pop_cmd_frame();
    }

    /// Push a pure-list `eval`/`uplevel` frame (line 1, `type eval`, lazily
    /// rendered from `list_val` without eager stringification).
    #[inline]
    pub(crate) fn push_pure_list_cmd_frame(&mut self, list_val: Value) {
        if let Some(top) = self.cmd_frames.last_mut() {
            if top.saved_cmd_val.is_none() {
                top.saved_line = self.cur_cmd_line_abs.max(1);
                top.saved_cmd_src = Some(Rc::clone(&self.cur_source));
                top.saved_cmd_span = self.cur_cmd_text;
            }
        }
        self.cmd_frames.push(CmdFrame {
            kind: CmdFrameKind::Eval,
            file: None,
            base_line: 1,
            saved_line: 1,
            saved_cmd_src: None,
            saved_cmd_span: SrcSpan { start: 0, end: 0 },
            saved_cmd_val: Some(list_val),
            call_frame_id: self.phys_call_frame.0,
            proc_name: self.phys_call_frame.1.clone(),
            lambda_term: self.phys_call_frame.2.clone(),
        });
    }

    /// Pop the innermost [`CmdFrame`].
    #[inline]
    pub(crate) fn pop_cmd_frame(&mut self) {
        // 协程挂起展开（coro_suspend_park 在席）：弹出的帧属于协程帧链，
        // 改道入停放栈（oo-22.3-6/X15——随记录冻结，resume 回放时压回）。
        if let Some(park) = self.coro.coro_suspend_park.as_mut() {
            if let Some(f) = self.cmd_frames.pop() {
                park.push(f);
            }
            return;
        }
        self.cmd_frames.pop();
    }

    /// Update the innermost [`CmdFrame`] when `tailcall` rebinds the current
    /// `CallFrame` to a new proc definition.
    pub(crate) fn rebind_top_cmd_frame(
        &mut self,
        kind: CmdFrameKind,
        file: Option<Rc<str>>,
        base_line: usize,
        proc_name: Option<Rc<str>>,
        lambda_term: Option<Rc<str>>,
    ) {
        self.phys_call_frame.1 = proc_name.clone();
        self.phys_call_frame.2 = lambda_term.clone();
        if let Some(top) = self.cmd_frames.last_mut() {
            top.kind = kind;
            top.file = file;
            top.base_line = base_line.max(1);
            top.proc_name = proc_name;
            top.lambda_term = lambda_term;
        }
    }

    /// Unit-relative 1-based line of byte offset `pos` in `self.cur_source`
    /// (counting both physical `\n` and TIP #280 `self.cur_cl_locs`).
    #[inline]
    pub(crate) fn unit_line_at(&self, pos: usize) -> usize {
        let pos = pos.min(self.cur_source.len());
        let bp = self.cur_cmd_base_pos;
        if pos >= bp && bp <= self.cur_source.len() {
            self.cur_cmd_base_line
                + count_lines_with_cl(&self.cur_source, self.cur_cl_locs.as_deref(), bp, pos)
        } else {
            1 + count_lines_with_cl(&self.cur_source, self.cur_cl_locs.as_deref(), 0, pos)
        }
    }

    /// Locate the unit-relative 1-based line (and optional `(inner_start,
    /// inner_end)` byte span in `self.cur_source`) of argument `word_idx` if
    /// it was written as a literal word (braced, simple quoted, bare, or
    /// expanded from a `{*}` literal word) of the currently executing command.
    pub(crate) fn literal_word_line_and_span(
        &self,
        word_idx: usize,
        val_str: &str,
        total_args: usize,
    ) -> Option<(usize, Option<(u32, u32)>)> {
        if self.cur_cmd_word_srcs.is_empty() || self.cur_source.is_empty() {
            return None;
        }
        // Fast path: 1-to-1 alignment between source words and evaluated args
        // (no `{*}` expansion in this command).
        if self.cur_cmd_word_srcs.len() == total_args {
            let span = *self.cur_cmd_word_srcs.get(word_idx)?;
            if (span.end as usize) > self.cur_source.len() || span.start > span.end {
                return None;
            }
            let src = span.slice(&self.cur_source);
            if src.starts_with("{*}") {
                return self.expanded_literal_word_line(word_idx, val_str);
            }
            if let Some(inner) = src.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
                if inner == val_str
                    || (inner.contains('\\') && rtcl_parser::cook_braced_bsnl(inner) == val_str)
                {
                    return Some((
                        self.unit_line_at(span.start as usize),
                        Some((span.start + 1, span.end - 1)),
                    ));
                }
                return None;
            }
            if let Some(inner) = src.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
                if !inner.contains('$') && !inner.contains('[') {
                    if inner == val_str {
                        return Some((
                            self.unit_line_at(span.start as usize),
                            Some((span.start + 1, span.end - 1)),
                        ));
                    }
                    // Quoted literal with only `\<newline>` folding (no other
                    // backslash escapes that shift lines artificially).
                    if inner.contains('\\') && rtcl_parser::cook_braced_bsnl(inner) == val_str {
                        return Some((
                            self.unit_line_at(span.start as usize),
                            Some((span.start + 1, span.end - 1)),
                        ));
                    }
                }
                return None;
            }
            // Bare literal word (no substitution characters).
            if src == val_str && !src.contains(['$', '[', '\\']) {
                return Some((
                    self.unit_line_at(span.start as usize),
                    Some((span.start, span.end)),
                ));
            }
            return None;
        }
        self.expanded_literal_word_line(word_idx, val_str)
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
            if let Some(rest) = src.strip_prefix("{*}") {
                let (inner_off, inner, is_simple) = if let Some(b) =
                    rest.strip_prefix('{').and_then(|s| s.strip_suffix('}'))
                {
                    (span.start as usize + 4, b, true)
                } else if let Some(q) = rest.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
                    // info-33.2 vs 33.2a: quoted `{*}"..."` with `\n` or other
                    // escapes / substitutions is NOT a simple literal.
                    let simple = !q.contains(['\\', '$', '[']);
                    (span.start as usize + 4, q, simple)
                } else {
                    // Dynamic `{*}$var` — unknown element count, cannot map
                    // subsequent arguments reliably.
                    return None;
                };
                let cooked = if inner.contains('\\') {
                    rtcl_parser::cook_braced_bsnl(inner)
                } else {
                    inner.to_string()
                };
                let elems = Value::from_str(&cooked).as_list()?;
                let n = elems.len();
                if target_arg < cur_arg + n {
                    if !is_simple {
                        return None;
                    }
                    let elem_idx = target_arg - cur_arg;
                    if elems.get(elem_idx).map(|v| v.as_str()) != Some(val_str) {
                        return None;
                    }
                    let (rel_s, rel_e) =
                        rtcl_parser::scan::list_element_byte_span(inner, elem_idx)?;
                    let abs_s = inner_off + rel_s;
                    let abs_e = inner_off + rel_e;
                    return Some((self.unit_line_at(abs_s), Some((abs_s as u32, abs_e as u32))));
                }
                cur_arg += n;
            } else {
                if cur_arg == target_arg {
                    if let Some(inner) = src.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
                        if inner == val_str
                            || (inner.contains('\\')
                                && rtcl_parser::cook_braced_bsnl(inner) == val_str)
                        {
                            return Some((
                                self.unit_line_at(span.start as usize),
                                Some((span.start + 1, span.end - 1)),
                            ));
                        }
                    } else if let Some(inner) =
                        src.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
                    {
                        if !inner.contains(['$', '['])
                            && (inner == val_str
                                || (inner.contains('\\')
                                    && rtcl_parser::cook_braced_bsnl(inner) == val_str))
                        {
                            return Some((
                                self.unit_line_at(span.start as usize),
                                Some((span.start + 1, span.end - 1)),
                            ));
                        }
                    } else if src == val_str && !src.contains(['$', '[', '\\']) {
                        return Some((
                            self.unit_line_at(span.start as usize),
                            Some((span.start, span.end)),
                        ));
                    }
                    return None;
                }
                cur_arg += 1;
            }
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
    pub(crate) fn enter_arg_locs(&mut self, args: &[Value]) -> EnteredArgLocs {
        if args.len() <= 1 {
            return EnteredArgLocs::empty();
        }
        // Quick scan: if every arg is an immediate integer (e.g. `fib 25`),
        // skip all CmdFrame / span checks immediately.
        if args[1..].iter().all(|a| a.is_imm() || a.is_unset()) {
            return EnteredArgLocs::empty();
        }
        self.enter_arg_locs_slow(args)
    }

    #[inline(never)]
    fn enter_arg_locs_slow(&mut self, args: &[Value]) -> EnteredArgLocs {
        let source_ctx = self.cmd_frames.last().and_then(|top| {
            if top.kind == CmdFrameKind::Source && top.saved_cmd_val.is_none() {
                top.file.clone().map(|f| (f, top.base_line))
            } else {
                None
            }
        });
        let mut entered = EnteredArgLocs::empty();
        for (i, arg) in args.iter().enumerate().skip(1) {
            // lazy 视图（arithseries/lazy concat）永不可能是编译期字面量
            // （词文本 ≠ 值串，行锚登记必失败），且行锚比对要 `as_str`
            // ——那会把 Series 的字节面提前物化（oracle：proc 传参不生
            // 成 series 的 obj->bytes，representation 报 no string rep）。
            if arg.is_imm() || arg.is_unset() || arg.is_canonical_list() || arg.lazy_len().is_some()
            {
                continue;
            }
            let Some(id) = arg.obj_id() else {
                continue;
            };
            // Already tracked from an outer frame: just bump refcount so it
            // stays alive across this call (matching `tclBasic.c:5816`).
            if arg.has_la() {
                if let Some(entry) = self.line_la.get_mut(&id) {
                    entry.ref_count += 1;
                    entered.push(id);
                    continue;
                }
            }
            // Fresh literal argument in an anchored `Source` frame.
            let Some((ref file, base_line)) = source_ctx else {
                continue;
            };
            if let Some((wl, _)) = self.literal_word_line_and_span(i, arg.as_str(), args.len()) {
                let abs_line = base_line + wl.max(1) - 1;
                self.line_la.insert(
                    id,
                    LiteralArgLoc {
                        file: Rc::clone(file),
                        line: abs_line,
                        ref_count: 1,
                    },
                );
                arg.mark_la();
                entered.push(id);
            }
        }
        entered
    }

    /// TIP #280 (`TclArgumentRelease`): decrement refcounts for all object IDs
    /// registered by the matching [`Interp::enter_arg_locs`] call.
    #[inline]
    pub(crate) fn release_arg_locs(&mut self, entered: EnteredArgLocs) {
        if entered.is_empty() {
            return;
        }
        self.release_arg_locs_slow(entered);
    }

    #[inline(never)]
    fn release_arg_locs_slow(&mut self, entered: EnteredArgLocs) {
        for &id in &entered.inline[..entered.len as usize] {
            if let Some(entry) = self.line_la.get_mut(&id) {
                if entry.ref_count > 1 {
                    entry.ref_count -= 1;
                } else {
                    self.line_la.remove(&id);
                }
            }
        }
        for id in entered.spill {
            if let Some(entry) = self.line_la.get_mut(&id) {
                if entry.ref_count > 1 {
                    entry.ref_count -= 1;
                } else {
                    self.line_la.remove(&id);
                }
            }
        }
    }

    /// TIP #280 (`TclArgumentGet`): look up source provenance `(file, line)`
    /// for a `Value` passed through wrapper procs (e.g. `uplevel 1 $script`).
    pub(crate) fn get_arg_loc(&self, val: &Value) -> Option<(Rc<str>, usize)> {
        if !val.has_la() || !val.has_str_rep() || val.is_canonical_list() {
            return None;
        }
        let id = val.obj_id()?;
        let entry = self.line_la.get(&id)?;
        Some((Rc::clone(&entry.file), entry.line))
    }

    /// Resolve the `(CmdFrameKind, file, base_line)` provenance for a script
    /// argument `args[word_idx]` (`val`) about to be executed by `eval`,
    /// `uplevel`, `namespace eval`, `catch`, `if`, `while`, `for`, `foreach`,
    /// `switch`, `interp eval`, etc.
    pub(crate) fn resolve_script_provenance(
        &self,
        word_idx: usize,
        val: &Value,
        total_args: usize,
    ) -> (CmdFrameKind, Option<Rc<str>>, usize) {
        // 1. Direct literal word in an anchored `Source` frame (immune to
        //    constant-pool literal sharing — `info-39.0`!).
        if let Some(top) = self.cmd_frames.last() {
            if top.kind == CmdFrameKind::Source && top.saved_cmd_val.is_none() {
                if let Some((wl, _)) =
                    self.literal_word_line_and_span(word_idx, val.as_str(), total_args)
                {
                    let abs_line = top.base_line + wl.max(1) - 1;
                    return (CmdFrameKind::Source, top.file.clone(), abs_line);
                }
            }
        }
        // 2. Tracked literal argument forwarded through wrapper procs (`lineLAPtr`).
        if let Some((file, line)) = self.get_arg_loc(val) {
            return (CmdFrameKind::Source, Some(file), line);
        }
        // 3. Dynamic script.
        (CmdFrameKind::Eval, None, 1)
    }

    /// TIP #280: evaluate a condition expression `args[word_idx]` with
    /// `cur_cmd_line_abs` temporarily shifted to the literal/expanded word's
    /// line so `[...]` inside `{*}` condition words reports the right line.
    pub(crate) fn eval_expr_cond_arg(
        &mut self,
        word_idx: usize,
        expr_val: &Value,
        total_args: usize,
    ) -> crate::error::Result<Value> {
        let saved_abs = self.cur_cmd_line_abs;
        let saved_line = self.cur_cmd_line;
        if let Some((wl, _)) =
            self.literal_word_line_and_span(word_idx, expr_val.as_str(), total_args)
        {
            self.cur_cmd_line_abs = wl;
            self.cur_cmd_line = wl;
        }
        let r = self.eval_expr_cond(expr_val.as_str());
        self.cur_cmd_line_abs = saved_abs;
        self.cur_cmd_line = saved_line;
        r
    }

    /// Build the bottom-to-top list of currently visible `varFrame` IDs
    /// (`[0, ...]` — global frame `0`, interleaved with visible proc frames
    /// and open `namespace eval` scopes), matching Tcl 9.1's `varFramePtr`
    /// chain (`tclCmdIL.c:1409-1423`).
    pub(crate) fn visible_var_frame_ids(&self) -> Vec<u64> {
        let mut out = Vec::with_capacity(1 + self.frames.len() + self.ns.ns_frame_ids.len());
        out.push(0u64); // global/root CallFrame
        let mut ni = 0usize;
        for f in &self.frames {
            if f.is_ns_frame {
                continue;
            }
            let target_ns = f.ns_depth.min(self.ns.ns_frame_ids.len());
            while ni < target_ns {
                out.push(self.ns.ns_frame_ids[ni]);
                ni += 1;
            }
            out.push(f.frame_id);
        }
        while ni < self.ns.ns_frame_ids.len() {
            out.push(self.ns.ns_frame_ids[ni]);
            ni += 1;
        }
        out
    }
}
