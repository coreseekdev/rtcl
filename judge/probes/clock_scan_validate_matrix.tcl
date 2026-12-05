# clock scan -validate 七形校验矩阵（ARCH-TODO E3 守卫，2026-12-05）：
# ClockValidDate stage-1 移植面——invalid year/month/day/day of year/
# time (hour)/time (minutes)/time 七形 + -validate 0 全关 + 24:00 特形。
# 错误形 = unable to convert input string: <msg> + CLOCK invInpStr <code>。
# 未钉（KNOWN-STUBS K10-K13）：ambiguous year/day、day-of-week、
# out-of-time、maxJDN、自由格式校验。所有 scan 全字段 -format。
set c ::tcl::unsupported::clock::configure
catch {clock scan {2024-02-30} -format {%Y-%m-%d}} m; puts "day:$m|[set ::errorCode]"
catch {clock scan {2024-13-01} -format {%Y-%m-%d}} m; puts "month:$m|[set ::errorCode]"
catch {clock scan {2024-02-30} -format {%Y-%m-%d}} m; puts "leapday:$m|[set ::errorCode]"
catch {clock scan {2023-02-29} -format {%Y-%m-%d}} m; puts "nonleap:$m|[set ::errorCode]"
catch {clock scan {2024-02-29 25:00} -format {%Y-%m-%d %H:%M}} m; puts "hour:$m|[set ::errorCode]"
catch {clock scan {2024-02-29 12:70} -format {%Y-%m-%d %H:%M}} m; puts "minute:$m|[set ::errorCode]"
catch {clock scan {2024-02-29 12:61} -format {%Y-%m-%d %H:%M}} m; puts "second:$m|[set ::errorCode]"
puts "ok2400:[catch {clock scan {2024-02-28 24:00} -format {%Y-%m-%d %H:%M}} m]:$m"
catch {clock scan {2024-02-28 24:01} -format {%Y-%m-%d %H:%M}} m; puts "2401:$m|[set ::errorCode]"
puts "leapok:[catch {clock scan {2024-02-29} -format {%Y-%m-%d}} m]:$m"
$c -validate 0
puts "off:[catch {clock scan {2024-02-30} -format {%Y-%m-%d}} m]:$m"
$c -validate 1
$c -min-year 2030
catch {clock scan {2024-02-28} -format {%Y-%m-%d}} m; puts "minyear:$m|[set ::errorCode]"
$c -min-year -2147483648
$c -max-year 2020
catch {clock scan {2030-02-28} -format {%Y-%m-%d}} m; puts "maxyear:$m|[set ::errorCode]"
$c -max-year 2147483647
puts "doy-ok:[catch {clock scan {2024 060} -format {%Y %j}} m]:$m"
