# N3 return 选项族（tclResult.c TclMergeReturnOptions/GetReturnOptions 对
# 应物）：-options 展开/合并、未知键保留、-code 范围、-errorstack、time/
# timerate 错误面。cmdMZ.test 1.x/2.x/5.x/6.x 钉形。
proc dictSort {d} {return [lsort -stride 2 -index 0 $d]}
set r {}
lappend r [catch {return -options foo} m]; lappend r $m
lappend r [catch {return -code 0x100000000} m]; lappend r $m
lappend r [catch {return -bar soom} -> foo]; lappend r [dictSort $foo]
lappend r [catch {return -code error -errorstack [list CALL a CALL b] yo} -> foo]; lappend r [dictSort $foo] [info errorstack]
lappend r [catch {return -level 0 -options {-foo 1} -options {-bar 2}} -> foo]; lappend r [dictSort $foo]
lappend r [catch {return -level 0 -options {-options {-foo 1} -options {-bar 2}}} -> foo]; lappend r [dictSort $foo]
# try 处理器重抛一致性（error-15.10 矩阵形）
set level 1; set code 0; set extras {-bar soom}
set script {return -level $level -code $code {*}$extras foo}
catch $script m1 o1
catch {try $script on $code {x y} {return -options $y $x}} m2 o2
set o1 [lsort -stride 2 $o1]
set o2 [lsort -stride 2 $o2]
lappend r [expr {$o1 eq $o2 ? "ok" : "mismatch"}]
# time 错误面
lappend r [catch {time x b} m]; lappend r $m
lappend r [time { } -12456]
lappend r [catch {timerate -overhead b {} a} m]; lappend r $m
# timerate break/continue 转常规完成（6.8/6.8.1 形——只看完成码）
lappend r [catch {timerate {break}} m]
lappend r [catch {timerate {continue; return -code error "unexpected"}} m]
puts [join $r |]
