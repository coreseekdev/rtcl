# evloop-owner: 线程级事件队列 + 所有者句柄 + 分派单点（tclTimer.c
# ThreadSpecificData / AfterAssocData 律）。
#
# 钉形（oracle Tcl 9.1 实跑 2026-12-13）：
#   1. after/timer 队列 = 线程级——任一 interp 的 vwait/update 泵**全部
#      interp** 的到期事件；事件回调在其**所有者 interp** 语境求值
#      （AfterProc：Tcl_EvalObjEx(assocPtr->interp, TCL_EVAL_GLOBAL)）。
#   2. after#id 计数器 = 线程级（tsdPtr->afterId）——child 的首事件不是
#      after#0 当 master 已排过 after#0。
#   3. after info / after cancel-by-id|script / timer info = **本 interp
#      视图**（TimerAssocDataGet = 每 interp assocData）——master 看不见
#      取消不了 child 的事件；child 的事件活着。
#   4. 事件回调写 owner 变量落 owner；跨回 master 经 interp alias。

# ── 1. child 的 after 在 master 的 vwait 期触发、child 语境求值 ──
interp create cv1
set done {}
interp alias cv1 notify {} lappend ::done
cv1 eval {after 10 {notify child-ran; set ::cvar fired}}
vwait done
puts "1_out|$done"
puts "1_cvar|[cv1 eval {set ::cvar}]"
puts "1_alive|[expr {[interp exists cv1] ? {yes} : {no}}]"

# ── 2. child 的到期事件由 master 的 update 触发（update 不等未到期者）──
interp create cv2
set out2 {}
interp alias cv2 notify2 {} lappend ::out2
cv2 eval {after 10 {notify2 upd-ran; set ::c2var ran}}
after 30
puts "2_pre|[cv2 eval {info exists ::c2var}]"
update
puts "2_out|$out2"
puts "2_cvar|[cv2 eval {set ::c2var}]"

# ── 3. id 计数器线程级：child 首事件编号接着 master 走 ──
interp create cv3
set mid [after 100000 {set ::m3 1}]
set cid [cv3 eval {after 100000 {set ::c3 1}}]
puts "3_ids|$mid|$cid"
puts "3_master_sees|[expr {[lsearch -exact [after info] $cid] >= 0}]"
puts "3_child_sees|[expr {[lsearch -exact [cv3 eval {after info}] $cid] >= 0}]"
# master cancel child 的 id = 静默无操作（child 的事件活着）
after cancel $cid
puts "3_after_master_cancel|[cv3 eval {llength [after info]}]"
# child cancel 自己的 id = 生效
cv3 eval {after cancel [lindex [after info] 0]}
puts "3_after_child_cancel|[cv3 eval {llength [after info]}]|$cid"

# ── 4. cancel-by-script = interp 本地（timer-6.15 律保持）──
interp create cv4
cv4 eval {after 100000 {set ::c4 1}; after 100000 {set ::c4 2}}
after cancel {set ::c4 1}
puts "4_child_keeps|[cv4 eval {llength [after info]}]"
after cancel {set ::c4 2}
puts "4_child_still_keeps|[cv4 eval {llength [after info]}]"
cv4 eval {after cancel {set ::c4 1}}
puts "4_child_local_cancel|[cv4 eval {llength [after info]}]"

# ── 5. 亡 interp 的在队事件 = 分派时自弃（Tcl_InterpDeleted 律）──
interp create cv5
interp alias cv5 notify5 {} lappend ::out5
cv5 eval {after 0 {notify5 ghost}}
interp delete cv5
after 5
update
puts "5_out|[info exists out5]|[expr {[info exists out5] ? $out5 : {}}]"

interp delete cv1
interp delete cv2
interp delete cv3
interp delete cv4
