#!/usr/bin/env bash
# Build rtcl-wasm for the web: cargo -> wasm32 + wasm-bindgen JS bindings.
# Usage: ./build.sh [--dev] [--fast] [--size] [--core] [--jit] [--wasi] [--world] [--compiler]
set -euo pipefail
cd "$(dirname "$0")"

PROFILE=wasm-perf
FLAGS=(--profile wasm-perf)
SIZE_TRACK=0
CORE_TRACK=0
JIT_TRACK=0
WASI_TRACK=0
WORLD_TRACK=0
COMPILER_TRACK=0
FAST_TRACK=0
for arg in "$@"; do
    case "$arg" in
        --dev) PROFILE=debug; FLAGS=() ;;
        --fast) PROFILE=wasm-fast; FLAGS=(--profile wasm-fast); FAST_TRACK=1 ;;
        --size) SIZE_TRACK=1 ;;
        --core) CORE_TRACK=1 ;;
        --jit) JIT_TRACK=1 ;;
        --wasi) WASI_TRACK=1 ;;
        --world) WORLD_TRACK=1 ;;
        --compiler) COMPILER_TRACK=1 ;;
        *) echo "usage: $0 [--dev] [--fast] [--size] [--core] [--jit] [--wasi] [--world] [--compiler]" >&2; exit 2 ;;
    esac
done
if [[ $FAST_TRACK == 1 && -z "${WASM_NO_OPT:-}" ]]; then
    # 快编轨默认跳过 Binaryen（-Oz 在 perf 轨是尺寸/二次优化步骤，快编迭代
    # 不需要）；显式 WASM_NO_OPT=0 可强制开启。
    WASM_NO_OPT=1
fi
export WASM_NO_OPT="${WASM_NO_OPT:-}"
if [[ $SIZE_TRACK == 1 && "$PROFILE" != wasm-perf && "$PROFILE" != release ]]; then
    echo "--size requires the release profile（debug 面无尺寸意义）" >&2
    exit 2
fi

# ── WASI 轨（原 rtcl-wasi；单一 crate 双 target 产物）────────────────
# 裸 C ABI（rtcl_init/rtcl_eval/...），宿主以 host.call 帧协议 +
# rtcl_jit_host 四函数提供服务与 JIT。产物名保留 rtcl_wasi.wasm
# （rogo/wasmtime 外部宿主按名消费）。无 wasm-bindgen 步骤。
if [[ $WASI_TRACK == 1 ]]; then
    CARGO_FEATURES="wasi"
    if [[ $JIT_TRACK == 1 ]]; then
        CARGO_FEATURES="wasi,jit"
    fi
    cargo build -p rtcl-wasm --release --no-default-features \
        --features "$CARGO_FEATURES" --target wasm32-wasip1
    mkdir -p pkg
    # wasm-opt -Oz：实测 3.0MB → 2.6MB（-400KB，gzip 964KB）。
    if command -v wasm-opt >/dev/null && [[ "${WASM_NO_OPT:-}" != "1" ]]; then
        wasm-opt -Oz --all-features --converge "../../target/wasm32-wasip1/release/rtcl_wasm.wasm" \
            -o pkg/rtcl_wasi.wasm
    else
        cp "../../target/wasm32-wasip1/release/rtcl_wasm.wasm" pkg/rtcl_wasi.wasm
    fi
    echo "── wasi 轨数字链（pkg/rtcl_wasi.wasm）──"
    echo "raw: $(stat -c%s '../../target/wasm32-wasip1/release/rtcl_wasm.wasm') bytes"
    echo "opt: $(stat -c%s pkg/rtcl_wasi.wasm) bytes"
    echo "gzip: $(gzip -c9 pkg/rtcl_wasi.wasm | wc -c) bytes"
    exit 0
fi

CARGO_EXTRA=()
if [[ $JIT_TRACK == 1 ]]; then
    CARGO_EXTRA+=(--features jit)
fi

cargo build -p rtcl-wasm --target wasm32-unknown-unknown "${FLAGS[@]}" "${CARGO_EXTRA[@]}"

rm -rf pkg
# `--keep-lld-exports` 保留 LLD 合成的导出，包括
# `__indirect_function_table`（链接期 --export-table，见 .cargo/config.toml）
# ——浏览器宿主经 table.set 直装 JIT 编译模块（CAP_DIRECT_TABLE 零跳
# 路径；没有它走 JS trampoline 一次跳）。
wasm-bindgen --target web --keep-lld-exports \
    --out-dir pkg --out-name rtcl_wasm \
    "../../target/wasm32-unknown-unknown/${PROFILE}/rtcl_wasm.wasm"
# 零 JS 动态模块宿主接线：暴露 wasm-bindgen 内部的 raw wasm exports（table /
# 原生 ABI 导出），供 JS 将模块导入直接绑到 guest wasm 函数/表槽。
cat >> pkg/rtcl_wasm.js <<'RAW_EXPORTS'

export function __rtclRawExports() { return wasm; }
RAW_EXPORTS
cat >> pkg/rtcl_wasm.d.ts <<'RAW_EXPORTS_DTS'

export function __rtclRawExports(): WebAssembly.Exports;
RAW_EXPORTS_DTS

# Binaryen -Oz：LLVM 之后的第二轮尺寸优化（-8.5% raw；函数体内存访问
# 模式/不可达分支清理）。--all-features 因 trunc_sat/simd 等 MVP 后指
# 令已在产物中出现。跳过：WASM_NO_OPT=1 ./build.sh
if command -v wasm-opt >/dev/null && [[ "${WASM_NO_OPT:-}" != "1" ]]; then
    wasm-opt -Oz --all-features --converge pkg/rtcl_wasm_bg.wasm \
        -o pkg/rtcl_wasm_bg.wasm.tmp \
        && mv pkg/rtcl_wasm_bg.wasm.tmp pkg/rtcl_wasm_bg.wasm
    echo "wasm-opt -Oz applied: $(stat -c%s pkg/rtcl_wasm_bg.wasm) bytes"
fi

# ── size 轨（wasi 招②增量，docs/MODULARIZATION.md §5）──────────────
# 第二产物 profile wasm-size（inherits release，opt-level "s"）：尺寸
# 优先的构建变体——运行时代价 −40-50%（wasi 线 opt3→opt-s 同族实测
# 参照），只用于尺寸敏感的嵌入分发；dispatcher 真机面恒走 perf 轨。
# 只取 .wasm 作第二产物（*_size.wasm 后缀区分）：JS 胶水两轨同面
# （同 exports/imports），部署 = 同一份 rtcl_wasm.js 配 *_size.wasm
# 换名即用。两轨都过 wasm-opt -Oz。
if [[ $SIZE_TRACK == 1 ]]; then
    cargo build -p rtcl-wasm --target wasm32-unknown-unknown --profile wasm-size
    SIZE_TMP=$(mktemp -d)
    trap 'rm -rf "$SIZE_TMP"' EXIT
    wasm-bindgen --target web --keep-lld-exports \
        --out-dir "$SIZE_TMP" --out-name rtcl_wasm \
        "../../target/wasm32-unknown-unknown/wasm-size/rtcl_wasm.wasm"
    cp "$SIZE_TMP/rtcl_wasm_bg.wasm" pkg/rtcl_wasm_bg_size.wasm
    if command -v wasm-opt >/dev/null && [[ "${WASM_NO_OPT:-}" != "1" ]]; then
        wasm-opt -Oz --all-features --converge pkg/rtcl_wasm_bg_size.wasm \
            -o pkg/rtcl_wasm_bg_size.wasm.tmp \
            && mv pkg/rtcl_wasm_bg_size.wasm.tmp pkg/rtcl_wasm_bg_size.wasm
    fi
    echo "── size 轨数字链（pkg/rtcl_wasm_bg_size.wasm；运行时 −40-50%）──"
    echo "raw: $(stat -c%s '../../target/wasm32-unknown-unknown/wasm-size/rtcl_wasm.wasm') bytes"
    echo "opt: $(stat -c%s pkg/rtcl_wasm_bg_size.wasm) bytes"
    echo "gzip: $(gzip -c9 pkg/rtcl_wasm_bg_size.wasm | wc -c) bytes"
fi

echo "── perf 轨数字链（pkg/rtcl_wasm_bg.wasm）──"
echo "raw: $(stat -c%s "../../target/wasm32-unknown-unknown/${PROFILE}/rtcl_wasm.wasm") bytes"
if [[ -f pkg/rtcl_wasm_bg.wasm ]]; then
    echo "opt: $(stat -c%s pkg/rtcl_wasm_bg.wasm) bytes"
    echo "gzip: $(gzip -c9 pkg/rtcl_wasm_bg.wasm | wc -c) bytes"
fi

# ── core 轨（D6 Core Profile，specs/ARCH-DESIGN-20261126.md）──────────
# features core = std,io,dynmod（no file/json/ext + 无 ui/http/log/rules
# 词表层，OO 不在核心 wasm，由独立运行时模块按需装载）：网页应用最小化
# command script 核心——核心语言 + expr + list/dict/string + channel 内存面。
# 体积红线：opt ≤3MB（2026-12-22 用户裁定重锚；build.sh 内硬门禁）。
# profile 默认 wasm-size（opt-s，MODULARIZATION §5 同款口径：尺寸敏感
# 的嵌入分发承担 −40-50% 运行时代价）；CORE_PROFILE=release 可回 perf 档。
# 产物 pkg/rtcl_wasm_bg_core.wasm；JS 胶水两轨同面（同 exports/
# imports），部署 = 同一份 rtcl_wasm.js 换 .wasm 名即用。std 默认轨
# 照常先行——pkg/ 恒有全量面供标准门禁。
if [[ $CORE_TRACK == 1 ]]; then
    CORE_PROFILE="${CORE_PROFILE:-wasm-size}"
    cargo build -p rtcl-wasm --target wasm32-unknown-unknown \
        --profile "$CORE_PROFILE" --no-default-features --features core
    CORE_TMP=$(mktemp -d)
    trap 'rm -rf "$CORE_TMP"' EXIT
    wasm-bindgen --target web --keep-lld-exports \
        --out-dir "$CORE_TMP" --out-name rtcl_wasm \
        "../../target/wasm32-unknown-unknown/${CORE_PROFILE}/rtcl_wasm.wasm"
    cp "$CORE_TMP/rtcl_wasm_bg.wasm" pkg/rtcl_wasm_bg_core.wasm
    if command -v wasm-opt >/dev/null && [[ "${WASM_NO_OPT:-}" != "1" ]]; then
        wasm-opt -Oz --all-features --converge pkg/rtcl_wasm_bg_core.wasm \
            -o pkg/rtcl_wasm_bg_core.wasm.tmp \
            && mv pkg/rtcl_wasm_bg_core.wasm.tmp pkg/rtcl_wasm_bg_core.wasm
    fi
    CORE_OPT_BYTES="$(stat -c%s pkg/rtcl_wasm_bg_core.wasm)"
    CORE_MAX_BYTES="${CORE_MAX_BYTES:-$((3 * 1024 * 1024))}"
    echo "── core 轨数字链（pkg/rtcl_wasm_bg_core.wasm；红线 opt ≤3MB）──"
    echo "raw: $(stat -c%s "../../target/wasm32-unknown-unknown/${CORE_PROFILE}/rtcl_wasm.wasm") bytes"
    echo "opt: ${CORE_OPT_BYTES} bytes"
    echo "gzip: $(gzip -c9 pkg/rtcl_wasm_bg_core.wasm | wc -c) bytes"
    if [ "$CORE_OPT_BYTES" -gt "$CORE_MAX_BYTES" ]; then
        echo "core 轨体积门禁失败：opt=${CORE_OPT_BYTES} B > 红线 ${CORE_MAX_BYTES} B" >&2
        exit 1
    fi
fi

# ── world 轨（specs/WASM-WORLD-2026-12.md）────────────────────────────
# 独立构造 stdlib wasm（zero-import/no_std，脚本树内嵌）+ 打包 zip
# （release 剥符号 / debug 保留 name+DWARF+rtcl.debug 两变体 + Tcl 源脚本），
# 并产出 probe v1/v2 小模块供热替换测试。引擎本体仍是上面的 pkg/。
if [[ $WORLD_TRACK == 1 ]]; then
    echo "── world 轨：独立 stdlib wasm + rtcl_stdlib.zip ──"
    cargo build --manifest-path ../../crates/rtcl-stdlib-module/Cargo.toml \
        --target wasm32-unknown-unknown --release -j 2
    # 工具链二进制（rtcl-pkg）：独立 workspace，冷路径主机工具。
    cargo build --manifest-path ../../crates/rtcl-world/Cargo.toml --bin rtcl-pkg -j 2
    PKG_TOOL="../../target/debug/rtcl-pkg"
    STDLIB_WASM="../../crates/rtcl-stdlib-module/target/wasm32-unknown-unknown/release/rtcl_stdlib_module.wasm"
    "$PKG_TOOL" pack-stdlib \
        --raw-wasm "$STDLIB_WASM" \
        --scripts-dir ../../crates/rtcl-vm/tcl-stdlib \
        --prelude-dir ../../crates/rtcl-vm/src \
        --version 9.1.0 \
        --out pkg/rtcl_stdlib.zip \
        --extract-dir pkg/world
    for tag in v1 v2; do
        RTCL_PROBE_TAG="$tag" cargo build \
            --manifest-path ../../crates/rtcl-world-probe/Cargo.toml \
            --target wasm32-unknown-unknown --release -j 2
        cp "../../crates/rtcl-world-probe/target/wasm32-unknown-unknown/release/rtcl_world_probe.wasm" \
            "pkg/world/probe-$tag.wasm"
    done
    echo "world artifacts:"
    "$PKG_TOOL" inspect pkg/rtcl_stdlib.zip | sed 's/^/  /'
fi

# ── compiler 轨（specs/WASM-COMPILER-MODULE-2026-12.md）──────────────────
# 独立构建的 Tcl → wasm 编译器可选模块：独立 workspace/crate（不依赖
# engine/stdlib/JS bindings），零导入数值 envelope ABI，Binaryen -Oz +
# 严格体积预算。本轨只是把独立构建产物放入同一个 pkg/ 便于交付。
if [[ $COMPILER_TRACK == 1 ]]; then
    echo "── compiler 轨：独立 Tcl → wasm 编译器模块 ──"
    mkdir -p pkg
    bash ../rtcl-compiler-module/build.sh \
        --out "$PWD/pkg/rtcl_compiler.wasm" \
        --zip "$PWD/pkg/rtcl_compiler.zip" | sed 's/^/  /'
fi
echo "pkg/ generated: $(ls pkg | tr '\n' ' ')"
