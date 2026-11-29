# crash-probe: unbounded nested `eval` (C39 §3.5 post-tree-deletion face).
#
# 纯 eval 嵌套历史上无层数门（树走查的 call_depth 门对 eval 不增
# 层——从未 fire），深套只能死在栈溢出（native abort / wasm trap =
# 实例不可用）。步骤 6e 树删除 + §3.5 合一记账后：proc 帧 + eval 层
# 共享 recursionlimit（tclsh 同款单一层数），深套命中 catchable 的
# too many nested evaluations。tclsh 9.1.0 逐字节钉形（2026-11-29）。
set s {puts done}
set i 0
while {$i < 5000} {set s "eval {$s}"; incr i}
if {[catch {eval $s} m]} {
    if {[string match "too many nested evaluations*" $m]} {
        puts "ok c40-eval-nesting"
    } else {
        puts "FAIL c40: wrong message [string range $m 0 60]"
        exit 1
    }
} else {
    puts "FAIL c40: nested eval did not hit the limit"
    exit 1
}
