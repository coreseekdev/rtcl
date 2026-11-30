# D-39① ensstep 批钉形 2（oracle tclsh9.1 逐字节，2026-11-30）：用户
# ensemble（namespace ensemble create -map）的分派面。
# - 动态范围（u1）：原词形 → 改写形（map 目标全名 + 子命令后余参）→
#   目标 proc 体命令；leave 深度先。链式进位只进改写序列（pin 1 s17）。
# - 实参含空格：改写形列表形转写（u2：{1 2} 花括号）。
# - unknown subcommand（u3）：只发原词形对；-unknown handler（k_chain2
#   钉形）：handler 调用与 handler 返回前缀的重试分派**都发改写形**。
# - 目标 proc 实参错（u4）：改写对照发，leave code 1（结果消息用语面
#   双端不同——形状钉）。
# - 嵌套 ensemble（u7）：逐级改写三事件，leave 深度先。
# - 目标 proc 自身在册 enter（u8）：步事件（动态范围）+ enter（自身
#   调用）双发，enterstep 先、enter 后（p7 形）。
# - -prefixes 1（u9）：改写形用**全子命令名**（ad → addx）。
# - direct-trace（direct-ue 钉形）：enter/leave 原词形单发；enterstep/
#   leavestep = 改写形步 + 目标体命令延拓（本键）。
namespace eval ens {}
proc ::ens::add2 {a b} {return [expr {$a+$b}]}
proc ::ens::sub2 {a b} {return [expr {$a-$b}]}
namespace eval ens {
    namespace ensemble create -command ::ens::e -map {add ::ens::add2 sub ::ens::sub2}
}
proc cb {args} {lappend ::log [info level 0]}
proc cbE2 {c op} {lappend ::log [list C $c]}
proc cbL4 {c code res op} {lappend ::log [list C $c $code]}
proc show {tag} {
    puts "$tag n=[llength $::log]"
    foreach e $::log {puts "  <$e>"}
    set ::log {}
}
# ── u1: 动态范围全阶梯
trace add execution eval enterstep cb
trace add execution eval leavestep cb
set r [eval {::ens::e add 1 2}]
show "u1 r=$r"
# ── u2: 实参含空格（改写形列表转写）
catch {eval {::ens::e add "1 2" 3}} m
show "u2 have=[expr {[string length $m] > 0}]"
# ── u3: unknown subcommand——只发原词形对（形状钉）
trace remove execution eval enterstep cb
trace remove execution eval leavestep cb
trace add execution eval enterstep cbE2
trace add execution eval leavestep cbL4
catch {eval {::ens::e mul 1 2}} m
show "u3 have=[expr {[string length $m] > 0}]"
# ── u4: 目标 proc 实参错——改写对照发 code 1（形状钉）
catch {eval {::ens::e add 1}} m
show "u4 have=[expr {[string length $m] > 0}]"
trace remove execution eval enterstep cbE2
trace remove execution eval leavestep cbL4
trace add execution eval enterstep cb
trace add execution eval leavestep cb
# ── u5: 单词 map 目标
namespace eval ens {
    namespace ensemble create -command ::ens::f -map {go {::ens::add2}}
}
set r [eval {::ens::f go 4 5}]
show "u5 r=$r"
# ── u7: 嵌套 ensemble（逐级改写）
namespace eval ens {
    namespace ensemble create -command ::ens::inner -map {add ::ens::add2}
    namespace ensemble create -command ::ens::outer -map {go ::ens::inner}
}
set r [eval {::ens::outer go add 7 8}]
show "u7 r=$r"
# ── u8: 目标 proc 自身在册 enter：步事件 + enter 双发
proc ptrace {args} {lappend ::plog [list P [info level 0]]}
set ::plog {}
trace add execution ::ens::add2 enter ptrace
trace remove execution eval leavestep cb
set r [eval {::ens::e add 9 9}]
show "u8 r=$r"
puts "plog: $::plog"
trace remove execution ::ens::add2 enter ptrace
trace add execution eval leavestep cb
# ── u9: -prefixes 1：改写形用全子命令名
namespace eval ens {
    namespace ensemble create -command ::ens::px -map {addx ::ens::add2} -prefixes 1
}
set r [eval {::ens::px ad 1 2}]
show "u9 r=$r"
trace remove execution eval enterstep cb
trace remove execution eval leavestep cb
# ── u10: direct-trace 用户 ensemble——enterstep = 改写形 + 体延拓
trace add execution ::ens::e enterstep cb
set r [::ens::e add 5 6]
show "u10 r=$r"
trace remove execution ::ens::e enterstep cb
# ── u11: direct-trace enter/leave = 原词形单发
trace add execution ::ens::e enter cb
trace add execution ::ens::e leave cb
set r [::ens::e add 3 4]
show "u11 r=$r"
trace remove execution ::ens::e enter cb
trace remove execution ::ens::e leave cb
# ── u12: direct-trace leavestep = 改写形 + 体反序
trace add execution ::ens::e leavestep cb
set r [::ens::e add 7 8]
show "u12 r=$r"
trace remove execution ::ens::e leavestep cb
# ── u13: -unknown handler：handler 调用 + 返回前缀重试都发改写形
proc ::ens::magic {ens sub args} {return [list ::ens::add2]}
namespace eval ens {
    namespace ensemble create -command ::ens::u -unknown ::ens::magic -map {add ::ens::add2}
}
trace add execution eval enterstep cb
set r [eval {::ens::u mul 20 22}]
show "u13 r=$r"
trace remove execution eval enterstep cb
# ── u14: 多键 eval + ::ens::e——原词形挂 eval，改写形双键；体命令双键
proc cbE {args} {lappend ::log "E<[info level 0]>"}
proc cbS {args} {lappend ::log "S<[info level 0]>"}
trace add execution eval enterstep cbE
trace add execution ::ens::e enterstep cbS
set r [eval {::ens::e add 1 2}]
show "u14 r=$r"
trace remove execution eval enterstep cbE
trace remove execution ::ens::e enterstep cbS
