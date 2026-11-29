# D-2 残差收口钉形（2026-11-29，oracle tclsh9.1 逐字节）：ns eval 体中
# 自删后**在死名下重建的 ns 树随僵尸一同消亡**（体退出后 exists=0、
# 变量/命令全空）。abs 路径重建（父=根）锚根存活。此前 rtcl 的
# "体中重建则跳过清扫"留下重建登记（exists=1）——d72465c 修复面之外的
# 残差，由 ns_zombie_children 机制收口。
# shape1: 体中自删 + 裸名重建 → 退出后 ns 不存在、变量全空
namespace eval d4 {variable v 5}
namespace eval d4 {namespace delete [namespace current]; namespace eval d4 {variable q 1}; set d4::r 2}
puts [list E=[namespace exists d4] Q=[info exists d4::q] R=[info exists d4::r] V=[info exists d4::v]]
puts "children-has-d4=[expr {[lsearch -exact [namespace children] ::d4] >= 0}]"
# 事后 d4 可全新创建（fresh 空 ns）
namespace eval d4 {set k 1}
puts [list K=[info exists d4::k] Q2=[info exists d4::q] V2=[info exists d4::v]]
# shape2: 体退出前重建 ns 在体内可见可用（体内 E=1 Q=1）
namespace eval d6 {variable v 5}
namespace eval d6 {namespace delete [namespace current]; namespace eval d6 {variable q 1}; puts "in-body E=[namespace exists d6] Q=[info exists d6::q]"}
puts "after E=[namespace exists d6] V=[info exists d6::v]"
# shape3: proc 调用内重建（定义 ns = 死 ns）→ 同随僵尸消亡
namespace eval d8 {variable v 1}
namespace eval d8 {namespace delete [namespace current]; proc mk {} {namespace eval d8 {variable q 3}}; mk}
puts [list procE=[namespace exists d8] procQ=[info exists d8::q] procV=[info exists d8::v]]
# shape4: abs 路径重建（父=根）→ 存活、变量保留
namespace eval d7 {variable v 1}
namespace eval d7 {namespace delete [namespace current]; namespace eval ::d7 {variable q 2}}
puts [list absE=[namespace exists d7] absQ=[info exists d7::q] absV=[info exists d7::v]]
# shape5: 体中自删后裸名 set → 随体消亡（D-2 原修复面回归锚）
namespace eval d {namespace delete [namespace current]; set y 3}
puts [info exists d::y]
# shape6: 自删后体外表写报死父 ns（守卫回归锚）
namespace eval d3 {variable v 5}
namespace eval d3 {namespace delete [namespace current]; set w 4}
puts [info exists d3::w]
catch {set d3::keep 1} m3
puts $m3
