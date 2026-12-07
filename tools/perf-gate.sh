#!/usr/bin/env bash
# perf-gate：基准套件 vs 记录基线的回归门禁。
#
# 用法：
#   tools/perf-gate.sh record   # 记录当前二进制为基线（judge/bench/baseline.txt）
#   tools/perf-gate.sh          # 对比当前 vs 基线，回归 >25% 即非零退出
#
# 负载守门（X15 性能护栏持久化，2026-12-07）：load ≥ 4 = 计时数字
# 无效（并发构建的争用噪声曾把 startup 打成 +200% 伪回归——对照控针
# 实证 rtcl 本体 63ms 优于 oracle 164ms）。守验须等静默窗。
LOAD1=$(cut -d' ' -f1 /proc/loadavg 2>/dev/null | cut -d. -f1)
if [ -n "$LOAD1" ] && [ "$LOAD1" -ge 4 ]; then
    echo "perf-gate: load=$LOAD1 ≥ 4（并发构建争用）——计时数字无效，跳过（等静默窗重跑）"
    exit 3
fi
# 环境约束：全部引擎调用 ulimit -v 8388608（会话红线）。µs/迭代为
# time 的整数值——小面噪声大，门禁只对 ≥3µs 的面裁决（25% 容差）。
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${RTCL_BIN:-$ROOT/target/release/rtcl}"
BASE="$ROOT/judge/bench/baseline.txt"
export RTCL_TCL_LIBRARY="$ROOT/crates/rtcl-vm/tcl-stdlib"

# 单轮套件输出（name: µs）。
run_once() {
    ulimit -v 8388608 2>/dev/null
    "$BIN" "$ROOT/judge/bench/suite.tcl" 2>/dev/null | sed 's/ //'
}

# 3 轮取逐面最小值（min = 真成本——time 的整数 µs 分辨率在 <10µs 面
# 上抖 ±1-2 tick；须静默机，后台任务争抢曾致假旗）。
run() {
    local r1 r2 r3
    r1="$(run_once)"
    r2="$(run_once)"
    r3="$(run_once)"
    python3 - "$r1" "$r2" "$r3" <<'PYIN'
import sys
runs = []
for r in sys.argv[1:]:
    d = {}
    for line in r.splitlines():
        if ':' in line:
            k, v = line.split(':', 1)
            try:
                d[k.strip()] = int(v.strip())
            except ValueError:
                pass
    runs.append(d)
keys = sorted(set().union(*[set(d) for d in runs]))
for k in keys:
    print(f"{k}: {min(d.get(k, 10**9) for d in runs)}")
PYIN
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
        [ "$base" -lt 5 ] && continue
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
