#!/bin/bash
# 文件命令机制门（2026-12-10）：fCmd.test + unixFCmd.test。
# 覆盖 tclFCmd.c / tclUnixFCmd.c 面：copy/rename/delete/link 的类型
# 守卫、CopyDirectory 不合并、errfile 文案、force chmod、符号链接与
# FIFO 特殊文件复制、file attributes 取值/设置顺序与格式。
# 官方 tcltest 单文件，oracle = 同一份 9.1 测试文件；要求 Failed=0。
cd "$(dirname "$0")/../.."
root=$(pwd)
tests="$root/.refer/tcl910/tcl9.1.0/tests"
lib="$root/.refer/tcl910/tcl9.1.0/library"
bin="${RTCL_BIN:-$root/target/release/rtcl}"
[ -x "$bin" ] || { echo "fcmd: $bin not found" >&2; exit 2; }
[ -d "$tests" ] || { echo "fcmd: $tests not found" >&2; exit 2; }
fail=0
for file in fCmd.test unixFCmd.test; do
    out=$(cd "$tests" && RTCL_TCL_LIBRARY="$lib" RTCL_QUIET=1 \
        timeout -k 5 120 "$bin" all.tcl -file "$file" 2>&1)
    rc=$?
    line=$(printf '%s\n' "$out" | grep -E '	Total	' | tail -1)
    if [ $rc -ne 0 ] || [ -z "$line" ]; then
        echo "fcmd: $file run failed rc=$rc"
        printf '%s\n' "$out" | tail -10
        fail=1
        continue
    fi
    failed=$(printf '%s\n' "$line" | sed -E 's/.*Failed	([0-9]+).*/\1/')
    echo "fcmd: $file $line"
    [ "$failed" = "0" ] || { echo "fcmd: $file $failed failed"; fail=1; }
done
exit $fail
