# io.test B-face: 后台写溢出（TclCopyChannel 写侧非阻塞律）与 fcopy
# 读侧续传时序。子进程 = 同二进制（info nameofexecutable，tcltest
# [interpreter] 同律）。
#   b1 = io-53.3（background read underflow）：父逐行喂 stdin，子 fcopy
#        stdin→stdout 逐行回显——line2 必须在 done 前回显（d7e5dd32 后
#        的面余时序差钉形）。
#   b2 = io-53.4（background write overflow）：父对非阻塞管道 puts
#        266KB——不报 EAGAIN；fileevent 读侧集满全量后 vwait 收束。
set self [info nameofexecutable]
set d /tmp
proc t {label script} {
    if {![info exists ::errorCode]} {set ::errorCode NONE}
    set c [catch {uplevel 1 $script} r]
    puts "$label|$c|$r|EC=$::errorCode"
}

# ---- b1: io-53.3 ----
file delete $d/rtcl_b53_pipe.tcl $d/rtcl_b53_out.txt
set w [open $d/rtcl_b53_pipe.tcl w]
puts -nonewline $w {
    puts ready
    flush stdout
    fcopy stdin stdout -command { set x }
    vwait x
    set f [}
puts $w [list open $d/rtcl_b53_out.txt w]]
puts $w {
    fconfigure $f -translation lf
    puts $f "done"
    close $f
}
close $w
t b1 {
    set p [open "|[list $::self $::d/rtcl_b53_pipe.tcl]" r+]
    set result [gets $p]
    puts $p line1
    flush $p
    lappend result [gets $p]
    puts $p line2
    flush $p
    lappend result [gets $p]
    close $p
    after 500
    set f [open $::d/rtcl_b53_out.txt]
    lappend result [read $f]
    close $f
    set result
}

# ---- b2: io-53.4 ----
file delete $d/rtcl_b54_pipe.tcl
set w [open $d/rtcl_b54_pipe.tcl w]
puts $w {
    puts ready
    fcopy stdin stdout -command { set x }
    vwait x
}
close $w
t b2 {
    set big [string repeat b 64]\n
    for {set i 0} {$i < 12} {incr i} {append big $big}
    set p [open "|[list $::self $::d/rtcl_b54_pipe.tcl]" r+]
    set result [gets $p]
    fconfigure $p -blocking 0
    set werr [catch {puts $p $big} wm]
    flush $p
    set result ""
    fileevent $p read [namespace code {
        append result [read $::p 1024]
        if {[string length $result] >= [string length $::big]+1} {
            set ::x done
        }
    }]
    set ::x wait
    after 8000 {set ::x timeout}
    vwait ::x
    set n [string length $result]
    close $p
    list werr=$wm x=$::x len>0=[expr {$n > [string length $big]}]
}
