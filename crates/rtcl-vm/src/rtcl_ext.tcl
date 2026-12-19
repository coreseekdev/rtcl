# rtcl_ext.tcl — rtcl 专属扩展层（36 项裁定保留面中的脚本部分）
#
# 职责边界（2026-12-04 用户定调；2026-12-06 A1 迁移改版）：
#   * 标准库面全部来自 vendored 的真实 Tcl 库（crates/rtcl-vm/
#     tcl-stdlib/，boot 经 load_tcl_library 装载——init.tcl/history.tcl
#     显式 + parray/word/tm/readfile 族经 tclIndex auto_load 惰性）；
#   * 本文件**只含 rtcl-only 项**（无官方对应物），全部定义在
#     **::rtcl 命名空间**（ARCH-TODO A1，用户裁定 = 必须 import）：
#     :: 顶层与 oracle 逐字节一致，白名单/隐藏机制退役；使用者
#     `namespace import ::rtcl::*` 后裸名可用，或直接 ::rtcl::<name>；
#   * 同族 C 内建（case/lfilter 外的 jimtcl 家族/xtrace/taint 族）由
#     registry 以 ::rtcl::<name> 注册（同 ns，互调免限定）；json 家族
#     （json feature，非 ext 族）A1-b 批迁移；
#   * ui/http/log/rules 是各自独立的 opt-in 扩展层（字节码运行时模块
#     ui/http/log/rules，经 runtime module 动态装载），不经本文件。
#
# 装载时机：load_tcl_library **之后**（::rtcl ns 由 register_builtins
# 保证在席，无名字重叠）。Core Profile（wasm core 轨，ext 关）不加载
# 本文件——两态（ext 开/关）的 :: 面与 oracle 的一致性各自可钉。
# 前身：stdlib.tcl（rtcl-only 段）+ stdlib_ext.tcl（2026-11-28 拆出），
# 2026-12-04 stdlib 面移交真实库后合并更名；2026-12-06 A1 迁移入
# ::rtcl（{file copy}/{file delete force} 双词 proc 与内建 file
# copy/delete -force 重复，随迁退役）。

namespace eval ::rtcl {
    namespace export function lambda curry ensemble popen stackdump errorInfo

    # ── lambda / curry / function 家族（core-in；jimtcl 风格）───────────

    proc function {value} {
        return $value
    }

    # lambda — Create an anonymous procedure.
    # A1 迁移（2026-12-06）：本 ns 的 proc 体创建的命令落 ::rtcl，而
    # 返回值须跨 ns 可调——匿名命令固定建在**全局裸键**（::<handle>，
    # 任意 ns 裸名可调；collect 的可达扫描按裸句柄匹配、finalizer 传
    # 绝对名跨 ns 可解析）。
    proc lambda {arglist args} {
        set name [ref {} function ::rtcl::lambda.finalizer]
        proc ::$name $arglist {*}$args
        return $name
    }

    proc lambda.finalizer {name val} {
        rename $name {}
    }

    # curry — Like alias, but creates and returns an anonymous procedure.
    proc curry {args} {
        set name [ref {} function ::rtcl::lambda.finalizer]
        alias $name {*}$args
        return $name
    }

    # ── ensemble（core-in? 否——ext；jimtcl ensemble.tcl 改形）───────────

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
        # A1 迁移：命令建在**调用方**作用域（ensemble 的体在 ::rtcl
        # 求——直接 proc 会落 ::rtcl，调用方裸名不可见）。
        uplevel 1 [list proc $command {subcmd args} $body]
    }

    # ── popen（ext；jimtcl tclcompat.tcl）────────────────────────────────

    proc popen {cmd {mode "r"}} {
        open |$cmd $mode
    }

    # ── stackdump / errorInfo（ext；jimtcl 风格格式化）───────────────────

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
}
