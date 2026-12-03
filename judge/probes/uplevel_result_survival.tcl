# probe: uplevel_result_survival — uplevel 1 返回值在后续读取/别名拷贝与
# 同帧内命令 rename 之后保持内容与长度完好（整合自 p9g/p9h/p9i/p10 调试切片，
# 归因 c622dd8 布局依赖别名回归防线）。

proc test_uplevel_nsdel {script} {
    set r2 [uplevel 1 $script]
    set r2x $r2
    puts "nsdel: r2=<$r2> r2x=<$r2x> len=[string length $r2]"
    set c [catch {uplevel 1 $script} r]
    puts "nsdel-again: c=$c has_err=[expr {$r ne {}}]"
}
namespace eval ::uplevel_surv_ns {}
set ::uplevel_surv_ns::v 1
test_uplevel_nsdel {namespace delete ::uplevel_surv_ns}

proc test_uplevel_rename {script} {
    set r2 [uplevel 1 $script]
    rename incr ::uplevel_surv_incr_old
    set out "rename: r2=<$r2> len=[string length $r2]"
    rename ::uplevel_surv_incr_old incr
    puts $out
}
test_uplevel_rename {incr ::uplevel_surv_zz 5}
