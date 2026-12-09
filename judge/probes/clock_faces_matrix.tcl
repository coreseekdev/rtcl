# Probe: clock faces 矩阵（约束②裁决 A 的退役回归网）——
# format/scan/add 的输出面在「退役 libc-TZ 链 → clock.tcl 钩子链」前后
# 必须逐字节不变。全部显式 -base/绝对秒（确定性），错误面以 catch+opts
# 钉形。不含 usage/ensemble 成员面（clock_ensemble_surface 另钉）。
proc p {tag script} {
    set code [catch {uplevel 1 $script} r opts]
    set ec [expr {[dict exists $opts -errorcode] ? [dict get $opts -errorcode] : {-}}]
    puts "$tag|$code|[string map [list \n { | }] $r]|$ec"
}

# ── format：% 转换底面（C 端 % 转换 = tclClockFmt.c 对应物，保留面）──
p f-default {clock format 0}
p f-gmt {clock format 0 -gmt 1}
p f-gmt-fmt {clock format 0 -gmt true -format {%Y-%m-%d %H:%M:%S %Z %z}}
p f-tz-sh {clock format 0 -timezone Asia/Shanghai}
p f-tz-ny {clock format 0 -timezone America/New_York}
p f-tz-berlin {clock format 123456789 -timezone Europe/Berlin -format {%Y-%m-%dT%H:%M:%S%z %Z}}
p f-tz-sydney {clock format 1700000000 -timezone Australia/Sydney -format {%Y-%m-%d %H:%M:%S %Z}}
p f-tz-utc {clock format 1700000000 -timezone UTC -format {%Y-%m-%d %H:%M:%S %Z}}
p f-tz-gmt-name {clock format 1700000000 -timezone GMT -format {%Y-%m-%d %H:%M:%S %Z}}
p f-tz-colon {clock format 1700000000 -timezone :Asia/Tokyo -format {%Y-%m-%d %H:%M:%S %z}}
p f-specs {clock format 1700000000 -gmt 1 -format {%Y %y %m %d %e %H %I %M %S %p %P %a %A %b %B %j %w %Z %z %s %%}}
p f-DT {clock format 1700000000 -gmt 1 -format {%D %T}}
p f-c {clock format 1700000000 -gmt 1 -format {%c}}
p f-n-t {clock format 1700000000 -gmt 1 -format {a%n b%t c}}
p f-unknown-spec {clock format 1700000000 -gmt 1 -format {%q x}}
p f-lit {clock format 1700000000 -gmt 1 -format {literal {braces} %H}}
p f-neg {clock format -86400 -gmt 1 -format {%Y-%m-%d %H:%M:%S}}
p f-1582 {clock format -12218579516 -gmt 1 -format {%Y-%m-%d %H:%M:%S}}
p f-julian-era {clock format -1000000000000 -gmt 1 -format {%Y-%m-%d}}
p f-far-future {clock format 253402300799 -gmt 1 -format {%Y-%m-%d}}
p f-leap-day {clock format 951782400 -gmt 1 -format {%Y-%m-%d %j}}
p f-wday {clock format 1700000000 -gmt 1 -format {%A %a %u}}
p f-notint {clock format xx -gmt 1}
p f-badopt {clock format 0 -oops badflag}
p f-badtz {clock format 0 -timezone :NOWHERE}
p f-gmttz {clock format 0 -timezone :GMT -gmt true}
p f-locale-ignored {clock format 0 -gmt 1 -locale en_us -format {%Y-%m-%d}}
p f-epoch0-berlin {clock format 0 -timezone Europe/Berlin -format {%Y-%m-%d %H:%M:%S %z %Z}}

# ── scan：-format 面（strptime 语义 + 校验）──
p s-fmt-iso {clock scan {2000-01-02} -base 0 -gmt 1 -format {%Y-%m-%d}}
p s-fmt-full {clock scan {2000-01-02 03:04:05} -base 0 -gmt 1 -format {%Y-%m-%d %H:%M:%S}}
p s-fmt-y2 {clock scan {99-01-02} -base 0 -gmt 1 -format {%y-%m-%d}}
p s-fmt-y37 {clock scan {37-01-02} -base 0 -gmt 1 -format {%y-%m-%d}}
p s-fmt-j {clock scan {036} -base 951782400 -gmt 1 -format {%j}}
p s-fmt-s {clock scan {158400} -base 0 -gmt 1 -format {%s}}
p s-fmt-z {clock scan {2000-01-02 03:04:05 +0130} -base 0 -gmt 1 -format {%Y-%m-%d %H:%M:%S %z}}
p s-fmt-zcolon {clock scan {2000-01-02 03:04:05 +01:30} -base 0 -gmt 1 -format {%Y-%m-%d %H:%M:%S %z}}
p s-fmt-Z {clock scan {2000-01-02 03:04:05 PST} -base 0 -format {%Y-%m-%d %H:%M:%S %Z}}
p s-fmt-Zbad {clock scan {2000-01-02 03:04:05 QQQ} -base 0 -format {%Y-%m-%d %H:%M:%S %Z}}
p s-fmt-p {clock scan {2000-01-02 12:30:00 pm} -base 0 -gmt 1 -format {%Y-%m-%d %I:%M:%S %p}}
p s-fmt-p12am {clock scan {2000-01-02 12:30:00 am} -base 0 -gmt 1 -format {%Y-%m-%d %I:%M:%S %p}}
p s-fmt-B {clock scan {February 03, 2000} -base 0 -gmt 1 -format {%B %d, %Y}}
p s-fmt-b {clock scan {Feb 3 2000} -base 0 -gmt 1 -format {%b %d %Y}}
p s-fmt-e {clock scan { 3} -base 951782400 -gmt 1 -format {%e}}
p s-fmt-mismatch {clock scan {2000-01-02x} -base 0 -gmt 1 -format {%Y-%m-%d}}
p s-fmt-trailws {clock scan {2000-01-02 } -base 0 -gmt 1 -format {%Y-%m-%d}}
p s-fmt-leadws {clock scan {  2000-01-02} -base 0 -gmt 1 -format {%Y-%m-%d}}
p s-fmt-missing {clock scan {03:04:05} -base 951782400 -gmt 1 -format {%H:%M:%S}}
p s-fmt-nomonth {clock scan {1999} -base 951782400 -gmt 1 -format {%Y}}
p s-fmt-time-only-base {clock scan {12:00} -base 951782400 -gmt 1 -format {%H:%M}}
p s-fmt-invalid-day {clock scan {2000-02-30} -base 0 -gmt 1 -format {%Y-%m-%d}}
p s-fmt-invalid-mo {clock scan {2000-13-01} -base 0 -gmt 1 -format {%Y-%m-%d}}
p s-fmt-invalid-yd {clock scan {2000 366} -base 0 -gmt 1 -format {%Y %j}}
p s-fmt-invalid-hour {clock scan {2000-01-02 25:00:00} -base 0 -gmt 1 -format {%Y-%m-%d %H:%M:%S}}
p s-fmt-invalid-min {clock scan {2000-01-02 12:99:00} -base 0 -gmt 1 -format {%Y-%m-%d %H:%M:%S}}
p s-fmt-invalid-sec {clock scan {2000-01-02 12:00:99} -base 0 -gmt 1 -format {%Y-%m-%d %H:%M:%S}}
p s-fmt-day24 {clock scan {2000-01-02 24:00:00} -base 0 -gmt 1 -format {%Y-%m-%d %H:%M:%S}}
p s-fmt-badzone-name {clock scan {2000-01-02} -base 0 -timezone :NOWHERE -format {%Y-%m-%d}}
p s-fmt-tz-ny-dst {clock scan {2020-07-04 12:00:00} -base 0 -timezone America/New_York -format {%Y-%m-%d %H:%M:%S}}
p s-fmt-tz-ny-winter {clock scan {2020-01-04 12:00:00} -base 0 -timezone America/New_York -format {%Y-%m-%d %H:%M:%S}}

# ── scan：自由格式面（ClockFreeScan 对应物）──
p s-free-epoch0 {clock scan {} -base 0 -gmt 1}
p s-free-iso {clock scan {2000-01-02} -base 0 -gmt 1}
p s-free-isoT {clock scan {2000-01-02T03:04:05Z} -base 0 -gmt 1}
p s-free-iso-off {clock scan {2000-01-02T03:04:05+0130} -base 0 -gmt 1}
p s-free-iso-space {clock scan {2000-01-02 03:04:05} -base 0 -gmt 1}
p s-free-iso-noZ-t {clock scan {2000-01-02T03:04} -base 0 -gmt 1}
p s-free-yyyymmdd {clock scan {20000102} -base 0 -gmt 1}
p s-free-mdy {clock scan {1/2/2000} -base 0 -gmt 1}
p s-free-mdy2 {clock scan {1/2} -base 0 -gmt 1}
p s-free-md {clock scan {1/2/00} -base 0 -gmt 1}
p s-free-mon-day {clock scan {Jan 2, 2000} -base 0 -gmt 1}
p s-free-mon-day-noc {clock scan {Jan 2 2000} -base 0 -gmt 1}
p s-free-day-mon {clock scan {2 Jan 2000} -base 0 -gmt 1}
p s-free-d-mon-y {clock scan {2-Jan-2000} -base 0 -gmt 1}
p s-free-d-mon-y2 {clock scan {2-Jan-00} -base 0 -gmt 1}
p s-free-sept {clock scan {2 Sept 2000} -base 0 -gmt 1}
p s-free-abbrev-ja {clock scan {2 Ja 2000} -base 0 -gmt 1}
p s-free-time {clock scan {12:00} -base 0 -gmt 1}
p s-free-time-s {clock scan {12:30:45} -base 0 -gmt 1}
p s-free-3pm {clock scan {3pm} -base 0 -gmt 1}
p s-free-3-pm {clock scan {3 pm} -base 0 -gmt 1}
p s-free-hhmm {clock scan {2000} -base 0 -gmt 1}
p s-free-hmm {clock scan {123} -base 0 -gmt 1}
p s-free-h1 {clock scan {2} -base 0 -gmt 1}
p s-free-time-12am {clock scan {12:00 am} -base 0 -gmt 1}
p s-free-time-12pm {clock scan {12:00 pm} -base 0 -gmt 1}
p s-free-time-with-date {clock scan {Jan 2, 2000 12:30 pm} -base 0 -gmt 1}
p s-free-2times {clock scan {12:00 13:00} -base 0 -gmt 1}
p s-free-wd {clock scan {friday} -base 0 -gmt 1}
p s-free-wd-next {clock scan {next friday} -base 0 -gmt 1}
p s-free-wd-last {clock scan {last friday} -base 0 -gmt 1}
p s-free-wd-mon {clock scan {monday} -base 0 -gmt 1}
p s-free-wd-amb {clock scan {sun} -base 0 -gmt 1}
p s-free-tomorrow {clock scan {tomorrow} -base 0 -gmt 1}
p s-free-yesterday {clock scan {yesterday} -base 0 -gmt 1}
p s-free-today {clock scan {today} -base 0 -gmt 1}
p s-free-now {clock scan {now} -base 0 -gmt 1}
p s-free-rel {clock scan {2 days} -base 0 -gmt 1}
p s-free-rel-ago {clock scan {2 days ago} -base 0 -gmt 1}
p s-free-rel-mix {clock scan {2 days 3 hours ago} -base 0 -gmt 1}
p s-free-rel-mix2 {clock scan {2 days ago 3 hours} -base 0 -gmt 1}
p s-free-rel-week {clock scan {1 fortnight} -base 0 -gmt 1}
p s-free-rel-month {clock scan {1 month} -base 951782400 -gmt 1}
p s-free-rel-year {clock scan {1 year} -base 951782400 -gmt 1}
p s-free-rel-bare {clock scan {days} -base 0 -gmt 1}
p s-free-next-mon {clock scan {next june} -base 0 -gmt 1}
p s-free-last-mon {clock scan {last june} -base 0 -gmt 1}
p s-free-last-mon-y {clock scan {last june 2005} -base 0 -gmt 1}
p s-free-est {clock scan {est} -base 0 -gmt 1}
p s-free-edt {clock scan {edt} -base 0 -gmt 1}
p s-free-est5edt {clock scan {est5edt} -base 0 -gmt 1}
p s-free-mil {clock scan {z} -base 0 -gmt 1}
p s-free-mil-n {clock scan {n} -base 0 -gmt 1}
p s-free-mil-m {clock scan {m} -base 0 -gmt 1}
p s-free-off {clock scan {+0100} -base 0 -gmt 1}
p s-free-off-neg {clock scan {-0130} -base 0 -gmt 1}
p s-free-zone-date {clock scan {2000-01-02 est} -base 0 -gmt 1}
p s-free-zone-date-edt {clock scan {2000-01-02 edt} -base 0 -gmt 1}
p s-free-syntax {clock scan {1st} -base 0 -gmt 1}
p s-free-syntax2 {clock scan {2000.01.02} -base 0 -gmt 1}
p s-free-2off {clock scan {2000-01-02 -0100 +0200} -base 0 -gmt 1}
p s-free-tz-ny {clock scan {2020-07-04 12:00} -base 0 -timezone America/New_York}
p s-free-tz-fixed {clock scan {2020-07-04 12:00} -base 0 -timezone +05:00}
p s-free-tz-posix {clock scan {2020-07-04 12:00} -base 0 -timezone EST5EDT}
p s-free-neg-y {clock scan {-0001-01-01} -base 0 -gmt 1}
p s-free-dotw-rel {clock scan {friday 12:00} -base 0 -gmt 1}

# ── add：单位算术面 ──
p a-sec {clock add 0 90 seconds -gmt 1}
p a-min {clock add 0 2 minutes -gmt 1}
p a-hour {clock add 0 3 hours -gmt 1}
p a-day {clock add 0 1 day -gmt 1}
p a-week {clock add 0 2 weeks -gmt 1}
p a-month {clock add 0 1 month -gmt 1}
p a-year {clock add 0 1 year -gmt 1}
p a-multi {clock add 0 1 year 2 months 3 days 4 hours 5 minutes 6 seconds -gmt 1}
p a-order {clock add 951782400 1 day 1 month -gmt 1}
p a-order2 {clock add 951782400 1 month 1 day -gmt 1}
p a-clamp-jan31 {clock add 951782400 1 month -gmt 1}
p a-clamp-feb29 {clock add 951782400 1 year -gmt 1}
p a-neg {clock add 951782400 -1 month -gmt 1}
p a-tz-day {clock add 0 1 day -timezone America/New_York}
p a-tz-hour {clock add 0 1 hour -timezone America/New_York}
p a-weekday {clock add 0 5 weekdays -gmt 1}
p a-weekend {clock add 0 1 weekdays -gmt 1}
p a-badunit {clock add 0 1 fortnights -gmt 1}
p a-badopt {clock add 0 1 seconds -bogus 1 -gmt 1}
p a-gmttz {clock add 0 1 second -timezone :GMT -gmt true}
p a-nonnum {clock add xx 1 seconds -gmt 1}
p a-arity {clock add}
p a-arity2 {clock add 0}

# ── 读数原语（平台面，保留；只钉错误形与类型）──
p r-seconds-arity {clock seconds x}
p r-clicks-badopt {clock clicks foo}
p r-clicks-ambig {clock clicks -}
p r-clicks-ms {expr {[clock clicks -milliseconds] > 0}}
p r-clicks-us {expr {[clock clicks -microseconds] > 0}}
p r-millis {expr {[clock milliseconds] > 0}}
p r-micros {expr {[clock microseconds] > 0}}
p r-monotonic {expr {[clock monotonic] > 0}}
p r-unknown-sub {clock bogus}
p r-ambig-m {clock m}

# ── C4 引擎对批（2026-12-09）：构图规则/换算表/选项词骨架（oracle
# compo/compo2/scanopt/specmatrix/ancient/bce/wd/optpfx 探针批钉形）──
# % 换算全表（%D %R %u %C %G %V %U %W %x %X %N %k %l %g；%T 同 %X）
p x-D {clock format 1700000000 -gmt 1 -format %D}
p x-R {clock format 1700000000 -gmt 1 -format %R}
p x-u {clock format 1700000000 -gmt 1 -format %u}
p x-C {clock format 1700000000 -gmt 1 -format %C}
p x-G {clock format 1700000000 -gmt 1 -format %G}
p x-V {clock format 1700000000 -gmt 1 -format %V}
p x-U {clock format 1700000000 -gmt 1 -format %U}
p x-W {clock format 1700000000 -gmt 1 -format %W}
p x-x {clock format 1700000000 -gmt 1 -format %x}
p x-N {clock format 951782400 -gmt 1 -format %N}
p x-k {clock format 1700000000 -gmt 1 -format %k}
p x-l {clock format 1700000000 -gmt 1 -format %l}
p x-g {clock format -68478675 -gmt 1 -format %g}
p x-L-lit {clock format 1700000000 -gmt 1 -format %L}
# 古历法/年代（era 分解 + changeover 2361222）
p x-anc-1582 {clock format -12218579516 -gmt 1 -format {%Y-%m-%d %H:%M:%S | %C %G-%V-%u %U %W %y %j %w}}
p x-anc-era {clock format -1000000000000 -gmt 1 -format {%Y-%m-%d | %C %y}}
p x-anc-1811 {clock format -5000000000 -gmt 1 -format {%Y-%m-%d %C %G-%V-%u %U %W %j}}
p x-bce5 {clock format -62006188800 -gmt 1 -format {%Y-%m-%d %j|%C|%y|%G-%V-%u|%w %U %W}}
p x-bce-deep {clock format -10000000000000 -gmt 1 -format {%Y-%m-%d %j|%C|%y|%G-%V-%u}}
# 构图规则（在席替换/缺席取 base/组合后归一化——base = 2000-02-29）
set ::B 951782400
p c-y-only {clock scan {1999} -base $::B -gmt 1 -format %Y}
p c-m-only {clock scan {3} -base $::B -gmt 1 -format %m}
p c-d-only {clock scan {5} -base $::B -gmt 1 -format %d}
p c-md {clock scan {3 5} -base $::B -gmt 1 -format {%m %d}}
p c-dm {clock scan {5 3} -base $::B -gmt 1 -format {%d %m}}
p c-ym {clock scan {1999 3} -base $::B -gmt 1 -format {%Y %m}}
p c-yd {clock scan {2000 60} -base $::B -gmt 1 -format {%Y %j}}
p c-y38 {clock scan {38} -base $::B -gmt 1 -format %y}
p c-six-ok {clock scan 201212 -base 0 -gmt 1}
p c-six-bad {clock scan 200001 -base 0 -gmt 1}
p c-march {clock scan march -base 0 -gmt 1}
p c-march5 {clock scan {march 5 2001} -base 0 -gmt 1}
p c-2friday {clock scan {2 friday} -base 0 -gmt 1}
p c-3fridays {clock scan {3 fridays} -base 0 -gmt 1}
p c-epoch-kw {clock scan epoch -base 0 -gmt 1}
p c-stardate {clock scan {stardate -310000.00} -base 0 -gmt 1}
p c-jul {clock scan {1582-10-15} -base 0 -gmt 1}
p c-jul2 {clock scan {1582-10-04} -base 0 -gmt 1}
p c-this {clock scan {this 5} -base 0 -gmt 1}
p c-neg1 {clock scan -1 -base 0 -gmt 1}
p c-off1 {clock scan +01 -base 0 -gmt 1}
p c-off2 {clock scan -0100 -base 0 -gmt 1}
p c-off3 {clock scan +123 -base 0 -gmt 1}
p c-off5 {clock scan +12345 -base 0 -gmt 1}
p c-bare-day {clock scan day -base 0 -gmt 1}
p c-bare-hour {clock scan hours -base 0 -gmt 1}
p c-neg2 {clock scan -0002-03-01 -base 0 -gmt 1}
p c-2dates {clock scan {2000-01-02 2000-03-04} -base 0 -gmt 1}
p c-2ords {clock scan {next june next may} -base 0 -gmt 1}
p c-2wd {clock scan {friday monday} -base 0 -gmt 1}
p c-next2jun {clock scan {next 2 june} -base 0 -gmt 1}
p c-next2fri {clock scan {next 2 friday} -base 0 -gmt 1}
p c-lastjun {clock scan {last june} -base 0 -gmt 1}
p c-lastjun5 {clock scan {last june 5} -base 0 -gmt 1}
p c-ja {clock scan {2 Ja 2000} -base 0 -gmt 1}
p c-est5edt {clock scan {est5edt} -base 0 -gmt 1}
p c-2off {clock scan {2000-01-02 -0100 +0200} -base 0 -gmt 1}
p c-t2 {clock scan {12:00 13:00} -base 0 -gmt 1}
p c-dow-date {clock scan {2000-01-02 friday} -base 0 -gmt 1}
# 选项词骨架（前缀/重复/奇偶）
p o-dup-gmt {clock format 0 -gmt 1 -gmt 1}
p o-dup-fmt {clock format 0 -format a -format b}
p o-pfx-g {clock format 0 -g 0 -format {%Y}}
p o-pfx-tz {clock format 0 -timez GMT -format {%Z}}
p o-pfx-scan {clock scan {Jan 2 2000} -b 0 -gmt 1}
p o-pfx-add {clock add 0 1 da -gmt 1}
p o-dup-scan {clock scan x -b 0 -b 0 -gmt 1}
p o-dup-add {clock add 0 1 day -gmt 1 -gmt 0}
p o-amb-dash {clock format 0 -format x -}
p o-validate-off {clock scan {2000-13-01} -base 0 -gmt 1 -format {%Y-%m-%d} -validate off}
p o-locale-legacy {clock scan {Jan 2 2000} -base 0 -gmt 1 -locale en}
p o-unit-pfx-amb {clock add 0 1 we -gmt 1}
# weekdays 算术（ClockWeekdaysOffs）
p w-thu1 {clock add 0 1 weekdays -gmt 1}
p w-thu2 {clock add 0 2 weekdays -gmt 1}
p w-thu7 {clock add 0 7 weekdays -gmt 1}
p w-fri1 {clock add 86400 1 weekdays -gmt 1}
p w-sat1 {clock add 172800 1 weekdays -gmt 1}
p w-sun1 {clock add 259200 1 weekdays -gmt 1}
p w-mon-1 {clock add 345600 -1 weekdays -gmt 1}
p w-fri-5 {clock add 86400 -5 weekdays -gmt 1}
p w-sat-1 {clock add 172800 -1 weekdays -gmt 1}
p w-thu-7 {clock add 0 -7 weekdays -gmt 1}
