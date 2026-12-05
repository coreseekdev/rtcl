#!/bin/bash
# 发布物门禁（ARCH-TODO F2 第 2 条，2026-12-06）：release 二进制拷到
# 仓库外临时目录、清掉 RTCL_TCL_LIBRARY 跑 judge——blob 单源化后
# 保证「被测的路径 = 实际运行的路径」：二进制离开源码树也能 boot
# （vendored blob 内嵌），且不存在对源码目录的隐性依赖。
# usage: bash judge/gates/relocated-bin.sh
cd "$(dirname "$0")/../.."
tmp=$(mktemp -d /tmp/rtcl-relocated.XXXXXX)
trap 'rm -rf "$tmp"' EXIT
cp target/release/rtcl "$tmp/rtcl"
echo "relocated-bin: $tmp/rtcl（仓库外）"
env -u RTCL_TCL_LIBRARY -u CARGO_MANIFEST_DIR RTCL_BIN="$tmp/rtcl" bash judge/run.sh
rc=$?
if [ "$rc" -ne 0 ]; then
    echo "relocated-bin: judge 红于仓库外二进制（发布物未被测到）"
fi
exit $rc
