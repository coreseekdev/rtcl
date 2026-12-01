# 通道残差收口批 B1：文件/管道面就绪触发（fileevent + vwait）
# oracle 9.1 逐字节钉形：文件 writable/readable、管道 readable/writable。

# 1. 文件 writable + readable
set path "/tmp/chanres_filepipe_[pid].txt"
set wf [open $path w]
set wfired 0
fileevent $wf writable {
    incr ::wfired
    puts $::wf "alpha"
    puts $::wf "beta"
    fileevent $::wf writable {}
}
vwait wfired
close $wf

set rf [open $path r]
set lines {}
set rdone 0
fileevent $rf readable {
    if {[gets $::rf line] >= 0} {
        lappend ::lines $line
    } else {
        fileevent $::rf readable {}
        set ::rdone 1
    }
}
vwait rdone
close $rf
file delete -force $path
puts "file | wfired=$wfired | lines=$lines"

# 2. 管道 readable（exec 直拆词，oracle 与 rtcl 同形）
set pf [open "|printf p1\\np2\\n" r]
set plines {}
set pdone 0
fileevent $pf readable {
    if {[gets $::pf line] >= 0} {
        lappend ::plines $line
    } else {
        fileevent $::pf readable {}
        set ::pdone 1
    }
}
vwait pdone
close $pf
puts "pipe_r | plines=$plines"

# 3. 管道 writable + readable（cat 双向）
set rw [open [list |cat] r+]
fconfigure $rw -buffering line
set wdone 0
fileevent $rw writable {
    puts $::rw "echo1"
    fileevent $::rw writable {}
    set ::wdone 1
}
vwait wdone
set got ""
set r2done 0
fileevent $rw readable {
    if {[gets $::rw line] >= 0} {
        set ::got $line
        fileevent $::rw readable {}
        set ::r2done 1
    }
}
vwait r2done
close $rw
puts "pipe_rw | wdone=$wdone | got=$got"
