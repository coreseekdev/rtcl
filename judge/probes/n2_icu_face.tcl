# N2/icu 钉形：::tcl::unsupported::icu 全 C 侧面（icu.test 58 用例的
# 脚本形——oracle tclIcu.c dlopen 本机 ICU，rtcl 对应物 icu_ffi.rs 同
# 机制装载；Tcl 侧 tclToIcu/icuToTcl 归 icu.tcl stdlib）。逐字节钉
# oracle 2026-12-14。stderr（icu.tcl LogError 环节）两侧同捕。
set out {}
proc in {needle hay} {expr {[lsearch -exact $hay $needle] >= 0}}

set code [catch {::tcl::unsupported::icu} r]
lappend out "bare:$code|$r"
set encoders [::tcl::unsupported::icu detect]
lappend out "detect0:[in UTF-8 $encoders]|[in ISO-8859-1 $encoders]"
# detect-1：iso-8859-1 字节内容 → ISO-8859-1
set fh [file join [pwd] judge probes n2_icu_face.tcl]
set f [open $fh rb]
set data [read $f]
close $f
lappend out "detect1:[catch {::tcl::unsupported::icu detect $data} r]; $r"
lappend out "detect2:[catch {::tcl::unsupported::icu detect $data -all} r]; [in UTF-8 $r]|[in ISO-8859-1 $r]"
lappend out "detect3:[catch {icu detect gorp gorp gorp} r]; $r"

# tclToIcu / icuToTcl（icu.tcl Tcl 侧面 + aliases C 侧面）
lappend out "t2i0:[lmap enc {utf-8 tis-620 shiftjis} {::tcl::unsupported::icu tclToIcu $enc}]"
lappend out "t2i1:[::tcl::unsupported::icu tclToIcu dummy]"
lappend out "t2i2:[catch {::tcl::unsupported::icu tclToIcu gorp gorp} r]; $r"
lappend out "i2t0:[lmap enc {UTF-8 TIS-620 ibm-943_P15A-2003} {::tcl::unsupported::icu icuToTcl $enc}]"
lappend out "i2t1:[::tcl::unsupported::icu icuToTcl dummy]"
lappend out "i2t2:[catch {::tcl::unsupported::icu icuToTcl gorp gorp} r]; $r"
# convertfrom 错误面
set icu ::tcl::unsupported::icu
lappend out "cfe0:[catch {$icu convertfrom} r]; $r"
lappend out "cfe1:[catch {$icu convertfrom ASCII} r]; $r"
lappend out "cfe2:[catch {$icu convertfrom -profile strict ASCII} r]; $r"
lappend out "cfe3:[catch {$icu convertfrom -failindex failindex ASCII abc} r]; $r"
lappend out "cfe4:[catch {$icu convertfrom -profile strict extra ASCII abc} r]; $r"
lappend out "cfe5:[catch {$icu convertfrom -profile tcl8 ASCII abc} r]; $r"
lappend out "cfe6:[catch {$icu convertfrom nosuchencoding abc} r]; [lindex [split $r :] 0]"
# convertfrom 成功/替换面
lappend out "cf0:[catch {$icu convertfrom UTF-8 \xf0\x9f\x98\x80} r]; [format %x [scan $r %c]]"
lappend out "cf1:[catch {$icu convertfrom -profile strict UTF-8 \xf0\x9f\x98\x80} r]; [format %x [scan $r %c]]"
lappend out "cf2:[catch {$icu convertfrom -profile replace UTF-8 \xf0\x9f\x98\x80} r]; [format %x [scan $r %c]]"
lappend out "cf3:[catch {$icu convertfrom UTF-8 \xC0\x80} r]; $r"
lappend out "cf4:[catch {$icu convertfrom -profile strict UTF-8 \xC0\x80} r]; $r"
lappend out "cf5:[catch {$icu convertfrom -profile replace UTF-8 \xC0\x80} r]; [string length $r]|[join [lmap c [split $r {}] {format %x [scan $c %c]}] ,]"
# convertto 面
lappend out "cte0:[catch {$icu convertto} r]; $r"
lappend out "cte1:[catch {$icu convertto ASCII} r]; $r"
lappend out "cte2:[catch {$icu convertto -profile strict ASCII} r]; $r"
lappend out "cte3:[catch {$icu convertto -failindex failindex ASCII abc} r]; $r"
lappend out "cte4:[catch {$icu convertto -profile strict extra ASCII abc} r]; $r"
lappend out "cte5:[catch {$icu convertto -profile tcl8 ASCII abc} r]; $r"
lappend out "cte6:[catch {$icu convertto nosuchencoding abc} r]; [lindex [split $r :] 0]"
lappend out "ct0:[catch {$icu convertto UTF-8 \U1F600} r]; [binary scan $r h* hx; set hx]"
lappend out "ct1:[catch {$icu convertto -profile strict UTF-8 \U1F600} r]; [binary scan $r h* hx; set hx]"
lappend out "ct2:[catch {$icu convertto -profile replace UTF-8 \U1F600} r]; [binary scan $r h* hx; set hx]"
lappend out "ct3:[catch {$icu convertto ISO-8859-2 \U1F600} r]; $r"
lappend out "ct4:[catch {$icu convertto -profile strict ISO-8859-2 \U1F600} r]; $r"
lappend out "ct5:[catch {$icu convertto -profile replace ISO-8859-2 \U1F600} r]; [binary scan $r h* hx; set hx]"
# normalize 面
lappend out "nE0:[catch {$icu normalize} r]; $r"
lappend out "nE1:[catch {$icu normalize -profile STRING} r]; $r"
lappend out "nE2:[catch {$icu normalize -mode STRING} r]; $r"
lappend out "nE3:[catch {$icu normalize -profile strict STRING arg} r]; $r"
lappend out "nE4:[catch {$icu normalize -profile tcl8 ASCII abc} r]; $r"
lappend out "nE6:[catch {$icu normalize -mode xxx ASCII abc} r]; $r"
set s \uFB01anc\u00e9
lappend out "n0:[catch {$icu normalize $s} r]; $r"
lappend out "nnfc0:[catch {$icu normalize -mode nfc $s} r]; $r"
lappend out "nnfd0:[catch {$icu normalize -mode nfd $s} r]; $r"
lappend out "nnfkc0:[catch {$icu normalize -mode nfkc $s} r]; $r"
lappend out "nnfkd0:[catch {$icu normalize -mode nfkd $s} r]; $r"
set s \uFB01ance\u0301
lappend out "n1:[catch {$icu normalize $s} r]; $r"
lappend out "nnfc1:[catch {$icu normalize -mode nfc $s} r]; $r"
lappend out "nnfd1:[catch {$icu normalize -mode nfd $s} r]; $r"
lappend out "nnfkc1:[catch {$icu normalize -mode nfkc $s} r]; $r"
lappend out "nnfkd1:[catch {$icu normalize -mode nfkd $s} r]; $r"
foreach s [list \u1EC7 e\u0302\u0323 e\u0323\u0302] {
    lappend out "nfc2:[catch {$icu normalize -mode nfc $s} r]; $r"
    lappend out "nfd3:[catch {$icu normalize -mode nfd $s} r]; $r"
}
# converters / aliases 面（icu.tcl Init 的数据源；名册数两侧同 ICU
# 本机数据——钉形 = 数量恒等 + 关键成员在席）
set convs [$icu converters]
lappend out "converters:[llength $convs]|[in UTF-8 $convs]"
lappend out "aliases-utf8:[catch {$icu aliases UTF-8} r]; [lindex $r 0]"
lappend out "aliases-shiftjis:[catch {$icu aliases shiftjis} r]; [lindex $r 0]"
puts [join $out \n]
