namespace eval ::n1 { proc b {} {}; proc a {} {}; proc c {} {} }
            namespace eval ::n1 { proc b {} {} }
            namespace eval ::n1 { rename b {} }
            namespace eval ::n1 { proc b {} {} }
            namespace eval ::n1 { rename c d }
            namespace eval ::n1 {
                namespace ensemble create -command ::n1::ens -map {s {return S}}
            }
            rename ::n1::ens {}
            namespace eval ::n2 { proc q {} {}; namespace export q }
            namespace eval ::n1 { namespace import ::n2::q }
            namespace eval ::n1 { namespace forget ::n2::q }
            namespace eval ::n3 { proc p1 {} {}; proc p2 {} {} }
            namespace delete ::n3
            proc ::top1 {} {}
