# N1 safe 探针一：vendored optparse.tcl 的 desc 注册结构
# （safe.tcl Setup 序列——interpIC/interpCreate 双注册 + flags 子程序
# lappend；oracle 结构 = [{P 1} {child 项} [{P 1} {flags 项}...]]）。
package require opt
set k [::tcl::OptKeyRegister {{child -name {} "name of the child"}} ::safe::interpIC]
puts "K=$k"
puts "D=[::tcl::OptKeyGetDesc ::safe::interpIC]"
puts "NL=[llength [::tcl::OptKeyGetDesc ::safe::interpIC]]"
set k2 [::tcl::OptKeyRegister {{-accessPath -list {} "access path for the child"} {-noStatics "prevent loading"}}]
puts "D2=[::tcl::OptKeyGetDesc $k2]"
lappend ::tcl::OptDesc(::safe::interpIC) $::tcl::OptDesc($k2)
puts "DF=[::tcl::OptKeyGetDesc ::safe::interpIC]"
puts "NFL=[llength [::tcl::OptKeyGetDesc ::safe::interpIC]]"
puts "EXISTS=[info exists ::tcl::OptDesc(::safe::interpIC)]"
# Opt 状态机推进（safe-1.1 钉形：无参 = no value given for parameter child）。
catch {::tcl::OptKeyParse ::safe::interpIC {}} m
puts "PARSE=[string map [list \n \\n] $m]"
