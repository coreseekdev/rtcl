//! Command registry — single-source command table, built-in registration, and
//! CmdId dispatch.

use super::eval;
use super::{Interp, InvalidationReason};
use crate::command::{CommandCategory, CommandFunc, CommandMeta};
use crate::error::{Error, ErrorCode, Result};
use crate::value::Value;
use rtcl_parser::CmdId;

use super::commands::*;
use CommandCategory::*;

/// A row in the master command table.
struct CmdEntry {
    name: &'static str,
    func: CommandFunc,
    cat: CommandCategory,
    /// `Some(id)` when the compiler can emit `Call(CmdId)` for this command.
    cmd_id: Option<u16>,
    /// Usage signature shown by `info usage`.
    usage: &'static str,
    /// One-line help text shown by `info help`.
    help: &'static str,
}

/// 内建名 → 内建 fn 的合并底表（[`Interp::canonical_builtins` 的值类型]）：
/// 全命令表一次性合并，键为表内 `&'static str`。embedded（no_std）轨
/// 保序对数探针，语义同。
pub(crate) type CanonMap = crate::interp::varmap::FxHashedMap<&'static str, CommandFunc>;

/// Master command table — single source of truth for built-in commands.
/// Both `register_builtins()` and `resolve_cmd()` are derived from this table.
/// Commands that use native VM opcodes (set, if, while, for, break, continue,
/// return, exit, expr, incr) have `cmd_id: None`.
static CMD_TABLE: &[CmdEntry] = &[
    // ── Language builtins ──────────────────────────────────────────────────
    CmdEntry {
        name: "set",
        func: misc::cmd_set,
        cat: Language,
        cmd_id: None,
        usage: "varName ?newValue?",
        help: "Read or write a variable",
    },
    CmdEntry {
        name: "if",
        func: control::cmd_if,
        cat: Language,
        cmd_id: None,
        usage: "expr1 ?then? body1 ?elseif expr2 body2 ...? ?else bodyN?",
        help: "Conditional branching",
    },
    CmdEntry {
        name: "while",
        func: loops::cmd_while,
        cat: Language,
        cmd_id: None,
        usage: "test command",
        help: "Loop while condition is true",
    },
    CmdEntry {
        name: "for",
        func: loops::cmd_for,
        cat: Language,
        cmd_id: None,
        usage: "start test next command",
        help: "C-style for loop",
    },
    CmdEntry {
        name: "break",
        func: control::cmd_break,
        cat: Language,
        cmd_id: None,
        usage: "?level?",
        help: "Break out of a loop",
    },
    // case — 8.6 遗面（9.1 已除名）：Core Profile（ext 关）不携带。
    #[cfg(feature = "ext_rtcl")]
    CmdEntry {
        name: "::rtcl::case",
        func: control::cmd_case,
        cat: Language,
        cmd_id: None,
        usage: "string ?in? ?pattern body ...?",
        help: "Obsolete glob case dispatch (tclsh 8.6 keeps it)",
    },
    CmdEntry {
        name: "coroutine",
        func: coro::cmd_coroutine,
        cat: Standard,
        cmd_id: None,
        usage: "name cmd ?arg ...?",
        help: "Create a coroutine and run its first invocation",
    },
    CmdEntry {
        name: "coroinject",
        func: coro::cmd_coroinject,
        cat: Standard,
        cmd_id: None,
        usage: "coroName cmd ?arg1 arg2 ...?",
        help: "Queue a command to run in a suspended coroutine on resume",
    },
    CmdEntry {
        name: "coroprobe",
        func: coro::cmd_coroprobe,
        cat: Standard,
        cmd_id: None,
        usage: "coroName cmd ?arg1 arg2 ...?",
        help: "Run a command in a suspended coroutine without resuming",
    },
    #[cfg(feature = "io")]
    CmdEntry {
        name: "fcopy",
        func: chan_io::cmd_fcopy,
        cat: Standard,
        cmd_id: None,
        usage: "input output ?-size size? ?-command callback?",
        help: "Copy between channels",
    },
    #[cfg(feature = "dynmod")]
    CmdEntry {
        name: "load",
        func: dynmod::cmd_load,
        cat: Extension,
        cmd_id: None,
        usage: "?-global? ?-lazy? ?--? fileName ?prefix? ?interp?",
        help: "Attach a host-declared extension module (or dlopen a binary one)",
    },
    #[cfg(not(feature = "dynmod"))]
    #[cfg(all(feature = "load-cmd", unix, not(target_arch = "wasm32")))]
    CmdEntry {
        name: "load",
        func: compat::cmd_load_dlopen,
        cat: Extension,
        cmd_id: None,
        usage: "?-global? ?-lazy? ?--? fileName ?prefix? ?interp?",
        help: "Load a binary extension (stub; no dynamic loader)",
    },
    #[cfg(feature = "net")]
    CmdEntry {
        name: "socket",
        func: chan_io::cmd_socket,
        cat: Extension,
        cmd_id: None,
        usage: "?-myaddr addr? ?-myport myport? ?-async? host port",
        help: "Open a TCP client connection",
    },
    #[cfg(feature = "dynmod")]
    CmdEntry {
        name: "unload",
        func: dynmod::cmd_unload,
        cat: Extension,
        cmd_id: None,
        usage: "?-switch ...? fileName ?prefix? ?interp?",
        help: "Detach a loaded extension module (or unload a binary one)",
    },
    #[cfg(not(feature = "dynmod"))]
    #[cfg(all(feature = "load-cmd", unix, not(target_arch = "wasm32")))]
    CmdEntry {
        name: "unload",
        func: compat::cmd_unload_dlopen,
        cat: Extension,
        cmd_id: None,
        usage: "?-switch ...? fileName ?prefix? ?interp?",
        help: "Unload a loaded extension (stub)",
    },
    CmdEntry {
        name: "yield",
        func: coro::cmd_yield,
        cat: Standard,
        cmd_id: None,
        usage: "?returnValue?",
        help: "Suspend the coroutine, returning value",
    },
    CmdEntry {
        name: "yieldto",
        func: coro::cmd_yieldto,
        cat: Standard,
        cmd_id: None,
        usage: "command ?arg ...?",
        help: "Suspend and tailcall command in the outer context",
    },
    CmdEntry {
        name: "zlib::pkgconfig",
        func: zlib::cmd_zlib_pkgconfig,
        cat: Standard,
        cmd_id: None,
        usage: "subcommand ?arg?",
        help: "zlib compile-time configuration (list/get)",
    },
    CmdEntry {
        name: "zlib",
        func: zlib::cmd_zlib,
        cat: Standard,
        cmd_id: None,
        usage: "subcommand ?arg ...?",
        help: "Checksums, compress/decompress, gzip, deflate, streams (miniz_oxide)",
    },
    CmdEntry {
        name: "binary",
        func: binary::cmd_binary,
        cat: Standard,
        cmd_id: None,
        usage: "subcommand ?arg ...?",
        help: "Convert between strings and binary data",
    },
    CmdEntry {
        name: "continue",
        func: control::cmd_continue,
        cat: Language,
        cmd_id: None,
        usage: "?level?",
        help: "Skip to next loop iteration",
    },
    CmdEntry {
        name: "return",
        func: control::cmd_return,
        cat: Language,
        cmd_id: None,
        usage: "?-code code? ?-level n? ?value?",
        help: "Return from a procedure",
    },
    CmdEntry {
        name: "exit",
        func: control::cmd_exit,
        cat: Language,
        cmd_id: None,
        usage: "?returnCode?",
        help: "Exit the interpreter",
    },
    CmdEntry {
        name: "expr",
        func: misc::cmd_expr,
        cat: Language,
        cmd_id: None,
        usage: "arg ?arg ...?",
        help: "Evaluate an expression",
    },
    CmdEntry {
        name: "incr",
        func: misc::cmd_incr,
        cat: Language,
        cmd_id: None,
        usage: "varName ?increment?",
        help: "Increment a variable",
    },
    CmdEntry {
        name: "foreach",
        func: loops::cmd_foreach,
        cat: Language,
        cmd_id: Some(CmdId::Foreach as u16),
        usage: "varList list ?varList list ...? command",
        help: "Iterate over list elements",
    },
    CmdEntry {
        name: "switch",
        func: control::cmd_switch,
        cat: Language,
        cmd_id: Some(CmdId::Switch as u16),
        usage: "?-option ...? string ?pattern body ...? ?default body?",
        help: "Pattern matching",
    },
    CmdEntry {
        name: "try",
        func: control::cmd_try,
        cat: Language,
        cmd_id: Some(CmdId::Try as u16),
        usage: "body ?handler ...? ?finally script?",
        help: "Exception handling",
    },
    CmdEntry {
        name: "catch",
        func: control::cmd_catch,
        cat: Language,
        cmd_id: Some(CmdId::Catch as u16),
        usage: "script ?resultVarName? ?optionVarName?",
        help: "Catch exceptions",
    },
    CmdEntry {
        name: "proc",
        func: proc::cmd_proc,
        cat: Language,
        cmd_id: Some(CmdId::Proc as u16),
        usage: "name args body",
        help: "Define a procedure",
    },
    CmdEntry {
        name: "rename",
        func: proc::cmd_rename,
        cat: Language,
        cmd_id: Some(CmdId::Rename as u16),
        usage: "oldName newName",
        help: "Rename or delete a command",
    },
    CmdEntry {
        name: "eval",
        func: proc::cmd_eval,
        cat: Language,
        cmd_id: Some(CmdId::Eval as u16),
        usage: "arg ?arg ...?",
        help: "Evaluate a Tcl script",
    },
    CmdEntry {
        name: "apply",
        func: proc::cmd_apply,
        cat: Language,
        cmd_id: Some(CmdId::Apply as u16),
        usage: "lambdaExpr ?arg ...?",
        help: "Apply an anonymous function",
    },
    CmdEntry {
        name: "uplevel",
        func: proc::cmd_uplevel,
        cat: Language,
        cmd_id: Some(CmdId::Uplevel as u16),
        usage: "?level? command ?arg ...?",
        help: "Execute in caller's scope",
    },
    CmdEntry {
        name: "upvar",
        func: proc::cmd_upvar,
        cat: Language,
        cmd_id: Some(CmdId::Upvar as u16),
        usage: "?level? otherVar localVar ?otherVar localVar ...?",
        help: "Link to variable in caller's scope",
    },
    CmdEntry {
        name: "global",
        func: proc::cmd_global,
        cat: Language,
        cmd_id: Some(CmdId::Global as u16),
        usage: "varName ?varName ...?",
        help: "Access global variables",
    },
    CmdEntry {
        name: "unset",
        func: misc::cmd_unset,
        cat: Language,
        cmd_id: Some(CmdId::Unset as u16),
        usage: "?-nocomplain? ?--? varName ?varName ...?",
        help: "Delete variables",
    },
    CmdEntry {
        name: "subst",
        func: misc::cmd_subst,
        cat: Language,
        cmd_id: Some(CmdId::Subst as u16),
        usage: "?-nobackslashes? ?-nocommands? ?-novariables? string",
        help: "Perform substitutions",
    },
    CmdEntry {
        name: "info",
        func: crate::interp::object_system::cmd_info_entry,
        cat: Language,
        cmd_id: Some(CmdId::Info as u16),
        usage: "subcommand ?arg ...?",
        help: "Interpreter introspection",
    },
    CmdEntry {
        name: "error",
        func: control::cmd_error,
        cat: Language,
        cmd_id: Some(CmdId::Error as u16),
        usage: "message ?errorInfo? ?errorCode?",
        help: "Raise an error",
    },
    // throw — tclCmdMZ.c Tcl_ThrowObjCmd（9.1 C 内建；rtcl 的 stdlib
    // proc 形退役——info procs/body 面同构）。
    CmdEntry {
        name: "throw",
        func: control::cmd_throw,
        cat: Language,
        cmd_id: None,
        usage: "type message",
        help: "Throw a typed error",
    },
    CmdEntry {
        name: "tailcall",
        func: control::cmd_tailcall,
        cat: Language,
        cmd_id: Some(CmdId::Tailcall as u16),
        usage: "command ?arg ...?",
        help: "Tail call optimisation",
    },
    CmdEntry {
        name: "append",
        func: misc::cmd_append,
        cat: Language,
        cmd_id: Some(CmdId::Append as u16),
        usage: "varName ?value ...?",
        help: "Append to a variable",
    },
    // ── Standard library ───────────────────────────────────────────────────
    CmdEntry {
        name: "string",
        func: string_cmds::cmd_string,
        cat: Standard,
        cmd_id: Some(CmdId::StringCmd as u16),
        usage: "subcommand ?arg ...?",
        help: "String operations",
    },
    CmdEntry {
        name: "unicode",
        func: misc::cmd_unicode,
        cat: Standard,
        cmd_id: None,
        usage: "tonfc|tonfd|tonfkc|tonfkd ?-profile PROFILE? STRING",
        help: "Unicode normalization",
    },
    CmdEntry {
        name: "::tcl::build-info",
        func: misc::cmd_tcl_build_info,
        cat: Standard,
        cmd_id: None,
        usage: "?option?",
        help: "Build fingerprint",
    },
    CmdEntry {
        name: "zipfs",
        func: misc::cmd_zipfs,
        cat: Standard,
        cmd_id: None,
        usage: "subcommand ?arg ...?",
        help: "ZipFS archive and mount operations",
    },
    CmdEntry {
        name: "list",
        func: list::cmd_list,
        cat: Standard,
        cmd_id: Some(CmdId::List as u16),
        usage: "?arg ...?",
        help: "Create a list",
    },
    CmdEntry {
        name: "llength",
        func: list::cmd_llength,
        cat: Standard,
        cmd_id: Some(CmdId::Llength as u16),
        usage: "list",
        help: "Length of a list",
    },
    CmdEntry {
        name: "lindex",
        func: list::cmd_lindex,
        cat: Standard,
        cmd_id: Some(CmdId::Lindex as u16),
        usage: "list ?index ...?",
        help: "Get list element by index",
    },
    CmdEntry {
        name: "lappend",
        func: list::cmd_lappend,
        cat: Standard,
        cmd_id: Some(CmdId::Lappend as u16),
        usage: "varName ?value ...?",
        help: "Append elements to a list variable",
    },
    CmdEntry {
        name: "lrange",
        func: list::cmd_lrange,
        cat: Standard,
        cmd_id: Some(CmdId::Lrange as u16),
        usage: "list first last",
        help: "Extract a range from a list",
    },
    CmdEntry {
        name: "lsearch",
        func: list_sort::cmd_lsearch,
        cat: Standard,
        cmd_id: Some(CmdId::Lsearch as u16),
        usage: "?-option value ...? list pattern",
        help: "Search a list",
    },
    CmdEntry {
        name: "lsort",
        func: list_sort::cmd_lsort,
        cat: Standard,
        cmd_id: Some(CmdId::Lsort as u16),
        usage: "?-option value ...? list",
        help: "Sort a list",
    },
    CmdEntry {
        name: "linsert",
        func: list::cmd_linsert,
        cat: Standard,
        cmd_id: Some(CmdId::Linsert as u16),
        usage: "list index ?element ...?",
        help: "Insert elements into a list",
    },
    CmdEntry {
        name: "lreplace",
        func: list::cmd_lreplace,
        cat: Standard,
        cmd_id: Some(CmdId::Lreplace as u16),
        usage: "list first last ?element ...?",
        help: "Replace elements in a list",
    },
    CmdEntry {
        name: "lassign",
        func: list::cmd_lassign,
        cat: Standard,
        cmd_id: Some(CmdId::Lassign as u16),
        usage: "list ?varName ...?",
        help: "Assign list elements to variables",
    },
    CmdEntry {
        name: "lrepeat",
        func: list::cmd_lrepeat,
        cat: Standard,
        cmd_id: Some(CmdId::Lrepeat as u16),
        usage: "count ?value ...?",
        help: "Build a list by repetition",
    },
    CmdEntry {
        name: "lreverse",
        func: list::cmd_lreverse,
        cat: Standard,
        cmd_id: Some(CmdId::Lreverse as u16),
        usage: "list",
        help: "Reverse a list",
    },
    // lseq — TIP 746 (tclsh 9.1): pure numeric series; args decode per
    // tclCmdIL.c Tcl_LseqObjCmd, math per tclArithSeries.c.
    CmdEntry {
        name: "lseq",
        func: list::cmd_lseq,
        cat: Standard,
        cmd_id: None,
        usage: "start ?(..|to)? end ??by? step?",
        help: "Build a numeric sequence",
    },
    // lpop/lremove/ledit — tclsh 9.0 commands (tclCmdIL.c Tcl_LpopObjCmd,
    // Tcl_LremoveObjCmd, Tcl_LeditObjCmd).
    CmdEntry {
        name: "lpop",
        func: list::cmd_lpop,
        cat: Standard,
        cmd_id: None,
        usage: "listVar ?index ...?",
        help: "Remove and return a list element",
    },
    CmdEntry {
        name: "lremove",
        func: list::cmd_lremove,
        cat: Standard,
        cmd_id: None,
        usage: "list ?index ...?",
        help: "Remove elements from a list by index",
    },
    CmdEntry {
        name: "ledit",
        func: list::cmd_ledit,
        cat: Standard,
        cmd_id: None,
        usage: "listVar first last ?element ...?",
        help: "Replace elements of a list stored in variable",
    },
    CmdEntry {
        name: "concat",
        func: list::cmd_concat,
        cat: Standard,
        cmd_id: Some(CmdId::Concat as u16),
        usage: "?arg ...?",
        help: "Concatenate arguments",
    },
    // const varName value — tclsh 9.1 (tclVar.c Tcl_ConstObjCmd):
    // create + VAR_CONSTANT flag; writes/unsets error.
    CmdEntry {
        name: "const",
        func: misc::cmd_const,
        cat: Language,
        cmd_id: None,
        usage: "varName value",
        help: "Create a constant variable",
    },
    CmdEntry {
        name: "split",
        func: list::cmd_split,
        cat: Standard,
        cmd_id: Some(CmdId::Split as u16),
        usage: "string ?splitChars?",
        help: "Split a string into a list",
    },
    CmdEntry {
        name: "join",
        func: list::cmd_join,
        cat: Standard,
        cmd_id: Some(CmdId::Join as u16),
        usage: "list ?joinString?",
        help: "Join list elements into a string",
    },
    CmdEntry {
        name: "lmap",
        func: list::cmd_lmap,
        cat: Standard,
        cmd_id: Some(CmdId::Lmap as u16),
        usage: "varList list ?varList list ...? command",
        help: "Map over list elements",
    },
    // lfilter — TIP 735 (tclsh 9.1): collect the first variable's value
    // while the body result is a true boolean (doc/lfilter.n,
    // tclCmdAH.c EachloopCmd TCL_EACH_FILTER).
    CmdEntry {
        name: "lfilter",
        func: list::cmd_lfilter,
        cat: Standard,
        cmd_id: None,
        usage: "varList list ?varList list ...? command",
        help: "Select list elements by a boolean expression",
    },
    CmdEntry {
        name: "lset",
        func: list::cmd_lset,
        cat: Standard,
        cmd_id: Some(CmdId::Lset as u16),
        usage: "listVar ?index? ?index ...? value",
        help: "Set a list element",
    },
    CmdEntry {
        name: "dict",
        func: dict::cmd_dict,
        cat: Standard,
        cmd_id: Some(CmdId::Dict as u16),
        usage: "subcommand ?arg ...?",
        help: "Dictionary operations",
    },
    CmdEntry {
        name: "array",
        func: array::cmd_array,
        cat: Standard,
        cmd_id: Some(CmdId::Array as u16),
        usage: "subcommand ?arg ...?",
        help: "Array operations",
    },
    CmdEntry {
        name: "format",
        func: io::cmd_format,
        cat: Standard,
        cmd_id: Some(CmdId::Format as u16),
        usage: "formatString ?arg ...?",
        help: "Format a string (printf-style)",
    },
    CmdEntry {
        name: "scan",
        func: misc::cmd_scan,
        cat: Standard,
        cmd_id: Some(CmdId::Scan as u16),
        usage: "string format ?varName ...?",
        help: "Parse a string (scanf-style)",
    },
    #[cfg(feature = "ext_jimtcl")]
    CmdEntry {
        name: "::rtcl::range",
        func: loops::cmd_range,
        cat: Standard,
        cmd_id: Some(CmdId::Range as u16),
        usage: "?start? end ?step?",
        help: "Generate an integer range list",
    },
    #[cfg(not(feature = "tcl-stdlib"))]
    CmdEntry {
        name: "tcl_endOfWord",
        func: words::cmd_end_of_word,
        cat: Standard,
        cmd_id: None,
        usage: "string startIndex",
        help: "Find the end of a word",
    },
    #[cfg(not(feature = "tcl-stdlib"))]
    CmdEntry {
        name: "tcl_startOfNextWord",
        func: words::cmd_start_of_next_word,
        cat: Standard,
        cmd_id: None,
        usage: "string startIndex",
        help: "Find the start of the next word",
    },
    #[cfg(not(feature = "tcl-stdlib"))]
    CmdEntry {
        name: "tcl_startOfPreviousWord",
        func: words::cmd_start_of_previous_word,
        cat: Standard,
        cmd_id: None,
        usage: "string startIndex",
        help: "Find the start of the previous word",
    },
    #[cfg(not(feature = "tcl-stdlib"))]
    CmdEntry {
        name: "tcl_wordBreakAfter",
        func: words::cmd_word_break_after,
        cat: Standard,
        cmd_id: None,
        usage: "string startIndex",
        help: "Find the next word boundary",
    },
    #[cfg(not(feature = "tcl-stdlib"))]
    CmdEntry {
        name: "tcl_wordBreakBefore",
        func: words::cmd_word_break_before,
        cat: Standard,
        cmd_id: None,
        usage: "string startIndex",
        help: "Find the previous word boundary",
    },
    CmdEntry {
        name: "time",
        func: loops::cmd_time,
        cat: Standard,
        cmd_id: Some(CmdId::Time as u16),
        usage: "command ?count?",
        help: "Measure script execution time",
    },
    CmdEntry {
        name: "trace",
        func: trace::cmd_trace,
        cat: Standard,
        cmd_id: None,
        usage: "option ?arg ...?",
        help: "Register variable/command/execution traces",
    },
    CmdEntry {
        name: "timerate",
        func: loops::cmd_timerate,
        cat: Standard,
        cmd_id: Some(CmdId::Timerate as u16),
        usage: "?-direct? ?-calibrate? ?-overhead double? command ?time ?max-count??",
        help: "Measure script throughput",
    },
    // timer — tclsh 9.1's monotonic microsecond timer ensemble
    // (doc/timer.n; error faces pinned in judge/probes/timer91.tcl).
    CmdEntry {
        name: "timer",
        func: event::cmd_timer,
        cat: Standard,
        cmd_id: None,
        usage: "subcommand ?arg ...?",
        help: "Monotonic timer events",
    },
    CmdEntry {
        name: "namespace",
        func: crate::interp::object_system::cmd_namespace_entry,
        cat: Language,
        cmd_id: Some(CmdId::Namespace as u16),
        usage: "subcommand ?arg ...?",
        help: "Namespace operations",
    },
    CmdEntry {
        name: "variable",
        func: namespace::cmd_variable,
        cat: Language,
        cmd_id: Some(CmdId::Variable as u16),
        usage: "?name value ...? name ?value?",
        help: "Declare namespace variable",
    },
    // ── Extension commands (always available) ──────────────────────────────
    CmdEntry {
        name: "puts",
        func: io::cmd_puts,
        cat: Extension,
        cmd_id: Some(CmdId::Puts as u16),
        usage: "?-nonewline? ?channel? string",
        help: "Output a string",
    },
    #[cfg(feature = "ext_rtcl")]
    CmdEntry {
        name: "::rtcl::disassemble",
        func: misc::cmd_disassemble,
        cat: Extension,
        cmd_id: Some(CmdId::Disassemble as u16),
        usage: "procName",
        help: "Show bytecode for a procedure",
    },
    // ── Introspection commands ─────────────────────────────────────────────
    // ── 36 项扩展的 Core Profile 裁定（D6，specs/ARCH-DESIGN-20261126.md）
    // ── core-in（恒注册）：alias/ref/getref/setref/collect/finalize +
    //    stdlib 侧 lambda/curry/function——函数族与其引用机器，纯内存
    //    语义零 OS 面；std-only（cfg ext）：exists/local/upcall/defer/
    //    stacktrace/pack/unpack/loop/range/lsubst/rand/debug/xtrace/
    //    taint/untaint/case/disassemble/裸 +-*/ + stdlib 侧 ensemble/
    //    popen/stackdump/errorInfo/{file copy}/{file delete force}
    //    （stdlib_ext.tcl 载）+ json（既有 feature 门）。
    #[cfg(feature = "ext_jimtcl")]
    CmdEntry {
        name: "::rtcl::exists",
        func: introspect::cmd_exists,
        cat: Language,
        cmd_id: None,
        usage: "varName",
        help: "Check if a variable exists",
    },
    CmdEntry {
        name: "::rtcl::alias",
        func: introspect::cmd_alias,
        cat: Language,
        cmd_id: None,
        usage: "name target ?arg ...?",
        help: "Create a command alias",
    },
    #[cfg(feature = "ext_jimtcl")]
    CmdEntry {
        name: "::rtcl::local",
        func: introspect::cmd_local,
        cat: Language,
        cmd_id: None,
        usage: "command ?arg ...?",
        help: "Mark command as scope-local",
    },
    #[cfg(feature = "ext_jimtcl")]
    CmdEntry {
        name: "::rtcl::upcall",
        func: introspect::cmd_upcall,
        cat: Language,
        cmd_id: None,
        usage: "command ?arg ...?",
        help: "Call the original (overridden) command",
    },
    CmdEntry {
        name: "unknown",
        func: introspect::cmd_unknown,
        cat: Language,
        cmd_id: None,
        usage: "cmdName ?arg ...?",
        help: "Handler for unknown commands",
    },
    #[cfg(feature = "ext_jimtcl")]
    CmdEntry {
        name: "::rtcl::defer",
        func: introspect::cmd_defer,
        cat: Language,
        cmd_id: None,
        usage: "script",
        help: "Run script when scope exits",
    },
    CmdEntry {
        name: "::rtcl::ref",
        func: introspect::cmd_ref,
        cat: Language,
        cmd_id: None,
        usage: "value ?tag?",
        help: "Create a reference",
    },
    CmdEntry {
        name: "::rtcl::getref",
        func: introspect::cmd_getref,
        cat: Language,
        cmd_id: None,
        usage: "reference",
        help: "Get value of a reference",
    },
    CmdEntry {
        name: "::rtcl::setref",
        func: introspect::cmd_setref,
        cat: Language,
        cmd_id: None,
        usage: "reference value",
        help: "Set value of a reference",
    },
    CmdEntry {
        name: "::rtcl::collect",
        func: introspect::cmd_collect,
        cat: Language,
        cmd_id: None,
        usage: "",
        help: "Collect unreferenced references",
    },
    CmdEntry {
        name: "::rtcl::finalize",
        func: introspect::cmd_finalize,
        cat: Language,
        cmd_id: None,
        usage: "reference ?script?",
        help: "Set or get reference finalizer",
    },
    #[cfg(feature = "ext_jimtcl")]
    CmdEntry {
        name: "::rtcl::stacktrace",
        func: introspect::cmd_stacktrace,
        cat: Language,
        cmd_id: None,
        usage: "",
        help: "Return the current call stack",
    },
    #[cfg(feature = "ext_jimtcl")]
    CmdEntry {
        name: "::rtcl::pack",
        func: introspect::cmd_pack,
        cat: Standard,
        cmd_id: None,
        usage: "value -intle|-intbe|-floatle|-floatbe|-str width",
        help: "Pack a value into binary",
    },
    #[cfg(feature = "ext_jimtcl")]
    CmdEntry {
        name: "::rtcl::unpack",
        func: introspect::cmd_unpack,
        cat: Standard,
        cmd_id: None,
        usage: "binValue -intle|-intbe|-floatle|-floatbe|-str offset width",
        help: "Unpack binary data",
    },
    // jimtcl bare `+ - * /` 别名已删除（tcl 9.1 无顶层算术命令——oracle
    // `+ 1 2` = invalid command name；且 bare 命中先于 namespace path
    // 走查，遮蔽 ::tcl::mathop::+ 的 bignum 路由 = mathop-1.9 族 293 失败根因）。
    // ── Additional jimtcl core commands ────────────────────────────────────
    #[cfg(feature = "ext_jimtcl")]
    CmdEntry {
        name: "::rtcl::loop",
        func: loops::cmd_loop,
        cat: Language,
        cmd_id: None,
        usage: "var first limit ?incr? body",
        help: "Numeric loop (jimtcl extension)",
    },
    #[cfg(feature = "ext_jimtcl")]
    CmdEntry {
        name: "::rtcl::lsubst",
        func: list::cmd_lsubst,
        cat: Standard,
        cmd_id: None,
        usage: "list ?-nocase? ?-all? ?--? pattern replacement",
        help: "Replace elements in a list",
    },
    #[cfg(feature = "ext_jimtcl")]
    CmdEntry {
        name: "::rtcl::rand",
        func: misc::cmd_rand,
        cat: Standard,
        cmd_id: None,
        usage: "?min? ?max?",
        help: "Generate a random integer",
    },
    #[cfg(feature = "ext_rtcl")]
    CmdEntry {
        name: "::rtcl::xtrace",
        func: misc::cmd_xtrace,
        cat: Extension,
        cmd_id: None,
        usage: "?callback?",
        help: "Set or clear execution trace",
    },
    #[cfg(feature = "ext_rtcl")]
    CmdEntry {
        name: "::rtcl::taint",
        func: introspect::cmd_taint,
        cat: Extension,
        cmd_id: None,
        usage: "varName",
        help: "Mark a variable as tainted",
    },
    #[cfg(feature = "ext_rtcl")]
    CmdEntry {
        name: "::rtcl::untaint",
        func: introspect::cmd_untaint,
        cat: Extension,
        cmd_id: None,
        usage: "varName",
        help: "Remove taint from a variable",
    },
    // ── JSON extension ─────────────────────────────────────────────────────
    #[cfg(feature = "json")]
    CmdEntry {
        name: "::rtcl::json",
        func: json::cmd_json,
        cat: Extension,
        cmd_id: None,
        usage: "subcommand ?arg ...?",
        help: "JSON encode/decode",
    },
    #[cfg(feature = "json")]
    CmdEntry {
        name: "::rtcl::json::decode",
        func: json::cmd_json_decode,
        cat: Extension,
        cmd_id: None,
        usage: "?-index? ?-null string? ?-schema? json-string",
        help: "Decode JSON to Tcl value",
    },
    #[cfg(feature = "json")]
    CmdEntry {
        name: "::rtcl::json::encode",
        func: json::cmd_json_encode,
        cat: Extension,
        cmd_id: None,
        usage: "value ?schema?",
        help: "Encode Tcl value to JSON",
    },
    // ── 9.1 新增数学命令（TIP 521/745；tclBasic.c 的 builtin 注册面）──
    CmdEntry {
        name: "divmod",
        func: fpmath::cmd_divmod,
        cat: Standard,
        cmd_id: None,
        usage: "dividend divisor",
        help: "Integer division: {quotient remainder} list",
    },
    CmdEntry {
        name: "fpclassify",
        func: fpmath::cmd_fpclassify,
        cat: Standard,
        cmd_id: None,
        usage: "floatValue",
        help: "Floating point classification word",
    },
    CmdEntry {
        name: "frexp",
        func: fpmath::cmd_frexp,
        cat: Standard,
        cmd_id: None,
        usage: "floatValue",
        help: "Split float into {fraction exponent}",
    },
    CmdEntry {
        name: "modf",
        func: fpmath::cmd_modf,
        cat: Standard,
        cmd_id: None,
        usage: "floatValue",
        help: "Split float into {integer fraction} parts",
    },
    CmdEntry {
        name: "remquo",
        func: fpmath::cmd_remquo,
        cat: Standard,
        cmd_id: None,
        usage: "dividend divisor",
        help: "IEEE remainder and quadrant bits",
    },
];

/// `tcl::dict::*` ensemble (tclsh exposes every dict subcommand under the
/// tcl::dict namespace) plus the tcl::mathop operators the corpus uses.
static CMD_TABLE_ENSEMBLE: &[CmdEntry] = &[
    CmdEntry {
        name: "::tcl::dict::append",
        func: dict::cmd_dict_ens_append,
        cat: Standard,
        cmd_id: None,
        usage: "?arg ...?",
        help: "Dictionary operations (ensemble)",
    },
    CmdEntry {
        name: "::tcl::dict::create",
        func: dict::cmd_dict_ens_create,
        cat: Standard,
        cmd_id: None,
        usage: "?arg ...?",
        help: "Dictionary operations (ensemble)",
    },
    CmdEntry {
        name: "::tcl::dict::exists",
        func: dict::cmd_dict_ens_exists,
        cat: Standard,
        cmd_id: None,
        usage: "?arg ...?",
        help: "Dictionary operations (ensemble)",
    },
    CmdEntry {
        name: "::tcl::dict::filter",
        func: dict::cmd_dict_ens_filter,
        cat: Standard,
        cmd_id: None,
        usage: "?arg ...?",
        help: "Dictionary operations (ensemble)",
    },
    CmdEntry {
        name: "::tcl::dict::for",
        func: dict::cmd_dict_ens_for,
        cat: Standard,
        cmd_id: None,
        usage: "?arg ...?",
        help: "Dictionary operations (ensemble)",
    },
    CmdEntry {
        name: "::tcl::dict::get",
        func: dict::cmd_dict_ens_get,
        cat: Standard,
        cmd_id: None,
        usage: "?arg ...?",
        help: "Dictionary operations (ensemble)",
    },
    CmdEntry {
        name: "::tcl::dict::getdef",
        func: dict::cmd_dict_ens_getdef,
        cat: Standard,
        cmd_id: None,
        usage: "?arg ...?",
        help: "Dictionary operations (ensemble)",
    },
    CmdEntry {
        name: "::tcl::dict::getwithdefault",
        func: dict::cmd_dict_ens_getwithdefault,
        cat: Standard,
        cmd_id: None,
        usage: "?arg ...?",
        help: "Dictionary operations (ensemble)",
    },
    CmdEntry {
        name: "::tcl::dict::incr",
        func: dict::cmd_dict_ens_incr,
        cat: Standard,
        cmd_id: None,
        usage: "?arg ...?",
        help: "Dictionary operations (ensemble)",
    },
    CmdEntry {
        name: "::tcl::dict::info",
        func: dict::cmd_dict_ens_info,
        cat: Standard,
        cmd_id: None,
        usage: "?arg ...?",
        help: "Dictionary operations (ensemble)",
    },
    CmdEntry {
        name: "::tcl::dict::keys",
        func: dict::cmd_dict_ens_keys,
        cat: Standard,
        cmd_id: None,
        usage: "?arg ...?",
        help: "Dictionary operations (ensemble)",
    },
    CmdEntry {
        name: "::tcl::dict::lappend",
        func: dict::cmd_dict_ens_lappend,
        cat: Standard,
        cmd_id: None,
        usage: "?arg ...?",
        help: "Dictionary operations (ensemble)",
    },
    CmdEntry {
        name: "::tcl::dict::map",
        func: dict::cmd_dict_ens_map,
        cat: Standard,
        cmd_id: None,
        usage: "?arg ...?",
        help: "Dictionary operations (ensemble)",
    },
    CmdEntry {
        name: "::tcl::dict::merge",
        func: dict::cmd_dict_ens_merge,
        cat: Standard,
        cmd_id: None,
        usage: "?arg ...?",
        help: "Dictionary operations (ensemble)",
    },
    CmdEntry {
        name: "::tcl::dict::remove",
        func: dict::cmd_dict_ens_remove,
        cat: Standard,
        cmd_id: None,
        usage: "?arg ...?",
        help: "Dictionary operations (ensemble)",
    },
    CmdEntry {
        name: "::tcl::dict::replace",
        func: dict::cmd_dict_ens_replace,
        cat: Standard,
        cmd_id: None,
        usage: "?arg ...?",
        help: "Dictionary operations (ensemble)",
    },
    CmdEntry {
        name: "::tcl::dict::set",
        func: dict::cmd_dict_ens_set,
        cat: Standard,
        cmd_id: None,
        usage: "?arg ...?",
        help: "Dictionary operations (ensemble)",
    },
    CmdEntry {
        name: "::tcl::dict::size",
        func: dict::cmd_dict_ens_size,
        cat: Standard,
        cmd_id: None,
        usage: "?arg ...?",
        help: "Dictionary operations (ensemble)",
    },
    CmdEntry {
        name: "::tcl::dict::unset",
        func: dict::cmd_dict_ens_unset,
        cat: Standard,
        cmd_id: None,
        usage: "?arg ...?",
        help: "Dictionary operations (ensemble)",
    },
    CmdEntry {
        name: "::tcl::dict::update",
        func: dict::cmd_dict_ens_update,
        cat: Standard,
        cmd_id: None,
        usage: "?arg ...?",
        help: "Dictionary operations (ensemble)",
    },
    CmdEntry {
        name: "::tcl::dict::values",
        func: dict::cmd_dict_ens_values,
        cat: Standard,
        cmd_id: None,
        usage: "?arg ...?",
        help: "Dictionary operations (ensemble)",
    },
    CmdEntry {
        name: "::tcl::dict::with",
        func: dict::cmd_dict_ens_with,
        cat: Standard,
        cmd_id: None,
        usage: "?arg ...?",
        help: "Dictionary operations (ensemble)",
    },
    // ::tcl::mathop operators, registered in tclsh 8.6.17's mathOpCmds[]
    // order — the ::tcl::mathop namespace table iterates in this sequence.
    CmdEntry {
        name: "::tcl::mathop::~",
        func: mathop::cmd_mathop,
        cat: Standard,
        cmd_id: None,
        usage: "integer",
        help: "Bitwise not (expr ~)",
    },
    CmdEntry {
        name: "::tcl::mathop::!",
        func: mathop::cmd_mathop,
        cat: Standard,
        cmd_id: None,
        usage: "boolean",
        help: "Logical not (expr !)",
    },
    CmdEntry {
        name: "::tcl::mathop::+",
        func: mathop::cmd_mathop,
        cat: Standard,
        cmd_id: None,
        usage: "?value ...?",
        help: "Sum values (expr +)",
    },
    CmdEntry {
        name: "::tcl::mathop::*",
        func: mathop::cmd_mathop,
        cat: Standard,
        cmd_id: None,
        usage: "?value ...?",
        help: "Product (expr *)",
    },
    CmdEntry {
        name: "::tcl::mathop::&",
        func: mathop::cmd_mathop,
        cat: Standard,
        cmd_id: None,
        usage: "?integer ...?",
        help: "Bitwise and (expr &)",
    },
    CmdEntry {
        name: "::tcl::mathop::|",
        func: mathop::cmd_mathop,
        cat: Standard,
        cmd_id: None,
        usage: "?integer ...?",
        help: "Bitwise or (expr |)",
    },
    CmdEntry {
        name: "::tcl::mathop::^",
        func: mathop::cmd_mathop,
        cat: Standard,
        cmd_id: None,
        usage: "?integer ...?",
        help: "Bitwise xor (expr ^)",
    },
    CmdEntry {
        name: "::tcl::mathop::**",
        func: mathop::cmd_mathop,
        cat: Standard,
        cmd_id: None,
        usage: "?value ...?",
        help: "Power fold (expr **)",
    },
    CmdEntry {
        name: "::tcl::mathop::<<",
        func: mathop::cmd_mathop,
        cat: Standard,
        cmd_id: None,
        usage: "integer integer",
        help: "Shift left (expr <<)",
    },
    CmdEntry {
        name: "::tcl::mathop::>>",
        func: mathop::cmd_mathop,
        cat: Standard,
        cmd_id: None,
        usage: "integer integer",
        help: "Shift right (expr >>)",
    },
    CmdEntry {
        name: "::tcl::mathop::%",
        func: mathop::cmd_mathop,
        cat: Standard,
        cmd_id: None,
        usage: "integer integer",
        help: "Modulo (expr %)",
    },
    CmdEntry {
        name: "::tcl::mathop::!=",
        func: mathop::cmd_mathop,
        cat: Standard,
        cmd_id: None,
        usage: "value ?value ...?",
        help: "Numeric != chain (expr !=)",
    },
    CmdEntry {
        name: "::tcl::mathop::ne",
        func: mathop::cmd_mathop,
        cat: Standard,
        cmd_id: None,
        usage: "value ?value ...?",
        help: "String ne chain (expr ne)",
    },
    CmdEntry {
        name: "::tcl::mathop::in",
        func: mathop::cmd_mathop,
        cat: Standard,
        cmd_id: None,
        usage: "value list",
        help: "List membership (expr in)",
    },
    CmdEntry {
        name: "::tcl::mathop::ni",
        func: mathop::cmd_mathop,
        cat: Standard,
        cmd_id: None,
        usage: "value list",
        help: "Negated list membership (expr ni)",
    },
    CmdEntry {
        name: "::tcl::mathop::-",
        func: mathop::cmd_mathop,
        cat: Standard,
        cmd_id: None,
        usage: "value ?value ...?",
        help: "Negate / subtract fold (expr -)",
    },
    CmdEntry {
        name: "::tcl::mathop::/",
        func: mathop::cmd_mathop,
        cat: Standard,
        cmd_id: None,
        usage: "value ?value ...?",
        help: "Reciprocal / divide fold (expr /)",
    },
    CmdEntry {
        name: "::tcl::mathop::<",
        func: mathop::cmd_mathop,
        cat: Standard,
        cmd_id: None,
        usage: "value ?value ...?",
        help: "Numeric < chain (expr <)",
    },
    CmdEntry {
        name: "::tcl::mathop::<=",
        func: mathop::cmd_mathop,
        cat: Standard,
        cmd_id: None,
        usage: "value ?value ...?",
        help: "Numeric <= chain (expr <=)",
    },
    CmdEntry {
        name: "::tcl::mathop::>",
        func: mathop::cmd_mathop,
        cat: Standard,
        cmd_id: None,
        usage: "value ?value ...?",
        help: "Numeric > chain (expr >)",
    },
    CmdEntry {
        name: "::tcl::mathop::>=",
        func: mathop::cmd_mathop,
        cat: Standard,
        cmd_id: None,
        usage: "value ?value ...?",
        help: "Numeric >= chain (expr >=)",
    },
    CmdEntry {
        name: "::tcl::mathop::==",
        func: mathop::cmd_mathop,
        cat: Standard,
        cmd_id: None,
        usage: "value ?value ...?",
        help: "Numeric == chain (expr ==)",
    },
    CmdEntry {
        name: "::tcl::mathop::eq",
        func: mathop::cmd_mathop,
        cat: Standard,
        cmd_id: None,
        usage: "value ?value ...?",
        help: "String eq chain (expr eq)",
    },
    // lt/le/gt/ge（9.0 新增，TIP 461）：纯字符串比较链，mathOpCmds[] 的
    // 表尾四项。
    CmdEntry {
        name: "::tcl::mathop::lt",
        func: mathop::cmd_mathop,
        cat: Standard,
        cmd_id: None,
        usage: "value ?value ...?",
        help: "String < chain (expr lt)",
    },
    CmdEntry {
        name: "::tcl::mathop::le",
        func: mathop::cmd_mathop,
        cat: Standard,
        cmd_id: None,
        usage: "value ?value ...?",
        help: "String <= chain (expr le)",
    },
    CmdEntry {
        name: "::tcl::mathop::gt",
        func: mathop::cmd_mathop,
        cat: Standard,
        cmd_id: None,
        usage: "value ?value ...?",
        help: "String > chain (expr gt)",
    },
    CmdEntry {
        name: "::tcl::mathop::ge",
        func: mathop::cmd_mathop,
        cat: Standard,
        cmd_id: None,
        usage: "value ?value ...?",
        help: "String >= chain (expr ge)",
    },
    // ::tcl::pkgconfig — build-configuration query (tclPkgConfig.c parity);
    // keyed absolute so `::tcl::pkgconfig` resolves directly and the
    // relative `tcl::pkgconfig` falls through the `::`+name lookup.
    CmdEntry {
        name: "::tcl::pkgconfig",
        func: misc::cmd_pkgconfig,
        cat: Standard,
        cmd_id: None,
        usage: "subcommand ?arg ...?",
        help: "Query Tcl build configuration",
    },
    // ::tcl::prefix / ::tcl::Bgerror — tclsh 8.6.17 的 ::tcl 命名空间
    // 命令面（probe1 `::tcl::*` 计数 + prefix 匹配/后台错误处理面；
    // 2026-11-16 哈希轮挂账收口）。注册序 = oracle ::tcl 子表插入序
    // （tclns 钉形：枚举 InitAutoPath 在 prefix 前 = 头插链里
    // InitAutoPath 是后插入者）。
    CmdEntry {
        name: "::tcl::prefix",
        func: misc::cmd_tcl_prefix,
        cat: Standard,
        cmd_id: None,
        usage: "subcommand ?arg ...?",
        help: "Prefix matching utilities",
    },
    CmdEntry {
        name: "::tcl::InitAutoPath",
        func: misc::cmd_tcl_init_auto_path,
        cat: Standard,
        cmd_id: None,
        usage: "",
        help: "Bootstrap auto_path augmentation",
    },
    CmdEntry {
        name: "::tcl::Bgerror",
        func: misc::cmd_tcl_bgerror,
        cat: Standard,
        cmd_id: None,
        usage: "msg options",
        help: "Default background error handler",
    },
    // ::tcl::unsupported::assemble — tclsh 8.6's bytecode assembler
    // (assemble-52.1 exception-range pattern; stack-machine interpreter).
    CmdEntry {
        name: "::tcl::unsupported::assemble",
        func: misc::cmd_assemble,
        cat: Extension,
        cmd_id: None,
        usage: "bytecodeList",
        help: "Assemble and execute bytecode instructions",
    },
    // ::tcl::unsupported::corotype — tclBasic.c:9662 CoroTypeObjCmd
    // （9.1 新增；挂起形态面，coroinject 的注入定位依赖）。
    CmdEntry {
        name: "::tcl::unsupported::corotype",
        func: coro::cmd_coro_type,
        cat: Standard,
        cmd_id: None,
        usage: "coroName",
        help: "Coroutine suspension type",
    },
    // ::tcl::unsupported::grapheme — tclGrapheme.c 八子命令（utf8proc
    // UAX#29 分割引擎，rtcl-unicode::grapheme 移植）。
    CmdEntry {
        name: "::tcl::unsupported::grapheme",
        func: misc::cmd_grapheme,
        cat: Standard,
        cmd_id: None,
        usage: "subcommand ?arg ...?",
        help: "Grapheme cluster operations",
    },
    // ::tcl::unsupported::loadIcu — tclIcu.c TclLoadIcuObjCmd。icu::*
    // 子命令**不在启动注册**（oracle 同形：loadIcu 之前
    // `::tcl::unsupported::icu::detect` = invalid command name——
    // ARCH-TODO E2，2026-12-05；loadIcu 成功后由 cmd_load_icu 动态
    // 注册诚实最小面，见 misc::ICU_DYNAMIC_COMMANDS）。
    CmdEntry {
        name: "::tcl::unsupported::loadIcu",
        func: misc::cmd_load_icu,
        cat: Standard,
        cmd_id: None,
        usage: "",
        help: "Load ICU support",
    },
    // ::rtcl::debug — rtcl-only 调试面（原顶层 debug 撤除——非 tcl
    // 9.1 命令不阻 tcltest ::tcltest::* namespace import）。
    CmdEntry {
        name: "::rtcl::debug",
        func: misc::cmd_debug,
        cat: Extension,
        cmd_id: None,
        usage: "subcommand ?arg?",
        help: "Debugging commands (rtcl extension)",
    },
    // ::tcl::unsupported::representation / disassemble / getbytecode —
    // 可见性重构（2026-12-04）：eval.rs unknown 漏斗的虚拟命令转注册
    // 实体——`info commands` 可列（oracle 同形；漏斗分支保留为遮蔽态
    // 回退）。注意 disassemble 与顶层 disassemble 不同：此处为 9.1
    // unsupported 语义（rtcl 自有指令集文本，probes-known 定调）。
    CmdEntry {
        name: "::tcl::unsupported::representation",
        func: eval::cmd_unsupported_representation,
        cat: Standard,
        cmd_id: None,
        usage: "value",
        help: "Internal representation debug view",
    },
    CmdEntry {
        name: "::tcl::unsupported::disassemble",
        func: eval::cmd_unsupported_bytecode,
        cat: Standard,
        cmd_id: None,
        usage: "procName",
        help: "Show bytecode listing (rtcl instruction set)",
    },
    CmdEntry {
        name: "::tcl::unsupported::getbytecode",
        func: eval::cmd_unsupported_bytecode,
        cat: Standard,
        cmd_id: None,
        usage: "procName",
        help: "Show bytecode listing (rtcl instruction set)",
    },
];

/// `::tcl::mathfunc::*` — 9.1.0 BuiltinFuncTable 的全命令化（TIP 745/
/// 521 后 58 名；表序按 tclsh 9.1.0 `info functions` 实测钉形）。每个
/// expr 数学函数在 tclsh 里同时是真命令（可 rename/namespace which），
/// rtcl 同构：命令形态统一分派 [`misc::cmd_mathfunc`] → 与 expr 共用
/// 的 [`crate::types::expr_funcs::call_math_func`]。
macro_rules! mf_entry {
    ($n:expr) => {
        CmdEntry {
            name: concat!("::tcl::mathfunc::", $n),
            func: misc::cmd_mathfunc,
            cat: Standard,
            cmd_id: None,
            usage: "?arg ...?",
            help: "Expr math function (command form)",
        }
    };
}
static CMD_TABLE_MATHFUNC: &[CmdEntry] = &[
    mf_entry!("abs"),
    mf_entry!("acos"),
    mf_entry!("acosh"),
    mf_entry!("asin"),
    mf_entry!("asinh"),
    mf_entry!("atan"),
    mf_entry!("atanh"),
    mf_entry!("atan2"),
    mf_entry!("bool"),
    mf_entry!("cbrt"),
    mf_entry!("ceil"),
    mf_entry!("copysign"),
    mf_entry!("cos"),
    mf_entry!("cosh"),
    mf_entry!("dim"),
    mf_entry!("double"),
    mf_entry!("entier"),
    mf_entry!("erf"),
    mf_entry!("erfc"),
    mf_entry!("exp"),
    mf_entry!("exp2"),
    mf_entry!("expm1"),
    mf_entry!("floor"),
    mf_entry!("fma"),
    mf_entry!("fmod"),
    mf_entry!("gamma"),
    mf_entry!("hypot"),
    mf_entry!("int"),
    mf_entry!("isfinite"),
    mf_entry!("isinf"),
    mf_entry!("isnan"),
    mf_entry!("isnormal"),
    mf_entry!("isqrt"),
    mf_entry!("issubnormal"),
    mf_entry!("isunordered"),
    mf_entry!("ldexp"),
    mf_entry!("lgamma"),
    mf_entry!("log"),
    mf_entry!("log10"),
    mf_entry!("log1p"),
    mf_entry!("log2"),
    mf_entry!("logb"),
    mf_entry!("max"),
    mf_entry!("min"),
    mf_entry!("nextafter"),
    mf_entry!("pow"),
    mf_entry!("rand"),
    mf_entry!("remainder"),
    mf_entry!("round"),
    mf_entry!("signbit"),
    mf_entry!("sin"),
    mf_entry!("sinh"),
    mf_entry!("sqrt"),
    mf_entry!("srand"),
    mf_entry!("tan"),
    mf_entry!("tanh"),
    mf_entry!("trunc"),
    mf_entry!("wide"),
];

/// Commands gated behind `feature = "clock"`.
#[cfg(feature = "clock")]
static CMD_TABLE_CLOCK: &[CmdEntry] = &[
    CmdEntry {
        name: "clock",
        func: clock::cmd_clock,
        cat: Standard,
        cmd_id: Some(CmdId::Clock as u16),
        usage: "subcommand ?arg ...?",
        help: "Time and date operations",
    },
    // 9.1 tclClock.c ClockConfigureObjCmd 同构面（clock-ivm.test 的
    // -valid 反转模式 + clock.tcl 的 locale/tz 配置调用）。
    CmdEntry {
        name: "::tcl::unsupported::clock::configure",
        func: clock::cmd_clock_configure,
        cat: Standard,
        cmd_id: None,
        usage: "?option ?value??",
        help: "Configure clock engine options",
    },
];

/// Package system — gated behind `feature = "package"` (implies `file`).
#[cfg(feature = "package")]
static CMD_TABLE_PKG: &[CmdEntry] = &[CmdEntry {
    name: "package",
    func: package::cmd_package,
    cat: Standard,
    cmd_id: Some(CmdId::Package as u16),
    usage: "option ?arg ...?",
    help: "Package management",
}];

/// File system commands gated behind `feature = "file"`.
#[cfg(feature = "file")]
static CMD_TABLE_FILE: &[CmdEntry] = &[
    CmdEntry {
        name: "source",
        func: io::cmd_source,
        cat: Extension,
        cmd_id: Some(CmdId::Source as u16),
        usage: "?-encoding encoding? fileName",
        help: "Evaluate a file as a Tcl script",
    },
    CmdEntry {
        name: "file",
        func: io::cmd_file,
        cat: Extension,
        cmd_id: Some(CmdId::File as u16),
        usage: "subcommand ?arg ...?",
        help: "File system operations",
    },
    CmdEntry {
        name: "glob",
        func: io::cmd_glob,
        cat: Extension,
        cmd_id: Some(CmdId::Glob as u16),
        usage: "?options? pattern ?pattern ...?",
        help: "Return filenames matching patterns",
    },
    #[cfg(feature = "encoding")]
    CmdEntry {
        name: "encoding",
        func: io::cmd_encoding,
        cat: Extension,
        cmd_id: None,
        usage: "option ?arg ...?",
        help: "Encoding conversion and queries",
    },
    CmdEntry {
        name: "cd",
        func: os::cmd_cd,
        cat: Extension,
        cmd_id: None,
        usage: "?dirName?",
        help: "Change working directory",
    },
    CmdEntry {
        name: "pwd",
        func: os::cmd_pwd,
        cat: Extension,
        cmd_id: None,
        usage: "",
        help: "Return current working directory",
    },
    CmdEntry {
        name: "::rtcl::readdir",
        func: os::cmd_readdir,
        cat: Extension,
        cmd_id: None,
        usage: "dirName",
        help: "List directory contents",
    },
];

/// Channel I/O commands gated behind `feature = "io"`.
#[cfg(feature = "io")]
static CMD_TABLE_IO: &[CmdEntry] = &[
    CmdEntry {
        name: "open",
        func: chan_io::cmd_open,
        cat: Extension,
        cmd_id: Some(CmdId::Open as u16),
        usage: "fileName ?access? ?permissions?",
        help: "Open a file or pipe",
    },
    CmdEntry {
        name: "close",
        func: chan_io::cmd_close,
        cat: Extension,
        cmd_id: Some(CmdId::Close as u16),
        usage: "channel ?direction?",
        help: "Close a channel",
    },
    CmdEntry {
        name: "read",
        func: chan_io::cmd_read,
        cat: Extension,
        cmd_id: Some(CmdId::Read as u16),
        usage: "channel ?numChars?\" or \"read ?-nonewline? channel",
        help: "Read from a channel",
    },
    CmdEntry {
        name: "gets",
        func: chan_io::cmd_gets,
        cat: Extension,
        cmd_id: Some(CmdId::Gets as u16),
        usage: "channel ?varName?",
        help: "Read a line from a channel",
    },
    CmdEntry {
        name: "seek",
        func: chan_io::cmd_seek,
        cat: Extension,
        cmd_id: Some(CmdId::Seek as u16),
        usage: "channel offset ?origin?",
        help: "Set channel position",
    },
    CmdEntry {
        name: "tell",
        func: chan_io::cmd_tell,
        cat: Extension,
        cmd_id: Some(CmdId::Tell as u16),
        usage: "channel",
        help: "Get channel position",
    },
    CmdEntry {
        name: "eof",
        func: chan_io::cmd_eof,
        cat: Extension,
        cmd_id: Some(CmdId::Eof as u16),
        usage: "channel",
        help: "Check for end of file",
    },
    CmdEntry {
        name: "flush",
        func: chan_io::cmd_flush,
        cat: Extension,
        cmd_id: Some(CmdId::Flush as u16),
        usage: "channel",
        help: "Flush channel output",
    },
    CmdEntry {
        name: "fconfigure",
        func: chan_io::cmd_fconfigure,
        cat: Extension,
        cmd_id: Some(CmdId::Fconfigure as u16),
        usage: "channel ?-option value ...?",
        help: "Configure channel options",
    },
    CmdEntry {
        name: "fblocked",
        func: chan_io::cmd_fblocked,
        cat: Extension,
        cmd_id: None,
        usage: "channel",
        help: "Check whether input data is buffered",
    },
    CmdEntry {
        name: "chan",
        func: chan_io::cmd_chan,
        cat: Extension,
        cmd_id: None,
        usage: "subcommand ?arg ...?",
        help: "Channel operations (ensemble)",
    },
    CmdEntry {
        name: "pid",
        func: chan_io::cmd_pid,
        cat: Extension,
        cmd_id: Some(CmdId::Pid as u16),
        usage: "?channel?",
        help: "Get process ID",
    },
];

/// Process execution commands gated behind `feature = "exec"`.
#[cfg(feature = "exec")]
static CMD_TABLE_EXEC: &[CmdEntry] = &[
    CmdEntry {
        name: "exec",
        func: exec_cmd::cmd_exec,
        cat: Extension,
        cmd_id: Some(CmdId::Exec as u16),
        usage: "?-option ...? arg ?arg ...?",
        help: "Execute a system command with I/O redirections",
    },
    CmdEntry {
        name: "::rtcl::job",
        func: exec_cmd::cmd_job,
        cat: Extension,
        cmd_id: None,
        usage: "list|stop|resume|fg|bg|kill|wait ?job-id?",
        help: "Manage background jobs",
    },
    // tcl::process（9.1 子进程管理 ensemble；子进程面属 exec 特性域）
    CmdEntry {
        name: "::tcl::process",
        func: exec_cmd::cmd_tcl_process,
        cat: Standard,
        cmd_id: None,
        usage: "subcommand ?arg ...?",
        help: "Manage child processes (autopurge/list/purge/status)",
    },
    CmdEntry {
        name: "::rtcl::wait",
        func: os::cmd_wait,
        cat: Extension,
        cmd_id: None,
        usage: "?-nohang? ?pid?",
        help: "Wait for a process",
    },
];

/// Regular expression commands gated behind `feature = "regexp"` or `feature = "regexp-lite"`.
#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
static CMD_TABLE_REGEXP: &[CmdEntry] = &[
    CmdEntry {
        name: "regexp",
        func: regexp_cmds::cmd_regexp,
        cat: Extension,
        cmd_id: Some(CmdId::Regexp as u16),
        usage: "?-option ...? exp string ?matchVar? ?subMatchVar ...?",
        help: "Regular expression matching",
    },
    CmdEntry {
        name: "regsub",
        func: regexp_cmds::cmd_regsub,
        cat: Extension,
        cmd_id: Some(CmdId::Regsub as u16),
        usage: "?-option ...? exp string subSpec ?varName?",
        help: "Regular expression substitution",
    },
];

/// Signal/process control commands gated behind `feature = "signal"`.
#[cfg(feature = "signal")]
static CMD_TABLE_SIGNAL: &[CmdEntry] = &[
    CmdEntry {
        name: "::rtcl::sleep",
        func: os::cmd_sleep,
        cat: Extension,
        cmd_id: None,
        usage: "seconds",
        help: "Sleep for N seconds",
    },
    CmdEntry {
        name: "::rtcl::kill",
        func: os::cmd_kill,
        cat: Extension,
        cmd_id: None,
        usage: "?signal? pid",
        help: "Send a signal to a process",
    },
];

/// Environment variable command gated behind `feature = "env"`.
#[cfg(feature = "env")]
static CMD_TABLE_ENV: &[CmdEntry] = &[CmdEntry {
    name: "::rtcl::env",
    func: misc::cmd_env,
    cat: Standard,
    cmd_id: None,
    usage: "varName ?value?",
    help: "Read or write environment variables",
}];

/// Event loop commands gated behind `feature = "std"`.
#[cfg(feature = "std")]
static CMD_TABLE_EVENT: &[CmdEntry] = &[
    CmdEntry {
        name: "after",
        func: event::cmd_after,
        cat: Extension,
        cmd_id: Some(CmdId::After as u16),
        usage: "option ?arg ...?",
        help: "Schedule or sleep",
    },
    CmdEntry {
        name: "fileevent",
        func: event::cmd_fileevent,
        cat: Extension,
        cmd_id: None,
        usage: "channel event ?script?",
        help: "Channel event handler (fires from update/vwait on socket readiness)",
    },
    CmdEntry {
        name: "vwait",
        func: event::cmd_vwait,
        cat: Extension,
        cmd_id: Some(CmdId::Vwait as u16),
        usage: "name",
        help: "Wait for variable change",
    },
    CmdEntry {
        name: "update",
        func: event::cmd_update,
        cat: Extension,
        cmd_id: Some(CmdId::Update as u16),
        usage: "?idletasks?",
        help: "Process pending events",
    },
    CmdEntry {
        name: "interp",
        func: interp_cmd::cmd_interp,
        cat: Extension,
        cmd_id: Some(CmdId::InterpCmd as u16),
        usage: "cmd ?arg ...?",
        help: "Create a child interpreter",
    },
];

// ── ::tcl::<family>::<sub> 平行拆分命令族（T10 清单面，2026-12-04）────
//
// tclsh 把全局 ensemble 同时以名字空间拆分命令形态注册（`::tcl::
// string::length abc` 直接可调）。钉形（oracle 9.1）：拆分命令是
// **独立命令**——坏子命令 = 普通 `invalid command name "::tcl::
// string::lengt"`（非 ensemble bad-option），usage 消息嵌**调用名**
// （`wrong # args: should be "::tcl::string::length string"`）。
//
// 实现 = 单一通用转发器（::tcl::mathop 的「多行一 fn、调用名派生」
// 同构）：调用名剥 `::tcl::<fam>::` 得 sub，argv[0] 保调用名、argv[1]
// 插 sub 复调家族 ensemble 本体——usage/error 拼写自动随 objv[0]。
// 子命令实现缺口（file home/tempdir、array default/for、info const
// 族等）随拆分注册变为**调用面可见**，语义补齐归 T4 对应条目。

/// `::tcl::<family>::<sub>` 通用转发——家族分派表见下方 match。
///
/// 裸名解析律（tclsh Tcl_GetCommandFromToken 尾回退，X 级通用缺陷
/// 修正 2026-12-09）：命名空间内裸名命中本族拆分命令时调用名是未限定
/// 形（`namespace eval ::tcl::string {length abc}`——oracle 全族钉形）
/// ——fam/sub 派生用 **current_namespace 限定后的键**，a[0] 保调用原
/// 形（wrong-args 头嵌调用原形：`should be "length string"`，oracle
/// ns_split_barename 探针钉形）。
fn cmd_ns_split_forward(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let invoked = args[0].as_str();
    let lookup_key = if invoked.starts_with("::") {
        invoked.to_string()
    } else if super::util::has_double_colon(invoked) {
        format!("::{}", invoked)
    } else {
        let cur = interp
            .syms
            .borrow()
            .get(interp.current_namespace)
            .to_string();
        if cur == "::" {
            format!("::{}", invoked)
        } else {
            format!("{}::{}", cur, invoked)
        }
    };
    // 注册身份 = 唯一名册来源：`command_meta.split` 在注册时盖章、随
    // rename/hide 迁移（拆分身份批）。名册外的 `::tcl::array::def` 从未
    // 注册 → 无 meta → 与未注册形态逐字节同形（InvalidCommand 的 TCL
    // LOOKUP COMMAND 同路）；不再旁路解析名字拼出族/子命令。
    let Some((fam, sub)) = interp
        .command_meta
        .get(&lookup_key)
        .or_else(|| interp.command_meta.get(lookup_key.trim_start_matches(':')))
        .and_then(|m| m.split)
        .map(|(f, s)| (f, s))
    else {
        return Err(Error::InvalidCommand {
            name: invoked.to_string(),
        });
    };
    let mut a: Vec<Value> = Vec::with_capacity(args.len() + 1);
    a.push(args[0].clone());
    a.push(Value::from_str(sub));
    a.extend(args[1..].iter().cloned());
    // D1 argv 契约（ARCH-TODO，2026-12-06）：split 形的 wrong-args 头
    // 由**分发器统一重写一次**（EnsRewrite——头 = 拆分调用名），实现
    // 面不再看调用名形状（原逐位点 ends_with 判别式退役）。set/
    // restore 配对（A1-b 后载体 = Interp::ens_rewrite）；actual <
    // inserted 的放弃守卫由 render 侧同律。
    // P2 目标形态 3：根 ensemble 改写 + 拆分形头双语境改嵌套块级
    // RAII 守卫。两字段不相交、恢复点后无读取（out 直接返回）——
    // 嵌套退出序与原恢复序无观察差；wrong-args 的即席渲染仍在
    // map_err 内、守卫在席时执行（原注释约束逐字保持）。
    let out = {
        let mut rw_ctx = crate::interp::ctx_guard::EnsRewriteGuard::arm(interp);
        let interp = &mut *rw_ctx;
        interp.ens_rewrite = Some(crate::error::EnsRewrite {
            source: vec![invoked.to_string()],
            removed: 1,
            inserted: 1,
            arg_positions: Vec::new(),
        });
        // WrongArgsMsg 族（array/dict/zlib/binary——D1 主体构造侧统一）
        // 的拆分形头来源：Some(调用名) = 拆分形。
        let mut head_ctx = crate::interp::ctx_guard::NsSplitHeadGuard::arm(interp);
        let interp = &mut *head_ctx;
        interp.ns_split_head = Some(invoked.to_string());
        match fam {
            "array" => array::cmd_array(interp, &a),
            "binary" => binary::cmd_binary(interp, &a),
            "info" => crate::interp::object_system::cmd_info_entry(interp, &a),
            "namespace" => crate::interp::object_system::cmd_namespace_entry(interp, &a),
            "string" => string_cmds::cmd_string(interp, &a),
            "unicode" => misc::cmd_unicode(interp, &a),
            "zipfs" => misc::cmd_zipfs(interp, &a),
            "prefix" => misc::cmd_tcl_prefix(interp, &a),
            "zlib" => zlib::cmd_zlib(interp, &a),
            #[cfg(feature = "clock")]
            "clock" => clock::cmd_clock(interp, &a),
            #[cfg(feature = "file")]
            "file" => io::cmd_file(interp, &a),
            #[cfg(feature = "file")]
            "encoding" => io::cmd_encoding(interp, &a),
            #[cfg(feature = "io")]
            "chan" => chan_io::cmd_chan(interp, &a),
            #[cfg(feature = "exec")]
            "process" => exec_cmd::cmd_tcl_process(interp, &a),
            #[cfg(feature = "std")]
            "timer" => event::cmd_timer(interp, &a),
            _ => Err(Error::runtime(
                format!("invalid namespace-split command name \"{invoked}\""),
                ErrorCode::NotFound,
            )),
        }
        .map_err(|e| {
            // D1/X15 单源改写：
            // 1. 某些子命令（array anymore/donesearch/nextelement/for/default、
            //    info cmdtype/constant/consts/tclversion、chan postevent 等）以
            //    WrongNumArgs { command: fam, usage: Some("sub ...") } 抛出——
            //    先把前导 sub 词剥到 command 侧再进 render_ens_wrong_args，避免
            //    渲染出 `::tcl::<fam>::<sub> <sub> ...` 双子命令词。
            // 2. WrongArgsMsg 以 `"<fam> <sub> ..."`（如 `encoding user ` 带尾
            //    空格）抛出时直接用调用名替换 `<fam> <sub>`（保留尾空格）。
            let normalized = match e {
                Error::WrongNumArgs {
                    mut command,
                    expected,
                    actual,
                    mut usage,
                } => {
                    if command == fam {
                        if let Some(u) = usage.as_deref() {
                            if u == sub {
                                command = format!("{fam} {sub}");
                                usage = Some("".into());
                            } else if let Some(rest) =
                                u.strip_prefix(sub).and_then(|r| r.strip_prefix(' '))
                            {
                                command = format!("{fam} {sub}");
                                usage = Some(rest.into());
                            }
                        }
                    }
                    Error::WrongNumArgs {
                        command,
                        expected,
                        actual,
                        usage,
                    }
                }
                Error::WrongArgsMsg(m) => {
                    const PREFIX: &str = "wrong # args: should be \"";
                    let fam_sub = format!("{fam} {sub}");
                    if let Some(inner) = m.strip_prefix(PREFIX).and_then(|s| s.strip_suffix('"')) {
                        let qinv = crate::value::tcl_quote(invoked);
                        if inner == fam_sub {
                            return Error::WrongArgsMsg(format!("{PREFIX}{qinv}\""));
                        } else if let Some(after) = inner
                            .strip_prefix(&fam_sub)
                            .and_then(|r| r.strip_prefix(' '))
                        {
                            return Error::WrongArgsMsg(format!("{PREFIX}{qinv} {after}\""));
                        }
                    }
                    Error::WrongArgsMsg(m)
                }
                other => other,
            };
            // D1：wrong-args 于作用域内即席渲染（头 = 拆分调用名）——
            // restore 后渲染则状态已清、头回平面形（首批实测回归案）。
            super::commands::namespace::render_ens_wrong_args(interp, normalized)
        })
    };
    out
}

/// 拆分行宏摊平：整表展开（数组字面量须整体出自宏——单宏位不能膨胀
/// 为多元素）。`ns_split_parts! { fam, usage, [subs...]; ... }` →
/// `(&[CmdEntry...], &[(&str, &[&str])])`——行表 + 族×子命令精确名册
/// （转发器的在册校验同源，双表单点维护）。
macro_rules! ns_split_parts {
    ($($fam:literal, $usage:literal, [$($sub:literal),* $(,)?];)*) => {
        (
            &[
                $(
                    $(
                        CmdEntry {
                            name: concat!("::tcl::", $fam, "::", $sub),
                            func: cmd_ns_split_forward,
                            cat: Standard,
                            cmd_id: None,
                            usage: $usage,
                            help: concat!("Namespace-split form of ", $fam),
                        }
                    ),*
                ,)*
            ],
            &[
                $( ($fam, &[$($sub),*]) ),*
            ],
        )
    };
}

/// 无 feature 门槛的族（对应顶层命令在 CMD_TABLE 主表注册）。
/// ::tcl::mathfunc 的导出面（oracle `namespace export` 逐名钉形，
/// 2026-12-05；序 = oracle 枚举序）。
static MATHFUNC_EXPORTS: &[&str] = &[
    "abs",
    "acos",
    "acosh",
    "asin",
    "asinh",
    "atan",
    "atanh",
    "atan2",
    "bool",
    "cbrt",
    "ceil",
    "copysign",
    "cos",
    "cosh",
    "dim",
    "double",
    "entier",
    "erf",
    "erfc",
    "exp",
    "exp2",
    "expm1",
    "floor",
    "fma",
    "fmod",
    "gamma",
    "hypot",
    "int",
    "isfinite",
    "isinf",
    "isnan",
    "isnormal",
    "isqrt",
    "issubnormal",
    "isunordered",
    "ldexp",
    "lgamma",
    "log",
    "log10",
    "log1p",
    "log2",
    "logb",
    "max",
    "min",
    "nextafter",
    "pow",
    "rand",
    "remainder",
    "round",
    "signbit",
    "sin",
    "sinh",
    "sqrt",
    "srand",
    "tan",
    "tanh",
    "trunc",
    "wide",
];

/// Test/metadata view of the namespace-split roster (single source check).
#[allow(dead_code)]
pub(crate) fn ns_split_families() -> &'static [(&'static str, &'static [&'static str])] {
    CMD_TABLE_NS_SPLIT_PARTS.1
}

static CMD_TABLE_NS_SPLIT_PARTS: (&[CmdEntry], &[(&str, &[&str])]) = ns_split_parts! {
    "array", "subcommand ?arg ...?", ["anymore", "default", "donesearch",
        "exists", "for", "get", "names", "nextelement", "set", "size",
        "startsearch", "statistics", "unset"];
    "binary", "subcommand ?arg ...?", ["decode", "encode", "format", "scan"];
    "info", "subcommand ?arg ...?", ["args", "body", "cmdcount", "cmdtype",
        "commands", "complete", "constant", "consts", "coroutine", "default",
        "errorstack", "exists", "frame", "functions", "globals", "hostname",
        "level", "library", "loaded", "locals", "nameofexecutable", "patchlevel",
        "procs", "script", "sharedlibextension", "tclversion", "vars"];
    "namespace", "subcommand ?arg ...?", ["children", "code", "current",
        "delete", "ensemble", "eval", "exists", "export", "forget", "import",
        "inscope", "origin", "parent", "path", "qualifiers", "tail", "unknown",
        "upvar", "which"];
    "prefix", "subcommand ?arg ...?", ["all", "longest", "match"];
    "string", "subcommand ?arg ...?", ["cat", "compare", "equal", "first",
        "index", "insert", "is", "last", "length", "map", "match", "range",
        "repeat", "replace", "reverse", "tolower", "totitle", "toupper",
        "trim", "trimleft", "trimright", "wordend", "wordstart"];
    "unicode", "tonfc|tonfd|tonfkc|tonfkd ?-profile PROFILE? STRING",
        ["tonfc", "tonfd", "tonfkc", "tonfkd"];
    "zipfs", "subcommand ?arg ...?", ["Find", "canonical", "exists",
        "find", "info", "list", "lmkimg", "lmkzip", "mkimg", "mkkey", "mkzip",
        "mount", "mountdata", "root", "tcl_library_init", "unmount"];
    "zlib", "subcommand ?arg ...?", ["adler32", "compress", "crc32",
        "decompress", "deflate", "gunzip", "gzip", "inflate", "push", "stream"];
};
static CMD_TABLE_NS_SPLIT: &[CmdEntry] = CMD_TABLE_NS_SPLIT_PARTS.0;
static CMD_TABLE_NS_SPLIT_SUBS: &[(&str, &[&str])] = CMD_TABLE_NS_SPLIT_PARTS.1;

/// 转发器在册校验的名册并集：无门槛族 + 门槛族（gate 缺席时空表，
/// 校验恒 false——与该族命令未注册同形）。
static NS_SPLIT_FWD_SUBS: &[(&str, &[&str])] = CMD_TABLE_NS_SPLIT_SUBS;
#[cfg(any(
    feature = "clock",
    feature = "file",
    feature = "io",
    feature = "exec",
    feature = "std"
))]
static NS_SPLIT_FWD_SUBS_GATED: &[(&str, &[&str])] = &[
    #[cfg(feature = "clock")]
    ("clock", CMD_TABLE_NS_SPLIT_CLOCK_SUBS[0].1),
    #[cfg(all(feature = "file", feature = "encoding"))]
    ("encoding", CMD_TABLE_NS_SPLIT_ENCODING_SUBS[0].1),
    #[cfg(feature = "file")]
    ("file", CMD_TABLE_NS_SPLIT_FILE_SUBS[0].1),
    #[cfg(feature = "io")]
    ("chan", CMD_TABLE_NS_SPLIT_IO_SUBS[0].1),
    #[cfg(feature = "exec")]
    ("process", CMD_TABLE_NS_SPLIT_EXEC_SUBS[0].1),
    #[cfg(feature = "std")]
    ("timer", CMD_TABLE_NS_SPLIT_EVENT_SUBS[0].1),
];
#[cfg(not(any(
    feature = "clock",
    feature = "file",
    feature = "io",
    feature = "exec",
    feature = "std"
)))]
static NS_SPLIT_FWD_SUBS_GATED: &[(&str, &[&str])] = &[];

/// feature 门槛族——与各自顶层命令同 gate（registry register_builtins
/// 的分表注册同构）。
#[cfg(feature = "clock")]
static CMD_TABLE_NS_SPLIT_CLOCK_PARTS: (&[CmdEntry], &[(&str, &[&str])]) = ns_split_parts! {
    "clock", "subcommand ?arg ...?", ["ConvertLocalToUTC", "GetDateFields",
        "GetJulianDayFromEraYearMonthDay", "GetJulianDayFromEraYearWeekDay",
        "add", "catch", "clicks", "format", "getenv", "microseconds",
        "milliseconds", "monotonic", "scan", "seconds"];
};
#[cfg(feature = "clock")]
static CMD_TABLE_NS_SPLIT_CLOCK: &[CmdEntry] = CMD_TABLE_NS_SPLIT_CLOCK_PARTS.0;
#[cfg(feature = "clock")]
static CMD_TABLE_NS_SPLIT_CLOCK_SUBS: &[(&str, &[&str])] = CMD_TABLE_NS_SPLIT_CLOCK_PARTS.1;
#[cfg(feature = "file")]
static CMD_TABLE_NS_SPLIT_FILE_PARTS: (&[CmdEntry], &[(&str, &[&str])]) = ns_split_parts! {
    "file", "subcommand ?arg ...?", ["atime", "attributes", "channels",
        "copy", "delete", "dirname", "executable", "exists", "extension",
        "home", "isdirectory", "isfile", "join", "link", "lstat", "mkdir",
        "mtime", "nativename", "normalize", "owned", "pathtype", "readable",
        "readlink", "rename", "rootname", "separator", "size", "split", "stat",
        "system", "tail", "tempdir", "tempfile", "tildeexpand", "type",
        "volumes", "writable"];
};
#[cfg(feature = "file")]
static CMD_TABLE_NS_SPLIT_FILE: &[CmdEntry] = CMD_TABLE_NS_SPLIT_FILE_PARTS.0;
#[cfg(feature = "file")]
static CMD_TABLE_NS_SPLIT_FILE_SUBS: &[(&str, &[&str])] = CMD_TABLE_NS_SPLIT_FILE_PARTS.1;
#[cfg(all(feature = "file", feature = "encoding"))]
static CMD_TABLE_NS_SPLIT_ENCODING_PARTS: (&[CmdEntry], &[(&str, &[&str])]) = ns_split_parts! {
    "encoding", "option ?arg ...?", ["convertfrom", "convertto", "dirs",
        "names", "profiles", "system", "user"];
};
#[cfg(all(feature = "file", feature = "encoding"))]
static CMD_TABLE_NS_SPLIT_ENCODING: &[CmdEntry] = CMD_TABLE_NS_SPLIT_ENCODING_PARTS.0;
#[cfg(all(feature = "file", feature = "encoding"))]
static CMD_TABLE_NS_SPLIT_ENCODING_SUBS: &[(&str, &[&str])] = CMD_TABLE_NS_SPLIT_ENCODING_PARTS.1;
#[cfg(feature = "io")]
static CMD_TABLE_NS_SPLIT_IO_PARTS: (&[CmdEntry], &[(&str, &[&str])]) = ns_split_parts! {
    "chan", "subcommand ?arg ...?", ["blocked", "close", "copy", "create",
        "eof", "event", "flush", "gets", "isbinary", "names", "pending",
        "pipe", "pop", "postevent", "push", "puts", "read", "seek", "tell",
        "truncate"];
};
#[cfg(feature = "io")]
static CMD_TABLE_NS_SPLIT_IO: &[CmdEntry] = CMD_TABLE_NS_SPLIT_IO_PARTS.0;
#[cfg(feature = "io")]
static CMD_TABLE_NS_SPLIT_IO_SUBS: &[(&str, &[&str])] = CMD_TABLE_NS_SPLIT_IO_PARTS.1;
#[cfg(feature = "exec")]
static CMD_TABLE_NS_SPLIT_EXEC_PARTS: (&[CmdEntry], &[(&str, &[&str])]) = ns_split_parts! {
    "process", "subcommand ?arg ...?", ["autopurge", "list", "purge", "status"];
};
#[cfg(feature = "exec")]
static CMD_TABLE_NS_SPLIT_EXEC: &[CmdEntry] = CMD_TABLE_NS_SPLIT_EXEC_PARTS.0;
#[cfg(feature = "exec")]
static CMD_TABLE_NS_SPLIT_EXEC_SUBS: &[(&str, &[&str])] = CMD_TABLE_NS_SPLIT_EXEC_PARTS.1;
#[cfg(feature = "std")]
static CMD_TABLE_NS_SPLIT_EVENT_PARTS: (&[CmdEntry], &[(&str, &[&str])]) = ns_split_parts! {
    "timer", "subcommand ?arg ...?", ["at", "cancel", "idle", "in", "info", "sleep"];
};
#[cfg(feature = "std")]
static CMD_TABLE_NS_SPLIT_EVENT: &[CmdEntry] = CMD_TABLE_NS_SPLIT_EVENT_PARTS.0;
#[cfg(feature = "std")]
static CMD_TABLE_NS_SPLIT_EVENT_SUBS: &[(&str, &[&str])] = CMD_TABLE_NS_SPLIT_EVENT_PARTS.1;

#[cfg(feature = "test-support")]
static CMD_TABLE_TEST_SUPPORT: &[CmdEntry] = &[
    CmdEntry {
        name: "testbytestring",
        func: crate::interp::test_support::cmd_testbytestring,
        cat: Standard,
        cmd_id: None,
        usage: "hexEscapes",
        help: "Create byte string from escapes",
    },
    CmdEntry {
        name: "testevalex",
        func: crate::interp::test_support::cmd_testevalex,
        cat: Standard,
        cmd_id: None,
        usage: "script ?global?",
        help: "Eval in compiled context",
    },
    CmdEntry {
        name: "testsetplatform",
        func: crate::interp::test_support::cmd_testsetplatform,
        cat: Standard,
        cmd_id: None,
        usage: "platform",
        help: "Set platform type",
    },
    CmdEntry {
        name: "testgetplatform",
        func: crate::interp::test_support::cmd_testgetplatform,
        cat: Standard,
        cmd_id: None,
        usage: "",
        help: "Get platform type",
    },
    CmdEntry {
        name: "testbytelength",
        func: crate::interp::test_support::cmd_testbytelength,
        cat: Standard,
        cmd_id: None,
        usage: "string",
        help: "Byte length",
    },
];

// testpreferstable 触碰 interp.pkg（package feature 门控字段）——双门
// （test-support 实用构建恒与 package 同开；单独开 test-support 不破坏
// 编译）。
#[cfg(all(feature = "test-support", feature = "package"))]
static CMD_TABLE_TEST_SUPPORT_PKG: &[CmdEntry] = &[CmdEntry {
    name: "testpreferstable",
    func: crate::interp::test_support::cmd_testpreferstable,
    cat: Standard,
    cmd_id: None,
    usage: "",
    help: "Reset package prefer to stable",
}];

impl Interp {
    /// test-support 命令表注册（tclTest.c TestCommonInit 对应物——
    /// 双入口同源单表：① interp 构造点（oracle 静态构建
    /// TcltestStaticInit 后置回调「所有 interp」面，rtcl 静态二进制
    /// 同形）② `load {} Tcltest`（dynmod::static_libraries 的
    /// Tcltest_Init，oracle 共享构建 tclAppInit 面）。
    pub(crate) fn register_test_support(&mut self) {
        #[cfg(feature = "test-support")]
        for entry in CMD_TABLE_TEST_SUPPORT {
            self.register_entry(entry);
        }
        #[cfg(all(feature = "test-support", feature = "package"))]
        for entry in CMD_TABLE_TEST_SUPPORT_PKG {
            self.register_entry(entry);
        }
    }

    /// Insert a `CmdEntry` into the interpreter tables.
    fn register_entry(&mut self, entry: &CmdEntry) {
        if self
            .cmd
            .builtin_insert(entry.name.to_string(), entry.func)
            .is_none()
        {
            self.note_new_command(entry.name);
        }
        self.command_categories
            .insert(entry.name.to_string(), entry.cat);
        self.command_meta.insert(
            entry.name.to_string(),
            CommandMeta {
                usage: entry.usage,
                help: entry.help,
                split: None,
            },
        );
        self.invalidate(InvalidationReason::TableMutated);
    }

    /// Register all built-in commands from the master table.
    pub(super) fn register_builtins(&mut self) {
        // ::rtcl 命名空间（ARCH-TODO A1，2026-12-06 用户裁定 = 必须
        // import）：rtcl 专属命令面（原 :: 顶层白名单隐藏面）的家。
        // 命名空间在席（info commands 的 pattern 解析按 ns 走查）+
        // 全量导出（namespace import ::rtcl::* 的前提——注册的内建
        // 不自动导出）。
        self.ensure_ns_path("::rtcl");
        self.ensure_ns_path("::rtcl::json");
        if let Some(info) = self.ns.namespaces.get_mut("::rtcl") {
            if info.export_patterns.is_empty() {
                info.export_patterns.push("*".to_string());
            }
        }
        if let Some(info) = self.ns.namespaces.get_mut("::rtcl::json") {
            if info.export_patterns.is_empty() {
                info.export_patterns.push("*".to_string());
            }
        }
        for entry in CMD_TABLE {
            self.register_entry(entry);
        }
        #[cfg(feature = "package")]
        for entry in CMD_TABLE_PKG {
            self.register_entry(entry);
        }
        #[cfg(feature = "clock")]
        for entry in CMD_TABLE_CLOCK {
            self.register_entry(entry);
        }
        #[cfg(feature = "file")]
        for entry in CMD_TABLE_FILE {
            self.register_entry(entry);
        }
        #[cfg(feature = "io")]
        for entry in CMD_TABLE_IO {
            self.register_entry(entry);
        }
        #[cfg(feature = "exec")]
        for entry in CMD_TABLE_EXEC {
            self.register_entry(entry);
        }
        #[cfg(any(feature = "regexp", feature = "regexp-lite"))]
        for entry in CMD_TABLE_REGEXP {
            self.register_entry(entry);
        }
        #[cfg(feature = "signal")]
        for entry in CMD_TABLE_SIGNAL {
            self.register_entry(entry);
        }
        #[cfg(feature = "env")]
        for entry in CMD_TABLE_ENV {
            self.register_entry(entry);
        }
        #[cfg(feature = "std")]
        for entry in CMD_TABLE_EVENT {
            self.register_entry(entry);
        }
        // tcltest 支持命令（test-support feature 门控——CMD_TABLE 正规
        // 路径：register_entry 维护 command_order = info commands 可列）。
        self.register_test_support();
        for entry in CMD_TABLE_ENSEMBLE {
            self.register_entry(entry);
        }
        for entry in CMD_TABLE_MATHFUNC {
            self.register_entry(entry);
        }
        // T10 平行拆分族（2026-12-04）：::tcl::<family>::<sub> 转发注册
        // ——独立命令形态（oracle 钉形：坏子命令 = invalid command name
        // 非 ensemble bad-option），usage 嵌调用名。
        for entry in CMD_TABLE_NS_SPLIT {
            self.register_entry(entry);
        }
        #[cfg(feature = "clock")]
        for entry in CMD_TABLE_NS_SPLIT_CLOCK {
            self.register_entry(entry);
        }
        #[cfg(feature = "file")]
        for entry in CMD_TABLE_NS_SPLIT_FILE {
            self.register_entry(entry);
        }
        #[cfg(all(feature = "file", feature = "encoding"))]
        for entry in CMD_TABLE_NS_SPLIT_ENCODING {
            self.register_entry(entry);
        }
        #[cfg(feature = "io")]
        for entry in CMD_TABLE_NS_SPLIT_IO {
            self.register_entry(entry);
        }
        #[cfg(feature = "exec")]
        for entry in CMD_TABLE_NS_SPLIT_EXEC {
            self.register_entry(entry);
        }
        #[cfg(feature = "std")]
        for entry in CMD_TABLE_NS_SPLIT_EVENT {
            self.register_entry(entry);
        }
        // 拆分命令身份写入**条目元数据**（单表身份）：转发器不再只靠
        // 调用名反推族/子命令，rename/hide 由 meta 载体自然跟随。
        for (fam, subs) in NS_SPLIT_FWD_SUBS
            .iter()
            .chain(NS_SPLIT_FWD_SUBS_GATED.iter())
        {
            for sub in *subs {
                if let Some(m) = self
                    .command_meta
                    .get_mut(&format!("::tcl::{}::{}", fam, sub))
                {
                    m.split = Some((fam, sub));
                }
            }
        }
        // tclsh 的 BuiltinFuncTable 注册即创建 ::tcl::mathfunc 名字空间
        // ——没有它 `info commands ::tcl::mathfunc::*` 列出 0 项（命令
        // 在、可调用，唯独不可列；oracle 58 项）。::tcl::dict/::tcl::
        // mathop/::tcl::unsupported 同理（stdlib.tcl 的 namespace eval
        // 退役后由注册面直接建——ensemble 表命令的可列性依赖）。
        //
        // 序红线（2026-12-04）：`namespace children ::tcl` 的枚举 =
        // tcl_order 重放本表**插入序**（Pkg 由 vendored init.tcl 尾
        // 插）——oracle 枚举序 `file timer zipfs clock info binary
        // namespace array encoding mathop zlib unsupported Pkg chan
        // dict mathfunc prefix unicode process string` 经 tcl_order
        // 逆搜钉得本序（三段：file/namespace 先行 → dict/mathop/
        // mathfunc 原组 → 其余族尾段；feature 缺席的族自然跳过）。
        #[cfg(feature = "file")]
        self.ensure_ns_path("::tcl::file");
        self.ensure_ns_path("::tcl::namespace");
        // rtcl-only 命令（非 tcl 9.1）隐藏于 info commands——不阻塞
        // tcltest ::tcltest::* 的 namespace import（grapheme.test 钉形：
        // can't import command "debug": already exists）。

        for ns in ["::tcl::dict", "::tcl::mathop", "::tcl::mathfunc"] {
            self.ensure_ns_path(ns);
        }
        // 导出面（oracle 钉形：::tcl::mathop 导 `*`；::tcl::mathfunc 导
        // 71 个显式函数名——mathop.test 的 namespace import
        // ::tcl::mathop::* / TestOp 变体 3 依赖此面；空导出面使导入
        // 全被过滤 = invalid command name "::testmathop2::+"）。
        if let Some(info) = self.ns.namespaces.get_mut("::tcl::mathop") {
            info.export_patterns = vec!["*".to_string()];
        }
        if let Some(info) = self.ns.namespaces.get_mut("::tcl::mathfunc") {
            info.export_patterns = MATHFUNC_EXPORTS.iter().map(|s| s.to_string()).collect();
        }
        for ns in [
            "::tcl::prefix",
            "::tcl::string",
            "::tcl::info",
            "::tcl::zlib",
        ] {
            self.ensure_ns_path(ns);
        }
        #[cfg(feature = "std")]
        self.ensure_ns_path("::tcl::timer");
        self.ensure_ns_path("::tcl::unsupported");
        // ::tcl::unsupported 导出面（oracle C 端 ensemble 注册即导出
        //——assemble.test 的 namespace import tcl::unsupported::assemble
        // 面）。显式导出全部子命令（含 grapheme/clock 等 helper 面）。
        if let Some(info) = self.ns.namespaces.get_mut("::tcl::unsupported") {
            info.export_patterns = vec!["*".to_string()];
        }
        #[cfg(all(feature = "file", feature = "encoding"))]
        self.ensure_ns_path("::tcl::encoding");
        #[cfg(feature = "exec")]
        self.ensure_ns_path("::tcl::process");
        #[cfg(feature = "clock")]
        self.ensure_ns_path("::tcl::clock");
        self.ensure_ns_path("::tcl::unicode");
        for ns in ["::tcl::array", "::tcl::binary", "::tcl::zipfs"] {
            self.ensure_ns_path(ns);
        }
        #[cfg(feature = "io")]
        self.ensure_ns_path("::tcl::chan");
    }

    /// 内建名 → 内建本体 fn（M3 遮蔽感知折叠的判别基准）：`commands`
    /// 表的同名条目 fn 与此相同 = 内建自身注册（register_builtins 落
    /// 表，非遮蔽）；不同 = 注册后的覆盖（宿主 register_command /
    /// alias dispatcher / oo 对象命令——都会经
    /// invalidate(Tier1LeafRenamed) bump，扫描期仍在册者即活遮蔽）。
    /// 与 register_builtins 同表集
    /// 同 cfg 门。
    ///
    /// 探针走 [`Interp::canonical_builtins`] 合并底表（首探惰性构建
    /// 一次，其后 O(1)）；旧实现逐表 `iter().find`——未中名扫到表尾，
    /// ~600 名 × 10 表，每未中键数千次字节比对。OO 每实例一条命令键
    /// 的场景下，每次编译缝的遮蔽扫描对全表做 n 遍——task/ooperf 剖析
    /// 75% 周期聚在此，O(存活对象数) 分派退化的第二元。
    pub(crate) fn canonical_builtin_fn(&self, name: &str) -> Option<CommandFunc> {
        if let Some(map) = self.canonical_builtins.borrow().as_ref() {
            return map.get(name).copied();
        }
        // 未中底表：构建一次（表集进程内静态，永不失效）。fill 顺序 =
        // 原 `or_else` 链顺序，`entry().or_insert` 即首表优先。
        fn fill(map: &mut CanonMap, table: &[CmdEntry]) {
            for e in table {
                map.entry(e.name).or_insert(e.func);
            }
        }
        let mut map = CanonMap::default();
        fill(&mut map, CMD_TABLE);
        #[cfg(feature = "package")]
        fill(&mut map, CMD_TABLE_PKG);
        #[cfg(feature = "clock")]
        fill(&mut map, CMD_TABLE_CLOCK);
        #[cfg(feature = "file")]
        fill(&mut map, CMD_TABLE_FILE);
        #[cfg(feature = "io")]
        fill(&mut map, CMD_TABLE_IO);
        #[cfg(feature = "exec")]
        fill(&mut map, CMD_TABLE_EXEC);
        #[cfg(any(feature = "regexp", feature = "regexp-lite"))]
        fill(&mut map, CMD_TABLE_REGEXP);
        #[cfg(feature = "signal")]
        fill(&mut map, CMD_TABLE_SIGNAL);
        #[cfg(feature = "env")]
        fill(&mut map, CMD_TABLE_ENV);
        #[cfg(feature = "std")]
        fill(&mut map, CMD_TABLE_EVENT);
        fill(&mut map, CMD_TABLE_ENSEMBLE);
        fill(&mut map, CMD_TABLE_MATHFUNC);
        let built = super::Rc::new(map);
        *self.canonical_builtins.borrow_mut() = Some(super::Rc::clone(&built));
        built.get(name).copied()
    }

    /// tclsh 9.1.0's `::` command-table registration sequence, recovered
    /// from tclBasic.c 9.1.0 (builtInCmds[] generic core + OS interface,
    /// ensembleCommands[], TclInterpInit) + init.tcl + tclsh's stdin
    /// `history add` auto-load, validated by replaying the Tcl hash-table
    /// mechanics against the oracle's `info commands` (specs/tclhash/
    /// fit_model.py; the 9.1 replay reproduces the oracle listing
    /// byte-for-byte once every name in this list is registered).
    /// `info commands`/`info procs` replay the iteration order from this
    /// sequence, so it must match tclsh exactly. 8.6.17's sequence (git
    /// history) differed: `case` (removed in 9.1) sat after `gets`, and
    /// the const/coroinject/coroprobe/divmod/fpclassify/frexp/ledit/
    /// lfilter/lpop/lremove/lseq/modf/remquo/timer/unicode/zipfs/
    /// timerate names were absent.
    const TCL_INIT_CMD_ORDER: &[&str] = &[
        // builtInCmds[] — generic core (9.1.0, tclBasic.c registration order)
        "append",
        "apply",
        "break",
        "catch",
        "concat",
        "const",
        "continue",
        "coroinject",
        "coroprobe",
        "coroutine",
        "divmod",
        "error",
        "eval",
        "expr",
        "for",
        "foreach",
        "format",
        "fpclassify",
        "frexp",
        "global",
        "if",
        "incr",
        "join",
        "lappend",
        "lassign",
        "ledit",
        "lfilter",
        "lindex",
        "linsert",
        "list",
        "llength",
        "lmap",
        "lpop",
        "lrange",
        "lremove",
        "lrepeat",
        "lreplace",
        "lreverse",
        "lsearch",
        "lseq",
        "lset",
        "lsort",
        "modf",
        "package",
        "proc",
        "regexp",
        "regsub",
        "remquo",
        "rename",
        "return",
        "scan",
        "set",
        "split",
        "subst",
        "switch",
        "tailcall",
        "throw",
        "trace",
        "try",
        "unset",
        "uplevel",
        "upvar",
        "variable",
        "while",
        "yield",
        "yieldto",
        // builtInCmds[] — OS interface
        "after",
        "cd",
        "close",
        "eof",
        "exec",
        "exit",
        "fblocked",
        "fconfigure",
        "fcopy",
        "fileevent",
        "flush",
        "gets",
        "glob",
        "load",
        "open",
        "pid",
        "puts",
        "pwd",
        "read",
        "seek",
        "socket",
        "source",
        "tell",
        "time",
        "timerate",
        "unload",
        "update",
        "vwait",
        // ensembleCommands[] — global-table ensembles (the ::tcl::* ones
        // — binary encode/decode, ::tcl::prefix, ::tcl::process,
        // ::tcl::unsupported::grapheme — register into namespace tables)
        "array",
        "binary",
        "chan",
        "clock",
        "dict",
        "encoding",
        "file",
        "info",
        "namespace",
        "string",
        "timer",
        "unicode",
        "zipfs",
        "zlib",
        // TclInterpInit
        "interp",
        // init.tcl proc definitions (tclsh startup)
        "tclLog",
        "unknown",
        "auto_load",
        "auto_load_index",
        "auto_qualify",
        "auto_import",
        "auto_execok",
        // tclsh stdin: RecordAndEvalObj's `history add` auto-loads history
        // before the first user command
        "history",
    ];

    /// Seed the command iteration order from [`Self::TCL_INIT_CMD_ORDER`]
    /// (present builtins in tclsh sequence), then append rtcl's superset
    /// commands and hide them from `info commands`.
    pub(crate) fn seed_command_order(&mut self) {
        // 种子序（ARCH-TODO §5 step-2 / B1-a）：目标序列 = canonical
        // 名按 tclsh 注册序（TCL_INIT_CMD_ORDER——保留**序**职责，白
        // 名单职责已随 A1 退役）先行，其余注册序条目随后（::tcl::
        // mathop 表的迭代序须与 tclsh 的 mathOpCmds[] 逐位同）。序列
        // 直接灌入统一表的每命名空间序表（fresh 重建 = 对同序列做
        // tcl_order 重放的桶布局）；旧 command_order 账本随表序切读
        // 退役。
        //
        // 注册序账 = 注册漏斗（note_insert）的 boot 期追加序（注册原
        // 形键，与旧 command_order 账本同源同序——种子重排的消费面，
        // seed 灌毕 drain，post-seed 不再入账）。
        let old_log = self.cmd.drain_registration_sequence();

        // Table keys may be stored bare or `::`-prefixed (stdlib
        // `proc ::history` keeps its leading colons).
        fn stored_key(interp: &Interp, k: &str) -> bool {
            let alt = format!("::{}", k);
            interp.cmd.entries.contains_key(k) || interp.cmd.entries.contains_key(&alt)
        }

        // Canonical pass: present canonical names in tclsh's sequence
        // (the seed text is the CANONICAL form; the listing walk maps
        // stored `::`-prefixed variants back onto it).
        let mut seq: Vec<String> = Vec::new();
        let mut canonical_logged: Vec<String> = Vec::new();
        for name in Self::TCL_INIT_CMD_ORDER {
            if stored_key(self, name) {
                seq.push(name.to_string());
                canonical_logged.push(name.to_string());
            }
        }
        // Registration-order pass: every pre-seed live command joins the
        // sequence in its original registration order, canonical names
        // skipped (already placed); dead keys dropped (seed-time
        // liveness — the old log pass's is_live filter).
        let canonical_names: crate::interp::varmap::FxHashedSet<&str> =
            Self::TCL_INIT_CMD_ORDER.iter().copied().collect();
        let mut seen: crate::interp::varmap::FxHashedSet<String> =
            canonical_logged.iter().cloned().collect();
        for k in &old_log {
            if canonical_names.contains(k.as_str()) || seen.contains(k) {
                continue;
            }
            if !self.cmd.is_live(k) {
                continue;
            }
            seen.insert(k.clone());
            seq.push(k.clone());
        }
        // 统一表序种子：目标序列灌入每命名空间序表（fresh 重建 = 对
        // 同序列做 tcl_order 重放的桶布局）；注册序账随之清空。
        self.cmd.reseed_order(seq);
    }

    // -- Command registration ------------------------------------------------

    /// Register an external command (always categorised as Extension).
    /// ARCH-TODO A1（2026-12-06）：宿主扩展不再默认隐藏——:: 面如实
    /// 列举（oracle 语义：存在即可见）；宿主要不可见走 oracle 的
    /// interp hide 面（hidden_cmds）。
    pub fn register_command(&mut self, name: &str, func: CommandFunc) {
        if self.cmd.builtin_insert(name.to_string(), func).is_none() {
            self.note_new_command(name);
        }
        self.command_categories
            .insert(name.to_string(), CommandCategory::Extension);
        // A host command shadowing a Tier-1 name (`set`/`if`/…) must
        // retire compiled bodies' inline folds, like the script-side
        // define paths do.
        self.invalidate(InvalidationReason::Tier1LeafRenamed { key: name });
        self.invalidate(InvalidationReason::TableMutated);
    }

    /// Register an external command with metadata (usage + help).
    pub fn register_command_with_meta(&mut self, name: &str, func: CommandFunc, meta: CommandMeta) {
        if self.cmd.builtin_insert(name.to_string(), func).is_none() {
            self.note_new_command(name);
        }
        self.command_categories
            .insert(name.to_string(), CommandCategory::Extension);
        self.command_meta.insert(name.to_string(), meta);
        self.invalidate(InvalidationReason::Tier1LeafRenamed { key: name });
        self.invalidate(InvalidationReason::TableMutated);
    }

    pub fn delete_command(&mut self, name: &str) -> Result<()> {
        if self.cmd.builtin_remove(name).is_none() {
            return Err(Error::invalid_command(name));
        }
        self.command_categories.remove(name);
        self.command_meta.remove(name);
        self.invalidate(InvalidationReason::Tier1LeafRenamed { key: name });
        self.invalidate(InvalidationReason::TableMutated);
        Ok(())
    }

    pub fn command_exists(&self, name: &str) -> bool {
        self.cmd.builtin_contains(name) || self.cmd.proc_contains(name)
    }

    /// Return the usage signature for a command (e.g. `"lsort ?options? list"`).
    ///
    /// For procs, the usage is auto-generated from the parameter list.
    /// Returns `None` if the command does not exist.
    pub fn command_usage(&self, name: &str) -> Option<String> {
        // Check proc definitions first — auto-generate usage from arglist
        if let Some(proc_def) = self.cmd.proc_get(name) {
            let mut parts = Vec::new();
            for (param, default) in proc_def.params.iter() {
                if param == "args" {
                    parts.push("?arg ...?".to_string());
                } else if default.is_some() {
                    // perf-lint:expect(PERF012, reason = "result-list element construction — the per-item allocation IS the output value, not loop waste")
                    parts.push(format!("?{}?", param));
                } else {
                    parts.push(param.clone());
                }
            }
            return Some(parts.join(" "));
        }
        // Then check native command metadata
        if let Some(meta) = self.command_meta.get(name) {
            return Some(meta.usage.to_string());
        }
        // OO object commands omit per-instance command_meta entries to
        // avoid O(instances) metadata memory overhead.
        if crate::interp::object_system::is_object_command_key(self, name) {
            return Some("methodName ?arg ...?".to_string());
        }
        // Command exists but has no metadata
        if self.cmd.builtin_contains(name) {
            return Some(String::new());
        }
        None
    }

    /// Return the help text for a command.
    ///
    /// Returns `None` if the command does not exist.
    pub fn command_help(&self, name: &str) -> Option<String> {
        if let Some(meta) = self.command_meta.get(name) {
            return Some(meta.help.to_string());
        }
        if crate::interp::object_system::is_object_command_key(self, name) {
            return Some("Object command".to_string());
        }
        if self.cmd.builtin_contains(name) || self.cmd.proc_contains(name) {
            return Some(String::new());
        }
        None
    }

    // -- Call dispatch (by numeric CmdId) ------------------------------------

    /// Map a `CmdId` (u16) to the corresponding command function.
    /// Derived from the same master table as `register_builtins()`.
    pub(crate) fn resolve_cmd(&self, cmd_id: u16) -> Option<CommandFunc> {
        for entry in CMD_TABLE {
            if entry.cmd_id == Some(cmd_id) {
                return Some(entry.func);
            }
        }
        #[cfg(feature = "file")]
        for entry in CMD_TABLE_FILE {
            if entry.cmd_id == Some(cmd_id) {
                return Some(entry.func);
            }
        }
        #[cfg(feature = "io")]
        for entry in CMD_TABLE_IO {
            if entry.cmd_id == Some(cmd_id) {
                return Some(entry.func);
            }
        }
        #[cfg(feature = "exec")]
        for entry in CMD_TABLE_EXEC {
            if entry.cmd_id == Some(cmd_id) {
                return Some(entry.func);
            }
        }
        #[cfg(any(feature = "regexp", feature = "regexp-lite"))]
        for entry in CMD_TABLE_REGEXP {
            if entry.cmd_id == Some(cmd_id) {
                return Some(entry.func);
            }
        }
        #[cfg(feature = "package")]
        for entry in CMD_TABLE_PKG {
            if entry.cmd_id == Some(cmd_id) {
                return Some(entry.func);
            }
        }
        #[cfg(feature = "std")]
        for entry in CMD_TABLE_EVENT {
            if entry.cmd_id == Some(cmd_id) {
                return Some(entry.func);
            }
        }
        None
    }

    /// Return the category for a command, if it exists.
    pub fn command_category(&self, name: &str) -> Option<CommandCategory> {
        if let Some(c) = self.command_categories.get(name).copied() {
            return Some(c);
        }
        // OO object commands omit per-instance command_categories entries
        // (task/oomem) — they are TclOO Extension commands.
        if crate::interp::object_system::is_object_command_key(self, name) {
            return Some(crate::command::CommandCategory::Extension);
        }
        None
    }
}

/// Usage string of a registered command (single source: CmdEntry).
pub(crate) fn usage(name: &str) -> &'static str {
    macro_rules! scan {
        ($table:expr) => {
            if let Some(e) = $table.iter().find(|e| e.name == name) {
                return e.usage;
            }
        };
    }
    scan!(CMD_TABLE);
    scan!(CMD_TABLE_ENSEMBLE);
    scan!(CMD_TABLE_MATHFUNC);
    #[cfg(feature = "clock")]
    scan!(CMD_TABLE_CLOCK);
    #[cfg(feature = "package")]
    scan!(CMD_TABLE_PKG);
    #[cfg(feature = "file")]
    scan!(CMD_TABLE_FILE);
    #[cfg(feature = "io")]
    scan!(CMD_TABLE_IO);
    #[cfg(feature = "exec")]
    scan!(CMD_TABLE_EXEC);
    #[cfg(any(feature = "regexp", feature = "regexp-lite"))]
    scan!(CMD_TABLE_REGEXP);
    #[cfg(feature = "signal")]
    scan!(CMD_TABLE_SIGNAL);
    #[cfg(feature = "env")]
    scan!(CMD_TABLE_ENV);
    #[cfg(feature = "std")]
    scan!(CMD_TABLE_EVENT);
    panic!("usage: unregistered command {name}");
}

#[cfg(all(test, feature = "io", feature = "file"))]
mod usage_tests {
    use super::usage;

    #[test]
    fn usage_lookup_covers_sites() {
        let names = [
            "cd",
            "close",
            "const",
            "dict",
            "eof",
            "exit",
            "fblocked",
            "fconfigure",
            "flush",
            "for",
            "gets",
            "interp",
            "pid",
            "puts",
            "rename",
            "seek",
            "tell",
            "trace",
            "unknown",
            "upvar",
            "while",
            "yield",
            "::rtcl::json::decode",
            "::rtcl::json::encode",
        ];
        for n in names {
            assert!(!usage(n).is_empty(), "usage for {n}");
        }
    }
}
