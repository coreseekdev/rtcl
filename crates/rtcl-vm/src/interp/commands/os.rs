//! OS and system commands: cd, pwd, sleep, readdir, kill, wait.

use super::compat::{bail, err, wa};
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
            crate::zipfs::normalize_zipfs_path(&format!("{}/{}", cwd.trim_end_matches('/'), dir))
        })
    } else {
        None
    };
    if let Some(zp) = zip_target {
        if !interp.zipfs.is_dir(&zp) {
            let (text, name) = if interp.zipfs.exists(&zp) {
                ("not a directory", "ENOTDIR")
            } else {
                ("no such file or directory", "ENOENT")
            };
            super::list::set_error_code(interp, &crate::interp::error_code::posix(name, text));
            bail!(
                Io,
                "couldn't change working directory to \"{}\": {}",
                dir,
                text
            );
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
    // tclCmdAH.c Tcl_PwdObjCmd：WrongNumArgs(..., NULL)——空 usage 词。
    if args.len() != 1 {
        return Err(wa(args.len(), "pwd", 1, ""));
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
        return Err(wa(args.len(), "sleep", 2, "seconds"));
    }
    let secs_str = args[1].as_str();
    let secs: f64 = secs_str
        .parse()
        .map_err(|_| err!("expected floating-point number but got \"{}\"", secs_str))?;
    if secs < 0.0 {
        bail!("sleep time must be non-negative");
    }
    // `Duration::from_secs_f64` panics on NaN / Inf / overflow (`sleep
    // inf`, `sleep 1e30`); no Duration expresses them, so like any other
    // bad argument they are an error.
    let dur = std::time::Duration::try_from_secs_f64(secs)
        .map_err(|_| err!("sleep time is out of range: \"{}\"", secs_str))?;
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
            bail!(Io, "couldn't read directory \"{}\": {}", dir, e);
        }
    };
    names.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    Ok(Value::from_list(&names))
}

// ---------- kill ----------

#[cfg(feature = "signal")]
pub fn cmd_kill(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // kill ?signal? pid
    let (signal, pid_str) = match args {
        [_, pid] => ("SIGTERM", pid.as_str()),
        [_, signal, pid] => (signal.as_str(), pid.as_str()),
        _ => return Err(crate::interp::usage::wrong_args("kill", 2, args.len())),
    };
    kill_process(parse_pid(pid_str)?, signal)
}

#[cfg(any(feature = "signal", feature = "exec"))]
fn parse_pid(s: &str) -> Result<u32> {
    s.parse::<u32>()
        .map_err(|_| err!("expected integer but got \"{}\"", s))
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
            bail!("unknown signal \"{}\"", other);
        }
    };
    let output = std::process::Command::new("kill")
        .args([&format!("-{}", sig_num), &pid.to_string()])
        .output()
        .map_err(|e| err!(Io, "kill: {}", e))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(Io, "kill: {}", stderr.trim());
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
                bail!(Io, "kill: {}", stderr.trim());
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
            if stdout.contains(&pid.to_string()) {
                Ok(Value::empty())
            } else {
                Err(err!(@s Io, "kill: no such process".to_string()))
            }
        }
        other => Err(err!("signal \"{}\" not supported on this platform", other)),
    }
}

// ---------- wait ----------

#[cfg(feature = "exec")]
pub fn cmd_wait(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // wait ?-nohang? ?pid?
    if args.len() > 3 {
        return Err(crate::interp::usage::wrong_args("wait", 1, args.len()));
    }
    let (mut nohang, mut pid_val) = (false, None);
    for a in &args[1..] {
        if a.as_str() == "-nohang" {
            nohang = true;
        } else {
            pid_val = Some(parse_pid(a.as_str())?);
        }
    }
    match pid_val {
        Some(pid) => wait_process(_interp, pid, nohang),
        None => Ok(Value::from_str("0 NONE 0")),
    }
}

/// Report a reaped child in rtcl's `wait` shape and sync `tcl::process`.
#[cfg(all(feature = "exec", unix))]
fn report_child(pid: u32, status: std::process::ExitStatus) -> Value {
    super::exec_cmd::process_record_exit(pid, super::exec_cmd::exit_kind(&status));
    Value::from_str(&format!(
        "{} CHILDSTATUS {}",
        pid,
        super::exec_cmd::raw_status(status)
    ))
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
                    Ok(report_child(pid, status))
                }
                Ok(None) => Ok(Value::from_str(&format!("{} NONE 0", pid))),
                Err(e) => Err(err!(Io, "wait: {}", e)),
            };
        }
        let mut child = interp.background_children.remove(idx);
        return match child.wait() {
            Ok(status) => Ok(report_child(pid, status)),
            Err(e) => Err(err!(Io, "wait: {}", e)),
        };
    }
    // Not one of ours: whether it is still running is all that can be told.
    let _ = std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .output()
        .map_err(|e| err!(Io, "wait: {}", e))?;
    Ok(Value::from_str(&format!("{} NONE 0", pid)))
}

#[cfg(all(feature = "exec", not(unix)))]
fn wait_process(pid: u32, _nohang: bool) -> Result<Value> {
    // On Windows, waitpid is not directly available.
    // Return a stub result — proper implementation would need WaitForSingleObject.
    Err(err!(
        "wait is not fully supported on this platform for pid {}",
        pid
    ))
}

#[cfg(test)]
mod tests {
    use crate::interp::commands::compat::{case_tests, cases};
    use crate::interp::Interp;
    use crate::value::Value;

    const CASES: &str = include_str!("data/os_cases.txt");
    case_tests!(CASES,
    test_pwd_returns_directory => "test_pwd_returns_directory",
    test_readdir_current => "test_readdir_current",
    test_readdir_nocomplain => "test_readdir_nocomplain",
    test_readdir_error => "test_readdir_error",
    #[cfg(feature = "exec")]
    test_wait_no_args => "test_wait_no_args",
    #[cfg(feature = "exec")]
    test_wait_nohang_no_args => "test_wait_nohang_no_args",
    #[cfg(feature = "signal")]
    test_sleep_zero => "test_sleep_zero",
    #[cfg(feature = "signal")]
    test_sleep_fractional => "test_sleep_fractional",
    );

    #[test]
    fn test_cd_pwd_roundtrip() {
        let mut i = Interp::new();
        let orig = i.eval("pwd").unwrap().as_str().to_string();
        let temp = std::env::temp_dir().to_string_lossy().to_string();
        i.set_var("_tmpdir", Value::from_str(&temp)).unwrap();
        i.eval("cd $_tmpdir").unwrap();
        assert!(!i.eval("pwd").unwrap().as_str().is_empty());
        i.set_var("_origdir", Value::from_str(&orig)).unwrap();
        i.eval("cd $_origdir").unwrap();
    }

    #[test]
    fn test_pid_current() {
        let out = cases::eval("pid");
        assert!(out.parse::<u32>().unwrap() > 0);
    }
}
