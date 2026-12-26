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
    /// Whether this host can block in `vwait` while waiting for timers/
    /// channels. Browser hosts return false and must use event-driven waits.
    fn can_block_wait(&self) -> bool {
        true
    }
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
pub trait HostFdFs {
    fn open(&self, path: &str, mode: FdMode) -> Result<Box<dyn HostFd>, String>;
}

/// `HostFs` → `HostFdFs` adapter: exec redirects share the interpreter's
/// VFS routing instead of opening the host disk directly.
pub struct HostFsFdFs {
    fs: std::rc::Rc<dyn HostFs>,
}

impl HostFsFdFs {
    pub fn new(fs: std::rc::Rc<dyn HostFs>) -> Self {
        Self { fs }
    }
}

/// `VfsFile` → `HostFd` adapter used by [`HostFsFdFs`].
pub struct VfsFileFd {
    file: Box<dyn VfsFile>,
}

impl HostFd for VfsFileFd {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, ExecIoError> {
        self.file
            .read(buf)
            .map_err(|e| ExecIoError::Other(e.to_string()))
    }
    fn write(&mut self, buf: &[u8]) -> Result<usize, ExecIoError> {
        self.file
            .write(buf)
            .map_err(|e| ExecIoError::Other(e.to_string()))
    }
    fn close(&mut self) -> Result<(), String> {
        self.file.close().map_err(|e| e.to_string())
    }
    fn poll(&mut self, _read: bool, _write: bool, _timeout_ms: u64) -> Result<(), String> {
        // Regular VFS files are always ready; virtual leaves may implement
        // their own polling through a HostFd cap.
        Ok(())
    }
}

impl HostFdFs for HostFsFdFs {
    fn open(&self, path: &str, mode: FdMode) -> Result<Box<dyn HostFd>, String> {
        let (mode_str, spec) = match mode {
            FdMode::Read => (
                "r",
                VfsOpenSpec {
                    read: true,
                    ..Default::default()
                },
            ),
            FdMode::Write => (
                "w",
                VfsOpenSpec {
                    write: true,
                    create: true,
                    truncate: true,
                    ..Default::default()
                },
            ),
            FdMode::Append => (
                "a",
                VfsOpenSpec {
                    write: true,
                    append: true,
                    create: true,
                    ..Default::default()
                },
            ),
        };
        let file = self
            .fs
            .open(path, mode_str, &spec, 0o666)
            .map_err(|e| e.to_string())?;
        Ok(Box::new(VfsFileFd { file }))
    }
}

/// 一个待执行命令：`argv[0]` 含程序名；PATH 解析由宿主负责。
/// fd 表不在这里描述——`HostExec::spawn` 接收构建好的 fd 视图。
pub struct ExecCommand {
    pub prog: String,
    pub argv: Vec<String>,
    /// Working directory requested by the interpreter (`None`: host default).
    pub cwd: Option<String>,
}

impl ExecCommand {
    pub fn new(prog: impl Into<String>, argv: Vec<String>) -> Self {
        Self {
            prog: prog.into(),
            argv,
            cwd: None,
        }
    }

    pub fn with_cwd(mut self, cwd: Option<String>) -> Self {
        self.cwd = cwd;
        self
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
    /// Query helpers default to `stat_full` (LLM-VFS G10/G7): a leaf only
    /// needs to implement the authoritative stat surface, and every helper
    /// shares its `is_dir`/`is_file`/permission decision.
    fn exists(&self, path: &str) -> bool {
        self.stat_full(path, true).is_ok()
    }
    fn is_file(&self, path: &str) -> bool {
        self.stat_full(path, true)
            .map(|s| s.is_file)
            .unwrap_or(false)
    }
    fn is_dir(&self, path: &str) -> bool {
        self.stat_full(path, true)
            .map(|s| s.is_dir)
            .unwrap_or(false)
    }
    fn size(&self, path: &str) -> std::io::Result<u64> {
        self.stat_full(path, true).map(|s| s.size.max(0) as u64)
    }
    fn mtime(&self, path: &str) -> std::io::Result<i64> {
        self.stat_full(path, true).map(|s| s.mtime)
    }
    fn atime(&self, path: &str) -> std::io::Result<i64> {
        self.stat_full(path, true).map(|s| s.atime)
    }
    fn readable(&self, path: &str) -> bool {
        self.stat_full(path, true)
            .map(|s| s.readable)
            .unwrap_or(false)
    }
    fn writable(&self, path: &str) -> bool {
        self.stat_full(path, true)
            .map(|s| s.writable)
            .unwrap_or(false)
    }
    fn executable(&self, path: &str) -> bool {
        self.stat_full(path, true)
            .map(|s| s.executable)
            .unwrap_or(false)
    }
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
    /// Default: unsupported, like the other write-side optional methods.
    fn set_times(&self, path: &str, atime: Option<i64>, mtime: Option<i64>) -> std::io::Result<()> {
        let _ = (path, atime, mtime);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "set_times is not supported",
        ))
    }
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

    /// OS working directory for native process spawning, when this leaf
    /// corresponds directly to the host filesystem. Virtual leaves return
    /// `None`; a `HostExec` receives the Tcl-level cwd in `ExecCommand`.
    fn cwd_os_path(&self) -> Option<std::path::PathBuf> {
        None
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

/// 多 VFS 同时挂载表：按绝对路径前缀最长匹配路由到各叶子，等价 Linux mount
/// 命名空间（`/`、`/llm`、`/tmp` 可并存；`/` 可为空表合成目录）。
pub struct MountTable {
    mounts: std::cell::RefCell<Vec<MountSlot>>,
    cwd: std::cell::Cell<String>,
}

struct MountSlot {
    prefix: String,
    fs: Box<dyn HostFs>,
}

impl MountTable {
    /// Construct from `(absolute prefix, VFS)` mounts (order-independent;
    /// duplicate prefixes are rejected; root `"/"` is optional).
    pub fn new(mounts: Vec<(String, Box<dyn HostFs>)>) -> Result<Self, String> {
        let table = Self {
            mounts: std::cell::RefCell::new(Vec::new()),
            cwd: std::cell::Cell::new("/".to_string()),
        };
        for (prefix, fs) in mounts {
            table.mount(&prefix, fs)?;
        }
        Ok(table)
    }

    /// Read-only borrow for routing; leaf calls stay under this borrow so a
    /// re-entrant read sees the intact table (no `take`/empty window).
    fn with_mounts<R>(&self, f: impl FnOnce(&Vec<MountSlot>) -> R) -> R {
        f(&self.mounts.borrow())
    }

    fn with_mounts_mut<R>(&self, f: impl FnOnce(&mut Vec<MountSlot>) -> R) -> R {
        f(&mut self.mounts.borrow_mut())
    }

    fn mount(&self, prefix: &str, fs: Box<dyn HostFs>) -> Result<(), String> {
        let prefix = Self::norm_prefix(prefix)?;
        self.with_mounts_mut(|mounts| {
            if mounts.iter().any(|s| s.prefix == prefix) {
                return Err(format!("mount point already mounted: {prefix}"));
            }
            mounts.push(MountSlot { prefix, fs });
            mounts.sort_by(|a, b| b.prefix.len().cmp(&a.prefix.len()));
            Ok(())
        })
    }

    fn umount(&self, prefix: &str) -> Option<Box<dyn HostFs>> {
        let prefix = Self::norm_prefix(prefix).ok()?;
        let removed = self.with_mounts_mut(|mounts| {
            let idx = mounts.iter().position(|s| s.prefix == prefix)?;
            Some(mounts.remove(idx).fs)
        })?;
        let cwd = self.cwd.take();
        let under = prefix == "/" || cwd == prefix || cwd.starts_with(&format!("{}/", prefix));
        let next = if under {
            self.with_mounts(|mounts| {
                let mut best: Option<String> = None;
                for slot in mounts.iter() {
                    let hit = slot.prefix == "/"
                        || cwd == slot.prefix
                        || cwd.starts_with(&format!("{}/", slot.prefix));
                    if hit && best.as_ref().is_none_or(|b| slot.prefix.len() > b.len()) {
                        best = Some(slot.prefix.clone());
                    }
                }
                best.unwrap_or_else(|| "/".to_string())
            })
        } else {
            cwd.clone()
        };
        self.cwd.set(next);
        Some(removed)
    }

    fn mounts(&self) -> Vec<String> {
        self.with_mounts(|mounts| mounts.iter().map(|s| s.prefix.clone()).collect())
    }

    fn norm_prefix(prefix: &str) -> Result<String, String> {
        if !prefix.starts_with('/') {
            return Err(format!("mount prefix must be absolute: {prefix}"));
        }
        Ok(Self::norm_abs(prefix, "/"))
    }

    fn norm_abs(path: &str, cwd: &str) -> String {
        let raw = if path.starts_with('/') {
            path.to_string()
        } else if cwd == "/" {
            format!("/{path}")
        } else {
            format!("{}/{}", cwd.trim_end_matches('/'), path)
        };
        let mut out: Vec<&str> = Vec::new();
        for seg in raw.split('/') {
            match seg {
                "" | "." => {}
                ".." => {
                    out.pop();
                }
                s => out.push(s),
            }
        }
        format!("/{}", out.join("/"))
    }

    fn abs(&self, path: &str) -> String {
        let cwd = self.cwd.take();
        let out = Self::norm_abs(path, &cwd);
        self.cwd.set(cwd);
        out
    }

    fn route_idx(&self, abs: &str) -> Option<(usize, String)> {
        self.with_mounts(|mounts| {
            for (i, slot) in mounts.iter().enumerate() {
                if slot.prefix == "/" {
                    return Some((i, abs.to_string()));
                }
                if abs == slot.prefix {
                    return Some((i, "/".to_string()));
                }
                if abs.starts_with(&slot.prefix)
                    && abs.as_bytes().get(slot.prefix.len()) == Some(&b'/')
                {
                    return Some((i, abs[slot.prefix.len()..].to_string()));
                }
            }
            None
        })
    }

    fn is_virtual_dir(&self, abs: &str) -> bool {
        if abs == "/" {
            return true;
        }
        self.with_mounts(|mounts| {
            mounts.iter().any(|s| {
                s.prefix == abs
                    || (s.prefix.starts_with(abs)
                        && s.prefix.as_bytes().get(abs.len()) == Some(&b'/'))
            })
        })
    }

    fn child_mount_names(&self, abs: &str, out: &mut Vec<String>) {
        self.with_mounts(|mounts| {
            for slot in mounts.iter() {
                let rest = if abs == "/" {
                    slot.prefix.strip_prefix('/').unwrap_or("")
                } else if slot.prefix == abs {
                    ""
                } else if slot.prefix.starts_with(abs)
                    && slot.prefix.as_bytes().get(abs.len()) == Some(&b'/')
                {
                    &slot.prefix[abs.len() + 1..]
                } else {
                    continue;
                };
                if let Some(first) = rest.split('/').next() {
                    if !first.is_empty() && !out.iter().any(|x| x == first) {
                        out.push(first.to_string());
                    }
                }
            }
        });
    }

    fn get_leaf<T>(&self, abs: &str, f: impl FnOnce(&dyn HostFs, &str) -> T) -> Option<T> {
        let (idx, rel) = self.route_idx(abs)?;
        self.with_mounts(|mounts| {
            let slot = mounts.get(idx)?;
            Some(f(slot.fs.as_ref(), &rel))
        })
    }
}

fn vfs_not_found<T>(path: &str) -> std::io::Result<T> {
    Err(std::io::Error::new(
        std::io::ErrorKind::NotFound,
        format!("no such file or directory: {path}"),
    ))
}

fn virtual_dir_stat() -> FsStat {
    FsStat {
        size: 0,
        atime: 0,
        mtime: 0,
        ctime: 0,
        dev: 0,
        ino: 0,
        nlink: 2,
        uid: 0,
        gid: 0,
        mode: 0o040755,
        blksize: 0,
        blocks: 0,
        is_dir: true,
        is_file: false,
        is_link: false,
        readable: true,
        writable: true,
        executable: true,
        owned: true,
    }
}

impl HostFs for MountTable {
    fn open(
        &self,
        path: &str,
        mode: &str,
        spec: &VfsOpenSpec,
        permissions: u32,
    ) -> std::io::Result<Box<dyn VfsFile>> {
        let abs = self.abs(path);
        if self.is_virtual_dir(&abs) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "is a directory",
            ));
        }
        self.get_leaf(&abs, |fs, rel| fs.open(rel, mode, spec, permissions))
            .unwrap_or_else(|| vfs_not_found(&abs))
    }

    fn exists(&self, path: &str) -> bool {
        let abs = self.abs(path);
        if self.is_virtual_dir(&abs) {
            return true;
        }
        self.get_leaf(&abs, |fs, rel| fs.exists(rel))
            .unwrap_or(false)
    }

    fn is_file(&self, path: &str) -> bool {
        let abs = self.abs(path);
        if self.is_virtual_dir(&abs) {
            return false;
        }
        self.get_leaf(&abs, |fs, rel| fs.is_file(rel))
            .unwrap_or(false)
    }

    fn is_dir(&self, path: &str) -> bool {
        let abs = self.abs(path);
        if self.is_virtual_dir(&abs) {
            return true;
        }
        self.get_leaf(&abs, |fs, rel| fs.is_dir(rel))
            .unwrap_or(false)
    }

    fn size(&self, path: &str) -> std::io::Result<u64> {
        let abs = self.abs(path);
        if self.is_virtual_dir(&abs) {
            return Ok(0);
        }
        self.get_leaf(&abs, |fs, rel| fs.size(rel))
            .unwrap_or_else(|| vfs_not_found(&abs))
    }

    fn mtime(&self, path: &str) -> std::io::Result<i64> {
        let abs = self.abs(path);
        if self.is_virtual_dir(&abs) {
            return Ok(0);
        }
        self.get_leaf(&abs, |fs, rel| fs.mtime(rel))
            .unwrap_or_else(|| vfs_not_found(&abs))
    }

    fn atime(&self, path: &str) -> std::io::Result<i64> {
        let abs = self.abs(path);
        if self.is_virtual_dir(&abs) {
            return Ok(0);
        }
        self.get_leaf(&abs, |fs, rel| fs.atime(rel))
            .unwrap_or_else(|| vfs_not_found(&abs))
    }

    fn readable(&self, path: &str) -> bool {
        let abs = self.abs(path);
        if self.is_virtual_dir(&abs) {
            return true;
        }
        self.get_leaf(&abs, |fs, rel| fs.readable(rel))
            .unwrap_or(false)
    }

    fn writable(&self, path: &str) -> bool {
        let abs = self.abs(path);
        if self.is_virtual_dir(&abs) {
            return true;
        }
        self.get_leaf(&abs, |fs, rel| fs.writable(rel))
            .unwrap_or(false)
    }

    fn executable(&self, path: &str) -> bool {
        let abs = self.abs(path);
        if self.is_virtual_dir(&abs) {
            return true;
        }
        self.get_leaf(&abs, |fs, rel| fs.executable(rel))
            .unwrap_or(false)
    }

    fn mkdir(&self, path: &str, all: bool) -> std::io::Result<()> {
        let abs = self.abs(path);
        if self.is_virtual_dir(&abs) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "file exists",
            ));
        }
        self.get_leaf(&abs, |fs, rel| fs.mkdir(rel, all))
            .unwrap_or_else(|| vfs_not_found(&abs))
    }

    fn delete(&self, path: &str) -> std::io::Result<()> {
        let abs = self.abs(path);
        if self.is_virtual_dir(&abs) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "device or resource busy",
            ));
        }
        self.get_leaf(&abs, |fs, rel| fs.delete(rel))
            .unwrap_or_else(|| vfs_not_found(&abs))
    }

    fn rename(&self, src: &str, dst: &str) -> std::io::Result<()> {
        let s_abs = self.abs(src);
        let d_abs = self.abs(dst);
        if self.is_virtual_dir(&s_abs) || self.is_virtual_dir(&d_abs) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "device or resource busy",
            ));
        }
        let (Some((si, srel)), Some((di, drel))) = (self.route_idx(&s_abs), self.route_idx(&d_abs))
        else {
            return vfs_not_found(src);
        };
        if si != di {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "Invalid cross-device link",
            ));
        }
        self.with_mounts(|mounts| mounts[si].fs.rename(&srel, &drel))
    }

    fn copy(&self, src: &str, dst: &str) -> std::io::Result<()> {
        let s_abs = self.abs(src);
        let d_abs = self.abs(dst);
        if self.is_virtual_dir(&s_abs) || self.is_virtual_dir(&d_abs) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "is a directory",
            ));
        }
        let (Some((si, srel)), Some((di, drel))) = (self.route_idx(&s_abs), self.route_idx(&d_abs))
        else {
            return vfs_not_found(src);
        };
        if si == di {
            return self.with_mounts(|mounts| mounts[si].fs.copy(&srel, &drel));
        }
        let bytes = self.with_mounts(|mounts| mounts[si].fs.read_file_bytes(&srel))?;
        self.with_mounts(|mounts| mounts[di].fs.write_file_bytes(&drel, &bytes))
    }

    fn list_dir(&self, path: &str) -> std::io::Result<Vec<String>> {
        let abs = self.abs(path);
        let virtual_dir = self.is_virtual_dir(&abs);
        let mut out = Vec::new();
        let routed = self.route_idx(&abs);
        if routed.is_none() && !virtual_dir {
            return vfs_not_found(&abs);
        }
        if let Some((idx, rel)) = routed {
            let entries = self.with_mounts(|mounts| mounts[idx].fs.list_dir(&rel));
            match entries {
                Ok(v) => out.extend(v),
                Err(e) if virtual_dir && e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        self.child_mount_names(&abs, &mut out);
        Ok(out)
    }

    fn pwd(&self) -> String {
        let cwd = self.cwd.take();
        let out = cwd.clone();
        self.cwd.set(cwd);
        out
    }

    fn cd(&self, path: &str) -> std::io::Result<()> {
        let abs = self.abs(path);
        if !self.exists(&abs) {
            return vfs_not_found(&abs);
        }
        if !self.is_dir(&abs) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "not a directory",
            ));
        }
        let _previous = self.cwd.replace(abs);
        Ok(())
    }

    fn read_file(&self, path: &str) -> std::io::Result<String> {
        let abs = self.abs(path);
        if self.is_virtual_dir(&abs) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "is a directory",
            ));
        }
        self.get_leaf(&abs, |fs, rel| fs.read_file(rel))
            .unwrap_or_else(|| vfs_not_found(&abs))
    }

    fn read_file_bytes(&self, path: &str) -> std::io::Result<Vec<u8>> {
        let abs = self.abs(path);
        if self.is_virtual_dir(&abs) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "is a directory",
            ));
        }
        self.get_leaf(&abs, |fs, rel| fs.read_file_bytes(rel))
            .unwrap_or_else(|| vfs_not_found(&abs))
    }

    fn tempfile(&self, prefix: &str) -> std::io::Result<String> {
        self.with_mounts(|mounts| {
            let idx = mounts
                .iter()
                .position(|s| s.prefix == "/")
                .or_else(|| mounts.iter().position(|s| s.prefix == "/tmp"))
                .or_else(|| (!mounts.is_empty()).then_some(0));
            let Some(idx) = idx else {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Unsupported,
                    "no mounts for tempfile",
                ));
            };
            let mp = mounts[idx].prefix.clone();
            let leaf_path = mounts[idx].fs.tempfile(prefix)?;
            if mp == "/" {
                Ok(leaf_path)
            } else {
                Ok(Self::norm_abs(
                    &format!("{}/{}", mp, leaf_path.trim_start_matches('/')),
                    "/",
                ))
            }
        })
    }

    fn stat_full(&self, path: &str, follow: bool) -> std::io::Result<FsStat> {
        let abs = self.abs(path);
        if self.is_virtual_dir(&abs) {
            return Ok(virtual_dir_stat());
        }
        self.get_leaf(&abs, |fs, rel| fs.stat_full(rel, follow))
            .unwrap_or_else(|| vfs_not_found(&abs))
    }

    fn set_times(&self, path: &str, atime: Option<i64>, mtime: Option<i64>) -> std::io::Result<()> {
        let abs = self.abs(path);
        if self.is_virtual_dir(&abs) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "operation not permitted",
            ));
        }
        self.get_leaf(&abs, |fs, rel| fs.set_times(rel, atime, mtime))
            .unwrap_or_else(|| vfs_not_found(&abs))
    }

    fn read_link(&self, path: &str) -> std::io::Result<String> {
        let abs = self.abs(path);
        if self.is_virtual_dir(&abs) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "not a symbolic link",
            ));
        }
        self.get_leaf(&abs, |fs, rel| fs.read_link(rel))
            .unwrap_or_else(|| vfs_not_found(&abs))
    }

    fn symlink(&self, target: &str, link: &str) -> std::io::Result<()> {
        let l_abs = self.abs(link);
        if self.is_virtual_dir(&l_abs) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "file exists",
            ));
        }
        self.get_leaf(&l_abs, |fs, rel| fs.symlink(target, rel))
            .unwrap_or_else(|| vfs_not_found(&l_abs))
    }

    fn hard_link(&self, target: &str, link: &str) -> std::io::Result<()> {
        let t_abs = self.abs(target);
        let l_abs = self.abs(link);
        if self.is_virtual_dir(&t_abs) || self.is_virtual_dir(&l_abs) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "device or resource busy",
            ));
        }
        let (Some((ti, trel)), Some((li, lrel))) = (self.route_idx(&t_abs), self.route_idx(&l_abs))
        else {
            return vfs_not_found(target);
        };
        if ti != li {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "Invalid cross-device link",
            ));
        }
        self.with_mounts(|mounts| mounts[li].fs.hard_link(&trel, &lrel))
    }

    fn make_fifo(&self, path: &str, mode: u32) -> std::io::Result<()> {
        let abs = self.abs(path);
        if self.is_virtual_dir(&abs) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "file exists",
            ));
        }
        self.get_leaf(&abs, |fs, rel| fs.make_fifo(rel, mode))
            .unwrap_or_else(|| vfs_not_found(&abs))
    }

    fn chmod(&self, path: &str, mode: u32) -> std::io::Result<()> {
        let abs = self.abs(path);
        if self.is_virtual_dir(&abs) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "operation not permitted",
            ));
        }
        self.get_leaf(&abs, |fs, rel| fs.chmod(rel, mode))
            .unwrap_or_else(|| vfs_not_found(&abs))
    }

    fn chown(&self, path: &str, uid: Option<u32>, gid: Option<u32>) -> std::io::Result<()> {
        let abs = self.abs(path);
        if self.is_virtual_dir(&abs) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "operation not permitted",
            ));
        }
        self.get_leaf(&abs, |fs, rel| fs.chown(rel, uid, gid))
            .unwrap_or_else(|| vfs_not_found(&abs))
    }

    fn mkdir_mode(&self, path: &str, mode: u32) -> std::io::Result<()> {
        let abs = self.abs(path);
        if self.is_virtual_dir(&abs) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "file exists",
            ));
        }
        self.get_leaf(&abs, |fs, rel| fs.mkdir_mode(rel, mode))
            .unwrap_or_else(|| vfs_not_found(&abs))
    }

    fn temp_dir(&self) -> String {
        "/tmp".to_string()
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
    cwd: std::cell::Cell<std::path::PathBuf>,
    /// Optional chroot-like root for a leaf mounted below `/`. `None`
    /// preserves tclsh's standalone absolute-path semantics.
    root: Option<std::path::PathBuf>,
}

#[cfg(feature = "std")]
impl NativeFs {
    pub fn new() -> Self {
        let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("/"));
        Self {
            cwd: std::cell::Cell::new(cwd),
            root: None,
        }
    }

    /// Native leaf rooted at `dir`: absolute leaf paths (`/rel`) resolve
    /// below `dir`; `..` is clamped at the root, never the host's `/`.
    pub fn with_root(dir: impl AsRef<std::path::Path>) -> Self {
        let root =
            std::fs::canonicalize(dir.as_ref()).unwrap_or_else(|_| dir.as_ref().to_path_buf());
        Self {
            cwd: std::cell::Cell::new(root.clone()),
            root: Some(root),
        }
    }

    fn resolve(&self, path: &str) -> std::path::PathBuf {
        if let Some(root) = &self.root {
            let cwd = self.cwd.take();
            let mut out = if path.starts_with('/') {
                root.clone()
            } else {
                cwd.clone()
            };
            self.cwd.set(cwd);
            for component in std::path::Path::new(path.trim_start_matches('/')).components() {
                match component {
                    std::path::Component::Normal(seg) => out.push(seg),
                    std::path::Component::ParentDir => {
                        if out != *root {
                            out.pop();
                        }
                    }
                    std::path::Component::CurDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_) => {}
                }
            }
            return out;
        }
        if path.is_empty() {
            return std::path::PathBuf::new();
        }
        let p = std::path::Path::new(path);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            let cwd = self.cwd.take();
            let out = cwd.join(p);
            self.cwd.set(cwd);
            out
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
        let cwd = self.cwd.take();
        let out = cwd.to_string_lossy().to_string();
        self.cwd.set(cwd);
        out
    }
    fn cwd_os_path(&self) -> Option<std::path::PathBuf> {
        let cwd = self.cwd.take();
        let out = cwd.clone();
        self.cwd.set(cwd);
        Some(out)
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
        if let Some(root) = &self.root {
            if !canon.starts_with(root) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "path escapes the NativeFs root",
                ));
            }
        }
        self.cwd.set(canon);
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

/// 实现无关的网络地址（等价于 Tcl `-sockname`/`-peername` 三元组）。
/// `ip` 是数字地址串，`hostname` 由后端提供（native 用 getnameinfo 反解，
/// 虚拟/JS 后端可直接给出名字或与 ip 相同）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetAddr {
    pub ip: String,
    pub hostname: String,
    pub port: u16,
}

impl NetAddr {
    pub fn new(ip: impl Into<String>, hostname: impl Into<String>, port: u16) -> Self {
        Self {
            ip: ip.into(),
            hostname: hostname.into(),
            port,
        }
    }

    pub fn numeric(ip: impl Into<String>, port: u16) -> Self {
        let ip = ip.into();
        Self {
            hostname: ip.clone(),
            ip,
            port,
        }
    }
}

/// getnameinfo 的主机名（127.0.0.1 → "localhost"——tclsh -peername/-sockname
/// 第二元素）。flags=0：反解失败自动落数字地址（与 tclsh 对未反解地址
/// 的行为一致）。串行化：getnameinfo 非线程安全（POSIX 明示）。
#[cfg(feature = "std")]
fn sock_hostname(addr: &std::net::SocketAddr) -> String {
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

#[cfg(feature = "std")]
fn net_addr_from_std(addr: std::net::SocketAddr) -> NetAddr {
    NetAddr {
        ip: addr.ip().to_string(),
        hostname: sock_hostname(&addr),
        port: addr.port(),
    }
}

/// 网络连接选项（Tcl `socket` 的客户端面映射）。
#[derive(Debug, Clone, Default)]
pub struct NetConnectOptions {
    pub myaddr: Option<String>,
    pub myport: Option<i32>,
    /// `socket -async`：发起非阻塞连接，`connect_state` 推进完成/失败态。
    pub async_connect: bool,
}

/// 网络监听选项（`socket -server` 面映射）。
#[derive(Debug, Clone, Default)]
pub struct NetListenOptions {
    pub myaddr: Option<String>,
    pub backlog: i32,
    pub reuseaddr: bool,
    pub reuseport: bool,
    pub nonblocking: bool,
}

/// HostNet 打开失败：`message` 用于解析/语义错误，`os` 用于 errno 映射。
#[derive(Debug)]
pub struct NetOpenError {
    pub message: String,
    pub os: Option<std::io::Error>,
}

impl NetOpenError {
    pub fn message(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            os: None,
        }
    }

    pub fn os(error: std::io::Error) -> Self {
        Self {
            message: String::new(),
            os: Some(error),
        }
    }
}

impl std::fmt::Display for NetOpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if !self.message.is_empty() {
            f.write_str(&self.message)
        } else if let Some(e) = &self.os {
            e.fmt(f)
        } else {
            f.write_str("network error")
        }
    }
}

/// 异步连接状态（`socket -async`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectState {
    Connecting,
    Connected,
    Failed,
}

/// 一条字节流连接（TCP/虚拟网络由宿主实现）。所有 socket 通道语义
/// （缓冲/编码/EOL/事件）留在解释器，本 trait 只暴露裸字节与少量
/// 连接状态/选项能力；没有 OS fd 的后端也可完整实现。
pub trait NetStream: Send {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize>;
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize>;
    fn flush(&mut self) -> std::io::Result<()>;
    fn shutdown(&mut self) -> std::io::Result<()>;
    /// 半关（Tcl `close chan write|read`）：默认整条 shutdown。
    fn shutdown_side(&mut self, _write: bool) -> std::io::Result<()> {
        self.shutdown()
    }
    fn set_nonblocking(&mut self, yes: bool) -> std::io::Result<()>;
    fn peer_addr(&self) -> std::io::Result<NetAddr>;
    fn local_addr(&self) -> std::io::Result<NetAddr>;
    fn close(&mut self) -> std::io::Result<()>;
    /// 推进/查询连接状态：`timeout_ms < 0` 阻塞至完成，`0` 非阻塞探测，
    /// `>0` 有界等待。已连接流默认恒 Connected。
    fn connect_state(&mut self, _timeout_ms: i64) -> ConnectState {
        ConnectState::Connected
    }
    /// 取走 async connect 失败保存的 errno（`fconfigure -error` 首次查询）。
    fn take_connect_error(&mut self) -> Option<std::io::Error> {
        None
    }
    /// 查询并清空 socket 待决错误（SO_ERROR）。
    fn socket_error(&mut self) -> Option<std::io::Error> {
        None
    }
    fn keepalive(&self) -> std::io::Result<bool> {
        Err(unsupported_sockopt())
    }
    fn set_keepalive(&mut self, _enable: bool) -> std::io::Result<()> {
        Err(unsupported_sockopt())
    }
    fn nodelay(&self) -> std::io::Result<bool> {
        Err(unsupported_sockopt())
    }
    fn set_nodelay(&mut self, _enable: bool) -> std::io::Result<()> {
        Err(unsupported_sockopt())
    }
    /// 就绪探测（事件泵）。`timeout_ms`：0 非阻塞，-1 永等，>0 毫秒。
    fn poll_ready(
        &mut self,
        want_read: bool,
        want_write: bool,
        _timeout_ms: i32,
    ) -> std::io::Result<HandleReadiness> {
        if want_read || want_write {
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "stream does not support readiness polling",
            ))
        } else {
            Ok(HandleReadiness::default())
        }
    }
    /// 供 vwait/update 等待的可轮询句柄（无 fd 后端可返回自定义句柄）。
    fn watch_handles(&self) -> Vec<Box<dyn HostHandle>> {
        Vec::new()
    }
    /// 子进程重定向用的句柄复制（无 OS fd 后端返回 None）。
    fn dup_handle(&self) -> std::io::Result<Option<Box<dyn HostHandle>>> {
        Ok(None)
    }
}

fn unsupported_sockopt() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "socket option is not supported by this network backend",
    )
}

/// 监听套接字。一次 `listen` 可对应多个内部侦听端点（native wildcard
/// v4+v6 双侦听），`local_addrs` 按序返回。
pub trait NetListener: Send {
    fn accept(&self) -> std::io::Result<(Box<dyn NetStream>, NetAddr)>;
    fn set_nonblocking(&self, yes: bool) -> std::io::Result<()>;
    fn local_addr(&self) -> std::io::Result<NetAddr>;
    fn local_addrs(&self) -> std::io::Result<Vec<NetAddr>> {
        self.local_addr().map(|a| vec![a])
    }
    fn close(&mut self) -> std::io::Result<()>;
    /// accept 就绪探测（任一侦听端点可读）。
    fn poll_ready(&self, _timeout_ms: i32) -> std::io::Result<bool> {
        Ok(false)
    }
    fn watch_handles(&self) -> Vec<Box<dyn HostHandle>> {
        Vec::new()
    }
    fn socket_error(&mut self) -> Option<std::io::Error> {
        None
    }
    fn keepalive(&self) -> std::io::Result<bool> {
        Err(unsupported_sockopt())
    }
    fn set_keepalive(&mut self, _enable: bool) -> std::io::Result<()> {
        Err(unsupported_sockopt())
    }
    fn nodelay(&self) -> std::io::Result<bool> {
        Err(unsupported_sockopt())
    }
    fn set_nodelay(&mut self, _enable: bool) -> std::io::Result<()> {
        Err(unsupported_sockopt())
    }
}

/// 网络服务实例：与 HostFs 一样在解释器启动时给出并由子解释器共享；
/// native/wasm 共用契约。未注入时 [`NullNet`] 明确报不可用。
pub trait HostNet: Send {
    fn connect(
        &self,
        host: &str,
        port: u16,
        opts: &NetConnectOptions,
    ) -> Result<Box<dyn NetStream>, NetOpenError>;
    fn listen(
        &self,
        host: Option<&str>,
        port: u16,
        opts: &NetListenOptions,
    ) -> Result<Box<dyn NetListener>, NetOpenError>;
}

pub struct NullNet;

impl HostNet for NullNet {
    fn connect(
        &self,
        _host: &str,
        _port: u16,
        _opts: &NetConnectOptions,
    ) -> Result<Box<dyn NetStream>, NetOpenError> {
        Err(NetOpenError::message(
            "network service is not available in this host",
        ))
    }
    fn listen(
        &self,
        _host: Option<&str>,
        _port: u16,
        _opts: &NetListenOptions,
    ) -> Result<Box<dyn NetListener>, NetOpenError> {
        Err(NetOpenError::message(
            "network service is not available in this host",
        ))
    }
}

/// 原生 std::net 网络后端。unix 上保留 tclsh 对齐的 async 连接、本地 bind、
/// wildcard 双族侦听与 socket 选项；其它平台退化为阻塞 std TCP。
#[cfg(feature = "std")]
pub struct NativeNet;

#[cfg(feature = "std")]
impl HostNet for NativeNet {
    fn connect(
        &self,
        host: &str,
        port: u16,
        opts: &NetConnectOptions,
    ) -> Result<Box<dyn NetStream>, NetOpenError> {
        #[cfg(unix)]
        {
            if opts.async_connect {
                let stream = native_async_connect(host, port, opts).map_err(NetOpenError::os)?;
                return Ok(Box::new(NativeNetStream {
                    stream,
                    state: ConnectState::Connecting,
                    last_error: None,
                }));
            }
            if opts.myaddr.is_some() || opts.myport.is_some() {
                let stream = native_sync_connect(host, port, opts).map_err(NetOpenError::os)?;
                return Ok(Box::new(NativeNetStream::connected(stream)));
            }
        }
        #[cfg(not(unix))]
        let _ = opts;
        let stream = std::net::TcpStream::connect((host, port)).map_err(NetOpenError::os)?;
        Ok(Box::new(NativeNetStream::connected(stream)))
    }

    fn listen(
        &self,
        host: Option<&str>,
        port: u16,
        opts: &NetListenOptions,
    ) -> Result<Box<dyn NetListener>, NetOpenError> {
        #[cfg(unix)]
        {
            return native_listen(host, port, opts);
        }
        #[cfg(not(unix))]
        {
            let bind_host = host.unwrap_or("0.0.0.0");
            let listener =
                std::net::TcpListener::bind((bind_host, port)).map_err(NetOpenError::os)?;
            let _ = (
                opts.backlog,
                opts.reuseaddr,
                opts.reuseport,
                opts.nonblocking,
            );
            Ok(Box::new(NativeNetListener {
                listeners: vec![listener],
            }))
        }
    }
}

#[cfg(feature = "std")]
struct NativeNetStream {
    stream: std::net::TcpStream,
    state: ConnectState,
    last_error: Option<i32>,
}

#[cfg(feature = "std")]
impl NativeNetStream {
    fn connected(stream: std::net::TcpStream) -> Self {
        Self {
            stream,
            state: ConnectState::Connected,
            last_error: None,
        }
    }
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
    fn shutdown_side(&mut self, write: bool) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            let how = if write { libc::SHUT_WR } else { libc::SHUT_RD };
            if unsafe { libc::shutdown(self.stream.as_raw_fd(), how) } < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        }
        #[cfg(not(unix))]
        {
            self.stream.shutdown(if write {
                std::net::Shutdown::Write
            } else {
                std::net::Shutdown::Read
            })
        }
    }
    fn set_nonblocking(&mut self, yes: bool) -> std::io::Result<()> {
        self.stream.set_nonblocking(yes)
    }
    fn peer_addr(&self) -> std::io::Result<NetAddr> {
        self.stream.peer_addr().map(net_addr_from_std)
    }
    fn local_addr(&self) -> std::io::Result<NetAddr> {
        self.stream.local_addr().map(net_addr_from_std)
    }
    fn close(&mut self) -> std::io::Result<()> {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
        Ok(())
    }
    fn connect_state(&mut self, timeout_ms: i64) -> ConnectState {
        if self.state != ConnectState::Connecting {
            return self.state;
        }
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            let fd = self.stream.as_raw_fd();
            let timeout = if timeout_ms < 0 {
                -1
            } else {
                timeout_ms.min(i32::MAX as i64) as i32
            };
            let rc = poll_once(fd, libc::POLLOUT, timeout);
            if rc == 0 {
                return ConnectState::Connecting;
            }
            if rc < 0 {
                self.state = ConnectState::Failed;
                self.last_error = std::io::Error::last_os_error().raw_os_error();
                return ConnectState::Failed;
            }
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
            if err != 0 {
                self.state = ConnectState::Failed;
                self.last_error = Some(err);
            } else {
                // 连接成功：恢复阻塞语义（-blocking 1 的通道默认面）。
                let flags = unsafe { libc::fcntl(fd, libc::F_GETFL, 0) };
                if flags >= 0 {
                    unsafe { libc::fcntl(fd, libc::F_SETFL, flags & !libc::O_NONBLOCK) };
                }
                self.state = ConnectState::Connected;
            }
            self.state
        }
        #[cfg(not(unix))]
        {
            let _ = timeout_ms;
            self.state = ConnectState::Connected;
            self.state
        }
    }
    fn take_connect_error(&mut self) -> Option<std::io::Error> {
        self.last_error
            .take()
            .map(std::io::Error::from_raw_os_error)
    }
    fn socket_error(&mut self) -> Option<std::io::Error> {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            getsockopt_error(self.stream.as_raw_fd())
        }
        #[cfg(not(unix))]
        {
            None
        }
    }
    fn keepalive(&self) -> std::io::Result<bool> {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            getsockopt_bool(
                self.stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_KEEPALIVE,
            )
        }
        #[cfg(not(unix))]
        {
            Ok(false)
        }
    }
    fn set_keepalive(&mut self, enable: bool) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            setsockopt_bool(
                self.stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_KEEPALIVE,
                enable,
            )
        }
        #[cfg(not(unix))]
        {
            let _ = enable;
            Ok(())
        }
    }
    fn nodelay(&self) -> std::io::Result<bool> {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            getsockopt_bool(
                self.stream.as_raw_fd(),
                libc::IPPROTO_TCP,
                libc::TCP_NODELAY,
            )
        }
        #[cfg(not(unix))]
        {
            Ok(false)
        }
    }
    fn set_nodelay(&mut self, enable: bool) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            setsockopt_bool(
                self.stream.as_raw_fd(),
                libc::IPPROTO_TCP,
                libc::TCP_NODELAY,
                enable,
            )
        }
        #[cfg(not(unix))]
        {
            let _ = enable;
            Ok(())
        }
    }
    fn poll_ready(
        &mut self,
        want_read: bool,
        want_write: bool,
        timeout_ms: i32,
    ) -> std::io::Result<HandleReadiness> {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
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
            let fd = self.stream.as_raw_fd();
            let mut pfd = libc::pollfd {
                fd,
                events,
                revents: 0,
            };
            let rc = unsafe { libc::poll(&mut pfd as *mut _, 1, timeout_ms) };
            if rc < 0 {
                return Err(std::io::Error::last_os_error());
            }
            let re = if rc > 0 { pfd.revents } else { 0 };
            Ok(HandleReadiness {
                readable: re & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0,
                writable: re & (libc::POLLOUT | libc::POLLERR | libc::POLLHUP) != 0,
            })
        }
        #[cfg(not(unix))]
        {
            let _ = (want_read, want_write, timeout_ms);
            Ok(HandleReadiness::default())
        }
    }
    fn watch_handles(&self) -> Vec<Box<dyn HostHandle>> {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            vec![Box::new(BorrowedFdHandle::new(self.stream.as_raw_fd())) as Box<dyn HostHandle>]
        }
        #[cfg(not(unix))]
        {
            Vec::new()
        }
    }
    fn dup_handle(&self) -> std::io::Result<Option<Box<dyn HostHandle>>> {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            let fd = self.stream.as_raw_fd();
            let owned = unsafe { std::os::fd::BorrowedFd::borrow_raw(fd) }.try_clone_to_owned()?;
            Ok(Some(Box::new(OwnedFdHandle::new(owned))))
        }
        #[cfg(not(unix))]
        {
            Ok(None)
        }
    }
}

#[cfg(feature = "std")]
struct NativeNetListener {
    listeners: Vec<std::net::TcpListener>,
}

#[cfg(feature = "std")]
impl NetListener for NativeNetListener {
    fn accept(&self) -> std::io::Result<(Box<dyn NetStream>, NetAddr)> {
        for listener in &self.listeners {
            match listener.accept() {
                Ok((stream, addr)) => {
                    let _ = stream.set_nonblocking(false);
                    return Ok((
                        Box::new(NativeNetStream::connected(stream)),
                        net_addr_from_std(addr),
                    ));
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
                Err(e) => return Err(e),
            }
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::WouldBlock,
            "no pending connection",
        ))
    }
    fn set_nonblocking(&self, yes: bool) -> std::io::Result<()> {
        for listener in &self.listeners {
            listener.set_nonblocking(yes)?;
        }
        Ok(())
    }
    fn local_addr(&self) -> std::io::Result<NetAddr> {
        self.listeners
            .first()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotConnected, "no listener"))?
            .local_addr()
            .map(net_addr_from_std)
    }
    fn local_addrs(&self) -> std::io::Result<Vec<NetAddr>> {
        let mut out = Vec::with_capacity(self.listeners.len());
        for listener in &self.listeners {
            out.push(net_addr_from_std(listener.local_addr()?));
        }
        Ok(out)
    }
    fn close(&mut self) -> std::io::Result<()> {
        self.listeners.clear();
        Ok(())
    }
    fn poll_ready(&self, timeout_ms: i32) -> std::io::Result<bool> {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            if self.listeners.is_empty() {
                return Ok(false);
            }
            let mut fds: Vec<libc::pollfd> = self
                .listeners
                .iter()
                .map(|l| libc::pollfd {
                    fd: l.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                })
                .collect();
            let rc = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout_ms) };
            if rc < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(rc > 0)
        }
        #[cfg(not(unix))]
        {
            let _ = timeout_ms;
            Ok(false)
        }
    }
    fn watch_handles(&self) -> Vec<Box<dyn HostHandle>> {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            self.listeners
                .iter()
                .map(|l| Box::new(BorrowedFdHandle::new(l.as_raw_fd())) as Box<dyn HostHandle>)
                .collect()
        }
        #[cfg(not(unix))]
        {
            Vec::new()
        }
    }
    fn socket_error(&mut self) -> Option<std::io::Error> {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            if let Some(l) = self.listeners.first() {
                return getsockopt_error(l.as_raw_fd());
            }
        }
        None
    }
    fn keepalive(&self) -> std::io::Result<bool> {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            if let Some(l) = self.listeners.first() {
                return getsockopt_bool(l.as_raw_fd(), libc::SOL_SOCKET, libc::SO_KEEPALIVE);
            }
        }
        Ok(false)
    }
    fn set_keepalive(&mut self, enable: bool) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            for l in &self.listeners {
                setsockopt_bool(l.as_raw_fd(), libc::SOL_SOCKET, libc::SO_KEEPALIVE, enable)?;
            }
        }
        #[cfg(not(unix))]
        {
            let _ = enable;
        }
        Ok(())
    }
    fn nodelay(&self) -> std::io::Result<bool> {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            if let Some(l) = self.listeners.first() {
                return getsockopt_bool(l.as_raw_fd(), libc::IPPROTO_TCP, libc::TCP_NODELAY);
            }
        }
        Ok(false)
    }
    fn set_nodelay(&mut self, enable: bool) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            for l in &self.listeners {
                setsockopt_bool(l.as_raw_fd(), libc::IPPROTO_TCP, libc::TCP_NODELAY, enable)?;
            }
        }
        #[cfg(not(unix))]
        {
            let _ = enable;
        }
        Ok(())
    }
}

#[cfg(all(feature = "std", unix))]
fn poll_once(fd: std::os::fd::RawFd, events: std::os::raw::c_short, timeout_ms: i32) -> i32 {
    let mut pfd = libc::pollfd {
        fd,
        events,
        revents: 0,
    };
    unsafe { libc::poll(&mut pfd as *mut _, 1, timeout_ms) }
}

#[cfg(all(feature = "std", unix))]
fn getsockopt_error(fd: std::os::fd::RawFd) -> Option<std::io::Error> {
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
        Some(std::io::Error::from_raw_os_error(err))
    } else {
        None
    }
}

#[cfg(all(feature = "std", unix))]
fn getsockopt_bool(
    fd: std::os::fd::RawFd,
    level: libc::c_int,
    optname: libc::c_int,
) -> std::io::Result<bool> {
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
        Err(std::io::Error::last_os_error())
    } else {
        Ok(val != 0)
    }
}

#[cfg(all(feature = "std", unix))]
fn setsockopt_bool(
    fd: std::os::fd::RawFd,
    level: libc::c_int,
    optname: libc::c_int,
    enable: bool,
) -> std::io::Result<()> {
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
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(all(feature = "std", unix))]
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

#[cfg(all(feature = "std", unix))]
fn bind_fd(fd: i32, addr: &std::net::SocketAddr) -> std::io::Result<()> {
    let (ss, len) = sockaddr_storage(addr);
    let rc = unsafe { libc::bind(fd, std::ptr::addr_of!(ss) as *const libc::sockaddr, len) };
    if rc < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Resolve local bind address for `-myaddr`/`-myport`: wildcard of target's
/// family when only myport is given; resolved myaddr in matching family.
#[cfg(all(feature = "std", unix))]
fn client_bind_addr(
    target: &std::net::SocketAddr,
    myaddr: Option<&str>,
    myport: Option<i32>,
) -> std::io::Result<Option<std::net::SocketAddr>> {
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
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "no address for host",
        ));
    }
    Ok(Some(if want_v4 {
        std::net::SocketAddr::from(([0, 0, 0, 0], bind_port))
    } else {
        std::net::SocketAddr::from(([0u16; 8], bind_port))
    }))
}

/// unix: socket() + nonblocking connect() (EINPROGRESS starts async connect).
#[cfg(all(feature = "std", unix))]
fn native_async_connect(
    host: &str,
    port: u16,
    opts: &NetConnectOptions,
) -> std::io::Result<std::net::TcpStream> {
    use std::os::fd::FromRawFd;
    let myaddr = opts.myaddr.as_deref();
    let myport = opts.myport;
    let addrs: Vec<std::net::SocketAddr> =
        std::net::ToSocketAddrs::to_socket_addrs(&(host, port))?.collect();
    if addrs.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "no address for host",
        ));
    }
    let mut last_err: Option<std::io::Error> = None;
    for addr in addrs {
        let bind_addr = client_bind_addr(&addr, myaddr, myport)?;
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
            return Err(std::io::Error::last_os_error());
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
            if let Err(e) = bind_fd(fd, ba) {
                unsafe { libc::close(fd) };
                return Err(e);
            }
        }
        let (ss, len) = sockaddr_storage(&addr);
        let rc = unsafe { libc::connect(fd, std::ptr::addr_of!(ss) as *const libc::sockaddr, len) };
        if rc < 0 {
            let e = std::io::Error::last_os_error();
            if e.raw_os_error() != Some(libc::EINPROGRESS) {
                unsafe { libc::close(fd) };
                last_err = Some(e);
                continue;
            }
        }
        return Ok(unsafe { std::net::TcpStream::from_raw_fd(fd) });
    }
    Err(last_err.unwrap_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::NotFound, "no address for host")
    }))
}

/// unix blocking client connect with explicit local bind.
#[cfg(all(feature = "std", unix))]
fn native_sync_connect(
    host: &str,
    port: u16,
    opts: &NetConnectOptions,
) -> std::io::Result<std::net::TcpStream> {
    use std::os::fd::FromRawFd;
    let myaddr = opts.myaddr.as_deref();
    let myport = opts.myport;
    let addrs: Vec<std::net::SocketAddr> =
        std::net::ToSocketAddrs::to_socket_addrs(&(host, port))?.collect();
    if addrs.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "no address for host",
        ));
    }
    let mut last_err: Option<std::io::Error> = None;
    for addr in addrs {
        let bind_addr = client_bind_addr(&addr, myaddr, myport)?;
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
            return Err(std::io::Error::last_os_error());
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
            if let Err(e) = bind_fd(fd, ba) {
                unsafe { libc::close(fd) };
                return Err(e);
            }
        }
        let (ss, len) = sockaddr_storage(&addr);
        let rc = unsafe { libc::connect(fd, std::ptr::addr_of!(ss) as *const libc::sockaddr, len) };
        if rc < 0 {
            let e = std::io::Error::last_os_error();
            unsafe { libc::close(fd) };
            last_err = Some(e);
            continue;
        }
        return Ok(unsafe { std::net::TcpStream::from_raw_fd(fd) });
    }
    Err(last_err.unwrap_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::NotFound, "no address for host")
    }))
}

#[cfg(all(feature = "std", unix))]
fn resolve_server_addrs(
    myaddr: Option<&str>,
    port: u16,
) -> std::result::Result<Vec<std::net::SocketAddr>, String> {
    use std::ffi::CString;
    let host_c = match myaddr {
        Some(h) if h != "*" => match CString::new(h) {
            Ok(c) => Some(c),
            Err(_) => return Err("couldn't open socket: invalid address".to_string()),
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
            std::io::Error::last_os_error().to_string()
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
    out.sort_by_key(|a| matches!(a, std::net::SocketAddr::V6(_)) as u8);
    Ok(out)
}

/// unix `socket -server`: one listener per address family (wildcard binds
/// v4+v6, partial failure degrades, port 0 synchronized across families).
#[cfg(all(feature = "std", unix))]
fn native_listen(
    myaddr: Option<&str>,
    port_n: u16,
    opts: &NetListenOptions,
) -> Result<Box<dyn NetListener>, NetOpenError> {
    let addrs = resolve_server_addrs(myaddr, port_n).map_err(NetOpenError::message)?;
    const MAXRETRY: usize = 10;
    let mut listeners: Vec<std::net::TcpListener> = Vec::new();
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
                    my_errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
                }
                continue;
            }
            unsafe {
                libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            }
            if opts.reuseaddr {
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
            if opts.reuseport {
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
            let mut sa = *sa;
            if port_n == 0 && chosenport != 0 {
                sa.set_port(chosenport);
            }
            let bind_rc = unsafe {
                {
                    let (ss, len) = sockaddr_storage(&sa);
                    libc::bind(fd, std::ptr::addr_of!(ss) as *const libc::sockaddr, len)
                }
            };
            if bind_rc < 0 {
                let e = std::io::Error::last_os_error();
                let raw = e.raw_os_error().unwrap_or(0);
                if port_n == 0 && chosenport != 0 && raw == libc::EADDRINUSE && retry < MAXRETRY {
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
            let backlog = if opts.backlog < 0 {
                libc::SOMAXCONN
            } else {
                opts.backlog
            };
            if unsafe { libc::listen(fd, backlog) } < 0 {
                let e = std::io::Error::last_os_error();
                if worst < 3 {
                    worst = 3;
                    my_errno = e.raw_os_error().unwrap_or(0);
                }
                unsafe { libc::close(fd) };
                continue;
            }
            let listener = unsafe {
                use std::os::fd::FromRawFd;
                std::net::TcpListener::from_raw_fd(fd)
            };
            listeners.push(listener);
        }
        if !need_retry {
            break;
        }
    }
    if listeners.is_empty() {
        return Err(NetOpenError::os(std::io::Error::from_raw_os_error(
            my_errno,
        )));
    }
    Ok(Box::new(NativeNetListener { listeners }))
}

/// 把继承的 std fd 包装为已连接流（Tcl_MakeFileChannel 的 AF_INET/AF_INET6
/// 判定；非 inet socket 返回 None）。只在 unix + std 提供。
#[cfg(all(unix, feature = "net"))]
pub(crate) fn wrap_std_inet_stream(fd: std::os::fd::RawFd) -> Option<Box<dyn NetStream>> {
    use std::os::fd::{BorrowedFd, FromRawFd, IntoRawFd};
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut st) } != 0 {
        return None;
    }
    if (st.st_mode & libc::S_IFMT) != libc::S_IFSOCK {
        return None;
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
        return None;
    }
    let family = ss.ss_family as i32;
    if family != libc::AF_INET && family != libc::AF_INET6 {
        return None;
    }
    let dup = (unsafe { BorrowedFd::borrow_raw(fd) })
        .try_clone_to_owned()
        .ok()?;
    let raw = dup.into_raw_fd();
    let stream = unsafe { std::net::TcpStream::from_raw_fd(raw) };
    Some(Box::new(NativeNetStream::connected(stream)))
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
    pub(crate) struct MockVfs {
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
        pub(crate) fn new() -> Self {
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
        let mut interp = crate::Interp::new_with_options(crate::interp::InterpOptions {
            mounts: vec![("/".to_string(), Box::new(vfs))],
            ..Default::default()
        })
        .expect("interp options");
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

#[cfg(all(test, feature = "net"))]
mod net_tests {
    use super::*;
    use std::sync::Arc;

    struct MockNet {
        connects: Arc<std::sync::Mutex<Vec<(String, u16)>>>,
        written: Arc<std::sync::Mutex<Vec<u8>>>,
    }

    struct MockStream {
        data: Vec<u8>,
        pos: usize,
        written: Arc<std::sync::Mutex<Vec<u8>>>,
    }

    impl NetStream for MockStream {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.pos >= self.data.len() {
                return Ok(0);
            }
            let n = buf.len().min(self.data.len() - self.pos);
            buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.written.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
        fn shutdown(&mut self) -> std::io::Result<()> {
            Ok(())
        }
        fn set_nonblocking(&mut self, _yes: bool) -> std::io::Result<()> {
            Ok(())
        }
        fn peer_addr(&self) -> std::io::Result<NetAddr> {
            Ok(NetAddr::numeric("127.0.0.9", 5555))
        }
        fn local_addr(&self) -> std::io::Result<NetAddr> {
            Ok(NetAddr::numeric("127.0.0.1", 1234))
        }
        fn close(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl HostNet for MockNet {
        fn connect(
            &self,
            host: &str,
            port: u16,
            _opts: &NetConnectOptions,
        ) -> Result<Box<dyn NetStream>, NetOpenError> {
            self.connects.lock().unwrap().push((host.to_string(), port));
            Ok(Box::new(MockStream {
                data: b"hello\n".to_vec(),
                pos: 0,
                written: Arc::clone(&self.written),
            }))
        }
        fn listen(
            &self,
            _host: Option<&str>,
            _port: u16,
            _opts: &NetListenOptions,
        ) -> Result<Box<dyn NetListener>, NetOpenError> {
            Err(NetOpenError::message("mock listen unsupported"))
        }
    }

    #[test]
    fn socket_commands_use_injected_net_and_child_shares_it() {
        let connects = Arc::new(std::sync::Mutex::new(Vec::new()));
        let written = Arc::new(std::sync::Mutex::new(Vec::new()));
        let net = MockNet {
            connects: Arc::clone(&connects),
            written: Arc::clone(&written),
        };
        let mut interp = crate::Interp::new_with_options(crate::interp::InterpOptions {
            mounts: vec![("/".to_string(), Box::new(NativeFs::new()))],
            net: Some(Box::new(net)),
        })
        .expect("interp options");
        let r = interp
            .eval(
                r#"
            set s [socket mock 1234]
            set line [gets $s]
            puts -nonewline $s pong
            flush $s
            set peer [fconfigure $s -peername]
            list $line $peer
            "#,
            )
            .expect("mock net eval");
        assert_eq!(r.as_str(), "hello {127.0.0.9 127.0.0.9 5555}");
        assert_eq!(&written.lock().unwrap()[..], b"pong");
        assert_eq!(&connects.lock().unwrap()[..], &[("mock".to_string(), 1234)]);
        interp.eval("interp create child").expect("create child");
        let r = interp
            .eval("child eval {set s [socket mock 1234]; gets $s}")
            .expect("child mock socket");
        assert_eq!(r.as_str(), "hello");
        assert_eq!(connects.lock().unwrap().len(), 2);
    }

    #[cfg(feature = "std")]
    #[test]
    fn host_fs_fd_fs_routes_redirects_through_leaf() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("rtcl-fd-fs-{stamp}"));
        std::fs::create_dir_all(&root).unwrap();
        let fs = std::rc::Rc::new(NativeFs::with_root(&root));
        let fdfs = HostFsFdFs::new(fs);
        let mut out = fdfs.open("/redirected.txt", FdMode::Write).unwrap();
        assert_eq!(out.write(b"vfs").unwrap(), 3);
        out.close().unwrap();
        assert_eq!(std::fs::read(root.join("redirected.txt")).unwrap(), b"vfs");
        let mut inp = fdfs.open("/redirected.txt", FdMode::Read).unwrap();
        let mut buf = [0u8; 8];
        assert_eq!(inp.read(&mut buf).unwrap(), 3);
        assert_eq!(&buf[..3], b"vfs");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn native_fs_with_root_keeps_leaf_paths_below_root() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("rtcl-native-root-{stamp}"));
        std::fs::create_dir_all(&root).unwrap();
        let leaf = NativeFs::with_root(&root);
        let table = MountTable::new(vec![("/mnt".to_string(), Box::new(leaf))]).unwrap();
        table.write_file_bytes("/mnt/a", b"one").unwrap();
        table.cd("/mnt").unwrap();
        table.write_file_bytes("b", b"two").unwrap();
        assert!(root.join("a").exists());
        assert!(root.join("b").exists());
        let direct = NativeFs::with_root(&root);
        direct.write_file_bytes("../escape", b"x").unwrap();
        assert!(
            root.join("escape").exists(),
            ".. is clamped at the leaf root"
        );
        assert_eq!(table.read_file("/mnt/a").unwrap(), "one");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn mount_table_multiple_vfs_prefixes() {
        use super::vfs_tests::MockVfs;
        let a = MockVfs::new();
        let b = MockVfs::new();
        let table = MountTable::new(vec![
            ("/a".to_string(), Box::new(a.clone())),
            ("/b".to_string(), Box::new(b.clone())),
        ])
        .expect("mount table");
        table.write_file_bytes("/a/x", b"one").unwrap();
        table.write_file_bytes("/b/x", b"two").unwrap();
        assert_eq!(table.read_file("/a/x").unwrap(), "one");
        assert_eq!(table.read_file("/b/x").unwrap(), "two");
        let mut root = table.list_dir("/").unwrap();
        root.sort();
        assert_eq!(root, vec!["a".to_string(), "b".to_string()]);
        assert!(table.is_dir("/a"));
        assert!(table.stat_full("/a", true).unwrap().is_dir);
        assert!(table.stat_full("/b/x", true).unwrap().is_file);
        table.cd("/a").unwrap();
        assert_eq!(table.pwd(), "/a");
        table.write_file_bytes("y", b"rel").unwrap();
        assert_eq!(table.read_file("/a/y").unwrap(), "rel");
        assert!(table.rename("/a/x", "/b/x").is_err());
        table.copy("/a/x", "/b/copy").unwrap();
        assert_eq!(table.read_file("/b/copy").unwrap(), "one");
        assert!(table.delete("/a").is_err());
        assert_eq!(table.mounts(), vec!["/a".to_string(), "/b".to_string()]);
        assert!(table.umount("/a").is_some());
        assert_eq!(
            table.pwd(),
            "/",
            "umount falls virtual cwd back to a live prefix"
        );
        assert!(!table.exists("/a/x"));
        assert_eq!(table.read_file("/b/x").unwrap(), "two");
        // Interp accepts multiple mounts simultaneously.
        let c = MockVfs::new();
        let d = MockVfs::new();
        let mut interp = crate::Interp::new_with_options(crate::interp::InterpOptions {
            mounts: vec![
                ("/c".to_string(), Box::new(c.clone())),
                ("/d".to_string(), Box::new(d.clone())),
            ],
            ..Default::default()
        })
        .expect("interp mounts");
        let out = interp
            .eval(
                "set f [open /c/z w]; puts -nonewline $f hi; close $f; \
                 set g [open /d/z w]; puts -nonewline $g bye; close $g; \
                 list [file exists /c/z] [file exists /d/z]",
            )
            .unwrap();
        assert_eq!(out.as_str(), "1 1");
        let _ = (c, d);
    }
}
