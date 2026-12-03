// Time-bounded fib workload: run fib 18 chains for ~DURATION ms (default 12s).
import { readFileSync } from "node:fs";
import { RtclJitHost } from "/home/nzinfo/src.note/rtcl/crates/rtcl-wasm/www/jit-host.mjs";
const DUR = Number(process.env.PROF_MS ?? "12000");
async function main() {
    const { initSync, RtclHandle } = await import("/home/nzinfo/src.note/rtcl/crates/rtcl-wasm/pkg/rtcl_wasm.js");
    const mod = await WebAssembly.compile(readFileSync("/home/nzinfo/src.note/rtcl/crates/rtcl-wasm/pkg/rtcl_wasm_bg.wasm"));
    const w = initSync({ module: mod });
    const rtcl = new RtclHandle();
    const host = new RtclJitHost({ log: () => {} });
    host.attach(w);
    rtcl.exec(`proc fib {n} { if {$n < 2} { return $n }; expr {[fib [expr {$n - 1}]] + [fib [expr {$n - 2}]]} }`);
    rtcl.exec("::rtcl::jit compile fn fib");
    rtcl.exec("::rtcl::jit mode wasm");
    rtcl.exec("fib 20");
    const t0 = performance.now();
    let n = 0;
    while (performance.now() - t0 < DUR) { rtcl.exec("fib 18"); n++; }
    console.log(`workload done: ${n} chains in ${DUR}ms`);
}
main().catch((e) => console.error("FATAL", e?.message ?? e));
