# pushchan 探针 1——zlib push/chan pop 错误面与变换栈形（task/pushchan）。
# 钉形（tclsh9.1 逐字节）：
# - mode 解析：bad mode / ambiguous mode（"d"）双案、唯一前缀命中；
# - 通道字先于选项（`zlib push deflate -level 1 $w` 报 can not find
#   channel named "-level"）；方向检查先于选项校验；
# - 方向面：压缩要可写（TCL ZIP UNWRITABLE）、解压要可读（TCL ZIP
#   UNREADABLE）——read-only stdout/stdin/文件三向；
# - 选项面：-level 0..9（99 报 level must be 0 to 9）、-dictionary 缺值
#   （TCL ZIP NOVAL）与回显（fconfigure -dictionary）、-header 奇 dict
#   （TCL VALUE DICTIONARY）、坏选项（-dictionary/-header/-level 表）；
# - push 返回原通道名（chan names 不增不减）；变换通道可再 push（栈）；
# - chan pop：未知通道 can not find、无变换通道无操作成功、pop 返回空；
# - 配置继承：push/pop 前后 -encoding/-translation/-buffering 原样；
# - fconfigure：全查询尾部 -checksum/-dictionary（gunzip 换 -header，
#   memset-0 两态视图与 $s header 同源）；单键 -checksum 全模式、
#   -dictionary 除 gunzip、-header 仅 gunzip（严格全名，-check 前缀不
#   收——bad option 文案按各实现基础表渲染，本探针只钉 rc）。
proc hx {s} { binary encode hex $s }
proc sm {s} { string map {\n <NL>} $s }
# 通道名归一（oracle 的 file 计数基座偏移——file3 vs file5，既有分歧）。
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

# == mode 解析 ========================================================
t mode-bad {zlib push bogus stdin}
t mode-ambig {zlib push d stdin}
t mode-prefix-ok {
    set w [open /tmp/pushchan_m.bin w]; chan configure $w -translation binary
    set t [zlib push def $w]
    set name $t
    chan pop $t; close $w
    set name
}
t mode-exact-comp {zlib push compress stdin}

# == 通道字与 option 的词序 ============================================
t opt-before-chan {
    set w [open /tmp/pushchan_o.bin w]; chan configure $w -translation binary
    set r [catch {zlib push deflate -level 1 $w} msg]
    close $w
    list $r $msg
}
t chan-notfound {zlib push deflat nosuchchan}
t arity-bare {zlib push}
t arity-mode-only {zlib push deflate}

# == 方向面（先于选项校验） ============================================
t dir-compress-stdin {zlib push deflate stdin}
t dir-gzip-stdin {zlib push gzip stdin}
t dir-inflate-stdout {zlib push inflate stdout}
t dir-gunzip-stdout {zlib push gunzip stdout}
t dir-compress-rofile {
    set r [open /tmp/pushchan_m.bin r]; chan configure $r -translation binary
    set rc [catch {zlib push deflate $r} msg]
    close $r
    list $rc $msg
}
t dir-inflate-wofile {
    set w [open /tmp/pushchan_o.bin w]; chan configure $w -translation binary
    set rc [catch {zlib push inflate $w} msg]
    close $w
    list $rc $msg
}
t dir-vs-opt {zlib push deflate stdin -level 99}

# == 选项面 ============================================================
t opt-level99 {
    set w [open /tmp/pushchan_o.bin w]; chan configure $w -translation binary
    set rc [catch {zlib push deflate $w -level 99} msg]
    close $w
    list $rc $msg
}
t opt-level0 {
    set w [open /tmp/pushchan_o.bin w]; chan configure $w -translation binary
    set t [zlib push deflate $w -level 0]
    puts -nonewline $t "aaaaaaaaaaaaaaaa"
    close $t
    set fr [open /tmp/pushchan_o.bin r]; chan configure $fr -translation binary
    set raw [read $fr]; close $fr
    list eq=[expr {$raw eq [zlib deflate "aaaaaaaaaaaaaaaa" 0]}]
}
t opt-dict-missing {
    set w [open /tmp/pushchan_o.bin w]; chan configure $w -translation binary
    set rc [catch {zlib push deflate $w -dictionary} msg]
    close $w
    list $rc $msg
}
t opt-dict-badbytes {
    set w [open /tmp/pushchan_o.bin w]; chan configure $w -translation binary
    set rc [catch {zlib push deflate $w -dictionary [format %c 0x3456]x} msg]
    close $w
    list $rc [sm $msg]
}
t opt-header-baddict {
    set w [open /tmp/pushchan_o.bin w]; chan configure $w -translation binary
    set rc [catch {zlib push gzip $w -header lonelykey} msg]
    close $w
    list $rc $msg
}
t opt-bogus {
    set w [open /tmp/pushchan_o.bin w]; chan configure $w -translation binary
    set rc [catch {zlib push deflate $w -bogus 1} msg]
    close $w
    list $rc $msg
}
t opt-repeat {
    set w [open /tmp/pushchan_o.bin w]; chan configure $w -translation binary
    set t [zlib push gzip $w -level 1 -level 9]
    puts -nonewline $t "ab"
    close $t
    set fr [open /tmp/pushchan_o.bin r]; chan configure $fr -translation binary
    set raw [read $fr]; close $fr
    list eq=[expr {$raw eq [zlib gzip "ab\n" -level 9]}]
}
t opt-header-fields {
    set w [open /tmp/pushchan_h.bin w]; chan configure $w -translation binary
    set t [zlib push gzip $w -header {os 7 filename f.bin time 1234567}]
    puts $t xy
    close $t
    set fr [open /tmp/pushchan_h.bin r]; chan configure $fr -translation binary
    set raw [read $fr]; close $fr
    binary encode hex [string range $raw 0 21]
}

# == 名字形与栈 ========================================================
t name-stable {
    file delete /tmp/pushchan_n.bin
    set w [open /tmp/pushchan_n.bin w]; chan configure $w -translation binary
    set t [zlib push deflate $w]
    set names1 [llength [chan names]]
    set same [expr {$t eq $w}]
    chan pop $t
    close $w
    list same=$same names=$names1
}
t stack-double {
    file delete /tmp/pushchan_s.bin
    set f [open /tmp/pushchan_s.bin w]; chan configure $f -translation binary
    set t1 [zlib push deflate $f]
    set t2 [zlib push deflate $t1]
    puts $t2 "pending data"
    flush $t1
    catch {chan pop $t2}
    puts $f "plain"
    chan pop $t1
    close $f
    set rb [open /tmp/pushchan_s.bin r]; chan configure $rb -translation binary
    set raw [read $rb]; close $rb
    binary encode hex $raw
}
t stack-pop-one-at-a-time {
    file delete /tmp/pushchan_t.bin
    set f [open /tmp/pushchan_t.bin w]; chan configure $f -translation binary
    set t1 [zlib push gzip $f]
    set t2 [zlib push deflate $t1]
    puts $t2 "layered"
    close $t2
    set rb [open /tmp/pushchan_t.bin r]; chan configure $rb -translation binary
    set raw [read $rb]; close $rb
    binary encode hex $raw
}

# == chan pop 面 =======================================================
t pop-unknown {chan pop nosuch}
t pop-plain-noop {
    set w [open /tmp/pushchan_p.bin w]
    set rc [catch {chan pop $w} msg]
    close $w
    list $rc $msg
}
t pop-returns-empty {
    set w [open /tmp/pushchan_p.bin w]; chan configure $w -translation binary
    set t [zlib push deflate $w]
    puts $t x
    set r [chan pop $t]
    close $w
    list r=<$r>
}

# == 配置继承 ==========================================================
t cfg-inherit {
    file delete /tmp/pushchan_c.bin
    set w [open /tmp/pushchan_c.bin w]
    chan configure $w -encoding utf-8 -translation crlf
    set t [zlib push deflate $w]
    set e1 [chan configure $t -encoding]
    set tr1 [chan configure $t -translation]
    set b1 [chan configure $t -buffering]
    chan pop $t
    set e2 [chan configure $w -encoding]
    set tr2 [chan configure $w -translation]
    close $w
    list $e1 $tr1 $b1 $e2 $tr2
}

# == fconfigure 查询面 =================================================
t fc-full-deflate {
    file delete /tmp/pushchan_f.bin
    set w [open /tmp/pushchan_f.bin w]; chan configure $w -translation binary
    set t [zlib push deflate $w]
    set q [chan configure $t]
    chan pop $t
    set q2 [chan configure $w]
    close $w
    list has-check=[expr {[string first "-checksum 1 -dictionary {}" $q] >= 0}]
}
t fc-single-checksum-raw {
    set w [open /tmp/pushchan_f.bin w]; chan configure $w -translation binary
    set t [zlib push deflate $w]
    puts -nonewline $t "zz"
    flush $t
    set c [chan configure $t -checksum]
    chan pop $t
    close $w
    set c
}
t fc-single-checksum-compress {
    set w [open /tmp/pushchan_f.bin w]; chan configure $w -translation binary
    set t [zlib push compress $w]
    puts -nonewline $t "abc"
    flush $t
    set c [chan configure $t -checksum]
    chan pop $t
    close $w
    set c
}
t fc-single-dict-echo {
    set w [open /tmp/pushchan_f.bin w]; chan configure $w -translation binary
    set t [zlib push deflate $w -dictionary abc]
    set d [chan configure $t -dictionary]
    chan pop $t
    close $w
    set d
}
t fc-prefix-not-resolved {
    set w [open /tmp/pushchan_f.bin w]; chan configure $w -translation binary
    set t [zlib push deflate $w]
    set rc [catch {chan configure $t -check} msg]
    chan pop $t
    close $w
    list rc=$rc
}
t fc-plain-checksum-bad {
    set w [open /tmp/pushchan_f.bin w]; chan configure $w -translation binary
    chan pop $w
    set rc [catch {chan configure $w -checksum} msg]
    close $w
    list rc=$rc
}
