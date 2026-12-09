# oo22a — OO 方法帧的 info frame 面（逐字节钉 oracle 2026-12-10）。
# 机制映射：tclCmdIL.c TclInfoFrame 的 OO 帧（method/class|object 键、
# proc 键让位、定义点锚定行）+ info coroutine（CoroCtx 单源）。
# file 键滤除（探针经相对路径调用——oracle 绝对化 script 名为全帧
# 既有面，非本轮 OO 机制面；file 形由绝对路径调用钉定）。
proc nofile {d} {
    set out {}
    set skip 0
    foreach tok $d {
        if {$skip} {set skip 0; continue}
        if {$tok eq "file"} {set skip 1; continue}
        lappend out $tok
    }
    return $out
}
proc p {label script} {
    set code [catch {uplevel 1 $script} r opts]
    puts "$label=$code|[string map [list \n |] $r]"
}
p coro-empty {info coroutine}
coroutine cr1 apply {{} {set r [info coroutine]; yield; set r}}
p coro-run {cr1; cr1}
oo::class create K
oo::define K {
    method m1 {} {info frame 0}
}
set k [K new]
p f1 {nofile [$k m1]}
oo::object create i
oo::objdefine i {method m2 {} {info frame 0}}
p f2 {nofile [[i] m2]}
p f3 {nofile [i m2]}
oo::class create D2 {superclass K; method m1 {} {next}}
set d [D2 new]
p f4 {nofile [$d m1]}
