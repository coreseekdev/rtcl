proc fake_bridge {args} {
    if {[llength $args] == 3 && [lindex $args 1] eq "add"} {
        lassign [split [lindex $args 2] \u0001] a b
        if {[string is integer -strict $a] && [string is integer -strict $b]} {
            return [expr {$a + $b}]
        }
    }
    return bridged
}
proc v2_bridge {args} {
    set ::rx [lrange $args 2 end]
    return v2ok
}
