# zipfs_procs.tcl — tcl 9.1 官方 zipfs 脚本层 proc。
#
# 来源：generic/tclZipfs.c 的 findproc 内嵌串（TclZipfsInitInterp，
# tcl 9.1.0 core-9-1-0）——oracle 在每 interp 初始化时 eval 同文。
# 本文件为该 C 内嵌串的逐字物化（vendored 承载，架构红线：tcl
# 脚本实现的函数不得 Rust 重写——cmd_zipfs 的 find/Find 臂委托
# 到这里的 proc）。

namespace eval ::tcl::zipfs {}
proc ::tcl::zipfs::Find dir {
    set result {}
    try {
        set normal [glob -directory $dir -nocomplain *]
        set hidden [glob -directory $dir -types hidden -nocomplain *]
    } on error {} {
        return $result
    }
    foreach file [::list {*}$normal {*}$hidden] {
        if {[file tail $file] in {. ..}} {
            continue
        }
        lappend result $file {*}[Find $file]
    }
    return $result
}
proc ::tcl::zipfs::find {directoryName} {
    return [lsort [Find $directoryName]]
}
