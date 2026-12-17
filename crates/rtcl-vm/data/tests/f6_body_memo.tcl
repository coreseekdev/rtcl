set acc 0
set b1 {incr acc 1}
set b2 {incr acc 2}
set b3 {incr acc 3}
set b4 {incr acc 4}
set b5 {incr acc 5}
for {set i 0} {$i < 2} {incr i} {
    for {set j 0} {$j < 1} {incr j} $b1
    for {set j 0} {$j < 1} {incr j} $b2
    for {set j 0} {$j < 1} {incr j} $b3
    for {set j 0} {$j < 1} {incr j} $b4
    for {set j 0} {$j < 1} {incr j} $b5
}
set acc
