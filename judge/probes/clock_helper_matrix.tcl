# Probe: ::tcl::clock:: date-dict helpers（tclClock.c 源移植）——
# GetDateFields（TZData 缺席错误面/在席三格行成功形/全字段字典序/
# era-整数校验）、ConvertLocalToUTC（表协议不完整即 localseconds-not-
# found 钉死错形）、JulDay 双面（era 精确 CE|BCE/键集 dayOfMonth 与
# iso8601 行/儒略-公历分水岭 1582-10）、catch 委托（usage 嵌调用名）。
# TZData 真表（olson 行集）行走 = 非可移植 succ 面，探针只钉可移植子集。
proc p {tag script} { if {[catch {uplevel 1 $script} m]} {puts "$tag|ERR|$m"} else {puts "$tag|OK|$m"} }
p getdf {::tcl::clock::GetDateFields 0 UTC 2361222}
p getdf-arity {::tcl::clock::GetDateFields}
p getdf-badsec {::tcl::clock::GetDateFields xx UTC 2361222}
p cvt {set d [dict create localseconds 0]; ::tcl::clock::ConvertLocalToUTC $d UTC 2361222}
p cvt-nokey {set d [dict create zz 1]; ::tcl::clock::ConvertLocalToUTC $d UTC 2361222}
p cvt-arity {::tcl::clock::ConvertLocalToUTC}
p jd {set d [dict create year 2026 month 12 day 5]; ::tcl::clock::GetJulianDayFromEraYearMonthDay $d 2361222}
p jd-arity {::tcl::clock::GetJulianDayFromEraYearMonthDay}
p jw {set d [dict create year 2026 week 49 dayOfWeek 6]; ::tcl::clock::GetJulianDayFromEraYearWeekDay $d 2361222}
p catch {::tcl::clock::catch {expr {1+1}} r; set r}
p catch-arity {::tcl::clock::catch}
p jd-era {set d [dict create era ce year 2026 month 12 day 5]; ::tcl::clock::GetJulianDayFromEraYearMonthDay $d 2361222}
p jw-era {set d [dict create era ce year 2026 week 49 dayOfWeek 6]; ::tcl::clock::GetJulianDayFromEraYearWeekDay $d 2361222}
p jd-md {set d [dict create era CE year 2026 month 12 dayOfMonth 5]; ::tcl::clock::GetJulianDayFromEraYearMonthDay $d 2361222}
p jd-md-1582 {set d [dict create era CE year 1582 month 10 dayOfMonth 15]; ::tcl::clock::GetJulianDayFromEraYearMonthDay $d 2361222}
p jd-md-1582j {set d [dict create era CE year 1582 month 10 dayOfMonth 4]; ::tcl::clock::GetJulianDayFromEraYearMonthDay $d 2361222}
p jd-bce {set d [dict create era BCE year 45 month 1 dayOfMonth 1]; ::tcl::clock::GetJulianDayFromEraYearMonthDay $d 2361222}
p jw-ce {set d [dict create era CE iso8601Year 2026 iso8601Week 49 dayOfWeek 6]; ::tcl::clock::GetJulianDayFromEraYearWeekDay $d 2361222}
p jw-badint {set d [dict create era CE iso8601Year xx iso8601Week 49 dayOfWeek 6]; ::tcl::clock::GetJulianDayFromEraYearWeekDay $d 2361222}
p jd-badchng {set d [dict create era CE year 2026 month 12 dayOfMonth 5]; ::tcl::clock::GetJulianDayFromEraYearMonthDay $d xx}
p cvt-fulldict {set d [dict create localseconds 0 tzname GMT tzoffset 0]; ::tcl::clock::ConvertLocalToUTC $d GMT 2361222}
p getdf-gmt {::tcl::clock::GetDateFields 86400 GMT 2361222}
# 4 格行（tzname 确定性）——3 格行 = oracle tzName UB 面（泄漏随调
# 用史变，clk2 干净态 {} vs 矩阵探针调用名；顶层形段错误；不可钉）。
set ::tcl::clock::TZData(:FOO) [list [list 0 0 0 GMT]]
p getdf-tzdata {::tcl::clock::GetDateFields 0 :FOO 2361222}
p cvt-tzdata {set d [dict create localseconds 0]; ::tcl::clock::ConvertLocalToUTC $d :FOO 2361222}
