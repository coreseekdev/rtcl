//! 失效行为矩阵（P1 前置钉形，ARCH-TODO「Interp 状态骨架」）。
//!
//! 钉「哪些变异 bump 哪些纪元」的 CURRENT 行为：每个场景用新 Interp，
//! setup 跑完后取 `tier1_epoch`/`cmd.generation` 基线，跑场景脚本，断言
//! 两个纪元的精确增量。P1 单点失效入口（`invalidate(reason)`）重构前后
//! 矩阵必须逐行不变——等价证明即本文件的 diff-free。
//!
//! 语义纪要（勘定自重构前源码）：
//! - `cmd.generation`：解析缓存/CmdSite token 老化面，消费全为相等比较；
//! - `tier1_epoch`：Tier1 折叠世界代，消费全为 `code.epoch == tier1_epoch`
//!   相等比较；boot 后恒 0（形状指纹，vm_exec `bytecode_applicable`）。
//! - `invalidate(Tier1LeafRenamed)`（原 `note_tier1_mutation`）只 bump
//!   epoch（叶名白名单过滤），不动 generation——配对的 generation
//!   bump 在调用点；
//! - `invalidate(Sweep)`（原 `note_tier1_sweep`）只无条件 bump epoch
//!   （teardown/trace 世界切换），不动 generation；
//! - execution trace 的 add/remove 是仅有的「epoch bump 但不动命令表」
//!   变异面（gen +0 行）。

use crate::command::{CommandFunc, CommandMeta};
use crate::error::Result;
use crate::interp::Interp;
use crate::value::Value;

fn nop_cmd(_interp: &mut Interp, _args: &[Value]) -> Result<Value> {
    Ok(Value::empty())
}

/// 场景行：setup 每条单独 eval（失败即 panic——setup 失效会毒化行），
/// 然后取基线、跑 scenario、记录 (epoch Δ, gen Δ) 精确增量。
struct Row {
    name: &'static str,
    setup: &'static [&'static str],
    scenario: &'static str,
    epoch_delta: u64,
    gen_delta: u64,
}

fn measure(interp: &mut Interp, row: &Row) -> (u64, u64, Option<String>) {
    for s in row.setup {
        if let Err(e) = interp.eval(s) {
            panic!("row {}: setup {s:?} failed: {e}", row.name);
        }
    }
    let e0 = interp.tier1_epoch;
    let g0 = interp.cmd.generation;
    let err = interp.eval(row.scenario).err().map(|e| e.to_string());
    (interp.tier1_epoch - e0, interp.cmd.generation - g0, err)
}

fn run_rows(rows: &[Row]) {
    let mut failed = 0;
    for row in rows {
        let mut interp = Interp::new();
        let (ed, gd, err) = measure(&mut interp, row);
        let ok = ed == row.epoch_delta && gd == row.gen_delta;
        if !ok {
            failed += 1;
        }
        let status = if ok { "ok" } else { "MISMATCH" };
        println!(
            "[{status}] {:24} epoch Δ={} (want {}) gen Δ={} (want {}){}",
            row.name,
            ed,
            row.epoch_delta,
            gd,
            row.gen_delta,
            err.map(|e| format!("  [scenario errored: {e}]"))
                .unwrap_or_default(),
        );
    }
    assert_eq!(failed, 0, "{failed} matrix row(s) drifted");
}

// ── boot 形状指纹 ────────────────────────────────────────────────────────

#[test]
fn boot_fingerprint_epoch_is_zero() {
    let interp = Interp::new();
    assert_eq!(
        interp.tier1_epoch, 0,
        "boot 不得 bump tier1_epoch（形状指纹）"
    );
    assert!(interp.cmd.generation > 0, "boot stdlib 注册必老化解码缓存");
}

// ── eval 驱动场景 ────────────────────────────────────────────────────────

#[test]
fn invalidation_matrix_eval_driven() {
    let rows = &[
        // proc 定义（proc.rs 定义面：tier1 叶名过滤 + generation）
        Row {
            name: "proc_plain",
            setup: &[],
            scenario: "proc p1 {} {x}",
            epoch_delta: 0,
            gen_delta: 1,
        },
        Row {
            name: "proc_tier1_leaf",
            setup: &[],
            scenario: "proc set {args} {return 1}",
            epoch_delta: 1,
            gen_delta: 1,
        },
        Row {
            name: "proc_assoc_head",
            setup: &[],
            scenario: "proc + {args} {return 1}",
            epoch_delta: 1,
            gen_delta: 1,
        },
        // rename（双 bump 面：proc.rs rename 块 tier1 双端 + cmd_mutate
        // 单咽喉各自带 tier1/generation——plain 行 gen Δ=2 是 CURRENT 行为）
        Row {
            name: "rename_plain",
            setup: &["proc zz1 {} {x}"],
            scenario: "rename zz1 zz2",
            epoch_delta: 0,
            gen_delta: 2,
        },
        Row {
            name: "rename_away_tier1",
            setup: &[],
            scenario: "rename set ss1",
            epoch_delta: 2,
            gen_delta: 2,
        },
        Row {
            name: "rename_to_tier1",
            setup: &["rename set ss9"],
            scenario: "rename ss9 set",
            epoch_delta: 1,
            gen_delta: 2,
        },
        Row {
            name: "rename_tier1_to_tier1",
            setup: &["rename incr in9"],
            scenario: "rename set incr",
            epoch_delta: 3,
            gen_delta: 2,
        },
        // namespace delete（teardown sweep 面）
        Row {
            name: "ns_delete_tree",
            setup: &["namespace eval nd1 {proc np1 {} {x}; proc np2 {} {y}}"],
            scenario: "namespace delete nd1",
            epoch_delta: 1,
            gen_delta: 1,
        },
        Row {
            name: "ns_delete_root",
            setup: &[],
            scenario: "namespace delete ::",
            epoch_delta: 1,
            gen_delta: 1,
        },
        // namespace path（setter = sweep + generation）
        Row {
            name: "ns_path_set",
            setup: &[],
            scenario: "namespace path ::tcl",
            epoch_delta: 1,
            gen_delta: 1,
        },
        // import / forget（源 ns 须 namespace export 过才入匹配集——
        // 未导出的 import 静默不绑，只剩尾部无条件 generation bump）
        Row {
            name: "ns_import",
            setup: &["namespace eval ni1 {proc ip1 {} {x}; namespace export ip1}"],
            scenario: "namespace import ni1::ip1",
            epoch_delta: 0,
            gen_delta: 1,
        },
        Row {
            name: "ns_import_tier1_leaf",
            // import 落点叶名撞 Tier1 名单（子 ns 内叶名空闲才合法）
            setup: &["namespace eval ni3 {proc incr {args} {return 7}; namespace export incr}"],
            scenario: "namespace eval impx {namespace import ::ni3::incr}",
            epoch_delta: 1,
            gen_delta: 1,
        },
        Row {
            name: "ns_forget",
            // forget：doomed 别名逐条 cmd_mutate（别名条目不在统一表时
            // 早退零 bump）+ 尾部 sweep + generation——CURRENT = (1,1)
            setup: &[
                "namespace eval nf1 {proc fp1 {} {x}}",
                "namespace import nf1::fp1",
            ],
            scenario: "namespace forget fp1",
            epoch_delta: 1,
            gen_delta: 1,
        },
        // ensemble create（M3 失效完备点：tier1(name) + cmd_mutate 替换面）
        Row {
            name: "ensemble_create_plain",
            setup: &[],
            scenario: "namespace ensemble create -command enp1",
            epoch_delta: 0,
            gen_delta: 1,
        },
        Row {
            name: "ensemble_create_tier1",
            setup: &[],
            scenario: "namespace ensemble create -command incr",
            epoch_delta: 2,
            gen_delta: 2,
        },
        // interp alias（add = introspect 面；remove = alias 摘除面）
        Row {
            name: "alias_add",
            setup: &[],
            scenario: "interp alias {} aa1 {} set",
            epoch_delta: 0,
            gen_delta: 1,
        },
        Row {
            name: "alias_add_tier1",
            // 别名替换既有命令名（set）：多重替换面 bump——CURRENT=(3,3)
            setup: &[],
            scenario: "interp alias {} set {} string",
            epoch_delta: 3,
            gen_delta: 3,
        },
        Row {
            name: "alias_remove",
            setup: &["interp alias {} aa2 {} string"],
            scenario: "interp alias {} aa2 {}",
            epoch_delta: 0,
            gen_delta: 1,
        },
        Row {
            name: "alias_remove_tier1",
            setup: &["interp alias {} incr {} string"],
            scenario: "interp alias {} incr {}",
            epoch_delta: 1,
            gen_delta: 1,
        },
        // coroutine（resume 命令按 coro 名挂表——叶名同律过滤）
        Row {
            name: "coro_plain",
            setup: &[],
            scenario: "coroutine co1 apply {{} {yield}}",
            epoch_delta: 0,
            gen_delta: 1,
        },
        Row {
            name: "coro_tier1",
            setup: &[],
            scenario: "coroutine set apply {{} {yield}}",
            epoch_delta: 1,
            gen_delta: 1,
        },
        // oo 对象（attach_object / detach_identity）
        Row {
            name: "oo_create_plain",
            setup: &[],
            scenario: "oo::object create ob1",
            epoch_delta: 0,
            gen_delta: 1,
        },
        Row {
            name: "oo_create_tier1",
            // 对象命令不得撞既有名——先腾名再建（attach_object Tier1 臂）
            setup: &["rename set set_orig"],
            scenario: "oo::object create set",
            epoch_delta: 1,
            gen_delta: 1,
        },
        Row {
            name: "oo_destroy_plain",
            setup: &["oo::object create ob2"],
            scenario: "ob2 destroy",
            epoch_delta: 0,
            gen_delta: 1,
        },
        // trace：execution add/remove = 仅 epoch（世界切换 sweep），
        // command trace = 零 bump（护栏行：防意外扩散）
        Row {
            name: "trace_add_execution",
            setup: &["proc th1 {args} {string length x}"],
            scenario: "trace add execution incr {enter} th1",
            epoch_delta: 1,
            gen_delta: 0,
        },
        Row {
            name: "trace_remove_execution",
            setup: &[
                "proc th2 {args} {string length x}",
                "trace add execution incr {enter} th2",
            ],
            scenario: "trace remove execution incr {enter} th2",
            epoch_delta: 1,
            gen_delta: 0,
        },
        Row {
            name: "trace_add_command_zero",
            setup: &["proc th3 {args} {string length x}"],
            scenario: "trace add command incr {delete} th3",
            epoch_delta: 0,
            gen_delta: 0,
        },
        // proc frame 出口 local 清理（call.rs local_procs 面；注册名
        // `::rtcl::local`——oracle 9.1 无裸 local 面）
        Row {
            name: "local_cleanup_plain",
            setup: &[
                "proc lp_maker1 {} {proc lpx1 {} {expr 1}; return lpx1}",
                "proc lh1 {} {::rtcl::local lp_maker1}",
            ],
            scenario: "lh1",
            epoch_delta: 0,
            gen_delta: 2,
        },
        Row {
            name: "local_cleanup_tier1",
            setup: &[
                "proc mk_set1 {} {proc set {args} {return 3}; return set}",
                "proc lh2 {} {::rtcl::local mk_set1}",
            ],
            scenario: "lh2",
            epoch_delta: 2,
            gen_delta: 2,
        },
        // proc statics 回写（call.rs 写背面：仅 generation；statics 是
        // proc 四参形 `proc name args statics body`，statics 每元素
        // {varName ?init?} 子列表）
        Row {
            name: "statics_writeback",
            setup: &["proc sh1 {} {{s1 0}} {incr s1; return $s1}"],
            scenario: "sh1",
            epoch_delta: 0,
            gen_delta: 1,
        },
    ];
    run_rows(rows);
}

// ── registry Rust 宿主 API 面 ────────────────────────────────────────────

#[test]
fn invalidation_matrix_registry_api() {
    let cases: &[(&str, fn(&mut Interp), (u64, u64))] = &[
        (
            "register_plain",
            |i| {
                i.register_command("rcmd1", nop_cmd as CommandFunc);
            },
            (0, 1),
        ),
        (
            "register_tier1",
            |i| {
                i.register_command("set", nop_cmd as CommandFunc);
            },
            (1, 1),
        ),
        (
            "register_meta_tier1",
            |i| {
                i.register_command_with_meta(
                    "while",
                    nop_cmd as CommandFunc,
                    CommandMeta {
                        usage: "x",
                        help: "y",
                        split: None,
                    },
                );
            },
            (1, 1),
        ),
        (
            "delete_command_plain",
            |i| {
                let _ = i.delete_command("string");
            },
            (0, 1),
        ),
        (
            "delete_command_tier1",
            |i| {
                let _ = i.delete_command("set");
            },
            (1, 1),
        ),
    ];
    let mut failed = 0;
    for (name, op, want) in cases {
        let mut interp = Interp::new();
        let e0 = interp.tier1_epoch;
        let g0 = interp.cmd.generation;
        op(&mut interp);
        let got = (interp.tier1_epoch - e0, interp.cmd.generation - g0);
        let ok = got == *want;
        if !ok {
            failed += 1;
        }
        println!(
            "[{}] {name:24} (epoch Δ{}, gen Δ{}) want {want:?}",
            if ok { "ok" } else { "MISMATCH" },
            got.0,
            got.1,
        );
    }
    assert_eq!(failed, 0, "{failed} registry matrix row(s) drifted");
}
