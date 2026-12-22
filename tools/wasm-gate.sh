#!/usr/bin/env bash
# wasm-gate: local/CI full wasm release gate (native lib tests + all wasm tracks + Node suites).
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

echo "== panic-surface audit =="
bash tools/panic-surface-audit.sh

echo "== native library tests =="
cargo test --release -p rtcl-vm -p rtcl-parser -p rtcl-oo -j 2
cargo test --release -p rtcl-wasm -p rtcl-jit -j 2

echo "== wasm default/core/world track =="
(cd crates/rtcl-wasm && ./build.sh --core --world)
(cd crates/rtcl-wasm && node test.js && node test-core.js && node test-worker.mjs && node test-worker-client.mjs && node test-world.mjs)

echo "== wasm JIT track =="
(cd crates/rtcl-wasm && ./build.sh --jit && node test-jit.mjs)

echo "== WASI + JIT track =="
(cd crates/rtcl-wasm && ./build.sh --wasi --jit && node test-wasi-jit.mjs)

echo "wasm-gate: PASS"
