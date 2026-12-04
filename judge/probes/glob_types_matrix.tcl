# Probe: glob -types（tclUnixFile.c:362-367/490-545 UnixMatchType 移植）
# — hidden 首点/matchHidden 段首点闸旁路/. .. 合成/perm AND/类型 OR/
# readonly。fixture 自含。
file delete -force /tmp/gtfix
file mkdir /tmp/gtfix/.hd /tmp/gtfix/vis
close [open /tmp/gtfix/.dotfile w]
close [open /tmp/gtfix/vis/normal w]
close [open /tmp/gtfix/.hd/inner w]
puts "A=[lsort [glob -directory /tmp/gtfix -nocomplain *]]"
puts "B=[lsort [glob -directory /tmp/gtfix -types hidden -nocomplain *]]"
puts "C=[lsort [glob -directory /tmp/gtfix -types d -nocomplain *]]"
puts "D=[lsort [glob -directory /tmp/gtfix -types f -nocomplain *]]"
puts "E=[lsort [glob -directory /tmp/gtfix -types {d f} -nocomplain *]]"
puts "F=[lsort [glob -directory /tmp/gtfix -types {hidden d} -nocomplain *]]"
puts "G=[lsort [glob -directory /tmp/gtfix/.hd -nocomplain *]]"
puts "H=[lsort [glob -directory /tmp/gtfix -types readonly -nocomplain *]]"
puts "I=[glob -directory /tmp/gtfix -nocomplain .*]"
puts "J=[lsort [glob -nocomplain /tmp/gtfix/*]]"
file delete -force /tmp/gtfix
