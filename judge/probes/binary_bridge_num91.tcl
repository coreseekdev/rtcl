# binary_bridge_num91 — binary 数值格式对孤立代理桥字符的数值面（S 轮记录
# (c) 的钉形，2026-12-14 Tcl 9.1.0 oracle 逐字节核对）。
#
# oracle 语义：概念字符串是码点序列——桥字符（孤立代理 U+D800..U+DFFF 的
# rtcl 内部平移 E000..E7FF）的**数值读**一律取原代理码点：
# - direct `binary format w/s/i/c/n/m` 收整数参数：桥字符**不是**整数
#   （oracle 报 expected integer but got "<代理字符>"——错误消息内嵌代理
#   字符本身，探针经 scrub 逐字节钉形）；
# - scan %c 链（取桥字符码点的唯一数值路径）：w/s/i/c/n/m 的输出字节形
#   = 原代理码点（55613 = 0xD93D → 3dd9...）；
# - binary format a* 低字节截断（0x3D）与 encode hex 的 >0xFF 报错（报
#   **原码点** 0xd93d）；
# - 真实 PUA（\uE000..\uE7FF 原字面）与桥区的区分面：oracle WTF-8 内部
#   表示可区分（scan "\uE000" %c = 57344），rtcl 平移桥的固有代价下
#   **不在本探针钉形**（映射固有代价，ARCH-TODO 记录；rep 层 P3 重表
#   示后 reopen）。
# 输出只打 ASCII（scrub 桥字符；oracle 写孤立代理到 stdout 本身报
# invalid multibyte——通道写面归 chan）。
proc scrub {s} { string map [list "\uD93D" "<D93D>"] $s }
proc t {label script} { set c [catch {uplevel 1 $script} r]; puts "$label|$c|[scrub [string range $r 0 70]]" }
set CH "\uD93D"
# direct 数值格式：桥字符非整数（错误消息面，内嵌字符 scrub 后逐字节）
t fmtW {binary format w $CH}
t fmtS {binary format s $CH}
t fmtI {binary format i $CH}
t fmtC {binary format c $CH}
t fmtN {binary format n $CH}
t fmtM {binary format m $CH}
# scan %c 链：桥字符码点 → w/s/i/c/n/m 输出字节形（oracle 语义 = 代理码点）
t scanW {binary encode hex [binary format w [scan $CH %c]]}
t scanS {binary encode hex [binary format s [scan $CH %c]]}
t scanI {binary encode hex [binary format i [scan $CH %c]]}
t scanC {binary encode hex [binary format c [scan $CH %c]]}
t scanN {binary encode hex [binary format n [scan $CH %c]]}
t scanM {binary encode hex [binary format m [scan $CH %c]]}
t scanWList {binary encode hex [binary format w* [list [scan $CH %c] [scan "\uD800" %c]]]}
t scanCVal {scan $CH %c}
t scanD800 {scan "\uD800" %c}
t scanDFFF {scan "\uDFFF" %c}
# a* 低字节截断（0xD93D & 0xFF = 3d）
t aLowByte {binary encode hex [binary format a* $CH]}
t aLowByteMix {binary encode hex [binary format a* "a${CH}b"]}
t aIndex {binary encode hex [binary format a1 [string index $CH 0]]}
# encode hex/base64/uuencode：>0xFF 报原码点（0xd93d，不是桥值 0xe73d）
t hexSur {binary encode hex $CH}
t hexSurMix {binary encode hex "a\uD93Db"}
t b64Sur {binary encode base64 $CH}
t uuSur {binary encode uuencode $CH}
# 桥字符进 b/B/H/h 字段：非二进制/hex 串报错（消息 scrub 逐字节）
t fmtB {binary format b4 $CH}
t fmtH {binary format H* $CH}
# scan 方向：桥字符所在串的字节视图（a 字段往返恒等）
t scanRound {binary scan [binary format a* $CH] a v; expr {$v eq $CH}}
t scanWback {binary scan [binary format w 55613] w v; set v}
# 大代理码点数值字节形（w = 8 字节 LE）
t wFull {binary encode hex [binary format w 0xD93D]}
t sFull {binary encode hex [binary format s 0xD93D]}
t iFull {binary encode hex [binary format i 0xD93D]}
