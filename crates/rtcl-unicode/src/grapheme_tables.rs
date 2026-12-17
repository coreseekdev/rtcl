//! GENERATED from tcl 9.1's vendored utf8proc (utf8proc_data.c).
//! DO NOT EDIT BY HAND; regenerate with tools/gen-grapheme-tables.py.
//! Per-codepoint UAX #29 grapheme-cluster boundclass (utf8proc_boundclass_t)
//! and Indic_Conjunct_Break (GB9c), as consumed by tclGrapheme.c's
//! segmentation. `../data/gcb.bin` holds sorted 9-byte little-endian
//! records (start u32, end u32, class u8), where class = boundclass |
//! icb << 5 | is_mark << 7.

/// UTF8PROC_BOUNDCLASS_* values (utf8proc.h).
pub mod bc {
    pub const START: u8 = 0;
    pub const OTHER: u8 = 1;
    pub const CR: u8 = 2;
    pub const LF: u8 = 3;
    pub const CONTROL: u8 = 4;
    pub const EXTEND: u8 = 5;
    pub const L: u8 = 6;
    pub const V: u8 = 7;
    pub const T: u8 = 8;
    pub const LV: u8 = 9;
    pub const LVT: u8 = 10;
    pub const REGIONAL_INDICATOR: u8 = 11;
    pub const SPACINGMARK: u8 = 12;
    pub const PREPEND: u8 = 13;
    pub const ZWJ: u8 = 14;
    pub const E_BASE: u8 = 15;
    pub const E_MODIFIER: u8 = 16;
    pub const GLUE_AFTER_ZWJ: u8 = 17;
    pub const E_BASE_GAZ: u8 = 18;
    pub const EXTENDED_PICTOGRAPHIC: u8 = 19;
    pub const E_ZWG: u8 = 20;
}

/// UTF8PROC_INDIC_CONJUNCT_BREAK_* values (utf8proc.h).
pub mod icb {
    pub const NONE: u8 = 0;
    pub const LINKER: u8 = 1;
    pub const CONSONANT: u8 = 2;
    pub const EXTEND: u8 = 3;
}

/// Per-codepoint class lookup (binary search over `../data/gcb.bin`).
pub fn class_of(cp: u32) -> u8 {
    static DATA: &[u8] = include_bytes!("../data/gcb.bin");
    crate::find_range_off(DATA, 9, cp)
        .map(|off| DATA[off + 8])
        .unwrap_or(bc::OTHER)
}
