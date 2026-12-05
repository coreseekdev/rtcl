#!/bin/bash
# C1 止血回归门（ARCH-TODO 0.7）：variable 簿记 churn 基线。
# 脚本 bench/scripts/var_churn.tcl——5000 对象 ×100KB 数据 ×2 轮。
# 基线 2026-12-05（ns_declared_globals 引用计数清理后）：rtcl
# d1=4MB d2=1MB（值不泄漏——数据随对象回收；d2≈1MB 为 interner/
# creation_order 线性簿记，C1 结构项目标归零）；oracle 0/0。
# 门：d1 > 8MB 或 d2 > 4MB 即红（数据泄漏即红）。
cd "$(dirname "$0")/../../.."
line=$(./target/release/rtcl -f bench/scripts/var_churn.tcl | tail -1)
echo "$line"
d1=$(echo "$line" | sed -n 's/.*d1=\([0-9-]*\).*/\1/p')
d2=$(echo "$line" | sed -n 's/.*d2=\([0-9-]*\).*/\1/p')
{ [ -z "$d1" ] || [ -z "$d2" ]; } && { echo "var-churn: no delta parsed"; exit 2; }
if [ "$d1" -gt 8 ] || [ "$d2" -gt 4 ]; then
    echo "var-churn: d1=${d1}MB d2=${d2}MB beyond baseline (8/4)"
    exit 1
fi
echo "var-churn: d1=${d1}MB d2=${d2}MB within baseline"
