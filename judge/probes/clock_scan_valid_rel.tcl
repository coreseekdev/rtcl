# clock scan 校验/相对时长/DST-hole/commit 钉形（tclClock.c 的
# ClockValidDate 两阶段 + ClockCalcRelTime + ClockScanCommit 面），
# 2026-12-10。全定值（无 now 依赖；TZData 面 = rtcl/oracle 同源 zoneinfo）。
proc t {s args} {
    set ::errorCode NONE
    set cmd [list clock scan $s]
    foreach {k v} $args { lappend cmd $k $v }
    set code [catch {uplevel 1 $cmd} r]
    if {$code} { set ec $::errorCode } else { set ec NONE }
    puts "$code|$ec|$r"
}
proc f {s args} {
    set ::errorCode NONE
    set cmd [list clock format $s]
    foreach {k v} $args { lappend cmd $k $v }
    set code [catch {uplevel 1 $cmd} r]
    if {$code} { set ec $::errorCode } else { set ec NONE }
    puts "$code|$ec|$r"
}
# ── 校验 stage-1（46 组七形 + iso 年 + 24:00 特形 + validate 0/1）──
t {2024-02-30} -format {%Y-%m-%d} -base 0 -gmt true
t {2024-13-01} -format {%Y-%m-%d} -base 0 -gmt true
t {2023-02-29} -format {%Y-%m-%d} -base 0 -gmt true
t {2024-02-29 25:00} -format {%Y-%m-%d %H:%M} -base 0 -gmt true
t {2024-02-29 12:70} -format {%Y-%m-%d %H:%M} -base 0 -gmt true
t {2024-02-29 12:61} -format {%Y-%m-%d %H:%M} -base 0 -gmt true
t {2024-02-28 24:00} -format {%Y-%m-%d %H:%M} -base 0 -gmt true
t {2024-02-28 24:01} -format {%Y-%m-%d %H:%M} -base 0 -gmt true
t {2024-02-30} -format {%Y-%m-%d} -base 0 -gmt true -validate false
t {2024-02-30} -format {%Y-%m-%d} -base 0 -gmt true -validate 1
t {99999-01-01} -format {%Y-%m-%d} -base 0 -gmt true
t {-1-01-01} -format {%Y-%m-%d} -base 0 -gmt true
t {2024 400} -format {%Y %j} -base 0 -gmt true
t {2024-01-01 00:00:61} -format {%Y-%m-%d %H:%M:%S} -base 0 -gmt true
t {12 am 13:00} -format {%I %p %H:%M} -base 0 -gmt true
t {13 am} -format {%H %p} -base 0 -gmt true
# 自由格式校验（free scan 的 ClockValidDate 接入面）
t {13:00 am} -base 946602000 -gmt true
t {23:70} -base 946602000 -gmt true
t {23:00:70} -base 946602000 -gmt true
t {29 Feb 2017} -base 946602000 -gmt true
t {0 Feb 2017} -base 946602000 -gmt true
t {13/13/2017} -base 946602000 -gmt true
t {70-01-01} -base 946602000 -gmt true
t {Sat Jan 02 00:00:00 1970} -base 946602000 -gmt true
t {1-0-2} -base 946602000 -gmt true
# ── 星期一致性（stage-2 day of week；46.16 组）───────────────
t {2016-02-29 Mon} -format {%Y-%m-%d %a} -base 0 -gmt true
t {2016-03-01 Tue} -format {%Y-%m-%d %a} -base 0 -gmt true
t {2016-02-29 Tue} -format {%Y-%m-%d %a} -base 0 -gmt true
t {2016-02-29 Monday} -format {%Y-%m-%d %A} -base 0 -gmt true
t {2016-02-27 Sat} -format {%Y-%m-%d %a} -base 0 -gmt true
# 顺钉 errorCode 词含空格的 list 花括号渲染（badOption 值空格形）。
t {2440588 Sat} {%G W%V %a} -base 0 -gmt true
# ── mmdd !~ ddd（ambiguous day，需 month 在席）+ ddd 优先 ────
t {0101 002} -format {%m%d %j} -base 0 -gmt true
t {0101 001} -format {%m%d %j} -base 0 -gmt true
t {0131 031} -format {%m%d %j} -base 0 -gmt true
t {1970001 02} -format {%Y%j %d} -base 0 -gmt true
t {1970001 03} -format {%Y%j %d} -base 0 -gmt true
t {001 02} -format {%j %d} -base 0 -gmt true
t {002 01} -format {%j %d} -base 0 -gmt true
t {2024061 30} -format {%Y%j %d} -base 0 -gmt true
# ── DST-hole（46.19 组 + 34.69/70 面；free scan -valid 默认开）──
t {2017-03-26 01:59:59} -timezone Europe/Berlin -format {%Y-%m-%d %H:%M:%S}
t {2017-03-26 02:00:00} -timezone Europe/Berlin
t {2017-03-26 02:59:59} -timezone Europe/Berlin
t {2017-03-26 03:00:00} -timezone Europe/Berlin -format {%Y-%m-%d %H:%M:%S}
t {2017-10-29 01:59:59} -timezone Europe/Berlin -format {%Y-%m-%d %H:%M:%S}
t {2017-10-29 02:00:00} -timezone Europe/Berlin -format {%Y-%m-%d %H:%M:%S}
t {2017-03-12 02:00:00} -timezone America/New_York
t {2017-11-05 01:59:59} -timezone America/New_York -format {%Y-%m-%d %H:%M:%S}
t {2017-03-26 02:00:00} -timezone Europe/Berlin -validate false -format {%Y-%m-%d %H:%M:%S}
# ── 相对时长 × DST（34 组；中转 UTC 面）──────────────────────
t {+24 hours} -base 1490524800 -timezone Europe/Berlin -format {%Y-%m-%d %H:%M:%S}
t {1 day} -base 1490524800 -timezone Europe/Berlin -format {%Y-%m-%d %H:%M:%S}
t {+24 hours} -base 1509237600 -timezone Europe/Berlin -format {%Y-%m-%d %H:%M:%S}
t {1 day} -base 1509237600 -timezone Europe/Berlin -format {%Y-%m-%d %H:%M:%S}
t {+24 hours} -base 1488213600 -timezone America/New_York -format {%Y-%m-%d %H:%M:%S}
t {1 month} -base 1488213600 -timezone America/New_York -format {%Y-%m-%d %H:%M:%S}
t {5 years 18 months 387 days} -base 0 -gmt true -format {%a, %b %d, %Y} -locale en_US_roman
t {5 years 18 months 387 days next Jan} -base 0 -gmt true -format {%a, %b %d, %Y} -locale en_US_roman
t {5 years 18 months 387 days next January Fri} -base 0 -gmt true -format {%a, %b %d, %Y} -locale en_US_roman
t {2 monday} -base 689952000 -gmt true -format {%Y-%m-%d} -gmt true
t {monday 1 week ago} -base 722726400 -gmt true -format {%Y-%m-%d} -gmt true
t {2 days 2 hours ago} -base 946598400 -gmt true
t {next thursday} -base 947116800 -gmt true -format {%b %d, %Y} -gmt true
t {next week} -base 947116800 -gmt true -format {%b %d, %Y} -gmt true
t {next month} -base 947116800 -gmt true -format {%b %d, %Y} -gmt true
t {next year} -base 947116800 -gmt true -format {%b %d, %Y} -gmt true
t {friday week ago} -base 947116800 -gmt true -format {%Y-%m-%d} -gmt true
t {-1 week} -base 947116800 -gmt true -format {%Y-%m-%d} -gmt true
# ── 34.16/34.53 iso & o_merid 面 ────────────────────────────
t {19921023T00:00:00} -base 0 -format {%b %d, %Y %H:%M:%S}
t {1992-10-23T00:00:00} -base 0 -format {%b %d, %Y %H:%M:%S}
t {5 am} -base 946645200 -gmt true
t {5 pm} -base 946645200 -gmt true
t {12:00-0800} -base 946645200 -gmt true
# ── clock add weekdays 面（30.29/30.30 简化形）───────────────
t {2016-02-27} -format {%Y-%m-%d} -base 0 -gmt true
f [clock scan {2016-02-27} -base 0 -gmt true] 0 weekdays -format {%Y-%m-%d} -gmt true
f [clock scan {2016-02-27} -base 0 -gmt true] 1 weekdays -format {%Y-%m-%d} -gmt true
f [clock scan {2016-02-27} -base 0 -gmt true] 3 weekdays -format {%Y-%m-%d} -gmt true
f [clock scan {2016-02-27} -base 0 -gmt true] -3 weekdays -format {%Y-%m-%d} -gmt true
f [clock scan {2016-02-27} -base 0 -gmt true] 2 days -format {%Y-%m-%d} -gmt true
f [clock scan {2016-02-27} -base 0 -gmt true] -1 week -format {%Y-%m-%d} -gmt true
