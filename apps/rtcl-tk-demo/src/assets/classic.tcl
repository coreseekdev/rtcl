font create Heading -family {DejaVu Sans} -size 18 -weight bold
label .title -text "Classic Tk Demo" -font Heading
pack .title -padx 8 -pady 4

set ::name "World"
proc greeting {name} {
    if {$name eq ""} { return "Hello, stranger" }
    return "Hello, $name"
}

frame .form -borderwidth 1 -relief groove
label .form.nameLabel -text "Name:"
entry .form.nameEntry -textvariable ::name -width 24
button .form.ok -text OK -command {
    set ::message [greeting $::name]
}
grid .form.nameLabel -row 0 -column 0 -sticky w
grid .form.nameEntry -row 0 -column 1 -sticky ew -padx 4
grid .form.ok -row 1 -column 1 -sticky e
grid columnconfigure .form 1 -weight 1
pack .form -fill x -padx 8 -pady 8

message .msg -textvariable ::message -width 320
pack .msg -padx 8

frame .listframe
pack .listframe -fill x -padx 8
listbox .listframe.lb -height 3
pack .listframe.lb -side left -fill both -expand 1
scrollbar .listframe.sb -orient vertical -command {.listframe.lb yview}
pack .listframe.sb -side right -fill y
.listframe.lb configure -yscrollcommand {.listframe.sb set}
foreach color {Red Green Blue Yellow Purple Orange Black White} {
    .listframe.lb insert end $color
}
.listframe.lb itemconfigure 0 -foreground "#b91c1c"

ttk::notebook .nb
pack .nb -fill x -padx 8 -pady 6
frame .nb.general -text "General"
frame .nb.advanced -text "Advanced"
label .nb.general.note -text "General page"
pack .nb.general.note -padx 8 -pady 4
label .nb.advanced.note -text "Advanced page"
pack .nb.advanced.note -padx 8 -pady 4
.nb add .nb.general
.nb add .nb.advanced

set ::size "Medium"
ttk::combobox .cb -values {Small Medium Large} -textvariable ::size
pack .cb -padx 8 -pady 4

ttk::treeview .tv -columns {size kind} -height 3 -show {tree headings}
.tv heading #0 -text Folder
.tv heading size -text Size
.tv heading kind -text Kind
.tv insert {} end -id root -text Project -open 1 -values {0 files}
.tv insert root end -id src -text src -values {3 files}
.tv insert root end -text README -values {1 file}
.tv tag configure folder -foreground "#1d4ed8"
.tv item root -tags {folder}
.tv column #0 -width 160
.tv column size -width 120
.tv column kind -width 100
pack .tv -fill x -padx 8 -pady 4

ttk::separator .sep
pack .sep -fill x -pady 4

ttk::progressbar .pb -value 40 -maximum 100
pack .pb -fill x -padx 8

ttk::labelframe .lf -text "Options"
pack .lf -fill x -padx 8 -pady 4
label .lf.hint -text "labelframe body"
pack .lf.hint -padx 6 -pady 2
label .themed -text "Themed label" -background "#ffe08a" -foreground "#7a1f1f"
pack .themed -padx 8 -pady 4

::rtcl::chart .chart -title "Sales" -values {3 7 5} -labels {A B C} -width 320 -height 140
pack .chart -padx 8 -pady 4

canvas .cv -width 240 -height 90 -background "#f8fafc"
.cv create rectangle 10 10 110 70 -fill "#93c5fd" -outline "#1d4ed8" -angle 12
.cv create oval 130 10 220 70 -fill "#fca5a5"
.cv create line 20 85 80 65 140 85 200 65 -fill "#111827" -width 2 -smooth bezier -dash {6 4} -arrow last
.cv create polygon 175 86 195 58 220 86 -fill "#86efac" -outline "#166534"
.cv create text 120 40 -text "Canvas"
.cv create arc 96 22 144 58 -start 30 -extent 280 -style arc -outline "#7c3aed" -width 2
.cv bind 1 <Button-1> {set ::canvas_hit 1}
pack .cv -padx 8 -pady 4

text .log -height 4
.log insert end "normal ALERT tail"
.log tag configure hot -foreground "#b91c1c" -background "#fee2e2"
.log tag add hot 1.7 1.12
pack .log -fill x -padx 8 -pady 4

focus .form.nameEntry
bind .form.nameEntry <Return> {.form.ok invoke}
set ::message ""
