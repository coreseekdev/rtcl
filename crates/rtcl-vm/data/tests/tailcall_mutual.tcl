proc tc_even {n} {
    if {$n == 0} { return 1 }
    tailcall tc_odd [expr {$n - 1}]
}
proc tc_odd {n} {
    if {$n == 0} { return 0 }
    tailcall tc_even [expr {$n - 1}]
}
tc_even 100
