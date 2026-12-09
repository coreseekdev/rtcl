# clock scan 自由格式（tclGetDate.y/tclDate.c 文法）lexer/解析器钉形，
# 2026-12-10。全部 -base 定值（无 now 依赖）。errorCode 仅错误路径取
#（成功调用不重置 errorCode——用 NONE 显式标注）。
# 覆盖：
#   * 语法错消息「syntax error (characters a-b)」——含 a>b 的溢出 tID
#     残留 last_column 形（yylloc 静态残留 + 初值 {1,1,1,1}）；
#   * nmzone 谓词（位数 4/≤2）失败的「空 detail」（messages 空对象）；
#   * MULTIPLE（重复 item——errFlags 路径）；
#   * relunits sign 三形（sign SP INTNUM / sign INTNUM / INTNUM）、ago、
#     next、trek、epoch、OtherTable 词；
#   * iso/tISOBASL（12/14 位）+ isodate/iexdate；位数 3/5+ 的 tUNUMBER。
proc t {s args} {
    set ::errorCode NONE
    set cmd [list clock scan $s]
    foreach {k v} $args { lappend cmd $k $v }
    set code [catch {uplevel 1 $cmd} r]
    if {$code} { set ec $::errorCode } else { set ec NONE }
    puts "$code|$ec|$r"
}
# ── 语法错（syntax error chars 形）────────────────────────────
t "1-0"
t "@"
t "abc 99999999999999999999999999"
t "99999999999999999999999999"
t "99999999999999999999999999"
t "5 99999999999999999999999999"
t "55 9999999999999999999999999"
t "20230102 99999999999999999999999999"
t "-99999999999999999999999999"
t "99999999999999999999999999 xyz"
t "  99999999999999999999999999  "
t "12:00 99999999999999999999999999"
t "%"
# ── nmzone 位数谓词（YYERROR → 空 messages → 空 detail）──────
t "+100"
t "+010"
t "+01000"
t "+0100" -base 0
t "+01" -base 0
t "+1" -base 0
t "+10" -base 0
t "-5" -base 0
t "-0100" -base 0
# ── MULTIPLE（重复 item——errFlags）─────────────────────────
t "1-2-3-4-5"
t "1:00 2:00"
t "gmt est"
t "1/2/3 2/3/4"
# ── 校验（free scan 的 ClockValidDate stage-1 默认开）────────
t "1-0-2"
t "Feb 30"
t "13/13/2017"
t "0 Feb 2017"
t "29 Feb 2017"
t "70-01-01"
t "24:01"
t "24:00"
t "23:59:60"
t "Sat Jan 02 00:00:00 1970"
t "2023-01-02"
# ── relunits / ago / next / 词面（-base 1600000000）──────────
t "+ 15 month" -base 1600000000 -gmt true
t "+24856 days" -base 1600000000 -gmt true
t "+815 months" -base 1600000000 -gmt true
t "+69 years" -base 1600000000 -gmt true
t "+596524 hours" -base 1600000000 -gmt true
t "+35791395 minutes" -base 1600000000 -gmt true
t "+2147483647 seconds" -base 1600000000 -gmt true
t "-24856 days" -base 2177452800 -gmt true
t "10 weeks ago" -base 1600000000 -gmt true
t "3 weeks" -base 1600000000 -gmt true
t "next friday" -base 1600000000 -gmt true
t "last friday" -base 1600000000 -gmt true
t "2 fortnight" -base 1600000000 -gmt true
t "fortnight" -base 1600000000 -gmt true
t "year" -base 1600000000 -gmt true
t "next year" -base 1600000000 -gmt true
t "next 2 months" -base 1600000000 -gmt true
t "tomorrow" -base 1600000000 -gmt true
t "yesterday" -base 1600000000 -gmt true
t "today" -base 1600000000 -gmt true
t "now" -base 1600000000 -gmt true
t "this" -base 1600000000 -gmt true
t "epoch" -base 1600000000 -gmt true
t "stardate 21000.2" -base 1600000000 -gmt true
t "stardate -10244.5" -base 1600000000 -gmt true
# ── iso 家族（ISOBAS8/ISOBAS6/ISOBASL）───────────────────────
t "20230102" -base 0 -gmt true
t "230102" -base 0 -gmt true
t "20230102T123456" -base 0 -gmt true
t "202301021234" -base 0 -gmt true
t "20230102123456" -base 0 -gmt true
t "230102T123456" -base 0 -gmt true
t "12 digits 123456789012" -base 0 -gmt true
t "11 digits 12345678901" -base 0 -gmt true
# ── 时刻/子午线/时区词面───────────────────────────────────────
t "5:30 pm" -base 946602000 -gmt true
t "00:00-0800" -base 946602000 -gmt true
t "8:00:00 am" -base 946602000 -gmt true
t "12 AM" -base 946602000 -gmt true
t "12 PM" -base 946602000 -gmt true
t "12:00 am" -base 946602000 -gmt true
t "3 pm" -base 946602000 -gmt true
t "20000101 000000 Z" -base 0 -gmt true
t "20000101 000000 M" -base 0 -gmt true
t "20000101 000000 N" -base 0 -gmt true
t "20000101 000000 nst" -base 0 -gmt true
t "20000101 000000 est" -base 0 -gmt true
t "20000101 000000 edt" -base 0 -gmt true
t "20000101 000000 gmt+100" -base 0 -gmt true
t "20000101 000000 gmt+10" -base 0 -gmt true
t "20000101 000000 gmt+1000" -base 0 -gmt true
t "20000101 000000 gmt +1000" -base 0 -gmt true
t "20000101 000000 cst" -base 0 -gmt true
t "1:00 pm cst" -base 946602000 -gmt true
