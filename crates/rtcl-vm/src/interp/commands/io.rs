//! I/O and file commands: puts, source, file, format, glob.
#![cfg_attr(not(any(feature = "io", feature = "file")), allow(dead_code))]

#[cfg(feature = "io")]
use super::chan_io;
use super::list::set_error_code as set_ec;
use crate::error::{Error, ErrorCode, Result};
use crate::interp::error_code as ec;
use crate::interp::Interp;
use crate::value::Value;

macro_rules! rterr {
    ($code:ident, $($t:tt)*) => { Error::runtime(format!($($t)*), ErrorCode::$code) };
}
/// Construct an error from an already-built message.
macro_rules! rts {
    ($code:ident, $msg:expr $(,)?) => {
        Error::runtime($msg, ErrorCode::$code)
    };
}
/// Set `::errorCode` and return a formatted error.
macro_rules! bail {
    ($interp:expr, $ec:expr, $code:ident, $($t:tt)*) => {{
        set_ec($interp, $ec);
        return Err(rterr! { $code, $($t)* });
    }};
}
/// Plain Tcl error message.
macro_rules! msgerr {
    ($($t:tt)*) => { Error::Msg(format!($($t)*)) };
}
/// Set `::errorCode` and return a plain Tcl error message.
macro_rules! bail_msg {
    ($interp:expr, $ec:expr, $($t:tt)*) => {{
        set_ec($interp, $ec);
        return Err(msgerr! { $($t)* });
    }};
}
/// Format a prefix with an OS error into a POSIX error.
macro_rules! posix {
    ($interp:expr, $e:expr, $($t:tt)*) => { posix_error($interp, format!($($t)*), &$e) };
}
/// Wrong-args error with a usage suffix.
macro_rules! usage_err {
    ($name:expr, $exp:expr, $act:expr, $usage:expr $(,)?) => {
        Error::wrong_args_with_usage($name, $exp, $act, $usage)
    };
}
/// Pre-formatted wrong-args error.
macro_rules! wamsg {
    ($($t:tt)*) => { Error::wrong_args_msg(format!($($t)*)) };
}
/// Reject a path containing NUL with the C-side EFAULT shape.
#[cfg(feature = "file")]
macro_rules! nul_read {
    ($interp:expr, $path:expr $(,)?) => {
        if path_has_nul($path) {
            return Err(nul_err! { $interp, "could not read \"{}\"", $path });
        }
    };
}
/// Build a zipfs-unsupported error with formatted message.
macro_rules! zipfs_unsup {
    ($interp:expr, $($t:tt)*) => { zipfs_unsupported_op($interp, format!($($t)*)) };
}
/// Build a NUL-path EFAULT error with formatted prefix.
macro_rules! nul_err {
    ($interp:expr, $($t:tt)*) => { nul_efault($interp, format!($($t)*)) };
}

/// Predicate over an optional zipfs path, else the host expression.
macro_rules! file_pred {
    ($zpath:expr, |$zp:ident| $zb:expr, $hb:expr $(,)?) => {{
        Ok(Value::from_bool(if let Some($zp) = $zpath.as_deref() {
            $zb
        } else {
            $hb
        }))
    }};
}

/// Return `Err($err)` when `$cond` holds.
macro_rules! check {
    ($cond:expr, $err:expr $(,)?) => {
        if $cond {
            return Err($err);
        }
    };
}

/// Early-return a success value when `$cond` holds.
macro_rules! ok_if {
    ($cond:expr, $val:expr $(,)?) => {
        if $cond {
            return Ok($val);
        }
    };
}
/// Loop `break` when `$cond` holds.
macro_rules! break_if {
    ($cond:expr $(,)?) => {
        if $cond {
            break;
        }
    };
}
/// Loop `continue` when `$cond` holds.
macro_rules! continue_if {
    ($cond:expr $(,)?) => {
        if $cond {
            continue;
        }
    };
}

/// Conditional `bail!` (formatted runtime error with errorCode).
macro_rules! bail_if {
    ($cond:expr, $($rest:tt)*) => {
        if $cond {
            bail! { $($rest)* }
        }
    };
}
/// Conditional `bail_msg!` (plain message with errorCode).
macro_rules! bail_msg_if {
    ($cond:expr, $($rest:tt)*) => {
        if $cond {
            bail_msg! { $($rest)* }
        }
    };
}

/// Bind `Some(pat)` or return a value.
macro_rules! let_some_or {
    ($pat:pat = $expr:expr, $ret:expr $(,)? $(;)?) => {
        let Some($pat) = $expr else {
            return $ret;
        };
    };
}
/// Bind `Some(pat)` or break.
macro_rules! let_some_break {
    ($pat:pat = $expr:expr $(,)? $(;)?) => {
        let Some($pat) = $expr else {
            break;
        };
    };
}
/// Bind `Some(pat)` or continue.
macro_rules! let_some_continue {
    ($pat:pat = $expr:expr $(,)? $(;)?) => {
        let Some($pat) = $expr else {
            continue;
        };
    };
}
/// Bind `Ok(pat)` or return a value.
macro_rules! let_ok_or {
    ($pat:pat = $expr:expr, $ret:expr $(,)? $(;)?) => {
        let Ok($pat) = $expr else {
            return $ret;
        };
    };
}
pub(crate) use {
    bail, bail_if, bail_msg, bail_msg_if, break_if, check, continue_if, let_some_break,
    let_some_or, msgerr, ok_if, posix, rterr, rts, usage_err, wamsg,
};

/// Declarative table from one item per line in a data file.
macro_rules! str_table {
    ($name:ident, $file:literal) => {
        pub fn $name() -> &'static [&'static str] {
            static CACHE: std::sync::OnceLock<Vec<&'static str>> = std::sync::OnceLock::new();
            CACHE
                .get_or_init(|| {
                    include_str!($file)
                        .lines()
                        .filter(|l| !l.is_empty())
                        .collect()
                })
                .as_slice()
        }
    };
}
pub(crate) use str_table;

/// `exec`/`open |` pipeline syntax error with the tclsh errorCode.
#[cfg(feature = "exec")]
pub fn pipe_syntax_error(interp: &mut Interp) -> Error {
    set_ec(interp, ec::TCL_OPERATION_EXEC_PIPESYNTAX);
    rts! { Generic, "illegal use of | or |& in command" }
}

/// `exec`/`open |` missing redirection target error.
#[cfg(feature = "exec")]
pub fn last_word_error(interp: &mut Interp, op: &str) -> Error {
    set_ec(interp, ec::TCL_OPERATION_EXEC_SYNTAX);
    rterr! { Generic, "can't specify \"{}\" as last word in command", op }
}

/// Tcl's "must be a, b, or c" rendering of an option table.
pub fn must_be_list(table: &[&str]) -> String {
    match table.len() {
        0 => String::new(),
        1 => table[0].to_string(),
        n => format!("{}, or {}", table[..n - 1].join(", "), table[n - 1]),
    }
}

/// unique-prefix matching (exact matches win). `Err(())` = unknown or
/// ambiguous.
pub fn resolve_prefix(table: &[&'static str], s: &str) -> std::result::Result<&'static str, ()> {
    for t in table {
        ok_if! { *t == s, t }
    }
    let mut found: Option<&'static str> = None;
    for t in table {
        if t.starts_with(s) {
            check! { found.is_some(), () }
            found = Some(t);
        }
    }
    found.ok_or(())
}

/// Open a redirection target file (`>` truncates, `>>` appends).
#[cfg(feature = "std")]
pub fn open_redirect_file(spec: &str, append: bool) -> std::io::Result<std::fs::File> {
    if append {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(spec)
    } else {
        std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(spec)
    }
}

// ---------- POSIX 错误形 ----------

/// errno → (Tcl 小写 strerror 文本, 错误码名)。
#[cfg(feature = "std")]
pub fn errno_text(code: i32) -> Option<(&'static str, &'static str)> {
    Some(match code {
        1 => ("operation not permitted", "EPERM"),
        2 => ("no such file or directory", "ENOENT"),
        9 => ("bad file descriptor", "EBADF"),
        11 => ("resource temporarily unavailable", "EAGAIN"),
        13 => ("permission denied", "EACCES"),
        17 => ("file exists", "EEXIST"),
        20 => ("not a directory", "ENOTDIR"),
        21 => ("is a directory", "EISDIR"),
        22 => ("invalid argument", "EINVAL"),
        24 => ("too many open files", "EMFILE"),
        28 => ("no space left on device", "ENOSPC"),
        29 => ("illegal seek", "ESPIPE"),
        30 => ("read-only file system", "EROFS"),
        32 => ("broken pipe", "EPIPE"),
        36 => ("file name too long", "ENAMETOOLONG"),
        104 => ("connection reset by peer", "ECONNRESET"),
        // ENOTCONN 的 strerror 原文（tclsh 9.1 oracle：async 死路
        // -peername 钉形 DIVERGENCES 2026-11-15 节）。
        107 => ("transport endpoint is not connected", "ENOTCONN"),
        110 => ("connection timed out", "ETIMEDOUT"),
        111 => ("connection refused", "ECONNREFUSED"),
        98 => ("address already in use", "EADDRINUSE"),
        40 => ("too many levels of symbolic links", "ELOOP"),
        // EILSEQ（oracle 钉形 2026-12-10，两面同码）：strict profile
        // 编码判废（io-13.13/13.14 + io-bug-73bb43fb，error reading 前
        // 缀 + POSIX EC）与字节透明编码写不可表示字符（iocmd-12.10.1
        // 通道写转换失败面）；文案 = glibc strerror(EILSEQ) 原样。
        84 => (
            "invalid or incomplete multibyte or wide character",
            "EILSEQ",
        ),
        // EFAULT/ENOTTY（oracle 钉形 2026-12-14）：内嵌 NUL 路径的 C
        // syscall 工件（stat/unlink/rename/copy 家族 EFAULT、mkdir
        // ENOTTY——fileSystem.test 6.34 家族探针）。
        14 => ("bad address", "EFAULT"),
        25 => ("inappropriate ioctl for device", "ENOTTY"),
        _ => return None,
    })
}

/// io::Error → Tcl/POSIX 文本（去 Rust 的 "(os error N)" 后缀并小写首字母）。
#[cfg(feature = "std")]
pub fn io_error_text(e: &std::io::Error, fallback: &str) -> String {
    if let Some((text, _)) = e.raw_os_error().and_then(errno_text) {
        return text.to_string();
    }
    let s = e.to_string();
    // Rust 的 getaddrinfo 包装文案去掉前缀后是 gai_strerror 原文——
    // 保持原大小写（tclsh 报 "Name or service not known"，首字母大写）。
    if let Some(rest) = s.strip_prefix("failed to lookup address information: ") {
        return rest.to_string();
    }
    let s = match s.find(" (os error ") {
        Some(i) => &s[..i],
        None => s.as_str(),
    };
    if s.is_empty() {
        return fallback.to_string();
    }
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().collect::<String>() + chars.as_str(),
        None => fallback.to_string(),
    }
}

/// 构造 POSIX 错误（消息 = `<prefix>: <text>`，并装 `POSIX <NAME> {text}`）。
#[cfg(feature = "std")]
pub fn posix_error(interp: &mut Interp, prefix: String, e: &std::io::Error) -> Error {
    let text = io_error_text(e, "i/o error");
    if let Some((_, name)) = e.raw_os_error().and_then(errno_text) {
        super::list::set_error_code(interp, &ec::posix(name, &text));
    }
    Error::runtime(format!("{}: {}", prefix, text), crate::error::ErrorCode::Io)
}

/// seek 失败形：非 seekable（ESPIPE/Unsupported）→ `invalid seek`；
/// 其余按 POSIX 文本。
#[cfg(feature = "std")]
pub fn seek_error(interp: &mut Interp, chan: &str, e: &std::io::Error) -> Error {
    // tclIO.c 分层：通道**无 SeekProc**（PipeChannel/reflected 等）→
    // Tcl_Seek 归一 EINVAL/“invalid argument”（io-34.8 钉形）；
    // 有 SeekProc 的 stdio/file 走真实 lseek —— ESPIPE 原样上报
    // “illegal seek” + POSIX ESPIPE（管道上 `seek stdin` 的 9.1 实测）。
    if e.kind() == std::io::ErrorKind::Unsupported {
        super::list::set_error_code(interp, ec::POSIX_EINVAL_INVALID_ARGUMENT);
        return Error::runtime(
            format!("error during seek on \"{}\": invalid argument", chan),
            crate::error::ErrorCode::Io,
        );
    }
    posix_error(interp, format!("error during seek on \"{}\"", chan), e)
}

// ---------- puts ----------

#[cfg(all(feature = "std", feature = "io"))]
/// puts 的写通道段（普通通道）：可写/拷贝占用检查 → 通道写阶段机 →
/// 尾随 flush 裁决。`text` 已完成变换/换行拼接（或字节校验的合法前缀）。
fn puts_write_text(interp: &mut Interp, chan_id: &str, text: &str) -> Result<()> {
    if !interp
        .channels
        .get(chan_id)
        .map(|ch| ch.is_writable())
        .unwrap_or(false)
    {
        return Err(chan_io::not_opened(interp, chan_id, false));
    }
    if chan_io::is_copy_target(interp, chan_id) {
        return Err(chan_io::copy_busy_error(interp, chan_id, false));
    }
    let (mut ch, mut cfg) = interp.channels.channel_ctx_mut(chan_id).ok_or_else(|| {
        Error::runtime(
            format!("can not find channel named \"{}\"", chan_id),
            crate::error::ErrorCode::Io,
        )
    })?;
    let defer = ch.flush_deferred();
    let full_buffered = cfg.buffering == crate::channel::Buffering::Full;
    // 半关写死位（close chan write 的文件族 EINVAL 面）：写末隐式
    // flush 恒报 invalid argument（oracle hc_probe7 nb-puts-after 钉形
    // ——`error writing "ch": invalid argument` + POSIX EINVAL）。
    let flush_dead = cfg.write_flush_dead;
    let wr = crate::channel::channel_write_str_cfg(&mut *ch, &mut *cfg, text);
    let fl = if wr.is_ok() && !defer && !full_buffered {
        if flush_dead {
            Some(std::io::Error::from_raw_os_error(22))
        } else {
            ch.flush().err()
        }
    } else {
        None
    };
    let _ = (ch, cfg);
    wr.map_err(|e| posix_error(interp, format!("error writing \"{}\"", chan_id), &e))?;
    if let Some(e) = fl {
        // 半关写死位 = Tcl_WriteObj 面（`error writing`，oracle hc_probe7
        // 钉形）；常规 flush 失败保留既有 `error flushing` 钉形。
        let prefix = if flush_dead {
            "error writing"
        } else {
            "error flushing"
        };
        return Err(posix_error(
            interp,
            format!("{} \"{}\"", prefix, chan_id),
            &e,
        ));
    }
    Ok(())
}

pub fn cmd_puts(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // puts ?-nonewline? ?channel? string
    let mut nonewline = false;
    let mut chan_id = "stdout";
    // lazy-string（§6）：消息值保持未物化引用——wasm stdout 快路径直取
    // 宿主形态；其余路径在使用点 `as_str()` 物化（ choke point 兜底）。
    let msg_val: &Value;

    match args.len() {
        2 => {
            msg_val = &args[1];
        }
        3 => {
            let first = args[1].as_str();
            if first == "-nonewline" {
                nonewline = true;
                msg_val = &args[2];
            } else {
                // first is channel
                chan_id = first;
                msg_val = &args[2];
            }
        }
        4 => {
            // 4 词形只允许 `puts -nonewline ?channel? string`；
            // `puts stderr -nonewline hi` 在 tclsh 是 wrong # args。
            if args[1].as_str() != "-nonewline" {
                return Err(Error::wrong_args_with_usage(
                    "puts",
                    2,
                    args.len(),
                    "?-nonewline? ?channel? string",
                ));
            }
            nonewline = true;
            chan_id = args[2].as_str();
            msg_val = &args[3];
        }
        _ => {
            return Err(Error::wrong_args_with_usage(
                "puts",
                2,
                args.len(),
                crate::interp::registry::usage("puts"),
            ))
        }
    }

    // ── 非 io 构建：宿主控制台路径 ─────────────────────────────────
    // stdout/stderr 走 HostConsole 服务（原生 stdio，或 wasm 宿主经
    // set_console 注入的 JS 实现）；stdin 不可写；其余通道视为不存在。
    #[cfg(all(feature = "std", not(feature = "io")))]
    {
        let newline = if nonewline { "" } else { "\n" };
        let out = format!("{}{}", msg_val.as_str(), newline);
        match chan_id {
            "stdout" => interp.host.console.write_stdout(&out).map_err(|e| {
                Error::runtime(
                    format!("error writing \"stdout\": {}", e),
                    crate::error::ErrorCode::Io,
                )
            })?,
            "stderr" => interp.host.console.write_stderr(&out).map_err(|e| {
                Error::runtime(
                    format!("error writing \"stderr\": {}", e),
                    crate::error::ErrorCode::Io,
                )
            })?,
            "stdin" => return Err(puts_not_opened(interp, chan_id, false)),
            _ => return Err(puts_chan_not_found(interp, chan_id)),
        }
        return Ok(Value::empty());
    }

    // ── io 构建：完整通道栈（反射通道、变换、缓冲与 flush）──────
    #[cfg(feature = "io")]
    {
        // wasm 宿主：内置 stdout/stderr 落到宿主控制台（OsStdout 在
        // wasm32-unknown-unknown 上是对 std::io::stdout 的空转发）。
        // 原生嵌入宿主/World 经 set_console 注入自有控制台时同口径
        // 路由（console_override）——默认 NativeConsole 仍走完整通道栈，
        // judge 逐字节行为不变。其余通道仍走完整通道栈。
        {
            let host_console = cfg!(target_family = "wasm") || interp.host.console_override;
            if host_console && (chan_id == "stdout" || chan_id == "stderr") {
                let newline = if nonewline { "" } else { "\n" };
                let r = if chan_id == "stdout" {
                    // lazy-string 白名单（§6「puts 到 console」）：宿主形
                    // 态值直达 console（零转码，JsConsole 实现消费
                    // HostStr 句柄）；None 回退到物化字符串路径。
                    match interp.host.console.write_value_stdout(msg_val, !nonewline) {
                        Some(r) => r,
                        None => interp.host.console.write_stdout(&format!(
                            "{}{}",
                            msg_val.as_str(),
                            newline
                        )),
                    }
                } else {
                    interp
                        .host
                        .console
                        .write_stderr(&format!("{}{}", msg_val.as_str(), newline))
                };
                r.map_err(|e| {
                    Error::runtime(
                        format!("error writing \"{}\": {}", chan_id, e),
                        crate::error::ErrorCode::Io,
                    )
                })?;
                return Ok(Value::empty());
            }
        }

        let msg = msg_val.as_str();

        if !interp.channels.contains(chan_id) {
            return Err(chan_io::chan_not_found(interp, chan_id));
        }

        // 字节数组值写真实 utf-8 通道（Tcl UtfToUtf）：按**原始字节**校
        // 验——合法即原样写出（解码→重编码恒等），非法则先写合法前缀
        // 再 EILSEQ（io-60.1：`ABC\xE2` 写出 "ABC" 后报错）。非 utf-8
        // 目标 / 反射·变换通道落常规字符串路径（Tcl 的逐字节 Latin-1
        // 出字语义）。
        if let Some(bytes) = msg_val.raw_str_bytes() {
            let plain =
                !interp.reflected.contains_key(chan_id) && !interp.transforms.contains_key(chan_id);
            let utf8_strict = interp
                .channels
                .config(chan_id)
                .map(|c| c.encoding == "utf-8" && c.profile == "strict")
                .unwrap_or(false);
            if plain && utf8_strict {
                let (valid_bytes, invalid) = match std::str::from_utf8(bytes) {
                    Ok(_) => (bytes, false),
                    Err(e) => (&bytes[..e.valid_up_to()], true),
                };
                // valid_up_to 必为字符边界；用安全校验替代 unchecked。
                let text = match std::str::from_utf8(valid_bytes) {
                    Ok(t) => t.to_string(),
                    Err(_) => String::new(),
                };
                if invalid {
                    // 判废：只落合法前缀，**不补换行**（Tcl puts 先写
                    // 对象再写换行，对象写失败即中止）。
                    if !text.is_empty() {
                        puts_write_text(interp, chan_id, &text)?;
                    }
                    super::list::set_error_code(
                        interp,
                        ec::POSIX_EILSEQ_INVALID_OR_INCOMPLETE_MULTIBYTE_OR_WIDE_CHARACTER,
                    );
                    return Err(Error::runtime(
                        format!(
                            "error writing \"{}\": invalid or incomplete multibyte or wide character",
                            chan_id
                        ),
                        crate::error::ErrorCode::Io,
                    ));
                }
                // 合法字节 = 解码→重编码恒等——原样写出 + 换行（与常规
                // 尾路径同形）。此臂在 decode 面改造前是死码（ByteLiteral
                // 恒 ≥0x80 → 原始字节必非法 UTF-8），rep-shimmer 批
                // binary decode 产 bytearray 后激活——漏写即静默吞输出
                // （rep_shimmer_tails91 decHexVal 首钉暴露）。
                let newline = if nonewline { "" } else { "\n" };
                puts_write_text(interp, chan_id, &format!("{text}{newline}"))?;
                return Ok(Value::empty());
            }
        }

        // Reflected channels (chan create) write through their handler script.
        // 写面走 I/O 核同一编码判废单源（strict profile 桥字符/不可表示
        // 字符处 EILSEQ——前缀留存后报错，oracle 钉形 2026-12-14）。
        if chan_io::reflected_write(interp, chan_id, msg, false)? {
            if !nonewline {
                chan_io::reflected_write(interp, chan_id, "\n", false)?;
            }
            return Ok(Value::empty());
        }
        // Channel transforms (chan push) buffer output in the top channel
        // and invoke the handler's write method when the channel flushes
        // (full-buffer/flush/close/seek), matching Tcl_StackChannel.
        let newline = if nonewline { "" } else { "\n" };
        let text = format!("{}{}", msg, newline);
        if chan_io::transform_buffer_write(interp, chan_id, &text)? {
            return Ok(Value::empty());
        }

        // X13/chan-16.13（oracle 缓冲律）：full-buffering 的 puts = 不尾随
        // flush（内容入 out_buf 待显式 flush/seek/read/close）；line/none
        // 与 connecting 缓冲面照旧尾随——裁决在 puts_write_text 内。
        puts_write_text(interp, chan_id, &text)?;

        Ok(Value::empty())
    }
}

/// 非 io 构建的通道缺失错误（与 chan_io::chan_not_found 同一 tclsh
/// 消息与 ::errorCode 形状；那个助手在 io 特性下）。
#[cfg(all(feature = "std", not(feature = "io")))]
fn puts_chan_not_found(interp: &mut Interp, id: &str) -> Error {
    super::list::set_error_code(interp, &ec::lookup_channel(&crate::value::tcl_quote(id)));
    Error::runtime(
        format!("can not find channel named \"{}\"", id),
        crate::error::ErrorCode::Io,
    )
}

/// 非 io 构建的通道方向错误（与 chan_io::not_opened 同形）。
#[cfg(all(feature = "std", not(feature = "io")))]
fn puts_not_opened(interp: &mut Interp, id: &str, reading: bool) -> Error {
    super::list::set_error_code(interp, ec::NONE);
    Error::runtime(
        format!(
            "channel \"{}\" wasn't opened for {}",
            id,
            if reading { "reading" } else { "writing" }
        ),
        crate::error::ErrorCode::Io,
    )
}

#[cfg(not(feature = "std"))]
pub fn cmd_puts(_interp: &mut Interp, _args: &[Value]) -> Result<Value> {
    // no-std: puts is a no-op
    Ok(Value::empty())
}

// ---------- source ----------

#[cfg(feature = "file")]
pub fn cmd_source(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if std::env::var_os("RTCL_X12_DBG").is_some()
        && args.iter().any(|v| v.as_str().contains("parray"))
    {
        let cur_ns = interp
            .syms
            .try_borrow()
            .map(|syms| syms.get(interp.current_namespace).to_string())
            .unwrap_or_default();
        let frame_ns = interp.frames.last().and_then(|f| f.ns).and_then(|id| {
            interp
                .syms
                .try_borrow()
                .ok()
                .map(|syms| syms.get(id).to_string())
        });
        eprintln!(
            "X12DBG source ns={} frame_ns={:?} file={}",
            cur_ns,
            frame_ns,
            args.last().map(|v| v.as_str()).unwrap_or("")
        );
    }
    // 9.1 旗标面（真实库生态依赖）：`source -nopkg file`（init.tcl 的
    // ::tcl::Pkg::source 绕过形）、`source -encoding name file`
    // （auto_mkindex 写进 tclIndex 的形）。-encoding 真解码：字节读 +
    // 命名编码表转储（crate::encoding::decode_checked；UTF-8 走严格
    // 校验——oracle 对无效字节报错而非替换）。
    // tclCmdMZ.c TclNRSourceObjCmd（1181-1216）：objc<2||objc>4 →
    // WrongNumArgs "?-encoding encoding? fileName"；fileName 恒取
    // objv[objc-1]；objc==4 → objv[1] 必须 -encoding（TCL_EXACT），
    // objc==3 → objv[1] 必须 -nopkg；GetIndexFromObj 的坏词文案 =
    // bad option "X": must be -encoding|-nopkg（f2/X15 普查钉形）。
    if args.len() < 2 || args.len() > 4 {
        return Err(Error::wrong_args_with_usage(
            "source",
            2,
            args.len(),
            "?-encoding encoding? fileName",
        ));
    }
    let mut encoding: Option<String> = None;
    match args.len() {
        4 => {
            if args[1].as_str() != "-encoding" {
                return Err(Error::runtime(
                    format!("bad option \"{}\": must be -encoding", args[1].as_str()),
                    crate::error::ErrorCode::InvalidOp,
                ));
            }
            encoding = Some(args[2].as_str().to_string());
        }
        3 => {
            if args[1].as_str() != "-nopkg" {
                return Err(Error::runtime(
                    format!("bad option \"{}\": must be -nopkg", args[1].as_str()),
                    crate::error::ErrorCode::InvalidOp,
                ));
            }
        }
        _ => {}
    }
    let path = args[args.len() - 1].as_str();
    let zip_source = zipfs_path_of(interp, path);
    // zipfs 卷 = 已解码文本（挂载内容 UTF-8），-encoding 对其无意义——走文本面；
    // native 文件按编码字节读。
    let contents = if let Some(enc) = &encoding {
        if let Some(zp) = &zip_source {
            match interp.zipfs.read_file(zp) {
                Ok(b) => String::from_utf8_lossy(&b).to_string(),
                Err(e) => {
                    return Err(Error::runtime(
                        format!("couldn't read file \"{}\": {}", path, e),
                        crate::error::ErrorCode::Io,
                    ))
                }
            }
        } else {
            if !crate::encoding::known(enc) {
                super::list::set_error_code(interp, &ec::lookup_encoding(&enc));
                return Err(Error::Msg(format!("unknown encoding \"{enc}\"")));
            }
            let bytes = match interp.host.host_fs.read_file_bytes(path) {
                Ok(b) => b,
                Err(e) => {
                    return Err(posix_error(
                        interp,
                        format!("couldn't read file \"{}\"", path),
                        &e,
                    ));
                }
            };
            crate::encoding::decode_checked(&bytes, enc).map_err(|e| {
                super::list::set_error_code(interp, &e.error_code());
                Error::Msg(e.message())
            })?
        }
    } else if let Some(zp) = &zip_source {
        match interp.zipfs.read_file(zp) {
            Ok(b) => String::from_utf8_lossy(&b).to_string(),
            Err(e) => {
                return Err(Error::runtime(
                    format!("couldn't read file \"{}\": {}", path, e),
                    crate::error::ErrorCode::Io,
                ))
            }
        }
    } else {
        match interp.host.host_fs.read_file_bytes(path) {
            Ok(mut bytes) => {
                // Tcl's source channel uses eofchar ^Z: truncate raw bytes
                // before decoding so binary suffixes (zipfs images) do not
                // poison the UTF-8 decoder.
                if let Some(pos) = bytes.iter().position(|&b| b == 0x1a) {
                    bytes.truncate(pos);
                }
                match String::from_utf8(bytes) {
                    Ok(s) => s,
                    Err(_) => {
                        return Err(Error::runtime(
                            format!(
                                "couldn't read file \"{}\": stream did not contain valid UTF-8",
                                path
                            ),
                            crate::error::ErrorCode::Io,
                        ));
                    }
                }
            }
            Err(e) => {
                return Err(posix_error(
                    interp,
                    format!("couldn't read file \"{}\"", path),
                    &e,
                ));
            }
        }
    };
    // Tcl_FSEvalFileEx：默认 utf-8 解码后首字符若是 U+FEFF（UTF-8 BOM）
    // 则剥离（source-2.7）；非 utf-8 编码不剥。
    let mut contents = contents;
    let is_utf8 = match encoding.as_deref() {
        None => true,
        Some(e) => {
            let l = e.to_ascii_lowercase();
            l == "utf-8" || l == "utf8"
        }
    };
    if is_utf8 {
        if let Some(rest) = contents.strip_prefix('\u{FEFF}') {
            contents = rest.to_string();
        }
    }
    // Tcl_FSEvalFileEx：通道 `-eofchar \x1A`（Bug 2040，所有平台）——
    // 脚本读到首个 ^Z 即止（source-6.2）。
    if let Some(pos) = contents.find('\u{001A}') {
        contents.truncate(pos);
    }
    // tclsh sources a file incrementally: earlier commands execute even if a
    // later one has a syntax error (the compile-run entry point, `rtcl -f`,
    // still parses the whole script by design).  Sourced files run in the
    // file-execution context (TclEvalEx per-command semantics — the
    // file-level if/while/for errorInfo frames).
    interp.arm_file_script();
    // X15/info-script 律（2026-12-08）：source 内 `info script` = **当前
    // 被源文件**（嵌套源栈式遮蔽、出口恢复外层——oracle tcltests.tcl
    // 链钉形：chan.test 源内 dirname 解析 = tests 目录；info frame 的
    // 顶层伪帧文件锚同源随移）。
    let saved_script_name = interp.script_name.clone();
    interp.script_name = path.to_string();
    let saved_offset = interp.line_offset;
    interp.line_offset = 0;
    let saved_phys = interp.phys_call_frame.clone();
    // Sourced files run in the caller's varFrame scope; TIP #280 `source`
    // pushes a fresh `type source` CmdFrame at line 1 of `path`.
    interp.push_cmd_frame(
        crate::interp::tip280::CmdFrameKind::Source,
        Some(std::rc::Rc::from(path)),
        1,
    );
    let raw = interp.eval(&contents);
    let was_return = raw.as_ref().err().is_some_and(|e| e.is_return());
    let r = match raw {
        Ok(v) => Ok(v),
        // Tcl_FSEvalFileEx/EvalFileCallback：结果 TCL_RETURN 一律过
        // TclUpdateReturnInfo（decode_proc_return）——level1 ret_code0
        // → Ok(value)，ret_code error/break/continue 物化，level>1 降档。
        Err(e) if e.is_return() => interp.decode_proc_return(e),
        Err(e) => Err(e),
    };
    interp.pop_cmd_frame();
    interp.phys_call_frame = saved_phys;
    interp.line_offset = saved_offset;
    interp.script_name = saved_script_name;
    if let Err(e) = &r {
        // EvalFileCallback 只在**原始**结果是 TCL_ERROR 时追加
        // `(file "..." line N)`；return -code error 经 TclUpdateReturnInfo
        // 变成的 error 不加 file 帧（source-3.3/3.4/3.5 钉形）。
        if !was_return && interp.err_is_error(e) {
            interp.err_exit_frame(&format!("file \"{}\"", path));
        }
    }
    r
}

#[cfg(not(feature = "file"))]
pub fn cmd_source(_interp: &mut Interp, _args: &[Value]) -> Result<Value> {
    Err(Error::runtime(
        "source: not available without 'file' feature",
        crate::error::ErrorCode::InvalidOp,
    ))
}

// ---------- file ----------

/// `file delete -force` 的目录可删性预处理（tclUnixFCmd.c DoRemoveDirectory：
/// 删除本目录前 chmod `u+rwx`——**只对本层**；子目录在遍历打开阶段仍按
/// 原权限失败（fCmd-20.1：mode 0 的子目录使 delete 报 EACCES）。
/// 尽力而为：宿主非本地文件系统时 metadata 失败即跳过。
#[cfg(feature = "file")]
fn force_make_tree_writable(host: &dyn crate::host::HostFs, path: &str) {
    #[cfg(unix)]
    {
        let Ok(st) = host.stat_full(path, false) else {
            return;
        };
        if st.is_link || !st.is_dir {
            return;
        }
        let mode = st.mode as u32;
        if mode & 0o700 != 0o700 {
            let _ = host.chmod(path, mode | 0o700);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (host, path);
    }
}

/// 文件类型名（tclUnixFCmd / Tcl_StatBuf 面）：link/directory/file/
/// characterSpecial/blockSpecial/fifo/socket。
#[cfg(feature = "file")]
/// 路径含 NUL 字节的 C 侧 syscall 工件面（内核拒绝内嵌 NUL 路径；
/// oracle 逐项钉形 2026-12-14，fileSystem.test 6.34 家族）：
///   读类 stat/lstat/type/atime/size/mtime → EFAULT（`could not read`）
///   delete → EFAULT（`error deleting`）；rename/copy 任一端 → EFAULT
///   mkdir → ENOTTY（`can't create directory`）；open → 平台无效名
///   （EC 无）；exists/readable 等谓词 → 恒 false（谓词面自然成立）。
fn path_has_nul(p: &str) -> bool {
    p.contains('\0')
}

/// 归一串的单轮链接解析（tclPathObj.c TclGetNormalizedPath 对位，
/// filesystem-1.26/1.28 oracle 钉形 2026-12-14）：从根逐分量走盘——
/// `..` 弹**已解析前缀**（链接分量先 splice 目标再弹——
/// `dir2.link/..` 弹链目标尾分量，非链名）；中间分量命中符号链接读链
/// splice（绝对目标直替前缀、相对目标拼当前前缀）；末分量不解析
/// （`file normalize dir.link` 保留链名——1.1 钉形）。无链接命中 =
/// None（调用方收束）。
fn resolve_links_once(host: &dyn crate::host::HostFs, norm: &str) -> Option<String> {
    let absolute = norm.starts_with('/');
    let comps: Vec<&str> = norm.split('/').filter(|s| !s.is_empty()).collect();
    let mut cur: Vec<String> = Vec::new();
    let mut changed = false;
    let mut i = 0usize;
    while i < comps.len() {
        let comp = comps[i];
        if comp == ".." {
            if !cur.is_empty() {
                cur.pop();
            } else if !absolute {
                cur.push("..".to_string());
            }
            i += 1;
            continue;
        }
        if comp == "." {
            i += 1;
            continue;
        }
        let cand = if absolute {
            format!("/{}", {
                let mut v = cur.clone();
                v.push(comp.to_string());
                v.join("/")
            })
        } else {
            let mut v = cur.clone();
            v.push(comp.to_string());
            v.join("/")
        };
        // 末分量不解析；仅中间分量命中符号链接 splice。
        let is_link = i + 1 < comps.len()
            && host
                .stat_full(&cand, false)
                .map(|st| st.is_link)
                .unwrap_or(false);
        if !is_link {
            cur.push(comp.to_string());
            i += 1;
            continue;
        }
        let target = host.read_link(&cand).ok()?;
        changed = true;
        if target.starts_with('/') {
            cur = target
                .split('/')
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .collect();
        } else {
            for t in target.split('/').filter(|s| !s.is_empty()) {
                cur.push(t.to_string());
            }
        }
        i += 1;
    }
    if !changed {
        return None;
    }
    Some(if absolute {
        format!("/{}", cur.join("/"))
    } else {
        cur.join("/")
    })
}

/// `file type` 名（tclCmdAH.c FileTypeCmd 对位）：lstat 位优先（link
/// 面），其余按 mode 类型位（directory/characterSpecial/blockSpecial/
/// fifo/socket/file）。
fn glob_type_name_of(st: &crate::host::FsStat) -> &'static str {
    if st.is_link {
        return "link";
    }
    match st.mode & 0xF000 {
        0x4000 => "directory",
        0x2000 => "characterSpecial",
        0x6000 => "blockSpecial",
        0x1000 => "fifo",
        0xC000 => "socket",
        _ => "file",
    }
}

/// EFAULT（errno 14） posix 错（C 侧内嵌 NUL 路径工件的统一载荷）。
fn nul_efault(interp: &mut Interp, prefix: String) -> Error {
    posix_error(interp, prefix, &std::io::Error::from_raw_os_error(14))
}

/// FIFO 复制（tclUnixFCmd.c TclpCopyFile S_IFIFO：mkfifo 重建特殊文件，
/// 不打开读——直接 open/read 会永久阻塞，是 unixFCmd.test 挂死根因）。
#[cfg(all(feature = "file", unix))]
fn copy_fifo(host: &dyn crate::host::HostFs, src_mode: u32, dst: &str) -> std::io::Result<()> {
    host.make_fifo(dst, src_mode & 0o7777)
}

/// 复制一个符号链接（保留链接文本；目标可悬空）。
#[cfg(feature = "file")]
fn copy_one_symlink(
    host: &dyn crate::host::HostFs,
    target: &str,
    dst: &str,
) -> std::io::Result<()> {
    host.symlink(target, dst)
}

#[cfg(feature = "file")]
/// 目录递归拷贝（tclUnixFCmd.c TclpObjCopyDirectory）：**目标必须不
/// 存在、绝不合并**（空目录也不会合并）；失败返回出错的路径（errfile）
/// + errno，由调用方按 tclFCmd.c 的形状组装文案。
fn copy_dir_recursive(
    interp: &mut Interp,
    src: &str,
    dst: &str,
) -> std::result::Result<(), (String, std::io::Error)> {
    interp
        .host
        .host_fs
        .mkdir(dst, false)
        .map_err(|e| (dst.to_string(), e))?;
    let entries = interp
        .host
        .host_fs
        .list_dir(src)
        .map_err(|e| (src.to_string(), e))?;
    for name in entries {
        let s = format!("{}/{}", src.trim_end_matches('/'), name);
        let d = format!("{}/{}", dst.trim_end_matches('/'), name);
        if let Ok(link_target) = interp.host.host_fs.read_link(&s) {
            copy_one_symlink(interp.host.host_fs.as_ref(), &link_target, &d).map_err(|e| (d, e))?;
        } else if interp
            .host
            .host_fs
            .stat_full(&s, false)
            .map(|st| st.mode & 0o170000 == 0o010000)
            .unwrap_or(false)
        {
            #[cfg(unix)]
            {
                let mode = interp
                    .host
                    .host_fs
                    .stat_full(&s, false)
                    .map(|st| st.mode as u32)
                    .unwrap_or(0o644);
                copy_fifo(interp.host.host_fs.as_ref(), mode, &d).map_err(|e| (d, e))?;
            }
        } else if interp.host.host_fs.is_dir(&s) {
            copy_dir_recursive(interp, &s, &d)?;
        } else {
            interp.host.host_fs.copy(&s, &d).map_err(|e| (s, e))?;
        }
    }
    Ok(())
}

/// tclFCmd.c CopyRenameOneFile 的错误文案：`error copying|renaming "src"`
/// + （errfile != src 时）` to "dst"` + （errfile != dst 时）`: "errfile"`
/// + `: <posix>`。errfile 是内核失败的**实际**路径（源/目标/内层）。
#[cfg(feature = "file")]
fn copy_rename_error(
    interp: &mut Interp,
    verb: &str,
    src: &str,
    dst: &str,
    errfile: &str,
    e: &std::io::Error,
) -> Error {
    let mut prefix = format!("error {} \"{}\"", verb, src);
    if errfile != src {
        prefix.push_str(&format!(" to \"{}\"", dst));
        if errfile != dst {
            prefix.push_str(&format!(": \"{}\"", errfile));
        }
    }
    posix_error(interp, prefix, e)
}

/// `file copy/rename` 的目录目标拼名（tclFCmd.c CopyRenameOneFile）：
/// 尾名取源路径最后一段；源尾为空（如 "/"）时目标就是目录本身——
/// 不得产出 `dir/` 形态（fCmd-3.15 钉形：错误文案用 "td1" 非 "td1/"）。
#[cfg(feature = "file")]
fn join_into_dir(dir: &str, src: &str) -> String {
    let tail = src.rsplit('/').next().unwrap_or(src);
    let base = dir.trim_end_matches('/');
    if tail.is_empty() {
        base.to_string()
    } else {
        format!("{}/{}", base, tail)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TclPathType {
    Absolute,
    VolumeRelative,
    Relative,
}

fn tcl_is_win_sep(b: u8) -> bool {
    b == b'/' || b == b'\\'
}

/// ExtractWinRoot (tclFileName.c): returns (type, cleaned root, rest byte offset).
fn tcl_win_root(path: &str) -> (TclPathType, String, usize) {
    let b = path.as_bytes();
    let n = b.len();
    let mut p = 0usize;
    let mut extended = 0u8;
    if n >= 4
        && tcl_is_win_sep(b[0])
        && tcl_is_win_sep(b[1])
        && b[2] == b'?'
        && tcl_is_win_sep(b[3])
    {
        extended = 1;
        p = 4;
        if n >= p + 4
            && b[p] == b'U'
            && b[p + 1] == b'N'
            && b[p + 2] == b'C'
            && tcl_is_win_sep(b[p + 3])
        {
            extended = 2;
            p += 4;
        }
    }
    let ext_prefix = |ext: u8| -> String {
        match ext {
            2 => "//?/UNC/".to_string(),
            1 => "//?/".to_string(),
            _ => String::new(),
        }
    };
    if p < n && tcl_is_win_sep(b[p]) {
        if !(p + 1 < n && tcl_is_win_sep(b[p + 1])) {
            return (
                TclPathType::VolumeRelative,
                format!("{}/", ext_prefix(extended)),
                p + 1,
            );
        }
        let mut host = p + 2;
        while host < n && tcl_is_win_sep(b[host]) {
            host += 1;
        }
        let host_start = host;
        while host < n && !tcl_is_win_sep(b[host]) {
            host += 1;
        }
        if host >= n || host + 1 >= n {
            return (
                TclPathType::VolumeRelative,
                format!("{}/", ext_prefix(extended)),
                (p + 2).min(n),
            );
        }
        let host_str = &path[host_start..host];
        let mut share = host;
        while share < n && tcl_is_win_sep(b[share]) {
            share += 1;
        }
        let share_start = share;
        while share < n && !tcl_is_win_sep(b[share]) {
            share += 1;
        }
        if share == share_start {
            return (
                TclPathType::VolumeRelative,
                format!("{}/", ext_prefix(extended)),
                (p + 2).min(n),
            );
        }
        let share_str = &path[share_start..share];
        let mut tail = share;
        while tail < n && tcl_is_win_sep(b[tail]) {
            tail += 1;
        }
        return (
            TclPathType::Absolute,
            format!("{}//{}/{}", ext_prefix(extended), host_str, share_str),
            tail,
        );
    }
    if p + 1 < n && b[p + 1] == b':' {
        let drive = &path[p..p + 2];
        if p + 2 >= n || !tcl_is_win_sep(b[p + 2]) {
            return (TclPathType::VolumeRelative, drive.to_string(), p + 2);
        }
        let mut tail = p + 3;
        while tail < n && tcl_is_win_sep(b[tail]) {
            tail += 1;
        }
        return (TclPathType::Absolute, format!("{}/", drive), tail);
    }
    // Windows device names (com1..9, lpt1..9, con, prn, nul, aux).
    let rest = &path[p..];
    let rb = rest.as_bytes();
    let lower: Vec<u8> = rb.iter().map(|c| c.to_ascii_lowercase()).collect();
    let device_len = if lower.len() >= 4
        && ((&lower[..3] == b"com" || &lower[..3] == b"lpt") && (b'1'..=b'9').contains(&lower[3]))
    {
        if lower.len() == 4 {
            Some(4)
        } else if lower.get(4) == Some(&b':') && lower.len() == 5 {
            Some(5)
        } else {
            None
        }
    } else if lower == b"con" || lower == b"prn" || lower == b"nul" || lower == b"aux" {
        Some(3)
    } else {
        None
    };
    if let Some(dl) = device_len {
        return (TclPathType::Absolute, rest[..dl].to_string(), p + dl);
    }
    (TclPathType::Relative, String::new(), p)
}

/// TclFSNonnativePathType 对内建 `//zipfs:/` 卷的匹配（TclGetPathType 先于
/// 原生解析走此路；卷列表为 `//zipfs:/`，长度 9；前缀匹配失败但长 ≥9 且
/// 前 7 字节 `//zipfs` 命中时返回 volume-relative，卷名 `//zipfs:`）。
fn tcl_zipfs_volume_root(path: &str) -> Option<(TclPathType, String, usize)> {
    if path.len() >= 9 && path.starts_with("//zipfs") {
        if path.starts_with("//zipfs:/") {
            Some((TclPathType::Absolute, "//zipfs:/".to_string(), 9))
        } else {
            Some((TclPathType::VolumeRelative, "//zipfs:".to_string(), 8))
        }
    } else {
        None
    }
}

/// TclpGetNativePathType + root string/tail offset for joining and splitting.
fn tcl_path_type_root(path: &str, win: bool) -> (TclPathType, String, usize) {
    if let Some(z) = tcl_zipfs_volume_root(path) {
        return z;
    }
    if win {
        return tcl_win_root(path);
    }
    let b = path.as_bytes();
    if b.first() == Some(&b'/') {
        let mut p = 1usize;
        if p < b.len() && b[p] == b'/' && p + 1 < b.len() && b[p + 1] != b'/' {
            p += 2;
            while p < b.len() && b[p] != b'/' {
                p += 1;
            }
        }
        (TclPathType::Absolute, path[..p].to_string(), p)
    } else {
        (TclPathType::Relative, String::new(), 0)
    }
}

fn tcl_split_path(path: &str, win: bool) -> Vec<String> {
    let mut out = Vec::new();
    // Tcl_FSSplitPath：非原生绝对路径（`//zipfs:/...`）由 VFS 分支拆——
    // 首元素 = 卷名（含尾斜杠 `//zipfs:/`），余下按 `/` 分。
    if let Some((ptype, root, rest)) = tcl_zipfs_volume_root(path) {
        if ptype == TclPathType::Absolute {
            out.push(root);
            let b = path.as_bytes();
            let mut p = rest.min(b.len());
            while p < b.len() {
                let start = p;
                while p < b.len() && b[p] != b'/' {
                    p += 1;
                }
                if p > start {
                    out.push(path[start..p].to_string());
                }
                if p < b.len() {
                    p += 1;
                }
            }
            return out;
        }
    }
    if !win {
        let b = path.as_bytes();
        let mut p = 0usize;
        if b.first() == Some(&b'/') {
            p = 1;
            if p < b.len() && b[p] == b'/' && p + 1 < b.len() && b[p + 1] != b'/' {
                p += 2;
                while p < b.len() && b[p] != b'/' {
                    p += 1;
                }
            }
            out.push(path[..p].to_string());
            while p < b.len() && b[p] == b'/' {
                p += 1;
            }
        }
        loop {
            let start = p;
            while p < b.len() && b[p] != b'/' {
                p += 1;
            }
            if p > start {
                out.push(path[start..p].to_string());
            }
            if p >= b.len() {
                break;
            }
            p += 1;
        }
        return out;
    }
    let (ptype, root, rest) = tcl_win_root(path);
    if rest != 0 || !root.is_empty() {
        if ptype != TclPathType::Relative {
            out.push(root);
        }
    }
    let b = path.as_bytes();
    let mut p = rest;
    while p < b.len() {
        let start = p;
        while p < b.len() && !tcl_is_win_sep(b[p]) {
            p += 1;
        }
        if p > start {
            let mut seg = path[start..p].to_string();
            if start != 0
                && seg.len() >= 2
                && seg.as_bytes()[0].is_ascii_alphabetic()
                && seg.as_bytes()[1] == b':'
            {
                seg = format!("./{}", seg);
            }
            out.push(seg);
        }
        if p < b.len() {
            p += 1;
        }
    }
    out
}

/// TclpNativeJoinPath: append one relative element onto prefix.
fn tcl_native_join_path(prefix: &mut String, joining: &str, win: bool) {
    let mut p = joining;
    if !prefix.is_empty()
        && win
        && p.len() >= 4
        && p.as_bytes()[0] == b'.'
        && p.as_bytes()[1] == b'/'
        && p.as_bytes()[2].is_ascii_alphabetic()
        && p.as_bytes()[3] == b':'
    {
        p = &p[2..];
    }
    if p.is_empty() {
        return;
    }
    if !win {
        if !prefix.is_empty() && !prefix.ends_with('/') && prefix != "//zipfs:" {
            prefix.push('/');
        }
        let mut needs_sep = false;
        let mut it = p.chars().peekable();
        while let Some(ch) = it.next() {
            if ch == '/' {
                while it.peek() == Some(&'/') {
                    it.next();
                }
                if it.peek().is_some() && needs_sep {
                    prefix.push('/');
                }
            } else {
                prefix.push(ch);
                needs_sep = true;
            }
        }
    } else {
        if !prefix.is_empty()
            && !prefix.ends_with('/')
            && !prefix.ends_with('\\')
            && !prefix.ends_with(':')
            && prefix != "//zipfs:"
        {
            prefix.push('/');
        }
        let mut needs_sep = false;
        let mut it = p.chars().peekable();
        while let Some(ch) = it.next() {
            if ch == '/' || ch == '\\' {
                while matches!(it.peek(), Some('/') | Some('\\')) {
                    it.next();
                }
                if it.peek().is_some() && needs_sep {
                    prefix.push('/');
                }
            } else {
                prefix.push(ch);
                needs_sep = true;
            }
        }
    }
}

fn tcl_join_path(parts: &[String], win: bool) -> String {
    if parts.is_empty() {
        return String::new();
    }
    let mut res: Option<String> = None;
    for elt in parts {
        let (ptype, root, tail_start) = tcl_path_type_root(elt, win);
        if ptype != TclPathType::Relative {
            res = Some(root);
        }
        let tail = &elt[tail_start.min(elt.len())..];
        if tail.is_empty() {
            continue;
        }
        if res.is_none() {
            res = Some(String::new());
        }
        let r = res.as_mut().unwrap();
        tcl_native_join_path(r, tail, win);
    }
    res.unwrap_or_default()
}

/// TclGetExtension pointer as byte offset within path.
fn tcl_extension_offset(path: &str, win: bool) -> Option<usize> {
    let b = path.as_bytes();
    let mut last_sep: Option<usize> = None;
    if win {
        for (i, &c) in b.iter().enumerate() {
            if c == b'/' || c == b'\\' || c == b':' {
                last_sep = Some(i);
            }
        }
    } else {
        last_sep = path.rfind('/');
    }
    let dot = path.rfind('.')?;
    if last_sep.is_some_and(|ls| ls > dot) {
        None
    } else {
        Some(dot)
    }
}

/// File extension/metadata helpers using the virtual platform switch.
pub fn tcl_file_dirname(path: &str, win: bool) -> String {
    let parts = tcl_split_path(path, win);
    let (ptype, _, _) = tcl_path_type_root(path, win);
    if parts.len() > 1 {
        tcl_join_path(&parts[..parts.len() - 1], win)
    } else if parts.is_empty() || ptype == TclPathType::Relative {
        ".".to_string()
    } else {
        parts[0].clone()
    }
}

fn tcl_file_tail(path: &str, win: bool) -> String {
    let parts = tcl_split_path(path, win);
    let (ptype, _, _) = tcl_path_type_root(path, win);
    if !parts.is_empty() && (parts.len() > 1 || ptype == TclPathType::Relative) {
        parts[parts.len() - 1].clone()
    } else {
        String::new()
    }
}

/// Resolve `path` to a canonical zipfs path if it names a zipfs location:
/// either an explicit `//zipfs:...` path or a relative path while the
/// interpreter's virtual cwd is inside zipfs.  Returns None for native paths.
pub fn zipfs_path_of(interp: &Interp, path: &str) -> Option<String> {
    if path.starts_with("//zipfs:") {
        return Some(crate::zipfs::normalize_zipfs_path(path));
    }
    if !path.starts_with('/') {
        if let Some(cwd) = &interp.zip_cwd {
            let joined = if cwd.ends_with('/') {
                format!("{}{}", cwd, path)
            } else {
                format!("{}/{}", cwd, path)
            };
            return Some(crate::zipfs::normalize_zipfs_path(&joined));
        }
    }
    None
}

/// Effective current directory (virtual zipfs cwd if set, else native).
#[allow(dead_code)]
pub fn effective_cwd(interp: &Interp) -> String {
    interp
        .zip_cwd
        .clone()
        .unwrap_or_else(|| interp.host.host_fs.pwd())
}

fn zipfs_enoent(interp: &mut Interp, prefix: impl Into<String>) -> Error {
    posix_error(
        interp,
        prefix.into(),
        &std::io::Error::from_raw_os_error(libc_enoent()),
    )
}

fn zipfs_unsupported_op(interp: &mut Interp, prefix: impl Into<String>) -> Error {
    let _ = interp;
    Error::runtime(
        format!("{}: operation not supported", prefix.into()),
        crate::error::ErrorCode::Io,
    )
}

fn zipfs_attr_value(st: &crate::zipfs::ZipStat, which: usize) -> Value {
    match which {
        0 => Value::from_int(st.size.max(0)),
        1 => Value::from_int(st.comp_size.max(0)),
        2 => Value::from_int(st.offset),
        3 => Value::from_str(&st.mount),
        4 => Value::from_str(&st.archive),
        5 => Value::from_str("0o555"),
        6 => Value::from_int(st.crc32 as i64),
        _ => Value::empty(),
    }
}

fn zipfs_file_attributes(
    interp: &mut Interp,
    zpath: &str,
    raw_path: &str,
    rest: &[Value],
) -> Result<Value> {
    const ATTRS: [&str; 7] = [
        "-uncompsize",
        "-compsize",
        "-offset",
        "-mount",
        "-archive",
        "-permissions",
        "-crc",
    ];
    if rest.len() >= 2 {
        return Err(Error::runtime(
            "unsupported operation",
            crate::error::ErrorCode::Generic,
        ));
    }
    let st = interp.zipfs.stat(zpath).ok_or_else(|| {
        let _ = raw_path;
        Error::runtime(
            "file not found: no such file or directory",
            crate::error::ErrorCode::Io,
        )
    })?;
    if rest.is_empty() {
        let mut out: Vec<Value> = Vec::new();
        for (i, a) in ATTRS.iter().enumerate() {
            out.push(Value::from_str(a));
            out.push(zipfs_attr_value(&st, i));
        }
        return Ok(Value::from_list(&out));
    }
    let word = rest[0].as_str();
    let exact = ATTRS.iter().position(|a| *a == word);
    let pos = match exact {
        Some(i) => i,
        None => {
            let hits: Vec<usize> = ATTRS
                .iter()
                .enumerate()
                .filter(|(_, a)| a.starts_with(word))
                .map(|(i, _)| i)
                .collect();
            match hits.as_slice() {
                [i] => *i,
                _ => {
                    let kind = if hits.len() > 1 { "ambiguous" } else { "bad" };
                    return Err(Error::runtime(
                        format!(
                            "{} option \"{}\": must be -group, -owner, -permissions, -uncompsize, -compsize, -offset, -mount, -archive, or -crc",
                            kind, word
                        ),
                        crate::error::ErrorCode::InvalidOp,
                    ));
                }
            }
        }
    };
    Ok(zipfs_attr_value(&st, pos))
}

fn zipfs_mkdir(interp: &mut Interp, p: &str, zp: &str) -> Result<()> {
    if interp.zipfs.is_dir(zp) {
        return Ok(());
    }
    Err(zipfs_unsupported_op(
        interp,
        format!("can't create directory \"{}\"", p),
    ))
}

fn zipfs_copy_into(
    interp: &mut Interp,
    force: bool,
    src: &str,
    src_zp: Option<&str>,
    dst: &str,
    dst_zp: Option<&str>,
) -> Result<()> {
    match (src_zp, dst_zp) {
        (None, Some(dzp)) => {
            let src_is_dir = interp.host.host_fs.is_dir(src);
            if src_is_dir {
                if interp.zipfs.exists(dzp) && !force {
                    super::list::set_error_code(interp, ec::POSIX_EEXIST_FILE_EXISTS);
                    return Err(Error::runtime(
                        format!("error copying \"{}\" to \"{}\": file exists", src, dst),
                        crate::error::ErrorCode::Generic,
                    ));
                }
                return Err(zipfs_unsupported_op(
                    interp,
                    format!("can't create directory \"{}\"", dst),
                ));
            }
            if interp.zipfs.exists(dzp) {
                if !force {
                    super::list::set_error_code(interp, ec::POSIX_EEXIST_FILE_EXISTS);
                    return Err(Error::runtime(
                        format!("error copying \"{}\" to \"{}\": file exists", src, dst),
                        crate::error::ErrorCode::Generic,
                    ));
                }
                if interp.zipfs.is_dir(dzp) {
                    return Err(zipfs_unsupported_op(
                        interp,
                        format!(
                            "can't overwrite directory \"{}\" with file \"{}\"",
                            dst, src
                        ),
                    ));
                }
                let bytes =
                    interp.host.host_fs.read_file_bytes(src).map_err(|e| {
                        posix_error(interp, format!("error copying \"{}\"", src), &e)
                    })?;
                interp
                    .zipfs
                    .overwrite_entry(dzp, bytes)
                    .map_err(|e| Error::runtime(e, crate::error::ErrorCode::Io))?;
                return Ok(());
            }
            Err(zipfs_unsupported_op(
                interp,
                format!("error copying \"{}\" to \"{}\"", src, dst),
            ))
        }
        (Some(szp), None) => {
            let Some(st) = interp.zipfs.stat(szp) else {
                return Err(zipfs_enoent(interp, format!("error copying \"{}\"", src)));
            };
            if !force && interp.host.host_fs.exists(dst) {
                super::list::set_error_code(interp, ec::POSIX_EEXIST_FILE_EXISTS);
                return Err(Error::runtime(
                    format!("error copying \"{}\" to \"{}\": file exists", src, dst),
                    crate::error::ErrorCode::Generic,
                ));
            }
            if st.is_dir {
                interp
                    .host
                    .host_fs
                    .mkdir(dst, true)
                    .map_err(|e| posix_error(interp, format!("error copying \"{}\"", src), &e))?;
                let prefix = if szp == "//zipfs:/" {
                    szp.to_string()
                } else {
                    format!("{}/", szp)
                };
                for (name, is_dir) in interp.zipfs.entries_under(szp) {
                    let rel = name.strip_prefix(&prefix).unwrap_or(&name);
                    let target = format!("{}/{}", dst.trim_end_matches('/'), rel);
                    if is_dir {
                        let _ = interp.host.host_fs.mkdir(&target, true);
                    } else {
                        if let Some(parent) = std::path::Path::new(&target).parent() {
                            let _ = interp.host.host_fs.mkdir(&parent.to_string_lossy(), true);
                        }
                        let bytes = interp.zipfs.read_file(&name).map_err(|e| {
                            Error::runtime(
                                format!("error copying \"{}\": {}", name, e),
                                crate::error::ErrorCode::Io,
                            )
                        })?;
                        interp
                            .host
                            .host_fs
                            .write_file_bytes(&target, &bytes)
                            .map_err(|e| {
                                posix_error(
                                    interp,
                                    format!("error copying \"{}\" to \"{}\"", src, dst),
                                    &e,
                                )
                            })?;
                    }
                }
                return Ok(());
            }
            let bytes = interp
                .zipfs
                .read_file(szp)
                .map_err(|e| Error::runtime(e, crate::error::ErrorCode::Io))?;
            interp
                .host
                .host_fs
                .write_file_bytes(dst, &bytes)
                .map_err(|e| {
                    posix_error(
                        interp,
                        format!("error copying \"{}\" to \"{}\"", src, dst),
                        &e,
                    )
                })?;
            Ok(())
        }
        (Some(_), Some(_)) => Err(zipfs_unsupported_op(
            interp,
            format!("error copying \"{}\" to \"{}\"", src, dst),
        )),
        (None, None) => Ok(()),
    }
}

/// Shared file-path normalization (file normalize / zipfs mount source).
pub fn normalize_file_path(interp: &mut Interp, path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    if let Some(z) = zipfs_path_of(interp, path) {
        return z;
    }
    if interp.virtual_platform_windows {
        // 虚拟 Windows 平台（testsetplatform windows）：绝对路径按
        // TclFSNormalizeAbsolutePath 语义做词法归一——卷根不可被 `..`
        // 穿越，反斜杠转正斜杠；`C:/../bar` → `C:/bar`。
        if let Some((ptype, root, rest)) =
            tcl_zipfs_volume_root(path).or_else(|| Some(tcl_win_root(path)))
        {
            if ptype == TclPathType::Absolute {
                let mut comps: Vec<&str> = Vec::new();
                for c in path[rest.min(path.len())..].split(['/', '\\']) {
                    match c {
                        "" | "." => {}
                        ".." => {
                            comps.pop();
                        }
                        other => comps.push(other),
                    }
                }
                let tail = comps.join("/");
                let mut out = root;
                if !tail.is_empty() {
                    if !out.ends_with('/') {
                        out.push('/');
                    }
                    out.push_str(&tail);
                }
                // C:/ drive root 保持尾斜杠（root 已带）；UNC 根不带。
                return out;
            }
        }
    }
    let cwd = interp.host.host_fs.pwd();
    let raw = if path.starts_with('/') || cwd.is_empty() {
        path.to_string()
    } else {
        format!("{}/{}", cwd.trim_end_matches('/'), path)
    };
    let mut norm = raw.clone();
    if !norm.starts_with("//") {
        for _ in 0..16 {
            let Some(resolved) = resolve_links_once(interp.host.host_fs.as_ref(), &norm) else {
                break;
            };
            norm = resolved;
        }
    }
    file_normalize(&cwd, &norm)
        .map(|v| v.as_str().to_string())
        .unwrap_or(norm)
}

#[cfg(feature = "file")]
pub fn cmd_file(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(Error::wrong_args_with_usage(
            "file",
            2,
            args.len(),
            "subcommand ?arg ...?",
        ));
    }

    let subcmd = args[1].as_str();

    // 9.1 ensemble 语义：exact 命中优先，否则**唯一前缀缩写**（`file
    // isdir` → isdirectory——tcltest.tcl 等真实库脚本依赖缩写形；oracle
    // 坏词消息同形 `unknown or ambiguous subcommand ...`）。
    const FILE_SUBCMDS: &[&str] = &[
        "atime",
        "attributes",
        "channels",
        "copy",
        "delete",
        "dirname",
        "executable",
        "exists",
        "extension",
        "home",
        "isdirectory",
        "isfile",
        "join",
        "link",
        "lstat",
        "mkdir",
        "mtime",
        "nativename",
        "normalize",
        "owned",
        "pathtype",
        "readable",
        "readlink",
        "rename",
        "rootname",
        "separator",
        "size",
        "split",
        "stat",
        "system",
        "tail",
        "tempdir",
        "tempfile",
        "tildeexpand",
        "type",
        "volumes",
        "writable",
    ];
    let subcmd_expanded: String;
    let subcmd: &str = if FILE_SUBCMDS.contains(&subcmd) {
        subcmd
    } else {
        let hits: Vec<&str> = FILE_SUBCMDS
            .iter()
            .filter(|s| s.starts_with(subcmd))
            .copied()
            .collect();
        match hits.as_slice() {
            [one] => {
                subcmd_expanded = (*one).to_string();
                &subcmd_expanded
            }
            _ => {
                let mut names = FILE_SUBCMDS.to_vec();
                names.sort_unstable();
                let last = names.pop().unwrap_or_default();
                return Err(Error::runtime(
                    format!(
                        "unknown or ambiguous subcommand \"{subcmd}\": must be {}",
                        format!("{}, or {}", names.join(", "), last)
                    ),
                    crate::error::ErrorCode::InvalidOp,
                ));
            }
        }
    };

    let path_win = interp.virtual_platform_windows;

    // N1（safe-15.1/16.1 钉形 2026-12-14，tclCmdAH.c tclFileImplMap 的
    // unsafe 旗标位 + tclBasic.c BadEnsembleSubcommand）：safe interp 的
    // file ensemble 对 unsafe 子命令拒呼——**除非** Safe Base 用别名覆写
    // 了该可见键（safe.tcl InterpInit 的 ::tcl::file::dirname/tail/
    // rootname/extension → AliasFileSubcommand；oracle 的 ensemble 表经
    // 可见键路由，覆写键放行）。make_safe 的 tcl::file::<sub> backstop
    // 键 + 本检查 = 同一机制面。
    if interp.sub.is_safe
        && matches!(
            subcmd,
            "atime"
                | "attributes"
                | "copy"
                | "delete"
                | "dirname"
                | "executable"
                | "exists"
                | "extension"
                | "home"
                | "isdirectory"
                | "isfile"
                | "link"
                | "lstat"
                | "mtime"
                | "mkdir"
                | "nativename"
                | "normalize"
                | "owned"
                | "readable"
                | "readlink"
                | "rename"
                | "rootname"
                | "size"
                | "stat"
                | "tail"
                | "tempdir"
                | "tempfile"
                | "tildeexpand"
                | "type"
                | "volumes"
                | "writable"
        )
    {
        let key = format!("tcl::file::{subcmd}");
        // safe.tcl InterpInit 的覆写键带前导 `::`（::tcl::file::dirname）。
        let overridden = interp.sub.cross_aliases.contains_key(&key)
            || interp.aliases.contains_key(&key)
            || interp.sub.cross_aliases.contains_key(&format!("::{key}"))
            || interp.aliases.contains_key(&format!("::{key}"));
        if !overridden {
            super::list::set_error_code(interp, ec::TCL_SAFE_SUBCOMMAND);
            return Err(Error::runtime(
                format!("not allowed to invoke subcommand {subcmd} of file"),
                crate::error::ErrorCode::Generic,
            ));
        }
    }

    // Subcommands that need no path argument
    match subcmd {
        "tempfile" => return file_tempfile(interp, args),
        // `file tempdir ?template?` — 见 file_tempdir（9.1 源码移植）。
        "tempdir" => return file_tempdir(interp, args),
        // C33（9.1 实测钉形）：`file attributes name ?-option value ...?`、
        // `file tildeexpand path`、`file home ?user?`——各自的 arity 与
        // 用法文本独立于通用路径检查。
        "attributes" => return file_attributes(interp, args),
        "tildeexpand" => {
            if args.len() != 3 {
                return Err(Error::wrong_args_with_usage(
                    "file tildeexpand",
                    3,
                    args.len(),
                    "path",
                ));
            }
            return file_tildeexpand(interp, args[2].as_str());
        }
        "home" => {
            let user = match args.len() {
                2 => None,
                3 => Some(args[2].as_str()),
                _ => {
                    return Err(Error::wrong_args_with_usage(
                        "file home",
                        2,
                        args.len(),
                        "?user?",
                    ))
                }
            };
            return user_home_dir(interp, user).map(|h| Value::from_str(&h));
        }
        // Nothing named is nothing to delete (tclsh: no error).
        "delete" if args.len() == 2 => return Ok(Value::empty()),
        "rename" | "copy" if args.len() == 2 => {
            return Err(Error::wrong_args_with_usage(
                // usage 头：拆分调用名逐字（::tcl::file::<sub> 形）；
                // 顶层 = "file <sub>"。
                if args[0]
                    .as_str()
                    .ends_with(&format!("::{}", args[1].as_str()))
                {
                    args[0].as_str().to_string()
                } else {
                    format!("file {}", args[1].as_str())
                },
                3,
                args.len(),
                "?-option value ...? source ?source ...? target",
            ));
        }
        "volumes" => {
            if args.len() != 2 {
                return Err(Error::wrong_args_with_usage(
                    "file volumes",
                    2,
                    args.len(),
                    "",
                ));
            }
            #[cfg(unix)]
            let vols = {
                let mut vols = vec![Value::from_str("//zipfs:/")];
                vols.push(Value::from_str("/"));
                vols
            };
            #[cfg(not(unix))]
            let vols = vec![Value::from_str("//zipfs:/")];
            return Ok(Value::from_list(&vols));
        }
        _ => {}
    }

    // All other subcommands need at least one path argument
    //
    // per-sub usage（C 各 impl fn 的 WrongNumArgs 逐字——atime/mtime
    // = "name ?time?"（tclCmdAH.c:1170/1252）、tail = "name"
    // （tclFCmd.c:1367）；FileAttr*/Path* 全 "name"（tclCmdAH.c
    // 1410-1786）；stat/lstat = "name ?varName?"（1366/1327）；
    // join = "name ?name ...?"（1938）；未列者走通用近似）+ usage 头
    // = objv 重写形（顶层 "file <sub>"/拆分调用名逐字——oracle
    // objv[0] 嵌调用名）。
    let sub_usage: String = match subcmd {
        "tail" => "name".to_string(),
        "atime" | "mtime" => "name ?time?".to_string(),
        // iocmd-21.18 钉形：channels 的零参形与 usage 文案。
        "channels" => "?pattern?".to_string(),
        // fCmd-28.1/28.2 钉形：link 的 usage 三段形。
        "link" => "?-linktype? linkname ?target?".to_string(),
        // f2/X15 普查（tclCmdAH.c FileAttr*/Path* 单源）：单参面
        // 严格 "name"；stat/lstat "name ?varName?"；join "name ?name ...?"。
        "stat" | "lstat" => "name ?varName?".to_string(),
        "join" => "name ?name ...?".to_string(),
        "dirname" | "executable" | "exists" | "extension" | "isdirectory" | "isfile"
        | "nativename" | "normalize" | "owned" | "pathtype" | "readable" | "readlink"
        | "rootname" | "size" | "split" | "system" | "type" | "writable" => "name".to_string(),
        // separator：usage 带问号（oracle `file separator a b` =
        // should be "file separator ?name?"——2026-12-14 钉形）。
        "separator" => "?name?".to_string(),
        _ => "name ?arg ...?".to_string(),
    };
    // per-sub 严格 arity（oracle ==2/==3 形——f2/X15 普查钉形）：
    // - 单参强制（argc==1）：FileAttr* 判定族 + Path* 词面族
    // - atime/mtime/stat/lstat：1..=2 个路径参（objc 2..3）
    // - join：min 1（无上限）
    let sub_arity: Option<(usize, usize)> = match subcmd {
        "dirname" | "executable" | "exists" | "extension" | "isdirectory" | "isfile"
        | "nativename" | "normalize" | "owned" | "pathtype" | "readable" | "readlink"
        | "rootname" | "size" | "split" | "system" | "tail" | "type" | "writable" => Some((3, 3)),
        "atime" | "mtime" | "stat" | "lstat" => Some((3, 4)),
        // separator：0/1 参合法（oracle `file separator` 与
        // `::tcl::file::separator` 零参均 = "/"）；2+ = wrong # args。
        "separator" => Some((2, 3)),
        _ => None,
    };
    // file mkdir 零路径 = 静默成功（oracle 钉形 2026-12-06：
    // catch {file mkdir} = 0；mkdir 臂的零迭代循环即全语义）。
    let mkdir_zero_ok = subcmd == "mkdir" && args.len() == 2;
    let channels_zero_ok = subcmd == "channels" && args.len() == 2;
    let arity_violated = match sub_arity {
        Some((lo, hi)) => args.len() < lo || args.len() > hi,
        None => args.len() < 3,
    };
    if !mkdir_zero_ok && !channels_zero_ok && arity_violated {
        let head = if args[0].as_str().ends_with(&format!("::{}", subcmd)) {
            args[0].as_str().to_string()
        } else {
            format!("file {}", subcmd)
        };
        return Err(Error::wrong_args_with_usage(
            head,
            3,
            args.len(),
            &sub_usage,
        ));
    }

    // file mkdir 零路径 = 静默成功（oracle 钉形）——mkdir 臂循环
    // 零迭代即全语义，不落单路径快径（args[2] 越界）。
    if subcmd == "mkdir" {
        for j in 2..args.len() {
            let p = args[j].as_str();
            // NUL 名 = C 侧 mkdir 工件 ENOTTY（oracle：can't create
            // directory "di\0r": inappropriate ioctl for device）。
            if path_has_nul(p) {
                return Err(posix_error(
                    interp,
                    format!("can't create directory \"{}\"", p),
                    &std::io::Error::from_raw_os_error(25),
                ));
            }
            // 空路径 = SplitPath 归零（fCmd-4.5 钉形：`file mkdir ""`
            // → can't create directory "": no such file or directory）。
            if p.is_empty() {
                return Err(posix_error(
                    interp,
                    "can't create directory \"\"".to_string(),
                    &std::io::Error::from_raw_os_error(libc_enoent()),
                ));
            }
            if let Some(zp) = zipfs_path_of(interp, p) {
                zipfs_mkdir(interp, p, &zp)?;
                continue;
            }
            interp.host.host_fs.mkdir(p, true).map_err(|e| {
                posix_error(interp, format!("can't create directory \"{}\"", p), &e)
            })?;
        }
        return Ok(Value::empty());
    }

    // channels 零参形已在上方放行——此处其后仍无路径参的形 = channels
    // 本臂直接回（args[2] 的路径取用只在其余子命令）。
    if subcmd == "channels" {
        if args.len() > 3 {
            return Err(Error::wrong_args_with_usage(
                if args[0].as_str().ends_with("::channels") {
                    args[0].as_str().to_string()
                } else {
                    "file channels".to_string()
                },
                3,
                args.len(),
                "?pattern?",
            ));
        }
        return super::chan_io::chan_names(interp, &args[2..]);
    }

    // separator 的 0 参形（oracle `file separator` / `::tcl::file::separator`
    // 均 = "/"）——args[2] 不在席，先于 path 绑定直回。
    if subcmd == "separator" {
        if args.len() >= 3 {
            let p = args[2].as_str();
            if p.is_empty() {
                super::list::set_error_code(interp, ec::TCL_LOOKUP_FILESYSTEM);
                return Err(Error::runtime(
                    "unrecognised path",
                    crate::error::ErrorCode::InvalidOp,
                ));
            }
            return Ok(Value::from_str("/"));
        }
        return Ok(Value::from_str("/"));
    }

    let path = args[2].as_str();
    let sys_enc_path = interp.channels.system_encoding.clone();
    let host_path_owned = path_to_host_enc(path, &sys_enc_path);
    let hpath = host_path_owned.as_str();

    // fs 面命令把 path 实参转成 path 对象（tclPathObj.c
    // SetFsPathFromAny 对位——representation 报 "value is a path"，
    // fileSystem.test 13.x makePathRep 钉形 2026-12-14）。
    args[2].mark_path_rep();
    let zpath = zipfs_path_of(interp, path);

    match subcmd {
        // ── existence / type checks ─────────────────────────────────
        "exists" => {
            if let Some(zp) = &zpath {
                Ok(Value::from_bool(interp.zipfs.exists(zp)))
            } else {
                Ok(Value::from_bool(interp.host.host_fs.exists(hpath)))
            }
        }
        "isfile" => {
            if let Some(zp) = &zpath {
                Ok(Value::from_bool(
                    interp.zipfs.exists(zp) && !interp.zipfs.is_dir(zp),
                ))
            } else {
                Ok(Value::from_bool(interp.host.host_fs.is_file(hpath)))
            }
        }
        "isdirectory" => {
            if let Some(zp) = &zpath {
                Ok(Value::from_bool(interp.zipfs.is_dir(zp)))
            } else {
                Ok(Value::from_bool(interp.host.host_fs.is_dir(hpath)))
            }
        }
        "readable" => {
            if let Some(zp) = &zpath {
                Ok(Value::from_bool(interp.zipfs.exists(zp)))
            } else {
                Ok(Value::from_bool(interp.host.host_fs.readable(hpath)))
            }
        }
        "writable" => {
            if let Some(zp) = &zpath {
                let ok = interp.zipfs.exists(zp) && !interp.zipfs.is_dir(zp);
                Ok(Value::from_bool(ok))
            } else {
                Ok(Value::from_bool(interp.host.host_fs.writable(hpath)))
            }
        }
        "executable" => {
            if zpath.is_some() {
                Ok(Value::from_bool(false))
            } else {
                Ok(Value::from_bool(interp.host.host_fs.executable(hpath)))
            }
        }
        "owned" => {
            if let Some(zp) = &zpath {
                Ok(Value::from_bool(interp.zipfs.stat(zp).is_some()))
            } else {
                let owned = interp
                    .host
                    .host_fs
                    .stat_full(path, true)
                    .map(|st| st.owned)
                    .unwrap_or(false);
                Ok(Value::from_bool(owned))
            }
        }
        "type" => {
            if let Some(zp) = &zpath {
                let st = interp
                    .zipfs
                    .stat(zp)
                    .ok_or_else(|| zipfs_enoent(interp, format!("could not read \"{}\"", path)))?;
                return Ok(Value::from_str(if st.is_dir {
                    "directory"
                } else {
                    "file"
                }));
            }
            if path_has_nul(path) {
                return Err(nul_efault(interp, format!("could not read \"{}\"", path)));
            }
            let st = interp
                .host
                .host_fs
                .stat_full(hpath, false)
                .map_err(|e| posix_error(interp, format!("could not read \"{}\"", path), &e))?;
            Ok(Value::from_str(glob_type_name_of(&st)))
        }

        // ── path manipulation ───────────────────────────────────────
        "extension" | "ext" => match tcl_extension_offset(path, path_win) {
            Some(i) => Ok(Value::from_str(&path[i..])),
            None => Ok(Value::empty()),
        },
        "tail" => Ok(Value::from_str(&tcl_file_tail(path, path_win))),
        "dirname" | "dir" => Ok(Value::from_str(&tcl_file_dirname(path, path_win))),
        "rootname" => {
            let cut = tcl_extension_offset(path, path_win).unwrap_or(path.len());
            Ok(Value::from_str(&path[..cut]))
        }
        "split" => {
            let parts: Vec<Value> = tcl_split_path(path, path_win)
                .into_iter()
                .map(|c| Value::from_str(&c))
                .collect();
            Ok(Value::from_list(&parts))
        }
        "join" => {
            // TclJoinPath: 先保留首词 path 的 norm 形（
            // filesystem-1.52 `set x ///foo; file normalize $x; file join
            // $x bar` = /foo/bar 钉形），再走 TclpGetNativePathType /
            // TclpNativeJoinPath 语义。
            let mut parts: Vec<String> = Vec::with_capacity(args.len() - 2);
            for (ai, a) in args[2..].iter().enumerate() {
                let w = if ai == 0 {
                    a.path_norm().unwrap_or_else(|| a.as_str().to_string())
                } else {
                    a.as_str().to_string()
                };
                parts.push(w);
            }
            Ok(Value::from_str(&tcl_join_path(&parts, path_win)))
        }
        "nativename" => {
            if path_win {
                Ok(Value::from_str(&path.replace('/', "\\")))
            } else {
                Ok(Value::from_str(path))
            }
        }
        "pathtype" => {
            let (pt, _, _) = tcl_path_type_root(path, path_win);
            Ok(Value::from_str(match pt {
                TclPathType::Absolute => "absolute",
                TclPathType::VolumeRelative => "volumerelative",
                TclPathType::Relative => "relative",
            }))
        }
        "separator" => {
            // oracle 双形不对称（同上方 sep 臂注）：family 零参 = "/"，
            // split 形零参 = wrong # args（头逐字跟随调用名——f2_x15
            // 钉形）；空名 = `unrecognised path` + TCL LOOKUP
            // FILESYSTEM {}（filesystem-6.27 oracle 钉形）；其余恒 "/"。
            let split_form = args[0].as_str().contains("::");
            if args.len() > 3 || (split_form && args.len() < 3) {
                return Err(Error::wrong_args_with_usage(
                    args[0].as_str(),
                    3,
                    args.len(),
                    "?name?",
                ));
            }
            let p = if args.len() > 2 {
                args[2].as_str()
            } else {
                "x"
            };
            if p.is_empty() {
                super::list::set_error_code(interp, ec::TCL_LOOKUP_FILESYSTEM);
                return Err(Error::runtime(
                    "unrecognised path",
                    crate::error::ErrorCode::InvalidOp,
                ));
            }
            Ok(Value::from_str("/"))
        }
        "system" => {
            if path.is_empty() {
                super::list::set_error_code(interp, ec::TCL_LOOKUP_FILESYSTEM);
                return Err(Error::runtime(
                    "unrecognised path",
                    crate::error::ErrorCode::InvalidOp,
                ));
            }
            if zpath.is_some() {
                Ok(Value::from_str("zipfs zip"))
            } else {
                Ok(Value::from_str("native"))
            }
        }
        "normalize" => {
            // 链接解析归一（tclPathObj.c TclGetNormalizedPath 对位，
            // filesystem-1.x link normalisation oracle 钉形 2026-12-14）：
            // 串归一后逐分量走盘，已有符号链接分量读链拼接余部再归一，
            // 至不动点（上限防链环）。对实参对象置 path 表示 + norm 形
            // （可见 string 不变；`file join $x` 用 norm——1.52 钉形）。
            // 空路径 = 空结果（oracle `file normalize ""` = "";早于
            // cwd 拼接——filesystem-6.20/8.3 钉形：字面 "" 值被 norm
            // 污染会随 interned 空串渗入 `file join` 头词）。
            if path.is_empty() {
                return Ok(Value::empty());
            }
            if let Some(zp) = zipfs_path_of(interp, path) {
                args[2].mark_path_with_norm(&zp);
                return Ok(Value::from_str(&zp));
            }
            let coarse = normalize_file_path(interp, path);
            // Preserve the normalize arm's error surface for malformed
            // paths while sharing the link-following core with zipfs.
            let cwd = interp.host.host_fs.pwd();
            let norm = coarse;
            if !path.starts_with('/') && !cwd.is_empty() {
                // coarse already normalized; call file_normalize only for
                // error propagation parity (same input)
                let _ = file_normalize(&cwd, &norm)?;
            }
            let _ = cwd;
            args[2].mark_path_with_norm(&norm);
            Ok(Value::from_str(&norm))
        }

        // ── metadata ────────────────────────────────────────────────
        "size" => {
            if path_has_nul(path) {
                return Err(nul_efault(interp, format!("could not read \"{}\"", path)));
            }
            if let Some(zp) = &zpath {
                let st = interp
                    .zipfs
                    .stat(zp)
                    .ok_or_else(|| zipfs_enoent(interp, format!("could not read \"{}\"", path)))?;
                let n = if st.is_dir { 0 } else { st.size.max(0) };
                return Ok(Value::from_int(n));
            }
            let n = interp
                .host
                .host_fs
                .size(hpath)
                .map_err(|e| posix_error(interp, format!("could not read \"{}\"", path), &e))?;
            Ok(Value::from_int(n as i64))
        }
        "atime" => {
            if args.len() > 4 {
                return Err(Error::wrong_args_with_usage(
                    "file atime",
                    4,
                    args.len(),
                    "name ?time?",
                ));
            }
            if path_has_nul(path) {
                return Err(nul_efault(interp, format!("could not read \"{}\"", path)));
            }
            if let Some(zp) = &zpath {
                let st = interp
                    .zipfs
                    .stat(zp)
                    .ok_or_else(|| zipfs_enoent(interp, format!("could not read \"{}\"", path)))?;
                if args.len() == 4 {
                    let secs = match args[3].as_int() {
                        Some(v) => v,
                        None => {
                            super::list::set_error_code(interp, ec::TCL_VALUE_NUMBER);
                            return Err(Error::runtime(
                                format!("expected integer but got \"{}\"", args[3].as_str()),
                                crate::error::ErrorCode::Generic,
                            ));
                        }
                    };
                    let _ = secs;
                    return Err(zipfs_unsupported_op(
                        interp,
                        format!("could not set \"{}\"", path),
                    ));
                }
                return Ok(Value::from_int(st.mtime));
            }
            if args.len() == 4 {
                if let Err(e) = interp.host.host_fs.stat_full(path, true) {
                    return Err(posix_error(
                        interp,
                        format!("could not read \"{}\"", path),
                        &e,
                    ));
                }
                let secs = match args[3].as_int() {
                    Some(v) => v,
                    None => {
                        super::list::set_error_code(interp, ec::TCL_VALUE_NUMBER);
                        return Err(Error::runtime(
                            format!("expected integer but got \"{}\"", args[3].as_str()),
                            crate::error::ErrorCode::Generic,
                        ));
                    }
                };
                interp
                    .host
                    .host_fs
                    .set_times(path, Some(secs), None)
                    .map_err(|e| posix_error(interp, format!("could not set \"{}\"", path), &e))?;
                return Ok(Value::from_int(secs));
            }
            let secs = interp
                .host
                .host_fs
                .atime(path)
                .map_err(|e| posix_error(interp, format!("could not read \"{}\"", path), &e))?;
            Ok(Value::from_int(secs as i64))
        }
        "mtime" => {
            if args.len() > 4 {
                return Err(Error::wrong_args_with_usage(
                    "file mtime",
                    4,
                    args.len(),
                    "name ?time?",
                ));
            }
            if path_has_nul(path) {
                return Err(nul_efault(interp, format!("could not read \"{}\"", path)));
            }
            if let Some(zp) = &zpath {
                let st = interp
                    .zipfs
                    .stat(zp)
                    .ok_or_else(|| zipfs_enoent(interp, format!("could not read \"{}\"", path)))?;
                if args.len() == 4 {
                    let secs = match args[3].as_int() {
                        Some(v) => v,
                        None => {
                            super::list::set_error_code(interp, ec::TCL_VALUE_NUMBER);
                            return Err(Error::runtime(
                                format!("expected integer but got \"{}\"", args[3].as_str()),
                                crate::error::ErrorCode::Generic,
                            ));
                        }
                    };
                    let _ = secs;
                    return Err(zipfs_unsupported_op(
                        interp,
                        format!("could not set \"{}\"", path),
                    ));
                }
                return Ok(Value::from_int(st.mtime));
            }
            if args.len() == 4 {
                if let Err(e) = interp.host.host_fs.stat_full(path, true) {
                    return Err(posix_error(
                        interp,
                        format!("could not read \"{}\"", path),
                        &e,
                    ));
                }
                let secs = match args[3].as_int() {
                    Some(v) => v,
                    None => {
                        super::list::set_error_code(interp, ec::TCL_VALUE_NUMBER);
                        return Err(Error::runtime(
                            format!("expected integer but got \"{}\"", args[3].as_str()),
                            crate::error::ErrorCode::Generic,
                        ));
                    }
                };
                interp
                    .host
                    .host_fs
                    .set_times(path, None, Some(secs))
                    .map_err(|e| posix_error(interp, format!("could not set \"{}\"", path), &e))?;
                return Ok(Value::from_int(secs));
            }
            let secs = interp
                .host
                .host_fs
                .mtime(path)
                .map_err(|e| posix_error(interp, format!("could not read \"{}\"", path), &e))?;
            Ok(Value::from_int(secs as i64))
        }
        "stat" | "lstat" => {
            if path_has_nul(path) {
                return Err(nul_efault(interp, format!("could not read \"{}\"", path)));
            }
            if let Some(zp) = &zpath {
                let zs = interp
                    .zipfs
                    .stat(zp)
                    .ok_or_else(|| zipfs_enoent(interp, format!("could not read \"{}\"", path)))?;
                let mode: i64 = if zs.is_dir { 0o040555 } else { 0o100555 };
                let ftype = if zs.is_dir { "directory" } else { "file" };
                let size = if zs.is_dir { 0 } else { zs.size.max(0) };
                let kv: Vec<Value> = vec![
                    ("dev", Value::from_int(0)),
                    ("ino", Value::from_int(0)),
                    ("nlink", Value::from_int(0)),
                    ("uid", Value::from_int(0)),
                    ("gid", Value::from_int(0)),
                    ("size", Value::from_int(size)),
                    ("blocks", Value::from_int(0)),
                    ("blksize", Value::from_int(0)),
                    ("atime", Value::from_int(zs.mtime)),
                    ("mtime", Value::from_int(zs.mtime)),
                    ("ctime", Value::from_int(zs.mtime)),
                    ("mode", Value::from_int(mode)),
                    ("type", Value::from_str(ftype)),
                ]
                .into_iter()
                .flat_map(|(k, v)| [Value::from_str(k), v])
                .collect();
                if args.len() == 3 {
                    return Ok(Value::from_list(&kv));
                }
                let var_name = args[3].as_str();
                interp.set_var(&format!("{}(dev)", var_name), Value::from_int(0))?;
                interp.set_var(&format!("{}(ino)", var_name), Value::from_int(0))?;
                interp.set_var(&format!("{}(nlink)", var_name), Value::from_int(0))?;
                interp.set_var(&format!("{}(uid)", var_name), Value::from_int(0))?;
                interp.set_var(&format!("{}(gid)", var_name), Value::from_int(0))?;
                interp.set_var(&format!("{}(size)", var_name), Value::from_int(size))?;
                interp.set_var(&format!("{}(atime)", var_name), Value::from_int(zs.mtime))?;
                interp.set_var(&format!("{}(mtime)", var_name), Value::from_int(zs.mtime))?;
                interp.set_var(&format!("{}(ctime)", var_name), Value::from_int(zs.mtime))?;
                interp.set_var(&format!("{}(mode)", var_name), Value::from_int(mode))?;
                interp.set_var(&format!("{}(type)", var_name), Value::from_str(ftype))?;
                interp.set_var(&format!("{}(blksize)", var_name), Value::from_int(0))?;
                interp.set_var(&format!("{}(blocks)", var_name), Value::from_int(0))?;
                return Ok(Value::empty());
            }
            let s = interp
                .host
                .host_fs
                .stat_full(hpath, subcmd != "lstat")
                .map_err(|e| posix_error(interp, format!("could not read \"{}\"", path), &e))?;
            let ftype = if s.is_link {
                "link"
            } else if s.is_dir {
                "directory"
            } else {
                "file"
            };
            let kv: Vec<Value> = vec![
                ("dev", Value::from_int(s.dev)),
                ("ino", Value::from_int(s.ino)),
                ("nlink", Value::from_int(s.nlink)),
                ("uid", Value::from_int(s.uid)),
                ("gid", Value::from_int(s.gid)),
                ("size", Value::from_int(s.size)),
                ("blocks", Value::from_int(s.blocks)),
                ("blksize", Value::from_int(s.blksize)),
                ("atime", Value::from_int(s.atime)),
                ("mtime", Value::from_int(s.mtime)),
                ("ctime", Value::from_int(s.ctime)),
                ("mode", Value::from_int(s.mode)),
                ("type", Value::from_str(ftype)),
            ]
            .into_iter()
            .flat_map(|(k, v)| [Value::from_str(k), v])
            .collect();
            if args.len() == 3 {
                // oracle StoreStatData(interp, NULL, ...)：结果 = 列表。
                return Ok(Value::from_list(&kv));
            }
            let var_name = args[3].as_str();
            // Tcl StoreStatData creation order starts at dev.
            interp.set_var(&format!("{}(dev)", var_name), Value::from_int(s.dev))?;
            interp.set_var(&format!("{}(ino)", var_name), Value::from_int(s.ino))?;
            interp.set_var(&format!("{}(nlink)", var_name), Value::from_int(s.nlink))?;
            interp.set_var(&format!("{}(uid)", var_name), Value::from_int(s.uid))?;
            interp.set_var(&format!("{}(gid)", var_name), Value::from_int(s.gid))?;
            interp.set_var(&format!("{}(size)", var_name), Value::from_int(s.size))?;
            interp.set_var(&format!("{}(atime)", var_name), Value::from_int(s.atime))?;
            interp.set_var(&format!("{}(mtime)", var_name), Value::from_int(s.mtime))?;
            interp.set_var(&format!("{}(ctime)", var_name), Value::from_int(s.ctime))?;
            interp.set_var(&format!("{}(mode)", var_name), Value::from_int(s.mode))?;
            interp.set_var(&format!("{}(type)", var_name), Value::from_str(ftype))?;
            interp.set_var(
                &format!("{}(blksize)", var_name),
                Value::from_int(s.blksize),
            )?;
            interp.set_var(&format!("{}(blocks)", var_name), Value::from_int(s.blocks))?;
            Ok(Value::empty())
        }
        "readlink" => {
            if zpath.is_some() {
                return Err(zipfs_unsupported_op(
                    interp,
                    format!("could not read link \"{}\"", path),
                ));
            }
            // tclsh 原文形状：could not read link "x": <strerror 小写>。
            let target = interp.host.host_fs.read_link(hpath).map_err(|e| {
                let text = super::io::io_error_text(&e, "invalid argument");
                if let Some(code) = e.raw_os_error() {
                    super::list::set_error_code(interp, &ec::posix_errno(code));
                }
                Error::runtime(
                    format!("could not read link \"{}\": {}", path, text),
                    crate::error::ErrorCode::Io,
                )
            })?;
            Ok(Value::from_str(&target))
        }

        // ── file operations ─────────────────────────────────────────
        "delete" => {
            // file delete ?-force? ?--? path ...
            let mut force = false;
            let mut start = 2;
            let options: Vec<String> = ["-force", "--"].iter().map(|o| o.to_string()).collect();
            while start < args.len() {
                let word = args[start].as_str();
                if !word.starts_with('-') {
                    break;
                }
                match super::misc::index_in_table(word, &options, "option", false) {
                    Ok(0) => {
                        force = true;
                        start += 1;
                    }
                    Ok(_) => {
                        start += 1;
                        break;
                    }
                    Err((e, code)) => {
                        super::list::set_error_code(interp, &code);
                        return Err(e);
                    }
                }
            }
            for j in start..args.len() {
                let p = args[j].as_str();
                let hp_owned = path_to_host_enc(p, &sys_enc_path);
                let p_host = hp_owned.as_str();
                // NUL 名 = C 侧 unlink 工件 EFAULT（先于存在检查——oracle
                // `file delete di\0r` = `error deleting ... bad address`）。
                if path_has_nul(p) {
                    return Err(nul_efault(interp, format!("error deleting \"{}\"", p)));
                }
                if let Some(zp) = zipfs_path_of(interp, p) {
                    if !interp.zipfs.exists(&zp) {
                        continue;
                    }
                    if interp.zipfs.is_dir(&zp) {
                        return Err(zipfs_unsupported_op(
                            interp,
                            "error deleting unknown file".to_string(),
                        ));
                    }
                    return Err(zipfs_unsupported_op(
                        interp,
                        format!("error deleting \"{}\"", zp),
                    ));
                }
                // tclsh: a path that does not exist is no error.
                if interp.host.host_fs.stat_full(p_host, false).is_err() {
                    continue;
                }
                // Without -force a directory keeps its contents: a
                // non-empty one is an error, nothing in it is touched.
                // (The whole tree used to be removed.)
                let is_link = interp.host.host_fs.read_link(p_host).is_ok();
                if !force
                    && !is_link
                    && interp.host.host_fs.is_dir(p_host)
                    && !interp
                        .host
                        .host_fs
                        .list_dir(p_host)
                        .unwrap_or_default()
                        .is_empty()
                {
                    super::list::set_error_code(interp, ec::POSIX_EEXIST_FILE_EXISTS);
                    return Err(Error::runtime(
                        format!("error deleting \"{}\": directory not empty", p),
                        crate::error::ErrorCode::Generic,
                    ));
                }
                if force && !is_link && interp.host.host_fs.is_dir(p_host) {
                    force_make_tree_writable(interp.host.host_fs.as_ref(), p);
                }
                interp
                    .host
                    .host_fs
                    .delete(p_host)
                    .map_err(|e| posix_error(interp, format!("error deleting \"{}\"", p), &e))?;
            }
            Ok(Value::empty())
        }
        "mkdir" => {
            for j in 2..args.len() {
                let p = args[j].as_str();
                // NUL 名 = C 侧 mkdir 工件 ENOTTY（oracle：can't create
                // directory "di\0r": inappropriate ioctl for device）。
                if path_has_nul(p) {
                    return Err(posix_error(
                        interp,
                        format!("can't create directory \"{}\"", p),
                        &std::io::Error::from_raw_os_error(25),
                    ));
                }
                // 空路径 = SplitPath 归零（fCmd-4.5 钉形：`file mkdir
                // ""` → can't create directory "": no such file or
                // directory——host mkdir("") 的 POSIX ENOENT）。
                if p.is_empty() {
                    return Err(posix_error(
                        interp,
                        "can't create directory \"\"".to_string(),
                        &std::io::Error::from_raw_os_error(libc_enoent()),
                    ));
                }
                interp.host.host_fs.mkdir(p, true).map_err(|e| {
                    posix_error(interp, format!("can't create directory \"{}\"", p), &e)
                })?;
            }
            Ok(Value::empty())
        }
        "rename" => {
            // file rename ?-force? ?--? source ?source ...? target
            //（tclFCmd.c TclFileRenameCmd：多源时目标必须为已存在的
            // 目录——`error renaming: target "X" is not a directory`；
            // 单源时目标为已存在目录 = 源以自身尾名移入——oracle 实测
            // 钉形 2026-12-10）。
            let (force, start) = file_force_options(interp, args)?;
            // 选项吞尽后无源（`file rename -force`）：usize 下溢防线
            //（oracle = wrong # args；delete 同形 = 空操作成功，无此算式）。
            let nsources = args.len().saturating_sub(start + 1);
            if nsources < 1 {
                return Err(Error::wrong_args_with_usage(
                    "file rename",
                    3,
                    args.len(),
                    "?-option value ...? source ?source ...? target",
                ));
            }
            let given = args[args.len() - 1].as_str();
            let multi = nsources > 1;
            let target_is_dir = interp.host.host_fs.is_dir(given);
            if multi && !target_is_dir {
                return Err(super::list::tcl_err(format!(
                    "error renaming: target \"{}\" is not a directory",
                    given
                )));
            }
            // 逐源（单源 = 同一循环体；目录目标解析 dst = dir/tail——
            // tclFCmd.c CopyRenameOneFile）。
            for src_i in start..start + nsources {
                let src = args[src_i].as_str();
                let dst = if target_is_dir {
                    join_into_dir(given, src)
                } else {
                    given.to_string()
                };
                if zipfs_path_of(interp, src).is_some() || zipfs_path_of(interp, &dst).is_some() {
                    return Err(zipfs_unsupported_op(
                        interp,
                        format!("error renaming \"{}\" to \"{}\"", src, dst),
                    ));
                }
                // NUL 名 = C 侧 rename 工件 EFAULT：源 NUL 报源单独形
                //（`error renaming "a\0": bad address`）；目标 NUL 报
                // src→dst 对形（`error renaming "exist1" to "d\0st"`）
                // ——**源存在性先裁**（oracle `rename a a\0`（a 缺席）=
                // ENOENT 非 EFAULT）。
                if path_has_nul(src) {
                    return Err(nul_efault(interp, format!("error renaming \"{}\"", src)));
                }
                // tclsh names the source alone when the file is not there.
                if let Err(e) = interp.host.host_fs.stat_full(src, false) {
                    return Err(posix_error(
                        interp,
                        format!("error renaming \"{}\"", src),
                        &e,
                    ));
                }
                if path_has_nul(&dst) {
                    return Err(nul_efault(
                        interp,
                        format!("error renaming \"{}\" to \"{}\"", src, dst),
                    ));
                }
                if !force && interp.host.host_fs.exists(&dst) {
                    super::list::set_error_code(interp, ec::POSIX_EEXIST_FILE_EXISTS);
                    return Err(Error::runtime(
                        format!("error renaming \"{}\" to \"{}\": file exists", src, dst),
                        crate::error::ErrorCode::Generic,
                    ));
                }
                // -force 的类型不兼容守卫（tclFCmd.c CopyRenameOneFile）：
                // 目录不得覆盖文件、文件不得覆盖目录——在 rename 前报
                // 结构化文案（fCmd-6.13/6.14/9.15/9.16）。
                if force && interp.host.host_fs.exists(&dst) {
                    let src_is_dir = interp.host.host_fs.is_dir(src);
                    let dst_is_dir = interp.host.host_fs.is_dir(&dst);
                    if src_is_dir && !dst_is_dir {
                        return Err(Error::runtime(
                            format!(
                                "can't overwrite file \"{}\" with directory \"{}\"",
                                dst, src
                            ),
                            crate::error::ErrorCode::Generic,
                        ));
                    }
                    if !src_is_dir && dst_is_dir {
                        return Err(Error::runtime(
                            format!(
                                "can't overwrite directory \"{}\" with file \"{}\"",
                                dst, src
                            ),
                            crate::error::ErrorCode::Generic,
                        ));
                    }
                }
                let rn = interp.host.host_fs.rename(src, &dst);
                if let Err(e) = rn {
                    // 跨设备（fCmd-12.9/12.10 钉形——tclFCmd.c
                    // TclFileRenameCmd 的 EXDEV → copy+delete 回退；
                    // 文件=逐字节拷、目录=递归深拷后删源）。
                    if e.raw_os_error() == Some(libc_exdev()) {
                        if interp.host.host_fs.is_dir(src) {
                            copy_dir_recursive(interp, src, &dst).map_err(|(errfile, e2)| {
                                copy_rename_error(interp, "renaming", src, &dst, &errfile, &e2)
                            })?;
                        } else {
                            interp.host.host_fs.copy(src, &dst).map_err(|e2| {
                                copy_rename_error(interp, "renaming", src, &dst, &dst, &e2)
                            })?;
                        }
                        interp.host.host_fs.delete(src).map_err(|e2| {
                            posix_error(interp, format!("error deleting \"{}\"", src), &e2)
                        })?;
                    } else if e.raw_os_error() == Some(22) {
                        // tclFCmd.c CopyRenameOneFile：rename EINVAL =
                        // 目录移入自身/卷边界（fCmd-9.14.3 钉形；EC NONE）。
                        return Err(Error::runtime(
                            format!(
                                "error renaming \"{}\" to \"{}\": trying to rename a volume or move a directory into itself",
                                src, dst
                            ),
                            crate::error::ErrorCode::Generic,
                        ));
                    } else {
                        return Err(posix_error(
                            interp,
                            format!("error renaming \"{}\" to \"{}\"", src, dst),
                            &e,
                        ));
                    }
                }
            }
            Ok(Value::empty())
        }
        "copy" => {
            // file copy ?-force? ?--? source ?source ...? target
            //（tclFCmd.c TclFileCopyCmd：与 rename 同律——多源目标必须
            // 为已存在目录；单源目录目标 = 源以尾名拷入——oracle 实测
            // 钉形 2026-12-10）。
            let (force, start) = file_force_options(interp, args)?;
            // 选项吞尽后无源（`file rename -force`）：usize 下溢防线
            //（oracle = wrong # args；delete 同形 = 空操作成功，无此算式）。
            let nsources = args.len().saturating_sub(start + 1);
            if nsources < 1 {
                return Err(Error::wrong_args_with_usage(
                    "file copy",
                    3,
                    args.len(),
                    "?-option value ...? source ?source ...? target",
                ));
            }
            let given = args[args.len() - 1].as_str();
            let multi = nsources > 1;
            let given_zip = zipfs_path_of(interp, given);
            let target_is_dir = if let Some(gz) = &given_zip {
                interp.zipfs.is_dir(gz)
            } else {
                interp.host.host_fs.is_dir(given)
            };
            if multi && !target_is_dir {
                return Err(super::list::tcl_err(format!(
                    "error copying: target \"{}\" is not a directory",
                    given
                )));
            }
            for src_i in start..start + nsources {
                let src = args[src_i].as_str();
                let dst = if target_is_dir {
                    join_into_dir(given, src)
                } else {
                    given.to_string()
                };
                let src_zip = zipfs_path_of(interp, src);
                let dst_zip = zipfs_path_of(interp, &dst);
                if src_zip.is_some() || dst_zip.is_some() {
                    zipfs_copy_into(
                        interp,
                        force,
                        src,
                        src_zip.as_deref(),
                        &dst,
                        dst_zip.as_deref(),
                    )?;
                    continue;
                }
                // NUL 名 = C 侧 copy 工件 EFAULT（源/目标两形，rename 同律
                // ——oracle `error copying "a\0": bad address` /
                // `error copying "exist1" to "d\0st"`）。
                if path_has_nul(src) {
                    return Err(nul_efault(interp, format!("error copying \"{}\"", src)));
                }
                if path_has_nul(&dst) {
                    return Err(nul_efault(
                        interp,
                        format!("error copying \"{}\" to \"{}\"", src, dst),
                    ));
                }
                let src_stat = match interp.host.host_fs.stat_full(src, false) {
                    Ok(st) => st,
                    Err(e) => {
                        return Err(posix_error(
                            interp,
                            format!("error copying \"{}\"", src),
                            &e,
                        ));
                    }
                };
                #[cfg(not(unix))]
                let _ = &src_stat;
                // 符号链接按链接本体复制（tclFCmd.c：不跟随——fCmd-21.7.2/
                // 21.8.2 的 dangling/type 钉形）。
                if let Ok(link_target) = interp.host.host_fs.read_link(src) {
                    if force && interp.host.host_fs.exists(&dst) {
                        let _ = interp.host.host_fs.delete(&dst);
                    }
                    copy_one_symlink(interp.host.host_fs.as_ref(), &link_target, &dst)
                        .map_err(|e| copy_rename_error(interp, "copying", src, &dst, &dst, &e))?;
                    continue;
                }
                // FIFO 等特殊文件按类型重建（TclpCopyFile），绝不 open 读。
                #[cfg(unix)]
                if src_stat.mode & 0o170000 == 0o010000 {
                    copy_fifo(interp.host.host_fs.as_ref(), src_stat.mode as u32, &dst)
                        .map_err(|e| copy_rename_error(interp, "copying", src, &dst, &dst, &e))?;
                    continue;
                }
                if !force && interp.host.host_fs.exists(&dst) {
                    super::list::set_error_code(interp, ec::POSIX_EEXIST_FILE_EXISTS);
                    return Err(Error::runtime(
                        // tclsh 消息形状（D-33）：error copying "src" to
                        // "dst": file exists。
                        format!("error copying \"{}\" to \"{}\": file exists", src, dst),
                        crate::error::ErrorCode::Generic,
                    ));
                }
                // -force 类型不兼容守卫（同 rename；fCmd-10.9/10.10）。
                if force && interp.host.host_fs.exists(&dst) {
                    let src_is_dir = interp.host.host_fs.is_dir(src);
                    let dst_is_dir = interp.host.host_fs.is_dir(&dst);
                    if src_is_dir && !dst_is_dir {
                        return Err(Error::runtime(
                            format!(
                                "can't overwrite file \"{}\" with directory \"{}\"",
                                dst, src
                            ),
                            crate::error::ErrorCode::Generic,
                        ));
                    }
                    if !src_is_dir && dst_is_dir {
                        return Err(Error::runtime(
                            format!(
                                "can't overwrite directory \"{}\" with file \"{}\"",
                                dst, src
                            ),
                            crate::error::ErrorCode::Generic,
                        ));
                    }
                }
                // 目录源 = 递归深拷贝（tclFCmd.c CopyDirectory；目录
                // 尾名解出的 dst 已含 dir/tail 形）。
                if interp.host.host_fs.is_dir(src) {
                    copy_dir_recursive(interp, src, &dst).map_err(|(errfile, e)| {
                        copy_rename_error(interp, "copying", src, &dst, &errfile, &e)
                    })?;
                    continue;
                }
                interp.host.host_fs.copy(src, &dst).map_err(|e| {
                    posix_error(
                        interp,
                        format!("error copying \"{}\" to \"{}\"", src, &dst),
                        &e,
                    )
                })?;
            }
            Ok(Value::empty())
        }
        "link" => {
            // file link ?-linktype? linkname ?target?（tclFCmd.c
            // TclFileLinkCmd + tclUnixFCmd.c CreateLinks：objc 1/2/3 形；
            // objc=3 的首词必为 -symbolic|-hard（GetIndexFromObj 前缀
            // 匹配）；objc=2 = 双动作（先 hard 后 symbolic——文件落
            // hard、目录落 symbolic）；相对 target 以 **linkname 的
            // 目录** 解析（fCmd-28.20/21/22 钉形）；成功返回 target
            // 原词；错误三面：already exists / target doesn't exist /
            // 内层 posix 原文（fCmd-28.5/10/10.1 钉形）。
            let objc = args.len() - 2;
            if !(1..=3).contains(&objc) {
                return Err(Error::wrong_args_with_usage(
                    "file link",
                    2,
                    args.len(),
                    "?-linktype? linkname ?target?",
                ));
            }
            // 选项解析（objc=3：首词为选项；前缀唯一匹配）。
            let mut kind_sym = false;
            let mut both = false;
            if objc == 3 {
                let optname = args[2].as_str();
                let table = vec!["-symbolic".to_string(), "-hard".to_string()];
                match super::misc::index_in_table(optname, &table, "option", false) {
                    Ok(0) => kind_sym = true,
                    Ok(1) => kind_sym = false,
                    Ok(_) => unreachable!(),
                    Err((e, code)) => {
                        super::list::set_error_code(interp, &code);
                        return Err(e);
                    }
                }
            } else if objc == 2 {
                both = true;
            }
            let linkname = args[args.len() - 2].as_str();
            let target_word = args[args.len() - 1].as_str();
            if objc == 1 {
                if zipfs_path_of(interp, args[2].as_str()).is_some() {
                    return Err(zipfs_unsupported_op(
                        interp,
                        format!("could not read link \"{}\"", args[2].as_str()),
                    ));
                }
            } else if zipfs_path_of(interp, linkname).is_some() {
                return Err(zipfs_unsupported_op(
                    interp,
                    format!(
                        "could not create new link \"{}\" pointing to \"{}\"",
                        linkname, target_word
                    ),
                ));
            }
            if objc == 1 {
                // 查询形：链接内容（readlink）——linkname = args[2]。
                let qname = args[2].as_str();
                #[cfg(unix)]
                {
                    let got = interp.host.host_fs.read_link(qname).map_err(|e| {
                        posix_error(interp, format!("could not read link \"{}\"", qname), &e)
                    })?;
                    return Ok(Value::from_str(&got));
                }
                #[cfg(windows)]
                {
                    return Ok(Value::from_str(qname));
                }
                #[cfg(not(any(unix, windows)))]
                let _ = qname;
            }
            // 创建形（tclUnixFile.c TclpObjLink:944-985 + tclFCmd.c
            // TclFileLinkCmd:1266-1299）：先校验目标存在（相对 symbolic
            // 或双动作以 linkname 父目录解析；显式 -hard 或绝对路径直
            // 查），缺目标/缺 linkname 父目录统一走 ENOENT 分类（父目录
            // 缺失 → POSIX ENOENT，否则 → target doesn't exist），之后才
            // 落 EEXIST（that path already exists）。
            let new_name = linkname;
            let hard_only = !kind_sym && !both;
            let resolved = if hard_only || std::path::Path::new(target_word).is_absolute() {
                target_word.to_string()
            } else {
                let dir = std::path::Path::new(new_name)
                    .parent()
                    .map(|p| p.to_path_buf())
                    .unwrap_or_default();
                if dir.as_os_str().is_empty() {
                    target_word.to_string()
                } else {
                    format!("{}/{}", dir.to_string_lossy(), target_word)
                }
            };
            let link_parent = std::path::Path::new(new_name)
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_default();
            let parent_missing = !link_parent.as_os_str().is_empty()
                && !interp.host.host_fs.exists(&link_parent.to_string_lossy());
            if parent_missing {
                return Err(posix_error(
                    interp,
                    format!("could not create new link \"{}\"", new_name),
                    &std::io::Error::from_raw_os_error(libc_enoent()),
                ));
            }
            if !interp.host.host_fs.exists(&resolved) {
                super::list::set_error_code(interp, &ec::posix_errno(libc_enoent()));
                return Err(Error::runtime(
                    format!(
                        "could not create new link \"{}\": target \"{}\" doesn't exist",
                        new_name, target_word
                    ),
                    crate::error::ErrorCode::Generic,
                ));
            }
            if interp.host.host_fs.exists(new_name)
                || interp
                    .host
                    .host_fs
                    .stat_full(new_name, false)
                    .map(|st| st.is_link)
                    .unwrap_or(false)
            {
                return Err(Error::runtime(
                    format!(
                        "could not create new link \"{}\": that path already exists",
                        new_name
                    ),
                    crate::error::ErrorCode::Generic,
                ));
            }
            let try_sym = |i: &mut Interp, nn: &str, t: &str| -> std::result::Result<(), Error> {
                i.host.host_fs.symlink(t, nn).map_err(|e| {
                    posix_error(i, format!("could not create new link \"{}\"", nn), &e)
                })?;
                Ok(())
            };
            let try_hard = |i: &mut Interp, nn: &str, t: &str| -> std::result::Result<(), Error> {
                i.host.host_fs.hard_link(t, nn).map_err(|e| {
                    posix_error(i, format!("could not create new link \"{}\"", nn), &e)
                })
            };
            if kind_sym || both {
                // symlink 存 **target 原词**（oracle readlink 面回原词
                // ——fCmd-28.21/28.9 的 link-rel-val 钉形：`file link
                // d1/l2 d2` 后 readlink = "d2"，非解析绝对/相对形）。
                // 双动作（无 -linktype）= **symbolic 单动作**——
                // tclUnixFile.c TclpObjLink：「Check symbolic link flag
                // first, since we prefer to create these」——both 位集恒
                // 先/仅 symlink，失败即错（无 hard 回退；显式 -hard 才
                // link(2)）。oracle 实测 2026-12-14：`file link
                // linkinside.file inside.file`（文件目标）落 symlink
                // 非 hard（fileSystem-1.7 normalize 链解析前提）。
                try_sym(interp, new_name, target_word)?;
            } else {
                try_hard(interp, new_name, &resolved)?;
            }
            Ok(Value::from_str(target_word))
        }

        _ => Err(Error::runtime(
            format!(
                "bad option \"{}\": must be atime, attributes, channels, copy, delete, \
                 dirname, executable, exists, extension, home, isdirectory, \
                 isfile, join, link, lstat, mkdir, mtime, normalize, owned, \
                 readable, readlink, rename, rootname, separator, size, \
                 split, stat, tail, tempfile, tildeexpand, type, or writable",
                subcmd
            ),
            crate::error::ErrorCode::InvalidOp,
        )),
    }
}

/// `file tempfile ?nameVar? ?template?` — a fresh file and a read-write
/// channel on it; `nameVar` gets the path (tclsh 8.6.17).
///
/// The file is created exclusively and readable by its owner only.  The
/// name used to be `<prefix><nanosecond stamp>` created with plain
/// `create`: anyone who could guess the stamp could plant a file there
/// first (a symlink to something else) and have it written, and it was
/// world-readable.
#[cfg(feature = "file")]
/// `file tempdir ?template?` — tcl 9.1 源码移植（2026-12-04 考古：
/// tclFCmd.c TclFileTempDirCmd 通用层模板拆分 + unix/tclUnixFCmd.c
/// TclpCreateTemporaryDirectory 平台引擎）。
///
/// 通用层（tclFCmd.c:1589-1664）：空串模板 = 未指定；无目录分隔符 =
/// 仅名部；非末位分隔符 = 目录部（TclPathPart dirname）+ 名部（tail）；
/// 末位分隔符 = 仅目录部。空名部/空目录部归未指定。
///
/// 引擎层（tclUnixFCmd.c:2506-2559）：目录 = 模板目录部或
/// DefaultTempDir()（TMPDIR 非空且存在/目录/可写 → P_tmpdir=/tmp →
/// /tmp）；无尾分隔符补 "/"；名部缺省 "tcl"
/// （DEFAULT_TEMP_DIR_PREFIX）；接字面 "_XXXXXX"；mkdtemp 语义
/// （mode 0700、glibc [A-Za-z0-9]^6 随机替换，EEXIST 重试、其余
/// errno 立即放弃——glibc __gen_tempname 同构，此处 1000 次上限）。
/// 失败 = `can't create temporary directory: {posix}` + POSIX EC。
#[cfg(feature = "std")]
fn file_tempdir(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() > 3 {
        return Err(Error::wrong_args_with_usage(
            "file tempdir",
            2,
            args.len(),
            "?template?",
        ));
    }
    // 通用层模板拆分（tclFCmd.c:1589-1664）
    let mut base_dir: Option<String> = None;
    let mut name_base: Option<String> = None;
    if let Some(t) = args.get(2).map(|v| v.as_str()) {
        if !t.is_empty() {
            if !t.contains('/') {
                // 无目录分隔符：仅名部（tclFCmd.c:1609-1620——Windows 的
                // 磁盘名前缀边缘让位 OS，posix 面只有 '/' 判定）
                name_base = Some(t.to_string());
            } else if !t.ends_with('/') {
                // 非末位分隔符：dirname + tail（tclFCmd.c:1621-1629）
                let (d, tail) = t.rsplit_once('/').unwrap_or(("", t));
                base_dir = Some(d.to_string());
                name_base = Some(tail.to_string());
            } else {
                // 末位分隔符：仅目录部（tclFCmd.c:1630-1638）
                base_dir = Some(t.to_string());
            }
            // 空部归未指定（tclFCmd.c:1653-1664）
            if name_base.as_deref() == Some("") {
                name_base = None;
            }
            if base_dir.as_deref() == Some("") {
                base_dir = None;
            }
        }
    }
    // 引擎层模板构建（tclUnixFCmd.c:2506-2538）
    let mut templ = match base_dir {
        Some(d) => d,
        None => interp.host.host_fs.temp_dir(),
    };
    if !templ.ends_with('/') {
        templ.push('/');
    }
    templ.push_str(&name_base.unwrap_or_else(|| "tcl".to_string()));
    templ.push_str("_XXXXXX");
    // mkdtemp（tclUnixFCmd.c:2544）：mode 0700、[A-Za-z0-9]^6 随机、
    // EEXIST 重试 / 其余 errno 立即放弃。
    let mut last_err: Option<std::io::Error> = None;
    for _ in 0..1000 {
        let candidate = format!("{}{}", &templ[..templ.len() - 6], random_suffix());
        match interp.host.host_fs.mkdir_mode(&candidate, 0o700) {
            Ok(()) => return Ok(Value::from_str(&candidate)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                last_err = Some(e);
            }
            Err(e) => {
                last_err = Some(e);
                break;
            }
        }
    }
    let e = last_err.unwrap_or_else(|| std::io::Error::from(std::io::ErrorKind::AlreadyExists));
    Err(posix_error(
        interp,
        "can't create temporary directory".to_string(),
        &e,
    ))
}

#[cfg(feature = "file")]
fn file_tempfile(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() > 4 {
        return Err(Error::wrong_args_with_usage(
            "file tempfile",
            2,
            args.len() - 1,
            "?nameVar? ?template?",
        ));
    }
    let mut path = std::path::PathBuf::new();
    let mut opened: Option<Box<dyn crate::host::VfsFile>> = None;
    let template = args.get(3).map(|v| v.as_str());
    let temp_base = interp.host.host_fs.temp_dir();
    let make_name = || match template {
        None => std::path::PathBuf::from(&temp_base).join(format!("tcl_{}", random_suffix())),
        Some(t) => tempfile_name(&temp_base, t),
    };
    let spec = crate::host::VfsOpenSpec {
        read: true,
        write: true,
        create: true,
        exclusive: true,
        ..Default::default()
    };
    // The name only has to vary: whether the file is this one is the
    // file system's answer to an exclusive create.
    for _ in 0..1000 {
        let candidate = make_name();
        match interp
            .host
            .host_fs
            .open(&candidate.to_string_lossy(), "r+", &spec, 0o600)
        {
            Ok(f) => {
                opened = Some(f);
                path = candidate;
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => {
                return Err(posix_error(
                    interp,
                    "can't create temporary file".to_string(),
                    &e,
                ));
            }
        }
    }
    let file = opened.ok_or_else(|| {
        posix_error(
            interp,
            "can't create temporary file".to_string(),
            &std::io::Error::from(std::io::ErrorKind::AlreadyExists),
        )
    })?;
    // Opened through the channel table, like any `open`: one place for
    // the naming and the default configuration.
    let chan = crate::channel::file_channel_from_vfs(file, true, true, false);
    let id = interp
        .channels
        .install_opened(chan, false)
        .map_err(|e| posix_error(interp, "can't create temporary file".to_string(), &e))?;
    if let Some(var) = args.get(2) {
        let var = var.as_str();
        if !var.is_empty() {
            interp.set_var(var, Value::from_str(&path.to_string_lossy()))?;
        }
    }
    Ok(Value::from_str(&id))
}

/// tclsh's form of a temporary file's name.  A bare name goes into the
/// temporary directory; a template with a directory part is taken as it
/// stands (absolute, or against the current directory).  `_` and six
/// random characters go before the extension — the template's own `X`s
/// are not substituted (`pre` → `/tmp/pre_jojzKs`, `a.bXc.d` →
/// `a.bXc_qdxLoE.d`).
#[cfg(feature = "file")]
fn tempfile_name(temp_base: &str, template: &str) -> std::path::PathBuf {
    use std::path::Path;
    let full = Path::new(template);
    let full = if full.components().count() == 1 {
        Path::new(temp_base).join(full)
    } else {
        full.to_path_buf()
    };
    let s = full.to_string_lossy();
    let stem_end = s.rfind('/').map(|i| i + 1).unwrap_or(0);
    let split = s[stem_end..]
        .rfind('.')
        .filter(|&i| i > 0)
        .map(|i| stem_end + i)
        .unwrap_or(s.len());
    std::path::PathBuf::from(format!(
        "{}_{}{}",
        &s[..split],
        random_suffix(),
        &s[split..]
    ))
}

/// Six characters of `[A-Za-z0-9]`.  Uniqueness is the file system's to
/// guarantee (the file is created exclusively); this only has to vary.
#[cfg(feature = "file")]
fn random_suffix() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static STATE: AtomicU64 = AtomicU64::new(0);
    let mut x = STATE.load(Ordering::Relaxed);
    if x == 0 {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15);
        x = nanos ^ (std::process::id() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        x |= 1;
    }
    const ALPHABET: &[u8; 62] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut out = String::with_capacity(6);
    for _ in 0..6 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.push(ALPHABET[(x % 62) as usize] as char);
    }
    STATE.store(x, Ordering::Relaxed);
    out
}

/// tclsh's `file normalize`: lexical.  The path is made absolute against
/// `cwd`, `.` and `..` are resolved and repeated separators collapsed —
/// nothing is asked of the file system, so a path that does not exist
/// normalizes too.  A leading `~` stays the literal component it is
/// (Tcl 9 no longer interprets `~` in pathnames; expansion is
/// `file tildeexpand`'s job).
fn file_normalize(cwd: &str, path: &str) -> Result<Value> {
    if path.is_empty() {
        return Ok(Value::empty());
    }
    let path = path.to_string();
    // POSIX 双斜杠面（Tcl zipfs 挂载根 `//zipfs:/...`——实现定义，
    // oracle 保留原样）：恰两个前导斜杠时归一结果保持 `//`。
    let lead = if path.starts_with("//") && !path.starts_with("///") {
        "//"
    } else {
        ""
    };
    // Tcl 9 起路径名里的 `~` 不再展开（9.0 不兼容清单："Ended
    // interpretation of `~` as home directory in pathnames"）——`~` 与
    // `~user` 是普通路径分量；展开只有 `file tildeexpand`（与
    // `file home ?user?`）做，见 `file_tildeexpand`。
    let full = if path.starts_with('/') || cwd.is_empty() {
        path
    } else {
        format!("{}/{}", cwd.trim_end_matches('/'), path)
    };
    let absolute = full.starts_with('/');
    let parts_prefix = if absolute && !lead.is_empty() {
        // 前导 // 的两个空分量不再进 parts——以 lead 补回。
        lead
    } else {
        ""
    };
    let mut parts: Vec<&str> = Vec::new();
    for component in full.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                if !parts.is_empty() && *parts.last().unwrap() != ".." {
                    parts.pop();
                } else if !absolute {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    Ok(Value::from_str(&if absolute {
        if parts_prefix.is_empty() {
            format!("/{}", joined)
        } else {
            format!("//{}", joined)
        }
    } else {
        joined
    }))
}

// ── file attributes / tildeexpand / home（C33，按 9.1 实测钉形）─────────

/// unix 用户/组查询与 chown 的最小 C 投影：rtcl-vm 不直接依赖 libc
/// crate（file 特性不拉它），extern 声明与 host.rs 的 getuid 同法。
#[cfg(all(unix, feature = "file"))]
mod pw {
    use std::ffi::c_char;

    /// glibc/musl 的 `struct passwd`（只用 pw_uid / pw_dir）。
    #[repr(C)]
    pub struct Passwd {
        pub pw_name: *mut c_char,
        pub pw_passwd: *mut c_char,
        pub pw_uid: u32,
        pub pw_gid: u32,
        pub pw_gecos: *mut c_char,
        pub pw_dir: *mut c_char,
        pub pw_shell: *mut c_char,
    }

    /// glibc/musl 的 `struct group`（只用 gr_name / gr_gid）。
    #[repr(C)]
    pub struct Group {
        pub gr_name: *mut c_char,
        pub gr_passwd: *mut c_char,
        pub gr_gid: u32,
        pub gr_mem: *mut *mut c_char,
    }

    extern "C" {
        pub fn getpwnam(name: *const c_char) -> *mut Passwd;
        pub fn getpwuid(uid: u32) -> *mut Passwd;
        pub fn getgrnam(name: *const c_char) -> *mut Group;
        pub fn getgrgid(gid: u32) -> *mut Group;
    }

    /// NUL 结尾的 Rust 串 → C 串的临时视图（查询函数不保存指针）。
    pub fn cstr(s: &str) -> std::ffi::CString {
        std::ffi::CString::new(s).unwrap_or_default()
    }

    pub fn ptr_str(p: *const c_char) -> Option<String> {
        if p.is_null() {
            return None;
        }
        unsafe { std::ffi::CStr::from_ptr(p) }
            .to_str()
            .ok()
            .map(|s| s.to_string())
    }
}

/// 名字 → uid（getpwnam）；找不到 = None。非 unix 无此概念。
#[cfg(all(unix, feature = "file"))]
fn uid_of(name: &str) -> Option<u32> {
    let c = pw::cstr(name);
    let p = unsafe { pw::getpwnam(c.as_ptr()) };
    if p.is_null() {
        None
    } else {
        Some(unsafe { (*p).pw_uid })
    }
}

/// 非 unix（wasm）存根：没有用户/组数据库——名字查询一律 None（取值
/// 回退数字，设置一律 NO_USER），数值 uid/gid 由 chown_one 的非 unix
/// 分支报 EPERM。
#[cfg(all(not(unix), feature = "file"))]
fn uid_of(_name: &str) -> Option<u32> {
    None
}
#[cfg(all(not(unix), feature = "file"))]
fn gid_of(_name: &str) -> Option<u32> {
    None
}
#[cfg(all(not(unix), feature = "file"))]
fn name_of_uid(_uid: u32) -> Option<String> {
    None
}
#[cfg(all(not(unix), feature = "file"))]
fn name_of_gid(_gid: u32) -> Option<String> {
    None
}

/// uid → 名字（getpwuid）；无 passwd 条目 = None（tclsh 回退数字）。
#[cfg(all(unix, feature = "file"))]
fn name_of_uid(uid: u32) -> Option<String> {
    let p = unsafe { pw::getpwuid(uid) };
    if p.is_null() {
        None
    } else {
        pw::ptr_str(unsafe { (*p).pw_name })
    }
}

#[cfg(all(unix, feature = "file"))]
fn gid_of(name: &str) -> Option<u32> {
    let c = pw::cstr(name);
    let p = unsafe { pw::getgrnam(c.as_ptr()) };
    if p.is_null() {
        None
    } else {
        Some(unsafe { (*p).gr_gid })
    }
}

#[cfg(all(unix, feature = "file"))]
fn name_of_gid(gid: u32) -> Option<String> {
    let p = unsafe { pw::getgrgid(gid) };
    if p.is_null() {
        None
    } else {
        pw::ptr_str(unsafe { (*p).gr_name })
    }
}

/// `-permissions` 取值格式（tclUnixFCmd.c `"%0#5o"` + Tcl 9 的 0o
/// 前缀）：mode 0 → "00000"，其余 "0o%03o"（最小宽 5，超宽不截）。
#[cfg(feature = "file")]
fn fmt_perms(mode: i64) -> String {
    let m = mode & 0x7FFF;
    if m == 0 {
        "00000".to_string()
    } else {
        format!("0o{:03o}", m)
    }
}

/// `file attributes name ?-option value ...?`（9.1 unix 属性集：
/// -group / -owner / -permissions，tclUnixFCmd.c 的
/// tclpFileAttrStrings）。取得/设置的消息与 errorCode 按实测钉形：
/// 不存在 `could not read "X": <posix>` + POSIX；坏选项
/// `bad option "X": must be -group, -owner, or -permissions` +
/// TCL LOOKUP INDEX；缺值 `value for "X" missing` +
/// TCL OPERATION FATTR NOVALUE；未知用户/组
/// `could not set owner/group for file "X": user/group "Y" does not
/// exist` + TCL OPERATION SETOWN NO_USER / SETGRP NO_GROUP；坏权限串
/// `unknown permission string format "X"` + TCL VALUE PERMISSION。
#[cfg(feature = "file")]
fn file_attributes(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 3 {
        return Err(Error::wrong_args_with_usage(
            "file attributes",
            3,
            args.len(),
            "name ?-option value ...?",
        ));
    }
    if let Some(zp) = zipfs_path_of(interp, args[2].as_str()) {
        return zipfs_file_attributes(interp, &zp, args[2].as_str(), &args[3..]);
    }
    const ATTRS: [&str; 3] = ["-group", "-owner", "-permissions"];
    let attr_table: Vec<String> = ATTRS.iter().map(|s| s.to_string()).collect();
    let path = args[2].as_str();
    let rest = &args[3..];

    // 取值面才需要 stat；设置面由各 setter 自行报错（tclUnixFCmd.c：
    // -group/-owner 先校验名字再 chown；-permissions 数字串直接 chmod，
    // 因此“文件不存在”的文案是 could not set ... 而非 could not read）。
    if rest.is_empty() {
        let s = match interp.host.host_fs.stat_full(path, true) {
            Ok(s) => s,
            Err(e) => {
                return Err(posix_error(
                    interp,
                    format!("could not read \"{}\"", path),
                    &e,
                ))
            }
        };
        // 全部属性：-group <g> -owner <u> -permissions <mode>（9.1 顺序）。
        let group = name_of_gid(s.gid as u32).unwrap_or_else(|| s.gid.to_string());
        let owner = name_of_uid(s.uid as u32).unwrap_or_else(|| s.uid.to_string());
        let perms = fmt_perms(s.mode);
        return Ok(Value::from_list(&[
            Value::from_str("-group"),
            Value::from_str(&group),
            Value::from_str("-owner"),
            Value::from_str(&owner),
            Value::from_str("-permissions"),
            Value::from_str(&perms),
        ]));
    }

    if rest.len() == 1 {
        // 取一个属性；选项允许唯一前缀缩写（tclsh 的 GetIndexFromObj）。
        let which = super::misc::index_in_table(rest[0].as_str(), &attr_table, "option", false)
            .map_err(|(e, code)| {
                super::list::set_error_code(interp, &code);
                e
            })?;
        let s = match interp.host.host_fs.stat_full(path, true) {
            Ok(s) => s,
            Err(e) => {
                return Err(posix_error(
                    interp,
                    format!("could not read \"{}\"", path),
                    &e,
                ))
            }
        };
        return Ok(match which {
            0 => Value::from_str(&name_of_gid(s.gid as u32).unwrap_or_else(|| s.gid.to_string())),
            1 => Value::from_str(&name_of_uid(s.uid as u32).unwrap_or_else(|| s.uid.to_string())),
            _ => Value::from_str(&fmt_perms(s.mode)),
        });
    }

    // 设置 option/value 对。
    let mut i = 0;
    while i < rest.len() {
        let which = super::misc::index_in_table(rest[i].as_str(), &attr_table, "option", false)
            .map_err(|(e, code)| {
                super::list::set_error_code(interp, &code);
                e
            })?;
        let Some(value) = rest.get(i + 1) else {
            super::list::set_error_code(interp, ec::TCL_OPERATION_FATTR_NOVALUE);
            return Err(Error::runtime(
                format!("value for \"{}\" missing", rest[i].as_str()),
                crate::error::ErrorCode::Generic,
            ));
        };
        match which {
            0 => set_group_attr(interp, path, value.as_str())?,
            1 => set_owner_attr(interp, path, value.as_str())?,
            _ => set_permissions_attr(interp, path, value.as_str())?,
        }
        i += 2;
    }
    Ok(Value::empty())
}

/// `-owner` 的设置：数字即 uid，否则查 passwd（tclUnixFCmd.c 的
/// SetOwnerAttribute）。
#[cfg(feature = "file")]
fn set_owner_attr(interp: &mut Interp, path: &str, value: &str) -> Result<()> {
    let uid = match crate::types::bignum::parse_int(value) {
        Some(crate::types::bignum::IntRep::I64(v)) if v >= 0 && v <= u32::MAX as i64 => v as u32,
        _ => match uid_of(value) {
            Some(u) => u,
            None => {
                super::list::set_error_code(interp, ec::TCL_OPERATION_SETOWN_NO_USER);
                return Err(Error::runtime(
                    format!(
                        "could not set owner for file \"{}\": user \"{}\" does not exist",
                        path, value
                    ),
                    crate::error::ErrorCode::Generic,
                ));
            }
        },
    };
    chown_one(interp, path, Some(uid), None, "owner")
}

/// `-group` 的设置：数字即 gid，否则查 group。
#[cfg(feature = "file")]
fn set_group_attr(interp: &mut Interp, path: &str, value: &str) -> Result<()> {
    let gid = match crate::types::bignum::parse_int(value) {
        Some(crate::types::bignum::IntRep::I64(v)) if v >= 0 && v <= u32::MAX as i64 => v as u32,
        _ => match gid_of(value) {
            Some(g) => g,
            None => {
                super::list::set_error_code(interp, ec::TCL_OPERATION_SETGRP_NO_GROUP);
                return Err(Error::runtime(
                    format!(
                        "could not set group for file \"{}\": group \"{}\" does not exist",
                        path, value
                    ),
                    crate::error::ErrorCode::Generic,
                ));
            }
        },
    };
    chown_one(interp, path, None, Some(gid), "group")
}

/// chown 包装（非 unix 无操作系统能力：一切设置如实报 permission
/// denied，tclsh 在没有所有权的文件系统上同样如此）。
#[cfg(feature = "file")]
fn chown_one(
    interp: &mut Interp,
    path: &str,
    uid: Option<u32>,
    gid: Option<u32>,
    what: &str,
) -> Result<()> {
    #[cfg(unix)]
    {
        if let Err(e) = interp.host.host_fs.chown(path, uid, gid) {
            return Err(posix_error(
                interp,
                format!("could not set {} for file \"{}\"", what, path),
                &e,
            ));
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = (path, uid, gid, what);
        super::list::set_error_code(interp, ec::POSIX_EPERM_OPERATION_NOT_PERMITTED);
        Err(Error::runtime(
            format!(
                "could not set {} for file \"{}\": operation not permitted",
                what, path
            ),
            crate::error::ErrorCode::Io,
        ))
    }
}

/// `-permissions` 的设置（SetPermissionsAttribute）：先吃 `0` 开头的
/// 八进制（`0755`），再试整数字面量（十进制、`0x`/`0o`），都不行按当前
/// 模式解析 `rwxrwxrwx` 与 `ugoa+-=rwxst` 形式的 chmod 串。掩码
/// 0x7FFF，与 tclsh 相同。
#[cfg(feature = "file")]
fn set_permissions_attr(interp: &mut Interp, path: &str, value: &str) -> Result<()> {
    let mode: Option<i64> = {
        // SetPermissionsAttribute 的两个分支按原文与 9.1 实测：
        // 分支一，前导 `0` 跟 [0-7] 时跳过这个 `0`、加 `0o` 前缀按
        // 八进制读（`0755` → 493；`0o18` 不是合法八进制 → 分支失败）；
        // 分支二，整数字面量直读——TclParseNumber 的 ZERO 态对数字
        // `goto decimal`：9.x 移除了 legacy 八进制，`018`/`0799`/`09`
        // 都是十进制（expr/scan/is integer 实测同为十进制）。rtcl 的
        // 共享 parse_int 仍按 expr 的 8.6 钉形把 `0NN` 拒成
        // invalid-octal，这里按本命令的 9.1 钉形补十进制直读。
        let scanned_ws = value.trim_start_matches(|c: char| c.is_whitespace());
        let b = scanned_ws.as_bytes();
        let mut parsed = None;
        if b.len() >= 2 && b[0] == b'0' && (b'0'..=b'7').contains(&b[1]) {
            parsed = match crate::types::bignum::parse_int(&format!("0o{}", &scanned_ws[1..])) {
                Some(crate::types::bignum::IntRep::I64(v)) => Some(v),
                _ => None,
            };
        }
        if parsed.is_none() {
            // 分支二按 TclGetWideIntFromObj：整数字面量直读（十六进制
            // `0x1a4`、`0b`、显式 `0o` 都收），parse_int 拒绝的 `0NN`
            // 再按 TclParseNumber 的 ZERO→decimal 补十进制直读
            // （9.x 移除 legacy 八进制，`018`/`0799`/`09` 都是十进制；
            // rtcl 的共享 parse_int 按 expr 的 8.6 钉形仍拒绝它们）。
            parsed = match crate::types::bignum::parse_int(scanned_ws) {
                Some(crate::types::bignum::IntRep::I64(v)) => Some(v),
                _ => {
                    let (neg, digits) = match scanned_ws.strip_prefix('-') {
                        Some(r) => (true, r),
                        None => (false, scanned_ws.strip_prefix('+').unwrap_or(scanned_ws)),
                    };
                    if !digits.is_empty() && digits.bytes().all(|d| d.is_ascii_digit()) {
                        digits.parse::<i64>().ok().map(|v| if neg { -v } else { v })
                    } else {
                        None
                    }
                }
            };
        }
        parsed
    };
    let new_mode = match mode {
        Some(v) => (v & 0x7FFF) as u32,
        None => {
            // 符号串需要当前模式（tclUnixFCmd.c：先 TclpObjStat，
            // 失败报 could not read "path": posix）。
            let st = interp
                .host
                .host_fs
                .stat_full(path, true)
                .map_err(|e| posix_error(interp, format!("could not read \"{}\"", path), &e))?;
            let mut m = (st.mode as u32) & 0x7FFF;
            if !get_mode_from_perm_string(value, &mut m) {
                super::list::set_error_code(interp, ec::TCL_VALUE_PERMISSION);
                return Err(Error::runtime(
                    format!("unknown permission string format \"{}\"", value),
                    crate::error::ErrorCode::Generic,
                ));
            }
            m
        }
    };
    #[cfg(unix)]
    {
        if let Err(e) = interp.host.host_fs.chmod(path, new_mode) {
            return Err(posix_error(
                interp,
                format!("could not set permissions for file \"{}\"", path),
                &e,
            ));
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = (path, new_mode);
        super::list::set_error_code(interp, ec::POSIX_EPERM_OPERATION_NOT_PERMITTED);
        Err(Error::runtime(
            format!(
                "could not set permissions for file \"{}\": operation not permitted",
                path
            ),
            crate::error::ErrorCode::Io,
        ))
    }
}

/// tclUnixFCmd.c 的 GetModeFromPermString：`rwxrwxrwx`（恰 9 个字符，
/// `-` 占位；s/S/t/T 处理 setuid/setgid/sticky）或 `ugoa+-=rwxst`
/// 的 chmod 风格（逗号分隔多段，基于传入的当前模式）。移植按原文，
/// 位常量不变。
#[cfg(feature = "file")]
fn get_mode_from_perm_string(mode_string: &str, mode: &mut u32) -> bool {
    let cs = mode_string.as_bytes();
    if cs.len() == 9 {
        let mut new_mode = 0u32;
        let mut ok = true;
        for (i, ch) in cs.iter().enumerate() {
            let bit = |p: usize| 1u32 << (8 - p);
            match ch {
                b'r' if i % 3 == 0 => new_mode |= bit(i),
                b'w' if i % 3 == 1 => new_mode |= bit(i),
                b'x' if i % 3 == 2 => new_mode |= bit(i),
                b's' if i % 3 == 2 && i <= 5 => {
                    new_mode |= bit(i);
                    new_mode |= 1 << (11 - i / 3);
                }
                b'S' if i % 3 == 2 && i <= 5 => new_mode |= 1 << (11 - i / 3),
                b't' if i == 8 => {
                    new_mode |= bit(i);
                    new_mode |= 1 << 9;
                }
                b'T' if i == 8 => new_mode |= 1 << 9,
                b'-' => {}
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        if ok {
            *mode = new_mode;
            return true;
        }
    }
    // chmod 风格：ugoa+-=rwxst，逗号分隔。
    let mut n = 0usize;
    while n < cs.len() {
        let old_mode = *mode;
        let (mut who, mut what) = (0u32, 0u32);
        let mut op = 0u8;
        let mut op_found = false;
        let mut who_found = false;
        let mut i = 0usize;
        while n + i < cs.len() {
            let ch = cs[n + i];
            if !who_found {
                match ch {
                    b'u' => {
                        who |= 0x9C0;
                        i += 1;
                        continue;
                    }
                    b'g' => {
                        who |= 0x438;
                        i += 1;
                        continue;
                    }
                    b'o' => {
                        who |= 0x207;
                        i += 1;
                        continue;
                    }
                    b'a' => {
                        who |= 0xFFF;
                        i += 1;
                        continue;
                    }
                    _ => {}
                }
            }
            who_found = true;
            if who == 0 {
                who = 0xFFF;
            }
            if !op_found {
                match ch {
                    b'+' => {
                        op = 1;
                        op_found = true;
                        i += 1;
                        continue;
                    }
                    b'-' => {
                        op = 2;
                        op_found = true;
                        i += 1;
                        continue;
                    }
                    b'=' => {
                        op = 3;
                        op_found = true;
                        i += 1;
                        continue;
                    }
                    _ => return false,
                }
            }
            match ch {
                b'r' => what |= 0x124,
                b'w' => what |= 0x92,
                b'x' => what |= 0x49,
                b's' => what |= 0xC00,
                b't' => what |= 0x200,
                b',' => {}
                _ => return false,
            }
            if ch == b',' {
                i += 1;
                break;
            }
            i += 1;
        }
        *mode = match op {
            1 => old_mode | (who & what),
            2 => old_mode & !(who & what),
            3 => (old_mode & !who) | (who & what),
            _ => return false,
        };
        n += i;
    }
    true
}

/// 用户主目录（TclGetUserHome / MakeTildeRelativePath）：None = 当前
/// 用户（$HOME 环境变量；没有报 `couldn't find HOME environment
/// variable to expand path` + TCL VALUE PATH HOMELESS）；Some(u) =
/// passwd 的 pw_dir，未知用户报 `user "u" doesn't exist` +
/// TCL VALUE PATH NOUSER。
#[cfg(feature = "file")]
fn user_home_dir(interp: &mut Interp, user: Option<&str>) -> Result<String> {
    match user {
        None | Some("") => match std::env::var("HOME") {
            Ok(h) => Ok(h),
            Err(_) => {
                super::list::set_error_code(interp, ec::TCL_VALUE_PATH_HOMELESS);
                Err(Error::runtime(
                    "couldn't find HOME environment variable to expand path",
                    crate::error::ErrorCode::Generic,
                ))
            }
        },
        Some(u) => {
            #[cfg(unix)]
            {
                let c = pw::cstr(u);
                let p = unsafe { pw::getpwnam(c.as_ptr()) };
                let dir = if p.is_null() {
                    None
                } else {
                    pw::ptr_str(unsafe { (*p).pw_dir })
                };
                match dir {
                    Some(d) => Ok(d),
                    None => {
                        super::list::set_error_code(interp, ec::TCL_VALUE_PATH_NOUSER);
                        Err(Error::runtime(
                            format!("user \"{}\" doesn't exist", u),
                            crate::error::ErrorCode::Generic,
                        ))
                    }
                }
            }
            #[cfg(not(unix))]
            {
                let _ = u;
                super::list::set_error_code(interp, ec::TCL_VALUE_PATH_NOUSER);
                Err(Error::runtime(
                    format!("user \"{}\" doesn't exist", u),
                    crate::error::ErrorCode::Generic,
                ))
            }
        }
    }
}

/// `file tildeexpand path`（9.0 新命令；Tcl_FSTildeExpand）：只有开头
/// 的 `~`/`~user` 展开——`~`/`~/...` 到当前用户主目录，`~user/...` 到
/// 该用户主目录（未知用户报 NOUSER）；不以 `~` 开头原样返回，中间的
/// `~` 无意义。
#[cfg(feature = "file")]
fn file_tildeexpand(interp: &mut Interp, path: &str) -> Result<Value> {
    if !path.starts_with('~') {
        return Ok(Value::from_str(path));
    }
    // FindSplitPos：第一个分隔符（'~' 自身算 1）。
    let split = path.find('/').unwrap_or(path.len());
    let (home, sub) = if split == 1 {
        // '~' 或 '~/...'：当前用户；sub = path[2..]（'~' 之后非空才拼）。
        (user_home_dir(interp, None)?, path.get(2..))
    } else {
        let user = &path[1..split];
        // '~user/...' 的 sub 在分隔符之后；'~user' 结尾没有。
        let sub = if path.len() > split {
            Some(&path[split + 1..])
        } else {
            None
        };
        (user_home_dir(interp, Some(user))?, sub)
    };
    let mut out = home.trim_end_matches('/').to_string();
    if let Some(s) = sub {
        if !s.is_empty() {
            out.push('/');
            out.push_str(s);
        }
    }
    Ok(Value::from_str(&out))
}

/// The `-force` / `--` options of `file copy` and `file rename`, and
/// where the paths start after them.
#[cfg(feature = "file")]
fn file_force_options(interp: &mut Interp, args: &[Value]) -> Result<(bool, usize)> {
    let mut force = false;
    let mut start = 2;
    let options: Vec<String> = ["-force", "--"].iter().map(|o| o.to_string()).collect();
    while start < args.len() {
        let word = args[start].as_str();
        if !word.starts_with('-') || word == "-" {
            break;
        }
        match super::misc::index_in_table(word, &options, "option", false) {
            Ok(0) => {
                force = true;
                start += 1;
            }
            Ok(_) => {
                start += 1;
                break;
            }
            Err((e, code)) => {
                super::list::set_error_code(interp, &code);
                return Err(e);
            }
        }
    }
    Ok((force, start))
}

/// `ENOENT` as an `io::Error`, without naming a libc.
#[cfg(feature = "file")]
fn libc_exdev() -> i32 {
    #[cfg(target_os = "linux")]
    return 18; // EXDEV
    #[cfg(not(target_os = "linux"))]
    {
        let _ = std::io::Error::from_raw_os_error(0);
        18
    }
}

fn libc_enoent() -> i32 {
    #[cfg(unix)]
    {
        2
    }
    #[cfg(not(unix))]
    {
        2
    }
}

#[derive(Clone, Copy)]
pub enum AccessCheck {
    Read,
    Write,
    Exec,
}

// any(std, file, io)：NativeFs（host.rs）的 readable/writable/executable
// 探测走这里——覆盖完整宿主（file）、wasm Core Profile（io 无 file）以及
// rtcl-wasi guest（std 无 io/file）全部组合。实现纯 std。
#[cfg(any(feature = "std", feature = "file", feature = "io"))]
pub fn fs_access(path: &str, check: AccessCheck) -> bool {
    let p = std::path::Path::new(path);
    if !p.exists() {
        return false;
    }
    match check {
        AccessCheck::Read => {
            // access(2) 面（oracle 同源）：**不得 open 探测**——FIFO 的
            // 读 open 会阻塞到对端（unixFCmd.test 挂死根因：mknod 的
            // FIFO 使 file stat 的 readable 探测永久等对端）。
            #[cfg(all(unix, any(feature = "clock", feature = "net", feature = "exec")))]
            {
                use std::os::unix::ffi::OsStrExt;
                let cpath = std::ffi::CString::new(p.as_os_str().as_bytes())
                    .map_or(false, |c| unsafe {
                        libc::access(c.as_ptr(), libc::R_OK) == 0
                    });
                return cpath;
            }
            #[cfg(all(unix, not(any(feature = "clock", feature = "net", feature = "exec"))))]
            {
                // 无 libc 链接（io/file 最小组合、wasi）：权限位近似——
                // 同样不 open 探测，FIFO 安全。
                use std::os::unix::fs::PermissionsExt;
                std::fs::metadata(path)
                    .map(|m| m.permissions().mode() & 0o444 != 0)
                    .unwrap_or(false)
            }
            #[cfg(not(unix))]
            {
                std::fs::File::open(path).is_ok()
            }
        }
        AccessCheck::Write => {
            // Check if metadata says read-only
            std::fs::metadata(path)
                .map(|m| !m.permissions().readonly())
                .unwrap_or(false)
        }
        AccessCheck::Exec => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::metadata(path)
                    .map(|m| m.permissions().mode() & 0o111 != 0)
                    .unwrap_or(false)
            }
            #[cfg(not(unix))]
            {
                // On Windows, check common executable extensions
                let ext = std::path::Path::new(path)
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_lowercase();
                matches!(ext.as_str(), "exe" | "bat" | "cmd" | "com")
            }
        }
    }
}

#[cfg(not(feature = "file"))]
pub fn cmd_file(_interp: &mut Interp, _args: &[Value]) -> Result<Value> {
    Err(Error::runtime(
        "file: not available without 'file' feature",
        crate::error::ErrorCode::InvalidOp,
    ))
}

// ---------- format ----------

/// Tcl_GetDoubleFromObj for format arguments: integers widen, floats
/// pass through, a NaN double is a hard error ("floating point value is
/// Not a Number", TCL VALUE DOUBLE NAN), anything else is
/// "expected floating-point number but got ...".
fn fmt_double_value(interp: &mut Interp, v: &Value) -> Result<f64> {
    if let Some(i) = v.as_int() {
        return Ok(i as f64);
    }
    match v.as_float() {
        Some(f) if f.is_nan() => {
            super::list::set_error_code(interp, ec::TCL_VALUE_DOUBLE_NAN);
            Err(Error::ControlFlow {
                kind: crate::error::ControlFlow::Error,
                value: Some(Value::from_str("floating point value is Not a Number")),
                level: 1,
                ret_code: 0,
                error_info: None,
                error_code: Some("TCL VALUE DOUBLE NAN".to_string().into()),
            })
        }
        Some(f) => Ok(f),
        None => {
            super::list::set_error_code(interp, ec::TCL_VALUE_NUMBER);
            let msg = crate::value::value_report("floating-point number", v.as_str());
            Err(Error::ControlFlow {
                kind: crate::error::ControlFlow::Error,
                value: Some(Value::from_str(&msg)),
                level: 1,
                ret_code: 0,
                error_info: None,
                error_code: Some("TCL VALUE NUMBER".to_string().into()),
            })
        }
    }
}

/// Render ±inf the way tclsh's format does: case follows the conversion
/// character, sign kept, precision ignored.
fn inf_text(_neg: bool, upper: bool) -> String {
    // Unsigned word; apply_sign adds '-' for negative values.
    if upper {
        "INF".to_string()
    } else {
        "inf".to_string()
    }
}

/// Strict Tcl integer parse for format conversions: after trimming
/// whitespace the whole string must be a valid Tcl integer -- optional
/// sign, then 0x/0b/0o radix forms, legacy leading-0 octal, or decimal.
/// No underscores, no floats. Out-of-range magnitudes keep the low 64
/// bits (tclsh wraps); the sign is applied in u64 space before the
/// i64 reinterpret, so -0xffffffffffffffff formats as +1.
fn parse_tcl_int_strict(s: &str) -> Option<i64> {
    // 9.1 grammar via the shared scanner (digits91 批): bare leading
    // zeros are DECIMAL (`format %d 017` is 17), `0d` compels decimal,
    // `_` separators are legal between digits. The magnitude still
    // accumulates with wrapping — the format-side truncation rules are a
    // separate batch.
    let scan = crate::types::bignum::scan_number(s.trim(), true)?;
    if !scan.full {
        return None;
    }
    let crate::types::bignum::NumPayload::Int { radix, .. } = scan.payload else {
        return None;
    };
    let digits = scan.int_digits(s.trim());
    if digits.is_empty() || digits.bytes().all(|b| b == b'_') {
        return None;
    }
    let mut mag: u64 = 0;
    for &c in digits.as_bytes() {
        if c == b'_' {
            continue;
        }
        mag = mag
            .wrapping_mul(radix as u64)
            .wrapping_add(crate::types::bignum::digit_value(c) as u64);
    }
    Some(if scan.neg {
        (mag.wrapping_neg()) as i64
    } else {
        mag as i64
    })
}

/// Extended Tcl integer parse for the `l`-size conversions: same grammar as
/// `parse_tcl_int_strict`, but the magnitude accumulates in u128 so values
/// beyond 64 bits (which tclsh holds as bignums) survive.  Returns the sign
/// and magnitude; values wider than 128 bits wrap.
fn parse_tcl_int_ext(s: &str) -> Option<(bool, u128)> {
    // Same 9.1 grammar as parse_tcl_int_strict (shared scanner).
    let scan = crate::types::bignum::scan_number(s.trim(), true)?;
    if !scan.full {
        return None;
    }
    let crate::types::bignum::NumPayload::Int { radix, .. } = scan.payload else {
        return None;
    };
    let digits = scan.int_digits(s.trim());
    if digits.is_empty() || digits.bytes().all(|b| b == b'_') {
        return None;
    }
    let mut mag: u128 = 0;
    for &c in digits.as_bytes() {
        if c == b'_' {
            continue;
        }
        mag = mag
            .wrapping_mul(radix as u128)
            .wrapping_add(crate::types::bignum::digit_value(c) as u128);
    }
    Some((scan.neg, mag))
}

/// Result of the wide (`l`-size) integer parse: an in-range value renders
/// exactly like the 64-bit path; a bignum renders from its magnitude.
enum BigOrLit {
    Lit(i64),
    Big(bool, u128),
}

/// format 转换的 size 修饰符宽度档（9.1：无修饰符截 32 位，`ll`/`L`
/// 全精度 bignum）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum FmtSize {
    None,
    H,
    L64,
    Wide,
}

/// 组装一个整数转换域：符号 + 可选进制前缀（`#` 旗标；值为零时 tclsh
/// 不加前缀——`%#x` 0 → `0`，`%p` 除外（恒带 0x））+ 按精度补零的数字
/// 串。返回（域, 符号+前缀的字节数），供零填充把 0 插在前缀之后
/// （`%#020d` 6 → `0d000000000000000006` 钉形）。
fn int_field(
    sign: &str,
    prefix: &'static str,
    hash: bool,
    zero_val: bool,
    mag: &str,
    precision: Option<usize>,
) -> (String, usize) {
    let mut m = mag.to_string();
    if let Some(p) = precision {
        if m.len() < p {
            let mut s = String::with_capacity(p);
            for _ in 0..p - m.len() {
                s.push('0');
            }
            s.push_str(&m);
            m = s;
        }
    }
    let pfx = if hash && !zero_val { prefix } else { "" };
    let field = format!("{}{}{}", sign, pfx, m);
    (field, sign.len() + pfx.len())
}

/// 无符号整数的进制串（x/X/o/b；u128 覆盖 i64/u64/u16/u32 与 bignum
/// 幅度四档，Rust 原生支持 u128 的 {:x}/{:X}/{:o}/{:b}）。
fn fmt_base(v: u128, ch: char) -> String {
    match ch {
        'x' => format!("{:x}", v),
        'X' => format!("{:X}", v),
        'o' => format!("{:o}", v),
        _ => format!("{:b}", v),
    }
}

/// Parse for `l`-size conversions: values that fit i64 render identically
/// to `%d`; larger magnitudes (tclsh bignums) keep full precision.
fn parse_tcl_int_l(s: &str) -> Option<BigOrLit> {
    let (neg, mag) = parse_tcl_int_ext(s)?;
    let fits = if neg {
        mag <= (i64::MAX as u128) + 1
    } else {
        mag <= i64::MAX as u128
    };
    if fits {
        let v = if neg {
            ((mag as u64).wrapping_neg()) as i64
        } else {
            mag as i64
        };
        Some(BigOrLit::Lit(v))
    } else {
        Some(BigOrLit::Big(neg, mag))
    }
}

/// Upper bound for widths/precisions from the format string or '*' args.
/// C saturates at INT_MAX and then really allocates that many bytes; the
/// corpus never exercises widths beyond double digits, so rtcl caps at
/// 1<<20 to keep a runaway "%99999999999d" from exhausting memory.
const FMT_WIDTH_CAP: usize = 1 << 20;

/// Parse a width/precision digit run. Widths above INT_MAX exceed the
/// Tcl value size limit (`max size for a Tcl value exceeded`).
fn parse_capped_digits(s: &str) -> Option<usize> {
    match s.parse::<u64>() {
        Ok(v) if v <= i32::MAX as u64 => Some(v as usize),
        _ => None,
    }
}

/// 无符号整数按 2/8/10/16 进制写入（大写 hex 由 upper 控制）。
fn push_radix_u32(out: &mut String, mut v: u32, base: u32, upper: bool) {
    let mut buf = [0u8; 32];
    let mut i = buf.len();
    loop {
        i -= 1;
        let d = (v % base) as u8;
        buf[i] = if d < 10 {
            b'0' + d
        } else if upper {
            b'A' + (d - 10)
        } else {
            b'a' + (d - 10)
        };
        v /= base;
        if v == 0 {
            break;
        }
    }
    out.push_str(core::str::from_utf8(&buf[i..]).unwrap_or("0"));
}

pub fn cmd_format(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(Error::wrong_args("format", 2, args.len()));
    }
    let fmt = args[1].as_str();
    let mut result = String::new();
    let mut arg_idx = 2usize;
    let mut seen_xpg = false;
    let mut seen_seq = false;
    let bytes = fmt.as_bytes();
    let len = bytes.len();
    let mut pos = 0usize;

    macro_rules! fmt_err {
        ($msg:expr, $code:expr) => {{
            super::list::set_error_code(interp, $code);
            Err(Error::ControlFlow {
                kind: crate::error::ControlFlow::Error,
                value: Some(Value::from_str(&$msg)),
                level: 1,
                ret_code: 0,
                error_info: None,
                error_code: Some($code.to_string().into()),
            })
        }};
    }
    macro_rules! int_arg {
        ($arg:expr) => {
            match $arg
                .as_int()
                .or_else(|| parse_tcl_int_strict($arg.as_str()))
            {
                Some(v) => v,
                None => {
                    let msg = crate::value::value_report("integer", $arg.as_str());
                    return fmt_err!(msg, "TCL VALUE NUMBER");
                }
            }
        };
    }
    macro_rules! int_l_arg {
        ($arg:expr) => {
            match parse_tcl_int_l($arg.as_str()) {
                Some(v) => v,
                None => {
                    let msg = crate::value::value_report("integer", $arg.as_str());
                    return fmt_err!(msg, "TCL VALUE NUMBER");
                }
            }
        };
    }
    macro_rules! int_star_arg {
        ($arg:expr) => {
            match $arg
                .as_int()
                .or_else(|| parse_tcl_int_strict($arg.as_str()))
            {
                Some(v) => v,
                None => {
                    // 9.1：* 宽度/精度的实参错误码同 VALUE NUMBER
                    // （`catch {format %*d x 3}` → TCL VALUE NUMBER，
                    // oracle 实测；format_grammarG 钉形）。
                    let msg = crate::value::value_report("integer", $arg.as_str());
                    return fmt_err!(msg, "TCL VALUE NUMBER");
                }
            }
        };
    }
    // An XPG star width/precision consumes argv[idx+2] before the value
    // does (`%3$*.*d 5 6 7` runs past the arguments) — tclsh reports the
    // index, never a bounds fault.
    macro_rules! star_available {
        ($idx:expr) => {
            if $idx + 2 >= args.len() {
                return fmt_err!(
                    "\"%n$\" argument index out of range",
                    "TCL FORMAT INDEXRANGE"
                );
            }
        };
    }
    macro_rules! not_enough {
        () => {
            return fmt_err!(
                "not enough arguments for all format specifiers",
                "TCL FORMAT FIELDVARMISMATCH"
            );
        };
    }
    macro_rules! mixing {
        () => {
            return fmt_err!(
                "cannot mix \"%\" and \"%n$\" conversion specifiers",
                "TCL FORMAT MIXEDSPECTYPES"
            );
        };
    }

    // 单转换快径：`%d`/`%i`/`%s`（无宽度/精度/旗标）直接产出结果，
    // 跳过逐字符扫描与结果缓冲。循环里重复同一格式是最常见形态。
    if args.len() == 3 && fmt.len() == 2 && fmt.as_bytes()[0] == b'%' {
        match fmt.as_bytes()[1] {
            b'd' | b'i' => {
                let v = (int_arg!(args[2]) as i32) as i64;
                let mut m = v.unsigned_abs() as u32;
                let mut buf = [0u8; 10];
                let mut i = buf.len();
                loop {
                    i -= 1;
                    buf[i] = b'0' + (m % 10) as u8;
                    m /= 10;
                    if m == 0 {
                        break;
                    }
                }
                let mut out = String::with_capacity(11);
                if v < 0 {
                    out.push('-');
                }
                out.push_str(core::str::from_utf8(&buf[i..]).unwrap_or("0"));
                return Ok(Value::from_string_fresh(out));
            }
            b's' if args[2].type_name() != "bytearray" && !args[2].is_unset() => {
                return Ok(args[2].clone());
            }
            b'x' | b'X' | b'o' | b'b' | b'u' => {
                let v = int_arg!(args[2]);
                let base = match fmt.as_bytes()[1] {
                    b'x' | b'X' => 16,
                    b'o' => 8,
                    b'b' => 2,
                    _ => 10,
                };
                let mut out = String::with_capacity(34);
                push_radix_u32(&mut out, v as u32, base, fmt.as_bytes()[1] == b'X');
                return Ok(Value::from_string_fresh(out));
            }
            b'c' => {
                let v = int_arg!(args[2]);
                if !(i32::MIN as i64..=(u32::MAX as i64)).contains(&v) {
                    return fmt_err!(
                        "integer value too large to represent",
                        "ARITH IOVERFLOW {integer value too large to represent}"
                    );
                }
                let mut out = String::with_capacity(4);
                if (0..=0x10FFFF).contains(&v) {
                    out.push(rtcl_unicode::surrogate_to_internal(v as u32));
                } else {
                    out.push('\u{FFFD}');
                }
                return Ok(Value::from_string_fresh(out));
            }
            _ => {}
        }
    }

    // 简单序列快径：仅字面量 + %% + 无修饰 `%s`/`%d`/`%i`（顺序取参）。
    // 逐字节扫一遍，校验通过即直接产出结果；任何修饰符/定位/参数不足
    // 或整数转换失败都回落主引擎（错误文本/索引语义单源）。
    if !fmt.is_empty() {
        let mut out = String::with_capacity(fmt.len() + 12);
        let mut p = 0usize;
        let mut ai = 2usize;
        let mut simple = true;
        while p < len {
            if bytes[p] != b'%' {
                let st = p;
                while p < len && bytes[p] != b'%' {
                    p += 1;
                }
                out.push_str(&fmt[st..p]);
                continue;
            }
            if p + 1 >= len {
                simple = false;
                break;
            }
            match bytes[p + 1] {
                b'%' => {
                    out.push('%');
                    p += 2;
                }
                b's' => {
                    if ai >= args.len() {
                        simple = false;
                        break;
                    }
                    out.push_str(args[ai].as_str());
                    ai += 1;
                    p += 2;
                }
                b'd' | b'i' => {
                    if ai >= args.len() {
                        simple = false;
                        break;
                    }
                    let Some(v) = args[ai]
                        .as_int()
                        .or_else(|| parse_tcl_int_strict(args[ai].as_str()))
                    else {
                        simple = false;
                        break;
                    };
                    let v = (v as i32) as i64;
                    let mut m = v.unsigned_abs() as u32;
                    let mut buf = [0u8; 10];
                    let mut i = buf.len();
                    loop {
                        i -= 1;
                        buf[i] = b'0' + (m % 10) as u8;
                        m /= 10;
                        if m == 0 {
                            break;
                        }
                    }
                    if v < 0 {
                        out.push('-');
                    }
                    out.push_str(core::str::from_utf8(&buf[i..]).unwrap_or("0"));
                    ai += 1;
                    p += 2;
                }
                _ => {
                    simple = false;
                    break;
                }
            }
        }
        if simple {
            return Ok(Value::from_string_fresh(out));
        }
    }

    while pos < len {
        if bytes[pos] != b'%' {
            // Copy literal text up to the next '%' (UTF-8 safe).
            let next = fmt[pos..].find('%').map_or(len, |off| pos + off);
            result.push_str(&fmt[pos..next]);
            pos = next;
            continue;
        }
        pos += 1;
        if pos >= len {
            // A trailing bare '%' still reserves an argument for the
            // pending conversion before tclsh complains.
            if arg_idx >= args.len() {
                not_enough!();
            }
            return fmt_err!(
                "format string ended in middle of field specifier",
                "TCL FORMAT INCOMPLETE"
            );
        }
        if bytes[pos] == b'%' {
            result.push('%');
            pos += 1;
            continue;
        }

        // Flags (only before the width).
        let mut flag_minus = false;
        let mut flag_plus = false;
        let mut flag_zero = false;
        let mut flag_space = false;
        let mut flag_hash = false;
        macro_rules! parse_flags {
            () => {
                loop {
                    match bytes.get(pos) {
                        Some(b'-') => { flag_minus = true; pos += 1; }
                        Some(b'+') => { flag_plus = true; pos += 1; }
                        // A '0' directly followed by '$' starts the XPG
                        // index ("%0$d"), not the zero flag.
                        Some(b'0') if bytes.get(pos + 1) == Some(&b'$') => break,
                        Some(b'0') => { flag_zero = true; pos += 1; }
                        Some(b' ') => { flag_space = true; pos += 1; }
                        Some(b'#') => { flag_hash = true; pos += 1; }
                        _ => break,
                    }
                }
            };
        }
        parse_flags!();

        // Width: digits (possibly the XPG "%n$" index) or '*'.
        let mut xpg: Option<usize> = None;
        let mut width: Option<usize> = None;
        let mut star_width = false;
        let mut star_prec = false;
        let start = pos;
        while pos < len && bytes[pos].is_ascii_digit() {
            pos += 1;
        }
        if pos > start {
            if pos < len && bytes[pos] == b'$' {
                pos += 1;
                xpg = Some(
                    core::str::from_utf8(&bytes[start..pos - 1])
                        .unwrap_or("0")
                        .parse()
                        .unwrap_or(0),
                );
                if seen_seq {
                    mixing!();
                }
                seen_xpg = true;
                // Flags may follow the XPG index ("%1$+d").
                parse_flags!();
            } else {
                width = Some(
                    match parse_capped_digits(
                        core::str::from_utf8(&bytes[start..pos]).unwrap_or("0"),
                    ) {
                        Some(w) => w,
                        None => return fmt_err!("max size for a Tcl value exceeded", "TCL FORMAT"),
                    },
                );
            }
        }
        if xpg.is_some() && width.is_none() {
            // A width digit run may follow the XPG index ("%2$5d").
            let wstart = pos;
            while pos < len && bytes[pos].is_ascii_digit() {
                pos += 1;
            }
            if pos > wstart {
                width = Some(
                    match parse_capped_digits(
                        core::str::from_utf8(&bytes[wstart..pos]).unwrap_or("0"),
                    ) {
                        Some(w) => w,
                        None => return fmt_err!("max size for a Tcl value exceeded", "TCL FORMAT"),
                    },
                );
            }
        }
        if width.is_none() && pos < len && bytes[pos] == b'*' {
            pos += 1;
            star_width = true;
            if xpg.is_none() {
                if seen_xpg {
                    mixing!();
                }
                seen_seq = true;
            }
            // A digit run after '*' is consumed and discarded; a '$'
            // after it falls through to the conversion-char check.
            while pos < len && bytes[pos].is_ascii_digit() {
                pos += 1;
            }
        }

        // Precision: '.' then digits (empty run -> 0) or '*'.
        let mut precision: Option<usize> = None;
        if pos < len && bytes[pos] == b'.' {
            pos += 1;
            if pos < len && bytes[pos] == b'*' {
                pos += 1;
                star_prec = true;
                if xpg.is_none() {
                    if seen_xpg {
                        mixing!();
                    }
                    seen_seq = true;
                }
                while pos < len && bytes[pos].is_ascii_digit() {
                    pos += 1;
                }
            } else {
                let pstart = pos;
                while pos < len && bytes[pos].is_ascii_digit() {
                    pos += 1;
                }
                precision = Some(if pos > pstart {
                    match parse_capped_digits(
                        core::str::from_utf8(&bytes[pstart..pos]).unwrap_or("0"),
                    ) {
                        Some(v) => v,
                        None => return fmt_err!("max size for a Tcl value exceeded", "TCL FORMAT"),
                    }
                } else {
                    0
                });
            }
        }

        // Size modifiers, Tcl 9 口径：无修饰符 → 一律截 32 位；'h' →
        // 16 位；单个 'l'（或 q/j/z/t = 64 位类型别名）→ 64 位；
        // 'll'/'L' → 全精度 bignum（`%llb` 2**100 全位输出）。
        // 后跟的第二个 'h' 落到转换字符位 → bad field specifier "h"。
        let size = if pos < len {
            match bytes[pos] {
                b'l' => {
                    let mut cnt = 0usize;
                    while pos < len && bytes[pos] == b'l' {
                        pos += 1;
                        cnt += 1;
                    }
                    if cnt == 1 {
                        FmtSize::L64
                    } else {
                        FmtSize::Wide
                    }
                }
                b'L' => {
                    pos += 1;
                    FmtSize::Wide
                }
                b'q' | b'j' | b'z' | b't' => {
                    pos += 1;
                    FmtSize::L64
                }
                b'h' => {
                    pos += 1;
                    FmtSize::H
                }
                _ => FmtSize::None,
            }
        } else {
            FmtSize::None
        };

        // Conversion character.
        if pos >= len {
            if arg_idx >= args.len() {
                not_enough!();
            }
            return fmt_err!(
                "format string ended in middle of field specifier",
                "TCL FORMAT INCOMPLETE"
            );
        }
        let ch = fmt[pos..].chars().next().unwrap();
        pos += ch.len_utf8();

        // Argument selection, tclsh-style: sequential specs consume
        // arg_idx as they go; an XPG spec re-indexes as argvIndex = n-1
        // and any star width/precision consumes argv[argvIndex++] before
        // the value is taken.
        let arg: &Value;
        match xpg {
            Some(n) => {
                // Availability (index in range) is checked before the
                // conversion character is validated ("%5%" with no args
                // -> not enough; with args -> bad field specifier).
                if n < 1 || n > args.len().saturating_sub(2) {
                    return fmt_err!(
                        "\"%n$\" argument index out of range",
                        "TCL FORMAT INDEXRANGE"
                    );
                }
                if !matches!(
                    ch,
                    'd' | 'i'
                        | 'u'
                        | 'b'
                        | 'o'
                        | 'x'
                        | 'X'
                        | 'p'
                        | 'c'
                        | 's'
                        | 'e'
                        | 'E'
                        | 'f'
                        | 'g'
                        | 'G'
                ) {
                    // perf-lint:expect(PERF012, reason = "cold error/termination message construction")
                    let msg = format!("bad field specifier \"{}\"", ch);
                    return fmt_err!(msg, "TCL FORMAT BADTYPE");
                }
                let mut idx = n - 1;
                if star_width {
                    star_available!(idx);
                    let w = int_star_arg!(args[idx + 2]);
                    if w < 0 {
                        flag_minus = true;
                        width = Some((w.unsigned_abs() as usize).min(FMT_WIDTH_CAP));
                    } else {
                        width = Some((w as usize).min(FMT_WIDTH_CAP));
                    }
                    idx += 1;
                }
                if star_prec {
                    star_available!(idx);
                    let pv = int_star_arg!(args[idx + 2]);
                    precision = Some((pv.max(0) as usize).min(FMT_WIDTH_CAP));
                    idx += 1;
                }
                if idx >= args.len() - 2 {
                    return fmt_err!(
                        "\"%n$\" argument index out of range",
                        "TCL FORMAT INDEXRANGE"
                    );
                }
                arg = &args[idx + 2];
            }
            None => {
                if seen_xpg {
                    mixing!();
                }
                if arg_idx >= args.len() {
                    not_enough!();
                }
                if !matches!(
                    ch,
                    'd' | 'i'
                        | 'u'
                        | 'b'
                        | 'o'
                        | 'x'
                        | 'X'
                        | 'p'
                        | 'c'
                        | 's'
                        | 'e'
                        | 'E'
                        | 'f'
                        | 'g'
                        | 'G'
                ) {
                    // perf-lint:expect(PERF012, reason = "cold error/termination message construction")
                    let msg = format!("bad field specifier \"{}\"", ch);
                    return fmt_err!(msg, "TCL FORMAT BADTYPE");
                }
                if star_width {
                    if arg_idx >= args.len() {
                        not_enough!();
                    }
                    let w = int_star_arg!(args[arg_idx]);
                    arg_idx += 1;
                    if w < 0 {
                        flag_minus = true;
                        width = Some((w.unsigned_abs() as usize).min(FMT_WIDTH_CAP));
                    } else {
                        width = Some((w as usize).min(FMT_WIDTH_CAP));
                    }
                }
                if star_prec {
                    if arg_idx >= args.len() {
                        not_enough!();
                    }
                    let pv = int_star_arg!(args[arg_idx]);
                    arg_idx += 1;
                    precision = Some((pv.max(0) as usize).min(FMT_WIDTH_CAP));
                }
                if arg_idx >= args.len() {
                    not_enough!();
                }
                arg = &args[arg_idx];
                arg_idx += 1;
                seen_seq = true;
            }
        }

        // 快径：%u/%x/%X/%o/%b（size None、默认精度、无 #）用栈上
        // 数字缓冲直填，免 fmt_base→String + int_field 的中间串。
        if !flag_hash
            && precision.is_none()
            && matches!(size, FmtSize::None)
            && matches!(ch, 'u' | 'x' | 'X' | 'o' | 'b')
        {
            let v = int_arg!(arg);
            let uv: u32 = match ch {
                'u' | 'x' | 'X' => v as u32,
                'o' | 'b' => (v as u32) as u32,
                _ => unreachable!(),
            };
            let base: u32 = match ch {
                'u' => 10,
                'x' | 'X' => 16,
                'o' => 8,
                _ => 2,
            };
            let upper = ch == 'X';
            let mut buf = [0u8; 32];
            let mut i = buf.len();
            let mut m = uv;
            loop {
                i -= 1;
                let d = (m % base) as u8;
                buf[i] = if d < 10 {
                    b'0' + d
                } else if upper {
                    b'A' + (d - 10)
                } else {
                    b'a' + (d - 10)
                };
                m /= base;
                if m == 0 {
                    break;
                }
            }
            let digits = core::str::from_utf8(&buf[i..]).unwrap_or("0");
            let w = width.unwrap_or(0);
            let pad = w.saturating_sub(digits.len());
            if flag_zero {
                for _ in 0..pad {
                    result.push('0');
                }
                result.push_str(digits);
            } else if flag_minus {
                result.push_str(digits);
                for _ in 0..pad {
                    result.push(' ');
                }
            } else {
                for _ in 0..pad {
                    result.push(' ');
                }
                result.push_str(digits);
            }
            continue;
        }

        // 快径：%c（任意宽度）——ASCII 直接单字节，免 to_string +
        // Tcl_UniChar 转换；非 ASCII 仍走 surrogate_to_internal。
        if ch == 'c' {
            let v = int_arg!(arg);
            if !(i32::MIN as i64..=(u32::MAX as i64)).contains(&v) {
                return fmt_err!(
                    "integer value too large to represent",
                    "ARITH IOVERFLOW {integer value too large to represent}"
                );
            }
            let mut one = [0u8; 1];
            let mut owned: Option<String> = None;
            let slice: &str = if (0..=0x7F).contains(&v) {
                one[0] = v as u8;
                core::str::from_utf8(&one).unwrap_or("?")
            } else if (0..=0x10FFFF).contains(&v) {
                owned = Some(rtcl_unicode::surrogate_to_internal(v as u32).to_string());
                owned.as_deref().unwrap_or("?")
            } else {
                owned = Some("\u{FFFD}".to_string());
                owned.as_deref().unwrap_or("?")
            };
            let w = width.unwrap_or(0);
            let pad = w.saturating_sub(slice.chars().count());
            if flag_zero {
                if flag_minus {
                    result.push_str(slice);
                    for _ in 0..pad {
                        result.push('0');
                    }
                } else {
                    for _ in 0..pad {
                        result.push('0');
                    }
                    result.push_str(slice);
                }
            } else if flag_minus {
                result.push_str(slice);
                for _ in 0..pad {
                    result.push(' ');
                }
            } else {
                for _ in 0..pad {
                    result.push(' ');
                }
                result.push_str(slice);
            }
            continue;
        }

        // 快径：%s（任意宽度/精度）直接切片+填充，免 to_string/
        // collect::<String>。宽度与精度都按字符计。
        if ch == 's' {
            let text = arg.as_str();
            let (slice, disp) = match precision {
                Some(p) => {
                    let end = text
                        .char_indices()
                        .nth(p)
                        .map(|(i, _)| i)
                        .unwrap_or(text.len());
                    let cut = &text[..end];
                    (cut, cut.chars().count())
                }
                None => (text, arg.char_len()),
            };
            let w = width.unwrap_or(0);
            let pad = w.saturating_sub(disp);
            // %s 的 "inf" 只是普通文本：零填充照常（oracle `%05s inf`
            // → `00inf`）。inf 特判只属于浮点转换。
            if flag_zero {
                if flag_minus {
                    result.push_str(slice);
                    for _ in 0..pad {
                        result.push('0');
                    }
                } else {
                    for _ in 0..pad {
                        result.push('0');
                    }
                    result.push_str(slice);
                }
            } else if flag_minus {
                result.push_str(slice);
                for _ in 0..pad {
                    result.push(' ');
                }
            } else {
                for _ in 0..pad {
                    result.push(' ');
                }
                result.push_str(slice);
            }
            continue;
        }

        // 快径：默认宽度/精度/旗标下的 %s 与 %d/%i。避免为每个
        // 转换构造中间 String（%d 的 unsigned_abs().to_string() +
        // int_field，%s 的 to_string）；直接写入结果缓冲。
        if width.is_none() && precision.is_none() && !star_width && !star_prec {
            if matches!(ch, 'd' | 'i')
                && matches!(size, FmtSize::None)
                && !flag_minus
                && !flag_plus
                && !flag_zero
                && !flag_space
                && !flag_hash
            {
                let v = (int_arg!(arg) as i32) as i64;
                let mut m = v.unsigned_abs() as u32;
                let mut buf = [0u8; 10];
                let mut i = buf.len();
                loop {
                    i -= 1;
                    buf[i] = b'0' + (m % 10) as u8;
                    m /= 10;
                    if m == 0 {
                        break;
                    }
                }
                if v < 0 {
                    result.push('-');
                }
                result.push_str(core::str::from_utf8(&buf[i..]).unwrap_or("0"));
                continue;
            }
        }

        // 快径（带宽度）：默认精度下的 %s 与 %d/%i 直接填充结果缓冲，
        // 免中间 String（%s 的 to_string；%d 的 unsigned_abs().to_string
        // + int_field）。宽度按字符计（%s）。
        if precision.is_none() && !star_width && !star_prec {
            if let Some(w) = width {
                if matches!(ch, 'd' | 'i') && matches!(size, FmtSize::None) && !flag_hash {
                    let v = (int_arg!(arg) as i32) as i64;
                    let neg = v < 0;
                    let mag = v.unsigned_abs() as u32;
                    let sign: &str = if neg {
                        "-"
                    } else if flag_plus {
                        "+"
                    } else if flag_space {
                        " "
                    } else {
                        ""
                    };
                    // 10 位足够 u32（i32::MIN 的绝对值 = 2^31）。
                    let mut buf = [0u8; 10];
                    let mut i = buf.len();
                    let mut m = mag;
                    loop {
                        i -= 1;
                        buf[i] = b'0' + (m % 10) as u8;
                        m /= 10;
                        if m == 0 {
                            break;
                        }
                    }
                    let digits = core::str::from_utf8(&buf[i..]).unwrap_or("0");
                    let disp = sign.len() + digits.len();
                    let pad = w.saturating_sub(disp);
                    if flag_zero {
                        // 整数零填充：符号在前，'-' 对填零无效。
                        result.push_str(sign);
                        for _ in 0..pad {
                            result.push('0');
                        }
                        result.push_str(digits);
                    } else if flag_minus {
                        result.push_str(sign);
                        result.push_str(digits);
                        for _ in 0..pad {
                            result.push(' ');
                        }
                    } else {
                        for _ in 0..pad {
                            result.push(' ');
                        }
                        result.push_str(sign);
                        result.push_str(digits);
                    }
                    continue;
                }
            }
        }

        // 整数域的「符号+进制前缀」字节数：零填充必须插在前缀之后
        // （tclsh `%#020d` 6 → `0d000000000000000006`）。非整数转换恒 0。
        let mut int_head = 0usize;
        let formatted = match ch {
            's' => match precision {
                Some(p) => arg.as_str().chars().take(p).collect::<String>(),
                None => arg.as_str().to_string(),
            },
            'd' | 'i' => {
                let (neg, mag) = match size {
                    FmtSize::Wide => match int_l_arg!(arg) {
                        BigOrLit::Lit(v) => (v < 0, v.unsigned_abs().to_string()),
                        BigOrLit::Big(neg, mag) => (neg, mag.to_string()),
                    },
                    _ => {
                        let mut v = int_arg!(arg);
                        match size {
                            FmtSize::H => v = (v as i16) as i64,
                            FmtSize::None => v = (v as i32) as i64,
                            _ => {}
                        }
                        (v < 0, v.unsigned_abs().to_string())
                    }
                };
                let sign = if neg {
                    "-"
                } else if flag_plus {
                    "+"
                } else if flag_space {
                    " "
                } else {
                    ""
                };
                let (f, head) =
                    int_field(sign, "0d", flag_hash, !neg && mag == "0", &mag, precision);
                int_head = head;
                f
            }
            'u' => {
                let mag = match size {
                    FmtSize::Wide => match int_l_arg!(arg) {
                        BigOrLit::Lit(v) if v < 0 => {
                            return fmt_err!(
                                "unsigned bignum format is invalid",
                                "TCL FORMAT BADUNSIGNED"
                            );
                        }
                        BigOrLit::Lit(v) => (v as u64).to_string(),
                        BigOrLit::Big(true, _) => {
                            return fmt_err!(
                                "unsigned bignum format is invalid",
                                "TCL FORMAT BADUNSIGNED"
                            );
                        }
                        BigOrLit::Big(false, mag) => mag.to_string(),
                    },
                    _ => {
                        let v = int_arg!(arg);
                        let uv: u64 = match size {
                            FmtSize::H => (v as u16) as u64,
                            FmtSize::L64 => v as u64,
                            _ => (v as u32) as u64,
                        };
                        uv.to_string()
                    }
                };
                let (f, head) = int_field("", "", false, false, &mag, precision);
                int_head = head;
                f
            }
            'x' | 'X' | 'o' | 'b' => {
                let (neg, mag, zero) = match size {
                    FmtSize::Wide => match int_l_arg!(arg) {
                        BigOrLit::Lit(v) => (v < 0, fmt_base(v.unsigned_abs() as u128, ch), v == 0),
                        BigOrLit::Big(neg, m) => (neg, fmt_base(m, ch), !neg && m == 0),
                    },
                    _ => {
                        let v = int_arg!(arg);
                        let uv: u64 = match size {
                            FmtSize::H => (v as u16) as u64,
                            FmtSize::L64 => v as u64,
                            _ => (v as u32) as u64,
                        };
                        (false, fmt_base(uv as u128, ch), uv == 0)
                    }
                };
                let sign = if neg { "-" } else { "" };
                let prefix = match ch {
                    'x' | 'X' => "0x",
                    'o' => "0o",
                    _ => "0b",
                };
                let (f, head) = int_field(sign, prefix, flag_hash, zero, &mag, precision);
                int_head = head;
                f
            }
            'p' => {
                // %p = 64 位无指针宽度的 `%#x`：恒带 0x 前缀（零值也是
                // `0x0`），+/空格/# 旗标与 h 修饰符之外的 size 无效；
                // `h` 修饰的 %p 在 tclsh 9.1 恒渲染 `0x0`（实测钉形）。
                let s = if size == FmtSize::H {
                    "0".to_string()
                } else {
                    let v = int_arg!(arg);
                    fmt_base((v as u64) as u128, 'x')
                };
                let (f, head) = int_field("", "0x", true, false, &s, precision);
                int_head = head;
                f
            }
            'c' => {
                // 9.1 钉形（oracle 实测，utf-20.1）：Tcl_UniChar 已 32 位，
                // %c 接受完整 Unicode——0x10000 → U+10000 单字符；size 修饰
                // 符不窄化（%hc/%lc 0x10000 均 65536）；负数与 >0x10FFFF
                // → U+FFFD；超 i64 的 bignum 报 ARITH IOVERFLOW（非
                // expected integer）。孤立代理码点经 rtcl-unicode 桥落
                // 内部字符（+0x800，string_surrogate_lone91 钉形：
                // `format %c 0xD93D` eq `"\uD93D"`）。
                let v = match parse_tcl_int_strict(arg.as_str()) {
                    Some(v) => v,
                    None => {
                        if crate::types::bignum::parse_int(arg.as_str().trim()).is_some() {
                            return fmt_err!(
                                "integer value too large to represent",
                                "ARITH IOVERFLOW {integer value too large to represent}"
                            );
                        }
                        // perf-lint:expect(PERF012, reason = "cold error/termination message construction")
                        let msg = format!("expected integer but got \"{}\"", arg.as_str());
                        return fmt_err!(msg, "TCL VALUE NUMBER");
                    }
                };
                // Tcl_GetIntFromObj 的界：[INT_MIN, UINT_MAX]（注意上界是
                // UINT_MAX——2147483648 通过并截断回绕，-2147483649 报错，
                // oracle 实测非对称）；(unsigned)cp > 0x10FFFF → U+FFFD。
                if !(i32::MIN as i64..=(u32::MAX as i64)).contains(&v) {
                    return fmt_err!(
                        "integer value too large to represent",
                        "ARITH IOVERFLOW {integer value too large to represent}"
                    );
                }
                if (0..=0x10FFFF).contains(&v) {
                    rtcl_unicode::surrogate_to_internal(v as u32).to_string()
                } else {
                    '\u{FFFD}'.to_string()
                }
            }
            'f' => {
                let v = fmt_double_value(interp, arg)?;
                let prec = precision.unwrap_or(6);
                let s = if v.is_infinite() {
                    inf_text(v.is_sign_negative(), false)
                } else {
                    let mut s = fmt_fixed_pad(prec, v.abs());
                    if flag_hash && prec == 0 {
                        s.push('.');
                    }
                    s
                };
                apply_sign(v, &s, flag_plus, flag_space)
            }
            'e' | 'E' => {
                let v = fmt_double_value(interp, arg)?;
                let upper = ch == 'E';
                let s = if v.is_infinite() {
                    inf_text(v.is_sign_negative(), upper)
                } else {
                    format_exp(v.abs(), precision.unwrap_or(6), upper, flag_hash)
                };
                apply_sign(v, &s, flag_plus, flag_space)
            }
            'g' | 'G' => {
                let v = fmt_double_value(interp, arg)?;
                let upper = ch == 'G';
                let s = if v.is_infinite() {
                    inf_text(v.is_sign_negative(), upper)
                } else {
                    format_g(v.abs(), precision.unwrap_or(6).max(1), upper, flag_hash)
                };
                apply_sign(v, &s, flag_plus, flag_space)
            }
            _ => unreachable!(),
        };

        // Width padding, by characters. Observed tclsh matrix: with '0'
        // and no infinity, integers zero-fill right (sign first, '-'
        // ignored), strings/chars zero-fill left when '-' is present
        // (right otherwise), and floats zero-fill right unless '-' is
        // given (then left-justify with spaces). Without '0' or for
        // infinity results the fill is spaces.  整数转换带精度时 '0'
        // 旗标失效（C99，tclsh `%08.3llx` 5 → `     005` 空格垫）。
        let is_int = matches!(ch, 'd' | 'i' | 'u' | 'x' | 'X' | 'o' | 'b' | 'p');
        let flag_zero = flag_zero && !(is_int && precision.is_some());
        let w = width.unwrap_or(0);
        let disp = formatted.chars().count();
        if w > disp {
            let pad = w - disp;
            let is_str = matches!(ch, 's' | 'c');
            let is_float = matches!(ch, 'f' | 'e' | 'E' | 'g' | 'G');
            let is_inf = is_float && (formatted.contains("inf") || formatted.contains("INF"));
            let zero_left = is_str && flag_minus;
            if flag_zero && !is_inf && !(is_float && flag_minus) {
                if zero_left {
                    result.push_str(&formatted);
                    for _ in 0..pad {
                        result.push('0');
                    }
                } else if int_head > 0 {
                    // 符号+进制前缀在最前，零填其后再接数字
                    // （`%#020d` 6 → `0d000000000000000006`）。
                    let (head, rest) = formatted.split_at(int_head);
                    result.push_str(head);
                    for _ in 0..pad {
                        result.push('0');
                    }
                    result.push_str(rest);
                } else if formatted.starts_with('-')
                    || formatted.starts_with('+')
                    || formatted.starts_with(' ')
                {
                    let (sign, rest) = formatted.split_at(1);
                    result.push_str(sign);
                    for _ in 0..pad {
                        result.push('0');
                    }
                    result.push_str(rest);
                } else {
                    for _ in 0..pad {
                        result.push('0');
                    }
                    result.push_str(&formatted);
                }
            } else if flag_minus {
                result.push_str(&formatted);
                for _ in 0..pad {
                    result.push(' ');
                }
            } else {
                for _ in 0..pad {
                    result.push(' ');
                }
                result.push_str(&formatted);
            }
        } else {
            result.push_str(&formatted);
        }
    }
    // mem_epoch 归区面（census §1.2 E1）：format 结果 = 分派体内
    // 新鲜串——>16B 缓冲落区 bump，漏斗 Ok 臂提升回堆。
    Ok(Value::from_string_fresh(result))
}

fn apply_sign(v: f64, abs_str: &str, plus: bool, space: bool) -> String {
    if v.is_sign_negative() {
        format!("-{}", abs_str)
    } else if plus {
        format!("+{}", abs_str)
    } else if space {
        format!(" {}", abs_str)
    } else {
        abs_str.to_string()
    }
}

/// Digits beyond this are all zeros for any finite double: the widest
/// exact decimal expansion (a subnormal's) has 1074 fractional digits.
const FMT_FLOAT_MAX_PREC: usize = 1100;

/// `format!("{:.*}", prec, v)` for any precision. Rust's float formatter
/// panics ("Formatting argument out of range") past 65535 digits, so
/// format the head and zero-pad the tail — tclsh honours every precision
/// (`format %.65536f 1.5` is a 65538-char result).
fn fmt_fixed_pad(prec: usize, v: f64) -> String {
    let p = prec.min(FMT_FLOAT_MAX_PREC);
    let mut s = format!("{:.*}", p, v);
    if prec > p {
        s.reserve(prec - p);
        for _ in 0..prec - p {
            s.push('0');
        }
    }
    s
}

/// `format!("{:.*e}", prec, v)` for any precision (zeros pad the mantissa).
fn fmt_exp_pad(prec: usize, v: f64) -> String {
    let p = prec.min(FMT_FLOAT_MAX_PREC);
    let s = format!("{:.*e}", p, v);
    if prec > p {
        if let Some(pos) = s.find('e') {
            let mut out = String::with_capacity(s.len() + prec - p);
            out.push_str(&s[..pos]);
            for _ in 0..prec - p {
                out.push('0');
            }
            out.push_str(&s[pos..]);
            return out;
        }
    }
    s
}

fn format_exp(v: f64, prec: usize, upper: bool, hash: bool) -> String {
    // Rust's {:.*e} is correctly rounded; reassemble with C's exponent
    // layout (sign always present, at least two digits). '#' keeps the
    // decimal point even when the precision is 0 ("1.e+01").
    let s = fmt_exp_pad(prec, v);
    let (mant, exp) = s.split_once('e').unwrap_or((s.as_str(), "0"));
    let expn: i32 = exp.parse().unwrap_or(0);
    let e_char = if upper { 'E' } else { 'e' };
    let mut out = String::with_capacity(mant.len() + 6);
    out.push_str(mant);
    if hash && !mant.contains('.') {
        out.push('.');
    }
    out.push(e_char);
    if expn < 0 {
        out.push('-');
    } else {
        out.push('+');
    }
    let a = expn.unsigned_abs();
    if a < 10 {
        out.push('0');
    }
    out.push_str(&a.to_string());
    out
}

/// Drop trailing zeros from the fraction of a %g result (and a trailing
/// bare '.') unless the caller asked for '#' (keep them).
fn trim_g_fraction(s: String) -> String {
    if let Some(pos) = s.find(['e', 'E']) {
        let (mant, exp) = s.split_at(pos);
        if mant.contains('.') {
            let trimmed = mant.trim_end_matches('0');
            let trimmed = trimmed.strip_suffix('.').unwrap_or(trimmed);
            let mut out = String::with_capacity(mant.len() + exp.len());
            out.push_str(trimmed);
            out.push_str(exp);
            out
        } else {
            s
        }
    } else if s.contains('.') {
        let trimmed = s.trim_end_matches('0');
        trimmed.strip_suffix('.').unwrap_or(trimmed).to_string()
    } else {
        s
    }
}

/// C99 %g: style chosen from the %e exponent X of the value (precision
/// prec-1): %f style with precision prec-1-X when -4 <= X < prec, %e
/// style with precision prec-1 otherwise; trailing fraction zeros dropped
/// unless '#'.
fn format_g(v: f64, prec: usize, upper: bool, hash: bool) -> String {
    if v == 0.0 {
        // Zero never gets the trailing-zero trim (nothing to trim) but the
        // '#' flag keeps a fraction of prec-1 zeros.
        if hash {
            let mut s = String::from("0.");
            for _ in 0..prec.saturating_sub(1) {
                s.push('0');
            }
            s
        } else {
            "0".to_string()
        }
    } else {
        // Only the exponent is read here; FMT_FLOAT_MAX_PREC digits are
        // already the exact value, so the exponent is exact too.
        let s_e = fmt_exp_pad(prec.saturating_sub(1), v);
        let exp: i32 = s_e
            .split_once('e')
            .and_then(|(_, e)| e.parse().ok())
            .unwrap_or(0);
        if exp < -4 || exp >= prec as i32 {
            let s = format_exp(v, prec.saturating_sub(1), upper, hash);
            if hash {
                s
            } else {
                trim_g_fraction(s)
            }
        } else {
            let fp = (prec as i32 - 1 - exp).max(0) as usize;
            let s = fmt_fixed_pad(fp, v);
            if hash {
                if s.contains('.') {
                    s
                } else {
                    format!("{}.", s)
                }
            } else {
                trim_g_fraction(s)
            }
        }
    }
}

// ---------- glob (file pattern matching) ----------

/// -path 前缀的 glob 元字符转义（tclFileName.c PATH_GENERAL 的 prefix
/// DString 段对位：`\\[]*?{}` 逐字前置反斜杠——`-path {[tcl]} *` 的
/// 字面 `[tcl]` 面，filename-11.21.1 oracle 钉形）。
#[cfg(feature = "file")]
fn glob_quote_prefix(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '\\' | '[' | ']' | '*' | '?' | '{' | '}') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(feature = "file")]
fn zipfs_glob_rel(full: &str, base: &str) -> String {
    if base == "//zipfs:/" {
        full.strip_prefix("//zipfs:/").unwrap_or(full).to_string()
    } else if let Some(r) = full.strip_prefix(base).and_then(|r| r.strip_prefix('/')) {
        r.to_string()
    } else {
        full.to_string()
    }
}

#[cfg(feature = "file")]
fn zipfs_glob_pat_segs(pattern: &str) -> Vec<String> {
    let mut segs: Vec<String> = pattern
        .split('/')
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect();
    // Resolve literal "."/".." components in simple patterns.
    let mut out: Vec<String> = Vec::new();
    for seg in segs.drain(..) {
        match seg.as_str() {
            "." => {}
            ".." => {
                out.pop();
            }
            _ => out.push(seg),
        }
    }
    out
}

#[cfg(feature = "file")]
fn zipfs_glob_run(
    interp: &Interp,
    directory: Option<&str>,
    raw_pats: &[String],
    tails: bool,
    allow_dir: bool,
    allow_file: bool,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut push = |s: String| {
        if seen.insert(s.clone()) {
            out.push(s);
        }
    };
    for pat in raw_pats {
        if let Some(dir_raw) = directory {
            let Some(abs_dir) = zipfs_path_of(interp, dir_raw) else {
                continue;
            };
            let raw_norm = dir_raw.trim_end_matches('/');
            let raw_prefix = if raw_norm.is_empty() && dir_raw.starts_with('/') {
                "/"
            } else {
                raw_norm
            };
            let same = abs_dir == raw_prefix
                || (raw_prefix == "/" && abs_dir == "//zipfs:/")
                || (raw_prefix == "//zipfs:/" && abs_dir == "//zipfs:/");
            let pat_segs = zipfs_glob_pat_segs(pat);
            for (full, _is_dir) in interp
                .zipfs
                .glob_match(&abs_dir, &pat_segs, allow_dir, allow_file)
            {
                let rel = zipfs_glob_rel(&full, &abs_dir);
                let rendered = if tails {
                    rel
                } else if same {
                    full
                } else {
                    format!("{}/{}", raw_prefix, rel)
                };
                push(rendered);
            }
        } else {
            let is_zip_pat =
                pat.starts_with("//zipfs:") || (!pat.starts_with('/') && interp.zip_cwd.is_some());
            if !is_zip_pat {
                continue;
            }
            let first_wild = pat
                .char_indices()
                .find(|(_, c)| matches!(c, '*' | '?' | '[' | '{'))
                .map(|(i, _)| i);
            match first_wild {
                Some(pos) => {
                    let slash = pat[..pos].rfind('/');
                    let cut = slash.map(|i| i + 1).unwrap_or(0);
                    let raw_dir = &pat[..cut];
                    let raw_prefix = raw_dir.trim_end_matches('/');
                    let abs_dir = if raw_dir.is_empty() {
                        let cwd = interp
                            .zip_cwd
                            .clone()
                            .unwrap_or_else(|| "//zipfs:/".to_string());
                        crate::zipfs::normalize_zipfs_path(&cwd)
                    } else if raw_prefix.is_empty() {
                        "//zipfs:/".to_string()
                    } else {
                        zipfs_path_of(interp, raw_prefix)
                            .unwrap_or_else(|| crate::zipfs::normalize_zipfs_path(raw_prefix))
                    };
                    let same = !raw_dir.is_empty()
                        && abs_dir == crate::zipfs::normalize_zipfs_path(raw_dir);
                    let pat_segs = zipfs_glob_pat_segs(&pat[cut..]);
                    for (full, _is_dir) in interp
                        .zipfs
                        .glob_match(&abs_dir, &pat_segs, allow_dir, allow_file)
                    {
                        let rel = zipfs_glob_rel(&full, &abs_dir);
                        let rendered = if raw_prefix.is_empty() {
                            rel
                        } else if same {
                            full
                        } else {
                            format!("{}/{}", raw_prefix, rel)
                        };
                        push(rendered);
                    }
                }
                None => {
                    if let Some(zp) = zipfs_path_of(interp, pat) {
                        if let Some(st) = interp.zipfs.stat(&zp) {
                            let ok = (st.is_dir && allow_dir) || (!st.is_dir && allow_file);
                            if ok {
                                push(pat.clone());
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

#[cfg(feature = "file")]
pub fn cmd_glob(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // tclFileName.c Tcl_GlobObjCmd：**无 wrong-args 门**——零 pattern =
    // 选项循环后 i 直达 objc，pattern 循环零迭代 = 空结果（f2/X15
    // 普查钉形：`glob` 成功返回空）。坏 - 词在此报 bad option 面。
    //
    // 选项匹配 = Tcl_GetIndexFromObj（flags=0）：**唯一前缀**即命中
    // （`-dir`→-directory、`-type`→-types、`-nocomplai`→-nocomplain、
    // `-direct`→-directory）；多义 → `ambiguous option`；无命中 →
    // `bad option`；EC 恒 TCL LOOKUP INDEX option <词>（11.43/11.35
    // oracle 钉形 2026-12-14）。
    const GLOB_OPTIONS: [&str; 7] = [
        "-directory",
        "-join",
        "-nocomplain",
        "-path",
        "-tails",
        "-types",
        "--",
    ];
    const GLOB_OPTION_TABLE: &str =
        "must be -directory, -join, -nocomplain, -path, -tails, -types, or --";
    let option_err = |interp: &mut Interp, word: &str, ambiguous: bool| -> Error {
        super::list::set_error_code(interp, &ec::lookup_index_option(word));
        Error::runtime(
            // 文案大小写照抄 Tcl_GetIndexFromObj（ambiguous 前缀变体）。
            if ambiguous {
                format!("ambiguous option \"{}\": {}", word, GLOB_OPTION_TABLE)
            } else {
                format!("bad option \"{}\": {}", word, GLOB_OPTION_TABLE)
            },
            crate::error::ErrorCode::InvalidOp,
        )
    };
    let mut i = 1;
    let mut nocomplain = false;
    let mut join_pats = false;
    let mut directory: Option<String> = None;
    let mut path_prefix: Option<String> = None;
    let mut types: Option<String> = None;
    let mut tails = false;

    while i < args.len() {
        let word = args[i].as_str();
        // GetIndexFromObj 序：精确命中 → 唯一前缀命中 → 两种失败。
        let hit = GLOB_OPTIONS.iter().position(|o| *o == word);
        let (hit, ambiguous) = match hit {
            Some(p) => (Some(p), false),
            None => {
                let matches: Vec<usize> = GLOB_OPTIONS
                    .iter()
                    .enumerate()
                    .filter(|(_, o)| o.starts_with(word))
                    .map(|(p, _)| p)
                    .collect();
                match matches.len() {
                    1 => (Some(matches[0]), false),
                    _ => (None, matches.len() > 1),
                }
            }
        };
        let Some(idx) = hit else {
            // 非 `-` 词 = 首 pattern（GetIndexFromObj 失败后清结果跳出）。
            if !word.starts_with('-') {
                break;
            }
            return Err(option_err(interp, word, ambiguous));
        };
        i += 1;
        match GLOB_OPTIONS[idx] {
            "-nocomplain" => {
                nocomplain = true;
            }
            "-join" => {
                join_pats = true;
            }
            "-directory" => {
                if i >= args.len() {
                    // tclFileName.c:1210-1214（TCL ARGUMENT MISSING）。
                    super::list::set_error_code(interp, ec::TCL_ARGUMENT_MISSING);
                    return Err(Error::wrong_args_msg("missing argument to \"-directory\""));
                }
                if directory.is_some() || path_prefix.is_some() {
                    return Err(Error::wrong_args_msg(if directory.is_some() {
                        "\"-directory\" may only be used once"
                    } else {
                        "\"-directory\" cannot be used with \"-path\""
                    }));
                }
                directory = Some(args[i].as_str().to_string());
                i += 1;
            }
            "-path" => {
                if i >= args.len() {
                    super::list::set_error_code(interp, ec::TCL_ARGUMENT_MISSING);
                    return Err(Error::wrong_args_msg("missing argument to \"-path\""));
                }
                if directory.is_some() || path_prefix.is_some() {
                    // tclFileName.c:1245-1248 原文（9.1 沿用 -dictionary
                    // 措辞——源码即此形，逐字节照抄）。
                    return Err(Error::wrong_args_msg(if path_prefix.is_some() {
                        "\"-path\" may only be used once"
                    } else {
                        "\"-path\" cannot be used with \"-dictionary\""
                    }));
                }
                path_prefix = Some(args[i].as_str().to_string());
                i += 1;
            }
            "-tails" => {
                tails = true;
            }
            "-types" => {
                if i >= args.len() {
                    super::list::set_error_code(interp, ec::TCL_ARGUMENT_MISSING);
                    return Err(Error::wrong_args_msg("missing argument to \"-types\""));
                }
                types = Some(args[i].as_str().to_string());
                i += 1;
            }
            "--" => {
                break;
            }
            _ => unreachable!("option table hit"),
        }
    }
    // tclFileName.c:1280-1287：-tails 必须随 -directory/-path。
    if tails && directory.is_none() && path_prefix.is_none() {
        return Err(Error::runtime(
            "\"-tails\" must be used with either \"-directory\" or \"-path\"",
            crate::error::ErrorCode::InvalidOp,
        ));
    }

    // -path 折算（tclFileName.c endOfForLoop 后段 PATH_GENERAL 对位，
    // filename-11.19/11.21/11.26/11.37-39 oracle 钉形 2026-12-14）：
    //   * 值**无分隔符**（如 `globTest`）→ 整体 = pattern 前缀（glob
    //     元字符转义——C 侧 strpbrk("\\[]*?{}") 逐字加反斜杠），
    //     pathOrDir=NULL（对 CWD glob 模式 `globTest*`），**-tails 被剥**
    //     （C 侧 globFlags &= ~TCL_GLOBMODE_TAILS 同律）；
    //   * 值以分隔符收尾（如 `globTest/`）→ 整体 = directory（尾分隔符
    //     保留，PATH_DIR 形）；
    //   * 其余（如 `globTest/x`）→ 尾段 = pattern 前缀（转义），余部 =
    //     directory；余部自身无分隔符时补尾分隔符（C 侧 strpbrk 判空后
    //     append last[-1]——`/x` → dir="/" 形）。
    // f2/X15 普查钉形（`glob -path /tmp/ x*` → /tmp/x*）保持。
    let mut tails = tails;
    let mut pat_prefix = String::new();
    if let Some(pfx) = path_prefix {
        match pfx.rfind('/') {
            None => {
                // 整体前缀形：目录清空（CWD glob），tails 剥除。
                pat_prefix = glob_quote_prefix(&pfx);
                tails = false;
                directory = None;
            }
            Some(pos) if pos + 1 == pfx.len() => {
                // 尾分隔符形：整体 directory。
                directory = Some(pfx.clone());
            }
            Some(pos) => {
                pat_prefix = glob_quote_prefix(&pfx[pos + 1..]);
                let mut dir = pfx[..pos].to_string();
                if !dir.contains('/') {
                    dir.push('/');
                }
                directory = Some(dir);
            }
        }
    }
    let mut raw_pats: Vec<String> = args[i..].iter().map(|a| a.as_str().to_string()).collect();
    if join_pats && raw_pats.len() > 1 {
        let combined = raw_pats.join("/");
        raw_pats = vec![combined];
    }
    if !pat_prefix.is_empty() {
        for p in raw_pats.iter_mut() {
            *p = format!("{}{}", pat_prefix, p);
        }
    }

    // -types 解码与校验（tclFileName.c:1400-1498）：arg 是 Tcl **列表**，
    // **自尾向前**逐元素（C 侧 while(length--)——多坏元素报表尾首个）：
    //   "readonly"/"hidden" 词、单字母 ∈ rwxbcdpfls、4 字符 = MacOS
    //   type（至多一）、{macintosh type|creator X} 形（至多各一）；
    //   其余 → `bad argument to "-types": <元素>` + TCL ARGUMENT BAD；
    //   MacOS 重复 → `only one MacOS type or creator argument to
    //   "-types" allowed` + TCL ARGUMENT BAD（11.27/11.28/11.29/11.30
    //   oracle 钉形）。
    let types_list: Vec<String> = types
        .as_ref()
        .and_then(|t| Value::from_str(t).as_list())
        .map(|v| v.iter().map(|x| x.as_str().to_string()).collect())
        .unwrap_or_default();
    if types.is_some() {
        let mut mac_type: bool = false;
        let mut mac_creator: bool = false;
        for el in types_list.iter().rev() {
            let n = el.chars().count();
            if el == "readonly" || el == "hidden" {
                continue;
            }
            if n == 1 {
                if matches!(
                    el.as_str(),
                    "r" | "w" | "x" | "b" | "c" | "d" | "p" | "f" | "l" | "s"
                ) {
                    continue;
                }
                super::list::set_error_code(interp, ec::TCL_ARGUMENT_BAD);
                return Err(Error::runtime(
                    format!("bad argument to \"-types\": {}", el),
                    crate::error::ErrorCode::InvalidOp,
                ));
            }
            if n == 4 {
                if mac_type {
                    super::list::set_error_code(interp, ec::TCL_ARGUMENT_BAD);
                    return Err(Error::runtime(
                        "only one MacOS type or creator argument to \"-types\" allowed",
                        crate::error::ErrorCode::InvalidOp,
                    ));
                }
                mac_type = true;
                continue;
            }
            let sublist = Value::from_str(el).as_list();
            let mac_form = sublist.as_ref().is_some_and(|v| {
                v.len() == 3
                    && v[0].as_str() == "macintosh"
                    && (v[1].as_str() == "type" || v[1].as_str() == "creator")
            });
            if mac_form {
                let is_type = sublist
                    .as_ref()
                    .map(|v| v[1].as_str() == "type")
                    .unwrap_or(false);
                if (is_type && mac_type) || (!is_type && mac_creator) {
                    super::list::set_error_code(interp, ec::TCL_ARGUMENT_BAD);
                    return Err(Error::runtime(
                        "only one MacOS type or creator argument to \"-types\" allowed",
                        crate::error::ErrorCode::InvalidOp,
                    ));
                }
                if is_type {
                    mac_type = true;
                } else {
                    mac_creator = true;
                }
                continue;
            }
            super::list::set_error_code(interp, ec::TCL_ARGUMENT_BAD);
            return Err(Error::runtime(
                format!("bad argument to \"-types\": {}", el),
                crate::error::ErrorCode::InvalidOp,
            ));
        }
    }
    let _want_hidden = types_list.iter().any(|t| t == "hidden");

    // ZipFS VFS glob (`//zipfs:` paths, or relative while virtual cwd
    // is inside zipfs).
    let dir_is_zipfs = directory
        .as_deref()
        .is_some_and(|d| zipfs_path_of(interp, d).is_some());
    let any_pat_zipfs = raw_pats
        .iter()
        .any(|p| p.starts_with("//zipfs:") || (!p.starts_with('/') && interp.zip_cwd.is_some()));
    if dir_is_zipfs || any_pat_zipfs {
        let (allow_dir, allow_file) = if types.is_none() || types_list.is_empty() {
            (true, true)
        } else {
            let ty_d = types_list.iter().any(|t| t == "d");
            let ty_f = types_list.iter().any(|t| t == "f");
            if !ty_d && !ty_f {
                (false, false)
            } else {
                (ty_d, ty_f)
            }
        };
        let use_dir = if dir_is_zipfs {
            directory.as_deref()
        } else {
            None
        };
        let matches = zipfs_glob_run(interp, use_dir, &raw_pats, tails, allow_dir, allow_file);
        let _ = nocomplain;
        let vals: Vec<Value> = matches.into_iter().map(|s| Value::from_str(&s)).collect();
        return Ok(Value::from_list(&vals));
    }
    // ── 引擎（tclFileName.c DoGlob + TclGlob 尾处理 + tclUnixFile.c
    // TclMatchFiles/NativeMatchType 对位，filename-12/13/14 族 2026-12-14
    // oracle 逐字节钉形）──
    //   * directory = 字面 pathPtr（**不做模式匹配**——`glob[{Test` 这类
    //     元字符目录名走存在性检查，filename-11.22 事故面）；
    //   * 绝对 pattern 首个 '/' 折成 pathPrefix "/"（TclGlob unix 分支）；
    //   * 段扫描 = 未转义分隔符 / 最外层大括号（SkipToChar：反斜杠引号
    //     + 嵌套层级）；`{a,b}` 交替展开递归；未配对大括号硬错
    //     （EC TCL OPERATION GLOB BALANCE）；
    //   * 无特殊字符段 = 存在性检查（-types 同裁）；特殊段 =
    //     目录枚举匹配（中间段递归仅目录 dirOnly + 尾分隔符保形）；
    //   * matchHiddenPat = 段首点或 `\.`；matchHidden 即**拒非点**
    //     （tclUnixFile.c:374-383 非 macOS 分支）；
    //   * 空 pattern：pathPrefix 在席 = 前缀整体存在性/类型检查；无席 =
    //     "."（首分隔符形 = "/"）；
    //   * 尾分隔符 = 目录匹配 + 结果保尾分隔符（AppendPath 空尾 join 律
    //     ——filename-14.15/14.27-30 事故面）。
    struct GlobTypes {
        perm_readonly: bool,
        perm_r: bool,
        perm_w: bool,
        perm_x: bool,
        perm_hidden: bool,
        ty_block: bool,
        ty_char: bool,
        ty_dir: bool,
        ty_pipe: bool,
        ty_file: bool,
        ty_link: bool,
        ty_sock: bool,
        types_given: bool,
    }

    impl GlobTypes {
        fn from_list(list: Option<&[String]>) -> Self {
            // 空列表 = types **NULL**（tclFileName.c：`if (length == 0)
            // goto skipTypes`——globTypes 不分配，退化为纯存在性裁面；
            // fileName-20.2/20.4 oracle 钉形 2026-12-14）。
            let mut gt = GlobTypes {
                perm_readonly: false,
                perm_r: false,
                perm_w: false,
                perm_x: false,
                perm_hidden: false,
                ty_block: false,
                ty_char: false,
                ty_dir: false,
                ty_pipe: false,
                ty_file: false,
                ty_link: false,
                ty_sock: false,
                types_given: list.is_some_and(|l| !l.is_empty()),
            };
            if let Some(list) = list {
                for t in list {
                    match t.as_str() {
                        "readonly" => gt.perm_readonly = true,
                        "hidden" => gt.perm_hidden = true,
                        "r" => gt.perm_r = true,
                        "w" => gt.perm_w = true,
                        "x" => gt.perm_x = true,
                        "b" => gt.ty_block = true,
                        "c" => gt.ty_char = true,
                        "d" => gt.ty_dir = true,
                        "p" => gt.ty_pipe = true,
                        "f" => gt.ty_file = true,
                        "l" => gt.ty_link = true,
                        "s" => gt.ty_sock = true,
                        _ => {}
                    }
                }
            }
            gt
        }
        fn perm_any(&self) -> bool {
            self.perm_readonly || self.perm_r || self.perm_w || self.perm_x || self.perm_hidden
        }
        fn type_any(&self) -> bool {
            self.ty_block
                || self.ty_char
                || self.ty_dir
                || self.ty_pipe
                || self.ty_file
                || self.ty_link
                || self.ty_sock
        }
        fn dir_only() -> Self {
            GlobTypes {
                perm_readonly: false,
                perm_r: false,
                perm_w: false,
                perm_x: false,
                perm_hidden: false,
                ty_block: false,
                ty_char: false,
                ty_dir: true,
                ty_pipe: false,
                ty_file: false,
                ty_link: false,
                ty_sock: false,
                types_given: true,
            }
        }
    }

    /// NativeMatchType（tclUnixFile.c:447-545 对位）：无位 = 存在性
    /// （lstat 语义——断链存在）；perm 组 AND（stat 跟随；readonly =
    /// 无写位；hidden = 名首点）；类型组 OR（stat 跟随的 b/c/d/p/f/s +
    /// lstat 的 l 特例——`-types f` 即 S_ISREG，FIFO 不算 f）。
    fn glob_native_match_type(
        host: &dyn crate::host::HostFs,
        path: &str,
        name: &str,
        gt: &GlobTypes,
        enc: &str,
    ) -> bool {
        let hpath = path_to_host_enc(path, enc);
        if !gt.perm_any() && !gt.type_any() {
            if !gt.types_given {
                return host.stat_full(&hpath, false).is_ok();
            }
            // -types 位全零（如 `-types {}`）：C 侧两 if 全跳 → 恒匹配。
            return true;
        }
        if gt.perm_any() {
            let Ok(st) = host.stat_full(&hpath, true) else {
                return false;
            };
            // readonly = **无任何写位**（C 侧 mode & S_IWUSR|S_IWGRP|
            // S_IWOTH 判，非 access 探针）。
            if gt.perm_readonly && (st.mode & 0o222) != 0 {
                return false;
            }
            if gt.perm_r && !st.readable {
                return false;
            }
            if gt.perm_w && !st.writable {
                return false;
            }
            if gt.perm_x && !st.executable {
                return false;
            }
            if gt.perm_hidden && !name.starts_with('.') {
                return false;
            }
        }
        if gt.type_any() {
            let mode_bits = host
                .stat_full(&hpath, true)
                .map(|st| st.mode & 0xF000)
                .unwrap_or(0);
            let ok = (gt.ty_block && mode_bits == 0x6000)
                || (gt.ty_char && mode_bits == 0x2000)
                || (gt.ty_dir && mode_bits == 0x4000)
                || (gt.ty_pipe && mode_bits == 0x1000)
                || (gt.ty_sock && mode_bits == 0xC000)
                || (gt.ty_file && mode_bits == 0x8000);
            if !ok && gt.ty_link {
                // lstat 特例（断链 -types l 面——tclUnixFile.c:555-560）。
                if let Ok(st) = host.stat_full(&hpath, false) {
                    if st.is_link {
                        return true;
                    }
                }
            }
            if !ok {
                return false;
            }
        }
        true
    }

    fn glob_join(prefix: &str, name: &str) -> String {
        if prefix.is_empty() {
            name.to_string()
        } else if prefix.ends_with('/') {
            format!("{}{}", prefix, name)
        } else {
            format!("{}/{}", prefix, name)
        }
    }

    /// MatchInDirectory 目录枚举面（tclUnixFile.c TclMatchFiles 对位）。
    fn glob_match_in_dir(
        host: &dyn crate::host::HostFs,
        dir: Option<&str>,
        section: &str,
        gt: &GlobTypes,
        enc: &str,
    ) -> Vec<String> {
        let prefix = dir.unwrap_or("");
        let list_at = if prefix.is_empty() { "." } else { prefix };
        let host_list_at = path_to_host_enc(list_at, enc);
        let mut entries = match host.list_dir(&host_list_at) {
            Ok(rd) => rd,
            Err(_) => return Vec::new(),
        };
        // matchHiddenPat = 段首点或 `\.`（tclUnixFile.c:364-365）；
        // matchHidden 即拒非点（:374-383 非 macOS 分支）。
        let match_hidden_pat = section.starts_with('.') || section.starts_with("\\.");
        let match_hidden = match_hidden_pat || gt.perm_hidden;
        // rtcl 的 list_dir 不含 `.`/`..`，matchHidden 时补射（readdir
        // 天然在列）。
        if match_hidden {
            entries.insert(0, ".".to_string());
            entries.insert(1, "..".to_string());
        }
        let mut out = Vec::new();
        for name in entries {
            let name = host_to_tcl_enc(&name, enc);
            if name.starts_with('.') {
                if !match_hidden {
                    continue;
                }
            } else if match_hidden {
                continue;
            }
            if !crate::interp::util::glob_match(section, &name) {
                continue;
            }
            let full = glob_join(prefix, &name);
            if !glob_native_match_type(host, &full, &name, gt, enc) {
                continue;
            }
            out.push(full);
        }
        out
    }

    /// SkipToChar（tclFileName.c 对位）：反斜杠引号 + 大括号嵌套层级
    /// （level = C 侧 int——可负，`} ` 过量只减不拒），从 `from` 起找
    /// 首个 0 层的 `target`；返回其偏位或 None（串尽）。
    fn glob_skip_to_char(s: &[char], from: usize, target: char) -> Option<usize> {
        let mut quoted = false;
        let mut level: isize = 0;
        for (off, &c) in s.iter().enumerate().skip(from) {
            if quoted {
                quoted = false;
                continue;
            }
            if level == 0 && c == target {
                return Some(off);
            }
            if c == '{' {
                level += 1;
            } else if c == '}' {
                level -= 1;
            } else if c == '\\' {
                quoted = true;
            }
        }
        None
    }

    /// 大括号交替元素切分（SkipToChar ','）：0 层未转义逗号为界。
    fn glob_brace_alts(s: &[char]) -> Vec<String> {
        let mut elems = Vec::new();
        let mut start = 0usize;
        let mut i = 0usize;
        while i <= s.len() {
            match glob_skip_to_char(s, i, ',') {
                Some(pos) => {
                    elems.push(s[start..pos].iter().collect());
                    i = pos + 1;
                    start = i;
                }
                None => {
                    elems.push(s[start..].iter().collect());
                    break;
                }
            }
        }
        elems
    }

    /// 段与 pathPtr 的拼接（DoGlob 尾部 joinedPtr 律：pathPtr==NULL =
    /// 段原样（相对）；有 prefix = 补分隔符拼接）。
    fn glob_join_section(path: Option<&str>, sec: &str) -> String {
        match path {
            None => sec.to_string(),
            Some(p) => glob_join(p, sec),
        }
    }

    /// DoGlob 递归。大括号失配 → Err(消息)。
    #[allow(clippy::too_many_arguments)]
    fn glob_do(
        host: &dyn crate::host::HostFs,
        path: Option<&str>,
        pattern: &str,
        gt: &GlobTypes,
        out: &mut Vec<String>,
        enc: &str,
    ) -> std::result::Result<(), &'static str> {
        // 1) 头部分隔符消耗（未转义 '/' 与转义 "\/" 同为段界——C 侧
        //    leading 律）。首分隔符旗标供空 pattern 的 "." / "/" 裁定。
        let started_with_sep = pattern.starts_with('/') || pattern.starts_with("\\/");
        let mut rest = pattern;
        loop {
            if let Some(r) = rest.strip_prefix('/') {
                rest = r;
            } else if let Some(r) = rest.strip_prefix("\\/") {
                rest = r;
            } else {
                break;
            }
        }
        let chars: Vec<char> = rest.chars().collect();
        // 2) 段扫描：首个未转义分隔符或最外层大括号对。
        let mut quoted = false;
        let mut open: Option<usize> = None;
        let mut close: Option<usize> = None;
        let mut sec_end = chars.len();
        let mut i = 0usize;
        while i < chars.len() {
            let c = chars[i];
            if quoted {
                quoted = false;
            } else if c == '\\' {
                quoted = true;
                if i + 1 < chars.len() && chars[i + 1] == '/' {
                    sec_end = i;
                    break;
                }
            } else if c == '/' {
                sec_end = i;
                break;
            } else if c == '{' {
                open = Some(i);
                match glob_skip_to_char(&chars, i + 1, '}') {
                    Some(pos) => {
                        close = Some(pos);
                        sec_end = pos + 1;
                        break;
                    }
                    None => return Err("unmatched open-brace in file name"),
                }
            } else if c == '}' {
                return Err("unmatched close-brace in file name");
            }
            i += 1;
        }
        if i >= chars.len() {
            sec_end = chars.len();
        }
        // 3) 大括号交替展开（前缀 + 元素 + 后缀 逐元素递归）。
        if let (Some(oi), Some(ci)) = (open, close) {
            let prefix: String = chars[..oi].iter().collect();
            let after: String = chars[ci + 1..].iter().collect();
            let elems = glob_brace_alts(&chars[oi + 1..ci]);
            for elem in elems {
                let newpat = format!("{}{}{}", prefix, elem, after);
                glob_do(host, path, &newpat, gt, out, enc)?;
            }
            return Ok(());
        }
        let sec: String = chars[..sec_end].iter().collect();
        let has_special = sec
            .chars()
            .any(|c| matches!(c, '*' | '[' | ']' | '?' | '\\'));
        if sec_end < chars.len() {
            // 段后有分隔符（sec_end 指向 '/' 或成对转义的反斜杠）。
            let tail: String = if chars[sec_end] == '\\' {
                chars[sec_end + 2..].iter().collect()
            } else {
                chars[sec_end + 1..].iter().collect()
            };
            if has_special {
                // 中间段 = dirOnly 目录匹配后逐目录递归（DoGlob 中段律）。
                let subs = glob_match_in_dir(host, path, &sec, &GlobTypes::dir_only(), enc);
                for sub in subs {
                    glob_do(host, Some(&sub), &tail, gt, out, enc)?;
                }
            } else {
                let joined = glob_join_section(path, &sec);
                glob_do(host, Some(&joined), &tail, gt, out, enc)?;
            }
            return Ok(());
        }
        // 4) 段尽。
        if has_special {
            out.extend(glob_match_in_dir(host, path, &sec, gt, enc));
            return Ok(());
        }
        // 无特殊字符段 = 存在性检查（-types 同裁）。path 与段皆空 →
        // "."（首分隔符形 = "/"）；path 在席段空 = **尾分隔符形**
        // （AppendPath 空尾 join 律——`glob globTest/*/` 的结果保 `/`）。
        let joined = if let Some(p) = path {
            if sec.is_empty() {
                format!("{}{}", p, if p.ends_with('/') { "" } else { "/" })
            } else {
                glob_join_section(path, &sec)
            }
        } else if sec.is_empty() {
            if started_with_sep {
                "/".to_string()
            } else {
                ".".to_string()
            }
        } else {
            sec.clone()
        };
        let name = joined
            .rsplit('/')
            .find(|s| !s.is_empty())
            .unwrap_or(&joined);
        if glob_native_match_type(host, &joined, name, gt, enc) {
            out.push(joined);
        }
        Ok(())
    }

    let gt = GlobTypes::from_list(types.as_ref().map(|_| types_list.as_slice()));
    let glob_enc = interp.channels.system_encoding.clone();
    let host = interp.host.host_fs.as_ref();
    let mut results: Vec<Value> = Vec::new();
    for raw_pattern in &raw_pats {
        let mut matched: Vec<String> = Vec::new();
        // TclGlob 前端：无 pathPrefix 且 pattern 首字符单 '/'（非 "//"）
        // → 折成 pathPrefix "/" + 余段（TclGlob unix 分支对位）。
        let (gpath, gpat): (Option<String>, &str) = if directory.is_none()
            && raw_pattern.starts_with('/')
            && !raw_pattern.starts_with("//")
        {
            (Some("/".to_string()), &raw_pattern[1..])
        } else {
            (directory.clone(), raw_pattern.as_str())
        };
        if gpat.is_empty() {
            if let Some(p) = &gpath {
                // 空 pattern + pathPrefix 在席 = 前缀整体存在性/类型检查
                // （TclGlob 空形：types 缺 = FSAccess 存在性；有 = 全裁）。
                let name = p.rsplit('/').find(|s| !s.is_empty()).unwrap_or(p);
                if glob_native_match_type(host, p, name, &gt, &glob_enc) {
                    matched.push(p.clone());
                }
                for pstr in matched {
                    let s = if tails {
                        glob_tail_strip(&pstr, gpath.as_deref(), false)
                    } else {
                        pstr
                    };
                    results.push(Value::from_str(&s));
                }
                continue;
            }
        }
        match glob_do(host, gpath.as_deref(), gpat, &gt, &mut matched, &glob_enc) {
            Ok(()) => {}
            Err(msg) => {
                super::list::set_error_code(interp, ec::TCL_OPERATION_GLOB_BALANCE);
                return Err(Error::runtime(msg, crate::error::ErrorCode::InvalidOp));
            }
        }
        for p in matched {
            let s = if tails {
                glob_tail_strip(&p, gpath.as_deref(), gpat.starts_with('/'))
            } else {
                p
            };
            results.push(Value::from_str(&s));
        }
    }

    // 9.1 glob 契约：无匹配 = 空结果不报错（oracle 实测，同上）。
    Ok(Value::from_list_cached(results))
}

/// -tails 的前缀剥除（TclGlob 尾处理对位：prefixLen = 前缀长 +（尾非
/// 分隔符时 +1）；结果与前缀等长 = "."（pattern 首分隔符形 = "/"））。
#[cfg(feature = "file")]
fn glob_tail_strip(s: &str, prefix: Option<&str>, pat_starts_sep: bool) -> String {
    let Some(pre) = prefix else {
        return s.to_string();
    };
    let mut prefix_len = pre.len();
    if prefix_len > 0 && !pre.ends_with('/') {
        prefix_len += 1;
    }
    if s.len() == prefix_len {
        return if pat_starts_sep {
            "/".to_string()
        } else {
            ".".to_string()
        };
    }
    s[prefix_len.min(s.len())..].to_string()
}

#[cfg(not(feature = "file"))]
pub fn cmd_glob(_interp: &mut Interp, _args: &[Value]) -> Result<Value> {
    Err(Error::runtime(
        "glob: not available without 'file' feature",
        crate::error::ErrorCode::InvalidOp,
    ))
}

// ═══════════════════════════════════════════════════════════════════════════════
// Tests
// ═══════════════════════════════════════════════════════════════════════════════

#[cfg(all(test, feature = "file"))]
mod tests {
    use super::*;
    use crate::interp::Interp;
    use std::io::Write;

    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn unique_name(prefix: &str) -> String {
        let c = COUNTER.fetch_add(1, Ordering::Relaxed);
        format!("{}_{}_{}", prefix, std::process::id(), c)
    }

    fn make_temp_file() -> std::path::PathBuf {
        let dir = std::env::temp_dir();
        let path = dir.join(unique_name("rtcl_test"));
        let mut f = std::fs::File::create(&path).unwrap();
        f.write_all(b"hello").unwrap();
        drop(f);
        path
    }

    fn make_temp_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir();
        let path = dir.join(unique_name("rtcl_test_dir"));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn cleanup(p: &std::path::Path) {
        let _ = std::fs::remove_file(p);
        let _ = std::fs::remove_dir_all(p);
    }

    // ── file existence/type tests ─────────────────────────────────────────────

    #[test]
    fn test_file_exists() {
        let mut interp = Interp::new();
        let path = make_temp_file();
        interp
            .set_var("_p", Value::from_str(&path.to_string_lossy()))
            .unwrap();
        let result = interp.eval("file exists $_p").unwrap();
        assert_eq!(result.as_str(), "1");
        cleanup(&path);
    }

    #[test]
    fn test_file_isfile() {
        let mut interp = Interp::new();
        let path = make_temp_file();
        interp
            .set_var("_p", Value::from_str(&path.to_string_lossy()))
            .unwrap();
        let result = interp.eval("file isfile $_p").unwrap();
        assert_eq!(result.as_str(), "1");
        cleanup(&path);
    }

    #[test]
    fn test_file_isdirectory() {
        let mut interp = Interp::new();
        let path = make_temp_dir();
        interp
            .set_var("_p", Value::from_str(&path.to_string_lossy()))
            .unwrap();
        let result = interp.eval("file isdirectory $_p").unwrap();
        assert_eq!(result.as_str(), "1");
        cleanup(&path);
    }

    #[test]
    fn test_file_type_file() {
        let mut interp = Interp::new();
        let path = make_temp_file();
        interp
            .set_var("_p", Value::from_str(&path.to_string_lossy()))
            .unwrap();
        let result = interp.eval("file type $_p").unwrap();
        assert_eq!(result.as_str(), "file");
        cleanup(&path);
    }

    #[test]
    fn test_file_type_directory() {
        let mut interp = Interp::new();
        let path = make_temp_dir();
        interp
            .set_var("_p", Value::from_str(&path.to_string_lossy()))
            .unwrap();
        let result = interp.eval("file type $_p").unwrap();
        assert_eq!(result.as_str(), "directory");
        cleanup(&path);
    }

    // ── file access tests ─────────────────────────────────────────────────────

    #[test]
    fn test_file_readable() {
        let mut interp = Interp::new();
        let path = make_temp_file();
        interp
            .set_var("_p", Value::from_str(&path.to_string_lossy()))
            .unwrap();
        let result = interp.eval("file readable $_p").unwrap();
        assert_eq!(result.as_str(), "1");
        cleanup(&path);
    }

    #[test]
    fn test_file_writable() {
        let mut interp = Interp::new();
        let path = make_temp_file();
        interp
            .set_var("_p", Value::from_str(&path.to_string_lossy()))
            .unwrap();
        let result = interp.eval("file writable $_p").unwrap();
        assert_eq!(result.as_str(), "1");
        cleanup(&path);
    }

    #[test]
    fn test_file_readable_nonexistent() {
        let mut interp = Interp::new();
        let result = interp.eval("file readable /nonexistent/path/xyz").unwrap();
        assert_eq!(result.as_str(), "0");
    }

    // ── file path manipulation tests ──────────────────────────────────────────

    #[test]
    fn test_file_extension() {
        let mut interp = Interp::new();
        let result = interp.eval("file extension /path/to/file.txt").unwrap();
        assert_eq!(result.as_str(), ".txt");
    }

    #[test]
    fn test_file_extension_no_ext() {
        let mut interp = Interp::new();
        let result = interp.eval("file extension /path/to/file").unwrap();
        assert_eq!(result.as_str(), "");
    }

    #[test]
    fn test_file_tail() {
        let mut interp = Interp::new();
        let result = interp.eval("file tail /path/to/file.txt").unwrap();
        assert_eq!(result.as_str(), "file.txt");
    }

    #[test]
    fn test_file_dirname() {
        let mut interp = Interp::new();
        let result = interp.eval("file dirname /path/to/file.txt").unwrap();
        assert_eq!(result.as_str(), "/path/to");
    }

    #[test]
    fn test_file_rootname() {
        let mut interp = Interp::new();
        let result = interp.eval("file rootname /path/to/file.txt").unwrap();
        assert_eq!(result.as_str(), "/path/to/file");
    }

    #[test]
    fn test_file_split() {
        let mut interp = Interp::new();
        let result = interp.eval("file split /a/b/c").unwrap();
        // Should return a list
        assert!(result.as_str().contains("a"));
    }

    #[test]
    fn test_file_join() {
        let mut interp = Interp::new();
        let result = interp.eval("file join a b c").unwrap();
        // Result depends on OS separator
        assert!(!result.as_str().is_empty());
    }

    #[test]
    fn test_file_separator() {
        let mut interp = Interp::new();
        let result = interp.eval("file separator").unwrap();
        // Should be "/" on Unix, "\\" on Windows
        #[cfg(unix)]
        assert_eq!(result.as_str(), "/");
        #[cfg(windows)]
        assert_eq!(result.as_str(), "\\");
    }

    // ── file metadata tests ───────────────────────────────────────────────────

    #[test]
    fn test_file_size() {
        let mut interp = Interp::new();
        let path = make_temp_file();
        interp
            .set_var("_p", Value::from_str(&path.to_string_lossy()))
            .unwrap();
        let result = interp.eval("file size $_p").unwrap();
        assert_eq!(result.as_str(), "5"); // "hello" is 5 bytes
        cleanup(&path);
    }

    #[test]
    fn test_file_atime() {
        let mut interp = Interp::new();
        let path = make_temp_file();
        interp
            .set_var("_p", Value::from_str(&path.to_string_lossy()))
            .unwrap();
        let result = interp.eval("file atime $_p").unwrap();
        // Should be a unix timestamp (positive integer)
        let ts: i64 = result.as_str().parse().unwrap();
        assert!(ts > 0);
        cleanup(&path);
    }

    #[test]
    fn test_file_mtime() {
        let mut interp = Interp::new();
        let path = make_temp_file();
        interp
            .set_var("_p", Value::from_str(&path.to_string_lossy()))
            .unwrap();
        let result = interp.eval("file mtime $_p").unwrap();
        // Should be a unix timestamp (positive integer)
        let ts: i64 = result.as_str().parse().unwrap();
        assert!(ts > 0);
        cleanup(&path);
    }

    #[test]
    fn test_file_stat() {
        let mut interp = Interp::new();
        let path = make_temp_file();
        interp
            .set_var("_p", Value::from_str(&path.to_string_lossy()))
            .unwrap();
        interp.eval("file stat $_p mystat").unwrap();
        // Check that array elements were set using set var syntax
        let size = interp.eval("set mystat(size)").unwrap();
        assert_eq!(size.as_str(), "5");
        let ftype = interp.eval("set mystat(type)").unwrap();
        assert_eq!(ftype.as_str(), "file");
        cleanup(&path);
    }

    // ── file operations tests ─────────────────────────────────────────────────

    #[test]
    fn test_file_mkdir() {
        let mut interp = Interp::new();
        let dir = std::env::temp_dir().join(unique_name("rtcl_mkdir_test"));
        interp
            .set_var("_d", Value::from_str(&dir.to_string_lossy()))
            .unwrap();
        interp.eval("file mkdir $_d").unwrap();
        assert!(dir.is_dir());
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn test_file_delete() {
        let mut interp = Interp::new();
        let path = make_temp_file();
        interp
            .set_var("_p", Value::from_str(&path.to_string_lossy()))
            .unwrap();
        interp.eval("file delete $_p").unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn test_file_delete_force() {
        let mut interp = Interp::new();
        let dir = make_temp_dir();
        // Create a file inside the directory
        let file = dir.join("inner.txt");
        let mut f = std::fs::File::create(&file).unwrap();
        f.write_all(b"inner").unwrap();

        interp
            .set_var("_d", Value::from_str(&dir.to_string_lossy()))
            .unwrap();
        interp.eval("file delete -force $_d").unwrap();
        assert!(!dir.exists());
    }

    #[test]
    fn test_file_rename() {
        let mut interp = Interp::new();
        let path = make_temp_file();
        let new_path = path.with_extension("renamed");
        interp
            .set_var("_p", Value::from_str(&path.to_string_lossy()))
            .unwrap();
        interp
            .set_var("_q", Value::from_str(&new_path.to_string_lossy()))
            .unwrap();
        interp.eval("file rename $_p $_q").unwrap();
        assert!(!path.exists());
        assert!(new_path.exists());
        cleanup(&new_path);
    }

    #[test]
    fn test_file_copy() {
        let mut interp = Interp::new();
        let path = make_temp_file();
        let new_path = path.with_extension("copied");
        interp
            .set_var("_p", Value::from_str(&path.to_string_lossy()))
            .unwrap();
        interp
            .set_var("_q", Value::from_str(&new_path.to_string_lossy()))
            .unwrap();
        interp.eval("file copy $_p $_q").unwrap();
        assert!(path.exists());
        assert!(new_path.exists());
        cleanup(&path);
        cleanup(&new_path);
    }

    #[test]
    fn test_file_tempfile() {
        let mut interp = Interp::new();
        // A channel on the new file (tclsh); the path comes back in the
        // variable given.
        let channel = interp.eval("file tempfile _tmpname").unwrap();
        assert!(interp
            .eval(&format!("fconfigure {}", channel.as_str()))
            .is_ok());
        let name = interp.get_var("_tmpname").unwrap().as_str().to_string();
        let path = std::path::Path::new(&name);
        assert!(path.exists());
        interp.eval(&format!("close {}", channel.as_str())).unwrap();
        cleanup(path);
    }

    #[test]
    fn test_file_owned() {
        let mut interp = Interp::new();
        let path = make_temp_file();
        interp
            .set_var("_p", Value::from_str(&path.to_string_lossy()))
            .unwrap();
        let result = interp.eval("file owned $_p").unwrap();
        // Should be 1 since we created the file
        assert_eq!(result.as_str(), "1");
        cleanup(&path);
    }

    #[test]
    fn test_file_normalize() {
        let mut interp = Interp::new();
        let path = make_temp_file();
        interp
            .set_var("_p", Value::from_str(&path.to_string_lossy()))
            .unwrap();
        let result = interp.eval("file normalize $_p").unwrap();
        // Normalized path should be absolute - check it exists and is not empty
        let normalized = result.as_str();
        assert!(!normalized.is_empty());
        // On Windows, it should contain a drive letter like "C:"
        // On Unix, it should start with '/'
        #[cfg(unix)]
        assert!(normalized.starts_with('/'));
        #[cfg(windows)]
        assert!(normalized.contains(':'));
        cleanup(&path);
    }

    // ── file lstat tests ──────────────────────────────────────────────────────

    #[test]
    fn test_file_lstat() {
        let mut interp = Interp::new();
        let path = make_temp_file();
        interp
            .set_var("_p", Value::from_str(&path.to_string_lossy()))
            .unwrap();
        interp.eval("file lstat $_p st").unwrap();
        let size = interp.eval("set st(size)").unwrap();
        assert_eq!(size.as_str(), "5");
        let ftype = interp.eval("set st(type)").unwrap();
        assert_eq!(ftype.as_str(), "file");
        let mtime = interp.eval("set st(mtime)").unwrap();
        let ts: i64 = mtime.as_str().parse().unwrap();
        assert!(ts > 0);
        cleanup(&path);
    }

    // ── file copy -force / rename -force tests ────────────────────────────────

    #[test]
    fn test_file_copy_no_force_existing_target() {
        let mut interp = Interp::new();
        let src = make_temp_file();
        let dst = src.with_extension("copy_target");
        std::fs::write(&dst, b"existing").unwrap();
        interp
            .set_var("_s", Value::from_str(&src.to_string_lossy()))
            .unwrap();
        interp
            .set_var("_d", Value::from_str(&dst.to_string_lossy()))
            .unwrap();
        // Without -force, should fail when target exists
        let result = interp.eval("file copy $_s $_d");
        assert!(result.is_err());
        cleanup(&src);
        cleanup(&dst);
    }

    #[test]
    fn test_file_copy_force_overwrites() {
        let mut interp = Interp::new();
        let src = make_temp_file();
        let dst = src.with_extension("copy_force_target");
        std::fs::write(&dst, b"old content").unwrap();
        interp
            .set_var("_s", Value::from_str(&src.to_string_lossy()))
            .unwrap();
        interp
            .set_var("_d", Value::from_str(&dst.to_string_lossy()))
            .unwrap();
        interp.eval("file copy -force $_s $_d").unwrap();
        let content = std::fs::read_to_string(&dst).unwrap();
        assert_eq!(content, "hello");
        cleanup(&src);
        cleanup(&dst);
    }

    #[test]
    fn test_file_rename_no_force_existing_target() {
        let mut interp = Interp::new();
        let src = make_temp_file();
        let dst = src.with_extension("rename_target");
        std::fs::write(&dst, b"existing").unwrap();
        interp
            .set_var("_s", Value::from_str(&src.to_string_lossy()))
            .unwrap();
        interp
            .set_var("_d", Value::from_str(&dst.to_string_lossy()))
            .unwrap();
        let result = interp.eval("file rename $_s $_d");
        assert!(result.is_err());
        cleanup(&src);
        cleanup(&dst);
    }

    #[test]
    fn test_file_rename_force_overwrites() {
        let mut interp = Interp::new();
        let src = make_temp_file();
        let dst = src.with_extension("rename_force_target");
        std::fs::write(&dst, b"old").unwrap();
        interp
            .set_var("_s", Value::from_str(&src.to_string_lossy()))
            .unwrap();
        interp
            .set_var("_d", Value::from_str(&dst.to_string_lossy()))
            .unwrap();
        interp.eval("file rename -force $_s $_d").unwrap();
        assert!(!src.exists());
        let content = std::fs::read_to_string(&dst).unwrap();
        assert_eq!(content, "hello");
        cleanup(&dst);
    }

    // ── file link tests ───────────────────────────────────────────────────────

    #[test]
    fn test_file_link_hard() {
        let mut interp = Interp::new();
        let src = make_temp_file();
        let link_path = src.with_extension("hardlink");
        interp
            .set_var("_link", Value::from_str(&link_path.to_string_lossy()))
            .unwrap();
        interp
            .set_var("_src", Value::from_str(&src.to_string_lossy()))
            .unwrap();
        interp.eval("file link -hard $_link $_src").unwrap();
        assert!(link_path.exists());
        let content = std::fs::read_to_string(&link_path).unwrap();
        assert_eq!(content, "hello");
        cleanup(&src);
        cleanup(&link_path);
    }

    // ── file mkdir multiple directories ───────────────────────────────────────

    #[test]
    fn test_file_mkdir_multiple() {
        let mut interp = Interp::new();
        let base = std::env::temp_dir();
        let d1 = base.join(unique_name("rtcl_mkd1"));
        let d2 = base.join(unique_name("rtcl_mkd2"));
        interp
            .set_var("_d1", Value::from_str(&d1.to_string_lossy()))
            .unwrap();
        interp
            .set_var("_d2", Value::from_str(&d2.to_string_lossy()))
            .unwrap();
        interp.eval("file mkdir $_d1 $_d2").unwrap();
        assert!(d1.is_dir());
        assert!(d2.is_dir());
        let _ = std::fs::remove_dir(&d1);
        let _ = std::fs::remove_dir(&d2);
    }

    // ── file delete multiple files ────────────────────────────────────────────

    #[test]
    fn test_file_delete_multiple() {
        let mut interp = Interp::new();
        let p1 = make_temp_file();
        let p2 = p1.with_extension("del2");
        std::fs::write(&p2, b"x").unwrap();
        interp
            .set_var("_a", Value::from_str(&p1.to_string_lossy()))
            .unwrap();
        interp
            .set_var("_b", Value::from_str(&p2.to_string_lossy()))
            .unwrap();
        interp.eval("file delete $_a $_b").unwrap();
        assert!(!p1.exists());
        assert!(!p2.exists());
    }

    // ── file extension edge cases ─────────────────────────────────────────────

    #[test]
    fn test_file_extension_double_dot() {
        let mut interp = Interp::new();
        let result = interp.eval("file extension /path/file.tar.gz").unwrap();
        assert_eq!(result.as_str(), ".gz");
    }

    #[test]
    fn test_file_extension_hidden_file() {
        let mut interp = Interp::new();
        let result = interp.eval("file extension /path/.hidden").unwrap();
        // Tcl 9.1 oracle: file extension /path/.hidden -> .hidden
        assert_eq!(result.as_str(), ".hidden");
    }

    // ── file rootname edge cases ──────────────────────────────────────────────

    #[test]
    fn test_file_rootname_no_ext() {
        let mut interp = Interp::new();
        let result = interp.eval("file rootname myfile").unwrap();
        assert_eq!(result.as_str(), "myfile");
    }

    // ── file bad subcommand ───────────────────────────────────────────────────

    #[test]
    fn test_file_bad_subcommand() {
        let mut interp = Interp::new();
        let result = interp.eval("file bogus /path");
        assert!(result.is_err());
        // 9.1 oracle 钉形：file 是 ensemble——坏子命令报
        // unknown or ambiguous subcommand（8.6 为 "bad option"）。
        let msg = format!("{}", result.unwrap_err());
        assert!(msg.contains("unknown or ambiguous subcommand"));
        assert!(msg.contains("must be atime"));
    }

    // ── file stat array fields ────────────────────────────────────────────────

    #[test]
    fn test_file_stat_atime_field() {
        let mut interp = Interp::new();
        let path = make_temp_file();
        interp
            .set_var("_p", Value::from_str(&path.to_string_lossy()))
            .unwrap();
        interp.eval("file stat $_p fs").unwrap();
        let atime = interp.eval("set fs(atime)").unwrap();
        let ts: i64 = atime.as_str().parse().unwrap();
        assert!(ts > 0);
        cleanup(&path);
    }

    // ── glob tests ────────────────────────────────────────────────────────────

    #[test]
    fn test_glob_star() {
        let dir = make_temp_dir();
        std::fs::File::create(dir.join("alpha.txt")).unwrap();
        std::fs::File::create(dir.join("beta.txt")).unwrap();
        std::fs::File::create(dir.join("gamma.rs")).unwrap();
        let mut interp = Interp::new();
        let dstr = dir.to_string_lossy().replace('\\', "/");
        let result = interp
            .eval(&format!("glob -directory {{{}}} -- *.txt", dstr))
            .unwrap();
        let items = result.as_list().unwrap();
        assert_eq!(items.len(), 2);
        cleanup(&dir);
    }

    #[test]
    fn test_glob_double_star_recursive() {
        let dir = make_temp_dir();
        let sub = dir.join("sub");
        let sub2 = sub.join("deep");
        std::fs::create_dir_all(&sub2).unwrap();
        std::fs::File::create(dir.join("top.rs")).unwrap();
        std::fs::File::create(sub.join("mid.rs")).unwrap();
        std::fs::File::create(sub2.join("low.rs")).unwrap();
        std::fs::File::create(sub2.join("low.txt")).unwrap();
        let mut interp = Interp::new();
        let dstr = dir.to_string_lossy().replace('\\', "/");
        let result = interp
            .eval(&format!(
                "glob -nocomplain -directory {{{}}} -- **/*.rs",
                dstr
            ))
            .unwrap();
        let items = result.as_list().unwrap();
        // D-26：tclsh 的 ** 只是两个 *（无递归）——**/*.rs 命中
        // sub/mid.rs 一项（tclsh 8.6.17 实测同形）。
        assert_eq!(
            items.len(),
            1,
            "got: {:?}",
            items.iter().map(|v| v.as_str()).collect::<Vec<_>>()
        );
        cleanup(&dir);
    }

    #[test]
    fn test_glob_nocomplain_empty() {
        let dir = make_temp_dir();
        let mut interp = Interp::new();
        let dstr = dir.to_string_lossy().replace('\\', "/");
        let result = interp
            .eval(&format!(
                "glob -nocomplain -directory {{{}}} -- *.nonexistent",
                dstr
            ))
            .unwrap();
        assert_eq!(result.as_str(), "");
        cleanup(&dir);
    }

    #[test]
    fn test_glob_error_no_match() {
        // 9.1 glob 契约（oracle 实测 2026-12-10）：无匹配 = 空结果
        // 不报错（原形钉 error——9.1 起恒空表）。
        let dir = make_temp_dir();
        let mut interp = Interp::new();
        let dstr = dir.to_string_lossy().replace('\\', "/");
        let result = interp.eval(&format!("glob -directory {{{}}} -- *.nonexistent", dstr));
        assert!(result.is_ok());
        assert_eq!(result.unwrap().as_str(), "");
        cleanup(&dir);
    }
}

// ── encoding 命令（D-29 宽表）──────────────────────────────────────

/// 字节串（每字符一字节）→ Vec<u8>。
fn byte_str_to_bytes(data: &str) -> Vec<u8> {
    data.chars().map(|c| (c as u32 & 0xFF) as u8).collect()
}

/// Vec<u8> → 字节串（每字节一个 0..255 的字符）。
#[allow(dead_code)]
fn bytes_to_byte_str(bytes: &[u8]) -> String {
    // convertto 结果 = ByteArray，串表示 = 逐字节 Latin-1（oracle
    // 实跑钉形 2026-12-14：utf-8 编码结果 5AC3A0C280 的串面回读即
    // 5A E0 80——byte array 串面每字节一字）。
    bytes.iter().map(|&b| b as char).collect()
}

/// Tcl path string -> host filesystem UTF-8 path string under the current
/// system encoding (`encoding system`). Tcl converts the string rep to
/// native bytes via the system encoding; on UTF-8 systems that is identity.
pub fn path_to_host_enc(path: &str, enc: &str) -> String {
    let e = enc.trim();
    if e.eq_ignore_ascii_case("utf-8")
        || e.eq_ignore_ascii_case("identity")
        || e.eq_ignore_ascii_case("binary")
    {
        return path.to_string();
    }
    match crate::encoding::encode_checked(path, e) {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(s) => s,
            Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
        },
        Err(_) => path.to_string(),
    }
}

/// Host filesystem path string -> Tcl path string decoded under the current
/// system encoding (directory entry names / glob results).
pub fn host_to_tcl_enc(host: &str, enc: &str) -> String {
    let e = enc.trim();
    if e.eq_ignore_ascii_case("utf-8")
        || e.eq_ignore_ascii_case("identity")
        || e.eq_ignore_ascii_case("binary")
    {
        return host.to_string();
    }
    match crate::encoding::decode_prof(host.as_bytes(), e, crate::encoding::EncProfile::Replace) {
        Ok(s) => s,
        Err((_, p)) => p,
    }
}

/// -failindex 变量写入（EncodingConvertfromObjCmd/…toObjCmd 的
/// Tcl_ObjSetVar2 面）：成功写 -1（TclNewIndexObj(TCL_INDEX_NONE)），
/// 转换失败写失败位（decode = 字节位、encode = 字符位）。写失败按
/// TCL_LEAVE_ERR_MSG 律上报。
fn set_failindex(interp: &mut Interp, var: Option<&str>, index: Option<usize>) -> Result<()> {
    if let Some(name) = var {
        let v = match index {
            Some(i) => Value::from_int(i as i64),
            None => Value::from_int(-1),
        };
        interp.set_var(name, v)?;
    }
    Ok(())
}

pub fn cmd_encoding(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(Error::wrong_args_with_usage(
            "encoding",
            2,
            args.len(),
            "subcommand ?arg ...?",
        ));
    }
    let resolve = |w: &str| -> Result<&'static str> {
        // 9.1 名册（tclCmdAH.c tclEncodingImplMap：convertfrom/
        // convertto/dirs/names/profiles/system/user——f2/X15 普查）。
        const SUBS: &[&str] = &[
            "convertfrom",
            "convertto",
            "dirs",
            "names",
            "profiles",
            "system",
            "user",
        ];
        let hits: Vec<&str> = SUBS.iter().filter(|s| s.starts_with(w)).copied().collect();
        match hits.len() {
            1 => Ok(hits[0]),
            _ => {
                let joined = match SUBS.len() {
                    1 => SUBS[0].to_string(),
                    2 => format!("{} or {}", SUBS[0], SUBS[1]),
                    _ => format!(
                        "{}, or {}",
                        SUBS[..SUBS.len() - 1].join(", "),
                        SUBS[SUBS.len() - 1]
                    ),
                };
                Err(Error::Msg(format!(
                    "unknown or ambiguous subcommand \"{}\": must be {}",
                    w, joined
                )))
            }
        }
    };
    match resolve(args[1].as_str())? {
        "names" => {
            // EncodingNamesObjCmd（tclCmdAH.c）：objc>1 → WrongNumArgs
            // NULL = should be "encoding names"（f2/X15 普查钉形）。
            if args.len() > 2 {
                return Err(Error::wrong_args_with_usage(
                    "encoding names",
                    2,
                    args.len(),
                    "",
                ));
            }
            Ok(Value::from_list(
                &crate::encoding::NAMES
                    .iter()
                    .map(|e| Value::from_str(e))
                    .collect::<Vec<_>>(),
            ))
        }
        "profiles" => {
            // EncodingProfilesObjCmd：objc>1 → WrongNumArgs NULL；结果 =
            // encodingProfiles 表（tclEncoding.c:201-205，字母序）。
            if args.len() > 2 {
                return Err(Error::wrong_args_with_usage(
                    "encoding profiles",
                    2,
                    args.len(),
                    "",
                ));
            }
            Ok(Value::from_list(&[
                Value::from_str("replace"),
                Value::from_str("strict"),
                Value::from_str("tcl8"),
            ]))
        }
        "user" => {
            // EncodingUserObjCmd（tclCmdAH.c:876-887；unix 面 =
            // Tcl_GetEncodingNameFromEnvironment——locale 推导，与
            // initial_system_encoding 同一 env 面）。WrongNumArgs 的
            // message 为 ""（非 NULL）→ 尾空格保留：
            // should be "encoding user "（字节照抄，f2/X15 普查）。
            if args.len() > 2 {
                return Err(Error::wrong_args_msg(
                    "wrong # args: should be \"encoding user \"",
                ));
            }
            Ok(Value::from_str(&crate::encoding::initial_system_encoding()))
        }
        "system" => {
            // safe interp 限设（tclEncoding.c：Tcl_IsSafe && objc>2 →
            // should be "encoding system"——safe-11.2 钉形：safe 子 interp
            // 经 invokehidden 的 encoding system <名> 不可改设）。
            if interp.sub.is_safe && args.len() > 2 {
                return Err(Error::wrong_args_with_usage(
                    "encoding system",
                    2,
                    args.len(),
                    "",
                ));
            }
            if args.len() > 3 {
                return Err(Error::wrong_args_with_usage(
                    "encoding system",
                    2,
                    args.len(),
                    "?encoding?",
                ));
            }
            if args.len() == 3 {
                let name = args[2].as_str();
                if name.is_empty() {
                    // 9.1 面：`encoding system {}` 重置回 tcl 固定兜底
                    // iso8859-1（oracle 钉形：C.utf8 启动 utf-8 下重置 →
                    // iso8859-1，与 locale 推导值无关）。
                    interp.channels.set_system_encoding("iso8859-1");
                    return Ok(Value::empty());
                }
                if !crate::encoding::known(name) {
                    super::list::set_error_code(interp, &ec::lookup_encoding(&name));
                    return Err(Error::Msg(format!("unknown encoding \"{}\"", name)));
                }
                // 改设作用域（oracle 钉形）：convertfrom/convertto 缺省
                // 编码随之；**新建**通道捕获新值；既有通道（含 std 三通道）
                // 不变。wasm 侧 initial_system_encoding 恒 utf-8。
                interp.channels.set_system_encoding(name);
                return Ok(Value::empty());
            }
            Ok(Value::from_str(&interp.channels.system_encoding.clone()))
        }
        "dirs" => {
            if args.len() > 3 {
                return Err(Error::wrong_args_with_usage(
                    "encoding dirs",
                    2,
                    args.len(),
                    "?dirList?",
                ));
            }
            if args.len() == 3 {
                // Tcl_SetEncodingSearchPath 律（tclCmdAH.c:756-765，N2
                // 2026-12-14）：非法 list → "expected directory list but
                // got \"%s\"" + TCL OPERATION ENCODING BADPATH；合法 =
                // **回显 dirList**（EncodingDirsObjCmd 的 SetObjResult
                // dirListObj 支）。
                let list = match Value::from_str(args[2].as_str()).as_list_strict() {
                    Ok(l) => l,
                    Err(_) => {
                        super::list::set_error_code(interp, ec::TCL_OPERATION_ENCODING_BADPATH);
                        return Err(Error::Msg(format!(
                            "expected directory list but got \"{}\"",
                            args[2].as_str()
                        )));
                    }
                };
                interp.channels.encoding_dirs = args[2].as_str().to_string();
                // tclsh 的 encoding dirs 是进程级搜索路径：同步 .enc 表
                // 后端并清空已加载缓存。
                let dirs: Vec<String> = list.iter().map(|v| v.as_str().to_string()).collect();
                crate::encoding::set_table_dirs(&dirs);
                return Ok(args[2].clone());
            }
            // getter = Tcl_GetEncodingSearchPath（存的列表对象原样回）——
            // rtcl 存的是列表形字符串，按**列表值**回（原 from_list 单元
            // 包裹 = 87b69745be 的 {\{not\ a\ list /temp} 双包裹钉形）。
            Ok(Value::from_str(&interp.channels.encoding_dirs.clone()))
        }
        "convertfrom" | "convertto" => {
            let from = args[1].as_str().ends_with("from");
            let sub = if from { "convertfrom" } else { "convertto" };
            // 9.1 双形（oracle 钉形）：`?enc? data`（缺省 = 系统编码）与
            // 单 data 形。无参错形 = 平面头（ensemble 面 wrong-args，与
            // f2/X15 普查一致）；选项吃尽后无 encoding+data 对 =
            // **成员头** `::tcl::encoding::<sub>`（成员内 numArgsError，
            // EncodingConvertParseOptions objv[0] 面）。
            let head = interp
                .ns_split_head
                .clone()
                .unwrap_or_else(|| format!("encoding {sub}"));
            let usage = format!(
                "wrong # args: should be \"{head} ?-profile profile? \
                 ?-failindex var? encoding data\" or \"{head} data\""
            );
            let member_usage = format!(
                "wrong # args: should be \"::tcl::encoding::{sub} \
                 ?-profile profile? ?-failindex var? encoding data\" or \
                 \"::tcl::encoding::{sub} data\""
            );
            // 选项解析（tclCmdAH.c EncodingConvertParseOptions 律：
            // -profile/-failindex 在 encoding 名之前、可重复（后者胜）；
            // 选项词吃尽即报 bad option、值吃尽无 encoding+data 对报
            // wrong # args）。
            let rest = &args[2..];
            if rest.is_empty() {
                return Err(Error::Msg(usage));
            }
            let mut profile = crate::encoding::EncProfile::Strict;
            let mut fail_var: Option<String> = None;
            if rest.len() >= 2 {
                let mut i = 0usize;
                while i < rest.len() - 2 {
                    let which = match rest[i].as_str() {
                        "-profile" => 0u8,
                        "-failindex" => 1u8,
                        other => {
                            super::list::set_error_code(interp, &ec::lookup_index_option(other));
                            return Err(Error::Msg(format!(
                                "bad option \"{}\": must be -profile or -failindex",
                                other
                            )));
                        }
                    };
                    i += 1;
                    if i == rest.len() - 2 {
                        return Err(Error::Msg(member_usage));
                    }
                    let val = rest[i].as_str();
                    match which {
                        0 => {
                            profile = match crate::encoding::profile_from_name(val) {
                                Some(p) => p,
                                None => {
                                    super::list::set_error_code(interp, ec::TCL_ENCODING_PROFILE);
                                    return Err(Error::Msg(format!(
                                        "bad profile name \"{}\": must be replace, strict, or tcl8",
                                        val
                                    )));
                                }
                            };
                        }
                        _ => fail_var = Some(val.to_string()),
                    }
                    i += 1;
                }
            }
            let name = match rest.len() {
                1 => interp.channels.system_encoding.clone(),
                _ => rest[rest.len() - 2].as_str().to_string(),
            };
            if !crate::encoding::known(&name) {
                super::list::set_error_code(interp, &ec::lookup_encoding(&name));
                return Err(Error::Msg(format!("unknown encoding \"{}\"", name)));
            }
            let data_val = &rest[rest.len() - 1];
            let data = data_val.as_str();
            if !from {
                // 字节级读落地（rep 纯度面，pin5 then_enc oracle 钉形：
                // no-rep match 变量经 encoding convertto → string 1）。
                data_val.materialize_str_rep();
            } else if data_val.bytes_rep().is_none() {
                // convertfrom 数据参 = 字节串（Tcl_GetBytesFromObj 律）：
                // **串**实参 >0xFF 码点报 `expected code point values below
                // 0xff but value at byte offset <i> was 0x<cp>`（EC
                // TCL VALUE BYTES）；byte-array 实参（testbytestring 面）
                // 原始字节直取**无判废**（GetBytes 的 ByteArray 分支）。
                for (i, c) in data.chars().enumerate() {
                    let cp = rtcl_unicode::internal_to_external_cp(c);
                    if cp > 0xFF {
                        super::list::set_error_code(interp, ec::TCL_VALUE_BYTES);
                        return Err(Error::Msg(format!(
                            "expected code point values below 0xff but value at byte offset {i} was 0x{cp:x}"
                        )));
                    }
                }
            }
            if from {
                // byte-array 实参 = 原始字节直取（lenient 串表示不经
                // 重映射——testbytestring 0x80-0x9F 面字节保真）。
                let bytes = match data_val.bytes_rep() {
                    Some(b) => b.to_vec(),
                    None => byte_str_to_bytes(data),
                };
                match crate::encoding::decode_prof(&bytes, &name, profile) {
                    Ok(s) => {
                        set_failindex(interp, fail_var.as_deref(), None)?;
                        Ok(Value::from_str(&s))
                    }
                    Err((e, partial)) => {
                        if let Some(var) = fail_var.as_deref() {
                            // -failindex 面：转换错误不报错——返回已解码
                            // 前缀 + 失败字节位（oracle fiDecPart 钉形）。
                            set_failindex(interp, Some(var), Some(e.index()))?;
                            Ok(Value::from_str(&partial))
                        } else {
                            super::list::set_error_code(interp, &e.error_code());
                            Err(Error::Msg(e.message()))
                        }
                    }
                }
            } else {
                match crate::encoding::encode_prof(data, &name, profile) {
                    Ok(bytes) => {
                        set_failindex(interp, fail_var.as_deref(), None)?;
                        Ok(Value::from_bytes(bytes))
                    }
                    Err((e, partial)) => {
                        if let Some(var) = fail_var.as_deref() {
                            // encode 失败位 = **源 UTF-8 字节偏**（C
                            // errorLocation = nBytesProcessed——源已消费字
                            // 节数 = 失败字符的首字节偏；消息面仍字符位
                            // ——Tcl_NumUtfChars 律）。
                            let byte_off = data
                                .char_indices()
                                .nth(e.index())
                                .map(|(bi, _)| bi)
                                .unwrap_or(data.len());
                            set_failindex(interp, Some(var), Some(byte_off))?;
                            Ok(Value::from_bytes(partial))
                        } else {
                            super::list::set_error_code(interp, &e.error_code());
                            Err(Error::Msg(e.message()))
                        }
                    }
                }
            }
        }
        _ => unreachable!(),
    }
}

#[cfg(test)]
macro_rules! fixture_tests {
    ($data:expr, $( $(#[$m:meta])* $name:ident => $tag:literal ),* $(,)?) => {
        $(
            $(#[$m])*
            #[test]
            fn $name() { $crate::interp::commands::io::run_fixture($data, $tag); }
        )*
    };
}
#[cfg(test)]
pub(crate) use fixture_tests;

#[cfg(test)]
mod test_support {
    use crate::interp::Interp;
    use crate::value::Value;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    pub fn run_fixture(data: &str, tag: &str) {
        for line in data.lines() {
            let mut parts = line.splitn(4, '\t');
            if parts.next() != Some(tag) {
                continue;
            }
            let op = parts.next().unwrap();
            let script = parts.next().unwrap();
            let want = parts.next().unwrap_or("");
            match op {
                "e" | "x" | "m" | "c" => {
                    let result = Interp::new().eval(script);
                    match op {
                        "e" => assert_eq!(result.unwrap().as_str(), want, "case: {script}"),
                        "x" => assert!(result.is_err(), "case: {script}"),
                        "c" => assert!(result.unwrap().as_str().contains(want), "case: {script}"),
                        _ => assert!(
                            result.unwrap_err().to_string().contains(want),
                            "case: {script}"
                        ),
                    }
                }
                "p" | "d" | "f" | "n" => {
                    let c = COUNTER.fetch_add(1, Ordering::Relaxed);
                    let p = std::env::temp_dir().join(format!(
                        "rtcl_{}_{}_{}",
                        op,
                        std::process::id(),
                        c
                    ));
                    match op {
                        "p" | "n" => std::fs::write(&p, b"hello").unwrap(),
                        "d" => std::fs::create_dir_all(&p).unwrap(),
                        _ => {
                            let _ = std::fs::remove_file(&p);
                        }
                    }
                    let mut interp = Interp::new();
                    interp
                        .set_var("_p", Value::from_str(&p.to_string_lossy()))
                        .unwrap();
                    let result = interp.eval(script).unwrap();
                    if op == "n" {
                        assert!(result.as_str().parse::<i64>().unwrap() > 0);
                    } else {
                        assert_eq!(result.as_str(), want, "case: {script}");
                    }
                    let _ = std::fs::remove_file(&p);
                    let _ = std::fs::remove_dir_all(&p);
                }
                _ => unreachable!(),
            }
        }
    }
}
#[cfg(test)]
pub(crate) use test_support::run_fixture;
