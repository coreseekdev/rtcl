# 裸词内 \<newline> 续行（tclParse.c ParseTokens TYPE_BACKSLASH + mask
# TYPE_SPACE 律）：backslash-newline 被当作空格——已产出任何 token 的词
# （TEXT/COMMAND/VARIABLE 任一）即**终止该词**，后续词从续行之后开新词；
# 词首零 token 时吞掉续行继续当前词（C 侧 goto finishToken 空词）。
#
# 事故面：fileName.test filename-11.17 一族——期望值脚本
#   [lsort [list [file join $globname a1] [file join $globname a2]\
#	[file join $globname a3]...]
# 里 `]` 后直接续行，rtcl 曾把续行当零宽把两个 [cmd] 拼进同一词
# （期望值自身错成 {globTest/a2globTest/a3...}）。
#
# 钉形六例（A=纯 command-sub 后续行=事故核；B=text 尾随；C/D=词首续行；
# E=varref 后续行；F=eval 引号串内同律；G=既有 parseold p710 钉形）：
puts A<[list [file join x y]\
[file join p q]]>
puts B<[list [file join x y]zz\
[file join p q]]>
puts C<[list \
[file join p q]]>
puts D<[list a \
[file join p q]]>
set v x/y
puts E<[list $v\
[file join p q]]>
puts F<[eval "list [file join x y]\\
[file join p q]"]>
puts "G<[catch {eval "list a b\
c d"} m] <$m>>"
