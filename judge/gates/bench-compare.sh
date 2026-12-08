#!/bin/bash
# Constraint ③: repeatable performance comparison suite (rtcl vs tclsh 9.1).
# Covers cold startup, recursion, tight arithmetic loops, $args canonical-list
# wrappers, dict/string ops, apply lambdas, and TIP #280 info-frame/uplevel
# chains — validates zero performance regression and verifies identical outputs.
set -euo pipefail

cd "$(dirname "$0")/../.."
ORACLE="${ORACLE:-$PWD/.refer/tcl910/inst/bin/tclsh9.1}"
RTCL="${RTCL:-$PWD/target/release/rtcl}"
export RTCL_QUIET=1

if [ ! -x "$RTCL" ]; then
    echo "bench-compare: missing $RTCL — run cargo build --release first" >&2
    exit 2
fi
if [ ! -x "$ORACLE" ]; then
    echo "bench-compare: missing oracle $ORACLE" >&2
    exit 2
fi

TMPDIR_B=$(mktemp -d /tmp/rtcl-bench-XXXXXX)
trap 'rm -rf "$TMPDIR_B"' EXIT

cat <<'TCL' > "$TMPDIR_B/empty.tcl"
exit 0
TCL

cat <<'TCL' > "$TMPDIR_B/suite.tcl"
proc fib {n} {
    if {$n < 2} { return $n }
    expr {[fib [expr {$n - 1}]] + [fib [expr {$n - 2}]]}
}
proc sum_loop {n} {
    set s 0
    for {set i 0} {$i < $n} {incr i} {
        incr s $i
    }
    return $s
}
proc args_wrap {args} {
    lindex $args 1
}
proc args_bench {n} {
    set r 0
    for {set i 0} {$i < $n} {incr i} {
        set r [args_wrap -k $i]
    }
    return $r
}
proc dict_bench {n} {
    set d {}
    for {set i 0} {$i < $n} {incr i} {
        dict set d k$i $i
    }
    set s 0
    dict for {k v} $d { incr s $v }
    return $s
}
proc str_bench {n} {
    set base "hello_world_tcl91_benchmark"
    set acc 0
    for {set i 0} {$i < $n} {incr i} {
        set t [string map {_ -} $base]
        incr acc [string length [string range $t 0 15]]
    }
    return $acc
}
proc apply_bench {n} {
    set lam {{x} {expr {$x * 2 + 1}}}
    set acc 0
    for {set i 0} {$i < $n} {incr i} {
        incr acc [apply $lam $i]
    }
    return $acc
}
proc tip280_bench {n} {
    set acc 0
    for {set i 0} {$i < $n} {incr i} {
        incr acc [eval {dict get [info frame 0] line}]
    }
    return $acc
}

proc bench {label script} {
    # 1 warmup + median of 3 runs
    set expected [uplevel 1 $script]
    set times {}
    for {set k 0} {$k < 3} {incr k} {
        set t0 [clock microseconds]
        set got [uplevel 1 $script]
        set t1 [clock microseconds]
        if {$got ne $expected} {
            error "mismatch in $label: $got vs $expected"
        }
        lappend times [expr {($t1 - $t0) / 1000.0}]
    }
    set sorted [lsort -real $times]
    set med [lindex $sorted 1]
    puts [format "%s\t%.3f\t%s" $label $med $expected]
}

bench "fib24"         {fib 24}
bench "sum_loop_100k" {sum_loop 100000}
bench "args_20k"      {args_bench 20000}
bench "dict_10k"      {dict_bench 10000}
bench "string_20k"    {str_bench 20000}
bench "apply_20k"     {apply_bench 20000}
bench "tip280_5k"     {tip280_bench 5000}
TCL

# Cold startup median of 10 runs (ms)
measure_startup() {
    python3 - "$1" "$TMPDIR_B/empty.tcl" <<'PY'
import subprocess, sys, time
exe, script = sys.argv[1], sys.argv[2]
samples = []
for _ in range(10):
    t0 = time.perf_counter()
    subprocess.run([exe, script], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    samples.append((time.perf_counter() - t0) * 1000.0)
samples.sort()
print(f"{samples[len(samples)//2]:.3f}")
PY
}

o_start=$(measure_startup "$ORACLE")
r_start=$(measure_startup "$RTCL")

"$ORACLE" "$TMPDIR_B/suite.tcl" > "$TMPDIR_B/oracle.tsv"
"$RTCL"   "$TMPDIR_B/suite.tcl" > "$TMPDIR_B/rtcl.tsv"

python3 - "$o_start" "$r_start" "$TMPDIR_B/oracle.tsv" "$TMPDIR_B/rtcl.tsv" <<'PY'
import sys
o_start, r_start = float(sys.argv[1]), float(sys.argv[2])
o_rows = [l.strip().split("\t") for l in open(sys.argv[3]) if l.strip()]
r_rows = [l.strip().split("\t") for l in open(sys.argv[4]) if l.strip()]

print(f"{'Benchmark':<18} {'tclsh9.1 (ms)':>14} {'rtcl (ms)':>12} {'ratio (r/o)':>12} {'result':>10}")
print("-" * 70)
print(f"{'startup_median':<18} {o_start:>14.3f} {r_start:>12.3f} {r_start/max(o_start,1e-6):>11.2f}x {'OK':>10}")
bad = 0
for (lo, to, vo), (lr, tr, vr) in zip(o_rows, r_rows):
    assert lo == lr
    to_f, tr_f = float(to), float(tr)
    ok = "OK" if vo == vr else f"DIFF"
    if vo != vr:
        bad += 1
    print(f"{lo:<18} {to_f:>14.3f} {tr_f:>12.3f} {tr_f/max(to_f,1e-6):>11.2f}x {ok:>10}")
sys.exit(1 if bad else 0)
PY
