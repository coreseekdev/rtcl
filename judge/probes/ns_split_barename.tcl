# Probe: ensemble 族命名空间内裸名解析律（X 级通用分派缺陷，2026-12-09）。
#
# tclsh 的 Tcl_GetCommandFromToken 尾回退：命名空间内裸名命中该命名
# 空间注册的（内建）命令 = 正常调用——错误头嵌**调用原形**（bare 形
# `wrong # args: should be "length string"`，非限定形）。rtcl 旧状：
# ns-split 转发器从 argv[0]（调用原形）派生 fam/sub，裸名派生失败即
# 误报 invalid command name——全族通用（string/binary/array/info/
# zlib/unicode/clock），非 clock 特例。clock 侧（::tcl::clock 内裸调
# catch/getenv——clock.tcl 服务层的调用形）为该通用律的验收面。
proc p {tag s} {
    set code [catch {uplevel 1 $s} r opts]
    # ec 只在错误态打印（成功态的 ::tcl::clock::catch 保留先期
    # errorCode/errorInfo 是 TclSafeCatchCmd 钩子语义，clock 钩子
    # 探针另钉——本探针主体 = 裸名解析律）。
    set ec [expr {$code != 0 && [dict exists $opts -errorcode]
                  ? [dict get $opts -errorcode] : {-}}]
    puts "$tag|$code|[string map [list \n { | }] $r]|$ec"
}
# string 族
p str-len {namespace eval ::tcl::string {length abc}}
p str-len-wa {namespace eval ::tcl::string {length}}
p str-len-wa-ec {namespace eval ::tcl::string {length}}
p str-tol {namespace eval ::tcl::string {tolower ABC}}
p str-map {namespace eval ::tcl::string {map {a b} ab}}
p str-local-shadow {namespace eval ::tcl::string {proc length {s} {return local-$s}; length abc}}
# binary 族
p bin-dec {namespace eval ::tcl::binary {decode hex 6869}}
p bin-enc {namespace eval ::tcl::binary {encode hex hi}}
# array 族
p arr-exists {namespace eval ::tcl::array {exists nope}}
p arr-names-wa {namespace eval ::tcl::array {names}}
# info / zlib / unicode / mathfunc
p info-procs {namespace eval ::tcl::info {procs}}
p zlib-crc {namespace eval ::tcl::zlib {crc32 hi}}
p un-ord-miss {namespace eval ::tcl::unicode {ord a}}
p mf-abs {namespace eval ::tcl::mathfunc {abs -5}}
# 未注册名 = invalid command name（两引擎同形；钉「不在册即报错」面）
p pref-miss {namespace eval ::tcl::prefix {caninvoke {a b} 0}}
# 全局回退不受命名空间影响
p glob-fallback {namespace eval ::zz {catch {expr 1+1}}}
# 深层嵌套：内层 proc 体里裸名（clock.tcl 服务层 proc 体即此形）
p deep-catch {namespace eval ::tcl::clock {proc probe {} {return [catch {expr 1+1}]}; probe}}
p deep-string {namespace eval ::tcl::string {proc probe {s} {return [length $s]}; probe abcd}}
# clock 侧验收面（::tcl::clock 内裸名；getenv 钩子面由 clock 钩子探针另钉）
p clock-catch {namespace eval ::tcl::clock {catch {expr 1+1}}}
