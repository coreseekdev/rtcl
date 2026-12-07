# command-table churn differential fuzz (generate / replay) + full-order dump
set SEED [expr {[info exists ::env(SEED)] ? $::env(SEED) : 1}]
set STEPS [expr {[info exists ::env(STEPS)] ? $::env(STEPS) : 200}]
proc rnd {n} { global seed; set seed [expr {($seed * 1103515245 + 12345) & 0x7fffffff}]; return [expr {$seed % $n}] }
proc pick {l} { lindex $l [rnd [llength $l]] }
set seed $SEED
proc P1 {args} { return P1 }
proc p2 {args} { return p2 }
namespace eval ns { proc q {args} { return nsq } ; proc q2 {args} { return nsq2 } }
namespace eval ns2 { proc r {args} { return ns2r } }
# name universe: user procs (global), ns procs, imported aliases, a few builtins
set NAMES_U {P1 p2 z3 ns::q ns::q2 ns2::r}
set NAMES_B {lreverse lrepeat lfilter lseq lrtheme}
set NAMES [concat $NAMES_U $NAMES_B]
set OPS {}
if {[info exists ::env(OPSFILE)]} {
    set f [open $::env(OPSFILE)]; set OPS [read -nonewline $f]; close $f
} else {
    for {set i 0} {$i < $STEPS} {incr i} {
        set op [rnd 18]
        set name [pick $NAMES]
        set new [pick {P1 p2 z3 w4 ns::q ns::q2 ns2::r ns::w4 {} ns:: ns2:: ns::p2 lseq lseq2}]
        set pat [pick {{*} * P* p* ns::* ns2::* *q*}]
        append OPS "$op|$name|$new|$pat\n"
    }
    if {[info exists ::env(DUMPOPS)]} { set f [open $::env(DUMPOPS) w]; puts -nonewline $f $OPS; close $f }
}
set i 0
foreach line [split [string trimright $OPS \n] \n] {
    lassign [split $line |] op name new pat
    switch -- $op {
        0  { catch {proc $name {args} { return "def$i" }} }
        1  { catch {rename $name $new} }
        2  { catch {rename $name {}} }
        3  { catch {interp hide {} $name} }
        4  { catch {interp expose {} $name} }
        5  { catch {interp alias {} $name {} $new} }
        6  { catch {namespace import -force $pat} }
        7  { catch {namespace import $pat} }
        8  { catch {namespace forget $pat} }
        9  { catch {namespace eval ns [list proc [namespace tail $name] {args} { return nsdef$i }]} }
        10 { catch {trace add execution $name enter {apply {a {}}}} }
        11 { catch {trace remove execution $name enter {apply {a {}}}} }
        12 { catch {namespace delete ns2 ; namespace eval ns2 { proc r {args} { return ns2r } ; proc w4 {args} { return ns2w4 } }} }
        13 { catch {proc [namespace tail $name] {args} {return top$i}} }
        14 { catch {namespace eval ns [list rename [namespace tail $name] [namespace tail $new]]} }
        15 { catch {namespace eval ns [list interp hide {} [namespace tail $name]]} }
        16 { catch {auto_qualify $name ::} }
        17 { catch {namespace origin $name} }
    }
    incr i
}
# ---- dump
set out {}
foreach n $NAMES {
    append out [list C $n [catch {info command $n} r] $r [catch {info cmdtype $n} r2] $r2 [catch {$n} r3] $r3] \n
}
append out [list CMDS [catch {info commands} r] $r] \n
append out [list PROCS [catch {info procs} r] $r] \n
append out [list HIDDEN [catch {interp hidden {}} r] $r] \n
append out [list NSCMDS [catch {namespace eval ns {info commands}} r] $r] \n
append out [list NSPROCS [catch {namespace eval ns {info procs}} r] $r] \n
append out [list ALIASES [catch {interp aliases {}} r] $r] \n
puts $out
