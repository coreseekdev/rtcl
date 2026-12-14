# P3 表示层共享（offset+len 子串视图）行为钉形：视图化只改表示，不改
# 字节面。下列输出与 oracle 逐字节对拍——解析面（裸词/花括号/引号/反斜
# 杠/Unicode）、string range/index/trim 边界、split 片、视图经 set/args/
# list 传递、视图上 append（物化）、char_len 走查（多字节视图）。
proc lp {s} {
    set acc {}
    foreach e $s { lappend acc $e }
    return [join $acc ","]
}
# 解析面：每类元素形态逐一钉字节
puts "bare<<[lp {a b c}]>>"
puts "brace<<[lp {{a b} {c} x{y}z {  }}]>>"
puts "quote<<[lp {"q s" plain "with \"esc\""}]>>"
puts "bslash<<[lp {a\tb c\nd {e\f} \\n}]>>"
puts "unicode<<[lp {你好 世界 x}]>>"
puts "empty<<[lp {}]>>|[llength { }]|[string length [lindex {{ } x} 0]]>>"
# 视图传播：set / 参数 / list / concat 后字节不变
set src {alpha beta gamma}
set a [lindex $src 1]
set b $a
puts "prop<<$b>>|[string length $b]|$b eq beta"
puts "idx<<[lindex $src end]>>|[lrange $src 0 end]|[llength $src]"
# string range / index / trim 边界（ASCII + 多字节 + clamp）
set u "hello 你好世界 end"
puts "range<<[string range $u 6 9]>>|[string range $u 0 4]>>|[string range $u 100 200]>>"
puts "range<<[string range $u end-3 end]>>|[string range $u 5 5]>>|[string range $u -1 2]>>"
puts "index<<[string index $u 6]>>|[string index $u end]>>|[string index $u 99]>>"
set padded "   trim me please   "
set tv [string trim $padded]
puts "trim<<$tv>>|[string trim $u]|<<[string trimleft $u]>>|<<[string trimright $u]>>"
# split 片字节面
set sp [split "a,,b,:c" ",:"]
puts "split<<$sp>>|[llength $sp]|<<[split "one" ""]>>"
# 视图上的 append（写时物化）与再读
set v [lindex {first_element_value second_element} 0]
append v "_suffix_added"
puts "append<<$v>>|[string length $v]"
# 视图上的数值解析（int rep 触发）与还原
set n [lindex {42 43} 0]
puts "num<<[incr n]>>|$n|<<[expr {$n + 1}]>>"
# 视图元素再序列化（list rep 保留 vs 串形化）
puts "relist<<[list $a $b]|$src>>"
puts "dup<<[lindex [lrange $src 1 1] 0]>>"
# char_len 走查（多字节视图：D4 缓存面）
set zh "你好世界测试字符串"
puts "cl<<[string length [string range $zh 2 5]]>>|[string length $zh]>>"
