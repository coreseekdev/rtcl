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
use std::ops::{Deref, DerefMut};

/// eval 单元语境守卫：`lexical_body`（含 `next_eval_lexical` 武装位
/// 消费）、`in_locals_unit`、`in_file_script`（含 `file_script_armed`
/// 消费）三对——原 `eval_impl_cl` 入口快照 + 五臂助手逐出口恢复
/// （6 处恢复点）收敛为单点 Drop。
pub(crate) struct UnitCtxGuard<'a> {
    interp: &'a mut Interp,
    saved_lexical: bool,
    saved_inl: bool,
    saved_file_ctx: bool,
}

impl<'a> UnitCtxGuard<'a> {
    /// 原 `eval_impl_cl` 入口三对快照/消费，逐字保持。
    pub(crate) fn arm(interp: &'a mut Interp) -> Self {
        let saved_lexical = interp.lexical_body;
        interp.lexical_body = std::mem::take(&mut interp.next_eval_lexical);
        let saved_file_ctx = interp.in_file_script;
        let was_file_armed = std::mem::take(&mut interp.file_script_armed);
        interp.in_file_script = was_file_armed;
        let saved_inl = interp.in_locals_unit;
        interp.in_locals_unit = false;
        Self {
            interp,
            saved_lexical,
            saved_inl,
            saved_file_ctx,
        }
    }
}

impl Deref for UnitCtxGuard<'_> {
    type Target = Interp;
    #[inline]
    fn deref(&self) -> &Interp {
        self.interp
    }
}

impl DerefMut for UnitCtxGuard<'_> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Interp {
        self.interp
    }
}

impl Drop for UnitCtxGuard<'_> {
    fn drop(&mut self) {
        let i = &mut *self.interp;
        i.lexical_body = self.saved_lexical;
        i.in_locals_unit = self.saved_inl;
        i.in_file_script = self.saved_file_ctx;
    }
}

/// catch 词法体语境守卫：`in_file_script` → false（编译语境无文件级
/// 逐命令帧）+ `eval_depth` +1——原 `eval_lexical_unit_cl` 入口对 +
/// 两出口恢复收敛为单点 Drop。
pub(crate) struct CatchBodyGuard<'a> {
    interp: &'a mut Interp,
    saved_file_ctx: bool,
}

impl<'a> CatchBodyGuard<'a> {
    pub(crate) fn arm(interp: &'a mut Interp) -> Self {
        let saved_file_ctx = interp.in_file_script;
        interp.in_file_script = false;
        interp.eval_depth += 1;
        Self {
            interp,
            saved_file_ctx,
        }
    }
}

impl Deref for CatchBodyGuard<'_> {
    type Target = Interp;
    #[inline]
    fn deref(&self) -> &Interp {
        self.interp
    }
}

impl DerefMut for CatchBodyGuard<'_> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Interp {
        self.interp
    }
}

impl Drop for CatchBodyGuard<'_> {
    fn drop(&mut self) {
        let i = &mut *self.interp;
        i.in_file_script = self.saved_file_ctx;
        i.eval_depth -= 1;
    }
}

/// proc 体语境守卫：`line_offset` → 0（体首行即 line 1）、
/// `in_file_script` → false（编译语境）、`ens_rewrite` take（tclsh
/// TclClearRootEnsemble 律）——原 `call_proc` 体执行块的三对快照/
/// 恢复收敛为块级单点 Drop。
pub(crate) struct ProcBodyGuard<'a> {
    interp: &'a mut Interp,
    saved_body_offset: usize,
    saved_file_ctx: bool,
    saved_ens_rewrite: Option<crate::error::EnsRewrite>,
}

impl<'a> ProcBodyGuard<'a> {
    pub(crate) fn arm(interp: &'a mut Interp) -> Self {
        let saved_body_offset = interp.line_offset;
        interp.line_offset = 0;
        let saved_file_ctx = interp.in_file_script;
        interp.in_file_script = false;
        let saved_ens_rewrite = interp.ens_rewrite.take();
        Self {
            interp,
            saved_body_offset,
            saved_file_ctx,
            saved_ens_rewrite,
        }
    }
}

impl Deref for ProcBodyGuard<'_> {
    type Target = Interp;
    #[inline]
    fn deref(&self) -> &Interp {
        self.interp
    }
}

impl DerefMut for ProcBodyGuard<'_> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Interp {
        self.interp
    }
}

impl Drop for ProcBodyGuard<'_> {
    fn drop(&mut self) {
        let i = &mut *self.interp;
        i.ens_rewrite = self.saved_ens_rewrite.take();
        i.line_offset = self.saved_body_offset;
        i.in_file_script = self.saved_file_ctx;
    }
}

/// 根 ensemble 改写语境守卫：`ens_rewrite` take/restore 单对（原
/// introspect/oo-dispatch/oo-lifecycle/registry 各手工对）。
pub(crate) struct EnsRewriteGuard<'a> {
    interp: &'a mut Interp,
    saved: Option<crate::error::EnsRewrite>,
}

impl<'a> EnsRewriteGuard<'a> {
    pub(crate) fn arm(interp: &'a mut Interp) -> Self {
        let saved = interp.ens_rewrite.take();
        Self { interp, saved }
    }
}

impl Deref for EnsRewriteGuard<'_> {
    type Target = Interp;
    #[inline]
    fn deref(&self) -> &Interp {
        self.interp
    }
}

impl DerefMut for EnsRewriteGuard<'_> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Interp {
        self.interp
    }
}

impl Drop for EnsRewriteGuard<'_> {
    fn drop(&mut self) {
        self.interp.ens_rewrite = self.saved.take();
    }
}

/// ns_split 转发头语境守卫：`ns_split_head` take/restore 单对（wrong
/// args 拆分形构造窗）。
pub(crate) struct NsSplitHeadGuard<'a> {
    interp: &'a mut Interp,
    saved: Option<String>,
}

impl<'a> NsSplitHeadGuard<'a> {
    pub(crate) fn arm(interp: &'a mut Interp) -> Self {
        let saved = interp.ns_split_head.take();
        Self { interp, saved }
    }
}

impl Deref for NsSplitHeadGuard<'_> {
    type Target = Interp;
    #[inline]
    fn deref(&self) -> &Interp {
        self.interp
    }
}

impl DerefMut for NsSplitHeadGuard<'_> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Interp {
        self.interp
    }
}

impl Drop for NsSplitHeadGuard<'_> {
    fn drop(&mut self) {
        self.interp.ns_split_head = self.saved.take();
    }
}
