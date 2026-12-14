# N1 package 机制族探针（tclPkg.c 逐机制对拍 oracle）：
# provide 冲突/版本语法与 a-b 内部表示/require 兼容语义/ifneeded 三态/
# unknown 链 0- 形/circular/错误装饰帧/present/错误码。
proc t {name script} {
    set code [catch {uplevel 1 $script} r opts]
    set ec {}; if {[dict exists $opts -errorcode]} {set ec [dict get $opts -errorcode]}
    set ei {}; if {[dict exists $opts -errorinfo]} {set ei [dict get $opts -errorinfo]}
    puts "$name|$code|$r|$ec|[string map [list \n \\n] $ei]"
}
package forget t t2 x y z foo f b n k c q demo a
t provide-conflict {package provide t 2.3; package provide t 2.2}
t provide-same-ok {package provide t2 2.3; package provide t2 2.3; package provide t2}
t provide-bad-ver {package provide t bad.ver}
t provide-alpha {package provide t 2.3a1; package provide t}
t ver-dot0 {package vcompare 8.5 8.5.0}
t ver-ab {package vcompare 8.5b0 8.5a5}
t ver-mid {package vcompare 1.2.3. 2.1}
t ver-dbl {package vcompare 1.2..3 2.1}
t ver-lead {package vcompare .1 2.1}
t ver-ak {package vcompare 111.2a.3 2.1}
t ver-32bit {package vcompare [expr {1<<31}] [expr {(1<<31)-1}]}
t req-minor {package vsatisfies 2.4 2.3}
t req-major {package vsatisfies 3.1 2.3}
t req-eq {package vsatisfies 2.3 2.3}
t req-multi {package vsatisfies 8.4 8.4 7.3}
t req-range-open {package vsatisfies 8.2- 8.5a5}
t req-range {package vsatisfies 8.5 8.5-8.6}
t req-range-in {package vsatisfies 8.5b1 8.5-8.5}
t req-dbl-dash {package vsatisfies 8.4 8.5-8.6-8.7}
t req-plus {package vsatisfies 8.4+ 8.4}
t require-best {package forget t; set x xxx; foreach i {1.4 3.4 2.3 2.4 2.2} {package ifneeded t $i "set x $i; package provide t $i"}; package require t; set x}
t require-minor-pick {package forget t; foreach i {1.4 3.4 2.3 2.4 2.2} {package ifneeded t $i "set x $i; package provide t $i"}; package require t 2.1; set x}
t require-major-conflict {package forget t; package provide t 2.3; package require t 1.2}
t require-cantfind-req {package forget t; package unknown {}; package ifneeded t 2.1 {set x 2}; package require t 2.5}
t require-cantfind-exact {package forget t; package unknown {}; foreach i {1.4 3.4 2.3 2.4 2.2} {package ifneeded t $i {set x i}}; package require -exact t 1.3}
t require-exact-arity {package require -exact a b c}
t require-exact-arity2 {package require -exact x}
t unknown-args-exact {package forget t; proc pkgUnknown args {set ::x $args; package provide [lindex $args 0] [lindex [split [lindex $args 1] -] 0]}; package unknown pkgUnknown; package require -exact t 1.5; set ::x}
t unknown-args-none {package forget {a b}; proc pkgUnknown args {set ::x $args; package provide [lindex $args 0] 2.0}; package unknown pkgUnknown; package require {a b}; set ::x}
t unknown-err-info {package forget t; proc pkgUnknown args {error "testing package unknown"}; package unknown pkgUnknown; catch {package require t} m; set ::errorInfo}
t unknown-noload {package forget t; proc pkgUnknown args {}; foreach i {1.4 3.4 2.3 2.4 2.2} {package ifneeded t $i {set x i}}; package unknown pkgUnknown; catch {package require -exact t 1.5} m}
t ifneeded-err-frame {package forget t; package ifneeded t 2.1 {package provide t 2.1; error "ifneeded test"}; catch {package require t 2.1} m; set ::errorInfo}
t ifneeded-clear-ver {package forget foo; package ifneeded foo 1 {package provide foo 1; error foo}; catch {package require foo} m; package provide foo}
t ifneeded-wrongprovide {package forget foo; package ifneeded foo 1 {package provide foo 2}; package require foo 1}
t ifneeded-break {package forget b; package ifneeded b 1 {break}; package require b}
t ifneeded-break2 {package forget b; package ifneeded b 1 {break}; package require b; package provide b}
t unknown-break {package forget c; package unknown {break ;#}; catch {package require c} m; package unknown {}}
t unknown-breakproc {package forget c; proc ub args {break}; package unknown ub; catch {package require c} m; package unknown {}}
t ifneeded-returncode {package forget n; package ifneeded n 1 {return -code 2}; package require n}
t ifneeded-version-eq {package forget t; package ifneeded t 1.4 {first}; package ifneeded t 01.4 {second}; package ifneeded t 1.4}
t ifneeded-badver {package ifneeded t xyz}
t circular-self {package forget foo; package ifneeded foo 1 {package require foo 1}; catch {package require foo 1} m}
t circular-pair {package forget foo bar; package ifneeded foo 1 {package require bar 1; package provide foo 1}; package ifneeded bar 1 {package require foo 1; package provide bar 1}; catch {package require foo 1} m}
t present-conflict {package forget t; package provide t 2.4; package present t 1.0}
t present-exact-conflict {package forget t; package provide t 2.4; package present -exact t 2.3}
t present-missing {package forget t; package present t}
t present-missing-ver {package forget t; package present t 2.4}
t present-missing-exact {package forget t; package present -exact t 2.4}
t present-badreq {package present a b c}
t present-flags {package present -bs a b}
t names-avail {package forget nn; package ifneeded nn 1.2 {dummy}; lsort [package names]}
t forget-all {package ifneeded a2 1.1 {first}; package ifneeded b2 2.3 {second}; package ifneeded c2 1.4 {third}; package forget; package forget a2 c2; lsort [package names]; package forget no-such a2}
t prefer-sticky {package prefer latest; package prefer stable; package prefer}
t prefer-bad {package prefer foo}
t prefer-args {package prefer foo bar}
t usage-provide {package provide}
t usage-provide2 {package provide a b c}
t usage-unknown {package unknown a b}
t usage-names {package names a}
t usage-vcompare {package vcompare a}
t usage-vsatisfies {package vsatisfies a}
t usage-ifneeded {package ifneeded a}
t usage-require {package require}
t usage-present {package present}
t usage-present-exact {package present -exact}
t usage-require-exact {package require -exact}
t usage-versions {package versions}
t usage-badopt {package foo}
