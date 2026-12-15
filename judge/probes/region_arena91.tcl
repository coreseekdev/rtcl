# region_arena91 — 区域分配器实现批（per-epoch arena，窄区首期形）钉形。
# 本批 = 纯内存面重构（行为面逐字节零变化）：concat/format/subst/join/
# split/string range·map、变量写、数组键收编、lappend 容器插入、错误值
# 面跨 catch/return -options、协程 yield、upvar/level0、rep 面——
# 全部走区提升咽喉（结果漏斗/写守卫/容器插入/键收编/错误 Value 面）。
# oracle 9.1.0 逐字节钉形（2026-12-15）。
proc t {label script} { set c [catch {uplevel 1 $script} r]; puts "$label|$c|$r" }

# ── 1. 大串结果构造与跨命令存活（漏斗提升 × 变量写守卫）──────────
set big [string repeat "abcdefghij" 40]
t concat_big {set x [concat $big ! $big]; string length $x}
t concat_head {string range $big 0 12}
t repeat_len {string length [string repeat "xyz" 300]}
t map_big {string length [string map {a A} $big]}
t range_mid {string range [string repeat "0123456789" 50] 97 103}
t format_big {string length [format "%s|%s|%d" $big $big 42]}
t join_big {join [list $big $big $big] ,}
t subst_big {string length [subst {$big.$big.$big}]}
# 变量写后隔多条命令再读（写守卫 + 区回卷后字节完好）
set kept $big
t kept_len {string length $kept}
t kept_eq [list expr [list [string length $kept] == 400]]
t kept_slice {string range $kept 390 399}
append kept TAIL_more_than_sixteen_bytes_long_here
t kept_append {string range $kept 395 430}

# ── 2. 列表/字典容器插入（插入咽喉逐元素提升）─────────────────────
set lst {}
lappend lst $big [string toupper $big] {literal_longer_than_sixteen_bytes}
lappend lst [concat $big end]
t lappend_len {llength $lst}
t lappend_2 {string length [lindex $lst 2]}
t lappend_3 {string length [lindex $lst 3]}
t lappend_last_tail {string range [lindex $lst 3] 396 400}
t lrange_mid {string length [lrange $lst 1 2]}
set d [dict create]
dict set d $big v1
dict set d k2 [concat $big v2]
dict set d k3 [string repeat "keymaterial" 30]
t dict_keys {llength [dict keys $d]}
t dict_get_big {string length [dict get $d $big]}
t dict_get_k2 {string length [dict get $d k2]}
t dict_for_sum {set s 0; dict for {k v} $d {incr s [string length $k]; incr s [string length $v]}; set s}
set arr($big) [concat $big av]
t arr_key {string length $arr($big)}
t arr_exists {array exists arr}
t arr_names {llength [array names arr $big]}

# ── 3. 循环内反复构造（子区栈逐命令回卷——循环下行为不变）────────
t loop_acc {set s ""; set i 0; while {$i < 200} {append s "chunk_[format %03d $i]_"; incr i}; string length $s}
t loop_tail {set s ""; set i 0; while {$i < 200} {append s "chunk_[format %03d $i]_"; incr i}; string range $s 1979 1999}
t foreach_build {set out {}; foreach w {aa bb cc dd ee ff gg hh ii jj kk ll mm nn oo pp qq rr ss tt} {lappend out "$w-$w-$w-$w"}; string length [join $out +]}
t for_build {set s ""; for {set i 0} {$i < 100} {incr i} {set s "[string repeat x 30]$s"}; string length $s}

# ── 4. 错误值面跨命令边界（catch / proc 链 / return -options）────
proc maker {n} { return [string repeat "M" $n] }
t proc_big_result {string length [maker 500]}
proc failer {} { error [string repeat "E" 300] }
t catch_err_len {catch {failer} m; string length $m}
t catch_err_head {string range $m 0 5}
t errinfo_has {expr {[string first "EEEEEE" $::errorInfo] >= 0}}
proc rethrow {} { failer }
t catch_nested {catch {rethrow} m2; string length $m2}
proc retcode {} { return -code error -errorcode {CUSTOM X 1} [maker 120] }
t catch_retcode {catch {retcode} m3 o3; list [string length $m3] [dict get $o3 -errorcode]}
t catch_opts_len {string length $m3}
proc opts_pass {n} { return -code error -options [list -errorcode {OPT 2}] [maker $n] }
t catch_ret_opts {catch {opts_pass 250} m4 o4; list [string length $m4] [dict get $o4 -errorcode]}
t big_in_return_level {catch {return [maker 400]} m5; string length $m5}
# catch 内多命令：内层失败命令的区不提前回卷（开放问题 1/5 钉形）
t catch_multi {catch {set a [maker 100]; failer; set b [maker 200]} m6; string length $m6}
t catch_multi_a {string length $a}
proc try_body {} { try { failer } trap {CUSTOM *} {em eo} { return "trapped:[string length $em]" } }
t try_trap {try_body}
t try_finally {try { maker 80 } finally { set fin 1 }; set fin}

# ── 5. 协程 yield 大值跨挂起/恢复 ─────────────────────────────────
proc producer {} { yield [maker 300]; yield [concat second [string repeat "s" 30]]; return done }
coroutine coop producer
t coro_first {string length [coop]}
t coro_second {string length [coop]}
t coro_done {coop}

# ── 6. upvar / level0 / 过程参数面（level0 提升）─────────────────
proc level_user {args} { info level 0 }
t level0_shape [list expr {[string first "level_user" [level_user [maker 60]]] >= 0}]
proc argsholder {args} { concat {*}$args }
t args_form {string length [argsholder $big $big]}
proc upvar_test {} { upvar 0 kept linked; set linked [concat linked [string repeat u 30]]; string length $linked }
t upvar_len {upvar_test}
t upvar_after {string range $kept 0 5}

# ── 7. rep 面（开放问题 7）不在本探针：representation 输出为既有
# 已知发散面（probes-known/cmp_unsupported），区批不改其字节——稳定性
# 以实现批 rtcl 前后自对拍另证。

# ── 8. 拼接词 v$n 形（bytecode Concat 词装配 × 写守卫）───────────
set v $big
t interp_word {set n 42; set key "$v[$n]"; string length $key}
t interp_word_read {string range $key 398 401}
set arr2($v!suffix) [concat vv $big]
t arr2_dynkey {string length $arr2($v!suffix)}

# ── 9. 深层 proc 链回传大值（tailcall 面 / 多层帧）───────────────
proc deep1 {n} { return [deep2 $n] }
proc deep2 {n} { return [deep3 $n] }
proc deep3 {n} { return [string repeat "D" $n] }
t deep_chain {string length [deep1 600]}
proc deep_tail {} { return [tailcall deep3 450] }
t deep_tailcall {string length [deep_tail]}

puts "region_arena91|done"
