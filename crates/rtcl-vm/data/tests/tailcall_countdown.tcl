proc countdown {n} {
    if {$n <= 0} { return done }
    tailcall countdown [expr {$n - 1}]
}
countdown 5000
