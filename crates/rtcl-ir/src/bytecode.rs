//! Compiled bytecode representation.
//!
//! A [`ByteCode`] object holds everything needed to execute a compiled Tcl
//! script: a constant pool, an instruction list, local-variable names, and
//! source-line mappings for diagnostics.

use crate::opcode::OpCode;
use crate::opspec;
use core::fmt;
use core::hash::{BuildHasherDefault, Hasher};
use std::rc::Rc;

#[derive(Default)]
struct FxHasher {
    hash: u64,
}

impl FxHasher {
    const K: u64 = 0x517c_c1b7_2722_0a95;
    #[inline]
    fn add(&mut self, word: u64) {
        self.hash = (self.hash.rotate_left(5) ^ word).wrapping_mul(Self::K);
    }
}

impl Hasher for FxHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.hash
    }
    #[inline]
    fn write(&mut self, mut bytes: &[u8]) {
        while bytes.len() >= 8 {
            let w = u64::from_ne_bytes([
                bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
            ]);
            self.add(w);
            bytes = &bytes[8..];
        }
        if bytes.len() >= 4 {
            let w = u32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as u64;
            self.add(w);
            bytes = &bytes[4..];
        }
        for &b in bytes {
            self.add(b as u64);
        }
    }
    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.add(i as u64);
    }
    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.add(i);
    }
    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.add(i as u64);
    }
}

// perf-lint:expect(PERF007, reason = "central FxHash BuildHasherDefault alias (non-SipHash, zero external deps)")
type FxMap<K, V> = std::collections::HashMap<K, V, BuildHasherDefault<FxHasher>>;

/// Result of a constant-folding operation.
enum FoldResult {
    Int(i64),
    Bool(bool),
}

/// An operand of a fold window: the exact value the `PushInt`/`PushFloat`
/// would have pushed.
#[derive(Debug, Clone, Copy, PartialEq)]
enum FoldV {
    Int(i64),
    Float(f64),
}

impl FoldV {
    /// Constant-pool form: decimals for ints; float bits hex under a
    /// `#f` marker (the executor reconstructs the exact f64 — rtcl-ir
    /// has no tcl-canonical float renderer).
    fn const_form(self) -> String {
        match self {
            FoldV::Int(i) => i.to_string(),
            FoldV::Float(f) => format!("#f{:x}", f.to_bits()),
        }
    }
    fn as_int(&self) -> Option<i64> {
        match self {
            FoldV::Int(i) => Some(*i),
            FoldV::Float(_) => None,
        }
    }
    fn as_float(&self) -> Option<f64> {
        match self {
            FoldV::Int(_) => None,
            FoldV::Float(f) => Some(*f),
        }
    }
}

/// The operator byte an [`OpCode::ExprFoldError`] carries, keyed to the
/// executor's expr_ops dispatch (`/` Div, `%` Mod, `P` Pow, `<` Shl,
/// `>` Shr, `&`/`|`/`^` BitAnd/Or/Xor, `~` BitNot).  `Some(())` when the
/// window's constant evaluation the runtime refuses.
fn fold_errors(op: &OpCode, a: FoldV, b: FoldV) -> bool {
    let (ai, af) = (a.as_int(), a.as_float());
    let (bi, bf) = (b.as_int(), b.as_float());
    let float_involved = af.is_some() || bf.is_some();
    match op {
        // 1/0 and friends: divide by zero.  With a float involved only
        // 0/0.0 errors (domain, either form — `0.0/0` too); x/0.0 (x≠0)
        // is ±Inf per IEEE.
        OpCode::Div => {
            let a_zero = ai == Some(0) || af == Some(0.0);
            let b_zero = bi == Some(0) || bf == Some(0.0);
            if float_involved {
                a_zero && b_zero
            } else {
                bi == Some(0)
            }
        }
        // % takes ints only: any float operand errors (left first);
        // otherwise a zero divisor.
        OpCode::Mod => float_involved || bi == Some(0),
        // 0**neg errors; other int bases with a negative exponent give 0;
        // the ≥2^28-bit magnitude cap errors except for the units
        // short-circuits (0**n, 1**n, (-1)**n) — the runtime checks the
        // units first.  A float base errors only for 0.0**neg.
        OpCode::Pow => {
            if let (Some(x), Some(y)) = (ai, bi) {
                if x == 0 && y < 0 {
                    true
                } else if y < 0 {
                    false
                } else {
                    x != 0 && x.unsigned_abs() != 1 && y >= (1 << 28)
                }
            } else {
                let base_zero = ai == Some(0) || af == Some(0.0);
                let exp = bi.map(|v| v as f64).or(bf).unwrap_or(0.0);
                base_zero && exp < 0.0
            }
        }
        // Shifts take ints only; a negative count errors; `<<` past
        // rtcl's bignum cap errors ("integer value too large to
        // represent" — the runtime int_shift raises it before shifting).
        OpCode::Shl | OpCode::Shr => {
            if float_involved {
                true
            } else {
                match bi {
                    Some(c) if c < 0 => true,
                    Some(c) => *op == OpCode::Shl && c > (1 << 27),
                    None => false,
                }
            }
        }
        // Bitwise ops take ints only.
        OpCode::BitAnd | OpCode::BitOr | OpCode::BitXor => float_involved,
        _ => false,
    }
}

/// The ExprFoldError operator byte for `op` when it errors over `a`/`b`.
fn fold_error_char(op: &OpCode, a: FoldV, b: FoldV) -> Option<u8> {
    fold_errors(op, a, b).then(|| match op {
        OpCode::Div => b'/',
        OpCode::Mod => b'%',
        OpCode::Pow => b'P',
        OpCode::Shl => b'<',
        OpCode::Shr => b'>',
        OpCode::BitAnd => b'&',
        OpCode::BitOr => b'|',
        OpCode::BitXor => b'^',
        _ => 0,
    })
}

/// Byte span into a compilation unit's source text (see [`ByteCode::source`]).
/// Copy-only; resolving to `&str` is `span.slice(&code.source)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SrcSpan {
    pub start: u32,
    pub end: u32,
}

impl SrcSpan {
    #[inline]
    pub fn slice<'a>(&self, src: &'a str) -> &'a str {
        &src[self.start as usize..self.end as usize]
    }

    #[inline]
    pub fn len(&self) -> usize {
        (self.end - self.start) as usize
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.start == self.end
    }
}

/// TIP #280: count line breaks (physical `\n` + invisible continuation-line
/// offsets in `cl`) between byte offsets `from` and `to` in `src`.
///
/// Continuation entries are recorded as the byte offset immediately after the
/// folded space (`>= 1`), so an entry `c` applies once a position reaches
/// `c` (`from < c <= to`).
#[inline]
pub fn count_lines_with_cl(src: &str, cl: Option<&[u32]>, from: usize, to: usize) -> usize {
    let b = src.as_bytes();
    let a = from.min(b.len());
    let z = to.min(b.len());
    if z <= a {
        return 0;
    }
    let phys = b[a..z].iter().filter(|&&c| c == b'\n').count();
    let cont = match cl {
        Some(locs) if !locs.is_empty() => {
            let hi = locs.partition_point(|&c| (c as usize) <= z);
            let lo = locs.partition_point(|&c| (c as usize) <= a);
            hi.saturating_sub(lo)
        }
        _ => 0,
    };
    phys + cont
}

/// TIP #280 (`TclContinuationsEnterDerived`): extract and rebase all
/// continuation-line offsets falling strictly inside `[start, end)` relative
/// to `start`.
pub fn slice_cl(cl: Option<&[u32]>, start: u32, end: u32) -> Vec<u32> {
    let Some(locs) = cl else {
        return Vec::new();
    };
    if locs.is_empty() || start >= end {
        return Vec::new();
    }
    let lo = locs.partition_point(|&c| c < start);
    let hi = locs.partition_point(|&c| c < end);
    if lo >= hi {
        return Vec::new();
    }
    locs[lo..hi].iter().map(|&c| c - start).collect()
}

/// Source site of one compiled command — what the interpreter's errorInfo
/// harness needs per dispatched command: the command's text as written,
/// its line (already rebased to the unit's absolute numbering for inline
/// bodies), and each word's raw source (braced bodies keep delimiters, so
/// loop constructs can recover a body's line offset).  Spans resolve
/// against [`ByteCode::source`].
///
/// The three line fields mirror the tree-walk's bookkeeping exactly:
/// `line` is the unit-absolute line (harness frames add the ambient
/// offset captured at unit entry), `line_rel` is the text-relative line
/// the AST carried (`cur_cmd_line` parity — loop constructs read it to
/// rebase their bodies), and `line_delta` is what `line_offset` must be
/// installed as while this command dispatches (0 at unit top level, the
/// body's base line inside an inline-compiled body).
#[derive(Debug, Clone)]
pub struct CmdSite {
    pub text: SrcSpan,
    pub line: u32,
    pub line_rel: u32,
    pub line_delta: u32,
    pub word_srcs: Rc<[SrcSpan]>,
    /// 命令是否计入 `info cmdcount`/命令数 limit（oracle：内联编译且不
    /// 进行命令分派的构造如 `for` 命令头与其起始脚本不计——tclsh 的
    /// INST_START_CMD 只在成功编译为可数命令时累计；interp-34.4/34.7
    /// 的 curlim 相对触发点依赖此账）。
    pub count_cmd: bool,
}

/// One loop variable of a compiled foreach/lmap: the frame slot when the
/// name entered the locals table (plain name in a proc body), plus the
/// name's constant-pool index for the `set_var` fallback — degraded
/// frames (upvar/trace/array restructure, statics, unset-slot paths)
/// resolve by name against the same storage.
#[derive(Debug, Clone)]
pub struct VarTarget {
    pub slot: Option<u32>,
    pub name_idx: u32,
}

/// Compile-time resolved shape of one `foreach`/`lmap`: the var-list
/// groups (targets in iteration order) and whether the construct
/// collects body results (`lmap`).  `ForeachStart`/`ForeachNext` index
/// this table.
#[derive(Debug, Clone)]
pub struct ForeachInfo {
    pub groups: Vec<Vec<VarTarget>>,
    pub lmap: bool,
    /// True when compiled OUTSIDE a proc body (top level, uplevel,
    /// dispatched-unit evals): tclsh compiles foreach with
    /// compiledLocals only in proc contexts, and its top-level foreach
    /// keeps the DISPATCHED error shape — body errors gain the
    /// `("foreach" body line N)` exit frame and loop-var write failures
    /// gain the `(setting foreach loop variable "x")` decoration.  The
    /// compiled foreach in a framed unit reproduces both; in proc units
    /// (frameless/lexical) it does not.
    pub framed: bool,
}

/// Compiled bytecode for a single compilation unit (script / proc body).
#[derive(Debug)]
pub struct ByteCode {
    /// String constant pool — referenced by `PushConst`, `LoadGlobal`, etc.
    constants: Vec<String>,
    /// `constants` by text → index. The pool used to be searched
    /// linearly on every insert, which made a unit with many distinct
    /// literals quadratic to compile (70,000 of them: seconds).
    // perf-lint:expect(PERF001, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    const_index: FxMap<Box<str>, u32>,
    /// An operand passed what the instruction set can carry — a constant
    /// index handed to a `u16` opcode, a local slot past `u16::MAX`, an
    /// argument count likewise.
    /// The ops then hold truncated numbers, so the unit must not run
    /// compiled: the compiler turns this into [`ByteCode::fallback`].
    /// (`as u16` used to wrap silently instead: a body with 70,000
    /// distinct literals read the wrong variable.)
    index_overflow: bool,
    /// Instruction sequence.
    ops: Vec<OpCode>,
    /// Local variable names (index = slot number).
    locals: Vec<String>,
    /// `locals` by text → slot. The table used to be searched linearly
    /// on every registration (`iter().position`), which made a unit with
    /// many distinct locals quadratic to compile (16,000 `set kN 1`
    /// lines: ~90% of the whole run in the scan + memcmp). Insert order
    /// of `locals` (the slot numbering contract) is unchanged; the map
    /// only mirrors it.
    // perf-lint:expect(PERF001, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    local_index: FxMap<Box<str>, u32>,
    /// Source line corresponding to each instruction (parallel to `ops`).
    line_map: Vec<u32>,
    /// foreach/lmap loop shapes, referenced by the `Foreach*` ops.
    foreach_infos: Vec<ForeachInfo>,
    /// Per-command source sites, referenced by `BeginCmd(site_idx)`.
    pub sites: Vec<CmdSite>,
    /// The compilation unit's source text — `sites` spans point into it;
    /// the executor installs it as the "current command" source.
    // perf-lint:expect(PERF001, reason = "unbounded script text shared across ByteCode clones — Rc<str> is the correct shared-ownership structure; SymId interning applies to bounded identifier sets, not arbitrary text")
    pub source: Rc<str>,
    /// Set when the compiler met a construct it cannot compile without
    /// changing semantics (unusual `if` shapes, `return` options, …).
    /// The consumer must fall back to AST evaluation for the whole unit.
    pub fallback: bool,
    /// Compile-time verdict of the E2 slot-gate's param/table alignment
    /// (`Some(params.len())`: every compile-time param was a slot
    /// candidate and was appended in order — the table's first
    /// `params.len()` entries ARE the params), `None` otherwise
    /// (duplicates, non-candidate names, or not a locals-mode unit).
    /// The runtime gate in `call_proc` re-checked the alignment with a
    /// zip walk on EVERY call; it is a pure function of the (params,
    /// table) pair, both fixed at compile time.
    pub params_aligned: Option<usize>,
    /// 顶层 slot 单元（locals_mode + 顶层语义：framed 错误帧、foreach
    /// 保持分派、运行时非 proc 语境信号）。
    pub toplevel_slots: bool,
    /// This unit was compiled in proc context (locals table active —
    /// `compile_unit_locals`): foreach/lmap inline-fold and braced catch
    /// bodies would inline (tclsh's compiledLocals units).  The executor
    /// surfaces it as the runtime proc-context signal
    /// (`Interp::in_locals_unit`) so DynCall'd commands can mirror the
    /// compiler's inline decisions.
    pub locals_mode: bool,
    /// The producer's shadow epoch at compile time (rtcl-core: any
    /// command whose leaf name matches an inline-folded Tier1 command —
    /// `set`, `if`, `while`, … — bumps it).  A consumer must only run
    /// code whose epoch is current: the folds bypass dispatch, so a
    /// later `proc set {...}` in any namespace must send the body back
    /// to the dynamically-resolving tree-walk (namespace-41.1).
    pub epoch: u64,
    /// 步骤 6b（C 面）：catch 词法体单元标记——exec 时 in_locals_unit
    /// 置真 + `interp.lexical_ctx_unit` 信号供循环族 same_unit 门读
    /// （编译等价 tclsh 的 catch 体 inline 语义：体内容按非 locals 形
    /// 编译（名键变量解活帧），构造内联（while/if 恒 inline），
    /// foreach 分派但读 lexical_ctx_unit 取 frameless 形）。
    pub lexical_ctx: bool,
    /// Process-unique identity of this compiled unit.  A fresh value is
    /// assigned on every construction/clone, so JIT cache keys can
    /// distinguish a freed unit's reused allocation from a new unit
    /// (raw-pointer keys alone can alias).
    pub serial: u64,
    /// Per-unit JIT negative cache bit: set when the JIT hook has
    /// deterministically declined this unit (e.g. failed `fast_gate` with
    /// classic pool disabled), so subsequent calls skip the hook entirely
    /// without indirect call / TLS lookup overhead.  Cleared naturally on
    /// proc redefinition or epoch recompile (fresh `ByteCode`).
    pub jit_skip: std::cell::Cell<bool>,
    /// TIP #280 invisible continuation-line byte offsets in `self.source`
    /// (sorted; `None` when the unit has no collapsed `\<newline>`s).
    pub cl_locs: Option<Rc<[u32]>>,
    /// TIP #280 sparse per-constant continuation-line tables `(const_idx, cl)`.
    /// Empty for normal units with no continuation-bearing literals.
    pub const_cls: Vec<(u32, Rc<[u32]>)>,
    /// 字节常量下标（升序）：`PushConst` 命中时以**原始字节**建
    /// byte-array 值（`Word::ByteLiteral`）。不复用 `const_index`——
    /// 同文本可同时是普通字符串，碰撞会把文本面误标为字节面。
    byte_consts: Vec<u32>,
}

static NEXT_SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_serial() -> u64 {
    NEXT_SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl Default for ByteCode {
    fn default() -> Self {
        Self {
            constants: Vec::new(),
            const_index: FxMap::default(),
            index_overflow: false,
            ops: Vec::new(),
            locals: Vec::new(),
            local_index: FxMap::default(),
            line_map: Vec::new(),
            foreach_infos: Vec::new(),
            sites: Vec::new(),
            source: Rc::from(""),
            fallback: false,
            lexical_ctx: false,
            params_aligned: None,
            toplevel_slots: false,
            locals_mode: false,
            epoch: 0,
            serial: next_serial(),
            jit_skip: std::cell::Cell::new(false),
            cl_locs: None,
            const_cls: Vec::new(),
            byte_consts: Vec::new(),
        }
    }
}

impl Clone for ByteCode {
    /// A clone is a distinct compiled unit for cache-identity purposes
    /// (`unfused` and test/tooling clones): assign a fresh serial so JIT
    /// pools never alias an old allocation.
    fn clone(&self) -> Self {
        Self {
            constants: self.constants.clone(),
            const_index: self.const_index.clone(),
            index_overflow: self.index_overflow,
            ops: self.ops.clone(),
            locals: self.locals.clone(),
            local_index: self.local_index.clone(),
            line_map: self.line_map.clone(),
            foreach_infos: self.foreach_infos.clone(),
            sites: self.sites.clone(),
            source: Rc::clone(&self.source),
            fallback: self.fallback,
            lexical_ctx: self.lexical_ctx,
            params_aligned: self.params_aligned,
            toplevel_slots: self.toplevel_slots,
            locals_mode: self.locals_mode,
            epoch: self.epoch,
            serial: next_serial(),
            jit_skip: std::cell::Cell::new(false),
            cl_locs: self.cl_locs.clone(),
            const_cls: self.const_cls.clone(),
            byte_consts: self.byte_consts.clone(),
        }
    }
}

/// D2 第二步宽门：融合产物保持 u16 操作数（16 字节枚举包络不涨）；
/// 捕获自宽化 canonical op（LoadVar/LoadLocal/IncrVar/IncrLocal/
/// IncrVarStack/IncrLocalStack/LappendVar/LappendLocal/DynCall/Call 的
/// 操作数已 u32）的窗口，任一操作数超 u16 就拒绝融合、保留 canonical
/// 宽窗——语义等价，只是不折成一个 op。可达代码的操作数恒 ≤
/// u16::MAX，此门在现网代码上零触发（judge/sweep 金样不变验证）。
#[inline]
fn fits16(v: u32) -> bool {
    v <= u16::MAX as u32
}

/// Comparison op → `cc` encoding shared by the superinstruction peepholes
/// and the pair fusions (see the `AddSlotSlot` variant docs).
fn cmp_cc_of(op: &OpCode) -> Option<u8> {
    match op {
        OpCode::Lt => Some(0),
        OpCode::Gt => Some(1),
        OpCode::Le => Some(2),
        OpCode::Ge => Some(3),
        OpCode::Eq => Some(4),
        OpCode::Ne => Some(5),
        _ => None,
    }
}

/// Swapped-operand comparison encoding: `a < b` ⇔ `b > a`, `a <= b` ⇔
/// `b >= a` (eq/ne are symmetric).
fn cmp_cc_mirror(cc: u8) -> u8 {
    match cc {
        0 => 1,
        1 => 0,
        2 => 3,
        3 => 2,
        other => other,
    }
}

/// Apply `$f` to every jump/handler target field of `$op` (the single list
/// of target-carrying variants shared by fusion retargeting, target
/// collection and `strip_nops` remapping — keep in step with the
/// `Target32` rows in [`opspec::OPS`]).
macro_rules! visit_targets {
    ($op:expr, $f:expr) => {
        match $op {
            OpCode::Jump(t)
            | OpCode::JumpTrue(t)
            | OpCode::JumpFalse(t)
            | OpCode::CatchStart(t)
            | OpCode::CmpSlotSlotJumpTrue(_, _, _, t)
            | OpCode::CmpSlotSlotJumpFalse(_, _, _, t)
            | OpCode::CmpSlotImmJumpTrue(_, _, _, t)
            | OpCode::CmpSlotImmJumpFalse(_, _, _, t)
            | OpCode::CmpVarVarJumpTrue(_, _, _, t)
            | OpCode::CmpVarVarJumpFalse(_, _, _, t)
            | OpCode::CmpVarImmJumpTrue(_, _, _, t)
            | OpCode::CmpVarImmJumpFalse(_, _, _, t)
            | OpCode::ForNextIncrLocal(_, _, _, t)
            | OpCode::ForNextIncrVar(_, _, _, t) => $f(t),
            OpCode::LoopEnter { cont, brk } => {
                $f(cont);
                $f(brk);
            }
            OpCode::LoopCond { start, end } => {
                $f(start);
                $f(end);
            }
            OpCode::ForeachStart { next, end, .. } => {
                $f(next);
                $f(end);
            }
            OpCode::ForeachNext { body, .. } => $f(body),
            OpCode::ForeachNextClose(_, body) => $f(body),
            _ => {}
        }
    };
}

/// Match one fusion window: rows are `pattern if guard => body`; default None.
macro_rules! fuse_window {
    ($ops:expr, $i:expr, $($arms:tt)*) => {
        match (&$ops[$i], &$ops[$i + 1]) {
            $($arms)*
            _ => None,
        }
    };
}

fn pop_at(op: Option<&OpCode>) -> bool {
    matches!(op, Some(OpCode::Pop))
}

fn sub_at(op: Option<&OpCode>) -> bool {
    matches!(op, Some(OpCode::Sub))
}

fn fuse_var_imm(a: u32, k: i64, op: &OpCode) -> Option<(OpCode, usize)> {
    if matches!(op, OpCode::Add) {
        Some((OpCode::AddVarImm(a as u16, k), 3))
    } else {
        cmp_cc_of(op).map(|cc| (OpCode::CmpVarImm(a as u16, k, cc), 3))
    }
}

fn fuse_var_var(a: u32, b: u32, op: &OpCode) -> Option<(OpCode, usize)> {
    if matches!(op, OpCode::Add) {
        Some((OpCode::AddVarVar(a as u16, b as u16), 3))
    } else {
        cmp_cc_of(op).map(|cc| (OpCode::CmpVarVar(a as u16, b as u16, cc), 3))
    }
}

fn fuse_set_add(s1: u32, s2: u32, a: &OpCode, b: &OpCode) -> Option<(OpCode, usize)> {
    match (a, b) {
        (OpCode::AddSlotSlot(a, b), OpCode::SubEndStoreLocalPop(d)) => Some((
            OpCode::SlotSetAddSS {
                set_site: s1,
                expr_site: s2,
                a: *a,
                b: *b,
                dst: *d,
            },
            4,
        )),
        (OpCode::AddVarVar(a, b), OpCode::SubEndStoreVarPop(d)) => Some((
            OpCode::VarSetAddVV {
                set_site: s1,
                expr_site: s2,
                a: *a,
                b: *b,
                dst: *d,
            },
            4,
        )),
        _ => None,
    }
}

fn fuse_for_next(
    site: u32,
    x: u16,
    k: i64,
    third: Option<&OpCode>,
    var: bool,
) -> Option<(OpCode, usize)> {
    let Some(OpCode::Jump(t)) = third else {
        return None;
    };
    let k32 = i32::try_from(k).ok()?;
    let op = if var {
        OpCode::ForNextIncrVar(site, x, k32, *t)
    } else {
        OpCode::ForNextIncrLocal(site, x, k32, *t)
    };
    Some((op, 3))
}

impl ByteCode {
    /// Rough heap footprint for cache budgets: the unit itself, source
    /// text, string pools, instruction/site tables and foreach shapes.
    /// Deliberately conservative (shared `source` may be counted twice
    /// across caches); callers use it only for high-water eviction.
    pub fn estimated_heap_size(&self) -> usize {
        let mut n = std::mem::size_of::<Self>() + self.source.len();
        for s in &self.constants {
            n += s.len() + 24;
        }
        for s in &self.locals {
            n += s.len() + 24;
        }
        n += self.local_index.len() * 48;
        n += self.ops.len() * std::mem::size_of::<OpCode>();
        n += self.line_map.len() * std::mem::size_of::<u32>();
        n += self.sites.len() * std::mem::size_of::<CmdSite>();
        n += self.foreach_infos.len() * std::mem::size_of::<ForeachInfo>();
        n
    }

    /// Create a new, empty [`ByteCode`].
    pub fn new() -> Self {
        Self::default()
    }

    // -- constant pool -------------------------------------------------------

    /// Add a string to the constant pool and return its index.
    /// If the string already exists, reuse the existing index.
    ///
    /// D2 第二步（消 C55/F1）：返回 `u32`——名字键 op 的操作数已宽化，
    /// 65535+ 条名字引用照常编译，不再置 [`ByteCode::index_overflow`]
    /// 回落（旧 u16 截断旗标随 F1 退役）。
    pub fn add_const(&mut self, s: &str) -> u32 {
        self.add_const_wide(s)
    }

    /// Add a string to the constant pool and return its wide (u32) index.
    /// If the string already exists, reuse the existing index.
    pub fn add_const_wide(&mut self, s: &str) -> u32 {
        if let Some(idx) = self.const_index.get(s) {
            return *idx;
        }
        let idx = self.constants.len() as u32;
        self.constants.push(s.to_string());
        self.const_index.insert(s.into(), idx);
        idx
    }

    /// 追加一个字节常量（串表示为逐字节 Latin-1 出字），返回宽下标；
    /// **不做文本去重**（见 `byte_consts` 注释）。
    pub fn add_bytes_const(&mut self, s: &str) -> u32 {
        let idx = self.constants.len() as u32;
        self.constants.push(s.to_string());
        self.byte_consts.push(idx);
        idx
    }

    /// `idx` 是否字节常量（升序表二分）。
    pub fn is_byte_const(&self, idx: u32) -> bool {
        self.byte_consts.binary_search(&idx).is_ok()
    }

    /// Emit PushConst/PushConstWide for a **byte** literal.
    pub fn emit_push_bytes_const(&mut self, s: &str, line: u32) -> usize {
        let idx = self.add_bytes_const(s);
        if idx <= u16::MAX as u32 {
            self.emit(OpCode::PushConst(idx as u16), line)
        } else {
            self.emit(OpCode::PushConstWide(idx), line)
        }
    }

    /// An operand the instruction set cannot carry (see
    /// [`ByteCode::index_overflow`]).  D2 第二步后操作数全部宽化，三个
    /// u16 来源（常量/局部/argc）已关——此旗标仅保留给未来的真上限
    /// （资源上限语义不变），当前无发射点会置位。
    pub fn mark_index_overflow(&mut self) {
        self.index_overflow = true;
    }

    /// Whether any operand passed what the opcodes can carry: such a unit
    /// must not run compiled.
    pub fn index_overflow(&self) -> bool {
        self.index_overflow
    }

    /// Emit a `PushConst` or `PushConstWide` instruction for the given string.
    pub fn emit_push_const(&mut self, s: &str, line: u32) -> usize {
        let idx = self.add_const_wide(s);
        if idx <= u16::MAX as u32 {
            self.emit(OpCode::PushConst(idx as u16), line)
        } else {
            self.emit(OpCode::PushConstWide(idx), line)
        }
    }

    /// Emit a `PushConst`/`PushConstWide` carrying TIP #280 continuation-line
    /// offsets. Uses a dedicated pool slot (not inserted into `const_index`)
    /// so literals with equal cooked text but distinct continuation tables
    /// never collide.
    pub fn emit_push_const_with_cl(&mut self, s: &str, line: u32, cl: Rc<[u32]>) -> usize {
        let idx = self.constants.len() as u32;
        self.constants.push(s.to_string());
        self.const_cls.push((idx, cl));
        if idx <= u16::MAX as u32 {
            self.emit(OpCode::PushConst(idx as u16), line)
        } else {
            self.emit(OpCode::PushConstWide(idx), line)
        }
    }

    /// Look up a constant by index (u32 — wide pool path, D2 第二步).
    pub fn get_const(&self, idx: u32) -> Option<&str> {
        self.constants.get(idx as usize).map(|s| s.as_str())
    }

    /// Look up a constant by wide index.
    pub fn get_const_wide(&self, idx: u32) -> Option<&str> {
        self.constants.get(idx as usize).map(|s| s.as_str())
    }

    /// Read-only view of the constant pool.
    pub fn constants(&self) -> &[String] {
        &self.constants
    }

    // -- instruction list ----------------------------------------------------

    /// Append an instruction and return its index.
    pub fn emit(&mut self, op: OpCode, line: u32) -> usize {
        let idx = self.ops.len();
        self.ops.push(op);
        self.line_map.push(line);
        idx
    }

    /// Roll emitted instructions back to `len` (a previously observed
    /// `ops().len()`).  The expression compiler emits speculatively and can
    /// fail mid-expression, leaving orphan stack pushes behind — harmless
    /// at unit level (only the final stack value is read) but fatal when
    /// the same expression compiles inline inside a word.
    pub fn truncate_ops(&mut self, len: usize) {
        self.ops.truncate(len);
        self.line_map.truncate(len);
    }

    /// Patch the operand of a jump instruction at `idx`.
    pub fn patch_jump(&mut self, idx: usize, target: u32) {
        match &mut self.ops[idx] {
            OpCode::Jump(off) => *off = target,
            OpCode::JumpTrue(off) => *off = target,
            OpCode::JumpFalse(off) => *off = target,
            OpCode::CatchStart(off) => *off = target,
            _ => panic!("patch_jump on non-jump instruction at {}", idx),
        }
    }

    /// Patch a `LoopEnter` instruction's continue and break targets.
    pub fn patch_loop(&mut self, idx: usize, cont: u32, brk: u32) {
        match &mut self.ops[idx] {
            OpCode::LoopEnter { cont: c, brk: b } => {
                *c = cont;
                *b = brk;
            }
            _ => panic!("patch_loop on non-LoopEnter instruction at {}", idx),
        }
    }

    /// X13/for-6.17：补 `LoopCond` 的条件域 pc 范围（[start, end)——
    /// end = JumpFalse 之后一处，覆盖条件全部 op 与条件跳转本身）。
    pub fn patch_loop_cond(&mut self, idx: usize, start: u32, end: u32) {
        match &mut self.ops[idx] {
            OpCode::LoopCond { start: s, end: e } => {
                *s = start;
                *e = end;
            }
            _ => panic!("patch_loop_cond on non-LoopCond instruction at {}", idx),
        }
    }

    /// Patch a `ForeachStart` instruction's jump targets (continue/loop
    /// end — the same roles `LoopEnter`'s targets play for its loop frame).
    pub fn patch_foreach_start(&mut self, idx: usize, next: u32, end: u32) {
        match &mut self.ops[idx] {
            OpCode::ForeachStart {
                next: n, end: e, ..
            } => {
                *n = next;
                *e = end;
            }
            _ => panic!(
                "patch_foreach_start on non-ForeachStart instruction at {}",
                idx
            ),
        }
    }

    /// Number of emitted instructions.
    pub fn len(&self) -> usize {
        self.ops.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    /// Read-only view of the instruction list.
    pub fn ops(&self) -> &[OpCode] {
        &self.ops
    }

    /// Current offset (= next instruction index).
    pub fn current_offset(&self) -> u32 {
        self.ops.len() as u32
    }

    // -- locals --------------------------------------------------------------

    /// Register a local variable name and return its slot index.
    ///
    /// D2 第二步（消 C55/F1）：槽号 `u32`——65535+ 个局部名照常编译，
    /// 不再封顶回落（`idx as u16` 曾把第 70,000 个局部绕回槽 4464；
    /// 随后 F1 的 u16 上限旗标退役）。
    pub fn add_local(&mut self, name: &str) -> u32 {
        if let Some(&idx) = self.local_index.get(name) {
            return idx;
        }
        let idx = self.locals.len() as u32;
        self.locals.push(name.to_string());
        self.local_index.insert(name.into(), idx);
        idx
    }

    /// Look up a local by name.
    pub fn find_local(&self, name: &str) -> Option<u32> {
        self.local_index.get(name).copied()
    }

    /// Read-only view of local names.
    pub fn locals(&self) -> &[String] {
        &self.locals
    }

    // -- foreach shapes ------------------------------------------------------

    /// Register a foreach/lmap loop shape; returns its table index.
    pub fn add_foreach_info(&mut self, info: ForeachInfo) -> u32 {
        let idx = self.foreach_infos.len() as u32;
        self.foreach_infos.push(info);
        idx
    }

    /// Look up a foreach/lmap shape by index.
    pub fn foreach_info_len(&self) -> u32 {
        self.foreach_infos.len() as u32
    }

    /// 步骤 6b（C 面）：catch 词法体单元的 frameless 翻转——体单元
    /// foreach var-write PLAIN（gen_lmap-4.15 / vm_exec 钉形同面）。
    pub fn foreach_infos_set_frameless(&mut self) {
        for fi in &mut self.foreach_infos {
            fi.framed = false;
        }
    }

    pub fn foreach_info(&self, idx: u32) -> Option<&ForeachInfo> {
        self.foreach_infos.get(idx as usize)
    }

    // -- line map ------------------------------------------------------------

    /// Source line for instruction at `idx`.
    pub fn line_at(&self, idx: usize) -> u32 {
        self.line_map.get(idx).copied().unwrap_or(0)
    }

    /// Run the optimization pipeline on the bytecode — the driver of the
    /// nanopass phase (each pass below is a pure function over the op
    /// vector; `strip_nops` compacts between rounds and remaps every
    /// target-carrying op, so passes may rewrite a window to `Nop` +
    /// fused head without touching control flow).
    ///
    /// Patterns (2-op):
    /// - `StoreVar(x) + Pop` → `StoreVarPop(x)` + `Nop`
    /// - `PushInt(0/1)` before `JumpTrue/JumpFalse` → `PushFalse/PushTrue`
    ///
    /// Patterns (3-op constant folding):
    /// - `PushInt(a) + PushInt(b) + ArithOp` → `PushInt(result)` + `Nop + Nop`
    /// - `PushInt(a) + PushInt(b) + CmpOp` → `PushTrue/PushFalse` + `Nop + Nop`
    ///
    /// Producer/consumer pair fusions (see [`Self::fuse_pairs`]) run in
    /// the same round.
    ///
    /// Runs iteratively until no further changes are made.
    pub fn peephole(&mut self) {
        self.peephole_rounds(true);
    }

    /// F4 诊断模式的不融合形状：常量折叠与 nop 清理照跑（语义中性），
    /// 只跳过 producer/consumer 超指令融合——诊断面要看规范窗口序列，
    /// 而不是 fused→unfused 的**展开**产物（后者与编译期不融合在
    /// BeginCmd 站点结构上不同形，sweep p47 族实证 errorInfo 帧面有
    /// 分歧——展开路径不是本诊断位的载体）。
    pub fn peephole_no_fuse(&mut self) {
        self.peephole_rounds(false);
    }

    /// Iterate: fold → strip nops → fold again (for chained constant
    /// expressions), optionally running producer/consumer pair fusion.
    fn peephole_rounds(&mut self, fuse: bool) {
        for _ in 0..8 {
            let changed = self.peephole_pass() | (fuse && self.fuse_pairs());
            self.strip_nops();
            if !changed {
                break;
            }
        }
    }

    /// Nanopass fusion of the compiler's producer/consumer windows —
    /// one pure rewrite per window family, jump-target aware: a fusion is
    /// refused when any op *inside* the window (everything but the head)
    /// is a jump target, since the fused op replaces the window as a unit
    /// and an entry point on a tail op would lose its producers.
    ///
    /// Window table (3-op windows first so the 2-op branch windows see
    /// the superinstructions in the next round; the driver iterates to
    /// convergence with `strip_nops` between rounds):
    ///
    /// | window | fused op |
    /// |---|---|
    /// | `[LoadVar a, LoadVar b, ADD/CMP]` | `AddVarVar` / `CmpVarVar` |
    /// | `[LoadVar a, PushInt k, ADD/CMP]` | `AddVarImm` / `CmpVarImm` |
    /// | `[PushInt k, LoadVar b, CMP]` | `CmpVarImm(b, k, mirrored cc)` |
    /// | `[LoadVar s, LappendVar d, Pop]` | `LappendVarVar` |
    /// | `[LoadVar s, LappendLocal d, Pop]` | `LappendSlotSlot` |
    /// | `[LoadLocal s, LappendLocal d, Pop]` | `LappendSlotSlot` |
    /// | `[IncrVar x, Pop]` / `[IncrLocal x, Pop]` | `IncrVarPop` / `IncrLocalPop` |
    /// | `[StoreLocal x, Pop]` | `StoreLocalPop` |
    /// | `[CmpSlotSlot/Imm, JumpTrue/False]` | `CmpSlotSlot/Imm...JumpTrue/False` |
    /// | `[CmpVarVar/Imm, JumpTrue/False]` | `CmpVarVar/Imm...JumpTrue/False` |
    ///
    /// The slot families only match locals-mode codegen (`LoadLocal` and
    /// the slot superinstructions appear nowhere else), the var families
    /// match eval-level codegen — every unit runs the pass.  The fused
    /// ops are interpreter-native windows; the JIT's accepted-op delta
    /// they create is chronicled in `docs/JIT-OPCODE-DELTA.md` so its
    /// accept set / lowering can follow.
    fn fuse_pairs(&mut self) -> bool {
        if self.ops.len() < 2 {
            return false;
        }
        let len = self.ops.len();
        let targets = self.collect_jump_targets();
        // Class-A fusions ([Jump trampoline, NextMark/ForeachNext]) move
        // the consumed op's semantics into the head; targets that pointed
        // at the consumed op follow it to the head. `retargets` is a flat
        // source-PC → head table, allocated lazily on the first such fusion.
        let mut retargets: Vec<u32> = Vec::new();
        let mut set_retarget = |from: u32, to: u32| {
            if retargets.is_empty() {
                retargets.resize(len, u32::MAX);
            }
            retargets[from as usize] = to;
        };
        let mut changed = false;
        let mut i = 0;
        while i + 1 < len {
            let tail_free = |w: usize| (1..w).all(|k| i + k < len && !targets[i + k]);
            let (free2, free3, free4) = (!targets[i + 1], tail_free(3), tail_free(4));
            let fused: Option<(OpCode, usize)> = fuse_window!(&self.ops, i,
                // fused comparison branches
                (OpCode::CmpSlotSlot(a, b, cc), OpCode::JumpTrue(t)) if free2 => Some((OpCode::CmpSlotSlotJumpTrue(*a, *b, *cc, *t), 2)),
                (OpCode::CmpSlotSlot(a, b, cc), OpCode::JumpFalse(t)) if free2 => Some((OpCode::CmpSlotSlotJumpFalse(*a, *b, *cc, *t), 2)),
                (OpCode::CmpSlotImm(a, k, cc), OpCode::JumpTrue(t)) if free2 => Some((OpCode::CmpSlotImmJumpTrue(*a, *k, *cc, *t), 2)),
                (OpCode::CmpSlotImm(a, k, cc), OpCode::JumpFalse(t)) if free2 => Some((OpCode::CmpSlotImmJumpFalse(*a, *k, *cc, *t), 2)),
                (OpCode::CmpVarVar(a, b, cc), OpCode::JumpTrue(t)) if free2 => Some((OpCode::CmpVarVarJumpTrue(*a, *b, *cc, *t), 2)),
                (OpCode::CmpVarVar(a, b, cc), OpCode::JumpFalse(t)) if free2 => Some((OpCode::CmpVarVarJumpFalse(*a, *b, *cc, *t), 2)),
                (OpCode::CmpVarImm(a, k, cc), OpCode::JumpTrue(t)) if free2 => Some((OpCode::CmpVarImmJumpTrue(*a, *k, *cc, *t), 2)),
                (OpCode::CmpVarImm(a, k, cc), OpCode::JumpFalse(t)) if free2 => Some((OpCode::CmpVarImmJumpFalse(*a, *k, *cc, *t), 2)),
                // name-keyed superinstructions
                (OpCode::LoadVar(a), OpCode::PushInt(k)) if free3 && fits16(*a) => fuse_var_imm(*a, *k, &self.ops[i + 2]),
                (OpCode::PushInt(k), OpCode::LoadVar(b)) if free3 && fits16(*b) => {
                    cmp_cc_of(&self.ops[i + 2]).map(|cc| (OpCode::CmpVarImm(*b as u16, *k, cmp_cc_mirror(cc)), 3))
                }
                (OpCode::LoadVar(a), OpCode::LoadVar(b)) if free3 && fits16(*a) && fits16(*b) => {
                    fuse_var_var(*a, *b, &self.ops[i + 2])
                }
                // name/slot lappend statements
                (OpCode::LoadVar(s), OpCode::LappendVar(d)) if free3 && fits16(*s) && fits16(*d) && pop_at(self.ops.get(i + 2)) => Some((OpCode::LappendVarVar(*s as u16, *d as u16), 3)),
                (OpCode::LoadLocal(s), OpCode::LappendLocal(d)) if free3 && fits16(*s) && fits16(*d) && pop_at(self.ops.get(i + 2)) => Some((OpCode::LappendSlotSlot(*s as u16, *d as u16), 3)),
                // dead pushes: value is never observed
                (OpCode::PushEmpty | OpCode::PushTrue | OpCode::PushFalse, OpCode::Pop)
                | (OpCode::PushInt(_) | OpCode::PushFloat(_) | OpCode::PushConst(_) | OpCode::PushConstWide(_), OpCode::Pop) if free2 => Some((OpCode::Nop, 2)),
                // meta/site/region pairs
                (OpCode::BeginCmd(site), OpCode::SubMark) if free2 => Some((OpCode::BeginCmdSubMark(*site), 2)),
                (OpCode::ExprMark, OpCode::BeginCmd(site)) if free2 => Some((OpCode::ExprMarkBeginCmd(*site), 2)),
                (OpCode::BeginCmd(site), OpCode::PushConst(idx)) if free2 => Some((OpCode::BeginCmdPushConst(*site, *idx), 2)),
                (OpCode::SubEnd, OpCode::StoreLocalPop(slot)) if free2 => Some((OpCode::SubEndStoreLocalPop(*slot), 2)),
                (OpCode::SubEnd, OpCode::StoreVarPop(idx)) if free2 => Some((OpCode::SubEndStoreVarPop(*idx), 2)),
                (OpCode::SubEnd, OpCode::Return) if free2 => Some((OpCode::SubEndReturn, 2)),
                (OpCode::PushConst(idx), OpCode::SubMark) if free2 => Some((OpCode::PushConstSubMark(*idx), 2)),
                (OpCode::SubMark, OpCode::BeginCmd(site)) if free2 => Some((OpCode::SubMarkBeginCmd(*site), 2)),
                (OpCode::ExprMarkBeginCmd(site), OpCode::PushConst(idx)) if free2 => Some((OpCode::ExprMarkBeginPushConst(*site, *idx), 2)),
                (OpCode::LoadLocal(a), OpCode::PushInt(k)) if free3 && fits16(*a) && sub_at(self.ops.get(i + 2)) => Some((OpCode::SubSlotImm(*a as u16, *k), 3)),
                (OpCode::LoadLocal(a), OpCode::LoadLocal(b)) if free3 && fits16(*a) && fits16(*b) && sub_at(self.ops.get(i + 2)) => Some((OpCode::SubSlotSlot(*a as u16, *b as u16), 3)),
                (OpCode::SubEnd, OpCode::DynCall { argc }) if free2 && fits16(*argc) => Some((OpCode::SubEndDynCall(*argc as u16), 2)),
                (OpCode::SubEnd, OpCode::Call { cmd_id, argc }) if free2 && fits16(*argc) => Some((OpCode::SubEndCall { cmd_id: *cmd_id, argc: *argc as u16 }, 2)),
                (OpCode::SubEnd, OpCode::Add) if free2 => Some((OpCode::SubEndAdd, 2)),
                (OpCode::SubEnd, OpCode::IncrVarStack(idx)) if free2 && fits16(*idx) => Some((OpCode::SubEndIncrVarStack(*idx as u16), 2)),
                (OpCode::SubEnd, OpCode::IncrLocalStack(slot)) if free2 && fits16(*slot) => Some((OpCode::SubEndIncrLocalStack(*slot as u16), 2)),
                // four-op set-add statement window
                (OpCode::BeginCmdSubMark(s1), OpCode::BeginCmd(s2)) if free4 => {
                    fuse_set_add(*s1, *s2, &self.ops[i + 2], &self.ops[i + 3])
                }
                // loop-control meta pairs
                (OpCode::SwapToNextMark, OpCode::BeginCmdIncrLocalPop(site, x, k)) if free3 => {
                    fuse_for_next(*site, *x, *k, self.ops.get(i + 2), false)
                }
                (OpCode::SwapToNextMark, OpCode::BeginCmdIncrVarPop(site, x, k)) if free3 => {
                    fuse_for_next(*site, *x, *k, self.ops.get(i + 2), true)
                }
                (OpCode::Jump(t), OpCode::NextMark) if *t as usize == i + 1 => {
                    set_retarget((i + 1) as u32, i as u32);
                    Some((OpCode::SwapToNextMark, 2))
                }
                (OpCode::Jump(t), OpCode::ForeachNext { info, body }) if *t as usize == i + 1 && matches!(self.ops.get(*body as usize), Some(OpCode::BodyMark | OpCode::BodyMarkFramed)) => {
                    set_retarget((i + 1) as u32, i as u32);
                    Some((OpCode::ForeachNextClose(*info, *body + 1), 2))
                }
                (OpCode::NextMark, OpCode::BeginCmd(site)) if free2 => Some((OpCode::NextMarkBeginCmd(*site), 2)),
                (OpCode::BeginCmd(site), OpCode::IncrLocalPop(x, k)) if free2 => Some((OpCode::BeginCmdIncrLocalPop(*site, *x, *k), 2)),
                (OpCode::BeginCmd(site), OpCode::IncrVarPop(x, k)) if free2 => Some((OpCode::BeginCmdIncrVarPop(*site, *x, *k), 2)),
                // statement-result discards
                (OpCode::IncrVar(x, k), OpCode::Pop) if free2 && fits16(*x) => Some((OpCode::IncrVarPop(*x as u16, *k), 2)),
                (OpCode::IncrLocal(x, k), OpCode::Pop) if free2 && fits16(*x) => Some((OpCode::IncrLocalPop(*x as u16, *k), 2)),
                (OpCode::StoreLocal(x), OpCode::Pop) if free2 && fits16(*x) => Some((OpCode::StoreLocalPop(*x as u16), 2)),
            );
            if let Some((op, width)) = fused {
                self.ops[i] = op;
                for slot in self.ops[i + 1..i + width].iter_mut() {
                    *slot = OpCode::Nop;
                }
                changed = true;
                i += width;
            } else {
                i += 1;
            }
        }
        drop(set_retarget);
        if !retargets.is_empty() {
            let remap = |slot: &mut u32| {
                if let Some(&to) = retargets.get(*slot as usize) {
                    if to != u32::MAX {
                        *slot = to;
                    }
                }
            };
            for op in self.ops.iter_mut() {
                visit_targets!(op, remap);
            }
        }
        changed
    }

    /// Does the unit contain any fused superinstruction (see
    /// [`Self::fuse_pairs`])?  D2 第一步：改读 [`opspec::OPS`] 的
    /// `fused` 行字段（普查测试钉住与旧穷举逐 op 一致）。
    pub fn has_fused_ops(&self) -> bool {
        self.ops.iter().any(|op| opspec::spec_of(op).fused)
    }

    /// Expand every fused superinstruction back to its canonical window:
    /// semantics-equivalent canonical ops with jump targets remapped
    /// through the expansion shift.  NOT a shape inverse — expanding and
    /// re-running `peephole()` need not rebuild the same fused ops (e.g.
    /// a `ForNextIncr*` window whose retired trampoline jump expands to a
    /// `Nop` placeholder re-fuses into a different, equivalent form).
    /// Consumers whose accepted-op set must not meet the fused families
    /// (the JIT's analysis boundary, `rtcl-vm`) call this once at their
    /// compile entry — see `docs/JIT-OPCODE-DELTA.md`.
    pub fn unfused(&self) -> ByteCode {
        if !self.has_fused_ops() {
            return self.clone();
        }
        // old index → new index (expansion heads are the only jump targets
        // a fusion may have consumed; `fuse_pairs` refuses windows with
        // interior targets).
        let mut map = Vec::with_capacity(self.ops.len());
        let mut ops = Vec::with_capacity(self.ops.len() + self.ops.len() / 4);
        let mut line_map = Vec::with_capacity(ops.capacity());
        for (i, op) in self.ops.iter().enumerate() {
            map.push(ops.len() as u32);
            let line = self.line_at(i);
            let before = ops.len();
            if !opspec::expand_into(op, &mut ops) {
                ops.push(op.clone());
            }
            for _ in before..ops.len() {
                line_map.push(line);
            }
        }
        let n_ops = ops.len() as u32;
        // D2 第一步：目标重定位改按行的 Target32 字段走查——重定位集合
        // (Jump/JumpTrue/JumpFalse/CatchStart/LoopEnter×2/ForeachStart×2/
        // ForeachNext) 与旧穷举完全一致（site/info 等非目标字段不碰）。
        for op in ops.iter_mut() {
            let (idx, mut fields) = opspec::decompose(op);
            let spec = &opspec::OPS[idx as usize];
            let mut touched = false;
            for (k, arg) in spec.args.iter().enumerate() {
                if arg.kind == opspec::Opnd::Target32 {
                    let t = fields[k] as u32;
                    fields[k] = map.get(t as usize).copied().unwrap_or(n_ops) as u64;
                    touched = true;
                }
            }
            if touched {
                *op = opspec::compose(idx, &fields).expect("target remap round-trip");
            }
        }
        ByteCode {
            ops,
            line_map,
            ..self.clone()
        }
    }

    /// Indices that are jump targets of any target-carrying op — the
    /// complete set `strip_nops` remaps (keep the two in agreement).
    fn collect_jump_targets(&self) -> Vec<bool> {
        let mut targets = vec![false; self.ops.len() + 1];
        let mut mark = |t: &u32| {
            if (*t as usize) < targets.len() {
                targets[*t as usize] = true;
            }
        };
        for op in &self.ops {
            visit_targets!(op, mark);
        }
        targets
    }

    /// Single round of pattern matching. Returns `true` if any change was made.
    fn peephole_pass(&mut self) -> bool {
        // --- slot superinstructions (loop unrolling) ---
        //
        // [LoadLocal a, LoadLocal b, ADD/CMP]      -> AddSlotSlot/CmpSlotSlot
        // [LoadLocal a, PushInt k, ADD/CMP]        -> AddSlotImm(a, k, cc)
        // [PushInt k, LoadLocal b, CMP]            -> CmpSlotImm(b, k, cc')
        //
        // The accumulator/condition shapes of every arithmetic loop, INCLUDING
        // the copies inside `[expr ...]` bracket words (the window needs no
        // StoreLocal suffix, so brackets don't block it).  cc' mirrors the
        // comparison for the swapped operands (Lt<->Gt, Le<->Ge).  The fused
        // ops replicate LoadLocal's fallback (`eval_var_ref` on the table
        // name) inside themselves, so unset/linked slots and non-numeric
        // operands produce the identical values and errors.
        let mut slot_fused = false;
        {
            let cc_of = cmp_cc_of;
            let mirror = cmp_cc_mirror;
            let len = self.ops.len();
            let _changed = false;
            if len >= 3 {
                let mut i = 0;
                while i + 2 < len {
                    let fused: Option<OpCode> =
                        match (&self.ops[i], &self.ops[i + 1], &self.ops[i + 2]) {
                            (OpCode::LoadLocal(a), OpCode::LoadLocal(b), op)
                                if fits16(*a) && fits16(*b) =>
                            {
                                if matches!(op, OpCode::Add) {
                                    Some(OpCode::AddSlotSlot(*a as u16, *b as u16))
                                } else {
                                    cc_of(op)
                                        .map(|cc| OpCode::CmpSlotSlot(*a as u16, *b as u16, cc))
                                }
                            }
                            (OpCode::LoadLocal(a), OpCode::PushInt(k), op) if fits16(*a) => {
                                if matches!(op, OpCode::Add) {
                                    Some(OpCode::AddSlotImm(*a as u16, *k))
                                } else {
                                    cc_of(op).map(|cc| OpCode::CmpSlotImm(*a as u16, *k, cc))
                                }
                            }
                            (OpCode::PushInt(k), OpCode::LoadLocal(b), op) if fits16(*b) => {
                                cc_of(op).map(|cc| OpCode::CmpSlotImm(*b as u16, *k, mirror(cc)))
                            }
                            _ => None,
                        };
                    if let Some(f) = fused {
                        self.ops[i] = f;
                        self.ops[i + 1] = OpCode::Nop;
                        self.ops[i + 2] = OpCode::Nop;
                        slot_fused = true;
                        i += 3;
                    } else {
                        i += 1;
                    }
                }
            }
            if slot_fused {
                self.strip_nops();
            }
        }
        let _len = self.ops.len();
        let len = self.ops.len();
        if len < 2 {
            return false;
        }
        let mut changed = false;

        // --- 2-op literal negation fold ---
        //
        // [PushInt k, Neg] → PushInt(-k) (checked; i64::MIN stays
        // runtime — Neg widens to the exact bignum there).  Without it
        // `0**-1` compiles to [0, 1, Neg, Pow] and the fold-error window
        // below never sees [0, -1, Pow].
        {
            let len = self.ops.len();
            let mut i = 0;
            while i + 1 < len {
                if let (OpCode::PushInt(k), OpCode::Neg) = (&self.ops[i], &self.ops[i + 1]) {
                    let k = *k;
                    if let Some(neg) = k.checked_neg() {
                        self.ops[i] = OpCode::PushInt(neg);
                        self.ops[i + 1] = OpCode::Nop;
                        changed = true;
                        i += 2;
                        continue;
                    }
                }
                i += 1;
            }
        }

        // --- 3-op fold-error windows (C16) ---
        //
        // A [PushInt/PushFloat, PushInt/PushFloat, ArithOp] window whose
        // constant evaluation the runtime refuses (1/0, 1%0.0, 0**-1,
        // 3**268435456, negative shifts, float bit-operands, 0/0.0) is
        // replaced with ExprFoldError carrying the two constants: the
        // executor re-raises the exact runtime error at that point in
        // the op stream, and the expr command frame appends with tclsh
        // 9.1's folded-literal keyword `invoked from within` — tclsh
        // plants the same deferred error when its compile-time fold of
        // the constant subtree fails.  Successfully folding windows are
        // left to the value fold below; everything else runs at runtime.
        if len >= 3 {
            let mut i = 0;
            while i + 2 < len {
                let av = match &self.ops[i] {
                    OpCode::PushInt(k) => Some(FoldV::Int(*k)),
                    OpCode::PushFloat(f) => Some(FoldV::Float(*f)),
                    _ => None,
                };
                let bv = match &self.ops[i + 1] {
                    OpCode::PushInt(k) => Some(FoldV::Int(*k)),
                    OpCode::PushFloat(f) => Some(FoldV::Float(*f)),
                    _ => None,
                };
                if let (Some(av), Some(bv)) = (av, bv) {
                    if let Some(opc) = fold_error_char(&self.ops[i + 2], av, bv) {
                        let ia = self.add_const(&av.const_form());
                        let ib = self.add_const(&bv.const_form());
                        self.ops[i] = OpCode::ExprFoldError(opc as u16, ia, ib);
                        self.ops[i + 1] = OpCode::Nop;
                        self.ops[i + 2] = OpCode::Nop;
                        changed = true;
                        i += 3;
                        continue;
                    }
                }
                i += 1;
            }
        }

        // Unary window: [PushFloat f, BitNot] — a float operand of `~`
        // errors at fold (9.1: `~4.0` → cannot use floating-point value
        // "4.0" as operand of "~").  The pending PushFloat stays: the
        // fold error raises before any stack consumer and the unwind
        // discards it.  (Outside the 3-op guard above: `expr {~4.0}` is
        // exactly two ops.)
        {
            let len = self.ops.len();
            let mut i = 0;
            while i + 1 < len {
                if let OpCode::PushFloat(f) = &self.ops[i] {
                    if matches!(self.ops[i + 1], OpCode::BitNot) {
                        let idx = self.add_const(&FoldV::Float(*f).const_form());
                        self.ops[i + 1] = OpCode::ExprFoldError(b'~' as u16, idx, idx);
                        changed = true;
                        i += 2;
                        continue;
                    }
                }
                i += 1;
            }
        }

        // --- 3-op constant folding ---
        //
        // Fold ONLY when the folded result is exactly what runtime
        // evaluation would produce: Tcl widens i64 overflow to bignum,
        // floors `/`/`%` (== trunc only in the a≥0, b>0 domain), errors
        // on negative shift counts, and errors on huge exponents.  When
        // a fold doesn't apply, leave the ops — the executor's shared
        // expr_ops helpers compute the exact semantics.
        if len >= 3 {
            let mut i = 0;
            while i + 2 < len {
                if let (OpCode::PushInt(a), OpCode::PushInt(b)) = (&self.ops[i], &self.ops[i + 1]) {
                    let a = *a;
                    let b = *b;
                    let folded = match &self.ops[i + 2] {
                        OpCode::Add => a.checked_add(b).map(FoldResult::Int),
                        OpCode::Sub => a.checked_sub(b).map(FoldResult::Int),
                        OpCode::Mul => a.checked_mul(b).map(FoldResult::Int),
                        // Floor division == truncating only for a≥0, b>0
                        OpCode::Div if a >= 0 && b > 0 => Some(FoldResult::Int(a / b)),
                        OpCode::Mod if a >= 0 && b > 0 => Some(FoldResult::Int(a % b)),
                        // checked_pow matches runtime exactly (unit cases
                        // included); huge exponents error at runtime.
                        OpCode::Pow if (0..(1 << 28)).contains(&b) => {
                            a.checked_pow(b as u32).map(FoldResult::Int)
                        }
                        OpCode::Eq => Some(FoldResult::Bool(a == b)),
                        OpCode::Ne => Some(FoldResult::Bool(a != b)),
                        OpCode::Lt => Some(FoldResult::Bool(a < b)),
                        OpCode::Gt => Some(FoldResult::Bool(a > b)),
                        OpCode::Le => Some(FoldResult::Bool(a <= b)),
                        OpCode::Ge => Some(FoldResult::Bool(a >= b)),
                        OpCode::BitAnd => Some(FoldResult::Int(a & b)),
                        OpCode::BitOr => Some(FoldResult::Int(a | b)),
                        OpCode::BitXor => Some(FoldResult::Int(a ^ b)),
                        // checked_shl only validates the COUNT (Rust:
                        // shifts are defined wrapping); a positive shift
                        // can still overflow i64, and the runtime widens
                        // to bignum — fold only when the result fits
                        // (expr-24.10: 500000000000000<<28).
                        OpCode::Shl if (0..64).contains(&b) => {
                            let fits = if a >= 0 {
                                b == 0 || a <= (i64::MAX >> b)
                            } else {
                                b == 0 || a >= (i64::MIN >> b)
                            };
                            if fits {
                                Some(FoldResult::Int(a << b))
                            } else {
                                None
                            }
                        }
                        // Arithmetic >> saturates past the width, matching Tcl
                        OpCode::Shr if b >= 64 => Some(FoldResult::Int(if a < 0 { -1 } else { 0 })),
                        OpCode::Shr if b >= 0 => Some(FoldResult::Int(a >> b)),
                        _ => None,
                    };
                    if let Some(result) = folded {
                        match result {
                            FoldResult::Int(n) => self.ops[i] = OpCode::PushInt(n),
                            FoldResult::Bool(true) => self.ops[i] = OpCode::PushTrue,
                            FoldResult::Bool(false) => self.ops[i] = OpCode::PushFalse,
                        }
                        self.ops[i + 1] = OpCode::Nop;
                        self.ops[i + 2] = OpCode::Nop;
                        changed = true;
                        continue;
                    }
                }
                i += 1;
            }
        }

        // --- 2-op patterns ---
        let len = self.ops.len();
        let mut i = 0;
        while i + 1 < len {
            match (&self.ops[i], &self.ops[i + 1]) {
                // StoreVar(x) + Pop → StoreVarPop(x)（宽门：StoreVarPop
                // 保持 u16 融合产物；超宽 idx 保留 StoreVar+Pop 原窗）
                (OpCode::StoreVar(idx), OpCode::Pop) if fits16(*idx) => {
                    let idx = *idx as u16;
                    self.ops[i] = OpCode::StoreVarPop(idx);
                    self.ops[i + 1] = OpCode::Nop;
                    changed = true;
                    i += 2;
                }
                // PushInt(1) before JumpFalse/JumpTrue → PushTrue
                (OpCode::PushInt(1), OpCode::JumpFalse(_) | OpCode::JumpTrue(_)) => {
                    self.ops[i] = OpCode::PushTrue;
                    changed = true;
                    i += 1;
                }
                // PushInt(0) before JumpFalse/JumpTrue → PushFalse
                (OpCode::PushInt(0), OpCode::JumpFalse(_) | OpCode::JumpTrue(_)) => {
                    self.ops[i] = OpCode::PushFalse;
                    changed = true;
                    i += 1;
                }
                // 注意：Not+Not **不消除**——tcl 的 `!` 是数值真值取反
                // （!5=0），`!!5` = !(!5) = 1 ≠ 5（oracle 钉形
                // 2026-12-04）；对 0/1 操作数恒等成立、一般数值不成立。
                _ => {
                    i += 1;
                }
            }
        }

        changed
    }

    /// Remove all `Nop` instructions, adjusting jump targets accordingly.
    fn strip_nops(&mut self) {
        let len = self.ops.len();
        if len == 0 {
            return;
        }

        // Build a mapping: old_index → new_index
        let mut new_index = vec![0u32; len];
        let mut offset = 0u32;
        for (i, idx) in new_index.iter_mut().enumerate() {
            *idx = offset;
            if !matches!(self.ops[i], OpCode::Nop) {
                offset += 1;
            }
        }
        let new_len = offset as usize;
        if new_len == len {
            return; // nothing to strip
        }

        // Remap jump targets
        // Jump targets point to instruction indices — map them through new_index.
        // If a jump target pointed at a Nop, map it to the next real instruction.
        // Build a "forward" table: for any old index, what's the next non-Nop new index?
        let mut forward = vec![new_len as u32; len + 1];
        // Process backwards so forward[i] is the new index of the first non-Nop at or after old i.
        {
            let mut next = new_len as u32;
            for i in (0..len).rev() {
                if !matches!(self.ops[i], OpCode::Nop) {
                    next = new_index[i];
                }
                forward[i] = next;
            }
            forward[len] = new_len as u32;
        }

        for op in self.ops.iter_mut() {
            // The inline foreach's targets bake pre-compaction indices:
            // ForeachNext jumps back to the body, ForeachStart's next/end
            // land on the iteration step and the exit.  Without this remap,
            // ANY nop strip (a constant fold) earlier in the unit shifted
            // the loop's entry by the strip count — latent since the inline
            // foreach landed (proc bodies never folded ahead of a loop; the
            // global-scope inline hit it on day one).
            visit_targets!(op, |t: &mut u32| *t = forward[*t as usize]);
        }

        // Compact ops and line_map
        let mut write = 0;
        for read in 0..len {
            if !matches!(self.ops[read], OpCode::Nop) {
                self.ops[write] = self.ops[read].clone();
                self.line_map[write] = self.line_map[read];
                write += 1;
            }
        }
        self.ops.truncate(new_len);
        self.line_map.truncate(new_len);
    }
}

impl fmt::Display for ByteCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "Instructions:")?;
        for (i, op) in self.ops.iter().enumerate() {
            let line = self.line_at(i);
            writeln!(f, "{:04} L{:<4} {}", i, line, op)?;
        }
        if !self.constants.is_empty() {
            writeln!(f, "--- constants ---")?;
            for (i, c) in self.constants.iter().enumerate() {
                writeln!(f, "  [{}] {:?}", i, c)?;
            }
        }
        if !self.locals.is_empty() {
            writeln!(f, "--- locals ---")?;
            for (i, name) in self.locals.iter().enumerate() {
                writeln!(f, "  [{}] {}", i, name)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn bc(ops: &[OpCode], locals_mode: bool) -> ByteCode {
        let mut c = ByteCode::new();
        for op in ops {
            c.emit(op.clone(), 0);
        }
        c.locals_mode = locals_mode;
        c
    }

    pub(crate) fn parse_ops(data: &str) -> Vec<OpCode> {
        data.lines()
            .map(str::trim)
            .filter(|line| line.as_bytes().first().is_some_and(u8::is_ascii_digit))
            .map(|line| {
                let mut it = line.split_whitespace();
                let idx: opspec::OpIdx = it.next().expect("index").parse().expect("idx");
                let mut fields = [0u64; 5];
                for slot in &mut fields {
                    *slot = it.next().expect("field").parse().expect("field");
                }
                assert!(it.next().is_none(), "extra census field");
                opspec::compose(idx, &fields).expect("census op composes")
            })
            .collect()
    }

    fn seqs() -> Vec<Vec<OpCode>> {
        include_str!("data/bytecode_sequences.txt")
            .split("\n\n")
            .map(parse_ops)
            .collect()
    }

    fn peep(ops: &[OpCode], locals: bool) -> Vec<OpCode> {
        let mut code = bc(ops, locals);
        code.peephole();
        code.ops().to_vec()
    }

    #[test]
    fn peephole_and_unfused_windows() {
        let s = seqs();
        assert_eq!(peep(&s[0], true), s[1]);
        let ops = peep(&s[2], true);
        assert!(ops.iter().any(|o| matches!(o, OpCode::LappendLocal(_))));
        assert!(ops.iter().any(|o| matches!(o, OpCode::Pop)));
        let mut code = bc(&s[3], false);
        code.peephole();
        assert_eq!(code.ops(), s[4].as_slice());
        let back = code.unfused();
        assert!(!back.has_fused_ops() && back.ops() == s[5].as_slice());
        let mut again = back;
        again.peephole();
        assert_eq!(again.ops(), code.ops());
        let mut code = bc(&s[6], true);
        code.peephole();
        assert_eq!(code.ops(), s[7].as_slice());
        assert!(!code.unfused().has_fused_ops());
    }

    #[test]
    fn unfused_covers_every_family() {
        let mut code = bc(&parse_ops(include_str!("data/bytecode_census.txt")), false);
        code.emit(OpCode::Return, 0);
        assert!(code.has_fused_ops());
        let back = code.unfused();
        assert!(!back.has_fused_ops());
        assert_eq!(back.ops().last(), Some(&OpCode::Return));
    }

    #[test]
    fn strip_remaps_fused_targets() {
        let s = seqs();
        let mut code = bc(&s[8], true);
        code.peephole();
        let target = code
            .ops()
            .iter()
            .find_map(|o| match o {
                OpCode::CmpSlotSlotJumpFalse(_, _, _, t) => Some(*t),
                _ => None,
            })
            .expect("fused branch present");
        assert_eq!(target as usize, code.ops().len() - 1);
    }
}

#[test]
fn unfused_expansion_golden() {
    let census = tests::parse_ops(include_str!("data/bytecode_census.txt"));
    let golden: Vec<&str> = include_str!("data/unfused_expansion_golden.txt")
        .lines()
        .collect();
    let mut lines: Vec<String> = Vec::new();
    for op in census {
        let mut c = ByteCode::new();
        c.emit(op.clone(), 0);
        lines.push(format!("FUSED|{}|{}", c.has_fused_ops(), op));
        let u = c.unfused();
        for (i, uo) in u.ops().iter().enumerate() {
            lines.push(format!("  EXP|{}|{}", i, uo));
        }
    }
    assert_eq!(lines.len(), golden.len(), "golden line count drifted");
    for (got, want) in lines.iter().zip(&golden) {
        assert_eq!(got, want, "unfused expansion drifted");
    }
}
