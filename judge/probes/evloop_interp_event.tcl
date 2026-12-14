# evloop_interp_event — E 批保守行为钉形（事件环路 × interp 生命周期）
#
# ① 事件脚本对句柄 path 的字面求值：after 入队引用 child 句柄 →
#    rename 句柄后事件按字面触发（invalid command 后台错误，句柄新名
#    不被感知——事件脚本无解析期绑定）。
# ② 删除在飞 interp：child 有 pending timer → interp delete → update
#    不复活（句柄已亡，事件若仍触发即句柄缺失错误形）。
# ③ child 自身 vwait 与 master 泵程：单进程共享事件队列——child 的
#    vwait 泵 master 的 timer（回调在注册侧 interp 求值）。
# ④ child fileevent 在 master update 期触发（io-29.35 同族：事件的
#    interp 归属按 channel 注册侧）。
# oracle 逐字节钉定；rtcl 同形 = 保守一致记录，异形 = 真分歧修复。

proc show {label script} {
    set code [catch [list eval $script] r opt]
    set ec "-"
    if {$code != 0} { catch {set ec [dict get $opt -errorcode]} }
    catch {interp delete child}
    catch {interp delete child2}
    catch {interp delete c1}
    puts "$label|code=$code|[string map [list \n ^] $r]|$ec"
}

# ① rename 后字面触发
show "rename-then-fire" {
    interp create child
    child eval {set v absent}
    after 30 {child eval {set v hit}}
    rename child child2
    after 80
    update
    set r [list [child2 eval {set v}]]
    interp delete child2
    set r
}

# ①b rename 后按新名入队、旧名事件仍按字面报错（后台错误收集形）
show "rename-bg-error" {
    interp create child
    child eval {proc bgerror {m} {set ::bg $m}}
    child eval {set ::bg none}
    after 20 {child eval {set q 1}}
    rename child child2
    update
    after 60
    update
    set r [list [child2 eval {set ::bg}] [catch {child eval {set q 1}} m] $m]
    interp delete child2
    set r
}

# ② 删除在飞 interp（pending timer 随 interp 亡）
show "delete-inflight" {
    interp create child
    child eval {set v absent; after 20 {set v hit}}
    interp delete child
    after 80
    update
    set r "survived"
    set r
}

# ③ child vwait 泵 master timer
show "child-vwait-pumps-master" {
    interp create c1
    set ::mtimer {}
    after 30 {lappend ::mtimer fired}
    set r [c1 eval {
        set ::cv {}
        after 60 {set ::cv done}
        vwait ::cv
        set ::cv
    }]
    set out [list $r $::mtimer]
    interp delete c1
    set out
}

# ④ child fileevent 在 master update 期触发
show "child-fileevent-master-update" {
    interp create c1
    set fn [file join [pwd] .evt_probe_[pid].tmp]
    set f [open $fn w]
    puts $f hello
    close $f
    set rf [open $fn r]
    interp share {} $rf c1
    c1 eval {
        set ::got {}
        proc rd {ch} {
            set line [gets $ch]
            if {[eof $ch]} {lappend ::got EOF; close $ch} else {lappend ::got $line}
        }
    }
    c1 eval [list fileevent $rf readable [list rd $rf]]
    update
    after 50
    update
    set r [c1 eval {set ::got}]
    interp delete c1
    close $rf
    file delete -force $fn
    set r
}
