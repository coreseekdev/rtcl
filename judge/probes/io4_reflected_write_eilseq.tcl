# io4 反射通道写孤立代理判废面（tclIORChan.c ReflectOutput → 编码层单源
# 2026-12-14 oracle 逐字节钉形；任务书 IO2-T1）。
#
# oracle 律：反射通道 puts 走与普通通道**同一**编码判废单源
# （tclEncoding.c strict 写阶段机）——孤立代理桥字符在 strict profile 的
# translation binary / iso8859-1 / ascii / utf-8 面一律 EILSEQ：
#   错误形  error writing "<handle>": invalid or incomplete multibyte or
#           wide character
#   -errorcode  POSIX EILSEQ {invalid or incomplete multibyte or wide character}
#   已编码前缀留存（写后回读面）；失败 puts 不补换行。
# tcl8/replace profile 按出字表出码后交给 handler（write 方法收 ByteArray，
# `[string length $d]` = 字节数）：iso8859-1/ascii 面 '?'（3f）、
# utf-8 tcl8 = 桥半形 eda080、utf-8 replace = efbfbd。
# -translation crlf 面：EOL 翻译整发（78790d0a）+ 判废字符即断（78）。
# 回归面：handler 返回字符数（= 字节数）与 Rust UTF-8 字节数不同源——
# 部分写 drain 曾越字符界 panic（is_char_boundary），由本探针字节形钉住。
namespace eval refl {}
proc refl::handler {cmd ch args} {
    switch -- $cmd {
        initialize {return [list initialize finalize watch read write]}
        finalize {}
        watch {}
        read {return ""}
        write {lappend ::seen [binary encode hex [lindex $args 0]]; return [string length [lindex $args 0]]}
    }
}
proc wcase {label spec script} {
    global seen
    set seen {}
    set ch [chan create {read write} [list refl::handler]]
    chan configure $ch {*}$spec
    set code [catch $script r opts]
    chan close $ch
    set ec [expr {[dict exists $opts -errorcode] ? [dict get $opts -errorcode] : ""}]
    puts "$label|$code|[string map [list \n |] $r]|ec=$ec|seen=[join $seen ,]"
}
wcase strict_prefix_bin {-translation binary} {
    puts -nonewline $ch "AB[format %c 0xD800]CD"
}
wcase strict_prefix_iso {-encoding iso8859-1} {
    puts -nonewline $ch "AB[format %c 0xD800]CD"
}
wcase strict_prefix_ascii {-encoding ascii} {
    puts -nonewline $ch "AB[format %c 0xD800]CD"
}
wcase strict_prefix_utf8 {-encoding utf-8} {
    puts -nonewline $ch "AB[format %c 0xD800]CD"
}
wcase tcl8_iso {-encoding iso8859-1 -profile tcl8} {
    puts -nonewline $ch "AB[format %c 0xD800]CD"
}
wcase replace_iso {-encoding iso8859-1 -profile replace} {
    puts -nonewline $ch "AB[format %c 0xD800]CD"
}
wcase tcl8_ascii {-encoding ascii -profile tcl8} {
    puts -nonewline $ch "AB[format %c 0xD800]CD"
}
wcase tcl8_utf8 {-encoding utf-8 -profile tcl8} {
    puts -nonewline $ch "AB[format %c 0xD800]CD"
}
wcase replace_utf8 {-encoding utf-8 -profile replace} {
    puts -nonewline $ch "AB[format %c 0xD800]CD"
}
wcase eol_crlf_bin {-translation crlf} {
    puts -nonewline $ch "x[format %c 0xD800]"
}
wcase eol_crlf_ok {-translation crlf} {
    puts -nonewline $ch "xy\n"
}
