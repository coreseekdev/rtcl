# lseq_series91 — lseq arithseries 表示保真面（2026-12-15，Tcl 9.1.0
# oracle 逐用例钉形；lseq.test 18 失败收敛轮）：lseq 产 arithseries 内部
# 表示且消费族不 shimmer。
#
# oracle 机制（tclArithSeries.c/tclBasic.c）：
# - lseq 结果 = arithseries rep（Int: start/step wideint；Dbl: start/step
#   double + precision），元素/字符串惰性按需生成；len==0 也带 rep。
# - lrange = 子 Series（TclArithSeriesObjRange：新 start 同 step 同
#   precision）；空窗 = 裸空对象（无 rep）。
# - lassign = 前缀赋值 + 尾 Series（全取尽 = 裸空对象）。
# - lreverse = Series（start/step 换向，Dbl 经 ArithSeriesEndDbl 的
#   precision 取整）。
# - lassign/lsearch/lreverse/expr in/lmap/array for/join/lsort/lreplace/
#   concat/foreach 消费 Series 一律不 shimmer（representation 词 3 恒
#   arithseries）；lmap/lsort/lreplace 的**结果**是普通 list。
# - NaN 长度估计文案 = Tcl_PrintDouble 的 "NaN"（9.1.0 实测大写）；
#   ARITH DOMAIN 抬升码 = 三元列表（第三元带空格括起渲染）。
# 探针只打确定面（poke 取 representation 词 3 + 字节面存在位——
# rep_result_bits91 同款；指针/refcount 非确定不打）。
proc poke v {set r [::tcl::unsupported::representation $v]; list [lindex $r 3] [string match {*, string representation "*"} $r]}
proc t {label script} { set c [catch {uplevel 1 $script} r]; puts "$label|$c|$r" }
# ── lseq 结果 rep（含 len==0）──
t seqRep {set r [lseq 5]; poke $r}
# 字符串生成不 shimmer 类型（非空 sink 的 append 生成字节——oracle 同
# 形；空 sink 的 append 短路不物化是 oracle 的 TclStringAppendObj 优化，
# rtcl 落字节面，微差记账；string length 的 SetStringFromAny shimmer 是
# list 族既有分歧面，均不入本探针）。
t seqStr {set r [lseq 5]; set sink x; append sink $r; list [poke $r] $sink}
t seqNegCountDbl {set b [lseq 3.5 count -2]; list [poke $b] <$b>}
t seqEmptyInt {set e [lseq 0]; list [poke $e] [llength $e] <$e>}
t seqEmptyDbl {set e [lseq 0.0]; list [poke $e] [llength $e] <$e>}
t seqCount0 {set e [lseq 3 count 0]; list [poke $e] [llength $e]}
t seqNegCount {set e [lseq -15]; list [poke $e] [llength $e] <$e>}
# 读族不 shimmer：llength/lindex
t seqLenRead {set s [lseq 5]; llength $s; poke $s}
t seqIdxRead {set s [lseq 5]; lindex $s 2; poke $s}
# ── lrange：子 Series ──
t lrangeRep {set s [lrange [lseq 1 100] 10 20]; list [poke $s] $s}
t lrangeEmpty {set e [lrange [lseq 1 100] 20 10]; poke $e}
t lrangeDbl {set s [lrange [lseq 1.5 9.5] 2 end]; list [poke $s] $s}
t lrangeWhole {set s [lrange [lseq 5] 0 end]; list [poke $s] $s}
# ── lassign：尾 Series ──
t lassignTail {set r [lseq 15]; set r2 [lassign $r a b]; list [poke $r] $a $b [poke $r2]}
t lassignAll {set r [lseq 2]; set r2 [lassign $r a b]; list [poke $r] [poke $r2] <$r2>}
t lassignDbl {set r [lseq 1.5 9.5]; set t [lassign $r x y]; list [poke $r] $x $y [poke $t] $t}
# ── lreverse：Series 换向 ──
t lrevInt {set r [lseq 15 0]; set a [lreverse $r]; list [poke $r] $r [poke $a] $a}
t lrevDbl {set r [lseq 3.5 18.5 1.5]; set a [lreverse $r]; list [poke $r] $r [poke $a] $a}
t lrevDblPrec {lreverse [lseq 1.1 29.9 0.3]}
t lrevRound {set r [lseq -5 17 3]; set rr [lreverse $r]; list $r $rr [string equal $r [lreverse $rr]]}
# ── expr in/ni：不 shimmer ──
t inOp {set r [lseq 9]; set i [expr {7 in $r}]; set j [expr {10 ni $r}]; set k [expr {-1 in $r}]; set l [expr {4 ni $r}]; list $i $j $k $l [lindex [::tcl::unsupported::representation $r] 3]}
t inDbl {set s [lseq 0.3 1.5 0.1]; list [expr {0.5 in $s}] [expr {0.4 in $s}] [lindex [::tcl::unsupported::representation $s] 3]}
# ── lmap/join/lsort/lreplace：输入不 shimmer、结果 list ──
t lmapRep {set r [lseq 15]; set m [lmap i $r {expr {$i * 7}}]; list [poke $r] [poke $r] [poke $m] $m}
t joinRep {set r [lseq 3]; set str [join $r :]; list [poke $r] $str [poke $r]}
t lsortRep {set r [lseq 15 0]; set s [lsort $r]; list [poke $r] $s [poke $r]}
t lreplaceRep {set r [lseq 15 0]; set x [lreplace $r 3 5 A B C]; list [poke $r] $x [poke $r]}
# ── concat：参数不 shimmer ──
t concatRep {set rng [lseq 8 15 2]; set pre [list A b C]; set pst [list x Y z]; set c [concat $pre $rng $pst]; list $c [poke $pre] [poke $rng] [poke $pst]}
t concatRep2 {set rng [lseq 8 15 2]; set pre [list A b C]; set pst [list x Y z]; set c [concat $rng $pre $pst]; list $c [poke $rng] [poke $pre] [poke $pst]}
# ── foreach/lmap varlist：不 shimmer ──
t foreachRep {set l [lseq 3]; set n 0; foreach i $l {incr n}; list $n [poke $l]}
t foreachVarlist {set v [lseq 1 to 4]; foreach $v {a b c d} {incr hits}; list $hits [poke $v]}
# ── lsearch：不 shimmer；嵌套元素保 rep ──
t lsearchRep {set r [lseq 15 0]; set a [lsearch $r 9]; list [poke $r] $a}
t lsearchNested {set sl {}; for {set i 5} {$i < 25} {incr i} {lappend sl [lseq $i count 7 by 3]}; set a [lsearch -all -inline -index 1 $sl 23]; set b [lmap i $a {lindex [::tcl::unsupported::representation $i] 3}]; list [lindex [::tcl::unsupported::representation $a] 3] $a $b [lindex [::tcl::unsupported::representation [lindex $sl 15]] 3]}
# ── array for：不 shimmer ──
t arrayForRep {array set ta {a Test for This great Function}; set vars [lseq 2]; array for $vars ta {lappend ks $0}; list [llength $ks] [poke $vars]}
# ── NaN/Inf 角族（9.1.0 实测：文案 NaN 大写、抬升码三元列表）──
t nanEst {catch {lseq 0 .. NaN} m o; list $m [dict getd $o -errorcode ""]}
t nanCount {catch {lseq NaN count 5} m o; list $m [dict getd $o -errorcode ""]}
t nanStep {catch {lseq 5 by NaN} m o; list $m [dict getd $o -errorcode ""]}
t nanInfMix {catch {lseq Inf count 5 by -Inf} m o; list $m [dict getd $o -errorcode ""]}
t nanLiteral {catch {lseq NaN} m; set m}
