#!/usr/bin/env bash
# Independent build for the optional rtcl Tcl -> wasm compiler wasm module.
# Usage: ./build.sh [--no-opt] [--no-pack] [--out <path>] [--zip <path>]
# Output: pkg/rtcl_compiler.wasm (release, Binaryen -Oz, strict size budget)
#         pkg/rtcl_compiler.zip  (optional module package, rtcl-package v1)
set -euo pipefail
cd "$(dirname "$0")"

OUT=pkg/rtcl_compiler.wasm
ZIP_OUT=""
PACK=1
OPT=1
while [[ $# -gt 0 ]]; do
    case "$1" in
        --no-opt) OPT=0 ;;
        --no-pack) PACK=0 ;;
        --out) OUT="$2"; shift ;;
        --zip) ZIP_OUT="$2"; shift ;;
        *) echo "usage: $0 [--no-opt] [--no-pack] [--out <path>] [--zip <path>]" >&2; exit 2 ;;
    esac
    shift
done

# Own target flags (do not inherit the engine workspace's wasm config):
# independent build, no exported indirect table / 576KiB engine shadow stack.
export CARGO_ENCODED_RUSTFLAGS="${CARGO_ENCODED_RUSTFLAGS:-$'-C\x1ftarget-feature=+bulk-memory,+nontrapping-fptoint,+sign-ext,+simd128'}"

# Independent profile: pure compiler dependencies (rtcl-jit/aot-core), no
# engine/interpreter/stdlib, no wasmparser. opt-level=z + lto + abort.
cargo build --target wasm32-unknown-unknown --release
RAW="target/wasm32-unknown-unknown/release/rtcl_compiler_module.wasm"
mkdir -p "$(dirname "$OUT")"

if [[ $OPT == 1 ]]; then
    if ! command -v wasm-opt >/dev/null; then
        echo "error: wasm-opt (Binaryen) is required for the size-limited compiler module" >&2
        exit 2
    fi
    wasm-opt -Oz --all-features "$RAW" -o "$OUT"
else
    cp "$RAW" "$OUT"
fi

RAW_SIZE=$(stat -c%s "$RAW")
OPT_SIZE=$(stat -c%s "$OUT")
GZ_SIZE=$(gzip -c9 "$OUT" | wc -c)
# Strict artifact budget for the optional compiler module (raw release
# before Binaryen is informational; the delivered -Oz wasm must stay under
# the cap — see README.md/specs).
BUDGET_BYTES=${RTCL_COMPILER_BUDGET_BYTES:-400000}
echo "rtcl compiler module: raw=$RAW_SIZE opt=$OPT_SIZE gzip=$GZ_SIZE budget=$BUDGET_BYTES ($OUT)"
if [[ $OPT == 1 && $OPT_SIZE -gt $BUDGET_BYTES ]]; then
    echo "error: compiler module exceeds size budget: $OPT_SIZE > $BUDGET_BYTES bytes" >&2
    exit 1
fi

if [[ $PACK == 1 ]]; then
    if [[ -z "$ZIP_OUT" ]]; then
        ZIP_OUT="${OUT%.wasm}.zip"
    fi
    node pack.mjs "$OUT" "$ZIP_OUT"
fi
