proc __teq {label got want} {
    if {$got ne $want} {
        error "$label: got [list $got] want [list $want]"
    }
}
proc __thas {label text needle} {
    if {[string first $needle $text] < 0} {
        error "$label: missing [list $needle] in [list $text]"
    }
}
proc __tlacks {label text needle} {
    if {[string first $needle $text] >= 0} {
        error "$label: unexpected [list $needle] in [list $text]"
    }
}
#@ test_sub_inline_values
set x [expr {6 * 7}]
__teq sub1 $x 42
set _ ok
---
catch {set x [[]]} m
__teq sub2 $m {invalid command name ""}
set _ ok
---
set x [list]
__teq sub3 $x {}
set _ ok
---
proc f n { expr {$n + 1} }
set x [f [f [f 0]]]
__teq sub4 $x 3
set _ ok
---
set x [list a; list b]
__teq sub5 $x b
set _ ok
#@ lappend_slot_result_reads_top_level_slot_cache
set x ""
set r [list [lappend x first] [lappend x second]]
__teq lap [list $r $x] {{first {first second}} {first second}}
set _ ok
#@ fused_branch_fallthrough_keeps_site
proc t {} {
    set x 44
    while {$x < 100} {
        error "boom"
    }
}
catch {t} m
set info $::errorInfo
__thas fused1 $info {error "boom"}
__thas fused2 $info {(procedure "t" line 4)}
set _ ok
#@ test_sub_inline_expr_partial_rollback
set q [expr {1 && 0}]
__teq roll1 $q 0
set _ ok
---
set q [expr {0 || 7}]
__teq roll2 $q 1
set _ ok
---
set q [expr {1 && 0}]
__teq roll3 $q 0
set _ ok
#@ test_expr_inline_values
set a [expr {[expr {6 * 7}] + 1}]
__teq ev1 $a 43
set _ ok
---
proc f x { expr {$x + 10} }
set d [expr {[f 5] + [f 6]}]
__teq ev2 $d 31
set _ ok
---
proc f x { expr {$x + 10} }
set e [expr {-[f 6]}]
__teq ev3 $e -16
set _ ok
---
proc h {} { list 1 2 }
set i [expr {[llength [h]] == 2}]
__teq ev4 $i 1
set _ ok
---
proc fib n {
    if {$n < 2} { return $n }
    expr {[fib [expr {$n - 1}]] + [fib [expr {$n - 2}]]}
}
__teq ev5 [fib 12] 144
set _ ok
---
set L {}
set n 0
while {[llength $L] < 3} { lappend L [incr n] }
__teq ev6 $L {1 2 3}
set _ ok
---
set hits 0
for {set i 0} {$i < 3} {incr i} {
    set t [expr {[continue] + 1}]
    incr hits
}
__teq ev7 $hits 0
set _ ok
---
proc r {} { expr {1 + [return 42]} }
__teq ev8 [r] 42
set _ ok
#@ test_if_arm_body_line_rebase
proc b1 {} {
    if {0} { puts a } else { nosuch }
}
catch {b1} m
set info $::errorInfo
__thas if1 $info {(procedure "b1" line 2)}
__thas if2 $info {"nosuch"}
set _ ok
#@ test_control_flow_does_not_leak_fresh
set out {}
for {set i 0} {$i < 4} {incr i} {
    if {[expr {$i % 2}] == 0} { lappend out even-$i ; continue }
    lappend out odd-$i
}
proc deep n { expr {[expr {[nosuch $n]}] + 1} }
catch {deep 3} m
set info $::errorInfo
__thas cf1 $info {"nosuch $n"}
__tlacks cf2 $info {"expr {[nosuch $n]}"}
__tlacks cf3 $info "\"expr {\[expr"
set _ ok
#@ test_incr_fast_paths
set x 5
incr x
__teq inc1 $x 6
set _ ok
---
set x 1000000
incr x 41
__teq inc2 $x 1000041
set _ ok
---
incr fresh
__teq inc3 $fresh 1
set _ ok
---
set s abc
catch {incr s} m
__teq inc4 $m {expected integer but got "abc"}
set _ ok
---
set a(1) 7
incr a(1) 2
__teq inc5 $a(1) 9
set _ ok
---
set x [expr {1000000 + 2}]
__teq inc6 $x 1000002
set _ ok
---
set x -5
__teq inc7 $x -5
set _ ok
#@ test_foreach_inline_values
proc p {} {
    set r {}
    foreach i {a b c} { lappend r $i }
    return $r
}
__teq fe1 [p] {a b c}
set _ ok
---
proc p {} {
    set r {}
    foreach {x y} {1 2 3} { lappend r $x-$y }
    return $r
}
__teq fe2 [p] {1-2 3-}
set _ ok
---
proc p {} {
    set r {}
    foreach a {1 2} b {x y} { lappend r $a$b }
    return $r
}
__teq fe3 [p] {1x 2y}
set _ ok
---
proc p {} {
    set hit 0
    foreach i {} { incr hit }
    return $hit
}
__teq fe4 [p] 0
set _ ok
---
proc p {} {
    foreach i {1 2} {}
    return done
}
__teq fe5 [p] done
set _ ok
---
proc p {} {
    set s 0
    foreach i {1 2 3 4} { incr s $i }
    return $s
}
__teq fe6 [p] 10
set _ ok
---
proc p {} {
    set r {}
    foreach a {1 2} { foreach b {x y} { lappend r $a$b } }
    return $r
}
__teq fe7 [p] {1x 1y 2x 2y}
set _ ok
#@ test_foreach_inline_break_continue
proc p {} {
    set r {}
    foreach i {1 2 3 4} {
        if {$i == 3} break
        lappend r $i
    }
    return $r
}
__teq fb1 [p] {1 2}
set _ ok
---
proc p {} {
    set r {}
    foreach i {1 2 3 4} {
        if {$i == 2} continue
        lappend r $i
    }
    return $r
}
__teq fb2 [p] {1 3 4}
set _ ok
---
proc p {} {
    set c [catch {foreach i {1} { return -code break -level 2 }}]
    return $c
}
__teq fb3 [p] 2
set _ ok
---
proc q {} {
    catch {foreach i {1} { return -code break -level 2 }} c
    return ,$c,
}
__teq fb4 [q] {,,}
set _ ok
---
proc p {} {
    foreach i {1 2} { return $i }
}
__teq fb5 [p] 1
set _ ok
#@ test_lmap_inline_values
proc p {} { lmap i {1 2 3} { expr {$i * 2} } }
__teq lm1 [p] {2 4 6}
set _ ok
---
proc p {} {
    lmap i {1 2 3 4} {
        if {$i == 2} break
        expr {$i * 10}
    }
}
__teq lm2 [p] 10
set _ ok
---
proc p {} {
    lmap i {1 2 3} {
        if {$i == 2} continue
        expr {$i * 10}
    }
}
__teq lm3 [p] {10 30}
set _ ok
---
proc p {} { lmap i {1 2} { return -level 0 v$i } }
__teq lm4 [p] {v1 v2}
set _ ok
---
proc p {} { lmap {a b} {1 2 3 4} { expr {$a + $b} } }
__teq lm5 [p] {3 7}
set _ ok
#@ test_foreach_inline_error_framing
proc p {} {
    foreach x {1 2 3} {
        nosuchcmd
    }
}
catch {p} m
set info $::errorInfo
__teq ferr1 $m {invalid command name "nosuchcmd"}
__thas ferr2 $info {"nosuchcmd"}
__thas ferr3 $info {(procedure "p" line 3)}
__tlacks ferr4 $info {"foreach" body}
__tlacks ferr5 $info {"foreach x}
set _ ok
---
proc p {} {
    set a(0) 44
    foreach a {1 2 3} { set x 1 }
}
catch {p} m
set code $::errorCode
set info $::errorInfo
__teq ferr6 $m {can't set "a": variable is array}
__teq ferr7 $code {TCL WRITE VARNAME}
__thas ferr8 $info {"foreach a {1 2 3} { set x 1 }}
__thas ferr9 $info {(procedure "p" line 3)}
__tlacks ferr10 $info {(setting foreach loop variable}
set _ ok
#@ test_foreach_dispatched_error_framing
unset -nocomplain a
set a(0) 44
catch {foreach a {1 2 3} {}} m
set code $::errorCode
set info $::errorInfo
__teq fderr1 $m {can't set "a": variable is array}
__teq fderr2 $code {TCL WRITE VARNAME}
__thas fderr3 $info {(setting foreach loop variable "a")}
set _ ok
---
catch {foreach i {1 2 3} { nosuchcmd }} m
set info $::errorInfo
__teq fderr4 $m {invalid command name "nosuchcmd"}
__thas fderr5 $info {("foreach" body line 1)}
__thas fderr6 $info {"foreach i {1 2 3} { nosuchcmd }}
set _ ok
#@ test_lmap_dispatched_error_framing
unset -nocomplain a
set a(0) 44
catch {lmap a {1 2 3} {set x 1}} m
set code $::errorCode
set info $::errorInfo
__teq lderr1 $m {can't set "a": variable is array}
__teq lderr2 $code {TCL WRITE VARNAME}
__thas lderr3 $info {(setting lmap loop variable "a")}
set _ ok
---
catch {lmap i {1 2 3} { nosuchcmd }} m
set info $::errorInfo
__teq lderr4 $m {invalid command name "nosuchcmd"}
__thas lderr5 $info {("lmap" body line 1)}
__thas lderr6 $info {"lmap i {1 2 3} { nosuchcmd }}
set _ ok
---
catch {lmap i {1 2} {
    set t $i
    nosuchcmd2
}} m
set info $::errorInfo
__thas lderr7 $info {("lmap" body line 3)}
set _ ok
#@ test_foreach_slots_and_degrade
proc p {} {
    set last 0
    foreach i {5 6 7} { set last $i }
    return $last
}
__teq fsd1 [p] 7
set _ ok
---
proc inner {n} { upvar 1 $n s; set s 99 }
proc p {} {
    set r {}
    foreach i {1 2} { inner i; lappend r $i }
    return $r
}
__teq fsd2 [p] {99 99}
set _ ok
---
proc p {} {
    set r {}
    foreach i {1 2 3} {
        lappend r [info exists i]
        unset i
    }
    return $r
}
__teq fsd3 [p] {1 1 1}
set _ ok
---
proc p {} {
    set r {}
    foreach ::g {1 2} { lappend r $::g }
    return $r
}
__teq fsd4 [p] {1 2}
set _ ok
#@ test_foreach_in_noninline_shapes_stay_dispatched
proc p {} { foreach i {1} "nosuchcmd" }
catch {p} m
set info $::errorInfo
__thas nis1 $info {("foreach" body line 1)}
set _ ok
---
proc p {b} { foreach i {1} $b }
catch {p nosuchcmd} m
set info $::errorInfo
__thas nis2 $info {("foreach" body line 1)}
set _ ok
#@ test_catch_body_shapes_by_context
set a(0) 44
catch {lmap a {1 2 3} {}} m
__teq cbs1 $::errorInfo "can't set \"a\": variable is array\n    (setting lmap loop variable \"a\")\n    invoked from within\n\"lmap a {1 2 3} {}\""
set _ ok
---
proc p {} {
    set a(0) 44
    catch {lmap a {1 2 3} {}} m
    set ::errorInfo
}
__teq cbs2 [p] "can't set \"a\": variable is array\n    while executing\n\"lmap a {1 2 3} {}\""
set _ ok
---
set r [apply {{} {
    set a(0) 44
    catch {lmap a {1 2 3} {}} m
    set ::errorInfo
}}]
__teq cbs3 $r "can't set \"a\": variable is array\n    while executing\n\"lmap a {1 2 3} {}\""
set _ ok
---
proc p {} {
    set a(0) 44
    eval {catch {lmap a {1 2 3} {}} m}
    set ::errorInfo
}
__teq cbs4 [p] "can't set \"a\": variable is array\n    (setting lmap loop variable \"a\")\n    invoked from within\n\"lmap a {1 2 3} {}\""
set _ ok
---
proc p {} {
    set a(0) 44
    catch "lmap a {1 2 3} {}" m
    set ::errorInfo
}
__teq cbs5 [p] "can't set \"a\": variable is array\n    (setting lmap loop variable \"a\")\n    invoked from within\n\"lmap a {1 2 3} {}\""
set _ ok
---
proc p {b} {
    set a(0) 44
    catch $b m
    set ::errorInfo
}
__teq cbs6 [p {lmap a {1 2 3} {}}] "can't set \"a\": variable is array\n    (setting lmap loop variable \"a\")\n    invoked from within\n\"lmap a {1 2 3} {}\"\n    invoked from within\n\"catch \$b m\""
set _ ok
#@ test_apply_lambda_compiles
__teq al1 [apply {{x} {
    set r {}
    foreach i $x { lappend r [expr {$i * 2}] }
    return $r
}} {1 2 3}] {2 4 6}
set _ ok
---
__teq al2 [apply {{} { lmap i {1 2 3} { expr {$i * $i} } }}] {1 4 9}
set _ ok
---
__teq al3 [apply {{a {b 10}} { expr {$a + $b} }} 5] 15
set _ ok
---
__teq al4 [apply {{args} { llength $args }} a b c] 3
set _ ok
---
catch {apply {{} { nosuchcmd }}} m
set info $::errorInfo
__thas al5 $info {"nosuchcmd"}
__thas al6 $info {(lambda term "{} { nosuchcmd }" line 1)}
set _ ok
---
catch {apply {{} { set x "unterm}} } m
__teq al7 $m {missing "}
set _ ok
#@ test_foreach_inside_loop_constructs
proc a {} { set c 1; while $c { foreach i {1} { nosuchcmd } ; set c 0 } }
catch {a} m
set info $::errorInfo
__thas fil1 $info {("foreach" body line 1)}
set _ ok
---
proc b {} { if {1} { foreach i {1} { nosuchcmd } } }
catch {b} m
set info $::errorInfo
__thas fil2 $info {"nosuchcmd"}
__tlacks fil3 $info {"foreach" body}
__thas fil4 $info {(procedure "b" line 1)}
set _ ok
#@ test_slot_basics
__teq sb1 [proc p {a b} { set c [expr {$a + $b}] ; incr c ; return $c }; p 1 2] 4
set _ ok
---
__teq sb2 [proc q {} { set x 5; set x }; q] 5
set _ ok
---
__teq sb3 [proc r {a} { set a 9; return $a }; r 1] 9
set _ ok
---
__teq sb4 [proc s {x args} { return $x|[llength $args] }; s 1 2 3] {1|2}
set _ ok
---
__teq sb5 [proc d {a {b 7}} { return $a+$b }; d 1] 1+7
set _ ok
#@ test_slot_use_before_set_error
proc p {} { puts $never }
catch p m
__teq sub1 $m {can't read "never": no such variable}
set _ ok
---
proc p {a} { unset a; set a }
catch {p 1} m
__teq sub2 $m {can't read "a": no such variable}
set _ ok
#@ test_slot_uncompiled_writer_aliasing
proc f {} {
    set total 0
    foreach i {1 2 3} { incr total $i }
    return $total
}
__teq suw1 [f] 6
set _ ok
---
proc c {} {
    set msg old
    catch {error boom} msg
    return $msg
}
__teq suw2 [c] boom
set _ ok
---
proc l {} {
    set v a
    lappend v b
    return $v
}
__teq suw3 [l] {a b}
set _ ok
---
proc a {} {
    set v 1
    unset v
    set v 2
    return $v
}
__teq suw4 [a] 2
set _ ok
---
proc e {x} { return [info exists x] }
__teq suw5 [e 1] 1
set _ ok
---
proc e2 {x} {
    unset x
    return [info exists x]
}
__teq suw6 [e2 1] 0
set _ ok
---
proc w {} {
    set i 0
    while {$i < 4} { incr i }
    return $i
}
__teq suw7 [w] 4
set _ ok
#@ test_slot_degrade_upvar
proc inner {n} { upvar 1 $n s; incr s }
proc outer {} { set shared 41; inner shared; return $shared }
__teq sdu1 [outer] 42
set _ ok
---
proc p {} { set x 1; upvar 0 y x }
catch p m
__teq sdu2 $m {variable "x" already exists}
set _ ok
#@ test_slot_degrade_global
set g 10
proc p {} { global g; incr g; return $g }
__teq sdg1 [p] 11
__teq sdg2 $g 11
set _ ok
---
proc p {} { set g2 3; global g2 }
catch {p} m
__teq sdg3 $m {variable "g2" already exists}
set _ ok
---
proc p {} { global g3; set g3 3; return $g3 }
__teq sdg4 [p] 3
set _ ok
#@ test_slot_degrade_array
proc p {} { set a(0) x; return [array exists a] }
__teq sda1 [p] 1
set _ ok
---
proc p {} { set a(0) 1; set a(1) 2; return $a(0)$a(1) }
__teq sda2 [p] 12
set _ ok
#@ test_slot_degrade_trace
proc p {} {
    set t 1
    trace add variable t write {apply {args {set ::hit 1}}}
    set t 2
    return [list $t [info exists ::hit]]
}
__teq sdt1 [p] {2 1}
set _ ok
#@ test_slot_enumeration_degrades
proc p {a b} { set loc1 1; set loc2 2; lsort [info locals] }
__teq sde1 [p 1 2] {a b loc1 loc2}
set _ ok
---
proc p {z} { set w 9; lsort [info vars] }
__teq sde2 [p 5] {w z}
set _ ok
---
proc p {q} { set inner 3; info frame 0 }
__teq sde3 [p 9] {type proc line 1 cmd {info frame 0} proc ::p level 0}
set _ ok
#@ test_slot_tailcall_rebind
proc tc {n acc} {
    if {$n <= 0} { return $acc }
    tailcall tc [expr {$n - 1}] [expr {$n + $acc}]
}
__teq stc1 [tc 5 0] 15
set _ ok
---
proc a {n} { if {$n <= 0} { return a }; tailcall b [expr {$n - 1}] }
proc b {n} { if {$n <= 0} { return b }; tailcall a [expr {$n - 1}] }
__teq stc2 [a 4] a
set _ ok
#@ test_slot_epoch_fallback
proc p {a} { set b [expr {$a + 1}]; return $b }
rename set myset
proc set {args} { uplevel 1 [linsert $args 0 myset] }
__teq sept [p 1] 2
set _ ok
#@ test_slot_statics_stay_name_keyed
proc p {} { set c 5; return $c }
__teq sss [p] 5
set _ ok
#@ test_slot_duplicate_param_names_stay_name_keyed
proc cb {old - -} { return [list $old [info level 0]] }
__teq sdup1 [cb a b c] {a {cb a b c}}
set _ ok
---
proc dq {x x} { return $x }
__teq sdup2 [dq 7 8] 8
set _ ok
#@ test_slot_exotic_param_names
proc p {a b} { return [list $a $b] }
__teq sex1 [p 1 2] {1 2}
set _ ok
---
proc p {n} { set n [expr {$n * 2}]; return $n }
__teq sex2 [p 21] 42
set _ ok
#@ test_for_tail_fusion_continue_landing
proc p {} {
    set acc {}
    for {set i 0} {$i < 5} {incr i} {
        if {$i == 1 || $i == 3} continue
        lappend acc $i
    }
    return $acc
}
__teq ftf1 [p] {0 2 4}
set _ ok
---
set acc {}
for {set i 0} {$i < 4} {incr i} {
    if {$i == 2} continue
    lappend acc $i
}
__teq ftf2 $acc {0 1 3}
set _ ok
