#!/usr/bin/env bash
# probe runner: tclsh-vs-rtcl parity over the oracle-probe archive
#
# judge/probes/*.tcl are the scratch scripts used while diagnosing
# divergences (expr lexing, switch semantics, dict with, command traces,
# ...). Each one pins behaviors that were probed against tclsh 8.6.17
# before being implemented; keep them passing. The active set must be
# fully green — any DIFF here is a regression.
#
# judge/probes-known/*.tcl pin behaviors that are deliberately divergent
# (design differences, no valid oracle, theoretical boundaries). Every
# one of them has an entry in specs/DIVERGENCES.md (2026-11-22 section)
# stating the root cause and the reopen condition; they are reported
# separately and do not count toward the fail total.
#
# Usage: bash judge/probes.sh [name-prefix]
set -u
cd "$(dirname "$0")/.."

RTCL="${RTCL_BIN:-./target/release/rtcl}"
# oracle 迁移到 Tcl 9.1（2026-11-25）；JUDGE_ORACLE=tclsh 可指回 8.6.17。
ORACLE="${JUDGE_ORACLE:-$PWD/.refer/tcl910/inst/bin/tclsh9.1}"
[ ! -x "$RTCL" ] && { echo "probes: $RTCL not found; cargo build --release first" >&2; exit 2; }
[ -x "$ORACLE" ] || ORACLE="$(command -v -- "$ORACLE" 2>/dev/null || true)"
[ -z "$ORACLE" ] || [ ! -x "$ORACLE" ] && { echo "probes: oracle not found (JUDGE_ORACLE=${JUDGE_ORACLE:-<default>}); build .refer/tcl910 or set JUDGE_ORACLE" >&2; exit 2; }

run_one() {
    local f=$1
    local o_out r_out o_code r_code
    o_out=$(timeout 15 "$ORACLE" "$f" </dev/null 2>&1); o_code=$?
    r_out=$(timeout 15 "$RTCL" "$f" </dev/null 2>&1); r_code=$?
    if [ "$o_out" = "$r_out" ] && [ "$o_code" = "$r_code" ]; then
        return 0
    fi
    # 瞬态停顿沉淀（m3b-14 去噪彻底解，2026-12-01）：系统级停顿窗
    # （sweep/workspace 的内存/CPU 风暴——stop-the-world 级换页/调度
    # 停顿）会把**恰在窗内运行**的探针截断/中途杀取——翻转集随窗游走
    # （m3b 当日=bn2/s_probe 等 14 名；本轮风暴实测=chan_io_p13/ic/
    # objquad/oo1 等 6 名——与探针内容无关，纯窗内不幸者）。DIFF 复
    # 核一轮：真发散（内容/语义差）重试仍 DIFF，原样上报；瞬态截断
    # 重试翻绿。objmech 族计时值差恒 DIFF——重试不吸收，照走容忍正
    # 则（probes-with-baseline.sh）。
    # 复核两轮（原一轮）：系统级停顿窗（并行链接/换页）可让两侧中任
    # 一侧被 15s timeout 截断，重试仍 DIFF 才判真发散；三连击对确定
    # 性语义差无损（只是多跑两次），对停顿窗显著降噪。
    for _retry in 1 2; do
        o_out=$(timeout 15 "$ORACLE" "$f" </dev/null 2>&1); o_code=$?
        r_out=$(timeout 15 "$RTCL" "$f" </dev/null 2>&1); r_code=$?
        if [ "$o_out" = "$r_out" ] && [ "$o_code" = "$r_code" ]; then
            return 0
        fi
    done
    if [ -n "${RTCL_PROBE_DEBUG:-}" ]; then
        base=$(basename "$f")
        printf '%s' "$o_out" > "/tmp/probe-dbg-$base.o"
        printf '%s' "$r_out" > "/tmp/probe-dbg-$base.r"
    fi
    return 1
}

pass=0; fail=0; failed=()
for f in judge/probes/${1:-*}.tcl; do
    if run_one "$f"; then
        pass=$((pass+1))
    else
        fail=$((fail+1)); failed+=("$(basename "$f")")
    fi
done

known_pass=0; known_fail=0; known_failed=()
for f in judge/probes-known/${1:-*}.tcl; do
    [ -e "$f" ] || continue
    if run_one "$f"; then
        known_pass=$((known_pass+1))
    else
        known_fail=$((known_fail+1)); known_failed+=("$(basename "$f")")
    fi
done

echo "probes: pass=$pass fail=$fail (known: pass=$known_pass fail=$known_fail of $((known_pass+known_fail)))"
if [ "$fail" -gt 0 ]; then
    printf '  DIFF: %s\n' "${failed[@]}"
    exit 1
fi
if [ "$known_fail" -gt 0 ]; then
    printf '  KNOWN-DIFF (archived, see specs/DIVERGENCES.md 2026-11-22): %s\n' "${known_failed[@]}"
fi
