# N2/util 钉形：binary format 整数域的宽位提取 = TclGetWideBitsFromObj
# （tclObj.c:3108——out-of-i64 不报错，取低 64 位；负 bignum 位样取反；
# double 拒绝。util.test 10.x convertDouble 族的根，2026-12-14）。
# 逐字节（h* 小写十六进制）钉 oracle。
foreach v {0x8000000000000000 0xffffffffffffffff 0x7fffffffffffffff \
           0x10000000000000000 0x123456789abcdef0 -1 -9223372036854775808 \
           -18446744073709551617 4294967296} {
    set code [catch {binary format w $v} r]
    if {$code == 0} { binary scan $r h* hx; set r $hx }
    puts "w:$v|$code|$r"
}
# 全域同律（i/I/n/s/S/t/c 各域低 64 位再截域宽）
set code [catch {binary format i 0x123456789abcdef0} r]
binary scan $r h* hx; puts "i:$code|$hx"
set code [catch {binary format s 0x123456789abcdef0} r]
binary scan $r h* hx; puts "s:$code|$hx"
set code [catch {binary format c 0x123456789abcdef0} r]
binary scan $r h* hx; puts "c:$code|$hx"
set code [catch {binary format W -1} r]
binary scan $r h* hx; puts "W-neg:$code|$hx"
# double 拒绝（oracle expected integer 同文）
set code [catch {binary format w 1.5} r opts]
puts "double:$code|$r"
# 非整数串拒绝
set code [catch {binary format w gorp} r]
puts "gorp:$code|$r"
# convertDouble 同形（util.test 的实际载荷：format w + scan d）
proc convertDouble { x } {
    binary scan [binary format w $x] d result
    return $result
}
foreach hx {0x8000000000000000 0x7ef754e31cd072da 0x3ff0000000000000 0x0000000000000001} {
    puts "cd:[convertDouble $hx]"
}
