# N3 init 家族：proc wrong-args 调用词回显 + uplevel 边界帧行
# （init.test 2.8/4.0.1-4.5.1 钉形——unknown trim 依赖 ("uplevel" body
# line 1) 与 $expect 的逐字匹配）。
set out {}
proc pp1 {a b} {error x}
catch {pp1 a} m
lappend out $m
namespace eval n1 {proc q {x} {error y}}
catch {n1::q} m
lappend out $m
catch {::n1::q} m
lappend out $m
# uplevel 边界帧行 = 本脚本最末命令行（不是最内层失败命令行）
proc inner {v} {
    error "boom $v"
}
proc outer2 {} {
    uplevel 1 {
        set a 1
        set b 2
        inner skip
    }
}
catch {outer2} m o
lappend out $::errorInfo
puts [join $out |]
