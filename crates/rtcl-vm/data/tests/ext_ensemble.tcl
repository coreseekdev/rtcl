proc {myns add} {a b} { expr {$a + $b} }
proc {myns mul} {a b} { expr {$a * $b} }
ensemble myns
list [myns add 3 4] [myns mul 3 4]
