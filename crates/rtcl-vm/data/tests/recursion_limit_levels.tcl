set c [interp create]
set r [interp eval $c {
    interp recursionlimit {} 10
    proc p {} {incr ::i; p}
    set i 0
    list [catch p m] $m $i
}]
interp delete $c
set r
