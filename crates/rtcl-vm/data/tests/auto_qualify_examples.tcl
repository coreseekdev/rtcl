set cases [list \
    [list {::foo::bar ::blue} {::foo::bar}] \
    [list {::global ::sub} {global}] \
    [list {nocolons ::} {nocolons}] \
    [list {nocolons ::sub} {::sub::nocolons nocolons}] \
    [list {foo::bar ::} {::foo::bar}] \
    [list {foo::bar ::sub} {::sub::foo::bar ::foo::bar}] \
    [list {:::foo::::bar ::blue} {::foo::bar}] \
    [list {:::foo ::bar} {foo}]]
foreach c $cases {
    lassign $c call want
    set got [auto_qualify {*}$call]
    if {$got ne $want} { error "auto_qualify {$call}: got [list $got] want [list $want]" }
}
set __ok ok
