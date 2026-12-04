# Probe: throw C 内建面（tclCmdMZ.c:4006 Tcl_ThrowObjCmd）——严格二元/
# BADEXCEPTION/列表错误透传/errorCode 值/errorInfo 形 + info procs/body。
if {[catch {throw} m]} {puts "a0: $m"}
if {[catch {throw BAD} m]} {puts "a1: $m"}
if {[catch {throw {BAD X} msg} r o]} {puts "a2: r=$r ec=[dict get $o -errorcode] code=[dict get $o -code] lvl=[dict get $o -level]"}
puts "a2-ei: [string first {while executing} [dict get $o -errorinfo]]"
if {[catch {throw BAD msg extra} m2]} {puts "a3: $m2"}
if {[catch {throw {a b c} msg} r2 o2]} {puts "list-ec: [dict get $o2 -errorcode]"}
if {[catch {throw {} msg} m4]} {puts "empty: $m4 ec=$::errorCode"}
if {[catch {throw {x "y z} msg} m5]} {puts "badlist: $m5"}
puts "procs: [info procs throw]"
puts "body: [catch {info body throw} m6] <$m6>"
puts "ok: [catch {throw NOMINAL check} r3] <$r3>"
