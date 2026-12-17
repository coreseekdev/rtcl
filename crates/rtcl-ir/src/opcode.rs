//! OpCode instruction set for the rtcl virtual machine.
//!
//! Instructions are organised into tiers:
//!
//! - **Primitive opcodes** — stack manipulation, variables, arithmetic,
//!   comparison, logical and bitwise operations, control flow (jumps, loops,
//!   return, break/continue).  These are executed directly by the VM dispatch
//!   loop with no interpreter callback.
//!
//! - **Call** — invoke a *known* command by numeric ID.  The command ID
//!   space is split into two ranges: `0..127` for standard library commands
//!   and `128..` for extension / platform-dependent commands.  The VM
//!   dispatches through a function-pointer table (no HashMap lookup).
//!
//! - **DynCall** — invoke a command whose name is on the stack.  Used when
//!   the command name cannot be resolved at compile time.
//!
//! ## Loop management
//!
//! Loops are bracketed by `LoopEnter` / `LoopExit`.  The VM maintains a loop
//! stack so that `Break` / `Continue` opcodes (or corresponding errors from
//! `EvalScript`) can be resolved to the correct jump targets.

use core::fmt;

// ---------------------------------------------------------------------------
// Command-ID enumeration — shared between compiler and VM
// ---------------------------------------------------------------------------

macro_rules! cmd_ids {
    ($( $variant:ident = $id:literal => $name:literal, )*) => {
        /// Unified command IDs for built-in commands dispatched via `Call`.
        ///
        /// IDs `0..127` are standard library commands (always available).
        /// IDs `128..` are extension / platform commands (may be gated by features).
        ///
        /// **Do not reorder** existing entries without updating the interpreter's
        /// registration code.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[repr(u16)]
        pub enum CmdId {
            $( $variant = $id, )*
        }

        impl CmdId {
            /// Whether this ID refers to an extension / platform command (ID >= 128).
            pub fn is_extension(self) -> bool {
                (self as u16) >= 128
            }

            /// Try to map a command name to its numeric ID.
            pub fn from_name(name: &str) -> Option<Self> {
                Some(match name {
                    $( $name => Self::$variant, )*
                    _ => return None,
                })
            }
        }
    };
}

cmd_ids! {
    // === Standard library (0..127) ==========================================
    // -- Language commands (complex, still need interp callback) --------------
    Foreach = 0 => "foreach",
    Switch = 1 => "switch",
    Try = 2 => "try",
    Catch = 3 => "catch",
    Proc = 4 => "proc",
    Rename = 5 => "rename",
    Eval = 6 => "eval",
    Apply = 7 => "apply",
    Uplevel = 8 => "uplevel",
    Upvar = 9 => "upvar",
    Global = 10 => "global",
    Unset = 11 => "unset",
    Subst = 12 => "subst",
    Info = 13 => "info",
    Error = 14 => "error",
    Tailcall = 15 => "tailcall",
    Append = 16 => "append",
    // -- Standard data-manipulation commands ----------------------------------
    StringCmd = 32 => "string",
    List = 33 => "list",
    Llength = 34 => "llength",
    Lindex = 35 => "lindex",
    Lappend = 36 => "lappend",
    Lrange = 37 => "lrange",
    Lsearch = 38 => "lsearch",
    Lsort = 39 => "lsort",
    Linsert = 40 => "linsert",
    Lreplace = 41 => "lreplace",
    Lassign = 42 => "lassign",
    Lrepeat = 43 => "lrepeat",
    Lreverse = 44 => "lreverse",
    Concat = 45 => "concat",
    Split = 46 => "split",
    Join = 47 => "join",
    Lmap = 48 => "lmap",
    Lset = 49 => "lset",
    Dict = 50 => "dict",
    Array = 51 => "array",
    Format = 52 => "format",
    Scan = 53 => "scan",
    Range = 54 => "range",
    Time = 55 => "time",
    Timerate = 56 => "timerate",
    Clock = 57 => "clock",
    Package = 58 => "package",
    // === Extension / platform (128..) =======================================
    Puts = 128 => "puts",
    Source = 129 => "source",
    File = 130 => "file",
    Glob = 131 => "glob",
    Regexp = 132 => "regexp",
    Regsub = 133 => "regsub",
    Disassemble = 134 => "disassemble",
    Open = 135 => "open",
    Close = 136 => "close",
    Read = 137 => "read",
    Gets = 138 => "gets",
    Seek = 139 => "seek",
    Tell = 140 => "tell",
    Eof = 141 => "eof",
    Flush = 142 => "flush",
    Fconfigure = 143 => "fconfigure",
    Pid = 144 => "pid",
    Exec = 145 => "exec",
    Namespace = 59 => "namespace",
    Variable = 60 => "variable",
    After = 61 => "after",
    Vwait = 62 => "vwait",
    Update = 63 => "update",
    InterpCmd = 64 => "interp",
}

// ---------------------------------------------------------------------------
// OpCode — the instruction set
// ---------------------------------------------------------------------------

pub use crate::opspec::OpCode;

impl fmt::Display for OpCode {
    /// Table-driven disassembly: the mnemonic and per-operand decoration
    /// come from the op's [`crate::opspec::OpSpec`] row (the single source;
    /// byte-exactness against the per-variant formatting is pinned by the
    /// `opspec::tests::display_golden` test).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (idx, fields) = crate::opspec::decompose(self);
        let spec = &crate::opspec::OPS[idx as usize];
        f.write_str(spec.name)?;
        for (arg, raw) in spec.args.iter().zip(fields.iter()) {
            f.write_str(" ")?;
            f.write_str(arg.pre)?;
            match arg.kind {
                crate::opspec::Opnd::Const16
                | crate::opspec::Opnd::Slot16
                | crate::opspec::Opnd::Count16
                | crate::opspec::Opnd::Level16 => write!(f, "{}", *raw as u16)?,
                crate::opspec::Opnd::Const32
                | crate::opspec::Opnd::Slot32
                | crate::opspec::Opnd::Count32
                | crate::opspec::Opnd::Target32
                | crate::opspec::Opnd::Site32
                | crate::opspec::Opnd::Info32
                | crate::opspec::Opnd::Note32 => write!(f, "{}", *raw as u32)?,
                crate::opspec::Opnd::Imm32 | crate::opspec::Opnd::Code32 => {
                    write!(f, "{}", *raw as u32 as i32)?
                }
                crate::opspec::Opnd::Imm64 => write!(f, "{}", *raw as i64)?,
                crate::opspec::Opnd::Cc8 => write!(f, "{}", *raw as u8)?,
                crate::opspec::Opnd::F64 => write!(f, "{}", f64::from_bits(*raw))?,
            }
            f.write_str(arg.post)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::OpCode;

    /// The dispatch loop copies an `OpCode` per executed instruction — the
    /// enum stays in its 16-byte envelope (the binding constraint is the
    /// widest payload: `u16 + i64` / `u16 + i64 + u8`).  A superinstruction
    /// needing a larger payload must either fit the envelope or pay for a
    /// side table explicitly; silently growing the enum taxes every op.
    #[test]
    fn opcode_size_budget() {
        assert!(
            core::mem::size_of::<OpCode>() <= 16,
            "OpCode grew to {} bytes",
            core::mem::size_of::<OpCode>()
        );
    }
}
