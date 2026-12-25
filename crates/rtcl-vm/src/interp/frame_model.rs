//! 逻辑帧栈模型：SP/BP 寄存器 + 帧符号表。
//!
//! 机制移植自 wasm fast-tier 帧协议（`WasmSession::{slot_base,
//! fast_slot_names}` + `frame_enter`/`frame_leave`/`frame_tail_replace`）：
//! 每个逻辑帧有
//! - `bp`/`sp`：帧槽切片在逻辑槽空间中的基址与栈顶；
//! - `symbols`：槽下标 ↔ 局部变量名（符号表）；
//! - `kind`/`proc_name`/`invocation`/`level`：内省元数据。
//!
//! bytecode VM 侧把这些信息映射到 `CallFrame::{slots, slot_table,
//! compiled}` 与 `Interp::top_slots`，供 `stacktrace`/`defer`/`local`/
//! 调试视图按 BP/SP + 符号表查询，而不是直接遍历内部物理帧字段。

use super::vars;
use super::{CallFrame, CodePages, Interp};
use crate::value::Value;

/// 一帧的局部槽符号表（槽下标 = 栈槽位置，名字顺序即编译期 locals 表）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FrameSymbolTable {
    names: Vec<String>,
}

impl FrameSymbolTable {
    pub fn new(names: impl IntoIterator<Item = String>) -> Self {
        Self {
            names: names.into_iter().collect(),
        }
    }

    pub fn from_slice(names: &[String]) -> Self {
        Self {
            names: names.to_vec(),
        }
    }

    pub fn slot_of(&self, name: &str) -> Option<usize> {
        self.names.iter().position(|n| n == name)
    }

    pub fn name_of(&self, slot: usize) -> Option<&str> {
        self.names.get(slot).map(String::as_str)
    }

    pub fn names(&self) -> &[String] {
        &self.names
    }

    pub fn len(&self) -> usize {
        self.names.len()
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
}

/// 逻辑帧指针寄存器：`bp` = 当前帧槽区基址，`sp` = 逻辑槽区栈顶。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FramePointers {
    pub bp: u32,
    pub sp: u32,
}

/// 一帧的逻辑种类（wasm 帧同构分类）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameKind {
    Proc,
    Lambda,
    NamespaceEval,
}

impl FrameKind {
    pub fn as_str(self) -> &'static str {
        match self {
            FrameKind::Proc => "proc",
            FrameKind::Lambda => "lambda",
            FrameKind::NamespaceEval => "namespace",
        }
    }
}

/// 只读逻辑帧描述（内省/调试视图使用；不暴露物理 `CallFrame` 布局）。
#[derive(Debug, Clone)]
pub struct FrameDescriptor {
    /// 物理帧栈下标（0 = 最外层 proc/ns 帧）。
    pub index: usize,
    /// 逻辑栈深度（1-based，含当前帧）。
    pub depth: usize,
    /// 逻辑栈指针（槽区基址/栈顶）。
    pub bp: u32,
    pub sp: u32,
    pub kind: FrameKind,
    /// `info level` 编号（1-based；透明帧共享外层级别）。
    pub level: usize,
    pub proc_name: Option<String>,
    /// 调用词（`info level 0` 形态）。
    pub invocation: Option<String>,
    /// 槽下标 ↔ 局部变量名；无编译局部表时为 None。
    pub symbols: Option<FrameSymbolTable>,
}

/// 当前帧游标（BP/SP + 符号表；调试命令按此解析局部槽）。
#[derive(Debug, Clone, Default)]
pub struct FrameCursor {
    pub index: Option<usize>,
    pub bp: u32,
    pub sp: u32,
    pub symbols: Option<FrameSymbolTable>,
}

fn frame_symbols_from(f: &CallFrame, code_pages: &CodePages) -> Option<FrameSymbolTable> {
    let names = f
        .slot_table
        .and_then(|a| code_pages.bytecode(a))
        .map(|c| c.locals())
        .or_else(|| {
            f.compiled
                .and_then(|a| code_pages.bytecode(a))
                .map(|c| c.locals())
        })
        .filter(|l| !l.is_empty())?;
    Some(FrameSymbolTable::from_slice(names))
}

fn frame_slot_height(f: &CallFrame, code_pages: &CodePages) -> usize {
    if !f.slots.is_empty() {
        f.slots.len()
    } else {
        f.slot_table
            .and_then(|a| code_pages.bytecode(a))
            .map(|c| c.locals().len())
            .or_else(|| {
                f.compiled
                    .and_then(|a| code_pages.bytecode(a))
                    .map(|c| c.locals().len())
            })
            .unwrap_or(0)
    }
}

impl Interp {
    /// 当前逻辑 SP/BP（top_slots 作为槽区基座 + 各帧槽高累积）。
    pub fn frame_pointers(&self) -> FramePointers {
        let mut sp = self
            .top_slots
            .as_ref()
            .map(|ts| ts.values.len() as u32)
            .unwrap_or(0);
        let mut bp = sp;
        for f in &self.frames {
            bp = sp;
            sp = sp.saturating_add(frame_slot_height(f, &self.code_pages) as u32);
        }
        if self.frames.is_empty() {
            bp = sp;
        }
        FramePointers { bp, sp }
    }

    #[inline]
    pub fn frame_bp(&self) -> u32 {
        self.frame_pointers().bp
    }

    #[inline]
    pub fn frame_sp(&self) -> u32 {
        self.frame_pointers().sp
    }

    /// 逻辑帧数量（proc/namespace 帧；不含顶层槽帧）。
    #[inline]
    pub fn frame_depth(&self) -> usize {
        self.frames.len()
    }

    /// 指定物理帧的符号表；`None` = 当前帧。
    pub fn frame_symbol_table(&self, frame_idx: Option<usize>) -> Option<FrameSymbolTable> {
        let f = match frame_idx {
            Some(i) => self.frames.get(i)?,
            None => self.frames.last()?,
        };
        frame_symbols_from(f, &self.code_pages)
    }

    /// 当前帧游标（BP/SP + 符号表）。
    pub fn frame_cursor(&self) -> FrameCursor {
        let pointers = self.frame_pointers();
        FrameCursor {
            index: self.frames.len().checked_sub(1),
            bp: pointers.bp,
            sp: pointers.sp,
            symbols: self.frame_symbol_table(None),
        }
    }

    /// 一帧的逻辑描述（BP/SP、符号表、过程/调用词元数据）。
    pub fn frame_descriptor(&self, index: usize) -> Option<FrameDescriptor> {
        let f = self.frames.get(index)?;
        let mut sp = self
            .top_slots
            .as_ref()
            .map(|ts| ts.values.len() as u32)
            .unwrap_or(0);
        let mut bp = sp;
        for (i, fr) in self.frames.iter().enumerate() {
            bp = sp;
            sp = sp.saturating_add(frame_slot_height(fr, &self.code_pages) as u32);
            if i == index {
                break;
            }
        }
        let kind = if f.is_ns_frame {
            FrameKind::NamespaceEval
        } else if f.phys_lambda.is_some() {
            FrameKind::Lambda
        } else {
            FrameKind::Proc
        };
        let level = self.frames[..=index]
            .iter()
            .filter(|fr| !fr.is_ns_frame && !fr.level_transparent)
            .count()
            + f.ns_depth.min(self.ns.ns_level0.len());
        let proc_name = f
            .phys_proc
            .as_ref()
            .map(|s| s.to_string())
            .or_else(|| f.phys_lambda.as_ref().map(|s| s.to_string()));
        let invocation = if f.level0.is_empty() {
            None
        } else {
            Some(super::frame_level0(f))
        };
        Some(FrameDescriptor {
            index,
            depth: index + 1,
            bp,
            sp,
            kind,
            level,
            proc_name,
            invocation,
            symbols: frame_symbols_from(f, &self.code_pages),
        })
    }

    /// 全部逻辑帧描述（物理帧序：0 最外层 → len-1 当前帧）。
    pub fn frame_descriptors(&self) -> Vec<FrameDescriptor> {
        (0..self.frames.len())
            .filter_map(|i| self.frame_descriptor(i))
            .collect()
    }

    /// 按符号表槽下标读取指定帧的局部槽值（槽模式走 `slots`，名键帧
    /// 回落 `vt`；别名/降级槽返回 None 交由名路径）。
    pub fn frame_slot_value_by_index(&self, frame_idx: usize, slot: usize) -> Option<Value> {
        let f = self.frames.get(frame_idx)?;
        if slot < f.slots.len() {
            if f.has_aliased && f.slot_aliased.get(slot).copied().unwrap_or(false) {
                return None;
            }
            let v = f.slots.get(slot)?;
            return (!v.is_unset()).then(|| v.clone());
        }
        let syms = frame_symbols_from(f, &self.code_pages)?;
        let name = syms.name_of(slot)?;
        if let Some(v) = f.slot_value(name, &self.code_pages) {
            return Some(v.clone());
        }
        vars::frame_local_get(f, name).cloned()
    }

    /// 按名字在当前帧（或指定帧）的符号表里解析槽位并读取值。
    pub fn frame_lookup_slot(&self, frame_idx: Option<usize>, name: &str) -> Option<(u32, Value)> {
        let idx = match frame_idx {
            Some(i) => i,
            None => self.frames.len().checked_sub(1)?,
        };
        let f = self.frames.get(idx)?;
        let mut bp = self
            .top_slots
            .as_ref()
            .map(|ts| ts.values.len() as u32)
            .unwrap_or(0);
        for (i, fr) in self.frames.iter().enumerate() {
            if i == idx {
                break;
            }
            bp = bp.saturating_add(frame_slot_height(fr, &self.code_pages) as u32);
        }
        let syms = frame_symbols_from(f, &self.code_pages)?;
        let slot = syms.slot_of(name)?;
        let value = self.frame_slot_value_by_index(idx, slot)?;
        Some((bp.saturating_add(slot as u32), value))
    }

    /// 当前帧注册 `defer` 脚本（返回是否处于 proc 帧）。
    pub fn frame_push_deferred(&mut self, script: String) -> bool {
        if let Some(f) = self.frames.last_mut() {
            f.deferred_scripts.push(script);
            true
        } else {
            false
        }
    }

    /// 当前帧登记 `local` 创建的临时命令（返回是否处于 proc 帧）。
    pub fn frame_mark_local_proc(&mut self, name: String) -> bool {
        if let Some(f) = self.frames.last_mut() {
            f.local_procs.push(name);
            true
        } else {
            false
        }
    }

    /// 当前帧的 `defer` 脚本（按注册序）。
    pub fn frame_deferred_scripts(&self) -> &[String] {
        self.frames
            .last()
            .map(|f| f.deferred_scripts.as_slice())
            .unwrap_or(&[])
    }

    /// 当前帧的 `local` 命令名。
    pub fn frame_local_procs(&self) -> &[String] {
        self.frames
            .last()
            .map(|f| f.local_procs.as_slice())
            .unwrap_or(&[])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interp::Interp;

    #[test]
    fn symbols_and_pointers_track_proc_frames() {
        let mut i = Interp::new();
        i.eval("proc inner {x} { set y [expr {$x + 1}]; list [info locals] [info level] }")
            .unwrap();
        i.eval("proc outer {a} { set b 2; inner $a }").unwrap();
        let r = i.eval("outer 41").unwrap().as_str().to_string();
        assert!(r.contains("x y"));
        assert!(i.frame_depth() == 0);
    }

    fn probe_frame(interp: &mut Interp, _args: &[Value]) -> Result<Value, crate::error::Error> {
        let d = interp
            .frame_descriptor(interp.frame_depth().saturating_sub(1))
            .unwrap();
        assert!(d.sp > d.bp);
        assert!(d.symbols.as_ref().is_some_and(|s| s.slot_of("x").is_some()));
        assert!(d.symbols.as_ref().is_some_and(|s| s.len() >= 2));
        let (slot, val) = interp.frame_lookup_slot(None, "x").unwrap();
        assert_eq!(val.as_str(), "7");
        let cur = interp.frame_cursor();
        assert_eq!(cur.sp, interp.frame_sp());
        assert_eq!(cur.bp, interp.frame_bp());
        Ok(Value::from_int(slot as i64))
    }

    #[test]
    fn frame_descriptor_exposes_bp_sp_and_symbols() {
        let mut i = Interp::new();
        i.register_command("probe_frame", probe_frame);
        i.eval("proc p {x} { set y 9; probe_frame; return $x }")
            .unwrap();
        let r = i.eval("p 7").unwrap();
        assert_eq!(r.as_str(), "7");
    }

    #[test]
    fn defer_and_local_helpers_target_current_frame() {
        let mut i = Interp::new();
        i.eval(
            "namespace import ::rtcl::*; proc p {} { defer {set ::d 1}; local set l 2; return $l }",
        )
        .unwrap();
        assert_eq!(i.eval("p").unwrap().as_str(), "2");
        assert_eq!(i.eval("set ::d").unwrap().as_str(), "1");
    }
}
