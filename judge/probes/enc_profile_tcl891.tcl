# enc_profile_tcl891 — encoding convertto/convertfrom -profile 面（S 轮记录
# (f)「-profile tcl8 孤立代理接受面」，2026-12-14 Tcl 9.1.0 oracle 逐字节钉形）。
#
# oracle 机制（tclEncoding.c profiles + tclCmdAH.c EncodingConvertParseOptions）：
# - 三轮廓 strict/replace/tcl8（字母序错误消息）；-profile/-failindex 在
#   encoding 名之前；-failindex 收变量 → 转换错误**不报错**、返回已转换
#   前缀并把失败位（字节/字符 index）写变量，成功写 -1。
# - tcl8 轮廓 = tcl 8 内部表示兼容：**孤立代理合法**——encode（utf-8）
#   出 3 字节字面形（D93D → eda4bd）、decode 收代理形 3 字节序列为孤立
#   代理字符（不成对合成——utf-8 的三字节形各自独立）；非法字节 →
#   cp1252 表字节字符（80 → € 8364、81/8D/8F/90/9D 越表落原字节）；
#   C0 80 → NUL；截断尾 → 首字节字符。
# - replace 轮廓：非法解码单位 → U+FFFD（utf-8 按**完整非法序列**一个
#   FFFD：代理形 3 字节 = 1 个、C0 80 = 1 个；真截断/越窗字节各自出
#   FFFD）；encode 孤立代理 → efbfbd；表编码不可编码 → '?'。
# - utf-16/ucs-2/utf-32 族：tcl8 孤立代理半单元原样进出（3dd9）、代理
#   **对照常合成**、replace 出 FFFD 单元；utf-32 越域单元 tcl8 → FFFD。
# - cesu-8：代理在**三轮廓**均合法编码（61eda4bd62）；decode tcl8 代理
#   对合成（6 字节 → 1 字符）、孤立代理形 → 孤立代理字符；4 字节序列
#   tcl8 → 字符本身、replace/strict → 报错/FFFD。
# - strict = 既有钉形（unexpected character/byte sequence …）不回退。
# 输出只打 ASCII（scrub 代理字符与 U+FFFD）。
proc scrub {s} { string map [list "\uD93D" "<D93D>" "\uFFFD" "<FFFD>" "\uD83D" "<D83D>" "\xDE02" "<DE02>"] $s }
proc t {label script} { set c [catch {uplevel 1 $script} r]; puts "$label|$c|[scrub [string range $r 0 150]]" }
# ── 选项面 ──
t badProf {encoding convertto -profile nosuch utf-8 a}
t profLast {encoding convertto -profile tcl8 -profile replace utf-8 a}
t profNoVal {encoding convertto -profile utf-8 a}
t failNoVar {encoding convertto -failindex utf-8 a}
t optOrder {encoding convertto utf-8 -profile strict a}
t badOpt {encoding convertto -bogus utf-8 a}
t profilesCmd {encoding profiles}
# ── utf-8 encode：孤立代理三轮廓 ──
t eStrict {binary encode hex [encoding convertto -profile strict utf-8 "\uD93D"]}
t eReplace {binary encode hex [encoding convertto -profile replace utf-8 "\uD93D"]}
t eTcl8 {binary encode hex [encoding convertto -profile tcl8 utf-8 "\uD93D"]}
t eTcl8Mix {binary encode hex [encoding convertto -profile tcl8 utf-8 "a\uD83Db"]}
t eReplaceMix {binary encode hex [encoding convertto -profile replace utf-8 "a\uD83Db"]}
t eTcl8Ast {binary encode hex [encoding convertto -profile tcl8 utf-8 "\U0001F602"]}
t eRound8 {binary encode hex [encoding convertto -profile tcl8 utf-8 [encoding convertfrom -profile tcl8 utf-8 "\xED\xA4\xBD"]]}
# ── utf-8 decode：代理形 3 字节（D93D = EDA4BD）三轮廓 ──
t dStrict {encoding convertfrom -profile strict utf-8 "\xED\xA4\xBD"}
t dTcl8sc {scan [encoding convertfrom -profile tcl8 utf-8 "\xED\xA4\xBD"] %c}
t dTcl8len {string length [encoding convertfrom -profile tcl8 utf-8 "\xED\xA4\xBD"]}
t dRepLen {string length [encoding convertfrom -profile replace utf-8 "\xED\xA4\xBD"]}
t dTcl8Pair {string length [encoding convertfrom -profile tcl8 utf-8 "\xED\xA0\xBD\xED\xB8\x82"]}
t dTcl8Pair2 {scan [string index [encoding convertfrom -profile tcl8 utf-8 "\xED\xA0\xBD\xED\xB8\x82"] 1] %c}
t dRepPair {string length [encoding convertfrom -profile replace utf-8 "\xED\xA0\xBD\xED\xB8\x82"]}
t dRepPairSc {scan [encoding convertfrom -profile replace utf-8 "\xED\xA0\xBD\xED\xB8\x82"] %c}
t dStrPair {encoding convertfrom -profile strict utf-8 "\xED\xA0\xBD\xED\xB8\x82"}
t dRepTrunc {string length [encoding convertfrom -profile replace utf-8 "\xED\xA4"]}
# ── utf-8 decode：非法字节/截断三轮廓 ──
t iStrict {encoding convertfrom -profile strict utf-8 "\xFF"}
t iScT8 {scan [encoding convertfrom -profile tcl8 utf-8 [binary format H2 FF]] %c}
t iScT8_80 {scan [encoding convertfrom -profile tcl8 utf-8 [binary format H2 80]] %c}
t iScT8_81 {scan [encoding convertfrom -profile tcl8 utf-8 [binary format H2 81]] %c}
t iScT8_98 {scan [encoding convertfrom -profile tcl8 utf-8 [binary format H2 98]] %c}
t iScT8_9F {scan [encoding convertfrom -profile tcl8 utf-8 [binary format H2 9F]] %c}
t iLenT8 {string length [encoding convertfrom -profile tcl8 utf-8 "\xC1\x80"]}
t c0Strict {encoding convertfrom -profile strict utf-8 "\xC0\x80"}
t c0Tcl8 {scan [encoding convertfrom -profile tcl8 utf-8 "\xC0\x80"] %c}
t c0RepLen {string length [encoding convertfrom -profile replace utf-8 "\xC0\x80"]}
t trStrict {encoding convertfrom -profile strict utf-8 "\xE0\x80"}
t trTcl8 {scan [encoding convertfrom -profile tcl8 utf-8 "\xE0\x80"] %c}
t trRepLen {string length [encoding convertfrom -profile replace utf-8 "\xE0\x80"]}
t winTcl8 {string length [encoding convertfrom -profile tcl8 utf-8 "\xE0\x80\x80"]}
t winRepLen {string length [encoding convertfrom -profile replace utf-8 "\xE0\x80\x80"]}
t okWin {scan [encoding convertfrom -profile tcl8 utf-8 "\xE0\xA0\x80"] %c}
t astAll {scan [encoding convertfrom -profile tcl8 utf-8 "\xF0\x9F\x98\x82"] %c}
# ── utf-16 / ucs-2 / utf-32 族 ──
t u16encT8 {binary encode hex [encoding convertto -profile tcl8 utf-16 "\uD93D"]}
t u16encRep {binary encode hex [encoding convertto -profile replace utf-16 "\uD93D"]}
t u16encSt {encoding convertto -profile strict utf-16 "\uD93D"}
t u16encT8Ast {binary encode hex [encoding convertto -profile tcl8 utf-16 "\U0001F602"]}
t ucs2encT8 {binary encode hex [encoding convertto -profile tcl8 ucs-2 "\uD93D"]}
t u32encT8 {binary encode hex [encoding convertto -profile tcl8 utf-32 "\uD93D"]}
t u32encRep {binary encode hex [encoding convertto -profile replace utf-32 "\uD93D"]}
t u16dT8 {scan [encoding convertfrom -profile tcl8 utf-16 "\x3D\xD9"] %c}
t u16dRep {scan [encoding convertfrom -profile replace utf-16 "\x3D\xD9"] %c}
t u16dSt {encoding convertfrom -profile strict utf-16 "\x3D\xD9"}
t u16pairT8 {string length [encoding convertfrom -profile tcl8 utf-16le "\x3D\xD8\x02\xDE"]}
t u16pairT8sc {scan [encoding convertfrom -profile tcl8 utf-16le "\x3D\xD8\x02\xDE"] %c}
t u16pairRep {string length [encoding convertfrom -profile replace utf-16le "\x3D\xD8\x02\xDE"]}
t u16lowT8 {scan [encoding convertfrom -profile tcl8 utf-16le "\x00\xDC"] %c}
t u16mixT8 {string length [encoding convertfrom -profile tcl8 utf-16le "\x3D\xD8\x41\x00"]}
t u16oddT8 {scan [encoding convertfrom -profile tcl8 utf-16le "\x41"] %c}
t u16oddRep {scan [encoding convertfrom -profile replace utf-16le "\x41"] %c}
t u16oddSt {encoding convertfrom -profile strict utf-16le "\x41"}
t u2dT8 {scan [encoding convertfrom -profile tcl8 ucs-2 "\x3D\xD9"] %c}
t u2lowT8 {scan [encoding convertfrom -profile tcl8 ucs-2be "\xDC\x00"] %c}
t u32dT8 {scan [encoding convertfrom -profile tcl8 utf-32 "\x3D\xD9\x00\x00"] %c}
t u32invT8 {scan [encoding convertfrom -profile tcl8 utf-32le "\x00\x00\x11\x00"] %c}
t u32invRep {string length [encoding convertfrom -profile replace utf-32le "\x00\x00\x11\x00"]}
t u32oddT8 {scan [encoding convertfrom -profile tcl8 utf-32le "\x41\x00\x00"] %c}
# ── cesu-8：三轮廓代理合法 + decode 合成面 ──
t cesuT8 {binary encode hex [encoding convertto -profile tcl8 cesu-8 "a\uD93Db"]}
t cesuSt {binary encode hex [encoding convertto -profile strict cesu-8 "a\uD93Db"]}
t cesuRep {binary encode hex [encoding convertto -profile replace cesu-8 "a\uD93Db"]}
t cesuDT8 {scan [encoding convertfrom -profile tcl8 cesu-8 "\xED\xA4\xBD"] %c}
# 孤立高代理形**尾部**（无后随字节）的 strict cesu decode：oracle 读越
# 界垃圾字节（同脚本两次实测 '\x00' / '\xCB' 各现）——不可钉形（既有
# DIVERGENCES 记录面，rtcl 钉 index 同位），不在本探针。
t cesuDStTr {catch {encoding convertfrom -profile strict cesu-8 "\xED\xA4\xBD"} r; expr {[string range $r 0 34] eq "unexpected byte sequence starting"}}
t cesuPairT8 {string length [encoding convertfrom -profile tcl8 cesu-8 "\xED\xA0\xBD\xED\xB8\x82"]}
t cesuPairT8sc {scan [encoding convertfrom -profile tcl8 cesu-8 "\xED\xA0\xBD\xED\xB8\x82"] %c}
t cesuPairRep {string length [encoding convertfrom -profile replace cesu-8 "\xED\xA0\xBD\xED\xB8\x82"]}
t cesu4T8 {scan [encoding convertfrom -profile tcl8 cesu-8 "\xF0\x9F\x98\x80"] %c}
t cesu4St {encoding convertfrom -profile strict cesu-8 "\xF0\x9F\x98\x80"}
t cesuTrT8 {list [string length [encoding convertfrom -profile tcl8 cesu-8 "\xED\xA4"]] [scan [string index [encoding convertfrom -profile tcl8 cesu-8 "\xED\xA4"] 0] %c]}
# ── ascii / iso8859-1（表编码）─
t ascT8 {binary encode hex [encoding convertto -profile tcl8 ascii "\uD93D"]}
t ascRep {binary encode hex [encoding convertto -profile replace ascii "\uD93D"]}
t ascSt {encoding convertto -profile strict ascii "\uD93D"}
t isoT8 {binary encode hex [encoding convertto -profile tcl8 iso8859-1 "\uD93D"]}
t isoRep {binary encode hex [encoding convertto -profile replace iso8859-1 "\uD93D"]}
t isoSt {encoding convertto -profile strict iso8859-1 "\uD93D"}
t isoEurT8 {binary encode hex [encoding convertto -profile tcl8 iso8859-1 "\u20AC"]}
t isoEurSt {encoding convertto -profile strict iso8859-1 "\u20AC"}
t isoDecT8 {scan [encoding convertfrom -profile tcl8 iso8859-1 [binary format H2 E9]] %c}
# ── -failindex 面 ──
t fiDecT8 {set v -1; set r [encoding convertfrom -profile tcl8 -failindex v utf-8 [binary format H2 FF]]; list [scan $r %c] $v}
t fiDecSt {set v -1; set r [encoding convertfrom -profile strict -failindex v utf-8 [binary format H2 FF]]; list [string length $r] $v}
t fiDecPart {set v x; set r [encoding convertfrom -profile strict -failindex v utf-8 "ab\xFFcd"]; list $r $v}
t fiEncPart {set v x; set r [encoding convertto -profile strict -failindex v iso8859-1 "ab\u20ACcd"]; list $r $v}
t fiEncT8 {set v -1; set r [encoding convertto -profile tcl8 -failindex v utf-8 "a\uD93Db"]; list [binary encode hex $r] $v}
t fiEncSt {set v -1; set r [encoding convertto -profile strict -failindex v utf-8 "a\uD93Db"]; list [string length $r] $v}
t fiIsoT8 {set v -1; set r [encoding convertto -profile tcl8 -failindex v iso8859-1 "\u20AC"]; list $r $v}
t fiIsoSur {set v -1; set r [encoding convertto -profile tcl8 -failindex v iso8859-1 "a\uD93Db"]; list [string length $r] $v}
