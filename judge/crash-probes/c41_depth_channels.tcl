# crash-probe: c41 multi-channel recursion depth limit (catch / eval / uplevel /
# namespace eval / ::unknown).
#
# 整合自深度记账批遗留草稿（fb_b01/fb_catch/fb_eval/fb_nseval/fb_unknown/
# fb_uplevel）：覆盖 proc 之外经由 catch、eval、uplevel、namespace eval 与
# ::unknown 触发的深层递归，确保在默认 recursionlimit 下稳定抛出可捕获的
# "too many nested evaluations" 而非触发原生栈溢出。

proc chk_limit {label script} {
    set c [catch {uplevel 1 $script} m]
    if {$c == 1 && [string match "too many nested evaluations*" $m]} {
        puts "ok $label"
    } else {
        puts "FAIL $label: c=$c m=[string range $m 0 60]"
        exit 1
    }
}

proc R_catch {n} {
    if {$n <= 0} { return 0 }
    if {[catch {R_catch [expr {$n - 1}]} m]} {
        error $m
    }
    return $m
}
chk_limit catch-recur {R_catch 5000}

proc R_eval {n} {
    if {$n <= 0} { return 0 }
    eval [list R_eval [expr {$n - 1}]]
}
chk_limit eval-recur {R_eval 5000}

proc R_uplevel {n} {
    if {$n <= 0} { return 0 }
    uplevel 1 [list R_uplevel [expr {$n - 1}]]
}
chk_limit uplevel-recur {R_uplevel 5000}

proc R_nseval {n} {
    if {$n <= 0} { return 0 }
    namespace eval ::c41_ns_$n {}
    namespace delete ::c41_ns_$n
    R_nseval [expr {$n - 1}]
}
chk_limit nseval-recur {R_nseval 5000}

proc ::c41_unknown_test {} {
    rename ::unknown ::c41_orig_unknown
    proc ::unknown {args} {
        set n [llength $args]
        if {$n > 5000} { error "unexpectedly deep" }
        ::unknown {*}$args x
    }
    set c [catch {::unknown 0} m]
    rename ::unknown {}
    rename ::c41_orig_unknown ::unknown
    if {$c == 1 && [string match "too many nested evaluations*" $m]} {
        puts "ok unknown-recur"
    } else {
        puts "FAIL unknown-recur: c=$c m=[string range $m 0 60]"
        exit 1
    }
}
::c41_unknown_test
