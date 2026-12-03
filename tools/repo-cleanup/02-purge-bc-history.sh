#!/usr/bin/env bash
# 02-purge-bc-history.sh
#
# 彻底从 git 历史中清除误提交的 B 类与 C 类二进制/构建产物（共 ~287 MB，
# 占 master 树体积 95.1%），并生成备份 bundle 与 commit-map 供在途 WIP 分支迁移。
#
# 目标清除路径（B + C 类）：
#   - B 类：judge/target                                   (6 文件，基准输出)
#   - C 类：crates/rtcl-wasm/examples/dynmod-side/target   (8 文件，wasm 构建产物)
#   - C 类：apps/rtcl-tk-app/.nsh                          (59 文件，286.92 MB Android/Rust 产物)
#   - 可选（--also-purge-a）：一并从历史中清除 22 个 A 类仓根临时文件
#
# 安全设计（面向多 worktree / 并行 WIP 分支环境）：
#   1. 默认 --plan（100% 只读）：盘点所有未合入 WIP 分支、活跃 worktree、
#      受影响提交数与当前 .git 体积，绝不修改任何仓库状态。
#   2. --execute 绝不就地改写当前工作仓！它总是：
#      a) 先导出全量 git bundle 备份到指定目录；
#      b) 克隆一份隔离的 --mirror 仓执行 git-filter-repo + git gc；
#      c) 验证目标路径在全部历史中计数归零并输出体积对比；
#      d) 绝不自动 force-push，只打印供人工复核后执行的强推与 WIP 迁移指令。
#
# 用法：
#   bash tools/repo-cleanup/02-purge-bc-history.sh                  # 只读盘点（默认 --plan）
#   bash tools/repo-cleanup/02-purge-bc-history.sh --execute        # 在隔离镜像中执行重写（不推送）
#   bash tools/repo-cleanup/02-purge-bc-history.sh --execute --also-purge-a
#   bash tools/repo-cleanup/02-purge-bc-history.sh --execute --work-dir /path/to/staging

set -euo pipefail

MODE="plan"
ALSO_PURGE_A=0
WORK_DIR=""

while [ $# -gt 0 ]; do
    case "$1" in
        --plan|--dry-run) MODE="plan"; shift ;;
        --execute)        MODE="execute"; shift ;;
        --also-purge-a)   ALSO_PURGE_A=1; shift ;;
        --work-dir)       WORK_DIR="${2:?missing dir}"; shift 2 ;;
        -h|--help)
            sed -n '2,32p' "$0"
            exit 0
            ;;
        *)
            echo "Unknown option: $1" >&2
            exit 2
            ;;
    esac
done

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$REPO_ROOT"

# 查找 git-filter-repo（优先 PATH，其次 ~/.local/bin）
FILTER_REPO=""
if command -v git-filter-repo >/dev/null 2>&1; then
    FILTER_REPO="$(command -v git-filter-repo)"
elif [ -x "$HOME/.local/bin/git-filter-repo" ]; then
    FILTER_REPO="$HOME/.local/bin/git-filter-repo"
fi

PURGE_PATHS=(
    "judge/target"
    "crates/rtcl-wasm/examples/dynmod-side/target"
    "apps/rtcl-tk-app/.nsh"
)

A_CLASS_PATHS=(
    "@"
    "b01.txt"
    "b01b.txt"
    "b01c.txt"
    "b01db.txt"
    "fbout.txt"
    "c39e.tcl"
    "c39p.tcl"
    "fb_b01.tcl"
    "fb_catch.tcl"
    "fb_eval.tcl"
    "fb_evalscript.tcl"
    "fb_nseval.tcl"
    "fb_proc.tcl"
    "fb_unknown.tcl"
    "fb_uplevel.tcl"
    "p9.txt"
    "p9o.txt"
    "p9g.tcl"
    "p9h.tcl"
    "p9i.tcl"
    "p10.tcl"
)

if [ "$ALSO_PURGE_A" -eq 1 ]; then
    PURGE_PATHS+=("${A_CLASS_PATHS[@]}")
fi

echo "=================================================================="
echo " rtcl B+C 历史彻底清理工具（模式: $MODE | also-purge-a=$ALSO_PURGE_A）"
echo "=================================================================="
echo "[info] repo:            $REPO_ROOT"
echo "[info] git-filter-repo: ${FILTER_REPO:-<NOT FOUND>}"
echo "[info] .git 当前体积:    $(du -sh "$(git rev-parse --git-common-dir)" | awk '{print $1}')"
echo ""

echo "=== 1. 待从全历史剔除的路径（共 ${#PURGE_PATHS[@]} 条）==="
for p in "${PURGE_PATHS[@]}"; do
    cnt="$(git rev-list --all --count -- "$p" 2>/dev/null || echo 0)"
    printf "  %-52s (触及 %s 笔提交)\n" "$p" "$cnt"
done

echo ""
echo "=== 2. 当前活跃 worktree 检查（执行前需确认无并行写操作）==="
git worktree list
while read -r wt_path _wt_sha wt_ref; do
    if [ -d "$wt_path" ]; then
        dirty="$(git -C "$wt_path" status --porcelain 2>/dev/null | wc -l | tr -d ' ')"
        echo "  -> $wt_path $wt_ref : 未提交/未跟踪条目数=$dirty"
    fi
done < <(git worktree list)

echo ""
echo "=== 3. 当前未合入 master 的本地与远端分支（历史改写后需重定位/rebase）==="
wip_found=0
while read -r ref; do
    short="${ref#refs/heads/}"
    short="${short#refs/remotes/}"
    [ "$short" = "master" ] && continue
    [ "$short" = "origin/master" ] && continue
    [ "$short" = "origin/HEAD" ] && continue
    ahead="$(git rev-list --count "master..$ref" 2>/dev/null || echo 0)"
    if [ "$ahead" -gt 0 ]; then
        base="$(git merge-base master "$ref" 2>/dev/null | cut -c1-8 || echo none)"
        printf "  [WIP] %-32s ahead=%-4s merge-base=%s\n" "$short" "$ahead" "$base"
        wip_found=1
    fi
done < <(git for-each-ref --format='%(refname)' refs/heads refs/remotes/origin)
if [ "$wip_found" -eq 0 ]; then
    echo "  （无未合入 master 的 WIP 分支，处于最佳历史重写窗口）"
fi

echo ""
echo "=== 4. 触及目标路径的最近提交（最多 15 条）==="
git log --all --oneline -n 15 -- "${PURGE_PATHS[@]}"

if [ "$MODE" = "plan" ]; then
    echo ""
    echo "------------------------------------------------------------------"
    echo "[plan] 以上为只读盘点，未修改任何文件或历史。"
    echo "       最佳执行时机：所有 WIP 分支（如 feat/wasm-jit、fix/perf-lint-batch1、"
    echo "       ui/designer-react）合入或暂停提交窗口期。"
    echo "       执行演练命令（隔离镜像执行，不触碰当前仓、不强推）："
    echo "         bash $0 --execute"
    echo "------------------------------------------------------------------"
    exit 0
fi

# ── execute 模式：在独立隔离镜像仓中执行重写 ────────────────────────────

if [ -z "$FILTER_REPO" ]; then
    echo "[error] 未找到 git-filter-repo。请先安装：pip install --user git-filter-repo" >&2
    exit 1
fi

STAMP="$(date +%Y%m%d-%H%M%S)"
if [ -z "$WORK_DIR" ]; then
    WORK_DIR="/tmp/rtcl-history-purge-$STAMP"
fi
mkdir -p "$WORK_DIR"

BACKUP_BUNDLE="$WORK_DIR/rtcl-backup-$STAMP.bundle"
MIRROR_DIR="$WORK_DIR/rtcl-cleaned.git"
ORIGIN_URL="$(git remote get-url origin)"

echo ""
echo "=== [Step 1/4] 创建全量恢复备份 bundle ==="
git bundle create "$BACKUP_BUNDLE" --all
echo "  备份完成: $BACKUP_BUNDLE ($(du -sh "$BACKUP_BUNDLE" | awk '{print $1}'))"

echo ""
echo "=== [Step 2/4] 克隆隔离 mirror 仓 ==="
git clone --mirror "$REPO_ROOT" "$MIRROR_DIR"
BEFORE_SIZE="$(du -sh "$MIRROR_DIR" | awk '{print $1}')"
echo "  重写前 mirror 体积: $BEFORE_SIZE"

echo ""
echo "=== [Step 3/4] 运行 git-filter-repo 剔除目标路径 ==="
FILTER_ARGS=(--invert-paths --force)
for p in "${PURGE_PATHS[@]}"; do
    FILTER_ARGS+=(--path "$p")
done

(
    cd "$MIRROR_DIR"
    # git-filter-repo 默认会在改写完成后移除 origin 防止误推，这里显式保留备份坐标
    "$FILTER_REPO" "${FILTER_ARGS[@]}"
    git reflog expire --expire=now --all
    git gc --prune=now --aggressive
)

AFTER_SIZE="$(du -sh "$MIRROR_DIR" | awk '{print $1}')"
REMAINING="$(git -C "$MIRROR_DIR" rev-list --all --count -- "${PURGE_PATHS[@]}" 2>/dev/null || echo 0)"

echo ""
echo "=== [Step 4/4] 核验结果 ==="
echo "  重写前体积: $BEFORE_SIZE  →  重写后体积: $AFTER_SIZE"
echo "  全历史目标路径残留提交数: $REMAINING（期望 0）"
echo "  Commit 映射表: $MIRROR_DIR/filter-repo/commit-map"
echo "  灾难恢复包:   $BACKUP_BUNDLE"

if [ "$REMAINING" -ne 0 ]; then
    echo "[error] 校验失败：仍残留 $REMAINING 笔含目标路径的提交，请检查！" >&2
    exit 1
fi

cat <<EOF

==================================================================
 隔离镜像重写已成功完成（原仓与远端均未改动）！
 人工复核清单（待所有 WIP 分支收口/暂停后执行）：
==================================================================

1) 在独立临时目录检出重写后的 master 跑全门禁验证：
   git clone "$MIRROR_DIR" "$WORK_DIR/verify-checkout"
   cd "$WORK_DIR/verify-checkout"
   bash -c 'ulimit -v 8388608; cargo build --release -p rtcl-cli -j 2'
   bash judge/gates/quick-gates.sh post-purge

2) 确认无误后，从隔离镜像向远端强推（会改写所有分支 SHA）：
   cd "$MIRROR_DIR"
   git remote add origin "$ORIGIN_URL"
   git push --force --all origin
   git push --force --tags origin

3) 同步本地各 worktree / 仍在途的 WIP 分支：
   - 干净分支（master 等）：直接 git fetch origin && git reset --hard origin/master
   - 仍有未合入提交的 WIP 分支：从 "$MIRROR_DIR/filter-repo/commit-map" 查其旧
     merge-base 对应的新 SHA（<new_base>），执行：
       git rebase --onto <new_base> <old_base> <wip_branch>
   - 随后在原仓执行：git reflog expire --expire=now --all && git gc --prune=now

4) 若需回滚：使用 $BACKUP_BUNDLE 即可无损恢复全部旧 refs 与提交。
==================================================================
EOF
