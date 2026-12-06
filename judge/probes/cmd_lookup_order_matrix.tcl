# 命令解析次序矩阵（ARCH-TODO A2 止血守卫，2026-12-05）。
# Tcl 规则（namespace.n NAME RESOLUTION）：当前 ns → namespace path →
# 全局；无父链走查（namespace.n:277 "The default command resolution
# path is always empty"）；内省（namespace origin）与调用同规则。
# rtcl 曾三处分歧：分发器 path 臂在全局裸键之后（oracle 实测 path 压
# 过全局）、lookup_command_key 有父链走查且 path 更靠后（内省与调用
# 互相矛盾）、import 无限定 pattern 报自导入错形（oracle = no
# namespace specified）。
proc main {} {
    # 1) path 压过全局裸名（体级与 proc 体内同）
    namespace eval ::z { proc p {} {return Z} }
    proc p {} {return G}
    namespace eval a { namespace path ::z; puts [catch {p} m]; puts $m }
    namespace eval a2 { namespace path ::z; proc q {} { return [p] }
                        puts [catch {q} m]; puts $m }
    # 2) 无父链走查：子 ns 的调用与 namespace origin 双 invalid
    namespace eval b1 { proc p {} {return A} }
    namespace eval b1::c {
        puts [catch {p} m]; puts $m
        puts [catch {namespace origin p} m2]; puts $m2
    }
    # 3) import 无限定 pattern 文案
    namespace eval a3 { namespace path ::z
                        catch {namespace import p} m3; puts $m3 }
    # 4) namespace origin 经 path 可见
    namespace eval a4 { namespace path ::z; puts [namespace origin p] }
    # 5) 限定形 import/forget 不回归
    namespace eval a5 { namespace import ::z::p; puts [info commands p]
                        namespace forget ::z::p
                        puts [info commands p] }
    # 6) 全局裸名与 ::set 形不回归
    puts [catch {p} m]; puts $m
    puts [::set x 5]; puts $x
    puts [catch {::nosuchcmd} m]; puts $m
}
main
# 7) rename 经 path 命中（§5/A2 族补口，2026-12-06）：rename 解析器
#    原 path 臂缺失——oracle 钉形：迁入当前 ns 新名、源 ns 消失。
namespace eval ::rz { proc pr {} {return Z} }
namespace eval ar { namespace path ::rz; rename pr qr
                    puts [info commands ::rz::*]
                    puts [catch {qr} m]; puts $m
                    puts [info commands ::ar::*] }
namespace eval ::rz2 { proc pr2 {} {return Z} }
namespace eval ar2 { namespace path ::rz2; rename pr2 {}
                    puts [namespace eval ::rz2 {info commands pr2}] }
# 8) origin/which 的 abs-simple 补口（§5/A2 族，2026-12-06）：
#    namespace origin ::pp / namespace which ::pp 对全局 proc——
#    lookup 的 strip 臂曾只探 commands 表（procs/aliases/ensembles
#    裸键漏）。
namespace eval ::p1 { proc g {} {return G1} }
proc pp {} {return PP}
set ::set 5
puts "8a:[namespace origin p1:::g]"
puts "8b:[namespace origin ::pp]"
puts "8c:[namespace origin ::set]"
puts "8d:[namespace which ::pp]"
puts "8e:[namespace which ::set]"
# 9) rename 双存在案（§5 step-1 公共核守卫，2026-12-06）：全局 p 与
#    ::z::p 并存 + path ::z——rename p q 须迁 path 命中的 ::z::p
#    （path 先于全局裸键；公共核前的 rtcl 曾错拿全局版）。
proc p {} {return GLOBAL}
namespace eval ::z { proc p {} {return ZPATH} }
namespace eval a { namespace path ::z; rename p q
                   puts [catch {q} m]; puts $m
                   puts [info commands ::z::p]
                   puts [info commands ::p] }
# 10) :: 字面形键的裸调用（§5 step-2 公共核 ③ 双形臂，2026-12-06）：
#     `proc ::ghist` 后从子 ns 里 origin/which/rename 裸名——step-1
#     冷核曾漏（分发面旧 ⑧ 臂独有）；oracle：全局回退对 :: 键同律。
proc ::ghist {} {return GH}
proc g2 {} {return G2}
namespace eval ::q10 {
    puts "10a:[catch {ghist} m]; $m"
    puts "10b:[catch {g2} m2]; $m2"
    puts "10c:[namespace origin ghist]"
    puts "10d:[namespace which ghist]"
    rename ghist rgh
    puts "10e:[catch {rgh} m5]; $m5"
    puts "10f:[info commands ::ghist]"
    puts "10g:[namespace origin rgh]"
}
