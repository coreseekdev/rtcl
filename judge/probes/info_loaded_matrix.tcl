# Probe: info loaded ?interp? ?prefix?（9.1：当前 interp 恒空表、不存在
# interp 名 → could not find interpreter、子/嵌套 interp 三形）。
interp create lx
interp create {lx ly}
puts "child: [catch {info loaded lx} m] <$m>"
puts "nested: [catch {info loaded lx::ly} m2] <$m2>"
if {[catch {info loaded nosuchinterp} m3]} {puts "missing: $m3"}
if {[catch {info loaded x y z} m4]} {puts "arity: $m4"}
puts "n=[llength [info loaded]]"
