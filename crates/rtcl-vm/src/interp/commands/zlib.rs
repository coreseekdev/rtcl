//! `::tcl::zlib` — the tclsh 9.1 zlib command family on miniz_oxide.
//!
//! Byte-parity contract against the tclsh 9.1.0 oracle (judge/probes/
//! zlib91.tcl pins ~30 shapes):
//!
//! - Data args take the tclsh `Tcl_GetBytesFromObj` view: one byte per
//!   code point, error `expected code point values below 0xff but value
//!   at byte offset N was 0xXXXX` (EC `TCL VALUE BYTES`) on cp > 0xFF.
//!   Binary results come back as latin-1 chars — the same invertible
//!   convention rtcl's `binary` family uses (`binary.rs`
//!   `string_to_bytes`/`bytes_to_string`), so `binary encode hex`,
//!   `binary scan` and `string length` all observe byte counts.
//! - Levels take the `Tcl_GetIntFromObj` shape (accepts [-2^31, 2^32);
//!   non-int → `expected integer but got "..."` EC `TCL VALUE NUMBER`;
//!   out of range → `integer value too large to represent` EC
//!   `ARITH IOVERFLOW {integer value too large to represent}`), then
//!   `level must be 0 to 9` (EC `TCL VALUE COMPRESSIONLEVEL`).
//! - `decompress`/`inflate`'s second arg is a BUFFER SIZE hint (16..=65536,
//!   `Tcl_GetWideIntFromObj` shape), not a checksum seed — EC
//!   `TCL VALUE BUFFERSIZE`.
//! - Errors: corrupt container/block/footer → `data error`
//!   (`TCL ZLIB DATA`); truncated stream → `stream error`
//!   (`TCL ZLIB STREAM`).
//! - gzip container: XFL = 2 for level 9, 4 for level < 2, else 0 (with
//!   and without `-header`); OS byte = `os` key value when a `-header`
//!   dict is present (default 0), else 3 (zlib's OS_CODE).  MTIME =
//!   `time` key masked to 32 bits; FTEXT/FHCRC/FNAME/FCOMMENT flags from
//!   the `type`/`crc`/`filename`/`comment` keys; unknown dict keys are
//!   ignored.
//! - Arity shapes (oracle-pinned, all three differ!): `gzip` requires an
//!   odd user-arg count (data + option pairs; a 2-arg call whose second
//!   arg parses as int is the legacy `gzip data level` form);
//!   `gunzip` requires an odd user-arg count, and its usage message
//!   embeds user arg 0 (`WrongNumArgs` skip=2 renders objv[2]);
//!   `stream` requires mode + option pairs (odd user count).  Bare
//!   `zlib gunzip`/`zlib crc32` segfault the oracle — rtcl raises the
//!   arity error instead (no pin; DIVERGENCES).
//! - Streams: `::tcl::zlib::streamcmd_N` (N = per-interp creation
//!   counter starting at 1); `put` feeds, `get` drains (and drives the
//!   actual inflate), `add` = put+get; compress streams buffer until
//!   flush/finalize; decompress `eof` = stream end seen AND output
//!   drained; `checksum` = zlib's z_stream.adler (adler32 for zlib/raw,
//!   crc32 for gzip; input-driven when compressing, drained-output
//!   driven when decompressing).
//!
//! Known divergences (specs/DIVERGENCES.md, zlib batch):
//! - miniz_oxide's match finder diverges from stock zlib byte-wise for
//!   larger inputs at levels ≥ 1 (level 0 stored blocks and small
//!   inputs at 6/9 are byte-identical — the probes pin exactly that
//!   intersection); round-trips and decompression of zlib-produced
//!   data are exact.
//! - `-dictionary` is parsed and validated but the preset-dictionary
//!   compression effect is not implemented (miniz_oxide has no preset
//!   dictionary support).
//! - `zlib push` channel transforms are archived (rtcl has no transform
//!   channel stack); mode parse + channel lookup errors are faithful.
//! - raw `inflate` on input carrying trailing garbage after the stream
//!   end: stock zlib keeps decoding the trailing bits (usually ending
//!   in `data error`), miniz stops cleanly — probes avoid that shape.

use super::compat::{bmsg, fail, fmsg, msg, prefix_hit, render_choices, wa};
use crate::error::{Error, Result};
use crate::interp::commands::list::{set_error_code, tcl_err, wrong_args, wrong_args_f};
use crate::interp::error_code as ec;
use crate::interp::Interp;
use crate::value::Value;
use miniz_oxide::deflate::core::{
    compress, create_comp_flags_from_zip_params, CompressorOxide, TDEFLFlush, TDEFLStatus,
};
use miniz_oxide::inflate::stream::{inflate, InflateState};
use miniz_oxide::{DataFormat, MZFlush, MZStatus};

macro_rules! zargs {
    ($interp:expr, $($t:tt)*) => {
        return Err(wrong_args_f($interp, "zlib", &format!($($t)*)))
    };
}
macro_rules! zfail {
    ($interp:expr, $ec:expr, $($t:tt)*) => {
        fmsg!($interp, $ec, $($t)*)
    };
}

// ── byte-view conventions ──────────────────────────────────────────

/// String → bytes, tclsh `Tcl_GetBytesFromObj` semantics: one byte per
/// code point (low 8 bits); a code point > 0xFF raises tclsh's exact
/// error (EC `TCL VALUE BYTES`).
fn bytes_of(interp: &mut Interp, v: &Value) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(v.char_len());
    for (offset, ch) in v.as_str().chars().enumerate() {
        let cp = ch as u32;
        if cp > 0xFF {
            zfail!(
                interp,
                ec::TCL_VALUE_BYTES,
                "expected code point values below 0xff but value at byte offset {} was 0x{:x}",
                offset,
                cp
            );
        }
        out.push(cp as u8);
    }
    Ok(out)
}

/// Bytes → Value: latin-1 (one char per byte — invertible with
/// `bytes_of`; matches rtcl's binary family convention).
fn value_of_bytes(bytes: &[u8]) -> Value {
    Value::from_str(&bytes.iter().map(|&b| b as char).collect::<String>())
}

// ── integer parsing (tclsh GetIntFromObj / GetWideIntFromObj) ──────

fn not_an_integer(v: &Value) -> Error {
    msg!("expected integer but got \"{}\"", v.as_str())
}

fn int_overflow() -> Error {
    msg!("integer value too large to represent")
}

/// Route an int-parse failure to its oracle errorCode: non-integers →
/// `TCL VALUE NUMBER`, genuine overflow → `ARITH IOVERFLOW {...}`.
fn int_parse_err(interp: &mut Interp, e: Error) -> Error {
    if e.to_string() == "integer value too large to represent" {
        set_error_code(
            interp,
            ec::ARITH_IOVERFLOW_INTEGER_VALUE_TOO_LARGE_TO_REPRESENT,
        );
    } else {
        set_error_code(interp, ec::TCL_VALUE_NUMBER);
    }
    e
}

/// `Tcl_GetIntFromObj` shape: any integer in [-2^31, 2^32) (tclsh 9.1
/// accepts the unsigned-32 upper half); the result is the C `int` bit
/// pattern the zlib command reinterprets as unsigned.
fn int32_of(v: &Value) -> std::result::Result<u32, Error> {
    use crate::types::bignum::IntRep;
    match crate::types::bignum::int_rep(v) {
        Some(IntRep::I64(i)) if (-(1i64 << 31)..=(1i64 << 32) - 1).contains(&i) => {
            Ok(i as i32 as u32)
        }
        Some(IntRep::I64(_)) => Err(int_overflow()),
        Some(IntRep::Big(b)) => {
            let Ok(i) = i64::try_from(&b) else {
                return Err(int_overflow());
            };
            if !(-(1i64 << 31)..=(1i64 << 32) - 1).contains(&i) {
                return Err(int_overflow());
            }
            Ok(i as i32 as u32)
        }
        None => Err(not_an_integer(v)),
    }
}

/// `Tcl_GetWideIntFromObj` shape: full i64 range.
fn wide_of(v: &Value) -> std::result::Result<i64, Error> {
    match crate::types::bignum::int_rep(v) {
        Some(crate::types::bignum::IntRep::I64(i)) => Ok(i),
        Some(_) => Err(int_overflow()),
        None => Err(not_an_integer(v)),
    }
}

// ── checksums ──────────────────────────────────────────────────────

pub(crate) fn crc32(data: &[u8], seed: u32) -> u32 {
    let mut crc = !seed;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB88320 & mask);
        }
    }
    !crc
}

pub(crate) fn adler32(data: &[u8], seed: u32) -> u32 {
    // zlib semantics: a startValue of 0 means "fresh" — s1 begins at 1.
    let (mut a, mut b) = if seed == 0 {
        (1u32, 0u32)
    } else {
        (seed & 0xFFFF, (seed >> 16) & 0xFFFF)
    };
    for &byte in data {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

// ── miniz compression wrapper ──────────────────────────────────────

fn comp_flags(level: i32, window_bits: i32) -> u32 {
    create_comp_flags_from_zip_params(level, window_bits, 0)
}

const CHUNK: usize = 65536;

/// Feed `input` through the compressor with the given flush directive,
/// appending produced bytes to `out`.  Loops until the flush completes
/// (Done) or the compressor goes idle with the input consumed.
fn compress_feed(
    c: &mut CompressorOxide,
    mut input: &[u8],
    out: &mut Vec<u8>,
    flush: TDEFLFlush,
) -> Result<()> {
    loop {
        let start = out.len();
        out.resize(start + CHUNK, 0);
        let (status, consumed, written) = compress(c, input, &mut out[start..], flush);
        out.truncate(start + written);
        input = &input[consumed..];
        if status == TDEFLStatus::Done {
            return Ok(());
        }
        if written == 0 && consumed == 0 {
            if input.is_empty() {
                return Ok(());
            }
            if out.len() == start {
                bmsg!("data error");
            }
        }
        if input.is_empty() && flush != TDEFLFlush::Finish {
            return Ok(());
        }
    }
}

// ── errors ─────────────────────────────────────────────────────────

/// A zlib failure with its oracle message + errorCode.  pub(crate)：
/// channel_zlib 的活通道变换包装按 oracle 文案重新分类（读侧裸消息）。
pub(crate) struct ZErr {
    pub(crate) message: &'static str,
    pub(crate) code: std::borrow::Cow<'static, str>,
}

fn zdata() -> ZErr {
    ZErr {
        message: "data error",
        code: "TCL ZLIB DATA".into(),
    }
}

fn zstream() -> ZErr {
    ZErr {
        message: "stream error",
        code: "TCL ZLIB STREAM".into(),
    }
}

/// zlib FDICT 面（预设字典缺失）：errorCode 尾部携带字典 adler32
/// （oracle：`TCL ZLIB NEED_DICT <adler>`）。
/// zlib 头合法性（RFC1950）：CM=8、CINFO<=7、CMF/FLG % 31 == 0。
/// FDICT 位只有在合法头里才有意义——garbage 输入必须先落 engine 的
/// data error（oracle：`zlib decompress garbage` = data error），不能
/// 被误判为预设字典请求。
fn valid_zlib_header(cmf: u8, flg: u8) -> bool {
    cmf & 0x0f == 8 && cmf >> 4 <= 7 && ((cmf as u32) * 256 + flg as u32) % 31 == 0
}

fn need_dict(adler: u32) -> ZErr {
    ZErr {
        message: "need dictionary",
        code: ec::zlib_need_dict(adler).into(),
    }
}

fn raise(interp: &mut Interp, ze: ZErr) -> Error {
    set_error_code(interp, &ze.code);
    tcl_err(ze.message)
}

// ── the dispatcher ─────────────────────────────────────────────────

pub fn cmd_zlib(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    const SUBCOMMANDS: &[&str] = &[
        "adler32",
        "compress",
        "crc32",
        "decompress",
        "deflate",
        "gunzip",
        "gzip",
        "inflate",
        "push",
        "stream",
    ];
    if args.len() < 2 {
        return Err(wa(args.len(), "zlib", 2, "subcommand ?arg ...?"));
    };
    let sub = args[1].as_str();
    let Some(which) = prefix_hit(SUBCOMMANDS, sub).0 else {
        fail!(
            interp,
            &ec::lookup_subcommand(sub),
            "unknown or ambiguous subcommand \"{}\": must be {}",
            sub,
            render_choices(SUBCOMMANDS)
        );
    };
    match which {
        "crc32" | "adler32" => checksum_cmd(interp, which, args),
        "compress" => deflate_cmd(interp, args, ZFmt::Zlib),
        "deflate" => deflate_cmd(interp, args, ZFmt::Raw),
        "decompress" => inflate_cmd(interp, args, ZFmt::Zlib),
        "inflate" => inflate_cmd(interp, args, ZFmt::Raw),
        "gzip" => gzip_cmd(interp, args),
        "gunzip" => gunzip_cmd(interp, args),
        "stream" => stream_cmd(interp, args),
        _ => push_cmd(interp, args),
    }
}

/// Option resolution with tclsh's `bad option` / `ambiguous option`
/// distinction (oracle-pinned for stream instance options).
fn resolve_option<'t>(interp: &mut Interp, table: &[&'t str], s: &str) -> Result<&'t str> {
    let (hit, count) = prefix_hit(table, s);
    if let Some(t) = hit {
        return Ok(t);
    }
    set_error_code(interp, &ec::lookup_index_option(s));
    let kind = if count > 1 { "ambiguous" } else { "bad" };
    Err(tcl_err(format!(
        "{} option \"{}\": must be {}",
        kind,
        s,
        render_choices(table)
    )))
}

// ── crc32 / adler32 ────────────────────────────────────────────────

fn checksum_cmd(interp: &mut Interp, which: &str, args: &[Value]) -> Result<Value> {
    if args.len() < 3 || args.len() > 4 {
        zargs!(interp, "{} data ?startValue?", which);
    }
    let data = bytes_of(interp, &args[2])?;
    let start = match args.get(3) {
        Some(v) => int32_of(v).map_err(|e| int_parse_err(interp, e))?,
        None => 0,
    };
    let c = if which == "crc32" {
        crc32(&data, start)
    } else {
        adler32(&data, start)
    };
    Ok(Value::from_int(c as i64))
}

// ── level / buffer parsing helpers ─────────────────────────────────

fn level_of(interp: &mut Interp, v: Option<&Value>) -> Result<u8> {
    let Some(v) = v else {
        return Ok(6); // Z_DEFAULT_COMPRESSION is 6 in effect (oracle-pinned)
    };
    let n = int32_of(v).map_err(|e| int_parse_err(interp, e))?;
    if n > 9 {
        zfail!(
            interp,
            ec::TCL_VALUE_COMPRESSIONLEVEL,
            "level must be 0 to 9"
        );
    }
    Ok(n as u8)
}

fn buffer_size_of(interp: &mut Interp, v: &Value) -> Result<usize> {
    let n = wide_of(v).map_err(|e| int_parse_err(interp, e))?;
    if !(16..=65536).contains(&n) {
        zfail!(
            interp,
            ec::TCL_VALUE_BUFFERSIZE,
            "buffer size must be 16 to 65536"
        );
    }
    Ok(n as usize)
}

// ── formats ────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ZFmt {
    Zlib,
    Raw,
}

fn inflate_format(fmt: ZFmt) -> DataFormat {
    match fmt {
        ZFmt::Zlib => DataFormat::Zlib,
        ZFmt::Raw => DataFormat::Raw,
    }
}

/// Raw DEFLATE helper for zipfs (`zipfs mkzip`/`mkimg` use zlib level 9
/// with a raw -15 window, matching tclZipfs.c).
pub(crate) fn deflate_raw(data: &[u8], level: u8) -> Vec<u8> {
    let mut c = CompressorOxide::new(comp_flags(level as i32, -15));
    let mut out = Vec::new();
    let _ = compress_feed(&mut c, data, &mut out, TDEFLFlush::Finish);
    out
}

/// One-shot raw/zlib deflate through the streaming core with a single
/// Finish — the same code path the stream objects use, so one-shot and
/// stream bodies agree (as they do in tclsh).  The zlib-format wrapper
/// is written by hand (zlib's fixed CMF 0x78 + FLEVEL-based FLG, then
/// the adler32 trailer): miniz's own wrapper derives CMF from its
/// effective window, which at level 0 yields 081d instead of 7801.
fn deflate_one_shot(level: u8, data: &[u8], fmt: ZFmt) -> Result<Vec<u8>> {
    let mut c = CompressorOxide::new(comp_flags(level as i32, -15));
    let mut out = Vec::new();
    if fmt == ZFmt::Zlib {
        out.extend_from_slice(&zlib_wrapper_header(level, false));
    }
    compress_feed(&mut c, data, &mut out, TDEFLFlush::Finish)?;
    if fmt == ZFmt::Zlib {
        out.extend_from_slice(&adler32(data, 0).to_be_bytes());
    }
    Ok(out)
}

/// zlib's CMF/FLG pair: CMF 0x78 (32K window); FLG = the smallest value
/// with the FLEVEL bits set making (CMF*256 + FLG) % 31 == 0 —
/// FLEVEL 0 (levels 0-1) → 01, 1 (levels 2-5) → 5e, 2 (levels 6-8,
/// the default) → 9c, 3 (level 9) → da.
fn zlib_wrapper_header(level: u8, fdict: bool) -> [u8; 2] {
    let flevel: u8 = if level == 9 {
        3
    } else if level < 2 {
        0
    } else if level < 6 {
        1
    } else {
        2
    };
    let mut flg = (flevel << 6) | if fdict { 0x20 } else { 0 };
    while (0x78 * 256 + flg as u32) % 31 != 0 {
        flg += 1;
    }
    [0x78, flg]
}

// ── one-shot compress / decompress ─────────────────────────────────

fn deflate_cmd(interp: &mut Interp, args: &[Value], fmt: ZFmt) -> Result<Value> {
    let sub = if fmt == ZFmt::Zlib {
        "compress"
    } else {
        "deflate"
    };
    if args.len() < 3 || args.len() > 4 {
        zargs!(interp, "{} data ?level?", sub);
    }
    let data = bytes_of(interp, &args[2])?;
    let level = level_of(interp, args.get(3))?;
    Ok(value_of_bytes(&deflate_one_shot(level, &data, fmt)?))
}

fn inflate_cmd(interp: &mut Interp, args: &[Value], fmt: ZFmt) -> Result<Value> {
    let sub = if fmt == ZFmt::Zlib {
        "decompress"
    } else {
        "inflate"
    };
    if args.len() < 3 || args.len() > 4 {
        zargs!(interp, "{} data ?bufferSize?", sub);
    }
    let data = bytes_of(interp, &args[2])?;
    let bufsize = match args.get(3) {
        Some(v) => buffer_size_of(interp, v)?,
        None => 4096,
    };
    if fmt == ZFmt::Zlib
        && data.len() >= 6
        && valid_zlib_header(data[0], data[1])
        && (data[1] & 0x20) != 0
    {
        let adler = u32::from_be_bytes([data[2], data[3], data[4], data[5]]);
        return Err(raise(interp, need_dict(adler)));
    }
    match inflate_all(InflateState::new(inflate_format(fmt)), &data, bufsize) {
        Ok((out, _)) => Ok(value_of_bytes(&out)),
        Err(ze) => Err(raise(interp, ze)),
    }
}

/// Inflate everything reachable from `input`; returns (output, bytes
/// consumed up to the stream end).  Trailing input after the stream end
/// is ignored (tclsh: first stream wins).
fn inflate_all(
    mut state: InflateState,
    input: &[u8],
    bufsize: usize,
) -> std::result::Result<(Vec<u8>, usize), ZErr> {
    let mut out = vec![0u8; bufsize.clamp(64, 65536)];
    let (mut pos, mut consumed) = (0usize, 0usize);
    loop {
        if pos == out.len() {
            out.resize(out.len() * 2, 0);
        }
        let r = inflate(
            &mut state,
            &input[consumed..],
            &mut out[pos..],
            MZFlush::None,
        );
        consumed += r.bytes_consumed;
        pos += r.bytes_written;
        match r.status {
            Ok(MZStatus::StreamEnd) => {
                out.truncate(pos);
                return Ok((out, consumed));
            }
            Ok(_) | Err(miniz_oxide::MZError::Buf) if r.bytes_written + r.bytes_consumed > 0 => {}
            Ok(_) | Err(miniz_oxide::MZError::Buf) => {
                out.truncate(pos);
                return Err(zstream());
            }
            Err(_) => {
                out.truncate(pos);
                return Err(zdata());
            }
        }
    }
}

// ── gzip container ─────────────────────────────────────────────────

#[derive(Clone, Default)]
pub(crate) struct GzHeaderOpts {
    comment: Option<Vec<u8>>,
    filename: Option<Vec<u8>>,
    hcrc: bool,
    os: u8,
    time: u32,
    text: bool,
}

fn gzip_compress(data: &[u8], lvl: u8, header: &Option<GzHeaderOpts>) -> Result<Value> {
    let mut out = Vec::new();
    write_gz_header(&mut out, lvl, header);
    compress_feed(
        &mut CompressorOxide::new(comp_flags(lvl as i32, -15)),
        data,
        &mut out,
        TDEFLFlush::Finish,
    )?;
    write_gz_footer(&mut out, data);
    Ok(value_of_bytes(&out))
}

fn gzip_cmd(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let users = &args[2..];
    let usage = || wrong_args("zlib", "gzip data ?-level level? ?-header header?");
    if users.is_empty() {
        return Err(usage());
    }
    // Legacy form: `zlib gzip data level` (two user args, level parses).
    if users.len() == 2 && int32_of(&users[1]).is_ok() {
        let level = level_of(interp, Some(&users[1]))?;
        let data = bytes_of(interp, &users[0])?;
        return gzip_compress(&data, level, &None);
    }
    if users.len() % 2 == 0 {
        return Err(usage());
    }
    let data = bytes_of(interp, &users[0])?;
    let mut level: Option<u8> = None;
    let mut header: Option<GzHeaderOpts> = None;
    let mut i = 1;
    while i < users.len() {
        let opt = resolve_option(interp, &["-header", "-level"], users[i].as_str())?;
        if opt == "-level" {
            level = Some(level_of(interp, Some(&users[i + 1]))?);
        } else {
            header = Some(parse_gz_header_dict(interp, &users[i + 1])?);
        }
        i += 2;
    }
    gzip_compress(&data, level.unwrap_or(6), &header)
}

/// Parse the `-header` dict into header fields.  Unknown keys are
/// ignored (oracle: `-header {bogus 1}` compresses fine).
fn parse_gz_header_dict(interp: &mut Interp, dictv: &Value) -> Result<GzHeaderOpts> {
    let mut opts = GzHeaderOpts::default();
    let map = dictv.as_dict().ok_or_else(|| {
        // 奇数元素 dict（如裸词）：`missing value to go with key` +
        // EC TCL VALUE DICTIONARY（oracle 实测：zlib push gunzip
        // -header hd 与 stream 同面）。
        set_error_code(interp, ec::TCL_VALUE_DICTIONARY);
        tcl_err("missing value to go with key")
    })?;
    let mut nonlatin1: Option<&'static str> = None;
    let mut latin1 =
        |s: &str, max: usize, which: &'static str, too_large: &str| -> Result<Option<Vec<u8>>> {
            if s.chars().any(|c| (c as u32) > 0xFF) {
                nonlatin1 = Some(which);
                Ok(None)
            } else {
                let bytes: Vec<u8> = s.chars().map(|c| c as u8).collect();
                if bytes.len() > max {
                    return Err(tcl_err(too_large));
                }
                Ok(Some(bytes))
            }
        };
    if let Some(v) = map.get("comment") {
        // 容量校验（oracle tclZlib.c 466：UtfToExternal 目标
        // MAX_COMMENT_LEN-1 = 255 字节，超限 = "Comment too large
        // for zip"——zlib-8.19 钉形）。
        opts.comment = latin1(v.as_str(), 255, "Comment", "Comment too large for zip")?;
    }
    if let Some(v) = map.get("crc") {
        opts.hcrc = bool_of(v)?;
    }
    if let Some(v) = map.get("filename") {
        // 容量校验（oracle tclZlib.c 513：目标 MAXPATHLEN-1 =
        // 4095 字节，超限 = "Filename too large for zip"——
        // zlib-8.20 钉形）。
        opts.filename = latin1(v.as_str(), 4095, "Filename", "Filename too large for zip")?;
    }
    if let Some(v) = map.get("os") {
        let n = int32_of(v).map_err(|e| int_parse_err(interp, e))?;
        opts.os = n as u8;
    }
    if let Some(v) = map.get("time") {
        let t = wide_of(v).map_err(|e| int_parse_err(interp, e))?;
        opts.time = t as u32; // zlib writes the low 32 bits of the mtime
    }
    if let Some(v) = map.get("type") {
        opts.text = match v.as_str() {
            "binary" => false,
            "text" => true,
            other => {
                return Err(tcl_err(format!(
                    "bad type \"{}\": must be binary or text",
                    other
                )))
            }
        };
    }
    if let Some(which) = nonlatin1 {
        return Err(tcl_err(format!("{} contains characters > 0xFF", which)));
    }
    Ok(opts)
}

fn bool_of(v: &Value) -> Result<bool> {
    match v.as_str() {
        "0" | "false" | "no" | "off" => Ok(false),
        "1" | "true" | "yes" | "on" => Ok(true),
        _ => match v.as_int() {
            Some(i) => Ok(i != 0),
            None => Err(tcl_err(format!(
                "expected boolean value but got \"{}\"",
                v.as_str()
            ))),
        },
    }
}

/// gzip header bytes: magic, CM, FLG, MTIME, XFL, OS, optional HCRC,
/// FNAME, FCOMMENT.  XFL = 2 for level 9, 4 for level < 2, else 0;
/// OS = the `os` key when a header dict is present (default 0), else 3
/// (zlib's OS_CODE on Unix).
fn write_gz_header(out: &mut Vec<u8>, level: u8, header: &Option<GzHeaderOpts>) {
    let xfl: u8 = if level == 9 {
        2
    } else if level < 2 {
        4
    } else {
        0
    };
    let (flg, mtime, os, name, comment) = match header {
        Some(h) => (
            h.text as u8
                | ((h.hcrc as u8) << 1)
                | ((h.filename.is_some() as u8) << 3)
                | ((h.comment.is_some() as u8) << 4),
            h.time,
            h.os,
            h.filename.as_ref(),
            h.comment.as_ref(),
        ),
        None => (0u8, 0u32, 3u8, None, None),
    };
    out.extend_from_slice(&[0x1f, 0x8b, 0x08, flg]);
    out.extend_from_slice(&mtime.to_le_bytes());
    out.extend_from_slice(&[xfl, os]);
    for (s, term) in [(name, true), (comment, true)] {
        if let Some(v) = s {
            out.extend_from_slice(v);
            if term {
                out.push(0);
            }
        }
    }
    // RFC 1952 order: FHCRC comes AFTER FNAME/FCOMMENT and covers every
    // header byte before it (oracle-pinned: crc 1 → 1d26; with
    // filename+comment → 0d1d).
    if header.as_ref().map(|h| h.hcrc).unwrap_or(false) {
        out.extend_from_slice(&(crc32(out, 0) as u16).to_le_bytes());
    }
}

fn write_gz_footer(out: &mut Vec<u8>, data: &[u8]) {
    out.extend_from_slice(&crc32(data, 0).to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
}

fn gunzip_cmd(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let users = &args[2..];
    // Oracle-pinned: the user-arg count must be odd (data + option
    // pairs); the usage message embeds user arg 0 (WrongNumArgs skip=2
    // renders objv[2]).  A bare call segfaults the oracle — rtcl
    // reports the arity error.
    if users.is_empty() || users.len() % 2 == 0 {
        let first = users.first().map(|v| v.as_str()).unwrap_or("");
        return Err(wrong_args(
            &format!("zlib gunzip {}", first),
            "data ?-headerVar varName?",
        ));
    }
    let data = bytes_of(interp, &users[0])?;
    let mut bufsize = 4096usize;
    let mut header_var: Option<String> = None;
    let mut i = 1;
    while i < users.len() {
        let opt = resolve_option(interp, &["-buffersize", "-headerVar"], users[i].as_str())?;
        if opt == "-buffersize" {
            bufsize = buffer_size_of(interp, &users[i + 1])?;
        } else {
            header_var = Some(users[i + 1].as_str().to_string());
        }
        i += 2;
    }
    match gunzip_one_shot(&data, bufsize) {
        Ok((out, hdr)) => {
            if let Some(name) = header_var {
                interp.set_var(&name, hdr)?;
            }
            Ok(value_of_bytes(&out))
        }
        Err(ze) => Err(raise(interp, ze)),
    }
}

/// Parse a gzip header; returns (header length, header dict entries in
/// tclsh's ExtractHeader order).
fn parse_gzip_header(input: &[u8]) -> std::result::Result<(usize, Vec<Value>), GzErr> {
    if input.len() < 10 || input[0] != 0x1f || input[1] != 0x8b || input[2] != 8 {
        return Err(GzErr::Data);
    }
    let flg = input[3];
    let (text, hcrc_flag) = (flg & 1 != 0, flg & 2 != 0);
    let time = u32::from_le_bytes(input[4..8].try_into().unwrap());
    let os = input[9];
    let mut pos = 10usize;
    if flg & 4 != 0 {
        if input.len() < pos + 2 {
            return Err(GzErr::Stream);
        }
        let xlen = u16::from_le_bytes(input[pos..pos + 2].try_into().unwrap()) as usize;
        pos += 2;
        if input.len() < pos + xlen {
            return Err(GzErr::Stream);
        }
        pos += xlen;
    }
    let mut filename = None;
    let mut comment = None;
    if flg & 8 != 0 {
        filename = Some(read_nul_string(input, &mut pos).ok_or(GzErr::Stream)?);
    }
    if flg & 16 != 0 {
        comment = Some(read_nul_string(input, &mut pos).ok_or(GzErr::Stream)?);
    }
    if hcrc_flag {
        if input.len() < pos + 2 {
            return Err(GzErr::Stream);
        }
        pos += 2; // HCRC is reported by zlib but never verified by tcl
    }
    let mut dict: Vec<Value> = Vec::new();
    let mut pair = |k: &str, v: Value| {
        dict.push(Value::from_str(k));
        dict.push(v);
    };
    if let Some(c) = comment {
        pair("comment", value_of_bytes(&c));
    }
    pair("crc", Value::from_str(if hcrc_flag { "1" } else { "0" }));
    if let Some(n) = filename {
        pair("filename", value_of_bytes(&n));
    }
    if os != 255 {
        pair("os", Value::from_int(os as i64));
    }
    if time != 0 {
        pair("time", Value::from_int(time as i64));
    }
    pair(
        "type",
        Value::from_str(if text { "text" } else { "binary" }),
    );
    Ok((pos, dict))
}

fn read_nul_string(input: &[u8], pos: &mut usize) -> Option<Vec<u8>> {
    let start = *pos;
    while *pos < input.len() {
        if input[*pos] == 0 {
            let s = input[start..*pos].to_vec();
            *pos += 1;
            return Some(s);
        }
        *pos += 1;
    }
    None
}

enum GzErr {
    Data,
    Stream,
}

impl From<GzErr> for ZErr {
    fn from(e: GzErr) -> ZErr {
        match e {
            GzErr::Data => zdata(),
            GzErr::Stream => zstream(),
        }
    }
}

/// One-shot gunzip: header, raw inflate body, CRC32/ISIZE footer.  The
/// `-headerVar` dict carries `size` (the C adds it after ExtractHeader).
fn gunzip_one_shot(input: &[u8], bufsize: usize) -> std::result::Result<(Vec<u8>, Value), ZErr> {
    let (hdr_len, mut dict) = parse_gzip_header(input)?;
    let body = &input[hdr_len..];
    if body.len() < 8 {
        return Err(zstream());
    }
    let (out, consumed) = inflate_all(
        InflateState::new(DataFormat::Raw),
        &body[..body.len() - 8],
        bufsize,
    )?;
    let footer = &body[consumed..];
    if footer.len() < 8 {
        return Err(zstream());
    }
    let want_crc = u32::from_le_bytes(footer[0..4].try_into().unwrap());
    let want_len = u32::from_le_bytes(footer[4..8].try_into().unwrap());
    if want_crc != crc32(&out, 0) || want_len != out.len() as u32 {
        return Err(zdata());
    }
    dict.push(Value::from_str("size"));
    dict.push(Value::from_int(out.len() as i64));
    Ok((out, Value::from_list(&dict)))
}

// ── zlib::pkgconfig（oracle tclZlib.c 的独立 ensemble 命令——
// zlib.test 1.3 钉形：list → zlibVersion、get zlibVersion → 1.3.1）──

/// `zlib::pkgconfig subcommand ?arg?`——oracle 的编译期 zlib 配置查询
/// 面（rtcl 的对齐值钉 oracle 字节：引擎 = zlib 1.3.1 兼容域）。
pub fn cmd_zlib_pkgconfig(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    const USAGE: &str = "zlib::pkgconfig subcommand ?arg?";
    if args.len() < 2 {
        return Err(Error::wrong_args_msg(format!(
            "wrong # args: should be \"{}\"",
            USAGE
        )));
    }
    let bad_arity = |u: &str| Error::wrong_args_msg(format!("wrong # args: should be \"{}\"", u));
    match args[1].as_str() {
        "list" | "li" | "lis" => {
            if args.len() != 2 {
                return Err(bad_arity("zlib::pkgconfig list"));
            }
            Ok(Value::from_str("zlibVersion"))
        }
        "get" | "g" | "ge" => {
            if args.len() != 3 {
                return Err(bad_arity("zlib::pkgconfig get key"));
            }
            match args[2].as_str() {
                "zlibVersion" => Ok(Value::from_str("1.3.1")),
                _ => Err(tcl_err("key not known")),
            }
        }
        other => Err(tcl_err(format!(
            "bad subcommand \"{}\": must be get or list",
            other
        ))),
    }
}

// ── zlib push（活通道变换——channel_zlib.rs 的包装栈） ───────────────

/// push mode 前缀解析（oracle 钉形）：bad mode 与 ambiguous mode 两案
/// 分列（EC 均 TCL LOOKUP INDEX mode）。
fn resolve_push_mode<'t>(interp: &mut Interp, table: &[&'t str], s: &str) -> Result<&'t str> {
    let (hit, count) = prefix_hit(table, s);
    if let Some(t) = hit {
        return Ok(t);
    }
    set_error_code(interp, &ec::lookup_index_mode(s));
    let kind = if count > 1 { "ambiguous" } else { "bad" };
    Err(tcl_err(format!(
        "{} mode \"{}\": must be {}",
        kind,
        s,
        render_choices(table)
    )))
}

const MODES: &[&str] = &[
    "compress",
    "decompress",
    "deflate",
    "gunzip",
    "gzip",
    "inflate",
];

fn mode_of(name: &str) -> ZMode {
    match name {
        "compress" => ZMode::CompZlib,
        "decompress" => ZMode::DecZlib,
        "deflate" => ZMode::CompRaw,
        "gunzip" => ZMode::DecGzip,
        "gzip" => ZMode::CompGzip,
        _ => ZMode::DecRaw,
    }
}

fn push_cmd(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 4 {
        return Err(wrong_args_f(
            interp,
            "zlib",
            "push mode channel ?options...?",
        ));
    }
    let modename = args[2].as_str();
    let modename = resolve_push_mode(interp, MODES, modename)?;
    let zmode = mode_of(modename);
    let chan = args[3].as_str().to_string();
    if !interp.channels.contains(&chan) {
        return Err(super::chan_not_found(interp, &chan));
    }
    // 方向检查先于选项校验（oracle：`zlib push deflate stdin -level 99`
    // 报方向错）。压缩面要可写、解压面要可读（EC TCL ZIP UNWRITABLE /
    // UNREADABLE——与 chan 无关的 zlib 专属码）。
    let (ch_read, ch_write) = {
        let ch = interp.channels.get(&chan).unwrap();
        (ch.is_readable(), ch.is_writable())
    };
    if zmode.compressing() && !ch_write {
        set_error_code(interp, ec::TCL_ZIP_UNWRITABLE);
        return Err(tcl_err(
            "compression may only be applied to writable channels",
        ));
    }
    if !zmode.compressing() && !ch_read {
        set_error_code(interp, ec::TCL_ZIP_UNREADABLE);
        return Err(tcl_err(
            "decompression may only be applied to readable channels",
        ));
    }
    // 选项在通道之后（`zlib push deflate -level 1 $w` 报 can not find
    // channel named "-level"——oracle 实测）；三选项全模式同表。
    let mut level: Option<u8> = None;
    let mut gz_header: Option<GzHeaderOpts> = None;
    let mut dict_echo = String::new();
    let mut dict_bytes: Option<Vec<u8>> = None;
    let mut i = 4;
    while i < args.len() {
        let optname = args[i].as_str();
        let opt = resolve_option(interp, &["-dictionary", "-header", "-level"], optname)?;
        let Some(value) = args.get(i + 1) else {
            // 值缺失：`value missing for <opt> option`（EC TCL ZIP NOVAL）。
            set_error_code(interp, ec::TCL_ZIP_NOVAL);
            return Err(tcl_err(format!("value missing for {} option", optname)));
        };
        match opt {
            "-level" => level = Some(level_of(interp, Some(value))?),
            "-dictionary" => {
                // 解析 + 校验（BYTES 错误面）；压缩侧写 FDICT 头、解压
                // 侧识别/剥离（payload 不引用字典——DIVERGENCES），
                // fconfigure -dictionary 回显原值。
                dict_bytes = Some(bytes_of(interp, value)?);
                dict_echo = value.as_str().to_string();
            }
            "-header" => {
                // gzip 压缩头字段（写侧）；gunzip 侧也接受（校验 dict，
                // 内容弃置——oracle 同形：传 dict 值、读侧自产）。
                gz_header = Some(parse_gz_header_dict(interp, value)?);
            }
            _ => unreachable!("resolve_option 已收窄"),
        }
        i += 2;
    }
    let level = match level {
        Some(l) => l,
        None => level_of(interp, None)?,
    };
    let engine = ZStreamState::new(zmode, level, gz_header.clone(), dict_bytes);
    let buffering = interp
        .channels
        .config(&chan)
        .map(|c| c.buffering)
        .unwrap_or(crate::channel::Buffering::Full);
    let inner = interp
        .channels
        .take_keep_config(&chan)
        .unwrap_or_else(|| unreachable!("contains 已核对"));
    let wrapper =
        crate::channel_zlib::ZlibTransformChannel::new(inner, engine, zmode, dict_echo, buffering);
    interp
        .channels
        .install_transformed(&chan, Box::new(wrapper));
    // tclsh 9.1：push 返回原通道名（名字不变，chan names 不增不减）。
    Ok(Value::from_str(&chan))
}

// ── stream objects ─────────────────────────────────────────────────

/// Stream mode (the six `zlib stream` modes).  pub(crate)：channel_zlib
/// 的活通道变换包装复用同一引擎。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ZMode {
    CompZlib, // compress
    DecZlib,  // decompress
    CompRaw,  // deflate
    DecGzip,  // gunzip
    CompGzip, // gzip
    DecRaw,   // inflate
}

impl ZMode {
    pub(crate) fn compressing(self) -> bool {
        matches!(self, ZMode::CompZlib | ZMode::CompRaw | ZMode::CompGzip)
    }
    fn format(self) -> Option<DataFormat> {
        match self {
            ZMode::DecZlib => Some(DataFormat::Zlib),
            // gunzip's body is raw deflate (the container is parsed by
            // hand around it).
            ZMode::DecRaw | ZMode::DecGzip => Some(DataFormat::Raw),
            _ => None,
        }
    }
    pub(crate) fn uses_crc(self) -> bool {
        self == ZMode::CompGzip || self == ZMode::DecGzip
    }
}

#[derive(PartialEq)]
pub(crate) enum PutFlush {
    None,
    Sync,
    Full,
    Finish,
}

impl PutFlush {
    fn tdefl(self) -> TDEFLFlush {
        match self {
            PutFlush::None => TDEFLFlush::None,
            PutFlush::Sync => TDEFLFlush::Sync,
            PutFlush::Full => TDEFLFlush::Full,
            PutFlush::Finish => TDEFLFlush::Finish,
        }
    }
}

/// Streaming compression object state, owned by the Interp and keyed by
/// the instance command name (`::tcl::zlib::streamcmd_N`).
pub struct ZStreamState {
    mode: ZMode,
    level: u8,
    compressor: Option<CompressorOxide>,
    inflater: Option<InflateState>,
    /// Unconsumed input (decompress modes).
    pending: Vec<u8>,
    /// Produced-but-undrained output.
    out_buf: Vec<u8>,
    /// zlib's z_stream.adler view: adler32 (zlib/raw) or crc32 (gzip) of
    /// the data seen so far — input-driven when compressing, drained-
    /// output-driven when decompressing.
    checksum: u32,
    /// gzip stream: header fields to write (None → tclsh's memset-0
    /// gz_header: OS=0, MTIME=0).
    gz_out_header: Option<GzHeaderOpts>,
    gz_header_emitted: bool,
    /// gunzip stream: header dict extracted from the data (no `size` —
    /// the C's ExtractHeader only).  键值对（Send 面：channel_zlib 的
    /// 变换包装持引擎，Value 非透线程——字符串形态足够三处渲染）。
    gz_header_dict: Option<Vec<(String, String)>>,
    /// gunzip stream: full-body checksum/length for footer verification
    /// (independent of the drained window).
    gz_body_crc: u32,
    gz_body_len: u64,
    gz_phase: GzPhase,
    /// gunzip 尾校验失败的具体面（channel_zlib 的 oracle 文案分类用：
    /// crc → incorrect data check、ISIZE → incorrect length check）。
    gz_footer_fail: Option<GzFooterFail>,
    /// Total input bytes fed to a compressing stream (gzip ISIZE).
    input_total: u64,
    finalized: bool,
    end_seen: bool,
    /// 预设字典（FDICT）：压缩侧写进 zlib 头 + adler；解压侧用于
    /// 识别/剥离 FDICT 头（payload 不引用字典——见 DIVERGENCES）。
    dict: Option<Vec<u8>>,
    /// DecZlib 头已处理（FDICT 检查/剥离一次性）。
    zlib_dec_header_done: bool,
}

#[derive(PartialEq, Clone, Copy)]
pub(crate) enum GzPhase {
    NeedHeader,
    Body,
    Footer,
    Done,
}

/// gunzip 尾部校验失败面。
#[derive(PartialEq, Clone, Copy, Debug)]
pub(crate) enum GzFooterFail {
    Crc,
    Length,
}

macro_rules! zget {
    ($($name:ident() -> $ret:ty { $field:ident })*) => {
        $(pub(crate) fn $name(&self) -> $ret { self.$field })*
    };
}

impl ZStreamState {
    zget! {
        checksum() -> u32 { checksum }
        gz_phase() -> GzPhase { gz_phase }
        gz_footer_fail() -> Option<GzFooterFail> { gz_footer_fail }
    }
    pub(crate) fn new(
        mode: ZMode,
        level: u8,
        gz_header: Option<GzHeaderOpts>,
        dict: Option<Vec<u8>>,
    ) -> Self {
        // CompZlib also compresses RAW: the zlib wrapper (78xx header +
        // adler32 trailer) is written by hand around it, like gzip.
        let compressor = if mode.compressing() {
            Some(CompressorOxide::new(comp_flags(level as i32, -15)))
        } else {
            None
        };
        let inflater = mode.format().map(InflateState::new);
        let mut state = ZStreamState {
            mode,
            level,
            compressor,
            inflater,
            pending: Vec::new(),
            out_buf: Vec::new(),
            // z_stream.adler view: adler32 starts at 1, crc32 at 0; RAW
            // streams never update it (zlib computes no raw checksum).
            checksum: if mode.uses_crc() { 0 } else { 1 },
            gz_out_header: if mode == ZMode::CompGzip {
                gz_header
            } else {
                None
            },
            gz_header_emitted: false,
            gz_header_dict: None,
            gz_body_crc: 0,
            gz_body_len: 0,
            gz_phase: GzPhase::NeedHeader,
            gz_footer_fail: None,
            input_total: 0,
            finalized: false,
            end_seen: false,
            dict: None,
            zlib_dec_header_done: false,
        };
        if let Some(d) = dict {
            if let Some(c) = state.compressor.as_mut() {
                c.set_dictionary(&d);
            }
            if let Some(inf) = state.inflater.as_mut() {
                inf.set_dictionary(&d);
            }
            state.dict = Some(d);
        }
        state
    }

    /// put -dictionary / fconfigure -dictionary：设定预设字典并装入引擎
    /// （压缩侧 = LZ 历史；解压侧 = 窗口预置；均为 fork 新增面）。
    pub(crate) fn set_dictionary(&mut self, dict: Vec<u8>) {
        if let Some(c) = self.compressor.as_mut() {
            if !self.gz_header_emitted {
                c.set_dictionary(&dict);
            }
        }
        if let Some(inf) = self.inflater.as_mut() {
            inf.set_dictionary(&dict);
        }
        self.dict = Some(dict);
    }

    // ── channel_zlib（活通道变换包装）的引擎缝 ──────────────────────

    /// 压缩侧累计输出的搬移（fconfig 用不到；包装的定稿写出用）。
    pub(crate) fn take_output(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.out_buf)
    }

    /// 解压流是否已收束（raw/zlib 尾块、gunzip 尾校验完成）。包装的
    /// EOF 位 = 流收束且排水尽（oracle：流尾即变换通道 EOF，底层残余
    /// 字节无视——trailing-bytes 钉形）。
    pub(crate) fn stream_done(&self) -> bool {
        !self.mode.compressing() && self.eof()
    }

    /// 是否 zlib 格式（DecZlib）——channel_zlib 的 CMF/FLG 前置头检查
    /// 判定面（gunzip 容器头在 gzip 解析内、inflate 是 raw）。
    pub(crate) fn zlib_format(&self) -> bool {
        self.mode == ZMode::DecZlib
    }

    /// gzip 容器形判别（fconfigure 设置面 bad-option 列表按形分派——
    /// oracle ZlibTransformSetOption 的 gzipChanOptions/gunzipChanOptions
    /// 分支，tclZlib.c 3577）。
    /// 流尾后的未消费输入（多流拼接面，zlib-13.2）：end_seen 后
    /// pending 里剩下的字节 = 内层通道被过读的下一条流前缀。
    pub(crate) fn pending_leftover(&self) -> usize {
        self.pending.len() * (self.end_seen as usize)
    }

    /// 清空 pending（流尾 seek 回退后调用——余量已归还内层通道）。
    pub(crate) fn clear_pending(&mut self) {
        self.pending.clear();
    }

    pub(crate) fn gzip_format(&self) -> bool {
        self.mode.uses_crc()
    }

    /// 空输入冲刷（fconfigure -flush 面，oracle tclZlib.c
    /// ZlibTransformFlush 的 deflate(strm, Z_SYNC_FLUSH/Z_FULL_FLUSH)
    /// 语义）：滞留块补哨兵使已喂数据立即可解。绕过 [`Self::put`] 的
    /// 空输入早退（流命令 `$s flush` 的 no-op 契约不变——oracle
    /// tclZlib.c 1284 空输入非 Finish 直接放行）。
    pub(crate) fn flush_only(&mut self, flush: PutFlush) -> std::result::Result<(), ZErr> {
        if !self.mode.compressing() || self.finalized {
            return Ok(());
        }
        let mflush = flush.tdefl();
        compress_feed(
            self.compressor.as_mut().unwrap(),
            &[],
            &mut self.out_buf,
            mflush,
        )
        .map_err(|_| zdata())
    }

    /// 压缩/解压侧判别（channel_zlib 的写/读路径分派面）。
    pub(crate) fn compressing(&self) -> bool {
        self.mode.compressing()
    }

    /// gunzip 的 `-header` 字典渲染：引擎未跑到 = memset-0 常量视图，
    /// 跑到 = parse_gzip_header 的字典（与 `$s header` 两态同源——
    /// fconfigure -header 全查询/单键查询的值面）。
    pub(crate) fn gz_header_view(&self) -> String {
        match &self.gz_header_dict {
            Some(dict) => {
                let v: Vec<Value> = dict
                    .iter()
                    .flat_map(|(k, val)| [Value::from_str(k), Value::from_str(val)])
                    .collect();
                Value::from_list(&v).as_str().to_string()
            }
            None => "comment {} crc 0 filename {} os 0 type binary".to_string(),
        }
    }

    pub(crate) fn eof(&self) -> bool {
        if self.mode.compressing() {
            false
        } else {
            self.end_seen
                && self.out_buf.is_empty()
                && (self.mode != ZMode::DecGzip || self.gz_phase == GzPhase::Done)
        }
    }

    fn reset(&mut self) {
        if let Some(c) = &mut self.compressor {
            *c = CompressorOxide::new(comp_flags(self.level as i32, -15));
        }
        if let Some(fmt) = self.mode.format() {
            self.inflater = Some(InflateState::new(fmt));
        }
        self.pending.clear();
        self.out_buf.clear();
        self.checksum = if self.mode.uses_crc() { 0 } else { 1 };
        self.gz_header_dict = None;
        self.gz_body_crc = 0;
        self.gz_body_len = 0;
        self.gz_phase = GzPhase::NeedHeader;
        self.gz_footer_fail = None;
        self.input_total = 0;
        self.finalized = false;
        self.end_seen = false;
        // A gzip stream's out-header survives reset (the dict is a
        // creation option); the emitted flag restarts with the reset.
        self.gz_header_emitted = false;
        self.zlib_dec_header_done = false;
    }

    /// `put ?-flush-opt? data`: feed input (compress) or buffer it
    /// (decompress; the work happens at get time).
    pub(crate) fn put(&mut self, data: &[u8], flush: PutFlush) -> std::result::Result<(), ZErr> {
        if !self.mode.compressing() {
            self.pending.extend_from_slice(data);
            return self.preprocess_zlib_dec_header();
        }
        if self.finalized {
            return Err(zstream());
        }
        // "Must not do a zero-length compress unless finalizing" (tclZlib.c).
        if data.is_empty() && flush != PutFlush::Finish {
            return Ok(());
        }
        match self.mode {
            ZMode::CompZlib => self.checksum = adler32(data, self.checksum),
            ZMode::CompGzip => self.checksum = crc32(data, self.checksum),
            _ => {}
        }
        self.input_total += data.len() as u64;
        if matches!(self.mode, ZMode::CompZlib | ZMode::CompGzip) && !self.gz_header_emitted {
            if self.mode == ZMode::CompGzip {
                let mut h = Vec::new();
                write_gz_header(&mut h, self.level, &self.gz_out_header);
                self.out_buf.extend_from_slice(&h);
            } else {
                // zlib wrapper header (78xx; FLEVEL-derived FLG)；有预设字典
                // 时置 FDICT 并附字典 adler32（zlib-8.8）。
                self.out_buf
                    .extend_from_slice(&zlib_wrapper_header(self.level, self.dict.is_some()));
                if let Some(d) = &self.dict {
                    self.out_buf.extend_from_slice(&adler32(d, 0).to_be_bytes());
                }
            }
            self.gz_header_emitted = true;
        }
        let mflush = flush.tdefl();
        if !data.is_empty() || mflush != TDEFLFlush::None {
            compress_feed(
                self.compressor.as_mut().unwrap(),
                data,
                &mut self.out_buf,
                mflush,
            )
            .map_err(|_| zdata())?;
        }
        if mflush == TDEFLFlush::Finish {
            self.finalized = true;
            match self.mode {
                ZMode::CompGzip => {
                    self.out_buf.extend_from_slice(&self.checksum.to_le_bytes());
                    self.out_buf
                        .extend_from_slice(&(self.input_total as u32).to_le_bytes());
                }
                ZMode::CompZlib => self.out_buf.extend_from_slice(&self.checksum.to_be_bytes()),
                _ => {}
            }
        }
        Ok(())
    }

    /// DecZlib 头一次性处理（FDICT）：无字典 → need dictionary（带字典
    /// adler）；有字典 → 去掉 FDICT 位与 4 字节 adler（payload 与字典
    /// 无关，miniz 按普通 zlib 流解码——DIVERGENCES 在案）。
    fn preprocess_zlib_dec_header(&mut self) -> std::result::Result<(), ZErr> {
        if self.mode != ZMode::DecZlib || self.zlib_dec_header_done || self.pending.len() < 2 {
            return Ok(());
        }
        let (cmf, flg) = (self.pending[0], self.pending[1]);
        if !valid_zlib_header(cmf, flg) || (flg & 0x20) == 0 {
            self.zlib_dec_header_done = true;
            return Ok(());
        }
        if self.pending.len() < 6 {
            return Ok(());
        }
        let adler = u32::from_be_bytes(self.pending[2..6].try_into().unwrap());
        if self.dict.is_none() {
            return Err(need_dict(adler));
        }
        let mut nf = flg & 0xC0;
        while ((cmf as u32) * 256 + nf as u32) % 31 != 0 {
            nf += 1;
        }
        let mut rewritten = Vec::with_capacity(self.pending.len() - 4);
        rewritten.extend_from_slice(&[cmf, nf]);
        rewritten.extend_from_slice(&self.pending[6..]);
        self.pending = rewritten;
        self.zlib_dec_header_done = true;
        Ok(())
    }

    /// `get ?count?`: drive the decompressor over pending input, then
    /// drain up to count bytes (count < 0 → all).
    pub(crate) fn get(&mut self, count: i64) -> std::result::Result<Vec<u8>, ZErr> {
        if !self.mode.compressing() {
            self.process_pending()?;
        }
        let n = if count < 0 {
            self.out_buf.len()
        } else {
            (count as usize).min(self.out_buf.len())
        };
        let drained: Vec<u8> = self.out_buf.drain(..n).collect();
        if !drained.is_empty() {
            // Checksum counts the bytes that have LEFT the stream (raw
            // inflate computes none).
            match self.mode {
                ZMode::DecZlib => self.checksum = adler32(&drained, self.checksum),
                ZMode::DecGzip => self.checksum = crc32(&drained, self.checksum),
                _ => {}
            }
        }
        Ok(drained)
    }

    /// Drive the decompressor over pending input into out_buf.
    fn process_pending(&mut self) -> std::result::Result<(), ZErr> {
        if self.mode == ZMode::DecGzip {
            return self.process_gzip();
        }
        let mut consumed_total = 0usize;
        let mut result = Ok(());
        loop {
            if self.end_seen {
                break;
            }
            if consumed_total >= self.pending.len() {
                if self.finalized {
                    result = Err(zstream());
                }
                break;
            }
            let mut window = vec![0u8; CHUNK];
            let res = inflate(
                self.inflater.as_mut().unwrap(),
                &self.pending[consumed_total..],
                &mut window,
                MZFlush::None,
            );
            consumed_total += res.bytes_consumed;
            self.out_buf.extend_from_slice(&window[..res.bytes_written]);
            match res.status {
                Ok(MZStatus::StreamEnd) => {
                    self.end_seen = true;
                    break;
                }
                Ok(_) | Err(miniz_oxide::MZError::Buf)
                    if res.bytes_written + res.bytes_consumed > 0 => {}
                Ok(_) | Err(miniz_oxide::MZError::Buf) => {
                    if self.finalized {
                        result = Err(zstream());
                    }
                    break;
                }
                Err(_) => {
                    result = Err(zdata());
                    break;
                }
            }
        }
        self.pending.drain(..consumed_total.min(self.pending.len()));
        if result.is_err() {
            self.pending.clear();
        }
        result
    }

    /// gunzip stream: header parse → body inflate → footer verify.
    fn process_gzip(&mut self) -> std::result::Result<(), ZErr> {
        loop {
            match self.gz_phase {
                GzPhase::NeedHeader => match parse_gzip_header(&self.pending) {
                    Ok((hdr_len, dict)) => {
                        self.gz_header_dict = Some(
                            dict.chunks_exact(2)
                                .map(|kv| (kv[0].as_str().to_string(), kv[1].as_str().to_string()))
                                .collect(),
                        );
                        self.pending.drain(..hdr_len);
                        self.gz_phase = GzPhase::Body;
                    }
                    Err(GzErr::Data) => return Err(zdata()),
                    Err(GzErr::Stream) => return Ok(()),
                },
                GzPhase::Body => {
                    if self.end_seen {
                        self.gz_phase = GzPhase::Footer;
                        continue;
                    }
                    if self.pending.is_empty() {
                        return Ok(());
                    }
                    let mut window = vec![0u8; CHUNK];
                    let res = inflate(
                        self.inflater.as_mut().unwrap(),
                        &self.pending,
                        &mut window,
                        MZFlush::None,
                    );
                    self.pending.drain(..res.bytes_consumed);
                    let produced = &window[..res.bytes_written];
                    self.gz_body_crc = crc32(produced, self.gz_body_crc);
                    self.gz_body_len += produced.len() as u64;
                    self.out_buf.extend_from_slice(produced);
                    match res.status {
                        Ok(MZStatus::StreamEnd) => self.end_seen = true,
                        Ok(_) | Err(miniz_oxide::MZError::Buf)
                            if res.bytes_written + res.bytes_consumed == 0 =>
                        {
                            return Ok(())
                        }
                        Err(_) => return Err(zdata()),
                        _ => {}
                    }
                }
                GzPhase::Footer => {
                    if self.pending.len() < 8 {
                        return Ok(());
                    }
                    let c = u32::from_le_bytes(self.pending[0..4].try_into().unwrap());
                    let n = u32::from_le_bytes(self.pending[4..8].try_into().unwrap());
                    if c != self.gz_body_crc || n != self.gz_body_len as u32 {
                        self.gz_footer_fail = Some(if c != self.gz_body_crc {
                            GzFooterFail::Crc
                        } else {
                            GzFooterFail::Length
                        });
                        return Err(zdata());
                    }
                    self.pending.drain(..8);
                    self.gz_phase = GzPhase::Done;
                    self.end_seen = true;
                }
                GzPhase::Done => {
                    self.pending.clear();
                    return Ok(());
                }
            }
        }
    }
}

/// `zlib stream mode ?-option value ...?` — creates the instance command.
fn stream_cmd(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let users = &args[2..];
    // Odd user count (mode + pairs); even → wrongargs (oracle-pinned).
    if users.is_empty() || users.len() % 2 == 0 {
        return Err(wrong_args_f(
            interp,
            "zlib",
            "stream mode ?-option value...?",
        ));
    }
    let modename = users[0].as_str();
    let mode = prefix_hit(MODES, modename).0.ok_or_else(|| {
        set_error_code(interp, &ec::lookup_index_mode(&modename));
        tcl_err(format!(
            "bad mode \"{}\": must be {}",
            modename,
            render_choices(MODES)
        ))
    })?;
    let mode = mode_of(mode);
    // Per-mode option tables (oracle-pinned bad-option messages).
    let optnames: &[&str] = match mode {
        ZMode::CompZlib | ZMode::CompRaw => &["-dictionary", "-level"],
        ZMode::DecZlib | ZMode::DecRaw => &["-dictionary"],
        ZMode::CompGzip => &["-header", "-level"],
        ZMode::DecGzip => &[],
    };
    let mut level: Option<u8> = None;
    let mut dict: Option<Vec<u8>> = None;
    let mut gz_header: Option<GzHeaderOpts> = None;
    let mut i = 1;
    while i < users.len() {
        let optname = users[i].as_str();
        let opt = resolve_option(interp, optnames, optname)?;
        let value = &users[i + 1];
        match opt {
            "-level" => level = Some(level_of(interp, Some(value))?),
            "-dictionary" => dict = Some(bytes_of(interp, value)?),
            "-header" => gz_header = Some(parse_gz_header_dict(interp, value)?),
            _ => unreachable!(),
        }
        i += 2;
    }
    let state = ZStreamState::new(mode, level.unwrap_or(6), gz_header, dict);
    interp.zlib.zlib_stream_seq += 1;
    let name = format!("::tcl::zlib::streamcmd_{}", interp.zlib.zlib_stream_seq);
    interp.zlib.zlib_streams.insert(name.clone(), state);
    interp.register_command(&name, zlib_stream_instance);
    Ok(Value::from_str(&name))
}

fn stream_opt_value<'a>(
    interp: &mut Interp,
    args: &'a [Value],
    i: usize,
    last: usize,
    msg: &str,
) -> Result<&'a Value> {
    if i == last - 1 {
        set_error_code(interp, ec::TCL_ZIP_NOVAL);
        return Err(tcl_err(msg));
    }
    Ok(&args[i + 1])
}

/// The per-instance command: `$s sub ?args?` — state lives in
/// `interp.zlib.zlib_streams[args[0]]`.
fn zlib_stream_instance(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    const CMDS: &[&str] = &[
        "add",
        "checksum",
        "close",
        "eof",
        "finalize",
        "flush",
        "fullflush",
        "get",
        "header",
        "put",
        "reset",
    ];
    let raw_name = args[0].as_str().to_string();
    if args.len() < 2 {
        return Err(wrong_args(&raw_name, "option data ?...?"));
    }
    let q = super::namespace::qualify(
        interp.syms.borrow().get(interp.current_namespace),
        &raw_name,
    );
    let name = [raw_name.clone(), q]
        .into_iter()
        .find(|k| interp.zlib.zlib_streams.contains_key(k))
        .ok_or_else(|| Error::invalid_command(raw_name))?;
    let subname = args[1].as_str();
    let sub = resolve_option(interp, CMDS, subname)?;
    macro_rules! no_args {
        () => {
            if args.len() != 2 {
                return Err(wrong_args(&name, subname));
            }
        };
    }
    match sub {
        "close" => {
            interp.zlib.zlib_streams.remove(&name);
            interp.delete_command(&name)?;
            Ok(Value::empty())
        }
        "checksum" => {
            no_args!();
            Ok(Value::from_int(
                interp.zlib.zlib_streams.get(&name).unwrap().checksum as i64,
            ))
        }
        "eof" => {
            no_args!();
            let eof = interp.zlib.zlib_streams.get(&name).unwrap().eof();
            Ok(Value::from_int(eof as i64))
        }
        "header" => {
            no_args!();
            let st = interp.zlib.zlib_streams.get(&name).unwrap();
            if st.mode != ZMode::DecGzip {
                fmsg!(
                    interp,
                    ec::TCL_ZIP_BADOP,
                    "only gunzip streams can produce header information"
                );
            }
            match &st.gz_header_dict {
                Some(d) => {
                    // Processed view (oracle-pinned): real fields, but
                    // the comment VALUE reads back empty — tcl copies it
                    // through a buffer zlib never fills on the stream
                    // path (one-shot -headerVar does report it).
                    let v: Vec<Value> = d
                        .iter()
                        .flat_map(|(k, val)| {
                            [
                                Value::from_str(k),
                                if k == "comment" {
                                    Value::empty()
                                } else {
                                    Value::from_str(val)
                                },
                            ]
                        })
                        .collect();
                    Ok(Value::from_list(&v))
                }
                // Unprocessed view (oracle-pinned): the memset-0
                // gz_header shape — comment/filename keys with empty
                // values, crc 0, os 0, type binary, no time, no size.
                None => Ok(Value::from_list(&[
                    Value::from_str("comment"),
                    Value::empty(),
                    Value::from_str("crc"),
                    Value::from_str("0"),
                    Value::from_str("filename"),
                    Value::empty(),
                    Value::from_str("os"),
                    Value::from_int(0),
                    Value::from_str("type"),
                    Value::from_str("binary"),
                ])),
            }
        }
        "reset" => {
            no_args!();
            interp.zlib.zlib_streams.get_mut(&name).unwrap().reset();
            Ok(Value::empty())
        }
        "finalize" | "flush" | "fullflush" => {
            no_args!();
            let flush = match sub {
                "finalize" => PutFlush::Finish,
                "flush" => PutFlush::Sync,
                _ => PutFlush::Full,
            };
            let putres = interp
                .zlib
                .zlib_streams
                .get_mut(&name)
                .unwrap()
                .put(&[], flush);
            putres.map_err(|ze| raise(interp, ze))?;
            Ok(Value::empty())
        }
        "get" => {
            if args.len() > 3 {
                return Err(wrong_args(&name, "?count?"));
            }
            let count = match args.get(2) {
                Some(v) => wide_of(v).map_err(|e| int_parse_err(interp, e))?,
                None => -1,
            };
            let getres = interp.zlib.zlib_streams.get_mut(&name).unwrap().get(count);
            let out = getres.map_err(|ze| raise(interp, ze))?;
            Ok(value_of_bytes(&out))
        }
        "put" | "add" => {
            // add = put + get (get all, or up to the -buffer size).
            let optnames: &[&str] = if sub == "add" {
                &[
                    "-buffer",
                    "-dictionary",
                    "-finalize",
                    "-flush",
                    "-fullflush",
                ]
            } else {
                &["-dictionary", "-finalize", "-flush", "-fullflush"]
            };
            let mut flush = PutFlush::None;
            let mut seen_flush = false;
            let mut bufsize: i64 = -1;
            let mut dict_opt: Option<Vec<u8>> = None;
            let mut i = 2usize;
            let last = args.len() - 1;
            while i < last {
                let optname = args[i].as_str();
                let opt = resolve_option(interp, optnames, optname)?;
                match opt {
                    "-flush" | "-fullflush" | "-finalize" => {
                        if seen_flush {
                            fmsg!(
                                interp,
                                ec::TCL_ZIP_EXCLUSIVE,
                                "\"-flush\", \"-fullflush\" and \"-finalize\" options are mutually exclusive"
                            );
                        }
                        seen_flush = true;
                        flush = match opt {
                            "-flush" => PutFlush::Sync,
                            "-fullflush" => PutFlush::Full,
                            _ => PutFlush::Finish,
                        };
                    }
                    "-buffer" => {
                        let v = stream_opt_value(interp, args, i, last, "\"-buffer\" option must be followed by integer decompression buffersize")?;
                        let n = wide_of(v).map_err(|e| int_parse_err(interp, e))?;
                        if !(1..=65536).contains(&n) {
                            fmsg!(
                                interp,
                                ec::TCL_VALUE_BUFFERSIZE,
                                "buffer size must be 1 to 65536"
                            );
                        }
                        bufsize = n;
                        i += 1;
                    }
                    "-dictionary" => {
                        let v = stream_opt_value(interp, args, i, last, "\"-dictionary\" option must be followed by compression dictionary bytes")?;
                        // 解压侧：识别/剥离 FDICT 头（有字典则不报
                        // need dictionary）；压缩侧：头未出时置 FDICT。
                        dict_opt = Some(bytes_of(interp, v)?);
                        i += 1;
                    }
                    _ => unreachable!(),
                }
                i += 1;
            }
            if let Some(d) = dict_opt {
                interp
                    .zlib
                    .zlib_streams
                    .get_mut(&name)
                    .unwrap()
                    .set_dictionary(d);
            }
            let data = bytes_of(interp, &args[last])?;
            if sub == "put" && data.is_empty() {
                // Oracle: `put -flush {}` / `put -finalize {}` with empty
                // data do nothing (the put layer drops zero-length
                // writes before the engine sees them).
                return Ok(Value::empty());
            }
            let putres = interp
                .zlib
                .zlib_streams
                .get_mut(&name)
                .unwrap()
                .put(&data, flush);
            putres.map_err(|ze| raise(interp, ze))?;
            if sub == "put" {
                // tclsh's put returns nothing — only `add` (= put + get)
                // drains and returns the produced bytes.
                return Ok(Value::empty());
            }
            let getres = interp
                .zlib
                .zlib_streams
                .get_mut(&name)
                .unwrap()
                .get(bufsize);
            let out = getres.map_err(|ze| raise(interp, ze))?;
            Ok(value_of_bytes(&out))
        }
        _ => unreachable!(),
    }
}
