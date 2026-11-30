# sockev 探针 6——accept 回调 / after 事件的错误面（tclsh bgerror）。
# 钉形（tclsh9.1 逐字节，oracle_pin5/15/16/17/18）：
# - accept 回调（命令前缀列表形）收到 chan/host/port 三参；回调内
#   自捕错误（catch 形）：服务器不摘——第二个连接再次回调（ncalls=2，
#   oracle_pin18），回调实参归一化后两引擎一致；
# - 【runner 限制】accept 回调的**机制级 stderr 转储**（错误穿透：
#   bgerror errorInfo 链）含 `前缀 <通道名> <host> <port>` 调用帧——
#   通道名/端口是引擎固有差异（sockN vs 指针名），无法在 runner 归
#   一化，不入钉形；结构面（消息/while executing/invoked from within
#   链）已人工对拍一致（见 sockev 批报告）；
# - readable 处理器错误：机制级 stderr 转储 errorInfo 全链（无尾帧，
#   文本确定——钉形），错误触发一次即摘除处理器（oracle_pin17）；
# - after 事件错误：errorInfo + `("after" script)` 尾帧 → stderr
#   （文本确定——钉形），脚本继续、errorCode 回 NONE。
proc ec {} { if {[info exists ::errorCode]} {return $::errorCode} {return NONE} }
proc norm {s} {
  regsub -all {sock[0-9a-f]+} $s sockX s
  regsub -all {(localhost|127\.0\.0\.1|0\.0\.0\.0) [0-9]+} $s {\1 PORT} s
  return $s
}
proc t {label script} {
  set c [catch {uplevel 1 $script} r]
  puts "$label|$c|[norm $r]|EC=[norm [ec]]"
}
# ── accept 回调：自捕错误 + 服务器不摘 ──
proc cb {ch h p} {
  incr ::ncalls
  lappend ::callargs [list $ch $h $p]
  catch {error boom-acc} m
  lappend ::msgs $m
}
t srv-open {set ::s [socket -server cb 21897]; string match sock* $::s}
t cli1 {set ::c1 [socket 127.0.0.1 21897]; string match sock* $::c1}
t wait1 {
  set n 0
  while {![info exists ::ncalls] && $n < 20} { incr n; after 50 {set ::g 1}; vwait ::g }
  set ::ncalls
}
t cli2 {set ::c2 [socket 127.0.0.1 21897]; string match sock* $::c2}
t wait2 {after 300 {set ::g2 1}; vwait ::g2; set ::ncalls}
t callargs {set ::callargs}
t msgs {set ::msgs}
t srv-close {chan close $::s}
catch {close $::c1}; catch {close $::c2}
# ── readable 处理器错误：机制转储（确定文本）+ 一次摘除 ──
proc acc3 {ch h p} { puts $ch "x"; flush $ch; set ::up3 1 }
t srv3-open {set ::s3 [socket -server acc3 21898]; string match sock* $::s3}
t cli3 {set ::c3 [socket 127.0.0.1 21898]; string match sock* $::c3}
t wait3 {
  set n 0
  while {![info exists ::up3] && $n < 20} { incr n; after 50 {set ::g3 1}; vwait ::g3 }
  info exists ::up3
}
t hdl-err {chan event $::c3 readable {incr ::n; error boom-read}}
t hdl-err-fire {
  set n 0
  while {![info exists ::n] && $n < 20} { incr n; after 50 {set ::g4 1}; vwait ::g4 }
  set ::n
}
t hdl-err-query {string equal [chan event $::c3 readable] ""}
# ── after 事件错误：尾帧 + 继续 ──
t after-err {after 0 {error boom}}
t after-err-vwait {after 200 {set ::g5 1}; vwait ::g5}
t ec-after-after {ec}
catch {close $::c3}; catch {chan close $::s3}
exit 0
