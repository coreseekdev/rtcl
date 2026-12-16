//! Unicode 规范化（NFC/NFD/NFKC/NFKD）——`unicode tonf*` 的数据与算
//! 法面。表经 Python unicodedata 16 生成（对拍 oracle 9.1 钉形验证）；
//! Hangul 按标准算法式分解/组合。

use crate::normalize_tables::{CCC, COMPOSE, DECOMP_NFD, DECOMP_NFKD};

/// Hangul 常数（UAX #15）。
const S_BASE: u32 = 0xAC00;
const L_BASE: u32 = 0x1100;
const V_BASE: u32 = 0x1161;
const T_BASE: u32 = 0x11A7;
const L_COUNT: u32 = 19;
const V_COUNT: u32 = 21;
const T_COUNT: u32 = 28;
const N_COUNT: u32 = V_COUNT * T_COUNT;
const S_COUNT: u32 = L_COUNT * N_COUNT;

fn binary_get<'a>(table: &'a [(u32, &'a str)], cp: u32) -> Option<&'a str> {
    table
        .binary_search_by_key(&cp, |e| e.0)
        .ok()
        .map(|i| table[i].1)
}

fn ccc_of(cp: u32) -> u8 {
    CCC.binary_search_by_key(&cp, |e| e.0)
        .ok()
        .map(|i| CCC[i].1)
        .unwrap_or(0)
}

/// 递归分解（Hangul 算法式 + 表驱动；compat = NFKD/NFKC 面）。
fn decompose_char(c: char, compat: bool, out: &mut Vec<char>) {
    let cp = c as u32;
    // Hangul syllable → LV + T
    if (S_BASE..S_BASE + S_COUNT).contains(&cp) {
        let s_index = cp - S_BASE;
        let l = L_BASE + s_index / N_COUNT;
        let v = V_BASE + (s_index % N_COUNT) / T_COUNT;
        let t = T_BASE + s_index % T_COUNT;
        out.push(char::from_u32(l).unwrap());
        out.push(char::from_u32(v).unwrap());
        if t != T_BASE {
            out.push(char::from_u32(t).unwrap());
        }
        return;
    }
    // NFKD table holds only compatibility differences; every other
    // canonical decomposition still lives in DECOMP_NFD, so try the
    // compatibility table first and fall back to the canonical one.
    let found = if compat {
        binary_get(DECOMP_NFKD, cp).or_else(|| binary_get(DECOMP_NFD, cp))
    } else {
        binary_get(DECOMP_NFD, cp)
    };
    if let Some(d) = found {
        for dc in d.chars() {
            decompose_char(dc, compat, out);
        }
    } else {
        out.push(c);
    }
}

/// canonical ordering：组合类非降稳定重排（每段 starter 起点不动）。
fn canonical_order(s: &mut [char]) {
    let n = s.len();
    if n < 2 {
        return;
    }
    let mut i = 1;
    while i < n {
        let cc = ccc_of(s[i] as u32);
        if cc != 0 {
            let mut j = i;
            while j > 0 {
                let prev = ccc_of(s[j - 1] as u32);
                if prev <= cc {
                    break;
                }
                s.swap(j - 1, j);
                j -= 1;
            }
        }
        i += 1;
    }
}

/// 规范组合（标准算法：starter 聚合 + blocked 判定 + Hangul 算法式
/// 组合；组合表已滤排除项）。
fn compose(s: Vec<char>) -> String {
    let mut out: Vec<char> = Vec::with_capacity(s.len());
    if s.is_empty() {
        return String::new();
    }
    out.push(s[0]);
    let mut starter_char = s[0];
    let mut starter_pos = 0usize;
    let mut last_class = ccc_of(s[0] as u32);
    for &c in &s[1..] {
        let cp = c as u32;
        let cc = ccc_of(cp);
        // Hangul 算法式组合（L+V、LV+T）——同样受 blocked 规则约束：
        // 起始 L 与 V 之间夹有非零组合类字符（如 0334）时不得跨过它
        // 组合（V/T 的 CCC=0，阻塞判据即 last_class == 0）。
        let l_range = L_BASE..L_BASE + L_COUNT;
        let v_range = V_BASE..V_BASE + V_COUNT;
        let s_range = S_BASE..S_BASE + S_COUNT;
        let last_cp = starter_char as u32;
        let hangul_unblocked = last_class == 0 || last_class < cc;
        let composed_hangul: Option<char> =
            if hangul_unblocked && l_range.contains(&last_cp) && v_range.contains(&cp) {
                let s_index = (last_cp - L_BASE) * V_COUNT + (cp - V_BASE);
                char::from_u32(S_BASE + s_index * T_COUNT)
            } else if hangul_unblocked
                && s_range.contains(&last_cp)
                && (last_cp - S_BASE) % T_COUNT == 0
                && (T_BASE + 1..T_BASE + T_COUNT).contains(&cp)
            {
                Some(char::from_u32(last_cp + (cp - T_BASE)).unwrap())
            } else {
                None
            };
        if let Some(h) = composed_hangul {
            out[starter_pos] = h;
            starter_char = h;
            continue;
        }
        let pair = COMPOSE
            .binary_search_by(|&(a, b, _)| (a, b).cmp(&(starter_char as u32, cp)))
            .ok()
            .map(|i| COMPOSE[i].2);
        match pair {
            Some(composed) if last_class < cc || last_class == 0 => {
                out[starter_pos] = char::from_u32(composed).unwrap();
                starter_char = char::from_u32(composed).unwrap();
                continue;
            }
            _ => {}
        }
        if cc == 0 {
            starter_pos = out.len();
            starter_char = c;
        }
        last_class = cc;
        out.push(c);
    }
    out.into_iter().collect()
}

/// 归一化入口：`unicode tonf<N>` 四形态。
pub fn normalize(s: &str, form: NormalizeForm) -> String {
    if s.is_ascii() {
        return s.to_string();
    }
    // Single code point with no decomposition for the requested form is
    // already canonical/compatibility-normalized (Hangul excluded).
    {
        let mut it = s.chars();
        if let (Some(c), None) = (it.next(), it.next()) {
            let cp = c as u32;
            let hangul = (S_BASE..S_BASE + S_COUNT).contains(&cp);
            if !hangul {
                let decomposed = match form {
                    NormalizeForm::Nfc | NormalizeForm::Nfd => binary_get(DECOMP_NFD, cp).is_some(),
                    NormalizeForm::Nfkc | NormalizeForm::Nfkd => {
                        binary_get(DECOMP_NFD, cp).is_some()
                            || binary_get(DECOMP_NFKD, cp).is_some()
                    }
                };
                if !decomposed {
                    return s.to_string();
                }
            }
        }
    }
    match form {
        NormalizeForm::Nfc => compose(decompose(s, false)),
        NormalizeForm::Nfd => {
            let mut v = decompose(s, false);
            canonical_order(&mut v);
            v.into_iter().collect()
        }
        NormalizeForm::Nfkc => compose(decompose(s, true)),
        NormalizeForm::Nfkd => {
            let mut v = decompose(s, true);
            canonical_order(&mut v);
            v.into_iter().collect()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NormalizeForm {
    Nfc,
    Nfd,
    Nfkc,
    Nfkd,
}

fn decompose(s: &str, compat: bool) -> Vec<char> {
    let mut out = Vec::with_capacity(s.len());
    for c in s.chars() {
        decompose_char(c, compat, &mut out);
    }
    canonical_order(&mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::normalize;
    use super::NormalizeForm;

    #[test]
    fn oracle_pins() {
        // oracle 9.1 逐字钉形（2026-12-04）
        assert_eq!(normalize("hello", NormalizeForm::Nfc), "hello");
        assert_eq!(normalize("e\u{301}", NormalizeForm::Nfc), "\u{e9}");
        assert_eq!(normalize("\u{e9}", NormalizeForm::Nfd), "e\u{301}");
        assert_eq!(normalize("\u{fb01}", NormalizeForm::Nfkc), "fi");
        assert_eq!(normalize("\u{fb01}", NormalizeForm::Nfkd), "fi");
        // Hangul 算法式组合
        assert_eq!(
            normalize("\u{1100}\u{1161}", NormalizeForm::Nfc),
            "\u{ac00}"
        );
        // combining order（a + ogonek + acute → ą́）
        assert_eq!(
            normalize("a\u{328}\u{301}", NormalizeForm::Nfc),
            "\u{105}\u{301}"
        );
        // Hangul L+V across an intervening combining mark must not compose.
        assert_eq!(
            normalize("\u{1100}\u{334}\u{1161}", NormalizeForm::Nfc),
            "\u{1100}\u{334}\u{1161}"
        );
        assert_eq!(normalize("", NormalizeForm::Nfc), "");
    }
}
