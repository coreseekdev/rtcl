# Probe: close channel ?direction?（9.1 半关闭面）——方向校验/单向整关
# 闭/双向空错误钉形/消息双前缀修复回归。
set f /tmp/closefix.tmp
set h [open $f w+]
if {[catch {close} m]} {puts "a0: $m"}
if {[catch {close $h bad} m2]} {puts "bad: $m2"}
if {[catch {close $h write} m3]} {puts "w: $m3"} else {puts "w: OK"}
if {[catch {puts $h hi} m4]} {puts "put: $m4"} else {puts "put: OK"}
if {[catch {close $h} m5]} {puts "fc: $m5"} else {puts "fc: OK"}
set r [open $f r]
if {[catch {close $r read} m6]} {puts "r: $m6"} else {puts "r: OK"}
if {[catch {read $r} m7]} {puts "read2: [string range $m7 0 40]"}
file delete -force $f
