# reflected 探针 2——chan postevent 同步派发面（task/reflected，tclsh9.1 逐字节）。
# 钉形：
# - postevent 派发是**同步**的（Tcl_NotifyChannel 当场调处理器脚本，无
#   update/vwait 参与）；每 postevent 逐向一发（无合并：两 post = 两发）；
#   post 一次 → 后续 update 不再发（边沿消费）；
# - update/vwait 对 reflected 通道零探测（无 postevent 即无触发）；
# - 方向派发序 = 处理器记录 LIFO（后注册先发；同向替换保位）；
# - 错误面：wrong # args（1/3 参）、非 reflected/已关通道（can not find
#   reflected channel named）、坏事件（bad event "x": must be read or
#   write，EC TCL LOOKUP INDEX event x）、eventspec 列表**逆序**校验
#   （{bogus x} 报末元素 "x"）、空列表（bad event list: is empty）、
#   未注册方向（tried to post events channel ... is not interested in，
#   EC NONE）；
# - 派发脚本错误：该向处理器摘除（查询返空、后续 post 转报
#   not-interested）、errorCode 泄漏（error 命令的 EC 留存 interp）、
#   转储推迟（下一次 update 才落 stderr，中间的 puts 先行）；
# - 重入面：派发脚本内再 postevent（递归触发）；注册时 watch 内
#   postevent（fileevent 注册即触发）。
# 归一化：通道名。
proc ec {} { if {[info exists ::errorCode]} {return $::errorCode} {return NONE} }
proc norm {s} { regsub -all {rc[0-9]+} $s rcX s; return $s }
proc t {label script} {
  set c [catch {uplevel 1 $script} r]
  puts "$label|$c|[norm $r]|EC=[ec]"
}
set ::log {}
proc HL {method args} {
  lappend ::log "$method [join $args { }]"
  switch -- $method {
    initialize {return {initialize finalize watch read write blocking}}
    read {return hello}
    write {return [lindex $args 1]}
    finalize {return {}}
    watch {return {}}
    blocking {return 1}
    default {return {}}
  }
}
# ── 同步派发 ──
set ::c [chan create {read write} HL]
set ::n 0
fileevent $::c readable {incr ::n}
t sync-no-update {chan postevent $::c read; set ::n}
t sync-again {chan postevent $::c read; set ::n}
# 边沿消费：post 一次，两个 update 只一发
set ::n 0
chan postevent $::c read
t edge-u1 {update; set ::n}
t edge-u2 {update; set ::n}
# 无 postevent → update/vwait 零触发
set ::n 0
t zero-update {update; set ::n}
# ── LIFO 派发序 ──
set ::c2 [chan create {read write} HL]
set ::seq {}
fileevent $::c2 writable {lappend ::seq W}
fileevent $::c2 readable {lappend ::seq R}
chan postevent $::c2 {read write}
t lifo-r-first {join $::seq {}}
set ::seq {}
fileevent $::c2 readable {}
fileevent $::c2 readable {lappend ::seq R}
chan postevent $::c2 {read write}
t lifo-re-reg {join $::seq {}}
set ::seq {}
fileevent $::c2 writable {}
fileevent $::c2 writable {lappend ::seq W}
fileevent $::c2 readable {}
fileevent $::c2 readable {lappend ::seq R}
chan postevent $::c2 {read write}
t lifo-both-re-reg {join $::seq {}}
# 只发单向
set ::seq {}
chan postevent $::c2 write
t only-write {join $::seq {}}
set ::seq {}
chan postevent $::c2 read
t only-read {join $::seq {}}
close $::c2
# ── 错误面 ──
set ::c3 [chan create {read} HL]
t arity-1 {chan postevent $::c3}
t arity-3 {chan postevent $::c3 read write}
t ev-bogus {chan postevent $::c3 bogus}
t ev-drain {chan postevent $::c3 drain}
t ev-empty {chan postevent $::c3 {}}
t ev-rev-list {chan postevent $::c3 {bogus x}}
t ev-prefix-r {chan postevent $::c3 r}
t ev-prefix-w {chan postevent $::c3 w}
close $::c3
# 未注册方向
set ::c4 [chan create {read write} HL]
fileevent $::c4 readable {}
t not-interested {chan postevent $::c4 write}
fileevent $::c4 readable {set ::x 1}
t half-interested {chan postevent $::c4 {read write}}
close $::c4
# 非 reflected / 已关
t post-native {chan postevent stdout read}
set ::c5 [chan create {read} HL]
close $::c5
t post-closed {chan postevent $::c5 read}
# ── 派发脚本错误：摘除 + EC 泄漏 + 转储推迟 ──
set ::c6 [chan create {read} HL]
set ::n6 0
fileevent $::c6 readable {incr ::n6; error boom {EI} {CUSTOM CODE}}
t err-post {chan postevent $::c6 read}
t err-fire {$::n6}
t err-q {fileevent $::c6 readable}
t err-ec-leak {set _ [ec]}
t err-post2 {chan postevent $::c6 read}
t err-ec2 {set _ [ec]}
puts pre-dump
update
puts post-dump
close $::c6
# ── 重入：派发脚本内再 postevent ──
set ::c7 [chan create {read} HL]
set ::depth 0
fileevent $::c7 readable {
  incr ::depth
  if {$::depth < 3} {chan postevent $::c7 read}
}
chan postevent $::c7 read
t reentrant {$::depth}
close $::c7
# ── 注册时 watch 内 postevent（fileevent 即触发）──
proc HP {method args} {
  switch -- $method {
    initialize {return {initialize finalize watch read write blocking}}
    read {return x}
    write {return [lindex $args 1]}
    finalize {return {}}
    watch {chan postevent [lindex $args 0] read; return {}}
    blocking {return 1}
    default {return {}}
  }
}
set ::n8 0
set ::c8 [chan create {read} HP]
t watchpost-reg {fileevent $::c8 readable {incr ::n8}; set ::n8}
close $::c8
# ── 派发中注销另一向（活更新链）──
set ::c9 [chan create {read write} HL]
set ::seq9 {}
fileevent $::c9 readable {lappend ::seq9 R; fileevent $::c9 writable {}}
fileevent $::c9 writable {lappend ::seq9 W}
chan postevent $::c9 {read write}
t mid-unreg {join $::seq9 {}}
close $::c9
# ── vwait 驱动（timer → postevent，自检式）──
set ::done 0
set ::cv [chan create {read} HL]
fileevent $::cv readable {incr ::done}
after 50 {chan postevent $::cv read}
t vwait-drive {vwait ::done; set ::done}
close $::cv
