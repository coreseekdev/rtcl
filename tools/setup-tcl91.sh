#!/usr/bin/env bash
# setup-tcl91.sh — 备齐 `.refer/tcl910/` 对标环境（oracle 二进制 + 9.1.0 源码树）
#
# `.refer/` 在 .gitignore 里，新机器 / 清理后需要重新备齐。本脚本按
# 优先级恢复 `.refer/tcl910/tcl9.1.0/`（judge/extract/extract.py 等文档
# 引用的标准路径）：
#
#   1. 已存在 → 什么都不做（幂等）；
#   2. /tmp/tcl-build/tcl-core-9-1-0 源码树在 → 直接复制；
#   3. /tmp/tcl-build/{t910,tcl910}.tar.gz 在 → 解包；
#   4. 都没有 → 提示从官方 release 下载（core-9-1-0）后重跑。
#
# oracle 二进制 `.refer/tcl910/inst/bin/tclsh9.1` 不由本脚本构建
# （见 README「对标 Tcl 9.1」与 judge/run.sh 头注）；缺失时只提示。
#
# 用法：bash tools/setup-tcl91.sh [--force]
set -euo pipefail
cd "$(dirname "$0")/.."

DEST=.refer/tcl910/tcl9.1.0
SRC_TREE=/tmp/tcl-build/tcl-core-9-1-0
TARBALL=""
for c in /tmp/tcl-build/t910.tar.gz /tmp/tcl-build/tcl910.tar.gz; do
    [ -f "$c" ] && TARBALL="$c" && break
done

FORCE=0
[ "${1:-}" = "--force" ] && FORCE=1

if [ -d "$DEST" ] && [ -f "$DEST/library/init.tcl" ] && [ "$FORCE" = 0 ]; then
    echo "setup-tcl91: $DEST 已就绪（--force 可重取）"
else
    rm -rf "$DEST"
    if [ -d "$SRC_TREE" ]; then
        echo "setup-tcl91: 从 $SRC_TREE 复制源码树 → $DEST"
        cp -r "$SRC_TREE" "$DEST"
    elif [ -n "$TARBALL" ]; then
        echo "setup-tcl91: 从 $TARBALL 解包 → $DEST"
        mkdir -p "$(dirname "$DEST")"
        tar -xzf "$TARBALL" -C .refer/tcl910
        # 解包出的顶层目录名随打包方式不同，归一到 tcl9.1.0
        top="$(tar -tzf "$TARBALL" | head -1 | cut -d/ -f1)"
        if [ "$top" != "tcl9.1.0" ] && [ -d ".refer/tcl910/$top" ]; then
            mv ".refer/tcl910/$top" "$DEST"
        fi
    else
        cat >&2 <<EOF
setup-tcl91: 本地没有 Tcl 9.1.0 源码树，也没有可用的 tarball。
请二选一后重跑本脚本：
  1) 官方 release: https://github.com/tcltk/tcl/releases/tag/core-9-1-0
     下载源码包解到 /tmp/tcl-build/tcl-core-9-1-0
  2) git: git clone --branch core-9-1-0 --depth 1 https://github.com/tcltk/tcl /tmp/tcl-build/tcl-core-9-1-0
EOF
        exit 1
    fi
fi

if [ ! -x .refer/tcl910/inst/bin/tclsh9.1 ]; then
    cat >&2 <<EOF
setup-tcl91: oracle 二进制 .refer/tcl910/inst/bin/tclsh9.1 缺失。
judge/probes.sh、judge/run.sh、specs/scripts/audit-91.py 都需要它。
从源码树构建（静态安装即可）：
  cd $DEST/unix && ./configure --prefix=$PWD/.refer/tcl910/inst && make && make install-binaries install-libraries install-private-headers
EOF
    exit 3
fi

echo "setup-tcl91: 完成 —— $DEST/library/init.tcl + .refer/tcl910/inst/bin/tclsh9.1"
