use super::page_table::{CodeAddr, PageId, PageKind};
use super::Interp;
use crate::value::Value;

pub const INVALID_FRAME: u32 = u32::MAX;

pub const NO_HANDLER: u32 = u32::MAX;

/// Growable operand frame flag in [`FrameDesc::flags`] / [`FrameHeader::flags`]:
/// the frame reserves only its local slots; operands grow on demand at the
/// stack top up to `FrameStack::max_words`.
pub const FRAME_FLAG_GROWABLE: u16 = 1;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FrameDesc {
    pub params: u16,
    pub locals: u16,
    pub max_stack: u16,
    pub flags: u16,
    pub handler_pc: u32,
    pub debug_id: u32,
}

impl FrameDesc {
    #[inline]
    pub const fn new(params: u16, locals: u16, max_stack: u16) -> Self {
        Self {
            params,
            locals,
            max_stack,
            flags: 0,
            handler_pc: NO_HANDLER,
            debug_id: 0,
        }
    }

    #[inline]
    pub const fn with_handler(mut self, handler_pc: u32) -> Self {
        self.handler_pc = handler_pc;
        self
    }

    #[inline]
    pub const fn with_debug(mut self, debug_id: u32) -> Self {
        self.debug_id = debug_id;
        self
    }

    #[inline]
    pub const fn frame_words(self) -> usize {
        self.locals as usize + self.max_stack as usize
    }

    #[inline]
    pub const fn is_growable(self) -> bool {
        self.flags & FRAME_FLAG_GROWABLE != 0
    }

    /// A frame that reserves only locals and grows operands dynamically.
    #[inline]
    pub const fn growable(params: u16, locals: u16, flags: u16) -> Self {
        Self {
            params,
            locals,
            max_stack: 0,
            flags: flags | FRAME_FLAG_GROWABLE,
            handler_pc: NO_HANDLER,
            debug_id: 0,
        }
    }

    #[inline]
    pub const fn is_valid(self) -> bool {
        self.params <= self.locals
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameHeader {
    pub fp: u32,
    pub sp: u32,
    pub caller_fp: u32,
    pub pc: CodeAddr,
    pub return_pc: CodeAddr,
    pub ns: u32,
    pub flags: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameStackError {
    InvalidDesc,
    Overflow,
    Underflow,
    Empty,
    Bounds,
}

#[derive(Debug, Clone, Default)]
pub struct FrameRegisters {
    pub result: Option<Value>,
    pub error: Option<FrameError>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameError {
    pub code: i32,
    pub message: String,
}

pub struct FrameStack {
    words: Vec<Value>,
    frames: Vec<FrameHeader>,
    descs: Vec<FrameDesc>,
    regs: Vec<FrameRegisters>,
    max_words: usize,
    /// Active Tcl call frames. This is the page-owned storage behind
    /// `Interp.frames`; the interpreter's `FrameList` is a view into it.
    call_frames: Vec<Box<super::CallFrame>>,
}

impl Default for FrameStack {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameStack {
    pub const DEFAULT_MAX_WORDS: usize = 1 << 20;

    #[inline]
    pub fn new() -> Self {
        Self::with_limit(Self::DEFAULT_MAX_WORDS)
    }

    #[inline]
    pub fn with_limit(max_words: usize) -> Self {
        Self {
            words: Vec::new(),
            frames: Vec::new(),
            descs: Vec::new(),
            regs: Vec::new(),
            max_words,
            call_frames: Vec::new(),
        }
    }

    #[inline]
    pub fn max_words(&self) -> usize {
        self.max_words
    }

    #[inline]
    pub fn depth(&self) -> usize {
        self.frames.len()
    }

    #[inline]
    pub fn call_frames(&self) -> &Vec<Box<super::CallFrame>> {
        &self.call_frames
    }

    #[inline]
    pub fn call_frames_mut(&mut self) -> &mut Vec<Box<super::CallFrame>> {
        &mut self.call_frames
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    #[inline]
    pub fn words_len(&self) -> usize {
        self.words.len()
    }

    #[inline]
    pub fn current(&self) -> Option<&FrameHeader> {
        self.frames.last()
    }

    #[inline]
    pub fn current_desc(&self) -> Option<FrameDesc> {
        self.descs.last().copied()
    }

    #[inline]
    pub fn frames(&self) -> &[FrameHeader] {
        &self.frames
    }

    pub fn push_frame(
        &mut self,
        desc: FrameDesc,
        pc: CodeAddr,
        ns: u32,
        flags: u16,
    ) -> Result<FrameHeader, FrameStackError> {
        if !desc.is_valid() {
            return Err(FrameStackError::InvalidDesc);
        }
        let fp = u32::try_from(self.words.len()).map_err(|_| FrameStackError::Overflow)?;
        let sp = fp
            .checked_add(u32::from(desc.locals))
            .ok_or(FrameStackError::Overflow)?;
        let reserved = if desc.is_growable() {
            desc.locals as usize
        } else {
            desc.frame_words()
        };
        let end = self
            .words
            .len()
            .checked_add(reserved)
            .ok_or(FrameStackError::Overflow)?;
        if end > self.max_words {
            return Err(FrameStackError::Overflow);
        }
        u32::try_from(end).map_err(|_| FrameStackError::Overflow)?;
        let caller = self.frames.last();
        let caller_fp = caller.map(|frame| frame.fp).unwrap_or(INVALID_FRAME);
        let return_pc = caller.map(|frame| frame.pc).unwrap_or(CodeAddr::INVALID);
        let header = FrameHeader {
            fp,
            sp,
            caller_fp,
            pc,
            return_pc,
            ns,
            flags: flags | desc.flags,
        };
        self.words.resize(end, Value::unset());
        self.frames.push(header);
        self.descs.push(desc);
        self.regs.push(FrameRegisters::default());
        Ok(header)
    }

    pub fn push_call(
        &mut self,
        desc: FrameDesc,
        pc: CodeAddr,
        ns: u32,
        flags: u16,
        params: &[Value],
    ) -> Result<FrameHeader, FrameStackError> {
        if params.len() > desc.params as usize {
            return Err(FrameStackError::Bounds);
        }
        let header = self.push_frame(desc, pc, ns, flags)?;
        let fp = header.fp as usize;
        for (i, value) in params.iter().enumerate() {
            self.words[fp + i] = value.clone();
        }
        Ok(header)
    }

    pub fn pop_frame(&mut self) -> Result<FrameHeader, FrameStackError> {
        let header = self.frames.pop().ok_or(FrameStackError::Empty)?;
        self.descs.pop();
        self.regs.pop();
        self.words.truncate(header.fp as usize);
        Ok(header)
    }

    #[inline]
    pub fn caller(&self) -> Option<&FrameHeader> {
        let n = self.frames.len();
        (n >= 2).then(|| &self.frames[n - 2])
    }

    #[inline]
    pub fn frame_at(&self, depth: usize) -> Option<&FrameHeader> {
        self.frames.get(depth)
    }

    #[inline]
    pub fn desc_at(&self, depth: usize) -> Option<FrameDesc> {
        self.descs.get(depth).copied()
    }

    pub fn locals_at(&self, depth: usize) -> Option<&[Value]> {
        let desc = self.descs.get(depth)?;
        let frame = self.frames.get(depth)?;
        let start = frame.fp as usize;
        let end = start.checked_add(desc.locals as usize)?;
        self.words.get(start..end)
    }

    pub fn local_at(&self, depth: usize, index: usize) -> Option<&Value> {
        let desc = self.descs.get(depth)?;
        if index >= desc.locals as usize {
            return None;
        }
        let frame = self.frames.get(depth)?;
        self.words.get(frame.fp as usize + index)
    }

    pub fn local_at_mut(&mut self, depth: usize, index: usize) -> Option<&mut Value> {
        let desc = self.descs.get(depth)?;
        if index >= desc.locals as usize {
            return None;
        }
        let frame = self.frames.get(depth)?;
        self.words.get_mut(frame.fp as usize + index)
    }

    pub fn operands_at(&self, depth: usize) -> Option<&[Value]> {
        let desc = self.descs.get(depth)?;
        let frame = self.frames.get(depth)?;
        let base = (frame.fp as usize).checked_add(desc.locals as usize)?;
        let end = frame.sp as usize;
        if end < base || end > self.words.len() {
            return None;
        }
        if !desc.is_growable() && end > base.checked_add(desc.max_stack as usize)? {
            return None;
        }
        self.words.get(base..end)
    }

    #[inline]
    pub fn result(&self) -> Option<&Value> {
        self.regs.last()?.result.as_ref()
    }

    #[inline]
    pub fn set_result(&mut self, value: Value) -> Result<(), FrameStackError> {
        let regs = self.regs.last_mut().ok_or(FrameStackError::Empty)?;
        regs.result = Some(value);
        Ok(())
    }

    #[inline]
    pub fn take_result(&mut self) -> Option<Value> {
        self.regs.last_mut()?.result.take()
    }

    #[inline]
    pub fn error(&self) -> Option<&FrameError> {
        self.regs.last()?.error.as_ref()
    }

    #[inline]
    pub fn set_error(
        &mut self,
        code: i32,
        message: impl Into<String>,
    ) -> Result<(), FrameStackError> {
        let regs = self.regs.last_mut().ok_or(FrameStackError::Empty)?;
        regs.error = Some(FrameError {
            code,
            message: message.into(),
        });
        Ok(())
    }

    #[inline]
    pub fn take_error(&mut self) -> Option<FrameError> {
        self.regs.last_mut()?.error.take()
    }

    pub fn param_window(&self) -> Option<&[Value]> {
        let desc = self.descs.last()?;
        let frame = self.frames.last()?;
        let start = frame.fp as usize;
        let end = start + desc.params as usize;
        self.words.get(start..end)
    }

    pub fn set_param(&mut self, index: usize, value: Value) -> Result<(), FrameStackError> {
        let desc = self.descs.last().copied().ok_or(FrameStackError::Empty)?;
        if index >= desc.params as usize {
            return Err(FrameStackError::Bounds);
        }
        let frame = self.frames.last().copied().ok_or(FrameStackError::Empty)?;
        let slot = self
            .words
            .get_mut(frame.fp as usize + index)
            .ok_or(FrameStackError::Bounds)?;
        *slot = value;
        Ok(())
    }

    /// Pop the current frame and hand its return value to the caller's
    /// operand window.  Capacity is checked before the frame is removed, so
    /// an overflow leaves the stack unchanged.
    pub fn return_frame(&mut self, value: Value) -> Result<(), FrameStackError> {
        if self.frames.len() < 2 {
            return Err(FrameStackError::Empty);
        }
        let caller_idx = self.frames.len() - 2;
        let caller = self.frames[caller_idx];
        let caller_desc = self.descs[caller_idx];
        let base = caller.fp as usize + caller_desc.locals as usize;
        if caller_desc.is_growable() {
            if caller.sp as usize >= self.max_words {
                return Err(FrameStackError::Overflow);
            }
        } else {
            let limit = base + caller_desc.max_stack as usize;
            if caller.sp as usize >= limit {
                return Err(FrameStackError::Overflow);
            }
        }
        let header = self.pop_frame()?;
        debug_assert_eq!(header.fp as usize, self.words.len());
        if caller_desc.is_growable() {
            if self.words.len() != caller.sp as usize {
                return Err(FrameStackError::Bounds);
            }
            self.words.push(value);
        } else {
            let slot = self
                .words
                .get_mut(caller.sp as usize)
                .ok_or(FrameStackError::Bounds)?;
            *slot = value;
        }
        self.frames[caller_idx].sp += 1;
        Ok(())
    }

    #[inline]
    pub fn set_pc(&mut self, pc: CodeAddr) -> Result<(), FrameStackError> {
        let frame = self.frames.last_mut().ok_or(FrameStackError::Empty)?;
        frame.pc = pc;
        Ok(())
    }

    #[inline]
    pub fn return_pc(&self) -> Option<CodeAddr> {
        self.frames.last().map(|frame| frame.return_pc)
    }

    #[inline]
    pub fn set_return_pc(&mut self, pc: CodeAddr) -> Result<(), FrameStackError> {
        let frame = self.frames.last_mut().ok_or(FrameStackError::Empty)?;
        frame.return_pc = pc;
        Ok(())
    }

    #[inline]
    pub fn local(&self, index: usize) -> Option<&Value> {
        let desc = self.descs.last()?;
        if index >= desc.locals as usize {
            return None;
        }
        let frame = self.frames.last()?;
        self.words.get(frame.fp as usize + index)
    }

    pub fn set_local(&mut self, index: usize, value: Value) -> Result<(), FrameStackError> {
        let desc = self.descs.last().copied().ok_or(FrameStackError::Empty)?;
        if index >= desc.locals as usize {
            return Err(FrameStackError::Bounds);
        }
        let frame = self.frames.last().copied().ok_or(FrameStackError::Empty)?;
        let slot = self
            .words
            .get_mut(frame.fp as usize + index)
            .ok_or(FrameStackError::Bounds)?;
        *slot = value;
        Ok(())
    }

    pub fn push_operand(&mut self, value: Value) -> Result<(), FrameStackError> {
        let desc = self.descs.last().copied().ok_or(FrameStackError::Empty)?;
        let frame = self.frames.last().copied().ok_or(FrameStackError::Empty)?;
        let base = frame.fp as usize + desc.locals as usize;
        if desc.is_growable() {
            if frame.sp as usize != self.words.len() || self.words.len() >= self.max_words {
                return Err(FrameStackError::Overflow);
            }
            self.words.push(value);
            if let Some(top) = self.frames.last_mut() {
                top.sp += 1;
            }
            return Ok(());
        }
        let limit = base + desc.max_stack as usize;
        if frame.sp as usize >= limit {
            return Err(FrameStackError::Overflow);
        }
        let slot = self
            .words
            .get_mut(frame.sp as usize)
            .ok_or(FrameStackError::Bounds)?;
        *slot = value;
        if let Some(top) = self.frames.last_mut() {
            top.sp += 1;
        }
        Ok(())
    }

    pub fn pop_operand(&mut self) -> Result<Value, FrameStackError> {
        let desc = self.descs.last().copied().ok_or(FrameStackError::Empty)?;
        let frame = self.frames.last_mut().ok_or(FrameStackError::Empty)?;
        let base = frame.fp as usize + desc.locals as usize;
        if frame.sp as usize <= base {
            return Err(FrameStackError::Underflow);
        }
        frame.sp -= 1;
        if desc.is_growable() {
            if self.words.len() != frame.sp as usize + 1 {
                return Err(FrameStackError::Bounds);
            }
            return self.words.pop().ok_or(FrameStackError::Bounds);
        }
        let slot = self
            .words
            .get_mut(frame.sp as usize)
            .ok_or(FrameStackError::Bounds)?;
        Ok(std::mem::replace(slot, Value::unset()))
    }

    pub fn tailcall_frame(
        &mut self,
        desc: FrameDesc,
        pc: CodeAddr,
        ns: u32,
        flags: u16,
    ) -> Result<FrameHeader, FrameStackError> {
        if !desc.is_valid() {
            return Err(FrameStackError::InvalidDesc);
        }
        let (fp, caller_fp, return_pc) = {
            let frame = self.frames.last().ok_or(FrameStackError::Empty)?;
            (frame.fp, frame.caller_fp, frame.return_pc)
        };
        let sp = fp
            .checked_add(u32::from(desc.locals))
            .ok_or(FrameStackError::Overflow)?;
        let reserved = if desc.is_growable() {
            desc.locals as usize
        } else {
            desc.frame_words()
        };
        let end = (fp as usize)
            .checked_add(reserved)
            .ok_or(FrameStackError::Overflow)?;
        if end > self.max_words {
            return Err(FrameStackError::Overflow);
        }
        u32::try_from(end).map_err(|_| FrameStackError::Overflow)?;
        let header = FrameHeader {
            fp,
            sp,
            caller_fp,
            pc,
            return_pc,
            ns,
            flags: flags | desc.flags,
        };
        self.words.truncate(fp as usize);
        self.words.resize(end, Value::unset());
        if let Some(top) = self.frames.last_mut() {
            *top = header;
        }
        if let Some(top) = self.descs.last_mut() {
            *top = desc;
        }
        if let Some(regs) = self.regs.last_mut() {
            *regs = FrameRegisters::default();
        }
        Ok(header)
    }

    pub fn unwind_to(&mut self, depth: usize) -> Result<Vec<FrameHeader>, FrameStackError> {
        if depth > self.frames.len() {
            return Err(FrameStackError::Bounds);
        }
        let mut popped = Vec::with_capacity(self.frames.len() - depth);
        while self.frames.len() > depth {
            popped.push(self.pop_frame()?);
        }
        Ok(popped)
    }

    #[inline]
    pub fn snapshot(&self) -> FrameStack {
        FrameStack {
            words: self.words.clone(),
            frames: self.frames.clone(),
            descs: self.descs.clone(),
            regs: self.regs.clone(),
            max_words: self.max_words,
            call_frames: Vec::new(),
        }
    }

    pub fn restore(&mut self, snapshot: &FrameStack) -> Result<(), FrameStackError> {
        if snapshot.words.len() > self.max_words {
            return Err(FrameStackError::Overflow);
        }
        self.words.clear();
        self.words.extend_from_slice(&snapshot.words);
        self.frames.clear();
        self.frames.extend_from_slice(&snapshot.frames);
        self.descs.clear();
        self.descs.extend_from_slice(&snapshot.descs);
        self.regs.clear();
        self.regs.extend_from_slice(&snapshot.regs);
        Ok(())
    }
}

impl Interp {
    #[inline]
    pub fn frame_stack_page(&self) -> Option<PageId> {
        self.frame_stack_page
    }

    /// 确保当前解释器拥有帧栈页并返回句柄（首次调用懒分配）。
    pub fn ensure_frame_stack_page(&mut self) -> PageId {
        if let Some(page) = self.frame_stack_page {
            return page;
        }
        let page = self
            .pages
            .alloc_typed_page_id(PageKind::Stack, FrameStack::new());
        self.frame_stack_page = Some(page);
        let ptr = self
            .pages
            .typed_mut_by_id::<FrameStack>(page)
            .map(|fs| fs.call_frames_mut() as *mut Vec<Box<super::CallFrame>>)
            .expect("new frame stack page payload");
        self.frames = super::FrameList::new(ptr);
        page
    }

    pub fn with_frame_stack<R>(&self, f: impl FnOnce(&FrameStack) -> R) -> Option<R> {
        let page = self.frame_stack_page?;
        self.pages.typed_by_id::<FrameStack>(page).map(f)
    }

    pub fn with_frame_stack_mut<R>(&mut self, f: impl FnOnce(&mut FrameStack) -> R) -> Option<R> {
        let page = self.ensure_frame_stack_page();
        self.pages.typed_mut_by_id::<FrameStack>(page).map(f)
    }

    /// Keep the FrameStack header chain aligned with the active call-frame
    /// list. Called at call push/pop and coroutine frame take/restore; the
    /// frame bodies use growable descriptors until VmState operands are
    /// attached to them.
    pub fn sync_frame_stack_depth(&mut self) {
        let want = self.frames.len();
        let have = self.with_frame_stack(|s| s.depth()).unwrap_or(0);
        if want > have {
            let additions: Vec<(FrameDesc, CodeAddr)> = self.frames[have..]
                .iter()
                .map(|f| {
                    let locals = f.slots.len().min(u16::MAX as usize) as u16;
                    (
                        FrameDesc::growable(0, locals, FRAME_FLAG_GROWABLE),
                        f.compiled.unwrap_or(CodeAddr::INVALID),
                    )
                })
                .collect();
            self.with_frame_stack_mut(|s| {
                for (desc, pc) in additions {
                    let _ = s.push_frame(desc, pc, 0, 0);
                }
            });
        } else if have > want {
            self.with_frame_stack_mut(|s| {
                for _ in want..have {
                    let _ = s.pop_frame();
                }
            });
        }
    }

    /// 回收帧栈页（retire → release → recycle）；返回是否持有过该页。
    pub fn release_frame_stack_page(&mut self) -> bool {
        let Some(page) = self.frame_stack_page.take() else {
            return false;
        };
        let page_no = page.page_no();
        let retired = self.pages.retire_page(page_no);
        self.pages.release_retired(page_no);
        self.pages.recycle_released(page_no);
        self.frames = super::FrameList::default();
        retired
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interp::page_table::{PageKind, PageTable};

    #[test]
    fn push_pop_tracks_frame_links_and_locals() {
        let mut stack = FrameStack::new();
        let pc0 = CodeAddr::new(1, 0);
        let pc1 = CodeAddr::new(2, 0);
        let outer = stack
            .push_frame(FrameDesc::new(1, 2, 2), pc0, 7, 1)
            .unwrap();
        assert_eq!(outer.fp, 0);
        assert_eq!(outer.sp, 2);
        assert_eq!(outer.caller_fp, INVALID_FRAME);
        assert_eq!(stack.depth(), 1);
        stack.set_local(1, Value::from_int(42)).unwrap();
        assert_eq!(stack.local(1).and_then(Value::as_int), Some(42));
        stack.set_pc(pc1).unwrap();
        assert_eq!(stack.current().unwrap().pc, pc1);

        let inner = stack
            .push_frame(FrameDesc::new(0, 1, 1), pc1, 9, 2)
            .unwrap();
        assert_eq!(inner.fp, 4);
        assert_eq!(inner.sp, 5);
        assert_eq!(inner.caller_fp, outer.fp);
        assert!(stack.local(0).is_some());

        assert_eq!(stack.pop_frame().unwrap(), inner);
        assert_eq!(stack.depth(), 1);
        assert_eq!(stack.words_len(), 4);
        assert_eq!(stack.current().unwrap().sp, 2);
        assert_eq!(stack.pop_frame().unwrap(), FrameHeader { pc: pc1, ..outer });
        assert!(stack.is_empty());
        assert_eq!(stack.words_len(), 0);
        assert_eq!(stack.pop_frame(), Err(FrameStackError::Empty));
    }

    #[test]
    fn frame_header_return_pc_tracks_call_and_tailcall() {
        let mut stack = FrameStack::new();
        let pc0 = CodeAddr::new(1, 0);
        let pc1 = CodeAddr::new(1, 4);
        let pc2 = CodeAddr::new(2, 0);
        stack
            .push_frame(FrameDesc::new(0, 1, 1), pc0, 1, 0)
            .unwrap();
        assert_eq!(stack.return_pc(), Some(CodeAddr::INVALID));
        stack.set_pc(pc1).unwrap();
        stack
            .push_frame(FrameDesc::new(0, 1, 1), pc2, 2, 0)
            .unwrap();
        assert_eq!(stack.return_pc(), Some(pc1));
        let pc3 = CodeAddr::new(2, 8);
        stack
            .tailcall_frame(FrameDesc::new(0, 1, 1), pc3, 3, 0)
            .unwrap();
        assert_eq!(stack.return_pc(), Some(pc1));
        stack.set_return_pc(pc0).unwrap();
        assert_eq!(stack.return_pc(), Some(pc0));
        stack.pop_frame().unwrap();
        assert_eq!(stack.return_pc(), Some(CodeAddr::INVALID));
    }

    #[test]
    fn operands_are_bounded_by_frame_desc() {
        let mut stack = FrameStack::new();
        stack
            .push_frame(FrameDesc::new(0, 1, 2), CodeAddr::new(1, 0), 0, 0)
            .unwrap();
        stack.push_operand(Value::from_int(1)).unwrap();
        stack.push_operand(Value::from_int(2)).unwrap();
        assert_eq!(
            stack.push_operand(Value::from_int(3)),
            Err(FrameStackError::Overflow)
        );
        assert_eq!(stack.pop_operand().unwrap().as_int(), Some(2));
        assert_eq!(stack.pop_operand().unwrap().as_int(), Some(1));
        assert!(matches!(
            stack.pop_operand(),
            Err(FrameStackError::Underflow)
        ));
    }

    #[test]
    fn push_rejects_invalid_desc_and_over_limit() {
        let mut stack = FrameStack::with_limit(4);
        assert_eq!(
            stack.push_frame(FrameDesc::new(3, 2, 1), CodeAddr::new(1, 0), 0, 0),
            Err(FrameStackError::InvalidDesc)
        );
        stack
            .push_frame(FrameDesc::new(0, 1, 1), CodeAddr::new(1, 0), 0, 0)
            .unwrap();
        assert_eq!(
            stack.push_frame(FrameDesc::new(0, 2, 1), CodeAddr::new(2, 0), 1, 0),
            Err(FrameStackError::Overflow)
        );
        assert_eq!(stack.depth(), 1);
        assert_eq!(stack.words_len(), 2);
    }

    #[test]
    fn snapshot_restore_preserves_nested_frames() {
        let mut stack = FrameStack::new();
        stack
            .push_frame(FrameDesc::new(1, 1, 1), CodeAddr::new(1, 0), 3, 0)
            .unwrap();
        stack
            .push_frame(FrameDesc::new(0, 1, 1), CodeAddr::new(2, 0), 4, 0)
            .unwrap();
        stack.push_operand(Value::from_int(9)).unwrap();
        let snap = stack.snapshot();

        assert!(stack.pop_frame().is_ok());
        assert_eq!(stack.depth(), 1);
        stack.restore(&snap).unwrap();
        assert_eq!(stack.depth(), 2);
        assert_eq!(stack.pop_operand().unwrap().as_int(), Some(9));
        assert_eq!(stack.current().unwrap().pc, CodeAddr::new(2, 0));
        assert_eq!(stack.pop_frame().unwrap().caller_fp, 0);
        assert_eq!(stack.pop_frame().unwrap().fp, 0);
    }

    #[test]
    fn tailcall_reuses_frame_slot_and_preserves_caller() {
        let mut stack = FrameStack::new();
        let outer = stack
            .push_frame(FrameDesc::new(1, 2, 2), CodeAddr::new(1, 0), 1, 0)
            .unwrap();
        stack
            .push_frame(FrameDesc::new(1, 1, 2), CodeAddr::new(2, 0), 2, 0)
            .unwrap();
        stack.push_operand(Value::from_int(5)).unwrap();
        let new_pc = CodeAddr::new(3, 0);
        let tail = stack
            .tailcall_frame(FrameDesc::new(0, 2, 1), new_pc, 8, 1)
            .unwrap();
        assert_eq!(tail.fp, outer.fp + 4);
        assert_eq!(tail.caller_fp, outer.fp);
        assert_eq!(tail.sp, tail.fp + 2);
        assert_eq!(tail.pc, new_pc);
        assert_eq!(stack.depth(), 2);
        assert!(matches!(
            stack.pop_operand(),
            Err(FrameStackError::Underflow)
        ));
        stack.push_operand(Value::from_int(7)).unwrap();
        assert_eq!(stack.pop_operand().unwrap().as_int(), Some(7));
        assert_eq!(stack.pop_frame().unwrap(), tail);
        assert_eq!(stack.pop_frame().unwrap(), outer);
        assert!(matches!(
            stack.tailcall_frame(FrameDesc::new(0, 1, 0), new_pc, 0, 0),
            Err(FrameStackError::Empty)
        ));
    }

    #[test]
    fn unwind_to_restores_depth_and_rejects_overshoot() {
        let mut stack = FrameStack::new();
        stack
            .push_frame(FrameDesc::new(0, 1, 1), CodeAddr::new(1, 0), 0, 0)
            .unwrap();
        stack
            .push_frame(FrameDesc::new(0, 2, 1), CodeAddr::new(2, 0), 0, 0)
            .unwrap();
        stack
            .push_frame(FrameDesc::new(0, 1, 1), CodeAddr::new(3, 0), 0, 0)
            .unwrap();
        assert!(matches!(stack.unwind_to(4), Err(FrameStackError::Bounds)));
        assert_eq!(stack.depth(), 3);
        let popped = stack.unwind_to(1).unwrap();
        assert_eq!(popped.len(), 2);
        assert_eq!(popped[0].pc, CodeAddr::new(3, 0));
        assert_eq!(popped[1].pc, CodeAddr::new(2, 0));
        assert_eq!(stack.depth(), 1);
        assert_eq!(stack.words_len(), 2);
        assert_eq!(stack.current().unwrap().pc, CodeAddr::new(1, 0));
        assert!(stack.unwind_to(0).unwrap().len() == 1);
        assert!(stack.is_empty());
    }

    #[test]
    fn push_call_binds_params_into_local_window() {
        let mut stack = FrameStack::new();
        let header = stack
            .push_call(
                FrameDesc::new(2, 3, 1),
                CodeAddr::new(1, 0),
                0,
                0,
                &[Value::from_int(10), Value::from_int(20)],
            )
            .unwrap();
        assert_eq!(header.fp, 0);
        assert_eq!(header.sp, 3);
        assert_eq!(stack.param_window().unwrap().len(), 2);
        assert_eq!(stack.param_window().unwrap()[0].as_int(), Some(10));
        assert_eq!(stack.local(1).and_then(Value::as_int), Some(20));
        assert_eq!(stack.local(2).unwrap().is_unset(), true);
        stack.set_param(1, Value::from_int(21)).unwrap();
        assert_eq!(stack.local(1).and_then(Value::as_int), Some(21));
        assert_eq!(
            stack.set_param(2, Value::from_int(0)),
            Err(FrameStackError::Bounds)
        );
        assert_eq!(
            stack.push_call(
                FrameDesc::new(1, 1, 0),
                CodeAddr::new(2, 0),
                0,
                0,
                &[Value::from_int(1), Value::from_int(2)],
            ),
            Err(FrameStackError::Bounds)
        );
    }

    #[test]
    fn depth_indexed_locals_and_operands_views() {
        let mut stack = FrameStack::new();
        stack
            .push_call(
                FrameDesc::new(1, 2, 2),
                CodeAddr::new(1, 0),
                0,
                0,
                &[Value::from_str("outer")],
            )
            .unwrap();
        stack.push_operand(Value::from_int(1)).unwrap();
        stack.push_operand(Value::from_int(2)).unwrap();
        stack
            .push_call(
                FrameDesc::new(1, 1, 1),
                CodeAddr::new(2, 0),
                0,
                0,
                &[Value::from_str("inner")],
            )
            .unwrap();
        assert_eq!(stack.desc_at(0).unwrap().locals, 2);
        assert_eq!(stack.locals_at(0).unwrap()[0].as_str(), "outer");
        assert_eq!(stack.local_at(0, 1).unwrap().is_unset(), true);
        assert_eq!(stack.local_at(1, 0).unwrap().as_str(), "inner");
        assert!(stack.local_at(1, 1).is_none());
        let ops: Vec<i64> = stack
            .operands_at(0)
            .unwrap()
            .iter()
            .map(|v| v.as_int().unwrap())
            .collect();
        assert_eq!(ops, vec![1, 2]);
        assert!(stack.operands_at(1).unwrap().is_empty());
        *stack.local_at_mut(0, 1).unwrap() = Value::from_str("filled");
        assert_eq!(stack.local_at(0, 1).unwrap().as_str(), "filled");
        assert!(stack.local_at_mut(1, 1).is_none());
        assert!(stack.desc_at(2).is_none());
    }

    #[test]
    fn frame_registers_and_desc_metadata_follow_frame_lifetime() {
        let mut stack = FrameStack::new();
        let desc = FrameDesc::new(1, 2, 1).with_handler(7).with_debug(3);
        stack
            .push_call(desc, CodeAddr::new(1, 0), 0, 0, &[Value::from_int(1)])
            .unwrap();
        assert_eq!(stack.desc_at(0).unwrap().handler_pc, 7);
        assert_eq!(stack.desc_at(0).unwrap().debug_id, 3);
        assert!(stack.result().is_none());
        stack.set_result(Value::from_int(9)).unwrap();
        assert_eq!(stack.result().and_then(Value::as_int), Some(9));
        stack.set_error(1, "boom").unwrap();
        assert_eq!(stack.error().unwrap().message, "boom");
        let snap = stack.snapshot();
        stack.pop_frame().unwrap();
        stack.restore(&snap).unwrap();
        assert_eq!(stack.take_result().and_then(|v| v.as_int()), Some(9));
        assert_eq!(stack.take_error().unwrap().code, 1);
        assert!(stack.take_result().is_none());
        stack
            .push_frame(FrameDesc::new(0, 1, 0), CodeAddr::new(2, 0), 0, 0)
            .unwrap();
        assert!(stack.result().is_none());
        assert!(stack.error().is_none());
    }

    #[test]
    fn return_frame_delivers_value_to_caller_operand_window() {
        let mut stack = FrameStack::new();
        stack
            .push_call(
                FrameDesc::new(1, 1, 2),
                CodeAddr::new(1, 0),
                0,
                0,
                &[Value::from_str("arg")],
            )
            .unwrap();
        let inner = stack
            .push_call(
                FrameDesc::new(1, 2, 1),
                CodeAddr::new(2, 0),
                0,
                0,
                &[Value::from_str("x")],
            )
            .unwrap();
        assert_eq!(stack.caller().unwrap().fp, 0);
        assert_eq!(stack.frame_at(1).unwrap().fp, inner.fp);
        stack.return_frame(Value::from_int(7)).unwrap();
        assert_eq!(stack.depth(), 1);
        assert_eq!(stack.pop_operand().unwrap().as_int(), Some(7));
        assert_eq!(
            stack.return_frame(Value::empty()),
            Err(FrameStackError::Empty)
        );
    }

    #[test]
    fn return_frame_overflow_keeps_callee_frame() {
        let mut stack = FrameStack::new();
        stack
            .push_frame(FrameDesc::new(0, 1, 0), CodeAddr::new(1, 0), 0, 0)
            .unwrap();
        stack
            .push_frame(FrameDesc::new(0, 1, 0), CodeAddr::new(2, 0), 0, 0)
            .unwrap();
        assert_eq!(
            stack.return_frame(Value::from_int(1)),
            Err(FrameStackError::Overflow)
        );
        assert_eq!(stack.depth(), 2);
    }

    #[test]
    fn cmd_frames_use_unified_stack_page() {
        let mut interp = Interp::new();
        assert_eq!(interp.cmd_frame_count(), 0);
        interp.push_cmd_frame(crate::interp::tip280::CmdFrameKind::Eval, None, 1);
        interp.push_cmd_frame(crate::interp::tip280::CmdFrameKind::Eval, None, 2);
        assert_eq!(interp.cmd_frame_count(), 2);
        let page = interp.cmd_frames_page.expect("cmd frame page allocated");
        assert!(interp
            .pages
            .typed_by_id::<Vec<crate::interp::tip280::CmdFrame>>(page)
            .is_some());
        let saved = interp.cmd_frames_take();
        assert_eq!(interp.cmd_frame_count(), 0);
        interp.cmd_frames_restore(saved);
        assert_eq!(interp.cmd_frame_count(), 2);
        let drained = interp.cmd_frames_drain_above(1);
        assert_eq!(drained.len(), 1);
        assert_eq!(drained[0].base_line, 2);
        assert_eq!(interp.cmd_frame_count(), 1);
        assert_eq!(interp.cmd_frame_pop().map(|f| f.base_line), Some(1));
        assert!(interp.cmd_frames_is_empty());
    }

    #[test]
    fn namespace_eval_frames_use_unified_stack_page() {
        let mut interp = Interp::new();
        assert_eq!(interp.ns_frame_count(), 0);
        interp.ns_push_frame(
            "::a".to_string(),
            7,
            "namespace eval a {}".to_string(),
            "call a".to_string(),
        );
        interp.ns_push_frame(
            "::a::b".to_string(),
            8,
            "namespace eval b {}".to_string(),
            "call b".to_string(),
        );
        let page = interp.ns.ns_frames_page.expect("ns frame page allocated");
        assert!(interp
            .pages
            .typed_by_id::<Vec<crate::interp::components::NsEvalFrame>>(page)
            .is_some());
        assert_eq!(interp.ns_frame_count(), 2);
        let saved = interp.ns_take_frames();
        assert_eq!(interp.ns_frame_count(), 0);
        interp.ns_restore_frames(saved);
        assert_eq!(interp.ns_frame_count(), 2);
        let split = interp.ns_split_off_frames(1);
        assert_eq!(split.len(), 1);
        assert_eq!(split[0].namespace, "::a::b");
        interp.ns_extend_frames(split);
        assert_eq!(interp.ns_pop_frame().map(|f| f.frame_id), Some(8));
        assert_eq!(
            interp.ns_last_frame().map(|f| f.namespace.as_str()),
            Some("::a")
        );
    }

    #[test]
    fn active_call_frames_update_frame_stack_headers() {
        let mut interp = Interp::new();
        assert_eq!(interp.with_frame_stack(|s| s.depth()), Some(0));
        interp
            .frames
            .push(Box::new(super::super::CallFrame::default()));
        interp.sync_frame_stack_depth();
        assert_eq!(interp.with_frame_stack(|s| s.depth()), Some(1));
        interp.with_frame_stack_mut(|s| {
            assert_eq!(s.current_desc().unwrap().params, 0);
            assert!(s.current_desc().unwrap().is_growable());
        });
        interp.frames.pop();
        interp.sync_frame_stack_depth();
        assert_eq!(interp.with_frame_stack(|s| s.depth()), Some(0));
    }

    #[test]
    fn interp_frame_stack_page_binds_active_frames() {
        let mut interp = Interp::new();
        let initial = interp
            .frame_stack_page()
            .expect("active frames bind a stack page");
        assert_eq!(
            interp.pages.page_kind(initial.page_no()),
            Some(PageKind::Stack)
        );
        assert_eq!(interp.with_frame_stack(|s| s.depth()), Some(0));
        interp
            .with_frame_stack_mut(|stack| {
                stack
                    .push_frame(FrameDesc::new(0, 1, 1), CodeAddr::new(1, 0), 0, 0)
                    .unwrap();
            })
            .unwrap();
        assert_eq!(interp.with_frame_stack(|s| s.depth()), Some(1));
        let page = interp.frame_stack_page().unwrap();
        assert_eq!(
            interp.pages.page_kind(page.page_no()),
            Some(PageKind::Stack)
        );
        assert!(interp.release_frame_stack_page());
        assert!(interp.frame_stack_page().is_none());
        interp
            .with_frame_stack_mut(|stack| assert_eq!(stack.depth(), 0))
            .unwrap();
    }

    #[test]
    fn stack_pages_use_the_unified_page_table() {
        let mut pages = PageTable::default();
        let page_no = pages.alloc_typed_page(PageKind::Stack, FrameStack::new());
        assert_eq!(pages.page_kind(page_no), Some(PageKind::Stack));
        let stack = pages.typed_mut::<FrameStack>(page_no).unwrap();
        stack
            .push_frame(FrameDesc::new(0, 1, 1), CodeAddr::new(1, 0), 0, 0)
            .unwrap();
        assert_eq!(pages.typed::<FrameStack>(page_no).unwrap().depth(), 1);
        assert!(pages.retire_page(page_no));
    }
}

#[cfg(test)]
mod growable_tests {
    use super::*;

    #[test]
    fn growable_frames_grow_operands_and_deliver_return_value() {
        let pc0 = CodeAddr::new(1, 0);
        let pc1 = CodeAddr::new(1, 4);
        let mut stack = FrameStack::with_limit(64);
        let outer = stack
            .push_frame(FrameDesc::growable(0, 1, 0), pc0, 1, 0)
            .unwrap();
        assert_eq!((outer.fp, outer.sp), (0, 1));
        assert_eq!(stack.words_len(), 1);
        stack.set_local(0, Value::from_int(7)).unwrap();
        stack.push_operand(Value::from_int(10)).unwrap();
        stack.push_operand(Value::from_int(20)).unwrap();
        assert_eq!(stack.operands_at(0).map(|s| s.len()), Some(2));

        let inner = stack
            .push_call(
                FrameDesc::growable(1, 2, 0),
                pc1,
                2,
                0,
                &[Value::from_int(5)],
            )
            .unwrap();
        assert_eq!((inner.fp, inner.sp), (3, 5));
        assert_eq!(stack.words_len(), 5);
        assert_eq!(stack.local(0).and_then(Value::as_int), Some(5));
        stack.push_operand(Value::from_int(30)).unwrap();
        assert_eq!(stack.operands_at(1).map(|s| s.len()), Some(1));

        stack.return_frame(Value::from_int(99)).unwrap();
        assert_eq!(stack.depth(), 1);
        assert_eq!(stack.operands_at(0).map(|s| s.len()), Some(3));
        assert_eq!(
            stack
                .operands_at(0)
                .and_then(|s| s.last())
                .and_then(Value::as_int),
            Some(99)
        );
        assert_eq!(stack.pop_operand().unwrap().as_int(), Some(99));

        let mut capped = FrameStack::with_limit(4);
        capped
            .push_frame(FrameDesc::growable(0, 1, 0), pc0, 1, 0)
            .unwrap();
        for n in 1..=3 {
            capped.push_operand(Value::from_int(n)).unwrap();
        }
        assert_eq!(
            capped.push_operand(Value::from_int(4)),
            Err(FrameStackError::Overflow)
        );
        assert_eq!(capped.words_len(), 4);
    }

    #[test]
    fn tailcall_to_growable_frame_resets_operand_area() {
        let pc0 = CodeAddr::new(1, 0);
        let pc1 = CodeAddr::new(1, 8);
        let mut stack = FrameStack::new();
        let outer = stack
            .push_frame(FrameDesc::new(0, 1, 2), pc0, 1, 0)
            .unwrap();
        stack.set_local(0, Value::from_int(1)).unwrap();
        stack.push_operand(Value::from_int(2)).unwrap();
        let grown = stack
            .tailcall_frame(FrameDesc::growable(0, 1, 0), pc1, 2, 0)
            .unwrap();
        assert_eq!((grown.fp, grown.sp), (outer.fp, outer.sp));
        assert_eq!(stack.words_len(), 1);
        assert_eq!(stack.operands_at(0).map(|s| s.len()), Some(0));
        stack.push_operand(Value::from_int(3)).unwrap();
        stack.push_operand(Value::from_int(4)).unwrap();
        assert_eq!(stack.operands_at(0).map(|s| s.len()), Some(2));
        assert_eq!(stack.pop_operand().unwrap().as_int(), Some(4));
        assert_eq!(stack.pop_operand().unwrap().as_int(), Some(3));
        assert!(matches!(
            stack.pop_operand(),
            Err(FrameStackError::Underflow)
        ));
    }
    #[test]
    fn return_to_growable_caller_uses_post_pop_capacity() {
        let pc = CodeAddr::new(1, 0);
        let mut stack = FrameStack::with_limit(3);
        stack
            .push_frame(FrameDesc::growable(0, 1, 0), pc, 1, 0)
            .unwrap();
        stack.push_operand(Value::from_int(1)).unwrap();
        stack
            .push_frame(FrameDesc::growable(0, 1, 0), pc, 2, 0)
            .unwrap();
        assert_eq!(stack.words_len(), 3);
        stack.return_frame(Value::from_int(2)).unwrap();
        assert_eq!(stack.depth(), 1);
        assert_eq!(stack.words_len(), 3);
        assert_eq!(stack.operands_at(0).unwrap().len(), 2);
        assert_eq!(stack.pop_operand().unwrap().as_int(), Some(2));
    }
}
