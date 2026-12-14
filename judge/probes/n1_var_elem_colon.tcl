# N1 var 探针：全局/相对限定数组元素键含 `::` 的解析（oracle 钉形：
# 元素键逐字——`::tcl::OptDesc(::safe::interpIC)` 直读、proc 内读、
# info exists、写后读对称；单冒号元素直通不受影响）。
namespace eval x {}
set r [catch {set ::x::a(p::q) 1} e]; puts "S1=$r|$e"
set r [catch {puts "W1=$::x::a(p::q)"} e]; puts "S2=$r|$e"
set r [catch {set g $::x::a(p::q); puts "G1=$g"} e]; puts "S3=$r|$e"
puts "E1=[info exists ::x::a(p::q)]"
puts "E2=[info exists ::x::a(no::pe)]"
proc rd {} { return $::x::a(p::q) }
set r [catch {puts "P1=[rd]"} e]; puts "S4=$r|$e"
set r [catch {set ::x::a(:lead) 1; puts "C1=$::x::a(:lead)"} e]; puts "S5=$r|$e"
set r [catch {set ::x::a(trail:) 1; puts "C2=$::x::a(trail:)"} e]; puts "S6=$r|$e"
set r [catch {set ::x::a(p:q) 1; puts "C3=$::x::a(p:q)"} e]; puts "S7=$r|$e"
array set z {k::1 one k::2 two}
puts "C4=$z(k::1)"
puts "C5=[lsort [array names z]]"
# 相对限定形（ns 内 base + 冒号元素）
namespace eval tcl2 {}
set ::tcl2::OD(k1) {aa bb}
set ::tcl2::OD(::deep::key) cc
puts "N1=$::tcl2::OD(k1)"
puts "N2=$::tcl2::OD(::deep::key)"
proc rd2 {} { return $::tcl2::OD(::deep::key) }
puts "N3=[rd2]"
# namespace eval 内的非限定元素形读（OptKeyGetDesc 语境同形）
namespace eval tcl3 { variable AR }
set ::tcl3::AR(::safe::k) v
namespace eval tcl3 {
    set r [catch {set x $AR(::safe::k)} e]
    puts "M1=$r|$x"
}
# 尾空名变量与混合形不回退
namespace eval w7 {}
namespace eval w7::q {}
set ::w7::q:: 5
puts "T1=[set ::w7::q::]"
namespace eval a {}
set ::a::b: 6
puts "T2=[set ::a::b:]"
