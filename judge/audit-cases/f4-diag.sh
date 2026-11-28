#!/bin/bash
# D3 F4: --no-bytecode 摘钉——诊断模式位（no-cache/no-fusion 运行方式）。
#
# 机制（ARCH-DESIGN §D3 步骤 5）：
#   - vm_diag_mode()（BYTECODE_FORCED_OFF 静态 ∪ RTCL_NO_BYTECODE env）：
#     不再钉回树引擎——字节码 VM 的一种运行方式；
#   - 不缓存：parse_cache/bytecode_cache 查取+存入全旁路、body_memo
#     全旁路、lambda_code_cache 全旁路——eval 单元每 eval 重新 parse+
#     编译即弃（走 F5 同款按请求入口）；proc 体编译保留（定义产物，
#     非 eval 缓存）；
#   - 不融合：编译产物 unfused() 展开回规范窗口（compile_proc_body/
#     compile_eval_unit 两处取形）；
#   - JIT 关：run_proc_precompile_hook 与 proc_body_executor（Site A
#     执行器探针）在诊断模式拒绝。
#
# 证据：
#   1) 语义面：judge 全语料在 RTCL_NO_BYTECODE=1 下与 tclsh 9.1 逐字
#      节一致（unfused/uncached 形 = fused/cached 形 = oracle）；
#   2) 真字节码面（dbg 构建）：RTCL_NO_BYTECODE=1 下 unit 计数 > 0、
#      tf_proc/tf_eval = 0（F4 前关断把整面压进树——unit=0）；
#   3) 旗标等价面：--no-bytecode 与 RTCL_NO_BYTECODE 输出逐字节同；
#   4) 缓存旁路面：循环体（body_memo 旁路）+ apply（lambda memo 旁
#      路）+ trace 态组合在诊断模式语义不变。
# usage: bash judge/audit-cases/f4-diag.sh [rtcl 路径]
cd "$(dirname "$0")/../.."
RTCL=${1:-target/release/rtcl}
TCLSH=${JUDGE_ORACLE:-.refer/tcl910/inst/bin/tclsh9.1}
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
fails=0

# ── 1) judge 全语料诊断模式 vs oracle ─────────────────────────────
pass=0; fail=0
for f in $(find judge/corpus -name "*.tcl"); do
    "$TCLSH" "$f" > "$t/o.out" 2>&1
    RTCL_NO_BYTECODE=1 "$RTCL" -f "$f" > "$t/r.out" 2>&1
    if diff -q "$t/o.out" "$t/r.out" >/dev/null; then
        pass=$((pass+1))
    else
        fail=$((fail+1)); echo "F4 DIAGDIFF: $(basename "$f")"
        diff "$t/o.out" "$t/r.out" | head -4
    fi
done
if [ "$fail" -ne 0 ]; then
    echo "F4 FAIL: $fail corpus script(s) diverge under diag mode"; fails=$((fails+1))
else
    echo "F4 OK  [corpus-diag] $pass/$(($pass+$fail)) byte-identical to oracle"
fi

# ── 2) dbg 真字节码面（可选）──────────────────────────────────────
if RTCL_DBG=1 "$RTCL" -f /dev/null 2>&1 | grep -q "== RTCL_DBG totals"; then
    cat > "$t/dbg.tcl" <<'EOF'
proc p {} {set a 1; incr i; return $a}
set s 0
for {set i 0} {$i < 3} {incr i} {set s [expr {$s + $i}]}
puts [p]
apply {{x y} {expr {$x + $y}}} 2 3
puts [list $s [apply {{x y} {expr {$x * $y}}} 3 4]]
EOF
    dbg=$(RTCL_DBG=1 RTCL_NO_BYTECODE=1 "$RTCL" -f "$t/dbg.tcl" 2>&1 | grep -E "^T ")
    units=$(echo "$dbg" | awk '$2=="unit" {s+=$3} END{print s+0}')
    tf=$(echo "$dbg" | awk '$2=="tf_proc" || $2=="tf_eval" || $2=="tf_big" {s+=$3} END{print s+0}')
    if [ "$units" -eq 0 ]; then
        echo "F4 FAIL: no bytecode units under diag mode (still tree-pinned)"; fails=$((fails+1))
    elif [ "$tf" -ne 0 ]; then
        echo "F4 FAIL: tree-fall events under diag mode ($tf)"; fails=$((fails+1))
    else
        echo "F4 OK  [dbg-diag] units=$units tf=0"
    fi
else
    echo "F4 dbg: skipped (non-dbg build)"
fi

# ── 3) 旗标等价面 ────────────────────────────────────────────────
cat > "$t/eq.tcl" <<'EOF'
proc p {} {set a 1; incr i; return $a}
set out {}
lappend out [p]
set s 0
foreach x {1 2 3} {set s [expr {$s + $x}]}
lappend out $s
lappend out [apply {{x} {incr x}} 41]
puts [join $out ,]
EOF
"$RTCL" --no-bytecode -f "$t/eq.tcl" > "$t/flag.out" 2>&1
RTCL_NO_BYTECODE=1 "$RTCL" -f "$t/eq.tcl" > "$t/env.out" 2>&1
if diff -q "$t/flag.out" "$t/env.out" >/dev/null; then
    echo "F4 OK  [flag==env]"
else
    echo "F4 FAIL: --no-bytecode vs RTCL_NO_BYTECODE diverge"; diff "$t/flag.out" "$t/env.out" | head -4
    fails=$((fails+1))
fi

# ── 4) 缓存旁路组合面（memo/lambda/trace × 诊断）─────────────────
cat > "$t/combo.tcl" <<'EOF'
set f {}
proc w {n e o} {append ::f W}
proc p {} {set acc 0; set i 0; while {$i < 3} {set acc [expr {$acc + $i}]; incr i}; return $acc}
trace add variable acc write w
set r1 [p]
set r2 [apply {{k} {set t 0; foreach c {1 2 3} {set t [expr {$t + $c}]}; return [expr {$t + $k}]}} 10]
trace add execution p enter {append ::f E}
set r3 [p]
puts [list $r1 $r2 $r3 [set f]]
EOF
for mode in "" "RTCL_NO_BYTECODE=1"; do
    o=$(env $mode "$TCLSH" "$t/combo.tcl" 2>&1)
    r=$(env $mode "$RTCL" -f "$t/combo.tcl" 2>&1)
    if [ "$o" = "$r" ]; then
        echo "F4 OK  [combo${mode:+ diag}]"
    else
        echo "F4 FAIL [combo${mode:+ diag}]: oracle vs rtcl"; echo "  o: $o"; echo "  r: $r"
        fails=$((fails+1))
    fi
done

if [ "$fails" -ne 0 ]; then
    echo "F4 FAIL: $fails face(s)"; exit 1
fi
echo "F4 OK"
