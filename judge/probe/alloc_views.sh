#!/usr/bin/env bash
# P3 视图批红/绿探针：分配计数阈值（先红后绿——任务书「探针：分配计数
# 先红后绿」）。负载 = judge/probe/p3prof_loads.tcl；口径与
# alloc-profile.sh 一致（alloc-stats 计数构建 + RTCL_ALLOC_STATS）。
#
# 阈值取「基线实测 − 视图消除量」与「基线实测自身」之间，留噪声余量：
#   listparse       基线净 ~240k（find String 60k 可消除）→ 绿线 220k
#   listparse_long  基线净 ~600k（String+HeapStrBuf 120k 可消除）→ 绿线 560k
#   split           基线净 ~24.2k（find String 12k 可消除）→ 绿线 20k
#   strtrim         基线净 ~161k（trim 堆子拷贝 20k 可消除）→ 绿线 150k
# 红线断言用**净值**（总值 − startup），隔离引导噪声；负载输出值必须与
# 基线一致（漂移 = 负载不确定或行为回退，直接失败）。
#
# Usage:
#   cargo build --release -j 2 -p rtcl-cli --features alloc-stats
#   bash judge/probe/alloc_views.sh /tmp/rtcl-allocs
set -u
cd "$(dirname "$0")/../.."
RTCL="${1:-/tmp/rtcl-allocs}"
[ -x "$RTCL" ] || { echo "alloc_views: missing $RTCL (build with --features alloc-stats)" >&2; exit 2; }

allocs_of() { # load -> "allocs out"
    local out stats
    out=$(RTCL_ALLOC_STATS=1 "$RTCL" judge/probe/p3prof_loads.tcl "$1" 2>/tmp/av.$$ </dev/null)
    stats=$(grep '^ALLOC_STATS' /tmp/av.$$ | tail -1)
    rm -f /tmp/av.$$
    [ -z "$stats" ] && { echo "0 ?"; return; }
    local a
    a=$(printf '%s\n' "$stats" | awk '{for(i=1;i<=NF;i++) if ($i ~ /^allocs=/) {sub("^allocs=","",$i); print $i}}')
    printf '%s %s' "$a" "$out"
}

fail=0
check() { # label green expected_out got_net got_out
    local label=$1 green=$2 want=$3 got_net=$4 got_out=$5
    if [ "$got_out" != "$want" ]; then
        echo "DIFF  $label: output $got_out != expected $want (行为回退?)"
        fail=1
    fi
    if [ "$got_net" -lt "$green" ]; then
        echo "PASS  $label: net=$got_net allocs (< $green 绿线)"
    else
        echo "RED   $label: net=$got_net allocs (≥ $green 绿线——子串拷贝未视图化)"
        fail=1
    fi
}

read -r s startup_out <<<"$(allocs_of startup)"

for spec in "listparse 220000 588890" "listparse_long 560000 1440000" \
            "split 20000 60890" "strtrim 150000 560000"; do
    set -- $spec
    read -r a out <<<"$(allocs_of "$1")"
    check "$1" "$2" "$3" "$((a - s))" "$out"
done

if [ "$fail" = 0 ]; then
    echo "alloc_views: GREEN (全部子串拷贝面已视图化)"
else
    echo "alloc_views: RED"
    exit 1
fi
