# open 管线 exec 失败面（TclCreatePipeline → Tcl_PosixError，
# iocmd-11.4 oracle 钉形 2026-12-13）：`couldn't execute "cmd": <errno
# 小写>` + EC `POSIX ENOENT {no such file or directory}`——无 Rust
# Display 的 "(os error N)" 后缀、无 NONE errorCode。
proc t {label script} {
    if {![info exists ::errorCode]} {set ::errorCode NONE}
    set c [catch {uplevel 1 $script} r]
    puts "$label|$c|$r|$::errorCode"
}
t openpipe {set r [catch {open "| no_such_command_xyzzy" rb} m o]; list $r $m [dict getd $o -errorcode NONE]}
t openpipe-stage2 {set r [catch {open "| cat | no_such_command_xyzzy2" r} m o]; list $r [string range $m 0 60] [dict getd $o -errorcode NONE]}
