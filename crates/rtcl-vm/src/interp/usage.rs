//! Command/subcommand usage strings — single source for the static
//! `wrong_args_with_usage` call sites (P4).  Families with several
//! subcommand-specific usages (array/after/timer/info) stay explicit at
//! their dispatch sites until keyed by (command, subcommand).

use crate::error::Error;

pub(crate) fn wrong_args(command: &str, expected: usize, actual: usize) -> Error {
    Error::wrong_args_with_usage(command, expected, actual, usage_of(command))
}

fn usage_of(command: &str) -> &'static str {
    match command {
        "::tcl::oo::def" => "word ?arg ...?",
        "alias" => "newname cmd ?arg ...?",
        "break" => "",
        "continue" => "",
        "debug" => "subcommand ?arg ...?",
        "debug exprlen" => "expression",
        "debug scriptlen" => "script",
        "debug show" => "object",
        "defer" => "script",
        "env" => "?varName? ?default?",
        "finalize" => "reference ?destructor?",
        "getref" => "reference",
        "kill" => "?signal? pid",
        "local" => "cmd ?arg ...?",
        "over" => "count",
        "rand" => "?min? ?max?",
        "readdir" => "?-nocomplain? dirPath",
        "ref" => "value ?tag? ?finalizer?",
        "setref" => "reference newValue",
        "sleep" => "seconds",
        "string replace" => "string first last ?newString?",
        "taint" => "varName",
        "untaint" => "varName",
        "upcall" => "cmd ?arg ...?",
        "wait" => "?-nohang? ?pid?",
        "xtrace" => "callback",
        _ => panic!("usage: unregistered command {command}"),
    }
}
pub(crate) const U_CMD_ARG: &str = "cmd ?arg ...?";
pub(crate) const U_CMDPREFIX: &str = "?cmdPrefix?";
pub(crate) const U_FRAME_BOOL: &str = "?-frame ?bool??";
pub(crate) const U_ARG_ARG: &str = "arg ?arg ...?";
pub(crate) const U_HIDDENCMDNAME_CMDNAME: &str = "hiddenCmdName ?cmdName?";
pub(crate) const U_CMDNAME_HIDDENCMDNAME: &str = "cmdName ?hiddenCmdName?";
pub(crate) const U_NAMESPACE_NS_GLOBAL_CMD_ARG: &str =
    "?-namespace ns? ?-global? ?--? cmd ?arg ..?";
pub(crate) const U_LIMITTYPE_OPTION_VALUE: &str = "limitType ?-option value ...?";
pub(crate) const U_NEWLIMIT: &str = "?newlimit?";
#[allow(dead_code)]
pub(crate) const U_STRING_STARTINDEX: &str = "string startIndex";
pub(crate) const U_NOCASE_MAPPING_STRING: &str = "?-nocase? mapping string";
pub(crate) const U_DESTROY: &str = "destroy";
pub(crate) const U_CREATE_OBJECTNAME_ARG: &str = "create objectName ?arg ...?";
