# sockev 探针 2——fileevent/chan event 注册面（sockev 批）。
# 钉形（tclsh9.1 逐字节）：
# - chan event 与 fileevent 共用一套处理器存储（互查同值）；
# - 查询形：`chan event $c readable` / `fileevent $c readable` 返现值，
#   空脚本 `{}` 即清除（查询返空）；
# - 错误面：未知通道（TCL LOOKUP CHANNEL）、bad event name（TCL LOOKUP
#   INDEX {event name}）、server 通道不可注册（channel is not
#   readable/writable，EC NONE）、stdout readable（channel is not
#   readable）；
# - 电平语义：一次注册、两次到达各触发一回（gets 消费型），触发后
#   注册保持（查询非空）；
# - 错误触发一次即摘除（查询返空、二次到达不再触发）。
# 归一化：通道名/临时端口。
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
set ::d [socket -async 127.0.0.1 1]   ;# 死路 async（注册面不涉事件）
# ── 共用存储与查询 ──
t ce-q-empty {string equal [chan event $::d readable] ""}
t ce-set {chan event $::d readable {set ::ev cev}}
t fe-q-mirror {string equal [fileevent $::d readable] {set ::ev cev}}
t fe-set {fileevent $::d writable {set ::ev fev}}
t ce-q-mirror {string equal [chan event $::d writable] {set ::ev fev}}
t ce-clear {chan event $::d writable {}}
t ce-q-cleared {string equal [chan event $::d writable] ""}
t fe-clear {fileevent $::d readable {}}
t fe-q-cleared {string equal [fileevent $::d readable] ""}
# ── 错误面 ──
t ce-bad-chan {chan event nosuchchan readable {}}
t fe-bad-chan {fileevent nosuchchan readable {}}
t ce-bad-ev {chan event $::d nosuch {}}
t fe-bad-ev {fileevent $::d nosuch {}}
t ce-arity {chan event $::d}
t postevent-native {chan postevent $::d readable}
t stdout-read {fileevent stdout readable {}}
t stdout-write-ok {fileevent stdout writable {}}
catch {close $::d}
# ── server 通道注册面 ──
t srv-open {set ::s [socket -server acc 21881]; string match sock* $::s}
t srv-fe-read {fileevent $::s readable {}}
t srv-ce-read {chan event $::s readable {}}
t srv-fe-write {fileevent $::s writable {}}
t srv-ce-write {chan event $::s writable {}}
# ── 电平语义：一次注册、两次到达、触发保持 ──
proc acc {ch h p} { set ::ch $ch; set ::acc 1 }
t srv2-open {set ::s2 [socket -server acc 21882]; string match sock* $::s2}
t cli-open {set ::sch [socket 127.0.0.1 21882]; string match sock* $::sch}
t wait-acc {
  set n 0
  while {![info exists ::ch] && $n < 20} { incr n; after 50 {set ::g 1}; vwait ::g }
  info exists ::ch
}
t read-once {chan event $::sch readable {lappend ::lines [gets $::sch]}}
t send-l1 {puts $::sch "l1"; flush $::sch}
t send-l2 {after 200 {puts $::sch "l2"; flush $::sch; set ::l2 1}; vwait ::l2}
t read-both {after 200 {set ::g2 1}; vwait ::g2; set ::lines}
t query-after-fires {string equal [chan event $::sch readable] {lappend ::lines [gets $::sch]}}
# ── 错误触发一次即摘除（二次到达不再触发）──
t err-reg {chan event $::sch readable {incr ::n; error boom}}
t err-fire {puts $::sch "boom-line"; flush $::sch; after 300 {set ::g3 1}; vwait ::g3; set ::n}
t err-query {string equal [chan event $::sch readable] ""}
t err-no-refire {puts $::sch "second-line"; flush $::sch; after 300 {set ::g4 1}; vwait ::g4; set ::n}
foreach h {::sch} { catch {close [set $h]} }
foreach s {::s ::s2} { catch {chan close [set $s]} }
exit 0
