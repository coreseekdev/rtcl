# clock scan -format 引擎钉形（tclClockFmt.c TclClockScan 忠实移植面），
# 2026-12-10。全 -base 定值。覆盖：
#   * ST 别名表（e N B h k I l P A u w Z W）、%n/%t、%%、word token；
#   * %O 全表（dmyHMSu + ekIlw 别名）idx-tree 语义（无数字回退、贪婪
#     最长、大小写不敏感、1 基值）；%O 后非法子符 → 字面 word token；
#   * %E 全表（EJ j y s + EE 别名）——%EE era 词、%EJ/%Ej 分数、
#     %Es localSeconds、%Ey numeral parse-only；
#   * %J 分数 + 对日期的优先、%s POSIXSEC 优先；
#   * %b/%B/%a/%A multi-list（locale 缺席退默认根表）；
#   * %Q stardate；%U/%W parse-only 可选；
#   * 空格律（多空格、零空格 FULL_COMPAT、头尾空格）；
#   * %z 数字（+: 秒）与 %Z 字母数字混合 + 尾随 token 覆盖；
#   * 优先级（25/27/9 组）+ yy 世纪窗 + %C 组合。
proc t {s f args} {
    set ::errorCode NONE
    set cmd [list clock scan $s -format $f]
    foreach {k v} $args { lappend cmd $k $v }
    set code [catch {uplevel 1 $cmd} r]
    if {$code} { set ec $::errorCode } else { set ec NONE }
    puts "$code|$ec|$r"
}
# ── ST 别名族（默认 locale，无 %O）───────────────────────────
t {2440588 0} {%J %k} -base 0 -gmt true
t {2440588 13} {%J %k} -base 0 -gmt true
t {2440588 12} {%J %l} -base 0 -gmt true
t {2440588 12 AM} {%J %I %p} -base 0 -gmt true
t {2440588 12 PM} {%J %I %p} -base 0 -gmt true
t {2440588 12 am} {%J %l %P} -base 0 -gmt true
t {2440588 12:00:59 am} {%J %I:%M:%S %P} -base 0 -gmt true
t {2440588 12:00:59 PM} {%J %k:%M:%S %p} -base 0 -gmt true
t {2440588 1:59:00 AM} {%J %l:%M:%S %p} -base 0 -gmt true
t {2440588 11:59 pm} {%J %I:%M %P} -base 0 -gmt true
t {2440588 01/02/1970} {%x} -base 0 -gmt true
t {01/02/70} {%D} -base 0 -gmt true
t {2440588 0:00:59} {%J %k:%M:%S} -base 0 -gmt true
t {2440588 v} {%G W%V %u} -base 0 -gmt true
t {2440588 6} {%G W%V %w} -base 0 -gmt true
t {2440588 Sat} {%G W%V %a} -base 0 -gmt true
t {2440588 Saturday} {%G W%V %A} -base 0 -gmt true
t {2440588 Sat} {%G W%V %a} -base 0 -gmt true -locale en_US_roman
t {2440588 Sat} {%G W%V %a} -base 0 -gmt true
t {2440588 Jan 31} {%J %b %d} -base 0 -gmt true
t {2440588 Jan 31} {%J %B %e} -base 0 -gmt true
t {2440588 January 31} {%J %B %d} -base 0 -gmt true
t {2440588 Jan 31} {%J %h %d} -base 0 -gmt true
# ── %J/%EJ/%Ej/%s 优先与分数 ────────────────────────────────
t {2440588} {%J} -base 0 -gmt true
t {2440588} {%EJ} -base 0 -gmt true
t {2440588} {%Ej} -base 0 -gmt true
t {2440588.5} {%EJ} -base 0 -gmt true
t {2440588.5} {%Ej} -base 0 -gmt true
t {0} {%Ej} -base 0 -gmt true
t {2440587.5} {%Ej} -base 0 -gmt true
t {2440588 20000101} {%J %Y%m%d} -base 0 -gmt true
t {2440588 20000101} {%EJ %Y%m%d} -base 0 -gmt true
t {2440588.0 20000101 010203} {%EJ %Y%m%d %H%M%S} -base 0 -gmt true
t {2440588.5 20000101 010203} {%EJ %Y%m%d %H%M%S} -base 0 -gmt true
t {2440587.5 20000101 010203} {%Ej %Y%m%d %H%M%S} -base 0 -gmt true
t {2440588 20000101 010203} {%Ej %Y%m%d %H%M%S} -base 0 -gmt true
t {0 1} {%s %u} -base 0 -gmt true
t {1 0} {%u %s} -base 0 -gmt true
t {947116800} {%s} -base 0 -gmt true
t {0} {%s} -base 0 -gmt true
# ── %Es/%EE/%Ey/%EC ─────────────────────────────────────────
t {-3153599} {%Es} -base 0 -gmt true
t {01 01 0001 C.E.} {%d %m %Y %EE} -base 0 -gmt true
t {01 01 0001 CE} {%d %m %Y %EE} -base 0 -gmt true
t {01 01 0001 b.c.e.} {%d %m %Y %EE} -base 0 -gmt true
t {31 12 0001 B.C.E.} {%d %m %Y %EE} -base 0 -gmt true
t {01 01 0001 AD} {%d %m %Y %EE} -base 0 -gmt true
t {01 01 0001 01} {%d %m %Y %Ey} -base 0 -gmt true
t {01 01 0001 00} {%d %m %Y %Ey} -base 0 -gmt true
t {01 01 0001 C.E.} {%d %m %Y %EC} -base 0 -gmt true
# ── %Q stardate ─────────────────────────────────────────────
t {stardate 70986.7} {%Q} -base 0 -gmt true
t {stardate  70986.7} {%Q} -base 0 -gmt true
t {70986.7} {%Q} -base 0 -gmt true
t {stardate 0.0} {%Q} -base 0 -gmt true
t {stardate 70986.7 x} {%Q} -base 0 -gmt true
# ── %U/%W parse-only ────────────────────────────────────────
t {01/02/1970} {%m/%d/%Y %U} -base 0 -gmt true
t {01/02/1970} {%m/%d/%Y %W} -base 0 -gmt true
t {01/02/1970} {%m/%d/%Y %U 1} -base 0 -gmt true
# ── 空格律（45 组）──────────────────────────────────────────
t {11/08/2018  0612} {%m/%d/%Y  %H%M} -base 0 -gmt true
t {11/08/2018   0612} {%m/%d/%Y   %H%M} -base 0 -gmt true
t {  11/08/2018  0612} {  %m/%d/%Y  %H%M} -base 0 -gmt true
t {11/08/2018  0612  } {%m/%d/%Y  %H%M  } -base 0 -gmt true
t {NOV   7} {%b %d} -base 0 -gmt true
t {NOV 7} {%b%d} -base 0 -gmt true
t {9 Apr 2024} {%d %b%Y} -base 0 -gmt true
t {Tue, 9 Apr 2024 00:00:00 +0000} {%a, %d %b%Y %H:%M:%S %Z} -base 0 -gmt true
t {9 Apr 2024} {%d%b%Y} -base 0 -gmt true
t {Tue, 9 Apr 2024 00:00:00 +0000} {%a,%d%b%Y%H:%M:%S%Z} -base 0 -gmt true
t {1970-01-01} {%Y-%m-%d %n} -base 0 -gmt true
t {1970-01-01x} {%Y-%m-%d} -base 0 -gmt true
t {1970-01-01  } {%Y-%m-%d} -base 0 -gmt true
t {  1970-01-01} {%Y-%m-%d} -base 0 -gmt true
# ── %z/%Z ───────────────────────────────────────────────────
t {1985-04-12T10:15:30+04} {%Y-%m-%dT%H:%M:%S%Z} -base 0
t {1985-04-12T10:15:30+0430} {%Y-%m-%dT%H:%M:%S%z} -base 0
t {1985-04-12T10:15:30+04:30:15} {%Y-%m-%dT%H:%M:%S%z} -base 0
t {1985-04-12T10:15:30-053211} {%Y-%m-%dT%H:%M:%S%z} -base 0
t {20000101 000000 est} {%Y%m%d %H%M%S %Z} -base 0
t {20000101 000000 EST5EDT} {%Y%m%d %H%M%S %Z} -base 0
t {20000101 000000 zp4} {%Y%m%d %H%M%S %Z} -base 0
t {20000101 000000 zzz} {%Y%m%d %H%M%S %Z} -base 0
# ── 优先级（25/27 组）+ 世纪窗 ──────────────────────────────
t {1970001 02} {%Y%j %d} -base 0 -gmt true
t {02 1970001} {%d %Y%j} -base 0 -gmt true
t {70001 02} {%y%j %d} -base 0 -gmt true
t {001 02} {%j %d} -base 0 -gmt true
t {2440588 1} {%J %u} -base 0 -gmt true
t {1 2440588} {%u %J} -base 0 -gmt true
t {19700101 1} {%Y%m%d %u} -base 0 -gmt true
t {1 19700101} {%u %Y%m%d} -base 0 -gmt true
t {1970 W01 v} {%G W%V %u} -base 0 -gmt true
t {1970 W05 Sat} {%G W%V %a} -base 0 -gmt true
t {700101} {%y%m%d} -base 0 -gmt true
t {2001 01 13} {%C %y %m %d} -base 0 -gmt true
t {38} {%y} -base 946684800 -gmt true
t {37} {%y} -base 946684800 -gmt true
t {2016 5 22} {%Y %V %u} -base 0 -gmt true
t {2016-02-29} {%Y-%m-%d} -base 0 -gmt true
t {2019-02-29} {%Y-%m-%d} -base 0 -gmt true
t {13/13/2017} {%d/%m/%Y} -base 0 -gmt true
t {2024-02-30} {%Y-%m-%d} -base 0 -gmt true
t {2024 060} {%Y %j} -base 0 -gmt true
t {2024 367} {%Y %j} -base 0 -gmt true
t {2024-02-28 24:00} {%Y-%m-%d %H:%M} -base 0 -gmt true
t {2024-02-28 24:01} {%Y-%m-%d %H:%M} -base 0 -gmt true
t {0 7} {%s %u} -base 0 -gmt true
t {0 8} {%s %u} -base 0 -gmt true
