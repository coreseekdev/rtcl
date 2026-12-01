# errframe 探针 3——proc 内 break 跨内联 if 体的出口转换帧族（errframe
# 批，tclsh9.1 逐字节；D-11 精化项 OPEN → FIXED 实证钉形）。
# 钉形（catch 语境与文件顶层语境双面）：
# - catch {if {1} {f}}（f = proc 内 break）：转换错误经 call.rs 出口
#   ——errorInfo = 裸转换消息 + (procedure "f" line 1) + invoked from
#   within "f"，**无 if 体帧**（oracle 内联体同层 catch 不落体帧）；
# - 文件顶层 if {1} {f}：懒帧链——`invoked from within "if {1} {f}"`
#   + (file … line N) 全链落地（rtcl 既有 defer 机制同形）；
# - proc 内字面 break 与 return -code break 的双形（前者 proc 出口转换
#   成错误、后者保码 3 穿透）；
# - while 体 / foreach 体 / eval 体 / uplevel / apply / switch 的跨体
#   break 对照（各构造帧形逐字节）；
# - continue 同族。
proc f {} { break }
proc g {} { return -code break }

# ── catch 语境 ──
set rc [catch {if {1} {f}} m]
puts "A|rc=$rc|msg=$m"
puts $errorInfo
puts "---A---"
set rc [catch {if 1 {f}} m2]
puts "B|rc=$rc|msg=$m2"
puts $errorInfo
puts "---B---"
set rc [catch {g} m3]
puts "C|rc=$rc|msg=$m3|code=[expr {$rc == 3 ? 3 : $rc}]"
puts $errorInfo
puts "---C---"
set rc [catch {f} m4]
puts "D|rc=$rc|msg=$m4"
puts $errorInfo
puts "---D---"
proc h {} { if {1} {break} }
set rc [catch {h} m5]
puts "E|rc=$rc|msg=$m5"
puts $errorInfo
puts "---E---"
proc w {} { if {1} {f} }
set rc [catch {w} m6]
puts "F|rc=$rc|msg=$m6"
puts $errorInfo
puts "---F---"
set rc [catch {eval {if {1} {f}}} m7]
puts "G|rc=$rc|msg=$m7"
puts $errorInfo
puts "---G---"
set rc [catch {uplevel 1 {if {1} {f}}} m8]
puts "H|rc=$rc|msg=$m8"
puts $errorInfo
puts "---H---"
set rc [catch {apply {{} {f}}} m9]
puts "I|rc=$rc|msg=$m9"
puts $errorInfo
puts "---I---"
set rc [catch {if {1} {while {1} {f}}} m10]
puts "J|rc=$rc|msg=$m10"
puts $errorInfo
puts "---J---"
set rc [catch {foreach i {1} {if {1} {f}}} m11]
puts "K|rc=$rc|msg=$m11"
puts $errorInfo
puts "---K---"
# 循环内正常吃掉 break（跨体转换不触发）
set rc [catch {for {set i 0} {$i<3} {incr i} {if {1} {break}}} m12]
puts "L|rc=$rc|i=$i"
# continue 同族
proc fc {} { continue }
set rc [catch {if {1} {fc}} m13]
puts "M|rc=$rc|msg=$m13"
puts $errorInfo
puts "---M---"
set rc [catch {if {1} {return -code continue}} m14]
puts "N|rc=$rc"
puts "---N---"
