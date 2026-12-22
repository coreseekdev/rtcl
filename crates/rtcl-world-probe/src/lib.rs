//! Probe module for rtcl world hot-swap tests: zero imports, no_std,
//! zero-JS direct table ABI with a compile-time tag (`tag` / `echo` ops).

#![no_std]
#![allow(static_mut_refs)]

use core::panic::PanicInfo;

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {}
}

const TAG: &[u8] = env!("RTCL_PROBE_TAG").as_bytes();

#[no_mangle]
pub extern "C" fn rtcl_module_abi() -> i32 {
    1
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
