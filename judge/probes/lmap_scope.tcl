# lmap 体作用域 quirk（BASELINE f000137 定性遗留）复核钉形（2026-11-29）。
# ce1d9fc 复核关闭四形状 + f000137 原形（体读外层局部）：本文件对
# tclsh9.1 逐字节 SAME 为过门条件——编译侧 has_foreach 排除后分歧源
# 结构性消失，此文件是回归锚（若再现 can't read n / 体外可见翻车即红）。
# shape1: proc 内 lmap 体读外层局部（f000137 原形）
proc p1 {} { set n 5; set r [lmap i {1 2 3} {set n}]; return $r }
puts [p1]
# shape2: 体写变量体外可见
proc p2 {} { set out {}; lmap i {1 2 3} {append out $i}; return $out }
puts [p2]
# shape3: 双变量列表
proc p3 {} { set r [lmap {a b} {1 2 3 4} {list $a $b}]; return $r }
puts [p3]
# shape4: 体读全局（:: 限定）
set g 7
proc p4 {} { set r [lmap i {1 2} {expr {$i + $::g}}]; return $r }
puts [p4]
# shape5: 顶层 lmap 体读同层局部
set n 9
puts [lmap i {1 2} {set n}]
# shape6: proc 内 foreach 体包 lmap，内层体读外层迭代变量
proc p6 {} { set r {}; foreach n {1 2 3} { lappend r [lmap j {10 20} {expr {$j + $n}}] }; return $r }
puts [p6]
# shape7: 嵌套 lmap，内层体读外层迭代变量
puts [lmap n {1 2 3} {lmap j {10 20} {expr {$j + $n}}}]
# shape8: 体多命令 + 中间结果（求值序/收结果面）
puts [lmap i {1 2 3} {set y [expr {$i*2}]; expr {$y+1}}]
