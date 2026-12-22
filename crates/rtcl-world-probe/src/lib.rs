//! Probe module for rtcl world hot-swap tests: zero imports, no_std,
//! envelope ABI v1 with a compile-time tag (`tag` / `echo` ops).

#![no_std]
#![allow(static_mut_refs)]

use core::panic::PanicInfo;

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {}
}

const TAG: &[u8] = env!("RTCL_PROBE_TAG").as_bytes();
const IN_CAP: usize = 4096;
const RES_CAP: usize = 4096;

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

struct W {
    len: usize,
    ok: bool,
}
impl W {
    fn new() -> Self {
        Self { len: 0, ok: true }
    }
    fn push(&mut self, b: &[u8]) {
        if !self.ok {
            return;
        }
        let end = self.len.saturating_add(b.len());
        if end > RES_CAP {
            self.ok = false;
            return;
        }
        unsafe {
            RES_BUF[self.len..end].copy_from_slice(b);
        }
        self.len = end;
    }
    fn u32(&mut self, v: u32) {
        self.push(&v.to_le_bytes());
    }
    fn record(&mut self, b: &[u8]) {
        self.u32(b.len() as u32);
        self.push(b);
    }
    fn finish(self) {
        unsafe {
            RES_LEN = if self.ok { self.len } else { 0 };
        }
    }
}

fn ok_parts(prefix: &[u8], arg: &[u8]) {
    let mut w = W::new();
    w.u32(0); // tag ok
    w.u32(1); // one result
    w.u32((prefix.len() + arg.len()) as u32);
    w.push(prefix);
    w.push(arg);
    w.finish();
}

fn ok_echo(prefix: &[u8], arg: &[u8]) {
    let mut w = W::new();
    w.u32(0);
    w.u32(1);
    w.u32((prefix.len() + 1 + arg.len()) as u32);
    w.push(prefix);
    w.push(b":");
    w.push(arg);
    w.finish();
}

fn err(code: &[u8], msg: &[u8]) {
    let mut w = W::new();
    w.u32(1);
    w.u32(2);
    w.record(code);
    w.record(msg);
    w.finish();
}

struct R<'a> {
    data: &'a [u8],
    pos: usize,
}
impl<'a> R<'a> {
    fn u32(&mut self) -> Option<u32> {
        let end = self.pos.checked_add(4)?;
        let b = self.data.get(self.pos..end)?;
        self.pos = end;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn rec(&mut self) -> Option<&'a [u8]> {
        let len = self.u32()? as usize;
        let end = self.pos.checked_add(len)?;
        let b = self.data.get(self.pos..end)?;
        self.pos = end;
        Some(b)
    }
}

#[no_mangle]
pub extern "C" fn rtcl_mod_exec(in_ptr: *const u8, in_len: u32) -> i32 {
    let input = if in_ptr.is_null() {
        &[][..]
    } else {
        unsafe { core::slice::from_raw_parts(in_ptr, in_len as usize) }
    };
    let mut rd = R {
        data: input,
        pos: 0,
    };
    let Some(nwords) = rd.u32() else {
        err(b"EBADENV", b"malformed input envelope");
        return -1;
    };
    let mut first: Option<&[u8]> = None;
    let mut second: Option<&[u8]> = None;
    for i in 0..nwords {
        let Some(rec) = rd.rec() else {
            err(b"EBADENV", b"truncated input record");
            return -1;
        };
        if i == 0 {
            first = Some(rec);
        } else if i == 1 {
            second = Some(rec);
        }
    }
    match first {
        Some(b"tag") => ok_parts(TAG, b""),
        Some(b"version") => ok_parts(TAG, b""),
        Some(b"echo") => ok_echo(TAG, second.unwrap_or(b"")),
        _ => err(b"ENOOP", b"unknown probe op"),
    }
    0
}

// ── Zero-JS direct ABI ─────────────────────────────────────────────────────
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

const OP_TAG: u32 = fnv1a32(b"tag");
const OP_VERSION: u32 = fnv1a32(b"version");
const OP_ECHO: u32 = fnv1a32(b"echo");

fn emit(b: &[u8]) {
    for &x in b {
        unsafe { rtcl_out_byte(i32::from(x)) };
    }
}

fn emit_guest_arg(i: i32) {
    let n = unsafe { rtcl_arg_len(i) };
    if n <= 0 {
        return;
    }
    for p in 0..n {
        let b = unsafe { rtcl_arg_byte(i, p) };
        if b < 0 {
            break;
        }
        unsafe { rtcl_out_byte(b) };
    }
}

#[no_mangle]
pub extern "C" fn rtcl_mod_call(op: i32) -> i32 {
    let op = op as u32;
    if op == OP_TAG || op == OP_VERSION {
        emit(TAG);
        0
    } else if op == OP_ECHO {
        let argc = unsafe { rtcl_arg_count() };
        emit(TAG);
        emit(b":");
        if argc > 0 {
            emit_guest_arg(0);
        }
        0
    } else {
        emit(b"unknown probe op");
        1
    }
}
