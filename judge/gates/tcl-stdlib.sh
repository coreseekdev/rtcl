#!/usr/bin/env bash
# tcl-stdlib gate — vendored Tcl 标准库（默认构建）冒烟
#
# 里程碑面（TODO.md「T-tcl-stdlib」工作组）：
#   A. 真实 init.tcl 加载：unknown/auto_*/::tcl::Pkg/::tcl::CopyDirectory
#   B. history.tcl（boot 载）+ parray/word（tclIndex auto_load）
#      + auto_execok（PATH 扫描）
#   C. package require tm 包：opt/platform/msgcat/http/tcltest
#      （版本号与 oracle 逐字节一致）
#
# 对照 oracle：每个探针同时在 tclsh9.1 与 rtcl(feature) 上跑，
# 输出逐字节对拍（与 judge/probes.sh 同口径；oracle 侧差异已知的
# 条目单独 KNOWN 段列出，不计入 fail）。
#
# 用法：bash judge/gates/tcl-stdlib.sh
#   RTCL_TCL_BIN=/path/to/rtcl 可覆盖（默认 ./target/release/rtcl——
#   vendored 库已是默认构建行为）。
set -u
cd "$(dirname "$0")/../.."

ORACLE="${JUDGE_ORACLE:-$PWD/.refer/tcl910/inst/bin/tclsh9.1}"
RTCL_T91="${RTCL_TCL_BIN:-./target/release/rtcl}"
[ -x "$ORACLE" ] || { echo "tcl-stdlib: oracle not found: $ORACLE" >&2; exit 2; }
"$RTCL_T91" -c 'puts ok' >/dev/null 2>&1 || { echo "tcl-stdlib: $RTCL_T91 不可运行（tcl91-stdlib feature 构建？cargo build --release -p rtcl-cli --features tcl91-stdlib）" >&2; exit 2; }

pass=0; fail=0; known=0
declare -a KNOWN_NAMES=()

run_both() {
    # run_both <name> <script> —— oracle vs rtcl(feature) 逐字节
    local name=$1 script=$2
    local o_out r_out
    o_out=$(timeout 15 "$ORACLE" <<< "$script" 2>&1)
    r_out=$(timeout 15 "$RTCL_T91" -c "$script" 2>&1)
    if [ "$o_out" = "$r_out" ]; then
        pass=$((pass+1)); printf '  ok   %s\n' "$name"
    else
        # 已知差异（执行机制面 / 平台面）单独计 known
        case "$name" in
            platform-noise|tm-eager)
                known=$((known+1)); KNOWN_NAMES+=("$name")
                printf '  KNWN %s\n' "$name" ;;
            *)
                fail=$((fail+1))
                printf '  FAIL %s\n' "$name"
                printf '    oracle: %s\n' "$(printf '%s' "$o_out" | head -2 | tr '\n' '|')"
                printf '    rtcl91: %s\n' "$(printf '%s' "$r_out" | head -2 | tr '\n' '|')" ;;
        esac
    fi
}

echo "tcl-stdlib: A. 真实 init.tcl 引导面"
run_both "init-unknown-proc" 'puts [info procs unknown]'
run_both "init-pkg-ns" 'puts [namespace exists ::tcl::Pkg]'
run_both "init-copydir" 'puts [namespace which ::tcl::CopyDirectory]'
run_both "init-autoload-sig" 'puts [info args auto_load]'

echo "tcl-stdlib: B. 惰性面（tclIndex auto_load）"
run_both "lazy-parray" 'puts [catch {parray tcl_platform} m]; puts $m'
run_both "lazy-word" 'puts [list [tcl_wordBreakAfter {ab cd} 2] [tcl_endOfWord {ab cd} 0] [tcl_wordBreakBefore {ab cd} 3]]'
run_both "lazy-autoexecok" 'puts [file tail [auto_execok ls]]'
run_both "history-boot" 'history add {puts x}; puts [llength [info commands ::tcl::Hist*]]'

echo "tcl-stdlib: C. package require tm 包（版本号对拍；显式 puts——tclsh 非交互 stdin 不回显）"
for p in opt platform msgcat http tcltest; do
    run_both "pkg-$p" "puts [package require $p]"
done

echo "tcl-stdlib: D. package require 语义面（specs/package.allium 钉形）"
run_both "pkg-req-tcl" 'puts [package require Tcl]'
run_both "pkg-req-exact-bad" 'catch {package require -exact Tcl 8.6} m; puts $m'
run_both "pkg-req-alt" 'catch {package require Tcl 8.6 9.1} m; puts $m'
run_both "pkg-req-range" 'puts [package require Tcl 8.5-]'
run_both "pkg-names" 'puts [lsort [package names]]'

echo "tcl-stdlib: KNOWN（执行机制/平台面，不对齐——用户裁定）"
run_both "platform-noise" 'package require platform; puts done'
run_both "errorinfo-face" 'catch {package require nosuchpkg9x} m; puts $errorInfo'
run_both "tm-eager" 'puts [namespace exists ::tcl::tm]'

echo "tcl-stdlib: pass=$pass fail=$fail known=$known (${KNOWN_NAMES[*]:-})"
[ "$fail" -eq 0 ]
