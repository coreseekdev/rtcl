# 统一命令表枚举序 churn 矩阵（ARCH-TODO §5 step-2 / B1-a 守卫，2026-12-06）。
# 表序枚举的 Tcl 力学：在席重定义保位、删后重建换位（桶头）、rename
# = 摘旧插新、import/forget、ensemble、oo 对象命令、namespace delete
# 残面、interp hide/expose、coroutine。info commands / info procs 的
# 输出对 oracle 逐字节（probes.sh 双跑对拍）。
set out {}
lappend out "1:[info commands n1::*]"
namespace eval ::n1 {
    proc b {} {return B}
    proc a {} {return A}
    proc c {} {return C}
}
lappend out "2:[info commands ::n1::*]"
namespace eval ::n1 { proc b {} {return B2} }
lappend out "3:[info commands ::n1::*]"
namespace eval ::n1 { rename b {} }
lappend out "4:[info commands ::n1::*]"
namespace eval ::n1 { proc b {} {return B3} }
lappend out "5:[info commands ::n1::*]"
lappend out "6:[info procs ::n1::*]"
# 7) rename = 摘旧插新
namespace eval ::n1 { rename c d }
lappend out "7:[info commands ::n1::*]"
# 8) ensemble 进出
namespace eval ::n1 {
    namespace ensemble create -command ::n1::ens -map {s {return S}}
}
lappend out "8:[info commands ::n1::*]"
rename ::n1::ens {}
lappend out "9:[info commands ::n1::*]"
# 10) import/forget 面（别名进当前 ns）
namespace eval ::n2 { proc q {} {return Q}; namespace export q }
namespace eval ::n1 { namespace import ::n2::q }
lappend out "10:[info commands ::n1::*]"
namespace eval ::n1 { namespace forget ::n2::q }
lappend out "11:[info commands ::n1::*]"
# 12) 跨 ns 大表序稳定性（::n1 建立/销毁不扰动 ::tcl 既有序）
set pre [info commands ::tcl::*]
namespace eval ::n1tmp { proc x {} {return X} }
namespace delete ::n1tmp
lappend out "12:[expr {[info commands ::tcl::*] eq $pre}]"
# 13) namespace delete 后兄弟序不重排（顶层 children 含 rtcl 自有
#     ::rtcl ns——已知有意分歧（DIVERGENCES 2026-12-06），改用专用
#     父 ns 钉兄弟序）
namespace eval ::np { namespace eval ::np::n3 { proc p1 {} {}; proc p2 {} {} } }
namespace eval ::np { namespace eval ::np::n4 { proc r1 {} {} } }
lappend out "13:[namespace children ::np]"
namespace delete ::np::n3
lappend out "14:[namespace children ::np]"
# 15) 子 ns 内枚举序（globals 不并入——pattern 限定形）
namespace eval ::np::n4 {
    proc r2 {} {}
    namespace eval sub { proc s1 {} {} }
}
lappend out "15:[info commands ::np::n4::sub::*]"
lappend out "16:[info commands ::np::n4::*]"
# 17) 对象命令进出（oo 面——对象命令注册进全局/调用方表）
oo::class create ::np::n4::K
set o [::np::n4::K new]
lappend out "17:[catch {$o foo} m]; $m"
$o destroy
::np::n4::K destroy
lappend out "18:[catch {::np::n4::K} m2]; $m2"
# 19) coroutine resume 命令进出
coroutine cr1 apply {{} {yield 1; return 2}}
lappend out "19:[cr1]"
lappend out "20:[catch {cr1} m3]; $m3"
# 21) proc 体内枚举（当前 ns = 全局——pattern 限定形同面）
proc order_inside_ns {} { info commands ::np::n4::* }
lappend out "21:[order_inside_ns]"
# 22) 空表/单表边界
namespace eval ::nempty {}
lappend out "22:[info commands ::nempty::*]"
foreach o $out { puts $o }
