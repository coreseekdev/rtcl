#!/usr/bin/env bash
# P3 表示层共享批：分配剖析驱动（约束③ bench-compare 的分配面补充）。
#
# 口径：alloc-stats 计数分配器构建（cargo build --release -p rtcl-cli
# --features alloc-stats）——每个负载独立进程，stderr 取 ALLOC_STATS
# 一行（整进程累计），负载值由 stdout 校验（前后两轮必须同值，漂移
# = 负载不确定或行为回退）。对照基线扣启动（startup 行）后按负载
# 摊薄。配套负载：judge/probe/p3prof_loads.tcl。
#
# Usage:
#   cargo build --release -j 2 -p rtcl-cli --features alloc-stats
#   cp target/release/rtcl /tmp/rtcl-allocs
#   bash judge/probe/alloc-profile.sh /tmp/rtcl-allocs [label]
set -u
cd "$(dirname "$0")/../.."
RTCL="${1:-/tmp/rtcl-allocs}"
LABEL="${2:-allocs}"
[ -x "$RTCL" ] || { echo "alloc-profile: missing $RTCL" >&2; exit 2; }

LOADS="startup listparse strrange strtrim dictset foreach argswrap split lrange"

printf '%-12s %14s %14s %14s %12s %12s\n' load allocs allocKB peakKB "le16" "le32"
for l in $LOADS; do
    out=$(RTCL_ALLOC_STATS=1 "$RTCL" judge/probe/p3prof_loads.tcl "$l" 2>/tmp/p3prof.err.$$ </dev/null)
    stats=$(grep '^ALLOC_STATS' /tmp/p3prof.err.$$ | tail -1)
    if [ -z "$stats" ]; then
        printf '%-12s %14s\n' "$l" "(no RTCL_ALLOC_STATS — counting allocator build required)"
        continue
    fi
    # ALLOC_STATS 字段序固定：allocs= / alloc_bytes= / deallocs= /
    # dealloc_bytes= / reallocs= / peak_bytes= / buckets=[..]。空格分词
    # 直取（sed 的贪婪 .* 在多数字段上会错切）。
    allocs=$(printf '%s\n' "$stats" | awk '{for(i=1;i<=NF;i++) if ($i ~ /^allocs=/) {sub("^allocs=","",$i); print $i}}')
    bytes=$(printf '%s\n' "$stats" | awk '{for(i=1;i<=NF;i++) if ($i ~ /^alloc_bytes=/) {sub("^alloc_bytes=","",$i); print $i}}')
    peak=$(printf '%s\n' "$stats" | awk '{for(i=1;i<=NF;i++) if ($i ~ /^peak_bytes=/) {sub("^peak_bytes=","",$i); print $i}}')
    b16=$(printf '%s\n' "$stats" | sed 's/.*<=16:\([0-9]*\).*/\1/')
    b32=$(printf '%s\n' "$stats" | sed 's/.*<=32:\([0-9]*\).*/\1/')
    printf '%-12s %14s %14s %14s %12s %12s   out=%s\n' "$l" "$allocs" \
        "$((bytes / 1024))" "$((peak / 1024))" "$b16" "$b32" "$out"
done
rm -f /tmp/p3prof.err.$$
