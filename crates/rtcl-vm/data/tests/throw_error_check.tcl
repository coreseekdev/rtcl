if {![catch {throw error {something broke}} m]} { error "expected throw error" }
if {[string first "something broke" $m] < 0} { error "message: [list $m]" }
set __ok ok
