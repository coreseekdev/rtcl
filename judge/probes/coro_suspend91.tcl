# coroutine 9.1 suspension matrix — N5 架构批（AST 走查器挂起冻结对标
# 字节码 SuspendedState）的钉形探针：coroutine.test 35 失败族逐族 +
# 相邻保持面（yield 正常路径 / 双引擎一致 / try-catch-return-code /
# 循环内挂起 / coroinject-coroprobe 交错）。全部输出确定性，期望与
# tclsh 9.1 逐字节一致（probes 门 = rtcl vs oracle diff）。
#
# 逐族（family: 原失败面 → 本探针的段名）：
#   1.5/1.6   entry 命令即 yield          -> sec-entry-yield
#   1.7-1.10  yield 穿 uplevel/eval 边界  -> sec-crossing
#   1.12      proc 体挂起（保持面）        -> sec-proc-body
#   3.1       info level 计数             -> sec-info-level
#   3.3/3.4   info coroutine（保持面）     -> sec-info-coroutine
#   3.5       rename 后 info coroutine    -> sec-info-coroutine
#   4.1-4.3   挂起协程帧的 unset trace    -> sec-unset-traces
#   4.6/4.7   compile context（floor）    -> sec-compile-context
#   6.1-6.3   resume 元数律               -> sec-resume-arity
#   7.2       yieldto 多参 resume         -> sec-yieldto
#   9.1/9.2   coroprobe 循环体挂起        -> sec-coroprobe
#   9.9       coroprobe 协程语境          -> sec-coroprobe-ctx
#   10.1-10.3 coroinject yield/yieldto    -> sec-coroinject
#   11.1      corotype（保持面）           -> sec-corotype
#   2.1-2.7   生命周期（保持面）           -> sec-lifecycle
#   相邻面     try/catch/return -code/    -> sec-adjacent
#             while/foreach 协程内不回退

proc p label { puts "== $label" }

# --- sec-entry-yield: entry 命令本身即 yield/yieldto（1.5/1.6） ---
p entry-yield
coroutine e1 yield
puts "[e1]|[catch e1 m1]|$m1"
coroutine e2 [list yield]
puts "[e2 a]|[catch e2 m2]|$m2"
# resume 元数随挂命令（6.3 单可选参）
coroutine e3 yield
puts "[catch {e3 x y} m3]|$m3"

# --- sec-crossing: yield 穿 uplevel/eval 边界（1.7-1.10） ---
p crossing
set body {
    set i $start
    set imax $stop
    yield
    while {$i < $imax} {
        uplevel 0 [list yield [expr {$i*$stop}]]
        incr i
    }
}
coroutine f1 ::apply [list {{start 0} {stop 10}} $body]
set r {}
for {set k 1} {$k < 4} {incr k} { lappend r [eval f1 $k] }
puts "$r|[catch f1 m4]|$m4"
set body {
    set i $start
    set imax $stop
    yield
    while {$i < $imax} {
        uplevel 0 yield [expr {$i*$stop}]
        incr i
    }
}
coroutine f2 ::apply [list {{start 0} {stop 10}} $body]
set r {}
for {set k 1} {$k < 4} {incr k} { lappend r [eval f2 $k] }
puts "$r|[catch f2 m5]|$m5"
proc moo {} {
    upvar 1 i i stop stop
    yield [expr {$i*$stop}]
}
set body {
    set i $start
    set imax $stop
    yield
    while {$i < $imax} {
        eval moo
        incr i
    }
}
coroutine f3 ::apply [list {{start 0} {stop 10}} $body]
set r {}
for {set k 1} {$k < 4} {incr k} { lappend r [f3 $k] }
puts "$r|[catch f3 m6]|$m6"
set body {
    set i $start
    set imax $stop
    yield
    while {$i < $imax} {
        eval yield [expr {$i*$stop}]
        incr i
    }
}
coroutine f4 ::apply [list {{start 0} {stop 10}} $body]
set r {}
for {set k 1} {$k < 4} {incr k} { lappend r [eval f4 $k] }
puts "$r|[catch f4 m7]|$m7"

# --- sec-proc-body: proc 体挂起（1.12 保持面） ---
p proc-body
set body {
    set i $start
    set imax $stop
    yield
    while {$i < $imax} {
        uplevel 0 [list yield [expr {$i*$stop}]]
        incr i
    }
}
proc pmoo {{start 0} {stop 10}} $body
coroutine f5 pmoo 2 8
puts "[f5] [f5]"

# --- sec-info-level: 协程在 uplevel #0（3.1） ---
p info-level
proc la {} {while 1 {yield [info level]}}
proc lb {} f6
set l0 [coroutine f6 la]
set l1 [f6]
set l2 [lb]
puts "$l0 $l1 $l2"
rename la {}
rename lb {}

# --- sec-info-coroutine: info coroutine + rename 消名（3.3/3.4/3.5） ---
p info-coroutine
proc ca {} {info coroutine}
proc cb {} {ca}
puts "[cb]"
puts "[coroutine f7 cb]"
rename ca {}
rename cb {}
proc ca {} {info coroutine}
proc cb2 {} {rename [info coroutine] {}; ca}
puts "[coroutine f8 cb2]"
rename ca {}
rename cb2 {}

# --- sec-unset-traces: 挂起协程帧的 unset trace（4.1/4.2/4.3） ---
p unset-traces
proc tfoo {} {
    set v 1
    trace add variable v {write unset} tbar
    yield
    set v 2
    yield
    set v 3
}
proc tbar args {lappend ::tres $args}
set ::tres {}
coroutine ta tfoo
set r {}
lappend r [ta] [ta] [set ::tres]
unset ::tres
puts "$r"
proc tfoo2 {} {
    set v 1
    trace add variable v {read unset} tbar
    yield
    set v 2
    set v
    yield
    set v 3
}
set ::tres {}
coroutine tb tfoo2
set r {}
lappend r [tb] [tb] [set ::tres]
unset ::tres
puts "$r"
set ::tres {}
coroutine tc tfoo
tc
tc
coroutine tc tfoo
tc
rename tc {}
set r [set ::tres]
unset ::tres
puts "$r"
rename tfoo {}
rename tfoo2 {}
rename tbar {}

# --- sec-compile-context: eval 体在协程自身语境（4.6/4.7） ---
p compile-context
proc fx x {
    coroutine D1 eval {yield X$x;yield Y}
}
puts "[catch {fx 12} m9]|$m9"
rename fx {}
proc fy x {
    coroutine D2 eval {yield X$x;yield Y$x}
}
set ::x 15
set ::x [fy 12]
set r [D2]
D2
unset ::x
puts "$r"
rename fy {}

# --- sec-resume-arity: resume 元数律（6.1-6.3） ---
p resume-arity
set lambda [list {{start 0} {stop 10}} {
    set i $start
    set imax $stop
    yield
    while {$i < $imax} {
        uplevel 0 [list yield [expr {$i*$stop}]]
        incr i
    }
}]
coroutine na ::apply $lambda
puts "[na]"
coroutine nb ::apply $lambda
puts "[nb a]"
coroutine nc ::apply $lambda
puts "[catch {nc a a} mc]|$mc"

# --- sec-yieldto: yieldto 多参（7.2） ---
p yieldto
proc ybody {} {
    set a 1
    while 1 {
        set a [yield $a]
        set a [yieldto return -level 0 $a]
        lappend a [llength $a]
    }
}
coroutine ya ybody
coroutine yb ybody
puts "[ya x] [ya y z] [ya \{p] [ya \{q r] [ya] [ya] [rename ya {}] [yb ok] [rename yb {}]"
rename ybody {}

# --- sec-coroprobe: coroprobe 循环体挂起（9.1/9.2） ---
p coroprobe
coroutine d1 apply {{} { foreach i {1 2} yield }}
set r {}
lappend r [coroprobe d1 set i] [d1] [coroprobe d1 set i] [d1]
puts "$r"
catch {rename d1 {}}
coroutine d2 apply {{} { lmap i {1 2} {yieldto string cat} }}
set r {}
lappend r [coroprobe d2 set i] [d2 a b] [coroprobe d2 set i] [d2 c d]
puts "$r"
catch {rename d2 {}}

# --- sec-coroprobe-ctx: coroprobe 协程语境（9.9） ---
p coroprobe-ctx
interp create ip1
set rr [ip1 eval {
    coroutine demo apply {{} {
        set f [info level],[info frame]
        foreach i {1 2} yield
    }}
    coroprobe demo apply {{} {
        upvar 1 f f
        list [info coroutine] [info level] [info frame] $f
    }}
}]
puts "$rr"
interp delete ip1

# --- sec-coroinject: coroinject yield/yieldto（10.1/10.2/10.3） ---
p coroinject
set result {}
coroutine g1 apply {{} { lmap i {1 2} yield }}
coroinject g1 apply {{op val} {lappend ::result $op $val}}
set r {}
lappend r [set result] [g1 x] [g1 y] [set result]
puts "$r"
catch {rename g1 {}}
set result {}
coroutine g2 apply {{} { lmap i {1 2} yield }}
coroinject g2 apply {{op val} {lappend ::result $op $val A;return $val}}
coroinject g2 apply {{op val} {lappend ::result $op $val B;return $val}}
set r {}
lappend r [set result] [g2 x] [g2 y] [set result]
puts "$r"
catch {rename g2 {}}
set result {}
coroutine g3 apply {{} { lmap i {1 2} {yieldto string cat} }}
coroinject g3 apply {{op val} {lappend ::result $op $val;return $val}}
set r {}
lappend r [set result] [g3 x mp] [g3 y le] [set result]
puts "$r"
catch {rename g3 {}}
unset result

# --- sec-corotype: corotype 保持面（11.1） ---
p corotype
coroutine ct eval {
    yield
    yield "PHASE 1"
    yieldto string cat "PHASE 2"
    ::tcl::unsupported::corotype [info coroutine]
}
puts "[ct] [::tcl::unsupported::corotype ct] [ct] [::tcl::unsupported::corotype ct] [ct]"
catch {rename ct {}}

# --- sec-lifecycle: 生命周期保持面（2.1-2.7） ---
p lifecycle
coroutine h1 set x 3
catch {h1} mh1
puts "$mh1"
coroutine h2 ::apply [list {} {yield; yield 1; return 2}]
puts "[h2] [h2] [catch h2 mh2]|$mh2"
coroutine h3 ::apply [list {} {yield;yield 1; error ouch!}]
puts "[h3] [catch h3 mh3]|$mh3 [catch h3 mh4]|$mh4"
coroutine h5 ::apply [list {} {yield; yield 1; return 2}]
puts "[h5] [rename h5 {}] [catch h5 mh7]|$mh7"
coroutine h6 ::apply [list {} {yield; rename h6 {}; yield 1; return 2}]
puts "[h6] [catch h6 mh8]|$mh8"

# --- sec-adjacent: 相邻保持面——try/catch/return -code/while/foreach ---
p adjacent
proc adj {} {
    set acc {}
    set k 0
    set m {}
    if {[catch {error E1} m]} { lappend acc caught:$m }
    lappend acc [catch {return -code 2 RC}]
    while {$k < 2} {
        lappend acc [yield W$k]
        incr k
    }
    foreach i {a b} {
        lappend acc [yield F$i]
    }
    return $acc
}
coroutine ac adj
puts "[ac]"
puts "[ac p1]"
puts "[ac p2]"
puts "[ac p3]"
catch {ac} m10
puts "$m10"
catch {rename adj {}}
# yield 正常路径深度交错：两个协程互相交叠 resume
proc tw {n} {
    for {set i 0} {$i < $n} {incr i} {
        set v [yield "t$n:$i"]
    }
    return "done$n"
}
coroutine w1 ::tw 2
coroutine w2 ::tw 3
set r {}
lappend r [catch {w1} v1] $v1 [catch {w2} v2] $v2 [catch {w1 a} v3] $v3
lappend r [catch {w2 b} v4] $v4 [catch {w2 c} v5] $v5 [catch {w2 d} v6] $v6
lappend r [catch {w2 e} v7] $v7 [catch {w1 f} v8] $v8 [catch {w2 g} v9] $v9
puts "$r"
