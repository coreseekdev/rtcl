# errframe 探针 4——chan reflected handler 方法错误专帧（errframe 批，
# tclsh9.1 逐字节；2026-12-01 reflected 批归档残差 → FIXED）。
# 钉形：handler 方法报错的错误链在回调调用帧与触发命令帧之间落专帧
# `(chan handler subcommand "<sub>")`（read/write/finalize/initialize
# 全方法面同形）；ec 不装（= handler 自留）；chan create 的
# initialize 面同帧；watch 方法错误全吞（无痕）。通道名归一化 rcX。
proc ec {} { if {[info exists ::errorCode]} {return $::errorCode} {return NONE} }
proc norm {s} { regsub -all {rc[0-9]+} $s rcX s; return $s }
proc t {label script} {
    set ::ei {}
    set c [catch {uplevel 1 $script} r]
    puts "$label|$c|[norm $r]|EC=[norm [ec]]"
    if {$c == 1} { puts [norm $errorInfo] }
    puts "---$label---"
}

# ── read 方法错误 ──
proc hr {sub ch args} {
    if {$sub eq "initialize"} {return {initialize finalize watch read write blocking}}
    if {$sub eq "read"} {error "handler read failed"}
    if {$sub eq "finalize"} {return {}}
    if {$sub eq "watch"} {return {}}
    if {$sub eq "blocking"} {return 1}
    return {}
}
set ::cr [chan create {read write} hr]
t chan-read {read $::cr 5}
close $::cr

# ── write 方法错误（puts 直面）──
proc hw {sub ch args} {
    if {$sub eq "initialize"} {return {initialize finalize watch read write blocking}}
    if {$sub eq "write"} {error "handler write failed"}
    if {$sub eq "finalize"} {return {}}
    if {$sub eq "watch"} {return {}}
    if {$sub eq "blocking"} {return 1}
    return {}
}
set ::cw [chan create {read write} hw]
t chan-write {puts -nonewline $::cw x}
close $::cw

# ── finalize 方法错误（close 面）──
proc hf {sub ch args} {
    if {$sub eq "initialize"} {return {initialize finalize watch read write blocking}}
    if {$sub eq "read"} {return ab}
    if {$sub eq "finalize"} {error "handler close failed"}
    if {$sub eq "watch"} {return {}}
    if {$sub eq "blocking"} {return 1}
    return {}
}
set ::cf [chan create {read} hf]
t chan-close {close $::cf}

# ── initialize 方法错误（chan create 面）──
proc hi {sub ch args} {
    if {$sub eq "initialize"} {error "init failed"}
    return {}
}
t chan-create {chan create {read} hi}

# ── 未宣告方法（handler 自报错形，seek 面）──
proc hs {sub ch args} {
    if {$sub eq "initialize"} {return {initialize finalize watch read seek blocking}}
    if {$sub eq "read"} {return ab}
    if {$sub eq "finalize"} {return {}}
    if {$sub eq "watch"} {return {}}
    if {$sub eq "blocking"} {return 1}
    error "no method $sub"
}
set ::cs [chan create {read seek} hs]
t chan-seek {seek $::cs 4}
close $::cs

# ── watch 方法错误全吞（注册成立，无帧无 ec）──
proc hwn {sub ch args} {
    if {$sub eq "initialize"} {return {initialize finalize watch read blocking}}
    if {$sub eq "read"} {return xy}
    if {$sub eq "finalize"} {return {}}
    if {$sub eq "watch"} {error "watch failed"}
    if {$sub eq "blocking"} {return 1}
    return {}
}
set ::cwn [chan create {read} hwn]
t chan-watch-swallow {fileevent $::cwn readable {}; list [info exists errorCode] [chan eof $::cwn]}
t chan-watch-read {read $::cwn 2}
close $::cwn
