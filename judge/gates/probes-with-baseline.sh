#!/bin/bash
# probes 门 + 逐名基线对比（步骤 6 后置回归批流程加固，第三次实证）：
# rc=1 本身不判失败（既有 DIFF 名单在案），**新增 DIFF 名**才判失败。
# 基线：judge/gates/probe-baseline.txt（由 judge/probes.sh 的 DIFF 名单
# 生成；语义修复减名后需同步缩减）。
cd "$(dirname "$0")/../.."
bash judge/probes.sh 2>&1 | grep "DIFF:" | sed 's/.*DIFF: //' | sort > target/audit/probe-now.txt
now=target/audit/probe-now.txt
base=judge/gates/probe-baseline.txt
new=$(comm -13 "$base" "$now" | head -5)
if [ -n "$new" ]; then
    echo "probes: NEW DIFF names (regression):"
    echo "$new"
    exit 1
fi
exit 0
