namespace import ::rtcl::*
set got [errorInfo "something failed"]
if {[string first "something failed" $got] < 0} { error "errorInfo: [list $got]" }
set __ok ok
