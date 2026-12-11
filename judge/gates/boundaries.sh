#!/bin/bash
# 架构边界门（docs/ARCH-BOUNDARIES.md / P6）：防止所有权再次散落。
cd "$(dirname "$0")/../.."
fail=0
check_zero() {
    local name=$1; shift
    local n
    n=$("$@" | wc -l)
    if [ "$n" -ne 0 ]; then
        echo "boundaries: $name ($n)"
        "$@" | head -5
        fail=1
    fi
}
# 1. 第二套 proc 调用实现（含注释引用）禁止。
check_zero "jit_call_proc_direct 残留" grep -rn 'jit_call_proc_direct' crates --include='*.rs'
# 2. call_proc 只允许一个定义。
n=$(grep -rn 'fn call_proc' crates --include='*.rs' | wc -l)
[ "$n" -eq 1 ] || { echo "boundaries: call_proc definitions=$n"; fail=1; }
# 3. 返回选项键格式只允许在 return_opts.rs。
n=$(grep -rn --include="*.rs" -e '"-errorcode {}' -e '"-errorstack {}' -e '"-code {} -level' crates/rtcl-vm/src | grep -v return_opts.rs | wc -l)
[ "$n" -eq 0 ] || { echo "boundaries: 返回选项格式外溢 ($n)"; fail=1; }
# 4. 返回选项字典只经 ReturnOptions 构造（禁止 control.rs 再长 wrapper 层）。
n=$(grep -rn -e 'fn error_options_dict' -e 'fn return_options_dict' crates/rtcl-vm/src --include='*.rs' | grep -v return_opts.rs | wc -l)
[ "$n" -eq 0 ] || { echo "boundaries: return-options wrapper ($n)"; fail=1; }
# 5. 脚本片段求值入口只经 eval_site.rs（直接直呼 eval_arg_*/eval_body_value 禁止）。
n=$(grep -rn -e 'eval_body_value(' -e 'eval_arg_with_cmd_frame(' -e 'eval_arg_script_with_cmd_frame(' crates/rtcl-vm/src --include='*.rs' | grep -v 'src/interp/eval_site.rs' | grep -v 'src/interp/eval.rs' | wc -l)
[ "$n" -eq 0 ] || { echo "boundaries: direct eval entry ($n)"; fail=1; }
# 6. eval_with_cl 只允许在 eval.rs / eval_site.rs（provenance 入口单源）。
n=$(grep -rn 'eval_with_cl(' crates/rtcl-vm/src --include='*.rs' | grep -v 'src/interp/eval_site.rs' | grep -v 'src/interp/eval.rs' | wc -l)
[ "$n" -eq 0 ] || { echo "boundaries: direct eval_with_cl ($n)"; fail=1; }
# 7. 固定 TCL/NONE 错误码只允许 error_code.rs（禁止 set_error_code 字面量）。
n=$(grep -rn -E 'set_error_code\([^,]*, *"(NONE|TCL [^"]*|POSIX [^"]*|ARITH [^"]*|CLOCK [^"]*|REGEXP [^"]*)"' crates/rtcl-vm/src --include='*.rs' | grep -v error_code.rs | wc -l)
[ "$n" -eq 0 ] || { echo "boundaries: raw TCL error code ($n)"; fail=1; }
# 8. TCL LOOKUP 动态码只允许 error_code.rs 构造。
n=$(grep -rn 'format!("TCL LOOKUP' crates/rtcl-vm/src --include='*.rs' | grep -v error_code.rs | wc -l)
[ "$n" -eq 0 ] || { echo "boundaries: raw TCL LOOKUP format ($n)"; fail=1; }
# 9. 其他动态错误码族（POSIX/CLOCK/VALUE/ASSEM/ENCODING/ZLIB）只允许 error_code.rs。
n=$(grep -rEn 'format!\("(POSIX|CLOCK |TCL VALUE|TCL ASSEM|TCL ENCODING|TCL ZLIB|REGEXP)' crates/rtcl-vm/src --include='*.rs' | grep -v error_code.rs | wc -l)
[ "$n" -eq 0 ] || { echo "boundaries: raw dynamic code family ($n)"; fail=1; }
# 10. 固定 ARITH/POSIX/CLOCK/REGEXP 码只允许 error_code.rs。
n=$(grep -rEn 'set_error_code\([^,]*, *"(ARITH|POSIX|CLOCK|REGEXP)' crates/rtcl-vm/src --include='*.rs' | grep -v error_code.rs | wc -l)
[ "$n" -eq 0 ] || { echo "boundaries: raw fixed code family ($n)"; fail=1; }
# 11. 动态 TCL 码只允许 error_code.rs 构造。
n=$(grep -rn 'format!("TCL' crates/rtcl-vm/src --include='*.rs' | grep -v error_code.rs | wc -l)
[ "$n" -eq 0 ] || { echo "boundaries: raw TCL format ($n)"; fail=1; }
# 12. 槽值双存储（call-frame / top-level cache）只经 frame_slot_value。
n=$(grep -rEn 'frames\.last\(\)[^;]*\.slots\.get|top_slots[^;]*\.values\.get|ts\.values\.get' crates/rtcl-vm/src --include='*.rs' | grep -v 'src/interp/vars.rs' | wc -l)
[ "$n" -eq 0 ] || { echo "boundaries: direct slot storage read ($n)"; fail=1; }
# 13. 尺寸红线测试在位。
[ -f crates/rtcl-vm/tests/arch_budgets.rs ] || { echo "boundaries: arch_budgets.rs missing"; fail=1; }
[ $fail -eq 0 ] && echo "boundaries: ok"
exit $fail
