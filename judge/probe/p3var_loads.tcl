# 变量面分配负载（P3 阶段 2「VarMap Rc 键」核验口径，specs/P3-REPR-SHARING.md §6.4）。
# 纯内算、确定性；分配剖析用法同 alloc-profile.sh（计数构建 + RTCL_ALLOC_STATS）。
#
# 定名数组访问（v3 微实验形态）已零额外分配——SlotKey 内联/key-adopt 既有
# 批覆盖；动态下标残余 ~4/元素为扁平名 concat 临时 + 元素键串（编译/求值
# 面，PERFARCH #3/#6 占面，本批边界外）。

# p3:arrw —— 动态下标数组元素写读循环（键 = 整数下标串）。
proc p3_arrw {} {
    set acc 0
    for {set i 0} {$i < 20000} {incr i} {
        set a($i) $i
        incr acc $a($i)
    }
    return $acc
}

# p3:scal —— 动态名标量变量写读循环。
proc p3_scal {} {
    set acc 0
    for {set i 0} {$i < 20000} {incr i} {
        set v$i $i
        incr acc [set v$i]
    }
    return $acc
}

# p3:proclocal —— proc 局部变量密集建名（帧表插入）。
proc lp1 {n} {
    set acc 0
    for {set i 0} {$i < $n} {incr i} {
        set x$i $i
        incr acc [set x$i]
    }
    return $acc
}
proc p3_proclocal {} { lp1 20000 }

# p3:arrfixed —— 定名数组访问对照（预期零额外分配——既有批钉形）。
proc p3_arrfixed {} {
    set acc 0
    for {set i 0} {$i < 20000} {incr i} {
        set a(fixed) 5
        incr acc $a(fixed)
    }
    return $acc
}

set which [lindex $argv 0]
switch -- $which {
    arrw      { puts [p3_arrw] }
    scal      { puts [p3_scal] }
    proclocal { puts [p3_proclocal] }
    arrfixed  { puts [p3_arrfixed] }
    default   { puts "unknown: $which"; exit 2 }
}
