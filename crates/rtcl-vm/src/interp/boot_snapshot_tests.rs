//! boot 快照（F1 余项）的隔离与保真探针——ARCH-TODO F1 守卫原文：
//! 「两个 Interp 的 `auto_path`/`tcl_library`/全局变量互不影响」。
//!
//! 测试序无关（快照 thread_local 驻留、首 Interp 物化、后续 Interp
//! 复用——任何一条测试无论先跑后跑，两种形态都必须给出同一结果）。

use crate::interp::Interp;

fn ev(i: &mut Interp, script: &str) -> String {
    i.eval(script).unwrap().as_str().to_string()
}

/// 保真面：快照复用 Interp 与物化 Interp 的可见表面逐字一致——
/// `info commands`/`info procs` 枚举序（canonical seed + 注册序重放）、
/// 标准库 proc 体（unknown/auto_load/history）、`tcl_platform`、
/// `auto_path`/`tcl_library` 报告值。
#[test]
fn snapshot_interp_surface_is_byte_identical() {
    let mut a = Interp::new(); // 物化（或复用——序无关）
    let mut b = Interp::new(); // 快照复用形态
    for probe in [
        "info commands",
        "info procs",
        "info commands ::tcl::*",
        "lsort [info procs ::tcl::*]",
        "set auto_path",
        "set tcl_library",
        "set tcl_pkgPath",
        "array get tcl_platform",
        "info body unknown",
        "info args unknown",
        "info body auto_load",
        "info body history",
        "info body ::tcl::zipfs::Find",
        "package present Tcl",
        "namespace children ::tcl",
        "lsort [info commands ::tcl::mathop::*]",
    ] {
        let sa = ev(&mut a, probe);
        let sb = ev(&mut b, probe);
        assert_eq!(sa, sb, "surface drift at {probe:?}");
    }
    // 标准库 proc 在席（boot 求值重放发生的定义）。
    assert_eq!(ev(&mut b, "namespace which -command unknown"), "::unknown");
    assert_eq!(
        ev(&mut b, "namespace which -command auto_load"),
        "::auto_load"
    );
    assert_eq!(ev(&mut b, "namespace which -command history"), "::history");
}

/// 隔离面（守卫原文）：快照复用 Interp 的 `auto_path`/`tcl_library`/
/// 全局变量互不影响——一个 Interp 的变更不越过共享的编译产物。
#[test]
fn snapshot_interps_globals_isolated() {
    let mut a = Interp::new();
    let mut b = Interp::new();
    let b_auto = ev(&mut b, "set auto_path");
    let b_lib = ev(&mut b, "set tcl_library");
    let b_machine = ev(&mut b, "set tcl_platform(machine)");
    // A 侧全面扰动。
    ev(&mut a, "set isol_probe 42");
    ev(&mut a, "lappend auto_path /rtcl/isol/dir");
    ev(&mut a, "set tcl_library /rtcl/isol/lib");
    ev(&mut a, "set ::tcl_pkgPath /rtcl/isol/pkg");
    ev(&mut a, "set tcl_platform(machine) rtcl-isol");
    ev(&mut a, "proc isol_proc {} { return 1 }");
    ev(&mut a, "rename unknown unknown_isol_shadow");
    // B 侧不受影响。
    assert_eq!(ev(&mut b, "info exists isol_probe"), "0");
    assert!(ev(&mut b, "set auto_path") == b_auto, "auto_path drifted");
    assert!(
        ev(&mut b, "set tcl_library") == b_lib,
        "tcl_library drifted"
    );
    assert!(
        ev(&mut b, "set tcl_platform(machine)") == b_machine,
        "tcl_platform drifted"
    );
    assert_eq!(ev(&mut b, "namespace which -command isol_proc"), "");
    assert_eq!(ev(&mut b, "namespace which -command unknown"), "::unknown");
    // 反向：B 扰动不影响 A。
    ev(&mut b, "set isol_probe_b 7");
    assert_eq!(ev(&mut a, "info exists isol_probe_b"), "0");
}

/// proc 重定义隔离：A 侧重定义标准库 proc（体变更）不影响 B 的共享
/// 快照体；A 的后续调用用 A 的新体。
#[test]
fn proc_redefinition_stays_per_interp() {
    let mut a = Interp::new();
    let mut b = Interp::new();
    let body_b = ev(&mut b, "info body unknown");
    ev(&mut a, "proc unknown args { return ISOL-UNKNOWN }");
    assert_eq!(ev(&mut a, "unknown"), "ISOL-UNKNOWN");
    assert_eq!(ev(&mut b, "info body unknown"), body_b);
    assert_ne!(ev(&mut a, "info body unknown"), body_b);
    // B 重定义亦只落 B。
    ev(&mut b, "proc unknown args { return B-SIDE }");
    assert_eq!(ev(&mut b, "unknown"), "B-SIDE");
    assert_eq!(ev(&mut a, "unknown"), "ISOL-UNKNOWN");
}

/// proc statics 每定义新建：共享编译体的两个 Interp 调同一 proc，
/// static 计数互不可见（体共享 ≠ 状态共享）。
#[test]
fn shared_body_statics_stay_per_interp() {
    let mut a = Interp::new();
    let mut b = Interp::new();
    // 4-arg 形（jimtcl 兼容面）：statics 表在定义点，体指纹相同 →
    // 快照 proc 体共享路径。
    let script = "proc counter {} {{n 0}} { incr n; return $n }";
    // proc 定义返回空串（oracle 同形）。
    assert_eq!(ev(&mut a, script), "");
    assert_eq!(ev(&mut b, script), "");
    assert_eq!(ev(&mut a, "counter"), "1");
    assert_eq!(ev(&mut a, "counter"), "2");
    assert_eq!(ev(&mut b, "counter"), "1");
}

/// zipfs 共享表卷隔离：A unmount 标准库卷只丢 A 的引用——B 的卷面
/// 原样（file exists 命中），B 的 stdlib proc 体不受 A 卸卷影响
/// （编译产物与卷数据独立驻留）。
#[test]
fn zipfs_shared_volume_unmount_is_per_interp() {
    let lib_file = "//zipfs:/app/tcl_library/init.tcl";
    let mut a = Interp::new();
    let mut b = Interp::new();
    assert_eq!(ev(&mut a, &format!("zipfs exists {lib_file}")), "1");
    assert_eq!(ev(&mut b, &format!("zipfs exists {lib_file}")), "1");
    ev(&mut a, "zipfs unmount //zipfs:/app");
    assert_eq!(ev(&mut a, &format!("zipfs exists {lib_file}")), "0");
    assert_eq!(ev(&mut b, &format!("zipfs exists {lib_file}")), "1");
    assert_eq!(ev(&mut b, "namespace which -command unknown"), "::unknown");
}

/// `interp create` 子解释器（Tcl 面同形）：子间 auto_path/全局互不影响，
/// 子面与父面的标准库定义一致。
#[test]
fn child_interps_isolated_via_snapshot() {
    let mut m = Interp::new();
    ev(&mut m, "interp create c1");
    ev(&mut m, "interp create c2");
    let p_unknown = ev(&mut m, "info body unknown");
    assert_eq!(ev(&mut m, "c1 eval {info body unknown}"), p_unknown);
    assert_eq!(ev(&mut m, "c2 eval {info body unknown}"), p_unknown);
    ev(&mut m, "c1 eval {set who c1; lappend auto_path /c1/dir}");
    assert_eq!(ev(&mut m, "c2 eval {info exists who}"), "0");
    assert_eq!(
        ev(&mut m, "c2 eval {llength $auto_path}"),
        ev(&mut m, "llength $auto_path")
    );
    assert_eq!(ev(&mut m, "info exists who"), "0");
    // 子的 tcl_library 报告值同形 zipfs 面。
    assert_eq!(
        ev(&mut m, "c1 eval {set tcl_library}"),
        "//zipfs:/app/tcl_library"
    );
    assert_eq!(
        ev(&mut m, "c2 eval {set tcl_library}"),
        "//zipfs:/app/tcl_library"
    );
}
