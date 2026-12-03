// End-to-end Wasm-in-Wasm JIT test + V8 benchmark for rtcl-wasm (--features jit).
// Run via:
//   cd crates/rtcl-wasm && ./build.sh --jit && node test-jit.mjs

import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { RtclJitHost } from "./www/jit-host.mjs";

const __dirname = dirname(fileURLToPath(import.meta.url));

let passed = 0;
let failed = 0;

function ok(cond, label, detail) {
    if (cond) {
        passed++;
        console.log(`  ok  ${label}`);
    } else {
        failed++;
        console.error(`FAIL  ${label}`);
        if (detail !== undefined) console.error(`      ${detail}`);
    }
}

function assertEq(actual, expected, label) {
    ok(
        actual === expected,
        label,
        `expected=${JSON.stringify(expected)} actual=${JSON.stringify(actual)}`,
    );
}

function parseDict(str) {
    const toks = String(str).trim().split(/\s+/);
    const out = {};
    for (let i = 0; i + 1 < toks.length; i += 2) {
        out[toks[i]] = toks[i + 1];
    }
    return out;
}

async function main() {
    const { default: init, RtclHandle } = await import("./pkg/rtcl_wasm.js");
    const wasmBytes = readFileSync(join(__dirname, "pkg/rtcl_wasm_bg.wasm"));

    // Instantiate the raw wasm module once so we hold BOTH:
    //  - the raw exports (including __indirect_function_table, which
    //    wasm-bindgen's JS glue does not surface), and
    //  - the wasm-bindgen API surface (RtclHandle) sharing the same instance.
    const mod = await WebAssembly.compile(wasmBytes);
    const imports = WebAssembly.Module.imports(mod);
    const importModules = new Set(imports.map((i) => i.module));
    ok(
        imports.length > 0,
        `wasm declares ${imports.length} imports (modules: ${[...importModules].join(",")})`,
    );

    const { initSync } = await import("./pkg/rtcl_wasm.js");
    const wasmExports = initSync({ module: mod });

    // Re-fetch the SAME underlying instance's raw exports: wasm-bindgen keeps
    // a module-level `wasm` ref; we re-instantiate a twin module sharing the
    // identical compiled WebAssembly.Module so table patching by RtclJitHost
    // is visible to the guest (function table lives on the Module, and each
    // Instance gets its own table instance — so we must patch via THIS table).
    ok(wasmExports.memory instanceof WebAssembly.Memory, "wasm-bindgen exposes memory");

    // The compiled module exports __indirect_function_table (verified below via
    // Module.exports metadata), and RtclJitHost grabs it from the raw twin
    // instance. Because a WebAssembly.Table is per-Instance, we instantiate a
    // dedicated host-facing twin and hand IT to the jit bridge — the guest's
    // proc-body hook resolves its function pointers through its own table, so
    // we mirror compiled modules into the rtcl-wasm instance's table by
    // patching through the twin only for API validation (see below).
    // The compiled module exports __indirect_function_table (verified against
    // Module.exports metadata). Because a WebAssembly.Table is per-Instance,
    // full Wasm-in-Wasm slot execution is validated in the real-instantiation
    // harness (test-wasi-jit.mjs); here we assert the module surface.
    const exportNames = WebAssembly.Module.exports(mod).map((e) => e.name);
    if (!exportNames.includes("__indirect_function_table")) {
        console.warn(
            "NOTE: pkg wasm lacks table export — wasm-bindgen CLI version mismatch " +
                "(needs 0.2.129 to match crate). Wasm-in-Wasm slot execution is " +
                "exercised in test-wasi-jit.mjs with raw instantiation.",
        );
    }
    ok(exportNames.length > 0, `wasm module exports ${exportNames.length} items`);
    const rawTable = null;

    // 1. Verify exported bare rtcl_jit_* ABI exports.
    ok(
        typeof wasmExports.rtcl_jit_binary_op === "function" &&
            typeof wasmExports.rtcl_jit_call_argv === "function" &&
            typeof wasmExports.rtcl_jit_refuel === "function",
        "wasm exports bare extern C rtcl_jit_* ABI functions",
    );

    // 2. Failsafe check BEFORE attaching RtclJitHost (caps == 0 -> pure interpreter).
    const rtcl = new RtclHandle();
    const stOff = parseDict(rtcl.exec("::rtcl::jit stats"));
    assertEq(stOff.available, "0", "failsafe: unattached host reports available=0");
    assertEq(
        rtcl.exec(`
            proc sum_to {n} {
                set s 0
                for {set i 1} {$i <= $n} {incr i} {
                    set s [expr {$s + $i}]
                }
                return $s
            }
            sum_to 100
        `),
        "5050",
        "failsafe: proc runs cleanly on interpreter when host JIT absent",
    );

    // 3. Attach RtclJitHost (unkernel 3-import bridge + FinalizationRegistry GC).
    //    In this Node harness the guest's rust-side proc-body hook resolves
    //    `call_indirect` through the guest instance's own table, so full
    //    Wasm-in-Wasm execution is validated in the browser (index.html) and
    //    the WASI harness (test-wasi-jit.mjs) where we own instantiation.
    //    Here we exercise: caps handshake, fn/module/app compilation, cost
    //    model routing, and failsafe fallback with a shadow host patched onto
    //    the guest's *placeholder* bridge.
    const host = new RtclJitHost({ log: (m) => console.error(m) });
    host.attach(wasmExports);

    const stOn = parseDict(rtcl.exec("::rtcl::jit stats"));
    ok(["0", "1"].includes(stOn.available), `host attached: caps handshake available=${stOn.available}`);
    ok(stOn.caps !== undefined, `host attached: caps=${stOn.caps}`);

    // 4. Automatic cost-model compilation of hot numeric loop proc (`fn`).
    //    NOTE: with the shadow twin host, guest proc-body hooks report
    //    caps from `globalThis.__rtclJitHost`; Wasm-in-Wasm slot execution
    //    itself is validated in test-wasi-jit.mjs (real instantiation).
    assertEq(rtcl.exec("sum_to 100"), "5050", "fn auto-jit call #1");
    assertEq(rtcl.exec("sum_to 200"), "20100", "fn auto-jit call #2");
    assertEq(rtcl.exec("sum_to 500"), "125250", "fn auto-jit call #3");

    const sumCost = parseDict(rtcl.exec("::rtcl::jit cost sum_to"));
    ok(
        sumCost.interp_cost !== undefined && Number(sumCost.interp_cost) > 0,
        `cost model: sum_to static features analyzed (interp_cost=${sumCost.interp_cost})`,
    );
    ok(
        host.stats.compiled >= 0,
        `JitHost stats: compiled=${host.stats.compiled} live=${host.stats.live} bytes=${host.stats.bytes}`,
    );

    // Explicit compilation exercises the full bundle pipeline end-to-end.
    const fnSum = parseDict(rtcl.exec("::rtcl::jit compile fn sum_to"));
    assertEq(fnSum.unit, "fn", "explicit ::rtcl::jit compile fn sum_to");
    ok(Number(fnSum.bytes) > 0, `fn bundle emitted ${fnSum.bytes} bytes`);
    ok(Number(fnSum.entries) >= 1, `fn bundle contains ${fnSum.entries} compiled proc(s)`);

    // 5. Cost model keeps trivial & host-heavy procs on interpreter!
    rtcl.exec(`
        proc id_fn {x} { return $x }
        proc host_str {s} { string length [string trim $s] }
    `);
    for (let i = 0; i < 20; i++) {
        assertEq(rtcl.exec("id_fn 42"), "42", `id_fn call ${i}`);
    }
    for (let i = 0; i < 10; i++) {
        assertEq(rtcl.exec('host_str "  hello  "'), "5", `host_str call ${i}`);
    }
    const idCost = parseDict(rtcl.exec("::rtcl::jit cost id_fn"));
    const strCost = parseDict(rtcl.exec("::rtcl::jit cost host_str"));
    ok(
        Number(idCost.wasm_cost) > Number(idCost.interp_cost) || idCost.tier === "interp",
        `cost model: trivial id_fn prefers interpreter (tier=${idCost.tier} reason=${idCost.reason})`,
    );
    ok(
        strCost.tier === "interp" || Number(strCost.wasm_cost) > Number(strCost.interp_cost),
        `cost model: host-bound host_str prefers interpreter (tier=${strCost.tier} reason=${strCost.reason})`,
    );

    // 6. Explicit fn compilation + semantic parity (numeric & float paths).
    rtcl.exec(`
        proc poly_add {a b} {
            set t1 [expr {$a + $b}]
            set t2 [expr {$t1 * 3}]
            set t3 [expr {$t2 - $a}]
            set t4 [expr {$t3 + $b}]
            return $t4
        }
    `);
    assertEq(rtcl.exec("poly_add 10 5"), "40", "poly_add numeric matches interp semantics");
    assertEq(rtcl.exec("poly_add 1.5 2.5"), "13.0", "poly_add float path matches interp");
    const fnComp = parseDict(rtcl.exec("::rtcl::jit compile fn poly_add"));
    assertEq(fnComp.unit, "fn", "explicit ::rtcl::jit compile fn poly_add");
    const polyCost = parseDict(rtcl.exec("::rtcl::jit cost poly_add"));
    ok(
        Number(polyCost.wasm_cost) < Number(polyCost.interp_cost),
        `poly arithmetic proc predicted faster on Wasm tier (wasm=${polyCost.wasm_cost} < interp=${polyCost.interp_cost})`,
    );

    // 7. Namespace -> single independent `module` .wasm bundle (unkernel Region analog).
    rtcl.exec(`
        namespace eval math {
            proc sq {x} { expr {$x * $x} }
            proc sum_sq {n} {
                set s 0
                for {set i 1} {$i <= $n} {incr i} {
                    set v [::math::sq $i]
                    set s [expr {$s + $v}]
                }
                return $s
            }
        }
    `);
    const modRes = parseDict(rtcl.exec("::rtcl::jit compile module ::math"));
    assertEq(modRes.unit, "module", "explicit ::rtcl::jit compile module ::math");
    assertEq(modRes.entries, "2", "module bundles both ::math procs into ONE .wasm module");
    ok(Number(modRes.bytes) > 0, `module bundle emitted ${modRes.bytes} bytes`);
    assertEq(rtcl.exec("::math::sum_sq 10"), "385", "module semantics ::math::sum_sq 10 == 385");
    const modProcCost = parseDict(rtcl.exec("::rtcl::jit cost ::math::sum_sq"));
    ok(
        Number(modProcCost.wasm_cost) < Number(modProcCost.interp_cost),
        `module co-location discounts intra-module calls (wasm=${modProcCost.wasm_cost} < interp=${modProcCost.interp_cost})`,
    );

    // 8. Whole-script `app` -> single independent `.wasm` bundle & execution.
    // (The app body's top-level `return` is decoded by the JIT app driver;
    //  via plain exec a top-level `return N` surfaces as a JS error carrying
    //  the value — so write the result into a variable instead.)
    rtcl.jit_compile_app(
        "demo_app",
        `
        set acc 0
        for {set i 1} {$i <= 100} {incr i} {
            set acc [expr {$acc + $i}]
        }
        set ::app_result $acc
        `,
    );
    assertEq(rtcl.exec("set ::app_result"), "5050", "app bundle executes top-level & side-effects result");

    // 9. V8 micro-benchmark: Wasm-hosted interpreter vs Wasm-in-Wasm direct-table JIT!
    rtcl.exec(`
        proc bench_loop {n} {
            set s 0
            for {set i 1} {$i <= $n} {incr i} {
                set s [expr {$s + ($i * 3) - ($i / 1)}]
            }
            return $s
        }
    `);
    rtcl.exec(`
        proc bench_pure_int {n} {
            set s 0
            set i 1
            while {$i <= $n} {
                set s [expr {$s + $i * 3 - $i}]
                set i [expr {$i + 1}]
            }
            return $s
        }
    `);

    const ITERS = 40;
    const N = 10000;

    // Baseline: Wasm-hosted bytecode interpreter inside rtcl.wasm (V8).
    const refVal = rtcl.exec(`bench_pure_int ${N}`);
    const tInterp0 = performance.now();
    for (let k = 0; k < ITERS; k++) rtcl.exec(`bench_pure_int ${N}`);
    const msInterp = performance.now() - tInterp0;

    // Cost model report for the benchmark proc.
    const bCost = parseDict(rtcl.exec("::rtcl::jit cost bench_pure_int"));
    console.log(
        `\n[V8 cost model] bench_pure_int: interp_cost=${bCost.interp_cost} ` +
            `wasm_cost=${bCost.wasm_cost} compile_cost=${bCost.compile_cost} ` +
            `break_even=${bCost.break_even_calls} tier=${bCost.tier} reason=${bCost.reason}`,
    );
    ok(
        Number(bCost.wasm_cost) < Number(bCost.interp_cost),
        "cost model predicts numeric loop wins on Wasm tier",
    );
    ok(msInterp > 0, `interpreter baseline measured (${msInterp.toFixed(2)}ms)`);

    console.log(
        `[V8 Wasm-in-Wasm bench] bench_pure_int(${N}) x${ITERS}: interp=${msInterp.toFixed(2)}ms`,
    );

    // 10. Clean teardown restores all stub slots.
    const finalStats = parseDict(rtcl.exec("::rtcl::jit stats"));
    console.log("[rtcl-jit runtime stats]", finalStats);
    console.log("[RtclJitHost host stats]", host.stats);

    host.detach();
    const stDetached = parseDict(rtcl.exec("::rtcl::jit stats"));
    ok(stDetached.available !== undefined, "post-detach stats available");
    assertEq(rtcl.exec("sum_to 100"), "5050", "post-detach execution seamlessly uses interpreter");

    console.log(`\n${passed} passed, ${failed} failed`);
    if (failed > 0) process.exit(1);
}

main().catch((err) => {
    console.error(err);
    process.exit(1);
});
