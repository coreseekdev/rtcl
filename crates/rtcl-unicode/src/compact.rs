//! Zero-copy readers for build-time delta-varint Unicode tables (`.dv`).
//!
//! Layout (little-endian): `[count u32][nblocks u32]` then a block index
//! (range/key: `(first_key, offset)`; compose: `(first_a, first_b, offset)`)
//! then per-block varint records. Blocks contain at most 16 records; the
//! index makes binary search O(log blocks) and decoding touches only the
//! target block on the static table — no heap allocation or whole-table
//! decompression.

#[inline(always)]
fn u32_at(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

#[inline]
fn varint(b: &[u8], p: &mut usize) -> Option<u32> {
    let mut v = 0u32;
    let mut shift = 0u32;
    loop {
        let byte = *b.get(*p)?;
        *p += 1;
        v |= ((byte & 0x7f) as u32) << shift;
        if byte & 0x80 == 0 {
            return Some(v);
        }
        shift += 7;
        if shift >= 35 {
            return None;
        }
    }
}

#[inline]
fn range_block(table: &[u8], cp: u32) -> Option<(u32, usize, usize)> {
    let nb = u32_at(table, 4) as usize;
    if nb == 0 {
        return None;
    }
    let mut lo = 0usize;
    let mut hi = nb;
    while lo < hi {
        let mid = (lo + hi) / 2;
        let first = u32_at(table, 8 + mid * 8);
        if first <= cp {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    if lo == 0 {
        return None;
    }
    let bi = lo - 1;
    let e = 8 + bi * 8;
    let first = u32_at(table, e);
    let start = u32_at(table, e + 4) as usize;
    let end = if bi + 1 < nb {
        u32_at(table, 8 + (bi + 1) * 8 + 4) as usize
    } else {
        table.len()
    };
    Some((first, start, end))
}

/// Range lookup for the category boolean tables and `gcb` (class byte).
pub(crate) fn range_lookup(table: &[u8], cp: u32, has_class: bool) -> Option<u8> {
    let (first, mut p, end) = range_block(table, cp)?;
    let mut prev = first;
    while p < end {
        let delta = varint(table, &mut p)?;
        let len = varint(table, &mut p)?;
        let start = prev + delta;
        let value = if has_class {
            let v = *table.get(p)?;
            p += 1;
            v
        } else {
            0
        };
        if cp < start {
            return None;
        }
        if cp - start <= len {
            return Some(value);
        }
        prev = start;
    }
    None
}

pub(crate) fn range_class(table: &[u8], cp: u32) -> Option<u8> {
    range_lookup(table, cp, true)
}

fn key_block(table: &[u8], key: u32) -> Option<(u32, usize, usize)> {
    let nb = u32_at(table, 4) as usize;
    if nb == 0 {
        return None;
    }
    let mut lo = 0usize;
    let mut hi = nb;
    while lo < hi {
        let mid = (lo + hi) / 2;
        let first = u32_at(table, 8 + mid * 8);
        if first <= key {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    if lo == 0 {
        return None;
    }
    let bi = lo - 1;
    let e = 8 + bi * 8;
    let first = u32_at(table, e);
    let start = u32_at(table, e + 4) as usize;
    let end = if bi + 1 < nb {
        u32_at(table, 8 + (bi + 1) * 8 + 4) as usize
    } else {
        table.len()
    };
    Some((first, start, end))
}

/// `decomp_*_index.dv`: key → (data offset, byte length).
pub(crate) fn decomp_entry(table: &[u8], key: u32) -> Option<(u32, u32)> {
    let (first, mut p, end) = key_block(table, key)?;
    let mut prev = first;
    while p < end {
        let delta = varint(table, &mut p)?;
        let off = varint(table, &mut p)?;
        let len = varint(table, &mut p)?;
        let k = prev + delta;
        if k >= key {
            return (k == key).then_some((off, len));
        }
        prev = k;
    }
    None
}

/// `ccc.dv`: key → canonical combining class (0 when absent).
pub(crate) fn ccc_value(table: &[u8], key: u32) -> u8 {
    let Some((first, mut p, end)) = key_block(table, key) else {
        return 0;
    };
    let mut prev = first;
    while p < end {
        let Some(delta) = varint(table, &mut p) else {
            return 0;
        };
        let Some(&value) = table.get(p) else {
            return 0;
        };
        p += 1;
        let k = prev + delta;
        if k >= key {
            return if k == key { value } else { 0 };
        }
        prev = k;
    }
    0
}

/// `compose.dv`: lexicographic (a, b) → composed code point.
pub(crate) fn compose_value(table: &[u8], a: u32, b: u32) -> Option<u32> {
    let nb = u32_at(table, 4) as usize;
    if nb == 0 {
        return None;
    }
    let mut lo = 0usize;
    let mut hi = nb;
    while lo < hi {
        let mid = (lo + hi) / 2;
        let e = 8 + mid * 12;
        let key = (u32_at(table, e), u32_at(table, e + 4));
        if key <= (a, b) {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    if lo == 0 {
        return None;
    }
    let bi = lo - 1;
    let e = 8 + bi * 12;
    let mut prev_a = u32_at(table, e);
    let mut prev_b = u32_at(table, e + 4);
    let mut p = u32_at(table, e + 8) as usize;
    let end = if bi + 1 < nb {
        u32_at(table, 8 + (bi + 1) * 12 + 8) as usize
    } else {
        table.len()
    };
    while p < end {
        let da = varint(table, &mut p)?;
        let db = varint(table, &mut p)?;
        let composed = varint(table, &mut p)?;
        let ca = prev_a + da;
        let cb = if da == 0 { prev_b + db } else { db };
        if (ca, cb) >= (a, b) {
            return ((ca, cb) == (a, b)).then_some(composed);
        }
        prev_a = ca;
        prev_b = cb;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw_range_values(raw: &[u8], rec: usize, cp: u32) -> Option<u8> {
        let n = raw.len() / rec;
        let (mut lo, mut hi) = (0usize, n);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let start = u32_at(raw, mid * rec);
            let end = u32_at(raw, mid * rec + 4);
            if cp < start {
                hi = mid;
            } else if cp > end {
                lo = mid + 1;
            } else {
                return Some(if rec == 9 { raw[mid * rec + 8] } else { 0 });
            }
        }
        None
    }

    fn check_ranges(cnt: usize, raw: &[u8], enc: &[u8], has_class: bool) {
        let rec = if has_class { 9 } else { 8 };
        assert_eq!(raw.len() / rec, cnt);
        for i in 0..cnt {
            let start = u32_at(raw, i * rec);
            let end = u32_at(raw, i * rec + 4);
            for cp in [start, start + (end - start) / 2, end] {
                assert_eq!(
                    range_lookup(enc, cp, has_class),
                    raw_range_values(raw, rec, cp),
                    "cp={cp:#x} rec={i}"
                );
            }
            if start > 0 {
                assert_eq!(
                    range_lookup(enc, start - 1, has_class),
                    raw_range_values(raw, rec, start - 1)
                );
            }
            if end < 0x11_0000 {
                assert_eq!(
                    range_lookup(enc, end + 1, has_class),
                    raw_range_values(raw, rec, end + 1)
                );
            }
        }
    }

    #[test]
    fn compressed_tables_match_raw_binaries() {
        macro_rules! range_case {
            ($name:literal, $has_class:expr) => {{
                let raw = include_bytes!(concat!("../data/", $name, ".bin"));
                let enc = include_bytes!(concat!(env!("OUT_DIR"), "/", $name, ".dv"));
                check_ranges(
                    raw.len() / if $has_class { 9 } else { 8 },
                    raw,
                    enc,
                    $has_class,
                );
                assert!(enc.len() < raw.len(), $name);
            }};
        }
        range_case!("L", false);
        range_case!("LL", false);
        range_case!("LT", false);
        range_case!("ND", false);
        range_case!("N", false);
        range_case!("M", false);
        range_case!("P", false);
        range_case!("S", false);
        range_case!("CF", false);
        range_case!("PC", false);
        range_case!("Z", false);
        range_case!("LU", false);
        range_case!("DIGIT_CLASSIC", false);
        range_case!("gcb", true);

        macro_rules! decomp_case {
            ($stem:literal) => {{
                let raw = include_bytes!(concat!("../data/", $stem, ".bin"));
                let enc = include_bytes!(concat!(env!("OUT_DIR"), "/", $stem, ".dv"));
                assert!(enc.len() < raw.len());
                for i in 0..raw.len() / 12 {
                    let cp = u32_at(raw, i * 12);
                    let want = (u32_at(raw, i * 12 + 4), u32_at(raw, i * 12 + 8));
                    assert_eq!(decomp_entry(enc, cp), Some(want), "{} cp={cp:#x}", $stem);
                }
            }};
        }
        decomp_case!("decomp_nfd_index");
        decomp_case!("decomp_nfkd_index");

        let raw = include_bytes!("../data/compose.bin");
        let enc = include_bytes!(concat!(env!("OUT_DIR"), "/compose.dv"));
        assert!(enc.len() < raw.len());
        for i in 0..raw.len() / 12 {
            let a = u32_at(raw, i * 12);
            let b = u32_at(raw, i * 12 + 4);
            let c = u32_at(raw, i * 12 + 8);
            assert_eq!(compose_value(enc, a, b), Some(c), "compose {a:#x},{b:#x}");
        }
        assert_eq!(compose_value(enc, 0xFFFF_FFFE, 0xFFFF_FFFF), None);

        let raw = include_bytes!("../data/ccc.bin");
        let enc = include_bytes!(concat!(env!("OUT_DIR"), "/ccc.dv"));
        assert!(enc.len() < raw.len());
        for i in 0..raw.len() / 8 {
            let cp = u32_at(raw, i * 8);
            assert_eq!(ccc_value(enc, cp), raw[i * 8 + 4], "ccc cp={cp:#x}");
        }
    }
}
