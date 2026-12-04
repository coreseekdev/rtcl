# Probe: ::tcl::unsupported::corotype（tclBasic.c:9662 CoroTypeObjCmd）
# — active/yield/yieldto 分类 + 非协程/缺失名 EC + arity。
coroutine c1 apply {{} {yield A; yield B}}
coroutine c2 apply {{args} {yieldto puts -nonewline $args; yieldto puts z}}
coroutine c3 apply {{} {yield X}}
puts "resumed: [c1]"
puts "c1: [catch {::tcl::unsupported::corotype c1} m1] <$m1>"
puts "c2: [catch {::tcl::unsupported::corotype c2} m2] <$m2>"
puts "c3: [catch {::tcl::unsupported::corotype c3} m3] <$m3>"
puts "non-coro: [catch {::tcl::unsupported::corotype puts} m4] <$m4> ec=<$::errorCode>"
puts "missing: [catch {::tcl::unsupported::corotype nosuch} m5] <$m5> ec=<$::errorCode>"
puts "arity0: [catch {::tcl::unsupported::corotype} m6] <$m6>"
puts "arity2: [catch {::tcl::unsupported::corotype a b} m7] <$m7>"
