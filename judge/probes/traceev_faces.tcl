# D-39① traceev 批钉形 4（oracle tclsh9.1 逐字节，2026-11-30）：
# 各脚本实参面——catch（p5 catch 半）、while 体每迭代（条件不发，p6）、
# for 的 start/body/next 各迭代一步（p12）、apply 体（p12）、uplevel
# （p6）；与既有 proc 链序钉形共存：proc 双 enterstep 记录（最新先）
# + builtin 面同时在册（eval 双 leavestep 注册序最旧先 + 链式进位，
# p14 形换平词命令）。
proc cb {args} {lappend ::log [info level 0]}
set ::log {}
trace add execution catch enterstep cb
catch {set a 1; error boom}
puts "catch steps=[llength $::log]"
foreach e $::log {puts "  <$e>"}
set ::log {}
trace add execution while enterstep cb
set i 0
while {$i < 2} {incr i; set y $i}
puts "while steps=[llength $::log]"
foreach e $::log {puts "  <$e>"}
set ::log {}
trace add execution for enterstep cb
set s {}
for {set i 0} {$i < 2} {incr i} {append s $i}
puts "for steps=[llength $::log]"
foreach e $::log {puts "  <$e>"}
set ::log {}
trace add execution apply enterstep cb
apply {{} {set x 1; set y 2}}
puts "apply steps=[llength $::log]"
foreach e $::log {puts "  <$e>"}
set ::log {}
trace add execution uplevel enterstep cb
uplevel #0 {set u1 1; set u2 2}
puts "uplevel steps=[llength $::log]"
foreach e $::log {puts "  <$e>"}
# 共存面：proc 双记录（enterstep 最新先）+ eval 双 leavestep（最旧先
# + 链式）；两键同时在册，跨键序不破既有矩阵
set ::log {}
trace remove execution catch enterstep cb
trace remove execution while enterstep cb
trace remove execution for enterstep cb
trace remove execution apply enterstep cb
trace remove execution uplevel enterstep cb
proc pz2 {} {set k 3}
trace add execution pz2 enterstep {apply {{c op} {lappend ::log "P1:$c"}}}
trace add execution pz2 enterstep {apply {{c op} {lappend ::log "P2:$c"}}}
trace add execution eval leavestep {apply {{c code res op} {lappend ::log "A:$c:$code:$res"; return RA}}}
trace add execution eval leavestep {apply {{c code res op} {lappend ::log "B:$c:$code:$res"; return RB}}}
set r [eval {pz2}]
puts "r=$r"
foreach e $::log {puts "  <$e>"}
# ── D-39① ensstep 批补钉（2026-11-30）：p14 共存面换 ensemble 平词命令
# （原批避用该形——ensemble 步双发在案）。proc 双 enterstep 记录 + eval
# 双 leavestep + 体命令为 string（ensemble）：每步批 = proc 键双发（原词
# 形 + 改写形各一，注册序最新先）+ eval 键不推；end 反序 + 链式进位。
# p5 对应面同址：namespace eval 的改写形（::tcl::namespace::eval）在
# eval 键步栈照发。
set ::log {}
proc pe2 {} {string toupper ab}
trace add execution pe2 enterstep {apply {{c op} {lappend ::log "P1:$c"}}}
trace add execution pe2 enterstep {apply {{c op} {lappend ::log "P2:$c"}}}
trace add execution eval leavestep {apply {{c code res op} {lappend ::log "A:$c:$code:$res"; return RA}}}
trace add execution eval leavestep {apply {{c code res op} {lappend ::log "B:$c:$code:$res"; return RB}}}
set r [eval {pe2}]
puts "ens-r=$r"
foreach e $::log {puts "  <$e>"}
trace remove execution pe2 enterstep {apply {{c op} {lappend ::log "P1:$c"}}}
trace remove execution pe2 enterstep {apply {{c op} {lappend ::log "P2:$c"}}}
trace remove execution eval leavestep {apply {{c code res op} {lappend ::log "A:$c:$code:$res"; return RA}}}
trace remove execution eval leavestep {apply {{c code res op} {lappend ::log "B:$c:$code:$res"; return RB}}}
set ::log {}
trace add execution eval enterstep {apply {{c op} {lappend ::log "N:$c"}}}
namespace eval qns {set k 1}
foreach e $::log {puts "  <$e>"}
trace remove execution eval enterstep {apply {{c op} {lappend ::log "N:$c"}}}
