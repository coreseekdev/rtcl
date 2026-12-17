array set x {a 1 b 2 c 3}
parray x
if {[llength [array names x]] != 3} { error "array names" }
set __ok ok
