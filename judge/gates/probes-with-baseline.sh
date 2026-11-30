#!/bin/bash
# probes 门 + 逐名基线对比（步骤 6 后置回归批流程加固，第三次实证）：
# rc=1 本身不判失败（既有 DIFF 名单在案），**新增 DIFF 名**才判失败。
# 基线：judge/gates/probe-baseline.txt（由 judge/probes.sh 的 DIFF 名单
# 生成；语义修复减名后需同步缩减）。
# 容忍名单：**计时器校准工具**族（objmech/objsec/objtime/objquad——
# 内容含 clock clicks 实测值，rtcl 与 oracle 速度差恒 DIFF，重试不吸
# 收；本质=计时器校准工具，无法去计时化，如实保留——m3b 批的「21
# 名→≤4」目标即为此 4 名）。
cd "$(dirname "$0")/../.."
# 引擎窗钉 C.utf8（glibc 内建 locale，处处可用）：oracle tclsh9.1 的
# 系统编码随 LC_CTYPE/LC_ALL 走——C（POSIX）下非 ASCII 输出落 latin1
# 字节，rtcl 恒写 UTF-8，含非 ASCII 输出的 14 名门内恒 DIFF（m3b 的
# 「21 名容忍」根因即原 `export LC_ALL=C` 泄漏，本批修掉）；C.utf8 下
# 双引擎同为 UTF-8 逐字节同形。定序另钉（基线文件按 C 定序生成）。
export LC_ALL=C.utf8
SORTLC=C
# 基建失败（rc>=2，如二进制缺失）不是基线信号——空 now 名单会
# 假绿（review m3a）。rc=1 = 有 DIFF（正常，走逐名对比）。
out=$(bash judge/probes.sh 2>&1); rc=$?
if [ "$rc" -ge 2 ]; then
    echo "probes: runner infrastructure failure (rc=$rc) — not a baseline signal"
    exit 1
fi
echo "$out" | grep "DIFF:" | sed 's/.*DIFF: //' | LC_ALL=$SORTLC sort > target/audit/probe-now.txt
now=target/audit/probe-now.txt
base=judge/gates/probe-baseline.txt
tolerated="^(objmech|objsec|objtime|objquad)\.tcl$"
# 21 名→4 名（2026-12-01 去计时化批，彻底解落地）：
# - 根因定谳（本批实测链）：原 `export LC_ALL=C` 泄漏进引擎子进程——
#   oracle tclsh9.1 按 locale 取系统编码（LC_ALL=C 下 pbcheck 行 20 输
#   出 `<^@^@M-@?>` latin1 形 vs C.utf8 下 `<^@^@M-CM-^@?>` UTF-8 形，
#   逐字节实测），rtcl 恒写 UTF-8 → **恰为含非 ASCII 输出的 14 名**
#   （bn2/bn11/charlen91/format_grammarC/format_grammarE/
#   gets_char_count/p11/pbcheck/pbr2/probe4/probe8/probe11/
#   probe_serial/s_probe——内容全确定、无 clock/计时值，14×20 轮窗内
#   逐字节稳定）在门内恒 DIFF，m3b 当日误记「计时噪声」入容忍。
#   pw/pw2/bnprobe2 无计时内容（双超时钉形/小 bignum 钉形），15s 双
#   截断同形=SAME 不随负载翻转，一并出列。
# - objmech 族（objmech/objsec/objtime/objquad）= 计时器校准工具
#   （clock clicks 实测值入输出，rtcl 与 oracle 速度差恒 DIFF，重试
#   不吸收）——本质无法去计时化，如实保留容忍并注明（目标 ≤4 即此
#   4 名）。
# - probes.sh run_one 另加 DIFF 复核一轮（瞬态停顿沉淀、真值差保
#   留；rtcl 真挂死重试仍 DIFF 照常上报）。
# - 移出名单经多负载窗（静默 / 4·12 路 CPU 自旋 / 内存+CPU 风暴 /
#   LC_ALL=C 敌意调用者窗）逐字节稳定验证（oracle 侧输出 md5 跨轮
#   全同）。
new=$(comm -13 "$base" "$now" | grep -Ev "$tolerated" | head -5)
if [ -n "$new" ]; then
    echo "probes: NEW DIFF names (regression):"
    echo "$new"
    exit 1
fi
exit 0
