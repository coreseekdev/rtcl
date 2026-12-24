//! Arbitrary-precision integer support (Tcl "bignum") for expressions.
//!
//! tclsh widens integer arithmetic past 64 bits into exact bignums
//! (tclObj.c / libtommath).  rtcl keeps `Value` strings as the carrier —
//! a bignum value is simply a Value whose string is the canonical decimal
//! — while this module supplies parsing, arithmetic and conversions on
//! `num_bigint::BigInt`.
//!
//! Semantics probed against tclsh 8.6.17 and re-probed against 9.1.0
//! (judge/probes/pbn*.tcl, digits91.tcl):
//! - integer literals (dec / 0x / 0o / 0b / 0d; 9.1 grammar — the bare
//!   leading-0 octal of 8.6 is gone) widen silently
//! - `int()`/`wide()` wrap to the low 64 bits of the exact integer
//! - `entier()`/`round()` produce bignums for out-of-range doubles
//! - `/` and `%` are floor division / modulo
//! - `abs()` returns its argument *unchanged* when already non-negative

use num_bigint::BigInt;
use num_integer::Integer;
use num_traits::{Signed, ToPrimitive, Zero};

use crate::types::{fn_rows, ref_methods};
use crate::value::Value;

/// An exact integer: the i64 fast path or a bignum.
#[derive(Debug, Clone)]
pub enum IntRep {
    I64(i64),
    Big(BigInt),
}

impl IntRep {
    ref_methods! {
        /// Widen to `BigInt` either way.
        pub fn to_big(s) -> BigInt {
            match s {
                IntRep::I64(i) => BigInt::from(*i),
                IntRep::Big(b) => b.clone(),
            }
        }
        pub fn is_zero(s) -> bool {
            match s {
                IntRep::I64(i) => *i == 0,
                IntRep::Big(b) => b.is_zero(),
            }
        }
    }
}

// Exact integer view of a Value (no float coercion).
pub fn int_rep(v: &Value) -> Option<IntRep> {
    v.as_int()
        .map(IntRep::I64)
        .or_else(|| v.as_big().map(|b| IntRep::Big(b.clone())))
        .or_else(|| parse_int(v.as_str().trim()))
}
pub(crate) fn accumulate_mag(digits: &[u8], radix: u32) -> Option<u64> {
    digits
        .iter()
        .filter(|&&b| b != b'_')
        .try_fold(0u64, |m, &b| {
            m.checked_mul(radix as u64)?
                .checked_add(digit_value(b) as u64)
        })
}
pub fn parse_int(s: &str) -> Option<IntRep> {
    let scan = scan_number(s, true)?;
    if !scan.full {
        return None;
    }
    let (radix, run) = scan.into_int()?;
    if let Some(mag) = accumulate_mag(s[run..scan.stop].as_bytes(), radix) {
        if scan.neg && mag == (i64::MAX as u64) + 1 {
            return Some(IntRep::I64(i64::MIN));
        }
        if mag <= i64::MAX as u64 {
            let v = mag as i64;
            return Some(IntRep::I64(if scan.neg { -v } else { v }));
        }
    }
    let digits = strip_separators(&s[run..scan.stop]);
    let big = BigInt::parse_bytes(digits.as_bytes(), radix)?;
    Some(IntRep::Big(if scan.neg { -big } else { big }))
}
pub(crate) fn strip_separators(digits: &str) -> String {
    digits
        .bytes()
        .filter(|&b| b != b'_')
        .map(|b| b as char)
        .collect()
}
pub fn digit_value(b: u8) -> u32 {
    match b {
        b'0'..=b'9' => (b - b'0') as u32,
        b'a'..=b'f' => (b - b'a' + 10) as u32,
        b'A'..=b'F' => (b - b'A' + 10) as u32,
        _ => 0,
    }
}
fn int_span_to_f64(s: &str, neg: bool, radix: u32, run: usize, stop: usize) -> Option<f64> {
    let mag = s[run..stop].as_bytes();
    let v = match accumulate_mag(mag, radix) {
        Some(m) => m as f64,
        None => BigInt::parse_bytes(strip_separators(&s[run..stop]).as_bytes(), radix)?.to_f64()?,
    };
    Some(if neg { -v } else { v })
}
pub fn parse_float_str(s: &str) -> Option<f64> {
    let scan = scan_number(s, false)?;
    if !scan.full {
        return None;
    }
    match &scan.payload {
        NumPayload::Float { .. } => {
            let text = float_text_from(s, scan.stop, &scan.payload, scan.neg)?;
            let f: f64 = text.parse().ok()?;
            Some(tcl_underflow_parse(&text, f, scan.neg))
        }
        NumPayload::Int { radix, run } => int_span_to_f64(s, scan.neg, *radix, *run, scan.stop),
    }
}

/// Replicate tclStrToD.c's MakeHighPrecisionDouble near underflow: for
/// exact decimal values below the smallest subnormal, Tcl starts from the
/// clamped `tiny` value and runs RefineApproximation twice with exact
/// big-integer arithmetic.  Its double-precision correction quotient has a
/// narrow rounding boundary around half the smallest subnormal, which
/// intentionally matches Tcl's `expr` tests (2.4703282292062327e-324
/// rounds up to 5e-324 while 2.47032822920623e-324 rounds to 0).  Normal
/// values keep Rust's correctly-rounded parse.
fn tcl_underflow_parse(text: &str, normal: f64, neg: bool) -> f64 {
    if normal != 0.0 {
        return normal;
    }
    let Some((sig, exp10)) = tcl_decimal_parts(text) else {
        return normal;
    };
    if sig.is_zero() {
        return normal;
    }
    let digits = sig.to_str_radix(10).len() as i64;
    let order = digits + exp10 as i64;
    if order < -326 {
        return if neg { -0.0 } else { 0.0 };
    }
    if exp10 >= 0 {
        return normal;
    }
    let neg_exp = (-exp10) as u32;
    if neg_exp > 5000 {
        return normal;
    }
    let ten_pow = pow_big(10, neg_exp);
    let lhs = sig.clone() << 1074usize;
    if lhs >= ten_pow {
        return normal;
    }
    let tiny = safe_ldexp_f64(1.0, -1021 - 53);
    let mut a = refine_approx(tiny, &sig, exp10);
    a = refine_approx(a, &sig, exp10);
    if neg {
        -a
    } else {
        a
    }
}

fn tcl_decimal_parts(text: &str) -> Option<(BigInt, i32)> {
    let s = text.strip_prefix(['-', '+']).unwrap_or(text);
    let (mant, exp_str) = s
        .find(['e', 'E'])
        .map_or((s, "0"), |i| (&s[..i], &s[i + 1..]));
    let exp10: i64 = exp_str.parse().ok()?;
    let (mut digits, mut frac, mut seen_dot) = (String::new(), 0i64, false);
    for c in mant.chars() {
        match c {
            '.' => seen_dot = true,
            '0'..='9' => {
                digits.push(c);
                frac += seen_dot as i64;
            }
            _ => return None,
        }
    }
    let exp10 = exp10.checked_sub(frac)?;
    let trimmed = digits.trim_start_matches('0');
    if trimmed.is_empty() {
        return Some((BigInt::zero(), 0));
    }
    Some((
        BigInt::parse_bytes(trimmed.as_bytes(), 10)?,
        exp10.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
    ))
}
fn pow_big(base: u32, exp: u32) -> BigInt {
    let mut exp = exp;
    let mut b = BigInt::from(base);
    let mut r = BigInt::from(1u8);
    while exp > 0 {
        if exp & 1 == 1 {
            r *= &b;
        }
        exp >>= 1;
        if exp > 0 {
            b = &b * &b;
        }
    }
    r
}
fn tcl_pow2(exp: i32) -> f64 {
    if (-1022..=1023).contains(&exp) {
        f64::from_bits(((exp + 1023) as u64) << 52)
    } else if exp > 1023 {
        f64::INFINITY
    } else if exp < -1074 {
        0.0
    } else {
        f64::from_bits(1u64 << (exp + 1074))
    }
}
fn ldexp_f64(x: f64, exp: i32) -> f64 {
    if x == 0.0 || !x.is_finite() {
        x
    } else {
        x * tcl_pow2(exp)
    }
}
fn safe_ldexp_f64(fract: f64, expt: i32) -> f64 {
    let minexpt = -1021;
    if expt < minexpt {
        ldexp_f64(fract, expt - 53 - minexpt) * ldexp_f64(1.0, 53 + minexpt)
    } else {
        ldexp_f64(fract, expt)
    }
}
fn frexp_f64(x: f64) -> (f64, i32) {
    if x == 0.0 {
        return (0.0, 0);
    }
    let bits = x.to_bits();
    let raw_exp = ((bits >> 52) & 0x7ff) as i32;
    let mant = bits & ((1u64 << 52) - 1);
    if raw_exp != 0 {
        return (f64::from_bits(mant | (1022u64 << 52)), raw_exp - 1022);
    }
    let p = 63 - mant.leading_zeros() as i32;
    (ldexp_f64(mant as f64, -(p + 1)), p + 1 - 1074)
}
fn trunc_shr(x: &BigInt, sh: usize) -> BigInt {
    if x.is_negative() {
        -((-x) >> sh)
    } else {
        x >> sh
    }
}

fn tcl_bignum_to_double(a: &BigInt) -> f64 {
    if a.is_zero() {
        return 0.0;
    }
    let neg = a.is_negative();
    let mag = a.abs();
    let bits = mag.bits() as i64;
    if bits > 1024 {
        return if neg { -f64::INFINITY } else { f64::INFINITY };
    }
    let shift = 53 - bits;
    let b = if shift == 0 {
        mag
    } else if shift > 0 {
        mag << (shift as usize)
    } else {
        let k = (-shift) as usize;
        let one = BigInt::from(1u8);
        let low_mask = (&one << k) - &one;
        let tie_val = &one << (k - 1);
        if (&mag & &low_mask) == tie_val {
            let mut q = mag >> k;
            if (&q & &one) != BigInt::zero() {
                q += &one;
            }
            q
        } else {
            let q = (mag >> (k - 1)) + &one;
            q >> 1usize
        }
    };
    let r = ldexp_f64(b.to_f64().unwrap_or(f64::INFINITY), (bits - 53) as i32);
    if neg {
        -r
    } else {
        r
    }
}

fn refine_approx(approx: f64, sig: &BigInt, exponent: i32) -> f64 {
    if approx == f64::INFINITY {
        return approx;
    }
    let (frac, bin_exp) = if approx == 0.0 {
        (0.0, 0)
    } else {
        frexp_f64(approx)
    };
    let m5 = (-exponent).max(0);
    let m2 = (53 - bin_exp).max(0).max(m5 - 1);
    let sh = |v: &mut BigInt, k: i32| {
        if k >= 0 {
            *v <<= k as usize;
        } else {
            *v >>= (-k) as usize;
        }
    };
    let p5 = pow_big(5, m5 as u32);
    let two_mv = if approx == 0.0 {
        BigInt::zero()
    } else {
        let mut v = BigInt::from(ldexp_f64(frac, 53) as u64) * &p5;
        sh(&mut v, bin_exp + m2 - 52);
        v
    };
    let p5e = m5 + exponent;
    let mut two_md = if p5e > 0 {
        sig * pow_big(5, p5e as u32)
    } else if p5e == 0 {
        sig.clone()
    } else {
        sig / pow_big(5, (-p5e) as u32)
    };
    sh(&mut two_md, m2 + exponent + 1);
    two_md -= &two_mv;
    let scale = bin_exp - 54;
    let mut two_mv2 = p5;
    sh(&mut two_mv2, m2 + scale + 1);
    let ord = two_md.abs().cmp(&two_mv2);
    if ord == std::cmp::Ordering::Less {
        return approx;
    }
    if ord == std::cmp::Ordering::Equal {
        let sw = if approx == 0.0 {
            0
        } else {
            ldexp_f64(frexp_f64(approx).0, 53) as i64
        };
        if sw & 1 == 0 {
            return approx;
        }
    }
    let shift = two_mv2.bits() as i64 - 54;
    if shift > 0 {
        let k = shift as usize;
        two_mv2 >>= k;
        two_md = trunc_shr(&two_md, k);
    }
    let quot = safe_ldexp_f64(
        tcl_bignum_to_double(&two_md) / tcl_bignum_to_double(&two_mv2),
        scale,
    );
    let minincr = safe_ldexp_f64(1.0, bin_exp - 53);
    let quot = if quot != 0.0 && quot.abs() < minincr {
        quot.signum() * minincr
    } else {
        quot
    };
    approx + quot
}

/// The 9.1 Tcl number grammar scanner — the acceptPoint mirror of
/// tclStrToD.c `TclParseNumber` (without the scan-command legacy-octal
/// flag, which rtcl's `scan` keeps separately in io.rs). Shared by
/// `parse_int`/`parse_float_str`, `string is integer/wideinteger/entier/
/// double` (failindex = stop), the index scanners (`scan_tcl_int`) and
/// the expression lexer's bareword/hint decisions.
///
/// Returns `None` when no numeric prefix exists at all (TclParseNumber's
/// TCL_ERROR arm: the first character never reached an accepting state —
/// `_1`, `abc`, `1_x` where the misplaced `_` kills the whole token).
///
/// `stop` is the acceptPoint: the input length for a full parse; for a
/// prefix parse the index of the first rejected character when its
/// lexing state was accepting (`42x` stops at the `x`), or of the last
/// accepted character when it was not (`12_` stops at the `2`, `1_x`
/// fails outright). Characters in `s[..stop]` are all ASCII, so byte and
/// char offsets agree. `full` additionally accepts trailing whitespace.
pub struct NumScan {
    pub stop: usize,
    pub full: bool,
    /// A leading `-` was consumed (always in the accepted region).
    pub neg: bool,
    pub payload: NumPayload,
}

/// Number pieces as spans of the scanned input — the scanner never
/// allocates; value builders join the digit runs only when a value is
/// actually materialised (separators are skipped while accumulating).
pub enum NumPayload {
    /// Integer: radix + the digit region `s[run..stop)` (digits and `_`
    /// separators, contiguous — prefixes excluded; sign is `scan.neg`).
    Int { radix: u32, run: usize },
    /// Float piece positions (byte indices): mantissa digits `s[f0..dot
    /// or e or stop)`, fraction `s[dot+1..e or stop)`, exponent digits
    /// `s[exp0..stop)` (sign in `exp_neg`); `f0 == dot` marks an empty
    /// mantissa (".5").
    Float {
        f0: usize,
        dot: Option<usize>,
        e_at: Option<usize>,
        exp0: Option<usize>,
        exp_neg: bool,
    },
}

impl NumScan {
    /// The integer parts of the payload, or `None` for a float:
    /// `(radix, digit-run start)`.
    pub fn into_int(&self) -> Option<(u32, usize)> {
        match self.payload {
            NumPayload::Int { radix, run } => Some((radix, run)),
            NumPayload::Float { .. } => None,
        }
    }

    /// The integer digit region `s[run..stop)` — digits and `_`
    /// separators, contiguous. Empty for a prefix without digits (`0x`).
    pub fn int_digits<'a>(&self, s: &'a str) -> &'a str {
        let run = match &self.payload {
            NumPayload::Int { run, .. } => *run,
            _ => self.stop,
        };
        &s[run..self.stop]
    }
}

// The float's Rust-parseable text (separators stripped; mantissa "0"
// supplied where absent; dot-exponent junctions normalized — Rust
// rejects "3.e2", tclsh accepts it as 300.0).
pub fn float_text_from(s: &str, stop: usize, p: &NumPayload, neg: bool) -> Option<String> {
    let NumPayload::Float {
        f0,
        dot,
        e_at,
        exp0,
        exp_neg,
    } = p
    else {
        return None;
    };
    let e_end = e_at.unwrap_or(stop);
    let mut text = String::with_capacity(stop + 8);
    if neg {
        text.push('-');
    }
    if matches!(dot, Some(d) if *f0 == *d) {
        text.push('0');
    } else {
        text.push_str(&s[*f0..dot.unwrap_or(e_end)].replace('_', ""));
    }
    if let Some(d) = dot {
        text.push('.');
        let frac = &s[d + 1..e_end];
        let cleaned = frac.replace('_', "");
        text.push_str(if frac.is_empty() && e_at.is_some() {
            "0"
        } else {
            &cleaned
        });
    }
    if let (Some(_), Some(x0)) = (e_at, exp0) {
        text.push('e');
        if *exp_neg {
            text.push('-');
        }
        text.push_str(&s[*x0..stop].replace('_', ""));
    }
    Some(text)
}

// Tcl's whitespace set (`TclIsSpaceProc`).
fn is_tcl_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'\x0b' | b'\x0c')
}

/// Scan a Tcl number per the 9.1 grammar. `integer_only` rejects `.`/`e`
/// (string is integer's TCL_PARSE_INTEGER_ONLY); the flag is also latched
/// after a `0d` prefix, whose forms are integers only.
///
/// State machine mirroring tclStrToD.c: accepting states (Zero after the
/// leading 0, and each radix body, decimal digit, fraction and exponent
/// state) record an accept point before rejecting a character; prefix
/// states (the radix specifier itself, exponent sign states) do not. The
/// `_` separator filter runs before the state machine and kills the whole
/// token when misplaced (no numeric prefix). End-of-input fails the same
/// way as any rejected character, so a full parse stops exactly at the
/// input length.
pub fn scan_number(s: &str, integer_only: bool) -> Option<NumScan> {
    // Scanner states: decimal/binary/octal/hex prefix and body states plus
    // fraction/exponent states.  Transitions are a class-table lookup:
    // high nibble = side effect (0 none, 1 dot, 2 exponent, 3 exp sign,
    // 4 exponent digit), low nibble = next state; 0xff rejects.
    const ZERO: u8 = 0;
    const HEX0: u8 = 1;
    const OCT0: u8 = 2;
    const BIN0: u8 = 3;
    const DEC0: u8 = 4;
    const LRP: u8 = 5;
    const HEX: u8 = 6;
    const OCT: u8 = 7;
    const BIN: u8 = 8;
    const DEC: u8 = 9;
    const FRAC: u8 = 10;
    const EXP: u8 = 13;
    const ACCEPT_MASK: u16 =
        (1 << ZERO) | (1 << HEX) | (1 << OCT) | (1 << BIN) | (1 << DEC) | (1 << FRAC) | (1 << EXP);
    // Character classes: 0, 1, 2-7, 8-9, a/c/f, ., e/E, +/-, x, b, o, d, other.
    const CLASSES: &[u8; 182] = include_bytes!("../../data/bignum_trans_table.bin");
    const CHAR_CLASS: &[u8; 256] = include_bytes!("../../data/bignum_class_table.bin");
    const REJECT: u8 = 255;

    fn class(c: u8) -> usize {
        CHAR_CLASS[c as usize] as usize
    }
    fn sep_ok(state: u8, before: Option<u8>, after: Option<u8>) -> bool {
        let both =
            |pred: fn(u8) -> bool| before.zip(after).is_some_and(|(a, b)| pred(a) && pred(b));
        match state {
            BIN0 | BIN => both(|c| c == b'0' || c == b'1'),
            OCT0 | OCT => both(|c| (b'0'..=b'7').contains(&c)),
            HEX0 | HEX => both(|c| c.is_ascii_hexdigit()),
            _ => both(|c| c.is_ascii_digit()),
        }
    }
    fn nearest(mut p: usize, b: &[u8], forward: bool) -> Option<u8> {
        if forward {
            while p < b.len() && b[p] == b'_' {
                p += 1;
            }
            b.get(p).copied()
        } else {
            while p > 0 {
                p -= 1;
                if b[p] != b'_' {
                    return Some(b[p]);
                }
            }
            None
        }
    }

    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() && is_tcl_ws(b[i]) {
        i += 1;
    }
    let mut neg = false;
    let mut had_sign = false;
    if matches!(b.get(i), Some(b'+' | b'-')) {
        neg = b[i] == b'-';
        had_sign = true;
        i += 1;
    }
    let mut state: u8;
    let mut accept: Option<usize> = None;
    let mut d0: Option<usize> = None;
    let mut f0: Option<usize>;
    let mut dot: Option<usize> = None;
    let mut e_at: Option<usize> = None;
    let mut exp0: Option<usize> = None;
    let mut exp_neg = false;
    let mut float_at: Option<usize> = None;
    let mut radix = 10u32;
    let mut int_only = integer_only;
    macro_rules! reject {
        () => {{
            if i >= b.len() && (ACCEPT_MASK >> state) & 1 != 0 {
                accept = Some(b.len());
            }
            let stop = accept?;
            let is_float = matches!(float_at, Some(p) if accept.is_some_and(|a| a > p));
            let full = b[stop..].iter().all(|&c| is_tcl_ws(c));
            let clamp = |v: Option<usize>| v.map(|x| x.min(stop));
            let payload = if is_float {
                NumPayload::Float {
                    f0: clamp(f0).unwrap_or(stop),
                    dot: clamp(dot),
                    e_at: clamp(e_at),
                    exp0: clamp(exp0),
                    exp_neg,
                }
            } else {
                NumPayload::Int { radix, run: clamp(d0).unwrap_or(stop) }
            };
            return Some(NumScan {
                stop,
                full,
                neg,
                payload,
            });
        }};
    }

    let Some(&c0) = b.get(i) else {
        return None;
    };
    if c0 == b'0' {
        accept = Some(i);
        d0 = Some(i);
        f0 = Some(i);
        state = ZERO;
    } else if c0 == b'.' && (!had_sign || !int_only) {
        float_at = Some(i);
        dot = Some(i);
        f0 = Some(i);
        state = LRP;
    } else if c0.is_ascii_digit() {
        accept = Some(i);
        d0 = Some(i);
        f0 = Some(i);
        state = DEC;
    } else {
        return None;
    }
    i += 1;

    while i < b.len() {
        let c = b[i];
        if c == b'_' {
            let before = nearest(i, b, false);
            let after = nearest(i + 1, b, true).filter(|&c| c != 0 && c.is_ascii());
            if !sep_ok(state, before, after) {
                reject!();
            }
            i += 1;
            continue;
        }
        if (ACCEPT_MASK >> state) & 1 != 0 {
            accept = Some(i);
        }
        if int_only && matches!(state, ZERO | DEC) && matches!(c, b'.' | b'e' | b'E') {
            reject!();
        }
        let act = CLASSES[state as usize * 13 + class(c)];
        if act == REJECT {
            reject!();
        }
        let next = act & 0x0f;
        match act >> 4 {
            0 => {
                if (HEX0..=DEC0).contains(&next) {
                    radix = match next {
                        HEX0 => 16,
                        OCT0 => 8,
                        BIN0 => 2,
                        _ => 10,
                    };
                    int_only |= next == DEC0;
                    d0 = Some(i + 1);
                    f0 = Some(i + 1);
                }
                state = next;
            }
            1 => (float_at, dot, state) = (Some(i), Some(i), next),
            2 => (float_at, e_at, state) = (Some(i), Some(i), next),
            3 => (exp_neg, state) = (c == b'-', next),
            _ => (exp0, state) = (Some(i), next),
        }
        i += 1;
    }
    reject!()
}

// tclCompExpr.c's radix hint on an invalid bareword: a token led by `0`
// whose number scan stops at a digit or right after the leading zero is
// tagged by its second character — `0b` → binary, `0o` (or a bare
// `0`-digit attempt like `08x` where the scan stops at the offending
// digit) → octal; `0d`/`0x` and everything else carry no hint. Oracle
// pins (digits91): `0b12`/`0b`/`0o8`/`0o_1` are hinted, `0b1x`/`0x_f`/
// `0d_1`/`08g`/`1_` are not.
pub fn bareword_hint(token: &str) -> &'static str {
    let b = token.as_bytes();
    if b.first() != Some(&b'0') || b.len() < 2 {
        return "";
    }
    let Some(scan) = scan_number(token, false) else {
        return "";
    };
    let stop = scan.stop;
    if stop == 0 || stop >= token.len() || (!b[stop].is_ascii_digit() && stop != 1) {
        return "";
    }
    match b[1] {
        b'b' | b'B' => " (invalid binary number?)",
        b'o' | b'O' => " (invalid octal number?)",
        c if c.is_ascii_digit() => " (invalid octal number?)",
        _ => "",
    }
}

// Parse a Tcl integer literal at arbitrary width (bignum form; an
// i64-range literal is widened to its `BigInt`).
#[allow(dead_code)]
pub fn parse_literal(s: &str) -> Option<BigInt> {
    Some(match parse_int(s)? {
        IntRep::I64(i) => BigInt::from(i),
        IntRep::Big(b) => b,
    })
}

// Build a Value from an exact integer (D5：bignum 落 `Big(Rc<BigInt>)`
// 堆箱——此前是字符串箱，每次运算链都要物化+重解析）。
pub fn to_value(r: IntRep) -> Value {
    match r {
        IntRep::I64(i) => Value::from_int(i),
        IntRep::Big(b) => Value::from_bigint(b),
    }
}

// Exact integral value of a finite double (truncation already applied).
// Out-of-i64-range doubles convert precisely — `entier(1e22)` is
// `10000000000000000000000`, not a rounded decimal.
pub fn big_from_f64(t: f64) -> Option<BigInt> {
    if !t.is_finite() {
        return None;
    }
    let s = format!("{:.0}", t);
    BigInt::parse_bytes(s.as_bytes(), 10)
}

// Low 64 bits of a bignum, two's complement (`int()`/`wide()` wrapping:
// `wide(-9223372036854775809)` is `9223372036854775807`).
pub fn to_i64_wrap(b: &BigInt) -> i64 {
    (b.mod_floor(&(BigInt::from(1u8) << 64u32)))
        .to_u64()
        .unwrap_or(0) as i64
}

// Nearest-double conversion of a bignum (rounds to even like tclsh's
// bignum→double path).
pub fn to_f64(b: &BigInt) -> f64 {
    b.to_f64().unwrap_or(if b.is_negative() {
        f64::NEG_INFINITY
    } else {
        f64::INFINITY
    })
}

// Floor division on bignums (`/` keeps Tcl's floor semantics for
// negative operands).
pub fn floor_div(a: &BigInt, b: &BigInt) -> BigInt {
    a.div_floor(b)
}

// Floor modulo on bignums.
pub fn floor_mod(a: &BigInt, b: &BigInt) -> BigInt {
    a.mod_floor(b)
}

// Exact integer square root (Newton, converges from above).
/// Exact integer square root (Newton, converges from above).
pub fn isqrt(x: &BigInt) -> BigInt {
    if x.is_zero() {
        return BigInt::from(0u8);
    }
    let mut g: BigInt = BigInt::from(1u8) << (x.bits().div_ceil(2) + 1) as usize;
    loop {
        let next = (g.clone() + x.div_floor(&g)) >> 1u32;
        if next >= g {
            break;
        }
        g = next;
    }
    let mut r = g;
    while &r * &r > *x {
        r -= BigInt::from(1u8);
    }
    while (&r + 1u8) * (&r + 1u8) <= *x {
        r += BigInt::from(1u8);
    }
    r
}

// Nearest-double square root of a bignum.  tclsh takes the sqrt of the
// *true* value and converts only afterwards — `sqrt(10**616)` is
// `1e+308` and `sqrt(10**617)` is `Inf`, even though `double(10**616)`
// itself is already `Inf` — so saturating the operand first would give
// wrong results.  Truncating to the top 64 bits loses relative precision
// below 2^-63; the sqrt halves that, far under the 2^-53 rounding
// granularity, so the scaled result rounds like the exact one.
pub fn sqrt_to_f64(b: &BigInt) -> f64 {
    use num_traits::ToPrimitive;
    if b.is_zero() {
        return 0.0;
    }
    let shift = b.bits().saturating_sub(64);
    let top = (b >> (shift as usize)).to_u64().unwrap_or(u64::MAX) as f64;
    let (mant, exp) = if shift.is_multiple_of(2) {
        (top, shift / 2)
    } else {
        (top * 2.0, (shift - 1) / 2)
    };
    mant.sqrt() * 2f64.powi(exp as i32)
}

// Exact comparison of an integer rep against a double.
/// Exact comparison of an integer rep against a double.
pub fn cmp_rep_float(a: &IntRep, f: f64) -> Option<core::cmp::Ordering> {
    use core::cmp::Ordering;
    if f.is_nan() {
        return None;
    }
    if f.is_infinite() {
        return Some(if f > 0.0 {
            Ordering::Less
        } else {
            Ordering::Greater
        });
    }
    let t = f.trunc();
    let b = big_from_f64(t)?;
    match a.to_big().cmp(&b) {
        Ordering::Equal => {
            let frac = f - t;
            if frac > 0.0 {
                Some(Ordering::Less)
            } else if frac < 0.0 {
                Some(Ordering::Greater)
            } else {
                Some(Ordering::Equal)
            }
        }
        ord => Some(ord),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lit(s: &str) -> String {
        parse_literal(s).unwrap().to_string()
    }

    #[test]
    fn parse_literal_forms() -> () {
        for (input, want) in [
            ("18446744073709551616", "18446744073709551616"),
            ("-9223372036854775809", "-9223372036854775809"),
            ("0x10000000000000000", "18446744073709551616"),
            (
                "0b1111111111111111111111111111111111111111111111111111111111111111",
                "18446744073709551615",
            ),
        ] {
            assert_eq!(lit(input), want, "{input}");
        }
        assert!(parse_literal("abc").is_none());
    }

    #[test]
    fn i64_wrap_matches_tclsh() -> () {
        let b = parse_literal("-9223372036854775809").unwrap();
        let big = big_from_f64(1e22).unwrap();
        assert_eq!(big.to_string(), "10000000000000000000000");
        assert_eq!(
            (to_i64_wrap(&b), to_i64_wrap(&big)),
            (i64::MAX, 1864712049423024128)
        );
    }

    #[test]
    fn isqrt_exact() -> () {
        assert_eq!(
            isqrt(&parse_literal("123456789012345678901234567890").unwrap()).to_string(),
            "351364182882014"
        );
        assert_eq!(
            (
                isqrt(&BigInt::from(0u8)),
                isqrt(&BigInt::from(4294967296u64))
            ),
            (BigInt::from(0u8), BigInt::from(65536u32))
        );
    }
}
