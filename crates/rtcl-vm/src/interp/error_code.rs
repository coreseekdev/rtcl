//! Fixed Tcl error-code strings — single source for `set_error_code`
//! call sites (P4 slice).  Dynamic codes (`format!("TCL … {}", x)`) stay
//! at their construction sites; exact TCL/NONE literals live here so a
//! typo cannot fork the roster.
#![allow(dead_code)]

pub(crate) const NONE: &str = "NONE";
pub(crate) const TCL_ARGUMENT_MISSING: &str = "TCL ARGUMENT MISSING";
pub(crate) const TCL_ASSEM_BADCATCH: &str = "TCL ASSEM BADCATCH";
pub(crate) const TCL_ASSEM_BADENDCATCH: &str = "TCL ASSEM BADENDCATCH";
pub(crate) const TCL_ASSEM_BADSTACK: &str = "TCL ASSEM BADSTACK";
pub(crate) const TCL_ASSEM_UNCLOSEDCATCH: &str = "TCL ASSEM UNCLOSEDCATCH";
pub(crate) const TCL_COMMAND_EXISTS: &str = "TCL COMMAND EXISTS";
pub(crate) const TCL_COROUTINE_YIELDTO_IN_DELETED: &str = "TCL COROUTINE YIELDTO_IN_DELETED";
pub(crate) const TCL_IMPORT_EMPTY: &str = "TCL IMPORT EMPTY";
pub(crate) const TCL_IMPORT_ORIGIN: &str = "TCL IMPORT ORIGIN";
pub(crate) const TCL_IMPORT_SELF: &str = "TCL IMPORT SELF";
pub(crate) const TCL_IMPORT_LOOP: &str = "TCL IMPORT LOOP";
pub(crate) const TCL_LOOKUP_COMMAND: &str = "TCL LOOKUP COMMAND";
pub(crate) const TCL_LOOKUP_CONST: &str = "TCL LOOKUP CONST";
pub(crate) const TCL_LOOKUP_INDEX_OPTION: &str = "TCL LOOKUP INDEX OPTION";
pub(crate) const TCL_LOOKUP_VARNAME: &str = "TCL LOOKUP VARNAME";
pub(crate) const TCL_MEMORY: &str = "TCL MEMORY";
pub(crate) const TCL_OO_ABSTRACT_SLOT: &str = "TCL OO ABSTRACT_SLOT";
pub(crate) const TCL_OO_BAD_UNKNOWN: &str = "TCL OO BAD_UNKNOWN";
pub(crate) const TCL_OO_CIRCULARITY: &str = "TCL OO CIRCULARITY";
pub(crate) const TCL_OO_CLASS_NOT_REACHABLE: &str = "TCL OO CLASS_NOT_REACHABLE";
pub(crate) const TCL_OO_CLASS_NOT_THERE: &str = "TCL OO CLASS_NOT_THERE";
pub(crate) const TCL_OO_CONTEXT_REQUIRED: &str = "TCL OO CONTEXT_REQUIRED";
pub(crate) const TCL_OO_EMPTY_NAME: &str = "TCL OO EMPTY_NAME";
pub(crate) const TCL_OO_MONKEY_BUSINESS: &str = "TCL OO MONKEY_BUSINESS";
pub(crate) const TCL_OO_OVERWRITE_OBJECT: &str = "TCL OO OVERWRITE_OBJECT";
pub(crate) const TCL_OO_REPETITIOUS: &str = "TCL OO REPETITIOUS";
pub(crate) const TCL_OO_SELF_MIXIN: &str = "TCL OO SELF_MIXIN";
pub(crate) const TCL_OO_SINGLETON: &str = "TCL OO SINGLETON";
pub(crate) const TCL_OO_STILLBORN: &str = "TCL OO STILLBORN";
pub(crate) const TCL_OO_UNMATCHED_CONTEXT: &str = "TCL OO UNMATCHED_CONTEXT";
pub(crate) const TCL_OO_PROPERTY_FORMAT: &str = "TCL OO PROPERTY_FORMAT";
pub(crate) const TCL_OPENMODE_INVALID: &str = "TCL OPENMODE INVALID";
pub(crate) const TCL_OPERATION_EXEC_BADREDIRECT: &str = "TCL OPERATION EXEC BADREDIRECT";
pub(crate) const TCL_OPERATION_EXEC_PIPESYNTAX: &str = "TCL OPERATION EXEC PIPESYNTAX";
pub(crate) const TCL_OPERATION_EXEC_SYNTAX: &str = "TCL OPERATION EXEC SYNTAX";
pub(crate) const TCL_OPERATION_FATTR_NOVALUE: &str = "TCL OPERATION FATTR NOVALUE";
pub(crate) const TCL_OPERATION_FOREACH_NEEDVARS: &str = "TCL OPERATION FOREACH NEEDVARS";
pub(crate) const TCL_OPERATION_INTERP_ALIASLOOP: &str = "TCL OPERATION INTERP ALIASLOOP";
pub(crate) const TCL_OPERATION_LFILTER_NEEDVARS: &str = "TCL OPERATION LFILTER NEEDVARS";
pub(crate) const TCL_OPERATION_LMAP_NEEDVARS: &str = "TCL OPERATION LMAP NEEDVARS";
pub(crate) const TCL_OPERATION_LREPEAT_NEGARG: &str = "TCL OPERATION LREPEAT NEGARG";
pub(crate) const TCL_OPERATION_LSEARCH_BADINDEX: &str = "TCL OPERATION LSEARCH BADINDEX";
pub(crate) const TCL_OPERATION_LSEARCH_BADSTRIDE: &str = "TCL OPERATION LSEARCH BADSTRIDE";
pub(crate) const TCL_OPERATION_LSEARCH_BAD_OPTION_MIX: &str =
    "TCL OPERATION LSEARCH BAD_OPTION_MIX";
#[allow(dead_code)]
pub(crate) const TCL_OPERATION_LSET_BADINDEX: &str = "TCL OPERATION LSET BADINDEX";
pub(crate) const TCL_OPERATION_LSORT_BADINDEX: &str = "TCL OPERATION LSORT BADINDEX";
pub(crate) const TCL_OPERATION_LSORT_BADSTRIDE: &str = "TCL OPERATION LSORT BADSTRIDE";
pub(crate) const TCL_OPERATION_LSORT_COMPARISONFAILED: &str =
    "TCL OPERATION LSORT COMPARISONFAILED";
pub(crate) const TCL_OPERATION_LSORT_INDEXFAILED: &str = "TCL OPERATION LSORT INDEXFAILED";
pub(crate) const TCL_OPERATION_MAP_UNBALANCED: &str = "TCL OPERATION MAP UNBALANCED";
pub(crate) const TCL_OPERATION_NOARG: &str = "TCL OPERATION NOARG";
pub(crate) const TCL_OPERATION_PROC_FORMALARGUMENTFORMAT: &str =
    "TCL OPERATION PROC FORMALARGUMENTFORMAT";
pub(crate) const TCL_OPERATION_REGSUB_CMDEMPTY: &str = "TCL OPERATION REGSUB CMDEMPTY";
pub(crate) const TCL_OPERATION_SETGRP_NO_GROUP: &str = "TCL OPERATION SETGRP NO_GROUP";
pub(crate) const TCL_OPERATION_SETOWN_NO_USER: &str = "TCL OPERATION SETOWN NO_USER";
pub(crate) const TCL_OPERATION_SWITCH_MODERESTRICTION: &str =
    "TCL OPERATION SWITCH MODERESTRICTION";
pub(crate) const TCL_OPERATION_THROW_BADEXCEPTION: &str = "TCL OPERATION THROW BADEXCEPTION";
pub(crate) const TCL_OPERATION_TIMER_NEGARG: &str = "TCL OPERATION TIMER NEGARG";
pub(crate) const TCL_OPERATION_TRY_BADFALLTHROUGH: &str = "TCL OPERATION TRY BADFALLTHROUGH";
pub(crate) const TCL_READ_ARRAY_DEFAULT: &str = "TCL READ ARRAY DEFAULT";
pub(crate) const TCL_READ_VARNAME: &str = "TCL READ VARNAME";
pub(crate) const TCL_RESULT_ILLEGAL_CODE: &str = "TCL RESULT ILLEGAL_CODE";
pub(crate) const TCL_RESULT_ILLEGAL_ERRORCODE: &str = "TCL RESULT ILLEGAL_ERRORCODE";
pub(crate) const TCL_RESULT_ILLEGAL_LEVEL: &str = "TCL RESULT ILLEGAL_LEVEL";
pub(crate) const TCL_RESULT_ILLEGAL_OPTIONS: &str = "TCL RESULT ILLEGAL_OPTIONS";
pub(crate) const TCL_RESULT_NONLIST_ERRORSTACK: &str = "TCL RESULT NONLIST_ERRORSTACK";
pub(crate) const TCL_RESULT_ODDSIZEDLIST_ERRORSTACK: &str = "TCL RESULT ODDSIZEDLIST_ERRORSTACK";
pub(crate) const TCL_RESULT_UNEXPECTED: &str = "TCL RESULT UNEXPECTED";
pub(crate) const TCL_TIME_OVERFLOW: &str = "TCL TIME OVERFLOW";
pub(crate) const TCL_UNSET_CONST: &str = "TCL UNSET CONST";
pub(crate) const TCL_UPVAR_EXISTS: &str = "TCL UPVAR EXISTS";
pub(crate) const TCL_UPVAR_INVERTED: &str = "TCL UPVAR INVERTED";
pub(crate) const TCL_UPVAR_LOCAL_ELEMENT: &str = "TCL UPVAR LOCAL_ELEMENT";
pub(crate) const TCL_UPVAR_SELF: &str = "TCL UPVAR SELF";
pub(crate) const TCL_UPVAR_TRACED: &str = "TCL UPVAR TRACED";
pub(crate) const TCL_VALUE_BOOLEAN: &str = "TCL VALUE BOOLEAN";
pub(crate) const TCL_VALUE_BUFFERSIZE: &str = "TCL VALUE BUFFERSIZE";
pub(crate) const TCL_VALUE_BYTES: &str = "TCL VALUE BYTES";
pub(crate) const TCL_VALUE_COMPRESSIONLEVEL: &str = "TCL VALUE COMPRESSIONLEVEL";
pub(crate) const TCL_VALUE_DICTIONARY: &str = "TCL VALUE DICTIONARY";
pub(crate) const TCL_VALUE_DOUBLE_NAN: &str = "TCL VALUE DOUBLE NAN";
pub(crate) const TCL_VALUE_INDEX: &str = "TCL VALUE INDEX";
pub(crate) const TCL_VALUE_INDEX_OUTOFRANGE: &str = "TCL VALUE INDEX OUTOFRANGE";
pub(crate) const TCL_VALUE_INTEGER: &str = "TCL VALUE INTEGER";
#[allow(dead_code)]
pub(crate) const TCL_VALUE_LIST: &str = "TCL VALUE LIST";
pub(crate) const TCL_VALUE_NUMBER: &str = "TCL VALUE NUMBER";
pub(crate) const TCL_VALUE_PATH_HOMELESS: &str = "TCL VALUE PATH HOMELESS";
pub(crate) const TCL_VALUE_PATH_NOUSER: &str = "TCL VALUE PATH NOUSER";
pub(crate) const TCL_VALUE_PERMISSION: &str = "TCL VALUE PERMISSION";
pub(crate) const TCL_WRITE_CONST: &str = "TCL WRITE CONST";
pub(crate) const TCL_WRITE_VARNAME: &str = "TCL WRITE VARNAME";
pub(crate) const TCL_WRONGARGS: &str = "TCL WRONGARGS";
pub(crate) const TCL_ENCODING_ILLEGALSEQUENCE: &str = "TCL ENCODING ILLEGALSEQUENCE";
pub(crate) const TCL_ENCODING_PROFILE: &str = "TCL ENCODING PROFILE";
pub(crate) const TCL_ZIP_BADOP: &str = "TCL ZIP BADOP";
pub(crate) const TCL_ZIP_EXCLUSIVE: &str = "TCL ZIP EXCLUSIVE";
pub(crate) const TCL_ZIP_NOVAL: &str = "TCL ZIP NOVAL";
pub(crate) const TCL_ZIP_UNREADABLE: &str = "TCL ZIP UNREADABLE";
pub(crate) const TCL_ZIP_UNWRITABLE: &str = "TCL ZIP UNWRITABLE";
pub(crate) const TCL_LIMIT_COMMANDS: &str = "TCL LIMIT COMMANDS";
pub(crate) const TCL_LIMIT_TIME: &str = "TCL LIMIT TIME";
pub(crate) const TCL_OPERATION_LOAD_WHATLIBRARY: &str = "TCL OPERATION LOAD WHATLIBRARY";
pub(crate) const TCL_OPERATION_UNLOAD_NEVERLOADED: &str = "TCL OPERATION UNLOAD NEVERLOADED";
pub(crate) const TCL_OPERATION_LOAD_NOTSTATIC: &str = "TCL OPERATION LOAD NOTSTATIC";
pub(crate) const TCL_OPERATION_LOAD_UNSAFE: &str = "TCL OPERATION LOAD UNSAFE";
pub(crate) const TCL_OPERATION_LOAD_NOLIBRARY: &str = "TCL OPERATION LOAD NOLIBRARY";
pub(crate) const TCL_ICU_UNSUPPORTED_OP: &str = "TCL ICU UNSUPPORTED_OP";
pub(crate) const TCL_VALUE_VERSION: &str = "TCL VALUE VERSION";
pub(crate) const TCL_PACKAGE_UNFOUND: &str = "TCL PACKAGE UNFOUND";
pub(crate) const TCL_PACKAGE_VERSIONCONFLICT: &str = "TCL PACKAGE VERSIONCONFLICT";
pub(crate) const TCL_PACKAGE_CIRCULARITY: &str = "TCL PACKAGE CIRCULARITY";
pub(crate) const TCL_PACKAGE_BADRESULT: &str = "TCL PACKAGE BADRESULT";
pub(crate) const TCL_EVENT_LIMIT: &str = "TCL EVENT LIMIT";
pub(crate) const TCL_SAFE_SUBCOMMAND: &str = "TCL SAFE SUBCOMMAND";
pub(crate) const TCL_LOOKUP_FILESYSTEM: &str = "TCL LOOKUP FILESYSTEM {}";
pub(crate) const TCL_ARGUMENT_BAD: &str = "TCL ARGUMENT BAD";
pub(crate) const TCL_OPERATION_GLOB_BALANCE: &str = "TCL OPERATION GLOB BALANCE";
pub(crate) const TCL_OPERATION_ENCODING_BADPATH: &str = "TCL OPERATION ENCODING BADPATH";

/// Dynamic-code constructors: textual prefix lives here.
macro_rules! code_fn {
    ($name:ident, $prefix:literal) => {
        pub(crate) fn $name(arg: &str) -> String {
            format!("{} {}", $prefix, arg)
        }
    };
}
code_fn!(lookup_varname, "TCL LOOKUP VARNAME");
code_fn!(lookup_index_option, "TCL LOOKUP INDEX option");
code_fn!(lookup_package, "TCL LOOKUP PACKAGE");
code_fn!(icu, "TCL ICU");
code_fn!(lookup_subcommand, "TCL LOOKUP SUBCOMMAND");
code_fn!(lookup_command, "TCL LOOKUP COMMAND");
code_fn!(lookup_encoding, "TCL LOOKUP ENCODING");
code_fn!(lookup_class, "TCL LOOKUP CLASS");
code_fn!(lookup_channel, "TCL LOOKUP CHANNEL");
code_fn!(lookup_event, "TCL LOOKUP EVENT");
code_fn!(lookup_index_unit, "TCL LOOKUP INDEX unit");
code_fn!(lookup_index_mode, "TCL LOOKUP INDEX mode");
code_fn!(lookup_object, "TCL LOOKUP OBJECT");
code_fn!(lookup_element, "TCL LOOKUP ELEMENT");
code_fn!(lookup_level, "TCL LOOKUP LEVEL");
code_fn!(lookup_procedure, "TCL LOOKUP PROCEDURE");
code_fn!(lookup_argument, "TCL LOOKUP ARGUMENT");
code_fn!(lookup_array, "TCL LOOKUP ARRAY");
code_fn!(lookup_namespace, "TCL LOOKUP NAMESPACE");
code_fn!(lookup_method, "TCL LOOKUP METHOD");
code_fn!(lookup_coroutine, "TCL LOOKUP COROUTINE");
code_fn!(lookup_dict, "TCL LOOKUP DICT");
code_fn!(lookup_alias, "TCL LOOKUP ALIAS");
code_fn!(lookup_hiddentoken, "TCL LOOKUP HIDDENTOKEN");
code_fn!(lookup_interp, "TCL LOOKUP INTERP");
code_fn!(lookup_index_instruction, "TCL LOOKUP INDEX instruction");
code_fn!(lookup_index_origin, "TCL LOOKUP INDEX origin");
code_fn!(lookup_index_kind, "TCL LOOKUP INDEX kind");
code_fn!(lookup_index_class, "TCL LOOKUP INDEX class");
code_fn!(lookup_index_event_name, "TCL LOOKUP INDEX {event name}");
pub(crate) fn lookup_index(kind: &str, arg: &str) -> String {
    format!("TCL LOOKUP INDEX {} {}", kind, arg)
}

macro_rules! code_fn_disp {
    ($name:ident, $prefix:literal) => {
        pub(crate) fn $name(arg: impl std::fmt::Display) -> String {
            format!("{} {}", $prefix, arg)
        }
    };
}
code_fn_disp!(assem_duplabel, "TCL ASSEM DUPLABEL");
code_fn_disp!(assem_nolabel, "TCL ASSEM NOLABEL");
code_fn_disp!(clock_invinpstr, "CLOCK invInpStr");
code_fn_disp!(value_list, "TCL VALUE LIST");
code_fn_disp!(zlib_need_dict, "TCL ZLIB NEED_DICT");
code_fn_disp!(encoding_illlegalsequence, "TCL ENCODING ILLEGALSEQUENCE");

pub(crate) fn posix(name: &str, text: &str) -> String {
    format!("POSIX {} {{{}}}", name, text)
}
pub(crate) fn posix_errno(code: impl std::fmt::Display) -> String {
    format!("POSIX ERRNO {{{}}}", code)
}
#[allow(dead_code)]
pub(crate) const ARITH_DOMAIN_DOMAIN_ERROR_ARGUMENT_NOT_IN_VALID_RANGE: &str =
    "ARITH DOMAIN domain error: argument not in valid range";
pub(crate) const ARITH_DOMAIN_INVALID_ARITHMETIC_SERIES_PARAMETER_VALUES: &str =
    "ARITH DOMAIN invalid arithmetic series parameter values";
#[allow(dead_code)]
pub(crate) const ARITH_DOMAIN_NON_NUMERIC_FLOATING_POINT_VALUE: &str =
    "ARITH DOMAIN non-numeric floating-point value";
pub(crate) const ARITH_IOVERFLOW_INTEGER_VALUE_TOO_LARGE_TO_REPRESENT: &str =
    "ARITH IOVERFLOW {integer value too large to represent}";
pub(crate) const CLOCK_FLAGWITHLEGACYFORMAT: &str = "CLOCK flagWithLegacyFormat";
pub(crate) const CLOCK_GMTWITHTIMEZONE: &str = "CLOCK gmtWithTimezone";
pub(crate) const POSIX_EBUSY_FILE_BUSY: &str = "POSIX EBUSY {file busy}";
pub(crate) const POSIX_EEXIST_FILE_EXISTS: &str = "POSIX EEXIST {file exists}";
pub(crate) const POSIX_EILSEQ_INVALID_OR_INCOMPLETE_MULTIBYTE_OR_WIDE_CHARACTER: &str =
    "POSIX EILSEQ {invalid or incomplete multibyte or wide character}";
pub(crate) const POSIX_EINVAL_INVALID_ARGUMENT: &str = "POSIX EINVAL {invalid argument}";
#[allow(dead_code)]
pub(crate) const POSIX_EPERM_OPERATION_NOT_PERMITTED: &str =
    "POSIX EPERM {operation not permitted}";
pub(crate) const REGEXP_REG_ESPACE_REGULAR_EXPRESSION_MATCH_IS_TOO_COMPLEX: &str =
    "REGEXP REG_ESPACE {regular expression match is too complex}";

pub(crate) fn regexp(code: &str, message: &str) -> String {
    format!("REGEXP {} {{{}}}", code, message)
}
pub(crate) const TCL_SYNTAX_ARRAY_FOR: &str = "TCL SYNTAX array for";
pub(crate) const TCL_READ_ARRAY_FOR: &str = "TCL READ array for";
pub(crate) const TCL_LOOKUP_INDEX_OPERATION: &str = "TCL LOOKUP INDEX operation";
pub(crate) const TCL_SYNTAX_DICT_FOR: &str = "TCL SYNTAX dict for";
pub(crate) const TCL_SYNTAX_DICT_FILTER: &str = "TCL SYNTAX dict filter";
pub(crate) const TCL_SYNTAX_DICT_MAP: &str = "TCL SYNTAX dict map";
