# oo1c — 对象命名空间嵌套归属的毁灭级联（oo-1.22 机制面，逐字节钉
# oracle 2026-12-10）。
# 机制映射（tclOO.c ObjectNamespaceDeleted + 对象命令删除链）：对象
# 析构器先于本对象的 ns 清点跑；ns 删除触发其内命令删除——OO 对象
# 命令删除即对象毁灭（析构器 + 递归级联）；多子 = 创建序。
proc p {label script} {
    set code [catch {uplevel 1 $script} r opts]
    puts "$label=$code|[string map [list \n |] $r]"
}
oo::class create abc {
    variable n
    constructor {} {set n 0}
    method make {i} {set n $i; [self class] create xyz}
    method make2 {i} {set n $i; [self class] create uvw; [self class] create pqr}
    destructor {lappend ::deathOrder $n}
}
# 嵌套链（base → o1 → o2）：父析构先、ns 子对象后：
set ::deathOrder {}
set base [abc new]
set o1 [$base make 1]
set o2 [$o1 make 2]
p ns-membership {[namespace eval [info object namespace $o1] {info commands xyz}]}
$base destroy
p chain-cascade {$::deathOrder}
# 同 ns 双子（创建序）：
set ::deathOrder {}
set b1 [abc new]
set c1 [$b1 make2 1]
$b1 destroy
p two-children {$::deathOrder}
# 显式子先毁、父后毁（部分级联）：
set ::deathOrder {}
set b2 [abc new]
set c2 [$b2 make 1]
$c2 destroy
p child-explicit {$::deathOrder}
$b2 destroy
p base-after {$::deathOrder}
# 三层链：
set ::deathOrder {}
set b3 [abc new]
set x1 [$b3 make 1]
set x2 [$x1 make 2]
set x3 [$x2 make 3]
$b3 destroy
p chain3 {$::deathOrder}
