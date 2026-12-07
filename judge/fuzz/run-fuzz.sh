#!/usr/bin/env bash
# X9 差分模糊门禁（ARCH-TODO 第二轮审查 R-A.3/X9）：固定种子生成 →
# oracle 与 rtcl 各跑一遍 → cmp 输出。不存 oracle 基线（每次现跑，
# 两边合计 <1 秒）。红时用 ddmin2.py 自动压最小操作序列。
#
# 用法：judge/fuzz/run-fuzz.sh            # 全部四个
#       judge/fuzz/run-fuzz.sh <名字>     # 单个（complete/vars/cmds/order）
set -u
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
O="$ROOT/.refer/tcl910/inst/bin/tclsh9.1"
R="$ROOT/target/release/rtcl"
export RTCL_QUIET=1
fails=0

diffcase() {
    local name="$1" gen="$2"
    local ops="/tmp/fuzz-$name-ops.txt"
    DUMPOPS="$ops" "$O" "$ROOT/judge/fuzz/$gen" >/dev/null 2>&1
    EXCLUDE=1 "$O" "OPSFILE=$ops" 2>/dev/null >/dev/null
    EXCLUDE=1 OFILE="$ops" "$O" "$ROOT/judge/fuzz/$gen" >/dev/null 2>&1
    DUMPOPS="$ops" "$O" "$ROOT/judge/fuzz/$gen" >/dev/null 2>&1
    EXCLUDE=1 OPSFILE="$ops" "$O" "$ROOT/judge/fuzz/$gen" > "/tmp/fuzz-$name-o.txt" 2>&1
    EXCLUDE=1 OPSFILE="$ops" "$R" "$ROOT/judge/fuzz/$gen" > "/tmp/fuzz-$name-r.txt" 2>&1
    if cmp -s "/tmp/fuzz-$name-o.txt" "/tmp/fuzz-$name-r.txt"; then
        echo "PASS $name"
    else
        echo "FAIL $name (diff lines: $(diff "/tmp/fuzz-$name-o.txt" "/tmp/fuzz-$name-r.txt" | grep -c '^[<>]'))"
        fails=$((fails + 1))
    fi
}

if [ "${1:-all}" = "all" ]; then
    diffcase complete fuzz_complete.tcl
    diffcase vars2 fuzz_vars2.tcl
    diffcase cmds fuzz_cmds.tcl
    diffcase order fuzz_order.tcl
else
    case "$1" in
        complete) diffcase complete fuzz_complete.tcl ;;
        vars2)    diffcase vars2 fuzz_vars2.tcl ;;
        cmds)     diffcase cmds fuzz_cmds.tcl ;;
        order)    diffcase order fuzz_order.tcl ;;
        *) echo "unknown: $1"; exit 2 ;;
    esac
fi
exit $fails
