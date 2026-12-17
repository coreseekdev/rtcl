//! 宿主（OS）服务 trait 层。
//!
//! 解释器核心不直接触碰具体平台：文件系统、控制台、环境变量、时钟、
//! 进程执行等 OS 能力被建模为一组细粒度 trait，由宿主组合提供——
//!
//! - **std 原生构建**：`NativeConsole` 等默认实现直连 `std::io`/OS。
//! - **wasm（浏览器）**：没有真实 OS，宿主经 `Interp::set_console` 等
//!   注入口把 JS 实现挂进来（见 rtcl-wasm 的 `JsConsole`）——浏览器里
//!   缺失的 OS 服务由 JS 承担。
//!
//! 迁移路线：`io` 特性下的通道栈已有自己的 `Channel` trait（这是
//! "组合为 OS 服务"的第一个成员）；`file`、`env`、`clock`、`exec` 等
//! 特性目前仍直接调用 `std::*`，后续逐个收敛到本层的 `HostFs`、
//! `HostEnv`、`HostClock`、`HostExec` 预留接口上。每个命令族只依赖
//! 它需要的那个 trait，解释器因此可以按 feature 组合出不同大小的
//! "OS 表面"。

/// 控制台服务：`puts` 在无 `io` 特性构建下的 stdout/stderr 落点。
///
/// 原生构建默认使用 [`NativeConsole`]；wasm 宿主用
/// `Interp::set_console` 注入 JS 实现（每个 `puts` 恰好触发一次回调，
/// 含行尾换行）。
pub trait HostConsole: Send {
    /// 写一行到 stdout（`s` 已含 puts 补的换行，除非 -nonewline）。
    ///
    /// 返回 `Err(消息)` 时 `puts` 报 `error writing "stdout": 消息`。
    fn write_stdout(&self, s: &str) -> Result<(), String> {
        let _ = s;
        Ok(())
    }
    /// 写一行到 stderr（语义同 [`HostConsole::write_stdout`]）。
    fn write_stderr(&self, s: &str) -> Result<(), String> {
        let _ = s;
        Ok(())
    }
    /// lazy-string 白名单钩子（§6「puts 到 console」）：写一个可能仍处
    /// 宿主原生形态（`InternalRep::HostStr`）的值——实现若能直接消费宿
    /// 形态（wasm 的 JsConsole 直取 JsString），返回 `Some(结果)`，puts
    /// 跳过物化与来回转码（收益本体）；`None` = 不支持/值非宿主形态，
    /// 调用方回退到物化 + [`HostConsole::write_stdout`]。
    ///
    /// `newline` = 是否补行尾换行（puts 无 -nonewline）；实现负责把换行
    /// 附加到宿主形态上（回调契约不变：每次 puts 恰好一次回调，含行尾）。
    fn write_value_stdout(
        &self,
        v: &crate::value::Value,
        newline: bool,
    ) -> Option<Result<(), String>> {
        let _ = (v, newline);
        None
    }
}

/// std 原生控制台：直连进程的 stdout/stderr，写后即刷。
#[cfg(feature = "std")]
pub struct NativeConsole;

#[cfg(feature = "std")]
impl HostConsole for NativeConsole {
    fn write_stdout(&self, s: &str) -> Result<(), String> {
        use std::io::Write;
        let mut out = std::io::stdout().lock();
        out.write_all(s.as_bytes())
            .and_then(|_| out.flush())
            .map_err(|e| e.to_string())
    }
    fn write_stderr(&self, s: &str) -> Result<(), String> {
        use std::io::Write;
        let mut out = std::io::stderr().lock();
        out.write_all(s.as_bytes())
            .and_then(|_| out.flush())
            .map_err(|e| e.to_string())
    }
}

/// no-std 占位控制台：所有写入静默丢弃（no-std 下 puts 本身是 no-op）。
pub struct NullConsole;

impl HostConsole for NullConsole {}

// ---------------------------------------------------------------------------
// 预留接口：以下 trait 是后续把 file/env/clock/exec 特性从 `std::*` 直调
// 收敛为宿主服务的接缝；尚未接线（命令仍走 `std::*`），API 以实际迁移
// 时为准。
// ---------------------------------------------------------------------------

/// 文件系统服务：`file`、`open`/`close`/`read`/`gets`/`source`/`glob`
/// 等 fs 侧能力的宿主接缝。浏览器（wasm）下由 JS 提供（例如挂载的
/// 虚拟 FS、OPFS 或 localStorage 后端）。

/// 环境变量服务：`$env` 数组与 `info exists env(...)` 的宿主接缝。
pub trait HostEnv: Send {}

/// 时钟服务：`after`/`vwait` 计时与 `time`/`timerate` 测量的宿主接缝。
///
/// 原生构建默认使用 [`NativeClock`]；wasm 宿主经 `Interp::set_clock`
/// 注入 JS 实现（`Date.now`）。浏览器无法同步睡眠：wasm 宿主的
/// [`HostClock::sleep_ms`] 返回 `Err`，`after ms`（无脚本的同步睡眠）
/// 与 `vwait` 的阻塞等待分支因此报 Tcl 错误——浏览器脚本必须用
/// `after ms script` 的事件驱动形式（见 docs/UI-DSL.md §4）。
pub trait HostClock: Send {
    /// 单调毫秒（允许亚毫秒精度），起点宿主自定义、仅要求自洽。
    fn now_ms(&self) -> f64;
    /// 同步睡眠。浏览器宿主返回 `Err`（Worker 内阻塞会饿死事件投递）。
    fn sleep_ms(&self, ms: u64) -> Result<(), String>;
}

/// std 原生时钟：`Instant` 计时 + `thread::sleep`。
#[cfg(feature = "std")]
pub struct NativeClock;

#[cfg(feature = "std")]
impl HostClock for NativeClock {
    fn now_ms(&self) -> f64 {
        static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        EPOCH
            .get_or_init(std::time::Instant::now)
            .elapsed()
            .as_secs_f64()
            * 1000.0
    }

    fn sleep_ms(&self, ms: u64) -> Result<(), String> {
        std::thread::sleep(std::time::Duration::from_millis(ms));
        Ok(())
    }
}

/// 进程执行服务：`exec`/`open |cmd` 的宿主接缝（浏览器下不存在，
/// 对应 feature 在 wasm 组合里天然缺席）。
/// ─────────────────────────────────────────────────────────────────────
/// exec / 作业控制契约（feat/host-http 合并，规范见 docs/JOB-CONTROL.md；
/// 2026-10-20 裁决：native 与 web 同一套规范，无抢占式分支）。
/// ─────────────────────────────────────────────────────────────────────

/// POSIX 错误的投影：`EINTR` 由宿主内部重试、**不暴露**；短读/短写正常；
/// `read` 返回 0 即 EOF。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecIoError {
    /// EAGAIN/EWOULDBLOCK（本 trait 的 IO 一律非阻塞）。
    WouldBlock,
    /// EPIPE：读端已关闭（写端视角）；不投递 SIGPIPE。
    BrokenPipe,
    /// 其它（EIO/EBADF…）。
    Other(String),
}

/// 父进程侧的 fd 端点：统一的字节流/文件视图。
///
/// 进程没有 `stdin/stdout/stderr` 专用方法——0/1/2 只是 fd 约定。
/// `HostFd` 同时覆盖管道、文件、内存流；WASI 的 `fd_read/fd_write/fd_close`
/// 直接映射到这一层。
pub trait HostFd: Send + 'static {
    /// 原生宿主用它 downcast 到具体 fd（管道/文件）；抽象层不依赖 OS。
    fn as_any(&self) -> &dyn std::any::Any;
    /// 0 = EOF。方向不符 → `Other`。
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, ExecIoError>;
    fn write(&mut self, buf: &[u8]) -> Result<usize, ExecIoError>;
    /// 关闭父侧端点（子进程见 EOF / 写端 EPIPE）。
    fn close(&mut self) -> Result<(), String>;
    /// 等待可读/可写/超时（避免忙等）。
    fn poll(&mut self, read: bool, write: bool, timeout_ms: u64) -> Result<(), String>;
    /// 复制端点（`2>@1`、多 fd 指向同一管道）。默认不支持。
    fn dup(&self) -> Result<Box<dyn HostFd>, String> {
        Err("fd does not support dup".to_string())
    }
}

/// 文件打开模式（宿主按 p-root/OPFS 解析路径）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FdMode {
    Read,
    Write,
    Append,
}

/// 宿主文件 fd 源：exec 重定向/落盘把路径变成 [`HostFd`] 的兄弟接缝。
///
/// 与数据面的 [`HostFs`]（`open` 返回通道层 `Channel`）是**平行的兄弟
/// trait**，不是它的扩展：fd 表要的是统一字节流视图，通道栈另有协议面
/// （编码/行缓冲/EOL 翻译），两层契约不同构、不互相实现。浏览器 wasm
/// 未来由同一个 JS fs 同时提供两种视图（OPFS worker）。
pub trait HostFdFs: Send {
    fn open(&self, path: &str, mode: FdMode) -> Result<Box<dyn HostFd>, String>;
}

/// 一个待执行命令：`argv[0]` 含程序名；PATH 解析由宿主负责。
/// fd 表不在这里描述——`HostExec::spawn` 接收构建好的 fd 视图。
pub struct ExecCommand {
    pub prog: String,
    pub argv: Vec<String>,
}

impl ExecCommand {
    pub fn new(prog: impl Into<String>, argv: Vec<String>) -> Self {
        Self {
            prog: prog.into(),
            argv,
        }
    }
}

/// `/dev/null` 的统一 fd 实现：读 EOF、写丢弃。
pub struct NullFd;

impl HostFd for NullFd {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn read(&mut self, _buf: &mut [u8]) -> Result<usize, ExecIoError> {
        Ok(0)
    }
    fn write(&mut self, buf: &[u8]) -> Result<usize, ExecIoError> {
        Ok(buf.len())
    }
    fn close(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn poll(&mut self, _read: bool, _write: bool, _timeout_ms: u64) -> Result<(), String> {
        Ok(())
    }
    fn dup(&self) -> Result<Box<dyn HostFd>, String> {
        Ok(Box::new(NullFd))
    }
}

/// 只读内存字节流（heredoc / `<<`）：统一 fd 视图，不是 exec 特例。
pub struct BytesFd {
    data: Vec<u8>,
    off: usize,
}

impl BytesFd {
    pub fn new(data: Vec<u8>) -> Self {
        Self { data, off: 0 }
    }

    /// 原始字节（native runner 用管道把内存流接到子进程 fd）。
    pub fn data(&self) -> &[u8] {
        &self.data
    }
}

impl HostFd for BytesFd {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, ExecIoError> {
        if self.off >= self.data.len() {
            return Ok(0);
        }
        let n = buf.len().min(self.data.len() - self.off);
        buf[..n].copy_from_slice(&self.data[self.off..self.off + n]);
        self.off += n;
        Ok(n)
    }
    fn write(&mut self, _buf: &[u8]) -> Result<usize, ExecIoError> {
        Err(ExecIoError::Other("read-only fd".into()))
    }
    fn close(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn poll(&mut self, _read: bool, _write: bool, _timeout_ms: u64) -> Result<(), String> {
        Ok(())
    }
    fn dup(&self) -> Result<Box<dyn HostFd>, String> {
        Ok(Box::new(BytesFd {
            data: self.data.clone(),
            off: self.off,
        }))
    }
}

/// 一次性聚合结果（[`exec_collect`] 的返回）。
#[derive(Debug, Clone)]
pub struct ExecOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub code: i32,
}

/// 作业句柄：不透明、在句柄生命周期内稳定。
///
/// native 通常是 runner 子进程 PID，web 是合成 ID；调用方**不得**假设 OS
/// PID/信号语义（见 `docs/JOB-CONTROL.md`）。
pub type JobId = u64;

/// 作业生命周期状态（native 与 web 同一套，无抢占式分支）。
///
/// 规范（2026-10-20）：
/// - `stop` 幂等：`Running → StopRequested`；guest 在下一个 checkpoint 才进入
///   `Stopped`。没有 checkpoint 的纯计算会一直停在 `StopRequested`。
/// - `resume` 幂等：`StopRequested/Stopped → Running`；终态上为 no-op。
/// - `kill` 幂等：立即进入 `Killed`（硬杀，不保证 guest 清理）。
/// - `Exited` / `Killed` 是终态；`wait` 对 `Killed` 返回 137（128+SIGKILL 约定）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState {
    Running,
    StopRequested,
    Stopped,
    Exited(i32),
    Killed,
}

impl JobState {
    /// 终态：不会再生变化。
    pub fn is_terminal(self) -> bool {
        matches!(self, JobState::Exited(_) | JobState::Killed)
    }

    /// Tcl/`job list` 使用的稳定标签。
    pub fn label(self) -> &'static str {
        match self {
            JobState::Running => "running",
            JobState::StopRequested => "stopping",
            JobState::Stopped => "stopped",
            JobState::Exited(_) => "exited",
            JobState::Killed => "killed",
        }
    }

    /// 终态退出码；非终态为 `None`。`Killed` 固定 137。
    pub fn exit_code(self) -> Option<i32> {
        match self {
            JobState::Exited(code) => Some(code),
            JobState::Killed => Some(137),
            JobState::Running | JobState::StopRequested | JobState::Stopped => None,
        }
    }
}

/// 运行中的作业句柄：生命周期，不含 fd 表。
///
/// 子进程 fd 表在 [`HostExec::spawn`] 时由调用方构建；父进程需要的端点
/// （捕获/写入）由调用方自己保留，不挂在进程句柄上。fd IO 恒为**非阻塞**
/// （`WouldBlock`），是否阻塞由 [`HostFd::poll`] 决定；进程状态由
/// [`HostProcess::poll`] 等待。管道实现应为有界内存（背压），**不落盘**。
///
/// 挂起是**协作式**的：只有 guest 到达宿主 import/checkpoint 时才会从
/// `StopRequested` 进入 `Stopped`。native 不得用 SIGSTOP、web 不得用
/// `Worker.terminate()` 冒充挂起（terminate 只能是 `kill`）。
pub trait HostProcess: Send {
    /// 稳定、不透明的作业句柄。
    fn id(&self) -> JobId;
    /// 非阻塞读取当前状态；终态可重复读取。
    fn state(&mut self) -> Result<JobState, String>;
    /// 请求协作式挂起；立即返回。幂等。
    fn stop(&mut self) -> Result<(), String>;
    /// 取消挂起 / 恢复运行；立即返回。幂等；终态上 no-op。
    fn resume(&mut self) -> Result<(), String>;
    /// 非阻塞：`Some(code)` = 已到终态；`None` = 仍在运行/挂起。
    /// `Killed` 返回 `Some(137)`。
    fn wait(&mut self) -> Result<Option<i32>, String>;
    /// 请求**硬杀**（不等待；随后 fd 写 → `BrokenPipe`，读端排空后 EOF）。
    /// 状态进入 `Killed`。
    fn kill(&mut self) -> Result<(), String>;
    /// 等待**状态变化**（stop/resume/stopped/exited/killed）或超时。
    /// 父侧 fd 的就绪用 [`HostFd::poll`]；两者可组合使用。
    fn poll(&mut self, timeout_ms: u64) -> Result<(), String>;
}

/// 进程执行服务：`spawn` 是必需的；`pipe` 为管道连接提供子进程侧端点。
/// 一次性 `exec` 是解释器侧 helper（[`exec_collect`]），不属于宿主 ABI。
///
/// 返回的 [`HostProcess`] 同时是作业句柄；`stop/resume/state/kill` 的语义见
/// 该 trait 与 `docs/JOB-CONTROL.md`。
///
/// 范围（2026-10-19 裁决）：仅 wasm 命令（WASI p1 命令形态）；native binary
/// 不在本机制内（将来若需要，另设显式能力的 exec 通道）。
pub trait HostExec: Send {
    /// 用**完整的 fd 表**启动命令：下标即子进程 fd 号，`None` = 该 fd 关闭。
    /// 宿主接管这些端点；调用方保留自己需要的另一端（捕获/写入）。
    /// 0/1/2 只是约定；缺失的尾部 fd 视为关闭。
    fn spawn(
        &self,
        cmd: &ExecCommand,
        fds: Vec<Option<Box<dyn HostFd>>>,
        env: &[(String, String)],
    ) -> Result<Box<dyn HostProcess>, String>;

    /// 创建一对端点 `(read, write)`；一端放进子进程 fd 表，另一端由父进程
    /// 保留（捕获/写入），或把两端分别交给管道两端的 job。
    fn pipe(&self) -> Result<(Box<dyn HostFd>, Box<dyn HostFd>), String> {
        Err("host does not support exec pipes".to_string())
    }
}

/// 作业表里的一条公开信息（`job list` 用）。
#[derive(Debug, Clone)]
pub struct JobInfo {
    pub id: JobId,
    pub command: String,
    pub state: JobState,
}

/// 宿主作业表：`exec &` / `job *` 的落点。
///
/// 一个 entry 是一组 `HostProcess`（pipeline 的所有 stage）；`wait` 非阻塞，
/// Tcl 层需要阻塞时自行轮询。实现负责保留句柄（不能 drop，否则 native
/// 后端会杀掉仍在运行的 job）。
pub trait HostJobs: Send {
    fn add(&self, handles: Vec<Box<dyn HostProcess>>, command: String) -> JobId;
    fn list(&self) -> Vec<JobInfo>;
    fn stop(&self, id: JobId) -> Result<(), String>;
    fn resume(&self, id: JobId) -> Result<(), String>;
    fn kill(&self, id: JobId) -> Result<(), String>;
    /// 非阻塞：all stages terminal → `Some(code)`，否则 `None`。
    fn wait(&self, id: JobId) -> Result<Option<i32>, String>;
}

/// 阻塞聚合 helper：构建 fd 0/1/2（stdin 用内存流或 NullFd，stdout/stderr
/// 用两条管道），收齐输出与退出码；超时 → kill 并报错。非零退出**不是**
/// `Err`（由 Tcl 层决定是否按 `CHILDSTATUS` 抛错）。
#[cfg(feature = "std")]
pub fn exec_collect(
    host: &dyn HostExec,
    cmd: ExecCommand,
    stdin: &[u8],
    env: &[(String, String)],
    timeout_ms: u64,
) -> Result<ExecOutput, String> {
    let (stdin_r, mut stdin_w): (Box<dyn HostFd>, Option<Box<dyn HostFd>>) = if stdin.is_empty() {
        (Box::new(NullFd), None)
    } else {
        let (r, w) = host.pipe()?;
        (r, Some(w))
    };
    let (mut out_r, out_w) = host.pipe()?;
    let (mut err_r, err_w) = host.pipe()?;
    let fds = vec![Some(stdin_r), Some(out_w), Some(err_w)];
    let mut p = host.spawn(&cmd, fds, env)?;

    let start = std::time::Instant::now();
    let mut in_off = 0usize;
    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut out_eof = false;
    let mut err_eof = false;
    let mut buf = [0u8; 64 * 1024];

    loop {
        if let Some(w) = stdin_w.as_mut() {
            while in_off < stdin.len() {
                match w.write(&stdin[in_off..]) {
                    Ok(0) => break,
                    Ok(n) => in_off += n,
                    Err(ExecIoError::WouldBlock) => break,
                    Err(ExecIoError::BrokenPipe) => in_off = stdin.len(),
                    Err(ExecIoError::Other(e)) => return Err(format!("stdin: {e}")),
                }
            }
            if in_off >= stdin.len() {
                w.close()?;
                stdin_w = None;
            }
        }
        if !out_eof {
            out_eof = read_available(out_r.as_mut(), &mut out, &mut buf)?;
        }
        if !err_eof {
            err_eof = read_available(err_r.as_mut(), &mut err, &mut buf)?;
        }
        if let Some(code) = p.wait()? {
            // 退出后把管道剩余字节排空（忽略关闭/方向错误）。
            let _ = read_available(out_r.as_mut(), &mut out, &mut buf);
            let _ = read_available(err_r.as_mut(), &mut err, &mut buf);
            return Ok(ExecOutput {
                stdout: out,
                stderr: err,
                code,
            });
        }
        if timeout_ms > 0 && start.elapsed().as_millis() as u64 >= timeout_ms {
            let _ = p.kill();
            return Err(format!("exec: timeout after {timeout_ms}ms"));
        }
        // fd 就绪 / 状态变化；10ms 粒度足够且不忙等。
        if let Some(w) = stdin_w.as_mut() {
            w.poll(false, true, 0)?;
        }
        if !out_eof {
            out_r.poll(true, false, 0)?;
        }
        if !err_eof {
            err_r.poll(true, false, 0)?;
        }
        p.poll(10)?;
    }
}

/// 读一个父侧 fd 直到 `WouldBlock`；返回是否 EOF。
#[cfg(feature = "std")]
fn read_available(f: &mut dyn HostFd, out: &mut Vec<u8>, buf: &mut [u8]) -> Result<bool, String> {
    loop {
        match f.read(buf) {
            Ok(0) => return Ok(true),
            Ok(n) => out.extend_from_slice(&buf[..n]),
            Err(ExecIoError::WouldBlock) => return Ok(false),
            Err(ExecIoError::BrokenPipe) => return Ok(true),
            Err(ExecIoError::Other(e)) => return Err(format!("exec fd: {e}")),
        }
    }
}

/// 文件系统数据面服务：`file`/`open`/`source`/`glob`/`cd`/`pwd` 的
/// std::fs 直连点路由到本 trait（§10quinter 定调：通道协议面留原生，
/// 数据面走宿主服务）。stat 的 unix 深水键（dev/ino/uid/…）、readlink、
/// settimes 不在数据面，留原生实现。
///
/// 原生构建默认 [`NativeFs`]（std::fs 直连，行为与路由前逐字一致）；
/// wasm 宿主经 `Interp::set_host_fs` 注入 JS 实现（浏览器内存 fs /
/// OPFS worker），浏览器里 open/gets/puts/file 由此真正可用。
/// `file stat` 的 13 键全形（tclsh TclStatObj 形状）。NativeFs 从
/// std::fs 逐字填充（unix 扩展键取 MetadataExt）；宿主实现（内存 fs /
/// OPFS）合成自洽值或如实报错——值只需内部一致，tclsh 对一切文件系统
/// 同样如此。
#[derive(Clone, Debug, Default)]
pub struct FsStat {
    pub size: i64,
    pub atime: i64,
    pub mtime: i64,
    pub ctime: i64,
    pub dev: i64,
    pub ino: i64,
    pub nlink: i64,
    pub uid: i64,
    pub gid: i64,
    pub mode: i64,
    pub blksize: i64,
    pub blocks: i64,
    pub is_dir: bool,
    pub is_file: bool,
    /// symlink（lstat 语义）。
    pub is_link: bool,
    pub readable: bool,
    pub writable: bool,
    pub executable: bool,
    pub owned: bool,
}

/// SQLite-VFS 风格的文件打开描述（解析自 Tcl access 串）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VfsOpenSpec {
    pub read: bool,
    pub write: bool,
    pub append: bool,
    pub seek_to_end: bool,
    pub create: bool,
    pub truncate: bool,
    pub exclusive: bool,
    pub binary: bool,
}

/// 裸字节文件句柄（SQLite `sqlite3_file` 的 Rust 对应物）。
///
/// VFS 只暴露字节流/定位/截断/关闭能力；Tcl 通道的缓冲、编码、EOL
/// 翻译、zlib 变换全部在解释器内部 `channel` 子系统完成。
pub trait VfsFile: Send {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize>;
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize>;
    fn flush(&mut self) -> std::io::Result<()>;
    fn seek(&mut self, whence: std::io::SeekFrom) -> std::io::Result<u64>;
    fn tell(&mut self) -> std::io::Result<u64>;
    fn truncate(&mut self, len: u64) -> std::io::Result<()>;
    fn size(&self) -> std::io::Result<u64>;
    fn sync(&mut self) -> std::io::Result<()> {
        self.flush()
    }
    fn close(&mut self) -> std::io::Result<()> {
        self.flush()
    }
    #[cfg(unix)]
    fn raw_fd(&self) -> Option<std::os::fd::RawFd> {
        None
    }
}

/// 抽象句柄就绪状态（宿主无关的 poll 结果；替代裸 fd 语义）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HandleReadiness {
    pub readable: bool,
    pub writable: bool,
}

/// 可轮询/可复制的 I/O 句柄抽象（file/socket/pipe 的统一 handler）。
///
/// Channel 层只暴露 `Box<dyn HostHandle>`，不再把 unix `OwnedFd`/`RawFd`
/// 作为接口契约；native 实现可继续用 fd 作为内部实现细节，wasm/JS 宿主
/// 可实现为事件源句柄。`raw_fd` 是显式能力探测（仅 native 事件环/子进程
/// 后端在必要时 downcast/探测），不是接口必需的实现形态。
pub trait HostHandle: Send {
    fn as_any(&self) -> &dyn std::any::Any;
    /// Duplicate the handle as a new independently-owned handle.
    fn duplicate(&self) -> std::io::Result<Box<dyn HostHandle>>;
    /// Poll readiness (host event loop abstraction; timeout_ms 0 = non-blocking).
    fn poll_ready(
        &self,
        want_read: bool,
        want_write: bool,
        timeout_ms: u64,
    ) -> std::io::Result<HandleReadiness>;
    #[cfg(unix)]
    fn raw_fd(&self) -> Option<std::os::fd::RawFd> {
        None
    }
    /// Owned OS descriptor for native child-process handoff (optional capability).
    #[cfg(unix)]
    fn duplicate_owned_fd(&self) -> std::io::Result<std::os::fd::OwnedFd> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "handle cannot be handed to a child process",
        ))
    }
}

/// Borrowed native fd handle for watch/poll lists (does not own the fd).
#[cfg(unix)]
pub struct BorrowedFdHandle {
    fd: std::os::fd::RawFd,
}

#[cfg(unix)]
impl BorrowedFdHandle {
    pub fn new(fd: std::os::fd::RawFd) -> Self {
        Self { fd }
    }
}

#[cfg(unix)]
impl HostHandle for BorrowedFdHandle {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn duplicate(&self) -> std::io::Result<Box<dyn HostHandle>> {
        use std::os::fd::BorrowedFd;
        let owned = unsafe { BorrowedFd::borrow_raw(self.fd) }.try_clone_to_owned()?;
        Ok(Box::new(OwnedFdHandle { fd: owned }))
    }
    fn poll_ready(
        &self,
        want_read: bool,
        want_write: bool,
        timeout_ms: u64,
    ) -> std::io::Result<HandleReadiness> {
        poll_fd_ready(self.fd, want_read, want_write, timeout_ms)
    }
    fn raw_fd(&self) -> Option<std::os::fd::RawFd> {
        Some(self.fd)
    }
}

/// Owned native fd handle (child-handoff / pollable handle).
#[cfg(unix)]
pub struct OwnedFdHandle {
    fd: std::os::fd::OwnedFd,
}

#[cfg(unix)]
impl OwnedFdHandle {
    pub fn new(fd: std::os::fd::OwnedFd) -> Self {
        Self { fd }
    }
}

#[cfg(unix)]
impl HostHandle for OwnedFdHandle {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn duplicate(&self) -> std::io::Result<Box<dyn HostHandle>> {
        use std::os::fd::AsFd;
        let owned = self.fd.as_fd().try_clone_to_owned()?;
        Ok(Box::new(OwnedFdHandle { fd: owned }))
    }
    fn poll_ready(
        &self,
        want_read: bool,
        want_write: bool,
        timeout_ms: u64,
    ) -> std::io::Result<HandleReadiness> {
        use std::os::fd::AsRawFd;
        poll_fd_ready(self.fd.as_raw_fd(), want_read, want_write, timeout_ms)
    }
    fn raw_fd(&self) -> Option<std::os::fd::RawFd> {
        use std::os::fd::AsRawFd;
        Some(self.fd.as_raw_fd())
    }
    fn duplicate_owned_fd(&self) -> std::io::Result<std::os::fd::OwnedFd> {
        use std::os::fd::AsFd;
        self.fd.as_fd().try_clone_to_owned()
    }
}
#[cfg(unix)]
fn poll_fd_ready(
    fd: std::os::fd::RawFd,
    want_read: bool,
    want_write: bool,
    timeout_ms: u64,
) -> std::io::Result<HandleReadiness> {
    let mut events = 0;
    if want_read {
        events |= libc::POLLIN;
    }
    if want_write {
        events |= libc::POLLOUT;
    }
    if events == 0 {
        return Ok(HandleReadiness::default());
    }
    let mut pfd = libc::pollfd {
        fd,
        events,
        revents: 0,
    };
    let timeout = timeout_ms.min(i32::MAX as u64) as i32;
    let rc = unsafe { libc::poll(&mut pfd as *mut _, 1, timeout) };
    if rc < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(HandleReadiness {
        readable: pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0,
        writable: pfd.revents & (libc::POLLOUT | libc::POLLERR | libc::POLLHUP) != 0,
    })
}

/// 文件系统 VFS 服务：`file`/`open`/`source`/`glob`/`cd`/`pwd` 等全部
/// 经本接口。VFS 实例在解释器启动时由宿主给出（`HostServices`），
/// native 与 wasm 共用同一契约；子解释器共享同一实例。所有方法接收
/// `&self`（cwd 等会话状态由实现内部可变性维护），便于按 `Rc` 共享。
///
/// `open` 返回 [`VfsFile`] 裸句柄，不再返回 Tcl `Channel`；卷/挂载
/// 或虚拟文件系统（zipfs）可在实现侧按路径前缀派发。
pub trait HostFs: Send {
    /// 打开文件句柄；`mode` 为 Tcl access 串原形，`spec` 为其解析结果
    /// （native VFS 按 spec 走 OpenOptions；JS VFS 可继续消费 mode 文本）。
    fn open(
        &self,
        path: &str,
        mode: &str,
        spec: &VfsOpenSpec,
        permissions: u32,
    ) -> std::io::Result<Box<dyn VfsFile>>;
    fn exists(&self, path: &str) -> bool;
    fn is_file(&self, path: &str) -> bool;
    fn is_dir(&self, path: &str) -> bool;
    fn size(&self, path: &str) -> std::io::Result<u64>;
    fn mtime(&self, path: &str) -> std::io::Result<i64>;
    fn atime(&self, path: &str) -> std::io::Result<i64>;
    fn readable(&self, path: &str) -> bool;
    fn writable(&self, path: &str) -> bool;
    fn executable(&self, path: &str) -> bool;
    fn mkdir(&self, path: &str, all: bool) -> std::io::Result<()>;
    fn delete(&self, path: &str) -> std::io::Result<()>;
    fn rename(&self, src: &str, dst: &str) -> std::io::Result<()>;
    fn copy(&self, src: &str, dst: &str) -> std::io::Result<()>;
    /// 目录列举（不含 `.`/`..`；glob 与 readdir 共用）。
    fn list_dir(&self, path: &str) -> std::io::Result<Vec<String>>;
    fn pwd(&self) -> String;
    fn cd(&self, path: &str) -> std::io::Result<()>;
    /// `source`/`file tempfile` 的整文件读取与临时路径。
    fn read_file(&self, path: &str) -> std::io::Result<String>;
    /// `source -encoding` 的字节读取面（解码前置）。默认经文本面
    /// （lossy UTF-8——宿主未覆写时 `-encoding` 退化为字节直转）；
    /// 原生实现覆写为真字节读。
    fn read_file_bytes(&self, path: &str) -> std::io::Result<Vec<u8>> {
        self.read_file(path).map(String::into_bytes)
    }
    fn tempfile(&self, prefix: &str) -> std::io::Result<String>;
    /// `file stat`/`lstat` 全形（follow=false 为 lstat 语义）。
    /// NotFound 错误 = 不存在。
    fn stat_full(&self, path: &str, follow: bool) -> std::io::Result<FsStat>;
    /// `file mtime name time` / `file atime name time`（None = 不变）。
    fn set_times(&self, path: &str, atime: Option<i64>, mtime: Option<i64>) -> std::io::Result<()>;
    /// `file readlink`。
    fn read_link(&self, path: &str) -> std::io::Result<String>;
    /// Create a symbolic link (`link` -> `target`).
    fn symlink(&self, target: &str, link: &str) -> std::io::Result<()> {
        let _ = (target, link);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "symbolic links are not supported",
        ))
    }
    /// Create a hard link.
    fn hard_link(&self, target: &str, link: &str) -> std::io::Result<()> {
        let _ = (target, link);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "hard links are not supported",
        ))
    }
    /// Create a FIFO special file (native only; default unsupported).
    fn make_fifo(&self, path: &str, mode: u32) -> std::io::Result<()> {
        let _ = (path, mode);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "fifos are not supported",
        ))
    }
    /// chmod (mode uses POSIX permission bits).
    fn chmod(&self, path: &str, mode: u32) -> std::io::Result<()> {
        let _ = (path, mode);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "chmod is not supported",
        ))
    }
    /// chown (uid/gid None = unchanged).
    fn chown(&self, path: &str, uid: Option<u32>, gid: Option<u32>) -> std::io::Result<()> {
        let _ = (path, uid, gid);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "chown is not supported",
        ))
    }
    /// Create a directory with an explicit mode (mkdtemp mkdir 0700).
    fn mkdir_mode(&self, path: &str, mode: u32) -> std::io::Result<()> {
        let _ = mode;
        self.mkdir(path, false)
    }
    /// Host temporary directory base.
    fn temp_dir(&self) -> String {
        "/tmp".to_string()
    }
    /// Whole-file write helper through the raw VFS handle.
    fn write_file_bytes(&self, path: &str, data: &[u8]) -> std::io::Result<()> {
        let spec = VfsOpenSpec {
            write: true,
            create: true,
            truncate: true,
            ..Default::default()
        };
        let mut f = self.open(path, "w", &spec, 0o666)?;
        let mut pos = 0usize;
        while pos < data.len() {
            let n = f.write(&data[pos..])?;
            if n == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "failed to write whole buffer",
                ));
            }
            pos += n;
        }
        f.flush()?;
        f.close()
    }
}

/// 原生 std::fs 文件句柄（VfsFile 的默认后端）。
#[cfg(feature = "std")]
struct NativeVfsFile {
    file: std::fs::File,
    size_hint_path: Option<std::path::PathBuf>,
}

#[cfg(feature = "std")]
impl VfsFile for NativeVfsFile {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        std::io::Read::read(&mut self.file, buf)
    }
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        std::io::Write::write(&mut self.file, buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        std::io::Write::flush(&mut self.file)
    }
    fn seek(&mut self, whence: std::io::SeekFrom) -> std::io::Result<u64> {
        std::io::Seek::seek(&mut self.file, whence)
    }
    fn tell(&mut self) -> std::io::Result<u64> {
        std::io::Seek::stream_position(&mut self.file)
    }
    fn truncate(&mut self, len: u64) -> std::io::Result<()> {
        self.file.set_len(len)
    }
    fn size(&self) -> std::io::Result<u64> {
        if let Some(p) = &self.size_hint_path {
            return Ok(std::fs::metadata(p)?.len());
        }
        self.file.metadata().map(|m| m.len())
    }
    fn sync(&mut self) -> std::io::Result<()> {
        self.file.sync_all()
    }
    #[cfg(unix)]
    fn raw_fd(&self) -> Option<std::os::fd::RawFd> {
        use std::os::unix::io::AsRawFd;
        Some(self.file.as_raw_fd())
    }
}

/// std 原生 VFS：std::fs 直接实现同一 SQLite-VFS 契约。
///
/// 会话 cwd 存在实例内（不再依赖进程全局 `std::env::set_current_dir`），
/// 因此独立解释器/world 的 `cd` 互不干扰；创建时继承进程当前目录。
#[cfg(feature = "std")]
pub struct NativeFs {
    cwd: std::cell::RefCell<std::path::PathBuf>,
}

#[cfg(feature = "std")]
impl NativeFs {
    pub fn new() -> Self {
        let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("/"));
        Self {
            cwd: std::cell::RefCell::new(cwd),
        }
    }

    fn resolve(&self, path: &str) -> std::path::PathBuf {
        let p = std::path::Path::new(path);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.cwd.borrow().join(p)
        }
    }
}

#[cfg(feature = "std")]
impl Default for NativeFs {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "std")]
impl HostFs for NativeFs {
    fn open(
        &self,
        path: &str,
        _mode: &str,
        spec: &VfsOpenSpec,
        permissions: u32,
    ) -> std::io::Result<Box<dyn VfsFile>> {
        let p = self.resolve(path);
        #[cfg(not(unix))]
        let _ = permissions;
        let mut opts = std::fs::OpenOptions::new();
        opts.read(spec.read).write(spec.write);
        if spec.append {
            opts.append(true);
        }
        if spec.create {
            opts.create(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut opts, permissions);
        }
        if spec.truncate {
            opts.truncate(true);
        }
        if spec.exclusive && spec.create {
            opts.create_new(true);
        }
        let mut f = opts.open(&p)?;
        if spec.seek_to_end {
            let _ = std::io::Seek::seek(&mut f, std::io::SeekFrom::End(0));
        }
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            // Tcl user-opened channels are inheritable by child processes.
            unsafe {
                libc::fcntl(f.as_raw_fd(), libc::F_SETFD, 0);
            }
        }
        Ok(Box::new(NativeVfsFile {
            file: f,
            size_hint_path: Some(p),
        }))
    }
    fn exists(&self, path: &str) -> bool {
        self.resolve(path).exists()
    }
    fn is_file(&self, path: &str) -> bool {
        self.resolve(path).is_file()
    }
    fn is_dir(&self, path: &str) -> bool {
        self.resolve(path).is_dir()
    }
    fn size(&self, path: &str) -> std::io::Result<u64> {
        Ok(std::fs::metadata(self.resolve(path))?.len())
    }
    fn mtime(&self, path: &str) -> std::io::Result<i64> {
        let t = std::fs::metadata(self.resolve(path))?.modified()?;
        Ok(t.duration_since(std::time::SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64)
    }
    fn atime(&self, path: &str) -> std::io::Result<i64> {
        let t = std::fs::metadata(self.resolve(path))?.accessed()?;
        Ok(t.duration_since(std::time::SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64)
    }
    fn readable(&self, path: &str) -> bool {
        crate::interp::commands::io::fs_access(
            &self.resolve(path).to_string_lossy(),
            crate::interp::commands::io::AccessCheck::Read,
        )
    }
    fn writable(&self, path: &str) -> bool {
        crate::interp::commands::io::fs_access(
            &self.resolve(path).to_string_lossy(),
            crate::interp::commands::io::AccessCheck::Write,
        )
    }
    fn executable(&self, path: &str) -> bool {
        crate::interp::commands::io::fs_access(
            &self.resolve(path).to_string_lossy(),
            crate::interp::commands::io::AccessCheck::Exec,
        )
    }
    fn mkdir(&self, path: &str, all: bool) -> std::io::Result<()> {
        let p = self.resolve(path);
        if all {
            std::fs::create_dir_all(p)
        } else {
            std::fs::create_dir(p)
        }
    }
    fn delete(&self, path: &str) -> std::io::Result<()> {
        let p = self.resolve(path);
        match std::fs::symlink_metadata(&p) {
            Ok(meta) if meta.file_type().is_symlink() => std::fs::remove_file(&p),
            Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(&p),
            _ => std::fs::remove_file(&p),
        }
    }
    fn rename(&self, src: &str, dst: &str) -> std::io::Result<()> {
        std::fs::rename(self.resolve(src), self.resolve(dst))
    }
    fn copy(&self, src: &str, dst: &str) -> std::io::Result<()> {
        std::fs::copy(self.resolve(src), self.resolve(dst)).map(|_| ())
    }
    fn list_dir(&self, path: &str) -> std::io::Result<Vec<String>> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(self.resolve(path))? {
            let entry = entry?;
            if let Some(s) = entry.file_name().to_str() {
                out.push(s.to_string());
            }
        }
        Ok(out)
    }
    fn pwd(&self) -> String {
        self.cwd.borrow().to_string_lossy().to_string()
    }
    fn cd(&self, path: &str) -> std::io::Result<()> {
        let target = self.resolve(path);
        let meta = std::fs::metadata(&target)?;
        if !meta.is_dir() {
            #[cfg(unix)]
            return Err(std::io::Error::from_raw_os_error(libc::ENOTDIR));
            #[cfg(not(unix))]
            return Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "not a directory",
            ));
        }
        let canon = std::fs::canonicalize(&target)?;
        *self.cwd.borrow_mut() = canon;
        Ok(())
    }
    fn read_file(&self, path: &str) -> std::io::Result<String> {
        std::fs::read_to_string(self.resolve(path))
    }
    fn read_file_bytes(&self, path: &str) -> std::io::Result<Vec<u8>> {
        std::fs::read(self.resolve(path))
    }
    fn tempfile(&self, prefix: &str) -> std::io::Result<String> {
        let dir = std::env::temp_dir();
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = dir.join(format!("{}{}", prefix, stamp));
        std::fs::File::create(&path)?;
        Ok(path.to_string_lossy().to_string())
    }
    fn stat_full(&self, path: &str, follow: bool) -> std::io::Result<FsStat> {
        let p = self.resolve(path);
        let meta = if follow {
            std::fs::metadata(&p)?
        } else {
            std::fs::symlink_metadata(&p)?
        };
        let secs = |t: std::io::Result<std::time::SystemTime>| {
            t.ok()
                .and_then(|t| t.duration_since(std::time::SystemTime::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0)
        };
        let ft = meta.file_type();
        let p_str = p.to_string_lossy();
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut s = FsStat {
            size: meta.len() as i64,
            mtime: secs(meta.modified()),
            atime: secs(meta.accessed()),
            is_dir: ft.is_dir(),
            is_file: ft.is_file(),
            is_link: ft.is_symlink(),
            readable: crate::interp::commands::io::fs_access(
                &p_str,
                crate::interp::commands::io::AccessCheck::Read,
            ),
            writable: crate::interp::commands::io::fs_access(
                &p_str,
                crate::interp::commands::io::AccessCheck::Write,
            ),
            executable: crate::interp::commands::io::fs_access(
                &p_str,
                crate::interp::commands::io::AccessCheck::Exec,
            ),
            ..Default::default()
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            s.dev = meta.dev() as i64;
            s.ino = meta.ino() as i64;
            s.nlink = meta.nlink() as i64;
            s.uid = meta.uid() as i64;
            s.gid = meta.gid() as i64;
            s.mode = meta.mode() as i64;
            s.blksize = meta.blksize() as i64;
            s.blocks = meta.blocks() as i64;
            s.ctime = meta.ctime() as i64;
            s.owned = s.uid == unsafe { libc_getuid() };
        }
        Ok(s)
    }
    fn set_times(&self, path: &str, atime: Option<i64>, mtime: Option<i64>) -> std::io::Result<()> {
        let p = self.resolve(path);
        let path = p.to_string_lossy();
        #[cfg(unix)]
        {
            let c = std::ffi::CString::new(path.as_ref())
                .map_err(|_| std::io::Error::from_raw_os_error(22))?;
            let omit = libc::timespec {
                tv_sec: 0,
                tv_nsec: libc::UTIME_OMIT,
            };
            let ts = [
                atime.map_or(omit, |a| libc::timespec {
                    tv_sec: a.max(0) as libc::time_t,
                    tv_nsec: 0,
                }),
                mtime.map_or(omit, |m| libc::timespec {
                    tv_sec: m.max(0) as libc::time_t,
                    tv_nsec: 0,
                }),
            ];
            let rc = unsafe { libc::utimensat(libc::AT_FDCWD, c.as_ptr(), ts.as_ptr(), 0) };
            if rc < 0 {
                return Err(std::io::Error::last_os_error());
            }
            return Ok(());
        }
        #[cfg(not(unix))]
        {
            use std::fs::FileTimes;
            let mut ft = FileTimes::new();
            if let Some(a) = atime {
                ft = ft.set_accessed(
                    std::time::SystemTime::UNIX_EPOCH
                        + std::time::Duration::from_secs(a.max(0) as u64),
                );
            }
            if let Some(m) = mtime {
                ft = ft.set_modified(
                    std::time::SystemTime::UNIX_EPOCH
                        + std::time::Duration::from_secs(m.max(0) as u64),
                );
            }
            std::fs::OpenOptions::new()
                .write(true)
                .open(&*path)
                .and_then(|f| f.set_times(ft))
        }
    }

    fn read_link(&self, path: &str) -> std::io::Result<String> {
        let t = std::fs::read_link(self.resolve(path))?;
        Ok(t.to_string_lossy().to_string())
    }
    fn symlink(&self, target: &str, link: &str) -> std::io::Result<()> {
        let link_path = self.resolve(link);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link_path)
        }
        #[cfg(windows)]
        {
            let target_path = self.resolve(target);
            if target_path.is_dir() {
                std::os::windows::fs::symlink_dir(target, link_path)
            } else {
                std::os::windows::fs::symlink_file(target, link_path)
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (target, link_path);
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "symbolic links are not supported",
            ))
        }
    }
    fn hard_link(&self, target: &str, link: &str) -> std::io::Result<()> {
        std::fs::hard_link(self.resolve(target), self.resolve(link))
    }
    fn make_fifo(&self, path: &str, mode: u32) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            extern "C" {
                fn mkfifo(path: *const std::os::raw::c_char, mode: u32) -> std::os::raw::c_int;
            }
            let p = self.resolve(path);
            let c = std::ffi::CString::new(p.to_string_lossy().as_bytes()).map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid path")
            })?;
            let _ = std::fs::remove_file(&p);
            let rc = unsafe { mkfifo(c.as_ptr(), mode & 0o7777) };
            if rc != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        }
        #[cfg(not(unix))]
        {
            let _ = (path, mode);
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "fifos are not supported",
            ))
        }
    }
    fn chmod(&self, path: &str, mode: u32) -> std::io::Result<()> {
        let p = self.resolve(path);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode))
        }
        #[cfg(not(unix))]
        {
            let _ = (p, mode);
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "chmod is not supported",
            ))
        }
    }
    fn chown(&self, path: &str, uid: Option<u32>, gid: Option<u32>) -> std::io::Result<()> {
        let p = self.resolve(path);
        #[cfg(unix)]
        {
            extern "C" {
                fn chown(
                    path: *const std::os::raw::c_char,
                    uid: u32,
                    gid: u32,
                ) -> std::os::raw::c_int;
            }
            let c = std::ffi::CString::new(p.to_string_lossy().as_bytes()).map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid path")
            })?;
            let rc = unsafe { chown(c.as_ptr(), uid.unwrap_or(u32::MAX), gid.unwrap_or(u32::MAX)) };
            if rc != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        }
        #[cfg(not(unix))]
        {
            let _ = (p, uid, gid);
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "chown is not supported",
            ))
        }
    }
    fn mkdir_mode(&self, path: &str, mode: u32) -> std::io::Result<()> {
        let p = self.resolve(path);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            let mut b = std::fs::DirBuilder::new();
            b.mode(mode);
            b.create(p)
        }
        #[cfg(not(unix))]
        {
            let _ = mode;
            std::fs::create_dir(p)
        }
    }
    fn temp_dir(&self) -> String {
        fn writable_dir(p: &str) -> bool {
            std::fs::metadata(p)
                .map(|md| {
                    md.is_dir() && {
                        #[cfg(unix)]
                        {
                            use std::os::unix::fs::PermissionsExt;
                            md.permissions().mode() & 0o222 != 0
                        }
                        #[cfg(not(unix))]
                        {
                            true
                        }
                    }
                })
                .unwrap_or(false)
        }
        if let Some(d) = std::env::var_os("TMPDIR") {
            let d = d.to_string_lossy().into_owned();
            if !d.is_empty() && writable_dir(&d) {
                return d;
            }
        }
        "/tmp".to_string()
    }
    fn write_file_bytes(&self, path: &str, data: &[u8]) -> std::io::Result<()> {
        std::fs::write(self.resolve(path), data)
    }
}

/// 兼容别名：HostVfs = SQLite-VFS 风格接口 HostFs。
pub use HostFs as HostVfs;

/// getuid without pulling libc into non-unix builds.
#[cfg(unix)]
unsafe fn libc_getuid() -> i64 {
    unsafe { libc_getuid_impl() }
}
#[cfg(unix)]
unsafe fn libc_getuid_impl() -> i64 {
    // std exposes no uid accessor; use libc via the raw syscall shim the
    // crate already links on unix (clock feature pulls libc).
    extern "C" {
        fn getuid() -> u32;
    }
    getuid() as i64
}

// ---------------------------------------------------------------------------
// 网络服务（SQLite-VFS 的网络对应物）：连接/监听句柄由启动时注入的实例提供
// ---------------------------------------------------------------------------

/// 网络连接选项（Tcl `socket` 的客户端面映射）。
#[derive(Debug, Clone, Default)]
pub struct NetConnectOptions {
    pub myaddr: Option<String>,
    pub myport: Option<u16>,
    pub nonblocking: bool,
}

/// 网络监听选项（`socket -server` 面映射）。
#[derive(Debug, Clone, Default)]
pub struct NetListenOptions {
    pub myaddr: Option<String>,
    pub reuseaddr: bool,
    pub nonblocking: bool,
}

/// 一条已建立的字节流连接（TCP/虚拟网络由宿主实现）。
pub trait NetStream: Send {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize>;
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize>;
    fn flush(&mut self) -> std::io::Result<()>;
    fn shutdown(&mut self) -> std::io::Result<()>;
    fn set_nonblocking(&mut self, yes: bool) -> std::io::Result<()>;
    fn peer_addr(&self) -> std::io::Result<String>;
    fn local_addr(&self) -> std::io::Result<String>;
    fn close(&mut self) -> std::io::Result<()>;
}

/// 监听套接字。
pub trait NetListener: Send {
    fn accept(&self) -> std::io::Result<Box<dyn NetStream>>;
    fn set_nonblocking(&self, yes: bool) -> std::io::Result<()>;
    fn local_addr(&self) -> std::io::Result<String>;
    fn close(&mut self) -> std::io::Result<()>;
}

/// 网络服务实例：与 HostFs 一样在解释器启动时给出并由子解释器共享；
/// native/wasm 共用契约。未注入时 [`NullNet`] 明确报不可用。
pub trait HostNet: Send {
    fn connect(
        &self,
        host: &str,
        port: u16,
        opts: &NetConnectOptions,
    ) -> Result<Box<dyn NetStream>, String>;
    fn listen(
        &self,
        host: &str,
        port: u16,
        opts: &NetListenOptions,
    ) -> Result<Box<dyn NetListener>, String>;
}

pub struct NullNet;

impl HostNet for NullNet {
    fn connect(
        &self,
        _host: &str,
        _port: u16,
        _opts: &NetConnectOptions,
    ) -> Result<Box<dyn NetStream>, String> {
        Err("network service is not available in this host".to_string())
    }
    fn listen(
        &self,
        _host: &str,
        _port: u16,
        _opts: &NetListenOptions,
    ) -> Result<Box<dyn NetListener>, String> {
        Err("network service is not available in this host".to_string())
    }
}

/// 原生 std::net 网络后端（阻塞 TCP；选项按宿主能力尽力实现）。
#[cfg(feature = "std")]
pub struct NativeNet;

#[cfg(feature = "std")]
impl HostNet for NativeNet {
    fn connect(
        &self,
        host: &str,
        port: u16,
        opts: &NetConnectOptions,
    ) -> Result<Box<dyn NetStream>, String> {
        let stream = if opts.myaddr.is_some() || opts.myport.is_some() {
            let mut last = None;
            for addr in std::net::ToSocketAddrs::to_socket_addrs(&(host, port))
                .map_err(|e| e.to_string())?
            {
                match std::net::TcpStream::connect_timeout(
                    &addr,
                    std::time::Duration::from_secs(30),
                ) {
                    Ok(s) => {
                        last = Some(Ok(s));
                        break;
                    }
                    Err(e) => last = Some(Err(e)),
                }
            }
            last.transpose()
                .map_err(|e: std::io::Error| e.to_string())?
                .ok_or_else(|| "no address for host".to_string())?
        } else {
            std::net::TcpStream::connect((host, port)).map_err(|e| e.to_string())?
        };
        if opts.nonblocking {
            stream.set_nonblocking(true).map_err(|e| e.to_string())?;
        }
        Ok(Box::new(NativeNetStream { stream }))
    }
    fn listen(
        &self,
        host: &str,
        port: u16,
        opts: &NetListenOptions,
    ) -> Result<Box<dyn NetListener>, String> {
        let bind = if host.is_empty() { "0.0.0.0" } else { host };
        let listener = std::net::TcpListener::bind((bind, port)).map_err(|e| e.to_string())?;
        if opts.nonblocking {
            listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        }
        Ok(Box::new(NativeNetListener { listener }))
    }
}

#[cfg(feature = "std")]
struct NativeNetStream {
    stream: std::net::TcpStream,
}

#[cfg(feature = "std")]
impl NetStream for NativeNetStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        std::io::Read::read(&mut self.stream, buf)
    }
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        std::io::Write::write(&mut self.stream, buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        std::io::Write::flush(&mut self.stream)
    }
    fn shutdown(&mut self) -> std::io::Result<()> {
        self.stream.shutdown(std::net::Shutdown::Both)
    }
    fn set_nonblocking(&mut self, yes: bool) -> std::io::Result<()> {
        self.stream.set_nonblocking(yes)
    }
    fn peer_addr(&self) -> std::io::Result<String> {
        self.stream.peer_addr().map(|a| a.to_string())
    }
    fn local_addr(&self) -> std::io::Result<String> {
        self.stream.local_addr().map(|a| a.to_string())
    }
    fn close(&mut self) -> std::io::Result<()> {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
        Ok(())
    }
}

#[cfg(feature = "std")]
struct NativeNetListener {
    listener: std::net::TcpListener,
}

#[cfg(feature = "std")]
impl NetListener for NativeNetListener {
    fn accept(&self) -> std::io::Result<Box<dyn NetStream>> {
        let (stream, _) = self.listener.accept()?;
        Ok(Box::new(NativeNetStream { stream }))
    }
    fn set_nonblocking(&self, yes: bool) -> std::io::Result<()> {
        self.listener.set_nonblocking(yes)
    }
    fn local_addr(&self) -> std::io::Result<String> {
        self.listener.local_addr().map(|a| a.to_string())
    }
    fn close(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// HTTP 客户端服务（rogo R0 探针，2026-10-18）
// ---------------------------------------------------------------------------

/// HTTP 客户端服务：`http::*` 词表层（`crates/rtcl-core/src/http.tcl`）
/// 在 native 侧的宿主接缝。
///
/// 形态约定：
/// - **阻塞式流**：`request` 返回可逐块读取的响应体；宿主命令在读取循环里
///   以 re-entrant `eval` 驱动 Tcl 回调（`::http::_delta` / `::http::_done`）。
///   Tcl 层面的"异步"始终是回调 + 事件循环——与 wasm（JS fetch +
///   `dispatch_event` 回灌）保持同一事件面，脚本无感。
/// - **无 async/await**：native 实现用 blocking 客户端即可（rtcl-cli 的
///   `net` feature 用 reqwest blocking，tokio 不进入 rtcl 依赖面）。
/// - wasm 构建只携带本 trait（无实现）：JS 桥不经过它，走
///   `__rtcl_http` + `post_event`/`dispatch_event`。
pub trait HostHttp: Send {
    /// 发起请求并返回流式响应；连接/构建失败立即 `Err(消息)`。
    fn request(&self, req: &HttpRequest) -> Result<Box<dyn HttpResponse>, String>;
}

/// 一次 HTTP 请求（最小形状，wire 无关）。
#[derive(Debug, Clone)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    /// 请求头（保序）。
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    /// 总超时（毫秒；0 = 不设）。
    pub timeout_ms: u64,
    /// 是否跟随重定向（默认 true）。
    pub follow_redirects: bool,
}

/// 流式响应：先拿 head（状态/头/final URL），再逐块 [`HttpResponse::read_chunk`]
/// 直到 `Ok(None)`（EOF）。`Err` 即流中止（网络/超时/取消）。
pub trait HttpResponse: Send {
    fn status(&self) -> u16;
    fn final_url(&self) -> String;
    fn header(&self, name: &str) -> Option<String>;
    fn headers(&self) -> Vec<(String, String)>;
    /// 下一块原始字节；`Ok(None)` = 正常结束。
    fn read_chunk(&mut self) -> Result<Option<Vec<u8>>, String>;
}

/// 无网络服务占位（wasm / 未注入宿主）：请求即报错，绝不静默。
pub struct NullHttp;

impl HostHttp for NullHttp {
    fn request(&self, _req: &HttpRequest) -> Result<Box<dyn HttpResponse>, String> {
        Err("http service is not available in this host (native: build rtcl-cli with --features net)".to_string())
    }
}

#[cfg(test)]
mod job_state_tests {
    use super::*;

    #[test]
    fn terminal_and_exit_codes() {
        assert!(!JobState::Running.is_terminal());
        assert!(!JobState::StopRequested.is_terminal());
        assert!(!JobState::Stopped.is_terminal());
        assert!(JobState::Exited(0).is_terminal());
        assert!(JobState::Killed.is_terminal());

        assert_eq!(JobState::Exited(7).exit_code(), Some(7));
        assert_eq!(JobState::Killed.exit_code(), Some(137));
        assert_eq!(JobState::Stopped.exit_code(), None);
    }

    #[test]
    fn stable_labels() {
        assert_eq!(JobState::Running.label(), "running");
        assert_eq!(JobState::StopRequested.label(), "stopping");
        assert_eq!(JobState::Stopped.label(), "stopped");
        assert_eq!(JobState::Exited(3).label(), "exited");
        assert_eq!(JobState::Killed.label(), "killed");
    }

    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct PipeState {
        buf: VecDeque<u8>,
        closed: bool,
    }

    struct PipeEnd {
        state: Arc<Mutex<PipeState>>,
        writer: bool,
    }

    impl HostFd for PipeEnd {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn read(&mut self, buf: &mut [u8]) -> Result<usize, ExecIoError> {
            if self.writer {
                return Err(ExecIoError::Other("write-only fd".into()));
            }
            let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if s.buf.is_empty() {
                return if s.closed {
                    Ok(0)
                } else {
                    Err(ExecIoError::WouldBlock)
                };
            }
            let n = buf.len().min(s.buf.len());
            for slot in &mut buf[..n] {
                *slot = s.buf.pop_front().unwrap();
            }
            Ok(n)
        }
        fn write(&mut self, buf: &[u8]) -> Result<usize, ExecIoError> {
            if !self.writer {
                return Err(ExecIoError::Other("read-only fd".into()));
            }
            let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if s.closed {
                return Err(ExecIoError::BrokenPipe);
            }
            s.buf.extend(buf.iter().copied());
            Ok(buf.len())
        }
        fn close(&mut self) -> Result<(), String> {
            self.state.lock().unwrap_or_else(|p| p.into_inner()).closed = true;
            Ok(())
        }
        fn poll(&mut self, _read: bool, _write: bool, _timeout_ms: u64) -> Result<(), String> {
            Ok(())
        }
        fn dup(&self) -> Result<Box<dyn HostFd>, String> {
            Ok(Box::new(PipeEnd {
                state: self.state.clone(),
                writer: self.writer,
            }))
        }
    }

    fn pipe_pair() -> (PipeEnd, PipeEnd) {
        let state = Arc::new(Mutex::new(PipeState::default()));
        (
            PipeEnd {
                state: state.clone(),
                writer: false,
            },
            PipeEnd {
                state,
                writer: true,
            },
        )
    }

    struct MockProcess {
        state: JobState,
    }

    impl HostProcess for MockProcess {
        fn id(&self) -> JobId {
            7
        }
        fn state(&mut self) -> Result<JobState, String> {
            Ok(self.state)
        }
        fn stop(&mut self) -> Result<(), String> {
            if self.state == JobState::Running {
                self.state = JobState::StopRequested;
            }
            Ok(())
        }
        fn resume(&mut self) -> Result<(), String> {
            if matches!(self.state, JobState::StopRequested | JobState::Stopped) {
                self.state = JobState::Running;
            }
            Ok(())
        }
        fn wait(&mut self) -> Result<Option<i32>, String> {
            Ok(self.state.exit_code())
        }
        fn kill(&mut self) -> Result<(), String> {
            self.state = JobState::Killed;
            Ok(())
        }
        fn poll(&mut self, _timeout_ms: u64) -> Result<(), String> {
            Ok(())
        }
    }

    struct MockHost {
        stdout: Vec<u8>,
        stderr: Vec<u8>,
        code: i32,
    }

    impl HostExec for MockHost {
        fn spawn(
            &self,
            _cmd: &ExecCommand,
            mut fds: Vec<Option<Box<dyn HostFd>>>,
            _env: &[(String, String)],
        ) -> Result<Box<dyn HostProcess>, String> {
            let Some(mut out) = fds.get_mut(1).and_then(Option::take) else {
                return Err("mock requires fd 1".into());
            };
            out.write(&self.stdout).map_err(|e| format!("{e:?}"))?;
            out.close()?;
            let Some(mut err) = fds.get_mut(2).and_then(Option::take) else {
                return Err("mock requires fd 2".into());
            };
            err.write(&self.stderr).map_err(|e| format!("{e:?}"))?;
            err.close()?;
            Ok(Box::new(MockProcess {
                state: JobState::Exited(self.code),
            }))
        }

        fn pipe(&self) -> Result<(Box<dyn HostFd>, Box<dyn HostFd>), String> {
            let (r, w) = pipe_pair();
            Ok((Box::new(r), Box::new(w)))
        }
    }

    #[test]
    fn null_and_bytes_fd_are_unified() {
        let mut b = BytesFd::new(b"abc".to_vec());
        let mut buf = [0u8; 8];
        assert_eq!(b.read(&mut buf).unwrap(), 3);
        assert_eq!(&buf[..3], b"abc");
        assert_eq!(b.read(&mut buf).unwrap(), 0);

        let mut n = NullFd;
        assert_eq!(n.read(&mut buf).unwrap(), 0);
        assert_eq!(n.write(b"discard").unwrap(), 7);
        assert!(n.dup().is_ok());
    }

    #[test]
    fn exec_collect_uses_fd_0_1_2_only() {
        let host = MockHost {
            stdout: b"out\n".to_vec(),
            stderr: b"err\n".to_vec(),
            code: 3,
        };
        let out = exec_collect(&host, ExecCommand::new("mock", vec![]), b"", &[], 1000).unwrap();
        assert_eq!(out.stdout, b"out\n");
        assert_eq!(out.stderr, b"err\n");
        assert_eq!(out.code, 3);
    }
}

#[cfg(test)]
mod vfs_tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct MockState {
        files: BTreeMap<String, Vec<u8>>,
        dirs: BTreeSet<String>,
        cwd: String,
    }

    #[derive(Clone)]
    struct MockVfs {
        state: Arc<Mutex<MockState>>,
    }

    struct MockFile {
        state: Arc<Mutex<MockState>>,
        path: String,
        pos: usize,
        readable: bool,
        writable: bool,
        append: bool,
    }

    impl MockVfs {
        fn new() -> Self {
            let mut st = MockState::default();
            st.dirs.insert("/".to_string());
            st.cwd = "/".to_string();
            Self {
                state: Arc::new(Mutex::new(st)),
            }
        }
        fn norm(st: &MockState, path: &str) -> String {
            let raw = if path.starts_with('/') {
                path.to_string()
            } else if st.cwd == "/" {
                format!("/{}", path)
            } else {
                format!("{}/{}", st.cwd.trim_end_matches('/'), path)
            };
            let mut out: Vec<&str> = Vec::new();
            for c in raw.split('/') {
                match c {
                    "" | "." => {}
                    ".." => {
                        out.pop();
                    }
                    x => out.push(x),
                }
            }
            format!("/{}", out.join("/"))
        }
    }

    impl HostFs for MockVfs {
        fn open(
            &self,
            path: &str,
            _mode: &str,
            spec: &VfsOpenSpec,
            _permissions: u32,
        ) -> std::io::Result<Box<dyn VfsFile>> {
            let mut st = self.state.lock().unwrap();
            let p = Self::norm(&st, path);
            if st.dirs.contains(&p) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Other,
                    "is a directory",
                ));
            }
            if !st.files.contains_key(&p) {
                if spec.exclusive && spec.create {
                    // exclusive + absent: create below
                } else if !spec.create {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::NotFound,
                        "no such file",
                    ));
                }
            } else if spec.exclusive && spec.create {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    "file exists",
                ));
            }
            if spec.create && !st.files.contains_key(&p) {
                st.files.insert(p.clone(), Vec::new());
            }
            if spec.truncate {
                if let Some(v) = st.files.get_mut(&p) {
                    v.clear();
                }
            }
            Ok(Box::new(MockFile {
                state: Arc::clone(&self.state),
                path: p,
                pos: 0,
                readable: spec.read,
                writable: spec.write,
                append: spec.append,
            }))
        }
        fn exists(&self, path: &str) -> bool {
            let st = self.state.lock().unwrap();
            let p = Self::norm(&st, path);
            st.files.contains_key(&p) || st.dirs.contains(&p)
        }
        fn is_file(&self, path: &str) -> bool {
            let st = self.state.lock().unwrap();
            let p = Self::norm(&st, path);
            st.files.contains_key(&p)
        }
        fn is_dir(&self, path: &str) -> bool {
            let st = self.state.lock().unwrap();
            let p = Self::norm(&st, path);
            st.dirs.contains(&p)
        }
        fn size(&self, path: &str) -> std::io::Result<u64> {
            let st = self.state.lock().unwrap();
            let p = Self::norm(&st, path);
            st.files
                .get(&p)
                .map(|v| v.len() as u64)
                .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no such file"))
        }
        fn mtime(&self, _path: &str) -> std::io::Result<i64> {
            Ok(0)
        }
        fn atime(&self, _path: &str) -> std::io::Result<i64> {
            Ok(0)
        }
        fn readable(&self, path: &str) -> bool {
            self.exists(path)
        }
        fn writable(&self, path: &str) -> bool {
            self.exists(path)
        }
        fn executable(&self, _path: &str) -> bool {
            false
        }
        fn mkdir(&self, path: &str, all: bool) -> std::io::Result<()> {
            let mut st = self.state.lock().unwrap();
            let p = Self::norm(&st, path);
            if st.dirs.contains(&p) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    "file exists",
                ));
            }
            if !all {
                let parent = std::path::Path::new(&p)
                    .parent()
                    .map(|x| x.to_string_lossy().to_string())
                    .unwrap_or_else(|| "/".to_string());
                if parent != "/" && !st.dirs.contains(&parent) {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::NotFound,
                        "no such file",
                    ));
                }
            } else {
                let mut cur = String::new();
                for seg in p.split('/').filter(|s| !s.is_empty()) {
                    cur.push('/');
                    cur.push_str(seg);
                    st.dirs.insert(cur.clone());
                }
            }
            st.dirs.insert(p);
            Ok(())
        }
        fn delete(&self, path: &str) -> std::io::Result<()> {
            let mut st = self.state.lock().unwrap();
            let p = Self::norm(&st, path);
            if st.files.remove(&p).is_some() {
                return Ok(());
            }
            if st.dirs.remove(&p) {
                return Ok(());
            }
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "no such file",
            ))
        }
        fn rename(&self, src: &str, dst: &str) -> std::io::Result<()> {
            let mut st = self.state.lock().unwrap();
            let s = Self::norm(&st, src);
            let d = Self::norm(&st, dst);
            let v = st
                .files
                .remove(&s)
                .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no such file"))?;
            st.files.insert(d, v);
            Ok(())
        }
        fn copy(&self, src: &str, dst: &str) -> std::io::Result<()> {
            let mut st = self.state.lock().unwrap();
            let s = Self::norm(&st, src);
            let d = Self::norm(&st, dst);
            let v =
                st.files.get(&s).cloned().ok_or_else(|| {
                    std::io::Error::new(std::io::ErrorKind::NotFound, "no such file")
                })?;
            st.files.insert(d, v);
            Ok(())
        }
        fn list_dir(&self, path: &str) -> std::io::Result<Vec<String>> {
            let st = self.state.lock().unwrap();
            let p = Self::norm(&st, path);
            if !st.dirs.contains(&p) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "no such file",
                ));
            }
            let prefix = if p == "/" {
                "/".to_string()
            } else {
                format!("{}/", p)
            };
            let mut out = Vec::new();
            for k in st.files.keys().chain(st.dirs.iter()) {
                if let Some(rest) = k.strip_prefix(&prefix) {
                    if !rest.is_empty() {
                        let first = rest.split('/').next().unwrap_or(rest);
                        if !out.iter().any(|x| x == first) {
                            out.push(first.to_string());
                        }
                    }
                }
            }
            Ok(out)
        }
        fn pwd(&self) -> String {
            self.state.lock().unwrap().cwd.clone()
        }
        fn cd(&self, path: &str) -> std::io::Result<()> {
            let mut st = self.state.lock().unwrap();
            let p = Self::norm(&st, path);
            if !st.dirs.contains(&p) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "no such file",
                ));
            }
            st.cwd = p;
            Ok(())
        }
        fn read_file(&self, path: &str) -> std::io::Result<String> {
            let b = self.read_file_bytes(path)?;
            String::from_utf8(b)
                .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "not utf8"))
        }
        fn read_file_bytes(&self, path: &str) -> std::io::Result<Vec<u8>> {
            let st = self.state.lock().unwrap();
            let p = Self::norm(&st, path);
            st.files
                .get(&p)
                .cloned()
                .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no such file"))
        }
        fn tempfile(&self, prefix: &str) -> std::io::Result<String> {
            Ok(format!("/tmp/{prefix}1"))
        }
        fn stat_full(&self, path: &str, _follow: bool) -> std::io::Result<FsStat> {
            let st = self.state.lock().unwrap();
            let p = Self::norm(&st, path);
            if let Some(v) = st.files.get(&p) {
                Ok(FsStat {
                    size: v.len() as i64,
                    is_file: true,
                    readable: true,
                    writable: true,
                    ..Default::default()
                })
            } else if st.dirs.contains(&p) {
                Ok(FsStat {
                    is_dir: true,
                    readable: true,
                    writable: true,
                    ..Default::default()
                })
            } else {
                Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "no such file",
                ))
            }
        }
        fn set_times(
            &self,
            _path: &str,
            _atime: Option<i64>,
            _mtime: Option<i64>,
        ) -> std::io::Result<()> {
            Ok(())
        }
        fn read_link(&self, _path: &str) -> std::io::Result<String> {
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "no symlinks",
            ))
        }
        fn temp_dir(&self) -> String {
            "/tmp".to_string()
        }
        fn mkdir_mode(&self, path: &str, _mode: u32) -> std::io::Result<()> {
            self.mkdir(path, false)
        }
    }

    impl VfsFile for MockFile {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if !self.readable {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "not readable",
                ));
            }
            let st = self.state.lock().unwrap();
            let data = match st.files.get(&self.path) {
                Some(v) => v,
                None => return Ok(0),
            };
            if self.pos >= data.len() {
                return Ok(0);
            }
            let n = buf.len().min(data.len() - self.pos);
            buf[..n].copy_from_slice(&data[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if !self.writable {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "not writable",
                ));
            }
            let mut st = self.state.lock().unwrap();
            let data = st.files.entry(self.path.clone()).or_default();
            if self.append {
                self.pos = data.len();
            }
            if self.pos > data.len() {
                data.resize(self.pos, 0);
            }
            if self.pos == data.len() {
                data.extend_from_slice(buf);
            } else {
                let end = (self.pos + buf.len()).min(data.len());
                data[self.pos..end].copy_from_slice(&buf[..end - self.pos]);
                if self.pos + buf.len() > data.len() {
                    data.extend_from_slice(&buf[end - self.pos..]);
                }
            }
            self.pos += buf.len();
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
        fn seek(&mut self, whence: std::io::SeekFrom) -> std::io::Result<u64> {
            let st = self.state.lock().unwrap();
            let len = st
                .files
                .get(&self.path)
                .map(|v| v.len() as i64)
                .unwrap_or(0);
            let next = match whence {
                std::io::SeekFrom::Start(p) => p as i64,
                std::io::SeekFrom::Current(o) => self.pos as i64 + o,
                std::io::SeekFrom::End(o) => len + o,
            };
            if next < 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "negative seek",
                ));
            }
            self.pos = next as usize;
            Ok(self.pos as u64)
        }
        fn tell(&mut self) -> std::io::Result<u64> {
            Ok(self.pos as u64)
        }
        fn truncate(&mut self, len: u64) -> std::io::Result<()> {
            let mut st = self.state.lock().unwrap();
            if let Some(v) = st.files.get_mut(&self.path) {
                v.resize(len as usize, 0);
            }
            Ok(())
        }
        fn size(&self) -> std::io::Result<u64> {
            let st = self.state.lock().unwrap();
            Ok(st
                .files
                .get(&self.path)
                .map(|v| v.len() as u64)
                .unwrap_or(0))
        }
    }

    #[test]
    fn commands_use_injected_vfs_and_child_shares_it() {
        let vfs = MockVfs::new();
        let mut interp = crate::Interp::new_with_host_fs(Box::new(vfs));
        let r = interp
            .eval(
                r#"
            file mkdir /data
            set f [open /data/x w]
            puts -nonewline $f hello
            close $f
            set g [open /data/x r]
            set s [read $g]
            close $g
            list [file exists /data/x] [file size /data/x] $s [file isdirectory /data]
            "#,
            )
            .expect("mock vfs eval");
        assert_eq!(r.as_str(), "1 5 hello 1");
        // Sub-interpreter shares the parent's HostFs handle.
        interp.eval("interp create child").expect("create child");
        interp
            .eval("child eval {file mkdir /childdir}")
            .expect("child mkdir");
        assert_eq!(
            interp.eval("file isdirectory /childdir").unwrap().as_str(),
            "1"
        );
        assert_eq!(interp.eval("pwd").unwrap().as_str(), "/");
        interp.eval("child eval {cd /data}").expect("child cd");
        assert_eq!(interp.eval("pwd").unwrap().as_str(), "/data");
    }

    #[test]
    fn native_vfs_cwd_is_per_instance() {
        let a = NativeFs::new();
        let b = NativeFs::new();
        let tmp = std::env::temp_dir();
        let orig_b = b.pwd();
        a.cd(&tmp.to_string_lossy()).expect("cd temp");
        assert_eq!(
            a.pwd(),
            std::fs::canonicalize(&tmp).unwrap().to_string_lossy()
        );
        assert_eq!(b.pwd(), orig_b);
    }
}
