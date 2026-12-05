# clock configure 面矩阵（ARCH-TODO E3 守卫，2026-12-05）：
# 全 11 选项存取闭环 + SET 形结果语义（值是末参 → SET 随 GET；year 族
# SET 立即回值）+ badOption ", or " 列举形 + -validate 接 clock scan
# -format 的七形日期校验（oracle 初始 = 开：defFlags = CLF_VALIDATE）。
# 未钉（KNOWN-STUBS K5-K8）：-max-jdn 强制、-setup-tz 归一化、-clear
# 缓存、-current-locale 初始环境值。探针所有 scan 均全字段 -format
#（无 -base 依赖 → 双引擎确定性）。
set c ::tcl::unsupported::clock::configure
puts "v-init:[$c -validate]"
puts "dl-init:[$c -default-locale]"
puts "cl-init:[$c -current-locale]|"
puts "yc:[$c -year-century] cs:[$c -century-switch] min:[$c -min-year] max:[$c -max-year]"
puts "jdn:[$c -max-jdn]"
puts "setv:[$c -validate 0] after:[$c -validate]"
puts "setloc:[$c -default-locale fr_FR] after:[$c -default-locale]"
puts "setyc:[$c -year-century 1990] cs-after:[$c -century-switch]"
catch {$c -year-century xx} m; puts "badint:$m"
catch {$c -validate zz} m; puts "badbool:$m"
catch {$c -max-jdn xx} m; puts "baddbl:$m"
$c -validate 1
catch {clock scan {2024-02-30} -format {%Y-%m-%d}} m; puts "1:$m|[set ::errorCode]"
catch {clock scan {2024-13-01} -format {%Y-%m-%d}} m; puts "2:$m|[set ::errorCode]"
catch {clock scan {2024-02-29 25:00} -format {%Y-%m-%d %H:%M}} m; puts "3:$m|[set ::errorCode]"
catch {clock scan {2024-02-29 12:70} -format {%Y-%m-%d %H:%M}} m; puts "4:$m|[set ::errorCode]"
catch {clock scan {2024-02-29 12:61} -format {%Y-%m-%d %H:%M}} m; puts "5:$m|[set ::errorCode]"
puts "ok:[catch {clock scan {2024-02-29} -format {%Y-%m-%d}} m]:$m"
$c -validate 0
puts "off:[catch {clock scan {2024-02-30} -format {%Y-%m-%d}} m]:$m"
$c -validate 1
$c -min-year 2030
catch {clock scan {2024-02-28} -format {%Y-%m-%d}} m; puts "6:$m|[set ::errorCode]"
$c -min-year -2147483648
$c -max-year 2020
catch {clock scan {2030-02-28} -format {%Y-%m-%d}} m; puts "7:$m|[set ::errorCode]"
$c -max-year 2147483647
catch {clock scan {2024-02-30 25:00} -format {%Y-%m-%d %H:%M}} m; puts "8:$m|[set ::errorCode]"
catch {clock scan {2024-02-28 24:00} -format {%Y-%m-%d %H:%M}} m2; puts "9:$m2"
catch {$c -bogus} m; puts "10:$m"
puts "setup:[$c -setup-tz :FOO] back:[$c -setup-tz]"
