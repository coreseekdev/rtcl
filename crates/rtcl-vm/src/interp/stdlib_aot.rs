//! 标准库脚本的构建期 ByteCodeUnit v1 AOT 容器（`RTBA`）：boot 4 脚本
//! （shape 0，toplevel 形）与 tcl-stdlib 通用脚本（shape 1，source/eval
//! 普通单元形；OO 相关 msgcat/cookiejar/auto_mkindex 不入包）。
//!
//! build.rs 以与 boot 期 `compile_eval_unit` 相同的形状（全局命名空间、
//! 无遮蔽/trace、非诊断、raw_strings=false、每脚本顶层/普通单元选择）
//! 编译 init.tcl / history.tcl / zipfs_procs.tcl / rtcl_ext.tcl 并编码为
//! v1 单元字节码；运行时在预置窗口按源文本长度+FNV64 命中，校验形状后
//! 直接交出解码产物给同一 ByteCode VM 执行——不经 parse/compile。
//! 形状不匹配（诊断模式、覆盖库内容变化、遮蔽/trace、深度改变等）时
//! 返回 None，由常规路径按需重新编译为同一 ByteCode 单元。

use std::cell::RefCell;
use std::rc::Rc;

use rtcl_parser::ByteCode;

use super::Interp;

const BLOB: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/tcl_stdlib_aot.bin"));
include!(concat!(env!("OUT_DIR"), "/tcl_stdlib_aot_meta.rs"));

#[cfg(test)]
pub(crate) static AOT_HITS: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(0);

thread_local! {
    static DECODED: RefCell<Vec<Option<Rc<ByteCode>>>> = RefCell::new(Vec::new());
}

fn fnv1a64(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn read_u16(b: &[u8], p: &mut usize) -> Option<u16> {
    let s = b.get(*p..p.checked_add(2)?)?;
    *p += 2;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

fn read_u32(b: &[u8], p: &mut usize) -> Option<u32> {
    let s = b.get(*p..p.checked_add(4)?)?;
    *p += 4;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_u64(b: &[u8], p: &mut usize) -> Option<u64> {
    let s = b.get(*p..p.checked_add(8)?)?;
    *p += 8;
    Some(u64::from_le_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

/// 按源文本匹配容器条目，返回 (index, 单元字节)。
fn find_entry(script: &str, kind: u8) -> Option<(usize, &'static [u8])> {
    if BLOB.get(0..4) != Some(b"RTBA") {
        return None;
    }
    let mut p = 4usize;
    let major = read_u16(BLOB, &mut p)?;
    let _minor = read_u16(BLOB, &mut p)?;
    if major != 1 {
        return None;
    }
    let count = read_u32(BLOB, &mut p)? as usize;
    let len = script.len();
    let hash = fnv1a64(script.as_bytes());
    for i in 0..count {
        let nl = read_u16(BLOB, &mut p)? as usize;
        p = p.checked_add(nl)?;
        let k = *BLOB.get(p)?;
        p += 1;
        let sl = read_u32(BLOB, &mut p)? as usize;
        let sf = read_u64(BLOB, &mut p)?;
        let ul = read_u32(BLOB, &mut p)? as usize;
        let unit = BLOB.get(p..p.checked_add(ul)?)?;
        p += ul;
        if k == kind && sl == len && sf == hash {
            return Some((i, unit));
        }
    }
    None
}

fn decode_cached(idx: usize, unit: &'static [u8], script: &str) -> Option<Rc<ByteCode>> {
    DECODED.with(|cell| {
        let mut cache = cell.borrow_mut();
        if cache.len() <= idx {
            cache.resize_with(idx + 1, || None);
        }
        if let Some(code) = &cache[idx] {
            return Some(Rc::clone(code));
        }
        let code = rtcl_ir::decode_unit_with_source(unit, script).ok()?;
        let rc = Rc::new(code);
        cache[idx] = Some(Rc::clone(&rc));
        Some(rc)
    })
}

/// 运行时编译形状与 AOT 产物的假设一致？（boot 默认形状）
fn shape_matches(interp: &Interp) -> bool {
    if interp.raw_strings
        || interp.eval_depth != 1
        || !interp.frames.is_empty()
        || interp.num_levels != 0
        || interp.limits.max_call_depth != super::default_max_call_depth()
        || !interp.shadowed_tier1_folds().is_empty()
    {
        return false;
    }
    let folds = interp.mathop_fold_heads();
    folds.len() == AOT_MATHOP_FOLDS.len()
        && folds.iter().zip(AOT_MATHOP_FOLDS).all(|(a, b)| a == b)
}

/// 预置窗口内按源文本查 AOT 单元；只在形状完全匹配时返回（epoch 由
/// 调用方的 boot_snapshot_eligible + 校验覆盖）。
pub(crate) fn lookup(script: &str, interp: &Interp) -> Option<Rc<ByteCode>> {
    let (idx, unit) = find_entry(script, 0)?;
    if !shape_matches(interp) {
        return None;
    }
    let code = decode_cached(idx, unit, script)?;
    if code.source.as_ref() != script || code.epoch != interp.tier1_epoch {
        return None;
    }
    #[cfg(test)]
    AOT_HITS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    Some(code)
}

/// General stdlib unit (compiled in the normal non-toplevel shape): used by
/// `source`/`eval` of vendored stdlib files after boot.
fn shape_matches_general(interp: &Interp) -> bool {
    if interp.raw_strings
        || super::vm_exec::diagnostic_mode()
        || !interp.debug.exec_traces.is_empty()
        || interp.limits.max_call_depth != super::default_max_call_depth()
        || !interp.shadowed_tier1_folds().is_empty()
    {
        return false;
    }
    let folds = interp.mathop_fold_heads();
    folds.len() == AOT_MATHOP_FOLDS.len()
        && folds.iter().zip(AOT_MATHOP_FOLDS).all(|(a, b)| a == b)
}

pub(crate) fn lookup_general(script: &str, interp: &Interp) -> Option<Rc<ByteCode>> {
    let (idx, unit) = find_entry(script, 1)?;
    if !shape_matches_general(interp) {
        return None;
    }
    let code = decode_cached(idx, unit, script)?;
    if code.source.as_ref() != script || code.epoch != interp.tier1_epoch {
        return None;
    }
    #[cfg(test)]
    AOT_HITS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    Some(code)
}

#[cfg(all(test, feature = "tcl-stdlib"))]
mod tests {
    use super::*;

    #[test]
    fn general_stdlib_aot_hits_on_source() {
        let mut interp = Interp::new();
        let before = AOT_HITS.load(core::sync::atomic::Ordering::Relaxed);
        interp
            .eval("source //zipfs:/app/tcl_library/parray.tcl")
            .expect("source parray.tcl");
        let after = AOT_HITS.load(core::sync::atomic::Ordering::Relaxed);
        assert!(after > before, "expected general stdlib AOT hit on source");
    }

    #[test]
    fn boot_aot_units_decode_and_register() {
        // 触发一次 boot，确认 AOT 条目被实际命中。
        let mut interp = Interp::new();
        assert!(interp.eval("set __aot_probe 1").is_ok());
        let hits = AOT_HITS.load(core::sync::atomic::Ordering::Relaxed);
        assert!(hits >= 4, "expected 4 boot AOT hits (init/history/zipfs_procs/rtcl_ext), got {hits}");
        // 每个容器条目均可解码为合法 v1 单元且源码指纹一致。
        assert_eq!(BLOB.get(0..4), Some(&b"RTBA"[..]));
        let mut p = 4usize;
        assert_eq!(read_u16(BLOB, &mut p), Some(1));
        let _ = read_u16(BLOB, &mut p);
        let count = read_u32(BLOB, &mut p).unwrap() as usize;
        assert!(count >= 4);
        let mut general = 0usize;
        for _ in 0..count {
            let nl = read_u16(BLOB, &mut p).unwrap() as usize;
            let name = std::str::from_utf8(&BLOB[p..p + nl]).unwrap();
            p += nl;
            let kind = BLOB[p];
            p += 1;
            let sl = read_u32(BLOB, &mut p).unwrap() as usize;
            let sf = read_u64(BLOB, &mut p).unwrap();
            let ul = read_u32(BLOB, &mut p).unwrap() as usize;
            let unit = &BLOB[p..p + ul];
            p += ul;
            let owned;
            let src: &str = match (kind, name) {
                (0, "init.tcl") => include_str!("../../tcl-stdlib/init.tcl"),
                (0, "history.tcl") => include_str!("../../tcl-stdlib/history.tcl"),
                (0, "zipfs_procs.tcl") => include_str!("../../tcl-stdlib/zipfs_procs.tcl"),
                (0, "rtcl_ext.tcl") => include_str!(concat!(env!("OUT_DIR"), "/rtcl_ext.tcl")),
                (1, other) => {
                    general += 1;
                    owned = std::fs::read_to_string(
                        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                            .join("tcl-stdlib")
                            .join(other),
                    )
                    .unwrap();
                    &owned
                }
                _ => panic!("unexpected AOT entry kind={kind} {name}"),
            };
            assert!(rtcl_ir::decode_unit(unit).is_err(), "source is external");
            let code = rtcl_ir::decode_unit_with_source(unit, src).expect("decode AOT unit");
            assert_eq!(code.source.len(), sl);
            assert_eq!(fnv1a64(code.source.as_bytes()), sf);
            assert!(!code.fallback);
        }
        assert!(general > 0, "expected general stdlib AOT entries");
    }
}
