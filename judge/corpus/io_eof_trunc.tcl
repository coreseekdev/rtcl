# EOF 截断多字节尾（review M1 排空修复钉形）。
#
# 夹具为原始字节文件（judge/corpus/fixtures/eof_trunc_*.bin）：
#   g    = "G\xE4\xB8"      —— 末行以 2 字节截断序列收尾（无行界）
#   a    = "A\xF0\x9F\x98"  —— 末行以 3 字节截断序列收尾（无行界）
#   line = "X\xE4\xB8\nY\n" —— 截断序列后随行界（界前截断面）
#
# 三面同验：gets 快路径（两连读，第二读落 EOF 形）、read 快路径
# （整读 + 复读 EOF 短路）、eofchar 强制慢路径对照。期望：快/慢/
# read 三路逐字节一致（残尾按 D-29 字节值出字，不静默丢失）。
foreach d {g a line} {
    set ch [open judge/corpus/fixtures/eof_trunc_$d.bin rb]
    set l1 [gets $ch]
    set l2 [gets $ch]
    close $ch
    puts "$d gets1 [binary encode hex [encoding convertto utf-8 $l1]]"
    puts "$d gets2 {$l2}"
    set ch [open judge/corpus/fixtures/eof_trunc_$d.bin rb]
    set whole [read $ch]
    set again [read $ch]
    close $ch
    puts "$d read [binary encode hex [encoding convertto utf-8 $whole]]"
    puts "$d reread {$again}"
    set ch [open judge/corpus/fixtures/eof_trunc_$d.bin rb]
    chan configure $ch -eofchar \001
    set sl [gets $ch]
    close $ch
    puts "$d slow [binary encode hex [encoding convertto utf-8 [string map {\001 {}} $sl]]]"
}
