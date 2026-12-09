# strict/replace/tcl8 输入 profile 律（tclIO.c TclReadChars +
# Tcl_ReadObjCmd -data 位——io-12.10/13.13/13.14/io-bug-73bb42fb-1/
# 75.13/75.7 家族钉形 2026-12-10）。
proc G {d k} { if {[catch {dict get $d $k} v]} {return -} else {return $v} }
proc W {name data} {
    set f [open $name w]
    fconfigure $f -translation binary
    puts -nonewline $f $data
    close $f
}
W /tmp/rtcl_eilseq1.bin "X\xD6[string repeat _ 20]"
W /tmp/rtcl_eilseq2.bin [string repeat a 9]\xC2
W /tmp/rtcl_eilseq3.bin "aa\xC2\xFFbb\xE3\x82zz"
W /tmp/rtcl_eilseq4.bin [string repeat x 7]\r\xE9[string repeat X 24]

# A：非阻塞 + 配额 1——前缀干净返回，下次 EILSEQ（错误码 POSIX）。
set fd [open /tmp/rtcl_eilseq1.bin r]
fconfigure $fd -encoding utf-8 -profile strict -blocking 0 -buffersize 10 -translation lf -eofchar {}
set code [catch {read $fd 1} e d]
puts "A1|$code|<$e>|[G $d -code]|[G $d -errorcode]|tell=[tell $fd]"
set code [catch {read $fd 1} e d]
puts "A2|$code|<[G $d -data]>|[G $d -errorcode]"
close $fd

# B：非阻塞 read-all——短读返回前缀（粘滞位），下次 EILSEQ。
set fd [open /tmp/rtcl_eilseq1.bin r]
fconfigure $fd -encoding utf-8 -profile strict -blocking 0 -buffersize 10 -translation lf -eofchar {}
set code [catch {read $fd} e d]
puts "B1|$code|<$e>|[G $d -errorcode]"
set code [catch {read $fd} e d]
puts "B2|$code|<[G $d -data]>|[G $d -errorcode]"
close $fd

# C：阻塞 read-all + EOF 不完整尾——EILSEQ + -data（阻塞面）。
set f [open /tmp/rtcl_eilseq2.bin r]
fconfigure $f -encoding utf-8 -profile strict -buffersize 10
set code [catch {read $f} e d]
puts "C1|$code|[G $d -code]|[G $d -errorcode]|[G $d -data]"
close $f

# D：replace/tcl8 的判废字节面（逐字节 U+FFFD / cp1252 C1 半区）。
foreach prof {replace tcl8} {
    set f [open /tmp/rtcl_eilseq3.bin r]
    fconfigure $f -encoding utf-8 -profile $prof
    set code [catch {read $f} e d]
    set out {}
    foreach ch [split $e ""] { lappend out [format %04X [scan $ch %c]] }
    puts "D-$prof|$code|$out"
    close $f
}

# E：strict 中段判废——阻塞 read-all 即报错且 -data = 已转前缀。
set f [open /tmp/rtcl_eilseq3.bin r]
fconfigure $f -encoding utf-8 -profile strict
set code [catch {read $f} e d]
puts "E1|$code|[G $d -errorcode]|[G $d -data]"
close $f

# F：crlf 翻译下 \r 后跟判废字节（io-13.13 形）——错误带 -data。
set fd [open /tmp/rtcl_eilseq4.bin r]
fconfigure $fd -encoding utf-8 -buffersize 9 -translation crlf
set code [catch {read $fd 8} e d]
puts "F1|[G $d -data]|[G $d -code]|[G $d -errorcode]"
close $fd
