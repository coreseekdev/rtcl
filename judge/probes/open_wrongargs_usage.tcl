# open wrong-args usage 面（Tcl_OpenObjCmd → Tcl_WrongNumArgs，
# iocmd-13.1/13.2 oracle 钉形 2026-12-13）：消息 = `should be "<调用名>
# fileName ?access? ?permissions?"`——命令词是**实际调用名**（rename
# 后逐字跟随），usage 不重复命令词；EC TCL WRONGARGS。
proc t {label script} {
    if {![info exists ::errorCode]} {set ::errorCode NONE}
    set c [catch {uplevel 1 $script} r]
    puts "$label|$c|$r|$::errorCode"
}
t open0 {set r [catch {open} m o]; list $r $m [dict getd $o -errorcode NONE]}
t open4 {set r [catch {open a b c d} m o]; list $r $m [dict getd $o -errorcode NONE]}
t open5 {set r [catch {open a b c d e} m o]; list $r $m [dict getd $o -errorcode NONE]}
t open-ren {rename open op; set r [catch {op} m o]; rename op open; list $r $m [dict getd $o -errorcode NONE]}
t open-ens {set r [catch {chan openx} m o]; list $r $m [dict getd $o -errorcode NONE]}
