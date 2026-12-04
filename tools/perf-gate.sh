#!/usr/bin/env bash
# perf-gate：基准套件 vs 记录基线的回归门禁。
#
# 用法：
#   tools/perf-gate.sh record   # 记录当前二进制为基线（judge/bench/baseline.txt）
#   tools/perf-gate.sh          # 对比当前 vs 基线，回归 >25% 即非零退出
#
# 环境约束：全部引擎调用 ulimit -v 8388608（会话红线）。µs/迭代为
# time 的整数值——小面噪声大，门禁只对 ≥3µs 的面裁决（25% 容差）。
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${RTCL_BIN:-$ROOT/target/release/rtcl}"
BASE="$ROOT/judge/bench/baseline.txt"
export RTCL_TCL_LIBRARY="$ROOT/crates/rtcl-vm/tcl-stdlib"

run() {
    ulimit -v 8388608 2>/dev/null
    "$BIN" -f "$ROOT/judge/bench/suite.tcl" 2>/dev/null | sed 's/ //'
}

case "${1:-check}" in
record)
    run | tee "$BASE"
    echo "perf-gate: baseline recorded ($BASE)"
    ;;
check)
    [ -f "$BASE" ] || { echo "perf-gate: no baseline — run tools/perf-gate.sh record first" >&2; exit 2; }
    cur="$(run)"
    rc=0
    while IFS= read -r line; do
        name="${line%%:*}"
        val="${line##*:}"
        case "$name" in ''|basename) continue ;; esac
        base_line="$(grep -E "^${name}:" "$BASE" | head -1)"
        [ -z "$base_line" ] && continue
        base="${base_line##*:}"
        [ "$base" -lt 3 ] && continue
        pct=$(( (val - base) * 100 / base ))
        verdict="ok"
        if [ "$pct" -gt 25 ]; then verdict="REGRESSION"; rc=1; fi
        printf '%-14s %6s -> %6s (%+d%%) %s\n' "$name" "$base" "$val" "$pct" "$verdict"
    done <<< "$cur"
    exit $rc
    ;;
*)
    echo "usage: tools/perf-gate.sh [record|check]" >&2
    exit 2
    ;;
esac
