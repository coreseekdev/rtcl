# e2: 子 interp 通道命名 = 进程全局 fd 序 + share 同名异本体不可达
#
# oracle 的通道表是**进程级**的：任一 interp 开的通道占全局的最低
# 空闲 fileN（交错开 = file5/file6/file7 递进；全关后再开 = file5
# 复用）。rtcl 原 per-表分配在子 interp 撞父表号（a=file5 b=file5
# ——同名异本体可达 = ERR-2 #5/#6 缺陷）。修：进程全局名册
# （GLOBAL_CHANNEL_NAMES，register/移除两点维护）——同名异本体
# 构造性不可达，share/transfer 语义对齐 Tcl_RegisterChannel。
proc t {label script} {
    set code [catch {uplevel 1 $script} r]
    puts "$label|$code|$r"
}

t child-first {
    interp create x
    set a [x eval {open /tmp/rtcl_n1 w}]
    set b [open /tmp/rtcl_n2 w]
    set c [x eval {open /tmp/rtcl_n3 w}]
    list $a $b $c
}
t close-all {close $::a; close $::b; close $::c}
t reuse-after-close {
    interp delete x
    interp create y
    set d [y eval {open /tmp/rtcl_n4 w}]
    set r $d
    close $d
    interp delete y
    set r
}
t share-visible {
    interp create z
    set f1 [open /tmp/rtcl_n5 w]
    interp share {} $f1 z
    set names [lsort [z eval {chan names}]]
    interp delete z
    close $f1
    set names
}
file delete -force /tmp/rtcl_n1 /tmp/rtcl_n2 /tmp/rtcl_n3 /tmp/rtcl_n4 /tmp/rtcl_n5
