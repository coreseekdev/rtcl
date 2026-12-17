namespace eval ::shadowface {}
proc set {a b} { return "shadowed $a $b" }
                proc ::unset {x} { return "u $x" }
                proc unknown {args} { return "u" }
                proc ::unknown {args} { return "u2" }
                rename unknown {}
                proc dup {a} { return $a }
                proc dup {a} { return $a }
                proc objname {} {}
                rename objname {}
                proc ::shadowface::ShadowCmd {} { return x }
