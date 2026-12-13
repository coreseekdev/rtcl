# string_rep_purity91 — 内部表示纯度面（string-4.16.0 机制族，
# 2026-12-13 Tcl 9.1.0 oracle 逐用例钉形，唯一新鲜字面量隔离）。
#
# 语义 = tclStringObj.c SetStringFromAny 位 + obj->bytes 生命周期：
# - char 级操作把主体转成 string 型（typePtr = tclStringType）：
#   index/length/range/first/last/wordend/wordstart/reverse/map/replace/
#   is*/append、以及带 match 变量/-inline/-indices 的 regexp（无论命中）。
# - 字节级操作不转型：match/trim 族/case 族/split/equal/compare/
#   expr eq/format/scan/无变量 regexp。
# - 无字节表示态（obj->bytes == NULL）：regexp match 变量（string 0）、
#   string map 结果（string 0）；string replace 结果仅当主体已 string 型。
# - 字节落地（回 string 1）由字节级读触发：compare/equal/trim 族/case 族。
# - char 级读不落地：index/length/range/first(针与主体皆不)/match/format。
# 每用例独立字面量（编译字面量共享会跨用例污染）。
proc poke v {set r [::tcl::unsupported::representation $v]; list [lindex $r 3] [string match {*, string representation "*"} $r]}
proc t {label script} { set c [catch {uplevel 1 $script} r]; puts "$label|$c|$r" }
t fresh {set s aaa; poke $s}
# ── 主体转型面 ──
t indexSubj {set s bbb; string index $s 0; poke $s}
t lenSubj {set s ccc; string length $s; poke $s}
t rangeSubj {set s ddd; string range $s 1 2; poke $s}
t firstSubj {set s eee; string first e $s; poke $s}
t lastSubj {set s fff; string last f $s; poke $s}
t wordendSubj {set s ggg; string wordend $s 0; poke $s}
t wordstartSubj {set s hhh; string wordstart $s 2; poke $s}
t revSubj {set s jjj; string reverse $s; poke $s}
t mapSubj {set s kkk; string map {k K} $s; poke $s}
t replSubj {set s lll; string replace $s 0 0 L; poke $s}
t isSubj {set s rrr; string is alpha $s; poke $s}
t appendSubj {set s ooo9; append s pp; poke $s}
t regVarSubj {set s yyy; regexp yy $s m; poke $s}
t regNoHitSubj {set s aaa1; regexp qqq $s m; poke $s}
t regInlineSubj {set s bbb2; regexp -inline bb $s; poke $s}
t regIdxSubj {set s ccc3; regexp -indices cc $s m; poke $s}
# ── 主体不转型面 ──
t matchSubj {set s iii; string match i* $s; poke $s}
t trimSubj {set s " mmm "; string trim $s; poke $s}
t upSubj {set s nnn; string toupper $s; poke $s}
t lowSubj {set s OOO; string tolower $s; poke $s}
t titleSubj {set s ppp; string totitle $s; poke $s}
t splitSubj {set s qqq; split $s q; poke $s}
t equalSubj {set s sss; string equal $s sss; poke $s}
t cmpSubj {set s ttt; string compare $s ttt; poke $s}
t eqExprSubj {set s uuu; expr {$s eq "uuu"}; poke $s}
t fmtSubj {set s vvv; format %s $s; poke $s}
t scanSubj {set s www; scan $s h%s t; poke $s}
t regNoVarSubj {set s xxx; regexp xx $s; poke $s}
# ── 结果表示面 ──
t idxRes {set s ddd4; set x [string index $s 0]; poke $x}
t rangeRes {set s eee5; set x [string range $s 1 2]; poke $x}
t mapRes {set s fff6; set x [string map {f F} $s]; poke $x}
t replRes {set s ggg7; set x [string replace $s 0 0 G]; poke $x}
t revRes {set s hhh8; set x [string reverse $s]; poke $x}
t repRes {set s iii9; set x [string repeat $s 2]; poke $x}
t trimRes {set s " jjj9 "; set x [string trim $s]; poke $x}
t upRes {set s kkk9; set x [string toupper $s]; poke $x}
t catRes {set s lll9; set x [string cat $s wo]; poke $x}
t totitleRes {set s mmm9; set x [string totitle $s]; poke $x}
t splitRes {set s nnn9; set x [split $s n]; poke $x}
# ── match 变量生命周期（4.16 本体 + 相邻字节落地位）──
t regVarPoke {set s hello; regexp ll $s m; list [poke $s] [poke $m]}
t regVarM2 {set s qqq; regexp (q)(q) $s m1 m2; list [poke $m1] [poke $m2]}
t regVarAll {set s www1; regexp -all ww $s m; poke $m}
t thenFirst {set s hello1; regexp ll $s m; string first $m $s; poke $m}
t thenIndex {set s hello2; regexp ll $s m; string index $m 0; poke $m}
t thenLen {set s hello3; regexp ll $s m; string length $m; poke $m}
t thenMatch {set s hello4; regexp ll $s m; string match l* $m; poke $m}
t thenFmt {set s hello5; regexp ll $s m; format %s $m; poke $m}
t thenIs {set s hello6; regexp ll $s m; string is alpha $m; poke $m}
t thenCmp {set s hello7; regexp ll $s m; string compare $m ll; poke $m}
t thenEqual {set s hello8; regexp ll $s m; string equal $m ll; poke $m}
t thenTrim {set s hello9; regexp ll $s m; string trim $m; poke $m}
t thenUp {set s helloa; regexp ll $s m; string toupper $m; poke $m}
t thenRangeSubj {set s hellob; regexp ll $s m; string range $m 0 1; poke $m}
