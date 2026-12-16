use std::io::Write;
use std::process::{Command, Stdio};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_rtcl")
}

fn run_with_env(script: &str, env: Option<&str>, extra_args: &[&str]) -> std::process::Output {
    let dir = std::env::temp_dir();
    let path = dir.join(format!(
        "rtcl_raw_cli_{}_{}.tcl",
        std::process::id(),
        env.unwrap_or("none")
    ));
    std::fs::write(&path, script).unwrap();
    let mut cmd = Command::new(bin());
    cmd.arg(&path).args(extra_args);
    match env {
        Some(v) => {
            cmd.env("RTCL_RAW_STRINGS", v);
        }
        None => {
            cmd.env_remove("RTCL_RAW_STRINGS");
        }
    }
    cmd.env("RTCL_QUIET", "1");
    let out = cmd.output().expect("spawn rtcl");
    let _ = std::fs::remove_file(path);
    out
}

#[test]
fn cli_raw_strings_env_on_off_and_argv_preserved() {
    let script = "set s \"\"\"raw $x [bad] { unclosed\"\"\"\nputs $s\nputs [lrange $argv 0 end]\n";
    let on = run_with_env(script, Some("1"), &["-x", "arg"]);
    assert!(
        on.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&on.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&on.stdout),
        "raw $x [bad] { unclosed\n-x arg\n"
    );

    for val in [None, Some(""), Some("0")] {
        let off = run_with_env(script, val, &[]);
        assert!(
            !off.status.success(),
            "expected off mode to fail for {val:?}"
        );
    }
}

#[test]
fn cli_stdin_mode_honors_env() {
    let script = "puts \"\"\"stdin-raw\"\"\"\n";
    let mut child = Command::new(bin())
        .env("RTCL_RAW_STRINGS", "1")
        .env("RTCL_QUIET", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn");
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(script.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "stdin-raw\n");
}
