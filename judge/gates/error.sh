#!/bin/bash
# error.test 文件门（2026-12-10）：try/-during/fallthrough/return-options
# 层数、errorstack（info/-errorstack）、proc 边界 errorInfo 双写、
# trace direct INNER。官方 tcltest 单文件；要求 Failed=0。
cd "$(dirname "$0")/../.."
root=$(pwd)
tests="$root/.refer/tcl910/tcl9.1.0/tests"
lib="$root/.refer/tcl910/tcl9.1.0/library"
bin="${RTCL_BIN:-$root/target/release/rtcl}"
[ -x "$bin" ] || { echo "error-gate: $bin not found" >&2; exit 2; }
out=$(cd "$tests" && RTCL_TCL_LIBRARY="$lib" RTCL_QUIET=1 \
    timeout -k 5 120 "$bin" all.tcl -file error.test 2>&1)
rc=$?
line=$(printf '%s\n' "$out" | grep -E '	Total	' | tail -1)
if [ $rc -ne 0 ] || [ -z "$line" ]; then
    echo "error-gate: run failed rc=$rc"
    printf '%s\n' "$out" | tail -10
    exit 1
fi
failed=$(printf '%s\n' "$line" | sed -E 's/.*Failed	([0-9]+).*/\1/')
echo "error-gate: $line"
[ "$failed" = "0" ] || exit 1
