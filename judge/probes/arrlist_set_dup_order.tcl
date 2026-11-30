# arrlist 批钉形②：array set 重复键覆盖序 + 错误形状（oracle 逐字节）。
# 重复键：后值胜、序取首现位（Tcl 哈希序重放以首现插入史为准）；批
# 径（无 trace 直插）与逐对慢径在覆盖语义上同形。
# 重复键：后值胜
array set b {x 1 y 2 x 3}
puts [array get b]
puts [array size b]
# 重复键 + 新键交错
array set b {y 9 w 4 y 8 z 5 y 7}
puts [array get b]
puts [array size b]
# 覆盖既有数组元素
array set c {a 1}
array set c {a 2 b 3}
puts [array get c]
# unset 后重建（键取新位）
array set d {p 1 q 2 r 3}
unset d(p)
array set d {p 9}
puts [array get d]
# 标量宿主（首对报错、无落对）
set s 5
if {[catch {array set s {k1 v1 k2 v2}} msg]} { puts "ERR: $msg" } else { puts "NOERR" }
puts [info exists s]
# 空对列表：缺席变量建空数组
catch {unset e}
array set e {}
puts "exists=[info exists e] size=[array size e]"
# :: 限定名批径
array set ::g_arr {q 1 r 2}
puts [array get ::g_arr]
puts [array get g_arr]
