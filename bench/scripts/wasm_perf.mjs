// wasm_perf.mjs — reproducible Node benchmark for the wasm engine/world:
//   * wasm compile/instantiate/startup latency (WebAssembly.compile,
//     wasm-bindgen init, handle construction, RtclWorld.create, package
//     parse/verify and module hot replacement)
//   * steady-state Tcl runtime on bench/cases/*.tcl
//
// Usage:
//   cd crates/rtcl-wasm && ./build.sh --world && node ../../bench/scripts/wasm_perf.mjs
//   node bench/scripts/wasm_perf.mjs [--pkg <dir>] [--json]
//
// Wall time is reported for startup/compile metrics; Tcl runtime also reports
// CPU time (process.cpuUsage) so contention on a shared machine does not distort
// A/B comparisons.  Keep the workload inline / file-driven identical so
// before/after comparisons stay apples-to-apples.

import { readFileSync, existsSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { performance } from "node:perf_hooks";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "../..");
const args = process.argv.slice(2);
let pkgDir = resolve(repo, "crates/rtcl-wasm/pkg");
let jsonOut = false;
for (let i = 0; i < args.length; i++) {
    if (args[i] === "--pkg") pkgDir = resolve(args[++i]);
    else if (args[i] === "--json") jsonOut = true;
    else {
        console.error("usage: wasm_perf.mjs [--pkg <dir>] [--json]");
        process.exit(2);
    }
}

function median(a) {
    const s = [...a].sort((x, y) => x - y);
    return s[Math.floor(s.length / 2)];
}

function cpuMs() {
    const u = process.cpuUsage();
    return (u.user + u.system) / 1000;
}

function timeSync(fn, reps = 5) {
    fn(); // warmup
    const wall = [];
    const cpu = [];
    for (let i = 0; i < reps; i++) {
        const c0 = cpuMs();
        const w0 = performance.now();
        fn();
        wall.push(performance.now() - w0);
        cpu.push(cpuMs() - c0);
    }
    return { wall: median(wall), cpu: median(cpu) };
}

async function timeAsync(fn, reps = 5) {
    await fn(); // warmup
    const wall = [];
    const cpu = [];
    for (let i = 0; i < reps; i++) {
        const c0 = cpuMs();
        const w0 = performance.now();
        await fn();
        wall.push(performance.now() - w0);
        cpu.push(cpuMs() - c0);
    }
    return { wall: median(wall), cpu: median(cpu) };
}

async function main() {
    const jsPath = join(pkgDir, "rtcl_wasm.js");
    const wasmPath = join(pkgDir, "rtcl_wasm_bg.wasm");
    if (!existsSync(jsPath) || !existsSync(wasmPath)) {
        console.error(`wasm_perf: missing ${jsPath} / ${wasmPath} (run crates/rtcl-wasm/build.sh --world)`);
        process.exit(2);
    }
    const wasmBytes = readFileSync(wasmPath);
    const compileTimes = [];
    let mod;
    for (let i = 0; i < 5; i++) {
        const t0 = performance.now();
        mod = await WebAssembly.compile(wasmBytes);
        compileTimes.push(performance.now() - t0);
    }
    const compileMs = median(compileTimes);

    const m = await import(pathToFileURL(jsPath).href);
    const it0 = performance.now();
    const ic0 = cpuMs();
    await m.default({ module_or_path: mod });
    const initMs = performance.now() - it0;
    const initCpuMs = cpuMs() - ic0;

    // First handle: pays V8 lazy of the Interp::new path; later handles are
    // steady state.  Reused for the runtime cases below.
    const firstH0 = performance.now();
    const firstC0 = cpuMs();
    const h = new m.RtclHandle();
    h.set_output_handler(() => {});
    h.exec("expr {1 + 1}");
    const firstHandleMs = performance.now() - firstH0;
    const firstHandleCpuMs = cpuMs() - firstC0;

    const newDefault = [];
    for (let i = 0; i < 6; i++) {
        const t0 = performance.now();
        const x = new m.RtclHandle();
        x.set_output_handler(() => {});
        x.exec("expr {1 + 1}");
        newDefault.push(performance.now() - t0);
    }
    const newBare = [];
    if (typeof m.rtcl_new_handle_bare === "function") {
        for (let i = 0; i < 6; i++) {
            const t0 = performance.now();
            const x = m.rtcl_new_handle_bare();
            x.set_output_handler(() => {});
            x.exec("expr {1 + 1}");
            newBare.push(performance.now() - t0);
        }
    }

    // Steady-state Tcl benchmark cases (bench/cases/*.tcl).  Each case runs
    // once as a warmup, then median of 7 wall + CPU samples.
    const cases = [
        ["arith", "arith_loop.tcl"],
        ["fib", "proc_fib.tcl"],
        ["list", "list_ops.tcl"],
        ["dict", "dict_ops.tcl"],
        ["str", "string_build.tcl"],
        ["var", "var_incr.tcl"],
    ];
    const runtime = {};
    const runtimeCpu = {};
    for (const [label, file] of cases) {
        const script = readFileSync(join(repo, "bench/cases", file), "utf8");
        h.exec(script); // warmup
        const wall = [];
        const cpu = [];
        for (let i = 0; i < 7; i++) {
            const c0 = cpuMs();
            const t0 = performance.now();
            h.exec(script);
            wall.push(performance.now() - t0);
            cpu.push(cpuMs() - c0);
        }
        runtime[label] = median(wall);
        runtimeCpu[label] = median(cpu);
    }

    // World compile/startup path: parse/verify (cold copy + cached identity),
    // package module compile cache, prelude-script boot snapshot reuse,
    // baseline template cache, and same-package module replacement.
    const worldMetrics = {};
    const zipPath = join(pkgDir, "rtcl_stdlib.zip");
    if (existsSync(zipPath)) {
        const { parsePackage, RtclWorld, precompilePackage } = await import(
            pathToFileURL(join(repo, "crates/rtcl-wasm/www/world.js")).href
        );
        const pkgBytes = readFileSync(zipPath);
        const parseCold = await timeSync(() => parsePackage(pkgBytes.slice()), 4);
        worldMetrics.parse_package_cold_ms = parseCold.wall;
        const parseWarm = await timeSync(() => parsePackage(pkgBytes), 4);
        worldMetrics.parse_package_ms = parseWarm.wall;
        const precompile = await timeAsync(() => precompilePackage(pkgBytes, { debug: false }), 4);
        worldMetrics.precompile_package_ms = precompile.wall;

        const create = await timeAsync(async () => {
            const w = await RtclWorld.create({
                newHandle: m.rtcl_new_handle_bare,
                packageBytes: pkgBytes,
                rawExports: m.__rtclRawExports(),
                id: "bench-world-create",
            });
            w.eval("set __bench_world_ready 1");
        }, 5);
        worldMetrics.world_create_ms = create.wall;
        worldMetrics.world_create_cpu_ms = create.cpu;

        const w = await RtclWorld.create({
            newHandle: m.rtcl_new_handle_bare,
            packageBytes: pkgBytes,
            rawExports: m.__rtclRawExports(),
            id: "bench-world-replace",
        });
        const replace = await timeAsync(() => w.replaceModule("stdlib", { packageBytes: pkgBytes }), 4);
        worldMetrics.replace_module_same_pkg_ms = replace.wall;
        worldMetrics.replace_module_same_pkg_cpu_ms = replace.cpu;

        const snapshot = await timeSync(() => w.snapshot(), 4);
        worldMetrics.world_snapshot_ms = snapshot.wall;
        worldMetrics.world_snapshot_cpu_ms = snapshot.cpu;
    }

    const out = {
        engine_bytes: wasmBytes.length,
        compile_ms: compileMs,
        init_ms: initMs,
        init_cpu_ms: initCpuMs,
        first_handle_ms: firstHandleMs,
        first_handle_cpu_ms: firstHandleCpuMs,
        new_handle_ms: median(newDefault),
        new_handle_bare_ms: newBare.length ? median(newBare) : null,
        runtime_ms: runtime,
        runtime_cpu_ms: runtimeCpu,
        world: worldMetrics,
        node: process.version,
    };
    if (jsonOut) {
        console.log(JSON.stringify(out));
    } else {
        console.log("wasm_perf (node " + process.version + ", " + pkgDir + ")");
        console.log("  engine bytes:            " + out.engine_bytes);
        console.log("  WebAssembly.compile:     " + out.compile_ms.toFixed(2) + " ms");
        console.log("  wasm-bindgen init:       " + out.init_ms.toFixed(2) + " ms");
        console.log("  first handle + expr:     " + out.first_handle_ms.toFixed(2) + " ms");
        console.log("  new handle (default):    " + out.new_handle_ms.toFixed(2) + " ms");
        if (out.new_handle_bare_ms !== null) {
            console.log("  new handle (bare):       " + out.new_handle_bare_ms.toFixed(2) + " ms");
        }
        console.log("  runtime (median ms; wall / cpu):");
        for (const [k, v] of Object.entries(runtime)) {
            console.log("    " + k.padEnd(8) + v.toFixed(2) + " / " + runtimeCpu[k].toFixed(2));
        }
        if (Object.keys(worldMetrics).length) {
            console.log("  world compile/startup (median ms):");
            for (const [k, v] of Object.entries(worldMetrics)) {
                console.log("    " + k.padEnd(32) + v.toFixed(2));
            }
        }
    }
}

main().catch((e) => {
    console.error(e);
    process.exit(1);
});
