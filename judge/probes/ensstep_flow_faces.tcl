# D-39① ensstep 批钉形 3（oracle tclsh9.1 逐字节，2026-11-30）：流程
# 码穿透、-parameters、与既有 traceev 批避用形的补钉。
# - continue 穿透改写对：目标 proc `return -code continue` → 改写形
#   leavestep code=4、原词形 leavestep code=4（catch 收 continue）。
# - namespace eval 体 return：ns eval 内部收 return → 改写对 code=0。
# - -parameters：改写形 = map 目标 + 参数插排 + 余参。
# - p14 对应面：while 体 / catch 体内的 ensemble 平词命令（traceev 批
#   原避用该形——ensemble 步双发在案未钉；本批起可钉：动态范围步事件
#   对 ensemble 分派**双发**，原词形在前改写形在后）。
# - p5 对应面：catch 体内 namespace eval——eval 键步 + 改写形 + 体命令
#   （string）再改写形，五事件全链。
proc cb {args} {lappend ::log [info level 0]}
proc show {tag} {
    puts "$tag n=[llength $::log]"
    foreach e $::log {puts "  <$e>"}
    set ::log {}
}
namespace eval ens {}
proc ::ens::adder {a b} {
    if {$a < 0} {return -code continue}
    return [expr {$a+$b}]
}
namespace eval ens { namespace ensemble create -command ::ens::c -map {go ::ens::adder} }
# 1. continue 流程码穿透改写对
trace add execution eval enterstep cb
trace add execution eval leavestep cb
set r [catch {eval {::ens::c go -1 2}} m]
show "f1 r=$r m=<$m>"
# 2. namespace eval 体 return：改写对 code=0（ns eval 内部收 return）
set r [eval {namespace eval qf {return ret5}}]
show "f2 r=$r"
# 3. -parameters：改写形含参数插排
namespace eval ens {
    proc ::ens::pm {fixed a b} {return [list $fixed $a $b]}
    namespace ensemble create -command ::ens::p -map {go ::ens::pm} -parameters fixed
}
set r [eval {::ens::p go 1 2 3}]
show "f3 r=$r"
trace remove execution eval enterstep cb
trace remove execution eval leavestep cb
# 4. p14 对应面：while 体 / catch 体内 ensemble 平词命令（原避用形）
trace add execution while enterstep cb
set i 0
while {$i < 2} {string toupper [incr i]; incr i 0}
show "f4 while-body"
trace remove execution while enterstep cb
# 5. p5 对应面：catch 体内 namespace eval（eval 键）+ ensemble 平词
trace add execution catch enterstep cb
catch {namespace eval qg {string toupper ab}}
show "f5 catch-body"
trace remove execution catch enterstep cb
