# errframe 探针 2——execution trace handler 错误专帧族（errframe 批，
# tclsh9.1 逐字节；ensstep 归档④ OPEN → FIXED）。
# 钉形：
# - handler 报错 = **全新错误**：errorInfo 置换为 handler 自身链（msg +
#   while executing + (procedure …) + 回调调用帧）+ 专帧
#   `(enter trace on "<源文本>")` / `(leave trace on …)`（enterstep→
#   enter、leavestep→leave；帧文本 = 被追踪命令**源码片段** `g $v`，
#   回调实参 = 替换后词形 `g 5`）；随后 proc 出口帧 + 调用方帧照常；
# - enter/enterstep/leavestep：被追踪命令的站点帧（while executing
#   "<cmd>"）被抑制（fresh 恰吃一帧）；enter/leave：调用方帧一并抑制
#   ——链止于专帧；leave-after-error 旧链整链置换；
# - ec = handler 自留（error→NONE、wrong # args→TCL WRONGARGS）；
# - eval 键 / std ensemble 改写形（帧文本 = 改写形 `::tcl::string::
#   toupper ab`）/ 用户 ensemble（帧文本 = 改写形 `::ue a`、其体命令帧
#   = 体源码）；
# - 错误路径干净：错误后追踪记录仍在席（后续命令照常触发）。
proc boom {cmd op} { error "step handler failed" }
proc boom2 {cmd op} { error "ent handler failed" }
proc boom3 {cmd code res op} { error "leav handler failed" }
proc boom4 {cmd code res op} { error "levs handler failed" }

proc f {x} { return $x }

# ── enterstep（proc 体命令）──
trace add execution f enterstep boom
set rc [catch {f 1} m]
puts "entstep|rc=$rc|msg=$m|ec=$errorCode"
puts $errorInfo
puts "---entstep---"
trace remove execution f enterstep boom

# ── enter（入口；链止于专帧）──
trace add execution f enter boom2
set rc [catch {f 2} m2]
puts "enter|rc=$rc|msg=$m2|ec=$errorCode"
puts $errorInfo
puts "---enter---"
trace remove execution f enter boom2

# ── leave（出口；链止于专帧）──
proc boomL {cmd code res op} { error "leave failed" }
proc fp {} { return 1 }
trace add execution fp leave boomL
set rc [catch {fp} m3]
puts "leave|rc=$rc|msg=$m3|ec=$errorCode"
puts $errorInfo
puts "---leave---"
trace remove execution fp leave boomL

# ── leave-after-error（旧链置换）──
proc fe {} { error "body failed" }
trace add execution fe leave boomL
set rc [catch {fe} m4]
puts "leave-err|rc=$rc|msg=$m4"
puts $errorInfo
puts "---leave-err---"
trace remove execution fe leave boomL

# ── leavestep（体命令出口；proc 出口帧 + 调用方帧在）──
proc g {y} { set z $y }
trace add execution g leavestep boom4
set rc [catch {g 7} m5]
puts "levstep|rc=$rc|msg=$m5|ec=$errorCode"
puts $errorInfo
puts "---levstep---"
trace remove execution g leavestep boom4

# ── enterstep 源码片段 vs 替换形 ──
proc ent2 {cmd op} { error "lst failed" }
set v 5
trace add execution g enterstep ent2
set rc [catch {g $v} m6]
puts "entstep-subst|rc=$rc|msg=$m6"
puts $errorInfo
puts "---entstep-subst---"
trace remove execution g enterstep ent2

# ── eval 键 ──
proc boom3x {cmd op} { error "evalstep failed" }
trace add execution eval enterstep boom3x
set rc [catch {eval {puts hi}} m7]
puts "evalkey|rc=$rc|msg=$m7|ec=$errorCode"
puts $errorInfo
puts "---evalkey---"
trace remove execution eval enterstep boom3x

# ── 嵌套 proc 链 ──
proc boom5 {cmd op} { error "deep failed" }
trace add execution g enterstep boom5
proc outer {p} { g $p }
set rc [catch {outer 7} m8]
puts "nested|rc=$rc|msg=$m8"
puts $errorInfo
puts "---nested---"
trace remove execution g enterstep boom5

# ── std ensemble 改写形（帧文本 = 改写形）──
proc eh {cmd op} { error "rew step failed" }
trace add execution string enterstep eh
set rc [catch {string toupper ab} m9]
puts "ens|rc=$rc|msg=$m9"
puts $errorInfo
puts "---ens---"
trace remove execution string enterstep eh

# ── 用户 ensemble（改写形帧 + 体命令源码帧）──
proc ue {args} { return [string toupper [lindex $args 0]] }
namespace ensemble create -command ue2 -map {a {ue a} b {ue b}}
trace add execution ue2 enterstep eh
set rc [catch {ue2 a} m10]
puts "ue-rew|rc=$rc|msg=$m10"
puts $errorInfo
puts "---ue-rew---"
trace remove execution ue2 enterstep eh
proc s2 {cmd op} { error "ue body step failed" }
trace add execution ue enterstep s2
set rc [catch {ue2 b} m11]
puts "ue-body|rc=$rc|msg=$m11"
puts $errorInfo
puts "---ue-body---"
trace remove execution ue enterstep s2

# ── wrong # args ec 面 ──
proc bw {a} {}
trace add execution g enterstep bw
set rc [catch {g 9} m12]
puts "wrongargs|rc=$rc|msg=$m12|ec=$errorCode"
puts $errorInfo
puts "---wrongargs---"
trace remove execution g enterstep bw

# ── 错误后记录仍在席（后续命令照常触发）──
proc tk {args} { incr ::n; return T }
proc sh {cmd op} { error "step fail" }
set ::n 0
trace add execution tk enterstep sh
catch {tk a} m13
catch {tk b} m14
puts "persist|m=$m13|$m14|n=$::n"
trace remove execution tk enterstep sh
