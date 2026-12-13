# g2_chan_surrogate_write — 通道写孤立代理判废面（tclIO.c/tclEncoding.c
# strict 写阶段机 2026-12-14 oracle 逐字节钉形）。
#
# oracle 律：孤立代理（`format %c 0xD800` 等桥字符）在**除 cesu-8 外全部
# 编码面**按 -profile 出字：
#   strict（默认）= 可编码前缀照常写、判废字符处 EILSEQ
#   （`error writing "<chan>": invalid or incomplete multibyte or wide`
#    ` character`，-errorcode POSIX EILSEQ；写后文件只含前缀）；
#   tcl8 = 原半形按面出码（utf-8 → eda080、utf-16 → d800 单元、
#          utf-32 → 0000d800 四字节、ucs-2 → d800 单元、字节/表编码 → ?）；
#   replace = utf-8 → efbfbd、utf-16 → fffd 单元、utf-32 → 0000fffd、
#          ucs-2 → d800 半形（非 fffd！）、字节/表编码 → ?。
# cesu-8 全 profile 放行（eda080）——oracle encoding-15.19/20 钉形同源。
# 成对半形（D83D+DE00 两个独立字符）同律逐字符出字，不成对合成（utf-16
# tcl8 = 3dd800de、utf-8 tcl8 = eda0bd edb880、replace 各出一份 fffd）。
# 真实星形字符（𝆺 𝄞 U+1F600）不受影响：utf-8 f09f9880、utf-16 3dd800de、
# ucs-2 fffd。
proc t {label script} { set c [catch {uplevel 1 $script} r]; puts "$label|$c|[string map [list \n |] $r]" }
proc hexp {path} {
    set f [open $path rb]; set b [read $f]; close $f
    return [binary encode hex $b]
}
proc wcase {label enc prof script} {
    set path /tmp/g2csw.bin
    file delete -force $path
    set f [open $path w+]
    set cf [catch {fconfigure $f -translation binary -encoding $enc -profile $prof} cm]
    if {$cf} {
        puts "$label|CFGERR|[string map [list \n |] $cm]"
        close $f
        file delete -force $path
        return
    }
    set code [catch $script r opts]
    flush $f
    close $f
    set hx ""
    catch {set hx [hexp $path]}
    set ec [expr {[dict exists $opts -errorcode] ? [string map [list \n |] [dict get $opts -errorcode]] : ""}]
    puts "$label|$code|[string map [list \n |] $r]|ec=$ec|hex=$hx"
    file delete -force $path
}
# ── strict（默认 profile）：判废位矩阵 ──
foreach enc {utf-8 utf-16 utf-16le utf-16be ucs-2 ucs-2be ucs-2le utf-32 utf-32le utf-32be cesu-8 iso8859-1 ascii big5} {
    wcase strict_$enc $enc strict {
        puts -nonewline $f A
        puts -nonewline $f [format %c 0xD800]
        puts -nonewline $f B
    }
}
wcase strict_binary binary strict {puts -nonewline $f [format %c 0xD800]}
# ── tcl8 / replace profile：逐面出码字节形 ──
foreach enc {utf-8 utf-16 utf-16le utf-16be ucs-2 ucs-2be ucs-2le utf-32 utf-32le utf-32be iso8859-1 ascii big5} {
    foreach prof {tcl8 replace} {
        wcase ${prof}_$enc $enc $prof {puts -nonewline $f [format %c 0xD800]}
    }
}
wcase tcl8_cesu8 cesu-8 tcl8 {puts -nonewline $f [format %c 0xD800]}
wcase replace_cesu8 cesu-8 replace {puts -nonewline $f [format %c 0xD800]}
# ── 成对半形 / 真实星形 ──
foreach prof {strict tcl8 replace} {
    wcase pair_${prof}_utf8 utf-8 $prof {puts -nonewline $f [format %c 0xD83D][format %c 0xDE00]}
    wcase pair_${prof}_utf16 utf-16 $prof {puts -nonewline $f [format %c 0xD83D][format %c 0xDE00]}
    wcase astral_${prof}_utf8 utf-8 $prof {puts -nonewline $f [format %c 0x1F600]}
}
# ── chan put 族 + stdout 面（stderr 面不同跑环境，不钉）──
wcase chancode_put utf-8 strict {chan puts -nonewline $f [format %c 0xD800]}
wcase putnl utf-8 strict {puts $f [format %c 0xD800]}
t stdout_face {set c [catch {puts -nonewline [format %c 0xD800]} r]; puts "stdout_face|$c|[string map [list \n |] $r]"}
puts SURROGATE_DONE
