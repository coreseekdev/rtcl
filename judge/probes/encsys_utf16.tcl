# encsys 批钉形 3：utf-16/utf-16le/utf-16be/unicode 四名（oracle 逐字
# 实测 2026-12-01）：无 BOM、代理对（😀 → 3dd800de LE / d83dde00 BE
# 位形）、unicode == utf-16le；BOM 字节按普通单元（fffb → U+FBFF）；
# 严格面：孤高代理/孤低代理/奇尾报 unexpected byte sequence + EC
# TCL ENCODING ILLEGALSEQUENCE N；通道层写读往返（utf-16le 面）。
set emb [encoding convertfrom utf-32le [binary format H* 00f60100]]
puts "emb=[scan $emb %c]"
# 编码面。
puts "u16le=[binary scan [encoding convertto utf-16le A$emb] H* h; set h]"
puts "u16=[binary scan [encoding convertto utf-16 A$emb] H* h2; set h2]"
puts "u16be=[binary scan [encoding convertto utf-16be A$emb] H* h3; set h3]"
puts "uni=[binary scan [encoding convertto unicode A$emb] H* h4; set h4]"
# 解码面：往返 + 对合成 + BOM 字节普通单元。
puts "rt=[encoding convertfrom utf-16le [binary format H* 4100e900008a3dd800de]]"
puts "rt-len=[string length [encoding convertfrom utf-16le [binary format H* 4100e900008a3dd800de]]]"
puts "rtbe=[string length [encoding convertfrom utf-16be [binary format H* 004100e98a00d83dde00]]]"
puts "bom=[scan [string index [encoding convertfrom utf-16le [binary format H* fffb4100]] 0] %c]"
# 严格错误面（oracle 逐字）。
proc p {lbl script} {
    set ::errorCode NONE
    set c [catch {uplevel 1 $script} r]
    puts "$lbl|$c|$r|EC=$::errorCode"
}
p lone-hi {encoding convertfrom utf-16le [binary format H* 3dd80041]}
p lone-be {encoding convertfrom utf-16be [binary format H* d83d0041]}
p lone-lo {encoding convertfrom utf-16le [binary format H* 00de4100]}
p odd {encoding convertfrom utf-16le [binary format H* 4100e9]}
p pair-bad {encoding convertfrom utf-16le [binary format H* 3dd8ded8]}
p msg {encoding convertfrom utf-16be [binary format H* 0041d83d]}
# 通道写面：utf-16le 单元直写（无 BOM）。
set f [open /tmp/encsys_u16.txt w]
fconfigure $f -encoding utf-16le
puts -nonewline $f "A$emb"
close $f
set f [open /tmp/encsys_u16.txt r]
fconfigure $f -encoding iso8859-1
puts "chan-hex=[binary encode hex [read $f]]"
close $f
