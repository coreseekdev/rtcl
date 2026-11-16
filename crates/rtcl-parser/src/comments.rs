//! 顶层注释扫描——`docs/UI-DESIGNER.md` §3 天窗②。
//!
//! rtcl parser（同 tclsh）在 parse 时丢弃注释；设计器 IR 需要
//! 注释作为一等节点（编辑随节点移动、字节恒等 round-trip）。注释
//! 词法平凡（命令位 `#` 到行尾），**不改 parser**：本模块对源文本
//! 做外置扫描，按命令 span 吸附分类。
//!
//! 语义（tclsh 同源）：
//! - 注释只出现在**命令位**：脚本开头、`\n` 或 `;` 之后；
//! - 行尾反斜杠续行让注释延续到下一行；
//! - braced 词体 / 引号词 / 命令替换内的 `#` 是数据不是注释
//!   （proc 体 opaque，体内注释随 CodeRegion 原文保留——契约 §2）。
//!
//! 简化声明：本扫描器只服务**顶层注释**（配合命令 span 做吸附）；
//! 上下文栈感知 brace/quote/bracket 的成对结构，body 内一律不扫。
//! 吸附规则（契约 §3.2）：与前一条命令同行（`;` 之后）= Trailing
//! （随该节点移动）；否则 = Leading（随下一条命令移动）。

use super::Command;
use super::SrcSpan;

/// 注释相对命令的位置（吸附规则，docs/UI-DESIGNER.md §3.2）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommentPos {
    /// 前注释：紧邻下一条命令（随节点移动）。
    Leading,
    /// 行尾注释：与前一条命令同行（`;` 之后），随该节点移动。
    Trailing,
}

/// 一条顶层注释。
#[derive(Debug, Clone)]
pub struct CommentSpan {
    pub start: u32,
    pub end: u32,
    /// 注释文本（含 `#`，不含行尾换行；续行含中间 `\n` 与反斜杠）。
    pub text: String,
    pub pos: CommentPos,
}

impl CommentSpan {
    pub fn span(&self) -> SrcSpan {
        SrcSpan {
            start: self.start,
            end: self.end,
        }
    }
}

/// 上下文栈项（成对结构感知；bracket 内注释语义同顶层——tclsh 同源）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ctx {
    Top,
    Quote,
    /// `{}` 嵌套深度；体内一切（引号/bracket/注释）都是数据。
    Brace,
    /// `[]` 嵌套深度（≥1）；内含命令语义同 Top。
    Bracket,
}

/// 扫描顶层注释。`commands` 用于 Trailing/Leading 吸附分类。
pub fn scan_comments(source: &str, commands: &[Command]) -> Vec<CommentSpan> {
    let b = source.as_bytes();
    let mut raw: Vec<(u32, u32)> = Vec::new(); // 注释 span（不含行尾 \n）
    let mut stack: Vec<Ctx> = vec![Ctx::Top];
    let mut cmd_pos = true; // 命令位：上下文进入时/`\n`/`;` 后为真
    let mut i = 0usize;

    while i < b.len() {
        let c = b[i];
        // 反斜杠：转义下一字节（所有上下文都吃掉成对序列）。
        if c == b'\\' {
            i += 2;
            continue;
        }
        match *stack.last().unwrap() {
            Ctx::Brace => match c {
                b'{' => {
                    stack.push(Ctx::Brace);
                    i += 1;
                }
                b'}' => {
                    stack.pop();
                    i += 1;
                }
                _ => i += 1,
            },
            Ctx::Quote => match c {
                b'"' => {
                    stack.pop();
                    i += 1;
                }
                b'[' => {
                    stack.push(Ctx::Bracket);
                    cmd_pos = true;
                    i += 1;
                }
                _ => i += 1,
            },
            Ctx::Bracket => match c {
                b']' => {
                    stack.pop();
                    cmd_pos = false;
                    i += 1;
                }
                b'"' => {
                    stack.push(Ctx::Quote);
                    i += 1;
                }
                b'{' => {
                    stack.push(Ctx::Brace);
                    i += 1;
                }
                b'\n' | b';' => {
                    cmd_pos = true;
                    i += 1;
                }
                b'#' if cmd_pos => {
                    let start = i;
                    i = scan_comment_body(b, i);
                    raw.push((start as u32, i as u32));
                    // scan_comment_body 停在 `\n` 或 EOF；`\n` 重置命令位。
                    if i < b.len() && b[i] == b'\n' {
                        cmd_pos = true;
                        i += 1;
                    }
                }
                _ => {
                    if c != b' ' && c != b'\t' && c != b'\r' {
                        cmd_pos = false;
                    }
                    i += 1;
                }
            },
            Ctx::Top => match c {
                b'"' => {
                    stack.push(Ctx::Quote);
                    i += 1;
                }
                b'{' => {
                    stack.push(Ctx::Brace);
                    i += 1;
                }
                b'[' => {
                    stack.push(Ctx::Bracket);
                    cmd_pos = true;
                    i += 1;
                }
                b'\n' | b';' => {
                    cmd_pos = true;
                    i += 1;
                }
                b'#' if cmd_pos => {
                    let start = i;
                    i = scan_comment_body(b, i);
                    raw.push((start as u32, i as u32));
                    if i < b.len() && b[i] == b'\n' {
                        cmd_pos = true;
                        i += 1;
                    }
                }
                _ => {
                    if c != b' ' && c != b'\t' && c != b'\r' {
                        cmd_pos = false;
                    }
                    i += 1;
                }
            },
        }
    }

    raw.into_iter()
        .map(|(s, e)| {
            let start = s as usize;
            let end = e as usize;
            CommentSpan {
                start: s,
                end: e,
                text: source[start..end].to_string(),
                pos: classify(source, start, commands),
            }
        })
        .collect()
}

/// 从 `#`（`i` 指向）起消费注释体：到行尾；行尾反斜杠续行延续到
/// 下一行（tclsh 同源）。返回注释结束位置（停在 `\n` 或 EOF）。
fn scan_comment_body(b: &[u8], mut i: usize) -> usize {
    loop {
        // 吃到行尾（`\n` 停住不消费）。
        while i < b.len() && b[i] != b'\n' {
            // 注释内的反斜杠仍转义下一字节（`\#`、`\n` 字面量等），
            // 但不影响注释范围。
            if b[i] == b'\\' {
                i += 2;
            } else {
                i += 1;
            }
        }
        if i >= b.len() {
            return i;
        }
        // 续行判定：`\n` 前有奇数个连续反斜杠 → 注释延续。
        let mut backslashes = 0usize;
        let mut j = i;
        while j > 0 && b[j - 1] == b'\\' {
            backslashes += 1;
            j -= 1;
        }
        if backslashes % 2 == 1 {
            i += 1; // 越过 `\n`，注释延续
        } else {
            return i;
        }
    }
}

/// 吸附分类（按 parser 实测形状：命令 text span 止于终结符 `;`/
/// `\n` **之前**，分号不在 span 内）：取注释前最近的命令，其
/// text.end 与注释起点之间无 `\n`（同行）→ Trailing；否则 Leading。
fn classify(source: &str, comment_start: usize, commands: &[Command]) -> CommentPos {
    let nearest = commands
        .iter()
        .filter(|c| (c.text.end as usize) <= comment_start)
        .max_by_key(|c| c.text.end);
    match nearest {
        Some(c) if !source[c.text.end as usize..comment_start].contains('\n') => {
            CommentPos::Trailing
        }
        _ => CommentPos::Leading,
    }
}
