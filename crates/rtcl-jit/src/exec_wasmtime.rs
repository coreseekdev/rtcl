//! wasmtime 引擎路径（feature `jit-native`，设计文档 §3「jit-native
//! 同一 ABI，host 侧用 Caller 实现」）。宿主逻辑共享 `exec::Host`
//! 的引擎无关方法；此处只做 import 注册与实例化。
//!
//! `register_wasmtime_abi` 是顶层脚本路径与 proc 池路径（proc_exec.rs）
//! 共用的注册体：全套 `rtcl::*` 宿主路由 + fuel/epoch/caching 三个
//! 可变 global，返回 global 句柄供池命中重置。

use crate::abi::code;
use crate::emit;
use crate::exec::{Host, JitRun};
use rtcl_core::Interp;
use rtcl_parser::ByteCode;

use wasmtime::{Linker, Module, Store, TypedFunc};

thread_local! {
    /// wasmtime Engine 单例（顶层与 proc 池路径共用；Engine 构造贵）。
    /// opt_level none：编译时间优先——顶层大单元（gen_set 445 行）在
    /// 默认 speed 档一次 Cranelift 编译 ~19s，撞 judge 的 15s 超时；
    /// none 档编译快数倍，运行档位损失由性能 bench 单独量（差分门禁
    /// 只看值正确性）。
    static WT_ENGINE: wasmtime::Engine = {
        let mut cfg = wasmtime::Config::new();
        cfg.cranelift_opt_level(wasmtime::OptLevel::None);
        wasmtime::Engine::new(&cfg).expect("wasmtime engine")
    };
}

/// 共享 Engine 句柄（proc 池路径的 Store/Module 同源）。
pub(crate) fn wt_engine() -> wasmtime::Engine {
    WT_ENGINE.with(|e| e.clone())
}

pub fn execute(
    interp: Interp,
    bc: &ByteCode,
    module: &emit::Module,
    file: &str,
) -> (Interp, JitRun) {
    // arena 预驻留与 wasmi 顶层路径同源（arena_of：UNSET/哨兵/EMPTY
    // + 常量池 + **locals 名区**——slot→name 重写的伪常量索引越过
    // 常量池后指向 locals 名；漏掉会让全部变量读写错位，lappend/
    // upvar/uplevel 全挂——proc_scope/list_basic 差分实证）。
    let epoch0 = interp.tier1_epoch() as i64;
    let mut interp_cell = interp;
    let host = Host::new(
        &mut interp_cell as *mut rtcl_core::Interp,
        crate::exec::arena_of(bc),
        bc,
        module,
    );
    let watermark = host.arena_len();

    let engine = wt_engine();
    let wmodule = Module::new(&engine, &module.bytes[..]).expect("wasmtime: module");
    let mut store = Store::new(&engine, host);

    // 全套 ABI（与 proc 池路径同一注册体；global 句柄一次性路径不用）。
    let (instance, _globals) = register_wasmtime_abi(&mut store, epoch0, &wmodule);
    let run: TypedFunc<(), i32> = instance
        .get_typed_func(&mut store, "run")
        .expect("run export");
    rtcl_vm::interp::set_jit_call_in_flight(true);
    let rc = run.call(&mut store, ()).expect("wasmtime: run");
    // run 结束缓存回写（wasmi 侧 exec::execute 同款——跨单元读帧的
    // 正确性缺口：caching=1 期间 StoreVar 只写 wasm 缓存，缓存随
    // Store 丢弃，interp 帧从未回写）。
    {
        let nvars = module.l2.vars.len().min(crate::abi::cache::MAX_VARS);
        if nvars > 0 {
            let mem = instance
                .get_export(&mut store, "memory")
                .and_then(|e| e.into_memory());
            if let Some(m) = mem {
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
    // ④ 中途 bump 重分派（与 exec.rs wasmi 顶层同款）。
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
            Some((true, Err(e))) => {
                store.data_mut().set_pending(e, true);
                code::ERROR
            }
            Some((false, _)) => code::OK,
            None => code::STALE,
        }
    } else {
        rc
    };
    store.data_mut().arena_truncate(watermark);

    let host = store.into_data();
    let run = crate::exec::finish(host, rc, file);
    (interp_cell, run)
}

/// wasmtime 的 ABI 注册（顶层与 proc 池路径共用）：三个可变 global +
/// 全套宿主路由（call_argv 直连、fail、foreach 四件套、eval 路由等）。
/// 返回 (Instance, (fuel, epoch, caching) 句柄)——global 句柄供池命中
/// 重置（define 进 linker 后克隆仍有效）。
pub(crate) fn register_wasmtime_abi(
    store: &mut wasmtime::Store<Host>,
    epoch0: i64,
    wmodule: &wasmtime::Module,
) -> (
    wasmtime::Instance,
    (wasmtime::Global, wasmtime::Global, wasmtime::Global),
) {
    use wasmtime::{Caller, Val};
    let mut linker = <Linker<Host>>::new(store.engine());
    macro_rules! def {
        ($($name:literal => $v:expr),* $(,)?) => {
            $(linker.define(&mut *store, "rtcl", $name, $v).unwrap();)*
        };
    }
    let mut_g = |ty: wasmtime::ValType| wasmtime::GlobalType::new(ty, wasmtime::Mutability::Var);
    let g_fuel = wasmtime::Global::new(&mut *store, mut_g(wasmtime::ValType::I64), Val::I64(0))
        .expect("fuel global");
    let g_epoch =
        wasmtime::Global::new(&mut *store, mut_g(wasmtime::ValType::I64), Val::I64(epoch0))
            .expect("epoch global");
    let g_caching = wasmtime::Global::new(&mut *store, mut_g(wasmtime::ValType::I32), Val::I32(1))
        .expect("caching global");
    def!(
        "fuel" => g_fuel,
        "epoch" => g_epoch,
        "caching" => g_caching,
    );
    let mem = wasmtime::Memory::new(&mut *store, wasmtime::MemoryType::new(1, None))
        .expect("stub memory");
    let tbl = wasmtime::Table::new(
        &mut *store,
        wasmtime::TableType::new(wasmtime::RefType::FUNCREF, 256, None),
        wasmtime::Ref::Func(None),
    )
    .expect("stub table");
    let mk_g = |store: &mut wasmtime::Store<Host>| {
        wasmtime::Global::new(
            store,
            wasmtime::GlobalType::new(wasmtime::ValType::I32, wasmtime::Mutability::Var),
            Val::I32(0),
        )
        .expect("stub global")
    };
    let g_cur = mk_g(&mut *store);
    let g_scb = mk_g(&mut *store);
    let g_fd = mk_g(&mut *store);
    let g_dty = mk_g(&mut *store);
    def!(
        "memory" => wasmtime::Extern::Memory(mem),
        "funs" => wasmtime::Extern::Table(tbl),
        "cur_proc" => g_cur,
        "site_cache_base" => g_scb,
        "fast_depth" => g_fd,
        "dirty" => g_dty,
    );
    linker
        .func_wrap("rtcl", "resolve_proc", |_s: i32, _a: i32, _b: i32| -> i64 {
            unreachable!("resolve_proc stub (wasmtime store)")
        })
        .unwrap();
    linker
        .func_wrap("rtcl", "proc_exit_frame", |_slot: i32| {})
        .unwrap();

    crate::classic_host_imports!(linker, g_caching, g_fuel, Caller, Val, read_words_wt);

    let instance = linker
        .instantiate(&mut *store, wmodule)
        .expect("wasmtime: instantiate");
    // ABI 版本比对（docs/ABI-OPT-NOTES.md §3a）：本注册体为顶层与
    // proc 池路径共用，两处实例化都在此拦截。in-process 发射恒匹配；
    // 真实靶 = 跨构建/跨引擎产物消费方。fast 驱动不做检查（同理）。
    {
        let ver: TypedFunc<(), i32> = instance
            .get_typed_func(&mut *store, "rtcl_abi_version")
            .expect("wasmtime: no rtcl_abi_version export (pre-versioning artifact)");
        let v = ver
            .call(&mut *store, ())
            .expect("wasmtime: rtcl_abi_version call");
        if let Err(msg) = crate::abi::abi_version_compatible(v) {
            panic!("jit: {msg}");
        }
    }
    (instance, (g_fuel, g_epoch, g_caching))
}

/// 从 wasmtime 实例 memory 读 n 个 u64（SCRATCH 协议；wasmi 版同款）。
pub(crate) fn read_words_wt(c: &mut wasmtime::Caller<'_, Host>, base: i32, n: i32) -> Vec<u64> {
    let n_words = n.max(0) as usize;
    let mut bytes = vec![0u8; n_words * 8];
    let mut words = vec![0u64; n_words];
    if let Some(wasmtime::Extern::Memory(m)) = c.get_export("memory") {
        let _ = m.read(&mut *c, base as usize, &mut bytes);
        for (i, w) in words.iter_mut().enumerate() {
            let mut b = [0u8; 8];
            b.copy_from_slice(&bytes[i * 8..i * 8 + 8]);
            *w = u64::from_le_bytes(b);
        }
    }
    words
}
