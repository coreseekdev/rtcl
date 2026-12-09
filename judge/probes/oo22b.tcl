# oo22b — 协程回放的 OO/ns/CmdFrame 语境（oo-22.3-6 机制面，逐字节钉
# oracle 2026-12-10）。
# 机制映射（tclOOMethod.c 的 procPtr->cmdPtr ExtraFrameInfo + ExecEnv
# CmdFrame 冻结 + 协程帧 ns 语境随帧走）：
#   - resume 边界恢复 current_namespace（协程帧链 ns + resumer 语境
#     复位——帧推进器语境不变式；ns eval 体不推 CallFrame，恢复源 =
#     边界入口捕获）；
#   - ActiveMethod 随协程帧链冻结/回放（`my`/`next` 私有语境 + info
#     frame 的 method/class 键）；
#   - CmdFrame 随协程帧链冻结/回放（info frame 的 type/file/line 面；
#     挂起展开途中的 pop_cmd_frame 改道停放）；
#   - 深层帧（info frame -1）= 命令帧 call_frame_id 反查 CallFrame 的
#     方法语境（ExtraFrameInfo 逐帧产出律）。
# 协程命令相对名解析（创建 ns 限定）同面钉定。
proc p {label script} {
    set code [catch {uplevel 1 $script} r opts]
    puts "$label=$code|[string map [list \n |] $r]"
}
oo::class create A {
    method dump {} {return OK}
    method work {} {
        set f [info frame 0]
        return [list [dict get $f type] [dict exists $f method] [dict get $f method] [dict exists $f class] [dict get $f class]]
    }
    method schedule {} {
        set ::cname [namespace current]::coro
        coroutine [namespace current]::coro my work
    }
}
A create a
a schedule
p ns-after-create {namespace current}
p resume-direct {$::cname}
# after 0 + yield + vwait 交互（oo-22.3 的调度面）：
oo::class create B {
    method d {} {info frame -1}
    method m {} {after 0 [info coroutine]; yield; set ::r [my d]}
    method schedule {} {
        set ::cn2 [namespace current]::coro
        coroutine [namespace current]::coro my m
    }
}
B create b
b schedule
after 100 {set ::done 1}
vwait ::done
p resumed-deep-frame {$::r}
# 非 OO 协程的 ns 语境（创建于 ns eval 体内，resumer 语境复位 + 相对名恢复）：
set c1 [catch {
    namespace eval n {
        coroutine c apply {{} {yield; return [namespace current]}}
        list [namespace current] [c]
    }
} r1]
p ns-coro-resume {$c1|$r1}
# 协程帧 method 键（yield 前后同形）：
oo::class create C {
    method work2 {} {
        set f1 [info frame 0]
        set ::pre [list [dict get $f1 type] [dict get $f1 method] [dict get $f1 class]]
        set r [yield first]
        set f2 [info frame 0]
        set ::post [list [dict get $f2 type] [dict get $f2 method] [dict get $f2 class] $r]
    }
    method schedule2 {} {
        set ::cname3 [namespace current]::coro
        coroutine [namespace current]::coro my work2
    }
}
C create c
c schedule2
p pre-yield-frame {$::pre}
p resume-2 {$::cname3 second}
p post-yield-frame {$::post}
