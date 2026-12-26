/// Master command table — single source of truth for built-in commands.
/// Both `register_builtins()` and `resolve_cmd()` are derived from this table.
/// Commands that use native VM opcodes (set, if, while, for, break, continue,
/// return, exit, expr, incr) have `cmd_id: None`.
static CMD_TABLE: &[CmdEntry] = &[
    // ── Language builtins ──────────────────────────────────────────────────
    row! { "set" => misc::cmd_set, Language, None, "varName ?newValue?", "Read or write a variable" },
    row! { "if" => control::cmd_if, Language, None, "expr1 ?then? body1 ?elseif expr2 body2 ...? ?else bodyN?", "Conditional branching" },
    row! { "while" => loops::cmd_while, Language, None, "test command", "Loop while condition is true" },
    row! { "for" => loops::cmd_for, Language, None, "start test next command", "C-style for loop" },
    row! { "break" => control::cmd_break, Language, None, "?level?", "Break out of a loop" },
    // case — 8.6 遗面（9.1 已除名）：Core Profile（ext 关）不携带。
    #[cfg(feature = "ext_rtcl")]
    row! { "::rtcl::case" => control::cmd_case, Language, None, "string ?in? ?pattern body ...?", "Obsolete glob case dispatch (tclsh 8.6 keeps it)" },
    row! { "coroutine" => coro::cmd_coroutine, Standard, None, "name cmd ?arg ...?", "Create a coroutine and run its first invocation" },
    row! { "coroinject" => coro::cmd_coroinject, Standard, None, "coroName cmd ?arg1 arg2 ...?", "Queue a command to run in a suspended coroutine on resume" },
    row! { "coroprobe" => coro::cmd_coroprobe, Standard, None, "coroName cmd ?arg1 arg2 ...?", "Run a command in a suspended coroutine without resuming" },
    #[cfg(feature = "io")]
    row! { "fcopy" => chan_io::cmd_fcopy, Standard, None, "input output ?-size size? ?-command callback?", "Copy between channels" },
    #[cfg(feature = "dynmod")]
    row! { "load" => dynmod::cmd_load, Extension, None, "?-global? ?-lazy? ?--? fileName ?prefix? ?interp?", "Attach a host-declared extension module (or dlopen a binary one)" },
    #[cfg(not(feature = "dynmod"))]
    #[cfg(all(feature = "load-cmd", unix, not(target_arch = "wasm32")))]
    row! { "load" => compat::cmd_load_dlopen, Extension, None, "?-global? ?-lazy? ?--? fileName ?prefix? ?interp?", "Load a binary extension (stub; no dynamic loader)" },
    #[cfg(feature = "net")]
    row! { "socket" => chan_io::cmd_socket, Extension, None, "?-myaddr addr? ?-myport myport? ?-async? host port", "Open a TCP client connection" },
    #[cfg(feature = "dynmod")]
    row! { "unload" => dynmod::cmd_unload, Extension, None, "?-switch ...? fileName ?prefix? ?interp?", "Detach a loaded extension module (or unload a binary one)" },
    #[cfg(not(feature = "dynmod"))]
    #[cfg(all(feature = "load-cmd", unix, not(target_arch = "wasm32")))]
    row! { "unload" => compat::cmd_unload_dlopen, Extension, None, "?-switch ...? fileName ?prefix? ?interp?", "Unload a loaded extension (stub)" },
    row! { "::rtcl::module" => dynmod::cmd_rtcl_module, Extension, None, "subcommand ?arg ...?", "Runtime module registry (load/unload/list/loaded/services)" },
    row! { "yield" => coro::cmd_yield, Standard, None, "?returnValue?", "Suspend the coroutine, returning value" },
    row! { "yieldto" => coro::cmd_yieldto, Standard, None, "command ?arg ...?", "Suspend and tailcall command in the outer context" },
    row! { "zlib::pkgconfig" => zlib::cmd_zlib_pkgconfig, Standard, None, "subcommand ?arg?", "zlib compile-time configuration (list/get)" },
    row! { "zlib" => zlib::cmd_zlib, Standard, None, "subcommand ?arg ...?", "Checksums, compress/decompress, gzip, deflate, streams (miniz_oxide)" },
    row! { "binary" => binary::cmd_binary, Standard, None, "subcommand ?arg ...?", "Convert between strings and binary data" },
    row! { "continue" => control::cmd_continue, Language, None, "?level?", "Skip to next loop iteration" },
    row! { "return" => control::cmd_return, Language, None, "?-code code? ?-level n? ?value?", "Return from a procedure" },
    row! { "exit" => control::cmd_exit, Language, None, "?returnCode?", "Exit the interpreter" },
    row! { "expr" => misc::cmd_expr, Language, None, "arg ?arg ...?", "Evaluate an expression" },
    row! { "incr" => misc::cmd_incr, Language, None, "varName ?increment?", "Increment a variable" },
    row! { "foreach" => loops::cmd_foreach, Language, Some(CmdId::Foreach as u16), "varList list ?varList list ...? command", "Iterate over list elements" },
    row! { "switch" => control::cmd_switch, Language, Some(CmdId::Switch as u16), "?-option ...? string ?pattern body ...? ?default body?", "Pattern matching" },
    row! { "try" => control::cmd_try, Language, Some(CmdId::Try as u16), "body ?handler ...? ?finally script?", "Exception handling" },
    row! { "catch" => control::cmd_catch, Language, Some(CmdId::Catch as u16), "script ?resultVarName? ?optionVarName?", "Catch exceptions" },
    row! { "proc" => proc::cmd_proc, Language, Some(CmdId::Proc as u16), "name args body", "Define a procedure" },
    row! { "rename" => proc::cmd_rename, Language, Some(CmdId::Rename as u16), "oldName newName", "Rename or delete a command" },
    row! { "eval" => proc::cmd_eval, Language, Some(CmdId::Eval as u16), "arg ?arg ...?", "Evaluate a Tcl script" },
    row! { "apply" => proc::cmd_apply, Language, Some(CmdId::Apply as u16), "lambdaExpr ?arg ...?", "Apply an anonymous function" },
    row! { "uplevel" => proc::cmd_uplevel, Language, Some(CmdId::Uplevel as u16), "?level? command ?arg ...?", "Execute in caller's scope" },
    row! { "upvar" => proc::cmd_upvar, Language, Some(CmdId::Upvar as u16), "?level? otherVar localVar ?otherVar localVar ...?", "Link to variable in caller's scope" },
    row! { "global" => proc::cmd_global, Language, Some(CmdId::Global as u16), "varName ?varName ...?", "Access global variables" },
    row! { "unset" => misc::cmd_unset, Language, Some(CmdId::Unset as u16), "?-nocomplain? ?--? varName ?varName ...?", "Delete variables" },
    row! { "subst" => misc::cmd_subst, Language, Some(CmdId::Subst as u16), "?-nobackslashes? ?-nocommands? ?-novariables? string", "Perform substitutions" },
    row! { "info" => crate::interp::extensions::cmd_info_entry, Language, Some(CmdId::Info as u16), "subcommand ?arg ...?", "Interpreter introspection" },
    row! { "error" => control::cmd_error, Language, Some(CmdId::Error as u16), "message ?errorInfo? ?errorCode?", "Raise an error" },
    // throw — tclCmdMZ.c Tcl_ThrowObjCmd（9.1 C 内建；rtcl 的 stdlib
    // proc 形退役——info procs/body 面同构）。
    row! { "throw" => control::cmd_throw, Language, None, "type message", "Throw a typed error" },
    row! { "tailcall" => control::cmd_tailcall, Language, Some(CmdId::Tailcall as u16), "command ?arg ...?", "Tail call optimisation" },
    row! { "append" => misc::cmd_append, Language, Some(CmdId::Append as u16), "varName ?value ...?", "Append to a variable" },
    // ── Standard library ───────────────────────────────────────────────────
    row! { "string" => string_cmds::cmd_string, Standard, Some(CmdId::StringCmd as u16), "subcommand ?arg ...?", "String operations" },
    row! { "unicode" => misc::cmd_unicode, Standard, None, "tonfc|tonfd|tonfkc|tonfkd ?-profile PROFILE? STRING", "Unicode normalization" },
    row! { "::tcl::build-info" => misc::cmd_tcl_build_info, Standard, None, "?option?", "Build fingerprint" },
    row! { "zipfs" => misc::cmd_zipfs, Standard, None, "subcommand ?arg ...?", "ZipFS archive and mount operations" },
    row! { "list" => list::cmd_list, Standard, Some(CmdId::List as u16), "?arg ...?", "Create a list" },
    row! { "llength" => list::cmd_llength, Standard, Some(CmdId::Llength as u16), "list", "Length of a list" },
    row! { "lindex" => list::cmd_lindex, Standard, Some(CmdId::Lindex as u16), "list ?index ...?", "Get list element by index" },
    row! { "lappend" => list::cmd_lappend, Standard, Some(CmdId::Lappend as u16), "varName ?value ...?", "Append elements to a list variable" },
    row! { "lrange" => list::cmd_lrange, Standard, Some(CmdId::Lrange as u16), "list first last", "Extract a range from a list" },
    row! { "lsearch" => list_sort::cmd_lsearch, Standard, Some(CmdId::Lsearch as u16), "?-option value ...? list pattern", "Search a list" },
    row! { "lsort" => list_sort::cmd_lsort, Standard, Some(CmdId::Lsort as u16), "?-option value ...? list", "Sort a list" },
    row! { "linsert" => list::cmd_linsert, Standard, Some(CmdId::Linsert as u16), "list index ?element ...?", "Insert elements into a list" },
    row! { "lreplace" => list::cmd_lreplace, Standard, Some(CmdId::Lreplace as u16), "list first last ?element ...?", "Replace elements in a list" },
    row! { "lassign" => list::cmd_lassign, Standard, Some(CmdId::Lassign as u16), "list ?varName ...?", "Assign list elements to variables" },
    row! { "lrepeat" => list::cmd_lrepeat, Standard, Some(CmdId::Lrepeat as u16), "count ?value ...?", "Build a list by repetition" },
    row! { "lreverse" => list::cmd_lreverse, Standard, Some(CmdId::Lreverse as u16), "list", "Reverse a list" },
    // lseq — TIP 746 (tclsh 9.1): pure numeric series; args decode per
    // tclCmdIL.c Tcl_LseqObjCmd, math per tclArithSeries.c.
    row! { "lseq" => list::cmd_lseq, Standard, None, "start ?(..|to)? end ??by? step?", "Build a numeric sequence" },
    // lpop/lremove/ledit — tclsh 9.0 commands (tclCmdIL.c Tcl_LpopObjCmd,
    // Tcl_LremoveObjCmd, Tcl_LeditObjCmd).
    row! { "lpop" => list::cmd_lpop, Standard, None, "listVar ?index ...?", "Remove and return a list element" },
    row! { "lremove" => list::cmd_lremove, Standard, None, "list ?index ...?", "Remove elements from a list by index" },
    row! { "ledit" => list::cmd_ledit, Standard, None, "listVar first last ?element ...?", "Replace elements of a list stored in variable" },
    row! { "concat" => list::cmd_concat, Standard, Some(CmdId::Concat as u16), "?arg ...?", "Concatenate arguments" },
    // const varName value — tclsh 9.1 (tclVar.c Tcl_ConstObjCmd):
    // create + VAR_CONSTANT flag; writes/unsets error.
    row! { "const" => misc::cmd_const, Language, None, "varName value", "Create a constant variable" },
    row! { "split" => list::cmd_split, Standard, Some(CmdId::Split as u16), "string ?splitChars?", "Split a string into a list" },
    row! { "join" => list::cmd_join, Standard, Some(CmdId::Join as u16), "list ?joinString?", "Join list elements into a string" },
    row! { "lmap" => list::cmd_lmap, Standard, Some(CmdId::Lmap as u16), "varList list ?varList list ...? command", "Map over list elements" },
    // lfilter — TIP 735 (tclsh 9.1): collect the first variable's value
    // while the body result is a true boolean (doc/lfilter.n,
    // tclCmdAH.c EachloopCmd TCL_EACH_FILTER).
    row! { "lfilter" => list::cmd_lfilter, Standard, None, "varList list ?varList list ...? command", "Select list elements by a boolean expression" },
    row! { "lset" => list::cmd_lset, Standard, Some(CmdId::Lset as u16), "listVar ?index? ?index ...? value", "Set a list element" },
    row! { "dict" => dict::cmd_dict, Standard, Some(CmdId::Dict as u16), "subcommand ?arg ...?", "Dictionary operations" },
    row! { "array" => array::cmd_array, Standard, Some(CmdId::Array as u16), "subcommand ?arg ...?", "Array operations" },
    row! { "format" => io::cmd_format, Standard, Some(CmdId::Format as u16), "formatString ?arg ...?", "Format a string (printf-style)" },
    row! { "scan" => misc::cmd_scan, Standard, Some(CmdId::Scan as u16), "string format ?varName ...?", "Parse a string (scanf-style)" },
    #[cfg(feature = "ext_jimtcl")]
    row! { "::rtcl::range" => loops::cmd_range, Standard, Some(CmdId::Range as u16), "?start? end ?step?", "Generate an integer range list" },
    row! { "time" => loops::cmd_time, Standard, Some(CmdId::Time as u16), "command ?count?", "Measure script execution time" },
    row! { "trace" => trace::cmd_trace, Standard, None, "option ?arg ...?", "Register variable/command/execution traces" },
    row! { "timerate" => loops::cmd_timerate, Standard, Some(CmdId::Timerate as u16), "?-direct? ?-calibrate? ?-overhead double? command ?time ?max-count??", "Measure script throughput" },
    // timer — tclsh 9.1's monotonic microsecond timer ensemble
    // (doc/timer.n; error faces pinned in judge/probes/timer91.tcl).
    row! { "timer" => event::cmd_timer, Standard, None, "subcommand ?arg ...?", "Monotonic timer events" },
    row! { "namespace" => crate::interp::extensions::cmd_namespace_entry, Language, Some(CmdId::Namespace as u16), "subcommand ?arg ...?", "Namespace operations" },
    row! { "variable" => namespace::cmd_variable, Language, Some(CmdId::Variable as u16), "?name value ...? name ?value?", "Declare namespace variable" },
    // ── Extension commands (always available) ──────────────────────────────
    row! { "puts" => io::cmd_puts, Extension, Some(CmdId::Puts as u16), "?-nonewline? ?channel? string", "Output a string" },
    #[cfg(all(feature = "ext_rtcl", feature = "unsupported-inspect"))]
    row! { "::rtcl::disassemble" => misc::cmd_disassemble, Extension, Some(CmdId::Disassemble as u16), "procName", "Show bytecode for a procedure" },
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
    row! { "::rtcl::exists" => introspect::cmd_exists, Language, None, "varName", "Check if a variable exists" },
    row! { "::rtcl::alias" => introspect::cmd_alias, Language, None, "name target ?arg ...?", "Create a command alias" },
    #[cfg(feature = "ext_jimtcl")]
    row! { "::rtcl::local" => introspect::cmd_local, Language, None, "command ?arg ...?", "Mark command as scope-local" },
    #[cfg(feature = "ext_jimtcl")]
    row! { "::rtcl::upcall" => introspect::cmd_upcall, Language, None, "command ?arg ...?", "Call the original (overridden) command" },
    row! { "unknown" => introspect::cmd_unknown, Language, None, "cmdName ?arg ...?", "Handler for unknown commands" },
    #[cfg(feature = "ext_jimtcl")]
    row! { "::rtcl::defer" => introspect::cmd_defer, Language, None, "script", "Run script when scope exits" },
    row! { "::rtcl::ref" => introspect::cmd_ref, Language, None, "value ?tag?", "Create a reference" },
    row! { "::rtcl::getref" => introspect::cmd_getref, Language, None, "reference", "Get value of a reference" },
    row! { "::rtcl::setref" => introspect::cmd_setref, Language, None, "reference value", "Set value of a reference" },
    row! { "::rtcl::collect" => introspect::cmd_collect, Language, None, "", "Collect unreferenced references" },
    row! { "::rtcl::finalize" => introspect::cmd_finalize, Language, None, "reference ?script?", "Set or get reference finalizer" },
    #[cfg(feature = "ext_jimtcl")]
    row! { "::rtcl::stacktrace" => introspect::cmd_stacktrace, Language, None, "", "Return the current call stack" },
    #[cfg(feature = "ext_jimtcl")]
    row! { "::rtcl::pack" => introspect::cmd_pack, Standard, None, "value -intle|-intbe|-floatle|-floatbe|-str width", "Pack a value into binary" },
    #[cfg(feature = "ext_jimtcl")]
    row! { "::rtcl::unpack" => introspect::cmd_unpack, Standard, None, "binValue -intle|-intbe|-floatle|-floatbe|-str offset width", "Unpack binary data" },
    // jimtcl bare `+ - * /` 别名已删除（tcl 9.1 无顶层算术命令——oracle
    // `+ 1 2` = invalid command name；且 bare 命中先于 namespace path
    // 走查，遮蔽 ::tcl::mathop::+ 的 bignum 路由 = mathop-1.9 族 293 失败根因）。
    // ── Additional jimtcl core commands ────────────────────────────────────
    #[cfg(feature = "ext_jimtcl")]
    row! { "::rtcl::loop" => loops::cmd_loop, Language, None, "var first limit ?incr? body", "Numeric loop (jimtcl extension)" },
    #[cfg(feature = "ext_jimtcl")]
    row! { "::rtcl::lsubst" => list::cmd_lsubst, Standard, None, "list ?-nocase? ?-all? ?--? pattern replacement", "Replace elements in a list" },
    #[cfg(feature = "ext_jimtcl")]
    row! { "::rtcl::rand" => misc::cmd_rand, Standard, None, "?min? ?max?", "Generate a random integer" },
    #[cfg(feature = "ext_rtcl")]
    row! { "::rtcl::xtrace" => misc::cmd_xtrace, Extension, None, "?callback?", "Set or clear execution trace" },
    #[cfg(feature = "ext_rtcl")]
    row! { "::rtcl::taint" => introspect::cmd_taint, Extension, None, "varName", "Mark a variable as tainted" },
    #[cfg(feature = "ext_rtcl")]
    row! { "::rtcl::untaint" => introspect::cmd_untaint, Extension, None, "varName", "Remove taint from a variable" },
    // ── JSON extension ─────────────────────────────────────────────────────
    #[cfg(feature = "json")]
    row! { "::rtcl::json" => json::cmd_json, Extension, None, "subcommand ?arg ...?", "JSON encode/decode" },
    #[cfg(feature = "json")]
    row! { "::rtcl::json::decode" => json::cmd_json_decode, Extension, None, "?-index? ?-null string? ?-schema? json-string", "Decode JSON to Tcl value" },
    #[cfg(feature = "json")]
    row! { "::rtcl::json::encode" => json::cmd_json_encode, Extension, None, "value ?schema?", "Encode Tcl value to JSON" },
    // ── 9.1 新增数学命令（TIP 521/745；tclBasic.c 的 builtin 注册面）──
    row! { "divmod" => fpmath::cmd_divmod, Standard, None, "dividend divisor", "Integer division: {quotient remainder} list" },
    row! { "fpclassify" => fpmath::cmd_fpclassify, Standard, None, "floatValue", "Floating point classification word" },
    row! { "frexp" => fpmath::cmd_frexp, Standard, None, "floatValue", "Split float into {fraction exponent}" },
    row! { "modf" => fpmath::cmd_modf, Standard, None, "floatValue", "Split float into {integer fraction} parts" },
    row! { "remquo" => fpmath::cmd_remquo, Standard, None, "dividend divisor", "IEEE remainder and quadrant bits" },
];
static CMD_TABLE_ENSEMBLE: &[CmdEntry] = &[
    row! { "::tcl::dict::append" => dict::cmd_dict_ens_append, Standard, None, "?arg ...?", "Dictionary operations (ensemble)" },
    row! { "::tcl::dict::create" => dict::cmd_dict_ens_create, Standard, None, "?arg ...?", "Dictionary operations (ensemble)" },
    row! { "::tcl::dict::exists" => dict::cmd_dict_ens_exists, Standard, None, "?arg ...?", "Dictionary operations (ensemble)" },
    row! { "::tcl::dict::filter" => dict::cmd_dict_ens_filter, Standard, None, "?arg ...?", "Dictionary operations (ensemble)" },
    row! { "::tcl::dict::for" => dict::cmd_dict_ens_for, Standard, None, "?arg ...?", "Dictionary operations (ensemble)" },
    row! { "::tcl::dict::get" => dict::cmd_dict_ens_get, Standard, None, "?arg ...?", "Dictionary operations (ensemble)" },
    row! { "::tcl::dict::getdef" => dict::cmd_dict_ens_getdef, Standard, None, "?arg ...?", "Dictionary operations (ensemble)" },
    row! { "::tcl::dict::getwithdefault" => dict::cmd_dict_ens_getwithdefault, Standard, None, "?arg ...?", "Dictionary operations (ensemble)" },
    row! { "::tcl::dict::incr" => dict::cmd_dict_ens_incr, Standard, None, "?arg ...?", "Dictionary operations (ensemble)" },
    row! { "::tcl::dict::info" => dict::cmd_dict_ens_info, Standard, None, "?arg ...?", "Dictionary operations (ensemble)" },
    row! { "::tcl::dict::keys" => dict::cmd_dict_ens_keys, Standard, None, "?arg ...?", "Dictionary operations (ensemble)" },
    row! { "::tcl::dict::lappend" => dict::cmd_dict_ens_lappend, Standard, None, "?arg ...?", "Dictionary operations (ensemble)" },
    row! { "::tcl::dict::map" => dict::cmd_dict_ens_map, Standard, None, "?arg ...?", "Dictionary operations (ensemble)" },
    row! { "::tcl::dict::merge" => dict::cmd_dict_ens_merge, Standard, None, "?arg ...?", "Dictionary operations (ensemble)" },
    row! { "::tcl::dict::remove" => dict::cmd_dict_ens_remove, Standard, None, "?arg ...?", "Dictionary operations (ensemble)" },
    row! { "::tcl::dict::replace" => dict::cmd_dict_ens_replace, Standard, None, "?arg ...?", "Dictionary operations (ensemble)" },
    row! { "::tcl::dict::set" => dict::cmd_dict_ens_set, Standard, None, "?arg ...?", "Dictionary operations (ensemble)" },
    row! { "::tcl::dict::size" => dict::cmd_dict_ens_size, Standard, None, "?arg ...?", "Dictionary operations (ensemble)" },
    row! { "::tcl::dict::unset" => dict::cmd_dict_ens_unset, Standard, None, "?arg ...?", "Dictionary operations (ensemble)" },
    row! { "::tcl::dict::update" => dict::cmd_dict_ens_update, Standard, None, "?arg ...?", "Dictionary operations (ensemble)" },
    row! { "::tcl::dict::values" => dict::cmd_dict_ens_values, Standard, None, "?arg ...?", "Dictionary operations (ensemble)" },
    row! { "::tcl::dict::with" => dict::cmd_dict_ens_with, Standard, None, "?arg ...?", "Dictionary operations (ensemble)" },
    // ::tcl::mathop operators, registered in tclsh 8.6.17's mathOpCmds[]
    // order — the ::tcl::mathop namespace table iterates in this sequence.
    // ::tcl::pkgconfig — build-configuration query (tclPkgConfig.c parity);
    // keyed absolute so `::tcl::pkgconfig` resolves directly and the
    // relative `tcl::pkgconfig` falls through the `::`+name lookup.
    row! { "::tcl::pkgconfig" => misc::cmd_pkgconfig, Standard, None, "subcommand ?arg ...?", "Query Tcl build configuration" },
    // ::tcl::prefix / ::tcl::Bgerror — tclsh 8.6.17 的 ::tcl 命名空间
    // 命令面（probe1 `::tcl::*` 计数 + prefix 匹配/后台错误处理面；
    // 2026-11-16 哈希轮挂账收口）。注册序 = oracle ::tcl 子表插入序
    // （tclns 钉形：枚举 InitAutoPath 在 prefix 前 = 头插链里
    // InitAutoPath 是后插入者）。
    row! { "::tcl::prefix" => misc::cmd_tcl_prefix, Standard, None, "subcommand ?arg ...?", "Prefix matching utilities" },
    row! { "::tcl::InitAutoPath" => misc::cmd_tcl_init_auto_path, Standard, None, "", "Bootstrap auto_path augmentation" },
    row! { "::tcl::Bgerror" => misc::cmd_tcl_bgerror, Standard, None, "msg options", "Default background error handler" },
    // ::tcl::unsupported::assemble — tclsh 8.6's bytecode assembler
    // (assemble-52.1 exception-range pattern; stack-machine interpreter).
    #[cfg(feature = "unsupported-assemble")]
    row! { "::tcl::unsupported::assemble" => misc::cmd_assemble, Extension, None, "bytecodeList", "Assemble and execute bytecode instructions" },
    // ::tcl::unsupported::corotype — tclBasic.c:9662 CoroTypeObjCmd
    // （9.1 新增；挂起形态面，coroinject 的注入定位依赖）。
    #[cfg(feature = "unsupported-misc")]
    row! { "::tcl::unsupported::corotype" => coro::cmd_coro_type, Standard, None, "coroName", "Coroutine suspension type" },
    // ::tcl::unsupported::grapheme — tclGrapheme.c 八子命令（utf8proc
    // UAX#29 分割引擎，rtcl-unicode::grapheme 移植）。
    #[cfg(feature = "unsupported-misc")]
    row! { "::tcl::unsupported::grapheme" => misc::cmd_grapheme, Standard, None, "subcommand ?arg ...?", "Grapheme cluster operations" },
    // ::tcl::unsupported::loadIcu — tclIcu.c TclLoadIcuObjCmd。icu::*
    // 子命令**不在启动注册**（oracle 同形：loadIcu 之前
    // `::tcl::unsupported::icu::detect` = invalid command name——
    // ARCH-TODO E2，2026-12-05；loadIcu 成功后由 cmd_load_icu 动态
    // 注册诚实最小面，见 misc::ICU_DYNAMIC_COMMANDS）。
    #[cfg(feature = "unsupported-misc")]
    row! { "::tcl::unsupported::loadIcu" => misc::cmd_load_icu, Standard, None, "", "Load ICU support" },
    // ::rtcl::debug — rtcl-only 调试面（原顶层 debug 撤除——非 tcl
    // 9.1 命令不阻 tcltest ::tcltest::* namespace import）。
    #[cfg(feature = "rtcl-debug")]
    row! { "::rtcl::debug" => misc::cmd_debug, Extension, None, "subcommand ?arg?", "Debugging commands (rtcl extension)" },
    // ::tcl::unsupported::representation / disassemble / getbytecode —
    // 可见性重构（2026-12-04）：eval.rs unknown 漏斗的虚拟命令转注册
    // 实体——`info commands` 可列（oracle 同形；漏斗分支保留为遮蔽态
    // 回退）。注意 disassemble 与顶层 disassemble 不同：此处为 9.1
    // unsupported 语义（rtcl 自有指令集文本，probes-known 定调）。
    #[cfg(feature = "unsupported-inspect")]
    row! { "::tcl::unsupported::representation" => eval::cmd_unsupported_representation, Standard, None, "value", "Internal representation debug view" },
    #[cfg(feature = "unsupported-inspect")]
    row! { "::tcl::unsupported::disassemble" => eval::cmd_unsupported_bytecode, Standard, None, "procName", "Show bytecode listing (rtcl instruction set)" },
    #[cfg(feature = "unsupported-inspect")]
    row! { "::tcl::unsupported::getbytecode" => eval::cmd_unsupported_bytecode, Standard, None, "procName", "Show bytecode listing (rtcl instruction set)" },
];
#[cfg(feature = "clock")]
static CMD_TABLE_CLOCK: &[CmdEntry] = &[
    row! { "clock" => clock::cmd_clock, Standard, Some(CmdId::Clock as u16), "subcommand ?arg ...?", "Time and date operations" },
    // 9.1 tclClock.c ClockConfigureObjCmd 同构面（clock-ivm.test 的
    // -valid 反转模式 + clock.tcl 的 locale/tz 配置调用）。
    row! { "::tcl::unsupported::clock::configure" => clock::cmd_clock_configure, Standard, None, "?option ?value??", "Configure clock engine options" },
];
#[cfg(feature = "package")]
static CMD_TABLE_PKG: &[CmdEntry] = &[
    row! { "package" => package::cmd_package, Standard, Some(CmdId::Package as u16), "option ?arg ...?", "Package management" },
];
#[cfg(feature = "file")]
static CMD_TABLE_FILE: &[CmdEntry] = &[
    row! { "source" => io::cmd_source, Extension, Some(CmdId::Source as u16), "?-encoding encoding? fileName", "Evaluate a file as a Tcl script" },
    row! { "file" => io::cmd_file, Extension, Some(CmdId::File as u16), "subcommand ?arg ...?", "File system operations" },
    row! { "glob" => io::cmd_glob, Extension, Some(CmdId::Glob as u16), "?options? pattern ?pattern ...?", "Return filenames matching patterns" },
    #[cfg(feature = "encoding")]
    row! { "encoding" => io::cmd_encoding, Extension, None, "option ?arg ...?", "Encoding conversion and queries" },
    row! { "cd" => os::cmd_cd, Extension, None, "?dirName?", "Change working directory" },
    row! { "pwd" => os::cmd_pwd, Extension, None, "", "Return current working directory" },
    row! { "::rtcl::readdir" => os::cmd_readdir, Extension, None, "dirName", "List directory contents" },
];
#[cfg(feature = "io")]
static CMD_TABLE_IO: &[CmdEntry] = &[
    row! { "open" => chan_io::cmd_open, Extension, Some(CmdId::Open as u16), "fileName ?access? ?permissions?", "Open a file or pipe" },
    row! { "close" => chan_io::cmd_close, Extension, Some(CmdId::Close as u16), "channel ?direction?", "Close a channel" },
    row! { "read" => chan_io::cmd_read, Extension, Some(CmdId::Read as u16), "channel ?numChars?\" or \"read ?-nonewline? channel", "Read from a channel" },
    row! { "gets" => chan_io::cmd_gets, Extension, Some(CmdId::Gets as u16), "channel ?varName?", "Read a line from a channel" },
    row! { "seek" => chan_io::cmd_seek, Extension, Some(CmdId::Seek as u16), "channel offset ?origin?", "Set channel position" },
    row! { "tell" => chan_io::cmd_tell, Extension, Some(CmdId::Tell as u16), "channel", "Get channel position" },
    row! { "eof" => chan_io::cmd_eof, Extension, Some(CmdId::Eof as u16), "channel", "Check for end of file" },
    row! { "flush" => chan_io::cmd_flush, Extension, Some(CmdId::Flush as u16), "channel", "Flush channel output" },
    row! { "fconfigure" => chan_io::cmd_fconfigure, Extension, Some(CmdId::Fconfigure as u16), "channel ?-option value ...?", "Configure channel options" },
    row! { "fblocked" => chan_io::cmd_fblocked, Extension, None, "channel", "Check whether input data is buffered" },
    row! { "chan" => chan_io::cmd_chan, Extension, None, "subcommand ?arg ...?", "Channel operations (ensemble)" },
    row! { "pid" => chan_io::cmd_pid, Extension, Some(CmdId::Pid as u16), "?channel?", "Get process ID" },
];
#[cfg(all(feature = "exec", unix))]
static CMD_TABLE_EXEC: &[CmdEntry] = &[
    row! { "exec" => exec_cmd::cmd_exec, Extension, Some(CmdId::Exec as u16), "?-option ...? arg ?arg ...?", "Execute a system command with I/O redirections" },
    row! { "::rtcl::job" => exec_cmd::cmd_job, Extension, None, "list|stop|resume|fg|bg|kill|wait ?job-id?", "Manage background jobs" },
    // tcl::process（9.1 子进程管理 ensemble；子进程面属 exec 特性域）
    row! { "::tcl::process" => exec_cmd::cmd_tcl_process, Standard, None, "subcommand ?arg ...?", "Manage child processes (autopurge/list/purge/status)" },
    row! { "::rtcl::wait" => os::cmd_wait, Extension, None, "?-nohang? ?pid?", "Wait for a process" },
];
#[cfg(any(feature = "regexp", feature = "regexp-lite"))]
static CMD_TABLE_REGEXP: &[CmdEntry] = &[
    row! { "regexp" => regexp_cmds::cmd_regexp, Extension, Some(CmdId::Regexp as u16), "?-option ...? exp string ?matchVar? ?subMatchVar ...?", "Regular expression matching" },
    row! { "regsub" => regexp_cmds::cmd_regsub, Extension, Some(CmdId::Regsub as u16), "?-option ...? exp string subSpec ?varName?", "Regular expression substitution" },
];
#[cfg(feature = "signal")]
static CMD_TABLE_SIGNAL: &[CmdEntry] = &[
    row! { "::rtcl::sleep" => os::cmd_sleep, Extension, None, "seconds", "Sleep for N seconds" },
    row! { "::rtcl::kill" => os::cmd_kill, Extension, None, "?signal? pid", "Send a signal to a process" },
];
#[cfg(feature = "env")]
static CMD_TABLE_ENV: &[CmdEntry] = &[
    row! { "::rtcl::env" => misc::cmd_env, Standard, None, "varName ?value?", "Read or write environment variables" },
];
#[cfg(feature = "std")]
static CMD_TABLE_EVENT: &[CmdEntry] = &[
    row! { "after" => event::cmd_after, Extension, Some(CmdId::After as u16), "option ?arg ...?", "Schedule or sleep" },
    row! { "fileevent" => event::cmd_fileevent, Extension, None, "channel event ?script?", "Channel event handler (fires from update/vwait on socket readiness)" },
    row! { "vwait" => event::cmd_vwait, Extension, Some(CmdId::Vwait as u16), "name", "Wait for variable change" },
    row! { "update" => event::cmd_update, Extension, Some(CmdId::Update as u16), "?idletasks?", "Process pending events" },
    row! { "interp" => interp_cmd::cmd_interp, Extension, Some(CmdId::InterpCmd as u16), "cmd ?arg ...?", "Create a child interpreter" },
];
#[cfg(feature = "test-support")]
static CMD_TABLE_TEST_SUPPORT: &[CmdEntry] = &[
    row! { "testbytestring" => crate::interp::test_support::cmd_testbytestring, Standard, None, "hexEscapes", "Create byte string from escapes" },
    row! { "testevalex" => crate::interp::test_support::cmd_testevalex, Standard, None, "script ?global?", "Eval in compiled context" },
    row! { "testsetplatform" => crate::interp::test_support::cmd_testsetplatform, Standard, None, "platform", "Set platform type" },
    row! { "testgetplatform" => crate::interp::test_support::cmd_testgetplatform, Standard, None, "", "Get platform type" },
    row! { "testbytelength" => crate::interp::test_support::cmd_testbytelength, Standard, None, "string", "Byte length" },
    row! { "teststringbytes" => crate::interp::test_support::cmd_teststringbytes, Standard, None, "value", "Bytes in string rep" },
    row! { "testutfnext" => crate::interp::test_support::cmd_testutfnext, Standard, None, "?-bytestring? bytes", "Tcl_UtfNext probe" },
    row! { "testutfprev" => crate::interp::test_support::cmd_testutfprev, Standard, None, "bytes ?offset?", "Tcl_UtfPrev probe" },
    row! { "testnumutfchars" => crate::interp::test_support::cmd_testnumutfchars, Standard, None, "bytes ?limit?", "Tcl_NumUtfChars probe" },
    row! { "testgetunichar" => crate::interp::test_support::cmd_testgetunichar, Standard, None, "string index", "Tcl_GetUniChar probe" },
    row! { "testfindfirst" => crate::interp::test_support::cmd_testfindfirst, Standard, None, "string ?char?", "Tcl_UtfFindFirst probe" },
    row! { "testfindlast" => crate::interp::test_support::cmd_testfindlast, Standard, None, "string ?char?", "Tcl_UtfFindLast probe" },
];
#[cfg(all(feature = "test-support", feature = "package"))]
static CMD_TABLE_TEST_SUPPORT_PKG: &[CmdEntry] = &[
    row! { "testpreferstable" => crate::interp::test_support::cmd_testpreferstable, Standard, None, "", "Reset package prefer to stable" },
];
