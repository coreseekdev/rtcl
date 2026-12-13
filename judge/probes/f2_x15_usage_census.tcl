# f2/X15: usage 头普查轮 — 全命令 wrong-args usage 与 oracle 逐字节钉形
#
# 普查方法：对名册命令逐一以空参/哑参触发 wrong-args，抓
# `wrong # args: should be ...` 头对拍（oracle 源码侧依据：
# tclPkg.c:1090 option、tclCmdMZ.c:1182 source、tclCmdMZ.c:4243
# timerate、tclEvent.c vwait 选项面、tclDictObj.c:2378/3662
# dictVarName/script、tclCmdAH.c FileAttr*/Path* 各 arity）。
# 非 usage 面的环境差（encoding dirs/names、info hostname、
# namespace children、pid/clock 时变项）不进本探针。
proc t {label script} {
    set code [catch {uplevel 1 $script} r]
    puts "$label|$code|$r"
}

# glob：零 pattern 合法（tclFileName.c Tcl_GlobObjCmd——objc 选项循环
# 后 i 直接 goto 跳过 pattern 循环，无 pattern = 空结果）
t glob-zero {glob}
t glob-one {glob *.nosuch}
t glob-badopt {catch {glob -gorp} m; set m}
t glob-tails-nopath {catch {glob -tails x} m; set m}

# load/unload usage：?prefix?（tclLoad.c）
t load-zero {catch {load} m; set m}
t unload-zero {catch {unload} m; set m}

# package：option ?arg ...?（tclPkg.c:1090）
t pkg-zero {catch {package} m; set m}

# source：?-encoding encoding? fileName（tclCmdMZ.c:1182）+ 选项面
# （objc==4 → -encoding only；objc==3 → -nopkg only）
t src-zero {catch {source} m; set m}
t src-4 {catch {source a b c} m; set m}
t src-badenc-opt {catch {source -encoding utf-8} m; set m}
t src-badnopkg {catch {source -bogus x} m; set m}
t src-badfirst {catch {source a b} m; set m}
t src-bad4 {catch {source a b c d} m; set m}

# timerate：?-direct? ?-calibrate? ?-overhead double? command
# ?time ?max-count??（tclCmdMZ.c:4243）
t tmr-zero {catch {timerate} m; set m}
t tmr-badopt {catch {timerate -bogus {set x 1}} m; set m}
t tmr-overhead-hungry {catch {timerate -overhead} m; set m}
t tmr-4args {catch {timerate {set x 1} 10 5 6} m; set m}

# pwd：Tcl_PwdObjCmd 空 usage 词（wrong # args: should be "pwd"）
t pwd-extra {catch {pwd x} m; set m}

# vwait：多变量 legacy 形（tclEvent.c objc==2 才 legacy；objc>2 走
# 选项解析、非 - 词 break → 多变量 trace）
t vwait-multi {after 10 {set v1 1; set v2 2}; vwait v1 v2; list $v1 $v2}
t vwait-zero {vwait}

# dict：incr/with 词形（tclDictObj.c:2378 dictVarName / 3662 script）
t dict-incr {catch {dict incr} m; set m}
t dict-with {catch {dict with} m; set m}

# file 族：FileAttr*/Path* 各子命令 arity 与 usage 词（tclCmdAH.c）
foreach sub {dirname executable exists extension isdirectory isfile
             nativename normalize owned pathtype readlink rootname size
             split system tail type writable} {
    set code [catch {file $sub} m]
    puts "file-$sub|$code|$m"
}
t file-join {catch {file join} m; set m}
t file-lstat {catch {file lstat} m; set m}
t file-stat {catch {file stat} m; set m}
t file-atime {catch {file atime} m; set m}
t file-stat-3 {catch {file stat a b c} m; set m}
# file link 坏 target 词与读不存在链接（TclFileLinkCmd——报 linkname 实词）
t file-link-bad {file delete -force /tmp/rtcl_f2_lk; file mkdir /tmp/rtcl_f2_lk; catch {file link /tmp/rtcl_f2_lk @@nonesuch@@} m; file delete -force /tmp/rtcl_f2_lk; set m}
t file-link-read-missing {catch {file link @@nonesuch@@} m; set m}

# info hostname：带参报错（tclCmdAH.c Tcl_HostnameCmd ==2）
t hostname-extra {catch {info hostname @@nonesuch@@} m; set m}

# encoding：user/profiles 子命令面（9.1 encoding 名册）+ 带参 arity
t enc-user {encoding user}
t enc-user-extra {catch {encoding user @@nonesuch@@} m; set m}
t enc-profiles {encoding profiles}
t enc-profiles-extra {catch {encoding profiles @@nonesuch@@} m; set m}
t enc-names-extra {catch {encoding names @@nonesuch@@} m; set m}

# argv0 / fq / rename / alias（Tcl_WrongNumArgs + AliasNRCmd 单源）
t fq-split {catch {::split} m; set m}
t fq-exec {catch {::exec} m; set m}
t fq-if {catch {::if} m; set m}
t fq-read {catch {::read} m; set m}
t fq-binary {catch {::binary} m; set m}
t yield-extra {catch {yield a b} m; set m}
t unload-extra {catch {unload a b c d} m; set m}
interp alias {} x15_a_split {} split
t alias-split0 {catch {x15_a_split} m; set m}
interp alias {} x15_a_split1 {} split x
t alias-split1 {catch {x15_a_split1 y z} m; set m}
interp alias {} x15_a_sl {} string length
t alias-ens-sub {catch {x15_a_sl} m; set m}
interp alias {} x15_a_dict {} dict incr
t alias-dict-sub {catch {x15_a_dict} m; set m}
interp alias {} x15_a_eval {} eval
t alias-eval-inner {catch {x15_a_eval {split}} m; set m}
rename ::split ::x15_mysplit
t ren-split {catch {::x15_mysplit} m; set m}
t ren-split-bare {catch {x15_mysplit} m; set m}
rename ::x15_mysplit ::split

# split 转发器头（::tcl::<fam>::<sub> 无双子命令重复词）
foreach sc {
    ::tcl::array::anymore ::tcl::array::default ::tcl::array::donesearch
    ::tcl::array::for ::tcl::array::nextelement ::tcl::chan::postevent
    ::tcl::dict::getdef ::tcl::dict::getwithdefault
    ::tcl::file::readable ::tcl::info::cmdtype ::tcl::info::constant
} {
    set c [catch [list $sc] m]
    puts "sp0-$sc|$c|$m"
}
foreach sc {
    ::tcl::array::default ::tcl::encoding::user ::tcl::file::atime
    ::tcl::file::readable ::tcl::file::separator ::tcl::info::consts
    ::tcl::info::tclversion
} {
    set c [catch [list $sc a b c d e] m]
    puts "sp5-$sc|$c|$m"
}

