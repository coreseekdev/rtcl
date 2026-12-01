# encsys 批钉形 2：encoding system 查询/改设面（oracle 逐字实测
# 2026-12-01，tclsh9.1）。改设作用域：convertfrom/convertto 缺省编码随
# 之；**新建**通道捕获新值；既有通道（含 stdout/stderr）不变；{}
# 重置回 tcl 固定兜底 iso8859-1（与 locale 推导值无关——C.utf8 窗下
# 启动 utf-8、重置 iso8859-1 实测）。错误面：unknown encoding +
# EC TCL LOOKUP ENCODING、wrong # args 用语 "?encoding?"。convertfrom/
# convertto 的 9.1 双形（缺省编码 = 系统编码）。emoji 经 utf-32le
# 反解构造（rtcl 解析器无 \U 面，语料面归档）。
puts "sys0=[encoding system]"
puts "stdout0=[fconfigure stdout -encoding]"
# 改设 shiftjis：查询 + 缺省 convertfrom/convertto + 新通道捕获。
encoding system shiftjis
puts "sys1=[encoding system]"
puts "cf-def=[encoding convertfrom [binary format H* 93fa967b]]"
puts "ct-def=[binary scan [encoding convertto [encoding convertfrom [binary format H* 93fa967b]]] H* h; set h]"
set f [open /tmp/encsys_s1.txt w]
puts "chan-new=[fconfigure $f -encoding]"
close $f
set f [open /tmp/encsys_s1.txt w]
fconfigure $f -encoding shiftjis
puts -nonewline $f [encoding convertfrom [binary format H* 93fa967b]]
close $f
set f [open /tmp/encsys_s1.txt r]
fconfigure $f -encoding iso8859-1
puts "file-bytes=[binary encode hex [read $f]]"
close $f
puts "stdout-stays=[fconfigure stdout -encoding]"
# 显式名仍可用。
puts "ct-explicit=[binary scan [encoding convertto utf-8 a] H* h2; set h2]"
# {} 重置 → iso8859-1 固定兜底。
encoding system {}
puts "reset=[encoding system]"
# 错误面。
puts [catch {encoding system nosuch} r1]; puts "$r1|EC=$::errorCode"
puts [catch {encoding system UTF-8} r2]; puts "$r2|EC=$::errorCode"
puts [catch {encoding system a b} r3]; puts "$r3|EC=$::errorCode"
# convertfrom/to 双形与选项错形（oracle 钉形）。
puts [catch {encoding convertfrom} r4]; puts "$r4"
puts [catch {encoding convertfrom a b c} r5]; puts "$r5|EC=$::errorCode"
puts [catch {encoding convertfrom -x y} r6]; puts "$r6|EC=$::errorCode"
puts "single-dash=[encoding convertfrom -x]"
puts "back=[encoding system utf-8; encoding system]"
# utf-8 缺省往返（改回后）。
set emb [encoding convertfrom utf-32le [binary format H* 00f60100]]
puts "emb-len=[string length $emb]"
puts "ct-u8=[binary scan [encoding convertto utf-8 $emb] H* h3; set h3]"
