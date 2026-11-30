# pushchan 探针 2——写侧面：压缩输出滞留至定稿、字节面与 one-shot 全等。
# 钉形（tclsh9.1 逐字节，小输入域 = miniz/stock zlib 字节一致域）：
# - close 定稿 = one-shot 压缩同字节（deflate/compress/gzip 三容器）；
# - 零写入 close：deflate 0300、compress 789c+0300+adler、gzip 头+尾；
# - 多次 puts 定稿 = 拼接输入的 one-shot 字节；
# - flush 滞留：flush 后文件 0 字节（65KB 大写也然）、pop 后全量；
#   -checksum 的喂引擎时序（full 缓冲下 puts 不动、flush 后动——
#   checksum-after-flush 钉形；-buffering none 即写即动）；
# - pop 对未 flush 数据隐式定稿（pop-unflushed = flush-then-pop 字节）；
# - close 即定稿收尾（不必先 pop）；
# - gzip 头：XFL 按 level（9→2、<2→4）、OS=无 -header 恒 3。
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
proc slurp {path} {
    set f [open $path r]; chan configure $f -translation binary
    set raw [read $f]; close $f
    return $raw
}

# == 定稿字节面（close 即 finalize） ===================================
t w-deflate-close {
    file delete /tmp/pushchan_w1.bin
    set w [open /tmp/pushchan_w1.bin w]; chan configure $w -translation binary
    set t [zlib push deflate $w]
    puts -nonewline $t "hello world hello world"
    close $t
    binary encode hex [slurp /tmp/pushchan_w1.bin]
}
t w-deflate-eq-oneshot {
    file delete /tmp/pushchan_w1.bin
    set w [open /tmp/pushchan_w1.bin w]; chan configure $w -translation binary
    set t [zlib push deflate $w]
    puts -nonewline $t "hello world hello world"
    close $t
    expr {[slurp /tmp/pushchan_w1.bin] eq [zlib deflate "hello world hello world"]}
}
t w-compress-eq-oneshot {
    file delete /tmp/pushchan_w2.bin
    set w [open /tmp/pushchan_w2.bin w]; chan configure $w -translation binary
    set t [zlib push compress $w]
    puts $t "ab"
    close $t
    expr {[slurp /tmp/pushchan_w2.bin] eq [zlib compress "ab\n"]}
}
t w-gzip-eq-oneshot {
    file delete /tmp/pushchan_w3.bin
    set w [open /tmp/pushchan_w3.bin w]; chan configure $w -translation binary
    set t [zlib push gzip $w]
    puts -nonewline $t "hello world hello world"
    close $t
    expr {[slurp /tmp/pushchan_w3.bin] eq [zlib gzip "hello world hello world"]}
}
t w-gzip-header-l9 {
    file delete /tmp/pushchan_w4.bin
    set w [open /tmp/pushchan_w4.bin w]; chan configure $w -translation binary
    set t [zlib push gzip $w -level 9]
    puts -nonewline $t "ab"
    close $t
    binary encode hex [string range [slurp /tmp/pushchan_w4.bin] 0 9]
}
t w-gzip-header-l0 {
    file delete /tmp/pushchan_w5.bin
    set w [open /tmp/pushchan_w5.bin w]; chan configure $w -translation binary
    set t [zlib push gzip $w -level 0]
    puts -nonewline $t "ab"
    close $t
    binary encode hex [string range [slurp /tmp/pushchan_w5.bin] 0 9]
}

# == 零写入 close ======================================================
t w-zero-deflate {
    file delete /tmp/pushchan_w6.bin
    set w [open /tmp/pushchan_w6.bin w]; chan configure $w -translation binary
    set t [zlib push deflate $w]
    close $t
    binary encode hex [slurp /tmp/pushchan_w6.bin]
}
t w-zero-compress {
    file delete /tmp/pushchan_w7.bin
    set w [open /tmp/pushchan_w7.bin w]; chan configure $w -translation binary
    set t [zlib push compress $w]
    close $t
    binary encode hex [slurp /tmp/pushchan_w7.bin]
}
t w-zero-gzip {
    file delete /tmp/pushchan_w8.bin
    set w [open /tmp/pushchan_w8.bin w]; chan configure $w -translation binary
    set t [zlib push gzip $w]
    close $t
    binary encode hex [slurp /tmp/pushchan_w8.bin]
}

# == 多次 puts 定稿 = 拼接 one-shot ====================================
t w-multiput-eq {
    file delete /tmp/pushchan_w9.bin
    set w [open /tmp/pushchan_w9.bin w]; chan configure $w -translation binary
    set t [zlib push deflate $w]
    puts -nonewline $t "part1-"
    puts -nonewline $t "part2-"
    puts -nonewline $t "part3"
    close $t
    expr {[slurp /tmp/pushchan_w9.bin] eq [zlib deflate "part1-part2-part3"]}
}

# == flush 滞留与 pop 隐式定稿 =========================================
t w-flush-holds-65k {
    file delete /tmp/pushchan_wa.bin
    set w [open /tmp/pushchan_wa.bin w]; chan configure $w -translation binary
    chan configure $w -buffering none
    set t [zlib push deflate $w]
    puts -nonewline $t [string repeat "payload chunk " 5000]
    flush $t
    set mid [file size /tmp/pushchan_wa.bin]
    chan pop $t
    set aft [file size /tmp/pushchan_wa.bin]
    close $w
    list mid=$mid aft=$aft
}
t w-flushface-small {
    file delete /tmp/pushchan_wb.bin
    set w [open /tmp/pushchan_wb.bin w]; chan configure $w -translation binary
    chan configure $w -buffering none
    set t [zlib push deflate $w]
    puts -nonewline $t "hello"
    flush $t
    set mid [file size /tmp/pushchan_wb.bin]
    chan pop $t
    close $w
    list mid=$mid final=[binary encode hex [slurp /tmp/pushchan_wb.bin]]
}
t w-pop-unflushed-eq-flushed {
    # pop 对未 flush 数据隐式定稿（字节 = flush-then-pop 同形）。
    file delete /tmp/pushchan_wc.bin /tmp/pushchan_wd.bin
    set w [open /tmp/pushchan_wc.bin w]; chan configure $w -translation binary
    chan configure $w -buffering none
    set t [zlib push deflate $w]
    puts $t "pending"
    chan pop $t
    close $w
    set w2 [open /tmp/pushchan_wd.bin w]; chan configure $w2 -translation binary
    chan configure $w2 -buffering none
    set t2 [zlib push deflate $w2]
    puts $t2 "pending"
    flush $t2
    chan pop $t2
    close $w2
    binary encode hex [slurp /tmp/pushchan_wc.bin]
}
t w-buffering-line {
    file delete /tmp/pushchan_we.bin
    set w [open /tmp/pushchan_we.bin w]; chan configure $w -translation binary
    chan configure $w -buffering line
    set t [zlib push deflate $w]
    puts $t "line one"
    set s1 [file size /tmp/pushchan_we.bin]
    puts $t "line two"
    set s2 [file size /tmp/pushchan_we.bin]
    chan pop $t
    set s3 [file size /tmp/pushchan_we.bin]
    close $w
    list $s1 $s2 $s3
}

# == -checksum 喂引擎时序 ==============================================
t w-checksum-full-timing {
    file delete /tmp/pushchan_wf.bin
    set w [open /tmp/pushchan_wf.bin w]; chan configure $w -translation binary
    set t [zlib push compress $w]
    puts -nonewline $t "abc"
    set c0 [chan configure $t -checksum]
    flush $t
    set c1 [chan configure $t -checksum]
    chan pop $t
    close $w
    list c0=$c0 c1=$c1 ref=[zlib adler32 "abc"]
}
t w-checksum-none-timing {
    file delete /tmp/pushchan_wg.bin
    set w [open /tmp/pushchan_wg.bin w]; chan configure $w -translation binary
    chan configure $w -buffering none
    set t [zlib push compress $w]
    chan configure $t -buffering none
    puts -nonewline $t "abc"
    set c0 [chan configure $t -checksum]
    chan pop $t
    close $w
    set c0
}
t w-checksum-raw-stays1 {
    set w [open /tmp/pushchan_wh.bin w]; chan configure $w -translation binary
    set t [zlib push deflate $w]
    puts -nonewline $t "abc"
    flush $t
    set c [chan configure $t -checksum]
    chan pop $t
    close $w
    set c
}

# == 编码/翻译在变换层之上 =============================================
t w-translation-crlf {
    file delete /tmp/pushchan_wi.bin
    set w [open /tmp/pushchan_wi.bin w]; chan configure $w -translation binary
    set t [zlib push deflate $w]
    chan configure $t -translation crlf
    puts $t "a"
    puts $t "b"
    close $t
    set fr [open /tmp/pushchan_wi.bin r]; chan configure $fr -translation binary
    set u [zlib push inflate $fr]
    chan configure $u -translation binary
    set out [read $u]
    close $u
    binary encode hex $out
}
t w-encoding-utf8 {
    file delete /tmp/pushchan_wj.bin
    set w [open /tmp/pushchan_wj.bin w]; chan configure $w -translation binary
    set t [zlib push deflate $w]
    chan configure $t -encoding utf-8
    # \u 转义 + hex 输出（locale 无关：LC_ALL=C 下 oracle 的 stdout 编码
    # 随系统编码变形——探针输出一律 ASCII 化）。
    puts $t "h\u00e9llo"
    close $t
    set fr [open /tmp/pushchan_wj.bin r]; chan configure $fr -translation binary
    set u [zlib push inflate $fr]
    chan configure $u -encoding utf-8
    set out [read $u]
    close $u
    binary encode hex $out
}
