//! Channel abstraction for Tcl I/O.
#![cfg_attr(not(feature = "io"), allow(dead_code))]
//!
//! Modelled after Wasmtime's `wasi-common::pipe` design — channels use
//! `Arc<Mutex<T>>` for shared ownership so that embedders can inject virtual
//! stdin / capture stdout without owning the interpreter.
//!
//! Channel types:
//! - **OsStdin / OsStdout / OsStderr** — delegates to `std::io::{stdin,stdout,stderr}`
//! - **FileChannel** — an open `std::fs::File` with `BufReader` for read modes
//! - **PipeChannel** — wraps a `std::process::Child`
//! - **MemoryInputPipe** — readable from an `Arc<Mutex<Cursor<Vec<u8>>>>` buffer
//! - **MemoryOutputPipe** — writable to an `Arc<Mutex<Vec<u8>>>` buffer with capacity
//! - **SinkChannel** — discards all writes (like `/dev/null`)

use crate::interp::varmap::FxHashedMap as HashMap;
use std::cell::{Ref, RefCell, RefMut};
use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Cursor, Read, Seek, Write};
#[cfg(unix)]
use std::os::unix::io::AsRawFd;
#[cfg(all(unix, feature = "net"))]
use std::os::unix::io::FromRawFd;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

/// A unique channel identifier (e.g. "file3", "stdin").
pub type ChannelId = String;

fn perm_err(msg: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, msg)
}

fn unsup_err(msg: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, msg)
}

fn write_zero_err() -> io::Error {
    io::Error::new(io::ErrorKind::WriteZero, "write returned 0")
}

#[cfg(unix)]
fn perm_msg(msg: String) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, msg)
}

fn no_such_channel(id: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        format!("can not find channel named \"{}\"", id),
    )
}

fn release_std(fd: i32, close_fd: bool) -> io::Result<()> {
    std_fd_release(fd, close_fd);
    Ok(())
}

macro_rules! deny_read_methods {
    ($msg:expr) => {
        fn read_bytes(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
            Err(perm_err($msg))
        }
        fn read_line(&mut self) -> io::Result<Option<String>> {
            Err(perm_err($msg))
        }
        fn read_all(&mut self) -> io::Result<String> {
            Err(perm_err($msg))
        }
    };
}

macro_rules! seek_unsupported {
    ($msg:expr) => {
        fn seek(&mut self, _whence: io::SeekFrom) -> io::Result<u64> {
            Err(unsup_err($msg))
        }
    };
}
macro_rules! channel_meta_ok {
    ($kind:expr, $readable:expr, $writable:expr, $eof:expr) => {
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn eof(&self) -> bool {
            $eof
        }
        fn is_readable(&self) -> bool {
            $readable
        }
        fn is_writable(&self) -> bool {
            $writable
        }
        fn channel_type(&self) -> &'static str {
            $kind
        }
        fn close(self: Box<Self>) -> io::Result<()> {
            Ok(())
        }
    };
}

macro_rules! channel_meta_plain {
    ($kind:expr, $readable:expr, $writable:expr) => {
        fn is_readable(&self) -> bool {
            $readable
        }
        fn is_writable(&self) -> bool {
            $writable
        }
        fn channel_type(&self) -> &'static str {
            $kind
        }
    };
}

/// 单表达式 Channel 方法行（一行一方法；宏体内不重排）。
macro_rules! channel_methods {
    ($( $(#[$attr:meta])* $vis:vis fn $name:ident $sig:tt $(-> $ret:ty)? { $body:expr } )*) => {
        $(
            $(#[$attr])*
            $vis fn $name $sig $(-> $ret)? {
                $body
            }
        )*
    };
}

/// Socket bool-option target (unix 面：首 fd 查询 / 全 fd 设置 / failed 短路)。
#[cfg(all(feature = "net", unix))]
trait SockOptTarget {
    fn opt_fd(&self) -> Option<std::os::fd::RawFd>;
    fn opt_fds(&self) -> Vec<std::os::fd::RawFd>;
    fn opt_disabled(&self) -> bool {
        false
    }
}

macro_rules! sock_bool_opts {
    ($(($get:ident, $set:ident, $level:expr, $opt:expr);)*) => {
        $(
            fn $get(&self) -> Option<io::Result<bool>> {
                #[cfg(unix)]
                if !self.opt_disabled() {
                    return Some(self.opt_fd().map_or(Ok(false), |fd| getsockopt_bool(fd, $level, $opt)));
                }
                Some(Ok(false))
            }
            fn $set(&mut self, enable: bool) -> Option<io::Result<()>> {
                #[cfg(unix)]
                if !self.opt_disabled() {
                    for fd in self.opt_fds() {
                        if let Err(e) = setsockopt_bool(fd, $level, $opt, enable) {
                            return Some(Err(e));
                        }
                    }
                    return Some(Ok(()));
                }
                let _ = enable;
                Some(Ok(()))
            }
        )*
    };
}

// ═══════════════════════════════════════════════════════════════════════
//  Channel trait
// ═══════════════════════════════════════════════════════════════════════

/// A duplicate of a raw descriptor, as a handle of its own: what a child
/// process is given for a channel (`exec … >@ chan`).
#[cfg(unix)]
fn dup_raw(fd: std::os::unix::io::RawFd) -> io::Result<std::os::fd::OwnedFd> {
    use std::os::fd::BorrowedFd;
    // SAFETY: every caller holds a descriptor it has open.
    unsafe { BorrowedFd::borrow_raw(fd) }.try_clone_to_owned()
}

/// Trait object for an open channel.
pub trait Channel: Send {
    fn read_bytes(&mut self, buf: &mut [u8]) -> io::Result<usize>;
    fn read_line(&mut self) -> io::Result<Option<String>>;
    fn read_all(&mut self) -> io::Result<String>;
    fn write_bytes(&mut self, data: &[u8]) -> io::Result<usize>;
    fn flush(&mut self) -> io::Result<()>;
    fn seek(&mut self, whence: io::SeekFrom) -> io::Result<u64>;
    fn tell(&mut self) -> io::Result<u64>;
    fn eof(&self) -> bool;
    /// 标记通道 EOF（`-eofchar` 命中——tclsh 的 eofchar 等价 EOF 位）。
    fn set_at_eof(&mut self) {}
    /// 清 EOF 位（[Bug 930851]：改 eofchar 可把当前 EOF 变成可继续读）。
    fn clear_at_eof(&mut self) {}
    fn buf_consume(&mut self, _n: usize) {}
    fn close(self: Box<Self>) -> io::Result<()>;
    /// X13/chan-16.9（oracle 非阻塞 gets 律 2026-12-08）：无换行尾段
    /// **退回输入缓冲**（非阻塞 gets = -1/blocked 且数据留缓冲——
    /// 原形尾段消费当行返回 = 数据丢失 + 16.9 -1/36 钉形破坏）。
    /// 缺省空实现 = 非 in_buf 面。
    fn unread_bytes(&mut self, _data: &[u8]) {}
    /// X13/io-6.56（2026-12-09）：filter 汇流 -1 门落位（gets 无完整
    /// 行 = blocked 面——`chan blocked` 须 1）。缺省空实现。
    fn set_input_blocked(&mut self, _blocked: bool) {}
    /// A descriptor a child process can use in place of this stream —
    /// `exec … >@ chan` hands it to the child.  `None` for a channel that
    /// has no descriptor to give (one over memory).
    #[cfg(unix)]
    fn dup_for_child(&mut self, write: bool) -> io::Result<Option<std::os::fd::OwnedFd>> {
        let _ = write;
        Ok(None)
    }
    fn is_readable(&self) -> bool;
    fn is_writable(&self) -> bool;
    fn configure(&mut self, _cfg: &ChannelConfig) {}
    fn channel_type(&self) -> &'static str;
    /// 变换包装的缓冲模式同步（`fconfigure -buffering` 改变后由调用方
    /// 推送——zlib 写侧「None 即写即喂 / Line 换行喂 / Full flush 喂」
    /// 依赖它）。非变换通道缺省无操作。
    fn set_transform_buffering(&mut self, _b: crate::channel::Buffering) {}
    channel_methods! {
        /// 块读快路径的填充-消费面（std `BufRead` 的通道版，P1/P9 缓冲读）。
        /// `fill_buf` 返回当前可连续读取的字节（空切片 = 缓冲尽且底层读到
        /// EOF，实现应自置 EOF 位）；`buf_consume(n)` 随后报告消费。两者
        /// 之间位置语义（tell/seek/r+ 写回卷）由实现自身记账。默认不支持
        /// （读管线回落逐字节 `read_bytes` 路径，语义不变）。
        fn fill_buf(&mut self) -> io::Result<&[u8]> { Err(unsup_err("no buffered read")) }
        /// Close for good because the process is leaving. A real `close` may
        /// wait — a pipe channel for its child, a socket for a pending
        /// connection — and tclsh's `exit` waits for neither; channels for
        /// which that matters override this.
        fn close_at_exit(self: Box<Self>) -> io::Result<()> { self.close() }
        /// X13/sockev（oracle 16.9 律 2026-12-08）：`-blocking 0` 落 fd 层
        /// O_NONBLOCK——旗面（cfg.blocking）之外 raw read 的阻塞面由此关
        /// 断（挂死复现 c169c：accepted socket 旗 0 fd 阻 → 二次 gets
        /// 阻塞 recv 恒挂）。缺省 None = 非 socket 面（文件/管道）无 fd
        /// 语义可落。
        fn set_sock_blocking(&mut self, _enable: bool) -> Option<io::Result<()>> { None }
        /// X13/chan-16.8：pending input = 输入缓冲余量（缺省 0——无内部
        /// 缓冲的通道面）。
        fn pending_input(&self) -> usize { 0 }
        /// X13/chan-16.13：pending output = TCL 级输出缓冲长（缺省 0）。
        fn pending_output(&self) -> usize { 0 }
        /// X13/chan-16.9：非阻塞读 EWOULDBLOCK 位（fblocked/chan blocked）。
        fn input_blocked(&self) -> bool { false }
        /// X13/chan-16.13：full-buffering 的 TCL 级输出缓冲挂点（缺省
        /// None = 非 buffer 面 write-through）。调用方 = puts 编码管线。
        fn out_buffer_mut(&mut self) -> Option<&mut Vec<u8>> { None }
        /// Tcl_CloseEx 半关（`close chan read|write` → close2Proc 律）：关断
        /// 单侧、通道保持开启。Ok(()) = 侧已关断（随后清该侧模式旗——
        /// CloseChannelPart 尾部 ResetFlag）；Err = 驱动不支持半关（文件族
        /// FileCloseProc 的 EINVAL 面：侧保持原样，oracle 钉形 rc1 空消息）。
        /// 默认 = EINVAL。
        fn close_side(&mut self, _write: bool) -> io::Result<()> { Err(io::Error::from_raw_os_error(22)) }
        /// Truncate a seekable, writable channel (`chan truncate`). The default
        /// implementation reports the operation as unsupported.
        fn set_length(&mut self, _len: u64) -> io::Result<()> { Err(unsup_err("channel is not truncatable")) }
        /// Return associated process IDs (for pipe channels). Empty list for non-pipe channels.
        fn pids(&self) -> Vec<u32> { vec![] }
        /// tcl::process 刷新面（`tcl::process status` 对 open | 管线的
        /// WNOHANG 观察）：返回有终态的子进程 (pid, ExitKind)。缺省空 =
        /// 非管线通道。exec 门内方法（ExitKind 定义在 exec_cmd——同
        /// icu_ffi 门，无 exec 的构建组合 trait 上无此方法；调用方
        /// exec_cmd.rs 亦在 exec 门内）。
        #[cfg(feature = "exec")]
        fn pipe_try_wait(&mut self) -> Vec<(u32, crate::interp::commands::exec_cmd::ExitKind)> { Vec::new() }
        /// tcl::process `-wait` 面：阻塞等管线子进程，返回全部 (pid, ExitKind)。
        #[cfg(feature = "exec")]
        fn pipe_wait(&mut self) -> Vec<(u32, crate::interp::commands::exec_cmd::ExitKind)> { Vec::new() }
        /// socket 查询面。非 socket 通道三者皆 None。
        /// `-peername`：会补齐惰性连接（活连接等到完成，死连接置 failed
        /// 报 ENOTCONN——tclsh：async 失败后 `can't get peername: socket is
        /// not connected`）。
        fn sock_peer_addr(&mut self) -> Option<io::Result<std::net::SocketAddr>> { None }
        /// `-sockname`：被动查询（不触发连接补齐；socket 建出即绑临时
        /// 端口，tclsh async 死路实测 sockname 仍可查）。
        fn sock_local_addr(&self) -> Option<io::Result<std::net::SocketAddr>> { None }
        /// `-connecting` 值（async 连接进行中 = 1）。查询以非阻塞探测核对
        /// 内核态（tclsh 后台连接事件推进的近似）。
        fn sock_connecting(&mut self) -> Option<bool> { None }
        /// `-error`：取并清空 socket 待决错误（SO_ERROR / async 失败留存）。
        /// None = 非 socket；Some(None) = 无错；Some(Some(e)) = 有错。
        fn sock_error(&mut self) -> Option<Option<io::Error>> { None }
        /// `-keepalive`：getsockopt(SO_KEEPALIVE)。
        fn sock_keepalive(&self) -> Option<io::Result<bool>> { None }
        /// `-keepalive` 设置：setsockopt(SO_KEEPALIVE)。
        fn set_sock_keepalive(&mut self, _enable: bool) -> Option<io::Result<()>> { None }
        /// `-nodelay`：getsockopt(TCP_NODELAY)。
        fn sock_nodelay(&self) -> Option<io::Result<bool>> { None }
        /// `-nodelay` 设置：setsockopt(TCP_NODELAY)。
        fn set_sock_nodelay(&mut self, _enable: bool) -> Option<io::Result<()>> { None }
        /// 写出由驱动缓冲中（async connecting 期）：puts 不尾随 flush
        ///（tclsh -buffering full：缓冲成功即返回，外送在 flush/读补齐/
        /// close）。
        fn flush_deferred(&self) -> bool { false }
        // ── 通道就绪事件面（sockev 批：fileevent/chan event/vwait 驱动）──
        // 只覆盖 native socket 面（TcpChannel/侦听通道）；host-mediated/
        // reflected 通道面需 Host trait 扩展（事件回调进宿主事件循环），
        // 本批不做——文件/管道/std 三件/reflected 的处理器保持"存储不
        // 触发"（specs/DIVERGENCES.md sockev 节归档）。

        /// 侦听面（`socket -server`）：连接就绪的 accept。非侦听通道为空。
        fn accept_pending(&mut self) -> Vec<io::Result<(std::net::TcpStream, std::net::SocketAddr)>> { Vec::new() }
        /// `-sockname` 多组形（tclsh 9.1 侦听通道按绑定地址逐组三元组，
        /// wildcard 绑定出 v4+v6 两组）。None = 非 socket 通道；单组 socket
        /// 也走这里（与 sock_local_addr 同源）。
        fn sock_local_addrs(&self) -> Option<io::Result<Vec<std::net::SocketAddr>>> { None }
        /// vwait/update 睡眠面的 poll 描述符（raw fd）。空 = 无可等事件。
        #[cfg(feature = "net")]
        fn watch_fds(&self) -> Vec<std::os::fd::RawFd> { Vec::new() }
        /// 通道就绪探测（非阻塞 poll(2)，unix 面）。`want_*` 指明注册的
        /// 关注方向；返回 None = 通道不可 poll（文件/管道/reflected）。探
        /// 测可能顺带推进状态（async 连接完成/置 failed——就绪事件驱动的
        /// 状态转换，tclsh 后台连接事件的 rtcl 近似）。非 unix（net 特性
        /// 的退化构建）恒 None——事件泵自然零事。
        #[cfg(feature = "net")]
        fn poll_readiness(&mut self, _want_read: bool, _want_write: bool) -> Option<Readiness> { None }
        // ── 变换栈缝（task/pushchan：zlib push 活通道变换）──

        /// `chan pop` 解包缝：变换包装（zlib push 的
        /// [`ZlibTransformChannel`]）返回 Some(内层通道)——解包前把滞留的
        /// 压缩输出定稿写回内层（oracle：pop 对未 flush 数据隐式定稿），
        /// 内层被占位换出（原包装随即被丢弃）；其余通道 None（原位不动，
        /// 无操作成功面）。默认非变换。
        fn unwrap_transform(&mut self) -> Option<Box<dyn Channel>> { None }
        /// zlib 变换通道的 fconfigure 查询面。None = 非变换通道
        /// （fconfigure 全查询不追加、-checksum/-dictionary/-header 单键
        /// 查询落基础表报 bad option——oracle 同形）。
        fn zlib_transform_info(&self) -> Option<ZlibTransformInfo> { None }
        /// zlib 变换通道的 fconfigure **设置面**（oracle
        /// ZlibTransformSetOption，tclZlib.c 3548：-flush 仅压缩侧、
        /// -dictionary 非 gzip 形、-limit 解压侧值校验）。None = 非变换
        /// 通道（键落通用表）。
        fn zlib_transform_set_option(&mut self, _option: &str, _value: &str) -> Option<ZlibSetOutcome> { None }
    }
}

/// zlib 变换通道 fconfigure **设置面**的裁决（oracle
/// ZlibTransformSetOption）。
pub enum ZlibSetOutcome {
    /// 键已消化（-flush full|sync 挂引擎并外送、-dictionary 回显更新）。
    Ok,
    /// 值错误（unknown -flush type / -limit 越界）——msg 原样上抛、
    /// errorCode 装载（oracle 同形：TCL VALUE FLUSH / TCL VALUE
    /// READLIMIT）。
    Err {
        msg: String,
        error_code: &'static str,
    },
    /// 键不属于变换设置面（或值合法但需转发父通道——file 父无
    /// set-option proc = bad option，oracle 实测 -limit 5 即此形）：
    /// 按 [`ZlibTransformInfo::set_extra`] 的模式列表报。
    Bad,
}

/// zlib 变换通道的 fconfigure 查询值（oracle 钉形，tclsh 9.1.0）：
/// 全查询尾部追加 `-checksum <n>` 与 `-dictionary <回显>`（gunzip 换
/// `-header <gz_header dict>`——memset-0 两态视图，与 `$s header` 同
/// 源）。单键查询：-checksum 全模式、-dictionary 除 gunzip、-header
/// 仅 gunzip（严格全名匹配；set 形一律 bad option——只读键）。
#[derive(Clone, Debug)]
pub struct ZlibTransformInfo {
    /// z_stream.adler 视图（raw 恒 1、compress 输入向 adler32、
    /// gunzip 排水向 crc32——流命令同源）。
    pub checksum: u32,
    /// `-dictionary` 回显（push 的 -dictionary 原值，缺省空串）；
    /// gunzip 无此键（单键查询报 bad option）。
    pub dict: Option<String>,
    /// gunzip 的 `-header` 字典渲染；其余模式 None。
    pub header: Option<String>,
    /// 设置面 bad-option 文案的**模式专属尾段**（oracle
    /// ZlibTransformSetOption 的 per-mode 列表，tclZlib.c 3567）：
    /// compress = "-dictionary, or -flush"、gzip = "-or -flush"、
    /// decompress = "-dictionary, or -limit"、gunzip = "-flush, or
    /// -limit"——渲染为
    /// `bad option "x": should be one of -blocking, …, -translation, {tail}`。
    pub set_extra: &'static str,
}

thread_local! {
    /// 进程全局通道名册（oracle fd 全局序的对应物）：所有 interp 表
    /// 的**在占通道名**——分配（lowest free）/移除（表项摘除/表整体
    /// drop）两点维护。名字跨 interp 唯一 = share 同名异本体不可达面
    /// 的第一道闸（ERR-2 #6）。
    static GLOBAL_CHANNEL_NAMES: std::cell::RefCell<std::collections::BTreeSet<ChannelId>>
        = const { std::cell::RefCell::new(std::collections::BTreeSet::new()) };
}

/// 名册占用查询（分配探针用）。
pub(crate) fn global_names_occupied(id: &str) -> bool {
    GLOBAL_CHANNEL_NAMES.with(|g| g.borrow().contains(id))
}

/// 名册登记（register 全路径共用）。
pub(crate) fn global_names_insert(id: &str) {
    GLOBAL_CHANNEL_NAMES.with(|g| {
        g.borrow_mut().insert(id.to_string());
    });
}

/// 名册注销（表项摘除点共用）。
pub(crate) fn global_names_remove(id: &str) {
    GLOBAL_CHANNEL_NAMES.with(|g| {
        g.borrow_mut().remove(id);
    });
}

/// poll(2) 就绪探测结果（通道就绪事件层的探测面）。
#[cfg(feature = "net")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Readiness {
    /// POLLIN/POLLHUP/POLLERR——EOF 也算 readable（tclsh readable 处理
    /// 器在 eof 触发，gets 返空由脚本分支处理）。
    pub readable: bool,
    /// POLLOUT/POLLERR/POLLHUP——连接失败也是 writable 边沿（tclsh 实
    /// 测：死路 async 的 writable 处理器照常触发）。
    pub writable: bool,
}

/// 一次 poll(2) 探测（阻塞 ms：-1 永等、0 非阻塞）。
#[cfg(all(feature = "net", unix))]
fn poll_once(
    fd: std::os::fd::RawFd,
    events: std::os::raw::c_short,
    timeout_ms: i32,
) -> libc::c_int {
    let mut pfd = libc::pollfd {
        fd,
        events,
        revents: 0,
    };
    unsafe { libc::poll(&mut pfd as *mut _, 1, timeout_ms) }
}

/// 非阻塞 poll(2) 的 revents（错误/超时返回 0）。
#[cfg(all(feature = "net", unix))]
fn poll_revents(fd: std::os::fd::RawFd, events: std::os::raw::c_short) -> std::os::raw::c_short {
    let mut pfd = libc::pollfd {
        fd,
        events,
        revents: 0,
    };
    if unsafe { libc::poll(&mut pfd as *mut _, 1, 0) } > 0 {
        pfd.revents
    } else {
        0
    }
}

#[cfg(all(feature = "net", unix))]
fn push_poll_fd(fds: &mut Vec<libc::pollfd>, fd: std::os::fd::RawFd, events: libc::c_short) {
    fds.push(libc::pollfd {
        fd,
        events,
        revents: 0,
    });
}

#[cfg(all(feature = "net", unix))]
fn poll_events(read: bool, write: bool) -> libc::c_short {
    (if read { libc::POLLIN } else { 0 }) | (if write { libc::POLLOUT } else { 0 })
}

#[cfg(all(feature = "net", unix))]
fn sock_family(addr: &std::net::SocketAddr) -> libc::c_int {
    if addr.is_ipv4() {
        libc::AF_INET
    } else {
        libc::AF_INET6
    }
}

/// 写完整字节串（处理短写）。
pub(crate) fn write_all_bytes(ch: &mut dyn Channel, bytes: &[u8]) -> io::Result<()> {
    let mut offset = 0;
    while offset < bytes.len() {
        let n = ch.write_bytes(&bytes[offset..])?;
        if n == 0 {
            return Err(write_zero_err());
        }
        offset += n;
    }
    Ok(())
}

/// 读取一行并剥 EOL；`None` = EOF（无字节）。
fn read_line_strip<R: BufRead>(r: &mut R) -> io::Result<Option<String>> {
    let mut line = String::new();
    if r.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    strip_eol(&mut line);
    Ok(Some(line))
}

/// 读到 EOF 的字符串。
fn read_all_string<R: Read>(r: &mut R) -> io::Result<String> {
    let mut s = String::new();
    r.read_to_string(&mut s)?;
    Ok(s)
}

/// 尽力写字节流：短写推进，`Ok(0)` / WouldBlock 留着并返回已写数。
fn write_stall<W: Write>(w: &mut W, data: &[u8]) -> io::Result<usize> {
    let mut off = 0;
    while off < data.len() {
        match w.write(&data[off..]) {
            Ok(0) => break,
            Ok(n) => off += n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            Err(e) => return Err(e),
        }
    }
    Ok(off)
}

/// 尽力写 dyn Channel：短写推进，`Ok(0)` / WouldBlock 留着并返回已写数。
pub(crate) fn write_channel_stall(
    ch: &mut dyn Channel,
    data: &[u8],
    allow_stall: bool,
) -> io::Result<usize> {
    let mut off = 0;
    while off < data.len() {
        match ch.write_bytes(&data[off..]) {
            Ok(0) => break,
            Ok(n) => off += n,
            Err(e) if allow_stall && e.kind() == io::ErrorKind::WouldBlock => break,
            Err(e) => return Err(e),
        }
    }
    Ok(off)
}

/// 行界 EOL 的输出翻译序列（tclIO.c Write() 行界 switch）：行界在
/// `\n` 处**原子**展开——crlf 发 `\r\n`、cr 发 `\r`、lf/auto（unix
/// 平台形）发 `\n`。9.1 以此取代 8.x 的 savedLF/sawLF 跨块状态：
/// 行界永不跨块拆译，缓冲器边界只可能把 EOL 序列整段挪入下一块。
fn output_eol_seq(mode: TranslationMode) -> &'static str {
    match mode {
        TranslationMode::Cr => "\r",
        TranslationMode::CrLf => "\r\n",
        _ => "\n",
    }
}

/// stage 全量排空（FlushChannel 显式面）：checkflush / flush / seek /
/// read / close 前置调用。stage 空 = no-op。非阻塞通道的 EAGAIN 溢出
/// 入通道 out_buf 队列（不报错）。
pub(crate) fn drain_out_stage(ch: &mut dyn Channel, cfg: &mut ChannelConfig) -> io::Result<()> {
    if cfg.out_stage.is_empty() {
        return Ok(());
    }
    let stage = std::mem::take(&mut cfg.out_stage);
    emit_overflowable(ch, cfg.blocking, &stage)
}

/// stage 满块隐式冲刷的单块出射（FlushChannel at IsBufferFull）：块
/// （恰 buffer_size 字节）直落通道——io-5.2 oracle 钉形（puts 途中
/// 文件已见满块 16 字节）。非阻塞通道 EAGAIN/短写 → 残余入 out_buf
/// 溢出队列（oracle FlushChannel 非阻塞面：BG_FLUSH_SCHEDULED）。
fn emit_stage_block(ch: &mut dyn Channel, cfg: &ChannelConfig, block: &[u8]) -> io::Result<()> {
    if !cfg.blocking {
        return emit_overflowable(ch, false, block);
    }
    write_all_bytes(ch, block)
}

/// 非阻塞出射（oracle FlushChannel 非阻塞面对应物）：先出射通道
/// out_buf 溢出队列（保序），再写新数据；`WouldBlock`/短写 → 残余回
/// 队，**不报错**（tclsh：非阻塞 puts 溢出不产 EAGAIN 错误——io-53.4
/// 钉形）。其余错误照旧上抛。`blocking = true` 或通道无 out_buf 面
/// 时语义 = write_all_bytes（阻塞直写，不可能 EAGAIN 溢出）。
pub(crate) fn emit_overflowable(
    ch: &mut dyn Channel,
    blocking: bool,
    bytes: &[u8],
) -> io::Result<()> {
    if blocking || ch.out_buffer_mut().is_none() {
        return write_all_bytes(ch, bytes);
    }
    let mut data: Vec<u8> = match ch.out_buffer_mut() {
        Some(buf) if !buf.is_empty() => {
            let mut d = std::mem::take(buf);
            d.extend_from_slice(bytes);
            d
        }
        _ => bytes.to_vec(),
    };
    let off = write_channel_stall(ch, &data, true)?;
    if off < data.len() {
        if let Some(buf) = ch.out_buffer_mut() {
            *buf = data.split_off(off);
        }
    }
    Ok(())
}

/// close 面的溢出队列全量排空（Tcl_Close → FlushChannel 全队列律，
/// io-53.4.1 钉形：父 close 前的非阻塞溢出队列必须全量落管道——对端
/// 消费即推进，fcopy 尾数据不得丢）。排空失败（真错误）上抛；可写
/// 等待用 poll readiness 短眠推进（对端消费驱动，5ms 粒度）。
pub(crate) fn drain_out_queue_for_close(ch: &mut dyn Channel) -> io::Result<()> {
    loop {
        if bg_flush_step(ch)? {
            return Ok(());
        }
        #[cfg(feature = "net")]
        match ch.poll_readiness(false, true) {
            Some(r) if r.writable => continue,
            _ => {}
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// 写溢出队列的单步续传（BG_FLUSH_SCHEDULED 的 writable 事件面）：
/// 尽力排 out_buf——EAGAIN 留队（返回 false = 未排空），排空返回
/// true；其余错误上抛（oracle FlushChannel 错误面）。队列空 = 立即
/// true（no-op）。
pub(crate) fn bg_flush_step(ch: &mut dyn Channel) -> io::Result<bool> {
    let mut queued = match ch.out_buffer_mut() {
        Some(buf) if !buf.is_empty() => std::mem::take(buf),
        _ => return Ok(true),
    };
    let off = write_channel_stall(ch, &queued, true)?;
    if off < queued.len() {
        if let Some(buf) = ch.out_buffer_mut() {
            let mut rest = queued.split_off(off);
            std::mem::swap(buf, &mut rest);
        }
        return Ok(false);
    }
    Ok(true)
}

fn strict_cut_pos(cfg: &ChannelConfig, seg: &str, utf8: bool) -> Option<usize> {
    if !utf8 && cfg.profile == "strict" {
        crate::encoding::first_unencodable(seg, &cfg.encoding)
    } else {
        None
    }
}

fn encode_seg(cfg: &mut ChannelConfig, seg: &str, utf8: bool) -> Vec<u8> {
    let first = !cfg.enc_started;
    cfg.enc_started = true;
    if utf8 {
        seg.as_bytes().to_vec()
    } else {
        crate::encoding::encode_cont_prof(seg, &cfg.encoding, first, &cfg.profile)
    }
}

fn encode_eol(cfg: &mut ChannelConfig, utf8: bool) -> Vec<u8> {
    let eol = output_eol_seq(cfg.translation_out);
    if utf8 {
        eol.as_bytes().to_vec()
    } else {
        crate::encoding::encode_cont(eol, &cfg.encoding, !cfg.enc_started)
    }
}

/// 反射/变换通道写面的**无缓冲编码出字**（tclIORChan.c ReflectOutput
/// → Tcl_WriteObj 编码层同构，io-53.x/通道写孤立代理判废面 2026-12-14）：
///
/// 判废与出码与 [`write_stage_machine`] 同一单源——strict profile 的
/// 判废位 = [`crate::encoding::first_unencodable`]、出码 =
/// [`crate::encoding::encode_cont_prof`]（含 tcl8/replace 的桥字符出字
/// 表）；EOL 按 `-translation` 输出翻译整发；BOM init 位随
/// `cfg.enc_started` 延续。返回 `(已编码字节, 判废错误)`——判废字符处
/// 断前已编码的**前缀**随返回值交给调用方入缓冲（oracle 写后回读前缀
/// 面），错误即 strict EILSEQ（errno 84 形，文案由调用方 posix_error
/// 映射）。passthrough（UTF-8 内部字节出码，`chan copy` 的 binary 目标
/// 面同 [`channel_write_str_utf8_cfg`])无判废段。
pub(crate) fn encode_output_chunk(
    cfg: &mut ChannelConfig,
    s: &str,
    utf8_passthrough: bool,
) -> (Vec<u8>, Option<io::Error>) {
    let mut out = Vec::new();
    let search_nl = matches!(
        cfg.translation_out,
        TranslationMode::Cr | TranslationMode::CrLf
    );
    let mut src = s;
    loop {
        let next_nl = if search_nl { src.find('\n') } else { None };
        let limit = next_nl.unwrap_or(src.len());
        let strict_cut = strict_cut_pos(cfg, &src[..limit], utf8_passthrough);
        let (seg, cut) = match strict_cut {
            Some(pos) => (&src[..pos], true),
            None => (&src[..limit], false),
        };
        out.extend_from_slice(&encode_seg(cfg, seg, utf8_passthrough));
        if cut {
            return (out, Some(io::Error::from_raw_os_error(84)));
        }
        match next_nl {
            Some(n) => {
                out.extend_from_slice(&encode_eol(cfg, utf8_passthrough));
                src = &src[n + 1..];
            }
            None => break,
        }
    }
    (out, None)
}

/// 写核心（tclIO.c `Write()` 阶段机，io-2.x/3.x/4.x/5.x 族的同构模型）：
///
/// 1. **stage 缓冲**：源串按「到下一个 `\n`」分块，逐块编码（或
///    UTF-8 内部字节直通）进 `cfg.out_stage`；仅当 line 缓冲或输出
///    翻译非 LF 才找行界（9.1 同条件 memchr——纯 LF/full 写单块直通，
///    无逐字节分支惩罚）。
/// 2. **行界原子翻译**：行界处整发 EOL 序列（[`output_eol_seq`]），
///    `needNlFlush` 置位；stage 满块隐式冲刷时，EOL 序列若随块出射
///    则 needNlFlush 清零、若跨界留驻 stage 头（8.x savedLF 例外面）
///    则保持——CheckFlush 判据由此单点承载。
/// 3. **CheckFlush（写末单点裁决）**：none 缓冲且本次有未出射字节
///    → 全量排空；line 缓冲且 needNlFlush → 全量排空；full 永不
///    自动冲（`flush/seek/read/close` 的显式排空点在调用层）。
///
/// 返回入 stage 的编码后字节数（= Tcl_WriteChars 的 total 口径）。
fn write_stage_machine(
    ch: &mut dyn Channel,
    cfg: &mut ChannelConfig,
    s: &str,
    utf8_passthrough: bool,
) -> io::Result<usize> {
    let mut src = s;
    let mut total: usize = 0;
    let mut flushed: usize = 0;
    // 未出射 EOL 的 stage 内结束位（needNlFlush + saved 例外面）。
    let mut eol_pos: Option<usize> = None;
    let line_buffered = cfg.buffering == Buffering::Line;
    let unbuffered = cfg.buffering == Buffering::None;
    let search_nl = line_buffered
        || matches!(
            cfg.translation_out,
            TranslationMode::Cr | TranslationMode::CrLf
        );
    let mut next_nl = if search_nl { src.find('\n') } else { None };
    loop {
        let limit = next_nl.unwrap_or(src.len());
        // strict 输出 profile 判废位（tclEncoding.c TCL_CONVERT_UNKNOWN
        // 律——io-75.7/75.9/75.11 oracle 钉形 2026-12-10）：可编码前缀
        // 照常入 stage，判废字符处即 EILSEQ（已转前缀保留 = 写后回读
        // "A" 面）。passthrough（utf-8 出码）无判废段。
        let strict_cut = strict_cut_pos(cfg, &src[..limit], utf8_passthrough);
        let (seg, cut) = match strict_cut {
            Some(pos) => (&src[..pos], true),
            None => (&src[..limit], false),
        };
        // profile 感知编码：tcl8/replace 面的孤立代理桥字符按 oracle
        // 出字表出码（strict 面已在 strict_cut 判废断前）；g2 钉形
        // 2026-12-14（g2_chan_surrogate_write 探针）。
        let encoded = encode_seg(cfg, seg, utf8_passthrough);
        total += encoded.len();
        cfg.out_stage.extend_from_slice(&encoded);
        src = &src[seg.len()..];
        if cut {
            // 判废字符即断（余串不进 stage）。
            return Err(io::Error::from_raw_os_error(84));
        }
        if next_nl.is_some() {
            let eol_enc = encode_eol(cfg, utf8_passthrough);
            total += eol_enc.len();
            cfg.out_stage.extend_from_slice(&eol_enc);
            eol_pos = Some(cfg.out_stage.len());
            src = &src[1..];
            next_nl = if search_nl { src.find('\n') } else { None };
        }
        // 满块隐式冲刷（IsBufferFull → FlushChannel）；溢出字节（EOL
        // 展开 / 多字节编码跨界）留 stage 头 = 8.x saved/safe 面。
        let bs = cfg.buffer_size.max(1);
        while cfg.out_stage.len() >= bs {
            let tail = cfg.out_stage.split_off(bs);
            let head = std::mem::take(&mut cfg.out_stage);
            emit_stage_block(ch, cfg, &head)?;
            flushed += head.len();
            // EOL 随块出射 → needNlFlush 清零；跨界留驻 → 位次换算
            // 到新 stage 头（例外面：src[-1]=='\n' 且 saved!=0）。
            if let Some(p) = eol_pos {
                if p <= head.len() {
                    eol_pos = None;
                } else {
                    eol_pos = Some(p - head.len());
                }
            }
            cfg.out_stage = tail;
        }
        if src.is_empty() {
            break;
        }
    }
    // CheckFlush（单点裁决——oracle io-5.2/5.3 钉形）。
    let need_nl_flush = eol_pos.is_some();
    if (unbuffered && flushed < total) || (line_buffered && need_nl_flush) {
        drain_out_stage(ch, cfg)?;
    }
    Ok(total)
}

/// 写串：按通道 `-translation`（输出侧）在行界翻译，按 `-encoding`
/// 编码，经输出 stage 缓冲出射（[`write_stage_machine`]）。
pub(crate) fn channel_write_str_cfg(
    ch: &mut dyn Channel,
    cfg: &mut ChannelConfig,
    s: &str,
) -> io::Result<usize> {
    // profile 语义统一由阶段机承载：strict = 可编码前缀入 stage、判废
    // 字符处 EILSEQ（75.9 写后回读 "A"）；tcl8/replace = fallback 出字
    // （ascii/iso8859-1 的 '?'、表编码的 .enc fallback → 75.2 "A?"）。
    // 原前置守卫「任一不可表示字符即错」会把前缀整个丢掉，且不分
    // profile（tcl8 也报错）——移除，判废位只留阶段机单源。
    write_stage_machine(ch, cfg, s, false)
}

/// 写串（翻译后按 **UTF-8 内部字节** 落盘，忽略 `-encoding`）。
///
/// `chan copy` 的 tclsh 怪形：目标 `-encoding binary` 时，若源通道是
/// 真实编码（utf-8/iso8859-1/...），Tcl 把对象写为其 UTF-8 内部表示
/// （c3 a9），只有源通道也是 binary（字节串对象）时才逐低字节写
/// （e9）。`puts` 不适用此规则（仍走 `channel_write_str_cfg`）。
pub(crate) fn channel_write_str_utf8_cfg(
    ch: &mut dyn Channel,
    cfg: &mut ChannelConfig,
    s: &str,
) -> io::Result<usize> {
    write_stage_machine(ch, cfg, s, true)
}

/// 一次系统调用读入的预读块大小（P1/P9：读按块走——`read`/`gets`/
/// `chan copy` 与慢路径的 `read_byte` 都从块里取字节，块空才碰底层）。
#[allow(dead_code)]
const READ_CHUNK: usize = 64 * 1024;

/// 字节型编码（1 字节 = 1 字符，无解码状态）。
fn is_byte_encoding(enc: &str) -> bool {
    matches!(enc, "ascii" | "iso8859-1" | "identity" | "binary")
}

/// 读状态无残留（快路径前提的数据项）。
fn clean_read_state(cfg: &ChannelConfig) -> bool {
    cfg.eofchar_in.is_none()
        && cfg.read_pending.is_empty()
        && cfg.read_chars.is_empty()
        && cfg.read_bytes.is_empty()
}

/// 读管线快路径前提：无 eofchar、无残留解码字符/回推字符/残字，
/// 编码是 utf-8 或字节型。其余情况走原逐字符路径（语义不变）。
fn fast_read_ok(cfg: &ChannelConfig, enc: &str) -> bool {
    clean_read_state(cfg) && (enc == "utf-8" || is_byte_encoding(enc))
}

/// tcl8 profile 的判废字节出字表（oracle TCL8B 钉形 2026-12-10：
/// 0x80 → U+20AC、0x99 → U+2122…… = cp1252 C1 半区映射；未定义位
/// （0x81/8D/8F/90/9D）→ 字节值；0xA0-0xFF → 字节值）。Tcl 8.6 的
/// UtfToUtfProc 判废字节律。
const TCL8_C1: &str = concat!(
    "\u{20AC}\u{81}\u{201A}\u{0192}\u{201E}\u{2026}\u{2020}\u{2021}",
    "\u{02C6}\u{2030}\u{0160}\u{2039}\u{0152}\u{8D}\u{017D}\u{8F}",
    "\u{90}\u{2018}\u{2019}\u{201C}\u{201D}\u{2022}\u{2013}\u{2014}",
    "\u{02DC}\u{2122}\u{0161}\u{203A}\u{0153}\u{9D}\u{017E}\u{0178}",
);
pub(crate) fn tcl8_byte_char(b: u8) -> char {
    if (0x80..=0x9F).contains(&b) {
        TCL8_C1.chars().nth((b - 0x80) as usize).unwrap()
    } else {
        b as char
    }
}

/// 判废字节出字：replace → U+FFFD；tcl8 → tcl8_byte_char；strict 由
/// 调用方先行判废（此函数只在非 strict 面）。
fn bad_byte_char(profile: &str, b: u8) -> char {
    if profile == "replace" {
        '\u{FFFD}'
    } else {
        tcl8_byte_char(b)
    }
}

fn bad_byte_or_eilseq(profile: &str, b: u8) -> io::Result<char> {
    if profile == "strict" {
        return Err(io::Error::from_raw_os_error(84));
    }
    Ok(bad_byte_char(profile, b))
}

fn push_bad(out: &mut String, profile: &str, bytes: &[u8]) {
    for &b in bytes {
        out.push(bad_byte_char(profile, b));
    }
}

/// utf-8 头扫描：(有效前缀长, 坏段)。`None`：valid==len 即全有效，
/// 否则尾部不完整（等更多字节或 EOF）；`Some(k)`：valid 后 k 字节判废。
fn utf8_head(buf: &[u8]) -> (usize, Option<usize>) {
    match std::str::from_utf8(buf) {
        Ok(_) => (buf.len(), None),
        Err(e) => (e.valid_up_to(), e.error_len()),
    }
}

fn find_byte(s: &[u8], b: u8) -> Option<usize> {
    // SWAR（8 字节一步的零检测，broadcast 异或后 trailing_zeros/8
    // 即块内首现——首零字节下方无借记传播）。热路：line_scan 行界
    // 扫描 / 翻译扫描
    // 的内容段——逐字节 position 循环在 8KB 块面上每行重扫是 gets 钉形
    // annotate 的第一热点（cmpb/bound/inc 三拍 36/35/24%）。
    const LO: u64 = 0x0101_0101_0101_0101;
    const HI: u64 = 0x8080_8080_8080_8080;
    let broadcast = u64::from_ne_bytes([b; 8]);
    let (chunks, rem) = s.as_chunks::<8>();
    let mut base = 0usize;
    for &c in chunks {
        let x = u64::from_le_bytes(c) ^ broadcast;
        let m = x.wrapping_sub(LO) & !x & HI;
        if m != 0 {
            // 借记只穿过零字节：最低标记字节 = 块内首现。
            return Some(base + (m.trailing_zeros() / 8) as usize);
        }
        base += 8;
    }
    rem.iter().position(|&c| c == b).map(|k| base + k)
}

/// 字节编码（binary/ascii/iso8859-1/identity）的字节→字符推入：ASCII
/// 段整段推，高位字节逐个出字符（与慢路径 `b as char` 一致）。
fn push_latin1(out: &mut String, bytes: &[u8]) {
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] < 0x80 {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j] < 0x80 {
                j += 1;
            }
            // SAFETY: [i..j) 全是 ASCII。
            out.push_str(unsafe { std::str::from_utf8_unchecked(&bytes[i..j]) });
            i = j;
        } else {
            out.push(bytes[i] as char);
            i += 1;
        }
    }
}

/// 文本段的容量裁剪与字符计数：返回 (消费字节数, 字符数)。`capped`
/// 为 false（读到 EOF）不计数。utf-8 按字符边界裁；字节编码字节=字符。
fn cap_segment(seg: &[u8], want: usize, capped: bool, utf8: bool) -> (usize, usize) {
    if !capped {
        return (seg.len(), 0);
    }
    if !utf8 {
        let e = want.min(seg.len());
        return (e, e);
    }
    // SAFETY: seg 是已验证的 UTF-8 前缀的子段。
    let text = unsafe { std::str::from_utf8_unchecked(seg) };
    let mut cnt = 0usize;
    for (off, _) in text.char_indices() {
        if cnt == want {
            return (off, cnt);
        }
        cnt += 1;
    }
    (seg.len(), cnt)
}

/// 文本段推入（utf-8 原文整段直推；字节编码按字节值出字符）。
fn emit_text(out: &mut String, bytes: &[u8], utf8: bool) {
    if utf8 {
        // SAFETY: bytes 是已验证 UTF-8 前缀的子段。
        out.push_str(unsafe { std::str::from_utf8_unchecked(bytes) });
    } else {
        push_latin1(out, bytes);
    }
}

/// 输入侧 EOL 翻译的块扫描（`read` 快路径）：把 `s`（已验证 UTF-8 或
/// 字节编码原始字节）翻译后追加 `out`，至多 `max_chars` 字符（
/// usize::MAX = 不限量）。返回 (消费字节数, 推入字符数)。
///
/// 翻译语义与原逐字符路径一致：Lf 原样；Cr 每个孤立 CR→LF；Auto
/// CRLF→LF、孤立 CR→LF；CrLf CRLF→LF、孤立 CR 保留为 CR。
///
/// 悬置 CR：Auto/CrLf 片尾 CR 的裁决要下一字节——不消费该 CR（留在
/// 实现缓冲里），调用方以返回值 `consumed < 片长` 检出并交慢路径
/// 单步裁决。
fn push_translated_text(
    s: &[u8],
    mode: TranslationMode,
    max_chars: usize,
    utf8: bool,
    out: &mut String,
) -> (usize, usize) {
    let n = s.len();
    let capped = max_chars != usize::MAX;
    let mut i = 0usize;
    let mut chars = 0usize;
    while i < n && chars < max_chars {
        // 内容段：Lf 整段（CR 不翻译）；其余到下一个 \r。
        let seg_end = if mode == TranslationMode::Lf {
            n
        } else {
            find_byte(&s[i..], b'\r').map_or(n, |k| i + k)
        };
        if seg_end > i {
            // cap_segment 的偏移相对段首，换回绝对位。
            let (rel_end, cnt) = cap_segment(&s[i..seg_end], max_chars - chars, capped, utf8);
            emit_text(out, &s[i..i + rel_end], utf8);
            i += rel_end;
            chars += cnt;
            if i >= seg_end || chars >= max_chars {
                continue;
            }
        }
        if i >= n || chars >= max_chars {
            break;
        }
        // s[i] == b'\r'（Lf 的段是整段，到不了这里）。
        if mode == TranslationMode::Cr {
            out.push('\n');
            i += 1;
            chars += 1;
            continue;
        }
        // Auto / CrLf。
        if i + 1 < n {
            let paired = s[i + 1] == b'\n';
            out.push(if paired || mode == TranslationMode::Auto {
                '\n'
            } else {
                '\r'
            });
            i += if paired { 2 } else { 1 };
            chars += 1;
        } else {
            break; // 悬置：CR 留在实现缓冲里
        }
    }
    (i, chars)
}

/// gets 的块扫描结果。
enum LineScan {
    /// 行界找到：行内容 `content` 字节，共消费 `consumed` 字节。
    Hit(usize, usize),
    /// 本段无行界可判：前 `content` 字节收作行内容（悬置尾 CR 不含）。
    Content(usize),
}

/// gets 块扫描（原逐字符路径的行界语义）：Lf/Cr 单字节界；Auto 取首个
/// LF 或 CR（CR 带后视配对 LF，配不上即孤立 CR 为界）；CrLf 只认 CRLF
/// （孤 CR/孤 LF 是行内容）。片尾悬置 CR 不消费——调用方以 `Content`
/// 检出并交慢路径单步裁决（真 EOF 的 CR 也由慢路径收束）。
fn line_scan(s: &[u8], mode: TranslationMode) -> LineScan {
    let n = s.len();
    match mode {
        TranslationMode::Lf | TranslationMode::Cr => {
            let b = if mode == TranslationMode::Lf {
                b'\n'
            } else {
                b'\r'
            };
            match find_byte(s, b) {
                Some(k) => LineScan::Hit(k, k + 1),
                None => LineScan::Content(n),
            }
        }
        TranslationMode::Auto => {
            let lf = find_byte(s, b'\n');
            // CR 前扫界于首个 LF（LF 更先时，其后的 \r 与首界无关——
            // 全块扫 \r 在无 CR 数据上每行重扫整块，是 gets 钉形第一
            // 热点；界判定不变：k < l 才是 CR 界）。
            let cr = find_byte(lf.map_or(s, |l| &s[..l]), b'\r');
            let cr_hit =
                |k: usize| LineScan::Hit(k, k + 1 + usize::from(k + 1 < n && s[k + 1] == b'\n'));
            match (lf, cr) {
                (None, None) => LineScan::Content(n),
                (Some(l), None) => LineScan::Hit(l, l + 1),
                (None, Some(k)) => cr_hit(k),
                (Some(l), Some(k)) if k < l => cr_hit(k),
                (Some(l), Some(_)) => LineScan::Hit(l, l + 1),
            }
        }
        TranslationMode::CrLf => {
            // 只认 \r\n；孤 \r、孤 \n 都是行内容。片尾 \r 悬置。
            let mut i = 0usize;
            while let Some(k) = find_byte(&s[i..], b'\r').map(|k| i + k) {
                if k + 1 >= n {
                    return LineScan::Content(k);
                }
                if s[k + 1] == b'\n' {
                    return LineScan::Hit(k, k + 2);
                }
                i = k + 1;
            }
            LineScan::Content(n)
        }
    }
}

/// ascii strict 判废位：返回首个 ≥0x80 字节位置。
fn ascii_strict_pos(avail: &[u8], enc: &str, utf8: bool, cfg: &ChannelConfig) -> Option<usize> {
    if !utf8 && enc == "ascii" && cfg.profile == "strict" {
        avail.iter().position(|&b| b >= 0x80)
    } else {
        None
    }
}

/// 字符级通道读取器：负责按 `-encoding` 增量解码 + 按
/// `-translation`（输入侧）翻译 EOL。未成形的多字节尾巴、CR 前瞻
/// 回推字符都持久化在 [`ChannelConfig`] 中（跨 read/gets 调用）。
/// 底层字节经 [`Channel::fill_buf`] 块面供给（实现内部缓冲，一次
/// 系统调用读一块；快路径整段扫描，慢路径逐字节从块里取）。
struct ChannelReader<'a> {
    ch: &'a mut dyn Channel,
    cfg: &'a mut ChannelConfig,
}

impl<'a> ChannelReader<'a> {
    fn new(ch: &'a mut dyn Channel, cfg: &'a mut ChannelConfig) -> Self {
        ChannelReader { ch, cfg }
    }

    fn read_byte(&mut self) -> io::Result<Option<u8>> {
        match self.ch.fill_buf() {
            Ok(buf) if buf.is_empty() => {
                if self.ch.input_blocked() {
                    return Err(io::Error::from(io::ErrorKind::WouldBlock));
                }
                Ok(None)
            }
            Ok(buf) => {
                let b = buf[0];
                self.ch.buf_consume(1);
                Ok(Some(b))
            }
            Err(e) if e.kind() == io::ErrorKind::Unsupported => {
                let mut b = [0u8; 1];
                let n = self.ch.read_bytes(&mut b)?;
                Ok((n > 0).then_some(b[0]))
            }
            Err(e) => Err(e),
        }
    }

    /// 解码步产出文本：首字符直接交出，其余入 `read_chars` 积压。
    fn stash_decoded(&mut self, text: String) -> Option<char> {
        let first = text.chars().next();
        self.cfg.read_chars.extend(text.chars().skip(1));
        first
    }

    /// 从字节尾巴里尝试解出一个字符；`None` = 需要更多字节。
    /// strict profile 的判废段 → Err(EILSEQ)（io-13.13/13.14 +
    /// io-bug-73bb43fb oracle 钉形 2026-12-10）。
    fn try_decode(&mut self, enc: &str) -> io::Result<Option<char>> {
        if self.cfg.read_bytes.is_empty() {
            return Ok(None);
        }
        let b0 = self.cfg.read_bytes[0];
        if enc == "utf-8" {
            let (valid, err) = utf8_head(&self.cfg.read_bytes);
            if valid == 0 {
                return if err.is_some() {
                    let c = bad_byte_or_eilseq(&self.cfg.profile, b0)?;
                    self.cfg.read_bytes.drain(..1);
                    Ok(Some(c))
                } else {
                    Ok(None)
                };
            }
            let s = unsafe { std::str::from_utf8_unchecked(&self.cfg.read_bytes[..valid]) };
            let c = s.chars().next().unwrap();
            self.cfg.read_bytes.drain(..c.len_utf8());
            return Ok(Some(c));
        }
        if matches!(enc, "ascii" | "iso8859-1" | "identity" | "binary") {
            let ch = if enc == "ascii" && b0 >= 0x80 {
                bad_byte_or_eilseq(&self.cfg.profile, b0)?
            } else {
                b0 as char
            };
            self.cfg.read_bytes.drain(..1);
            return Ok(Some(ch));
        }
        if enc == "unicode" {
            if self.cfg.read_bytes.len() < 2 {
                return Ok(None);
            }
            let u = (self.cfg.read_bytes[0] as u32) | ((self.cfg.read_bytes[1] as u32) << 8);
            self.cfg.read_bytes.drain(..2);
            return Ok(Some(char::from_u32(u).unwrap_or('\u{FFFD}')));
        }
        loop {
            let mut state = self.cfg.dec_state;
            let stepped = if self.cfg.profile == "strict" {
                crate::encoding::decode_step_strict(&self.cfg.read_bytes, enc, &mut state)
            } else {
                Ok(crate::encoding::decode_step(
                    &self.cfg.read_bytes,
                    enc,
                    &mut state,
                ))
            };
            self.cfg.dec_state = state;
            let (text, consumed) = match stepped {
                Err(()) => return Err(io::Error::from_raw_os_error(84)),
                Ok(None) => return Ok(None),
                Ok(Some(v)) => v,
            };
            if consumed > 0 {
                self.cfg.read_bytes.drain(..consumed);
            }
            if let Some(first) = self.stash_decoded(text) {
                return Ok(Some(first));
            }
            if self.cfg.read_bytes.is_empty() || consumed == 0 {
                return Ok(None);
            }
        }
    }

    /// EOF 处理未成形的尾巴（profile 律，oracle R-strict/-replace/
    /// -tcl8 + U-strict/-replace/-tcl8 钉形 2026-12-10）：strict →
    /// EILSEQ 判废；replace → 逐字节 U+FFFD；tcl8 → 字节值（unicode
    /// 奇尾：strict 判废；replace/tcl8 → 单个 U+FFFD）。
    fn flush_eof(&mut self, enc: &str) -> io::Result<Option<char>> {
        let Some(&b) = self.cfg.read_bytes.first() else {
            return Ok(None);
        };
        if self.cfg.profile == "strict" {
            return Err(io::Error::from_raw_os_error(84));
        }
        if enc == "unicode" {
            self.cfg.read_bytes.clear();
            return Ok(Some('\u{FFFD}'));
        }
        if !matches!(
            enc,
            "utf-8" | "ascii" | "iso8859-1" | "identity" | "binary" | "unicode"
        ) {
            if let Some((text, consumed)) =
                crate::encoding::decode_step(&self.cfg.read_bytes, enc, &mut self.cfg.dec_state)
                    .filter(|(_, consumed)| *consumed > 0)
            {
                self.cfg.read_bytes.drain(..consumed);
                if let Some(first) = self.stash_decoded(text) {
                    return Ok(Some(first));
                }
            }
        }
        let ch = bad_byte_char(&self.cfg.profile, b);
        self.cfg.read_bytes.drain(..1);
        Ok(Some(ch))
    }

    /// INPUT_SAW_CR 入口跳位（oracle ReadChars/GetsObj 入口律）：上次
    /// 行界落在缓冲尾 \r 上 → 本次读/gets 首字节若为 \n 则消费掉一次
    /// （CRLF 跨缓冲界）。**非破坏窥探**：非 \n 字节原地不动（原形
    /// read_byte 消费再回插 = 快路径条件破坏 + \r 后视阻塞面）；无字
    /// 节可判（EAGAIN）→ 位保留待下次入口。
    fn consume_saw_cr(&mut self) {
        if !self.cfg.input_saw_cr {
            return;
        }
        match self.ch.fill_buf() {
            Ok(buf) if !buf.is_empty() => {
                self.cfg.input_saw_cr = false;
                if buf[0] == b'\n' {
                    self.ch.buf_consume(1);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            // 真 EOF / 其它错误：位清（尾 \r 即行界，无 \n 可跳）。
            Ok(_) | Err(_) => self.cfg.input_saw_cr = false,
        }
    }

    /// 下一个原始（未翻译）字符。
    fn next_raw(&mut self, enc: &str) -> io::Result<Option<char>> {
        if let Some(c) = self.cfg.read_chars.pop_front() {
            return Ok(Some(c));
        }
        loop {
            if let Some(c) = self.try_decode(enc)? {
                return Ok(Some(c));
            }
            match self.read_byte() {
                Ok(Some(b)) => self.cfg.read_bytes.push(b),
                // 真 EOF（Ok(None) 只在非 blocked 空读出现）：EOF 位落
                // （io-31.x/49.x oracle 钉形——读/gets 触底即置），残余
                // 尾按 profile 出字/判废。
                Ok(None) => {
                    self.ch.set_at_eof();
                    return self.flush_eof(enc);
                }
                // X13/io-39.17：非阻塞 EAGAIN——不完整序列持留（
                // try_decode 未消费），Ok(None) = 本轮无字符可出；
                // 真数据到达后从此处续解。
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                Err(e) => return Err(e),
            }
        }
    }

    /// 原始字符 + CR 前瞻回推优先。
    fn next_raw_or_pending(&mut self, enc: &str) -> io::Result<Option<char>> {
        self.cfg
            .read_pending
            .pop_front()
            .map_or_else(|| self.next_raw(enc), |c| Ok(Some(c)))
    }

    /// eofchar 命中：置 EOF，但**不消费**该字节——Tcl（tclIO.c
    /// CheckForEofChar/ReadChars）把位置停在 eofchar 前（io-61.1
    /// `[read $f; tell $f]` → 77 而非 78；改 eofchar 后可继续读它）。
    /// 原始字节回推（文件通道 = 相对 seek 回卷）。
    fn eofchar_rewind(&mut self, enc: &str, c: char) {
        let bytes = crate::encoding::encode_cont(&c.to_string(), enc, !self.cfg.enc_started);
        if !bytes.is_empty() {
            self.ch.unread_bytes(&bytes);
        }
        self.ch.set_at_eof();
        self.ch.set_input_blocked(false);
    }

    /// 下一个翻译后的字符（输入侧 EOL 归一）。
    ///
    /// eofchar 检查在**原始字符层**（先于 EOL 翻译，等价 tclsh 的字节层
    /// CheckForEofChar）：命中即置通道 EOF 并以 None 收束。
    fn next_translated(&mut self, enc: &str) -> io::Result<Option<char>> {
        let Some(c) = self.next_raw_or_pending(enc)? else {
            return Ok(None);
        };
        if self.cfg.eofchar_in == Some(c) {
            self.eofchar_rewind(enc, c);
            return Ok(None);
        }
        let mode = self.cfg.translation_in;
        if mode == TranslationMode::Lf {
            return Ok(Some(c));
        }
        if mode == TranslationMode::Cr {
            return Ok(Some(if c == '\r' { '\n' } else { c }));
        }
        if c != '\r' {
            return Ok(Some(c));
        }
        let term = if mode == TranslationMode::CrLf {
            '\r'
        } else {
            '\n'
        };
        match self.next_raw_or_pending(enc)? {
            Some('\n') => Ok(Some('\n')),
            Some(other) => {
                self.cfg.read_pending.push_back(other);
                Ok(Some(term))
            }
            None => {
                if term == '\n' {
                    self.cfg.input_saw_cr = true;
                }
                Ok(Some(term))
            }
        }
    }

    /// `read`（至多 `cap` 字符，usize::MAX = 到 EOF）的块读快路径。
    /// 对 `fill_buf` 片整段翻译扫描；坏段/不完整尾/悬置 CR 逐字节回
    /// 原路径（语义等价——快路径只消费与原路径产出一致的字节，其余
    /// 原样留在实现缓冲里）。
    fn text_read(&mut self, enc: &str, cap: usize, out: &mut String) -> io::Result<usize> {
        self.text_read_inner(enc, cap, usize::MAX, out)
    }

    /// 块读快路径（段数预算版）：`max_segments` = 至多消费多少个
    /// `fill_buf` 片。1 = 拷贝短读面（oracle CopyData → DoReadChars
    /// allowShortReads 的 rtcl 对应物：一次底层读供给即返，不顶满
    /// 上限——io-53.12.1 前台短读钉形）。
    fn text_read_inner(
        &mut self,
        enc: &str,
        cap: usize,
        max_segments: usize,
        out: &mut String,
    ) -> io::Result<usize> {
        let start = out.len();
        let (mut chars, mut segs) = (0usize, 0usize);
        let utf8 = self.cfg.encoding == "utf-8";
        let mode = self.cfg.translation_in;
        while chars < cap && segs < max_segments {
            let avail = match self.ch.fill_buf() {
                Ok(a) => a,
                Err(e) if e.kind() == io::ErrorKind::Unsupported => {
                    self.text_slow(enc, cap - chars, out)?;
                    break;
                }
                Err(e) => return Err(e),
            };
            if avail.is_empty() {
                if self.text_slow(enc, cap - chars, out)? > 0 {
                    continue;
                }
                break;
            }
            if let Some(pos) = ascii_strict_pos(avail, enc, utf8, self.cfg) {
                if pos > 0 {
                    let (consumed, _) =
                        push_translated_text(&avail[..pos], mode, cap - chars, utf8, out);
                    self.ch.buf_consume(consumed);
                }
                return Err(io::Error::from_raw_os_error(84));
            }
            let (valid, bad) = if utf8 {
                utf8_head(avail)
            } else {
                (avail.len(), None)
            };
            if valid == 0 {
                if let Some(k) = bad {
                    if self.cfg.profile == "strict" {
                        return Err(io::Error::from_raw_os_error(84));
                    }
                    push_bad(out, &self.cfg.profile, &avail[..k]);
                    self.ch.buf_consume(k);
                    chars += k;
                    segs += 1;
                } else if self.text_slow(enc, 1, out)? > 0 {
                    chars += 1;
                } else {
                    break;
                }
                continue;
            }
            let (consumed, pushed) =
                push_translated_text(&avail[..valid], mode, cap - chars, utf8, out);
            self.ch.buf_consume(consumed);
            chars += pushed;
            if consumed < valid && chars < cap {
                if self.text_slow(enc, 1, out)? == 0 {
                    break;
                }
                chars += 1;
            }
            while !self.cfg.read_pending.is_empty() && chars < cap {
                chars += self.text_slow(enc, 1, out)?;
            }
            segs += 1;
        }
        Ok(out.len() - start)
    }

    /// 逐字符文本读的原路径（原 channel_read_chars_cfg/all 的循环）。
    /// 追加至 `out`，至多 `cap` 字符。返回追加的字符数。
    fn text_slow(&mut self, enc: &str, cap: usize, out: &mut String) -> io::Result<usize> {
        let mut chars = 0;
        while chars < cap {
            let Some(c) = self.next_translated(enc)? else {
                break;
            };
            out.push(c);
            chars += 1;
        }
        Ok(chars)
    }

    /// gets 的块读快路径（前提见 fast_read_ok）。返回 None = EOF 且
    /// 无任何内容（gets 报 -1）。
    fn line_read(&mut self, enc: &str, mode: TranslationMode) -> io::Result<Option<String>> {
        // X13/chan-16.9（oracle 非阻塞 gets 律 2026-12-08）：当前行
        // （自上个行界起）的 **raw 字节累积**——WouldBlock 断出时退回
        // 输入缓冲（数据留缓冲、gets = -1/blocked；原形尾段消费当行
        // 返回 = 数据丢失）。
        let mut pending_raw: Vec<u8> = Vec::new();
        let r = self.line_read_inner(enc, mode, &mut pending_raw);
        match r {
            // gets 判废段（TclGetsObj 律——75.14/75.15 oracle 钉形
            // 2026-12-10）：报错即把本行已消费的 raw 字节前置回解码
            // 残字队列 = 行位置复原到行首（下次 gets/tcl8 面从行首
            // 重解；oracle 该面 bufPtr->nextRemoved = oldRemoved 同律）。
            Err(e) if e.raw_os_error() == Some(84) => {
                if !pending_raw.is_empty() {
                    let mut nb = pending_raw;
                    nb.extend_from_slice(&self.cfg.read_bytes);
                    self.cfg.read_bytes = nb;
                }
                Err(e)
            }
            other => other,
        }
    }

    fn line_read_inner(
        &mut self,
        enc: &str,
        mode: TranslationMode,
        pending_raw: &mut Vec<u8>,
    ) -> io::Result<Option<String>> {
        let mut out = String::new();
        let mut saw = false;
        let utf8 = self.cfg.encoding == "utf-8";
        loop {
            let avail = match self.ch.fill_buf() {
                Ok(a) => a,
                Err(e) if e.kind() == io::ErrorKind::Unsupported => {
                    self.line_slow(enc, mode, &mut out, &mut saw)?;
                    break;
                }
                Err(e) => return Err(e),
            };
            if avail.is_empty() {
                if self.ch.eof() {
                    self.ch.set_at_eof();
                    if !self.cfg.read_bytes.is_empty() {
                        self.line_slow(enc, mode, &mut out, &mut saw)?;
                    }
                    break;
                }
                if !pending_raw.is_empty() {
                    self.ch.unread_bytes(pending_raw);
                    pending_raw.clear();
                }
                return Ok(None);
            }
            match line_scan(avail, mode) {
                LineScan::Hit(content, consumed) => {
                    let (valid, bad) = if utf8 {
                        utf8_head(&avail[..content])
                    } else {
                        (content, None)
                    };
                    if valid == content {
                        emit_text(&mut out, &avail[..content], utf8);
                        if utf8
                            && mode == TranslationMode::Auto
                            && consumed == content + 1
                            && content + 1 == avail.len()
                            && avail[content] == b'\r'
                        {
                            self.cfg.input_saw_cr = true;
                        }
                        self.ch.buf_consume(consumed);
                        pending_raw.clear();
                        return Ok(Some(out));
                    }
                    let k = bad.unwrap_or(content - valid);
                    if self.cfg.profile == "strict" {
                        return Err(io::Error::from_raw_os_error(84));
                    }
                    if valid > 0 {
                        emit_text(&mut out, &avail[..valid], true);
                    }
                    push_bad(&mut out, &self.cfg.profile, &avail[valid..valid + k]);
                    pending_raw.extend_from_slice(&avail[..valid + k]);
                    self.ch.buf_consume(valid + k);
                    saw = true;
                }
                LineScan::Content(content) => {
                    if ascii_strict_pos(avail, enc, utf8, self.cfg).is_some() {
                        return Err(io::Error::from_raw_os_error(84));
                    }
                    let (valid, bad) = if utf8 {
                        utf8_head(avail)
                    } else {
                        (avail.len(), None)
                    };
                    let emit_n = content.min(valid);
                    if content == 0 || (emit_n == 0 && bad.is_none()) {
                        if self.line_slow_step(enc, mode, &mut out, &mut saw)? {
                            break;
                        }
                        while !self.cfg.read_pending.is_empty() {
                            if self.line_slow_step(enc, mode, &mut out, &mut saw)? {
                                return Ok(if saw { Some(out) } else { None });
                            }
                        }
                        continue;
                    }
                    if emit_n > 0 {
                        emit_text(&mut out, &avail[..emit_n], utf8);
                        saw = true;
                    }
                    let mut consumed = emit_n;
                    if let Some(k) = bad {
                        if self.cfg.profile == "strict" {
                            return Err(io::Error::from_raw_os_error(84));
                        }
                        push_bad(&mut out, &self.cfg.profile, &avail[emit_n..emit_n + k]);
                        saw = true;
                        consumed += k;
                    }
                    if consumed > 0 {
                        pending_raw.extend_from_slice(&avail[..consumed]);
                        self.ch.buf_consume(consumed);
                    }
                }
            }
        }
        Ok(if saw { Some(out) } else { None })
    }

    /// 逐字符 gets 的原路径（原 channel_read_line_cfg 的循环体）。
    /// `out`/`saw` 由调用方带入（快路径先消费的前缀），累积后返回。
    fn line_slow(
        &mut self,
        enc: &str,
        mode: TranslationMode,
        out: &mut String,
        saw: &mut bool,
    ) -> io::Result<()> {
        while !self.line_slow_step(enc, mode, out, saw)? {}
        Ok(())
    }

    /// gets 慢路径的单步（原循环体一轮）。返回 `true` = 行收束
    /// （行界/EOF/eofchar），`false` = 消费了一个行内容字符。
    fn line_slow_step(
        &mut self,
        enc: &str,
        mode: TranslationMode,
        out: &mut String,
        saw: &mut bool,
    ) -> io::Result<bool> {
        let next = self.next_raw_or_pending(enc)?;
        if let Some(c) = next {
            if self.cfg.eofchar_in == Some(c) {
                self.eofchar_rewind(enc, c);
                *saw |= !out.is_empty();
                return Ok(true);
            }
        }
        let Some(c) = next else { return Ok(true) };
        *saw = true;
        if mode == TranslationMode::CrLf {
            if c != '\r' {
                out.push(c);
                return Ok(false);
            }
            return match self.next_raw_or_pending(enc)? {
                Some('\n') => Ok(true),
                Some(other) => {
                    out.push('\r');
                    self.cfg.read_pending.push_back(other);
                    Ok(false)
                }
                None => {
                    out.push('\r');
                    Ok(false)
                }
            };
        }
        if mode != TranslationMode::Auto {
            let bound = if mode == TranslationMode::Lf {
                '\n'
            } else {
                '\r'
            };
            if c == bound {
                return Ok(true);
            }
            out.push(c);
            return Ok(false);
        }
        if c == '\n' {
            return Ok(true);
        }
        if c != '\r' {
            out.push(c);
            return Ok(false);
        }
        if let Some(other) = self.next_raw_or_pending(enc)? {
            if other != '\n' {
                self.cfg.read_pending.push_back(other);
            }
        }
        Ok(true)
    }

    /// `chan copy` 字节快路（同编码字节直通，EOL 翻译在编码之下）的
    /// 块读：至多 `max` 个翻译后字节。EOF 时显式置通道 EOF（原路径语义）。
    /// 片尾悬置 CR 经 `held` 拆裁决（取走 CR 触发底层补读）。仅用于
    /// 支持 `fill_buf` 的实现（入口已探测）。
    fn bytes_read(&mut self, max: usize) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        let mode = self.cfg.translation_in;
        let mut held: Option<u8> = None;
        while out.len() < max {
            let avail = self.ch.fill_buf()?;
            if avail.is_empty() {
                if self.ch.input_blocked() {
                    break;
                }
                if let Some(b) = held.take() {
                    out.push(lone_cr_term(b, mode));
                }
                self.ch.set_at_eof();
                break;
            }
            let n = avail.len();
            let mut i = 0;
            if let Some(b) = held.take() {
                if avail[0] == b'\n' {
                    out.push(b'\n');
                    i = 1;
                } else {
                    out.push(lone_cr_term(b, mode));
                }
            }
            while i < n && out.len() < max {
                let b = avail[i];
                if b != b'\r' || mode == TranslationMode::Lf {
                    out.push(b);
                    i += 1;
                    continue;
                }
                if mode == TranslationMode::Cr {
                    out.push(b'\n');
                    i += 1;
                    continue;
                }
                if i + 1 == n {
                    break;
                }
                let paired = avail[i + 1] == b'\n';
                out.push(if paired || mode == TranslationMode::Auto {
                    b'\n'
                } else {
                    b'\r'
                });
                i += if paired { 2 } else { 1 };
            }
            self.ch.buf_consume(i);
            if i < n && out.len() < max {
                held = Some(self.read_byte()?.unwrap_or(b'\r'));
            }
        }
        Ok(out)
    }
}

/// 字节路径的孤立 CR 收束字节（Auto→LF、CrLf→CR、Cr→LF、Lf 原样）。
fn lone_cr_term(b: u8, mode: TranslationMode) -> u8 {
    match mode {
        TranslationMode::Lf => b,
        TranslationMode::Cr | TranslationMode::Auto => b'\n',
        TranslationMode::CrLf => b'\r',
    }
}

/// 按通道 `-encoding` 读 `count` 个**字符**（翻译后计数）。
/// 读操作统一入口（tclIO.c 各 Read* 的入口旗面）：
/// * 编码判废粘滞位（仅解码读面启用）= 上次非阻塞短读以 EILSEQ 收场；
/// * 动态 EOF（[Bug 5adc350683]）：EOF 位不短路读尝试——无残料时清旗，
///   由下层重判（真 EOF 再置）。返回「入口曾清 EOF」。
pub(crate) fn begin_read_op(
    ch: &mut dyn Channel,
    cfg: &mut ChannelConfig,
    sticky_eilseq: bool,
) -> io::Result<bool> {
    if sticky_eilseq && cfg.input_encoding_error {
        cfg.input_encoding_error = false;
        return Err(io::Error::from_raw_os_error(84));
    }
    let cleared = ch.eof() && cfg.read_bytes.is_empty() && cfg.read_pending.is_empty();
    if cleared {
        ch.clear_at_eof();
    }
    Ok(cleared)
}

/// oracle UpdateInterest/ChannelTimerProc 的**缓冲 readable 面**（tclIO.c
/// 8795-8856；SYNTHETIC_EVENT_TIME = 0，tclIO.h 286）：输入缓冲持数据
/// 且无 CHANNEL_NEED_MORE_DATA → readable notify 立即再发（每趟事件环
/// 一次——oracle 的 0ms 合成定时器对应物）。就绪数据 = 传输窗口残料
/// （pending_input）/合一队列（read_bytes——非阻塞 gets 先汇流）/解码
/// 残字（read_chars）/CR 回推（read_pending）。泵（chan_io.rs）与 poll
/// 睡眠面（socket_watch_pollfds）共用此判定（单源）。
#[allow(dead_code)]
pub(crate) fn input_notify_ready(cfg: &ChannelConfig, ch: &dyn Channel) -> bool {
    !cfg.input_want_more
        && (ch.pending_input() > 0
            || !cfg.read_bytes.is_empty()
            || !cfg.read_chars.is_empty()
            || !cfg.read_pending.is_empty())
}

/// 解码读面的统一收束：EILSEQ 载荷裁决（阻塞即抛；非阻塞已产出 → 粘滞
/// 位 + 前缀返回）后，非阻塞 pipeline 通道在**本次已产出**时把同调用
/// 探测到的 EOF 留给下一次读（tclsh 流水线驱动的用户级 EOF 时序，
/// io-12.5）；文件/其他通道即时生效（io-36.5）。
pub(crate) fn finish_read_text_op(
    ch: &mut dyn Channel,
    cfg: &mut ChannelConfig,
    r: io::Result<usize>,
    out: &str,
    blocking: bool,
) -> io::Result<()> {
    finish_read_eilseq(ch, cfg, r, out, blocking)?;
    // 用户级 EOF 时序：非阻塞下**本次已产出**时，同调用探测到的 EOF 留给
    // 下一次读（tclsh pipeline/变换通道律——io-12.5、zlib-8.5）。
    let pipeline_like = ch.channel_type() == "pipe" || ch.zlib_transform_info().is_some();
    if !blocking && !out.is_empty() && ch.eof() && pipeline_like {
        ch.clear_at_eof();
    }
    // 已产出 = 消费型操作成功 → NEED_MORE_DATA 复位（oracle「some
    // operation is performed」律——下一次缓冲就绪面可再发）。
    if !out.is_empty() {
        cfg.input_want_more = false;
    }
    // 零产出 + 残字节持留（read_bytes 未成形尾 / read_pending CR 前瞻）
    // = NEED_MORE_DATA 置位（oracle ReadChars tclIO.c 6593 律：src 非空
    // 而零字符解出且无后续缓冲 → SetFlag——io-12.5/39.17 钉形：partial
    // utf-8 序列持留期间 readable 处理器不被定时面重发，timeout 面在
    // 300/500ms 窗内唯一）。EOF 残尾排空面不置位（read_bytes 排空中）。
    if out.is_empty() && !ch.eof() && (!cfg.read_bytes.is_empty() || !cfg.read_pending.is_empty()) {
        cfg.input_want_more = true;
    }
    Ok(())
}

/// 字节读面的收束：同一条 pipeline EOF 时序律（无编码判废面）。
pub(crate) fn finish_read_bytes_op(
    ch: &mut dyn Channel,
    cfg: &mut ChannelConfig,
    out_nonempty: bool,
    blocking: bool,
) {
    if !blocking && out_nonempty && ch.eof() && ch.channel_type() == "pipe" {
        ch.clear_at_eof();
    }
    // 已产出 = 消费型操作成功 → NEED_MORE_DATA 复位（文本面同律）。
    if out_nonempty {
        cfg.input_want_more = false;
    }
}

fn read_text_common(
    ch: &mut dyn Channel,
    cfg: &mut ChannelConfig,
    cap: usize,
) -> io::Result<String> {
    let enc = cfg.encoding.clone();
    let mut out = String::new();
    let blocking = cfg.blocking;
    let r = {
        let mut reader = ChannelReader::new(ch, cfg);
        reader.consume_saw_cr();
        if fast_read_ok(reader.cfg, &enc) {
            reader.text_read(&enc, cap, &mut out)
        } else {
            reader.text_slow(&enc, cap, &mut out).map(|_| 0)
        }
    };
    finish_read_text_op(ch, cfg, r, &out, blocking)?;
    Ok(out)
}

pub(crate) fn channel_read_chars_cfg(
    ch: &mut dyn Channel,
    cfg: &mut ChannelConfig,
    count: usize,
) -> io::Result<String> {
    // count=0 不触碰 at_eof（tclsh：read ch 0 不置 EOF）。
    if count == 0 {
        return Ok(String::new());
    }
    begin_read_op(ch, cfg, true)?;
    read_text_common(ch, cfg, count)
}

/// 读路径判废段收束（tclIO.c TclReadChars finish 律 2026-12-10）：
/// ENCODING_ERROR 且（本次无产出 或 阻塞）→ 立即 EILSEQ（载荷 =
/// 本次已解码前缀——read 命令的 -data 位）；非阻塞且已产出 → 粘滞位
/// 置 + 短读返回前缀（下次 read 入口报错）。
fn finish_read_eilseq(
    ch: &mut dyn Channel,
    cfg: &mut ChannelConfig,
    r: io::Result<usize>,
    out: &str,
    blocking: bool,
) -> io::Result<()> {
    match r {
        Ok(_) => Ok(()),
        Err(e) if e.raw_os_error() == Some(84) => {
            if !blocking && !out.is_empty() {
                cfg.input_encoding_error = true;
                ch.set_input_blocked(false);
                return Ok(());
            }
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                EilseqReadError {
                    partial: out.to_string(),
                },
            ))
        }
        Err(e) => Err(e),
    }
}

/// 拷贝读单块（oracle CopyData → DoReadChars(allowShortReads=true)
/// 半阻塞律，io-53.12.1 前台短读钉形）：首块照常（阻塞通道等首数据
/// = GetInput 阻塞语义）；此后仅在通道**仍立即可读**时续块——不可
/// 读 = CHANNEL_BLOCKED → 短读收束。无 poll 面（poll_readiness 返
/// None，文件类）不在此收束（满读语义保持）。慢路径逐字同律。
pub(crate) fn channel_read_copy_chunk_cfg(
    ch: &mut dyn Channel,
    cfg: &mut ChannelConfig,
    want: usize,
) -> io::Result<String> {
    // 同 read：[Bug 5adc350683] 不短路——清旗后由下层重判（eofchar
    // 命中面下一读仍在该字节处再命中，收束语义不变）。
    begin_read_op(ch, cfg, false)?;
    let mut out = String::new();
    let enc = cfg.encoding.clone();
    let mut reader = ChannelReader::new(ch, cfg);
    reader.consume_saw_cr();
    let fast = fast_read_ok(reader.cfg, &enc);
    loop {
        let done = out.chars().count();
        if done >= want {
            break;
        }
        if !out.is_empty() {
            #[cfg(feature = "net")]
            match reader.ch.poll_readiness(true, false) {
                Some(r) if !r.readable => break,
                _ => {}
            }
        }
        let before = out.len();
        if fast {
            reader.text_read_inner(&enc, want - done, 1, &mut out)?;
        } else {
            let n = reader.text_slow(&enc, 1, &mut out)?;
            let _ = n;
        }
        if out.len() == before {
            break; // EOF / EAGAIN（空产出收束）
        }
    }
    Ok(out)
}

/// 非阻塞 gets 的**门探**（非裁决）：held/窗口字节里是否存在可能的
/// 行界字节。有 → 落常规路径按 translation 精确裁决；无 → -1 HOLD。
/// （裁决权威仍是 line_read/line_slow，此处只决定走哪条路。）
fn line_gate_has_eol(bytes: &[u8], mode: &TranslationMode) -> bool {
    match mode {
        TranslationMode::Lf => bytes.contains(&b'\n'),
        TranslationMode::Cr => bytes.contains(&b'\r'),
        // auto：CR/LF 皆界；crlf：见界字符即走常规路径（孤立界字符
        // 由慢路径回推留内容）。
        TranslationMode::Auto | TranslationMode::CrLf => {
            bytes.contains(&b'\r') || bytes.contains(&b'\n')
        }
    }
}

/// 按通道 `-encoding`/`-translation` 读一整行（gets 用，返回不含行尾）。
///
/// gets 的行界由**原始字符流**上的 translation 模式决定（不是先翻译
/// 再按 LF 切）：
/// * lf    → 原始 LF 为界，CR 留在内容里；
/// * cr    → 原始 CR 为界，LF 留在内容里；
/// * crlf  → 原始 CRLF 为界，孤立 CR/LF 都留在内容里；
/// * auto  → CRLF、单独 CR、单独 LF 均为界（CRLF 算一个界）。
///
/// eofchar 也是行界（先于 translation 检查，tclsh 字节层）：命中且行
/// **非空** → 该行收束、EOF 置位；行**空** → EOF 形（gets 报 -1）。
pub(crate) fn channel_read_line_cfg(
    ch: &mut dyn Channel,
    cfg: &mut ChannelConfig,
) -> io::Result<Option<String>> {
    // [Bug 5adc350683]：EOF 后 gets 仍尝试读（新数据可读且清 eof）；
    // 真 EOF 由 line 机重判。EOF 面 = 非 blocked。
    if begin_read_op(ch, cfg, false)? {
        ch.set_input_blocked(false);
    }
    // INPUT_SAW_CR 跳位（gets 入口——**汇流前**）：held/read_bytes 或
    // 通道窗口的首字节 \n 消费一次（CRLF 跨缓冲界——io-29.36.2 钉形）。
    // 汇流把窗口搬空，reader 层的 consume_saw_cr 看到的 fill_buf 已空
    // ——跳位必须在汇流之前对两处缓冲判。
    if cfg.input_saw_cr {
        if !cfg.read_bytes.is_empty() {
            cfg.input_saw_cr = false;
            if cfg.read_bytes[0] == b'\n' {
                cfg.read_bytes.drain(..1);
            }
        } else {
            match ch.fill_buf() {
                Ok(buf) if !buf.is_empty() => {
                    cfg.input_saw_cr = false;
                    if buf[0] == b'\n' {
                        ch.buf_consume(1);
                    }
                }
                Ok(_) => {
                    cfg.input_saw_cr = false;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(_) => {
                    cfg.input_saw_cr = false;
                }
            }
        }
    }
    // X13/io-6.56（oracle FilterInputBytes 律 2026-12-09）：非阻塞
    // gets 先**汇流**——通道窗口可用字节全部并入 filter 缓冲
    // （read_bytes，自通道消耗 → poll 转静默 = readable 兴趣自动摘
    // 除），行装配只看合一队列（held+新数据内内联合并，无竞窗——
    // io-6.56 的 foobarbaz 律）。合流后无完整行界 → gets = -1、数据
    // HELD 不丢。真 EOF 不入 -1 门（残尾无行界也须按末行交出）。
    if !cfg.blocking && !ch.eof() {
        loop {
            match ch.fill_buf() {
                Ok(buf) if buf.is_empty() => break,
                Ok(buf) => {
                    cfg.read_bytes.extend_from_slice(buf);
                    let n = buf.len();
                    ch.buf_consume(n);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            }
        }
        if !line_gate_has_eol(&cfg.read_bytes, &cfg.translation_in) {
            // EOF 在汇流中落位（对端退出：fill_buf 空表 latch）→
            // 不入 -1 门——落常规路径交残尾/EOF -1（blocked 位由
            // EOF 面摘除，io-48.3 末事件 fb=0 钉形）。
            if !ch.eof() {
                // gets 无完整行 = blocked 面（`chan blocked` → 1，
                // 16.9 的 b=1 钉形）。CHANNEL_NEED_MORE_DATA 置位
                //（tclIO.c 8289-8306：合成定时重发面就此收手防热旋）。
                cfg.input_want_more = true;
                ch.set_input_blocked(true);
                return Ok(None);
            }
        }
        // 汇流读前探到 EOF 只是**预读观察**——Tcl 的 eof 旗在用户级
        // 读触底时才落（io-48.2：末行消费后 eof 仍 0，下一次 gets 才
        // 见 1；原形预读置位少一次事件）。仅当缓冲**含完整行界**时
        // 清旗（行机可继续消费）；无行界的尾巴必须保留 EOF——它正是
        // 「EOF 前最后一行」的收束信号（io-29.36.2 的 "3 line" 尾）。
        if ch.eof()
            && !cfg.read_bytes.is_empty()
            && line_gate_has_eol(&cfg.read_bytes, &cfg.translation_in)
        {
            ch.clear_at_eof();
        }
    }
    let enc = cfg.encoding.clone();
    let mode = cfg.translation_in;
    let mut reader = ChannelReader::new(ch, cfg);
    reader.consume_saw_cr();
    if fast_read_ok(reader.cfg, &enc) {
        // 行交出 = 本 gets **成功收束**——EWOULDBLOCK 残留位摘除
        // （io-48.3：fblocked 反映「上一次输入操作是否因无数据半途
        // 而止」——成功的 gets 不 blocked；慢路径末步的 EAGAIN 落位
        // 不得外泄）。
        let r = reader.line_read(&enc, mode);
        if matches!(&r, Ok(Some(_))) || (matches!(&r, Ok(None)) && ch.eof()) {
            ch.set_input_blocked(false);
        }
        // 行交出 = 本 gets 成功收束 → NEED_MORE_DATA 复位（oracle「some
        // operation is performed」律）；无行交出（-1）→ 置位同汇流门。
        cfg.input_want_more = !matches!(&r, Ok(Some(_)));
        return r;
    }
    let mut out = String::new();
    let mut saw = false;
    reader.line_slow(&enc, mode, &mut out, &mut saw)?;
    if !saw {
        if ch.eof() {
            ch.set_input_blocked(false);
        }
        cfg.input_want_more = true;
        return Ok(None);
    }
    // 行交出 = 本 gets 成功收束（blocked 位摘除，快路径同律）。
    ch.set_input_blocked(false);
    cfg.input_want_more = false;
    Ok(Some(out))
}

/// 按通道 `-encoding`/`-translation` 读到 EOF。
pub(crate) fn channel_read_all_cfg(
    ch: &mut dyn Channel,
    cfg: &mut ChannelConfig,
) -> io::Result<String> {
    // 粘滞位入口 + [Bug 5adc350683] 清旗后由下层重判（read 面同律）。
    begin_read_op(ch, cfg, true)?;
    read_text_common(ch, cfg, usize::MAX)
}

/// 读**翻译后的原始字节**（tclsh chan copy 同编码字节快路：EOL 翻译在
/// 编码之下生效——CRLF→LF 照做——但编码不解、输出侧翻译/编码不套，
/// 字节直通）。上限 `max` 字节；eofchar 在字节层检查（命中即置 EOF）。
///
/// 流水线状态衔接：先清 `read_chars`（此前字符路径的已解码积压——按
/// 同编码回编成字节），再清 `read_bytes`（解码前残字），然后直读。
/// 已知边界：CR 后紧跟非 ASCII 字节时回推字节以 char 暂存，跨管线
/// 续读的重建在此不保真（tclsh 的翻译在编码下无此缝）。
pub(crate) fn channel_read_translated_bytes_cfg(
    ch: &mut dyn Channel,
    cfg: &mut ChannelConfig,
    max: usize,
) -> io::Result<Vec<u8>> {
    if max == 0 {
        return Ok(Vec::new());
    }
    begin_read_op(ch, cfg, false)?;
    let blocking = cfg.blocking;
    let out = channel_read_translated_bytes_impl(ch, cfg, max)?;
    finish_read_bytes_op(ch, cfg, !out.is_empty(), blocking);
    Ok(out)
}

/// 取下一原始字节（回推优先，再解码残字，再 OS 读）。
fn next_raw_byte(
    ch: &mut dyn Channel,
    pending: &mut VecDeque<char>,
    raw: &mut VecDeque<u8>,
) -> io::Result<Option<u8>> {
    if let Some(c) = pending.pop_front() {
        if (c as u32) < 0x80 {
            return Ok(Some(c as u8));
        }
        // 非 ASCII 的 char 积压（字符路径推回的解码字符）：
        // 按当前编码出字节，多字节拆放回 raw 队列。
        let mut buf = [0u8; 4];
        let bs = c.encode_utf8(&mut buf).as_bytes().to_vec();
        let first = bs[0];
        for b in bs.into_iter().rev() {
            raw.push_front(b);
        }
        return Ok(Some(first));
    }
    if let Some(b) = raw.pop_front() {
        return Ok(Some(b));
    }
    let mut buf = [0u8; 1];
    if ch.read_bytes(&mut buf)? == 0 {
        ch.set_at_eof();
        Ok(None)
    } else {
        Ok(Some(buf[0]))
    }
}

fn channel_read_translated_bytes_impl(
    ch: &mut dyn Channel,
    cfg: &mut ChannelConfig,
    max: usize,
) -> io::Result<Vec<u8>> {
    // 快路径（前提同 fast_read_ok 的状态项）+ 实现支持块面：管线无
    // 残留时整片扫描；否则走原逐字节路径（不动）。
    if clean_read_state(cfg) {
        let fast = match ch.fill_buf() {
            Ok(_) => true,
            Err(e) if e.kind() == io::ErrorKind::Unsupported => false,
            Err(e) => return Err(e),
        };
        if fast {
            let mut reader = ChannelReader::new(ch, cfg);
            return reader.bytes_read(max);
        }
    }
    let mut out = Vec::new();
    // 1) 字符管线积压：按同编码回编（utf-8 é→c3a9 / latin1 é→e9）。
    if !cfg.read_chars.is_empty() {
        let s: String = cfg.read_chars.drain(..).collect();
        let enc = cfg.encoding.clone();
        let bytes = crate::encoding::encode_cont(&s, &enc, !cfg.enc_started);
        cfg.enc_started = true;
        out.extend_from_slice(&bytes[..bytes.len().min(max)]);
        if out.len() >= max {
            return Ok(out);
        }
    }
    // 2) 翻译回推/解码残字 + 新读字节，按字节层 EOL 翻译。
    let mode = cfg.translation_in;
    let eofc = cfg.eofchar_in;
    let lone_cr = if mode == TranslationMode::CrLf {
        b'\r'
    } else {
        b'\n'
    };
    let mut pending: VecDeque<char> = std::mem::take(&mut cfg.read_pending);
    let mut raw: VecDeque<u8> = cfg.read_bytes.drain(..).collect();
    loop {
        if out.len() >= max {
            break;
        }
        let Some(b) = next_raw_byte(ch, &mut pending, &mut raw)? else {
            break;
        };
        if Some(b as char) == eofc {
            // eofchar 字节吞掉、不进内容，EOF 置位。
            ch.set_at_eof();
            break;
        }
        match mode {
            TranslationMode::Lf => out.push(b),
            TranslationMode::Cr => out.push(if b == b'\r' { b'\n' } else { b }),
            TranslationMode::Auto | TranslationMode::CrLf => {
                if b != b'\r' {
                    out.push(b);
                    continue;
                }
                // CR 前瞻：下一字节 \n → 归一（crlf 保 \r\n）。
                let nxt = pending
                    .pop_front()
                    .map(|c| c as u32)
                    .filter(|v| *v < 0x80)
                    .map(|v| v as u8)
                    .or_else(|| raw.pop_front())
                    .or_else(|| {
                        let mut buf = [0u8; 1];
                        let n = ch.read_bytes(&mut buf).ok()?;
                        if n == 0 {
                            None
                        } else {
                            Some(buf[0])
                        }
                    });
                match nxt {
                    Some(b'\n') => {
                        // 输入侧 CRLF（与孤立 CR）一律归一为 \n（Auto 与
                        // CrLf 同；crlf 输出侧的展开是写路径的事）。
                        out.push(b'\n');
                    }
                    Some(other) => {
                        out.push(lone_cr);
                        if (other as u32) < 0x80 {
                            if other == eofc.map(|c| c as u8).unwrap_or(0) {
                                ch.set_at_eof();
                                break;
                            }
                            out.push(other);
                        } else {
                            raw.push_front(other);
                        }
                    }
                    None => out.push(lone_cr),
                }
            }
        }
    }
    // 剩余状态放回 cfg（跨调用续读）。
    cfg.read_pending = pending;
    cfg.read_bytes = raw.into();
    Ok(out)
}

// ═══════════════════════════════════════════════════════════════════════
//  Channel configuration (fconfigure)
// ═══════════════════════════════════════════════════════════════════════

/// End-of-line translation mode.
///
/// Tcl 的通道配置是**输入/输出两个独立模式**（fconfigure 可写
/// `{in out}` 二元组）；`Auto` 只出现在输入侧（CRLF 与单 CR 都归一为
/// LF），输出侧的 auto/platform 在设置时解析为平台默认
/// （unix lf / windows crlf）。`Binary` 在设置时解析为 lf + encoding
/// binary，不单独存储。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum TranslationMode {
    /// 输入：CRLF 与单 CR → LF；输出：平台默认（unix LF）。
    #[default]
    Auto,
    /// LF only（输入/输出都不改写）。
    Lf,
    /// CR+LF（输入 CRLF→LF；输出 LF→CRLF）。
    CrLf,
    /// CR only（输入 CR→LF；输出 LF→CR）。
    Cr,
}

impl TranslationMode {
    /// fconfigure 查询串（Auto 出现在输入侧时显示 auto）。
    pub fn query_str(self) -> &'static str {
        match self {
            TranslationMode::Auto => "auto",
            TranslationMode::Lf => "lf",
            TranslationMode::CrLf => "crlf",
            TranslationMode::Cr => "cr",
        }
    }
}

/// 平台默认 EOL（unix LF / windows CRLF）。
pub fn platform_translation() -> TranslationMode {
    if cfg!(windows) {
        TranslationMode::CrLf
    } else {
        TranslationMode::Lf
    }
}

/// Buffering strategy.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Buffering {
    #[default]
    Full,
    Line,
    None,
}

/// Per-channel configuration.
#[derive(Debug, Clone)]
pub struct ChannelConfig {
    /// 输入 EOL 翻译（默认 Auto：CRLF/CR → LF）。
    pub translation_in: TranslationMode,
    /// 输出 EOL 翻译（默认平台：unix LF / windows CRLF）。
    pub translation_out: TranslationMode,
    pub buffering: Buffering,
    pub buffer_size: usize,
    pub blocking: bool,
    pub encoding: String,
    /// 9.1 `fconfigure -profile`：replace/strict/tcl8（默认 strict——
    /// oracle 实测 2026-12-04）。行为面（io-12.10/13.13/13.14/
    /// io-bug-73bb42fb-1/75.x 家族 2026-12-10 落地）：strict → 判废段
    /// EILSEQ（读/写）；replace → 判废段逐字节 U+FFFD；tcl8 → 逐字节
    /// 值出字（EOF 未成形尾同律——oracle R-strict/-replace/-tcl8 钉形）。
    pub profile: String,
    /// INPUT_SAW_CR 位（tclIO.c 输入翻译律——b3977d199b 修后形，oracle
    /// io-29.36.1/.2 钉形 2026-12-10）：auto 翻译下**缓冲尾**的 \r 即行
    /// 界（不等后视字节——等 = QA 问答面死锁）；下次读/gets 入口若
    /// 首字节是 \n 则跳过一次（CRLF 跨缓冲界）。
    pub(crate) input_saw_cr: bool,
    /// CHANNEL_ENCODING_ERROR 粘滞位（tclIO.c TclReadChars 律 2026-12-10）：
    /// 非阻塞读在已产出字符后遇判废段 → 短读返回已转前缀 + 置位；下次
    /// read 入口见位 → 立即 EILSEQ（位清）。gets 不置/不清（oracle
    /// TclGetsObj 端复位；重遇判废段自然再错）。
    pub(crate) input_encoding_error: bool,
    /// Input end-of-file character (`fconfigure -eofchar`), if set.
    /// Tcl only allows non-NUL ASCII characters here.
    pub eofchar_in: Option<char>,
    /// Output end-of-file character (`fconfigure -eofchar`), if set.
    pub eofchar_out: Option<char>,
    /// 已解码但被 CR 前瞻回推的字符（跨 read/gets 调用保持）。
    pub(crate) read_pending: VecDeque<char>,
    /// 未成形的多字节输入尾巴。
    pub(crate) read_bytes: Vec<u8>,
    /// 解码器一次产出的多余字符（iconv 多字符输出）。
    pub(crate) read_chars: VecDeque<char>,
    /// 转义编码（iso2022-*）的当前子表状态（跨 read/gets 保持）。
    pub(crate) dec_state: u32,
    /// 输出编码是否已写过首串（E 编码的 init 只发一次）。
    pub(crate) enc_started: bool,
    /// 输出 stage 缓冲（tclIO.c `curOutPtr` 对应物）：编码 + EOL 翻译
    /// 后的待发字节。容量纪律 = `-buffersize`（满块隐式冲刷，溢出
    /// 字节留驻头部 = 8.x saved/safe 面）；显式排空点 = flush/seek/
    /// read/close 与 CheckFlush（line/none 缓冲的写末裁决）。
    pub(crate) out_stage: Vec<u8>,
    /// 后台拷贝兴趣位（B 面 io-53.3/53.4，oracle CopyData 的 channel
    /// handler 对应物）：bit1 = 源侧 readable 关注（拷贝进行中），
    /// bit2 = 目标侧 writable 关注。vwait/update 的可等面与 poll 集
    /// 由此承载（job 本身不是 fileevent 处理器脚本）。
    pub(crate) copy_watch: u8,
    /// CHANNEL_NEED_MORE_DATA 对应物（tclIO.c 8289-8306 注释律）：非
    /// 阻塞 gets 无完整行返回 -1 时置位——UpdateInterest 的合成定时
    /// 重发面（ChannelTimerProc）就此收手（fd 边沿不受影响），避免
    /// partial 行上的热旋；成功收束的 gets/read / 行状态 fconfigure
    /// 复位（oracle「until new data arrives or some operation is
    /// performed」）。
    pub(crate) input_want_more: bool,
    /// 半关死位（Tcl_CloseEx 文件族 EINVAL 面，chan-io-28.x oracle 钉形
    /// 2026-12-13）：close chan write 经 CloseWrite 置 CHANNEL_CLOSEDWRITE
    /// 后 close2Proc 报 EINVAL——侧旗不清，但后续显式 flush/写末隐式
    /// flush 恒报 `error (writing|flushing) "ch": invalid argument`
    ///（POSIX EINVAL），队列保留（整关时照常落地）。仅写侧有此位。
    pub(crate) write_flush_dead: bool,
}

/// `fileevent`/`chan event` 的当前脚本（X13：**per-interp 表项态**——
/// tclIO.c 的 scriptRecordPtr 挂在 interp 视角，不随共享通道本体走：
/// `interp share` 后各 interp 独立注册（oracle fe_iso 钉形））。本体
/// （ChanUnit.cfg）不含此二项——共享后 fconfigure 传播、处理器不传播。
#[derive(Default, Clone)]
pub(crate) struct ChanHandlers {
    pub(crate) read: String,
    pub(crate) write: String,
}

impl ChanHandlers {
    pub(crate) fn clear(&mut self) {
        self.read.clear();
        self.write.clear();
    }
}

/// 通道表的一个**表项**：通道本体（IO 机）+ 共享配置。tclIO.c 的
/// Channel+ChannelState 对应物——`interp share` 共享的是这个单元
/// （Rc 同一分配），引用计数即 `Rc::strong_count`；各 interp 的表各自
/// 持有自己的 Rc 克隆，最后一个克隆 detach 时本体析构（close 咽喉）。
pub(crate) struct ChanUnit {
    pub(crate) ch: Box<dyn Channel>,
    pub(crate) cfg: ChannelConfig,
}

pub(crate) type ChanCell = RefCell<ChanUnit>;
pub(crate) type ChanRef = Rc<ChanCell>;

impl ChannelConfig {
    /// 清空读取器的行/字节前瞻状态（换入新通道时用）。
    pub fn clear_read_state(&mut self) {
        self.read_pending.clear();
        self.read_bytes.clear();
        self.read_chars.clear();
        self.dec_state = 0;
        self.enc_started = false;
    }
}

impl Default for ChannelConfig {
    fn default() -> Self {
        ChannelConfig {
            translation_in: TranslationMode::Auto,
            translation_out: platform_translation(),
            buffering: Buffering::Full,
            buffer_size: 4096,
            blocking: true,
            encoding: "utf-8".to_string(),
            profile: "strict".to_string(),
            input_encoding_error: false,
            input_saw_cr: false,
            eofchar_in: None,
            eofchar_out: None,
            read_pending: VecDeque::new(),
            read_bytes: Vec::new(),
            read_chars: VecDeque::new(),
            dec_state: 0,
            enc_started: false,
            out_stage: Vec::new(),
            copy_watch: 0,
            input_want_more: false,
            write_flush_dead: false,
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  ChannelTable
// ═══════════════════════════════════════════════════════════════════════

/// Tcl/POSIX open 访问标志（tclIOUtil.c TclGetOpenMode 对应物）。
#[derive(Default, Clone, Copy, Debug)]
pub(crate) struct PosixAccess {
    pub(crate) read: bool,
    pub(crate) write: bool,
    append: bool,
    create: bool,
    truncate: bool,
    exclusive: bool,
    /// 通道尾随 seek-to-EOF（'a' 字母形与 APPEND 的 modeFlags |= 1）。
    pub seek_to_end: bool,
    binary: bool,
}

/// 访问串解析错误（tclIOUtil.c TclGetOpenMode 的错误面，逐形）：
/// * Illegal —— 字母简写形坏串：`illegal access mode "X"`；
/// * SplitList —— 模式**列表**本身坏（Tcl_SplitList 失败）：消息 =
///   列表解析错误原文，errorInfo 另附 `while processing …`；
/// * InvalidToken —— 未知旗标词：`invalid access mode "X": must be …`；
/// * BaseConflict —— 基模式冲突：`invalid access mode "X": modes …`；
/// * Repeated —— 旗标重复：`access mode "X" repeated`；
/// * NoBase —— 无基模式：`access mode must include either …`。
/// EC 全 TCL OPENMODE INVALID（NoBase 无 EC——oracle 实测 NONE）。
#[derive(Debug)]
pub(crate) enum AccessError {
    Illegal(String),
    SplitList(String),
    InvalidToken(String),
    BaseConflict(String),
    Repeated(String),
    NoBase,
}

impl AccessError {
    pub(crate) fn message(&self) -> String {
        match self {
            AccessError::Illegal(m) => format!("illegal access mode \"{}\"", m),
            AccessError::SplitList(m) => m.clone(),
            AccessError::InvalidToken(t) => format!(
                "invalid access mode \"{}\": must be APPEND, BINARY, CREAT, EXCL, NOCTTY, NONBLOCK, RDONLY, RDWR, TRUNC, or WRONLY",
                t
            ),
            AccessError::BaseConflict(t) => format!(
                "invalid access mode \"{}\": modes RDONLY, RDWR, and WRONLY cannot be combined",
                t
            ),
            AccessError::Repeated(t) => format!("access mode \"{}\" repeated", t),
            AccessError::NoBase =>
                "access mode must include either RDONLY, RDWR, or WRONLY".to_string(),
        }
    }

    /// EC 装载面（NoBase = 无 EC，oracle 实测 NONE）。
    pub(crate) fn has_ec(&self) -> bool {
        !matches!(self, AccessError::NoBase)
    }
}

/// 解析 open 访问串（tclIOUtil.c TclGetOpenMode 逐行对应）：
/// 首字节小写 = 字母简写形（r/w/a + `+`/`b`，至 3 字节、无相邻重复）；
/// 其余 = POSIX 旗标**列表**（Tcl_SplitList 语义）。
fn set_access_flag(flag: &mut bool, w: &str) -> Result<(), AccessError> {
    if *flag {
        return Err(AccessError::Repeated(w.to_string()));
    }
    *flag = true;
    Ok(())
}

pub(crate) fn parse_open_access(mode: &str) -> Result<PosixAccess, AccessError> {
    let bytes = mode.as_bytes();
    let illegal = || AccessError::Illegal(mode.to_string());
    if bytes.first().is_some_and(|c| c.is_ascii_lowercase()) {
        let mut acc = PosixAccess::default();
        match bytes[0] {
            b'r' => acc.read = true,
            b'w' => (acc.write, acc.create, acc.truncate) = (true, true, true),
            b'a' => (acc.write, acc.create, acc.append, acc.seek_to_end) = (true, true, true, true),
            _ => return Err(illegal()),
        }
        if bytes.len() > 3 {
            return Err(illegal());
        }
        for (i, &b) in bytes.iter().enumerate().skip(1) {
            if b == bytes[i - 1] {
                return Err(illegal());
            }
            match b {
                b'+' => (acc.read, acc.write, acc.append) = (true, true, false),
                b'b' => acc.binary = true,
                _ => return Err(illegal()),
            }
        }
        return Ok(acc);
    }
    let words =
        crate::value::parse_list_full(mode).map_err(|e| AccessError::SplitList(e.message))?;
    let mut acc = PosixAccess::default();
    let mut got_rw = false;
    for w in &words {
        let s = w.as_str();
        if matches!(s, "RDONLY" | "WRONLY" | "RDWR") {
            if got_rw {
                return Err(AccessError::BaseConflict(s.to_string()));
            }
            got_rw = true;
            acc.read = s != "WRONLY";
            acc.write = s != "RDONLY";
            continue;
        }
        match s {
            "APPEND" => {
                set_access_flag(&mut acc.append, s)?;
                acc.seek_to_end = true;
            }
            "CREAT" => set_access_flag(&mut acc.create, s)?,
            "EXCL" => set_access_flag(&mut acc.exclusive, s)?,
            "NOCTTY" | "NONBLOCK" => {}
            "TRUNC" => set_access_flag(&mut acc.truncate, s)?,
            "BINARY" => set_access_flag(&mut acc.binary, s)?,
            _ => return Err(AccessError::InvalidToken(s.to_string())),
        }
    }
    if !got_rw {
        return Err(AccessError::NoBase);
    }
    Ok(acc)
}

/// TCP client socket channel (`socket host port`) — a `TcpStream` with
/// the [`Channel`] surface.  rtcl names sockets `sock0`, `sock1`, …;
/// tclsh derives names from the channel struct pointer (`sock4a2b…`)
/// and is not reproducible (DIVERGENCES: socket).
///
/// `-async` = **socket 先建、连接后台化、完成惰性**：`socket -async` 即
/// 创 socket（非阻塞 connect 已发起，EINPROGRESS）——`-sockname` 立即可
/// 查（socket 已绑临时端口，tclsh 实测同）、`-peername` 在补齐连接前报
/// ENOTCONN。首次真实 I/O（flush 带 buffered 数据/读/peername）把连接
/// 补齐：poll(POLLOUT) + SO_ERROR——`-blocking 1` 语义（tclsh 文档：
/// async 通道 I/O 阻塞到连接完成）。补齐失败置 `failed` 终态：后续 I/O
/// 一律报 `socket is not connected`（EC POSIX ENOTCONN）——tclsh 的 async
/// 连接失败不保留原始拒因，状态即 ENOTCONN（实测：flush/gets/read 均
/// ENOTCONN、close 仍成功）。connecting 期间 puts 进 `out_buf`（tclsh
/// 的用户态写缓冲，-buffering full），flush/关通道才外送。
#[cfg(feature = "net")]
#[derive(Default)]
pub struct TcpChannel {
    stream: Option<std::net::TcpStream>,
    /// Channel access mode (Tcl_Channel mode flags).  Standard channels
    /// made from an inherited socket are read-only (stdin) or write-only
    /// (stdout/stderr); ordinary `socket` channels are RDWR.
    access_read: bool,
    access_write: bool,
    /// `-async`：connect 已发起、未补齐（poll/SO_ERROR 待定）。
    connecting: bool,
    /// 连接终态失败：所有 I/O 报 ENOTCONN（见上文）。
    failed: bool,
    /// async connect 失败留存的 SO_ERROR errno（`-error` 首次查询返回并清空）。
    last_error: Option<i32>,
    /// connecting 期间缓冲的写出（flush/关通道时外送）。
    out_buf: Vec<u8>,
    /// 预读块（P1：读一次系统调用进来一块，`fill_buf`/`read_bytes`
    /// 都从这里取；`in_pos` 是消费位）。
    in_buf: Vec<u8>,
    in_pos: usize,
    eof: bool,
    /// X13/chan-16.9：非阻塞读 EWOULDBLOCK 位（fblocked/pending 面）。
    would_block: bool,
    /// 半关位（Tcl_CloseEx → TcpClose2Proc shutdown 律；CloseChannelPart
    /// 成功后 ResetFlag 通道模式旗——单侧位，另一侧不受影响）。
    write_shut: bool,
    read_shut: bool,
}

/// getnameinfo 的主机名（127.0.0.1 → "localhost"——tclsh -peername/-sockname
/// 第二元素）。flags=0：反解失败自动落数字地址（与 tclsh 对未反解地址
/// 的行为一致）。串行化：getnameinfo 非线程安全（POSIX 明示）。
#[cfg(feature = "net")]
pub(crate) fn sock_hostname(addr: &std::net::SocketAddr) -> String {
    #[cfg(unix)]
    {
        use std::os::raw::c_char;
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _g = LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let (ss, len) = TcpChannel::sockaddr_storage(addr);
        let mut host = [0u8; 1025];
        let ptr = host.as_mut_ptr() as *mut c_char;
        let rc = unsafe {
            libc::getnameinfo(
                std::ptr::addr_of!(ss).cast(),
                len,
                ptr,
                host.len() as libc::socklen_t,
                std::ptr::null_mut(),
                0,
                0,
            )
        };
        if rc == 0 {
            let s = unsafe { std::ffi::CStr::from_ptr(ptr) };
            if let Ok(s) = s.to_str() {
                if !s.is_empty() {
                    return s.to_string();
                }
            }
        }
    }
    addr.ip().to_string()
}

#[cfg(feature = "net")]
fn tcp_read(stream: &mut std::net::TcpStream, eof: &mut bool, buf: &mut [u8]) -> io::Result<usize> {
    match io::Read::read(stream, buf) {
        Ok(0) => {
            *eof = true;
            Ok(0)
        }
        Ok(n) => Ok(n),
        // 对端关闭（服务端 close 带未读数据 → RST）：tclsh 把
        // ECONNRESET 读作 EOF（缓冲清空后返回 0），不抛错。
        Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {
            *eof = true;
            Ok(0)
        }
        Err(e) => Err(e),
    }
}

#[cfg(feature = "net")]
impl TcpChannel {
    pub fn new(stream: std::net::TcpStream) -> Self {
        Self::new_with_access(stream, true, true)
    }

    pub fn new_with_access(
        stream: std::net::TcpStream,
        access_read: bool,
        access_write: bool,
    ) -> Self {
        Self {
            stream: Some(stream),
            access_read,
            access_write,
            ..Default::default()
        }
    }

    /// `-async`：先建 socket（非阻塞 connect 发起），句柄立即返回。
    /// unix 走 raw socket（std 无未连接 TcpStream 构造面）；connect 立即
    /// 失败（如 DNS 拒绝）→ 建通道失败（tclsh 同：getaddrinfo 同步）。
    /// 非 unix 平台回落 std 阻塞连接（-async 退化为同步；native-only
    /// 特性，wasm 构建不含 net）。
    pub fn new_async(
        host: &str,
        port: u16,
        myaddr: Option<&str>,
        myport: Option<i32>,
    ) -> io::Result<Self> {
        #[cfg(unix)]
        {
            let stream = Self::connect_unix(host, port, myaddr, myport, true)?;
            let mut ch = Self::new_with_access(stream, true, true);
            ch.connecting = true;
            Ok(ch)
        }
        #[cfg(not(unix))]
        {
            let stream = std::net::TcpStream::connect((host, port))?;
            Ok(Self::new(stream))
        }
    }

    /// Resolve the local bind address for `socket -myaddr/-myport`:
    /// wildcard of the target's family when only -myport is given; the
    /// resolved myaddr in the matching family when -myaddr is given.
    #[cfg(unix)]
    fn client_bind_addr(
        target: &std::net::SocketAddr,
        myaddr: Option<&str>,
        myport: Option<i32>,
    ) -> io::Result<Option<std::net::SocketAddr>> {
        if myaddr.is_none() && myport.is_none() {
            return Ok(None);
        }
        let bind_port = myport.unwrap_or(0).clamp(0, 65535) as u16;
        let want_v4 = matches!(target, std::net::SocketAddr::V4(_));
        if let Some(host) = myaddr {
            let mut last = None;
            if let Ok(it) = std::net::ToSocketAddrs::to_socket_addrs(&(host, bind_port)) {
                for a in it {
                    if matches!(a, std::net::SocketAddr::V4(_)) == want_v4 {
                        return Ok(Some(a));
                    }
                    last = Some(a);
                }
            }
            if let Some(a) = last {
                return Ok(Some(a));
            }
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "no address for host",
            ));
        }
        Ok(Some(if want_v4 {
            std::net::SocketAddr::from(([0, 0, 0, 0], bind_port))
        } else {
            std::net::SocketAddr::from(([0u16; 8], bind_port))
        }))
    }

    #[cfg(unix)]
    fn sockaddr_storage(addr: &std::net::SocketAddr) -> (libc::sockaddr_storage, libc::socklen_t) {
        let mut ss: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
        let len = match addr {
            std::net::SocketAddr::V4(a) => {
                let sin = unsafe { &mut *(std::ptr::addr_of_mut!(ss) as *mut libc::sockaddr_in) };
                sin.sin_family = libc::AF_INET as libc::sa_family_t;
                sin.sin_port = a.port().to_be();
                sin.sin_addr = libc::in_addr {
                    s_addr: u32::from_ne_bytes(a.ip().octets()),
                };
                std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t
            }
            std::net::SocketAddr::V6(a) => {
                let sin6 = unsafe { &mut *(std::ptr::addr_of_mut!(ss) as *mut libc::sockaddr_in6) };
                sin6.sin6_family = libc::AF_INET6 as libc::sa_family_t;
                sin6.sin6_port = a.port().to_be();
                sin6.sin6_flowinfo = a.flowinfo();
                sin6.sin6_addr = libc::in6_addr {
                    s6_addr: a.ip().octets(),
                };
                sin6.sin6_scope_id = a.scope_id();
                std::mem::size_of::<libc::sockaddr_in6>() as libc::socklen_t
            }
        };
        (ss, len)
    }

    #[cfg(unix)]
    fn bind_fd(fd: i32, addr: &std::net::SocketAddr) -> io::Result<()> {
        let (ss, len) = Self::sockaddr_storage(addr);
        let rc = unsafe { libc::bind(fd, std::ptr::addr_of!(ss) as *const libc::sockaddr, len) };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// unix：socket() + connect()；`nonblock` 用 SOCK_NONBLOCK（EINPROGRESS
    /// 即后台连接）。`-myaddr`/`-myport` bind the client socket first; a bind
    /// failure (e.g. an address not assigned to this host) is returned
    /// synchronously, as tclsh does (socket-14.5).
    #[cfg(unix)]
    fn connect_unix(
        host: &str,
        port: u16,
        myaddr: Option<&str>,
        myport: Option<i32>,
        nonblock: bool,
    ) -> io::Result<std::net::TcpStream> {
        let addrs: Vec<std::net::SocketAddr> =
            std::net::ToSocketAddrs::to_socket_addrs(&(host, port))?.collect();
        if addrs.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "no address for host",
            ));
        }
        let mut last_err: Option<io::Error> = None;
        for addr in addrs {
            let bind_addr = Self::client_bind_addr(&addr, myaddr, myport)?;
            let sock_type = libc::SOCK_STREAM | if nonblock { libc::SOCK_NONBLOCK } else { 0 };
            let fd = unsafe { libc::socket(sock_family(&addr), sock_type, 0) };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            unsafe {
                libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            }
            if let Some(ba) = &bind_addr {
                let _ = setsockopt_bool(fd, libc::SOL_SOCKET, libc::SO_REUSEADDR, true);
                if let Err(e) = Self::bind_fd(fd, ba) {
                    unsafe { libc::close(fd) };
                    return Err(e);
                }
            }
            let (ss, len) = Self::sockaddr_storage(&addr);
            let rc = unsafe { libc::connect(fd, std::ptr::addr_of!(ss).cast(), len) };
            if rc < 0 {
                let e = io::Error::last_os_error();
                if nonblock && e.raw_os_error() == Some(libc::EINPROGRESS) {
                    return Ok(unsafe { std::net::TcpStream::from_raw_fd(fd) });
                }
                unsafe { libc::close(fd) };
                last_err = Some(e);
                continue;
            }
            return Ok(unsafe { std::net::TcpStream::from_raw_fd(fd) });
        }
        Err(last_err
            .unwrap_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no address for host")))
    }

    /// 连接补齐（connecting → connected）。阻塞语义：poll(POLLOUT) 至
    /// 可写（`-blocking 1` 下的 I/O 等连接完成）；SO_ERROR 非 0 → 置
    /// `failed` 终态并报 ENOTCONN（tclsh 不保留拒因）。补齐成功即
    /// 外送 connecting 期间缓冲的写出（tclsh：连接完成事件自动 flush
    /// 用户态写缓冲）。
    fn ensure_connected(&mut self) -> io::Result<()> {
        if self.failed {
            return Err(io::Error::from_raw_os_error(107)); // ENOTCONN
        }
        if !self.connecting {
            return Ok(());
        }
        #[cfg(unix)]
        {
            let fd = self.stream.as_ref().unwrap().as_raw_fd();
            if poll_once(fd, libc::POLLOUT, -1) < 0 {
                let e = io::Error::last_os_error();
                self.failed = true;
                self.connecting = false;
                return Err(e);
            }
            self.complete_connect()
        }
        #[cfg(not(unix))]
        {
            self.connecting = false;
            self.drain_out_buf()
        }
    }

    /// 连接完成核对（unix）：SO_ERROR 读取即状态转换——0 → connected
    /// 并外送缓冲写出；非 0 → failed 终态（报 ENOTCONN，不保留拒因）。
    /// 事件泵（poll 就绪后）与阻塞补齐（poll(-1) 后）共用。
    #[cfg(unix)]
    fn complete_connect(&mut self) -> io::Result<()> {
        let fd = self.stream.as_ref().unwrap().as_raw_fd();
        self.connecting = false;
        if let Some(err) = sock_so_error(fd) {
            // tclsh：async 连接失败置未连接，但 SO_ERROR 留给 `-error` 首次查询取走。
            self.failed = true;
            self.last_error = Some(err);
            return Err(io::Error::from_raw_os_error(107)); // ENOTCONN
        }
        // 恢复阻塞模式（-blocking 1 的通道语义）。
        let _ = set_fd_blocking(fd, true);
        self.drain_out_buf()
    }

    /// 非阻塞连接状态核对（`-connecting` 查询面）：poll(100ms) 看内核
    /// 态——就绪即补齐（完成/置 failed）。tclsh 的 async 连接由后台事件
    /// 推进、-connecting 反映当前进度；rtcl 无后台事件，以有界探测近似
    /// （回环上拒连/完成都是微秒级，实测 tclsh -connecting 立即为 0）。
    /// 真网络慢连接仍在窗口内报 1——语义保持。
    fn poll_connecting(&mut self) -> bool {
        #[cfg(unix)]
        if self.connecting && poll_once(self.stream_fd().unwrap_or(-1), libc::POLLOUT, 100) > 0 {
            let _ = self.ensure_connected();
        }
        self.connecting
    }

    /// 外送 connecting 期间缓冲的写出。
    fn drain_out_buf(&mut self) -> io::Result<()> {
        if self.out_buf.is_empty() {
            return Ok(());
        }
        let buf = std::mem::take(&mut self.out_buf);
        let mut off = 0;
        while off < buf.len() {
            let n = io::Write::write(self.stream.as_mut().unwrap(), &buf[off..])?;
            if n == 0 {
                return Err(write_zero_err());
            }
            off += n;
        }
        Ok(())
    }

    /// 真实 flush（trait flush 的内核：补连接 + 弃缓冲语义在其外壳）。
    fn do_flush(&mut self) -> io::Result<()> {
        if self.failed {
            return Err(io::Error::from_raw_os_error(107)); // ENOTCONN
        }
        self.ensure_connected()?;
        io::Write::flush(self.stream.as_mut().unwrap())
    }

    #[cfg(unix)]
    fn stream_fd(&self) -> Option<std::os::fd::RawFd> {
        self.stream.as_ref().map(|s| s.as_raw_fd())
    }
}

#[cfg(all(feature = "net", unix))]
impl SockOptTarget for TcpChannel {
    fn opt_fd(&self) -> Option<std::os::fd::RawFd> {
        self.stream_fd()
    }
    fn opt_fds(&self) -> Vec<std::os::fd::RawFd> {
        self.stream_fd().into_iter().collect()
    }
    fn opt_disabled(&self) -> bool {
        self.failed
    }
}

#[cfg(feature = "net")]
impl Channel for TcpChannel {
    fn read_bytes(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.ensure_connected()?;
        // 预读块优先（与 fill_buf 同一缓冲，顺序不能乱）。
        if self.in_pos < self.in_buf.len() {
            let n = (self.in_buf.len() - self.in_pos).min(buf.len());
            buf[..n].copy_from_slice(&self.in_buf[self.in_pos..self.in_pos + n]);
            self.buf_consume(n);
            return Ok(n);
        }
        tcp_read(self.stream.as_mut().unwrap(), &mut self.eof, buf)
    }
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        self.ensure_connected()?;
        if self.in_pos >= self.in_buf.len() {
            self.in_buf.clear();
            self.in_pos = 0;
            self.in_buf.resize(READ_CHUNK, 0);
            match tcp_read(
                self.stream.as_mut().unwrap(),
                &mut self.eof,
                &mut self.in_buf,
            ) {
                Ok(n) => {
                    self.in_buf.truncate(n);
                    self.would_block = false;
                }
                Err(e) => {
                    self.in_buf.clear();
                    // X13/sockev（oracle 16.9 律 2026-12-08）：非阻塞
                    // 通道的 EWOULDBLOCK = 现无数据（非 EOF）——空表
                    // 返回，gets = -1/blocked（would_block 位落），eof
                    // 位不落。
                    if e.kind() == io::ErrorKind::WouldBlock {
                        self.would_block = true;
                        return Ok(&[]);
                    }
                    self.would_block = false;
                    return Err(e);
                }
            }
        }
        Ok(&self.in_buf[self.in_pos..])
    }
    fn buf_consume(&mut self, n: usize) {
        if n == 0 {
            return;
        }
        self.in_pos = (self.in_pos + n).min(self.in_buf.len());
        if self.in_pos >= self.in_buf.len() {
            self.in_buf.clear();
            self.in_pos = 0;
        }
    }
    fn read_line(&mut self) -> io::Result<Option<String>> {
        self.ensure_connected()?;
        let mut line = String::new();
        let mut b = [0u8; 1];
        loop {
            if self.read_bytes(&mut b)? == 0 {
                self.eof = true;
                return Ok((!line.is_empty()).then_some(line));
            }
            if b[0] == b'\n' {
                if line.ends_with('\r') {
                    line.pop();
                }
                return Ok(Some(line));
            }
            line.push(b[0] as char);
        }
    }
    fn read_all(&mut self) -> io::Result<String> {
        self.ensure_connected()?;
        let s = read_all_string(self.stream.as_mut().unwrap())?;
        self.eof = true;
        Ok(s)
    }
    fn write_bytes(&mut self, data: &[u8]) -> io::Result<usize> {
        // 连接未补齐/已失败：puts 只入 out_buf 并报成功（tclsh：
        // -buffering full 的 socket puts 进用户态缓冲即成功——实测 async
        // 死路 puts 仍 rc=0，flush 才触 ENOTCONN）。
        if self.failed || self.connecting {
            self.out_buf.extend_from_slice(data);
            return Ok(data.len());
        }
        io::Write::write(self.stream.as_mut().unwrap(), data)
    }
    fn flush(&mut self) -> io::Result<()> {
        // tclsh：写缓冲为空的 flush 是 no-op——连接中/已失败都报成功
        //（实测：死路第一次 flush 触错并弃缓冲，第二次 flush 空缓冲
        // rc=0）。带缓冲才补连接并外送；失败即弃缓冲（tclsh 同）。
        if self.out_buf.is_empty() && (self.connecting || self.failed) {
            return Ok(());
        }
        let r = self.do_flush();
        if r.is_err() {
            self.out_buf.clear();
        }
        r
    }
    channel_methods! {
        // tclsh：socket 通道驱动无 SeekProc，Tcl_Seek 报 EINVAL
        //（区别于文件/管道的真实 lseek 失败 ESPIPE）。
        fn seek(&mut self, _whence: io::SeekFrom) -> io::Result<u64> { Err(io::Error::from_raw_os_error(22)) }
        fn tell(&mut self) -> io::Result<u64> { Err(io::Error::from_raw_os_error(22)) }
        fn eof(&self) -> bool { self.eof }
        fn set_at_eof(&mut self) { self.eof = true }
        fn clear_at_eof(&mut self) { self.eof = false }
        fn is_readable(&self) -> bool { self.access_read && !self.read_shut }
        fn is_writable(&self) -> bool { self.access_write && !self.write_shut }
        fn channel_type(&self) -> &'static str { "tcp" }
        fn sock_local_addr(&self) -> Option<io::Result<std::net::SocketAddr>> { self.stream.as_ref().map(|s| s.local_addr()) }
        fn flush_deferred(&self) -> bool { self.connecting || self.failed }
        fn sock_connecting(&mut self) -> Option<bool> { Some(self.poll_connecting()) }
        fn input_blocked(&self) -> bool { self.would_block }
        fn set_input_blocked(&mut self, blocked: bool) { self.would_block = blocked }
        fn pending_input(&self) -> usize { self.in_buf.len().saturating_sub(self.in_pos) }
        fn sock_local_addrs(&self) -> Option<io::Result<Vec<std::net::SocketAddr>>> { self.stream.as_ref().map(|s| s.local_addr().map(|a| vec![a])) }
        #[cfg(all(feature = "net", unix))]
        fn watch_fds(&self) -> Vec<std::os::fd::RawFd> { self.stream.as_ref().map(|s| vec![s.as_raw_fd()]).unwrap_or_default() }
    }
    fn close(mut self: Box<Self>) -> io::Result<()> {
        // 关通道外送连接期间的缓冲（tclsh close 前隐式 flush；flush 错误
        // 在 close 面被吞）。Nothing buffered → nothing to wait for: the
        // pending connection is dropped and `close` returns at once, as in
        // tclsh.  It used to wait for the connection here in both cases,
        // and on a `-async` socket to an unreachable host that is the
        // kernel's own connect timeout — minutes — for a `close` (tclsh:
        // 0ms).  With output buffered a blocking channel does wait for the
        // connection, in tclsh as here.
        if !self.failed && self.connecting && self.out_buf.is_empty() {
            self.failed = true;
            self.connecting = false;
            self.stream = None;
        }
        if self.failed && !self.out_buf.is_empty() {
            // Failed async connect with unwritten buffered output: the
            // implicit close flush reports ENOTCONN (socket-14.11).
            self.out_buf.clear();
            return Err(io::Error::from_raw_os_error(107));
        }
        if !self.failed && self.connecting {
            self.ensure_connected()?;
        }
        if !self.failed && !self.out_buf.is_empty() {
            // close 前隐式全量 flush：先把 fd 切回阻塞（tclsh CloseChannel
            // 的 FlushChannel 等待排空——io-29.34 非阻塞 socket 9000 行
            // close 后对端须收全），再排空溢出队列。
            if let Some(r) = self.set_sock_blocking(true) {
                r?;
            }
            self.drain_out_buf()?;
        }
        Ok(())
    }
    #[cfg(unix)]
    fn dup_for_child(&mut self, _write: bool) -> io::Result<Option<std::os::fd::OwnedFd>> {
        // A connecting socket is waited for here: the child writes to it.
        self.ensure_connected()?;
        let stream = self
            .stream
            .as_ref()
            .ok_or_else(|| io::Error::from_raw_os_error(107))?;
        dup_raw(stream.as_raw_fd()).map(Some)
    }
    fn close_side(&mut self, write: bool) -> io::Result<()> {
        // Tcl_CloseEx → TcpClose2Proc：shutdown 单侧（SHUT_WR/SHUT_RD）。
        // 对端收到半关（写侧 = EOF 序列），本侧继续可用；再经
        // CloseChannelPart 成功路径的模式旗清位（is_readable/is_writable）。
        if let Some(s) = self.stream.as_ref() {
            #[cfg(unix)]
            {
                let how = if write { libc::SHUT_WR } else { libc::SHUT_RD };
                if unsafe { libc::shutdown(s.as_raw_fd(), how) } < 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            #[cfg(not(unix))]
            {
                let _ = (s, write);
                return Err(io::Error::from_raw_os_error(22));
            }
        }
        if write {
            self.write_shut = true
        } else {
            self.read_shut = true
        };
        Ok(())
    }
    fn sock_peer_addr(&mut self) -> Option<io::Result<std::net::SocketAddr>> {
        match self.ensure_connected() {
            Ok(()) => self.stream.as_ref().map(|s| s.peer_addr()),
            Err(e) => Some(Err(e)),
        }
    }
    fn sock_error(&mut self) -> Option<Option<io::Error>> {
        if let Some(errno) = self.last_error.take() {
            return Some(Some(io::Error::from_raw_os_error(errno)));
        }
        #[cfg(unix)]
        if let Some(e) = self
            .stream
            .as_ref()
            .and_then(|s| getsockopt_error(s.as_raw_fd()))
        {
            return Some(Some(e));
        }
        Some(None)
    }
    sock_bool_opts! {
        (sock_keepalive, set_sock_keepalive, libc::SOL_SOCKET, libc::SO_KEEPALIVE);
        (sock_nodelay, set_sock_nodelay, libc::IPPROTO_TCP, libc::TCP_NODELAY);
    }

    fn unread_bytes(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        self.in_buf = data.to_vec();
        self.in_pos = 0;
        self.eof = false;
        self.would_block = true;
    }
    fn set_sock_blocking(&mut self, enable: bool) -> Option<io::Result<()>> {
        #[cfg(unix)]
        if !self.opt_disabled() {
            return Some(
                self.opt_fd()
                    .map_or(Ok(()), |fd| set_fd_blocking(fd, enable)),
            );
        }
        let _ = enable;
        Some(Ok(()))
    }

    /// 就绪探测（事件泵）：connecting 先行核对（完成/failed 状态转换——
    /// 就绪事件驱动的连接补齐），connected 后按关注面 poll(0)。
    #[cfg(feature = "net")]
    fn poll_readiness(&mut self, want_read: bool, want_write: bool) -> Option<Readiness> {
        #[cfg(not(unix))]
        {
            let _ = (want_read, want_write);
            return None;
        }
        #[cfg(unix)]
        {
            let fd = self.stream.as_ref()?.as_raw_fd();
            if self.connecting {
                // 就绪核对（POLLOUT/POLLERR/HUP 即连接结论落地）。
                let rc = poll_once(fd, libc::POLLOUT, 0);
                if rc > 0 {
                    let _ = self.complete_connect();
                }
                if self.connecting {
                    // 仍在连：无事件。
                    return Some(Readiness::default());
                }
            }
            if self.failed {
                // 失败通道 POLLERR 永真（tclsh：失败后 writable 处理器持续
                // 就绪——探针 oracle_pin9 dead-fires=87641 钉形）。  The
                // failed-connect readable edge also wakes readable handlers
                // (Tcl bug 581937ab1e, socket-14.14): the handler's gets then
                // reports ENOTCONN.
                return Some(Readiness {
                    readable: want_read,
                    writable: want_write,
                });
            }
            let events = poll_events(want_read, want_write);
            if events == 0 {
                return Some(Readiness::default());
            }
            let re = poll_revents(fd, events);
            Some(Readiness {
                readable: re & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0,
                writable: re & (libc::POLLOUT | libc::POLLERR | libc::POLLHUP) != 0,
            })
        }
    }
}

#[cfg(all(feature = "net", unix))]
fn sock_so_error(fd: std::os::fd::RawFd) -> Option<libc::c_int> {
    let mut err: libc::c_int = 0;
    let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_ERROR,
            &mut err as *mut _ as *mut libc::c_void,
            &mut len,
        );
    }
    (err != 0).then_some(err)
}

#[cfg(all(feature = "net", unix))]
fn getsockopt_error(fd: std::os::fd::RawFd) -> Option<io::Error> {
    sock_so_error(fd).map(io::Error::from_raw_os_error)
}

#[cfg(all(feature = "net", unix))]
fn getsockopt_bool(
    fd: std::os::fd::RawFd,
    level: libc::c_int,
    optname: libc::c_int,
) -> io::Result<bool> {
    let mut val: libc::c_int = 0;
    let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            fd,
            level,
            optname,
            &mut val as *mut _ as *mut libc::c_void,
            &mut len,
        )
    };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(val != 0)
    }
}

#[cfg(all(feature = "net", unix))]
fn setsockopt_bool(
    fd: std::os::fd::RawFd,
    level: libc::c_int,
    optname: libc::c_int,
    enable: bool,
) -> io::Result<()> {
    let val: libc::c_int = if enable { 1 } else { 0 };
    let rc = unsafe {
        libc::setsockopt(
            fd,
            level,
            optname,
            &val as *const _ as *const libc::c_void,
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// `socket -server` 侦听通道：每地址族一个侦听 fd（tclsh 9.1 wildcard
/// 同时侦听 v4+v6；TclCreateSocketAddress 的 v4 先 v6 后排序保持）。
/// 不可读写（is_readable/is_writable=false——fileevent "channel is not
/// readable/writable"、gets/puts "wasn't opened for …" 面由此免费）；
/// accept 就绪由事件泵 poll(POLLIN) 驱动（tclsh：无事件循环就不
/// accept——server sockets depend on the Tcl event mechanism）。
#[cfg(feature = "net")]
pub struct TcpServerChannel {
    listeners: Vec<std::net::TcpListener>,
}

#[cfg(feature = "net")]
impl TcpServerChannel {
    pub fn new(listeners: Vec<std::net::TcpListener>) -> Self {
        Self { listeners }
    }
}

#[cfg(all(feature = "net", unix))]
impl SockOptTarget for TcpServerChannel {
    fn opt_fd(&self) -> Option<std::os::fd::RawFd> {
        self.listeners.first().map(|l| l.as_raw_fd())
    }
    fn opt_fds(&self) -> Vec<std::os::fd::RawFd> {
        self.listeners.iter().map(|l| l.as_raw_fd()).collect()
    }
}

#[cfg(feature = "net")]
impl Channel for TcpServerChannel {
    // listeners drop on close (tclsh: closing the server channel stops
    // accept; established connections are independent channels).
    channel_meta_ok!("tcp-server", false, false, false);
    channel_methods! {
        fn read_bytes(&mut self, _buf: &mut [u8]) -> io::Result<usize> { Err(io::Error::from_raw_os_error(107)) }
        fn read_line(&mut self) -> io::Result<Option<String>> { Err(io::Error::from_raw_os_error(107)) }
        fn read_all(&mut self) -> io::Result<String> { Err(io::Error::from_raw_os_error(107)) }
        fn write_bytes(&mut self, _data: &[u8]) -> io::Result<usize> { Err(io::Error::from_raw_os_error(107)) }
        // tclsh：socket 通道驱动无 SeekProc，Tcl_Seek 报 EINVAL。
        fn seek(&mut self, _whence: io::SeekFrom) -> io::Result<u64> { Err(io::Error::from_raw_os_error(22)) }
        fn tell(&mut self) -> io::Result<u64> { Err(io::Error::from_raw_os_error(22)) }
        // tclsh：-peername not supported by server sockets——实测报
        // can't get peername: transport endpoint is not connected
        //（EC POSIX ENOTCONN）。
        fn sock_peer_addr(&mut self) -> Option<io::Result<std::net::SocketAddr>> { Some(Err(io::Error::from_raw_os_error(107))) }
        #[cfg(all(feature = "net", unix))]
        fn watch_fds(&self) -> Vec<std::os::fd::RawFd> { self.listeners.iter().map(|l| l.as_raw_fd()).collect() }
    }
    fn sock_local_addrs(&self) -> Option<io::Result<Vec<std::net::SocketAddr>>> {
        // 逐侦听 fd 一组（v4 先 v6 后）；wildcard 绑定出
        // `0.0.0.0 0.0.0.0 PORT :: :: PORT` 六元组（tclsh 9.1 同）。
        Some(self.listeners.iter().map(|l| l.local_addr()).collect())
    }
    fn sock_error(&mut self) -> Option<Option<io::Error>> {
        #[cfg(unix)]
        if let Some(l) = self.listeners.first() {
            if let Some(e) = getsockopt_error(l.as_raw_fd()) {
                return Some(Some(e));
            }
        }
        Some(None)
    }
    sock_bool_opts! {
        (sock_keepalive, set_sock_keepalive, libc::SOL_SOCKET, libc::SO_KEEPALIVE);
        (sock_nodelay, set_sock_nodelay, libc::IPPROTO_TCP, libc::TCP_NODELAY);
    }

    /// accept 就绪探测：任一侦听 fd POLLIN 即 readable。
    #[cfg(all(feature = "net", unix))]
    fn poll_readiness(&mut self, _want_read: bool, _want_write: bool) -> Option<Readiness> {
        let readable = self
            .listeners
            .iter()
            .any(|l| poll_once(l.as_raw_fd(), libc::POLLIN, 0) > 0);
        Some(Readiness {
            readable,
            writable: false,
        })
    }
    /// accept 全部待决连接（侦听 fd 是 NONBLOCK——backlog 排空靠
    /// WouldBlock 收口）。accept 落地的 fd 继承 NONBLOCK（Linux），先
    /// 恢复阻塞（TcpChannel 的同步 I/O 语义）。
    fn accept_pending(&mut self) -> Vec<io::Result<(std::net::TcpStream, std::net::SocketAddr)>> {
        let mut out = Vec::new();
        for l in &mut self.listeners {
            loop {
                match l.accept() {
                    Ok((stream, addr)) => {
                        let _ = set_fd_blocking(stream.as_raw_fd(), true);
                        out.push(Ok((stream, addr)));
                    }
                    Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) => {
                        out.push(Err(e));
                        break;
                    }
                }
            }
        }
        out
    }
}

/// `socket` 建通道失败面（tclsh 8.6.17 实测分形）：
/// - `value_error`：端口非整数且非服务名——消息 `expected integer but
///   got "<raw>"`（无 couldn't 前缀），EC `TCL VALUE INTEGER`；
/// - 越界/负端口：message 自带 `couldn't open socket: …` 前缀，EC NONE；
/// - 连接层（拒绝/DNS）：`os` 带 io::Error——`couldn't open socket:
///   <strerror>`，EC POSIX 随 errno（DNS 无 errno → EC NONE）。
///
/// `value_number`：**server 侧**端口解析形（tclsh Tcl_OpenTcpServerEx
/// 覆写 TclSockGetPort 的结果为 "invalid port number"，EC 保留
/// Tcl_GetInt 的 `TCL VALUE NUMBER`；越界整数消息同覆写、EC NONE）。
#[cfg(feature = "net")]
pub struct SocketOpenError {
    pub message: String,
    pub value_error: bool,
    /// server 侧：EC 取 TCL VALUE NUMBER（9.1 钉形）。
    pub value_number: bool,
    pub os: Option<io::Error>,
}

#[cfg(feature = "net")]
impl SocketOpenError {
    fn new_msg(message: String) -> Self {
        Self {
            message,
            value_error: false,
            value_number: false,
            os: None,
        }
    }

    fn value_error(message: String) -> Self {
        Self {
            value_error: true,
            ..Self::new_msg(message)
        }
    }

    fn from_os(os: io::Error) -> Self {
        Self {
            os: Some(os),
            ..Self::new_msg(String::new())
        }
    }
}

#[cfg(feature = "net")]
impl std::fmt::Display for SocketOpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// Tcl_MakeFileChannel's fd-type deduction for standard channels: on
/// Unix, an AF_INET/AF_INET6 socket becomes a tcp channel (so
/// `chan configure stdin -peername` works when a socket is inherited as
/// stdin, e.g. `open "|cmd <@$sock" r`); every other fd stays the
/// regular OsStdin/OsStdout/OsStderr channel.  The socket fd is dup'd so
/// the table owns its handle independently of the original std fd.
#[cfg(all(unix, feature = "net"))]
fn wrap_std_inet_socket(
    fd: i32,
    readable: bool,
    writable: bool,
    default: impl FnOnce() -> Box<dyn Channel>,
) -> Box<dyn Channel> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut st) } != 0 {
        return default();
    }
    if (st.st_mode & libc::S_IFMT) != libc::S_IFSOCK {
        return default();
    }
    let mut ss: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
    if unsafe {
        libc::getsockname(
            fd,
            std::ptr::addr_of_mut!(ss) as *mut libc::sockaddr,
            &mut len,
        )
    } != 0
    {
        return default();
    }
    let family = ss.ss_family as i32;
    if family != libc::AF_INET && family != libc::AF_INET6 {
        return default();
    }
    let Ok(dup) = dup_raw(fd) else {
        return default();
    };
    use std::os::fd::FromRawFd;
    use std::os::fd::IntoRawFd;
    let raw = dup.into_raw_fd();
    let stream = unsafe { std::net::TcpStream::from_raw_fd(raw) };
    Box::new(TcpChannel::new_with_access(stream, readable, writable))
}

#[cfg(not(all(unix, feature = "net")))]
fn wrap_std_inet_socket(
    _fd: i32,
    _readable: bool,
    _writable: bool,
    default: impl FnOnce() -> Box<dyn Channel>,
) -> Box<dyn Channel> {
    default()
}

pub struct ChannelTable {
    /// 表项 = Rc<RefCell<ChanUnit>>（X13 共享通道模型：本体跨 interp
    /// 表共享——tcl 的 per-interp Tcl_ChannelTable + 引用计数共享
    /// ChannelState 对应物；`interp share`/`transfer` 搬运的就是 Rc）。
    /// config 随本体（ChanUnit.cfg）——共享后 fconfigure 传播（oracle
    /// 钉形）。
    channels: HashMap<ChannelId, ChanRef>,
    /// `fileevent`/`chan event` 当前脚本（**per-表项**——不随共享本体
    /// 走，tcl scriptRecordPtr 的 interp 视角对应物）。
    handlers: HashMap<ChannelId, ChanHandlers>,
    /// 文件通道的**打开路径**（fconfigure -stat 的实值面——iocmd-13.12
    /// 钉形；非文件通道缺席 = 零值定形列表）。
    paths: HashMap<ChannelId, String>,
    /// 系统编码（`encoding system`）：新开通道的默认 `-encoding`。
    pub system_encoding: String,
    /// Whether standard-channel encodings were bound by channel-table use.
    std_encoding_locked: bool,
    /// `encoding dirs` 的值。
    pub encoding_dirs: String,
    /// Registration order of live channels (`chan names` is not sorted —
    /// tclsh reports channels in creation order).
    order: Vec<ChannelId>,
    /// std 三件套显式关闭后的空槽旗（tclIO.c Tcl_CreateChannel 律
    /// 2026-12-10：「Install this channel in the first empty standard
    /// channel slot, if the channel was previously closed explicitly」
    /// ——io-14.3/14.4/14.8/14.9/20.5 家族）：[stdin, stdout, stderr]。
    /// 置位后**下一个新建通道**接管该 std 槽位（含槽位名——open 的
    /// 返回值即 "stdin"/"stdout"/"stderr"）。
    std_freed: [bool; 3],
    /// Counter for reflected channel handles (`chan create` → `rc0`, `rc1`, ...).
    refl_counter: u32,
    /// Counter for transform handles (`chan push` → `rt0`, `rt1`, ...).
    trans_counter: u32,
}

impl Default for ChannelTable {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ChannelTable {
    /// Closing the interpreter must not leave file descriptors open or
    /// pipe children unreaped.  `close` runs each channel's own close
    /// (FileChannel flush/close, PipeChannel drops the pipes and waits);
    /// reflected/transform finalizers still require the interpreter and
    /// are handled by explicit `close`, not here.  共享本体（Rc 计数
    /// >1）只摘本表项——末引用方才析构（X13 单咽喉）。
    fn drop(&mut self) {
        let ids: Vec<ChannelId> = self.channels.keys().cloned().collect();
        for id in &ids {
            global_names_remove(id);
        }
        for id in ids {
            let _ = self.close_with(&id, true);
        }
    }
}

#[cfg(all(feature = "net", unix))]
fn bound_port(fd: i32) -> u16 {
    let mut ss: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of_val(&ss) as libc::socklen_t;
    if unsafe { libc::getsockname(fd, std::ptr::addr_of_mut!(ss).cast(), &mut len) } != 0 {
        return 0;
    }
    let p = unsafe {
        if ss.ss_family as libc::c_int == libc::AF_INET {
            (*(std::ptr::addr_of!(ss) as *const libc::sockaddr_in)).sin_port
        } else {
            (*(std::ptr::addr_of!(ss) as *const libc::sockaddr_in6)).sin6_port
        }
    };
    u16::from_be(p)
}

#[cfg(all(feature = "net", unix))]
fn bind_listener(
    sa: &std::net::SocketAddr,
    port_n: u16,
    chosenport: &mut u16,
    backlog: i32,
    reuseaddr: bool,
    reuseport: bool,
) -> Result<std::net::TcpListener, (bool, u8, i32)> {
    let last = |e: io::Error| e.raw_os_error().unwrap_or(0);
    let family = sock_family(sa);
    let sock_flags = libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC;
    let fd = unsafe { libc::socket(family, sock_flags, 0) };
    if fd < 0 {
        return Err((false, 1, last(io::Error::last_os_error())));
    }
    if reuseaddr {
        let _ = setsockopt_bool(fd, libc::SOL_SOCKET, libc::SO_REUSEADDR, true);
    }
    if reuseport {
        let _ = setsockopt_bool(fd, libc::SOL_SOCKET, libc::SO_REUSEPORT, true);
    }
    if family == libc::AF_INET6 {
        let _ = setsockopt_bool(fd, libc::IPPROTO_IPV6, libc::IPV6_V6ONLY, true);
    }
    let mut sa = *sa;
    if port_n == 0 && *chosenport != 0 {
        sa.set_port(*chosenport);
    }
    if let Err(e) = TcpChannel::bind_fd(fd, &sa) {
        let raw = last(e);
        unsafe { libc::close(fd) };
        let retry = port_n == 0 && *chosenport != 0 && raw == libc::EADDRINUSE;
        return Err((retry, 2, raw));
    }
    if port_n == 0 && *chosenport == 0 {
        *chosenport = bound_port(fd);
    }
    if unsafe { libc::listen(fd, backlog) } < 0 {
        let raw = last(io::Error::last_os_error());
        unsafe { libc::close(fd) };
        return Err((false, 3, raw));
    }
    Ok(unsafe { std::net::TcpListener::from_raw_fd(fd) })
}

fn next_counter_name(counter: &mut u32, prefix: &str) -> ChannelId {
    let id = format!("{}{}", prefix, *counter);
    *counter += 1;
    id
}

impl ChannelTable {
    fn take_std_slot(&mut self) -> Option<ChannelId> {
        let i = self.std_freed.iter().position(|f| *f)?;
        self.std_freed[i] = false;
        Some(["stdin", "stdout", "stderr"][i].to_string())
    }

    fn insert_entry(
        &mut self,
        id: ChannelId,
        ch: Box<dyn Channel>,
        cfg: ChannelConfig,
        global: bool,
    ) -> ChannelId {
        self.track(id.clone());
        if global {
            global_names_insert(&id);
        }
        self.channels
            .insert(id.clone(), Rc::new(RefCell::new(ChanUnit { ch, cfg })));
        id
    }

    pub fn new() -> Self {
        // 系统编码随 OS locale 推导（9.1 对齐；native：LC_ALL >
        // LC_CTYPE > LANG，C/POSIX → iso8859-1、utf8 → utf-8、未知
        // locale → utf-8 兜底；wasm 恒 utf-8）。启动通道（stdin/stdout/
        // stderr）与新文件/socket 通道同取此值——oracle `encoding system`
        // 改设前的通道捕获面一致（改设后新建通道用新值，既有通道不变）。
        let sys_enc = crate::encoding::initial_system_encoding();
        let mut table = ChannelTable {
            channels: HashMap::default(),
            handlers: HashMap::default(),
            paths: HashMap::default(),
            system_encoding: sys_enc.clone(),
            std_encoding_locked: false,
            encoding_dirs: std::env::var("TCL_LIBRARY")
                .map(|p| format!("{}/encoding", p))
                .unwrap_or_else(|_| "/usr/share/tcltk/tcl8.6/encoding".to_string()),
            order: Vec::new(),
            std_freed: [false; 3],
            refl_counter: 0,
            trans_counter: 0,
        };
        // stderr defaults to unbuffered (none); stdin/stdout to line.
        let std_specs = [
            ("stdin", 0, true, false, Buffering::Line),
            ("stdout", 1, false, true, Buffering::Line),
            ("stderr", 2, false, true, Buffering::None),
        ];
        for (id, fd, readable, writable, buffering) in std_specs {
            let ch = wrap_std_inet_socket(fd, readable, writable, || {
                std_fd_register(fd);
                match fd {
                    0 => Box::new(OsStdin::new()) as Box<dyn Channel>,
                    1 => Box::new(OsStdout {
                        out_buf: Vec::new(),
                    }),
                    _ => Box::new(OsStderr),
                }
            });
            let cfg = ChannelConfig {
                buffering,
                encoding: sys_enc.clone(),
                ..Default::default()
            };
            table.insert_entry(id.to_string(), ch, cfg, false);
        }
        table
    }

    channel_methods! {
        /// Record `id` in registration order (no-op when already tracked).
        fn track(&mut self, id: ChannelId) { if !self.order.iter().any(|e| e == &id) { self.order.push(id); } }
        /// 注册序通道名快照（进程退出冲刷面按此序）。
        pub fn ids_in_order(&self) -> Vec<ChannelId> { self.order.clone() }
        fn untrack(&mut self, id: &str) { self.order.retain(|e| e != id) }
        /// Bind standard channel encodings (first channel-table interaction).
        pub fn lock_std_encodings(&mut self) { self.std_encoding_locked = true }
        /// 本表项的 fileevent 处理器（X13：per-表项——读侧，不在席 = 空）。
        pub(crate) fn handlers_of(&self, id: &str) -> ChanHandlers { self.handlers.get(id).cloned().unwrap_or_default() }
        /// 本表项的 fileevent 处理器（写侧；不在席 = 空表项）。
        pub(crate) fn handlers_entry_mut(&mut self, id: &str) -> &mut ChanHandlers { self.handlers.entry(id.to_string()).or_default() }
        /// 本表项的 fileevent 处理器（**不建表项**；不在席 = None）——
        /// E 批入队模型的分派期错误收束用（通道已关/无注册 = 无操作）。
        pub(crate) fn handlers_get_mut(&mut self, id: &str) -> Option<&mut ChanHandlers> { self.handlers.get_mut(id) }
        /// 记录文件通道的打开路径（-stat 实值面）。文件通道 detach 时随
        /// 表项清除（detach_ex）。
        pub(crate) fn set_channel_path(&mut self, id: &str, path: &str) { { self.paths.insert(id.to_string(), path.to_string()); } }
        /// 文件通道的打开路径（-stat 面；非文件通道 = None）。
        #[allow(dead_code)]
        pub(crate) fn channel_path(&self, id: &str) -> Option<&str> { self.paths.get(id).map(|s| s.as_str()) }
        /// 本体 Rc 取出（X13 share/transfer 搬运面——引用计数即 Rc 计数）。
        pub(crate) fn share_clone(&self, id: &str) -> Option<ChanRef> { self.channels.get(id).cloned() }
        pub fn close(&mut self, id: &str) -> io::Result<()> { self.close_with(id, false) }
        /// Live channel names in creation order.  This is the **insertion
        /// history** the `chan names` hash-order replay needs (close+reopen
        /// moves a name to its last-insertion position, matching tclsh's
        /// delete+re-create prepend).  The tclsh table keys are fd-based
        /// (`file0/1/2` for the std trio); the display-name mapping lives in
        /// the `chan names` implementation.
        pub fn channel_names(&self) -> Vec<String> { self.order.iter().filter(|id| self.channels.contains_key(id.as_str())).map(|id| id.as_str().to_string()).collect() }
        pub fn contains(&self, id: &str) -> bool { self.channels.contains_key(id) }
        /// `close channel ?direction?` 的方向承载查询（半关闭面）：
        /// (readable, writable)。
        pub fn directions(&self, id: &str) -> (bool, bool) { match self.get(id) { Some(ch) => (ch.is_readable(), ch.is_writable()), None => (false, false) } }
        /// Replace stdin with a custom channel (for embedders / testing).
        pub fn set_stdin(&mut self, channel: Box<dyn Channel>) { self.set_std_channel("stdin", channel, true) }
        /// Replace stdout with a custom channel (for embedders / testing).
        pub fn set_stdout(&mut self, channel: Box<dyn Channel>) { self.set_std_channel("stdout", channel, false) }
        /// Replace stderr with a custom channel (for embedders / testing).
        pub fn set_stderr(&mut self, channel: Box<dyn Channel>) { self.set_std_channel("stderr", channel, false) }
    }

    pub fn open_file(&mut self, path: &str, mode: &str) -> io::Result<ChannelId> {
        let (file, binary) = open_file_channel(path, mode, 0o666)?;
        self.install_opened(file, binary)
    }

    /// Change the system encoding.  Channels currently using the previous
    /// system encoding follow the new one (Tcl 9.1: `encoding system` also
    /// reconfigures default-encoded standard/file channels); explicitly
    /// binary channels are left alone.
    pub fn set_system_encoding(&mut self, name: &str) {
        let old = std::mem::replace(&mut self.system_encoding, name.to_string());
        if old == name || self.std_encoding_locked {
            return;
        }
        for id in ["stdin", "stdout", "stderr"] {
            if let Some(rc) = self.channels.get(id) {
                let mut unit = rc.borrow_mut();
                if unit.cfg.encoding == old {
                    unit.cfg.encoding = name.to_string();
                }
            }
        }
    }

    /// Install an already-constructed channel (the HostFs data-plane seam:
    /// the host opens the file, the protocol face stays native).  Naming
    /// (fileN), registration and the default fconfigure view live here.
    pub fn install_opened(
        &mut self,
        file: Box<dyn Channel>,
        binary: bool,
    ) -> io::Result<ChannelId> {
        self.std_encoding_locked = true;
        // std 空槽接管（Tcl_CreateChannel 律）：首个空槽按 stdin →
        // stdout → stderr 序；接管通道即新 std（open 的返回值 = 槽位名）。
        let id = self
            .take_std_slot()
            .unwrap_or_else(|| self.next_file_name());
        // 文件通道默认：输入 auto、输出平台（unix lf）；BINARY 旗把编码
        // 换成 binary 对象且输入/输出都用 lf（读通道显示 auto，写通道显示 lf）。
        let mut cfg = ChannelConfig {
            encoding: self.system_encoding.clone(),
            ..ChannelConfig::default()
        };
        if binary {
            cfg.encoding = "binary".to_string();
            cfg.translation_in = TranslationMode::Lf;
            cfg.translation_out = TranslationMode::Lf;
        }
        Ok(self.insert_entry(id, file, cfg, true))
    }

    /// 端口参数解析（tclsh 8.6.17 TclSockGetPort 形，实测差分）：
    /// 1. 整数形：`>65535` → `couldn't open socket: port number too
    ///    high`；`<0` → gai EAI_SERVICE 文案（Servname not supported…）；
    ///    其余即用。
    /// 2. 非整数：getservbyname 服务名（"http" → 80，tclsh 同）；
    ///    未命中保留 GetInt 错误——`expected integer but got "<raw>"`
    ///   （无 couldn't 前缀）+ EC TCL VALUE INTEGER。
    #[cfg(feature = "net")]
    fn resolve_socket_port(port: &str) -> std::result::Result<u16, SocketOpenError> {
        if let Some(p) = crate::value::Value::from_str(port.trim()).as_int() {
            if !(0..=65535).contains(&p) {
                let msg = if p > 65535 {
                    "couldn't open socket: port number too high"
                } else {
                    "couldn't open socket: Servname not supported for ai_socktype"
                };
                return Err(SocketOpenError::new_msg(msg.to_string()));
            }
            return Ok(p as u16);
        }
        #[cfg(unix)]
        if let Ok(c) = std::ffi::CString::new(port) {
            let sp = unsafe {
                libc::getservbyname(c.as_ptr(), b"tcp\0".as_ptr() as *const std::os::raw::c_char)
            };
            if !sp.is_null() {
                return Ok(u16::from_be(unsafe { (*sp).s_port as u16 }));
            }
        }
        Err(SocketOpenError::value_error(format!(
            "expected integer but got \"{}\"",
            port
        )))
    }

    /// server 侧端口解析（tclsh Tcl_OpenTcpServerEx：TclSockGetPort 的
    /// 结果被覆写为 "invalid port number"；EC 保留 GetInt 的
    /// TCL VALUE NUMBER，越界整数 EC NONE——9.1 钉形）。
    #[cfg(feature = "net")]
    fn resolve_server_port(port: &str) -> std::result::Result<u16, SocketOpenError> {
        Self::resolve_socket_port(port).map_err(|mut e| {
            e.message = "couldn't open socket: invalid port number".to_string();
            e.value_number = e.value_error;
            e.value_error = false;
            e
        })
    }

    /// TCP client connect (`socket host port ?-myaddr ...? ?-myport ...?`).
    #[cfg(feature = "net")]
    /// Returns the new channel id (`sockN`). 建通道失败（连接拒绝/域名
    /// 解析/端口形）以 [`SocketOpenError`] 返回——tclsh 分面：
    /// GetInt 失败无前缀 + EC TCL VALUE INTEGER；越界/负端口/解析失败
    /// `couldn't open socket: …` 无 EC；连接拒绝走 POSIX EC。
    pub fn open_socket(
        &mut self,
        host: &str,
        port: &str,
        myaddr: Option<&str>,
        myport: Option<i32>,
    ) -> std::result::Result<ChannelId, SocketOpenError> {
        use std::net::TcpStream;
        let port_n = Self::resolve_socket_port(port)?;
        let stream = if myaddr.is_some() || myport.is_some() {
            #[cfg(unix)]
            {
                TcpChannel::connect_unix(host, port_n, myaddr, myport, false)
            }
            #[cfg(not(unix))]
            {
                let _ = (myaddr, myport);
                TcpStream::connect((host, port_n))
            }
        } else {
            TcpStream::connect((host, port_n))
        }
        .map_err(SocketOpenError::from_os)?;
        Ok(self.install_socket(Box::new(TcpChannel::new(stream)), false))
    }

    /// TCP `-async` connect：socket 即建（非阻塞 connect 发起），句柄
    /// 立即返回；真实 I/O 时补连接。端口形错误与同步路径同面（tclsh
    /// `socket -async 127.0.0.1 99999` 同报 port number too high）；
    /// 服务名端口（http）可解析建通道。
    #[cfg(feature = "net")]
    pub fn open_socket_async(
        &mut self,
        host: &str,
        port: &str,
        myaddr: Option<&str>,
        myport: Option<i32>,
    ) -> std::result::Result<ChannelId, SocketOpenError> {
        let port_n = Self::resolve_socket_port(port)?;
        let ch = TcpChannel::new_async(host, port_n, myaddr, myport)
            .map_err(SocketOpenError::from_os)?;
        Ok(self.install_socket(Box::new(ch), false))
    }

    /// 注册 socket 通道（sockN、utf-8、translation auto/crlf——tclsh
    /// socket 的 fconfigure 全查询实测 `auto crlf`，写侧 \n 落线即 CRLF，
    /// 区别于文件的 auto/平台 lf）。`server=true`（侦听通道）translation
    /// 出侧为 auto（tclsh 9.1 侦听通道全查询实测 `-translation auto`
    /// 单形——rw 位皆 false 走出侧渲染）。
    #[cfg(feature = "net")]
    fn install_socket(&mut self, ch: Box<dyn Channel>, server: bool) -> ChannelId {
        let mut n: u32 = 0;
        let id = loop {
            // perf-lint:expect(PERF012, reason = "id-allocation probe loop — exits on the first free id")
            let cand = format!("sock{}", n);
            if !self.channels.contains_key(&cand) {
                break cand;
            }
            n += 1;
        };
        let cfg = ChannelConfig {
            encoding: self.system_encoding.clone(),
            translation_out: if server {
                TranslationMode::Auto
            } else {
                TranslationMode::CrLf
            },
            ..ChannelConfig::default()
        };
        self.insert_entry(id, ch, cfg, true)
    }

    /// 事件泵的 accept 落地：`stream` 注册为常规客户端 socket 通道
    ///（全语义——gets/puts/fconfigure/-peername/-sockname 同步建面），
    /// 返回 (通道 id, 对端地址)。
    #[cfg(feature = "net")]
    pub fn install_accepted(
        &mut self,
        stream: std::net::TcpStream,
    ) -> io::Result<(ChannelId, std::net::SocketAddr)> {
        let peer = stream.peer_addr()?;
        Ok((
            self.install_socket(Box::new(TcpChannel::new(stream)), false),
            peer,
        ))
    }

    // ── 通道就绪事件层：vwait/update 睡眠面的 poll 集成（sockev 批）──

    /// 有无可等的 socket 面（vwait 的 would-wait-forever 错误抑制面：
    /// 有侦听/处理器通道时 vwait 与 tclsh 同为"等事件"）。
    #[cfg(all(feature = "net", unix))]
    pub fn has_watchable_sockets(&mut self) -> bool {
        let (pollfds, ready) = self.socket_watch_pollfds();
        !pollfds.is_empty() || ready
    }

    /// 挂 fileevent 处理器（read/write script 非空）的通道在席判定
    /// （X13/io.test cat 子进程 2026-12-09）：vwait 的可等面——tclsh
    /// vwait forever + fileevent = 无限等待（处理器读 EOF 后 close +
    /// exit），不是 would-wait-forever 错误。
    pub fn has_pending_file_handlers(&self) -> bool {
        // X13：处理器 per-表项（handlers map）；A 面 copy_watch
        //（io-53.3 后台拷贝兴趣位——vwait 等它的事件）随共享本体 cfg。
        self.handlers
            .values()
            .any(|h| !h.read.is_empty() || !h.write.is_empty())
            || self
                .channels
                .values()
                .any(|u| u.borrow().cfg.copy_watch != 0)
    }

    #[cfg(all(feature = "net", unix))]
    channel_methods! {
        /// 就绪核对 + 睡眠 poll。先逐通道 poll(0)（顺带推进 async 连接
        /// 状态），已有就绪面即返回 true；否则 poll(2) 阻塞至 fd 就绪或
        /// 超时（timeout_ms<0 永等）——vwait 的无事件睡眠即此（内核睡眠，
        /// 非 busy-wait；fd 事件即时唤醒，计时器按时醒）。返回"有就绪面"。
        pub fn poll_socket_watch(&mut self, timeout_ms: i32) -> bool { self.poll_socket_watch_extra(timeout_ms, &[]) }
    }

    /// X13/io-53.3：pending 后台拷贝的**源通道**入 poll 集（notifier 的
    /// readable 兴趣保持——tclsh TclCopyChannel 律：拷贝期间源 fd 的
    /// 可等面不撤，数据到达即唤醒泵程续拷）。
    #[cfg(all(feature = "net", unix))]
    pub fn poll_socket_watch_extra(&mut self, timeout_ms: i32, extra_read: &[ChannelId]) -> bool {
        let (mut pollfds, ready_now) = self.socket_watch_pollfds();
        for id in extra_read {
            if let Some(rc) = self.channels.get(id) {
                for fd in rc.borrow().ch.watch_fds() {
                    push_poll_fd(&mut pollfds, fd, libc::POLLIN);
                }
            }
        }
        if std::env::var_os("RTCL_P17").is_some() {
            eprintln!(
                "SLEEPFD n={} ready_now={} extra={}",
                pollfds.len(),
                ready_now,
                extra_read.len()
            );
        }
        if ready_now || pollfds.is_empty() {
            return ready_now;
        }
        let rc = unsafe {
            libc::poll(
                pollfds.as_mut_ptr(),
                pollfds.len() as libc::nfds_t,
                timeout_ms,
            )
        };
        rc > 0
    }

    /// 侦听通道（channel_type）与带处理器的通道的 poll 集。第二返回值
    /// = poll(0) 已见就绪面（连接完成/accept 就绪/可读/可写）。
    #[cfg(all(feature = "net", unix))]
    fn socket_watch_pollfds(&mut self) -> (Vec<libc::pollfd>, bool) {
        let mut pollfds = Vec::new();
        let mut ready = false;
        for (id, rc) in self.channels.iter_mut() {
            let mut unit = rc.borrow_mut();
            let (has_r, has_w) = self.handlers.get(id).map_or((false, false), |h| {
                (!h.read.is_empty(), !h.write.is_empty())
            });
            let cfg = &unit.cfg;
            let want_read = has_r || (cfg.copy_watch & 1) != 0;
            let want_write = has_w
                || (cfg.copy_watch & 2) != 0
                || (!cfg.blocking && unit.ch.pending_output() > 0);
            ready |= has_r && crate::channel::input_notify_ready(cfg, unit.ch.as_ref());
            let ch = &mut unit.ch;
            if ch.channel_type() == "tcp-server" {
                for fd in ch.watch_fds() {
                    push_poll_fd(&mut pollfds, fd, libc::POLLIN);
                }
                ready |= ch
                    .poll_readiness(false, false)
                    .is_some_and(|r| r.readable && !r.writable);
                continue;
            }
            if !want_read && !want_write {
                continue;
            }
            if let Some(r) = ch.poll_readiness(want_read, want_write) {
                ready |= (r.readable && want_read) || (r.writable && want_write);
            }
            let fds = ch.watch_fds();
            match fds.as_slice() {
                [fd] => {
                    let events = poll_events(want_read, want_write);
                    if events != 0 {
                        push_poll_fd(&mut pollfds, *fd, events);
                    }
                }
                [r, w] => {
                    if want_read {
                        push_poll_fd(&mut pollfds, *r, libc::POLLIN);
                    }
                    if want_write {
                        push_poll_fd(&mut pollfds, *w, libc::POLLOUT);
                    }
                }
                _ => {}
            }
        }
        (pollfds, ready)
    }

    /// TCP server（`socket -server command ?-myaddr addr? port`，tclsh 9.1
    /// Tcl_OpenTcpServerEx）：逐地址族 socket()+bind()+listen()——wildcard
    /// （无 -myaddr）出 v4+v6 双侦听（部分失败降级，全部失败才报错，
    /// howfar 最深者胜：LISTEN>BIND>SOCKET）；v6 一律 IPV6_V6ONLY；
    /// SO_REUSEADDR 默认开（tclsh reusea 默认 1），SO_REUSEPORT 按选项。
    /// 端口 0 跨族同步（首绑成功即钉端口）。错误面：全部 bind 失败 →
    /// `couldn't open socket: <strerror>` EC POSIX 随 errno；解析失败
    /// `couldn't open socket: invalid port number`（EC VALUE NUMBER /
    /// 越界 NONE，见 [`Self::resolve_server_port`]）；域名解析失败
    /// `couldn't open socket: <gai 文案>` 无 EC。
    #[cfg(feature = "net")]
    pub fn open_socket_server(
        &mut self,
        myaddr: Option<&str>,
        port: &str,
        backlog: i32,
        reuseaddr: bool,
        reuseport: bool,
    ) -> std::result::Result<ChannelId, SocketOpenError> {
        let port_n = Self::resolve_server_port(port)?;
        let addrs = Self::resolve_server_addrs(myaddr, port_n).map_err(SocketOpenError::new_msg)?;
        let backlog = if backlog < 0 {
            libc::SOMAXCONN
        } else {
            backlog
        };
        const MAXRETRY: usize = 10;
        let mut listeners = Vec::new();
        let mut my_errno = 0;
        for retry in 0..=MAXRETRY {
            listeners.clear();
            my_errno = 0;
            let mut worst = 0u8;
            let mut chosenport = 0u16;
            let mut need_retry = false;
            let mut note = |l: u8, e: i32| {
                if worst < l {
                    worst = l;
                    my_errno = e;
                }
            };
            for sa in &addrs {
                match bind_listener(sa, port_n, &mut chosenport, backlog, reuseaddr, reuseport) {
                    Ok(l) => listeners.push(l),
                    Err((retry_ok, level, raw)) => {
                        if retry_ok && retry < MAXRETRY {
                            need_retry = true;
                            break;
                        }
                        note(level, raw);
                    }
                }
            }
            if !need_retry {
                break;
            }
        }
        if listeners.is_empty() {
            return Err(SocketOpenError::from_os(io::Error::from_raw_os_error(
                my_errno,
            )));
        }
        Ok(self.install_socket(Box::new(TcpServerChannel::new(listeners)), true))
    }

    /// server 侧地址解析（tcl TclCreateSocketAddress）：getaddrinfo
    /// UNSPEC+STREAM+（绑定面）AI_PASSIVE，无 AI_ADDRCONFIG（tcl 源码
    /// #if 0 注记在案）；结果 v4 先 v6 后（tcl 的 -sockname 兼容排序）。
    /// 解析失败返回 gai 文案（`couldn't open socket: <msg>`，无 EC——
    /// tclsh `Name or service not known` 钉形）。
    #[cfg(feature = "net")]
    fn resolve_server_addrs(
        myaddr: Option<&str>,
        port: u16,
    ) -> std::result::Result<Vec<std::net::SocketAddr>, String> {
        #[cfg(unix)]
        {
            use std::ffi::{CStr, CString};
            let host_c = myaddr
                .filter(|h| *h != "*")
                .map(CString::new)
                .transpose()
                .map_err(|_| "couldn't open socket: invalid address".to_string())?;
            let port_c = CString::new(port.to_string()).unwrap();
            let mut hints: libc::addrinfo = unsafe { std::mem::zeroed() };
            hints.ai_family = libc::AF_UNSPEC;
            hints.ai_socktype = libc::SOCK_STREAM;
            hints.ai_flags = libc::AI_PASSIVE;
            let mut list: *mut libc::addrinfo = std::ptr::null_mut();
            let host_ptr = host_c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
            let rc = unsafe { libc::getaddrinfo(host_ptr, port_c.as_ptr(), &hints, &mut list) };
            if rc != 0 {
                let msg = if rc == libc::EAI_SYSTEM {
                    io::Error::last_os_error().to_string()
                } else {
                    unsafe { CStr::from_ptr(libc::gai_strerror(rc)) }
                        .to_string_lossy()
                        .into_owned()
                };
                return Err(format!("couldn't open socket: {}", msg));
            }
            let mut out = Vec::new();
            let mut cur = list;
            while !cur.is_null() {
                let ai = unsafe { &*cur };
                // 按族原尺寸读（ai_addr 指向族尺寸 sockaddr，不能按
                // sockaddr_storage 跨界读——OOB）。
                let addr = match ai.ai_family {
                    libc::AF_INET => {
                        let sin = unsafe { *(ai.ai_addr as *const libc::sockaddr_in) };
                        Some(std::net::SocketAddr::V4(std::net::SocketAddrV4::new(
                            std::net::Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr)),
                            u16::from_be(sin.sin_port),
                        )))
                    }
                    libc::AF_INET6 => {
                        let sin6 = unsafe { *(ai.ai_addr as *const libc::sockaddr_in6) };
                        Some(std::net::SocketAddr::V6(std::net::SocketAddrV6::new(
                            std::net::Ipv6Addr::from(sin6.sin6_addr.s6_addr),
                            u16::from_be(sin6.sin6_port),
                            sin6.sin6_flowinfo,
                            sin6.sin6_scope_id,
                        )))
                    }
                    _ => None,
                };
                out.extend(addr);
                cur = unsafe { *cur }.ai_next;
            }
            unsafe { libc::freeaddrinfo(list) };
            // v4 先 v6 后（tcl 排序：-sockname 兼容形态）。
            out.sort_by_key(|a| matches!(a, std::net::SocketAddr::V6(_)) as u8);
            Ok(out)
        }
        #[cfg(not(unix))]
        {
            let _ = (myaddr, port);
            Err("couldn't open socket: no server support on this platform".to_string())
        }
    }

    /// Register a channel with a specific ID (used for pipe channels from exec).
    pub fn register(&mut self, id: ChannelId, channel: Box<dyn Channel>) {
        let sys = self.system_encoding.clone();
        self.track(id.clone());
        global_names_insert(&id);
        match self.channels.entry(id) {
            std::collections::hash_map::Entry::Occupied(mut occ) => {
                let mut unit = occ.get_mut().borrow_mut();
                unit.ch = channel;
                unit.cfg.clear_read_state();
            }
            std::collections::hash_map::Entry::Vacant(vac) => {
                let cfg = ChannelConfig {
                    encoding: sys,
                    ..ChannelConfig::default()
                };
                vac.insert(Rc::new(RefCell::new(ChanUnit { ch: channel, cfg })));
            }
        }
    }

    /// Allocate a new file-style channel ID, register the channel, and return the ID.
    pub fn register_new(&mut self, channel: Box<dyn Channel>) -> ChannelId {
        if let Some(id) = self.take_std_slot() {
            self.register(id.clone(), channel);
            return id;
        }
        let id = self.next_file_name();
        self.register(id.clone(), channel);
        id
    }

    /// Tcl's file-channel naming: stdio occupy 0..2, and each open takes
    /// the lowest free `fileN` (closing `file5` makes the next open
    /// `file5` again). 9.1 oracle：启动时 zipfs 库挂载占用 file3/file4
    ///（tcl_library zipfs 面），用户通道自 file5 起——byte-parity 钉形
    ///（chan_io_p15/p10/p17 等全族 fileN 偏移）。
    fn next_file_name(&self) -> ChannelId {
        let mut n = 5u32;
        loop {
            let id = format!("file{}", n);
            if !global_names_occupied(&id) {
                return id;
            }
            n += 1;
        }
    }

    /// Next handle name for a reflected channel (`chan create`): `rc0`, `rc1`, ...
    pub fn alloc_reflected_name(&mut self) -> ChannelId {
        next_counter_name(&mut self.refl_counter, "rc")
    }

    /// Next handle name for a transform (`chan push`): `rt0`, `rt1`, ...
    pub fn alloc_transform_name(&mut self) -> ChannelId {
        next_counter_name(&mut self.trans_counter, "rt")
    }

    /// 可变借用通道本体（X13：共享单元走 RefMut——借用纪律同原
    /// &mut 形，重入借用会 panic，与原借用检查同一约束面）。
    pub fn get_mut(&mut self, id: &str) -> Option<RefMut<'_, dyn Channel>> {
        self.std_encoding_locked = true;
        let rc = self.channels.get(id)?;
        Some(RefMut::map(rc.borrow_mut(), |unit| unit.ch.as_mut()))
    }

    pub fn get(&self, id: &str) -> Option<Ref<'_, dyn Channel>> {
        let rc = self.channels.get(id)?;
        Some(Ref::map(rc.borrow(), |unit| unit.ch.as_ref()))
    }

    /// 摘本表的一个表项（X13 单咽喉）：handlers 清、注册序摘、引用
    /// -1；**末引用时**跑通道终结面（flush/close/等待子进程）。
    /// 返回是否确实摘除了（通道不在席 = false）。
    pub(crate) fn detach(&mut self, id: &str) -> bool {
        let _ = self.detach_ex(id, false);
        true
    }

    /// [`Self::detach`] 的进程退出变体（close_at_exit——不做等待收尾）。
    /// 返回 close 的错误面：A2 管线子进程面（PipeCloseError =
    /// CHILDSTATUS/stderr 捕获）经 [`Self::close`] 上浮至 cmd_close 的
    /// 错误裁决——原形 `let _ = ch.close()` 吞错 = exit 非零子进程的
    /// close 静默成功（io-bug io-52.x EXIT7/STDERRCAP 钉形 2026-12-10）。
    pub(crate) fn detach_ex(&mut self, id: &str, at_exit: bool) -> io::Result<bool> {
        self.handlers.remove(id);
        self.paths.remove(id);
        self.untrack(id);
        global_names_remove(id);
        let Some(rc) = self.channels.remove(id) else {
            return Ok(false);
        };
        let last = Rc::strong_count(&rc) == 1;
        let mut unit = rc.borrow_mut();
        if last {
            let mut ch = std::mem::replace(
                &mut unit.ch,
                Box::new(PlaceholderChannel::new(false, false)),
            );
            let _ = drain_out_stage(&mut *ch, &mut unit.cfg);
            let _ = bg_flush_step(&mut *ch);
            if at_exit {
                let _ = ch.close_at_exit();
            } else {
                ch.close()?;
            }
        }
        Ok(true)
    }

    /// 收纳一个共享本体为本表表项（X13 `interp share`/`transfer` 的
    /// 目标面）：注册序记入、handlers 空起（per-表项律——oracle 钉形：
    /// 重共享后的 fileevent 查询为空）。同名既有**异本体**表项时
    /// 先摘（oracle 的 fd 全局命名使该形不可达；rtcl 取替换语义）。
    pub(crate) fn admit(&mut self, id: ChannelId, rc: ChanRef) {
        // 同本体同席：no-op（tcl Tcl_RegisterChannel 同通道早返回——引用不增）。
        if self.channels.get(&id).is_some_and(|e| Rc::ptr_eq(e, &rc)) {
            return;
        }
        self.detach(&id);
        self.track(id.clone());
        global_names_insert(&id);
        self.channels.insert(id, rc);
    }

    /// The descriptor `exec` hands a child for `>@ chan` / `<@ chan`
    /// (tclsh `FileForRedirect` with `@`).  The channel's buffered output
    /// is flushed first, so the child's writes follow it.  `NotFound` is
    /// an unknown channel, `PermissionDenied` one not open in that
    /// direction.
    #[cfg(unix)]
    pub fn fd_for_child(&mut self, id: &str, write: bool) -> io::Result<std::os::fd::OwnedFd> {
        let rc = self.channels.get(id).ok_or_else(|| no_such_channel(id))?;
        let mut guard = rc.borrow_mut();
        let ch = guard.ch.as_mut();
        if !(if write {
            ch.is_writable()
        } else {
            ch.is_readable()
        }) {
            return Err(perm_msg(format!(
                "channel \"{}\" wasn't opened for {}",
                id,
                if write { "writing" } else { "reading" }
            )));
        }
        if write {
            ch.flush()?;
        }
        ch.dup_for_child(write)?
            .ok_or_else(|| perm_msg(format!("channel \"{}\" has no descriptor to give", id)))
    }

    /// Every channel, without the waits a real `close` performs — for
    /// leaving the process (see [`Channel::close_at_exit`]). Explicit
    /// `close` and plain interpreter disposal keep waiting: an interpreter
    /// dropped in a live process must not leave pipe children unreaped.
    pub fn abandon_all(&mut self) {
        let ids: Vec<ChannelId> = self.channels.keys().cloned().collect();
        for id in ids {
            let _ = self.close_with(&id, true);
        }
    }

    fn close_with(&mut self, id: &str, at_exit: bool) -> io::Result<()> {
        if let Some(i) = ["stdin", "stdout", "stderr"].iter().position(|s| *s == id) {
            self.std_freed[i] = true;
        }
        if self.detach_ex(id, at_exit)? {
            Ok(())
        } else {
            Err(no_such_channel(id))
        }
    }

    /// Remove a channel without invoking its close handler (used to swap in
    /// a transformed channel stack).
    pub(crate) fn take(&mut self, id: &str) -> Option<Rc<ChanCell>> {
        // make_safe 的 std 摘除面等——原形不 close（本体原样交出）；
        // 共享律：只摘本表项（引用 -1），末引用交由 Rc 析构——原形
        // take 的 Box 也从不显式 close，语义一致。
        self.handlers.remove(id);
        self.untrack(id);
        global_names_remove(id);
        self.channels.remove(id)
    }

    /// 变换栈缝（zlib push/pop）：取走通道对象，**config 与注册序原位
    /// 保留**——oracle：push/pop 不动通道配置（继承面钉形）、通道名在
    /// `chan names` 的位次不变。
    pub(crate) fn take_keep_config(&mut self, id: &str) -> Option<Box<dyn Channel>> {
        let rc = self.channels.get(id)?;
        let mut unit = rc.borrow_mut();
        Some(std::mem::replace(
            &mut unit.ch,
            Box::new(PlaceholderChannel::new(false, false)),
        ))
    }

    /// 变换栈缝：换入包装/换回内层（config 与注册序原位保留）。读侧
    /// 解码残段随层作废（clear_read_state——pop 后的数据面是新层）。
    pub fn install_transformed(&mut self, id: &str, channel: Box<dyn Channel>) {
        if let Some(rc) = self.channels.get(id) {
            let mut unit = rc.borrow_mut();
            unit.ch = channel;
            unit.cfg.clear_read_state();
        }
        self.track(id.to_string());
    }

    /// Get the configuration for a channel.
    pub fn config(&self, id: &str) -> Option<Ref<'_, ChannelConfig>> {
        let rc = self.channels.get(id)?;
        Some(Ref::map(rc.borrow(), |unit| &unit.cfg))
    }

    /// Mutably borrow the configuration for a channel.
    pub fn config_mut(&mut self, id: &str) -> Option<RefMut<'_, ChannelConfig>> {
        self.std_encoding_locked = true;
        let rc = self.channels.get(id)?;
        Some(RefMut::map(rc.borrow_mut(), |unit| &mut unit.cfg))
    }

    /// 同时可变借用通道与其配置（同单元拆分借用——RefMut::map_split）。
    pub fn channel_ctx_mut(
        &mut self,
        id: &str,
    ) -> Option<(RefMut<'_, dyn Channel>, RefMut<'_, ChannelConfig>)> {
        self.std_encoding_locked = true;
        let rc = self.channels.get(id)?;
        let borrow = rc.borrow_mut();
        Some(RefMut::map_split(borrow, |unit| {
            (&mut *unit.ch as &mut dyn Channel, &mut unit.cfg)
        }))
    }

    fn set_std_channel(&mut self, name: &'static str, channel: Box<dyn Channel>, clear_read: bool) {
        self.track(name.to_string());
        if let Some(rc) = self.channels.get(name) {
            let mut unit = rc.borrow_mut();
            unit.ch = channel;
            if clear_read {
                unit.cfg.clear_read_state();
            }
        } else {
            let cfg = ChannelConfig::default();
            self.channels.insert(
                name.to_string(),
                Rc::new(RefCell::new(ChanUnit { ch: channel, cfg })),
            );
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  OS standard streams
// ═══════════════════════════════════════════════════════════════════════

// ═══════════════════════════════════════════════════════════════════════
//  stdio fd seek/tell — tclsh 的 seek/tell 直达 OS：重定向到文件、
//  /dev/null 的 stdio 可 seek（lseek 成功）；管道/tty lseek 失败，
//  seek 报 errno（ESPIPE），tell 返回 -1（不抛错，见 cmd_tell）。
// ═══════════════════════════════════════════════════════════════════════

/// 对 stdio fd 做真实 lseek（不接管所有权：ManuallyDrop 防关闭 fd）。
///
/// unix 限定（lseek 语义）；非 unix（wasm32）：stdio 无 fd 可言——恒
/// Unsupported（cmd_seek 的 seek_error 把 Unsupported 归一为 tclsh 的
/// `invalid seek` 错误面）。此前无 cfg 门（713773f 引入）曾把 wasm32
/// 构建整个打断。
#[cfg(unix)]
fn std_fd_seek(fd: i32, whence: io::SeekFrom) -> io::Result<u64> {
    use std::os::unix::io::FromRawFd;
    let mut f = std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(fd) });
    f.seek(whence)
}

#[cfg(not(unix))]
fn std_fd_seek(_fd: i32, _whence: io::SeekFrom) -> io::Result<u64> {
    Err(unsup_err("invalid seek"))
}

/// 标准流 fd 的 O_NONBLOCK 切换（tclIO.c SetBlockMode：`fconfigure
/// stdout -blocking 0` 落 fd 层——否则 TIP#398 的退出面 write 仍被内核
/// 阻塞/EPIPE，io-29.33b）。
#[cfg(all(unix, any(feature = "clock", feature = "net", feature = "exec")))]
fn set_fd_blocking(fd: i32, blocking: bool) -> io::Result<()> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    let new = if blocking {
        flags & !libc::O_NONBLOCK
    } else {
        flags | libc::O_NONBLOCK
    };
    if unsafe { libc::fcntl(fd, libc::F_SETFL, new) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// 无 libc 链接的精简组合：fd 旗标不可调，保持原状（no-op）。
#[cfg(all(unix, not(any(feature = "clock", feature = "net", feature = "exec"))))]
fn set_fd_blocking(_fd: i32, _blocking: bool) -> io::Result<()> {
    Ok(())
}

/// Process-wide registration counts for the standard descriptors (mirrors
/// Tcl's shared standard Tcl_Channel refcount: closing stdout in a child
/// interp must not close the OS fd while the parent still holds it).
#[cfg(unix)]
static STD_FD_REFS: [std::sync::atomic::AtomicUsize; 3] = [
    std::sync::atomic::AtomicUsize::new(0),
    std::sync::atomic::AtomicUsize::new(0),
    std::sync::atomic::AtomicUsize::new(0),
];

#[cfg(unix)]
fn std_fd_register(fd: i32) {
    if (0..3).contains(&fd) {
        STD_FD_REFS[fd as usize].fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[cfg(unix)]
fn std_fd_release(fd: i32, close_fd: bool) {
    if !(0..3).contains(&fd) {
        return;
    }
    let prev = STD_FD_REFS[fd as usize].fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    if close_fd && prev == 1 {
        unsafe {
            libc::close(fd);
        }
    }
}

#[cfg(not(unix))]
fn std_fd_register(_fd: i32) {}
#[cfg(not(unix))]
fn std_fd_release(_fd: i32, _close_fd: bool) {}

struct OsStdin {
    reader: BufReader<io::Stdin>,
    at_eof: bool,
    /// fd 层 EWOULDBLOCK 位（X13/io-53.3 异步 fcopy 的 Pending 裁决
    /// + fblocked 面；EAGAIN 空-表 ≠ EOF）。
    fd_blocked: bool,
}

impl OsStdin {
    fn new() -> Self {
        OsStdin {
            reader: BufReader::new(io::stdin()),
            at_eof: false,
            fd_blocked: false,
        }
    }
}

impl Channel for OsStdin {
    fn read_bytes(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.reader.read(buf)?;
        self.at_eof |= n == 0;
        Ok(n)
    }
    fn read_line(&mut self) -> io::Result<Option<String>> {
        let line = read_line_strip(&mut self.reader)?;
        self.at_eof |= line.is_none();
        Ok(line)
    }
    fn read_all(&mut self) -> io::Result<String> {
        let s = read_all_string(&mut self.reader)?;
        self.at_eof = true;
        Ok(s)
    }
    channel_methods! {
        fn write_bytes(&mut self, _data: &[u8]) -> io::Result<usize> { Err(perm_err("channel \"stdin\" wasn't opened for writing")) }
        fn flush(&mut self) -> io::Result<()> { Ok(()) }
        fn eof(&self) -> bool { self.at_eof }
        fn set_at_eof(&mut self) { { self.at_eof = true; } }
        fn clear_at_eof(&mut self) { { self.at_eof = false; } }
        fn input_blocked(&self) -> bool { self.fd_blocked }
        #[cfg(unix)]
        fn dup_for_child(&mut self, _write: bool) -> io::Result<Option<std::os::fd::OwnedFd>> { dup_raw(io::stdin().as_raw_fd()).map(Some) }
        fn close(self: Box<Self>) -> io::Result<()> { release_std(0, true) }
        fn close_at_exit(self: Box<Self>) -> io::Result<()> { release_std(0, false) }
    }
    /// X13/io.test（2026-12-09）：stdin 管道的 fileevent/vwait 可等面
    /// （oracle cat 子进程：`fileevent stdin readable` + `vwait forever`
    /// 读 EOF → exit——OsStdin 无 watch/poll 时 vwait 睡眠面漏 fd，
    /// 子进程永等 = io.test io-6.7 类挂死根因）。
    /// X13/io-53.3：后台拷贝源的可等面——拷贝 pending 期间源 fd 入
    /// poll 集（notifier readable 兴趣）。
    #[cfg(feature = "net")]
    fn watch_fds(&self) -> Vec<std::os::fd::RawFd> {
        vec![self.reader.get_ref().as_raw_fd()]
    }
    #[cfg(feature = "net")]
    fn poll_readiness(&mut self, want_read: bool, _want_write: bool) -> Option<Readiness> {
        let ready = want_read
            && (self.at_eof
                || !self.reader.buffer().is_empty()
                || poll_revents(self.reader.get_ref().as_raw_fd(), libc::POLLIN)
                    & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)
                    != 0);
        Some(Readiness {
            readable: ready,
            writable: false,
        })
    }
    fn seek(&mut self, whence: io::SeekFrom) -> io::Result<u64> {
        //（Tcl_Seek 语义），失败把 errno 交上层（ESPIPE → invalid seek）。
        let pos = std_fd_seek(0, whence)?;
        self.reader = BufReader::new(io::stdin());
        self.at_eof = false;
        Ok(pos)
    }
    fn tell(&mut self) -> io::Result<u64> {
        let pos = std_fd_seek(0, io::SeekFrom::Current(0))?;
        Ok(pos.saturating_sub(self.reader.buffer().len() as u64))
    }
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        let buf = match self.reader.fill_buf() {
            Ok(buf) => buf,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                self.at_eof = false;
                self.fd_blocked = true;
                return Ok(&[]);
            }
            Err(e) => return Err(e),
        };
        self.at_eof = buf.is_empty();
        self.fd_blocked = false;
        Ok(buf)
    }
    fn buf_consume(&mut self, n: usize) {
        if n != 0 {
            BufRead::consume(&mut self.reader, n);
        }
    }
    /// X13/io.test（2026-12-09）：`-blocking 0` 落 fd 0 的 O_NONBLOCK
    /// （oracle cat 子进程面——fileevent readable 律的数据源）。
    fn set_sock_blocking(&mut self, enable: bool) -> Option<io::Result<()>> {
        #[cfg(all(unix, any(feature = "clock", feature = "net", feature = "exec")))]
        {
            Some(set_fd_blocking(io::stdin().as_raw_fd(), enable))
        }
        #[cfg(not(all(unix, any(feature = "clock", feature = "net", feature = "exec"))))]
        {
            let _ = enable;
            None
        }
    }
    channel_meta_plain!("tty", true, false);
}

struct OsStdout {
    /// 非阻塞溢出队列（emit_overflowable 面；TIP#398 退出不冲刷）。
    out_buf: Vec<u8>,
}

impl Channel for OsStdout {
    deny_read_methods!("channel \"stdout\" wasn't opened for reading");
    fn flush(&mut self) -> io::Result<()> {
        // 非阻塞 stdout：溢队列尽力外送；WouldBlock 保留（不报错——
        // io-29.33b 的 puts/flush 面 oracle rc=0；退出按 TIP#398 丢弃）。
        if !self.out_buf.is_empty() {
            let buf = std::mem::take(&mut self.out_buf);
            let off = write_stall(&mut io::stdout(), &buf)?;
            if off < buf.len() {
                self.out_buf = buf[off..].to_vec();
            }
        }
        match io::stdout().flush() {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(()),
            other => other,
        }
    }
    #[cfg(all(feature = "net", unix))]
    fn poll_readiness(&mut self, _want_read: bool, want_write: bool) -> Option<Readiness> {
        let re = if want_write {
            poll_revents(1, libc::POLLOUT)
        } else {
            0
        };
        Some(Readiness {
            readable: false,
            writable: want_write && (re & (libc::POLLOUT | libc::POLLHUP | libc::POLLERR) != 0),
        })
    }
    channel_methods! {
        fn write_bytes(&mut self, data: &[u8]) -> io::Result<usize> { io::stdout().write(data) }
        fn out_buffer_mut(&mut self) -> Option<&mut Vec<u8>> { Some(&mut self.out_buf) }
        fn pending_output(&self) -> usize { self.out_buf.len() }
        fn seek(&mut self, whence: io::SeekFrom) -> io::Result<u64> { std_fd_seek(1, whence) }
        fn tell(&mut self) -> io::Result<u64> { io::stdout().flush().and_then(|_| std_fd_seek(1, io::SeekFrom::Current(0))) }
        #[cfg(unix)]
        fn set_sock_blocking(&mut self, enable: bool) -> Option<io::Result<()>> { Some(set_fd_blocking(1, enable)) }
        #[cfg(all(feature = "net", unix))]
        fn watch_fds(&self) -> Vec<std::os::fd::RawFd> { vec![1] }
        fn eof(&self) -> bool { false }
        fn close(self: Box<Self>) -> io::Result<()> { release_std(1, true) }
        fn close_at_exit(self: Box<Self>) -> io::Result<()> { release_std(1, false) }
        #[cfg(unix)]
        fn dup_for_child(&mut self, _write: bool) -> io::Result<Option<std::os::fd::OwnedFd>> { dup_raw(io::stdout().as_raw_fd()).map(Some) }
    }
    channel_meta_plain!("tty", false, true);
}

struct OsStderr;

impl Channel for OsStderr {
    deny_read_methods!("channel \"stderr\" wasn't opened for reading");
    channel_methods! {
        fn write_bytes(&mut self, data: &[u8]) -> io::Result<usize> { io::stderr().write(data) }
        fn flush(&mut self) -> io::Result<()> { io::stderr().flush() }
        fn seek(&mut self, whence: io::SeekFrom) -> io::Result<u64> { std_fd_seek(2, whence) }
        fn tell(&mut self) -> io::Result<u64> { io::stderr().flush().and_then(|_| std_fd_seek(2, io::SeekFrom::Current(0))) }
        fn close(self: Box<Self>) -> io::Result<()> { release_std(2, true) }
        fn close_at_exit(self: Box<Self>) -> io::Result<()> { release_std(2, false) }
        #[cfg(unix)]
        fn set_sock_blocking(&mut self, enable: bool) -> Option<io::Result<()>> { Some(set_fd_blocking(2, enable)) }
        #[cfg(all(feature = "net", unix))]
        fn watch_fds(&self) -> Vec<std::os::fd::RawFd> { vec![2] }
        fn eof(&self) -> bool { false }
        #[cfg(unix)]
        fn dup_for_child(&mut self, _write: bool) -> io::Result<Option<std::os::fd::OwnedFd>> { dup_raw(io::stderr().as_raw_fd()).map(Some) }
    }
    channel_meta_plain!("tty", false, true);
}

// ═══════════════════════════════════════════════════════════════════════
//  FileChannel
// ═══════════════════════════════════════════════════════════════════════

enum FileMode {
    Read(BufReader<std::fs::File>),
    Write(std::fs::File),
    ReadWrite(BufReader<std::fs::File>),
}

impl FileMode {
    fn reader(&self) -> Option<&BufReader<std::fs::File>> {
        match self {
            FileMode::Read(r) | FileMode::ReadWrite(r) => Some(r),
            FileMode::Write(_) => None,
        }
    }
    fn reader_mut(&mut self) -> Option<&mut BufReader<std::fs::File>> {
        match self {
            FileMode::Read(r) | FileMode::ReadWrite(r) => Some(r),
            FileMode::Write(_) => None,
        }
    }
    fn file(&self) -> &std::fs::File {
        match self {
            FileMode::Read(r) | FileMode::ReadWrite(r) => r.get_ref(),
            FileMode::Write(f) => f,
        }
    }
}

struct FileChannel {
    /// append 打开（"a"/"a+"/APPEND 面）：tell = 文件尾（O_APPEND 位
    /// 置语义——oracle io-34.19 钉形：append open 后 tell 即文件长）。
    append_opened: bool,
    mode: FileMode,
    at_eof: bool,
    /// X13/chan-16.13（oracle 缓冲律 2026-12-08）：full-buffering 的
    /// **TCL 级输出缓冲**（puts 入缓冲、flush/seek/read/close 排空—
    /// pending output = 本缓冲长，oracle 513/0 钉形）。
    out_buf: Vec<u8>,
    /// ReadWrite 的共享逻辑位置（tclsh r+ 单一位置语义，D-28）：读经
    /// BufReader 预读使底层 fd 位置超前于逻辑位，写前必须把 fd 回卷到
    /// 逻辑位（弃缓冲）再写，否则读后写落到错误偏移。Read/Write 模式
    /// 单向，无此问题（None）。
    rw_pos: Option<u64>,
}

impl FileChannel {
    /// X13/chan-16.13：排空 TCL 级输出缓冲（write 直落 fd；写前/读
    /// 前/seek 前/flush/close 全点调用）。
    fn drain_out_buffer(&mut self) -> io::Result<()> {
        if self.out_buf.is_empty() {
            return Ok(());
        }
        let buf = std::mem::take(&mut self.out_buf);
        match &mut self.mode {
            FileMode::Write(f) => f.write_all(&buf),
            FileMode::ReadWrite(r) => {
                let pos = self.rw_pos.unwrap_or(0);
                r.seek(io::SeekFrom::Start(pos))?;
                r.get_mut().write_all(&buf)?;
                self.rw_pos = Some(pos + buf.len() as u64);
                Ok(())
            }
            FileMode::Read(_) => Ok(()),
        }
    }
    fn clear_cloexec(f: &std::fs::File) {
        #[cfg(unix)]
        unsafe {
            libc::fcntl(f.as_raw_fd(), libc::F_SETFD, 0);
        }
        #[cfg(not(unix))]
        let _ = f;
    }
    fn bare(mode: FileMode, rw_pos: Option<u64>) -> Self {
        FileChannel {
            mode,
            at_eof: false,
            rw_pos,
            out_buf: Vec::new(),
            append_opened: false,
        }
    }
    fn prep(
        f: std::fs::File,
        make: impl FnOnce(std::fs::File) -> FileMode,
        rw_pos: Option<u64>,
    ) -> Self {
        Self::clear_cloexec(&f);
        Self::bare(make(f), rw_pos)
    }
    channel_methods! {
        fn new_read(f: std::fs::File) -> Self { Self::prep(f, |f| FileMode::Read(BufReader::new(f)), None) }
        fn new_write(f: std::fs::File) -> Self { Self::prep(f, FileMode::Write, None) }
        fn new_readwrite(f: std::fs::File) -> Self { Self::prep(f, |f| FileMode::ReadWrite(BufReader::new(f)), Some(0)) }
        /// 'a+'/'ab+' 初定位形：逻辑位 = open 时的 seek-to-EOF 位（ioCmd-13.11）。
        fn new_readwrite_at(f: std::fs::File, pos: u64) -> Self { Self::prep(f, |f| FileMode::ReadWrite(BufReader::new(f)), Some(pos)) }
    }
}

impl FileChannel {
    fn read_count(
        &mut self,
        f: impl FnOnce(&mut BufReader<std::fs::File>) -> io::Result<usize>,
    ) -> io::Result<usize> {
        self.drain_out_buffer()?;
        match &mut self.mode {
            FileMode::Read(r) => f(r),
            FileMode::ReadWrite(r) => {
                let n = f(r)?;
                if let Some(pos) = self.rw_pos.as_mut() {
                    *pos += n as u64;
                }
                Ok(n)
            }
            FileMode::Write(_) => Err(perm_err("channel wasn't opened for reading")),
        }
    }
}

impl Channel for FileChannel {
    fn read_bytes(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.read_count(|r| r.read(buf))?;
        if n == 0 {
            self.at_eof = true;
        }
        Ok(n)
    }
    fn read_line(&mut self) -> io::Result<Option<String>> {
        let mut line = String::new();
        let n = self.read_count(|r| r.read_line(&mut line))?;
        if n == 0 {
            self.at_eof = true;
            return Ok(None);
        }
        strip_eol(&mut line);
        Ok(Some(line))
    }
    fn read_all(&mut self) -> io::Result<String> {
        let s = match &mut self.mode {
            FileMode::Read(r) => read_all_string(r)?,
            FileMode::ReadWrite(r) => {
                let s = read_all_string(r)?;
                // 整读后逻辑位 = fd 位（EOF）：BufReader 可能还持缓冲，
                // 但底层 fd 已到真 EOF。
                if let Some(pos) = self.rw_pos.as_mut() {
                    *pos = r.get_mut().stream_position()?;
                }
                s
            }
            FileMode::Write(_) => return Err(perm_err("channel wasn't opened for reading")),
        };
        self.at_eof = true;
        Ok(s)
    }
    fn write_bytes(&mut self, data: &[u8]) -> io::Result<usize> {
        self.drain_out_buffer()?;
        match &mut self.mode {
            FileMode::Write(f) => f.write(data),
            FileMode::ReadWrite(r) => {
                // D-28：写前把 fd 回卷到共享逻辑位——BufReader::seek 弃
                // 预读缓冲并把 fd 定位到逻辑位，写后逻辑位 = fd 位。
                let pos = self.rw_pos.unwrap_or(0);
                r.seek(io::SeekFrom::Start(pos))?;
                let n = r.get_mut().write(data)?;
                self.rw_pos = Some(pos + n as u64);
                Ok(n)
            }
            FileMode::Read(_) => Err(perm_err("channel wasn't opened for writing")),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        self.drain_out_buffer()?;
        match &mut self.mode {
            FileMode::Write(f) => f.flush(),
            FileMode::ReadWrite(r) => r.get_mut().flush(),
            FileMode::Read(_) => Ok(()),
        }
    }
    fn seek(&mut self, whence: io::SeekFrom) -> io::Result<u64> {
        // tclsh：seek 前排空 pending output（16.13 语义面）。
        self.drain_out_buffer()?;
        let pos = match &mut self.mode {
            FileMode::Read(r) => r.seek(whence)?,
            FileMode::Write(f) => f.seek(whence)?,
            FileMode::ReadWrite(r) => {
                let p = r.seek(whence)?;
                self.rw_pos = Some(p);
                p
            }
        };
        // tclsh：seek 清 EOF 位（seek 回退后可继续读）。
        self.at_eof = false;
        Ok(pos)
    }
    fn tell(&mut self) -> io::Result<u64> {
        // append 打开面（io-34.19）：tell = 文件尾；ReadWrite 逻辑位由 rw_pos 记账。
        if let Some(pos) = self.rw_pos {
            return Ok(pos);
        }
        if self.append_opened {
            return self.mode.file().metadata().map(|m| m.len());
        }
        let was_eof = self.at_eof;
        let pos = self.seek(io::SeekFrom::Current(0))?;
        self.at_eof = was_eof;
        Ok(pos)
    }
    /// 原始字节回推（eofchar 不消费语义）：BufReader 的 relative seek
    /// 从**逻辑位**回卷并弃预读缓冲；ReadWrite 同步 rw_pos。
    fn unread_bytes(&mut self, data: &[u8]) {
        if !data.is_empty() {
            let was_eof = self.at_eof;
            let _ = self.seek(io::SeekFrom::Current(-(data.len() as i64)));
            self.at_eof = was_eof;
        }
    }
    channel_methods! {
        /// X13/chan-16.13：pending input = 输入缓冲余量（BufReader 预读
        /// 残余——oracle 16.8 钉形 = 8）；pending output = out_buf 长
        ///（16.13 钉形 = 513/0）。
        fn eof(&self) -> bool { self.at_eof }
        fn out_buffer_mut(&mut self) -> Option<&mut Vec<u8>> { Some(&mut self.out_buf) }
        fn pending_input(&self) -> usize { self.mode.reader().map_or(0, |r| r.buffer().len()) }
        fn pending_output(&self) -> usize { self.out_buf.len() }
        fn set_at_eof(&mut self) { self.at_eof = true }
        fn clear_at_eof(&mut self) { self.at_eof = false }
        fn set_length(&mut self, len: u64) -> io::Result<()> { match &mut self.mode { FileMode::Write(f) => f.set_len(len), FileMode::ReadWrite(r) => r.get_mut().set_len(len), FileMode::Read(_) => Err(perm_err("channel wasn't opened for writing")) } }
        fn is_readable(&self) -> bool { !matches!(self.mode, FileMode::Write(_)) }
        fn is_writable(&self) -> bool { !matches!(self.mode, FileMode::Read(_)) }
        fn channel_type(&self) -> &'static str { "file" }
        #[cfg(all(feature = "net", unix))]
        fn watch_fds(&self) -> Vec<std::os::fd::RawFd> { vec![self.mode.file().as_raw_fd()] }
    }
    /// 块读快路径面：BufReader 自身的缓冲即预读块（fill_buf/consume
    /// 不脱同步——tell/seek/r+ 写回卷的位置语义仍由 BufReader 记账）。
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        let r = self
            .mode
            .reader_mut()
            .ok_or_else(|| unsup_err("channel wasn't opened for reading"))?;
        let buf = r.fill_buf()?;
        self.at_eof |= buf.is_empty();
        Ok(buf)
    }
    fn buf_consume(&mut self, n: usize) {
        if n == 0 {
            return;
        }
        if let Some(r) = self.mode.reader_mut() {
            BufRead::consume(r, n);
        }
        if matches!(self.mode, FileMode::ReadWrite(_)) {
            if let Some(pos) = self.rw_pos.as_mut() {
                *pos += n as u64;
            }
        }
    }
    fn close(mut self: Box<Self>) -> io::Result<()> {
        // X13/chan-16.13：close 前排空 pending output（oracle 全缓冲
        // 语义——未 flush 的内容必须落盘）。
        let _ = self.drain_out_buffer();
        Ok(())
    }
    #[cfg(unix)]
    fn dup_for_child(&mut self, _write: bool) -> io::Result<Option<std::os::fd::OwnedFd>> {
        // A duplicate shares the file's position: what the child writes
        // lands where this channel would write it.
        dup_raw(self.mode.file().as_raw_fd()).map(Some)
    }
    #[cfg(all(feature = "net", unix))]
    fn poll_readiness(&mut self, want_read: bool, want_write: bool) -> Option<Readiness> {
        let fd = self.mode.file().as_raw_fd();
        let has_buf = self.mode.reader().is_some_and(|r| !r.buffer().is_empty());
        let events: libc::c_short = (if want_read && !has_buf {
            libc::POLLIN
        } else {
            0
        }) | (if want_write { libc::POLLOUT } else { 0 });
        let re = if events != 0 {
            poll_revents(fd, events)
        } else {
            0
        };
        Some(Readiness {
            readable: want_read
                && (has_buf || (re & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0)),
            writable: want_write && (re & (libc::POLLOUT | libc::POLLHUP | libc::POLLERR) != 0),
        })
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  PipeChannel (child process) — exec 门内（同 icu_ffi 门）：唯一构造点
//  = chan_io open_pipe 的 `#[cfg(all(unix, feature = "exec"))]` 臂；无
//  OS 进程模型的目标（wasm 等）整块不编译（exec_cmd::ExitKind 等符号
//  不进链接面）。PipeCloseError 在门外（纯数据载荷，cmd_close 的
//  downcast 位是 io 面非 exec 面）。
// ═══════════════════════════════════════════════════════════════════════

/// A channel wrapping a child process's stdin/stdout.
#[cfg(all(unix, feature = "exec"))]
pub(crate) struct PipeChannel {
    child: std::process::Child,
    /// 管线其余阶段的子进程（tclPipe.c TclCreatePipeline：`|` 分段每段
    /// 一进程；pids()/close 的 wait 全量覆盖）。首段在 `child`。
    extra_children: Vec<std::process::Child>,
    /// 子进程 stderr 捕获读端（Tcl_OpenCommandChannel 的 TCL_STDERR
    /// 面：open 管线的 stderr 进临时文件——TclpCreateTempFile(NULL)——
    /// close 时读回：内容非空 → close 报错（内容为消息）；全空且子进程
    /// 退出码非 0 → "child process exited abnormally"（TclClosePipeChannel
    /// 律，io-20.5/io-58.1 oracle 钉形 2026-12-10）。
    stderr_capture: Option<std::fs::File>,
    reader: Option<BufReader<std::process::ChildStdout>>,
    writer: Option<std::process::ChildStdin>,
    at_eof: bool,
    /// X13/io.test（2026-12-09）：`-blocking 0` 旗（fd O_NONBLOCK）。
    blocking: bool,
    /// X13/io.test：非阻塞现无数据的 WouldBlock 位（gets = -1/blocked）。
    would_block: bool,
    /// B 面（io-53.4，tclIO.c FlushChannel 非阻塞面对应物）：非阻塞
    /// 写溢出队列——puts/fcopy 写满管道缓冲（EAGAIN）后残余留驻，
    /// writable 事件续传（bg_flush_step）。
    out_buf: Vec<u8>,
}

#[cfg(all(unix, feature = "exec"))]
impl PipeChannel {
    /// 管线通道（TclCreatePipeline 全量面）：首段 + 中间段 + 显式 os
    /// pipe 端 + stderr 捕获读端（对应 TclpCreateCommandChannel(outPipe,
    /// inPipe, errFile, numPids, pidPtr)）。
    pub fn from_parts(
        child: std::process::Child,
        extra_children: Vec<std::process::Child>,
        reader: Option<std::process::ChildStdout>,
        writer: Option<std::process::ChildStdin>,
        stderr_capture: Option<std::fs::File>,
    ) -> Self {
        PipeChannel {
            child,
            extra_children,
            stderr_capture,
            reader: reader.map(BufReader::new),
            writer,
            at_eof: false,
            blocking: true,
            would_block: false,
            out_buf: Vec::new(),
        }
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    fn collect_children(
        &mut self,
        try_only: bool,
    ) -> Vec<(u32, crate::interp::commands::exec_cmd::ExitKind)> {
        use crate::interp::commands::exec_cmd::exit_kind;
        std::iter::once(&mut self.child)
            .chain(self.extra_children.iter_mut())
            .filter_map(|c| {
                let st = if try_only {
                    c.try_wait().ok().flatten()
                } else {
                    c.wait().ok()
                };
                st.map(|s| (c.id(), exit_kind(&s)))
            })
            .collect()
    }

    /// close 的子进程收尾（TclClosePipeChannel）：全量 wait + stderr
    /// 捕获读回。错误形：stderr 内容（剥一个尾 \n）→ 内容即消息
    /// （EC NONE）；无 stderr 且任一子退出码非 0 → "child process
    /// exited abnormally"（EC CHILDSTATUS pid code）。
    fn wait_and_collect(&mut self) -> io::Result<()> {
        use crate::interp::commands::exec_cmd::{
            exit_kind, process_detach_mark, process_record_exit, signal_text, ExitKind,
        };
        let (mut status, mut killed) = (None, None);
        let pid0 = self.child.id();
        if let Ok(st) = self.child.wait() {
            let kind = exit_kind(&st);
            match kind {
                ExitKind::Code(c) => status = Some(c),
                ExitKind::Signal(sig) => {
                    let (name, msg) = signal_text(sig);
                    killed = Some((pid0, name, msg));
                }
                ExitKind::Ok => {}
            }
            process_record_exit(pid0, kind);
        }
        for c in self.extra_children.iter_mut() {
            if let Ok(st) = c.wait() {
                process_record_exit(c.id(), exit_kind(&st));
            }
        }
        process_detach_mark(pid0);
        for c in self.extra_children.iter() {
            process_detach_mark(c.id());
        }
        if let Some(f) = self.stderr_capture.as_mut() {
            let mut content = Vec::new();
            let _ = f.read_to_end(&mut content);
            let mut text = String::from_utf8_lossy(&content).into_owned();
            strip_eol(&mut text);
            if !text.is_empty() {
                return Err(PipeCloseError::err(text, None, None));
            }
        }
        if let Some((pid, name, msg)) = killed {
            return Err(PipeCloseError::err(
                format!("child killed: {}", msg),
                None,
                Some((pid, name.to_string(), msg.to_string())),
            ));
        }
        if let Some(code) = status {
            if code != 0 {
                return Err(PipeCloseError::err(
                    "child process exited abnormally".to_string(),
                    Some((pid0, code)),
                    None,
                ));
            }
        }
        Ok(())
    }
}

/// strict EILSEQ 判废段读错误载荷（io::Error downcast 位）：partial =
/// 本次读调用已解码的字符（cmd_read 的 -data 选项位——阻塞通道才附，
/// tclIOCmd.c Tcl_ReadObjCmd 律）。
pub(crate) struct EilseqReadError {
    pub partial: String,
}

impl std::fmt::Display for EilseqReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("invalid or incomplete multibyte or wide character")
    }
}

impl std::fmt::Debug for EilseqReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EilseqReadError")
            .field("partial", &self.partial)
            .finish()
    }
}

impl std::error::Error for EilseqReadError {}

/// close 的管线子进程错误载荷（read_io_err 同款 downcast 位）：text =
/// close 报错消息；child_status = 退出码非 0 的 (首段 pid, code)——
/// errorCode CHILDSTATUS <pid> <code>（tclProcess.c 钉形）。
pub(crate) struct PipeCloseError {
    pub text: String,
    pub child_status: Option<(u32, i32)>,
    pub child_kill: Option<(u32, String, String)>,
}

impl PipeCloseError {
    fn err(
        text: String,
        child_status: Option<(u32, i32)>,
        child_kill: Option<(u32, String, String)>,
    ) -> io::Error {
        io::Error::other(Self {
            text,
            child_status,
            child_kill,
        })
    }
}

impl std::fmt::Debug for PipeCloseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PipeCloseError")
            .field("text", &self.text)
            .finish()
    }
}

impl std::fmt::Display for PipeCloseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::error::Error for PipeCloseError {}

#[cfg(all(unix, feature = "exec"))]
impl Channel for PipeChannel {
    fn read_bytes(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let r = self
            .reader
            .as_mut()
            .ok_or_else(|| perm_err("pipe channel not readable"))?;
        let n = r.read(buf)?;
        self.at_eof |= n == 0;
        Ok(n)
    }
    fn read_line(&mut self) -> io::Result<Option<String>> {
        let r = self
            .reader
            .as_mut()
            .ok_or_else(|| perm_err("pipe channel not readable"))?;
        let line = read_line_strip(r)?;
        self.at_eof |= line.is_none();
        Ok(line)
    }
    fn read_all(&mut self) -> io::Result<String> {
        let r = self
            .reader
            .as_mut()
            .ok_or_else(|| perm_err("pipe channel not readable"))?;
        let s = read_all_string(r)?;
        self.at_eof = true;
        Ok(s)
    }
    fn write_bytes(&mut self, data: &[u8]) -> io::Result<usize> {
        self.writer
            .as_mut()
            .ok_or_else(|| perm_err("pipe channel not writable"))?
            .write(data)
    }
    fn flush(&mut self) -> io::Result<()> {
        let mut queued = std::mem::take(&mut self.out_buf);
        if !queued.is_empty() {
            let off = match &mut self.writer {
                Some(w) => match write_stall(w, &queued) {
                    Ok(off) => off,
                    Err(e) => {
                        self.out_buf = queued;
                        return Err(e);
                    }
                },
                None => 0,
            };
            if off < queued.len() {
                self.out_buf = queued.split_off(off);
            }
        }
        self.writer.as_mut().map_or(Ok(()), |w| w.flush())
    }
    seek_unsupported!("pipe channel is not seekable");
    channel_methods! {
        fn tell(&mut self) -> io::Result<u64> { self.seek(io::SeekFrom::Current(0)) }
        fn eof(&self) -> bool { self.at_eof }
        fn set_at_eof(&mut self) { self.at_eof = true }
        fn clear_at_eof(&mut self) { self.at_eof = false }
        fn input_blocked(&self) -> bool { self.would_block }
        fn set_input_blocked(&mut self, blocked: bool) { self.would_block = blocked }
        fn is_readable(&self) -> bool { self.reader.is_some() }
        fn is_writable(&self) -> bool { self.writer.is_some() }
        fn channel_type(&self) -> &'static str { "pipe" }
        /// B 面（io-53.4）：非阻塞写溢出队列面（emit_overflowable /
        /// bg_flush_step 的落点；pending output 计数同步）。
        fn out_buffer_mut(&mut self) -> Option<&mut Vec<u8>> { Some(&mut self.out_buf) }
        fn pending_output(&self) -> usize { self.out_buf.len() }
    }
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        let r = self
            .reader
            .as_mut()
            .ok_or_else(|| unsup_err("pipe channel not readable"))?;
        let buf = match r.fill_buf() {
            Ok(buf) => buf,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                self.would_block = true;
                return Ok(&[]);
            }
            Err(e) => return Err(e),
        };
        if buf.is_empty() {
            self.at_eof = true;
        } else {
            self.would_block = false;
            self.at_eof = false;
        }
        Ok(buf)
    }
    fn buf_consume(&mut self, n: usize) {
        if n != 0 {
            if let Some(r) = &mut self.reader {
                BufRead::consume(r, n);
            }
        }
    }
    fn close(mut self: Box<Self>) -> io::Result<()> {
        drop(self.writer.take());
        drop(self.reader.take());
        // PipeClose2Proc 律（oracle 钉形 2026-12-10）：**非阻塞**管线
        // close → detach（不 wait、无错误、stderr 捕获丢弃——p_wait5
        // 钉形 CLOSED-NONBLOCK）；**阻塞** close → 全段 wait + stderr
        // 读回（wait_and_collect 的错误形）。
        if self.blocking {
            self.wait_and_collect()
        } else {
            drop(self.stderr_capture.take());
            Ok(())
        }
    }
    fn close_at_exit(mut self: Box<Self>) -> io::Result<()> {
        // Leaving the process: drop the pipe ends — the child reads EOF,
        // or takes SIGPIPE on its next write — and let its handle go
        // without the wait above. tclsh's `exit` does not wait either
        // (`set f [open "|sleep 3"]; exit 0` took 3 seconds here).
        drop(self.writer.take());
        drop(self.reader.take());
        drop(self.stderr_capture.take());
        Ok(())
    }
    fn close_side(&mut self, write: bool) -> io::Result<()> {
        // Tcl_CloseEx → PipeClose2Proc：半关 = 仅落对应侧 fd（inFile/
        // outFile），不取子进程、不动 errorFile——chan-io-28.6（close w
        // 后子进程见 EOF 续读、读侧继续可用）。
        if write {
            drop(self.writer.take());
        } else {
            drop(self.reader.take());
        }
        Ok(())
    }
    #[cfg(unix)]
    fn dup_for_child(&mut self, write: bool) -> io::Result<Option<std::os::fd::OwnedFd>> {
        let bad = || io::Error::from_raw_os_error(9);
        let fd = if write {
            self.writer.as_ref().ok_or_else(bad)?.as_raw_fd()
        } else {
            self.reader.as_ref().ok_or_else(bad)?.get_ref().as_raw_fd()
        };
        dup_raw(fd).map(Some)
    }
    /// X13/io.test（2026-12-09）：`-blocking 0` 落 fd 层 O_NONBLOCK——
    /// fill_buf 的 EAGAIN → 空表 + would_block 位（gets = -1/blocked，
    /// 数据留缓冲）。旗面（cfg.blocking）之外的 raw read 阻塞面由此关
    /// 断（io-6.7 的第二次 gets 曾阻塞 read_line 恒挂）。
    fn set_sock_blocking(&mut self, enable: bool) -> Option<io::Result<()>> {
        self.blocking = enable;
        #[cfg(all(unix, any(feature = "clock", feature = "net", feature = "exec")))]
        for fd in [
            self.reader.as_ref().map(|r| r.get_ref().as_raw_fd()),
            self.writer.as_ref().map(|w| w.as_raw_fd()),
        ]
        .into_iter()
        .flatten()
        {
            if let Err(e) = set_fd_blocking(fd, enable) {
                return Some(Err(e));
            }
        }
        Some(Ok(()))
    }
    fn pids(&self) -> Vec<u32> {
        let mut v = vec![self.child.id()];
        v.extend(self.extra_children.iter().map(|c| c.id()));
        v
    }
    fn pipe_try_wait(&mut self) -> Vec<(u32, crate::interp::commands::exec_cmd::ExitKind)> {
        self.collect_children(true)
    }
    fn pipe_wait(&mut self) -> Vec<(u32, crate::interp::commands::exec_cmd::ExitKind)> {
        self.collect_children(false)
    }
    #[cfg(all(feature = "net", unix))]
    fn watch_fds(&self) -> Vec<std::os::fd::RawFd> {
        [
            self.reader.as_ref().map(|r| r.get_ref().as_raw_fd()),
            self.writer.as_ref().map(|w| w.as_raw_fd()),
        ]
        .into_iter()
        .flatten()
        .collect()
    }
    #[cfg(all(feature = "net", unix))]
    fn poll_readiness(&mut self, want_read: bool, want_write: bool) -> Option<Readiness> {
        let readable = want_read
            && self.reader.as_ref().is_some_and(|r| {
                !r.buffer().is_empty()
                    || poll_revents(r.get_ref().as_raw_fd(), libc::POLLIN)
                        & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)
                        != 0
            });
        let writable = want_write
            && self.writer.as_ref().is_some_and(|w| {
                poll_revents(w.as_raw_fd(), libc::POLLOUT)
                    & (libc::POLLOUT | libc::POLLHUP | libc::POLLERR)
                    != 0
            });
        Some(Readiness { readable, writable })
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  MemoryInputPipe  — Wasmtime-inspired virtual read pipe
// ═══════════════════════════════════════════════════════════════════════

/// A readable in-memory pipe backed by `Arc<Mutex<Cursor<Vec<u8>>>>`.
///
/// Inspired by Wasmtime's `MemoryInputPipe`.  The `Arc<Mutex<…>>` design
/// lets an embedder write data to the buffer *after* handing the pipe to
/// the interpreter — useful for feeding stdin programmatically.
///
/// ```ignore
/// let data = Arc::new(Mutex::new(Cursor::new(b"hello\n".to_vec())));
/// interp.channels.set_stdin(Box::new(MemoryInputPipe::from_shared(data.clone())));
/// ```
#[derive(Clone)]
pub struct MemoryInputPipe {
    // perf-lint:expect(PERF003, reason = "channel state shared across reader/writer threads — Arc<Mutex> is the thread-safety contract, not a perf dodge")
    buf: Arc<Mutex<Cursor<Vec<u8>>>>,
}

impl MemoryInputPipe {
    /// Create a pipe pre-loaded with `data`.
    pub fn new(data: impl Into<Vec<u8>>) -> Self {
        Self {
            buf: Arc::new(Mutex::new(Cursor::new(data.into()))),
        }
    }

    /// Create from a shared buffer (allows external writes after creation).
    // perf-lint:expect(PERF003, reason = "channel state shared across reader/writer threads — Arc<Mutex> is the thread-safety contract, not a perf dodge")
    pub fn from_shared(buf: Arc<Mutex<Cursor<Vec<u8>>>>) -> Self {
        Self { buf }
    }
}

impl From<&str> for MemoryInputPipe {
    fn from(s: &str) -> Self {
        Self::new(s.as_bytes().to_vec())
    }
}

impl From<String> for MemoryInputPipe {
    fn from(s: String) -> Self {
        Self::new(s.into_bytes())
    }
}

impl From<Vec<u8>> for MemoryInputPipe {
    fn from(v: Vec<u8>) -> Self {
        Self::new(v)
    }
}

impl Channel for MemoryInputPipe {
    fn read_line(&mut self) -> io::Result<Option<String>> {
        let mut inner = self.buf.lock().unwrap_or_else(|p| p.into_inner());
        read_line_strip(&mut *inner)
    }
    fn read_all(&mut self) -> io::Result<String> {
        let mut inner = self.buf.lock().unwrap_or_else(|p| p.into_inner());
        read_all_string(&mut *inner)
    }
    fn seek(&mut self, whence: io::SeekFrom) -> io::Result<u64> {
        let mut inner = self.buf.lock().unwrap_or_else(|p| p.into_inner());
        inner.seek(whence)
    }
    channel_methods! {
        fn read_bytes(&mut self, buf: &mut [u8]) -> io::Result<usize> { self.buf.lock().unwrap_or_else(|p| p.into_inner()).read(buf) }
        fn write_bytes(&mut self, _data: &[u8]) -> io::Result<usize> { Err(perm_err("MemoryInputPipe is read-only")) }
        fn flush(&mut self) -> io::Result<()> { Ok(()) }
        fn tell(&mut self) -> io::Result<u64> { self.seek(io::SeekFrom::Current(0)) }
        fn eof(&self) -> bool { self.buf.lock().map_or(true, |inner| inner.position() >= inner.get_ref().len() as u64) }
        fn close(self: Box<Self>) -> io::Result<()> { Ok(()) }
    }
    channel_meta_plain!("memory", true, false);
}

// ══════════════════════════════════════════════════════
//  PipePair — connected in-memory pipe (`chan pipe`)
// ══════════════════════════════════════════════════════

/// Shared buffer behind a `chan pipe` pair.
struct PipeShared {
    buf: Mutex<Vec<u8>>,
    /// Cleared when the write end is closed — after that, reads at the end
    /// of the buffer report EOF.
    open: std::sync::atomic::AtomicBool,
}

impl PipeShared {
    fn new() -> Arc<Self> {
        Arc::new(PipeShared {
            buf: Mutex::new(Vec::new()),
            open: std::sync::atomic::AtomicBool::new(true),
        })
    }
}

/// Read end of a `chan pipe` pair.
pub struct PipeReaderEnd {
    shared: Arc<PipeShared>,
    pos: usize,
}

/// Write end of a `chan pipe` pair.
pub struct PipeWriterEnd {
    shared: Arc<PipeShared>,
}

/// Create a connected `chan pipe` pair: (read end, write end).
pub fn pipe_pair() -> (PipeReaderEnd, PipeWriterEnd) {
    let shared = PipeShared::new();
    (
        PipeReaderEnd {
            shared: shared.clone(),
            pos: 0,
        },
        PipeWriterEnd { shared },
    )
}

impl Channel for PipeReaderEnd {
    /// X13/chan-17.4（oracle 2026-12-08）：`chan pipe` = 进程内共享缓
    /// 冲 pipe（无 fd）——readiness = **同步缓冲检查**（有未读数据即
    /// readable；poll/fd 机器不适用）。事件泵逐泵调用即触发 readable
    /// 处理器（17.4 钉形：写后 FIRED）。
    #[cfg(all(feature = "net", unix))]
    fn poll_readiness(&mut self, want_read: bool, _want_write: bool) -> Option<Readiness> {
        let inner = self.shared.buf.lock().unwrap_or_else(|p| p.into_inner());
        let readable = want_read && inner.len() > self.pos;
        Some(Readiness {
            readable,
            writable: false,
        })
    }
    fn read_bytes(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let inner = self.shared.buf.lock().unwrap_or_else(|p| p.into_inner());
        let n = buf.len().min(inner.len().saturating_sub(self.pos));
        buf[..n].copy_from_slice(&inner[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
    fn read_line(&mut self) -> io::Result<Option<String>> {
        let inner = self.shared.buf.lock().unwrap_or_else(|p| p.into_inner());
        let rest = &inner[self.pos..];
        if rest.is_empty() {
            return Ok(None);
        }
        let n = rest
            .iter()
            .position(|&b| b == b'\n')
            .map_or(rest.len(), |k| k + 1);
        let mut s = String::from_utf8_lossy(&rest[..n]).into_owned();
        self.pos += n;
        strip_eol(&mut s);
        Ok(Some(s))
    }
    fn read_all(&mut self) -> io::Result<String> {
        let inner = self.shared.buf.lock().unwrap_or_else(|p| p.into_inner());
        let out = inner[self.pos..].to_vec();
        self.pos = inner.len();
        Ok(String::from_utf8_lossy(&out).into_owned())
    }
    fn eof(&self) -> bool {
        !self.shared.open.load(std::sync::atomic::Ordering::SeqCst)
            && self.pos >= self.shared.buf.lock().map(|b| b.len()).unwrap_or(0)
    }
    channel_methods! {
        fn write_bytes(&mut self, _data: &[u8]) -> io::Result<usize> { Err(perm_err("pipe read end is not writable")) }
        fn flush(&mut self) -> io::Result<()> { Ok(()) }
        fn tell(&mut self) -> io::Result<u64> { Ok(self.pos as u64) }
        fn close(self: Box<Self>) -> io::Result<()> { Ok(()) }
    }
    seek_unsupported!("pipe is not seekable");
    channel_meta_plain!("pipe", true, false);
}

impl Channel for PipeWriterEnd {
    /// X13/chan-17.4：写端恒 writable（进程内缓冲无界）。
    #[cfg(all(feature = "net", unix))]
    fn poll_readiness(&mut self, _want_read: bool, want_write: bool) -> Option<Readiness> {
        Some(Readiness {
            readable: false,
            writable: want_write,
        })
    }
    deny_read_methods!("pipe write end is not readable");
    fn write_bytes(&mut self, data: &[u8]) -> io::Result<usize> {
        let mut inner = self.shared.buf.lock().unwrap_or_else(|p| p.into_inner());
        inner.extend_from_slice(data);
        Ok(data.len())
    }
    fn tell(&mut self) -> io::Result<u64> {
        let inner = self.shared.buf.lock().unwrap_or_else(|p| p.into_inner());
        Ok(inner.len() as u64)
    }
    fn close(self: Box<Self>) -> io::Result<()> {
        self.shared
            .open
            .store(false, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
    channel_methods! {
        fn flush(&mut self) -> io::Result<()> { Ok(()) }
        fn eof(&self) -> bool { false }
    }
    seek_unsupported!("pipe is not seekable");
    channel_meta_plain!("pipe", false, true);
}

// ══════════════════════════════════════════════════════
//  PlaceholderChannel — handle for reflected channels (chan create)
// ══════════════════════════════════════════════════════

/// Placeholder channel registered for a reflected channel. Actual I/O is
/// routed through the handler script by the command layer; this object only
/// carries the direction flags and keeps the handle alive in the table.
pub struct PlaceholderChannel {
    readable: bool,
    writable: bool,
}

impl PlaceholderChannel {
    pub fn new(readable: bool, writable: bool) -> Self {
        PlaceholderChannel { readable, writable }
    }
}

impl Channel for PlaceholderChannel {
    channel_methods! {
        fn read_bytes(&mut self, _buf: &mut [u8]) -> io::Result<usize> { Ok(0) }
        fn read_line(&mut self) -> io::Result<Option<String>> { Ok(None) }
        fn read_all(&mut self) -> io::Result<String> { Ok(String::new()) }
        fn write_bytes(&mut self, data: &[u8]) -> io::Result<usize> { Ok(data.len()) }
        fn flush(&mut self) -> io::Result<()> { Ok(()) }
        fn seek(&mut self, _whence: io::SeekFrom) -> io::Result<u64> { Ok(0) }
        fn tell(&mut self) -> io::Result<u64> { Ok(0) }
        fn eof(&self) -> bool { true }
        fn close(self: Box<Self>) -> io::Result<()> { Ok(()) }
        fn is_readable(&self) -> bool { self.readable }
        fn is_writable(&self) -> bool { self.writable }
        fn channel_type(&self) -> &'static str { "reflected" }
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  MemoryOutputPipe — Wasmtime-inspired virtual write pipe
// ═══════════════════════════════════════════════════════════════════════

/// A writable in-memory pipe with an optional capacity limit.
///
/// Inspired by Wasmtime's `MemoryOutputPipe`. The `Arc<Mutex<Vec<u8>>>`
/// design lets an embedder read the captured output after execution.
///
/// ```ignore
/// let capture = Arc::new(Mutex::new(Vec::new()));
/// interp.channels.set_stdout(Box::new(
///     MemoryOutputPipe::from_shared(capture.clone(), 1 << 20),
/// ));
/// interp.eval("puts {hello world}").unwrap();
/// let output = capture.lock().unwrap_or_else(|p| p.into_inner()).clone();
/// assert_eq!(String::from_utf8(output).unwrap(), "hello world\n");
/// ```
#[derive(Clone)]
pub struct MemoryOutputPipe {
    // perf-lint:expect(PERF003, reason = "channel state shared across reader/writer threads — Arc<Mutex> is the thread-safety contract, not a perf dodge")
    buf: Arc<Mutex<Vec<u8>>>,
    capacity: usize,
}

impl MemoryOutputPipe {
    /// Create a new output pipe with the given capacity (bytes).
    /// Use `usize::MAX` for unlimited.
    pub fn new(capacity: usize) -> Self {
        Self {
            buf: Arc::new(Mutex::new(Vec::new())),
            capacity,
        }
    }

    /// Create an output pipe backed by a shared buffer.
    // perf-lint:expect(PERF003, reason = "channel state shared across reader/writer threads — Arc<Mutex> is the thread-safety contract, not a perf dodge")
    pub fn from_shared(buf: Arc<Mutex<Vec<u8>>>, capacity: usize) -> Self {
        Self { buf, capacity }
    }

    /// Snapshot the current contents.
    pub fn contents(&self) -> Vec<u8> {
        self.buf.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Try to unwrap the inner buffer (only succeeds if this is the last reference).
    pub fn try_into_inner(self) -> Option<Vec<u8>> {
        Arc::into_inner(self.buf).map(|m| m.into_inner().unwrap_or_else(|e| e.into_inner()))
    }
}

impl Channel for MemoryOutputPipe {
    deny_read_methods!("MemoryOutputPipe is write-only");
    fn write_bytes(&mut self, data: &[u8]) -> io::Result<usize> {
        let mut inner = self.buf.lock().unwrap_or_else(|p| p.into_inner());
        let available = self.capacity.saturating_sub(inner.len());
        if available == 0 {
            return Err(io::Error::other("MemoryOutputPipe capacity exceeded"));
        }
        let n = data.len().min(available);
        inner.extend_from_slice(&data[..n]);
        Ok(n)
    }
    seek_unsupported!("MemoryOutputPipe is not seekable");
    fn tell(&mut self) -> io::Result<u64> {
        let inner = self.buf.lock().unwrap_or_else(|p| p.into_inner());
        Ok(inner.len() as u64)
    }
    channel_meta_ok!("memory", false, true, false);
}

// ═══════════════════════════════════════════════════════════════════════
//  SinkChannel — /dev/null
// ═══════════════════════════════════════════════════════════════════════

/// A write-only channel that discards all data (like `/dev/null`).
/// Inspired by Wasmtime's `SinkOutputStream`.
#[derive(Clone, Copy)]
pub struct SinkChannel;

impl Channel for SinkChannel {
    deny_read_methods!("SinkChannel is write-only");
    seek_unsupported!("SinkChannel is not seekable");
    channel_meta_ok!("null", false, true, false);
    channel_methods! {
        fn write_bytes(&mut self, data: &[u8]) -> io::Result<usize> { Ok(data.len()) }
        fn tell(&mut self) -> io::Result<u64> { Ok(0) }
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  Helpers
// ═══════════════════════════════════════════════════════════════════════

/// Strip trailing \n and optionally preceding \r (CRLF → empty).
fn strip_eol(s: &mut String) {
    if s.ends_with('\n') {
        s.pop();
    }
    if s.ends_with('\r') {
        s.pop();
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  Cursor<Vec<u8>> → BufRead (needed by MemoryInputPipe::read_line)
// ═══════════════════════════════════════════════════════════════════════
// `Cursor<Vec<u8>>` already implements `BufRead`, so no extra impl needed.

// ═══════════════════════════════════════════════════════════════════════
//  Tests
// ═══════════════════════════════════════════════════════════════════════

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(shared: &Arc<Mutex<Vec<u8>>>) -> Vec<u8> {
        shared.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    #[test]
    fn test_memory_input_pipe_basic() {
        let mut pipe = MemoryInputPipe::new(b"hello world\n".to_vec());
        let line = pipe.read_line().unwrap();
        assert_eq!(line, Some("hello world".to_string()));
        let line2 = pipe.read_line().unwrap();
        assert_eq!(line2, None);
        assert!(pipe.eof());
    }

    #[test]
    fn test_memory_input_pipe_read_bytes() {
        let mut pipe = MemoryInputPipe::new(b"abcdef".to_vec());
        let mut buf = [0u8; 3];
        let n = pipe.read_bytes(&mut buf).unwrap();
        assert_eq!(n, 3);
        assert_eq!(&buf, b"abc");
        let n2 = pipe.read_bytes(&mut buf).unwrap();
        assert_eq!(n2, 3);
        assert_eq!(&buf, b"def");
    }

    #[test]
    fn test_memory_output_pipe_basic() {
        let mut pipe = MemoryOutputPipe::new(1024);
        let n = pipe.write_bytes(b"hello").unwrap();
        assert_eq!(n, 5);
        let n2 = pipe.write_bytes(b" world").unwrap();
        assert_eq!(n2, 6);
        assert_eq!(pipe.contents(), b"hello world");
    }

    #[test]
    fn test_memory_output_pipe_capacity() {
        let mut pipe = MemoryOutputPipe::new(5);
        let n = pipe.write_bytes(b"hello").unwrap();
        assert_eq!(n, 5);
        // Exceeds capacity
        let result = pipe.write_bytes(b"x");
        assert!(result.is_err());
    }

    #[test]
    fn test_memory_output_pipe_shared() {
        let shared = Arc::new(Mutex::new(Vec::new()));
        let mut pipe = MemoryOutputPipe::from_shared(shared.clone(), usize::MAX);
        pipe.write_bytes(b"test").unwrap();
        assert_eq!(snapshot(&shared), b"test");
    }

    #[test]
    fn test_sink_channel() {
        let mut sink = SinkChannel;
        let n = sink.write_bytes(b"discarded").unwrap();
        assert_eq!(n, 9);
        assert!(!sink.eof());
        assert!(!sink.is_readable());
        assert!(sink.is_writable());
    }

    #[test]
    fn test_channel_table_set_stdin() {
        let mut table = ChannelTable::new();
        let input = MemoryInputPipe::from("line one\nline two\n");
        table.set_stdin(Box::new(input));
        let mut ch = table.get_mut("stdin").unwrap();
        let line = ch.read_line().unwrap();
        assert_eq!(line, Some("line one".to_string()));
    }

    #[test]
    fn test_channel_table_set_stdout_capture() {
        let capture = Arc::new(Mutex::new(Vec::new()));
        let mut table = ChannelTable::new();
        table.set_stdout(Box::new(MemoryOutputPipe::from_shared(
            capture.clone(),
            usize::MAX,
        )));
        let mut ch = table.get_mut("stdout").unwrap();
        let mut cfg = ChannelConfig::default();
        // X13 表项守卫形（RefMut 解引用）；输出阶段机（tclIO.c Write
        // 同构）：full 缓冲下写入滞留 stage（10 字节 < buffer_size，
        // 不触发满块隐式冲刷）；显式排空（Tcl_Flush → FlushChannel
        // 全队列）才落通道。
        channel_write_str_cfg(&mut *ch, &mut cfg, "captured!\n").unwrap();
        assert_eq!(snapshot(&capture), b"");
        drain_out_stage(&mut *ch, &mut cfg).unwrap();
        assert_eq!(snapshot(&capture), b"captured!\n");
    }

    #[test]
    fn test_channel_table_register_new() {
        let mut table = ChannelTable::new();
        let pipe = MemoryInputPipe::from("data");
        let id = table.register_new(Box::new(pipe));
        assert!(id.starts_with("file"));
        assert!(table.contains(&id));
    }
}

/// std::fs file-channel constructor — the NativeFs data plane (extracted
/// from the former inline `open_file` body; behavior identical).
pub(crate) fn open_file_channel(
    path: &str,
    mode: &str,
    permissions: u32,
) -> io::Result<(Box<dyn Channel>, bool)> {
    #[cfg(not(unix))]
    let _ = permissions;
    let acc = parse_open_access(mode)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, OpenAccessError(e)))?;
    let mut opts = std::fs::OpenOptions::new();
    opts.read(acc.read)
        .write(acc.write)
        .append(acc.append)
        .create(acc.create)
        .truncate(acc.truncate)
        .create_new(acc.exclusive && acc.create);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, permissions);
    let mut f = opts.open(path)?;
    if acc.seek_to_end {
        let _ = f.seek(io::SeekFrom::End(0));
    }
    let file: Box<dyn Channel> = match (acc.read, acc.write, acc.seek_to_end) {
        (true, true, true) => {
            let end = f.stream_position().unwrap_or(0);
            Box::new(FileChannel::new_readwrite_at(f, end))
        }
        (true, true, false) => Box::new(FileChannel::new_readwrite(f)),
        (true, false, _) => Box::new(FileChannel::new_read(f)),
        (false, true, _) => Box::new(FileChannel::new_write(f)),
        _ => Box::new(FileChannel::new_readwrite(f)),
    };
    Ok((file, acc.binary))
}

/// 访问串解析错误包装（io::Error 承载 + kind 识别——cmd_open 的错误
/// 分面用）。
#[derive(Debug)]
pub(crate) struct OpenAccessError(pub(crate) AccessError);

impl std::fmt::Display for OpenAccessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0.message())
    }
}

impl std::error::Error for OpenAccessError {}
