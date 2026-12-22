// End-to-end Wasm-in-Wasm JIT test + V8 benchmark for rtcl-wasm (--features jit).
//
// The harness exercises the zero-hop direct-table path: build.sh runs
// wasm-bindgen with `--keep-lld-exports` so `__indirect_function_table` stays
// exported, and the host installs compiled entries straight into the guest's
// table (CAP_DIRECT_TABLE). If the table is unavailable in a build, the host
// falls back to CAP_TRAMPOLINE (one JS hop) and this suite still passes its
// functional assertions.
//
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
    const { initSync, RtclHandle } = await import("./pkg/rtcl_wasm.js");
    const wasmBytes = readFileSync(join(__dirname, "pkg/rtcl_wasm_bg.wasm"));
    const mod = await WebAssembly.compile(wasmBytes);
    const wasmExports = initSync({ module: mod });

    ok(wasmExports.memory instanceof WebAssembly.Memory, "wasm-bindgen exposes memory");
    ok(
        typeof wasmExports.rtcl_jit_binary_op === "function" &&
            typeof wasmExports.rtcl_jit_call_argv === "function" &&
            typeof wasmExports.rtcl_jit_refuel === "function",
        "wasm exports bare extern C rtcl_jit_* ABI functions",
    );

    // 1. Failsafe BEFORE attaching RtclJitHost (caps == 0 -> pure interpreter).
    const rtcl = new RtclHandle();
    const stOff = parseDict(rtcl.exec("::rtcl::jit stats"));
    assertEq(stOff.available, "0", "failsafe: unattached host reports available=0");
    rtcl.exec(`
        proc sum_to {n} {
            set s 0
            for {set i 1} {$i <= $n} {incr i} {
                set s [expr {$s + $i}]
            }
            return $s
        }
    `);
    assertEq(rtcl.exec("sum_to 100"), "5050", "failsafe: proc runs on interpreter w/o host JIT");

    // 2. Attach RtclJitHost. With `--keep-lld-exports` preserving the table
    //    export this negotiates CAP_DIRECT_TABLE: zero JS hop per proc call.
    const host = new RtclJitHost({ log: (m) => console.error(m) });
    host.attach(wasmExports);

    const stOn = parseDict(rtcl.exec("::rtcl::jit stats"));
    assertEq(stOn.available, "1", "host attached: available=1");
    // Direct-table export is kept by wasm-bindgen `--keep-lld-exports`.
    // If a future build strips the table, the host negotiates CAP_TRAMPOLINE
    // and everything still works — but the zero-hop path is the expected state.
    ok(
        Number(stOn.caps) & (1 << 3),
        `direct-table mode negotiated (caps=${stOn.caps}, CAP_DIRECT_TABLE set — zero JS hop)`,
    );

    // 3. Automatic cost-model tier-up: hot numeric loop compiles & runs on Wasm.
    assertEq(rtcl.exec("sum_to 100"), "5050", "fn call #1 (warm-up on interpreter)");
    assertEq(rtcl.exec("sum_to 200"), "20100", "fn call #2");
    assertEq(rtcl.exec("sum_to 300"), "45150", "fn call #3");
    const sumCost = parseDict(rtcl.exec("::rtcl::jit cost sum_to"));
    assertEq(sumCost.compiled, "1", "cost model: sum_to compiled to independent Wasm module");
    ok(
        Number(sumCost.wasm_calls) >= 1,
        `sum_to executed via compiled Wasm (wasm_calls=${sumCost.wasm_calls})`,
    );
    ok(host.stats.compiled >= 1, `JitHost stats: compiled=${host.stats.compiled} bytes=${host.stats.bytes}`);

    // 4. Explicit compilation exercises the full bundle pipeline end-to-end.
    const fnSum = parseDict(rtcl.exec("::rtcl::jit compile fn sum_to"));
    assertEq(fnSum.unit, "fn", "explicit ::rtcl::jit compile fn sum_to");
    ok(Number(fnSum.bytes) > 0, `fn bundle emitted ${fnSum.bytes} bytes`);
    assertEq(rtcl.exec("sum_to 400"), "80200", "fn executes correctly after re-compile");

    // 4b. Fast wiring (module_fast_entry mailbox): params-only proc →
    //     fast-eligible → exec hook routes through invoke_fast directly.
    rtcl.exec(`proc sqf {x} { expr {$x * $x} }`);
    const sqComp = parseDict(rtcl.exec("::rtcl::jit compile fn sqf"));
    assertEq(sqComp.unit, "fn", "fast wiring: explicit compile fn sqf");
    assertEq(rtcl.exec("sqf 7"), "49", "fast entry parity: sqf 7 == 49");
    assertEq(rtcl.exec("sqf 12"), "144", "fast entry parity: sqf 12 == 144");
    // fastCalls ≥ 1 即证明 fast 入口被走过；trivial 体（sqf 仅 1 op）随后
    // 被 cost 模型降级回 interp（wasm 入口开销 > 收益）是设计行为——
    // 降级由 jit_cost 的 demotions 字段可观测。
    const hostFastCalls = host.stats.fastCalls ?? 0;
    ok(
        hostFastCalls >= 1,
        `fast entry exercised (host.stats.fastCalls=${hostFastCalls}；trivial 体随后按 cost 降级)`,
    );

    // 4c. 经典层嵌套调度回归钉：`set r [rsum [expr …]]` 的调用实参带
    //     括号 → 体落 eval_script → 经典层（非直连）。修复前 RefCell
    //     已借 panic（with_top 持借跨 eval → 嵌套钩子 push 冲突），
    //     修复后三段协议放行。深度口径：V8 wasm 栈总预算 ≈140 层
    //     （纯 interp 同限——平台上限，非 JIT 回归；经典层每层另有
    //     一次 call_argv 宿主往返）。dsr 同形状对照。
    rtcl.exec(`
        proc rsum {n} {
            if {$n <= 0} { return 0 }
            set rest [rsum [expr {$n - 1}]]
            return [expr {$n + $rest}]
        }
    `);
    const rsumComp = parseDict(rtcl.exec("::rtcl::jit compile fn rsum"));
    assertEq(rsumComp.unit, "fn", "explicit compile fn rsum (classic nested dispatch)");
    assertEq(rtcl.exec("rsum 10"), "55", "classic nested dispatch: rsum 10 == 55");
    assertEq(rtcl.exec("rsum 100"), "5050", "classic nested dispatch: rsum 100 == 5050");

    // 4d. 嵌套调度同形状对照（dsr）：set + 变量实参自调。
    rtcl.exec(`
        proc dsr {n} {
            if {$n <= 0} { return 0 }
            set m [expr {$n - 1}]
            set v [dsr $m]
            return [expr {$n + $v}]
        }
    `);
    const dsrComp = parseDict(rtcl.exec("::rtcl::jit compile fn dsr"));
    assertEq(dsrComp.unit, "fn", "explicit compile fn dsr (nested dispatch sibling)");
    assertEq(rtcl.exec("dsr 10"), "55", "dsr 10 == 55");
    assertEq(rtcl.exec("dsr 100"), "5050", "dsr 100 == 5050");

    // 4d2. lappend/set_var ABI 重入回归：JIT 编译的 lappend 触发变量
    //      write trace，trace 回调本身也是 JIT 编译 proc——旧实现
    //      with_top 持 SESSIONS 借用跨 dispatch_values 会 RefCell panic。
    rtcl.exec(`
        proc jit_trace_cb {name1 name2 op} {
            set ::trace_hits [expr {$::trace_hits + 1}]
        }
        proc jit_lappend {x} {
            lappend ::acc $x
            return [llength $::acc]
        }
        set ::acc {}
        set ::trace_hits 0
        trace add variable ::acc write jit_trace_cb
    `);
    assertEq(
        parseDict(rtcl.exec("::rtcl::jit compile fn jit_trace_cb")).unit,
        "fn",
        "explicit compile fn jit_trace_cb (trace callback)",
    );
    assertEq(
        parseDict(rtcl.exec("::rtcl::jit compile fn jit_lappend")).unit,
        "fn",
        "explicit compile fn jit_lappend (lappend ABI reentry)",
    );
    assertEq(rtcl.exec("jit_lappend a"), "1", "lappend reentry: first element");
    assertEq(rtcl.exec("jit_lappend b"), "2", "lappend reentry: second element");
    assertEq(rtcl.exec("set ::trace_hits"), "2", "lappend reentry: trace callback ran twice");
    rtcl.exec("trace remove variable ::acc write jit_trace_cb");

    // 4e. fast 直连自递归（expr 内位自调 = fast 形状）：直连链覆盖。
    //     lin(n)=n 线性深度；闸+镜像降档的端到端断言在 WASI 轨
    //     （预算更宽，test-wasi-jit lin 160）。
    rtcl.exec(`proc lin {n} { if {$n <= 0} { return 0 }; expr {1 + [lin [expr {$n - 1}]]} }`);
    const linComp = parseDict(rtcl.exec("::rtcl::jit compile fn lin"));
    assertEq(linComp.unit, "fn", "explicit compile fn lin (fast direct self-recursion)");
    assertEq(rtcl.exec("lin 10"), "10", "direct chain: lin 10 == 10");
    assertEq(rtcl.exec("lin 100"), "100", "direct chain: lin 100 == 100");
    assertEq(rtcl.exec("lin 140"), "140", "direct chain: lin 140 == 140");

    // 4f. fast 双分支自递归（fib 形状）小深度值正确性。
    rtcl.exec(`proc fib {n} { if {$n < 2} { return $n }; expr {[fib [expr {$n - 1}]] + [fib [expr {$n - 2}]]} }`);
    const fibComp = parseDict(rtcl.exec("::rtcl::jit compile fn fib"));
    assertEq(fibComp.unit, "fn", "explicit compile fn fib (fast two-branch recursion)");
    assertEq(rtcl.exec("fib 20"), "6765", "fib 20 == 6765 on wasm tier");

    // 5. Cost model keeps trivial & host-heavy procs on the interpreter.
    rtcl.exec(`
        proc id_fn {x} { return $x }
        proc host_str {s} { string length [string trim $s] }
    `);
    let idOk = true;
    let strOk = true;
    for (let i = 0; i < 20; i++) idOk &&= rtcl.exec("id_fn 42") === "42";
    for (let i = 0; i < 10; i++) strOk &&= rtcl.exec('host_str "  hello  "') === "5";
    ok(idOk, "id_fn 20 calls all correct");
    ok(strOk, "host_str 10 calls all correct");
    const idCost = parseDict(rtcl.exec("::rtcl::jit cost id_fn"));
    const strCost = parseDict(rtcl.exec("::rtcl::jit cost host_str"));
    assertEq(idCost.tier, "interp", `trivial id_fn stays interpreted (${idCost.reason})`);
    assertEq(strCost.tier, "interp", `host-bound host_str stays interpreted (${strCost.reason})`);
    assertEq(idCost.compiled, "0", "trivial id_fn never compiled (no wasted compile cost)");

    // 6. Explicit fn compile + semantic parity (numeric & float paths).
    rtcl.exec(`
        proc poly_add {a b} {
            set t1 [expr {$a + $b}]
            set t2 [expr {$t1 * 3}]
            set t3 [expr {$t2 - $a}]
            set t4 [expr {$t3 + $b}]
            return $t4
        }
    `);
    assertEq(rtcl.exec("poly_add 10 5"), "40", "poly_add numeric parity");
    assertEq(rtcl.exec("poly_add 1.5 2.5"), "13.0", "poly_add float parity");
    assertEq(rtcl.exec("poly_add 7 8"), "46", "poly_add literal-string parity");
    const fnComp = parseDict(rtcl.exec("::rtcl::jit compile fn poly_add"));
    assertEq(fnComp.unit, "fn", "explicit ::rtcl::jit compile fn poly_add");
    // Literal operands are heap pure strings (Tcl shimmer semantics), so the
    // Wasm fast lane bounces on them; expression-produced ints stay tagged
    // immediates and exercise the inline path the cost model predicts.
    assertEq(
        rtcl.exec("poly_add [expr {7}] [expr {8}]"),
        "46",
        "poly_add on Wasm slot parity (7,8 -> 46)",
    );
    const polyCost = parseDict(rtcl.exec("::rtcl::jit cost poly_add"));
    ok(
        Number(polyCost.wasm_cost) < Number(polyCost.interp_cost),
        `poly proc predicted faster on Wasm tier (wasm=${polyCost.wasm_cost} < interp=${polyCost.interp_cost})`,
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
    assertEq(rtcl.exec("::math::sum_sq 10"), "385", "module execution ::math::sum_sq 10 == 385");
    assertEq(rtcl.exec("::math::sq 9"), "81", "module member ::math::sq 9 == 81");
    const modProcCost = parseDict(rtcl.exec("::rtcl::jit cost ::math::sum_sq"));
    assertEq(modProcCost.unit, "module", "member proc reports unit=module");

    // 7b. 跨成员直连（统一常量池 + 共享 SessionTemplate）：成员互调
    //     直接 `call <被调 wrapper>`——同 bundle 的名字柄/站点/info 统一
    //     池重映射后，调用方会话语境解析对被调体同样成立。
    //     - 限定名站点（::math::sq）与短名站点（sq）两种匹配形状；
    //     - 调用方带槽写（set acc/i）——直连无帧单元的 flush/resync
    //       由 cur_proc 编码门（≥128 = 无 interp 帧）跳过，槽值保持
    //       本帧私有，出口语义与 interp 一致。
    rtcl.exec(`
        namespace eval math {
            proc combo {n} {
                set acc 0
                set i 0
                while {$i < $n} {
                    set v [sq $i]
                    set acc [expr {$acc + $v}]
                    set i [expr {$i + 1}]
                }
                return $acc
            }
        }
    `);
    const modRes2 = parseDict(rtcl.exec("::rtcl::jit compile module ::math"));
    assertEq(modRes2.unit, "module", "recompile module ::math with combo member");
    assertEq(rtcl.exec("::math::combo 10"), "285", "cross-direct unqualified site + slot writes: combo 10 == 285");
    assertEq(rtcl.exec("::math::combo 100"), "328350", "cross-direct: combo 100 == 328350");
    assertEq(rtcl.exec("::math::sum_sq 100"), "338350", "cross-direct (qualified site): sum_sq 100 == 338350");

    // 8. Whole-script `app` -> single independent `.wasm` bundle & execution.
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

    // 8b. C2d cross-member tail calls (FRAME_TAIL_REPLACE): mutual
    //     recursion even_t<->odd_t runs O(1) wasm stack — depth 9999 far
    //     exceeds interp recursion limits and would otherwise error.
    //     Guard inverts per depth so tail on/off parity is checkable.
    rtcl.exec(`proc even_t {n} { if {$n == 0} { return 1 }; odd_t [expr {$n - 1}] }`);
    rtcl.exec(`proc odd_t {n} { if {$n == 0} { return 0 }; even_t [expr {$n - 1}] }`);
    rtcl.exec("::rtcl::jit mode interp");
    assertEq(rtcl.exec("odd_t 5"), "1", "mutual tail procs correct under interp tier (baseline)");
    rtcl.exec("::rtcl::jit tail on");
    rtcl.exec("::rtcl::jit compile module ::");
    rtcl.exec("::rtcl::jit mode wasm");
    assertEq(rtcl.exec("odd_t 1"), "1", "cross-member tail: odd_t 1 == 1");
    assertEq(rtcl.exec("odd_t 99"), "1", "cross-member tail: odd_t 99 == 1");
    assertEq(rtcl.exec("odd_t 9999"), "1", "cross-member tail O(1) stack: odd_t 9999 == 1");
    assertEq(rtcl.exec("even_t 10000"), "1", "cross-member tail O(1) stack: even_t 10000 == 1");
    rtcl.exec("::rtcl::jit tail off");
    rtcl.exec("::rtcl::jit mode auto");

    // 9. V8 micro-benchmark: Wasm-hosted interpreter vs compiled-Wasm proc!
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
    rtcl.exec("::rtcl::jit compile fn bench_pure_int");

    const ITERS = 40;
    const N = 10000;

    // A: forced interpreter tier.
    rtcl.exec("::rtcl::jit mode interp");
    const refVal = rtcl.exec(`bench_pure_int ${N}`);
    const tInterp0 = performance.now();
    for (let k = 0; k < ITERS; k++) rtcl.exec(`bench_pure_int ${N}`);
    const msInterp = performance.now() - tInterp0;

    // B: forced Wasm tier (compiled slot + JS trampoline entry).
    rtcl.exec("::rtcl::jit mode wasm");
    const jitVal = rtcl.exec(`bench_pure_int ${N}`);
    const tWasm0 = performance.now();
    for (let k = 0; k < ITERS; k++) rtcl.exec(`bench_pure_int ${N}`);
    const msWasm = performance.now() - tWasm0;
    rtcl.exec("::rtcl::jit mode auto");

    assertEq(jitVal, refVal, `bench parity: jit(${jitVal}) == interp(${refVal})`);
    const speedup = msInterp / Math.max(msWasm, 0.001);
    console.log(
        `\n[V8 Wasm-in-Wasm bench] bench_pure_int(${N}) x${ITERS}: ` +
            `interp=${msInterp.toFixed(2)}ms vs compiled-wasm=${msWasm.toFixed(2)}ms ` +
            `(${speedup.toFixed(2)}x)`,
    );
    ok(msWasm < msInterp, `compiled Wasm beats interpreter (${speedup.toFixed(2)}x)`);

    const bCost = parseDict(rtcl.exec("::rtcl::jit cost bench_pure_int"));
    console.log(
        `[V8 cost model] bench_pure_int: interp_cost=${bCost.interp_cost} ` +
            `wasm_cost=${bCost.wasm_cost} compile_cost=${bCost.compile_cost} ` +
            `break_even=${bCost.break_even_calls} tier=${bCost.tier} reason=${bCost.reason}`,
    );

    // 10. Stdlib precompile: the embedded prelude snapshot compiles ONCE per
    //     process into a pinned shared module; a second RtclHandle (re-parsed
    //     prelude, different ByteCode identity) binds by content fingerprint
    //     with zero additional host compiles.
    const stBefore = parseDict(rtcl.exec("::rtcl::jit stats"));
    ok(
        Number(stBefore.stdlib_procs) > 0,
        `stdlib snapshot built (${stBefore.stdlib_procs} prelude procs in shared wasm module)`,
    );
    const compiledBeforeSecondHandle = host.stats.compiled;
    const rtcl2 = new RtclHandle();
    assertEq(
        rtcl2.exec("::rtcl::function hello"),
        "hello",
        "second handle: stdlib proc (function) correct via fingerprint binding",
    );
    ok(
        host.stats.compiled === compiledBeforeSecondHandle,
        `second handle reuses pinned prelude module (compiled ${compiledBeforeSecondHandle} -> ${host.stats.compiled}, no growth)`,
    );
    // ForceWasm routes a fingerprint-bound prelude proc through the shared
    // module's Wasm entry — proves the compiled stdlib actually executes.
    rtcl2.exec("::rtcl::jit mode wasm");
    assertEq(
        rtcl2.exec("::rtcl::function 42"),
        "42",
        "prelude proc executes on shared Wasm slot (mode=wasm parity)",
    );
    rtcl2.exec("::rtcl::jit mode auto");
    assertEq(
        rtcl2.exec("::rtcl::function 42"),
        "42",
        "prelude proc back on cost-model routing (mode=auto parity)",
    );

    // 11. Clean teardown restores failsafe mode.
    const finalStats = parseDict(rtcl.exec("::rtcl::jit stats"));
    console.log("[rtcl-jit runtime stats]", finalStats);
    console.log("[RtclJitHost host stats]", host.stats);
    ok(
        Number(finalStats.wasm_calls) > 0 && Number(finalStats.compiled_fns) >= 3,
        `runtime totals: compiled_fns=${finalStats.compiled_fns} wasm_calls=${finalStats.wasm_calls}`,
    );

    host.detach();
    assertEq(rtcl.exec("sum_to 100"), "5050", "post-detach execution seamlessly uses interpreter");

    console.log(`\n${passed} passed, ${failed} failed`);
    if (failed > 0) process.exit(1);
}

main().catch((err) => {
    console.error(err);
    process.exit(1);
});
