//! fast-tier 驱动（wasmi）：共享 Store + funcref 表 + call_indirect
//! 直呼 + per-depth 参数切片 + (i64 val, i32 rc) 多值返回。宿主逻辑
//! 全在 fast::shared（sh_*），本文件 = 引擎胶水。

#![allow(unsafe_code)]

use crate::classic::compile_cached;
use crate::classic::PoolKey;
use crate::emit;
use crate::exec::Host;
use rtcl_core::Interp;
use rtcl_ir::ByteCode;
use std::rc::Rc;

crate::fast_engine_common!(wasmi);

thread_local! {
    static FAST_STORE: std::cell::RefCell<Option<wasmi::Store<FastHost>>> =
        const { std::cell::RefCell::new(None) };
}

thread_local! {
    static FAST_MODULES: std::cell::RefCell<
        std::collections::HashMap<PoolKey, wasmi::Module>,
    > = std::cell::RefCell::new(std::collections::HashMap::new());
    static DM_SEQ: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    /// ByteCode retirements that arrived while the fast store was borrowed
    /// (a host callback may redefine a proc).  Applied at the next
    /// top-level fast entry or at interpreter teardown.
    static PENDING_RETIRE: std::cell::RefCell<Vec<usize>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

crate::fast_store_lifecycle!(FAST_STORE, FAST_MODULES, PENDING_RETIRE);

/// 共享 memory 读 n 个 u64（SCRATCH/参数区协议）。
fn fast_read_words(c: &mut wasmi::Caller<'_, FastHost>, base: i32, n: i32) -> Vec<u64> {
    let n_words = n.max(0) as usize;
    let mut bytes = vec![0u8; n_words * 8];
    let mut words = vec![0u64; n_words];
    if let Some(wasmi::Extern::Memory(m)) = c.get_export("memory") {
        let _ = m.read(&mut *c, base as usize, &mut bytes);
        for (i, w) in words.iter_mut().enumerate() {
            let mut b = [0u8; 8];
            b.copy_from_slice(&bytes[i * 8..i * 8 + 8]);
            *w = u64::from_le_bytes(b);
        }
    }
    words
}

/// fast 版 take_fail（Host::take_fail 的 proc_ctx 臂复刻；pending 共享）。

/// fast 共享 Store 的 linker：per-instance 重建（闭包注册一次/proc，
/// 冷）；共享 memory/table/fuel/epoch/caching/cur_proc/fast_depth 的同
/// 一句柄 + 每实例独立 site_cache_base（初值 = 本 slot 的缓存段基）。
fn fast_linker<C: wasmi::AsContextMut<Data = FastHost>>(
    store: &mut C,
    site_cache_base: i32,
) -> wasmi::Linker<FastHost> {
    use wasmi::{Extern, Linker, Val};
    let (engine, memory, table, g_fuel, g_epoch, g_caching, g_cur, g_depth) = {
        let ctx = store.as_context();
        let h = ctx.data();
        (
            h.engine.clone(),
            h.mem(),
            h.tbl(),
            h.fuel_g(),
            h.epoch_g(),
            h.o_caching.clone().expect("fast store init"),
            h.o_cur.clone().expect("fast store init"),
            h.o_depth.clone().expect("fast store init"),
        )
    };
    let mut linker = <Linker<FastHost>>::new(&engine);
    let g_dirty = store
        .as_context()
        .data()
        .o_dirty
        .clone()
        .expect("fast store init");
    macro_rules! def {
        ($($name:literal => $v:expr),* $(,)?) => {
            $(linker.define("rtcl", $name, $v).unwrap();)*
        };
    }
    def!(
        "memory" => Extern::Memory(memory),
        "funs" => Extern::Table(table),
        "fuel" => Extern::Global(g_fuel),
        "epoch" => Extern::Global(g_epoch),
        "caching" => Extern::Global(g_caching),
        "cur_proc" => Extern::Global(g_cur),
        "fast_depth" => Extern::Global(g_depth),
        "dirty" => Extern::Global(g_dirty),
    );
    let g_scb = wasmi::Global::new(
        &mut *store,
        Val::I32(site_cache_base),
        wasmi::Mutability::Var,
    );
    def!("site_cache_base" => Extern::Global(g_scb));
    let fuel_g = store.as_context().data().fuel_g();
    crate::fast_linker_imports!(
        linker,
        fuel_g,
        EngineCaller,
        EngineVal,
        EngineExtern,
        fast_ensure_slot,
        true
    );
    linker
}

/// 多值 (val, rc) → 单 i64（resolve 代打的返回契约）：OK/RETURN=值；
/// 其余置共享 pending（控制流错误显式构造；错误沿用内层已置的）。

/// 在共享 Store 内确保 slot（解析目标 → emit 缓存 → fast gate → 实例化
/// → 表槽/句柄/登记）。不可 fast 化或实例化失败 → None。
fn fast_ensure_slot(
    c: &mut wasmi::Caller<'_, FastHost>,
    interp: &mut Interp,
    code: &Rc<ByteCode>,
) -> Option<usize> {
    let pool_key = (
        interp as *mut Interp as usize,
        Rc::as_ptr(code) as usize,
        code.epoch,
        code.serial,
    );
    if let Some(s) = c.data().sh.slots.get(&pool_key) {
        return Some(*s);
    }
    let module = compile_cached(code, (Rc::as_ptr(code) as usize, code.epoch, code.serial))?;
    let meta = module.fast?;
    setup_fast_slot_store(c, interp, code, &module, meta, pool_key)
}

/// 初始化共享 fast Store（二阶段：实体句柄须在 Store 存在后创建）。
fn init_fast_store(interp: &mut Interp) -> wasmi::Store<FastHost> {
    let engine =
        crate::classic::wasmi::WASMI_ENGINE.with(|e| e.get_or_init(wasmi::Engine::default).clone());
    let mut store = wasmi::Store::new(&engine, FastHost::empty(interp, engine.clone()));
    // 16 页（1MB）：site-cache 68KB + 参数切片（128B×depth——深度
    // ~5000 的余量；超出深度由 wasmi 栈限先行拦截）。
    let memory =
        wasmi::Memory::new(&mut store, wasmi::MemoryType::new(16, None)).expect("fast memory");
    let table = wasmi::Table::new(
        &mut store,
        wasmi::TableType::new(wasmi::RefType::Func, 256, None),
        wasmi::Ref::Func(wasmi::Nullable::Null),
    )
    .expect("fast table");
    let g_fuel = wasmi::Global::new(&mut store, wasmi::Val::I64(0), wasmi::Mutability::Var);
    let g_epoch = wasmi::Global::new(&mut store, wasmi::Val::I64(0), wasmi::Mutability::Var);
    let g_caching = wasmi::Global::new(&mut store, wasmi::Val::I32(1), wasmi::Mutability::Var);
    let g_cur = wasmi::Global::new(&mut store, wasmi::Val::I32(0), wasmi::Mutability::Var);
    let g_depth = wasmi::Global::new(&mut store, wasmi::Val::I32(0), wasmi::Mutability::Var);
    {
        let h = store.data_mut();
        h.memory = Some(memory);
        h.table = Some(table);
        h.o_fuel = Some(g_fuel);
        h.o_epoch = Some(g_epoch);
        h.o_caching = Some(g_caching);
        h.o_cur = Some(g_cur);
        h.o_depth = Some(g_depth);
    }
    {
        let g_dirty = wasmi::Global::new(&mut store, wasmi::Val::I32(0), wasmi::Mutability::Var);
        store.data_mut().o_dirty = Some(g_dirty);
    }
    store
}

/// Store/Caller 级实例化（execute_fast 与 fast_ensure_slot 共用）。
fn setup_fast_slot_store<C: wasmi::AsContextMut<Data = FastHost>>(
    store: &mut C,
    interp: &mut Interp,
    code: &Rc<ByteCode>,
    module: &emit::Module,
    meta: crate::emit::FastMeta,
    pool_key: PoolKey,
) -> Option<usize> {
    let slot = store.as_context().data().sh.hosts.len();
    if slot >= crate::abi::cache::MAX_FAST_SLOTS {
        return None;
    }
    let engine0 = store.as_context().data().engine.clone();
    let wmodule = FAST_MODULES.with(|m| {
        let mut m = m.borrow_mut();
        if let Some(w) = m.get(&pool_key) {
            return Some(w.clone());
        }
        match wasmi::Module::new(&engine0, &module.bytes[..]) {
            Ok(w) => {
                if m.len() >= 64 {
                    m.clear();
                }
                m.insert(pool_key, w.clone());
                if std::env::var_os("JIT_DM").is_some() {
                    let n = DM_SEQ.with(|c| {
                        let n = c.get();
                        c.set(n + 1);
                        n
                    });
                    let _ = std::fs::write(format!("/tmp/jitdbg/fm{n}.wasm"), &module.bytes[..]);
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
    let inst = linker.instantiate_and_start(&mut *store, &wmodule).ok()?;
    let f = inst
        .get_export(&mut *store, "proc_main")
        .and_then(wasmi::Extern::into_func)?;
    let tf = f.typed::<(i32, i32, i32), (i64, i32)>(&mut *store).ok()?;
    let tbl = store.as_context().data().tbl();
    tbl.set(&mut *store, slot as u64, wasmi::Ref::Func(f.into()))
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
    FAST_STORE,
    FAST_MODULES,
    init_fast_store,
    setup_fast_slot_store,
    fast_try,
    execute_fast,
    execute_fast_top_wasmi
);
