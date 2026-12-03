#!/usr/bin/env bash
# Thin wrapper delegating to `tools/rust-perf-lint/scripts/type-size-audit.sh`.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
SUBMODULE="$ROOT/tools/rust-perf-lint"

if [[ ! -x "$SUBMODULE/scripts/type-size-audit.sh" ]]; then
    echo "error: submodule tools/rust-perf-lint is not initialized." >&2
    echo "run: git submodule update --init --recursive tools/rust-perf-lint" >&2
    exit 2
fi

PKG="${1:-rtcl-vm}"
shift || true
exec bash "$SUBMODULE/scripts/type-size-audit.sh" --workspace "$ROOT" "$PKG" "$@"
