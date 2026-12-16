//! Embedded-interpreter demo: a Rust host embeds the rtcl engine in-process.
//!
//! The `embedded` feature trims the build to the interpret-only profile —
//! `cargo check -p rtcl-vm --no-default-features --features embedded` — core
//! scripting surface without the process/network escape hatches, and the JIT
//! (a separate crate) is never pulled. This example runs on any feature set:
//! the embedding API is the same.
//!
//! ```text
//! cargo run -p rtcl-vm --example embedded_demo
//! ```

use rtcl_vm::error::Result;
use rtcl_vm::{Interp, Value};

/// Host command exposed to the script: `host_repeat <value> <count>`.
///
/// Argument convention is Tcl objv-style: `args[0]` is the **command name
/// itself**, user arguments start at `args[1]` — same contract as every
/// builtin in `interp/commands/`.
fn host_repeat(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let s = args
        .get(1)
        .map(|v| v.as_str().to_string())
        .unwrap_or_default();
    let n = args
        .get(2)
        .and_then(|v| v.as_str().parse::<usize>().ok())
        .unwrap_or(1);
    Ok(Value::from_str(&s.repeat(n)))
}

fn main() {
    let mut interp = Interp::new();

    // 1. Register host commands — the script sees them as regular Tcl commands.
    interp.register_command("host_repeat", host_repeat);

    // 2. Push host state into the interpreter before eval.
    interp
        .set_var("greeting", Value::from_str("hello"))
        .unwrap();

    // 3. Interpret a script: Tcl core + loops + expr + host commands.
    //    仅解释执行——同一份脚本在 JIT 构建下也逐字节同语义。
    let script = r#"
        set out {}
        for {set i 1} {$i <= 3} {incr i} {
            lappend out "$greeting $i [host_repeat ab $i]"
        }
        join $out "\n"
    "#;
    let result = interp.eval(script).unwrap();
    println!("script result:\n{}", result.as_str());

    // 4. Read interpreter state back into the host.
    let out = interp.get_var("out").unwrap();
    println!("var `out` = {}", out.as_str());

    // 5. Errors surface as typed values, tclsh-faithful.
    match interp.eval("error \"boom\"") {
        Ok(_) => unreachable!(),
        Err(e) => println!("script error: {e}"),
    }
}
