# arrlist 批钉形③：80k 元素构造面往返（oracle 逐字节）——
# array get 全序列（160k 元素列表串形）、array set 回填、CRC/size
# 校验、再往返回环。rtcl 侧批径（get 借用域装配 / set 整批直插）与
# oracle 的哈希序重放逐字节比对。
set lst {}
for {set i 0} {$i < 80000} {incr i} { lappend lst k$i v$i }
array set a $lst
set got [array get a]
puts "size=[array size a]"
puts "len=[string length $got]"
puts "crc=[zlib crc32 $got]"
# 往返：get → set 回填新数组 → 再 get 同环
unset -nocomplain b
array set b $got
set got2 [array get b]
puts "rt-size=[array size b]"
puts "rt-len=[string length $got2]"
puts "rt-crc=[zlib crc32 $got2]"
puts "same=[expr {$got2 eq $got}]"
# 往返二跳（proc 局部域）：frame 域批径 get/set
proc local_rt {} {
    for {set i 0} {$i < 30000} {incr i} { set t(p$i) q$i }
    set out [array get t]
    unset t
    array set t $out
    set back [array get t]
    return "lsz=[array size t] len=[string length $back] crc=[zlib crc32 $back]"
}
puts [local_rt]
# 覆盖面：批径覆写 2 万元素后 size/CRC
set i 0
foreach {k v} $got {
    if {$i % 4 == 0} { set b($k) OVER$i }
    incr i
    if {$i >= 80000} { break }
}
set got3 [array get b]
puts "ov-size=[array size b]"
puts "ov-len=[string length $got3]"
puts "ov-crc=[zlib crc32 $got3]"
