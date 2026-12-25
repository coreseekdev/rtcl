//! 宿主字符串池 trait 层（lazy-string，docs/JIT-WASM-GC.md §6）。
//!
//! **机制**：JS（或其他宿主）起源的字符串默认保持宿主原生形态——值里只
//! 持有一个池索引（[`crate::value::InternalRep::HostStr`]），首次需要字节
//! 级语义时才经 [`HostStringBacking::to_bytes`] 物化为 rtcl 原生 UTF-8；
//! 反向（Tcl→宿主）同样惰性——原生值首次穿越边界时经
//! [`HostStringBacking::insert`] 建宿主形态并缓存池索引（值进入 Dual
//! 态：宿主串 + 已物化字节并存，二次穿越零成本）。
//!
//! **接线**（对齐 `host.rs` 的 trait 层模式）：rtcl-vm 不认识 JS。wasm32
//! 由 rtcl-wasm 注册 `JsStringBacking`（`Vec<Option<JsString>>` + 空闲栈，
//! js_sys externref 表保活）；非 JS 宿主无人注册 → [`InternalRep::
//! HostStr`](crate::value::InternalRep) 编译期无人构造、运行期不出现——
//! 注册表即开关（§8 开关矩阵的 `lazy-string`，rtcl-wasm 默认 on 的实现
//! 形态），不需要 per-interp option：宿主形态是进程级事实，不是解释器
//! 配置。
//!
//! **状态机**（值的三态）：
//!
//! ```text
//! JS→Tcl：JsOnly（HostStr(idx)，字节 cell 空）
//!          ──首次字节操作（as_str choke point）──→
//!         Dual（HostStr(idx) + 字节 cell 已物化）
//!          ──rep 变异（set_int_rep 等）──→ NativeOnly（池引用已释放）
//! Tcl→JS：NativeOnly ──Value::to_host_str 首次穿越──→ Dual（缓存池索引）
//! ```
//!
//! **池引用计数**：`HostStr(idx)` 的所有权规则与堆箱一致——构造持 1 引用；
//! `InternalRep::clone`（COW 深拷贝路径）经 [`HostStringBacking::acquire`]
//! 加 1；`Drop` 或 rep 覆写经 [`HostStringBacking::release`] 减 1，归零的
//! 槽位回收。宿主串生命周期因此严格跟随值的生命周期，跨边界即移交所有
//! 权（§10 风险 3 的池侧对应面）。
//!
//! **白名单与强制物化**（§6 逐条验证结论，落地见各调用点）：
//!
//! | 操作 | 落点 | 结论 |
//! |---|---|---|
//! | `string equal` / `eq` / `ne` | `string_cmds.rs` / `expr_ops::op_str_eq` | **生效**。UTF-8↔UTF-16 对合法标量值双射，深层相等免物化 |
//! | concat / `string cat` | `string_cmds.rs` | **生效**。「拼接→转码 ≡ 转码→拼接」对合法标量值成立 |
//! | 回传 JS / puts 到 console | rtcl-wasm 边界 / `HostConsole::write_value_stdout` | **生效**。零转码，收益本体 |
//! | ~~`string compare`~~ | —— | **强制物化，不进白名单**。§6 原论证有误：UTF-16 码元序**不**保码点序（astral 字符的高位代理 D800–DBFF < U+E000..U+FFFF，码点序却相反）；rtcl 现状 = UTF-8 字节序（= 码点序），若走 JS `<` 比较会使 HostStr 值与物化值在 astral↔U+E000..U+FFFF 混合内容上得出不同次序——静默语义分歧，与「ground truth = 解释器」矛盾。等 specs astral probe + judge 裁决后方再评估 |
//! | `string length` | —— | **强制物化**（§6 既定）：JS `.length` 数 UTF-16 码元、tclsh 8.6 UCS-2、rtcl 现状疑似 code point，三方未裁决前不动 |
//!
//! 其余一切（list/dict parse、`string map/match/range/index/…`、regexp、
//! expr 数值解析、binary、eval/替换）都不需要显式代码：它们全部经
//! `Value::as_str` 唯一入口取字节，choke point 物化即强制物化清单的执行。
//!
//! **lone surrogate 防线**（§6）：池中永不出现含孤立代理的宿主串——入池
//! （宿主的 insert 路径）由 backing 实现负责一次校验，含孤立代理的串立即
//! 转码 + 替换符（U+FFFD）兜底、以原生字节形态进值。白名单的安全性论证
//! 全部建立在「合法标量值」前提上；rtcl-vm 侧不再重复校验（契约见下）。

use smallvec::SmallVec;
use std::rc::Rc;

/// 物化后的字节形态（与 `value.rs` 的 string cell 同型：内联 23 字节）。
pub type HostStrBytes = SmallVec<[u8; 23]>;

/// 宿主字符串池的背板 trait（rtcl-vm 不认识 JS；wasm32 由 rtcl-wasm 注册
/// `JsStringBacking`）。
///
/// # 契约
///
/// - `idx` 由 backing 签发，pool 槽位带引用计数：`insert`/`concat` 返回的
///   索引以 1 引用起算，所有权移交调用方（进 `InternalRep::HostStr`）。
/// - `acquire`/`release` 必须配平；归零槽位立即回收复用（空闲栈）。
/// - **入池过滤**：`insert` 的调用方保证字节是合法 UTF-8；宿主原生串入池
///   路径（wasm 侧 JS→Tcl 边界）必须先做孤立代理校验——含孤立代理的串
///   不得入池（转码 + U+FFFD 兜底后走原生字节形态）。池内容因此恒为合法
///   标量值序列，白名单的安全性论证依赖此不变量。
/// - 实现不得重入 [`with_backing`]（会撞 RefCell 借用）。
pub trait HostStringBacking {
    /// JsOnly → Dual 的物化：宿主原生形态 → rtcl UTF-8 字节（UTF-16→UTF-8
    /// 转码，白名单外的首次字节语义才走这里）。
    fn to_bytes(&self, idx: u32) -> HostStrBytes;
    /// 免物化深层相等（`string equal`/`eq`/`ne` 白名单）。对合法标量值，
    /// UTF-8 字节相等 ⇔ UTF-16 码元序列相等。
    fn equal(&self, a: u32, b: u32) -> bool;
    /// 免物化拼接 → 新池索引（concat / `string cat` 白名单）。拼接→转码 ≡
    /// 转码→拼接（合法标量值）。**借用语义**：不动 `a`/`b` 的引用计数（输
    /// 入方仍各自持有）；返回新槽（1 引用起算，所有权移交调用方）——折叠
    /// 拼接的中间槽由调用方显式 `release`。
    fn concat(&self, a: u32, b: u32) -> u32;
    /// 反向入池（Tcl→JS 双缓存）：UTF-8 字节 → 新池索引（1 引用起算）。
    fn insert(&self, bytes: &[u8]) -> u32;
    /// 免物化字节空判（`Value::is_empty` 对 JsOnly 态的支撑；合法串的字节
    /// 空 ⇔ 宿主形态空）。
    fn is_empty(&self, idx: u32) -> bool;
    /// COW：`InternalRep::HostStr` 克隆（`ValueInner` 深拷贝路径）加引用。
    fn acquire(&self, idx: u32);
    /// `InternalRep::HostStr` 释放（值回收或 rep 覆写）减引用；归零回收。
    fn release(&self, idx: u32);
}

thread_local! {
    /// 进程级（每线程）注册表。rtcl-wasm 在构造首个 handle 前注册一次；
    /// 其余平台永不注册。`Rc` 非 Send——值本身 !Send，宿主串形态（js_sys
    /// `JsString`）同样线程绑定，正好同域。
    static BACKING: std::cell::Cell<Option<Rc<dyn HostStringBacking>>> =
        const { std::cell::Cell::new(None) };
}

/// 注册背板（rtcl-wasm 的 `JsStringBacking` 在构造解释器前调用）。
/// 幂等覆盖：再次注册替换旧背板——此时若有存活 HostStr 值引用旧池，旧池
/// 由旧 `Rc` 保活，值仍可物化/释放（泄漏到进程退出为止）；契约上宿主应
/// 只注册一次。
pub fn register_host_string_backing(backing: Rc<dyn HostStringBacking>) {
    // 注册失败（线程 teardown 中）= 无值存活的死线程，注册本身无意义。
    let _ = BACKING.try_with(|slot| {
        let _previous = slot.replace(Some(backing));
    });
}

/// 是否已注册背板（开关探测：rtcl-wasm 的收益断言用）。
pub fn host_string_backing_registered() -> bool {
    with_backing(|_| ()).is_some()
}

/// 以已注册背板运行 `f`；未注册（或线程 teardown 中）返回 `None`。
///
/// 这是惰性钩子的唯一取背板入口：调用点全部在 HostStr 值的冷路径上
/// （物化/白名单/池引用增减），原生值的热路径（string cell 已填充的
/// `as_str`、非 HostStr 的 rep 分派）不经过这里。
#[inline]
pub fn with_backing<R>(f: impl FnOnce(&dyn HostStringBacking) -> R) -> Option<R> {
    let b = BACKING
        .try_with(|slot| {
            let backing = slot.take();
            let current = backing.clone();
            slot.set(backing);
            current
        })
        .ok()
        .flatten()?;
    Some(f(b.as_ref()))
}

#[cfg(test)]
pub(crate) mod test_support {
    //! 测试期开关：`scoped_backing` 守卫注册 fake 背板并在 drop 时摘除，
    //! 隔离各测试线程的注册表（cargo test 每测试独立线程 → 独立 TLS）。
    use std::rc::Rc;

    /// RAII：构造即注册，drop 即摘除（恢复 None）。
    pub struct ScopedBacking {
        _backing: Rc<dyn super::HostStringBacking>,
    }

    impl ScopedBacking {
        pub fn new(backing: Rc<dyn super::HostStringBacking>) -> Self {
            super::register_host_string_backing(backing.clone());
            ScopedBacking { _backing: backing }
        }
    }

    impl Drop for ScopedBacking {
        fn drop(&mut self) {
            // 摘除 = 置回 None（不是替换：同线程后续测试不得看见 fake）。
            let _ = super::BACKING.try_with(|slot| {
                let _previous = slot.replace(None);
            });
        }
    }
}

// ── fake 背板驱动的全状态机测试 ─────────────────────────────────
//
// 用一个可观测的 fake 池（槽位 + 引用计数 + 空闲栈 + 物化/入池/拼接计
// 数器）驱动 §6 状态机的每一条转移边；eval 级测试同时验证白名单/强制
// 物化清单在命令面上的落点。

#[cfg(test)]
mod tests {
    use super::test_support::ScopedBacking;
    use super::*;
    use crate::value::Value;
    use std::cell::Cell;

    #[derive(Default)]
    struct FakeState {
        slots: Vec<Option<String>>,
        rc: Vec<u32>,
        free: Vec<u32>,
    }

    /// 可观测 fake 池：语义 = 简化版 JsStringBacking（String 代替
    /// JsString；release 归零回收槽位进空闲栈）。
    #[derive(Default)]
    struct FakePool {
        state: std::cell::RefCell<FakeState>,
        transcodes: Cell<usize>,
        inserts: Cell<usize>,
        concats: Cell<usize>,
    }

    macro_rules! fake_case {
        ($name:ident, |$pool:ident| $body:block) => {
            #[test]
            fn $name() {
                let (_g, $pool) = with_fake();
                $body
            }
        };
    }

    impl FakePool {
        fn new() -> Rc<Self> {
            Rc::new(FakePool::default())
        }
        fn with_state<R>(&self, f: impl FnOnce(&FakeState) -> R) -> R {
            self.with_state_mut(|st| f(st))
        }
        fn with_state_mut<R>(&self, f: impl FnOnce(&mut FakeState) -> R) -> R {
            f(&mut self.state.borrow_mut())
        }
        fn counts(&self) -> (usize, usize, usize) {
            (
                self.transcodes.get(),
                self.inserts.get(),
                self.concats.get(),
            )
        }
        fn put(&self, s: &str) -> u32 {
            self.insert_raw(s.to_string())
        }
        fn insert_raw(&self, s: String) -> u32 {
            self.inserts.set(self.inserts.get() + 1);
            self.with_state_mut(|st| {
                if let Some(idx) = st.free.pop() {
                    let i = idx as usize;
                    st.slots[i] = Some(s);
                    st.rc[i] = 1;
                    idx
                } else {
                    let idx = st.slots.len() as u32;
                    st.slots.push(Some(s));
                    st.rc.push(1);
                    idx
                }
            })
        }
        fn rc_of(&self, idx: u32) -> u32 {
            self.with_state(|st| st.rc[idx as usize])
        }
        fn live(&self, idx: u32) -> bool {
            self.with_state(|st| st.slots[idx as usize].is_some())
        }
    }

    impl HostStringBacking for FakePool {
        fn to_bytes(&self, idx: u32) -> HostStrBytes {
            self.transcodes.set(self.transcodes.get() + 1);
            self.with_state(|st| {
                HostStrBytes::from_slice(st.slots[idx as usize].as_ref().unwrap().as_bytes())
            })
        }
        fn equal(&self, a: u32, b: u32) -> bool {
            self.with_state(|st| st.slots[a as usize] == st.slots[b as usize])
        }
        fn concat(&self, a: u32, b: u32) -> u32 {
            self.concats.set(self.concats.get() + 1);
            let s = self.with_state(|st| {
                format!(
                    "{}{}",
                    st.slots[a as usize].as_ref().unwrap(),
                    st.slots[b as usize].as_ref().unwrap()
                )
            });
            self.insert_raw(s)
        }
        fn insert(&self, bytes: &[u8]) -> u32 {
            self.insert_raw(String::from_utf8_lossy(bytes).into_owned())
        }
        fn is_empty(&self, idx: u32) -> bool {
            self.with_state(|st| st.slots[idx as usize].as_ref().unwrap().is_empty())
        }
        fn acquire(&self, idx: u32) {
            self.with_state_mut(|st| st.rc[idx as usize] += 1);
        }
        fn release(&self, idx: u32) {
            let i = idx as usize;
            self.with_state_mut(|st| {
                st.rc[i] -= 1;
                if st.rc[i] == 0 {
                    st.slots[i] = None;
                    st.free.push(idx);
                }
            });
        }
    }

    /// 注册 fake 并返回句柄（RAII 摘除，隔离线程 TLS）。
    fn with_fake() -> (ScopedBacking, Rc<FakePool>) {
        let pool = FakePool::new();
        let guard = ScopedBacking::new(pool.clone());
        (guard, pool)
    }

    fn val(pool: &FakePool, s: &str) -> Value {
        Value::from_host_str(pool.put(s))
    }

    fn interp(vars: &[(&str, &Value)]) -> crate::interp::Interp {
        let mut i = crate::interp::Interp::new();
        for (name, v) in vars {
            i.set_var(name, (*v).clone()).unwrap();
        }
        i
    }

    fn eval_int(i: &mut crate::interp::Interp, script: &str) -> Option<i64> {
        i.eval(script).unwrap().as_int()
    }

    #[test]
    fn no_backing_registered_by_default() {
        assert!(!host_string_backing_registered());
        assert_eq!(Value::from_str("abc").host_str_handle(), None);
        assert_eq!(Value::from_int(7).host_str_handle(), None);
        assert_eq!(Value::from_str("abc").to_host_str(), None);
    }

    fake_case!(js_only_materializes_once_choke_point, |pool| {
        let idx = pool.put("hello");
        let v = Value::from_host_str(idx);
        assert_eq!(v.host_str_handle(), Some(idx));
        assert_eq!(pool.transcodes.get(), 0);
        assert_eq!(v.as_str(), "hello");
        assert_eq!(pool.transcodes.get(), 1);
        assert_eq!(v.as_str(), "hello");
        assert_eq!(pool.transcodes.get(), 1);
        assert_eq!(v.as_str().len(), 5);
    });

    fake_case!(is_empty_js_only_without_materialization, |pool| {
        let v = Value::from_host_str(pool.put(""));
        assert!(v.is_empty());
        assert_eq!(pool.transcodes.get(), 0);
        assert!(!val(&pool, "x").is_empty());
    });

    fake_case!(whitelist_eq_and_expr_eq_no_materialization, |pool| {
        let (a, b, d) = (pool.put("abc"), pool.put("abc"), pool.put("xyz"));
        assert_ne!(a, b);
        let (va, vb, vd) = (
            Value::from_host_str(a),
            Value::from_host_str(b),
            Value::from_host_str(d),
        );
        assert!(crate::types::expr_ops::op_str_eq(&va, &vb).as_int() == Some(1));
        assert!(crate::types::expr_ops::op_str_eq(&va, &vd).as_int() == Some(0));
        assert!(crate::types::expr_ops::op_str_ne(&va, &vd).as_int() == Some(1));
        assert_eq!(pool.transcodes.get(), 0);
        let mut i = interp(&[("h1", &va), ("h2", &vb), ("h3", &vd)]);
        assert_eq!(eval_int(&mut i, "string equal $h1 $h2"), Some(1));
        assert_eq!(eval_int(&mut i, "string equal $h1 $h3"), Some(0));
        assert_eq!(eval_int(&mut i, "expr {$h1 eq $h3}"), Some(0));
        assert_eq!(pool.transcodes.get(), 0);
    });

    fake_case!(mixed_eq_falls_back_to_materialization, |pool| {
        let va = val(&pool, "abc");
        let native = Value::from_str("abc");
        assert!(crate::types::expr_ops::op_str_eq(&va, &native).as_int() == Some(1));
        assert_eq!(pool.transcodes.get(), 1);
    });

    fake_case!(string_cat_folds_on_host_side, |pool| {
        let (a, b, c) = (pool.put("ab"), pool.put("cd"), pool.put("ef"));
        let mut i = interp(&[
            ("a", &Value::from_host_str(a)),
            ("b", &Value::from_host_str(b)),
            ("c", &Value::from_host_str(c)),
        ]);
        let out = i.eval("string cat $a $b $c").unwrap();
        assert_eq!(pool.counts(), (0, 5, 2));
        assert_eq!(out.host_str_handle().is_some(), true);
        assert_eq!(out.as_str(), "abcdef");
    });

    fake_case!(string_cat_single_host_arg_shares_value, |pool| {
        let a = pool.put("ab");
        let v = Value::from_host_str(a);
        let mut i = interp(&[("a", &v)]);
        let out = i.eval("string cat $a").unwrap();
        assert_eq!(pool.counts(), (0, 1, 0));
        assert_eq!(pool.rc_of(a), 1);
        assert_eq!(out.as_str(), "ab");
    });

    fake_case!(forced_materialization_via_string_length, |pool| {
        let v = val(&pool, "héllo");
        let mut i = interp(&[("h", &v)]);
        assert_eq!(eval_int(&mut i, "string length $h"), Some(5));
        assert_eq!(pool.transcodes.get(), 1);
        let _ = i.eval("string length $h");
        assert_eq!(pool.transcodes.get(), 1);
    });

    fake_case!(list_parse_materializes, |pool| {
        let v = val(&pool, "a b c");
        let mut i = interp(&[("h", &v)]);
        assert_eq!(i.eval("lindex $h 1").unwrap().as_str(), "b");
        assert_eq!(pool.transcodes.get(), 1);
    });

    fake_case!(
        to_host_str_reverse_crossing_creates_dual_and_reuses,
        |pool| {
            let mut v = Value::from_str("native");
            let idx = v.to_host_str().expect("backing registered");
            assert_eq!(pool.inserts.get(), 1);
            assert_eq!(v.host_str_handle(), Some(idx));
            assert_eq!(v.as_str(), "native");
            assert_eq!(v.to_host_str(), Some(idx));
            assert_eq!(pool.inserts.get(), 1);
            let mut n = Value::from_int(42);
            let nidx = n.to_host_str().unwrap();
            assert_eq!(n.as_str(), "42");
            assert_eq!(
                pool.with_state(|st| st.slots[nidx as usize].as_deref().map(str::to_string)),
                Some("42".to_string())
            );
        }
    );

    fake_case!(drop_releases_pool_ref_and_slot_is_reused, |pool| {
        let idx;
        {
            let v = Value::from_host_str(pool.put("tmp"));
            idx = v.host_str_handle().unwrap();
            assert_eq!(pool.rc_of(idx), 1);
            drop(v);
        }
        assert_eq!(pool.rc_of(idx), 0);
        assert!(!pool.live(idx));
        assert_eq!(pool.put("next"), idx);
    });

    fake_case!(cow_clone_acquires_and_each_side_releases_once, |pool| {
        let mut shared = Value::from_host_str(pool.put("s"));
        let idx = shared.host_str_handle().unwrap();
        let clone = shared.clone();
        assert_eq!(pool.rc_of(idx), 1);
        shared.set_int_rep(5);
        assert_eq!(shared.as_str(), "5");
        assert_eq!(pool.rc_of(idx), 1);
        assert_eq!(clone.as_str(), "s");
        assert_eq!(pool.rc_of(idx), 1);
        drop(clone);
        assert_eq!(pool.rc_of(idx), 0);
        assert!(!pool.live(idx));
    });

    fake_case!(mutation_to_native_only_releases, |pool| {
        let mut v = Value::from_host_str(pool.put("7"));
        let idx = v.host_str_handle().unwrap();
        v.set_int_rep(8);
        assert_eq!(v.host_str_handle(), None);
        assert_eq!(v.as_str(), "8");
        assert_eq!(pool.rc_of(idx), 0);
        assert!(!pool.live(idx));
    });

    fake_case!(string_compare_stays_materialized, |pool| {
        let (va, vb) = (val(&pool, "abc"), val(&pool, "abd"));
        let mut i = interp(&[("a", &va), ("b", &vb)]);
        assert_eq!(eval_int(&mut i, "string compare $a $b"), Some(-1));
        assert!(pool.transcodes.get() >= 1);
    });

    #[test]
    fn unregister_leaves_native_paths_untouched() {
        let g_pool = with_fake();
        drop(g_pool);
        assert!(!host_string_backing_registered());
    }
}
