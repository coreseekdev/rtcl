# D-39① traceev 批钉形 3（oracle tclsh9.1 逐字节，2026-11-30）：
# 同键多帧**去重**——每步每键一批（递归 traced proc p10、嵌套同键
# eval p11、dup-mixed 键序 p15）；leavestep 实参形
# (cmdtext, code, result, op)（p8b）与流程完成码（error=1 msg /
# break=3 空 / return 命令=2，p8）。
set ::log {}
trace add execution eval leavestep {apply {{args} {lappend ::log $args}}}
catch {eval {set a 1; error boom}}
catch {eval {break}}
catch {eval {return retv}}
foreach e $::log {puts "  <$e>"}
set ::log {}
proc r {n} {incr ::dummy; if {$n > 0} {r [expr {$n-1}]}}
trace add execution r enterstep {apply {{c op} {lappend ::log "R:$c"}}}
r 2
puts "recursion count=[llength $::log]"
foreach e $::log {puts "  <$e>"}
set ::log {}
trace add execution eval enterstep {apply {{c op} {lappend ::log "E:$c"}}}
eval {eval {set deep 1}}
puts "nested count=[llength $::log]"
foreach e $::log {puts "  <$e>"}
set ::log {}
proc foo2 {} {eval {set z 1}}
trace add execution foo2 enterstep {apply {{c op} {lappend ::log "F:$c"}}}
eval {foo2}
foreach e $::log {puts "  <$e>"}
