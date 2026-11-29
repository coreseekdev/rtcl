# try on 子句 completion code 校验（tclsh 9.1.0 逐字节钉形，2026-11-29）：
# 合法 = ok/error/return/break/continue 或整数字符串；rtcl 旧发明的
# 通配 `*` 与 braced 列表词同属非法（整个词是单个 spec，不拆列表）。
# 校验前置——体不执行（`try {puts RAN; error x} on err {} {}` 不打 RAN）。
set out {}
catch {try {error x} on err {} {puts else-ran}} m
lappend out $m
catch {try {error x} on * {} {puts else}} m
lappend out $m
catch {try {error x} on {error break} {puts hit} {puts else}} m
lappend out $m
catch {try {error x} on 99 {} {puts else-ran}} m
lappend out $m
catch {try {error x} on 1 {puts hit1} {puts else-ran}} m
lappend out $m
catch {try {puts RAN; error x} on err {} {puts else}} m
lappend out $m
catch {try {return} on ok {} {puts else-ran}} m
lappend out $m
catch {try {error x} on {error} {puts hit-brace} {puts else-ran}} m
lappend out [lindex $out 6]
foreach c $out {puts [string range $c 0 39]}
