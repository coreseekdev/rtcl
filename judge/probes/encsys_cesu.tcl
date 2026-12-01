# encsys 批钉形 6：cesu-8（oracle 逐字实测 2026-12-01）：>U+FFFF 出
# 代理对两段 3 字节（😀 → eda0bdedb880）；BMP 形同 UTF-8；NUL 直映
# （00 ↔ \0）；4 字节序列拒收（f0… → index 0 '\xF0'）；截断报首字节
# （eda0 → index 0 '\xED'）；孤高代理后随非低半报该处字节（eda0bd41 →
# index 3 '\x41'）。尾部孤高代理（无后随字节）oracle 读越界垃圾字节
# （实测 26/0F/9B/F8 跨轮漂移）——不可对钉面，本钉形不含该输入。
proc p {lbl script} {
    set ::errorCode NONE
    set c [catch {uplevel 1 $script} r]
    puts "$lbl|$c|$r|EC=$::errorCode"
}
set emb [encoding convertfrom utf-32le [binary format H* 00f60100]]
puts "enc-emb=[binary scan [encoding convertto cesu-8 $emb] H* h; set h]"
puts "enc-bmp=[binary scan [encoding convertto cesu-8 [encoding convertfrom shiftjis [binary format H* 93fa967b]]] H* h2; set h2]"
puts "enc-ascii=[binary scan [encoding convertto cesu-8 a] H* h3; set h3]"
puts "enc-nul=[binary scan [encoding convertto cesu-8 \\0] H* h4; set h4]"
puts "dec-emb=[scan [encoding convertfrom cesu-8 [binary format H* eda0bdedb880]] %c]"
puts "dec-bmp=[encoding convertfrom cesu-8 [binary format H* e8a880]]"
puts "dec-ascii=[encoding convertfrom cesu-8 [binary format H* 41]]"
p dec-nul {scan [encoding convertfrom cesu-8 [binary format H* 00]] %c}
p rej-4byte {encoding convertfrom cesu-8 [binary format H* f0908080]}
p trunc {encoding convertfrom cesu-8 [binary format H* eda0]}
p lone-then-char {encoding convertfrom cesu-8 [binary format H* eda0bd41]}
p msg {encoding convertfrom cesu-8 [binary format H* eda0bd41]}
# 通道层写读（cesu-8 emoji 写 → eda0bdedb880）。
set f [open /tmp/encsys_c8.txt w]
fconfigure $f -encoding cesu-8
puts -nonewline $f $emb
close $f
set f [open /tmp/encsys_c8.txt r]
fconfigure $f -encoding iso8859-1
puts "chan-hex=[binary encode hex [read $f]]"
close $f
