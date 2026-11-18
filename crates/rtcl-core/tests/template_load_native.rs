//! 自举设计稿（分离式 surface）的原生复现：定位 wasm unreachable 的根因。
use rtcl_core::{Interp, Value};

const TEMPLATE: &str = include_str!("../../rtcl-vm/src/ui.tcl");

fn setup() -> Interp {
    let mut interp = Interp::new();
    interp.register_command("_ui", |_i, _a| Ok(Value::empty()));
    interp.load_ui().expect("load_ui");
    interp
}

fn load(name: &str, script: &str) {
    let mut interp = setup();
    let r = interp.eval(script);
    if let Err(e) = r {
        panic!("{name}: {e}");
    }
}

#[test]
fn separated_template_loads() {
    let tmpl = include_str!("../../rtcl-wasm/www/designer/templates/designer-shell.tcl");
    load("separated", tmpl);
}

#[test]
fn topbar_only_loads() {
    // 干净的最小 topbar：避免切片截断 proc 造成的 close-brace 噪声
    let script = "ui::surface .topbar -title \"\" -width 1584 -height 48\nproc topbar {path} {\n  ui::row $path.c -items center -gap 8\n  ui::text $path.c.logo -text r\n}\ntopbar .topbar\n";
    load("topbar-only", &script);
}

#[test]
fn empty_title_surface_loads() {
    load("empty-title", "ui::surface .world -title \"\" -x 8 -y 64 -width 1584 -height 828 -z 0\n");
}

#[test]
fn x_y_z_options_load() {
    load("x-y-z", "ui::surface .w -x 8 -y 64 -width 320 -height 200 -z 5\n");
}
