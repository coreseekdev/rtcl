# N3 env 家族：environ 权威面（tclEnv.c 对应物）。env 元素读写直通进程
# 环境，跨 interp 即时互见；unset env detach 面（env.test 1.x/5.x/7.x）。
set out {}
# 直写直读 + 子进程可见（putenv）
set env(N3EV) hello
set f [open "|/usr/bin/env" r]
set d [read $f]; close $f
lappend out [expr {[string first "N3EV=hello" $d] >= 0}]
unset env(N3EV)
set f [open "|/usr/bin/env" r]
set d [read $f]; close $f
lappend out [expr {[string first "N3EV=" $d] < 0}]
# 子 interp 写 → 父读（environ 回拉）；父删 → 子读失败
interp create k1
k1 eval {set env(N3EV2) fromchild}
lappend out [set env(N3EV2)]
lappend out [expr {"N3EV2" in [array names env]}]
unset env(N3EV2)
lappend out [k1 eval {catch {set env(N3EV2)}}]
# 覆写互见
set env(N3EV3) v1
lappend out [k1 eval {set env(N3EV3)}]
k1 eval {set env(N3EV3) v2}
lappend out [set env(N3EV3)]
unset env(N3EV3)
# upvar #0 元素链接写 → putenv + 子 interp 可见（7.5/7.7 形）
apply {{} {
    upvar #0 env(N3EV4) var
    set var linked
}}
lappend out [set env(N3EV4)]
set f [open "|/usr/bin/env" r]
set d [read $f]; close $f
lappend out [expr {[string first "N3EV4=linked" $d] >= 0}]
unset env(N3EV4)
# detach：unset env 后写不再入进程环境（5.2 形）
interp create k2
k2 eval {unset env; set env(N3EV5) gone}
set f [open "|/usr/bin/env" r]
set d [read $f]; close $f
lappend out [expr {[string first "N3EV5=" $d] < 0}]
lappend out [info exists env(N3EV5)]
interp delete k2
interp delete k1
unset -nocomplain env(N3EV5)
puts [join $out |]
