proc G2 {} { global gg; catch {set gg} m e; list $m $e }
puts [G2]
