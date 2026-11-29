proc p {} { upvar 0 b(k) y; return [list [info exists b] [info locals]] }
puts [p]
puts "top-b=[info exists b]"
