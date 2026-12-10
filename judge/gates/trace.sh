#!/bin/bash
# trace.test 文件门（2026-12-11）：变量/命令/执行 trace 生命周期、
# unset/rename/delete 时序、动态 trace 与 ens 成员分派。官方 tcltest
# 单文件；要求 Failed=0（memory/testcmd* 等约束跳过不计失败）。
cd "$(dirname "$0")/../.."
root=$(pwd)
tests="$root/.refer/tcl910/tcl9.1.0/tests"
lib="$root/.refer/tcl910/tcl9.1.0/library"
bin="${RTCL_BIN:-$root/target/release/rtcl}"
[ -x "$bin" ] || { echo "trace-gate: $bin not found" >&2; exit 2; }
out=$(cd "$tests" && RTCL_TCL_LIBRARY="$lib" RTCL_QUIET=1 \
    timeout -k 5 180 "$bin" all.tcl -file trace.test 2>&1)
rc=$?
line=$(printf '%s\n' "$out" | grep -E '	Total	' | tail -1)
if [ $rc -ne 0 ] || [ -z "$line" ]; then
    echo "trace-gate: run failed rc=$rc"
    printf '%s\n' "$out" | tail -10
    exit 1
fi
failed=$(printf '%s\n' "$line" | sed -E 's/.*Failed	([0-9]+).*/\1/')
echo "trace-gate: $line"
[ "$failed" = "0" ] || exit 1
