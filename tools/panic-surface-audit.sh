#!/usr/bin/env bash
# panic-surface-audit: fail on raw RefCell borrows / lock unwraps in the
# hardened wasm/JIT runtime crates; report remaining sites elsewhere.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

fail=0
scan_strict() {
    local label="$1"; shift
    local hits
    hits=$(grep -rnE '\.(borrow|borrow_mut)\(\)|\.lock\(\)\.unwrap\(\)' "$@" --include='*.rs' 2>/dev/null || true)
    if [ -n "$hits" ]; then
        echo "panic-surface-audit: raw runtime-borrow/lock sites in $label:" >&2
        echo "$hits" >&2
        fail=1
    fi
}

# Hardened wasm/JIT runtime surface and vendored third-party crates:
# must stay free of raw borrow/lock panics.
scan_strict "rtcl-jit" crates/rtcl-jit/src
scan_strict "rtcl-wasm" crates/rtcl-wasm/src
if [ -d vendor ]; then
    scan_strict "vendor" vendor
fi

# Report (non-fatal for now) remaining production RefCell borrow sites.
remaining=$(grep -rnE '\.(borrow|borrow_mut)\(\)' crates --include='*.rs' \
    --exclude-dir=target --exclude-dir=tests 2>/dev/null \
    | grep -vE '^crates/(rtcl-jit|rtcl-wasm)/src/' || true)
if [ -n "$remaining" ]; then
    echo "panic-surface-audit: remaining RefCell borrow sites (tracked for Phase 5):" >&2
    echo "$remaining" | wc -l | sed 's/^/  count: /' >&2
fi

if [ "$fail" -ne 0 ]; then
    exit 1
fi
echo "panic-surface-audit: PASS (strict: rtcl-jit, rtcl-wasm, vendor)"
