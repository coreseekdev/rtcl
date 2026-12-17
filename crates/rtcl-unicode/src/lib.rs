//! Tcl's Unicode category predicates (decoded from tclUtf.c 8.6 / tclUniData.c).
//!
//! tclsh classifies characters through its own category table, which differs
//! from the property data in Rust's std:
//!
//!   - `string is digit` / `\\d` / `[[:digit:]]` accept any Nd, not just ASCII.
//!   - "control" is Cc *or* Cf: U+00AD, U+0605, U+180E, U+2066, U+FEFF, ...
//!     are control (CONTROL_BITS = (1<<CONTROL)|(1<<FORMAT)).
//!   - whitespace is ASCII space/\\t-\\r, the Z* separators, plus Tcl's explicit
//!     list 0x85 0x180E 0x200B 0x202F 0x2060 0xFEFF (Tcl_UniCharIsSpace).
//!   - "word" (\\w, \\y, WORD_BITS) is letters + Nd + connector punctuation.
//!   - graph is WORD_BITS | punct | marks | Nl/No | symbols (GRAPH_BITS), i.e.
//!     everything but Cc, Cf, Cs, Co, Z* and unassigned code points.
//!   - `string is print` is graph | Z*; the regexp class `[[:print:]]` is a
//!     wider variant that also admits Tcl's space list beyond Z* (0x85 0x180E
//!     0x200B 0x2060 0xFEFF).
//!   - case mapping knows three modes per char (GetCaseType): Lu has a
//!     lowercase, Ll an uppercase, Lt (title digraphs) has neither, and
//!     Georgian Mkhedruli U+10D0..U+10FF carry Tcl's special mode 0x7 whose
//!     only mapping is toupper -> Mtavruli.
//!
//! Category tables are sorted inclusive code-point ranges generated from
//! UnicodeData (Python unicodedata), stored as binary resources in
//! `../data/*.bin`, and searched by binary search.

pub mod grapheme;
pub mod grapheme_tables;
pub mod normalize;
pub mod normalize_tables;
// Generated range tables are stored as sorted little-endian (start, end)
// u32 pairs in `../data/*.bin` (8 bytes per range) and searched in place.
type Ranges = &'static [u8];

macro_rules! range_table {
    ($name:ident) => {
        static $name: Ranges = include_bytes!(concat!("../data/", stringify!($name), ".bin"));
    };
}
range_table!(L);
range_table!(LL);
range_table!(LT);
range_table!(ND);
range_table!(N);
range_table!(M);
range_table!(P);
range_table!(S);
range_table!(CF);
range_table!(PC);
range_table!(Z);
range_table!(LU);
range_table!(DIGIT_CLASSIC);

#[inline]
pub(crate) fn u32_at(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

/// Binary-search a sorted table of `(start, end)` u32 range records for a
/// record containing `cp`; returns the record's byte offset.
#[inline]
pub(crate) fn find_range_off(buf: &[u8], rec: usize, cp: u32) -> Option<usize> {
    let mut lo = 0usize;
    let mut hi = buf.len() / rec;
    while lo < hi {
        let mid = (lo + hi) / 2;
        let off = mid * rec;
        let start = u32_at(buf, off);
        let end = u32_at(buf, off + 4);
        if cp < start {
            hi = mid;
        } else if cp > end {
            lo = mid + 1;
        } else {
            return Some(off);
        }
    }
    None
}

/// Binary-search a sorted table of u32-keyed records (key at offset 0) for
/// an exact `target`; returns the record's byte offset.
#[inline]
pub(crate) fn find_key_off(buf: &[u8], rec: usize, target: u32) -> Option<usize> {
    let mut lo = 0usize;
    let mut hi = buf.len() / rec;
    while lo < hi {
        let mid = (lo + hi) / 2;
        let off = mid * rec;
        let key = u32_at(buf, off);
        if target < key {
            hi = mid;
        } else if target > key {
            lo = mid + 1;
        } else {
            return Some(off);
        }
    }
    None
}

fn in_ranges(table: Ranges, c: char) -> bool {
    find_range_off(table, 8, c as u32).is_some()
}

/// Tcl's explicit Tcl_UniCharIsSpace additions beyond Z*: shared by
/// `is_space` and the regexp `[[:print:]]` class.
fn is_tcl_space_extra(c: char) -> bool {
    matches!(
        c,
        '\u{85}' | '\u{180E}' | '\u{200B}' | '\u{202F}' | '\u{2060}' | '\u{FEFF}'
    )
}
/// Any letter (Lu Ll Lt Lm Lo): `string is alpha`, `[[:alpha:]]`.
pub fn is_alpha(c: char) -> bool {
    in_ranges(L, c)
}
/// An uppercase letter (Lu): Tcl's `string is upper`.  tclsh 8.6.17 的
/// 分类 = Unicode 通用类别 Lu 本身（不含 Rust `char::is_uppercase` 的
/// Other_Uppercase 扩集——Roman numerals Ⅷ U+2167、circled letters 等
/// Nl/So 成员 tclsh 全部为 0，probe4 钉形）。
pub fn is_lu(c: char) -> bool {
    in_ranges(LU, c)
}
/// A lowercase letter (Ll): Tcl's `string is lower`, `[[:lower:]]`.
pub fn is_ll(c: char) -> bool {
    in_ranges(LL, c)
}
/// A titlecase letter (Lt): the digraph/title forms U+01C5, U+01F2, ...; Tcl's
/// case modes give them neither an upper nor a lower delta of their own.
pub fn is_lt(c: char) -> bool {
    in_ranges(LT, c)
}
/// A decimal digit (Nd): `string is digit`, `\\d`, `[[:digit:]]`.
pub fn is_digit(c: char) -> bool {
    in_ranges(ND, c)
}
/// tclsh 8.6.17 `string is digit` 的实际集：**手工滞后的 Nd 旧表**
/// （Tcl 8.x 的 unidata 手写分段）——完整 Nd 减去 Unicode 10+ 新增段
/// （mathematical bold U+1D7CE、Adlam U+1E950 等全 0；probe6/
/// utf_char_classes 钉形：devanagari ९ = 1 而 𝟘 = 0）。regexp 的
/// \d/[[:digit:]] 是另一张表（完整 Nd，re:digit 行），勿混用。
pub fn is_digit_classic(c: char) -> bool {
    in_ranges(DIGIT_CLASSIC, c)
}
/// A letter or decimal digit: `string is alnum`, `[[:alnum:]]`.
pub fn is_alnum(c: char) -> bool {
    in_ranges(L, c) || in_ranges(ND, c)
}
/// A word character (letters + Nd + Pc): `\\w`, `[[:word:]]`, \\y word
/// boundaries (WORD_BITS).
pub fn is_word(c: char) -> bool {
    in_ranges(L, c) || in_ranges(ND, c) || in_ranges(PC, c)
}
/// Punctuation (Pc Pd Ps Pe Pi Pf Po): `string is punct`, `[[:punct:]]`.
pub fn is_punct(c: char) -> bool {
    in_ranges(P, c)
}
/// Tcl's whitespace: ASCII space/\\t-\\r, the Z* separators, plus the explicit
/// Tcl_UniCharIsSpace list. `string is space`, `\\s`, `[[:space:]]`.
pub fn is_space(c: char) -> bool {
    if c.is_ascii() {
        return matches!(c, ' ' | '\u{9}' | '\u{A}' | '\u{B}' | '\u{C}' | '\u{D}');
    }
    in_ranges(Z, c) || is_tcl_space_extra(c)
}
/// A control or format character (Cc | Cf): `string is control`, `[[:cntrl:]]`.
pub fn is_control(c: char) -> bool {
    matches!(c, '\u{0}'..='\u{1F}' | '\u{7F}'..='\u{9F}') || in_ranges(CF, c)
}
/// A visible character (GRAPH_BITS): `string is graph`, `[[:graph:]]`.
/// Everything but Cc, Cf, Cs, Co, separators and unassigned code points.
pub fn is_graph(c: char) -> bool {
    in_ranges(L, c) || in_ranges(M, c) || in_ranges(N, c) || in_ranges(P, c) || in_ranges(S, c)
}
/// Printable per `string is print`: graph plus the Z* separators.
pub fn is_print(c: char) -> bool {
    is_graph(c) || in_ranges(Z, c)
}
/// Printable per the regexp class `[[:print:]]`: graph, Z*, and Tcl's extra
/// space-list characters (U+0085 U+180E U+200B U+2060 U+FEFF count here even
/// though they are Cf; ASCII tabs do not).
pub fn is_print_re(c: char) -> bool {
    is_graph(c) || in_ranges(Z, c) || is_tcl_space_extra(c)
}
/// A space or tab: `[[:blank:]]` (ASCII only, per tclsh).
pub fn is_blank(c: char) -> bool {
    c == ' ' || c == '\t'
}
/// An ASCII hexadecimal digit: `string is xdigit`, `[[:xdigit:]]`.
pub fn is_xdigit(c: char) -> bool {
    c.is_ascii_hexdigit()
}

// ── 孤立代理码点的内部表示桥（tcl 9.1 码点序列模型）────────────────────

/// 内部表示桥基址：孤立代理 U+D800..U+DFFF 平移到补充 PUA U+F0000..U+F07FF。
/// (BMP PUA U+E000..U+E7FF would collide with real PUA characters, which Tcl
/// 9.1 keeps distinct from lone surrogates.)
const SURROGATE_BRIDGE_BASE: u32 = 0xF0000 - 0xD800;

/// `\u`/`\U` 转义产出的码点 → 内部字符。
///
/// Tcl 9.1 概念字符串是**码点序列**（tclStringObj.c 头注），孤立代理
/// U+D800..U+DFFF 各自为独立字符——不合并成对（oracle 钉形：
/// `string length "\uD83D\uDE02"` = 2）、不折叠 U+FFFD（`string trim`
/// 孤立代理 trimset 不匹配代理对字面量，string-21.23/24/25；`format %c
/// 0xD93D` eq `"\uD93D"`）。Rust `String` 装不下代理码点，故平移
/// +0x800 落入 BMP PUA（双射、保序——与 oracle 纯串 WTF-8 字节比较序
/// 一致：D800<FFFD、D800<U+10000、D800>D7FF；PUA 无大小写/类别数据，
/// case 族与 charclass 全类同判），输出/编码/scan 边界用
/// [`surrogate_from_internal`] 映回原码点。
#[inline]
pub fn surrogate_to_internal(cp: u32) -> char {
    if (0xD800..0xE000).contains(&cp) {
        char::from_u32(cp + SURROGATE_BRIDGE_BASE).unwrap_or('\u{FFFD}')
    } else if (0xF0000..0xF0800).contains(&cp) {
        // Rust `char` cannot hold lone surrogates; the bridge occupies
        // 0xF0000..0xF07FF.  Real supplementary-PUA code points in that
        // range are aliased to the inert BMP-PUA block 0xE000..0xE7FF so
        // a genuine U+F0000 is not mistaken for a lone surrogate by the
        // normalization/scan/encoding boundaries.
        char::from_u32(cp - 0xF0000 + 0xE000).unwrap_or('\u{FFFD}')
    } else {
        char::from_u32(cp).unwrap_or('\u{FFFD}')
    }
}

/// 内部字符 → 原码点：桥区字符映回孤立代理码点，其余原样。
///
/// 输出/编码/scan 边界（encoding convertto 的非法序列报错、binary
/// encode hex 的 Latin-1 界检查、scan %c 码点回读）用；返回 `None`
/// 表示非桥区字符。
#[inline]
pub fn surrogate_from_internal(c: char) -> Option<u32> {
    let cp = c as u32;
    if (0xF0000..0xF0800).contains(&cp) {
        Some(cp - SURROGATE_BRIDGE_BASE)
    } else {
        None
    }
}

/// Internal char → external Tcl code point: lone-surrogate bridge maps
/// back to U+D800..U+DFFF, the shifted real-PUA alias block
/// 0x10F000..0x10F7FF maps back to U+F0000..U+F07FF, everything else is
/// itself.  Use this at encoding/scan/output boundaries; use
/// [`surrogate_from_internal`] when asking "is this a lone surrogate?".
#[inline]
pub fn internal_to_external_cp(c: char) -> u32 {
    let cp = c as u32;
    if (0xF0000..0xF0800).contains(&cp) {
        cp - SURROGATE_BRIDGE_BASE
    } else if (0xE000..0xE800).contains(&cp) {
        cp - 0xE000 + 0xF0000
    } else {
        cp
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn ch(cp: u32) -> char {
        char::from_u32(cp).unwrap()
    }

    #[test]
    fn category_pins() {
        assert!(
            is_digit(ch(0x1040)) && is_digit(ch(0xABF0)) && !is_digit(ch(0x2160)) && is_digit('0')
        );
        assert!(is_alpha(ch(0x037F)) && is_alpha(ch(0x052F)) && is_alnum(ch(0x1040)));
        assert!(is_ll('a') && is_ll(ch(0x10D0)) && !is_ll(ch(0x1C90)));
        assert!(is_lt(ch(0x01C5)) && is_lt(ch(0x01F2)) && !is_lt(ch(0x01C4)));
    }

    #[test]
    fn property_pins() {
        for cp in [
            0x00AD, 0x0605, 0x061C, 0x180E, 0x2066, 0xFEFF, 0x200B, 0x2060, 0x85,
        ] {
            assert!(is_control(ch(cp)), "U+{cp:04X} should be control");
        }
        assert!(!is_control(' '));
        for cp in [
            0x1680, 0x180E, 0x202F, 0x200B, 0x2060, 0xFEFF, 0x85, 0x2028, 0xA0,
        ] {
            assert!(is_space(ch(cp)), "U+{cp:04X} should be space");
        }
        assert!(is_space('\t') && !is_graph('\t'));
        assert!(is_graph(ch(0xFBC1)) && is_graph(ch(0x0300)));
        assert!(!is_graph(ch(0x00AD)) && !is_print(ch(0x00AD)));
        assert!(!is_print(ch(0x0085)) && is_print_re(ch(0x0085)));
        assert!(is_print_re(ch(0x180E)) && !is_print_re('\t'));
        assert!(is_punct(ch(0x203F)) && is_punct(ch(0xFF3F)));
        assert!(is_word(ch(0x2054)) && is_word('_') && !is_word(ch(0x0300)));
        assert!(is_blank(' ') && is_blank('\t') && !is_blank('\n'));
    }

    #[test]
    fn surrogate_bridge() {
        for cp in [0xD800u32, 0xD93D, 0xDBFF, 0xDC00, 0xDE02, 0xDFFF] {
            let icp = surrogate_to_internal(cp) as u32;
            let c = char::from_u32(icp).unwrap();
            assert_eq!(
                (icp, surrogate_from_internal(c), icp & 0xFF),
                (cp + 0xF0000 - 0xD800, Some(cp), cp & 0xFF)
            );
        }
        assert_eq!(surrogate_to_internal(0x203F) as u32, 0x203F);
        assert_eq!(surrogate_to_internal(0x1F602) as u32, 0x1F602);
        assert_eq!(surrogate_from_internal('\u{FFFD}'), None);
        assert_eq!(surrogate_from_internal('\u{F0800}'), None);
        for (cp, want) in [(0xF0000, 0xE000)] {
            let real = surrogate_to_internal(cp);
            assert_eq!(
                (
                    real as u32,
                    internal_to_external_cp(real),
                    surrogate_from_internal(real)
                ),
                (want, cp, None)
            );
        }
        assert_eq!(surrogate_from_internal('\u{D7FF}'), None);
    }
}
