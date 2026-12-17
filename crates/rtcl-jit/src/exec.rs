//! JIT 执行器（feature `jit-exec`，wasmi 引擎）：ABI v2 宿主实现 + 顶层
//! 单元驱动。宿主全部经 rtcl-core/rtcl-vm 公共 API 路由——语义对齐的
//! 三条锚：
//!
//! - **命令**（`rtcl.call`）：`interp.eval("\n"*(L-1) + site_text)`——
//!   原文经解释器全链路执行（dispatch/错误帧/步数/trace 全在 interp），
//!   换行前缀使 harness 帧的行号与 vm_exec 的 `entry_offset+site.line`
//!   相同。字节级等价由构造保证。
//! - **变量/算术兜底**（`get_var`/`set_var`/`incr_var`/`binary_op`/
//!   `bool_test`）：`read_var`/`set_var`/`incr_var` 与
//!   `types::eval_expr`（带 canonical 引用的原文嵌入）——vm_exec 同款
//!   入口。守卫失败 = 调宿主 full-semantics import（「编译仍全量、
//!   运行时快慢分流」，§2）。
//! - **错误协议**：宿主 eval 错误（case a）→ `interp.error_report` 出
//!   报告；快车道宿主错误（case b）→ 驱动机械复刻 `err_harness_frame`
//!   /`unwind_subs`/`error_report` 的字符串协议（fail 表的静态
//!   cur_site/bodies 上下文）。
//!
//! 变量缓存（wasm 内存 + dirty 位）：**仅宿主 `rtcl.call` 之前允许**
//! （新进程不变量：首次命令调用之前不可能存在 trace/upvar/链接——
//! 首次 `rtcl.call` 时宿主清零 `caching` global，此后全部走宿主）。

// 本文件 Host 持 *mut Interp（M2 seam 的所有权交换）；unsafe 收敛于 irp()。
#![allow(unsafe_code)]

use crate::abi::{self, code};
use crate::emit;
use crate::pass::EmitConfig;
use rtcl_core::value::Value;
use rtcl_core::Error;
use rtcl_core::Interp;
use rtcl_parser::{ByteCode, Compiler, ScriptUnit};
use std::rc::Rc;

pub(crate) use crate::host::Host;
pub(crate) use crate::host::{arena_of, classify_control, FlowDecode, Pending, STALE_MARK};

/// 顶层执行结果。
pub enum Outcome {
    /// 单元未被接受（编译拒绝）——调用方走 `interp.eval`（保证字节等价）。
    Fallback,
    /// `run()` 的 Tcl result code + 挂起错误的处置提示。
    Completed { code: i32, exit_code: Option<i32> },
}

/// 宿主侧挂起错误：`from_eval` = 来自 `rtcl.call` 的 eval（解释器已
/// 累积 errorInfo——case a）；否则快车道宿主原语错误（case b）。
/// 执行引擎选择。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EngineKind {
    /// wasmi（in-process 纯 Rust；judge/bench 默认）。
    #[default]
    Wasmi,
    /// wasmtime（native JIT；feature `jit-native`）。
    Wasmtime,
}

/// 顶层驱动：接受则 wasm 执行，否则 Fallback。
pub struct JitRun {
    pub outcome: Outcome,
    /// case b 的终局报告（jitsh 打印）；case a 由调用方走 error_report。
    pub driver_report: Option<String>,
    /// case a 的错误（moved out 供 error_report）。
    pub eval_error: Option<Error>,
    /// run() 的 result 值（set_result）。
    pub result: Option<Value>,
}

fn fallback_run() -> JitRun {
    JitRun {
        outcome: Outcome::Fallback,
        driver_report: None,
        eval_error: None,
        result: None,
    }
}

fn fallback(interp: Interp) -> (Interp, JitRun) {
    (interp, fallback_run())
}

/// 顶层 fast 执行的结果 → JitRun（rc 语义 = finish() 同款）。
pub(crate) fn map_fast_top_run(r: rtcl_core::Result<Value>) -> JitRun {
    match r {
        Ok(v) => completed(code::OK, None, Some(v), None),
        Err(e) => match &e {
            Error::ControlFlow {
                kind: rtcl_vm::error::ControlFlow::Return,
                value,
                ..
            } => completed(code::RETURN, None, value.clone(), None),
            Error::ControlFlow {
                kind: rtcl_vm::error::ControlFlow::Exit,
                value,
                ..
            } => completed(
                code::EXIT,
                value.as_ref().and_then(|v| v.as_int()).map(|i| i as i32),
                None,
                None,
            ),
            Error::ControlFlow { kind, .. } => completed(
                if matches!(kind, rtcl_vm::error::ControlFlow::Break) {
                    code::BREAK
                } else {
                    code::CONTINUE
                },
                None,
                None,
                Some(e),
            ),
            _ => completed(code::ERROR, None, None, Some(e)),
        },
    }
}

fn completed(
    code: i32,
    exit_code: Option<i32>,
    result: Option<Value>,
    eval_error: Option<Error>,
) -> JitRun {
    JitRun {
        outcome: Outcome::Completed { code, exit_code },
        driver_report: None,
        eval_error,
        result,
    }
}

pub fn run_top(interp: Interp, script: &str, file: &str) -> (Interp, JitRun) {
    run_top_with(interp, script, file, engine_from_env())
}

/// `RTCL_JIT_ENGINE=wasmtime|wasmi`（默认 wasmi）。
pub fn engine_from_env() -> EngineKind {
    // 默认 = wasmi（JIT 的进程内执行 target——纯 Rust 全平台可用，
    // 含主 target wasm32-unknown-unknown 的 wasmi-in-wasm 路径）。
    // wasmtime = 显式 opt-in（RTCL_JIT_ENGINE=wasmtime + jit-native
    // feature；Cranelift 原生编译，native bench 档）。
    // 一次读缓存：exec_proc_body 每 proc 调用都分派引擎，避免热路径
    // 反复 getenv（与 proc_exec::fast_tier_enabled/pool_optin 同口径）。
    static V: std::sync::OnceLock<EngineKind> = std::sync::OnceLock::new();
    *V.get_or_init(|| match crate::env_value("RTCL_JIT_ENGINE").as_deref() {
        Some("wasmtime") if cfg!(feature = "jit-native") => EngineKind::Wasmtime,
        _ => EngineKind::Wasmi,
    })
}

pub fn run_top_with(
    mut interp: Interp,
    script: &str,
    file: &str,
    engine: EngineKind,
) -> (Interp, JitRun) {
    let unit = match ScriptUnit::parse(script) {
        Ok(u) => u,
        Err(_) => return (interp, fallback_run()),
    };
    // 解释器原生超指令（rtcl-ir 的 fuse_pairs）先展开回规范窗口：JIT
    // 接受集/降级路径无需跟进修补（口径与替代方案见
    // docs/JIT-OPCODE-DELTA.md；将来做原生 lower 时删掉本展开即可）。
    let bc = Compiler::compile_unit(Rc::clone(&unit.source), &unit.commands, false).unfused();
    // M3 执行 trace 入口门：trace 只在分派/树走查面触发，折叠 op
    // （set/incr/lappend…）绕过分派——在册 trace 的世界里 wasm 折叠
    // op 全部不可观察。先于 epoch gate（与 rtcl-vm 的
    // bytecode_applicable 首门同口径；jitsh 单文件单元里 trace add
    // 由 `trace add execution` 的 epoch bump 在回边比对点接住，此处
    // 拦的是「trace 先于单元注册」的嵌入式窗口——h5 探针面）。
    if interp.has_exec_traces() {
        return fallback(interp);
    }
    // M3 入口失效 gate —— 与 rtcl-vm eval.rs 的 bytecode_cache gate
    // 逐条对齐（!fallback 由 emit::compile 的拒绝路径等价承担）：
    // 单元编译时代的 `epoch` != 解释器当前 tier1_epoch ⇒ Tier1 折叠
    // 已被中途的命令注册/改名/删除（proc set、rename、宿主注册……）
    // 作废，整单元回解释器（Fallback ⇒ interp.eval ⇒ 同一款 gate ⇒
    // 树遍历）。vm_exec 的语义是仅单元入口检查（同单元内 bump 不
    // 重 gate——e1/e2 探针口径），本 gate 同样只在该入口比较一次。
    // 现场编译的单元 epoch 恒 0（ByteCode 默认；proc body 由
    // compile_proc_body 盖章），故 bump 后本 gate 恒失败——与
    // vm_exec 的「bump 后顶层 eval 全走树遍历」行为严格一致。
    if bc.epoch != interp.tier1_epoch() {
        return fallback(interp);
    }
    let module = match emit::compile(&bc, &EmitConfig::default()) {
        Ok(m) => m,
        Err(_) => return (interp, fallback_run()),
    };
    // v5 顶层同款：循环内命令分派（DynCall/Call）的经典 wasm 每迭代
    // 宿主协议（var 缓存失效 + 分派往返）远慢于解释器原生分派——
    // dict_ops 23×/list_ops 9× 实测亏；arith/var_incr 纯算术循环
    // classic 1.4-1.9× 赢。回落 interp.eval（jitsh main 的 Fallback
    // 分支）。aggressive（wasm32）：解释器基线 wasm 化，保留 classic。
    if !crate::aggressive_tier() && crate::pass::assemble::callsite_in_loop(&module.l3) {
        return fallback(interp);
    }
    // 顶层 fast tier（C4）：toplevel slot 单元走 fast 执行——exit flush
    // /分派边界 flush+resync 既有机制覆盖全局别名。None → classic 回落。
    if let Some(meta) = &module.fast {
        let mut interp_mut = interp;
        // jit-native 多一个引擎选择参数（wasmtime/wasmi 分派）；jit-exec
        // 构建只有 wasmi 驱动。
        #[cfg(feature = "jit-native")]
        let fast_run =
            crate::fast::execute_fast_top(&mut interp_mut, &bc, &module, meta.clone(), engine);
        #[cfg(not(feature = "jit-native"))]
        let fast_run = crate::fast::execute_fast_top(&mut interp_mut, &bc, &module, meta.clone());
        if let Some(run) = fast_run {
            return (interp_mut, run);
        }
        interp = interp_mut;
    }
    match engine {
        #[cfg(feature = "jit-native")]
        EngineKind::Wasmtime => crate::exec_wasmtime::execute(interp, &bc, &module, file),
        EngineKind::Wasmi => execute(interp, &bc, &module, file),
        #[cfg(not(feature = "jit-native"))]
        EngineKind::Wasmtime => execute(interp, &bc, &module, file),
    }
}

/// 从实例 memory 读 n 个 u64（暂存区协议）。
pub(crate) fn read_words(c: &wasmi::Caller<'_, Host>, base: i32, n: i32) -> Vec<u64> {
    let n_words = n.max(0) as usize;
    let mut bytes = vec![0u8; n_words * 8];
    let mut words = vec![0u64; n_words];
    if let Some(wasmi::Extern::Memory(m)) = c.get_export("memory") {
        let _ = m.read(c, base as usize, &mut bytes);
        for (i, w) in words.iter_mut().enumerate() {
            let mut b = [0u8; 8];
            b.copy_from_slice(&bytes[i * 8..i * 8 + 8]);
            *w = u64::from_le_bytes(b);
        }
    }
    words
}

/// towasm 产物回环入口：以既有字节在 wasmi 顶层执行（execute 的 pub
/// 包装——产物即产品：任意引擎拿到同一份 .wasm 都应等价执行，见
/// crates/rtcl-towasm 的跨引擎 roundtrip 门禁）。
pub fn execute_artifact_wasmi(
    interp: Interp,
    bc: &ByteCode,
    module: &emit::Module,
    file: &str,
) -> (Interp, JitRun) {
    // 产物回环入口与 run_top_with 同一门面（rtcl-towasm lib 同口径）：
    // 在册执行 trace 的世界折叠 op 不可观察——整单元回解释器。
    if interp.has_exec_traces() {
        return fallback(interp);
    }
    execute(interp, bc, module, file)
}

/// wasmi 常规宿主 linker 注册（顶层 execute 与 classic proc 池共用）：
/// globals + fast stub imports + 全套 `rtcl.*` ABI 路由。
pub(crate) fn wasmi_abi_linker(
    mut store: &mut wasmi::Store<Host>,
    epoch0: i64,
) -> wasmi::Linker<Host> {
    use wasmi::{Caller, Extern, Linker, Val};

    let mut linker = <Linker<Host>>::new(store.engine());
    // globals（fuel=0 触发首步充值；epoch 恒 0——驱动 M1' 不失效；
    // caching=1 直到首次 rtcl.call）。句柄克隆进宿主闭包（wasm→宿主
    // 直写 global，§3「宿主充值」）。
    macro_rules! def {
        ($($name:literal => $v:expr),* $(,)?) => {
            $(linker.define("rtcl", $name, $v).unwrap();)*
        };
    }
    let g_fuel = wasmi::Global::new(&mut store, wasmi::Val::I64(0), wasmi::Mutability::Var);
    let g_epoch = wasmi::Global::new(&mut store, wasmi::Val::I64(epoch0), wasmi::Mutability::Var);
    let g_caching = wasmi::Global::new(&mut store, wasmi::Val::I32(1), wasmi::Mutability::Var);
    def!(
        "fuel" => Extern::Global(g_fuel),
        "epoch" => Extern::Global(g_epoch),
        "caching" => Extern::Global(g_caching),
    );
    {
        let mk_val = |v: i32| wasmi::Val::I32(v);
        let mem = wasmi::Memory::new(&mut store, wasmi::MemoryType::new(1, None)).unwrap();
        let tbl = wasmi::Table::new(
            &mut store,
            wasmi::TableType::new(wasmi::RefType::Func, 256, None),
            wasmi::Ref::Func(wasmi::Nullable::Null),
        )
        .unwrap();
        let g_cur = wasmi::Global::new(&mut store, mk_val(0), wasmi::Mutability::Var);
        let g_scb = wasmi::Global::new(&mut store, mk_val(0), wasmi::Mutability::Var);
        let g_fd = wasmi::Global::new(&mut store, mk_val(0), wasmi::Mutability::Var);
        let g_dty = wasmi::Global::new(&mut store, mk_val(0), wasmi::Mutability::Var);
        def!(
            "memory" => Extern::Memory(mem),
            "funs" => Extern::Table(tbl),
            "cur_proc" => Extern::Global(g_cur),
            "site_cache_base" => Extern::Global(g_scb),
            "fast_depth" => Extern::Global(g_fd),
            "dirty" => Extern::Global(g_dty),
        );
    }
    crate::classic_host_imports!(linker, g_caching, g_fuel, Caller, Val, read_words);
    linker
}

fn execute(interp: Interp, bc: &ByteCode, module: &emit::Module, file: &str) -> (Interp, JitRun) {
    use wasmi::{Engine, Module, Store, TypedFunc};

    // arena 预驻留：0=UNSET 1=哨兵保留 2=EMPTY 3..=常量池。
    // M3：epoch global 以解释器当前代初始化（替换 M1' 的硬编码 0）。
    // 运行中不刷新——vm_exec 的失效语义是仅单元入口检查（入口 gate
    // 在 run_top_with），回边比对（EpochCheck{at_entry:false} →
    // STALE）为 M4 的模块缓存/proc-body 钩子预留：届时按调用入口
    // 拒绝陈旧模块即可，无需中断运行。
    let epoch0 = interp.tier1_epoch() as i64;
    // M2 seam：Host 持指针（单线程作用域借用）——Interp 本体留在本
    // 栈帧，Store drop 后取回返回。
    let mut interp_cell = interp;
    let host = Host::new(&mut interp_cell as *mut Interp, arena_of(bc), bc, module);
    let watermark = host.arena_len();

    let engine = Engine::default();
    let wmodule = match Module::new(&engine, &module.bytes[..]) {
        Ok(m) => {
            // 诊断开关：RTCL_JIT_DUMP=<path> 落盘模块（M2 调试用）。
            if let Some(p) = std::env::var_os("RTCL_JIT_DUMP") {
                let _ = std::fs::write(&p, &module.bytes[..]);
            }
            m
        }
        Err(e) => panic!("jit: emitted module invalid: {e}"),
    };
    let mut store = Store::new(&engine, host);
    let linker = wasmi_abi_linker(&mut store, epoch0);
    let instance = linker
        .instantiate_and_start(&mut store, &wmodule)
        .unwrap_or_else(|e| panic!("jit: instantiate failed: {e}"));
    // ABI 版本比对（docs/ABI-OPT-NOTES.md §3a）：实例化后立即调用。
    // in-process 发射恒匹配；真实靶 = towasm 产物与跨构建消费方
    // （execute_artifact_wasmi 经此入口）。fast 驱动不做检查（同理
    // in-process，无错配可能）。
    let ver: TypedFunc<(), i32> = instance
        .get_typed_func(&store, "rtcl_abi_version")
        .expect("jit: no rtcl_abi_version export (pre-versioning artifact)");
    let v = ver
        .call(&mut store, ())
        .unwrap_or_else(|t| panic!("jit: rtcl_abi_version trap: {t:?}"));
    if let Err(msg) = abi::abi_version_compatible(v) {
        panic!("jit: {msg}");
    }
    let run: TypedFunc<(), i32> = instance.get_typed_func(&store, "run").unwrap();

    rtcl_vm::interp::set_jit_call_in_flight(true);
    let rc = run.call(&mut store, ()).unwrap_or_else(|trap| {
        rtcl_vm::interp::set_jit_call_in_flight(false);
        // wasm trap = 内部 bug（越界/除零未兜底等）——显式失败。
        panic!("jit: wasm trap: {trap:?}")
    });
    // run 结束缓存回写：caching=1 期间 StoreVar 只写 wasm 缓存（值栈
    // 区），缓存随 Store 丢弃——interp 帧从未回写。单单元 judge 全经
    // set_result/puts（宿主出口）不可见；跨单元读帧（REPL 多次 eval、
    // towasm 产物消费方、rtcl-wasm 嵌入）读到陈旧值 = 正确性缺口。
    // 逐 var 查 STATE：2=脏 → set_var_raw 回写（O(nvars) 内存读 +
    // 脏项宿主 set）。
    {
        let nvars = module.l2.vars.len().min(crate::abi::cache::MAX_VARS);
        if nvars > 0 {
            if let Some(wasmi::Extern::Memory(m)) = instance.get_export(&mut store, "memory") {
                let mut states = vec![0u8; nvars];
                if m.read(&mut store, crate::abi::cache::STATE as usize, &mut states)
                    .is_ok()
                {
                    let mut vals = vec![0u8; nvars * 8];
                    let _ = m.read(&mut store, crate::abi::cache::VALUES as usize, &mut vals);
                    for (k, v) in module.l2.vars.iter().enumerate() {
                        if states[k] == 2 {
                            let mut b = [0u8; 8];
                            b.copy_from_slice(&vals[k * 8..k * 8 + 8]);
                            let tagged = i64::from_le_bytes(b);
                            let name_h = crate::abi::const_handle(v.const_idx) as i32;
                            store.data_mut().set_var_raw(name_h, tagged);
                        }
                    }
                }
            }
        }
    }

    rtcl_vm::interp::set_jit_call_in_flight(false);

    // ④ 中途 bump：整单元 STALE → 从 bump 命令的下一条顶层命令树走查
    //（上下文保持；非边界 bump 维持错误报告现状）。重分派后按正常
    // 完成收束（结果 = 重分派结果，或 bump 恰在末条时的暂存结果）。
    let rc = if rc == code::STALE {
        let stale = { store.data().stale_site };
        match stale.and_then(|site| {
            store
                .data_mut()
                .interp_mut()
                .jit_redispatch_after(&bc, site)
        }) {
            Some((true, Ok(v))) => {
                store.data_mut().result = Some(v);
                code::OK
            }
            // 错误帧已由树走查 harness 追加到 interp 累积器——以 case-a
            // 进 pending，finish 的 eval_error 路径交 jitsh error_report。
            Some((true, Err(e))) => {
                store.data_mut().set_pending(e, true);
                code::ERROR
            }
            Some((false, _)) => code::OK, // 末条 bump：结果已暂存 host.result
            None => code::STALE,          // 非边界：维持 finish 现状路径
        }
    } else {
        rc
    };

    // arena 回收到水位线（§3 纪律）。
    store.data_mut().arena.truncate(watermark);
    let host = store.into_data();
    let run = crate::exec::finish(host, rc, file);
    (interp_cell, run)
}

/// run() 返回后的共享终局：错误二分（case a/b）与报告构建。
pub(crate) fn finish(mut host: Host, outcome_code: i32, file: &str) -> JitRun {
    let pending_exit = host.pending_exit.take();
    let mut outcome_code = outcome_code;
    let (driver_report, eval_error) = match outcome_code {
        code::ERROR => {
            let is_case_a = host.pending.as_ref().is_some_and(|p| p.from_eval);
            if is_case_a {
                let e = host.pending.take().unwrap().err;
                // D-11 分流（case a）：控制流完成（eval 体的 break/
                // continue 冒出、deferred return）顶层解码转错——帧已
                // 由嵌套 eval 的 defer 链种好，不走驱动补帧机械。
                if e.is_break() || e.is_continue() || e.is_return() {
                    match host.decode_top_flow(e) {
                        FlowDecode::Error(e) => (None, Some(e)),
                        FlowDecode::Return => {
                            outcome_code = code::RETURN;
                            (None, None)
                        }
                    }
                } else {
                    // 需要驱动补帧的形态（EvalExpr 站点帧 / EvalScript
                    // pending / unwind 有 Sub/Expr/BodyFramed）；纯 Call 的
                    // 站点帧已由嵌套 eval 追加——走 error_report 原路。
                    let needs_extras = host.last_fail.is_some_and(|f| {
                        host.fails.get(f as usize).is_some_and(|fi| {
                            !matches!(fi.kind, crate::ir::FailKind::Call)
                                || fi.bodies.iter().any(|(k, _)| {
                                    !matches!(
                                        k,
                                        crate::ir::BodyKind::Body | crate::ir::BodyKind::Next
                                    )
                                })
                        })
                    });
                    if needs_extras {
                        let r = host.build_case_a_report(host.last_fail, &e, file);
                        (Some(r), None)
                    } else {
                        (None, Some(e))
                    }
                }
            } else {
                // D-11 分流（case b）：pending 是控制流完成（deferred
                // return / break / continue——非真错误）时，顶层解码为
                // 错误（tclsh main 语义；帧归属见 decode_top_flow）。
                let is_flow_completion = host.pending.as_ref().is_some_and(|p| {
                    let e = &p.err;
                    e.is_break() || e.is_continue() || e.is_return()
                });
                if is_flow_completion {
                    let e = host.pending.take().unwrap().err;
                    match host.decode_top_flow(e) {
                        FlowDecode::Error(e) => (None, Some(e)),
                        FlowDecode::Return => {
                            outcome_code = code::RETURN;
                            (None, None)
                        }
                    }
                } else {
                    let r = host.driver_report(file);
                    (Some(r), None)
                }
            }
        }
        code::BREAK | code::CONTINUE => {
            // 单元级裸 break/continue（FlowExit）：顶层解码是错误
            // （D-11，rtcl-cli run_file 的 decode_toplevel_flow 同款）。
            let e = if outcome_code == code::BREAK {
                Error::brk()
            } else {
                Error::cont()
            };
            match host.decode_top_flow(e) {
                FlowDecode::Error(e) => (None, Some(e)),
                FlowDecode::Return => {
                    outcome_code = code::RETURN;
                    (None, None)
                }
            }
        }
        code::RETURN => {
            let e = Error::ret(host.result.clone());
            host.set_pending(e, false);
            let r = host.driver_report(file);
            (Some(r), None)
        }
        _ => (None, None),
    };
    JitRun {
        outcome: Outcome::Completed {
            code: outcome_code,
            exit_code: pending_exit,
        },
        driver_report,
        eval_error,
        result: host.result.take(),
    }
}
