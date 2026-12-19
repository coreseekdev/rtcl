// Node test for rtcl-wasm. Run via build.sh first, then: node test.js
// Exit code 0 = all assertions passed.
const { readFileSync } = require("node:fs");
const { join } = require("node:path");

let passed = 0;
let failed = 0;

function ok(cond, label, detail) {
    if (cond) {
        passed++;
        console.log(`  ok  ${label}`);
    } else {
        failed++;
        console.error(`FAIL  ${label}`);
        if (detail !== undefined) {
            console.error(`      ${detail}`);
        }
    }
}

function assertEq(actual, expected, label) {
    ok(actual === expected, label,
        `expected: ${JSON.stringify(expected)}, actual: ${JSON.stringify(actual)}`);
}

function assertThrows(fn, substr, label) {
    try {
        fn();
        ok(false, label, `expected throw containing ${JSON.stringify(substr)}, nothing thrown`);
    } catch (e) {
        const msg = String(e && e.message || e);
        ok(msg.includes(substr), label, `expected throw containing ${JSON.stringify(substr)}, got: ${msg}`);
    }
}

async function test() {
    const { default: init, RtclHandle, rtcl_abi_version } = await import("./pkg/rtcl_wasm.js");
    await init({ module_or_path: readFileSync(join(__dirname, "pkg/rtcl_wasm_bg.wasm")) });

    // ── ABI 版本 export（docs/ABI-OPT-NOTES.md §3a）────────────────────
    // worker 加载链同款校验：pkg 与宿主配对面，严格相等 v2.0。
    assertEq(typeof rtcl_abi_version, "function", "abi: rtcl_abi_version exported");
    assertEq(rtcl_abi_version(), 0x00020000, "abi: version = v2.0 (0x00020000)");

    // ── Regression: core exec ────────────────────────────────────────────
    const rtcl = new RtclHandle();
    assertEq(rtcl.exec("expr {1 + 2}"), "3", "exec: expr arithmetic");
    assertEq(rtcl.exec("set x 42; expr {$x * 2}"), "84", "exec: variable state persists");
    assertEq(rtcl.exec("proc add2 {a b} { expr {$a + $b} }; add2 3 4"), "7", "exec: user proc");
    assertEq(rtcl.exec("string length \"Hello World\""), "11", "exec: string length");
    assertEq(rtcl.exec("set lst {1 2 3}; lappend lst 4; set lst"), "1 2 3 4", "exec: lappend");
    assertEq(rtcl.exec("set sum 0; for {set i 1} {$i <= 10} {incr i} { incr sum $i }; set sum"), "55", "exec: for loop");
    assertThrows(() => rtcl.exec("expr {1 / 0}"), "divide by zero", "exec: error propagates to JS");

    // ── stdlib general AOT mini prelude (parray/readfile/writefile/foreachline)
    assertEq(rtcl.exec("namespace which -command parray"), "::parray", "stdlib AOT: parray");
    assertEq(rtcl.exec("namespace which -command readFile"), "::readFile", "stdlib AOT: readFile");
    assertEq(rtcl.exec("namespace which -command writeFile"), "::writeFile", "stdlib AOT: writeFile");
    assertEq(rtcl.exec("namespace which -command foreachLine"), "::foreachLine", "stdlib AOT: foreachLine");
    assertEq(rtcl.exec("info args foreachLine"), "varName filename body", "stdlib AOT: foreachLine proc body");

    // ── JS-registered commands ───────────────────────────────────────────
    rtcl.register_command("greet", (name) => `Hello ${name} from JS!`);
    assertEq(rtcl.exec("greet World"), "Hello World from JS!", "js command: single arg");

    rtcl.register_command("add", (a, b) => Number(a) + Number(b));
    assertEq(rtcl.exec("add 2 3"), "5", "js command: multiple args, numeric return");

    rtcl.register_command("pick", (...args) => args.join("|"));
    assertEq(rtcl.exec("pick a b c"), "a|b|c", "js command: rest args");

    // ── Per-instance isolation ───────────────────────────────────────────
    const a = new RtclHandle();
    const b = new RtclHandle();
    a.register_command("helper", (x) => `A:${x}`);
    b.register_command("helper", (x) => `B:${x}`);
    assertEq(a.exec("helper q"), "A:q", "isolation: instance A uses its own callback");
    assertEq(b.exec("helper q"), "B:q", "isolation: instance B uses its own callback");

    // ── Unregister ───────────────────────────────────────────────────────
    rtcl.register_command("temp_cmd", () => "temp");
    assertEq(rtcl.exec("temp_cmd"), "temp", "unregister: command works before removal");
    assertEq(rtcl.unregister_command("temp_cmd"), true, "unregister: returns true for existing command");
    assertThrows(() => rtcl.exec("temp_cmd"), "invalid command", "unregister: command gone after removal");
    assertEq(rtcl.unregister_command("temp_cmd"), false, "unregister: returns false for missing command");

    // ── Tcl reader completeness (REPL multi-line support) ────────────────
    assertEq(rtcl.is_complete("set x 1"), true, "is_complete: single command");
    assertEq(rtcl.is_complete("set x {"), false, "is_complete: unclosed brace");
    assertEq(rtcl.is_complete("set x {a\nb\nc}"), true, "is_complete: closed multi-line brace");
    assertEq(rtcl.is_complete('puts "unclosed'), false, "is_complete: unclosed quote");
    assertEq(rtcl.is_complete("set i [expr 1 +"), false, "is_complete: unclosed bracket");
    assertEq(rtcl.is_complete("set a 1 \\"), true, "is_complete: bare trailing backslash (tclsh parity)");

    // ── Output handler (puts redirection) ────────────────────────────────
    const out = [];
    rtcl.set_output_handler((s) => out.push(s));
    rtcl.exec('puts "hello"; puts -nonewline "no-newline"');
    assertEq(out.join(""), "hello\nno-newline", "output handler: puts writes routed to JS");

    // ── JS error propagation (readable message, not Rust Debug noise) ────
    rtcl.register_command("boom", () => { throw new Error("kaboom"); });
    let boomMsg = "";
    try { rtcl.exec("boom"); } catch (e) { boomMsg = String(e && e.message || e); }
    assertEq(boomMsg, "JS command 'boom' error: kaboom", "js error: message propagates cleanly");

    // ── OO runtime module: dynamically addable / removable / autoloaded ───
    const ooH = new RtclHandle();
    const ooEntry0 = ooH.runtimeModules().find((m) => m.name === "oo");
    assertEq(!!ooEntry0, true, "oo module: registered but not loaded");
    assertEq(ooEntry0.loaded, false, "oo module: eager load is off");
    assertEq(ooH.exec("namespace exists ::oo"), "0", "oo module: ::oo absent before load");
    ooH.loadRuntimeModule("oo");
    assertEq(ooH.runtimeModules().find((m) => m.name === "oo").loaded, true,
        "oo module: loadRuntimeModule adds it dynamically");
    assertEq(ooH.exec("namespace exists ::oo"), "1", "oo module: ::oo present after load");
    assertEq(ooH.exec("oo::class create DynOo; set i [DynOo new]; info object class $i"),
        "::DynOo", "oo module: loaded classes/methods work");
    assertEq(ooH.unloadRuntimeModule("oo"), true, "oo module: unload removes it");
    assertEq(ooH.exec("namespace exists ::oo"), "0", "oo module: ::oo gone after unload");
    assertEq(ooH.exec("::rtcl::module load oo; namespace exists ::oo"), "1",
        "oo module: Tcl ::rtcl::module load adds it");
    assertEq(ooH.unloadRuntimeModule("oo"), true, "oo module: unload before autoload probe");
    assertEq(ooH.exec("list [catch {oo::class create AutoOo}] [namespace exists ::oo]"),
        "0 1", "oo module: first oo:: command autoloads it");
    assertEq(ooH.exec("AutoOo create AutoObj; info object class AutoObj"), "::AutoOo",
        "oo module: autoloaded class works");

    // ── ByteCodeUnit command modules (ui/http/log/rules): unload/reload ──
    assertEq(rtcl.runtimeModules().find((m) => m.name === "ui").loaded, true,
        "bytecode modules: ui loaded by std handle");
    assertEq(rtcl.unloadRuntimeModule("ui"), true, "bytecode modules: unload ui");
    assertEq(rtcl.exec("namespace exists ::ui"), "0", "bytecode modules: ui namespace removed");
    assertEq(rtcl.loadRuntimeModule("ui"), undefined, "bytecode modules: reload ui from bytecode");
    assertEq(rtcl.exec("namespace exists ::ui"), "1", "bytecode modules: ui namespace restored");
    assertEq(rtcl.exec("if {[namespace which -command ::ui::catalog] eq {}} {set r 0} else {set r 1}; set r"),
        "1", "bytecode modules: ui proc available after reload");

    console.log(`\n${passed} passed, ${failed} failed`);
    if (failed > 0) process.exit(1);
}

test().catch((e) => {
    console.error(e);
    process.exit(1);
});
