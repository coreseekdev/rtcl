# arrlist 批钉形①：array get 序（oracle 逐字节）——跨 Tcl 桶 rebuild
# 边界（条目数 12/48/192 触发 ×4 重建）、删除后重建键取新位、模式过
# 滤保序。rtcl 侧由 tcl_order 平链重放（arr-list 批改形后序语义不变）。
proc show {name} {
    upvar 1 $name a
    puts [array get a]
}
# 30 键：跨 12 与（未到）48 两档 rebuild 形
array set a {}
for {set i 0} {$i < 30} {incr i} { set a(k$i) v$i }
show a
# 删除后重建（重建键取新桶位）
unset a(k3)
set a(k3) NEW
show a
# 覆盖写不动序位（纯 re-set）
set a(k7) OVER
show a
# 小表（桶 4 档）+ 符号/数字形键
array set b {x 1 y 2 z 3 1 4 -2 5}
show b
# 模式过滤（保序）
puts [array get a k1]
puts [array get a *5]
puts [array get b *]
# proc 局部数组同形（frame 域批径）
proc local_order {} {
    for {set i 0} {$i < 25} {incr i} { set t(m$i) n$i }
    set out [array get t]
    unset t
    array set t $out
    return [array get t]
}
puts [local_order]
