# 对象 churn RSS 门（ARCH-TODO B1 止血，2026-12-05）：80k 次
# [C new] → 调空方法 → destroy 的峰值 RSS 与墙钟——oo_ns 事件史时代的
# 每对象 ~130 字节簿记泄漏（80k ≈ +10MB）由 B1 增量表消除后，rtcl 的
# 增量应回到 oracle 量级（oracle +0MB）。基线记录见 bench/BASELINE.md
# 尾部 B1 节；门 = rtcl 增量 ≤ oracle 增量 + 8MB。
proc rss {} { set f [open /proc/self/statm]; set d [read $f]; close $f; return [expr {[lindex $d 1] * 4 / 1024}] }
oo::class create C { method m {} { set x 1 } }
set n 80000
set r0 [rss]; set t0 [clock milliseconds]
for {set i 0} {$i < $n} {incr i} { set o [C new]; $o m; $o destroy }
puts "DONE n=$n rss0=${r0}MB rss1=[rss]MB delta=[expr {[rss]-$r0}]MB secs=[expr {([clock milliseconds]-$t0)/1000.0}]"
