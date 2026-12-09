# crash-probe: e2 alias target freed mid-invocation (string_arena panic)
#
# An alias invocation ran its words in a target interpreter held only as a
# raw pointer, and the words deleted that very target mid-call
# (interp.test 16.3/16.4 "testing deletion order": the chain
# `ddd kill → xxx kill → kill {}` runs `interp delete xxx` while xxx is
# the alias target).  Control returned into the (now freed) target's
# frames, which then read `target.syms` — use after free: garbage arena
# spans → `StringArena::get` panicked at string_arena.rs:174
# ("range start index ... out of range" / "StringArena contains valid
# UTF-8"), ~50% of interp.test runs aborted at interp-16.3.
#
# Oracle keeps an alias's target preserved for the duration of the
# invocation (Tcl_Preserve/Tcl_Release, tclInterp.c): the deletion
# completes (aliases into it drop, `interp exists` → 0) but the in-flight
# invocation finishes safely on the kept-alive interp — `ddd eval kill`
# delivers the kill proc's result ("").
#
# rtcl fix: same preserve semantics — the target Box moves to a graveyard
# while an alias invocation holds it and drops at the last release.
#
# The soak after `interp delete xxx` reuses the freed Box's heap so the
# pre-fix read reliably hit corrupted memory (hang/abort) instead of
# silently reading intact freed bytes.
source [file join [file dirname [info script]] _chk.tcl]

proc kill {} {
    interp delete xxx
    # soak the freed target region: many mid-size allocations carve the
    # coalesced free chunk deterministically (single-threaded malloc)
    for {set i 0} {$i < 400} {incr i} {
        lappend soak [string repeat [string range "hook$i-" 0 7] 2048]
    }
}

# ── interp-16.3 shape: target deleted mid-alias-chain ──────────────────
catch {interp delete xxx}
chk create-xxx [catch {interp create xxx}] 0
chk create-ddd [catch {interp create ddd}] 0
chk alias-xxx [catch {xxx alias kill kill}] 0
chk alias-ddd [catch {interp alias ddd kill xxx kill}] 0
chk eval [catch {set x [ddd eval kill]} msg] 0
chk eval-val $msg ""
chk x-empty $x ""
chk xxx-gone [interp exists xxx] 0
chk delete-ddd [catch {interp delete ddd}] 0

# ── interp-16.4 shape: sibling-family target deleted mid-alias ─────────
catch {interp delete xxx}
chk create-xxx2 [catch {interp create xxx}] 0
chk create-yyy2 [catch {interp create {xxx yyy}}] 0
chk create-ddd2 [catch {interp create ddd}] 0
chk alias-ddd2 [catch {interp alias ddd kill {xxx yyy} kill}] 0
# standalone, `kill` does not exist in {xxx yyy} — oracle errors the same
# way (the suite's "" expectation relies on its own file-scope procs);
# the pin here is that the mid-family shape does not corrupt anything.
chk eval2 [catch {set x2 [ddd eval kill]} msg2] 1
chk eval2-msg $msg2 {invalid command name "kill"}
chk delete-ddd2 [catch {interp delete ddd}] 0

# ── wrong-args rename still reads the pre-deletion proc table ──────────
# 9.1 rewrites a proc target's wrong-args message to the alias word; the
# rename decision reads the target's proc table AFTER the invocation —
# the preserved (deleted-here) interp's table, not freed memory.
catch {interp delete xxx}
chk create-xxx3 [catch {interp create xxx}] 0
chk def-proc [catch {xxx eval {proc wrongargs {a b} {return ok}}}] 0
chk create-ddd3 [catch {interp create ddd}] 0
chk alias-k2 [catch {interp alias ddd k2 xxx wrongargs}] 0
chk k2 [catch {ddd eval k2} m2] 1
chk k2-msg $m2 {wrong # args: should be "k2 a b"}
chk delete-ddd3 [catch {interp delete ddd}] 0
chk delete-xxx3 [catch {interp delete xxx}] 0
