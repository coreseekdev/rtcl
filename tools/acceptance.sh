#!/usr/bin/env bash
# acceptance：tcl 9.1 官方 .test 套件的逐文件 burndown（rtcl vs oracle）。
#
# 用法：tools/acceptance.sh [--rtcl-only]
# 输出：judge/acceptance/burndown.txt（每行 file Total Passed Skipped Failed
#       或 file ERR）+ stdout 汇总。
# 红线：不修改 9.1 测试与标准库任何文件；只读执行。
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TESTS="${TESTS_DIR:-$ROOT/.refer/tcl910/tcl9.1.0/tests}"
LIB="${TCL_LIB_DIR:-$ROOT/.refer/tcl910/tcl9.1.0/library}"
BIN="${RTCL_BIN:-$ROOT/target/release/rtcl}"
ORACLE="${ORACLE_BIN:-$ROOT/.refer/tcl910/inst/bin/tclsh9.1}"
OUT="$ROOT/judge/acceptance/burndown.txt"
export RTCL_TCL_LIBRARY="$LIB"
: > "$OUT"

for f in "$TESTS"/*.test; do
    name="$(basename "$f")"
    line="$(cd "$TESTS" && ulimit -v 8388608 2>/dev/null; timeout 20 "$BIN" -f "$f" 2>/dev/null \
        | grep -E '	Total	' | tail -1)"
    if [ -n "$line" ]; then
        echo "$line" | sed "s|^|${name%.test}: |" >> "$OUT"
    else
        echo "${name%.test}: ERR" >> "$OUT"
    fi
done

tp=0; tk=0; tf=0; te=0; files=0
while IFS= read -r line; do
    files=$((files + 1))
    t="$(sed -E 's/.*Total	([0-9]+).*/\1/' <<< "$line")"
    p="$(sed -E 's/.*Passed	([0-9]+).*/\1/' <<< "$line")"
    k="$(sed -E 's/.*Skipped	([0-9]+).*/\1/' <<< "$line")"
    fl="$(sed -E 's/.*Failed	([0-9]+).*/\1/' <<< "$line")"
    if [[ "$t" =~ ^[0-9]+$ ]]; then tp=$((tp + t)); tk=$((tk + k)); tf=$((tf + fl)); fi
    [ "$line" = "${line%%:*}: ERR" ] && te=$((te + 1))
done < "$OUT"
echo "acceptance: files=$files err=$te total=$tp passed=$((tp - tf - tk)) skipped=$tk failed=$tf"
