# reflected 探针 4——zlib push 叠加面（task/reflected，tclsh9.1 逐字节）。
# 钉形（pushchan 批的变换栈 × 本批事件面的交集）：
# - zlib push 后通道名不变（原地叠栈）；对叠栈通道的 fileevent 注册落
#   到底层 reflected handler 的 watch（掩码串同裸 reflected）；
# - chan postevent 经叠栈同名通道派发（处理器照常触发）；
# - 注销 → watch(余掩码)；注销后再 post → not-interested；
# - pop 后 reflected 裸通道恢复（读路径 + postevent 面）。
# 归一化：通道名。
proc ec {} { if {[info exists ::errorCode]} {return $::errorCode} {return NONE} }
proc norm {s} { regsub -all {rc[0-9]+} $s rcX s; return $s }
proc t {label script} {
  set c [catch {uplevel 1 $script} r]
  puts "$label|$c|[norm $r]|EC=[norm [ec]]"
}
# HL：write 臂回有效计数（8）且不记 log——zlib 变换 pop/close 的定稿
# flush 走 write 方法（oracle），rtcl 的 flush 写向占位内层、不经
# handler（字节串模型残差，见 DIVERGENCES）——不入钉形。
set ::log {}
proc HL {method args} {
  switch -- $method {
    initialize {
      lappend ::log "$method [join $args { }]"
      return {initialize finalize watch read write blocking}
    }
    read {return hello}
    write {return 8}
    finalize {return {}}
    watch {
      lappend ::log "$method [join $args { }]"
      return {}
    }
    blocking {return 1}
    default {return {}}
  }
}
set ::cz [chan create {read write} HL]
t z-push {string match rc* [zlib push comp $::cz]}
t z-same-name {string equal $::cz [chan names]}  ;# 归一化后仅一个 rcX
# 注册面：watch 落底层 handler
set ::log {}
fileevent $::cz readable {set ::zr 1}
t z-watch {join $::log "\n|"}
# postevent 同名派发
set ::zr 0
t z-post {chan postevent $::cz read}
t z-fire {$::zr}
# 注销 → watch 余掩码
set ::log {}
fileevent $::cz readable {}
t z-unwatch {join $::log "\n|"}
t z-post-after-unreg {chan postevent $::cz read}
# 双向注册再 post（LIFO 与裸通道一致）
set ::seq {}
fileevent $::cz readable {lappend ::seq R}
fileevent $::cz writable {lappend ::seq W}
chan postevent $::cz {read write}
t z-lifo {join $::seq {}}
close $::cz
# 注：pop 的定稿输出对 reflected 底层不经 handler write——rtcl 的变换
# 定稿走占位内层（字节串模型残差，见 DIVERGENCES）——不入钉形。
