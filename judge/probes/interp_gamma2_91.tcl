# γ2 interp.test 族收敛探针（2026-12-15，oracle 逐字节钉形）。
# 覆盖 interp.test 64 失败的机制面：选项词表/limit 族（语法 + 执行）、
# bgerror/debug、别名删除语义、结果码穿越、invokehidden -global/-namespace、
# interp eval 体帧。每节输出 oracle 与 rtcl 必须逐字节一致。

# ── A. interp 选项词表与子命令错误形（interp-1.2/1.6/1.7/3.4）────────
catch {interp delete a; catch {interp delete a}}
puts "A1|[catch {interp frobox} m]|$m"
puts "A2|[catch {interp children foo bar zop} m]|$m"
puts "A3|[catch {interp slaves foo bar zop} m]|$m"

# ── B. interp limit 语法/查询面（interp-35.x）─────────────────────────
catch {interp delete li}
set li [interp create]
puts "B1|[interp limit $li commands]"
puts "B2|[interp limit $li time]"
puts "B3|[catch {interp limit $li foo} m]|$m"
puts "B4|[catch {interp limit $li commands -foobar} m]|$m"
puts "B5|[catch {interp limit $li commands -granularity foobar} m]|$m"
puts "B6|[catch {interp limit $li commands -granularity 0} m]|$m"
puts "B7|[catch {interp limit $li commands -value foobar} m]|$m"
puts "B8|[catch {interp limit $li commands -value -1} m]|$m"
puts "B9|[catch {interp limit $li time -foobar} m]|$m"
puts "B10|[catch {interp limit $li time -seconds foobar} m]|$m"
puts "B11|[catch {interp limit $li time -seconds -1} m]|$m"
puts "B12|[catch {interp limit $li time -millis foobar} m]|$m"
puts "B13|[catch {interp limit $li time -millis -1} m]|$m"
puts "B14|[catch {interp limit $li time -granularity foobar} m]|$m"
puts "B15|[catch {interp limit $li time -granularity 0} m]|$m"
puts "B16|[interp limit $li commands -granularity]"
puts "B17|[interp limit $li commands -value]"
interp limit $li commands -granularity 2
puts "B18|[interp limit $li commands -granularity]"
interp limit $li commands -value 100
puts "B19|[interp limit $li commands]"
interp limit $li commands -value {}
puts "B20|[interp limit $li commands -value]"
interp limit $li time -seconds 1 -millis 1500
puts "B21|[interp limit $li time -seconds]|[interp limit $li time -millis]"
interp limit $li time -seconds {} -milliseconds {}
puts "B22|[interp limit $li time]"
interp limit $li commands -command cbx -granularity 3 -value 9
puts "B23|[interp limit $li commands]"
interp limit $li commands -command {}
puts "B24|[interp limit $li commands -command]"
puts "B25|[catch {interp limit {} commands -value 10} m]|$m"
puts "B26|[catch {interp limit {} time -seconds 2} m]|$m"
puts "B27|[catch {interp limit} m]|$m"
puts "B28|[catch {interp limit nosuch time} m]|$m"
catch {interp delete $li}

# ── C. limit 执行面（interp-34.1/34.3/34.8/34.9 形）───────────────────
catch {interp delete lc}
set lc [interp create]
$lc eval {proc foobar {} {for {set x 0} {$x<1000000} {incr x} {pid}}}
$lc limit command -value 1000
puts "C1|[catch {$lc eval foobar} m]|$m"
catch {interp delete $lc}
catch {interp delete lt}
set lt [interp create]
set t0 [clock milliseconds]
incr t0 50
interp limit $lt time -seconds [expr {$t0 / 1000}] -milliseconds [expr {$t0 % 1000}] -granularity 1
puts "C2|[catch {$lt eval {while {1} {}}} m]|$m"
puts "C3|[catch {$lt eval {after 10000}} m]|$m"
catch {interp delete $lt}
catch {interp delete lv}
set lv [interp create]
set t1 [clock milliseconds]
incr t1 50
interp limit $lv time -seconds [expr {$t1 / 1000}] -milliseconds [expr {$t1 % 1000}] -granularity 1
puts "C4|[catch {$lv eval {set x {}; vwait x}} m]|$m"
catch {interp delete $lv}
# interp-34.14：limit=value 时每次 eval 的首个命令即超
catch {interp delete le}
set le [interp create]
set result {}
$le limit command -value [$le eval {info cmdcount}] -granularity 1
lappend result [catch {$le eval [list expr 1+3]} m] $m
lappend result [catch {$le eval {set cmd expr; $cmd 1+3}} m] $m
lappend result [catch {interp eval $le [list expr 1+3]} m] $m
puts "C5|$result"
catch {interp delete $le}

# ── D. bgerror / debug（interp-36.1/36.2/36.4/38.1/38.2）──────────────
puts "D1|[catch {interp bgerror} m]|$m"
puts "D2|[catch {interp bgerror x y z} m]|$m"
catch {interp delete dc}
set dc [interp create]
puts "D3|[catch {dc bgerror \{} m]|$m"
catch {interp delete $dc}
catch {interp delete dd}
set dd [interp create]
interp debug $dd -frame 1
puts "D4|[interp debug $dd -frame 0]|[interp debug $dd]"
catch {interp delete $dd}
set ::env(TCL_INTERP_DEBUG_FRAME) 1
catch {interp delete de}
set de [interp create]
puts "D5|[interp debug $de]"
catch {interp delete $de}
unset -nocomplain ::env(TCL_INTERP_DEBUG_FRAME)

# ── E. 别名/删除语义（interp-14.4/14.6/18.9/19.6/23.1）────────────────
catch {interp delete ea}
set ea [interp create ea]
puts "E1|[catch {interp alias "" ea ea eval} m] $m [info commands ea]"
catch {interp delete $ea}
proc setx x {set x}
catch {interp delete eb}
set eb [interp create]
interp alias $eb eb {} setx
catch {interp eval $eb {eb 1 2}}
puts "E2|[string map [list \n ^] $::errorInfo]"
catch {interp delete $eb}
catch {interp delete ec}
set ec [interp create]
interp alias $ec suicide {} interp delete $ec
puts "E3|[catch {$ec eval {suicide; set a 5}} m]|$m"
catch {interp delete $ec}
catch {interp delete ed}
set ed [interp create]
interp alias $ed foo $ed bar
interp eval $ed {rename foo zop}
interp alias $ed foo $ed zop
set s [interp aliases $ed]
catch {interp delete $ed}
puts "E4|$s"
catch {interp delete ee}
set ee [interp create]
lappend l [interp hidden $ee]
$ee alias bar bar
lappend l [interp aliases $ee] [interp hidden $ee]
$ee hide bar
lappend l [interp aliases $ee] [interp hidden $ee]
$ee alias bar {}
lappend l [interp aliases $ee] [interp hidden $ee]
puts "E5|$l"
catch {interp delete $ee}

# ── F. 结果码穿越（interp-26.3/26.5）─────────────────────────────────
proc MyTestAlias {code} {return -code $code ret$code}
catch {interp delete fa}
set fa [interp create]
interp alias $fa Test {} MyTestAlias
set res {}
for {set code -1} {$code<=5} {incr code} {
    lappend res [interp eval $fa [list catch [list Test $code] msg]]
}
catch {interp delete $fa}
puts "F1|$res"
catch {interp delete fb}
set fb [interp create]
interp eval $fb {proc retcode {code} {return -code $code ret$code}}
interp hide $fb retcode
set res {}
for {set code -1} {$code<=5} {incr code} {
    lappend res [catch {interp invokehidden $fb retcode $code} m] $m
}
catch {interp delete $fb}
puts "F2|$res"

# ── G. invokehidden 语境（interp-20.38/20.49）────────────────────────
catch {interp delete ga}
set ga [interp create]
$ga eval {
    proc p1 {} {
	a1
	set z
    }
    proc h1 {} {
	upvar z z
	set z 91
    }
}
$ga hide h1
$ga alias a1 a1
proc a1 {} {
    interp invokehidden $::ga -global h1
}
set r [catch {interp eval $ga p1} msg]
catch {interp delete $ga}
puts "G1|[list $r $msg]"
catch {interp delete gc}
set gc [interp create -safe]
$gc eval {namespace eval ::foo {}}
set g91f /tmp/rtcl_g2_g91_script.tcl
set fh [open $g91f w]
puts $fh {set x [namespace current]}
close $fh
$gc invokehidden -namespace ::foo source $g91f
puts "G2|[$gc eval {set ::foo::x}]"
catch {file delete $g91f}
catch {interp delete $gc}

# ── H. interp eval 体帧（interp-26.9）────────────────────────────────
catch {interp delete ha}
set ha [interp create]
catch {
    $ha eval "#1st line\n#2nd line\nexpr {1/0}"
} m res
puts "H1|[string map [list \n ^] [dict get $res -errorinfo]]"
catch {interp delete $ha}
