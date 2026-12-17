//! The `binary` command — format/scan/encode/decode (tclsh 8.6.17).
//!
//! Byte ↔ string mapping follows tclsh: a string contributes one byte per
//! character (the character's low byte), and a byte string renders as one
//! character per byte (latin-1 style).  This keeps `binary format`/`scan`
//! results round-trippable through ordinary string values.
//!
//! Field parsing and the per-field semantics port tclBinary.c (GetFormatSpec,
//! BinaryFormatCmd, BinaryScanCmd); encode/decode port BinaryEncode64/Uu and
//! BinaryDecodeHex/64/Uu, including option-pair parsing, strict mode, and
//! error message/position details verified against tclsh 8.6.17.

use super::list::{
    bail_generic, generic_err, lookup_prefix, set_error_code, tcl_err, wrong_args_f,
};
use crate::error::{Error, Result};
use crate::interp::error_code as ec;
use crate::interp::Interp;
use crate::value::Value;

/// Maximum Tcl value size; larger format results are refused (8.6.17:
/// "max size for a Tcl value (2147483647 bytes) exceeded").
#[cfg(target_pointer_width = "64")]
const MAXOBJ: usize = i64::MAX as usize;
#[cfg(not(target_pointer_width = "64"))]
const MAXOBJ: usize = 2147483647;

// ── string ↔ bytes ─────────────────────────────────────────────────────

/// String → bytes: one byte per character, low 8 bits (tclsh: `Ā` → 0x00,
/// `€` → 0xac).
fn string_to_bytes(s: &str) -> Vec<u8> {
    s.chars().map(|c| c as u32 as u8).collect()
}

/// 9.1 encode 面（hex/base64/uuencode）的 Latin-1 界检查——oracle 实测
/// 2026-12-04：码点 > 0xFF 报 `expected code point values below 0xff
/// but value at byte offset <N> was 0x<hex>`（N = 字符偏移），EC
/// `TCL VALUE BYTES`。
fn check_latin1(interp: &mut Interp, s: &str) -> Result<()> {
    let bad = s.chars().enumerate().find(|&(_, c)| {
        // 桥区字符（孤立代理的内部平移）映回**原码点**再作 Latin-1 界检查。
        rtcl_unicode::internal_to_external_cp(c) > 0xFF
    });
    let Some((i, c)) = bad else { return Ok(()) };
    let cp = rtcl_unicode::internal_to_external_cp(c);
    set_error_code(interp, ec::TCL_VALUE_BYTES);
    Err(tcl_err(format!(
        "expected code point values below 0xff but value at byte offset {i} was 0x{cp:x}"
    )))
}

/// Resolve the encode/decode codec subcommand name.
fn codec_sub(arg: &str) -> Result<&'static str> {
    lookup_prefix(&["base64", "hex", "uuencode"], arg)
        .0
        .ok_or_else(|| {
            generic_err(format!(
                "unknown subcommand \"{}\": must be base64, hex, or uuencode",
                arg
            ))
        })
}

/// Materialize an encode input and check its Latin-1 range.
fn encode_bytes(interp: &mut Interp, arg: &Value) -> Result<Vec<u8>> {
    if !arg.has_bytes_rep() {
        arg.materialize_str_rep();
    }
    check_latin1(interp, arg.as_str())?;
    Ok(string_to_bytes(arg.as_str()))
}

/// Bytes → string: one character per byte (latin-1), so the mapping is
/// invertible.
fn bytes_to_string(bytes: &[u8]) -> String {
    // ByteArray 串表示 = 逐字节 Latin-1（oracle 实跑钉形 2026-12-14：
    // binary format H* 5AE080 的 string index 2 = U+0080——byte array 的
    // 串面每字节一字；testbytestring 的 lenient 面归其自有构造器）。
    bytes.iter().map(|&b| b as char).collect()
}

/// Tcl's isspace set (TclIsSpaceProc).
fn is_tcl_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

fn check_len(pos: usize, add: usize) -> Result<()> {
    if pos.saturating_add(add) > MAXOBJ {
        Err(max_size_err())
    } else {
        Ok(())
    }
}

fn next_arg<'a>(args: &'a [Value], argi: &mut usize) -> Result<&'a Value> {
    let v = args.get(*argi).ok_or_else(not_enough_args)?;
    *argi += 1;
    Ok(v)
}

fn max_size_err() -> Error {
    generic_err("max size for a Tcl value (2147483647 bytes) exceeded")
}

// ── field spec parsing ─────────────────────────────────────────────────

#[derive(Debug, Clone, Copy)]
struct Field {
    ch: u8,
    count: Option<usize>,
    /// `*` count — "all" (all digits / all list elements / all remaining).
    star: bool,
    unsigned: bool,
}

/// Valid field specifier characters (tclsh 8.6 — no `C`).
const FIELD_CHARS: &[u8] = b"aAbBhHCcsStiInWwmqQdfrRxX@";

/// Parse a format string into fields — port of GetFormatSpec: fields are
/// separated by spaces; each is a letter, optional `u` modifier, then
/// either `*` or a decimal count.  `@` requires a count (`@*` ok).
fn parse_fields(fmt: &str) -> Result<Vec<Field>> {
    let mut it = fmt.bytes().peekable();
    let mut fields = Vec::new();
    while let Some(ch) = it.next() {
        if ch == b' ' {
            continue;
        }
        if !FIELD_CHARS.contains(&ch) {
            bail_generic!("bad field specifier \"{}\"", ch as char);
        }
        let unsigned = ch != b'@' && it.peek() == Some(&b'u');
        if unsigned {
            it.next();
        }
        let star = it.peek() == Some(&b'*');
        let mut count = None;
        if star {
            it.next();
        } else {
            let mut n = 0usize;
            let mut any = false;
            while it.peek().is_some_and(|b| b.is_ascii_digit()) {
                let d = it.next().unwrap();
                n = n.saturating_mul(10).saturating_add((d - b'0') as usize);
                any = true;
            }
            if any {
                count = Some(n);
            }
        }
        if ch == b'@' && !star && count.is_none() {
            bail_generic!("missing count for \"@\" field specifier");
        }
        fields.push(Field {
            ch,
            count,
            star,
            unsigned,
        });
    }
    Ok(fields)
}
fn int_size(ch: u8) -> usize {
    match ch {
        b'c' => 1,
        b's' | b'S' | b't' => 2,
        b'i' | b'I' | b'n' => 4,
        _ => 8,
    }
}

// ── command dispatch ───────────────────────────────────────────────────

fn usage_err(interp: &Interp, msg: &str) -> Error {
    wrong_args_f(interp, "binary", msg)
}

pub fn cmd_binary(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(usage_err(interp, "subcommand ?arg ...?"));
    }
    match lookup_prefix(&["decode", "encode", "format", "scan"], args[1].as_str()).0 {
        Some("format") => binary_format(interp, &args[2..]),
        Some("scan") => binary_scan(interp, &args[2..]),
        Some("encode") => binary_encode(interp, &args[2..]),
        Some("decode") => binary_decode(interp, &args[2..]),
        _ => Err(generic_err(format!(
            "unknown or ambiguous subcommand \"{}\": must be decode, encode, format, or scan",
            args[1].as_str()
        ))),
    }
}

// ── format ─────────────────────────────────────────────────────────────

fn not_enough_args() -> Error {
    generic_err("not enough arguments for all format specifiers")
}

fn expected_int(v: &Value) -> Error {
    generic_err(crate::value::expected_report("integer", v))
}

fn expected_float(v: &Value) -> Error {
    generic_err(crate::value::expected_report("floating-point number", v))
}

fn list_count_mismatch() -> Error {
    generic_err("number of elements in list does not match count")
}

fn binary_format(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.is_empty() {
        return Err(usage_err(interp, "format formatString ?arg ...?"));
    }
    let fields = parse_fields(args[0].as_str())?;
    let mut out: Vec<u8> = Vec::new();
    let (mut pos, mut max_pos, mut max_len, mut argi) = (0usize, 0usize, 0usize, 1usize);
    let count_or = |f: &Field, star_len: usize, default: usize| {
        if f.star {
            star_len
        } else {
            f.count.unwrap_or(default)
        }
    };
    for f in &fields {
        match f.ch {
            b'C' => return Err(generic_err("bad field specifier \"C\"")),
            b'a' | b'A' => {
                let arg = next_arg(args, &mut argi)?;
                if !arg.has_bytes_rep() {
                    arg.materialize_str_rep();
                }
                let src = arg.as_str();
                let count = count_or(f, src.chars().count(), 1);
                check_len(pos, count)?;
                let mut bytes = vec![if f.ch == b'a' { 0 } else { b' ' }; count];
                for (dst, c) in bytes.iter_mut().zip(src.chars()) {
                    *dst = c as u32 as u8;
                }
                pos = write_at(&mut out, pos, &bytes);
            }
            b'b' | b'B' | b'h' | b'H' => {
                let arg = next_arg(args, &mut argi)?;
                let src = arg.as_str();
                let bits = matches!(f.ch, b'b' | b'B');
                let per_byte = if bits { 8 } else { 2 };
                let count = count_or(f, src.chars().count(), per_byte);
                let need = count.div_ceil(per_byte);
                check_len(pos, need)?;
                let mut bytes = vec![0u8; need];
                for (k, c) in src.chars().take(count).enumerate() {
                    let d = if bits {
                        match c {
                            '0' => Some(0u8),
                            '1' => Some(1),
                            _ => None,
                        }
                    } else {
                        c.to_digit(16).map(|d| d as u8)
                    };
                    let Some(d) = d else {
                        if bits {
                            bail_generic!("expected binary string but got \"{src}\" instead");
                        }
                        bail_generic!("expected hexadecimal string but got \"{src}\" instead");
                    };
                    let slot = k % per_byte;
                    bytes[k / per_byte] |= if bits {
                        let bit = if f.ch == b'b' { slot } else { 7 - slot };
                        d << bit
                    } else if (f.ch == b'H') == (slot == 0) {
                        d << 4
                    } else {
                        d
                    };
                }
                pos = write_at(&mut out, pos, &bytes);
            }
            b'x' => {
                if f.star {
                    bail_generic!("cannot use \"*\" in format string with \"x\"");
                }
                let n = f.count.unwrap_or(1);
                check_len(pos, n)?;
                if out.len() < pos + n {
                    out.resize(pos + n, 0);
                }
                out[pos..pos + n].fill(0);
                pos += n;
            }
            b'X' => {
                max_pos = max_pos.max(pos);
                max_len = max_len.max(pos);
                let n = f.count.unwrap_or(1);
                pos = if f.star || n > pos { 0 } else { pos - n };
            }
            b'@' => {
                max_pos = max_pos.max(pos);
                max_len = max_len.max(pos);
                if f.star {
                    pos = max_pos;
                } else {
                    let n = f.count.unwrap_or(0);
                    if n > MAXOBJ {
                        return Err(max_size_err());
                    }
                    pos = n;
                }
            }
            b'c' | b's' | b'S' | b't' | b'i' | b'I' | b'n' | b'w' | b'W' | b'm' => {
                let size = int_size(f.ch);
                let big_endian = matches!(f.ch, b'S' | b'I' | b'W');
                let values: Vec<i64> = select_numeric_args(args, &mut argi, f)?
                    .iter()
                    .map(|v| wide_bits_from(v).ok_or_else(|| expected_int(v)))
                    .collect::<Result<_>>()?;
                check_len(pos, size.saturating_mul(values.len()))?;
                let mut bytes = Vec::with_capacity(size * values.len());
                for v in values {
                    push_bytes(&mut bytes, v as u64, size, big_endian);
                }
                pos = write_at(&mut out, pos, &bytes);
            }
            b'q' | b'Q' | b'd' | b'f' | b'r' | b'R' => {
                let size: usize = if matches!(f.ch, b'd' | b'q' | b'Q') {
                    8
                } else {
                    4
                };
                let big_endian = matches!(f.ch, b'Q' | b'R');
                let raw_values = select_numeric_args(args, &mut argi, f)?;
                check_len(pos, size.saturating_mul(raw_values.len()))?;
                let mut bytes = Vec::with_capacity(size * raw_values.len());
                for v in &raw_values {
                    let bits = if size == 8 {
                        v.as_float().ok_or_else(|| expected_float(v))?.to_bits()
                    } else {
                        match v.as_str().parse::<f32>() {
                            Ok(f) => f.to_bits() as u64,
                            Err(_) => match v.as_float() {
                                Some(d) => (d as f32).to_bits() as u64,
                                None => return Err(expected_float(v)),
                            },
                        }
                    };
                    push_bytes(&mut bytes, bits, size, big_endian);
                }
                pos = write_at(&mut out, pos, &bytes);
            }
            _ => unreachable!(),
        }
        max_len = max_len.max(pos);
    }
    if max_len > MAXOBJ {
        return Err(max_size_err());
    }
    if out.len() < max_len {
        out.resize(max_len, 0);
    }
    Ok(Value::from_str(&bytes_to_string(&out)))
}

/// Write `bytes` at `pos`, zero-extending the buffer if needed.
fn write_at(out: &mut Vec<u8>, pos: usize, bytes: &[u8]) -> usize {
    if pos + bytes.len() > out.len() {
        out.resize(pos + bytes.len(), 0);
    }
    out[pos..pos + bytes.len()].copy_from_slice(bytes);
    pos + bytes.len()
}

/// Append `size` bytes of `bits` in the requested endianness.
fn push_bytes(bytes: &mut Vec<u8>, bits: u64, size: usize, big_endian: bool) {
    for k in 0..size {
        let shift = if big_endian {
            8 * (size - 1 - k)
        } else {
            8 * k
        };
        bytes.push(((bits >> shift) & 0xff) as u8);
    }
}

/// Select the value(s) a numeric format field consumes.  Without a count the
/// argument itself is the single scalar; with a count (or `*`) the argument
/// is a list — a short list is an error, extra elements are ignored.
fn select_numeric_args(args: &[Value], argi: &mut usize, f: &Field) -> Result<Vec<Value>> {
    let arg = args.get(*argi).ok_or_else(not_enough_args)?;
    *argi += 1;
    if f.count.is_none() && !f.star {
        return Ok(vec![arg.clone()]);
    }
    let list = arg.as_list().ok_or_else(list_count_mismatch)?;
    let count = if f.star {
        list.len()
    } else {
        f.count.unwrap_or(0)
    };
    if list.len() < count {
        return Err(list_count_mismatch());
    }
    Ok(list.into_iter().take(count).collect())
}

/// `TclGetWideBitsFromObj`（tclObj.c:3108，N2/util-10.x 钉形
/// 2026-12-14）：宽位提取——out-of-i64 **不报错**，取精确整数的低
/// 64 位（bignum magnitude mod 2^64；负值 = 位样取反——libtommath
/// `mp_mod_2d` 保号 + `-(Tcl_WideInt)value` 同构）；double 与非整数串
/// 拒绝（expected integer，oracle 双臂同文）。
fn wide_bits_from(v: &Value) -> Option<i64> {
    if let Some(i) = v.as_int() {
        return Some(i);
    }
    if let Some(big) = v.as_big() {
        return Some(wide_bits_of_big(big));
    }
    // `as_int` 吃掉所有 i64 域字面量；更宽的精确整数字面量（0x8000…、
    // 2^64 形）经 parse_int 落 Big——oracle TclParseNumber 整数-only 同径。
    match crate::types::bignum::parse_int(v.as_str().trim())? {
        crate::types::bignum::IntRep::I64(i) => Some(i),
        crate::types::bignum::IntRep::Big(b) => Some(wide_bits_of_big(&b)),
    }
}

/// bignum 的低 64 位（`iter_u64_digits` 首 digit 即 mod 2^64）；
/// 负值按 C `(Tcl_WideInt)value` 后取负的位样（wrapping——i64::MIN
/// 自反同 oracle 实机 wrap）。
fn wide_bits_of_big(big: &num_bigint::BigInt) -> i64 {
    use num_traits::Signed;
    let digit = big.magnitude().iter_u64_digits().next().unwrap_or(0);
    let bits = digit as i64;
    if big.is_negative() {
        bits.wrapping_neg()
    } else {
        bits
    }
}

// ── scan ───────────────────────────────────────────────────────────────

fn scan_target(args: &[Value], var_i: usize) -> Result<String> {
    Ok(args
        .get(var_i)
        .ok_or_else(not_enough_args)?
        .as_str()
        .to_string())
}

fn store_scan_var(
    interp: &mut Interp,
    name: &str,
    val: Value,
    var_i: &mut usize,
    sets: &mut i64,
) -> Result<()> {
    interp.set_var(name, val)?;
    *sets += 1;
    *var_i += 1;
    Ok(())
}

/// Read `size` bytes at `base` as an integer in the requested endianness.
fn gather_uint(data: &[u8], base: usize, size: usize, big_endian: bool) -> u64 {
    (0..size).fold(0u64, |v, k| {
        let b = data[base + k] as u64;
        if big_endian {
            (v << 8) | b
        } else {
            v | (b << (8 * k))
        }
    })
}

fn binary_scan(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(usage_err(interp, "scan value formatString ?varName ...?"));
    }
    let fields = parse_fields(args[1].as_str())?;
    let data = string_to_bytes(args[0].as_str());
    let (mut pos, mut var_i, mut sets) = (0usize, 2usize, 0i64);

    for f in &fields {
        match f.ch {
            b'x' | b'X' => {
                let n = if f.star {
                    usize::MAX
                } else {
                    f.count.unwrap_or(1)
                };
                pos = if f.ch == b'x' {
                    if f.star || n > data.len() - pos {
                        data.len()
                    } else {
                        pos + n
                    }
                } else if f.star || n > pos {
                    0
                } else {
                    pos - n
                };
            }
            b'@' => {
                pos = if f.star {
                    data.len()
                } else {
                    f.count.unwrap_or(0).min(data.len())
                };
            }
            b'a' | b'A' | b'C' => {
                let name = scan_target(args, var_i)?;
                let count = if f.star {
                    data.len() - pos
                } else {
                    f.count.unwrap_or(1)
                };
                if count > data.len() - pos {
                    break;
                }
                let slice = &data[pos..pos + count];
                let size = if f.ch == b'A' {
                    count
                        - slice
                            .iter()
                            .rev()
                            .take_while(|&&b| b == 0 || b == b' ')
                            .count()
                } else if f.ch == b'C' {
                    slice.iter().position(|&b| b == 0).unwrap_or(count)
                } else {
                    count
                };
                let s = bytes_to_string(&slice[..size]);
                store_scan_var(interp, &name, Value::from_str(&s), &mut var_i, &mut sets)?;
                pos += count;
            }
            b'b' | b'B' | b'h' | b'H' => {
                let name = scan_target(args, var_i)?;
                let bits = matches!(f.ch, b'b' | b'B');
                let per_byte = if bits { 8 } else { 2 };
                let count = if f.star {
                    (data.len() - pos) * per_byte
                } else {
                    f.count.unwrap_or(1)
                };
                if count > (data.len() - pos) * per_byte {
                    break;
                }
                let mut s = String::with_capacity(count);
                for k in 0..count {
                    let byte = data[pos + k / per_byte];
                    if bits {
                        let bit = if f.ch == b'b' { k % 8 } else { 7 - (k % 8) };
                        s.push((b'0' + ((byte >> bit) & 1)) as char);
                    } else {
                        let nib = if (f.ch == b'h') == (k % 2 == 0) {
                            byte & 0xf
                        } else {
                            byte >> 4
                        };
                        s.push(char::from_digit(nib as u32, 16).unwrap());
                    }
                }
                store_scan_var(interp, &name, Value::from_str(&s), &mut var_i, &mut sets)?;
                pos += count.div_ceil(per_byte);
            }
            b'c' | b's' | b'S' | b't' | b'i' | b'I' | b'n' | b'w' | b'W' | b'm' | b'q' | b'Q'
            | b'd' | b'f' | b'r' | b'R' => {
                let is_float = matches!(f.ch, b'q' | b'Q' | b'd' | b'f' | b'r' | b'R');
                let size = if is_float {
                    if matches!(f.ch, b'd' | b'q' | b'Q') {
                        8
                    } else {
                        4
                    }
                } else {
                    int_size(f.ch)
                };
                let big_endian = if is_float {
                    matches!(f.ch, b'Q' | b'R')
                } else {
                    matches!(f.ch, b'S' | b'I' | b'W')
                };
                let name = scan_target(args, var_i)?;
                let count = if f.star {
                    (data.len() - pos) / size
                } else {
                    f.count.unwrap_or(1)
                };
                if data.len() - pos < count.saturating_mul(size) {
                    break;
                }
                let mut values: Vec<Value> = Vec::with_capacity(count);
                for g in 0..count {
                    let bits = gather_uint(&data, pos + g * size, size, big_endian);
                    values.push(if is_float {
                        let v = if size == 8 {
                            f64::from_bits(bits)
                        } else {
                            f32::from_bits(bits as u32) as f64
                        };
                        Value::from_float(v)
                    } else if f.unsigned {
                        let masked = bits & (u64::MAX >> (64 - size * 8));
                        if masked <= i64::MAX as u64 {
                            Value::from_int(masked as i64)
                        } else {
                            Value::from_bigint(num_bigint::BigInt::from(masked))
                        }
                    } else {
                        let shift = 64 - size * 8;
                        Value::from_int(((bits << shift) as i64) >> shift)
                    });
                }
                let val = if count == 1 {
                    values.pop().unwrap()
                } else {
                    Value::from_list(&values)
                };
                store_scan_var(interp, &name, val, &mut var_i, &mut sets)?;
                pos += size * count;
            }
            _ => unreachable!(),
        }
    }
    Ok(Value::from_int(sets))
}

// ── encode ─────────────────────────────────────────────────────────────

fn binary_encode(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.is_empty() {
        return Err(usage_err(interp, "encode subcommand ?arg ...?"));
    }
    let sub = codec_sub(args[0].as_str())?;
    if sub == "hex" {
        if args.len() != 2 {
            return Err(usage_err(interp, "encode hex data"));
        }
        let data = encode_bytes(interp, &args[1])?;
        let mut s = String::with_capacity(data.len() * 2);
        for b in data {
            s.push(char::from_digit((b >> 4) as u32, 16).unwrap());
            s.push(char::from_digit((b & 0xf) as u32, 16).unwrap());
        }
        return Ok(Value::from_str(&s));
    }
    let uu = sub == "uuencode";
    let usage = if uu {
        "encode uuencode ?-maxlen len? ?-wrapchar char? data"
    } else {
        "encode base64 ?-maxlen len? ?-wrapchar char? data"
    };
    if args.len() < 2 || !args.len().is_multiple_of(2) {
        return Err(usage_err(interp, usage));
    }
    let (maxlen, wrapchar) = parse_encode_opts(args, uu)?;
    let data = encode_bytes(interp, &args[args.len() - 1])?;
    if !uu {
        let encoded = base64_encode(&data);
        return Ok(Value::from_str(&wrap_encoded(&encoded, maxlen, &wrapchar)));
    }
    let raw_len = (maxlen - 1) * 3 / 4;
    let mut out = String::new();
    for chunk in data.chunks(raw_len) {
        out.push(uu_char(chunk.len() as u64));
        for g in chunk.chunks(3) {
            let b1 = *g.get(1).unwrap_or(&0) as u32;
            let b2 = *g.get(2).unwrap_or(&0) as u32;
            let n = ((g[0] as u32) << 16) | (b1 << 8) | b2;
            for k in 0..=g.len() {
                out.push(uu_char(((n >> (18 - 6 * k)) & 0x3F) as u64));
            }
        }
        out.push_str(&wrapchar);
    }
    Ok(Value::from_str(&out))
}

/// Parse `-maxlen`/`-wrapchar` option pairs (exact option names, per
/// tclBinary.c BinaryEncode64/Uu).  For base64 the length is a count of
/// encoded characters per line (negative → error); for uuencode it is the
/// total line length including the count character, restricted to 5..85 and
/// snapped to 5, 9, 13 …, and the wrapchar may only contain \t \v \f \r \n.
fn parse_encode_opts(args: &[Value], uu: bool) -> Result<(usize, String)> {
    let mut maxlen: i64 = if uu { 61 } else { 0 };
    let mut wrapchar = "\n".to_string();
    for pair in args[1..args.len() - 1].chunks_exact(2) {
        match pair[0].as_str() {
            "-maxlen" => {
                let v = pair[1].as_int().ok_or_else(|| {
                    if pair[1].is_out_of_wide_integer() {
                        generic_err("integer value too large to represent")
                    } else {
                        generic_err(crate::value::expected_report("integer", &pair[1]))
                    }
                })?;
                if !(if uu { (5..=85).contains(&v) } else { v >= 0 }) {
                    return Err(generic_err("line length out of range"));
                }
                maxlen = if uu { ((v - 1) & !3) + 1 } else { v };
            }
            "-wrapchar" => {
                wrapchar = pair[1].as_str().to_string();
                const OK: &str = "\t\u{b}\u{c}\r\n";
                if uu && wrapchar.chars().any(|c| !OK.contains(c)) {
                    return Err(generic_err("invalid wrapchar; will defeat decoding"));
                }
            }
            other => {
                bail_generic!("bad option \"{other}\": must be -maxlen or -wrapchar");
            }
        }
    }
    if !uu && wrapchar.is_empty() {
        maxlen = 0;
    }
    Ok((maxlen as usize, wrapchar))
}

/// uuencode alphabet: value + 0x20, with 0 rendered as '`' (0x60).
fn uu_char(v: u64) -> char {
    let c = v as u8 + 0x20;
    char::from_u32(if c == 0x20 { 0x60 } else { c as u32 }).unwrap()
}

fn base64_encode(data: &[u8]) -> String {
    const TBL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0] as u32,
            chunk.get(1).copied().unwrap_or(0) as u32,
            chunk.get(2).copied().unwrap_or(0) as u32,
        ];
        let n = (b[0] << 16) | (b[1] << 8) | b[2];
        for k in 0..4 {
            out.push(if k <= chunk.len() {
                TBL[((n >> (18 - 6 * k)) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

/// Insert `wrapchar` between every `maxlen` encoded characters (no trailing
/// separator; maxlen 0 → no wrapping).
fn wrap_encoded(encoded: &str, maxlen: usize, wrapchar: &str) -> String {
    if maxlen == 0 || wrapchar.is_empty() {
        return encoded.to_string();
    }
    let mut out = String::new();
    for (i, c) in encoded.chars().enumerate() {
        if i > 0 && i % maxlen == 0 {
            out.push_str(wrapchar);
        }
        out.push(c);
    }
    out
}

// ── decode ─────────────────────────────────────────────────────────────

fn binary_decode(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.is_empty() {
        return Err(usage_err(interp, "decode subcommand ?arg ...?"));
    }
    let sub = codec_sub(args[0].as_str())?;
    if args.len() < 2 || args.len() > 3 {
        return Err(usage_err(interp, &format!("decode {sub} ?options? data")));
    }
    let strict = match &args[1..args.len() - 1] {
        [] => false,
        [a] if a.as_str() == "-strict" => true,
        [a] => {
            bail_generic!("bad option \"{}\": must be -strict", a.as_str());
        }
        _ => unreachable!(),
    };
    let input = args[args.len() - 1].as_str();
    let bytes = match sub {
        "hex" => decode_hex(input, strict)?,
        "base64" => decode_base64(input, strict)?,
        _ => decode_uuencode(input, strict)?,
    };
    // 结果 = bytearray 表示（oracle 逐字节钉形 2026-12-15：binary
    // decode 输出 = "value is a bytearray ... no string
    // representation"——from_bytes 串面 = 逐字节 Latin-1（bytes_to_string
    // 同值域），字符串可见面不变；rep 纯度位由构造器钉（mark_no_str_rep），
    // string_shimmer_tails91 探针门）。
    Ok(Value::from_bytes(bytes))
}

fn char_at(input: &str, pos: usize) -> char {
    input
        .get(pos..)
        .and_then(|s| s.chars().next())
        .unwrap_or('\0')
}

fn invalid_hex_digit(input: &str, pos: usize) -> Error {
    let ch = char_at(input, pos);
    generic_err(format!(
        "invalid hexadecimal digit \"{}\" (U+{:06X}) at position {}",
        ch, ch as u32, pos
    ))
}

fn invalid_char(kind: &str, input: &str, pos: usize) -> Error {
    let ch = char_at(input, pos);
    generic_err(format!(
        "invalid {} character \"{}\" (U+{:06X}) at position {}",
        kind, ch, ch as u32, pos
    ))
}

/// Hex decode: whitespace is skipped, hex digit pairs become bytes, and a
/// trailing lone nibble is dropped (even with -strict; tclsh 8.6.17).
fn decode_hex(input: &str, strict: bool) -> Result<Vec<u8>> {
    let mut out: Vec<u8> = Vec::with_capacity(input.len() / 2 + 1);
    let mut high: Option<u8> = None;
    for (i, c) in input.bytes().enumerate() {
        if let Some(d) = (c as char).to_digit(16) {
            match high.take() {
                Some(h) => out.push((h << 4) | d as u8),
                None => high = Some(d as u8),
            }
        } else if strict || !is_tcl_space(c) {
            return Err(invalid_hex_digit(input, i));
        }
    }
    Ok(out)
}

/// Base64 decode — port of BinaryDecode64: groups of four alphabet chars;
/// `=` only cuts within the final group; in non-strict mode any other
/// character (and padding oddities) is skipped.
fn decode_base64(input: &str, strict: bool) -> Result<Vec<u8>> {
    let data = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(data.len() * 3 / 4 + 3);
    let (mut pos, mut cut) = (0, 0usize);
    let bad = |pos: usize| invalid_char("base64", input, pos);
    while pos < data.len() {
        let (mut value, mut i) = (0u32, 0);
        while i < 4 {
            let c = if pos < data.len() {
                let c = data[pos];
                pos += 1;
                c
            } else if i > 1 {
                b'='
            } else {
                if strict {
                    return Err(bad(data.len() - 1));
                }
                cut += 3;
                break;
            };
            if cut > 0 {
                if c == b'=' && i > 1 {
                    value <<= 6;
                    cut += 1;
                    i += 1;
                } else if strict {
                    return Err(bad(pos - 1));
                }
                continue;
            }
            let mapped = match c {
                b'A'..=b'Z' => Some((c - b'A') as u32),
                b'a'..=b'z' => Some((c - b'a') as u32 + 26),
                b'0'..=b'9' => Some((c - b'0') as u32 + 52),
                b'+' => Some(0x3E),
                b'/' => Some(0x3F),
                _ => None,
            };
            if let Some(v) = mapped {
                value = (value << 6) | v;
                i += 1;
            } else if c == b'=' && (!strict || i > 1) {
                value <<= 6;
                if i > 0 {
                    cut += 1;
                }
                i += 1;
            } else if strict {
                return Err(bad(pos - 1));
            }
        }
        out.extend_from_slice(&[(value >> 16) as u8, (value >> 8) as u8, value as u8]);
        if cut > 0 && pos < data.len() && strict {
            return Err(bad(pos));
        }
    }
    let keep = out.len().saturating_sub(cut);
    out.truncate(keep);
    Ok(out)
}

/// Uuencode decode — port of BinaryDecodeUu.  Each line starts with a
/// length character (value (c-32)&0x3F, chars 0x20..=0x60 valid); group
/// characters beyond the input act as zero bytes, so short trailing groups
/// decode the bytes they still can.  Without -strict invalid characters are
/// skipped; with -strict they are errors, and a newline inside a group (or
/// a line that ends short) is "short uuencode data".
fn decode_uuencode(input: &str, strict: bool) -> Result<Vec<u8>> {
    let data = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(data.len() * 3 / 4 + 3);
    let mut pos = 0;
    let mut line_len: i64 = -1;
    let group_val = |b: u8| -> u32 { (((b as i32) - 32) & 0x3F) as u32 };

    'outer: while pos < data.len() {
        let mut d = [0u8; 4];
        if line_len < 0 {
            // Read the line length character.
            let c = loop {
                if pos >= data.len() {
                    break 'outer;
                }
                let c = data[pos];
                pos += 1;
                if !(32..=96).contains(&c) {
                    if strict || !is_tcl_space(c) {
                        return Err(invalid_char("uuencode", input, pos - 1));
                    }
                    continue;
                }
                break c;
            };
            line_len = i64::from(((c as i32) - 32) & 0x3F);
        }
        // Read one four-character grouping.
        let mut i = 0;
        while i < 4 && pos < data.len() {
            let c = data[pos];
            pos += 1;
            d[i] = c;
            if (32..=96).contains(&c) {
                i += 1;
            } else if strict {
                if !is_tcl_space(c) {
                    return Err(invalid_char("uuencode", input, pos - 1));
                }
                if c == b'\n' {
                    return Err(generic_err("short uuencode data"));
                }
            }
            // invalid char skipped: d[i] is rewritten by the next char
        }
        // Translate the grouping into up to three bytes.
        let take = line_len.clamp(0, 3);
        if take >= 1 {
            out.push((group_val(d[0]) << 2 | group_val(d[1]) >> 4) as u8);
        }
        if take >= 2 {
            out.push((group_val(d[1]) << 4 | group_val(d[2]) >> 2) as u8);
        }
        if take >= 3 {
            out.push((group_val(d[2]) << 6 | group_val(d[3])) as u8);
        }
        line_len -= take;
        // At the end of a line, skip until a newline (a valid character
        // rewinds and starts the next line — newline-less concatenation).
        if line_len == 0 && pos < data.len() {
            line_len = -1;
            while pos < data.len() {
                let c = data[pos];
                pos += 1;
                if c == b'\n' {
                    break;
                }
                if (32..=96).contains(&c) {
                    pos -= 1;
                    break;
                }
                if strict || !is_tcl_space(c) {
                    return Err(invalid_char("uuencode", input, pos - 1));
                }
            }
        }
    }
    if line_len > 0 && strict {
        return Err(generic_err("short uuencode data"));
    }
    Ok(out)
}

#[cfg(test)]
#[path = "binary_tests.rs"]
mod tests;
