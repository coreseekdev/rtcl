//! Unicode 18.0.0 normalization tables as binary data resources.
//!
//! Generated from UnicodeData.txt + CompositionExclusions.txt; Hangul
//! syllables are handled algorithmically and are not in these tables.
//! Records are sorted little-endian integers stored under `../data/`:
//! decomp indexes are `(cp, offset, len)` u32 triples over UTF-8 blobs,
//! `compose.bin` is `(a, b, composed)` u32 triples, and `ccc.bin` stores
//! `(cp, ccc)` in 8-byte slots. Queries binary-search in place.

static DECOMP_NFD_INDEX: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/decomp_nfd_index.dv"));
static DECOMP_NFD_DATA: &[u8] = include_bytes!("../data/decomp_nfd_data.bin");
static DECOMP_NFKD_INDEX: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/decomp_nfkd_index.dv"));
static DECOMP_NFKD_DATA: &[u8] = include_bytes!("../data/decomp_nfkd_data.bin");
static COMPOSE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/compose.dv"));
static CCC: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ccc.dv"));

fn lookup_decomp(index: &'static [u8], data: &'static [u8], cp: u32) -> Option<&'static str> {
    let (data_off, len) = crate::compact::decomp_entry(index, cp)?;
    core::str::from_utf8(&data[data_off as usize..(data_off + len) as usize]).ok()
}

pub fn decompose_nfd(cp: u32) -> Option<&'static str> {
    lookup_decomp(DECOMP_NFD_INDEX, DECOMP_NFD_DATA, cp)
}

pub fn decompose_nfkd(cp: u32) -> Option<&'static str> {
    lookup_decomp(DECOMP_NFKD_INDEX, DECOMP_NFKD_DATA, cp)
}

pub fn compose(a: u32, b: u32) -> Option<u32> {
    crate::compact::compose_value(COMPOSE, a, b)
}

pub fn ccc(cp: u32) -> u8 {
    crate::compact::ccc_value(CCC, cp)
}
