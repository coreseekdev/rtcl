# reflected 探针 1——watch 协议与注册面（task/reflected，tclsh9.1 逐字节）。
# 钉形：
# - chan create 时序：initialize <handle> <mode-list>（空格形、单参数）；
#   create 本身不调 watch（interest 初始零）；
# - fileevent/chan event 共用一套处理器存储（互查同值）；
# - 注册非空脚本 → watch <handle> <mask>（mask 单参数："read"/"write"/
#   "read write"）；加注册另一向 → watch(全掩码)；同向替换（非空→非空）
#   不调 watch、不重排；注销（空脚本）→ watch(余掩码)；无注册方向的
#   空脚本注销（无 prior 记录）不调 watch；
# - close：有 interest → watch "" 后 finalize；零 interest → 仅 finalize；
# - watch 方法抛错完全吞掉（不留 errorCode 痕迹、注册成立、postevent
#   仍可用）；
# - blocking 方法：-blocking set 调 `blocking <handle> 0|1`（同值也调）；
#   查询不调；查询回缓存值；
# - 方法表：truncate 可宣告（9.1 表含 truncate）。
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
# ── create 时序 ──
t mk {set ::c [chan create {read write} HL]; string match rc* $::c}
t create-log {join $::log "\n|"}
# ── 注册面 ──
set ::ev {}
set ::log {}
t fe-reg {fileevent $::c readable {set ::ev r}}
t watch-read {join $::log "\n|"}
set ::log {}
t ce-add-write {chan event $::c writable {set ::ev w}}
t watch-both {join $::log "\n|"}
set ::log {}
t fe-replace {fileevent $::c readable {set ::ev r2}}
t watch-no-replace {join $::log "\n|"}
t fe-q-mirror {string equal [fileevent $::c readable] {set ::ev r2}}
t ce-q-mirror {string equal [chan event $::c writable] {set ::ev w}}
set ::log {}
t ce-unreg-write {chan event $::c writable {}}
t watch-after-unreg {join $::log "\n|"}
set ::log {}
t fe-unreg-read {fileevent $::c readable {}}
t watch-empty {join $::log "\n|"}
# ── 无 prior 的空脚本注销：无 watch ──
set ::log {}
t fe-unreg-again {fileevent $::c readable {}}
t watch-no-prior {join $::log "\n|"}
# ── blocking 方法面 ──
set ::log {}
t blk-set-0 {chan configure $::c -blocking 0}
t blk-log-0 {join $::log "\n|"}
t blk-q {chan configure $::c -blocking}
set ::log {}
t blk-set-same {chan configure $::c -blocking 0}
t blk-log-same {join $::log "\n|"}
set ::log {}
t blk-back {chan configure $::c -blocking 1}
t blk-q-back {chan configure $::c -blocking}
t blk-log-clean {join $::log "\n|"}
# ── close：有 interest → watch "" + finalize ──
fileevent $::c readable {set ::x 1}
set ::log {}
t close-it {close $::c}
t close-log {join $::log "\n|"}
# ── close：零 interest → 仅 finalize ──
set ::c2 [chan create {read} HL]
set ::log {}
t close-zero {close $::c2}
t close-zero-log {join $::log "\n|"}
# ── watch 抛错：吞掉、注册成立 ──
proc HW {method args} {
  switch -- $method {
    initialize {return {initialize finalize watch read write blocking}}
    read {return hello}
    write {return [lindex $args 1]}
    finalize {return {}}
    watch {error "watch refused"}
    blocking {return 1}
    default {return {}}
  }
}
set ::cw [chan create {read write} HW]
t watch-raise {fileevent $::cw readable {set ::x 1}}
t watch-raise-q {string equal [fileevent $::cw readable] {set ::x 1}}
t watch-raise-ec {set _ [ec]}
t watch-raise-post {catch {chan postevent $::cw read}}
t watch-raise-post-ec {set _ [ec]}
close $::cw
# ── 方法表：truncate 可宣告 ──
proc HT {method args} {
  switch -- $method {
    initialize {return {initialize finalize watch read write truncate}}
    read {return hello}
    finalize {return {}}
    watch {return {}}
    truncate {return 0}
    default {return {}}
  }
}
t truncate-mk {set ::ct [chan create {read} HT]; string match rc* $::ct}
close $::ct
# ── 方法表：坏方法错误形（对照面）──
proc HB {method args} {
  switch -- $method {
    initialize {return {initialize finalize watch bogus}}
    default {return {}}
  }
}
t bad-method {chan create {read} HB}
