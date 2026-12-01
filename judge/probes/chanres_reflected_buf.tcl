# 通道残差收口批 B2/B3：reflected 读缓冲续读 + 写缓冲错误时点
# oracle 9.1 逐字节钉形：read N 残留续读、gets 跨块多问与残留续读、
# full/line/none 写缓冲与 flush/close 错误时点。

proc try_cmd {label script} {
    set rc [catch {uplevel 1 $script} res opt]
    set ec [expr {$rc ? [dict get $opt -errorcode] : "-"}]
    puts "$label | rc=$rc | res=$res | ec=$ec"
}

# 1. 读缓冲：read N + gets 跨块续读
namespace eval rbuf {
    variable chunks {"ab" "cd\nef\ngh"}
    variable idx 0
    proc initialize {ch mode} { return {initialize finalize watch read} }
    proc finalize {ch} {}
    proc watch {ch events} {}
    proc read {ch n} {
        variable chunks
        variable idx
        if {$idx >= [llength $chunks]} { return "" }
        set s [lindex $chunks $idx]
        incr idx
        return $s
    }
    namespace export *
    namespace ensemble create
}

set ch [chan create read rbuf]
puts "rbuf | r1=[read $ch 1] | r2=[read $ch 2] | g1=[gets $ch] | g2=[gets $ch] | g3=[gets $ch] | eof=[eof $ch]"
close $ch

# 2. 写缓冲错误时点：full 缓冲 puts 不报错、flush 报错；none 缓冲写点即报错
namespace eval wbuf {
    variable log {}
    variable failmode ""
    proc initialize {ch mode} { return {initialize finalize watch write} }
    proc finalize {ch} { lappend ::wbuf::log finalize }
    proc watch {ch events} {}
    proc write {ch data} {
        variable log
        variable failmode
        lappend log [list write $data]
        if {$failmode eq "zero"} { return 0 }
        if {$failmode eq "over"} { return [expr {[string length $data] + 5}] }
        if {$failmode eq "badint"} { return "notanint" }
        return [string length $data]
    }
    namespace export *
    namespace ensemble create
}

set w1 [chan create write wbuf]
set wbuf::failmode "zero"
try_cmd "full puts" {puts -nonewline $w1 "hi"}
puts "after full puts log=$wbuf::log"
try_cmd "full flush" {flush $w1}
puts "after full flush log=$wbuf::log"
set wbuf::failmode ""
close $w1

# 3. close 时隐式 flush 报错
set wbuf::log {}
set w2 [chan create write wbuf]
set wbuf::failmode "over"
try_cmd "close puts" {puts -nonewline $w2 "xy"}
puts "before close log=$wbuf::log"
try_cmd "close flush err" {close $w2}
puts "after close log=$wbuf::log"

# 4. -buffering none：写点即报错
set wbuf::log {}
set w3 [chan create write wbuf]
fconfigure $w3 -buffering none
set wbuf::failmode "badint"
try_cmd "none puts" {puts -nonewline $w3 "z"}
puts "after none puts log=$wbuf::log"
set wbuf::failmode ""
close $w3

# 5. -buffering line：无换行缓冲，有换行即刷
set wbuf::log {}
set w4 [chan create write wbuf]
fconfigure $w4 -buffering line
set wbuf::failmode ""
puts -nonewline $w4 "part1"
puts "line before nl log=$wbuf::log"
puts $w4 "part2"
puts "line after nl log=$wbuf::log"
close $w4
