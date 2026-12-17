proc p1 {} {}
                rename p1 p2
                proc q1 {} {}
                namespace eval ::n1 { proc p1 {} {} }
                namespace eval ::n1 { namespace ensemble create -command ::n1::ens -map {s {return S}} }
                namespace eval ::n1 { namespace export p1 }
                namespace eval ::n2 { proc q1 {} {}; namespace export q1 }
                namespace eval ::n1 { namespace import ::n2::q1 }
                namespace eval ::n1 { namespace forget ::n2::q1 }
                namespace eval ::n3 { proc gone {} {} }
                namespace delete ::n3
