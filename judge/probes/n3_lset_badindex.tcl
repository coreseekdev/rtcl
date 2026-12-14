# N3 lset 家族：越界错误文本/errorCode + 读 trace 传播（oracle 9.1 钉形）
# lset.test 4.3/4.4/4.5a/4.5b/4.9-4.12/8.5-8.12 族（msg + -errorcode）与
# lset-1.3（读 trace 失败必须中断 lset）。
set out {}
set a {x y z}
lappend out [catch {lset a [list -1] w} m o]; lappend out $m [dict get $o -errorcode]
lappend out [catch {lset a [list 4] w} m o]; lappend out $m [dict get $o -errorcode]
lappend out [catch {lset a [list end+2] w} m o]; lappend out $m [dict get $o -errorcode]
lappend out [catch {lset a [list end--2] w} m o]; lappend out $m [dict get $o -errorcode]
set a {{b c} {d e} {f g}}
lappend out [catch {lset a 2 end+2 h} m o]; lappend out $m [dict get $o -errorcode]
lappend out [catch {lset a {2 3} h} m o]; lappend out $m [dict get $o -errorcode]
lappend out [catch {lset a {2 end--2} h} m o]; lappend out $m [dict get $o -errorcode]
set a {x y}
lappend out [catch {lset a {1 2} w} m o]; lappend out $m [dict get $o -errorcode]
# 读 trace 失败传播（lset-1.3）
proc failTrace {name1 name2 op} {error "trace failed"}
set noRead {}
trace add variable noRead read failTrace
lappend out [catch {lset noRead 0 {}} m]; lappend out $m
# 增长语义不变（尾索引 = len 可追加；中间层不可增长）
set a {x y}
lappend out [catch {lset a 2 w} m]; lappend out $m $a
set a {{b c}}
lappend out [catch {lset a {0 2} w} m]; lappend out $m $a
set a {x y}
lappend out [catch {lset a {0 1 0} w} m]; lappend out $m $a
puts [join $out |]
