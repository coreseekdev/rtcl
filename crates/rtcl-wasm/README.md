# rtcl-wasm

rtcl Tcl interpreter compiled to WASM for use in web pages. No backend, no
node toolchain required — the build output is a plain ES module plus a
`.wasm` file.

## Build

```bash
./build.sh            # release build + wasm-bindgen -> pkg/ (opt3 + LTO + wasm-opt -Oz)
./build.sh --fast     # fast iteration build (wasm-fast profile, skips Binaryen; ~3x shorter cold build)
./build.sh --dev      # debug build
node test.js          # run node test suite against pkg/
```

`--fast` is for local edit/build cycles only; runtime and release artifacts use
the default `wasm-perf` profile (release-derived, see `specs/WASM-PERF-2026-12.md`).

Requires: `rustup target add wasm32-unknown-unknown wasm32-wasip1`, and
`wasm-bindgen-cli` matching the `wasm-bindgen` version in `Cargo.lock`
(schema versions must match exactly; currently 0.2.130). `build.sh` passes
`--keep-lld-exports` so the LLD-synthesized `__indirect_function_table`
export stays available for the zero-JS table-slot JIT/dynamic-module paths.

Full local/CI gate: `bash tools/wasm-gate.sh` (native lib tests + default/core/
world + JIT + WASI tracks + all Node suites). GitHub Actions workflow:
`.github/workflows/wasm-ci.yml`.

## Try it in a browser

```bash
./build.sh
python3 -m http.server 8000        # from this directory
# open http://localhost:8000/www/index.html
```

The page is a terminal-style REPL: line editing, command history (↑/↓),
multi-line continuation for unbalanced braces/quotes, `puts` output routed
into the page, and errors shown in red.

## JS API

```js
import init, { RtclHandle } from './pkg/rtcl_wasm.js';
await init();

const rtcl = new RtclHandle();

// Execute a script; returns the result as a string, throws on Tcl error.
rtcl.exec('set x 42; expr {$x * 2}');        // -> "84"

// Register a JS function as a Tcl command (per-interpreter).
rtcl.register_command('add', (a, b) => Number(a) + Number(b));
rtcl.exec('add 20 22');                      // -> "42"

// Remove it again (deletes the Tcl proc wrapper too).
rtcl.unregister_command('add');              // -> true

// Route puts/stdout to a JS callback.
rtcl.set_output_handler((s) => console.log('[tcl]', s));
rtcl.exec('puts "hello"');                   // logs "hello"

// Resource limits. Unbounded by default is Tcl semantics: `while {1} {}`
// spins for as long as the page lives. A script from elsewhere gets a
// budget — commands, loop iterations and bracket evaluations all count;
// waiting (vwait, update, timers) does not:
rtcl.set_step_budget(5_000_000);             // "eval step budget exceeded" past it
rtcl.set_step_budget(0);                     // lift it again

// Recursion and script re-entry depth. The default (150) is what fits
// the ~1MiB stack the JS engine gives wasm; a deeper limit overflows
// that stack instead of raising the Tcl error, and that leaves the
// instance unusable:
rtcl.set_recursion_limit(150);
```

Notes:

- Args reach the JS function as strings; the return value is converted with
  JS `String()` semantics (numbers, objects, null all work).
- A JS exception becomes a Tcl error:
  `JS command 'name' error: <message>`.
- Command registrations are scoped per `RtclHandle`: a script reaches the
  callbacks registered on its own instance and no other. The internal
  dispatch bridge goes by the instance it runs on — it used to take the
  instance id as a script argument, and a script on one handle could call
  a callback registered on another (`judge/crash-wasm.mjs` has the check).
- `interp create -safe` is tclsh's: in the child the commands that reach
  outside (`open`, `file`, `socket`, `source`, …) are hidden, `env` and
  the standard channels are gone, and the child's own `interp` cannot let
  any of it back (`interp hide` / `expose` / `invokehidden` are refused).
  It confines *a child interpreter's script*, inside one instance: the
  limits above and the Worker advice below still apply — a trap raised
  from a safe interpreter is a trap of the whole handle.
- `register_command` defines a real Tcl `proc` wrapper, so `rename`,
  `info commands`, etc. behave naturally. The name must be one Tcl word:
  braces and backslashes in it are refused.
- A trap inside wasm (a stack overflow past the recursion limit, a bug)
  is not an error the interpreter can raise: it throws a `RuntimeError` /
  `RangeError` from `exec` and the handle cannot be used afterwards. Run
  untrusted scripts in a Worker you can terminate, and set the limits
  above. `judge/crash-wasm.mjs` pins the defects of this kind that were
  found in the 2026-11-23 audit.

## Safe Worker client (JS/TS)

Use `www/rtcl-client.js` (types in `www/rtcl-client.d.ts`) instead of calling
`RtclHandle` directly from application code. The VM lives in
`www/rtcl-worker.js`; `RtclWorkerClient` keeps it unreachable, serialises calls
over postMessage, enforces a default per-call timeout (30s; `timeoutMs: 0`
disables), rejects a poisoned call on wasm trap/worker loss, and respawns a
fresh worker for the next call (`autoRespawn: true` default).

```js
import { RtclWorkerClient } from './www/rtcl-client.js';
const rtcl = await RtclWorkerClient.create({ stepBudget: 5_000_000 });
const out = await rtcl.exec('expr {6 * 7}'); // "42"
rtcl.onOutput((s) => console.log(s));
console.log(await rtcl.resourceStats());
await rtcl.terminate();
```

In Node pass `workerFactory: (url, opts) => new Worker(url, opts)` from
`node:worker_threads`. Browser CSP must allow the worker script and wasm
compilation (`script-src 'wasm-unsafe-eval'` where required).

## Resource debug interface

`RtclHandle.resourceStats()` (and the worker client's `resourceStats()`) is a
read-only JS object describing resource state: `cmdCount`, `stepBudget` /
`stepsUsed` / `stepBudgetRemaining`, `recursionLimit` / `callDepth` /
`nestDepth`, `stackBudgetBytes` / `stackUsedBytes`, Tcl `interp limit`
registers, `memoryPages` / `memoryBytes` (linear memory), `jitCallInFlight`,
`jitStats` (when built with `--jit`), and an `issues` array such as
`step_budget_unlimited`, `stack_budget_exceeded`, `recursion_near_limit`,
`tcl_limit_exceeded`, `memory_high`. The same registers are available on the
Rust side via `Interp::debug_snapshot().resources` (`ResourceRegisters`).
Raw exports `rtclMemoryPages()` / `rtclMemoryBytes()` are also exported by
the JS wasm package.

## Zero-JS dynamic modules (direct table ABI)

`RtclHandle.registerWasmModule(name, slot, { '::cmd': opId })` instantiates
Tcl command wrappers that call `_wasm_dynmod_call slot op {*}$args`. The guest
invokes the module's `rtcl_mod_call(op: i32) -> i32` through a reserved
`__indirect_function_table` stub slot (same direct-table mechanism as JIT);
arguments/result stream through raw guest exports wired as module imports
(`rtcl`: `rtcl_arg_count`, `rtcl_arg_len`, `rtcl_arg_byte`, `rtcl_out_byte`,
`rtcl_out_i32`), so after loading there is no JS callback/string/byte-array
roundtrip. Host wiring: `allocWasmSlot()` -> `raw.rtcl_dynmod_slot_index(slot)`
-> `raw.__indirect_function_table.set(index, module.rtcl_mod_call)` ->
`registerWasmModule`; `pkg` glue exposes `__rtclRawExports()` for this.
`www/spencermod.wasm` (`rtcl-regexp-spencer-side`), the world stdlib/probe
modules, and the `examples/dynmod-side` sample implement this ABI; `rawExports`
(`__rtclRawExports()`) is required by `RtclWorld.create`. The legacy JS
envelope path (`alloc`/`rtcl_mod_exec`/`res_ptr`/`res_len`/`callModuleOp`) has
been removed. Guest-side ABI source: `src/dynmod_abi.rs`.

## Wasm world runtime (`--world`)

`./build.sh --world` additionally builds the separately compiled stdlib wasm
(`crates/rtcl-stdlib-module`, zero-import/no_std) and packs
`pkg/rtcl_stdlib.zip` (manifest + stripped/debug wasm variants + Tcl source
scripts), plus probe modules for hot-swap tests.  `www/world.js` exposes
`RtclWorld`: an isolated world with its own handle/output buffer, package
verification, stable module command proxies with staged/committed epochs
(`installModule` / `stageModule` / `replaceModule` / `rollbackModule`),
portable Tcl state `snapshot`/`fromSnapshot`/`fork`, and debug-symbol lookup
(`debugMap` / `resolveWasmFrame`).  Design and invariants:
`specs/WASM-WORLD-2026-12.md`.

```js
import init, { rtcl_new_handle_bare, __rtclRawExports } from "./pkg/rtcl_wasm.js";
import { RtclWorld } from "./www/world.js";
await init();
const pkg = await (await fetch("./pkg/rtcl_stdlib.zip")).arrayBuffer();
const world = await RtclWorld.create({
  newHandle: rtcl_new_handle_bare,
  packageBytes: new Uint8Array(pkg),
  rawExports: __rtclRawExports(), // required: zero-JS direct module commands
});
world.eval("expr {6 * 7}"); // "42"
```

World startup/perf path: `parsePackage` caches parsed packages by bytes identity
and raw fingerprint (two-lane 32-bit FNV instead of BigInt), compiled package
wasm is cached as `WebAssembly.Module` (with exported
`precompilePackage(bytes, { debug })` for preloading), init scripts run inside
the engine's process-wide boot-snapshot window via
`handle.evalPreludeScript`, and baseline capture uses
`handle.worldMarkBaselineCached(key)` so fresh worlds of the same package clone
a cached template.  Reproducible startup/runtime/world benchmark:
`node ../../bench/scripts/wasm_perf.mjs --pkg pkg`, documented in
`specs/WASM-PERF-2026-12.md`.

Tests: `node test-world.mjs` (plus existing `node test.js`).

## Optional Tcl -> wasm compiler module (`--compiler`)

`crates/rtcl-compiler-module` is an independent zero-import wasm module that
compiles Tcl source to `.wasm` artifacts (`script` / `fn` / `module` / `app`)
without the engine, stdlib, or any JS bindings inside it.  It exposes a
standalone JS-callable compiler ABI and emits a deterministic `rtcl-package v1`
optional module package (`pkg/rtcl_compiler.wasm` + `pkg/rtcl_compiler.zip`).
Its build is independent (`cd crates/rtcl-compiler-module && ./build.sh`,
strict 350 KB size budget with Binaryen `-Oz`); `./build.sh --compiler` in
this crate only copies the independent artifacts into `pkg/`.  JS loader:
`crates/rtcl-compiler-module/js/compiler.js`.  Design/metrics:
`specs/WASM-COMPILER-MODULE-2026-12.md`.
