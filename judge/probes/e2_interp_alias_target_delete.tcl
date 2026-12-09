# e2: alias target deleted mid-invocation — oracle deletion-order contract
#
# interp.test 16.3/16.4 torture: an alias chain whose words delete the
# words' own target while the invocation is in flight
# (`ddd kill → xxx kill → kill {} → interp delete xxx`).
# Oracle (tclInterp.c Tcl_Preserve/Tcl_Release): the deletion completes —
# aliases into the dead interp drop, `interp exists` → 0 — and the
# in-flight invocation still delivers its result.  rtcl used to free the
# target's Box mid-call (use after free → string_arena.rs:174 panic at
# ~50% of interp.test runs); the fix moves a held Box into a preserve
# graveyard until the invocation's last release.
#
# Byte-pinned against tclsh9.1 (judge/probes 口径)。
proc show {label script} {
    set rc [catch {uplevel 1 $script} r o]
    set ec ""
    if {[dict exists $o -errorcode]} {
        set ec [dict get $o -errorcode]
    }
    puts "$label|$rc|$r|$ec"
}

proc kill {} {interp delete xxx}

# 16.3 shape: result delivered across a mid-call target deletion
show del0 {interp delete xxx}
show mkx {interp create xxx}
show mkd {interp create ddd}
show alx {xxx alias kill kill}
show ald {interp alias ddd kill xxx kill}
show eval {set x [ddd eval kill]}
show x {}
show exists-xxx {interp exists xxx}
show exists-ddd {interp exists ddd}
show ddd-aliases {interp alias ddd}
show deld {interp delete ddd}

# the alias into the dead target is gone: re-eval errors
show mkd2 {interp create ddd}
show eval-again {ddd eval kill}
show deld2 {interp delete ddd}

# wrong-args rename reads the pre-deletion proc table of the target
show del1 {interp delete xxx}
show mkx2 {interp create xxx}
show def {xxx eval {proc wrongargs {a b} {return ok}}}
show mkd3 {interp create ddd}
show alk {interp alias ddd k2 xxx wrongargs}
show k2 {ddd eval k2}
show deld3 {interp delete ddd}
show delx2 {interp delete xxx}

# deleting the target while it runs its own alias words (16.5 shape):
# the deletion is observed, the in-flight eval unwinds safely
show del2 {interp delete xxx}
show mkx3 {interp create xxx}
show alx3 {xxx alias exit kill xxx}
show eval3 {xxx eval kill}
show exists3 {interp exists xxx}
show delx3 {interp delete xxx}
