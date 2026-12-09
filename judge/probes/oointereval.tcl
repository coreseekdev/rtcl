# oointereval — 子解释器 eval 边界的完成码物化（新发现面，逐字节钉
# oracle 2026-12-10）。机制映射（tclInterp.c ChildEval 的
# Tcl_AllowExceptions + TclEvalEx 边界 TclUpdateReturnInfo 律）：
# `return v` → OK v（Return 完成码不再逸出边界——此前顶层脚本遇之
# 静默终止）；`-code error/break/continue/N` 照原完成码穿过。
proc p {label script} {
    set code [catch {uplevel 1 $script} r opts]
    puts "$label=$code|[string map [list \n |] $r]|[dict get $opts -errorcode]"
}
set c [interp create]
p plain-return {$c eval {return 42}}
p code-error {$c eval {return -code error boom}}
p code-break {$c eval {return -code break}}
p code-continue {$c eval {return -code continue}}
p code-custom {$c eval {return -code 7 zap}}
p code-return {$c eval {return -code return inner}}
p after-while {$c eval {set x 1; while 1 {break}; return done}}
p child-error {$c eval {error kapow}}
p child-ok {$c eval {set s 3; expr {$s * 2}}}
interp delete $c
