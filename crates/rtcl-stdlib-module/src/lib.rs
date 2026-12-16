//! rtcl-stdlib-module — the separately built stdlib wasm for an rtcl world.
//!
//! The Tcl engine (`rtcl_wasm_bg.wasm`) no longer has to carry the standard
//! library scripts inside its own binary: this module is compiled on its own
//! for `wasm32-unknown-unknown` (zero imports, no allocator, no_std), embedded
//! into `rtcl_stdlib.zip` next to the Tcl source tree, and instantiated by the
//! world host with a module epoch. Hot-replacing the package replaces this
//! module generation without recompiling the engine.
//!
//! Envelope ABI v1 (all lengths little-endian u32):
//!
//! ```text
//! input:  u32 nwords | per word: u32 len + UTF-8 bytes
//! output: u32 tag (0 = ok, 1 = error)
//!         ok    -> u32 nresults | per result: u32 len + bytes
//!         error -> u32 nfields  | per field:  u32 len + bytes  (code, message)
//! ```
//!
//! Ops: `version`, `manifest`, `list`, `read <path>`.

#![no_std]
#![allow(static_mut_refs)]

use core::panic::PanicInfo;

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {}
}

include!(concat!(env!("OUT_DIR"), "/stdlib_index.rs"));

const IN_CAP: usize = 16 * 1024;
const RES_CAP: usize = 256 * 1024;

static mut IN_BUF: [u8; IN_CAP] = [0; IN_CAP];
static mut RES_BUF: [u8; RES_CAP] = [0; RES_CAP];
static mut RES_LEN: usize = 0;

#[no_mangle]
pub extern "C" fn rtcl_module_abi() -> i32 {
    1
}

#[no_mangle]
pub extern "C" fn alloc(len: u32) -> *mut u8 {
    if len as usize > IN_CAP {
        return core::ptr::null_mut();
    }
    unsafe { IN_BUF.as_mut_ptr() }
}

#[no_mangle]
pub extern "C" fn res_ptr() -> *const u8 {
    unsafe { RES_BUF.as_ptr() }
}

#[no_mangle]
pub extern "C" fn res_len() -> u32 {
    unsafe { RES_LEN as u32 }
}

struct Writer {
    len: usize,
    ok: bool,
}

impl Writer {
    fn new() -> Self {
        Self { len: 0, ok: true }
    }
    fn push(&mut self, bytes: &[u8]) {
        if !self.ok {
            return;
        }
        let end = self.len.saturating_add(bytes.len());
        if end > RES_CAP {
            self.ok = false;
            return;
        }
        unsafe {
            RES_BUF[self.len..end].copy_from_slice(bytes);
        }
        self.len = end;
    }
    fn push_u32(&mut self, v: u32) {
        self.push(&v.to_le_bytes());
    }
    fn push_record(&mut self, bytes: &[u8]) {
        self.push_u32(bytes.len() as u32);
        self.push(bytes);
    }
    fn finish(self) {
        unsafe {
            RES_LEN = if self.ok { self.len } else { 0 };
        }
    }
}

fn begin(tag: u32, count: usize) -> Writer {
    let mut w = Writer::new();
    w.push_u32(tag);
    w.push_u32(count as u32);
    w
}

fn ok_one(text: &[u8]) {
    let mut w = begin(0, 1);
    w.push_record(text);
    w.finish();
}

fn err(code: &[u8], msg_prefix: &[u8], arg: &[u8]) {
    let mut w = begin(1, 2);
    w.push_record(code);
    let mut tmp = [0u8; 256];
    let mut n = 0usize;
    for &b in msg_prefix.iter().chain(arg.iter()) {
        if n < tmp.len() {
            tmp[n] = b;
            n += 1;
        }
    }
    w.push_record(&tmp[..n]);
    w.finish();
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

fn find_file(path: &[u8]) -> Option<(u32, u32)> {
    for &(name, off, len) in INDEX {
        if name.as_bytes() == path {
            return Some((off, len));
        }
    }
    None
}

fn format_manifest(out: &mut [u8]) -> usize {
    let mut n = 0usize;
    let mut push = |bytes: &[u8]| {
        for &b in bytes {
            if n < out.len() {
                out[n] = b;
                n += 1;
            }
        }
    };
    push(b"name=stdlib\nversion=");
    push(VERSION.as_bytes());
    push(b"\nabi=1\nfiles=");
    let mut num = [0u8; 24];
    let s = itoa(FILE_COUNT as u64, &mut num);
    push(s);
    push(b"\nbytes=");
    let s2 = itoa(TOTAL_BYTES as u64, &mut num);
    push(s2);
    push(b"\nhash=");
    // FNV hash as hex.
    let hex = b"0123456789abcdef";
    for i in (0..16).rev() {
        let nib = ((FILES_HASH >> (i * 4)) & 0xf) as usize;
        push(&[hex[nib]]);
    }
    push(b"\n");
    n
}

fn itoa(mut v: u64, buf: &mut [u8; 24]) -> &[u8] {
    if v == 0 {
        buf[23] = b'0';
        return &buf[23..24];
    }
    let mut i = 24;
    while v > 0 {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
    }
    &buf[i..24]
}

#[no_mangle]
pub extern "C" fn rtcl_mod_exec(in_ptr: *const u8, in_len: u32) -> i32 {
    let input = if in_ptr.is_null() {
        &[][..]
    } else {
        unsafe { core::slice::from_raw_parts(in_ptr, in_len as usize) }
    };
    let mut rd = Reader::new(input);
    let Some(nwords) = rd.u32() else {
        err(b"EBADENV", b"malformed input envelope", b"");
        return -1;
    };
    let mut first: Option<&[u8]> = None;
    let mut second: Option<&[u8]> = None;
    for i in 0..nwords {
        let Some(rec) = rd.record() else {
            err(b"EBADENV", b"truncated input record ", b"");
            return -1;
        };
        if i == 0 {
            first = Some(rec);
        } else if i == 1 {
            second = Some(rec);
        }
    }
    let Some(op) = first else {
        err(b"EBADENV", b"missing operation word", b"");
        return -1;
    };

    match op {
        b"version" => ok_one(VERSION.as_bytes()),
        b"manifest" => {
            let mut tmp = [0u8; 256];
            let n = format_manifest(&mut tmp);
            ok_one(&tmp[..n]);
        }
        b"list" => {
            let mut w = begin(0, INDEX.len());
            for &(name, _off, _len) in INDEX {
                w.push_record(name.as_bytes());
            }
            w.finish();
        }
        b"read" => {
            let Some(path) = second else {
                err(b"EARGS", b"read requires a path word", b"");
                return -1;
            };
            match find_file(path) {
                Some((off, len)) => {
                    let slice = &BLOB[off as usize..(off + len) as usize];
                    ok_one(slice);
                }
                None => err(b"ENOENT", b"file not found: ", path),
            }
        }
        _ => {
            err(b"ENOOP", b"unknown stdlib op: ", op);
        }
    }
    0
}
