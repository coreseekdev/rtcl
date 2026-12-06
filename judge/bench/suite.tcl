# perf-gate 基准套件：rtcl `time`（µs/迭代）逐面输出 name: value。
# 面向 = 历次对齐批次的改动候选面 + 通用热路径。proc b 签名统一为
# (name script iters)——所有调用一律 `b 名 {脚本} 迭代数`。
# fixture 自建（/tmp 清扫会回收——套件不得依赖外部预制物）
file mkdir /tmp/perf-gate
close [open /tmp/perf-gate/f1 w]
close [open /tmp/perf-gate/f2 w]

proc b {name script iters} {
    set r [time $script $iters]
    puts "$name: [lindex $r 0]"
}
# 解析热路径（parse_cmd_sub 尾随检查/{*} 标记/rest 字节化面）
b subst-braces { for {set i 0} {$i < 20} {incr i} { set t [list {aa} {bb} {cc}] } } 3000
b cmdsub-braces { for {set i 0} {$i < 20} {incr i} { set x [expr {[string length {hello}] + 1}] } } 3000
b marker-expand { for {set i 0} {$i < 20} {incr i} { set t [concat {*}[list 1 2] {3}] } } 3000
b loop-parse { for {set i 0} {$i < 100} {incr i} { set y [expr {$i * 2}] } } 2000
# 通用分发/字符串/列表
b proc-dispatch { for {set i 0} {$i < 50} {incr i} { set s [string toupper [format %x $i]] } } 3000
b list-ops { set l [list]; for {set i 0} {$i < 50} {incr i} { lappend l $i }; set n [llength [lsort $l]] } 3000
b dict-ops { set d [dict create]; for {set i 0} {$i < 50} {incr i} { dict set d k$i $i }; set n [dict size $d] } 3000
# 对齐批次改动面（亚 µs 面内环 ×N 抬到分辨率带；可能错误的面 catch 包裹）
b tail { for {set i 0} {$i < 20} {incr i} { set t [file tail /usr/share/doc/x/README.md] } } 2000
b dirname { for {set i 0} {$i < 20} {incr i} { set t [file dirname /usr/share/doc/x/README.md] } } 2000
b isdict { for {set i 0} {$i < 20} {incr i} { set t [string is dict {a 1 b 2 c 3}] } } 2000
b clock-fields { catch {::tcl::clock::GetDateFields 1000000 UTC 2361222} } 5000
b clock-jd { catch {::tcl::clock::GetJulianDayFromEraYearMonthDay [dict create era CE year 2026 month 12 dayOfMonth 5] 2361222} } 5000
b close-ch { set h [open /tmp/perf-gate.tmp w]; close $h } 2000
b catch-flow { catch {error boom} } 5000
b glob-plain { glob /tmp/perf-gate/* } 3000
b split-dispatch { catch {::tcl::string::length hello} } 10000
b pkgcfg-get { ::tcl::pkgconfig get threaded } 5000
# 启动面（ARCH-TODO F1 余项 2026-12-06）：interp create+delete = 全新
# Interp 物化全程（stdlib boot 求值重放 + zipfs 卷挂载 + 注册序播种 +
# 子 interp 销毁）——标准库跨 Interp 复用的直接度量（单次进程启动含
# fork/exec 不入面；N 次取均值由 time 迭代数承担）。
b startup { interp create c; interp delete c } 10
