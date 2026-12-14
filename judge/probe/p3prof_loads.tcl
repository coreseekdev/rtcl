# P3 表示层共享批的分配剖析负载（judge/probe/alloc-profile.sh 驱动）。
# 纯内算负载：无时钟/无 IO/无随机——同一二进制重复跑计数稳定。
# 每个 case 结束打印一行哨兵，便于按窗截取（stderr 的 ALLOC_STATS 是
# 进程级累计——剖析口径 = 整进程计数，负载间用独立进程隔离）。

# p3:listparse —— 大列表**单次全量解析**（foreach 触发 parse_elements：
# 每元素 1-2 次分配——find_element 的 String + 元素 Value 落
# HeapStrBuf/内联；视图批后 ≈ 0）。注意不要写 `lindex $l $i` 循环：
# rtcl 的 lindex 对串形列表每调用全量重解析（O(N²)，rep 不回写）——
# 任务书外发现，judge/probe/alloc-profile.sh 注记录，不在本批修。
proc p3_listparse {} {
    set n 60000
    set parts {}
    for {set i 0} {$i < $n} {incr i} { lappend parts elem_$i }
    set l [join $parts " "]
    set acc 0
    foreach e $l { incr acc [string length $e] }
    return $acc
}

# p3:listparse_long —— 同 listparse 但元素 26B（>16B：解析多一次
# HeapStrBuf 载荷分配——视图批的双消除面）。
proc p3_listparse_long {} {
    set n 60000
    set parts {}
    for {set i 0} {$i < $n} {incr i} {
        lappend parts "element_value_[format %05d $i]_tail"
    }
    set l [join $parts " "]
    set acc 0
    foreach e $l { incr acc [string length $e] }
    return $acc
}

# p3:strrange —— string range 循环（每次 1 次子串拷贝 + char_len 走查）。
proc p3_strrange {} {
    set base "hello_world_tcl91_benchmark_padding_for_heap_str_buffer"
    set acc 0
    for {set i 0} {$i < 20000} {incr i} {
        incr acc [string length [string range $base 7 21]]
    }
    return $acc
}

# p3:strtrim —— trim 族（前后缀裁剪子串拷贝）。源 = 字面量（const
# pool → 精确堆缓冲 → 冻结一次全程视图）。subst/format 拼接形源是
# append 缓冲（cap != len）——trim 单片形走冻结拷贝无净收益（1 次拷贝
# ≈ 1 次片拷贝），不在本负载口径内。
proc p3_strtrim {} {
    set acc 0
    for {set i 0} {$i < 20000} {incr i} {
        incr acc [string length [string trim "   pad_trim_me_value_00000_tail   "]]
    }
    return $acc
}

# p3:dictset —— dict set 循环（键 String 分配 + 值 Value）。
proc p3_dictset {} {
    set d {}
    for {set i 0} {$i < 10000} {incr i} { dict set d k$i $i }
    set s 0
    dict for {k v} $d { incr s $v }
    return $s
}

# p3:foreach —— foreach 遍历（列表 rep 元素 Value 引用）。
proc p3_foreach {} {
    set l {}
    for {set i 0} {$i < 30000} {incr i} { lappend l $i }
    set s 0
    foreach v $l { incr s $v }
    return $s
}

# p3:argswrap —— proc args 规范列表包装（canonical-list 分配）。
proc awrap {args} { lindex $args 1 }
proc p3_args {} {
    set r 0
    for {set i 0} {$i < 20000} {incr i} { set r [awrap -k $i] }
    return $r
}

# p3:split —— split 产 N 片（片刻意 >16B：短片是内联拷贝零载荷分配，
# 无视图收益面；长片今日每片一次 HeapStrBuf 拷贝——视图批以一次冻结
# 拷贝替代）。源 = append 拼接形（cap != len → 走冻结拷贝路径）。
proc p3_split {} {
    set s ""
    for {set i 0} {$i < 12000} {incr i} { append s "piece_value_[format %05d $i]:" }
    set parts [split $s ":"]
    set acc 0
    foreach p $parts { incr acc [string length $p] }
    return $acc
}

# p3:lrange —— 大列表切中段（元素经 rep 或 parse 产出）。
proc p3_lrange {} {
    set l {}
    for {set i 0} {$i < 40000} {incr i} { lappend l item_$i }
    set mid [lrange $l 10000 29999]
    set acc 0
    foreach m $mid { incr acc 1 }
    return $acc
}

set which [lindex $argv 0]
switch -- $which {
    startup      { exit 0 }
    listparse    { puts [p3_listparse] }
    listparse_long { puts [p3_listparse_long] }
    strrange     { puts [p3_strrange] }
    strtrim      { puts [p3_strtrim] }
    dictset      { puts [p3_dictset] }
    foreach      { puts [p3_foreach] }
    argswrap     { puts [p3_args] }
    split        { puts [p3_split] }
    lrange       { puts [p3_lrange] }
    default      { puts "unknown load: $which"; exit 2 }
}
