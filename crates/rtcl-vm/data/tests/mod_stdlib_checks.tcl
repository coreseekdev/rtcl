proc __thas {label text needle} { if {[string first $needle $text] < 0} { error "$label: missing $needle in [list $text]" } }
