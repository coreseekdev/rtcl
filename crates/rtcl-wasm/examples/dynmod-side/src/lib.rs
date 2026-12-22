//! dynmod 侧模块示例 —— 零 JS 直调表槽 ABI 的最小 rtcl 扩展模块
//! （wasm32-unknown-unknown，no_std）。
//!
//! 导出：`rtcl_mod_call(op) -> i32`；参数/结果经 guest 导入
//! `rtcl_arg_count`/`rtcl_arg_len`/`rtcl_arg_byte`/`rtcl_out_byte` 流式收发。
//! Ops: add, version, argc, echo（op 编号 = FNV-1a 32 哈希，与宿主
//! `registerWasmModule` 的命令 op 表一致）。

#![no_std]
#![allow(static_mut_refs)]

use core::panic::PanicInfo;

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {}
}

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

const OP_ADD: u32 = fnv1a32(b"add");
const OP_VERSION: u32 = fnv1a32(b"version");
const OP_ARGC: u32 = fnv1a32(b"argc");
const OP_ECHO: u32 = fnv1a32(b"echo");

fn emit(b: &[u8]) {
    for &x in b {
        unsafe { rtcl_out_byte(i32::from(x)) };
    }
}

fn emit_i64(v: i64) {
    if v == 0 {
        emit(b"0");
        return;
    }
    let mut buf = [0u8; 24];
    let neg = v < 0;
    let mut u = if neg { (v as i128).unsigned_abs() as u64 } else { v as u64 };
    let mut i = buf.len();
    while u > 0 && i > (if neg { 1 } else { 0 }) {
        i -= 1;
        buf[i] = b'0' + (u % 10) as u8;
        u /= 10;
    }
    if neg {
        i -= 1;
        buf[i] = b'-';
    }
    emit(&buf[i..]);
}

fn read_i64(idx: i32) -> Option<i64> {
    let n = unsafe { rtcl_arg_len(idx) };
    if n <= 0 {
        return None;
    }
    let mut neg = false;
    let mut acc: i64 = 0;
    let mut any = false;
    for p in 0..n {
        let b = unsafe { rtcl_arg_byte(idx, p) };
        if b < 0 {
            return None;
        }
        let b = b as u8;
        if b == b'-' && !any && p == 0 {
            neg = true;
            continue;
        }
        if !(b as char).is_ascii_digit() {
            return None;
        }
        acc = acc.checked_mul(10)?.checked_add(i64::from(b - b'0'))?;
        any = true;
    }
    if !any {
        return None;
    }
    Some(if neg { -acc } else { acc })
}

fn emit_guest_arg(idx: i32) {
    let n = unsafe { rtcl_arg_len(idx) };
    if n <= 0 {
        return;
    }
    for p in 0..n {
        let b = unsafe { rtcl_arg_byte(idx, p) };
        if b < 0 {
            return;
        }
        unsafe { rtcl_out_byte(b) };
    }
}

#[no_mangle]
pub extern "C" fn rtcl_mod_call(op: i32) -> i32 {
    let argc = unsafe { rtcl_arg_count() };
    match op as u32 {
        OP_VERSION => {
            emit(b"1");
            0
        }
        OP_ADD => {
            if argc != 2 {
                emit(b"myext::add expects 2 arguments");
                return 1;
            }
            match (read_i64(0), read_i64(1)) {
                (Some(a), Some(b)) => {
                    emit_i64(a.wrapping_add(b));
                    0
                }
                _ => {
                    emit(b"myext::add expects integer arguments");
                    1
                }
            }
        }
        OP_ARGC => {
            emit_i64(i64::from(argc));
            0
        }
        OP_ECHO => {
            if argc > 0 {
                emit_guest_arg(0);
            }
            0
        }
        _ => {
            emit(b"unknown myext op");
            1
        }
    }
}
