#!/usr/bin/env bash
# Unified High-Performance Rust Lint Gate for rtcl
#
# Layers:
#   L1: Native Clippy (strict/relaxed CLIPPY_CONF_DIR + perf/disallowed/layout lints)
#   L2: Custom syn AST linter (tools/rtcl-lint: PERF001..PERF011)
#   L3: Compile-time cache-line / stack / arena assertions (rtcl-perf-guard)
#
# Usage:
#   bash judge/gates/perf-lint.sh --self-test
#   bash judge/gates/perf-lint.sh --mode report  [--tier strict|relaxed|all]
#   bash judge/gates/perf-lint.sh --mode enforce [--tier strict|relaxed|all] [--baseline <json>]
#   bash judge/gates/perf-lint.sh --skip-clippy  [--mode report|enforce]

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT"

MODE="report"
TIER="strict"
BASELINE=""
SELF_TEST=0
SKIP_CLIPPY=0

while [[ $# -gt 0 ]]; do
    case "$1" in
        --self-test)   SELF_TEST=1; shift ;;
        --mode)        MODE="$2"; shift 2 ;;
        --tier)        TIER="$2"; shift 2 ;;
        --baseline)    BASELINE="$2"; shift 2 ;;
        --skip-clippy) SKIP_CLIPPY=1; shift ;;
        -h|--help)
            sed -n '2,15p' "$0"
            exit 0
            ;;
        *)
            echo "Unknown option: $1" >&2
            exit 2
            ;;
    esac
done

STRICT_PKGS=(
    rtcl-perf-guard
    rtcl-ir
    rtcl-parser
    rtcl-unicode
    rtcl-regexp-spencer
    rtcl-vm
    rtcl-core
    rtcl-native
)

RELAXED_PKGS=(
    rtcl-cli
    rtcl-expect
    rtcl-data
    rtcl-wasm
    rtcl-jit
    rtcl-towasm
)

CLIPPY_STRICT_FLAGS=(
    -D clippy::perf
    -D clippy::disallowed_types
    -D clippy::disallowed_methods
    -D clippy::disallowed_macros
    -D clippy::rc_buffer
    -D clippy::rc_mutex
    -D clippy::vec_box
    -D clippy::linkedlist
    -D clippy::large_types_passed_by_value
    -D clippy::large_stack_arrays
    -D clippy::large_include_file
    -D clippy::result_large_err
    -D clippy::ptr_arg
    -D clippy::cloned_instead_of_copied
    -D clippy::implicit_clone
    -D clippy::redundant_clone
    -D clippy::assigning_clones
    -D clippy::cloned_ref_to_slice_refs
    -D clippy::needless_collect
    -D clippy::format_push_string
    -D clippy::string_add
    -D clippy::string_add_assign
    -D clippy::inefficient_to_string
    -D clippy::manual_string_new
    -D clippy::trivially_copy_pass_by_ref
    -D clippy::needless_pass_by_value
    -D clippy::unnecessary_box_returns
    -D clippy::collection_is_never_read
    -D clippy::zero_sized_map_values
    -D clippy::mutex_atomic
    -D clippy::mutex_integer
    -D clippy::significant_drop_tightening
    -D clippy::suboptimal_flops
    -D clippy::allow_attributes
    -D clippy::allow_attributes_without_reason
)

CLIPPY_RELAXED_FLAGS=(
    -D clippy::perf
    -D clippy::disallowed_types
    -D clippy::disallowed_methods
    -D clippy::disallowed_macros
    -D clippy::rc_buffer
    -D clippy::rc_mutex
    -D clippy::vec_box
    -D clippy::linkedlist
    -D clippy::format_push_string
    -D clippy::redundant_clone
    -D clippy::zero_sized_map_values
)

run_clippy_negative_fixture() {
    local tmpd
    tmpd="$(mktemp -d)"
    trap 'rm -rf "$tmpd"' RETURN

    mkdir -p "$tmpd/src"
    cat > "$tmpd/Cargo.toml" <<'EOF'
[package]
name = "clippy_neg_fixture"
version = "0.1.0"
edition = "2021"
EOF
    cat > "$tmpd/src/lib.rs" <<'EOF'
use std::rc::Rc;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, LinkedList};
use std::io::BufRead;

pub enum HugeEnum {
    Small(u8),
    Huge([u64; 32]),
}

pub fn bad_rc_str(s: &str) -> Rc<str> { Rc::from(s) }
pub fn bad_refcell() -> RefCell<u32> { RefCell::new(0) }
pub fn bad_hashmap() -> HashMap<u32, u32> { HashMap::new() }
pub fn bad_linkedlist() -> LinkedList<u32> { LinkedList::new() }
pub fn bad_leak(v: Vec<u8>) -> &'static [u8] { v.leak() }
pub fn bad_box_local(b: Box<u64>) -> u64 { *b }
pub fn bad_box_collection(v: Box<Vec<u32>>) -> usize { v.len() }
pub fn bad_vec_box(v: Vec<Box<u64>>) -> usize { v.len() }
pub fn bad_format_push(s: &mut String, x: u32) { s.push_str(&format!("v={x}")); }
pub fn bad_triv_copy(x: &u32) -> u32 { *x }
pub fn bad_pass_by_val(s: String) -> usize { s.len() }
pub fn bad_redundant_clone(s: String) -> String { let t = s.clone(); t }
pub fn bad_bufread_lines<R: BufRead>(r: R) -> usize { r.lines().count() }
pub fn bad_dbg(x: u32) -> u32 { dbg!(x) }
pub fn bad_zero_map() -> BTreeMap<u32, ()> { BTreeMap::new() }
pub struct BigErr([u8; 96]);
pub fn bad_large_err() -> Result<u32, BigErr> { Ok(1) }
pub fn bad_assign_clone(a: &mut String, b: &str) { *a = b.to_owned(); }
pub fn bad_string_add(s: String) -> String { s + "x" }
#[allow(clippy::disallowed_types)]
pub fn bad_allow_bypass() -> Rc<u32> { Rc::new(1) }
EOF

    local out
    set +e
    out="$(CLIPPY_CONF_DIR="$ROOT/tools/rtcl-lint/config/strict" \
        cargo clippy --manifest-path "$tmpd/Cargo.toml" --offline -- "${CLIPPY_STRICT_FLAGS[@]}" 2>&1)"
    local rc=$?
    set -e

    if [[ $rc -eq 0 ]]; then
        echo "[FAIL] L1 Clippy negative fixture unexpectedly succeeded!" >&2
        exit 1
    fi

    local expected=(
        "alloc::rc::Rc"
        "rtcl_perf_guard::StringArena"
        "core::cell::RefCell"
        "std::collections::HashMap"
        "std::collections::LinkedList"
        "alloc::vec::Vec::leak"
        "large size difference between variants"
        "local variable"
        "box_collection"
        "vec_box"
        "format_push_string"
        "trivially_copy_pass_by_ref"
        "needless_pass_by_value"
        "redundant_clone"
        "std::io::BufRead::lines"
        "std::dbg"
        "zero_sized_map_values"
        "result_large_err"
        "assigning_clones"
        "string_add"
        "allow_attributes"
    )
    for needle in "${expected[@]}"; do
        if ! grep -qi "$needle" <<<"$out"; then
            echo "[FAIL] L1 Clippy negative fixture did not emit expected diagnostic: $needle" >&2
            echo "$out" >&2
            exit 1
        fi
    done
    echo "[PASS] L1 Clippy negative fixture rejected all 20 anti-pattern classes (with StringArena replacement hint)"
}

if [[ $SELF_TEST -eq 1 ]]; then
    echo "=== [SELF-TEST] L3: rtcl-perf-guard unit & layout tests ==="
    cargo test -p rtcl-perf-guard --offline

    echo "=== [SELF-TEST] L1 (positive): strict Clippy on rtcl-perf-guard ==="
    CLIPPY_CONF_DIR="$ROOT/tools/rtcl-lint/config/strict" \
        cargo clippy -p rtcl-perf-guard --all-targets --offline -- "${CLIPPY_STRICT_FLAGS[@]}"

    echo "=== [SELF-TEST] L1 (negative): strict Clippy rejects synthetic anti-patterns ==="
    run_clippy_negative_fixture

    echo "=== [SELF-TEST] L2: rtcl-lint AST linter tests (PERF001..PERF018 + ratchet) ==="
    cargo test -p rtcl-lint --offline

    echo "=== [SELF-TEST] ALL PASSED ==="
    exit 0
fi

FAIL=0

echo "=== [L3] Compile-time layout & Arena self-check (rtcl-perf-guard) ==="
cargo test -p rtcl-perf-guard --offline

echo "=== [L2] AST Performance Lint (rtcl-lint --tier $TIER --mode $MODE) ==="
L2_ARGS=(--workspace "$ROOT" --tier "$TIER" --mode "$MODE")
if [[ -n "$BASELINE" ]]; then
    L2_ARGS+=(--baseline "$BASELINE")
fi
if ! cargo run -q -p rtcl-lint --offline -- "${L2_ARGS[@]}"; then
    FAIL=1
fi

if [[ $SKIP_CLIPPY -eq 0 ]]; then
    if [[ "$TIER" == "strict" || "$TIER" == "all" ]]; then
        echo "=== [L1] Clippy Strict Tier ==="
        for pkg in "${STRICT_PKGS[@]}"; do
            echo "--- clippy (strict): $pkg ---"
            if ! CLIPPY_CONF_DIR="$ROOT/tools/rtcl-lint/config/strict" \
                cargo clippy -p "$pkg" --lib --no-deps --offline -- "${CLIPPY_STRICT_FLAGS[@]}"; then
                if [[ "$MODE" == "enforce" ]]; then
                    FAIL=1
                fi
            fi
        done
    fi
    if [[ "$TIER" == "relaxed" || "$TIER" == "all" ]]; then
        echo "=== [L1] Clippy Relaxed Tier ==="
        for pkg in "${RELAXED_PKGS[@]}"; do
            echo "--- clippy (relaxed): $pkg ---"
            if ! CLIPPY_CONF_DIR="$ROOT/tools/rtcl-lint/config/relaxed" \
                cargo clippy -p "$pkg" --lib --no-deps --offline -- "${CLIPPY_RELAXED_FLAGS[@]}"; then
                if [[ "$MODE" == "enforce" ]]; then
                    FAIL=1
                fi
            fi
        done
    fi
fi

if [[ $FAIL -ne 0 && "$MODE" == "enforce" ]]; then
    echo "=== perf-lint: FAILED (enforce mode) ===" >&2
    exit 1
fi
echo "=== perf-lint: DONE (mode=$MODE, tier=$TIER) ==="
