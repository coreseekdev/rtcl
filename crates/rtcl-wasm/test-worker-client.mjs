// Safe Worker client regression: VM stays inside the worker; resource debug
// interface, limits, timeout, fatal worker loss and respawn.
// Run: node test-worker-client.mjs (after ./build.sh).
import { Worker } from 'node:worker_threads';
import { RtclWorkerClient, RtclWorkerError } from './www/rtcl-client.js';

let passed = 0;
let failed = 0;
function ok(cond, label, detail) {
    if (cond) {
        passed++;
        console.log(`  ok  ${label}`);
    } else {
        failed++;
        console.error(`FAIL  ${label}`, detail ?? '');
    }
}
function assertEq(actual, expected, label) {
    ok(actual === expected, label, `expected=${JSON.stringify(expected)} actual=${JSON.stringify(actual)}`);
}

let rawWorker = null;
const client = await RtclWorkerClient.create({
    workerFactory: (url, opts) => {
        rawWorker = new Worker(url, { type: opts?.type ?? 'module' });
        return rawWorker;
    },
    stepBudget: 2_000_000,
    timeoutMs: 10_000,
});

try {
    const info = await client.ready();
    ok(typeof info.fs === 'string', `ready fs=${info.fs}`);

    assertEq(await client.exec('expr {1 + 2}'), '3', 'exec basic');
    assertEq(await client.exec('set x 41; incr x'), '42', 'state persists');

    const outputs = [];
    const off = client.onOutput((s) => outputs.push(s));
    await client.exec('puts "hello"');
    off();
    ok(outputs.join('').includes('hello'), `output handler: ${JSON.stringify(outputs)}`);

    assertEq(await client.isComplete('set a 1'), true, 'isComplete true');
    assertEq(await client.isComplete('set a {'), false, 'isComplete false');

    const stats = await client.resourceStats();
    assertEq(stats.abiVersion, 0x00020000, 'resourceStats abiVersion');
    assertEq(stats.stepBudget, 2_000_000, 'resourceStats stepBudget');
    ok(stats.stepsUsed > 0, `resourceStats stepsUsed=${stats.stepsUsed}`);
    ok(stats.memoryBytes > 0, `resourceStats memoryBytes=${stats.memoryBytes}`);
    ok(Array.isArray(stats.issues), 'resourceStats issues array');
    ok(!stats.issues.includes('step_budget_unlimited'), 'resourceStats sees armed budget');

    let budgetErr = null;
    try {
        await client.exec('while {1} {}');
    } catch (e) {
        budgetErr = e;
    }
    ok(
        budgetErr instanceof RtclWorkerError && budgetErr.code === 'TCL_ERROR' &&
            /step budget exceeded/.test(budgetErr.message),
        'step budget rejects as Tcl error and worker survives',
        budgetErr && `${budgetErr.code}: ${budgetErr.message}`,
    );
    assertEq(await client.exec('expr {2 + 3}'), '5', 'worker usable after Tcl budget error');

    await client.setStepBudget(0);
    const stats2 = await client.resourceStats();
    ok(stats2.issues.includes('step_budget_unlimited'), 'resourceStats reports unlimited budget risk');

    // Force a worker loss while a long request is in flight; the pending call
    // rejects, and the next call transparently respawns a fresh worker.
    const oldWorker = rawWorker;
    const pending = client.exec('while {1} {}', { timeoutMs: 0 });
    await new Promise((r) => setTimeout(r, 50));
    await oldWorker.terminate();
    let crashErr = null;
    try {
        await pending;
    } catch (e) {
        crashErr = e;
    }
    ok(
        crashErr instanceof RtclWorkerError && crashErr.fatal &&
            ['WORKER_EXIT', 'WORKER_CRASH'].includes(crashErr.code),
        'in-flight call rejects on worker loss',
        crashErr && `${crashErr.code}: ${crashErr.message}`,
    );
    assertEq(await client.exec('expr {6 * 7}'), '42', 'next call respawns worker');
    ok(rawWorker !== oldWorker, 'respawn created a different worker');

    // Per-call timeout kills a hung worker and also recovers.
    let timeoutErr = null;
    try {
        await client.exec('while {1} {}', { timeoutMs: 100 });
    } catch (e) {
        timeoutErr = e;
    }
    ok(
        timeoutErr instanceof RtclWorkerError && timeoutErr.code === 'TIMEOUT' && timeoutErr.fatal,
        'timeout kills hung worker',
        timeoutErr && `${timeoutErr.code}: ${timeoutErr.message}`,
    );
    assertEq(await client.exec('expr {8 * 9}'), '72', 'worker respawns after timeout');

    const modules = await client.runtimeModules();
    ok(Array.isArray(modules) && modules.some((m) => m.name === 'ui'), 'runtimeModules lists ui');

    // Zero-JS dynamic module: spencermod is wired through the guest table
    // slot + `_wasm_dynmod_call`, not `_js_dispatch`.
    const mod = modules.find((m) => m.name === 'spencermod');
    ok(mod && mod.loaded, 'spencermod runtime module loaded');
    const spBody = await client.exec('info body ::spencermod::exec');
    ok(spBody.includes('_wasm_dynmod_call'), `spencermod direct wrapper body: ${JSON.stringify(spBody)}`);
    assertEq(await client.exec('regexp -inline {b+} abbbc'), 'bbb', 'direct regexp -inline works');
    assertEq(
        await client.exec('list [regsub -all {b+} abbbc X r] $r'),
        '1 aXc',
        'direct regsub works',
    );
    assertEq(
        await client.exec('set rc [regexp {a(b+)} abbbc m x]; list $rc $m $x'),
        '1 abbb bbb',
        'direct regexp capture vars',
    );
    assertEq(await client.exec('lindex [regexp -about {a(b+)}] 0'), '1', 'direct regexp -about works');
} finally {
    await client.terminate();
}

console.log(`\n${passed} passed, ${failed} failed`);
process.exit(failed > 0 ? 1 : 0);
