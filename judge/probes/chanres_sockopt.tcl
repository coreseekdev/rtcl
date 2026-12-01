# 通道残差收口批 A：socket 选项族（-error/-keepalive/-nodelay）+ 端口 0 双栈
# oracle 9.1 逐字节钉形：查询面 / 前缀匹配 / 设置面（getsockopt 回读）/
# 错误面 / async 失败 -error 取走即清 / server 侦听通道面。

proc try_cmd {label script} {
    set rc [catch {uplevel 1 $script} res opt]
    set ec [expr {$rc ? [dict get $opt -errorcode] : "-"}]
    puts "$label | rc=$rc | res=$res | ec=$ec"
}

set srv [socket -server {apply {{c h p} {close $c}}} -myaddr 127.0.0.1 0]
set port [lindex [fconfigure $srv -sockname] 2]
set cli [socket 127.0.0.1 $port]

# 1. 全查询中 -keepalive / -nodelay 存在且默认 0（端口值归一化不印）
set srv_all [fconfigure $srv]
set cli_all [fconfigure $cli]
puts "all_has_ka_nd | srv=[dict exists $srv_all -keepalive]/[dict get $srv_all -keepalive]/[dict exists $srv_all -nodelay]/[dict get $srv_all -nodelay]/[dict exists $srv_all -error] | cli=[dict exists $cli_all -keepalive]/[dict get $cli_all -keepalive]/[dict exists $cli_all -nodelay]/[dict get $cli_all -nodelay]/[dict exists $cli_all -error]"

# 2. 单键查询 + 前缀匹配
try_cmd "cli -error" {fconfigure $cli -error}
try_cmd "cli -err" {fconfigure $cli -err}
try_cmd "cli -keepalive" {fconfigure $cli -keepalive}
try_cmd "cli -keep" {fconfigure $cli -keep}
try_cmd "cli -nodelay" {fconfigure $cli -nodelay}
try_cmd "cli -node" {fconfigure $cli -node}

# 3. 客户端设置与 getsockopt 回读验证 + 布尔错误面
try_cmd "cli set -keepalive 1" {fconfigure $cli -keepalive 1}
try_cmd "cli get -keepalive 1" {fconfigure $cli -keepalive}
try_cmd "cli set -keepalive 0" {fconfigure $cli -keepalive 0}
try_cmd "cli get -keepalive 0" {fconfigure $cli -keepalive}
try_cmd "cli set -keepalive true" {fconfigure $cli -keepalive true}
try_cmd "cli get -keepalive true" {fconfigure $cli -keepalive}
try_cmd "cli set -keepalive bogus" {fconfigure $cli -keepalive bogus}

try_cmd "cli set -nodelay 1" {fconfigure $cli -nodelay 1}
try_cmd "cli get -nodelay 1" {fconfigure $cli -nodelay}
try_cmd "cli set -nodelay 0" {fconfigure $cli -nodelay 0}
try_cmd "cli get -nodelay 0" {fconfigure $cli -nodelay}
try_cmd "cli set -nodelay yes" {fconfigure $cli -nodelay yes}
try_cmd "cli get -nodelay yes" {fconfigure $cli -nodelay}
try_cmd "cli set -nodelay bogus" {fconfigure $cli -nodelay bogus}

# 4. -error 只读（set 报错，rc=1，EC=NONE）
set rc_set_err [catch {fconfigure $cli -error 0} _ opt]
puts "cli set -error | rc=$rc_set_err | ec=[dict get $opt -errorcode]"

# 5. server 侦听通道查询与设置
try_cmd "srv -error" {fconfigure $srv -error}
try_cmd "srv -keepalive" {fconfigure $srv -keepalive}
try_cmd "srv -nodelay" {fconfigure $srv -nodelay}
try_cmd "srv set -keepalive 1" {fconfigure $srv -keepalive 1}
try_cmd "srv get -keepalive 1" {fconfigure $srv -keepalive}
try_cmd "srv set -nodelay 1" {fconfigure $srv -nodelay 1}
try_cmd "srv get -nodelay 1" {fconfigure $srv -nodelay}
set rc_srv_err [catch {fconfigure $srv -error 0} _ opt]
puts "srv set -error | rc=$rc_srv_err | ec=[dict get $opt -errorcode]"

close $cli
close $srv

# 6. async 失败后的 -error：首次取回 POSIX 文本，二次已清为空
set s2 [socket -async 127.0.0.1 $port]
set done 0
fileevent $s2 writable {set ::done 1}
after 500 {set ::done 2}
vwait done
try_cmd "async fail -error 1st" {fconfigure $s2 -error}
try_cmd "async fail -error 2nd" {fconfigure $s2 -error}
try_cmd "async fail -keepalive" {fconfigure $s2 -keepalive}
try_cmd "async fail -nodelay" {fconfigure $s2 -nodelay}
close $s2

# 7. wildcard 端口 0 双栈侦听（v4+v6 同步端口）
set w [socket -server {apply {{c h p} {close $c}}} 0]
set sn [fconfigure $w -sockname]
set ok_ports 1
if {[llength $sn] >= 6} {
    set ok_ports [expr {[lindex $sn 2] == [lindex $sn 5] && [lindex $sn 2] > 0}]
} else {
    set ok_ports [expr {[lindex $sn 2] > 0}]
}
puts "wildcard_port0_sync | ok=$ok_ports"
close $w
