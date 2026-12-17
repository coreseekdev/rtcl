oo::class create ::ooN::C { method m1 {} { return 1 } }
                ::ooN::C create o1
                oo::copy o1 o2
                rename o2 o3
                o3 destroy
                ::ooN::C create o4
                o4 destroy
