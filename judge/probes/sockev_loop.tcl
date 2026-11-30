# sockev 探针 7——vwait/update 事件泵集成（sockev 批）。
# 钉形（tclsh9.1 逐字节，oracle_pin12/14）：
# - vwait 无计时器、只有通道事件：阻塞等待、事件到来即返（不再
#   would-wait-forever；rtcl 的 poll 睡眠=内核阻塞，非 busy-wait）；
# - update 泵通道事件：accept 落地、async 连接完成（writable 边沿）
#   都由纯 update 循环驱动；
# - update idletasks 不泵通道事件（通道事件非 idle 事件）；
# - update 一次进场每处理器至多一次（rtcl 有界语义——tclsh 对常就绪
#   writable 是热旋，计数不可钉形；此处用处理器内自摘除的标准形，
#   两引擎同形：恰好一次）；
# - 混合泵序面不钉（引擎内部序不可移植）；处理器注册在连接完成沿
#   之后仍能触发（async 完成后 readable 数据到达）。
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
proc acc {ch h p} { lappend ::conns $ch; set ::acc 1 }
# ── 纯 update 驱动 accept + async 完成 ──
t srv-open {set ::s [socket -server acc 21899]; string match sock* $::s}
t cli-async {set ::d [socket -async 127.0.0.1 21899]; string match sock* $::d}
t w-reg {chan event $::d writable {incr ::w; chan event $::d writable {}}}
t update-loop {
  set n 0
  while {![info exists ::acc] && $n < 200} {
    incr n
    update
    after 10 {set ::z 1}
    vwait ::z
  }
  expr {[info exists ::acc] && [info exists ::w]}
}
t connecting-0 {fconfigure $::d -connecting}
# ── update idletasks 不泵通道事件；update 泵（自摘形——tclsh 对常就
#    绪 writable 处理器是热旋 hang，计数面不可钉形，见报告）──
t idle-no-fire {
  set ::w2 0
  chan event $::d writable {incr ::w2; chan event $::d writable {}}
  update idletasks
  set ::w2
}
t update-fires-once {update; set ::w2}
t update-query-cleared {string equal [chan event $::d writable] ""}
# ── async 完成后 readable 数据到达（注册在完成沿后）──
t send {puts $::d "loop-data"; flush $::d}
t acc-chan {set ::ch [lindex $::conns 0]; string match sock* $::ch}
t acc-read {
  chan event $::ch readable {lappend ::lines [gets $::ch]; set ::rd 1}
  vwait ::rd
  lindex $::lines end
}
# ── vwait 无计时器阻塞等待（poll 面不 busy-wait 语义：单次到达即返）──
t send2 {puts $::d "loop-data-2"; flush $::d}
t vwait-notimer {
  chan event $::ch readable {lappend ::lines [gets $::ch]; set ::rd2 1}
  vwait ::rd2
  lindex $::lines end
}
foreach h {::d ::ch} { catch {close [set $h]} }
catch {chan close $::s}
exit 0
