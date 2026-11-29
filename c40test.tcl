set s {puts done}
set i 0
while {$i < 5000} {set s "eval {$s}"; incr i}
catch {eval $s} m
puts [string range $m 0 38]
