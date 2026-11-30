# sockev 探针 3——socket -server 最小 echo 形（sockev 批）。
# 钉形（tclsh9.1 逐字节）：
# - accept 回调三参（chan host port，host=数字地址、port=数字端口）；
# - accepted 通道全语义：puts/gets/flush、-peername/-sockname、
#   -translation {auto crlf}、-blocking 1、-encoding；
# - accept 只在事件循环内发生（vwait/update 驱动）；
# - 关服务器通道 → 后续连接被拒（connection refused），既有连接不受
#   影响（回声继续可用）；
# - 服务器通道读写面：gets/puts 报 wasn't opened for reading/writing。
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
proc acc {ch h p} { lappend ::conns [list $ch $h $p]; set ::acc 1 }
# ── 服务器建立与查询 ──
t srv-open {set ::s [socket -server acc 21885]; string match sock* $::s}
t srv-names {expr {[lsearch -exact [chan names] $::s] >= 0}}
t srv-gets {gets $::s}
t srv-puts {puts $::s hi}
t srv-translation {fconfigure $::s -translation}
t srv-connecting {fconfigure $::s -connecting}
# ── 客户端连接（同步 connect；accept 等 vwait）──
t cli-open {set ::c [socket 127.0.0.1 21885]; string match sock* $::c}
t acc-vwait {
  set n 0
  while {![info exists ::acc] && $n < 20} { incr n; after 50 {set ::g 1}; vwait ::g }
  info exists ::acc
}
t acc-args {
  set ::ch [lindex [lindex $::conns 0] 0]
  list [string match sock* $::ch] [lindex [lindex $::conns 0] 1] [string is integer -strict [lindex [lindex $::conns 0] 2]]
}
# accepted 通道全语义
t acc-peer {norm [fconfigure $::ch -peername]}
t acc-sock {norm [fconfigure $::ch -sockname]}
t acc-translation {fconfigure $::ch -translation}
t acc-blocking {fconfigure $::ch -blocking}
t acc-encoding-set {fconfigure $::ch -encoding utf-8}
t acc-encoding-q {fconfigure $::ch -encoding}
t acc-buffering {fconfigure $::ch -buffering}
# ── echo 回路 ──
t echo-send {puts $::ch "ping-1"; flush $::ch; chan event $::c readable {lappend ::got [gets $::c]; set ::rd 1}; vwait ::rd; lindex $::got end}
t echo-back {puts $::c "pong-1"; flush $::c; chan event $::ch readable {lappend ::got2 [gets $::ch]; set ::rd2 1}; vwait ::rd2; lindex $::got2 end}
# ── 关服务器：既有连接不受影响、新连接被拒 ──
t srv-close {chan close $::s}
t echo-after-close {puts $::ch "ping-2"; flush $::ch; chan event $::c readable {lappend ::got [gets $::c]; set ::rd3 1}; vwait ::rd3; lindex $::got end}
t cli2-refused {socket 127.0.0.1 21885}
t srv-gone {expr {[lsearch -exact [chan names] $::s] < 0}}
foreach h {::c ::ch} { catch {close [set $h]} }
exit 0
