# pure command-order churn: define / rename / delete global procs and imported ns procs only
set SEED [expr {[info exists ::env(SEED)] ? $::env(SEED) : 1}]
set STEPS [expr {[info exists ::env(STEPS)] ? $::env(STEPS) : 200}]
proc rnd {n} { global seed; set seed [expr {($seed * 1103515245 + 12345) & 0x7fffffff}]; return [expr {$seed % $n}] }
proc pick {l} { lindex $l [rnd [llength $l]] }
set seed $SEED
set NAMES {aa bb cc dd ee ff gg hh ii jj kk a1 a2 a3 ns::p ns::q ns2::p ns2::q}
set OPS {}
if {[info exists ::env(OPSFILE)]} {
    set f [open $::env(OPSFILE)]; set OPS [read -nonewline $f]; close $f
} else {
    for {set i 0} {$i < $STEPS} {incr i} {
        set op [rnd 7]
        set name [pick $NAMES]
        set new "x[expr {$i * 2}][pick {aa bb cc dd}]"
        if {$op == 1 && $i % 5 == 4} { set new [pick {aa bb cc dd ee ff gg hh ii jj kk a1 a2 a3}] }
        append OPS "$op|$name|$new\n"
    }
    if {[info exists ::env(DUMPOPS)]} { set f [open $::env(DUMPOPS) w]; puts -nonewline $f $OPS; close $f }
}
namespace eval ns {}
namespace eval ns2 {}
foreach line [split [string trimright $OPS \n] \n] {
    lassign [split $line |] op name new
    switch -- $op {
        0 { catch {proc $name {args} {return 1}} }
        1 { catch {rename $name $new} }
        2 { catch {rename $name {}} }
        3 { catch {namespace eval ns [list proc [namespace tail $name] {args} {return 1}]} }
        4 { catch {namespace eval ns2 [list proc [namespace tail $name] {args} {return 1}]} }
        5 { catch {namespace import $name} }
        6 { catch {namespace forget $name} }
    }
}
set out {}
append out [list CMDS [catch {info commands} r] $r] \n
append out [list PROCS [catch {info procs} r] $r] \n
append out [list NS [catch {namespace eval ns {info commands}} r] $r] \n
append out [list NS2 [catch {namespace eval ns2 {info commands}} r] $r] \n
puts $out
