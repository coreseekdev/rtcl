# string_surrogate_lone91 — 孤立代理字符身份面（string-21.23/24/25 机制族，
# 2026-12-13 Tcl 9.1.0 oracle 逐字节钉形）。
#
# oracle 语义：概念字符串是码点序列，`\uD800-\uDFFF` 各自为**独立字符**——
# 不合并成对（`string length "\uD83D\uDE02"` = 2）、不折叠 U+FFFD（孤立
# 代理互不相等、与 U+FFFD 不等）。rtcl 内部以 +0x800 平移（E000..E7FF）
# 保持双射与序（string compare 的全部 oracle 序关系逐条钉死）。
# 探针只打印 ASCII（oracle 写孤立代理到 stdout 本身就报 invalid multibyte
# ——通道写面归 chan，不在本探针钉形）。
proc t {label script} { set c [catch {uplevel 1 $script} r]; puts "$label|$c|$r" }
# 长度：对不合并、各自成字符
t lenPair {string length "\uD83D\uDE02"}
t lenMixed {string length "\uD83D\uDE02Hi"}
t lenLone {string length "\uD93D"}
# 相等性：不合并、不折叠 FFFD
t eqSelf {expr {"\uD93D" eq "\uD93D"}}
t neHighLow {expr {"\uD93D" ne "\uD83D"}}
t neFFFD {expr {"\uD93D" ne "\uFFFD"}}
t neHighVsLow {expr {"\uD83D" ne "\uDE02"}}
t nePairVsAstral {expr {"\uD83D\uDE02" ne "\U0001F602"}}
t neDiffPair {expr {"\uD93D\uDE02" ne "\uD83D\uDE02"}}
t eqUForm {expr {"\UD842" eq "\uD842"}}
# trim 族：孤立代理 trimset 不匹配代理对字面量（21.23/24/25 本体）
t trimLone {expr {[string trim "\uD83D\uDE02Hello world!\uD83D\uDE02" "\uD93D"] eq "\uD83D\uDE02Hello world!\uD83D\uDE02"}}
t trimleftLone2 {expr {[string trimleft "\uD83D\uDE02Hello world!\uD83D\uDE02" "\uD93D\uDE02"] eq "\uD83D\uDE02Hello world!\uD83D\uDE02"}}
t trimrightLone {expr {[string trimright "\uD83D\uDE02Hello world!\uD83D\uDE02" "\uD93D"] eq "\uD83D\uDE02Hello world!\uD83D\uDE02"}}
t trimPair {expr {[string trim "\uD83D\uDE02Hello world!\uD83D\uDE02" "\uD83D\uDE02"] eq "Hello world!"}}
t firstLone {string first "\uD93D" "\uD83D\uDE02x"}
t firstPair {string first "\uD83D\uDE02" "\uD83D\uDE02x"}
# index/range/reverse/map：字符级恒等
t idxEq {expr {[string index "\uD93Dz" 0] eq "\uD93D"}}
t rangeEq {expr {[string range "\uD83D\uDE02z" 0 1] eq "\uD83D\uDE02"}}
t revEq {expr {[string reverse "\u0444bulb\uD83D\uDE02"] eq "\uDE02\uD83Dblub\u0444"}}
t mapEq {expr {[string map {"\uD93D" X} "a\uD93Db"] eq "aXb"}}
# case 族：无大小写数据 → 原样通过
t upperEq {expr {[string toupper "\uD83D\uDE02H"] eq "\uD83D\uDE02H"}}
t lowerEq {expr {[string tolower "\uD93D"] eq "\uD93D"}}
# wordend：孤立代理（Cs）非 word 字符（E000..E7FF PUA 亦非——同判）
t wordendSur {string wordend "\uD93Dx" 0}
# string compare 序：oracle 全部实测（纯串字节路径 = WTF-8 序）
t cmpTwoSur {string compare "\uD800" "\uDBFF"}
t cmpSurVsFFFD {string compare "\uD800" "\uFFFD"}
t cmpSurVsAstral {string compare "\uD800" "\U00010000"}
t cmpSurVsD7FF {string compare "\uD800" "\uD7FF"}
t cmpSurSelf {string compare "\uD800" "\uD800"}
t cmpLowVsSur {string compare "\uD7FF" "\uD800"}
# format %c 往返恒等（码点 → 同一字符）
t fmtCEq {expr {[format %c 0xD93D] eq "\uD93D"}}
# scan %c 码点回读（oracle 55613 = 0xD93D）
t scanC {scan "\uD93D" %c}
# binary format a* 低字节截断（0xD93D & 0xFF = 3d）
t binALowByte {binary encode hex [binary format a* "\uD93D"]}
# binary encode hex：码点 > 0xFF 报错，报**原**码点（映射回后）
t hexSur {binary encode hex "\uD93D"}
t hexSurMixed {binary encode hex "a\uD93Db"}
# encoding convertto：任何目标编码都在孤立代理上报错（消息/EC 钉形）
t encU8 {encoding convertto utf-8 "\uD93D"}
t encU8Mixed {encoding convertto utf-8 "a\uD93Db"}
t encU16 {encoding convertto utf-16 "\uD93D"}
t encU8Pair {encoding convertto utf-8 "\uD83D\uDE02"}
# cesu-8 例外面（encoding-15.19/20 钉形）：孤立代理合法编码 3 字节，
# 两独立字符不成对合成
t encCesuLone {encoding convertto cesu-8 "\uD800"}
t encCesuPair {encoding convertto cesu-8 "\uD83D\uDE02"}
t encCesuNorm {encoding convertto cesu-8 "\u4E4E"}
# string is：孤立代理（Cs）与 PUA（Co）同判——全类 0
t isAlpha {string is alpha "\uD93D"}
t isGraph {string is graph "\uD93D"}
t isControl {string is control "\uD93D"}
# regexp 面同一恒等律：模式 \uDxxx 与主体桥字符同源（oracle 全 1）
t reMatch {regexp {\uD93D} "\uD93Dx"}
t reMatchPair {regexp {\uD83D\uDE02} "a\uD83D\uDE02b"}
t reClass {regexp {[\uD800-\uDFFF]} "\uD93D"}
t reSub {regsub {\uD93D} "\uD93Dx" Y r; set r}
t reNorm {regexp {(?:\uD93D)} "\uD93D"}
t reNoMatch {regexp {\uD93D} "\uD83Dx"}
