#!/bin/bash
# 门禁速跑集（quick gates），顺序跑进一个日志。用法：bash judge/gates/quick-gates.sh <tag>
# 在仓库任何 worktree 里都可用；日志写在 <worktree>/target/audit/（git-ignored）。
cd "$(dirname "$0")/../.."
mkdir -p target/audit
tag=$1
log=target/audit/quick-$tag.log
: > $log
# 门禁二进制新鲜度防线：任一 crate 源文件比 release 二进制新 → 拒跑。
# stale-binary 陷阱两次实证：F2 轮 sweep 跑到 dbg 换入的非标二进制、
# 6b 轮 crash-gate 跑到旧 release（d27 v12 漏网至 6d 轮才炸）。
if [ -n "$(find crates -name '*.rs' -newer target/release/rtcl -print -quit 2>/dev/null)" ]; then
    echo "quick-gates: target/release/rtcl stale (crate sources newer) — cargo build --release first" >&2
    exit 2
fi
run() { local name=$1; shift; local t0=$(date +%s); echo "=== $name" >> $log; "$@" >> $log 2>&1; local rc=$?; echo "=== $name rc=$rc ($(( $(date +%s) - t0 ))s)" >> $log; }
run judge bash judge/run.sh
run crash-gate bash judge/crash-gate.sh
run probes bash judge/gates/probes-with-baseline.sh
run vm-lib bash -c 'ulimit -v 3400000; cargo test -p rtcl-vm --lib 2>&1 | grep -E "^test result|FAILED|panicked" | grep -v fn_addr_eq'
run vm-lib-nostd bash -c 'ulimit -v 3400000; cargo test -p rtcl-vm --no-default-features --features rtcl_std --lib 2>&1 | grep -E "^test result|FAILED|panicked" | grep -v fn_addr_eq'
# 内嵌解释器子集（Rust 宿主内嵌、仅解释执行）：embedded 臂曾有「无门禁
# 保活 → 烂 4655 错」的前科——本行是它的防腐剂，不许再摘。
# 编译失败也要留痕（vm-embedded 曾空输出 rc=1，根因被 grep 吞掉——
# H1 实证）：错误行落日志，count_errors 判失败。
run vm-embedded bash -c 'ulimit -v 3400000; out=$(cargo test -p rtcl-vm --no-default-features --features embedded --lib 2>&1); echo "$out" | grep -E "^test result|FAILED|panicked" | grep -v fn_addr_eq; echo "$out" | grep -E "^error" -A6 | head -30; [ "$(echo "$out" | grep -cE "^error(\[|:)")" = 0 ]'
# wasm-lib 曾假绿（2026-12-05 H1 实证）：grep 模式含 ^error 时编译失败
# 也 rc=0——管线 rc 是 grep 的不是 cargo 的。改 count_errors 判失败。
run wasm-lib bash -c 'ulimit -v 3400000; out=$(cargo test -p rtcl-wasm 2>&1); echo "$out" | grep -E "^test result|FAILED|panicked" | grep -v fn_addr_eq; echo "$out" | grep -E "^error" -A6 | head -30; [ "$(echo "$out" | grep -cE "^error(\[|:)")" = 0 ]'
# A compile error must fail the step: the rc of a pipeline into grep/head
# is grep's, not cargo's (a broken wasm build passed here once).
count_errors() { grep -cE "^error(\[|:)" || true; }
run check-iofile bash -c 'ulimit -v 3400000; out=$(cargo check -p rtcl-vm --no-default-features --features io,file 2>&1); echo "$out" | grep -E "^error" -A6 | head -30; echo "$out" | grep -E "Finished"; [ "$(echo "$out" | grep -cE "^error(\[|:)")" = 0 ]'
run check-noregexp bash -c 'ulimit -v 3400000; out=$(cargo check -p rtcl-vm --no-default-features --features io,file,package,env,clock,encoding,json 2>&1); echo "$out" | grep -E "^error" -A6 | head -30; echo "$out" | grep -E "Finished"; [ "$(echo "$out" | grep -cE "^error(\[|:)")" = 0 ]'
run check-lite bash -c 'ulimit -v 3400000; out=$(cargo check -p rtcl-vm --no-default-features --features regexp-lite,io,file 2>&1); echo "$out" | grep -E "^error" -A6 | head -30; echo "$out" | grep -E "Finished"; [ "$(echo "$out" | grep -cE "^error(\[|:)")" = 0 ]'
run check-nospencer bash -c 'ulimit -v 3400000; out=$(cargo check -p rtcl-vm --no-default-features --features regexp,io,file 2>&1); echo "$out" | grep -E "^error" -A6 | head -30; echo "$out" | grep -E "Finished"; [ "$(echo "$out" | grep -cE "^error(\[|:)")" = 0 ]'
run wasm32 bash -c 'ulimit -v 3400000; out=$(cargo build -p rtcl-wasm --target wasm32-unknown-unknown -j 2 2>&1); echo "$out" | grep -E "^error" -A6 | head -30; echo "$out" | grep -E "Finished"; [ "$(echo "$out" | grep -cE "^error(\[|:)")" = 0 ]'
# 最小默认构建防腐剂（default-members 收窄面）：opt-in 重物回流默认图即炸。
run minimal-default bash judge/gates/minimal-default.sh
# vendored 标准库完整性门（ARCH-TODO F4，2026-12-05 接入）：MANIFEST
# 校验和 + 上游白名单 diff + zipfs C 串逐字对照 + 行为冒烟。
run tcl-stdlib bash judge/gates/tcl-stdlib.sh
# 发布物门禁（ARCH-TODO F2，2026-12-06 接入）：仓库外二进制跑 judge
# ——blob 单源化后「被测路径 = 运行路径」的防腐剂。
run relocated-bin bash judge/gates/relocated-bin.sh
# miniz_oxide 编码器布局 self-oracle（acceptance known-skip 的配套看护；
# 官方 zlib.test 4 例为系统 zlib 布局钉形，见 specs/DIVERGENCES.md）。
run zlib-layout bash judge/gates/zlib-layout.sh
# tclFCmd.c 机制面文件门（官方 fCmd.test，Failed=0）。
run fcmd bash judge/gates/fcmd.sh
run error bash judge/gates/error.sh
# trace.test 文件门（2026-12-11）：变量/命令/执行 trace 生命周期。
run trace bash judge/gates/trace.sh
# 架构边界腐败剂（P6）：第二套 proc 实现/选项格式外溢/尺寸红线。
run boundaries bash judge/gates/boundaries.sh
# X15（ARCH-TODO R5，2026-12-07 接入）：perf-lint 静态红线随速跑集
# （expect 注记漂移守卫——report 模式 rc=0，红线面即 quick 可见）。
run perf-lint bash judge/gates/perf-lint.sh
# X9（ARCH-TODO R5，2026-12-09 接入）：确定性差分模糊四件套（扫描器
# 6000 例 + 命令表序 20 种子 + 变量链接 20 种子 ×400 步）——oracle
# 现跑现比，无基线腐化面。
run fuzz bash judge/fuzz/run-fuzz.sh
# 约束③（2026-12-09 接入）：rtcl vs tclsh9.1 性能对比分析套（启动/
# 递归/热循环/$args/dict/string/apply/TIP280 链，中位数 3 取 1）。
# 输出核对结果值一致性；比值仅报告（perf 预算线另案 perf-gate）。
run bench bash judge/gates/bench-compare.sh
echo ALLDONE >> $log

