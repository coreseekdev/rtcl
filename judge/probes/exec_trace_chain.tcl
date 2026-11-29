# D-39 精化项收口钉形（2026-11-29，oracle tclsh9.1 逐字节）：
# ① leave/leavestep 回调正常返回**链式进位**——成为序列下一个回调的
#    result 实参（同键批内 + 跨键批间）；code 实参不变；被追踪命令
#    自身终结果不替换。
# ② 跨键 leavestep 序 = **位置序最内层先**（outer 调 traced inner，
#    inner 体命令先发 inner 的 leavestep 再发 outer 的，注册序无关）；
#    enterstep 跨键 = 最外层先（原语义，回归锚）。
# ③ 流程完成也走 leavestep：一切 return 命令层完成码 = 2（TCL_RETURN，
#    -code 在 proc 边界才转换——含 -code error/-code 0/-code 7/-code 4）；
#    break/continue = 3/4 空结果。
# ④ trace info execution 列表 = 最新注册先。
# ① 终结果不替换 + 同键链式进位
proc q {} { return v0 }
set log {}
trace add execution q leave {apply {{c code res op} {lappend ::log "A:$c:$code:$res"; return R1}}}
trace add execution q leave {apply {{c code res op} {lappend ::log "B:$c:$code:$res"; return R2}}}
puts [q]
puts [set ::log]
set ::log {}
# ② 跨键 leavestep 内最先 + 链式
set log2 {}
proc inner {} { return i1 }
proc outer {} { inner; return o1 }
trace add execution outer leavestep {apply {{c r res op} {lappend ::log2 "O:$c:$res"; return OA}}}
trace add execution inner leavestep {apply {{c r res op} {lappend ::log2 "I:$c:$res"; return IA}}}
puts [outer]
puts [set ::log2]
set log3 {}
# enterstep 跨键 = 最外层先（回归锚）
proc inner2 {} { return i2 }
proc outer2 {} { inner2 }
trace add execution outer2 enterstep {apply {{c op} {lappend ::log3 "O:$c"}}}
trace add execution inner2 enterstep {apply {{c op} {lappend ::log3 "I:$c"}}}
outer2
puts [set ::log3]
set log4 {}
# 注册序反转复核：inner 先注册、outer 后注册，leavestep 仍内最先
proc inner3 {} { return i3 }
proc outer3 {} { inner3 }
trace add execution inner3 leavestep {apply {{c r res op} {lappend ::log4 "I:$c:$res"; return IA}}}
trace add execution outer3 leavestep {apply {{c r res op} {lappend ::log4 "O:$c:$res"; return OA}}}
outer3
puts [set ::log4]
set log5 {}
# ③ 错误完成路径的链式 + 内最先
proc ie {} { error iboom }
proc oe {} { ie }
trace add execution oe leavestep {apply {{c r res op} {lappend ::log5 "O:$res"; return OR}}}
trace add execution ie leavestep {apply {{c r res op} {lappend ::log5 "I:$res"; return IR}}}
catch {oe} m2
puts "$m2|[set ::log5]"
set log6 {}
# ③ 流程完成码 leavestep
proc pb {} { break }
proc pc {} { continue }
proc pr {} { return -code error boom }
proc p7 {} { return -code 7 weird }
proc pz {} { return -code 0 zerov }
proc pd {} { return -code 4 cv }
proc pm {} { return -code 3 mid }
trace add execution pb leavestep {apply {{c code res op} {lappend ::log6 "B:$c:$code:$res"}}}
trace add execution pc leavestep {apply {{c code res op} {lappend ::log6 "C:$c:$code:$res"}}}
trace add execution pr leavestep {apply {{c code res op} {lappend ::log6 "E:$c:$code:$res"}}}
trace add execution p7 leavestep {apply {{c code res op} {lappend ::log6 "G:$c:$code:$res"}}}
trace add execution pz leavestep {apply {{c code res op} {lappend ::log6 "Z:$c:$code:$res"}}}
trace add execution pd leavestep {apply {{c code res op} {lappend ::log6 "D:$c:$code:$res"}}}
trace add execution pm leavestep {apply {{c code res op} {lappend ::log6 "F:$c:$code:$res"}}}
catch {pb}; catch {pc}; catch {pr}; catch {p7}; catch {pz}; catch {pd}; catch {pm}
puts [set ::log6]
# ④ info execution 最新先（触发序 leave 族仍最旧先——两序独立）
proc cb1 {} {}
proc cb2 {} {}
proc fx {} {}
trace add execution fx enter cb1
trace add execution fx leave cb2
puts [trace info execution fx]
