# string_islist_failindex91 — `string is list -failindex` 面与 dict 同机制
# （string-25.10/11/13/14，2026-12-13 Tcl 9.1.0 oracle 钉形）。
#
# tclCmdMZ.c STR_IS_LIST（:1877-1927）：TclListObjLength 失败后逐元素
# TclFindElement 步进定位首败元素，failat = 前缀的**字符**数（前导空白
# 跳过；Tcl_GetCharLength —— \uABCD 算 1 字符）。rtcl 修复点：list 分支
# 沿用 dict 分支的 list_first_element_fail_offset 步进（list 模式），
# 不再恒 -1。
proc t {label script} { set c [catch {uplevel 1 $script} r]; puts "$label|$c|$r" }
# 25.10：未闭合 brace 元素，首败在元素起点 2
t fail2510 {set x {}; list [string is list -failindex x "a \{b c"] $x}
# 25.11：brace 后跟 junk，首败元素 "{b c}d" 起点在 4
t fail2511 {set x {}; list [string is list -failindex x {a b {b c}d e}] $x}
# 25.13：前导空白跳过，元素起点 2
t fail2513 {set x {}; list [string is list -failindex x {  {b c}d e}] $x}
# 25.14：字符偏移（\uABCD = 1 字符 + 空格 = 2；字节偏移会是 4）
t fail2514 {set x {}; list [string is list -failindex x "\uABCD {b c}d e"] $x}
# 相邻：首败在第二个元素（"ab " 3 字符）
t failAb {set x {}; list [string is list -failindex x "ab \{c"] $x}
# 引号元素后接 junk
t failQuoted {set x {}; list [string is list -failindex x {a "b c"d}] $x}
# 合法 list：failindex 变量不动
t failValid {set x PRE; set r [string is list -failindex x "a b c"]; list $r $x}
t validJunk {set x {}; list [string is list -failindex x "a b c]"] $x}
t validEmpty {set x {}; list [string is list -failindex x {}] $x}
t valid259 {set x {}; list [string is list -failindex x {a b c}] $x}
# -strict 与 failindex 同机制
t failStrict {set x {}; list [string is list -strict -failindex x {a b {b c}d e}] $x}
# dict 同机制回归护栏（字符偏移 + 奇元素 -1）
t dictFail {set x {}; list [string is dict -failindex x "\uABCD {b c}d e"] $x}
t dictFailOdd {set x {}; list [string is dict -failindex x "a b c d e"] $x}
t dictFailBrace {set x {}; list [string is dict -failindex x "a \{b c"] $x}
t dictValid {set x PRE; set r [string is dict -failindex x "a b c d"]; list $r $x}
