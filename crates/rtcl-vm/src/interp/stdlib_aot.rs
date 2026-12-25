//! 标准库脚本的构建期 ByteCodeUnit 容器（多个容器：每脚本一个 `.rtbc`）。
//!
//! - boot 脚本（shape 0：init.tcl/history.tcl/zipfs_procs.tcl/rtcl_ext.tcl）
//!   用自含源码的 bytecode 容器（`encode_unit`）：启动按名直接解码执行，
//!   不读 tcl-stdlib 原始容器、不做源文本哈希扫描。
//! - tcl-stdlib 通用脚本（shape 1：source/eval 普通单元形）用外置源码
//!   容器 + 元数据 (源长, FNV64) 索引：运行时读入源码后按指纹命中并
//!   解码执行同一 VM（不经 parse/compile）。
//! 元数据表与容器字节分离（表仅一页）；查取只触目标脚本容器所在页。

use std::cell::Cell;
use std::rc::Rc;

use rtcl_parser::ByteCode;

use super::Interp;

/// 一个 AOT 条目（由 build.rs 生成的 `tcl_stdlib_aot_meta.rs` 填充）。
pub(crate) struct AotEntry {
    pub(crate) name: &'static str,
    pub(crate) kind: u8,
    pub(crate) compressed: bool,
    pub(crate) source_len: u32,
    pub(crate) source_hash: u64,
    pub(crate) unit: &'static [u8],
}

include!(concat!(env!("OUT_DIR"), "/tcl_stdlib_aot_meta.rs"));

#[cfg(test)]
pub(crate) static AOT_HITS: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(0);

thread_local! {
    static DECODED: Cell<Vec<Option<Rc<ByteCode>>>> = Cell::new(Vec::new());
}

fn fnv1a64(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// 按源文本指纹找条目（只扫元数据表，不触其他脚本容器字节）。
fn find_entry(script: &str, kind: u8) -> Option<(usize, &'static AotEntry)> {
    let len = script.len();
    let hash = fnv1a64(script.as_bytes());
    for (i, e) in AOT_ENTRIES.iter().enumerate() {
        if e.kind == kind && e.source_len as usize == len && e.source_hash == hash {
            return Some((i, e));
        }
    }
    None
}

fn decode_cached(
    idx: usize,
    entry: &'static AotEntry,
    script: Option<&str>,
) -> Option<Rc<ByteCode>> {
    DECODED.with(|cell| {
        let mut cache = cell.take();
        let result = (|| -> Option<Rc<ByteCode>> {
            if cache.len() <= idx {
                cache.resize_with(idx + 1, || None);
            }
            if let Some(code) = &cache[idx] {
                return Some(Rc::clone(code));
            }
            // general 容器是 raw-DEFLATE 存储；解压缓冲只在本次解码期间存在
            //（按需路径，boot 容器 compressed=false 走零拷贝静态切片）。
            let inflated;
            let unit: &[u8] = if entry.compressed {
                inflated = miniz_oxide::inflate::decompress_to_vec_zlib(entry.unit).ok()?;
                &inflated
            } else {
                entry.unit
            };
            let code = if entry.kind == 0 {
                // boot 形容器自含源码。
                let c = rtcl_ir::decode_unit(unit).ok()?;
                if let Some(s) = script {
                    if c.source.as_ref() != s {
                        return None;
                    }
                }
                c
            } else {
                rtcl_ir::decode_unit_with_source(unit, script?).ok()?
            };
            let rc = Rc::new(code);
            // boot 单元（init/history/zipfs_procs/rtcl_ext）启动期内各执行一次：
            // 不驻长命缓存（解码后的 ByteCode/Site/源码堆对象 ~97KB 随执行
            // 结束释放，不必留到解释器退出）。general 脚本仍缓存以便重复
            // source 命中同一 AOT 单元。
            if entry.kind != 0 {
                cache[idx] = Some(Rc::clone(&rc));
            }
            Some(rc)
        })();
        cell.set(cache);
        result
    })
}

/// 运行时编译形状与 AOT 产物的假设一致？（boot 默认形状）
fn shape_matches(interp: &mut Interp) -> bool {
    shape_common(interp) && interp.eval_depth == 1
}

/// 启动前（eval 包装外）形状：eval_depth 尚未 +1。
fn shape_matches_boot(interp: &mut Interp) -> bool {
    shape_common(interp) && interp.eval_depth <= 1
}

fn shape_common(interp: &mut Interp) -> bool {
    if interp.raw_strings
        || !interp.frames.is_empty()
        || interp.num_levels != 0
        || interp.limits.max_call_depth != super::default_max_call_depth()
        || !interp.shadowed_tier1_folds().is_empty()
    {
        return false;
    }
    let folds = interp.mathop_fold_heads();
    folds.len() == AOT_MATHOP_FOLDS.len() && folds.iter().zip(AOT_MATHOP_FOLDS).all(|(a, b)| a == b)
}

/// 预置窗口内按源文本查 AOT 单元；只在形状完全匹配时返回（epoch 由
/// 调用方的 boot_snapshot_eligible + 校验覆盖）。
pub(crate) fn lookup(script: &str, interp: &mut Interp) -> Option<Rc<ByteCode>> {
    let (idx, entry) = find_entry(script, 0)?;
    if !shape_matches(interp) {
        return None;
    }
    let code = decode_cached(idx, entry, Some(script))?;
    if code.epoch != interp.tier1_epoch {
        return None;
    }
    #[cfg(test)]
    AOT_HITS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    Some(code)
}

/// 启动脚本按名直取（自含源码容器；免读 tcl-stdlib 原文/哈希扫描）。
pub(crate) fn lookup_boot_named(name: &str, interp: &mut Interp) -> Option<Rc<ByteCode>> {
    if !interp.boot_snapshot_eligible() || !shape_matches_boot(interp) {
        return None;
    }
    let mut found = None;
    for (i, e) in AOT_ENTRIES.iter().enumerate() {
        if e.kind == 0 && e.name == name {
            found = Some((i, e));
            break;
        }
    }
    let (idx, entry) = found?;
    let code = decode_cached(idx, entry, None)?;
    if code.epoch != interp.tier1_epoch {
        return None;
    }
    #[cfg(test)]
    AOT_HITS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    Some(code)
}

/// General stdlib unit (compiled in the normal non-toplevel shape): used by
/// `source`/`eval` of vendored stdlib files after boot.
fn shape_matches_general(interp: &mut Interp) -> bool {
    if interp.raw_strings
        || super::vm_exec::diagnostic_mode()
        || !interp.debug.exec_traces.is_empty()
        || interp.limits.max_call_depth != super::default_max_call_depth()
        || !interp.shadowed_tier1_folds().is_empty()
    {
        return false;
    }
    let folds = interp.mathop_fold_heads();
    folds.len() == AOT_MATHOP_FOLDS.len() && folds.iter().zip(AOT_MATHOP_FOLDS).all(|(a, b)| a == b)
}

pub(crate) fn lookup_general(script: &str, interp: &mut Interp) -> Option<Rc<ByteCode>> {
    let (idx, entry) = find_entry(script, 1)?;
    if !shape_matches_general(interp) {
        return None;
    }
    let code = decode_cached(idx, entry, Some(script))?;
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
        assert!(
            hits >= 5,
            "expected 5+ boot AOT hits (init/history/zipfs_procs/rtcl_core/rtcl_ext), got {hits}"
        );
        let mut boot = 0usize;
        let mut general = 0usize;
        for entry in AOT_ENTRIES {
            if entry.kind == 0 {
                boot += 1;
                assert!(
                    !entry.compressed,
                    "boot AOT units stay raw for zero-copy startup"
                );
                let code = rtcl_ir::decode_unit(entry.unit).expect("decode boot AOT unit");
                let expected: &str = match entry.name {
                    "init.tcl" => include_str!("../../tcl-stdlib/init.tcl"),
                    "history.tcl" => include_str!("../../tcl-stdlib/history.tcl"),
                    "zipfs_procs.tcl" => include_str!("../../tcl-stdlib/zipfs_procs.tcl"),
                    "rtcl_core.tcl" => {
                        include_str!(concat!(env!("OUT_DIR"), "/rtcl_core.tcl"))
                    }
                    "rtcl_ext.tcl" => {
                        include_str!(concat!(env!("OUT_DIR"), "/rtcl_ext.tcl"))
                    }
                    other => panic!("unexpected boot AOT entry {other}"),
                };
                assert_eq!(code.source.as_ref(), expected);
                assert_eq!(code.source.len() as u32, entry.source_len);
                assert_eq!(fnv1a64(code.source.as_bytes()), entry.source_hash);
            } else {
                assert_eq!(entry.kind, 1);
                general += 1;
                assert!(
                    entry.compressed,
                    "general AOT units must be stored compressed"
                );
                let raw = miniz_oxide::inflate::decompress_to_vec_zlib(entry.unit)
                    .expect("inflate general AOT unit");
                assert!(
                    raw.len() > entry.unit.len(),
                    "general AOT compression must shrink {}",
                    entry.name
                );
                assert!(rtcl_ir::decode_unit(&raw).is_err(), "source is external");
                let owned = std::fs::read_to_string(
                    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("tcl-stdlib")
                        .join(entry.name),
                )
                .unwrap();
                let code = rtcl_ir::decode_unit_with_source(&raw, &owned).expect("decode AOT unit");
                assert_eq!(code.source.len() as u32, entry.source_len);
                assert_eq!(fnv1a64(code.source.as_bytes()), entry.source_hash);
            }
        }
        assert!(boot >= 4, "expected boot containers");
        assert!(general > 0, "expected general stdlib AOT entries");
    }
}
