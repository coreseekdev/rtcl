puts [expr {2**64}]
puts [expr {2**63 - 1}]
set f 1
for {set i 1} {$i <= 30} {incr i} {set f [expr {$f * $i}]}
puts $f
puts [expr {(1 << 100)}]
puts [expr {0x7fffffffffffffff + 1}]
puts [expr {10 ** 25}]
