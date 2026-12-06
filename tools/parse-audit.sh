#!/usr/bin/env bash
# parse-audit: whole-file oracle-vs-rtcl byte differential over the persistent
# matrix driver scripts in ~/src.note/parse-audit/{A..F}.tcl（H3 第 10 条
# 2026-12-06：字面绝对路径改仓库相对/可覆盖——换 worktree 或机器即可跑）。
#
# Each matrix file is a complete driver script: it defines `proc t {l s}` which
# catches + reports each probe line as "label|code|result". Running the whole
# file under both engines and comparing combined output byte-for-byte is the
# differential (no per-row wrapper quoting hazards: rows may contain unclosed
# braces by design).
#
# All engine invocations run under ulimit -v 8388608 (8G heap cap) per the
# session runtime constraint; rtcl RSS is additionally capped at 256M.
#
# Usage: tools/parse-audit.sh [matrix-dir] [--quiet]
set -u

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
MATRIX_DIR="${1:-$ROOT/../parse-audit}"
ORACLE="${ORACLE:-$ROOT/.refer/tcl910/inst/bin/tclsh9.1}"
RTCL="${RTCL:-$ROOT/target/release/rtcl}"

total=0
diffs=0

for f in "$MATRIX_DIR"/[A-F].tcl; do
    batch="$(basename "$f")"
    total=$((total + 1))

    ulimit -v 8388608 2>/dev/null
    o_out="$("$ORACLE" "$f" 2>&1)"
    r_out="$(ulimit -v 262144; "$RTCL" -f "$f" 2>&1)"

    if [ "$o_out" != "$r_out" ]; then
        diffs=$((diffs + 1))
        echo "DIFF $batch"
        diff <(printf '%s\n' "$o_out") <(printf '%s\n' "$r_out") | head -12
    elif [ "${2:-}" != "--quiet" ]; then
        echo "ok   $batch"
    fi
done

echo "----"
echo "parse-audit: $((total - diffs))/$total batches aligned, $diffs diffs"
[ "$diffs" -eq 0 ]
