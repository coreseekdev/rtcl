puts "u1=[catch {::tcl::unsupported::assemble} m] <$m>"
# u2 旧形钉逐字候选清单——K15 立案（2026-12-06）后 rtcl 清单诚实化，
# 与 oracle 全量候选必然不同；改钉报错形状前缀（清单本体归
# assemble_honest_matrix.tcl 段 B 引擎自钉）。
catch {::tcl::unsupported::assemble { frobnicate }} m
puts "u2=[expr {[string match {bad instruction \"frobnicate\": must be *} $m] ? {1 <shape-ok>} : "1 <shape-bad<$m>>"}]"
puts "u3=[catch {::tcl::unsupported::assemble {push}} m] <$m>"
puts "r1=[::tcl::unsupported::assemble {push hello}]"
puts "r2=[catch {::tcl::unsupported::assemble {push a; push b}} m2] <$m2>"
puts "r3=[::tcl::unsupported::assemble {
    push set
    push x
    push 42
    invokeStk 3
    pop
}]"
puts "r4=[catch {::tcl::unsupported::assemble {invokeStk 2}} m3] <$m3>"
