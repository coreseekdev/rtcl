# clock-gate harness -- clock.test 全套对拍（oracle vs rtcl）用的 mini-tcltest。
#
# 裁决 A（9.1 忠实分层）验收门：source 官方 clock.test（.refer 源树，
# 只读），用本 harness 的 ::tcltest 桩逐用例执行并记账，两台引擎各自
# 跑完输出逐字节对拍（judge/clock-gate/run.sh 同 probes.sh 口径）。
#
# 桩面 = clock.test 实际触碰的 tcltest API（2026-12-09 全量 grep 钉形）：
#   test / Skip / testConstraint / numTests / skippedBecause /
#   loadTestedCommands / cleanupTests / outputChannel / timerate。
# 纯 Tcl 实现，两引擎同语义（这是对拍能成立的前提）。
#
# 诊断旋钮：CLOCKGATE_PRELOAD=1 时先 source [info library]/clock.tcl
# （两引擎都走 zipfs 卷，同源）——用于退役前基线（rtcl 无钩子链时
# clock.test 首行 tcltzdata 约束即死）。正式门禁不设该旋钮。
#
# 兜底桩：::tcl::clock::ClearCaches 仅在该命令缺席时补空桩（退役前
# rtcl 无 clock.tcl 尾清理调用；退役后真实现生效，桩不触发）。

namespace eval ::tcltest {
    variable numTests
    array set numTests {Total 0 Passed 0 Failed 0 Skipped 0}
    variable skippedBecause
    array set skippedBecause {}
    variable constraints
    array set constraints {}
    namespace export test Skip testConstraint timerate outputChannel \
        loadTestedCommands cleanupTests makeDirectory makeFile \
        removeDirectory removeFile
}

proc ::tcltest::outputChannel {} { return stdout }

proc ::tcltest::loadTestedCommands {} {}

proc ::tcltest::cleanupTests {} {}

# testConstraint name ?value?  查询形回 0（未定义约束 = 不满足）。
proc ::tcltest::testConstraint {args} {
    variable constraints
    if {[llength $args] == 0} { return 0 }
    set n [lindex $args 0]
    if {[llength $args] == 1} {
        return [expr {[info exists constraints($n)] ? $constraints($n) : 0}]
    }
    set constraints($n) [expr {[lindex $args 1] ? 1 : 0}]
    return
}

# ::tcltest::Skip —— 用例体内请求跳过（clock-33.* 计时面），以
# CLOCKGATE SKIP errorCode 冒泡给 test 主体。
proc ::tcltest::Skip {reason} {
    return -code error -errorcode [list CLOCKGATE SKIP $reason] "skipped: $reason"
}

# tcltest 的临时文件/目录工具（clock-56.* 的 alt-tzdata 面）。
proc ::tcltest::makeDirectory {name {dir .}} {
    set p [file join $dir $name]
    file mkdir $p
    return $p
}

proc ::tcltest::makeFile {contents name {dir .}} {
    set p [file join $dir $name]
    set f [open $p w]
    puts -nonewline $f $contents
    close $f
    return $p
}

proc ::tcltest::removeFile {name {dir .}} {
    catch {file delete -force -- [file join $dir $name]}
}

proc ::tcltest::removeDirectory {name {dir .}} {
    catch {file delete -force -- [file join $dir $name]}
}

# tcltest::timerate 的 clock.test 子集：{iterations us ...} 首位只被
# 与阈值比较；循环内 break/return 等控制流终止计时（body 会置调用方
# 局部变量——uplevel 1 同 tcltest）。
proc ::tcltest::timerate {script {ms 1} {overhead 0}} {
    set count 0
    set start [clock microseconds]
    set deadline [expr {$start + $ms * 1000}]
    while {[clock microseconds] < $deadline} {
        set code [catch {uplevel 1 $script} r opts]
        incr count
        if {$code != 0} { break }
    }
    set elapsed [expr {[clock microseconds] - $start}]
    return [list $count $elapsed]
}

# -returnCodes 词形 → 可接受码表。
proc ::tcltest::rcodes-normalize {spec} {
    set s [string tolower $spec]
    if {[llength $s] > 1} { return $s }
    switch -- $s {
        ok { return {0 2} }
        error { return {1} }
        return { return {2} }
        break { return {3} }
        continue { return {4} }
        default { return [list $spec] }
    }
}

proc ::tcltest::result-matches {match want got} {
    switch -- $match {
        exact { return [expr {$got eq $want}] }
        glob { return [string match $want $got] }
        regexp { return [regexp -- $want $got] }
    }
    return -code error "unsupported -match \"$match\""
}

# test 主入口（形状 = clock.test 实用集：位置形 name desc body result
# ?constraints?；旗标形 -setup/-cleanup/-body/-result/-match/
# -returnCodes/-constraints。未知旗标 = 记跳过（两引擎同路径）。
proc ::tcltest::test {args} {
    variable numTests
    variable skippedBecause
    variable constraints
    if {[llength $args] < 3} {
        error "wrong # args: should be \"test name desc ?...\""
    }
    set name [lindex $args 0]
    incr numTests(Total)

    set setup {}
    set cleanup {}
    set body {}
    set want {}
    set match exact
    set rcodes {ok}
    set ecwant {}
    set clist {}
    set rest [lrange $args 2 end]
    if {[llength $rest] >= 1 && [string index [lindex $rest 0] 0] eq "-"} {
        set i 0
        set n [llength $rest]
        while {$i < $n} {
            set f [lindex $rest $i]
            if {$i + 1 >= $n} {
                incr numTests(Skipped)
                set skippedBecause(unknown-flag-$f) 1
                return
            }
            switch -- $f {
                -setup { set setup [lindex $rest [incr i]] }
                -cleanup { set cleanup [lindex $rest [incr i]] }
                -body { set body [lindex $rest [incr i]] }
                -result { set want [lindex $rest [incr i]] }
                -match { set match [lindex $rest [incr i]] }
                -returnCodes { set rcodes [lindex $rest [incr i]] }
                -errorCode { set ecwant [lindex $rest [incr i]] }
                -constraints { set clist [lindex $rest [incr i]] }
                default {
                    incr numTests(Skipped)
                    set skippedBecause(unknown-flag-$f) 1
                    return
                }
            }
            incr i
        }
    } else {
        # 位置形两支：{body result} 与旧式 {constraints body result}
        #（tcltest 6 参旧形——clock-5.6 等 detroit 约束面）。
        if {[llength $rest] == 3} {
            set clist [lindex $rest 0]
            set body [lindex $rest 1]
            set want [lindex $rest 2]
        } else {
            set body [lindex $rest 0]
            set want [lindex $rest 1]
            if {[llength $rest] > 2} { set clist [lindex $rest 2] }
        }
    }

    # 约束（支持 !name 取反；未定义 = 0）。
    foreach c $clist {
        set neg [string index $c 0]
        if {$neg eq "!"} {
            set cn [string range $c 1 end]
            set v [expr {[info exists constraints($cn)] ? $constraints($cn) : 0}]
            if {$v} {
                incr numTests(Skipped)
                incr skippedBecause($cn)
                return
            }
        } else {
            set v [expr {[info exists constraints($c)] ? $constraints($c) : 0}]
            if {!$v} {
                incr numTests(Skipped)
                incr skippedBecause($c)
                return
            }
        }
    }

    # setup：错误即记失败（tcltest 同律）。
    if {$setup ne {}} {
        set sc [catch {uplevel 1 $setup} sr]
        if {$sc} {
            incr numTests(Failed)
            puts "FAIL: $name | setup: [string map [list \n { | }] [string range $sr 0 120]]"
            if {$cleanup ne {}} { catch {uplevel 1 $cleanup} }
            return
        }
    }

    set code [catch {uplevel 1 $body} got opts]
    set gec [expr {[dict exists $opts -errorcode] ? [dict get $opts -errorcode] : {}}]
    if {[lrange $gec 0 1] eq {CLOCKGATE SKIP}} {
        incr numTests(Skipped)
        if {$cleanup ne {}} { catch {uplevel 1 $cleanup} }
        return
    }

    set ok 0
    if {[lsearch -exact [::tcltest::rcodes-normalize $rcodes] $code] >= 0} {
        if {$code == 1 && $ecwant ne {} && $gec ne $ecwant} {
            incr numTests(Failed)
            puts "FAIL: $name | ec: $gec | want: $ecwant"
        } elseif {[catch {::tcltest::result-matches $match $want $got} merr]} {
            incr numTests(Failed)
            puts "FAIL: $name | matcher: [string range $merr 0 120]"
        } elseif {$merr} {
            incr numTests(Passed)
        } else {
            incr numTests(Failed)
            puts "FAIL: $name | got: [string map [list \n { | }] [string range $got 0 160]] | want: [string map [list \n { | }] [string range $want 0 160]]"
        }
    } else {
        incr numTests(Failed)
        puts "FAIL: $name | rc=$code got: [string map [list \n { | }] [string range $got 0 160]] | want: [string map [list \n { | }] [string range $want 0 160]]"
    }
    if {$cleanup ne {}} { catch {uplevel 1 $cleanup} }
    return
}

# 平台预定义约束（tcltest 内建族的最小面）。
::tcltest::testConstraint unix [expr {$::tcl_platform(platform) eq "unix"}]
::tcltest::testConstraint win [expr {$::tcl_platform(platform) eq "windows"}]
::tcltest::testConstraint mac [expr {$::tcl_platform(platform) eq "macintosh"}]

# 全局别名（clock.test 见 ::tcltest 在席会跳过自身 import——bare
# `testConstraint`/`test` 调用面由此补齐，同 tcltest 独立加载态）。
namespace import -force ::tcltest::*

# timerate 的全局绑定 = 完整实现的第二份（普通 proc，复盖 import 别
# 名）：rtcl 现状下「import 别名 proc + 花括号脚本字面量实参」会把脚
# 本内联编译进调用方上下文（break 逃出 callee 的 catch——rtcl 缺陷
# 记录，2026-12-09，at4/at6 探针钉形）；wrapper 转发形又破 uplevel 1
# 契约（t2/t3 落错帧）——故全局与 ::tcltest 各挂一份同体实现。
proc timerate {script {ms 1} {overhead 0}} {
    set count 0
    set start [clock microseconds]
    set deadline [expr {$start + $ms * 1000}]
    while {[clock microseconds] < $deadline} {
        set code [catch {uplevel 1 $script} r opts]
        incr count
        if {$code != 0} { break }
    }
    set elapsed [expr {[clock microseconds] - $start}]
    return [list $count $elapsed]
}

# 诊断预载（正式门禁不设 CLOCKGATE_PRELOAD）。
if {[info exists ::env(CLOCKGATE_PRELOAD)] && $::env(CLOCKGATE_PRELOAD)} {
    catch {source [file join [info library] clock.tcl]}
}

# ClearCaches 兜底桩（退役前 rtcl 缺 clock.tcl；退役后桩不触发）。
if {[namespace which -command ::tcl::clock::ClearCaches] eq ""} {
    proc ::tcl::clock::ClearCaches {} {}
}

if {[info exists ::env(CLOCK_TEST_FILE)]} {
    set code [catch {source $::env(CLOCK_TEST_FILE)} sr]
    if {$code} {
        puts "clockgate: source-err [string range $sr 0 200]"
        if {[info exists ::errorInfo]} {
            puts "clockgate: source-ei [string map [list \n { | }] [string range $::errorInfo 0 500]]"
        }
    }
}

variable ::tcltest::numTests
puts "clockgate: Total $::tcltest::numTests(Total) Passed $::tcltest::numTests(Passed) Failed $::tcltest::numTests(Failed) Skipped $::tcltest::numTests(Skipped)"
