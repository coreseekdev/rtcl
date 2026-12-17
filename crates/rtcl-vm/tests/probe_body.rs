#[test]
fn probe_v2_body() {
    use rtcl_vm::interp::runtime_modules::HostModuleDef;
    use rtcl_vm::interp::Interp;
    let mut interp = Interp::new();
    interp.register_host_module(
        "binmod",
        HostModuleDef {
            commands: vec![(
                "::binmod::echo".into(),
                vec!["v2_bridge".into(), "binmod".into(), "echo".into()],
            )],
        },
    );
    interp.eval("load binmod").unwrap();
    println!(
        "body=[{}]",
        interp.eval("info body ::binmod::echo").unwrap()
    );
    println!(
        "args-linfo=[{}]",
        interp
            .eval("proc probe2 {args} { return [llength $args] }; probe2 x y")
            .unwrap()
    );
}
