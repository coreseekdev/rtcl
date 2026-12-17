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
use std::rc::Rc;
use std::sync::{Arc, Mutex};

/// A unique channel identifier (e.g. "file3", "stdin").
pub type ChannelId = String;

// ═══════════════════════════════════════════════════════════════════════
//  Channel trait
// ═══════════════════════════════════════════════════════════════════════

/// A duplicate of a raw descriptor as an abstract HostHandle: what a child
/// process is given for a channel (`exec … >@ chan`).
#[cfg(unix)]
fn dup_handle(fd: std::os::unix::io::RawFd) -> io::Result<Box<dyn crate::host::HostHandle>> {
    use std::os::fd::BorrowedFd;
    // SAFETY: every caller holds a descriptor it has open.
    let owned = unsafe { BorrowedFd::borrow_raw(fd) }.try_clone_to_owned()?;
    Ok(Box::new(crate::host::OwnedFdHandle::new(owned)))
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
    /// 块读快路径的填充-消费面（std `BufRead` 的通道版，P1/P9 缓冲读）。
    /// `fill_buf` 返回当前可连续读取的字节（空切片 = 缓冲尽且底层读到
    /// EOF，实现应自置 EOF 位）；`buf_consume(n)` 随后报告消费。两者
    /// 之间位置语义（tell/seek/r+ 写回卷）由实现自身记账。默认不支持
    /// （读管线回落逐字节 `read_bytes` 路径，语义不变）。
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "no buffered read",
        ))
    }
    fn buf_consume(&mut self, _n: usize) {}
    fn close(self: Box<Self>) -> io::Result<()>;
    /// Close for good because the process is leaving. A real `close` may
    /// wait — a pipe channel for its child, a socket for a pending
    /// connection — and tclsh's `exit` waits for neither; channels for
    /// which that matters override this.
    /// X13/sockev（oracle 16.9 律 2026-12-08）：`-blocking 0` 落 fd 层
    /// O_NONBLOCK——旗面（cfg.blocking）之外 raw read 的阻塞面由此关
    /// 断（挂死复现 c169c：accepted socket 旗 0 fd 阻 → 二次 gets
    /// 阻塞 recv 恒挂）。缺省 None = 非 socket 面（文件/管道）无 fd
    /// 语义可落。
    fn set_sock_blocking(&mut self, _enable: bool) -> Option<io::Result<()>> {
        None
    }
    /// X13/chan-16.8：pending input = 输入缓冲余量（缺省 0——无内部
    /// 缓冲的通道面）。
    fn pending_input(&self) -> usize {
        0
    }
    /// X13/chan-16.13：pending output = TCL 级输出缓冲长（缺省 0）。
    fn pending_output(&self) -> usize {
        0
    }
    /// X13/chan-16.9（oracle 非阻塞 gets 律 2026-12-08）：无换行尾段
    /// **退回输入缓冲**（非阻塞 gets = -1/blocked 且数据留缓冲——
    /// 原形尾段消费当行返回 = 数据丢失 + 16.9 -1/36 钉形破坏）。
    /// 缺省空实现 = 非 in_buf 面。
    fn unread_bytes(&mut self, _data: &[u8]) {}
    /// X13/chan-16.9：非阻塞读 EWOULDBLOCK 位（fblocked/chan blocked）。
    fn input_blocked(&self) -> bool {
        false
    }
    /// X13/io-6.56（2026-12-09）：filter 汇流 -1 门落位（gets 无完整
    /// 行 = blocked 面——`chan blocked` 须 1）。缺省空实现。
    fn set_input_blocked(&mut self, _blocked: bool) {}
    /// X13/chan-16.13：full-buffering 的 TCL 级输出缓冲挂点（缺省
    /// None = 非 buffer 面 write-through）。调用方 = puts 编码管线。
    fn out_buffer_mut(&mut self) -> Option<&mut Vec<u8>> {
        None
    }

    fn close_at_exit(self: Box<Self>) -> io::Result<()> {
        self.close()
    }
    /// Tcl_CloseEx 半关（`close chan read|write` → close2Proc 律）：关断
    /// 单侧、通道保持开启。Ok(()) = 侧已关断（随后清该侧模式旗——
    /// CloseChannelPart 尾部 ResetFlag）；Err = 驱动不支持半关（文件族
    /// FileCloseProc 的 EINVAL 面：侧保持原样，oracle 钉形 rc1 空消息）。
    /// 默认 = EINVAL。
    fn close_side(&mut self, _write: bool) -> io::Result<()> {
        Err(io::Error::from_raw_os_error(22))
    }
    /// A descriptor a child process can use in place of this stream —
    /// `exec … >@ chan` hands it to the child.  `None` for a channel that
    /// has no descriptor to give (one over memory).
    #[cfg(unix)]
    fn dup_for_child(
        &mut self,
        write: bool,
    ) -> io::Result<Option<Box<dyn crate::host::HostHandle>>> {
        let _ = write;
        Ok(None)
    }
    fn is_readable(&self) -> bool;
    fn is_writable(&self) -> bool;
    /// Truncate a seekable, writable channel (`chan truncate`). The default
    /// implementation reports the operation as unsupported.
    fn set_length(&mut self, _len: u64) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "channel is not truncatable",
        ))
    }
    fn configure(&mut self, _cfg: &ChannelConfig) {}
    fn channel_type(&self) -> &'static str;
    /// Return associated process IDs (for pipe channels). Empty list for non-pipe channels.
    fn pids(&self) -> Vec<u32> {
        vec![]
    }
    /// tcl::process 刷新面（`tcl::process status` 对 open | 管线的
    /// WNOHANG 观察）：返回有终态的子进程 (pid, ExitKind)。缺省空 =
    /// 非管线通道。exec 门内方法（ExitKind 定义在 exec_cmd——同
    /// icu_ffi 门，无 exec 的构建组合 trait 上无此方法；调用方
    /// exec_cmd.rs 亦在 exec 门内）。
    #[cfg(feature = "exec")]
    fn pipe_try_wait(&mut self) -> Vec<(u32, crate::interp::commands::exec_cmd::ExitKind)> {
        Vec::new()
    }
    /// tcl::process `-wait` 面：阻塞等管线子进程，返回全部 (pid, ExitKind)。
    #[cfg(feature = "exec")]
    fn pipe_wait(&mut self) -> Vec<(u32, crate::interp::commands::exec_cmd::ExitKind)> {
        Vec::new()
    }
    /// socket 查询面。非 socket 通道三者皆 None。
    /// `-peername`：会补齐惰性连接（活连接等到完成，死连接置 failed
    /// 报 ENOTCONN——tclsh：async 失败后 `can't get peername: socket is
    /// not connected`）。
    fn sock_peer_addr(&mut self) -> Option<io::Result<std::net::SocketAddr>> {
        None
    }
    /// `-sockname`：被动查询（不触发连接补齐；socket 建出即绑临时
    /// 端口，tclsh async 死路实测 sockname 仍可查）。
    fn sock_local_addr(&self) -> Option<io::Result<std::net::SocketAddr>> {
        None
    }
    /// `-connecting` 值（async 连接进行中 = 1）。查询以非阻塞探测核对
    /// 内核态（tclsh 后台连接事件推进的近似）。
    fn sock_connecting(&mut self) -> Option<bool> {
        None
    }
    /// `-error`：取并清空 socket 待决错误（SO_ERROR / async 失败留存）。
    /// None = 非 socket；Some(None) = 无错；Some(Some(e)) = 有错。
    fn sock_error(&mut self) -> Option<Option<io::Error>> {
        None
    }
    /// `-keepalive`：getsockopt(SO_KEEPALIVE)。
    fn sock_keepalive(&self) -> Option<io::Result<bool>> {
        None
    }
    /// `-keepalive` 设置：setsockopt(SO_KEEPALIVE)。
    fn set_sock_keepalive(&mut self, _enable: bool) -> Option<io::Result<()>> {
        None
    }
    /// `-nodelay`：getsockopt(TCP_NODELAY)。
    fn sock_nodelay(&self) -> Option<io::Result<bool>> {
        None
    }
    /// `-nodelay` 设置：setsockopt(TCP_NODELAY)。
    fn set_sock_nodelay(&mut self, _enable: bool) -> Option<io::Result<()>> {
        None
    }
    /// 写出由驱动缓冲中（async connecting 期）：puts 不尾随 flush
    ///（tclsh -buffering full：缓冲成功即返回，外送在 flush/读补齐/
    /// close）。
    fn flush_deferred(&self) -> bool {
        false
    }
    // ── 通道就绪事件面（sockev 批：fileevent/chan event/vwait 驱动）──
    // 只覆盖 native socket 面（TcpChannel/侦听通道）；host-mediated/
    // reflected 通道面需 Host trait 扩展（事件回调进宿主事件循环），
    // 本批不做——文件/管道/std 三件/reflected 的处理器保持"存储不
    // 触发"（specs/DIVERGENCES.md sockev 节归档）。

    /// 侦听面（`socket -server`）：连接就绪的 accept。非侦听通道为空。
    fn accept_pending(&mut self) -> Vec<io::Result<(std::net::TcpStream, std::net::SocketAddr)>> {
        Vec::new()
    }

    /// `-sockname` 多组形（tclsh 9.1 侦听通道按绑定地址逐组三元组，
    /// wildcard 绑定出 v4+v6 两组）。None = 非 socket 通道；单组 socket
    /// 也走这里（与 sock_local_addr 同源）。
    fn sock_local_addrs(&self) -> Option<io::Result<Vec<std::net::SocketAddr>>> {
        None
    }

    /// vwait/update 睡眠面的可轮询 handler 列表（实现无关句柄；native
    /// 实现内部可用 fd，wasm 可由宿主事件源实现）。空 = 无可等事件。
    #[cfg(feature = "net")]
    fn watch_handles(&self) -> Vec<Box<dyn crate::host::HostHandle>> {
        Vec::new()
    }

    /// 通道就绪探测（非阻塞 poll(2)，unix 面）。`want_*` 指明注册的
    /// 关注方向；返回 None = 通道不可 poll（文件/管道/reflected）。探
    /// 测可能顺带推进状态（async 连接完成/置 failed——就绪事件驱动的
    /// 状态转换，tclsh 后台连接事件的 rtcl 近似）。非 unix（net 特性
    /// 的退化构建）恒 None——事件泵自然零事。
    #[cfg(feature = "net")]
    fn poll_readiness(&mut self, _want_read: bool, _want_write: bool) -> Option<Readiness> {
        None
    }

    // ── 变换栈缝（task/pushchan：zlib push 活通道变换）──

    /// `chan pop` 解包缝：变换包装（zlib push 的
    /// [`ZlibTransformChannel`]）返回 Some(内层通道)——解包前把滞留的
    /// 压缩输出定稿写回内层（oracle：pop 对未 flush 数据隐式定稿），
    /// 内层被占位换出（原包装随即被丢弃）；其余通道 None（原位不动，
    /// 无操作成功面）。默认非变换。
    fn unwrap_transform(&mut self) -> Option<Box<dyn Channel>> {
        None
    }

    /// zlib 变换通道的 fconfigure 查询面。None = 非变换通道
    /// （fconfigure 全查询不追加、-checksum/-dictionary/-header 单键
    /// 查询落基础表报 bad option——oracle 同形）。
    fn zlib_transform_info(&self) -> Option<ZlibTransformInfo> {
        None
    }

    /// 变换包装的缓冲模式同步（`fconfigure -buffering` 改变后由调用方
    /// 推送——zlib 写侧「None 即写即喂 / Line 换行喂 / Full flush 喂」
    /// 依赖它）。非变换通道缺省无操作。
    fn set_transform_buffering(&mut self, _b: crate::channel::Buffering) {}

    /// zlib 变换通道的 fconfigure **设置面**（oracle
    /// ZlibTransformSetOption，tclZlib.c 3548：-flush 仅压缩侧、
    /// -dictionary 非 gzip 形、-limit 解压侧值校验）。None = 非变换
    /// 通道（键落通用表）。
    fn zlib_transform_set_option(&mut self, _option: &str, _value: &str) -> Option<ZlibSetOutcome> {
        None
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

/// 写完整字节串（处理短写）。
pub(crate) fn write_all_bytes(ch: &mut dyn Channel, bytes: &[u8]) -> io::Result<()> {
    let mut offset = 0;
    while offset < bytes.len() {
        let n = ch.write_bytes(&bytes[offset..])?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::WriteZero, "write returned 0"));
        }
        offset += n;
    }
    Ok(())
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
    let mut off = 0usize;
    while off < data.len() {
        match ch.write_bytes(&data[off..]) {
            Ok(0) => break,
            Ok(n) => off += n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            Err(e) => return Err(e),
        }
    }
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
    let mut off = 0usize;
    let mut drained = true;
    while off < queued.len() {
        match ch.write_bytes(&queued[off..]) {
            Ok(0) => {
                drained = false;
                break;
            }
            Ok(n) => off += n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                drained = false;
                break;
            }
            Err(e) => return Err(e),
        }
    }
    if off < queued.len() {
        if let Some(buf) = ch.out_buffer_mut() {
            let mut rest = queued.split_off(off);
            std::mem::swap(buf, &mut rest);
        }
    }
    Ok(drained)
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
        let strict_cut = if !utf8_passthrough && cfg.profile == "strict" {
            crate::encoding::first_unencodable(&src[..limit], &cfg.encoding)
        } else {
            None
        };
        let (seg, cut) = match strict_cut {
            Some(pos) => (&src[..pos], true),
            None => (&src[..limit], false),
        };
        let encoded = if utf8_passthrough {
            seg.as_bytes().to_vec()
        } else {
            crate::encoding::encode_cont_prof(seg, &cfg.encoding, !cfg.enc_started, &cfg.profile)
        };
        cfg.enc_started = true;
        out.extend_from_slice(&encoded);
        if cut {
            return (out, Some(io::Error::from_raw_os_error(84)));
        }
        match next_nl {
            Some(n) => {
                let eol = output_eol_seq(cfg.translation_out);
                if utf8_passthrough {
                    out.extend_from_slice(eol.as_bytes());
                } else {
                    out.extend_from_slice(&crate::encoding::encode_cont(
                        eol,
                        &cfg.encoding,
                        !cfg.enc_started,
                    ));
                }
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
        let strict_cut = if !utf8_passthrough && cfg.profile == "strict" {
            crate::encoding::first_unencodable(&src[..limit], &cfg.encoding)
        } else {
            None
        };
        let (seg, cut) = match strict_cut {
            Some(pos) => (&src[..pos], true),
            None => (&src[..limit], false),
        };
        let encoded = if utf8_passthrough {
            seg.as_bytes().to_vec()
        } else {
            // profile 感知编码：tcl8/replace 面的孤立代理桥字符按 oracle
            // 出字表出码（strict 面已在 strict_cut 判废断前）；g2 钉形
            // 2026-12-14（g2_chan_surrogate_write 探针）。
            crate::encoding::encode_cont_prof(seg, &cfg.encoding, !cfg.enc_started, &cfg.profile)
        };
        cfg.enc_started = true;
        total += encoded.len();
        cfg.out_stage.extend_from_slice(&encoded);
        src = &src[seg.len()..];
        if cut {
            // 判废字符即断（余串不进 stage）。
            return Err(io::Error::from_raw_os_error(84));
        }
        if next_nl.is_some() {
            let eol = output_eol_seq(cfg.translation_out);
            let eol_enc = if utf8_passthrough {
                eol.as_bytes().to_vec()
            } else {
                crate::encoding::encode_cont(eol, &cfg.encoding, !cfg.enc_started)
            };
            cfg.enc_started = true;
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

/// 读管线快路径前提：无 eofchar、无残留解码字符/回推字符/残字，
/// 编码是 utf-8 或字节型。其余情况走原逐字符路径（语义不变）。
fn fast_read_ok(cfg: &ChannelConfig, enc: &str) -> bool {
    cfg.eofchar_in.is_none()
        && cfg.read_pending.is_empty()
        && cfg.read_chars.is_empty()
        && cfg.read_bytes.is_empty()
        && (enc == "utf-8" || is_byte_encoding(enc))
}

/// tcl8 profile 的判废字节出字表（oracle TCL8B 钉形 2026-12-10：
/// 0x80 → U+20AC、0x99 → U+2122…… = cp1252 C1 半区映射；未定义位
/// （0x81/8D/8F/90/9D）→ 字节值；0xA0-0xFF → 字节值）。Tcl 8.6 的
/// UtfToUtfProc 判废字节律。
pub(crate) fn tcl8_byte_char(b: u8) -> char {
    match b {
        0x80 => '\u{20AC}',
        0x82 => '\u{201A}',
        0x83 => '\u{0192}',
        0x84 => '\u{201E}',
        0x85 => '\u{2026}',
        0x86 => '\u{2020}',
        0x87 => '\u{2021}',
        0x88 => '\u{02C6}',
        0x89 => '\u{2030}',
        0x8A => '\u{0160}',
        0x8B => '\u{2039}',
        0x8C => '\u{0152}',
        0x8E => '\u{017D}',
        0x91 => '\u{2018}',
        0x92 => '\u{2019}',
        0x93 => '\u{201C}',
        0x94 => '\u{201D}',
        0x95 => '\u{2022}',
        0x96 => '\u{2013}',
        0x97 => '\u{2014}',
        0x98 => '\u{02DC}',
        0x99 => '\u{2122}',
        0x9A => '\u{0161}',
        0x9B => '\u{203A}',
        0x9C => '\u{0153}',
        0x9E => '\u{017E}',
        0x9F => '\u{0178}',
        _ => b as char,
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
    Hit { content: usize, consumed: usize },
    /// 本段无行界可判：前 `content` 字节收作行内容（悬置尾 CR 不含）。
    Content { content: usize },
}

/// gets 块扫描（原逐字符路径的行界语义）：Lf/Cr 单字节界；Auto 取首个
/// LF 或 CR（CR 带后视配对 LF，配不上即孤立 CR 为界）；CrLf 只认 CRLF
/// （孤 CR/孤 LF 是行内容）。片尾悬置 CR 不消费——调用方以 `Content`
/// 检出并交慢路径单步裁决（真 EOF 的 CR 也由慢路径收束）。
fn line_scan(s: &[u8], mode: TranslationMode) -> LineScan {
    let n = s.len();
    match mode {
        TranslationMode::Lf => match find_byte(s, b'\n') {
            Some(k) => LineScan::Hit {
                content: k,
                consumed: k + 1,
            },
            None => LineScan::Content { content: n },
        },
        TranslationMode::Cr => match find_byte(s, b'\r') {
            Some(k) => LineScan::Hit {
                content: k,
                consumed: k + 1,
            },
            None => LineScan::Content { content: n },
        },
        TranslationMode::Auto => {
            let lf = find_byte(s, b'\n');
            // CR 前扫界于首个 LF（LF 更先时，其后的 \r 与首界无关——
            // 全块扫 \r 在无 CR 数据上每行重扫整块，是 gets 钉形第一
            // 热点；界判定不变：k < l 才是 CR 界）。
            let cr = match lf {
                Some(l) => find_byte(&s[..l], b'\r'),
                None => find_byte(s, b'\r'),
            };
            let cr_hit = |k: usize| {
                if k + 1 < n {
                    LineScan::Hit {
                        content: k,
                        consumed: if s[k + 1] == b'\n' { k + 2 } else { k + 1 },
                    }
                } else {
                    // 缓冲尾 \r = 行界即落（INPUT_SAW_CR 律——b3977d199b
                    // 修后形；悬置等后视 = QA 问答面死锁，oracle 钉形）。
                    LineScan::Hit {
                        content: k,
                        consumed: k + 1,
                    }
                }
            };
            match (lf, cr) {
                (None, None) => LineScan::Content { content: n },
                (Some(l), None) => LineScan::Hit {
                    content: l,
                    consumed: l + 1,
                },
                (None, Some(k)) => cr_hit(k),
                (Some(l), Some(k)) => {
                    if k < l {
                        cr_hit(k)
                    } else {
                        LineScan::Hit {
                            content: l,
                            consumed: l + 1,
                        }
                    }
                }
            }
        }
        TranslationMode::CrLf => {
            // 只认 \r\n；孤 \r、孤 \n 都是行内容。
            let mut i = 0usize;
            while i < n {
                if s[i] == b'\r' {
                    if i + 1 < n {
                        if s[i + 1] == b'\n' {
                            return LineScan::Hit {
                                content: i,
                                consumed: i + 2,
                            };
                        }
                        i += 1;
                    } else {
                        // 片尾 \r：悬置（CR 留在实现缓冲里）。
                        return LineScan::Content { content: i };
                    }
                } else {
                    i += 1;
                }
            }
            LineScan::Content { content: n }
        }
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
                    // X13/io-39.17（oracle CHANNEL_NEED_MORE_DATA 律
                    // 2026-12-09）：非阻塞 EAGAIN ≠ EOF——以 WouldBlock
                    // 出，next_raw 持留不完整序列（原形 None 触发
                    // flush_eof 把残尾按字节值出字 = "\xE7"→"ç" 数据
                    // 破坏）。
                    Err(io::Error::from(io::ErrorKind::WouldBlock))
                } else {
                    Ok(None)
                }
            }
            Ok(buf) => {
                let b = buf[0];
                self.ch.buf_consume(1);
                Ok(Some(b))
            }
            Err(e) if e.kind() == io::ErrorKind::Unsupported => {
                // 无块面的实现：原逐字节路径。
                let mut b = [0u8; 1];
                let n = self.ch.read_bytes(&mut b)?;
                Ok(if n == 0 { None } else { Some(b[0]) })
            }
            Err(e) => Err(e),
        }
    }

    /// 从字节尾巴里尝试解出一个字符；`None` = 需要更多字节。
    /// strict profile 的判废段 → Err(EILSEQ)（io-13.13/13.14 +
    /// io-bug-73bb43fb oracle 钉形 2026-12-10）。
    fn try_decode(&mut self, enc: &str) -> io::Result<Option<char>> {
        if self.cfg.read_bytes.is_empty() {
            return Ok(None);
        }
        match enc {
            "utf-8" => {
                let (c, used) = {
                    let bytes = &self.cfg.read_bytes;
                    match std::str::from_utf8(bytes) {
                        Ok(s) => {
                            let c = s.chars().next().unwrap();
                            (c, c.len_utf8())
                        }
                        Err(e) => {
                            if e.valid_up_to() > 0 {
                                let valid = e.valid_up_to();
                                // SAFETY: from_utf8 已确认前缀合法。
                                let s = unsafe { std::str::from_utf8_unchecked(&bytes[..valid]) };
                                let c = s.chars().next().unwrap();
                                (c, c.len_utf8())
                            } else if e.error_len().is_some() {
                                if self.cfg.profile == "strict" {
                                    // strict profile：判废段 = EILSEQ
                                    // （tclEncoding.c CONVERT_SYNTAX 律）。
                                    return Err(io::Error::from_raw_os_error(84));
                                }
                                // 判废字节（oracle R-replace/-tcl8 钉形
                                // 2026-12-10）：replace → 逐字节 U+FFFD；
                                // tcl8 → 字节值出字。
                                (bad_byte_char(&self.cfg.profile, bytes[0]), 1)
                            } else {
                                return Ok(None); // 不完整序列：继续读
                            }
                        }
                    }
                };
                self.cfg.read_bytes.drain(..used);
                Ok(Some(c))
            }
            "ascii" | "iso8859-1" | "identity" | "binary" => {
                let b = self.cfg.read_bytes[0];
                // ascii strict 判废位（io-52.20/20.2 钉形）：字节 ≥ 0x80
                // = 不可解码 → EILSEQ；replace → U+FFFD；tcl8/iso8859-1/
                // identity/binary → 字节值（iso8859-1 全域可解码）。
                if enc == "ascii" && b >= 0x80 {
                    if self.cfg.profile == "strict" {
                        return Err(io::Error::from_raw_os_error(84));
                    }
                    let ch = bad_byte_char(&self.cfg.profile, b);
                    self.cfg.read_bytes.drain(..1);
                    return Ok(Some(ch));
                }
                self.cfg.read_bytes.drain(..1);
                Ok(Some(b as char))
            }
            "unicode" => {
                if self.cfg.read_bytes.len() < 2 {
                    return Ok(None);
                }
                let u = (self.cfg.read_bytes[0] as u32) | ((self.cfg.read_bytes[1] as u32) << 8);
                self.cfg.read_bytes.drain(..2);
                Ok(Some(char::from_u32(u).unwrap_or('\u{FFFD}')))
            }
            _ => {
                // .enc 表 / iconv / 字节直映统一走 decode_step；空文本
                // + consumed 表示只消费了转义序列（iso2022），继续解析。
                // strict profile：表编码先判废（shiftjis 等双/多字节表
                // 的非法对 → EILSEQ，io-75.11；utf-8/ascii 另有上方快判）。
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
                    let mut it = text.chars();
                    let first = it.next();
                    for c in it {
                        self.cfg.read_chars.push_back(c);
                    }
                    if first.is_some() {
                        return Ok(first);
                    }
                    if self.cfg.read_bytes.is_empty() || consumed == 0 {
                        return Ok(None);
                    }
                    continue;
                }
            }
        }
    }

    /// EOF 处理未成形的尾巴（profile 律，oracle R-strict/-replace/
    /// -tcl8 + U-strict/-replace/-tcl8 钉形 2026-12-10）：strict →
    /// EILSEQ 判废；replace → 逐字节 U+FFFD；tcl8 → 字节值（unicode
    /// 奇尾：strict 判废；replace/tcl8 → 单个 U+FFFD）。
    fn flush_eof(&mut self, enc: &str) -> io::Result<Option<char>> {
        if self.cfg.read_bytes.is_empty() {
            return Ok(None);
        }
        if self.cfg.profile == "strict" {
            // strict profile：EOF 未成形尾 = 判废（CONVERT_SYNTAX at
            // TCL_ENCODING_END——io-12.10/C1 oracle 钉形）。
            return Err(io::Error::from_raw_os_error(84));
        }
        if enc == "unicode" {
            // 奇尾字节 → U+FFFD（replace/tcl8 同形）。
            self.cfg.read_bytes.clear();
            return Ok(Some('\u{FFFD}'));
        }
        if !matches!(
            enc,
            "utf-8" | "ascii" | "iso8859-1" | "identity" | "binary" | "unicode"
        ) {
            if let Some((text, consumed)) =
                crate::encoding::decode_step(&self.cfg.read_bytes, enc, &mut self.cfg.dec_state)
            {
                if consumed > 0 {
                    self.cfg.read_bytes.drain(..consumed);
                    let mut it = text.chars();
                    let first = it.next();
                    for c in it {
                        self.cfg.read_chars.push_back(c);
                    }
                    if first.is_some() {
                        return Ok(first);
                    }
                }
            }
        }
        // replace → 逐字节 U+FFFD；tcl8 → tcl8_byte_char（oracle 钉形）。
        let b = self.cfg.read_bytes[0];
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
            Ok(_) => {
                // 真 EOF：位清（尾 \r 即行界，无 \n 可跳）。
                self.cfg.input_saw_cr = false;
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                // 无字节可判：位保留（数据到达后的入口再判）。
                let _ = e;
            }
            Err(_) => {
                self.cfg.input_saw_cr = false;
            }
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
                Ok(Some(b)) => {
                    self.cfg.read_bytes.push(b);
                    continue;
                }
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
        if let Some(c) = self.cfg.read_pending.pop_front() {
            return Ok(Some(c));
        }
        self.next_raw(enc)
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
        match self.cfg.translation_in {
            TranslationMode::Lf => Ok(Some(c)),
            TranslationMode::Cr => Ok(Some(if c == '\r' { '\n' } else { c })),
            TranslationMode::Auto | TranslationMode::CrLf => {
                if c != '\r' {
                    return Ok(Some(c));
                }
                let keep_cr = self.cfg.translation_in == TranslationMode::CrLf;
                let term = if keep_cr { '\r' } else { '\n' };
                match self.next_raw_or_pending(enc)? {
                    Some('\n') => Ok(Some('\n')),
                    Some(other) => {
                        self.cfg.read_pending.push_back(other);
                        Ok(Some(term))
                    }
                    None => {
                        // 缓冲尽（EOF 或 EAGAIN）= 行界落在本 \r →
                        // INPUT_SAW_CR 位（下次读/gets 首字节 \n 跳一次）。
                        if self.cfg.translation_in == TranslationMode::Auto {
                            self.cfg.input_saw_cr = true;
                        }
                        Ok(Some(term))
                    }
                }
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
        let mut chars = 0usize;
        let mut segs = 0usize;
        let utf8 = self.cfg.encoding == "utf-8";
        let mode = self.cfg.translation_in;
        loop {
            if chars >= cap || segs >= max_segments {
                break;
            }
            let avail = match self.ch.fill_buf() {
                Ok(a) => a,
                Err(e) if e.kind() == io::ErrorKind::Unsupported => {
                    // 无块面的实现：整段回逐字节路径。
                    self.text_slow(enc, cap - chars, out)?;
                    break;
                }
                Err(e) => return Err(e),
            };
            if avail.is_empty() {
                // EOF（实现已置 EOF 位）：判废/不完整尾残留在
                // cfg.read_bytes 的尾字节按 D-29 字节值出字排空
                // （不排空即静默丢失，review M1）。有余则回到快
                // 路径再收（fill_buf 复返空即残余尽）。
                if self.text_slow(enc, cap - chars, out)? > 0 {
                    continue;
                }
                break;
            }
            // ascii strict 判废位（快路径面）：字节 ≥ 0x80 判废。
            if !utf8 && enc == "ascii" && self.cfg.profile == "strict" {
                if let Some(pos) = avail.iter().position(|&b| b >= 0x80) {
                    if pos == 0 {
                        return Err(io::Error::from_raw_os_error(84));
                    }
                    let (consumed, _pushed) =
                        push_translated_text(&avail[..pos], mode, cap - chars, utf8, out);
                    self.ch.buf_consume(consumed);
                    return Err(io::Error::from_raw_os_error(84));
                }
            }
            let (valid, bad) = if utf8 {
                utf8_head(avail)
            } else {
                (avail.len(), None)
            };
            if valid > 0 {
                let (consumed, pushed) =
                    push_translated_text(&avail[..valid], mode, cap - chars, utf8, out);
                self.ch.buf_consume(consumed);
                chars += pushed;
                if chars >= cap {
                    break;
                }
                if consumed < valid {
                    // 片尾悬置 CR：慢路径单步裁决（真 EOF 也由它收束）。
                    if self.text_slow(enc, 1, out)? == 0 {
                        break;
                    }
                    chars += 1;
                }
                // 慢路径 CR 前瞻可能回推了字符：排空后恢复快路径。
                while !self.cfg.read_pending.is_empty() && chars < cap {
                    chars += self.text_slow(enc, 1, out)?;
                }
                segs += 1;
                continue;
            }
            match bad {
                Some(_k) if self.cfg.profile == "strict" => {
                    // oracle（io-13.13/13.14 + io-bug-73bb43fb 钉形
                    // 2026-12-10）：strict profile 的判废段 = EILSEQ 读
                    // 错误（`error reading "<chan>": invalid or
                    // incomplete multibyte...` + POSIX EILSEQ）——不留
                    // 字节值面（那是 replace/tcl8 的退化面）。
                    return Err(io::Error::from_raw_os_error(84));
                }
                // 判废字节段：replace → U+FFFD；tcl8 → tcl8_byte_char
                // （段内字节均 ≥ 0x80，无 EOL 翻译面）。
                Some(k) => {
                    let prof = self.cfg.profile.clone();
                    for &b in &avail[..k] {
                        out.push(bad_byte_char(&prof, b));
                    }
                    self.ch.buf_consume(k);
                    chars += k;
                    segs += 1;
                }
                // 不完整多字节尾巴：慢路径单步补读解出。
                None if valid == 0 => {
                    if self.text_slow(enc, 1, out)? == 0 {
                        break;
                    }
                    chars += 1;
                }
                None => unreachable!("valid==len 时不会进入此分支"),
            }
        }
        Ok(out.len() - start)
    }

    /// 逐字符文本读的原路径（原 channel_read_chars_cfg/all 的循环）。
    /// 追加至 `out`，至多 `cap` 字符。返回追加的字符数。
    fn text_slow(&mut self, enc: &str, cap: usize, out: &mut String) -> io::Result<usize> {
        let mut chars = 0usize;
        while chars < cap {
            match self.next_translated(enc)? {
                Some(c) => {
                    out.push(c);
                    chars += 1;
                }
                None => break,
            }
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
                // X13/chan-16.9：空表两义——EOF（eof 位）= 尾段即行返
                // 回；WouldBlock（非阻塞现无数据）= 尾段退回输入缓冲、
                // gets = -1/blocked（数据留缓冲，oracle 钉形 -1/0/0/1/36）。
                if self.ch.eof() {
                    // 触底即置 EOF 位（io-31.5/31.6/31.8/31.9 oracle
                    // 钉形 2026-12-10：gets 消费到 EOF = eof 1）。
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
            // 行界先行（原序「先验后扫」的等价重排）：界字节（LF/CR）
            // 是 ASCII，绝不出现在判废段/不完整尾里（那些字节全 ≥ 0x80），
            // raw 扫描与「验完再扫」同界。快路径因此只验**行界之前**的
            // 字节——原序每行对整个剩余块做 from_utf8（8KB 块 64B 行
            // ≈ 百倍扫描放大），现在每行只验行长。无界（Content）分支
            // 仍整段验证（每块至多一次）。
            match line_scan(avail, mode) {
                LineScan::Hit { content, consumed } => {
                    if !utf8 {
                        emit_text(&mut out, &avail[..content], false);
                        self.ch.buf_consume(consumed);
                        pending_raw.clear();
                        return Ok(Some(out));
                    }
                    // 只验行界前的字节。切片把多字节序列截在界上时
                    // error_len 为 None——界字节是 ASCII，不可能延续
                    // 序列，整段 [valid..content) 判废（与整段验证同判）。
                    match std::str::from_utf8(&avail[..content]) {
                        Ok(_) => {
                            emit_text(&mut out, &avail[..content], true);
                            // auto 翻译：界字节是缓冲尾 \r → INPUT_SAW_CR
                            // 位落（下次读/gets 首字节 \n 跳一次）。
                            if mode == TranslationMode::Auto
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
                        Err(e) => {
                            let v = e.valid_up_to();
                            let k = e.error_len().unwrap_or(content - v);
                            if self.cfg.profile == "strict" {
                                // strict 判废段（75.14/75.15 钉形）：报
                                // 错前不消费本段——行位置复原由 line_read
                                // 包装统一落。
                                return Err(io::Error::from_raw_os_error(84));
                            }
                            if v > 0 {
                                // SAFETY: from_utf8 已确认前缀合法。
                                emit_text(&mut out, &avail[..v], true);
                            }
                            // 判废字节：replace → 逐字节 U+FFFD；tcl8 →
                            // 字节值出字（oracle R-replace/-tcl8 钉形）。
                            let prof = self.cfg.profile.clone();
                            for &b in &avail[v..v + k] {
                                out.push(bad_byte_char(&prof, b));
                            }
                            pending_raw.extend_from_slice(&avail[..v + k]);
                            self.ch.buf_consume(v + k);
                            saw = true;
                            continue;
                        }
                    }
                }
                LineScan::Content { content } => {
                    // 段内无行界：整段验证（每块至多一次，非热面）。
                    // ascii strict 判废位（gets 快路径面）：段内字节
                    // ≥ 0x80 判废（io-52.20 族 gets 面）。
                    if !utf8
                        && enc == "ascii"
                        && self.cfg.profile == "strict"
                        && avail.iter().any(|&b| b >= 0x80)
                    {
                        return Err(io::Error::from_raw_os_error(84));
                    }
                    let (valid, bad) = if utf8 {
                        utf8_head(avail)
                    } else {
                        (avail.len(), None)
                    };
                    if content == 0 {
                        // 片头即悬置 CR：慢路径单步裁决（行界或行内容）。
                        if self.line_slow_step(enc, mode, &mut out, &mut saw)? {
                            break;
                        }
                        // CrLf 孤 \r 会把后视字符回推进 pending——排空后
                        // 才能恢复快路径（pending 必须先于实现缓冲消费）。
                        while !self.cfg.read_pending.is_empty() {
                            if self.line_slow_step(enc, mode, &mut out, &mut saw)? {
                                return Ok(if saw { Some(out) } else { None });
                            }
                        }
                        continue;
                    }
                    // 内容前缀取 raw 扫描长与有效前缀的小者（界外可能是
                    // 判废段或不完整尾；两者互斥——见上方 Hit 臂注释）。
                    // 消费统一收尾（avail 借用寿命：先写完 out 再
                    // buf_consume）。
                    let emit_n = content.min(valid);
                    if emit_n > 0 {
                        emit_text(&mut out, &avail[..emit_n], utf8);
                        saw = true;
                    }
                    let mut consumed = emit_n;
                    match bad {
                        // 判废字节段：strict → 判废（行首复原由包装落）；
                        // replace → 逐字节 U+FFFD；tcl8 → 字节值出字。
                        Some(k) => {
                            if self.cfg.profile == "strict" {
                                // 本段尚未消费：不进 pending_raw（否则
                                // line_read 的错误复原会把已仍在通道窗口
                                // 的前缀再登记一遍——切换 binary 后
                                // "A\xC3B" 读成 "AA\xC3B"，io-75.6.2）。
                                return Err(io::Error::from_raw_os_error(84));
                            }
                            let prof = self.cfg.profile.clone();
                            for &b in &avail[emit_n..emit_n + k] {
                                out.push(bad_byte_char(&prof, b));
                            }
                            saw = true;
                            consumed += k;
                            pending_raw.extend_from_slice(&avail[..consumed]);
                        }
                        // 不完整多字节尾巴且无内容可收：慢路径单步补读。
                        None if emit_n == 0 => {
                            if self.line_slow_step(enc, mode, &mut out, &mut saw)? {
                                break;
                            }
                            // 慢路径可能回推了后视字符（CrLf 孤 \r）——先排空。
                            while !self.cfg.read_pending.is_empty() {
                                if self.line_slow_step(enc, mode, &mut out, &mut saw)? {
                                    return Ok(if saw { Some(out) } else { None });
                                }
                            }
                        }
                        None => {
                            if consumed > 0 {
                                // 错误行首复原（line_read 包装）只登记
                                // **已消费**的 raw 字节。
                                pending_raw.extend_from_slice(&avail[..consumed]);
                            }
                        }
                    }
                    if consumed > 0 {
                        self.ch.buf_consume(consumed);
                    }
                    continue;
                }
            }
        }
        if !saw {
            return Ok(None);
        }
        Ok(Some(out))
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
                if out.is_empty() {
                    return Ok(true);
                }
                *saw = true;
                return Ok(true);
            }
        }
        match mode {
            TranslationMode::Lf => match next {
                Some('\n') => {
                    *saw = true;
                    Ok(true)
                }
                Some(c) => {
                    *saw = true;
                    out.push(c);
                    Ok(false)
                }
                None => Ok(true),
            },
            TranslationMode::Cr => match next {
                Some('\r') => {
                    *saw = true;
                    Ok(true)
                }
                Some(c) => {
                    *saw = true;
                    out.push(c);
                    Ok(false)
                }
                None => Ok(true),
            },
            TranslationMode::CrLf => match next {
                Some('\r') => {
                    *saw = true;
                    match self.next_raw_or_pending(enc)? {
                        Some('\n') => Ok(true),
                        // 孤 \r 是行内容（CrLf 只认 CRLF 为界）——行继续，
                        // 后视字符回推（留在 pending，慢路径继续消费）。
                        Some(other) => {
                            out.push('\r');
                            self.cfg.read_pending.push_back(other);
                            Ok(false)
                        }
                        None => {
                            out.push('\r');
                            Ok(false)
                        }
                    }
                }
                Some(c) => {
                    *saw = true;
                    out.push(c);
                    Ok(false)
                }
                None => Ok(true),
            },
            TranslationMode::Auto => match next {
                Some('\r') => {
                    *saw = true;
                    if let Some(other) = self.next_raw_or_pending(enc)? {
                        if other != '\n' {
                            self.cfg.read_pending.push_back(other);
                        }
                    }
                    Ok(true)
                }
                Some('\n') => {
                    *saw = true;
                    Ok(true)
                }
                Some(c) => {
                    *saw = true;
                    out.push(c);
                    Ok(false)
                }
                None => Ok(true),
            },
        }
    }

    /// `chan copy` 字节快路（同编码字节直通，EOL 翻译在编码之下）的
    /// 块读：至多 `max` 个翻译后字节。EOF 时显式置通道 EOF（原路径语义）。
    /// 片尾悬置 CR 经 `held` 拆裁决（取走 CR 触发底层补读）。仅用于
    /// 支持 `fill_buf` 的实现（入口已探测）。
    fn bytes_read(&mut self, max: usize) -> io::Result<Vec<u8>> {
        let mut out: Vec<u8> = Vec::new();
        let mode = self.cfg.translation_in;
        let mut held: Option<u8> = None;
        loop {
            if out.len() >= max {
                break;
            }
            let avail = self.ch.fill_buf()?;
            if avail.is_empty() {
                if self.ch.input_blocked() {
                    // X13/io-53.3（oracle CopyData 律 2026-12-09）：非阻
                    // 塞 EAGAIN 空-表 ≠ EOF——不置 EOF 位，按 CHANNEL_
                    // NEED_MORE_DATA 收束（Ok 空 = 本轮无字节；真数据
                    // 到达后从片首续扫）。read_byte 同律的字节快路径面。
                    break;
                }
                // EOF：held CR 按孤立 CR 收束（原路径语义）。
                if let Some(b) = held.take() {
                    out.push(lone_cr_term(b, mode));
                }
                // X13/io-53.3（oracle FilterInputBytes 律）：**瞬态无数据
                // 面（blocked 位在席）不落 EOF**——EOF 位只在真 EOF 落，
                // 否则后台拷贝的 pending 裁决（blocked && !eof）被污染
                // （首泵即假性 Done）。
                if !self.ch.input_blocked() {
                    self.ch.set_at_eof();
                }
                break;
            }
            let n = avail.len();
            let mut i = 0usize;
            if let Some(b) = held.take() {
                // held 只装片尾 CR。
                if avail[0] == b'\n' {
                    out.push(b'\n');
                    i = 1;
                } else {
                    out.push(lone_cr_term(b, mode));
                    // avail[0] 未消费，落入主扫描。
                }
            }
            while i < n && out.len() < max {
                let b = avail[i];
                if b != b'\r' {
                    out.push(b);
                    i += 1;
                    continue;
                }
                match mode {
                    TranslationMode::Lf => {
                        out.push(b);
                        i += 1;
                    }
                    TranslationMode::Cr => {
                        out.push(b'\n');
                        i += 1;
                    }
                    TranslationMode::Auto | TranslationMode::CrLf => {
                        if i + 1 < n {
                            let paired = avail[i + 1] == b'\n';
                            out.push(if paired || mode == TranslationMode::Auto {
                                b'\n'
                            } else {
                                b'\r'
                            });
                            i += if paired { 2 } else { 1 };
                        } else {
                            break; // 片尾悬置 CR
                        }
                    }
                }
            }
            self.ch.buf_consume(i);
            if out.len() >= max {
                break;
            }
            if i < n {
                // 停在片尾 CR：取走（触发底层补读），下一轮配对裁决。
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
        TranslationMode::Cr => b'\n',
        TranslationMode::Auto => b'\n',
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
    let enc = cfg.encoding.clone();
    let mut out = String::new();
    let blocking = cfg.blocking;
    let r = {
        let mut reader = ChannelReader::new(ch, cfg);
        reader.consume_saw_cr();
        if fast_read_ok(reader.cfg, &enc) {
            reader.text_read(&enc, count, &mut out)
        } else {
            reader.text_slow(&enc, count, &mut out).map(|_| 0)
        }
    };
    finish_read_text_op(ch, cfg, r, &out, blocking)?;
    Ok(out)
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
    if ch.eof() && cfg.read_bytes.is_empty() && cfg.read_pending.is_empty() {
        ch.clear_at_eof();
    }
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
            if ch.eof() {
                // fall through
            } else {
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
    // 粘滞位入口（read 面同律）。
    if cfg.input_encoding_error {
        cfg.input_encoding_error = false;
        return Err(io::Error::from_raw_os_error(84));
    }
    // 同 read（read_all）：[Bug 5adc350683] 清旗后由下层重判。
    if ch.eof() && cfg.read_bytes.is_empty() && cfg.read_pending.is_empty() {
        ch.clear_at_eof();
    }
    let enc = cfg.encoding.clone();
    let mut out = String::new();
    let blocking = cfg.blocking;
    let r = {
        let mut reader = ChannelReader::new(ch, cfg);
        reader.consume_saw_cr();
        if fast_read_ok(reader.cfg, &enc) {
            reader.text_read(&enc, usize::MAX, &mut out)
        } else {
            reader.text_slow(&enc, usize::MAX, &mut out).map(|_| 0)
        }
    };
    finish_read_text_op(ch, cfg, r, &out, blocking)?;
    Ok(out)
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

fn channel_read_translated_bytes_impl(
    ch: &mut dyn Channel,
    cfg: &mut ChannelConfig,
    max: usize,
) -> io::Result<Vec<u8>> {
    // 快路径（前提同 fast_read_ok 的状态项）+ 实现支持块面：管线无
    // 残留时整片扫描；否则走原逐字节路径（不动）。
    if cfg.eofchar_in.is_none()
        && cfg.read_chars.is_empty()
        && cfg.read_pending.is_empty()
        && cfg.read_bytes.is_empty()
    {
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
    let mut out: Vec<u8> = Vec::new();
    // 1) 字符管线积压：按同编码回编（utf-8 é→c3a9 / latin1 é→e9）。
    if !cfg.read_chars.is_empty() {
        let s: String = cfg.read_chars.drain(..).collect();
        let enc = cfg.encoding.clone();
        let bytes = crate::encoding::encode_cont(&s, &enc, !cfg.enc_started);
        cfg.enc_started = true;
        out.extend_from_slice(&bytes[..bytes.len().min(max.saturating_sub(out.len()))]);
        if out.len() >= max {
            return Ok(out);
        }
    }
    // 2) 翻译回推/解码残字 + 新读字节，按字节层 EOL 翻译。
    let mode = cfg.translation_in;
    let eofc = cfg.eofchar_in;
    let mut pending: VecDeque<char> = std::mem::take(&mut cfg.read_pending);
    let mut raw: VecDeque<u8> = cfg.read_bytes.drain(..).collect();
    loop {
        if out.len() >= max {
            break;
        }
        // 取下一原始字节（回推优先，再解码残字，再 OS 读）。
        let next = if let Some(c) = pending.pop_front() {
            if (c as u32) < 0x80 {
                Some(c as u8)
            } else {
                // 非 ASCII 的 char 积压（字符路径推回的解码字符）：
                // 按当前编码出字节，多字节拆放回 raw 队列。
                let mut buf = [0u8; 4];
                let s = c.encode_utf8(&mut buf);
                let bs = s.as_bytes().to_vec();
                let first = bs[0];
                for b in bs.into_iter().rev() {
                    raw.push_front(b);
                }
                Some(first)
            }
        } else if let Some(b) = raw.pop_front() {
            Some(b)
        } else {
            let mut buf = [0u8; 1];
            let n = ch.read_bytes(&mut buf)?;
            if n == 0 {
                ch.set_at_eof();
                None
            } else {
                Some(buf[0])
            }
        };
        let Some(b) = next else { break };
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
                        out.push(if mode == TranslationMode::CrLf {
                            b'\r'
                        } else {
                            b'\n'
                        });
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
                    None => {
                        out.push(if mode == TranslationMode::CrLf {
                            b'\r'
                        } else {
                            b'\n'
                        });
                    }
                }
            }
        }
    }
    // 剩余状态放回 cfg（跨调用续读）。
    cfg.read_pending = pending;
    cfg.read_bytes = raw.into_iter().collect();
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

impl PosixAccess {
    pub(crate) fn to_vfs_spec(&self) -> crate::host::VfsOpenSpec {
        crate::host::VfsOpenSpec {
            read: self.read,
            write: self.write,
            append: self.append,
            seek_to_end: self.seek_to_end,
            create: self.create,
            truncate: self.truncate,
            exclusive: self.exclusive,
            binary: self.binary,
        }
    }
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
pub(crate) fn parse_open_access(mode: &str) -> Result<PosixAccess, AccessError> {
    let bytes = mode.as_bytes();
    if !bytes.is_empty() && (bytes[0] as char).is_ascii_lowercase() {
        // ── 字母简写形（fopen-like）──
        let mut acc = PosixAccess::default();
        match bytes[0] {
            b'r' => acc.read = true,
            b'w' => {
                acc.write = true;
                acc.create = true;
                acc.truncate = true;
            }
            b'a' => {
                acc.write = true;
                acc.create = true;
                acc.append = true;
                acc.seek_to_end = true;
            }
            _ => return Err(AccessError::Illegal(mode.to_string())),
        }
        let mut i = 1;
        while i < 3 && i < bytes.len() {
            if i > 0 && bytes[i] == bytes[i - 1] {
                return Err(AccessError::Illegal(mode.to_string()));
            }
            match bytes[i] {
                b'+' => {
                    acc.read = true;
                    acc.write = true;
                    acc.append = false;
                }
                b'b' => acc.binary = true,
                _ => return Err(AccessError::Illegal(mode.to_string())),
            }
            i += 1;
        }
        if i < bytes.len() {
            return Err(AccessError::Illegal(mode.to_string()));
        }
        return Ok(acc);
    }
    // ── POSIX 旗标列表形 ──
    let words = match crate::value::parse_list_full(mode) {
        Ok(ws) => ws
            .iter()
            .map(|v| v.as_str().to_string())
            .collect::<Vec<_>>(),
        Err(e) => return Err(AccessError::SplitList(e.message)),
    };
    let mut acc = PosixAccess::default();
    let mut got_rw = false;
    for w in &words {
        match w.as_str() {
            "RDONLY" => {
                if got_rw {
                    return Err(AccessError::BaseConflict(w.clone()));
                }
                acc.read = true;
                got_rw = true;
            }
            "WRONLY" => {
                if got_rw {
                    return Err(AccessError::BaseConflict(w.clone()));
                }
                acc.write = true;
                got_rw = true;
            }
            "RDWR" => {
                if got_rw {
                    return Err(AccessError::BaseConflict(w.clone()));
                }
                acc.read = true;
                acc.write = true;
                got_rw = true;
            }
            "APPEND" => {
                if acc.append {
                    return Err(AccessError::Repeated(w.clone()));
                }
                acc.append = true;
                acc.seek_to_end = true;
            }
            "CREAT" => {
                if acc.create {
                    return Err(AccessError::Repeated(w.clone()));
                }
                acc.create = true;
            }
            "EXCL" => {
                if acc.exclusive {
                    return Err(AccessError::Repeated(w.clone()));
                }
                acc.exclusive = true;
            }
            "NOCTTY" => {}
            "NONBLOCK" => {}
            "TRUNC" => {
                if acc.truncate {
                    return Err(AccessError::Repeated(w.clone()));
                }
                acc.truncate = true;
            }
            "BINARY" => {
                if acc.binary {
                    return Err(AccessError::Repeated(w.clone()));
                }
                acc.binary = true;
            }
            other => return Err(AccessError::InvalidToken(other.to_string())),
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
        use std::sync::Mutex;
        static LOCK: Mutex<()> = Mutex::new(());
        let _g = LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let mut sin: libc::sockaddr_in = unsafe { std::mem::zeroed() };
        let mut sin6: libc::sockaddr_in6 = unsafe { std::mem::zeroed() };
        let (sa_ptr, sa_len): (*const libc::sockaddr, libc::socklen_t) = match addr {
            std::net::SocketAddr::V4(a) => {
                sin.sin_family = libc::AF_INET as libc::sa_family_t;
                sin.sin_port = a.port().to_be();
                sin.sin_addr.s_addr = u32::from_ne_bytes(a.ip().octets());
                (
                    std::ptr::addr_of!(sin) as *const libc::sockaddr,
                    std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
                )
            }
            std::net::SocketAddr::V6(a) => {
                sin6.sin6_family = libc::AF_INET6 as libc::sa_family_t;
                sin6.sin6_port = a.port().to_be();
                sin6.sin6_flowinfo = a.flowinfo();
                sin6.sin6_addr.s6_addr = a.ip().octets();
                sin6.sin6_scope_id = a.scope_id();
                (
                    std::ptr::addr_of!(sin6) as *const libc::sockaddr,
                    std::mem::size_of::<libc::sockaddr_in6>() as libc::socklen_t,
                )
            }
        };
        let mut host = [0u8; 1025];
        let rc = unsafe {
            libc::getnameinfo(
                sa_ptr,
                sa_len,
                host.as_mut_ptr() as *mut c_char,
                host.len() as libc::socklen_t,
                std::ptr::null_mut() as *mut c_char,
                0,
                0,
            )
        };
        if rc == 0 {
            let s = unsafe { std::ffi::CStr::from_ptr(host.as_ptr() as *const c_char) };
            if let Ok(s) = s.to_str() {
                if !s.is_empty() {
                    return s.to_string();
                }
            }
        }
        addr.ip().to_string()
    }
    #[cfg(not(unix))]
    {
        addr.ip().to_string()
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
            connecting: false,
            failed: false,
            last_error: None,
            out_buf: Vec::new(),
            in_buf: Vec::new(),
            in_pos: 0,
            eof: false,
            would_block: false,
            write_shut: false,
            read_shut: false,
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
            let stream = Self::async_connect_unix(host, port, myaddr, myport)?;
            Ok(Self {
                stream: Some(stream),
                access_read: true,
                access_write: true,
                connecting: true,
                failed: false,
                last_error: None,
                out_buf: Vec::new(),
                in_buf: Vec::new(),
                in_pos: 0,
                eof: false,
                would_block: false,
                write_shut: false,
                read_shut: false,
            })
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

    /// unix：socket() + 非阻塞 connect()（EINPROGRESS 即后台连接）。
    /// `-myaddr`/`-myport` bind the client socket first; a bind failure
    /// (e.g. an address not assigned to this host) is returned
    /// synchronously, as tclsh does (socket-14.5).
    #[cfg(unix)]
    pub(crate) fn async_connect_unix(
        host: &str,
        port: u16,
        myaddr: Option<&str>,
        myport: Option<i32>,
    ) -> io::Result<std::net::TcpStream> {
        use std::os::unix::io::FromRawFd;
        // 地址解析在调度时同步完成（tclsh：socket -async 坏主机名立即
        // 报 couldn't open socket）。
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
            let bind_addr = match Self::client_bind_addr(&addr, myaddr, myport) {
                Ok(b) => b,
                Err(e) => return Err(e),
            };
            let fd = unsafe {
                libc::socket(
                    match addr {
                        std::net::SocketAddr::V4(_) => libc::AF_INET,
                        std::net::SocketAddr::V6(_) => libc::AF_INET6,
                    },
                    libc::SOCK_STREAM | libc::SOCK_NONBLOCK,
                    0,
                )
            };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            // Close this descriptor in children, as every descriptor Rust
            // itself creates is: a raw `socket()` is not.  Without it an
            // `exec` child inherits the connecting socket (and its pending
            // connection) for as long as the child lives.
            unsafe {
                libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            }
            if let Some(ba) = &bind_addr {
                // Client binds with a specified port: allow rapid reuse
                // (tclsh's default for outbound sockets).
                let one: libc::c_int = 1;
                unsafe {
                    libc::setsockopt(
                        fd,
                        libc::SOL_SOCKET,
                        libc::SO_REUSEADDR,
                        &one as *const _ as *const libc::c_void,
                        std::mem::size_of::<libc::c_int>() as libc::socklen_t,
                    );
                }
                if let Err(e) = Self::bind_fd(fd, ba) {
                    unsafe { libc::close(fd) };
                    return Err(e);
                }
            }
            let rc = unsafe {
                match addr {
                    std::net::SocketAddr::V4(a) => {
                        let sin = libc::sockaddr_in {
                            sin_family: libc::AF_INET as libc::sa_family_t,
                            sin_port: a.port().to_be(),
                            sin_addr: libc::in_addr {
                                s_addr: u32::from_ne_bytes(a.ip().octets()),
                            },
                            sin_zero: [0; 8],
                        };
                        libc::connect(
                            fd,
                            std::ptr::addr_of!(sin) as *const libc::sockaddr,
                            std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
                        )
                    }
                    std::net::SocketAddr::V6(a) => {
                        let sin6 = libc::sockaddr_in6 {
                            sin6_family: libc::AF_INET6 as libc::sa_family_t,
                            sin6_port: a.port().to_be(),
                            sin6_flowinfo: a.flowinfo(),
                            sin6_addr: libc::in6_addr {
                                s6_addr: a.ip().octets(),
                            },
                            sin6_scope_id: a.scope_id(),
                        };
                        libc::connect(
                            fd,
                            std::ptr::addr_of!(sin6) as *const libc::sockaddr,
                            std::mem::size_of::<libc::sockaddr_in6>() as libc::socklen_t,
                        )
                    }
                }
            };
            if rc < 0 {
                let e = io::Error::last_os_error();
                if e.raw_os_error() != Some(libc::EINPROGRESS) {
                    unsafe { libc::close(fd) };
                    last_err = Some(e);
                    continue;
                }
            }
            return Ok(unsafe { std::net::TcpStream::from_raw_fd(fd) });
        }
        Err(last_err
            .unwrap_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no address for host")))
    }

    /// unix blocking client connect with explicit local bind
    /// (`-myaddr`/`-myport` on the synchronous path).
    #[cfg(unix)]
    fn sync_connect_unix(
        host: &str,
        port: u16,
        myaddr: Option<&str>,
        myport: Option<i32>,
    ) -> io::Result<std::net::TcpStream> {
        use std::os::unix::io::FromRawFd;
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
            let bind_addr = match Self::client_bind_addr(&addr, myaddr, myport) {
                Ok(b) => b,
                Err(e) => return Err(e),
            };
            let fd = unsafe {
                libc::socket(
                    match addr {
                        std::net::SocketAddr::V4(_) => libc::AF_INET,
                        std::net::SocketAddr::V6(_) => libc::AF_INET6,
                    },
                    libc::SOCK_STREAM,
                    0,
                )
            };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            unsafe {
                libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            }
            if let Some(ba) = &bind_addr {
                let one: libc::c_int = 1;
                unsafe {
                    libc::setsockopt(
                        fd,
                        libc::SOL_SOCKET,
                        libc::SO_REUSEADDR,
                        &one as *const _ as *const libc::c_void,
                        std::mem::size_of::<libc::c_int>() as libc::socklen_t,
                    );
                }
                if let Err(e) = Self::bind_fd(fd, ba) {
                    unsafe { libc::close(fd) };
                    return Err(e);
                }
            }
            let (ss, len) = Self::sockaddr_storage(&addr);
            let rc =
                unsafe { libc::connect(fd, std::ptr::addr_of!(ss) as *const libc::sockaddr, len) };
            if rc < 0 {
                let e = io::Error::last_os_error();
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
        if self.connecting {
            #[cfg(unix)]
            {
                use std::os::unix::io::AsRawFd;
                let fd = self.stream.as_ref().unwrap().as_raw_fd();
                let rc = poll_once(fd, libc::POLLOUT, -1);
                if rc < 0 {
                    let e = io::Error::last_os_error();
                    self.failed = true;
                    self.connecting = false;
                    return Err(e);
                }
                self.complete_connect()?;
            }
            #[cfg(not(unix))]
            {
                // 非 unix 无后台连接路径（new_async 已同步连好）。
                self.connecting = false;
                self.drain_out_buf()?;
            }
        }
        Ok(())
    }

    /// 连接完成核对（unix）：SO_ERROR 读取即状态转换——0 → connected
    /// 并外送缓冲写出；非 0 → failed 终态（报 ENOTCONN，不保留拒因）。
    /// 事件泵（poll 就绪后）与阻塞补齐（poll(-1) 后）共用。
    #[cfg(unix)]
    fn complete_connect(&mut self) -> io::Result<()> {
        use std::os::unix::io::AsRawFd;
        let fd = self.stream.as_ref().unwrap().as_raw_fd();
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
        self.connecting = false;
        if err != 0 {
            // tclsh：async 连接失败置未连接，但 SO_ERROR 留给 `-error` 首次查询取走。
            self.failed = true;
            self.last_error = Some(err);
            return Err(io::Error::from_raw_os_error(107)); // ENOTCONN
        }
        // 恢复阻塞模式（-blocking 1 的通道语义）。
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL, 0) };
        if flags >= 0 {
            unsafe { libc::fcntl(fd, libc::F_SETFL, flags & !libc::O_NONBLOCK) };
        }
        self.drain_out_buf()
    }

    /// 非阻塞连接状态核对（`-connecting` 查询面）：poll(100ms) 看内核
    /// 态——就绪即补齐（完成/置 failed）。tclsh 的 async 连接由后台事件
    /// 推进、-connecting 反映当前进度；rtcl 无后台事件，以有界探测近似
    /// （回环上拒连/完成都是微秒级，实测 tclsh -connecting 立即为 0）。
    /// 真网络慢连接仍在窗口内报 1——语义保持。
    fn poll_connecting(&mut self) -> bool {
        if !self.connecting {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            let fd = self.stream.as_ref().unwrap().as_raw_fd();
            let rc = poll_once(fd, libc::POLLOUT, 100);
            if rc > 0 {
                let _ = self.ensure_connected();
            }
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
                return Err(io::Error::new(io::ErrorKind::WriteZero, "write returned 0"));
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
}

#[cfg(feature = "net")]
impl Channel for TcpChannel {
    fn read_bytes(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.ensure_connected()?;
        // 预读块优先（与 fill_buf 同一缓冲，顺序不能乱）。
        if self.in_pos < self.in_buf.len() {
            let avail = &self.in_buf[self.in_pos..];
            let n = avail.len().min(buf.len());
            buf[..n].copy_from_slice(&avail[..n]);
            self.in_pos += n;
            if self.in_pos >= self.in_buf.len() {
                self.in_buf.clear();
                self.in_pos = 0;
            }
            return Ok(n);
        }
        let n = match io::Read::read(self.stream.as_mut().unwrap(), buf) {
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {
                // 对端关闭（服务端 close 带未读数据 → RST）：tclsh 把
                // ECONNRESET 读作 EOF（缓冲清空后返回 0），不抛错。
                self.eof = true;
                return Ok(0);
            }
            Err(e) => return Err(e),
        };
        if n == 0 {
            self.eof = true;
        }
        Ok(n)
    }
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        self.ensure_connected()?;
        if self.in_pos >= self.in_buf.len() {
            self.in_buf.clear();
            self.in_pos = 0;
            self.in_buf.resize(READ_CHUNK, 0);
            let n = match io::Read::read(self.stream.as_mut().unwrap(), &mut self.in_buf) {
                Ok(n) => n,
                Err(e) => {
                    self.in_buf.clear();
                    if e.kind() == io::ErrorKind::ConnectionReset {
                        // 对端关闭带未读数据 → RST 读作 EOF（tclsh 同）。
                        self.eof = true;
                        return Ok(&[]);
                    }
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
            };
            self.in_buf.truncate(n);
            self.would_block = false;
            if n == 0 {
                self.eof = true;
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
        let mut byte = [0u8; 1];
        loop {
            let r = self.read_bytes(&mut byte);
            match r {
                Ok(0) => {
                    self.eof = true;
                    if line.is_empty() {
                        return Ok(None);
                    }
                    break;
                }
                Ok(_) => {
                    if byte[0] == b'\n' {
                        if line.ends_with('\r') {
                            line.pop();
                        }
                        break;
                    }
                    line.push(byte[0] as char);
                }
                Err(e) => return Err(e),
            }
        }
        Ok(Some(line))
    }
    fn read_all(&mut self) -> io::Result<String> {
        self.ensure_connected()?;
        let mut s = String::new();
        io::Read::read_to_string(self.stream.as_mut().unwrap(), &mut s)?;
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
    fn seek(&mut self, _whence: io::SeekFrom) -> io::Result<u64> {
        // tclsh：socket 通道驱动无 SeekProc，Tcl_Seek 报 EINVAL
        //（区别于文件/管道的真实 lseek 失败 ESPIPE）。
        Err(io::Error::from_raw_os_error(22))
    }
    fn tell(&mut self) -> io::Result<u64> {
        Err(io::Error::from_raw_os_error(22))
    }
    fn eof(&self) -> bool {
        self.eof
    }
    fn set_at_eof(&mut self) {
        self.eof = true;
    }
    fn clear_at_eof(&mut self) {
        self.eof = false;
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
    fn dup_for_child(
        &mut self,
        _write: bool,
    ) -> io::Result<Option<Box<dyn crate::host::HostHandle>>> {
        // A connecting socket is waited for here: the child writes to it.
        self.ensure_connected()?;
        let stream = self
            .stream
            .as_ref()
            .ok_or_else(|| io::Error::from_raw_os_error(107))?;
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            dup_handle(stream.as_raw_fd()).map(Some)
        }
        #[cfg(not(unix))]
        {
            let _ = stream;
            Ok(None)
        }
    }
    fn is_readable(&self) -> bool {
        self.access_read && !self.read_shut
    }
    fn is_writable(&self) -> bool {
        self.access_write && !self.write_shut
    }
    fn channel_type(&self) -> &'static str {
        "tcp"
    }
    fn close_side(&mut self, write: bool) -> io::Result<()> {
        // Tcl_CloseEx → TcpClose2Proc：shutdown 单侧（SHUT_WR/SHUT_RD）。
        // 对端收到半关（写侧 = EOF 序列），本侧继续可用；再经
        // CloseChannelPart 成功路径的模式旗清位（is_readable/is_writable）。
        if let Some(s) = self.stream.as_ref() {
            #[cfg(unix)]
            {
                use std::os::unix::io::AsRawFd;
                let how = if write { libc::SHUT_WR } else { libc::SHUT_RD };
                if unsafe { libc::shutdown(s.as_raw_fd(), how) } < 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            #[cfg(not(unix))]
            {
                let _ = s;
                let _ = write;
                return Err(io::Error::from_raw_os_error(22));
            }
        }
        if write {
            self.write_shut = true;
        } else {
            self.read_shut = true;
        }
        Ok(())
    }
    fn sock_peer_addr(&mut self) -> Option<io::Result<std::net::SocketAddr>> {
        if let Err(e) = self.ensure_connected() {
            return Some(Err(e));
        }
        self.stream.as_ref().map(|s| s.peer_addr())
    }
    fn sock_local_addr(&self) -> Option<io::Result<std::net::SocketAddr>> {
        self.stream.as_ref().map(|s| s.local_addr())
    }
    fn flush_deferred(&self) -> bool {
        self.connecting || self.failed
    }
    fn sock_connecting(&mut self) -> Option<bool> {
        Some(self.poll_connecting())
    }
    fn sock_error(&mut self) -> Option<Option<io::Error>> {
        if let Some(errno) = self.last_error.take() {
            return Some(Some(io::Error::from_raw_os_error(errno)));
        }
        #[cfg(unix)]
        if let Some(ref s) = self.stream {
            use std::os::unix::io::AsRawFd;
            if let Some(e) = getsockopt_error(s.as_raw_fd()) {
                return Some(Some(e));
            }
        }
        Some(None)
    }
    fn sock_keepalive(&self) -> Option<io::Result<bool>> {
        if self.failed {
            return Some(Ok(false));
        }
        #[cfg(unix)]
        if let Some(ref s) = self.stream {
            use std::os::unix::io::AsRawFd;
            return Some(getsockopt_bool(
                s.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_KEEPALIVE,
            ));
        }
        Some(Ok(false))
    }
    fn set_sock_keepalive(&mut self, enable: bool) -> Option<io::Result<()>> {
        if self.failed {
            return Some(Ok(()));
        }
        #[cfg(unix)]
        if let Some(ref s) = self.stream {
            use std::os::unix::io::AsRawFd;
            return Some(setsockopt_bool(
                s.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_KEEPALIVE,
                enable,
            ));
        }
        Some(Ok(()))
    }
    fn sock_nodelay(&self) -> Option<io::Result<bool>> {
        if self.failed {
            return Some(Ok(false));
        }
        #[cfg(unix)]
        if let Some(ref s) = self.stream {
            use std::os::unix::io::AsRawFd;
            return Some(getsockopt_bool(
                s.as_raw_fd(),
                libc::IPPROTO_TCP,
                libc::TCP_NODELAY,
            ));
        }
        Some(Ok(false))
    }
    fn set_sock_nodelay(&mut self, enable: bool) -> Option<io::Result<()>> {
        if self.failed {
            return Some(Ok(()));
        }
        #[cfg(unix)]
        if let Some(ref s) = self.stream {
            use std::os::unix::io::AsRawFd;
            return Some(setsockopt_bool(
                s.as_raw_fd(),
                libc::IPPROTO_TCP,
                libc::TCP_NODELAY,
                enable,
            ));
        }
        Some(Ok(()))
    }
    fn unread_bytes(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        // WouldBlock 臂清了 in_buf/in_pos——退回 = 全量重置为尾段。
        self.in_buf = data.to_vec();
        self.in_pos = 0;
        self.eof = false;
        self.would_block = true;
    }
    fn input_blocked(&self) -> bool {
        self.would_block
    }
    fn set_input_blocked(&mut self, blocked: bool) {
        self.would_block = blocked;
    }
    fn pending_input(&self) -> usize {
        self.in_buf.len().saturating_sub(self.in_pos)
    }
    fn set_sock_blocking(&mut self, enable: bool) -> Option<io::Result<()>> {
        if self.failed {
            return Some(Ok(()));
        }
        #[cfg(unix)]
        if let Some(ref s) = self.stream {
            use std::os::unix::io::AsRawFd;
            let fd = s.as_raw_fd();
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFL, 0) };
            if flags < 0 {
                return Some(Err(io::Error::last_os_error()));
            }
            let nf = if enable {
                flags & !libc::O_NONBLOCK
            } else {
                flags | libc::O_NONBLOCK
            };
            let rc = unsafe { libc::fcntl(fd, libc::F_SETFL, nf) };
            return if rc < 0 {
                Some(Err(io::Error::last_os_error()))
            } else {
                Some(Ok(()))
            };
        }
        Some(Ok(()))
    }
    fn sock_local_addrs(&self) -> Option<io::Result<Vec<std::net::SocketAddr>>> {
        self.stream
            .as_ref()
            .map(|s| s.local_addr().map(|a| vec![a]))
    }
    #[cfg(all(feature = "net", unix))]
    fn watch_handles(&self) -> Vec<Box<dyn crate::host::HostHandle>> {
        use std::os::unix::io::AsRawFd;
        self.stream
            .as_ref()
            .map(|s| {
                vec![Box::new(crate::host::BorrowedFdHandle::new(s.as_raw_fd()))
                    as Box<dyn crate::host::HostHandle>]
            })
            .unwrap_or_default()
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
            use std::os::unix::io::AsRawFd;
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
            let mut events = 0;
            if want_read {
                events |= libc::POLLIN;
            }
            if want_write {
                events |= libc::POLLOUT;
            }
            if events == 0 {
                return Some(Readiness::default());
            }
            let mut pfd = libc::pollfd {
                fd,
                events,
                revents: 0,
            };
            let rc = unsafe { libc::poll(&mut pfd as *mut _, 1, 0) };
            let re = if rc > 0 { pfd.revents } else { 0 };
            Some(Readiness {
                readable: re & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0,
                writable: re & (libc::POLLOUT | libc::POLLERR | libc::POLLHUP) != 0,
            })
        }
    }
}

#[cfg(all(feature = "net", unix))]
fn getsockopt_error(fd: std::os::fd::RawFd) -> Option<io::Error> {
    let mut err: libc::c_int = 0;
    let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_ERROR,
            &mut err as *mut _ as *mut libc::c_void,
            &mut len,
        )
    };
    if rc == 0 && err != 0 {
        Some(io::Error::from_raw_os_error(err))
    } else {
        None
    }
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

#[cfg(feature = "net")]
impl Channel for TcpServerChannel {
    fn read_bytes(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::from_raw_os_error(107)) // ENOTCONN（命令面已挡）
    }
    fn read_line(&mut self) -> io::Result<Option<String>> {
        Err(io::Error::from_raw_os_error(107))
    }
    fn read_all(&mut self) -> io::Result<String> {
        Err(io::Error::from_raw_os_error(107))
    }
    fn write_bytes(&mut self, _data: &[u8]) -> io::Result<usize> {
        Err(io::Error::from_raw_os_error(107))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn seek(&mut self, _whence: io::SeekFrom) -> io::Result<u64> {
        // tclsh：socket 通道驱动无 SeekProc，Tcl_Seek 报 EINVAL。
        Err(io::Error::from_raw_os_error(22))
    }
    fn tell(&mut self) -> io::Result<u64> {
        Err(io::Error::from_raw_os_error(22))
    }
    fn eof(&self) -> bool {
        false
    }
    fn close(self: Box<Self>) -> io::Result<()> {
        // listeners drop 即关（tclsh：关闭服务器通道即停 accept，
        // 已建立的连接不受影响——各自是独立通道）。
        Ok(())
    }
    fn is_readable(&self) -> bool {
        false
    }
    fn is_writable(&self) -> bool {
        false
    }
    fn channel_type(&self) -> &'static str {
        "tcp-server"
    }
    fn sock_peer_addr(&mut self) -> Option<io::Result<std::net::SocketAddr>> {
        // tclsh：-peername not supported by server sockets——实测报
        // can't get peername: transport endpoint is not connected
        //（EC POSIX ENOTCONN）。
        Some(Err(io::Error::from_raw_os_error(107)))
    }
    fn sock_local_addrs(&self) -> Option<io::Result<Vec<std::net::SocketAddr>>> {
        // 逐侦听 fd 一组（v4 先 v6 后）；wildcard 绑定出
        // `0.0.0.0 0.0.0.0 PORT :: :: PORT` 六元组（tclsh 9.1 同）。
        let mut out = Vec::new();
        for l in &self.listeners {
            match l.local_addr() {
                Ok(a) => out.push(a),
                Err(e) => return Some(Err(e)),
            }
        }
        Some(Ok(out))
    }
    fn sock_error(&mut self) -> Option<Option<io::Error>> {
        #[cfg(unix)]
        if let Some(l) = self.listeners.first() {
            use std::os::unix::io::AsRawFd;
            if let Some(e) = getsockopt_error(l.as_raw_fd()) {
                return Some(Some(e));
            }
        }
        Some(None)
    }
    fn sock_keepalive(&self) -> Option<io::Result<bool>> {
        #[cfg(unix)]
        if let Some(l) = self.listeners.first() {
            use std::os::unix::io::AsRawFd;
            return Some(getsockopt_bool(
                l.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_KEEPALIVE,
            ));
        }
        Some(Ok(false))
    }
    fn set_sock_keepalive(&mut self, enable: bool) -> Option<io::Result<()>> {
        #[cfg(unix)]
        for l in &self.listeners {
            use std::os::unix::io::AsRawFd;
            if let Err(e) =
                setsockopt_bool(l.as_raw_fd(), libc::SOL_SOCKET, libc::SO_KEEPALIVE, enable)
            {
                return Some(Err(e));
            }
        }
        Some(Ok(()))
    }
    fn sock_nodelay(&self) -> Option<io::Result<bool>> {
        #[cfg(unix)]
        if let Some(l) = self.listeners.first() {
            use std::os::unix::io::AsRawFd;
            return Some(getsockopt_bool(
                l.as_raw_fd(),
                libc::IPPROTO_TCP,
                libc::TCP_NODELAY,
            ));
        }
        Some(Ok(false))
    }
    fn set_sock_nodelay(&mut self, enable: bool) -> Option<io::Result<()>> {
        #[cfg(unix)]
        for l in &self.listeners {
            use std::os::unix::io::AsRawFd;
            if let Err(e) =
                setsockopt_bool(l.as_raw_fd(), libc::IPPROTO_TCP, libc::TCP_NODELAY, enable)
            {
                return Some(Err(e));
            }
        }
        Some(Ok(()))
    }
    #[cfg(all(feature = "net", unix))]
    fn watch_handles(&self) -> Vec<Box<dyn crate::host::HostHandle>> {
        use std::os::unix::io::AsRawFd;
        self.listeners
            .iter()
            .map(|l| {
                Box::new(crate::host::BorrowedFdHandle::new(l.as_raw_fd()))
                    as Box<dyn crate::host::HostHandle>
            })
            .collect()
    }
    /// accept 就绪探测：任一侦听 fd POLLIN 即 readable。
    #[cfg(all(feature = "net", unix))]
    fn poll_readiness(&mut self, _want_read: bool, _want_write: bool) -> Option<Readiness> {
        use std::os::unix::io::AsRawFd;
        let mut readable = false;
        for l in &self.listeners {
            let fd = l.as_raw_fd();
            let rc = poll_once(fd, libc::POLLIN, 0);
            if rc > 0 {
                readable = true;
            }
        }
        Some(Readiness {
            readable,
            writable: false,
        })
    }
    /// accept 全部待决连接（侦听 fd 是 NONBLOCK——backlog 排空靠
    /// WouldBlock 收口）。accept 落地的 fd 继承 NONBLOCK（Linux），先
    /// 恢复阻塞（TcpChannel 的同步 I/O 语义）。
    fn accept_pending(&mut self) -> Vec<io::Result<(std::net::TcpStream, std::net::SocketAddr)>> {
        use std::os::unix::io::AsRawFd;
        let mut out = Vec::new();
        for l in &mut self.listeners {
            loop {
                match l.accept() {
                    Ok((stream, addr)) => {
                        let fd = stream.as_raw_fd();
                        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL, 0) };
                        if flags >= 0 {
                            unsafe { libc::fcntl(fd, libc::F_SETFL, flags & !libc::O_NONBLOCK) };
                        }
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
    use std::os::fd::BorrowedFd;
    let Ok(dup) = (unsafe { BorrowedFd::borrow_raw(fd) }).try_clone_to_owned() else {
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

impl ChannelTable {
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
        table.track("stdin".to_string());
        table.track("stdout".to_string());
        table.track("stderr".to_string());
        // stderr defaults to unbuffered (line); stdin to line; stdout to line
        table.channels.insert(
            "stdin".to_string(),
            Rc::new(RefCell::new(ChanUnit {
                ch: wrap_std_inet_socket(0, true, false, || {
                    std_fd_register(0);
                    Box::new(OsStdin::new())
                }),
                cfg: ChannelConfig {
                    buffering: Buffering::Line,
                    encoding: sys_enc.clone(),
                    ..Default::default()
                },
            })),
        );
        table.channels.insert(
            "stdout".to_string(),
            Rc::new(RefCell::new(ChanUnit {
                ch: wrap_std_inet_socket(1, false, true, || {
                    std_fd_register(1);
                    Box::new(OsStdout {
                        out_buf: Vec::new(),
                    })
                }),
                cfg: ChannelConfig {
                    buffering: Buffering::Line,
                    encoding: sys_enc.clone(),
                    ..Default::default()
                },
            })),
        );
        table.channels.insert(
            "stderr".to_string(),
            Rc::new(RefCell::new(ChanUnit {
                ch: wrap_std_inet_socket(2, false, true, || {
                    std_fd_register(2);
                    Box::new(OsStderr)
                }),
                cfg: ChannelConfig {
                    buffering: Buffering::None,
                    encoding: sys_enc,
                    ..Default::default()
                },
            })),
        );
        table
    }

    /// Record `id` in registration order (no-op when already tracked).
    fn track(&mut self, id: ChannelId) {
        if !self.order.iter().any(|e| e == &id) {
            self.order.push(id);
        }
    }

    /// 注册序通道名快照（进程退出冲刷面按此序）。
    pub fn ids_in_order(&self) -> Vec<ChannelId> {
        self.order.clone()
    }

    fn untrack(&mut self, id: &str) {
        self.order.retain(|e| e != id);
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
        if old == name {
            return;
        }
        // Existing channels keep the encoding captured at creation
        // (Tcl_SetSystemEncoding does not touch open channels). Our
        // pre-created std channels model lazily-created channels until the
        // channel table is first used.
        if !self.std_encoding_locked {
            for id in ["stdin", "stdout", "stderr"] {
                if let Some(rc) = self.channels.get(id) {
                    let mut unit = rc.borrow_mut();
                    if unit.cfg.encoding == old {
                        unit.cfg.encoding = name.to_string();
                    }
                }
            }
        }
    }

    /// Bind standard channel encodings (first channel-table interaction).
    pub fn lock_std_encodings(&mut self) {
        self.std_encoding_locked = true;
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
        let id = if let Some(i) = self.std_freed.iter().position(|f| *f) {
            self.std_freed[i] = false;
            ["stdin", "stdout", "stderr"][i].to_string()
        } else {
            self.next_file_name()
        };
        self.track(id.clone());
        // 文件通道默认：输入 auto、输出平台（unix lf）——与 tclsh 的
        // fconfigure 查询一致（读通道显示 auto，写通道显示 lf）。
        // BINARY 访问旗 / rb 后缀面（tclIO.c GetBinaryEncoding 对应物）：
        // 编码对象 = **binary 内部对象**（-encoding 查询渲染 iso8859-1——
        // 9.1 的 binary 对象改名面；isbinary 按对象身份判，iocmd-12.10.1
        // 的 EILSEQ 写面同落此对象）。
        let cfg = ChannelConfig {
            encoding: if binary {
                "binary".to_string()
            } else {
                self.system_encoding.clone()
            },
            translation_in: if binary {
                TranslationMode::Lf
            } else {
                TranslationMode::Auto
            },
            translation_out: if binary {
                TranslationMode::Lf
            } else {
                platform_translation()
            },
            ..ChannelConfig::default()
        };
        self.channels.insert(
            id.clone(),
            Rc::new(RefCell::new(ChanUnit { ch: file, cfg })),
        );
        global_names_insert(&id);
        Ok(id)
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
            if p > 65535 {
                return Err(SocketOpenError {
                    message: "couldn't open socket: port number too high".to_string(),
                    value_error: false,
                    value_number: false,
                    os: None,
                });
            }
            if p < 0 {
                return Err(SocketOpenError {
                    message: "couldn't open socket: Servname not supported for ai_socktype"
                        .to_string(),
                    value_error: false,
                    value_number: false,
                    os: None,
                });
            }
            return Ok(p as u16);
        }
        #[cfg(unix)]
        {
            if let Ok(cport) = std::ffi::CString::new(port) {
                let sp = unsafe {
                    libc::getservbyname(
                        cport.as_ptr(),
                        b"tcp\0".as_ptr() as *const std::os::raw::c_char,
                    )
                };
                if !sp.is_null() {
                    return Ok(u16::from_be(unsafe { (*sp).s_port as u16 }));
                }
            }
        }
        Err(SocketOpenError {
            message: format!("expected integer but got \"{}\"", port),
            value_error: true,
            value_number: false,
            os: None,
        })
    }

    /// server 侧端口解析（tclsh Tcl_OpenTcpServerEx：TclSockGetPort 的
    /// 结果被覆写为 "invalid port number"；EC 保留 GetInt 的
    /// TCL VALUE NUMBER，越界整数 EC NONE——9.1 钉形）。
    #[cfg(feature = "net")]
    fn resolve_server_port(port: &str) -> std::result::Result<u16, SocketOpenError> {
        match Self::resolve_socket_port(port) {
            Ok(p) => Ok(p),
            Err(mut e) => {
                e.message = "couldn't open socket: invalid port number".to_string();
                e.value_number = e.value_error;
                e.value_error = false;
                Err(e)
            }
        }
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
        let bound = myaddr.is_some() || myport.is_some();
        let stream_res = if bound {
            #[cfg(unix)]
            {
                TcpChannel::sync_connect_unix(host, port_n, myaddr, myport)
            }
            #[cfg(not(unix))]
            {
                let _ = (myaddr, myport);
                TcpStream::connect((host, port_n))
            }
        } else {
            TcpStream::connect((host, port_n))
        };
        let stream = stream_res.map_err(|e| SocketOpenError {
            message: String::new(),
            value_error: false,
            value_number: false,
            os: Some(e),
        })?;
        let id = self.install_socket(Box::new(TcpChannel::new(stream)), false);
        Ok(id)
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
        let ch =
            TcpChannel::new_async(host, port_n, myaddr, myport).map_err(|e| SocketOpenError {
                message: String::new(),
                value_error: false,
                value_number: false,
                os: Some(e),
            })?;
        let id = self.install_socket(Box::new(ch), false);
        Ok(id)
    }

    /// 注册 socket 通道（sockN、utf-8、translation auto/crlf——tclsh
    /// socket 的 fconfigure 全查询实测 `auto crlf`，写侧 \n 落线即 CRLF，
    /// 区别于文件的 auto/平台 lf）。`server=true`（侦听通道）translation
    /// 出侧为 auto（tclsh 9.1 侦听通道全查询实测 `-translation auto`
    /// 单形——rw 位皆 false 走出侧渲染）。
    #[cfg(feature = "net")]
    fn install_socket(&mut self, ch: Box<dyn Channel>, server: bool) -> ChannelId {
        let id = {
            let mut n: u32 = 0;
            loop {
                // perf-lint:expect(PERF012, reason = "id-allocation probe loop — exits on the first free id")
                let cand = format!("sock{}", n);
                if !self.channels.contains_key(&cand) {
                    break cand;
                }
                n += 1;
            }
        };
        let sys = self.system_encoding.clone();
        let cfg = ChannelConfig {
            encoding: sys,
            translation_in: TranslationMode::Auto,
            translation_out: if server {
                TranslationMode::Auto
            } else {
                TranslationMode::CrLf
            },
            ..ChannelConfig::default()
        };
        self.track(id.clone());
        self.channels
            .insert(id.clone(), Rc::new(RefCell::new(ChanUnit { ch, cfg })));
        global_names_insert(&id);
        id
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
        let id = self.install_socket(Box::new(TcpChannel::new(stream)), false);
        Ok((id, peer))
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

    /// 本表项的 fileevent 处理器（X13：per-表项——读侧，不在席 = 空）。
    pub(crate) fn handlers_of(&self, id: &str) -> ChanHandlers {
        self.handlers.get(id).cloned().unwrap_or_default()
    }

    /// 本表项的 fileevent 处理器（写侧；不在席 = 空表项）。
    pub(crate) fn handlers_entry_mut(&mut self, id: &str) -> &mut ChanHandlers {
        self.handlers.entry(id.to_string()).or_default()
    }

    /// 本表项的 fileevent 处理器（**不建表项**；不在席 = None）——
    /// E 批入队模型的分派期错误收束用（通道已关/无注册 = 无操作）。
    pub(crate) fn handlers_get_mut(&mut self, id: &str) -> Option<&mut ChanHandlers> {
        self.handlers.get_mut(id)
    }

    /// 记录文件通道的打开路径（-stat 实值面）。文件通道 detach 时随
    /// 表项清除（detach_ex）。
    pub(crate) fn set_channel_path(&mut self, id: &str, path: &str) {
        self.paths.insert(id.to_string(), path.to_string());
    }

    /// 文件通道的打开路径（-stat 面；非文件通道 = None）。
    #[allow(dead_code)]
    pub(crate) fn channel_path(&self, id: &str) -> Option<&str> {
        self.paths.get(id).map(|s| s.as_str())
    }

    /// 就绪核对 + 睡眠 poll。先逐通道 poll(0)（顺带推进 async 连接
    /// 状态），已有就绪面即返回 true；否则 poll(2) 阻塞至 fd 就绪或
    /// 超时（timeout_ms<0 永等）——vwait 的无事件睡眠即此（内核睡眠，
    /// 非 busy-wait；fd 事件即时唤醒，计时器按时醒）。返回"有就绪面"。
    #[cfg(all(feature = "net", unix))]
    pub fn poll_socket_watch(&mut self, timeout_ms: i32) -> bool {
        self.poll_socket_watch_extra(timeout_ms, &[])
    }

    /// X13/io-53.3：pending 后台拷贝的**源通道**入 poll 集（notifier 的
    /// readable 兴趣保持——tclsh TclCopyChannel 律：拷贝期间源 fd 的
    /// 可等面不撤，数据到达即唤醒泵程续拷）。
    #[cfg(all(feature = "net", unix))]
    pub fn poll_socket_watch_extra(&mut self, timeout_ms: i32, extra_read: &[ChannelId]) -> bool {
        let (mut pollfds, ready_now) = self.socket_watch_pollfds();
        for id in extra_read {
            if let Some(rc) = self.channels.get(id) {
                let unit = rc.borrow_mut();
                for h in unit.ch.watch_handles() {
                    if let Some(fd) = h.raw_fd() {
                        pollfds.push(libc::pollfd {
                            fd,
                            events: libc::POLLIN,
                            revents: 0,
                        });
                    }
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
        if ready_now {
            return true;
        }
        if pollfds.is_empty() {
            return false;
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
        let mut pollfds: Vec<libc::pollfd> = Vec::new();
        let mut ready = false;
        for (id, rc) in self.channels.iter_mut() {
            let mut unit = rc.borrow_mut();
            // X13：处理器 per-表项；A 面观察位随本体 cfg——copy_watch
            // bit1（io-53.3 拷贝源 readable）/ bit2（io-53.4 拷贝目标
            // writable）+ 写溢出队列滞留（BG_FLUSH_SCHEDULED 对应物，
            // writable 唤醒即续传）。
            let (has_r, has_w) = match self.handlers.get(id) {
                Some(h) => (!h.read.is_empty(), !h.write.is_empty()),
                None => (false, false),
            };
            let cfg = &unit.cfg;
            let want_read = has_r || (cfg.copy_watch & 1) != 0;
            let want_write = has_w
                || (cfg.copy_watch & 2) != 0
                || (!cfg.blocking && unit.ch.pending_output() > 0);
            // 缓冲 readable 面（oracle 0ms 合成定时器对应物——poll 立即
            // 返回，vwait 环回泵重发处理器；input_notify_ready 单源）。
            // 只在真有读处理器（has_r）时观察——拷贝面走 pump_chan_copies。
            if has_r && crate::channel::input_notify_ready(cfg, unit.ch.as_ref()) {
                ready = true;
            }
            let ch = &mut unit.ch;
            if ch.channel_type() == "tcp-server" {
                // 侦听：POLLIN 即 accept 事件（无需处理器）。
                for h in ch.watch_handles() {
                    if let Some(fd) = h.raw_fd() {
                        pollfds.push(libc::pollfd {
                            fd,
                            events: libc::POLLIN,
                            revents: 0,
                        });
                    }
                }
                if ch.poll_readiness(false, false)
                    == Some(Readiness {
                        readable: true,
                        writable: false,
                    })
                {
                    ready = true;
                }
                continue;
            }
            if !want_read && !want_write {
                // 无处理器的客户端通道不可等（tclsh 同：无 handler 无
                // 观察——连接完成态由 -connecting 查询自身的有界探测推
                // 进，不占睡眠面）。
                continue;
            }
            match ch.poll_readiness(want_read, want_write) {
                None => continue,
                Some(r) => {
                    if (r.readable && want_read) || (r.writable && want_write) {
                        ready = true;
                    }
                }
            }
            let handles = ch.watch_handles();
            let fds: Vec<std::os::fd::RawFd> = handles.iter().filter_map(|h| h.raw_fd()).collect();
            if fds.len() == 1 {
                let fd = fds[0];
                let mut events = 0;
                if want_read {
                    events |= libc::POLLIN;
                }
                if want_write {
                    events |= libc::POLLOUT;
                }
                if events != 0 {
                    pollfds.push(libc::pollfd {
                        fd,
                        events,
                        revents: 0,
                    });
                }
            } else if fds.len() == 2 {
                // 双 fd 管道（r+：[stdout_fd, stdin_fd]）：按关注方向分别挂 poll。
                if want_read {
                    pollfds.push(libc::pollfd {
                        fd: fds[0],
                        events: libc::POLLIN,
                        revents: 0,
                    });
                }
                if want_write {
                    pollfds.push(libc::pollfd {
                        fd: fds[1],
                        events: libc::POLLOUT,
                        revents: 0,
                    });
                }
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
        let addrs = Self::resolve_server_addrs(myaddr, port_n).map_err(|msg| SocketOpenError {
            message: msg,
            value_error: false,
            value_number: false,
            os: None,
        })?;
        // 端口 0 跨族 EADDRINUSE 重试环（tclUnixSock.c MAXRETRY = 10）：
        // 首族选出临时端口后，次族若因同端口被占报 EADDRINUSE，关闭已绑
        // fd 并重置 chosenport 重试整轮。
        const MAXRETRY: usize = 10;
        let mut listeners: Vec<std::net::TcpListener> = Vec::new();
        // howfar 优先级（tcl 同名枚举）：LISTEN > BIND > SOCKET。
        #[allow(unused_assignments)]
        let mut worst = 0u8; // 0=LOOKUP 1=SOCKET 2=BIND 3=LISTEN
        let mut my_errno: libc::c_int = 0;
        for retry in 0..=MAXRETRY {
            listeners.clear();
            worst = 0;
            my_errno = 0;
            let mut chosenport: u16 = 0;
            let mut need_retry = false;
            for sa in &addrs {
                let family = match sa {
                    std::net::SocketAddr::V4(_) => libc::AF_INET,
                    std::net::SocketAddr::V6(_) => libc::AF_INET6,
                };
                // NONBLOCK：accept_pending 的排空循环靠 WouldBlock 收口（阻塞
                // 侦听 fd 的 accept 在 backlog 空时会挂死）；CLOEXEC 同 client。
                let fd = unsafe {
                    libc::socket(
                        family,
                        libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
                        0,
                    )
                };
                if fd < 0 {
                    if worst < 1 {
                        worst = 1;
                        my_errno = io::Error::last_os_error().raw_os_error().unwrap_or(0);
                    }
                    continue;
                }
                unsafe {
                    libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
                }
                if reuseaddr {
                    let one: libc::c_int = 1;
                    unsafe {
                        libc::setsockopt(
                            fd,
                            libc::SOL_SOCKET,
                            libc::SO_REUSEADDR,
                            &one as *const _ as *const libc::c_void,
                            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
                        );
                    }
                }
                if reuseport {
                    let one: libc::c_int = 1;
                    unsafe {
                        libc::setsockopt(
                            fd,
                            libc::SOL_SOCKET,
                            libc::SO_REUSEPORT,
                            &one as *const _ as *const libc::c_void,
                            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
                        );
                    }
                }
                // v6 一律 IPV6_V6ONLY（tcl 同——必须在 bind **之前**：Linux
                // 对 0.0.0.0 已绑端口默认视 :: 为冲突，V6ONLY 先行才放行双族
                // 侦听；Solaris 2.8 缺除外——rtcl 目标平台均有）。
                if family == libc::AF_INET6 {
                    let v6only: libc::c_int = 1;
                    unsafe {
                        libc::setsockopt(
                            fd,
                            libc::IPPROTO_IPV6,
                            libc::IPV6_V6ONLY,
                            &v6only as *const _ as *const libc::c_void,
                            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
                        );
                    }
                }
                // 端口 0 跨族同步：首绑成功即取其端口，钉住后续族。
                let mut sa = *sa;
                if port_n == 0 && chosenport != 0 {
                    sa.set_port(chosenport);
                }
                let bind_rc = unsafe {
                    match &sa {
                        std::net::SocketAddr::V4(a) => {
                            let sin = libc::sockaddr_in {
                                sin_family: libc::AF_INET as libc::sa_family_t,
                                sin_port: a.port().to_be(),
                                sin_addr: libc::in_addr {
                                    s_addr: u32::from_ne_bytes(a.ip().octets()),
                                },
                                sin_zero: [0; 8],
                            };
                            libc::bind(
                                fd,
                                std::ptr::addr_of!(sin) as *const libc::sockaddr,
                                std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
                            )
                        }
                        std::net::SocketAddr::V6(a) => {
                            let sin6 = libc::sockaddr_in6 {
                                sin6_family: libc::AF_INET6 as libc::sa_family_t,
                                sin6_port: a.port().to_be(),
                                sin6_flowinfo: a.flowinfo(),
                                sin6_addr: libc::in6_addr {
                                    s6_addr: a.ip().octets(),
                                },
                                sin6_scope_id: a.scope_id(),
                            };
                            libc::bind(
                                fd,
                                std::ptr::addr_of!(sin6) as *const libc::sockaddr,
                                std::mem::size_of::<libc::sockaddr_in6>() as libc::socklen_t,
                            )
                        }
                    }
                };
                if bind_rc < 0 {
                    let e = io::Error::last_os_error();
                    let raw = e.raw_os_error().unwrap_or(0);
                    if port_n == 0 && chosenport != 0 && raw == libc::EADDRINUSE && retry < MAXRETRY
                    {
                        unsafe { libc::close(fd) };
                        need_retry = true;
                        break;
                    }
                    if worst < 2 {
                        worst = 2;
                        my_errno = raw;
                    }
                    unsafe { libc::close(fd) };
                    continue;
                }
                if port_n == 0 && chosenport == 0 {
                    // 首个绑定成功 → 同步端口（sockaddr_in/in6 端口字段同位）。
                    let mut ss: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
                    let mut slen = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
                    if unsafe {
                        libc::getsockname(fd, &mut ss as *mut _ as *mut libc::sockaddr, &mut slen)
                    } == 0
                    {
                        let port_be = (ss.ss_family as libc::c_int == libc::AF_INET)
                            .then(|| unsafe {
                                (*(&ss as *const _ as *const libc::sockaddr_in)).sin_port
                            })
                            .unwrap_or(unsafe {
                                (*(&ss as *const _ as *const libc::sockaddr_in6)).sin6_port
                            });
                        chosenport = u16::from_be(port_be);
                    }
                }
                // tclsh：backlog < 0 → SOMAXCONN。
                let backlog = if backlog < 0 {
                    libc::SOMAXCONN
                } else {
                    backlog
                };
                if unsafe { libc::listen(fd, backlog) } < 0 {
                    let e = io::Error::last_os_error();
                    if worst < 3 {
                        worst = 3;
                        my_errno = e.raw_os_error().unwrap_or(0);
                    }
                    unsafe { libc::close(fd) };
                    continue;
                }
                let listener = unsafe {
                    // SAFETY: fd 由 socket() 新建、bind/listen 成功后移交。
                    std::os::unix::io::FromRawFd::from_raw_fd(fd)
                };
                listeners.push(listener);
            }
            if !need_retry {
                break;
            }
        }
        if listeners.is_empty() {
            return Err(SocketOpenError {
                message: String::new(),
                value_error: false,
                value_number: false,
                os: Some(io::Error::from_raw_os_error(my_errno)),
            });
        }
        let id = self.install_socket(Box::new(TcpServerChannel::new(listeners)), true);
        Ok(id)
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
            use std::ffi::CString;
            let host_c = match myaddr {
                Some(h) if h != "*" => match CString::new(h) {
                    Ok(c) => Some(c),
                    Err(_) => {
                        return Err("couldn't open socket: invalid address".to_string());
                    }
                },
                _ => None,
            };
            let port_c = CString::new(port.to_string()).unwrap();
            let mut hints: libc::addrinfo = unsafe { std::mem::zeroed() };
            hints.ai_family = libc::AF_UNSPEC;
            hints.ai_socktype = libc::SOCK_STREAM;
            hints.ai_flags = libc::AI_PASSIVE;
            let mut list: *mut libc::addrinfo = std::ptr::null_mut();
            let rc = unsafe {
                libc::getaddrinfo(
                    host_c
                        .as_ref()
                        .map(|c| c.as_ptr())
                        .unwrap_or(std::ptr::null()),
                    port_c.as_ptr(),
                    &hints,
                    &mut list,
                )
            };
            if rc != 0 {
                let msg = if rc == libc::EAI_SYSTEM {
                    io::Error::last_os_error().to_string()
                } else {
                    let p = unsafe { libc::gai_strerror(rc) };
                    unsafe { std::ffi::CStr::from_ptr(p) }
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
                if let Some(addr) = addr {
                    out.push(addr);
                }
                cur = unsafe { *cur }.ai_next;
            }
            unsafe { libc::freeaddrinfo(list) };
            // v4 先 v6 后（tcl 排序：-sockname 兼容形态）。
            out.sort_by_key(|a| matches!(a, std::net::SocketAddr::V6(_)) as u8);
            Ok(out)
        }
        #[cfg(not(unix))]
        {
            let _ = myaddr;
            let host = myaddr.unwrap_or("0.0.0.0");
            let _ = (host, port);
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
                // 同名重注册（exec 管道复用 id 面）：换本体、保配置
                //（原 configs.entry().or_insert 律），读侧残段作废。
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
        // std 空槽接管（install_opened 同律）。
        if let Some(i) = self.std_freed.iter().position(|f| *f) {
            self.std_freed[i] = false;
            let id = ["stdin", "stdout", "stderr"][i].to_string();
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
        // 命名序 = **进程全局 fd 序**（oracle：Tcl 的通道表是进程级的
        // ——任一 interp 开的通道都占全局的最低空闲 fileN；rtcl 原 per-
        // 表分配在子 interp 撞父表号——ERR-2 #5 钉形，oracle a=file5
        // b=file6 c=file7 vs rtcl a=file5 b=file5 c=file6）。本表的
        // contains_key 由全局名册替代（register/移除两点维护）。
        let mut n: u32 = 5;
        loop {
            // perf-lint:expect(PERF012, reason = "id-allocation probe loop — exits on the first free id")
            let id = format!("file{}", n);
            if !global_names_occupied(&id) {
                return id;
            }
            n += 1;
        }
    }

    /// Next handle name for a reflected channel (`chan create`): `rc0`, `rc1`, ...
    pub fn alloc_reflected_name(&mut self) -> ChannelId {
        let id = format!("rc{}", self.refl_counter);
        self.refl_counter += 1;
        id
    }

    /// Next handle name for a transform (`chan push`): `rt0`, `rt1`, ...
    pub fn alloc_transform_name(&mut self) -> ChannelId {
        let id = format!("rt{}", self.trans_counter);
        self.trans_counter += 1;
        id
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

    /// 本体 Rc 取出（X13 share/transfer 搬运面——引用计数即 Rc 计数）。
    pub(crate) fn share_clone(&self, id: &str) -> Option<ChanRef> {
        self.channels.get(id).cloned()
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
        match self.channels.remove(id) {
            Some(rc) => {
                // 本地克隆移除后计数 = 1 意味着持有者只剩本表项
                // （Rc 语义：remove 拿走最后一个引用）。
                let last = Rc::strong_count(&rc) == 1;
                let mut unit = rc.borrow_mut();
                if last {
                    // Box 拿出后终结（close 消费 self）。隐式关闭（interp
                    // 删除/Drop）同显式 close：先把编码 stage 与溢出队列
                    // 排空，否则全缓冲数据随通道消失。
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
                drop(unit);
                drop(rc);
                Ok(true)
            }
            None => Ok(false),
        }
    }

    /// 收纳一个共享本体为本表表项（X13 `interp share`/`transfer` 的
    /// 目标面）：注册序记入、handlers 空起（per-表项律——oracle 钉形：
    /// 重共享后的 fileevent 查询为空）。同名既有**异本体**表项时
    /// 先摘（oracle 的 fd 全局命名使该形不可达；rtcl 取替换语义）。
    pub(crate) fn admit(&mut self, id: ChannelId, rc: ChanRef) {
        if let Some(existing) = self.channels.get(&id) {
            if Rc::ptr_eq(existing, &rc) {
                // 同本体同席：no-op（tcl Tcl_RegisterChannel 同通道
                // 早返回——引用不增）。
                return;
            }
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
    pub fn fd_for_child(
        &mut self,
        id: &str,
        write: bool,
    ) -> io::Result<Box<dyn crate::host::HostHandle>> {
        let rc = self.channels.get(id).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("can not find channel named \"{}\"", id),
            )
        })?;
        let mut guard = rc.borrow_mut();
        let ch = guard.ch.as_mut();
        if write && !ch.is_writable() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("channel \"{}\" wasn't opened for writing", id),
            ));
        }
        if !write && !ch.is_readable() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("channel \"{}\" wasn't opened for reading", id),
            ));
        }
        if write {
            ch.flush()?;
        }
        ch.dup_for_child(write)?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("channel \"{}\" has no descriptor to give", id),
            )
        })
    }

    pub fn close(&mut self, id: &str) -> io::Result<()> {
        self.close_with(id, false)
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
        // std 槽位旗（Tcl_CreateChannel 接管律的前半）：显式关闭 std
        // 三件套 → 槽位空出，下一个新建通道接管。
        match id {
            "stdin" => self.std_freed[0] = true,
            "stdout" => self.std_freed[1] = true,
            "stderr" => self.std_freed[2] = true,
            _ => {}
        }
        // 8.6 的 out-eofchar close 时一次性写出已随 9.x 移除（9.0 起写
        // 侧 eofchar 消失；eofchar_out 不再落值，见 fconfigure set 路径）。
        if self.detach_ex(id, at_exit)? {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("can not find channel named \"{}\"", id),
            ))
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
        if let Some(rc) = self.channels.get_mut(id) {
            let mut unit = rc.borrow_mut();
            unit.ch = channel;
            unit.cfg.clear_read_state();
        }
        self.track(id.to_string());
    }

    /// Live channel names in creation order.  This is the **insertion
    /// history** the `chan names` hash-order replay needs (close+reopen
    /// moves a name to its last-insertion position, matching tclsh's
    /// delete+re-create prepend).  The tclsh table keys are fd-based
    /// (`file0/1/2` for the std trio); the display-name mapping lives in
    /// the `chan names` implementation.
    pub fn channel_names(&self) -> Vec<String> {
        self.order
            .iter()
            .filter(|id| self.channels.contains_key(id.as_str()))
            .map(|id| id.as_str().to_string())
            .collect()
    }

    pub fn contains(&self, id: &str) -> bool {
        self.channels.contains_key(id)
    }

    /// `close channel ?direction?` 的方向承载查询（半关闭面）：
    /// (readable, writable)。
    pub fn directions(&self, id: &str) -> (bool, bool) {
        match self.get(id) {
            Some(ch) => (ch.is_readable(), ch.is_writable()),
            None => (false, false),
        }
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

    /// Replace stdin with a custom channel (for embedders / testing).
    pub fn set_stdin(&mut self, channel: Box<dyn Channel>) {
        self.track("stdin".to_string());
        match self.channels.get("stdin") {
            Some(rc) => {
                let mut unit = rc.borrow_mut();
                unit.ch = channel;
                unit.cfg.clear_read_state();
            }
            None => {
                let cfg = ChannelConfig::default();
                self.channels.insert(
                    "stdin".to_string(),
                    Rc::new(RefCell::new(ChanUnit { ch: channel, cfg })),
                );
            }
        }
    }

    /// Replace stdout with a custom channel (for embedders / testing).
    pub fn set_stdout(&mut self, channel: Box<dyn Channel>) {
        self.track("stdout".to_string());
        match self.channels.get("stdout") {
            Some(rc) => {
                let mut unit = rc.borrow_mut();
                unit.ch = channel;
            }
            None => {
                let cfg = ChannelConfig::default();
                self.channels.insert(
                    "stdout".to_string(),
                    Rc::new(RefCell::new(ChanUnit { ch: channel, cfg })),
                );
            }
        }
    }

    /// Replace stderr with a custom channel (for embedders / testing).
    pub fn set_stderr(&mut self, channel: Box<dyn Channel>) {
        self.track("stderr".to_string());
        match self.channels.get("stderr") {
            Some(rc) => {
                let mut unit = rc.borrow_mut();
                unit.ch = channel;
            }
            None => {
                let cfg = ChannelConfig::default();
                self.channels.insert(
                    "stderr".to_string(),
                    Rc::new(RefCell::new(ChanUnit { ch: channel, cfg })),
                );
            }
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
    Err(io::Error::new(io::ErrorKind::Unsupported, "invalid seek"))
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
        if n == 0 {
            self.at_eof = true;
        }
        Ok(n)
    }
    fn read_line(&mut self) -> io::Result<Option<String>> {
        let mut line = String::new();
        let n = self.reader.read_line(&mut line)?;
        if n == 0 {
            self.at_eof = true;
            return Ok(None);
        }
        strip_eol(&mut line);
        Ok(Some(line))
    }
    fn read_all(&mut self) -> io::Result<String> {
        let mut s = String::new();
        self.reader.read_to_string(&mut s)?;
        self.at_eof = true;
        Ok(s)
    }
    fn write_bytes(&mut self, _data: &[u8]) -> io::Result<usize> {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "channel \"stdin\" wasn't opened for writing",
        ))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
    /// X13/io.test（2026-12-09）：stdin 管道的 fileevent/vwait 可等面
    /// （oracle cat 子进程：`fileevent stdin readable` + `vwait forever`
    /// 读 EOF → exit——OsStdin 无 watch/poll 时 vwait 睡眠面漏 fd，
    /// 子进程永等 = io.test io-6.7 类挂死根因）。
    /// X13/io-53.3：后台拷贝源的可等面——拷贝 pending 期间源 fd 入
    /// poll 集（notifier readable 兴趣）。
    #[cfg(feature = "net")]
    fn watch_handles(&self) -> Vec<Box<dyn crate::host::HostHandle>> {
        use std::os::unix::io::AsRawFd;
        vec![Box::new(crate::host::BorrowedFdHandle::new(
            self.reader.get_ref().as_raw_fd(),
        ))]
    }
    #[cfg(feature = "net")]
    fn poll_readiness(&mut self, want_read: bool, _want_write: bool) -> Option<Readiness> {
        if !want_read {
            return Some(Readiness::default());
        }
        if self.at_eof {
            // EOF 后 read 返回 0 的就绪面恒在（tclsh：eof 后 readable
            // 处理器仍触发，处理器自己 close）。
            return Some(Readiness {
                readable: true,
                writable: false,
            });
        }
        if self.reader.buffer().is_empty() {
            use std::os::unix::io::AsRawFd;
            let mut pfd = libc::pollfd {
                fd: self.reader.get_ref().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let rc = unsafe { libc::poll(&mut pfd as *mut _, 1, 0) };
            if rc <= 0 || (pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) == 0) {
                return Some(Readiness {
                    readable: false,
                    writable: false,
                });
            }
        }
        Some(Readiness {
            readable: true,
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
        // 逻辑位 = fd 位 − BufReader 未消费缓冲。
        let pos = std_fd_seek(0, io::SeekFrom::Current(0))?;
        Ok(pos.saturating_sub(self.reader.buffer().len() as u64))
    }
    fn eof(&self) -> bool {
        self.at_eof
    }
    fn set_at_eof(&mut self) {
        self.at_eof = true;
    }
    fn clear_at_eof(&mut self) {
        self.at_eof = false;
    }
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        let buf = match self.reader.fill_buf() {
            Ok(buf) => buf,
            // X13/io.test（oracle 16.9 同律 2026-12-09）：`-blocking 0`
            // 的 stdin（fd O_NONBLOCK）现无数据 = 空表（gets/-1 面）
            // + blocked 位落（io-53.3 异步 fcopy Pending 裁决面）。
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                self.at_eof = false;
                self.fd_blocked = true;
                return Ok(&[]);
            }
            Err(e) => return Err(e),
        };
        if buf.is_empty() {
            self.at_eof = true;
        } else {
            self.fd_blocked = false;
        }
        Ok(buf)
    }
    fn buf_consume(&mut self, n: usize) {
        if n != 0 {
            BufRead::consume(&mut self.reader, n);
        }
    }
    fn input_blocked(&self) -> bool {
        self.fd_blocked
    }
    /// X13/io.test（2026-12-09）：`-blocking 0` 落 fd 0 的 O_NONBLOCK
    /// （oracle cat 子进程面——fileevent readable 律的数据源）。
    fn set_sock_blocking(&mut self, enable: bool) -> Option<io::Result<()>> {
        #[cfg(all(unix, any(feature = "clock", feature = "net", feature = "exec")))]
        {
            use std::os::unix::io::AsRawFd;
            let fd = io::stdin().as_raw_fd();
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFL, 0) };
            if flags < 0 {
                return Some(Err(io::Error::last_os_error()));
            }
            let nf = if enable {
                flags & !libc::O_NONBLOCK
            } else {
                flags | libc::O_NONBLOCK
            };
            let rc = unsafe { libc::fcntl(fd, libc::F_SETFL, nf) };
            if rc < 0 {
                return Some(Err(io::Error::last_os_error()));
            }
            Some(Ok(()))
        }
        #[cfg(not(all(unix, any(feature = "clock", feature = "net", feature = "exec"))))]
        {
            let _ = enable;
            None
        }
    }
    #[cfg(unix)]
    fn dup_for_child(
        &mut self,
        _write: bool,
    ) -> io::Result<Option<Box<dyn crate::host::HostHandle>>> {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            dup_handle(io::stdin().as_raw_fd()).map(Some)
        }
        #[cfg(not(unix))]
        {
            Ok(None)
        }
    }
    fn is_readable(&self) -> bool {
        true
    }
    fn is_writable(&self) -> bool {
        false
    }
    fn channel_type(&self) -> &'static str {
        "tty"
    }
    fn close(self: Box<Self>) -> io::Result<()> {
        std_fd_release(0, true);
        Ok(())
    }
    fn close_at_exit(self: Box<Self>) -> io::Result<()> {
        std_fd_release(0, false);
        Ok(())
    }
}

struct OsStdout {
    /// 非阻塞溢出队列（emit_overflowable 面；TIP#398 退出不冲刷）。
    out_buf: Vec<u8>,
}

impl Channel for OsStdout {
    fn read_bytes(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "channel \"stdout\" wasn't opened for reading",
        ))
    }
    fn read_line(&mut self) -> io::Result<Option<String>> {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "channel \"stdout\" wasn't opened for reading",
        ))
    }
    fn read_all(&mut self) -> io::Result<String> {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "channel \"stdout\" wasn't opened for reading",
        ))
    }
    fn write_bytes(&mut self, data: &[u8]) -> io::Result<usize> {
        io::stdout().write(data)
    }
    fn flush(&mut self) -> io::Result<()> {
        // 非阻塞 stdout：溢队列尽力外送；WouldBlock 保留（不报错——
        // io-29.33b 的 puts/flush 面 oracle rc=0；退出按 TIP#398 丢弃）。
        if !self.out_buf.is_empty() {
            let buf = std::mem::take(&mut self.out_buf);
            let mut off = 0usize;
            while off < buf.len() {
                match io::stdout().write(&buf[off..]) {
                    Ok(0) => break,
                    Ok(n) => off += n,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) => return Err(e),
                }
            }
            if off < buf.len() {
                self.out_buf = buf[off..].to_vec();
            }
        }
        match io::stdout().flush() {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(()),
            other => other,
        }
    }
    fn out_buffer_mut(&mut self) -> Option<&mut Vec<u8>> {
        Some(&mut self.out_buf)
    }
    fn pending_output(&self) -> usize {
        self.out_buf.len()
    }
    fn seek(&mut self, whence: io::SeekFrom) -> io::Result<u64> {
        std_fd_seek(1, whence)
    }
    fn tell(&mut self) -> io::Result<u64> {
        // LineWriter 可能持未落盘输出：先 flush 再探 fd 位。
        io::stdout().flush()?;
        std_fd_seek(1, io::SeekFrom::Current(0))
    }
    #[cfg(unix)]
    fn set_sock_blocking(&mut self, enable: bool) -> Option<io::Result<()>> {
        Some(set_fd_blocking(1, enable))
    }
    #[cfg(all(feature = "net", unix))]
    fn watch_handles(&self) -> Vec<Box<dyn crate::host::HostHandle>> {
        vec![Box::new(crate::host::BorrowedFdHandle::new(1))]
    }
    #[cfg(all(feature = "net", unix))]
    fn poll_readiness(&mut self, _want_read: bool, want_write: bool) -> Option<Readiness> {
        // 写溢出续传面（bg_flush_step 的 svc 门）：fd1 POLLOUT 即就绪。
        let re = if want_write {
            let mut pfd = libc::pollfd {
                fd: 1,
                events: libc::POLLOUT,
                revents: 0,
            };
            let rc = unsafe { libc::poll(&mut pfd as *mut _, 1, 0) };
            if rc > 0 {
                pfd.revents
            } else {
                0
            }
        } else {
            0
        };
        Some(Readiness {
            readable: false,
            writable: want_write && (re & (libc::POLLOUT | libc::POLLHUP | libc::POLLERR) != 0),
        })
    }
    fn eof(&self) -> bool {
        false
    }
    fn close(self: Box<Self>) -> io::Result<()> {
        std_fd_release(1, true);
        Ok(())
    }
    fn close_at_exit(self: Box<Self>) -> io::Result<()> {
        std_fd_release(1, false);
        Ok(())
    }
    #[cfg(unix)]
    fn dup_for_child(
        &mut self,
        _write: bool,
    ) -> io::Result<Option<Box<dyn crate::host::HostHandle>>> {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            dup_handle(io::stdout().as_raw_fd()).map(Some)
        }
        #[cfg(not(unix))]
        {
            Ok(None)
        }
    }
    fn is_readable(&self) -> bool {
        false
    }
    fn is_writable(&self) -> bool {
        true
    }
    fn channel_type(&self) -> &'static str {
        "tty"
    }
}

struct OsStderr;

impl Channel for OsStderr {
    fn read_bytes(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "channel \"stderr\" wasn't opened for reading",
        ))
    }
    fn read_line(&mut self) -> io::Result<Option<String>> {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "channel \"stderr\" wasn't opened for reading",
        ))
    }
    fn read_all(&mut self) -> io::Result<String> {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "channel \"stderr\" wasn't opened for reading",
        ))
    }
    fn write_bytes(&mut self, data: &[u8]) -> io::Result<usize> {
        io::stderr().write(data)
    }
    fn flush(&mut self) -> io::Result<()> {
        io::stderr().flush()
    }
    fn seek(&mut self, whence: io::SeekFrom) -> io::Result<u64> {
        std_fd_seek(2, whence)
    }
    fn tell(&mut self) -> io::Result<u64> {
        io::stderr().flush()?;
        std_fd_seek(2, io::SeekFrom::Current(0))
    }
    fn close(self: Box<Self>) -> io::Result<()> {
        std_fd_release(2, true);
        Ok(())
    }
    fn close_at_exit(self: Box<Self>) -> io::Result<()> {
        std_fd_release(2, false);
        Ok(())
    }
    #[cfg(unix)]
    fn set_sock_blocking(&mut self, enable: bool) -> Option<io::Result<()>> {
        Some(set_fd_blocking(2, enable))
    }
    #[cfg(all(feature = "net", unix))]
    fn watch_handles(&self) -> Vec<Box<dyn crate::host::HostHandle>> {
        vec![Box::new(crate::host::BorrowedFdHandle::new(2))]
    }
    fn eof(&self) -> bool {
        false
    }
    #[cfg(unix)]
    fn dup_for_child(
        &mut self,
        _write: bool,
    ) -> io::Result<Option<Box<dyn crate::host::HostHandle>>> {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            dup_handle(io::stderr().as_raw_fd()).map(Some)
        }
        #[cfg(not(unix))]
        {
            Ok(None)
        }
    }
    fn is_readable(&self) -> bool {
        false
    }
    fn is_writable(&self) -> bool {
        true
    }
    fn channel_type(&self) -> &'static str {
        "tty"
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  FileChannel
// ═══════════════════════════════════════════════════════════════════════

/// Read/Write/Seek adapter over the VFS raw file handle so FileChannel's
/// buffering/line logic stays byte-for-byte identical for any HostFs backend.
struct VfsIo {
    file: Box<dyn crate::host::VfsFile>,
}

impl VfsIo {
    fn size(&self) -> io::Result<u64> {
        self.file.size()
    }
    fn truncate(&mut self, len: u64) -> io::Result<()> {
        self.file.truncate(len)
    }
    fn close(&mut self) -> io::Result<()> {
        self.file.close()
    }
    #[cfg(unix)]
    fn raw_fd(&self) -> Option<std::os::fd::RawFd> {
        self.file.raw_fd()
    }
}

impl Read for VfsIo {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.file.read(buf)
    }
}

impl Write for VfsIo {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.file.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl Seek for VfsIo {
    fn seek(&mut self, pos: io::SeekFrom) -> io::Result<u64> {
        self.file.seek(pos)
    }
}

enum FileMode {
    Read(BufReader<VfsIo>),
    Write(VfsIo),
    ReadWrite(BufReader<VfsIo>),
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
    /// append 面的文件长（tell/rw_pos 初始化）。
    fn append_file_len(&self) -> u64 {
        match &self.mode {
            FileMode::Write(f) => f.size().unwrap_or(0),
            FileMode::ReadWrite(r) => r.get_ref().size().unwrap_or(0),
            FileMode::Read(r) => r.get_ref().size().unwrap_or(0),
        }
    }

    fn new_read(f: Box<dyn crate::host::VfsFile>) -> Self {
        FileChannel {
            mode: FileMode::Read(BufReader::new(VfsIo { file: f })),
            at_eof: false,
            rw_pos: None,
            out_buf: Vec::new(),
            append_opened: false,
        }
    }
    fn new_write(f: Box<dyn crate::host::VfsFile>) -> Self {
        FileChannel {
            mode: FileMode::Write(VfsIo { file: f }),
            at_eof: false,
            rw_pos: None,
            out_buf: Vec::new(),
            append_opened: false,
        }
    }
    fn new_readwrite(f: Box<dyn crate::host::VfsFile>) -> Self {
        FileChannel {
            mode: FileMode::ReadWrite(BufReader::new(VfsIo { file: f })),
            at_eof: false,
            rw_pos: Some(0),
            out_buf: Vec::new(),
            append_opened: false,
        }
    }
    /// 'a+'/'ab+' 初定位形：逻辑位 = open 时的 seek-to-EOF 位
    ///（ioCmd-13.11——a+ 不落 O_APPEND，读/写共享逻辑位从 EOF 起）。
    fn new_readwrite_at(f: Box<dyn crate::host::VfsFile>, pos: u64) -> Self {
        FileChannel {
            mode: FileMode::ReadWrite(BufReader::new(VfsIo { file: f })),
            at_eof: false,
            rw_pos: Some(pos),
            out_buf: Vec::new(),
            append_opened: false,
        }
    }
}

impl Channel for FileChannel {
    fn read_bytes(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.drain_out_buffer()?;
        let n = match &mut self.mode {
            FileMode::Read(r) => r.read(buf)?,
            FileMode::ReadWrite(r) => {
                let n = r.read(buf)?;
                if let Some(pos) = self.rw_pos.as_mut() {
                    *pos += n as u64;
                }
                n
            }
            FileMode::Write(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "channel wasn't opened for reading",
                ))
            }
        };
        if n == 0 {
            self.at_eof = true;
        }
        Ok(n)
    }
    fn read_line(&mut self) -> io::Result<Option<String>> {
        self.drain_out_buffer()?;
        let mut line = String::new();
        let n = match &mut self.mode {
            FileMode::Read(r) => r.read_line(&mut line)?,
            FileMode::ReadWrite(r) => {
                let n = r.read_line(&mut line)?;
                if let Some(pos) = self.rw_pos.as_mut() {
                    *pos += n as u64;
                }
                n
            }
            FileMode::Write(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "channel wasn't opened for reading",
                ))
            }
        };
        if n == 0 {
            self.at_eof = true;
            return Ok(None);
        }
        strip_eol(&mut line);
        Ok(Some(line))
    }
    fn read_all(&mut self) -> io::Result<String> {
        let mut s = String::new();
        match &mut self.mode {
            FileMode::Read(r) => {
                r.read_to_string(&mut s)?;
            }
            FileMode::ReadWrite(r) => {
                r.read_to_string(&mut s)?;
                // 整读后逻辑位 = fd 位（EOF）：BufReader 可能还持缓冲，
                // 但底层 fd 已到真 EOF。
                if let Some(pos) = self.rw_pos.as_mut() {
                    *pos = r.get_mut().stream_position()?;
                }
            }
            FileMode::Write(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "channel wasn't opened for reading",
                ))
            }
        }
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
            FileMode::Read(_) => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "channel wasn't opened for writing",
            )),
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
        // append 打开面（io-34.19 oracle 钉形）：tell = 文件尾（O_APPEND
        // 位置语义；写后 = 新文件长）。
        if self.append_opened {
            if let Some(pos) = self.rw_pos {
                return Ok(pos);
            }
            return Ok(self.append_file_len());
        }
        // ReadWrite 的逻辑位由 rw_pos 记账（BufReader 预读使 fd 位超前，
        // seek(Current 0) 探到的是 fd 位而非 tclsh 语义的通道位）。
        if let Some(pos) = self.rw_pos {
            return Ok(pos);
        }
        // tell = 位置查询，不走 seek（seek 清 EOF 位——oracle io-31.5
        // 钉形：gets 消费到 EOF → tell → eof 仍 1；tell 不落 seek 面）。
        let was_eof = self.at_eof;
        let pos = self.seek(io::SeekFrom::Current(0))?;
        self.at_eof = was_eof;
        Ok(pos)
    }
    /// 原始字节回推（eofchar 不消费语义）：BufReader 的 relative seek
    /// 从**逻辑位**回卷并弃预读缓冲；ReadWrite 同步 rw_pos。
    fn unread_bytes(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        let n = data.len() as i64;
        let was_eof = self.at_eof;
        let _ = self.seek(io::SeekFrom::Current(-n));
        self.at_eof = was_eof;
    }
    fn eof(&self) -> bool {
        self.at_eof
    }
    fn out_buffer_mut(&mut self) -> Option<&mut Vec<u8>> {
        Some(&mut self.out_buf)
    }
    /// X13/chan-16.13：pending input = 输入缓冲余量（BufReader 预读
    /// 残余——oracle 16.8 钉形 = 8）；pending output = out_buf 长
    ///（16.13 钉形 = 513/0）。
    fn pending_input(&self) -> usize {
        match &self.mode {
            FileMode::Read(r) => r.buffer().len(),
            FileMode::ReadWrite(r) => r.buffer().len(),
            FileMode::Write(_) => 0,
        }
    }
    fn pending_output(&self) -> usize {
        self.out_buf.len()
    }
    fn set_at_eof(&mut self) {
        self.at_eof = true;
    }
    fn clear_at_eof(&mut self) {
        self.at_eof = false;
    }
    /// 块读快路径面：BufReader 自身的缓冲即预读块（fill_buf/consume
    /// 不脱同步——tell/seek/r+ 写回卷的位置语义仍由 BufReader 记账）。
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        let r = match &mut self.mode {
            FileMode::Read(r) => r,
            FileMode::ReadWrite(r) => r,
            FileMode::Write(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "channel wasn't opened for reading",
                ))
            }
        };
        let buf = r.fill_buf()?;
        if buf.is_empty() {
            self.at_eof = true;
        }
        Ok(buf)
    }
    fn buf_consume(&mut self, n: usize) {
        if n == 0 {
            return;
        }
        match &mut self.mode {
            FileMode::Read(r) => BufRead::consume(r, n),
            // ReadWrite 的共享逻辑位随消费推进（与 read_bytes 记账同点）。
            FileMode::ReadWrite(r) => {
                BufRead::consume(r, n);
                if let Some(pos) = self.rw_pos.as_mut() {
                    *pos += n as u64;
                }
            }
            FileMode::Write(_) => {}
        }
    }
    fn close(mut self: Box<Self>) -> io::Result<()> {
        // X13/chan-16.13：close 前排空 pending output（oracle 全缓冲
        // 语义——未 flush 的内容必须落盘）。
        let _ = self.drain_out_buffer();
        match &mut self.mode {
            FileMode::Read(r) => r.get_mut().close(),
            FileMode::Write(f) => f.close(),
            FileMode::ReadWrite(r) => r.get_mut().close(),
        }
    }
    #[cfg(unix)]
    fn dup_for_child(
        &mut self,
        _write: bool,
    ) -> io::Result<Option<Box<dyn crate::host::HostHandle>>> {
        // A duplicate shares the file's position: what the child writes
        // lands where this channel would write it.
        let fd = match &self.mode {
            FileMode::Read(reader) => reader.get_ref().raw_fd(),
            FileMode::Write(file) => file.raw_fd(),
            FileMode::ReadWrite(reader) => reader.get_ref().raw_fd(),
        };
        #[cfg(unix)]
        {
            match fd {
                Some(fd) => dup_handle(fd).map(Some),
                None => Ok(None),
            }
        }
        #[cfg(not(unix))]
        {
            let _ = fd;
            Ok(None)
        }
    }
    fn is_readable(&self) -> bool {
        !matches!(self.mode, FileMode::Write(_))
    }
    fn is_writable(&self) -> bool {
        !matches!(self.mode, FileMode::Read(_))
    }
    fn set_length(&mut self, len: u64) -> io::Result<()> {
        match &mut self.mode {
            FileMode::Write(f) => f.truncate(len),
            FileMode::ReadWrite(r) => r.get_mut().truncate(len),
            FileMode::Read(_) => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "channel wasn't opened for writing",
            )),
        }
    }
    fn channel_type(&self) -> &'static str {
        "file"
    }
    #[cfg(all(feature = "net", unix))]
    fn watch_handles(&self) -> Vec<Box<dyn crate::host::HostHandle>> {
        let fd = match &self.mode {
            FileMode::Read(r) => r.get_ref().raw_fd(),
            FileMode::Write(f) => f.raw_fd(),
            FileMode::ReadWrite(r) => r.get_ref().raw_fd(),
        };
        fd.map(|fd| {
            vec![Box::new(crate::host::BorrowedFdHandle::new(fd))
                as Box<dyn crate::host::HostHandle>]
        })
        .unwrap_or_default()
    }
    #[cfg(all(feature = "net", unix))]
    fn poll_readiness(&mut self, want_read: bool, want_write: bool) -> Option<Readiness> {
        let (fd, has_buf) = match &self.mode {
            FileMode::Read(r) => (r.get_ref().raw_fd()?, !r.buffer().is_empty()),
            FileMode::Write(f) => (f.raw_fd()?, false),
            FileMode::ReadWrite(r) => (r.get_ref().raw_fd()?, !r.buffer().is_empty()),
        };
        let mut events: libc::c_short = 0;
        if want_read && !has_buf {
            events |= libc::POLLIN;
        }
        if want_write {
            events |= libc::POLLOUT;
        }
        let re = if events != 0 {
            let mut pfd = libc::pollfd {
                fd,
                events,
                revents: 0,
            };
            let rc = unsafe { libc::poll(&mut pfd as *mut _, 1, 0) };
            if rc > 0 {
                pfd.revents
            } else {
                0
            }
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
    #[allow(dead_code)]
    pub fn new(mut child: std::process::Child) -> Self {
        let stdout = child.stdout.take();
        let stdin = child.stdin.take();
        PipeChannel {
            child,
            extra_children: Vec::new(),
            stderr_capture: None,
            reader: stdout.map(BufReader::new),
            writer: stdin,
            at_eof: false,
            blocking: true,
            would_block: false,
            out_buf: Vec::new(),
        }
    }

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

    /// close 的子进程收尾（TclClosePipeChannel）：全量 wait + stderr
    /// 捕获读回。错误形：stderr 内容（剥一个尾 \n）→ 内容即消息
    /// （EC NONE）；无 stderr 且任一子退出码非 0 → "child process
    /// exited abnormally"（EC CHILDSTATUS pid code）。
    fn wait_and_collect(&mut self) -> io::Result<()> {
        use crate::interp::commands::exec_cmd::{
            exit_kind, process_record_exit, signal_text, ExitKind,
        };
        let mut status: Option<i32> = None;
        let mut killed: Option<(u32, &'static str, &'static str)> = None;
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
            // tcl::process 表同步（TclClosePipeChannel → DetachPids/
            // ReapDetachedProcs 面的终态观察）。
            process_record_exit(pid0, kind);
        }
        for c in self.extra_children.iter_mut() {
            if let Ok(st) = c.wait() {
                process_record_exit(c.id(), exit_kind(&st));
            }
        }
        // Detach 面（ClosePipeline 的 Tcl_DetachPids）：通道随 close 消亡
        // ——终态已案而 purge 未置的登记（status -wait 先收走了句柄）翻
        // purge 位（autopurge 开即摘）。
        use crate::interp::commands::exec_cmd::process_detach_mark;
        process_detach_mark(pid0);
        for c in self.extra_children.iter() {
            process_detach_mark(c.id());
        }
        // stderr 捕获读回（temp 文件读端——读尽为止）。
        if let Some(f) = self.stderr_capture.as_mut() {
            use std::io::Read as _;
            let mut content = Vec::new();
            let _ = f.read_to_end(&mut content);
            let mut text = String::from_utf8_lossy(&content).into_owned();
            // 剥一个尾 \n（tclPipe.c：同命令输出多余换行的剥除位）。
            if text.ends_with('\n') {
                text.pop();
                if text.ends_with('\r') {
                    text.pop();
                }
            }
            if !text.is_empty() {
                return Err(io::Error::other(PipeCloseError {
                    text,
                    child_status: None,
                    child_kill: None,
                }));
            }
        }
        if let Some((pid, name, msg)) = killed {
            return Err(io::Error::other(PipeCloseError {
                text: format!("child killed: {}", msg),
                child_status: None,
                child_kill: Some((pid, name.to_string(), msg.to_string())),
            }));
        }
        if let Some(code) = status {
            if code != 0 {
                return Err(io::Error::other(PipeCloseError {
                    text: "child process exited abnormally".to_string(),
                    child_status: Some((pid0, code)),
                    child_kill: None,
                }));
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
        if let Some(r) = &mut self.reader {
            let n = r.read(buf)?;
            if n == 0 {
                self.at_eof = true;
            }
            Ok(n)
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "pipe channel not readable",
            ))
        }
    }
    fn read_line(&mut self) -> io::Result<Option<String>> {
        if let Some(r) = &mut self.reader {
            let mut line = String::new();
            let n = r.read_line(&mut line)?;
            if n == 0 {
                self.at_eof = true;
                return Ok(None);
            }
            strip_eol(&mut line);
            Ok(Some(line))
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "pipe channel not readable",
            ))
        }
    }
    fn read_all(&mut self) -> io::Result<String> {
        if let Some(r) = &mut self.reader {
            let mut s = String::new();
            r.read_to_string(&mut s)?;
            self.at_eof = true;
            Ok(s)
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "pipe channel not readable",
            ))
        }
    }
    fn write_bytes(&mut self, data: &[u8]) -> io::Result<usize> {
        if let Some(w) = &mut self.writer {
            w.write(data)
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "pipe channel not writable",
            ))
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        // B 面（io-53.4）：溢出队列尽力续传（EAGAIN 留队不报错——
        // tclsh flush 对 BG_FLUSH_SCHEDULED 通道返回成功面）。
        let mut queued = std::mem::take(&mut self.out_buf);
        if !queued.is_empty() {
            let mut off = 0usize;
            if let Some(w) = &mut self.writer {
                while off < queued.len() {
                    match w.write(&queued[off..]) {
                        Ok(0) => break,
                        Ok(n) => off += n,
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                        Err(e) => {
                            self.out_buf = queued;
                            return Err(e);
                        }
                    }
                }
            }
            if off < queued.len() {
                self.out_buf = queued.split_off(off);
            }
        }
        if let Some(w) = &mut self.writer {
            w.flush()
        } else {
            Ok(())
        }
    }
    fn seek(&mut self, _whence: io::SeekFrom) -> io::Result<u64> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "pipe channel is not seekable",
        ))
    }
    fn tell(&mut self) -> io::Result<u64> {
        self.seek(io::SeekFrom::Current(0))
    }
    fn eof(&self) -> bool {
        self.at_eof
    }
    fn set_at_eof(&mut self) {
        self.at_eof = true;
    }
    fn clear_at_eof(&mut self) {
        self.at_eof = false;
    }
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        let r = self.reader.as_mut().ok_or_else(|| {
            io::Error::new(io::ErrorKind::Unsupported, "pipe channel not readable")
        })?;
        let buf = match r.fill_buf() {
            Ok(buf) => buf,
            // X13/io.test io-6.7（oracle 16.9 同律 2026-12-09）：非阻塞
            // 管道现无数据（fd O_NONBLOCK EAGAIN）= 空表 + would_block
            // 位（gets = -1/blocked，eof 位不落——数据留缓冲）。
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                self.would_block = true;
                return Ok(&[]);
            }
            Err(e) => return Err(e),
        };
        if buf.is_empty() {
            // X13/io-48.3（oracle 律 2026-12-09）：BufReader::fill_buf
            // 的空表 = 底层 read()==0 = **真 EOF**（EAGAIN 走上方
            // Err(WouldBlock) 臂早退）——与阻塞旗无关，EOF 位必须落。
            // 原形非阻塞旗下漏落 EOF → eof 恒假，POLLHUP 面热旋
            // （consume 的 eof 探针永假 → vwait 永等）。
            self.at_eof = true;
        } else {
            // 有数据 = 现实可读——EWOULDBLOCK 位摘除（下轮 fill 的
            // EAGAIN 再落）。
            self.would_block = false;
            // 管道 EOF 非永久面（io-73.3/73.4/73.5 oracle 钉形
            // 2026-12-10）：写端续写后 read()==0 之外再现数据 → EOF 位
            // 撤销（tclIO.c ReadChars 每次入口 ResetFlag CHANNEL_EOF 的
            // 管道对应面；文件 EOF 恒定不受此影响）。
            self.at_eof = false;
        }
        Ok(buf)
    }
    fn input_blocked(&self) -> bool {
        self.would_block
    }
    fn set_input_blocked(&mut self, blocked: bool) {
        self.would_block = blocked;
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
    fn dup_for_child(
        &mut self,
        write: bool,
    ) -> io::Result<Option<Box<dyn crate::host::HostHandle>>> {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            // EBADF is as close as this comes to "no such stream".
            let fd = if write {
                self.writer
                    .as_ref()
                    .ok_or_else(|| io::Error::from_raw_os_error(9))?
                    .as_raw_fd()
            } else {
                self.reader
                    .as_ref()
                    .ok_or_else(|| io::Error::from_raw_os_error(9))?
                    .get_ref()
                    .as_raw_fd()
            };
            dup_handle(fd).map(Some)
        }
        #[cfg(not(unix))]
        {
            let _ = write;
            Ok(None)
        }
    }
    fn is_readable(&self) -> bool {
        self.reader.is_some()
    }
    fn is_writable(&self) -> bool {
        self.writer.is_some()
    }
    fn channel_type(&self) -> &'static str {
        "pipe"
    }
    /// X13/io.test（2026-12-09）：`-blocking 0` 落 fd 层 O_NONBLOCK——
    /// fill_buf 的 EAGAIN → 空表 + would_block 位（gets = -1/blocked，
    /// 数据留缓冲）。旗面（cfg.blocking）之外的 raw read 阻塞面由此关
    /// 断（io-6.7 的第二次 gets 曾阻塞 read_line 恒挂）。
    fn set_sock_blocking(&mut self, enable: bool) -> Option<io::Result<()>> {
        self.blocking = enable;
        #[cfg(all(unix, any(feature = "clock", feature = "net", feature = "exec")))]
        {
            use std::os::unix::io::AsRawFd;
            for fd in [
                self.reader.as_ref().map(|r| r.get_ref().as_raw_fd()),
                self.writer.as_ref().map(|w| w.as_raw_fd()),
            ]
            .into_iter()
            .flatten()
            {
                let flags = unsafe { libc::fcntl(fd, libc::F_GETFL, 0) };
                if flags < 0 {
                    return Some(Err(io::Error::last_os_error()));
                }
                let nf = if enable {
                    flags & !libc::O_NONBLOCK
                } else {
                    flags | libc::O_NONBLOCK
                };
                let rc = unsafe { libc::fcntl(fd, libc::F_SETFL, nf) };
                if rc < 0 {
                    return Some(Err(io::Error::last_os_error()));
                }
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
        use crate::interp::commands::exec_cmd::exit_kind;
        let mut out = Vec::new();
        if let Ok(Some(st)) = self.child.try_wait() {
            out.push((self.child.id(), exit_kind(&st)));
        }
        for c in self.extra_children.iter_mut() {
            if let Ok(Some(st)) = c.try_wait() {
                out.push((c.id(), exit_kind(&st)));
            }
        }
        out
    }
    fn pipe_wait(&mut self) -> Vec<(u32, crate::interp::commands::exec_cmd::ExitKind)> {
        use crate::interp::commands::exec_cmd::exit_kind;
        let mut out = Vec::new();
        if let Ok(st) = self.child.wait() {
            out.push((self.child.id(), exit_kind(&st)));
        }
        for c in self.extra_children.iter_mut() {
            if let Ok(st) = c.wait() {
                out.push((c.id(), exit_kind(&st)));
            }
        }
        out
    }
    /// B 面（io-53.4）：非阻塞写溢出队列面（emit_overflowable /
    /// bg_flush_step 的落点；pending output 计数同步）。
    fn out_buffer_mut(&mut self) -> Option<&mut Vec<u8>> {
        Some(&mut self.out_buf)
    }
    fn pending_output(&self) -> usize {
        self.out_buf.len()
    }
    #[cfg(all(feature = "net", unix))]
    fn watch_handles(&self) -> Vec<Box<dyn crate::host::HostHandle>> {
        use std::os::unix::io::AsRawFd;
        let mut handles: Vec<Box<dyn crate::host::HostHandle>> = Vec::new();
        if let Some(ref r) = self.reader {
            handles.push(Box::new(crate::host::BorrowedFdHandle::new(
                r.get_ref().as_raw_fd(),
            )));
        }
        if let Some(ref w) = self.writer {
            handles.push(Box::new(crate::host::BorrowedFdHandle::new(w.as_raw_fd())));
        }
        handles
    }
    #[cfg(all(feature = "net", unix))]
    fn poll_readiness(&mut self, want_read: bool, want_write: bool) -> Option<Readiness> {
        use std::os::unix::io::AsRawFd;
        let mut readable = false;
        if want_read {
            if let Some(ref r) = self.reader {
                if !r.buffer().is_empty() {
                    readable = true;
                } else {
                    let mut pfd = libc::pollfd {
                        fd: r.get_ref().as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    let rc = unsafe { libc::poll(&mut pfd as *mut _, 1, 0) };
                    if rc > 0 && (pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0)
                    {
                        readable = true;
                    }
                }
            }
        }
        let mut writable = false;
        if want_write {
            if let Some(ref w) = self.writer {
                let mut pfd = libc::pollfd {
                    fd: w.as_raw_fd(),
                    events: libc::POLLOUT,
                    revents: 0,
                };
                let rc = unsafe { libc::poll(&mut pfd as *mut _, 1, 0) };
                if rc > 0 && (pfd.revents & (libc::POLLOUT | libc::POLLHUP | libc::POLLERR) != 0) {
                    writable = true;
                }
            }
        }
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
    fn read_bytes(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut inner = self.buf.lock().unwrap_or_else(|p| p.into_inner());
        let n = inner.read(buf)?;
        Ok(n)
    }
    fn read_line(&mut self) -> io::Result<Option<String>> {
        let mut inner = self.buf.lock().unwrap_or_else(|p| p.into_inner());
        let mut line = String::new();
        let n = inner.read_line(&mut line)?;
        if n == 0 {
            return Ok(None);
        }
        strip_eol(&mut line);
        Ok(Some(line))
    }
    fn read_all(&mut self) -> io::Result<String> {
        let mut inner = self.buf.lock().unwrap_or_else(|p| p.into_inner());
        let mut s = String::new();
        inner.read_to_string(&mut s)?;
        Ok(s)
    }
    fn write_bytes(&mut self, _data: &[u8]) -> io::Result<usize> {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "MemoryInputPipe is read-only",
        ))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn seek(&mut self, whence: io::SeekFrom) -> io::Result<u64> {
        let mut inner = self.buf.lock().unwrap_or_else(|p| p.into_inner());
        inner.seek(whence)
    }
    fn tell(&mut self) -> io::Result<u64> {
        self.seek(io::SeekFrom::Current(0))
    }
    fn eof(&self) -> bool {
        if let Ok(inner) = self.buf.lock() {
            inner.position() >= inner.get_ref().len() as u64
        } else {
            true
        }
    }
    fn close(self: Box<Self>) -> io::Result<()> {
        Ok(())
    }
    fn is_readable(&self) -> bool {
        true
    }
    fn is_writable(&self) -> bool {
        false
    }
    fn channel_type(&self) -> &'static str {
        "memory"
    }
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
        let mut readable = false;
        if want_read {
            let inner = self.shared.buf.lock().unwrap_or_else(|p| p.into_inner());
            readable = inner.len() > self.pos;
        }
        Some(Readiness {
            readable,
            writable: false,
        })
    }
    fn read_bytes(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let inner = self.shared.buf.lock().unwrap_or_else(|p| p.into_inner());
        let avail = inner.len().saturating_sub(self.pos);
        if avail == 0 {
            // Nothing buffered (or the write end closed): report EOF. The
            // single-threaded interpreter has no way to block for data.
            return Ok(0);
        }
        let n = buf.len().min(avail);
        buf[..n].copy_from_slice(&inner[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
    fn read_line(&mut self) -> io::Result<Option<String>> {
        let mut byte = [0u8; 1];
        let mut line = Vec::new();
        loop {
            let n = self.read_bytes(&mut byte)?;
            if n == 0 {
                break;
            }
            line.push(byte[0]);
            if byte[0] == b'\n' {
                break;
            }
        }
        if line.is_empty() {
            return Ok(None);
        }
        let mut s = String::from_utf8_lossy(&line).into_owned();
        strip_eol(&mut s);
        Ok(Some(s))
    }
    fn read_all(&mut self) -> io::Result<String> {
        let mut out = Vec::new();
        loop {
            let mut byte = [0u8; 1];
            let n = self.read_bytes(&mut byte)?;
            if n == 0 {
                break;
            }
            out.push(byte[0]);
        }
        Ok(String::from_utf8_lossy(&out).into_owned())
    }
    fn write_bytes(&mut self, _data: &[u8]) -> io::Result<usize> {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "pipe read end is not writable",
        ))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn seek(&mut self, _whence: io::SeekFrom) -> io::Result<u64> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "pipe is not seekable",
        ))
    }
    fn tell(&mut self) -> io::Result<u64> {
        Ok(self.pos as u64)
    }
    fn eof(&self) -> bool {
        !self.shared.open.load(std::sync::atomic::Ordering::SeqCst)
            && self.pos >= self.shared.buf.lock().map(|b| b.len()).unwrap_or(0)
    }
    fn close(self: Box<Self>) -> io::Result<()> {
        Ok(())
    }
    fn is_readable(&self) -> bool {
        true
    }
    fn is_writable(&self) -> bool {
        false
    }
    fn channel_type(&self) -> &'static str {
        "pipe"
    }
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
    fn read_bytes(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "pipe write end is not readable",
        ))
    }
    fn read_line(&mut self) -> io::Result<Option<String>> {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "pipe write end is not readable",
        ))
    }
    fn read_all(&mut self) -> io::Result<String> {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "pipe write end is not readable",
        ))
    }
    fn write_bytes(&mut self, data: &[u8]) -> io::Result<usize> {
        let mut inner = self.shared.buf.lock().unwrap_or_else(|p| p.into_inner());
        inner.extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn seek(&mut self, _whence: io::SeekFrom) -> io::Result<u64> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "pipe is not seekable",
        ))
    }
    fn tell(&mut self) -> io::Result<u64> {
        let inner = self.shared.buf.lock().unwrap_or_else(|p| p.into_inner());
        Ok(inner.len() as u64)
    }
    fn eof(&self) -> bool {
        false
    }
    fn close(self: Box<Self>) -> io::Result<()> {
        self.shared
            .open
            .store(false, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
    fn is_readable(&self) -> bool {
        false
    }
    fn is_writable(&self) -> bool {
        true
    }
    fn channel_type(&self) -> &'static str {
        "pipe"
    }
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
    fn read_bytes(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
        Ok(0)
    }
    fn read_line(&mut self) -> io::Result<Option<String>> {
        Ok(None)
    }
    fn read_all(&mut self) -> io::Result<String> {
        Ok(String::new())
    }
    fn write_bytes(&mut self, data: &[u8]) -> io::Result<usize> {
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn seek(&mut self, _whence: io::SeekFrom) -> io::Result<u64> {
        Ok(0)
    }
    fn tell(&mut self) -> io::Result<u64> {
        Ok(0)
    }
    fn eof(&self) -> bool {
        true
    }
    fn close(self: Box<Self>) -> io::Result<()> {
        Ok(())
    }
    fn is_readable(&self) -> bool {
        self.readable
    }
    fn is_writable(&self) -> bool {
        self.writable
    }
    fn channel_type(&self) -> &'static str {
        "reflected"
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
    fn read_bytes(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "MemoryOutputPipe is write-only",
        ))
    }
    fn read_line(&mut self) -> io::Result<Option<String>> {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "MemoryOutputPipe is write-only",
        ))
    }
    fn read_all(&mut self) -> io::Result<String> {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "MemoryOutputPipe is write-only",
        ))
    }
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
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn seek(&mut self, _whence: io::SeekFrom) -> io::Result<u64> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "MemoryOutputPipe is not seekable",
        ))
    }
    fn tell(&mut self) -> io::Result<u64> {
        let inner = self.buf.lock().unwrap_or_else(|p| p.into_inner());
        Ok(inner.len() as u64)
    }
    fn eof(&self) -> bool {
        false
    }
    fn close(self: Box<Self>) -> io::Result<()> {
        Ok(())
    }
    fn is_readable(&self) -> bool {
        false
    }
    fn is_writable(&self) -> bool {
        true
    }
    fn channel_type(&self) -> &'static str {
        "memory"
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  SinkChannel — /dev/null
// ═══════════════════════════════════════════════════════════════════════

/// A write-only channel that discards all data (like `/dev/null`).
/// Inspired by Wasmtime's `SinkOutputStream`.
#[derive(Clone, Copy)]
pub struct SinkChannel;

impl Channel for SinkChannel {
    fn read_bytes(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "SinkChannel is write-only",
        ))
    }
    fn read_line(&mut self) -> io::Result<Option<String>> {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "SinkChannel is write-only",
        ))
    }
    fn read_all(&mut self) -> io::Result<String> {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "SinkChannel is write-only",
        ))
    }
    fn write_bytes(&mut self, data: &[u8]) -> io::Result<usize> {
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn seek(&mut self, _whence: io::SeekFrom) -> io::Result<u64> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "SinkChannel is not seekable",
        ))
    }
    fn tell(&mut self) -> io::Result<u64> {
        Ok(0)
    }
    fn eof(&self) -> bool {
        false
    }
    fn close(self: Box<Self>) -> io::Result<()> {
        Ok(())
    }
    fn is_readable(&self) -> bool {
        false
    }
    fn is_writable(&self) -> bool {
        true
    }
    fn channel_type(&self) -> &'static str {
        "null"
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
        assert_eq!(
            shared.lock().unwrap_or_else(|p| p.into_inner()).as_slice(),
            b"test"
        );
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
        assert_eq!(
            capture.lock().unwrap_or_else(|p| p.into_inner()).as_slice(),
            b""
        );
        drain_out_stage(&mut *ch, &mut cfg).unwrap();
        assert_eq!(
            capture.lock().unwrap_or_else(|p| p.into_inner()).as_slice(),
            b"captured!\n"
        );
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
/// 经解释器注入的 HostFs/VFS 打开文件通道：Tcl access 串解析留在通道层，
/// 宿主 VFS 只收结构化 flags 并返回裸 `VfsFile`；通道缓冲/编码/翻译由
/// [`FileChannel`] 包装。
pub(crate) fn open_file_channel_vfs(
    host: &dyn crate::host::HostFs,
    path: &str,
    mode: &str,
    permissions: u32,
) -> io::Result<(Box<dyn Channel>, bool)> {
    let acc = parse_open_access(mode)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, OpenAccessError(e)))?;
    let spec = acc.to_vfs_spec();
    let file = host.open(path, mode, &spec, permissions)?;
    let channel = file_channel_from_vfs(file, acc.read, acc.write, acc.seek_to_end);
    Ok((channel, acc.binary))
}

/// Wrap a raw VFS handle in the interpreter's Tcl file channel stack
/// (buffering, encoding, EOL translation, seek/tell semantics).
pub(crate) fn file_channel_from_vfs(
    file: Box<dyn crate::host::VfsFile>,
    read: bool,
    write: bool,
    seek_to_end: bool,
) -> Box<dyn Channel> {
    match (read, write) {
        (true, true) => {
            if seek_to_end {
                let mut file = file;
                let end = file.seek(io::SeekFrom::End(0)).unwrap_or(0);
                Box::new(FileChannel::new_readwrite_at(file, end))
            } else {
                Box::new(FileChannel::new_readwrite(file))
            }
        }
        (true, false) => Box::new(FileChannel::new_read(file)),
        (false, true) => Box::new(FileChannel::new_write(file)),
        _ => Box::new(FileChannel::new_readwrite(file)),
    }
}

/// Backwards-compatible constructor over the default native VFS.
#[allow(dead_code)]
pub(crate) fn open_file_channel(
    path: &str,
    mode: &str,
    permissions: u32,
) -> io::Result<(Box<dyn Channel>, bool)> {
    let host = crate::host::NativeFs::new();
    open_file_channel_vfs(&host, path, mode, permissions)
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
