#!/usr/bin/env bash
# encsys 批：encoding system 随 OS locale 的启动推导钉形（探针外驱动——
# probes/judge 门自身钉 C.utf8 引擎窗，locale 变体只能在门外以 env 前缀
# 驱动）。oracle 矩阵（2026-12-01 tclsh9.1 逐字实测，glibc）：
#   LC_ALL/LC_CTYPE/LANG 全未设   → iso8859-1
#   LC_ALL=C / LANG=C / LANG=POSIX→ iso8859-1（ANSI_X3.4-1968 特映射）
#   LC_ALL=C.utf8 / en_US.utf8    → utf-8
#   LANG=xx_XX.bogus（不可用）    → utf-8 兜底
#   LC_ALL=（空值视同未设）        → 走 LC_CTYPE/LANG
#   优先级 LC_ALL > LC_CTYPE > LANG
# rtcl 同矩阵（encoding::initial_system_encoding：同优先级 env 解析，
# 不调 setlocale——零进程副作用；wasm 恒 utf-8 不在本脚本面，wasm32
# 无 locale 语义）。双引擎逐字节对比 + 期望值断言双保险。
# 用法：bash judge/encsys-locale.sh   （rtcl 需先 cargo build --release）
set -u
cd "$(dirname "$0")/.."
ORACLE="${JUDGE_ORACLE:-$PWD/.refer/tcl910/inst/bin/tclsh9.1}"
[ -x "$ORACLE" ] || ORACLE=/home/nzinfo/src.note/rtcl/.refer/tcl910/inst/bin/tclsh9.1
RTCL=./target/release/rtcl
if [ ! -x "$RTCL" ]; then echo "encsys-locale: $RTCL not found; cargo build --release -p rtcl-cli first" >&2; exit 2; fi
if [ ! -x "$ORACLE" ]; then echo "encsys-locale: oracle not found ($ORACLE)" >&2; exit 2; fi

TCLF=$(mktemp /tmp/encsys-locale.XXXXXX.tcl)
trap 'rm -f "$TCLF"' EXIT
cat > "$TCLF" <<'EOF'
puts [encoding system]
puts [fconfigure stdout -encoding]
puts [binary scan [encoding convertto [encoding convertfrom iso8859-1 [binary format H* e9]]] H* h; set h]
EOF

# 期望值：按 env 前缀（LC_ALL > LC_CTYPE > LANG，空=未设）推导。
#   空/C/POSIX → iso8859-1/iso8859-1/e9（é latin1 直映字节）
#   *utf8*     → utf-8/utf-8/c3a9（é 的 UTF-8）
#   其余（未知 locale，setlocale 失败）→ utf-8/utf-8/c3a9 兜底
#   （oracle LANG=xx_XX.bogus 实测 utf-8；表外字符集同兜底）
expect_for() {
    local val=""
    local arg
    for arg in "$@"; do
        case "$arg" in
            LC_ALL=*) [ -z "$val" ] && val="${arg#LC_ALL=}" ;;
        esac
    done
    if [ -z "$val" ]; then
        for arg in "$@"; do
            case "$arg" in
                LC_CTYPE=*) [ -z "$val" ] && val="${arg#LC_CTYPE=}" ;;
            esac
        done
    fi
    if [ -z "$val" ]; then
        for arg in "$@"; do
            case "$arg" in
                LANG=*) [ -z "$val" ] && val="${arg#LANG=}" ;;
            esac
        done
    fi
    case "$(echo "$val" | tr 'A-Z' 'a-z')" in
        "" | c | posix) echo "iso8859-1/iso8859-1/e9" ;;
        *) echo "utf-8/utf-8/c3a9" ;;
    esac
}

fail=0
run_window() {
    local label="$1"; shift
    local o r exp
    o=$(env -i HOME=/tmp PATH=/usr/bin:/bin "$@" timeout 15 "$ORACLE" "$TCLF" 2>&1)
    r=$(env -i HOME=/tmp PATH=/usr/bin:/bin "$@" timeout 15 "$RTCL" -f "$TCLF" 2>&1)
    exp=$(expect_for "$@")
    if [ "$o" = "$r" ]; then
        echo "  $label: SAME [$(echo "$o" | tr '\n' ' ')]"
    else
        echo "  $label: DIFF oracle=[$(echo "$o" | tr '\n' ' ')] rtcl=[$(echo "$r" | tr '\n' ' ')]" >&2
        fail=1
    fi
    if [ "$(echo "$o" | tr '\n' '/' | sed 's|/$||')" != "$exp" ]; then
        echo "  $label: 期望偏离 expect=[$exp]" >&2
        fail=1
    fi
}

echo "== encsys locale 窗（双引擎逐字节 + 期望值）=="
run_window "clean(no-locale)"
run_window "LC_ALL=C"            LC_ALL=C
run_window "LC_ALL=C.utf8"       LC_ALL=C.utf8
run_window "LC_ALL=C.UTF-8"      LC_ALL=C.UTF-8
run_window "LC_ALL=en_US.utf8"   LC_ALL=en_US.utf8
run_window "LC_ALL=POSIX"        LC_ALL=POSIX
run_window "LC_ALL=bogus"        LC_ALL=xx_XX.bogus
run_window "LC_ALL=empty"        LC_ALL=
run_window "LC_CTYPE=C"          LC_CTYPE=C
run_window "LC_CTYPE=C.utf8"     LC_CTYPE=C.utf8
run_window "LANG=C"              LANG=C
run_window "LANG=POSIX"          LANG=POSIX
run_window "LANG=en_US.utf8"     LANG=en_US.utf8
run_window "LANG=bogus"          LANG=xx_XX.bogus
run_window "prio LC_ALL>CTYPE"   LC_ALL=en_US.utf8 LC_CTYPE=C
run_window "prio LC_CTYPE>LANG"  LC_CTYPE=C LANG=en_US.utf8
if [ "$fail" = 0 ]; then echo "encsys-locale: 全窗 SAME"; else echo "encsys-locale: FAIL" >&2; exit 1; fi
