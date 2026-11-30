# sockev 探针 5——socket -server 错误面（sockev 批）。
# 钉形（tclsh9.1 逐字节，oracle_pin5/6）：
# - 端口占用：couldn't open socket: address already in use，EC POSIX
#   EADDRINUSE（同址再绑、v4/v6 全冲突时）；
# - 端口解析：非整数 → couldn't open socket: invalid port number，
#   EC TCL VALUE NUMBER；越界 99999 → 同文案 EC NONE（9.1 server 侧
#   覆写 TclSockGetPort 结果）；
# - 选项面：-async 与 -server 互斥（cannot set -async option for
#   server sockets）、-myport 于 server 无效、-backlog/-reuseaddr/
#   -reuseport 仅 server 形（client 给出即报错）、-reuseaddr 值解析
#   （expected boolean value）、-backlog 值解析（expected integer）、
#   选项缺参（no argument given for …）；
# - 形参面：server 无端口 / -server 值吃掉端口 → wrong # args 双用法
#   文案（9.1 全选项序），EC TCL WRONGARGS；-1 形词是 bad option
#   （Tcl_GetIndexFromObj）；
# - 坏主机名：couldn't open socket: Name or service not known，无 EC。
# 归一化：通道名。
proc ec {} { if {[info exists ::errorCode]} {return $::errorCode} {return NONE} }
proc norm {s} {
  regsub -all {sock[0-9a-f]+} $s sockX s
  return $s
}
proc t {label script} {
  set c [catch {uplevel 1 $script} r]
  puts "$label|$c|[norm $r]|EC=[norm [ec]]"
}
proc acc {ch h p} {}
# 占用面：先占 21895（-myaddr 127.0.0.1 → v4 精确），同址再绑全族冲突。
t s1-open {set ::s1 [socket -server acc -myaddr 127.0.0.1 21895]; string match sock* $::s1}
t inuse-exact {socket -server acc -myaddr 127.0.0.1 21895}
t inuse-wildcard {socket -server acc 21895}
# 端口解析面
t port-bad {socket -server acc zz}
t port-huge {socket -server acc 99999}
t port-zero-ok {set ::z [socket -server acc 0]; string match sock* $::z}
catch {chan close $::z}
# 选项面
t async-srv {socket -server acc -async 21896}
t srv-async {socket -async -server acc 21896}
t myport-srv {socket -server acc -myport 5000 21896}
t myport-srv-bad {socket -server acc -myport zz 21896}
t reuseaddr-client {socket -reuseaddr 127.0.0.1 21896}
t reuseport-client {socket -reuseport 127.0.0.1 21896}
t backlog-client {socket -backlog 5 127.0.0.1 21896}
t backlog-bad {socket -server acc -backlog zz 21896}
t reuseaddr-bad {socket -server acc -reuseaddr xx 21896}
t reuseport-bad {socket -server acc -reuseport xx 21896}
t myaddr-missing {socket -server acc -myaddr}
t server-missing {socket -server}
t async-missing {socket -async}
t bad-option {socket -server acc -1}
t bad-option2 {socket -nosuch 127.0.0.1 21896}
# 形参面
t srv-no-port {socket -server acc}
t srv-extra-args {socket -server acc 21896 extra}
t srv-eats-port {socket -server 21896}
t no-args {socket}
t one-arg {socket 127.0.0.1}
t three-args {socket 127.0.0.1 21896 extra}
# 坏主机名
t bad-host {socket -server acc -myaddr nosuchhost.invalid 21896}
t bad-host-cli {socket nosuchhost.invalid 21896}
catch {chan close $::s1}
exit 0
