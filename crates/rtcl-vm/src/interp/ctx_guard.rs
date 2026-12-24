//! eval 上下文 RAII 守卫（P2 目标形态 3，specs/P2-INTERP-COMPONENTS.md
//! 耦合族清单第 10 条）。
//!
//! 原手工 save/restore 对（快照在入口、恢复散在多臂多出口）收敛为
//! 守卫类型：武装 = 快照 + 消费武装位（语义逐字同原入口），恢复 =
//! 单点 `Drop`。守卫持有 `&mut Interp` 并 `Deref(Mut)` 到 `Interp`，
//! 调用形（`interp.foo(...)`）零改动：
//!
//! ```ignore
//! let mut g = UnitCtxGuard::arm(interp);
//! let interp = &mut *g;      // 阴影绑定，后续代码原形
//! ...                        // 早退/`?`/多出口路径全部被覆盖
//! ```                        // ← g 在此 Drop，恢复快照
//!
//! 纪律：守卫的恢复点 = 块出口。凡手工恢复点后还**读写**同一字段的
//! 现场（如 call.rs 主循环的逐迭代恢复），不用函数级守卫——用块级
//! 守卫把恢复点精确对齐到原恢复点（块尾），或保持手工对（勘定报告
//! 记账）。panic 展开时 Drop 照常恢复（手工对不恢复）——宿主
//! catch_unwind 复用 Interp 的面更干净，正常路径逐字节不变。

use super::Interp;
use crate::types::{mut_methods, ref_methods};
use std::ops::{Deref, DerefMut};

pub trait GuardKind {
    type Saved;
    fn arm(interp: &mut Interp) -> Self::Saved;
    fn restore(interp: &mut Interp, saved: &mut Self::Saved);
}

pub struct CtxGuard<'a, K: GuardKind> {
    interp: &'a mut Interp,
    saved: K::Saved,
}

impl<'a, K: GuardKind> CtxGuard<'a, K> {
    pub fn arm(interp: &'a mut Interp) -> Self {
        let saved = K::arm(interp);
        Self { interp, saved }
    }
}

impl<K: GuardKind> Deref for CtxGuard<'_, K> {
    type Target = Interp;
    ref_methods! {
        #[inline]
        fn deref(s) -> &Interp {
            s.interp
        }
    }
}

impl<K: GuardKind> DerefMut for CtxGuard<'_, K> {
    mut_methods! {
        #[inline]
        fn deref_mut(s) -> &mut Interp {
            &mut *s.interp
        }
    }
}

impl<K: GuardKind> Drop for CtxGuard<'_, K> {
    mut_methods! {
        fn drop(s) -> () {
            K::restore(&mut *s.interp, &mut s.saved);
        }
    }
}

pub struct UnitCtx;
pub struct UnitSaved(bool, bool, bool);
impl GuardKind for UnitCtx {
    type Saved = UnitSaved;
    fn arm(i: &mut Interp) -> UnitSaved {
        let saved = UnitSaved(i.lexical_body, i.in_locals_unit, i.in_file_script);
        i.lexical_body = std::mem::take(&mut i.next_eval_lexical);
        i.in_file_script = std::mem::take(&mut i.file_script_armed);
        i.in_locals_unit = false;
        saved
    }
    fn restore(i: &mut Interp, s: &mut UnitSaved) -> () {
        i.lexical_body = s.0;
        i.in_locals_unit = s.1;
        i.in_file_script = s.2;
    }
}

pub struct CatchBody;
pub struct CatchSaved(bool);
impl GuardKind for CatchBody {
    type Saved = CatchSaved;
    fn arm(i: &mut Interp) -> CatchSaved {
        let saved = CatchSaved(i.in_file_script);
        i.in_file_script = false;
        i.eval_depth += 1;
        saved
    }
    fn restore(i: &mut Interp, s: &mut CatchSaved) -> () {
        i.in_file_script = s.0;
        i.eval_depth -= 1;
    }
}

pub struct ProcBody;
pub struct ProcSaved(usize, bool, Option<crate::error::EnsRewrite>);
impl GuardKind for ProcBody {
    type Saved = ProcSaved;
    fn arm(i: &mut Interp) -> ProcSaved {
        let saved = ProcSaved(i.line_offset, i.in_file_script, i.ens_rewrite.take());
        i.line_offset = 0;
        i.in_file_script = false;
        saved
    }
    fn restore(i: &mut Interp, s: &mut ProcSaved) -> () {
        i.ens_rewrite = s.2.take();
        i.line_offset = s.0;
        i.in_file_script = s.1;
    }
}

pub struct EnsRewrite;
pub struct EnsSaved(Option<crate::error::EnsRewrite>);
impl GuardKind for EnsRewrite {
    type Saved = EnsSaved;
    fn arm(i: &mut Interp) -> EnsSaved {
        EnsSaved(i.ens_rewrite.take())
    }
    fn restore(i: &mut Interp, s: &mut EnsSaved) -> () {
        i.ens_rewrite = s.0.take();
    }
}

pub struct NsSplitHead;
pub struct NsSaved(Option<String>);
impl GuardKind for NsSplitHead {
    type Saved = NsSaved;
    fn arm(i: &mut Interp) -> NsSaved {
        NsSaved(i.ns_split_head.take())
    }
    fn restore(i: &mut Interp, s: &mut NsSaved) -> () {
        i.ns_split_head = s.0.take();
    }
}

pub type UnitCtxGuard<'a> = CtxGuard<'a, UnitCtx>;
pub type CatchBodyGuard<'a> = CtxGuard<'a, CatchBody>;
pub type ProcBodyGuard<'a> = CtxGuard<'a, ProcBody>;
pub type EnsRewriteGuard<'a> = CtxGuard<'a, EnsRewrite>;
pub type NsSplitHeadGuard<'a> = CtxGuard<'a, NsSplitHead>;
