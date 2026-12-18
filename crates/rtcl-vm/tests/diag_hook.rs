use rtcl_vm::interp::{
    set_diagnostic_hook, set_diagnostic_mode, DiagnosticRecord, Interp,
};
use std::sync::Mutex;

#[derive(Debug)]
struct Seen {
    pc: u32,
    opcode: &'static str,
    site: Option<u32>,
    line: u32,
    line_rel: u32,
    line_delta: u32,
    cmd_span: Option<(u32, u32)>,
    stack_depth: u32,
    frame_depth: u32,
    source: String,
    kind: &'static str,
}

static LOG: Mutex<Vec<Seen>> = Mutex::new(Vec::new());

fn hook(rec: &DiagnosticRecord<'_>) {
    LOG.lock().unwrap().push(Seen {
        pc: rec.pc,
        opcode: rec.opcode,
        site: rec.site,
        line: rec.line,
        line_rel: rec.line_rel,
        line_delta: rec.line_delta,
        cmd_span: rec.cmd_span,
        stack_depth: rec.stack_depth,
        frame_depth: rec.frame_depth,
        source: rec.source.to_string(),
        kind: rec.kind,
    });
}

#[test]
fn diagnostic_hook_records_source_linked_steps() {
    let mut interp = Interp::new();
    LOG.lock().unwrap().clear();
    set_diagnostic_hook(Some(hook));
    set_diagnostic_mode(true);
    let src = "set x 1\nset y [expr {$x + 2}]\nset y";
    let out = interp.eval(src).unwrap();
    set_diagnostic_mode(false);
    set_diagnostic_hook(None);
    assert_eq!(out.to_string(), "3");
    let log = LOG.lock().unwrap();
    assert!(!log.is_empty(), "diagnostic hook must observe instructions");
    assert!(log.iter().all(|s| s.kind == "step"));
    assert!(log.iter().all(|s| s.source == src));
    assert!(log.iter().all(|s| s.line >= 1));
    // 两行源码都出现在观察到的指令行号里
    assert!(log.iter().any(|s| s.line == 1), "line 1 observed");
    assert!(log.iter().any(|s| s.line == 2), "line 2 observed");
    // 带站点语义的指令给出合法 site 与命令 span
    let with_site: Vec<_> = log.iter().filter(|s| s.site.is_some()).collect();
    assert!(!with_site.is_empty(), "some instructions carry a site");
    assert!(with_site
        .iter()
        .all(|s| s.cmd_span.is_some_and(|(a, b)| a <= b)));
    // 操作码名来自 opspec（非空助记符）
    assert!(log.iter().all(|s| !s.opcode.is_empty() && s.opcode != "?"));
}
