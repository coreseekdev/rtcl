#!/bin/bash
# D3 F2: exec trace 摘钉——trace 在册时单元不再钉回树走查。
#
# 机制（F2 三件）：
#   1) 编译器 trace_mode 位：Tier1 折叠名（set/if/while/for/expr/incr/
#      return/exit/break/continue/foreach/lmap/lappend——TIER1_FOLD_LEAVES
#      单源）在 trace 态一律分派——tclsh 对一切命令触发 exec trace，
#      折叠 op 绕过分派即漏触发（D-39① 精化项的缺口由此闭合）；
#   2) trace add/remove execution bump tier1_epoch（M3 add 既有、F2 补
#      remove 对称）：既有单元失配 → F3 失配重编译（trace_mode 重盖形）
#      / 单元中途 add → BeginCmd 逐 op epoch 检查放弃余段树走查（tclsh
#      INST_START_CMD 同款 abandon）；
#   3) bytecode_applicable 摘 exec_traces 钉 + ts 顶层槽建立守卫收
#      exec_traces（槽 op 绕分派，漏 enterstep/enter）。
#
# 证据：
#   - 20 场景（proc/嵌套/循环/动态名/顶层/中途 add/remove 对称/
#     enterstep 动态域/leave 错误码）三引擎逐字节一致：
#     tclsh 9.1 oracle == rtcl 字节码 == rtcl --no-bytecode 树；
#   - rtcl-dbg 构建：trace 在册时 unit 计数 > 0（字节码真跑了）、
#     tf_proc/tf_eval = 0（无钉回）、recompile_eval > 0（trace 态重盖形）。
# usage: bash judge/audit-cases/f2-exectrace.sh [rtcl 路径]
cd "$(dirname "$0")/../.."
RTCL=${1:-target/release/rtcl}
TCLSH=${JUDGE_ORACLE:-.refer/tcl910/inst/bin/tclsh9.1}
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT

# ── 20 钉形场景（2026-11-28 tclsh9.1 逐字节实测）──────────────────
scenarios=(
"mid-unit|set f {}; proc p {} {trace add execution set enter {append ::f E}; set q 1; set r 2}; p; set s 3; puts [set f]"
"set-2arg|set f {}; proc p {} {set a 1}; trace add execution set enter {append ::f [list E]}; trace add execution set leave {append ::f [list L]}; p; puts [set f]"
"set-1arg|set f {}; proc p {} {set a 7; set a}; trace add execution set enter {lappend ::f}; p; puts [set f]"
"incr|set f {}; proc p {} {incr i 3}; trace add execution incr enter {lappend ::f}; p; puts [set f]"
"lappend|set f {}; proc p {} {lappend L 1}; trace add execution lappend enter {lappend ::f}; p; puts [set f]"
"expr-braced|set f {}; proc p {} {expr {1+1}}; trace add execution expr enter {lappend ::f}; p; puts [set f]"
"expr-plain|set f {}; proc p {} {expr 1+2}; trace add execution expr enter {lappend ::f}; p; puts [set f]"
"while|set f {}; proc p {} {set i 0; while {\$i<2} {incr i}}; trace add execution while enter {lappend ::f W}; p; puts [set f]"
"foreach|set f {}; proc p {} {foreach x {1 2} {}}; trace add execution foreach enter {lappend ::f F}; p; puts [set f]"
"if|set f {}; proc p {} {if 1 {}}; trace add execution if enter {lappend ::f I}; p; puts [set f]"
"return|set f {}; proc p {} {return 5}; trace add execution return enter {lappend ::f R}; trace add execution p leave {lappend ::f L}; p; puts [set f]"
"enterstep-inline|set f {}; proc p {} {set a 1; incr i; expr {1+1}; while {0} {}}; trace add execution p enterstep {lappend ::f [list S]}; p; puts [set f]"
"enterstep-loop|set f {}; proc p {} {set i 0; while {\$i<2} {set a \$i; incr i}}; trace add execution p enterstep {lappend ::f}; p; puts [set f]"
"err-leave|set f {}; proc p {} {catch {set nosuchvar}}; trace add execution set leave {lappend ::f}; p; puts [set f]"
"order|set f {}; proc p {} {set a 1}; trace add execution p enter {lappend ::f E}; trace add execution p enterstep {lappend ::f S}; trace add execution set enter {lappend ::f s}; p; puts [set f]"
"set-dyn|set f {}; proc p {} {set n q; set \$n 1}; trace add execution set enter {lappend ::f}; p; puts [set f]"
"set-global|set f {}; proc p {} {set ::g 1}; trace add execution set enter {lappend ::f}; p; puts [set f]"
"while-err|set f {}; proc p {} {catch {while {\$q<1} {}}}; trace add execution while leave {lappend ::f}; p; puts [set f]"
"foreach-assign|set f {}; proc p {} {foreach x {1 2} {}}; trace add execution p enterstep {lappend ::f}; p; puts [set f]"
"top-level|set f {}; trace add execution set enter {append ::f E}; set q 1; puts [set f]"
"remove-sym|set f {}; proc p {} {set a 1; set b 2}; trace add execution set enter {append ::f E}; p; trace remove execution set enter {append ::f E}; set c 3; p; puts [set f]"
)

fails=0
for sc in "${scenarios[@]}"; do
    tag="${sc%%|*}"; snippet="${sc#*|}"
    printf '%s\n' "$snippet" > "$t/s.tcl"
    "$TCLSH" "$t/s.tcl" > "$t/o.out" 2>&1
    "$RTCL" -f "$t/s.tcl" > "$t/b.out" 2>&1; b_rc=$?
    "$RTCL" --no-bytecode -f "$t/s.tcl" > "$t/tr.out" 2>&1; tr_rc=$?
    if ! diff -q "$t/o.out" "$t/b.out" >/dev/null; then
        echo "F2 FAIL [$tag]: oracle vs bytecode"; diff "$t/o.out" "$t/b.out" | head -6
        fails=$((fails+1)); continue
    fi
    if ! diff -q "$t/b.out" "$t/tr.out" >/dev/null; then
        echo "F2 FAIL [$tag]: bytecode vs tree"; diff "$t/b.out" "$t/tr.out" | head -6
        fails=$((fails+1)); continue
    fi
    if [ "$b_rc" != 0 ] || [ "$tr_rc" != 0 ]; then
        echo "F2 FAIL [$tag]: exit bc=$b_rc tree=$tr_rc"; fails=$((fails+1)); continue
    fi
    echo "F2 OK  [$tag]"
done

# ── dbg 计数面（可选——非 dbg 构建无 totals 输出，跳过）────────────
if RTCL_DBG=1 "$RTCL" -f /dev/null 2>&1 | grep -q "== RTCL_DBG totals"; then
    cat > "$t/dbg.tcl" <<'EOF'
proc w {: : unused} { return ok }
proc p {} { set a 1; incr i; return $a }
set f {}
trace add execution set enter {append ::f E}
trace add execution p enter {lappend ::f L}
puts [p]
puts [set f]
EOF
    dbg=$(RTCL_DBG=1 "$RTCL" -f "$t/dbg.tcl" 2>&1 | grep -E "^T ")
    units=$(echo "$dbg" | awk '$2=="unit" {s+=$3} END{print s+0}')
    tf=$(echo "$dbg" | awk '$2=="tf_proc" || $2=="tf_eval" {s+=$3} END{print s+0}')
    rec=$(echo "$dbg" | awk '$2 ~ /^recompile_(body|eval)$/ {s+=$3} END{print s+0}')
    if [ "$units" -eq 0 ]; then
        echo "F2 FAIL: no bytecode unit executions under traces"; fails=$((fails+1))
    elif [ "$tf" -ne 0 ]; then
        echo "F2 FAIL: tree-fall events present under traces ($tf)"; fails=$((fails+1))
    elif [ "$rec" -eq 0 ]; then
        echo "F2 FAIL: expected trace-mode recompiles, got 0"; fails=$((fails+1))
    else
        echo "F2 OK  [dbg] units=$units tf=0 recompile=$rec"
    fi
else
    echo "F2 dbg: skipped (non-dbg build)"
fi

if [ "$fails" -ne 0 ]; then
    echo "F2 FAIL: $fails scenario(s) diverged"; exit 1
fi
echo "F2 OK: ${#scenarios[@]} scenarios three-engine byte-identical"
