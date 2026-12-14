# N2/msgcat 钉形：相对 ns 限定变量名（非 :: 开头）在 proc 帧按**定义 ns**
# 解析（oracle 9.1 tclVar.c TclLookupSimpleVar——9.1 实跑钉形，
# 2026-12-14；旧 8.6 全局根钉形退役）。resolve_loc/remove_var/
# check_parent_ns 已是 ns 根，resolve_var/store_var 对齐。
namespace eval n {}
set ::n::v GLOBALNV
namespace eval deep {
    namespace eval n { set v DEEPNV }
    puts "eval-read:[set n::v]"
    proc r2 {} { return [set n::v] }
    puts "proc-read:[r2]"
    proc w1 {} { set n::v WRITTEN; return [set n::v] }
    puts "proc-write:[w1]"
    puts "visible:[set n::v]"
    namespace eval sub {
        puts "sub-read:[catch {set n::v} r]; r=$r"
    }
    proc e1 {} { return [info exists n::v] }
    puts "proc-exists:[e1]"
    proc u1 {} { unset n::v; return [info exists n::v] }
    puts "proc-unset:[u1]"
    puts "after-unset-eval:[info exists n::v]"
}
puts "global-still:[set ::n::v]"
# 撞名形态：proc 所在 ns 的限定名与全局同名 ns 并存
namespace eval other {
    namespace eval n { set v OTHERNV }
    proc p {} { return [set n::v] }
}
puts "other:[other::p]"
# 绝对名不受影响（回归钉）
proc absol {} { return $::other::n::v }
puts "absolute:[absol]"
# 数组元素形（同一解析律）
namespace eval deeparr {
    namespace eval a { set el(k) AELEM }
    proc pa {} { return [set a::el(k)] }
    puts "arr-proc:[pa]"
}
