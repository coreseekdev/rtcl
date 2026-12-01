# errframe 探针 1——变量 trace handler 错误专帧族（errframe 批，tclsh9.1 逐字节）。
# 钉形（DIVERGENCES 2026-11-30 arrstore 段 OPEN → FIXED）：
# - write/read trace handler 报错：errorInfo 在回调调用帧与触发命令帧
#   之间落 `(write trace on "nn")` / `(read trace on "nn")`（元素形
#   `"a(k)"`、限定名按书写形 `::nn`）；errorCode = 三词列表
#   TCL WRITE VARNAME / TCL READ VARNAME（oracle 实测不含变量名参）；
#   消息包 can't set/can't read（帧首行仍是 handler 原消息）；
# - array trace handler 报错：六子命令 set/get/names/size/exists/unset
#   同形上抛——帧 `(array trace on "a0")`、消息包 can't trace array、
#   ec 不装（= handler 自留 NONE）；
# - unset trace handler 报错：**整吞 + 全状态恢复**（unset 照常完成、
#   errorInfo/errorCode 不留痕）；
# - append 非 trace op（bad operation 文案钉形）。
# 写失败后变量已落新值（q=2，oracle 同形）。

proc boom {args} { error "trace handler failed" }

# ── write ──
set nn 5
trace add variable nn write boom
set rc [catch {set nn 6} m]
puts "write|rc=$rc|msg=$m|ec=$errorCode"
puts $errorInfo
puts "---write---"

# 元素写
array set a {k 1}
trace add variable a write boom
set rc [catch {set a(k) 3} m2]
puts "elemwrite|rc=$rc|msg=$m2|ec=$errorCode"
puts $errorInfo
puts "---elemwrite---"
trace remove variable a write boom

# 限定名（帧按书写形）
set ::nn 5
trace add variable ::nn write boom
set rc [catch {set ::nn 6} m3]
puts "qual|rc=$rc|msg=$m3"
puts $errorInfo
puts "---qual---"
trace remove variable ::nn write boom

# 写失败后变量已落新值
proc boomw {args} { error nope }
set q 1
trace add variable q write boomw
set rc [catch {set q 2} m4]
puts "persist|rc=$rc|msg=$m4|q=$q"
trace remove variable q write boomw

# ── read ──
set nr 5
trace add variable nr read boom
set rc [catch {set nr} m5]
puts "read|rc=$rc|msg=$m5|ec=$errorCode"
puts $errorInfo
puts "---read---"
trace remove variable nr read boom

# ── array op（六子命令同形上抛、ec 不装）──
array set a0 {k 1}
trace add variable a0 array boom
foreach sub {set get names size exists unset} {
    set rc [catch {array $sub a0 [list j 2]} ms]
    puts "arr-$sub|rc=$rc|msg=$ms|ec=$errorCode"
}
set rc [catch {array get a0} mg]
puts "arr-get2|rc=$rc|msg=$mg"
puts $errorInfo
puts "---arr---"
trace remove variable a0 array boom

# ── unset（整吞 + 全状态恢复）──
proc boomu {args} { error "unset handler failed" }
set nu 1
trace add variable nu unset boomu
set rc [catch {unset nu} mu]
puts "unset|rc=$rc|msg=$mu|ecexists=[info exists errorCode]"
puts "unset-ei-len=[string length $errorInfo]"
set rc [catch {set nu} mu2]
puts "unset-gone|rc=$rc|msg=$mu2"
trace remove variable nu unset boomu

# proc 内 unset（upvar 形）同吞
proc dow {n} { unset $n }
set nu2 1
trace add variable nu2 unset boomu
set rc [catch {dow nu2} mu3]
puts "unset-proc|rc=$rc|msg=$mu3|ecexists=[info exists errorCode]"
trace remove variable nu2 unset boomu

# ── append 非 op ──
set na 1
set rc [catch {trace add variable na append boom} ma]
puts "append|rc=$rc|msg=$ma"
