#!/usr/bin/env bash
# 设计器运行时专用 wasm 构建：release LLVM 优化，但跳过 Binaryen -Oz。
# 依据：-Oz 在 capture span 切片（多字节文本 + design_seq 变长后缀）
# 上存在误编译，触发偶发 unreachable（panic hook 不触发，非 Rust panic）。
# 2026-11-18 实测：-Oz 下自举模板 7 次载入 1 次失败；no-opt 下 7/7 成功。
# 体积代价：2.30MB vs 2.11MB（+9%），设计器工具可接受。
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../../.." && pwd)"
WASM_NO_OPT=1 bash "$repo/crates/rtcl-wasm/build.sh"
bash "$here/sync-wasm.sh"
