# N2/msgcat 钉形：`interp create ::ns::path` 后命名空间内以短名调用
# （oracle 9.1：命令绑定即子 interp 本体——msgcat.test 0.x 的
# `interp create [namespace current]::i` + `i eval` 钉形，2026-12-14）。
# oracle 9.1 实跑：path 命令子命令表无 children/delete（bad option 列表
# 钉形同钉）。
namespace eval t1 {
    interp create [namespace current]::i
    puts "children:[interp children]"
    puts "cmds:[info commands ::t1::*]"
    puts "eval-short:[i eval {set x 5}]"
    puts "eval-full:[interp eval ::t1::i {set y 6}]"
    puts "issafe-short:[i issafe]"
    puts "exists-short:[i eval {info exists x}]"
    set code [catch {i delete} r]
    puts "path-no-delete:$code|$r"
    interp delete [namespace current]::i
    puts "after-delete:[interp children]"
    puts "after-delete-cmd:[llength [info commands ::t1::i]]"
}
# 两层 ns + 多段 :: 路径（整词 = 子 interp 名，命令落在中间 ns）
namespace eval outer {
    namespace eval inner {
        interp create [namespace current]::s2::g1
        puts "children:[interp children]"
        puts "eval:[s2::g1 eval {set q 7}]"
        interp delete [namespace current]::s2::g1
        puts "deleted:[catch {s2::g1 eval {}} r]; r=$r"
        puts "children2:[interp children]"
    }
}
# 嵌套：父 interp 内的 ns 短名
interp create p1
p1 eval {
    namespace eval kid {
        interp create c1
        puts "kid-eval:[c1 eval {set w 8}]"
    }
}
puts "top-done"
interp delete p1
