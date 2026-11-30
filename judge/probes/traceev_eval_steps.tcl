# D-39① traceev 批钉形 1（oracle tclsh9.1 逐字节，2026-11-30）：
# enterstep 挂 builtin（eval）的**动态范围**面——脚本实参内每命令
# 一步；if 体嵌套命令延拓；范围外顶层命令不发；trd5 形（小深度，
# 每层 incr/if/eval 各一步）；摘除即哑。
proc cb {args} {lappend ::log [info level 0]}
set ::log {}
trace add execution eval enterstep cb
set r [eval {set a 1; set b 2}]
puts "r=$r steps=[llength $::log]"
foreach e $::log {puts "  <$e>"}
set ::log {}
eval {if 1 {set q 5; set w 6}}
puts "if-face steps=[llength $::log]"
foreach e $::log {puts "  <$e>"}
set ::log {}
eval {set a 1}
set top 1
puts "extent steps=[llength $::log]"
foreach e $::log {puts "  <$e>"}
set ::log {}
set ::d 0
set body {incr ::d; if {$::d < 2} {eval $::script}}
set ::script $body
catch {eval $::script}
puts "chain d=$::d steps=[llength $::log]"
foreach e $::log {puts "  <$e>"}
trace remove execution eval enterstep cb
set ::log {}
set ::d 0
catch {eval $::script}
puts "removed d=$::d steps=[llength $::log]"
