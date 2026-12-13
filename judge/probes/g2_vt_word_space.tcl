# g2_vt_word_space — VT(0x0b) 词间空白面（tclParse.c tclCharTypeTable 2026-12-14 钉形）。
#
# oracle 律：tclCharTypeTable[0x0b] = TYPE_SPACE（源 49-50 行：\t→SPACE、
# \n→COMMAND_END、0x0b→SPACE、0x0c→SPACE、0x0d→SPACE）。VT 与空格/\t/FF/CR
# 同为词间空白：命令词循环里分词（ParseCommand 词循环）、`"`/`{` 闭合后的
# 合法尾随（is_word_trailer 镜像）、`{*}` 展开前缀判定里被 ParseWhiteSpace
# 消费（scanned>0 → 非展开，tclParse.c 330-346 行）。
#
# 本文件含**原始 VT(0x0b)/FF(0x0c) 字节**（python3 生成；ASCII 范围 UTF-8 安全）。
# 对照面：替换结果不重扫（format %c 0xB 的词内 VT 不分词——oracle 替换结果
# 永不重解析）+ expr 侧 word-boundary（expr_check mirror 复核）。
proc t {label script} { set c [catch {uplevel 1 $script} r]; puts "$label|$c|$r" }
proc te {label script} { set c [catch {uplevel 1 $script} r]; puts "$label|$c|[string map [list \n |] $r]" }
proc p {args} { return $args }
# ── 词间空白分词（主 tokenizer/skip_command 词循环）──
t splitVT {llength [p ab]}
t splitFF {llength [p ab]}
t splitMix {llength [p abc]}
t splitWords {p ab}
t leadVT {llength [p a b]}
t trailVT {llength [p a ]}
t vtOnly {llength [p ]}
t vtInBracket {llength [concat [p ab] [list x]]}
# ── 替换结果不重扫（负对照：subst VT 不分词、eval 串源 VT 分词）──
t substVT {set vt [format %c 11]; llength [p a${vt}b]}
t substVTeval {set vt [format %c 11]; llength [eval "p a$vt b"]}
# ── 闭合词尾随（is_word_trailer 镜像：scan 层与主层两路）──
t vtTrailerQuote {[expr "1"+1]}
t vtTrailerBrace {[expr {1}x]}
t ffTrailerBrace {[expr {1}+1]}
t bsLfTrailer {expr "1"\
+1}
t vtTrailerTop {expr "1"+1}
t vtTrailerWord {llength [p {a}bb]}
# ── {*} 展开前缀判定（ParseCommand：ParseWhiteSpace(termPtr)==0 且
#    type != TYPE_COMMAND_END 才展开——VT/FF/`\`+LF 均被消费 → 非展开）──
t expandBase {llength [list {*}{a} b]}
t expandVT {llength [list {*}{a} b]}
t expandFF {llength [list {*}{a} b]}
t expandSemi {llength [list {*};b]}
t expandVT2 {llength [list {*} b]}
# ── expr 侧 word-boundary（expr_check mirror 复核）──
t exprBracketVT {[expr {1}+ 1]}
t exprVTConcat {[expr "1"+1]}
# ── VT 非 command-end（`;` 才分命令）──
t vtNotCmdEnd {llength [p ab; p c]}
puts VT_DONE
