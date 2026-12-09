# io.test C-face: -buffersize 钳位区间 [1, 1048576]（io-39.12 上界）。
# 查询回读 = 钳位后的实值。
file delete /tmp/rtcl_probe_bs.bin
set f [open /tmp/rtcl_probe_bs.bin w]
fconfigure $f -buffersize 10000000
set hi [fconfigure $f -buffersize]
fconfigure $f -buffersize 0
set lo [fconfigure $f -buffersize]
fconfigure $f -buffersize 40000
set mid [fconfigure $f -buffersize]
close $f
puts "clamp-hi|$hi"
puts "clamp-lo|$lo"
puts "clamp-mid|$mid"
