proc fact {n acc} {
    if {$n <= 1} { return $acc }
    tailcall fact [expr {$n - 1}] [expr {$n * $acc}]
}
fact 10 1
