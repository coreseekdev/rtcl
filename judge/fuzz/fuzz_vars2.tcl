# stateful variable-link differential fuzz: generate (oracle) / replay (both) + final state dump
# env: SEED, STEPS, OPSFILE (replay mode: file with one "op|name|other|act" line per step)
set SEED [expr {[info exists ::env(SEED)] ? $::env(SEED) : 1}]
set STEPS [expr {[info exists ::env(STEPS)] ? $::env(STEPS) : 1200}]
proc rnd {n} { global seed; set seed [expr {($seed * 1103515245 + 12345) & 0x7fffffff}]; return [expr {$seed % $n}] }
proc pick {l} { lindex $l [rnd [llength $l]] }
set seed $SEED
array set arr {k init j init}
set a 0; set b 0; set c 0
namespace eval ns { variable v 0 ; variable w 0 ; variable a ; array set a {k 0} }
proc T {n e op} { global tlog; lappend tlog [list $n $e $op [catch {info exists [list $n]} r] $r] }
proc Q {target action val} {
    upvar 1 $target t
    switch -- $action {
        set     { return [set t $val] }
        get     { return [set t] }
        unset   { unset t ; return {} }
        exists  { return [info exists t] }
        names   { return [lsort [array names t]] }
        unsets  { unset -nocomplain -- t ; return {} }
        append  { return [append t $val] }
        relink  { upvar 0 $target u ; return [info exists u] }
        default { return bad }
    }
}
proc G {name action val} {
    global $name
    switch -- $action {
        set     { return [set $name $val] }
        unset   { catch {unset $name} ; return [info exists $name] }
        get     { return [set $name] }
        exists  { return [info exists $name] }
        default { return bad }
    }
}
proc S {a b action} {
    upvar 0 $a x
    upvar 0 $b y
    if {$action eq 1} { catch {set x 77} }
    if {$action eq 2} { catch {set y 88} }
    if {$action eq 3} { catch {unset -nocomplain -- x} }
    return [list [catch {set x}] [catch {set y}]]
}
set ALL {a b c arr(k) arr(j) arr() x() ns::v ns::w ns::a(k) ""}
set OPS {}
if {[info exists ::env(OPSFILE)]} {
    set f [open $::env(OPSFILE)]; set OPS [read -nonewline $f]; close $f
    set STEPS [llength [split $OPS \n]]
} else {
    for {set i 0} {$i < $STEPS} {incr i} {
        set name [pick $ALL]; set other [pick $ALL]
        set op [rnd 22]
        set act [pick {set get unset exists names size unsets append relink}]
        set gact [pick {set unset get exists}]
        set sact [pick {1 2 3}]
        set p1 [pick {{} k j *}] ; set p2 [pick {j l ""}] ; set p3 [pick {read write unset array}] ; set p4 [pick {read write unset array}]
        # EXCLUDE: known bugs kept out of the search (env EXCLUDE=1): op6 = upvar 0 <qualified>, op4 relink, op5 with element-shaped name
        set skip 0
        if {[info exists ::env(EXCLUDE)] && ($op == 6 || ($op == 4 && $act eq "relink") || ($op == 5 && [string match {*(*} $name]))} { set skip 1 }
        if {[info exists ::env(EXCLUDE)] && $::env(EXCLUDE) > 1 && (($op == 5 && [string match ns::* $name]) || ($op == 13 && ($p3 eq "array" || $name in {{(a)} {} x() arr() {}} || $name eq "")) || ($op == 4 && $act in {unset unsets} && [string match ns::* $name]))} { set skip 1 }
        if {$skip} { set i [expr {$i - 1}]; continue }
        append OPS "$op|$name|$other|$act|$gact|$sact|$p1|$p2|$p3|$p4\n"
    }
    if {[info exists ::env(DUMPOPS)]} { set f [open $::env(DUMPOPS) w]; puts -nonewline $f $OPS; close $f }
    catch {unset skip}
}
set tlog {}
set i 0
foreach line [split [string trimright $OPS \n] \n] {
    lassign [split $line |] op name other act gact sact p1 p2 p3 p4
    set v "v$i"
    switch -- $op {
        0  { catch {set $name $v} }
        1  { catch {set $name} }
        2  { catch {unset $name} }
        3  { catch {info exists $name} }
        4  { catch {Q $name $act $v} }
        5  { catch {G $name $gact $v} }
        6  { catch {S $name $other $sact} }
        7  { catch {namespace eval ns [list variable $name]} }
        8  { catch {array unset arr $p1} }
        9  { catch {array set arr [list k $v $p2 $v]} }
        10 { catch {incr $name} }
        11 { catch {array get arr} }
        12 { catch {array exists $name} }
        13 { catch {trace add variable $name $p3 T} }
        14 { catch {trace remove variable $name $p4 T} }
        15 { catch {trace info variable $name} }
        16 { catch {apply {{t} { upvar #0 $t u ; set u 5 }} $name} }
        17 { catch {array names arr} }
        18 { catch {info vars} }
        19 { catch { namespace delete ns ; namespace eval ns { variable v 9 ; variable w 9 ; variable a ; array set a {k 9} } } }
        20 { catch {array names {}} }
        21 { catch {lappend $name $v} }
    }
    incr i
}
# ---- final state dump
set out {}
foreach n $ALL { append out [list V $n [catch {set $n} r] $r [catch {array exists $n}] [catch {array size $n}] [catch {lsort [array names $n]}]] \n }
append out [list G [catch {lsort [array get arr]} r] $r] \n
append out [list E [catch {lsort [array get {}]} r] $r] \n
append out [list X [catch {lsort [array get x()} r] $r] \n
append out [list VARS [catch {lsort [info vars]} r] $r] \n
foreach n $ALL { append out [list TR $n [catch {trace info variable $n} r] [lsort $r]] \n }
append out [list TLOG [catch {lsort $tlog} r] $r] \n
puts $out
