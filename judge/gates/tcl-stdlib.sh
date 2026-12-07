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
#
# F4 批（ARCH-TODO，2026-12-05）：E. 完整性校验——MANIFEST.sha256
# 先行（54b694f4 规矩「不修改 9.1 测试/标准库任何文件」的门禁化；
# 上游 tag core-9-1-0，多出项 = VERSION / license.terms /
# zipfs_procs.tcl——后者为 tclZipfs.c 内嵌串的物化，来源见文件头），
# 随后行为冒烟。本门已接 quick-gates。
set -u
cd "$(dirname "$0")/../.."

ORACLE="${JUDGE_ORACLE:-$PWD/.refer/tcl910/inst/bin/tclsh9.1}"
RTCL_T91="${RTCL_TCL_BIN:-./target/release/rtcl}"
[ -x "$ORACLE" ] || { echo "tcl-stdlib: oracle not found: $ORACLE" >&2; exit 2; }
"$RTCL_T91" -c 'puts ok' >/dev/null 2>&1 || { echo "tcl-stdlib: $RTCL_T91 不可运行（vendored 库 = 默认构建行为；cargo build --release -p rtcl-cli）" >&2; exit 2; }

echo "tcl-stdlib: E. 完整性校验（MANIFEST.sha256）"
cd crates/rtcl-vm/tcl-stdlib
if [ ! -f MANIFEST.sha256 ]; then
    echo "tcl-stdlib: MANIFEST.sha256 缺失（生成：cd crates/rtcl-vm/tcl-stdlib && find . -type f ! -name MANIFEST.sha256 | sort | xargs sha256sum > MANIFEST.sha256）" >&2
    exit 2
fi
if ! sha256sum -c MANIFEST.sha256 --quiet 2>&1; then
    echo "tcl-stdlib: vendored 标准库校验和不符（54b694f4 红线：不修改 9.1 标准库任何文件）" >&2
    cd ../../..
    exit 1
fi
# 上游参照（.refer 在席时）：与 oracle 源码树逐字节对照（多出项白名单）
if [ -x ../../../../.refer/tcl910/tcl9.1.0/library/init.tcl ]; then
    extra=$(diff -rq . ../../../../.refer/tcl910/tcl9.1.0/library 2>/dev/null | grep "^Only in \." | grep -vE "VERSION|license\.terms|zipfs_procs\.tcl|MANIFEST\.sha256" || true)
    if [ -n "$extra" ]; then
        echo "tcl-stdlib: vendored 树多出非白名单文件（上游 = .refer/tcl910/tcl9.1.0/library）：" >&2
        echo "$extra" >&2
        cd ../../..
        exit 1
    fi
fi
cd ../../..

pass=0; fail=0; known=0
declare -a KNOWN_NAMES=()

run_both() {
    # run_both <name> <script> —— oracle vs rtcl(feature) 逐字节
    local name=$1 script=$2
    local o_out r_out
    o_out=$(timeout 15 "$ORACLE" <<< "$script" 2>&1)
    # rtcl 无 `-c` 旗标（tclsh 同——tclMain.c 契约：未知 -x 词进 argv、
    # 无脚本读 stdin）——`-c` 喂法恒空转（出生红）。stdin 管道同 oracle。
    r_out=$(timeout 15 "$RTCL_T91" <<< "$script" 2>&1)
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

# F4：zipfs_procs.tcl = tclZipfs.c 内嵌串的逐字物化——源码在席时对照
# （物化差一字节即红；.refer 缺席时跳过并注明）。
ZIPFS_C=".refer/tcl910/tcl9.1.0/generic/tclZipfs.c"
if [ -f "$ZIPFS_C" ]; then
    echo "tcl-stdlib: F. zipfs_procs.tcl 与 tclZipfs.c 内嵌串对照"
    # 提取 C 串字面（ZipFsFindProc 双引号续串），剥 C 转义，与物化
    # 文件的脚本体逐字节比（无转义写法——heredoc 嵌套安全性）。
    python3 - "$ZIPFS_C" crates/rtcl-vm/tcl-stdlib/zipfs_procs.tcl <<'PY' || fail=$((fail+1))
import re, sys
BS = chr(92)
c = open(sys.argv[1], encoding="utf-8", errors="replace").read()
m = re.search(
    r'static const char findproc' + r'\[\] =\s*((?:\s*"[^"]*")+)',
    c, re.S)
if not m:
    print("  SKIP zipfs: C 串提取模式未命中（上游结构变化——改提取器）")
    sys.exit(0)
# 相邻 C 字面续串拼接（"..."\n"..." 形），剥 C 转义后即脚本全文。
parts = re.findall(r'"([^"]*)"', m.group(1))
cs = "".join(parts)
cs = cs.replace(BS + "n", chr(10)).replace(BS + "t", chr(9))
cs = cs.replace(BS + chr(34), chr(34)).replace(BS + BS, BS)
body = open(sys.argv[2], encoding="utf-8").read()
# 物化文件 = 头注 + 串正文——串正文须为文件的后缀
if cs.strip() and body.rstrip().endswith(cs.strip().rstrip()):
    print("  ok   zipfs-verbatim")
else:
    print("  FAIL zipfs-verbatim（物化与 C 内嵌串不一致）")
    sys.exit(1)
PY
fi

echo "tcl-stdlib: pass=$pass fail=$fail known=$known (${KNOWN_NAMES[*]:-})"
[ "$fail" -eq 0 ]
