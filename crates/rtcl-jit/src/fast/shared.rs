//! fast-tier 引擎无关共享层（Lane A 合并——docs/JIT-ENGINE-MERGE.md P3-lite）。
//!
//! wasmi（proc_exec.rs）与 wasmtime（exec_fast_wt.rs）的 fast 驱动是
//! 逐函数镜像——所有宿主闭包的**逻辑体**（路由 per-proc Host + 哨兵/
//! pending 协议 + 分派 + 跨帧传播）完全一致，只有引擎胶水（Caller/
//! Global/Memory 形态）不同。本模块把逻辑体收成单一真值：
//!
//! - `FastShared`：Store 数据的引擎无关字段（两引擎结构体嵌入 `sh`）；
//! - `sh_*`：闭包逻辑体（两引擎闭包瘦身为「引擎胶水 + sh_ 调用」）。
//!
//! 纪律：任何 fast 宿主语义修改（本会话 p05/dirty/sync 系列的教训——
//! 镜像时代每个 bug 都被迫双处修复）只改这里；引擎文件只许动胶水。

#![allow(unsafe_code)]

use crate::abi;
use crate::exec::{Host, Pending};
use rtcl_core::{Error, Interp, Value};
use rtcl_parser::ByteCode;
use std::rc::Rc;

/// fast 共享 Store 数据的引擎无关字段（引擎句柄留在各引擎结构体）。
pub(crate) struct FastShared {
    pub interp: *mut Interp,
    /// per-proc 表（arena/fails/lines/consts——Host 全方法复用）。
    pub hosts: Vec<Host>,
    /// slot → proc 体（名反查/jit_redispatch_after 用）。
    pub codes: Vec<Rc<ByteCode>>,
    pub slots: std::collections::HashMap<crate::classic::PoolKey, usize>,
    /// slot → nparams（fast_try 槽命中快臂免编译查找时取 FastMeta 的
    /// 装箱参数数；实例化时登记——与 codes 平行）。
    pub nparams_of: Vec<u32>,
    /// 一命中直查缓存（fib/oo 方法面 = 单 proc 反复调用，1 项即命中
    /// 率 ~100%）：免 slots HashMap 的 4 元组哈希探测/调用。
    pub last: Option<((usize, usize, u64, u64), usize)>,
    // 共享运行态
    pub pending: Option<Pending>,
    pub pending_exit: Option<i32>,
    pub stale_site: Option<u32>,
    pub epoch_at_entry: u64,
    pub last_fail: Option<u32>,
    /// slot → 本实例 site_cache_base 值（import 非 export，Caller 拿
    /// 不到——实例化时登记）。
    pub scb_of: Vec<i32>,
}

impl FastShared {
    pub fn new(interp: *mut Interp) -> Self {
        Self {
            interp,
            hosts: Vec::new(),
            codes: Vec::new(),
            slots: std::collections::HashMap::new(),
            nparams_of: Vec::new(),
            last: None,
            pending: None,
            pending_exit: None,
            stale_site: None,
            epoch_at_entry: 0,
            last_fail: None,
            scb_of: Vec::new(),
        }
    }

    /// 槽直查（1 项缓存优先，未命中落 HashMap）。
    pub(crate) fn slot_of(&self, key: (usize, usize, u64, u64)) -> Option<usize> {
        if let Some((k, slot)) = &self.last {
            if *k == key {
                return Some(*slot);
            }
        }
        self.slots.get(&key).copied()
    }

    /// 登记槽（slots 表 + 1 项缓存同步更新）。
    pub(crate) fn slot_insert(&mut self, key: (usize, usize, u64, u64), slot: usize) {
        self.slots.insert(key, slot);
        self.last = Some((key, slot));
    }

    /// JIT_FT 诊断开关（fast tier 逐 op 跟踪打印）。曾以
    /// `std::env::var_os` 直查——热路径每次宿主变量操作一次 getenv
    /// （oo_bench2 画像 2.25% cycles）；环境进程内不变 → 一次读缓存。
    pub(crate) fn ft_trace_on() -> bool {
        static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *V.get_or_init(|| crate::env_enabled("JIT_FT"))
    }

    /// JIT_VM_TRACE 诊断开关（take_fail 跟踪）——同上一次读缓存。
    pub(crate) fn vm_trace_on() -> bool {
        static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *V.get_or_init(|| crate::env_enabled("JIT_VM_TRACE"))
    }

    fn promote_pending(&mut self, cur: usize, msg: &str) {
        let e = self.hosts[cur]
            .pending
            .take()
            .map(|p| p.err)
            .unwrap_or_else(|| Error::Msg(msg.into()));
        self.fail_pending(e);
    }

    /// 记录失败（from_eval=false）。
    pub(crate) fn fail_pending(&mut self, e: Error) {
        self.pending = Some(Pending {
            err: e,
            from_eval: false,
        });
    }

    fn irp(&self) -> &mut Interp {
        unsafe { &mut *self.interp }
    }
}

// ── 宿主闭包逻辑体（两引擎共用；cur 路由到 per-proc Host）────────

pub(crate) fn sh_binary_op(s: &mut FastShared, cur: usize, op: i32, a: i64, b: i64) -> i64 {
    let r = s.hosts[cur].binary_op_raw(op, a, b);
    if r == abi::ERR_SENTINEL {
        s.promote_pending(cur, "fast binary_op failed");
    }
    r
}

pub(crate) fn sh_get_var(s: &mut FastShared, cur: usize, name_h: i32) -> i64 {
    let name = s.hosts[cur].const_name(name_h);
    let r = s.irp().jit_read_var_ref(&name);
    if FastShared::ft_trace_on() {
        eprintln!(
            "[ft] get_var cur={cur} name={name:?} -> {:?}",
            r.as_ref()
                .map(|v| v.as_str().to_string())
                .map_err(|e| e.message_text().to_string())
        );
    }
    match r {
        Ok(v) => s.hosts[cur].tag_value(&v),
        Err(e) => {
            s.fail_pending(e);
            abi::ERR_SENTINEL
        }
    }
}

pub(crate) fn sh_set_var(s: &mut FastShared, cur: usize, name_h: i32, v: i64) -> i32 {
    let (name, val) = {
        let h = &mut s.hosts[cur];
        (h.const_name(name_h), h.value_of(v))
    };
    match s.irp().set_var(&name, val) {
        Ok(_) => 0,
        Err(e) => {
            s.fail_pending(e);
            1
        }
    }
}

pub(crate) fn sh_fail(s: &mut FastShared, cur: usize, fail_id: i32) -> i32 {
    let fid = fail_id.max(0) as u32;
    s.last_fail = Some(fid);
    let r = sh_take_fail(s, cur, fid);
    if FastShared::ft_trace_on() {
        eprintln!("[ft] fail cur={cur} fid={fid} -> {r}");
    }
    r
}

pub(crate) fn sh_bool_test(s: &mut FastShared, cur: usize, v: i64) -> i64 {
    let r = s.hosts[cur].bool_test_raw(v);
    if r == abi::ERR_SENTINEL {
        s.promote_pending(cur, "fast bool_test failed");
    }
    r
}

pub(crate) fn sh_incr_var(s: &mut FastShared, cur: usize, name_h: i32, n: i64) -> i64 {
    let r = s.hosts[cur].incr_var_raw(name_h, n);
    if FastShared::ft_trace_on() {
        eprintln!("[ft] incr_var cur={cur} n={n} -> {r}");
    }
    if r == abi::ERR_SENTINEL {
        s.promote_pending(cur, "fast incr failed");
    }
    r
}

pub(crate) fn sh_sync_var(s: &mut FastShared, cur: usize, name_h: i32) -> i64 {
    let name = s.hosts[cur].const_name(name_h);
    let r = match s.irp().get_var(&name).cloned() {
        Ok(v) => s.hosts[cur].tag_value(&v),
        Err(_) => 0,
    };
    if FastShared::ft_trace_on() {
        let pv = if r == 0 {
            "<none>".into()
        } else {
            s.hosts[cur].value_of(r).as_str().to_string()
        };
        eprintln!("[ft] sync {name} = {pv}");
    }
    r
}

/// call_argv / resolve_proc 分派臂共用（direct 仅保留调用点标记；
/// 2026-12-10 起统一 dispatch_values → call_proc）
/// 或 dispatch_values 直连分派 → 跨帧哨兵消费 → epoch 门 → tag/哨兵。
/// 返回 (tagged|ERR_SENTINEL, cross_frame)——dirty 置位是引擎胶水。
pub(crate) fn sh_call_dispatch(
    s: &mut FastShared,
    cur: usize,
    args: Vec<Value>,
    site: i32,
    epoch0: u64,
) -> (i64, bool) {
    let r = s.irp().dispatch_values(&args);
    // 无条件 dirty：非 proc 命令的宿主分派可能改任意帧变量
    //（lappend/eval 型 catch…）；proc 直呼的 Some 臂不经此处。
    // 仅靠跨帧哨兵会漏（judge catch_error 实证）。跨帧哨兵仍在
    // dispatch 后取走（upvar/global 语义独立于命令类）。
    let cross = rtcl_vm::interp::jit_take_cross_frame();
    let _ = cross;
    match r {
        Ok(v) => {
            if s.irp().tier1_epoch() != epoch0 {
                s.stale_site = Some(site.max(0) as u32);
                s.fail_pending(Error::Msg(crate::exec::STALE_MARK.to_string()));
                return (abi::ERR_SENTINEL, true);
            }
            let tagged = s.hosts[cur].tag_value(&v);
            (tagged, true)
        }
        Err(e) => {
            s.fail_pending(e);
            (abi::ERR_SENTINEL, true)
        }
    }
}

pub(crate) fn sh_proc_exit_frame(s: &mut FastShared, _cur: usize, slot: i32) {
    let slot = slot.max(0) as usize;
    let code = s.codes.get(slot).cloned();
    if let Some(code) = code {
        let ip = s.irp();
        if let Some(name) = ip.jit_proc_name_of(&code) {
            let tag = format!("procedure \"{}\"", name);
            ip.jit_err_exit_frame(&tag);
        }
    }
}

/// fast 版 take_fail（Host::take_fail 的 proc_ctx 臂复刻；pending 共享）。
pub(crate) fn sh_take_fail(s: &mut FastShared, cur: usize, fail_id: u32) -> i32 {
    if FastShared::vm_trace_on() {
        eprintln!("[fast] take_fail cur={cur} fid={fail_id}");
    }
    let Some(p) = s.pending.take() else { return 0 };
    let e = p.err;
    if e.message_text() == crate::exec::STALE_MARK {
        return 6;
    }
    let kind = crate::exec::classify_control(&e);
    if kind != 0 {
        // kind 5：Next 区域 continue 逃逸（fail 表 esc 已在快照期解析
        // ——经典 take_fail 同口径；缺此转换时 eval 型 continue 落
        // kind 2 → 单元 CONTINUE → proc 边界转错，gen_for 实证）。
        if kind == 2
            && s.hosts[cur]
                .fails
                .get(fail_id as usize)
                .is_some_and(|f| f.esc.is_some())
        {
            return 5;
        }
        return kind;
    }
    let Some(fi) = s.hosts[cur].fails.get(fail_id as usize).cloned() else {
        s.fail_pending(e);
        return 0;
    };
    let frameless = fi.bodies.last().is_some_and(|(_, st)| *st == fi.site);
    let (head, frames) = {
        let h = &s.hosts[cur];
        let head = (fi.site != u32::MAX && !frameless)
            .then(|| (h.site_text_of(fi.site), h.lines_of(fi.site)));
        (head, h.frames_of(&fi.bodies))
    };
    crate::host::emit_proc_fail(s.irp(), &e, &fi, head, false, &frames);
    s.fail_pending(e);
    0
}

/// 多值 (val, rc) → 单 i64（resolve 代打的返回契约）：OK/RETURN=值；
/// 其余置共享 pending（控制流错误显式构造；错误沿用内层已置的）。
pub(crate) fn sh_rc_to_i64(s: &mut FastShared, val: i64, rc: i32) -> i64 {
    match rc {
        0 | 2 => val,
        3 | 4 => {
            let e = if rc == 3 { Error::brk() } else { Error::cont() };
            s.fail_pending(e);
            abi::ERR_SENTINEL
        }
        5 => {
            s.fail_pending(Error::Msg(crate::exec::STALE_MARK.to_string()));
            abi::ERR_SENTINEL
        }
        6 => abi::ERR_SENTINEL, // EXIT：pending_exit 已置
        _ => abi::ERR_SENTINEL, // ERROR：内层 fail 已置 pending+帧
    }
}

fn promote_raw(s: &mut FastShared, cur: usize, r: i64, msg: &str) -> i64 {
    if r == abi::ERR_SENTINEL {
        s.promote_pending(cur, msg);
    }
    r
}

pub(crate) fn sh_foreach_start(s: &mut FastShared, cur: usize, info: i32, words: &[u64]) -> i64 {
    let r = s.hosts[cur].foreach_start_raw(info, words);
    promote_raw(s, cur, r, "fast foreach_start failed")
}

pub(crate) fn sh_foreach_bind(
    s: &mut FastShared,
    cur: usize,
    info: i32,
    idx: i32,
    trace: bool,
) -> i64 {
    if trace && FastShared::ft_trace_on() {
        eprintln!("[ft] foreach_bind info={info} idx={idx}");
    }
    let r = s.hosts[cur].foreach_bind_raw(info, idx);
    promote_raw(s, cur, r, "fast foreach_bind failed")
}

pub(crate) fn sh_foreach_end(s: &mut FastShared, cur: usize) -> i64 {
    let r = s.hosts[cur].foreach_end_raw();
    promote_raw(s, cur, r, "fast foreach_end failed")
}

pub(crate) fn sh_call_words(
    s: &mut FastShared,
    cur: usize,
    words: &[u64],
    site: i32,
    epoch0: u64,
) -> (i64, bool) {
    let args: Vec<Value> = {
        let h = &s.hosts[cur];
        words.iter().map(|&w| h.value_of(w as i64)).collect()
    };
    sh_call_dispatch(s, cur, args, site, epoch0)
}

/// fast 路由闭包骨架：读 cur → routed body。
#[macro_export]
macro_rules! fast_route {
    ($linker:expr, $caller:ident, $name:literal, $ret:ty, ($($arg:ident : $ty:ty),*), ($c:ident, $cur:ident), $body:expr) => {
        $linker
            .func_wrap(
                "rtcl",
                $name,
                |mut $c: $caller<'_>, $($arg: $ty),*| -> $ret {
                    let $cur = read_cur(&mut $c);
                    $body
                },
            )
            .unwrap();
    };
}

/// per-proc Host 方法直转（unbox/box）。
#[macro_export]
macro_rules! fast_host {
    ($linker:expr, $caller:ident, $name:literal, $ret:ty, $method:ident, ($($arg:ident : $ty:ty),*)) => {
        $crate::fast_route!(
            $linker,
            $caller,
            $name,
            $ret,
            ($($arg : $ty),*),
            (c, cur),
            c.data_mut().sh.hosts[cur].$method($($arg),*)
        );
    };
}

/// 共享 sh_* 宿主逻辑直转（可选 refresh_epoch）。
#[macro_export]
macro_rules! fast_shared {
    ($linker:expr, $caller:ident, $name:literal, $ret:ty, $func:ident, ($($arg:ident : $ty:ty),*)) => {
        $crate::fast_route!(
            $linker,
            $caller,
            $name,
            $ret,
            ($($arg : $ty),*),
            (c, cur),
            $crate::fast::shared::$func(&mut c.data_mut().sh, cur, $($arg),*)
        );
    };
}

#[macro_export]
macro_rules! fast_shared_refresh {
    ($linker:expr, $caller:ident, $name:literal, $ret:ty, $func:ident, ($($arg:ident : $ty:ty),*)) => {
        $linker
            .func_wrap(
                "rtcl",
                $name,
                |mut c: $caller<'_>, $($arg: $ty),*| -> $ret {
                    let cur = read_cur(&mut c);
                    refresh_epoch(&mut c);
                    $crate::fast::shared::$func(&mut c.data_mut().sh, cur, $($arg),*)
                },
            )
            .unwrap();
    };
}

/// 未接线/gated 导出的 unreachable stub。
#[macro_export]
macro_rules! fast_stub {
    ($linker:expr, $caller:ident, $name:literal, $ret:ty, ($($arg:ident : $ty:ty),*), $msg:literal) => {
        $linker
            .func_wrap(
                "rtcl",
                $name,
                |_c: $caller<'_>, $($arg: $ty),*| -> $ret { unreachable!($msg) },
            )
            .unwrap();
    };
}

/// void 无操作 stub。
#[macro_export]
macro_rules! fast_noop {
    ($linker:expr, $caller:ident, $name:literal, ($($arg:ident : $ty:ty),*)) => {
        $linker
            .func_wrap("rtcl", $name, |_c: $caller<'_>, $($arg: $ty),*| {})
            .unwrap();
    };
}

/// Shared fast engine boilerplate: host struct/handles, cur/epoch routing,
/// and slot lookup (engine-specific Store init/instantiation remain in
/// each engine module).
#[macro_export]
macro_rules! fast_engine_common {
    ($eng:ident) => {
        pub(crate) struct FastHost {
            pub sh: crate::fast::shared::FastShared,
            pub runs: Vec<$eng::TypedFunc<(i32, i32, i32), (i64, i32)>>,
            pub engine: $eng::Engine,
            pub memory: Option<$eng::Memory>,
            pub table: Option<$eng::Table>,
            pub o_fuel: Option<$eng::Global>,
            pub o_epoch: Option<$eng::Global>,
            pub o_caching: Option<$eng::Global>,
            pub o_cur: Option<$eng::Global>,
            pub o_depth: Option<$eng::Global>,
            pub o_dirty: Option<$eng::Global>,
        }

        impl FastHost {
            fn empty(interp: *mut rtcl_core::Interp, engine: $eng::Engine) -> Self {
                Self {
                    sh: crate::fast::shared::FastShared::new(interp),
                    runs: Vec::new(),
                    engine,
                    memory: None,
                    table: None,
                    o_fuel: None,
                    o_epoch: None,
                    o_caching: None,
                    o_cur: None,
                    o_depth: None,
                    o_dirty: None,
                }
            }

            #[inline]
            fn mem(&self) -> $eng::Memory {
                self.memory.clone().expect("fast store init")
            }
            #[inline]
            fn tbl(&self) -> $eng::Table {
                self.table.clone().expect("fast store init")
            }
            #[inline]
            fn fuel_g(&self) -> $eng::Global {
                self.o_fuel.clone().expect("fast store init")
            }
            #[inline]
            fn epoch_g(&self) -> $eng::Global {
                self.o_epoch.clone().expect("fast store init")
            }
        }

        type EngineCaller<'a> = $eng::Caller<'a, FastHost>;
        type EngineVal = $eng::Val;
        type EngineExtern = $eng::Extern;

        fn fast_read_words(c: &mut EngineCaller<'_>, base: i32, n: i32) -> Vec<u64> {
            let n_words = n.max(0) as usize;
            let mut bytes = vec![0u8; n_words * 8];
            let mut words = vec![0u64; n_words];
            if let Some($eng::Extern::Memory(m)) = c.get_export("memory") {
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

        fn fast_ensure_slot(
            c: &mut EngineCaller<'_>,
            interp: &mut rtcl_core::Interp,
            code: &std::rc::Rc<rtcl_ir::ByteCode>,
        ) -> Option<usize> {
            let key = crate::classic::pool_key(interp, code);
            if let Some(s) = c.data().sh.slot_of(key) {
                return Some(s);
            }
            let module = crate::classic::compile_cached(code, crate::classic::code_key(code))?;
            let meta = module.fast?;
            setup_fast_slot_store(c, interp, code, &module, meta, key)
        }

        fn set_dirty(c: &mut EngineCaller<'_>) {
            if let Some(g) = c.data().o_dirty.clone() {
                let _ = g.set(&mut *c, EngineVal::I32(1));
            }
        }

        fn read_cur(c: &mut $eng::Caller<'_, FastHost>) -> usize {
            if let Some($eng::Extern::Global(g)) = c.get_export("cur_proc") {
                if let $eng::Val::I32(v) = g.get(&mut *c) {
                    return v.max(0) as usize;
                }
            }
            0
        }

        fn refresh_epoch(c: &mut $eng::Caller<'_, FastHost>) {
            let now = unsafe { (*c.data().sh.interp).tier1_epoch() } as i64;
            let g = c.data().epoch_g();
            if let $eng::Val::I64(cur) = g.get(&mut *c) {
                if cur != now {
                    let _ = g.set(&mut *c, $eng::Val::I64(now));
                }
            }
        }
    };
}

/// 两引擎共用的 fast linker 宿主路由注册体（wasmi / wasmtime 闭包体逐字
/// 同构；引擎胶水由模块内 `read_cur` / `refresh_epoch` / `fast_read_words`
/// / `set_dirty` / `fast_ensure_slot` 与类型别名 `EngineCaller` / `EngineVal`
/// / `EngineExtern` 提供）。
#[macro_export]
macro_rules! fast_linker_imports {
    ($linker:expr, $fuel_g:expr, $caller:ident, $val:ident, $ext:ident, $ensure:ident, $bind_trace:literal) => {
        $crate::fast_host!($linker, $caller, "unbox_int", (i32, i64), unbox_int_raw, (h: i32));
        $crate::fast_host!($linker, $caller, "unbox_float", (i32, f64), unbox_float_raw, (h: i32));
        $crate::fast_host!($linker, $caller, "box", i32, box_raw, (v: i64));
        $crate::fast_host!($linker, $caller, "box_float", i32, box_float_raw, (f: f64));
        $crate::fast_shared_refresh!($linker, $caller, "binary_op", i64, sh_binary_op, (op: i32, a: i64, b: i64));
        $crate::fast_shared!($linker, $caller, "get_var", i64, sh_get_var, (name_h: i32));
        $crate::fast_shared!($linker, $caller, "set_var", i32, sh_set_var, (name_h: i32, v: i64));
        $crate::fast_stub!($linker, $caller, "call", i64, (_a: i32, _b: i32, _d: i32), "call import in fast store");
        $crate::fast_noop!($linker, $caller, "set_result", (_v: i64));
        $linker
            .func_wrap("rtcl", "refuel", move |mut c: $caller<'_>| -> i64 {
                let chunk = $crate::abi::REFUEL_CHUNK;
                let irp = unsafe { &mut *c.data().sh.interp };
                if let Err(e) = $crate::ops_shared::charge_chunk(irp, chunk) {
                    c.data_mut().sh.fail_pending(e);
                    return $crate::abi::ERR_SENTINEL;
                }
                let _ = $fuel_g.set(&mut c, $val::I64(chunk));
                0
            })
            .unwrap();
        $crate::fast_shared!($linker, $caller, "fail", i32, sh_fail, (fail_id: i32));
        $crate::fast_shared!($linker, $caller, "bool_test", i64, sh_bool_test, (v: i64));
        $crate::fast_shared!($linker, $caller, "incr_var", i64, sh_incr_var, (name_h: i32, n: i64));
        $linker
            .func_wrap("rtcl", "push_const", |_c: $caller<'_>, idx: i32| -> i64 {
                $crate::abi::const_handle(idx as u32)
            })
            .unwrap();
        $linker
            .func_wrap("rtcl", "exit", |mut c: $caller<'_>, code: i32| {
                c.data_mut().sh.pending_exit = Some(code);
            })
            .unwrap();
        $crate::fast_stub!($linker, $caller, "concat_n", i64, (_b: i32, _n: i32), "concat in fast store (gated)");
        $linker
            .func_wrap(
                "rtcl",
                "foreach_start",
                |mut c: $caller<'_>, info: i32, base: i32, ngroups: i32| -> i64 {
                    let cur = read_cur(&mut c);
                    let words = fast_read_words(&mut c, base, ngroups);
                    $crate::fast::shared::sh_foreach_start(&mut c.data_mut().sh, cur, info, &words)
                },
            )
            .unwrap();
        $crate::fast_host!($linker, $caller, "foreach_collect", (), foreach_collect_raw, (v: i64));
        $linker
            .func_wrap("rtcl", "foreach_end", |mut c: $caller<'_>| -> i64 {
                let cur = read_cur(&mut c);
                $crate::fast::shared::sh_foreach_end(&mut c.data_mut().sh, cur)
            })
            .unwrap();
        $crate::fast_stub!($linker, $caller, "eval_script", i64, (_v: i64), "eval_script in fast store (gated)");
        $crate::fast_stub!($linker, $caller, "eval_expr", i64, (_v: i64), "eval_expr in fast store (gated)");
        $crate::fast_stub!($linker, $caller, "lappend_var", i64, (_n: i32, _v: i64), "lappend in fast store (gated)");
        $crate::fast_shared!($linker, $caller, "sync_var", i64, sh_sync_var, (name_h: i32));
        $linker
            .func_wrap(
                "rtcl",
                "foreach_bind",
                |mut c: $caller<'_>, info: i32, idx: i32| -> i64 {
                    let cur = read_cur(&mut c);
                    $crate::fast::shared::sh_foreach_bind(&mut c.data_mut().sh, cur, info, idx, $bind_trace)
                },
            )
            .unwrap();
        $linker
            .func_wrap(
                "rtcl",
                "call_argv",
                |mut c: $caller<'_>, base: i32, argc: i32, site: i32| -> i64 {
                    let cur = read_cur(&mut c);
                    refresh_epoch(&mut c);
                    let words = fast_read_words(&mut c, base, argc);
                    let epoch0 = c.data().sh.epoch_at_entry;
                    let (r, cross) = $crate::fast::shared::sh_call_words(
                        &mut c.data_mut().sh,
                        cur,
                        &words,
                        site,
                        epoch0,
                    );
                    if cross {
                        set_dirty(&mut c);
                    }
                    r
                },
            )
            .unwrap();
        // resolve_proc：冷融合——解析目标 → fast 化则实例化+填 cache+代打；
        // 否则 cache=-1 + 分派代打。首调后纯 wasm call_indirect。
        $linker
            .func_wrap(
                "rtcl",
                "resolve_proc",
                |mut c: $caller<'_>, site: i32, argc: i32, base: i32| -> i64 {
                    let cur = read_cur(&mut c);
                    refresh_epoch(&mut c);
                    let words = fast_read_words(&mut c, base, argc);
                    let name = c.data().sh.hosts[cur]
                        .value_of(words[0] as i64)
                        .as_str()
                        .to_string();
                    let interp = unsafe { &mut *c.data().sh.interp };
                    let epoch0 = c.data().sh.epoch_at_entry;
                    let target = interp.jit_proc_code(&name);
                    let write_cache = |c: &mut $caller<'_>, slot: i32| {
                        let cur0 = read_cur(c);
                        let base = c.data().sh.scb_of.get(cur0).copied().unwrap_or(0);
                        if let Some($ext::Memory(m)) = c.get_export("memory") {
                            let addr = (base + site * 4).max(0) as usize;
                            let _ = m.write(&mut *c, addr, &slot.to_le_bytes());
                        }
                    };
                    let slot = target
                        .as_ref()
                        .and_then(|code| $ensure(&mut c, interp, code));
                    match slot {
                        Some(slot) => {
                            write_cache(&mut c, slot as i32);
                            let tf = c.data().runs[slot].clone();
                            match tf.call(&mut c, (slot as i32, argc, base)) {
                                Ok((val, rc)) => $crate::fast::shared::sh_rc_to_i64(
                                    &mut c.data_mut().sh,
                                    val,
                                    rc,
                                ),
                                Err(_) => {
                                    c.data_mut()
                                        .sh
                                        .fail_pending(rtcl_core::Error::recursion_limit());
                                    $crate::abi::ERR_SENTINEL
                                }
                            }
                        }
                        None => {
                            write_cache(&mut c, -1);
                            let (r, cross) = $crate::fast::shared::sh_call_words(
                                &mut c.data_mut().sh,
                                cur,
                                &words,
                                site,
                                epoch0,
                            );
                            if cross {
                                set_dirty(&mut c);
                            }
                            r
                        }
                    }
                },
            )
            .unwrap();
        $crate::fast_shared!($linker, $caller, "proc_exit_frame", (), sh_proc_exit_frame, (slot: i32));
        $linker
            .func_wrap("rtcl", "frame_enter", |_e: i32, _argc: i32, _scratch: i32, _site: i32| -> i32 { 0 })
            .unwrap();
        $linker
            .func_wrap("rtcl", "frame_retain_leave", |v: i64| -> i64 { v })
            .unwrap();
        $linker.func_wrap("rtcl", "frame_leave", || {}).unwrap();
        $linker
            .func_wrap("rtcl", "frame_tail_replace", |_e: i32, _argc: i32, _scratch: i32, _site: i32| -> i32 { 0 })
            .unwrap();
    };
}

pub(crate) fn encode_call_args(
    s: &mut FastShared,
    interp: &mut Interp,
    bc: &Rc<ByteCode>,
    slot: usize,
    nparams: usize,
) -> Vec<u8> {
    let mut buf = Vec::with_capacity(nparams * 8);
    match interp.jit_frame_param_values(bc, nparams) {
        Some(vals) => {
            for v in &vals {
                let tag = s.hosts[slot].tag_value(v);
                buf.extend_from_slice(&tag.to_le_bytes());
            }
        }
        None => {
            for i in 0..nparams {
                let name = bc.locals().get(i).cloned().unwrap_or_default();
                let v = interp
                    .get_var(&name)
                    .cloned()
                    .unwrap_or_else(|_| Value::empty());
                let tag = s.hosts[slot].tag_value(&v);
                buf.extend_from_slice(&tag.to_le_bytes());
            }
        }
    }
    buf
}

pub(crate) fn finish_fast_rc(
    s: &mut FastShared,
    interp: &mut Interp,
    bc: &ByteCode,
    slot: usize,
    val: i64,
    rc: i32,
) -> rtcl_core::Result<Value> {
    match rc {
        0 => Ok(s.hosts[slot].value_of(val)),
        2 => Err(Error::ret(Some(s.hosts[slot].value_of(val)))),
        3 => Err(Error::brk()),
        4 => Err(Error::cont()),
        5 => {
            let site = s.stale_site;
            match site.and_then(|site| interp.jit_redispatch_after(bc, site)) {
                Some((true, res)) => res,
                Some((false, _)) => Ok(Value::empty()),
                None => Err(Error::Msg("jit fast: stale at non-boundary".into())),
            }
        }
        6 => {
            let code = s.pending_exit.take().unwrap_or(0);
            Err(Error::exit(Some(code)))
        }
        _ => match s.pending.take() {
            Some(p) => Err(p.err),
            None => Err(Error::Msg("jit fast: failed without pending".into())),
        },
    }
}

/// 两引擎共用的 fast 驱动外层（fast_try + execute_fast）：Store 级回调
/// 差异收敛到模块内 `init_fast_store` / `setup_fast_slot_store` 与类型别名
/// `EngineVal`。
#[macro_export]
macro_rules! fast_engine_driver {
    ($store_tl:ident, $modules_tl:ident, $init:ident, $setup:ident, $fast_try:ident, $execute:ident, $execute_top:ident) => {
        pub(crate) fn $execute_top(
            interp: &mut rtcl_core::Interp,
            bc: &std::rc::Rc<rtcl_ir::ByteCode>,
            module: &crate::emit::Module,
            meta: crate::emit::FastMeta,
        ) -> Option<crate::exec::JitRun> {
            let r = $execute(interp, bc, Some((module, meta)))?;
            Some(crate::exec::map_fast_top_run(r))
        }

        pub(crate) fn $fast_try(
            interp: &mut rtcl_core::Interp,
            code: &std::rc::Rc<rtcl_ir::ByteCode>,
        ) -> Option<rtcl_core::Result<rtcl_core::Value>> {
            if crate::fast::fast_in_call() {
                return None;
            }
            let key2 = (std::rc::Rc::as_ptr(code) as usize, code.epoch, code.serial);
            if crate::fast::is_fast_rejected(key2) {
                return None;
            }
            drain_pending_retire();
            // 槽命中快臂：1 项缓存直查（免 PROC_MODULES 哈希 + Rc 克隆）。
            let owner = interp as *mut rtcl_core::Interp as usize;
            let key = (owner, key2.0, key2.1, key2.2);
            let cached = $store_tl.with(|f| {
                let cell = f.try_borrow().ok()?;
                let s = cell.as_ref()?;
                if s.data().sh.interp != interp as *mut rtcl_core::Interp {
                    return None;
                }
                s.data().sh.slot_of(key)
            });
            if cached.is_some() {
                return $execute(interp, code, None);
            }
            let Some(module) = crate::classic::compile_cached(code, key2) else {
                crate::fast::record_fast_reject(key2);
                return None;
            };
            let Some(meta) = module.fast else {
                crate::fast::record_fast_reject(key2);
                return None;
            };
            $execute(interp, code, Some((&module, meta)))
        }

        fn $execute(
            interp: &mut rtcl_core::Interp,
            bc: &std::rc::Rc<rtcl_ir::ByteCode>,
            ctx: Option<(&crate::emit::Module, crate::emit::FastMeta)>,
        ) -> Option<rtcl_core::Result<rtcl_core::Value>> {
            let epoch = interp.tier1_epoch();
            let pool_key = (
                interp as *mut rtcl_core::Interp as usize,
                std::rc::Rc::as_ptr(bc) as usize,
                bc.epoch,
                bc.serial,
            );
            $store_tl.with(|f| {
                let Ok(mut cell) = f.try_borrow_mut() else {
                    return None;
                };
                if cell.is_none() {
                    *cell = Some($init(interp));
                }
                {
                    let store = cell.as_mut().unwrap();
                    if store.data().sh.interp != interp as *mut rtcl_core::Interp {
                        *store = $init(interp);
                        $modules_tl.with(|m| {
                            if let Ok(mut m) = m.try_borrow_mut() {
                                m.clear();
                            }
                        });
                    }
                }
                let store = cell.as_mut().unwrap();
                // 入口态
                {
                    let h = store.data_mut();
                    h.sh.pending = None;
                    h.sh.pending_exit = None;
                    h.sh.stale_site = None;
                    h.sh.last_fail = None;
                    h.sh.epoch_at_entry = epoch;
                }
                if let Err(e) = rtcl_vm::VmContext::charge_step(interp) {
                    return Some(Err(e));
                }
                let slot = match store.data().sh.slot_of(pool_key) {
                    Some(s) => s,
                    None if store.data().sh.hosts.len() < crate::abi::cache::MAX_FAST_SLOTS => {
                        let fallback = match &ctx {
                            Some(_) => None,
                            None => {
                                let key = (std::rc::Rc::as_ptr(bc) as usize, bc.epoch, bc.serial);
                                let m = crate::classic::compile_cached(bc, key)?;
                                let mt = m.fast?;
                                Some((m, mt))
                            }
                        };
                        let (module, meta) = match (&ctx, &fallback) {
                            (Some((m, mt)), _) => (*m, *mt),
                            (None, Some((m, mt))) => (m.as_ref(), *mt),
                            (None, None) => return None,
                        };
                        $setup(store, interp, bc, module, meta, pool_key)?
                    }
                    // 槽位上限：超出不 fast 化（回解释器）。
                    None => return None,
                };
                let nparams = match &ctx {
                    Some((_, m)) => m.nparams,
                    None => *store
                        .data()
                        .sh
                        .nparams_of
                        .get(slot)
                        .expect("fast slot nparams registered") as usize,
                };
                // 入口 globals：epoch/fuel/depth（caching=1 恒成立，无需重置）。
                {
                    let (ge, gf, gd) = {
                        let h = store.data();
                        (h.epoch_g(), h.fuel_g(), h.o_depth.clone().unwrap())
                    };
                    let _ = ge.set(&mut *store, EngineVal::I64(epoch as i64));
                    let _ = gf.set(&mut *store, EngineVal::I64($crate::abi::REFUEL_CHUNK));
                    let _ = gd.set(&mut *store, EngineVal::I32(0));
                }
                // 参数 → per-depth 切片（wrapper depth++ 后 = 1 → PARAMS+STRIDE）。
                let arg_base =
                    ($crate::abi::cache::PARAMS + $crate::abi::cache::PARAM_STRIDE) as usize;
                {
                    let buf = $crate::fast::shared::encode_call_args(
                        &mut store.data_mut().sh,
                        interp,
                        bc,
                        slot,
                        nparams,
                    );
                    let mem = store.data().mem();
                    mem.write(&mut *store, arg_base + 8, &buf).ok()?;
                }
                let tf = store.data().runs[slot].clone();
                crate::fast::set_fast_in_call(true);
                let r = tf.call(&mut *store, (slot as i32, nparams as i32, arg_base as i32));
                crate::fast::set_fast_in_call(false);
                let (val, rc) = match r {
                    Ok(pair) => pair,
                    Err(_trap) => return Some(Err(rtcl_core::Error::recursion_limit())),
                };
                let out = $crate::fast::shared::finish_fast_rc(
                    &mut store.data_mut().sh,
                    interp,
                    bc,
                    slot,
                    val,
                    rc,
                );
                // 出口清理（下次入口也重置——此处防御性）
                let h = store.data_mut();
                h.sh.pending = None;
                h.sh.stale_site = None;
                h.sh.last_fail = None;
                let base = h.sh.hosts[slot].arena_base;
                h.sh.hosts[slot].arena_truncate(base);
                h.sh.hosts[slot].foreaches.clear();
                Some(out)
            })
        }
    };
}

/// 两引擎共用的 fast Store 生命周期（retire/drain/teardown）。
#[macro_export]
macro_rules! fast_store_lifecycle {
    ($store_tl:ident, $modules_tl:ident, $pending:ident) => {
        /// Evict fast module entries for a retired proc body.
        pub(crate) fn retire_bytecode(ptr: usize) {
            $modules_tl.with(|m| {
                if let Ok(mut m) = m.try_borrow_mut() {
                    m.retain(|k, _| k.1 != ptr);
                }
            });
            if crate::fast::fast_in_call() {
                $pending.with(|p| {
                    if let Ok(mut p) = p.try_borrow_mut() {
                        p.push(ptr);
                    }
                });
            } else {
                retire_host(ptr);
            }
        }

        fn retire_host(ptr: usize) {
            $store_tl.with(|cell| {
                let Ok(mut cell) = cell.try_borrow_mut() else {
                    return;
                };
                let Some(store) = cell.as_ref() else { return };
                let h = store.data();
                let owner = h.sh.interp as usize;
                let hit = h.sh.slots.keys().any(|k| k.0 == owner && k.1 == ptr);
                if hit {
                    *cell = None;
                }
            });
        }

        fn drain_pending_retire() {
            let pending: Vec<usize> = $pending.with(|p| {
                p.try_borrow_mut()
                    .ok()
                    .map(|mut p| p.drain(..).collect())
                    .unwrap_or_default()
            });
            for ptr in pending {
                retire_host(ptr);
            }
        }

        /// Drop the thread-local fast store/modules when their interpreter dies.
        pub(crate) fn teardown_interp(ptr: usize) {
            $pending.with(|p| {
                if let Ok(mut p) = p.try_borrow_mut() {
                    p.clear();
                }
            });
            $store_tl.with(|cell| {
                let Ok(mut cell) = cell.try_borrow_mut() else {
                    return;
                };
                if cell
                    .as_ref()
                    .is_some_and(|store| store.data().sh.interp == ptr as *mut rtcl_core::Interp)
                {
                    *cell = None;
                }
            });
            $modules_tl.with(|m| {
                if let Ok(mut m) = m.try_borrow_mut() {
                    m.retain(|k, _| k.0 != ptr);
                }
            });
        }
    };
}
