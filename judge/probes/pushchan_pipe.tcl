# pushchan 探针 5——管道与 socket 活通道变换（task/pushchan 三通道面
# 的其余两面；文件面在 pushchan_write/read）。
# 钉形（tclsh9.1 逐字节，通道名/端口归一）：
# - 管道读面：open |cat 的 gzip 字节经 gunzip 变换读回；
# - socket 面：server 侧 accept 通道 push gunzip、client 写 one-shot
#   gzip 字节、read 解出（accept 推进后 read）；
# - 通道名归一：fileN/sockX/端口（既有探针同款）。
proc sm {s} { string map {\n <NL>} $s }
proc norm {s} {
    regsub -all {file[0-9]+} $s fileX s
    regsub -all {sock[0-9a-f]+} $s sockX s
    regsub -all {(localhost|127\.0\.0\.1) [0-9]+} $s {\1 PORT} s
    return $s
}
proc t {label script} {
    set rc [catch {uplevel 1 $script} m o]
    if {$rc} {
        set ec "-"
        if {[dict exists $o -errorcode]} { set ec [dict get $o -errorcode] }
        puts "$label ERR: [sm [norm $m]] | EC: $ec"
    } else {
        puts "$label OK: [sm [norm $m]]"
    }
}
proc slurp {path} {
    set f [open $path r]; chan configure $f -translation binary
    set raw [read $f]; close $f
    return $raw
}

# == 管道读面 ==========================================================
t p-pipe-inflate {
    file delete /tmp/pushchan_pp.bin
    set w [open /tmp/pushchan_pp.bin w]; chan configure $w -translation binary
    set t [zlib push gzip $w]
    puts $t "pipe body line A"
    puts $t "pipe body line B"
    close $t
    set p [open "|cat /tmp/pushchan_pp.bin" r]
    chan configure $p -translation binary
    set u [zlib push gunzip $p]
    set out [read $u]
    set eofq [eof $u]
    chan pop $u
    close $p
    list out=$out eof=$eofq
}
t p-pipe-gets-loop {
    set p [open "|cat /tmp/pushchan_pp.bin" r]
    chan configure $p -translation binary
    set u [zlib push gunzip $p]
    set acc {}
    while {[gets $u line] >= 0} { lappend acc $line }
    close $u
    set acc
}

# == socket 面（单 server 单 accept——rtcl 既有泵的多次 accept/双 server
#    序列面未接（sockev 归档域）；gets 面由管道读面覆盖） =================
proc sacc {ch h p} { set ::sch $ch }
t s-socket-gunzip {
    set srv [socket -server sacc 21995]
    set cli [socket 127.0.0.1 21995]
    set n 0
    while {![info exists ::sch] && $n < 40} { incr n; after 25 {set ::g 1}; vwait ::g }
    chan configure $::sch -translation binary
    chan configure $cli -translation binary
    set u [zlib push gunzip $::sch]
    set q [chan configure $u]
    set haskeys [expr {[string first "-checksum 0 -header" $q] >= 0}]
    puts -nonewline $cli [zlib gzip "sock payload\n"]
    flush $cli
    set out [read $u]
    set eofq [eof $u]
    close $u
    close $cli
    close $srv
    list out=$out eof=$eofq haskeys=$haskeys
}
