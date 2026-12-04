# rtcl_ext.tcl — rtcl 专属扩展层（36 项裁定保留面中的脚本部分）
#
# 职责边界（2026-12-04 用户定调）：
#   * 标准库面全部来自 vendored 的真实 Tcl 库（crates/rtcl-vm/
#     tcl-stdlib/，boot 经 load_tcl_library 装载——init.tcl/history.tcl
#     显式 + parray/word/tm/readfile 族经 tclIndex auto_load 惰性）；
#   * 本文件**只含 rtcl-only 项**（无官方对应物，或官方为 C 内建而
#     rtcl 以脚本实现的 throw）；对 `info commands` 隐藏、直接调用
#     可用（seed_command_order 面与 oracle 一致）；
#   * ui/http/log/rules 是各自独立的 opt-in 扩展层（load_ui/load_http/
#     load_log/load_rules），不经本文件。
#
# 装载时机：load_tcl_library **之后**（无名字重叠，无让位 dance）。
# Core Profile（wasm core 轨，ext 关）不加载本文件。
# 前身：stdlib.tcl（rtcl-only 段）+ stdlib_ext.tcl（2026-11-28 拆出），
# 2026-12-04 stdlib 面移交真实库后合并更名；原文逐字保留。

# ── throw（官方为 C 内建；rtcl 脚本实现，corpus 逐字节验证）────────────

proc throw {code {msg ""} {info ""}} {
    if {[string length $info]} {
        return -code error -errorcode $code -errorinfo $info $msg
    }
    return -code error -errorcode $code $msg
}

# ── lambda / curry / function 家族（core-in；jimtcl 风格）───────────────

proc function {value} {
    return $value
}

# lambda — Create an anonymous procedure.
proc lambda {arglist args} {
    set name [ref {} function lambda.finalizer]
    proc $name $arglist {*}$args
    return $name
}

proc lambda.finalizer {name val} {
    rename $name {}
}

# curry — Like alias, but creates and returns an anonymous procedure.
proc curry {args} {
    set name [ref {} function lambda.finalizer]
    alias $name {*}$args
    return $name
}

# ── ensemble（core-in? 否——ext；jimtcl ensemble.tcl 改形）───────────────

# ensemble — Create an ensemble command that dispatches to subcommands.
proc ensemble {command args} {
    set autoprefix "$command "
    set badopts "should be \"ensemble command ?-automap prefix?\""
    if {[llength $args] % 2 != 0} {
        return -code error "wrong # args: $badopts"
    }
    foreach {opt value} $args {
        switch -- $opt {
            -automap { set autoprefix $value }
            default { return -code error "wrong # args: $badopts" }
        }
    }
    # Build the proc body with substituted autoprefix
    set body [format {
        set target "%s$subcmd"
        tailcall $target {*}$args
    } $autoprefix]
    proc $command {subcmd args} $body
}

# ── popen（ext；jimtcl tclcompat.tcl）────────────────────────────────────

proc popen {cmd {mode "r"}} {
    open |$cmd $mode
}

# ── {file copy} / {file delete force}（ext；jimtcl 双词形兼容）──────────

proc {file copy} {args} {
    set force 0
    set source ""
    set target ""
    foreach arg $args {
        if {$arg eq "-force"} {
            set force 1
        } elseif {$source eq ""} {
            set source $arg
        } else {
            set target $arg
        }
    }
    if {$source eq "" || $target eq ""} {
        return -code error "wrong # args: should be \"file copy ?-force? source target\""
    }
    if {!$force && [file exists $target]} {
        return -code error "error copying \"$source\" to \"$target\": file already exists"
    }
    set in [open $source r]
    set data [read $in]
    close $in
    set out [open $target w]
    puts -nonewline $out $data
    close $out
}

proc {file delete force} {path} {
    if {[file isdirectory $path]} {
        foreach e [readdir $path] {
            {file delete force} $path/$e
        }
    }
    file delete $path
}

# ── stackdump / errorInfo（ext；jimtcl 风格格式化）───────────────────────

proc stackdump {stacktrace} {
    set lines {}
    lappend lines "Traceback (most recent call last):"
    foreach {cmd l f p} [lreverse $stacktrace] {
        set line {}
        if {$f ne ""} {
            append line "  File \"$f\", line $l"
        }
        if {$p ne ""} {
            append line ", in $p"
        }
        if {$line ne ""} {
            lappend lines $line
            if {$cmd ne ""} {
                lappend lines "    $cmd"
            }
        }
    }
    if {[llength $lines] > 1} {
        return [join $lines \n]
    }
}

proc errorInfo {msg {stacktrace ""}} {
    if {$stacktrace eq ""} {
        set stacktrace [stacktrace]
    }
    set result "$msg\n"
    set dump [stackdump $stacktrace]
    if {$dump ne ""} {
        append result $dump
    }
    string trim $result
}
