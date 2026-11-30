# sockev 探针 1——socket -async 连接完成事件（就绪事件层主形）。
# 钉形（tclsh9.1 逐字节）：
# - 活路 async：chan event writable + vwait 完成模式；完成即
#   -connecting 翻 0、-peername/-sockname 可查（惰性查询语义保持）；
# - connecting 期 puts 进缓冲（rc=0），完成事件外送（echo 回路收数）；
# - 死路 async：writable 照常触发（失败即 writable 边沿，9.1 实测）；
#   read/gets 报 error reading … ENOTCONN（EC POSIX）；flush 空缓冲
#   no-op rc=0；close rc=0 但 EC 留 ENOTCONN。
# 归一化：通道名（sockN/指针名）、回环临时端口（两者必不同）。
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
# ── 活路：async 连接完成事件 ──
proc acc {ch h p} { set ::acc 1 }
t srv-open {set ::srv [socket -server acc 21880]; string match sock* $::srv}
t cli-async {set ::d [socket -async 127.0.0.1 21880]; string match sock* $::d}
t connecting-now {fconfigure $::d -connecting}
# connecting 期 puts 入缓冲（rc 面；连接可能已在完成沿上——两个态都
# 是 rc=0，区别只在数据外送时点）
t puts-in-flight {puts $::d "async-hello"}
t writable-vwait {chan event $::d writable {set ::w 1}; vwait ::w}
t connecting-after {fconfigure $::d -connecting}
t peer-after {norm [fconfigure $::d -peername]}
t sock-after {norm [fconfigure $::d -sockname]}
# accept 落地（事件循环内）
t accept-vwait {
  set n 0
  while {![info exists ::acc] && $n < 20} { incr n; after 50 {set ::g 1}; vwait ::g }
  info exists ::acc
}
# 完成事件外送缓冲：accepted 通道读回 async-hello
t acc-read {
  set ::ch $::acc
  chan event $::ch readable {lappend ::lines [gets $::ch]; set ::rd 1}
  vwait ::rd
  lindex $::lines end
}
t cleanup1 {list [catch {close $::d} m1] [catch {close $::ch} m2] [expr {[info exists ::srv] ? [catch {chan close $::srv}] : 1}]}
# ── 死路：失败也是 writable 边沿（9.1 实测）──
t dead-open {set ::e [socket -async 127.0.0.1 1]; string match sock* $::e}
t dead-vwait {chan event $::e writable {set ::w2 1}; vwait ::w2}
t dead-connecting {fconfigure $::e -connecting}
t dead-flush {flush $::e}
t dead-gets {gets $::e}
t dead-read {read $::e}
t dead-peer {fconfigure $::e -peername}
t dead-sock-ec {lindex [fconfigure $::e -sockname] 0}
t dead-close {close $::e}
exit 0
