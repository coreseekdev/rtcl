# g2_buffered_readevent — 缓冲 readable 事件电平律（tclIO.c UpdateInterest/
# ChannelTimerProc + SYNTHETIC_EVENT_TIME=0（tclIO.h 286）钉形 2026-12-14）。
#
# oracle 律：通道输入缓冲持就绪数据且无 CHANNEL_NEED_MORE_DATA 时，
# readable 处理器**每趟事件环重发**（0ms 合成定时器）——http.test 自带
# httpd 的逐行 gets 协议（httpdRead 一次 gets 一行）依赖此律：一次写入
# 多行时 handler 逐行触发直至读尽。原 rtcl buffered_read_fired 边沿
# 锁存（一次缓冲边沿只发一次）使 http.test 在 "Test with ThreadLevel 0"
# 挂死（httpd 读走请求行后死等下一次可读）。
#
# NEED_MORE_DATA 收束面（tclIO.c 8289-8306 注释律）：非阻塞 gets 无完整
# 行返回 -1 → 置位 → 定时重发暂停（partial 行不热旋，oracle 实跑
# partial=单一 -1 面）；成功收束的 gets/read / -encoding/-translation
# fconfigure 复位（本面由 partial 后补齐行界的一次触发承载）。EOF =
# 恒可读面——handler 不摘除即热旋（tclsh 同；本探针按 httpd 协议 eof
# 即摘即关，finite）。
proc t {label script} { set c [catch {uplevel 1 $script} r]; puts "$label|$c|$r" }
set s [socket -server acc 0]
set port [lindex [chan configure $s -sockname] 2]
set ::lines {}
set ::partial {}
set ::done 0
set ::done2 0
proc acc {sock ip p} {
    fconfigure $sock -blocking 0 -translation auto
    fileevent $sock readable [list rd $sock]
}
proc rd {sock} {
    lappend ::lines "[gets $sock line]:$line"
    if {$line eq "" || [eof $sock]} {
        fileevent $sock readable {}
        close $sock
        set ::done 1
    }
}
# 面二：partial 行（无行界）期间 handler 至多一发（NEED_MORE_DATA 面），
# 行界补齐后恢复触发，EOF 收束（httpd eof 摘除协议）。
proc acc2 {sock ip p} {
    fconfigure $sock -blocking 0 -translation auto
    fileevent $sock readable [list rd2 $sock]
}
proc rd2 {sock} {
    if {[eof $sock]} {
        fileevent $sock readable {}
        close $sock
        set ::done2 1
        return
    }
    lappend ::partial "[gets $sock line]:$line"
    if {$line eq "end"} {
        fileevent $sock readable {}
        close $sock
        set ::done2 1
    }
}
proc client1 {} {
    # 不关连接：面一的本相 = 缓冲行（fd 无新边沿）驱动的逐行重发——
    # 服务器侧 handler 读到空行收束（httpd 协议同形）。关连接会让
    # EOF fd 边沿掩蔽缓冲面（master 边沿锁存也能过）。
    set ::c1 [socket 127.0.0.1 $::port]
    puts $::c1 "line1"; puts $::c1 "line2"; puts $::c1 ""; flush $::c1
}
proc client2 {} {
    set ::c2 [socket 127.0.0.1 $::port2]
    puts -nonewline $::c2 "part"; flush $::c2
    after 150 {puts $::c2 "end\n"; flush $::c2; close $::c2}
}
proc wr {} {
    set s2 [socket -server acc2 0]
    set ::port2 [lindex [chan configure $s2 -sockname] 2]
    after 100 client2
}
after 100 client1
after 200 wr
after 3000 {set ::done 1; set ::done2 1; set ::TIMEOUT 1}
vwait ::done
puts "lines=[llength $::lines] content=$::lines timeout=[info exists ::TIMEOUT]"
vwait ::done2
puts "partial=[llength $::partial] shape=$::partial done2=$::done2"
puts BUFRE_OK
