# tcl_prefix_listparse91 — ::tcl::prefix table 参数的 list 解析错误传播面
#（string-27.3.0 / 28.3.0，2026-12-13 Tcl 9.1.0 oracle 钉形）。
#
# oracle 语义：prefix all/longest/match 的 table 走 Tcl_ListObjGetElements
# ——畸形 table 把底层 list 解析错误原样传播（消息 + errorCode）。
# rtcl 修复点：all/longest 弃用 as_list()+自造 "invalid list" 消息，改
# strict_list（与 match 同一单源路径）。
proc t {label script} { set c [catch {uplevel 1 $script} r o]; set ec [catch {dict get $o -errorcode} ecr]; puts "$label|$c|$r|ec=$ecr" }
# 27.3 本体：brace 后跟 junk
t allJunk {tcl::prefix all "{}x" str2}
# 28.3 本体
t longestJunk {tcl::prefix longest "{}x" str2}
# match 同面（绿钉护栏——同一 strict_list 单源）
t matchJunk {tcl::prefix match "{}x" str2}
# 未闭合 brace（引号源 = 真 brace 内容）
t allBrace {tcl::prefix all "a \{b c" str2}
t longestBrace {tcl::prefix longest "a \{b c" str2}
t matchBrace {tcl::prefix match "a \{b c" str2}
# 绿钉护栏：基本匹配面不回退
t allBasic {tcl::prefix all {apa bepa cepa depa} c}
t allExact {tcl::prefix all {apa bepa cepa depa} cepa}
t allNoHit {tcl::prefix all {apa bepa cepa depa} cepax}
t allAmbig {tcl::prefix all {apa aska appa} a}
t allAp {tcl::prefix all {apa aska appa} ap}
t allNone {tcl::prefix all {apa aska appa} p}
t allEmptyStr {tcl::prefix all {apa aska appa} {}}
t longestBasic {tcl::prefix longest {apa bepa cepa depa} c}
t longestExact {tcl::prefix longest {apa bepa cepa depa} cepa}
t longestNoHit {tcl::prefix longest {apa bepa cepa depa} cepax}
t longestAmbig {tcl::prefix longest {apa aska appa} a}
t longestAp {tcl::prefix longest {apa aska appa} ap}
t longestBska {tcl::prefix longest {apa bska appa} a}
t longestEmptyStr {tcl::prefix longest {apa bska appa} {}}
t longestEmptyElem {tcl::prefix longest {{} bska appa} {}}
t longestEmptyMid {tcl::prefix longest {apa {} appa} {}}
t longestUtf {tcl::prefix longest {ax\x90 bep ax\x91} a}
