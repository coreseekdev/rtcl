//! 设计捕获——`docs/UI-DESIGNER.md` §3 天窗①（capture 钩子）。
//!
//! [`Interp::capture_arm_next`] 武装后，**下一次顶层 `eval`**（编译
//! +VM 路径，`eval_impl`）的 unit 源 Rc 成为捕获根；此后每次命令
//! 分派（VM 与树走查共享的 [`Interp::dispatch_values`] 入口）里，
//! 与根同源（`Rc::ptr_eq(cur_source, root)`）的分派记录一条
//! [`CaptureRecord`]：行号、整命令原文 span、原文切片、argv 求值
//! 后的值。cur_* 上下文在分派前由两条路径各自重装（VM 的 op_call
//! 位按 site 重装 / 树走查 eval_command 前奏）——分派点数据同形。
//! bracket 替换与 proc 体是独立 unit（不同源 Rc），天然不录——零
//! 深度簿记。解释器只交事实；IR 组装在 Tcl 库层（`design.tcl`），
//! 设计器前端再投影四视图（契约 §2/§5）。
//!
//! 已知取舍（D-M1）：顶层 slot 快路径（C1/C2'：`set`/`incr` 等槽
//! op 不走 dispatch_values）不产生记录——splice 恒等性不受影响
//! （gap-slice 把未记录命令原文留在 gap，见 round-trip 测试），UI
//! 词表命令与 proc 定义（分派形）必录。已知分歧：树走查直呼路径
//! （`eval_commands` 裸调）对多行 braced proc 实参存在参数错位
//! （探针 S4 定谳，VM 路径正常）——设计加载走 `eval()`=VM 路径
//! 规避；分歧另账入深水区台账，本分支不修。
//!
//! 上行通道（天窗③）：宿主（原生测试 / wasm 桥）经
//! [`Interp::capture_take`] 取走记录，逐条 [`capture_event_script`]
//! 转成事件脚本 `post_event`，`pump_events` 泵入
//! `::rtcl::design::__capture`——与 UI 事件回灌同一纪律
//! （docs/UI-DSL.md §2.4）。文本转义走双引号词四替换
//! （docs/UI-DSL.md §8.19：`\\` `\"` `$` `[`，无损）。
//!
//! 武装判定在分派尾是一次 `Option` 判空 + Rc 指针比较——未武装时
//! 热路成本为一次分支（设计加载非性能路径；契约 §3.1"JIT 不动"）。

use std::rc::Rc;

use super::Interp;
use crate::value::Value;

/// 一条被捕获的顶层命令（求值后、分派前的事实快照）。
#[derive(Debug, Clone)]
pub struct CaptureRecord {
    /// 命令行号（parse 相对，1-based；分派点 cur_cmd_line）。
    pub line: usize,
    /// 绝对行号（分派点 cur_cmd_line_abs，体重定基后的行）。
    pub line_abs: usize,
    /// 整命令原始字节区间 `[start, end)`，指向根脚本源。命令替换
    /// 的内层分派 span 可能嵌套于外层命令 span——宿主侧拼接时按
    /// 起点排序跳过嵌套（round-trip 测试的 splice 同款）。
    pub text_span: (u32, u32),
    /// 整命令原文切片（span 已解析；捕获是加载路径，不做零拷贝）。
    pub text: String,
    /// argv 求值后的值（post-substitution）——IR 投影的载荷
    /// （契约 §3.1：静态 AST 拿不到替换后的实参值）。
    pub args: Vec<String>,
    /// 是否来自捕获根脚本（true=顶层命令，进行表可编辑）；
    /// false=函数体（proc body）内的 ui::* 命令——函数展开的组件实例
    /// （组件函数模型：surface/widget 即函数，docs/UI-DESIGNER-REACT §9）。
    pub root: bool,
}

impl Interp {
    /// 武装**下一次顶层 `eval`**：其 unit 源 Rc 成为捕获根（消费于
    /// `eval_impl` 取得 unit 处）。重复武装幂等。
    pub fn capture_arm_next(&mut self) {
        self.capture_arm_next = true;
    }

    /// 解除武装并取走全部记录（root 一并清空）。
    pub fn capture_take(&mut self) -> Vec<CaptureRecord> {
        self.capture_root = None;
        self.capture_arm_next = false;
        std::mem::take(&mut self.capture_records)
    }

    /// 分派点记录（`dispatch_values` 入口调用）：根与当前 cur_source
    /// 同源才记。cur_cmd_text/line/line_abs 由两条路径的分派前奏
    /// 就位；命令替换的内层分派源不同（独立 unit），不会命中根。
    pub(crate) fn capture_record(&mut self, args: &[Value]) {
        if self.capture_root.is_none() {
            return;
        }
        let root_hit = Rc::ptr_eq(self.capture_root.as_ref().unwrap(), &self.cur_source);
        // 非根（函数体/替换）只收 ui::* 词表命令——函数展开的组件实例；
        // Tcl 内建/控制流噪音在 Rust 侧就滤掉。
        if !root_hit {
            let first = args.first().map(|v| v.as_str().to_string()).unwrap_or_default();
            if !first.starts_with("ui::") {
                return;
            }
        }
        let span = self.cur_cmd_text;
        let line = self.cur_cmd_line;
        let line_abs = self.cur_cmd_line_abs;
        // 直调臂（vm_exec dispatch_call/call_proc）的 cur_* 可能滞后于
        // cur_source（span 来自另一源文本）——钳制到源长度 + UTF-8 字符
        // 边界双重防御（越界/半字符切片 panic，wasm unreachable 实锤）。
        // 非法切片退化为空串：非 root 记录文本空 → JS 侧 kindOf 不识别
        // → 丢弃，不影响 IR。
        let src = &*self.cur_source;
        let mut s0 = (span.start as usize).min(src.len());
        let mut e0 = (span.end as usize).min(src.len());
        if e0 < s0 {
            e0 = s0;
        }
        while s0 > 0 && !src.is_char_boundary(s0) {
            s0 -= 1;
        }
        while e0 < src.len() && !src.is_char_boundary(e0) {
            e0 += 1;
        }
        let e0 = e0.max(s0);
        let text = src[s0..e0].to_string();
        let args = args.iter().map(|v| v.as_str().to_string()).collect();
        self.capture_records.push(CaptureRecord {
            line,
            line_abs,
            // span 与 text 同步钳制：陈旧 span（另一源/空源）不得进入
            // Tcl IR（行号/拼接会据此定位原文）。
            text_span: (s0 as u32, e0 as u32),
            text,
            args,
            root: root_hit,
        });
    }
}

/// 双引号词转义（`\\` `\"` `$` `[` 四替换，docs/UI-DSL.md §8.19：
/// 花括号词对任意文本有损（残余反斜杠 + 破坏 JSON 识别），宿主→
/// Tcl 文本一律走引号转义）。
fn quote_word(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '$' => out.push_str("\\$"),
            '[' => out.push_str("\\["),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

/// 记录 → `post_event` 脚本：
/// `::rtcl::design::__capture <line> <start> <end> <text> ?<arg> ...?`。
/// span 两字段 = text_span（根脚本字节区间 `[start,end)`，随行号一起
/// 上行——IR 侧排序/splice 都要它）；argv 逐值展开为独立实参
/// （design.tcl 以 `{line start end rawText args}` 收）。
pub fn capture_event_script(rec: &CaptureRecord) -> String {
    let mut s = format!(
        "::rtcl::design::__capture {} {} {} {} {}",
        rec.line,
        rec.text_span.0,
        rec.text_span.1,
        if rec.root { 1 } else { 0 },
        quote_word(&rec.text)
    );
    for a in &rec.args {
        s.push(' ');
        s.push_str(&quote_word(a));
    }
    s
}
