#!/usr/bin/env bash
# 把 crates/rtcl-wasm/pkg（build.sh 产物）同步到 public/pkg，供运行时
# 动态 import('/pkg/rtcl_wasm.js')。pkg 是生成物：不提交（gitignore）。
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../../.." && pwd)"
src="$repo/crates/rtcl-wasm/pkg"
dst="$here/../public/pkg"
if [ ! -f "$src/rtcl_wasm.js" ]; then
  echo "error: $src/rtcl_wasm.js 不存在——先在仓库根跑 bash crates/rtcl-wasm/build.sh" >&2
  exit 1
fi
mkdir -p "$dst"
cp -f "$src/rtcl_wasm.js" "$src/rtcl_wasm.d.ts" "$src/rtcl_wasm_bg.wasm" "$src/rtcl_wasm_bg.wasm.d.ts" "$dst/"
echo "synced wasm pkg -> public/pkg"
