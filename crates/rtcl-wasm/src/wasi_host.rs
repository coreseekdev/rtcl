//! guest 侧 `host::*` 绑定：把 ABI import（`host.call` / `host.read_result`）
//! 包装成 Tcl 命令面（fs/http 原语），并装配 `__rtcl_http` 桥
//! （事件面与 native 桥同形：`_delta` / `_done_vars`）。
//!
//! 请求帧：[u32 nfields][每字段: u32 len + bytes...]，字段 0 = 方法名。
//! 响应：`host.call` 返回 n >= 0 成功（结果 n 字节）；n < 0 错误（错误文本
//! -n 字节）；两者都经 `host.read_result` 取回（宿主在 PENDING 暂存）。
//! 宿主在 import 内完成 p-root 围栏（fs）与网络（http）。

use rtcl_core::error::Result as TclResult;
use rtcl_core::error::{Error, ErrorCode};
use rtcl_core::{Interp, Value};

#[cfg(target_arch = "wasm32")]
mod imports {
    #[link(wasm_import_module = "host")]
    extern "C" {
        /// 执行一次宿主调用，返回结果长度（>=0）或错误文本长度（<0）。
        pub fn host_call(ptr: *const u8, len: usize) -> i32;
        /// 取回 PENDING 文本到 guest 缓冲，返回实际拷贝字节数。
        pub fn host_read_result(out: *mut u8, cap: usize) -> usize;
    }
}

fn parse_i32(bytes: Option<&Vec<u8>>, default: i32) -> i32 {
    bytes
        .and_then(|b| String::from_utf8_lossy(b).parse().ok())
        .unwrap_or(default)
}

/// 解析宿主应答帧（与请求同格式）：`[u32 n][u32 len + bytes]...`。
fn read_u32_le(bytes: &[u8]) -> Option<usize> {
    match bytes {
        [b0, b1, b2, b3, ..] => Some(u32::from_le_bytes([*b0, *b1, *b2, *b3]) as usize),
        _ => None,
    }
}

fn parse_frame(bytes: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    let n = read_u32_le(bytes).ok_or("malformed frame")?;
    let mut off = 4usize;
    let mut out = Vec::with_capacity(n.min(64));
    for _ in 0..n {
        let len = read_u32_le(bytes.get(off..).unwrap_or_default())
            .ok_or("truncated frame length")?;
        off += 4;
        let end = off.checked_add(len).ok_or("frame field length overflow")?;
        let field = bytes.get(off..end).ok_or("truncated frame field")?;
        out.push(field.to_vec());
        off = end;
    }
    Ok(out)
}

#[cfg(target_arch = "wasm32")]
fn frame(fields: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(fields.len() as u32).to_le_bytes());
    for f in fields {
        out.extend_from_slice(&(f.len() as u32).to_le_bytes());
        out.extend_from_slice(f);
    }
    out
}

/// 调用宿主原语；成功返回结果字节，失败返回错误文本。
pub fn host_call(fields: &[&[u8]]) -> Result<Vec<u8>, String> {
    #[cfg(target_arch = "wasm32")]
    {
        let req = frame(fields);
        let n = unsafe { imports::host_call(req.as_ptr(), req.len()) };
        let (is_err, len) = if n >= 0 {
            (false, n as u32)
        } else {
            (true, (n as i64).unsigned_abs() as u32)
        };
        let mut buf = vec![0u8; len as usize];
        let copied = if len == 0 {
            0
        } else {
            unsafe { imports::host_read_result(buf.as_mut_ptr(), buf.len()) }
        };
        buf.truncate(copied);
        if is_err {
            Err(String::from_utf8_lossy(&buf).to_string())
        } else {
            Ok(buf)
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = fields;
        Err("host imports unavailable in native build".to_string())
    }
}

fn terr(msg: impl Into<String>) -> Error {
    Error::runtime(msg.into(), ErrorCode::Generic)
}

fn arg(args: &[Value], i: usize) -> String {
    args.get(i)
        .map(|v| v.as_str().to_string())
        .unwrap_or_default()
}

fn text_of(bytes: Vec<u8>) -> Value {
    Value::from_str(&String::from_utf8_lossy(&bytes))
}

fn call_text(usage: &str, fields: &[&[u8]]) -> TclResult<Value> {
    host_call(fields)
        .map(text_of)
        .map_err(|e| terr(format!("{usage}: {e}")))
}

fn call_unit(usage: &str, fields: &[&[u8]]) -> TclResult<Value> {
    host_call(fields)
        .map(|_| Value::empty())
        .map_err(|e| terr(format!("{usage}: {e}")))
}

fn host_reply(fields: &[&[u8]], usage: &str) -> TclResult<Vec<u8>> {
    host_call(fields).map_err(|e| terr(format!("{usage}: {e}")))
}

fn reply_parts(reply: &[u8], usage: &str) -> TclResult<Vec<Vec<u8>>> {
    parse_frame(reply).map_err(|e| terr(format!("{usage}: {e}")))
}

fn stash_wait_result(interp: &mut Interp, parts: &[Vec<u8>]) -> TclResult<Value> {
    let code = parse_i32(parts.first(), 1);
    let err = parts.get(1).cloned().unwrap_or_default();
    set_exec_result(interp, code, &err)?;
    Ok(Value::from_str(&code.to_string()))
}

/// `host::exec::pipeline <stage-list> <stdin>` —— 宿主按 stage 连接有界管道；
/// 返回会话 id。stage-list = 每 stage 一个 Tcl 列表（首词 = 命令名）。
pub fn cmd_exec_pipeline(_i: &mut Interp, args: &[Value]) -> TclResult<Value> {
    pipeline_call(b"exec.pipeline", args)
}

/// 后台形态：宿主把最后 stdout / 全部 stderr 直接 drain 到自己的终端；
/// guest 只拿 job id，用 job wait/kill 管理。
pub fn cmd_exec_pipeline_bg(_i: &mut Interp, args: &[Value]) -> TclResult<Value> {
    pipeline_call(b"exec.pipeline.bg", args)
}

fn pipeline_call(method: &[u8], args: &[Value]) -> TclResult<Value> {
    let stages = args
        .get(1)
        .and_then(|v| v.as_list())
        .ok_or_else(|| terr("host::exec::pipeline <stage-list> <stdin>"))?;
    if stages.is_empty() {
        return Err(terr("host::exec::pipeline: empty pipeline"));
    }
    let stdin = arg(args, 2);
    let stdin_file = arg(args, 3);
    let stderr_mode = arg(args, 4);
    let stderr_path = arg(args, 5);
    let merges = args.get(6).and_then(|v| v.as_list()).unwrap_or_default();
    let mut owned: Vec<Vec<u8>> = [
        method.to_vec(),
        stdin.into_bytes(),
        stdin_file.into_bytes(),
        stderr_mode.into_bytes(),
        stderr_path.into_bytes(),
        stages.len().to_string().into_bytes(),
    ]
    .to_vec();
    for (idx, st) in stages.iter().enumerate() {
        let words = st
            .as_list()
            .ok_or_else(|| terr("host::exec::pipeline: stage must be a list"))?;
        if words.is_empty() {
            return Err(terr("host::exec::pipeline: empty stage"));
        }
        let merge = merges.get(idx).is_some_and(|v| v.as_str() == "1");
        owned.push(if merge { b"1".to_vec() } else { b"0".to_vec() });
        owned.push(words.len().to_string().into_bytes());
        owned.extend(words.iter().map(|w| w.as_str().as_bytes().to_vec()));
    }
    let refs: Vec<&[u8]> = owned.iter().map(|b| b.as_slice()).collect();
    host_call(&refs)
        .map(text_of)
        .map_err(|e| terr(format!("host::exec::pipeline: {e}")))
}

/// `host::exec::pipeline.read <id> ?max?` —— 读最后 stage stdout（空 = EOF）。
pub fn cmd_exec_pipeline_read(_i: &mut Interp, args: &[Value]) -> TclResult<Value> {
    let (id, max) = (arg(args, 1), arg(args, 2));
    if id.is_empty() {
        return Err(terr("host::exec::pipeline.read <id> ?max?"));
    }
    let reply = host_reply(
        &[b"exec.pipeline.read", id.as_bytes(), max.as_bytes()],
        "host::exec::pipeline.read",
    )?;
    Ok(text_of(reply))
}

/// `host::exec::pipeline.wait <id>` —— 等所有 stage；设置 code/stderr。
fn wait_reply(interp: &mut Interp, method: &[u8], id: &str, usage: &str) -> TclResult<Value> {
    let reply = host_reply(&[method, id.as_bytes()], usage)?;
    let parts = reply_parts(&reply, usage)?;
    stash_wait_result(interp, &parts)
}

pub fn cmd_exec_pipeline_wait(interp: &mut Interp, args: &[Value]) -> TclResult<Value> {
    let id = arg(args, 1);
    if id.is_empty() {
        return Err(terr("host::exec::pipeline.wait <id>"));
    }
    wait_reply(
        interp,
        b"exec.pipeline.wait",
        &id,
        "host::exec::pipeline.wait",
    )
}

/// `host::exec::pipeline.clear-foreground`。
pub fn cmd_exec_pipeline_clear_foreground(_i: &mut Interp, _args: &[Value]) -> TclResult<Value> {
    exec_call(
        b"exec.pipeline.clear-foreground",
        &[],
        "host::exec::pipeline.clear-foreground",
    )
}

/// `host::term::readline <prompt> ?history?` —— 读一行；可选 history 文件
/// 由宿主行编辑器加载/保存（app 决定路径，宿主不解释 Tcl）。
pub fn cmd_term_readline(_i: &mut Interp, args: &[Value]) -> TclResult<Value> {
    let (prompt, history) = (arg(args, 1), arg(args, 2));
    if history.is_empty() {
        call_text(
            "host::term::readline <prompt>",
            &[b"term.readline", prompt.as_bytes()],
        )
    } else {
        call_text(
            "host::term::readline <prompt> ?history?",
            &[b"term.readline", prompt.as_bytes(), history.as_bytes()],
        )
    }
}

/// `host::exec::run <prog> ?arg ...?` —— 经宿主 PATH 执行 wasm 命令。
/// v0 聚合形态：stdin 为空；stdout 作为结果返回；`::host::exec::code` /
/// `::host::exec::stderr` 存退出码与 stderr（文本，lossy）。
pub fn cmd_exec_run(interp: &mut Interp, args: &[Value]) -> TclResult<Value> {
    let prog = arg(args, 1);
    if prog.is_empty() {
        return Err(terr("host::exec::run <prog> ?arg ...?"));
    }
    let argbuf: Vec<String> = (2..args.len()).map(|i| arg(args, i)).collect();
    let mut fields: Vec<&[u8]> = vec![b"exec.run", prog.as_bytes(), b""];
    fields.extend(argbuf.iter().map(String::as_bytes));
    let reply = host_reply(&fields, "host::exec::run")?;
    let parts = reply_parts(&reply, "host::exec::run")?;
    let err = parts.get(1).cloned().unwrap_or_default();
    let code = parse_i32(parts.get(2), 0);
    set_exec_result(interp, code, &err)?;
    Ok(text_of(parts.first().cloned().unwrap_or_default()))
}

fn exec_call(method: &[u8], fields: &[&[u8]], usage: &str) -> TclResult<Value> {
    let mut v: Vec<&[u8]> = vec![method];
    v.extend_from_slice(fields);
    host_call(&v)
        .map(|b| text_of(b))
        .map_err(|e| terr(format!("{usage}: {e}")))
}

/// `<id>` 形 exec 命令：空 id 报 usage，否则转发 `exec_call`。
fn exec_id_call(method: &[u8], args: &[Value], usage: &str) -> TclResult<Value> {
    let id = arg(args, 1);
    if id.is_empty() {
        return Err(terr(usage));
    }
    let base = usage.strip_suffix(" <id>").unwrap_or(usage);
    exec_call(method, &[id.as_bytes()], base)
}

/// 写 `::host::exec::code` / `stderr`（exec 类命令公共结果槽）。
fn set_exec_result(interp: &mut Interp, code: i32, err: &[u8]) -> TclResult<()> {
    let _ = interp.eval("namespace eval ::host::exec {}");
    interp.set_var("::host::exec::code", Value::from_str(&code.to_string()))?;
    interp.set_var(
        "::host::exec::stderr",
        Value::from_str(&String::from_utf8_lossy(err)),
    )?;
    Ok(())
}

/// `host::exec::open <prog> ?arg ...?` → 会话 id（分块流式）。
pub fn cmd_exec_open(_i: &mut Interp, args: &[Value]) -> TclResult<Value> {
    let prog = arg(args, 1);
    if prog.is_empty() {
        return Err(terr("host::exec::open <prog> ?arg ...?"));
    }
    let argbuf: Vec<String> = (2..args.len()).map(|i| arg(args, i)).collect();
    let mut fields: Vec<&[u8]> = vec![prog.as_bytes()];
    fields.extend(argbuf.iter().map(String::as_bytes));
    exec_call(b"exec.open", &fields, "host::exec::open")
}

pub fn cmd_exec_write(_i: &mut Interp, args: &[Value]) -> TclResult<Value> {
    let (id, data) = (arg(args, 1), arg(args, 2));
    if id.is_empty() {
        return Err(terr("host::exec::write <id> <data>"));
    }
    exec_call(
        b"exec.write",
        &[id.as_bytes(), data.as_bytes()],
        "host::exec::write",
    )
}

pub fn cmd_exec_read(_i: &mut Interp, args: &[Value]) -> TclResult<Value> {
    let (id, max) = (arg(args, 1), arg(args, 2));
    if id.is_empty() {
        return Err(terr("host::exec::read <id> ?max?"));
    }
    exec_call(
        b"exec.read",
        &[id.as_bytes(), max.as_bytes()],
        "host::exec::read",
    )
}

/// `host::exec::wait <id>` → 退出码；`::host::exec::stderr` 存放 stderr。
pub fn cmd_exec_wait(interp: &mut Interp, args: &[Value]) -> TclResult<Value> {
    let id = arg(args, 1);
    if id.is_empty() {
        return Err(terr("host::exec::wait <id>"));
    }
    wait_reply(interp, b"exec.wait", &id, "host::exec::wait")
}

macro_rules! simple_host_cmds {
    ($(
        $(#[$meta:meta])*
        fn $name:ident($args:ident) -> $kind:ident($usage:literal, $method:literal $(, $idx:literal)*);
    )*) => {
        $(
            $(#[$meta])*
            pub fn $name(_i: &mut Interp, $args: &[Value]) -> TclResult<Value> {
                $kind($usage, &[$method $(, arg($args, $idx).as_bytes())*])
            }
        )*
        fn register_simple(interp: &mut Interp) {
            $(
                interp.register_command(
                    $usage.split_whitespace().next().unwrap_or($usage),
                    $name,
                );
            )*
        }
    };
}

simple_host_cmds!(
/// `host::fs::read <path>` —— 读 p-root 文件（UTF-8 lossy，与 native 同）。
fn cmd_fs_read(args) -> call_text("host::fs::read <path>", b"fs.read", 1);
/// `host::fs::write <path> <text>` —— 原子写（native `rogo::fs::write` 同语义）。
fn cmd_fs_write(args) -> call_unit("host::fs::write <path> <text>", b"fs.write", 1, 2);
/// `host::fs::append <path> <text>` —— 追加写。
fn cmd_fs_append(args) -> call_unit("host::fs::append <path> <text>", b"fs.append", 1, 2);
/// `host::fs::list <dir>` —— 目录项名（换行分隔，排序）。
fn cmd_fs_list(args) -> call_text("host::fs::list <dir>", b"fs.list", 1);
/// `host::fs::stat <path> ?field?` —— `type X size N` dict 或单字段。
fn cmd_fs_stat(args) -> call_text("host::fs::stat <path> ?field?", b"fs.stat", 1, 2);
/// `host::fs::exists <path>` —— "1"/"0"。
fn cmd_fs_exists(args) -> call_text("host::fs::exists <path>", b"fs.exists", 1);
/// `host::fs::mkdir <dir>`。
fn cmd_fs_mkdir(args) -> call_unit("host::fs::mkdir <dir>", b"fs.mkdir", 1);
/// `host::fs::remove <path>`。
fn cmd_fs_remove(args) -> call_unit("host::fs::remove <path>", b"fs.remove", 1);
/// `host::env::get <name>` —— 宿主环境变量（空 = 未设置）。
fn cmd_env_get(args) -> call_text("host::env::get <name>", b"env.get", 1);
/// `host::clock::now-ms` —— Unix 毫秒。
fn cmd_clock_now_ms(_args) -> call_text("host::clock::now-ms", b"clock.now-ms");
/// `host::fs::sha256 <path>` —— 小写十六进制。
fn cmd_fs_sha256(args) -> call_text("host::fs::sha256 <path>", b"fs.sha256", 1);
/// `host::yaml::load <path>` —— YAML 文件 → Tcl dict/list 字符串。
fn cmd_yaml_load(args) -> call_text("host::yaml::load <path>", b"yaml.load", 1);
/// `host::http::start <method> <url> <body> <opts> <headers_encoded>`
/// （headers 编码：每行 `k\tv`；见 wasi 桥）。
fn cmd_http_start(args) -> call_unit("host::http::start <method> <url> <body> <opts> <headers>", b"http.start", 1, 2, 3, 4, 5);
/// `host::http::next` —— 拉取下一个事件：`chunk <text>` / `done <status>` /
/// `error <msg>`。
fn cmd_http_next(_args) -> call_text("host::http::next", b"http.next");
/// `host::http::body` —— 已累积响应体（字节精确、lossy 转文本）。
fn cmd_http_body(_args) -> call_text("host::http::body", b"http.body");
/// `host::http::cancel <id>` —— 协作取消（下一事件以 `error cancelled` 收尾）。
fn cmd_http_cancel(args) -> call_unit("host::http::cancel <id>", b"http.cancel", 1);
/// `host::ts::load <lang> <p-root path.wasm>` —— 显式加载 grammar（rogo 扩展）。
fn cmd_ts_load(args) -> call_text("host::ts::load <lang> <path>", b"ts.load", 1, 2);
/// `host::ts::parse <lang> <text>` → S 表达式。
fn cmd_ts_parse(args) -> call_text("host::ts::parse <lang> <text>", b"ts.parse", 1, 2);
/// `host::ts::query <lang> <query> <text>` → capture Tcl 列表。
fn cmd_ts_query(args) -> call_text("host::ts::query <lang> <query> <text>", b"ts.query", 1, 2, 3);
/// `host::ts::grammars` → 已安装 grammar 插件（换行分隔）。
fn cmd_ts_grammars(_args) -> call_text("host::ts::grammars", b"ts.grammars");
/// `host::term::completions <newline-separated-words>` —— 更新行编辑器的
/// Tab 补全快照。词表由 tcl app 用 `info commands`/`info vars` 生成；宿主
/// 只保存与做前缀过滤，不解释 Tcl。
fn cmd_term_completions(args) -> call_text("host::term::completions <words>", b"term.completions", 1);
);

macro_rules! exec_id_cmds {
    ($(
        $(#[$meta:meta])*
        fn $name:ident => $method:literal, $usage:literal;
    )*) => {
        $(
            $(#[$meta])*
            pub fn $name(_i: &mut Interp, args: &[Value]) -> TclResult<Value> {
                exec_id_call($method.as_bytes(), args, $usage)
            }
        )*
        fn register_exec_ids(interp: &mut Interp) {
            $(
                interp.register_command(
                    $usage.split_whitespace().next().unwrap_or($usage),
                    $name,
                );
            )*
        }
    };
}

exec_id_cmds!(
/// `host::exec::pipeline.kill <id>` —— 删除会话并关闭宿主侧句柄。
fn cmd_exec_pipeline_kill => "exec.pipeline.kill", "host::exec::pipeline.kill <id>";
/// `host::exec::pipeline.stop <id>` —— 请求协作式挂起。
fn cmd_exec_pipeline_stop => "exec.pipeline.stop", "host::exec::pipeline.stop <id>";
/// `host::exec::pipeline.resume <id>`。
fn cmd_exec_pipeline_resume => "exec.pipeline.resume", "host::exec::pipeline.resume <id>";
/// `host::exec::pipeline.foreground <id>` —— Ctrl-Z 只作用于该会话。
fn cmd_exec_pipeline_foreground => "exec.pipeline.foreground", "host::exec::pipeline.foreground <id>";
/// `host::exec::pipeline.detach <id>` —— 前台转后台，宿主继续 drain stdout。
fn cmd_exec_pipeline_detach => "exec.pipeline.detach", "host::exec::pipeline.detach <id>";
/// `host::exec::pipeline.state <id>` → running/stopping/stopped/killed。
fn cmd_exec_pipeline_state => "exec.pipeline.state", "host::exec::pipeline.state <id>";
/// `host::exec::close-stdin <id>` → 子进程见 EOF。
fn cmd_exec_close_stdin => "exec.close-stdin", "host::exec::close-stdin <id>";
/// `host::exec::kill <id>` → 关闭宿主侧句柄（v0 无法强制终止运行中的 wasm）。
fn cmd_exec_kill => "exec.kill", "host::exec::kill <id>";
);

pub fn register(interp: &mut Interp) {
    register_simple(interp);
    register_exec_ids(interp);
    macro_rules! reg {
        ($($name:literal => $f:ident),* $(,)?) => {
            $(interp.register_command($name, $f as fn(&mut Interp, &[Value]) -> TclResult<Value>);)*
        };
    }
    reg!(
        "host::exec::pipeline" => cmd_exec_pipeline,
        "host::exec::pipeline.bg" => cmd_exec_pipeline_bg,
        "host::exec::pipeline.read" => cmd_exec_pipeline_read,
        "host::exec::pipeline.wait" => cmd_exec_pipeline_wait,
        "host::exec::pipeline.clear-foreground" => cmd_exec_pipeline_clear_foreground,
        "host::term::readline" => cmd_term_readline,
        "host::exec::run" => cmd_exec_run,
        "host::exec::open" => cmd_exec_open,
        "host::exec::write" => cmd_exec_write,
        "host::exec::read" => cmd_exec_read,
        "host::exec::wait" => cmd_exec_wait,
    );
}
