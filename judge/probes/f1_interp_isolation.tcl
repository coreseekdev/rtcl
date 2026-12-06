# F1 隔离探针（ARCH-TODO 1.5 标准库预编译快照 / 跨 Interp 复用）：
# 守卫原文「两个 Interp 的 auto_path/tcl_library/全局变量互不影响」。
# 快照复用形态（第 2/3 个子 interp = 从进程级编译快照物化）与首
# interp 的可见表面逐字一致；任一 interp 的全局/命名空间/proc 重定义
# 不越界。比对只做「跨 interp 等值」与双引擎同形面——绝对清单
# （auto_path 元素数/info procs 数/history 在席/父子命令清单差）是
# 已知既有分歧面，不入本探针。
puts "lib=[file tail [set tcl_library]]"
puts "unknown=[namespace which -command unknown]"
puts "pkgsource=[namespace which -command ::tcl::Pkg::source]"
puts "zipfs-find=[namespace which -command ::tcl::zipfs::find]"
interp create a
interp create b
foreach body {unknown auto_load auto_qualify auto_execok ::tcl::Pkg::source} {
    set m [info body $body]
    set ab [a eval [list info body $body]]
    set bb [b eval [list info body $body]]
    puts "body-eq-$body=[string eq $m $ab] [string eq $m $bb] [string eq $ab $bb]"
}
set pc [lsort [info commands]]
set ac [a eval {lsort [info commands]}]
set bc [b eval {lsort [info commands]}]
puts "children-cmds-eq=[string eq $ac $bc]"
puts "children-procs-eq=[string eq [a eval {lsort [info procs]}] [b eval {lsort [info procs]}]]"
puts "children-platform-eq=[string eq [a eval {array get tcl_platform}] [b eval {array get tcl_platform}]]"
puts "children-mathop-eq=[string eq [a eval {lsort [info commands ::tcl::mathop::*]}] [b eval {lsort [info commands ::tcl::mathop::*]}]]"
puts "children-lib-eq=[string eq [a eval {set tcl_library}] [b eval {set tcl_library}]]"
puts "pkg-present=[b eval {package present Tcl}]=[a eval {package present Tcl}]"
# 隔离面：a 的全局/auto_path/tcl_library/proc 重定义不越界（b 与父
# 不受影响）。
a eval {set f1probe 42; lappend auto_path /f1/isol/dir; set tcl_library /f1/isol/lib
    proc f1_isol_proc {} { return 1 }; proc unknown args {return A-SHADOW}}
puts "a-probe=[a eval {set f1probe}]"
puts "m-probe=[info exists f1probe]"
puts "b-probe=[b eval {info exists f1probe}]"
puts "a-unknown=[a eval {unknown}]"
puts "b-unknown-kept=[string eq [info body unknown] [b eval {info body unknown}]]"
puts "b-isolproc=[b eval {namespace which -command f1_isol_proc}]"
puts "b-lib-kept=[string eq [file tail [set tcl_library]] [file tail [b eval {set tcl_library}]]]"
puts "m-auto-kept=[string eq $auto_path [b eval {set auto_path}]]"
# 反向：b 的 proc 定义不越界（定义点隔离——父/a 均不可见）。
b eval {proc f1ctr {} { return 7 }}
puts "f1ctr-b=[b eval {f1ctr}]"
puts "f1ctr-m=[namespace which -command f1ctr]"
puts "f1ctr-a=[a eval {namespace which -command f1ctr}]"
# 错误信息/errorInfo 装饰同形；错误面来自快照物化 interp。
puts "err-shape=[catch {b eval {error boom}} m2];$m2"
puts "errinfo-head=[string range $errorInfo 0 9]"
puts "unknown-err=[catch {b eval {nosuchcmd_xyz}} m3];$m3"
puts "unknown-err-head=[string range $m3 0 27]"
