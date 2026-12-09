# 管线打开面（tclPipe.c TclCreatePipeline——io-bug-73bb43fb-3/-4、
# io-29.25 钉形 2026-12-10）：多行 herestring 整元保真、两段管线 +
# > 重定向、close 子进程面（stderr 捕获 / CHILDSTATUS）。
set script {
  fconfigure stdout -translation binary
  puts -nonewline "START-"; flush stdout
  puts -nonewline [encoding convertto utf-8 \u30B3]; flush stdout
  puts -nonewline "-DONE"; flush stdout
}
set f [open [list | [info nameofexecutable] << $script]]
fconfigure $f -encoding utf-8 -profile strict -blocking 0 -buffersize 10 -translation lf -eofchar {}
set e ""; set n 0
while {[string length $e] < 12 && $n < 50} {
    set c [catch {read $f 12} chunk]
    if {$c} { append e "ERR:$chunk"; break }
    append e $chunk
    after 10
    incr n
}
close $f
set k [string map [list \u30B3 KO] $e]
puts "RB|[expr {[string length $e] >= 12 ? "OK" : "STUCK($n)"}]|$k"

file delete /tmp/rtclpipe_out.bin
set exe [info nameofexecutable]
set catw [open /tmp/rtclpipe_cat.tcl w]
puts $catw {fconfigure stdin -translation binary; fconfigure stdout -translation binary; set d [read stdin]; puts -nonewline $d}
close $catw
set p [open "|[list $exe /tmp/rtclpipe_cat.tcl | $exe /tmp/rtclpipe_cat.tcl > /tmp/rtclpipe_out.bin]" w]
puts $p "Line 1"
puts $p "Line 2"
close $p
after 100
set g [open /tmp/rtclpipe_out.bin r]
set x [read $g]
close $g
puts "PIPE|<[string map [list \n \\n] $x]>"

set errf /tmp/rtclpipe_err.bin
file delete $errf
set q [open "|[list $exe /tmp/rtclpipe_cat.tcl 2> $errf]" r]
close $q
puts "TWOERR|[file exists $errf]"

set exit7 [open /tmp/rtclpipe_exit7.tcl w]
puts $exit7 {exit 7}
close $exit7
set q2 [open "|[list $exe /tmp/rtclpipe_exit7.tcl]"]
set code [catch {close $q2} msg opts]
# 子进程 pid 随引擎而异——EC 只钉类与退出码（CHILDSTATUS <pid> 7）。
set ec [dict get $opts -errorcode]
puts "EXIT7|$code|$msg|[lindex $ec 0] [lindex $ec 2]"

set stderrw [open /tmp/rtclpipe_stderr.tcl w]
puts $stderrw {puts stderr AB}
close $stderrw
set q3 [open "|[list $exe /tmp/rtclpipe_stderr.tcl]"]
set code [catch {close $q3} msg3 opts3]
puts "STDERRCAP|$code|<$msg3>|[dict get $opts3 -errorcode]"
