proc fake_bridge {args} {
    if {[llength $args] == 4 && [lindex $args 0] eq "myext" && [lindex $args 1] eq "add"} {
        set a [lindex $args 2]
        set b [lindex $args 3]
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
