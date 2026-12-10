#!/bin/bash
# miniz_oxide deflate 布局 self-oracle 门（2026-12-10）
#
# 官方 zlib.test 的 4 个压缩长度/阈值用例是系统 zlib 编码器钉形，
# rtcl 用 miniz_oxide 时布局不同（解压内容全等），已在 acceptance 中
# 记为 known-skip。本门用 rtcl 自身输出作为 oracle，防布局静默漂移。
# 引擎升级必须显式重录 judge/gates/zlib-layout.expected 并评审。
#
# 用法：bash judge/gates/zlib-layout.sh（quick-gates 已挂）
cd "$(dirname "$0")/../.."
bin="${RTCL_BIN:-./target/release/rtcl}"
[ -x "$bin" ] || { echo "zlib-layout: $bin not found" >&2; exit 2; }
out="$(RTCL_QUIET=1 timeout 120 "$bin" judge/gates/zlib-layout.tcl 2>&1)"
rc=$?
if [ $rc -ne 0 ]; then
    echo "zlib-layout: runner rc=$rc"
    echo "$out" | tail -20
    exit 1
fi
expected="$(cat judge/gates/zlib-layout.expected)"
if [ "$out" != "$expected" ]; then
    echo "zlib-layout: engine layout drift (expected vs got):"
    diff <(printf '%s\n' "$expected") <(printf '%s\n' "$out")
    echo "if this is an intentional engine change, re-record zlib-layout.expected"
    exit 1
fi
echo "zlib-layout: pinned (miniz_oxide engine)"
