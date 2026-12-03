#!/bin/bash
# 最小默认构建门禁（2026-12-04 default-members 收窄面防腐剂）。
# 根 Cargo.toml 的 default-members 只含 tcl core + rtcl-cli + rtcl-wasm
# （web / web designer〔ui/designer 分支〕依赖面）；Tk（nsh git fork +
# GTK4/pangocairo）、net（reqwest）、expect、jit、data、jemalloc、
# alloc 计数全部 opt-in。本脚本用 cargo tree 扫 cli / wasm 的默认
# 依赖图，谁把 opt-in 重物转成无条件依赖就在这里第一时间炸。秒级开销。
cd "$(dirname "$0")/../.."
FORBIDDEN='nsh-core|nsh-base|nsh-engine|nsh-testing|nsh-js|nsh-macros|nsh-package|nsh-platform|gtk4|pangocairo|reqwest|rtcl-tk-core|rtcl-tk-runtime|rtcl-tk-nsh|rtcl-tk-demo|rtcl-tk-app|rtcl-native|rtcl-expect|rtcl-jit|rtcl-data|tikv-jemallocator|serde_yaml|alloc-probe'
rc=0
for pkg in rtcl-cli rtcl-wasm; do
    out=$(cargo tree -e no-dev -p "$pkg" 2>&1) || {
        echo "minimal-default: cargo tree -p $pkg failed:" >&2
        echo "$out" | tail -5 >&2
        rc=1
        continue
    }
    hits=$(echo "$out" | grep -E "$FORBIDDEN")
    if [ -n "$hits" ]; then
        echo "minimal-default: 默认依赖图混入 opt-in 重物（-p $pkg）：" >&2
        echo "$hits" >&2
        rc=1
    fi
done
if [ $rc = 0 ]; then
    echo "minimal-default: clean（rtcl-cli / rtcl-wasm 默认图无 opt-in 重物）"
fi
exit $rc
