//! 编码转换（D-29 宽表）：tclsh 9.1 的 95 个编码名。
//!
//! Tcl 语义（2026-11-06 实测钉形 + 2026-12-01 9.1 再钉）：
//! * 名字**区分大小写**、只收表内名（`UTF-8` 报 unknown encoding "UTF-8"）；
//!   9.1 起 `identity` 已从命令面删除（`encoding convertfrom identity`
//!   报 unknown encoding "identity"；内部字节直映路径保留给通道层）；
//! * `utf-8` 解码是 Tcl 的 modified-UTF-8：无效字节/截断尾按**字节值**
//!   出字符（`\xff` → U+00FF），编码为正常 UTF-8；
//! * 通道层（decode/encode/encode_cont）：`ascii`/`iso8859-1` 解码逐
//!   字节直映、编码越域字符 → `?`（宽松替换面）；
//! * 命令层（decode_checked/encode_checked）：9.1 起 convertfrom/
//!   convertto 为**严格面**——非法字节序列/不可编码字符按 oracle 报
//!   `unexpected byte sequence starting at index N: '\xHH'` /
//!   `unexpected character at index N: 'U+HHHHHH'`（errorCode
//!   `TCL ENCODING ILLEGALSEQUENCE N`）；宽表/iconv 编码暂持替换面
//!   （残差，见 specs/DIVERGENCES.md encoding 节）；
//! * `binary` 仅通道名（不在 names 表）：解码逐字节、编码取**低字节**；
//! * 16/32 位族（9.1 新面，builtin 直实现，wasm/native 同形）：
//!   `unicode` = utf-16le（代理对、无 BOM）；`utf-16`/`utf-16le` 同
//!   unicode；`utf-16be` 大端；`ucs-2`（大端）/`ucs-2le`/`ucs-2be` 仅
//!   BMP（>U+FFFF 编码报错）；`utf-32`/`utf-32le`/`utf-32be` 四字节
//!   单元（>U+10FFFF/代理码点解码报错）；`cesu-8` 为代理对形 UTF-8
//!   （😀 → eda0bd edb880；4 字节序列拒收）；
//! * 其余（iconv 覆盖的多数编码）：解码经 libc iconv；无效字节按字节值
//!   出字符继续；编码失败字符 → `?` 继续。
//!
//! iconv 后端是**可选的原生能力**（feature `iconv`，默认开；见
//! Cargo.toml）：仅在 unix + feature 同时成立时编译。wasm/无 libc 目标
//! 或关闭 feature 时，非内建编码退化为字节直映（decode）/UTF-8 直传
//! （encode），名字表与命令面保持完整。
use crate::interp::error_code as ec;

/// tclsh 9.1 `encoding names` 的精确顺序（95 项；2026-12-04 本仓
/// oracle 构建（.refer/tcl910，非 zipfs 内嵌版）逐字实测重排——表序
/// 随 oracle 构建的注册序而定）。
pub const NAMES: [&str; 95] = [
    "cp860",
    "cp861",
    "cp862",
    "cp863",
    "cp864",
    "tis-620",
    "cp865",
    "cp866",
    "gb12345",
    "gb2312-raw",
    "utf-32be",
    "cp949",
    "cp950",
    "cp869",
    "dingbats",
    "ksc5601",
    "macCentEuro",
    "cp874",
    "cp165",
    "macUkraine",
    "gb2312",
    "jis0201",
    "euc-cn",
    "utf-16",
    "euc-jp",
    "iso8859-10",
    "macThai",
    "iso8859-11",
    "iso2022-jp",
    "jis0208",
    "iso2022",
    "macIceland",
    "iso8859-13",
    "utf-16be",
    "jis0212",
    "iso8859-14",
    "cp737",
    "iso8859-15",
    "iso8859-16",
    "euc-kr",
    "big5",
    "macRomania",
    "utf-32",
    "ucs-2be",
    "utf-32le",
    "gb1988",
    "macTurkish",
    "iso2022-kr",
    "macGreek",
    "cp437",
    "ascii",
    "ucs-2",
    "cesu-8",
    "macRoman",
    "iso8859-1",
    "iso8859-2",
    "iso8859-3",
    "koi8-r",
    "ebcdic",
    "macCroatian",
    "iso8859-4",
    "iso8859-5",
    "cp1250",
    "macCyrillic",
    "utf-16le",
    "cp1251",
    "iso8859-6",
    "koi8-t",
    "macDingbats",
    "koi8-u",
    "iso8859-7",
    "cp1252",
    "cp1253",
    "iso8859-8",
    "koi8-ru",
    "cp1254",
    "iso8859-9",
    "cp1255",
    "cp850",
    "cp932",
    "cp1256",
    "cp1257",
    "cp852",
    "macJapan",
    "ucs-2le",
    "cp1258",
    "cns11643",
    "shiftjis",
    "utf-8",
    "cp855",
    "cp936",
    "cp775",
    "symbol",
    "unicode",
    "cp857",
];

/// `encoding` 命令可用的名字（精确、区分大小写）。
pub fn known(name: &str) -> bool {
    NAMES.contains(&name)
}

/// 通道 `-encoding` 可用的名字（额外接受 `binary`）。
pub fn known_for_channel(name: &str) -> bool {
    name == "binary" || known(name)
}

// ── 启动期系统编码推导（9.1 对齐：native 随 OS locale；wasm 恒 utf-8）──
//
// oracle 实测矩阵（2026-12-01，glibc，tclsh9.1 `encoding system`）：
//   LC_ALL/LC_CTYPE/LANG 全未设        → iso8859-1
//   LC_ALL=C / LANG=C / LANG=POSIX     → iso8859-1（codeset
//                                        ANSI_X3.4-1968 的 tcl 特映射）
//   LC_ALL=C.utf8 / en_US.utf8         → utf-8
//   LC_ALL=xx_XX.bogus（setlocale 失败）→ utf-8 兜底
//   LC_ALL=（空值）                    → 视同未设，走 LC_CTYPE/LANG
//   优先级 LC_ALL > LC_CTYPE > LANG（LC_ALL=en_US.utf8 LC_CTYPE=C → utf-8）
//   派生面：`encoding system {}` 重置即回此值；启动通道（stdin/stdout/
//   stderr）与后续新通道的缺省编码同取此值。
//
// rtcl 以同优先级解析 env（**不调 setlocale**——零进程副作用），字符集
// 段能映射进 NAMES 的（iso8859-1/koi8-r/cp1252/euc-jp/big5…）用该名，
// 否则一律回落 utf-8（与 oracle 对未知 locale 的兜底一致）。
// **wasm 恒 utf-8**（硬性要求——wasm32 无 locale 语义）。
#[cfg(any(target_family = "wasm", not(feature = "std")))]
pub fn initial_system_encoding() -> String {
    "utf-8".to_string()
}

#[cfg(all(not(target_family = "wasm"), feature = "std"))]
pub fn initial_system_encoding() -> String {
    let name = ["LC_ALL", "LC_CTYPE", "LANG"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()));
    match name {
        Some(name) => locale_to_encoding(&name),
        // 全未设：C locale → ANSI_X3.4-1968 → iso8859-1（oracle 实测）。
        None => "iso8859-1".to_string(),
    }
}

/// locale 名 → 编码名（native 推导用）。
#[cfg(all(not(target_family = "wasm"), feature = "std"))]
fn locale_to_encoding(name: &str) -> String {
    let base = name.split('@').next().unwrap_or(name);
    let (lang, charset) = match base.split_once('.') {
        Some((l, c)) => (l, c),
        None => (base, ""),
    };
    // 字符集段归一：去 -/_、小写（UTF-8 → utf8；ISO8859-15 → iso885915）。
    let cs: String = charset
        .chars()
        .filter(|&c| c != '-' && c != '_')
        .map(|c| c.to_ascii_lowercase())
        .collect();
    match cs.as_str() {
        "utf8" => return "utf-8".to_string(),
        "" => {}
        _ => {
            // 直接命中表名（big5/cp1252/gb2312/koi8-r…glibc codeset 同形）。
            if known(&cs) {
                return cs;
            }
            // glibc 连写形 → rtcl 名（ISO8859-15 → iso8859-15；KOI8R →
            // koi8-r；EUCJP → euc-jp；TIS620 → tis-620）。
            let cand = if let Some(rest) = cs.strip_prefix("iso8859") {
                format!("iso8859-{}", rest)
            } else if let Some(rest) = cs.strip_prefix("koi8") {
                format!("koi8-{}", rest)
            } else if let Some(rest) = cs.strip_prefix("euc") {
                format!("euc-{}", rest)
            } else if cs == "tis620" {
                "tis-620".to_string()
            } else if cs == "latin1" {
                "iso8859-1".to_string()
            } else {
                String::new()
            };
            if known(&cand) {
                return cand;
            }
            // 表外字符集：utf-8 兜底（oracle 对不可用 codeset 同形）。
            return "utf-8".to_string();
        }
    }
    // 无字符集段：C/POSIX → iso8859-1；其余（setlocale 会失败的写法）
    // → utf-8 兜底（oracle LANG=xx_XX.bogus 实测 utf-8）。
    let lang = lang.to_ascii_lowercase();
    if lang == "c" || lang == "posix" {
        "iso8859-1".to_string()
    } else if lang == "japanese" || lang == "ja" || lang.starts_with("ja_") {
        "euc-jp".to_string()
    } else {
        "utf-8".to_string()
    }
}

// ── 16/32 位族 + cesu-8：builtin 直实现（wasm/native 同形）───────────
//
// 9.1 命令面为严格面（oracle 2026-12-01 逐字钉形）：
//   解码非法 → `unexpected byte sequence starting at index N: '\xHH'`
//   编码越域 → `unexpected character at index N: 'U+HHHHHH'`
//   errorCode 均 `TCL ENCODING ILLEGALSEQUENCE N`
// 通道层走宽松替换面（U+FFFD），字节序按单元左对齐消费。

/// 转换错误（命令面 checked 变体用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConvError {
    /// 解码面：index 处字节序列非法（byte = 该处首字节）。
    Byte { index: usize, byte: u8 },
    /// 编码面：index 处字符不可编码（ch = 码点）。
    Char { index: usize, ch: u32 },
}

impl ConvError {
    /// 失败位（decode = 字节位；encode = 字符位）。
    pub fn index(&self) -> usize {
        match self {
            ConvError::Byte { index, .. } => *index,
            ConvError::Char { index, .. } => *index,
        }
    }

    /// oracle 同形错误消息。
    pub fn message(&self) -> String {
        match self {
            ConvError::Byte { index, byte } => format!(
                "unexpected byte sequence starting at index {}: '\\x{:02X}'",
                index, byte
            ),
            ConvError::Char { index, ch } => {
                format!("unexpected character at index {}: 'U+{:06X}'", index, ch)
            }
        }
    }

    /// oracle 同形 errorCode 列表字符串。
    pub fn error_code(&self) -> String {
        let index = match self {
            ConvError::Byte { index, .. } | ConvError::Char { index, .. } => *index,
        };
        ec::encoding_illlegalsequence(index)
    }
}

/// 16 位单元读取（字节序按 be）。
fn unit16(bytes: &[u8], i: usize, be: bool) -> u32 {
    if be {
        ((bytes[i] as u32) << 8) | (bytes[i + 1] as u32)
    } else {
        (bytes[i] as u32) | ((bytes[i + 1] as u32) << 8)
    }
}

/// 16 位单元写出。
fn push16(out: &mut Vec<u8>, u: u32, be: bool) {
    if be {
        out.push((u >> 8) as u8);
        out.push((u & 0xFF) as u8);
    } else {
        out.push((u & 0xFF) as u8);
        out.push((u >> 8) as u8);
    }
}

/// utf-16 系解码（代理对合成；checked=命令严格面，宽松面替换 U+FFFD）。
fn decode_utf16_any(bytes: &[u8], be: bool, checked: bool) -> Result<String, ConvError> {
    let mut out = String::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if i + 1 >= bytes.len() {
            // 奇尾字节（oracle 钉形：报该字节）。
            if checked {
                return Err(ConvError::Byte {
                    index: i,
                    byte: bytes[i],
                });
            }
            out.push('\u{FFFD}');
            break;
        }
        let u = unit16(bytes, i, be);
        if (0xD800..0xDC00).contains(&u) {
            // 高代理：需低代理续。
            let has_pair = i + 3 < bytes.len();
            let lo = if has_pair {
                unit16(bytes, i + 2, be)
            } else {
                0
            };
            if has_pair && (0xDC00..0xE000).contains(&lo) {
                let cp = 0x10000 + ((u - 0xD800) << 10) + (lo - 0xDC00);
                out.push(rtcl_unicode::surrogate_to_internal(cp));
                i += 4;
            } else {
                if checked {
                    return Err(ConvError::Byte {
                        index: i,
                        byte: bytes[i],
                    });
                }
                out.push('\u{FFFD}');
                i += 2;
            }
        } else if (0xDC00..0xE000).contains(&u) {
            // 孤低代理。
            if checked {
                return Err(ConvError::Byte {
                    index: i,
                    byte: bytes[i],
                });
            }
            out.push('\u{FFFD}');
            i += 2;
        } else {
            out.push(rtcl_unicode::surrogate_to_internal(u));
            i += 2;
        }
    }
    Ok(out)
}

/// utf-16 系编码（>U+FFFF 出代理对，无 BOM——oracle 钉形）。
fn encode_utf16_any(text: &str, be: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 2 + 4);
    for c in text.chars() {
        let u = orig_cp(c);
        if u >= 0x10000 {
            let v = u - 0x10000;
            push16(&mut out, 0xD800 + (v >> 10), be);
            push16(&mut out, 0xDC00 + (v & 0x3FF), be);
        } else {
            push16(&mut out, u, be);
        }
    }
    out
}

/// ucs-2 系解码（纯 BMP 单元；代理码点 = 非法）。
fn decode_ucs2_any(bytes: &[u8], be: bool, checked: bool) -> Result<String, ConvError> {
    let mut out = String::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if i + 1 >= bytes.len() {
            if checked {
                return Err(ConvError::Byte {
                    index: i,
                    byte: bytes[i],
                });
            }
            out.push('\u{FFFD}');
            break;
        }
        let u = unit16(bytes, i, be);
        if (0xD800..0xE000).contains(&u) {
            if checked {
                return Err(ConvError::Byte {
                    index: i,
                    byte: bytes[i],
                });
            }
            out.push('\u{FFFD}');
        } else {
            out.push(rtcl_unicode::surrogate_to_internal(u));
        }
        i += 2;
    }
    Ok(out)
}

/// ucs-2 系编码（仅 BMP；checked 面 >U+FFFF 报 oracle 钉形）。
fn encode_ucs2_any(text: &str, be: bool, checked: bool) -> Result<Vec<u8>, ConvError> {
    let mut out = Vec::with_capacity(text.len() * 2);
    for (idx, c) in text.chars().enumerate() {
        let u = orig_cp(c);
        if u > 0xFFFF {
            if checked {
                return Err(ConvError::Char { index: idx, ch: u });
            }
            push16(&mut out, 0xFFFD, be);
        } else {
            push16(&mut out, u, be);
        }
    }
    Ok(out)
}

/// utf-32 系解码（>U+10FFFF/代理码点/1-3 字节尾 = 非法）。
fn decode_utf32_any(bytes: &[u8], be: bool, checked: bool) -> Result<String, ConvError> {
    let mut out = String::new();
    let mut i = 0usize;
    while i + 3 < bytes.len() {
        let u = if be {
            ((bytes[i] as u32) << 24)
                | ((bytes[i + 1] as u32) << 16)
                | ((bytes[i + 2] as u32) << 8)
                | (bytes[i + 3] as u32)
        } else {
            (bytes[i] as u32)
                | ((bytes[i + 1] as u32) << 8)
                | ((bytes[i + 2] as u32) << 16)
                | ((bytes[i + 3] as u32) << 24)
        };
        match char::from_u32(u) {
            Some(_c) => out.push(rtcl_unicode::surrogate_to_internal(u)),
            None => {
                if checked {
                    return Err(ConvError::Byte {
                        index: i,
                        byte: bytes[i],
                    });
                }
                out.push('\u{FFFD}');
            }
        }
        i += 4;
    }
    if i < bytes.len() {
        // 1-3 字节尾（oracle 钉形：报尾首字节）。
        if checked {
            return Err(ConvError::Byte {
                index: i,
                byte: bytes[i],
            });
        }
        out.push('\u{FFFD}');
    }
    Ok(out)
}

/// utf-32 系编码。
fn encode_utf32_any(text: &str, be: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 4);
    for c in text.chars() {
        let u = orig_cp(c);
        let b = [
            (u >> 24) as u8,
            ((u >> 16) & 0xFF) as u8,
            ((u >> 8) & 0xFF) as u8,
            (u & 0xFF) as u8,
        ];
        if be {
            out.extend_from_slice(&b);
        } else {
            out.extend_from_slice(&[b[3], b[2], b[1], b[0]]);
        }
    }
    out
}

fn is_utf8_cont(b: u8) -> bool {
    (0x80..=0xBF).contains(&b)
}

/// cesu-8 解码：ASCII 直映（含 NUL）、标准 2/3 字节序列、代理对 6 字节
/// 合成；4 字节序列拒收（oracle 钉形）；孤高代理后随字节报该处（尾部
/// 孤高代理 oracle 读越界垃圾字节不可钉——rtcl 钉 index 同位、byte 恒
/// F8 形，见 DIVERGENCES）。
fn decode_cesu8(bytes: &[u8], checked: bool) -> Result<String, ConvError> {
    let mut out = String::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b < 0x80 {
            out.push(b as char);
            i += 1;
            continue;
        }
        if (0x80..0xC2).contains(&b) || b >= 0xF5 {
            // 孤续行字节 / 越界首字节。
            if checked {
                return Err(ConvError::Byte { index: i, byte: b });
            }
            out.push('\u{FFFD}');
            i += 1;
            continue;
        }
        if b < 0xE0 {
            // 2 字节序列。
            if i + 1 < bytes.len() && is_utf8_cont(bytes[i + 1]) {
                let cp = (((b & 0x1F) as u32) << 6) | ((bytes[i + 1] & 0x3F) as u32);
                out.push(rtcl_unicode::surrogate_to_internal(cp));
                i += 2;
            } else {
                if checked {
                    return Err(ConvError::Byte { index: i, byte: b });
                }
                out.push('\u{FFFD}');
                i += if i + 1 < bytes.len() {
                    2
                } else {
                    bytes.len() - i
                };
            }
            continue;
        }
        if b < 0xF0 {
            // 3 字节序列（含代理半）。
            if !(i + 2 < bytes.len() && is_utf8_cont(bytes[i + 1]) && is_utf8_cont(bytes[i + 2])) {
                if checked {
                    return Err(ConvError::Byte { index: i, byte: b });
                }
                out.push('\u{FFFD}');
                i += 1;
                continue;
            }
            let u = (((b & 0x0F) as u32) << 12)
                | (((bytes[i + 1] & 0x3F) as u32) << 6)
                | ((bytes[i + 2] & 0x3F) as u32);
            if (0xD800..0xDC00).contains(&u) {
                // 高代理半：尝试与后随 3 字节低代理半配对。
                let has_lo = i + 5 < bytes.len()
                    && bytes[i + 3] == 0xED
                    && (0xB0..=0xBF).contains(&bytes[i + 4])
                    && is_utf8_cont(bytes[i + 5]);
                if has_lo {
                    let lo = 0xD000
                        | (((bytes[i + 4] & 0x3F) as u32) << 6)
                        | ((bytes[i + 5] & 0x3F) as u32);
                    let cp = 0x10000 + ((u - 0xD800) << 10) + (lo - 0xDC00);
                    out.push(rtcl_unicode::surrogate_to_internal(cp));
                    i += 6;
                } else if checked {
                    if i + 3 < bytes.len() {
                        // 后随非低代理半：报该处字节（oracle 钉形 eda0bd41
                        // → index 3 '\x41'）。
                        return Err(ConvError::Byte {
                            index: i + 3,
                            byte: bytes[i + 3],
                        });
                    }
                    // 尾部孤高代理：oracle 报 index 同位 + 越界垃圾字节；
                    // rtcl 钉确定性 byte=F8（不可 oracle 对钉面）。
                    return Err(ConvError::Byte {
                        index: i + 3,
                        byte: 0xF8,
                    });
                } else {
                    out.push('\u{FFFD}');
                    i += 3;
                }
            } else if (0xDC00..0xE000).contains(&u) {
                // 孤低代理半。
                if checked {
                    return Err(ConvError::Byte { index: i, byte: b });
                }
                out.push('\u{FFFD}');
                i += 3;
            } else {
                out.push(rtcl_unicode::surrogate_to_internal(u));
                i += 3;
            }
            continue;
        }
        // 4 字节序列（f0-f4）：cesu-8 拒收（oracle 钉形 f0908080 →
        // index 0 '\xF0'）。
        if checked {
            return Err(ConvError::Byte { index: i, byte: b });
        }
        out.push('\u{FFFD}');
        i += 1;
    }
    Ok(out)
}

/// cesu-8 编码：>U+FFFF 出代理对两段 3 字节（😀 → eda0bd edb880）。
fn encode_cesu8(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 3);
    for c in text.chars() {
        // 桥区字符（孤立代理的内部平移）映回原码点——oracle 钉形
        // encoding-15.19/20 + string_surrogate_lone91：\uD800 → eda080、
        // "\\uD83D\\uDE02" 两独立字符 → eda0bd edb882
        //（不成对合成）。
        let u = rtcl_unicode::internal_to_external_cp(c);
        if u >= 0x10000 {
            let v = u - 0x10000;
            for half in [0xD800 + (v >> 10), 0xDC00 + (v & 0x3FF)] {
                let b = half as u16;
                out.push(0xE0 | (b >> 12) as u8);
                out.push(0x80 | ((b >> 6) & 0x3F) as u8);
                out.push(0x80 | (b & 0x3F) as u8);
            }
        } else if u >= 0x800 {
            let b = u as u16;
            out.push(0xE0 | (b >> 12) as u8);
            out.push(0x80 | ((b >> 6) & 0x3F) as u8);
            out.push(0x80 | (b & 0x3F) as u8);
        } else if u >= 0x80 {
            let b = u as u16;
            out.push(0xC0 | (b >> 6) as u8);
            out.push(0x80 | (b & 0x3F) as u8);
        } else {
            out.push(u as u8);
        }
    }
    out
}

/// 命令层严格解码（`encoding convertfrom`）：builtin 族 oracle 同形报
/// 错；宽表/iconv 族持替换面（残差）。
pub fn decode_checked(bytes: &[u8], enc: &str) -> Result<String, ConvError> {
    match enc {
        // 9.1 命令面 = 标准 UTF-8 严格校验（oracle 钉形：无效首字节/
        // 孤续行/截断尾/越长形/modified-NUL c080/代理形 eda0bd 全部
        // 报序列首字节）；通道/内部面仍走 modified-UTF-8 宽松替换。
        "utf-8" => decode_utf8_prof(bytes, EncProfile::Strict).map_err(|(e, _)| e),
        "ascii" => {
            for (i, &b) in bytes.iter().enumerate() {
                if b > 0x7F {
                    return Err(ConvError::Byte { index: i, byte: b });
                }
            }
            Ok(bytes.iter().map(|&b| b as char).collect())
        }
        "iso8859-1" | "identity" | "binary" => Ok(bytes.iter().map(|&b| b as char).collect()),
        "unicode" | "utf-16" | "utf-16le" => {
            decode_utf16_prof(bytes, false, EncProfile::Strict).map_err(|(e, _)| e)
        }
        "utf-16be" => decode_utf16_prof(bytes, true, EncProfile::Strict).map_err(|(e, _)| e),
        // oracle 钉形：ucs-2（无后缀）= 小端（日本 → e5652c67）。
        "ucs-2" | "ucs-2le" => {
            decode_ucs2_prof(bytes, false, EncProfile::Strict).map_err(|(e, _)| e)
        }
        "ucs-2be" => decode_ucs2_prof(bytes, true, EncProfile::Strict).map_err(|(e, _)| e),
        "utf-32" | "utf-32le" => {
            decode_utf32_prof(bytes, false, EncProfile::Strict).map_err(|(e, _)| e)
        }
        "utf-32be" => decode_utf32_prof(bytes, true, EncProfile::Strict).map_err(|(e, _)| e),
        "cesu-8" => decode_cesu8(bytes, true),
        _ => Ok(decode(bytes, enc)),
    }
}

/// 命令层严格编码（`encoding convertto`）：builtin 族 oracle 同形报
/// 错；宽表/iconv 族持替换面（残差）。
pub fn encode_checked(text: &str, enc: &str) -> Result<Vec<u8>, ConvError> {
    // 孤立代理桥区字符（E000..E7FF = U+D800..U+DFFF 的内部平移）在目标
    // 编码上非法——oracle 钉形（string_surrogate_lone91）：报
    // `unexpected character at index <i>: 'U+<原码点>'`（UTF-8/UTF-16
    // 族/UTF-32 族/ucs-2 族/ascii/iso8859-1/big5/shiftjis 等全同），
    // **成对代理也不在此合成**（首个桥字符即报）。例外：cesu-8——
    // oracle 钉形 encoding-15.19/20：孤立代理合法编码为 3 字节
    // eda080（编码器内部自行处理桥区）。真实 E000..E7FF PUA 字符会
    // 误伤——rtcl 内部无法区分桥字符与真 PUA（映射的固有代价）。
    if enc != "cesu-8" {
        for (idx, c) in text.chars().enumerate() {
            if let Some(surrogate) = rtcl_unicode::surrogate_from_internal(c) {
                return Err(ConvError::Char {
                    index: idx,
                    ch: surrogate,
                });
            }
        }
    }
    match enc {
        "utf-8" | "identity" => Ok(encode_utf8_external(text)),
        "ascii" => {
            let mut out = Vec::with_capacity(text.len());
            for (idx, c) in text.chars().enumerate() {
                let u = rtcl_unicode::internal_to_external_cp(c);
                if u > 0x7F {
                    return Err(ConvError::Char { index: idx, ch: u });
                }
                out.push(u as u8);
            }
            Ok(out)
        }
        "iso8859-1" => {
            let mut out = Vec::with_capacity(text.len());
            for (idx, c) in text.chars().enumerate() {
                let u = rtcl_unicode::internal_to_external_cp(c);
                if u > 0xFF {
                    return Err(ConvError::Char { index: idx, ch: u });
                }
                out.push(u as u8);
            }
            Ok(out)
        }
        "binary" => Ok(text
            .chars()
            .map(|c| (rtcl_unicode::internal_to_external_cp(c) & 0xFF) as u8)
            .collect()),
        "unicode" | "utf-16" | "utf-16le" => Ok(encode_utf16_any(text, false)),
        "utf-16be" => Ok(encode_utf16_any(text, true)),
        "ucs-2" | "ucs-2le" => encode_ucs2_any(text, false, true),
        "ucs-2be" => encode_ucs2_any(text, true, true),
        "utf-32" | "utf-32le" => Ok(encode_utf32_any(text, false)),
        "utf-32be" => Ok(encode_utf32_any(text, true)),
        "cesu-8" => Ok(encode_cesu8(text)),
        _ => Ok(encode(text, enc)),
    }
}

/// 是否编入 libc iconv 后端（native 默认；wasm / 无 libc / 关闭 feature
/// 的构建为 false——非内建编码走字节直映兜底）。
pub const ICONV_BACKEND: bool = cfg!(all(unix, feature = "iconv"));

// ── 编码轮廓（tclEncoding.c encodingProfiles：strict/replace/tcl8）──
//
// 9.1 convertto/convertfrom 的 -profile 面（enc_profile_tcl891 oracle
// 逐字节钉形 2026-12-14）。tcl8 = tcl 8 内部表示兼容：**孤立代理合法
// 进出**——encode（utf-8）出 3 字节字面形、（utf-16 族）出半单元；
// decode 收代理形字节序列为孤立代理字符（utf-8 三字节形各自独立、
// cesu-8/utf-16 对照常合成）；非法字节走 cp1252 表字节字符（utf-8/
// cesu/ascii 解码）；C0 80 → NUL。replace = 非法解码单位出 U+FFFD、
// 不可编码字符出兜底（utf-8 = efbfbd、16 位族 = FFFD 单元、表编码 =
// '?'）。strict = 既有钉形（unexpected character/byte sequence …）。

/// 编码错误处理轮廓。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EncProfile {
    Strict,
    Replace,
    Tcl8,
}

/// 轮廓名解析（"bad profile name …" 错误面在命令层，EC
/// `TCL ENCODING PROFILE <name>`）。
pub fn profile_from_name(name: &str) -> Option<EncProfile> {
    match name {
        "replace" => Some(EncProfile::Replace),
        "strict" => Some(EncProfile::Strict),
        "tcl8" => Some(EncProfile::Tcl8),
        _ => None,
    }
}

/// tcl8 轮廓非法字节 → 字符（TclUtfToUniChar 单字节回退的 cp1252 表；
/// 越表项落原字节——oracle 80→€/82→‚/98→˜/9F→Ÿ/81/8D/8F/90/9D→原字节
/// 钉形；A0-FF 与 00-7F 恒 latin-1）。
fn tcl8_byte_char(b: u8) -> char {
    let cp: u32 = match b {
        0x80 => 0x20AC,
        0x82 => 0x201A,
        0x83 => 0x0192,
        0x84 => 0x201E,
        0x85 => 0x2026,
        0x86 => 0x2020,
        0x87 => 0x2021,
        0x88 => 0x02C6,
        0x89 => 0x2030,
        0x8A => 0x0160,
        0x8B => 0x2039,
        0x8C => 0x0152,
        0x8E => 0x017D,
        0x91 => 0x2018,
        0x92 => 0x2019,
        0x93 => 0x201C,
        0x94 => 0x201D,
        0x95 => 0x2022,
        0x96 => 0x2013,
        0x97 => 0x2014,
        0x98 => 0x02DC,
        0x99 => 0x2122,
        0x9A => 0x0161,
        0x9B => 0x203A,
        0x9C => 0x0153,
        0x9E => 0x017E,
        0x9F => 0x0178,
        _ => b as u32,
    };
    char::from_u32(cp).unwrap_or_else(|| char::from_u32(b as u32).unwrap())
}

/// 桥区字符 → 原码点（孤立代理），非桥区原样。
#[inline]
fn orig_cp(c: char) -> u32 {
    rtcl_unicode::internal_to_external_cp(c)
}

/// UTF-8 编码：把内部 PUA 别名（0x10F000..0x10F7FF）映回真实
/// U+F0000..U+F07FF 的 UTF-8；无别名时零拷贝。
fn encode_utf8_external(text: &str) -> Vec<u8> {
    if !text.chars().any(|c| (0xE000..0xE800).contains(&(c as u32))) {
        return text.as_bytes().to_vec();
    }
    let mut out = Vec::with_capacity(text.len());
    for c in text.chars() {
        let cp = rtcl_unicode::internal_to_external_cp(c);
        let ch = char::from_u32(cp).unwrap_or('\u{FFFD}');
        let mut b = [0u8; 4];
        out.extend_from_slice(ch.encode_utf8(&mut b).as_bytes());
    }
    out
}

/// utf-8 三字节形（代理字面编码；tcl8 encode/cesu-8 共用）。
fn push_surrogate_form(out: &mut Vec<u8>, u: u32) {
    let b = u as u16;
    out.push(0xE0 | (b >> 12) as u8);
    out.push(0x80 | ((b >> 6) & 0x3F) as u8);
    out.push(0x80 | (b & 0x3F) as u8);
}

/// utf-8 解码（轮廓感知；错误携带已解码前缀给 -failindex）。
///
/// - strict = 标准 UTF-8 严格校验（ED 代理窗关闭；既有钉形错误面）；
/// - replace = 合法序列出字符（代理形 3 字节 = **一个** FFFD）、C0 80 =
///   一个 FFFD、非法/越窗/截断字节各自出 FFFD；
/// - tcl8 = 同窗打开代理形 → 孤立代理字符、C0 80 → NUL、非法/越窗/
///   截断字节 → cp1252 表字节字符。
fn decode_utf8_prof(bytes: &[u8], prof: EncProfile) -> Result<String, (ConvError, String)> {
    let mut out = String::new();
    let mut i = 0usize;
    let open_surrogate_window = prof != EncProfile::Strict;
    while i < bytes.len() {
        let b = bytes[i];
        if b < 0x80 {
            out.push(b as char);
            i += 1;
            continue;
        }
        // modified-NUL 特形（C0 80）：strict 报序列首字节；replace →
        // 一个 FFFD；tcl8 → NUL。
        if b == 0xC0 && i + 1 < bytes.len() && bytes[i + 1] == 0x80 {
            match prof {
                EncProfile::Strict => return Err((ConvError::Byte { index: i, byte: b }, out)),
                EncProfile::Replace => out.push('\u{FFFD}'),
                _ => out.push('\0'),
            }
            i += 2;
            continue;
        }
        // 序列窗（ED 代理窗 strict 关闭，open 后代理形按轮廓出）。
        let (need, lo, hi) = match b {
            0xC2..=0xDF => (2usize, 0x80u8, 0xBFu8),
            0xE0 => (3, 0xA0, 0xBF),
            0xE1..=0xEC | 0xEE..=0xEF => (3, 0x80, 0xBF),
            0xED if open_surrogate_window => (3, 0x80, 0xBF),
            0xED => (3, 0x80, 0x9F),
            0xF0 => (4, 0x90, 0xBF),
            0xF1..=0xF3 => (4, 0x80, 0xBF),
            0xF4 => (4, 0x80, 0x8F),
            _ => (0, 0, 0),
        };
        let complete = need > 0
            && i + need <= bytes.len()
            && bytes[i + 1] >= lo
            && bytes[i + 1] <= hi
            && bytes[i + 2..i + need].iter().all(|&c| is_utf8_cont(c));
        if complete {
            let cp: u32 = match need {
                2 => (((b & 0x1F) as u32) << 6) | ((bytes[i + 1] & 0x3F) as u32),
                3 => {
                    (((b & 0x0F) as u32) << 12)
                        | (((bytes[i + 1] & 0x3F) as u32) << 6)
                        | ((bytes[i + 2] & 0x3F) as u32)
                }
                _ => {
                    (((b & 0x07) as u32) << 18)
                        | (((bytes[i + 1] & 0x3F) as u32) << 12)
                        | (((bytes[i + 2] & 0x3F) as u32) << 6)
                        | ((bytes[i + 3] & 0x3F) as u32)
                }
            };
            if (0xD800..0xE000).contains(&cp) {
                match prof {
                    // 代理形序列：replace 一个 FFFD（oracle dSurRep
                    // 钉形）；tcl8 → 孤立代理字符（桥）。
                    EncProfile::Replace => out.push('\u{FFFD}'),
                    _ => out.push(rtcl_unicode::surrogate_to_internal(cp)),
                }
            } else {
                out.push(rtcl_unicode::surrogate_to_internal(cp));
            }
            i += need;
            continue;
        }
        // 非法/越窗/截断：strict 报序列首字节（既有钉形）；按字节出
        // （replace = FFFD；tcl8 = cp1252 字节字符——oracle E0 80 80 →
        // 3 字符 224/128/128 钉形）。
        match prof {
            EncProfile::Strict => return Err((ConvError::Byte { index: i, byte: b }, out)),
            EncProfile::Replace => out.push('\u{FFFD}'),
            _ => out.push(tcl8_byte_char(b)),
        }
        i += 1;
    }
    Ok(out)
}

/// cesu-8 解码（轮廓感知）。strict = 既有 [`decode_cesu8`] checked 面；
/// replace = 非法单位 FFFD（代理对合成面保持）；tcl8 = 代理对合成、
/// 孤立代理形 → 孤立代理字符、4 字节序列 → 字符本身、非法字节 →
/// cp1252 字节字符。
fn decode_cesu8_prof(bytes: &[u8], prof: EncProfile) -> Result<String, (ConvError, String)> {
    if prof == EncProfile::Strict {
        // strict 错误携带已解码前缀（-failindex 面——C 的部分输出律：
        // prefix 由合法序列构成，lenient 解码即 prefix 本身）。
        return decode_cesu8(bytes, true).map_err(|e| {
            let ix = e.index().min(bytes.len());
            let prefix = decode_cesu8_prof(&bytes[..ix], EncProfile::Tcl8).unwrap_or_default();
            (e, prefix)
        });
    }
    let mut out = String::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b < 0x80 {
            out.push(b as char);
            i += 1;
            continue;
        }
        // C0 80 特列（UtfToCesu8Proc 的 ENCODING_INPUT 支——tclEncoding.c
        // 3041-3057，N2/encoding 15.26 钉形 2026-12-14）：tcl8 = NUL 字符
        // （modified UTF-8 NUL）；replace = 单 FFFD；strict = Err（既有
        // strict 面 15.28 同位）。
        if b == 0xC0 && bytes.get(i + 1) == Some(&0x80) && prof != EncProfile::Strict {
            match prof {
                EncProfile::Replace => out.push('\u{FFFD}'),
                _ => out.push('\0'),
            }
            i += 2;
            continue;
        }
        // 3 字节窗（ED 全窗：代理形按轮廓出字符/FFFD）。
        let (need, lo, hi) = match b {
            0xC2..=0xDF => (2usize, 0x80u8, 0xBFu8),
            0xE0 => (3, 0xA0, 0xBF),
            0xE1..=0xEF => (3, 0x80, 0xBF),
            0xF0..=0xF4 => (4, 0x80, 0xBF),
            _ => (0, 0, 0),
        };
        let complete = need > 0
            && i + need <= bytes.len()
            && bytes[i + 1] >= lo
            && bytes[i + 1] <= hi
            && bytes[i + 2..i + need].iter().all(|&c| is_utf8_cont(c));
        if complete {
            let cp: u32 = match need {
                2 => (((b & 0x1F) as u32) << 6) | ((bytes[i + 1] & 0x3F) as u32),
                3 => {
                    (((b & 0x0F) as u32) << 12)
                        | (((bytes[i + 1] & 0x3F) as u32) << 6)
                        | ((bytes[i + 2] & 0x3F) as u32)
                }
                _ => {
                    (((b & 0x07) as u32) << 18)
                        | (((bytes[i + 1] & 0x3F) as u32) << 12)
                        | (((bytes[i + 2] & 0x3F) as u32) << 6)
                        | ((bytes[i + 3] & 0x3F) as u32)
                }
            };
            if need == 4 {
                // 4 字节序列（cesu 拒收形）：tcl8 → 字符本身（oracle
                // cesu4T8 = 😀 钉形）；replace → FFFD。
                match prof {
                    EncProfile::Replace => out.push('\u{FFFD}'),
                    _ => out.push(rtcl_unicode::surrogate_to_internal(cp)),
                }
            } else if (0xD800..0xDC00).contains(&cp) {
                // 高代理形：后随低代理形（6 字节）→ **对照常合成**
                // （三轮廓同——oracle cesuPairT8 = 😀 钉形）；否则孤立
                // 高代理形。
                let next_high = i + 6 <= bytes.len()
                    && bytes[i + 3] == 0xED
                    && (0x80..=0xBF).contains(&bytes[i + 4])
                    && is_utf8_cont(bytes[i + 5]);
                if next_high {
                    let lo_cp = 0xD000
                        | (((bytes[i + 4] & 0x3F) as u32) << 6)
                        | ((bytes[i + 5] & 0x3F) as u32);
                    if (0xDC00..0xE000).contains(&lo_cp) {
                        let astral = 0x10000 + ((cp - 0xD800) << 10) + (lo_cp - 0xDC00);
                        out.push(rtcl_unicode::surrogate_to_internal(astral));
                        i += 6;
                        continue;
                    }
                }
                match prof {
                    EncProfile::Replace => out.push('\u{FFFD}'),
                    _ => out.push(rtcl_unicode::surrogate_to_internal(cp)),
                }
            } else if (0xDC00..0xE000).contains(&cp) {
                match prof {
                    EncProfile::Replace => out.push('\u{FFFD}'),
                    _ => out.push(rtcl_unicode::surrogate_to_internal(cp)),
                }
            } else {
                out.push(rtcl_unicode::surrogate_to_internal(cp));
            }
            i += need;
            continue;
        }
        match prof {
            EncProfile::Replace => out.push('\u{FFFD}'),
            _ => out.push(tcl8_byte_char(b)),
        }
        i += 1;
    }
    Ok(out)
}

/// utf-16 系解码（轮廓感知）。strict = checked；replace = FFFD 面；
/// tcl8 = 孤立代理单元 → 孤立代理字符（对照常合成）。
fn decode_utf16_prof(
    bytes: &[u8],
    be: bool,
    prof: EncProfile,
) -> Result<String, (ConvError, String)> {
    let mut out = String::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if i + 1 >= bytes.len() {
            // 奇尾字节（oracle 钉形）：strict 报该字节；两宽松轮廓出
            // FFFD（u16oddT8 钉形）。
            match prof {
                EncProfile::Strict => {
                    return Err((
                        ConvError::Byte {
                            index: i,
                            byte: bytes[i],
                        },
                        out,
                    ))
                }
                _ => {
                    out.push('\u{FFFD}');
                    break;
                }
            }
        }
        let u = unit16(bytes, i, be);
        if (0xD800..0xDC00).contains(&u) {
            // 高代理：需低代理续（对照常合成，三轮廓同）。
            let has_pair = i + 3 < bytes.len();
            let lo = if has_pair {
                unit16(bytes, i + 2, be)
            } else {
                0
            };
            if has_pair && (0xDC00..0xE000).contains(&lo) {
                let cp = 0x10000 + ((u - 0xD800) << 10) + (lo - 0xDC00);
                out.push(rtcl_unicode::surrogate_to_internal(cp));
                i += 4;
            } else {
                match prof {
                    // 孤立高代理：strict 报首字节（既有钉形）；tcl8 →
                    // 孤立代理字符（u16dT8 = 55613）；replace → FFFD。
                    EncProfile::Strict => {
                        return Err((
                            ConvError::Byte {
                                index: i,
                                byte: bytes[i],
                            },
                            out,
                        ))
                    }
                    EncProfile::Replace => out.push('\u{FFFD}'),
                    _ => out.push(rtcl_unicode::surrogate_to_internal(u as u32)),
                }
                i += 2;
            }
        } else if (0xDC00..0xE000).contains(&u) {
            // 孤低代理。
            match prof {
                EncProfile::Strict => {
                    return Err((
                        ConvError::Byte {
                            index: i,
                            byte: bytes[i],
                        },
                        out,
                    ))
                }
                EncProfile::Replace => out.push('\u{FFFD}'),
                _ => out.push(rtcl_unicode::surrogate_to_internal(u as u32)),
            }
            i += 2;
        } else {
            out.push(rtcl_unicode::surrogate_to_internal(u));
            i += 2;
        }
    }
    Ok(out)
}

/// ucs-2 系解码（轮廓感知）：代理单元 replace = FFFD、tcl8 = 孤立代理。
fn decode_ucs2_prof(
    bytes: &[u8],
    be: bool,
    prof: EncProfile,
) -> Result<String, (ConvError, String)> {
    let mut out = String::new();
    let mut i = 0usize;
    while i + 1 < bytes.len() {
        let u = unit16(bytes, i, be);
        if (0xD800..0xDC00).contains(&u)
            && i + 3 < bytes.len()
            && (0xDC00..0xE000).contains(&unit16(bytes, i + 2, be))
        {
            // 代理对合成（Ucs2ToUtfProc 的对读律——encoding-16.5 钉形
            // 2026-12-14：D8D8 DCDC → U+460DC，三轮廓同）。
            let hi = u - 0xD800;
            let lo = unit16(bytes, i + 2, be) - 0xDC00;
            let cp = 0x10000 + (hi << 10) + lo;
            out.push(rtcl_unicode::surrogate_to_internal(cp));
            i += 4;
            continue;
        }
        if (0xD800..0xE000).contains(&u) {
            match prof {
                EncProfile::Strict => {
                    return Err((
                        ConvError::Byte {
                            index: i,
                            byte: bytes[i],
                        },
                        out,
                    ))
                }
                EncProfile::Replace => out.push('\u{FFFD}'),
                _ => out.push(rtcl_unicode::surrogate_to_internal(u as u32)),
            }
        } else {
            out.push(rtcl_unicode::surrogate_to_internal(u));
        }
        i += 2;
    }
    if i < bytes.len() {
        // 奇尾：strict 报该字节，宽松轮廓 FFFD。
        match prof {
            EncProfile::Strict => {
                return Err((
                    ConvError::Byte {
                        index: i,
                        byte: bytes[i],
                    },
                    out,
                ))
            }
            _ => out.push('\u{FFFD}'),
        }
    }
    Ok(out)
}

/// utf-32 系解码（轮廓感知）：代理单元 tcl8 → 孤立代理；越域单元两轮廓
/// 均 FFFD（oracle u32invT8 钉形）。
fn decode_utf32_prof(
    bytes: &[u8],
    be: bool,
    prof: EncProfile,
) -> Result<String, (ConvError, String)> {
    let mut out = String::new();
    let mut i = 0usize;
    while i + 3 < bytes.len() {
        let u = if be {
            ((bytes[i] as u32) << 24)
                | ((bytes[i + 1] as u32) << 16)
                | ((bytes[i + 2] as u32) << 8)
                | (bytes[i + 3] as u32)
        } else {
            (bytes[i] as u32)
                | ((bytes[i + 1] as u32) << 8)
                | ((bytes[i + 2] as u32) << 16)
                | ((bytes[i + 3] as u32) << 24)
        };
        if (0xD800..0xE000).contains(&u) {
            match prof {
                EncProfile::Strict => {
                    return Err((
                        ConvError::Byte {
                            index: i,
                            byte: bytes[i],
                        },
                        out,
                    ))
                }
                // tcl8 孤立代理单元 → 孤立代理字符；replace/越域 → FFFD
                //（u32dT8/u32invT8 钉形）。
                EncProfile::Replace => out.push('\u{FFFD}'),
                _ => out.push(rtcl_unicode::surrogate_to_internal(u)),
            }
        } else {
            match char::from_u32(u) {
                Some(_) => out.push(rtcl_unicode::surrogate_to_internal(u)),
                None => match prof {
                    // 越域单元（>U+10FFFF）：strict 报首字节（既有钉形），
                    // 宽松轮廓 FFFD（u32invT8 钉形）。
                    EncProfile::Strict => {
                        return Err((
                            ConvError::Byte {
                                index: i,
                                byte: bytes[i],
                            },
                            out,
                        ))
                    }
                    _ => out.push('\u{FFFD}'),
                },
            }
        }
        i += 4;
    }
    if i < bytes.len() {
        // 1-3 字节尾（oracle 钉形）：strict 报尾首字节，宽松 FFFD。
        match prof {
            EncProfile::Strict => {
                return Err((
                    ConvError::Byte {
                        index: i,
                        byte: bytes[i],
                    },
                    out,
                ))
            }
            _ => out.push('\u{FFFD}'),
        }
    }
    Ok(out)
}

/// ascii 解码（轮廓感知）：strict = >0x7F 报（既有钉形）；replace =
/// FFFD；tcl8 = cp1252 字节字符。
fn decode_ascii_prof(bytes: &[u8], prof: EncProfile) -> Result<String, (ConvError, String)> {
    match prof {
        EncProfile::Strict => {
            // strict 错误携带已解码前缀（-failindex 面——oracle fiDecPart
            // 律：返回 "A" + 失败位 1，N2/encoding 19.5 钉形）。
            let mut out = String::with_capacity(bytes.len());
            for (i, &b) in bytes.iter().enumerate() {
                if b > 0x7F {
                    return Err((ConvError::Byte { index: i, byte: b }, out));
                }
                out.push(b as char);
            }
            Ok(out)
        }
        EncProfile::Replace => Ok(bytes
            .iter()
            .map(|&b| if b > 0x7F { '\u{FFFD}' } else { b as char })
            .collect()),
        _ => Ok(bytes.iter().map(|&b| tcl8_byte_char(b)).collect()),
    }
}

/// 轮廓感知解码（`encoding convertfrom -profile`；错误携带已解码前缀
/// ——-failindex 面返回前缀 + 失败字节位）。表编码 decode 的轮廓 =
/// 既有宽松面（宽表 strict 判废 = 记录残差）。
pub fn decode_prof(
    bytes: &[u8],
    enc: &str,
    prof: EncProfile,
) -> Result<String, (ConvError, String)> {
    match enc {
        "utf-8" => decode_utf8_prof(bytes, prof),
        "cesu-8" => decode_cesu8_prof(bytes, prof),
        "ascii" => decode_ascii_prof(bytes, prof),
        "iso8859-1" | "identity" | "binary" => Ok(bytes.iter().map(|&b| b as char).collect()),
        "unicode" | "utf-16" | "utf-16le" => decode_utf16_prof(bytes, false, prof),
        "utf-16be" => decode_utf16_prof(bytes, true, prof),
        "ucs-2" | "ucs-2le" => decode_ucs2_prof(bytes, false, prof),
        "ucs-2be" => decode_ucs2_prof(bytes, true, prof),
        "utf-32" | "utf-32le" => decode_utf32_prof(bytes, false, prof),
        "utf-32be" => decode_utf32_prof(bytes, true, prof),
        _ => {
            // 表/转义编码：轮廓面 = TableToUtfProc/EscapeToUtfProc 移植
            //（N2/encoding 2026-12-14）；无表（iconv 兜底域）回落既有
            // 宽松面。
            #[cfg(feature = "std")]
            if let Some(codec) = table::load(enc) {
                return codec.decode_prof(bytes, prof);
            }
            Ok(decode(bytes, enc))
        }
    }
}

/// 轮廓感知编码（`encoding convertto -profile`；错误携带已编码前缀给
/// -failindex）。strict 保持既有判废律（桥字符全编码报
/// `unexpected character`——cesu-8 豁免）；replace/tcl8 的孤立代理走各
/// 编码接受面；表编码轮廓 = lenient 兜底（'?' 面）。
pub fn encode_prof(
    text: &str,
    enc: &str,
    prof: EncProfile,
) -> Result<Vec<u8>, (ConvError, Vec<u8>)> {
    // cesu-8：三轮廓同（代理合法编码，桥映射出 3 字节形——既有单源）。
    if enc == "cesu-8" {
        return Ok(encode_cesu8(text));
    }
    if enc == "utf-8" || enc == "identity" {
        let mut out = Vec::with_capacity(text.len() + 4);
        for (idx, c) in text.chars().enumerate() {
            match rtcl_unicode::surrogate_from_internal(c) {
                Some(surrogate) => match prof {
                    // strict = 既有桥判废（oracle eStrict 钉形）；replace
                    // = U+FFFD 字节；tcl8 = 3 字节字面形（eTcl8 = eda4bd）。
                    EncProfile::Strict => {
                        return Err((
                            ConvError::Char {
                                index: idx,
                                ch: surrogate,
                            },
                            out,
                        ))
                    }
                    EncProfile::Replace => out.extend_from_slice("\u{FFFD}".as_bytes()),
                    _ => push_surrogate_form(&mut out, surrogate),
                },
                None => {
                    let cp = rtcl_unicode::internal_to_external_cp(c);
                    let ch = char::from_u32(cp).unwrap_or('\u{FFFD}');
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                }
            }
        }
        return Ok(out);
    }
    if enc == "ascii" || enc == "iso8859-1" {
        let max = if enc == "ascii" { 0x7Fu32 } else { 0xFF };
        let mut out = Vec::with_capacity(text.len());
        for (idx, c) in text.chars().enumerate() {
            let u = orig_cp(c);
            if u > max {
                match prof {
                    // strict = 既有判废律（oracle ascSt/isoSt 钉形）；
                    // replace/tcl8 = '?' 兜底字节（ascT8/isoT8 = 3f）。
                    EncProfile::Strict => return Err((ConvError::Char { index: idx, ch: u }, out)),
                    _ => out.push(b'?'),
                }
            } else {
                out.push(u as u8);
            }
        }
        return Ok(out);
    }
    if enc == "binary" {
        return Ok(text.chars().map(|c| (orig_cp(c) & 0xFF) as u8).collect());
    }
    let is16 = |enc: &str| {
        enc == "unicode"
            || enc == "utf-16"
            || enc == "utf-16le"
            || enc == "utf-16be"
            || enc == "ucs-2"
            || enc == "ucs-2le"
            || enc == "ucs-2be"
    };
    if is16(enc) {
        let be = enc == "utf-16be" || enc == "ucs-2be";
        let ucs2 = enc == "ucs-2" || enc == "ucs-2le" || enc == "ucs-2be";
        let mut out = Vec::with_capacity(text.len() * 2 + 4);
        for (idx, c) in text.chars().enumerate() {
            let u = orig_cp(c);
            if (0xD800..0xE000).contains(&u) {
                match prof {
                    // 孤立代理：strict 判废（既有律）；tcl8 出半单元
                    // （u16encT8 = 3dd9 钉形）；replace 出 FFFD 单元。
                    EncProfile::Strict => return Err((ConvError::Char { index: idx, ch: u }, out)),
                    EncProfile::Replace => push16(&mut out, 0xFFFD, be),
                    _ => push16(&mut out, u, be),
                }
            } else if u >= 0x10000 {
                let v = u - 0x10000;
                if ucs2 {
                    // ucs-2 仅 BMP：>U+FFFF 三轮廓均报（strict 既有律）
                    // 或 FFFD 单元（replace/tcl8——oracle ucs-2 astral =
                    // fdff 钉形）。
                    match prof {
                        EncProfile::Strict => {
                            return Err((ConvError::Char { index: idx, ch: u }, out))
                        }
                        _ => push16(&mut out, 0xFFFD, be),
                    }
                } else {
                    push16(&mut out, 0xD800 + (v >> 10), be);
                    push16(&mut out, 0xDC00 + (v & 0x3FF), be);
                }
            } else {
                push16(&mut out, u, be);
            }
        }
        return Ok(out);
    }
    if enc.starts_with("utf-32") {
        let be = enc == "utf-32be";
        let mut out = Vec::with_capacity(text.len() * 4 + 4);
        for (idx, c) in text.chars().enumerate() {
            let u = orig_cp(c);
            let w = if (0xD800..0xE000).contains(&u) {
                match prof {
                    EncProfile::Strict => return Err((ConvError::Char { index: idx, ch: u }, out)),
                    // tcl8 出原值全单元（3dd90000）；replace 出 FFFD。
                    EncProfile::Replace => 0xFFFD,
                    _ => u,
                }
            } else {
                u
            };
            let b = [
                (w >> 24) as u8,
                ((w >> 16) & 0xFF) as u8,
                ((w >> 8) & 0xFF) as u8,
                (w & 0xFF) as u8,
            ];
            if be {
                out.extend_from_slice(&b);
            } else {
                out.extend_from_slice(&[b[3], b[2], b[1], b[0]]);
            }
        }
        return Ok(out);
    }
    // 表/转义编码：轮廓面 = TableFromUtfProc/EscapeFromUtfProc 移植
    //（N2/encoding 2026-12-14——strict 表 miss Err、replace/tcl8 fallback
    // word）。无表（iconv 兜底域）保持既有桥判废 + lenient 兜底。
    #[cfg(feature = "std")]
    if let Some(codec) = table::load(enc) {
        return codec.encode_prof(text, prof);
    }
    if prof == EncProfile::Strict {
        for (idx, c) in text.chars().enumerate() {
            if let Some(surrogate) = rtcl_unicode::surrogate_from_internal(c) {
                let boundary = text
                    .char_indices()
                    .nth(idx)
                    .map(|(bi, _)| bi)
                    .unwrap_or(text.len());
                let partial = encode(&text[..boundary], enc);
                return Err((
                    ConvError::Char {
                        index: idx,
                        ch: surrogate,
                    },
                    partial,
                ));
            }
        }
    }
    Ok(encode(text, enc))
}

// ── Tcl .enc 表后端（S/D/M/E）───────────────────────────────────────
//
// tclsh 的宽表编码全部来自 `$TCL_LIBRARY/encoding/*.enc`（或安装目录
// 的 encoding/）。这里直接解析同一批文件，保证与 oracle 同一张表：
//   S  单字节；D  双字节（所有字节都是首字节）；M  多字节（页内字节
//   为首字节，其余走 page 0）；E  转义序列驱动（iso2022-*），子表
//   复用 S/D/M 表。
// 文件格式：注释行 → 类型行 → S/D/M: `fallback symbol numPages` → 每页
// `hi` + 16×64 hex → 可选 `R` 反查段；E: key/value 行（init/final/
// 子表名+转义字节）。仅 std 构建可用；wasm/无文件系统回退 iconv。
#[cfg(feature = "std")]
mod table {
    use super::{ConvError, EncProfile};
    use crate::channel::tcl8_byte_char;
    use crate::interp::varmap::FxHashedMap as HashMap;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex, OnceLock, RwLock};

    pub struct TableEncoding {
        fallback: u16,
        prefix: [bool; 256],
        /// page[hi]：首字节 hi 的 256 项解码页；None = 该字节走 page 0。
        to: Vec<Option<Box<[u16; 256]>>>,
        /// Unicode → 编码 word（hi<<8|lo；hi=0 即单字节）。
        from: HashMap<u16, u16>,
    }

    impl TableEncoding {
        /// 解码整串（convertfrom 语义：非法/截断按字节值出字符）。
        pub fn decode(&self, bytes: &[u8]) -> String {
            let mut out = String::with_capacity(bytes.len());
            let mut i = 0usize;
            while i < bytes.len() {
                let b = bytes[i] as usize;
                if self.prefix[b] {
                    if i + 1 >= bytes.len() {
                        out.push(b as u8 as char);
                        i += 1;
                        continue;
                    }
                    let ch = self.to[b]
                        .as_ref()
                        .map(|p| p[bytes[i + 1] as usize])
                        .unwrap_or(0);
                    if ch == 0 && b != 0 {
                        out.push(b as u8 as char);
                        i += 1;
                    } else {
                        out.push(char::from_u32(ch as u32).unwrap_or('\u{FFFD}'));
                        i += 2;
                    }
                } else {
                    let ch = self.page0(b);
                    if ch == 0 && b != 0 {
                        out.push(b as u8 as char);
                    } else {
                        out.push(char::from_u32(ch as u32).unwrap_or('\u{FFFD}'));
                    }
                    i += 1;
                }
            }
            out
        }

        fn page0(&self, b: usize) -> u16 {
            self.to[0].as_ref().map(|p| p[b]).unwrap_or(0)
        }

        /// 增量解码一步（通道用）；None = 需要更多字节。
        pub fn decode_step(&self, bytes: &[u8]) -> Option<(String, usize)> {
            if bytes.is_empty() {
                return None;
            }
            let b = bytes[0] as usize;
            if self.prefix[b] {
                if bytes.len() < 2 {
                    return None;
                }
                let ch = self.to[b]
                    .as_ref()
                    .map(|p| p[bytes[1] as usize])
                    .unwrap_or(0);
                if ch == 0 && b != 0 {
                    Some(((b as u8 as char).to_string(), 1))
                } else {
                    let c = char::from_u32(ch as u32).unwrap_or('\u{FFFD}');
                    Some((c.to_string(), 2))
                }
            } else {
                let ch = self.page0(b);
                if ch == 0 && b != 0 {
                    Some(((b as u8 as char).to_string(), 1))
                } else {
                    let c = char::from_u32(ch as u32).unwrap_or('\u{FFFD}');
                    Some((c.to_string(), 1))
                }
            }
        }

        /// 严格判废（tclEncoding.c CONVERT_SYNTAX 律）：返回首个非法
        /// 序列的偏移。不完整尾（需更多字节）不算非法；未收录字节/
        /// 未收录双字节对算非法。多字节表（shiftjis/big5/…）的 strict
        /// 面靠它（utf-8/ascii 在通道层另有快判）。
        pub fn first_invalid(&self, bytes: &[u8]) -> Option<usize> {
            let mut i = 0usize;
            while i < bytes.len() {
                let b = bytes[i] as usize;
                if self.prefix[b] {
                    if i + 1 >= bytes.len() {
                        return None;
                    }
                    let ch = self.to[b]
                        .as_ref()
                        .map(|p| p[bytes[i + 1] as usize])
                        .unwrap_or(0);
                    if ch == 0 && b != 0 {
                        return Some(i);
                    }
                    i += 2;
                } else {
                    if self.page0(b) == 0 && b != 0 {
                        return Some(i);
                    }
                    i += 1;
                }
            }
            None
        }

        /// 编码整串：未收录字符 → fallback word（tclsh 同）。
        /// strict 写判废位：首个 from 表 miss 的字符字节偏（None =
        /// 全可编码）——TableEncoding::encode 的 fallback 位同判。
        pub fn first_unencodable(&self, text: &str) -> Option<usize> {
            text.char_indices()
                .find(|(_, c)| {
                    let u = *c as u32;
                    let hit = if u <= 0xFFFF {
                        self.from.get(&(u as u16)).copied().unwrap_or(0)
                    } else {
                        0
                    };
                    hit == 0 && u != 0
                })
                .map(|(i, _)| i)
        }

        pub fn encode(&self, text: &str) -> Vec<u8> {
            let mut out = Vec::with_capacity(text.len());
            for c in text.chars() {
                let u = c as u32;
                let mut word = if u <= 0xFFFF {
                    self.from.get(&(u as u16)).copied().unwrap_or(0)
                } else {
                    0
                };
                if word == 0 && u != 0 {
                    word = self.fallback;
                }
                if self.prefix[(word >> 8) as usize] {
                    out.push((word >> 8) as u8);
                    out.push(word as u8);
                } else {
                    out.push(word as u8);
                }
            }
            out
        }

        /// `TableToUtfProc` 的轮廓移植（tclEncoding.c:4252，N2/encoding
        /// 2026-12-14）：strict = 非法位 Err（index = 已消费字节数——无效
        /// 对在**尾字节位**、截断首字节/无效单字节在自身位；byte = 该位
        /// 字节）；replace = FFFD（无效对回退尾字节再单字节处理——两
        /// FFFD 钉形）；tcl8 = 原字节字符（截断首字节不落 cp1252
        /// ——[1355b9a874]；无效对/单字节经 TclUtfToUniChar = cp1252 律）。
        pub fn decode_prof(
            &self,
            bytes: &[u8],
            prof: EncProfile,
        ) -> Result<String, (ConvError, String)> {
            let mut out = String::new();
            let mut i = 0usize;
            while i < bytes.len() {
                let b = bytes[i] as usize;
                if self.prefix[b] {
                    if i + 1 >= bytes.len() {
                        // 截断首字节（整串转换 = END 语境）。
                        match prof {
                            EncProfile::Strict => {
                                return Err((
                                    ConvError::Byte {
                                        index: i,
                                        byte: bytes[i],
                                    },
                                    out,
                                ))
                            }
                            EncProfile::Replace => out.push('\u{FFFD}'),
                            // 首字节截断：不落 cp1252（[1355b9a874]）。
                            _ => out.push(bytes[i] as char),
                        }
                        i += 1;
                        continue;
                    }
                    let ch = self.to[b]
                        .as_ref()
                        .map(|p| p[bytes[i + 1] as usize])
                        .unwrap_or(0);
                    // C 律：++src 消费尾字节后停住——strict 错误位 = **尾字
                    // 节位**（jis0208 7879 → index 1 '\x79' 钉形）；replace/
                    // tcl8 = FFFD/尾字节字符 + 回退尾字节单字节重处理
                    //（src-- → src++ 律——尾字节在 D 表仍是 prefix 字节 →
                    // 截断形第二 FFFD/'y' 钉形）。
                    if ch == 0 && b != 0 {
                        match prof {
                            EncProfile::Strict => {
                                return Err((
                                    ConvError::Byte {
                                        index: i + 1,
                                        byte: bytes[i + 1],
                                    },
                                    out,
                                ))
                            }
                            EncProfile::Replace => {
                                out.push('\u{FFFD}');
                                i += 1;
                            }
                            // tcl8 = 首字节字符（C chbuf[0] = byte——lead，
                            // 78 → 'x' 钉形；cp1252 律同 TclUtfToUniChar）。
                            _ => {
                                out.push(tcl8_byte_char(bytes[i]));
                                i += 1;
                            }
                        }
                    } else {
                        out.push(char::from_u32(ch as u32).unwrap_or('\u{FFFD}'));
                        i += 2;
                    }
                } else {
                    let ch = self.page0(b);
                    i += 1;
                    if ch == 0 && b != 0 {
                        // 无效单字节（src 未消费——错误位 = 自身位）。
                        match prof {
                            EncProfile::Strict => {
                                return Err((
                                    ConvError::Byte {
                                        index: i - 1,
                                        byte: bytes[i - 1],
                                    },
                                    out,
                                ))
                            }
                            EncProfile::Replace => out.push('\u{FFFD}'),
                            _ => out.push(tcl8_byte_char(bytes[i - 1])),
                        }
                    } else {
                        out.push(char::from_u32(ch as u32).unwrap_or('\u{FFFD}'));
                    }
                }
            }
            Ok(out)
        }

        /// `TableFromUtfProc` 的轮廓移植（tclEncoding.c:4380）：strict =
        /// 表 miss 字符 Err（Char index = 字符序数——消息面；-failindex 变
        /// 位 = 源 UTF-8 字节偏，由 io 层自 Char index 推）；replace/tcl8
        /// = fallback word（两轮廓同——C 4450 行）；>U+FFFF 全 miss。
        pub fn encode_prof(
            &self,
            text: &str,
            prof: EncProfile,
        ) -> Result<Vec<u8>, (ConvError, Vec<u8>)> {
            let mut out = Vec::with_capacity(text.len());
            for (char_ordinal, c) in text.chars().enumerate() {
                let u0 = rtcl_unicode::internal_to_external_cp(c);
                let word = if u0 <= 0xFFFF && u0 != 0 {
                    self.from.get(&(u0 as u16)).copied().unwrap_or(0)
                } else {
                    0
                };
                let word = if word == 0 && u0 != 0 {
                    if prof == EncProfile::Strict {
                        return Err((
                            ConvError::Char {
                                index: char_ordinal,
                                ch: u0,
                            },
                            out,
                        ));
                    }
                    self.fallback
                } else {
                    word
                };
                if self.prefix[(word >> 8) as usize] {
                    out.push((word >> 8) as u8);
                    out.push(word as u8);
                } else {
                    out.push(word as u8);
                }
            }
            Ok(out)
        }
    }

    /// 转义序列编码（iso2022 / iso2022-jp / iso2022-kr）。
    pub struct EscapeEncoding {
        init: Vec<u8>,
        fin: Vec<u8>,
        /// (escape 字节, 子表)；顺序即 tclsh 的候选序。
        subs: Vec<(Vec<u8>, Arc<TableEncoding>)>,
        prefix: [bool; 256],
    }

    impl EscapeEncoding {
        /// 解码整串：转义序列切换子表；未知转义 → U+FFFD；子表查不到
        /// 的字节对 → NUL（Tcl EscapeToUtfProc 不回落字节值）。
        pub fn decode(&self, bytes: &[u8]) -> String {
            let mut out = String::with_capacity(bytes.len());
            let mut i = 0usize;
            let mut state = 0usize;
            while i < bytes.len() {
                let b = bytes[i] as usize;
                if self.prefix[b] {
                    let cur = &bytes[i..];
                    if !self.init.is_empty() && cur.starts_with(&self.init) {
                        i += self.init.len();
                        continue;
                    }
                    if !self.fin.is_empty() && cur.starts_with(&self.fin) {
                        i += self.fin.len();
                        continue;
                    }
                    let mut matched = false;
                    let mut partial = false;
                    let mut longest = self.init.len().max(self.fin.len());
                    for (si, (seq, _)) in self.subs.iter().enumerate() {
                        longest = longest.max(seq.len());
                        if cur.starts_with(seq) {
                            state = si;
                            i += seq.len();
                            matched = true;
                            break;
                        }
                        if seq.starts_with(cur) {
                            partial = true;
                        }
                    }
                    if matched {
                        continue;
                    }
                    out.push('\u{FFFD}');
                    if partial {
                        i = bytes.len();
                    } else {
                        i += longest.min(cur.len()).max(1);
                    }
                    continue;
                }
                let table = &self.subs[state].1;
                if table.prefix[b] {
                    if i + 1 >= bytes.len() {
                        out.push('\u{FFFD}');
                        i = bytes.len();
                        continue;
                    }
                    let ch = table.to[b]
                        .as_ref()
                        .map(|p| p[bytes[i + 1] as usize])
                        .unwrap_or(0);
                    out.push(char::from_u32(ch as u32).unwrap_or('\0'));
                    i += 2;
                } else {
                    let ch = table.page0(b);
                    out.push(char::from_u32(ch as u32).unwrap_or('\0'));
                    i += 1;
                }
            }
            out
        }

        /// 编码整串：先试当前子表，未收录则按表序找候选并插入其
        /// 转义序列；都找不到 → 当前子表 fallback（不换状态）。
        pub fn encode(&self, text: &str, emit_init: bool) -> Vec<u8> {
            let mut out = Vec::new();
            if emit_init {
                out.extend_from_slice(&self.init);
            }
            let mut state = 0usize;
            for c in text.chars() {
                let mut u = c as u32;
                if u > 0xFFFF {
                    u = 0xFFFD;
                }
                let key = u as u16;
                let mut word = self.subs[state].1.from.get(&key).copied().unwrap_or(0);
                if word == 0 && u != 0 {
                    let old = state;
                    let mut found = false;
                    for (si, (_, tab)) in self.subs.iter().enumerate() {
                        if let Some(w) = tab.from.get(&key).copied() {
                            if w != 0 {
                                state = si;
                                word = w;
                                found = true;
                                break;
                            }
                        }
                    }
                    if !found {
                        state = old;
                        word = self.subs[state].1.fallback;
                    } else if state != old {
                        out.extend_from_slice(&self.subs[state].0);
                    }
                }
                let tab = &self.subs[state].1;
                if tab.prefix[(word >> 8) as usize] {
                    out.push((word >> 8) as u8);
                    out.push(word as u8);
                } else {
                    out.push(word as u8);
                }
            }
            // END：非默认子表时先切回 subTables[0] 的转义序列，
            // 再写 final（iso2022-jp 的 ESC(B / iso2022-kr 的 SI）。
            if state != 0 {
                out.extend_from_slice(&self.subs[0].0);
            }
            out.extend_from_slice(&self.fin);
            out
        }

        /// 增量解码一步；空文本 + consumed 表示只消费了转义序列。
        pub fn decode_step(&self, bytes: &[u8], state: &mut u32) -> Option<(String, usize)> {
            if bytes.is_empty() {
                return None;
            }
            let b = bytes[0] as usize;
            if self.prefix[b] {
                if !self.init.is_empty() {
                    if bytes.starts_with(&self.init) {
                        return Some((String::new(), self.init.len()));
                    }
                    if self.init.starts_with(bytes) {
                        return None;
                    }
                }
                if !self.fin.is_empty() {
                    if bytes.starts_with(&self.fin) {
                        return Some((String::new(), self.fin.len()));
                    }
                    if self.fin.starts_with(bytes) {
                        return None;
                    }
                }
                let mut longest = self.init.len().max(self.fin.len());
                let mut partial = false;
                for (si, (seq, _)) in self.subs.iter().enumerate() {
                    longest = longest.max(seq.len());
                    if bytes.starts_with(seq) {
                        *state = si as u32;
                        return Some((String::new(), seq.len()));
                    }
                    if seq.starts_with(bytes) {
                        partial = true;
                    }
                }
                if partial {
                    return None;
                }
                return Some(("\u{FFFD}".to_string(), longest.min(bytes.len()).max(1)));
            }
            let table = &self.subs[*state as usize].1;
            if table.prefix[b] {
                if bytes.len() < 2 {
                    return None;
                }
                let ch = table.to[b]
                    .as_ref()
                    .map(|p| p[bytes[1] as usize])
                    .unwrap_or(0);
                Some((char::from_u32(ch as u32).unwrap_or('\0').to_string(), 2))
            } else {
                let ch = table.page0(b);
                Some((char::from_u32(ch as u32).unwrap_or('\0').to_string(), 1))
            }
        }

        /// `EscapeToUtfProc` 的轮廓移植（tclEncoding.c:4708，N2/encoding
        /// 2026-12-14）：strict = 未知/拆散转义（END 语境）与截断子表对
        /// 均 Err（index = 转义/首字节位）；replace 与 tcl8 同 FFFD 面
        /// （C 4902——"Tcl8 was broken in this regard"：截断对两轮廓同
        /// FFFD，非原字节）。
        pub fn decode_prof(
            &self,
            bytes: &[u8],
            prof: EncProfile,
        ) -> Result<String, (ConvError, String)> {
            let mut out = String::with_capacity(bytes.len());
            let mut i = 0usize;
            let mut state = 0usize;
            while i < bytes.len() {
                let b = bytes[i] as usize;
                if self.prefix[b] {
                    let cur = &bytes[i..];
                    if !self.init.is_empty() && cur.starts_with(&self.init) {
                        i += self.init.len();
                        continue;
                    }
                    if !self.fin.is_empty() && cur.starts_with(&self.fin) {
                        i += self.fin.len();
                        continue;
                    }
                    let mut matched = false;
                    let mut partial = false;
                    let mut longest = self.init.len().max(self.fin.len());
                    for (si, (seq, _)) in self.subs.iter().enumerate() {
                        longest = longest.max(seq.len());
                        if cur.starts_with(seq) {
                            state = si;
                            i += seq.len();
                            matched = true;
                            break;
                        }
                        if seq.starts_with(cur) {
                            partial = true;
                        }
                    }
                    if matched {
                        continue;
                    }
                    // 未知/拆散转义（整串转换 = END 语境）：strict 报转义
                    // 首位；lenient = FFFD + 跳 longest（C 4852-4857）；
                    // 拆散形（有候选序列前缀）= 消费到串尾（C END 支同
                    // FFFD，src = srcEnd）。
                    match prof {
                        EncProfile::Strict => {
                            return Err((
                                ConvError::Byte {
                                    index: i,
                                    byte: bytes[i],
                                },
                                out,
                            ))
                        }
                        _ => {
                            out.push('\u{FFFD}');
                            if partial {
                                i = bytes.len();
                            } else {
                                i += longest.min(cur.len()).max(1);
                            }
                        }
                    }
                    continue;
                }
                let table = &self.subs[state].1;
                if table.prefix[b] {
                    if i + 1 >= bytes.len() {
                        // 截断子表对（C 4876-4882 + 4896-4917）：strict 报
                        // 首字节位；lenient = FFFD（replace/tcl8 同）。
                        match prof {
                            EncProfile::Strict => {
                                return Err((
                                    ConvError::Byte {
                                        index: i,
                                        byte: bytes[i],
                                    },
                                    out,
                                ))
                            }
                            _ => out.push('\u{FFFD}'),
                        }
                        i = bytes.len();
                        continue;
                    }
                    let ch = table.to[b]
                        .as_ref()
                        .map(|p| p[bytes[i + 1] as usize])
                        .unwrap_or(0);
                    out.push(char::from_u32(ch as u32).unwrap_or('\0'));
                    i += 2;
                } else {
                    let ch = table.page0(b);
                    out.push(char::from_u32(ch as u32).unwrap_or('\0'));
                    i += 1;
                }
            }
            Ok(out)
        }

        /// `EscapeFromUtfProc` 的轮廓移植：strict = 任一字符全子表 miss →
        /// Err（消息面 = 字符序数；-failindex 变位由 io 层自 Char index
        /// 推源字节偏；partial = 前缀的 lenient 编码——错误中断在终序
        /// 列写出前（C 的 END 尾序只在成功完成时写））；replace/tcl8 =
        /// 既有 fallback 面（lenient encode）。
        pub fn encode_prof(
            &self,
            text: &str,
            prof: EncProfile,
        ) -> Result<Vec<u8>, (ConvError, Vec<u8>)> {
            if prof == EncProfile::Strict {
                for (char_ordinal, c) in text.chars().enumerate() {
                    let u0 = rtcl_unicode::internal_to_external_cp(c);
                    // NUL（U+0000）恒可编码（表 from 查 0 会得 miss 哨兵，
                    // 旧逻辑把它误判不可编码——iso2022-jp convertto \x00）。
                    let hit = u0 == 0
                        || (u0 <= 0xFFFF
                            && self
                                .subs
                                .iter()
                                .any(|(_, t)| t.from.get(&(u0 as u16)).copied().unwrap_or(0) != 0));
                    if !hit {
                        let prefix: String = text.chars().take(char_ordinal).collect();
                        // partial = 前缀编码去终序（C 中断面无 ESC(B/SI 尾）。
                        let mut partial = self.encode(&prefix, true);
                        if !self.fin.is_empty() && partial.ends_with(&self.fin) {
                            partial.truncate(partial.len() - self.fin.len());
                        }
                        if !self.subs[0].0.is_empty() && partial.ends_with(&self.subs[0].0) {
                            partial.truncate(partial.len() - self.subs[0].0.len());
                        }
                        return Err((
                            ConvError::Char {
                                index: char_ordinal,
                                ch: u0,
                            },
                            partial,
                        ));
                    }
                }
            }
            Ok(self.encode(text, true))
        }
    }

    pub enum Codec {
        Table(TableEncoding),
        Escape(EscapeEncoding),
    }

    impl Codec {
        pub fn decode(&self, bytes: &[u8]) -> String {
            match self {
                Codec::Table(t) => t.decode(bytes),
                Codec::Escape(e) => e.decode(bytes),
            }
        }
        pub fn encode(&self, text: &str, emit_init: bool) -> Vec<u8> {
            match self {
                Codec::Table(t) => t.encode(text),
                Codec::Escape(e) => e.encode(text, emit_init),
            }
        }
        pub fn decode_step(&self, bytes: &[u8], state: &mut u32) -> Option<(String, usize)> {
            match self {
                Codec::Table(t) => t.decode_step(bytes),
                Codec::Escape(e) => e.decode_step(bytes, state),
            }
        }
        /// 整串轮廓解码（`encoding convertfrom -profile` 的表/转义路由，
        /// N2/encoding 2026-12-14）。
        pub fn decode_prof(
            &self,
            bytes: &[u8],
            prof: EncProfile,
        ) -> Result<String, (ConvError, String)> {
            match self {
                Codec::Table(t) => t.decode_prof(bytes, prof),
                Codec::Escape(e) => e.decode_prof(bytes, prof),
            }
        }
        /// 整串轮廓编码（`encoding convertto -profile` 的表/转义路由）。
        pub fn encode_prof(
            &self,
            text: &str,
            prof: EncProfile,
        ) -> Result<Vec<u8>, (ConvError, Vec<u8>)> {
            match self {
                Codec::Table(t) => t.encode_prof(text, prof),
                // EscapeFromUtfProc：strict 与表同律（未知字符 → fallback
                // 面；strict → Err）；replace/tcl8 → fallback（C 4550 同支）。
                Codec::Escape(e) => e.encode_prof(text, prof),
            }
        }
    }

    fn default_dirs() -> Vec<PathBuf> {
        if let Ok(lib) = std::env::var("TCL_LIBRARY") {
            vec![PathBuf::from(lib).join("encoding")]
        } else {
            vec![PathBuf::from("/usr/share/tcltk/tcl8.6/encoding")]
        }
    }

    fn dirs() -> &'static RwLock<Vec<PathBuf>> {
        static DIRS: OnceLock<RwLock<Vec<PathBuf>>> = OnceLock::new();
        DIRS.get_or_init(|| RwLock::new(default_dirs()))
    }

    // perf-lint:expect(PERF006, reason = "content-keyed cache with bounded eviction — interning keys into a non-evicting arena is an anti-pattern")
    fn cache() -> &'static Mutex<HashMap<String, Option<Arc<Codec>>>> {
        // perf-lint:expect(PERF006, reason = "content-keyed cache with bounded eviction — interning keys into a non-evicting arena is an anti-pattern")
        static CACHE: OnceLock<Mutex<HashMap<String, Option<Arc<Codec>>>>> = OnceLock::new();
        CACHE.get_or_init(|| Mutex::new(HashMap::default()))
    }

    // perf-lint:expect(PERF006, reason = "content-keyed cache with bounded eviction — interning keys into a non-evicting arena is an anti-pattern")
    fn table_cache() -> &'static Mutex<HashMap<String, Option<Arc<TableEncoding>>>> {
        // perf-lint:expect(PERF006, reason = "content-keyed cache with bounded eviction — interning keys into a non-evicting arena is an anti-pattern")
        static CACHE: OnceLock<Mutex<HashMap<String, Option<Arc<TableEncoding>>>>> =
            OnceLock::new();
        CACHE.get_or_init(|| Mutex::new(HashMap::default()))
    }

    /// `encoding dirs` 设置：更新全局搜索路径并清空已加载缓存
    /// （tclsh 的 encoding dirs 也是进程级的）。
    pub fn set_dirs(list: &[String]) {
        let paths: Vec<PathBuf> = list.iter().map(PathBuf::from).collect();
        if let Ok(mut d) = dirs().write() {
            *d = paths;
        }
        if let Ok(mut c) = cache().lock() {
            c.clear();
        }
        if let Ok(mut c) = table_cache().lock() {
            c.clear();
        }
    }

    fn read_enc(name: &str) -> Option<String> {
        let dirs = dirs().read().ok()?;
        for dir in dirs.iter() {
            // perf-lint:expect(PERF012, reason = "cold filesystem probe path construction")
            let path = dir.join(format!("{}.enc", name));
            if let Ok(d) = std::fs::read_to_string(&path) {
                return Some(d);
            }
        }
        None
    }

    fn file_type(data: &str) -> Option<&str> {
        data.lines()
            .map(|l| l.trim())
            .find(|l| !l.is_empty() && !l.starts_with('#'))
    }

    /// 取（并缓存）某编码的 codec；文件不存在/解析失败 → None。
    pub fn load(name: &str) -> Option<Arc<Codec>> {
        if let Ok(c) = cache().lock() {
            if let Some(e) = c.get(name) {
                return e.clone();
            }
        }
        let codec = (|| -> Option<Codec> {
            let data = read_enc(name)?;
            match file_type(&data)? {
                "S" | "D" | "M" => Some(Codec::Table(parse_table(&data)?)),
                "E" => Some(Codec::Escape(parse_escape(&data)?)),
                _ => None,
            }
        })()
        .map(Arc::new);
        const ENCODING_CACHE_MAX: usize = 256;
        if let Ok(mut c) = cache().lock() {
            if c.len() >= ENCODING_CACHE_MAX {
                c.clear();
            }
            c.insert(name.to_string(), codec.clone());
        }
        codec
    }

    fn load_table(name: &str) -> Option<Arc<TableEncoding>> {
        if let Ok(c) = table_cache().lock() {
            if let Some(e) = c.get(name) {
                return e.clone();
            }
        }
        let t = (|| -> Option<TableEncoding> {
            let data = read_enc(name)?;
            match file_type(&data)? {
                "S" | "D" | "M" => parse_table(&data),
                _ => None,
            }
        })()
        .map(Arc::new);
        const ENCODING_CACHE_MAX: usize = 256;
        if let Ok(mut c) = table_cache().lock() {
            if c.len() >= ENCODING_CACHE_MAX {
                c.clear();
            }
            c.insert(name.to_string(), t.clone());
        }
        t
    }

    fn hex4(s: &str) -> Option<u16> {
        u16::from_str_radix(s, 16).ok()
    }

    fn parse_table(data: &str) -> Option<TableEncoding> {
        let mut lines = data.lines();
        let typ = loop {
            let l = lines.next()?.trim();
            if l.is_empty() || l.starts_with('#') {
                continue;
            }
            break l.to_string();
        };
        if typ != "S" && typ != "D" && typ != "M" {
            return None;
        }
        let header = loop {
            let l = lines.next()?.trim();
            if l.is_empty() {
                continue;
            }
            break l.to_string();
        };
        let h: Vec<&str> = header.split_whitespace().collect();
        if h.len() < 3 {
            return None;
        }
        let fallback = hex4(h[0])?;
        let symbol = h[1].parse::<i64>().ok()? != 0;
        let num_pages = h[2].parse::<i64>().ok()?.clamp(0, 256) as usize;

        let rest: Vec<&str> = lines.map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
        let mut idx = 0usize;
        let mut to: Vec<Option<Box<[u16; 256]>>> = vec![None; 256];
        for _ in 0..num_pages {
            let hi = u8::from_str_radix(*rest.get(idx)?, 16).ok()? as usize;
            idx += 1;
            let mut page = Box::new([0u16; 256]);
            for g in 0..16 {
                let tok = *rest.get(idx)?;
                idx += 1;
                if tok.len() != 64 {
                    return None;
                }
                for k in 0..16 {
                    page[g * 16 + k] = hex4(&tok[k * 4..k * 4 + 4])?;
                }
            }
            to[hi] = Some(page);
        }

        let mut prefix = [false; 256];
        if typ == "D" {
            prefix = [true; 256];
        } else {
            for hi in 1..256usize {
                prefix[hi] = to[hi].is_some();
            }
        }

        // 反查表（Unicode → word）；后面的页覆盖前面的同码点（tclsh 同）。
        let mut from: HashMap<u16, u16> = HashMap::default();
        for hi in 0..256usize {
            if let Some(page) = to[hi].as_ref() {
                for lo in 0..256usize {
                    let ch = page[lo];
                    if ch != 0 {
                        from.insert(ch, ((hi as u16) << 8) | lo as u16);
                    }
                }
            }
        }
        if typ == "M" {
            from.entry(0x5C).or_insert(0x5C);
        }
        if symbol {
            if let Some(page) = to[0].as_ref() {
                for lo in 0..256usize {
                    if page[lo] != 0 {
                        from.insert(lo as u16, lo as u16);
                    }
                }
            }
        }

        // 可选 R 反查段：行首 4 hex 为目标 word，随后 4 hex 为源码点。
        if rest.get(idx).map(|s| *s == "R").unwrap_or(false) {
            idx += 1;
            while let Some(line) = rest.get(idx) {
                idx += 1;
                let toks: Vec<&str> = line.split_whitespace().collect();
                if toks.len() < 2 {
                    continue;
                }
                let Some(to_word) = hex4(toks[0]) else {
                    continue;
                };
                if to_word == 0 {
                    continue;
                }
                for t in &toks[1..] {
                    if let Some(from_ch) = hex4(t) {
                        if from_ch != 0 {
                            from.insert(from_ch, to_word);
                        }
                    }
                }
            }
        }

        Some(TableEncoding {
            fallback,
            prefix,
            to,
            from,
        })
    }

    fn parse_escape(data: &str) -> Option<EscapeEncoding> {
        let mut init: Vec<u8> = Vec::new();
        let mut fin: Vec<u8> = Vec::new();
        let mut subs_raw: Vec<(Vec<u8>, String)> = Vec::new();
        let mut first = true;
        for line in data.lines() {
            let l = line.trim();
            if l.is_empty() || l.starts_with('#') {
                continue;
            }
            if first {
                first = false;
                if l == "E" {
                    continue;
                }
                return None;
            }
            let mut it = l.split_whitespace();
            let key = it.next()?;
            let val = it.next()?;
            let seq = if val == "{}" {
                Vec::new()
            } else {
                unescape(val)
            };
            match key {
                "name" => {}
                "init" => init = seq,
                "final" => fin = seq,
                other => subs_raw.push((seq, other.to_string())),
            }
        }
        let mut subs = Vec::new();
        for (seq, name) in subs_raw {
            let tab = load_table(&name)?;
            subs.push((seq, tab));
        }
        if subs.is_empty() {
            return None;
        }
        // 只有各序列的**首字节**是转义前缀（Tcl LoadEscapeEncoding
        // 同款——把 init/final 的所有字节都当 prefix 会把 ")" 等普通
        // 字节误判成转义起点）。
        let mut prefix = [false; 256];
        if let Some(&b) = init.first() {
            prefix[b as usize] = true;
        }
        if let Some(&b) = fin.first() {
            prefix[b as usize] = true;
        }
        for (seq, _) in &subs {
            if let Some(&b) = seq.first() {
                prefix[b as usize] = true;
            }
        }
        Some(EscapeEncoding {
            init,
            fin,
            subs,
            prefix,
        })
    }

    /// Tcl 列表字面量的反斜杠解码（编码文件只用到 \xHH/\uHHHH/\NNN
    /// 与常见控制字符）。
    fn unescape(s: &str) -> Vec<u8> {
        let chars: Vec<char> = s.chars().collect();
        let mut out = Vec::new();
        let mut i = 0usize;
        while i < chars.len() {
            if chars[i] != '\\' {
                let mut buf = [0u8; 4];
                out.extend_from_slice(chars[i].encode_utf8(&mut buf).as_bytes());
                i += 1;
                continue;
            }
            i += 1;
            if i >= chars.len() {
                out.push(b'\\');
                break;
            }
            match chars[i] {
                'x' => {
                    i += 1;
                    let mut v = 0u32;
                    let mut n = 0;
                    while n < 2 && i < chars.len() {
                        if let Some(d) = chars[i].to_digit(16) {
                            v = v * 16 + d;
                            i += 1;
                            n += 1;
                        } else {
                            break;
                        }
                    }
                    out.push(v as u8);
                }
                'u' => {
                    i += 1;
                    let mut v = 0u32;
                    let mut n = 0;
                    while n < 4 && i < chars.len() {
                        if let Some(d) = chars[i].to_digit(16) {
                            v = v * 16 + d;
                            i += 1;
                            n += 1;
                        } else {
                            break;
                        }
                    }
                    if let Some(c) = char::from_u32(v) {
                        let mut buf = [0u8; 4];
                        out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                    }
                }
                '0'..='7' => {
                    let mut v = 0u32;
                    let mut n = 0;
                    while n < 3 && i < chars.len() {
                        if let Some(d) = chars[i].to_digit(8) {
                            v = v * 8 + d;
                            i += 1;
                            n += 1;
                        } else {
                            break;
                        }
                    }
                    out.push(v as u8);
                }
                'n' => {
                    out.push(b'\n');
                    i += 1;
                }
                'r' => {
                    out.push(b'\r');
                    i += 1;
                }
                't' => {
                    out.push(b'\t');
                    i += 1;
                }
                'a' => {
                    out.push(7);
                    i += 1;
                }
                'b' => {
                    out.push(8);
                    i += 1;
                }
                'f' => {
                    out.push(12);
                    i += 1;
                }
                'v' => {
                    out.push(11);
                    i += 1;
                }
                '\\' => {
                    out.push(b'\\');
                    i += 1;
                }
                other => {
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(other.encode_utf8(&mut buf).as_bytes());
                    i += 1;
                }
            }
        }
        out
    }
}

/// 非内建编码的整串解码：优先 .enc 表（tclsh 同源），再 iconv，最后
/// 字节直映。
fn wide_decode(bytes: &[u8], enc: &str) -> String {
    #[cfg(feature = "std")]
    if let Some(t) = table::load(enc) {
        return t.decode(bytes);
    }
    #[cfg(all(unix, feature = "iconv"))]
    {
        iconv_decode(bytes, enc)
    }
    #[cfg(not(all(unix, feature = "iconv")))]
    {
        bytes.iter().map(|&b| b as char).collect()
    }
}

fn wide_encode(text: &str, enc: &str, emit_init: bool) -> Vec<u8> {
    #[cfg(feature = "std")]
    if let Some(t) = table::load(enc) {
        return t.encode(text, emit_init);
    }
    #[cfg(all(unix, feature = "iconv"))]
    {
        iconv_encode(text, enc)
    }
    #[cfg(not(all(unix, feature = "iconv")))]
    {
        text.as_bytes().to_vec()
    }
}

/// 增量解码一步（通道用）：优先 .enc 表（含 iso2022 转义状态），再
/// iconv。`state` 仅转义编码使用（调用方持久化）。
pub fn decode_step(bytes: &[u8], enc: &str, state: &mut u32) -> Option<(String, usize)> {
    // 16/32 位族 + cesu-8：builtin 直实现（wasm 无 iconv 也同形）——
    // 只消费完整单元，残缺尾留给下一读。
    match enc {
        "unicode" | "utf-16" | "utf-16le" | "utf-16be" | "ucs-2" | "ucs-2le" | "ucs-2be"
        | "utf-32" | "utf-32le" | "utf-32be" => return decode_step_16_32(bytes, enc),
        "cesu-8" => return decode_step_cesu8(bytes),
        _ => {}
    }
    #[cfg(feature = "std")]
    if let Some(t) = table::load(enc) {
        return t.decode_step(bytes, state);
    }
    #[cfg(all(unix, feature = "iconv"))]
    {
        let _ = state;
        iconv_decode_step(bytes, enc)
    }
    #[cfg(not(all(unix, feature = "iconv")))]
    {
        let _ = state;
        if bytes.is_empty() {
            None
        } else {
            Some(((bytes[0] as char).to_string(), 1))
        }
    }
}

/// 通道 `-profile strict` 的增量解码：表编码先判废（首个非法序列 →
/// Err）。utf-8/ascii 的判废在通道层已有快判；16/32 位族按 builtin
/// 解码（其非法面由通道 flush/strict 面收束）。
pub fn decode_step_strict(
    bytes: &[u8],
    enc: &str,
    state: &mut u32,
) -> Result<Option<(String, usize)>, ()> {
    #[cfg(feature = "std")]
    if let Some(codec) = table::load(enc) {
        if let table::Codec::Table(t) = &*codec {
            if t.first_invalid(bytes).is_some() {
                return Err(());
            }
        }
        return Ok(codec.decode_step(bytes, state));
    }
    Ok(decode_step(bytes, enc, state))
}

/// 设置 .enc 表搜索目录（`encoding dirs` 设置时调用；std 构建）。
pub fn set_table_dirs(list: &[String]) {
    #[cfg(feature = "std")]
    table::set_dirs(list);
    #[cfg(not(feature = "std"))]
    let _ = list;
}

/// 16/32 位族的通道增量解码：只消费完整单元，残缺尾（1/2/3 字节）
/// 不消费、留待下一读；本步无可解字符返回 None。
fn decode_step_16_32(bytes: &[u8], enc: &str) -> Option<(String, usize)> {
    let be = matches!(enc, "utf-16be" | "ucs-2be" | "utf-32be");
    let size = if enc.starts_with("utf-32") { 4 } else { 2 };
    let pairs = matches!(enc, "unicode" | "utf-16" | "utf-16le" | "utf-16be");
    let n = bytes.len() / size;
    if n == 0 {
        return None;
    }
    // 代理对首半不完整时高代理单元先不解（留待配对字节）。
    let mut units = n;
    if pairs && size == 2 {
        let last = unit16(bytes, (units - 1) * 2, be);
        if (0xD800..0xDC00).contains(&last) {
            units -= 1;
        }
    }
    if units == 0 {
        return None;
    }
    let consumed = units * size;
    let text = match enc {
        "utf-32" | "utf-32le" => decode_utf32_any(&bytes[..consumed], false, false),
        "utf-32be" => decode_utf32_any(&bytes[..consumed], true, false),
        "ucs-2" | "ucs-2le" => decode_ucs2_any(&bytes[..consumed], false, false),
        "ucs-2be" => decode_ucs2_any(&bytes[..consumed], true, false),
        _ => decode_utf16_any(&bytes[..consumed], be, false),
    };
    let text = text.unwrap_or_default();
    if text.is_empty() {
        None
    } else {
        Some((text, consumed))
    }
}

/// cesu-8 的通道增量解码：逐序列消费，残缺尾不消费。
fn decode_step_cesu8(bytes: &[u8]) -> Option<(String, usize)> {
    if bytes.is_empty() {
        return None;
    }
    let mut consumed = 0usize;
    while consumed < bytes.len() {
        let b = bytes[consumed];
        let need = if b < 0x80 {
            1
        } else if b < 0xE0 {
            2
        } else if b < 0xF0 {
            3
        } else {
            1
        };
        if consumed + need > bytes.len() {
            break;
        }
        // 3 字节序列里的孤高代理半：若后随还有低代理半的完整序列，
        // 一并消费（6 字节）；否则先消费 3 字节（宽松替换面）。
        let take = if b == 0xED
            && need == 3
            && consumed + 6 <= bytes.len()
            && (0xA0..=0xBF).contains(&bytes[consumed + 1])
            && bytes[consumed + 3] == 0xED
            && (0xB0..=0xBF).contains(&bytes[consumed + 4])
        {
            6
        } else {
            need
        };
        consumed += take;
    }
    if consumed == 0 {
        return None;
    }
    let text = decode_cesu8(&bytes[..consumed], false).unwrap_or_default();
    if text.is_empty() {
        None
    } else {
        Some((text, consumed))
    }
}

/// 字节串 → 字符（通道层宽松面：非法序列替换 U+FFFD；命令层走
/// `decode_checked`）。
pub fn decode(bytes: &[u8], enc: &str) -> String {
    match enc {
        "utf-8" => decode_tcl_utf8(bytes),
        "ascii" | "iso8859-1" | "identity" | "binary" => bytes.iter().map(|&b| b as char).collect(),
        // 16/32 位族：宽松面（oracle 通道层同形；命令层走 checked）。
        "unicode" | "utf-16" | "utf-16le" => {
            decode_utf16_any(bytes, false, false).unwrap_or_default()
        }
        "utf-16be" => decode_utf16_any(bytes, true, false).unwrap_or_default(),
        "ucs-2" | "ucs-2le" => decode_ucs2_any(bytes, false, false).unwrap_or_default(),
        "utf-32" | "utf-32le" => decode_utf32_any(bytes, false, false).unwrap_or_default(),
        "utf-32be" => decode_utf32_any(bytes, true, false).unwrap_or_default(),
        "cesu-8" => decode_cesu8(bytes, false).unwrap_or_default(),
        _ => wide_decode(bytes, enc),
    }
}

/// 字符 → 字节（输出按"每字节一个字符"的 Tcl 字符串约定返回）。
pub fn encode(text: &str, enc: &str) -> Vec<u8> {
    match enc {
        "utf-8" => encode_utf8_external(text),
        "ascii" => text
            .chars()
            .map(|c| {
                if rtcl_unicode::internal_to_external_cp(c) < 128 {
                    c as u8
                } else {
                    b'?'
                }
            })
            .collect(),
        "iso8859-1" => text
            .chars()
            .map(|c| {
                let u = rtcl_unicode::internal_to_external_cp(c);
                if u < 256 {
                    u as u8
                } else {
                    b'?'
                }
            })
            .collect(),
        "identity" => encode_utf8_external(text),
        "binary" => text
            .chars()
            .map(|c| (rtcl_unicode::internal_to_external_cp(c) & 0xFF) as u8)
            .collect(),
        // unicode = utf-16le（9.1 钉形：>U+FFFF 出代理对，不再 U+FFFD
        // 替换——oracle u-emoji 实测 3dd800de）。
        "unicode" | "utf-16" | "utf-16le" => encode_utf16_any(text, false),
        "utf-16be" => encode_utf16_any(text, true),
        "ucs-2" | "ucs-2le" => encode_ucs2_any(text, false, false).unwrap_or_default(),
        "ucs-2be" => encode_ucs2_any(text, true, false).unwrap_or_default(),
        "utf-32" | "utf-32le" => encode_utf32_any(text, false),
        "utf-32be" => encode_utf32_any(text, true),
        "cesu-8" => encode_cesu8(text),
        _ => wide_encode(text, enc, true),
    }
}

/// strict 写面的可编码检查：返回首个**不可编码**字符的字节偏位
/// （tclEncoding.c strict profile 的 TCL_CONVERT_UNKNOWN 律——write
/// 阶段机在其前编码前缀、报 EILSEQ）。utf-8/identity/binary/16/32 位
/// 族按域；ascii/iso8859-1 按域；表编码按 from 表命中（miss =
/// fallback 字节位）。
///
/// 孤立代理桥区字符（E000..E7FF = U+D800..U+DFFF 的内部平移）在**除
/// cesu-8 外全部面**非法——oracle strict 通道写 EILSEQ（g2 钉形
/// 2026-12-14：utf-8/utf-16 族/ucs-2 族/utf-32 族全同，前缀照写），
/// 与 `encoding convertto` 的桥判废（encode_checked 桥检查）同一律，
/// 单源 [`rtcl_unicode::surrogate_from_internal`]。真实 E000..E7FF PUA
/// 会被误伤——rtcl 内部无法区分桥字符与真 PUA（映射的固有代价，与
/// encode_checked 的既有注释同源）。
pub fn first_unencodable(text: &str, enc: &str) -> Option<usize> {
    let always_ok = |t: &str| -> Option<usize> {
        // 全可编码（None = 无判废位）——统一形便于 match 臂直返。
        let _ = t;
        None
    };
    // 桥字符判废位：首个孤立代理平移字符的字节偏位。
    let bridge = |t: &str| -> Option<usize> {
        t.char_indices()
            .find(|(_, c)| rtcl_unicode::surrogate_from_internal(*c).is_some())
            .map(|(i, _)| i)
    };
    match enc {
        "utf-8" | "identity" => bridge(text),
        // binary：> U+00FF 不可表示（& 0xFF 截断是 replace/tcl8 面——
        // strict 写判废，io-52.10 钉形：koi8-r 读出西里尔 → binary 写
        // 即 EILSEQ）。桥字符 E000 > 0xFF 已被此域覆盖。
        "binary" => text
            .char_indices()
            .find(|(_, c)| (*c as u32) > 0xFF)
            .map(|(i, _)| i),
        "unicode" | "utf-16" | "utf-16le" | "utf-16be" | "utf-32" | "utf-32le" | "utf-32be" => {
            bridge(text)
        }
        // cesu-8：孤立代理合法编码为 3 字节 eda080（oracle
        // encoding-15.19/20 钉形）——唯一放行面。
        "cesu-8" => always_ok(text),
        "ascii" => text
            .char_indices()
            .find(|(_, c)| (*c as u32) >= 128)
            .map(|(i, _)| i),
        "iso8859-1" => text
            .char_indices()
            .find(|(_, c)| (*c as u32) >= 256)
            .map(|(i, _)| i),
        "ucs-2" | "ucs-2le" | "ucs-2be" => text
            .char_indices()
            .find(|(_, c)| {
                (*c as u32) > 0xFFFF || rtcl_unicode::surrogate_from_internal(*c).is_some()
            })
            .map(|(i, _)| i),
        _ => {
            #[cfg(feature = "std")]
            if let Some(codec) = table::load(enc) {
                // 表编码：from 表 miss = fallback 字节位（TableEncoding
                // ::encode 同判）。桥字符不在 from 表 → miss 判废（同
                // oracle：表编码 strict 写孤立代理 EILSEQ，g2 钉形
                // big5 行）。转义编码（iso2022 系）的 strict 写判废位
                // 不在本轮面内（None = 无判废段）。
                if let table::Codec::Table(t) = &*codec {
                    return t.first_unencodable(text);
                }
                return always_ok(text);
            }
            #[allow(unreachable_code)]
            always_ok(text)
        }
    }
}

/// 通道写串（**profile 感知**）：strict 面桥字符已被
/// [`first_unencodable`] 判废断前，直通 [`encode_cont`]；tcl8/replace
/// 面的孤立代理桥字符按 oracle 出字表出码（g2_chan_surrogate_write
/// 探针 2026-12-14 逐字节钉形）：
/// * tcl8：utf-8 → 原半形 CESU 3 字节（D800 → eda080）；utf-16/ucs-2
///   族 → 原半形单元（D800 → 00d8/d800）；utf-32 族 → 原半形 4 字节
///   （0000d800）；其余面保持 fallback（'?' / 表 miss → 3f）。
/// * replace：utf-8 → EF BF BD（U+FFFD）；utf-16 族 → FFFD 单元；
///   utf-32 族 → FFFD 4 字节；**ucs-2 族出原半形单元**（oracle
///   replace ucs-2 = d800 非 fffd 的钉形）；其余面 fallback。
/// * cesu-8：两 profile 恒直通（encode_cesu8 已按桥映射出 eda080）。
pub fn encode_cont_prof(text: &str, enc: &str, emit_init: bool, profile: &str) -> Vec<u8> {
    if profile == "strict" {
        return encode_cont(text, enc, emit_init);
    }
    // 需要桥字符出码特化的面只有 utf-8/16/32/ucs-2 四族（无编码器状态，
    // emit_init 不参与）。其余面（cesu-8 的桥映射、ascii/iso8859-1/
    // binary/表编码的 fallback '?'/3f）整段直通即是 oracle 同形。
    const PROF_FACES: &[&str] = &[
        "utf-8", "identity", "unicode", "utf-16", "utf-16le", "utf-16be", "ucs-2", "ucs-2le",
        "ucs-2be", "utf-32", "utf-32le", "utf-32be",
    ];
    if !PROF_FACES.contains(&enc) {
        return encode_cont(text, enc, emit_init);
    }
    // 快路：无桥字符（常态）。
    if !text
        .chars()
        .any(|c| rtcl_unicode::surrogate_from_internal(c).is_some())
    {
        return encode_cont(text, enc, emit_init);
    }
    let le = |enc: &str| -> bool {
        // 小端名（含无后缀的 unicode/utf-16/utf-32/ucs-2 = LE 钉形）。
        !enc.ends_with("be")
    };
    let bridge_bytes = |c: char| -> Vec<u8> {
        let half = rtcl_unicode::surrogate_from_internal(c).unwrap_or(0xD800) as u16;
        match enc {
            "utf-8" | "identity" => {
                if profile == "tcl8" {
                    vec![
                        0xE0 | (half >> 12) as u8,
                        0x80 | ((half >> 6) & 0x3F) as u8,
                        0x80 | (half & 0x3F) as u8,
                    ]
                } else {
                    vec![0xEF, 0xBF, 0xBD]
                }
            }
            "ucs-2" | "ucs-2le" | "ucs-2be" => {
                // 两 profile 均出原半形单元（oracle replace ucs-2 = d800
                // 非 fffd 的钉形）。
                if le(enc) {
                    vec![half as u8, (half >> 8) as u8]
                } else {
                    vec![(half >> 8) as u8, half as u8]
                }
            }
            "utf-32" | "utf-32le" | "utf-32be" => {
                let v: u32 = if profile == "tcl8" {
                    half as u32
                } else {
                    0xFFFD
                };
                if le(enc) {
                    v.to_le_bytes().to_vec()
                } else {
                    v.to_be_bytes().to_vec()
                }
            }
            // utf-16 族：tcl8 出原半形单元、replace 出 FFFD 单元。
            _ => {
                let u: u16 = if profile == "tcl8" { half } else { 0xFFFD };
                if le(enc) {
                    vec![u as u8, (u >> 8) as u8]
                } else {
                    vec![(u >> 8) as u8, u as u8]
                }
            }
        }
    };
    // 分段编码：桥字符之间夹的非桥段走 encode_cont（这四族无编码器
    // 状态，分段拼接逐字节同整段；emit_init 对四族是空参）；桥字符出
    // profile 字节。
    let mut out = Vec::with_capacity(text.len() * 2);
    let mut seg_start = 0usize;
    for (i, c) in text.char_indices() {
        if rtcl_unicode::surrogate_from_internal(c).is_some() {
            out.extend_from_slice(&encode_cont(&text[seg_start..i], enc, false));
            out.extend_from_slice(&bridge_bytes(c));
            seg_start = i + c.len_utf8();
        }
    }
    out.extend_from_slice(&encode_cont(&text[seg_start..], enc, false));
    out
}

/// 通道写串：`emit_init=false` 时省掉 E 编码的起始转义（tclsh 的
/// channel encoder 只在首次写时发 init；后续写直接延续状态）。
pub fn encode_cont(text: &str, enc: &str, emit_init: bool) -> Vec<u8> {
    match enc {
        "utf-8" => encode_utf8_external(text),
        "ascii" => text
            .chars()
            .map(|c| {
                if rtcl_unicode::internal_to_external_cp(c) < 128 {
                    c as u8
                } else {
                    b'?'
                }
            })
            .collect(),
        "iso8859-1" => text
            .chars()
            .map(|c| {
                let u = rtcl_unicode::internal_to_external_cp(c);
                if u < 256 {
                    u as u8
                } else {
                    b'?'
                }
            })
            .collect(),
        "identity" => encode_utf8_external(text),
        "binary" => text
            .chars()
            .map(|c| (rtcl_unicode::internal_to_external_cp(c) & 0xFF) as u8)
            .collect(),
        // unicode = utf-16le（9.1 钉形：代理对）。
        "unicode" | "utf-16" | "utf-16le" => encode_utf16_any(text, false),
        "utf-16be" => encode_utf16_any(text, true),
        "ucs-2" | "ucs-2le" => encode_ucs2_any(text, false, false).unwrap_or_default(),
        "ucs-2be" => encode_ucs2_any(text, true, false).unwrap_or_default(),
        "utf-32" | "utf-32le" => encode_utf32_any(text, false),
        "utf-32be" => encode_utf32_any(text, true),
        "cesu-8" => encode_cesu8(text),
        _ => wide_encode(text, enc, emit_init),
    }
}

/// Tcl 的 modified-UTF-8 解码：无效/截断字节逐个按字节值出字符。
fn decode_tcl_utf8(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        match std::str::from_utf8(&bytes[i..]) {
            Ok(s) => {
                if s.chars().any(|c| (0xE000..0xE800).contains(&(c as u32))) {
                    for c in s.chars() {
                        out.push(rtcl_unicode::surrogate_to_internal(c as u32));
                    }
                } else {
                    out.push_str(s);
                }
                break;
            }
            Err(e) => {
                let valid = e.valid_up_to();
                if valid > 0 {
                    // SAFETY: from_utf8 已确认前缀合法。
                    out.push_str(unsafe { std::str::from_utf8_unchecked(&bytes[i..i + valid]) });
                    i += valid;
                }
                if e.error_len().is_some() {
                    out.push(bytes[i] as char);
                    i += 1;
                } else {
                    // 截断尾：剩余字节逐个按字节值出字符。
                    for &b in &bytes[i..] {
                        out.push(b as char);
                    }
                    break;
                }
            }
        }
    }
    out
}

/// 单字节编码的"逐字节出字符"集合（通道解码走直映路径）。
pub fn is_single_byte(enc: &str) -> bool {
    matches!(enc, "ascii" | "iso8859-1" | "identity" | "binary")
}

// ── iconv 后端（libc）────────────────────────────────────────────────

/// Tcl 名 → iconv 名（其余同名直接交给 iconv 的别名表）。
#[cfg(all(unix, feature = "iconv"))]
fn iconv_name(enc: &str) -> &str {
    match enc {
        "shiftjis" => "SHIFT_JIS",
        "iso2022-jp" => "ISO-2022-JP",
        "iso2022-kr" => "ISO-2022-KR",
        "iso2022" => "ISO-2022-JP",
        "unicode" => "UCS-2LE",
        "macRoman" => "MACINTOSH",
        "macCentEuro" => "MAC-CENTRALEUROPE",
        "macCyrillic" => "MAC-CYRILLIC",
        "euc-cn" => "EUC-CN",
        "gb2312-raw" => "GB2312",
        "ebcdic" => "EBCDIC-US",
        "tis-620" => "TIS-620",
        "identity" => "ISO-8859-1",
        other => other,
    }
}

#[cfg(all(unix, feature = "iconv"))]
mod iconv_ffi {
    use std::ffi::CString;
    use std::os::raw::{c_char, c_int, c_void};

    extern "C" {
        fn iconv_open(tocode: *const c_char, fromcode: *const c_char) -> *mut c_void;
        fn iconv(
            cd: *mut c_void,
            inbuf: *mut *mut c_char,
            inbytesleft: *mut usize,
            outbuf: *mut *mut c_char,
            outbytesleft: *mut usize,
        ) -> usize;
        fn iconv_close(cd: *mut c_void) -> c_int;
    }

    /// 一次转换。返回 (输出字节, 已消费输入字节, 是否在末尾遇到不完整序列)。
    /// EILSEQ（非法序列）处停止，由调用方以"字节值字符"继续。
    pub fn convert(input: &[u8], from: &str, to: &str) -> Option<(Vec<u8>, usize, bool)> {
        let from_c = CString::new(from).ok()?;
        let to_c = CString::new(to).ok()?;
        unsafe {
            let cd = iconv_open(to_c.as_ptr(), from_c.as_ptr());
            if cd as isize == -1 {
                return None;
            }
            let mut out: Vec<u8> = Vec::with_capacity(input.len() * 2 + 16);
            let mut in_off = 0usize;
            let mut incomplete = false;
            loop {
                let mut in_ptr = input[in_off..].as_ptr() as *mut c_char;
                let mut in_left = input.len() - in_off;
                if out.capacity() - out.len() < 8 {
                    out.reserve(out.capacity().max(16));
                }
                let spare = out.capacity() - out.len();
                let mut out_ptr = out.as_mut_ptr().add(out.len()) as *mut c_char;
                let mut out_left = spare;
                let r = iconv(cd, &mut in_ptr, &mut in_left, &mut out_ptr, &mut out_left);
                let produced = spare - out_left;
                out.set_len(out.len() + produced);
                in_off = input.len() - in_left;
                if r != usize::MAX {
                    break;
                }
                let err = std::io::Error::last_os_error();
                match err.raw_os_error() {
                    Some(22) => {
                        // EINVAL：末尾不完整序列。
                        incomplete = true;
                        break;
                    }
                    Some(7) => {
                        // E2BIG：扩容后继续。
                        continue;
                    }
                    Some(84) => break, // EILSEQ：交给调用方跳过
                    _ => break,
                }
            }
            iconv_close(cd);
            Some((out, in_off, incomplete))
        }
    }
}

/// 增量解码一步（通道用）：返回 (本次解出的文本, 消费的输入字节数)。
/// `None` = 输入还是不完整序列，需要继续读。
#[cfg(all(unix, feature = "iconv"))]
pub fn iconv_decode_step(bytes: &[u8], enc: &str) -> Option<(String, usize)> {
    if bytes.is_empty() {
        return None;
    }
    let from = iconv_name(enc);
    match iconv_ffi::convert(bytes, from, "UTF-8") {
        None => Some(((bytes[0] as char).to_string(), 1)),
        Some((produced, consumed, incomplete)) => {
            if consumed == 0 && produced.is_empty() && incomplete {
                return None;
            }
            if consumed == 0 {
                // 非法首字节：按字节值出字符并消费一个字节。
                return Some(((bytes[0] as char).to_string(), 1));
            }
            Some((String::from_utf8_lossy(&produced).into_owned(), consumed))
        }
    }
}

/// 解码：iconv 到 UTF-8；非法字节按字节值出字符继续；末尾不完整序列
/// 的剩余字节同样按字节值出字符（Tcl 的字节直映约定）。
#[cfg(all(unix, feature = "iconv"))]
fn iconv_decode(bytes: &[u8], enc: &str) -> String {
    let from = iconv_name(enc);
    let mut out = String::new();
    let mut off = 0usize;
    while off < bytes.len() {
        match iconv_ffi::convert(&bytes[off..], from, "UTF-8") {
            None => {
                // iconv 不认识：按字节直映兜底（诊断面；见台账残差）。
                return bytes.iter().map(|&b| b as char).collect();
            }
            Some((produced, consumed, incomplete)) => {
                out.push_str(&String::from_utf8_lossy(&produced));
                off += consumed;
                if incomplete || (consumed == 0 && produced.is_empty()) {
                    // 剩余（不完整/非法）字节按字节值出字符。
                    out.push(bytes[off] as char);
                    off += 1;
                }
            }
        }
    }
    out
}

/// 编码：逐字符转换；不可编码字符 → `?` 继续（状态保持在同一 iconv 句柄
/// 由整串调用承担——失败时退回逐字符）。
#[cfg(all(unix, feature = "iconv"))]
fn iconv_encode(text: &str, enc: &str) -> Vec<u8> {
    let to = iconv_name(enc);
    match iconv_ffi::convert(text.as_bytes(), "UTF-8", to) {
        Some((produced, consumed, incomplete)) if consumed == text.len() && !incomplete => {
            // ISO-2022-JP：tclsh 在结尾补 ASCII 复位序列 ESC ( B（iconv
            // 的一次转换不收尾），否则后续字节会按 JIS 状态解释。
            let mut out = produced;
            if matches!(enc, "iso2022-jp" | "iso2022") && !out.is_empty() {
                out.extend_from_slice(b"\x1b(B");
            }
            out
        }
        _ => {
            // 慢路径：逐字符（ISO-2022 等有状态编码会在每字符重置状态，
            // 结果仍可解码，字节序列与 tclsh 可能不同——台账残差）。
            let mut out = Vec::new();
            for c in text.chars() {
                let mut buf = [0u8; 4];
                let s = c.encode_utf8(&mut buf);
                match iconv_ffi::convert(s.as_bytes(), "UTF-8", to) {
                    Some((produced, consumed, incomplete))
                        if consumed == s.len() && !incomplete =>
                    {
                        out.extend_from_slice(&produced)
                    }
                    _ => out.push(b'?'),
                }
            }
            out
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn first_unencodable_bridge_char_faces() {
        // g2 钉形（oracle 通道 strict 写 2026-12-14）：桥字符（孤立代理
        // 内部平移 E000）在除 cesu-8 外全部面判废，位次 = 桥字符字节位。
        let text = "A\u{F0000}B";
        assert_eq!(first_unencodable(text, "utf-8"), Some(1));
        assert_eq!(first_unencodable(text, "utf-16le"), Some(1));
        assert_eq!(first_unencodable(text, "utf-16be"), Some(1));
        assert_eq!(first_unencodable(text, "utf-32be"), Some(1));
        assert_eq!(first_unencodable(text, "ucs-2"), Some(1));
        // cesu-8 唯一放行；纯 ASCII/星形无判废位。
        assert_eq!(first_unencodable(text, "cesu-8"), None);
        assert_eq!(first_unencodable("\u{1F600}", "utf-8"), None);
        assert_eq!(first_unencodable("A", "utf-8"), None);
        // ucs-2 组合：桥在前出桥位、星形在前出星形位。
        assert_eq!(first_unencodable("\u{1F600}\u{F0000}", "ucs-2be"), Some(0));
    }

    #[test]
    fn encode_cont_prof_bridge_byte_forms() {
        // oracle 出字表（g2_chan_surrogate_write 2026-12-14 逐字节）。
        let br = "\u{F0000}"; // 桥字符（D800）
        assert_eq!(encode_cont_prof(br, "utf-8", true, "tcl8"), b"\xed\xa0\x80");
        assert_eq!(
            encode_cont_prof(br, "utf-8", true, "replace"),
            b"\xef\xbf\xbd"
        );
        assert_eq!(encode_cont_prof(br, "utf-16le", true, "tcl8"), b"\x00\xd8");
        assert_eq!(
            encode_cont_prof(br, "utf-16be", true, "replace"),
            b"\xff\xfd"
        );
        assert_eq!(encode_cont_prof(br, "ucs-2be", true, "tcl8"), b"\xd8\x00");
        assert_eq!(
            encode_cont_prof(br, "ucs-2be", true, "replace"),
            b"\xd8\x00"
        );
        assert_eq!(
            encode_cont_prof(br, "ucs-2le", true, "replace"),
            b"\x00\xd8"
        );
        assert_eq!(
            encode_cont_prof(br, "utf-32be", true, "tcl8"),
            b"\x00\x00\xd8\x00"
        );
        assert_eq!(
            encode_cont_prof(br, "utf-32be", true, "replace"),
            b"\x00\x00\xff\xfd"
        );
        assert_eq!(
            encode_cont_prof(br, "utf-32le", true, "replace"),
            b"\xfd\xff\x00\x00"
        );
        // 成对半形：逐字符出字不成对（utf-16 tcl8 = 3dd800de、utf-8
        // tcl8 = eda0bd edb880、replace 各一份 fffd）。
        let pair = "\u{F003D}\u{F0600}";
        assert_eq!(
            encode_cont_prof(pair, "utf-16", true, "tcl8"),
            b"\x3d\xd8\x00\xde"
        );
        assert_eq!(
            encode_cont_prof(pair, "utf-8", true, "tcl8"),
            b"\xed\xa0\xbd\xed\xb8\x80"
        );
        assert_eq!(
            encode_cont_prof(pair, "utf-8", true, "replace"),
            b"\xef\xbf\xbd\xef\xbf\xbd"
        );
        // 非桥内容 strict/tcl8/replace 全同星形形（utf-16 = 代理对）。
        let astral = "\u{1F600}";
        for p in ["strict", "tcl8", "replace"] {
            assert_eq!(
                encode_cont_prof(astral, "utf-8", true, p),
                b"\xf0\x9f\x98\x80"
            );
            assert_eq!(
                encode_cont_prof(astral, "utf-16", true, p),
                b"\x3d\xd8\x00\xde"
            );
        }
        // 混合段：前缀 A + 桥 + B 分段拼接同整段。
        assert_eq!(
            encode_cont_prof("A\u{F0000}B", "utf-8", true, "tcl8"),
            b"A\xed\xa0\x80B"
        );
    }

    use super::*;

    #[test]
    fn names_are_the_tcl_9_1_table() {
        assert_eq!(NAMES.len(), 95);
        // oracle 9.1 逐字实测顺序（2026-12-04 本仓 oracle 构建重排；
        // 首尾 + 新族锚点）。
        assert_eq!(NAMES[0], "cp860");
        assert_eq!(NAMES[1], "cp861");
        assert_eq!(NAMES[4], "cp864");
        assert_eq!(NAMES[5], "tis-620");
        assert_eq!(NAMES[8], "gb12345");
        assert_eq!(NAMES[10], "utf-32be");
        assert_eq!(NAMES[23], "utf-16");
        assert_eq!(NAMES[51], "ucs-2");
        assert_eq!(NAMES[52], "cesu-8");
        assert_eq!(NAMES[64], "utf-16le");
        assert_eq!(NAMES[84], "ucs-2le");
        assert_eq!(NAMES[85], "cp1258");
        assert_eq!(NAMES[86], "cns11643");
        assert_eq!(NAMES[93], "unicode");
        assert_eq!(NAMES[94], "cp857");
        // 9.1 起 identity 移出命令面；binary 仅通道名。
        assert!(!known("identity"));
        assert!(known("utf-8"));
        assert!(!known("UTF-8")); // Tcl 名大小写敏感
        assert!(known_for_channel("binary"));
        assert!(!known("binary"));
        // 无重名。
        let mut sorted = NAMES.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), 95);
    }

    #[test]
    fn locale_derivation_matches_oracle_matrix() {
        // oracle 2026-12-01 实测矩阵（native）。
        #[cfg(all(not(target_family = "wasm"), feature = "std"))]
        {
            assert_eq!(locale_to_encoding("C"), "iso8859-1");
            assert_eq!(locale_to_encoding("POSIX"), "iso8859-1");
            assert_eq!(locale_to_encoding("C.utf8"), "utf-8");
            assert_eq!(locale_to_encoding("C.UTF-8"), "utf-8");
            assert_eq!(locale_to_encoding("en_US.utf8"), "utf-8");
            assert_eq!(locale_to_encoding("xx_XX.bogus"), "utf-8"); // 未知兜底
            assert_eq!(locale_to_encoding("en_US"), "utf-8");
            assert_eq!(locale_to_encoding("en_US.iso8859-1"), "iso8859-1");
            assert_eq!(locale_to_encoding("ru_RU.KOI8-R"), "koi8-r");
            // 无字符集段且非 C/POSIX：setlocale 会失败 → utf-8 兜底。
            assert_eq!(locale_to_encoding("de_DE@euro"), "utf-8");
        }
        let _ = &NAMES; // wasm/no_std 构建亦编译
    }

    #[test]
    fn wasm_and_nostd_are_utf8_fixed() {
        // wasm / no_std 面：恒 utf-8（硬性要求）。
        #[cfg(any(target_family = "wasm", not(feature = "std")))]
        assert_eq!(initial_system_encoding(), "utf-8");
        let _ = &NAMES;
    }

    #[test]
    fn utf16_family_faces() {
        // oracle 往返钉形（2026-12-01）：无 BOM、代理对、BE/LE 同值。
        let s = "A\u{e9}\u{8a00}\u{1F600}";
        assert_eq!(
            encode_checked(s, "utf-16").unwrap(),
            b"A\x00\xe9\x00\x00\x8a\x3d\xd8\x00\xde"
        );
        assert_eq!(
            encode_checked(s, "utf-16").unwrap(),
            encode_checked(s, "utf-16le").unwrap()
        );
        assert_eq!(
            encode_checked(s, "utf-16be").unwrap(),
            b"\x00A\x00\xe9\x8a\x00\xd8\x3d\xde\x00"
        );
        // unicode == utf-16le（oracle u-emoji 3dd800de）。
        assert_eq!(
            encode_checked("\u{1F600}", "unicode").unwrap(),
            b"\x3d\xd8\x00\xde"
        );
        // 解码往返 + BOM 字节按普通单元（oracle fffb → U+FBFF）。
        assert_eq!(
            decode_checked(&encode_checked(s, "utf-16be").unwrap(), "utf-16be").unwrap(),
            s
        );
        assert_eq!(
            decode_checked(b"\xff\xfbA\x00", "utf-16le").unwrap(),
            "\u{fbff}A"
        );
        // 合法代理对（oracle u16-lone 钉形 3dd800de → 😀）。
        assert_eq!(
            decode_checked(b"\x3d\xd8\x00\xde", "utf-16le").unwrap(),
            "\u{1F600}"
        );
        // 钉形错误面：孤高代理/奇尾（index + 首字节）。
        assert_eq!(
            decode_checked(b"\x3d\xd8\x00\x41", "utf-16le"),
            Err(ConvError::Byte {
                index: 0,
                byte: 0x3D
            })
        );
        assert_eq!(
            decode_checked(b"A\x00\xe9", "utf-16le"),
            Err(ConvError::Byte {
                index: 2,
                byte: 0xE9
            })
        );
        assert_eq!(
            decode_checked(b"\xd8\x3d\x00\x41", "utf-16be"),
            Err(ConvError::Byte {
                index: 0,
                byte: 0xD8
            })
        );
        assert_eq!(
            decode_checked(b"\x3d\xd8\xde\xd8", "utf-16le"),
            Err(ConvError::Byte {
                index: 0,
                byte: 0x3D
            })
        );
        // 错误消息 oracle 同形。
        assert_eq!(
            decode_checked(b"\x3d\xd8\x00\x41", "utf-16le")
                .unwrap_err()
                .message(),
            "unexpected byte sequence starting at index 0: '\\x3D'"
        );
    }

    #[test]
    fn ucs2_family_faces() {
        // ucs-2（无后缀 = 小端，oracle 钉形 日本 → e5652c67）/ucs-2le/
        // ucs-2be（大端）：仅 BMP；>U+FFFF 编码报 oracle 钉形。
        assert_eq!(encode_checked("\u{8a00}", "ucs-2").unwrap(), b"\x00\x8a");
        assert_eq!(encode_checked("\u{8a00}", "ucs-2le").unwrap(), b"\x00\x8a");
        assert_eq!(encode_checked("\u{8a00}", "ucs-2be").unwrap(), b"\x8a\x00");
        assert_eq!(decode_checked(b"\x00\x8a", "ucs-2").unwrap(), "\u{8a00}");
        assert_eq!(decode_checked(b"\x8a\x00", "ucs-2be").unwrap(), "\u{8a00}");
        assert_eq!(
            encode_checked("a\u{1F600}", "ucs-2be"),
            Err(ConvError::Char {
                index: 1,
                ch: 0x1F600
            })
        );
        assert_eq!(
            encode_checked("ab\u{1F600}cd", "ucs-2")
                .unwrap_err()
                .message(),
            "unexpected character at index 2: 'U+01F600'"
        );
        // LE 单元：0x4100 → U+4100（oracle dec-odd 钉形 䄀é）。
        assert_eq!(
            decode_checked(b"\x00\x41\xe9\x00", "ucs-2").unwrap(),
            "\u{4100}\u{e9}"
        );
        assert_eq!(
            decode_checked(b"\x00\x41\xe9", "ucs-2"),
            Err(ConvError::Byte {
                index: 2,
                byte: 0xE9
            })
        );
    }

    #[test]
    fn utf32_family_faces() {
        let s = "A\u{e9}\u{8a00}\u{1F600}";
        assert_eq!(
            encode_checked(s, "utf-32").unwrap(),
            b"A\x00\x00\x00\xe9\x00\x00\x00\x00\x8a\x00\x00\x00\xf6\x01\x00"
        );
        assert_eq!(
            encode_checked(s, "utf-32be").unwrap(),
            b"\x00\x00\x00A\x00\x00\x00\xe9\x00\x00\x8a\x00\x00\x01\xf6\x00"
        );
        assert_eq!(
            decode_checked(
                encode_checked(s, "utf-32le").unwrap().as_slice(),
                "utf-32le"
            )
            .unwrap(),
            s
        );
        // NUL 单元合法；代理码点/越界码点/短尾 = oracle 钉形错误面。
        assert_eq!(
            decode_checked(b"\x00\x00\x00\x00", "utf-32le").unwrap(),
            "\0"
        );
        assert_eq!(
            decode_checked(b"\x00\xd8\x00\x00", "utf-32le"),
            Err(ConvError::Byte {
                index: 0,
                byte: 0x00
            })
        );
        assert_eq!(
            decode_checked(b"\x11\x00\x00\x00", "utf-32be"),
            Err(ConvError::Byte {
                index: 0,
                byte: 0x11
            })
        );
        assert_eq!(
            decode_checked(b"\x00\x00\x00\x41\x00\x00", "utf-32be"),
            Err(ConvError::Byte {
                index: 4,
                byte: 0x00
            })
        );
        assert_eq!(
            decode_checked(b"A\x00\x00\x00\xe9\x00\x00", "utf-32le")
                .unwrap_err()
                .message(),
            "unexpected byte sequence starting at index 4: '\\xE9'"
        );
    }

    #[test]
    fn cesu8_family_faces() {
        // 😀 → eda0bd edb880（oracle 钉形）；4 字节序列拒收。
        assert_eq!(
            encode_checked("\u{1F600}", "cesu-8").unwrap(),
            b"\xed\xa0\xbd\xed\xb8\x80"
        );
        assert_eq!(
            decode_checked(b"\xed\xa0\xbd\xed\xb8\x80", "cesu-8").unwrap(),
            "\u{1F600}"
        );
        assert_eq!(decode_checked(b"\x00", "cesu-8").unwrap(), "\0");
        assert_eq!(encode_checked("\u{0000}", "cesu-8").unwrap(), b"\x00");
        assert_eq!(
            encode_checked("\u{8a00}", "cesu-8").unwrap(),
            b"\xe8\xa8\x80"
        );
        // f0 90 80 80（标准 UTF-8 的 4 字节形）→ index 0 '\xF0'。
        assert_eq!(
            decode_checked(b"\xf0\x90\x80\x80", "cesu-8"),
            Err(ConvError::Byte {
                index: 0,
                byte: 0xF0
            })
        );
        // 截断（eda0）→ index 0 '\xED'；孤高代理后随 A → index 3 '\x41'。
        assert_eq!(
            decode_checked(b"\xed\xa0", "cesu-8"),
            Err(ConvError::Byte {
                index: 0,
                byte: 0xED
            })
        );
        assert_eq!(
            decode_checked(b"\xed\xa0\xbd\x41", "cesu-8"),
            Err(ConvError::Byte {
                index: 3,
                byte: 0x41
            })
        );
    }

    #[test]
    fn ascii_iso8859_strict_faces() {
        // 9.1 严格面（oracle 钉形）：ascii/iso8859-1 编码越域报错；
        // ascii 解码 >0x7F 报错；iso8859-1 解码全域合法。
        assert_eq!(
            encode_checked("\u{e9}", "ascii"),
            Err(ConvError::Char { index: 0, ch: 0xE9 })
        );
        assert_eq!(
            encode_checked("\u{8a00}", "ascii").unwrap_err().message(),
            "unexpected character at index 0: 'U+008A00'"
        );
        assert_eq!(
            encode_checked("\u{100}", "iso8859-1"),
            Err(ConvError::Char {
                index: 0,
                ch: 0x100
            })
        );
        assert_eq!(
            decode_checked(b"\xe9", "ascii"),
            Err(ConvError::Byte {
                index: 0,
                byte: 0xE9
            })
        );
        assert_eq!(decode_checked(b"\xe9", "iso8859-1").unwrap(), "\u{e9}");
        // 通道层宽松面不变：替换 ?。
        assert_eq!(encode("\u{e9}", "ascii"), b"?");
    }

    #[test]
    fn decode_step_new_family_buffers_partial() {
        // 增量解码：残缺尾不消费。
        let mut state = 0u32;
        assert_eq!(decode_step(b"\x3d\xd8", "utf-16le", &mut state), None);
        assert_eq!(
            decode_step(b"\x3d\xd8\x00\xde", "utf-16le", &mut state),
            Some(("\u{1F600}".to_string(), 4))
        );
        // 孤高代理在单元级缓冲：末单元为高代理时不消费。
        // 孤高代理在单元级缓冲：可解前缀先出（"A"），高代理单元留待
        // 配对字节。
        assert_eq!(
            decode_step(b"A\x00\x3d\xd8", "utf-16le", &mut state),
            Some(("A".to_string(), 2))
        );
        assert_eq!(
            decode_step(b"\x41\x00", "ucs-2be", &mut state),
            Some(("\u{4100}".to_string(), 2))
        );
        assert_eq!(decode_step(b"\x41", "ucs-2be", &mut state), None);
    }

    #[test]
    fn utf8_command_face_strict() {
        // 9.1 命令面 = 标准 UTF-8 严格校验（oracle 钉形逐字）。
        assert_eq!(
            decode_checked(b"\xff", "utf-8"),
            Err(ConvError::Byte {
                index: 0,
                byte: 0xFF
            })
        );
        assert_eq!(
            decode_checked(b"A\xe9", "utf-8"),
            Err(ConvError::Byte {
                index: 1,
                byte: 0xE9
            })
        );
        assert_eq!(
            decode_checked(b"\xe8\xa8", "utf-8"),
            Err(ConvError::Byte {
                index: 0,
                byte: 0xE8
            })
        );
        // modified-NUL（c0 80）/代理形（eda0bd）/5 字节形/越长全拒。
        assert_eq!(
            decode_checked(b"\xc0\x80", "utf-8"),
            Err(ConvError::Byte {
                index: 0,
                byte: 0xC0
            })
        );
        assert_eq!(
            decode_checked(b"\xed\xa0\xbd", "utf-8"),
            Err(ConvError::Byte {
                index: 0,
                byte: 0xED
            })
        );
        assert_eq!(
            decode_checked(b"\xf8\x80\x80\x80\x80", "utf-8"),
            Err(ConvError::Byte {
                index: 0,
                byte: 0xF8
            })
        );
        assert_eq!(
            decode_checked(b"\xc1\x94", "utf-8"),
            Err(ConvError::Byte {
                index: 0,
                byte: 0xC1
            })
        );
        // 合法形照常（含 😀 四字节、NUL 一字节）。
        assert_eq!(
            decode_checked(b"\xf0\x9f\x98\x80", "utf-8").unwrap(),
            "\u{1F600}"
        );
        assert_eq!(decode_checked(b"A\x00", "utf-8").unwrap(), "A\0");
        // 错形消息逐字。
        assert_eq!(
            decode_checked(b"\xff", "utf-8").unwrap_err().message(),
            "unexpected byte sequence starting at index 0: '\\xFF'"
        );
        // 通道/内部面仍是 modified-UTF-8 宽松替换（\xff → U+00FF）。
        assert_eq!(decode(b"\xff", "utf-8"), "\u{ff}");
    }

    #[test]
    fn conv_error_code_shape() {
        assert_eq!(
            ConvError::Byte {
                index: 2,
                byte: 0xE9
            }
            .error_code(),
            "TCL ENCODING ILLEGALSEQUENCE 2"
        );
        assert_eq!(
            ConvError::Char {
                index: 1,
                ch: 0x1F600
            }
            .message(),
            "unexpected character at index 1: 'U+01F600'"
        );
    }

    #[cfg(all(unix, feature = "iconv"))]
    #[test]
    fn iconv_backend_converts_wide_encodings() {
        assert!(ICONV_BACKEND);
        assert_eq!(decode(b"\x82\xa0", "shiftjis"), "あ");
        assert_eq!(encode("あ", "shiftjis"), b"\x82\xa0");
    }

    #[cfg(not(all(unix, feature = "iconv")))]
    #[test]
    fn missing_iconv_uses_table_or_byte_pass_through() {
        assert!(!ICONV_BACKEND);
        // std 构建 + encoding 目录可用时，.enc 表后端与 iconv 无关地
        // 保持精确；无文件系统（wasm/no_std）才退回字节直映。
        let dec = decode(b"\x82\xa0", "shiftjis");
        assert!(dec == "あ" || dec == "\u{82}\u{a0}", "got {dec:?}");
        let enc = encode("あ", "shiftjis");
        assert!(enc == b"\x82\xa0" || enc == "あ".as_bytes(), "got {enc:?}");
    }
}
