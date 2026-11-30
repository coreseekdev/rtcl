# D-39① traceev 批钉形 2（oracle tclsh9.1 逐字节，2026-11-30）：
# trace 态 builtin 分派的 per-invocation 事件面——enter/leave（p7）、
# enter+enterstep 交织（内层 eval 既作外层步又作调用，p13）、proc↔
# builtin 跨键序（enterstep 最外层键先、leavestep 最内层键先 + 链式
# 进位，p9）——字节码分派站点与树走查同经 invoke_builtin_traced。
set ::log {}
trace add execution eval enter {apply {{c op} {lappend ::log "E:$c:$op"}}}
trace add execution eval leave {apply {{c r code op} {lappend ::log "L:$c:$code:$r:$op"}}}
set r [eval {set a 1; expr {1+2}}]
puts "r=$r"
foreach e $::log {puts "  <$e>"}
set ::log {}
trace add execution eval enterstep {apply {{c op} {lappend ::log "step:$c"}}}
catch {eval {set a 1; eval {set b 2}}}
foreach e $::log {puts "  <$e>"}
set ::log {}
trace remove execution eval enter {apply {{c op} {lappend ::log "E:$c:$op"}}}
trace remove execution eval leave {apply {{c r code op} {lappend ::log "L:$c:$code:$r:$op"}}}
# p9 形：traced proc foo 含 traced eval——跨键序 + 链式（E-leave 的
# 回调返回喂 F-leave 的 result 实参）
proc foo {} {eval {set x 1}}
trace add execution foo enterstep {apply {{c op} {lappend ::log "F-ent:$c"}}}
trace add execution foo leavestep {apply {{c r code op} {lappend ::log "F-leave:$c:$code"}}}
trace add execution eval leavestep {apply {{c code res op} {lappend ::log "E-leave:$c:$code"}}}
foo
foreach e $::log {puts "  <$e>"}
