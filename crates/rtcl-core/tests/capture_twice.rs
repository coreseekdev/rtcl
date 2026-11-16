// 临时探针（D-M3）：同文两次 design_load，第二次 capture 是否为空。
use rtcl_core::interp::capture::capture_event_script;
use rtcl_core::{Interp, Value};

fn load(interp: &mut Interp, src: &str, seq: usize) -> usize {
    // 与 wasm design_load 同款：唯一尾注强制缓存 miss → 冷 cmd_sites →
    // full dispatch → 分派尾捕获（VM 热路径 cmd_cache/site 直调绕过
    // dispatch_values——本测试固化的契约边界）。
    interp.eval("::rtcl::design::reset").unwrap();
    interp.capture_arm_next();
    let script = format!("{src}\n# design-load #{seq}\n");
    let r = interp.eval(&script);
    r.unwrap();
    let recs = interp.capture_take();
    let n = recs.len();
    for r in &recs {
        interp.post_event(&capture_event_script(r));
    }
    interp.pump_events();
    n
}

#[test]
fn same_text_twice() {
    let src = "ui::surface .s -title Counter\nui::button .s.b -text Hi\n";
    let mut i = Interp::new();
    i.register_command("_ui", |_interp, _args| Ok(Value::empty()));
    i.load_ui().unwrap();
    i.load_design().unwrap();
    let n1 = load(&mut i, src, 1);
    let cl = i.eval(r#"foreach p [dict keys $::ui::widgets] { if {[catch {ui::destroy $p} e]} { puts "DESTROY-ERR $p: $e" } }"#).unwrap();
    println!("cleanup={}", cl.as_str());
    i.eval("foreach p [dict keys $::ui::widgets] { catch {ui::destroy $p} }").unwrap();
    let n2 = load(&mut i, src, 2);
    i.eval("foreach p [dict keys $::ui::widgets] { catch {ui::destroy $p} }").unwrap();
    let n3 = load(&mut i, src.replace("Counter", "Counter2").as_str(), 3);
    println!("n1={n1} n2={n2} n3(modified)={}", n3);
    assert_eq!(n1, 2);
    assert_eq!(n2, 2, "second load of same text must capture again");
}
