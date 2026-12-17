//! Unicode 18.0.0 normalization tables as binary data resources.
//!
//! Generated from UnicodeData.txt + CompositionExclusions.txt; Hangul
//! syllables are handled algorithmically and are not in these tables.
//! Records are sorted little-endian integers stored under `../data/`:
//! decomp indexes are `(cp, offset, len)` u32 triples over UTF-8 blobs,
//! `compose.bin` is `(a, b, composed)` u32 triples, and `ccc.bin` stores
//! `(cp, ccc)` in 8-byte slots. Queries binary-search in place.

static DECOMP_NFD_INDEX: &[u8] = include_bytes!("../data/decomp_nfd_index.bin");
static DECOMP_NFD_DATA: &[u8] = include_bytes!("../data/decomp_nfd_data.bin");
static DECOMP_NFKD_INDEX: &[u8] = include_bytes!("../data/decomp_nfkd_index.bin");
static DECOMP_NFKD_DATA: &[u8] = include_bytes!("../data/decomp_nfkd_data.bin");
static COMPOSE: &[u8] = include_bytes!("../data/compose.bin");
static CCC: &[u8] = include_bytes!("../data/ccc.bin");

use crate::{find_key_off, u32_at};

fn lookup_decomp(index: &'static [u8], data: &'static [u8], cp: u32) -> Option<&'static str> {
    let off = find_key_off(index, 12, cp)?;
    let data_off = u32_at(index, off + 4) as usize;
    let len = u32_at(index, off + 8) as usize;
    core::str::from_utf8(&data[data_off..data_off + len]).ok()
}

pub fn decompose_nfd(cp: u32) -> Option<&'static str> {
    lookup_decomp(DECOMP_NFD_INDEX, DECOMP_NFD_DATA, cp)
}

pub fn decompose_nfkd(cp: u32) -> Option<&'static str> {
    lookup_decomp(DECOMP_NFKD_INDEX, DECOMP_NFKD_DATA, cp)
}

pub fn compose(a: u32, b: u32) -> Option<u32> {
    let mut lo = 0usize;
    let mut hi = COMPOSE.len() / 12;
    while lo < hi {
        let mid = (lo + hi) / 2;
        let off = mid * 12;
        let ka = u32_at(COMPOSE, off);
        let kb = u32_at(COMPOSE, off + 4);
        if (a, b) < (ka, kb) {
            hi = mid;
        } else if (a, b) > (ka, kb) {
            lo = mid + 1;
        } else {
            return Some(u32_at(COMPOSE, off + 8));
        }
    }
    None
}

pub fn ccc(cp: u32) -> u8 {
    find_key_off(CCC, 8, cp)
        .map(|off| CCC[off + 4])
        .unwrap_or(0)
}
