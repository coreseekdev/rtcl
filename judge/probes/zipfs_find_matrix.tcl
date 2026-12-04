# Probe: zipfs find 脚本承载面（tclZipfs.c:6428 findproc 的 vendored
# zipfs_procs.tcl 委托）——arity 双形/非目录空表/递归先序/lsort 全表/
# 隐藏层（fixture 自含，无符号链接——环行走两引擎皆 PATH_MAX 界定，
# 非可移植面）。
file delete -force /tmp/zipfix
file mkdir /tmp/zipfix/a/b
close [open /tmp/zipfix/f1 w]
close [open /tmp/zipfix/a/f2 w]
close [open /tmp/zipfix/a/b/f3 w]
close [open /tmp/zipfix/.dot w]
if {[catch {zipfs find} m]} {puts "a0: $m"}
if {[catch {zipfs find x y} m2]} {puts "a2: $m2"}
puts "noent: <[zipfs find /nonexistent-zz]>"
puts "file-arg: <[zipfs find /tmp/zipfix/f1]>"
puts "all=[lsort [zipfs find /tmp/zipfix]]"
puts "sub=[lsort [zipfs find /tmp/zipfix/a]]"
puts "procs: [info procs ::tcl::zipfs::find]"
file delete -force /tmp/zipfix
