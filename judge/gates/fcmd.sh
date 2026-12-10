#!/bin/bash
# fCmd.test 文件门（2026-12-10）：file copy/rename/delete/link 的
# tclFCmd.c 机制面（类型守卫/CopyDirectory 不合并/errfile 文案/force
# chmod/符号链接本体复制）。官方 tcltest 单文件，oracle = 同一份
# 9.1 测试文件；要求 Failed=0。
cd "$(dirname "$0")/../.."
root=$(pwd)
tests="$root/.refer/tcl910/tcl9.1.0/tests"
lib="$root/.refer/tcl910/tcl9.1.0/library"
bin="${RTCL_BIN:-$root/target/release/rtcl}"
[ -x "$bin" ] || { echo "fcmd: $bin not found" >&2; exit 2; }
[ -d "$tests" ] || { echo "fcmd: $tests not found" >&2; exit 2; }
out=$(cd "$tests" && RTCL_TCL_LIBRARY="$lib" RTCL_QUIET=1 \
    timeout -k 5 120 "$bin" all.tcl -file fCmd.test 2>&1)
rc=$?
line=$(printf '%s\n' "$out" | grep -E '	Total	' | tail -1)
if [ $rc -ne 0 ] || [ -z "$line" ]; then
    echo "fcmd: run failed rc=$rc"
    printf '%s\n' "$out" | tail -10
    exit 1
fi
failed=$(printf '%s\n' "$line" | sed -E 's/.*Failed	([0-9]+).*/\1/')
echo "fcmd: $line"
[ "$failed" = "0" ] || { echo "fcmd: $failed failed"; exit 1; }
