# Top-level qualified-name write/read interleave with toplevel slot units
# (arrstore batch regression pin): `set ::leaf v` writes land the global
# table the bare-name slot reads observe, and vice versa — through the
# Pure-classified STORE_VAR/INCR_VAR boundary compensation (flush +
# invalidate on qualified names).  Each pair below must read back the
# same variable either way it was spelled.

set ::y 7
puts [set y]
set y2 8
puts [set ::y2]
set w 9
set ::w 10
puts "$w [set w] [set ::w]"
set ::v1 a
set ::v1 b
puts [set v1]
# qualified write onto a slot name with a pending bare-name write before it
set p 1
set p 2
set ::p 3
puts "$p [set p]"
# incr through the qualified spelling
set c 1
incr ::c
puts "$c [set c] [incr ::c] $c"
# proc writes the qualified global, outer unit reads the bare slot
proc wq {} { set ::zg inner; return done }
puts [wq]
puts [set zg]
# element face: qualified array element write / bare read interleave
set ::ta(k) elem
puts $ta(k)
set ta(j) elem2
puts [set ::ta(j)]
puts [array get ::ta]
# scalar shadowing an element face: slot leaf then element read errors
set s sc
puts $s
puts [catch {set s(x) v} msg]
puts $msg
# unset through the qualified spelling drops the slot too
unset ::p
puts [info exists p]
puts [info exists ::p]
