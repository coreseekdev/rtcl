# N3 exec 家族：stdin 重定向 last-wins、-encoding、坏字节 U+FFFD 替换、
# 通道冲刷序、管道 stderr 并段（exec.test 7.2/14.3/15.x/16.1/21.x/22.x）。
set out {}
set tmp /tmp/n3_exec_redir_probe.txt
set f [open $tmp w]
puts $f "First line"
exec /bin/echo "Second line" >@ $f
puts $f "Third line"
close $f
set c [open $tmp r]; set d [read $c]; close $c
lappend out [string map "\n |" $d]
set c [catch {exec /bin/echo ok -encoding nosuchenc --} m]; lappend out $c $m
lappend out [exec -encoding utf-8 -- /bin/echo hi]
# stdin last-wins（< 后 <<）
set c [exec /bin/cat < $tmp << "command input"]
lappend out $c
# 坏字节 U+FFFD（printf 输出非法 UTF-8 单字节）
set c [exec sh -c {printf 'a\373b'}]
lappend out [string map [list \uFFFD @] $c]
file delete $tmp
puts [join $out |]
