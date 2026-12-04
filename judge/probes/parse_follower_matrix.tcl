# Probe: subst 扫描逐命令尾随检查 + {*} 展开标记 + 续行（a10 族钉形
# ——tclParse.c:270-298/344-357 移植）。
foreach p [list \
 {set x [list {a}[string length q]]} \
 {set x [list "a"[string length q]]} \
 {set x [list {a}$b]} \
 {set x [list {a}]} \
 {set x [list {a}\
q]} \
 {set x [list {a};]} \
 {set x [list {a} } \
 {set x [list a\
{b]}] ; set x} \
 {set x [list {a}b]} \
 {set x [concat {*}[list a b] c]} \
 {set x [concat {*}$undefinedvar]} \
] { if {[catch $p m]} {puts "ERR|$m"} else {puts "OK|<$x>"} }
