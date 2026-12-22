//! rtcl-stdlib-module — the separately built stdlib wasm for an rtcl world.
//!
//! The Tcl engine (`rtcl_wasm_bg.wasm`) no longer has to carry the standard
//! library scripts inside its own binary: this module is compiled on its own
//! for `wasm32-unknown-unknown` (zero imports, no allocator, no_std), embedded
//! into `rtcl_stdlib.zip` next to the Tcl source tree, and instantiated by the
//! world host with a module epoch. Hot-replacing the package replaces this
//! module generation without recompiling the engine.
//!
//! Zero-JS direct table ABI: the guest invokes `rtcl_mod_call(op)` through a
//! table slot; arguments stream through the `rtcl` imports (`rtcl_arg_count`,
//! `rtcl_arg_len`, `rtcl_arg_byte`) and results stream back via
//! `rtcl_out_byte`. `rtcl_module_abi()` advertises the package module ABI.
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

#[no_mangle]
pub extern "C" fn rtcl_module_abi() -> i32 {
    1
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
        if end > OUT_CAP {
            self.ok = false;
            return;
        }
        unsafe {
            OUT_BUF[self.len..end].copy_from_slice(bytes);
        }
        self.len = end;
    }
    fn push_num(&mut self, v: u64) {
        let mut num = [0u8; 24];
        let s = itoa(v, &mut num);
        self.push(s);
    }
}

const OUT_CAP: usize = 512;
static mut OUT_BUF: [u8; OUT_CAP] = [0; OUT_CAP];
const PATH_CAP: usize = 4096;
static mut PATH_BUF: [u8; PATH_CAP] = [0; PATH_CAP];

fn find_file(path: &[u8]) -> Option<(u32, u32)> {
    for &(name, off, len) in INDEX {
        if name.as_bytes() == path {
            return Some((off, len));
        }
    }
    None
}

fn format_manifest() -> usize {
    let mut w = Writer::new();
    w.push(b"name=stdlib\nversion=");
    w.push(VERSION.as_bytes());
    w.push(b"\nabi=1\nfiles=");
    w.push_num(FILE_COUNT as u64);
    w.push(b"\nbytes=");
    w.push_num(TOTAL_BYTES as u64);
    w.push(b"\nhash=");
    let hex = b"0123456789abcdef";
    for i in (0..16).rev() {
        let nib = ((FILES_HASH >> (i * 4)) & 0xf) as usize;
        w.push(&[hex[nib]]);
    }
    w.push(b"\n");
    if w.ok { w.len } else { 0 }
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

// ── Zero-JS direct ABI (guest table-slot call) ─────────────────────────────
#[link(wasm_import_module = "rtcl")]
extern "C" {
    fn rtcl_arg_count() -> i32;
    fn rtcl_arg_len(i: i32) -> i32;
    fn rtcl_arg_byte(i: i32, pos: i32) -> i32;
    fn rtcl_out_byte(b: i32);
}

const fn fnv1a32(bytes: &[u8]) -> u32 {
    let mut h: u32 = 0x811c9dc5;
    let mut i = 0;
    while i < bytes.len() {
        h ^= bytes[i] as u32;
        h = h.wrapping_mul(0x01000193);
        i += 1;
    }
    h
}

const OP_VERSION: u32 = fnv1a32(b"version");
const OP_MANIFEST: u32 = fnv1a32(b"manifest");
const OP_LIST: u32 = fnv1a32(b"list");
const OP_READ: u32 = fnv1a32(b"read");

fn out_bytes(b: &[u8]) {
    for &x in b {
        unsafe { rtcl_out_byte(i32::from(x)) };
    }
}

fn out_text(s: &str) {
    out_bytes(s.as_bytes());
}

fn read_arg(idx: i32, buf: &mut [u8]) -> Option<usize> {
    let n = unsafe { rtcl_arg_len(idx) };
    if n < 0 || n as usize > buf.len() {
        return None;
    }
    let n = n as usize;
    for k in 0..n {
        let b = unsafe { rtcl_arg_byte(idx, k as i32) };
        if b < 0 {
            return None;
        }
        buf[k] = b as u8;
    }
    Some(n)
}

#[no_mangle]
pub extern "C" fn rtcl_mod_call(op: i32) -> i32 {
    let argc = unsafe { rtcl_arg_count() };
    if argc < 0 || argc > 16 {
        out_text("stdlib: bad argument count");
        return 1;
    }
    match op as u32 {
        OP_VERSION => {
            if argc != 0 {
                out_text("stdlib::version takes no arguments");
                return 1;
            }
            out_bytes(VERSION.as_bytes());
            0
        }
        OP_MANIFEST => {
            if argc != 0 {
                out_text("stdlib::info takes no arguments");
                return 1;
            }
            let n = format_manifest();
            if n == 0 {
                out_text("stdlib: manifest overflow");
                return 1;
            }
            let out = unsafe { core::slice::from_raw_parts(OUT_BUF.as_ptr(), n) };
            out_bytes(out);
            0
        }
        OP_LIST => {
            if argc != 0 {
                out_text("stdlib::list takes no arguments");
                return 1;
            }
            for (i, &(name, _off, _len)) in INDEX.iter().enumerate() {
                if i > 0 {
                    out_text("\n");
                }
                out_bytes(name.as_bytes());
            }
            0
        }
        OP_READ => {
            if argc != 1 {
                out_text("stdlib::read expects one path argument");
                return 1;
            }
            let path_buf = unsafe { &mut *core::ptr::addr_of_mut!(PATH_BUF) };
            let Some(n) = read_arg(0, path_buf) else {
                out_text("stdlib: bad path argument");
                return 1;
            };
            match find_file(&path_buf[..n]) {
                Some((off, len)) => {
                    let slice = &BLOB[off as usize..(off + len) as usize];
                    out_bytes(slice);
                    0
                }
                None => {
                    out_text("file not found: ");
                    out_bytes(&path_buf[..n]);
                    1
                }
            }
        }
        _ => {
            out_text("stdlib: unknown operation");
            1
        }
    }
}
