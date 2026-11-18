use std::rc::Rc;

#[test]
fn foreach_in_if_body_is_not_framed_in_proc_unit() {
    let body = "if {1} { foreach i {1} { nosuchcmd } }";
    let unit = rtcl_parser::ScriptUnit::parse(body).expect("parse");
    let code = rtcl_parser::Compiler::compile_unit_locals(
        Rc::clone(&unit.source),
        &unit.commands,
        &[],
    );
    assert_eq!(code.foreach_info_len(), 1, "foreach should inline");
    let info = code.foreach_info(0).unwrap();
    assert!(!info.framed, "proc-body foreach must not carry body frames");
    assert!(!code.fallback, "unit must stay on the bytecode executor");
}

#[test]
fn foreach_in_if_body_with_padding_spaces() {
    let body = " if {1} { foreach i {1} { nosuchcmd } } ";
    let unit = rtcl_parser::ScriptUnit::parse(body).expect("parse");
    let code = rtcl_parser::Compiler::compile_unit_locals(
        Rc::clone(&unit.source),
        &unit.commands,
        &[],
    );
    assert_eq!(code.foreach_info_len(), 1, "foreach should inline");
    assert!(!code.foreach_info(0).unwrap().framed);
    assert!(!code.fallback);
}
