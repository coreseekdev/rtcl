# rtcl-compiler-module (optional Tcl → wasm compiler wasm module)

An **independent, optional wasm module** that compiles Tcl source into
independent `.wasm` artifacts (the `towasm` AOT line), without the engine,
stdlib, interpreter, or any JS bindings inside the module.

- **Zero imports**: no wasm-bindgen, no engine imports, no host functions.
- **Shared numeric envelope ABI** (`docs/MODULARIZATION.md` §3):
  `rtcl_module_abi()`, `alloc(in_len)`, `rtcl_mod_exec(ptr,len)`,
  `res_ptr()`, `res_len()`, plus `rtcl_compiler_abi()` (API version 1).
- **Units**: `script` (top-level), `fn` (single proc), `module` (all procs),
  `app` (top-level + all procs) — same emitter as native `towasm`.
- **Ops**: `version`; `compile <unit> <name> <flags> <source>` →
  `[wasm_bytes, manifest]`; `compile-b64 ...` → base64 text + manifest.
  Flags: `debug` (emits `name` + `rtcl.debug` sections). Errors are tag-1
  values (`EPARSE`/`EEMIT`/`EUSAGE`/`EINTERNAL`), never traps.
- **Size budget**: built with `opt-level="z"`, LTO, panic=abort, strip,
  `wasm-opt -Oz --all-features`; `build.sh` fails above **400,000 B**
  (override `RTCL_COMPILER_BUDGET_BYTES` only for experiments).

## Build

```bash
cd crates/rtcl-compiler-module
./build.sh
# -> pkg/rtcl_compiler.wasm  (release, ~300 KB, zero imports)
# -> pkg/rtcl_compiler.zip   (optional rtcl-package v1 module package)
# options: --no-opt, --no-pack, --out <wasm>, --zip <zip>
```

The build is independent of the engine workspace: its own Cargo workspace,
own wasm target flags (no engine table export/shadow-stack settings), and
dependencies limited to the pure compiler stack (`rtcl-jit` feature
`aot-core`: Tcl parser/IR + wasm emitter, **no wasmparser/validator**).
Native `towasm` keeps the `aot` feature with full wasmparser validation and
imports/exports manifest.

Also available through the convenience track:

```bash
cd crates/rtcl-wasm && ./build.sh --compiler   # copies artifacts into pkg/
```

## JS API

```js
import { loadCompilerModule } from "./js/compiler.js";

const cc = await loadCompilerModule(new URL("./pkg/rtcl_compiler.wasm", import.meta.url));
// or loadCompilerModule(bytes) / (Response) / (WebAssembly.Module)

const { bytes, manifest } = cc.compile("set x [expr {1 + 2}]");
const fn = cc.compile("proc add {a b} { expr {$a + $b} }", { unit: "fn" });
const mod = cc.compileModule(src, { name: "math" });
const app = cc.compileApp(src, { name: "demo", debug: true });
const { module } = cc.compileToModule(src); // validates with WebAssembly.Module
const { base64 } = cc.compileBase64(src, { unit: "script" });
```

`js/compiler.js` has no Node-only imports; the same loader works in browsers
and Node for bytes / URL / Response / Module sources. Use `loadCompilerModule`
/ `TowasmCompiler` as the only JS entry point (the engine's legacy world
`callModuleOp` helper has been removed).

## Test / benchmark

```bash
node test.mjs                             # 44 assertions (ABI, units, debug, errors, golden hashes)
node ../../bench/scripts/compiler_perf.mjs
node pack.mjs pkg/rtcl_compiler.wasm pkg/rtcl_compiler.zip
```

Golden checks pin that the wasm-resident compiler emits **byte-identical**
artifacts to the native `aot-core` path (`crates/rtcl-jit/tests/towasm_roundtrip.rs`
executes those exact bytes on wasmi + wasmtime).  Design:
`specs/WASM-COMPILER-MODULE-2026-12.md`.
