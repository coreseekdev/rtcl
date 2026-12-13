# chan event / fileevent 校验序（Tcl_FileEventObjCmd，chan-io-41.5
# oracle 钉形 2026-12-13）：事件名 Tcl_GetIndexFromObj 唯一前缀解析
# **先于**通道查证（`chan event gorp who-knows` = bad event name 而
# 非 can not find channel；"" = ambiguous）；不可读/写的通道注册报
# `channel is not readable|writable`（EC NONE）；查询形返回现脚本。
proc mask {s} {
    regsub -all {file[0-9]+} $s FILE m
    return $m
}
proc t {label script} {
    if {![info exists ::errorCode]} {set ::errorCode NONE}
    set c [catch {uplevel 1 $script} r]
    puts "$label|$c|[mask $r]|[mask $::errorCode]"
}
t ce-gw {set r [catch {chan event gorp who-knows} m o]; list $r $m [dict getd $o -errorcode NONE]}
t fe-gw {set r [catch {fileevent gorp who-knows} m o]; list $r $m [dict getd $o -errorcode NONE]}
t ce-gr {set r [catch {chan event gorp r} m o]; list $r $m [dict getd $o -errorcode NONE]}
t ce-gempty {set r [catch {chan event gorp ""} m o]; list $r $m [dict getd $o -errorcode NONE]}
t ce-greadable {set r [catch {chan event gorp readable} m o]; list $r $m [dict getd $o -errorcode NONE]}
set fn /tmp/rtcl_ce_probe.txt
file delete $fn
set f [open $fn w]
t ce-wquery {set r [catch {chan event $f readable} m o]; list $r $m [dict getd $o -errorcode NONE]}
t ce-wscript {set r [catch {chan event $f readable {}} m o]; list $r $m [dict getd $o -errorcode NONE]}
t fe-wscript {set r [catch {fileevent $f readable {}} m o]; list $r $m [dict getd $o -errorcode NONE]}
t ce-wset {set r [catch {chan event $f readable s1} m o]; list $r $m [dict getd $o -errorcode NONE]}
t ce-wquery-ok {chan event $f writable}
t ce-wprefix {set r [catch {chan event $f w} m o]; list $r $m [dict getd $o -errorcode NONE]}
close $f
t ce-wa {set r [catch {chan event} m o]; list $r $m [dict getd $o -errorcode NONE]}
t fe-wa {set r [catch {fileevent} m o]; list $r $m [dict getd $o -errorcode NONE]}
file delete $fn
