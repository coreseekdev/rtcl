//! Error handling for rtcl

use core::fmt;
use core::result;

use crate::interp::error_code as ec;
use crate::types::{fn_rows, mut_methods, ref_methods};
use crate::value::Value;

/// Ensemble rewrite 状态（tclEnsemble.c `ensembleRewrite` 的 rtcl 形，
/// namespace-50.x 钉族）：wrong-args 消息头改写为根 ensemble 调用词。
/// ARCH-TODO D2（2026-12-05）：载体从 `thread_local! RefCell` 迁到
/// `Interp::ens_rewrite`——多 Interp 同线程互不可见、协程/嵌套 catch
/// 的 set/restore 由作用域出口统一 restore；`Display` 不再有副作用
/// （wrong-args 在构造点经 [`Interp`] 即席渲染，take 消费已删）。
#[derive(Debug, Clone)]
pub struct EnsRewrite {
    /// 根 ensemble 的调用词（ens 名 + 子命令词 + parameters）。存 Value
    /// 而非 String：热路径只做 refcount 克隆，错误渲染时才 as_str
    /// （wrong-args 是冷路径）。
    pub source: Vec<crate::value::Value>,
    /// 消息头词数（oracle numRemovedObjs = 2 + numParameters）。
    pub removed: usize,
    /// map 前缀注入词数（oracle numInsertedObjs = prefixObjc +
    /// numParameters；消费时跳过目标 usage 的前 inserted-1 个参数）。
    pub inserted: usize,
    /// Root-source index of every argument word handed to the current
    /// target (parameters + post-subcommand words), in call order.  A
    /// nested ensemble's subcommand maps back through this list so a
    /// dynamically substituted/abbreviated word still renders resolved.
    pub arg_positions: Vec<usize>,
}

/// Result type alias for rtcl operations
pub type Result<T> = result::Result<T, Error>;

/// Main error type for rtcl
#[derive(Debug, Clone)]
pub enum Error {
    /// Syntax error during parsing
    Syntax {
        message: String,
        line: usize,
        column: usize,
    },

    /// Runtime error during execution
    Runtime { message: String, code: ErrorCode },

    /// Invalid command name
    InvalidCommand { name: String },

    /// Wrong number of arguments
    WrongNumArgs {
        command: String,
        expected: usize,
        actual: usize,
        /// Boxed cold payload (size budget: keep Error <= 64B).
        usage: Option<Box<str>>,
    },

    /// Wrong-args error whose message is already in Tcl's exact format,
    /// for commands whose arity errors are not of the
    /// `wrong # args: should be "cmd arg ..."` form (e.g. `if` clauses).
    WrongArgsMsg(String),

    /// Variable not found: no table has an entry for the name.
    VarNotFound { name: String },

    /// A variable whose entry IS in its table but holds no value — a
    /// traced one, the target of a link, a proc's compiled local before
    /// its first `set` or after `unset`.  The message is the same as
    /// [`Self::VarNotFound`]'s; tclsh found the Var, and says so in the
    /// errorCode.
    VarUndefined { name: String },

    /// Type mismatch
    TypeMismatch { expected: String, actual: String },

    /// Division by zero
    DivisionByZero,

    /// Control flow (return, break, continue)
    ControlFlow {
        kind: ControlFlow,
        value: Option<Value>,
        /// For `Return`: remaining proc levels before materializing (`0` =
        /// already materialized completion code in `ret_code`; `1` = materialize
        /// at next proc boundary; `> 1` = decrement at proc boundary).
        /// For `Break`/`Continue`: loop level (`>= 1`).
        /// For `Exit`: exit status code.
        level: i32,
        /// For `Return`: the Tcl completion code (any `i32`: 0=ok, 1=error,
        /// 2=return, 3=break, 4=continue, or arbitrary negative/positive user
        /// code). Unused (`0`) for other `ControlFlow` kinds.
        ret_code: i32,
        /// Optional `-errorinfo` string (for stack trace).  Boxed: cold
        /// payload must not grow Error's hot 64B budget.
        error_info: Option<Box<str>>,
        /// Optional `-errorcode` list (e.g. "POSIX ENOENT {no such file}").
        error_code: Option<Box<str>>,
    },

    /// Tail-call request — signals that `tailcall` wants the
    /// current proc frame to be replaced with a new command.
    /// `args[0]` is the command name, `args[1..]` are arguments.
    TailCall { args: Vec<Value> },

    /// Coroutine suspension (`yield`/`yieldto`): a frameless completion
    /// like break/continue — the pending value lives on the coroutine
    /// context ([`crate::interp::Interp::coro_ctx`]), the unwinding
    /// bytecode levels freeze their state into the suspend chain, and
    /// the frames above the coroutine base move into the coroutine
    /// record.  Never surfaces as a script-visible error: every
    /// uncaught-suspend boundary converts it (the `coroutine`/resume
    /// command to Ok(value); a yield outside a coroutine is a plain
    /// error raised by the builtin before this variant is constructed).
    Suspend,

    /// Custom error with message
    Msg(String),
}

/// Error codes for runtime errors
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    /// Generic error
    Generic = 1,
    /// Invalid operation
    InvalidOp = 2,
    /// Stack overflow
    StackOverflow = 3,
    /// Timeout
    Timeout = 4,
    /// IO error (when std is available)
    Io = 5,
    /// Not found
    NotFound = 6,
}

/// Control flow types
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlFlow {
    Return,
    Break,
    Continue,
    Error,
    Exit,
}

// `TCL LOOKUP VARNAME <base>` for a `can't read "NAME"…` / `can't set
// "NAME"…` message: the name between the quotes, without an element
// part (`can't read "a(9)": no such variable` blames `a`).
fn lookup_varname(message: &str) -> String {
    let Some((_, rest)) = message.split_once('"') else {
        return "NONE".to_string();
    };
    let name = rest.split('"').next().unwrap_or(rest);
    ec::lookup_varname(name.split('(').next().unwrap_or(name))
}

const ERROR_CODE_MAP: &str = include_str!("../data/error_code_map.tsv");

fn static_error_code(msg: &str, kind: u8) -> Option<&'static str> {
    for line in ERROR_CODE_MAP.lines() {
        if !line.starts_with(kind as char) || line.as_bytes().get(1) != Some(&b'\t') {
            continue;
        }
        let (pat, code) = line[2..].split_once('\t')?;
        if (kind == b'E' && msg == pat) || (kind != b'E' && msg.starts_with(pat)) {
            return Some(code);
        }
    }
    None
}

fn msg_error_code(m: &str) -> Option<&'static str> {
    static_error_code(m, b'E').or_else(|| static_error_code(m, b'P'))
}

fn dynamic_msg_code(m: &str) -> String {
    if let Some(rest) = m.strip_prefix("unknown or ambiguous subcommand \"") {
        return ec::lookup_subcommand(rest.split('"').next().unwrap_or(""));
    }
    if m.starts_with("unable to convert date-time string") {
        return if m.contains("more than one") {
            "TCL VALUE DATE MULTIPLE"
        } else {
            "TCL VALUE DATE PARSE"
        }
        .to_string();
    }
    "NONE".to_string()
}

fn runtime_error_code(message: &str, code: ErrorCode) -> Option<String> {
    if let Some(c) = static_error_code(message, b'R') {
        return Some(c.to_string());
    }
    if message.starts_with("can't read \"") {
        return Some(
            if message.ends_with(": variable isn't array") || message.contains("no such variable") {
                lookup_varname(message)
            } else {
                "TCL READ VARNAME".to_string()
            },
        );
    }
    if message.starts_with("can't set \"")
        && !message.ends_with(": variable isn't array")
        && !message.ends_with(": parent namespace doesn't exist")
    {
        let code = if message.ends_with(": upvar refers to element in deleted array") {
            "TCL LOOKUP ELEMENT".to_string()
        } else if message.ends_with(": upvar refers to variable in deleted namespace") {
            lookup_varname(message)
        } else {
            "TCL WRITE VARNAME".to_string()
        };
        return Some(code);
    }
    if matches!(code, ErrorCode::StackOverflow) {
        return Some("TCL LIMIT STACK".to_string());
    }
    if matches!(code, ErrorCode::Io) && message.starts_with("can not find channel named \"") {
        let rest = &message["can not find channel named \"".len()..];
        let name = rest.split('"').next().unwrap_or("");
        return Some(ec::lookup_channel(name));
    }
    None
}

macro_rules! flow_ctors {
    ($( $(#[$meta:meta])* fn $name:ident($($arg:ident: $ty:ty),*) -> $kind:ident($value:expr, $level:expr, $code:expr, $info:expr, $errcode:expr); )*) => {
        $(
            $(#[$meta])*
            pub fn $name($($arg: $ty),*) -> Self {
                Error::flow(ControlFlow::$kind, $value, $level, $code, $info, $errcode)
            }
        )*
    };
}

impl Error {
    fn flow(
        kind: ControlFlow,
        value: Option<Value>,
        level: i32,
        ret_code: i32,
        error_info: Option<String>,
        error_code: Option<String>,
    ) -> Self {
        Error::ControlFlow {
            kind,
            value,
            level,
            ret_code,
            error_info: error_info.map(Into::into),
            error_code: error_code.map(Into::into),
        }
    }

    // 区批（specs/region-arena-census.md §4.3）：错误 Value 面的区载荷
    // 提升——`ControlFlow.value` 是 Error 唯一的 Value 载荷（TailCall =
    // Vec<String>、Suspend 无载荷、消息/errorInfo/errorCode 全 String/
    // Box<str>，天然堆上）。漏斗 Err 臂统一收口（region::funnel_settle
    // ）：在飞错误零区引用，比 census 的「捕获点提升」更保守——逐帧
    // 解码点（decode_proc_return/catch/try）无需各自挂钩。冷径：一次
    // 位测（区态值才付一次拷贝）。
    mut_methods! {
        pub(crate) fn promote_region_payloads(s) -> () {
            if let Error::ControlFlow { value, .. } = s {
                if let Some(v) = value {
                    v.promote_if_region();
                }
            }
        }
    }

    /// Create a syntax error
    pub fn syntax(msg: impl Into<String>, line: usize, col: usize) -> Self {
        Error::Syntax {
            message: msg.into(),
            line,
            column: col,
        }
    }
    /// Create a runtime error
    pub fn runtime(msg: impl Into<String>, code: ErrorCode) -> Self {
        Error::Runtime {
            message: msg.into(),
            code,
        }
    }
    /// The interpreter's call-depth limit (`TCL LIMIT STACK`).
    pub fn recursion_limit() -> Self {
        Error::runtime(
            "too many nested evaluations (infinite loop?)",
            ErrorCode::StackOverflow,
        )
    }
    /// Create an invalid command error
    pub fn invalid_command(name: impl Into<String>) -> Self {
        Error::InvalidCommand { name: name.into() }
    }
    fn wrong_num_args(
        command: String,
        expected: usize,
        actual: usize,
        usage: Option<Box<str>>,
    ) -> Self {
        Error::WrongNumArgs {
            command,
            expected,
            actual,
            usage,
        }
    }
    /// Create a wrong number of arguments error
    pub fn wrong_args(cmd: impl Into<String>, expected: usize, actual: usize) -> Self {
        Self::wrong_num_args(cmd.into(), expected, actual, None)
    }
    /// Create a wrong number of arguments error with usage hint
    pub fn wrong_args_with_usage(
        cmd: impl Into<String>,
        expected: usize,
        actual: usize,
        usage: impl Into<String>,
    ) -> Self {
        Self::wrong_num_args(cmd.into(), expected, actual, Some(usage.into().into()))
    }
    /// Create a wrong-args error with a pre-formatted Tcl message
    pub fn wrong_args_msg(msg: impl Into<String>) -> Self {
        Error::WrongArgsMsg(msg.into())
    }
    /// Create a variable not found error
    pub fn var_not_found(name: impl Into<String>) -> Self {
        Error::VarNotFound { name: name.into() }
    }
    /// See [`Error::VarUndefined`].
    pub fn var_undefined(name: impl Into<String>) -> Self {
        Error::VarUndefined { name: name.into() }
    }
    /// Create a type mismatch error
    pub fn type_mismatch(expected: impl Into<String>, actual: impl Into<String>) -> Self {
        Error::TypeMismatch {
            expected: expected.into(),
            actual: actual.into(),
        }
    }
    pub(crate) fn wrong_args_plain(
        command: &str,
        expected: usize,
        usage: &Option<Box<str>>,
    ) -> Error {
        Error::WrongArgsMsg(Self::wrong_args_text(command, expected, usage))
    }

    // 消息头：source[0..removed] 逐词 Tcl-quote 后空格连接。
    /// 消息头：source[0..removed] 逐词 Tcl-quote 后空格连接。
    pub(crate) fn ens_rewrite_head(rw: &EnsRewrite) -> String {
        let n = rw.removed.min(rw.source.len());
        rw.source[..n]
            .iter()
            .map(|w| crate::value::tcl_quote(w.as_str()))
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn wrong_args_text(command: &str, expected: usize, usage: &Option<Box<str>>) -> String {
        let tail = match usage.as_deref() {
            Some("") => String::new(),
            Some(u) => format!(" {u}"),
            None => format!(" {expected} args"),
        };
        format!("wrong # args: should be \"{command}{tail}\"")
    }

    flow_ctors! {
        /// Create a plain `return ?value?` (`-level 1 -code 0`).
        fn ret(value: Option<Value>) -> Return(value, 1, 0, None, None);
        /// Create a `return -level N` (`N >= 1`, `-code 0`).
        fn ret_level(level: i32, value: Option<Value>) -> Return(value, level, 0, None, None);
        /// Create a `return -level N -code C` (`N >= 1`, arbitrary `i32` code `C`).
        fn ret_level_code(
            level: i32,
            code: i32,
            value: Option<Value>,
            error_info: Option<String>,
            error_code: Option<String>
        ) -> Return(value, level, code, error_info, error_code);
        /// Create an already-materialized user/return completion code (`level = 0`,
        /// `ret_code = code` — produced by `return -level 0 -code C` or when a
        /// proc boundary materializes a non-standard code like `-5` or `100`).
        fn return_materialized(
            code: i32,
            value: Option<Value>,
            error_info: Option<String>,
            error_code: Option<String>
        ) -> Return(value, 0, code, error_info, error_code);
        /// Create a `return -code C` (`level = 1`, `ret_code = C`).
        fn return_with_code(code: i32, value: Option<Value>) -> Return(value, 1, code, None, None);
        /// Create a `return -code C -errorinfo ... -errorcode ...` (`level = 1`).
        fn return_with_options(
            code: i32,
            value: Option<Value>,
            error_info: Option<String>,
            error_code: Option<String>
        ) -> Return(value, 1, code, error_info, error_code);
        /// Create a break control flow
        fn brk() -> Break(None, 1, 0, None, None);
        /// Create a multi-level break: `break N` breaks out of N nested loops.
        fn brk_level(n: i32) -> Break(None, n, 0, None, None);
        /// Create a continue control flow
        fn cont() -> Continue(None, 1, 0, None, None);
        /// Create a multi-level continue: `continue N` skips N nested loops.
        fn cont_level(n: i32) -> Continue(None, n, 0, None, None);
        /// Create an exit control flow
        fn exit(code: Option<i32>) -> Exit(code.map(|c| Value::from_int(c as i64)), 0, 0, None, None);
        /// Create an error control flow (for `return -code error`)
        fn error_flow(msg: String) -> Error(Some(Value::from_str(&msg)), 1, 0, None, None);
    }

    // Create a tail-call signal.
    // `args[0]` is the target command name; the rest are its arguments.
    pub fn tail_call(args: Vec<Value>) -> Self {
        Error::TailCall { args }
    }

    ref_methods! {
        /// Check if this is a tail-call request.
        pub fn is_tail_call(s) -> bool {
            matches!(s, Error::TailCall { .. })
        }
    }

    /// Consume the error and return the tail-call arguments,
    /// or `None` if this is not a `TailCall`.
    pub fn into_tail_call_args(self) -> Option<Vec<Value>> {
        match self {
            Error::TailCall { args } => Some(args),
            _ => None,
        }
    }

    ref_methods! {
        /// Get the Tcl return code for this error
        pub fn return_code(s) -> i32 {
            let Error::ControlFlow {
                kind,
                level,
                ret_code,
                ..
            } = s
            else {
                return 1;
            };
            match kind {
                ControlFlow::Return if *level == 0 => *ret_code,
                ControlFlow::Return => 2,
                ControlFlow::Break => 3,
                ControlFlow::Continue => 4,
                ControlFlow::Exit => 5,
                ControlFlow::Error => 1,
            }
        }
    }

    ref_methods! {
        /// Check if this is a control flow error
        pub fn is_control_flow(s) -> bool {
            matches!(s, Error::ControlFlow { .. })
        }
        fn flow_is(s, kind: ControlFlow) -> bool {
            matches!(s, Error::ControlFlow { kind: k, .. } if *k == kind)
        }
        /// Check if this is a return
        pub fn is_return(s) -> bool {
            s.flow_is(ControlFlow::Return)
        }
        /// The completion code carried by a `ControlFlow::Return`.
        pub fn deferred_code(s) -> i32 {
            match s {
                Error::ControlFlow {
                    kind: ControlFlow::Return,
                    ret_code,
                    ..
                } => *ret_code,
                _ => 0,
            }
        }
        /// Remaining proc levels on a `ControlFlow::Return`.
        pub fn deferred_ret_level(s) -> i32 {
            match s {
                Error::ControlFlow {
                    kind: ControlFlow::Return,
                    level,
                    ..
                } => *level,
                _ => 0,
            }
        }
        /// Check if this is a break
        pub fn is_break(s) -> bool {
            s.flow_is(ControlFlow::Break)
        }
        /// Check if this is a continue
        pub fn is_continue(s) -> bool {
            s.flow_is(ControlFlow::Continue)
        }
        /// Check if this is a coroutine suspension (`yield`/`yieldto`)
        pub fn is_suspend(s) -> bool {
            matches!(s, Error::Suspend)
        }
        /// For break/continue: get the loop level.
        pub fn loop_level(s) -> i32 {
            match s {
                Error::ControlFlow {
                    kind: ControlFlow::Break | ControlFlow::Continue,
                    level,
                    ..
                } => (*level).max(1),
                _ => 1,
            }
        }
        /// Check if this is an exit
        pub fn is_exit(s) -> bool {
            s.flow_is(ControlFlow::Exit)
        }
    }

    /// Return a copy with the loop level decremented by 1 (for propagation).
    pub fn with_decremented_loop_level(mut self) -> Self {
        if let Error::ControlFlow { level, .. } = &mut self {
            *level -= 1;
        }
        self
    }

    ref_methods! {
        /// Get error code (for Tcl compatibility)
        pub fn code(s) -> i32 {
            match s {
                Error::Syntax { .. } => -1,
                Error::Runtime { code, .. } => *code as i32,
                Error::InvalidCommand { .. } => -2,
                Error::WrongNumArgs { .. } => -3,
                Error::WrongArgsMsg(_) => -3,
                Error::VarNotFound { .. } | Error::VarUndefined { .. } => -4,
                Error::TypeMismatch { .. } => -5,
                Error::DivisionByZero => -6,
                Error::ControlFlow { kind, .. } => *kind as i32,
                Error::TailCall { .. } => -7,
                Error::Suspend => -8,
                Error::Msg(_) => -99,
            }
        }
    }

    ref_methods! {
        /// The payload a Tcl script should see for this error — what `catch`'s
        /// result variable receives (e.g. `return hi` → `hi`, `break` → ``).
        pub fn message_text(s) -> String {
            match s {
                Error::ControlFlow { value, .. } => value
                    .as_ref()
                    .map_or_else(String::new, |v| v.as_str().to_string()),
                other => other.to_string(),
            }
        }
    }

    ref_methods! {
        /// Tcl `-errorcode` list for this error (e.g. `NONE`,
        /// `ARITH DIVZERO {divide by zero}`).
        pub fn tcl_error_code(s) -> String {
            let fixed = |s: &str| s.to_string();
            match s {
                Error::ControlFlow {
                    error_code: Some(c),
                    ..
                } => c.to_string(),
                Error::DivisionByZero => fixed("ARITH DIVZERO {divide by zero}"),
                Error::Runtime { message, code } => {
                    runtime_error_code(message, *code).unwrap_or_else(|| fixed("NONE"))
                }
                Error::Msg(m) => msg_error_code(m).map_or_else(|| dynamic_msg_code(m), fixed),
                Error::InvalidCommand { name } => ec::lookup_command(&crate::value::tcl_quote(name)),
                Error::VarUndefined { .. } => fixed("TCL READ VARNAME"),
                Error::VarNotFound { name } => {
                    let base = name.split('(').next().unwrap_or(name);
                    ec::lookup_varname(&crate::value::tcl_quote(base))
                }
                Error::WrongNumArgs { .. } | Error::WrongArgsMsg(_) => fixed("TCL WRONGARGS"),
                _ => fixed("NONE"),
            }
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Syntax { message, .. } | Error::Runtime { message, .. } => f.write_str(message),
            Error::InvalidCommand { name } => write!(f, "invalid command name \"{name}\""),
            Error::WrongNumArgs {
                command,
                expected,
                usage,
                ..
            } => {
                write!(f, "{}", Self::wrong_args_text(command, *expected, usage))
            }
            Error::WrongArgsMsg(message) | Error::Msg(message) => write!(f, "{message}"),
            Error::VarNotFound { name } | Error::VarUndefined { name } => {
                write!(f, "can't read \"{name}\": no such variable")
            }
            Error::TypeMismatch { expected, actual } => {
                write!(f, "expected {expected}, got {actual}")
            }
            Error::DivisionByZero => write!(f, "divide by zero"),
            Error::Suspend => write!(f, "yield outside of a coroutine"),
            Error::TailCall { args } => {
                write!(f, "tailcall")?;
                args.iter().try_for_each(|a| write!(f, " {}", a.as_str()))
            }
            Error::ControlFlow { kind, value, .. } => {
                let word = match kind {
                    ControlFlow::Return => "return",
                    ControlFlow::Break => "break",
                    ControlFlow::Continue => "continue",
                    ControlFlow::Error => match value {
                        Some(v) => return write!(f, "{}", v.as_str()),
                        None => "error",
                    },
                    ControlFlow::Exit => "exit",
                };
                write!(f, "{word}")?;
                if let Some(v) = value {
                    write!(f, " with value: {}", v.as_str())?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for Error {}
