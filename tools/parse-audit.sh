#!/usr/bin/env bash
# parse-audit: whole-file oracle-vs-rtcl byte differential over the persistent
# matrix driver scripts in /home/nzinfo/src.note/parse-audit/{A..F}.tcl.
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

MATRIX_DIR="${1:-/home/nzinfo/src.note/parse-audit}"
ORACLE="${ORACLE:-/home/nzinfo/src.note/rtcl/.refer/tcl910/inst/bin/tclsh9.1}"
RTCL="${RTCL:-/home/nzinfo/src.note/rtcl/target/release/rtcl}"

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
