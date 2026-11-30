# sockev 探针 4——socket -server 配置/选项面（sockev 批）。
# 钉形（tclsh9.1 逐字节）：
# - -myaddr 127.0.0.1：-sockname 单组三元组（127.0.0.1 localhost PORT）；
# - 端口 0：内核分配端口经 -sockname 发现（lindex 2 为正整数）；
# - wildcard（无 -myaddr）：v4+v6 双组六元组（0.0.0.0 0.0.0.0 PORT
#   :: :: PORT——9.1 双族侦听，-sockname 逐组平铺）；
# - -myaddr localhost：本机名解析（本环境只解析 v4 → 单组）；
# - -reuseaddr/-reuseport/-backlog 选项面（server 形合法、双绑同址
#   成败：reuseaddr 默认开、同 LISTEN 址仍 EADDRINUSE；reuseport 1
#   双绑成功）。
# 归一化：通道名/端口数字。
proc ec {} { if {[info exists ::errorCode]} {return $::errorCode} {return NONE} }
proc norm {s} {
  regsub -all {sock[0-9a-f]+} $s sockX s
  regsub -all {(localhost|127\.0\.0\.1|0\.0\.0\.0|::) ([0-9]{3,5})} $s {\1 PORT} s
  return $s
}
proc t {label script} {
  set c [catch {uplevel 1 $script} r]
  puts "$label|$c|[norm $r]|EC=[norm [ec]]"
}
proc acc {ch h p} {}
# ── -myaddr 数字地址：单组 ──
t s1-open {set ::s1 [socket -server acc -myaddr 127.0.0.1 21886]; string match sock* $::s1}
t s1-sockname {norm [fconfigure $::s1 -sockname]}
t s1-sock-len {llength [fconfigure $::s1 -sockname]}
t s1-port-fixed {expr {[lindex [fconfigure $::s1 -sockname] 2] == 21886}}
# ── 端口 0：分配 + 发现 ──
t s2-open {set ::s2 [socket -server acc 0]; string match sock* $::s2}
t s2-port-pos {expr {[lindex [fconfigure $::s2 -sockname] 2] > 0}}
t s2-sockname {norm [fconfigure $::s2 -sockname]}
# ── wildcard：双族六元组 ──
t s3-open {set ::s3 [socket -server acc 21887]; string match sock* $::s3}
t s3-sockname {norm [fconfigure $::s3 -sockname]}
t s3-sock-len {llength [fconfigure $::s3 -sockname]}
# ── -myaddr localhost ──
t s4-open {set ::s4 [socket -server acc -myaddr localhost 21888]; string match sock* $::s4}
t s4-sockname {norm [fconfigure $::s4 -sockname]}
# ── reuseaddr 默认开：先关后立刻重绑同址（TIME_WAIT 免疫面）──
t s1-close {chan close $::s1}
t s1-rebind {set ::s1b [socket -server acc -myaddr 127.0.0.1 21886]; string match sock* $::s1b}
catch {chan close $::s1b}
# ── reuseport 1：双绑同址成功（9.1 新选项）──
t rp1 {set ::r1 [socket -server acc -myaddr 127.0.0.1 -reuseport 1 -reuseaddr 1 21889]; string match sock* $::r1}
t rp2 {set ::r2 [socket -server acc -myaddr 127.0.0.1 -reuseport 1 -reuseaddr 1 21889]; string match sock* $::r2}
foreach s {::s2 ::s3 ::s4 ::r1 ::r2} { catch {chan close [set $s]} }
exit 0
