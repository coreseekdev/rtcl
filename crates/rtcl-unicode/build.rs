//! Build-time delta-varint compression of the generated Unicode tables.
//!
//! The checked-in `data/*.bin` files stay in the simple fixed-width sorted
//! form (usable as a reference by tests/generators); the binary embeds the
//! compact `.dv` forms generated here:
//!   range/gcb tables: block index `(first_start, offset)` + per-block
//!     delta-varint starts, varint lengths (and one class byte for gcb);
//!   key tables (ccc/decomp index/compose): block index + delta-varint keys
//!     and varint payloads.
//! Blocks of 16 records keep random-access binary search O(log blocks)
//! without decompressing or copying the whole table into the heap.

use std::env;
use std::fs;
use std::path::PathBuf;

const BLOCK: usize = 16;

const RANGE_TABLES: &[(&str, bool)] = &[
    ("L", false),
    ("LL", false),
    ("LT", false),
    ("ND", false),
    ("N", false),
    ("M", false),
    ("P", false),
    ("S", false),
    ("CF", false),
    ("PC", false),
    ("Z", false),
    ("LU", false),
    ("DIGIT_CLASSIC", false),
    ("gcb", true),
];

fn le32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn put_varint(out: &mut Vec<u8>, mut v: u32) {
    loop {
        let mut byte = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if v == 0 {
            break;
        }
    }
}

fn encode_ranges(raw: &[u8], has_class: bool) -> Vec<u8> {
    let rec = if has_class { 9 } else { 8 };
    assert_eq!(raw.len() % rec, 0, "range table record size");
    let n = raw.len() / rec;
    let nb = (n + BLOCK - 1) / BLOCK;
    let header = 8 + nb * 8;
    let mut out = vec![0u8; header];
    out[0..4].copy_from_slice(&(n as u32).to_le_bytes());
    out[4..8].copy_from_slice(&(nb as u32).to_le_bytes());
    for b in 0..nb {
        let i0 = b * BLOCK;
        let i1 = (i0 + BLOCK).min(n);
        let first_start = le32(raw, i0 * rec);
        let off_pos = 8 + b * 8;
        out[off_pos..off_pos + 4].copy_from_slice(&first_start.to_le_bytes());
        let block_off = out.len() as u32;
        out[off_pos + 4..off_pos + 8].copy_from_slice(&block_off.to_le_bytes());
        let mut prev = first_start;
        for i in i0..i1 {
            let start = le32(raw, i * rec);
            let end = le32(raw, i * rec + 4);
            assert!(end >= start, "unsorted/invalid range record");
            let delta = if i == i0 {
                0
            } else {
                assert!(start >= prev, "range table starts not sorted");
                start - prev
            };
            put_varint(&mut out, delta);
            put_varint(&mut out, end - start);
            if has_class {
                out.push(raw[i * rec + 8]);
            }
            prev = start;
        }
    }
    out
}

/// key-only table: records are (key u32, pad u32, value byte at +4) — ccc.bin.
fn encode_ccc(raw: &[u8]) -> Vec<u8> {
    assert_eq!(raw.len() % 8, 0, "ccc record size");
    let n = raw.len() / 8;
    let nb = (n + BLOCK - 1) / BLOCK;
    let mut out = vec![0u8; 8 + nb * 8];
    out[0..4].copy_from_slice(&(n as u32).to_le_bytes());
    out[4..8].copy_from_slice(&(nb as u32).to_le_bytes());
    for b in 0..nb {
        let i0 = b * BLOCK;
        let i1 = (i0 + BLOCK).min(n);
        let first = le32(raw, i0 * 8);
        let off_pos = 8 + b * 8;
        out[off_pos..off_pos + 4].copy_from_slice(&first.to_le_bytes());
        let block_off = out.len() as u32;
        out[off_pos + 4..off_pos + 8].copy_from_slice(&block_off.to_le_bytes());
        let mut prev = first;
        for i in i0..i1 {
            let key = le32(raw, i * 8);
            let delta = if i == i0 {
                0
            } else {
                assert!(key > prev, "ccc keys not strictly sorted");
                key - prev
            };
            put_varint(&mut out, delta);
            out.push(raw[i * 8 + 4]);
            prev = key;
        }
    }
    out
}

/// decomp index records: (cp, data_off, len) u32 triples.
fn encode_decomp_index(raw: &[u8]) -> Vec<u8> {
    assert_eq!(raw.len() % 12, 0, "decomp index record size");
    let n = raw.len() / 12;
    let nb = (n + BLOCK - 1) / BLOCK;
    let mut out = vec![0u8; 8 + nb * 8];
    out[0..4].copy_from_slice(&(n as u32).to_le_bytes());
    out[4..8].copy_from_slice(&(nb as u32).to_le_bytes());
    for b in 0..nb {
        let i0 = b * BLOCK;
        let i1 = (i0 + BLOCK).min(n);
        let first = le32(raw, i0 * 12);
        let off_pos = 8 + b * 8;
        out[off_pos..off_pos + 4].copy_from_slice(&first.to_le_bytes());
        let block_off = out.len() as u32;
        out[off_pos + 4..off_pos + 8].copy_from_slice(&block_off.to_le_bytes());
        let mut prev = first;
        for i in i0..i1 {
            let key = le32(raw, i * 12);
            let data_off = le32(raw, i * 12 + 4);
            let len = le32(raw, i * 12 + 8);
            let delta = if i == i0 {
                0
            } else {
                assert!(key > prev, "decomp index keys not strictly sorted");
                key - prev
            };
            put_varint(&mut out, delta);
            put_varint(&mut out, data_off);
            put_varint(&mut out, len);
            prev = key;
        }
    }
    out
}

/// compose records: (a, b, composed) u32 triples, lexicographically sorted.
fn encode_compose(raw: &[u8]) -> Vec<u8> {
    assert_eq!(raw.len() % 12, 0, "compose record size");
    let n = raw.len() / 12;
    let nb = (n + BLOCK - 1) / BLOCK;
    let mut out = vec![0u8; 8 + nb * 12];
    out[0..4].copy_from_slice(&(n as u32).to_le_bytes());
    out[4..8].copy_from_slice(&(nb as u32).to_le_bytes());
    for b in 0..nb {
        let i0 = b * BLOCK;
        let i1 = (i0 + BLOCK).min(n);
        let first_a = le32(raw, i0 * 12);
        let first_b = le32(raw, i0 * 12 + 4);
        let off_pos = 8 + b * 12;
        out[off_pos..off_pos + 4].copy_from_slice(&first_a.to_le_bytes());
        out[off_pos + 4..off_pos + 8].copy_from_slice(&first_b.to_le_bytes());
        let block_off = out.len() as u32;
        out[off_pos + 8..off_pos + 12].copy_from_slice(&block_off.to_le_bytes());
        let mut prev_a = first_a;
        let mut prev_b = first_b;
        for i in i0..i1 {
            let a = le32(raw, i * 12);
            let b = le32(raw, i * 12 + 4);
            let composed = le32(raw, i * 12 + 8);
            assert!((a, b) >= (prev_a, prev_b), "compose pairs not sorted");
            let da = if i == i0 {
                0
            } else {
                assert!(a >= prev_a, "compose a not sorted");
                a - prev_a
            };
            let db = if da == 0 { b - prev_b } else { b };
            put_varint(&mut out, da);
            put_varint(&mut out, db);
            put_varint(&mut out, composed);
            prev_a = a;
            prev_b = b;
        }
    }
    out
}

fn convert(stem: &str, data: &PathBuf, out: &PathBuf) -> Vec<u8> {
    let src = data.join(format!("{stem}.bin"));
    let raw = fs::read(&src).unwrap_or_else(|e| panic!("read {}: {e}", src.display()));
    let enc = if stem == "ccc" {
        encode_ccc(&raw)
    } else if stem == "decomp_nfd_index" || stem == "decomp_nfkd_index" {
        encode_decomp_index(&raw)
    } else if stem == "compose" {
        encode_compose(&raw)
    } else {
        let has_class = RANGE_TABLES.iter().any(|(n, c)| *n == stem && *c);
        encode_ranges(&raw, has_class)
    };
    assert!(
        enc.len() < raw.len(),
        "{stem}: compressed {} >= raw {}",
        enc.len(),
        raw.len()
    );
    let dst = out.join(format!("{stem}.dv"));
    fs::write(&dst, &enc).unwrap_or_else(|e| panic!("write {}: {e}", dst.display()));
    println!("cargo:rerun-if-changed={}", src.display());
    enc
}

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let data = manifest.join("data");
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    convert("ccc", &data, &out);
    convert("decomp_nfd_index", &data, &out);
    convert("decomp_nfkd_index", &data, &out);
    convert("compose", &data, &out);
    for (name, _) in RANGE_TABLES {
        convert(name, &data, &out);
    }
    println!("cargo:rerun-if-changed=build.rs");
}
