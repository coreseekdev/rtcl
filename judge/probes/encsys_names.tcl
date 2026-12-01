# encsys 批钉形 1：encoding names 9.1 表（oracle 逐字实测 2026-12-01，
# 两轮 md5 全同）：86（8.6 表）− identity + 10 个 16/32 位族 = 95 项，
# 顺序 = tcl 注册序。identity 在 9.1 命令面已删（convertfrom identity
# 报 unknown encoding）；binary 仅通道名。逐锚点索引 + 全表串钉 +
# 无重名 + identity/binary 缺席 + identity 命令面报错形。
set names [encoding names]
puts "n=[llength $names]"
puts "head=[lrange $names 0 9]"
puts "anchors=[list [lindex $names 10] [lindex $names 23] [lindex $names 34] [lindex $names 43] [lindex $names 44] [lindex $names 51] [lindex $names 52] [lindex $names 64] [lindex $names 85] [lindex $names 87] [lindex $names 88] [lindex $names 93] [lindex $names 94]]"
puts "dup=[expr {[llength [lsort -unique $names]] == [llength $names] ? 0 : 1}]"
puts "identity-in=[expr {[lsearch -exact $names identity] >= 0 ? 1 : 0}]"
puts "binary-in=[expr {[lsearch -exact $names binary] >= 0 ? 1 : 0}]"
puts "new10=[expr {[lsearch -exact $names cesu-8] >= 0 && [lsearch -exact $names ucs-2] >= 0 && [lsearch -exact $names ucs-2be] >= 0 && [lsearch -exact $names ucs-2le] >= 0 && [lsearch -exact $names utf-16] >= 0 && [lsearch -exact $names utf-16be] >= 0 && [lsearch -exact $names utf-16le] >= 0 && [lsearch -exact $names utf-32] >= 0 && [lsearch -exact $names utf-32be] >= 0 && [lsearch -exact $names utf-32le] >= 0 ? 10 : 0}]"
puts "utf8-pos=[lsearch -exact $names utf-8]"
# identity 命令面（9.1 删除面；oracle/rtcl 同报 unknown encoding）。
puts [catch {encoding convertfrom identity a} r]
puts $r
puts [catch {encoding convertto identity [a]} r2]
puts $r2
