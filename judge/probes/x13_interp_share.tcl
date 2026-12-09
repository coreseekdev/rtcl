# X13: interp share / interp transfer 共享通道模型探针
# 对标 tclInterp.c (OPT_SHARE/OPT_TRANSFER) + tclIO.c (Tcl_RegisterChannel/Tcl_UnregisterChannel)
proc show {label script} {
    set rc [catch {uplevel 1 $script} r opts]
    set ec ""
    if {[dict exists $opts -errorcode]} {
        set ec [dict get $opts -errorcode]
    }
    puts "$label|$rc|$r|$ec"
}

# 1) 参数校验与错误序 (src -> chan -> dst)
show share_0 {interp share}
show share_1 {interp share {}}
show share_2 {interp share {} stdout}
show share_4 {interp share {} stdout {} extra}
show transfer_0 {interp transfer}
show bad_src {interp share nosrc nochan nodst}
show bad_chan {interp share {} nochan nodst}
show bad_dst {interp share {} stdout nodst}

# 2) interp-15.2 / 15.4 / 15.5 / 15.6 / 15.7 / 15.8: share & transfer (普通与 -safe)
set fn1 [file join /tmp rtcl_x13_share_[pid]_1.txt]
set f [open $fn1 w]
interp create z
interp share {} $f z
z eval [list puts -nonewline $f "hello"]
z eval [list close $f]
puts "after_child_close_parent_has|[expr {$f in [chan names]}]"
puts -nonewline $f "world"
close $f
set r [open $fn1 r]
puts "share_content|[read $r]"
close $r
interp delete z
file delete -force $fn1

# safe interp share & transfer
set fn2 [file join /tmp rtcl_x13_share_[pid]_2.txt]
interp create -safe xsafe
show safe_no_stdout {xsafe eval {puts hi}}
interp share {} stdout xsafe
show safe_gets_stdout {xsafe eval {gets stdout}}
set f [open $fn2 w]
interp share {} $f xsafe
xsafe eval [list puts -nonewline $f "safe_ok"]
show safe_gets_w {xsafe eval [list gets $f]}
xsafe eval [list close $f]
close $f
set r [open $fn2 r]
puts "safe_share_content|[read $r]"
close $r
set f [open $fn2 w]
interp transfer {} $f xsafe
puts "transfer_parent_has|[expr {$f in [chan names]}]"
puts "transfer_child_has|[expr {$f in [xsafe eval {chan names}]}]"
xsafe eval [list puts -nonewline $f "transferred"]
xsafe eval [list close $f]
show transfer_parent_close [list close $f]
set r [open $fn2 r]
puts "transfer_content|[read $r]"
close $r
interp delete xsafe
file delete -force $fn2

# 3) 幂等 share 与自传 transfer
set fn3 [file join /tmp rtcl_x13_share_[pid]_3.txt]
set f [open $fn3 w+]
interp create c1
interp share {} $f c1
interp share {} $f c1
c1 eval [list close $f]
puts "idempotent_parent_has|[expr {$f in [chan names]}]"
interp share {} $f {}
puts "self_share_has|[expr {$f in [chan names]}]"
interp transfer {} $f {}
puts "self_transfer_has|[expr {$f in [chan names]}]"
interp delete c1
file delete -force $fn3

# 4) 共享 fconfigure 状态 + 独立 per-interp fileevent + interp delete 摘引用
set fn4 [file join /tmp rtcl_x13_share_[pid]_4.txt]
set f [open $fn4 w+]
interp create x
interp create y
interp share {} $f x
interp share {} $f y
fconfigure $f -translation crlf
puts "shared_trans|[x eval [list fconfigure $f -translation]]"
x eval [list fileevent $f readable {hx}]
y eval [list fileevent $f readable {hy}]
puts "fe_iso|[fileevent $f readable]|[x eval [list fileevent $f readable]]|[y eval [list fileevent $f readable]]"
interp transfer x $f y
puts "fe_after_x_transfer|[expr {$f in [x eval {chan names}]}]|[y eval [list fileevent $f readable]]"
interp share y $f x
puts "fe_after_reshare|[x eval [list fileevent $f readable]]"
interp delete x
interp delete y
puts "after_del_parent_has|[expr {$f in [chan names]}]"
close $f
file delete -force $fn4

# 5) 跨 interp 通道命名面（share 同名注册 + 子表视图）
# 注：子 interp 自开通道的 fileN 命名序是 rtcl 既有分歧面（per-table
# 最低空闲 vs oracle fd 全局序），不入钉形（见 X13 报告）。
set fn5 [file join /tmp rtcl_x13_share_[pid]_5.txt]
set fn6 [file join /tmp rtcl_x13_share_[pid]_6.txt]
interp create n1
set fa [open $fn5 w+]
set fb2 [open $fn6 w+]
interp share {} $fa n1
interp share {} $fb2 n1
puts "n1_has_both|[expr {($fa in [n1 eval {chan names}]) && ($fb2 in [n1 eval {chan names}])}]"
puts "n1_names|[n1 eval {chan names}]"
puts "main_names|[chan names]"
n1 eval [list close $fa]
puts "main_keeps_fa|[expr {$fa in [chan names]}] n1_drops_fa|[expr {$fa ni [n1 eval {chan names}]}]"
n1 eval [list close $fb2]
close $fa
close $fb2
interp delete n1
file delete -force $fn5 $fn6

# 6) io-29.35 核心链: socket + accept + 双子解释器共享 + main close + y close + update 触发 x readit 收 hello/EOF 并 close
interp create sx
interp create sy
set s [socket -server accept_2935 -myaddr 127.0.0.1 0]
proc accept_2935 {ch a p} {
    puts $ch hello
    close $ch
}
set c [socket 127.0.0.1 [lindex [fconfigure $s -sockname] 2]]
interp share {} $c sx
interp share {} $c sy
close $c
sx eval {
    set ::got {}
    proc readit {ch} {
        set line [gets $ch]
        if {[eof $ch]} {
            lappend ::got EOF
            close $ch
        } else {
            lappend ::got $line
        }
    }
}
sy eval {
    set ::got {}
    proc readit {ch} {
        set line [gets $ch]
        if {[eof $ch]} {
            lappend ::got EOF
            close $ch
        } else {
            lappend ::got $line
        }
    }
}
sx eval [list fileevent $c readable [list readit $c]]
sy eval [list fileevent $c readable [list readit $c]]
sy eval [list close $c]
update
close $s
puts "io2935_sx_got|[sx eval {set ::got}]"
puts "io2935_sy_got|[sy eval {set ::got}]"
puts "io2935_sx_closed|[expr {$c ni [sx eval {chan names}]}]"
puts "io2935_sy_closed|[expr {$c ni [sy eval {chan names}]}]"
interp delete sx
interp delete sy
