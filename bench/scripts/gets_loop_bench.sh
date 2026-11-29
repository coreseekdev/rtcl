#!/usr/bin/env bash
# T6 遗留钉形基准：gets 行循环（61 万行）rtcl vs tclsh9.1。
# 同窗交错（机器负载波动下比值才有意义）：每轮先 tclsh9.1 后 rtcl 各
# 一次（各自脚本内已 3 跑取中位），共 ROUNDS 轮，输出每引擎各轮 µs 与
# 中位比值。数据文件固定模板生成于 target/audit/（两引擎共享一份）。
#
# 用法：bash bench/scripts/gets_loop_bench.sh [worktree 根]
#   二进制 $ROOT/target/release/rtcl；oracle $ROOT/.refer/tcl910/inst/bin/tclsh9.1。
set -u
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
RTCL="$ROOT/target/release/rtcl"
TCLSH="$ROOT/.refer/tcl910/inst/bin/tclsh9.1"
ROUNDS="${ROUNDS:-3}"
DATA="$ROOT/target/audit/gets-loop-610k.txt"

for bin in "$RTCL" "$TCLSH"; do
    [ -x "$bin" ] || { echo "缺二进制：$bin" >&2; exit 1; }
done
mkdir -p "$ROOT/target/audit"

median() { sort -n "$1" | awk '{a[NR]=$1} END{print a[int((NR+1)/2)]}'; }

R_TCL="$ROOT/target/audit/gets-loop-tcl.txt"
R_RTCL="$ROOT/target/audit/gets-loop-rtcl.txt"
: > "$R_TCL"; : > "$R_RTCL"
for i in $(seq 1 "$ROUNDS"); do
    us=$(GETS_FILE="$DATA" "$TCLSH" "$ROOT/bench/scripts/gets_loop.tcl") \
        && echo "$us" >> "$R_TCL"
    us=$(GETS_FILE="$DATA" "$RTCL" -f "$ROOT/bench/scripts/gets_loop.tcl") \
        && echo "$us" >> "$R_RTCL"
done
FT=$(median "$R_TCL"); FR=$(median "$R_RTCL")
echo "gets-loop-610k  rtcl ${FR} us  tclsh91 ${FT} us  ratio $(awk -v r="$FR" -v t="$FT" 'BEGIN{print (t>0? r/t : 0)}')x"
echo "  tclsh91 各轮: $(tr '\n' ' ' < "$R_TCL")"
echo "  rtcl    各轮: $(tr '\n' ' ' < "$R_RTCL")"
