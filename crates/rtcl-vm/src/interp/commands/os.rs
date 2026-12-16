//! OS and system commands: cd, pwd, sleep, readdir, kill, wait.

use crate::error::{Error, ErrorCode, Result};
use crate::interp::Interp;
use crate::value::Value;

// ---------- cd ----------

#[cfg(feature = "file")]
pub fn cmd_cd(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let dir = match args.len() {
        1 => {
            // cd with no args → go to HOME
            std::env::var("HOME")
                .or_else(|_| std::env::var("USERPROFILE"))
                .unwrap_or_else(|_| ".".to_string())
        }
        2 => args[1].as_str().to_string(),
        _ => {
            return Err(Error::wrong_args_with_usage(
                "cd",
                1,
                args.len(),
                crate::interp::registry::usage("cd"),
            ))
        }
    };
    // Virtual zipfs cwd: an explicit //zipfs: path, or any relative path
    // while cwd is already inside zipfs.
    let zip_target = if dir.starts_with("//zipfs:") {
        Some(crate::zipfs::normalize_zipfs_path(&dir))
    } else if !dir.starts_with('/') {
        interp.zip_cwd.as_ref().map(|cwd| {
            let joined = if cwd.ends_with('/') {
                format!("{}{}", cwd, dir)
            } else {
                format!("{}/{}", cwd, dir)
            };
            crate::zipfs::normalize_zipfs_path(&joined)
        })
    } else {
        None
    };
    if let Some(zp) = zip_target {
        if !interp.zipfs.is_dir(&zp) {
            let exists = interp.zipfs.exists(&zp);
            let (text, name) = if exists {
                ("not a directory", "ENOTDIR")
            } else {
                ("no such file or directory", "ENOENT")
            };
            super::list::set_error_code(interp, &crate::interp::error_code::posix(name, text));
            return Err(Error::runtime(
                format!("couldn't change working directory to \"{}\": {}", dir, text),
                ErrorCode::Io,
            ));
        }
        interp.zip_cwd = Some(zp);
        return Ok(Value::empty());
    }
    interp.host.host_fs.cd(&dir).map_err(|e| {
        let text = super::io::io_error_text(&e, "i/o error");
        if let Some((_, name)) = e.raw_os_error().and_then(super::io::errno_text) {
            super::list::set_error_code(interp, &crate::interp::error_code::posix(name, &text));
        }
        Error::runtime(
            format!("couldn't change working directory to \"{}\": {}", dir, text),
            ErrorCode::Io,
        )
    })?;
    interp.zip_cwd = None;
    Ok(Value::empty())
}

// ---------- pwd ----------

#[cfg(feature = "file")]
pub fn cmd_pwd(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 1 {
        // tclCmdAH.c Tcl_PwdObjCmd：WrongNumArgs(..., NULL)——空 usage
        // 词，should be "pwd" 无尾（f2/X15 普查钉形）。
        return Err(Error::wrong_args_with_usage("pwd", 1, args.len(), ""));
    }
    if let Some(z) = &interp.zip_cwd {
        return Ok(Value::from_str(z));
    }
    Ok(Value::from_str(&interp.host.host_fs.pwd()))
}

// ---------- sleep ----------

#[cfg(feature = "signal")]
pub fn cmd_sleep(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 2 {
        return Err(crate::interp::usage::wrong_args("sleep", 2, args.len()));
    }
    let secs_str = args[1].as_str();
    // Support fractional seconds like jimtcl
    let secs: f64 = secs_str.parse().map_err(|_| {
        Error::runtime(
            format!("expected floating-point number but got \"{}\"", secs_str),
            ErrorCode::Generic,
        )
    })?;
    if secs < 0.0 {
        return Err(Error::runtime(
            "sleep time must be non-negative".to_string(),
            ErrorCode::Generic,
        ));
    }
    // `Duration::from_secs_f64` panics on NaN / Inf / overflow (`sleep
    // inf`, `sleep 1e30`); no Duration expresses them, so like any other
    // bad argument they are an error.
    let dur = std::time::Duration::try_from_secs_f64(secs).map_err(|_| {
        Error::runtime(
            format!("sleep time is out of range: \"{}\"", secs_str),
            ErrorCode::Generic,
        )
    })?;
    std::thread::sleep(dur);
    Ok(Value::empty())
}

// ---------- readdir ----------

#[cfg(feature = "file")]
pub fn cmd_readdir(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 || args.len() > 3 {
        return Err(crate::interp::usage::wrong_args("readdir", 2, args.len()));
    }
    let (nocomplain, dir) = if args.len() == 3 {
        if args[1].as_str() != "-nocomplain" {
            return Err(crate::interp::usage::wrong_args("readdir", 2, args.len()));
        }
        (true, args[2].as_str())
    } else {
        (false, args[1].as_str())
    };

    let mut names: Vec<Value> = match interp.host.host_fs.list_dir(dir) {
        Ok(rd) => rd.into_iter().map(|s| Value::from_str(&s)).collect(),
        Err(e) => {
            if nocomplain {
                return Ok(Value::from_str(""));
            }
            return Err(Error::runtime(
                format!("couldn't read directory \"{}\": {}", dir, e),
                ErrorCode::Io,
            ));
        }
    };
    names.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    Ok(Value::from_list(&names))
}

// ---------- kill ----------

#[cfg(feature = "signal")]
pub fn cmd_kill(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // kill ?signal? pid
    match args.len() {
        2 => {
            // kill pid — send SIGTERM (default)
            let pid = parse_pid(args[1].as_str())?;
            kill_process(pid, "SIGTERM")
        }
        3 => {
            // kill signal pid
            let signal = args[1].as_str();
            let pid = parse_pid(args[2].as_str())?;
            kill_process(pid, signal)
        }
        _ => Err(crate::interp::usage::wrong_args("kill", 2, args.len())),
    }
}

#[cfg(any(feature = "signal", feature = "exec"))]
fn parse_pid(s: &str) -> Result<u32> {
    s.parse::<u32>().map_err(|_| {
        Error::runtime(
            format!("expected integer but got \"{}\"", s),
            ErrorCode::Generic,
        )
    })
}

#[cfg(all(feature = "signal", unix))]
fn kill_process(pid: u32, signal: &str) -> Result<Value> {
    let sig_num = match signal.to_uppercase().as_str() {
        "SIGTERM" | "TERM" | "15" => "15",
        "SIGKILL" | "KILL" | "9" => "9",
        "SIGINT" | "INT" | "2" => "2",
        "SIGHUP" | "HUP" | "1" => "1",
        "SIGUSR1" | "USR1" | "10" => "10",
        "SIGUSR2" | "USR2" | "12" => "12",
        "0" => "0",
        other => {
            return Err(Error::runtime(
                format!("unknown signal \"{}\"", other),
                ErrorCode::Generic,
            ));
        }
    };
    let output = std::process::Command::new("kill")
        .args([&format!("-{}", sig_num), &pid.to_string()])
        .output()
        .map_err(|e| Error::runtime(format!("kill: {}", e), ErrorCode::Io))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(Error::runtime(
            format!("kill: {}", stderr.trim()),
            ErrorCode::Io,
        ));
    }
    Ok(Value::empty())
}

#[cfg(all(feature = "signal", not(unix)))]
fn kill_process(pid: u32, signal: &str) -> Result<Value> {
    // On Windows, only SIGTERM (TerminateProcess) is meaningful
    match signal.to_uppercase().as_str() {
        "SIGTERM" | "TERM" | "15" | "SIGKILL" | "KILL" | "9" => {
            // Use taskkill on Windows
            let output = std::process::Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/F"])
                .output()
                .map_err(|e| Error::runtime(format!("kill: {}", e), ErrorCode::Io))?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                return Err(Error::runtime(
                    format!("kill: {}", stderr.trim()),
                    ErrorCode::Io,
                ));
            }
            Ok(Value::empty())
        }
        "0" => {
            // Test if process exists
            let output = std::process::Command::new("tasklist")
                .args(["/FI", &format!("PID eq {}", pid), "/NH"])
                .output()
                .map_err(|e| Error::runtime(format!("kill: {}", e), ErrorCode::Io))?;
            let stdout = String::from_utf8_lossy(&output.stdout);
            let mut pid_buf = [0u8; 20];
            let pid_str = {
                let mut n = pid as u64;
                let mut idx = pid_buf.len();
                if n == 0 {
                    idx -= 1;
                    pid_buf[idx] = b'0';
                } else {
                    while n > 0 {
                        idx -= 1;
                        pid_buf[idx] = b'0' + (n % 10) as u8;
                        n /= 10;
                    }
                }
                std::str::from_utf8(&pid_buf[idx..]).unwrap_or("")
            };
            if stdout.contains(pid_str) {
                Ok(Value::empty())
            } else {
                Err(Error::runtime(
                    "kill: no such process".to_string(),
                    ErrorCode::Io,
                ))
            }
        }
        other => Err(Error::runtime(
            format!("signal \"{}\" not supported on this platform", other),
            ErrorCode::Generic,
        )),
    }
}

// ---------- wait ----------

#[cfg(feature = "exec")]
pub fn cmd_wait(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // wait ?-nohang? ?pid?
    if args.len() > 3 {
        return Err(crate::interp::usage::wrong_args("wait", 1, args.len()));
    }
    let mut nohang = false;
    let mut pid_val: Option<u32> = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "-nohang" => {
                nohang = true;
                i += 1;
            }
            s => {
                pid_val = Some(parse_pid(s)?);
                i += 1;
            }
        }
    }
    match pid_val {
        Some(pid) => wait_process(_interp, pid, nohang),
        None => {
            // No pid: return NONE (no detached children to reap in our model)
            Ok(Value::from_str("0 NONE 0"))
        }
    }
}

/// `wait ?-nohang? pid` on a child this interpreter started (`exec … &`).
///
/// The child's real status comes from its handle — kept until it exits,
/// or remembered after a reap — in the shape rtcl's `wait` always
/// returned: `{pid} CHILDSTATUS {status}` once it is gone, `{pid} NONE 0`
/// under `-nohang` while it still runs. The previous implementation asked
/// a fresh `sh` to `wait` for the pid: not the parent, it answered 127
/// for every process.
#[cfg(all(feature = "exec", unix))]
fn wait_process(interp: &mut Interp, pid: u32, nohang: bool) -> Result<Value> {
    if let Some(status) = interp.child_status.remove(&pid) {
        return Ok(Value::from_str(&format!("{} CHILDSTATUS {}", pid, status)));
    }
    if let Some(idx) = interp
        .background_children
        .iter()
        .position(|c| c.id() == pid)
    {
        if nohang {
            return match interp.background_children[idx].try_wait() {
                Ok(Some(status)) => {
                    interp.background_children.remove(idx);
                    // tcl::process 表同步（句柄在此消费 = 终态观察）。
                    super::exec_cmd::process_record_exit(pid, super::exec_cmd::exit_kind(&status));
                    Ok(Value::from_str(&format!(
                        "{} CHILDSTATUS {}",
                        pid,
                        super::exec_cmd::raw_status(status)
                    )))
                }
                Ok(None) => Ok(Value::from_str(&format!("{} NONE 0", pid))),
                Err(e) => Err(Error::runtime(format!("wait: {}", e), ErrorCode::Io)),
            };
        }
        // Blocking: take the handle out so nothing else reaps it first.
        let mut child = interp.background_children.remove(idx);
        return match child.wait() {
            Ok(status) => {
                super::exec_cmd::process_record_exit(pid, super::exec_cmd::exit_kind(&status));
                Ok(Value::from_str(&format!(
                    "{} CHILDSTATUS {}",
                    pid,
                    super::exec_cmd::raw_status(status)
                )))
            }
            Err(e) => Err(Error::runtime(format!("wait: {}", e), ErrorCode::Io)),
        };
    }
    // Not one of ours (or born before the handles were kept): whether it
    // is still running is all that can be told.
    let output = std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .output()
        .map_err(|e| Error::runtime(format!("wait: {}", e), ErrorCode::Io))?;
    if output.status.success() {
        Ok(Value::from_str(&format!("{} NONE 0", pid)))
    } else {
        Ok(Value::from_str(&format!("{} NONE 0", pid)))
    }
}

#[cfg(all(feature = "exec", not(unix)))]
fn wait_process(pid: u32, _nohang: bool) -> Result<Value> {
    // On Windows, waitpid is not directly available.
    // Return a stub result — proper implementation would need WaitForSingleObject.
    Err(Error::runtime(
        format!(
            "wait is not fully supported on this platform for pid {}",
            pid
        ),
        ErrorCode::Generic,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interp::Interp;

    #[test]
    fn test_pwd_returns_directory() {
        let mut interp = Interp::new();
        let result = interp.eval("pwd").unwrap();
        assert!(!result.as_str().is_empty());
    }

    #[test]
    #[cfg(feature = "signal")] // sleep 命令注册在 signal 特性下（embedded 内嵌子集不含）
    fn test_sleep_zero() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        let result = interp.eval("sleep 0").unwrap();
        assert_eq!(result.as_str(), "");
    }

    #[test]
    #[cfg(feature = "signal")] // 同上
    fn test_sleep_fractional() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        let result = interp.eval("sleep 0.01").unwrap();
        assert_eq!(result.as_str(), "");
    }

    #[test]
    fn test_readdir_current() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        let _ = interp.eval("namespace import ::rtcl::*");
        let result = interp.eval("readdir .").unwrap();
        // Should return a non-empty list
        assert!(!result.as_str().is_empty());
    }

    #[test]
    fn test_readdir_nocomplain() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        let _ = interp.eval("namespace import ::rtcl::*");
        let result = interp
            .eval("readdir -nocomplain /nonexistent_dir_xyz")
            .unwrap();
        assert_eq!(result.as_str(), "");
    }

    #[test]
    fn test_readdir_error() {
        let mut interp = Interp::new();
        let result = interp.eval("readdir /nonexistent_dir_xyz");
        assert!(result.is_err());
    }

    #[test]
    fn test_cd_pwd_roundtrip() {
        let mut interp = Interp::new();
        let orig = interp.eval("pwd").unwrap().as_str().to_string();
        // cd to a temp dir and back — use set to avoid path escaping issues
        let temp = std::env::temp_dir().to_string_lossy().to_string();
        interp.set_var("_tmpdir", Value::from_str(&temp)).unwrap();
        interp.eval("cd $_tmpdir").unwrap();
        let after = interp.eval("pwd").unwrap().as_str().to_string();
        // Restore
        interp.set_var("_origdir", Value::from_str(&orig)).unwrap();
        interp.eval("cd $_origdir").unwrap();
        // Verify we moved somewhere
        assert!(!after.is_empty());
    }

    // ── wait command tests ─────────────────────────────────────────────────────

    #[cfg(feature = "exec")]
    #[test]
    fn test_wait_no_args() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        let _ = interp.eval("namespace import ::rtcl::*");
        // wait without pid should return "0 NONE 0"
        let result = interp.eval("wait").unwrap();
        assert_eq!(result.as_str(), "0 NONE 0");
    }

    #[cfg(feature = "exec")]
    #[test]
    fn test_wait_nohang_no_args() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        let _ = interp.eval("namespace import ::rtcl::*");
        let result = interp.eval("wait -nohang").unwrap();
        assert_eq!(result.as_str(), "0 NONE 0");
    }

    // ── pid command tests ──────────────────────────────────────────────────────

    #[test]
    fn test_pid_current() {
        let mut interp = Interp::new();
        let result = interp.eval("pid").unwrap();
        let pid: u32 = result.as_str().parse().unwrap();
        assert!(pid > 0);
    }
}
