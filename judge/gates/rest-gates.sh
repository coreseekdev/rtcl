#!/bin/bash
# 提交纪律的余下部分：sweep 与 workspace 测试。用法：bash judge/gates/rest-gates.sh <tag>
# 在仓库任何 worktree 里都可用；日志写在 <worktree>/target/audit/（git-ignored）。
cd "$(dirname "$0")/../.."
mkdir -p target/audit
log=target/audit/rest-$1.log
: > $log
# 门禁壳曾只记日志恒 0 退出——workspace/sweep 面的失败对 `bash
# rest-gates.sh; echo $?` 完全不可见（traceev 批审计实证）。聚合 rc。
fail=0
run() { local name=$1; shift; local t0=$(date +%s); echo "=== $name" >> $log; "$@" >> $log 2>&1; local rc=$?; echo "=== $name rc=$rc ($(( $(date +%s) - t0 ))s)" >> $log; [ $rc -ne 0 ] && fail=1; }
run sweep bash judge/sweep.sh
# workspace 测试**不带 ulimit** + `-j 1`：tk-demo 的大链接在 6M 上限
# 下必失败（2026-11-26 两次实证）；机器内存受共租挤压时 -j 2 的并行
# 链接同样 OOM（2026-11-29 实证，Cannot allocate memory 无 cap 也炸）
# ——串行链接面。rc 取 cargo 本尊（管道进 grep 会把 rc 换成 grep 的，
# 链接失败假绿过门一次），摘要 grep 只做展示。
run workspace bash -c 'out=$(cargo test --workspace --no-fail-fast -j 1 2>&1); rc=$?; printf "%s\n" "$out" | grep -E "^test result|FAILED|panicked|^error" | grep -v fn_addr_eq | tail -80; exit $rc'
echo ALLDONE >> $log
exit $fail

