# 通道残差收口批 C：zlib push 限制面收口
# oracle 9.1 逐字节钉形：
# 1) -buffering line 换行喂引擎时序（-checksum 见换行即动）
# 2) gunzip 读侧 -header comment / filename 真值渲染
# 3) 变换通道（gunzip-over-file）fileevent readable 逐行排水

# 1. line 缓冲换行喂引擎时序
set path1 "/tmp/chanres_zlib1_[pid].gz"
set f1 [open $path1 wb]
fconfigure $f1 -buffering line
zlib push gzip $f1
puts -nonewline $f1 "abc"
set c_before [fconfigure $f1 -checksum]
puts $f1 "def"
set c_after [fconfigure $f1 -checksum]
close $f1
puts "line_checksum | before=$c_before | after=$c_after | changed=[expr {$c_before != $c_after}]"
file delete -force $path1

# 2. gunzip 读侧 -header comment 值
set gz [zlib gzip "hello" -header {comment "my comment" filename "test.txt"}]
set path2 "/tmp/chanres_zlib2_[pid].gz"
set f2 [open $path2 wb]
puts -nonewline $f2 $gz
close $f2
set r2 [open $path2 rb]
zlib push gunzip $r2
set data [read $r2]
set hdr [fconfigure $r2 -header]
close $r2
file delete -force $path2
puts "gunzip_header | data=$data | comment=[dict get $hdr comment] | filename=[dict get $hdr filename]"

# 3. gunzip-over-file 的 fileevent readable 逐行触发
set gz3 [zlib gzip "line1\nline2\nline3\n"]
set path3 "/tmp/chanres_zlib3_[pid].gz"
set f3 [open $path3 wb]
puts -nonewline $f3 $gz3
close $f3
set r3 [open $path3 rb]
zlib push gunzip $r3
set got {}
set done 0
fileevent $r3 readable {
    if {[gets $::r3 line] >= 0} {
        lappend ::got $line
    } else {
        fileevent $::r3 readable {}
        set ::done 1
    }
}
vwait done
close $r3
file delete -force $path3
puts "gunzip_fileevent | got=$got"
