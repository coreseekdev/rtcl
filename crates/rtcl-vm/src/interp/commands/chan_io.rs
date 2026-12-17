//! Channel I/O commands: open, close, read, gets, seek, tell, eof, flush,
//! fconfigure, fblocked, pid, and the `chan` ensemble.
#![allow(unused_macros)]

use super::list::set_error_code as set_ec;
use crate::channel as chan;
use crate::error::{Error, ErrorCode, Result};
use crate::interp::error_code as ec;
use crate::interp::Interp;
use crate::value::Value;
use core::fmt::Write as _;
#[cfg(all(unix, feature = "exec"))]
use std::os::fd::OwnedFd;
#[cfg(all(unix, feature = "exec"))]
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

pub(crate) use super::io::resolve_prefix;
use super::io::str_table;
use super::io::{
    bail, bail_if, bail_msg, bail_msg_if, break_if, check, continue_if, let_some_break,
    let_some_or, msgerr, must_be_list, ok_if, posix, posix_error, rterr, rts, usage_err, wamsg,
};
#[cfg(all(unix, feature = "exec"))]
use super::io::{last_word_error, pipe_syntax_error};

/// Reject an unknown channel id.
macro_rules! need_chan {
    ($interp:expr, $id:expr) => {
        if !$interp.channels.contains($id) {
            return Err(chan_not_found($interp, $id));
        }
    };
}
fn io_err(msg: std::io::Error) -> Error {
    rts! { Io, msg.to_string() }
}
fn ec_raised(interp: &mut Interp, code: impl Into<String>) {
    interp.global_insert("errorCode".to_string(), Value::from_str(&code.into()));
    interp.error_state.set_err_code_raised(true);
}

fn ch_opt<'a>(interp: &'a Interp, id: &str) -> Option<std::cell::Ref<'a, dyn chan::Channel>> {
    interp.channels.get(id)
}
fn ch_get<'a>(interp: &'a Interp, id: &str) -> std::cell::Ref<'a, dyn chan::Channel> {
    ch_opt(interp, id).unwrap()
}
fn ch_mut_opt<'a>(
    interp: &'a mut Interp,
    id: &str,
) -> Option<std::cell::RefMut<'a, dyn chan::Channel>> {
    interp.channels.get_mut(id)
}
fn ch_mut<'a>(interp: &'a mut Interp, id: &str) -> std::cell::RefMut<'a, dyn chan::Channel> {
    ch_mut_opt(interp, id).unwrap()
}
fn cfg_opt<'a>(interp: &'a Interp, id: &str) -> Option<std::cell::Ref<'a, chan::ChannelConfig>> {
    interp.channels.config(id)
}
fn cfg_clone(interp: &Interp, id: &str) -> chan::ChannelConfig {
    cfg_opt(interp, id).map(|c| c.clone()).unwrap_or_default()
}
fn refl<'a>(interp: &'a Interp, id: &str) -> Option<&'a ReflectedChannel> {
    interp.reflected.get(id)
}
fn refl_mut<'a>(interp: &'a mut Interp, id: &str) -> Option<&'a mut ReflectedChannel> {
    interp.reflected.get_mut(id)
}
fn trans<'a>(interp: &'a Interp, id: &str) -> Option<&'a ChannelTransform> {
    interp.transforms.get(id)
}
fn trans_mut<'a>(interp: &'a mut Interp, id: &str) -> Option<&'a mut ChannelTransform> {
    interp.transforms.get_mut(id)
}

macro_rules! refl_set {
    ($interp:expr, $id:expr, |$r:ident| $field:ident = $val:expr) => {
        if let Some($r) = refl_mut($interp, $id) {
            $r.$field = $val;
        }
    };
}
macro_rules! refl_call {
    ($interp:expr, $id:expr, |$r:ident| $call:expr) => {
        if let Some($r) = refl_mut($interp, $id) {
            $call;
        }
    };
}
macro_rules! trans_set {
    ($interp:expr, $id:expr, |$t:ident| $field:ident = $val:expr) => {
        if let Some($t) = trans_mut($interp, $id) {
            $t.$field = $val;
        }
    };
}
macro_rules! trans_call {
    ($interp:expr, $id:expr, |$t:ident| $call:expr) => {
        if let Some($t) = trans_mut($interp, $id) {
            $call;
        }
    };
}

/// 读端 io::Error → tclsh 形：`error reading "<chan>": <strerror>` +
/// POSIX errorCode（errno 已知时）。tclsh 实测：async 死路 gets →
/// `error reading "sockX": socket is not connected`、EC POSIX ENOTCONN。
///
/// zlib push 变换通道的读错误走**裸消息**（oracle 钉形：坏流 read →
/// `invalid block type` 等原文案、无 error reading 前缀、errorCode 不
/// 带——rtcl 置 NONE 与 oracle 首错面一致），错误粘滞（后续读重复抛）。
fn read_io_err(interp: &mut Interp, id: &str, e: &std::io::Error) -> Error {
    if let Some(z) = e
        .get_ref()
        .and_then(|r| r.downcast_ref::<crate::channel_zlib::ZlibReadError>())
    {
        set_ec(interp, ec::NONE);
        return rts! { Generic, z.0.clone() };
    }
    if e.get_ref()
        .and_then(|r| r.downcast_ref::<chan::EilseqReadError>())
        .is_some()
    {
        // 判废段读错误（载荷形无 raw errno）：EILSEQ 文案 + POSIX EC
        // （errno 84 面同形——errno_text 84 条目的文案/EC 原样）。
        set_ec(
            interp,
            ec::POSIX_EILSEQ_INVALID_OR_INCOMPLETE_MULTIBYTE_OR_WIDE_CHARACTER,
        );
        return rterr! { Io, "error reading \"{}\": invalid or incomplete multibyte or wide character", id };
    }
    posix! { interp, e, "error reading \"{}\"", id }
}

/// 读错误的 -data 选项位（tclIOCmd.c Tcl_ReadObjCmd 律 2026-12-10）：
/// 阻塞通道读失败 → interp.error_state.err_data = 本次调用已读出的字符（恒装，
/// 空串也装——oracle `Tcl_DictObjPut -data resultPtr` 无条件面）；
/// 非阻塞通道不装（io-75.11 `dict exists -data` = 0 钉形）。判废段
/// 读错误经 EilseqReadError 载荷携带前缀，其余错误空串。
fn attach_read_data(interp: &mut Interp, blocking: bool, e: &std::io::Error) {
    if !blocking {
        // 非阻塞读错误不带 -data；**复位**槽位——错误状态是逐次的，
        // 残留的前一错误载荷不得被外层 catch 误装（io-75.13 全文件
        // 语境：前一测试的阻塞读错误载荷漏进本测试的 options）。
        interp.error_state.set_data(None);
        return;
    }
    let partial = e
        .get_ref()
        .and_then(|r| r.downcast_ref::<chan::EilseqReadError>())
        .map(|p| p.partial.clone())
        .unwrap_or_default();
    interp.error_state.set_data(Some(partial));
}

/// flush 端同形（`error flushing "<chan>": <strerror>`）。
fn flush_io_err(interp: &mut Interp, id: &str, e: &std::io::Error) -> Error {
    posix! { interp, e, "error flushing \"{}\"", id }
}

/// 输出 stage 排空前置（oracle FlushChannel 显式面）：flush/seek/
/// read/gets/close 对带滞留 stage（tclIO.c curOutPtr）的通道先出射
/// 全量——这些操作在 tclIO.c 里先 FlushChannel 再动作。stage 空 =
/// no-op（读侧只读通道常态）。
#[cfg(feature = "io")]
pub(crate) fn flush_out_stage_pre(interp: &mut Interp, id: &str) -> Result<()> {
    let staged = cfg_opt(interp, id).is_some_and(|c| !c.out_stage.is_empty());
    ok_if! { !staged, () }
    let (mut ch, mut cfg) = interp.channels.channel_ctx_mut(id).ok_or_else(|| {
        rterr! { Io, "can not find channel named \"{}\"", id }
    })?;
    let mapped = chan::drain_out_stage(&mut *ch, &mut *cfg);
    drop(ch);
    drop(cfg);
    mapped.map_err(|e| flush_io_err(interp, id, &e))
}

impl Interp {
    /// 进程退出前的通道冲刷（TIP#398 / tclIO.c TclFinalizeIOSubsystem）：
    /// **阻塞**通道把 stage + 通道输出缓冲全量外送；**非阻塞**通道丢弃
    /// （退出不因对端不读而阻塞、也不报 EPIPE——io-29.33 阻塞文件被冲刷
    /// 而 io-29.33b 非阻塞 stdout 不冲刷）。宿主在 drop 解释器前调用。
    pub fn flush_on_exit(&mut self) {
        for id in self.channels.ids_in_order() {
            let blocking = self.channels.config(&id).is_some_and(|c| c.blocking);
            continue_if! { !blocking }
            let _ = flush_out_stage_pre(self, &id);
            if let Some(mut ch) = self.channels.get_mut(&id) {
                if ch.is_writable() {
                    let _ = ch.flush();
                }
            }
        }
    }
}

fn io_err_str(msg: impl std::fmt::Display) -> Error {
    rts! { Io, msg.to_string() }
}

/// Re-export: the helper lives feature-free in commands/mod.rs (event.rs
/// needs it without the io feature).
pub(crate) use super::chan_not_found;

/// Tcl's direction mismatch failure: the channel exists but is not open
/// for the requested access. No ::errorCode (tclsh leaves it at NONE).
pub(crate) fn not_opened(interp: &mut Interp, id: &str, reading: bool) -> Error {
    set_ec(interp, ec::NONE);
    rterr! { Io, "channel \"{}\" wasn't opened for {}", id, if reading { "reading" } else { "writing" } }
}

/// Resolve an option/method/subcommand name against `table` using Tcl's
// ---------- open ----------

pub fn cmd_open(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // tclIOCmd.c Tcl_OpenObjCmd：objc 2..4（iocmd-13.1/13.2 oracle 钉形
    // 2026-12-13：Tcl_WrongNumArgs(interp, 1, objv, "fileName ?access?
    // ?permissions?")——命令词 = **实际调用名**（rename 后逐字跟随），
    // usage 只含参数形）。
    check! { args.len() < 2 || args.len() > 4, usage_err! { args[0].as_str(), 2, args.len(), "fileName ?access? ?permissions?" }, }
    let path = args[1].as_str();
    let mode = if args.len() >= 3 {
        args[2].as_str()
    } else {
        "r"
    };
    // NUL 名（filesystem-6.34 oracle 钉形 2026-12-14）：`couldn't open
    // "foo\0": filename is invalid on this platform`，EC **无**（NONE
    // ——open 的平台名检查不装 POSIX 载荷）。
    bail_if! { path.contains('\0'), interp, ec::NONE, Io, "couldn't open \"{}\": filename is invalid on this platform", path }
    // 权限位（Tcl_OpenObjCmd 律：legacy "0"-前缀 → 八进制补 0o 前缀
    // 再 GetInt；否则 GetInt——io-40.2 0o600 形；上限 0o7777）。
    let permissions: Option<u32> = if args.len() == 4 {
        let raw = args[3].as_str();
        let v = if raw.starts_with('0')
            && raw.len() > 1
            && !raw.starts_with("0o")
            && !raw.starts_with("0x")
        {
            crate::value::Value::from_str(&format!("0o{}", &raw[1..])).as_int()
        } else {
            args[3].as_int()
        };
        match v {
            Some(p) if p >= 0 && p <= 0o7777 => Some(p as u32),
            _ => {
                bail! { interp, ec::TCL_VALUE_NUMBER, Generic, "expected integer but got \"{}\"", raw }
            }
        }
    } else {
        None
    };

    // Pipe channel: open |command ?mode?
    if let Some(cmd_str) = path.strip_prefix('|') {
        return open_pipe(interp, cmd_str.trim(), mode);
    }

    // ZipFS virtual filesystem (absolute //zipfs: paths, or relative paths
    // when the interpreter cwd is inside zipfs).
    if let Some(zpath) = super::io::zipfs_path_of(interp, path) {
        let wrmax = interp
            .read_var("::tcl::zipfs::wrmax")
            .ok()
            .and_then(|v| v.as_int())
            .unwrap_or(2_147_483_647);
        let chan = interp
            .zipfs
            .open_channel(&zpath, mode, wrmax)
            .map_err(|e| rts! { Io, e })?;
        let binary = mode.to_ascii_lowercase().contains('b');
        let id = interp.channels.install_opened(chan, binary).map_err(|e| {
            posix! { interp, &e, "couldn't open \"{}\"", path }
        })?;
        interp.channels.set_channel_path(&id, &zpath);
        return Ok(Value::from_str(&id));
    }

    let host_path_owned = {
        let enc = interp.channels.system_encoding.clone();
        super::io::path_to_host_enc(path, &enc)
    };
    let (chan, binary) = interp
        .host
        .host_fs
        .open(&host_path_owned, mode, permissions.unwrap_or(0o666))
        .map_err(|e| {
            // 访问串解析错误面（AccessError 随 io::Error 承载）：EC 与
            // errorInfo 装饰按形（tclIOUtil.c invAccessMode / TclGetOpenMode）。
            if e.kind() == std::io::ErrorKind::InvalidInput {
                if let Some(acc) = e
                    .get_ref()
                    .and_then(|r| r.downcast_ref::<chan::OpenAccessError>())
                {
                    if let chan::AccessError::SplitList(msg) = &acc.0 {
                        // 12.6 钉形：errorInfo = 消息 + while-processing 行
                        //（命令帧装饰随后由 eval 层补）。
                        let info = format!(
                            "{}\n    while processing open access modes \"{}\"",
                            msg, mode
                        );
                        interp.error_state.set_err_info(Some(info));
                        interp.error_state.set_err_fresh(false);
                    }
                    if acc.0.has_ec() {
                        set_ec(interp, ec::TCL_OPENMODE_INVALID);
                    } else {
                        set_ec(interp, ec::NONE);
                    }
                    return Error::Msg(acc.0.message());
                }
            }
            posix! { interp, &e, "couldn't open \"{}\"", path }
        })?;
    let id = interp
        .channels
        .install_opened(chan, binary)
        .map_err(|e| posix! { interp, &e, "couldn't open \"{}\"", path })?;
    // -stat 实值面（iocmd-13.12）：文件通道记打开路径。
    interp.channels.set_channel_path(&id, path);
    Ok(Value::from_str(&id))
}

#[cfg(all(unix, feature = "exec"))]
fn open_pipe(interp: &mut Interp, cmd_str: &str, mode: &str) -> Result<Value> {
    let elems_v = crate::value::parse_list_full(cmd_str).map_err(|e| {
        set_ec(interp, &ec::value_list(&e.code));
        rts! { Generic, e.message }
    })?;
    let mut elems: Vec<String> = elems_v
        .into_iter()
        .map(|v| v.as_str().to_string())
        .collect();

    fn bad_redirect_mode(interp: &mut Interp, msg: &str) -> Error {
        set_ec(interp, ec::TCL_OPERATION_EXEC_BADREDIRECT);
        rts! { Generic, msg.to_string() }
    }
    fn take_word(
        interp: &mut Interp,
        elems: &[String],
        i: usize,
        word: &str,
    ) -> Result<(String, usize)> {
        if i + 1 >= elems.len() {
            return Err(last_word_error(interp, word));
        }
        Ok((elems[i + 1].clone(), 2))
    }

    enum Target {
        File(std::fs::File),
        Chan(OwnedFd),
    }
    impl Target {
        fn stdio(&self) -> Result<Stdio> {
            Ok(match self {
                Target::File(f) => Stdio::from(f.try_clone().map_err(io_err)?),
                Target::Chan(fd) => Stdio::from(fd.try_clone().map_err(io_err)?),
            })
        }
    }
    fn set_out(
        word: String,
        append: bool,
        file: &mut Option<(String, bool)>,
        chan: &mut Option<String>,
    ) {
        if let Some(ch) = word.strip_prefix('@') {
            *chan = Some(ch.to_string());
            *file = None;
        } else {
            *file = Some((word, append));
            *chan = None;
        }
    }
    fn set_in(word: String, file: &mut Option<String>, chan: &mut Option<String>) {
        if let Some(ch) = word.strip_prefix('@') {
            *chan = Some(ch.to_string());
            *file = None;
        } else {
            *file = Some(word);
            *chan = None;
        }
    }

    let mut input_literal: Option<String> = None;
    let mut input_file: Option<String> = None;
    let mut input_chan: Option<String> = None;
    let mut output_file: Option<(String, bool)> = None;
    let mut output_chan: Option<String> = None;
    let mut error_file: Option<(String, bool)> = None;
    let mut error_chan: Option<String> = None;
    let mut error_to_output = false;
    let mut last_bar: isize = -1;
    let mut need_cmd = true;
    let mut i = 0usize;
    while i < elems.len() {
        let e = elems[i].clone();
        let bytes = e.as_bytes();
        let first = bytes.first().copied().unwrap_or(b' ');
        let p: &str = if bytes.first().is_some_and(|b| b.is_ascii()) {
            &e[1..]
        } else {
            ""
        };
        let mut skip = 0usize;
        match first {
            b'|' => {
                let p2 = p.strip_prefix('&').unwrap_or(p);
                if p2.is_empty() {
                    check! { i as isize == last_bar + 1 || i == elems.len() - 1, pipe_syntax_error(interp) }
                }
                last_bar = i as isize;
                need_cmd = true;
            }
            b'<' => {
                if let Some(rest) = p.strip_prefix('<') {
                    input_file = None;
                    if rest.is_empty() {
                        let (w, sk) = take_word(interp, &elems, i, &e)?;
                        input_literal = Some(w);
                        skip = sk;
                    } else {
                        input_literal = Some(rest.to_string());
                        skip = 1;
                    }
                } else {
                    input_literal = None;
                    let (w, sk) = if p.is_empty() {
                        take_word(interp, &elems, i, &e)?
                    } else {
                        (p.to_string(), 1)
                    };
                    skip = sk;
                    set_in(w, &mut input_file, &mut input_chan);
                }
            }
            b'>' => {
                let mut rest = p;
                let mut append = false;
                if let Some(r) = rest.strip_prefix('>') {
                    append = true;
                    rest = r;
                }
                let ejoin = rest.starts_with('&');
                if ejoin {
                    rest = &rest[1..];
                }
                let (w, sk) = if rest.is_empty() {
                    take_word(interp, &elems, i, &e)?
                } else {
                    (rest.to_string(), 1)
                };
                skip = sk;
                set_out(w, append, &mut output_file, &mut output_chan);
                if ejoin {
                    error_file = None;
                    error_chan = None;
                    error_to_output = true;
                }
            }
            b'2' => {
                if let Some(rest0) = p.strip_prefix('>') {
                    let mut rest = rest0;
                    let mut append = false;
                    if let Some(r) = rest.strip_prefix('>') {
                        append = true;
                        rest = r;
                    }
                    if rest == "@1" {
                        bail_if! { i != elems.len() - 1, interp, ec::TCL_OPERATION_EXEC_PIPESYNTAX, Generic, "must specify \"{}\" as last word in command", e }
                        skip = 1;
                        error_file = None;
                        error_chan = None;
                        error_to_output = true;
                    } else {
                        let (w, sk) = if rest.is_empty() {
                            take_word(interp, &elems, i, &e)?
                        } else {
                            (rest.to_string(), 1)
                        };
                        skip = sk;
                        error_to_output = false;
                        set_out(w, append, &mut error_file, &mut error_chan);
                    }
                } else {
                    need_cmd = false;
                }
            }
            _ => need_cmd = false,
        }
        if skip != 0 {
            elems.drain(i..i + skip);
        } else {
            i += 1;
        }
    }
    check! { need_cmd, pipe_syntax_error(interp) }

    let acc = chan::parse_open_access(mode).map_err(|e| {
        set_ec(
            interp,
            if e.has_ec() {
                ec::TCL_OPENMODE_INVALID
            } else {
                ec::NONE
            },
        );
        Error::Msg(e.message())
    })?;
    let (want_write, want_read) = (acc.write, acc.read);
    let output_redirected = output_file.is_some() || output_chan.is_some();
    let input_redirected = input_file.is_some() || input_literal.is_some() || input_chan.is_some();
    check! { want_read && output_redirected, bad_redirect_mode( interp, "can't read output from command: standard output was redirected", ) }
    check! { want_write && input_redirected, bad_redirect_mode( interp, "can't write input to command: standard input was redirected", ) }

    let mut stages: Vec<Vec<String>> = Vec::new();
    let mut cur: Vec<String> = Vec::new();
    let mut join_flags: Vec<bool> = Vec::new();
    for e in &elems {
        if e == "|" || e == "|&" {
            stages.push(std::mem::take(&mut cur));
            join_flags.push(e == "|&");
        } else {
            cur.push(e.clone());
        }
    }
    stages.push(cur);
    join_flags.push(false);
    for st in &stages {
        check! { st.is_empty(), pipe_syntax_error(interp) }
    }

    #[cfg(unix)]
    fn os_pipe() -> std::io::Result<(OwnedFd, OwnedFd)> {
        use std::os::fd::FromRawFd;
        let mut fds = [0i32; 2];
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok((unsafe { OwnedFd::from_raw_fd(fds[0]) }, unsafe {
            OwnedFd::from_raw_fd(fds[1])
        }))
    }

    let (stage0_stdin, in_write, input_temp_path) = if let Some(data) = &input_literal {
        let p = unique_temp_path("rtclpipe");
        std::fs::write(&p, data.as_bytes())
            .map_err(|err| posix! { interp, &err, "couldn't create input file for command" })?;
        let f = std::fs::File::open(&p)
            .map_err(|err| posix! { interp, &err, "couldn't create input file for command" })?;
        (Stdio::from(f), None, Some(p))
    } else if let Some(name) = &input_chan {
        (
            Stdio::from(channel_fd_for_child(interp, name, false)?),
            None,
            None,
        )
    } else if let Some(spec) = &input_file {
        let f = std::fs::File::open(spec)
            .map_err(|err| posix! { interp, &err, "couldn't read file \"{}\"", spec })?;
        (Stdio::from(f), None, None)
    } else if want_write {
        let (r, w) = os_pipe()
            .map_err(|err| posix! { interp, &err, "couldn't create input pipe for command" })?;
        (Stdio::from(r), Some(w), None)
    } else {
        (Stdio::inherit(), None, None)
    };

    let output_target: Option<Target> = if let Some((spec, append)) = &output_file {
        let f = open_redirect_file(spec, *append)
            .map_err(|err| posix! { interp, &err, "couldn't write file \"{}\"", spec })?;
        Some(Target::File(f))
    } else if let Some(name) = &output_chan {
        Some(Target::Chan(channel_fd_for_child(interp, name, true)?))
    } else {
        None
    };
    let (out_read, out_write_for_err) = if output_target.is_none() && want_read {
        let (r, w) = os_pipe()
            .map_err(|err| posix! { interp, &err, "couldn't create output pipe for command" })?;
        (Some(r), Some(w))
    } else {
        (None, None)
    };

    let mut stderr_capture: Option<std::fs::File> = None;
    enum ErrTarget {
        Target(Target),
        Capture(std::fs::File),
        Inherit,
    }
    let err_target: ErrTarget = if let Some((spec, append)) = &error_file {
        let f = open_redirect_file(spec, *append)
            .map_err(|err| posix! { interp, &err, "couldn't write file \"{}\"", spec })?;
        ErrTarget::Target(Target::File(f))
    } else if let Some(name) = &error_chan {
        ErrTarget::Target(Target::Chan(channel_fd_for_child(interp, name, true)?))
    } else if error_to_output {
        if let Some(t) = &output_target {
            ErrTarget::Target(Target::File(match t {
                Target::File(f) => f.try_clone().map_err(io_err)?,
                Target::Chan(_) => unreachable!(),
            }))
        } else if let Some(w) = &out_write_for_err {
            ErrTarget::Target(Target::Chan(w.try_clone().map_err(io_err)?))
        } else {
            ErrTarget::Target(Target::Chan(dup_parent_stdout_fd()))
        }
    } else {
        let p = unique_temp_path("rtclstderr");
        match (std::fs::File::create(&p), std::fs::File::open(&p)) {
            (Ok(wf), Ok(rf)) => {
                stderr_capture = Some(rf);
                let _ = std::fs::remove_file(&p);
                ErrTarget::Capture(wf)
            }
            _ => ErrTarget::Inherit,
        }
    };

    let mut stage0_stdin_opt: Option<Stdio> = Some(stage0_stdin);
    let nstages = stages.len();
    let mut children: Vec<Child> = Vec::with_capacity(nstages);
    let mut boundary: Option<(OwnedFd, OwnedFd)> = None;
    for (si, stage) in stages.iter().enumerate() {
        let last = si == nstages - 1;
        let mut cmd = Command::new(&stage[0]);
        cmd.args(&stage[1..]);
        if si == 0 {
            cmd.stdin(
                stage0_stdin_opt
                    .take()
                    .expect("stage0 stdin set before spawn loop"),
            );
        } else if let Some((r, _)) = &boundary {
            cmd.stdin(Stdio::from(r.try_clone().map_err(io_err)?));
        } else {
            cmd.stdin(Stdio::inherit());
        }
        let mut next_boundary: Option<(OwnedFd, OwnedFd)> = None;
        let stdout_fd: Option<OwnedFd> = if last {
            match (&output_target, &out_write_for_err) {
                (Some(t), _) => {
                    cmd.stdout(t.stdio()?);
                    None
                }
                (None, Some(w)) => {
                    cmd.stdout(Stdio::from(w.try_clone().map_err(io_err)?));
                    None
                }
                (None, None) => {
                    cmd.stdout(Stdio::inherit());
                    None
                }
            }
        } else {
            let (r, w) =
                os_pipe().map_err(|err| posix! { interp, &err, "couldn't create pipe" })?;
            let w_child = w.try_clone().map_err(io_err)?;
            let w_join = w_child.try_clone().map_err(io_err)?;
            next_boundary = Some((r, w));
            cmd.stdout(Stdio::from(w_child));
            Some(w_join)
        };
        if join_flags[si] {
            let fd = match (&stdout_fd, &output_target, &out_write_for_err) {
                (Some(w), _, _) => w.try_clone().map_err(io_err)?,
                (None, Some(Target::File(f)), _) => OwnedFd::from(f.try_clone().map_err(io_err)?),
                (None, Some(Target::Chan(fd)), _) => fd.try_clone().map_err(io_err)?,
                (None, None, Some(w)) => w.try_clone().map_err(io_err)?,
                (None, None, None) => dup_parent_stdout_fd(),
            };
            cmd.stderr(Stdio::from(fd));
        } else {
            match &err_target {
                ErrTarget::Target(t) => {
                    cmd.stderr(t.stdio()?);
                }
                ErrTarget::Capture(f) => {
                    cmd.stderr(Stdio::from(f.try_clone().map_err(io_err)?));
                }
                ErrTarget::Inherit => {
                    cmd.stderr(Stdio::inherit());
                }
            }
        }
        let mut c = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let text = super::io::io_error_text(&e, "i/o error");
                if let Some((_, name)) = e.raw_os_error().and_then(super::io::errno_text) {
                    set_ec(interp, &ec::posix(name, &text));
                }
                return Err(rterr! { Io, "couldn't execute \"{}\": {}", stage[0], text });
            }
        };
        let _ = c.stdout.take();
        boundary = next_boundary;
        children.push(c);
    }
    if let Some(p) = input_temp_path {
        let _ = std::fs::remove_file(p);
    }
    let mut it = children.into_iter();
    let first = it.next().unwrap();
    let extra: Vec<Child> = it.collect();
    let reader = out_read.map(ChildStdout::from);
    let pipe = chan::PipeChannel::from_parts(
        first,
        extra,
        reader,
        in_write.map(ChildStdin::from),
        stderr_capture,
    );
    let id = format!("file{}", pipe.pid());
    for p in chan::Channel::pids(&pipe) {
        super::exec_cmd::process_register_chan(p);
    }
    interp.channels.register(id.clone(), Box::new(pipe));
    Ok(Value::from_str(&id))
}

/// wasm 等无 OS 进程模型的目标：`open "|…"` 无 fork/spawn、无 fd 面——
/// 返回清晰的不可用错误（宿主侧 exec 走 dynmod 注入，不经此处）。
#[cfg(not(all(unix, feature = "exec")))]
fn open_pipe(_interp: &mut Interp, _cmd_str: &str, _mode: &str) -> Result<Value> {
    Err(rts! { Generic, "open: command pipelines are not supported in this build".to_string() })
}

/// @fileId 重定向的子进程 fd（Channel::dup_for_child）。
#[cfg(all(unix, feature = "exec"))]
fn channel_fd_for_child(interp: &mut Interp, name: &str, writing: bool) -> Result<OwnedFd> {
    check! { !interp.channels.contains(name), super::chan_not_found(interp, name) }
    let dup_res = ch_mut_opt(interp, name).map(|mut ch| ch.dup_for_child(writing));
    let dup = match dup_res {
        None => return Err(super::chan_not_found(interp, name)),
        Some(r) => match r {
            Ok(d) => d,
            Err(e) => return Err(rts! { Io, e.to_string() }),
        },
    };
    match dup {
        Some(fd) => Ok(fd),
        None => Err(not_opened(interp, name, !writing)),
    }
}

/// 父进程自身 stdout 的 dup（写管线 2>@1/|& 的 errorFile = 父 stdout 面）。
#[cfg(all(unix, feature = "exec"))]
fn dup_parent_stdout_fd() -> OwnedFd {
    {
        use std::os::fd::FromRawFd;
        let raw = unsafe { libc::dup(1) };
        if raw < 0 {
            unsafe {
                let path = b"/dev/null\0";
                OwnedFd::from_raw_fd(libc::open(
                    path.as_ptr() as *const libc::c_char,
                    libc::O_WRONLY,
                ))
            }
        } else {
            unsafe { OwnedFd::from_raw_fd(raw) }
        }
    }
}

#[allow(dead_code)]
fn open_redirect_file(spec: &str, append: bool) -> std::io::Result<std::fs::File> {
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

#[allow(dead_code)]
fn unique_temp_path(tag: &str) -> std::path::PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "{}_{}_{}_{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
        n
    ))
}

// ---------- close ----------

/// Drain a channel's pending output overflow queue (close-time).
fn drain_close_queue(interp: &mut Interp, id: &str) -> Result<()> {
    if ch_mut_opt(interp, id).is_some_and(|ch| ch.pending_output() > 0) {
        let drained = {
            let mut ch = interp.channels.get_mut(id).unwrap();
            chan::drain_out_queue_for_close(&mut *ch)
        };
        drained.map_err(|e| flush_io_err(interp, id, &e))?;
    }
    Ok(())
}

pub fn cmd_close(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    check! { args.len() < 2 || args.len() > 3, usage_err! { "close", 2, args.len(), crate::interp::registry::usage("close") } }
    let id = args[1].as_str();
    // Reflected/transform handlers run their finalize/drain methods first;
    // a missing channel raises with TCL LOOKUP CHANNEL.
    need_chan!(interp, id);
    // `close channel ?direction?`（Tcl_CloseObjCmd → Tcl_CloseEx 律，
    // chan-io-28.6/28.7 oracle 钉形 2026-12-13）：方向词 = 唯一前缀
    //（`w`/`r` 均可；`""` 双命中 = ambiguous），坏词/歧义词报
    // `bad|ambiguous direction "X": must be read or write`（EC = TCL
    // LOOKUP INDEX direction）。侧未开 → `Half-close of X-side not
    // possible, side not opened or already closed`（EC NONE）。双向通道
    // = 真半关（管道落侧 fd / socket shutdown；文件族 close2Proc
    // EINVAL → rc1 空消息、侧原样、写侧 flush 死位）；单向通道关其
    // 唯一开启方向 = 落整关闭。
    if let Some(dir) = args.get(2).map(|v| v.as_str()) {
        const DIRS: &[&str] = &["read", "write"];
        let ambiguous = DIRS.iter().filter(|d| d.starts_with(dir)).count() > 1;
        let which = match resolve_prefix(DIRS, dir) {
            Ok(w) => w,
            Err(()) => {
                set_ec(
                    interp,
                    &format!(
                        "TCL LOOKUP INDEX direction {}",
                        crate::value::tcl_quote(dir)
                    ),
                );
                let kind = if ambiguous { "ambiguous" } else { "bad" };
                return Err(rterr! { Io, "{kind} direction \"{dir}\": must be read or write" });
            }
        };
        let (readable, writable) = interp.channels.directions(id);
        let closing = if which == "read" { readable } else { writable };
        bail_msg_if! { !closing, interp, ec::NONE, "Half-close of {which}-side not possible, side not opened or already closed" }
        if readable && writable {
            // 双向通道：半关本身（CloseWrite 先冲输出队——FlushChannel
            // 在 close2Proc 之前把队列写穿，oracle probe6 mid 钉形）。
            if which == "write" {
                flush_out_stage_pre(interp, id)?;
                drain_close_queue(interp, id)?;
            }
            let side_err = {
                let mut ch = interp.channels.get_mut(id).unwrap();
                ch.close_side(which == "write")
            };
            if let Err(_e) = side_err {
                // 文件族 EINVAL 面：rc1、空消息、EC NONE；侧原样保留。
                // 写侧：后续显式/隐式 flush 恒报 invalid argument（EC
                // POSIX EINVAL），队列保留——write_flush_dead 位承载。
                if which == "write" {
                    if let Some(mut cfg) = interp.channels.config_mut(id) {
                        cfg.write_flush_dead = true;
                    }
                }
                bail_msg! { interp, ec::NONE, "{}", String::new() }
            }
            return Ok(Value::empty());
        }
        // 单向通道 + 关其唯一开启方向 = 常规整关闭（CloseCmd 落
        // Tcl_UnregisterChannel），继续走下方整关路径。
    }
    // tclsh：close 中止涉及该通道的后台拷贝（静默——无回调、无错误）。
    cancel_copy_jobs(interp, id);
    // stage 排空前置（Tcl_Close → FlushChannel 全队列——close 失败面
    // 保留 flush 错误形）；溢出队列（非阻塞 BG_FLUSH 面）全量排空
    // 后才落通道关闭（io-53.4.1：close 丢队列 = fcopy 尾数据截断）。
    // ZipFS channels report close-time write failures as their bare OS
    // error text and close the channel even when the final flush fails.
    let is_zipfs = ch_opt(interp, id).is_some_and(|ch| ch.channel_type() == "zipfs");
    if is_zipfs {
        let has_stage = cfg_opt(interp, id).is_some_and(|c| !c.out_stage.is_empty());
        if has_stage {
            let err_text = {
                let (mut ch, mut cfg) = interp.channels.channel_ctx_mut(id).unwrap();
                chan::drain_out_stage(&mut *ch, &mut *cfg)
                    .err()
                    .map(|e| super::io::io_error_text(&e, "i/o error"))
            };
            if let Some(text) = err_text {
                let _ = interp.channels.close(id);
                return Err(rts! { Io, text });
            }
        }
    }
    flush_out_stage_pre(interp, id)?;
    drain_close_queue(interp, id)?;
    // X13/iocmd-22.x（oracle 钉形）：finalize/drain 的错误**不阻**表项
    // 摘除——通道必亡。A2 管线 close 子进程面（TclClosePipeChannel 律）：
    // stderr 捕获内容 = close 消息（EC NONE）；退出码非 0 =
    // "child process exited abnormally"（EC CHILDSTATUS pid code）。
    let reflected_res = close_reflected(interp, id);
    let close_res = interp.channels.close(id).map_err(|e| {
        if let Some(pc) = e
            .get_ref()
            .and_then(|r| r.downcast_ref::<chan::PipeCloseError>())
        {
            if let Some((pid, code)) = &pc.child_status {
                set_ec(interp, &format!("CHILDSTATUS {} {}", pid, code));
            } else if let Some((pid, name, msg)) = &pc.child_kill {
                super::list::set_error_code_list(
                    interp,
                    &["CHILDKILLED", &pid.to_string(), name, msg],
                );
            } else {
                set_ec(interp, ec::NONE);
            }
            return rts! { Io, pc.text.clone() };
        }
        let text = super::io::io_error_text(&e, "i/o error");
        if let Some((_, name)) = e.raw_os_error().and_then(super::io::errno_text) {
            set_ec(interp, &ec::posix(name, &text));
        }
        rts! { Io, text }
    });
    reflected_res?;
    close_res?;
    Ok(Value::empty())
}

/// ZipFS read-write channels share one driver cursor between reads and
/// writes; a read on a readable+writable zipfs channel flushes pending
/// output first (matching tclZipfs.c single cursor semantics).
fn flush_zipfs_rw_stage(interp: &mut Interp, id: &str) -> Result<()> {
    let flush = ch_opt(interp, id)
        .is_some_and(|ch| ch.channel_type() == "zipfs" && ch.is_readable() && ch.is_writable());
    if flush {
        flush_out_stage_pre(interp, id)?;
    }
    Ok(())
}

// ---------- read ----------

pub fn cmd_read(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 || args.len() > 3 {
        // iocmd-4.x（oracle 钉形）：read 的 usage 双用法文案。
        return Err(Error::wrong_args_msg(
            "wrong # args: should be \"read channel ?numChars?\" or \"read ?-nonewline? channel\""
                .to_string(),
        ));
    }

    let mut i = 1;
    // iocmd-4.5（oracle 钉形）：-nonewline 为**exact**匹配——前缀
    // （`-nonew`）不缩写，落通道名解析（can not find channel "-nonew"）。
    let nonewline = if args[i].as_str() == "-nonewline" {
        i += 1;
        true
    } else {
        false
    };

    check! { i >= args.len(), Error::wrong_args_msg( "wrong # args: should be \"read channel ?numChars?\" or \"read ?-nonewline? channel\"" .to_string(), ) }

    let chan_id = args[i].as_str();

    // iocmd-4.5（oracle 钉形）：通道解析先于 numChars 求值
    //（`read -nonew file4` 报 can not find channel "-nonew"）。
    let is_reflected = interp.reflected.contains_key(chan_id);
    check! { !is_reflected && !interp.channels.contains(chan_id), chan_not_found(interp, chan_id) }

    // `read channel numBytes`
    let count: Option<i64> = if i + 1 < args.len() {
        let raw = args[i + 1].as_str();
        let v = match args[i + 1].as_int() {
            Some(v) if v >= 0 => v,
            _ => {
                // Tcl_GetInt/Tcl_GetWideInt failure at the command site:
                // tclsh stamps TCL VALUE NUMBER.
                bail! { interp, ec::TCL_VALUE_NUMBER, Generic, "expected non-negative integer but got \"{}\"", raw }
            }
        };
        Some(v)
    } else {
        None
    };

    // `read channel 0` clears the channel's pending EOF/last-read state
    // (tclsh: eof after read 0 = 0, and a subsequent read can retry the
    // driver).  This applies to plain, reflected and transformed channels.
    if count == Some(0) {
        if let Some(t) = interp.transforms.get_mut(chan_id) {
            t.eof_pending = false;
            t.eof_raised = false;
        }
        refl_set! { interp, chan_id, |r| at_eof = false }
        if let Some(mut ch) = interp.channels.get_mut(chan_id) {
            ch.clear_at_eof();
        }
        return Ok(Value::from_str(""));
    }

    // Channel transforms (chan push) sit atop the base channel: the reflec-
    // ted handler (if any) is only the parent raw stream.
    if interp.transforms.contains_key(chan_id) {
        let mut data = transform_read_data(interp, chan_id, count.map(|n| n as usize))?;
        if nonewline && data.ends_with('\n') {
            data.pop();
        }
        return Ok(Value::from_str(&data));
    }

    // Reflected channels (chan create) read through their handler script.
    if let Some(data) = reflected_read(interp, chan_id, count)? {
        let mut s = data;
        if nonewline && s.ends_with('\n') {
            s.pop();
        }
        return Ok(Value::from_str(&s));
    }

    if !ch_opt(interp, chan_id).is_some_and(|ch| ch.is_readable()) {
        return Err(not_opened(interp, chan_id, true));
    }
    check! { is_copy_source(interp, chan_id), copy_busy_error(interp, chan_id, true) }
    flush_zipfs_rw_stage(interp, chan_id)?;
    // A 面 attach_read_data：strict 判废读错误的 -data 载荷抬升
    //（EilseqReadError 的 payload 随 catch 面交出；守卫先_drop_ 再
    // interp 裁决——X13 表项借用形）。
    let blocking = interp.channels.config(chan_id).map_or(true, |c| c.blocking);
    let read_res = if let Some(count) = count {
        let (mut ch, mut cfg) = interp.channels.channel_ctx_mut(chan_id).unwrap();
        chan::channel_read_chars_cfg(&mut *ch, &mut *cfg, count as usize)
    } else {
        let (mut ch, mut cfg) = interp.channels.channel_ctx_mut(chan_id).unwrap();
        chan::channel_read_all_cfg(&mut *ch, &mut *cfg)
    };
    let r = match read_res {
        Ok(s) => Ok(s),
        Err(e) => {
            attach_read_data(interp, blocking, &e);
            Err(read_io_err(interp, chan_id, &e))
        }
    };
    if let Some(_count) = count {
        let s = r?;
        Ok(Value::from_str(&s))
    } else {
        let mut s = r?;
        if nonewline && s.ends_with('\n') {
            s.pop();
        }
        Ok(Value::from_str(&s))
    }
}

// ---------- gets ----------

pub fn cmd_gets(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    check! { args.len() < 2 || args.len() > 3, usage_err! { "gets", 2, args.len(), crate::interp::registry::usage("gets") } }
    let chan_id = args[1].as_str();

    // Channel transforms (chan push) assemble transformed lines atop the
    // base channel (which may itself be reflected).
    if interp.transforms.contains_key(chan_id) {
        let line = transform_gets_line(interp, chan_id)?;
        return finish_gets(interp, args, line.as_deref());
    }

    // Reflected channels (chan create) read through their handler script.
    if let Some(line_opt) = reflected_gets(interp, chan_id)? {
        return finish_gets(interp, args, line_opt.as_deref());
    }

    need_chan!(interp, chan_id);

    if !ch_opt(interp, chan_id).is_some_and(|ch| ch.is_readable()) {
        return Err(not_opened(interp, chan_id, true));
    }
    check! { is_copy_source(interp, chan_id), copy_busy_error(interp, chan_id, true) }
    flush_zipfs_rw_stage(interp, chan_id)?;
    // 读不冲写：Tcl_GetsObj/Read 不调 FlushChannel（io-36.1.1：
    // r+ 管道 gets 前未 flush 的 puts 数据仍留输出缓冲，gets 应见
    // fblocked=1；原形前置 stage 排空把脚本提前送给子进程）。
    // X13/io.test io-6.7（2026-12-09）：`-blocking 0` 的 gets 由
    // **fd 层 O_NONBLOCK** 承接（set_sock_blocking → fill_buf EAGAIN →
    // 空表 + would_block 位 → gets = -1/blocked，数据留缓冲不消耗）。
    // 此前的 cmd_gets 就绪预检 + fill_buf 行扫描绕过了 ChannelReader
    // 的 pending/translation 缓冲（chan-16.9 的分段数据面回归）。

    let r = {
        let (mut ch, mut cfg) = interp.channels.channel_ctx_mut(chan_id).unwrap();
        chan::channel_read_line_cfg(&mut *ch, &mut *cfg)
    };
    let line = r.map_err(|e| read_io_err(interp, chan_id, &e))?;
    finish_gets(interp, args, line.as_deref())
}

/// Shared tail of `gets`: assign the result variable and build the return.
fn finish_gets(interp: &mut Interp, args: &[Value], line: Option<&str>) -> Result<Value> {
    if args.len() == 3 {
        let var_name = args[2].as_str();
        match line {
            Some(s) => {
                // gets 的返回值按**字符**计数（tclsh Tcl_NumUtfChars），
                // 不是 UTF-8 字节数。
                let len = s.chars().count() as i64;
                interp.set_var(var_name, Value::from_str(s))?;
                Ok(Value::from_int(len))
            }
            None => {
                interp.set_var(var_name, Value::from_str(""))?;
                Ok(Value::from_int(-1))
            }
        }
    } else {
        Ok(Value::from_str(line.unwrap_or("")))
    }
}

// ---------- seek ----------

pub fn cmd_seek(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    check! { args.len() < 3 || args.len() > 4, usage_err! { "seek", 3, args.len(), crate::interp::registry::usage("seek") } }
    let chan_id = args[1].as_str();
    // oracle 次序（ua2 钉形）：通道查证**先于** offset 整数解析
    //（`chan seek xx yy zz` = can not find channel named "xx"）。
    need_chan!(interp, chan_id);
    // iocmd-28.10-18（oracle 钉形）：reflected 通道的 seek = 方法调用
    //（offset + origin 词原样传入；结果整数 ≥ 0 吞掉返空、负 = "Tried
    // to seek before origin"、非整 = expected integer、错误/bad code
    // 原样上抛）；seek 方法未公布 = EINVAL seek 错面。
    let origin_word = if args.len() == 4 {
        // Tcl_SeekObjCmd：Tcl_GetIndexFromObj 唯一前缀（`cur`/`s`/`e`
        // 均合法——io-34.12 的 `seek $f -4 cur`）；坏词 = bad origin。
        match resolve_prefix(&["start", "current", "end"], args[3].as_str()) {
            Ok(name) => name.to_string(),
            Err(()) => {
                let other = args[3].as_str();
                set_ec(
                    interp,
                    &ec::lookup_index_origin(&crate::value::tcl_quote(other)),
                );
                return Err(
                    rterr! { InvalidOp, "bad origin \"{}\": must be start, current, or end", other },
                );
            }
        }
    } else {
        "start".to_string()
    };
    if interp.transforms.contains_key(chan_id) {
        let is_tell = origin_word == "current" && args[2].as_str().trim() == "0";
        if !is_tell {
            let t = interp.transforms.get(chan_id).cloned().unwrap();
            if t.writable && !t.write_buf.is_empty() {
                transform_flush_pending_write(interp, chan_id)?;
            }
            transform_seek_prelude(interp, chan_id)?;
        }
    }
    if let Some(info) = interp.reflected.get(chan_id).cloned() {
        bail_if! { !info.has("seek"), interp, ec::POSIX_EINVAL_INVALID_ARGUMENT, InvalidOp, "error during seek on \"{}\": invalid argument", chan_id }
        return invoke_handler(
            interp,
            &info.prefix,
            &["seek", &info.handle, args[2].as_str(), &origin_word],
        )
        .and_then(|v| match v.as_int() {
            Some(p) if p >= 0 => Ok(Value::empty()),
            Some(_) => Err(rts! { Generic, "Tried to seek before origin".to_string() }),
            None => Err(rterr! { Generic, "expected integer but got \"{}\"", v.as_str() }),
        });
    }
    let offset = args[2].as_int().ok_or_else(|| {
        // Tcl_GetInt 失败：TCL VALUE NUMBER（read 计数同款）。
        set_ec(interp, ec::TCL_VALUE_NUMBER);
        rterr! { Generic, "expected integer but got \"{}\"", args[2].as_str() }
    })?;
    let (origin, negative_start) = if args.len() == 4 {
        // origin 名 = Tcl_GetIndexFromObj 唯一前缀匹配（io-33.11-13/
        // 34.12：reflected driver 与测试体用 `seek $chan 0 cur` 缩写）。
        match resolve_prefix(&["start", "current", "end"], args[3].as_str()) {
            Ok("start") => (std::io::SeekFrom::Start(offset.max(0) as u64), offset < 0),
            Ok("current") => (std::io::SeekFrom::Current(offset), false),
            Ok("end") => (std::io::SeekFrom::End(offset), false),
            Ok(_) | Err(_) => {
                let other = args[3].as_str();
                set_ec(
                    interp,
                    &ec::lookup_index_origin(&crate::value::tcl_quote(other)),
                );
                return Err(
                    rterr! { InvalidOp, "bad origin \"{}\": must be start, current, or end", other },
                );
            }
        }
    } else {
        (std::io::SeekFrom::Start(offset.max(0) as u64), offset < 0)
    };

    // 文件族半关写死位（CHANNEL_CLOSEDWRITE 粘滞）：Tcl_Seek 先冲
    // 输出队 → FlushChannel EINVAL（oracle hc_probe 钉形 2026-12-13：
    // seek 落 `error during seek` EINVAL 面，队列/侧原样）。
    bail_if! { cfg_write_flush_dead(interp, chan_id), interp, ec::POSIX_EINVAL_INVALID_ARGUMENT, Io, "error during seek on \"{chan_id}\": invalid argument" }
    if has_copy_job(interp, chan_id) {
        // tclsh：后台拷贝期间 seek → file busy（EC POSIX EBUSY）。
        bail! { interp, ec::POSIX_EBUSY_FILE_BUSY, Io, "error during seek on \"{}\": file busy", chan_id }
    }
    if negative_start {
        // TclSeek: a negative offset from "start" is EINVAL。
        bail! { interp, ec::POSIX_EINVAL_INVALID_ARGUMENT, InvalidOp, "error during seek on \"{}\": invalid argument", chan_id }
    }
    // stage 排空前置（Tcl_Seek → FlushChannel 先冲输出队——seek 失败
    // 则位置不可恢复，oracle 同律）。X13 守卫形（RefMut 解引用）。
    flush_out_stage_pre(interp, chan_id)?;
    let seek_result = {
        let mut ch = interp.channels.get_mut(chan_id).unwrap();
        ch.seek(origin)
    };
    if let Err(e) = seek_result {
        return Err(super::io::seek_error(interp, chan_id, &e));
    }
    Ok(Value::empty())
}

// ---------- tell ----------

pub fn cmd_tell(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    check! { args.len() != 2, usage_err! { "tell", 2, args.len(), crate::interp::registry::usage("tell") } }
    let chan_id = args[1].as_str();
    // 通道查证（曾与 seek 的次序修正在同形守卫处被连带删除——tell 的
    // 缺失通道会 unwrap panic）。
    need_chan!(interp, chan_id);
    if has_copy_job(interp, chan_id) {
        // tclsh：后台拷贝期间 tell 返回 -1（不抛错）。
        return Ok(Value::from_int(-1));
    }
    // iocmd-28.x（oracle 钉形）：reflected 通道的 tell = `seek 0 current`
    // 方法调用——seek 方法未公布 → -1；结果整数原样；错误（含 bad
    // code）上抛。
    if let Some(info) = interp.reflected.get(chan_id).cloned() {
        ok_if! { !info.has("seek"), Value::from_int(-1) }
        return invoke_handler(
            interp,
            &info.prefix,
            &["seek", &info.handle, "0", "current"],
        )
        .and_then(|v| match v.as_int() {
            Some(p) if p >= 0 => Ok(Value::from_int(p)),
            Some(_) => Err(rts! { Generic, "Tried to seek before origin".to_string() }),
            None => Err(rterr! { Generic, "expected integer but got \"{}\"", v.as_str() }),
        });
    }
    let pos = {
        let mut ch = interp.channels.get_mut(chan_id).unwrap();
        // tclsh：不可 seek 的通道 tell 返回 -1（Tcl_Tell 失败不抛错）——
        // 管道、socket、tty stdio 都是 -1；文件/重定向 stdio 给真实位。
        match ch.tell() {
            Ok(p) => p as i64,
            Err(_) => -1,
        }
    };
    // 输出 stage 滞留计入逻辑位（oracle Tcl_Tell = fd 位 +
    // Tcl_OutputBuffered——curOutPtr 队列未落盘的字节算在访问位内；
    // chan_io_p12 tell-file 钉形：puts 5 字节后 tell = 5）。
    let staged = cfg_opt(interp, chan_id)
        .map(|c| c.out_stage.len())
        .unwrap_or(0);
    Ok(Value::from_int(pos + staged as i64))
}

// ---------- eof ----------

pub fn cmd_eof(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    check! { args.len() != 2, usage_err! { "eof", 2, args.len(), crate::interp::registry::usage("eof") } }
    let chan_id = args[1].as_str();
    // Transform channels carry their own EOF flag/residual transformed
    // buffer; reflected base is below them.
    if let Some(t) = interp.transforms.get(chan_id) {
        return Ok(Value::from_bool(t.eof_raised && t.read_buf.is_empty()));
    }
    // `chan create` channels report EOF through their read handler.
    if let Some(r) = interp.reflected.get(chan_id) {
        return Ok(Value::from_bool(r.at_eof));
    }
    need_chan!(interp, chan_id);
    // Tcl 的 EOF 是**逻辑位**：通道缓冲（filter 字节/字符残料）非空时
    // 即使底层 fd 已见 EOF 也报 0——数据消费完才算 eof（io-48.2：文件
    // 批量入 filter 后处理器按行推进，eof 在末行后变 1）。
    let has_buf = interp.channels.config(chan_id).is_some_and(|c| {
        !c.read_bytes.is_empty() || !c.read_pending.is_empty() || !c.read_chars.is_empty()
    });
    let ch = interp.channels.get_mut(chan_id).unwrap();
    let eof = ch.eof();
    Ok(Value::from_bool(eof && !has_buf))
}

// ---------- flush ----------

pub fn cmd_flush(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    check! { args.len() != 2, usage_err! { "flush", 2, args.len(), crate::interp::registry::usage("flush") } }
    let chan_id = args[1].as_str();
    need_chan!(interp, chan_id);
    if let Some(t) = interp.transforms.get(chan_id).cloned() {
        check! { !t.writable, not_opened(interp, chan_id, false) }
        transform_flush_pending_write(interp, chan_id)?;
        if !interp.reflected.contains_key(chan_id) {
            if let Some(mut ch) = interp.channels.get_mut(chan_id) {
                let _ = ch.flush();
            }
        }
        return Ok(Value::empty());
    }
    if interp.reflected.contains_key(chan_id) {
        reflected_flush_write(interp, chan_id)?;
        return Ok(Value::empty());
    }
    let writable = ch_opt(interp, chan_id).is_some_and(|ch| ch.is_writable());
    check! { !writable, not_opened(interp, chan_id, false) }
    // 文件族半关写失败面（close chan write 的 EINVAL）：CHANNEL_CLOSEDWRITE
    // 粘滞——显式 flush 恒报 invalid argument（oracle hc_probe7 钉形）。
    bail_if! { cfg_write_flush_dead(interp, chan_id), interp, &ec::posix("EINVAL", "invalid argument"), Io, "error flushing \"{chan_id}\": invalid argument" }
    // Tcl_Flush 语义：先把 stage 全量落到通道（FlushChannel 的写队列
    // 出射），再 flush 通道本体——顺序不可反：变换通道的引擎喂入与
    // async socket 的缓冲外送都发生在通道 flush 内。
    flush_out_stage_pre(interp, chan_id)?;
    let r = interp.channels.get_mut(chan_id).unwrap().flush();
    r.map_err(|e| flush_io_err(interp, chan_id, &e))?;
    Ok(Value::empty())
}

// ---------- fblocked ----------

pub fn cmd_fblocked(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    check! { args.len() != 2, usage_err! { "fblocked", 2, args.len(), crate::interp::registry::usage("fblocked") }, }
    let chan_id = args[1].as_str();
    if interp.reflected.contains_key(chan_id) {
        // Handler reads are synchronous — never blocked.
        return Ok(Value::from_bool(false));
    }
    need_chan!(interp, chan_id);
    let (readable, blocked) = {
        let ch = interp.channels.get_mut(chan_id).unwrap();
        (ch.is_readable(), ch.input_blocked())
    };
    check! { !readable, not_opened(interp, chan_id, true) }
    // X13/chan-16.9（oracle 非阻塞 gets 律 2026-12-08）：非阻塞通道的
    // EWOULDBLOCK 位（fd 层 O_NONBLOCK + fill_buf WouldBlock 落位）。
    Ok(Value::from_bool(blocked))
}

// ---------- fconfigure ----------

str_table! { fconfigure_options, "data/fconfigure_options.txt" }

str_table! { fconfigure_set_options, "data/fconfigure_set_options.txt" }

str_table! { fconfigure_socket_options, "data/fconfigure_socket_options.txt" }

str_table! { fconfigure_socket_set_options, "data/fconfigure_socket_set_options.txt" }

/// `-peername`/`-sockname` 元素序（tclsh 8.6.17 实测）：{数字地址 主机名
/// 端口}——第一元素是 NI_NUMERICHOST 数字、第二是 getnameinfo 反解名
///（127.0.0.1 → localhost）。`addrs.len()>1` 为侦听通道的多组形
///（tclsh 9.1：wildcard 侦听 v4+v6 → 六元组平铺单列表）。
#[cfg(feature = "net")]
fn sock_addr_value_multi(addrs: &[std::net::SocketAddr]) -> Value {
    let mut elems = Vec::with_capacity(addrs.len() * 3);
    for addr in addrs {
        elems.push(Value::from_str(&addr.ip().to_string()));
        elems.push(Value::from_str(&chan::sock_hostname(addr)));
        elems.push(Value::from_int(addr.port() as i64));
    }
    Value::from_list(&elems)
}

#[cfg(feature = "net")]
fn sock_addr_value(addr: &std::net::SocketAddr) -> Value {
    sock_addr_value_multi(std::slice::from_ref(addr))
}

/// 非 net 构建：socket 通道不存在（sock_local_addrs 恒 None），不可达。
#[cfg(not(feature = "net"))]
fn sock_addr_value_multi(_addrs: &[std::net::SocketAddr]) -> Value {
    Value::empty()
}

#[cfg(not(feature = "net"))]
fn sock_addr_value(_addr: &std::net::SocketAddr) -> Value {
    Value::empty()
}

/// `can't get peername/sockname: …`（POSIX errorCode 随 errno）。
#[cfg(feature = "net")]
fn sock_addr_err(interp: &mut Interp, which: &str, e: &std::io::Error) -> Error {
    posix! { interp, e, "can't get {}", which }
}

/// 非 net 构建桩（不可达）。
#[cfg(not(feature = "net"))]
fn sock_addr_err(_interp: &mut Interp, _which: &str, _e: &std::io::Error) -> Error {
    rts! { Io, "sockets not built" }
}

/// Render an `-eofchar` query the 9.1 way: the write-side eofchar is
/// gone (9.0 移除)，query 只报读侧——设置了非零字符报该字符，否则空串
///（tclsh 9.1 实测：rw 通道也是单值，`fconfigure $f -eofchar` →
/// `` 或 `z`；不再有 8.6 的二元组/带引渲染）。写侧通道的设置被忽略
///（set 路径只对 readable 存），故查询只看 eofchar_in。
fn eofchar_query(in_c: Option<char>) -> Value {
    match in_c {
        Some(c) => Value::from_str(&c.to_string()),
        None => Value::empty(),
    }
}

/// `-translation` 查询值（方向决定形状）。
fn translation_query(
    ch_read: bool,
    ch_write: bool,
    in_mode: chan::TranslationMode,
    out_mode: chan::TranslationMode,
) -> Value {
    // 方向决定查询形状：rw 恒为二元组，ro/wo 只报自己一侧
    // （tclsh 8.6.17 实测：rw 默认 "auto lf"，ro "auto"，wo "lf"）。
    let s = |m: chan::TranslationMode| Value::from_str(m.query_str());
    if ch_read && ch_write {
        Value::from_list(&[s(in_mode), s(out_mode)])
    } else if ch_read {
        s(in_mode)
    } else {
        s(out_mode)
    }
}

fn parse_buffering(val: &str) -> Option<chan::Buffering> {
    match val {
        "full" => Some(chan::Buffering::Full),
        "line" => Some(chan::Buffering::Line),
        "none" => Some(chan::Buffering::None),
        _ => None,
    }
}

fn parse_eofchar(interp: &mut Interp, val: &str) -> Result<Option<char>> {
    let b = val.as_bytes();
    let ok_first = b.first().is_some_and(|&c| c < 0x80 && c != 0);
    if b.is_empty() {
        Ok(None)
    } else if ok_first && (b.len() == 1 || (b.len() == 4 && &b[1..] == b" {}")) {
        Ok(Some(b[0] as char))
    } else {
        bail_msg! { interp, ec::NONE, "bad value for -eofchar: must be non-NUL ASCII character" }
    }
}

fn parse_translation(
    interp: &mut Interp,
    chan_id: &str,
    val: &str,
) -> Result<(chan::TranslationMode, chan::TranslationMode, bool)> {
    use chan::TranslationMode as Tm;
    let elems = Value::from_str(val)
        .as_list()
        .unwrap_or_else(|| vec![Value::from_str(val)]);
    bail_msg_if! { elems.len() != 1 && elems.len() != 2, interp, ec::NONE, "bad value for -translation: must be a one or two element list" }
    let platform = chan::platform_translation();
    // socket 的输出 auto = crlf（Tcl 套接字输出平移默认——oracle
    // io-39.21 钉形：socket {auto auto} 查询回 auto crlf；
    // platform 输出 = unix lf）。文件族 auto 输出 = 平台默认。
    let is_socket = ch_opt(interp, chan_id).is_some_and(|ch| ch.channel_type().starts_with("tcp"));
    let resolve = |s: &str, output: bool| -> Option<Tm> {
        match s {
            "auto" if !output => Some(Tm::Auto),
            "auto" if output && is_socket => Some(Tm::CrLf),
            "auto" | "platform" => Some(platform),
            "lf" | "binary" => Some(Tm::Lf),
            "crlf" => Some(Tm::CrLf),
            "cr" => Some(Tm::Cr),
            _ => None,
        }
    };
    if elems
        .iter()
        .any(|e| resolve(e.as_str(), false).is_none() && resolve(e.as_str(), true).is_none())
    {
        bail_msg! { interp, ec::NONE, "bad value for -translation: must be one of auto, binary, cr, lf, crlf, or platform" }
    }
    let first = elems[0].as_str();
    let in_mode = resolve(first, false).unwrap();
    let out_mode = if elems.len() == 2 {
        resolve(elems[1].as_str(), true).unwrap()
    } else {
        resolve(first, true).unwrap()
    };
    let binary = elems.iter().any(|e| e.as_str() == "binary");
    Ok((in_mode, out_mode, binary))
}

fn buffering_name(b: chan::Buffering) -> &'static str {
    match b {
        chan::Buffering::Full => "full",
        chan::Buffering::Line => "line",
        chan::Buffering::None => "none",
    }
}

fn stat_kv(nums: [i64; 12], ftype: &str) -> Value {
    const KEYS: [&str; 12] = [
        "dev", "ino", "nlink", "uid", "gid", "size", "blocks", "blksize", "atime", "mtime",
        "ctime", "mode",
    ];
    let mut kv: Vec<Value> = Vec::with_capacity(26);
    for (i, k) in KEYS.iter().enumerate() {
        kv.push(Value::from_str(k));
        kv.push(Value::from_int(nums[i]));
    }
    kv.push(Value::from_str("type"));
    kv.push(Value::from_str(ftype));
    Value::from_list(&kv)
}

fn channel_bool(interp: &mut Interp, val: &str) -> Result<bool> {
    match Value::from_str(val).as_bool() {
        Some(b) => Ok(b),
        None => {
            bail_msg! { interp, ec::TCL_VALUE_BOOLEAN, "expected boolean value but got \"{}\"", val }
        }
    }
}

fn fconfigure_stat(interp: &mut Interp, chan_id: &str) -> Value {
    #[cfg(unix)]
    if let Some(md) = interp
        .channels
        .channel_path(chan_id)
        .and_then(|p| std::fs::metadata(p).ok())
    {
        use std::os::unix::fs::MetadataExt;
        let ftype = if md.is_dir() { "directory" } else { "file" };
        return stat_kv(
            [
                md.dev() as i64,
                md.ino() as i64,
                md.nlink() as i64,
                md.uid() as i64,
                md.gid() as i64,
                md.size() as i64,
                md.blocks() as i64,
                md.blksize() as i64,
                md.atime() as i64,
                md.mtime() as i64,
                md.ctime() as i64,
                md.mode() as i64,
            ],
            ftype,
        );
    }
    stat_kv([0, 0, 0, 0, 0, 0, 0, 4096, 0, 0, 0, 0], "file")
}

fn sock_bool_value(
    interp: &mut Interp,
    which: &str,
    v: Option<std::result::Result<bool, std::io::Error>>,
) -> Result<Value> {
    match v.unwrap_or(Ok(false)) {
        Ok(b) => Ok(Value::from_str(if b { "1" } else { "0" })),
        Err(e) => Err(sock_addr_err(interp, which, &e)),
    }
}

fn fconfigure_query_all(
    interp: &mut Interp,
    chan_id: &str,
    ch_read: bool,
    ch_write: bool,
    is_socket: bool,
) -> Result<Value> {
    let cfg = cfg_clone(interp, chan_id);
    let trans = translation_query(ch_read, ch_write, cfg.translation_in, cfg.translation_out);
    let eof = eofchar_query(cfg.eofchar_in);
    let trans_field = if ch_read && ch_write {
        format!("{{{}}}", trans.as_str())
    } else {
        trans.as_str().to_string()
    };
    let eof_field = if eof.as_str().is_empty() {
        "{}"
    } else {
        eof.as_str()
    };
    let enc = if cfg.encoding == "binary" {
        "iso8859-1"
    } else {
        &cfg.encoding
    };
    let mut result = format!(
        "-blocking {} -buffering {} -buffersize {} -encoding {} -eofchar {} -profile {} -translation {}",
        if cfg.blocking { "1" } else { "0" },
        buffering_name(cfg.buffering),
        cfg.buffer_size,
        enc,
        eof_field,
        cfg.profile,
        trans_field,
    );
    if let Some(info) = interp.channels.get(chan_id).unwrap().zlib_transform_info() {
        let _ = write!(result, " -checksum {}", info.checksum);
        if let Some(dict) = info.dict {
            let _ = write!(result, " -dictionary {}", crate::value::tcl_quote(&dict));
        }
        if let Some(header) = info.header {
            let _ = write!(result, " -header {{{}}}", header);
        }
    }
    if let Some(info) = interp.reflected.get(chan_id).cloned() {
        if info.has("cgetall") {
            let res = invoke_handler(interp, &info.prefix, &["cgetall", &info.handle])?;
            let elems = match Value::from_str(res.as_str()).as_list_strict() {
                Ok(e) => e,
                Err(e) => bail! { interp, ec::NONE, Generic, "{}", e.message },
            };
            bail_if! { elems.len() % 2 != 0, interp, ec::NONE, Generic, "Expected list with even number of elements, got {} element{} instead", elems.len(), if elems.len() == 1 {""} else {"s"} }
            if !elems.is_empty() {
                let _ = write!(result, " {}", Value::from_list(&elems).as_str());
            }
        }
    }
    if is_socket {
        let (peer, local, ka, nd);
        {
            let mut ch = interp.channels.get_mut(chan_id).unwrap();
            peer = ch.sock_peer_addr();
        }
        if let Some(Ok(a)) = peer {
            let _ = write!(result, " -peername {{{}}}", sock_addr_value(&a).as_str());
        }
        local = interp.channels.get(chan_id).unwrap().sock_local_addrs();
        if let Some(Ok(a)) = local {
            let _ = write!(
                result,
                " -sockname {{{}}}",
                sock_addr_value_multi(&a).as_str()
            );
        }
        ka = interp.channels.get(chan_id).unwrap().sock_keepalive();
        if let Some(Ok(b)) = ka {
            let _ = write!(result, " -keepalive {}", if b { 1 } else { 0 });
        }
        nd = interp.channels.get(chan_id).unwrap().sock_nodelay();
        if let Some(Ok(b)) = nd {
            let _ = write!(result, " -nodelay {}", if b { 1 } else { 0 });
        }
    }
    Ok(Value::from_str(&result))
}

fn fconfigure_query_one(
    interp: &mut Interp,
    chan_id: &str,
    ch_read: bool,
    ch_write: bool,
    is_socket: bool,
    opt_raw: &str,
) -> Result<Value> {
    if matches!(opt_raw, "-checksum" | "-dictionary" | "-header") {
        if let Some(info) = interp.channels.get(chan_id).unwrap().zlib_transform_info() {
            match opt_raw {
                "-checksum" => return Ok(Value::from_int(info.checksum as i64)),
                "-dictionary" if info.dict.is_some() => {
                    return Ok(Value::from_str(&info.dict.unwrap()))
                }
                "-header" if info.header.is_some() => {
                    return Ok(Value::from_str(&info.header.unwrap()))
                }
                _ => {}
            }
        }
    }
    if is_socket && opt_raw.len() >= 3 && "-error".starts_with(opt_raw) {
        let err_opt = interp.channels.get_mut(chan_id).unwrap().sock_error();
        return Ok(match err_opt {
            Some(Some(e)) => Value::from_str(&super::io::io_error_text(&e, "i/o error")),
            _ => Value::empty(),
        });
    }
    let table: &[&str] = if is_socket {
        fconfigure_socket_options()
    } else {
        fconfigure_options()
    };
    let opt = match resolve_prefix(table, opt_raw) {
        Ok(o) => o,
        Err(()) => {
            if let Some(info) = interp.reflected.get(chan_id).cloned() {
                if info.has("cget") {
                    return invoke_handler(interp, &info.prefix, &["cget", &info.handle, opt_raw]);
                }
            }
            bail_msg! { interp, ec::NONE, "bad option \"{}\": should be one of {}", opt_raw, must_be_list(table) }
        }
    };
    let cfg = cfg_clone(interp, chan_id);
    match opt {
        "-blocking" => Ok(Value::from_str(if cfg.blocking { "1" } else { "0" })),
        "-buffering" => Ok(Value::from_str(buffering_name(cfg.buffering))),
        "-buffersize" => Ok(Value::from_int(cfg.buffer_size as i64)),
        "-encoding" => Ok(Value::from_str(if cfg.encoding == "binary" {
            "iso8859-1"
        } else {
            &cfg.encoding
        })),
        "-eofchar" => Ok(eofchar_query(cfg.eofchar_in)),
        "-profile" => Ok(Value::from_str(&cfg.profile)),
        "-stat" => Ok(fconfigure_stat(interp, chan_id)),
        "-translation" => Ok(translation_query(
            ch_read,
            ch_write,
            cfg.translation_in,
            cfg.translation_out,
        )),
        "-connecting" => {
            let b = ch_mut(interp, chan_id).sock_connecting().unwrap_or(false);
            Ok(Value::from_str(if b { "1" } else { "0" }))
        }
        "-keepalive" => {
            let v = interp.channels.get(chan_id).unwrap().sock_keepalive();
            sock_bool_value(interp, "keepalive", v)
        }
        "-nodelay" => {
            let v = interp.channels.get(chan_id).unwrap().sock_nodelay();
            sock_bool_value(interp, "nodelay", v)
        }
        "-peername" => {
            let peer = interp.channels.get_mut(chan_id).unwrap().sock_peer_addr();
            match peer {
                Some(Ok(addr)) => Ok(sock_addr_value(&addr)),
                Some(Err(e)) => Err(sock_addr_err(interp, "peername", &e)),
                None => unreachable!(),
            }
        }
        "-sockname" => {
            let local = ch_get(interp, chan_id).sock_local_addrs().unwrap();
            match local {
                Ok(addrs) => Ok(sock_addr_value_multi(&addrs)),
                Err(e) => Err(sock_addr_err(interp, "sockname", &e)),
            }
        }
        _ => unreachable!(),
    }
}

fn fconfigure_set(
    interp: &mut Interp,
    chan_id: &str,
    ch_read: bool,
    server_chan: bool,
    is_socket: bool,
    args: &[Value],
) -> Result<Value> {
    let set_table: &[&str] = if is_socket {
        fconfigure_socket_set_options()
    } else {
        fconfigure_set_options()
    };
    let mut zconsumed: Vec<usize> = Vec::new();
    let mut zi = 2;
    while zi + 1 < args.len() {
        let raw = args[zi].as_str();
        if matches!(raw, "-flush" | "-dictionary" | "-limit") {
            let zextra = ch_get(interp, chan_id)
                .zlib_transform_info()
                .map(|i| i.set_extra);
            if let Some(extra) = zextra {
                let outcome =
                    ch_mut(interp, chan_id).zlib_transform_set_option(raw, args[zi + 1].as_str());
                if let Some(outcome) = outcome {
                    match outcome {
                        chan::ZlibSetOutcome::Ok => zconsumed.push(zi),
                        chan::ZlibSetOutcome::Err { msg, error_code } => {
                            bail_msg! { interp, error_code, "{}", msg }
                        }
                        chan::ZlibSetOutcome::Bad => {
                            bail_msg! { interp, ec::NONE, "bad option \"{}\": should be one of {}, {}", raw, fconfigure_set_options().join(", "), extra }
                        }
                    }
                }
            }
        }
        zi += 2;
    }
    let mut line_state_changed = false;
    let mut eofchar_changed = false;
    let mut i = 2;
    while i + 1 < args.len() {
        if zconsumed.contains(&i) {
            i += 2;
            continue;
        }
        let opt = match resolve_prefix(set_table, args[i].as_str()) {
            Ok(o) => o,
            Err(()) => {
                let zextra = ch_get(interp, chan_id)
                    .zlib_transform_info()
                    .map(|i| i.set_extra);
                if let Some(extra) = zextra {
                    bail_msg! { interp, ec::NONE, "bad option \"{}\": should be one of {}, {}", args[i].as_str(), fconfigure_set_options().join(", "), extra }
                }
                if let Some(info) = interp.reflected.get(chan_id).cloned() {
                    if info.has("configure") {
                        return invoke_handler(
                            interp,
                            &info.prefix,
                            &[
                                "configure",
                                &info.handle,
                                args[i].as_str(),
                                args[i + 1].as_str(),
                            ],
                        )
                        .map(|_| Value::empty());
                    }
                }
                bail_msg! { interp, ec::NONE, "bad option \"{}\": should be one of {}", args[i].as_str(), must_be_list(set_table) }
            }
        };
        let val = args[i + 1].as_str();
        need_chan!(interp, chan_id);
        let eof_val = if opt == "-eofchar" {
            Some(parse_eofchar(interp, val)?)
        } else {
            None
        };
        let trans_pair = if opt == "-translation" {
            Some(parse_translation(interp, chan_id, val)?)
        } else {
            None
        };
        bail_msg_if! { opt == "-encoding" && !crate::encoding::known_for_channel(val), interp, &ec::lookup_encoding(&val), "unknown encoding \"{}\"", val }
        let blocking_val = if opt == "-blocking" {
            Some(channel_bool(interp, val)?)
        } else {
            None
        };
        if opt == "-blocking" && interp.reflected.contains_key(chan_id) {
            let info = interp.reflected.get(chan_id).unwrap();
            if info.has("blocking") {
                let (prefix, handle) = (info.prefix.clone(), info.handle.clone());
                invoke_handler(
                    interp,
                    &prefix,
                    &[
                        "blocking",
                        &handle,
                        if blocking_val.unwrap() { "1" } else { "0" },
                    ],
                )?;
            }
        }
        if opt == "-keepalive" || opt == "-nodelay" {
            let b = channel_bool(interp, val)?;
            let res = if opt == "-keepalive" {
                ch_mut(interp, chan_id).set_sock_keepalive(b)
            } else {
                ch_mut(interp, chan_id).set_sock_nodelay(b)
            };
            if let Some(Err(e)) = res {
                return Err(sock_addr_err(interp, &opt[1..], &e));
            }
            i += 2;
            continue;
        }
        {
            let mut cfg = interp.channels.config_mut(chan_id).unwrap();
            match opt {
                "-blocking" => cfg.blocking = blocking_val.unwrap(),
                "-buffering" => {
                    let Some(b) = parse_buffering(val) else {
                        drop(cfg);
                        bail_msg! { interp, ec::NONE, "bad value for -buffering: must be one of full, line, or none" }
                    };
                    cfg.buffering = b;
                }
                "-buffersize" => {
                    let Ok(size) = val.parse::<i64>() else {
                        drop(cfg);
                        bail_msg! { interp, ec::TCL_VALUE_NUMBER, "expected integer but got \"{}\"", val }
                    };
                    cfg.buffer_size = size.clamp(1, 1024 * 1024) as usize;
                }
                "-encoding" => {
                    if val == "binary" {
                        drop(cfg);
                        bail_msg! { interp, ec::NONE, "unknown encoding \"binary\": No longer supported.\n\tplease use either \"-translation binary\" or \"-encoding iso8859-1\"" }
                    }
                    cfg.encoding = val.to_string();
                    cfg.dec_state = 0;
                    cfg.enc_started = false;
                    line_state_changed = true;
                }
                "-eofchar" => {
                    if ch_read && !server_chan {
                        cfg.eofchar_in = eof_val.unwrap();
                    }
                    eofchar_changed = true;
                }
                "-profile" => {
                    check! { !matches!(val, "replace" | "strict" | "tcl8"), msgerr! { "bad profile name \"{}\": must be replace, strict, or tcl8", val }, }
                    cfg.profile = val.to_string();
                }
                "-translation" => {
                    let (in_mode, out_mode, binary) = trans_pair.unwrap();
                    if !server_chan {
                        cfg.translation_in = in_mode;
                        cfg.translation_out = out_mode;
                        if binary {
                            cfg.encoding = "binary".to_string();
                            cfg.dec_state = 0;
                            cfg.enc_started = false;
                        }
                        line_state_changed = true;
                    }
                }
                _ => unreachable!(),
            }
        }
        if opt == "-blocking" {
            let res = ch_mut(interp, chan_id).set_sock_blocking(blocking_val.unwrap());
            if let Some(Err(e)) = res {
                return Err(sock_addr_err(interp, &opt[1..], &e));
            }
        }
        i += 2;
    }
    if let Some(b) = interp.channels.config(chan_id).map(|c| c.buffering) {
        if let Some(mut ch) = interp.channels.get_mut(chan_id) {
            ch.set_transform_buffering(b);
        }
    }
    if eofchar_changed {
        if let Some((mut ch, mut cfg)) = interp.channels.channel_ctx_mut(chan_id) {
            ch.clear_at_eof();
            ch.set_input_blocked(false);
            cfg.input_encoding_error = false;
            cfg.dec_state = 0;
            cfg.enc_started = false;
            cfg.input_saw_cr = false;
        }
    }
    ok_if! { !line_state_changed, Value::empty() }
    if let Some((_, mut cfg)) = interp.channels.channel_ctx_mut(chan_id) {
        cfg.input_want_more = false;
    }
    Ok(Value::empty())
}

pub fn cmd_fconfigure(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let extras = args.len().saturating_sub(2);
    check! { args.len() < 2 || (extras > 1 && extras % 2 != 0), usage_err! { "fconfigure", 2, args.len(), crate::interp::registry::usage("fconfigure") } }
    let chan_id = args[1].as_str();
    need_chan!(interp, chan_id);
    let (ch_read, ch_write, server_chan) = {
        let ch = interp.channels.get(chan_id).unwrap();
        (
            ch.is_readable(),
            ch.is_writable(),
            ch.channel_type() == "tcp-server",
        )
    };
    let is_socket = ch_mut(interp, chan_id).sock_local_addrs().is_some();
    match args.len() {
        2 => fconfigure_query_all(interp, chan_id, ch_read, ch_write, is_socket),
        3 => fconfigure_query_one(
            interp,
            chan_id,
            ch_read,
            ch_write,
            is_socket,
            args[2].as_str(),
        ),
        _ => {
            check! { !(args.len() - 2).is_multiple_of(2), usage_err! { "fconfigure", 2, args.len(), "channel ?-option value ...?" } }
            if args.len() > 3 && has_copy_job(interp, chan_id) {
                return Err(super::list::tcl_err(
                    "unable to set channel options: background copy in progress".to_string(),
                ));
            }
            fconfigure_set(interp, chan_id, ch_read, server_chan, is_socket, args)
        }
    }
}

// ---------- chan ensemble ----------

str_table! { chan_subcommands, "data/chan_subcommands.txt" }

str_table! { reflected_methods, "data/reflected_methods.txt" }

str_table! { transform_methods, "data/transform_methods.txt" }

/// A reflected channel registered by `chan create`: the handler script is
/// invoked for the channel operations it advertises.
#[derive(Debug, Clone)]
pub struct ReflectedChannel {
    /// Command prefix (as given to `chan create`).
    pub prefix: Vec<String>,
    /// This channel's handle (`rc0`, `rc1`, ...).
    pub handle: String,
    /// EAGAIN 后的 writable 兴趣挂起标记（write_watch_armed——排空后
    /// watch 还原一次；interest 未变不回灌，iocmd-30.4 钉形）。
    pub write_watch_armed: bool,
    /// Access modes: a subset of `read` / `write`.
    pub modes: Vec<String>,
    /// Methods the handler advertised (canonical names).
    pub methods: Vec<String>,
    /// Set once a handler read returned no data.
    pub at_eof: bool,
    /// 当前 interest 掩码（tclIORChan rcPtr->interest）：fileevent/chan
    /// event 注册的方向位（1=read、2=write）。`chan postevent` 的
    /// not-interested 校验与 `watch` 方法的 eventspec 都以它为源；注册
    /// 变化即重算并回灌 handler 的 `watch` 方法（mask 变化才调——oracle：
    /// CreateScriptRecord/DeleteScriptRecord 各一次，同向替换不调）。
    pub watch_mask: u8,
    /// 两个方向处理器记录的注册序号（LIFO 派发序——tclsh 的
    /// scriptRecordPtr 前插链：后注册者先派发；同向替换保位）。
    pub order_read: u32,
    pub order_write: u32,
    pub order_seq: u32,
    /// 读残留缓冲（chanres 批：read N / gets 跨调用续读）。
    pub read_buf: String,
    /// 写缓冲（chanres 批：full/line 缓冲至 flush/close 才调 handler write）。
    pub write_buf: String,
}

impl ReflectedChannel {
    pub fn has(&self, m: &str) -> bool {
        self.methods.iter().any(|x| x == m)
    }
    pub fn readable(&self) -> bool {
        self.modes.iter().any(|m| m == "read") && self.has("read")
    }
    pub fn writable(&self) -> bool {
        self.modes.iter().any(|m| m == "write") && self.has("write")
    }
}

/// A transform pushed onto a channel with `chan push`.
#[derive(Debug, Clone)]
pub struct ChannelTransform {
    /// Command prefix (as given to `chan push`).
    pub prefix: Vec<String>,
    /// The transform's own handle (`rt0`, `rt1`, ...).
    pub handle: String,
    /// Methods the handler advertised (canonical names).
    pub methods: Vec<String>,
    /// Effective top-channel access modes after applying handler method
    /// restrictions to the parent channel's mode.
    pub readable: bool,
    pub writable: bool,
    /// Transform read result buffer (tclIORTrans `ResultBuffer`).
    pub read_buf: String,
    /// EOF seen from the underlying channel but not yet propagated.
    pub eof_pending: bool,
    /// EOF has been raised to the top channel (`Tcl_Eof`).
    pub eof_raised: bool,
    /// Input drained after parent EOF (`readIsDrained`).
    pub read_is_drained: bool,
    /// Buffered pre-transform output bytes (Tcl channel out buffer).
    pub write_buf: String,
}

impl ChannelTransform {
    pub fn has(&self, m: &str) -> bool {
        self.methods.iter().any(|x| x == m)
    }
}

/// 后台 `chan copy -command` 任务（tclsh TclCopyChannel）。调度时挂起，
/// `update`/`vwait` 泵送；回调收**累计**计数（同编码按字节、跨编码按
/// 字符——与同步返回值同单位）。泵送期间两端 busy。
#[derive(Debug, Clone)]
pub(crate) struct ChanCopyJob {
    pub from: String,
    pub to: String,
    /// `-size` 原值（负数 = 无限）。
    pub size: Option<i64>,
    /// 计数单位：true = 字节（同编码），false = 字符（跨编码）。
    pub count_bytes: bool,
    /// 回调命令前缀（按列表词拆好）。
    pub callback: Vec<String>,
    /// 已拷贝的累计单位数。
    pub copied: i64,
    /// 调度时的源通道阻塞旗（oracle TclCopyChannel 律：后台拷贝期间
    /// 源通道**内部转非阻塞**，完成/中止时还原——io-53.3 钉形）。
    pub was_blocking: bool,
    /// 调度时的目标通道阻塞旗（B 面 io-53.3/53.4 写侧对称律：后台拷
    /// 贝期间目标通道**内部转非阻塞**——oracle SetBlockMode(outPtr,
    /// NONBLOCKING)；StopCopy 还原）。
    pub to_was_blocking: bool,
    /// 调度时的目标通道缓冲模式（oracle TclCopyChannel 律：「Make
    /// sure the output side is unbuffered」——ResetFlag LINEBUFFERED +
    /// SetFlag UNBUFFERED，拷贝写即写即冲；StopCopy 还原）。
    pub to_buffering: chan::Buffering,
    /// 拷贝期间的读/写错误面（oracle CopyData：错误收束时回调收
    /// **第二参** errmsg——`error reading/writing "<chan>": <text>`；
    /// None = 干净 EOF/limit 收束，回调单参 total）。
    pub error: Option<String>,
}

/// Build a script string that invokes `prefix` with `args`, quoting each
/// word as a list element would be.
fn handler_script(prefix: &[String], args: &[&str]) -> String {
    let mut words: Vec<String> = prefix.iter().map(|w| crate::value::tcl_quote(w)).collect();
    for a in args {
        words.push(crate::value::tcl_quote(a));
    }
    words.join(" ")
}

/// Invoke a reflected/transform handler method. Errors propagate exactly as
/// the handler raised them (tclsh: handler failures surface verbatim)，但
/// errorInfo 在回调调用帧与触发命令帧之间落专帧
/// `(chan handler subcommand "<sub>")`（errframe 批 2026-12-01，oracle
/// 9.1 逐字节钉形 f4b/f4e——read/write/finalize/initialize 全方法面同
/// 形；watch 臂全吞由调用点既有语义保持，帧无从观察）。errorCode 不装
/// （= handler 自留）。
fn invoke_handler(interp: &mut Interp, prefix: &[String], args: &[&str]) -> Result<Value> {
    let script = handler_script(prefix, args);
    match interp.eval(&script) {
        Ok(v) => Ok(v),
        Err(e) => {
            if interp.err_is_error(&e) {
                let sub = args.first().copied().unwrap_or("");
                interp.err_exit_frame_raw(&format!("chan handler subcommand \"{}\"", sub));
                return Err(e);
            }
            // 非 ok 非 error 完成码 → InvokeTclMethod 的 bad code 转换
            //（tclIORChan.c 2413-2429：结果重置、bad code 消息、命令帧
            // 信息、subcommand 尾帧；EC 归 NONE——iocmd-23.5-8/24.9-13/
            // 25.7-10/29.7-10 钉形）。
            let code = match &e {
                crate::error::Error::ControlFlow {
                    kind: crate::error::ControlFlow::Return,
                    ret_code,
                    ..
                } => *ret_code,
                _ if e.is_break() => 3,
                _ if e.is_continue() => 4,
                _ => 2,
            };
            let msg = format!("chan handler returned bad code: {}", code);
            let sub = args.first().copied().unwrap_or("");
            interp.error_state.set_err_info(Some(format!(
                "{}\n    while executing\n\"{}\"\n    (chan handler subcommand \"{}\")",
                msg, script, sub
            )));
            interp.error_state.set_err_fresh(false);
            Err(rts! { Generic, msg })
        }
    }
}

/// ErrnoReturn（tclIORChan.c 2497-2521 对应物）：handler 错误的**结果
/// 串**errno 信号——"EAGAIN" → EAGAIN；负整数 → 该 errno；其余 None。
/// iocmd-23.10（read EAGAIN = 无数据非 EOF）/ 24.15（write EAGAIN =
/// 缓存 + watch writable）/ 24.3（write -1 = EINVAL 静默缓存）钉形。
fn handler_errno_signal(e: &Error) -> Option<i32> {
    let msg = e.message_text();
    if msg == "EAGAIN" {
        return Some(11); // EAGAIN
    }
    if let Ok(n) = msg.parse::<i32>() {
        if n < 0 {
            return Some(-n);
        }
    }
    None
}

// ── reflected 就绪事件层（task/reflected：watch 协议 + postevent 同步派发）
//
// oracle 面（tclsh 9.1.0 逐字节钉形，tclIORChan.c）：
// - fileevent/chan event 注册**非空**脚本 → CreateScriptRecord →
//   UpdateInterest → handler 的 `watch <handle> <mask>`（mask = "read" /
//   "write" / "read write" / ""，单参数）；注销（空脚本）→
//   DeleteScriptRecord → watch(新掩码)；**同向替换不调 watch、不重排**。
//   watch 方法错误完全吞掉（InvokeTclMethod 的 SaveInterpState /
//   RestoreInterpState 全状态恢复——不留 errorInfo/errorCode 痕迹，
//   注册照常成立，postevent 仍可用）。
// - `chan postevent` 派发是**同步**的（Tcl_NotifyChannel 当场调处理器
//   脚本，无事件循环参与）；每 postevent 逐向一发（无合并/去重——两次
//   post = 两次触发）；方向派发序 = 处理器记录 **LIFO**（后注册先发，
//   tclsh scriptRecordPtr 前插链；同向替换保位）。
// - 派发脚本错误 → 该向处理器摘除（查询返空、postevent 转报
//   not-interested）+ watch(新掩码) + 后台错误推迟转储
//   （Tcl_BackgroundException：报错排队，下一次事件循环进场
//   update/update idletasks/vwait 才落 stderr；脚本不经事件循环结束
//   则静默）。errorInfo/errorCode 留存 interp（泄漏面——oracle 同形）。
// - update/vwait 对 reflected 通道**零探测**（无 postevent 即无触发）；
//   泵（pump_channel_events）不做 reflected 面——poll_readiness 注入缝
//   保持 socket-only。

/// interest 掩码快照（fileevent/chan event 变更前调用；非 reflected 通
/// 道恒 0——热路径零额外账务）。
#[cfg(feature = "io")]
pub(crate) fn reflected_interest_mask(interp: &Interp, chan_id: &str) -> u8 {
    refl(interp, chan_id).map(|i| i.watch_mask).unwrap_or(0)
}

/// 掩码 → `watch` 方法 eventspec 串（单参数；oracle DecodeEventMask
/// 渲染序 read 先于 write；空掩码 = 空串参数）。
#[cfg(feature = "io")]
fn reflected_mask_string(mask: u8) -> String {
    match mask {
        1 => "read".to_string(),
        2 => "write".to_string(),
        3 => "read write".to_string(),
        _ => String::new(),
    }
}

/// Run a handler script with all interpreter error state saved and restored
/// (C InvokeTclMethod/RestoreInterpState: errorCode global, errorInfo log,
/// raised flag and result).
fn eval_ignored(interp: &mut Interp, prefix: &[String], args: &[&str]) {
    let saved_ec = interp
        .get_var("::errorCode")
        .ok()
        .map(|v| v.as_str().to_string());
    let saved_log = interp.error_state.save_log_state(true, false);
    let saved_raised = interp.error_state.err_code_raised();
    let _ = interp.eval(&handler_script(prefix, args));
    interp.error_state.restore_log_state(saved_log);
    interp.error_state.set_err_code_raised(saved_raised);
    match saved_ec {
        Some(v) => {
            let _ = interp.set_var("::errorCode", Value::from_str(&v));
        }
        None => {
            if interp.get_var("::errorCode").is_ok() {
                let _ = interp.unset_var("::errorCode");
            }
        }
    }
}

/// `watch` 方法回灌（tclIORChan ReflectWatch）：interest 先落账再调方
/// 法；错误全状态吞掉——含 `::errorCode` 全局变量（oracle
/// SaveInterpState/RestoreInterpState 恢复的是 interp 状态：结果 +
/// errorInfo + errorCode 三件套）。
#[cfg(feature = "io")]
fn reflected_watch_invoke(interp: &mut Interp, prefix: &[String], handle: &str, mask: &str) {
    eval_ignored(interp, prefix, &["watch", handle, mask]);
}
#[cfg(feature = "io")]
fn reflected_watch_mask(interp: &mut Interp, chan_id: &str, mask: u8) {
    let Some(info) = refl(interp, chan_id) else {
        return;
    };
    if !info.has("watch") {
        return;
    }
    let (prefix, handle) = (info.prefix.clone(), info.handle.clone());
    reflected_watch_invoke(interp, &prefix, &handle, &reflected_mask_string(mask));
}

/// fileevent/chan event 注册账务（reflected 侧）：方向处理器变更后调用。
/// 空→非空 = 注册（取 LIFO 新序号）；非空→空 = 注销（序号清零）；非空
/// →非空 = 同向替换（保位、无 watch）。掩码变化即回灌 `watch`。
/// `old_mask` = 变更前快照（[`reflected_interest_mask`]）。
#[cfg(feature = "io")]
pub(crate) fn reflected_event_registered(
    interp: &mut Interp,
    chan_id: &str,
    direction: u8,
    old_mask: u8,
) {
    if !interp.reflected.contains_key(chan_id) {
        return;
    }
    if !interp.channels.contains(chan_id) {
        return;
    }
    let new_mask = handlers_mask(interp, chan_id);
    let was = old_mask & direction != 0;
    let now = new_mask & direction != 0;
    let (prefix, handle, has_watch) = {
        let info = match interp.reflected.get_mut(chan_id) {
            Some(i) => i,
            None => return,
        };
        match (was, now) {
            (false, true) => {
                info.order_seq += 1;
                if direction == 1 {
                    info.order_read = info.order_seq;
                } else {
                    info.order_write = info.order_seq;
                }
            }
            (true, false) => {
                if direction == 1 {
                    info.order_read = 0;
                } else {
                    info.order_write = 0;
                }
            }
            _ => {}
        }
        info.watch_mask = new_mask;
        let has = info.has("watch");
        (info.prefix.clone(), info.handle.clone(), has)
    };
    if new_mask != old_mask && has_watch {
        reflected_watch_invoke(interp, &prefix, &handle, &reflected_mask_string(new_mask));
    }
}

/// `chan postevent` 派发（oracle Tcl_NotifyChannel 同步面）：pending 掩
/// 码内的**已注册**方向按处理器记录 LIFO 逐向派发；每向派发前复核通道
/// 与处理器现值（派发脚本可能 close / 注销 / 重注册——oracle 的处理器
/// 链同样在遍历中活更新）。派发脚本错误：摘除该向处理器（查询返空、
/// 后续 postevent 报 not-interested）+ watch(新掩码) + 转储推迟入队
/// （[`Interp::pending_bg_dumps`]）。err 状态不恢复（泄漏面——oracle
/// BackgroundException 同形）。
#[cfg(feature = "io")]
fn reflected_postevent_dispatch(interp: &mut Interp, chan_id: &str, mut pending: u8) {
    while pending != 0 {
        if !interp.channels.contains(chan_id) || !interp.reflected.contains_key(chan_id) {
            return;
        }
        // LIFO 头部：pending 掩码内已注册方向中序号最大者。
        let dir = {
            let info = interp.reflected.get(chan_id).unwrap();
            let h = interp.channels.handlers_of(chan_id);
            let read_ok = pending & 1 != 0 && !h.read.is_empty() && info.order_read > 0;
            let write_ok = pending & 2 != 0 && !h.write.is_empty() && info.order_write > 0;
            if read_ok && (!write_ok || info.order_read > info.order_write) {
                1
            } else if write_ok {
                2
            } else {
                // 剩余方向已无注册处理器（派发中被注销）——静默止。
                return;
            }
        };
        pending &= !dir;
        let script = {
            let h = interp.channels.handlers_of(chan_id);
            if dir == 1 {
                h.read
            } else {
                h.write
            }
        };
        continue_if! { script.is_empty() }
        if let Err(e) = interp.eval(&script) {
            let dump = interp
                .error_state
                .take_info()
                .unwrap_or_else(|| e.to_string());
            interp.pending_bg_dumps.push(dump);
            // 摘除该向处理器 + interest 重算 + watch 回灌（错误同样吞）。
            let old_mask = {
                let h = interp.channels.handlers_entry_mut(chan_id);
                if dir == 1 {
                    h.read.clear();
                } else {
                    h.write.clear();
                }
                let info = interp.reflected.get_mut(chan_id).unwrap();
                if dir == 1 {
                    info.order_read = 0;
                } else {
                    info.order_write = 0;
                }
                let old = info.watch_mask;
                info.watch_mask &= !dir;
                old
            };
            let new_mask = old_mask & !dir;
            if new_mask != old_mask {
                if let Some(info) = interp.reflected.get(chan_id) {
                    if info.has("watch") {
                        let prefix = info.prefix.clone();
                        let handle = info.handle.clone();
                        reflected_watch_invoke(
                            interp,
                            &prefix,
                            &handle,
                            &reflected_mask_string(new_mask),
                        );
                    }
                }
            }
        }
    }
}

/// `chan postevent channel eventspec`（oracle TclChanPostEventObjCmd）：
/// eventspec 按列表解析、元素**逆序**前缀匹配 {read, write}
///（EncodeEventMask 的 listc-- 倒走——末元素先报错）；空列表、未注册
/// 方向、非 reflected/未知/已关通道各有钉形错误面；通过即同步派发。
#[cfg(feature = "io")]
fn chan_postevent(interp: &mut Interp, head: &str, rest: &[Value]) -> Result<Value> {
    if rest.len() != 2 {
        // usage 头单源（chan_usage_head）——oracle TclChanPostEventObjCmd
        // 的 Tcl_WrongNumArgs(interp, 1, objv, "channel eventspec") 面。
        return Err(wamsg! { "wrong # args: should be \"{head} channel eventspec\"" });
    }
    let chan_id = rest[0].as_str();
    check! { !interp.reflected.contains_key(chan_id), chan_not_found_reflected(interp, chan_id) }
    let elems = parse_list_strict(interp, rest[1].as_str())?;
    bail_if! { elems.is_empty(), interp, ec::NONE, Io, "{}", "bad event list: is empty" }
    let mut events: u8 = 0;
    for el in elems.iter().rev() {
        let name = el.as_str();
        match resolve_prefix(&["read", "write"], name) {
            Ok("read") => events |= 1,
            Ok("write") => events |= 2,
            _ => {
                interp.global_insert(
                    "errorCode".to_string(),
                    // perf-lint:expect(PERF012, reason = "result-list element construction — the per-item allocation IS the output value, not loop waste")
                    Value::from_str(&format!(
                        "TCL LOOKUP INDEX event {}",
                        crate::value::tcl_quote(name)
                    )),
                );
                interp.error_state.set_err_code_raised(true);
                return Err(rterr! { Io, "bad event \"{}\": must be read or write", name });
            }
        }
    }
    let interest = refl(interp, chan_id).map(|i| i.watch_mask).unwrap_or(0);
    bail_if! { events & !interest != 0, interp, ec::NONE, Io, "tried to post events channel \"{}\" is not interested in", chan_id }
    reflected_postevent_dispatch(interp, chan_id, events);
    Ok(Value::empty())
}

/// Render the `chan handler "..." does not support all required methods`
/// failure raised when `initialize` advertises an incomplete method set.
fn missing_required_methods(prefix: &[String]) -> Error {
    rterr! { Io, "chan handler \"{}\" does not support all required methods", prefix.join(" ") }
}

/// Validate the list returned by a handler's `initialize`（tclIORChan.c
/// 608-642 对应物，iocmd-21.8/9/12 钉形）：
/// * 非 list 结果 → `chan handler "<p> <kind>" returned non-list: <raw>`；
/// * 元素**逆序**走查（listc--）、EXACT 匹配（GetIndexFromObj TCL_EXACT
///   ——`-nonew` 同律，前缀不缩写）；坏词消息 = `chan handler
///   "<p> <kind>" returned bad method "X": must be …`。
fn validate_handler_methods(
    interp: &mut Interp,
    prefix: &[String],
    kind: &str,
    table: &[&'static str],
    returned: &Value,
) -> Result<Vec<String>> {
    let raw = returned.as_str();
    let elems = match Value::from_str(raw).as_list_strict() {
        Ok(e) => e,
        Err(_) => {
            // iocmd-21.8/9：初始化结果非 list → non-list 形消息
            //（解析错误原文不入消息——raw 结果入）。
            bail! { interp, ec::NONE, Io, "chan handler \"{} {}\" returned non-list: {}", prefix.join(" "), kind, raw }
        }
    };
    let mut methods = Vec::new();
    for el in elems.iter().rev() {
        let name = el.as_str();
        if !table.contains(&name) {
            interp.global_insert(
                "errorCode".to_string(),
                // perf-lint:expect(PERF012, reason = "result-list element construction — the per-item allocation IS the output value, not loop waste")
                Value::from_str(&format!(
                    "TCL LOOKUP INDEX method {}",
                    crate::value::tcl_quote(name)
                )),
            );
            interp.error_state.set_err_code_raised(true);
            return Err(
                rterr! { Io, "chan handler \"{} {}\" returned bad method \"{}\": must be {}", prefix.join(" "), kind, name, must_be_list(table) },
            );
        }
        methods.push(name.to_string());
    }
    Ok(methods)
}

/// `fcopy input output ?-size size? ?-command callback?` — identical
/// semantics to `chan copy` (tclsh: both share TclCopyChannel; only the
/// usage text names the entry command).
pub fn cmd_fcopy(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let _ = args;
    // chan_copy raises `chan copy ...` usage text; retag the few usage
    // paths by pre-validating here with the fcopy text.
    // oracle Tcl_FcopyObjCmd argc 律（tclIOCmd.c 1832）：objc ∈ {3, 5, 7}
    // （含命令名 = 用户词 {2,4,6}——oracle 实测钉形：`fcopy stdin
    // stdout` 2 词 OK、`-size` 奇数词 wrong # args；两个选项对 = 7 词）。
    check! { args.len() < 3 || args.len() > 7 || args.len() == 4 || args.len() == 6, Error::wrong_args_msg( "wrong # args: should be \"fcopy input output ?-size size? ?-command callback?\"" .to_string(), ) }
    chan_copy(interp, "fcopy", &args[1..])
}

/// `socket ?-async? ?-myaddr addr? ?-myport myport? host port` /
/// `socket -server command ?-backlog count? ?-myaddr addr? ?-reuseaddr
/// boolean? ?-reuseport boolean? port`（tclsh 9.1 选项面）。选项窗口
/// 按词首 '-' 判定（Tcl_GetIndexFromObj EXACT：`-1` 这类词是 bad
/// option 而非端口）；解析顺序即 tclsh：选项先行、随后 server 走单
/// 端口参、client 走 host+port。Native-only：wasm32 无 socket
///（feature "net"）。
#[cfg(feature = "net")]
pub fn cmd_socket(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    const USAGE: &str = "wrong # args: should be \"socket ?-async? ?-myaddr addr? ?-myport myport? host port\" or \"socket -server command ?-backlog count? ?-myaddr addr? ?-reuseaddr boolean? ?-reuseport boolean? port\"";
    const OPTIONS: &[&str] = &[
        "-async",
        "-backlog",
        "-myaddr",
        "-myport",
        "-reuseaddr",
        "-reuseport",
        "-server",
    ];
    let wrong_args = || Error::wrong_args_msg(USAGE.to_string());
    check! { args.len() < 2, wrong_args() }
    let mut i = 1;
    let (mut is_async, mut is_server) = (false, false);
    let mut server_cmd: Option<Value> = None;
    let mut myaddr: Option<Value> = None;
    let mut myport: Option<i32> = None;
    let mut reuseaddr: Option<bool> = None;
    let mut reuseport: Option<bool> = None;
    let mut backlog: Option<i32> = None;
    macro_rules! need_arg { ($name:literal) => {{ check!{ i + 1 >= args.len(), rterr!{ Generic, "no argument given for {} option", $name } } args[i + 1].as_str() }}; }
    macro_rules! val_opt {
        ($slot:ident, $name:literal) => {{
            let _ = need_arg!($name);
            $slot = Some(args[i + 1].clone());
            i += 2;
        }};
    }
    macro_rules! int_opt { ($slot:ident, $name:literal, $f:expr) => {{ let v = need_arg!($name); let Some(x) = $f(v) else { bail!{ interp, ec::TCL_VALUE_NUMBER, Generic, "expected integer but got \"{}\"", v } }; $slot = Some(x); i += 2; }}; }
    macro_rules! bool_opt { ($slot:ident, $name:literal) => {{ let v = need_arg!($name); let Some(b) = parse_tcl_boolean(interp, v) else { bail!{ interp, ec::TCL_VALUE_NUMBER, Generic, "expected boolean value but got \"{}\"", v } }; $slot = Some(b); i += 2; }}; }
    while i < args.len() && args[i].as_str().starts_with('-') {
        let o = args[i].as_str();
        let opt = match resolve_prefix(OPTIONS, o) {
            Ok(s) => s,
            Err(()) => {
                set_ec(
                    interp,
                    &format!("TCL LOOKUP INDEX option {}", crate::value::tcl_quote(o)),
                );
                return Err(
                    rterr! { Generic, "bad option \"{}\": must be {}", o, must_be_list(OPTIONS) },
                );
            }
        };
        match opt {
            "-async" => {
                check! { is_server, rts! { Generic, "cannot set -async option for server sockets" } }
                is_async = true;
                i += 1;
            }
            "-backlog" => int_opt!(backlog, "-backlog", |v: &str| v.parse::<i32>().ok()),
            "-myaddr" => val_opt!(myaddr, "-myaddr"),
            "-myport" => int_opt!(myport, "-myport", |v: &str| Value::from_str(v)
                .as_int()
                .filter(|n| (0..=65535).contains(n))
                .map(|n| n as i32)),
            "-reuseaddr" => bool_opt!(reuseaddr, "-reuseaddr"),
            "-reuseport" => bool_opt!(reuseport, "-reuseport"),
            "-server" => {
                check! { is_async, rts! { Generic, "cannot set -async option for server sockets" } }
                val_opt!(server_cmd, "-server");
                is_server = true;
            }
            _ => unreachable!("socket option"),
        }
    }
    check! { !is_server && (backlog.is_some() || reuseaddr.is_some() || reuseport.is_some()), rts! { Generic, "options -backlog, -reuseaddr, and -reuseport are only valid for servers" }, }
    if is_server {
        check! { myport.unwrap_or(0) != 0, rts! { Generic, "option -myport is not valid for servers" } }
        check! { args.len() - i != 1, wrong_args() }
        let port = args[i].as_str();
        let cmd_prefix = list_strings(interp, server_cmd.as_ref().unwrap().as_str())?;
        let id = interp
            .channels
            .open_socket_server(
                myaddr.as_ref().map(|v| v.as_str()),
                port,
                backlog.unwrap_or(-1),
                reuseaddr.unwrap_or(true),
                reuseport.unwrap_or(false),
            )
            .map_err(|e| socket_open_err(interp, e))?;
        interp.server_callbacks.insert(id.clone(), cmd_prefix);
        return Ok(Value::from_str(id.as_str()));
    }
    check! { args.len() - i != 2, wrong_args() }
    let (host, port) = (args[i].as_str(), args[i + 1].as_str());
    let myaddr_s = myaddr.as_ref().map(|v| v.as_str());
    let open = if is_async {
        interp
            .channels
            .open_socket_async(host, port, myaddr_s, myport)
    } else {
        interp.channels.open_socket(host, port, myaddr_s, myport)
    };
    let id = open.map_err(|e| socket_open_err(interp, e))?;
    Ok(Value::from_str(id.as_str()))
}

/// [`SocketOpenError`] → rtcl 错误面（client/server 共用的 EC 映射）：
/// 端口类解析错 → TCL VALUE NUMBER（9.1 oracle 钉形——chan_io_p23
/// port-bad/port-float；8.6 为 INTEGER）、os → POSIX EC、其余 NONE。
#[cfg(feature = "net")]
fn socket_open_err(interp: &mut Interp, e: chan::SocketOpenError) -> Error {
    if e.value_error || e.value_number {
        set_ec(interp, ec::TCL_VALUE_NUMBER);
        rts! { Generic, e.message }
    } else if let Some(ioe) = &e.os {
        posix! { interp, ioe, "couldn't open socket" }
    } else {
        set_ec(interp, ec::NONE);
        rts! { Io, e.message }
    }
}

/// Tcl boolean 字面（GetBooleanFromObj 的窄面：0/1/true/false/yes/no
/// 及大小写变体——探针面只需 0/1/true/false；其余即报错）。
#[cfg(feature = "net")]
fn parse_tcl_boolean(_interp: &mut Interp, v: &str) -> Option<bool> {
    match v {
        "0" | "false" | "no" | "off" => Some(false),
        "1" | "true" | "yes" | "on" => Some(true),
        _ => None,
    }
}

/// wrong-args usage 头单源（tclEnsemble.c 集合派发 + tclIndexObj.c
/// Tcl_WrongNumArgs 的 rtcl 形，2026-12-14 oracle 全形矩阵钉形）。
/// 两种调用形状以转发器作用域头 `ns_split_head` 判别（cmd_ns_split_forward
/// 置位、退出恢复——`::tcl::chan::<sub>` / ns 内裸 `<sub>` / 改名拆分
/// 均经转发器进入且 args[0] == invoked）：
///   S（拆分直调）：头 = Tcl-quoted 调用名 + usage 去 `chan ` 族根与
///     `<sub>` 段的**余段原样**（pipe 的裸空白尾 = C 面 message="" 非
///     NULL 的字节形，逐字节保留）；
///   F（家族调用——`chan`/`::chan`/改名族/别名目标词）：头 = Tcl-quoted
///     调用名 + " " + usage 去 `chan ` 族根段（子命令词在头内保留——
///     集合 rewrite 的 source 词含子命令）。
fn chan_usage_head(interp: &Interp, args: &[Value], usage: &str, sub: &str) -> String {
    let invoked = args[0].as_str();
    let body = usage.strip_prefix("chan ").unwrap_or(usage);
    let qinv = crate::value::tcl_quote(invoked);
    if interp.ns_split_head.as_deref() == Some(invoked) {
        let after = body.strip_prefix(sub).unwrap_or(body);
        format!("{qinv}{after}")
    } else {
        format!("{qinv} {body}")
    }
}

fn chan_usage_err(interp: &Interp, args: &[Value], resolved: &str, usage: &str) -> Error {
    wamsg! { "wrong # args: should be \"{}\"", chan_usage_head(interp, args, usage, resolved) }
}

fn call_chan_cmd(
    interp: &mut Interp,
    f: fn(&mut Interp, &[Value]) -> Result<Value>,
    rest: &[Value],
    name: &str,
) -> Result<Value> {
    let mut a = Vec::with_capacity(rest.len() + 1);
    a.push(Value::from_str(name));
    a.extend(rest.iter().cloned());
    f(interp, &a)
}

pub fn cmd_chan(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        let qinv = crate::value::tcl_quote(args.first().map(|v| v.as_str()).unwrap_or("chan"));
        return Err(wamsg! { "wrong # args: should be \"{qinv} subcommand ?arg ...?\"" });
    }
    let sub = args[1].as_str();
    let resolved = match resolve_prefix(chan_subcommands(), sub) {
        Ok(s) => s,
        Err(()) => {
            set_ec(
                interp,
                &ec::lookup_subcommand(&crate::value::tcl_quote(sub)),
            );
            return Err(
                rterr! { Io, "unknown or ambiguous subcommand \"{}\": must be {}", sub, must_be_list(chan_subcommands()) },
            );
        }
    };
    let rest = &args[2..];
    let n = rest.len();
    macro_rules! usage_if {
        ($cond:expr, $u:expr) => {
            if $cond {
                return Err(chan_usage_err(interp, args, resolved, $u));
            }
        };
    }
    macro_rules! simple {
        ($cond:expr, $u:expr, $f:path, $name:literal) => {{
            usage_if!($cond, $u);
            call_chan_cmd(interp, $f, rest, $name)
        }};
    }
    match resolved {
        "blocked" => simple!(n != 1, "chan blocked channel", cmd_fblocked, "fblocked"),
        "close" => simple!(
            n != 1 && n != 2,
            "chan close channel ?direction?",
            cmd_close,
            "close"
        ),
        "configure" => simple!(
            n == 0 || (n >= 3 && !(n - 1).is_multiple_of(2)),
            "chan configure channel ?-option value ...?",
            cmd_fconfigure,
            "fconfigure"
        ),
        "copy" => chan_copy(
            interp,
            &chan_usage_head(interp, args, "chan copy", resolved),
            rest,
        ),
        "create" => {
            usage_if!(n != 2, "chan create mode cmdprefix");
            chan_create(interp, rest)
        }
        "eof" => simple!(n != 1, "chan eof channel", cmd_eof, "eof"),
        "event" => {
            usage_if!(n != 2 && n != 3, "chan event channel event ?script?");
            let event = rest[1].as_str();
            const EVENTS: &[&str] = &["readable", "writable"];
            let ambiguous = EVENTS.iter().filter(|e| e.starts_with(event)).count() > 1;
            if resolve_prefix(EVENTS, event).is_err() {
                set_ec(
                    interp,
                    &format!(
                        "TCL LOOKUP INDEX {{event name}} {}",
                        crate::value::tcl_quote(event)
                    ),
                );
                let kind = if ambiguous { "ambiguous" } else { "bad" };
                return Err(
                    rterr! { Io, "{} event name \"{}\": must be readable or writable", kind, event },
                );
            }
            call_chan_cmd(interp, super::event::cmd_fileevent, rest, "fileevent")
        }
        "flush" => simple!(n != 1, "chan flush channel", cmd_flush, "flush"),
        "gets" => simple!(
            n != 1 && n != 2,
            "chan gets channel ?varName?",
            cmd_gets,
            "gets"
        ),
        "isbinary" => {
            check! { args.len() != 3, usage_err! { "chan isbinary", 3, args.len(), "channel" } }
            let target = args[2].as_str();
            need_chan!(interp, target);
            let (readable, writable) = interp.channels.directions(target);
            use chan::TranslationMode;
            let binary = interp.channels.config(target).is_some_and(|cfg| {
                cfg.encoding == "binary"
                    && cfg.eofchar_in.is_none()
                    && (!readable || cfg.translation_in == TranslationMode::Lf)
                    && (!writable || cfg.translation_out == TranslationMode::Lf)
            });
            Ok(Value::from_str(if binary { "1" } else { "0" }))
        }
        "names" => {
            usage_if!(n > 1, "chan names ?pattern?");
            chan_names(interp, rest)
        }
        "pending" => {
            usage_if!(n != 2, "chan pending mode channel");
            chan_pending(interp, rest)
        }
        "pipe" => {
            usage_if!(n != 0, "chan pipe ");
            chan_pipe(interp, rest)
        }
        "pop" => {
            usage_if!(n != 1, "chan pop channel");
            chan_pop(interp, rest)
        }
        "postevent" => chan_postevent(
            interp,
            &chan_usage_head(interp, args, "chan postevent", resolved),
            rest,
        ),
        "push" => {
            usage_if!(n != 2, "chan push channel cmdprefix");
            chan_push(interp, rest)
        }
        "puts" => {
            let ok = matches!(n, 1 | 2) || (n == 3 && rest[0].as_str() == "-nonewline");
            usage_if!(!ok, "chan puts ?-nonewline? ?channel? string");
            call_chan_cmd(interp, super::io::cmd_puts, rest, "puts")
        }
        "read" => {
            let ok = matches!(n, 1 | 2) || (n == 3 && rest[0].as_str() == "-nonewline");
            if !ok {
                let head = chan_usage_head(interp, args, "chan read", resolved);
                return Err(
                    wamsg! { "wrong # args: should be \"{head} channel ?numChars?\" or \"{head} ?-nonewline? channel\"" },
                );
            }
            call_chan_cmd(interp, cmd_read, rest, "read")
        }
        "seek" => simple!(
            n != 2 && n != 3,
            "chan seek channel offset ?origin?",
            cmd_seek,
            "seek"
        ),
        "tell" => simple!(n != 1, "chan tell channel", cmd_tell, "tell"),
        "truncate" => chan_truncate(
            interp,
            &chan_usage_head(interp, args, "chan truncate", resolved),
            rest,
        ),
        _ => unreachable!(),
    }
}

/// `chan postevent` on a non-reflected channel.
fn chan_not_found_reflected(interp: &mut Interp, id: &str) -> Error {
    ec_raised(interp, &ec::lookup_channel(&crate::value::tcl_quote(id)));
    rterr! { Io, "can not find reflected channel named \"{}\"", id }
}

/// `chan names ?pattern?` — live channels in creation order.
pub(crate) fn chan_names(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    check! { args.len() > 1, Error::wrong_args_msg( "wrong # args: should be \"chan names ?pattern?\"".to_string(), ) }
    let pattern = args.first().map(|v| v.as_str());
    // tclsh 8.6.17 的通道表是 Tcl_HashTable（TCL_STRING_KEYS），但键是
    // **fd 命名**：std 三件套注册为 file0/file1/file2（tclUnixChan.c
    // `snprintf(channelName, "file%d", fd)`），`stdin/stdout/stderr` 只是
    // MatchChannels 的显示层替换（按指针身份对照）。因此：
    // * 迭代序 = 表键 [file0 file1 file2 fileN ...] 的 tclhash 桶序；
    // * 模式过滤用**显示名**（`chan names file*` 不含 std 三件套）；
    // * 无通配符且非 "std" 开头的模式走 Tcl_FindHashEntry 键直查快路
    //   （`chan names file0` 命中表键 file0 → 返回 file0）。
    fn table_key(name: &str) -> &str {
        match name {
            "stdin" => "file0",
            "stdout" => "file1",
            "stderr" => "file2",
            other => other,
        }
    }
    let live = interp.channels.channel_names();
    if let Some(p) = pattern {
        let trivial = !p.contains('*')
            && !p.contains('?')
            && !p.contains('[')
            && !p.contains('\\')
            && !p.starts_with("std");
        if trivial {
            let hit = live.iter().any(|n| table_key(n) == p);
            return Ok(if hit {
                Value::from_list(&[Value::from_str(p)])
            } else {
                Value::from_list(&[])
            });
        }
    }
    let keys: Vec<&str> = live.iter().map(|n| table_key(n)).collect();
    let names: Vec<Value> = super::super::tclhash::tcl_order(keys.iter().copied())
        .into_iter()
        .map(|key| match key {
            "file0" => "stdin",
            "file1" => "stdout",
            "file2" => "stderr",
            other => other,
        })
        .filter(|display| pattern.map_or(true, |p| super::super::glob_match(p, display)))
        .map(Value::from_str)
        .collect();
    Ok(Value::from_list(&names))
}

/// `chan pending mode channel` — bytes buffered for that direction, or
/// -1 when the channel is not open for it.
fn chan_pending(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    check! { args.len() != 2, Error::wrong_args_msg( "wrong # args: should be \"chan pending mode channel\"".to_string(), ) }
    let mode = args[0].as_str();
    let reading = match resolve_prefix(&["input", "output"], mode) {
        Ok("input") => true,
        Ok("output") => false,
        Err(()) | Ok(_) => {
            ec_raised(
                interp,
                format!("TCL LOOKUP INDEX mode {}", crate::value::tcl_quote(mode)),
            );
            return Err(rterr! { Io, "bad mode \"{}\": must be input or output", mode });
        }
    };
    let chan_id = args[1].as_str();
    let supported = {
        need_chan!(interp, chan_id);
        let ch = interp.channels.get_mut(chan_id).unwrap();
        if reading {
            ch.is_readable()
        } else {
            ch.is_writable()
        }
    };
    ok_if! { !supported, Value::from_int(-1) }
    // X13/chan-16.8/16.13（oracle 缓冲律 2026-12-08）：pending = 通道
    // 内部缓冲实数（输入 = 预读块余量——16.8 钉形 8；输出 = TCL 级
    // 输出缓冲长——16.13 钉形 513/0，A 面阶段机后 = out_stage 滞留 +
    // 通道 out_buf 溢出队列）。X13/io-6.56 汇流律（2026-12-09）：
    // 非阻塞 gets 把通道窗口并入 filter 缓冲（cfg.read_bytes）——该段
    // 对 Tcl 仍是「缓冲未消费输入」（tclsh Tcl_InputBuffered 计 filter
    // 链——16.9 的 36/72/108/144 递增钉形），与通道内部余量不相交
    // （汇流自通道消耗）——求和。
    let held_filter = if reading {
        cfg_opt(interp, chan_id)
            .map(|cfg| cfg.read_bytes.len())
            .unwrap_or(0)
    } else {
        cfg_opt(interp, chan_id)
            .map(|cfg| cfg.out_stage.len())
            .unwrap_or(0)
    };
    // 5.9（reflected）：gets 预读留下的 handler 数据（ReflectedChannel
    // ::read_buf）同样计入「缓冲未消费输入」（io-53.17 `chan pending
    // input` = 102 钉形）。
    let refl_held = if reading {
        refl(interp, chan_id).map(|r| r.read_buf.len()).unwrap_or(0)
    } else {
        0
    };
    let ch = interp.channels.get_mut(chan_id).unwrap();
    Ok(Value::from_int(if reading {
        (held_filter + refl_held + ch.pending_input()) as i64
    } else {
        (held_filter + ch.pending_output()) as i64
    }))
}

/// `chan create mode cmdprefix` — build a reflected channel.
fn chan_create(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    check! { args.len() != 2, Error::wrong_args_msg( "wrong # args: should be \"chan create mode cmdprefix\"".to_string(), ) }
    // The access mode list must parse, and each element must be read/write.
    let mode_elems = parse_list_strict(interp, args[0].as_str())?;
    let mut modes: Vec<String> = Vec::new();
    for m in &mode_elems {
        let name = m.as_str();
        match resolve_prefix(&["read", "write"], name) {
            Ok("read") if !modes.iter().any(|x| x == "read") => modes.push("read".to_string()),
            Ok("write") if !modes.iter().any(|x| x == "write") => modes.push("write".to_string()),
            _ => {
                interp.global_insert(
                    "errorCode".to_string(),
                    // perf-lint:expect(PERF012, reason = "result-list element construction — the per-item allocation IS the output value, not loop waste")
                    Value::from_str(&format!(
                        "TCL LOOKUP INDEX mode {}",
                        crate::value::tcl_quote(name)
                    )),
                );
                interp.error_state.set_err_code_raised(true);
                return Err(rterr! { Io, "bad mode \"{}\": must be read or write", name });
            }
        }
    }
    // The command prefix must be a valid list.
    let prefix = list_strings(interp, args[1].as_str())?;

    let handle = interp.channels.alloc_reflected_name();
    let mode_list = Value::from_list(&modes.iter().map(|m| Value::from_str(m)).collect::<Vec<_>>())
        .as_str()
        .to_string();
    let returned = invoke_handler(interp, &prefix, &["initialize", &handle, &mode_list])?;
    let methods = validate_handler_methods(
        interp,
        &prefix,
        "initialize",
        reflected_methods(),
        &returned,
    )?;
    // tclIORChan.c 643-678 的校验序（iocmd-21.10/13/14/15/16/17 钉形）：
    // ① REQUIRED = initialize|finalize|watch；② mode 方向各查
    // `lacks a "read"/"write" method`；③ cget/cgetall 配对。
    for r in ["initialize", "finalize", "watch"] {
        check! { !methods.iter().any(|m| m == r), missing_required_methods(&prefix) }
    }
    let name = prefix.join(" ");
    check! { modes.iter().any(|m| m == "read") && !methods.iter().any(|m| m == "read"), rterr! { Io, "chan handler \"{}\" lacks a \"read\" method", name } }
    check! { modes.iter().any(|m| m == "write") && !methods.iter().any(|m| m == "write"), rterr! { Io, "chan handler \"{}\" lacks a \"write\" method", name } }
    let has_cget = methods.iter().any(|m| m == "cget");
    let has_cgetall = methods.iter().any(|m| m == "cgetall");
    check! { has_cget && !has_cgetall, rterr! { Io, "chan handler \"{}\" supports \"cget\" but not \"cgetall\"", name }, }
    check! { has_cgetall && !has_cget, rterr! { Io, "chan handler \"{}\" supports \"cgetall\" but not \"cget\"", name }, }

    let info = ReflectedChannel {
        prefix,
        handle: handle.clone(),
        write_watch_armed: false,
        modes,
        methods,
        at_eof: false,
        // 初始 interest 零（oracle：create 时不调 watch——首个
        // fileevent 注册才落账）。
        watch_mask: 0,
        order_read: 0,
        order_write: 0,
        order_seq: 0,
        read_buf: String::new(),
        write_buf: String::new(),
    };
    interp.channels.register(
        handle.clone(),
        Box::new(chan::PlaceholderChannel::new(
            info.modes.iter().any(|m| m == "read"),
            info.modes.iter().any(|m| m == "write"),
        )),
    );
    interp.reflected.insert(handle.clone(), info);
    Ok(Value::from_str(&handle))
}

/// `chan push channel cmdprefix` — wrap a channel in a transform.
fn chan_push(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    check! { args.len() != 2, Error::wrong_args_msg( "wrong # args: should be \"chan push channel cmdprefix\"".to_string(), ) }
    let chan_id = args[0].as_str();
    let (base_read, base_write) = {
        need_chan!(interp, chan_id);
        let ch = interp.channels.get(chan_id).unwrap();
        (ch.is_readable(), ch.is_writable())
    };
    let prefix = list_strings(interp, args[1].as_str())?;

    let handle = interp.channels.alloc_transform_name();
    let mut modes: Vec<&str> = Vec::new();
    if base_read {
        modes.push("read");
    }
    if base_write {
        modes.push("write");
    }
    let mode_list = modes.join(" ");
    let returned = invoke_handler(interp, &prefix, &["initialize", &handle, &mode_list])?;
    let methods = validate_handler_methods(
        interp,
        &prefix,
        "initialize",
        transform_methods(),
        &returned,
    )?;
    let has = |m: &str| methods.iter().any(|x| x == m);
    // tclIORTrans.c 629-665: required initialize+finalize, then mode
    // filtering and cross-method constraints.
    check! { !has("initialize") || !has("finalize"), missing_required_methods(&prefix) }
    let readable = base_read && has("read");
    let writable = base_write && has("write");
    check! { !readable && !writable, rterr! { Io, "chan handler \"{}\" makes the channel inaccessible", prefix.join(" ") }, }
    check! { has("drain") && !has("read"), rterr! { Io, "chan handler \"{}\" supports \"drain\" but not \"read\"", prefix.join(" ") }, }
    check! { has("flush") && !has("write"), rterr! { Io, "chan handler \"{}\" supports \"flush\" but not \"write\"", prefix.join(" ") }, }
    interp.transforms.insert(
        chan_id.to_string(),
        ChannelTransform {
            prefix,
            handle,
            methods,
            readable,
            writable,
            read_buf: String::new(),
            eof_pending: false,
            eof_raised: false,
            read_is_drained: false,
            write_buf: String::new(),
        },
    );
    Ok(Value::from_str(chan_id))
}

/// `chan pipe` — a connected pair of channels (read end, write end).
fn chan_pipe(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    check! { !args.is_empty(), Error::wrong_args_msg( "wrong # args: should be \"chan pipe\"".to_string(), ) }
    let (read_end, write_end) = chan::pipe_pair();
    let rid = interp.channels.register_new(Box::new(read_end));
    let wid = interp.channels.register_new(Box::new(write_end));
    Ok(Value::from_str(&format!("{} {}", rid, wid)))
}

/// `chan copy input output ?-size size? ?-command callback?` -- synchronous
/// copy from a readable channel to a writable one. Options are matched the
/// way tclsh does: any prefix of "-size"/"-command" is accepted, and junk
/// at the option position is a wrong-args (or bad-option) error.
fn take_line(s: &mut String) -> Option<String> {
    let nl = s.find('\n')?;
    let rest = s.split_off(nl + 1);
    let mut line = std::mem::replace(s, rest);
    line.pop();
    if line.ends_with('\r') {
        line.pop();
    }
    Some(line)
}

fn reflected_set_eof(interp: &mut Interp, id: &str, at_eof: bool) {
    if let Some(r) = interp.reflected.get_mut(id) {
        r.at_eof = at_eof;
    }
}

fn reflected_push_read(interp: &mut Interp, id: &str, chunk: &str) {
    if let Some(r) = interp.reflected.get_mut(id) {
        r.read_buf.push_str(chunk);
    }
}

fn take_chars(s: &mut String, n: usize) -> String {
    if s.is_empty() {
        return String::new();
    }
    let take = n.min(s.chars().count());
    let b = s
        .char_indices()
        .nth(take)
        .map(|(i, _)| i)
        .unwrap_or(s.len());
    let rest = s.split_off(b);
    std::mem::replace(s, rest)
}

fn copy_read_chunk(interp: &mut Interp, from: &str, want: usize) -> Result<String> {
    if !interp.reflected.contains_key(from) {
        let res = {
            let (mut ch, mut cfg) = interp.channels.channel_ctx_mut(from).unwrap();
            chan::channel_read_copy_chunk_cfg(&mut *ch, &mut *cfg, want)
        };
        return res.map_err(|e| posix! { interp, &e, "error reading \"{}\"", from });
    }
    let buffered = refl_mut(interp, from)
        .map(|r| take_chars(&mut r.read_buf, want))
        .unwrap_or_default();
    if buffered.is_empty() {
        loop {
            match reflected_pull_chunk_ref(interp, from, want) {
                Ok(c) => return Ok(c),
                Err(e) => {
                    if e.to_string() == "EAGAIN" {
                        continue;
                    }
                    return Err(rterr! { Io, "error reading \"{}\": {}", from, e.to_string() });
                }
            }
        }
    }
    Ok(buffered)
}

fn copy_write_chunk(interp: &mut Interp, to: &str, src_enc: &str, chunk: &str) -> Result<()> {
    if interp.reflected.contains_key(to) {
        let to_is_binary = cfg_opt(interp, to).is_some_and(|c| c.encoding == "binary");
        loop {
            match reflected_write(interp, to, chunk, src_enc != "binary" && to_is_binary) {
                Ok(_) => return Ok(()),
                Err(e) => {
                    if e.to_string() == "EAGAIN" {
                        continue;
                    }
                    let msg = e.to_string();
                    if msg.starts_with("error writing \"") {
                        return Err(e);
                    }
                    return Err(rterr! { Io, "error writing \"{}\": {}", to, msg });
                }
            }
        }
    }
    let to_binary = cfg_opt(interp, to).is_some_and(|c| c.encoding == "binary");
    if to_binary && src_enc != "binary" {
        let strict = cfg_opt(interp, to).is_some_and(|c| c.profile == "strict");
        if strict && crate::encoding::first_unencodable(chunk, "binary").is_some() {
            set_ec(
                interp,
                ec::POSIX_EILSEQ_INVALID_OR_INCOMPLETE_MULTIBYTE_OR_WIDE_CHARACTER,
            );
            return Err(
                rterr! { Io, "error writing \"{}\": invalid or incomplete multibyte or wide character", to },
            );
        }
    }
    let res = {
        let (mut ch, mut cfg) = interp.channels.channel_ctx_mut(to).unwrap();
        let r = if to_binary && src_enc != "binary" {
            chan::channel_write_str_utf8_cfg(&mut *ch, &mut *cfg, chunk)
        } else {
            chan::channel_write_str_cfg(&mut *ch, &mut *cfg, chunk)
        };
        if r.is_ok() {
            let _ = ch.flush();
        }
        r
    };
    res.map(|_| ())
        .map_err(|e| posix! { interp, &e, "error writing \"{}\"", to })
}

fn chan_copy(interp: &mut Interp, head: &str, args: &[Value]) -> Result<Value> {
    // head = 调用名头（objv 重写形：顶层 "chan copy"/拆分调用名逐字）
    // ——由分发臂合成传入，操作数自 args[0] 起。
    let wrong_args = || {
        wamsg! { "wrong # args: should be \"{head} input output ?-size size? ?-command callback?\"" }
    };
    check! { args.len() < 2 || args.len() > 6, wrong_args() }
    // Options come in pairs; an odd trailing word is a usage error before
    // any channel lookup (`chan copy a b -size 1 x` → wrong # args even
    // when `a` is not a channel).
    check! { (args.len() - 2) % 2 != 0, wrong_args() }
    let from = args[0].as_str().to_string();
    let to = args[1].as_str().to_string();

    // Source must be readable, target must be writable.
    check! { !interp.channels.contains(&from), chan_not_found(interp, &from) }
    if !ch_opt(interp, &from).is_some_and(|ch| ch.is_readable()) {
        return Err(not_opened(interp, &from, true));
    }
    check! { !interp.channels.contains(&to), chan_not_found(interp, &to) }
    check! { !interp.channels.get(&to).is_some_and(|ch| ch.is_writable()), not_opened(interp, &to, false) }
    // 任一端被后台拷贝占用 → busy（读端形优先）。fcopy 面文案 =
    // `channel "X" is busy`（io-52.1/52.2 oracle 钉形；EC NONE 实测）。
    // 读源占用 → busy；写目标占用不拦（tclIO.c BUSY_STATE 方向律——
    // 多向 fcopy：同一通道同时是另一路的写目标）。
    bail_if! { is_copy_source(interp, &from), interp, ec::NONE, Io, "channel \"{}\" is busy", from }
    bail_if! { is_copy_target(interp, &to), interp, ec::NONE, Io, "channel \"{}\" is busy", to }
    // tclsh validates the two channel words before looking at options:
    // `chan copy -size 2 a b` blames channel "-size", and a direction error
    // wins over a malformed -size value.
    let is_opt = |tok: &str, long: &str| {
        !tok.is_empty() && tok.len() <= long.len() && &long[..tok.len()] == tok
    };
    let mut size: Option<i64> = None;
    let mut command: Option<Value> = None;
    let mut i = 2;
    while i < args.len() {
        let tok = args[i].as_str();
        if is_opt(tok, "-size") {
            check! { i + 1 >= args.len(), wrong_args() }
            match args[i + 1].as_int() {
                Some(v) => size = Some(v),
                None => {
                    bail_msg! { interp, ec::TCL_VALUE_NUMBER, "expected integer but got \"{}\"", args[i + 1].as_str() }
                }
            }
        } else if is_opt(tok, "-command") {
            check! { i + 1 >= args.len(), wrong_args() }
            // Accepted for syntax parity; the copy below runs synchronously.
            command = Some(args[i + 1].clone());
        } else {
            break;
        }
        i += 2;
    }
    if i < args.len() {
        if args.len() - i == 2 {
            set_ec(
                interp,
                &ec::lookup_index_option(&crate::value::tcl_quote(args[i].as_str())),
            );
            return Err(
                rterr! { NotFound, "bad option \"{}\": must be -size or -command", args[i].as_str() },
            );
        }
        return Err(wrong_args());
    }
    // A negative -size means "no limit" in tclsh.
    let limit = size.filter(|s| *s >= 0);

    let src_enc = cfg_encoding(interp, &from);
    let dst_enc = cfg_encoding(interp, &to);
    let same_enc = src_enc == dst_enc;

    // `-command` 形 = 后台拷贝：调度即挂起（tclsh 调度时无可见副作用：
    // eof=0、fblocked=0、目标 0 字节、无回调），由 `update`/`vwait` 泵
    // 送；两端 busy（read/gets/puts/seek 报 file busy、fconfigure 设置
    // 报 background copy in progress、tell 归 -1、close 静默中止）。
    if let Some(cb) = command {
        let words: Vec<String> = match Value::from_str(cb.as_str()).as_list_strict() {
            Ok(ws) if !ws.is_empty() => ws.iter().map(|w| w.as_str().to_string()).collect(),
            _ => vec![cb.as_str().to_string()],
        };
        // oracle TclCopyChannel 律：后台拷贝期间源通道**内部转非阻塞**
        // （旗面 + fd 层）——阻塞源的分块读会等满块/EOF（io-53.3：
        // fcopy stdin 阻塞 8192 读，对端等着回显 = 互等死锁）；完成/
        // 中止时还原（was_blocking 随 job 记账）。
        let was_blocking = chan_blocking(interp, &from);
        if was_blocking {
            // set_sock_blocking(false) = 置 O_NONBLOCK（旗语义：
            // enable=BLOCKING）。
            set_chan_blocking(interp, &from, false);
        }
        // B 面（io-53.3/53.4 写侧对称律，oracle TclCopyChannel）：目标
        // 通道**内部转非阻塞**（SetBlockMode outPtr NONBLOCKING）+ 输出
        // 侧强制无缓冲（「Make sure the output side is unbuffered」——
        // 拷贝写即写即冲，line1 立达父端）；StopCopy 面还原（记账随
        // job）。
        let to_was_blocking = chan_blocking(interp, &to);
        let to_buffering = cfg_buffering(interp, &to);
        if to_was_blocking {
            set_chan_blocking(interp, &to, false);
        }
        if let Some(mut cfg) = interp.channels.config_mut(&to) {
            cfg.buffering = chan::Buffering::None;
        }
        // 拷贝兴趣位（oracle CopyData 的 channel handler 对应物）：源
        // 侧 readable、目标侧 writable——vwait/update 的可等面与 poll
        // 观察面由此承载；收束/中止时随记账还原。
        if let Some(mut cfg) = interp.channels.config_mut(&from) {
            cfg.copy_watch |= 1;
        }
        if let Some(mut cfg) = interp.channels.config_mut(&to) {
            cfg.copy_watch |= 2;
        }
        interp.copy_jobs.push(ChanCopyJob {
            from: from.clone(),
            to: to.clone(),
            size,
            count_bytes: same_enc,
            callback: words,
            copied: 0,
            was_blocking,
            to_was_blocking,
            to_buffering,
            error: None,
        });
        return Ok(Value::empty());
    }

    let mut copied: i64 = 0;
    let sync_to_buffering = cfg_buffering(interp, &to);
    if let Some(mut cfg) = interp.channels.config_mut(&to) {
        cfg.buffering = chan::Buffering::None;
    }
    let sync_from_blocking = chan_blocking(interp, &from);
    let sync_to_blocking = chan_blocking(interp, &to);
    for (id, was) in [(&from, sync_from_blocking), (&to, sync_to_blocking)] {
        if !was {
            set_chan_blocking(interp, id, true);
        }
    }
    let restore = |interp: &mut Interp| {
        sync_copy_restore(
            interp,
            &from,
            &to,
            sync_from_blocking,
            sync_to_blocking,
            sync_to_buffering,
        )
    };
    loop {
        let want = limit
            .map(|s| (s - copied).clamp(0, 4096) as usize)
            .unwrap_or(4096);
        break_if! { want == 0 }
        let chunk = match copy_read_chunk(interp, &from, want) {
            Ok(c) => c,
            Err(e) => {
                restore(interp);
                return Err(e);
            }
        };
        break_if! { chunk.is_empty() }
        let chars = chunk.chars().count() as i64;
        if let Err(e) = copy_write_chunk(interp, &to, &src_enc, &chunk) {
            restore(interp);
            return Err(e);
        }
        copied += chars;
    }
    restore(interp);
    Ok(Value::from_int(copied))
}

fn parse_list_strict(interp: &mut Interp, s: &str) -> Result<Vec<Value>> {
    match Value::from_str(s).as_list_strict() {
        Ok(e) => Ok(e),
        Err(e) => bail! { interp, e.code, Generic, "{}", e.message },
    }
}

fn list_strings(interp: &mut Interp, s: &str) -> Result<Vec<String>> {
    Ok(parse_list_strict(interp, s)?
        .iter()
        .map(|v| v.as_str().to_string())
        .collect())
}

macro_rules! cfg_getter {
    ($name:ident, $ret:ty, |$c:ident| $expr:expr, $default:expr) => {
        fn $name(interp: &Interp, id: &str) -> $ret {
            cfg_opt(interp, id).map(|$c| $expr).unwrap_or($default)
        }
    };
}
cfg_getter! { cfg_encoding, String, |c| c.encoding.clone(), "utf-8".to_string() }
cfg_getter! { cfg_buffer_size, usize, |c| c.buffer_size.max(1), 4096 }
cfg_getter! { cfg_buffering, chan::Buffering, |c| c.buffering, chan::Buffering::Full }
cfg_getter! { cfg_write_flush_dead, bool, |c| c.write_flush_dead, false }
cfg_getter! { chan_blocking, bool, |c| c.blocking, true }

fn set_chan_blocking(interp: &mut Interp, id: &str, blocking: bool) {
    if let Some(mut cfg) = interp.channels.config_mut(id) {
        cfg.blocking = blocking;
    }
    if let Some(mut ch) = interp.channels.get_mut(id) {
        let _ = ch.set_sock_blocking(blocking);
    }
}

fn handlers_mask(interp: &Interp, id: &str) -> u8 {
    let h = interp.channels.handlers_of(id);
    u8::from(!h.read.is_empty()) | (u8::from(!h.write.is_empty()) << 1)
}

/// 同步拷贝收束/出错还原（oracle TclCopyChannel 尾面：双端阻塞旗 +
/// 目标缓冲模式记账还原）。
fn sync_copy_restore(
    interp: &mut Interp,
    from: &str,
    to: &str,
    from_blocking: bool,
    to_blocking: bool,
    to_buffering: chan::Buffering,
) {
    for (id, was) in [(from, from_blocking), (to, to_blocking)] {
        if !was {
            set_chan_blocking(interp, id, was);
        }
    }
    if let Some(mut cfg) = interp.channels.config_mut(to) {
        cfg.buffering = to_buffering;
    }
}

// ---------- 后台拷贝（chan copy -command） ----------

/// 通道是否被后台拷贝占用（任一端）。
pub(crate) fn has_copy_job(interp: &Interp, id: &str) -> bool {
    interp.copy_jobs.iter().any(|j| j.from == id || j.to == id)
}

/// 通道是否为后台拷贝的**读源**（tclIO.c `statePtr->csPtrR`）。
/// 读/gets/copy 读端只与读占用冲突；同一通道可同时做另一路拷贝的
/// 写目标（io-53.10 多向 fcopy 的 BUSY_STATE 方向律）。
pub(crate) fn is_copy_source(interp: &Interp, id: &str) -> bool {
    interp.copy_jobs.iter().any(|j| j.from == id)
}

/// 通道是否为后台拷贝的**写目标**（tclIO.c `statePtr->csPtrW`）。
pub(crate) fn is_copy_target(interp: &Interp, id: &str) -> bool {
    interp.copy_jobs.iter().any(|j| j.to == id)
}

/// 撤掉涉及 `id` 的后台拷贝（close 静默中止：无回调、无错误）。
pub(crate) fn cancel_copy_jobs(interp: &mut Interp, id: &str) {
    // oracle CloseChannel 中止拷贝面：StopCopy 对两端记账还原（阻塞旗
    // + 缓冲模式）——被关通道本身消失即 no-op，对端照还原。
    let cancelled: Vec<ChanCopyJob> = interp
        .copy_jobs
        .iter()
        .filter(|j| j.from == id || j.to == id)
        .cloned()
        .collect();
    interp.copy_jobs.retain(|j| j.from != id && j.to != id);
    for job in cancelled {
        restore_copy_source_blocking(interp, &job);
        restore_copy_target(interp, &job);
    }
}

/// busy 错误形（read/gets/chan copy 的读端、puts/写端的写端）。
/// copy 错误消息（oracle CopyData 回调第二参形）：`error
/// reading/writing "<chan>": <errno 文案>`——io_error_text 去
/// (os error N) 尾注 + errno_text 小写首字（EILSEQ 族 io-52.20-23）。
pub(crate) fn copy_err_msg(reading: bool, id: &str, e: &std::io::Error) -> String {
    let text = super::io::io_error_text(e, "i/o error");
    format!(
        "{} \"{}\": {}",
        if reading {
            "error reading"
        } else {
            "error writing"
        },
        id,
        text
    )
}

pub(crate) fn copy_busy_error(interp: &mut Interp, id: &str, reading: bool) -> Error {
    set_ec(interp, ec::POSIX_EBUSY_FILE_BUSY);
    rterr! { Io, "{} \"{}\": file busy", if reading { "error reading" } else { "error writing" }, id }
}

// ── 通道就绪事件层（sockev 批：fileevent/chan event/vwait 驱动）──────
//
// native socket 面（TcpChannel + `socket -server` 侦听通道）的就绪探
// 测是 poll(2)（channel.rs Readiness/poll_readiness）；文件/管道/std
// 三件与 reflected 通道面不在本批——处理器保持"存储不触发"（reflected
// 需 Host trait 扩展，DIVERGENCES 归档）。

/// 泵送通道就绪事件（update/vwait/pump_events 的 process_events 集成
/// 点；非 idle 面——`update idletasks` 不泵，通道事件非 idle 事件）。
/// 两段，通道注册序：
/// 1. **侦听 accept**（tclsh：server sockets depend on the Tcl event
///    mechanism——无事件循环不 accept）。poll(0) 判就绪即 accept 全部
///    待决连接，逐连接注册常规 socket 通道后回调 `前缀 chan host port`
///    （host 数字地址、port 数字端口——9.1 钉形）。
/// 2. **处理器触发**：poll(0) 就绪探测顺带推进 async 连接状态（完成
///    置 connected 并外送缓冲写出；SO_ERROR 非 0 置 failed）；writable
///    边沿（含失败 POLLERR——tclsh 实测死路 writable 照常触发）先于
///    readable 触发。处理器电平语义（tclsh：注册保持、就绪持续触发
///    ——oracle_pin8/9 钉形），rtcl 的泵速有界：批内每处理器至多一次
///    （fired_handlers 批标记，update/pump 一次进场一清、vwait 每轮
///    一清），update 循环不至于无限旋。
/// 通道消失（处理器内 close）即静默跳过。
/// 通道就绪事件泵（sockev 批 + X13 共享通道模型；E 批入队模型）。
/// **树面泵**：tclsh 的 notifier 是进程级的——任一 interp 的
/// update/vwait 泵全树 interp 的通道处理器（io-29.35：主 interp
/// `update` 触发子 interp x 的 readit 钉形）。**就绪探测照旧在泵程做
/// （accept 安装 / poll(2) 就绪 / BG_FLUSH 续传——通道机器面），回调
/// 脚本改为入队**（所有者句柄 + 调用词串 → 线程级队列），由本泵程的
/// 分派单点（eventloop::process_events——fire_at=0 先于计时器）在各自
/// 所有者语境求值——不再当场跨 interp 派发。
///
/// 处理器电平语义（tclsh：注册保持、就绪持续触发——oracle_pin8/9 钉
/// 形；io-29.35 的 {hello} EOF 单次 update 两钉形 2026-12-09）：泵程
/// 内每处理器至多一次（入队一次）、跨泵程（仍就绪）再入队；泵速由
/// 就绪消费自然收束（消费型处理器耗尽即静默——readit 读完 EOF 后
/// close）。tclsh 对常就绪不消费处理器同为热旋（探针不可钉形）。原
/// fired_handlers 批标记退役——它与 io-29.35 的单 update 两钉形相抵。
/// 通道消失（处理器内 close / 本表项摘除——detach 咽喉清 per-表项
/// 处理器）即静默跳过；入队→分派间隙的关闭由分派单点复核（在席
/// 检查）。
#[cfg(feature = "net")]
pub(crate) fn pump_channel_events(
    interp: &mut Interp,
    mut errors: Option<&mut Vec<String>>,
) -> usize {
    let mut fired = fire_own_channel_events(interp, errors.as_deref_mut());
    // X13：子树（tcl notifier 进程级——update/vwait 泵全树；in-flight
    // 子 interp 的槽位为 None，flatten 自然跳过）。
    for child in interp.sub.child_interps.values_mut().flatten() {
        fired += pump_channel_events(child, errors.as_deref_mut());
    }
    fired
}

/// 本 interp 表的通道就绪事件（accept + per-表项处理器）。
#[cfg(feature = "net")]
fn fire_own_channel_events(interp: &mut Interp, mut errors: Option<&mut Vec<String>>) -> usize {
    let mut fired = 0;
    // 快照（触发可能改注册/关通道）。
    let mut accepts: Vec<(String, Vec<String>)> = Vec::new();
    // 第四元 = 写溢出续传服务需求（B 面 io-53.4：非阻塞通道 out_buf
    // 溢出队列滞留——BG_FLUSH_SCHEDULED 对应物，writable 到达即续传，
    // 无处理器也观察）。
    let mut handlers: Vec<(String, Option<String>, Option<String>, bool)> = Vec::new();
    for id in interp.channels.channel_names() {
        if let Some(prefix) = interp.server_callbacks.get(&id).cloned() {
            if interp.channels.contains(&id) {
                accepts.push((id.clone(), prefix));
            } else {
                interp.server_callbacks.remove(&id);
            }
        }
        let h = interp.channels.handlers_of(&id);
        let r = if h.read.is_empty() {
            None
        } else {
            Some(h.read)
        };
        let w = if h.write.is_empty() {
            None
        } else {
            Some(h.write)
        };
        // A 面 svc：非阻塞写溢出队列滞留 = BG_FLUSH_SCHEDULED 观察面
        //（io-53.4 writable 唤醒续传）。
        let svc = {
            let blocked = interp.channels.config(&id).map_or(true, |c| c.blocking);
            !blocked && ch_opt(interp, &id).is_some_and(|ch| ch.pending_output() > 0)
        };
        if r.is_some() || w.is_some() || svc {
            handlers.push((id.clone(), r, w, svc));
        }
    }
    // 1) 侦听 accept。
    // E 批入队模型：accept 回调**入队**（所有者句柄 + 调用词串），由
    // 本泵程的分派单点在所有者语境求值——不再当场跨 interp 派发。
    for (id, prefix) in accepts {
        continue_if! { !interp.channels.contains(&id) }
        let ready = {
            let mut ch = interp.channels.get_mut(&id).unwrap();
            ch.poll_readiness(false, false).is_some_and(|r| r.readable)
        };
        continue_if! { !ready }
        let pending = interp.channels.get_mut(&id).unwrap().accept_pending();
        for res in pending {
            let Ok((stream, _peer_addr)) = res else {
                continue;
            };
            let Ok((chan_id, peer_addr)) = interp.channels.install_accepted(stream) else {
                continue;
            };
            fired += 1;
            let host = peer_addr.ip().to_string();
            let port = peer_addr.port().to_string();
            let invocation = handler_script(&prefix, &[&chan_id, &host, &port]);
            crate::interp::eventloop::enqueue_channel_event(
                interp,
                chan_id.clone(),
                None,
                invocation,
            );
        }
    }
    // 2) 处理器触发（同通道写侧先行——连接完成边沿属写侧）。电平语义：
    //    本泵程每处理器至多一次；跨泵程仍就绪再触发（快照脚本，
    //    错误触发一次即摘除——per-表项处理器面）。缓冲残料面 =
    //    oracle UpdateInterest/ChannelTimerProc 合成定时律（tclIO.c
    //    8795-8856，SYNTHETIC_EVENT_TIME=0）：输入缓冲持就绪数据且无
    //    NEED_MORE_DATA → 每趟泵程重发 readable（input_notify_ready
    //    单源判定）。io-57.1 的 handler 单发来自测试体自读排空
    //    （oracle io.test 8860：直接 gets "12" 后 vwait 内 handler 对
    //    缓冲行 "34567890" 照发一次）；oracle 实跑（g2 取证 2026-12-14
    //    http.test 挂面）：一次写入三行逐行触发 3 次——原
    //    buffered_read_fired 边沿锁存与 oracle 分歧（http.test httpd
    //    逐行 gets 协议第一行读走后死等），退役。
    for (id, r, w, svc) in handlers {
        continue_if! { !interp.channels.contains(&id) }
        let readiness = {
            let (mut ch, cfg) = interp.channels.channel_ctx_mut(&id).unwrap();
            let mut rr = ch.poll_readiness(r.is_some(), w.is_some() || svc);
            if let Some(rd) = rr.as_mut() {
                if r.is_some() && !rd.readable {
                    // fd 静默而缓冲持就绪数据 = readable 面（oracle
                    // ChannelTimerProc 电平重发；NEED_MORE_DATA =
                    // blocked gets 置位、成功收束/fconfigure 复位——
                    // partial 行不打扰）。
                    if chan::input_notify_ready(&cfg, &*ch) {
                        rd.readable = true;
                    }
                }
            }

            if std::env::var_os("RTCL_P17").is_some() {
                eprintln!(
                    "PUMP {} readiness={:?} want_r={} want_w={}",
                    id,
                    rr,
                    r.is_some(),
                    w.is_some() || svc
                );
            }
            rr
        };
        let Some(rd) = readiness else { continue };
        // 写溢出续传（BG_FLUSH_SCHEDULED writable 面，先于处理器——
        // 队列排空与处理器边沿语义互不相扰）。
        if svc && rd.writable {
            let flushed = {
                let mut ch = interp.channels.get_mut(&id).unwrap();
                chan::bg_flush_step(&mut *ch)
            };
            if let Err(e) = flushed {
                let msg = format!("error flushing \"{}\": {}", id, e);
                if let Some(sink) = errors.as_deref_mut() {
                    sink.push(msg);
                } else {
                    eprintln!("{}", msg);
                }
            }
        }
        if w.is_some() && rd.writable {
            fired += 1;
            let script = w.unwrap();
            // E 批入队模型：写侧处理器入队（dir=2——错误触发一次即摘
            // 除的收束面在分派单点）。
            crate::interp::eventloop::enqueue_channel_event(interp, id.clone(), Some(2), script);
        }
        // 处理器可能刚关掉了通道（close 面），读侧触发前复核。
        continue_if! { !interp.channels.contains(&id) }
        if r.is_some() && rd.readable {
            // 电平律：无锁存记账——下一泵程缓冲仍持就绪数据照常重发
            //（oracle ChannelTimerProc 0ms 定时器同形；消费型处理器
            // 自然收束，非消费型与 oracle 同为热旋面）。X13：处理器
            // 摘除走 per-表项。
            fired += 1;
            let script = r.unwrap();
            // E 批入队模型：读侧处理器入队（dir=1——错误触发一次即摘
            // 除的收束面在分派单点）。
            crate::interp::eventloop::enqueue_channel_event(interp, id.clone(), Some(1), script);
        }
    }
    fired
}

/// 泵送后台拷贝（每趟**逐任务各推进一步**，旧任务优先级：tclsh 每个
/// 拷贝各挂源的 notifier，事件到达只驱动对应那一路）。文件类通道一次
/// 泵移完全部可移数据（tclsh 单次事件排空整个拷贝、单回调收累计
/// 总数）；完成即回调并摘除任务。回调错误走后台错误转储（stderr
/// 立即），任务终止。通道已关 → 静默中止。
///
/// io-53.10（多向 fcopy）：原形 LIFO + 首个 Pending 即 `break`，两路
/// 拷贝都在等各自源数据时后入队者恒顶在前面——先入队那路永远轮不到
/// （AB/BA 双向穿过同一对 socket 时 100% 挂死，泵程在可读 fd 上热旋）。
/// oracle 的等价物是 per-源 fd 事件，单趟应把每个可推进的任务都走一步。
pub(crate) fn pump_chan_copies(interp: &mut Interp, mut errors: Option<&mut Vec<String>>) -> usize {
    let mut fired = 0;
    let jobs = std::mem::take(&mut interp.copy_jobs);
    let mut pending: Vec<ChanCopyJob> = Vec::new();
    for mut job in jobs {
        let outcome = run_copy_job(interp, &mut job);
        match outcome {
            CopyStep::Pending => {
                if std::env::var_os("RTCL_53DBG").is_some() {
                    eprintln!("53DBG pump-pending copied={}", job.copied);
                }
                // X13/io-53.3（oracle TclCopyChannel 非阻塞律
                // 2026-12-09）：源现无数据（EAGAIN 面）——job 回队，
                // 让到下一泵程（readable 到达再续）；本趟不再对它顶旋。
                pending.push(job);
            }
            CopyStep::Done(total) => {
                // oracle CopyData 终面（tclIO.c 9676）：FlushChannel 排
                // 目标输出队列。先还原阻塞旗——**阻塞目标**（含 fcopy
                // 期间被强制非阻塞的标准流）此时才能把通道溢出队列真排空
                // （io-53.4：原序先冲 stage 后还原，残留队列无人再泵 =
                // 退出丢 4160 字节）；随后 stage 全量出射 + 队列排空。
                restore_copy_source_blocking(interp, &job);
                restore_copy_target(interp, &job);
                let to_blocking = interp.channels.config(&job.to).map_or(true, |c| c.blocking);
                let _ = flush_out_stage_pre(interp, &job.to);
                if to_blocking {
                    if let Some(mut ch) = interp.channels.get_mut(&job.to) {
                        let _ = chan::drain_out_queue_for_close(&mut *ch);
                    }
                }
                if std::env::var_os("RTCL_53DBG").is_some() {
                    eprintln!(
                        "53DBG pump-done total={} job-from={} job-to={}",
                        total, job.from, job.to
                    );
                }
                fired += 1;
                let invocation = if let Some(errmsg) = &job.error {
                    // oracle CopyData 错误收束面：回调收 (total, errmsg)
                    // 双参（FcopyTestDone 的 `error` 参 = fcopyTestDone 1
                    // 钉形 io-53.5）。
                    handler_script(&job.callback, &[&total.to_string(), errmsg])
                } else {
                    handler_script(&job.callback, &[&total.to_string()])
                };
                // 回调用**非隔离** eval（errorInfo 需累计到完整链），调用
                // 方错误状态手动保存/恢复——等价 eval_isolated 的隔离语义。
                let saved_log = interp.error_state.save_log_state(true, false);
                if let Err(e) = interp.eval(&invocation) {
                    // tclsh 后台错误分发律（Tcl_BackgroundException →
                    // TclReportBackgroundError → bgerror proc 在席则
                    // (msg options) 双参调用，缺 proc = ::tcl::Bgerror
                    // 缺省 stderr 面「bgerror failed to handle...」——
                    // io-53.8 钉形 2026-12-09）。
                    let info = interp
                        .error_state
                        .take_info()
                        .unwrap_or_else(|| e.to_string());
                    let ec = interp
                        .get_var("errorCode")
                        .map(|v| v.as_str().to_string())
                        .unwrap_or_else(|_| "NONE".to_string());
                    let mut dump = info.clone();
                    if !dump.contains("invoked from within") {
                        let _ = write!(dump, "\n    invoked from within\n\"{}\"", invocation);
                    }
                    // options 字典以 **Value 列表** 构造（字符串 format
                    // 的 `{}` 引用在链文本含花括号时破字典——apply/lambda
                    // 的 errorInfo 链即含 `{s} {`；列表值的 as_str 渲染
                    // 自动转义——zlib-9.9 同形钉）。
                    let opts = Value::from_list(&[
                        Value::from_str("-code"),
                        Value::from_int(1),
                        Value::from_str("-level"),
                        Value::from_int(0),
                        Value::from_str("-errorinfo"),
                        Value::from_str(&dump),
                        Value::from_str("-errorcode"),
                        Value::from_str(&ec),
                    ]);
                    let call = vec![
                        Value::from_str("::tcl::Bgerror"),
                        Value::from_str(&e.to_string()),
                        opts,
                    ];
                    if let Err(be) = interp.dispatch_values(&call) {
                        // perf-lint:expect(PERF012, reason = "interactive job-control prompt — once per job event, not a compute loop")
                        eprintln!("{}", be.to_string());
                    }
                    if let Some(sink) = errors.as_deref_mut() {
                        sink.push(e.to_string());
                    }
                }
                interp.error_state.restore_log_state(saved_log.clone());
            }
            CopyStep::Gone => {
                // 通道消失：静默中止，不回调（源已亡无需还原旗）；尚存
                // 的对端仍按 StopCopy 记账还原（B 面目标通道还原律）。
                restore_copy_target(interp, &job);
            }
        }
    }
    // 回调里新注册的 fcopy 已在 interp.copy_jobs；本轮 Pending 任务接
    // 尾——下一趟取尾先服务旧任务（旧任务优先序）。
    interp.copy_jobs.extend(pending);
    fired
}

/// 后台拷贝收束/中止时的源通道阻塞旗还原（[`ChanCopyJob::was_blocking`]
/// 记账对——oracle TclCopyChannel 完成面同律）。
fn restore_copy_source_blocking(interp: &mut Interp, job: &ChanCopyJob) {
    if let Some(mut cfg) = interp.channels.config_mut(&job.from) {
        cfg.copy_watch &= !1;
        if job.was_blocking {
            cfg.blocking = true;
        }
    }
    if job.was_blocking {
        if let Some(mut ch) = interp.channels.get_mut(&job.from) {
            // set_sock_blocking(true) = 还原 BLOCKING（旗语义：enable=
            // BLOCKING）。
            let _ = ch.set_sock_blocking(true);
        }
    }
}

/// 后台拷贝收束/中止时的目标通道还原（B 面写侧对称律记账对——oracle
/// StopCopy：阻塞旗 + 缓冲模式双还原）。
fn restore_copy_target(interp: &mut Interp, job: &ChanCopyJob) {
    if let Some(mut cfg) = interp.channels.config_mut(&job.to) {
        cfg.copy_watch &= !2;
        if job.to_was_blocking {
            cfg.blocking = true;
        }
        cfg.buffering = job.to_buffering;
    }
    if job.to_was_blocking {
        if let Some(mut ch) = interp.channels.get_mut(&job.to) {
            let _ = ch.set_sock_blocking(true);
        }
    }
}

/// 后台拷贝单泵步的步进结果：`Done` = EOF/limit 尽头（回调即发）；
/// `Pending` = 源暂无数据（blocked 未 EOF——job 回队让到下一泵程）；
/// `Gone` = 通道消失（静默中止）。
enum CopyStep {
    Done(i64),
    Pending,
    Gone,
}

/// 推进一个后台拷贝任务到 EOF/-size 尽头。通道缺失返回 Gone（静默
/// 中止）；读/写失败返回 Done(copied) 并终止任务（tclsh：拷贝结束）；
/// 源 blocked 且未 EOF 返回 Pending（io-53.3 非阻塞律——原形阻塞
/// 分块读等满块/EOF，对端等回显 = 互等死锁）。
fn run_copy_job(interp: &mut Interp, job: &mut ChanCopyJob) -> CopyStep {
    if !interp.channels.contains(&job.from) || !interp.channels.contains(&job.to) {
        return CopyStep::Gone;
    }
    let limit = job.size.filter(|s| *s >= 0);
    loop {
        let want = limit
            .map(|s| (s - job.copied).clamp(0, 4096) as usize)
            .unwrap_or(4096);
        if want == 0 {
            return CopyStep::Done(job.copied);
        }
        if job.count_bytes {
            let bytes = {
                let (mut ch, mut cfg) = interp.channels.channel_ctx_mut(&job.from).unwrap();
                chan::channel_read_translated_bytes_cfg(&mut *ch, &mut *cfg, want)
            };
            match bytes {
                Ok(b) if b.is_empty() => {
                    if std::env::var_os("RTCL_53DBG").is_some() {
                        let st = ch_opt(interp, &job.from)
                            .map(|c| (c.eof(), c.input_blocked(), c.channel_type().to_string()));
                        eprintln!("53DBG empty-read state={:?} copied={}", st, job.copied);
                    }
                    return copy_source_pending(interp, job);
                }
                Ok(b) => {
                    let (mut ch, cfg) = interp.channels.channel_ctx_mut(&job.to).unwrap();
                    if let Err(e) = chan::emit_overflowable(&mut *ch, cfg.blocking, &b) {
                        // oracle CopyData writeError 面：错误随回调第二参
                        // 交出（`error writing "<chan>": <text>`）。
                        job.error = Some(copy_err_msg(false, &job.to, &e));
                        if std::env::var_os("RTCL_53DBG").is_some() {
                            eprintln!("53DBG write-err: {}", e);
                        }
                        return CopyStep::Done(job.copied);
                    }
                    job.copied += b.len() as i64;
                }
                // X13/io-53.3（oracle CopyData 律 2026-12-09）：源暂无
                // 数据（CHANNEL_NEED_MORE_DATA 面）≠ 读错误——归空读
                // 裁决（Pending 回队），不得收束拷贝。
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    return copy_source_pending(interp, job)
                }
                Err(e) => {
                    job.error = Some(copy_err_msg(true, &job.from, &e));
                    if std::env::var_os("RTCL_53DBG").is_some() {
                        eprintln!("53DBG read-err: {} kind={:?}", e, e.kind());
                    }
                    return CopyStep::Done(job.copied);
                }
            }
        } else {
            let chunk = {
                let (mut ch, mut cfg) = interp.channels.channel_ctx_mut(&job.from).unwrap();
                chan::channel_read_chars_cfg(&mut *ch, &mut *cfg, want)
            };
            match chunk {
                Ok(c) if c.is_empty() => return copy_source_pending(interp, job),
                Ok(c) => {
                    let src_enc = cfg_opt(interp, &job.from)
                        .map(|x| x.encoding.clone())
                        .unwrap_or_else(|| "utf-8".to_string());
                    {
                        let (mut ch, mut cfg) = interp.channels.channel_ctx_mut(&job.to).unwrap();
                        // binary 目标 + 真实编码源：strict 写判废位在
                        // passthrough 之前落（io-52.23 钉形——同步路径同
                        // 律）；否则写 UTF-8 内部字节（Tcl_WriteObj 形）。
                        let res = if cfg.encoding == "binary" && src_enc != "binary" {
                            if cfg.profile == "strict"
                                && crate::encoding::first_unencodable(&c, "binary").is_some()
                            {
                                job.error = Some(format!(
                                    "error writing \"{}\": invalid or incomplete multibyte or wide character",
                                    job.to
                                ));
                                return CopyStep::Done(job.copied);
                            }
                            chan::channel_write_str_utf8_cfg(&mut *ch, &mut *cfg, &c)
                        } else {
                            chan::channel_write_str_cfg(&mut *ch, &mut *cfg, &c)
                        };
                        if let Err(e) = res {
                            // oracle CopyData writeError 面：回调第二参。
                            job.error = Some(copy_err_msg(false, &job.to, &e));
                            return CopyStep::Done(job.copied);
                        }
                        let _ = ch.flush();
                    }
                    job.copied += c.chars().count() as i64;
                }
                // X13/io-53.3（oracle CopyData 律 2026-12-09）：源暂无
                // 数据（CHANNEL_NEED_MORE_DATA 面）≠ 读错误——归空读
                // 裁决（Pending 回队），不得收束拷贝。
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    return copy_source_pending(interp, job)
                }
                Err(e) => {
                    job.error = Some(copy_err_msg(true, &job.from, &e));
                    return CopyStep::Done(job.copied);
                }
            }
        }
    }
}

/// 空读裁决：源 blocked 且未 EOF = Pending（job 回队）；否则 = EOF
/// 面（Done——回调即发）。
fn copy_source_pending(interp: &Interp, job: &ChanCopyJob) -> CopyStep {
    let blocked = ch_opt(interp, &job.from).is_some_and(|ch| ch.input_blocked());
    let eof = interp.channels.get(&job.from).map_or(true, |ch| ch.eof());
    if blocked && !eof {
        CopyStep::Pending
    } else {
        CopyStep::Done(job.copied)
    }
}

/// `chan truncate channel ?length?` — truncate a seekable channel.
fn chan_truncate(interp: &mut Interp, head: &str, args: &[Value]) -> Result<Value> {
    check! { args.is_empty() || args.len() > 2, wamsg! { "wrong # args: should be \"{head} channel ?length?\"" } }
    let chan_id = args[0].as_str();
    let length = if args.len() == 2 {
        args[1].as_int().unwrap_or(0) as u64
    } else {
        need_chan!(interp, chan_id);
        let mut ch = interp.channels.get_mut(chan_id).unwrap();
        ch.tell().unwrap_or(0)
    };
    need_chan!(interp, chan_id);
    let (writable, set_res) = {
        let mut ch = interp.channels.get_mut(chan_id).unwrap();
        if ch.is_writable() {
            (true, Some(ch.set_length(length)))
        } else {
            (false, None)
        }
    };
    check! { !writable, not_opened(interp, chan_id, false) }
    set_res.unwrap().map_err(io_err)?;
    Ok(Value::empty())
}

/// `chan pop channel ?direction?` — remove the topmost transform.
///
/// 层序：脚本变换（chan push，命令层拦截）在上，原生 zlib 变换
/// （zlib push，通道表内包装）在下——pop 先摘脚本层、再解包包装层
/// （一层一 pop；oracle：pop 对未 flush 的变换数据隐式定稿，返回空
/// 串）。未知通道报 can not find（pushchan 批钉形）；无变换通道是
/// 成功无操作（oracle 同形）。
fn chan_pop(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    check! { args.is_empty() || args.len() > 2, Error::wrong_args_msg( "wrong # args: should be \"chan pop channel ?direction?\"".to_string(), ) }
    let chan_id = args[0].as_str();
    need_chan!(interp, chan_id);
    if interp.transforms.contains_key(chan_id) {
        // Tcl_UnstackChannel: flush the top channel's output buffers through
        // the transform being removed, then close the transform driver
        // (drain/flush/finalize), discarding its input queue.
        let t0 = interp.transforms.get(chan_id).cloned().unwrap();
        if t0.writable && !t0.write_buf.is_empty() {
            transform_flush_pending_write(interp, chan_id)?;
        }
        let t = interp
            .transforms
            .remove(chan_id)
            .unwrap_or_else(|| t0.clone());
        let close_res = transform_close_methods(interp, chan_id, &t, true);
        // Removing a transform layer drops the data buffered through it
        // (Tcl's transform queue); a reflected base channel re-arms its
        // watch interest so a pending readable interest can trigger again.
        refl_call! { interp, chan_id, |r| r.read_buf.clear() }
        if interp.reflected.contains_key(chan_id) {
            let h = interp.channels.handlers_of(chan_id);
            let mut mask = 0u8;
            mask |= u8::from(!h.read.is_empty());
            mask |= u8::from(!h.write.is_empty()) << 1;
            let watch = interp.reflected.get(chan_id).map(|i| {
                (
                    i.prefix.clone(),
                    i.handle.clone(),
                    i.has("watch"),
                    i.watch_mask,
                )
            });
            if let Some((prefix, handle, has_watch, old_mask)) = watch {
                if has_watch && old_mask != 0 {
                    if let Some(info) = interp.reflected.get_mut(chan_id) {
                        info.watch_mask = mask;
                    }
                    reflected_watch_invoke(interp, &prefix, &handle, &reflected_mask_string(mask));
                }
            }
        }
        return match close_res {
            Ok(()) => Ok(Value::empty()),
            // Tcl_UnstackChannel surfaces a finalize error as the command's
            // normal result (without raising TCL_ERROR).
            Err(e) => Ok(Value::from_str(&e.message_text())),
        };
    }
    // 原生 zlib 变换：解包一层（定稿输出写回内层）。解包前排空输出
    // stage（A 面阶段机：包装通道的写滞留 stage——pop 丢 stage 即丢
    // 已写数据，pushchan_push stack-double / pushchan_read
    // trailing-streams 钉形 2026-12-10）。非包装通道原位不动（无操
    // 作成功面）。X13 守卫形（RefMut 解引用）。
    flush_out_stage_pre(interp, chan_id)?;
    let inner = ch_mut_opt(interp, chan_id).and_then(|mut ch| ch.unwrap_transform());
    if let Some(inner) = inner {
        interp.channels.install_transformed(chan_id, inner);
    }
    Ok(Value::empty())
}

/// 向 reflected handler 拉取一块（最多 `ask` 字节），溢出报
/// `read delivered more than requested`（EC NONE）。
/// reflected 源拷贝的拉取缝（chan copy 用）：按表项信息拉取；处理器
/// 读中通道被 close（表项消失）→ EINVAL 错面（iocmd-21.22 同律）。
fn reflected_pull_chunk_ref(interp: &mut Interp, chan_id: &str, ask: usize) -> Result<String> {
    let Some(info) = interp.reflected.get(chan_id).cloned() else {
        bail! { interp, ec::POSIX_EINVAL_INVALID_ARGUMENT, Io, "error reading \"{}\": invalid argument", chan_id }
    };
    let chunk = reflected_pull_chunk(interp, &info, ask)?;
    bail_if! { !interp.reflected.contains_key(chan_id), interp, ec::POSIX_EINVAL_INVALID_ARGUMENT, Io, "error reading \"{}\": invalid argument", chan_id }
    Ok(chunk)
}

fn reflected_pull_chunk(
    interp: &mut Interp,
    info: &ReflectedChannel,
    ask: usize,
) -> Result<String> {
    let ask_s = ask.to_string();
    let data = invoke_handler(interp, &info.prefix, &["read", &info.handle, &ask_s])?;
    let s = data.as_str().to_string();
    bail_if! { s.len() > ask, interp, ec::NONE, Io, "{}", "read delivered more than requested" }
    Ok(s)
}

/// Read from a reflected channel through its handler (buffered residual
/// continuation). `Ok(None)` means the channel is not reflected.
fn reflected_read(
    interp: &mut Interp,
    chan_id: &str,
    count: Option<i64>,
) -> Result<Option<String>> {
    let info = match interp.reflected.get(chan_id) {
        Some(i) => i.clone(),
        None => return Ok(None),
    };
    check! { !info.readable(), not_opened(interp, chan_id, true) }
    let buf_size = cfg_buffer_size(interp, chan_id);
    if let Some(n) = count {
        let want = n.max(0) as usize;
        ok_if! { want == 0, Some(String::new()) }
        loop {
            // iocmd-21.22（oracle 钉形）：处理器在读中 close 通道 →
            // 表项消失 → EINVAL 写错误面（error reading "rcX": …）。
            bail_if! { !interp.reflected.contains_key(chan_id), interp, ec::POSIX_EINVAL_INVALID_ARGUMENT, Io, "error reading \"{}\": invalid argument", chan_id }
            let have = refl(interp, chan_id).map(|r| r.read_buf.len()).unwrap_or(0);
            break_if! { have >= want }
            let chunk = match reflected_pull_chunk(interp, &info, buf_size) {
                Ok(c) => c,
                Err(e) => {
                    // iocmd-23.10（oracle 钉形）：EAGAIN 信号 = 本轮无数据
                    // 非 EOF——交出现有缓冲，不置 EOF、不报错。
                    break_if! { handler_errno_signal(&e).is_some() }
                    return Err(e);
                }
            };
            if chunk.is_empty() {
                reflected_set_eof(interp, chan_id, true);
                break;
            }
            reflected_push_read(interp, chan_id, &chunk);
        }
        let out = refl_mut(interp, chan_id)
            .map(|r| take_chars(&mut r.read_buf, want))
            .unwrap_or_default();
        return Ok(Some(out));
    }

    // read channel (read all until EOF)
    loop {
        bail_if! { !interp.reflected.contains_key(chan_id), interp, ec::POSIX_EINVAL_INVALID_ARGUMENT, Io, "error reading \"{}\": invalid argument", chan_id }
        let chunk = match reflected_pull_chunk(interp, &info, buf_size) {
            Ok(c) => c,
            Err(e) => {
                break_if! { handler_errno_signal(&e).is_some() }
                return Err(e);
            }
        };
        if chunk.is_empty() {
            reflected_set_eof(interp, chan_id, true);
            break;
        }
        reflected_push_read(interp, chan_id, &chunk);
    }
    let out = refl_mut(interp, chan_id)
        .map(|r| std::mem::take(&mut r.read_buf))
        .unwrap_or_default();
    Ok(Some(out))
}

/// Line-oriented `gets` on a reflected channel (buffered, multi-chunk pull
/// until `\n` or EOF, preserving residual bytes for subsequent reads).
fn reflected_gets(interp: &mut Interp, chan_id: &str) -> Result<Option<Option<String>>> {
    let info = match interp.reflected.get(chan_id) {
        Some(i) => i.clone(),
        None => return Ok(None),
    };
    check! { !info.readable(), not_opened(interp, chan_id, true) }
    let buf_size = cfg_buffer_size(interp, chan_id);
    loop {
        if let Some(r) = interp.reflected.get_mut(chan_id) {
            if let Some(line) = take_line(&mut r.read_buf) {
                return Ok(Some(Some(line)));
            }
        }
        // iocmd-21.23/24（oracle 钉形）：处理器在读中 close 通道 →
        // gets 无行面（单参形 = 空串、双参形 = -1——oracle 实测双参 -1）。
        ok_if! { !interp.reflected.contains_key(chan_id), Some(None) }
        let chunk = match reflected_pull_chunk(interp, &info, buf_size) {
            Ok(c) => c,
            Err(e) => {
                // EAGAIN：无行可装配 = -1 面（gets 无数据，非 EOF）。
                ok_if! { handler_errno_signal(&e).is_some(), Some(None) }
                return Err(e);
            }
        };
        if chunk.is_empty() {
            if let Some(r) = interp.reflected.get_mut(chan_id) {
                r.at_eof = true;
                ok_if! { r.read_buf.is_empty(), Some(None) }
                let line = std::mem::take(&mut r.read_buf);
                return Ok(Some(Some(line)));
            }
            return Ok(Some(None));
        }
        reflected_push_read(interp, chan_id, &chunk);
        // 非阻塞面（[10dc6daa37]，io-33.11/12/13）：本次 handler 数据
        // 仍无行界 → gets = **空串**（数据 HOLD 到下次；oracle 逐次
        // 返回 {}，行在后续 chunk 补上行界时交出）。阻塞面继续读到行界。
        let blocking = interp.channels.config(chan_id).map_or(true, |c| c.blocking);
        if !blocking {
            let no_nl = refl(interp, chan_id).is_some_and(|r| !r.read_buf.contains('\n'));
            ok_if! { no_nl, Some(Some(String::new())) }
        }
    }
}

/// Invoke a transform method whose result/errors are deliberately ignored
/// (`clear`): C InvokeTclMethod with resultObjPtr==NULL still saves and
/// restores the interpreter state around the call.
fn transform_invoke_ignored(interp: &mut Interp, prefix: &[String], args: &[&str]) {
    eval_ignored(interp, prefix, args);
}

/// TransformClear: call `clear` (errors/result ignored) and drop buffered
/// transformed input.  If the handler replaced the transform, leave the new
/// transform's state alone.
fn transform_clear_state(interp: &mut Interp, chan_id: &str) {
    let Some(t) = interp.transforms.get(chan_id).cloned() else {
        return;
    };
    if !t.has("clear") {
        return;
    }
    transform_invoke_ignored(interp, &t.prefix, &["clear", &t.handle]);
    let same = trans(interp, chan_id).is_some_and(|c| c.handle == t.handle);
    if same {
        if let Some(c) = interp.transforms.get_mut(chan_id) {
            c.read_buf.clear();
            c.eof_pending = false;
            c.eof_raised = false;
            c.read_is_drained = false;
        }
    }
}

/// Raw single-chunk read from the channel underneath the transform.
fn transform_raw_read(interp: &mut Interp, chan_id: &str, chunk: usize) -> Result<String> {
    ok_if! { chunk == 0, String::new() }
    if interp.reflected.contains_key(chan_id) {
        let info = interp.reflected.get(chan_id).cloned().unwrap();
        check! { !info.readable(), not_opened(interp, chan_id, true) }
        let s = reflected_pull_chunk(interp, &info, chunk)?;
        if let Some(r) = interp.reflected.get_mut(chan_id) {
            if s.is_empty() {
                r.at_eof = true;
            } else {
                r.at_eof = false;
            }
        }
        return Ok(s);
    }
    need_chan!(interp, chan_id);
    let res = {
        let Some((mut ch, mut cfg)) = interp.channels.channel_ctx_mut(chan_id) else {
            return Err(chan_not_found(interp, chan_id));
        };
        chan::channel_read_chars_cfg(&mut *ch, &mut *cfg, chunk)
    };
    res.map_err(|e| read_io_err(interp, chan_id, &e))
}

/// Write transform output to the underlying channel, bypassing the
/// transform itself (Tcl_WriteRaw on the parent channel).
fn transform_write_to_base(interp: &mut Interp, chan_id: &str, data: &str) -> Result<()> {
    ok_if! { data.is_empty(), () }
    if interp.reflected.contains_key(chan_id) {
        let _ = reflected_write(interp, chan_id, data, false)?;
        return Ok(());
    }
    let wr: std::io::Result<()> = {
        if let Some(mut ch) = interp.channels.get_mut(chan_id) {
            let mut n = 0usize;
            let bytes = data.as_bytes();
            let mut res = Ok(());
            while n < bytes.len() {
                match ch.write_bytes(&bytes[n..]) {
                    Ok(0) => {
                        res = Err(std::io::Error::new(
                            std::io::ErrorKind::WriteZero,
                            "write failed",
                        ));
                        break;
                    }
                    Ok(k) => n += k,
                    Err(e) => {
                        res = Err(e);
                        break;
                    }
                }
            }
            res
        } else {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "channel not found",
            ))
        }
    };
    wr.map_err(|e| flush_io_err(interp, chan_id, &e))
}

/// Flush buffered pre-transform output through the transform's `write`
/// method (Tcl FlushChannel -> ReflectOutput).  The result returned by the
/// handler is written to the parent channel when `write_parent` is true and
/// ignored otherwise (seek/flush discard path).
fn transform_flush_pending_write(interp: &mut Interp, chan_id: &str) -> Result<()> {
    let_some_or!(t0 = interp.transforms.get(chan_id).cloned(), Ok(()););
    let data = t0.write_buf.clone();
    ok_if! { data.is_empty(), () }
    // ReflectOutput: discard input-side transformed bytes before writing.
    if t0.has("clear") {
        transform_clear_state(interp, chan_id);
    }
    let_some_or!(t = interp.transforms.get(chan_id).cloned(), Ok(()););
    let out = invoke_handler(interp, &t.prefix, &["write", &t.handle, &data])?;
    let same = trans(interp, chan_id).is_some_and(|c| c.handle == t.handle);
    if same {
        if let Some(c) = interp.transforms.get_mut(chan_id) {
            if c.write_buf.starts_with(&data) {
                c.write_buf.drain(..data.len());
            } else if c.write_buf == data {
                c.write_buf.clear();
            }
        }
    }
    let out_s = out.as_str();
    if !out_s.is_empty() {
        transform_write_to_base(interp, chan_id, out_s)?;
    }
    Ok(())
}

/// Buffer output for a transform channel (`puts`).  Mirrors the top
/// channel's output buffer; flushing happens on buffer-full / explicit
/// flush / close / seek.  Returns false when there is no transform.
pub(crate) fn transform_buffer_write(
    interp: &mut Interp,
    chan_id: &str,
    text: &str,
) -> Result<bool> {
    let_some_or!(t = interp.transforms.get(chan_id).cloned(), Ok(false););
    check! { !t.writable, not_opened(interp, chan_id, false) }
    let (buffering, buffer_size) = {
        if let Some(cfg) = interp.channels.config(chan_id) {
            (cfg.buffering, cfg.buffer_size.max(1))
        } else {
            (chan::Buffering::Full, 4096)
        }
    };
    let len = {
        let_some_or!(c = interp.transforms.get_mut(chan_id), Ok(false););
        c.write_buf.push_str(text);
        c.write_buf.len()
    };
    let should_flush = match buffering {
        chan::Buffering::None => true,
        chan::Buffering::Line => text.contains('\n') || len >= buffer_size,
        chan::Buffering::Full => len >= buffer_size,
    };
    if should_flush {
        transform_flush_pending_write(interp, chan_id)?;
    }
    Ok(true)
}

/// Invoke a transform's `flush` method.  When `write_parent` is true its
/// return value is written to the parent channel (close); otherwise the
/// value is discarded (seek).
fn transform_flush_method(
    interp: &mut Interp,
    chan_id: &str,
    t: &ChannelTransform,
    write_parent: bool,
) -> Result<()> {
    ok_if! { !t.has("flush"), () }
    let res = invoke_handler(interp, &t.prefix, &["flush", &t.handle])?;
    if write_parent {
        let out = res.as_str();
        if !out.is_empty() {
            transform_write_to_base(interp, chan_id, out)?;
        }
    }
    Ok(())
}

/// TransformClose method sequence: drain (if not drained), flush, finalize.
/// Errors follow tclIORTrans ReflectClose: a drain/flush failure skips the
/// remaining methods.
fn transform_close_methods(
    interp: &mut Interp,
    chan_id: &str,
    t: &ChannelTransform,
    flush_parent: bool,
) -> Result<()> {
    if t.has("drain") && !t.read_is_drained {
        let res = invoke_handler(interp, &t.prefix, &["drain", &t.handle])?;
        let _ = res;
        // mark drained on current transform if still present
        if let Some(c) = interp.transforms.get_mut(chan_id) {
            if c.handle == t.handle {
                c.read_is_drained = true;
            }
        }
    }
    transform_flush_method(interp, chan_id, t, flush_parent)?;
    if t.has("finalize") {
        let _ = invoke_handler(interp, &t.prefix, &["finalize", &t.handle])?;
    }
    Ok(())
}

fn transform_same(interp: &Interp, chan_id: &str, handle: &str) -> bool {
    trans(interp, chan_id).is_some_and(|c| c.handle == handle)
}

fn transform_drain_on_eof(
    interp: &mut Interp,
    chan_id: &str,
    t: &ChannelTransform,
) -> Result<bool> {
    ok_if! { !t.has("drain"), false }
    let drain_res = invoke_handler(interp, &t.prefix, &["drain", &t.handle])?;
    if transform_same(interp, chan_id, &t.handle) {
        if let Some(c) = interp.transforms.get_mut(chan_id) {
            c.read_buf.push_str(drain_res.as_str());
            c.read_is_drained = true;
        }
        ok_if! { !drain_res.as_str().is_empty(), true }
    }
    Ok(false)
}

fn transform_invoke_read(
    interp: &mut Interp,
    chan_id: &str,
    t: &ChannelTransform,
    raw: &str,
) -> Result<Option<String>> {
    let res = invoke_handler(interp, &t.prefix, &["read", &t.handle, raw])?;
    Ok(transform_same(interp, chan_id, &t.handle).then(|| res.as_str().to_string()))
}

/// Transform `read channel ?count?`.  Implements the tclIORTrans
/// ReflectInput result-buffer/drain/limit? loop at the command layer.
pub(crate) fn transform_read_data(
    interp: &mut Interp,
    chan_id: &str,
    count: Option<usize>,
) -> Result<String> {
    let_some_or!(t0 = interp.transforms.get(chan_id).cloned(), Ok(String::new()););
    check! { !t0.readable, not_opened(interp, chan_id, true) }
    ok_if! { t0.eof_raised, String::new() }
    if let Some(c) = interp.transforms.get_mut(chan_id) {
        c.read_is_drained = false;
    }
    let mut out = String::new();
    let mut hit_raw_eof = false;
    loop {
        let want_rem = match count {
            Some(n) => n.saturating_sub(out.chars().count()),
            None => usize::MAX,
        };
        break_if! { want_rem == 0 }
        let taken = {
            let_some_break!(c = interp.transforms.get_mut(chan_id));
            let want = if want_rem == usize::MAX {
                usize::MAX
            } else {
                want_rem
            };
            take_chars(&mut c.read_buf, want)
        };
        out.push_str(&taken);
        if let Some(n) = count {
            break_if! { out.chars().count() >= n }
        }
        if hit_raw_eof {
            if let Some(c) = interp.transforms.get_mut(chan_id) {
                c.eof_raised = true;
                c.eof_pending = false;
            }
            break;
        }
        let_some_break!(t = interp.transforms.get(chan_id).cloned());
        break_if! { t.eof_raised }
        let mut chunk = cfg_buffer_size(interp, chan_id);
        if t.has("limit?") {
            let v = invoke_handler(interp, &t.prefix, &["limit?", &t.handle])?;
            let max = match v.as_int() {
                Some(n) => n,
                None => {
                    bail! { interp, ec::TCL_VALUE_NUMBER, Generic, "expected integer but got \"{}\"", v.as_str() }
                }
            };
            break_if! { max == 0 }
            if max > 0 {
                chunk = chunk.min(max as usize);
            }
        }
        let raw = transform_raw_read(interp, chan_id, chunk)?;
        if raw.is_empty() {
            hit_raw_eof = true;
            let_some_break!(t = interp.transforms.get(chan_id).cloned());
            continue_if! { transform_drain_on_eof(interp, chan_id, &t)? }
            if let Some(c) = interp.transforms.get_mut(chan_id) {
                c.eof_raised = true;
                c.eof_pending = false;
            }
            break;
        }
        let_some_break!(t = interp.transforms.get(chan_id).cloned());
        let Some(res) = transform_invoke_read(interp, chan_id, &t, &raw)? else {
            // Transform was popped/replaced while its read handler ran:
            // discard the dead transform's result and keep reading through
            // the new top transform.
            continue;
        };
        trans_call! { interp, chan_id, |c| c.read_buf.push_str(&res) }
    }
    Ok(out)
}

/// Transform `gets channel`: assemble one line from the transformed input.
pub(crate) fn transform_gets_line(interp: &mut Interp, chan_id: &str) -> Result<Option<String>> {
    let_some_or!(t0 = interp.transforms.get(chan_id).cloned(), Ok(None););
    check! { !t0.readable, not_opened(interp, chan_id, true) }
    loop {
        if let Some(c) = interp.transforms.get_mut(chan_id) {
            if let Some(line) = take_line(&mut c.read_buf) {
                return Ok(Some(line));
            }
        }
        let_some_or!(t = interp.transforms.get(chan_id).cloned(), Ok(Some(String::new())););
        if t.eof_raised || t.eof_pending {
            let line = trans_mut(interp, chan_id)
                .map(|c| std::mem::take(&mut c.read_buf))
                .unwrap_or_default();
            if let Some(c) = interp.transforms.get_mut(chan_id) {
                c.eof_raised = true;
            }
            ok_if! { line.is_empty(), None }
            return Ok(Some(line));
        }
        let chunk = cfg_buffer_size(interp, chan_id);
        let raw = transform_raw_read(interp, chan_id, chunk)?;
        if raw.is_empty() {
            let_some_or!(t = interp.transforms.get(chan_id).cloned(), Ok(Some(String::new())););
            continue_if! { transform_drain_on_eof(interp, chan_id, &t)? }
            let line = trans_mut(interp, chan_id)
                .map(|c| {
                    c.eof_raised = true;
                    c.eof_pending = false;
                    std::mem::take(&mut c.read_buf)
                })
                .unwrap_or_default();
            ok_if! { line.is_empty(), None }
            return Ok(Some(line));
        }
        let_some_or!(t = interp.transforms.get(chan_id).cloned(), Ok(Some(String::new())););
        let_some_or!(res = transform_invoke_read(interp, chan_id, &t, &raw)?, Ok(None););
        trans_call! { interp, chan_id, |c| c.read_buf.push_str(&res) }
    }
}

/// Transform seek prelude: discard input queue (clear) and flush write
/// buffer with the handler's `flush` result discarded.
pub(crate) fn transform_seek_prelude(interp: &mut Interp, chan_id: &str) -> Result<()> {
    let_some_or!(t = interp.transforms.get(chan_id).cloned(), Ok(()););
    ok_if! { !t.has("clear") && !t.has("flush"), () }
    if t.has("clear") {
        transform_clear_state(interp, chan_id);
    }
    if let Some(t) = interp.transforms.get(chan_id).cloned() {
        transform_flush_method(interp, chan_id, &t, false)?;
    }
    Ok(())
}

/// Flush buffered write data of a reflected channel through its `write` handler.
pub(crate) fn reflected_flush_write(interp: &mut Interp, chan_id: &str) -> Result<()> {
    let_some_or!(info = interp.reflected.get(chan_id).cloned(), Ok(()););
    check! { !info.writable(), not_opened(interp, chan_id, false) }
    let mut data = refl_mut(interp, chan_id)
        .map(|r| std::mem::take(&mut r.write_buf))
        .unwrap_or_default();
    ok_if! { data.is_empty(), () }
    // tclIORChan.c ReflectOutput 面经 I/O core 的分块律（iocmd-24.2/24.3/
    // 24.15 钉形）：
    // * 部分写（written < 给出量）→ 余量**重调**（write rc* arfsnarf）；
    // * 0 写 → {write wrote nothing} 错；
    // * 超量 → {write wrote more than requested} 错；
    // * handler EAGAIN → 数据**留存** + watch(write)（writable 兴趣）；
    // * handler -1（EINVAL）→ 数据留存、静默（无 watch——24.3 res 面）。
    loop {
        let ret = match invoke_handler(interp, &info.prefix, &["write", &info.handle, &data]) {
            Ok(v) => v,
            Err(e) => {
                if handler_errno_signal(&e) == Some(11) {
                    // EAGAIN：数据留存 + writable 兴趣回灌（24.15 的
                    // {watch rc* write} 面）。
                    if let Some(r) = interp.reflected.get_mut(chan_id) {
                        r.write_buf = data;
                        r.write_watch_armed = true;
                    }
                    reflected_write_pending_watch(interp, chan_id);
                    return Ok(());
                }
                // EINVAL（-1）：数据**消费**、静默（24.3 的 res 面——
                // close 不再重调 write；retention 无钉形，取钉形律）。
                ok_if! { handler_errno_signal(&e).is_some(), () }
                return Err(e);
            }
        };
        let raw = ret.as_str();
        let written: i64 = match raw.parse() {
            Ok(n) => n,
            Err(_) => {
                bail! { interp, ec::TCL_VALUE_NUMBER, Generic, "expected integer but got \"{}\"", raw }
            }
        };
        if written < 0 {
            // EINVAL 面（24.3 钉形）：负写数 = 静默消费（无错误、close
            // 不再重调——res 单 write 面）。
            return Ok(());
        }
        bail_if! { written == 0 && !data.is_empty(), interp, ec::NONE, Io, "{}", "write wrote nothing" }
        // write_buf 持有编码后字节的 Latin-1 映射串（字节 ↔ 字符恒等）；
        // handler 返回的 written 是 **Tcl 字符数**（= C 侧 ByteArray 字节
        // 数）——比较与余量 drain 都按字符计。Rust `data.len()` 是 UTF-8
        // 字节数（>0x7F 字符占 2 字节），按它比较/drain 会越字符界
        // （is_char_boundary panic，2026-12-14 tcl8 utf-8 反射写实证）。
        let data_bytes = data.chars().count();
        bail_if! { data_bytes < written as usize, interp, ec::NONE, Io, "{}", "write wrote more than requested" }
        if (written as usize) < data_bytes {
            // 部分写：余量重调（24.2 的 arfsnarf 面）。
            data.drain(..written as usize);
            continue;
        }
        break;
    }
    // 全量排空后撤 writable 兴趣（若有挂起标记——watch 回还原 interest）。
    reflected_write_drained_watch(interp, chan_id);
    Ok(())
}

/// EAGAIN 后的 writable 兴趣回灌（tclIORChan UpdateInterest：
/// pending output → writable；与 fileevent 兴趣合并——watch(mask|write)）。
fn reflected_write_pending_watch(interp: &mut Interp, chan_id: &str) {
    reflected_watch_mask(interp, chan_id, handlers_mask(interp, chan_id) | 2);
}

/// 写缓冲全量排空后的兴趣还原——**仅当 EAGAIN 曾置挂起标记**（interest
/// 未变不回灌——24.1/24.2/24.14 无 watch 面 + 30.4 unchanged-interest
/// 钉形）。标记存 ReflectedChannel.write_watch_armed。
fn reflected_write_drained_watch(interp: &mut Interp, chan_id: &str) {
    let armed = refl(interp, chan_id).is_some_and(|i| i.write_watch_armed);
    if !armed {
        return;
    }
    refl_set! { interp, chan_id, |r| write_watch_armed = false }
    reflected_watch_mask(interp, chan_id, handlers_mask(interp, chan_id));
}

/// Write to a reflected channel through its handler (buffered according to
/// `-buffering`: full/line/none). `Ok(false)` means the channel is not
/// reflected (plain write should proceed).
pub(crate) fn reflected_write(
    interp: &mut Interp,
    chan_id: &str,
    data: &str,
    utf8_passthrough: bool,
) -> Result<bool> {
    let_some_or!(info = interp.reflected.get(chan_id).cloned(), Ok(false););
    check! { !info.writable(), not_opened(interp, chan_id, false) }
    // 编码出字 = I/O 核同一判废单源（channel::encode_output_chunk ←
    // first_unencodable/encode_cont_prof）：strict profile 判废字符处
    // EILSEQ（已编码前缀留存 write_buf——oracle 写后回读面），编码后
    // **字节**按 Latin-1 映射入 write_buf（tclIORChan.c 的 write 方法
    // 收到 ByteArray——`[string length $d]` = 字节数；Latin-1 单字节
    // 字符恒在 char boundary，24.2 部分写 drain 不越界）。
    let has_cfg = interp.channels.config_mut(chan_id).is_some();
    check! { !has_cfg, not_opened(interp, chan_id, false) }
    let (encoded, cut) = {
        let Some(mut cfg) = interp.channels.config_mut(chan_id) else {
            unreachable!("checked above")
        };
        chan::encode_output_chunk(&mut cfg, data, utf8_passthrough)
    };
    let (buffering, buf_size) = cfg_opt(interp, chan_id)
        .map(|c| (c.buffering, c.buffer_size.max(1)))
        .unwrap_or((chan::Buffering::Full, 4096));
    let mut eilseq: Option<std::io::Error> = None;
    let should_flush = {
        let r = interp.reflected.get_mut(chan_id).unwrap();
        // Latin-1 字节 → 单字节字符串（rtcl 字节串表示恒等形）。
        r.write_buf
            .push_str(&encoded.iter().map(|&b| b as char).collect::<String>());
        if let Some(e) = cut {
            eilseq = Some(e);
            false
        } else {
            match buffering {
                chan::Buffering::None => true,
                chan::Buffering::Line => {
                    r.write_buf.contains('\n') || r.write_buf.len() >= buf_size
                }
                chan::Buffering::Full => r.write_buf.len() >= buf_size,
            }
        }
    };
    if let Some(e) = eilseq {
        // strict 判废 = POSIX EILSEQ 载荷（文案 = puts 同形 `error
        // writing "<handle>": ...`；errorcode 单源 posix_error）。
        return Err(posix! { interp, &e, "error writing \"{}\"", chan_id });
    }
    if should_flush {
        reflected_flush_write(interp, chan_id)?;
    }
    Ok(true)
}

/// Close out reflected/transform state for `close channel`; returns true
/// when the channel was a reflected one (its handler has been finalized).
pub(crate) fn close_reflected(interp: &mut Interp, chan_id: &str) -> Result<bool> {
    if interp.reflected.contains_key(chan_id) {
        // iocmd-30.4（oracle 钉形）：close 的兴趣注销**逐向、变化沿**——
        // read 位先撤（掩码变 → watch(余掩码)），write 位再撤（掩码变 →
        // watch("")）；位未在席 = 掩码不变 = 不调（reflected_watch.tcl 的
        // 单 watch 钉形：仅 read 在席时撤 read 即到零，write 撤无变化沿）。
        {
            let mut m = handlers_mask(interp, chan_id);
            if m != 0 {
                if let Some(info) = interp.reflected.get(chan_id) {
                    if info.methods.iter().any(|mm| mm == "watch") {
                        let prefix = info.prefix.clone();
                        let handle = info.handle.clone();
                        if m & 1 != 0 {
                            m &= !1;
                            reflected_watch_invoke(
                                interp,
                                &prefix,
                                &handle,
                                &reflected_mask_string(m),
                            );
                        }
                        if m & 2 != 0 {
                            m &= !2;
                            reflected_watch_invoke(
                                interp,
                                &prefix,
                                &handle,
                                &reflected_mask_string(m),
                            );
                        }
                    }
                }
            }
            interp.channels.handlers_entry_mut(chan_id).clear();
        }
        // 先刷写缓冲（仅当有待刷数据时——read-only 通道 write_buf 恒空）。
        let has_pending = refl(interp, chan_id).is_some_and(|r| !r.write_buf.is_empty());
        let flush_res = if has_pending {
            reflected_flush_write(interp, chan_id)
        } else {
            Ok(())
        };
        let info = interp.reflected.remove(chan_id).unwrap();
        // close 撤 interest 的 watch 面已由上方逐向变化沿承载
        //（iocmd-30.4 + reflected_watch 钉形——此处不再重复调用）。
        if info.has("finalize") {
            let fin_res = invoke_handler(interp, &info.prefix, &["finalize", &info.handle]);
            flush_res?;
            fin_res?;
        } else {
            flush_res?;
        }
        interp.transforms.remove(chan_id);
        return Ok(true);
    }
    if interp.transforms.contains_key(chan_id) {
        // Flush the top channel output buffer through the transform, then
        // unstack/close the transform driver.  Errors propagate from close
        // (after the channel has been removed, which cmd_close guarantees).
        let mut pending_err = None;
        if let Some(t0) = interp.transforms.get(chan_id).cloned() {
            if t0.writable && !t0.write_buf.is_empty() {
                if let Err(e) = transform_flush_pending_write(interp, chan_id) {
                    pending_err = Some(e);
                }
            }
        }
        let t = interp.transforms.remove(chan_id);
        let close_res = match t {
            Some(t) => transform_close_methods(interp, chan_id, &t, true),
            None => Ok(()),
        };
        if let Some(e) = pending_err {
            return Err(e);
        }
        close_res?;
        return Ok(false);
    }
    Ok(false)
}

// ---------- pid ----------

pub fn cmd_pid(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() == 1 {
        // pid — return current process ID
        Ok(Value::from_int(std::process::id() as i64))
    } else if args.len() == 2 {
        // pid channel — return PID(s) of pipe channel as a list
        let chan_id = args[1].as_str();
        let ch = ch_mut_opt(interp, chan_id)
            .ok_or_else(|| io_err_str(format!("can not find channel named \"{}\"", chan_id)))?;
        let pids = ch.pids();
        if pids.is_empty() {
            Ok(Value::empty())
        } else {
            let pid_strs: Vec<Value> = pids.iter().map(|p| Value::from_int(*p as i64)).collect();
            Ok(Value::from_list(&pid_strs))
        }
    } else {
        Err(usage_err! { "pid", 1, args.len(), crate::interp::registry::usage("pid") })
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// Tests
// ═══════════════════════════════════════════════════════════════════════════════

#[cfg(all(test, feature = "io"))]
mod tests {
    use crate::interp::commands::io::fixture_tests;
    use crate::interp::Interp;

    const CASES: &str = include_str!("data/chan_cases.txt");
    fixture_tests!(
        CASES,
        test_pid_stdout_returns_empty => "pid_stdout",
        test_pid_stdin_returns_empty => "pid_stdin",
        test_pid_nonexistent_channel => "pid_nonexistent",
        test_pid_too_many_args => "pid_too_many_args",
        test_fconfigure_query_all => "fconfigure_query_all",
        test_fconfigure_query_single => "fconfigure_query_single",
        test_fconfigure_set_buffering => "fconfigure_set_buffering",
        test_fconfigure_set_translation => "fconfigure_set_translation",
        test_fconfigure_set_encoding => "fconfigure_set_encoding",
        test_fconfigure_set_blocking => "fconfigure_set_blocking",
        test_fconfigure_bad_option => "fconfigure_bad_option",
        test_fconfigure_bad_channel => "fconfigure_bad_channel",
        test_fconfigure_bad_buffering => "fconfigure_bad_buffering",
        test_flush_stdout => "flush_stdout",
        test_open_read_close => "open_read_close",
        test_open_write_close => "open_write_close",
        test_eof_on_file => "eof_on_file",
        test_seek_tell => "seek_tell",
    );

    #[test]
    fn test_pid_no_args_returns_current() {
        let pid: u32 = Interp::new().eval("pid").unwrap().as_str().parse().unwrap();
        assert_eq!(pid, std::process::id());
    }
}
