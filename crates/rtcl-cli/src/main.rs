//! rtcl - A lightweight Tcl-compatible scripting language

use clap::Parser;
use colored::Colorize;
use rtcl_core::Interp;
use rustyline::error::ReadlineError;
use rustyline::history::DefaultHistory;
use rustyline::{CompletionType, Config, EditMode, Editor};
use std::path::PathBuf;

// Native Tk runtime is linked only by the optional `tk` feature; importing
// it here also marks the optional dependency as used for cargo's lint.
#[cfg(feature = "tk")]
use rtcl_tk_runtime as _;

mod repl;

// D-40 后续的剖析基建（bench/profile-heap.sh）：jemalloc 全局分配器，
// 仅在 --features jemalloc 且 Linux 时启用。profiling feature 让
// jemalloc 以 --enable-prof 构建——运行期 MALLOC_CONF="prof:true,..."
// 即可出堆快照，jeprof 折叠后接 FlameGraph。默认构建零影响。
#[cfg(all(target_os = "linux", feature = "jemalloc"))]
#[global_allocator]
static GLOBAL: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

#[cfg(all(feature = "alloc-stats", not(all(target_os = "linux", feature = "jemalloc"))))]
use alloc_probe as alloc_counter;

#[cfg(all(feature = "alloc-stats", not(all(target_os = "linux", feature = "jemalloc"))))]
#[global_allocator]
static GLOBAL: alloc_probe::CountingAlloc = alloc_probe::CountingAlloc;

/// 构建解释器：`net` feature 下注入 native 宿主服务（rtcl-native 的
/// HostHttp 实现 + `__rtcl_http`/`__rtcl_http_cancel` 桥 + `http::*` 词表）。
/// The CLI's interpreter.  When a run ends — the script ran to its end,
/// `exit`, or an error — its channels are *abandoned*, not closed: a
/// closing pipe channel waits for its child, and leaving the process has
/// no reason to (`set f [open "|sleep 3"]` at the end of a script used to
/// hold the exit for those 3 seconds; tclsh's exit does not wait).  The
/// child reads EOF, or takes SIGPIPE on its next write.  A plain
/// interpreter dropped inside a live process still closes, and waits.
struct Session(Interp);

impl Drop for Session {
    fn drop(&mut self) {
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

fn new_interp() -> Session {
    // 原生栈量规预算按承载线程设定：基准 6MB（OS 默认主线程栈 8MB，
    // 留 2MB 余量）——复合重入链（::unknown + namespace eval + uplevel，
    // ~3–6KB/层实测）的栈防线（ARCH-DEPTH-ACCOUNTING §4.1）。小栈环境
    //（容器/CI 的 ulimit -s 收缩）读 RLIMIT_STACK 同步收缩——预算超出
    // 真实栈则量规永不先于溢出触发（review M3）。嵌入宿主在未知栈
    // 尺寸的线程上构造时保持默认 1MB。
    let mut interp = Interp::new();
    interp.set_stack_budget(stack_budget());
    #[cfg(feature = "net")]
    {
        rtcl_native::net::install(&mut interp);
    }
    Session(interp)
}

/// 栈量规预算：基准 6MB，RLIMIT_STACK 收缩时取 min(基准, rlim_cur −
/// 2MB)、下限 512KB；unlimited/读取失败保持基准。
#[cfg(unix)]
fn stack_budget() -> usize {
    const BASE: usize = 6 * 1024 * 1024;
    const HEADROOM: u64 = 2 * 1024 * 1024;
    const FLOOR: usize = 512 * 1024;
    let mut rl = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    if unsafe { libc::getrlimit(libc::RLIMIT_STACK, &mut rl) } == 0
        && rl.rlim_cur != libc::RLIM_INFINITY
        && rl.rlim_cur > HEADROOM
    {
        return BASE.min(rl.rlim_cur as usize - HEADROOM as usize).max(FLOOR);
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

#[derive(Parser, Debug)]
#[command(name = "rtcl", about, version)]
struct Args {
    /// Script file to execute
    #[arg(short, long)]
    file: Option<PathBuf>,

    /// Evaluate script string
    #[arg(short = 'c', long)]
    command: Option<String>,

    /// Interactive mode (REPL)
    #[arg(short = 'i', long)]
    interactive: bool,

    /// Quiet mode (don't print banner)
    #[arg(short = 'q', long)]
    quiet: bool,

    /// Run on the tree-walk engine only (bytecode off) — the CLI twin of
    /// the RTCL_NO_BYTECODE env var; a flag leaves the process env, and
    /// thus $env(*), untouched (env enumerations stay comparable).
    #[arg(long)]
    no_bytecode: bool,
}

fn main() {
    use std::io::IsTerminal;
    // Native rtcl is the failsafe interpreter branch — JIT execution is
    // exclusively enabled on Wasm targets (browser Wasm / WASI).
    let args = Args::parse();

    if args.no_bytecode {
        rtcl_core::interp::set_bytecode_disabled(true);
    }

    // 解释器工作在调用线程（OS 默认栈——嵌入脚本引擎同语义）。C39
    // 时代的 64MB 特设栈线程随树走查执行器（步骤 6e）退役：单引擎后
    // 各重入面实测 458–970B/层 × limit 1000 ≈ 0.5–1MB，OS 默认 8MB
    // 主线程栈余量充足；复合重入链的原生栈防线由栈量规承担
    //（ARCH-DEPTH-ACCOUNTING §4.1，预算 6MB = 8MB − 2MB 余量）。
    let moved_args = args;
    let result = (|| {
        if let Some(ref file) = moved_args.file {
            run_file(file, moved_args.quiet).map(|()| 0)
        } else if let Some(ref cmd) = moved_args.command {
            run_command(cmd, moved_args.quiet).map(|()| 0)
        } else if moved_args.interactive {
            run_repl(moved_args.quiet)
        } else if !std::io::stdin().is_terminal() {
            // tclsh 同构：无参 + 非 TTY stdin = stdin 作为脚本求值
            // （tclMain.c：非交互 stdin 逐段读入 eval——`echo 'puts
            // hi' | tclsh` 打 hi；rtcl 原打帮助使 open |[interpreter]
            // 子进程面挂起——basic-46 族钉形）。
            run_stdin(moved_args.quiet).map(|()| 0)
        } else {
            // Default: show help
            print_help();
            Ok(0)
        }
    })();

    #[cfg(all(feature = "alloc-stats", not(all(target_os = "linux", feature = "jemalloc"))))]
    alloc_counter::print_stats_if_env("RTCL_ALLOC_STATS");

    match result {
        Ok(0) => {}
        Ok(code) => std::process::exit(code),
        Err(e) => {
            if !e.is_empty() {
                eprintln!("{}: {}", "Error".red(), e);
            }
            std::process::exit(1);
        }
    }
}

fn run_file(path: &PathBuf, quiet: bool) -> Result<(), String> {
    let mut interp = new_interp();
    // tclsh 的 `history` 只在 stdin/交互运行注册（oo4 p8 钉形）。
    interp.drop_stdin_history();

    // Set script name for info script command
    interp.set_script_name(&path.to_string_lossy());
    // tclsh Tcl_Main 语义：脚本运行 argv0 = 脚本路径（启动种子是二进制
    // 路径；`$argv0 eq [info script]` 的 platform.tcl Demo 块依赖区分）。
    interp.set_argv0(&path.to_string_lossy());

    let script = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read file '{}': {}", path.display(), e))?;

    // 文件执行语境（tclsh TclNREvalFile → TclEvalEx 逐命令）：errorInfo
    // 的文件级 if/while/for 帧归属以此判别（eval/proc 体等编译语境不
    // 记）。整脚本解析入口语义不变。
    interp.arm_file_script();
    let result = interp.eval(&script);

    if let Err(e) = result {
        // 顶层控制流解码（tclsh main 语义，D-11）：先按 -code 解码——
        // `return -code error/break/continue` 与裸 break/continue 在顶层
        // 就是错误（完整 errorInfo rc 1，帧为看到该完成的命令，tclsh
        // 转换点语义），普通 return（含带值）仍是正常完成（rc 0、静默），
        // `exit N` 以 N 退出且无输出。
        let e = interp.decode_toplevel_flow(e);
        if e.is_exit() {
            let code = repl::exit_code_of(&e);
            // Run Drop (channel teardown / JIT teardown) before leaving;
            // process::exit bypasses destructors.  The session's channels
            // are abandoned on that drop: no wait for pipe children.
            drop(interp);
            std::process::exit(code);
        }
        if e.is_return() {
            let _ = quiet;
            return Ok(());
        }
        // tclsh prints the full accumulated errorInfo (message + frames +
        // `(file ...)` tail) verbatim on stderr.
        let report = interp.error_report(&e, &path.to_string_lossy());
        drop(interp);
        eprintln!("{}", report);
        std::process::exit(1);
    }

    let _ = quiet;

    Ok(())
}

/// 无参 + 非 TTY stdin：逐行读入、括号配齐即求值（tclMain.c 非交互
/// 语义——**不可 read_to_string 等 EOF**：`open |[interpreter]` 子进程
/// 面父进程持管道续喂，等 EOF 即死锁，basic-46 族钉形）。非交互不回
/// 显结果；错误落 stderr 且继续（tclsh 管道同构）。
fn run_stdin(quiet: bool) -> Result<(), String> {
    use std::io::BufRead;
    let _ = quiet;
    let mut interp = new_interp();
    let mut input = repl::ReplInput::new();
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let line = line.map_err(|e| format!("stdin read: {}", e))?;
        match input.feed(&line) {
            None => continue,
            Some(script) => match eval_repl_line(&mut interp, &script) {
                Ok(()) => {}
                Err(code) => {
                    drop(interp);
                    std::process::exit(code); // top-level exit N
                }
            },
        }
    }
    // EOF：残余缓冲**完整才收尾求值**，残缺整块静默丢弃（ARCH-TODO
    // G1 止血第 4 条，2026-12-06——原无条件求值把残缺缓冲的错误打印
    // 出来；oracle 非终端 stdin 实测：`printf 'set x {\n' | tclsh`
    // 无输出、`printf 'puts final-ok'`（完整无尾换行）照常求值）。
    let rest = input.buffer().to_string();
    if !rest.trim().is_empty() && rtcl_parser::is_complete(&rest) {
        let _ = eval_repl_line(&mut interp, &rest);
    }
    Ok(())
}

fn run_command(cmd: &str, quiet: bool) -> Result<(), String> {
    // -c 对标 tclsh 的 **stdin** 求值语境（specs/probe.sh 的 oracle 用
    // `tclsh <<< snippet`）：stdin 运行注册 `history`，故此处不移除
    // （文件参数模式才移除，见 run_file / oo4 p8）。
    let mut interp = new_interp();

    // -c is eval-style interpretation (incremental), unlike -f's compiled
    // whole-script run.
    let result = match interp.eval(cmd) {
        Ok(r) => r,
        // -c 与 -f 同语义（error-deep 探针：tclsh `catch {exit 3}` 穿透
        // catch 以 3 退出——原 to_string() 把 exit 信号降级成错误文本）。
        Err(e) if e.is_exit() => {
            let code = repl::exit_code_of(&e);
            drop(interp);
            std::process::exit(code)
        }
        Err(e) if e.is_return() => return Ok(()),
        Err(e) => return Err(e.to_string()),
    };

    if !quiet && !result.is_empty() {
        println!("{}", result);
    }

    Ok(())
}

fn run_repl(quiet: bool) -> Result<i32, String> {
    if !quiet {
        print_banner();
    }

    let config = Config::builder()
        .history_ignore_space(true)
        .completion_type(CompletionType::List)
        .edit_mode(EditMode::Emacs)
        .build();

    let mut rl: Editor<(), DefaultHistory> = Editor::with_config(config)
        .map_err(|e| format!("failed to create editor: {}", e))?;

    let mut interp = new_interp();

    // tclsh's interactive main loop runs with tcl_interactive = 1.
    let _ = interp.eval("set tcl_interactive 1");

    let mut input = repl::ReplInput::new();

    loop {
        match rl.readline(repl::prompt_for(input.buffer())) {
            Ok(line) => {
                if input.is_empty() {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }

                    // rtcl extensions: dot commands. Single-line, primary
                    // prompt only (they are never Tcl input).
                    match trimmed {
                        ".exit" | ".quit" => return Ok(0),
                        ".help" => {
                            print_help();
                            continue;
                        }
                        ".vars" => {
                            show_vars(&mut interp);
                            continue;
                        }
                        ".commands" => {
                            show_commands(&mut interp);
                            continue;
                        }
                        ".history" => {
                            show_history(&rl);
                            continue;
                        }
                        _ => {}
                    }
                }

                // Multi-line read: keep swallowing lines until braces, quotes
                // and brackets balance out, exactly like tclsh's interactive
                // loop (docs/REPL-TCLSH-PARITY.md).
                match input.feed(&line) {
                    None => continue,
                    Some(script) => {
                        let _ = rl.add_history_entry(&script);
                        match eval_repl_line(&mut interp, &script) {
                            Ok(()) => {}
                            Err(code) => return Ok(code), // top-level exit N
                        }
                    }
                }
            }
            Err(ReadlineError::Interrupted) => {
                // tclsh 8.6 dies on SIGINT; staying alive and aborting the
                // current input is a deliberate rtcl divergence.
                println!("^C");
                input.clear();
            }
            Err(ReadlineError::Eof) => {
                // tclsh exits silently on EOF (Ctrl-D).
                return Ok(0);
            }
            Err(e) => {
                eprintln!("readline error: {:?}", e);
                return Ok(1);
            }
        }
    }
}

/// Evaluate one completed script and print tclsh-style interactive output:
/// non-empty results on stdout, bare error messages on stderr (no prefix —
/// tclsh interactive prints the message only; the full errorInfo stack is
/// script-mode behavior, see run_file). `Err(code)` is a top-level `exit`
/// carrying its process exit code.
fn eval_repl_line(interp: &mut Interp, script: &str) -> Result<(), i32> {
    match interp.eval(script) {
        Ok(result) => {
            if !result.is_empty() {
                println!("{}", result);
            }
            Ok(())
        }
        Err(e) => {
            // 顶层控制流解码（tclsh main 语义，D-11）：return -code
            // error/break/continue 与裸 break/continue 是错误（REPL 侧
            // 裸消息呈现、继续循环）；普通 return 仍走 control_flow_text
            // 回显。exit 在解码中穿透。
            let e = interp.decode_toplevel_flow(e);
            if e.is_exit() {
                return Err(repl::exit_code_of(&e));
            }
            if let Some(text) = repl::control_flow_text(&e) {
                // `return ok` echoes like a result; break/continue report
                // through the tclsh exception text.
                if !text.is_empty() {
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

fn print_banner() {
    println!("{}", "rtcl - Lightweight Tcl-compatible interpreter".green().bold());
    println!("Version: {}", rtcl_core::VERSION);
    println!("Type {} for help, {} to quit", ".help".cyan(), ".exit".cyan());
    println!();
}

fn print_help() {
    println!("{}", "Tcl Commands:".bold());
    println!("  set <var> <value>          Set a variable");
    println!("  puts <string>              Print a string");
    println!("  if <expr> {{body}}         Conditional");
    println!("  while <expr> {{body}}      While loop");
    println!("  for <init> <test> <next>   For loop");
    println!("  foreach <var> <list> {{b}} Foreach loop");
    println!("  expr <expression>          Evaluate expression");
    println!("  proc <name> <args> {{body}} Define procedure");
    println!("  return <value>             Return from procedure");
    println!("  break / continue           Loop control");
    println!();
    println!("{}", "List Commands:".bold());
    println!("  list <items...>            Create a list");
    println!("  llength <list>             Get list length");
    println!("  lindex <list> <i>          Get list element");
    println!("  lappend <var> <items...>   Append to list");
    println!();
    println!("{}", "String Commands:".bold());
    println!("  string length <s>          String length");
    println!("  string range <s> <a> <b>   Substring");
    println!("  string tolower/toupper     Case conversion");
    println!();
    println!("{}", "Other Commands:".bold());
    println!("  incr <var> <n>             Increment variable");
    println!("  catch {{script}} <var>     Catch errors");
    println!("  info exists <var>          Check variable");
    println!("  info commands              List commands");
    println!();
    println!("{}", "REPL Commands:".bold());
    println!("  .help                      Show this help");
    println!("  .exit / .quit              Exit REPL");
    println!("  .vars                      List global variables");
    println!("  .commands                  List commands");
    println!("  .history                   Show input history");
    println!();
}

fn show_vars(interp: &mut Interp) {
    match interp.eval("lsort [info globals]") {
        Ok(v) => println!("{}", v),
        Err(e) => eprintln!("{}", e),
    }
}

fn show_commands(interp: &mut Interp) {
    match interp.eval("lsort [info commands]") {
        Ok(v) => println!("{}", v),
        Err(e) => eprintln!("{}", e),
    }
}

fn show_history(rl: &Editor<(), DefaultHistory>) {
    for (i, entry) in rl.history().iter().enumerate() {
        println!("{: >5}  {}", i + 1, entry);
    }
}
