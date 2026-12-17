set log {}
proc cleanup {} {
    global log
    defer {global log; lappend log "deferred1"}
    defer {global log; lappend log "deferred2"}
    lappend log "body"
}
cleanup
set log
