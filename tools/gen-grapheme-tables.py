#!/usr/bin/env python3
"""Generate rtcl-unicode grapheme tables from tcl 9.1's vendored utf8proc.

Data chain (utf8proc.c unsafe_get_property):
  properties[stage2table[stage1table[cp >> 8] + (cp & 255)]]
Extract per-codepoint (boundclass, indic_conjunct_break) → Rust ranges.
"""
import os
import re, sys

# H3 第 10 条（2026-12-06）：字面绝对路径 → 仓库相对（脚本以任意 cwd
# 运行均可；rtcl 仓库外迁时经 RTCL_ROOT 覆盖）。
_ROOT = os.environ.get(
    "RTCL_ROOT",
    os.path.abspath(os.path.join(os.path.dirname(__file__), "..", "..")),
)
SRC = os.path.join(_ROOT, ".refer/tcl910/tcl9.1.0/utf8proc")

# --- enum values from utf8proc.h ---
hdr = open(f"{SRC}/utf8proc.h").read()
bc_vals = {}
for m in re.finditer(r'UTF8PROC_BOUNDCLASS_(\w+)\s*=\s*(\d+)', hdr):
    bc_vals[f"UTF8PROC_BOUNDCLASS_{m.group(1)}"] = int(m.group(2))
cat_vals = {}
for m in re.finditer(r'UTF8PROC_CATEGORY_(\w+)\s*=\s*(\d+)', hdr):
    cat_vals[f"UTF8PROC_CATEGORY_{m.group(1)}"] = int(m.group(2))
icb_vals = {}
for m in re.finditer(r'UTF8PROC_INDIC_CONJUNCT_BREAK_(\w+)\s*=\s*(\d+)', hdr):
    icb_vals[f"UTF8PROC_INDIC_CONJUNCT_BREAK_{m.group(1)}"] = int(m.group(2))
assert len(bc_vals) >= 21 and len(icb_vals) == 4, (len(bc_vals), len(icb_vals))

def parse_table(text, name):
    m = re.search(rf'static const utf8proc_\w+ {name}\[\]\s*=\s*\{{(.*?)\n\}};', text, re.S)
    assert m, name
    body = m.group(1)
    # strip comments
    body = re.sub(r'/\*.*?\*/', '', body, flags=re.S)
    return [int(x) for x in re.findall(r'-?\d+', body)]

data = open(f"{SRC}/utf8proc_data.c").read()
stage1 = parse_table(data, "utf8proc_stage1table")
stage2 = parse_table(data, "utf8proc_stage2table")

# properties: extract last two fields (boundclass, icb) per entry
m = re.search(r'static const utf8proc_property_t utf8proc_properties\[\]\s*=\s*\{(.*?)\n\};', data, re.S)
body = re.sub(r'/\*.*?\*/', '', m.group(1), flags=re.S)
props = []
for em in re.finditer(r'\{([^{}]*)\}', body):
    fields = [f.strip() for f in em.group(1).split(',')]
    assert len(fields) >= 2
    bc, icb = fields[-2], fields[-1]
    cat = fields[0]
    assert bc in bc_vals, bc
    assert icb in icb_vals, icb
    catv = cat_vals.get(cat)
    if catv is None:
        # 数字直书（fallback 条目的 category=0 = utf8proc 内部 "no
        # category" 占位——数值即枚举值）
        catv = int(cat)
    mn = cat_vals["UTF8PROC_CATEGORY_MN"]
    mc = cat_vals["UTF8PROC_CATEGORY_MC"]
    me = cat_vals["UTF8PROC_CATEGORY_ME"]
    props.append((bc_vals[bc], icb_vals[icb], catv in (mn, mc, me)))

def get_property(cp):
    return props[stage2[stage1[cp >> 8] + (cp & 255)]]

MAXCP = 0x110000
# sanity: ZWJ = U+200D → boundclass ZWJ(14)
zwj = get_property(0x200D)
assert zwj[0] == bc_vals["UTF8PROC_BOUNDCLASS_ZWJ"], zwj
# CR 0x0D → CR(2)
assert get_property(0x0D)[0] == bc_vals["UTF8PROC_BOUNDCLASS_CR"]

# emit compressed ranges: (start, end, class = bc | icb<<5)
ranges = []
prev = None
start = 0
for cp in range(MAXCP):
    bc, icb, is_mark = get_property(cp)
    cls = bc | (icb << 5) | ((1 << 7) if is_mark else 0)
    if prev is None:
        prev, start = cls, cp
    elif cls != prev:
        ranges.append((start, cp - 1, prev))
        prev, start = cls, cp
ranges.append((start, MAXCP - 1, prev))

out = []
out.append("//! GENERATED from tcl 9.1's vendored utf8proc (utf8proc_data.c) —")
out.append("//! DO NOT EDIT BY HAND; regenerate with tools/gen-grapheme-tables.py.")
out.append("//! Per-codepoint UAX #29 grapheme-cluster boundclass (utf8proc_boundclass_t)")
out.append("//! and Indic_Conjunct_Break (GB9c), as consumed by tclGrapheme.c's")
out.append("//! segmentation. Ranges: (start, end, class = boundclass | icb << 5).")
out.append("")
out.append("/// UTF8PROC_BOUNDCLASS_* values (utf8proc.h).")
out.append("pub mod bc {")
names = sorted(bc_vals.items(), key=lambda kv: kv[1])
for name, v in names:
    rust = name.removeprefix("UTF8PROC_BOUNDCLASS_").lower()
    out.append(f"    pub const {rust.upper()}: u8 = {v};")
out.append("}")
out.append("")
out.append("/// UTF8PROC_INDIC_CONJUNCT_BREAK_* values (utf8proc.h).")
out.append("pub mod icb {")
for name, v in sorted(icb_vals.items(), key=lambda kv: kv[1]):
    rust = name.removeprefix("UTF8PROC_INDIC_CONJUNCT_BREAK_").lower()
    out.append(f"    pub const {rust.upper()}: u8 = {v};")
out.append("}")
out.append("")
out.append("/// (start, end, class) inclusive ranges — class = boundclass | icb << 5")
out.append("/// | is_mark(Mn/Mc/Me) << 7 (IsPossiblePrefix 的范畴位，tclGrapheme.c:183-188).")
out.append("pub static GCB_RANGES: &[(u32, u32, u8)] = &[")
for (a, b, c) in ranges:
    out.append(f"    ({a}, {b}, {c}),")
out.append("];")
out.append("")
out.append("/// Per-codepoint class lookup (binary search over GCB_RANGES).")
out.append("pub fn class_of(cp: u32) -> u8 {")
out.append("    let mut lo = 0usize;")
out.append("    let mut hi = GCB_RANGES.len();")
out.append("    while lo < hi {")
out.append("        let mid = (lo + hi) / 2;")
out.append("        let (s, e, c) = GCB_RANGES[mid];")
out.append("        if cp < s {")
out.append("            hi = mid;")
out.append("        } else if cp > e {")
out.append("            lo = mid + 1;")
out.append("        } else {")
out.append("            return c;")
out.append("        }")
out.append("    }")
out.append("    bc::OTHER")  # cp >= 0x110000 and unmapped
out.append("}")
out.append("")

import struct
dest = os.path.join(_ROOT, "crates/rtcl-unicode/data/gcb.bin")
os.makedirs(os.path.dirname(dest), exist_ok=True)
with open(dest, "wb") as fh:
    for start, end, cls in ranges:
        fh.write(struct.pack("<IIB", start, end, cls))
print(f"ranges={len(ranges)} props={len(props)} stage1={len(stage1)} stage2={len(stage2)} -> {dest}")
