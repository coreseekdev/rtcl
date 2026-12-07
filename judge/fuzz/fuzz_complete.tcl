# deterministic differential fuzz: info complete + subst -nocommands -nobackslashes
set seed 20261207
proc rnd {n} { global seed; set seed [expr {($seed * 1103515245 + 12345) & 0x7fffffff}]; return [expr {$seed % $n}] }
set chars [list \{ \} \[ \] \" \\ \# \; \$ x \n { } * \( \) : a \t]
for {set i 0} {$i < 6000} {incr i} {
    set n [expr {1 + [rnd 14]}]
    set s ""
    for {set j 0} {$j < $n} {incr j} { append s [lindex $chars [rnd [llength $chars]]] }
    if {$i % 3 == 1} { set s "# $s" }
    if {$i % 3 == 2} { set s "set x \[$s" }
    set c [catch {info complete $s} r]
    set d [catch {subst -nocommands -nobackslashes $s} r2]
    set ih [binary encode hex [encoding convertto utf-8 $s]]
    set h [binary encode hex [encoding convertto utf-8 $r2]]
    puts "$i|$ih|$c|$r|$d|$h"
}
