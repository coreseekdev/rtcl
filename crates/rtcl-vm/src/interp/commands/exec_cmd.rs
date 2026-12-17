//! exec command — subprocess execution with output capture.
//!
//! Tcl `exec` runs one or more subprocesses with I/O redirections and
//! returns the collected standard output.

use crate::error::{Error, ErrorCode, Result};
use crate::host::{
    BytesFd, ExecCommand, ExecIoError, FdMode, HostFd, HostFdFs, HostProcess, JobState, NullFd,
};
use crate::interp::Interp;
use crate::value::Value;

use crate::interp::error_code as ec;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[cfg(all(unix, not(target_arch = "wasm32")))]
mod tty {
    use std::sync::atomic::{AtomicBool, Ordering};

    pub static TSTP: AtomicBool = AtomicBool::new(false);
    pub static INT: AtomicBool = AtomicBool::new(false);

    extern "C" fn on_tstp(_: libc::c_int) {
        TSTP.store(true, Ordering::SeqCst);
    }
    extern "C" fn on_int(_: libc::c_int) {
        INT.store(true, Ordering::SeqCst);
    }

    pub struct Guard {
        old_tstp: libc::sighandler_t,
        old_int: libc::sighandler_t,
    }

    impl Guard {
        pub fn install() -> Self {
            let old_tstp =
                unsafe { libc::signal(libc::SIGTSTP, on_tstp as *const () as libc::sighandler_t) };
            let old_int =
                unsafe { libc::signal(libc::SIGINT, on_int as *const () as libc::sighandler_t) };
            Self { old_tstp, old_int }
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            unsafe {
                libc::signal(libc::SIGTSTP, self.old_tstp);
                libc::signal(libc::SIGINT, self.old_int);
            }
        }
    }
}

fn exec_err_str(msg: impl std::fmt::Display) -> Error {
    Error::runtime(msg.to_string(), ErrorCode::Io)
}

/// The redirection operator a word of `exec` begins with, and the rest of
/// the word: tclsh's target may be attached (`>/dev/null`, `2>>file`,
/// `<<value`) or come as the next word.  Longest operator first, so `>>`
/// is not `>` writing to a file named `>x`.
fn redirect_op(word: &str) -> Option<(&'static str, &str)> {
    const OPS: [&str; 16] = [
        "2>@1", "2>>@", "2>>", "2>@", "2>", "<<", ">>&@", ">>&", ">>@", ">>", ">&@", ">&", ">@",
        ">", "<@", "<",
    ];
    OPS.iter()
        .find_map(|op| word.strip_prefix(op).map(|rest| (*op, rest)))
}

/// A usage error of `exec`, with the errorCode tclsh raises it with.
fn exec_usage_error(interp: &mut Interp, msg: impl Into<String>, code: &str) -> Error {
    super::list::set_error_code(interp, code);
    Error::runtime(msg.into(), ErrorCode::Generic)
}

/// A pipe as two files: for two streams that must share it (`2>@1`, `|&`)
/// — with two `Stdio::piped()` the output would come out as all of one
/// stream and then all of the other, not as written.
#[cfg(unix)]
fn pipe_files() -> std::io::Result<(std::fs::File, std::fs::File)> {
    use std::os::unix::io::FromRawFd;
    let mut fds = [0; 2];
    // SAFETY: `fds` holds the two ints `pipe` writes.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: both descriptors are fresh and owned from here on.
    unsafe {
        Ok((
            std::fs::File::from_raw_fd(fds[0]),
            std::fs::File::from_raw_fd(fds[1]),
        ))
    }
}

/// How a child finished, for `exec`'s report.
#[derive(Debug, Clone, Copy)]
pub enum ExitKind {
    Ok,
    Code(i32),
    #[allow(dead_code)]
    Signal(i32),
}

#[cfg(unix)]
pub(crate) fn exit_kind(status: &std::process::ExitStatus) -> ExitKind {
    use std::os::unix::process::ExitStatusExt;
    if let Some(sig) = status.signal() {
        return ExitKind::Signal(sig);
    }
    match status.code() {
        Some(0) | None => ExitKind::Ok,
        Some(c) => ExitKind::Code(c),
    }
}

#[cfg(not(unix))]
pub(crate) fn exit_kind(status: &std::process::ExitStatus) -> ExitKind {
    match status.code() {
        Some(0) | None => ExitKind::Ok,
        Some(c) => ExitKind::Code(c),
    }
}

/// A child's output as text, the way tclsh reads it: the pipe is a channel
/// in the system encoding (UTF-8) with `auto` translation.  Valid UTF-8
/// passes; every other byte is one character with the byte's value
/// (`printf 'A\377B'` is `AÿB`); a CR LF pair and a lone CR are each one
/// newline.
fn tcl_output_text(bytes: Vec<u8>) -> String {
    let bytes = if bytes.contains(&b'\r') {
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'\r' {
                out.push(b'\n');
                i += 1;
                if i < bytes.len() && bytes[i] == b'\n' {
                    i += 1;
                }
            } else {
                out.push(bytes[i]);
                i += 1;
            }
        }
        out
    } else {
        bytes
    };
    let mut text = String::with_capacity(bytes.len());
    let mut rest = bytes.as_slice();
    loop {
        match std::str::from_utf8(rest) {
            Ok(s) => {
                text.push_str(s);
                return text;
            }
            Err(e) => {
                let good = e.valid_up_to();
                if let Ok(s) = std::str::from_utf8(&rest[..good]) {
                    text.push_str(s);
                }
                // tclsh 的通道解码（system encoding utf-8）：坏字节 =
                // U+FFFD 替换（exec-21.1/21.2——曾按 latin1 单字节
                // 落字，a\xE9b 应为 a\uFFFDb）。
                text.push('\u{fffd}');
                rest = &rest[good + 1..];
            }
        }
    }
}

/// tclsh's signal report for a child that died from `sig`: the name and
/// the description (Tcl_SignalId / Tcl_SignalMsg, as 8.6.17 gives them on
/// Linux; the signals it does not know are `unknown signal`).
#[cfg(unix)]
pub(crate) fn signal_text(sig: i32) -> (&'static str, &'static str) {
    match sig {
        1 => ("SIGHUP", "hangup"),
        2 => ("SIGINT", "interrupt"),
        3 => ("SIGQUIT", "quit signal"),
        4 => ("SIGILL", "illegal instruction"),
        5 => ("SIGTRAP", "trace trap"),
        6 => ("SIGABRT", "SIGABRT"),
        7 => ("SIGBUS", "bus error"),
        8 => ("SIGFPE", "floating-point exception"),
        9 => ("SIGKILL", "kill signal"),
        10 => ("SIGUSR1", "user-defined signal 1"),
        11 => ("SIGSEGV", "segmentation violation"),
        12 => ("SIGUSR2", "user-defined signal 2"),
        13 => ("SIGPIPE", "write on pipe with no readers"),
        14 => ("SIGALRM", "alarm clock"),
        15 => ("SIGTERM", "software termination signal"),
        24 => ("SIGXCPU", "exceeded CPU time limit"),
        25 => ("SIGXFSZ", "exceeded file size limit"),
        26 => ("SIGVTALRM", "virtual time alarm"),
        27 => ("SIGPROF", "profiling alarm"),
        29 => ("SIGIO", "input/output possible on file"),
        30 => ("SIGPWR", "power-fail restart"),
        31 => ("SIGSYS", "bad argument to system call"),
        _ => ("unknown signal", "unknown signal"),
    }
}

/// Hand the children of a pipeline that failed after some stage had
/// already been spawned over to the background reaper.  Dropping a `Child`
/// neither kills nor waits, so a child simply left behind is a zombie;
/// tclsh neither kills nor blocks here either — it detaches them
/// (`Tcl_DetachPids`) and the next exec reaps whatever has exited.
fn detach_children(interp: &mut Interp, children: &mut Vec<std::process::Child>) {
    for c in children.iter() {
        process_register(c.id());
    }
    interp.background_children.append(children);
}

/// Stop and reap every child of a pipeline whose output could not be
/// read: they are still running against a pipe nobody will drain.
fn kill_and_reap(children: &mut [std::process::Child]) {
    for child in children {
        let _ = child.kill();
        if let Ok(st) = child.wait() {
            process_record_exit(child.id(), exit_kind(&st));
        }
    }
}

/// Hand a `<<` string to the child from a helper thread. Written from the
/// parent it filled the pipe (64KiB) and the parent — not yet reading the
/// child's output — waited for it forever: `exec tr x y << [string
/// repeat x 200000]` never returned.
fn feed_stdin(mut stdin: std::process::ChildStdin, bytes: Vec<u8>) {
    std::thread::spawn(move || {
        use std::io::Write;
        let _ = stdin.write_all(&bytes);
        // Dropping stdin closes the pipe, so the child reads EOF.
    });
}

/// Read a child's stdout and stderr to EOF, both at once.
///
/// Draining stdout first and stderr after deadlocks as soon as the child
/// writes more than a pipe's worth to stderr while its stdout is still
/// open (the child blocks on stderr, the parent waits for stdout's EOF):
/// `exec sh -c {echo OUT; head -c 66000 /dev/zero | tr '\0' E >&2}` hung.
/// `poll(2)` on both descriptors, a non-blocking amount at a time.
#[cfg(unix)]
fn drain_both(
    mut stdout: std::process::ChildStdout,
    mut stderr: std::process::ChildStderr,
) -> std::io::Result<(Vec<u8>, Vec<u8>)> {
    use std::os::unix::io::AsRawFd;

    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut fds = [
        libc::pollfd {
            fd: stdout.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        },
        libc::pollfd {
            fd: stderr.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        },
    ];
    let mut buf = [0u8; 65536];
    let mut open = 2usize;
    while open > 0 {
        let rc = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, -1) };
        if rc < 0 {
            let e = std::io::Error::last_os_error();
            if e.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        for (i, sink) in [(0usize, &mut out), (1usize, &mut err)] {
            if fds[i].fd < 0 || fds[i].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) == 0
            {
                continue;
            }
            let n = if i == 0 {
                stdout.read(&mut buf)
            } else {
                stderr.read(&mut buf)
            };
            match n {
                Ok(0) => {
                    fds[i].fd = -1;
                    open -= 1;
                }
                Ok(k) => sink.extend_from_slice(&buf[..k]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }
    Ok((out, err))
}

/// Where `poll(2)` is not there: stdout, then stderr (the deadlock above
/// stays possible on such a platform).
#[cfg(not(unix))]
fn drain_both(
    mut stdout: std::process::ChildStdout,
    mut stderr: std::process::ChildStderr,
) -> std::io::Result<(Vec<u8>, Vec<u8>)> {
    let mut out = Vec::new();
    let mut err = Vec::new();
    stdout.read_to_end(&mut out)?;
    stderr.read_to_end(&mut err)?;
    Ok((out, err))
}

/// Read a pipeline's captured output until the last child closes it; a
/// failure reaps the children first.  `merged` is the read end of a pipe
/// both streams share (`2>@1`), standing in for the child's stdout.
fn collect_output(
    interp: &mut Interp,
    children: &mut [std::process::Child],
    merged: Option<std::fs::File>,
    output_encoding: Option<&str>,
) -> std::result::Result<(String, String), Error> {
    fn read_all<R: Read>(mut r: R) -> std::io::Result<Vec<u8>> {
        let mut v = Vec::new();
        r.read_to_end(&mut v)?;
        Ok(v)
    }
    fn read_failed(
        interp: &mut Interp,
        children: &mut [std::process::Child],
        e: std::io::Error,
    ) -> Error {
        kill_and_reap(children);
        super::io::posix_error(interp, "couldn't read the command's output".to_string(), &e)
    }
    if let Some(f) = merged {
        return read_all(f)
            .map(|v| (exec_output_text(v, output_encoding), String::new()))
            .map_err(|e| read_failed(interp, children, e));
    }
    let last = children.last_mut().unwrap();
    let bytes = match (last.stdout.take(), last.stderr.take()) {
        (Some(o), Some(e)) => drain_both(o, e),
        (Some(o), None) => read_all(o).map(|v| (v, Vec::new())),
        (None, Some(e)) => read_all(e).map(|v| (Vec::new(), v)),
        (None, None) => Ok((Vec::new(), Vec::new())),
    };
    bytes
        .map(|(o, e)| (exec_output_text(o, output_encoding), tcl_output_text(e)))
        .map_err(|e| read_failed(interp, children, e))
}

/// exec 输出解码（通道面）：`-encoding enc` 经 encoding 表解码
/// （exec-22.0——iso2022-jp 等表编码走 encoding convertfrom 同源）；
/// 缺省/utf-8 = UTF-8 解码 + CRLF 归一。
fn exec_output_text(bytes: Vec<u8>, output_encoding: Option<&str>) -> String {
    match output_encoding {
        Some(enc) if enc != "utf-8" => match crate::encoding::decode_checked(&bytes, enc) {
            Ok(text) => text,
            Err(_) => tcl_output_text(bytes),
        },
        _ => tcl_output_text(bytes),
    }
}

/// `exec ?-ignorestderr? ?-keepnewline? ?--? cmd ?arg ...? ?| cmd ...? ?redirections?`
impl Interp {
    /// Reap finished background `exec &` children without blocking.
    /// （tcl::process 表同步：终态观察 → purge=1 / autopurge 即摘。）
    pub(crate) fn reap_background_children(&mut self) {
        process_reap_background_with(self, &mut |_, _| {});
    }

    /// Remember a background child's exit status for a later `wait` —
    /// the handle is dropped on reap, the status need not be.
    pub(crate) fn note_child_status(&mut self, pid: u32, status: std::process::ExitStatus) {
        if self.child_status.len() >= 4096 {
            self.child_status.clear();
        }
        self.child_status.insert(pid, raw_status(status));
    }
}

/// A process's exit status for `wait`: the exit code, or `128 + signal`
/// when a signal ended it (the raw wait status would be the code in bits
/// 8–15 — 768 for an exit of 3).
#[cfg(unix)]
pub(crate) fn raw_status(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status
        .code()
        .or_else(|| status.signal().map(|s| 128 + s))
        .unwrap_or(0)
}

#[cfg(not(unix))]
pub(crate) fn raw_status(status: std::process::ExitStatus) -> i32 {
    status.code().unwrap_or(0)
}

pub fn cmd_exec(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    interp.reap_background_children();
    if args.len() < 2 {
        // Bare: the registry's usage text completes it (tclsh: `exec
        // ?-option ...? arg ?arg ...?`).
        return Err(Error::wrong_args(args[0].as_str(), 2, args.len()));
    }

    // Host-backed exec（rogo）：外部命令是 wasm，所有 I/O 走 fd 表。
    // 没有注入 HostExec 的 rtcl-cli 仍走下面的原生 std 路径。
    if interp.host_exec().is_some() {
        return cmd_exec_host(interp, args);
    }

    // Parse switches: exactly, and anything else is refused by tclsh's
    // index-lookup error.
    const SWITCHES: [&str; 4] = ["-ignorestderr", "-keepnewline", "-encoding", "--"];
    let switch_table: Vec<String> = SWITCHES.iter().map(|o| o.to_string()).collect();
    let mut i = 1;
    let mut ignore_stderr = false;
    let mut keep_newline = false;
    let mut output_encoding: Option<String> = None;
    while i < args.len() {
        let word = args[i].as_str();
        if !word.starts_with('-') {
            break;
        }
        let which = super::misc::index_in_table(word, &switch_table, "option", true).map_err(
            |(e, code)| {
                super::list::set_error_code(interp, &code);
                e
            },
        )?;
        match SWITCHES[which] {
            "-ignorestderr" => ignore_stderr = true,
            "-keepnewline" => keep_newline = true,
            "-encoding" => {
                i += 1;
                let name = match args.get(i) {
                    Some(v) => v.as_str().to_string(),
                    None => {
                        return Err(Error::wrong_args_with_usage(
                            "exec",
                            2,
                            args.len(),
                            "?-encoding name? command ?arg ...?",
                        ));
                    }
                };
                // tclsh：编码名在 spawn 前校验（exec-22.1——unknown
                // encoding "nosuchencoding"）。
                if !crate::encoding::known_for_channel(&name) {
                    super::list::set_error_code(interp, &ec::lookup_encoding(&name));
                    return Err(super::list::tcl_err(&format!(
                        "unknown encoding \"{}\"",
                        name
                    )));
                }
                output_encoding = Some(name);
            }
            _ => {
                i += 1;
                break;
            }
        }
        i += 1;
    }

    if i >= args.len() {
        return Err(Error::wrong_args(args[0].as_str(), 2, args.len()));
    }

    // Split the remaining arguments at pipe tokens ("|" and "|&") into stages.
    // Also collect redirections that apply to the last (or only) stage.
    let mut stages: Vec<Vec<&str>> = Vec::new();
    let mut current_stage: Vec<&str> = Vec::new();
    let mut merge_stderr_in_pipe = false; // For "|&"
    let mut input_redirect: Option<InputRedirect> = None;
    let mut stderr_redirect: Option<StderrRedirect> = None;
    let mut background = false;

    // The redirections in command-line order: tclsh opens them before it
    // starts any process.
    let mut redirects: Vec<Redirect> = Vec::new();

    while i < args.len() {
        let token = args[i].as_str();
        match token {
            "|" | "|&" => {
                if current_stage.is_empty() {
                    return Err(exec_usage_error(
                        interp,
                        "illegal use of | or |& in command",
                        "TCL OPERATION EXEC PIPESYNTAX",
                    ));
                }
                stages.push(std::mem::take(&mut current_stage));
                if token == "|&" {
                    merge_stderr_in_pipe = true;
                }
                i += 1;
                continue;
            }
            "&" if i + 1 == args.len() => {
                background = true;
                i += 1;
                continue;
            }
            _ => {}
        }
        let Some((op, attached)) = redirect_op(token) else {
            current_stage.push(token);
            i += 1;
            continue;
        };
        if op.ends_with('@') {
            // The child gets the channel's own descriptor.
            let name: String = if !attached.is_empty() {
                attached.to_string()
            } else {
                match args.get(i + 1) {
                    Some(t) => t.as_str().to_string(),
                    None => {
                        return Err(exec_usage_error(
                            interp,
                            format!("can't specify \"{}\" as last word in command", op),
                            "TCL OPERATION EXEC SYNTAX",
                        ));
                    }
                }
            };
            let append = op.starts_with(">>") || op == "2>>@" || op == ">>&@";
            let to = |stream: Stream| Redirect {
                stream,
                append,
                target: Target::Channel(name.clone()),
                share_stdout: false,
            };
            match op {
                "<@" => {
                    redirects.push(to(Stream::In));
                    input_redirect = Some(InputRedirect::Channel);
                }
                ">@" | ">>@" => {
                    redirects.push(to(Stream::Out));
                }
                ">&@" | ">>&@" => {
                    redirects.push(to(Stream::Out));
                    redirects.push(to(Stream::Err));
                    stderr_redirect = Some(StderrRedirect::Channel);
                }
                _ => {
                    redirects.push(to(Stream::Err));
                    stderr_redirect = Some(StderrRedirect::Channel);
                }
            }
            i += if attached.is_empty() { 2 } else { 1 };
            continue;
        }
        if op == "2>@1" {
            // It has no target, and redirects the last stage's output:
            // tclsh lets it only close the command.
            if i + 1 != args.len() {
                return Err(exec_usage_error(
                    interp,
                    "must specify \"2>@1\" as last word in command",
                    "TCL OPERATION EXEC PIPESYNTAX",
                ));
            }
            stderr_redirect = Some(StderrRedirect::ToStdout);
            i += 1;
            continue;
        }
        let target: String = if !attached.is_empty() {
            attached.to_string()
        } else {
            match args.get(i + 1) {
                Some(t) => t.as_str().to_string(),
                None => {
                    return Err(exec_usage_error(
                        interp,
                        format!("can't specify \"{}\" as last word in command", op),
                        "TCL OPERATION EXEC SYNTAX",
                    ));
                }
            }
        };
        let to = |stream: Stream, append: bool, path: &str| Redirect {
            stream,
            append,
            target: Target::File(path.to_string()),
            share_stdout: false,
        };
        match op {
            "<" => {
                // stdin 重定向 last-wins（exec-7.2：`< f << s` 的 s 胜
                // ——后写的 stdin 重定向覆盖先写的，双向同律）。
                redirects.retain(|r| r.stream != Stream::In);
                input_redirect = None;
                redirects.push(to(Stream::In, false, &target));
            }
            "<<" => {
                redirects.retain(|r| r.stream != Stream::In);
                input_redirect = Some(InputRedirect::String(target));
            }
            ">" => {
                redirects.push(to(Stream::Out, false, &target));
            }
            ">>" => {
                redirects.push(to(Stream::Out, true, &target));
            }
            // `>& file` / `>>& file`: stderr goes to the same file.
            ">&" => {
                redirects.push(to(Stream::Out, false, &target));
                let mut err = to(Stream::Err, false, &target);
                err.share_stdout = true;
                redirects.push(err);
                stderr_redirect = Some(StderrRedirect::Truncate(target));
            }
            ">>&" => {
                redirects.push(to(Stream::Out, true, &target));
                let mut err = to(Stream::Err, true, &target);
                err.share_stdout = true;
                redirects.push(err);
                stderr_redirect = Some(StderrRedirect::Append(target));
            }
            "2>" => {
                redirects.push(to(Stream::Err, false, &target));
                stderr_redirect = Some(StderrRedirect::Truncate(target));
            }
            "2>>" => {
                redirects.push(to(Stream::Err, true, &target));
                stderr_redirect = Some(StderrRedirect::Append(target));
            }
            _ => unreachable!("every operator is handled or refused above"),
        }
        i += if attached.is_empty() { 2 } else { 1 };
    }

    if !current_stage.is_empty() {
        stages.push(current_stage);
    } else if !stages.is_empty() {
        // A pipeline that ends in `|`.
        return Err(exec_usage_error(
            interp,
            "illegal use of | or |& in command",
            "TCL OPERATION EXEC PIPESYNTAX",
        ));
    }

    if stages.is_empty() {
        // Redirections, but no command anywhere (tclsh: the same error
        // as a misplaced `|`).
        return Err(exec_usage_error(
            interp,
            "illegal use of | or |& in command",
            "TCL OPERATION EXEC PIPESYNTAX",
        ));
    }

    // Every redirection is opened before any process starts, in
    // command-line order: the first that fails is the error, and nothing
    // has run yet.
    let (mut input_file, mut output_file, mut stderr_file): (
        Option<std::fs::File>,
        Option<std::fs::File>,
        Option<std::fs::File>,
    ) = (None, None, None);
    // A redirection to a channel gives the child a duplicate of its
    // descriptor (`exec … >@ stdout`, `<@ $chan`).
    let (mut input_fd, mut output_fd, mut stderr_fd): (
        Option<Box<dyn crate::host::HostHandle>>,
        Option<Box<dyn crate::host::HostHandle>>,
        Option<Box<dyn crate::host::HostHandle>>,
    ) = (None, None, None);
    for r in &redirects {
        let writing = r.stream != Stream::In;
        match &r.target {
            Target::File(path) => {
                // `>& file`: stdout opened the file first; stderr dups that
                // open file description (shared offset, no second create).
                let shared =
                    matches!(r.stream, Stream::Err) && r.share_stdout && output_file.is_some();
                let file = if shared {
                    let dup = output_file.as_ref().unwrap().try_clone();
                    match dup {
                        Ok(f) => f,
                        Err(e) => {
                            return Err(super::io::posix_error(
                                interp,
                                "couldn't duplicate the file descriptor".to_string(),
                                &e,
                            ));
                        }
                    }
                } else {
                    let opened = if !writing {
                        std::fs::File::open(path)
                    } else if r.append {
                        std::fs::OpenOptions::new()
                            .append(true)
                            .create(true)
                            .open(path)
                    } else {
                        std::fs::File::create(path)
                    };
                    match opened {
                        Ok(f) => f,
                        Err(e) => {
                            return Err(super::io::posix_error(
                                interp,
                                format!(
                                    "couldn't {} file \"{}\"",
                                    if writing { "write" } else { "read" },
                                    path
                                ),
                                &e,
                            ));
                        }
                    }
                };
                match r.stream {
                    Stream::In => input_file = Some(file),
                    Stream::Out => output_file = Some(file),
                    Stream::Err => stderr_file = Some(file),
                }
            }
            Target::Channel(name) => {
                // tclsh 在取子进程 fd 前冲刷通道缓冲（Tcl_GetOpenFile
                // 面——exec-16.1/16.2：>@ chan 的既有写入先落盘，子进程
                // 输出按序穿插）。
                if writing {
                    // Tcl_Flush 序（cmd_flush 同源）：先把 stage 全量落
                    // 到通道，再 flush 通道本体（exec-16.1/16.2）。
                    let _ = super::chan_io::flush_out_stage_pre(interp, name);
                    if let Some(mut ch) = interp.channels.get_mut(name) {
                        let _ = ch.flush();
                    }
                }
                let fd = interp.channels.fd_for_child(name, writing);
                let fd = match fd {
                    Ok(fd) => fd,
                    Err(e) => {
                        return Err(match e.kind() {
                            std::io::ErrorKind::NotFound => {
                                exec_usage_error(interp, e.to_string(), &ec::lookup_channel(&name))
                            }
                            std::io::ErrorKind::PermissionDenied => exec_usage_error(
                                interp,
                                e.to_string(),
                                "TCL OPERATION EXEC BADCHAN",
                            ),
                            _ => super::io::posix_error(
                                interp,
                                format!(
                                    "couldn't duplicate the descriptor of channel \"{}\"",
                                    name
                                ),
                                &e,
                            ),
                        });
                    }
                };
                match r.stream {
                    Stream::In => input_fd = Some(fd),
                    Stream::Out => output_fd = Some(fd),
                    Stream::Err => stderr_fd = Some(fd),
                }
            }
        }
    }
    fn clone_file(interp: &mut Interp, f: &std::fs::File) -> Result<std::fs::File> {
        f.try_clone().map_err(|e| {
            super::io::posix_error(
                interp,
                "couldn't duplicate the file descriptor".to_string(),
                &e,
            )
        })
    }
    fn pipe(interp: &mut Interp) -> Result<(std::fs::File, std::fs::File)> {
        pipe_files()
            .map_err(|e| super::io::posix_error(interp, "couldn't create pipe".to_string(), &e))
    }

    // Build and execute the pipeline.
    let num_stages = stages.len();
    // The read end of the pipe the next stage reads from.
    let mut prev_stdout: Option<std::fs::File> = None;
    let mut children: Vec<std::process::Child> = Vec::new();
    // `2>@1` without a file: one pipe carries both streams of the last
    // stage, and this is its read end.
    let mut merged_stdout: Option<std::fs::File> = None;

    for (stage_idx, stage_args) in stages.iter().enumerate() {
        let is_last = stage_idx == num_stages - 1;
        let mut cmd = Command::new(stage_args[0]);
        cmd.args(&stage_args[1..]);

        // stdin: the caller's, unless redirected or fed by the previous
        // stage (tclsh leaves a first stage on the caller's stdin).
        if stage_idx == 0 {
            if let Some(f) = input_file.take() {
                cmd.stdin(f);
            } else if let Some(handle) = input_fd.take() {
                let fd = handle.duplicate_owned_fd().map_err(|e| {
                    super::io::posix_error(
                        interp,
                        "couldn't duplicate the descriptor of channel".to_string(),
                        &e,
                    )
                })?;
                cmd.stdin(Stdio::from(fd));
            } else if matches!(input_redirect, Some(InputRedirect::String(_))) {
                // Fed by a helper thread once the child exists.
                cmd.stdin(Stdio::piped());
            }
        } else if let Some(read_end) = prev_stdout.take() {
            cmd.stdin(read_end);
        }

        // stdout: captured, redirected, passed on — or, for a background
        // job, the caller's own.
        if !is_last {
            let (read_end, write_end) = pipe(interp)?;
            let for_stderr = if merge_stderr_in_pipe {
                Some(clone_file(interp, &write_end)?)
            } else {
                None
            };
            cmd.stdout(write_end);
            if let Some(e) = for_stderr {
                cmd.stderr(e);
            }
            prev_stdout = Some(read_end);
        } else if let Some(f) = output_file.take() {
            let for_stderr = if matches!(stderr_redirect, Some(StderrRedirect::ToStdout)) {
                Some(clone_file(interp, &f)?)
            } else {
                None
            };
            cmd.stdout(f);
            if let Some(e) = for_stderr {
                cmd.stderr(e);
            }
        } else if let Some(handle) = output_fd.take() {
            let fd = handle.duplicate_owned_fd().map_err(|e| {
                super::io::posix_error(
                    interp,
                    "couldn't duplicate the descriptor of channel".to_string(),
                    &e,
                )
            })?;
            cmd.stdout(Stdio::from(fd));
        } else if matches!(stderr_redirect, Some(StderrRedirect::ToStdout)) && !background {
            let (read_end, write_end) = pipe(interp)?;
            let for_stderr = clone_file(interp, &write_end)?;
            cmd.stdout(write_end);
            cmd.stderr(for_stderr);
            merged_stdout = Some(read_end);
        } else if !background {
            cmd.stdout(Stdio::piped());
        }

        // stderr: a file; the caller's for `-ignorestderr`, a background
        // job or a stage whose stderr is not joined; captured otherwise.
        if is_last && !matches!(stderr_redirect, Some(StderrRedirect::ToStdout)) {
            if let Some(f) = stderr_file.take() {
                // 非 last 段并入（tclsh TclCreatePipeline 的
                // joinThisError 面——exec-15.2/15.3/15.6：管道前段的
                // stderr 随 last 段的文件重定向走）。
                if !background {
                    if let Some(fj) = stderr_file.as_ref() {
                        cmd.stderr(fj.try_clone().map_err(|e| {
                            super::io::posix_error(
                                interp,
                                "couldn't duplicate the descriptor".to_string(),
                                &e,
                            )
                        })?);
                    } else if let Some(fdj) = stderr_fd.as_ref() {
                        let dup = fdj.duplicate_owned_fd().map_err(|e| {
                            super::io::posix_error(
                                interp,
                                "couldn't duplicate the descriptor".to_string(),
                                &e,
                            )
                        })?;
                        cmd.stderr(Stdio::from(dup));
                    }
                }
                cmd.stderr(f);
            } else if let Some(handle) = stderr_fd.take() {
                let fd = handle.duplicate_owned_fd().map_err(|e| {
                    super::io::posix_error(
                        interp,
                        "couldn't duplicate the descriptor of channel".to_string(),
                        &e,
                    )
                })?;
                cmd.stderr(Stdio::from(fd));
            } else if !ignore_stderr && !background {
                cmd.stderr(Stdio::piped());
            }
        } else if !is_last {
            // 非 last 段：并入 last 段的 stderr 文件/描述符（各段自持
            // 一个克隆——共享打开句柄，多写端偏移一致）。last 段捕获
            // （piped）/ToStdout/后台维持既有面。
            if !background && !matches!(stderr_redirect, Some(StderrRedirect::ToStdout)) {
                if let Some(fj) = stderr_file.as_ref() {
                    cmd.stderr(fj.try_clone().map_err(|e| {
                        super::io::posix_error(
                            interp,
                            "couldn't duplicate the descriptor".to_string(),
                            &e,
                        )
                    })?);
                } else if let Some(fdj) = stderr_fd.as_ref() {
                    let dup = fdj.duplicate_owned_fd().map_err(|e| {
                        super::io::posix_error(
                            interp,
                            "couldn't duplicate the descriptor".to_string(),
                            &e,
                        )
                    })?;
                    cmd.stderr(Stdio::from(dup));
                }
            }
        }

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                // The stages already running are left to finish on their
                // own (tclsh detaches them); the next exec reaps them.
                detach_children(interp, &mut children);
                return Err(super::io::posix_error(
                    interp,
                    format!("couldn't execute \"{}\"", stage_args[0]),
                    &e,
                ));
            }
        };

        // `<<` input for the first stage.
        if stage_idx == 0 {
            if let Some(InputRedirect::String(s)) = &input_redirect {
                if let Some(stdin) = child.stdin.take() {
                    feed_stdin(stdin, s.as_bytes().to_vec());
                }
            }
        }

        children.push(child);
    }

    if background {
        // Return the PIDs; keep the handles so a later exec/update/Drop can
        // try_wait them (Tcl's detached-process reaping), instead of
        // leaking Child handles with mem::forget.  tcl::process 登记
        // （TclCreatePipeline 的 TclProcessCreated 面——background pid
        // 入表，list/status 可见）。
        let pids: Vec<String> = children.iter().map(|c| c.id().to_string()).collect();
        for c in children.iter() {
            process_register(c.id());
        }
        interp.background_children.extend(children);
        return Ok(Value::from_str(&pids.join(" ")));
    }

    // Both streams at once, until the last child closes them.
    let (data, err) = collect_output(
        interp,
        &mut children,
        merged_stdout,
        output_encoding.as_deref(),
    )?;

    // Wait for the children and classify each completion, in tclsh's
    // order (TclCleanupChildren): a failing child's errorCode replaces
    // the one before it; a child killed by a signal leaves the message, a
    // non-zero exit only the fact that it happened.
    let mut failed = false;
    let mut abnormal_exit = false;
    let mut error_code: Option<String> = None;
    let mut reason = String::new();
    for child in children.iter_mut() {
        let pid = child.id();
        let status = child.wait().map_err(|e| {
            super::io::posix_error(interp, "error waiting for process to exit".to_string(), &e)
        })?;
        // TclCleanupChildren 的 TclProcessWait 面：前台子进程的终态也过
        // tcl::process 表（autopurge 开 = 即摘——list 常态空；关 =
        // purge 位挂起）。
        process_record_exit(pid, exit_kind(&status));
        match exit_kind(&status) {
            ExitKind::Ok => {}
            ExitKind::Code(code) => {
                failed = true;
                abnormal_exit = true;
                // perf-lint:expect(PERF012, reason = "cold child-exit errorCode construction")
                error_code = Some(format!("CHILDSTATUS {} {}", pid, code));
            }
            ExitKind::Signal(sig) => {
                failed = true;
                let (name, msg) = signal_text(sig);
                error_code = Some(
                    Value::from_list(&[
                        Value::from_str("CHILDKILLED"),
                        Value::from_str(&pid.to_string()),
                        Value::from_str(name),
                        Value::from_str(msg),
                    ])
                    .as_str()
                    .to_string(),
                );
                // perf-lint:expect(PERF012, reason = "cold error/termination message construction")
                reason = format!("child killed: {}\n", msg);
            }
        }
    }

    // The result is the output with one trailing newline gone (unless
    // -keepnewline).  An error's message is the same text with the reason
    // after it — or the captured stderr, which is the report of its own:
    // a child that wrote to stderr failed the exec even when it exited 0.
    let mut text = data;
    if !err.is_empty() {
        failed = true;
        text.push_str(&err);
    } else if abnormal_exit {
        text.push_str("child process exited abnormally");
    } else {
        text.push_str(&reason);
    }
    if !keep_newline && text.ends_with('\n') {
        text.pop();
    }

    if failed {
        match error_code {
            Some(code) => super::list::set_error_code(interp, &code),
            None => super::list::set_error_code(interp, ec::NONE),
        }
        return Err(Error::runtime(text, ErrorCode::Generic));
    }
    Ok(Value::from_str(&text))
}

/// Which of a child's streams a redirection names.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stream {
    In,
    Out,
    Err,
}

// ── Redirect types ─────────────────────────────────────────────────────

enum InputRedirect {
    File(String),
    String(String),
    /// `<@ chan`: the channel's descriptor.
    Channel,
}

enum OutputRedirect {
    Truncate(String),
    Append(String),
}

enum StderrRedirect {
    Truncate(String),
    Append(String),
    ToStdout,
    /// `2>@ chan`: the channel's descriptor.
    Channel,
}

/// What a redirection names: a file, or a channel the child gets the
/// descriptor of (`>@ chan`, `<@ chan`).
enum Target {
    File(String),
    Channel(String),
}

struct Redirect {
    stream: Stream,
    append: bool,
    target: Target,
    /// `>&` / `>>&`'s stderr half: share stdout's open file description
    /// (one `create` + `dup`, so writes advance one offset and neither
    /// stream truncates the other's output).
    share_stdout: bool,
}

/// The host-backed `exec` runs on the host's own descriptor table: an
/// interpreter channel (`exec … >@ chan`) has nothing there to give.
fn host_channel_redirect() -> Error {
    Error::runtime(
        "redirection to a channel is not supported by the host's exec",
        ErrorCode::InvalidOp,
    )
}

/// Host-backed `exec`：每个 stage 构建完整 fd 表；阶段间用 pipe 的子进程侧
/// 端点直连，最后一段的 stdout/stderr 由父进程侧端点捕获。
///
/// 0/1/2 只是 fd 号；重定向、管道、heredoc 全部走同一套 `HostFd`。
///
/// 语义与原生路径 `cmd_exec` 同一套（C32）：开关走同一张表与
/// index-lookup 错误；重定向操作符可连写目标；语法错误带 tclsh 的
/// errorCode；收尾按 TclCleanupChildren 分类——子进程写了 stderr 即报错
/// （消息 = stdout + stderr、errorCode NONE）、非零退出报
/// `child process exited abnormally`（无 `(exit code N)`）+
/// `CHILDSTATUS pid code`、成功不碰 `::errorCode`。
fn cmd_exec_host(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        // Bare: the registry's usage text completes it (tclsh: `exec
        // ?-option ...? arg ?arg ...?`).
        return Err(Error::wrong_args(args[0].as_str(), 2, args.len()));
    }

    // Switches: exactly, and anything else is refused by tclsh's
    // index-lookup error — the same table the native path parses with.
    const SWITCHES: [&str; 3] = ["-ignorestderr", "-keepnewline", "--"];
    let switch_table: Vec<String> = SWITCHES.iter().map(|o| o.to_string()).collect();
    let mut i = 1;
    let mut ignore_stderr = false;
    let mut keep_newline = false;
    while i < args.len() {
        let word = args[i].as_str();
        if !word.starts_with('-') {
            break;
        }
        let which = super::misc::index_in_table(word, &switch_table, "option", true).map_err(
            |(e, code)| {
                super::list::set_error_code(interp, &code);
                e
            },
        )?;
        match SWITCHES[which] {
            "-ignorestderr" => ignore_stderr = true,
            "-keepnewline" => keep_newline = true,
            _ => {
                i += 1;
                break;
            }
        }
        i += 1;
    }
    if i >= args.len() {
        return Err(Error::wrong_args(args[0].as_str(), 2, args.len()));
    }

    let mut stages: Vec<Vec<String>> = Vec::new();
    let mut current: Vec<String> = Vec::new();
    let mut merge_stderr_in_pipe = false;
    let mut input_redirect: Option<InputRedirect> = None;
    let mut output_redirect: Option<OutputRedirect> = None;
    let mut stderr_redirect: Option<StderrRedirect> = None;
    let mut background = false;

    while i < args.len() {
        let token = args[i].as_str();
        match token {
            "|" | "|&" => {
                if current.is_empty() {
                    return Err(exec_usage_error(
                        interp,
                        "illegal use of | or |& in command",
                        "TCL OPERATION EXEC PIPESYNTAX",
                    ));
                }
                stages.push(std::mem::take(&mut current));
                if token == "|&" {
                    merge_stderr_in_pipe = true;
                }
                i += 1;
                continue;
            }
            "&" if i + 1 == args.len() => {
                background = true;
                i += 1;
                continue;
            }
            _ => {}
        }
        let Some((op, attached)) = redirect_op(token) else {
            current.push(token.to_string());
            i += 1;
            continue;
        };
        if op.ends_with('@') {
            // `<@`/`>@`… name a channel: the host's descriptors are its
            // own, an interpreter channel has no counterpart to hand over
            // (C31's standing limit).
            return Err(host_channel_redirect());
        }
        if op == "2>@1" {
            if i + 1 != args.len() {
                return Err(exec_usage_error(
                    interp,
                    "must specify \"2>@1\" as last word in command",
                    "TCL OPERATION EXEC PIPESYNTAX",
                ));
            }
            stderr_redirect = Some(StderrRedirect::ToStdout);
            i += 1;
            continue;
        }
        let target: String = if !attached.is_empty() {
            attached.to_string()
        } else {
            match args.get(i + 1) {
                Some(t) => t.as_str().to_string(),
                None => {
                    return Err(exec_usage_error(
                        interp,
                        format!("can't specify \"{op}\" as last word in command"),
                        "TCL OPERATION EXEC SYNTAX",
                    ));
                }
            }
        };
        match op {
            "<" => input_redirect = Some(InputRedirect::File(target)),
            "<<" => input_redirect = Some(InputRedirect::String(target)),
            ">" => output_redirect = Some(OutputRedirect::Truncate(target)),
            ">>" => output_redirect = Some(OutputRedirect::Append(target)),
            "2>" => stderr_redirect = Some(StderrRedirect::Truncate(target)),
            "2>>" => stderr_redirect = Some(StderrRedirect::Append(target)),
            // `>& file` / `>>& file`: stderr goes to the same file.
            ">&" => {
                output_redirect = Some(OutputRedirect::Truncate(target.clone()));
                stderr_redirect = Some(StderrRedirect::Truncate(target));
            }
            ">>&" => {
                output_redirect = Some(OutputRedirect::Append(target.clone()));
                stderr_redirect = Some(StderrRedirect::Append(target));
            }
            _ => unreachable!("every operator is handled or refused above"),
        }
        i += if attached.is_empty() { 2 } else { 1 };
    }
    if !current.is_empty() {
        stages.push(current);
    } else if !stages.is_empty() {
        // A pipeline that ends in `|`.
        return Err(exec_usage_error(
            interp,
            "illegal use of | or |& in command",
            "TCL OPERATION EXEC PIPESYNTAX",
        ));
    }
    if stages.is_empty() {
        // Redirections, but no command anywhere (tclsh: the same error
        // as a misplaced `|`).
        return Err(exec_usage_error(
            interp,
            "illegal use of | or |& in command",
            "TCL OPERATION EXEC PIPESYNTAX",
        ));
    }
    if background && interp.host_jobs().is_none() {
        return Err(exec_err_str("exec: host job table unavailable"));
    }

    let command_text = stages
        .iter()
        .map(|s| s.join(" "))
        .collect::<Vec<_>>()
        .join(" | ");
    #[cfg(all(unix, not(target_arch = "wasm32")))]
    let interactive = {
        use std::io::IsTerminal;
        let i = std::io::stdin().is_terminal();
        let o = std::io::stdout().is_terminal();
        if std::env::var_os("ROGO_JOB_DEBUG").is_some() {
            eprintln!("exec-host: stdin_tty={i} stdout_tty={o}");
        }
        i && o
    };
    #[cfg(not(all(unix, not(target_arch = "wasm32"))))]
    let interactive = false;
    #[cfg(all(unix, not(target_arch = "wasm32")))]
    let _sig_guard = if interactive {
        Some(tty::Guard::install())
    } else {
        None
    };

    let host = interp
        .host_exec()
        .ok_or_else(|| exec_err_str("exec: host exec unavailable"))?;
    let fs = interp.fd_fs();
    let n = stages.len();
    let mut stage_in: Option<Box<dyn HostFd>> = None;
    let mut handles: Vec<Box<dyn HostProcess>> = Vec::with_capacity(n);
    let mut out_r: Option<Box<dyn HostFd>> = None;
    let mut err_r: Option<Box<dyn HostFd>> = None;

    for (idx, stage) in stages.iter().enumerate() {
        let last = idx + 1 == n;
        let mut fds: Vec<Option<Box<dyn HostFd>>> = vec![None, None, None];

        // fd 0
        if idx == 0 {
            fds[0] = Some(match &input_redirect {
                Some(InputRedirect::File(p)) => host_open(fs, p, FdMode::Read)?,
                Some(InputRedirect::String(s)) => Box::new(BytesFd::new(s.as_bytes().to_vec())),
                // The host's descriptors are its own: an interpreter
                // channel has no counterpart to hand over.
                Some(InputRedirect::Channel) => return Err(host_channel_redirect()),
                None => Box::new(NullFd),
            });
        } else {
            fds[0] = stage_in.take();
        }

        // fd 1 + link to next stage
        let stdout_child: Option<Box<dyn HostFd>> = if last {
            if let Some(r) = &output_redirect {
                let mode = match r {
                    OutputRedirect::Truncate(_) => FdMode::Write,
                    OutputRedirect::Append(_) => FdMode::Append,
                };
                let path = match r {
                    OutputRedirect::Truncate(p) | OutputRedirect::Append(p) => p,
                };
                Some(host_open(fs, path, mode)?)
            } else {
                let (r, w) = host.pipe().map_err(exec_err_str)?;
                out_r = Some(r);
                Some(w)
            }
        } else {
            let (r, w) = host.pipe().map_err(exec_err_str)?;
            stage_in = Some(r);
            Some(w)
        };

        // `2>@1` 与 `>& file`（stderr 与 stdout 同一文件句柄）必须在
        // fd1 被移入表之前复制——同一 open file description 共享偏移。
        let share_file_stderr = match (&output_redirect, &stderr_redirect) {
            (Some(OutputRedirect::Truncate(p)), Some(StderrRedirect::Truncate(q))) if p == q => {
                true
            }
            (Some(OutputRedirect::Append(p)), Some(StderrRedirect::Append(q))) if p == q => true,
            _ => false,
        };
        let stdout_dup = if last
            && (matches!(stderr_redirect, Some(StderrRedirect::ToStdout)) || share_file_stderr)
        {
            stdout_child
                .as_ref()
                .map(|f| f.dup())
                .transpose()
                .map_err(exec_err_str)?
        } else {
            None
        };
        fds[1] = stdout_child;

        // fd 2
        if last {
            fds[2] = match &stderr_redirect {
                Some(StderrRedirect::Truncate(_)) if share_file_stderr => stdout_dup,
                Some(StderrRedirect::Append(_)) if share_file_stderr => stdout_dup,
                Some(StderrRedirect::Truncate(p)) => Some(host_open(fs, p, FdMode::Write)?),
                Some(StderrRedirect::Append(p)) => Some(host_open(fs, p, FdMode::Append)?),
                Some(StderrRedirect::ToStdout) => stdout_dup,
                Some(StderrRedirect::Channel) => return Err(host_channel_redirect()),
                None if ignore_stderr => Some(Box::new(NullFd)),
                None => {
                    let (r, w) = host.pipe().map_err(exec_err_str)?;
                    err_r = Some(r);
                    Some(w)
                }
            };
        } else if merge_stderr_in_pipe {
            fds[2] = fds[1]
                .as_ref()
                .map(|f| f.dup())
                .transpose()
                .map_err(exec_err_str)?;
        } else {
            fds[2] = Some(Box::new(NullFd));
        }

        let cmd = ExecCommand {
            prog: stage[0].clone(),
            argv: stage.clone(),
        };
        let p = host.spawn(&cmd, fds, &[]).map_err(exec_err_str)?;
        handles.push(p);
    }

    if background {
        // 后台 job：输出不阻塞调用方，交给 drain 线程；句柄进宿主作业表。
        if let Some(f) = out_r.take() {
            spawn_drain(f, false);
        }
        if let Some(f) = err_r.take() {
            spawn_drain(f, true);
        }
        let jobs = interp
            .host_jobs()
            .ok_or_else(|| exec_err_str("exec: host job table unavailable"))?;
        let id = jobs.add(handles, command_text.clone());
        return Ok(Value::from_str(&id.to_string()));
    }

    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut out_eof = out_r.is_none();
    let mut err_eof = err_r.is_none();
    let mut done = vec![false; handles.len()];
    // Each stage's exit code, filled in as it reaches a terminal state.
    let mut codes: Vec<Option<i32>> = vec![None; handles.len()];

    loop {
        #[cfg(all(unix, not(target_arch = "wasm32")))]
        if interactive {
            if tty::INT.swap(false, std::sync::atomic::Ordering::SeqCst) {
                for h in &mut handles {
                    let _ = h.kill();
                }
            }
            if tty::TSTP.swap(false, std::sync::atomic::Ordering::SeqCst) {
                if std::env::var_os("ROGO_JOB_DEBUG").is_some() {
                    // perf-lint:expect(PERF012, reason = "interactive job-control prompt — once per job event, not a compute loop")
                    eprintln!("exec-host: tstp requested");
                }
                for h in &mut handles {
                    let _ = h.stop();
                }
                // 最多等 500ms 的 checkpoint ack；纯计算保持 stopping。
                let start = Instant::now();
                loop {
                    let all_stopped = handles.iter_mut().all(|h| {
                        matches!(
                            h.state(),
                            Ok(JobState::Stopped) | Ok(JobState::Exited(_)) | Ok(JobState::Killed)
                        )
                    });
                    if all_stopped || start.elapsed() >= Duration::from_millis(500) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                match job_prompt(&mut handles, &command_text) {
                    PromptAction::Fg => {}
                    PromptAction::Bg => {
                        if let Some(f) = out_r.take() {
                            spawn_drain(f, false);
                        }
                        if let Some(f) = err_r.take() {
                            spawn_drain(f, true);
                        }
                        let jobs = interp
                            .host_jobs()
                            .ok_or_else(|| exec_err_str("exec: host job table unavailable"))?;
                        let id = jobs.add(handles, command_text.clone());
                        return Ok(Value::from_str(&id.to_string()));
                    }
                    PromptAction::Kill | PromptAction::Eof => {
                        for h in &mut handles {
                            let _ = h.kill();
                        }
                    }
                }
            }
        }
        if let Some(f) = out_r.as_mut() {
            if !out_eof {
                out_eof = read_host_fd(f.as_mut(), &mut out)?;
            }
        }
        if let Some(f) = err_r.as_mut() {
            if !err_eof {
                err_eof = read_host_fd(f.as_mut(), &mut err)?;
            }
        }
        let mut all = true;
        for (idx, p) in handles.iter_mut().enumerate() {
            if done[idx] {
                continue;
            }
            if let Some(code) = p.wait().map_err(exec_err_str)? {
                done[idx] = true;
                codes[idx] = Some(code);
            } else {
                all = false;
            }
        }
        if all {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }

    // 收尾排空管道剩余字节。
    if let Some(f) = out_r.as_mut() {
        while !out_eof {
            out_eof = read_host_fd(f.as_mut(), &mut out)?;
        }
    }
    if let Some(f) = err_r.as_mut() {
        while !err_eof {
            err_eof = read_host_fd(f.as_mut(), &mut err)?;
        }
    }

    // The result is the output as tclsh reads it (UTF-8, `auto`
    // translation: CR LF and a lone CR are one newline, an unknown byte
    // is the character of its value), then each completion classified in
    // tclsh's order (TclCleanupChildren): a failing stage's errorCode
    // replaces the one before it.  The host ABI reports exit codes only
    // (`HostProcess::wait` → `Some(code)`; a killed job is 137), so the
    // native path's CHILDKILLED report has no counterpart here.
    let mut text = tcl_output_text(out);
    let stderr = tcl_output_text(err);
    let mut failed = false;
    let mut abnormal_exit = false;
    let mut error_code: Option<String> = None;
    for (idx, p) in handles.iter().enumerate() {
        match codes[idx] {
            Some(0) | None => {}
            Some(code) => {
                failed = true;
                abnormal_exit = true;
                // perf-lint:expect(PERF012, reason = "cold child-exit errorCode construction")
                error_code = Some(format!("CHILDSTATUS {} {}", p.id(), code));
            }
        }
    }
    if !stderr.is_empty() {
        failed = true;
        text.push_str(&stderr);
    } else if abnormal_exit {
        text.push_str("child process exited abnormally");
    }
    if !keep_newline && text.ends_with('\n') {
        text.pop();
    }

    if failed {
        match error_code {
            Some(code) => super::list::set_error_code(interp, &code),
            None => super::list::set_error_code(interp, ec::NONE),
        }
        return Err(Error::runtime(text, ErrorCode::Generic));
    }
    Ok(Value::from_str(&text))
}

fn host_open(fs: Option<&dyn HostFdFs>, path: &str, mode: FdMode) -> Result<Box<dyn HostFd>> {
    let fs = fs.ok_or_else(|| exec_err_str("exec: host filesystem unavailable"))?;
    fs.open(path, mode).map_err(exec_err_str)
}

fn spawn_drain(mut f: Box<dyn HostFd>, stderr: bool) {
    std::thread::spawn(move || {
        let mut buf = [0u8; 64 * 1024];
        loop {
            match f.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if stderr {
                        use std::io::Write;
                        let _ = std::io::stderr().write_all(&buf[..n]);
                    } else {
                        use std::io::Write;
                        let _ = std::io::stdout().write_all(&buf[..n]);
                    }
                }
                Err(ExecIoError::WouldBlock) => {
                    let _ = f.poll(true, false, 10);
                }
                Err(_) => break,
            }
        }
    });
}

fn read_host_fd(f: &mut dyn HostFd, out: &mut Vec<u8>) -> Result<bool> {
    let mut buf = [0u8; 64 * 1024];
    loop {
        match f.read(&mut buf) {
            Ok(0) => return Ok(true),
            Ok(n) => out.extend_from_slice(&buf[..n]),
            Err(ExecIoError::WouldBlock) => return Ok(false),
            Err(ExecIoError::BrokenPipe) => return Ok(true),
            Err(ExecIoError::Other(e)) => return Err(exec_err_str(e)),
        }
    }
}

#[cfg(all(unix, not(target_arch = "wasm32")))]
enum PromptAction {
    Fg,
    Bg,
    Kill,
    Eof,
}

/// 前台 Ctrl-Z 的受限 job prompt：只接受 fg/bg/jobs/kill/help，不跑 Tcl。
#[cfg(all(unix, not(target_arch = "wasm32")))]
fn job_prompt(handles: &mut [Box<dyn HostProcess>], command: &str) -> PromptAction {
    use std::io::Write;
    loop {
        if tty::INT.swap(false, std::sync::atomic::Ordering::SeqCst) {
            return PromptAction::Kill;
        }
        // Ctrl-Z 在 job prompt 内无意义。
        let _ = tty::TSTP.swap(false, std::sync::atomic::Ordering::SeqCst);

        let id = handles.last().map(|h| h.id()).unwrap_or(0);
        let state = handles
            .iter_mut()
            .filter_map(|h| h.state().ok())
            .next_back()
            .unwrap_or(JobState::Running);
        // perf-lint:expect(PERF012, reason = "interactive job-control prompt — once per job event, not a compute loop")
        println!("[{id}]+ {} {command}", state.label());
        // perf-lint:expect(PERF012, reason = "interactive job-control prompt — once per job event, not a compute loop")
        print!("job% ");
        let _ = std::io::stdout().flush();

        let mut line = String::new();
        match std::io::stdin().read_line(&mut line) {
            Ok(0) => return PromptAction::Eof,
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {
                if tty::INT.swap(false, std::sync::atomic::Ordering::SeqCst) {
                    return PromptAction::Kill;
                }
                continue;
            }
            Err(_) => return PromptAction::Eof,
        }
        match line.trim() {
            "" | "fg" => {
                for h in handles.iter_mut() {
                    let _ = h.resume();
                }
                return PromptAction::Fg;
            }
            "bg" => {
                for h in handles.iter_mut() {
                    let _ = h.resume();
                }
                return PromptAction::Bg;
            }
            "jobs" | "list" => {
                for h in handles.iter_mut() {
                    let st = h.state().unwrap_or(JobState::Running);
                    // perf-lint:expect(PERF012, reason = "interactive job-control prompt — once per job event, not a compute loop")
                    println!("{} {} {command}", h.id(), st.label());
                }
            }
            "kill" => return PromptAction::Kill,
            // perf-lint:expect(PERF012, reason = "interactive job-control prompt — once per job event, not a compute loop")
            "help" => println!("job prompt: fg | bg | jobs | kill | help"),
            // perf-lint:expect(PERF012, reason = "interactive job-control prompt — once per job event, not a compute loop")
            other => println!("job prompt: unknown command \"{other}\" (fg|bg|jobs|kill|help)"),
        }
    }
}

/// `job list|stop|resume|fg|bg|kill|wait ?job-id?`
pub fn cmd_job(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let sub = args
        .get(1)
        .map(|v| v.as_str().to_string())
        .ok_or_else(|| exec_err_str("usage: job list|stop|resume|fg|bg|kill|wait ?job-id?"))?;
    let jobs = interp
        .host_jobs()
        .ok_or_else(|| exec_err_str("job: host job table unavailable"))?;
    match sub.as_str() {
        "list" => {
            let list = jobs.list();
            let text = list
                .iter()
                .map(|j| format!("{} {} {}", j.id, j.state.label(), j.command))
                .collect::<Vec<_>>()
                .join("\n");
            Ok(Value::from_str(&text))
        }
        "stop" => {
            jobs.stop(job_id(args)?).map_err(exec_err_str)?;
            Ok(Value::empty())
        }
        "resume" => {
            jobs.resume(job_id(args)?).map_err(exec_err_str)?;
            Ok(Value::empty())
        }
        "kill" => {
            jobs.kill(job_id(args)?).map_err(exec_err_str)?;
            Ok(Value::empty())
        }
        "bg" => {
            jobs.resume(job_id(args)?).map_err(exec_err_str)?;
            Ok(Value::empty())
        }
        "fg" | "wait" => {
            let id = job_id(args)?;
            if sub == "fg" {
                jobs.resume(id).map_err(exec_err_str)?;
            }
            loop {
                if let Some(code) = jobs.wait(id).map_err(exec_err_str)? {
                    return Ok(Value::from_str(&code.to_string()));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        other => Err(exec_err_str(format!(
            "job: unknown subcommand \"{other}\" (list|stop|resume|fg|bg|kill|wait)"
        ))),
    }
}

fn job_id(args: &[Value]) -> Result<u64> {
    let raw = args
        .get(2)
        .map(|v| v.as_str())
        .ok_or_else(|| exec_err_str("job: missing job-id"))?;
    raw.trim_start_matches('%')
        .parse::<u64>()
        .map_err(|_| exec_err_str(format!("job: bad job-id \"{raw}\"")))
}

// ═══════════════════════════════════════════════════════════════════════════════
// Tests
// ═══════════════════════════════════════════════════════════════════════════════

#[cfg(all(test, feature = "exec"))]
mod tests {
    use crate::interp::Interp;

    // ── basic exec tests ───────────────────────────────────────────────────────

    #[cfg(unix)]
    #[test]
    fn test_exec_echo() {
        let mut interp = Interp::new();
        let result = interp.eval("exec echo hello").unwrap();
        assert_eq!(result.as_str().trim(), "hello");
    }

    #[cfg(windows)]
    #[test]
    fn test_exec_echo() {
        let mut interp = Interp::new();
        // On Windows, use cmd /c echo
        let result = interp.eval("exec cmd /c echo hello").unwrap();
        assert_eq!(result.as_str().trim(), "hello");
    }

    // ── exec 2>@1 redirect tests ───────────────────────────────────────────────

    #[cfg(unix)]
    #[test]
    fn test_exec_stderr_to_stdout() {
        let mut interp = Interp::new();
        // Use 2>@1 to merge stderr into stdout
        // sh -c "echo out; echo err >&2" writes "out" to stdout and "err" to stderr
        let result = interp
            .eval("exec sh -c {echo out; echo err >&2} 2>@1")
            .unwrap();
        let output = result.as_str();
        assert!(output.contains("out"));
        assert!(output.contains("err"));
    }

    // ── exec errorCode tests ───────────────────────────────────────────────────

    #[cfg(unix)]
    #[test]
    fn test_exec_errorcode_on_success() {
        let mut interp = Interp::new();
        // A command that succeeds leaves ::errorCode as it found it.
        interp
            .set_var("::errorCode", crate::value::Value::from_str("SENTINEL"))
            .unwrap();
        interp.eval("exec true").unwrap();
        let ec = interp.get_var("::errorCode").unwrap();
        assert_eq!(ec.as_str(), "SENTINEL");
    }

    #[cfg(unix)]
    #[test]
    fn test_exec_errorcode_on_failure() {
        let mut interp = Interp::new();
        // false exits with code 1
        let _ = interp.eval("exec false");
        let ec = interp.get_var("::errorCode").unwrap();
        // Should be something like "CHILDSTATUS <pid> 1"
        assert!(ec.as_str().starts_with("CHILDSTATUS"));
        assert!(ec.as_str().ends_with("1"));
    }

    // ── exec -keepnewline tests ────────────────────────────────────────────────

    #[cfg(unix)]
    #[test]
    fn test_exec_keepnewline() {
        let mut interp = Interp::new();
        let result = interp.eval("exec -keepnewline echo hello").unwrap();
        assert!(result.as_str().ends_with('\n'));
    }

    #[cfg(unix)]
    #[test]
    fn test_exec_no_keepnewline() {
        let mut interp = Interp::new();
        let result = interp.eval("exec echo hello").unwrap();
        assert!(!result.as_str().ends_with('\n'));
    }

    // ── exec -ignorestderr tests ───────────────────────────────────────────────

    #[cfg(unix)]
    #[test]
    fn test_exec_ignorestderr() {
        let mut interp = Interp::new();
        // With -ignorestderr, stderr goes to the terminal, not captured
        let result = interp.eval("exec -ignorestderr sh -c {echo out; echo err >&2}");
        // Should succeed (no error for stderr output)
        assert!(result.is_ok());
        assert_eq!(result.unwrap().as_str().trim(), "out");
    }

    // ── exec -- end-of-switches tests ──────────────────────────────────────────

    #[cfg(unix)]
    #[test]
    fn test_exec_double_dash() {
        let mut interp = Interp::new();
        // -- signals end of switches, allowing command names starting with -
        let result = interp.eval("exec -- echo hello").unwrap();
        assert_eq!(result.as_str().trim(), "hello");
    }

    // ── exec bad switch test ───────────────────────────────────────────────────

    #[test]
    fn test_exec_bad_switch() {
        let mut interp = Interp::new();
        // tclsh refuses an unknown switch with its index-lookup error
        //（-encoding 入表后 = exec-14.3 的 oracle 文案）。
        let r = interp
            .eval("catch {exec -badswitch echo hello} m; list $m $::errorCode")
            .unwrap();
        assert_eq!(
            r.as_str(),
            "{bad option \"-badswitch\": must be -ignorestderr, -keepnewline, -encoding, or --} {TCL LOOKUP INDEX option -badswitch}"
        );
    }

    // ── exec pipe tests ────────────────────────────────────────────────────────

    #[cfg(unix)]
    #[test]
    fn test_exec_pipe() {
        let mut interp = Interp::new();
        let result = interp.eval("exec echo {hello world} | tr a-z A-Z").unwrap();
        assert_eq!(result.as_str().trim(), "HELLO WORLD");
    }

    // ── exec input redirect << tests ───────────────────────────────────────────

    #[cfg(unix)]
    #[test]
    fn test_exec_input_string() {
        let mut interp = Interp::new();
        let result = interp.eval("exec cat << {hello from string}").unwrap();
        assert_eq!(result.as_str(), "hello from string");
    }

    // ── exec output redirect > tests ───────────────────────────────────────────

    #[cfg(unix)]
    #[test]
    fn test_exec_output_redirect_file() {
        let mut interp = Interp::new();
        let path = std::env::temp_dir().join(format!("rtcl_exec_redir_{}", std::process::id()));
        interp
            .set_var("_f", crate::value::Value::from_str(&path.to_string_lossy()))
            .unwrap();
        interp.eval("exec echo {redirected output} > $_f").unwrap();
        let content = std::fs::read_to_string(&path).unwrap();
        assert!(content.contains("redirected output"));
        let _ = std::fs::remove_file(&path);
    }

    // ── exec 2> stderr redirect tests ──────────────────────────────────────────

    #[cfg(unix)]
    #[test]
    fn test_exec_stderr_redirect_file() {
        let mut interp = Interp::new();
        let path = std::env::temp_dir().join(format!("rtcl_exec_stderr_{}", std::process::id()));
        interp
            .set_var("_f", crate::value::Value::from_str(&path.to_string_lossy()))
            .unwrap();
        interp.eval("exec sh -c {echo err >&2} 2> $_f").unwrap();
        let content = std::fs::read_to_string(&path).unwrap();
        assert!(content.contains("err"));
        let _ = std::fs::remove_file(&path);
    }

    // ── exec errorCode pid extraction ──────────────────────────────────────────

    #[cfg(unix)]
    #[test]
    fn test_exec_errorcode_has_pid() {
        let mut interp = Interp::new();
        let _ = interp.eval("exec sh -c {exit 42}");
        let ec = interp.get_var("::errorCode").unwrap();
        let parts: Vec<&str> = ec.as_str().split_whitespace().collect();
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0], "CHILDSTATUS");
        // parts[1] should be a numeric pid
        let pid: u32 = parts[1].parse().unwrap();
        assert!(pid > 0);
        assert_eq!(parts[2], "42");
    }

    // ── exec no command test ───────────────────────────────────────────────────

    #[test]
    fn test_exec_no_args() {
        let mut interp = Interp::new();
        let result = interp.eval("exec");
        assert!(result.is_err());
    }

    // ── exec nonexistent command ───────────────────────────────────────────────

    #[test]
    fn test_exec_nonexistent_command() {
        let mut interp = Interp::new();
        let result = interp.eval("exec this_command_does_not_exist_xyz123");
        assert!(result.is_err());
    }

    // ── host-backed exec (C32)：与原生路径同一套语义 ───────────────────────────
    //
    // 期望值全部按 tclsh9.1 实测钉形（同 crash-probes/d19 的断言——那批
    // 探针在 tclsh 9.1.0 上逐字节过）。宿主路径从 CLI 不可达（HostExec
    // 由 rogo 这类嵌入方注入），这批单元测试就是它的探针。

    use crate::host::{ExecCommand, ExecIoError, HostExec, HostFd, HostProcess};
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct PipeBuf {
        data: VecDeque<u8>,
        closed: bool,
    }

    struct TestPipe {
        // perf-lint:expect(PERF003, reason = "job table shared with the SIGCHLD reaper — Arc<Mutex> is the thread-safety contract")
        buf: Arc<Mutex<PipeBuf>>,
        writer: bool,
    }

    impl TestPipe {
        fn pair() -> (Box<dyn HostFd>, Box<dyn HostFd>) {
            let buf = Arc::new(Mutex::new(PipeBuf::default()));
            (
                Box::new(TestPipe {
                    buf: buf.clone(),
                    writer: false,
                }),
                Box::new(TestPipe { buf, writer: true }),
            )
        }
    }

    impl HostFd for TestPipe {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn read(&mut self, out: &mut [u8]) -> Result<usize, ExecIoError> {
            if self.writer {
                return Err(ExecIoError::Other("write-only".into()));
            }
            let mut b = self.buf.lock().unwrap_or_else(|p| p.into_inner());
            if b.data.is_empty() {
                return if b.closed {
                    Ok(0)
                } else {
                    Err(ExecIoError::WouldBlock)
                };
            }
            let n = out.len().min(b.data.len());
            for slot in out[..n].iter_mut() {
                *slot = b.data.pop_front().unwrap();
            }
            Ok(n)
        }
        fn write(&mut self, src: &[u8]) -> Result<usize, ExecIoError> {
            if !self.writer {
                return Err(ExecIoError::Other("read-only".into()));
            }
            let mut b = self.buf.lock().unwrap_or_else(|p| p.into_inner());
            if b.closed {
                return Err(ExecIoError::BrokenPipe);
            }
            b.data.extend(src.iter().copied());
            Ok(src.len())
        }
        fn close(&mut self) -> Result<(), String> {
            self.buf.lock().unwrap_or_else(|p| p.into_inner()).closed = true;
            Ok(())
        }
        fn poll(&mut self, _read: bool, _write: bool, _timeout_ms: u64) -> Result<(), String> {
            Ok(())
        }
        fn dup(&self) -> Result<Box<dyn HostFd>, String> {
            Ok(Box::new(TestPipe {
                buf: self.buf.clone(),
                writer: self.writer,
            }))
        }
    }

    struct TestProc {
        id: u64,
        code: i32,
    }

    impl HostProcess for TestProc {
        fn id(&self) -> u64 {
            self.id
        }
        fn state(&mut self) -> Result<crate::host::JobState, String> {
            Ok(crate::host::JobState::Exited(self.code))
        }
        fn stop(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn resume(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn wait(&mut self) -> Result<Option<i32>, String> {
            Ok(Some(self.code))
        }
        fn kill(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn poll(&mut self, _timeout_ms: u64) -> Result<(), String> {
            Ok(())
        }
    }

    /// A host that runs every stage in-process: stdout/stderr go into the
    /// fd-1/fd-2 endpoints (shared state when `2>@1` dups them), each
    /// spawn consumes the next exit code.  Id 7 so CHILDSTATUS pids are
    /// deterministic (probes normalize them the same way).
    struct TestHost {
        stdout: Vec<u8>,
        stderr: Vec<u8>,
        codes: Mutex<VecDeque<i32>>,
        argvs: Mutex<Vec<Vec<String>>>,
    }

    impl TestHost {
        fn new(stdout: &str, stderr: &str, codes: &[i32]) -> Self {
            Self {
                stdout: stdout.as_bytes().to_vec(),
                stderr: stderr.as_bytes().to_vec(),
                codes: Mutex::new(codes.iter().copied().collect()),
                argvs: Mutex::new(Vec::new()),
            }
        }
    }

    impl HostExec for TestHost {
        fn spawn(
            &self,
            cmd: &ExecCommand,
            mut fds: Vec<Option<Box<dyn HostFd>>>,
            _env: &[(String, String)],
        ) -> Result<Box<dyn HostProcess>, String> {
            self.argvs
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(cmd.argv.clone());
            // Write both streams before closing either: with `2>@1` they
            // share one pipe, and an early close would EPIPE the second.
            let mut ends: Vec<Option<Box<dyn HostFd>>> = vec![
                fds.get_mut(1).and_then(Option::take),
                fds.get_mut(2).and_then(Option::take),
            ];
            if let Some(w) = ends[0].as_mut() {
                let _ = w.write(&self.stdout);
            }
            if let Some(w) = ends[1].as_mut() {
                let _ = w.write(&self.stderr);
            }
            for w in ends.iter_mut().flatten() {
                let _ = w.close();
            }
            let code = self
                .codes
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .pop_front()
                .unwrap_or(0);
            Ok(Box::new(TestProc { id: 7, code }))
        }

        fn pipe(&self) -> Result<(Box<dyn HostFd>, Box<dyn HostFd>), String> {
            Ok(TestPipe::pair())
        }
    }

    /// Every file open succeeds with a sink that discards: enough for the
    /// redirection tests, which only observe the command line and the
    /// capture pipes.
    struct DiscardFs;

    impl crate::host::HostFdFs for DiscardFs {
        fn open(
            &self,
            _path: &str,
            _mode: crate::host::FdMode,
        ) -> std::result::Result<Box<dyn HostFd>, String> {
            Ok(Box::new(crate::host::NullFd))
        }
    }

    fn host_interp(stdout: &str, stderr: &str, codes: &[i32]) -> Interp {
        let mut interp = Interp::new();
        interp.set_exec(Box::new(TestHost::new(stdout, stderr, codes)));
        // d19 sets it the same way: errorCode does not exist until an error.
        let _ = interp.eval("set ::errorCode NONE");
        interp
    }

    /// `catch`'s triple, with the pid deterministic (mock id 7).
    fn host_catch(interp: &mut Interp, script: &str) -> String {
        interp
            .eval(&format!(
                "set c [catch {{{script}}} r]; list $c $r $::errorCode"
            ))
            .unwrap()
            .as_str()
            .to_string()
    }

    #[test]
    fn test_host_stderr_fails() {
        // d19: stderr-fails — the message is stdout then stderr, errorCode NONE.
        let mut interp = host_interp("OUT\n", "ERR\n", &[0]);
        assert_eq!(host_catch(&mut interp, "exec mock"), "1 {OUT\nERR} NONE");
    }

    #[test]
    fn test_host_stderr_only() {
        let mut interp = host_interp("", "ERR\n", &[0]);
        assert_eq!(host_catch(&mut interp, "exec mock"), "1 ERR NONE");
    }

    #[test]
    fn test_host_stderr_ignorestderr() {
        let mut interp = host_interp("OUT\n", "ERR\n", &[0]);
        assert_eq!(
            host_catch(&mut interp, "exec -ignorestderr mock"),
            "0 OUT NONE"
        );
    }

    #[test]
    fn test_host_stderr_keepnewline() {
        let mut interp = host_interp("OUT\n", "ERR\n", &[0]);
        assert_eq!(
            host_catch(&mut interp, "exec -keepnewline mock"),
            "1 {OUT\nERR\n} NONE"
        );
    }

    #[test]
    fn test_host_exit_code() {
        // d19: exit-code — no "(exit code N)", CHILDSTATUS carries the code.
        let mut interp = host_interp("", "", &[3]);
        assert_eq!(
            host_catch(&mut interp, "exec mock"),
            "1 {child process exited abnormally} {CHILDSTATUS 7 3}"
        );
    }

    #[test]
    fn test_host_exit_stdout() {
        let mut interp = host_interp("A\n", "", &[3]);
        assert_eq!(
            host_catch(&mut interp, "exec mock"),
            "1 {A\nchild process exited abnormally} {CHILDSTATUS 7 3}"
        );
    }

    #[test]
    fn test_host_exit_with_stderr() {
        // d19: exit-with-stderr — the stderr replaces the abnormal-exit note.
        let mut interp = host_interp("A", "B\n", &[3]);
        assert_eq!(
            host_catch(&mut interp, "exec mock"),
            "1 AB {CHILDSTATUS 7 3}"
        );
    }

    #[test]
    fn test_host_success_leaves_errorcode() {
        // d19: success-untouched — a success leaves ::errorCode alone.
        let mut interp = host_interp("hi\n", "", &[0]);
        interp.eval("set ::errorCode SENTINEL").unwrap();
        assert_eq!(host_catch(&mut interp, "exec mock"), "0 hi SENTINEL");
    }

    #[test]
    fn test_host_two_failures() {
        // d19: two-failures — the last failing stage wins the errorCode.
        let mut interp = host_interp("", "", &[1, 2]);
        assert_eq!(
            host_catch(&mut interp, "exec a | b"),
            "1 {child process exited abnormally} {CHILDSTATUS 7 2}"
        );
    }

    #[test]
    fn test_host_bad_switch() {
        // tclsh's index-lookup refusal (native path's test_exec_bad_switch,
        // on the host path's scanner now too).
        let mut interp = host_interp("", "", &[]);
        assert_eq!(
            host_catch(&mut interp, "exec -badswitch echo hello"),
            "1 {bad option \"-badswitch\": must be -ignorestderr, -keepnewline, or --} {TCL LOOKUP INDEX option -badswitch}"
        );
    }

    #[test]
    fn test_host_trailing_pipe() {
        let mut interp = host_interp("", "", &[]);
        assert_eq!(
            host_catch(&mut interp, "exec mock |"),
            "1 {illegal use of | or |& in command} {TCL OPERATION EXEC PIPESYNTAX}"
        );
    }

    #[test]
    fn test_host_no_command() {
        // C36's host-path remainder: redirections but no command is the
        // misplaced-| error (native path's d19: before-spawn).
        let mut interp = host_interp("", "", &[]);
        assert_eq!(
            host_catch(&mut interp, "exec > somewhere"),
            "1 {illegal use of | or |& in command} {TCL OPERATION EXEC PIPESYNTAX}"
        );
    }

    #[test]
    fn test_host_2at1_not_last() {
        let mut interp = host_interp("", "", &[]);
        assert_eq!(
            host_catch(&mut interp, "exec mock 2>@1 | mock"),
            "1 {must specify \"2>@1\" as last word in command} {TCL OPERATION EXEC PIPESYNTAX}"
        );
    }

    #[test]
    fn test_host_2at1_merged() {
        // d19: merged — both streams on one pipe, in the order written.
        let mut interp = host_interp("1\n2\n", "E1\nE2\n", &[0]);
        assert_eq!(
            host_catch(&mut interp, "exec mock 2>@1"),
            "0 {1\n2\nE1\nE2} NONE"
        );
    }

    #[test]
    fn test_host_channel_redirect_refused() {
        // C31's standing limit stays an explicit error on the host path.
        let mut interp = host_interp("", "", &[]);
        assert_eq!(
            host_catch(&mut interp, "exec mock >@ stdout"),
            "1 {redirection to a channel is not supported by the host's exec} NONE"
        );
    }

    #[test]
    fn test_host_attached_target_not_an_argument() {
        // Attached targets (`>file`) are redirections, not arguments
        // (d19: attached): with a discard fs the command runs and its
        // argv carries only the command words.
        let host = Arc::new(TestHost::new("", "", &[0]));
        let mut interp = Interp::new();
        interp.set_exec(Box::new(RecordingHost(host.clone())));
        interp.set_fd_fs(Box::new(DiscardFs));
        let _ = interp.eval("set ::errorCode NONE");
        let r = host_catch(&mut interp, "exec echo hi >somewhere");
        assert_eq!(r, "0 {} NONE");
        let argvs = host.argvs.lock().unwrap_or_else(|p| p.into_inner());
        assert_eq!(
            argvs.as_slice(),
            [vec!["echo".to_string(), "hi".to_string()]]
        );
    }

    struct RecordingHost(Arc<TestHost>);

    impl HostExec for RecordingHost {
        fn spawn(
            &self,
            cmd: &ExecCommand,
            fds: Vec<Option<Box<dyn HostFd>>>,
            env: &[(String, String)],
        ) -> Result<Box<dyn HostProcess>, String> {
            self.0.spawn(cmd, fds, env)
        }
        fn pipe(&self) -> Result<(Box<dyn HostFd>, Box<dyn HostFd>), String> {
            self.0.pipe()
        }
    }
}

// ── tcl::process（9.1 的子进程管理 ensemble，tclProcess.c 对应物）──────
// 表 = 进程级全局（C 的 infoTablePerResolvedPid 同律）：pid → 终态 +
// purge 位。句柄所有权不动：exec & 子进程的 Child 仍在
// `interp.background_children`（收割/`wait` 既有面），open | 管线的
// Child 在 PipeChannel——表的刷新借用两边（Own 位移交
// `refresh_own_entry`，Chan 位移交通道表的 pipe_try_wait/pipe_wait）。
// 语义按 C：任何 waitpid 见终态 → purge=1；autopurge(默认开) → 即刻
// 摘表。挂起（终态未 purge、autopurge 关）的条目留在 list/status，
// `purge` 显式清。

/// 一条登记记录（ProcessInfo 对应物）：终态（WaitProcessStatus 的
/// EXITED/SIGNALED 面沿 [`ExitKind`] 折叠）+ purge 位 + 归属（chan =
/// open | 管线通道持有；false = exec & 的 detached 面——reap 通道扫
/// detList 时可翻 purge 位）。
#[derive(Debug, Clone, Copy)]
enum ProcEntry {
    /// 仍在跑（无终态观察）。
    Running { chan: bool },
    /// 终态在案；purge 位（autopurge 关时挂起等显式 purge / detach 面）。
    Done {
        kind: ExitKind,
        purge: bool,
        chan: bool,
    },
}

static PROCESS_TABLE: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<u32, ProcEntry>>,
> = std::sync::OnceLock::new();

fn process_table() -> std::sync::MutexGuard<'static, std::collections::HashMap<u32, ProcEntry>> {
    PROCESS_TABLE
        .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
        .lock()
        .unwrap()
}

static PROCESS_AUTOPURGE: AtomicBool = AtomicBool::new(true);

fn process_autopurge() -> bool {
    PROCESS_AUTOPURGE.load(Ordering::Relaxed)
}

/// 登记一个受管子进程（TclProcessCreated 对应物——exec & 与 open | 管
/// 线在 spawn 点登记；前台 exec 在收尾点登记终态）。重复登记（pid 复
/// 用）覆盖旧条目。
pub(crate) fn process_register(pid: u32) {
    let mut t = process_table();
    t.entry(pid).or_insert(ProcEntry::Running { chan: false });
}

/// open | 管线的登记（chan 归属——reap 通道不扫；摘除走通道 close 的
/// detach 面）。
pub(crate) fn process_register_chan(pid: u32) {
    let mut t = process_table();
    t.entry(pid).or_insert(ProcEntry::Running { chan: true });
}

/// TclProcessWait 形的终态观察（exec 收尾/收割通道/`wait`/管线 close）：
/// 终态即 purge=1；autopurge 开 → 即刻摘表。
pub(crate) fn process_record_exit(pid: u32, kind: ExitKind) {
    let mut t = process_table();
    let purge_now = process_autopurge();
    match t.get_mut(&pid) {
        Some(e) if matches!(e, ProcEntry::Running { .. }) => {
            let chan = match e {
                ProcEntry::Running { chan } => *chan,
                _ => false,
            };
            *e = ProcEntry::Done {
                kind,
                purge: true,
                chan,
            };
            if purge_now {
                t.remove(&pid);
            }
        }
        // 终态已观察过：等待中的引用不可再变（waitpid 复收错误由句柄侧
        // 自理）；autopurge 开时旧终态早已摘表。
        _ => {}
    }
}

/// RefreshProcessInfo 形的终态观察（`tcl::process status` 专用）：记
/// 终态但**不动 purge 位**（C 同律——status 面不摘表；autopurge 开也
/// 保留，等下一次 TclProcessWait 形观察/显式 purge 收走）。
fn process_record_observed(pid: u32, kind: ExitKind) {
    let mut t = process_table();
    if let Some(e) = t.get_mut(&pid) {
        if matches!(e, ProcEntry::Running { .. }) {
            let chan = match e {
                ProcEntry::Running { chan } => *chan,
                _ => false,
            };
            *e = ProcEntry::Done {
                kind,
                purge: false,
                chan,
            };
        }
    }
}

/// detach 面（ClosePipeline 的 Tcl_DetachPids 通道态翻面）：终态在案
/// 而 purge 未置的条目翻 purge=1（autopurge 开 → 即摘）。close 时句柄
/// 已被 status -wait 消费、终态无法再观察的挂起条目由此收口。
pub(crate) fn process_detach_mark(pid: u32) {
    let mut t = process_table();
    let purge_now = process_autopurge();
    if let Some(ProcEntry::Done { purge, .. }) = t.get_mut(&pid) {
        if !*purge {
            *purge = true;
            if purge_now {
                t.remove(&pid);
            }
        }
    }
}

/// 显式 purge（ProcessPurgeObjCmd 对应物）：先收割一遍（ReapDetachedProcs
/// 面），再摘 purge 位的条目（全表或给定 pid）。
fn process_purge(interp: &mut Interp, pids: Option<&Value>) -> Result<()> {
    let filter: Option<Vec<u32>> = match pids {
        None => None,
        Some(listval) => {
            let items = listval.as_list().unwrap_or_default();
            let mut v = Vec::with_capacity(items.len());
            for x in &items {
                v.push(
                    x.as_int()
                        .ok_or_else(|| process_int_err(interp, x.as_str()))?
                        as u32,
                );
            }
            Some(v)
        }
    };
    process_reap_background_with(interp, &mut |_, _| {});
    // detList 扫描面（ReapDetachedProcs 对已被 status 观察过的 detached
    // 条目）：own 归属 + 终态在案 + purge 未置 → TclProcessWait 的
    // purge=1/autopurge 摘表（chan 归属属通道——不在此翻）。
    {
        let mut t = process_table();
        let purge_now = process_autopurge();
        let own_done: Vec<u32> = t
            .iter()
            .filter(|(_pid, e)| {
                matches!(
                    e,
                    ProcEntry::Done {
                        purge: false,
                        chan: false,
                        ..
                    }
                )
            })
            .map(|(pid, _)| *pid)
            .collect();
        for pid in own_done {
            if let Some(ProcEntry::Done { purge, .. }) = t.get_mut(&pid) {
                *purge = true;
            }
            if purge_now {
                t.remove(&pid);
            }
        }
    }
    let mut t = process_table();
    match filter {
        None => t.retain(|_, e| !matches!(e, ProcEntry::Done { purge: true, .. })),
        Some(pids) => {
            for pid in pids {
                if matches!(t.get(&pid), Some(ProcEntry::Done { purge: true, .. })) {
                    t.remove(&pid);
                }
            }
        }
    }
    Ok(())
}

/// 收割通道（exec & 句柄 + 挂起表刷新）——Tcl_ReapDetachedProcs 对应
/// 物：WNOHANG 一遍，终态即记（含 note_child_status 供 `wait` 面）。
fn process_reap_background_with(
    interp: &mut Interp,
    note: &mut dyn FnMut(u32, std::process::ExitStatus),
) {
    let mut i = 0;
    while i < interp.background_children.len() {
        match interp.background_children[i].try_wait() {
            Ok(Some(status)) => {
                let pid = interp.background_children[i].id();
                note(pid, status);
                interp.note_child_status(pid, status);
                process_record_exit(pid, exit_kind(&status));
                interp.background_children.swap_remove(i);
            }
            Err(_) => {
                interp.background_children.swap_remove(i);
            }
            Ok(None) => i += 1,
        }
    }
}

/// 单 pid 刷新（ProcessStatusObjCmd 的 RefreshProcessInfo 对应物）。
/// `blocking` = `-wait`：终态前阻塞。返回终态（None = 仍在跑）。
fn process_refresh_one(interp: &mut Interp, pid: u32, blocking: bool) -> Option<ExitKind> {
    {
        let t = process_table();
        if let Some(ProcEntry::Done { kind, .. }) = t.get(&pid) {
            return Some(*kind);
        }
    }
    // Own 位移：exec & 的句柄在 background_children——收割并记录。
    if let Some(idx) = interp
        .background_children
        .iter()
        .position(|c| c.id() == pid)
    {
        let outcome = if blocking {
            let mut child = interp.background_children.remove(idx);
            child.wait().ok().map(|st| {
                interp.note_child_status(pid, st);
                exit_kind(&st)
            })
        } else {
            match interp.background_children[idx].try_wait() {
                Ok(Some(st)) => {
                    interp.note_child_status(pid, st);
                    interp.background_children.remove(idx);
                    Some(exit_kind(&st))
                }
                _ => None,
            }
        };
        if let Some(kind) = outcome {
            process_record_observed(pid, kind);
        }
        return outcome;
    }
    // Chan 位移：open | 管线的句柄在通道里——WNOHANG/阻塞扫描通道面。
    let statuses = if blocking {
        chan_pipe_wait_all(interp)
    } else {
        chan_pipe_try_wait_all(interp)
    };
    for (cpid, kind) in statuses {
        process_record_observed(cpid, kind);
    }
    process_table().get(&pid).and_then(|e| match e {
        ProcEntry::Done { kind, .. } => Some(*kind),
        _ => None,
    })
}

/// 扫描全部通道的管线子进程（WNOHANG 面）。
fn chan_pipe_try_wait_all(interp: &mut Interp) -> Vec<(u32, ExitKind)> {
    let mut out = Vec::new();
    for id in interp.channels.ids_in_order() {
        if let Some(mut ch) = interp.channels.get_mut(&id) {
            for (pid, kind) in ch.pipe_try_wait() {
                out.push((pid, kind));
            }
        }
    }
    out
}

/// 扫描全部通道的管线子进程（阻塞面——`-wait` 用）。
fn chan_pipe_wait_all(interp: &mut Interp) -> Vec<(u32, ExitKind)> {
    let mut out = Vec::new();
    for id in interp.channels.ids_in_order() {
        if let Some(mut ch) = interp.channels.get_mut(&id) {
            for (pid, kind) in ch.pipe_wait() {
                out.push((pid, kind));
            }
        }
    }
    out
}

fn process_int_err(interp: &mut Interp, s: &str) -> Error {
    super::list::set_error_code(interp, &ec::TCL_VALUE_NUMBER);
    Error::runtime(
        format!("expected integer but got \"{}\"", s),
        ErrorCode::Generic,
    )
}

/// tcl::process 子命令（ProcessListObjCmd/ProcessStatusObjCmd/
/// ProcessPurgeObjCmd/ProcessAutopurgeObjCmd 的逐语义对应）。
pub fn cmd_tcl_process(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    const SUBCMDS: &str = "autopurge, list, purge, or status";
    if args.len() < 2 {
        return Err(Error::wrong_args_with_usage(
            "tcl::process",
            1,
            args.len(),
            "subcommand ?arg ...?",
        ));
    }
    let raw = args[1].as_str();
    const KNOWN: [&str; 4] = ["autopurge", "list", "purge", "status"];
    let sub = if KNOWN.contains(&raw) {
        raw.to_string()
    } else {
        let hits: Vec<&str> = KNOWN
            .iter()
            .copied()
            .filter(|s| s.starts_with(raw))
            .collect();
        match hits.as_slice() {
            [one] => (*one).to_string(),
            _ => {
                super::list::set_error_code(interp, &ec::lookup_subcommand(&raw));
                return Err(Error::runtime(
                    format!(
                        "unknown or ambiguous subcommand \"{}\": must be {}",
                        raw, SUBCMDS
                    ),
                    ErrorCode::Generic,
                ));
            }
        }
    };

    match sub.as_str() {
        // autopurge ?boolean? — get/set the auto-reap flag (returns current).
        "autopurge" => {
            if args.len() > 3 {
                return Err(set_process_wrong_args("tcl::process autopurge ?flag?"));
            }
            if args.len() > 2 {
                let v = args[2]
                    .as_int()
                    .or_else(|| match args[2].as_str() {
                        "true" => Some(1),
                        "false" => Some(0),
                        _ => None,
                    })
                    .ok_or_else(|| {
                        Error::runtime(
                            format!("expected boolean value but got \"{}\"", args[2].as_str()),
                            ErrorCode::Generic,
                        )
                    })?;
                PROCESS_AUTOPURGE.store(v != 0, Ordering::Relaxed);
                return Ok(Value::from_int(v));
            }
            Ok(Value::from_int(process_autopurge() as i64))
        }
        // list — pids of tracked child processes.
        "list" => {
            if args.len() != 2 {
                return Err(set_process_wrong_args("tcl::process list"));
            }
            let t = process_table();
            let pids: Vec<Value> = t.keys().map(|p| Value::from_int(*p as i64)).collect();
            Ok(Value::from_list(&pids))
        }
        // purge ?pids? — reap finished children, drop purgable entries.
        "purge" => {
            if args.len() > 3 {
                return Err(set_process_wrong_args("tcl::process purge ?pids?"));
            }
            process_purge(interp, args.get(2))?;
            Ok(Value::empty())
        }
        // status ?-wait? ?--? ?pids? — dict pid → status obj.
        "status" => {
            let mut i = 2usize;
            let mut blocking = false;
            while i < args.len() {
                let w = args[i].as_str();
                if !w.starts_with('-') {
                    break;
                }
                match w {
                    "-wait" => {
                        blocking = true;
                        i += 1;
                    }
                    "--" => {
                        i += 1;
                        break;
                    }
                    _ => {
                        super::list::set_error_code(interp, &ec::lookup_index("switches", w));
                        return Err(Error::runtime(
                            format!("bad switches \"{}\": must be -wait or --", w),
                            ErrorCode::Generic,
                        ));
                    }
                }
            }
            let pids: Option<Vec<u32>> = match args.get(i) {
                None => None,
                Some(listval) => {
                    if i + 1 != args.len() {
                        return Err(set_process_wrong_args(
                            "::tcl::process::status ?switches? ?pids?",
                        ));
                    }
                    let mut v = Vec::new();
                    for x in listval.as_list().unwrap_or_default().iter() {
                        v.push(
                            x.as_int()
                                .ok_or_else(|| process_int_err(interp, x.as_str()))?
                                as u32,
                        );
                    }
                    Some(v)
                }
            };
            let targets: Vec<u32> = match &pids {
                Some(v) => v.clone(),
                None => process_table().keys().copied().collect(),
            };
            let mut out: Vec<(Value, Value)> = Vec::new();
            for pid in targets {
                // 未知 pid 跳过（C 同律）。
                if !process_table().contains_key(&pid) {
                    continue;
                }
                let kind = process_refresh_one(interp, pid, blocking);
                // 终态 + autopurge：条目已被摘表（process_record_exit）
                // ——不入结果（C 同律）。
                let alive = process_table().contains_key(&pid);
                let Some(kind) = kind else {
                    // 仍在跑：状态 = 空串。
                    if alive {
                        out.push((Value::from_int(pid as i64), Value::empty()));
                    }
                    continue;
                };
                if !alive {
                    continue;
                }
                out.push((
                    Value::from_int(pid as i64),
                    build_process_status_obj(kind, pid),
                ));
            }
            Ok(Value::from_dict_pairs(&out))
        }
        _ => unreachable!(),
    }
}

fn set_process_wrong_args(usage: &str) -> Error {
    Error::wrong_args_msg(format!("wrong # args: should be \"{}\"", usage))
}

/// BuildProcessStatusObj 对应物：正常退出 = "0"；仍在跑 = ""（由调用
/// 方处理）；异常 = {1 msg errorCode}。
fn build_process_status_obj(kind: ExitKind, pid: u32) -> Value {
    match kind {
        ExitKind::Ok => Value::from_int(0),
        ExitKind::Code(c) => Value::from_list(&[
            Value::from_int(1),
            Value::from_str("child process exited abnormally"),
            Value::from_list(&[
                Value::from_str("CHILDSTATUS"),
                Value::from_int(pid as i64),
                Value::from_int(c as i64),
            ]),
        ]),
        ExitKind::Signal(sig) => {
            let (name, msg) = signal_text(sig);
            Value::from_list(&[
                Value::from_int(1),
                Value::from_str(&format!("child killed: {}", msg)),
                Value::from_list(&[
                    Value::from_str("CHILDKILLED"),
                    Value::from_int(pid as i64),
                    Value::from_str(name),
                    Value::from_str(msg),
                ]),
            ])
        }
    }
}
