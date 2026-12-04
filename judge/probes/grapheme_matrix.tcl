# Probe: ::tcl::unsupported::grapheme 八子命令（utf8proc 分割移植）——
# 组合符簇/emoji ZWJ/RI 旗/Hangul/CRLF/双向迭代/end 相对/越界/arity。
set s "aX\u0301b"
puts "len=[::tcl::unsupported::grapheme length $s]"
puts "i0=<[::tcl::unsupported::grapheme index $s 0]> i1=<[::tcl::unsupported::grapheme index $s 1]> i5=<[::tcl::unsupported::grapheme index $s 5]> iend=<[::tcl::unsupported::grapheme index $s end]>"
puts "off: [::tcl::unsupported::grapheme offset $s 1] [::tcl::unsupported::grapheme offset $s 9]"
puts "rng=<[::tcl::unsupported::grapheme range $s 1 end]> rng2=<[::tcl::unsupported::grapheme range $s 2 1]>"
puts "rev=<[::tcl::unsupported::grapheme reverse $s]>"
puts "split=[::tcl::unsupported::grapheme split $s]"
set iv 0
set out {}
while 1 {
    set g [::tcl::unsupported::grapheme next $s iv]
    if {$g eq ""} break
    lappend out $g
}
puts "next-iter=$out iv=$iv"
set iv2 end
set out2 {}
while 1 {
    set g [::tcl::unsupported::grapheme prev $s iv2]
    if {$g eq ""} break
    lappend out2 $g
}
puts "prev-iter=$out2 iv2=$iv2"
set e "a😀b\u200d😀c"
puts "emoji=[::tcl::unsupported::grapheme split $e]"
set ri "\U0001F1E6\U0001F1E7\U0001F1E8"
puts "ri=[::tcl::unsupported::grapheme split $ri]"
puts "hangul=[::tcl::unsupported::grapheme split \uAC00\u1161]"
puts "crlf=[::tcl::unsupported::grapheme split a\r\nb]"
puts "bad: [catch {::tcl::unsupported::grapheme nosuch} m] <$m>"
puts "arity: [catch {::tcl::unsupported::grapheme index} m2] <$m2>"
