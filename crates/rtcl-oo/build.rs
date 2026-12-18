use std::env;
use std::fs;
use std::path::Path;

fn main() {
    let out_dir = env::var("OUT_DIR").expect("OUT_DIR");
    let src_path = Path::new("src/oo/bootstrap.tcl");
    println!("cargo:rerun-if-changed={}", src_path.display());
    let src = fs::read_to_string(src_path).expect("read oo bootstrap.tcl");
    let bc = rtcl_parser::Compiler::compile_script(&src).expect("compile oo bootstrap");
    let bytes = rtcl_ir::encode_unit(&bc).expect("encode oo bootstrap unit");
    fs::write(Path::new(&out_dir).join("oo_bootstrap.rtbc"), bytes)
        .expect("write oo_bootstrap.rtbc");
}
