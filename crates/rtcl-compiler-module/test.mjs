// Node tests for the standalone optional compiler wasm module
// (crates/rtcl-compiler-module).  Run after ./build.sh:
//   cd crates/rtcl-compiler-module && ./build.sh && node test.mjs

import { readFileSync, statSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { loadCompilerModule, COMPILER_MODULE_ABI } from "./js/compiler.js";

const __dirname = dirname(fileURLToPath(import.meta.url));
let passed = 0;
let failed = 0;
function ok(cond, label, detail) {
    if (cond) {
        passed++;
        console.log(`  ok  ${label}`);
    } else {
        failed++;
        console.error(`FAIL  ${label}${detail !== undefined ? `: ${detail}` : ""}`);
    }
}
function assertEq(actual, expected, label) {
    ok(actual === expected, label, `expected=${JSON.stringify(expected)} actual=${JSON.stringify(actual)}`);
}

function wasmSections(bytes) {
    const out = [];
    let off = 8;
    while (off < bytes.length) {
        const id = bytes[off++];
        let size = 0, shift = 0, b;
        do { b = bytes[off++]; size |= (b & 0x7f) << shift; shift += 7; } while (b & 0x80);
        out.push({ id, bytes: bytes.slice(off, off + size) });
        off += size;
    }
    return out;
}
function customSectionNames(bytes) {
    const names = [];
    for (const s of wasmSections(bytes)) {
        if (s.id !== 0 || s.bytes.length === 0) continue;
        let len = 0, shift = 0, pos = 0, b;
        do { b = s.bytes[pos++]; len |= (b & 0x7f) << shift; shift += 7; } while (b & 0x80);
        names.push(new TextDecoder().decode(s.bytes.slice(pos, pos + len)));
    }
    return names;
}
function utf8Decode(b) { return new TextDecoder().decode(b); }

async function main() {
    const wasmPath = join(__dirname, "pkg/rtcl_compiler.wasm");
    const wasmBytes = readFileSync(wasmPath);
    const budget = Number(process.env.RTCL_COMPILER_BUDGET_BYTES || 700000);
    ok(wasmBytes.length > 8 && wasmBytes[0] === 0 && wasmBytes[1] === 0x61 && wasmBytes[2] === 0x73 && wasmBytes[3] === 0x6d,
        "artifact: wasm magic present");
    ok(wasmBytes.length <= budget, `artifact: within size budget (${wasmBytes.length} <= ${budget} bytes)`);
    const rawMod = await WebAssembly.compile(wasmBytes);
    const imports = WebAssembly.Module.imports(rawMod);
    assertEq(imports.length, 0, "independent optional module: zero imports (no engine/wasm-bindgen)");
    const exports = WebAssembly.Module.exports(rawMod).map((e) => e.name);
    for (const need of ["memory", "alloc", "rtcl_mod_exec", "res_ptr", "res_len", "rtcl_module_abi"]) {
        ok(exports.includes(need), `artifact export: ${need}`);
    }

    const cc = await loadCompilerModule(wasmBytes);
    assertEq(cc.moduleAbi, COMPILER_MODULE_ABI, "module ABI = 1 (shared world module envelope ABI)");
    function fnvHex(bytes) {
        let h = 0xcbf29ce484222325n;
        const mask = 0xffffffffffffffffn;
        for (const b of bytes) {
            h ^= BigInt(b);
            h = (h * 0x100000001b3n) & mask;
        }
        return h.toString(16).padStart(16, "0");
    }
    const ver = cc.version();
    ok(ver.includes("rtcl-towasm 1") && ver.includes("module_abi=1"), "version op reports compiler identity");

    // ── script unit ────────────────────────────────────────────────────
    const scriptRes = cc.compileScript("set __tw_probe [expr {6 * 7}]\n");
    ok(scriptRes.bytes.length > 100 && WebAssembly.validate(scriptRes.bytes), "script: emitted wasm validates");
    assertEq(fnvHex(scriptRes.bytes), "a130fe53fb016db4",
        "script: wasm-module output is byte-identical to native aot-core (golden fnv)");
    ok(scriptRes.manifest.includes("unit=script") && scriptRes.manifest.includes("abi=0x00020000"),
        "script: manifest reports unit/ABI");
    const scriptMod = new WebAssembly.Module(scriptRes.bytes);
    const scriptImports = WebAssembly.Module.imports(scriptMod).map((i) => `${i.module}.${i.name}`);
    ok(scriptImports.includes("rtcl.call") && scriptImports.includes("rtcl.set_var"),
        "script: ABI v2 runtime imports present");
    const scriptExports = WebAssembly.Module.exports(scriptMod).map((e) => e.name);
    ok(scriptExports.includes("run") && scriptExports.includes("rtcl_abi_version") && scriptExports.includes("memory"),
        "script: run/rtcl_abi_version/memory exports present");
    ok(!customSectionNames(scriptRes.bytes).includes("rtcl.debug"), "script release: no rtcl.debug section");

    const scriptDebug = cc.compileScript("set __tw_probe 1\n", { debug: true });
    ok(WebAssembly.validate(scriptDebug.bytes), "script debug: validates");
    ok(customSectionNames(scriptDebug.bytes).includes("rtcl.debug"), "script debug: rtcl.debug section emitted");

    // ── fn unit ────────────────────────────────────────────────────────
    const fnSrc = "proc add {a b} { expr {$a + $b} }\n";
    const fnRes = cc.compileFn(fnSrc, { name: "add" });
    ok(WebAssembly.validate(fnRes.bytes), "fn: emitted wasm validates");
    assertEq(fnvHex(fnRes.bytes), "0d0c087965e4c9f5",
        "fn: wasm-module output is byte-identical to native aot-core (golden fnv)");
    ok(fnRes.manifest.includes("unit=fn") && fnRes.manifest.includes("compiled=1"),
        "fn: manifest reports one compiled member");
    const fnMod = new WebAssembly.Module(fnRes.bytes);
    const fnExports = WebAssembly.Module.exports(fnMod).map((e) => e.name);
    for (const need of ["fn_add", "module_entry", "proc_main", "rtcl_jit_warm", "rtcl_abi_version", "memory"]) {
        ok(fnExports.includes(need), `fn export: ${need}`);
    }
    ok(customSectionNames(fnRes.bytes).includes("rtcl.debug") === false, "fn release: no debug map");

    // ── module unit (namespace with two procs) ──────────────────────────
    const modSrc = `
        namespace eval math {
            proc square {x} { expr {$x * $x} }
            proc sum_sq {n} {
                set s 0
                for {set i 1} {$i <= $n} {incr i} {
                    set s [expr {$s + [::math::square $i]}]
                }
                return $s
            }
        }
    `;
    const modRes = cc.compileModule(modSrc, { name: "math" });
    ok(WebAssembly.validate(modRes.bytes), "module: emitted wasm validates");
    ok(modRes.manifest.includes("unit=module") && modRes.manifest.includes("compiled=2"),
        "module: manifest reports two compiled members");
    const modExports = WebAssembly.Module.exports(new WebAssembly.Module(modRes.bytes)).map((e) => e.name);
    ok(modExports.includes("module_entry") && modExports.includes("module_fast_entry"),
        "module: multi-entry dispatcher exports present");

    // ── app unit (top-level + proc) ─────────────────────────────────────
    const appSrc = "proc add {a b} { expr {$a + $b} }\nset __tw_probe [add 20 22]\n";
    const appRes = cc.compileApp(appSrc, { name: "demo" });
    ok(WebAssembly.validate(appRes.bytes), "app: emitted wasm validates");
    assertEq(fnvHex(appRes.bytes), "8f9b7bb5e5b0aa8c",
        "app: wasm-module output is byte-identical to native aot-core (golden fnv)");
    ok(appRes.manifest.includes("unit=app") && appRes.manifest.includes("compiled=1"),
        "app: manifest reports unit + compiled member");
    const appMod = cc.compileToModule(appSrc, { unit: "app", name: "demo" });
    ok(appMod.module instanceof WebAssembly.Module, "compileToModule: host validates module");

    // ── base64 op (Tcl-world text envelope path) ────────────────────────
    const b64 = cc.compileBase64("expr {1 + 1}\n", { unit: "script" });
    const decoded = Buffer.from(b64.base64, "base64");
    ok(WebAssembly.validate(decoded), "compile-b64: base64 payload decodes to valid wasm");
    ok(b64.manifest.includes("unit=script"), "compile-b64: manifest record present");

    // ── error paths are values, not traps ───────────────────────────────
    let parseErr = null;
    try { cc.compile("if {", { unit: "script" }); } catch (e) { parseErr = e; }
    ok(parseErr && parseErr.moduleCode === "EPARSE", `parse error: throws EPARSE (${parseErr?.moduleCode})`);
    let unitErr = null;
    try { cc.compile("set x 1", { unit: "bogus" }); } catch (e) { unitErr = e; }
    ok(unitErr && unitErr.moduleCode === "EUSAGE", `bad unit: throws EUSAGE (${unitErr?.moduleCode})`);
    let fnErr = null;
    try { cc.compileFn("set x 1", { name: "missing" }); } catch (e) { fnErr = e; }
    ok(fnErr && fnErr.message.includes("not found"), "missing fn: reports not found");
    // Module remains usable after errors/traps in Rust land.
    assertEq(cc.compileScript("expr {2 + 3}\n").bytes.length > 0, true, "compiler usable after error paths");

    // Small compile-time telemetry (informational).
    const samples = [
        ["script", "set x 0; for {set i 0} {$i < 100} {incr i} { set x [expr {$x + $i}] }\n"],
        ["fn", "proc fib {n} { if {$n < 2} { return $n }; expr {[fib [expr {$n-1}]] + [fib [expr {$n-2}]]} }\n"],
    ];
    for (const [unit, src] of samples) {
        const t0 = performance.now();
        const r = cc.compile(src, { unit });
        const ms = performance.now() - t0;
        ok(ms < 200, `compile latency ${unit}: ${ms.toFixed(2)} ms (${r.bytes.length} B)`);
    }

    console.log(`\n${passed} passed, ${failed} failed`);
    if (failed > 0) process.exit(1);
}

main().catch((e) => {
    console.error(e);
    process.exit(1);
});
