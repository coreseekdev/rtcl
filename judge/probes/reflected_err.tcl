# reflected 探针 3——错误面与推迟转储（task/reflected，tclsh9.1 逐字节）。
# 钉形：
# - read 溢出：handler 交付多于所要（4096）→ `read delivered more than
#   requested`（EC 不装）；截断面：`read $c 2` = handler 4096 返回的前
#   2 字符；
# - eof 面：handler read 返空 → eof 旗标置位、再读返空不报错、postevent
#   照常触发处理器；
# - blocking 方法抛错：`fconfigure -blocking` 原样上抛 handler 错误
#   （EC 不装）、查询保持旧值（不落账）；
# - 未宣告 blocking 的 handler：-blocking set 静默（缓存面）、查询回缓存；
# - 后台错误推迟转储（Tcl_BackgroundException 面）：派发脚本错误不当场
#   报——下一次 update / update idletasks / vwait 进场才落 stderr（中间
#   的 puts 先行）；脚本不经事件循环结束则静默（rc=0 无转储）；转储内容
#   = errorInfo（error 命令 info 参覆盖形=纯覆盖串），无尾帧；
# - vwait 进场同样转储（计时器事件之前的欠账先清）。
# 归一化：通道名。
proc ec {} { if {[info exists ::errorCode]} {return $::errorCode} {return NONE} }
proc norm {s} { regsub -all {rc[0-9]+} $s rcX s; return $s }
proc t {label script} {
  set c [catch {uplevel 1 $script} r]
  puts "$label|$c|[norm $r]|EC=[norm [ec]]"
}
proc H {method args} {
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
# ── 溢出与截断 ──
# 注：rtcl 的 reflected 读模型 = 每次读调用独立问 handler（4096），
#   oracle 为缓冲流模型（残留续读/gets 自适应多问）——既有残差，不在
#   本批（见 DIVERGENCES）；此处只钉单问面。
proc H5 {method args} {
  switch -- $method {
    initialize {return {initialize finalize watch read write blocking}}
    read {return [string repeat x 5000]}
    finalize {return {}}
    watch {return {}}
    blocking {return 1}
    default {return {}}
  }
}
set ::c5 [chan create {read} H5]
t ovf-read {read $::c5 4096}
t ovf-read-count {read $::c5 2}
close $::c5
set ::ct [chan create {read} H]
t trunc-2 {read $::ct 2}
close $::ct
# ── eof 面 ──
proc H6 {method args} {
  switch -- $method {
    initialize {return {initialize finalize watch read write blocking}}
    read {return {}}
    finalize {return {}}
    watch {return {}}
    blocking {return 1}
    default {return {}}
  }
}
set ::c6 [chan create {read} H6]
set ::n6 0
fileevent $::c6 readable {incr ::n6}
t eof-read {read $::c6 4}
t eof-flag {chan eof $::c6}
t eof-post {chan postevent $::c6 read}
t eof-fire {$::n6}
t eof-read-again {read $::c6 4}
t eof-flag2 {chan eof $::c6}
close $::c6
# ── blocking 方法抛错：上抛、不落账 ──
proc HB {method args} {
  switch -- $method {
    initialize {return {initialize finalize watch read write blocking}}
    read {return hello}
    write {return [lindex $args 1]}
    finalize {return {}}
    watch {return {}}
    blocking {error "no blocking for you"}
    default {return {}}
  }
}
set ::cb [chan create {read write} HB]
t blk-raise {chan configure $::cb -blocking 0}
t blk-raise-q {chan configure $::cb -blocking}
close $::cb
# ── 未宣告 blocking：静默缓存面 ──
proc HNB {method args} {
  switch -- $method {
    initialize {return {initialize finalize watch read write}}
    read {return hello}
    write {return [lindex $args 1]}
    finalize {return {}}
    watch {return {}}
    default {return {}}
  }
}
set ::cnb [chan create {read write} HNB]
t blk-nb-set {chan configure $::cnb -blocking 0}
t blk-nb-q {chan configure $::cnb -blocking}
close $::cnb
# ── 后台错误推迟转储 ──
set ::cd [chan create {read} H]
fileevent $::cd readable {error boommsg {EI OVERRIDE} {CUSTOM CODE}}
chan postevent $::cd read
puts pre-update
update
puts post-update
close $::cd
# 无事件循环进场：静默（无转储）
set ::cd2 [chan create {read} H]
fileevent $::cd2 readable {error silent-boom}
chan postevent $::cd2 read
puts silent-exit
close $::cd2
# update idletasks 同样转储
set ::cd3 [chan create {read} H]
fileevent $::cd3 readable {error boomidle}
chan postevent $::cd3 read
puts pre-idle
update idletasks
puts post-idle
close $::cd3
# vwait 进场转储（欠账先于计时器变量）
set ::cd4 [chan create {read} H]
fileevent $::cd4 readable {error boomvwait}
chan postevent $::cd4 read
after 30 {set ::v 1}
puts pre-vwait
vwait ::v
puts post-vwait
close $::cd4
