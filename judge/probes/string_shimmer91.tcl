# string_shimmer91 — char 级子命令的 SetStringFromAny shimmer 面
# （tclStringObj.c:381 Tcl_GetCharLength → SetStringFromAny，oracle
# 逐字节钉形 2026-12-15）。
#
# 语义：char 级操作（index/length/range/reverse/wordend/wordstart/
# first/last/map/replace）把**非 string 内部表示**的整对象转成 string
# 型——旧内部表示销毁（list/dict/int/float/path → "value is a string
# ... string representation"）；纯 bytearray 例外（TclIsPureByteArray
# 不 shimmer）；已 string 型（无字节表示态）仅置型位不落地（既有
# pin4/pin5 律）。
#
# 只断言稳定子串（对象指针/refcount 形随实现异——refcount rtcl 恒 2）。
proc typ v {
    set r [::tcl::unsupported::representation $v]
    if {[string match {value is a string,*} $r] || [string match {value is a string with*} $r]} {
        return string
    }
    if {[string match {value is a list with*} $r]} { return list }
    if {[string match {value is a dict with*} $r]} { return dict }
    if {[string match {value is a bytearray with*} $r]} { return bytearray }
    if {[string match {value is a pure string with*} $r]} { return purestring }
    return other
}
proc t {label script} { set c [catch {uplevel 1 $script} r]; puts "$label|$c|$r" }

# ── list 主体 × char 级子命令：全部 shimmer 成 string ──
t lenList    {set x [list 1 2 3]; string length $x; typ $x}
t idxList    {set x [list 1 2 3]; string index $x 0; typ $x}
t rangeList  {set x [list 1 2 3]; string range $x 0 1; typ $x}
t revList    {set x [list 1 2 3]; string reverse $x; typ $x}
t wordendList {set x [list 1 2 3]; string wordend $x 0; typ $x}
t wordstartList {set x [list 1 2 3]; string wordstart $x 2; typ $x}
t firstList  {set x [list 1 2 3]; string first 1 $x; typ $x}
t lastList   {set x [list 1 2 3]; string last 2 $x; typ $x}
t mapList    {set x [list 1 2 3]; string map {1 A} $x; typ $x}
t replList   {set x [list 1 2 3]; string replace $x 0 0 9; typ $x}
# first/last 针侧也 shimmer
t firstNeedle {set n [list 1]; set x [list 1 2 3]; string first $n $x; typ $n}
t lastNeedle {set n [list 1]; set x [list 1 2 3]; string last $n $x; typ $n}
# ── dict / path / int-heap 主体 ──
t lenDict    {set d [dict create a 1 b 2]; string length $d; typ $d}
t lenPath    {set p [file join a b]; string length $p; typ $p}
# ── 不 shimmer 面（字节级/比较族）──
t cmpList    {set x [list 1 2 3]; string compare $x $x; typ $x}
t equalList  {set x [list 1 2 3]; string equal $x $x; typ $x}
t matchList  {set x [list 1 2 3]; string match * $x; typ $x}
t trimList   {set x [list 1 2 3]; string trim $x; typ $x}
t upperList  {set x [list 1 2 3]; string toupper $x; typ $x}
t splitList  {set x [list 1 2 3]; string split $x; typ $x}
t isList     {set x [list 1 2 3]; string is integer $x; typ $x}
t bytelList  {set x [list 1 2 3]; string bytelength $x; typ $x}
t fmtList    {set x [list 1 2 3]; format %s $x; typ $x}
# ── 已 string 型（无字节表示态）：char 级只置型位不落地 ──
t lenRegVar  {set s hello; regexp ll $s m; string length $m; expr {[string match {*, string representation *} [::tcl::unsupported::representation $m]] ? "materialized" : "norep"}}
# ── 结果态保持（既有 pin7 面不回退）──
t idxRes     {set s ddd4; [string index $s 0]; typ $s}
t lenFresh   {set s ccc; string length $s; typ $s}
