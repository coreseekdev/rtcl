# zlib91.tcl — ::tcl::zlib oracle pin suite (tclsh 9.1.0 vs rtcl).
# Every line is either byte-pinned against the oracle or an
# implementation-agnostic round-trip/CRC pin (the compressor's match
# finder may choose different-but-valid bytes for larger inputs at
# levels >= 1 — see specs/DIVERGENCES.md, zlib batch).  Shapes the
# oracle segfaults on (bare [zlib gunzip], bare [zlib crc32]) and the
# raw-inflate trailing-junk quirk are deliberately absent.  2026-11-30:
# gunzip-nofooter 撤形——oracle 该面错误分类非确定（同输入 6 跑
# data/stream 3:3 掷硬币，头字节恒定非 mtime），rtcl 恒 stream error
# 稳定；见 DIVERGENCES zlib 节。

proc hx {s} { binary encode hex $s }
proc t {label script} {
    set rc [catch {uplevel 1 $script} m o]
    if {$rc} {
        set ec "-"
        if {[dict exists $o -errorcode]} { set ec [dict get $o -errorcode] }
        puts "$label ERR: [string map {\n <NL>} $m] | EC: $ec"
    } else {
        puts "$label OK: [string map {\n <NL>} $m]"
    }
}

# == checksum family =================================================
t {crc-hello} {zlib crc32 hello}
t {adler-hello} {zlib adler32 hello}
t {crc-concat} {zlib crc32 "bc" [zlib crc32 "a"]}
t {adler-concat} {zlib adler32 "bc" [zlib adler32 "a"]}
t {crc-binary} {zlib crc32 [binary decode hex 00ff7f80c328]}
t {adler-binary} {zlib adler32 [binary decode hex 00ff7f80c328]}
t {crc-seed-neg} {zlib crc32 "123456789" -1}
t {crc-seed-2g} {zlib crc32 x 2147483648}
t {crc-seed-3g} {zlib crc32 x 3000000000}
t {adler-seed-neg} {zlib adler32 abc -1}
t {crc-seed-err} {zlib crc32 x abc}
t {crc-seed-over} {zlib crc32 x 4294967296}
t {crc-nonlatin1} {zlib crc32 你好}

# == compress / decompress family ====================================
set data "hello hello hello world"
t {comp-lvl0} {binary encode hex [zlib compress $data 0]}
t {comp-lvl6} {binary encode hex [zlib compress $data 6]}
t {comp-lvl9} {binary encode hex [zlib compress $data 9]}
t {comp-default} {binary encode hex [zlib compress $data]}
t {comp-empty} {binary encode hex [zlib compress ""]}
t {rt-text} {zlib decompress [zlib compress $data]}
t {rt-binary} {
    binary encode hex [zlib decompress [zlib compress [binary decode hex 00ff7f80c328]]]
}
t {rt-latin1} {binary encode hex [zlib decompress [zlib compress é]]}
t {comp-lvl10} {zlib compress x 10}
t {comp-lvl-neg} {zlib compress x -1}
t {comp-lvl-float} {zlib compress x 1.5}
t {comp-wrongargs} {zlib compress a b c}
t {decomp-garbage} {zlib decompress garbage}
t {decomp-buf16} {zlib decompress [zlib compress hello] 16}
t {decomp-buf15} {zlib decompress [zlib compress hello] 15}
t {decomp-buf-huge} {zlib decompress [zlib compress hello] 65537}
t {decomp-buf-neg} {zlib decompress [zlib compress hello] -1}
t {decomp-buf-float} {zlib decompress [zlib compress hello] 1.5}
t {decomp-concat} {zlib decompress [zlib compress a][zlib compress b]}
# oracle-produced level-6 fixture of the 18KB fox text: decompression
# must be byte-exact (the decompressor side of the pin is unconditional).
t {decomp-fixture} {
    set z [binary decode hex 789cedcacb0182301400b055de044cd305408b7f0bd5aa30bd8cc121e7249d73cced72b8c550cbf71963f9c5b53da657944faef1def8deaf4b1ccba98b24cbb22ccbb22ccbb22ccbb22ccbb22ccbb22ccbb22ccbb22ccbb22ccbb22ccbb22ccbb22ccbb22ccbb22ccbb22ccbb22ccbb22cef35ff0137643e68]
    set out [zlib decompress $z]
    list [string length $out] [zlib crc32 $out]
}

# == deflate / inflate family ========================================
t {defl-lvl0} {binary encode hex [zlib deflate $data 0]}
t {defl-lvl6} {binary encode hex [zlib deflate "gzip me please, gzip me please" 6]}
t {defl-empty} {binary encode hex [zlib deflate ""]}
t {inflate-rt} {zlib inflate [zlib deflate hellohello]}
t {inflate-garbage} {zlib inflate garbage}
t {inflate-trunc} {zlib inflate [string range [zlib deflate hellohello] 0 5]}
t {inflate-wa} {zlib inflate}
t {decompress-wa} {zlib decompress}

# == gzip / gunzip container family ==================================
set gdata "gzip me please, gzip me please"
t {gzip-default} {binary encode hex [zlib gzip $gdata]}
t {gzip-lvl9} {binary encode hex [zlib gzip $gdata 9]}
t {gzip-empty} {binary encode hex [zlib gzip ""]}
t {gzip-name} {binary encode hex [zlib gzip $gdata -header {filename a.txt}]}
t {gzip-name-lvl9} {binary encode hex [string range [zlib gzip $gdata -header {filename a.txt} -level 9] 0 27]}
t {gzip-comment} {binary encode hex [string range [zlib gzip $gdata -header {comment hi}] 0 15]}
t {gzip-hcrc} {binary encode hex [string range [zlib gzip $gdata -header {crc 1}] 0 13]}
t {gzip-full-hdr} {binary encode hex [string range [zlib gzip abc -header {filename a.txt comment hi time 999 os 3 type text crc 1}] 0 33]}
t {gzip-os255-lvl0} {binary encode hex [string range [zlib gzip abc -level 0 -header {os 255}] 0 21]}
t {gzip-badkey-ignored} {binary encode hex [zlib gzip abc -header {bogus 1}]}
t {gzip-comment-nonlatin1} {zlib gzip abc -header {comment 你好}}
t {gzip-lvl-err} {zlib gzip abc 10}
t {gzip-dangling} {zlib gzip abc -level}
t {gzip-badopt} {zlib gzip abc -bogus 1}
t {gzip-wrongargs} {zlib gzip a b c d}
t {gzip-fextra-rt} {
    set payload "q"
    set body [zlib deflate $payload]
    set g [binary format H* 1f8b0804]
    append g [binary format i 0]
    append g [binary format cc 0 3]
    append g [binary format s 2]
    append g [binary format H4 abcd]
    append g $body
    append g [binary format i [zlib crc32 $payload]]
    append g [binary format i [string length $payload]]
    binary encode hex [zlib gunzip $g]
}
t {gunzip-hdrvar} {
    set g [zlib gzip abc -header {filename a.txt comment hi time 999 os 3 type text crc 1}]
    zlib gunzip $g -headerVar h
    set h
}
t {gunzip-hdrvar-plain} {
    set g [zlib gzip abc]
    zlib gunzip $g -headerVar h
    set h
}
t {gunzip-buf-ok} {zlib gunzip [zlib gzip abc] -buffersize 16}
t {gunzip-buf-bad} {zlib gunzip [zlib gzip abc] -buffersize 5}
t {gunzip-wa} {zlib gunzip zz -buffersize}
t {gunzip-badopt} {zlib gunzip a b c}
t {gunzip-badmagic} {zlib gunzip [binary decode hex 1e8b0800000000000003]}
t {gunzip-badmethod} {zlib gunzip [binary decode hex 1f8b0900000000000003]}
t {gunzip-crc-corrupt} {
    set g [zlib gzip hello]
    set last [scan [string index $g end-4] %c]
    zlib gunzip [string replace $g end-4 end-4 [binary format c [expr {$last ^ 0xff}]]]
}
t {gunzip-isize-corrupt} {
    set g [zlib gzip hello]
    set e [scan [string index $g end] %c]
    zlib gunzip [string replace $g end end [binary format c [expr {$e ^ 0xff}]]]
}
t {gunzip-first-member} {zlib gunzip [zlib gzip a][zlib gzip b]}

# == stream family ===================================================
t {stream-name-shape} {
    set s [zlib stream compress]
    regexp {^::tcl::zlib::streamcmd_\d+$} $s
}
t {stream-names-consecutive} {
    set a [zlib stream compress]
    set b [zlib stream decompress]
    scan [string range $a 23 end] %d na
    scan [string range $b 23 end] %d nb
    expr {$nb - $na}
}
t {stream-comp-lvl6} {
    set s [zlib stream compress]
    $s put "ab"
    $s finalize
    binary encode hex [$s get]
}
t {stream-comp-lvl0} {
    set s [zlib stream compress -level 0]
    $s put "hello "
    $s put "world"
    $s finalize
    binary encode hex [$s get]
}
t {stream-comp-add} {
    set s [zlib stream compress]
    binary encode hex [$s add "aaa"]
}
t {stream-sync-flush} {
    set s [zlib stream compress]
    $s put "ab"
    binary encode hex [$s put -flush {}]
    binary encode hex [$s get]
}
t {stream-fullflush} {
    set s [zlib stream compress]
    $s put "ab"
    $s put -fullflush {}
    $s put "cd"
    $s finalize
    binary encode hex [$s get]
}
t {stream-flush-then-finish} {
    set s [zlib stream compress]
    $s put "ab"
    $s put -flush {}
    binary encode hex [$s put -finalize {}]
}
t {stream-flush-exclusive} {
    set s [zlib stream compress]
    $s put -flush -finalize x
}
t {stream-put-after-fin} {
    set s [zlib stream compress]
    $s finalize
    $s put x
}
t {stream-reset-reuse} {
    set s [zlib stream compress]
    $s put "aaa"
    $s finalize
    set a [binary encode hex [$s get]]
    $s reset
    $s put "aaa"
    $s finalize
    list $a [binary encode hex [$s get]]
}
t {stream-checksum-comp} {
    set s [zlib stream compress]
    $s put "hello"
    $s checksum
}
t {stream-decomp-put-get} {
    set s [zlib stream decompress]
    $s put [zlib compress abcdefgh]
    set a [binary encode hex [$s get]]
    set b [binary encode hex [$s get]]
    list a=$a b=$b eof=[$s eof]
}
t {stream-decomp-getcount} {
    set s [zlib stream decompress]
    $s put [zlib compress abcdefgh]
    set a [binary encode hex [$s get 3]]
    set b [binary encode hex [$s get 3]]
    set c [binary encode hex [$s get]]
    list a=$a b=$b c=$c
}
t {stream-decomp-partial} {
    set z [zlib compress abcdefgh]
    set s [zlib stream decompress]
    $s put [string range $z 0 3]
    set a [binary encode hex [$s get]]
    $s put [string range $z 4 end]
    $s finalize
    set b [binary encode hex [$s get]]
    list a=$a b=$b eof=[$s eof]
}
t {stream-decomp-checksum} {
    set s [zlib stream decompress]
    $s put [zlib compress "hello"]
    $s finalize
    set c1 [$s checksum]
    set out [$s get]
    list c1=$c1 c2=[$s checksum] out=$out
}
t {stream-gunzip} {
    set s [zlib stream gunzip]
    $s put [zlib gzip abc -header {filename f}]
    $s finalize
    list e=[$s eof] hdr=[$s header] out=[$s get] chk=[$s checksum]
}
t {stream-gzip-bytes} {
    set s [zlib stream gzip]
    $s put a
    $s finalize
    binary encode hex [$s get]
}
t {stream-gzip-lvl9} {
    set s [zlib stream gzip -level 9]
    $s put a
    $s finalize
    binary encode hex [$s get]
}
t {stream-gzip-dicthdr} {
    set s [zlib stream gzip -header {filename f.txt time 5}]
    $s put a
    $s finalize
    binary encode hex [$s get]
}
t {stream-gzip-checksum} {
    set s [zlib stream gzip]
    $s put hello
    $s checksum
}
t {stream-deflate-raw} {
    set s [zlib stream deflate -level 9]
    $s add "xy"
    $s finalize
    binary encode hex [$s get]
}
t {stream-inflate-rt} {
    set s [zlib stream inflate]
    $s put [zlib deflate hello]
    $s finalize
    list out=[$s get] chk=[$s checksum]
}
t {stream-header-non-gunzip} {
    set s [zlib stream compress]
    $s header
}
t {stream-prefix-unique} {
    set s [zlib stream compress]
    $s fi
    binary encode hex [$s get]
}
t {stream-prefix-ambig} {
    set s [zlib stream compress]
    $s f
}
t {stream-badopt} {
    set s [zlib stream compress]
    $s bogus
}
t {stream-put-buffer-rejected} {
    set s [zlib stream compress]
    $s put -buffer 3 x
}
t {stream-add-buffer-ok} {
    set s [zlib stream compress -level 0]
    $s add -buffer 3 "hello world"
}
t {stream-opt-lvl-err} {zlib stream compress -level 10}
t {stream-opt-bogus} {zlib stream compress -bogus 1}
t {stream-gzip-dict-rejected} {zlib stream gzip -dictionary x}
t {stream-decompress-opt} {zlib stream decompress -level 5}
t {stream-badmode} {zlib stream bogus}
t {stream-wrongargs} {zlib stream compress -level}

# == top-level dispatch family =======================================
t {sub-prefix} {zlib crc hello}
t {sub-ambig} {zlib c x}
t {sub-unknown} {zlib bogus}
t {zlib-bare} {zlib}
t {stream-bare} {zlib stream}

# == large-data family (implementation-agnostic pins) ================
t {big-roundtrip} {
    set txt [string repeat "The quick brown fox jumps over the lazy dog. " 2200]
    set z [zlib compress $txt]
    set out [zlib decompress $z]
    list len=[string length $out] same=[expr {$out eq $txt}] crc=[zlib crc32 $out]
}
t {big-binary-rt} {
    set b [binary decode hex 00ff7f80c328]
    set big [string repeat $b 4000]
    set z [zlib compress $big]
    set out [zlib decompress $z]
    list len=[string length $out] same=[expr {$out eq $big}] crc=[zlib crc32 $out]
}
t {big-lvl0-size} {
    set txt [string repeat "abc" 4000]
    set z [zlib compress $txt 0]
    list zlen=[string length $z] crc=[zlib crc32 [zlib decompress $z]]
}
