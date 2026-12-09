# EOF 位面（io-31.5/31.6/31.8/31.9/49.2-49.5 oracle 钉形 2026-12-10）：
# gets 消费到 EOF = eof 1；read 配额恰触底 = eof 0、下次读触底 = 1；
# tell 不清 EOF 位。
set f [open /tmp/rtcl_eof1.bin w]
fconfigure $f -translation lf
puts $f hello\nthere\nand\nhere
close $f
set f [open /tmp/rtcl_eof1.bin r]
fconfigure $f -translation cr
set l ""
lappend l [string length [gets $f]]
lappend l [tell $f]
lappend l [eof $f]
lappend l [gets $f]
lappend l [eof $f]
close $f
puts "G|$l"
set f [open /tmp/rtcl_eof1.bin r]
fconfigure $f -translation crlf
set r [read $f 21]
lappend res [string length $r] [eof $f]
set r2 [read $f 5]
lappend res [string length $r2] [eof $f]
close $f
puts "R|$res"
