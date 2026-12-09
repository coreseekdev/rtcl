# io.test A-face: tclIO.c Write() 输出阶段机——stage 缓冲（bufSize 容量）、
# 满即隐式冲刷、EOL 展开跨界溢出（savedLF 面）、line 冲刷判据
# （needNlFlush/CheckFlush 单点）。逐项钉 io-2.2/2.3/2.4/3.2/4.4/5.2/5.3。
# 文件内容走 hex 输出（字节级对比，终端不可见 \r 不逃检）。
proc hexcontents {f} {
    set h [open $f r]
    fconfigure $h -translation binary
    set s [read $h]
    close $h
    return [binary encode hex $s]
}
set t /tmp/rtcl_probe_outstage.bin
file delete $t

# io-2.2 (WriteBytes savedLF>0): \r\n 展开跨 bufSize 边界——\r 在本块，
# \n 挪下一块开头；满 16 即隐式冲刷（putS 途中文件=16 字节）。
set f [open $t w]
fconfigure $f -translation binary -buffersize 16 -translation crlf
puts -nonewline $f "123456789012345\n12"
set x [list [hexcontents $t]]
close $f
lappend x [hexcontents $t]
puts "A22|$x"

# io-3.2 (WriteChars 同形，-encoding ascii)
set f [open $t w]
fconfigure $f -encoding ascii -buffersize 16 -translation crlf
puts -nonewline $f "123456789012345\n12"
set x [list [hexcontents $t]]
close $f
lappend x [hexcontents $t]
puts "A32|$x"

# io-2.4 (reset sawLF): line 冲刷判据——缓冲满 16 的隐式冲刷带走了含
# \n 的块 → needNlFlush 清零 → puts 尾不再冲（文件停在 16 字节）。
set f [open $t w]
fconfigure $f -translation binary -buffering line -buffersize 16
puts -nonewline $f "abcdefg\nhijklmnopqrstuvwxyz"
set x [list [hexcontents $t]]
close $f
lappend x [hexcontents $t]
puts "A24|$x"

# io-4.4 (crlf 连续 \n): 第 5 个 \n 的 \r\n 展开跨界（\r 第 16 字节，
# \n 挪下块）；full 缓冲 puts 尾不冲。
set f [open $t w]
fconfigure $f -translation crlf -buffersize 16
puts -nonewline $f "1234567\n\n\n\n\nA"
set x [list [hexcontents $t]]
close $f
lappend x [hexcontents $t]
puts "A44|$x"

# io-5.2 (CheckFlush full): 20 字节入 16 缓冲——满块隐式冲刷，
# 尾 4 字节留 pending。
set f [open $t w]
fconfigure $f -buffersize 16
puts -nonewline $f "12345678901234567890"
set x [list [hexcontents $t]]
close $f
lappend x [hexcontents $t]
puts "A52|$x"

# io-5.3 (CheckFlush not line): line 缓冲无行界 → puts 不冲，文件空。
set f [open $t w]
fconfigure $f -buffering line
puts -nonewline $f "12345678901234567890"
set x [list [hexcontents $t]]
close $f
lappend x [hexcontents $t]
puts "A53|$x"

# io-2.3 (flush on line): line 缓冲 + 行界 → 全缓冲冲（\r\n12）。
set f [open $t w]
fconfigure $f -translation binary -buffering line -translation crlf
puts -nonewline $f "\n12"
set x [hexcontents $t]
close $f
puts "A23|$x"

# io-4.5 (crlf 展开跨界不丢字节): close 后全量在档。
set f [open $t w]
fconfigure $f -translation crlf -buffersize 12
puts -nonewline $f "12345678901\n456789012345678901234"
close $f
puts "A45|[hexcontents $t]"

# io-3.6 (多字节编码跨界): shiftjis ＡＢ 各 2 字节——14 ASCII + Ａ = 16
# 恰满块，Ｂ 挪下块（编码跨界 saved 面）。
set f [open $t w]
fconfigure $f -encoding shiftjis -buffersize 16
puts -nonewline $f "12345678901234\uFF21\uFF22"
set x [list [hexcontents $t]]
close $f
lappend x [hexcontents $t]
puts "A36|$x"
