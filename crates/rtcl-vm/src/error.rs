//! Error handling for rtcl

use core::fmt;
use core::result;

use crate::interp::error_code as ec;
use crate::value::Value;

/// Ensemble rewrite 状态（tclEnsemble.c `ensembleRewrite` 的 rtcl 形，
/// namespace-50.x 钉族）：wrong-args 消息头改写为根 ensemble 调用词。
/// ARCH-TODO D2（2026-12-05）：载体从 `thread_local! RefCell` 迁到
/// `Interp::ens_rewrite`——多 Interp 同线程互不可见、协程/嵌套 catch
/// 的 set/restore 由作用域出口统一 restore；`Display` 不再有副作用
/// （wrong-args 在构造点经 [`Interp`] 即席渲染，take 消费已删）。
#[derive(Debug, Clone)]
pub(crate) struct EnsRewrite {
    /// 根 ensemble 的调用词（ens 名 + 子命令词 + parameters）。
    pub source: Vec<String>,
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

/// `TCL LOOKUP VARNAME <base>` for a `can't read "NAME"…` / `can't set
/// "NAME"…` message: the name between the quotes, without an element
/// part (`can't read "a(9)": no such variable` blames `a`).
fn lookup_varname(message: &str) -> String {
    match message.find('"') {
        Some(q0) => {
            let rest = &message[q0 + 1..];
            let name = rest.split('"').next().unwrap_or(rest);
            let base = name.split('(').next().unwrap_or(name);
            ec::lookup_varname(&base)
        }
        None => "NONE".to_string(),
    }
}

impl Error {
    /// 区批（specs/region-arena-census.md §4.3）：错误 Value 面的区载荷
    /// 提升——`ControlFlow.value` 是 Error 唯一的 Value 载荷（TailCall =
    /// Vec<String>、Suspend 无载荷、消息/errorInfo/errorCode 全 String/
    /// Box<str>，天然堆上）。漏斗 Err 臂统一收口（region::funnel_settle
    /// ）：在飞错误零区引用，比 census 的「捕获点提升」更保守——逐帧
    /// 解码点（decode_proc_return/catch/try）无需各自挂钩。冷径：一次
    /// 位测（区态值才付一次拷贝）。
    pub(crate) fn promote_region_payloads(&mut self) {
        if let Error::ControlFlow { value, .. } = self {
            if let Some(v) = value {
                v.promote_if_region();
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

    /// The interpreter's call-depth limit — tclsh's `Tcl_LimitCheck`
    /// (`too many nested evaluations (infinite loop?)`, errorCode
    /// `TCL LIMIT STACK`).  One constructor for every engine: the engines
    /// are kept byte-equal and this is the error a runaway recursion
    /// meets.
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

    /// Create a wrong number of arguments error
    pub fn wrong_args(cmd: impl Into<String>, expected: usize, actual: usize) -> Self {
        Error::WrongNumArgs {
            command: cmd.into(),
            expected,
            actual,
            usage: None,
        }
    }

    /// Create a wrong number of arguments error with usage hint
    pub fn wrong_args_with_usage(
        cmd: impl Into<String>,
        expected: usize,
        actual: usize,
        usage: impl Into<String>,
    ) -> Self {
        Error::WrongNumArgs {
            command: cmd.into(),
            expected,
            actual,
            usage: Some(usage.into().into()),
        }
    }

    /// Create a wrong-args error with a pre-formatted Tcl message
    /// (for arity errors that are not of the `should be "cmd arg ..."` form).
    pub fn wrong_args_msg(msg: impl Into<String>) -> Self {
        Error::WrongArgsMsg(msg.into())
    }

    /// 消息头：source[0..removed] 逐词 Tcl-quote 后空格连接（oracle
    /// Tcl_WrongNumArgs 的 rewrite 面逐词 TclConvertElement）。
    pub(crate) fn ens_rewrite_head(rw: &EnsRewrite) -> String {
        let n = rw.removed.min(rw.source.len());
        rw.source[..n]
            .iter()
            .map(|w| crate::value::tcl_quote(w))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// wrong-args 的常规渲染（无 rewrite 的 Display 形——D2 后 Display
    /// 无副作用，改写头的即席渲染走 [`crate::interp::Interp`] 的
    /// `render_ens_wrong_args`）。
    pub(crate) fn wrong_args_plain(
        command: &str,
        expected: usize,
        usage: &Option<Box<str>>,
    ) -> Error {
        Error::WrongArgsMsg(match usage {
            Some(u) if u.is_empty() => {
                format!("wrong # args: should be \"{command}\"")
            }
            Some(u) => format!("wrong # args: should be \"{command} {u}\""),
            None => format!("wrong # args: should be \"{command} {expected} args\""),
        })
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

    /// Create a plain `return ?value?` (`-level 1 -code 0`).
    pub fn ret(value: Option<Value>) -> Self {
        Error::ControlFlow {
            kind: ControlFlow::Return,
            value,
            level: 1,
            ret_code: 0,
            error_info: None,
            error_code: None,
        }
    }

    /// Create a `return -level N` (`N >= 1`, `-code 0`).
    pub fn ret_level(level: i32, value: Option<Value>) -> Self {
        Error::ControlFlow {
            kind: ControlFlow::Return,
            value,
            level,
            ret_code: 0,
            error_info: None,
            error_code: None,
        }
    }

    /// Create a `return -level N -code C` (`N >= 1`, arbitrary `i32` code `C`).
    pub fn ret_level_code(
        level: i32,
        code: i32,
        value: Option<Value>,
        error_info: Option<String>,
        error_code: Option<String>,
    ) -> Self {
        Error::ControlFlow {
            kind: ControlFlow::Return,
            value,
            level,
            ret_code: code,
            error_info: error_info.map(Into::into),
            error_code: error_code.map(Into::into),
        }
    }

    /// Create an already-materialized user/return completion code (`level = 0`,
    /// `ret_code = code` — produced by `return -level 0 -code C` or when a
    /// proc boundary materializes a non-standard code like `-5` or `100`).
    pub fn return_materialized(
        code: i32,
        value: Option<Value>,
        error_info: Option<String>,
        error_code: Option<String>,
    ) -> Self {
        Error::ControlFlow {
            kind: ControlFlow::Return,
            value,
            level: 0,
            ret_code: code,
            error_info: error_info.map(Into::into),
            error_code: error_code.map(Into::into),
        }
    }

    /// Create a `return -code C` (`level = 1`, `ret_code = C`).
    pub fn return_with_code(code: i32, value: Option<Value>) -> Self {
        Error::ControlFlow {
            kind: ControlFlow::Return,
            value,
            level: 1,
            ret_code: code,
            error_info: None,
            error_code: None,
        }
    }

    /// Create a `return -code C -errorinfo ... -errorcode ...` (`level = 1`).
    pub fn return_with_options(
        code: i32,
        value: Option<Value>,
        error_info: Option<String>,
        error_code: Option<String>,
    ) -> Self {
        Error::ControlFlow {
            kind: ControlFlow::Return,
            value,
            level: 1,
            ret_code: code,
            error_info: error_info.map(Into::into),
            error_code: error_code.map(Into::into),
        }
    }

    /// Create a break control flow
    pub fn brk() -> Self {
        Error::ControlFlow {
            kind: ControlFlow::Break,
            value: None,
            level: 1,
            ret_code: 0,
            error_info: None,
            error_code: None,
        }
    }

    /// Create a multi-level break: `break N` breaks out of N nested loops.
    pub fn brk_level(n: i32) -> Self {
        Error::ControlFlow {
            kind: ControlFlow::Break,
            value: None,
            level: n,
            ret_code: 0,
            error_info: None,
            error_code: None,
        }
    }

    /// Create a continue control flow
    pub fn cont() -> Self {
        Error::ControlFlow {
            kind: ControlFlow::Continue,
            value: None,
            level: 1,
            ret_code: 0,
            error_info: None,
            error_code: None,
        }
    }

    /// Create a multi-level continue: `continue N` skips N nested loops.
    pub fn cont_level(n: i32) -> Self {
        Error::ControlFlow {
            kind: ControlFlow::Continue,
            value: None,
            level: n,
            ret_code: 0,
            error_info: None,
            error_code: None,
        }
    }

    /// Create an exit control flow
    pub fn exit(code: Option<i32>) -> Self {
        Error::ControlFlow {
            kind: ControlFlow::Exit,
            value: code.map(|c| Value::from_int(c as i64)),
            level: 0,
            ret_code: 0,
            error_info: None,
            error_code: None,
        }
    }

    /// Create a tail-call signal.
    /// `args[0]` is the target command name; the rest are its arguments.
    pub fn tail_call(args: Vec<Value>) -> Self {
        Error::TailCall { args }
    }

    /// Check if this is a tail-call request.
    pub fn is_tail_call(&self) -> bool {
        matches!(self, Error::TailCall { .. })
    }

    /// Consume the error and return the tail-call arguments,
    /// or `None` if this is not a `TailCall`.
    pub fn into_tail_call_args(self) -> Option<Vec<Value>> {
        match self {
            Error::TailCall { args } => Some(args),
            _ => None,
        }
    }

    /// Create an error control flow (for `return -code error`)
    pub fn error_flow(msg: String) -> Self {
        Error::ControlFlow {
            kind: ControlFlow::Error,
            value: Some(Value::from_str(&msg)),
            level: 1,
            ret_code: 0,
            error_info: None,
            error_code: None,
        }
    }

    /// Get the Tcl return code for this error
    pub fn return_code(&self) -> i32 {
        match self {
            Error::ControlFlow {
                kind: ControlFlow::Return,
                level: 0,
                ret_code,
                ..
            } => *ret_code,
            Error::ControlFlow {
                kind: ControlFlow::Return,
                ..
            } => 2,
            Error::ControlFlow {
                kind: ControlFlow::Break,
                ..
            } => 3,
            Error::ControlFlow {
                kind: ControlFlow::Continue,
                ..
            } => 4,
            Error::ControlFlow {
                kind: ControlFlow::Exit,
                ..
            } => 5,
            Error::ControlFlow {
                kind: ControlFlow::Error,
                ..
            } => 1,
            _ => 1, // all other errors are code 1
        }
    }

    /// Check if this is a control flow error
    pub fn is_control_flow(&self) -> bool {
        matches!(self, Error::ControlFlow { .. })
    }

    /// Check if this is a return
    pub fn is_return(&self) -> bool {
        matches!(
            self,
            Error::ControlFlow {
                kind: ControlFlow::Return,
                ..
            }
        )
    }

    /// The completion code carried by a `ControlFlow::Return` (`0`=ok, `1`=error,
    /// `2`=return, `3`=break, `4`=continue, or any arbitrary `i32` user code).
    pub fn deferred_code(&self) -> i32 {
        match self {
            Error::ControlFlow {
                kind: ControlFlow::Return,
                ret_code,
                ..
            } => *ret_code,
            _ => 0,
        }
    }

    /// Remaining proc levels on a `ControlFlow::Return` (`0` = already
    /// materialized user code, `>= 1` = pending `TCL_RETURN` levels).
    pub fn deferred_ret_level(&self) -> i32 {
        match self {
            Error::ControlFlow {
                kind: ControlFlow::Return,
                level,
                ..
            } => *level,
            _ => 0,
        }
    }

    /// Check if this is a break
    pub fn is_break(&self) -> bool {
        matches!(
            self,
            Error::ControlFlow {
                kind: ControlFlow::Break,
                ..
            }
        )
    }

    /// Check if this is a continue
    pub fn is_continue(&self) -> bool {
        matches!(
            self,
            Error::ControlFlow {
                kind: ControlFlow::Continue,
                ..
            }
        )
    }

    /// Check if this is a coroutine suspension (`yield`/`yieldto`)
    pub fn is_suspend(&self) -> bool {
        matches!(self, Error::Suspend)
    }

    /// For break/continue: get the loop level (number of remaining loops to exit).
    /// Returns 1 for a simple break/continue; >1 for multi-level.
    pub fn loop_level(&self) -> i32 {
        match self {
            Error::ControlFlow {
                kind: ControlFlow::Break | ControlFlow::Continue,
                level,
                ..
            } => {
                if *level <= 0 {
                    1
                } else {
                    *level
                }
            }
            _ => 1,
        }
    }

    /// Return a copy with the loop level decremented by 1 (for propagation).
    pub fn with_decremented_loop_level(self) -> Self {
        match self {
            Error::ControlFlow {
                kind,
                value,
                level,
                ret_code,
                error_info,
                error_code,
            } => Error::ControlFlow {
                kind,
                value,
                level: level - 1,
                ret_code,
                error_info,
                error_code,
            },
            other => other,
        }
    }

    /// Check if this is an exit
    pub fn is_exit(&self) -> bool {
        matches!(
            self,
            Error::ControlFlow {
                kind: ControlFlow::Exit,
                ..
            }
        )
    }

    /// Get error code (for Tcl compatibility)
    pub fn code(&self) -> i32 {
        match self {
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

    /// The payload a Tcl script should see for this error — what `catch`'s
    /// result variable receives (e.g. `return hi` → `hi`, `break` → ``).
    pub fn message_text(&self) -> String {
        match self {
            Error::ControlFlow { value: Some(v), .. } => v.as_str().to_string(),
            Error::ControlFlow { value: None, .. } => String::new(),
            other => other.to_string(),
        }
    }

    /// Tcl `-errorcode` list for this error (e.g. `NONE`,
    /// `ARITH DIVZERO {divide by zero}`).
    pub fn tcl_error_code(&self) -> String {
        match self {
            Error::ControlFlow {
                error_code: Some(c),
                ..
            } => c.to_string(),
            Error::DivisionByZero => "ARITH DIVZERO {divide by zero}".to_string(),
            Error::Runtime { message, .. } if message.starts_with("domain error") => {
                "ARITH DOMAIN {domain error: argument not in valid range}".to_string()
            }
            // 9.1 的 expr 操作数分类错误（tclGetNumberFromObj 等）：
            // 消息类别即 errorCode 类别（`1 + "a"` → ARITH DOMAIN
            // {non-numeric string}、`~4.0` → ARITH DOMAIN {floating-point
            // value}、`NaN + 1` → ARITH DOMAIN {non-numeric floating-point
            // value}、`{"1 2" + 1}` → ARITH DOMAIN list、`0**-1` →
            // ARITH DOMAIN {exponentiation of zero by negative power}）。
            Error::Msg(m) if m.starts_with("cannot use non-numeric string") => {
                "ARITH DOMAIN {non-numeric string}".to_string()
            }
            Error::Msg(m) if m.starts_with("cannot use non-numeric floating-point value") => {
                "ARITH DOMAIN {non-numeric floating-point value}".to_string()
            }
            Error::Msg(m) if m.starts_with("cannot use floating-point value") => {
                "ARITH DOMAIN {floating-point value}".to_string()
            }
            Error::Msg(m) if m.starts_with("cannot use a list") => "ARITH DOMAIN list".to_string(),
            Error::Msg(m) if m == "exponentiation of zero by negative power" => {
                "ARITH DOMAIN {exponentiation of zero by negative power}".to_string()
            }
            Error::Msg(m) if m == "floating point value is Not a Number" => {
                "TCL VALUE DOUBLE NAN".to_string()
            }
            // 布尔语境（&&/||/?:/if/while）的非布尔操作数（9.1 实测：
            // `if {"a"} {}` 同为 TCL VALUE NUMBER）。
            Error::Msg(m) if m.starts_with("expected boolean value but got") => {
                "TCL VALUE NUMBER".to_string()
            }
            // tailcall 的 proc/lambda/method 合法性错误（9.1 实测
            // TCL TAILCALL ILLEGAL；顶层与 namespace eval 体同码）。
            Error::Runtime { message, .. }
                if message.starts_with("tailcall can only be called") =>
            {
                "TCL TAILCALL ILLEGAL".to_string()
            }
            // expr 数学函数的数值转换（int()/wide()/double()/abs()/
            // round()/entier()，9.1 实测六个全为 TCL VALUE NUMBER；
            // `expr {int("x")}` → TCL VALUE NUMBER）。
            Error::Msg(m) if m.starts_with("expected number but got") => {
                "TCL VALUE NUMBER".to_string()
            }
            Error::Msg(m) if m.starts_with("expected floating-point number but got") => {
                "TCL VALUE NUMBER".to_string()
            }
            Error::Msg(m) if m.starts_with("expected integer but got") => {
                "TCL VALUE NUMBER".to_string()
            }
            // tclsh's variable errors (tclVar.c): a variable that is not
            // found, an array read as an element target (`$b(0)`), a
            // dangling link or a missing namespace blame the base name —
            // `TCL LOOKUP VARNAME <base>`; a variable that IS found but
            // cannot be read or written (an array read as a scalar, a
            // missing element, a trace that raised) is bare — `TCL READ
            // VARNAME` / `TCL WRITE VARNAME`.  The write codes used to be
            // left at whatever the previous error had put there.
            Error::Runtime { message, .. }
                if message.starts_with("can't read \"")
                    && !message.contains("no such variable") =>
            {
                if message.ends_with(": variable isn't array") {
                    lookup_varname(message)
                } else {
                    "TCL READ VARNAME".to_string()
                }
            }
            Error::Runtime { message, .. }
                if message.starts_with("can't set \"")
                    && !message.ends_with(": variable isn't array")
                    && !message.ends_with(": parent namespace doesn't exist") =>
            {
                if message.ends_with(": upvar refers to element in deleted array") {
                    "TCL LOOKUP ELEMENT".to_string()
                } else if message.ends_with(": upvar refers to variable in deleted namespace") {
                    lookup_varname(message)
                } else {
                    "TCL WRITE VARNAME".to_string()
                }
            }
            Error::Runtime { message, .. } if message.starts_with("can't read \"") => {
                lookup_varname(message)
            }
            Error::InvalidCommand { name } => ec::lookup_command(&crate::value::tcl_quote(name)),
            // The message says "no such variable", but the entry is there:
            // tclsh found the Var, which makes it a read, not a lookup.
            Error::VarUndefined { .. } => "TCL READ VARNAME".to_string(),
            Error::VarNotFound { name } => {
                // An element read of a wholly-missing array (`$zz(5)`)
                // blames the base name: `TCL LOOKUP VARNAME zz`.
                let base = name.split('(').next().unwrap_or(name);
                ec::lookup_varname(&crate::value::tcl_quote(base))
            }
            Error::WrongNumArgs { .. } | Error::WrongArgsMsg(_) => "TCL WRONGARGS".to_string(),
            // D-3 收尾：list.rs::tcl_err 系（47 处 wrong_args/命令错误）
            // 把 wrong-args 包成 Msg/Runtime——按消息形状识别（join-2.1/
            // split-2.1 回归根因）。channel 找不到 → TCL LOOKUP CHANNEL
            // <名>（iocmd-14.1）。
            Error::Msg(m) if m.starts_with("wrong # args") => "TCL WRONGARGS".to_string(),
            Error::Msg(m) if m.starts_with("unknown or ambiguous subcommand \"") => {
                // dict/chan 系未知子命令 → TCL LOOKUP SUBCOMMAND <word>
                // （tclsh：dict getwithdefault → TCL LOOKUP SUBCOMMAND
                // getwithdefault）。
                let rest = &m["unknown or ambiguous subcommand \"".len()..];
                let word = rest.split('"').next().unwrap_or("");
                ec::lookup_subcommand(&word)
            }
            Error::Msg(m) if m.starts_with("unable to convert date-time string") => {
                // clock scan 自由格式错面（tclDate.c TclClockFreeScan
                // 2026-12-09 直译）：重复 item（errFlags 簇）→ MULTIPLE，
                // 其余（messages 簇——语法/空 detail）→ PARSE。
                if m.contains("more than one") {
                    "TCL VALUE DATE MULTIPLE".to_string()
                } else {
                    "TCL VALUE DATE PARSE".to_string()
                }
            }
            Error::Runtime { message: m, .. } if m.starts_with("wrong # args") => {
                "TCL WRONGARGS".to_string()
            }
            Error::Runtime {
                code: ErrorCode::StackOverflow,
                ..
            } => "TCL LIMIT STACK".to_string(),
            Error::Runtime {
                message: m,
                code: ErrorCode::Io,
            } if m.starts_with("can not find channel named \"") => {
                let rest = &m["can not find channel named \"".len()..];
                let name = rest.split('"').next().unwrap_or("");
                ec::lookup_channel(&name)
            }
            _ => "NONE".to_string(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Syntax { message, .. } => {
                // tclsh renders parser errors bare ("missing close-bracket").
                write!(f, "{}", message)
            }
            Error::Runtime { message, .. } => {
                write!(f, "{}", message)
            }
            Error::InvalidCommand { name } => {
                write!(f, "invalid command name \"{}\"", name)
            }
            Error::WrongNumArgs {
                command,
                expected,
                usage,
                ..
            } => {
                // Tcl renders arity errors as a single line:
                //   wrong # args: should be "cmd arg ..."
                // ARCH-TODO D2：ensemble rewrite 的头改写不再在 Display
                // 做（渲染有副作用的载体已迁 Interp::ens_rewrite）——
                // 作用域出口（dispatch_ensemble 的 map_err）用
                // render_ens_wrong_args 即席渲染；此处只剩常规渲染。
                match usage {
                    Some(u) if u.is_empty() => {
                        write!(f, "wrong # args: should be \"{}\"", command)
                    }
                    Some(u) => {
                        write!(f, "wrong # args: should be \"{} {}\"", command, u)
                    }
                    None => {
                        write!(
                            f,
                            "wrong # args: should be \"{} {} args\"",
                            command, expected
                        )
                    }
                }
            }
            // proc arity 形不走此臂改写：proc_arity_error 自持 rewrite
            // （objc<inserted 门 + 参数跳过），此臂二次消费会污染已复位
            // 状态（ens3-C 钉形）。
            Error::WrongArgsMsg(message) => write!(f, "{}", message),
            Error::VarNotFound { name } | Error::VarUndefined { name } => {
                write!(f, "can't read \"{}\": no such variable", name)
            }
            Error::TypeMismatch { expected, actual } => {
                write!(f, "expected {}, got {}", expected, actual)
            }
            Error::DivisionByZero => {
                write!(f, "divide by zero")
            }
            Error::Suspend => {
                // Never script-visible: the coroutine machinery converts
                // suspensions before they reach a result (see variant doc).
                write!(f, "yield outside of a coroutine")
            }
            Error::ControlFlow { kind, value, .. } => {
                match kind {
                    ControlFlow::Return => write!(f, "return")?,
                    ControlFlow::Break => write!(f, "break")?,
                    ControlFlow::Continue => write!(f, "continue")?,
                    // An error flow's message is its value (like the `error` command).
                    ControlFlow::Error => {
                        if let Some(v) = value {
                            return write!(f, "{}", v.as_str());
                        }
                        write!(f, "error")?;
                    }
                    ControlFlow::Exit => write!(f, "exit")?,
                }
                if let Some(v) = value {
                    write!(f, " with value: {}", v.as_str())?;
                }
                Ok(())
            }
            Error::TailCall { args } => {
                write!(f, "tailcall")?;
                for a in args {
                    write!(f, " {}", a.as_str())?;
                }
                Ok(())
            }
            Error::Msg(s) => write!(f, "{}", s),
        }
    }
}

impl std::error::Error for Error {}
