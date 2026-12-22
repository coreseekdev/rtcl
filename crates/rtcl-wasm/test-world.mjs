// Node test for the rtcl wasm world runtime (RtclWorld + rtcl_stdlib.zip +
// hot module replacement epochs + world state snapshot/fork + debug symbols).
//
// Run via:
//   cd crates/rtcl-wasm && ./build.sh --world && node test-world.mjs
// Exit code 0 = all assertions passed.

import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import {
    RtclWorld,
    customSectionNames,
    fnv1a64Hex,
    parsePackage,
    precompilePackage,
    readDebugMap,
    readStoredZip,
    writeStoredZip,
    crc32,
} from "./www/world.js";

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

function assertThrows(fn, substr, label) {
    try {
        const r = fn();
        if (r && typeof r.then === "function") {
            return Promise.resolve(r).then(
                () => ok(false, label, "expected rejection, resolved"),
                (e) => ok(String(e && e.message || e).includes(substr), label, String(e)),
            );
        }
        ok(false, label, "expected throw, returned");
    } catch (e) {
        const msg = String(e && e.message || e);
        ok(msg.includes(substr), label, `expected '${substr}' in '${msg}'`);
    }
    return undefined;
}

function makeModulePackage(id, version, wasmBytes, commands) {
    const enc = new TextEncoder();
    const data = new Uint8Array(wasmBytes);
    const relPath = `${id}.wasm`;
    let manifest = "rtcl-package v1\n";
    manifest += `name=${id}\nversion=${version}\nkind=module\n`;
    manifest += "engine_abi=0x00020000\n";
    manifest += `module_id=${id}\nmodule_abi=1\n`;
    manifest += `wasm flavor=release path=${relPath} size=${data.length} ` +
        `crc32=0x${crc32(data).toString(16).padStart(8, "0")} fnv=${fnv1a64Hex(data)} debug_symbols=0\n`;
    for (const c of commands) manifest += `command name=${c.name} op=${c.op}\n`;
    const files = new Map();
    files.set(relPath, data);
    files.set("rtcl.package", enc.encode(manifest));
    return writeStoredZip(files);
}

async function main() {
    const {
        default: init,
        rtcl_new_handle_bare,
        rtcl_abi_version,
        __rtclRawExports,
    } = await import("./pkg/rtcl_wasm.js");
    await init({ module_or_path: readFileSync(join(__dirname, "pkg/rtcl_wasm_bg.wasm")) });

    ok(typeof rtcl_new_handle_bare === "function", "engine exports rtcl_new_handle_bare");
    const rawExports = __rtclRawExports();
    assertEq(rtcl_abi_version(), 0x00020000, "engine ABI v2.0");

    const stdlibBytes = readFileSync(join(__dirname, "pkg/rtcl_stdlib.zip"));
    const probeV1 = readFileSync(join(__dirname, "pkg/world/probe-v1.wasm"));
    const probeV2 = readFileSync(join(__dirname, "pkg/world/probe-v2.wasm"));

    // ── Package format: manifest, stored zip, release/debug variants ────
    // Fast 32-bit-lane FNV must stay bit-identical to the Rust fnv1a64.
    assertEq(fnv1a64Hex(new Uint8Array()), "cbf29ce484222325", "fnv1a64: empty vector");
    assertEq(fnv1a64Hex(new TextEncoder().encode("a")), "af63dc4c8601ec8c", "fnv1a64: 'a' vector");
    const pkg = parsePackage(stdlibBytes);
    ok(parsePackage(stdlibBytes) === pkg, "parsePackage: cached by bytes identity");
    ok(parsePackage(stdlibBytes.slice()) === pkg, "parsePackage: cached by raw archive fingerprint");
    const preHash = await precompilePackage(stdlibBytes, { debug: false });
    assertEq(preHash, pkg.contentHash, "precompilePackage: returns content hash and warms module cache");
    assertEq(pkg.manifest.name, "stdlib", "manifest: name=stdlib");
    assertEq(pkg.manifest.version, "9.1.0", "manifest: version=9.1.0");
    assertEq(pkg.manifest.kind, "stdlib", "manifest: kind=stdlib");
    assertEq(pkg.manifest.engine_abi, 0x00020000, "manifest: engine ABI");
    assertEq(pkg.manifest.module_abi, 1, "manifest: module ABI=1");
    assertEq(pkg.manifest.wasm.length, 2, "manifest: two wasm flavors");
    ok(pkg.manifest.wasm.some((w) => w.debug_symbols), "manifest: debug variant declared");
    ok(pkg.manifest.wasm.some((w) => !w.debug_symbols), "manifest: release variant declared");
    ok(pkg.manifest.scripts.some((s) => s.path === "tcl_library/init.tcl"), "manifest: tcl_library scripts");
    ok(pkg.manifest.scripts.some((s) => s.path === "lib/ui.tcl"), "manifest: wasm prelude scripts");
    ok(pkg.manifest.commands.some((c) => c.name === "stdlib::version"), "manifest: stdlib commands");
    ok(pkg.manifest.init.includes("lib/ui.tcl"), "manifest: init script list");

    // Stored zip round-trip + determinism via JS writer/reader.
    const smallZip = writeStoredZip([
        ["b.txt", new TextEncoder().encode("hello")],
        ["a.txt", new TextEncoder().encode("world")],
    ]);
    const smallZip2 = writeStoredZip([
        ["b.txt", new TextEncoder().encode("hello")],
        ["a.txt", new TextEncoder().encode("world")],
    ]);
    ok(Buffer.compare(Buffer.from(smallZip), Buffer.from(smallZip2)) === 0, "zip: deterministic writer");
    const back = readStoredZip(smallZip);
    assertEq(new TextDecoder().decode(back.get("a.txt")), "world", "zip: stored roundtrip a");
    assertEq(new TextDecoder().decode(back.get("b.txt")), "hello", "zip: stored roundtrip b");

    // Debug vs release wasm variants.
    const releaseWasm = pkg.wasmBytes(false);
    const debugWasm = pkg.wasmBytes(true);
    ok(Buffer.compare(Buffer.from(releaseWasm), Buffer.from(debugWasm)) !== 0, "wasm variants differ");
    ok(!customSectionNames(releaseWasm).includes("rtcl.debug"), "release wasm: stripped of rtcl.debug");
    ok(!customSectionNames(releaseWasm).includes("name"), "release wasm: stripped of name section");
    ok(customSectionNames(debugWasm).includes("rtcl.debug"), "debug wasm: carries rtcl.debug");
    ok(customSectionNames(debugWasm).includes("name"), "debug wasm: carries name section");
    const dmap = readDebugMap(debugWasm);
    ok(dmap && dmap.module === "stdlib" && dmap.kind === "stdlib", "debug wasm: parse rtcl.debug map");
    ok(dmap.entries.some((e) => e.kind === "script" && e.name === "tcl_library/init.tcl"), "debug map: script entry");
    assertEq(readDebugMap(releaseWasm), null, "release wasm: no debug map");
    const legacyExports = ["alloc", "res_ptr", "res_len", "rtcl_mod_exec"];
    const stdlibExports = WebAssembly.Module.exports(new WebAssembly.Module(releaseWasm)).map((e) => e.name);
    ok(stdlibExports.includes("rtcl_mod_call") && stdlibExports.includes("rtcl_module_abi"), "stdlib wasm: direct ABI exports present");
    ok(!legacyExports.some((n) => stdlibExports.includes(n)), "stdlib wasm: legacy envelope exports removed");
    const probeExports = WebAssembly.Module.exports(new WebAssembly.Module(probeV1)).map((e) => e.name);
    ok(probeExports.includes("rtcl_mod_call"), "probe wasm: direct ABI export present");
    ok(!legacyExports.some((n) => probeExports.includes(n)), "probe wasm: legacy envelope exports removed");

    ok(releaseWasm.length < debugWasm.length, `release variant smaller (${releaseWasm.length} < ${debugWasm.length})`);

    let noRawThrew = false;
    try {
        await RtclWorld.create({
            newHandle: rtcl_new_handle_bare,
            packageBytes: stdlibBytes,
            id: "no-raw-exports",
        });
    } catch (e) {
        noRawThrew = String(e && e.message || e).includes("rawExports");
    }
    ok(noRawThrew, "world: rawExports required (legacy envelope path removed)");

    // ── Create a world: engine wasm + separately-built stdlib wasm ──────
    const w = await RtclWorld.create({
        rawExports,
        newHandle: rtcl_new_handle_bare,
        packageBytes: stdlibBytes,
        id: "world-release",
        debug: false,
    });
    assertEq(w.eval("expr {6 * 7}"), "42", "world: Tcl core expression");
    ok(
        w.eval("info body stdlib::version").includes("_wasm_dynmod_call"),
        "world: stdlib command uses zero-JS direct table ABI",
    );
    assertEq(w.eval("stdlib::version"), "9.1.0", "stdlib module command: version via direct ABI");
    assertEq(w.eval("string trim [stdlib::read tcl_library/VERSION]"), "9.1.0", "stdlib module op: read");
    assertEq(
        w.eval("lsearch -exact [::rtcl::module loaded] stdlib"),
        "0",
        "world: package module uses unified runtime-module registry",
    );
    ok(w.eval("stdlib::list").includes("tcl_library/init.tcl"), "stdlib module op: list");
    ok(w.eval("stdlib::info").includes("version=9.1.0"), "stdlib module op: manifest");
    ok(
        w.eval("namespace which -command http::get") !== "",
        "stdlib prelude scripts loaded from package wasm (http::get)",
    );
    assertEq(w.debugMap("stdlib"), null, "release world: debugMap is null for stripped variant");
    ok(w.resolveWasmFrame("stdlib", 0).includes("stripped module"), "release world: frame reports stripped");
    assertEq(typeof w.handle.evalPreludeScript, "function", "engine: evalPreludeScript exported");
    assertEq(typeof w.handle.worldMarkBaselineCached, "function", "engine: worldMarkBaselineCached exported");
    assertEq(w.handle.evalPreludeScript("proc prelude_probe {} { return from-prelude }"), "", "prelude script eval: defines proc");
    assertEq(w.eval("prelude_probe"), "from-prelude", "prelude script eval: side effects land in this world");

    // autoLoad=false worlds must not share the baseline template of an
    // init-loaded world with the same package hash.
    const wNoInit = await RtclWorld.create({
        rawExports,
        newHandle: rtcl_new_handle_bare,
        packageBytes: stdlibBytes,
        id: "world-no-init",
        autoLoad: false,
    });
    assertEq(wNoInit.eval("namespace which -command http::get"), "", "autoLoad:false skips init scripts");
    assertEq(wNoInit.snapshot().state, "", "autoLoad:false baseline matches skipped-init world");

    // Debug world selects the debug variant.
    const wd = await RtclWorld.create({
        rawExports,
        newHandle: rtcl_new_handle_bare,
        packageBytes: stdlibBytes,
        id: "world-debug",
        debug: true,
    });
    assertEq(wd.eval("expr {1 + 2}"), "3", "debug world: Tcl works");
    const wdmap = wd.debugMap("stdlib");
    ok(wdmap && wdmap.module === "stdlib", "debug world: worlds debugMap present");
    ok(wd.modules()[0].debug_symbols === true, "debug world: module metadata debug_symbols=true");
    ok(w.modules()[0].debug_symbols === false, "release world: module metadata debug_symbols=false");

    // ── Independent world state: output, variables, clock/engine ─────────
    const wa = await RtclWorld.create({
        rawExports,
        newHandle: rtcl_new_handle_bare,
        packageBytes: stdlibBytes,
        id: "iso-a",
    });
    const wb = await RtclWorld.create({
        rawExports,
        newHandle: rtcl_new_handle_bare,
        packageBytes: stdlibBytes,
        id: "iso-b",
    });
    wa.eval('set who A; puts "out-a"');
    wb.eval('set who B; puts "out-b"');
    assertEq(wa.eval("set who"), "A", "isolation: world A variable");
    assertEq(wb.eval("set who"), "B", "isolation: world B variable");
    assertEq(wa.output, "out-a\n", "isolation: world A output capture");
    assertEq(wb.output, "out-b\n", "isolation: world B output capture");
    assertEq(wa.takeOutput(), "out-a\n", "isolation: takeOutput drains A only");
    assertEq(wa.output, "", "isolation: A drained");
    assertEq(wb.output, "out-b\n", "isolation: B untouched");

    // ── Portable world state snapshot + restore + fork ───────────────────
    wa.eval(`
        set answer 42
        array set config {mode strict retries 3}
        proc twice {x} { expr {$x * 2} }
        namespace eval ::app { variable state ready; proc greet {who} { return "hi $who" } }
    `);
    const snap = wa.snapshot();
    assertEq(snap.format, "rtcl-world-snapshot v1", "snapshot: format tag");
    ok(snap.state.includes("set ::answer"), "snapshot: delta contains user scalar");
    ok(snap.modules.length === 1 && snap.modules[0].module_id === "stdlib", "snapshot: module metadata");
    const restored = await RtclWorld.fromSnapshot(snap, {
        newHandle: rtcl_new_handle_bare,
        packageBytes: stdlibBytes,
        rawExports,
        id: "restored",
    });
    assertEq(restored.eval("set answer"), "42", "snapshot: restored scalar");
    assertEq(restored.eval("set config(retries)"), "3", "snapshot: restored array element");
    assertEq(restored.eval("twice 21"), "42", "snapshot: restored proc");
    assertEq(restored.eval("::app::greet zed"), "hi zed", "snapshot: restored namespace proc/var");
    assertEq(restored.eval("set ::app::state"), "ready", "snapshot: restored namespace variable");
    restored.eval("set answer 99; set only_restored yes");
    assertEq(wa.eval("set answer"), "42", "snapshot: restored world independent");
    assertEq(wa.eval("info exists only_restored"), "0", "snapshot: restored extras do not leak");

    const fork = await wa.fork({ id: "fork-check" });
    assertEq(fork.eval("set answer"), "42", "fork: state copied");
    assertEq(fork.eval("twice 5"), "10", "fork: proc copied");
    fork.eval("set answer 7; puts forked-only");
    assertEq(wa.eval("set answer"), "42", "fork: parent unaffected by child mutation");
    assertEq(wa.output.includes("forked-only"), false, "fork: output buffer independent");
    assertEq(fork.output, "forked-only\n", "fork: child captures own output");

    // ── Module packages: probe v1 + hot replacement to v2 ───────────────
    const probeCommands = [
        { name: "probe::tag", op: "tag" },
        { name: "probe::echo", op: "echo" },
    ];
    const probePkg1 = makeModulePackage("probe", "1", probeV1, probeCommands);
    const probePkg2 = makeModulePackage("probe", "2", probeV2, probeCommands);
    // Sanity: JS-built package parses + verifies.
    assertEq(parsePackage(probePkg1).manifest.module_id, "probe", "probe package: manifest parses");

    const wh = await RtclWorld.create({
        rawExports,
        newHandle: rtcl_new_handle_bare,
        packageBytes: stdlibBytes,
        id: "hot-world",
    });
    const engEpoch0 = Number(wh.handle.worldEpoch());
    const installed = await wh.installModule(probePkg1);
    assertEq(installed.module_id, "probe", "probe install: module present");
    assertEq(installed.version, "1", "probe install: version 1");
    const engEpoch1 = Number(wh.handle.worldEpoch());
    ok(engEpoch1 > engEpoch0, `probe install bumped engine epoch (${engEpoch0} -> ${engEpoch1})`);
    assertEq(wh.eval("probe::tag"), "v1", "probe install: Tcl command works");
    assertEq(wh.eval("probe::echo hello"), "v1:hello", "probe install: direct args/results");
    const compiledEpochBefore = wh.moduleEpoch("probe");
    wh.eval("proc callprobe {} { probe::tag }");
    assertEq(wh.eval("callprobe"), "v1", "probe: compiled Tcl proc sees v1");

    // Stage v2: not visible until commit.
    const stagedInfo = await wh.stageModule("probe", { packageBytes: probePkg2 });
    assertEq(stagedInfo.version, "2", "hot swap: staged version 2");
    assertEq(wh.eval("probe::tag"), "v1", "hot swap: staged version not visible");
    assertEq(wh.moduleEpoch("probe"), compiledEpochBefore, "hot swap: module epoch unchanged before commit");
    ok(wh.modules().find((m) => m.module_id === "probe").has_staged, "hot swap: has_staged true");

    // Rollback drops staged without touching active.
    ok(wh.rollbackModule("probe"), "hot swap: rollback staged returns true");
    assertEq(wh.eval("probe::tag"), "v1", "hot swap: rollback keeps v1");
    assertEq(wh.rollbackModule("probe"), false, "hot swap: rollback with nothing staged false");

    // Replace: atomic commit + engine epoch bump + stable Tcl command.
    const engineBeforeReplace = Number(wh.handle.worldEpoch());
    const commit = await wh.replaceModule("probe", { packageBytes: probePkg2 });
    assertEq(commit.version, "2", "hot swap: committed version 2");
    assertEq(commit.previousEpoch, compiledEpochBefore, "hot swap: prior epoch reported");
    ok(commit.epoch > compiledEpochBefore, "hot swap: module epoch advanced");
    assertEq(commit.generation, 2, "hot swap: generation 2");
    assertEq(commit.retiredPending, false, "hot swap: old generation reaped when quiescent");
    assertEq(wh.eval("probe::tag"), "v2", "hot swap: Tcl command returns v2");
    assertEq(wh.eval("probe::echo hi"), "v2:hi", "hot swap: args preserved after swap");
    assertEq(wh.eval("callprobe"), "v2", "hot swap: already-compiled Tcl proc sees v2");
    const engineAfterReplace = Number(wh.handle.worldEpoch());
    ok(engineAfterReplace > engineBeforeReplace, `hot swap: engine Tier1 epoch bumped (${engineBeforeReplace} -> ${engineAfterReplace})`);
    assertEq(wh.moduleEpoch("probe"), commit.epoch, "hot swap: moduleEpoch matches commit");
    const pm = wh.modules().find((m) => m.module_id === "probe");
    assertEq(pm.version, "2", "hot swap: modules() reports version 2");
    assertEq(pm.retired_count, 0, "hot swap: retired generation reaped");
    ok(wh.stats().commits >= 3, `hot swap: stats.commits=${wh.stats().commits}`);
    ok(wh.stats().reaped >= 1, `hot swap: stats.reaped=${wh.stats().reaped}`);

    // Migration callback sees old/new metadata.
    let migrated = null;
    const commit3 = await wh.replaceModule("probe", {
        packageBytes: probePkg1,
        migrate: ({ world, moduleId, from, to, epoch }) => {
            migrated = { moduleId, from, to, epoch };
            world.eval("set migrated_ok yes");
        },
    });
    assertEq(commit3.version, "1", "hot swap: back to version 1");
    ok(
        wh.eval("lsearch -exact [::rtcl::module loaded] probe") >= 0,
        "hot swap: probe remains in unified runtime-module registry",
    );
    assertEq(migrated.moduleId, "probe", "migration: moduleId");
    assertEq(migrated.from.version, "2", "migration: from version 2");
    assertEq(migrated.to.version, "1", "migration: to version 1");
    assertEq(migrated.epoch, commit3.epoch, "migration: epoch matches commit");
    assertEq(wh.eval("set migrated_ok"), "yes", "migration: callback can mutate world state");
    assertEq(wh.eval("probe::tag"), "v1", "migration: new generation active");

    // Error paths: wrong module id, bad package bytes, engine ABI mismatch.
    const otherPkg = makeModulePackage("other", "9", probeV1, probeCommands);
    let threw = false;
    try {
        await wh.replaceModule("probe", { packageBytes: otherPkg });
    } catch (e) {
        threw = String(e && e.message || e).includes("does not match");
    }
    ok(threw, "hot swap: package module_id mismatch rejected");
    let tamperedThrew = false;
    try {
        const bad = new Uint8Array(probePkg2);
        bad[bad.length - 30] ^= 0xff;
        parsePackage(bad);
    } catch (e) {
        tamperedThrew = true;
    }
    ok(tamperedThrew, "package: tampered zip rejected");

    let badAbiThrew = false;
    try {
        const parsed = parsePackage(probePkg2);
        const files = new Map(parsed.files);
        const manifestText = parsed.manifestText.replace("module_abi=1", "module_abi=7");
        files.set("rtcl.package", new TextEncoder().encode(manifestText));
        const badPkg = writeStoredZip(files);
        await wh.replaceModule("probe", { packageBytes: badPkg });
    } catch (e) {
        badAbiThrew = true;
    }
    ok(badAbiThrew, "hot swap: module ABI mismatch rejected");

    // Snapshot after hot replacement carries active module metadata.
    const snapHot = wh.snapshot();
    const probeMeta = snapHot.modules.find((m) => m.module_id === "probe");
    assertEq(probeMeta.version, "1", "hot snapshot: active probe version");
    assertEq(probeMeta.epoch, wh.moduleEpoch("probe"), "hot snapshot: active probe epoch");

    console.log(`\n${passed} passed, ${failed} failed`);
    if (failed > 0) process.exit(1);
}

main().catch((e) => {
    console.error(e);
    process.exit(1);
});
