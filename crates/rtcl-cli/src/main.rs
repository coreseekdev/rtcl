//! rtcl — Tcl 9.1 兼容解释器的原生 CLI。调用契约 = tclMain.c（9.1）：
//! 只认 `-encoding NAME [FILE]` 与位置参数（脚本 + 其余进 argv）；
//! 其余一切 `-x` 词进 argv、无脚本时读 stdin；无脚本 source
//! `~/.tclshrc`（tcl_rcFileName）；非 tty stdin 不回显结果；脚本跑完
//! 求值 `exit %d`（X1，ARCH-TODO 第二轮审查 N1）。

use rtcl_core::{Error, Interp, Value};
#[cfg(not(target_family = "wasm"))]
use rustyline::error::ReadlineError;
#[cfg(not(target_family = "wasm"))]
use rustyline::history::DefaultHistory;
#[cfg(not(target_family = "wasm"))]
use rustyline::{CompletionType, Config, EditMode, Editor};
use std::path::{Path, PathBuf};

mod repl;

#[cfg(all(target_os = "linux", feature = "jemalloc"))]
#[global_allocator]
static GLOBAL: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

#[cfg(all(
    feature = "alloc-stats",
    not(all(target_os = "linux", feature = "jemalloc"))
))]
use alloc_probe as alloc_counter;

#[cfg(all(
    feature = "alloc-stats",
    not(all(target_os = "linux", feature = "jemalloc"))
))]
#[global_allocator]
static GLOBAL: alloc_probe::CountingAlloc = alloc_probe::CountingAlloc;

/// 解释器会话：进程结束时**放弃**（而非关闭）通道——收尾的管道通道
/// 会等子进程，而 tclsh 的退出不等待（子进程读 EOF / 下次写吃 SIGPIPE）。
struct Session(Interp);

impl Drop for Session {
    fn drop(&mut self) {
        // TIP#398：退出冲刷只对阻塞通道（非阻塞丢弃，不阻塞/不报错）。
        self.0.flush_on_exit();
        self.0.abandon_channels();
    }
}

impl std::ops::Deref for Session {
    type Target = Interp;
    fn deref(&self) -> &Interp {
        &self.0
    }
}

impl std::ops::DerefMut for Session {
    fn deref_mut(&mut self) -> &mut Interp {
        &mut self.0
    }
}

fn seed_args(interp: &mut Interp, args: &[String], interactive: bool) {
    let _ = interp.eval(&format!(
        "set argc {} ; set argv [list {}] ; set tcl_interactive {}",
        args.len(),
        tcl_list_quote(args),
        u8::from(interactive)
    ));
}

fn exit_zero(interp: &mut Session) -> Result<(), TopExit> {
    match interp.eval("exit 0") {
        Ok(_) => Ok(()),
        Err(e) => {
            let e = interp.decode_toplevel_flow(e);
            if e.is_exit() {
                Err(TopExit(repl::exit_code_of(&e)))
            } else {
                Ok(())
            }
        }
    }
}

fn new_interp() -> Session {
    // 原生栈量规预算按承载线程设定：基准 6MB（OS 默认主线程栈 8MB，
    // 留 2MB 余量）——复合重入链的栈防线（ARCH-DEPTH-ACCOUNTING §4.1）。
    let mut interp = Interp::new();
    interp.register_builtin_bytecode_modules();
    rtcl_oo::register_and_load(&mut interp).expect("load built-in runtime oo module");
    interp.set_stack_budget(stack_budget());
    if std::env::var_os("RTCL_RAW_STRINGS").is_some_and(|v| !v.is_empty() && v != "0") {
        interp.set_raw_strings(true);
    }
    #[cfg(feature = "net")]
    {
        rtcl_native::net::install(&mut interp);
    }
    trim_boot_heap();
    Session(interp)
}

/// 启动峰值后的空闲堆页归还 OS（glibc malloc_trim）：bootstrap 期大量
/// 临时编译/解析分配释放后落回大空闲块，整页归还降低常驻 RSS。
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn trim_boot_heap() {
    unsafe extern "C" {
        fn malloc_trim(pad: usize) -> i32;
    }
    unsafe {
        malloc_trim(0);
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn trim_boot_heap() {}

/// 栈量规预算：基准 6MB，RLIMIT_STACK 收缩时取 min(基准, rlim_cur −
/// 2MB)、下限 512KB；unlimited/读取失败保持基准。
#[cfg(unix)]
fn stack_budget() -> usize {
    const BASE: usize = 6 * 1024 * 1024;
    const HEADROOM: u64 = 2 * 1024 * 1024;
    const FLOOR: usize = 512 * 1024;
    let mut rl = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    if unsafe { libc::getrlimit(libc::RLIMIT_STACK, &mut rl) } == 0
        && rl.rlim_cur != libc::RLIM_INFINITY
        && rl.rlim_cur > HEADROOM
    {
        return BASE
            .min(rl.rlim_cur as usize - HEADROOM as usize)
            .max(FLOOR);
    }
    if unsafe { libc::getrlimit(libc::RLIMIT_STACK, &mut rl) } == 0
        && rl.rlim_cur != libc::RLIM_INFINITY
    {
        return FLOOR;
    }
    BASE
}

/// 非 unix（rtcl-cli 仅原生目标构建）：保持基准。
#[cfg(not(unix))]
fn stack_budget() -> usize {
    6 * 1024 * 1024
}

/// 解析结果（tclMain.c 契约）：`-encoding NAME [FILE]` + 位置参数。
/// 一切其余 `-x` 词（含 `--`）= argv（tclsh 的参数空间语义——X1/N1）。
struct Cli {
    encoding: Option<String>,
    script: Option<String>,
    script_args: Vec<String>,
    stdin_args: Vec<String>,
}

fn parse_cli(args: &[String]) -> Cli {
    // tclMain.c :318-332 逐字：只看前三个参数——
    //   `argc>=3 && argv[1]=="-encoding" && argv[3][0]!='-'`
    //   → 脚本 = argv[3]、编码 = argv[2]（三参形）；
    //   `argv[1][0] != '-'` → 脚本 = argv[1]（仅首个位置参数）。
    // 其余一切参数**按剩余序留在 argv**（tclsh 的参数空间语义——
    // 后置位置参数不升格为脚本，A3/A5/A6 钉形）。
    let mut cli = Cli {
        encoding: None,
        script: None,
        script_args: Vec::new(),
        stdin_args: Vec::new(),
    };
    if args.len() >= 3 && args[0] == "-encoding" && !args[2].starts_with('-') {
        cli.encoding = Some(args[1].clone());
        cli.script = Some(args[2].clone());
        cli.script_args = args[3..].to_vec();
        return cli;
    }
    if !args.is_empty() && !args[0].starts_with('-') {
        cli.script = Some(args[0].clone());
        cli.script_args = args[1..].to_vec();
        return cli;
    }
    cli.stdin_args = args.to_vec();
    cli
}

fn main() {
    use std::io::IsTerminal;
    let raw: Vec<String> = std::env::args().collect();
    let cli = parse_cli(&raw[1..]);

    // RTCL_DIAG 环境变量（诊断模式；CLI 不新增旗标以保 tclsh argv 契约，
    // X1 裁定：旗标占 tclsh 参数空间 → 移除，env 承载）。
    if std::env::var_os("RTCL_DIAG").is_some_and(|v| !v.is_empty() && v != "0") {
        rtcl_core::interp::set_diagnostic_mode(true);
    }

    let interactive = std::io::stdin().is_terminal();
    let result = (|| {
        if let Some(ref path) = cli.script {
            run_script(Path::new(path), cli.encoding.as_deref(), &cli.script_args)
        } else {
            run_main_loop(
                interactive,
                cli.encoding.as_deref(),
                &cli.stdin_args,
                &raw[0],
            )
        }
    })();

    #[cfg(all(
        feature = "alloc-stats",
        not(all(target_os = "linux", feature = "jemalloc"))
    ))]
    alloc_counter::print_stats_if_env("RTCL_ALLOC_STATS");

    match result {
        Ok(()) => {}
        Err(TopExit(code)) => std::process::exit(code),
    }
}

/// 顶层出口（exit N 的携带形）——错误路径直接进程退出。
struct TopExit(i32);

fn finish_interp(interp: Session, code: i32) -> ! {
    drop(interp);
    alloc_stats_exit(code)
}

fn read_fail(interp: Session, path: &str, msg: &str) -> ! {
    eprintln!("couldn't read file \"{}\": {}", path, msg);
    finish_interp(interp, 1)
}

/// 脚本模式（tclMain.c `Tcl_FSEvalFileEx` 语义）：读文件（-encoding 或
/// 缺省 utf-8，`\x1A` 为文件尾标记）、argv0/argc/argv/tcl_interactive
/// 种子、不 source tclshrc、错误 = 完整 errorInfo 落 stderr + rc 1、
/// 跑完求值 `exit 0`（重定义的 exit 会再被调一次）。
fn run_script(path: &Path, encoding: Option<&str>, script_args: &[String]) -> Result<(), TopExit> {
    let mut interp = new_interp();
    // tclsh 的 `history` 只在 stdin/交互运行注册（oo4 p8 钉形）。
    interp.drop_stdin_history();

    let path_s = path.to_string_lossy().to_string();
    interp.set_script_name(&path_s);
    interp.set_argv0(&path_s);
    seed_args(&mut interp, script_args, false);

    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            // oracle 文案（Tcl_FSEvalFileEx 的 POSIX 错误原文）。
            let msg = match e.kind() {
                std::io::ErrorKind::NotFound => "no such file or directory".to_string(),
                std::io::ErrorKind::IsADirectory => "is a directory".to_string(),
                std::io::ErrorKind::PermissionDenied => "permission denied".to_string(),
                _ => e.to_string(),
            };
            read_fail(interp, &path_s, &msg);
        }
    };
    let enc = encoding.unwrap_or("utf-8");
    let script = match decode_script(&bytes, enc) {
        Ok(s) => s,
        Err(msg) => read_fail(interp, &path_s, &msg),
    };
    // \x1A（^Z）= 文件结束标记：其后的内容不执行（E5）。
    let script = match script.find('\u{1a}') {
        Some(p) => script[..p].to_string(),
        None => script,
    };

    // 文件执行语境（tclsh TclNREvalFile → TclEvalEx 逐命令）。
    interp.arm_file_script();
    let result = interp.eval(&script);

    match finish_toplevel(&mut interp, result, &path_s) {
        FlowEnd::Exit(code) => finish_interp(interp, code),
        FlowEnd::Quiet => {
            // 跑完：tclMain.c:608 求值 `exit %d`（重定义的 exit 再被调）。
            if let Err(TopExit(code)) = exit_zero(&mut interp) {
                finish_interp(interp, code);
            }
            alloc_stats_exit(0);
        }
        FlowEnd::Error(report) => {
            // Tcl_Main writes errorInfo through the interpreter's stderr
            // channel: `close stderr` in the script leaves the output
            // empty (main-3.3).
            interp.std_channel_write("stderr", &format!("{}\n", report));
            finish_interp(interp, 1);
        }
    }
}

/// 统一进程出口：alloc-stats 计数构建在**脚本模式**的三条
/// `process::exit` 直落臂上也出 `ALLOC_STATS`（run_script 不回落到
/// main 尾部的 `print_stats_if_env`——那是主循环路径专属）。零
/// feature 构建下 cfg 剥离为裸 `exit`，字节面不变。
fn alloc_stats_exit(code: i32) -> ! {
    #[cfg(all(
        feature = "alloc-stats",
        not(all(target_os = "linux", feature = "jemalloc"))
    ))]
    alloc_counter::print_stats_if_env("RTCL_ALLOC_STATS");
    std::process::exit(code)
}

/// 主循环模式（无脚本）：argv0 = 二进制路径、argc/argv = 其余参数、
/// tcl_interactive = tty；source `~/.tclshrc`（tcl_rcFileName——tty 与
/// 否都做）；tty = 交互壳（提示符/回显/点命令），非 tty = 静默求值循
/// 环（不回显结果、错误落 stderr 继续）；收尾求值 `exit 0`。
fn run_main_loop(
    interactive: bool,
    encoding: Option<&str>,
    stdin_args: &[String],
    bin_path: &str,
) -> Result<(), TopExit> {
    let mut interp = new_interp();
    // X7（oracle 钉形 2026-12-07）：stdin/交互模式 boot 即有
    // auto_index（init.tcl 交互装载面——文件模式不建，见
    // seed_interactive_auto_index）。
    interp.seed_interactive_auto_index();
    interp.lock_std_channel_encodings();

    let bin_s = bin_path.to_string();
    interp.set_argv0(&bin_s);
    seed_args(&mut interp, stdin_args, interactive);

    // ~/.tclshrc（tcl_rcFileName）——无脚本时 source（tty 与否都做，
    // tclMain.c:431 Tcl_SourceRCFile）。波浪按 $HOME 展开；错误打印
    // 后继续（Tcl_SourceRCFile 语义）。
    if let Ok(rc) = interp.eval("set ::tcl_rcFileName") {
        let mut rc_path = rc.as_str().to_string();
        if rc_path.starts_with('~') {
            if let Some(home) = std::env::var_os("HOME") {
                rc_path = format!("{}{}", home.to_string_lossy(), &rc_path[1..]);
            }
        }
        if !rc_path.is_empty() {
            if let Ok(bytes) = std::fs::read(&rc_path) {
                let enc = encoding.unwrap_or("utf-8");
                if let Ok(body) = decode_script(&bytes, enc) {
                    if let Err(e) = interp.eval(&body) {
                        let e = interp.decode_toplevel_flow(e);
                        eprintln!("{}", e);
                    }
                }
            }
        }
    }

    if interactive {
        interp.link_tcl_interactive(true);
        run_interactive(&mut interp)
    } else {
        interp.link_tcl_interactive(false);
        run_tcl_main_loop(&mut interp, encoding)
    }
}

/// 交互壳（tty）：提示符（tcl_prompt1/tcl_prompt2 脚本优先，缺省
/// `% ` / `... `）、结果回显、错误落 stderr 继续、点命令（rtcl 便利
/// 面，::rtcl:: 扩展在席时启用）。
#[cfg(not(target_family = "wasm"))]
fn run_interactive(interp: &mut Session) -> Result<(), TopExit> {
    let ext_on = interp
        .eval("info commands ::rtcl::*")
        .map(|v| !v.as_str().is_empty())
        .unwrap_or(false);

    let config = Config::builder()
        .history_ignore_space(true)
        .completion_type(CompletionType::List)
        .edit_mode(EditMode::Emacs)
        .build();
    let mut rl: Editor<(), DefaultHistory> = Editor::with_config(config).map_err(|_| TopExit(1))?;
    let mut input = repl::ReplInput::new();

    loop {
        // tcl_interactive 运行期归零（N1 #14）：提示符与回显关闭。
        let live = interp
            .eval("set tcl_interactive")
            .map(|v| v.as_str() != "0")
            .unwrap_or(true);
        let prompt = if !live {
            String::new()
        } else if input.is_empty() {
            prompt_script(interp, "tcl_prompt1", "% ")
        } else {
            prompt_script(interp, "tcl_prompt2", "... ")
        };
        let line = match rl.readline(&prompt) {
            Ok(l) => l,
            Err(ReadlineError::Interrupted) => {
                // ^C：放弃当前输入，壳继续（REPL-PARITY 记录的 rtcl 分
                // 歧——tclsh 8.6 直接退出；按 9.1 复裁前的既有行为）。
                input.clear();
                continue;
            }
            Err(ReadlineError::Eof) => return Ok(()),
            Err(_) => return Err(TopExit(1)),
        };
        if input.is_empty() && live && ext_on {
            let handled = match line.trim() {
                ".exit" | ".quit" => return Ok(()),
                ".help" => {
                    print_help();
                    true
                }
                ".vars" => {
                    show_vars(interp);
                    true
                }
                ".commands" => {
                    show_commands(interp);
                    true
                }
                ".history" => {
                    show_history(&rl);
                    true
                }
                _ => false,
            };
            if handled {
                continue;
            }
        }
        match input.feed_with_options(
            &line,
            rtcl_parser::ParseOptions {
                raw_strings: interp.raw_strings(),
            },
        ) {
            None => continue,
            Some(script) => {
                if live {
                    let _ = rl.add_history_entry(&script);
                }
                match eval_interactive(interp, &script, live) {
                    Ok(()) => {}
                    Err(code) => return Err(TopExit(code)),
                }
            }
        }
    }
}

/// wasm 目标交互壳：不依赖 rustyline（无终端行编辑），复用 Tcl main
/// loop 的提示符/续行/回显语义。
#[cfg(target_family = "wasm")]
fn run_interactive(interp: &mut Session) -> Result<(), TopExit> {
    run_tcl_main_loop(interp, None)
}

/// 提示符：tcl_prompt1/tcl_prompt2 脚本在席 → 求值（其 puts 自写提
/// 示符），返回空串；缺省回退字面（tclsh 的 `% ` / `... `）。
fn prompt_script(interp: &mut Interp, var: &str, default: &str) -> String {
    match interp.eval(&format!("info exists {}", var)) {
        Ok(v) if v.as_str() == "1" => {
            let _ = interp.eval(var);
            String::new()
        }
        _ => default.to_string(),
    }
}

/// Optional REPL bytecode session log (`RTCL_BC_STREAM` path): top-level
/// inputs are appended as `RTBS` v1 unit frames; existing prefix bytes are
/// preserved across writes/restarts.
fn bc_stream_path() -> Option<PathBuf> {
    std::env::var_os("RTCL_BC_STREAM")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn eval_user_script(interp: &mut Interp, script: &str) -> Result<Value, Error> {
    let Some(path) = bc_stream_path() else {
        return interp.eval(script);
    };
    let mut stream = std::fs::read(&path).unwrap_or_default();
    let r = interp.eval_record_stream(script, &mut stream);
    if !stream.is_empty() {
        let _ = std::fs::write(&path, &stream);
    }
    r
}

/// 交互求值：结果回显（非空）、错误裸消息落 stderr、控制流文本按形
/// 回显；`silent`（tcl_interactive=0 运行期归零）时不回显结果。
fn eval_interactive(interp: &mut Interp, script: &str, echo: bool) -> Result<(), i32> {
    match eval_user_script(interp, script) {
        Ok(result) => {
            if echo && !result.is_empty() {
                println!("{}", result);
            }
            Ok(())
        }
        Err(e) => {
            let e = interp.decode_toplevel_flow(e);
            if e.is_exit() {
                return Err(repl::exit_code_of(&e));
            }
            if let Some(text) = repl::control_flow_text(&e) {
                if echo && !text.is_empty() {
                    if e.is_return() {
                        println!("{}", text);
                    } else {
                        eprintln!("{}", text);
                    }
                }
                return Ok(());
            }
            eprintln!("{}", e);
            Ok(())
        }
    }
}

/// Tcl_Main stdin command loop (tclMain.c :445-534) — the same loop for
/// tty and non-tty stdin: prompts/echo follow the live linked
/// `tcl_interactive` boolean; non-tty starts silent, and a script that
/// sets `tcl_interactive 1` starts prompt/echo mid-stream (main-6.x).
fn run_tcl_main_loop(interp: &mut Session, _encoding: Option<&str>) -> Result<(), TopExit> {
    let mut input = repl::ReplInput::new();
    let mut prompt = MainPrompt::Start;
    loop {
        let live = interp.tcl_interactive_live();
        if !interp.stdin_channel_open() {
            break;
        }
        if live && prompt != MainPrompt::None {
            issue_prompt(interp, prompt);
            prompt = MainPrompt::None;
            // A prompt script may close stdin (main-6.3): re-fetch the std
            // channel before reading.
            if !interp.stdin_channel_open() {
                break;
            }
        }
        match interp.read_script_line_stdin_state() {
            Ok(rtcl_core::interp::StdinRead::Line(line)) => {
                // Line-internal \x1A: truncate and finish the loop (file /
                // channel EOF marker semantics preserved from the old loop).
                let (content, eof_after) = match line.find('\u{1a}') {
                    Some(p) => (&line[..p], true),
                    None => (line.as_str(), false),
                };
                match input.feed_tcl_main_with_options(
                    content,
                    rtcl_parser::ParseOptions {
                        raw_strings: interp.raw_strings(),
                    },
                ) {
                    None => {
                        prompt = MainPrompt::Continue;
                        if eof_after {
                            break;
                        }
                    }
                    Some(script) => {
                        prompt = MainPrompt::Start;
                        eval_mainloop_script(interp, &script)?;
                        if eof_after {
                            break;
                        }
                    }
                }
            }
            Ok(rtcl_core::interp::StdinRead::Blocked) => {
                // Non-blocking stdin with no data yet: Tcl_Main retries
                // (main-5.2).  Yield briefly instead of spinning hot.
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Ok(rtcl_core::interp::StdinRead::Eof) => break,
            Err(_) => break,
        }
    }
    finish_stdin_exit(interp)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MainPrompt {
    Start,
    Continue,
    None,
}

/// Tcl_Main Prompt(): resolve tcl_prompt1/tcl_prompt2 from the global
/// scope; absent → default `% ` for primary (none for continuation); a
/// failing prompt script appends `(script that generates prompt)` to
/// ::errorInfo, writes the result message to stderr and falls back to the
/// default prompt.  Always flushes stdout afterward.
fn issue_prompt(interp: &mut Session, state: MainPrompt) {
    let var = if state == MainPrompt::Continue {
        "tcl_prompt2"
    } else {
        "tcl_prompt1"
    };
    let script = interp
        .get_var(&format!("::{}", var))
        .ok()
        .map(|v| v.as_str().to_string());
    let mut default_prompt = true;
    if let Some(script) = script {
        default_prompt = false;
        if let Err(e) = interp.eval(&script) {
            let e = interp.decode_toplevel_flow(e);
            let mut info = interp.error_report_mainloop(&e);
            info.push_str("\n    (script that generates prompt)");
            let _ = interp.set_var("::errorInfo", Value::from_str(&info));
            interp.std_channel_write("stderr", &format!("{}\n", e));
            default_prompt = true;
        }
    }
    if default_prompt && state == MainPrompt::Start {
        interp.std_channel_write("stdout", "% ");
    }
    interp.std_channel_flush("stdout");
}

/// One stdin-loop command evaluation: echo a non-empty result to stdout
/// while live (interactive tty); errors record ::errorInfo and print the
/// bare result message to stderr, continuing the loop (main-5.6).
fn eval_mainloop_script(interp: &mut Session, script: &str) -> Result<(), TopExit> {
    match eval_user_script(&mut interp.0, script) {
        Ok(result) => {
            if interp.tcl_interactive_live() && !result.is_empty() {
                let out = format!("{}\n", result.as_str());
                interp.std_channel_write("stdout", &out);
            }
            Ok(())
        }
        Err(e) => {
            let e = interp.decode_toplevel_flow(e);
            if e.is_exit() {
                return Err(TopExit(repl::exit_code_of(&e)));
            }
            let report = interp.error_report_mainloop(&e);
            let _ = interp.set_var("::errorInfo", Value::from_str(&report));
            interp.std_channel_write("stderr", &format!("{}\n", e));
            Ok(())
        }
    }
}

/// EOF/exit end of the stdin loop: evaluate `exit 0` (tclMain.c :608;
/// a redefined exit sees the call).
fn finish_stdin_exit(interp: &mut Session) -> Result<(), TopExit> {
    exit_zero(interp)
}

enum FlowEnd {
    /// `exit N`（穿透解码后的携带码）。
    Exit(i32),
    /// 正常完成 / return（rc 0、静默）。
    Quiet,
    /// 错误（完整 errorInfo 报告文本，调用方落 stderr + rc 1）。
    Error(String),
}

fn finish_toplevel(interp: &mut Session, result: Result<Value, Error>, file: &str) -> FlowEnd {
    let e = match result {
        Ok(_) => return FlowEnd::Quiet,
        Err(e) => e,
    };
    let e = interp.decode_toplevel_flow(e);
    if e.is_exit() {
        return FlowEnd::Exit(repl::exit_code_of(&e));
    }
    if e.is_return() {
        return FlowEnd::Quiet;
    }
    FlowEnd::Error(interp.error_report(&e, file))
}

/// 脚本字节 → 文本（-encoding / 缺省 utf-8）。未知编码 = oracle 的
/// `unknown encoding "x"` 文案。
fn decode_script(bytes: &[u8], enc: &str) -> Result<String, String> {
    let lower = enc.to_ascii_lowercase().replace('-', "");
    match lower.as_str() {
        "utf8" | "unicode" => Ok(String::from_utf8_lossy(bytes).into_owned()),
        "iso88591" | "latin1" | "cp1252" => Ok(bytes.iter().map(|&b| b as char).collect()),
        "ascii" => Ok(bytes
            .iter()
            .map(|&b| if b < 0x80 { b as char } else { '\u{fffd}' })
            .collect()),
        _ => Err(format!("unknown encoding \"{}\"", enc)),
    }
}

/// Tcl 列表字面引述（argv 种子用——词内空格/特殊字符按 tclsh 列表
/// 规则加括）。
fn tcl_list_quote(words: &[String]) -> String {
    words
        .iter()
        .map(|w| rtcl_core::value::tcl_quote(w))
        .collect::<Vec<_>>()
        .join(" ")
}

fn print_help() {
    print!("{}", include_str!("help.txt"));
}

fn show_info(interp: &mut Interp, script: &str) {
    match interp.eval(script) {
        Ok(v) => println!("{}", v),
        Err(e) => eprintln!("{}", e),
    }
}

fn show_vars(interp: &mut Interp) {
    show_info(interp, "lsort [info globals]");
}

fn show_commands(interp: &mut Interp) {
    show_info(interp, "lsort [info commands]");
}

#[cfg(not(target_family = "wasm"))]
fn show_history(rl: &Editor<(), DefaultHistory>) {
    for (i, entry) in rl.history().iter().enumerate() {
        println!("{: >5}  {}", i + 1, entry);
    }
}
