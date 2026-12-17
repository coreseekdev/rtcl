//! fast-tier 的 wasmtime 驱动（feature `jit-native`）：wasmi 侧
//! proc_exec.rs 的 FastHost/fast_linker/execute_fast 全量移植。
//!
//! 架构同源：共享 Store（FastHost）+ per-slot Host（exec::Host 引擎
//! 无关方法全复用）+ funcref 表 call_indirect 直呼 + per-depth 参数
//! 切片 + (i64 val, i32 rc) 多值返回。差异只在引擎类型（Global/Memory/
//! Table/TypedFunc/Caller）与 Trap 语义（wasmi Err = 栈耗尽 →
//! StackOverflow 映射，wasmtime 同）。
//!
//! 移植对照（wasmi → 本文件）：FastHost→FastHost / init_fast_store→
//! init_fast_store / fast_linker→fast_linker / fast_ensure_slot→
//! fast_ensure_slot / execute_fast→execute_fast_wt / fast_try→
//! fast_try_wt / fast_take_fail、fast_rc_to_i64、read_cur、refresh_epoch、
//! fast_read_words 各有 _wt 版（Caller 类型不同）。

#![allow(unsafe_code)]

use crate::exec::Host;
use rtcl_core::Interp;
use rtcl_parser::ByteCode;
use std::rc::Rc;

use wasmtime::{AsContext, Caller, Linker, Val};

type PoolKey = (usize, usize, u64, u64);

crate::fast_engine_common!(wasmtime);

thread_local! {
    /// fast 模块专用 Engine（OptLevel::Speed）：fast 单元小（~1.5-4KB），
    /// Cranelift speed 档编译毫秒级——顶层大单元的 19s 编译超时是
    /// classic 引擎 None 档的缘由，fast 侧不受约束。perf：fib/fl 再
    /// 提一档（None→Speed 典型 1.5-3×）。
    static WT_FAST_ENGINE: wasmtime::Engine = {
        let mut cfg = wasmtime::Config::new();
        cfg.cranelift_opt_level(wasmtime::OptLevel::Speed);
        wasmtime::Engine::new(&cfg).expect("wasmtime fast engine")
    };
    static WT_FAST_STORE: std::cell::RefCell<Option<wasmtime::Store<FastHost>>> =
        const { std::cell::RefCell::new(None) };
    static WT_FAST_MODULES: std::cell::RefCell<
        std::collections::HashMap<PoolKey, wasmtime::Module>,
    > = std::cell::RefCell::new(std::collections::HashMap::new());
}

thread_local! {
    static PENDING_RETIRE: std::cell::RefCell<Vec<usize>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

crate::fast_store_lifecycle!(WT_FAST_STORE, WT_FAST_MODULES, PENDING_RETIRE);

/// 共享 memory 读 n 个 u64（SCRATCH/参数区协议）。
fn fast_read_words(c: &mut Caller<'_, FastHost>, base: i32, n: i32) -> Vec<u64> {
    let n_words = n.max(0) as usize;
    let mut bytes = vec![0u8; n_words * 8];
    let mut words = vec![0u64; n_words];
    if let Some(wasmtime::Extern::Memory(m)) = c.get_export("memory") {
        if m.read(&mut *c, base.max(0) as usize, &mut bytes).is_ok() {
            for (i, w) in words.iter_mut().enumerate() {
                let mut b = [0u8; 8];
                b.copy_from_slice(&bytes[i * 8..i * 8 + 8]);
                *w = u64::from_le_bytes(b);
            }
        }
    }
    words
}

/// fast 版 take_fail（wasmi fast_take_fail 逐行复刻；pending 共享）。

/// 多值 (val, rc) → 单 i64（resolve 代打返回契约；wasmi fast_rc_to_i64
/// 同语义）。

/// fast 共享 Store 的 wasmtime linker：与 wasmi fast_linker 逐闭包对照
/// （cur_proc 路由 per-proc Host；gated 家族 unreachable；命令分派双臂
/// 均消费 cross-frame 哨兵 → dirty）。
fn fast_linker<C: wasmtime::AsContextMut<Data = FastHost>>(
    store: &mut C,
    site_cache_base: i32,
) -> Linker<FastHost> {
    let (memory, table, g_fuel, g_epoch, g_caching, g_cur, g_depth, g_dirty) = {
        let h = store.as_context().data();
        (
            h.mem(),
            h.tbl(),
            h.fuel_g(),
            h.epoch_g(),
            h.o_caching.clone().expect("fast store init"),
            h.o_cur.clone().expect("fast store init"),
            h.o_depth.clone().expect("fast store init"),
            h.o_dirty.clone().expect("fast store init"),
        )
    };
    let mut linker = <Linker<FastHost>>::new(&store.as_context().data().engine);
    macro_rules! def {
        ($($name:literal => $v:expr),* $(,)?) => {
            $(linker.define(&mut *store, "rtcl", $name, $v).unwrap();)*
        };
    }
    def!(
        "memory" => wasmtime::Extern::Memory(memory),
        "funs" => wasmtime::Extern::Table(table),
        "fuel" => wasmtime::Extern::Global(g_fuel),
        "epoch" => wasmtime::Extern::Global(g_epoch),
        "caching" => wasmtime::Extern::Global(g_caching),
        "cur_proc" => wasmtime::Extern::Global(g_cur),
        "fast_depth" => wasmtime::Extern::Global(g_depth),
        "dirty" => wasmtime::Extern::Global(g_dirty),
    );
    let g_scb = wasmtime::Global::new(
        &mut *store,
        wasmtime::GlobalType::new(wasmtime::ValType::I32, wasmtime::Mutability::Var),
        Val::I32(site_cache_base),
    )
    .expect("scb global");
    def!("site_cache_base" => wasmtime::Extern::Global(g_scb));
    let fuel_g = store.as_context().data().fuel_g();
    crate::fast_linker_imports!(
        linker,
        fuel_g,
        EngineCaller,
        EngineVal,
        EngineExtern,
        fast_ensure_slot,
        false
    );
    linker
}

/// 在共享 Store 内确保 slot（解析目标 → emit 缓存 → fast gate → 实例化
/// → 表槽/句柄/登记）。不可 fast 化或实例化失败 → None。
fn fast_ensure_slot(
    c: &mut Caller<'_, FastHost>,
    interp: &mut Interp,
    code: &Rc<ByteCode>,
) -> Option<usize> {
    let pool_key = (
        interp as *mut Interp as usize,
        Rc::as_ptr(code) as usize,
        code.epoch,
        code.serial,
    );
    if let Some(s) = c.data().sh.slot_of(pool_key) {
        return Some(s);
    }
    let module =
        crate::classic::compile_cached(code, (Rc::as_ptr(code) as usize, code.epoch, code.serial))?;
    let meta = module.fast?;
    setup_fast_slot_store(c, interp, code, &module, meta, pool_key)
}

/// 初始化共享 fast Store（二阶段：句柄在 Store 存在后创建；16 页内存，
/// global 七件套）。
fn init_fast_store(interp: &mut Interp) -> wasmtime::Store<FastHost> {
    let engine = WT_FAST_ENGINE.with(|e| e.clone());
    let mut store = wasmtime::Store::new(&engine, FastHost::empty(interp, engine.clone()));
    // 16 页（1MB）：site-cache 68KB + 参数切片（128B×depth）。
    let memory = wasmtime::Memory::new(&mut store, wasmtime::MemoryType::new(16, None))
        .expect("fast memory");
    let table = wasmtime::Table::new(
        &mut store,
        wasmtime::TableType::new(wasmtime::RefType::FUNCREF, 256, None),
        wasmtime::Ref::Func(None),
    )
    .expect("fast table");
    let mk_g = |store: &mut wasmtime::Store<FastHost>, ty: wasmtime::ValType, v: Val| {
        wasmtime::Global::new(
            store,
            wasmtime::GlobalType::new(ty, wasmtime::Mutability::Var),
            v,
        )
        .expect("fast global")
    };
    let g_fuel = mk_g(&mut store, wasmtime::ValType::I64, Val::I64(0));
    let g_epoch = mk_g(&mut store, wasmtime::ValType::I64, Val::I64(0));
    let g_caching = mk_g(&mut store, wasmtime::ValType::I32, Val::I32(1));
    let g_cur = mk_g(&mut store, wasmtime::ValType::I32, Val::I32(0));
    let g_depth = mk_g(&mut store, wasmtime::ValType::I32, Val::I32(0));
    let g_dirty = mk_g(&mut store, wasmtime::ValType::I32, Val::I32(0));
    {
        let h = store.data_mut();
        h.memory = Some(memory);
        h.table = Some(table);
        h.o_fuel = Some(g_fuel);
        h.o_epoch = Some(g_epoch);
        h.o_caching = Some(g_caching);
        h.o_cur = Some(g_cur);
        h.o_depth = Some(g_depth);
        h.o_dirty = Some(g_dirty);
    }
    store
}

/// Store/Caller 级实例化（execute_fast_wt 与 fast_ensure_slot 共用）。
fn setup_fast_slot_store<C: wasmtime::AsContextMut<Data = FastHost>>(
    store: &mut C,
    interp: &mut Interp,
    code: &Rc<ByteCode>,
    module: &crate::emit::Module,
    meta: crate::emit::FastMeta,
    pool_key: PoolKey,
) -> Option<usize> {
    let slot = store.as_context().data().sh.hosts.len();
    if slot >= crate::abi::cache::MAX_FAST_SLOTS {
        return None;
    }
    let engine0 = store.as_context().data().engine.clone();
    let wmodule = WT_FAST_MODULES.with(|m| {
        let mut m = m.borrow_mut();
        if let Some(w) = m.get(&pool_key) {
            return Some(w.clone());
        }
        match wasmtime::Module::new(&engine0, &module.bytes[..]) {
            Ok(w) => {
                if m.len() >= 64 {
                    m.clear();
                }
                m.insert(pool_key, w.clone());
                if std::env::var_os("JIT_DM").is_some() {
                    let _ = std::fs::write("/tmp/jitdbg/fm.wt.wasm", &module.bytes[..]);
                }
                Some(w)
            }
            Err(_) => None,
        }
    })?;
    let scb = crate::abi::cache::SITE_CACHE_BASE + (slot as u32) * crate::abi::cache::SITE_STRIDE;
    let linker = fast_linker(store, scb as i32);
    let host = Host::new(
        interp as *mut Interp,
        crate::exec::arena_of(code),
        code,
        module,
    );
    let inst = linker.instantiate(&mut *store, &wmodule).ok()?;
    let tf = inst
        .get_typed_func::<(i32, i32, i32), (i64, i32)>(&mut *store, "proc_main")
        .ok()?;
    let tbl = store.as_context().data().tbl();
    tbl.set(
        &mut *store,
        slot as u64,
        wasmtime::Ref::Func(Some(*tf.func())),
    )
    .ok()?;
    {
        let mem = store.as_context().data().mem();
        let fill = vec![0xFFu8; crate::abi::cache::SITE_STRIDE as usize];
        let _ = mem.write(&mut *store, scb as usize, &fill);
    }
    let np = meta.nparams as u32;
    let mut ctx = store.as_context_mut();
    let h = ctx.data_mut();
    h.sh.hosts.push(host);
    h.sh.scb_of.push(scb as i32);
    h.sh.codes.push(Rc::clone(code));
    h.sh.nparams_of.push(np);
    h.runs.push(tf);
    h.sh.slot_insert(pool_key, slot);
    Some(slot)
}

crate::fast_engine_driver!(
    WT_FAST_STORE,
    WT_FAST_MODULES,
    init_fast_store,
    setup_fast_slot_store,
    fast_try_wt,
    execute_fast_wt,
    execute_fast_top_wt
);
