proc __teq {label got want} { if {$got ne $want} { error "$label: got [list $got] want [list $want]" } }
__teq fe1 [fileevent stdin readable] {}
__teq fe2 [fileevent stdin readable {puts hi}] {}
__teq fe3 [fileevent stdin readable] {puts hi}
__teq fe4 [fileevent stdout writable] {}
foreach script [list \
    "fileevent nosuch readable {}" \
    "fileevent stdout readable {}" \
    "fileevent stdin writable {}"] {
    if {![catch {uplevel #0 $script}]} { error "expected error: $script" }
}
set __ok ok
