#!/usr/bin/env bash
# differential sweep: default VM (cached/fused) vs diagnostic VM (RTCL_DIAG=1,
# same bytecode engine, uncached/unfused). Every probe must agree byte-exactly
# between the two runs — the standing gate for executor/compiler changes.
# Excluded: pw/pw2/bnprobe2/objmech/objsec/objtime/objquad (interactive/
# wall-clock perf scripts; see git history).
# The diagnostic arm is selected by the RTCL_DIAG env var (CLI keeps the
# tclsh argv contract, no flag); probes must not echo RTCL_DIAG itself.
set -u
cd "$(dirname "$0")/.."
export LC_ALL=C.utf8  # 引擎窗编码钉定（同 run.sh/probes 门——locale 泄漏防墙）
RTCL=${RTCL:-./target/release/rtcl}
diffs=0
ta=$(mktemp)
te=$(mktemp)
trap 'rm -f "$ta" "$te"' EXIT
for f in judge/probes/*.tcl; do
    b=$(basename "$f" .tcl)
    case "$b" in
        # bn14 故意 `1 << 99999999` 双引擎 >15s 挂死（空转探针，
        # probes 门已覆盖）；sweep 双跑 2×120s 纯耗时不产生新信息。
        pw|pw2|bn14|bnprobe2|objmech|objsec|objtime|objquad) continue;;
    esac
    # 双臂 stdin </dev/null：探针面含 stdin 读语义（X13 后 chan copy
    # stdin→stdout = oracle 的同步读到 EOF 律）时，继承的 stdin 永不
    # EOF = 挂；harness 决定论化（oracle 侧等价 face 由探针自身面承
    # 载，重定向不引入差分）。
    { timeout 120 "$RTCL" "$f" </dev/null 2>&1; printf '\nEXIT=%d\n' "$?"; } > "$ta"
    # uutils timeout 不受裸 VAR=val 前缀（execvp 失败 exit 127）——
    # env(1) 承载旋钮；旋钮对脚本面已由 env() 的 RTCL_* 遮蔽规则差分
    # 隔离（misc.rs is_impl_knob），$env(*) 两臂同视。
    { timeout 120 env RTCL_DIAG=1 "$RTCL" "$f" </dev/null 2>&1; printf '\nEXIT=%d\n' "$?"; } > "$te"
    if ! cmp -s "$ta" "$te"; then
        echo "DIFF: $b"
        diffs=$((diffs+1))
    fi
done
echo "sweep: total-diffs: $diffs"
[ "$diffs" -eq 0 ]
