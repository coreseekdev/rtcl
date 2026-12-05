#!/bin/bash
# B1 止血回归门（ARCH-TODO 0.6）：对象 churn RSS 增量基线。
# 脚本 bench/scripts/oo_churn.tcl——80k 次 [C new]→空方法→destroy。
# 基线 2026-12-05（oo_ns_events 事件史 → TclTableOwned 增量表后）：
#   rtcl delta=7MB / 6.1s（事件史时代 delta=16MB / 5.7s；12-01 构建
#   delta=6MB / 0.8s——残余 ~90B/对象 = interner 驻留 + creation_order
#   等其余簿记，B1 结构项（保序容器）目标归零）；oracle delta=0MB。
# 门：delta > 基线 + 4MB 即红（7+4=11）。usage：bash judge/gates/bench/oo-churn.sh
cd "$(dirname "$0")/../../.."
line=$(./target/release/rtcl -f bench/scripts/oo_churn.tcl | tail -1)
echo "$line"
delta=$(echo "$line" | sed -n 's/.*delta=\([0-9]*\)MB.*/\1/p')
[ -z "$delta" ] && { echo "oo-churn: no delta parsed"; exit 2; }
if [ "$delta" -gt 11 ]; then
    echo "oo-churn: RSS delta ${delta}MB > baseline 7MB + 4MB slack"
    exit 1
fi
echo "oo-churn: delta ${delta}MB within baseline (7MB+4MB)"
