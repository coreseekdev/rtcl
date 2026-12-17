set outer [info frame]
while {1} { set inner [info frame]; break }
if {1} { set ifn [info frame] }
foreach x {a} { set fn [info frame] }
for {set i 0} {$i < 1} {incr i} { set for_n [info frame] }
list $outer $inner $ifn $fn $for_n
