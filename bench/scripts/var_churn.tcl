# variable 簿记 churn 门（ARCH-TODO C1 止血，2026-12-05）：5000 个各带
# 100KB 数据的对象建完销毁 ×2 轮——值不泄漏（数据随对象回收），第二
# 轮增量应 ≈ 第一轮（线性簿记残留可见）。oracle +0MB/+0MB。
proc rss {} { set f [open /proc/self/statm]; set d [read $f]; close $f; return [expr {[lindex $d 1] * 4 / 1024}] }
oo::class create C { method m {} { variable data; set data [string repeat x 100000] } }
set r0 [rss]
for {set i 0} {$i < 5000} {incr i} { set o [C new]; $o m; $o destroy }
set r1 [rss]
for {set i 0} {$i < 5000} {incr i} { set o [C new]; $o m; $o destroy }
set r2 [rss]
puts "DONE rss0=${r0} rss1=${r1} d1=[expr {$r1-$r0}] rss2=${r2} d2=[expr {$r2-$r1}]"
