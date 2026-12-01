# encsys 批钉形 5：utf-32/utf-32le/utf-32be（oracle 逐字实测
# 2026-12-01）：四字节单元全域直映（😀 → 00f60100 LE）；NUL 单元合法
# （→ U+0000）；严格面：代理码点/越界码点（>U+10FFFF）/1-3 字节短尾
# 报 unexpected byte sequence + EC TCL ENCODING ILLEGALSEQUENCE N。
proc p {lbl script} {
    set ::errorCode NONE
    set c [catch {uplevel 1 $script} r]
    puts "$lbl|$c|$r|EC=$::errorCode"
}
set emb [encoding convertfrom utf-32le [binary format H* 00f60100]]
puts "le=[binary scan [encoding convertto utf-32le A$emb] H* h; set h]"
puts "def=[binary scan [encoding convertto utf-32 A$emb] H* h2; set h2]"
puts "be=[binary scan [encoding convertto utf-32be A$emb] H* h3; set h3]"
puts "rt=[scan [encoding convertfrom utf-32be [binary format H* 00000041000000e9]] { %c %c} a b]; puts $rt"
p nul {scan [encoding convertfrom utf-32le [binary format H* 00000000]] %c}
p lone-cp {encoding convertfrom utf-32le [binary format H* 00d80000]}
p over-cp {encoding convertfrom utf-32be [binary format H* 11000000]}
p odd-tail {encoding convertfrom utf-32be [binary format H* 000000410000]}
p odd-tail-le {encoding convertfrom utf-32le [binary format H* 41000000e90000]}
p msg {encoding convertfrom utf-32le [binary format H* ffff0000]}
p rt-emb {scan [encoding convertfrom utf-32le [binary format H* 00f60100]] %c}
# 通道层写读（utf-32be BMP 面）。
set f [open /tmp/encsys_u4.txt w]
fconfigure $f -encoding utf-32be
puts -nonewline $f "A"
close $f
set f [open /tmp/encsys_u4.txt r]
fconfigure $f -encoding iso8859-1
puts "chan-hex=[binary encode hex [read $f]]"
close $f
