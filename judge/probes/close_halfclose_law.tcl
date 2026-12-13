# close chan ?direction? 半关律（Tcl_CloseObjCmd → Tcl_CloseEx 单源，
# chan-io-28.6/28.7 + iocmd 面 oracle 钉形 2026-12-13）：方向词唯一前缀
#（w/r 可、"" 歧义），坏词 EC TCL LOOKUP INDEX direction；侧未开 =
# Half-close of X-side...（EC NONE）；双向 = 真半关（管道落侧 fd、
# socket shutdown——对端见 EOF、本侧余向可用、puts 报 wasn't opened
# for writing）；文件族 close2Proc EINVAL = rc1 空消息 EC NONE、侧原
# 样、写侧 flush 恒报 invalid argument（POSIX EINVAL）且队列保留
#（半关时已写穿）；单向关唯一开启方向 = 整关（通道亡）。
proc mask {s} {
    regsub -all {file[0-9]+} $s FILE m
    regsub -all {sock[0-9a-f]+} $m SOCK m
    return $m
}
proc t {label script} {
    if {![info exists ::errorCode]} {set ::errorCode NONE}
    set c [catch {uplevel 1 $script} r]
    puts "$label|$c|[mask $r]|[mask $::errorCode]"
}
set fn /tmp/rtcl_hclaw.txt
file delete $fn
set f [open $fn w]; puts $f abc; close $f

# 只读文件：写侧未开 / 读侧唯一方向（整关）
t ro-w {set f [open $fn r]; set r [catch {close $f write} m o]; close $f; list $r [mask $m] [dict getd $o -errorcode NONE]}
t ro-alive {set f [open $fn r]; catch {close $f write}; set r [read $f]; close $f; set r}
t ro-full {set f [open $fn r]; set r [catch {close $f read} m o]; list $r [mask $m] [dict getd $o -errorcode NONE]}
t ro-gone {set f [open $fn r]; catch {close $f read}; catch {read $f} m o; list [catch {read $f} m2] [mask $m] [dict getd $o -errorcode NONE]}

# r+ 文件：双向半关 = EINVAL 空消息面 + 读侧原样 / 写侧 flush 死位
t rplus-read {set f [open $fn r+]; set r [catch {close $f read} m o]; set rc [catch {seek $f 0; puts -nonewline $f x; flush $f} m2]; close $f; list $r [mask $m] [dict getd $o -errorcode NONE] $rc [mask $m2]}
t rplus-write {set f [open $fn r+]; set r [catch {close $f write} m o]; list $r [mask $m] [dict getd $o -errorcode NONE]}
t rplus-read-after {set f [open $fn r+]; catch {close $f write}; seek $f 0; set r [read $f]; set rc [catch {close $f} m2]; list $r $rc [mask $m2]}
t rplus-flush {set f [open $fn r+]; catch {close $f write}; set r [catch {flush $f} m o]; close $f; list $r [mask $m] [dict getd $o -errorcode NONE]}
t rplus-puts-tail {set f [open $fn r+]; fconfigure $f -buffering none; seek $f 0 end; catch {close $f write}; set r [catch {puts -nonewline $f cd} m o]; close $f; list $r [mask $m] [dict getd $o -errorcode NONE]}
t rplus-queue {set f [open $fn r+]; seek $f 0 end; puts -nonewline $f zz; catch {close $f write}; set g [open $fn r]; set mid [read $g]; close $g; set rc [catch {close $f} m2]; set g [open $fn r]; set fin [read $g]; close $g; list $rc $mid $fin}

# 坏方向词 / 歧义词 / wrong-args
t bad {set f [open $fn r]; set r [catch {close $f xyz} m o]; close $f; list $r [mask $m] [dict getd $o -errorcode NONE]}
t amb {set f [open $fn r]; set r [catch {close $f ""} m o]; close $f; list $r [mask $m] [dict getd $o -errorcode NONE]}
t wa0 {set r [catch {close} m o]; list $r [mask $m] [dict getd $o -errorcode NONE]}
t wa3 {set f [open $fn r]; set r [catch {close $f a b} m o]; close $f; list $r [mask $m] [dict getd $o -errorcode NONE]}

# 管道半关写（chan-io-28.6 面）：子进程见 EOF 续答、读侧收全、
# puts 报 wasn't opened for writing、单向余读半关 = 整关。
set catw [open /tmp/rtcl_hclaw_cat.tcl w]
puts $catw {fconfigure stdin -translation binary; fconfigure stdout -translation binary; set d [read stdin]; puts -nonewline "got:$d"; flush stdout}
close $catw
set exe [info nameofexecutable]
t pipe-hw {set ff [open "|[list $exe /tmp/rtcl_hclaw_cat.tcl]" r+]; fconfigure $ff -buffering none; puts -nonewline $ff Hey; flush $ff; close $ff w; set acc {}; set done {}; after 3000 {set ::done TIMEOUT}; fileevent $ff readable [list apply {s {if {[gets $s l] < 0} {set ::done EOF} else {set ::acc $l}}} $ff]; vwait ::done; after cancel [after info]; set ec NONE; catch {puts -nonewline $ff zz} m o; set ec [dict getd $o -errorcode NONE]; set rc [catch {close $ff r} m2 o2]; set ec2 [dict getd $o2 -errorcode NONE]; set rf [catch {close $ff} m3]; list $acc $done [mask $m] $ec $rc [mask $m2] $ec2 $rf}
file delete /tmp/rtcl_hclaw_cat.tcl /tmp/rtcl_hclaw.txt
