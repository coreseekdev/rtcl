set v1 [timerate {} -1]
set l1 [split $v1]
if {[llength $v1] != 8} { error "v1 len [llength $v1]" }
if {[lindex $v1 2] ne "1"} { error "v1[2]=[lindex $v1 2]" }
set v2 [timerate {} 10 -5]
if {[llength $v2] != 8} { error "v2 len [llength $v2]" }
if {[lindex $v2 2] ne "0"} { error "v2[2]=[lindex $v2 2]" }
set __ok ok
