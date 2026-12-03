#!/usr/bin/env bash
# Thin wrapper delegating to the shared `tools/rust-perf-lint` submodule.
# See `tools/rust-perf-lint/README.md` and `perf-lint.toml`.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
SUBMODULE="$ROOT/tools/rust-perf-lint"

if [[ ! -x "$SUBMODULE/scripts/perf-lint.sh" ]]; then
    echo "error: submodule tools/rust-perf-lint is not initialized." >&2
    echo "run: git submodule update --init --recursive tools/rust-perf-lint" >&2
    exit 2
fi

for arg in "$@"; do
    if [[ "$arg" == "--self-test" || "$arg" == "-h" || "$arg" == "--help" ]]; then
        exec bash "$SUBMODULE/scripts/perf-lint.sh" "$@"
    fi
done

exec bash "$SUBMODULE/scripts/perf-lint.sh" --workspace "$ROOT" --config "$ROOT/perf-lint.toml" "$@"
