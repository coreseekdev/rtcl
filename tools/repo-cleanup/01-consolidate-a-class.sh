#!/usr/bin/env bash
# 01-consolidate-a-class.sh
#
# 将 master 仓根 A 类临时文件做资产归位 + 清理，并加固 .gitignore。
# 默认 --dry-run（只打印计划，不改动工作树）；显式传 --apply 才落地修改。
#
# 用法：
#   bash tools/repo-cleanup/01-consolidate-a-class.sh            # 仅预览（默认）
#   bash tools/repo-cleanup/01-consolidate-a-class.sh --apply    # 在干净 master 上落地
#
# 资产判定摘要（22 个已跟踪 A 类 + 2 个本地未跟踪）：
#   1. 固化 2 份正式回归资产：
#      - judge/crash-probes/c41_depth_channels.tcl
#        （整合 fb_b01/fb_catch/fb_eval/fb_nseval/fb_unknown/fb_uplevel 的多通道递归防线）
#      - judge/probes/uplevel_result_survival.tcl
#        （整合 p9g/p9h/p9i/p10 的 uplevel 返回值防 namespace delete / rename 别名污染钉形）
#   2. 删除 22 个仓根已跟踪临时文件（含已被 c39_recursion_forms.tcl 100% 覆盖的 c39e/c39p
#      及 8 个纯日志/转储文件 @, b01*.txt, fbout.txt, p9.txt, p9o.txt）。
#   3. 删除 2 个本地未跟踪残留（sk.tcl, -__bogus_option__/）。
#   4. 加固 .gitignore：/target/ -> **/target/，追加 apps/rtcl-tk-app/.nsh/。

set -euo pipefail

APPLY=0
if [ "${1:-}" = "--apply" ]; then
    APPLY=1
elif [ -n "${1:-}" ] && [ "${1:-}" != "--dry-run" ]; then
    echo "Usage: $0 [--dry-run|--apply]" >&2
    exit 2
fi

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$REPO_ROOT"

A_CLASS_FILES=(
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

UNTRACKED_FILES=(
    "sk.tcl"
)
UNTRACKED_DIRS=(
    "-__bogus_option__"
)

cur_branch="$(git symbolic-ref --short HEAD 2>/dev/null || echo DETACHED)"
echo "[info] repo:   $REPO_ROOT"
echo "[info] branch: $cur_branch"
echo "[info] mode:   $([ "$APPLY" -eq 1 ] && echo APPLY || echo DRY-RUN)"

if [ "$APPLY" -eq 1 ]; then
    if [ "$cur_branch" != "master" ]; then
        echo "[abort] --apply 必须在 master 分支上执行（当前：$cur_branch）。" >&2
        echo "        若主仓正被其他 WIP 分支占用，请先开临时 worktree：" >&2
        echo "        git worktree add /tmp/rtcl-cleanup-a master" >&2
        exit 1
    fi
    if ! git diff --quiet || ! git diff --cached --quiet; then
        echo "[abort] 工作树存在未提交改动，拒绝在脏树上执行 --apply。" >&2
        git status -sb >&2
        exit 1
    fi
fi

# ── 1. 固化两份新资产 ────────────────────────────────────────────────────

write_c41_probe() {
    cat <<'EOF'
# crash-probe: c41 multi-channel recursion depth limit (catch / eval / uplevel /
# namespace eval / ::unknown).
#
# 整合自深度记账批遗留草稿（fb_b01/fb_catch/fb_eval/fb_nseval/fb_unknown/
# fb_uplevel）：覆盖 proc 之外经由 catch、eval、uplevel、namespace eval 与
# ::unknown 触发的深层递归，确保在默认 recursionlimit 下稳定抛出可捕获的
# "too many nested evaluations" 而非触发原生栈溢出。

proc chk_limit {label script} {
    set c [catch {uplevel 1 $script} m]
    if {$c == 1 && [string match "too many nested evaluations*" $m]} {
        puts "ok $label"
    } else {
        puts "FAIL $label: c=$c m=[string range $m 0 60]"
        exit 1
    }
}

proc R_catch {n} {
    if {$n <= 0} { return 0 }
    if {[catch {R_catch [expr {$n - 1}]} m]} {
        error $m
    }
    return $m
}
chk_limit catch-recur {R_catch 5000}

proc R_eval {n} {
    if {$n <= 0} { return 0 }
    eval [list R_eval [expr {$n - 1}]]
}
chk_limit eval-recur {R_eval 5000}

proc R_uplevel {n} {
    if {$n <= 0} { return 0 }
    uplevel 1 [list R_uplevel [expr {$n - 1}]]
}
chk_limit uplevel-recur {R_uplevel 5000}

proc R_nseval {n} {
    if {$n <= 0} { return 0 }
    namespace eval ::c41_ns_$n {}
    namespace delete ::c41_ns_$n
    R_nseval [expr {$n - 1}]
}
chk_limit nseval-recur {R_nseval 5000}

proc ::c41_unknown_test {} {
    rename ::unknown ::c41_orig_unknown
    proc ::unknown {args} {
        set n [llength $args]
        if {$n > 5000} { error "unexpectedly deep" }
        ::unknown {*}$args x
    }
    set c [catch {::unknown 0} m]
    rename ::unknown {}
    rename ::c41_orig_unknown ::unknown
    if {$c == 1 && [string match "too many nested evaluations*" $m]} {
        puts "ok unknown-recur"
    } else {
        puts "FAIL unknown-recur: c=$c m=[string range $m 0 60]"
        exit 1
    }
}
::c41_unknown_test
EOF
}

write_uplevel_probe() {
    cat <<'EOF'
# probe: uplevel_result_survival — uplevel 1 返回值在后续读取/别名拷贝与
# 同帧内命令 rename 之后保持内容与长度完好（整合自 p9g/p9h/p9i/p10 调试切片，
# 归因 c622dd8 布局依赖别名回归防线）。

proc test_uplevel_nsdel {script} {
    set r2 [uplevel 1 $script]
    set r2x $r2
    puts "nsdel: r2=<$r2> r2x=<$r2x> len=[string length $r2]"
    set c [catch {uplevel 1 $script} r]
    puts "nsdel-again: c=$c has_err=[expr {$r ne {}}]"
}
namespace eval ::uplevel_surv_ns {}
set ::uplevel_surv_ns::v 1
test_uplevel_nsdel {namespace delete ::uplevel_surv_ns}

proc test_uplevel_rename {script} {
    set r2 [uplevel 1 $script]
    rename incr ::uplevel_surv_incr_old
    set out "rename: r2=<$r2> len=[string length $r2]"
    rename ::uplevel_surv_incr_old incr
    puts $out
}
test_uplevel_rename {incr ::uplevel_surv_zz 5}
EOF
}

echo ""
echo "=== [1/4] 固化 A 类有效回归资产 ==="
echo "  + judge/crash-probes/c41_depth_channels.tcl"
echo "  + judge/probes/uplevel_result_survival.tcl"
if [ "$APPLY" -eq 1 ]; then
    write_c41_probe > judge/crash-probes/c41_depth_channels.tcl
    write_uplevel_probe > judge/probes/uplevel_result_survival.tcl
    git add judge/crash-probes/c41_depth_channels.tcl judge/probes/uplevel_result_survival.tcl
fi

echo ""
echo "=== [2/4] 移除仓根 22 个已跟踪临时文件 ==="
present_a=()
for f in "${A_CLASS_FILES[@]}"; do
    if git ls-files --error-unmatch -- "$f" >/dev/null 2>&1; then
        present_a+=("$f")
        echo "  git rm -- $f"
    fi
done
if [ "$APPLY" -eq 1 ] && [ "${#present_a[@]}" -gt 0 ]; then
    git rm -f -- "${present_a[@]}"
fi

echo ""
echo "=== [3/4] 清理本地未跟踪残留 ==="
for f in "${UNTRACKED_FILES[@]}"; do
    if [ -e "$f" ]; then
        echo "  rm -f -- $f"
        [ "$APPLY" -eq 1 ] && rm -f -- "$f"
    fi
done
for d in "${UNTRACKED_DIRS[@]}"; do
    if [ -d "$d" ]; then
        echo "  rmdir -- $d"
        [ "$APPLY" -eq 1 ] && rmdir -- "$d"
    fi
done

echo ""
echo "=== [4/4] 加固 .gitignore（防 B/C 类 target/ 与 .nsh/ 再度误入库）==="
echo "  - 将 /target/ 改为 **/target/"
echo "  - 若缺失则追加 apps/rtcl-tk-app/.nsh/"
if [ "$APPLY" -eq 1 ]; then
    python3 - <<'PY'
p = ".gitignore"
txt = open(p, "r", encoding="utf-8").read()
txt = txt.replace("\n/target/\n", "\n**/target/\n")
if "apps/rtcl-tk-app/.nsh/" not in txt:
    if not txt.endswith("\n"):
        txt += "\n"
    txt += "apps/rtcl-tk-app/.nsh/\n"
open(p, "w", encoding="utf-8").write(txt)
PY
    git add .gitignore
fi

echo ""
if [ "$APPLY" -eq 0 ]; then
    echo "[dry-run] 未做任何修改。确认无误后在干净 master 上加 --apply 执行。"
else
    echo "[done] 已暂存全部改动。建议依次执行："
    echo "  bash judge/crash-gate.sh"
    echo "  diff -u <(.refer/tcl910/inst/bin/tclsh9.1 judge/probes/uplevel_result_survival.tcl) <(./target/release/rtcl -f judge/probes/uplevel_result_survival.tcl)"
    echo "  bash judge/gates/quick-gates.sh cleanup-a"
    echo "  git commit -m 'chore: 清理仓根临时文件、固化两份回归探针并加固 .gitignore'"
fi
