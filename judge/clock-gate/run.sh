#!/usr/bin/env bash
# clock-gate — 官方 clock.test 全套 oracle-vs-rtcl 逐字节对拍
#
# 裁决 A（9.1 忠实分层退役）验收门。harness = judge/clock-gate/harness.tcl
# （纯 Tcl mini-tcltest 桩），测试体 = .refer 源树的官方 clock.test
# （只读；本门不修改 .refer 任何文件）。
#
# 用法:
#   bash judge/clock-gate/run.sh                # 正式门（无预载）
#   CLOCKGATE_PRELOAD=1 bash judge/clock-gate/run.sh   # 退役前基线诊断
#   bash judge/clock-gate/run.sh -v             # 另印两侧差段
#
# 输出: 每文件一行 `pass|DIFF`，oracle/rtcl 摘要行随附；退出码 0 =
# 全部逐字节一致。
set -u
cd "$(dirname "$0")/../.."
export LC_ALL=C.utf8

RTCL="${RTCL_BIN:-./target/release/rtcl}"
ORACLE="${JUDGE_ORACLE:-$PWD/.refer/tcl910/inst/bin/tclsh9.1}"
VERBOSE=0
[ "${1:-}" = "-v" ] && VERBOSE=1
[ -x "$ORACLE" ] || { echo "clock-gate: oracle missing: $ORACLE" >&2; exit 2; }
[ -x "$RTCL" ] || { echo "clock-gate: $RTCL missing（先 cargo build --release）" >&2; exit 2; }

HARNESS="$(pwd)/judge/clock-gate/harness.tcl"
TESTS_ROOT="${JUDGE_TESTS:-$PWD/.refer/tcl910/tcl9.1.0/tests}"

pass=0; fail=0
for f in clock.test clock-ivm.test clock-no-tzdata.test; do
    tf="$TESTS_ROOT/$f"
    [ -f "$tf" ] || { echo "clock-gate: $tf 缺失" >&2; exit 2; }
    o_out=$(CLOCK_TEST_FILE="$tf" timeout 600 "$ORACLE" "$HARNESS" 2>&1); o_code=$?
    r_out=$(CLOCK_TEST_FILE="$tf" RTCL_QUIET=1 timeout 600 "$RTCL" "$HARNESS" 2>&1); r_code=$?
    o_sum=$(printf '%s\n' "$o_out" | grep '^clockgate:' | head -1)
    r_sum=$(printf '%s\n' "$r_out" | grep '^clockgate:' | head -1)
    if [ "$o_out" = "$r_out" ] && [ "$o_code" = "$r_code" ]; then
        pass=$((pass+1))
        printf 'ok   %s | %s\n' "$f" "$o_sum"
    else
        fail=$((fail+1))
        printf 'DIFF %s\n  oracle(%s): %s\n  rtcl  (%s): %s\n' "$f" "$o_code" "$o_sum" "$r_code" "$r_sum"
        if [ "$VERBOSE" = 1 ]; then
            diff <(printf '%s\n' "$o_out") <(printf '%s\n' "$r_out") | head -40
        fi
    fi
done
echo "clock-gate: pass=$pass fail=$fail"
[ "$fail" = 0 ]
