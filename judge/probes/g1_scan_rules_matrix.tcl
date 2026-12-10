# G1 扫描器收敛对拍电池（ARCH-TODO 1.4，2026-12-06）。
#
# 五套边界扫描器（主扫描器/info complete/expr 预检/expr 求值器/subst）
# 收敛到 rd::scan 单一规则源前后，对 oracle（tclParse.c
# ParseCommand/ParseTokens 律）逐字节对拍的钉形电池。每段都用 catch 包
# 装以稳定输出形态；双引擎逐字节一致 = 守卫基线。
#
# 钉形编号与 git history（原 HANDOFF G1 节）的分歧清单对应：
#   D1 p2a/p2b —— 嵌套 ] 闭合后非词首（词中引号字面）
#   D2 p3a/p3b/p3c/g3 —— [..] 内命令起始位注释（主扫描器与 subst 内部）
#   D3 e4 —— expr 引号串内 $ 字面（名字起始才解析引用，e3/p7d 反向钉形）
#   D5 x1/y8/z4 —— 括内 $ 引用的 ( 下标吞 ]（主扫描器/expr/subst 内部）
#   D6 z1/z6 —— 词中 { 普通字符（info complete 不配对）
#   n6 —— subst -nobackslashes 不传入 [...] 内部边界语义
#   p1a —— trailing-garbage 是硬解析错而非 incomplete（info complete 仍 1）
#   n2/n8 —— 缺 ) 等待输入（incomplete），下标非法字符硬解析错

proc p {label script} {
    puts "== $label"
    set code [catch {uplevel 1 $script} m]
    puts "code=$code m=[string map {\n N \r R} [string range $m 0 60]]"
}

# --- P1 trailing-garbage（close-quote/brace 后多余字符 = 硬解析错非 incomplete）
p p1a {info complete {set v "ab"cd}}
p p1b {info complete {set v {a}b}}
p p1c {info complete {list {a}b c}}
p p1d {info complete "set x \"a{b"}

# --- P2 嵌套 ] 之后的词首状态（D1：非词首，" 是字面）
p p2a {info complete {set x [a]"b}}
p p2b {info complete {set x [a]"b}
}

# --- P3 [..] 内注释（D2：命令起始位生效）
p p3a {info complete {set x [# c "a]}}
p p3b {info complete {set x [# c]}}
p p3c {set x [# c]; info complete ok; puts res=$x}

# --- P3b 顶层注释后花括号
p p3d {info complete {# {}}}
p p3e {info complete {# {
}}}

# --- P4 {*} 展开
p p4a {info complete {list {*} $x}}
p p4b {info complete {list {*}{a}b}}
p p4c {info complete {list {*}}}
p p4d {puts [info complete {concat {*}[list a b]}]}

# --- P5 变量下标里的 ] （D5：ParseVarName 的下标文本吞 ]）
p p5a {expr $x(a]b)+1}
p p5b {subst {$x(a]b)+1}}
p p5c {subst {$x(a)}}

# --- P6 subst 的词中花括号
p p6a {catch {subst {a{b;]c}}} m; puts $m}
p p6b {catch {subst {a{b]c}}} m; puts $m}
p p6c {subst {a{b}c}}}
p p6d {catch {subst {[a{b;c}d]}} m; puts $m}

# --- P7 expr 引号串内 $ 校验（D3：$ 字面；名字起始才解析）
p p7a {expr {"$"}}
p p7b {expr {"a"}}
p p7c {catch {expr {"a" + "$"}} m; puts $m}
p p7d {catch {expr {"$x("}} m; puts $m}
p p7e {catch {expr $} m; puts $m}

# --- P8 引号内嵌套 [..] 的边界
p p8a {subst {[foo "bar [x] baz"]}}
p p8b {info complete {set x [foo "bar [x] baz"]}}

# --- P9 ${..} 在各扫描器中的一致性
p p9a {subst "${a{b}c}"}
p p9b {info complete {set x ${a{b}c}}}
p p9c {set {a{b}c} 7; expr {${a{b}c} + 1}}

# --- P10 反斜杠续行边界
p p10a {info complete {abc\
}}
p p10b {subst {a\
b}}
p p10c {info complete {set a\
"b}}

# --- P11 [..] 内变量下标吃 ] （D5 主扫描器形态：早期 rtcl 曾 missing )）
p p11a {info complete {set y [expr $x(a]b)+1]}}
p p11b {set x(a]b) V; set y [expr $x(a]b)+1]; puts res=$y}
p p11c {catch {set z "a"q} m; puts $m}
p p11d {info complete {set z "a"q}}

# --- D5 锐探（双引号参数避开外层花括号配对干扰）
p z1 {info complete "set x a\{b;c]"}
p z4 {catch {subst {[expr $x(a]b)+1]}} m; puts $m}
p z6 {info complete "llength a\{b"}

# --- n6 subst -nobackslashes 不传入内部边界语义
p n6a {catch {subst -nobackslashes {[a\]b]}} m; puts $m}
p n6b {catch {subst {[a\]b]}} m; puts $m}

# --- n2/n8 下标配对的 incomplete 语义
p n2a {info complete "set x \$a("}
p n8a {info complete "set x \$a(\"x"}

# --- w 系（subst 内部词首纪律）
p w1 {catch {subst {[a"b;c"d]}} m; puts $m}
p w5 {catch {subst {[a{b}c d]}} m; puts $m}

# --- ec 系（expr 的 [..] 内容 = 脚本律：注释生效，tclCompExpr.c:958 直接
# Tcl_ParseCommand；ec1 钉形 2026-12-06）+ dd3（括内 $ 走脚本律）
p ec1 {catch {expr {[# c] + 1}} m; puts $m}
p ec2 {catch {expr {[set r 5 # tail] + 1}} m; puts $m}
p ec3 {catch {expr {[set r 5
] + 1}} m; puts $m}
p dd3 {set b 7; catch {expr {[string range $$b 0 1]}} m; puts $m}
p dd1 {catch {expr {$$b}} m; puts $m}

# --- g 系（9.1 下标文法：(/"/{/} 于下标文本 = 硬解析错，主扫描器/subst 同律）
p g1x {catch {set x $a("q]b)} m; puts $m}
p g7x {catch {set x $a(b(c)d)} m; puts $m}
p g8x {set a(b(c)d) V; catch {puts $a(b(c)d)} m; puts $m}
p g9x {catch {subst {$a("q]b)}} m; puts $m}
p g10x {set a(b) V; catch {puts $a(b)c)} m; puts $m}
p comp1 {puts [expr {2 + 3 * 4}]}
p comp2 {set a 5; puts [expr {$a * 2 + [string length xy]}]}
p comp3 {puts [expr {0x10 + 1.5e2}]}
p comp5 {set a(3) V; puts [expr {$a(3) + 1}]}
