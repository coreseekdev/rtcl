//! 原生复现：同一解释器二次载入自举模板（demo → reset → template）。
use rtcl_core::interp::capture::capture_event_script;
use rtcl_core::{Interp, Value};

const TEMPLATE: &str = include_str!("../../rtcl-wasm/www/designer/templates/designer-shell.tcl");

const DEMO: &str = r#"# demo
proc statCard {path label value} {
  ui::card $path -weight 1
  ui::text $path.label -text $label -variant caption
  ui::text $path.value -text $value -variant h2
}

proc dashboard {} {
  ui::surface .s -title 运维看板
  ui::row .s.head
  ui::text .s.head.title -text 集群概览 -variant h3 -weight 1
  ui::button .s.head.refresh -text "⟳ 刷新"
  ui::row .s.stats -gap 10
  statCard .s.stats.cpu CPU 62%
  statCard .s.stats.mem MEM 48%
}

dashboard
"#;

fn setup() -> Interp {
    let mut interp = Interp::new();
    interp.register_command("_ui", |_i, _a| Ok(Value::empty()));
    interp.load_ui().expect("load_ui");
    interp.load_design().expect("load_design");
    interp
}

fn design_load(interp: &mut Interp, script: &str) -> Result<(), String> {
    interp
        .eval("::rtcl::design::reset")
        .map_err(|e| e.to_string())?;
    interp.capture_arm_next();
    let script = format!("{script}\n# design-load\n");
    let evaled = interp.eval(&script);
    let records = interp.capture_take();
    evaled.map_err(|e| e.to_string())?;
    for rec in &records {
        interp.post_event(&capture_event_script(rec));
    }
    let errors = interp.pump_events();
    if !errors.is_empty() {
        return Err(errors.join("\n"));
    }
    interp
        .eval("::rtcl::design::to_json")
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn destroy_widgets(interp: &mut Interp) {
    interp
        .eval("foreach p [dict keys $::ui::widgets] { catch {ui::destroy $p} }")
        .expect("destroy");
}

#[test]
fn template_on_fresh() {
    let mut i = setup();
    design_load(&mut i, TEMPLATE).expect("fresh");
}

#[test]
fn template_after_demo_without_reset() {
    let mut i = setup();
    i.eval(DEMO).expect("demo");
    design_load(&mut i, TEMPLATE).expect("after demo");
}

#[test]
fn template_after_demo_with_reset() {
    let mut i = setup();
    i.eval(DEMO).expect("demo");
    destroy_widgets(&mut i);
    design_load(&mut i, TEMPLATE).expect("after demo reset");
}

#[test]
fn template_twice() {
    let mut i = setup();
    design_load(&mut i, TEMPLATE).expect("first");
    destroy_widgets(&mut i);
    design_load(&mut i, TEMPLATE).expect("second");
}

/// 浏览器侧 stress：反复 destroy + design_load（Value 堆/缓存压力）。
#[test]
fn template_many_times() {
    let mut i = setup();
    for n in 0..100 {
        destroy_widgets(&mut i);
        design_load(&mut i, TEMPLATE).unwrap_or_else(|e| panic!("load #{n}: {e}"));
    }
}
