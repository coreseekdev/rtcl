# miniz_oxide deflate 布局钉形（self-oracle）
#
# 背景：tcl 官方 zlib.test 的 4 个用例断言的是**系统 zlib 编码器**的
# 压缩长度/阈值（zlib-7.8/12.1/12.2/8.16）。rtcl 后端是 miniz_oxide，
# 块划分/lazy 匹配不同，输出字节数有 1–376 字节差，但解压内容全等。
# acceptance 用 judge/acceptance/known-skips.txt 将这 4 个用例 skip；
# 本脚本以 rtcl 自身引擎为 oracle 钉住确定性输出：
#   - 防止 miniz_oxide/调用路径发生**非预期**的字节布局漂移；
#   - 引擎升级导致布局变化时，必须显式重录 zlib-layout.expected
#     （评审可见的引擎决策，而非静默变化）。
#
# 输出（每行 "用例 值..."）必须与 zlib-layout.expected 逐字节一致。

set out {}

# zlib-7.8：3000 × 6001 字节随机数据流压缩（rand 种子固定）。
expr {srand(12345)}
set randdata {}
for {set i 0} {$i < 6001} {incr i} {
    append randdata [binary format c [expr {int(256*rand())}]]
}
set strm [zlib stream compress]
for {set i 1} {$i < 3000} {incr i} {
    $strm put $randdata
}
$strm put -finalize $randdata
set data [$strm get]
$strm close
lappend out "7.8 [string length $data] [string length [zlib decompress $data]]"
unset data strm randdata

# zlib-12.1：60 × 300 字节（binary format ccc）流，末块 finalize。
set stream [zlib stream compress]
for {set opts {}; set y 0} {$y < 60} {incr y} {
    for {set line {}; set x 0} {$x < 100} {incr x} {
        append line [binary format ccc $x $y 128]
    }
    if {$y == 59} {
        set opts -finalize
    }
    $stream put {*}$opts $line
}
set data [$stream get]
$stream close
lappend out "12.1 [string length $data] [string length [zlib decompress $data]]"
unset data stream line

# zlib-12.2：10000 个 x 经 fcopy 到 gzip push 通道（-header filename/time）。
set dir [file join [file tempdir] rtcl-zlib-layout-[pid]]
file mkdir $dir
set filesrc [file join $dir test.input]
set filedst [file join $dir test.output]
set f [open $filesrc wb]
for {set i 0} {$i < 10000} {incr i} {
    puts -nonewline $f "x"
}
close $f
set fin [open $filesrc rb]
set fout [open $filedst wb]
set header [dict create filename "test.input" time 0]
try {
    fcopy $fin [zlib push gzip $fout -header $header]
} finally {
    close $fin
    close $fout
}
lappend out "12.2 [file size $filedst]"
file delete -force $dir

# zlib-8.16：100000 不可压 token 经 gzip push + buffering none 写文件。
set largeData {}
for {set i 0; expr {srand(1)}} {$i < 100000} {incr i} {
    append largeData [lindex "a b c d e f g h i j k l m n o p" \
        [expr {int(16*rand())}]]
}
set dir [file join [file tempdir] rtcl-zlib-layout-[pid]-gz]
file mkdir $dir
set file [file join $dir test.gz]
set f [open $file wb]
fconfigure $f -buffering none
zlib push gzip $f
puts -nonewline $f $largeData
close $f
lappend out "8.16 [file size $file]"
file delete -force $dir

puts [join $out \n]
