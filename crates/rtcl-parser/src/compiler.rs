//! Compiler — transforms a [`crate`] AST into [`ByteCode`].
//!
//! ## Compilation strategy
//!
//! 1. **Control-flow commands** (`set`, `if`, `while`, `for`, `break`,
//!    `continue`, `return`, `exit`, `expr`, `incr`) are compiled to *native
//!    VM opcodes* — no command-table lookup at runtime.  Loop bodies and
//!    if-branches are compiled **inline** (the body string is parsed and
//!    compiled recursively), eliminating per-iteration reparsing.
//!
//! 2. **Known built-in commands** (e.g. `string`, `list`, `foreach`,
//!    `proc`, `puts`, …) are compiled to `Call { cmd_id, argc }`.
//!    The `cmd_id` comes from [`CmdId`]; the VM dispatches through a
//!    unified function-pointer table.
//!
//! 3. **Unknown / dynamic commands** fall back to `DynCall { argc }`.

use crate::bytecode::{ByteCode, CmdSite, ForeachInfo, SrcSpan, VarTarget};
use crate::opcode::{CmdId, OpCode};
use crate::{Command, Word};
use std::rc::Rc;

// ---------------------------------------------------------------------------
// Loop context — tracks the active loop during compilation so that `break`
// and `continue` inside inline-compiled bodies can be resolved.
// ---------------------------------------------------------------------------

struct LoopCtx {
    /// Index of the `LoopEnter` instruction (to be patched later).
    #[allow(dead_code)]
    enter_idx: usize,
    /// PC of the continue target (loop condition re-check, or "next" step).
    continue_target: u32,
    /// Indices of `Jump` instructions that need patching to the break target.
    break_patches: Vec<usize>,
}

/// Tier1 内联折叠名单（单源，M3）：编译器据 [`Compiler`] 的折叠分派
/// 内联这些名字；rtcl-vm 的 `invalidate(Tier1LeafRenamed)` 据此 bump
/// 失效代、
/// proc 体编译据此探测「当前被遮蔽的折叠名」（M3 遮蔽感知折叠）。
/// 历史上的编译器/解释器双表 KEEP-IN-SYNC 注记由此收拢——加折叠形状
/// 时只改这一处。
pub const TIER1_FOLD_LEAVES: &[&str] = &[
    "set", "if", "while", "for", "expr", "incr", "return", "exit", "break", "continue", "foreach",
    "lmap", "lappend",
];

/// Literal-head mathop associative operators whose compiled form reverses
/// the argument block before folding (tclsh `CompileAssociativeBinaryOpCmd`).
/// The compiler only folds a head present in the per-unit resolved set
/// (`mathop_folds`), so shadowed/redefined names keep ordinary dispatch.
pub const ASSOC_MATHOP_HEADS: &[&str] = &["+", "*", "&", "|", "^"];

fn assoc_mathop_op(name: &str) -> Option<OpCode> {
    Some(match name {
        "+" => OpCode::Add,
        "*" => OpCode::Mul,
        "&" => OpCode::BitAnd,
        "|" => OpCode::BitOr,
        "^" => OpCode::BitXor,
        _ => return None,
    })
}

/// TclCompileScript nesting limit context: Tcl checks
/// `iPtr->numLevels / 5 > iPtr->maxNestingDepth / 4` at every
/// TclCompileScript entry, where `numLevels` counts active nested command
/// compilations (including the runtime evaluation levels already active).
/// `base_levels` seeds the runtime count, `max_depth` is the interp's
/// recursionlimit.  `UNLIMITED` (stand-alone compiler / JIT tooling) never
/// triggers.
#[derive(Clone, Copy, Debug)]
pub struct CompileDepth {
    pub base_levels: usize,
    pub max_depth: usize,
}

impl CompileDepth {
    pub const UNLIMITED: Self = Self {
        base_levels: 0,
        max_depth: usize::MAX,
    };

    #[inline]
    fn exceeded(&self, levels: usize) -> bool {
        levels / 5 > self.max_depth / 4
    }
}

/// Compile-unit entry configuration: each public `compile_unit*` wrapper
/// fills its few non-default fields and leaves the rest at [`UnitCfg::base`].
struct UnitCfg<'a> {
    locals_mode: bool,
    params: &'a [&'a str],
    toplevel_slots: bool,
    skip_folds: &'a [String],
    mathop_folds: &'a [String],
    trace_mode: bool,
    no_fuse: bool,
    cl_locs: Option<Rc<[u32]>>,
    depth: CompileDepth,
    raw_strings: bool,
}

impl<'a> UnitCfg<'a> {
    fn base() -> Self {
        Self {
            locals_mode: false,
            params: &[],
            toplevel_slots: false,
            skip_folds: &[],
            mathop_folds: &[],
            trace_mode: false,
            no_fuse: false,
            cl_locs: None,
            depth: CompileDepth::UNLIMITED,
            raw_strings: false,
        }
    }

    fn toplevel(self) -> Self {
        Self {
            locals_mode: true,
            toplevel_slots: true,
            ..self
        }
    }

    fn locals(self, params: &'a [&'a str]) -> Self {
        Self {
            locals_mode: true,
            params,
            ..self
        }
    }

    fn trace(self, trace_mode: bool) -> Self {
        Self { trace_mode, ..self }
    }

    fn raw(self, raw_strings: bool) -> Self {
        Self {
            raw_strings,
            ..self
        }
    }

    fn folds(
        self,
        skip_folds: &'a [String],
        mathop_folds: &'a [String],
        trace_mode: bool,
        no_fuse: bool,
    ) -> Self {
        Self {
            skip_folds,
            mathop_folds,
            trace_mode,
            no_fuse,
            ..self
        }
    }

    fn cl(self, cl_locs: Option<Rc<[u32]>>) -> Self {
        Self { cl_locs, ..self }
    }

    fn depth_raw(self, depth: CompileDepth, raw_strings: bool) -> Self {
        Self {
            depth,
            raw_strings,
            ..self
        }
    }
}

/// Compiler state.
pub struct Compiler {
    bytecode: ByteCode,
    /// Stack of active loops (innermost at the end).
    loops: Vec<LoopCtx>,
    /// The compilation unit's source text — every emitted [`CmdSite`] span
    /// points into it.  Inline-compiled bodies rebase their (body-relative)
    /// spans by [`Compiler::span_base`] so all sites share this one string.
    // perf-lint:expect(PERF001, reason = "unbounded script text shared across ByteCode clones — Rc<str> is the correct shared-ownership structure; SymId interning applies to bounded identifier sets, not arbitrary text")
    source: Rc<str>,
    /// Delta added to the AST spans of the text currently being compiled
    /// (0 at unit top level; body-value start offset inside a braced body).
    span_base: u32,
    /// Line number of the current text's first line (1-based Tcl lines;
    /// 0 at top level).  Absolute line = `line_base + command.line`.
    line_base: u32,
    /// The inlining-context base that site.line_delta installs as
    /// interp.line_offset while a command dispatches: nested fresh-unit
    /// evals (catch/switch-arm/namespace bodies) inherit it.  Tracks
    /// line_base except at inlined-bracket boundaries in TclEvalEx
    /// contexts, where tclsh keeps the nested scripts' numbering
    /// unit-relative (the bracket's inner lines are script-relative).
    line_ctx: u32,
    /// True while compiling the *next* script region of an inline `for`:
    /// a literal `continue` there escapes the loop (for-8.2), so it
    /// compiles to `LoopExit` + `Continue` instead of the plain op.  Saved
    /// and cleared around nested loop compilations — their bodies' breaks
    /// and continues belong to the nested loop.
    in_next: bool,
    /// 编译内联 `for` 起始脚本期间为 true：其中内联命令不计 cmd_count
    ///（oracle 编译 for 头不产生命令数——interp-34.4/34.7 账）。
    suppress_cmd_count: bool,
    /// Levels of `[...]` inlining open (see [`SUB_INLINE_NEST_LIMIT`]).
    sub_depth: u32,
    /// True while compiling a *procedure body*: parameters are seeded into
    /// the locals table and plain-name variable reads/writes of table
    /// names compile to slot ops (`LoadLocal`/`StoreLocal`/`IncrLocal`).
    /// The frame-side executor binds parameters positionally into slots
    /// and consults the same table from every name-keyed variable path,
    /// so uncompiled writers (foreach vars, lappend, catch results) stay
    /// correct.  Eval-level units never set this — their variables are
    /// globals/namespace vars, never frame slots.
    locals_mode: bool,
    /// 顶层 slot 单元（locals_mode 的槽位资格 + framed 错误帧保留 +
    /// foreach 保持分派 + 运行时非 proc 语境信号）。
    toplevel_slots: bool,
    /// M3 遮蔽感知折叠：名单内的叶名**不内联折叠**（一律分派——
    /// dispatch 运行时解析活绑定）。proc 体编译时由解释器传入当前
    /// 被遮蔽的 Tier1 叶名：折叠 op 绕过分派，遮蔽体不可见；体编译
    /// 时代的 epoch 戳只保证「编译后无新遮蔽」，不回溯既有遮蔽。
    /// D3 F3 起 eval/顶层单元同样传入（`compile_unit_skipping`/
    /// `compile_unit_toplevel_skipping`）——epoch > 0 时新编译/失配
    /// 重编译的单元按当前遮蔽面折叠，消费门（gate: code.epoch ==
    /// tier1_epoch）对重编译产物即刻放行；epoch 0 传入空单，产物与
    /// 旧 `compile_unit`/`compile_unit_toplevel` 逐字节同形。
    skip_folds: Vec<String>,
    /// F2 执行 trace 模式位（由解释器按「exec trace 在册」传入）：
    /// `true` 时 Tier1 折叠名（[`TIER1_FOLD_LEAVES`]）一律分派
    /// （`DynCall`）——tclsh 对一切命令触发 exec trace（含被 rtcl
    /// 内联的 set/incr/expr/while/foreach…），折叠 op 绕过分派即漏
    /// 触发（D-39① 精化项定谳的缺口）。trace 态编译的单元与树走查
    /// 同形：每条命令经 dispatch 站点，VM 的 `dispatch_dynamic` 括号
    /// 照发 enterstep/leavestep、`invoke_builtin_traced`/`call_proc`
    /// 照发 enter/leave。世界切换面（trace add/remove execution bump
    /// `tier1_epoch`）由 F3 的失配重编译承接，无新增机制。
    trace_mode: bool,
    /// Opt-in raw-string parser mode for secondary parses of literal
    /// bodies / brackets inside this unit.
    raw_strings: bool,
    /// 解析到 `::tcl::mathop` 的结合律算子字面头（解释器按当前
    /// namespace path/import 计算；被遮蔽/重定义的名字不在集内）。
    mathop_folds: Vec<String>,
    /// 单元源码的前缀行号索引（编译入口一次 O(n)）：内联体的
    /// `line_base` 重算从 O(off) 逐体重扫降到 O(log 行数) 查表。
    /// `line_of` 与被替换的 `count_lines` 同值（见类型注释）——
    /// 行号逐字节不变，只有扫描量变了。TIP #280：含 `cl_locs` 时同步合并
    /// 隐形续行偏移，保持 O(log 行数) 查表。
    line_index: LineIndex,
    /// TIP #280: sorted invisible continuation-line offsets in `self.source`
    /// (`None` when the unit has no collapsed `\<newline>`s).
    cl_locs: Option<Rc<[u32]>>,
    /// TclCompileScript nesting-limit context and current compile nesting
    /// level (Tcl's `iPtr->numLevels` during compilation).
    depth: CompileDepth,
    nest_levels: usize,
    /// Set once the nesting limit was reported; further compilation in this
    /// unit stops (the emitted error call terminates the script at runtime).
    compile_limit_hit: bool,
}

/// Unit source's line-start prefix index: byte offset of each 0-based
/// line start (`starts[0] == 0`, `starts[k] == k-th `\n` position + 1`,
/// merged with any TIP #280 invisible continuation offsets).
struct LineIndex {
    starts: Vec<u32>,
}

impl LineIndex {
    fn build(src: &str, cl: Option<&[u32]>) -> Self {
        let mut starts = Vec::with_capacity(64);
        starts.push(0u32);
        for (i, &b) in src.as_bytes().iter().enumerate() {
            if b == b'\n' {
                starts.push(i as u32 + 1);
            }
        }
        if let Some(locs) = cl {
            if !locs.is_empty() {
                starts.extend_from_slice(locs);
                starts.sort_unstable();
            }
        }
        LineIndex { starts }
    }

    /// Physical newlines in `src[..off]` plus TIP #280 continuation entries
    /// with `c <= off`.
    fn line_of(&self, off: usize) -> u32 {
        let off = u32::try_from(off).unwrap_or(u32::MAX);
        self.starts.partition_point(|&s| s <= off) as u32 - 1
    }
}

/// Nested `[...]` words one unit inlines before deeper ones fall back to
/// `EvalScript`. Inlining is native recursion in the compiler (a frame
/// chain per level, plus a re-parse of the remaining text) — a proc body
/// with 20,000 nested `[list [` used to abort at the `proc` definition.
/// The parser caps a script at [`crate::rd::SUB_NEST_LIMIT`] levels, so the
/// nested evals this leaves are at most that over this: a handful.
const SUB_INLINE_NEST_LIMIT: u32 = 50;

/// X15/info-30（bs-nl 二环 2026-12-08）：raw 词内容与 lexer 折行后的
/// cooked 值等值判——与 `rd::escape::process_braced_backslash_newline`
/// 同源：`\`+`\n`/`\r\n`+水平空白(` `|`\t`) → 单空格之外逐字相同。
fn cook_equiv(raw: &str, cooked: &str) -> bool {
    if raw == cooked {
        return true;
    }
    if !raw.contains('\\') {
        return false;
    }
    crate::rd::escape::process_braced_backslash_newline(raw) == cooked
}

/// May a name of this shape live in a proc's compiled locals table?
/// Slot names are plain: no `::` qualification, no array reference, and
/// non-empty (a parameter list may legally contain stranger names — those
/// bind through the name-keyed store instead, and a proc with any such
/// parameter forgoes slots entirely; see the frame-side gate in `call.rs`).
pub fn slot_candidate(name: &str) -> bool {
    !name.is_empty() && !name.contains('(') && !name.contains("::")
}

/// The tail name a `global`/`variable`/`upvar` word links under: the part
/// after the last `::` run (tclsh `IndexTailVarIfKnown`), when the word is
/// a plain literal — `None` for anything dynamic or empty-tailed.
fn link_tail(word: &Word) -> Option<String> {
    let Word::Literal(name) = word else {
        return None;
    };
    let tail = match name.rfind("::") {
        Some(i) => &name[i + 2..],
        None => name.as_str(),
    };
    if slot_candidate(tail) {
        Some(tail.to_string())
    } else {
        None
    }
}

/// Split a var-list literal into its variable names, conservatively:
/// plain whitespace-separated tokens, each free of the characters that
/// would make whitespace splitting disagree with Tcl's list parser
/// (`{}` grouping, `[]`/`$`/`"` substitution, `\` escapes).  Anything
/// else returns `None` — the caller dispatches the real command, whose
/// runtime list parse owns the exotic shapes (and their exact errors).
pub fn split_varlist_simple(value: &str) -> Option<Vec<&str>> {
    let mut out = Vec::new();
    for tok in value.split_whitespace() {
        if tok.contains(['{', '}', '[', ']', '"', '$', '\\']) {
            return None;
        }
        out.push(tok);
    }
    Some(out)
}

/// Parse the `foreach`/`lmap` varList/list/body shape into the per-group
/// variable-name lists; arity, `{*}` legality, literal varlists (non-empty)
/// and a literal trailing body all belong to the shared gate.
fn foreach_var_groups(cmd: &Command) -> Option<Vec<Vec<&str>>> {
    if cmd.words.len() < 4 || !cmd.words.len().is_multiple_of(2) {
        return None;
    }
    if cmd.words.iter().any(|w| matches!(w, Word::Expand(_))) {
        return None;
    }
    let ngroups = (cmd.words.len() - 2) / 2;
    let mut groups = Vec::with_capacity(ngroups);
    for g in 0..ngroups {
        let Word::Literal(vl) = &cmd.words[1 + 2 * g] else {
            return None;
        };
        let names = split_varlist_simple(vl)?;
        if names.is_empty() {
            return None;
        }
        groups.push(names);
    }
    matches!(cmd.words.last(), Some(Word::Literal(_))).then_some(groups)
}

fn lit_at(cmd: &Command, i: usize) -> Option<&str> {
    match cmd.words.get(i) {
        Some(Word::Literal(s)) => Some(s),
        _ => None,
    }
}

/// Parse the `if expr ?then? body ?elseif ...? ?else? body` arm grammar into
/// `(expr_idx, body_idx)` pairs plus an optional else-body index.  Shared by
/// the depth scan and the inline compiler so both accept the exact same
/// shapes.
///
/// TclCompileIfCmd's all-words gate lives here: every word must be a
/// TCL_TOKEN_SIMPLE_WORD (no substitution).  A quoted word like `"$j == 1"`
/// is not simple in tclsh, so the whole `if` stays on runtime dispatch where
/// words are substituted *before* TclNRIfObjCmd runs (if-10.2: elseif sees
/// the pre-command `$j`).
fn if_arms(cmd: &Command) -> Option<(Vec<(usize, usize)>, Option<usize>)> {
    if !cmd
        .words
        .iter()
        .all(|w| matches!(w, Word::Literal(_) | Word::ByteLiteral(_)))
    {
        return None;
    }
    let n = cmd.words.len();
    let mut arms = Vec::new();
    let mut else_body = None;
    let mut i = 1usize;
    loop {
        if i >= n {
            return None; // dangling keyword / no args
        }
        let expr_idx = i;
        i += 1;
        if let Some(Word::Literal(kw)) = cmd.words.get(i) {
            if kw == "then" {
                i += 1;
            }
        }
        if i >= n {
            return None; // condition without body
        }
        let body_idx = i;
        arms.push((expr_idx, body_idx));
        i += 1;
        match cmd.words.get(i) {
            None => break, // no else — false path pushes empty
            Some(Word::Literal(kw)) if kw == "elseif" => i += 1,
            Some(Word::Literal(kw)) if kw == "else" => {
                i += 1;
                if i + 1 != n {
                    return None; // missing body / trailing words
                }
                else_body = Some(i);
                break;
            }
            Some(_) => return None, // not a keyword
        }
    }
    Some((arms, else_body))
}

impl Compiler {
    /// Compile a parsed unit together with its source text.  `commands`
    /// spans must point into `source` (as [`crate::ScriptUnit::parse`]
    /// produces).  Sites referencing the source are emitted per command.
    /// F2：`trace_mode` 置位时 Tier1 折叠名一律分派（见
    /// [`Compiler::trace_mode`]）——执行面带 exec trace 的单元编译入
    /// 口传 `true`，树遍历逐字节同形的分派单元。非解释器调用方
    /// （jitsh/towasm/inspect 工具）传 `false` 与旧行为同形。
    // perf-lint:expect(PERF001, reason = "unbounded script text shared across ByteCode clones — Rc<str> is the correct shared-ownership structure; SymId interning applies to bounded identifier sets, not arbitrary text")
    pub fn compile_unit(source: Rc<str>, commands: &[Command], trace_mode: bool) -> ByteCode {
        Self::compile_impl(source, commands, UnitCfg::base().trace(trace_mode))
    }
    /// [`Self::compile_unit`] under the opt-in raw-string parser mode
    /// (`trace_mode = false`).
    pub fn compile_unit_raw(source: Rc<str>, commands: &[Command], raw_strings: bool) -> ByteCode {
        Self::compile_impl(source, commands, UnitCfg::base().raw(raw_strings))
    }
    /// 顶层 slot 单元（top-level slot 化 C1）：locals_mode 的槽位资格
    /// + 顶层语义保留——framed 错误帧、foreach/lmap 保持分派（bind 写
    /// 帧槽的顶层背衬 = C2）、运行时非 proc 语境信号
    ///（ByteCode.toplevel_slots）。
    // perf-lint:expect(PERF001, reason = "unbounded script text shared across ByteCode clones — Rc<str> is the correct shared-ownership structure; SymId interning applies to bounded identifier sets, not arbitrary text")
    pub fn compile_unit_toplevel(source: Rc<str>, commands: &[Command]) -> ByteCode {
        Self::compile_impl(source, commands, UnitCfg::base().toplevel())
    }
    /// [`Self::compile_unit`] + M3 遮蔽感知折叠。D3 F3 后 eval/顶层单元
    /// 的编译与失配重编译共用入口：epoch > 0 的世界里单元不再「恒空单
    /// + 恒 epoch 0」——当前被遮蔽的折叠名分派活绑定（编译产物与树遍历
    /// 逐字节同语义），epoch 戳由调用方（解释器）盖章为当前代。
    pub fn compile_unit_skipping(
        // perf-lint:expect(PERF001, reason = "unbounded script text shared across ByteCode clones — Rc<str> is the correct shared-ownership structure; SymId interning applies to bounded identifier sets, not arbitrary text")
        source: Rc<str>,
        commands: &[Command],
        skip_folds: &[String],
        trace_mode: bool,
        no_fuse: bool,
    ) -> ByteCode {
        Self::compile_impl(
            source,
            commands,
            UnitCfg::base().folds(skip_folds, &[], trace_mode, no_fuse),
        )
    }
    /// TIP #280 variant of [`Self::compile_unit_skipping`] carrying
    /// continuation-line offsets `cl_locs`.
    pub fn compile_unit_skipping_cl(
        // perf-lint:expect(PERF001, reason = "unbounded script text shared across ByteCode clones — Rc<str> is the correct shared-ownership structure; SymId interning applies to bounded identifier sets, not arbitrary text")
        source: Rc<str>,
        commands: &[Command],
        skip_folds: &[String],
        mathop_folds: &[String],
        trace_mode: bool,
        no_fuse: bool,
        cl_locs: Option<Rc<[u32]>>,
    ) -> ByteCode {
        Self::compile_impl(
            source,
            commands,
            UnitCfg::base()
                .folds(skip_folds, mathop_folds, trace_mode, no_fuse)
                .cl(cl_locs),
        )
    }
    /// [`Self::compile_unit_toplevel`] + M3 遮蔽感知折叠（见
    /// [`Compiler::skip_folds`]）。
    pub fn compile_unit_toplevel_skipping(
        // perf-lint:expect(PERF001, reason = "unbounded script text shared across ByteCode clones — Rc<str> is the correct shared-ownership structure; SymId interning applies to bounded identifier sets, not arbitrary text")
        source: Rc<str>,
        commands: &[Command],
        skip_folds: &[String],
        trace_mode: bool,
        no_fuse: bool,
    ) -> ByteCode {
        Self::compile_impl(
            source,
            commands,
            UnitCfg::base()
                .toplevel()
                .folds(skip_folds, &[], trace_mode, no_fuse),
        )
    }
    /// TIP #280 variant of [`Self::compile_unit_toplevel_skipping`] carrying
    /// continuation-line offsets `cl_locs`.
    pub fn compile_unit_toplevel_skipping_cl(
        // perf-lint:expect(PERF001, reason = "unbounded script text shared across ByteCode clones — Rc<str> is the correct shared-ownership structure; SymId interning applies to bounded identifier sets, not arbitrary text")
        source: Rc<str>,
        commands: &[Command],
        skip_folds: &[String],
        mathop_folds: &[String],
        trace_mode: bool,
        no_fuse: bool,
        cl_locs: Option<Rc<[u32]>>,
    ) -> ByteCode {
        Self::compile_impl(
            source,
            commands,
            UnitCfg::base()
                .toplevel()
                .folds(skip_folds, mathop_folds, trace_mode, no_fuse)
                .cl(cl_locs),
        )
    }
    /// Expects explicit parser options for secondary parses.
    pub fn compile_unit_skipping_cl_depth_raw(
        source: Rc<str>,
        commands: &[Command],
        skip_folds: &[String],
        mathop_folds: &[String],
        trace_mode: bool,
        no_fuse: bool,
        cl_locs: Option<Rc<[u32]>>,
        depth: CompileDepth,
        raw_strings: bool,
    ) -> ByteCode {
        Self::compile_impl(
            source,
            commands,
            UnitCfg::base()
                .folds(skip_folds, mathop_folds, trace_mode, no_fuse)
                .cl(cl_locs)
                .depth_raw(depth, raw_strings),
        )
    }
    /// Expects explicit parser options for secondary parses.
    pub fn compile_unit_toplevel_skipping_cl_depth_raw(
        source: Rc<str>,
        commands: &[Command],
        skip_folds: &[String],
        mathop_folds: &[String],
        trace_mode: bool,
        no_fuse: bool,
        cl_locs: Option<Rc<[u32]>>,
        depth: CompileDepth,
        raw_strings: bool,
    ) -> ByteCode {
        Self::compile_impl(
            source,
            commands,
            UnitCfg::base()
                .toplevel()
                .folds(skip_folds, mathop_folds, trace_mode, no_fuse)
                .cl(cl_locs)
                .depth_raw(depth, raw_strings),
        )
    }
    /// [`Self::compile_unit`] for a procedure body: `param_names` seed the
    /// locals table (slot i = the i-th name) and plain-name variable ops
    /// of table names compile to slot form.  The frame-side caller binds
    /// parameters positionally into slots — the order here is the contract.
    pub fn compile_unit_locals(
        // perf-lint:expect(PERF001, reason = "unbounded script text shared across ByteCode clones — Rc<str> is the correct shared-ownership structure; SymId interning applies to bounded identifier sets, not arbitrary text")
        source: Rc<str>,
        commands: &[Command],
        param_names: &[&str],
    ) -> ByteCode {
        Self::compile_impl(source, commands, UnitCfg::base().locals(param_names))
    }
    /// [`Self::compile_unit_locals`] + M3 遮蔽感知折叠：`skip_folds`
    /// 里的叶名不内联折叠（分派活绑定）。见 [`Compiler::skip_folds`]。
    pub fn compile_unit_locals_skipping(
        // perf-lint:expect(PERF001, reason = "unbounded script text shared across ByteCode clones — Rc<str> is the correct shared-ownership structure; SymId interning applies to bounded identifier sets, not arbitrary text")
        source: Rc<str>,
        commands: &[Command],
        param_names: &[&str],
        skip_folds: &[String],
        trace_mode: bool,
        no_fuse: bool,
    ) -> ByteCode {
        Self::compile_impl(
            source,
            commands,
            UnitCfg::base()
                .locals(param_names)
                .folds(skip_folds, &[], trace_mode, no_fuse),
        )
    }
    /// TIP #280 variant of [`Self::compile_unit_locals_skipping`] carrying
    /// continuation-line offsets `cl_locs`.
    pub fn compile_unit_locals_skipping_cl(
        // perf-lint:expect(PERF001, reason = "unbounded script text shared across ByteCode clones — Rc<str> is the correct shared-ownership structure; SymId interning applies to bounded identifier sets, not arbitrary text")
        source: Rc<str>,
        commands: &[Command],
        param_names: &[&str],
        skip_folds: &[String],
        mathop_folds: &[String],
        trace_mode: bool,
        no_fuse: bool,
        cl_locs: Option<Rc<[u32]>>,
    ) -> ByteCode {
        Self::compile_impl(
            source,
            commands,
            UnitCfg::base()
                .locals(param_names)
                .folds(skip_folds, mathop_folds, trace_mode, no_fuse)
                .cl(cl_locs),
        )
    }
    /// Expects explicit parser options for secondary parses.
    #[allow(clippy::too_many_arguments)]
    pub fn compile_unit_locals_skipping_cl_depth_raw(
        source: Rc<str>,
        commands: &[Command],
        param_names: &[&str],
        skip_folds: &[String],
        mathop_folds: &[String],
        trace_mode: bool,
        no_fuse: bool,
        cl_locs: Option<Rc<[u32]>>,
        depth: CompileDepth,
        raw_strings: bool,
    ) -> ByteCode {
        Self::compile_impl(
            source,
            commands,
            UnitCfg::base()
                .locals(param_names)
                .folds(skip_folds, mathop_folds, trace_mode, no_fuse)
                .cl(cl_locs)
                .depth_raw(depth, raw_strings),
        )
    }

    fn compile_impl(source: Rc<str>, commands: &[Command], cfg: UnitCfg<'_>) -> ByteCode {
        let UnitCfg {
            locals_mode,
            params,
            toplevel_slots,
            skip_folds,
            mathop_folds,
            trace_mode,
            no_fuse,
            cl_locs,
            depth,
            raw_strings,
        } = cfg;
        let line_index = LineIndex::build(&source, cl_locs.as_deref());
        let mut c = Compiler {
            bytecode: ByteCode::new(),
            loops: Vec::new(),
            sub_depth: 0,
            source: Rc::clone(&source),
            span_base: 0,
            line_base: 0,
            line_ctx: 0,
            in_next: false,
            suppress_cmd_count: false,
            locals_mode,
            toplevel_slots,
            skip_folds: skip_folds.to_vec(),
            mathop_folds: mathop_folds.to_vec(),
            trace_mode,
            raw_strings,
            line_index,
            cl_locs: cl_locs.clone(),
            depth,
            nest_levels: depth.base_levels,
            compile_limit_hit: false,
        };
        if locals_mode {
            // Track the slot-gate's param/table alignment here, where the
            // seeding happens: every param must be a slot candidate AND
            // land at the next index in order (duplicates and
            // non-candidate names break the positional contract the
            // runtime gate used to re-verify with a zip walk per call).
            let mut aligned = true;
            let mut expected = 0usize;
            for p in params {
                if slot_candidate(p) {
                    let idx = c.bytecode.add_local(p) as usize;
                    if idx != expected {
                        aligned = false;
                    }
                    expected += 1;
                } else {
                    aligned = false;
                }
            }
            if aligned {
                c.bytecode.params_aligned = Some(params.len());
            }
        }
        c.compile_commands(commands);
        // `locals_mode` must be visible to the optimization pipeline: the
        // slot-pair fusions are interpreter-only (name-keyed units keep
        // the JIT's accepted op set).
        c.bytecode.locals_mode = locals_mode;
        c.bytecode.toplevel_slots = toplevel_slots;
        // F4 诊断模式：no_fuse = 跳过超指令融合（规范窗口形状）。
        if no_fuse {
            c.bytecode.peephole_no_fuse();
        } else {
            c.bytecode.peephole();
        }
        c.bytecode.source = source;
        c.bytecode.cl_locs = cl_locs;
        // An operand the opcodes cannot carry makes the ops above
        // untrustworthy wherever it appears: the whole unit goes to the
        // tree-walk, which has no such limits.
        //
        // D2 第一步：白名单改读 [`rtcl_ir::opspec::OPS`] 的 `emittable`
        // 行字段——「编译器可发射」是每 op 一行的码表元数据，不再各持
        // 一份 match（旧的穷举-编译失败约束由 opspec 普查测试承接）。
        let overflow = c.bytecode.index_overflow();
        c.bytecode.fallback = overflow
            || !c
                .bytecode
                .ops()
                .iter()
                .all(|op| rtcl_ir::opspec::spec_of(op).emittable);
        c.bytecode
    }

    /// Compile a list of parsed commands into [`ByteCode`] (no source —
    /// sites carry empty spans).  Prefer [`Compiler::compile_unit`].
    pub fn compile(commands: &[Command]) -> ByteCode {
        Self::compile_unit(Rc::from(""), commands, false)
    }

    /// Compile a Tcl source string in one step (parse + compile).  检视
    /// 入口（disassemble/debug 工具面）：恒 `trace_mode = false`——与
    /// 执行世界的折叠形状无关。
    pub fn compile_script(source: &str) -> Result<ByteCode, crate::ParseError> {
        Self::compile_script_with_options(source, false)
    }

    /// [`Self::compile_script`] under the opt-in raw-string parser mode
    /// (both the top-level unit and secondary literal-body parses).
    pub fn compile_script_with_options(
        source: &str,
        raw_strings: bool,
    ) -> Result<ByteCode, crate::ParseError> {
        let commands = crate::parse_with_options(source, crate::ParseOptions { raw_strings })?;
        Ok(Self::compile_unit_raw(
            Rc::from(source),
            &commands,
            raw_strings,
        ))
    }

    // -----------------------------------------------------------------------
    // Internal — command-level
    // -----------------------------------------------------------------------

    fn parse_text(&self, text: &str) -> Result<Vec<Command>, crate::ParseError> {
        crate::parse_with_options(
            text,
            crate::ParseOptions {
                raw_strings: self.raw_strings,
            },
        )
    }

    fn compile_commands(&mut self, commands: &[Command]) {
        if self.compile_limit_hit {
            return;
        }
        // TclCompileScript entry check: `numLevels / 5 > maxNestingDepth / 4`
        // (see [`CompileDepth`]).
        if self.depth.exceeded(self.nest_levels) {
            let line = commands.first().map(|c| self.abs_line(c)).unwrap_or(0);
            self.emit_compile_limit_error(line);
            return;
        }
        for (i, cmd) in commands.iter().enumerate() {
            if self.compile_limit_hit {
                break;
            }
            if i > 0 {
                // Discard intermediate results (only the last result matters).
                self.bytecode.emit(OpCode::Pop, 0);
            }
            // TclCompileScript: `iPtr->numLevels++` around compiling each
            // command (restored afterwards) — this is what nested body
            // compilation observes as the static depth.
            self.nest_levels += 1;
            self.compile_command(cmd);
            self.nest_levels -= 1;
        }
    }

    /// Emit a runtime error call for the compile-time nesting limit (Tcl's
    /// `TclCompileSyntaxError`: the unit keeps executing up to this command,
    /// then raises the catchable limit error with `TCL LIMIT STACK`).
    fn emit_compile_limit_error(&mut self, line: u32) {
        if self.compile_limit_hit {
            return;
        }
        self.compile_limit_hit = true;
        const MSG: &str = "too many nested compilations (infinite loop?)";
        self.bytecode.emit_push_const("error", line);
        self.bytecode.emit_push_const(MSG, line);
        self.bytecode.emit_push_const(MSG, line);
        self.bytecode.emit_push_const("TCL LIMIT STACK", line);
        self.bytecode.emit(OpCode::DynCall { argc: 4 }, line);
    }

    /// Scan a literal script body for nested-compilation depth (Tcl compiles
    /// these bodies inline; rtcl's runtime dispatches them, so the scan is
    /// the compile-time depth accounting).  Parse failures are ignored here:
    /// the runtime evaluator owns their exact error framing.
    fn scan_script_text(&mut self, text: &str, line: u32) {
        if self.compile_limit_hit || text.is_empty() {
            return;
        }
        if let Ok(commands) = self.parse_text(text) {
            self.scan_commands(&commands, line);
        }
    }

    fn scan_body_word(&mut self, word: &Word, line: u32) {
        if let Word::Literal(s) = word {
            self.scan_script_text(s, line);
        }
    }

    fn scan_commands(&mut self, commands: &[Command], line: u32) {
        if self.compile_limit_hit {
            return;
        }
        if self.depth.exceeded(self.nest_levels) {
            self.emit_compile_limit_error(line);
            return;
        }
        for cmd in commands {
            if self.compile_limit_hit {
                break;
            }
            self.nest_levels += 1;
            self.scan_command(cmd, line);
            self.nest_levels -= 1;
        }
    }

    fn scan_word_subs(&mut self, word: &Word, line: u32) {
        match word {
            Word::CommandSub(script) => self.scan_script_text(script, line),
            Word::Concat(parts) => {
                for part in parts {
                    self.scan_word_subs(part, line);
                    if self.compile_limit_hit {
                        break;
                    }
                }
            }
            Word::Expand(inner) => self.scan_word_subs(inner, line),
            _ => {}
        }
    }

    /// Depth-scan one command inside a folded body (the actual compiler
    /// compiles inline bodies directly; this path covers bodies whose
    /// runtime commands are dispatched, i.e. inside try/catch scripts).
    fn scan_command(&mut self, cmd: &Command, line: u32) {
        if self.compile_limit_hit || cmd.words.is_empty() {
            return;
        }
        for w in &cmd.words {
            self.scan_word_subs(w, line);
            if self.compile_limit_hit {
                return;
            }
        }
        let Word::Literal(name) = &cmd.words[0] else {
            return;
        };
        match name.as_str() {
            "if" => self.scan_if(cmd, line),
            "while" if cmd.words.len() == 3 => {
                if matches!(cmd.words[1], Word::Literal(_)) {
                    self.scan_body_word(&cmd.words[2], line);
                }
            }
            "for" if cmd.words.len() == 5 => {
                if matches!(cmd.words[2], Word::Literal(_))
                    && matches!(cmd.words[1], Word::Literal(_))
                    && matches!(cmd.words[3], Word::Literal(_))
                    && matches!(cmd.words[4], Word::Literal(_))
                {
                    self.scan_body_word(&cmd.words[1], line);
                    self.scan_body_word(&cmd.words[4], line);
                    self.scan_body_word(&cmd.words[3], line);
                }
            }
            "foreach" | "lmap" if !self.toplevel_slots => {
                if self.scan_foreach_shape(cmd) {
                    let bi = cmd.words.len() - 1;
                    self.scan_body_word(&cmd.words[bi], line);
                }
            }
            "try" => self.scan_try(cmd, line),
            "catch" => self.scan_catch(cmd, line),
            _ => {}
        }
    }

    fn scan_foreach_shape(&self, cmd: &Command) -> bool {
        foreach_var_groups(cmd).is_some()
    }

    fn scan_if(&mut self, cmd: &Command, line: u32) {
        let Some((arms, else_body)) = if_arms(cmd) else {
            return;
        };
        for bi in arms.into_iter().map(|(_, bi)| bi).chain(else_body) {
            if let Word::Literal(s) = &cmd.words[bi] {
                self.scan_script_text(s, line);
                if self.compile_limit_hit {
                    return;
                }
            }
        }
    }

    /// Validate the `try` word shape: returns `(handler body words,
    /// finally body word)` or `None` when the command must dispatch.
    fn try_plan(cmd: &Command) -> Option<(Vec<usize>, Option<usize>)> {
        let n = cmd.words.len();
        if n < 2 {
            return None;
        }
        let tail = n - 2;
        let nhandlers = tail / 4;
        let rem = tail - nhandlers * 4;
        if rem != 0 && rem != 2 {
            return None;
        }
        let mut i = 2usize;
        let mut bodies = Vec::new();
        let mut last_present = true;
        for _ in 0..nhandlers {
            let kw = lit_at(cmd, i)?;
            let arg = lit_at(cmd, i + 1)?;
            let ok = match kw {
                "trap" => !arg.trim().is_empty(),
                "on" => {
                    arg.parse::<i64>().is_ok()
                        || matches!(arg, "ok" | "error" | "return" | "break" | "continue")
                }
                _ => false,
            };
            if !ok {
                return None;
            }
            let vars = lit_at(cmd, i + 2)?;
            if vars.contains("::") || vars.contains('(') || vars.split_whitespace().count() > 2 {
                return None;
            }
            let body = lit_at(cmd, i + 3)?;
            last_present = body != "-";
            if last_present {
                bodies.push(i + 3);
            }
            i += 4;
        }
        if nhandlers > 0 && !last_present {
            return None;
        }
        let mut finally_idx = None;
        if rem == 2 {
            if lit_at(cmd, i)? != "finally" {
                return None;
            }
            if !lit_at(cmd, i + 1)?.is_empty() {
                finally_idx = Some(i + 1);
            }
        }
        Some((bodies, finally_idx))
    }

    /// TclCompileTryCmd's compile gate + body/handler/finally scan.
    fn scan_try(&mut self, cmd: &Command, line: u32) {
        let Some((bodies, finally_idx)) = Self::try_plan(cmd) else {
            return;
        };
        if let Some(body) = lit_at(cmd, 1) {
            self.scan_script_text(body, line);
            if self.compile_limit_hit {
                return;
            }
        }
        for idx in bodies {
            if let Some(body) = lit_at(cmd, idx) {
                self.scan_script_text(body, line);
                if self.compile_limit_hit {
                    return;
                }
            }
        }
        if let Some(idx) = finally_idx {
            if let Some(body) = lit_at(cmd, idx) {
                self.scan_script_text(body, line);
            }
        }
    }

    /// TclCompileCatchCmd's compile gate + body scan.
    fn scan_catch(&mut self, cmd: &Command, line: u32) {
        let n = cmd.words.len();
        if !(2..=4).contains(&n) {
            return;
        }
        // Catch with result/opts variables only compiles inline when a local
        // variable table exists (proc body).
        if n >= 3 && !self.in_proc_body() {
            return;
        }
        for idx in 2..n {
            let Word::Literal(name) = &cmd.words[idx] else {
                return;
            };
            if name.is_empty() || name.contains("::") || name.contains('(') {
                return;
            }
        }
        if let Word::Literal(body) = &cmd.words[1] {
            self.scan_script_text(body, line);
        }
    }

    fn compile_command(&mut self, cmd: &Command) {
        if cmd.words.is_empty() {
            return;
        }

        let line = self.abs_line(cmd);
        let line_rel = if self.cl_locs.is_some() && !self.source.is_empty() {
            line.saturating_sub(self.line_base).max(1)
        } else {
            cmd.line as u32
        };

        // Record the command's source site and open its dispatch context —
        // the executor installs `sites[idx]` (text/line/word spans) as the
        // "current command" for errorInfo, replacing the tree-walk path's
        // per-command bookkeeping.
        let site_idx = self.bytecode.sites.len() as u32;
        let base = self.span_base;
        let word_srcs = if base == 0 {
            Rc::clone(&cmd.word_srcs)
        } else {
            Rc::from(
                cmd.word_srcs
                    .iter()
                    .map(|s| SrcSpan {
                        start: s.start + base,
                        end: s.end + base,
                    })
                    .collect::<Vec<SrcSpan>>(),
            )
        };
        self.bytecode.sites.push(CmdSite {
            text: SrcSpan {
                start: cmd.text.start + base,
                end: cmd.text.end + base,
            },
            line,
            line_rel,
            line_delta: self.line_ctx,
            word_srcs,
            count_cmd: !self.suppress_cmd_count,
        });
        self.bytecode.emit(OpCode::BeginCmd(site_idx), line);

        // --- Specialised codegen for known commands (first word is literal) --
        // Shapes the compiler cannot express exactly degrade to Tier-2/3
        // dispatch of the real builtin (exact semantics over coverage).
        // Tier-1 folding assumes the name still resolves to the builtin at
        // runtime; the executor guards that with its invalidation epoch.
        // KEEP IN SYNC: the fold list below is [`TIER1_FOLD_LEAVES`] —
        // `Interp::invalidate` (rtcl-vm interp/mod.rs) bumps its invalidation
        // epoch from the same single-source const.
        if let Word::Literal(name) = &cmd.words[0] {
            // Compiled associative mathop (tclsh CompileAssociativeBinaryOpCmd):
            // the interpreter hands us the heads that currently resolve to
            // ::tcl::mathop; >2 arguments evaluate left-to-right, then the
            // operand block is reversed so the fold association matches expr.
            // Trace mode keeps ordinary dispatch so execution traces fire.
            if !self.trace_mode
                && cmd.words.len() > 3
                && cmd.words.len() <= 1 + u16::MAX as usize
                && !cmd.words.iter().any(|w| matches!(w, Word::Expand(_)))
                && self.mathop_folds.iter().any(|h| h == name)
            {
                if let Some(op) = assoc_mathop_op(name) {
                    self.compile_assoc_mathop(cmd, op);
                    return;
                }
            }
            // M3 遮蔽感知折叠：编译时已被遮蔽的折叠名不内联（epoch 戳
            // 只防「编译后」的遮蔽；既有遮蔽在此点名分派——dispatch
            // 运行时解析活绑定，遮蔽体/内建皆按 tclsh 语义可见）。
            if self.skip_folds.iter().any(|s| s == name) {
                self.compile_dyncall(cmd);
                return;
            }
            // F2 执行 trace 态：折叠名一律分派——tclsh 对一切命令触发
            // exec trace，折叠 op 绕过分派即漏触发。分派形状下 VM 的
            // dispatch_dynamic/invoke_builtin_traced/call_proc 三层括号
            // 与树走查逐字节同发（D-39① 精化项的缺口由此闭合）。
            if self.trace_mode && TIER1_FOLD_LEAVES.contains(&name.as_str()) {
                self.compile_dyncall(cmd);
                return;
            }
            match name.as_str() {
                // ── Tier 1: compiled to native opcodes ──────────────────
                "set" if cmd.words.len() == 3 => return self.compile_set(cmd),
                "set" if cmd.words.len() == 2 => return self.compile_set_get(cmd),
                "if" => return self.compile_if(cmd),
                "while" if cmd.words.len() == 3 => return self.compile_while(cmd),
                "for" if cmd.words.len() == 5 => return self.compile_for(cmd),
                // foreach/lmap inline only in proc bodies (locals_mode) —
                // tclsh's compiledLocals requirement; every other context
                // (top level, eval, uplevel, namespace eval) keeps the
                // dispatched command's semantics.
                "foreach" if !self.toplevel_slots => return self.compile_foreach(cmd, false),
                "lmap" if !self.toplevel_slots => return self.compile_foreach(cmd, true),
                // 顶层 slot 单元：foreach/lmap 保持分派（bind 写帧槽的
                // 顶层背衬 = C2；framed 装饰语义亦依赖分派路径）。
                // `lappend <literal-var> <value>` — the list-builder shape
                // (build loops).  Folded to a slot/name op: the value word
                // compiles inline, the op appends through the variable's
                // canonical storage and leaves the new list as the result.
                // Every guard failure (traces, linked slots, non-list rep,
                // creation, dynamic var) falls back to dispatching the real
                // command with the assembled arguments.
                "lappend" if cmd.words.len() == 3 => return self.compile_lappend(cmd),
                // `global`/`variable`/`upvar` register their link names as
                // compiled locals (tclsh compiles these commands to
                // NSUPVAR/VARIABLE/UPVAR slot ops via
                // IndexTailVarIfKnown / TclLocalScalarFromToken): the link
                // then lists at its source position in the compiled
                // section, never in the hash section.  All-or-nothing per
                // command — any dynamic or non-slot-eligible name and
                // NOTHING registers (tclsh bails the compile, the runtime
                // command's links become frame-table hash entries).
                // Execution stays the dispatched builtin.
                "global" if self.in_proc_body() => {
                    self.register_linked_locals(cmd.words[1..].iter());
                    return self.compile_dyncall(cmd);
                }
                "variable" if self.in_proc_body() => {
                    self.register_linked_locals(cmd.words[1..].iter().step_by(2));
                    return self.compile_dyncall(cmd);
                }
                "upvar" if self.in_proc_body() => {
                    // `upvar ?level? other local ?other local ...?` — the
                    // first word is a level when it reads as one (integer
                    // or `#int`, tclsh TclObjGetFrame); the locals are
                    // then every second word after it.
                    let mut start = 1usize;
                    if let Some(Word::Literal(w0)) = cmd.words.get(1) {
                        let is_level = w0.parse::<i64>().is_ok()
                            || w0
                                .strip_prefix('#')
                                .map(|r| r.parse::<i64>().is_ok())
                                .unwrap_or(false);
                        if is_level {
                            start = 2;
                        }
                    }
                    self.register_linked_locals(cmd.words[start..].iter().skip(1).step_by(2));
                    return self.compile_dyncall(cmd);
                }
                // try/catch bodies are compiled recursively by tclsh's
                // compiler (TclCompileTryCmd / TclCompileCatchCmd).  The rtcl
                // compiler dispatches them at runtime, so mirror the compile
                // recursion here: it enforces the TclCompileScript nesting
                // limit (compile-13.3) without changing execution.
                "try" => {
                    self.scan_try(cmd, line);
                    if self.compile_limit_hit {
                        return;
                    }
                }
                "catch" => {
                    self.scan_catch(cmd, line);
                    if self.compile_limit_hit {
                        return;
                    }
                }
                "expr" => return self.compile_expr(cmd),
                "incr" if cmd.words.len() >= 2 => return self.compile_incr(cmd),
                "break" if cmd.words.len() == 1 => {
                    self.bytecode.emit(OpCode::Break, line);
                    return;
                }
                "continue" if cmd.words.len() == 1 => {
                    // Inside a `for` next script the continue ESCAPES the
                    // loop (for-8.2): leave this loop's context first, then
                    // hand the signal to the enclosing loop — a direct jump
                    // when one exists, the propagated error otherwise.
                    if self.in_next {
                        self.bytecode.emit(OpCode::LoopExit, line);
                    }
                    self.bytecode.emit(OpCode::Continue, line);
                    return;
                }
                "return" => return self.compile_return(cmd),
                "exit" => return self.compile_exit(cmd),

                // ── Tier 2: Call (known built-in command) ───────────────
                _ if CmdId::from_name(name).is_some() => {
                    return self.compile_call(cmd, name);
                }

                _ => {}
            }
        }

        // ── Tier 3: DynCall (unknown / dynamic) ────────────────────────
        self.compile_dyncall(cmd);
    }

    /// Rebase a word span from the current inline text into the unit's
    /// source coordinates.
    fn abs_word_span(&self, ws: &SrcSpan) -> SrcSpan {
        SrcSpan {
            start: ws.start + self.span_base,
            end: ws.end + self.span_base,
        }
    }

    /// Raw source text of a word span, rebased into `self.source`.
    fn word_src(&self, ws: &SrcSpan) -> &str {
        self.abs_word_span(ws).slice(&self.source)
    }

    fn save_ctx(&self) -> (u32, u32, u32) {
        (self.span_base, self.line_base, self.line_ctx)
    }

    fn restore_ctx(&mut self, saved: (u32, u32, u32)) {
        self.span_base = saved.0;
        self.line_base = saved.1;
        self.line_ctx = saved.2;
    }

    /// Absolute (unit-relative) 1-based line of `cmd`, accounting for any
    /// inline body being compiled and TIP #280 continuation offsets.
    fn abs_line(&self, cmd: &Command) -> u32 {
        if self.cl_locs.is_some() && !self.source.is_empty() {
            let abs_start = (self.span_base + cmd.text.start) as usize;
            return self.line_index.line_of(abs_start) + 1;
        }
        self.line_base + cmd.line as u32
    }

    // -----------------------------------------------------------------------
    // Word compilation
    // -----------------------------------------------------------------------

    /// Emit a read of variable `name`: the slot op when this unit's locals
    /// table holds the name (proc bodies only), the name-keyed op otherwise
    /// (the executor's name path consults the slot table at runtime, so
    /// both forms observe the same variable).
    /// 数组元素引用让**基名**占据一个局部槽位（tclsh 的编译局部表
    /// 同样把数组变量算作一个 local）：槽号只影响 INNER 诊断的操作码
    /// 选择（loadArray1/4）；运行期数组元素仍走名键路径，数组化时既有
    /// degrade 机制会把帧槽迁移回名存储。
    fn note_array_base(&mut self, name: &str) {
        if !self.locals_mode {
            return;
        }
        let Some(base) = name.strip_suffix(')') else {
            return;
        };
        let Some((base, _)) = base.split_once('(') else {
            return;
        };
        if slot_candidate(base) {
            self.bytecode.add_local(base);
        }
    }

    /// Register `name` in the locals table when this unit uses slots and
    /// the name is slot-eligible; returns its slot.
    fn local_slot(&mut self, name: &str) -> Option<u32> {
        if self.locals_mode && slot_candidate(name) {
            Some(self.bytecode.add_local(name))
        } else {
            None
        }
    }

    fn emit_var_read(&mut self, name: &str, line: u32) {
        self.note_array_base(name);
        // tclsh 的编译局部表对**读**也占槽（首次引用即登记）：
        // 未定义名读取失败时操作码按槽号选 loadScalar1/4。运行期
        // 未命中槽即报 can't read（proc 作用域无全局回落），链接
        // 变量由槽 aliased 路径回落名解析。
        if let Some(slot) = self.local_slot(name) {
            self.bytecode.emit(OpCode::LoadLocal(slot), line);
        } else {
            let idx = self.bytecode.add_const(name);
            self.bytecode.emit(OpCode::LoadVar(idx), line);
        }
    }

    /// `global`/`variable`/`upvar` link-name registration: all-or-nothing
    /// slot registration of the command's literal tail names.
    fn register_linked_locals<'a>(&mut self, words: impl Iterator<Item = &'a Word>) {
        let tails: Vec<Option<String>> = words.map(link_tail).collect();
        if tails.iter().all(Option::is_some) {
            for t in tails.into_iter().flatten() {
                self.bytecode.add_local(&t);
            }
        }
    }

    /// Compile a concatenation word in `Concat(n)` chunks (the opcode's
    /// count is u16, so longer words are joined in stretches).
    fn compile_concat_chunks(
        &mut self,
        parts: &[Word],
        line: u32,
        mut one: impl FnMut(&mut Self, &Word),
    ) {
        const MAX_PARTS: usize = u16::MAX as usize;
        let chunks: Vec<&[Word]> = if parts.len() <= MAX_PARTS {
            vec![parts]
        } else {
            parts.chunks(MAX_PARTS).collect()
        };
        for chunk in &chunks {
            for p in chunk.iter() {
                one(self, p);
            }
            if chunk.len() > 1 {
                self.bytecode.emit(OpCode::Concat(chunk.len() as u16), line);
            }
        }
        if chunks.len() > 1 {
            self.bytecode
                .emit(OpCode::Concat(chunks.len() as u16), line);
        }
    }

    fn compile_word(&mut self, word: &Word, line: u32) {
        match word {
            Word::Literal(s) => {
                // 字面量恒走常量池（堆 pure string——oracle 对象模型：
                // `set x 123` 的 123 是堆上 pure string obj，char 级
                // shimmer 需要对象身份落型位，imm 无位可置）。曾有
                // canonical 十进制小整数折叠 PushInt(n) 的快径（imm
                // 直推），2026-12-15 按 rep-shimmer 批撤除——命令实参
                // 字面量与 oracle 同为堆 pure string（imm 面仅存于
                // expr 编译器/算术结果，与 oracle 的 int-rep 差异为
                // 既有对象模型面分歧，报告记录；bench-compare 约束③
                // 验证零回归）。
                if s.is_empty() {
                    self.bytecode.emit(OpCode::PushEmpty, line);
                } else {
                    self.bytecode.emit_push_const(s, line);
                }
            }
            Word::ByteLiteral(bytes) => {
                // 字节字面量：常量池走 byte_consts 标记（PushConst 命中
                // 时以原始字节建 byte-array 值）。
                if bytes.is_empty() {
                    self.bytecode.emit(OpCode::PushEmpty, line);
                } else {
                    let s: String = bytes.iter().map(|&b| b as char).collect();
                    self.bytecode.emit_push_bytes_const(&s, line);
                }
            }
            Word::VarRef(name) => {
                self.emit_var_read(name, line);
            }
            Word::CommandSub(script) => {
                self.bytecode.emit_push_const(script, line);
                self.bytecode.emit(OpCode::EvalScript, line);
            }
            Word::Concat(parts) => {
                self.compile_concat_chunks(parts, line, |this, p| this.compile_word(p, line));
            }
            Word::Expand(inner) => {
                self.compile_word(inner, line);
                self.bytecode.emit(OpCode::ExpandList, line);
            }
        }
    }

    /// Compile a word whose source span is known (`cmd.words[word_idx]`,
    /// rebased by the current [`Compiler::span_base`]).  This is the entry
    /// point that inlines `[...]` command substitutions: the bracket's
    /// script compiles into the unit between `SubMark`/`SubEnd`, exactly
    /// what tclsh's compiler does (no nested eval per execution).  Only a
    /// whole-word bracket can inline — the span must locate the content,
    /// so brackets embedded in concatenations keep `EvalScript`.
    fn compile_word_spanned(&mut self, word: &Word, line: u32, cmd: &Command, word_idx: usize) {
        if let Word::CommandSub(script) = word {
            if self.try_compile_sub(script, cmd, word_idx) {
                return;
            }
        }
        self.compile_word_eval_lines(word, line, cmd, word_idx);
    }

    /// Compile a word with TIP #280 span/continuation awareness WITHOUT
    /// inlining whole-word `[...]` via `try_compile_sub` (safe for `return`
    /// where shadow-epoch invalidation must keep `EvalScript`).
    ///
    /// - `Word::Literal`: derives per-constant `cl_locs` when the word spans
    ///   collapsed `\<newline>`s or inherits outer `self.cl_locs`.
    /// - `Word::CommandSub`: tags `OpCode::EvalScript` with the bracket's
    ///   exact line (`sub_line`) and attaches sliced `sub_cl` to its script
    ///   constant.
    /// - `Word::Concat`: locates each embedded `[...]` inside the word's raw
    ///   source and emits each with its exact `sub_line` and `sub_cl`.
    fn compile_word_eval_lines(&mut self, word: &Word, line: u32, cmd: &Command, word_idx: usize) {
        let Some(ws) = cmd.word_srcs.get(word_idx) else {
            return self.compile_word(word, line);
        };
        let abs = self.abs_word_span(ws);
        if (abs.end as usize) > self.source.len() || abs.start > abs.end {
            return self.compile_word(word, line);
        }
        match word {
            Word::Literal(s) => {
                let src = abs.slice(&self.source);
                let braced = src.len() >= 2 && src.starts_with('{') && src.ends_with('}');
                let quoted = src.len() >= 2 && src.starts_with('"') && src.ends_with('"');
                if braced || quoted {
                    let (inner_start, inner_end) = (abs.start + 1, abs.end - 1);
                    let raw_inner = &self.source[inner_start as usize..inner_end as usize];
                    if raw_inner.contains('\\') || self.has_cl_in_range(inner_start, inner_end) {
                        let (matches, cl) = if braced {
                            let (cooked, cl) =
                                crate::rd::escape::process_braced_backslash_newline_with_cl(
                                    raw_inner,
                                    inner_start,
                                    self.cl_locs.as_deref(),
                                );
                            (cooked == *s, cl)
                        } else {
                            (
                                true,
                                crate::rd::escape::derive_quoted_literal_cl(
                                    raw_inner,
                                    inner_start,
                                    self.cl_locs.as_deref(),
                                ),
                            )
                        };
                        if matches && !cl.is_empty() {
                            self.bytecode.emit_push_const_with_cl(s, line, Rc::from(cl));
                            return;
                        }
                    }
                }
                self.compile_word(word, line);
            }
            Word::CommandSub(script) => {
                let src = abs.slice(&self.source);
                if src.len() >= 2
                    && src.starts_with('[')
                    && src.ends_with(']')
                    && &src[1..src.len() - 1] == script.as_str()
                {
                    let cs = abs.start + 1;
                    let ce = abs.end - 1;
                    self.emit_eval_script_at(script, cs, ce);
                    return;
                }
                self.compile_word(word, line);
            }
            Word::Concat(parts) => {
                if !parts.iter().any(|p| matches!(p, Word::CommandSub(_))) {
                    return self.compile_word(word, line);
                }
                let word_src = abs.slice(&self.source);
                let subs = crate::rd::scan::scan_concat_cmd_subs(word_src, abs.start);
                let mut sub_i = 0usize;
                let one = |this: &mut Self, p: &Word| {
                    if let Word::CommandSub(script) = p {
                        if let Some(&(cs, ce)) = subs.get(sub_i) {
                            sub_i += 1;
                            if (ce as usize) <= this.source.len()
                                && &this.source[cs as usize..ce as usize] == script.as_str()
                            {
                                this.emit_eval_script_at(script, cs, ce);
                                return;
                            }
                        }
                    }
                    this.compile_word(p, line);
                };
                self.compile_concat_chunks(parts, line, one);
            }
            _ => self.compile_word(word, line),
        }
    }

    /// Emit `PushConst` (carrying sliced `cl_locs` if any) + `EvalScript`
    /// tagged with the bracket content's exact 1-based line in `self.source`.
    fn emit_eval_script_at(&mut self, script: &str, cs: u32, ce: u32) {
        let sub_line = self.line_index.line_of(cs as usize) + 1;
        let sub_cl = rtcl_ir::bytecode::slice_cl(self.cl_locs.as_deref(), cs, ce);
        if sub_cl.is_empty() {
            self.bytecode.emit_push_const(script, sub_line);
        } else {
            self.bytecode
                .emit_push_const_with_cl(script, sub_line, Rc::from(sub_cl));
        }
        self.bytecode.emit(OpCode::EvalScript, sub_line);
    }

    #[inline]
    fn has_cl_in_range(&self, start: u32, end: u32) -> bool {
        let Some(locs) = self.cl_locs.as_deref() else {
            return false;
        };
        if locs.is_empty() || start >= end {
            return false;
        }
        let lo = locs.partition_point(|&c| c < start);
        lo < locs.len() && locs[lo] < end
    }

    /// Inline a `[script]` word.  Returns false (compiling nothing) when
    /// the word is not verbatim bracket source — then the caller falls
    /// back to `PushConst` + `EvalScript`, whose nested `Interp::eval`
    /// owns the exact semantics (parse errors with their own frames,
    /// transparent bodies, traces).
    fn try_compile_sub(&mut self, script: &str, cmd: &Command, word_idx: usize) -> bool {
        // Each inlined bracket nests this compiler's own recursion (and
        // re-parses the remaining text). Past the limit the word stays
        // `EvalScript`; the nested eval bounds it from there (the parser
        // has already capped what a script may contain).
        if self.sub_depth >= SUB_INLINE_NEST_LIMIT {
            return false;
        }
        let Some(ws) = cmd.word_srcs.get(word_idx) else {
            return false;
        };
        let abs = self.abs_word_span(ws);
        let src = self.word_src(ws);
        if !(src.len() >= 2
            && src.starts_with('[')
            && src.ends_with(']')
            && &src[1..src.len() - 1] == script)
        {
            return false;
        }
        let Ok(commands) = self.parse_text(script) else {
            return false;
        };
        let content_start = abs.start + 1;
        self.sub_depth += 1;
        let saved = self.save_ctx();
        self.span_base = content_start;
        // tclsh 行表：内联括号内容行 = **单元绝对行**（文件/proc 体皆然
        // ——oracle info frame -1 词行钉形 2026-12-07：probe4 line 5 /
        // Gm1 line 29 = 展开词所在文件行；proc 体 errorInfo
        // `(procedure "p" line N)` 体相对 = 体单元 line_base 已体相对，
        // 平移后仍体相对 ✓ 两语境同律）。旧面只平移 proc 体语境——文件
        // 语境括号行坍缩为括号相对 1（upvar-10.1 OBOE 根因）。line_ctx
        //（嵌套独立单元继承的行上下文）两语境都保持外层值。
        self.line_base = self.line_index.line_of(content_start as usize);
        self.bytecode.emit(OpCode::SubMark, self.abs_line(cmd));
        if commands.is_empty() {
            self.bytecode.emit(OpCode::PushEmpty, self.abs_line(cmd));
        } else {
            self.compile_commands(&commands);
        }
        self.bytecode.emit(OpCode::SubEnd, self.abs_line(cmd));
        self.restore_ctx(saved);
        self.sub_depth -= 1;
        true
    }

    // -----------------------------------------------------------------------
    // Tier 1 — control-flow commands (native opcodes, inline bodies)
    // -----------------------------------------------------------------------

    /// Is this a proc body (tclsh's `EnvIsProc`)?  The link commands'
    /// compile-time local registration only happens here — at the top
    /// level there is no frame to link into.
    fn in_proc_body(&self) -> bool {
        self.locals_mode && !self.toplevel_slots
    }

    /// `set varName value`
    fn compile_set(&mut self, cmd: &Command) {
        let line = self.abs_line(cmd);
        if let Word::Literal(name) = &cmd.words[1] {
            // The target's slot registers BEFORE the value words are
            // compiled (tclsh PushVarNameWord order — `set q $zzr` puts
            // q ahead of zzr in the compiled-locals table, the order
            // `info locals` lists them in).
            self.note_array_base(name);
            let slot = self.local_slot(name);
            self.compile_word_spanned(&cmd.words[2], line, cmd, 2);
            if let Some(slot) = slot {
                self.bytecode.emit(OpCode::StoreLocal(slot), line);
            } else {
                let idx = self.bytecode.add_const(name);
                self.bytecode.emit(OpCode::StoreVar(idx), line);
            }
        } else if !matches!(&cmd.words[1], Word::Expand(_)) {
            // 动态名组（t7 数组批，步 3b）：名词 + 值词 + StoreVarStk
            // ——双词写形态编译期定形（arity 已确证），运行期免
            // DynCall 分派（词物化 ×2 + 命令解析 + canonical 探测 +
            // scratch）。语义面 = set_var 全链（D-36 返回值、write
            // trace、isn't-array 错误、env 同步）；`set` 重定义失效与
            // 本文件字面折叠同伞（tier1 epoch——BeginCmd 站点兜底）。
            // `{*}` 展开词照旧 dyncall（invokeExpanded 面不折叠）。
            self.compile_word_spanned(&cmd.words[1], line, cmd, 1);
            self.compile_word_spanned(&cmd.words[2], line, cmd, 2);
            self.bytecode.emit(OpCode::StoreVarStk, line);
        } else {
            // Dynamic var name — dispatch the real `set`
            self.compile_dyncall(cmd);
        }
    }

    /// `set varName` (read-only form)
    fn compile_set_get(&mut self, cmd: &Command) {
        let line = self.abs_line(cmd);
        if let Word::Literal(name) = &cmd.words[1] {
            self.emit_var_read(name, line);
        } else {
            self.compile_dyncall(cmd);
        }
    }

    /// `if expr ?then? body ?elseif expr ?then? body ...? ?else? ?body?`
    ///
    /// Compiled inline only when the word sequence matches the Tcl grammar
    /// exactly; any other shape (dangling `elseif`/`else`, unknown or
    /// dynamic keyword, missing bodies, words after the else body) is
    /// dispatched as a DynCall of the real `if` — tclsh's behavior for
    /// malformed `if` is a command-level arity/syntax error, which only
    /// `cmd_if` reproduces.  (The tree-walk path's old "implicit else"
    /// reading of unknown keywords was a deliberate divergence from tcl.)
    fn compile_if(&mut self, cmd: &Command) {
        // Structural validation (all-words gate included): any deviation
        // from the Tcl grammar → DynCall of the real `if`, which owns the
        // exact arity/syntax error.
        let Some((arms, else_body)) = if_arms(cmd) else {
            return self.compile_dyncall(cmd);
        };
        // Every arm body must inline verbatim; otherwise the real `if`
        // evaluates them (transparent-body error framing and all).
        if arms.iter().any(|&(_, bi)| !self.body_inlinable(cmd, bi))
            || else_body.is_some_and(|bi| !self.body_inlinable(cmd, bi))
        {
            return self.compile_dyncall(cmd);
        }

        let line = self.abs_line(cmd);
        let mut end_jumps = Vec::new();
        for (expr_idx, body_idx) in &arms {
            self.compile_expr_word_cond(&cmd.words[*expr_idx], line, cmd, *expr_idx);
            let false_jump = self.bytecode.emit(OpCode::JumpFalse(0), line);
            self.compile_body_inline(&cmd.words[*body_idx], cmd, *body_idx);
            let end_jump = self.bytecode.emit(OpCode::Jump(0), line);
            end_jumps.push(end_jump);
            let here = self.bytecode.current_offset();
            self.bytecode.patch_jump(false_jump, here);
        }
        match else_body {
            Some(bi) => {
                // The else body is entered by a *taken* jump (the last
                // arm's JumpFalse lands here), so the executor can't use
                // its not-taken rule to open the body region — mark it.
                // The trailing Jump gives the region the uniform plain-Jump
                // terminator every other inline body has.
                self.bytecode.emit(OpCode::BodyMark, line);
                self.compile_body_inline(&cmd.words[bi], cmd, bi);
                let skip = self.bytecode.emit(OpCode::Jump(0), line);
                let end = self.bytecode.current_offset();
                self.bytecode.patch_jump(skip, end);
            }
            // No else: the false path must still leave a value on the stack
            None => {
                self.bytecode.emit(OpCode::PushEmpty, line);
            }
        }
        let end = self.bytecode.current_offset();
        for j in end_jumps {
            self.bytecode.patch_jump(j, end);
        }
    }

    /// `while test body`
    ///
    /// Compiled inline only when the body is a braced verbatim literal
    /// that parses (the hot case); any other shape dispatches the real
    /// `while`, whose per-iteration eval — including its line-offset
    /// rebasing and frameless body errors — is the exact tree-walk
    /// semantics the executor's ops cannot express for opaque bodies.
    fn compile_while(&mut self, cmd: &Command) {
        // The condition word must be a verbatim literal: tclsh substitutes
        // the argument ONCE at dispatch, then re-evaluates the *result*
        // every iteration (compile-7.1: `while [expr {$i < 3}] {...}` runs
        // on the substituted "1" forever).  An inline EvalScript of a
        // substitution word would re-substitute per iteration.
        if !self.body_inlinable(cmd, 2) || !matches!(cmd.words[1], Word::Literal(_)) {
            return self.compile_dyncall(cmd);
        }
        // A loop owns the breaks/continues of its own scripts: clear any
        // enclosing next-region context for the whole compilation.
        let saved_next = self.in_next;
        self.in_next = false;
        let line = self.abs_line(cmd);

        // Emit LoopEnter (targets patched later)
        let loop_enter = self
            .bytecode
            .emit(OpCode::LoopEnter { cont: 0, brk: 0 }, line);

        // Push a loop context for break/continue resolution
        self.loops.push(LoopCtx {
            enter_idx: loop_enter,
            continue_target: 0,
            break_patches: Vec::new(),
        });

        let condition_pc = self.bytecode.current_offset();

        // Set the continue target to the condition check
        if let Some(lctx) = self.loops.last_mut() {
            lctx.continue_target = condition_pc;
        }

        // Compile the test expression
        // X13/for-6.17：条件域 pc 范围声明（LoopCond——条件位
        // break/continue 外传，oracle catch=3/4；范围法不经区域栈，
        // 融合窗完好）。
        let loop_cond_idx = self
            .bytecode
            .emit(OpCode::LoopCond { start: 0, end: 0 }, line);
        self.compile_expr_word_cond(&cmd.words[1], line, cmd, 1);
        let exit_jump = self.bytecode.emit(OpCode::JumpFalse(0), line);
        let cond_end = self.bytecode.current_offset();
        self.bytecode
            .patch_loop_cond(loop_cond_idx, condition_pc as u32, cond_end as u32);

        // Compile the body inline (pre-checked above)
        self.compile_body_inline(&cmd.words[2], cmd, 2);
        self.bytecode.emit(OpCode::Pop, line); // discard body result

        // Jump back to loop start
        self.bytecode.emit(OpCode::Jump(condition_pc), line);

        // Break target = here
        let after_loop = self.bytecode.current_offset();
        self.bytecode.patch_jump(exit_jump, after_loop);

        // Emit LoopExit
        self.bytecode.emit(OpCode::LoopExit, line);

        // Patch LoopEnter
        self.bytecode
            .patch_loop(loop_enter, condition_pc, after_loop);

        // Patch any break jumps from the body
        let lctx = self.loops.pop().unwrap();
        for patch_idx in lctx.break_patches {
            self.bytecode.patch_jump(patch_idx, after_loop);
        }

        self.in_next = saved_next;

        // While returns empty on normal exit
        self.bytecode.emit(OpCode::PushEmpty, line);
    }

    /// `for start test next body`
    ///
    /// Compiled inline like `while` when start/next/body are inlinable
    /// braced scripts and the test is a literal (same verbatim/parse
    /// gates) — tclsh compiles `for` inline the same way, and the
    /// dispatched `cmd_for` re-parses the test through the expression
    /// parser on *every* iteration, which is exactly the gap this closes.
    ///
    /// Layout:
    ///
    /// ```text
    ///   ExprMark                       ; opens the START harness region
    ///   <start>                        ; errors append the for's frame
    ///   SubEnd                         ; …and restore the for as current
    ///   LoopEnter { cont: NEXT, brk: END }
    /// COND:  <test> ; JumpFalse END        ; not-taken opens the body region
    ///   <body> ; Pop ; Jump NEXT
    /// NEXT:  NextMark                        ; opens the NEXT region
    ///   <next> ; Pop ; Jump COND
    /// END:   LoopExit ; PushEmpty
    /// ```
    ///
    /// The start script sits in a harness region (ExprMark) because
    /// cmd_for evaluates it with a plain eval whose errors cross the
    /// command's boundary as an APPENDED frame (`for {nosuch} {1} {} {}`
    /// logs the `for …` frame after `nosuch`'s), and the condition ops
    /// after it must attribute to the `for` itself, not to the start's
    /// last command.
    ///
    /// `continue` from the body jumps to NEXT (cont); from the next script
    /// it escapes (compiled `LoopExit`+`Continue` there, and the executor's
    /// loop-signal routing reads the NextMark region for signal-form
    /// continues, e.g. `eval continue`); `break` from either ends the loop.
    fn compile_for(&mut self, cmd: &Command) {
        if !matches!(cmd.words[2], Word::Literal(_))
            || !self.body_inlinable(cmd, 1)
            || !self.body_inlinable(cmd, 3)
            || !self.body_inlinable(cmd, 4)
        {
            return self.compile_dyncall(cmd);
        }
        // A loop owns the breaks/continues of its own scripts: clear any
        // enclosing next-region context for the whole compilation.
        let saved_next = self.in_next;
        self.in_next = false;
        let line = self.abs_line(cmd);
        // oracle：内联 for 命令本身与其起始脚本不计 info cmdcount
        //（tclsh INST_START_CMD 不计成功内联编译的 for 头——interp-34.4/34.7）。
        if let Some(site) = self.bytecode.sites.last_mut() {
            site.count_cmd = false;
        }

        // The start script runs before the loop context exists — its own
        // break/continue belong to the *enclosing* loop — inside a harness
        // region: its errors append the `for`'s frame on the way out
        // (cmd_for's plain start-eval boundary) and its close restores the
        // `for` as the current command for the condition that follows.
        self.bytecode.emit(OpCode::ExprMark, line);
        let saved_suppress = self.suppress_cmd_count;
        self.suppress_cmd_count = true;
        self.compile_body_inline(&cmd.words[1], cmd, 1);
        self.suppress_cmd_count = saved_suppress;
        self.bytecode.emit(OpCode::SubEnd, line);
        self.bytecode.emit(OpCode::Pop, line);

        let loop_enter = self
            .bytecode
            .emit(OpCode::LoopEnter { cont: 0, brk: 0 }, line);
        self.loops.push(LoopCtx {
            enter_idx: loop_enter,
            continue_target: 0,
            break_patches: Vec::new(),
        });

        let condition_pc = self.bytecode.current_offset();

        // X13/for-6.17：条件域 pc 范围声明（同 while——外传律，融合窗
        // 完好）。start 的 patch 在 JumpFalse 落位后补。
        let loop_cond_idx = self
            .bytecode
            .emit(OpCode::LoopCond { start: 0, end: 0 }, line);
        self.compile_expr_word_cond(&cmd.words[2], line, cmd, 2);
        let exit_jump = self.bytecode.emit(OpCode::JumpFalse(0), line);
        let cond_end = self.bytecode.current_offset();
        self.bytecode
            .patch_loop_cond(loop_cond_idx, condition_pc as u32, cond_end as u32);

        self.compile_body_inline(&cmd.words[4], cmd, 4);
        self.bytecode.emit(OpCode::Pop, line);
        let body_end_jump = self.bytecode.emit(OpCode::Jump(0), line);

        let next_pc = self.bytecode.current_offset();
        if let Some(lctx) = self.loops.last_mut() {
            lctx.continue_target = next_pc;
        }
        self.bytecode.emit(OpCode::NextMark, line);
        self.in_next = true;
        self.compile_body_inline(&cmd.words[3], cmd, 3);
        self.in_next = false;
        self.bytecode.emit(OpCode::Pop, line);
        self.bytecode.emit(OpCode::Jump(condition_pc), line);

        let end_pc = self.bytecode.current_offset();
        self.bytecode.patch_jump(exit_jump, end_pc);
        self.bytecode.patch_jump(body_end_jump, next_pc);
        self.bytecode.patch_loop(loop_enter, next_pc, end_pc);
        self.bytecode.emit(OpCode::LoopExit, line);

        let lctx = self.loops.pop().unwrap();
        for patch_idx in lctx.break_patches {
            self.bytecode.patch_jump(patch_idx, end_pc);
        }

        self.in_next = saved_next;

        // Tcl: loop commands always return the empty string
        self.bytecode.emit(OpCode::PushEmpty, line);
    }

    /// `foreach varList list ?varList list ...? body` / `lmap …`
    ///
    /// Compiled inline (proc bodies only — `locals_mode`, tclsh's
    /// compiledLocals requirement; top-level / eval'd / uplevel'd
    /// occurrences dispatch the real command, whose per-iteration
    /// binding walk is the exact tree-walk semantics) when every
    /// var-list word is a literal of simple whitespace-separated names
    /// and the body is a braced verbatim script that parses.  Plain-name
    /// loop variables gain locals-table slots BEFORE the body compiles,
    /// so `$x` reads inside the body are `LoadLocal` and the per-
    /// iteration bind writes the slot directly.
    ///
    /// Layout (targets patched after emission):
    /// ```text
    ///   <data words>                      ; one runtime value per group
    ///   ForeachStart { info, next, end }  ; strict-parse, bind(0) | jump end
    /// BODY:  BodyMark                     ; opens the frameless body region
    ///   <body inline>
    ///   ForeachCollect (lmap) | Pop       ; keep / discard the body result
    ///   Jump next                         ; closes the body region
    /// NEXT:  ForeachNext { info, body }   ; bind(++idx) + jump body | fall
    /// END:   ForeachEnd                   ; pop frames, push "" / collected
    /// ```
    ///
    /// `ForeachStart` pushes the loop frame itself (cont = NEXT,
    /// brk = END), so the body's compiled `Break`/`Continue` and
    /// error-form signals route through the ordinary loop machinery; a
    /// `break` lands on END, which still materialises the lmap results
    /// collected so far (tclsh: `{10 30}` for break/continue skips).
    fn compile_foreach(&mut self, cmd: &Command, lmap: bool) {
        // Arity/expansion/literal-varList gates (wrong-#-args and the tclsh
        // empty-varlist NEEDVARS error stay on runtime dispatch).
        let Some(raw_groups) = foreach_var_groups(cmd) else {
            return self.compile_dyncall(cmd);
        };
        let ngroups = raw_groups.len();
        let mut groups: Vec<Vec<VarTarget>> = Vec::with_capacity(ngroups);
        for names in raw_groups {
            let mut targets = Vec::with_capacity(names.len());
            for name in names {
                let slot = self.local_slot(name);
                let name_idx = self.bytecode.add_const(name);
                targets.push(VarTarget { slot, name_idx });
            }
            groups.push(targets);
        }
        let body_idx = cmd.words.len() - 1;
        if !self.body_inlinable(cmd, body_idx) {
            return self.compile_dyncall(cmd);
        }
        let line = self.abs_line(cmd);
        // framed 语义 = 错误帧保留（顶层 slot 单元也要帧——tclsh 顶层
        // 构造错误带帧）；与 locals_mode（槽位资格）解耦。
        let framed = !self.locals_mode || self.toplevel_slots;
        let info_idx = self.bytecode.add_foreach_info(ForeachInfo {
            groups,
            lmap,
            framed,
        });

        for g in 0..ngroups {
            let wi = 2 + 2 * g;
            let w = cmd.words[wi].clone();
            self.compile_word_spanned(&w, line, cmd, wi);
        }
        let start_idx = self.bytecode.emit(
            OpCode::ForeachStart {
                info: info_idx,
                next: 0,
                end: 0,
            },
            line,
        );

        let body_pc = self.bytecode.current_offset();
        if framed {
            self.bytecode.emit(OpCode::BodyMarkFramed, line);
        } else {
            self.bytecode.emit(OpCode::BodyMark, line);
        }
        let body_word = cmd.words[body_idx].clone();
        self.compile_body_inline(&body_word, cmd, body_idx);
        if lmap {
            self.bytecode.emit(OpCode::ForeachCollect, line);
        } else {
            self.bytecode.emit(OpCode::Pop, line);
        }
        let jump_idx = self.bytecode.emit(OpCode::Jump(0), line);

        let next_pc = self.bytecode.current_offset();
        self.bytecode.emit(
            OpCode::ForeachNext {
                info: info_idx,
                body: body_pc,
            },
            line,
        );

        let end_pc = self.bytecode.current_offset();
        self.bytecode.emit(OpCode::ForeachEnd, line);

        self.bytecode.patch_jump(jump_idx, next_pc);
        self.bytecode
            .patch_foreach_start(start_idx, next_pc, end_pc);
    }

    /// `expr ...`
    ///
    /// Only the single-argument form is folded (`expr $e`); multi-argument
    /// `expr a + b` joins its words with a space separator (cmd_expr), which
    /// `Concat` does not reproduce — dispatch the real `expr` instead.
    fn compile_expr(&mut self, cmd: &Command) {
        if cmd.words.len() == 2 {
            let line = self.abs_line(cmd);
            self.compile_expr_word(&cmd.words[1], line, cmd, 1);
        } else {
            self.compile_dyncall(cmd);
        }
    }

    /// Compiled associative mathop fold: push the arguments in source
    /// order (evaluation order preserved), reverse the block, then apply
    /// the binary op `n-1` times — the exact tclsh compiled shape.
    fn compile_assoc_mathop(&mut self, cmd: &Command, op: OpCode) {
        let line = self.abs_line(cmd);
        let nargs = cmd.words.len() - 1;
        for wi in 1..cmd.words.len() {
            self.compile_word_spanned(&cmd.words[wi], line, cmd, wi);
        }
        self.bytecode.emit(OpCode::Reverse(nargs as u16), line);
        for _ in 1..nargs {
            self.bytecode.emit(op.clone(), line);
        }
    }

    /// `incr varName ?increment?`
    /// `lappend varName value` — folded like `incr`: a literal var name
    /// (no `{*}`) gains a slot/name op; every other shape dispatches.
    fn compile_lappend(&mut self, cmd: &Command) {
        let line = self.abs_line(cmd);
        if cmd.words.iter().any(|w| matches!(w, Word::Expand(_))) {
            return self.compile_dyncall(cmd);
        }
        if let Word::Literal(var_name) = &cmd.words[1] {
            self.note_array_base(var_name);
            let slot = self.local_slot(var_name);
            let name_idx = slot.is_none().then(|| self.bytecode.add_const(var_name));
            self.compile_word_spanned(&cmd.words[2], line, cmd, 2);
            if let Some(slot) = slot {
                self.bytecode.emit(OpCode::LappendLocal(slot), line);
            } else {
                self.bytecode
                    .emit(OpCode::LappendVar(name_idx.unwrap()), line);
            }
        } else {
            self.compile_dyncall(cmd);
        }
    }

    fn compile_incr(&mut self, cmd: &Command) {
        let line = self.abs_line(cmd);
        if cmd.words.len() > 3 {
            return self.compile_dyncall(cmd); // too many args — cmd_incr errors
        }
        if let Word::Literal(var_name) = &cmd.words[1] {
            // Statement window: `incr var [script]` — a whole-word bracket
            // compiles inline (SubMark..SubEnd) and the increment runs off
            // the bracket result on the stack (`Incr*Stack`); the DynCall
            // of the real `incr` disappears.  `try_compile_sub` returns
            // false for non-verbatim bracket source → DynCall, which owns
            // the exact EvalScript semantics.  `fuse_pairs` then merges
            // [SubEnd, Incr*Stack] into the statement tail.
            if cmd.words.len() == 3 {
                if let Word::CommandSub(script) = &cmd.words[2] {
                    // The target's slot registers BEFORE the bracket's
                    // locals compile (tclsh PushVarNameWord order —
                    // `incr zzi [set zzj 5]` lists zzi ahead of zzj in
                    // the compiled-locals table).  try_compile_sub
                    // validates before emitting, so a false return
                    // leaves only the registration: the DynCall
                    // fallback's name-path ops consult the same slot.
                    self.note_array_base(var_name);
                    let slot = self.local_slot(var_name);
                    if self.try_compile_sub(script, cmd, 2) {
                        if let Some(slot) = slot {
                            self.bytecode.emit(OpCode::IncrLocalStack(slot), line);
                        } else {
                            let name_idx = self.bytecode.add_const(var_name);
                            self.bytecode.emit(OpCode::IncrVarStack(name_idx), line);
                        }
                        return;
                    }
                }
            }
            let amount = if cmd.words.len() == 3 {
                if let Word::Literal(s) = &cmd.words[2] {
                    // Round-trip gate: `incr x 007` must add 7 (octal),
                    // `incr x +1` renders "+1" — fold only canonical ints.
                    match s.parse::<i64>() {
                        Ok(n) if n.to_string() == *s => n,
                        _ => return self.compile_dyncall(cmd),
                    }
                } else if self.locals_mode
                    && slot_candidate(var_name)
                    && matches!(&cmd.words[2], Word::VarRef(vn) if slot_candidate(vn))
                {
                    // 动态增量取自局部槽：IncrLocalLocal 融合——数量
                    // 运行期读槽（LoadLocal 同读面），i64 快径槽内加，
                    // 其余 cmd_incr 兜底持有全部错误语义。自增量天然
                    // 正确（先读后加）。非 Var 形/非局部槽照旧 dyncall。
                    let Word::VarRef(vn) = &cmd.words[2] else {
                        unreachable!("matches! 已保证 Var 形")
                    };
                    self.note_array_base(var_name);
                    let slot = self.bytecode.add_local(var_name);
                    let amount_slot = self.bytecode.add_local(vn);
                    self.bytecode
                        .emit(OpCode::IncrLocalLocal(slot, amount_slot), line);
                    return;
                } else {
                    // Dynamic increment amount — dispatch the real `incr`
                    return self.compile_dyncall(cmd);
                }
            } else {
                1
            };
            // A plain-name `incr` target in a proc body takes a slot too
            // (writes discover, like `set`): the hot loop counter then
            // mutates the slot's int rep in place, no name probe at all.
            self.note_array_base(var_name);
            if let Some(slot) = self.local_slot(var_name) {
                self.bytecode.emit(OpCode::IncrLocal(slot, amount), line);
            } else {
                let name_idx = self.bytecode.add_const(var_name);
                self.bytecode.emit(OpCode::IncrVar(name_idx, amount), line);
            }
        } else {
            self.compile_dyncall(cmd);
        }
    }

    /// `return ?-code code? ?-level level? ?value?`
    ///
    /// Only plain `return` / `return value` become the `Return` op; every
    /// option-bearing shape dispatches the real `return` — cmd_return's
    /// `-code`/`-level` semantics (level stripping, catch interaction) are
    /// far subtler than a `ReturnCode` opcode can express.
    fn compile_return(&mut self, cmd: &Command) {
        let line = self.abs_line(cmd);
        if cmd.words.len() == 1 {
            // Plain `return`
            self.bytecode.emit(OpCode::PushEmpty, line);
            self.bytecode.emit(OpCode::Return, line);
        } else if cmd.words.len() == 2 {
            // `return value` — unless the value is an option word
            // (`return -code` with a missing value must reach cmd_return
            // to produce its exact error).
            if let Word::Literal(s) = &cmd.words[1] {
                if s.starts_with('-') {
                    return self.compile_dyncall(cmd);
                }
            }
            // X15/info-30（TIP #280）：保留 EvalScript（规避 return 括号
            // inline 与 `proc set` 运行时遮蔽的 41.2 失效链交互），同时
            // 传递精准 `sub_line` 与派生的 `const_cls`。
            self.compile_word_eval_lines(&cmd.words[1], line, cmd, 1);
            self.bytecode.emit(OpCode::Return, line);
        } else {
            self.compile_dyncall(cmd);
        }
    }

    /// `exit ?code?`
    fn compile_exit(&mut self, cmd: &Command) {
        let line = self.abs_line(cmd);
        if cmd.words.len() <= 2 {
            // Round-trip gate: tcl_get_int accepts `exit 0x2` (2) and
            // `exit 010` (8); Exit(b) is the raw process code.  Fold only
            // canonical decimal literals.
            let code = if cmd.words.len() == 2 {
                match &cmd.words[1] {
                    Word::Literal(s) => match s.parse::<i32>() {
                        Ok(n) if n.to_string() == *s => n,
                        _ => return self.compile_dyncall(cmd),
                    },
                    _ => return self.compile_dyncall(cmd),
                }
            } else {
                0
            };
            self.bytecode.emit(OpCode::Exit(code), line);
        } else {
            self.compile_dyncall(cmd);
        }
    }

    // -----------------------------------------------------------------------
    // Tier 2 — Call (known built-in command, unified dispatch)
    // -----------------------------------------------------------------------

    /// Compile as a Call (known built-in command by [`CmdId`]).
    fn compile_call(&mut self, cmd: &Command, name: &str) {
        let line = self.abs_line(cmd);
        let cmd_id = CmdId::from_name(name).unwrap() as u16;
        self.compile_call_by_id(cmd, cmd_id, line);
    }

    fn compile_call_by_id(&mut self, cmd: &Command, cmd_id: u16, line: u32) {
        // D2 第二步：argc 宽形（u32）——65535+ 词的命令照常编译，F1 的
        // argc 截断旗标退役。
        let argc = cmd.words.len() as u32;
        if self.compile_arg_words(cmd, line) {
            self.bytecode
                .emit(OpCode::CallExpand { cmd_id, argc }, line);
        } else {
            self.bytecode.emit(OpCode::Call { cmd_id, argc }, line);
        }
    }

    /// Compile every argument word (whole-word `[...]` spans inline, `{*}`
    /// expands bracketed by ExpandMark/ExpandList).  Returns whether any
    /// expand word was emitted.
    fn compile_arg_words(&mut self, cmd: &Command, line: u32) -> bool {
        let has_expand = cmd.words.iter().any(|w| matches!(w, Word::Expand(_)));
        if has_expand {
            self.bytecode.emit(OpCode::ExpandMark, line);
        }
        for (word_idx, word) in cmd.words.iter().enumerate() {
            match word {
                Word::Expand(inner) => {
                    self.compile_word(inner, line);
                    self.bytecode.emit(OpCode::ExpandList, line);
                }
                _ => self.compile_word_spanned(word, line, cmd, word_idx),
            }
        }
        has_expand
    }

    // -----------------------------------------------------------------------
    // Tier 3 — DynCall (fully dynamic)
    // -----------------------------------------------------------------------

    fn compile_dyncall(&mut self, cmd: &Command) {
        let line = self.abs_line(cmd);
        let argc = cmd.words.len() as u32;
        if self.compile_arg_words(cmd, line) {
            self.bytecode.emit(OpCode::DynCallExpand { argc }, line);
        } else {
            self.bytecode.emit(OpCode::DynCall { argc }, line);
        }
    }

    // -----------------------------------------------------------------------
    // Body / expression compilation helpers
    // -----------------------------------------------------------------------

    /// Can this body word be compiled inline?  True for empty literals and
    /// for braced verbatim literals whose text parses — the shapes the
    /// executor reproduces exactly.  Everything else keeps the construct on
    /// the DynCall path (`cmd_while`/`cmd_if` evaluate the value with the
    /// full tree-walk semantics, including transparent-body error framing).
    fn body_inlinable(&self, cmd: &Command, idx: usize) -> bool {
        match &cmd.words[idx] {
            Word::Literal(s) => {
                s.is_empty() || (self.is_verbatim_braced(cmd, idx, s) && self.parse_text(s).is_ok())
            }
            _ => false,
        }
    }

    /// Compile a word that represents a script body **inline**.
    ///
    /// For braced `Word::Literal` bodies (the common case) the body value is
    /// verbatim — identical to its source text between the braces — so it is
    /// parsed and compiled recursively with spans/lines rebased into the
    /// enclosing unit ([`Compiler::span_base`]/[`Compiler::line_base`]),
    /// keeping every emitted site pointing into the one shared source.
    ///
    /// Callers gate with [`Compiler::body_inlinable`]; non-verbatim bodies
    /// fall back to `EvalScript` here only defensively.
    fn compile_body_inline(&mut self, word: &Word, cmd: &Command, word_idx: usize) {
        if let Word::Literal(s) = word {
            if s.is_empty() {
                self.bytecode.emit(OpCode::PushEmpty, self.abs_line(cmd));
                return;
            }
            if self.is_verbatim_braced(cmd, word_idx, s) {
                // X15/info-30（bs-nl 二环 2026-12-08）：inline 编译源 =
                // **RAW 词内容**（bs-nl 完整保留——行表物理，oracle 钉
                // 形 = 命令自身物理行）；raw 与 cooked 解析同 Word 树
                //（bs-nl = 两 Parse 皆做的词内替换）。
                let raw_content = {
                    let src = self.word_src(&cmd.word_srcs[word_idx]);
                    src[1..src.len() - 1].to_string()
                };
                if let Ok(commands) = self.parse_text(&raw_content) {
                    if commands.is_empty() {
                        self.bytecode.emit(OpCode::PushEmpty, self.abs_line(cmd));
                    } else {
                        // Rebase into the unit: the body value starts just
                        // after the opening brace; its first line is the
                        // source line holding that byte.
                        let body_start = self.span_base + cmd.word_srcs[word_idx].start + 1;
                        let saved = self.save_ctx();
                        self.span_base = body_start;
                        self.line_base = self.line_index.line_of(body_start as usize);
                        self.line_ctx = self.line_base;
                        self.compile_commands(&commands);
                        self.restore_ctx(saved);
                    }
                    return;
                }
                // Parse failed — runtime eval reproduces the exact parse
                // error and its errorInfo frames.
            }
        }
        // Dynamic / non-verbatim / unparseable body — eval at runtime.
        let line = self.abs_line(cmd);
        self.compile_word(word, line);
        self.bytecode.emit(OpCode::EvalScript, line);
    }

    /// True when `cmd.words[word_idx]` was written as a braced literal whose
    /// value equals its source text minus the braces — the condition under
    /// which body spans can be rebased into the enclosing unit.
    fn is_verbatim_braced(&self, cmd: &Command, word_idx: usize, value: &str) -> bool {
        let Some(ws) = cmd.word_srcs.get(word_idx) else {
            return false;
        };
        let src = self.word_src(ws);
        src.len() >= 2
            && src.starts_with('{')
            && src.ends_with('}')
            && cook_equiv(&src[1..src.len() - 1], value)
    }

    /// True when `cmd.words[word_idx]` is a braced literal whose inner text is
    /// byte-for-byte identical to `value` (no `\<newline>` folding) — required
    /// when a sub-compiler rebases offsets of `value` directly into `source`.
    fn is_strict_verbatim_braced(&self, cmd: &Command, word_idx: usize, value: &str) -> bool {
        let Some(ws) = cmd.word_srcs.get(word_idx) else {
            return false;
        };
        let src = self.word_src(ws);
        src.len() >= 2
            && src.starts_with('{')
            && src.ends_with('}')
            && &src[1..src.len() - 1] == value
    }

    /// Compile a word that is an expression — evaluates via `eval_expr`.
    ///
    /// For `Word::Literal` expressions that contain only variables, integers,
    /// and basic operators, compiles to native comparison/arithmetic opcodes.
    /// Falls back to `PushConst + EvalExpr` for complex expressions.
    fn compile_expr_word(&mut self, word: &Word, line: u32, cmd: &Command, word_idx: usize) {
        self.compile_expr_word_gen(word, line, cmd, word_idx, false)
    }

    /// Condition-context twin (C16 9.1 钉形): the runtime fallback
    /// evaluates through `EvalExprCond`（无结果规范化——tclsh 的转换
    /// 先行）。
    fn compile_expr_word_cond(&mut self, word: &Word, line: u32, cmd: &Command, word_idx: usize) {
        self.compile_expr_word_gen(word, line, cmd, word_idx, true)
    }

    fn compile_expr_word_gen(
        &mut self,
        word: &Word,
        line: u32,
        cmd: &Command,
        word_idx: usize,
        cond: bool,
    ) {
        match word {
            Word::Literal(s) => {
                // Try inline compilation first.  The expression compiler
                // emits speculatively and can fail mid-expression (`1 && 0`:
                // PushInt lands, then `&&` is rejected) — roll the unit back
                // before the fallback, or the orphan value misaligns the
                // stack (harmless when the expression is a whole unit;
                // fatal when it compiles inline inside a word).  Inlining a
                // `[...]` operand also pushes sites for its inner commands,
                // so the rollback covers both ops and sites.
                let ops_mark = self.bytecode.ops().len();
                let sites_mark = self.bytecode.sites.len();
                // expr_base: the expression text's byte offset within the
                // unit — `Some(_)` only for a verbatim-braced word, the
                // condition under which a bracket operand's content span
                // can rebase into the unit.
                let expr_base = self
                    .is_strict_verbatim_braced(cmd, word_idx, s)
                    .then(|| self.span_base + cmd.word_srcs[word_idx].start + 1);
                let raw_strings = self.raw_strings;
                if crate::expr_compile::try_compile_expr_with_options(
                    self,
                    s,
                    line,
                    expr_base,
                    raw_strings,
                ) {
                    return;
                }
                self.bytecode.truncate_ops(ops_mark);
                self.bytecode.sites.truncate(sites_mark);
                // Fallback: runtime eval
                self.bytecode.emit_push_const(s, line);
                self.bytecode.emit(
                    if cond {
                        OpCode::EvalExprCond
                    } else {
                        OpCode::EvalExpr
                    },
                    line,
                );
            }
            _ => {
                self.compile_word_spanned(word, line, cmd, word_idx);
                self.bytecode.emit(OpCode::EvalExpr, line);
            }
        }
    }
}

impl crate::expr_compile::ExprSink for Compiler {
    fn emit(&mut self, op: OpCode, line: u32) {
        self.bytecode.emit(op, line);
    }

    fn add_const(&mut self, name: &str) -> u32 {
        self.bytecode.add_const(name)
    }

    /// A `$var` operand of a compiled expression reads through the slot
    /// when the locals table holds it — the loop-condition counter case.
    fn var_read(&mut self, name: &str, line: u32) {
        self.emit_var_read(name, line)
    }

    /// Inline a `[...]` operand of the expression being compiled:
    /// `abs_start` is the bracket content's absolute start in the unit
    /// source.  Returns false (compiling nothing) when the script does not
    /// parse — the caller abandons the whole expression to the runtime
    /// evaluator, whose nested eval owns the parse-error framing.
    fn emit_sub(&mut self, script: &str, abs_start: u32, line: u32) -> bool {
        let Ok(commands) = self.parse_text(script) else {
            return false;
        };
        let saved = self.save_ctx();
        self.span_base = abs_start;
        if self.locals_mode && !self.toplevel_slots {
            self.line_base = self.line_index.line_of(abs_start as usize);
        }
        self.bytecode.emit(OpCode::ExprMark, line);
        if commands.is_empty() {
            self.bytecode.emit(OpCode::PushEmpty, line);
        } else {
            self.compile_commands(&commands);
        }
        self.bytecode.emit(OpCode::SubEnd, line);
        self.restore_ctx(saved);
        true
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::opcode::OpCode;

    macro_rules! assert_has {
        ($code:expr => $($pat:tt)+) => {{
            assert!($code.ops().iter().any(|o| matches!(o, $($pat)+)));
        }};
    }
    macro_rules! assert_no {
        ($code:expr => $($pat:tt)+) => {{
            assert!(!$code.ops().iter().any(|o| matches!(o, $($pat)+)));
        }};
    }

    fn bc(src: &str) -> ByteCode {
        Compiler::compile_script(src).unwrap()
    }

    fn any(src: &str, f: impl Fn(&OpCode) -> bool) -> bool {
        bc(src).ops().iter().any(f)
    }

    fn has(code: &ByteCode, f: impl Fn(&OpCode) -> bool) -> bool {
        code.ops().iter().any(f)
    }

    fn call(o: &OpCode) -> bool {
        matches!(o, OpCode::Call { .. })
    }
    fn dyn_call(o: &OpCode) -> bool {
        matches!(o, OpCode::DynCall { .. })
    }
    fn jump_false(o: &OpCode) -> bool {
        matches!(o, OpCode::JumpFalse(_))
    }
    fn eval_expr(o: &OpCode) -> bool {
        matches!(o, OpCode::EvalExpr)
    }
    fn eval_script(o: &OpCode) -> bool {
        matches!(o, OpCode::EvalScript)
    }
    fn push_int(o: &OpCode) -> bool {
        matches!(o, OpCode::PushInt(_))
    }
    fn ret(o: &OpCode) -> bool {
        matches!(o, OpCode::Return)
    }
    fn incr1(o: &OpCode) -> bool {
        matches!(
            o,
            OpCode::IncrVarPop(_, 1)
                | OpCode::BeginCmdIncrVarPop(_, _, 1)
                | OpCode::ForNextIncrVar(_, _, 1, _)
                | OpCode::ForNextIncrLocal(_, _, 1, _)
        )
    }

    #[test]
    fn basic_compilation() {
        let code = bc("set x 10");
        assert!(!has(&code, push_int) && code.constants().iter().any(|c| c == "10"));
        assert_has!(code => OpCode::StoreVar(_));
        assert!(any("puts hello", call));
        let code = bc("while {$x < 10} { incr x }");
        assert_has!(code => OpCode::LoopEnter { .. });
        assert_has!(code => OpCode::LoopExit);
        assert!(code.ops().iter().any(incr1));
        assert_has!(code => OpCode::CmpVarImmJumpFalse(..));
        assert!(!has(&code, eval_expr));
        assert!(any("string length hello", call));
        assert!(any("$cmd arg1 arg2", dyn_call));
        assert!(any("incr x", |o| matches!(o, OpCode::IncrVar(_, 1))));
        let display = format!("{}", bc("set x 10\nputs $x"));
        assert!(
            display.contains("Instructions:")
                && display.contains("10")
                && !display.contains("PUSH_INT")
        );
        assert!(any("break", |o| matches!(o, OpCode::Break)));
        assert!(any("continue", |o| matches!(o, OpCode::Continue)));
        let code = bc("return 42");
        assert!(
            code.constants().iter().any(|c| c == "42") && !has(&code, push_int) && has(&code, ret)
        );
        assert_eq!(
            bc("puts hello\nputs hello")
                .constants()
                .iter()
                .filter(|c| *c == "hello")
                .count(),
            1
        );
        let mut c = crate::ByteCode::new();
        c.emit_push_const("hello", 1);
        assert!(matches!(c.ops()[0], OpCode::PushConst(0)) && c.get_const(0) == Some("hello"));
        let mut c2 = crate::ByteCode::new();
        assert_eq!(
            (c2.add_const_wide("test"), c2.get_const_wide(0)),
            (0, Some("test"))
        );
    }

    #[test]
    fn for_and_if_inline() {
        let code = bc("for {set i 0} {$i < 10} {incr i} { set x $i }");
        assert_has!(code => OpCode::LoopEnter { .. });
        assert_has!(code => OpCode::LoopExit);
        assert_has!(code => OpCode::NextMark
                | OpCode::SwapToNextMark
                | OpCode::NextMarkBeginCmd(_)
                | OpCode::ForNextIncrLocal(..)
                | OpCode::ForNextIncrVar(..)
        );
        assert!(code.ops().iter().any(incr1));
        assert_no!(code => OpCode::EvalExpr | OpCode::DynCall { .. });
        assert!(any("for {set i 0} {$i < 10} $next { set x $i }", dyn_call));
        let code = bc("for {set i 0} {$i < 10} {continue} { set x $i }");
        let ops = code.ops();
        let cont = ops
            .iter()
            .position(|o| matches!(o, OpCode::Continue))
            .unwrap();
        assert!(ops[..cont].iter().any(|o| matches!(o, OpCode::LoopExit)));
        let code = bc("if {1} { puts yes } else { puts no }");
        assert!(has(&code, jump_false));
        assert_eq!(
            code.ops()
                .iter()
                .filter(|o| matches!(o, OpCode::Call { .. }))
                .count(),
            2
        );
        let code = bc("if 0 { set y 1 }");
        let ops = code.ops();
        let jump = ops
            .iter()
            .position(|o| matches!(o, OpCode::Jump(_)))
            .unwrap();
        assert!(has(&code, jump_false));
        assert!(ops[jump + 1..]
            .iter()
            .any(|o| matches!(o, OpCode::PushEmpty)));
        assert!(!any("if 1 { puts a } { puts b }", jump_false));
        for src in [
            "if 1 { puts a } { puts b }",
            "if 1 { puts a } else",
            "if 1 { puts a } else { puts b } { puts c }",
            "if 0 { puts a } elseif",
            "if 0 { puts a } $kw { puts b }",
        ] {
            assert!(any(src, dyn_call), "{src}");
        }
        let code = bc("if 1 then { puts a } else { puts b }");
        assert!(has(&code, jump_false) && !has(&code, dyn_call));
    }

    #[test]
    fn literal_and_fallback_gates() {
        for src in [
            "return -code error foo",
            "return -code",
            "return -level 2 x",
        ] {
            let code = bc(src);
            assert!(has(&code, dyn_call) && !has(&code, ret), "{src}");
        }
        assert!(any("exit 2", |o| matches!(o, OpCode::Exit(2))));
        for src in ["exit 0x2", "exit 010", "exit +2"] {
            assert!(!any(src, |o| matches!(o, OpCode::Exit(_))), "{src}");
        }
        assert!(any("incr x 2", |o| matches!(o, OpCode::IncrVar(_, 2))));
        assert!(!any("incr x 007", |o| matches!(o, OpCode::IncrVar(_, _))));
        for src in ["set x 007", "set x +5", "set x 10"] {
            assert!(!any(src, push_int), "{src}");
        }
        assert!(bc("set x 10").constants().iter().any(|c| c == "10"));
        assert!(any("expr 1 + 2", dyn_call) && !any("expr {1 + 2}", dyn_call));
    }

    #[test]
    fn sites_and_inline_brackets() {
        let src = "set x 10\nputs $x";
        let code = bc(src);
        assert_eq!(
            (code.sites.len(), code.sites[0].line, code.sites[1].line),
            (2, 1, 2)
        );
        assert_eq!(code.sites[0].text.slice(&code.source), "set x 10");
        assert_eq!(code.sites[1].text.slice(&code.source), "puts $x");
        assert_eq!(code.sites[0].word_srcs[0].slice(&code.source), "set");
        let code = bc("set s [expr {6 * 7}]");
        assert_has!(code => OpCode::SubMark | OpCode::BeginCmdSubMark(_));
        assert_has!(code => OpCode::SubEnd
                | OpCode::SubEndStoreLocalPop(_)
                | OpCode::SubEndStoreVarPop(_)
                | OpCode::SubEndReturn
        );
        assert!(!has(&code, eval_script));
        let site = |code: &ByteCode, text: &str| {
            code.sites
                .iter()
                .find(|s| s.text.slice(&code.source) == text)
                .unwrap()
                .line
        };
        assert_eq!(site(&code, "expr {6 * 7}"), 1);
        let code = bc("set x [\n    nosuch a\n]");
        assert_eq!(site(&code, "nosuch a"), 2);
        assert!(any("set x a[foo]b", eval_script));
        let code = bc("set s [expr {[f 1] + [f 2]}]");
        assert_has!(code => OpCode::ExprMark | OpCode::ExprMarkBeginCmd(_) | OpCode::ExprMarkBeginPushConst(_, _)
        );
        assert_has!(code => OpCode::Add | OpCode::SubEndAdd);
        assert_no!(code => OpCode::EvalExpr | OpCode::EvalScript);
        assert_eq!(site(&code, "f 1"), 1);
        let code = bc("set x [expr {\n    [nosuch a]\n    + 1}]");
        assert_eq!(site(&code, "nosuch a"), 1);
        let code = bc("set q [expr {[f 1] && 0}]");
        assert_no!(code => OpCode::ExprMark);
        assert!(has(&code, eval_expr));
        assert!(!code
            .sites
            .iter()
            .any(|s| s.text.slice(&code.source) == "f 1"));
        assert!(any("set e {1 + 1}; expr $e", eval_expr));
        let code = bc("while {$i < 2} {\n  incr i\n}");
        assert_eq!(site(&code, "incr i"), 2);
        assert_eq!(code.sites[0].line, 1);
        assert_eq!(
            code.sites[0].text.slice(&code.source),
            "while {$i < 2} {\n  incr i\n}"
        );
        assert_eq!(
            code.sites.iter().find(|s| s.line == 2).unwrap().word_srcs[0].slice(&code.source),
            "incr"
        );
    }
}

#[cfg(test)]
mod whitelist_golden {
    use crate::OpCode as O;
    use rtcl_ir::opspec::spec_of;

    fn census() -> Vec<O> {
        include_str!("data/compiler_whitelist_census.txt")
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                let mut it = line.split_whitespace();
                let idx: rtcl_ir::opspec::OpIdx = it.next().expect("index").parse().expect("idx");
                let mut fields = [0u64; 5];
                for slot in &mut fields {
                    *slot = it.next().expect("field").parse().expect("field");
                }
                assert!(it.next().is_none(), "extra census field");
                rtcl_ir::opspec::compose(idx, &fields).expect("census op composes")
            })
            .collect()
    }

    #[test]
    fn whitelist_golden() {
        let golden: Vec<&str> = include_str!("data/compiler_whitelist_golden.txt")
            .lines()
            .collect();
        let census = census();
        assert_eq!(census.len(), golden.len());
        for (op, want) in census.iter().zip(&golden) {
            assert_eq!(
                format!("WL|{}|{}", spec_of(op).emittable, op),
                *want,
                "whitelist drifted for {}",
                op
            );
        }
    }
}
