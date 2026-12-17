//! OpSpec — the instruction set's single source of truth (D2 第一步).
//!
//! One row per [`OpCode`] variant: the mnemonic (disassembly/error text),
//! the operand kinds and widths (payload fields in declaration order), the
//! C2' top-level slot boundary class, whether the op opens a command site
//! (the 行号/命令文本站点), whether the compiler may emit it (the fallback
//! whitelist), and the fused op's canonical expansion (`lowers_to`).
//!
//! Consumers that used to carry their own per-op tables all read this one:
//! `Display` (反汇编), `exec_inner`'s two classification matches
//! (`begin_cmd_site`/`top_op_class`), `unfused()` + `has_fused_ops` (the
//! JIT/rtcl-vm boundary), the compiler's fallback whitelist, and the
//! bytecode validator's operand checks.
//!
//! Adding a superinstruction therefore touches: the enum variant, the
//! `decompose`/`compose` arms, one row here, the peephole emission rule,
//! and the executor handler — every metadata consumer follows the row.
//! Rows use the compact `op!` macro so each variant is one readable row;
//! the census test at the bottom enforces the decompose/compose/row
//! three-way agreement (uniqueness, round-trip, byte-exact Display).

use crate::opcode::OpCode;

/// Dense variant index — the join between the enum and [`OPS`].
pub type OpIdx = u16;

/// Operand kinds — the role and width of one payload field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opnd {
    /// u16 constant-pool index.
    Const16,
    /// u32 constant-pool index (wide pushes).
    Const32,
    /// u16 call-frame slot.
    Slot16,
    /// u32 call-frame slot (wide locals).
    Slot32,
    /// i64 signed immediate.
    Imm64,
    /// i32 signed immediate.
    Imm32,
    /// u32 absolute jump/handler target (instruction index).
    Target32,
    /// u32 command-site index (`ByteCode::sites`; the 行号站点).
    Site32,
    /// u32 foreach-info table index.
    Info32,
    /// u16 count (argc / concat width).
    Count16,
    /// u32 count (wide argc).
    Count32,
    /// u8 comparison code (0=<, 1=>, 2=<=, 3=>=, 4===, 5=!=).
    Cc8,
    /// i32 return/exit code.
    Code32,
    /// f64 literal.
    F64,
    /// u16 upvar level.
    Level16,
    /// raw u32 annotation (LINE's line number) — not a site/target.
    Note32,
}

/// One payload field: its [`Opnd`] kind plus the disassembly decoration
/// (prefix like `cc=` / `argc=`, suffix like the `[...]` bracket form).
#[derive(Debug, Clone, Copy)]
pub struct Arg {
    pub pre: &'static str,
    pub post: &'static str,
    pub kind: Opnd,
}

const fn a(kind: Opnd) -> Arg {
    Arg {
        pre: "",
        post: "",
        kind,
    }
}

const fn p(kind: Opnd, pre: &'static str) -> Arg {
    Arg {
        pre,
        post: "",
        kind,
    }
}

/// C2' top-level slot boundary class (the old `top_op_class` match).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpClass {
    /// Pure — zero global touch; the top-slot cache stays valid.
    Pure,
    /// Name-keyed read — flush (ts → 全局) then read; no invalidation.
    FlushOnly,
    /// Dispatch / name write / eval — flush + invalidate all slots.
    FlushInvalidate,
}

/// One canonical op of a fused op's expansion.
#[derive(Debug, Clone, Copy)]
pub struct Lower {
    /// Which op to build — a fixed index, or the comparison selected by
    /// a `cc` source field (0=<, 1=>, 2=<=, 3=>=, 4===, else !=).
    pub op: OpSel,
    /// Operand sources, in the target's field order (missing fields = 0).
    pub args: &'static [LSel],
}

#[derive(Debug, Clone, Copy)]
pub enum OpSel {
    Idx(OpIdx),
    CmpOf(u8),
}

/// Operand source for an expansion step: a source field (copied,
/// sign-extended i32→i64, or +1), or a constant.
#[derive(Debug, Clone, Copy)]
pub enum LSel {
    /// Copy source field k verbatim.
    F(u8),
    /// Source field k as i64 (sign-extend an i32 field).
    FI64(u8),
    /// Constant u16.
    K16(u16),
    /// Constant i64.
    K64(i64),
}

/// Per-variant metadata row — see the crate docs for the consumer list.
#[derive(Debug)]
pub struct OpSpec {
    /// Mnemonic used by disassembly and error text.
    pub name: &'static str,
    /// Payload fields in declaration order.
    pub args: &'static [Arg],
    /// Top-level slot boundary class.
    pub top: OpClass,
    /// Opens a command site: field 0 is a Site32 operand (BeginCmd family).
    pub site_open: bool,
    /// The compiler may emit this op (the fallback whitelist).
    pub emittable: bool,
    /// A peephole fusion product (the JIT/rtcl-vm boundary expands these).
    pub fused: bool,
    /// Canonical expansion; empty = not fused (copy verbatim).
    pub lowers: &'static [Lower],
}

impl OpSpec {
    /// Whether field `k` is a jump/handler target (remap/bounds consumers).
    pub fn is_target_field(&self, k: usize) -> bool {
        self.args
            .get(k)
            .map(|arg| arg.kind == Opnd::Target32)
            .unwrap_or(false)
    }
}

/// cc 值 → 比较算 op（`cmp_op_of` 的表形；越界归 !=）。
static CMP_OPS: [OpIdx; 6] = [ix::LT, ix::GT, ix::LE, ix::GE, ix::EQ, ix::NE];

/// The table — one row per variant, [`ix`] order (= enum declaration order).
macro_rules! op {
    ($name:expr, $args:expr, $top:expr, $site:expr, $emit:expr, $fused:expr, $lowers:expr $(,)?) => {
        OpSpec {
            name: $name,
            args: $args,
            top: $top,
            site_open: $site,
            emittable: $emit,
            fused: $fused,
            lowers: $lowers,
        }
    };
}

/// Common-default row forms: `op0!` = pure emittable non-fused op,
/// `op2!` = non-fused op with explicit site/emit flags.
macro_rules! op0 {
    ($name:expr, $args:expr, $top:expr) => {
        op!($name, $args, $top, false, true, false, &[])
    };
}
macro_rules! op2 {
    ($name:expr, $args:expr, $top:expr, $site:expr, $emit:expr) => {
        op!($name, $args, $top, $site, $emit, false, &[])
    };
}

macro_rules! ops_table {
    ( $( $c:ident = $idx:literal : $row:expr, )* ) => {
        /// Dense indices — stable handles for the lowers targets and consumers.
        pub mod ix {
            use super::OpIdx;
            $( pub const $c: OpIdx = $idx; )*
        }
        pub static OPS: [OpSpec; 148] = [ $( $row, )* ];
    };
}
ops_table! {
    PUSH_CONST = 0 : op0!("PUSH_CONST", &[a(Opnd::Const16)], OpClass::Pure),
    PUSH_CONST_WIDE = 1 : op0!("PUSH_CONST_WIDE", &[Arg { pre: "[", post: "]", kind: Opnd::Const32 }], OpClass::Pure),
    PUSH_EMPTY = 2 : op0!("PUSH_EMPTY", &[], OpClass::Pure),
    PUSH_INT = 3 : op0!("PUSH_INT", &[a(Opnd::Imm64)], OpClass::Pure),
    PUSH_FLOAT = 4 : op0!("PUSH_FLOAT", &[a(Opnd::F64)], OpClass::Pure),
    PUSH_TRUE = 5 : op0!("PUSH_TRUE", &[], OpClass::Pure),
    PUSH_FALSE = 6 : op0!("PUSH_FALSE", &[], OpClass::Pure),
    POP = 7 : op0!("POP", &[], OpClass::Pure),
    DUP = 8 : op0!("DUP", &[], OpClass::Pure),
    LOAD_VAR = 9 : op0!("LOAD_VAR", &[a(Opnd::Const32)], OpClass::Pure),
    STORE_VAR = 10 : op0!("STORE_VAR", &[a(Opnd::Const32)], OpClass::Pure),
    STORE_VAR_POP = 11 : op0!("STORE_VAR_POP", &[a(Opnd::Const16)], OpClass::Pure),
    LOAD_LOCAL = 12 : op0!("LOAD_LOCAL", &[a(Opnd::Slot32)], OpClass::Pure),
    STORE_LOCAL = 13 : op0!("STORE_LOCAL", &[a(Opnd::Slot32)], OpClass::Pure),
    STORE_LOCAL_POP = 14 : op!("STORE_LOCAL_POP", &[a(Opnd::Slot16)], OpClass::Pure, false, true, true, &[ Lower { op: OpSel::Idx(ix::STORE_LOCAL), args: &[LSel::F(0)] }, Lower { op: OpSel::Idx(ix::POP), args: &[] } ]),
    LOAD_ARRAY_ELEM = 15 : op2!("LOAD_ARRAY_ELEM", &[a(Opnd::Const16)], OpClass::FlushOnly, false, false),
    STORE_ARRAY_ELEM = 16 : op2!("STORE_ARRAY_ELEM", &[a(Opnd::Const16)], OpClass::FlushInvalidate, false, false),
    INCR_VAR = 17 : op0!("INCR_VAR", &[a(Opnd::Const32), a(Opnd::Imm64)], OpClass::Pure),
    INCR_VAR_POP = 18 : op!("INCR_VAR_POP", &[a(Opnd::Const16), a(Opnd::Imm64)], OpClass::Pure, false, true, true, &[ Lower { op: OpSel::Idx(ix::INCR_VAR), args: &[LSel::F(0), LSel::F(1)] }, Lower { op: OpSel::Idx(ix::POP), args: &[] } ]),
    INCR_LOCAL = 19 : op0!("INCR_LOCAL", &[a(Opnd::Slot32), a(Opnd::Imm64)], OpClass::Pure),
    INCR_LOCAL_POP = 20 : op!("INCR_LOCAL_POP", &[a(Opnd::Slot16), a(Opnd::Imm64)], OpClass::Pure, false, true, true, &[ Lower { op: OpSel::Idx(ix::INCR_LOCAL), args: &[LSel::F(0), LSel::F(1)] }, Lower { op: OpSel::Idx(ix::POP), args: &[] } ]),
    APPEND_VAR = 21 : op2!("APPEND_VAR", &[a(Opnd::Const16)], OpClass::FlushInvalidate, false, false),
    UNSET_VAR = 22 : op2!("UNSET_VAR", &[a(Opnd::Const16)], OpClass::FlushInvalidate, false, false),
    VAR_EXISTS = 23 : op2!("VAR_EXISTS", &[a(Opnd::Const16)], OpClass::FlushOnly, false, false),
    PUSH_FRAME = 24 : op2!("PUSH_FRAME", &[a(Opnd::Count16)], OpClass::FlushInvalidate, false, false),
    POP_FRAME = 25 : op2!("POP_FRAME", &[], OpClass::FlushInvalidate, false, false),
    UPVAR = 26 : op2!("UPVAR", &[ p(Opnd::Level16, "level="), p(Opnd::Const16, "src="), p(Opnd::Slot16, "dst=") ], OpClass::FlushInvalidate, false, false),
    GLOBAL = 27 : op2!("GLOBAL", &[a(Opnd::Const16)], OpClass::FlushInvalidate, false, false),
    JUMP = 28 : op0!("JUMP", &[a(Opnd::Target32)], OpClass::Pure),
    JUMP_TRUE = 29 : op0!("JUMP_TRUE", &[a(Opnd::Target32)], OpClass::Pure),
    JUMP_FALSE = 30 : op0!("JUMP_FALSE", &[a(Opnd::Target32)], OpClass::Pure),
    LOOP_ENTER = 31 : op0!("LOOP_ENTER", &[p(Opnd::Target32, "cont="), p(Opnd::Target32, "brk=")], OpClass::Pure),
    LOOP_EXIT = 32 : op0!("LOOP_EXIT", &[], OpClass::Pure),
    FOREACH_START = 33 : op0!("FOREACH_START", &[ p(Opnd::Info32, "info="), p(Opnd::Target32, "next="), p(Opnd::Target32, "end=") ], OpClass::FlushInvalidate),
    FOREACH_NEXT = 34 : op0!("FOREACH_NEXT", &[p(Opnd::Info32, "info="), p(Opnd::Target32, "body=")], OpClass::FlushInvalidate),
    FOREACH_COLLECT = 35 : op0!("FOREACH_COLLECT", &[], OpClass::FlushInvalidate),
    FOREACH_END = 36 : op0!("FOREACH_END", &[], OpClass::FlushInvalidate),
    BREAK = 37 : op0!("BREAK", &[], OpClass::Pure),
    CONTINUE = 38 : op0!("CONTINUE", &[], OpClass::Pure),
    RETURN = 39 : op0!("RETURN", &[], OpClass::Pure),
    RETURN_CODE = 40 : op2!("RETURN_CODE", &[a(Opnd::Code32)], OpClass::Pure, false, false),
    EXIT = 41 : op0!("EXIT", &[a(Opnd::Code32)], OpClass::FlushInvalidate),
    ADD = 42 : op0!("ADD", &[], OpClass::Pure),
    SUB = 43 : op0!("SUB", &[], OpClass::Pure),
    LAPPEND_L = 44 : op0!("LAPPEND_L", &[a(Opnd::Slot32)], OpClass::Pure),
    LAPPEND_V = 45 : op0!("LAPPEND_V", &[a(Opnd::Const32)], OpClass::FlushInvalidate),
    LAPPEND_VV = 46 : op!("LAPPEND_VV", &[a(Opnd::Const16), a(Opnd::Const16)], OpClass::FlushInvalidate, false, true, true, &[ Lower { op: OpSel::Idx(ix::LOAD_VAR), args: &[LSel::F(0)] }, Lower { op: OpSel::Idx(ix::LAPPEND_V), args: &[LSel::F(1)] }, Lower { op: OpSel::Idx(ix::POP), args: &[] } ]),
    LAPPEND_SS = 47 : op!("LAPPEND_SS", &[a(Opnd::Slot16), a(Opnd::Slot16)], OpClass::Pure, false, true, true, &[ Lower { op: OpSel::Idx(ix::LOAD_LOCAL), args: &[LSel::F(0)] }, Lower { op: OpSel::Idx(ix::LAPPEND_L), args: &[LSel::F(1)] }, Lower { op: OpSel::Idx(ix::POP), args: &[] } ]),
    BODY_MARK_FRAMED = 48 : op0!("BODY_MARK_FRAMED", &[], OpClass::Pure),
    ADD_SS = 49 : op0!("ADD_SS", &[a(Opnd::Slot16), a(Opnd::Slot16)], OpClass::Pure),
    ADD_SI = 50 : op0!("ADD_SI", &[a(Opnd::Slot16), a(Opnd::Imm64)], OpClass::Pure),
    CMP_SS = 51 : op0!("CMP_SS", &[a(Opnd::Slot16), a(Opnd::Slot16), p(Opnd::Cc8, "cc=")], OpClass::Pure),
    CMP_SI = 52 : op0!("CMP_SI", &[a(Opnd::Slot16), a(Opnd::Imm64), p(Opnd::Cc8, "cc=")], OpClass::Pure),
    ADD_VV = 53 : op!("ADD_VV", &[a(Opnd::Const16), a(Opnd::Const16)], OpClass::FlushOnly, false, true, true, &[ Lower { op: OpSel::Idx(ix::LOAD_VAR), args: &[LSel::F(0)] }, Lower { op: OpSel::Idx(ix::LOAD_VAR), args: &[LSel::F(1)] }, Lower { op: OpSel::Idx(ix::ADD), args: &[] } ]),
    ADD_VI = 54 : op!("ADD_VI", &[a(Opnd::Const16), a(Opnd::Imm64)], OpClass::FlushOnly, false, true, true, &[ Lower { op: OpSel::Idx(ix::LOAD_VAR), args: &[LSel::F(0)] }, Lower { op: OpSel::Idx(ix::PUSH_INT), args: &[LSel::F(1)] }, Lower { op: OpSel::Idx(ix::ADD), args: &[] } ]),
    CMP_VV = 55 : op!("CMP_VV", &[a(Opnd::Const16), a(Opnd::Const16), p(Opnd::Cc8, "cc=")], OpClass::FlushOnly, false, true, true, &[ Lower { op: OpSel::Idx(ix::LOAD_VAR), args: &[LSel::F(0)] }, Lower { op: OpSel::Idx(ix::LOAD_VAR), args: &[LSel::F(1)] }, Lower { op: OpSel::CmpOf(2), args: &[LSel::F(2)] } ]),
    CMP_VI = 56 : op!("CMP_VI", &[a(Opnd::Const16), a(Opnd::Imm64), p(Opnd::Cc8, "cc=")], OpClass::FlushOnly, false, true, true, &[ Lower { op: OpSel::Idx(ix::LOAD_VAR), args: &[LSel::F(0)] }, Lower { op: OpSel::Idx(ix::PUSH_INT), args: &[LSel::F(1)] }, Lower { op: OpSel::CmpOf(2), args: &[LSel::F(2)] } ]),
    CMP_SS_JT = 57 : op!("CMP_SS_JT", &[ a(Opnd::Slot16), a(Opnd::Slot16), p(Opnd::Cc8, "cc="), p(Opnd::Target32, "-> ") ], OpClass::Pure, false, true, true, &[ Lower { op: OpSel::Idx(ix::CMP_SS), args: &[LSel::F(0), LSel::F(1), LSel::F(2)] }, Lower { op: OpSel::Idx(ix::JUMP_TRUE), args: &[LSel::F(3)] } ]),
    CMP_SS_JF = 58 : op!("CMP_SS_JF", &[ a(Opnd::Slot16), a(Opnd::Slot16), p(Opnd::Cc8, "cc="), p(Opnd::Target32, "-> ") ], OpClass::Pure, false, true, true, &[ Lower { op: OpSel::Idx(ix::CMP_SS), args: &[LSel::F(0), LSel::F(1), LSel::F(2)] }, Lower { op: OpSel::Idx(ix::JUMP_FALSE), args: &[LSel::F(3)] } ]),
    CMP_SI_JT = 59 : op!("CMP_SI_JT", &[ a(Opnd::Slot16), a(Opnd::Imm64), p(Opnd::Cc8, "cc="), p(Opnd::Target32, "-> ") ], OpClass::Pure, false, true, true, &[ Lower { op: OpSel::Idx(ix::CMP_SI), args: &[LSel::F(0), LSel::F(1), LSel::F(2)] }, Lower { op: OpSel::Idx(ix::JUMP_TRUE), args: &[LSel::F(3)] } ]),
    CMP_SI_JF = 60 : op!("CMP_SI_JF", &[ a(Opnd::Slot16), a(Opnd::Imm64), p(Opnd::Cc8, "cc="), p(Opnd::Target32, "-> ") ], OpClass::Pure, false, true, true, &[ Lower { op: OpSel::Idx(ix::CMP_SI), args: &[LSel::F(0), LSel::F(1), LSel::F(2)] }, Lower { op: OpSel::Idx(ix::JUMP_FALSE), args: &[LSel::F(3)] } ]),
    CMP_VV_JT = 61 : op!("CMP_VV_JT", &[ a(Opnd::Const16), a(Opnd::Const16), p(Opnd::Cc8, "cc="), p(Opnd::Target32, "-> ") ], OpClass::FlushOnly, false, true, true, &[ Lower { op: OpSel::Idx(ix::LOAD_VAR), args: &[LSel::F(0)] }, Lower { op: OpSel::Idx(ix::LOAD_VAR), args: &[LSel::F(1)] }, Lower { op: OpSel::CmpOf(2), args: &[LSel::F(2)] }, Lower { op: OpSel::Idx(ix::JUMP_TRUE), args: &[LSel::F(3)] } ]),
    CMP_VV_JF = 62 : op!("CMP_VV_JF", &[ a(Opnd::Const16), a(Opnd::Const16), p(Opnd::Cc8, "cc="), p(Opnd::Target32, "-> ") ], OpClass::FlushOnly, false, true, true, &[ Lower { op: OpSel::Idx(ix::LOAD_VAR), args: &[LSel::F(0)] }, Lower { op: OpSel::Idx(ix::LOAD_VAR), args: &[LSel::F(1)] }, Lower { op: OpSel::CmpOf(2), args: &[LSel::F(2)] }, Lower { op: OpSel::Idx(ix::JUMP_FALSE), args: &[LSel::F(3)] } ]),
    CMP_VI_JT = 63 : op!("CMP_VI_JT", &[ a(Opnd::Const16), a(Opnd::Imm64), p(Opnd::Cc8, "cc="), p(Opnd::Target32, "-> ") ], OpClass::FlushOnly, false, true, true, &[ Lower { op: OpSel::Idx(ix::LOAD_VAR), args: &[LSel::F(0)] }, Lower { op: OpSel::Idx(ix::PUSH_INT), args: &[LSel::F(1)] }, Lower { op: OpSel::CmpOf(2), args: &[LSel::F(2)] }, Lower { op: OpSel::Idx(ix::JUMP_TRUE), args: &[LSel::F(3)] } ]),
    CMP_VI_JF = 64 : op!("CMP_VI_JF", &[ a(Opnd::Const16), a(Opnd::Imm64), p(Opnd::Cc8, "cc="), p(Opnd::Target32, "-> ") ], OpClass::FlushOnly, false, true, true, &[ Lower { op: OpSel::Idx(ix::LOAD_VAR), args: &[LSel::F(0)] }, Lower { op: OpSel::Idx(ix::PUSH_INT), args: &[LSel::F(1)] }, Lower { op: OpSel::CmpOf(2), args: &[LSel::F(2)] }, Lower { op: OpSel::Idx(ix::JUMP_FALSE), args: &[LSel::F(3)] } ]),
    MUL = 65 : op0!("MUL", &[], OpClass::Pure),
    DIV = 66 : op0!("DIV", &[], OpClass::Pure),
    MOD = 67 : op0!("MOD", &[], OpClass::Pure),
    POW = 68 : op0!("POW", &[], OpClass::Pure),
    NEG = 69 : op0!("NEG", &[], OpClass::Pure),
    EQ = 70 : op0!("EQ", &[], OpClass::Pure),
    NE = 71 : op0!("NE", &[], OpClass::Pure),
    LT = 72 : op0!("LT", &[], OpClass::Pure),
    GT = 73 : op0!("GT", &[], OpClass::Pure),
    LE = 74 : op0!("LE", &[], OpClass::Pure),
    GE = 75 : op0!("GE", &[], OpClass::Pure),
    STR_EQ = 76 : op0!("STR_EQ", &[], OpClass::Pure),
    STR_NE = 77 : op0!("STR_NE", &[], OpClass::Pure),
    AND = 78 : op2!("AND", &[], OpClass::Pure, false, false),
    OR = 79 : op2!("OR", &[], OpClass::Pure, false, false),
    NOT = 80 : op0!("NOT", &[], OpClass::Pure),
    BIT_AND = 81 : op0!("BIT_AND", &[], OpClass::Pure),
    BIT_OR = 82 : op0!("BIT_OR", &[], OpClass::Pure),
    BIT_XOR = 83 : op0!("BIT_XOR", &[], OpClass::Pure),
    BIT_NOT = 84 : op0!("BIT_NOT", &[], OpClass::Pure),
    SHL = 85 : op0!("SHL", &[], OpClass::Pure),
    SHR = 86 : op0!("SHR", &[], OpClass::Pure),
    CONCAT = 87 : op0!("CONCAT", &[a(Opnd::Count16)], OpClass::Pure),
    MAKE_LIST = 88 : op2!("MAKE_LIST", &[a(Opnd::Count16)], OpClass::Pure, false, false),
    LIST_APPEND = 89 : op2!("LIST_APPEND", &[], OpClass::Pure, false, false),
    LIST_INDEX = 90 : op2!("LIST_INDEX", &[], OpClass::Pure, false, false),
    LIST_LENGTH = 91 : op2!("LIST_LENGTH", &[], OpClass::Pure, false, false),
    STR_LEN = 92 : op2!("STR_LEN", &[], OpClass::Pure, false, false),
    STR_INDEX = 93 : op2!("STR_INDEX", &[], OpClass::Pure, false, false),
    EXPAND_LIST = 94 : op0!("EXPAND_LIST", &[], OpClass::Pure),
    EXPAND_MARK = 95 : op0!("EXPAND_MARK", &[], OpClass::Pure),
    CALL = 96 : op0!("CALL", &[p(Opnd::Count16, "cmd="), p(Opnd::Count32, "argc=")], OpClass::FlushInvalidate),
    CALL_EXPAND = 97 : op0!("CALL_EXPAND", &[p(Opnd::Count16, "cmd="), p(Opnd::Count32, "argc=")], OpClass::FlushInvalidate),
    DYNCALL = 98 : op0!("DYNCALL", &[p(Opnd::Count32, "argc=")], OpClass::FlushInvalidate),
    DYNCALL_EXPAND = 99 : op0!("DYNCALL_EXPAND", &[p(Opnd::Count32, "argc=")], OpClass::FlushInvalidate),
    CALL_PROC = 100 : op2!("CALL_PROC", &[p(Opnd::Count16, "proc="), p(Opnd::Count16, "argc=")], OpClass::FlushInvalidate, false, false),
    TAIL_CALL_PROC = 101 : op2!("TAIL_CALL_PROC", &[p(Opnd::Count16, "proc="), p(Opnd::Count16, "argc=")], OpClass::FlushInvalidate, false, false),
    EVAL_SCRIPT = 102 : op0!("EVAL_SCRIPT", &[], OpClass::FlushInvalidate),
    EVAL_EXPR = 103 : op0!("EVAL_EXPR", &[], OpClass::FlushOnly),
    CATCH_START = 104 : op2!("CATCH_START", &[a(Opnd::Target32)], OpClass::FlushInvalidate, false, false),
    CATCH_END = 105 : op2!("CATCH_END", &[], OpClass::FlushInvalidate, false, false),
    LINE = 106 : op2!("LINE", &[a(Opnd::Note32)], OpClass::Pure, false, false),
    BEGIN_CMD = 107 : op2!("BEGIN_CMD", &[a(Opnd::Site32)], OpClass::Pure, true, true),
    BEGIN_CMD_SUB = 108 : op!("BEGIN_CMD_SUB", &[a(Opnd::Site32)], OpClass::Pure, false, true, true, &[ Lower { op: OpSel::Idx(ix::BEGIN_CMD), args: &[LSel::F(0)] }, Lower { op: OpSel::Idx(ix::SUB_MARK), args: &[] } ]),
    EXPR_MARK_BEGIN = 109 : op!("EXPR_MARK_BEGIN", &[a(Opnd::Site32)], OpClass::Pure, true, true, true, &[ Lower { op: OpSel::Idx(ix::EXPR_MARK), args: &[] }, Lower { op: OpSel::Idx(ix::BEGIN_CMD), args: &[LSel::F(0)] } ]),
    BEGIN_CMD_PUSH_CONST = 110 : op!("BEGIN_CMD_PUSH_CONST", &[a(Opnd::Site32), a(Opnd::Const16)], OpClass::Pure, true, true, true, &[ Lower { op: OpSel::Idx(ix::BEGIN_CMD), args: &[LSel::F(0)] }, Lower { op: OpSel::Idx(ix::PUSH_CONST), args: &[LSel::F(1)] } ]),
    SUB_END_STORE_L_POP = 111 : op!("SUB_END_STORE_L_POP", &[a(Opnd::Slot16)], OpClass::Pure, false, true, true, &[ Lower { op: OpSel::Idx(ix::SUB_END), args: &[] }, Lower { op: OpSel::Idx(ix::STORE_LOCAL), args: &[LSel::F(0)] }, Lower { op: OpSel::Idx(ix::POP), args: &[] } ]),
    SUB_END_STORE_V_POP = 112 : op!("SUB_END_STORE_V_POP", &[a(Opnd::Const16)], OpClass::FlushInvalidate, false, true, true, &[ Lower { op: OpSel::Idx(ix::SUB_END), args: &[] }, Lower { op: OpSel::Idx(ix::STORE_VAR_POP), args: &[LSel::F(0)] } ]),
    SUB_END_RETURN = 113 : op!("SUB_END_RETURN", &[], OpClass::Pure, false, true, true, &[ Lower { op: OpSel::Idx(ix::SUB_END), args: &[] }, Lower { op: OpSel::Idx(ix::RETURN), args: &[] } ]),
    SWAP_TO_NEXT_MARK = 114 : op!("SWAP_TO_NEXT_MARK", &[], OpClass::Pure, false, true, true, &[ Lower { op: OpSel::Idx(ix::NOP), args: &[] }, Lower { op: OpSel::Idx(ix::NEXT_MARK), args: &[] } ]),
    NEXT_MARK_BEGIN_CMD = 115 : op!("NEXT_MARK_BEGIN_CMD", &[a(Opnd::Site32)], OpClass::Pure, true, true, true, &[ Lower { op: OpSel::Idx(ix::NEXT_MARK), args: &[] }, Lower { op: OpSel::Idx(ix::BEGIN_CMD), args: &[LSel::F(0)] } ]),
    BEGIN_CMD_INCR_L_POP = 116 : op!("BEGIN_CMD_INCR_L_POP", &[a(Opnd::Site32), a(Opnd::Slot16), a(Opnd::Imm64)], OpClass::Pure, true, true, true, &[ Lower { op: OpSel::Idx(ix::BEGIN_CMD), args: &[LSel::F(0)] }, Lower { op: OpSel::Idx(ix::INCR_LOCAL), args: &[LSel::F(1), LSel::F(2)] }, Lower { op: OpSel::Idx(ix::POP), args: &[] } ]),
    BEGIN_CMD_INCR_V_POP = 117 : op!("BEGIN_CMD_INCR_V_POP", &[a(Opnd::Site32), a(Opnd::Const16), a(Opnd::Imm64)], OpClass::FlushInvalidate, true, true, true, &[ Lower { op: OpSel::Idx(ix::BEGIN_CMD), args: &[LSel::F(0)] }, Lower { op: OpSel::Idx(ix::INCR_VAR), args: &[LSel::F(1), LSel::F(2)] }, Lower { op: OpSel::Idx(ix::POP), args: &[] } ]),
    FOR_NEXT_INCR_L = 118 : op!("FOR_NEXT_INCR_L", &[ a(Opnd::Site32), a(Opnd::Slot16), a(Opnd::Imm32), p(Opnd::Target32, "-> ") ], OpClass::Pure, true, true, true, &[ Lower { op: OpSel::Idx(ix::NOP), args: &[] }, Lower { op: OpSel::Idx(ix::NEXT_MARK), args: &[] }, Lower { op: OpSel::Idx(ix::BEGIN_CMD), args: &[LSel::F(0)] }, Lower { op: OpSel::Idx(ix::INCR_LOCAL), args: &[LSel::F(1), LSel::FI64(2)] }, Lower { op: OpSel::Idx(ix::POP), args: &[] }, Lower { op: OpSel::Idx(ix::JUMP), args: &[LSel::F(3)] } ]),
    FOR_NEXT_INCR_V = 119 : op!("FOR_NEXT_INCR_V", &[ a(Opnd::Site32), a(Opnd::Const16), a(Opnd::Imm32), p(Opnd::Target32, "-> ") ], OpClass::Pure, true, true, true, &[ Lower { op: OpSel::Idx(ix::NOP), args: &[] }, Lower { op: OpSel::Idx(ix::NEXT_MARK), args: &[] }, Lower { op: OpSel::Idx(ix::BEGIN_CMD), args: &[LSel::F(0)] }, Lower { op: OpSel::Idx(ix::INCR_VAR), args: &[LSel::F(1), LSel::FI64(2)] }, Lower { op: OpSel::Idx(ix::POP), args: &[] }, Lower { op: OpSel::Idx(ix::JUMP), args: &[LSel::F(3)] } ]),
    FOREACH_NEXT_CLOSE = 120 : op!("FOREACH_NEXT_CLOSE", &[a(Opnd::Info32), p(Opnd::Target32, "-> ")], OpClass::FlushInvalidate, false, true, true, &[ Lower { op: OpSel::Idx(ix::NOP), args: &[] }, Lower { op: OpSel::Idx(ix::FOREACH_NEXT), args: &[LSel::F(0), LSel::F(1)] } ]),
    SET_SS_ADD = 121 : op!("SET_SS_ADD", &[ a(Opnd::Site32), a(Opnd::Site32), a(Opnd::Slot16), a(Opnd::Slot16), p(Opnd::Slot16, "-> ") ], OpClass::Pure, false, true, true, &[ Lower { op: OpSel::Idx(ix::BEGIN_CMD), args: &[LSel::F(0)] }, Lower { op: OpSel::Idx(ix::SUB_MARK), args: &[] }, Lower { op: OpSel::Idx(ix::BEGIN_CMD), args: &[LSel::F(1)] }, Lower { op: OpSel::Idx(ix::ADD_SS), args: &[LSel::F(2), LSel::F(3)] }, Lower { op: OpSel::Idx(ix::SUB_END), args: &[] }, Lower { op: OpSel::Idx(ix::STORE_LOCAL), args: &[LSel::F(4)] }, Lower { op: OpSel::Idx(ix::POP), args: &[] } ]),
    SET_VV_ADD = 122 : op!("SET_VV_ADD", &[ a(Opnd::Site32), a(Opnd::Site32), a(Opnd::Const16), a(Opnd::Const16), p(Opnd::Const16, "-> ") ], OpClass::FlushInvalidate, false, true, true, &[ Lower { op: OpSel::Idx(ix::BEGIN_CMD), args: &[LSel::F(0)] }, Lower { op: OpSel::Idx(ix::SUB_MARK), args: &[] }, Lower { op: OpSel::Idx(ix::BEGIN_CMD), args: &[LSel::F(1)] }, Lower { op: OpSel::Idx(ix::LOAD_VAR), args: &[LSel::F(2)] }, Lower { op: OpSel::Idx(ix::LOAD_VAR), args: &[LSel::F(3)] }, Lower { op: OpSel::Idx(ix::ADD), args: &[] }, Lower { op: OpSel::Idx(ix::SUB_END), args: &[] }, Lower { op: OpSel::Idx(ix::STORE_VAR_POP), args: &[LSel::F(4)] } ]),
    PUSH_CONST_SUB = 123 : op!("PUSH_CONST_SUB", &[a(Opnd::Const16)], OpClass::Pure, false, true, true, &[ Lower { op: OpSel::Idx(ix::PUSH_CONST), args: &[LSel::F(0)] }, Lower { op: OpSel::Idx(ix::SUB_MARK), args: &[] } ]),
    SUB_MARK_BEGIN = 124 : op!("SUB_MARK_BEGIN", &[a(Opnd::Site32)], OpClass::Pure, true, true, true, &[ Lower { op: OpSel::Idx(ix::SUB_MARK), args: &[] }, Lower { op: OpSel::Idx(ix::BEGIN_CMD), args: &[LSel::F(0)] } ]),
    EXPR_MARK_BEGIN_PUSH = 125 : op!("EXPR_MARK_BEGIN_PUSH", &[a(Opnd::Site32), a(Opnd::Const16)], OpClass::Pure, true, true, true, &[ Lower { op: OpSel::Idx(ix::EXPR_MARK), args: &[] }, Lower { op: OpSel::Idx(ix::BEGIN_CMD), args: &[LSel::F(0)] }, Lower { op: OpSel::Idx(ix::PUSH_CONST), args: &[LSel::F(1)] } ]),
    SUB_SI = 126 : op!("SUB_SI", &[a(Opnd::Slot16), a(Opnd::Imm64)], OpClass::Pure, false, true, true, &[ Lower { op: OpSel::Idx(ix::LOAD_LOCAL), args: &[LSel::F(0)] }, Lower { op: OpSel::Idx(ix::PUSH_INT), args: &[LSel::F(1)] }, Lower { op: OpSel::Idx(ix::SUB), args: &[] } ]),
    SUB_SS = 127 : op!("SUB_SS", &[a(Opnd::Slot16), a(Opnd::Slot16)], OpClass::Pure, false, true, true, &[ Lower { op: OpSel::Idx(ix::LOAD_LOCAL), args: &[LSel::F(0)] }, Lower { op: OpSel::Idx(ix::LOAD_LOCAL), args: &[LSel::F(1)] }, Lower { op: OpSel::Idx(ix::SUB), args: &[] } ]),
    SUB_END_DYNCALL = 128 : op!("SUB_END_DYNCALL", &[a(Opnd::Count16)], OpClass::FlushInvalidate, false, true, true, &[ Lower { op: OpSel::Idx(ix::SUB_END), args: &[] }, Lower { op: OpSel::Idx(ix::DYNCALL), args: &[LSel::F(0)] } ]),
    SUB_END_CALL = 129 : op!("SUB_END_CALL", &[a(Opnd::Count16), a(Opnd::Count16)], OpClass::FlushInvalidate, false, true, true, &[ Lower { op: OpSel::Idx(ix::SUB_END), args: &[] }, Lower { op: OpSel::Idx(ix::CALL), args: &[LSel::F(0), LSel::F(1)] } ]),
    SUB_END_ADD = 130 : op!("SUB_END_ADD", &[], OpClass::Pure, false, true, true, &[ Lower { op: OpSel::Idx(ix::SUB_END), args: &[] }, Lower { op: OpSel::Idx(ix::ADD), args: &[] } ]),
    INCR_V_STACK = 131 : op0!("INCR_V_STACK", &[a(Opnd::Const32)], OpClass::FlushInvalidate),
    SUB_END_INCR_V_STACK = 132 : op!("SUB_END_INCR_V_STACK", &[a(Opnd::Const16)], OpClass::FlushInvalidate, false, true, true, &[ Lower { op: OpSel::Idx(ix::SUB_END), args: &[] }, Lower { op: OpSel::Idx(ix::INCR_V_STACK), args: &[LSel::F(0)] } ]),
    INCR_L_STACK = 133 : op0!("INCR_L_STACK", &[a(Opnd::Slot32)], OpClass::Pure),
    SUB_END_INCR_L_STACK = 134 : op!("SUB_END_INCR_L_STACK", &[a(Opnd::Slot16)], OpClass::Pure, false, true, true, &[ Lower { op: OpSel::Idx(ix::SUB_END), args: &[] }, Lower { op: OpSel::Idx(ix::INCR_L_STACK), args: &[LSel::F(0)] } ]),
    BODY_MARK = 135 : op0!("BODY_MARK", &[], OpClass::Pure),
    NEXT_MARK = 136 : op0!("NEXT_MARK", &[], OpClass::Pure),
    SUB_MARK = 137 : op0!("SUB_MARK", &[], OpClass::Pure),
    SUB_END = 138 : op0!("SUB_END", &[], OpClass::Pure),
    EXPR_MARK = 139 : op0!("EXPR_MARK", &[], OpClass::Pure),
    NOP = 140 : op2!("NOP", &[], OpClass::Pure, false, false),
    EVAL_EXPR_COND = 141 : op0!("EVAL_EXPR_COND", &[], OpClass::FlushOnly),
    EXPR_FOLD_ERROR = 142 : op0!("EXPR_FOLD_ERROR", &[ a(Opnd::Const16), p(Opnd::Const32, "c"), p(Opnd::Const32, "c") ], OpClass::Pure),
    INCR_LOCAL_LOCAL = 143 : op0!("INCR_LOCAL_LOCAL", &[a(Opnd::Slot32), a(Opnd::Slot32)], OpClass::Pure),
    STORE_VAR_STK = 144 : op0!("STORE_VAR_STK", &[], OpClass::FlushInvalidate),
    COND_MARK = 145 : op0!("COND_MARK", &[], OpClass::FlushInvalidate),
    LOOP_COND = 146 : op0!("LOOP_COND", &[p(Opnd::Target32, "start="), p(Opnd::Target32, "end=")], OpClass::Pure),
    REVERSE = 147 : op0!("REVERSE", &[a(Opnd::Count16)], OpClass::Pure),
}

pub const OP_COUNT: usize = OPS.len();

macro_rules! to_field_u64 {
    ($f:ident, f64) => {
        (*$f).to_bits()
    };
    ($f:ident, $t:tt) => {
        *$f as u64
    };
}

macro_rules! from_field_u64 {
    ($g:expr, f64) => {
        f64::from_bits($g)
    };
    ($g:expr, $t:tt) => {
        $g as $t
    };
}

/// One row per variant: `(variant, dense index, fields)`. The same list
/// drives [`decompose`] and [`compose`], so the join cannot drift.
macro_rules! dense_op_tables {
    (
        tuple { $( ( $tv:ident, $ti:literal, [ $($tf:ident : $tt:tt),* ] ) )* }
        struct { $( ( $sv:ident, $si:literal, { $($sf:ident : $st:tt),* } ) )* }
        unit { $( ( $uv:ident, $ui:literal ) )* }
    ) => {
        /// (dense index, payload fields as u64 — f64 rides `to_bits`).
        /// Exhaustive: a variant without an arm fails to compile.
        pub fn decompose(op: &OpCode) -> (OpIdx, [u64; 5]) {
            match op {
                $( OpCode::$tv( $($tf),* ) => {
                    let fields = [$( to_field_u64!($tf, $tt) ),*];
                    let mut out = [0u64; 5];
                    out[..fields.len()].copy_from_slice(&fields);
                    ($ti, out)
                } )*
                $( OpCode::$sv { $($sf),* } => {
                    let fields = [$( to_field_u64!($sf, $st) ),*];
                    let mut out = [0u64; 5];
                    out[..fields.len()].copy_from_slice(&fields);
                    ($si, out)
                } )*
                $( OpCode::$uv => ($ui, [0, 0, 0, 0, 0]), )*
            }
        }

        /// [`decompose`]'s inverse — round-trip verified by the census test.
        /// Exhaustive: a variant without an arm fails to compile.
        pub fn compose(idx: OpIdx, f: &[u64; 5]) -> Option<OpCode> {
            let mut vals = f.iter().copied().chain([0; 5]);
            Some(match idx {
                $( $ti => OpCode::$tv($( from_field_u64!(vals.next().unwrap_or(0), $tt) ),*), )*
                $( $si => OpCode::$sv { $($sf: from_field_u64!(vals.next().unwrap_or(0), $st)),* }, )*
                $( $ui => OpCode::$uv, )*
                _ => return None,
            })
        }
    };
}

dense_op_tables! {
    tuple {
        (PushConst, 0, [a0: u16])
        (PushConstWide, 1, [a0: u32])
        (PushInt, 3, [a0: i64])
        (PushFloat, 4, [a0: f64])
        (LoadVar, 9, [a0: u32])
        (StoreVar, 10, [a0: u32])
        (StoreVarPop, 11, [a0: u16])
        (LoadLocal, 12, [a0: u32])
        (StoreLocal, 13, [a0: u32])
        (StoreLocalPop, 14, [a0: u16])
        (LoadArrayElem, 15, [a0: u16])
        (StoreArrayElem, 16, [a0: u16])
        (IncrVar, 17, [a0: u32, a1: i64])
        (IncrVarPop, 18, [a0: u16, a1: i64])
        (IncrLocal, 19, [a0: u32, a1: i64])
        (IncrLocalPop, 20, [a0: u16, a1: i64])
        (AppendVar, 21, [a0: u16])
        (UnsetVar, 22, [a0: u16])
        (VarExists, 23, [a0: u16])
        (PushFrame, 24, [a0: u16])
        (Global, 27, [a0: u16])
        (Jump, 28, [a0: u32])
        (JumpTrue, 29, [a0: u32])
        (JumpFalse, 30, [a0: u32])
        (ReturnCode, 40, [a0: i32])
        (Exit, 41, [a0: i32])
        (LappendLocal, 44, [a0: u32])
        (LappendVar, 45, [a0: u32])
        (LappendVarVar, 46, [a0: u16, a1: u16])
        (LappendSlotSlot, 47, [a0: u16, a1: u16])
        (AddSlotSlot, 49, [a0: u16, a1: u16])
        (AddSlotImm, 50, [a0: u16, a1: i64])
        (CmpSlotSlot, 51, [a0: u16, a1: u16, a2: u8])
        (CmpSlotImm, 52, [a0: u16, a1: i64, a2: u8])
        (AddVarVar, 53, [a0: u16, a1: u16])
        (AddVarImm, 54, [a0: u16, a1: i64])
        (CmpVarVar, 55, [a0: u16, a1: u16, a2: u8])
        (CmpVarImm, 56, [a0: u16, a1: i64, a2: u8])
        (CmpSlotSlotJumpTrue, 57, [a0: u16, a1: u16, a2: u8, a3: u32])
        (CmpSlotSlotJumpFalse, 58, [a0: u16, a1: u16, a2: u8, a3: u32])
        (CmpSlotImmJumpTrue, 59, [a0: u16, a1: i64, a2: u8, a3: u32])
        (CmpSlotImmJumpFalse, 60, [a0: u16, a1: i64, a2: u8, a3: u32])
        (CmpVarVarJumpTrue, 61, [a0: u16, a1: u16, a2: u8, a3: u32])
        (CmpVarVarJumpFalse, 62, [a0: u16, a1: u16, a2: u8, a3: u32])
        (CmpVarImmJumpTrue, 63, [a0: u16, a1: i64, a2: u8, a3: u32])
        (CmpVarImmJumpFalse, 64, [a0: u16, a1: i64, a2: u8, a3: u32])
        (Concat, 87, [a0: u16])
        (MakeList, 88, [a0: u16])
        (CatchStart, 104, [a0: u32])
        (Line, 106, [a0: u32])
        (BeginCmd, 107, [a0: u32])
        (BeginCmdSubMark, 108, [a0: u32])
        (ExprMarkBeginCmd, 109, [a0: u32])
        (BeginCmdPushConst, 110, [a0: u32, a1: u16])
        (SubEndStoreLocalPop, 111, [a0: u16])
        (SubEndStoreVarPop, 112, [a0: u16])
        (NextMarkBeginCmd, 115, [a0: u32])
        (BeginCmdIncrLocalPop, 116, [a0: u32, a1: u16, a2: i64])
        (BeginCmdIncrVarPop, 117, [a0: u32, a1: u16, a2: i64])
        (ForNextIncrLocal, 118, [a0: u32, a1: u16, a2: i32, a3: u32])
        (ForNextIncrVar, 119, [a0: u32, a1: u16, a2: i32, a3: u32])
        (ForeachNextClose, 120, [a0: u32, a1: u32])
        (PushConstSubMark, 123, [a0: u16])
        (SubMarkBeginCmd, 124, [a0: u32])
        (ExprMarkBeginPushConst, 125, [a0: u32, a1: u16])
        (SubSlotImm, 126, [a0: u16, a1: i64])
        (SubSlotSlot, 127, [a0: u16, a1: u16])
        (SubEndDynCall, 128, [a0: u16])
        (IncrVarStack, 131, [a0: u32])
        (SubEndIncrVarStack, 132, [a0: u16])
        (IncrLocalStack, 133, [a0: u32])
        (SubEndIncrLocalStack, 134, [a0: u16])
        (ExprFoldError, 142, [a0: u16, a1: u32, a2: u32])
        (IncrLocalLocal, 143, [a0: u32, a1: u32])
        (Reverse, 147, [a0: u16])
    }
    struct {
        (UpVar, 26, {level: u16, src: u16, dst: u16})
        (LoopEnter, 31, {cont: u32, brk: u32})
        (ForeachStart, 33, {info: u32, next: u32, end: u32})
        (ForeachNext, 34, {info: u32, body: u32})
        (Call, 96, {cmd_id: u16, argc: u32})
        (CallExpand, 97, {cmd_id: u16, argc: u32})
        (DynCall, 98, {argc: u32})
        (DynCallExpand, 99, {argc: u32})
        (CallProc, 100, {proc_id: u16, argc: u16})
        (TailCallProc, 101, {proc_id: u16, argc: u16})
        (SlotSetAddSS, 121, {set_site: u32, expr_site: u32, a: u16, b: u16, dst: u16})
        (VarSetAddVV, 122, {set_site: u32, expr_site: u32, a: u16, b: u16, dst: u16})
        (SubEndCall, 129, {cmd_id: u16, argc: u16})
        (LoopCond, 146, {start: u32, end: u32})
    }
    unit {
        (PushEmpty, 2)
        (PushTrue, 5)
        (PushFalse, 6)
        (Pop, 7)
        (Dup, 8)
        (PopFrame, 25)
        (LoopExit, 32)
        (ForeachCollect, 35)
        (ForeachEnd, 36)
        (Break, 37)
        (Continue, 38)
        (Return, 39)
        (Add, 42)
        (Sub, 43)
        (BodyMarkFramed, 48)
        (Mul, 65)
        (Div, 66)
        (Mod, 67)
        (Pow, 68)
        (Neg, 69)
        (Eq, 70)
        (Ne, 71)
        (Lt, 72)
        (Gt, 73)
        (Le, 74)
        (Ge, 75)
        (StrEq, 76)
        (StrNe, 77)
        (And, 78)
        (Or, 79)
        (Not, 80)
        (BitAnd, 81)
        (BitOr, 82)
        (BitXor, 83)
        (BitNot, 84)
        (Shl, 85)
        (Shr, 86)
        (ListAppend, 89)
        (ListIndex, 90)
        (ListLength, 91)
        (StrLen, 92)
        (StrIndex, 93)
        (ExpandList, 94)
        (ExpandMark, 95)
        (EvalScript, 102)
        (EvalExpr, 103)
        (CatchEnd, 105)
        (SubEndReturn, 113)
        (SwapToNextMark, 114)
        (SubEndAdd, 130)
        (BodyMark, 135)
        (NextMark, 136)
        (SubMark, 137)
        (SubEnd, 138)
        (ExprMark, 139)
        (Nop, 140)
        (EvalExprCond, 141)
        (StoreVarStk, 144)
        (CondMark, 145)
    }
}

/// The row for `op`.
pub fn spec_of(op: &OpCode) -> &'static OpSpec {
    let (idx, _) = decompose(op);
    &OPS[idx as usize]
}

/// The value-stack effect of one instruction: how many words it consumes
/// and produces.  `None` = the count depends on runtime state (a `{*}`
/// expansion, a foreach group count) or the op never falls through and is
/// not part of a stack-discipline walk.
///
/// This is the ISA's single source for stack effects: consumers (the JIT
/// passes, fusion validation) must not carry their own per-op copies.
/// The exhaustive match makes a new [`OpCode`] variant a compile error
/// here instead of a silent `(0, 0)` default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StackEffect {
    pub pops: u32,
    pub pushes: u32,
}

impl StackEffect {
    pub const fn new(pops: u32, pushes: u32) -> Self {
        StackEffect { pops, pushes }
    }

    /// Net depth change (`pushes - pops`).
    pub const fn net(self) -> i64 {
        self.pushes as i64 - self.pops as i64
    }
}

macro_rules! stack_rows {
    ($op:expr, $($pat:pat => $body:expr),* $(,)?) => {
        match $op {
            $($pat => $body,)*
        }
    };
}

pub fn stack_effect(op: &OpCode) -> Option<StackEffect> {
    use OpCode as O;
    let e = |pops, pushes| Some(StackEffect::new(pops, pushes));
    stack_rows!(op,
        O::PushConst(_) | O::PushConstWide(_) | O::PushEmpty | O::PushInt(_) | O::PushFloat(_) | O::PushTrue | O::PushFalse => e(0, 1),
        O::Pop => e(1, 0),
        O::Dup => e(1, 2),
        O::Reverse(n) => e(u32::from(*n), u32::from(*n)),
        O::LoadVar(_) | O::LoadLocal(_) | O::LoadArrayElem(_) => e(0, 1),
        O::StoreVar(_) | O::StoreLocal(_) => e(1, 1),
        O::StoreVarPop(_) | O::StoreLocalPop(_) => e(1, 0),
        O::StoreVarStk => e(2, 1),
        O::StoreArrayElem(_) => e(1, 0),
        O::IncrVar(_, _) | O::IncrLocal(_, _) | O::IncrLocalLocal(_, _) => e(0, 1),
        O::IncrVarPop(_, _) | O::IncrLocalPop(_, _) => e(0, 0),
        O::AppendVar(_) => e(1, 1),
        O::VarExists(_) => e(0, 1),
        O::UnsetVar(_) => None,
        O::PushFrame(_) | O::PopFrame | O::UpVar { .. } | O::Global(_) => e(0, 0),
        O::Jump(_) | O::LoopEnter { .. } | O::LoopCond { .. } | O::LoopExit => e(0, 0),
        O::JumpTrue(_) | O::JumpFalse(_) => e(1, 0),
        O::ForeachStart { .. } => None,
        O::ForeachNext { .. } => e(0, 0),
        O::ForeachCollect => e(1, 0),
        O::ForeachEnd => e(0, 1),
        O::Break | O::Continue => e(0, 0),
        O::Return => e(1, 0),
        O::ReturnCode(_) | O::Exit(_) => e(0, 0),
        O::Add | O::Sub | O::Mul | O::Div | O::Mod | O::Pow => e(2, 1),
        O::LappendLocal(_) | O::LappendVar(_) => e(1, 1),
        O::LappendVarVar(_, _) | O::LappendSlotSlot(_, _) => e(0, 0),
        O::BodyMarkFramed => e(0, 0),
        O::AddSlotSlot(_, _) | O::AddSlotImm(_, _)
        | O::CmpSlotSlot(_, _, _) | O::CmpSlotImm(_, _, _)
        | O::AddVarVar(_, _) | O::AddVarImm(_, _)
        | O::CmpVarVar(_, _, _) | O::CmpVarImm(_, _, _)
        | O::SubSlotImm(_, _) | O::SubSlotSlot(_, _) => e(0, 1),
        O::CmpSlotSlotJumpTrue(_, _, _, _) | O::CmpSlotSlotJumpFalse(_, _, _, _)
        | O::CmpSlotImmJumpTrue(_, _, _, _) | O::CmpSlotImmJumpFalse(_, _, _, _)
        | O::CmpVarVarJumpTrue(_, _, _, _) | O::CmpVarVarJumpFalse(_, _, _, _)
        | O::CmpVarImmJumpTrue(_, _, _, _) | O::CmpVarImmJumpFalse(_, _, _, _) => e(0, 0),
        O::ExprFoldError(_, _, _) => e(0, 1),
        O::Neg => e(1, 1),
        O::Eq | O::Ne | O::Lt | O::Gt | O::Le | O::Ge | O::StrEq | O::StrNe
        | O::And | O::Or | O::BitAnd | O::BitOr | O::BitXor | O::Shl | O::Shr => e(2, 1),
        O::Not | O::BitNot => e(1, 1),
        O::Concat(n) => e(*n as u32, 1),
        O::MakeList(n) => e(*n as u32, 1),
        O::ListAppend | O::ListIndex | O::StrIndex => e(2, 1),
        O::ListLength | O::StrLen => e(1, 1),
        O::ExpandList => None,
        O::ExpandMark => e(0, 0),
        O::Call { argc, .. } | O::DynCall { argc } => e(*argc, 1),
        O::CallExpand { .. } | O::DynCallExpand { .. } => None,
        O::CallProc { argc, .. } => e(u32::from(*argc), 1),
        O::TailCallProc { argc, .. } => e(u32::from(*argc), 0),
        O::EvalScript | O::EvalExpr | O::EvalExprCond => e(1, 1),
        O::CatchStart(_) => e(0, 0),
        O::CatchEnd => None,
        O::Line(_) | O::BeginCmd(_) | O::BeginCmdSubMark(_) | O::ExprMarkBeginCmd(_) => e(0, 0),
        O::BeginCmdPushConst(_, _) => e(0, 1),
        O::SubEndStoreLocalPop(_) | O::SubEndStoreVarPop(_) | O::SubEndReturn => e(1, 0),
        O::SwapToNextMark | O::NextMarkBeginCmd(_) => e(0, 0),
        O::BeginCmdIncrLocalPop(_, _, _) | O::BeginCmdIncrVarPop(_, _, _) => e(0, 0),
        O::ForNextIncrLocal(_, _, _, _) | O::ForNextIncrVar(_, _, _, _) => e(0, 0),
        O::ForeachNextClose(_, _) => e(0, 0),
        O::SlotSetAddSS { .. } | O::VarSetAddVV { .. } => e(0, 0),
        O::PushConstSubMark(_) => e(0, 1),
        O::SubMarkBeginCmd(_) => e(0, 0),
        O::ExprMarkBeginPushConst(_, _) => e(0, 1),
        O::SubEndDynCall(argc) | O::SubEndCall { argc, .. } => e(u32::from(*argc), 1),
        O::SubEndAdd => e(2, 1),
        O::BodyMark | O::NextMark | O::CondMark | O::SubMark | O::SubEnd | O::ExprMark | O::Nop => e(0, 0),
        O::IncrVarStack(_) | O::IncrLocalStack(_) | O::SubEndIncrVarStack(_) | O::SubEndIncrLocalStack(_) => e(1, 1),
    )
}

/// Expand one fused op into its canonical window (the old `expand_into`);
/// `false` = not fused (copy verbatim).
pub fn expand_into(op: &OpCode, out: &mut Vec<OpCode>) -> bool {
    let (idx, f) = decompose(op);
    let spec = &OPS[idx as usize];
    if spec.lowers.is_empty() {
        return false;
    }
    let pick = |sel: &LSel| -> u64 {
        match *sel {
            LSel::F(k) => f[k as usize],
            LSel::FI64(k) => (f[k as usize] as u32 as i32) as i64 as u64,
            LSel::K16(v) => v as u64,
            LSel::K64(v) => v as u64,
        }
    };
    for low in spec.lowers {
        let mut nf = [0u64; 5];
        for (k, sel) in low.args.iter().enumerate() {
            nf[k] = pick(sel);
        }
        let target = match low.op {
            OpSel::Idx(i) => i,
            OpSel::CmpOf(k) => CMP_OPS[(f[k as usize] as usize).min(5)],
        };
        out.push(compose(target, &nf).expect("OPS lowers target is a valid index"));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::opcode::OpCode;

    /// One representative per variant, in `ix` order (the census the
    /// table invariant tests run over). Fixture rows are `(idx, 5 fields)`
    /// in `data/ops_census.txt`, decoded through [`compose`].
    fn census() -> Vec<OpCode> {
        crate::bytecode::tests::parse_ops(include_str!("data/ops_census.txt"))
    }

    /// decompose/compose/OPS must agree three ways: every variant has a
    /// unique dense index inside the table, the row's field count matches
    /// the payload, and compose(decompose(op)) rebuilds the op exactly.
    #[test]
    fn census_round_trip() {
        let mut seen = std::collections::HashSet::new();
        for op in census() {
            let (idx, fields) = decompose(&op);
            assert!((idx as usize) < OPS.len(), "index {} out of table", idx);
            assert!(seen.insert(idx), "duplicate index {}", idx);
            let spec = &OPS[idx as usize];
            assert!(!spec.name.is_empty());
            for k in 0..5 {
                if fields[k] != 0 {
                    assert!(k < spec.args.len(), "{}: arg count", spec.name);
                }
            }
            let back = compose(idx, &fields).expect("compose");
            assert_eq!(back, op, "compose(decompose(op)) != op");
        }
        assert_eq!(seen.len(), OPS.len(), "census must cover every row");
    }

    /// Byte-exact disassembly: the table-driven Display must reproduce the
    /// per-variant formatting the pre-table implementation printed
    /// (captured at the D2 baseline; any delta is a formatting regression).
    #[test]
    fn display_golden() {
        let golden: Vec<&str> = include_str!("data/ops_display_golden.txt")
            .lines()
            .collect();
        let census = census();
        assert_eq!(census.len(), golden.len());
        for (op, want) in census.iter().zip(golden) {
            assert_eq!(&op.to_string(), want, "Display drifted");
        }
    }

    /// Every fused op must carry a statically known stack effect, and its
    /// net depth change must equal the canonical expansion's net change.
    /// This is the context invariant behind the statement/value fusion
    /// families: a fused op that leaves a different number of words than
    /// the window it replaces silently corrupts every surrounding value
    /// context.
    #[test]
    fn fused_effects_match_expansion() {
        for op in census() {
            let spec = spec_of(&op);
            if !spec.fused {
                continue;
            }
            let fused = stack_effect(&op).expect("fused op has a static stack effect");
            let mut window = Vec::new();
            assert!(expand_into(&op, &mut window), "{}: no expansion", spec.name);
            let net: i64 = window
                .iter()
                .map(|low| stack_effect(low).expect("expansion op has effect").net())
                .sum();
            assert_eq!(fused.net(), net, "{}: fused vs expansion net", spec.name);
        }
    }
}
