//! Zero-JS dynamic-module direct ABI (Wasm-to-Wasm command calls).
//!
//! Published runtime modules that implement this ABI are invoked through the
//! same guest `__indirect_function_table` slot mechanism as the JIT:
//! host patches `table[slot] = module.rtcl_mod_call`, and the guest calls the
//! table slot directly (Rust function-pointer call -> `call_indirect`).
//! Arguments/result stream through raw guest exports wired as module imports
//! (no JS string/byte-array roundtrip after loading):
//!
//! Module imports (module `"rtcl"`):
//!   arg_count() -> i32
//!   arg_len(i: i32) -> i32
//!   arg_byte(i: i32, pos: i32) -> i32   // 0..255, -1 on OOB
//!   out_byte(b: i32)                    // append UTF-8 byte to result
//!   out_i32(v: i32)                     // append decimal integer
//!
//! Module export: `rtcl_mod_call(op: i32) -> i32` (0 = ok, non-zero = error
//! with emitted bytes as the Tcl error message).
//!
//! Guest exports used by host wiring / module imports:
//!   rtcl_dynmod_slot_index(slot: u32) -> i32  // table index, -1 invalid
//!   rtcl_dynmod_arg_count / arg_len / arg_byte / out_byte / out_i32

use rtcl_core::{Error, Value};
use std::cell::RefCell;

pub const SLOT_COUNT: usize = 16;
const STUB_SENTINEL_BASE: i32 = -2000;
const MAX_OUT_BYTES: usize = 16 * 1024 * 1024;

#[inline(never)]
extern "C" fn stub_at<const ID: i32>(_op: i32) -> i32 {
    core::hint::black_box(STUB_SENTINEL_BASE - ID)
}

macro_rules! stub_pool {
    ($($id:literal),* $(,)?) => {
        [$(stub_at::<$id>),*]
    };
}

static DYNMOD_STUBS: [extern "C" fn(i32) -> i32; SLOT_COUNT] = stub_pool!(
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
);

pub fn slot_table_index(slot: usize) -> u32 {
    DYNMOD_STUBS[slot] as usize as u32
}

/// 原始导出（host JS 经 `__rtclRawExports()` 取表后据此 patch 槽位）。
#[no_mangle]
pub extern "C" fn rtcl_dynmod_slot_index(slot: u32) -> i32 {
    let s = slot as usize;
    if s >= SLOT_COUNT {
        -1
    } else {
        slot_table_index(s) as i32
    }
}

struct CallCtx {
    args: Vec<Vec<u8>>,
    out: Vec<u8>,
    overflow: bool,
}

thread_local! {
    static CALL_CTX: RefCell<Vec<CallCtx>> = const { RefCell::new(Vec::new()) };
}

#[no_mangle]
pub extern "C" fn rtcl_dynmod_arg_count() -> i32 {
    CALL_CTX.with(|c| {
        c.try_borrow()
            .ok()
            .and_then(|c| c.last().map(|x| x.args.len() as i32))
            .unwrap_or(0)
    })
}

#[no_mangle]
pub extern "C" fn rtcl_dynmod_arg_len(i: i32) -> i32 {
    let i = i.max(0) as usize;
    CALL_CTX.with(|c| {
        c.try_borrow()
            .ok()
            .and_then(|c| c.last().and_then(|x| x.args.get(i)).map(|a| a.len() as i32))
            .unwrap_or(-1)
    })
}

#[no_mangle]
pub extern "C" fn rtcl_dynmod_arg_byte(i: i32, pos: i32) -> i32 {
    if i < 0 || pos < 0 {
        return -1;
    }
    let (i, pos) = (i as usize, pos as usize);
    CALL_CTX.with(|c| {
        c.try_borrow()
            .ok()
            .and_then(|c| {
                c.last()
                    .and_then(|x| x.args.get(i))
                    .and_then(|a| a.get(pos))
                    .map(|&b| i32::from(b))
            })
            .unwrap_or(-1)
    })
}

#[no_mangle]
pub extern "C" fn rtcl_dynmod_out_byte(b: i32) {
    let b = b as u8;
    CALL_CTX.with(|c| {
        if let Ok(mut c) = c.try_borrow_mut() {
            if let Some(ctx) = c.last_mut() {
                if ctx.out.len() >= MAX_OUT_BYTES {
                    ctx.overflow = true;
                } else {
                    ctx.out.push(b);
                }
            }
        }
    });
}

#[no_mangle]
pub extern "C" fn rtcl_dynmod_out_i32(v: i32) {
    let text = v.to_string();
    CALL_CTX.with(|c| {
        if let Ok(mut c) = c.try_borrow_mut() {
            if let Some(ctx) = c.last_mut() {
                if ctx.out.len().saturating_add(text.len()) > MAX_OUT_BYTES {
                    ctx.overflow = true;
                } else {
                    ctx.out.extend_from_slice(text.as_bytes());
                }
            }
        }
    });
}

pub fn call_direct(slot: usize, op: u32, args: &[Value]) -> Result<Value, Error> {
    if slot >= SLOT_COUNT {
        return Err(Error::runtime(
            format!("wasm module slot {slot} out of range (0..{SLOT_COUNT})"),
            rtcl_core::error::ErrorCode::Generic,
        ));
    }
    let arg_bytes: Vec<Vec<u8>> = args
        .iter()
        .map(|v| v.as_str().as_bytes().to_vec())
        .collect();
    let pushed = CALL_CTX.with(|c| {
        if let Ok(mut c) = c.try_borrow_mut() {
            c.push(CallCtx {
                args: arg_bytes,
                out: Vec::new(),
                overflow: false,
            });
            true
        } else {
            false
        }
    });
    if !pushed {
        return Err(Error::runtime(
            "wasm module call context busy",
            rtcl_core::error::ErrorCode::Generic,
        ));
    }
    let rc = (DYNMOD_STUBS[slot])(op as i32);
    let ctx = CALL_CTX.with(|c| c.try_borrow_mut().ok().and_then(|mut c| c.pop()));
    let Some(ctx) = ctx else {
        return Err(Error::runtime(
            "wasm module call context lost",
            rtcl_core::error::ErrorCode::Generic,
        ));
    };
    if rc < 0 && ctx.out.is_empty() {
        return Err(Error::runtime(
            format!("wasm module slot {slot} is not bound"),
            rtcl_core::error::ErrorCode::Generic,
        ));
    }
    if ctx.overflow {
        return Err(Error::runtime(
            "wasm module result exceeds 16 MiB limit",
            rtcl_core::error::ErrorCode::Generic,
        ));
    }
    let text = String::from_utf8(ctx.out).map_err(|_| {
        Error::runtime(
            "wasm module result is not valid UTF-8",
            rtcl_core::error::ErrorCode::Generic,
        )
    })?;
    if rc != 0 {
        return Err(Error::runtime(
            if text.is_empty() {
                format!("wasm module returned error status {rc}")
            } else {
                text
            },
            rtcl_core::error::ErrorCode::Generic,
        ));
    }
    Ok(Value::from_str(&text))
}

pub fn cmd_wasm_dynmod_call(
    _interp: &mut rtcl_core::Interp,
    args: &[Value],
) -> rtcl_core::error::Result<Value> {
    if args.len() < 3 {
        return Err(Error::wrong_args("_wasm_dynmod_call", 3, args.len()));
    }
    let slot: u32 = args[1].as_str().parse().map_err(|_| {
        Error::runtime(
            format!("_wasm_dynmod_call: bad slot \"{}\"", args[1].as_str()),
            rtcl_core::error::ErrorCode::Generic,
        )
    })?;
    let op: u32 = args[2].as_str().parse().map_err(|_| {
        Error::runtime(
            format!("_wasm_dynmod_call: bad op \"{}\"", args[2].as_str()),
            rtcl_core::error::ErrorCode::Generic,
        )
    })?;
    call_direct(slot as usize, op, &args[3..])
}
