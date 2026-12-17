// compiler_perf.mjs — benchmark the independent optional Tcl → wasm compiler
// module (`crates/rtcl-compiler-module/pkg/rtcl_compiler.wasm`).
//
// Usage:
//   cd crates/rtcl-compiler-module && ./build.sh
//   node bench/scripts/compiler_perf.mjs [--wasm <path>] [--json]

import { readFileSync, statSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { performance } from "node:perf_hooks";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "../..");
let wasmPath = join(repo, "crates/rtcl-compiler-module/pkg/rtcl_compiler.wasm");
let jsonOut = false;
const args = process.argv.slice(2);
for (let i = 0; i < args.length; i++) {
    if (args[i] === "--wasm") wasmPath = resolve(args[++i]);
    else if (args[i] === "--json") jsonOut = true;
    else {
        console.error("usage: compiler_perf.mjs [--wasm <path>] [--json]");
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

const workloads = [
    ["script_loop", "script", "", `set x 0
for {set i 0} {$i < 100} {incr i} {
    set x [expr {$x + $i}]
}
`],
    ["fn_fib", "fn", "", `proc fib {n} {
    if {$n < 2} { return $n }
    expr {[fib [expr {$n - 1}]] + [fib [expr {$n - 2}]]}
}
`],
    ["module_math", "module", "math", `namespace eval math {
    proc square {x} { expr {$x * $x} }
    proc sum_sq {n} {
        set s 0
        for {set i 1} {$i <= $n} {incr i} {
            set s [expr {$s + [::math::square $i]}]
        }
        return $s
    }
}
`],
    ["app_demo", "app", "demo", `proc add {a b} { expr {$a + $b} }
set result [add 20 22]
`],
];

async function main() {
    const { loadCompilerModule } = await import(
        pathToFileURL(join(repo, "crates/rtcl-compiler-module/js/compiler.js")).href
    );
    const wasmBytes = readFileSync(wasmPath);
    const mod = await WebAssembly.compile(wasmBytes);
    const importCount = WebAssembly.Module.imports(mod).length;
    const cc = await loadCompilerModule(wasmBytes);

    const results = {};
    for (const [label, unit, name, source] of workloads) {
        // Cold first compile in this process for the workload.
        const c0 = cpuMs(), w0 = performance.now();
        const first = cc.compile(source, { unit, name });
        const coldWall = performance.now() - w0;
        const coldCpu = cpuMs() - c0;
        if (!WebAssembly.validate(first.bytes)) {
            throw new Error(`workload ${label}: emitted wasm invalid`);
        }
        // Warm compile latency: median of 15 compiles.
        const wall = [], cpu = [], sizes = [];
        for (let i = 0; i < 15; i++) {
            const c = cpuMs(), w = performance.now();
            const r = cc.compile(source, { unit, name });
            wall.push(performance.now() - w);
            cpu.push(cpuMs() - c);
            sizes.push(r.bytes.length);
        }
        results[label] = {
            unit,
            first_wall_ms: coldWall,
            first_cpu_ms: coldCpu,
            warm_wall_ms: median(wall),
            warm_cpu_ms: median(cpu),
            emitted_bytes: median(sizes),
        };
    }
    const out = {
        wasm_bytes: statSync(wasmPath).size,
        wasm_imports: importCount,
        module_abi: cc.moduleAbi,
        workloads: results,
        node: process.version,
    };
    if (jsonOut) {
        console.log(JSON.stringify(out));
        return;
    }
    console.log(`compiler_perf (node ${process.version}, ${wasmPath})`);
    console.log(`  wasm bytes: ${out.wasm_bytes} (imports=${out.wasm_imports}, module_abi=${out.module_abi})`);
    console.log("  workload       unit    first ms   warm ms(cpu)   emitted B");
    for (const [k, v] of Object.entries(results)) {
        console.log(
            `  ${k.padEnd(13)} ${v.unit.padEnd(7)} ${v.first_wall_ms.toFixed(2).padStart(8)}   ` +
            `${v.warm_wall_ms.toFixed(2).padStart(6)} (${v.warm_cpu_ms.toFixed(2).padStart(6)})   ` +
            `${v.emitted_bytes}`,
        );
    }
}
main().catch((e) => {
    console.error(e);
    process.exit(1);
});
