# N3 tcl::process 家族：exec & / open | 子进程登记 + list/status/purge/
# autopurge 语义（tclProcess.c 对应物，process.test 4.x-7.x 钉形）。
# 自调子进程模式：rtcl <本脚本> probe-noop-child → 静默退出码 0；
# probe-exit-3 → 退出码 3。
if {[lindex $argv 0] eq "probe-noop-child"} { exit 0 }
if {[lindex $argv 0] eq "probe-exit-3"} { exit 3 }
set out {}
# 错误面（process-1.x/2.x + 语法族）
lappend out [catch {tcl::process status -bogus} m]; lappend out $m
lappend out [catch {tcl::process status a b} m]; lappend out $m
lappend out [catch {tcl::process status notap} m]; lappend out $m
lappend out [catch {tcl::process purge notap} m]; lappend out $m
lappend out [catch {tcl::process list x} m]; lappend out $m
lappend out [catch {tcl::process autopurge xyz} m]; lappend out $m
# 空表面（autopurge 默认 1）
lappend out [llength [tcl::process list]]
lappend out [dict size [tcl::process status]]
# exec & 单子进程：list 1、status -wait = 0、再查同值、purge 清面
tcl::process autopurge 0
set pid [exec [info nameofexecutable] [info script] probe-noop-child &]
lappend out [llength [tcl::process list]]
lappend out [expr {[lsearch -exact [tcl::process list] $pid] >= 0}]
set st1 [tcl::process status -wait]
lappend out [dict size $st1]
lappend out [dict get $st1 $pid]
lappend out [lindex [tcl::process status $pid] 1]
# 非零退出 = {1 msg {CHILDSTATUS pid code}}
set pid2 [exec [info nameofexecutable] [info script] probe-exit-3 &]
set st2 [tcl::process status -wait $pid2]
lappend out [lindex [lindex $st2 $pid2] 0]
lappend out [lindex [lindex $st2 $pid2] 1]
lappend out [lindex [lindex $st2 $pid2] 2 0]
lappend out [lindex [lindex $st2 $pid2] 2 1]
lappend out [lindex [lindex $st2 $pid2] 2 2]
# autopurge 恢复 + purge 清面（终态子进程清空）
tcl::process purge
lappend out [llength [tcl::process list]]
tcl::process autopurge 1
# open | 管线登记（pid 可见、-wait 收割）
set f [open "|[info nameofexecutable] [info script] probe-noop-child"]
set pid3 [pid $f]
lappend out [expr {[lsearch -exact [tcl::process list] $pid3] >= 0}]
lappend out [dict get [tcl::process status -wait $pid3] $pid3]
close $f
tcl::process purge
puts [join $out |]
