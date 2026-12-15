# rep_shimmer_tails91 — rep 机制残面三件收尾（2026-12-15 oracle 逐面钉形）：
#
# 1. representation 的 bytearray 渲染分支：RepTag::Bytes 报
#    "value is a bytearray with a refcount of 2, object pointer at 0x...,
#    internal representation 0x...:0x..., no string representation"（指针
#    词非确定——poke/子串门）。纯 bytearray 的 obj->bytes == NULL 位 =
#    REP_FLAG_NO_STR_REP；字节级读（trim 族/case 族）落地串表示但保持
#    bytearray 型；compare/equal 走 ByteArray 快径**不**落地；
#    length/index/range 不 shimmer（TclIsPureByteArray 例外，tclStringObj.c
#    :408/:459/:552/:611）。
# 2. string→list 反向 shimmer（SetListFromAny 对应物）：list 族读命令把
#    纯 string 主体解析成功后整对象落 List rep，旧串表示**保留**
#    （tclListObj.c SetListFromAny 注 "old string representation NOT to be
#    invalidated"——非规范串读回原样）；解析失败对象原样；无字节表示态
#    （regexp match 变量）落 rep 时字节落地；写回命令（lappend/lset/lpop）
#    = canonical list（no string representation）。
# 3. imm int 字面量面：oracle `set x 123` 的 123 = 堆 pure string obj，
#    string length 后转 "string"；rtcl 曾以 PushInt 折叠 imm——本批撤除，
#    字面量恒走常量池（堆 pure string）。arith 结果面（expr/incr → oracle
#    "value is a int ... no string representation" vs rtcl imm
#    "pure string"）为既有对象模型面分歧，**不在此钉**（记录于报告）。
#
# 已勘定不钉的相邻面（oracle 与 rtcl 的既有异形，见最终报告）：
# binary format 输出（rtcl 串值路径设计面）、byte literal（oracle 报
# string 型）、bytearray×first/last/map/reverse（oracle shimmer、rtcl 保持）、
# bytearray×llength（oracle 转 list）、string is 的 alpha-字节面、
# Dict/Series/Concat→list 反向面、arith int 结果。
proc poke v {
    set r [::tcl::unsupported::representation $v]
    list [lindex $r 3] [string match {*, no string representation} $r] \
        [string match {*, string representation "*} $r]
}
proc t {label script} { set c [catch {uplevel 1 $script} r]; puts "$label|$c|$r" }

# ── 1. bytearray 渲染（binary decode hex 产出 = oracle bytearray 形）──
t decHex     {set d [binary decode hex 414243]; poke $d}
t decHexVal  {set d [binary decode hex 414243]; set d}
t decHexTail {set d [binary decode hex 414243]; regexp {, (no string representation)$} [::tcl::unsupported::representation $d] -> tail; set tail}
t decLen     {set d [binary decode hex 414243]; string length $d; poke $d}
t decIdx     {set d [binary decode hex 414243]; string index $d 1; poke $d}
t decRange   {set d [binary decode hex 414243]; string range $d 0 1; poke $d}
t decTrim    {set d [binary decode hex 414243]; string trim $d; poke $d}
t decUp      {set d [binary decode hex 414243]; string toupper $d; poke $d}
t decCmp     {set d [binary decode hex 414243]; string compare $d ABC; poke $d}
t decEq      {set d [binary decode hex 414243]; string equal $d ABC; poke $d}
t decBinEnc  {set d [binary decode hex 414243]; binary encode hex $d; poke $d}

# ── 2. string→list 反向 shimmer（读命令面 = list-withrep）──
t lindex     {set v "a b c"; lindex $v 1; poke $v}
t llength    {set v "d e f"; llength $v; poke $v}
t lrange     {set v "g h i"; lrange $v 0 1; poke $v}
t lassign    {set v "j k l"; lassign $v x y; poke $v}
t lreplace   {set v "m n o"; lreplace $v 1 1; poke $v}
t lsort      {set v "c b a"; lsort $v; poke $v}
t lsearch    {set v "p q r"; lsearch $v q; poke $v}
t linsert    {set v "s t u"; linsert $v 0 X; poke $v}
t foreach    {set v "f1 f2"; foreach e $v {}; poke $v}
t join       {set v "z {a b}"; join $v -; poke $v}
t lmap       {set v "c1 c2"; catch {lmap e $v {set e}}; poke $v}
t islist     {set v "i1 i2"; string is list $v; poke $v}
t expand     {set v "a b c"; proc p2 {args} {return [llength $args]}; p2 {*}$v; poke $v}
t shared     {set a "x y"; set b $a; llength $a; poke $b}
t canonize   {set v "a  b   c"; llength $v; set v}
t canonrep   {set v "a  b   c"; llength $v; poke $v}
# ── 不 shimmer 面（concat/split/数值类/proc 实参/lrepeat 元素）──
t concat     {set v "x y"; concat $v; poke $v}
t split2     {set v "h1 h2"; split $v; poke $v}
t isint      {set v "g1 g2"; string is integer $v; poke $v}
t procarg    {set v "t1 t2"; proc p {l} {return $l}; p $v; poke $v}
# ── 解析失败 = 对象原样 ──
t badlist    {set v "a \{b"; catch {llength $v}; poke $v}
t baderr     {set v "a \{b"; catch {llength $v} e; set e}
# ── 无字节表示态（regexp match 变量）：落 rep 时字节落地 ──
t regvar     {regexp ll hello m; llength $m; poke $m}
t regvarval  {regexp ll hello m; llength $m; set m}
# ── 写回命令 = canonical list（no string representation）──
t lappend    {set v "w"; lappend v Y; poke $v}
t lset       {set v "a b c"; catch {lset v 1 X}; poke $v}
t lpop       {set v "a b c"; catch {lpop v}; poke $v}
# ── string→string→list 往返（string length 物化后 lindex 回 list）──
t backforth  {set v [list 1 2 3]; string length $v; lindex $v 1; poke $v}

# ── 3. int 字面量面（oracle：字面量 = 堆 pure string，shimmer 后 string）──
t litFresh   {set x 123; poke $x}
t litLen     {set x 123; string length $x; poke $x}
t litList    {set x 123; llength $x; poke $x}
t litNeg     {set x -5; string length $x; poke $x}
t litHex     {set x 0x10; string length $x; poke $x}
t litFloat   {set x 1.5; string length $x; poke $x}
t litBig     {set x 12345678901234567890; string length $x; poke $x}
