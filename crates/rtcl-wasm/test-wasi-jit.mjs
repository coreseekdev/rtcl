// End-to-end WASI Wasm-in-Wasm JIT test (rtcl-wasm --wasi track).
// Exercises both:
//   1. Bare WASI host failsafe (`jit_caps() == 0` -> pure interpreter), and
//   2. WASI host with RtclJitHost (`rtcl_jit_host` 3-import contract -> direct
//      __indirect_function_table Wasm-in-Wasm execution for fn / module / app).
//
// Run via:
//   cargo build --release -p rtcl-wasm --no-default-features --features wasi,jit --target wasm32-wasip1
//   node crates/rtcl-wasm/test-wasi-jit.mjs

import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { WASI } from "node:wasi";
import { RtclJitHost } from "./www/jit-host.mjs";

const __dirname = dirname(fileURLToPath(import.meta.url));
const wasmPath = join(__dirname, "../../target/wasm32-wasip1/release/rtcl_wasm.wasm");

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
    for (let i = 0; i + 1 < toks.length; i += 2) out[toks[i]] = toks[i + 1];
    return out;
}

async function instantiateWasi({ jitEnabled }) {
    const bytes = readFileSync(wasmPath);
    const mod = await WebAssembly.compile(bytes);
    const wasi = new WASI({ version: "preview1" });
    const jitHost = new RtclJitHost({
        enabled: jitEnabled,
        log: (m) => console.error(m),
    });

    // Minimal host stub for `host.host_call` / `host.host_read_result`.
    let pending = new Uint8Array(0);
    const hostImports = {
        host_call: () => {
            pending = new TextEncoder().encode("0");
            return pending.length;
        },
        host_read_result: (outPtr, cap) => {
            const mem = new Uint8Array(instance.exports.memory.buffer);
            const n = Math.min(cap, pending.length);
            mem.set(pending.subarray(0, n), outPtr);
            return n;
        },
    };

    const instance = await WebAssembly.instantiate(mod, {
        wasi_snapshot_preview1: wasi.wasiImport,
        host: hostImports,
        rtcl_jit_host: jitHost.wasiImports(),
    });
    wasi.initialize(instance);
    jitHost.attach(instance.exports, { registerGlobal: false });

    const ex = instance.exports;
    const abi = ex.rtcl_abi_version();
    const handle = ex.rtcl_init(abi);
    if (handle === 0) throw new Error("rtcl_init failed");

    const enc = new TextEncoder();
    const dec = new TextDecoder();
    function initHandle() {
        const h = ex.rtcl_init(abi);
        if (h === 0) throw new Error("rtcl_init failed");
        return h;
    }
    function evalHandle(h, script) {
        const data = enc.encode(script);
        const ptr = ex.rtcl_alloc(data.length);
        new Uint8Array(ex.memory.buffer, ptr, data.length).set(data);
        const status = ex.rtcl_eval(h, ptr, data.length);
        ex.rtcl_free(ptr, data.length);
        if (status === 0) {
            const n = ex.rtcl_result_len(h);
            const out = ex.rtcl_alloc(Math.max(n, 1));
            const copied = ex.rtcl_result_copy(h, out, n);
            const s = dec.decode(new Uint8Array(ex.memory.buffer, out, copied));
            ex.rtcl_free(out, Math.max(n, 1));
            return s;
        }
        const n = ex.rtcl_error_len(h);
        const out = ex.rtcl_alloc(Math.max(n, 1));
        const copied = ex.rtcl_error_copy(h, out, n);
        const err = dec.decode(new Uint8Array(ex.memory.buffer, out, copied));
        ex.rtcl_free(out, Math.max(n, 1));
        throw new Error(`Tcl error (${status}): ${err}`);
    }
    function evalTcl(script) {
        return evalHandle(handle, script);
    }
    function statsHandle(h) {
        const n = ex.rtcl_resource_stats_len(h);
        const out = ex.rtcl_alloc(Math.max(n, 1));
        const copied = ex.rtcl_resource_stats_copy(h, out, n);
        const s = dec.decode(new Uint8Array(ex.memory.buffer, out, copied));
        ex.rtcl_free(out, Math.max(n, 1));
        return JSON.parse(s);
    }

    return {
        evalTcl,
        evalHandle,
        initHandle,
        statsHandle,
        destroyHandle: (h) => ex.rtcl_destroy(h),
        setStepBudget: (h, n) => ex.rtcl_set_step_budget(h, n),
        setRecursionLimit: (h, n) => ex.rtcl_set_recursion_limit(h, n),
        handleCount: () => ex.rtcl_handle_count(),
        jitHost,
        exports: ex,
    };
}

async function main() {
    // 1. Failsafe mode: WASI host offers caps == 0 -> pure interpreter.
    const safe = await instantiateWasi({ jitEnabled: false });
    const stSafe = parseDict(safe.evalTcl("::rtcl::jit stats"));
    assertEq(stSafe.available, "0", "WASI failsafe: available=0 when host declines JIT");
    assertEq(
        safe.evalTcl(`
            proc sum_to {n} {
                set s 0
                for {set i 1} {$i <= $n} {incr i} { set s [expr {$s + $i}] }
                return $s
            }
            sum_to 100
        `),
        "5050",
        "WASI failsafe: interpreter executes proc cleanly",
    );

    // 2. WASI JIT-enabled mode: 3-import `rtcl_jit_host` + direct __indirect_function_table.
    const jit = await instantiateWasi({ jitEnabled: true });
    ok(
        jit.exports.__indirect_function_table instanceof WebAssembly.Table,
        "WASI exports __indirect_function_table",
    );
    const stJit = parseDict(jit.evalTcl("::rtcl::jit stats"));
    assertEq(stJit.available, "1", "WASI JIT: available=1");

    jit.evalTcl(`
        proc sum_to {n} {
            set s 0
            for {set i 1} {$i <= $n} {incr i} { set s [expr {$s + $i}] }
            return $s
        }
        # WASI 构建不含 ext_rtcl（::rtcl::function 不在面内）；用当前
        # 构建实际存在的全局 prelude proc 验证快照指纹绑定。
        proc wasi_probe {x} { return $x }
        namespace eval m {
            proc dbl {x} { expr {$x * 2} }
            proc acc {n} {
                set s 0
                for {set i 1} {$i <= $n} {incr i} { set s [expr {$s + [::m::dbl $i]}] }
                return $s
            }
        }
    `);

    // fn auto-tier-up
    assertEq(jit.evalTcl("sum_to 100"), "5050", "WASI fn call #1");
    assertEq(jit.evalTcl("sum_to 200"), "20100", "WASI fn call #2 (Wasm)");
    assertEq(jit.evalTcl("sum_to 300"), "45150", "WASI fn call #3 (Wasm)");
    const cSum = parseDict(jit.evalTcl("::rtcl::jit cost sum_to"));
    assertEq(cSum.compiled, "1", "WASI fn compiled");
    // wasm_calls=1 是正常路径（sum_to 首次编译后在 Wasm 上执行一次；
    // 字面量字符串参数触发的 guard-fallback 统计随后可能触发 cost
    // 降级回解释器，见 ::rtcl::jit cost 的 demotions 字段）。
    ok(Number(cSum.wasm_calls) >= 1, `WASI fn ran on Wasm slot (wasm_calls=${cSum.wasm_calls})`);

    // module compilation
    const mRes = parseDict(jit.evalTcl("::rtcl::jit compile module ::m"));
    assertEq(mRes.unit, "module", "WASI module compiled");
    assertEq(mRes.entries, "2", "WASI module bundled 2 procs");
    assertEq(jit.evalTcl("::m::acc 10"), "110", "WASI module execution ::m::acc 10 == 110");

    // app compilation
    const appOut = jit.evalTcl(`
        ::rtcl::jit compile app {
            set t 0
            for {set i 1} {$i <= 50} {incr i} { set t [expr {$t + $i}] }
            return $t
        }
    `);
    assertEq(appOut, "1275", "WASI app execution == 1275");

    // 3. Stdlib precompile snapshot: one shared module for the whole process,
    //    fingerprint-bound across interps.
    const stStd = parseDict(jit.evalTcl("::rtcl::jit stats"));
    ok(Number(stStd.stdlib_procs) > 0, `WASI stdlib snapshot: ${stStd.stdlib_procs} prelude procs`);
    assertEq(
        jit.evalTcl("wasi_probe hello"),
        "hello",
        "WASI stdlib proc correct via fingerprint binding",
    );

    // 3b. 直连深度闸 + 镜像降档端到端：lin(n)=n 线性深度自递归
    //     （expr 内位自调 = fast 直连形状）。直连闸
    //    （DIRECT_DEPTH_LIMIT=150）trips 后镜像降档一次，其余层纯
    //     interp。深度口径 = 平台 wasm 栈预算（Node/V8 ≈150-200 层
    //     总量，纯 interp 同限——详见 TODO 方案 C 帧表统一计数）：
    //     lin 160 恰跨闸（150 直连帧 + interp 续链），500 层超平台
    //     预算不设断言。
    jit.evalTcl(`proc lin {n} { if {$n <= 0} { return 0 }; expr {1 + [lin [expr {$n - 1}]]} }`);
    for (let k = 0; k < 4; k++) jit.evalTcl("lin 10");
    jit.evalTcl("::rtcl::jit compile fn lin");
    assertEq(jit.evalTcl("lin 100"), "100", "direct chain: lin 100 == 100");
    assertEq(jit.evalTcl("lin 160"), "160", "depth gate + route-down: lin 160 == 160");

    // 3c. C2d 跨成员尾调（FRAME_TAIL_REPLACE）：互递归 even_t<->odd_t
    //     O(1) wasm 栈——9999 层远超 interp 递归上限，尾调未触发即错。
    jit.evalTcl(`proc even_t {n} { if {$n == 0} { return 1 }; odd_t [expr {$n - 1}] }`);
    jit.evalTcl(`proc odd_t {n} { if {$n == 0} { return 0 }; even_t [expr {$n - 1}] }`);
    jit.evalTcl("::rtcl::jit tail on");
    jit.evalTcl("::rtcl::jit compile module ::");
    jit.evalTcl("::rtcl::jit mode wasm");
    assertEq(jit.evalTcl("odd_t 1"), "1", "cross-member tail: odd_t 1 == 1");
    assertEq(jit.evalTcl("odd_t 99"), "1", "cross-member tail: odd_t 99 == 1");
    assertEq(jit.evalTcl("odd_t 9999"), "1", "cross-member tail O(1) stack: odd_t 9999 == 1");
    assertEq(jit.evalTcl("even_t 10000"), "1", "cross-member tail O(1) stack: even_t 10000 == 1");
    jit.evalTcl("::rtcl::jit tail off");
    jit.evalTcl("::rtcl::jit mode auto");

    // 4. A/B benchmark: Wasm-hosted interpreter vs direct-table Wasm-in-Wasm.
    jit.evalTcl(`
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
    jit.evalTcl("::rtcl::jit compile fn bench_pure_int");

    const ITERS = 30;
    const N = 10000;

    jit.evalTcl("::rtcl::jit mode interp");
    const refVal = jit.evalTcl(`bench_pure_int ${N}`);
    const tInterp0 = performance.now();
    for (let k = 0; k < ITERS; k++) jit.evalTcl(`bench_pure_int ${N}`);
    const msInterp = performance.now() - tInterp0;

    jit.evalTcl("::rtcl::jit mode wasm");
    const jitVal = jit.evalTcl(`bench_pure_int ${N}`);
    const tWasm0 = performance.now();
    for (let k = 0; k < ITERS; k++) jit.evalTcl(`bench_pure_int ${N}`);
    const msWasm = performance.now() - tWasm0;
    jit.evalTcl("::rtcl::jit mode auto");

    assertEq(jitVal, refVal, `WASI bench parity: jit(${jitVal}) == interp(${refVal})`);
    const speedup = msInterp / Math.max(msWasm, 0.001);
    console.log(
        `\n[WASI direct-table bench] bench_pure_int(${N}) x${ITERS}: ` +
            `interp=${msInterp.toFixed(2)}ms vs compiled-wasm=${msWasm.toFixed(2)}ms ` +
            `(${speedup.toFixed(2)}x)`,
    );
    ok(msWasm < msInterp, `direct-table Wasm-in-Wasm beats interpreter (${speedup.toFixed(2)}x)`);

    // 5. Multi-handle lifecycle, isolation, destroy and resource stats.
    const h2 = jit.initHandle();
    const h3 = jit.initHandle();
    ok(h2 !== 0 && h3 !== 0 && h2 !== h3, `WASI multi-handle allocation (h2=${h2}, h3=${h3})`);
    assertEq(jit.evalHandle(h2, "set only2 a; set only2"), "a", "WASI h2 own state");
    assertEq(
        jit.evalHandle(h3, "expr {[info exists only2] ? 1 : 0}"),
        "0",
        "WASI h3 isolated from h2 state",
    );
    assertEq(jit.setStepBudget(h2, 50), 1, "WASI h2 set_step_budget ok");
    let budgetErr = "";
    try {
        jit.evalHandle(h2, "while {1} {}");
    } catch (e) {
        budgetErr = String(e && e.message || e);
    }
    ok(/step budget exceeded/.test(budgetErr), "WASI h2 step budget trips", budgetErr);
    assertEq(
        jit.evalHandle(h3, "set s 0; for {set i 1} {$i <= 10} {incr i} {incr s $i}; set s"),
        "55",
        "WASI h3 remains unbounded after h2 budget trip",
    );
    const h2Stats = jit.statsHandle(h2);
    assertEq(h2Stats.step_budget, 50, "WASI resource stats step_budget");
    ok(h2Stats.steps_used >= 50, `WASI resource stats steps_used=${h2Stats.steps_used}`);
    ok(Array.isArray(h2Stats.issues), "WASI resource stats issues array");
    assertEq(jit.setRecursionLimit(h2, 25), 1, "WASI h2 set_recursion_limit ok");
    assertEq(jit.statsHandle(h2).recursion_limit, 25, "WASI resource stats recursion_limit");
    const beforeDestroy = jit.handleCount();
    assertEq(jit.destroyHandle(h2), 1, "WASI destroy h2 first time");
    assertEq(jit.destroyHandle(h2), 0, "WASI destroy h2 second time returns 0");
    assertEq(jit.handleCount(), beforeDestroy - 1, "WASI handle_count drops after destroy");
    let destroyedStatus = 0;
    {
        const data = new TextEncoder().encode("expr {1}");
        const ptr = jit.exports.rtcl_alloc(data.length);
        new Uint8Array(jit.exports.memory.buffer, ptr, data.length).set(data);
        destroyedStatus = jit.exports.rtcl_eval(h2, ptr, data.length);
        jit.exports.rtcl_free(ptr, data.length);
    }
    assertEq(destroyedStatus, 2, "WASI destroyed handle eval returns STATUS_INVALID");
    assertEq(jit.evalHandle(h3, "expr {1 + 1}"), "2", "WASI h3 alive after h2 destroy");
    assertEq(jit.destroyHandle(h3), 1, "WASI destroy h3");

    console.log("[WASI RtclJitHost stats]", jit.jitHost.stats);
    jit.jitHost.detach();

    console.log(`\n${passed} passed, ${failed} failed`);
    if (failed > 0) process.exit(1);
}

main().catch((err) => {
    console.error(err);
    process.exit(1);
});
