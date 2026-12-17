set ::greeting "Hello from Tcl/Tk on GTK4"
set ::name "World"
set ::clicks 0
set ::agreed 0
set ::volume 30
set ::qty 3
set ::sort Name
image create photo demoimg -file {__DEMO_PNG__}

label .greeting -textvariable ::greeting
pack .greeting -padx 12 -pady 6

frame .form
pack .form -fill x -padx 12
label .form.name_label -text "Name:"
pack .form.name_label -side left
entry .form.name -textvariable ::name -width 18
pack .form.name -side left -padx 6
button .form.greet -text "Greet" -command {
    set ::greeting "Hello, $::name!"
}
pack .form.greet -side left

button .b -text "Click me" -command {
    incr ::clicks
    .b configure -text "Clicked $::clicks"
    set ::greeting "Clicks: $::clicks"
}
pack .b -padx 12 -pady 4

checkbutton .agree -text "I agree" -variable ::agreed -onvalue 1 -offvalue 0 -command {
    set ::greeting [expr {$::agreed ? "Agreed" : "Not agreed"}]
}
pack .agree -padx 12 -anchor w

label .volume_label -text "Volume:"
pack .volume_label -padx 12 -pady 2
scale .volume -from 0 -to 100 -variable ::volume -command {
    set ::greeting "Volume $::volume"
}
pack .volume -fill x -padx 12 -pady 4

label .qty_label -text "Quantity:"
pack .qty_label -padx 12 -pady 2
spinbox .qty -from 1 -to 10 -textvariable ::qty -command {
    set ::greeting "Quantity $::qty"
}
pack .qty -fill x -padx 12 -pady 4

tk_optionMenu .sort ::sort Name Size Date
pack .sort -padx 12 -pady 4 -anchor w

toplevel .about
wm title .about "Secondary window"
wm geometry .about "190x110+350+140"
label .about.text -text "This is a Toplevel window"
pack .about.text -padx 12 -pady 12

image create photo demoimg -file {__DEMO_PNG__}
text .doc -height 4
.doc insert end "with embedded:"
.doc insert end "\n"
.doc image create end -image demoimg
.doc insert end "\n(inline above)"
.doc tag add hot 1.0 end
pack .doc -fill x -padx 12 -pady 4

ttk::panedwindow .split -orient horizontal
frame .split.left; frame .split.right
label .split.left.t -text "Left pane"; pack .split.left.t
label .split.right.t -text "Right pane"; pack .split.right.t
.split add .split.left .split.right
pack .split -fill x -padx 12 -pady 4

listbox .colors -height 3
pack .colors -fill x -padx 12 -pady 4
.colors insert end Red Green Blue

menu .menubar -tearoff 0
menu .file -tearoff 0
.file add command -label "Reset" -command {
    set ::clicks 0
    .b configure -text "Click me"
    set ::greeting "Reset from menu"
}
.menubar add cascade -label "File" -menu .file
. configure -menu .menubar

label .later -text "waiting for after"
pack .later -padx 12 -pady 4
after 80 {.later configure -text "Later fired"}
