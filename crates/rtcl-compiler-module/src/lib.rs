//! rtcl-compiler-module — standalone optional wasm module that compiles Tcl
//! source into independent `.wasm` modules (the `towasm` AOT artifact line).
//!
//! Independent from the engine (`rtcl_wasm_bg.wasm`), the stdlib module and
//! all JS bindings: this cdylib is built on its own for
//! `wasm32-unknown-unknown`, has **zero imports** (no wasm-bindgen, no
//! host functions, no engine dependency), and uses the numeric envelope ABI
//! shared with other rtcl wasm side modules (`docs/MODULARIZATION.md` §3):
//!
//! ```text
//! exports: rtcl_module_abi() -> i32 (=1)
//!          alloc(len: u32) -> *mut u8      (input buffer; cap 16 MiB)
//!          rtcl_mod_exec(in_ptr, in_len) -> i32 (0; errors are tag-1 values)
//!          res_ptr() -> *const u8
//!          res_len() -> u32
//!
//! input envelope:  u32 nwords | per word: u32 len + UTF-8 bytes
//! output envelope: u32 tag (0=ok, 1=error)
//!   ok    -> u32 nrecords | per record: u32 len + bytes
//!   error -> u32 nfields  | per field:  u32 len + bytes (code, message)
//! ```
//!
//! Ops:
//! - `version` → one text record.
//! - `compile <unit> <name> <flags> <source>` → `[wasm_bytes, manifest_text]`
//!   where `unit` is `script|fn|module|app`; `name` may be empty for script
//!   (or defaults to `module`/`app`), `flags` is `debug` or empty.
//! - `compile-b64 ...` → same inputs, text records `[base64(wasm), manifest]`
//!   (for Tcl-world command proxies whose records are UTF-8 text).
//!
//! Size is a design constraint for the optional module: compiled wasm bytes
//! come from the shared nanopass emitter (`rtcl-jit::aot-core`) without the
//! native-only `wasmparser` validation/manifest stack, and `build.sh` runs
//! Binaryen `-Oz` and enforces the artifact size budget.

#![allow(static_mut_refs)]

use rtcl_jit::aot;
use rtcl_jit::pass::EmitConfig;

const MODULE_ABI: i32 = 1;
const IN_CAP: usize = 16 * 1024 * 1024; // 16 MiB source envelope cap

static mut IN_BUF: Option<Vec<u8>> = None;
static mut RES_BUF: Option<Vec<u8>> = None;

#[no_mangle]
pub extern "C" fn rtcl_module_abi() -> i32 {
    MODULE_ABI
}

#[no_mangle]
pub extern "C" fn rtcl_compiler_abi() -> i32 {
    1
}

#[no_mangle]
pub extern "C" fn alloc(len: u32) -> *mut u8 {
    if len as usize > IN_CAP {
        return core::ptr::null_mut();
    }
    unsafe {
        let v = IN_BUF.get_or_insert_with(Vec::new);
        v.clear();
        v.resize(len as usize, 0);
        v.as_mut_ptr()
    }
}

#[no_mangle]
pub extern "C" fn res_ptr() -> *const u8 {
    unsafe {
        match &RES_BUF {
            Some(v) => v.as_ptr(),
            None => core::ptr::null(),
        }
    }
}

#[no_mangle]
pub extern "C" fn res_len() -> u32 {
    unsafe { RES_BUF.as_ref().map_or(0, |v| v.len() as u32) }
}

fn put_u32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}

fn put_record(v: &mut Vec<u8>, bytes: &[u8]) {
    put_u32(v, bytes.len() as u32);
    v.extend_from_slice(bytes);
}

fn ok_records(records: &[&[u8]]) -> Vec<u8> {
    let mut v = Vec::new();
    put_u32(&mut v, 0);
    put_u32(&mut v, records.len() as u32);
    for r in records {
        put_record(&mut v, r);
    }
    v
}

fn err_envelope(code: &str, msg: &str) -> Vec<u8> {
    let mut v = Vec::new();
    put_u32(&mut v, 1);
    put_u32(&mut v, 2);
    put_record(&mut v, code.as_bytes());
    put_record(&mut v, msg.as_bytes());
    v
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }
    fn u32(&mut self) -> Option<u32> {
        let end = self.pos.checked_add(4)?;
        let b = self.data.get(self.pos..end)?;
        self.pos = end;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn record(&mut self) -> Option<&'a [u8]> {
        let len = self.u32()? as usize;
        let end = self.pos.checked_add(len)?;
        let b = self.data.get(self.pos..end)?;
        self.pos = end;
        Some(b)
    }
}

fn decode_words(input: &[u8]) -> Option<Vec<&[u8]>> {
    let mut r = Reader::new(input);
    let n = r.u32()? as usize;
    if n > 16 {
        return None;
    }
    let mut words = Vec::with_capacity(n);
    for _ in 0..n {
        words.push(r.record()?);
    }
    Some(words)
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((input.len() + 2) / 3 * 4);
    let mut i = 0;
    while i + 3 <= input.len() {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8) | input[i + 2] as u32;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(TABLE[((n >> 6) & 63) as usize] as char);
        out.push(TABLE[(n & 63) as usize] as char);
        i += 3;
    }
    let rem = input.len() - i;
    if rem == 1 {
        let n = (input[i] as u32) << 16;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push('=');
        out.push('=');
    } else if rem == 2 {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8);
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(TABLE[((n >> 6) & 63) as usize] as char);
        out.push('=');
    }
    out
}

fn word_str<'a>(b: &'a [u8], what: &str) -> Result<&'a str, Vec<u8>> {
    core::str::from_utf8(b)
        .map_err(|_| err_envelope("EUSAGE", &format!("{what} is not valid UTF-8")))
}

fn run(input: &[u8]) -> Vec<u8> {
    let words = match decode_words(input) {
        Some(w) => w,
        None => return err_envelope("EUSAGE", "malformed request envelope"),
    };
    let Some(op) = words.first() else {
        return err_envelope("EUSAGE", "missing op word");
    };
    let op = match core::str::from_utf8(op) {
        Ok(s) => s,
        Err(_) => return err_envelope("EUSAGE", "op is not valid UTF-8"),
    };
    match op {
        "version" => {
            let info = format!(
                "rtcl-towasm 1\nmodule_abi={MODULE_ABI}\nartifact_abi=0x{:08x}\nunits=script,fn,module,app\n",
                rtcl_jit::abi::ABI_VERSION as u32
            );
            ok_records(&[info.as_bytes()])
        }
        "compile" | "compile-b64" => {
            let b64 = op == "compile-b64";
            if words.len() != 5 {
                return err_envelope("EUSAGE", "usage: compile <unit> <name> <flags> <source>");
            }
            let unit = match word_str(words[1], "unit") {
                Ok(s) => s,
                Err(e) => return e,
            };
            let name = match word_str(words[2], "name") {
                Ok(s) => s,
                Err(e) => return e,
            };
            let flags = match word_str(words[3], "flags") {
                Ok(s) => s,
                Err(e) => return e,
            };
            let source = match word_str(words[4], "source") {
                Ok(s) => s,
                Err(e) => return e,
            };
            let mut cfg = EmitConfig::default();
            for flag in flags.split(',').filter(|f| !f.is_empty()) {
                match flag {
                    "debug" => cfg.debug_info = true,
                    other => {
                        return err_envelope("EUSAGE", &format!("unknown compile flag '{other}'"));
                    }
                }
            }
            match aot::compile_raw(unit, name, source, &cfg) {
                Ok(art) => {
                    if b64 {
                        let encoded = base64_encode(&art.bytes);
                        ok_records(&[encoded.as_bytes(), art.manifest.as_bytes()])
                    } else {
                        ok_records(&[art.bytes.as_slice(), art.manifest.as_bytes()])
                    }
                }
                Err(msg) => {
                    let code = if msg.starts_with("parse") {
                        "EPARSE"
                    } else if msg.starts_with("emit") {
                        "EEMIT"
                    } else if msg.starts_with("unknown unit") || msg.starts_with("fn '") {
                        "EUSAGE"
                    } else {
                        "EINTERNAL"
                    };
                    err_envelope(code, &msg)
                }
            }
        }
        other => err_envelope("EUSAGE", &format!("unknown op '{other}'")),
    }
}

#[no_mangle]
pub extern "C" fn rtcl_mod_exec(in_ptr: *const u8, in_len: u32) -> i32 {
    let input: &[u8] = if in_ptr.is_null() {
        &[]
    } else {
        unsafe { core::slice::from_raw_parts(in_ptr, in_len as usize) }
    };
    let out = run(input);
    unsafe {
        RES_BUF = Some(out);
    }
    0
}
