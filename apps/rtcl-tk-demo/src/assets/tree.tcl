ttk::treeview .tv -columns {size} -height 3 -show {tree headings}
.tv heading #0 -text Folder
.tv heading size -text Size
.tv insert {} end -id root -text Project -open 1 -values {0 files}
.tv insert root end -id src -text src -values {3 files}
pack .tv -fill x -padx 8 -pady 8
