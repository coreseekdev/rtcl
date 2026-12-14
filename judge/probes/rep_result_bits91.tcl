# rep_result_bits91 — 结果构造 rep 位面（S 轮 rep 纯度位延续，2026-12-14
# Tcl 9.1.0 oracle 逐用例钉形）：string insert 结果/主体、concat 结果、
# regexp -inline 匹配元素的结果构造位。
#
# oracle 机制（tclStringObj.c/tclUtil.c/tclCmdMZ.c）：
# - string insert 结果 = TclStringReplace 的 unicode 路径
#   （Tcl_NewUnicodeObj + append——string 型、obj->bytes == NULL）；
#   主体经 Tcl_GetCharLength 转 string 型（字节面保留）。
# - concat = Tcl_ConcatObj：全参数 canonical list（或空串）走 list 路径
#   （canonical list、无字节表示；首元素 '#' 起始只查**第二及之后**的
#   参数——首个 list 直接 copy）；否则串接字符串表示
#   （TclNewObj + Tcl_SetObjLength → SetStringFromAny → string 型 +
#   字节面）。全为非 canonical 空串时 result = 新空对象（字节面 =
#   tclEmptyString，pure + 有字节）。
# - regexp -inline 匹配元素 = Tcl_GetRange（主体经 regexp 引擎的
#   unicode 表示 → Tcl_NewUnicodeObj → string 型无字节）；空组元素 =
#   TclNewObj 空对象（oracle 实测 pure + 有字节）；-indices 元素 =
#   Tcl_NewListObj 2 元（canonical list 无字节）；无命中 = interp 结果
#   留空串（pure + 有字节）；结果列表 = canonical list（list 无字节）。
# 探针只打 ASCII（poke 取 lindex 3 类型词 + 字节面存在位——既有
# string_rep_purity91 同款）；每用例独立字面量（编译字面量共享会跨
# 用例污染）。
proc poke v {set r [::tcl::unsupported::representation $v]; list [lindex $r 3] [string match {*, string representation "*"} $r]}
proc t {label script} { set c [catch {uplevel 1 $script} r]; puts "$label|$c|$r" }
# ── string insert 结果面（unicode 构造 = string 型无字节）──
t insLitRes {set s [string insert "abc" 1 X]; poke $s}
t insVarRes {set v abd; set s [string insert $v 1 X]; poke $s}
t insUniRes {set s [string insert "\u00e9bc" 1 X]; poke $s}
t insZeroRes {set s [string insert "abc" 0 X]; poke $s}
t insEndRes {set s [string insert "abc" end X]; poke $s}
t insEmptyRes {set s [string insert "" 0 ""]; poke $s}
# insert 主体转型面（Tcl_GetCharLength → string 型 + 字节面保留）
t insSubj {set b ccc; string insert $b 1 X; poke $b}
t insSubj2 {set b ddd; string insert $b end Y; poke $b}
# ── concat 结果面 ──
t concatText {set s [concat a b c]; poke $s}
t concatOneVar {set x qqq; set s [concat $x]; poke $s}
t concatVars {set x rrr; set s [concat $x $x]; poke $s}
t concatMixed {set s [concat [list a] {b c}]; poke $s}
t concatBraced {set s [concat {a b} {c d}]; poke $s}
t concatZero {set s [concat]; poke $s}
t concatEmpty2 {set s [concat {} {}]; poke $s}
t concatEmpty1 {set s [concat {}]; poke $s}
# canonical list 路径 = canonical list、无字节表示
t concatLists {set l [list a b]; set s [concat $l $l]; poke $s}
t concatListEmpty {set l [list a b]; set s [concat $l {}]; poke $s}
t concatCanonOne {set s [concat [list a]]; poke $s}
# '#' 检查只作用于第二及之后的 list（首个直接 copy）
t concatHashFirst {set s [concat [list #a] [list b]]; poke $s}
t concatHashSecond {set s [concat [list a] [list #b]]; poke $s}
# ── regexp -inline 匹配元素面 ──
t inlElem {set r [regexp -inline (bb) "xxbbczz"]; poke [lindex $r 0]}
t inlElemG {set r [regexp -inline (b)(b) "yybbq"]; poke [lindex $r 1]}
t inlElemAll {set r [regexp -inline -all (b) "abba"]; poke [lindex $r 1]}
# 空组元素（z* 空匹配）：TclNewObj 空对象 → pure + 有字节（oracle 实测）
t inlElemEmpty {set r [regexp -inline (b)(z*) "qqbrr"]; poke [lindex $r 2]}
t inlElemEmptyMatch {set r [regexp -inline (b)(z*) "qqbrr"]; poke [lindex $r 1]}
# -indices 元素 = 2 元 canonical list
t inlElemIdx {set r [regexp -inline -indices (b)(b) "xxbbzz"]; poke [lindex $r 0]}
t inlElemIdx2 {set r [regexp -inline -indices (bb) "xxbbczz"]; poke [lindex $r 0]}
# 结果列表 = canonical list（list 无字节）
t inlWhole {set r [regexp -inline (b)(b) "yybbq"]; poke $r}
t inlWholeAll {set r [regexp -inline -all (b) "abba"]; poke $r}
# 无命中 = interp 结果留空串（pure + 有字节）
t inlNoHit {set r [regexp -inline zz "yybbq"]; poke $r}
# -inline 主体转型面（S 轮已钉，此处保持）
t inlSubj {set s aaa2; regexp -inline aa $s; poke $s}
