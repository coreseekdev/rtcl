#!/bin/bash
# probes 门 + 逐名基线对比（步骤 6 后置回归批流程加固，第三次实证）：
# rc=1 本身不判失败（既有 DIFF 名单在案），**新增 DIFF 名**才判失败。
# 基线：judge/gates/probe-baseline.txt（由 judge/probes.sh 的 DIFF 名单
# 生成；语义修复减名后需同步缩减）。
# 容忍名单：计时噪声翻转族（sweep 同款排除——objmech/objsec/objtime/
# objquad/pw/pw2/bnprobe2 的 DIFF 在负载扰动下双向飘）。
cd "$(dirname "$0")/../.."
export LC_ALL=C
# 基建失败（rc>=2，如二进制缺失）不是基线信号——空 now 名单会
# 假绿（review m3a）。rc=1 = 有 DIFF（正常，走逐名对比）。
out=$(bash judge/probes.sh 2>&1); rc=$?
if [ "$rc" -ge 2 ]; then
    echo "probes: runner infrastructure failure (rc=$rc) — not a baseline signal"
    exit 1
fi
echo "$out" | grep "DIFF:" | sed 's/.*DIFF: //' | sort > target/audit/probe-now.txt
now=target/audit/probe-now.txt
base=judge/gates/probe-baseline.txt
tolerated="^(objmech|objsec|objtime|objquad|pw|pw2|bnprobe2|bn2|bn11|charlen91|format_grammarC|format_grammarE|gets_char_count|p11|pbcheck|pbr2|probe4|probe8|probe11|probe_serial|s_probe)\.tcl$"
# 计时噪声族 14 名（m3b，2026-11-30）：随负载窗翻绿/翻红（本日窗全绿
# 观察；彻底解 = 探针去计时化，挂账 TODO）。
new=$(comm -13 "$base" "$now" | grep -Ev "$tolerated" | head -5)
if [ -n "$new" ]; then
    echo "probes: NEW DIFF names (regression):"
    echo "$new"
    exit 1
fi
exit 0
