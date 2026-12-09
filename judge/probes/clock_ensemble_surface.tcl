# Probe: clock ensemble 分发骨架 + ::tcl::clock::getenv 钩子面（C3）。
#
# 9.1 tclClock.c 钉形（2026-12-09 实测）：
# * clock ensemble 恰 8 成员 {add clicks format microseconds
#   milliseconds monotonic scan seconds}——helper 名（catch/getenv/
#   GetDateFields/ConvertLocalToUTC/GetJulianDay*）不是 ensemble 成员，
#   `clock catch` 等报 unknown or ambiguous（枚举串含 monotonic）。
# * ::tcl::clock::<name> 直调形 = 14 恰集（clockCommands 表 + 读数族），
#   wrong-args 头嵌调用原形（getenv）；format/add/scan 的 usage 头 =
#   C 字面（WrongNumArgs index 0 固定文本，clockval|now 形）。
# * ::tcl::clock::getenv = ClockGetenvObjCmd（tclClock.c:3021）：
#   存在 → 值；缺席 → TCL_OK 空结果（非错误）。读数走脚本可见 $env
#   面（boot 物化遮 RTCL_* 实现旋钮；脚本运行期写入可见——单源律）。
# * clockval 首参 = now|integer（ClockParseFmtScnArgs "now" 字面）；
#   非两者 = `bad seconds "<v>": must be now or integer` + CLOCK
#   badOption。
proc p {tag s} {
    set code [catch {uplevel 1 $s} r opts]
    set ec [expr {$code != 0 && [dict exists $opts -errorcode] ? [dict get $opts -errorcode] : {-}}]
    puts "$tag|$code|[string map [list \n { | }] [string range $r 0 150]]|$ec"
}

# ── ensemble 成员面（恰 8；helper 名拒绝；枚举串含 monotonic）──
p ens-noargs {clock}
p ens-unknown {clock bogus}
p ens-catch {clock catch {expr 1+1}}
p ens-getenv {clock getenv PATH}
p ens-getdf {clock GetDateFields 0 UTC 2361222}
p ens-cvt {clock ConvertLocalToUTC}
p ens-jd {clock GetJulianDayFromEraYearMonthDay}
p ens-s-ambig {clock s}
p ens-cl {expr {[clock cl] > 0}}
p ens-m-ambig {clock m}
p ens-a-add {clock a}
p ens-mono-pfx {expr {[clock mono] > 0}}
p ens-micro-pfx {expr {[clock micro] > 0}}
p ens-millis-pfx {expr {[clock milli] > 0}}

# ── 读数族 arity/usage 字节（头 = C 字面，ec TCL WRONGARGS）──
p ar-seconds {clock seconds x}
p ar-monotonic {clock monotonic x}
p ar-microseconds {clock microseconds x}
p ar-milliseconds {clock milliseconds x}
p ns-ar-seconds {::tcl::clock::seconds x}
p ns-ar-monotonic {::tcl::clock::monotonic x}

# ── usage 字节（clockval|now 形；-validate；ns 直调同 C 字面头）──
p us-add {clock add}
p us-format {clock format}
p us-scan {clock scan}
p ns-us-add {::tcl::clock::add}
p ns-us-format {::tcl::clock::format}
p ns-us-scan {::tcl::clock::scan}
# （ns 直调 scan 自由语法错误的 errorCode 面 = 引擎对齐项，归
# clock_faces_matrix 的 s-free-syntax 形）
p us-clicks-badopt {clock clicks -bogus}
p ns-us-clicks-badopt {::tcl::clock::clicks -bogus}

# ── clockval = now|integer（ClockParseFmtScnArgs now 字面）──
p now-fmt-year {clock format now -gmt 1 -format {%Y}}
p now-fmt-slack {expr {abs([clock format now -format %s] - [clock seconds]) < 5}}
p now-add-slack {expr {abs([clock add now 1 year -gmt 1] - [clock add [clock seconds] 1 year -gmt 1]) < 5}}
p now-scan-slack {expr {abs([clock scan now -gmt 1] - [clock seconds]) < 5}}
p now-fmt-badval {clock format zz -gmt 1}
p now-add-badval {clock add xx 1 seconds -gmt 1}
p now-fmt-nonint {clock format nowx}

# ── ::tcl::clock::getenv 钩子（ClockGetenvObjCmd 对应物）──
p getenv-ok {::tcl::clock::getenv PATH}
p getenv-miss {::tcl::clock::getenv NOPE_XYZ_QQQ}
p getenv-arity {::tcl::clock::getenv}
p getenv-arity2 {::tcl::clock::getenv A B}
p getenv-scriptset {set ::env(TCL_TZ_CLOCKGATE) CET; ::tcl::clock::getenv TCL_TZ_CLOCKGATE}
p getenv-empty-val {set ::env(TZ_CLOCKGATE_EMPTY) {}; ::tcl::clock::getenv TZ_CLOCKGATE_EMPTY}
# RTCL_* boot 物化遮蔽面：boot 期旋钮不可见；脚本运行期写入的 RTCL_*
# 与 oracle 同形可见（写路径不经遮蔽——env_proc_sync 单源）。
p getenv-boot-knob {::tcl::clock::getenv RTCL_NO_BYTECODE}
p getenv-runtime-knob {set ::env(RTCL_CLOCKGATE_FAKE) zz; ::tcl::clock::getenv RTCL_CLOCKGATE_FAKE}
p getenv-ensword-rejected {clock getenv PATH}

# ── helper 名仅 ns 直调形可达（ensemble 已拒，直调形在位）──
# （GetDateFields 的 TZData 阵列存在性面 = clock.tcl 懒加载验收，归
# clock_tz_chain 探针；此处 :F3 行走 helper 的在席表协议面）
p ns-cvt-ok {set d [dict create localseconds 0]; ::tcl::clock::ConvertLocalToUTC $d :F3 0}
p ns-catch-ok {::tcl::clock::catch {expr 1+1}}
