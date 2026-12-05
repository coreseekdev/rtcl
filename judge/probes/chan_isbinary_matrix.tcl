# chan isbinary 判据矩阵（ARCH-TODO E6，2026-12-05 源移植守卫）：
# tclIO.c:7593 TclChanIsBinary —— encoding binary && 无输入 EOF 字符
# &&（不可读 || 输入翻译 LF）&&（不可写 || 输出翻译 LF）。此前 rtcl
# 恒 "0"（oracle 对 binary 通道返 1 当场证伪）。另钉 -encoding binary
# 的 9.1 除名错形与通道缺席/arity 文案。
set p /tmp/x.bin; set w [open $p wb]; puts -nonewline $w [binary format H* 00ff01fe]; close $w
set b [open $p r]; puts "r:[chan isbinary $b]"; close $b
set b [open $p rb]; puts "rb:[chan isbinary $b]"; close $b
set b [open $p r]; fconfigure $b -translation binary; puts "r+trbin:[chan isbinary $b]"; close $b
set b [open $p w]; puts "w:[chan isbinary $b]"; close $b
catch {set b [open $p r]; fconfigure $b -encoding binary} m; puts "encbin:$m"; catch {close $b}
puts "stdout:[chan isbinary stdout]"
set b [open $p r]; fconfigure $b -translation cr; puts "cr:[chan isbinary $b]"; close $b
set b [open $p wb]; puts "wb:[chan isbinary $b]"; close $b
catch {chan isbinary nosuchchan} m; puts "nf:$m"
catch {chan isbinary} m; puts "arity:$m"
file delete $p
