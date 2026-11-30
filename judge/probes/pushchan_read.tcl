# pushchan 探针 3——读侧面：增量排水、EOF 语义、fconfigure 两态视图。
# 钉形（tclsh9.1 逐字节）：
# - 往返（deflate/compress/gzip 三容器、文本/binary 数据）；
# - 分块读（read N 跨压缩块边界）、gets 逐行循环、read -nonewline；
# - EOF：流尾即变换通道 EOF（底层残余字节无视）、读尽再读空串、
#   eof 前置 0、fblocked 0、chan tell 恒 -1、seek EINVAL；
# - chan copy 自 inflate 通道（同编码字节快路面）；
# - gunzip -checksum 产出向（中途读即含全部产出——与流命令的排水向
#   不同源）；-header memset-0 两态视图（读前 comment {} crc 0 ...
#   / 读后 crc 0 os 3 type binary——$s header 同源）；
# - fconfigure 全查询：deflate/compress 尾部 -checksum/-dictionary、
#   gunzip 尾部 -checksum/-header；
# - fileevent/chan event 处理器存储面（电平触发归档，sockev 批）。
proc hx {s} { binary encode hex $s }
proc sm {s} { string map {\n <NL>} $s }
proc norm {s} {
    regsub -all {file[0-9]+} $s fileX s
    regsub -all {sock[0-9a-f]+} $s sockX s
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
proc slurp {path} {
    set f [open $path r]; chan configure $f -translation binary
    set raw [read $f]; close $f
    return $raw
}

# == 往返 ==============================================================
t r-roundtrip-deflate {
    mk /tmp/pushchan_r1.bin [zlib deflate "line one\nline two\nline three\n"]
    set r [open /tmp/pushchan_r1.bin r]; chan configure $r -translation binary
    set u [zlib push inflate $r]
    set lines {}
    while {[gets $u line] >= 0} { lappend lines $line }
    set eofq [eof $u]
    close $u
    list $lines eof=$eofq
}
t r-roundtrip-compress {
    mk /tmp/pushchan_r2.bin [zlib compress "0123456789abcdef"]
    set r [open /tmp/pushchan_r2.bin r]; chan configure $r -translation binary
    set u [zlib push decompress $r]
    set a [read $u 3]
    set b [read $u 5]
    set c [read $u]
    set eofq [eof $u]
    set again [read $u]
    close $u
    list <$a> <$b> <$c> eof=$eofq again=<{$again}>
}
t r-roundtrip-gzip {
    mk /tmp/pushchan_r3.bin [zlib gzip "gzip body line\n"]
    set r [open /tmp/pushchan_r3.bin r]; chan configure $r -translation binary
    set u [zlib push gunzip $r]
    set out [read $u]
    set eofq [eof $u]
    close $u
    list $out eof=$eofq
}
t r-roundtrip-binary {
    mk /tmp/pushchan_r4.bin [zlib deflate [binary decode hex 00ff7f80c328]]
    set r [open /tmp/pushchan_r4.bin r]; chan configure $r -translation binary
    set u [zlib push inflate $r]
    chan configure $u -translation binary
    set out [binary encode hex [read $u]]
    close $u
    set out
}

# == EOF/位面 ==========================================================
t r-eof-before-read {
    mk /tmp/pushchan_r5.bin [zlib deflate "payload line"]
    set r [open /tmp/pushchan_r5.bin r]; chan configure $r -translation binary
    set u [zlib push inflate $r]
    set e0 [eof $u]
    set fb [fblocked $u]
    set nw [read -nonewline $u]
    close $u
    list e0=$e0 fb=$fb nw=$nw
}
t r-trailing-streams {
    # 双流文件：inflate 停在首流尾（流尾即 EOF，残余字节无视）。
    file delete /tmp/pushchan_r6.bin
    set w [open /tmp/pushchan_r6.bin w]; chan configure $w -translation binary
    set t1 [zlib push deflate $w]
    puts $t1 "first stream"
    chan pop $t1
    set t2 [zlib push deflate $w]
    puts $t2 "second stream"
    close $t2
    set r [open /tmp/pushchan_r6.bin r]; chan configure $r -translation binary
    set u [zlib push inflate $r]
    set out [read $u]
    set eofq [eof $u]
    close $u
    set acc {}
    set r2 [open /tmp/pushchan_r6.bin r]; chan configure $r2 -translation binary
    set u2 [zlib push inflate $r2]
    while {[gets $u2 line] >= 0} { lappend acc $line }
    close $u2
    list out=$out eof=$eofq gets=$acc
}
t r-tell-seek {
    mk /tmp/pushchan_r7.bin [zlib deflate "chan copy payload"]
    set r [open /tmp/pushchan_r7.bin r]; chan configure $r -translation binary
    set u [zlib push inflate $r]
    set p0 [chan tell $u]
    set x [read $u 2]
    set p1 [chan tell $u]
    set src [catch {chan seek $u 0} msg]
    close $u
    list $p0 $x $p1 seek=$src
}

# == chan copy 自变换通道 ==============================================
t r-chan-copy {
    mk /tmp/pushchan_r8.bin [zlib deflate "chan copy payload"]
    set r [open /tmp/pushchan_r8.bin r]; chan configure $r -translation binary
    set u [zlib push inflate $r]
    set dst [open /tmp/pushchan_r9.bin w]; chan configure $dst -translation binary
    set n [chan copy $u $dst]
    close $dst
    chan pop $u
    close $r
    set out [slurp /tmp/pushchan_r9.bin]
    list n=$n out=$out
}

# == gunzip -checksum 产出向 / -header 两态 ============================
t r-gunzip-checksum-mid {
    mk /tmp/pushchan_ra.bin [zlib gzip "abcdefgh"]
    set r [open /tmp/pushchan_ra.bin r]; chan configure $r -translation binary
    set u [zlib push gunzip $r]
    set c0 [chan configure $u -checksum]
    set x [read $u 3]
    set c1 [chan configure $u -checksum]
    set y [read $u]
    set c2 [chan configure $u -checksum]
    close $u
    list c0=$c0 x=$x c1=$c1 c2=$c2 ref=[zlib crc32 "abcdefgh"]
}
t r-gunzip-header-two-state {
    mk /tmp/pushchan_rb.bin [zlib gzip "hdr body"]
    set r [open /tmp/pushchan_rb.bin r]; chan configure $r -translation binary
    set u [zlib push gunzip $r]
    set h0 [chan configure $u -header]
    set out [read $u]
    set h1 [chan configure $u -header]
    set q1 [chan configure $u]
    close $u
    list h0=$h0 out=$out h1=$h1 full-has-header=[expr {[string first "-header {" $q1] >= 0}]}
}
t r-gunzip-header-fname {
    mk /tmp/pushchan_rc.bin [zlib gzip "q" -header {filename hm.txt}]
    set r [open /tmp/pushchan_rc.bin r]; chan configure $r -translation binary
    set u [zlib push gunzip $r]
    set h0 [chan configure $u -header]
    read $u
    set h1 [chan configure $u -header]
    close $u
    list h0=$h0 h1=$h1
}
t r-gunzip-with-dict-opt {
    # gunzip push 也收 -header（校验 dict、内容弃置——oracle 同形）。
    set r [open /tmp/pushchan_rb.bin r]; chan configure $r -translation binary
    set u [zlib push gunzip $r -header {}]
    set out [read $u]
    close $u
    set out
}

# == fconfigure 全查询面 ===============================================
t r-full-query-deflate {
    mk /tmp/pushchan_rd.bin [zlib deflate zz]
    set r [open /tmp/pushchan_rd.bin r]; chan configure $r -translation binary
    set u [zlib push inflate $r]
    set q [chan configure $u]
    read $u
    set c [chan configure $u -checksum]
    close $u
    list has-check=[expr {[string first "-checksum 1 -dictionary {}" $q] >= 0}] c=$c
}
t r-full-query-gunzip {
    set r [open /tmp/pushchan_rb.bin r]; chan configure $r -translation binary
    set u [zlib push gunzip $r]
    set q0 [chan configure $u]
    read $u
    set q1 [chan configure $u]
    close $u
    list q0-has=[expr {[string first {-checksum 0 -header {comment {} crc 0 filename {} os 0 type binary}} $q0] >= 0}] \
        q1-has=[expr {[string first "-checksum [zlib crc32 {hdr body\n}] -header {crc 0 os 3 type binary}" $q1] >= 0}]
}

# == 事件处理器存储面（触发面归档 sockev 批） ==========================
t r-fileevent-store {
    set r [open /tmp/pushchan_rd.bin r]; chan configure $r -translation binary
    set u [zlib push inflate $r]
    chan event $u readable {set ::ev x}
    set q [chan event $u readable]
    fileevent $u readable {}
    set q2 [chan event $u readable]
    chan event $u writable {set ::ev2 y}
    set q3 [fileevent $u writable]
    chan event $u writable {}
    close $u
    list q=$q q2=$q2 q3=$q3
}
