#!/usr/bin/env bash
# serverNeeded 兼容性冒烟：httpPipeline 的官方外部 HTTP/1.1 服务依赖。
# 完整 httpPipeline.test 为 3992 用例（每例 cleanup after 2000ms）不适合
# 150s/文件 acceptance 主循环；本脚本用 tcltest -match 跑代表性子集：
# header 1..4、GET/HEAD/POST/pipeline、testEof 与 timeout1s 行列。
# 用法：bash judge/gates/server-needed.sh（需要外网可达 test-tcl-http.kerlin.org）
set -u
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
TESTS="${TESTS_DIR:-$ROOT/.refer/tcl910/tcl9.1.0/tests}"
LIB="${TCL_LIB_DIR:-$ROOT/.refer/tcl910/tcl9.1.0/library}"
BIN="${RTCL_BIN:-$ROOT/target/release/rtcl}"
export RTCL_TCL_LIBRARY="$LIB"
export RTCL_QUIET=1
export TCLTEST_OPTIONS='-constraints {serverNeeded timeout1s duplicate}'
PATTERNS="httpPipeline-1.1a-normal-0 httpPipeline-2.1a-normal-0 httpPipeline-3.1a-normal-0 httpPipeline-4.1a-normal-0 httpPipeline-1.2a-normal-0 httpPipeline-1.13a-normal-0 httpPipeline-1.1a-testEof-0 httpPipeline-2.13a-testEof-0"
out="$(mktemp)"
trap 'rm -f "$out"' EXIT
(cd "$TESTS" && timeout -k 5 120 "$BIN" all.tcl -file httpPipeline.test -match "$PATTERNS" > "$out" 2>&1)
rc=$?
tail -20 "$out"
if [ $rc -ne 0 ]; then
    echo "server-needed: runner rc=$rc" >&2
    exit 1
fi
line="$(grep -E '	Total	' "$out" | tail -1)"
if ! echo "$line" | grep -qE 'Passed	8	Skipped	3984	Failed	0'; then
    echo "server-needed: expected 8 passed / 0 failed, got: $line" >&2
    exit 1
fi
echo "server-needed: 8/8 representative serverNeeded cases passed"
