//! towasm（aot）跨引擎产物回环门禁：同一份 .wasm 字节在 wasmi 与 wasmtime 上执行
//! 必须与解释器等值（产物即产品——towasm 线的核心主张）。

use rtcl_core::Interp;
use rtcl_jit::aot::compile_script;

fn probe(interp: &Interp) -> String {
    match interp.get_var("__tw_probe") {
        Ok(v) => v.as_str().to_string(),
        Err(_) => "<unset>".into(),
    }
}

fn roundtrip(src: &str) {
    let art = compile_script(src).expect("compile");
    // 解释器基线
    let mut ip = Interp::new();
    ip.eval(src).expect("interp eval");
    let base = probe(&ip);
    // wasmi 产物
    let (iw, rw) =
        rtcl_jit::exec::execute_artifact_wasmi(Interp::new(), &art.bc, &art.module, "roundtrip");
    assert!(
        !matches!(rw.outcome, rtcl_jit::exec::Outcome::Fallback),
        "wasmi fell back"
    );
    // wasmtime 产物
    let (it, _rt) =
        rtcl_jit::exec_wasmtime::execute(Interp::new(), &art.bc, &art.module, "roundtrip");
    assert_eq!(base, probe(&iw), "wasmi probe mismatch");
    assert_eq!(base, probe(&it), "wasmtime probe mismatch");
}

#[test]
fn arith() {
    roundtrip("set __tw_probe [expr {6 * 7}]\n");
}

#[test]
fn loop_sum() {
    roundtrip(
        "set t 0\nfor {set i 0} {$i < 100} {incr i} { set t [expr {$t + $i}] }\nset __tw_probe $t\n",
    );
}

#[test]
fn strings() {
    roundtrip(
        "set s \"\"\nfor {set i 0} {$i < 5} {incr i} { append s \"x$i,\" }\nset __tw_probe $s\n",
    );
}

#[test]
fn proc_call() {
    roundtrip("proc add {a b} { expr {$a + $b} }\nset __tw_probe [add 20 22]\n");
}

#[test]
fn control_flow() {
    roundtrip(
        "set out {}\nforeach x {1 2 3 4} { if {$x == 2} continue; if {$x > 3} break; lappend out $x }\nset __tw_probe $out\n",
    );
}

#[test]
fn manifest_lists_abi() {
    // classic 顶层：内嵌 memory（无共享 memory/table 导入），27 宿主
    // func + 3 global 导入，run/cur_site/memory 导出。
    let art = compile_script("set __tw_probe 1\n").expect("compile");
    assert!(art.manifest.contains("func rtcl.call"));
    assert!(art.manifest.contains("global rtcl.fuel"));
    assert!(art.manifest.contains("func run"));
    assert!(art.manifest.contains("global cur_site"));
    assert!(art.manifest.contains("memory: min="));
    assert!(!art.manifest.contains("reference-types"));
    // 产物只含顶层单元（jiterpreter 模式）——proc 体运行时编译，
    // 清单如实标注（AOT 模块集 = towasm 路线图）。
    let art2 =
        compile_script("proc f {n} { expr {$n * 2} }\nset __tw_probe [f 21]\n").expect("compile");
    assert!(art2.manifest.contains("proc-bodies: runtime-compiled"));
    assert!(art2.manifest.contains("func run"));
}

#[test]
fn unit_fn_module_app_validate_and_embed_manifest() {
    let src = r#"
namespace eval math {
    proc square {x} { expr {$x * $x} }
    proc sum_sq {n} {
        set s 0
        for {set i 1} {$i <= $n} {incr i} {
            set s [expr {$s + [::math::square $i]}]
        }
        return $s
    }
}
set __tw_probe [::math::sum_sq 5]
"#;
    // 1. fn unit
    let fn_art = rtcl_jit::aot::compile_fn(src, Some("::math::square")).expect("compile fn");
    assert_eq!(fn_art.bundle.entries.len(), 1);
    assert!(fn_art.manifest.contains("unit=fn"));
    assert!(fn_art.manifest.contains("func proc_0"));

    // 2. module unit
    let mod_art = rtcl_jit::aot::compile_module("math", src).expect("compile module");
    assert_eq!(mod_art.bundle.entries.len(), 2);
    assert!(mod_art.manifest.contains("unit=module"));
    assert!(mod_art.manifest.contains("func module_entry"));
    assert!(mod_art.manifest.contains("func rtcl_jit_warm"));

    // 3. app unit
    let app_art = rtcl_jit::aot::compile_app("demo", src).expect("compile app");
    assert!(app_art.bundle.has_top_run);
    assert_eq!(app_art.bundle.entries.len(), 2);
    assert!(app_art.manifest.contains("unit=app"));
    assert!(app_art.manifest.contains("func run"));
    assert!(app_art.manifest.contains("func module_entry"));
}

fn fnv_hex(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

#[test]
fn raw_compile_path_is_byte_identical_and_executable() {
    let cfg = rtcl_jit::pass::EmitConfig::default();
    let script = "set __tw_probe [expr {6 * 7}]\n";
    let raw = rtcl_jit::aot::compile_raw("script", "", script, &cfg).expect("raw script");
    let art = compile_script(script).expect("aot script");
    assert_eq!(raw.bytes, art.bytes, "wasm-compiler raw bytes == aot bytes");
    assert_eq!(fnv_hex(&raw.bytes), "5374adf17365888c");
    assert!(raw.manifest.contains("unit=script"));
    // The byte-identical artifact executes on wasmi + wasmtime.
    let (iw, rw) =
        rtcl_jit::exec::execute_artifact_wasmi(Interp::new(), &art.bc, &art.module, "raw-script");
    assert!(!matches!(rw.outcome, rtcl_jit::exec::Outcome::Fallback));
    let (it, _) =
        rtcl_jit::exec_wasmtime::execute(Interp::new(), &art.bc, &art.module, "raw-script");
    assert_eq!(probe(&iw), "42");
    assert_eq!(probe(&it), "42");

    let fn_src = "proc add {a b} { expr {$a + $b} }\n";
    let raw_fn = rtcl_jit::aot::compile_raw("fn", "add", fn_src, &cfg).expect("raw fn");
    let fn_art = rtcl_jit::aot::compile_fn(fn_src, Some("add")).expect("aot fn");
    assert_eq!(
        raw_fn.bytes, fn_art.bundle.bytes,
        "raw fn bytes == aot fn bytes"
    );
    assert_eq!(fnv_hex(&raw_fn.bytes), "080bb5f6e7730500");

    let app_src = "proc add {a b} { expr {$a + $b} }\nset __tw_probe [add 20 22]\n";
    let raw_app = rtcl_jit::aot::compile_raw("app", "demo", app_src, &cfg).expect("raw app");
    let app_art = rtcl_jit::aot::compile_app("demo", app_src).expect("aot app");
    assert_eq!(
        raw_app.bytes, app_art.bundle.bytes,
        "raw app bytes == aot app bytes"
    );
    assert_eq!(fnv_hex(&raw_app.bytes), "4790401c873feffc");
}
