# Probe: `string is dict` 全形（tclCmdMZ.c:1700-1747 源移植钉形）
# — 解析/奇偶 failindex/-1 语义/strict 空串豁免/元素中花括号字面。
foreach v {{a 1 b 2} {a 1 b} {a 1 b 2 3 4} "a\{b 1" {a {1 2} c 3} 12 "" {a 1 a 2}} {
    set f UNSET
    set r [string is dict -failindex f $v]
    puts "v<$v> => $r fail=<{$f}>"
}
set g UNSET
puts "quote: [string is dict -failindex g {a "b c}] g=<{$g}>"
puts "strict-empty: [string is dict -strict {}]"
puts "empty: [string is dict {}]"
puts "space: [string is dict { }]"
puts "badclass: [catch {string is nosuch x} m] <$m>"
