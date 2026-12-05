# 变量链接语义矩阵（ARCH-TODO C1 守卫，2026-12-05）：upvar/variable
# 链接与绝对名读写的三组 oracle 语义 + 命名空间删除的链接死亡。
# 语义 1 在 rtcl 红线（C1 结构项 = 链接 Var 化，wave 2）：eval 级
# `variable v` 后 `upvar X v`，绝对名 ::ns::v 须跟随链接（oracle 实测
# other=5；rtcl 绝对名成独立变量）——名字在 probe-baseline.txt 立案。
# 语义 2/3 与删除面当前双引擎一致。
# 语义 1：eval 级 variable 后 upvar——绝对名跟随
set r1 [catch {namespace eval tt { variable v; upvar 0 other v }} e1]
set r1b [catch {set ::tt::v 5} e1b]
set r1c [catch {set ::tt::other} e1c]
catch {puts "s1:$r1$r1b$r1c|[set ::tt::other]"} m1
puts "s1-line:$m1"
# 语义 2：proc 内 variable 后 upvar——绝对名不跟随（oracle 与 rtcl 一致）
namespace eval tt2 { proc init {} { variable T; upvar 0 U T } }
tt2::init
set ::tt2::U uv
catch {set ::tt2::T} m2
puts "s2:[catch {set ::tt2::T} m2]|$m2"
# 语义 3：tcltest Option 形（8c09c18b 的动机用例）
namespace eval tt3 { variable temporaryDirectory
    namespace eval [namespace current] {upvar 0 Opt(-tmpdir) temporaryDirectory}
    set Opt(-tmpdir) /tmp/x }
catch {set ::tt3::temporaryDirectory} m3
puts "s3:[catch {set ::tt3::temporaryDirectory} m3]|nsX=<$m3>"
# 链接随目标命名空间删除（trv_p11 ⑤域：外删后变量亡）
namespace eval dn { proc mk {} { variable fv; set fv 9 } }
dn::mk
puts "s4:[catch {set ::dn::fv} m4]|$m4"
namespace eval tt2 { proc peek {} { variable T; return [info exists T] } }
puts "s5:[tt2::peek]"
