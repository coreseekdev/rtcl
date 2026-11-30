# D-39① ensstep 批钉形 1（oracle tclsh9.1 逐字节，2026-11-30）：std 族
# ensemble 的步事件双发 + cmdtext 改写形。原词形在前、改写形在后；
# leavestep 反序（改写形先）且链式进位只在改写序列内（原词形 leavestep
# 的 result 实参重新从命令结果起步，k_chain2 chain 钉形）。改写目标通式
# ::tcl::<family>::<sub>（configure -map 实测）；例外 info object →
# ::oo::InfoObject。全族 -prefixes 1：精确名优先、其余唯一前缀
# （string len → length）。binary encode/decode 自身又是 ensemble——三
# 事件级联，leave 深度先。子命令不解析（string nosuch）只发原词形对。
# 形状钉（cbC 只记 cmdtext+code）：string nosuch 的候选表消息、info
# object 的用语消息、encoding names 的结果表——rtcl/oracle 值面不同
# （非 trace 面，归档残余）；事件形状（cmdtext/码/对数）双端一致。
proc cb {args} {lappend ::log [info level 0]}
proc cbE2 {c op} {lappend ::log [list C $c]}
proc cbL4 {c code res op} {lappend ::log [list C $c $code]}
proc show {tag} {
    puts "$tag n=[llength $::log]"
    foreach e $::log {puts "  <$e>"}
    set ::log {}
}
# ── 1. traced-eval 动态范围：string ent+lev 双发
trace add execution eval enterstep cb
trace add execution eval leavestep cb
set r [eval {string toupper ab}]
show "s1 r=$r"
# ── 2. 前缀解析改写形（string len → ::tcl::string::length）
set r [eval {string len abcde}]
show "s2 r=$r"
# ── 3. dict 双发（结果形状 a 1）
set r [eval {dict create a 1}]
show "s3 r=$r"
# ── 4. namespace eval 阶梯（原词形 → 改写形 → 体命令；leave 反序）
catch {eval {namespace eval qe {error boom}}} m
show "s4 m=<$m>"
# ── 5. unknown subcommand：只发原词形对（形状钉：cmdtext+code）
set ::log {}
trace remove execution eval enterstep cb
trace remove execution eval leavestep cb
trace add execution eval enterstep cbE2
trace add execution eval leavestep cbL4
catch {eval {string nosuch x}} m
show "s5 have=[expr {[string length $m] > 0}]"
# ── 6. 零实参改写形 = 裸命令词（::tcl::info::level 不带花括号）
trace remove execution eval enterstep cbE2
trace remove execution eval leavestep cbL4
trace add execution eval enterstep cb
trace add execution eval leavestep cb
set r [eval {info le}]
show "s6 r=$r"
# ── 7. info object → ::oo::InfoObject（特殊目标；形状钉）
trace remove execution eval enterstep cb
trace remove execution eval leavestep cb
trace add execution eval enterstep cbE2
trace add execution eval leavestep cbL4
catch {eval {info object}} m
show "s7 have=[expr {[string length $m] > 0}]"
# ── 8. array 改写形
trace remove execution eval enterstep cbE2
trace remove execution eval leavestep cbL4
trace add execution eval enterstep cb
trace add execution eval leavestep cb
set r [eval {array exists x}]
show "s8 r=$r"
# ── 9. binary encode 级联（三事件；leave 深度先）
set r [eval {binary encode hex abc}]
show "s9 r=$r"
# ── 10. encoding names：改写形裸词 + 结果表（形状钉）
trace remove execution eval enterstep cb
trace remove execution eval leavestep cb
trace add execution eval enterstep cbE2
trace add execution eval leavestep cbL4
set r [eval {encoding names}]
show "s10 have=[expr {[llength $r] > 0}]"
# ── 11. zlib 改写形
trace remove execution eval enterstep cbE2
trace remove execution eval leavestep cbL4
trace add execution eval enterstep cb
trace add execution eval leavestep cb
set r [eval {zlib crc32 abc}]
show "s11 r=$r"
trace remove execution eval enterstep cb
trace remove execution eval leavestep cb
# ── 12. 多键：eval + string 双在册——原词形只挂 eval，改写形双键各一
proc cbE {args} {lappend ::log "E<[info level 0]>"}
proc cbS {args} {lappend ::log "S<[info level 0]>"}
trace add execution eval enterstep cbE
trace add execution string enterstep cbS
set r [eval {string toupper ab}]
show "s12 r=$r"
trace remove execution eval enterstep cbE
trace remove execution string enterstep cbS
# ── 13. 被追踪 proc + string：改写形双键（proc 栈序在前）
proc foo {} {string toupper cd}
trace add execution foo enterstep cbE
trace add execution string enterstep cbS
set r [foo]
show "s13 r=$r"
trace remove execution foo enterstep cbE
trace remove execution string enterstep cbS
# ── 14. direct-trace string：改写形（enterstep/leavestep 记录在册）
trace add execution string enterstep cb
trace add execution string leavestep cb
set r [string toupper ab]
show "s14 r=$r"
trace remove execution string enterstep cb
trace remove execution string leavestep cb
# ── 15. direct-trace ::namespace：改写形 + 体命令延拓（本键）
trace add execution ::namespace enterstep cb
namespace eval q1 {set z 1; set w 2}
show "s15"
trace remove execution ::namespace enterstep cb
# ── 16. 级联第二级换子（base64）+ leave 深度先序
trace add execution eval enterstep cb
trace add execution eval leavestep cb
set r [eval {binary encode base64 hello}]
show "s16 r=$r"
trace remove execution eval enterstep cb
trace remove execution eval leavestep cb
# ── 17. 链式：改写序列内链式进位（S→E），原词形重新起步（result=AB）
proc cbEv {c code res op} {lappend ::log "E:$c:$code:$res"; return EV}
proc cbSt {c code res op} {lappend ::log "S:$c:$code:$res"; return SV}
trace add execution eval leavestep cbEv
trace add execution string leavestep cbSt
set r [eval {string toupper ab}]
show "s17 r=$r"
trace remove execution eval leavestep cbEv
trace remove execution string leavestep cbSt
