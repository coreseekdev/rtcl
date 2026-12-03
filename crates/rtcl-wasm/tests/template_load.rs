//! 分离式自举设计稿的 design_load 复现测试：定位 wasm unreachable。
use rtcl_wasm::RtclHandle;

const TEMPLATE: &str = include_str!("../www/designer/templates/designer-shell.tcl");

fn handle() -> RtclHandle {
    let mut h = RtclHandle::new().expect("new");
    h.interp().set_clock(Box::new(rtcl_vm::host::NativeClock));
    h.interp().eval("proc ::regexp {args} { return 1 }").expect("stub regexp");
    h.interp().eval("proc _ui {args} { return }").expect("stub _ui");
    h
}

#[test]
fn separated_template_loads() {
    let mut h = handle();
    let r = h.design_load(TEMPLATE);
    match r {
        Ok(j) => assert!(j.contains(".tools"), "载入成功但缺 tools: {j}"),
        Err(e) => panic!("design_load Err: {e:?}"),
    }
}

#[test]
fn topbar_only_loads() {
    let mut h = handle();
    let script = "ui::surface .topbar -title \"\" -width 1584 -height 48\nproc topbar {path} {\n  ui::row $path.c -items center -gap 8\n  ui::text $path.c.logo -text r\n}\ntopbar .topbar\n";
    let r = h.design_load(script);
    match r {
        Ok(j) => assert!(j.contains(".topbar"), "{j}"),
        Err(e) => panic!("topbar-only Err: {e:?}"),
    }
}

#[test]
fn empty_title_surface_loads() {
    let mut h = handle();
    let r = h.design_load("ui::surface .world -title \"\" -x 8 -y 64 -width 1584 -height 828 -z 0\n");
    match r {
        Ok(j) => assert!(j.contains(".world"), "{j}"),
        Err(e) => panic!("empty-title Err: {e:?}"),
    }
}

#[test]
fn x_y_z_options_load() {
    let mut h = handle();
    let r = h.design_load("ui::surface .w -x 8 -y 64 -width 320 -height 200 -z 5\n");
    match r {
        Ok(j) => assert!(j.contains(".w"), "{j}"),
        Err(e) => panic!("x/y/z Err: {e:?}"),
    }
}
