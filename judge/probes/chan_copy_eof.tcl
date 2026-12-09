# sync chan copy terminates at source EOF: the empty final chunk read is
# the loop's exit (oracle TclCopyChannel: read returns 0 bytes at EOF ->
# copy done, returns char count). An empty source copies 0 and returns
# immediately. Regression pin: the 969acd88 merge split the sync loop's
# chunk match into per-source arms and dropped the
# `Ok(c) if c.is_empty() => break` arm -> unbounded spin after EOF
# (per-iteration channel-table hash churn, zero syscalls).
if {![info exists ::errorCode]} {set ::errorCode NONE}
proc t {label script} { set c [catch {uplevel 1 $script} r]; puts "$label|$c|$r|EC=$::errorCode" }
set d /tmp
set h [open $d/rtcl_ce_in0.txt w]; close $h
set h [open $d/rtcl_ce_in3.txt w]; puts -nonewline $h "abc"; close $h
t eof-empty {set f [open $d/rtcl_ce_in0.txt r]; set g [open $d/rtcl_ce_o0.txt w]; set n [chan copy $f $g]; close $f; close $g; set n}
t eof-after-read {set f [open $d/rtcl_ce_in3.txt r]; set g [open $d/rtcl_ce_o1.txt w]; read $f; set n [chan copy $f $g]; close $f; close $g; set n}
t eof-limit-big {set f [open $d/rtcl_ce_in3.txt r]; set g [open $d/rtcl_ce_o2.txt w]; set n [chan copy $f $g -size 100]; close $f; close $g; set n}
t eof-full {set f [open $d/rtcl_ce_in3.txt r]; set g [open $d/rtcl_ce_o3.txt w]; set n [chan copy $f $g]; close $f; close $g; set f [open $d/rtcl_ce_o3.txt r]; set s [read $f]; close $f; list $n $s}
t eof-eofbit {set f [open $d/rtcl_ce_in0.txt r]; set g [open $d/rtcl_ce_o4.txt w]; set n1 [chan copy $f $g]; set n2 [chan copy $f $g]; close $f; close $g; list $n1 $n2}
