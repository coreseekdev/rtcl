# pushchan 探针 4——破坏流与楔死态（读侧错误文案 oracle 原样、EC 不带）。
# 钉形（tclsh9.1 逐字节）：
# - 错误文案（stock zlib inflate 原文）：gunzip 坏 magic / zlib 坏头 →
#   incorrect header check；gzip CRC 尾 → incorrect data check；gzip
#   ISIZE 尾 → incorrect length check；首块 BTYPE=3 → invalid block
#   type；stored LEN≠~NLEN → invalid stored block lengths；
# - 错误粘滞：后续 read 重复抛同文案，eof 恒 0；
# - 楔死态：底层 EOF 而流未完——read 得已解前缀后返回空、eof 恒 0、
#   gets 恒 -1、不报错（raw 截断与 gzip 截断两形）；
# - 空文件经 inflate/gunzip：read 空、eof 0（楔死态特例）；
# - 错误在 READ 时抛（push 从不因内容报错）。
proc hx {s} { binary encode hex $s }
proc sm {s} { string map {\n <NL>} $s }
proc norm {s} {
    regsub -all {file[0-9]+} $s fileX s
    return $s
}
proc t {label script} {
    set rc [catch {uplevel 1 $script} m o]
    if {$rc} {
        set ec "-"
        if {[dict exists $o -errorcode]} { set ec [dict get $o -errorcode] }
        puts "$label ERR: [sm [norm $m]] | EC: $ec"
    } else {
        puts "$label OK: [sm [norm $m]]"
    }
}
proc mk {path bytes} {
    set f [open $path w]; chan configure $f -translation binary
    puts -nonewline $f $bytes; close $f
}

# == 坏头 / 坏块首形 ===================================================
t e-gzip-badmagic {
    mk /tmp/pushchan_e1.bin "xxxxxxxxx"
    set fr [open /tmp/pushchan_e1.bin r]; chan configure $fr -translation binary
    set u [zlib push gunzip $fr]
    set r [catch {read $u} msg]
    close $u
    list rc=$r msg=$msg
}
t e-zlib-badhdr {
    mk /tmp/pushchan_e2.bin [binary format H* 7789abcdef]
    set fr [open /tmp/pushchan_e2.bin r]; chan configure $fr -translation binary
    set u [zlib push decompress $fr]
    set r [catch {read $u} msg]
    close $u
    list rc=$r msg=$msg
}
t e-blocktype3 {
    mk /tmp/pushchan_e3.bin [binary format H* 07abcdef]
    set fr [open /tmp/pushchan_e3.bin r]; chan configure $fr -translation binary
    set u [zlib push inflate $fr]
    set r [catch {read $u} msg]
    close $u
    list rc=$r msg=$msg
}
t e-stored-lengths {
    mk /tmp/pushchan_e4.bin [binary format H* 787878787878]
    set fr [open /tmp/pushchan_e4.bin r]; chan configure $fr -translation binary
    set u [zlib push inflate $fr]
    set r [catch {read $u} msg]
    close $u
    list rc=$r msg=$msg
}

# == gunzip 尾校验 =====================================================
proc gzipfixture {path body mangle} {
    file delete $path
    set w [open $path w]; chan configure $w -translation binary
    set t [zlib push gzip $w]
    puts -nonewline $t $body
    close $t
    if {$mangle eq ""} { return }
    set raw [slurp2 $path]
    set L [string length $raw]
    set f2 [open ${path}.x w]; chan configure $f2 -translation binary
    if {$mangle eq "crc"} {
        set idx [expr {$L - 6}]
    } else {
        set idx [expr {$L - 1}]
    }
    set b [scan [string index $raw $idx] %c]
    puts -nonewline $f2 [string replace $raw $idx $idx [format %c [expr {$b ^ 0xff}]]]
    close $f2
    file rename -force ${path}.x $path
}
proc slurp2 {path} {
    set f [open $path r]; chan configure $f -translation binary
    set raw [read $f]; close $f
    return $raw
}
t e-gzip-badcrc {
    file delete /tmp/pushchan_e5.bin
    gzipfixture /tmp/pushchan_e5.bin "abcdef" crc
    set fr [open /tmp/pushchan_e5.bin r]; chan configure $fr -translation binary
    set u [zlib push gunzip $fr]
    set r [catch {read $u} msg]
    set eofq [eof $u]
    set r2 [catch {read $u} msg2]
    close $u
    list rc=$r msg=$msg eof=$eofq sticky_rc=$r2 sticky=$msg2
}
t e-gzip-isize {
    file delete /tmp/pushchan_e6.bin
    gzipfixture /tmp/pushchan_e6.bin "abcdef" isize
    set fr [open /tmp/pushchan_e6.bin r]; chan configure $fr -translation binary
    set u [zlib push gunzip $fr]
    set r [catch {read $u} msg]
    close $u
    list rc=$r msg=$msg
}

# == 截断楔死态 ========================================================
proc deflfixture {path body cut} {
    file delete $path
    set w [open $path w]; chan configure $w -translation binary
    set t [zlib push deflate $w]
    puts -nonewline $t $body
    close $t
    if {$cut == 0} { return }
    set raw [slurp2 $path]
    set f2 [open ${path}.x w]; chan configure $f2 -translation binary
    puts -nonewline $f2 [string range $raw 0 end-$cut]
    close $f2
    file rename -force ${path}.x $path
}
t e-trunc-raw {
    file delete /tmp/pushchan_e7.bin
    deflfixture /tmp/pushchan_e7.bin "truncate me please" 6
    set fr [open /tmp/pushchan_e7.bin r]; chan configure $fr -translation binary
    set u [zlib push inflate $fr]
    set r1 [read $u 4]
    set r2 [read $u]
    set eofq [eof $u]
    set g1 [gets $u line]
    set g2 [gets $u line2]
    close $u
    list <$r1> <$r2> eof=$eofq g1=$g1 g2=$g2
}
t e-trunc-gzip {
    file delete /tmp/pushchan_e8.bin
    set w [open /tmp/pushchan_e8.bin w]; chan configure $w -translation binary
    set t [zlib push gzip $w]
    puts -nonewline $t "gzip trunc test"
    close $t
    set raw [slurp2 /tmp/pushchan_e8.bin]
    set f2 [open /tmp/pushchan_e9.bin w]; chan configure $f2 -translation binary
    puts -nonewline $f2 [string range $raw 0 end-5]
    close $f2
    set fr2 [open /tmp/pushchan_e9.bin r]; chan configure $fr2 -translation binary
    set u [zlib push gunzip $fr2]
    set out [read $u]
    set eofq [eof $u]
    close $u
    list out=$out eof=$eofq
}
t e-empty-inflate {
    mk /tmp/pushchan_ea.bin ""
    set fr [open /tmp/pushchan_ea.bin r]; chan configure $fr -translation binary
    set u [zlib push inflate $fr]
    set out [read $u]
    set eofq [eof $u]
    close $u
    list <$out> eof=$eofq
}
t e-empty-gunzip {
    set fr [open /tmp/pushchan_ea.bin r]; chan configure $fr -translation binary
    set u [zlib push gunzip $fr]
    set out [read $u]
    set eofq [eof $u]
    close $u
    list <$out> eof=$eofq
}

# == 错误在 READ 时抛（push 不因内容报错） =============================
t e-push-never-errors {
    mk /tmp/pushchan_eb.bin "xxxxxx"
    set fr [open /tmp/pushchan_eb.bin r]; chan configure $fr -translation binary
    set u [zlib push gunzip $fr]
    set pusr [expr {$u ne ""}]
    set r [catch {read $u} msg]
    close $u
    list pushed=$pusr read_rc=$r msg=$msg
}
