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

/// Inverse of [`cmp_cc_of`] — the comparison op for a `cc` value (cc is
/// compiler-generated, 0..=5; anything else degrades to `Ne`, whose only
/// reachable source is corruption the validator would have rejected).
#[allow(dead_code)]
fn cmp_op_of(cc: u8) -> OpCode {
    match cc {
        0 => OpCode::Lt,
        1 => OpCode::Gt,
        2 => OpCode::Le,
        3 => OpCode::Ge,
        4 => OpCode::Eq,
        _ => OpCode::Ne,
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
            OpCode::ForeachStart { next: n, end: e, .. } => {
                *n = next;
                *e = end;
            }
            _ => panic!("patch_foreach_start on non-ForeachStart instruction at {}", idx),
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
        // Iterate: fold → strip nops → fold again (for chained constant
        // expressions).
        for _ in 0..8 {
            let changed = self.peephole_pass() | self.fuse_pairs();
            self.strip_nops();
            if !changed {
                break;
            }
        }
    }

    /// F4 诊断模式的不融合形状：常量折叠与 nop 清理照跑（语义中性），
    /// 只跳过 producer/consumer 超指令融合——诊断面要看规范窗口序列，
    /// 而不是 fused→unfused 的**展开**产物（后者与编译期不融合在
    /// BeginCmd 站点结构上不同形，sweep p47 族实证 errorInfo 帧面有
    /// 分歧——展开路径不是本诊断位的载体）。
    pub fn peephole_no_fuse(&mut self) {
        for _ in 0..8 {
            let changed = self.peephole_pass();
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
        // the consumed op's semantics *into the head* (the fused executor
        // helper normalizes both entries, so entry at the tail is
        // equivalent).  Targets that pointed at the consumed op must
        // follow it to the head — `strip_nops`' forward map would land
        // them *past* the fused op (the op after it).  The retarget is
        // step-charge faithful: for every just-before continue the
        // comparison `cont < pc` keeps its verdict (the head index is
        // exactly the consumed op's index minus one, and both sides shift
        // with the same compaction).
        // Retarget map: consumed window tail index → fused head index.
        // A HashMap, not a Vec of pairs: the apply pass below matches
        // every target-carrying op against it, and both sides grow with
        // the unit — a Vec made the apply pass O(targets x retargets)
        // (4.7% of a 5000-loop unit's compile; quadratic form). `from`
        // values are distinct per round (one fusion per consumed index,
        // `i` advances past each window), so map lookup ≡ the old
        // single-pass sequential match.
        // Flat O(1) retarget table indexed by source PC (u32::MAX = unmapped),
        // allocated lazily on the first retargeting fusion (zero hashing / SipHash).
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
            // Window tails must not be jump targets.
            let tail_free = |w: usize| (1..w).all(|k| i + k < len && !targets[i + k]);
            let fused: Option<(OpCode, usize)> = match (&self.ops[i], &self.ops[i + 1]) {
                // ── fused comparison branches ───────────────────────────
                (OpCode::CmpSlotSlot(a, b, cc), OpCode::JumpTrue(t)) if !targets[i + 1] => {
                    Some((OpCode::CmpSlotSlotJumpTrue(*a, *b, *cc, *t), 2))
                }
                (OpCode::CmpSlotSlot(a, b, cc), OpCode::JumpFalse(t)) if !targets[i + 1] => {
                    Some((OpCode::CmpSlotSlotJumpFalse(*a, *b, *cc, *t), 2))
                }
                (OpCode::CmpSlotImm(a, k, cc), OpCode::JumpTrue(t)) if !targets[i + 1] => {
                    Some((OpCode::CmpSlotImmJumpTrue(*a, *k, *cc, *t), 2))
                }
                (OpCode::CmpSlotImm(a, k, cc), OpCode::JumpFalse(t)) if !targets[i + 1] => {
                    Some((OpCode::CmpSlotImmJumpFalse(*a, *k, *cc, *t), 2))
                }
                (OpCode::CmpVarVar(a, b, cc), OpCode::JumpTrue(t)) if !targets[i + 1] => {
                    Some((OpCode::CmpVarVarJumpTrue(*a, *b, *cc, *t), 2))
                }
                (OpCode::CmpVarVar(a, b, cc), OpCode::JumpFalse(t)) if !targets[i + 1] => {
                    Some((OpCode::CmpVarVarJumpFalse(*a, *b, *cc, *t), 2))
                }
                (OpCode::CmpVarImm(a, k, cc), OpCode::JumpTrue(t)) if !targets[i + 1] => {
                    Some((OpCode::CmpVarImmJumpTrue(*a, *k, *cc, *t), 2))
                }
                (OpCode::CmpVarImm(a, k, cc), OpCode::JumpFalse(t)) if !targets[i + 1] => {
                    Some((OpCode::CmpVarImmJumpFalse(*a, *k, *cc, *t), 2))
                }
                // ── name-keyed superinstructions ────────────────────────
                (OpCode::LoadVar(a), OpCode::PushInt(k))
                    if tail_free(3) && fits16(*a) =>
                {
                    match self.ops[i + 2].clone() {
                        OpCode::Add => Some((OpCode::AddVarImm(*a as u16, *k), 3)),
                        op => cmp_cc_of(&op)
                            .map(|cc| (OpCode::CmpVarImm(*a as u16, *k, cc), 3)),
                    }
                }
                (OpCode::PushInt(k), OpCode::LoadVar(b))
                    if tail_free(3) && fits16(*b) =>
                {
                    cmp_cc_of(&self.ops[i + 2])
                        .map(|cc| (OpCode::CmpVarImm(*b as u16, *k, cmp_cc_mirror(cc)), 3))
                }
                (OpCode::LoadVar(a), OpCode::LoadVar(b))
                    if tail_free(3) && fits16(*a) && fits16(*b) =>
                {
                    match self.ops[i + 2].clone() {
                        OpCode::Add => Some((OpCode::AddVarVar(*a as u16, *b as u16), 3)),
                        op => cmp_cc_of(&op)
                            .map(|cc| (OpCode::CmpVarVar(*a as u16, *b as u16, cc), 3)),
                    }
                }
                // ── name-keyed lappend statement ────────────────────────
                (OpCode::LoadVar(s), OpCode::LappendVar(d))
                    if tail_free(3) && fits16(*s) && fits16(*d) =>
                {
                    match self.ops[i + 2] {
                        OpCode::Pop => Some((OpCode::LappendVarVar(*s as u16, *d as u16), 3)),
                        _ => None,
                    }
                }
                // ── slot lappend statement ──────────────────────────────
                (OpCode::LoadLocal(s), OpCode::LappendLocal(d))
                    if tail_free(3) && fits16(*s) && fits16(*d) =>
                {
                    match self.ops[i + 2] {
                        OpCode::Pop => {
                            Some((OpCode::LappendSlotSlot(*s as u16, *d as u16), 3))
                        }
                        _ => None,
                    }
                }
                // ── dead pushes (a pushed-and-discarded literal) ────────
                // `[Push*, Pop]`: the value is never observed (Tcl has no
                // way to see a discarded result; the push itself has no
                // side effect beyond the stack word, and the pop's drop is
                // the inverse).  The empty/constant body shape of every
                // `for`/`if`-arm emits it.
                (OpCode::PushEmpty, OpCode::Pop)
                | (OpCode::PushTrue, OpCode::Pop)
                | (OpCode::PushFalse, OpCode::Pop)
                | (OpCode::PushInt(_), OpCode::Pop)
                | (OpCode::PushFloat(_), OpCode::Pop)
                | (OpCode::PushConst(_), OpCode::Pop)
                | (OpCode::PushConstWide(_), OpCode::Pop)
                    if !targets[i + 1] =>
                {
                    Some((OpCode::Nop, 2))
                }
                // ── meta-op pairs (site/region bookkeeping) ──────────────
                (OpCode::BeginCmd(site), OpCode::SubMark) if !targets[i + 1] => {
                    Some((OpCode::BeginCmdSubMark(*site), 2))
                }
                (OpCode::ExprMark, OpCode::BeginCmd(site)) if !targets[i + 1] => {
                    Some((OpCode::ExprMarkBeginCmd(*site), 2))
                }
                (OpCode::BeginCmd(site), OpCode::PushConst(idx)) if !targets[i + 1] => {
                    Some((OpCode::BeginCmdPushConst(*site, *idx), 2))
                }
                (OpCode::SubEnd, OpCode::StoreLocalPop(slot)) if !targets[i + 1] => {
                    Some((OpCode::SubEndStoreLocalPop(*slot), 2))
                }
                (OpCode::SubEnd, OpCode::StoreVarPop(idx)) if !targets[i + 1] => {
                    Some((OpCode::SubEndStoreVarPop(*idx), 2))
                }
                (OpCode::SubEnd, OpCode::Return) if !targets[i + 1] => {
                    Some((OpCode::SubEndReturn, 2))
                }
                // ── fib-family windows (arg brackets, sub exprs) ────────
                (OpCode::PushConst(idx), OpCode::SubMark) if !targets[i + 1] => {
                    Some((OpCode::PushConstSubMark(*idx), 2))
                }
                (OpCode::SubMark, OpCode::BeginCmd(site)) if !targets[i + 1] => {
                    Some((OpCode::SubMarkBeginCmd(*site), 2))
                }
                (OpCode::ExprMarkBeginCmd(site), OpCode::PushConst(idx))
                    if !targets[i + 1] =>
                {
                    Some((OpCode::ExprMarkBeginPushConst(*site, *idx), 2))
                }
                (OpCode::LoadLocal(a), OpCode::PushInt(k))
                    if tail_free(3) && fits16(*a) =>
                {
                    match self.ops[i + 2] {
                        OpCode::Sub => Some((OpCode::SubSlotImm(*a as u16, *k), 3)),
                        _ => None,
                    }
                }
                (OpCode::LoadLocal(a), OpCode::LoadLocal(b))
                    if tail_free(3) && fits16(*a) && fits16(*b) =>
                {
                    match self.ops[i + 2] {
                        OpCode::Sub => Some((OpCode::SubSlotSlot(*a as u16, *b as u16), 3)),
                        _ => None,
                    }
                }
                (OpCode::SubEnd, OpCode::DynCall { argc })
                    if !targets[i + 1] && fits16(*argc) =>
                {
                    Some((OpCode::SubEndDynCall(*argc as u16), 2))
                }
                (OpCode::SubEnd, OpCode::Call { cmd_id, argc })
                    if !targets[i + 1] && fits16(*argc) =>
                {
                    Some((OpCode::SubEndCall { cmd_id: *cmd_id, argc: *argc as u16 }, 2))
                }
                (OpCode::SubEnd, OpCode::Add) if !targets[i + 1] => {
                    Some((OpCode::SubEndAdd, 2))
                }
                // ── incr statement window (`incr var [script]`) ─────────
                (OpCode::SubEnd, OpCode::IncrVarStack(idx))
                    if !targets[i + 1] && fits16(*idx) =>
                {
                    Some((OpCode::SubEndIncrVarStack(*idx as u16), 2))
                }
                (OpCode::SubEnd, OpCode::IncrLocalStack(slot))
                    if !targets[i + 1] && fits16(*slot) =>
                {
                    Some((OpCode::SubEndIncrLocalStack(*slot as u16), 2))
                }
                // ── statement windows (4-op) ────────────────────────────
                (
                    OpCode::BeginCmdSubMark(s1),
                    OpCode::BeginCmd(s2),
                ) if tail_free(4) => match (&self.ops[i + 2], &self.ops[i + 3]) {
                    (
                        OpCode::AddSlotSlot(a, b),
                        OpCode::SubEndStoreLocalPop(d),
                    ) => Some((
                        OpCode::SlotSetAddSS {
                            set_site: *s1,
                            expr_site: *s2,
                            a: *a,
                            b: *b,
                            dst: *d,
                        },
                        4,
                    )),
                    (OpCode::AddVarVar(a, b), OpCode::SubEndStoreVarPop(d)) => Some((
                        OpCode::VarSetAddVV {
                            set_site: *s1,
                            expr_site: *s2,
                            a: *a,
                            b: *b,
                            dst: *d,
                        },
                        4,
                    )),
                    _ => None,
                },
                // ── loop-control meta pairs ─────────────────────────────
                // Trampoline tabs: the jump's target is the mark itself.
                // The fused op normalizes the region stack to the loop
                // frame's entry depth (the fused executor helper), so a
                // `continue` landing on the same (consumed) instruction
                // arrives with the same state either way — no target guard
                // is needed here, unlike the value-window fusions.
                // The whole `for` next-script tail in one op (the common
                // `incr` shape; `k` must fit i32).
                (OpCode::SwapToNextMark, OpCode::BeginCmdIncrLocalPop(site, x, k))
                    if tail_free(3) =>
                {
                    match &self.ops[i + 2] {
                        OpCode::Jump(t) => i32::try_from(*k)
                            .ok()
                            .map(|k32| (OpCode::ForNextIncrLocal(*site, *x, k32, *t), 3)),
                        _ => None,
                    }
                }
                (OpCode::SwapToNextMark, OpCode::BeginCmdIncrVarPop(site, x, k))
                    if tail_free(3) =>
                {
                    match &self.ops[i + 2] {
                        OpCode::Jump(t) => i32::try_from(*k)
                            .ok()
                            .map(|k32| (OpCode::ForNextIncrVar(*site, *x, k32, *t), 3)),
                        _ => None,
                    }
                }
                (OpCode::Jump(t), OpCode::NextMark) if *t as usize == i + 1 => {
                    set_retarget((i + 1) as u32, i as u32);
                    Some((OpCode::SwapToNextMark, 2))
                }
                // The body-mark folding requires the body entry to be a
                // BODY_MARK (the inlined foreach shape): the fused op owns
                // the per-iteration region open and the target skips the
                // mark (first-iteration entry still runs it, via
                // ForeachStart's fall-through); foreign shapes keep the
                // plain pair.
                (OpCode::Jump(t), OpCode::ForeachNext { info, body })
                    if *t as usize == i + 1
                        && matches!(
                            self.ops.get(*body as usize),
                            Some(OpCode::BodyMark | OpCode::BodyMarkFramed)
                        ) =>
                {
                    set_retarget((i + 1) as u32, i as u32);
                    Some((OpCode::ForeachNextClose(*info, *body + 1), 2))
                }
                (OpCode::NextMark, OpCode::BeginCmd(site)) if !targets[i + 1] => {
                    Some((OpCode::NextMarkBeginCmd(*site), 2))
                }
                (OpCode::BeginCmd(site), OpCode::IncrLocalPop(x, k)) if !targets[i + 1] => {
                    Some((OpCode::BeginCmdIncrLocalPop(*site, *x, *k), 2))
                }
                (OpCode::BeginCmd(site), OpCode::IncrVarPop(x, k)) if !targets[i + 1] => {
                    Some((OpCode::BeginCmdIncrVarPop(*site, *x, *k), 2))
                }
                // ── statement-result discards ───────────────────────────
                (OpCode::IncrVar(x, k), OpCode::Pop)
                    if !targets[i + 1] && fits16(*x) =>
                {
                    Some((OpCode::IncrVarPop(*x as u16, *k), 2))
                }
                (OpCode::IncrLocal(x, k), OpCode::Pop)
                    if !targets[i + 1] && fits16(*x) =>
                {
                    Some((OpCode::IncrLocalPop(*x as u16, *k), 2))
                }
                (OpCode::StoreLocal(x), OpCode::Pop)
                    if !targets[i + 1] && fits16(*x) =>
                {
                    Some((OpCode::StoreLocalPop(*x as u16), 2))
                }
                _ => None,
            };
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
                match op {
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
                    // Same obligation as above: every target-carrying op
                    // must ride the retarget pass (Round T's lesson —
                    // unreachable under today's compiler shapes, closed
                    // by invariant rather than by reachability).
                    | OpCode::ForNextIncrLocal(_, _, _, t)
                    | OpCode::ForNextIncrVar(_, _, _, t) => {
                        remap(t);
                    }
                    OpCode::LoopEnter { cont, brk } => {
                        remap(cont);
                        remap(brk);
                    }
                    // X13/for-6.17：LoopCond 的 start/end 是条件域边界
                    //（back-jump 与 JumpFalse 的落点）——与 cont/brk 同
                    // 待遇 rides 重映射（peephole 移位后 pc 范围判定才
                    // 对得上——leaktest3/f19 域误路由根因）。
                    OpCode::LoopCond { start, end } => {
                        remap(start);
                        remap(end);
                    }
                    OpCode::ForeachStart { next, end, .. } => {
                        remap(next);
                        remap(end);
                    }
                    OpCode::ForeachNext { body, .. } => {
                        remap(body);
                    }
                    OpCode::ForeachNextClose(_, body) => {
                        remap(body);
                    }
                    _ => {}
                }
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
        let mut mark = |t: u32| {
            if (t as usize) < targets.len() {
                targets[t as usize] = true;
            }
        };
        for op in &self.ops {
            match op {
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
                | OpCode::CmpVarImmJumpFalse(_, _, _, t) => mark(*t),
                OpCode::LoopEnter { cont, brk } => {
                    mark(*cont);
                    mark(*brk);
                }
                OpCode::LoopCond { start, end } => {
                    mark(*start);
                    mark(*end);
                }
                OpCode::ForeachStart { next, end, .. } => {
                    mark(*next);
                    mark(*end);
                }
                OpCode::ForeachNext { body, .. } => mark(*body),
                OpCode::ForeachNextClose(_, body) => mark(*body),
                OpCode::ForNextIncrLocal(_, _, _, t) | OpCode::ForNextIncrVar(_, _, _, t) => {
                    mark(*t)
                }
                _ => {}
            }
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
                                cc_of(op).map(|cc| OpCode::CmpSlotSlot(*a as u16, *b as u16, cc))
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
                            cc_of(op)
                                .map(|cc| OpCode::CmpSlotImm(*b as u16, *k, mirror(cc)))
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
                        OpCode::Eq  => Some(FoldResult::Bool(a == b)),
                        OpCode::Ne  => Some(FoldResult::Bool(a != b)),
                        OpCode::Lt  => Some(FoldResult::Bool(a < b)),
                        OpCode::Gt  => Some(FoldResult::Bool(a > b)),
                        OpCode::Le  => Some(FoldResult::Bool(a <= b)),
                        OpCode::Ge  => Some(FoldResult::Bool(a >= b)),
                        OpCode::BitAnd => Some(FoldResult::Int(a & b)),
                        OpCode::BitOr  => Some(FoldResult::Int(a | b)),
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
                            if fits { Some(FoldResult::Int(a << b)) } else { None }
                        }
                        // Arithmetic >> saturates past the width, matching Tcl
                        OpCode::Shr if b >= 64 => {
                            Some(FoldResult::Int(if a < 0 { -1 } else { 0 }))
                        }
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
            match op {
                OpCode::Jump(t) => *t = forward[*t as usize],
                OpCode::JumpTrue(t) => *t = forward[*t as usize],
                OpCode::JumpFalse(t) => *t = forward[*t as usize],
                OpCode::CmpSlotSlotJumpTrue(_, _, _, t)
                | OpCode::CmpSlotSlotJumpFalse(_, _, _, t)
                | OpCode::CmpSlotImmJumpTrue(_, _, _, t)
                | OpCode::CmpSlotImmJumpFalse(_, _, _, t)
                | OpCode::CmpVarVarJumpTrue(_, _, _, t)
                | OpCode::CmpVarVarJumpFalse(_, _, _, t)
                | OpCode::CmpVarImmJumpTrue(_, _, _, t)
                | OpCode::CmpVarImmJumpFalse(_, _, _, t) => *t = forward[*t as usize],
                OpCode::LoopEnter { cont, brk } => {
                    *cont = forward[*cont as usize];
                    *brk = forward[*brk as usize];
                }
                OpCode::LoopCond { start, end } => {
                    *start = forward[*start as usize];
                    *end = forward[*end as usize];
                }
                OpCode::CatchStart(t) => *t = forward[*t as usize],
                // The inline foreach's targets bake pre-compaction
                // indices: ForeachNext jumps back to the body,
                // ForeachStart's next/end land on the iteration step and
                // the exit.  Without this remap, ANY nop strip (a
                // constant fold) earlier in the unit shifted the loop's
                // entry by the strip count — latent since the inline
                // foreach landed (proc bodies never folded ahead of a
                // loop; the global-scope inline hit it on day one).
                OpCode::ForeachStart { next, end, .. } => {
                    *next = forward[*next as usize];
                    *end = forward[*end as usize];
                }
                OpCode::ForeachNext { body, .. } => {
                    *body = forward[*body as usize];
                }
                OpCode::ForeachNextClose(_, body) => {
                    *body = forward[*body as usize];
                }
                OpCode::ForNextIncrLocal(_, _, _, t) | OpCode::ForNextIncrVar(_, _, _, t) => {
                    *t = forward[*t as usize];
                }
                _ => {}
            }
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
mod tests {
    use super::*;

    fn bc(ops: &[OpCode], locals_mode: bool) -> ByteCode {
        let mut c = ByteCode::new();
        for op in ops {
            c.emit(op.clone(), 0);
        }
        c.locals_mode = locals_mode;
        c
    }

    /// The producer/consumer windows collapse to one op each, and the
    /// `strip_nops` compaction leaves no residue.
    #[test]
    fn fuses_slot_pair_windows() {
        let mut code = bc(
            &[
                OpCode::CmpSlotSlot(1, 2, 0),
                OpCode::JumpFalse(8),
                OpCode::Nop,
                OpCode::LoadLocal(1),
                OpCode::LappendLocal(2),
                OpCode::Pop,
                OpCode::IncrLocal(3, 1),
                OpCode::Pop,
                OpCode::StoreLocal(4),
                OpCode::Pop,
                OpCode::Return,
            ],
            true,
        );
        code.peephole();
        assert_eq!(
            code.ops(),
            &[
                OpCode::CmpSlotSlotJumpFalse(1, 2, 0, 3),
                OpCode::LappendSlotSlot(1, 2),
                OpCode::IncrLocalPop(3, 1),
                OpCode::StoreLocalPop(4),
                OpCode::Return,
            ]
        );
    }

    /// A jump targeting the consumer inside the window refuses the
    /// fusion: the fused op replaces the whole window, and an entry
    /// point on the consumer would lose its producer.
    #[test]
    fn refuses_fusion_when_target_inside_window() {
        let mut code = bc(
            &[
                OpCode::JumpTrue(2),
                OpCode::LoadLocal(1),
                OpCode::LappendLocal(2),
                OpCode::Pop,
                OpCode::Return,
            ],
            true,
        );
        code.peephole();
        assert!(code
            .ops()
            .iter()
            .any(|o| matches!(o, OpCode::LappendLocal(_))));
        assert!(code.ops().iter().any(|o| matches!(o, OpCode::Pop)));
    }

    /// Name-keyed (eval-level) windows fuse too — the chain
    /// `[LoadVar, PushInt, Lt, JumpFalse]` becomes one op over two rounds
    /// of the driver.  The op-set delta this creates for the JIT's accept
    /// set is chronicled in `docs/JIT-OPCODE-DELTA.md`.
    #[test]
    fn fuses_name_keyed_windows() {
        let mut code = bc(
            &[
                OpCode::LoadVar(1),
                OpCode::PushInt(200000),
                OpCode::Lt,
                OpCode::JumpFalse(5),
                OpCode::Nop,
                OpCode::Return,
            ],
            false,
        );
        code.peephole();
        assert_eq!(
            code.ops(),
            &[
                OpCode::CmpVarImmJumpFalse(1, 200000, 0, 1),
                OpCode::Return,
            ]
        );
    }

    /// `unfused()` is the exact inverse of the fusions — expansion
    /// re-creates the canonical windows, jump targets included — and
    /// re-fusing the result yields the identical unit (round trip).  The
    /// JIT/`rtcl-vm` boundary relies on this to keep its accepted set
    /// untouched (see `docs/JIT-OPCODE-DELTA.md`).
    #[test]
    fn unfused_expands_windows() {
        let mut code = bc(
            &[
                OpCode::LoadVar(1),
                OpCode::PushInt(200000),
                OpCode::Lt,
                OpCode::JumpFalse(5),
                OpCode::Nop,
                OpCode::Return,
            ],
            false,
        );
        code.peephole();
        assert_eq!(code.ops()[0], OpCode::CmpVarImmJumpFalse(1, 200000, 0, 1));
        let back = code.unfused();
        assert!(!back.has_fused_ops());
        assert_eq!(
            back.ops(),
            &[
                OpCode::LoadVar(1),
                OpCode::PushInt(200000),
                OpCode::Lt,
                OpCode::JumpFalse(4),
                OpCode::Return,
            ]
        );
        let mut again = back;
        again.peephole();
        assert_eq!(again.ops(), code.ops());
    }

    /// The for-tail window REALLY fires from the canonical pre-fusion
    /// sequence (trampoline jump → next-region mark → begin/incr/pop →
    /// backedge): `[Jump(i+1), NextMark, BeginCmd, IncrLocalPop, Jump]`
    /// collapses through both passes to the single fused op.  Guards
    /// against the window silently dying to a future peephole change —
    /// unlike the compiler-side OR-pattern asserts, this one is exact.
    /// The expansion is canonical (no fused ops); note it does NOT
    /// round-trip to the same fused op — the retired trampoline expands
    /// to a `Nop`, so re-fusing yields a different, equivalent form (see
    /// `unfused`'s doc).
    #[test]
    fn fuses_for_tail_window() {
        let mut code = bc(
            &[
                OpCode::Jump(1),
                OpCode::NextMark,
                OpCode::BeginCmd(1),
                OpCode::IncrLocalPop(0, 1),
                OpCode::Jump(0),
            ],
            true,
        );
        code.peephole();
        assert_eq!(code.ops(), &[OpCode::ForNextIncrLocal(1, 0, 1, 0)]);
        let back = code.unfused();
        assert!(!back.has_fused_ops());
    }

    /// Every fused/superinstruction family expands — `unfused()` leaves no
    /// op outside the pre-fusion set (the JIT/`rtcl-vm` boundary contract).
    #[test]
    fn unfused_covers_every_family() {
        let code = bc(
            &[
                OpCode::CmpSlotSlotJumpTrue(1, 2, 0, 12),
                OpCode::CmpSlotSlotJumpFalse(1, 2, 0, 12),
                OpCode::CmpSlotImmJumpTrue(1, 9, 0, 12),
                OpCode::CmpSlotImmJumpFalse(1, 9, 0, 12),
                OpCode::CmpVarVarJumpTrue(1, 2, 0, 12),
                OpCode::CmpVarVarJumpFalse(1, 2, 0, 12),
                OpCode::CmpVarImmJumpTrue(1, 9, 0, 12),
                OpCode::CmpVarImmJumpFalse(1, 9, 0, 12),
                OpCode::LappendSlotSlot(1, 2),
                OpCode::LappendVarVar(1, 2),
                OpCode::IncrLocalPop(1, 1),
                OpCode::IncrVarPop(1, 1),
                OpCode::StoreLocalPop(1),
                OpCode::CmpVarImm(1, 9, 0),
                OpCode::CmpVarVar(1, 2, 0),
                OpCode::AddVarImm(1, 9),
                OpCode::AddVarVar(1, 2),
                OpCode::BeginCmdSubMark(1),
                OpCode::ExprMarkBeginCmd(1),
                OpCode::BeginCmdPushConst(1, 2),
                OpCode::SubEndStoreLocalPop(1),
                OpCode::SubEndStoreVarPop(1),
                OpCode::SubEndReturn,
                OpCode::SwapToNextMark,
                OpCode::ForNextIncrLocal(1, 2, 1, 3),
                OpCode::ForNextIncrVar(1, 2, 1, 3),
                OpCode::NextMarkBeginCmd(1),
                OpCode::BeginCmdIncrLocalPop(1, 2, 1),
                OpCode::BeginCmdIncrVarPop(1, 2, 1),
                OpCode::ForeachNextClose(1, 2),
                OpCode::SlotSetAddSS { set_site: 1, expr_site: 2, a: 3, b: 4, dst: 5 },
                OpCode::VarSetAddVV { set_site: 1, expr_site: 2, a: 3, b: 4, dst: 5 },
                OpCode::PushConstSubMark(1),
                OpCode::SubMarkBeginCmd(1),
                OpCode::ExprMarkBeginPushConst(1, 2),
                OpCode::SubSlotImm(1, 2),
                OpCode::SubSlotSlot(1, 2),
                OpCode::SubEndDynCall(2),
                OpCode::SubEndCall { cmd_id: 1, argc: 2 },
                OpCode::SubEndAdd,
                OpCode::SubEndIncrVarStack(2),
                OpCode::SubEndIncrLocalStack(3),
                OpCode::Return,
            ],
            false,
        );
        assert!(code.has_fused_ops());
        let back = code.unfused();
        assert!(!back.has_fused_ops());
        assert_eq!(back.ops().last(), Some(&OpCode::Return));
    }

    /// `strip_nops` remaps the fused op's own jump target like the
    /// dispatched jump ops' (a compaction ahead of the window must not
    /// shift the branch landing).
    #[test]
    fn strip_remaps_fused_targets() {
        let mut code = bc(
            &[
                OpCode::Nop,
                OpCode::CmpSlotSlot(1, 2, 0),
                OpCode::JumpFalse(4),
                OpCode::Nop,
                OpCode::Return,
            ],
            true,
        );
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

    /// D2 第一步：`unfused()`（表驱动展开）逐 op 金样——pre-table 实现
    /// 的 fused 判定与展开序列（含展开后目标重定位），census 全 141 变
    /// 体捕获于 D2 基线。任何漂移都是展开语义回归。
    #[test]
    fn unfused_expansion_golden() {
        let census: Vec<OpCode> = vec![
            OpCode::PushConst(7),
            OpCode::PushConstWide(70001),
            OpCode::PushEmpty,
            OpCode::PushInt(-5),
            OpCode::PushFloat(1.5),
            OpCode::PushTrue,
            OpCode::PushFalse,
            OpCode::Pop,
            OpCode::Dup,
            OpCode::LoadVar(11),
            OpCode::StoreVar(12),
            OpCode::StoreVarPop(13),
            OpCode::LoadLocal(14),
            OpCode::StoreLocal(15),
            OpCode::StoreLocalPop(16),
            OpCode::LoadArrayElem(17),
            OpCode::StoreArrayElem(18),
            OpCode::IncrVar(19, -20),
            OpCode::IncrVarPop(21, 22),
            OpCode::IncrLocal(23, -24),
            OpCode::IncrLocalPop(25, 26),
            OpCode::AppendVar(27),
            OpCode::UnsetVar(28),
            OpCode::VarExists(29),
            OpCode::PushFrame(30),
            OpCode::PopFrame,
            OpCode::UpVar { level: 31, src: 32, dst: 33 },
            OpCode::Global(34),
            OpCode::Jump(35),
            OpCode::JumpTrue(36),
            OpCode::JumpFalse(37),
            OpCode::LoopEnter { cont: 38, brk: 39 },
            OpCode::LoopExit,
            OpCode::ForeachStart { info: 40, next: 41, end: 42 },
            OpCode::ForeachNext { info: 43, body: 44 },
            OpCode::ForeachCollect,
            OpCode::ForeachEnd,
            OpCode::Break,
            OpCode::Continue,
            OpCode::Return,
            OpCode::ReturnCode(45),
            OpCode::Exit(3),
            OpCode::Add,
            OpCode::Sub,
            OpCode::LappendLocal(46),
            OpCode::LappendVar(47),
            OpCode::LappendVarVar(48, 49),
            OpCode::LappendSlotSlot(50, 51),
            OpCode::BodyMarkFramed,
            OpCode::AddSlotSlot(52, 53),
            OpCode::AddSlotImm(54, -55),
            OpCode::CmpSlotSlot(56, 57, 2),
            OpCode::CmpSlotImm(58, -59, 4),
            OpCode::AddVarVar(60, 61),
            OpCode::AddVarImm(62, -63),
            OpCode::CmpVarVar(64, 65, 1),
            OpCode::CmpVarImm(66, -67, 5),
            OpCode::CmpSlotSlotJumpTrue(68, 69, 3, 70),
            OpCode::CmpSlotSlotJumpFalse(71, 72, 0, 73),
            OpCode::CmpSlotImmJumpTrue(74, -75, 2, 76),
            OpCode::CmpSlotImmJumpFalse(77, -78, 4, 79),
            OpCode::CmpVarVarJumpTrue(80, 81, 1, 82),
            OpCode::CmpVarVarJumpFalse(83, 84, 5, 85),
            OpCode::CmpVarImmJumpTrue(86, -87, 0, 88),
            OpCode::CmpVarImmJumpFalse(89, -90, 3, 91),
            OpCode::Mul,
            OpCode::Div,
            OpCode::Mod,
            OpCode::Pow,
            OpCode::Neg,
            OpCode::Eq,
            OpCode::Ne,
            OpCode::Lt,
            OpCode::Gt,
            OpCode::Le,
            OpCode::Ge,
            OpCode::StrEq,
            OpCode::StrNe,
            OpCode::And,
            OpCode::Or,
            OpCode::Not,
            OpCode::BitAnd,
            OpCode::BitOr,
            OpCode::BitXor,
            OpCode::BitNot,
            OpCode::Shl,
            OpCode::Shr,
            OpCode::Concat(92),
            OpCode::MakeList(93),
            OpCode::ListAppend,
            OpCode::ListIndex,
            OpCode::ListLength,
            OpCode::StrLen,
            OpCode::StrIndex,
            OpCode::ExpandList,
            OpCode::ExpandMark,
            OpCode::Call { cmd_id: 94, argc: 95 },
            OpCode::CallExpand { cmd_id: 96, argc: 97 },
            OpCode::DynCall { argc: 98 },
            OpCode::DynCallExpand { argc: 99 },
            OpCode::CallProc { proc_id: 100, argc: 101 },
            OpCode::TailCallProc { proc_id: 102, argc: 103 },
            OpCode::EvalScript,
            OpCode::EvalExpr,
            OpCode::CatchStart(104),
            OpCode::CatchEnd,
            OpCode::Line(105),
            OpCode::BeginCmd(106),
            OpCode::BeginCmdSubMark(107),
            OpCode::ExprMarkBeginCmd(108),
            OpCode::BeginCmdPushConst(109, 110),
            OpCode::SubEndStoreLocalPop(111),
            OpCode::SubEndStoreVarPop(112),
            OpCode::SubEndReturn,
            OpCode::SwapToNextMark,
            OpCode::NextMarkBeginCmd(113),
            OpCode::BeginCmdIncrLocalPop(114, 115, -116),
            OpCode::BeginCmdIncrVarPop(117, 118, -119),
            OpCode::ForNextIncrLocal(120, 121, -122, 123),
            OpCode::ForNextIncrVar(124, 125, -126, 127),
            OpCode::ForeachNextClose(128, 129),
            OpCode::SlotSetAddSS { set_site: 130, expr_site: 131, a: 132, b: 133, dst: 134 },
            OpCode::VarSetAddVV { set_site: 135, expr_site: 136, a: 137, b: 138, dst: 139 },
            OpCode::PushConstSubMark(140),
            OpCode::SubMarkBeginCmd(141),
            OpCode::ExprMarkBeginPushConst(142, 143),
            OpCode::SubSlotImm(144, -145),
            OpCode::SubSlotSlot(146, 147),
            OpCode::SubEndDynCall(148),
            OpCode::SubEndCall { cmd_id: 149, argc: 150 },
            OpCode::SubEndAdd,
            OpCode::IncrVarStack(151),
            OpCode::SubEndIncrVarStack(152),
            OpCode::IncrLocalStack(153),
            OpCode::SubEndIncrLocalStack(154),
            OpCode::BodyMark,
            OpCode::NextMark,
            OpCode::SubMark,
            OpCode::SubEnd,
            OpCode::ExprMark,
            OpCode::Nop,
        
        ];
        let golden: &[&str] = &[
            "FUSED|false|PUSH_CONST 7",
            "  EXP|0|PUSH_CONST 7",
            "FUSED|false|PUSH_CONST_WIDE [70001]",
            "  EXP|0|PUSH_CONST_WIDE [70001]",
            "FUSED|false|PUSH_EMPTY",
            "  EXP|0|PUSH_EMPTY",
            "FUSED|false|PUSH_INT -5",
            "  EXP|0|PUSH_INT -5",
            "FUSED|false|PUSH_FLOAT 1.5",
            "  EXP|0|PUSH_FLOAT 1.5",
            "FUSED|false|PUSH_TRUE",
            "  EXP|0|PUSH_TRUE",
            "FUSED|false|PUSH_FALSE",
            "  EXP|0|PUSH_FALSE",
            "FUSED|false|POP",
            "  EXP|0|POP",
            "FUSED|false|DUP",
            "  EXP|0|DUP",
            "FUSED|false|LOAD_VAR 11",
            "  EXP|0|LOAD_VAR 11",
            "FUSED|false|STORE_VAR 12",
            "  EXP|0|STORE_VAR 12",
            "FUSED|false|STORE_VAR_POP 13",
            "  EXP|0|STORE_VAR_POP 13",
            "FUSED|false|LOAD_LOCAL 14",
            "  EXP|0|LOAD_LOCAL 14",
            "FUSED|false|STORE_LOCAL 15",
            "  EXP|0|STORE_LOCAL 15",
            "FUSED|true|STORE_LOCAL_POP 16",
            "  EXP|0|STORE_LOCAL 16",
            "  EXP|1|POP",
            "FUSED|false|LOAD_ARRAY_ELEM 17",
            "  EXP|0|LOAD_ARRAY_ELEM 17",
            "FUSED|false|STORE_ARRAY_ELEM 18",
            "  EXP|0|STORE_ARRAY_ELEM 18",
            "FUSED|false|INCR_VAR 19 -20",
            "  EXP|0|INCR_VAR 19 -20",
            "FUSED|true|INCR_VAR_POP 21 22",
            "  EXP|0|INCR_VAR 21 22",
            "  EXP|1|POP",
            "FUSED|false|INCR_LOCAL 23 -24",
            "  EXP|0|INCR_LOCAL 23 -24",
            "FUSED|true|INCR_LOCAL_POP 25 26",
            "  EXP|0|INCR_LOCAL 25 26",
            "  EXP|1|POP",
            "FUSED|false|APPEND_VAR 27",
            "  EXP|0|APPEND_VAR 27",
            "FUSED|false|UNSET_VAR 28",
            "  EXP|0|UNSET_VAR 28",
            "FUSED|false|VAR_EXISTS 29",
            "  EXP|0|VAR_EXISTS 29",
            "FUSED|false|PUSH_FRAME 30",
            "  EXP|0|PUSH_FRAME 30",
            "FUSED|false|POP_FRAME",
            "  EXP|0|POP_FRAME",
            "FUSED|false|UPVAR level=31 src=32 dst=33",
            "  EXP|0|UPVAR level=31 src=32 dst=33",
            "FUSED|false|GLOBAL 34",
            "  EXP|0|GLOBAL 34",
            "FUSED|false|JUMP 35",
            "  EXP|0|JUMP 35",
            "FUSED|false|JUMP_TRUE 36",
            "  EXP|0|JUMP_TRUE 36",
            "FUSED|false|JUMP_FALSE 37",
            "  EXP|0|JUMP_FALSE 37",
            "FUSED|false|LOOP_ENTER cont=38 brk=39",
            "  EXP|0|LOOP_ENTER cont=38 brk=39",
            "FUSED|false|LOOP_EXIT",
            "  EXP|0|LOOP_EXIT",
            "FUSED|false|FOREACH_START info=40 next=41 end=42",
            "  EXP|0|FOREACH_START info=40 next=41 end=42",
            "FUSED|false|FOREACH_NEXT info=43 body=44",
            "  EXP|0|FOREACH_NEXT info=43 body=44",
            "FUSED|false|FOREACH_COLLECT",
            "  EXP|0|FOREACH_COLLECT",
            "FUSED|false|FOREACH_END",
            "  EXP|0|FOREACH_END",
            "FUSED|false|BREAK",
            "  EXP|0|BREAK",
            "FUSED|false|CONTINUE",
            "  EXP|0|CONTINUE",
            "FUSED|false|RETURN",
            "  EXP|0|RETURN",
            "FUSED|false|RETURN_CODE 45",
            "  EXP|0|RETURN_CODE 45",
            "FUSED|false|EXIT 3",
            "  EXP|0|EXIT 3",
            "FUSED|false|ADD",
            "  EXP|0|ADD",
            "FUSED|false|SUB",
            "  EXP|0|SUB",
            "FUSED|false|LAPPEND_L 46",
            "  EXP|0|LAPPEND_L 46",
            "FUSED|false|LAPPEND_V 47",
            "  EXP|0|LAPPEND_V 47",
            "FUSED|true|LAPPEND_VV 48 49",
            "  EXP|0|LOAD_VAR 48",
            "  EXP|1|LAPPEND_V 49",
            "  EXP|2|POP",
            "FUSED|true|LAPPEND_SS 50 51",
            "  EXP|0|LOAD_LOCAL 50",
            "  EXP|1|LAPPEND_L 51",
            "  EXP|2|POP",
            "FUSED|false|BODY_MARK_FRAMED",
            "  EXP|0|BODY_MARK_FRAMED",
            "FUSED|false|ADD_SS 52 53",
            "  EXP|0|ADD_SS 52 53",
            "FUSED|false|ADD_SI 54 -55",
            "  EXP|0|ADD_SI 54 -55",
            "FUSED|false|CMP_SS 56 57 cc=2",
            "  EXP|0|CMP_SS 56 57 cc=2",
            "FUSED|false|CMP_SI 58 -59 cc=4",
            "  EXP|0|CMP_SI 58 -59 cc=4",
            "FUSED|true|ADD_VV 60 61",
            "  EXP|0|LOAD_VAR 60",
            "  EXP|1|LOAD_VAR 61",
            "  EXP|2|ADD",
            "FUSED|true|ADD_VI 62 -63",
            "  EXP|0|LOAD_VAR 62",
            "  EXP|1|PUSH_INT -63",
            "  EXP|2|ADD",
            "FUSED|true|CMP_VV 64 65 cc=1",
            "  EXP|0|LOAD_VAR 64",
            "  EXP|1|LOAD_VAR 65",
            "  EXP|2|GT",
            "FUSED|true|CMP_VI 66 -67 cc=5",
            "  EXP|0|LOAD_VAR 66",
            "  EXP|1|PUSH_INT -67",
            "  EXP|2|NE",
            "FUSED|true|CMP_SS_JT 68 69 cc=3 -> 70",
            "  EXP|0|CMP_SS 68 69 cc=3",
            "  EXP|1|JUMP_TRUE 2",
            "FUSED|true|CMP_SS_JF 71 72 cc=0 -> 73",
            "  EXP|0|CMP_SS 71 72 cc=0",
            "  EXP|1|JUMP_FALSE 2",
            "FUSED|true|CMP_SI_JT 74 -75 cc=2 -> 76",
            "  EXP|0|CMP_SI 74 -75 cc=2",
            "  EXP|1|JUMP_TRUE 2",
            "FUSED|true|CMP_SI_JF 77 -78 cc=4 -> 79",
            "  EXP|0|CMP_SI 77 -78 cc=4",
            "  EXP|1|JUMP_FALSE 2",
            "FUSED|true|CMP_VV_JT 80 81 cc=1 -> 82",
            "  EXP|0|LOAD_VAR 80",
            "  EXP|1|LOAD_VAR 81",
            "  EXP|2|GT",
            "  EXP|3|JUMP_TRUE 4",
            "FUSED|true|CMP_VV_JF 83 84 cc=5 -> 85",
            "  EXP|0|LOAD_VAR 83",
            "  EXP|1|LOAD_VAR 84",
            "  EXP|2|NE",
            "  EXP|3|JUMP_FALSE 4",
            "FUSED|true|CMP_VI_JT 86 -87 cc=0 -> 88",
            "  EXP|0|LOAD_VAR 86",
            "  EXP|1|PUSH_INT -87",
            "  EXP|2|LT",
            "  EXP|3|JUMP_TRUE 4",
            "FUSED|true|CMP_VI_JF 89 -90 cc=3 -> 91",
            "  EXP|0|LOAD_VAR 89",
            "  EXP|1|PUSH_INT -90",
            "  EXP|2|GE",
            "  EXP|3|JUMP_FALSE 4",
            "FUSED|false|MUL",
            "  EXP|0|MUL",
            "FUSED|false|DIV",
            "  EXP|0|DIV",
            "FUSED|false|MOD",
            "  EXP|0|MOD",
            "FUSED|false|POW",
            "  EXP|0|POW",
            "FUSED|false|NEG",
            "  EXP|0|NEG",
            "FUSED|false|EQ",
            "  EXP|0|EQ",
            "FUSED|false|NE",
            "  EXP|0|NE",
            "FUSED|false|LT",
            "  EXP|0|LT",
            "FUSED|false|GT",
            "  EXP|0|GT",
            "FUSED|false|LE",
            "  EXP|0|LE",
            "FUSED|false|GE",
            "  EXP|0|GE",
            "FUSED|false|STR_EQ",
            "  EXP|0|STR_EQ",
            "FUSED|false|STR_NE",
            "  EXP|0|STR_NE",
            "FUSED|false|AND",
            "  EXP|0|AND",
            "FUSED|false|OR",
            "  EXP|0|OR",
            "FUSED|false|NOT",
            "  EXP|0|NOT",
            "FUSED|false|BIT_AND",
            "  EXP|0|BIT_AND",
            "FUSED|false|BIT_OR",
            "  EXP|0|BIT_OR",
            "FUSED|false|BIT_XOR",
            "  EXP|0|BIT_XOR",
            "FUSED|false|BIT_NOT",
            "  EXP|0|BIT_NOT",
            "FUSED|false|SHL",
            "  EXP|0|SHL",
            "FUSED|false|SHR",
            "  EXP|0|SHR",
            "FUSED|false|CONCAT 92",
            "  EXP|0|CONCAT 92",
            "FUSED|false|MAKE_LIST 93",
            "  EXP|0|MAKE_LIST 93",
            "FUSED|false|LIST_APPEND",
            "  EXP|0|LIST_APPEND",
            "FUSED|false|LIST_INDEX",
            "  EXP|0|LIST_INDEX",
            "FUSED|false|LIST_LENGTH",
            "  EXP|0|LIST_LENGTH",
            "FUSED|false|STR_LEN",
            "  EXP|0|STR_LEN",
            "FUSED|false|STR_INDEX",
            "  EXP|0|STR_INDEX",
            "FUSED|false|EXPAND_LIST",
            "  EXP|0|EXPAND_LIST",
            "FUSED|false|EXPAND_MARK",
            "  EXP|0|EXPAND_MARK",
            "FUSED|false|CALL cmd=94 argc=95",
            "  EXP|0|CALL cmd=94 argc=95",
            "FUSED|false|CALL_EXPAND cmd=96 argc=97",
            "  EXP|0|CALL_EXPAND cmd=96 argc=97",
            "FUSED|false|DYNCALL argc=98",
            "  EXP|0|DYNCALL argc=98",
            "FUSED|false|DYNCALL_EXPAND argc=99",
            "  EXP|0|DYNCALL_EXPAND argc=99",
            "FUSED|false|CALL_PROC proc=100 argc=101",
            "  EXP|0|CALL_PROC proc=100 argc=101",
            "FUSED|false|TAIL_CALL_PROC proc=102 argc=103",
            "  EXP|0|TAIL_CALL_PROC proc=102 argc=103",
            "FUSED|false|EVAL_SCRIPT",
            "  EXP|0|EVAL_SCRIPT",
            "FUSED|false|EVAL_EXPR",
            "  EXP|0|EVAL_EXPR",
            "FUSED|false|CATCH_START 104",
            "  EXP|0|CATCH_START 104",
            "FUSED|false|CATCH_END",
            "  EXP|0|CATCH_END",
            "FUSED|false|LINE 105",
            "  EXP|0|LINE 105",
            "FUSED|false|BEGIN_CMD 106",
            "  EXP|0|BEGIN_CMD 106",
            "FUSED|true|BEGIN_CMD_SUB 107",
            "  EXP|0|BEGIN_CMD 107",
            "  EXP|1|SUB_MARK",
            "FUSED|true|EXPR_MARK_BEGIN 108",
            "  EXP|0|EXPR_MARK",
            "  EXP|1|BEGIN_CMD 108",
            "FUSED|true|BEGIN_CMD_PUSH_CONST 109 110",
            "  EXP|0|BEGIN_CMD 109",
            "  EXP|1|PUSH_CONST 110",
            "FUSED|true|SUB_END_STORE_L_POP 111",
            "  EXP|0|SUB_END",
            "  EXP|1|STORE_LOCAL 111",
            "  EXP|2|POP",
            "FUSED|true|SUB_END_STORE_V_POP 112",
            "  EXP|0|SUB_END",
            "  EXP|1|STORE_VAR_POP 112",
            "FUSED|true|SUB_END_RETURN",
            "  EXP|0|SUB_END",
            "  EXP|1|RETURN",
            "FUSED|true|SWAP_TO_NEXT_MARK",
            "  EXP|0|NOP",
            "  EXP|1|NEXT_MARK",
            "FUSED|true|NEXT_MARK_BEGIN_CMD 113",
            "  EXP|0|NEXT_MARK",
            "  EXP|1|BEGIN_CMD 113",
            "FUSED|true|BEGIN_CMD_INCR_L_POP 114 115 -116",
            "  EXP|0|BEGIN_CMD 114",
            "  EXP|1|INCR_LOCAL 115 -116",
            "  EXP|2|POP",
            "FUSED|true|BEGIN_CMD_INCR_V_POP 117 118 -119",
            "  EXP|0|BEGIN_CMD 117",
            "  EXP|1|INCR_VAR 118 -119",
            "  EXP|2|POP",
            "FUSED|true|FOR_NEXT_INCR_L 120 121 -122 -> 123",
            "  EXP|0|NOP",
            "  EXP|1|NEXT_MARK",
            "  EXP|2|BEGIN_CMD 120",
            "  EXP|3|INCR_LOCAL 121 -122",
            "  EXP|4|POP",
            "  EXP|5|JUMP 6",
            "FUSED|true|FOR_NEXT_INCR_V 124 125 -126 -> 127",
            "  EXP|0|NOP",
            "  EXP|1|NEXT_MARK",
            "  EXP|2|BEGIN_CMD 124",
            "  EXP|3|INCR_VAR 125 -126",
            "  EXP|4|POP",
            "  EXP|5|JUMP 6",
            "FUSED|true|FOREACH_NEXT_CLOSE 128 -> 129",
            "  EXP|0|NOP",
            "  EXP|1|FOREACH_NEXT info=128 body=2",
            "FUSED|true|SET_SS_ADD 130 131 132 133 -> 134",
            "  EXP|0|BEGIN_CMD 130",
            "  EXP|1|SUB_MARK",
            "  EXP|2|BEGIN_CMD 131",
            "  EXP|3|ADD_SS 132 133",
            "  EXP|4|SUB_END",
            "  EXP|5|STORE_LOCAL 134",
            "  EXP|6|POP",
            "FUSED|true|SET_VV_ADD 135 136 137 138 -> 139",
            "  EXP|0|BEGIN_CMD 135",
            "  EXP|1|SUB_MARK",
            "  EXP|2|BEGIN_CMD 136",
            "  EXP|3|LOAD_VAR 137",
            "  EXP|4|LOAD_VAR 138",
            "  EXP|5|ADD",
            "  EXP|6|SUB_END",
            "  EXP|7|STORE_VAR_POP 139",
            "FUSED|true|PUSH_CONST_SUB 140",
            "  EXP|0|PUSH_CONST 140",
            "  EXP|1|SUB_MARK",
            "FUSED|true|SUB_MARK_BEGIN 141",
            "  EXP|0|SUB_MARK",
            "  EXP|1|BEGIN_CMD 141",
            "FUSED|true|EXPR_MARK_BEGIN_PUSH 142 143",
            "  EXP|0|EXPR_MARK",
            "  EXP|1|BEGIN_CMD 142",
            "  EXP|2|PUSH_CONST 143",
            "FUSED|true|SUB_SI 144 -145",
            "  EXP|0|LOAD_LOCAL 144",
            "  EXP|1|PUSH_INT -145",
            "  EXP|2|SUB",
            "FUSED|true|SUB_SS 146 147",
            "  EXP|0|LOAD_LOCAL 146",
            "  EXP|1|LOAD_LOCAL 147",
            "  EXP|2|SUB",
            "FUSED|true|SUB_END_DYNCALL 148",
            "  EXP|0|SUB_END",
            "  EXP|1|DYNCALL argc=148",
            "FUSED|true|SUB_END_CALL 149 150",
            "  EXP|0|SUB_END",
            "  EXP|1|CALL cmd=149 argc=150",
            "FUSED|true|SUB_END_ADD",
            "  EXP|0|SUB_END",
            "  EXP|1|ADD",
            "FUSED|false|INCR_V_STACK 151",
            "  EXP|0|INCR_V_STACK 151",
            "FUSED|true|SUB_END_INCR_V_STACK 152",
            "  EXP|0|SUB_END",
            "  EXP|1|INCR_V_STACK 152",
            "FUSED|false|INCR_L_STACK 153",
            "  EXP|0|INCR_L_STACK 153",
            "FUSED|true|SUB_END_INCR_L_STACK 154",
            "  EXP|0|SUB_END",
            "  EXP|1|INCR_L_STACK 154",
            "FUSED|false|BODY_MARK",
            "  EXP|0|BODY_MARK",
            "FUSED|false|NEXT_MARK",
            "  EXP|0|NEXT_MARK",
            "FUSED|false|SUB_MARK",
            "  EXP|0|SUB_MARK",
            "FUSED|false|SUB_END",
            "  EXP|0|SUB_END",
            "FUSED|false|EXPR_MARK",
            "  EXP|0|EXPR_MARK",
            "FUSED|false|NOP",
            "  EXP|0|NOP",
        ];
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
        let want: Vec<&str> = golden.to_vec();
        assert_eq!(lines.len(), want.len(), "golden line count drifted");
        for (got, want) in lines.iter().zip(want) {
            assert_eq!(got, want, "unfused expansion drifted");
        }
    }