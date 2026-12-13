# string_wordchar_u203f — wordend/wordstart 词字符分类面
#（string-21.12.0，2026-12-13 Tcl 9.1.0 oracle 钉形）。
#
# Tcl_UniCharIsWordChar = ALPHA_BITS | DIGIT_BITS | PC（tclUtf.c:41-42，
# utf8proc 类别位）——连接标点 U+203F/U+2040 是词字符。rtcl 修复点：
# wordend/wordstart 弃用 jimtcl 式 is_alphanumeric||'_' 分类器，改
# rtcl-unicode::is_word（L + Nd + Pc 单源表）。
proc t {label script} { set c [catch {uplevel 1 $script} r]; puts "$label|$c|$r" }
# 21.12 本体：连接标点在词中间 → wordend 越过它
t we203f {string wordend "xyz\u203Fde fg" 0}
t ws203f3 {string wordstart "xyz\u203Fde fg" 3}
t ws203f0 {string wordstart "xyz\u203Fde fg" 0}
# 非词连接符（Ps \u2045）仍断词（21.13 绿钉）
t we2045 {string wordend "xyz\u2045de fg" 0}
t ws2045 {string wordstart "xyz\u2045de fg" 0}
# 其余 21.x/22.x 绿钉（回归护栏）
t we700 {string wordend "\uC700\uC700 abc" 8}
t ws700 {string wordstart "\uC700\uC700 abc" 8}
t weAstral {string wordend "\U1D7CA\U1D7CA abc" 0}
t weAstral10 {string wordend "\U1D7CA\U1D7CA abc" 10}
t wsAstral {string wordstart "\U1D7CA\U1D7CA abc" 0}
t wsAstral10 {string wordstart "\U1D7CA\U1D7CA abc" 10}
t weBar {string wordend "xyz123_bar fg" 0}
t weBasic {string wordend "one two three" 2}
t wsBasic {string wordstart "one two three_words" 400}
t wsPunct {string wordstart "one .*&^ three" 6}
t wsNeg {string wordstart "one two three_words" -2}
t isWordchar {string is wordchar "\u203F\u2040_"}
t isWordcharUnder {string is wordchar "a_b"}
# string is wordchar 与 wordend 同表（L+Nd+Pc）
t isWordcharHigh {string is wordchar "\uFF3F"}
