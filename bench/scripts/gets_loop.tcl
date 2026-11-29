# T6 遗留钉形：gets 行循环基准（61 万行，行含 ASCII + 行号，固定内容）。
# 引擎无关（rtcl -f / tclsh9.1 皆可）。数据文件经 GETS_FILE 传入；缺省
# target/audit/gets-loop-610k.txt（不存在则生成一次，存在即复用）。
# 测量：打开文件后只对 while 循环计时，脚本内 3 跑取中位，输出一行整数
# 微秒（Tcl time 命令，count=1）。
#   while {[gets $f line] >= 0} { incr n }
# 用法：GETS_FILE=... <engine> -f bench/scripts/gets_loop.tcl

set path $::env(GETS_FILE)
if {![file exists $path]} {
    set d [file dirname $path]
    file mkdir $d
    set g [open $path w]
    # 固定模板 + 行号：每行 64 字节 ASCII（含 LF），无随机性。
    for {set i 0} {$i < 610000} {incr i} {
        puts $g [format "line %08d the quick brown fox jumps over the lazy dog" $i]
    }
    close $g
}

set total 0
set results {}
for {set round 0} {$round < 3} {incr round} {
    set f [open $path r]
    set n 0
    set us [lindex [time {
        while {[gets $f line] >= 0} { incr n }
    } 1] 0]
    close $f
    if {$n != 610000} {
        puts "BAD count=$n"
        exit 1
    }
    lappend results $us
}
set sorted [lsort -integer $results]
puts [lindex $sorted 1]
