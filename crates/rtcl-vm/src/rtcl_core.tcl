# rtcl_core.tcl — core-in rtcl only script extensions (always loaded, even core).
#
# 函数族与其引用机器属 Core Profile（D6）：lambda/curry/function 与
# ::rtcl::alias/ref/getref/setref/collect/finalize 一起恒在；std-only 的
# ensemble/popen/stackdump/errorInfo 仍在 rtcl_ext.tcl（feature ext_rtcl）。
namespace eval ::rtcl {
    namespace export function lambda curry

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

}
