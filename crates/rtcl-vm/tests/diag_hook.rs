use rtcl_vm::interp::{
    clear_diagnostic_breakpoints, diagnostic_source_fnv, set_diagnostic_breakpoints,
    set_diagnostic_hook, set_diagnostic_mode, DiagnosticBreakpoint, DiagnosticRecord, Interp,
};
use std::sync::Mutex;

#[derive(Debug)]
struct Seen {
    version: u16,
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
static TEST_LOCK: Mutex<()> = Mutex::new(());

fn hook(rec: &DiagnosticRecord<'_>) {
    LOG.lock().unwrap().push(Seen {
        version: rec.version,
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

fn take_log() -> Vec<Seen> {
    std::mem::take(&mut *LOG.lock().unwrap())
}

#[test]
fn diagnostic_hook_records_source_linked_steps() {
    let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut interp = Interp::new();
    let _ = take_log();
    set_diagnostic_hook(Some(hook));
    set_diagnostic_mode(true);
    clear_diagnostic_breakpoints();
    let src = "set x 1\nset y [expr {$x + 2}]\nset y";
    let out = interp.eval(src).unwrap();
    let log = take_log();
    assert_eq!(out.to_string(), "3");
    assert!(!log.is_empty(), "diagnostic hook must observe instructions");
    assert!(log.iter().all(|s| s.version == 1));
    assert!(log.iter().all(|s| s.source == src));
    assert!(log.iter().all(|s| s.line >= 1));
    assert!(log.iter().any(|s| s.kind == "step"));
    assert!(log.iter().all(|s| matches!(
        s.kind,
        "step" | "breakpoint" | "trace_enter" | "trace_leave" | "error"
    )));
    assert!(log.iter().any(|s| s.line == 1), "line 1 observed");
    assert!(log.iter().any(|s| s.line == 2), "line 2 observed");
    let with_site: Vec<_> = log.iter().filter(|s| s.site.is_some()).collect();
    assert!(!with_site.is_empty(), "some instructions carry a site");
    assert!(with_site
        .iter()
        .all(|s| s.cmd_span.is_some_and(|(a, b)| a <= b) || s.kind != "step"));
    assert!(log.iter().all(|s| !s.opcode.is_empty() && s.opcode != "?"));
}

#[test]
fn diagnostic_events_cover_breakpoint_trace_error_disassemble() {
    let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut interp = Interp::new();
    let _ = take_log();
    set_diagnostic_hook(Some(hook));
    set_diagnostic_mode(true);
    let src = "proc f {x} { expr {$x + 1} }\nset r [f 2]\ncatch {error boom} m\nset m";
    set_diagnostic_breakpoints(vec![DiagnosticBreakpoint {
        source_fnv: diagnostic_source_fnv(src),
        line: 1,
        word_index: None,
    }]);
    let out = interp.eval(src).unwrap();
    assert_eq!(out.to_string(), "boom");
    let log = take_log();
    clear_diagnostic_breakpoints();
    assert!(
        log.iter().any(|s| s.kind == "breakpoint"),
        "breakpoint event"
    );
    assert!(
        log.iter().any(|s| s.kind == "trace_enter"),
        "trace_enter event"
    );
    assert!(
        log.iter().any(|s| s.kind == "trace_leave"),
        "trace_leave event"
    );
    assert!(log.iter().any(|s| s.kind == "error"), "error event");
    if let Some(te) = log.iter().find(|s| s.kind == "trace_enter") {
        assert!(log
            .iter()
            .any(|s| s.kind == "step" && s.pc == te.pc && s.opcode == te.opcode));
    }
    let _ = take_log();
    let text = interp.eval("::rtcl::disassemble {set x 1}").unwrap();
    assert!(!text.as_str().is_empty());
    let dlog = take_log();
    let dis_records: Vec<_> = dlog.iter().filter(|s| s.kind == "disassemble").collect();
    assert!(!dis_records.is_empty(), "disassemble records");
    assert!(dis_records
        .iter()
        .all(|s| !s.opcode.is_empty() && s.opcode != "?" && s.version == 1));
    set_diagnostic_mode(false);
    set_diagnostic_hook(None);
    clear_diagnostic_breakpoints();
}
