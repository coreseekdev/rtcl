# Probe: file tempdir ?template?（tclFCmd.c/tclUnixFCmd.c 源移植）——
# 无参 tcl_ 前缀/带名/空模板/目录部/错误形/0700。
set d [file tempdir]
puts "def: [file isdirectory $d] [file dirname $d] [string match tcl_* [file tail $d]]"
set n [file tempdir myname]
puts "named: [file dirname $n] [string match myname_* [file tail $n]]"
set e [file tempdir ""]
puts "empty: [file dirname $e] [string match tcl_* [file tail $e]]"
set t [file tempdir /nonexistent-zz/x]
puts "noent: <[file isdirectory $t]>"
if {[catch {file tempdir a b} m]} {puts "arity: $m"}
puts "perm: [file attributes $d -permissions]"
file delete -force $d $n $e
