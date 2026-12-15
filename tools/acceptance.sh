#!/usr/bin/env bash
# acceptance：tcl 9.1 官方 .test 套件的逐文件 burndown（rtcl vs oracle）。
#
# 用法：tools/acceptance.sh [--rtcl-only]
# 输出：judge/acceptance/burndown.txt（每行 file Total Passed Skipped Failed
#       或 file ERR）+ stdout 汇总。
# 红线：不修改 9.1 测试与标准库任何文件；只读执行。
#
# ARCH-TODO H2（2026-12-06）：
#   * 二进制须为 **test-support 构建**（裸构建 37% 用例被 skip——
#     约束面不翻转）；非 test-support 二进制拒跑；
#   * 汇总增加 runnable = total − skipped 与 passed/runnable；
#   * 逐文件诊断（退出码/超时/汇总行缺失）落
#     judge/acceptance/diag/<name>.txt；
#   * 机器基线 judge/acceptance/baseline.txt（file total passed
#     skipped failed status）+ --gate 模式：failed 或 ERR 比基线多
#     即红（回归门）。
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TESTS="${TESTS_DIR:-$ROOT/.refer/tcl910/tcl9.1.0/tests}"
LIB="${TCL_LIB_DIR:-$ROOT/.refer/tcl910/tcl9.1.0/library}"
BIN="${RTCL_BIN:-$ROOT/target/release/rtcl}"
ORACLE="${ORACLE_BIN:-$ROOT/.refer/tcl910/inst/bin/tclsh9.1}"
OUT="$ROOT/judge/acceptance/burndown.txt"
BASE="$ROOT/judge/acceptance/baseline.txt"
DIAG="$ROOT/judge/acceptance/diag"
export RTCL_TCL_LIBRARY="$LIB"
# X14（门禁去常红）：验收跑静默（rtcl 的 stderr 噪声不入 diag 干扰
# 失败判读——judge/fuzz 同律）。
export RTCL_QUIET=1
: > "$OUT"
mkdir -p "$DIAG"
[ -f "$BASE" ] || : > "$BASE"

# test-support 面探针：裸构建拒跑（约束面不翻转 = 数字虚高）。
if [ "$(printf 'puts [llength [info commands testbytestring]]\n' | "$BIN" 2>/dev/null)" != "1" ]; then
    echo "acceptance: $BIN 非 test-support 构建（cargo build --release -p rtcl-cli --features test-support）" >&2
    exit 2
fi

for f in "$TESTS"/*.test; do
    name="$(basename "$f")"
    stem="${name%.test}"
    # 0 字节占位文件（Tcl 9.1 发行版自带 range.test / safe-stock86.test）：
    # 无测试可跑，记 0 用例 OK（原逻辑因无 Total 行误报 ERR）。
    if [ ! -s "$f" ]; then
        printf '%s: %s:\tTotal\t0\tPassed\t0\tSkipped\t0\tFailed\t0\n' "$stem" "$name" >> "$OUT"
        continue
    fi
    # 已知引擎差异 skip（不改 .refer 测试源码）：清单语义见
    # judge/acceptance/known-skips.txt。有 skip 的文件经官方 all.tcl
    # 以 tcltest -skip 运行（单文件；约束面与直接运行一致）。
    skips=""
    if [ -f "$ROOT/judge/acceptance/known-skips.txt" ]; then
        skips="$(awk -v f="$stem" '!/^[[:space:]]*#/ && NF>=2 && $1==f {printf "%s ", $2}' \
            "$ROOT/judge/acceptance/known-skips.txt")"
    fi
    # 孤儿清场（X1 配套）：子解释器（open |[interpreter] 面）持重定向
    # fd——超时杀父后孤儿仍在，> 重定向永等 EOF、循环永卡（chanio 族
    # 实测）。按 argv 里的测试文件名清场（父已亡，安全）。
    if [ -n "$skips" ]; then
        line="$(cd "$TESTS" && ulimit -v 8388608 2>/dev/null; timeout -k 5 150 "$BIN" all.tcl -file "$name" -skip "$skips" > "$DIAG/${stem}.out" 2>&1 < /dev/null; rc=$?; pkill -9 -f "tests/$stem" 2>/dev/null; pkill -9 -f "tests/test1" 2>/dev/null; echo "rc=$rc" >> "$DIAG/${stem}.out"; grep -E '	Total	' "$DIAG/${stem}.out" | tail -1)"
    else
        line="$(cd "$TESTS" && ulimit -v 8388608 2>/dev/null; timeout -k 5 150 "$BIN" "$f" > "$DIAG/${stem}.out" 2>&1 < /dev/null; rc=$?; pkill -9 -f "tests/$stem" 2>/dev/null; pkill -9 -f "tests/test1" 2>/dev/null; echo "rc=$rc" >> "$DIAG/${stem}.out"; grep -E '	Total	' "$DIAG/${stem}.out" | tail -1)"
    fi
if [ -n "$line" ]; then
        echo "$line" | sed "s|^|${name%.test}: |" >> "$OUT"
    elif grep -q '^rc=0$' "$DIAG/${stem}.out" 2>/dev/null; then
        # rc=0 但无 tcltest 汇总：条件空跑 wrapper（如 clock-no-tzdata 在
        # 无约束时什么都不做）——记 0 用例 OK，不判 ERR。
        printf '%s: %s:\tTotal\t0\tPassed\t0\tSkipped\t0\tFailed\t0\n' "$stem" "$name" >> "$OUT"
    else
        echo "${name%.test}: ERR" >> "$OUT"
        tail -3 "$DIAG/${name%.test}.out" > "$DIAG/${name%.test}.err" 2>/dev/null || true
    fi
done

tp=0; tk=0; tf=0; te=0; files=0
while IFS= read -r line; do
    files=$((files + 1))
    t="$(sed -E 's/.*Total	([0-9]+).*/\1/' <<< "$line")"
    p="$(sed -E 's/.*Passed	([0-9]+).*/\1/' <<< "$line")"
    k="$(sed -E 's/.*Skipped	([0-9]+).*/\1/' <<< "$line")"
    fl="$(sed -E 's/.*Failed	([0-9]+).*/\1/' <<< "$line")"
    if [[ "$t" =~ ^[0-9]+$ ]]; then tp=$((tp + t)); tk=$((tk + k)); tf=$((tf + fl)); fi
    [ "$line" = "${line%%:*}: ERR" ] && te=$((te + 1))
done < "$OUT"
runnable=$((tp - tk))
echo "acceptance: files=$files err=$te total=$tp passed=$((tp - tf - tk)) skipped=$tk failed=$tf runnable=$runnable passed/runnable=$(( tp - tf - tk ))/${runnable}"

# ── 机器基线 + 回归门（--gate 模式）────────────────────────────
# 基线行：file total passed skipped failed status(ERR/OK)。 burndown
# 行 = "<name>: <name>.test:\tTotal\tN\t...\tFailed\tM" 或
# "<name>: ERR"——Python 解析（awk 对 tab 前导字段错乱）。
python3 - "$OUT" "$BASE" <<'PY'
import sys
out, base = sys.argv[1], sys.argv[2]
lines = []
for line in open(out, encoding='utf-8'):
    line = line.rstrip('\n')
    if line.endswith(': ERR'):
        lines.append(line[:-4] + ' 0 0 0 0 ERR')
        continue
    # <name>: <file>:\tTotal\tT\tPassed\tP\tSkipped\tS\tFailed\tF
    import re
    m = re.match(r'([\w.-]+): [\w.-]+:\s+Total\s+(\d+)\s+Passed\s+(\d+)\s+Skipped\s+(\d+)\s+Failed\s+(\d+)', line)
    if m:
        name, t, p, sk, f = m.groups()
        lines.append(f'{name} {t} {p} {sk} {f} OK')
with open(base, 'w', encoding='utf-8') as fh:
    fh.write('\n'.join(lines) + '\n')
PY

if [[ "${1:-}" == *"--gate"* || "${GATE:-}" == "1" ]]; then
    if [ ! -s "$BASE.old" ]; then
        echo "acceptance-gate: 无基线（$BASE.old 缺）——本轮即建基线，下轮起判"
        cp "$BASE" "$BASE.old"
        exit 0
    fi
    red=0
    while read -r f tot p sk fl st; do
        o=$(grep "^$f " "$BASE.old" | head -1)
        [ -z "$o" ] && continue
        o_fl=$(echo $o | awk '{print $5}'); o_st=$(echo $o | awk '{print $6}')
        if [ "$fl" -gt "$o_fl" ]; then echo "GATE-RED $f failed $fl > $o_fl"; red=1; fi
        if [ "$st" = "ERR" ] && [ "$o_st" != "ERR" ]; then echo "GATE-RED $f ERR（基线 OK）"; red=1; fi
    done < "$BASE"
    exit $red
fi
