# encsys 批钉形 4：ucs-2（大端缺省）/ucs-2le/ucs-2be（oracle 逐字实测
# 2026-12-01）：仅 BMP——>U+FFFF 编码报 unexpected character at index
# N: 'U+HHHHHH' + EC TCL ENCODING ILLEGALSEQUENCE N（index 按字符计）；
# 解码奇尾报首字节；BMP 往返；通道层 BMP 写读。
set emb [encoding convertfrom utf-32le [binary format H* 00f60100]]
puts "bmp=[binary scan [encoding convertto ucs-2 [encoding convertfrom shiftjis [binary format H* 93fa967b]]] H* h; set h]"
puts "bmp-le=[binary scan [encoding convertto ucs-2le [encoding convertfrom shiftjis [binary format H* 93fa967b]]] H* h2; set h2]"
puts "bmp-be=[binary scan [encoding convertto ucs-2be [encoding convertfrom shiftjis [binary format H* 93fa967b]]] H* h3; set h3]"
puts "dec=[encoding convertfrom ucs-2 [binary format H* 8a00]]"
puts "dec-le=[encoding convertfrom ucs-2le [binary format H* 008a]]"
proc p {lbl script} {
    set ::errorCode NONE
    set c [catch {uplevel 1 $script} r]
    puts "$lbl|$c|$r|EC=$::errorCode"
}
p enc-emb {encoding convertto ucs-2 $emb}
p enc-emb-idx {encoding convertto ucs-2be "ab$emb"}
p enc-emb-le {encoding convertto ucs-2le "a$emb"}
p dec-odd {encoding convertfrom ucs-2 [binary format H* 0041e900]}
p dec-lone {encoding convertfrom ucs-2be [binary format H* d83d]}
# 通道层 BMP 面（ucs-2be 写读）。
set f [open /tmp/encsys_u2.txt w]
fconfigure $f -encoding ucs-2be
puts -nonewline $f [encoding convertfrom shiftjis [binary format H* 93fa967b]]
close $f
set f [open /tmp/encsys_u2.txt r]
fconfigure $f -encoding iso8859-1
puts "chan-hex=[binary encode hex [read $f]]"
close $f
