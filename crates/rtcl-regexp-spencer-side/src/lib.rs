//! spencermod — rtcl dynmod 侧模块：Spencer ARE 引擎全集
//! （wasm 构建的 regexp/regsub 从 JS 语义子集升级为 native 同源引擎）。
//!
//! 与 dynmod-side 同款形态：独立编译的 wasm32-unknown-unknown cdylib，
//! 数值 ABI；宿主 JS 胶水（rtcl-worker.js）负责字节 ↔ 本模块线性内存
//! 的搬运与 envelope 编解码。
//!
//! 导出面：
//!   spencer_abi() -> i32            协议版本（=1）
//!   exec(in_ptr, in_len) -> i32     单次调用：解析输入 envelope、
//!                                   编译执行、写结果 envelope；
//!                                   返回 0（含编译错误——tag 区分）
//!   about(in_ptr, in_len) -> i32    `regexp -about` 分析面（native
//!                                   cmd_regexp -about 分支同构）：
//!                                   编译 + ast 分析，写结果 envelope
//!   res_ptr() -> *const u8          结果 envelope 指针
//!   res_len() -> u32                结果 envelope 长度
//!
//! 输入 envelope（LE u32 前缀长度 + UTF-8 字节记录）：
//!   exec:  u32 nargs(=5) | per arg: u32 len + bytes
//!     args = [pattern, subject, flags, start, all]
//!   about: u32 nargs(=2) | per arg: u32 len + bytes
//!     args = [pattern, flags]（pattern 在首）
//!   flags 位（spencer_options 同映射；newline 不经命令面）：
//!     1=-nocase  2=-linestop  4=-lineanchor  8=-expanded  16=include_end
//!     （-line = 2|4；expanded 由引擎原生支持——JS 子集缺失项；
//!     include_end = regsub 的 -all 循环形：允许 p == len 的尾空匹配）
//!   start = -start 字符偏移（可越过串尾——虚拟起点语义）
//!   all   = 0/1
//!
//! 输出 envelope：
//!   exec：
//!   tag 0（成功）：u32 0 | u32 ngroups | u32 nmatches
//!     | per match: ngroups × 2 × i32（**字符起止**，端点独占；
//!     未参与 = -1,-1）。引擎内部 span 即字符索引——native 的字节
//!     span 仅是命令层中间量，用户面（-indices / string range）皆
//!     字符单位，侧模块直出字符避免宿主二次换算。
//!   about：
//!   tag 0（成功）：u32 0 | u32 ngroups | u32 nflags
//!     | per flag: u32 len + bytes（REG_* 名，tclsh re_info 位序）
//!     ngroups = prog.nsubs（捕获组数，不含组 0）；flag 集/位序与
//!     native `regexp -about` 输出逐字段对齐（对齐 oracle =
//!     specs/regex/about-probes.tcl 的 rtcl 侧基线，快照测试见
//!     tests/about_align.rs）。
//!   tag 1（编译错误，exec/about 共用形）：
//!     u32 1 | u32 codeLen + code | u32 msgLen + msg
//!     （code = tclsh REG_* 名；msg 与 native Error 同文）
//!
//! -all 迭代语义与 native collect_matches 精确对齐：
//!   from = search_start = 每次尝试的字符起点（\A 绑定扫描起点）；
//!   空匹配推进一字符、非空匹配推到端点；regexp -all 首位允许
//!   p == len、此后 p >= len 即止；-start 越尾 = 虚拟起点（在串尾
//!   尝试、索引按原始 -start 计）——虚拟判定与索引 delta 由宿主
//!   wrapper 处理，本模块只收 effective start 与 raw search_start。
#![allow(static_mut_refs)]

use rtcl_regexp_spencer::ast;
use rtcl_regexp_spencer::captures;
use rtcl_regexp_spencer::matcher::Matcher;
use rtcl_regexp_spencer::parser::Options;
use rtcl_regexp_spencer::{compile, compile_with_options, Error as RegError};

static mut RES: Option<Vec<u8>> = None;

fn put_u32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}
fn put_i32(v: &mut Vec<u8>, x: i32) {
    v.extend_from_slice(&x.to_le_bytes());
}

#[no_mangle]
pub extern "C" fn spencer_abi() -> i32 {
    1
}

fn input_slice(in_ptr: *const u8, in_len: u32) -> &'static [u8] {
    if in_ptr.is_null() {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(in_ptr, in_len as usize) }
    }
}

#[no_mangle]
pub extern "C" fn exec(in_ptr: *const u8, in_len: u32) -> i32 {
    let out = run(input_slice(in_ptr, in_len));
    unsafe { RES = Some(out) };
    0
}

#[no_mangle]
pub extern "C" fn res_ptr() -> *const u8 {
    unsafe {
        match &RES {
            Some(v) => v.as_ptr(),
            None => std::ptr::null(),
        }
    }
}

#[no_mangle]
pub extern "C" fn res_len() -> u32 {
    unsafe { RES.as_ref().map(|v| v.len() as u32).unwrap_or(0) }
}

/// 输入缓冲（JS 胶水 alloc 后写入；单线程 JS，静态复用）。
static mut INPUT: Option<Vec<u8>> = None;

#[no_mangle]
pub extern "C" fn alloc(len: u32) -> *mut u8 {
    unsafe {
        let v = INPUT.get_or_insert_with(Vec::new);
        v.clear();
        v.resize(len as usize, 0);
        v.as_mut_ptr()
    }
}

/// 输入解析失败/致命错误：tag 1 envelope，code = REG_BADPAT 概括。
fn fatal(msg: &str) -> Vec<u8> {
    err_envelope("REG_BADPAT", msg)
}

fn err_envelope(code: &str, msg: &str) -> Vec<u8> {
    let mut v = Vec::new();
    put_u32(&mut v, 1);
    put_u32(&mut v, code.len() as u32);
    v.extend_from_slice(code.as_bytes());
    put_u32(&mut v, msg.len() as u32);
    v.extend_from_slice(msg.as_bytes());
    v
}

fn err_of(e: &RegError) -> Vec<u8> {
    err_envelope(e.code, &e.message)
}

/// 记录解析：u32 len + bytes。
fn read_records(input: &[u8], nargs: u32) -> Result<Vec<&[u8]>, ()> {
    let mut pos = 4usize;
    let mut out = Vec::with_capacity(nargs as usize);
    for _ in 0..nargs {
        if pos + 4 > input.len() {
            return Err(());
        }
        let n = u32::from_le_bytes([input[pos], input[pos + 1], input[pos + 2], input[pos + 3]])
            as usize;
        pos += 4;
        if pos + n > input.len() {
            return Err(());
        }
        out.push(&input[pos..pos + n]);
        pos += n;
    }
    Ok(out)
}

fn num(b: &[u8]) -> u32 {
    std::str::from_utf8(b)
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0)
}

fn opts_from_flags(flags: u32) -> Options {
    Options {
        icase: flags & 1 != 0,
        nlstop: flags & 2 != 0,
        nlanch: flags & 4 != 0,
        expanded: flags & 8 != 0,
        ..Default::default()
    }
}

fn run(input: &[u8]) -> Vec<u8> {
    let Ok(recs) = read_records(input, 5) else {
        return fatal("malformed request envelope");
    };
    let Ok(pattern) = std::str::from_utf8(recs[0]) else {
        return fatal("pattern is not valid UTF-8");
    };
    let Ok(subject) = std::str::from_utf8(recs[1]) else {
        return fatal("subject is not valid UTF-8");
    };
    let subject = subject.to_string();
    let flags = num(recs[2]);
    let start = num(recs[3]) as usize;
    let all = num(recs[4]) != 0;
    let include_end = flags & 16 != 0;

    let prog = match compile(pattern, opts_from_flags(flags)) {
        Ok(p) => p,
        Err(e) => return err_of(&e),
    };

    let chars: Vec<char> = subject.chars().collect();
    let char_len = chars.len();
    let char_start = start.min(char_len);
    let virtual_start = start > char_len;

    let mut matcher = Matcher::new(&prog);
    let ngroups = prog.nsubs + 1;

    // collect_matches 同构（regexp 形：include_end=false）。
    let mut out = Vec::new();
    put_u32(&mut out, 0);
    put_u32(&mut out, ngroups as u32);
    let nmatches_at = out.len();
    put_u32(&mut out, 0); // nmatches 占位

    let mut nmatches: u32 = 0;
    if !all {
        // 非 -all：单次尝试（虚拟起点：p=串尾、search_start=原始值）。
        let ss = if virtual_start { start } else { char_start };
        if let Some(c) = captures::exec_with(&prog, &chars, char_start, ss, &mut matcher) {
            push_match(&mut out, &c);
            nmatches = 1;
        }
    } else if start > char_len {
        // regexp -all 且 -start 越尾：虚拟起点——首个位置允许 p==len，
        // 尝试一次后按 p>=len 止。
        if let Some(c) = captures::exec_with(&prog, &chars, char_len, start, &mut matcher) {
            push_match(&mut out, &c);
            nmatches = 1;
        }
    } else {
        let mut p = char_start;
        let mut first = true;
        loop {
            if !first
                && (if include_end {
                    p > char_len
                } else {
                    p >= char_len
                })
            {
                break;
            }
            first = false;
            match captures::exec_with(&prog, &chars, p, p, &mut matcher) {
                Some(c) => {
                    let (s, e) = c.spans[0].unwrap_or((p, p));
                    push_match(&mut out, &c);
                    nmatches += 1;
                    // 空匹配推进一字符、非空匹配推到端点（spans 为
                    // 字符索引；字节换算只发生在输出侧）。
                    p = e.max(s + 1);
                }
                None => break,
            }
        }
    }
    out[nmatches_at..nmatches_at + 4].copy_from_slice(&nmatches.to_le_bytes());
    out
}

fn push_match(out: &mut Vec<u8>, c: &captures::Captures) {
    for span in &c.spans {
        let (s, e) = match span {
            Some((s, e)) => (*s as i32, *e as i32),
            None => (-1, -1),
        };
        put_i32(out, s);
        put_i32(out, e);
    }
}

// ── about：`regexp -about` 分析面（native 同形）──────────────────────
//
// 与 rtcl-vm interp/commands/regexp_cmds.rs 的 cmd_regexp -about 分支
// 逐字段同构：compile_with_options + ast 分析（nullable_matchable /
// impossible / has_bracket_range / flags.shorter）+ 词法扫描器（本文件
// 下方 `-about 词法扫描器` 节，自 regexp_cmds.rs 平移的纯字节扫描，源
// 头注释见彼处）→ REG_* 标志集按 tclsh re_info 位序输出。
// 对齐 oracle = specs/regex/about-probes.tcl 的 rtcl 侧基线；
// tests/about_align.rs 快照全量护栏（101 例）。
//
// 输出 envelope：tag 0 | u32 ngroups | u32 nflags | per-flag (len+bytes)。
// 宿主 wrapper 据此组装 native 形 `numGroups flags...`（flags 0/1/multi
// 的 Tcl 列表形由 wrapper 层负责）。
pub fn about_run(input: &[u8]) -> Vec<u8> {
    let Ok(recs) = read_records(input, 2) else {
        return fatal("malformed request envelope");
    };
    let Ok(pattern) = std::str::from_utf8(recs[0]) else {
        return fatal("pattern is not valid UTF-8");
    };
    let flags = num(recs[1]);
    let (prog, effective) = match compile_with_options(pattern, opts_from_flags(flags)) {
        Ok(p) => p,
        Err(e) => return err_of(&e),
    };

    // 引擎分析位（native engine_about_bits 同：可空 / 不可命中 /
    // 根偏好 SHORTER / 类内范围）。
    let empty_ok = ast::nullable_matchable(&prog.tree);
    let impossible = ast::impossible(&prog.tree);
    let shortest = prog.flags.shorter;
    let bracket_range = ast::has_bracket_range(&prog.tree);

    // 生效选项（AboutEff 同：expanded/quote/bre/ere）。
    let eff_expanded = effective.expanded;
    let quote = effective.quote;
    let escape_in_class = !(effective.bre || effective.ere);
    let (scan_owned, expanded_ignored) = if eff_expanded && !quote {
        strip_expanded(pattern, escape_in_class)
    } else {
        (pattern.to_string(), false)
    };
    let scan = scan_owned.as_str();
    let (prefix_end, dialect_bre, dialect_ere) = about_prefix(pattern);
    let nongreedy = !quote
        && scan
            .as_bytes()
            .windows(2)
            .any(|w| w[1] == b'?' && matches!(w[0], b'+' | b'*' | b'?' | b'}'));
    let lex = about_lex(scan, prefix_end, dialect_bre, dialect_ere);
    let ubbs = pattern_has_class_backslash(scan);

    // 位序与 tclsh 的 re_info 一致（native 同序）：UBACKREF →
    // ULOOKAHEAD → UBOUNDS → UBRACES → UBSALNUM → UPBOTCH → UBBS →
    // UNONPOSIX → UUNSPEC → UUNPORT → ULOCALE → UEMPTYMATCH →
    // UIMPOSSIBLE → USHORTEST。
    let flags: &[(&str, bool)] = &[
        ("REG_UBACKREF", lex.backref),
        (
            "REG_ULOOKAHEAD",
            pattern_has_lookahead(scan, dialect_bre, dialect_ere),
        ),
        ("REG_UBOUNDS", lex.bounds),
        ("REG_UBRACES", lex.braces),
        ("REG_UBSALNUM", lex.ubsalnum),
        (
            "REG_UPBOTCH",
            pattern_has_upbotch(scan, prefix_end, dialect_ere),
        ),
        ("REG_UBBS", ubbs),
        (
            "REG_UNONPOSIX",
            ubbs || expanded_ignored || pattern_is_nonposix(scan, nongreedy),
        ),
        ("REG_UUNSPEC", lex.unspec),
        ("REG_UUNPORT", bracket_range),
        // -nocase 本身不置 ULOCALE；只有 Unicode 依赖的类才置。
        (
            "REG_ULOCALE",
            pattern_uses_ulocale(scan, dialect_bre, dialect_ere),
        ),
        // 不可命中的模式 tclsh 不再置 UEMPTYMATCH。
        ("REG_UEMPTYMATCH", empty_ok && !impossible),
        ("REG_UIMPOSSIBLE", impossible),
        // Spencer 根偏好 SHORTER 才置位（native：引擎 flags.shorter）。
        ("REG_USHORTEST", shortest),
    ];
    let mut out = Vec::new();
    put_u32(&mut out, 0);
    put_u32(&mut out, prog.nsubs as u32);
    let count_at = out.len();
    put_u32(&mut out, 0);
    let mut nflags = 0u32;
    for &(name, on) in flags {
        if on {
            put_u32(&mut out, name.len() as u32);
            out.extend_from_slice(name.as_bytes());
            nflags += 1;
        }
    }
    out[count_at..count_at + 4].copy_from_slice(&nflags.to_le_bytes());
    out
}

/// about 入口（exec 同款：结果写静态 RES，返回 0）。
#[no_mangle]
pub extern "C" fn about(in_ptr: *const u8, in_len: u32) -> i32 {
    let out = about_run(input_slice(in_ptr, in_len));
    unsafe { RES = Some(out) };
    0
}

// ── `-about` 词法扫描器（自 regexp_cmds.rs 平移的纯字节扫描）────────
//
// 单一事实源 = crates/rtcl-vm/src/interp/commands/regexp_cmds.rs
// （pattern_is_nongreedy / pattern_is_nonposix / pattern_has_lookahead /
// pattern_uses_ulocale / pattern_has_upbotch / about_lex 及其辅助 /
// strip_expanded / pattern_has_class_backslash）。native 侧零改动约束
// 下在侧模块复制本实现；tests/about_align.rs 快照护栏在两侧漂移时
// 即刻红（对齐 oracle = specs/regex/about-probes.tcl rtcl 侧基线）。

/// `-about` 的语法扫描结果（与 tclsh 的 re_info 位一一对应）。
#[derive(Default)]
struct AboutLex {
    backref: bool,
    bounds: bool,
    braces: bool,
    ubsalnum: bool,
    unspec: bool,
}

/// Scan pattern bytes skipping `\X` escapes and optionally tracking `[...]`
/// membership; `f(i, bytes, in_class)` returns true to stop the scan.
fn scan_escaped(
    b: &[u8],
    track_class: bool,
    mut f: impl FnMut(usize, &[u8], bool) -> bool,
) -> bool {
    let (mut i, mut in_class) = (0usize, false);
    while i < b.len() {
        let c = b[i];
        if c == b'\\' {
            if f(i, b, in_class) {
                return true;
            }
            i += 2;
            continue;
        }
        if f(i, b, in_class) {
            return true;
        }
        if track_class {
            if c == b'[' {
                in_class = true;
            } else if c == b']' {
                in_class = false;
            }
        }
        i += 1;
    }
    false
}

/// Leading prefix/dialect: returns `(scan_start, bre, ere)` and skips the
/// embedded `(?letters)` option group the way `-about` lexing does.
fn about_prefix(pat: &str) -> (usize, bool, bool) {
    let quoted = pat.starts_with("***=");
    let specific = pat.starts_with("***:");
    let mut i = if quoted || specific { 4 } else { 0 };
    let p = if specific { &pat[4..] } else { pat };
    let (mut bre, mut ere) = (false, false);
    if let Some(rest) = p.strip_prefix("(?") {
        if let Some(end) = rest.find(')') {
            let letters = &rest[..end];
            if letters.chars().all(|c| c.is_ascii_alphabetic()) {
                bre = letters.contains('b');
                ere = !bre && letters.contains('e');
            }
        }
    }
    if !quoted {
        let b = pat.as_bytes();
        if b.get(i) == Some(&b'(') && b.get(i + 1) == Some(&b'?') {
            let mut j = i + 2;
            while j < b.len() && b[j].is_ascii_alphabetic() {
                j += 1;
            }
            if b.get(j) == Some(&b')') {
                i = j + 1;
            }
        }
    }
    (i, bre, ere)
}

/// Scan a decimal run at `*j`, advancing past it; returns (value, had_digit).
fn scan_dec_digits(b: &[u8], j: &mut usize) -> (u32, bool) {
    let start = *j;
    let mut v = 0u32;
    while *j < b.len() && b[*j].is_ascii_digit() {
        v = v.saturating_mul(10).saturating_add((b[*j] - b'0') as u32);
        *j += 1;
    }
    (v, *j > start)
}

/// Optional `,n` tail of a bound after the leading decimal run.
fn scan_bound_list(b: &[u8], j: &mut usize, m: u32) -> (u32, bool) {
    let mut n = m;
    let mut unbounded = false;
    if *j < b.len() && b[*j] == b',' {
        *j += 1;
        let (v, had_n) = scan_dec_digits(b, j);
        if had_n {
            n = v;
        } else {
            unbounded = true;
        }
    }
    (n, unbounded)
}

/// Shared bounds-validity check for `{m}`, `{m,}`, `{m,n}`: `m`/`n` cap at
/// 255 and `m <= n`.  `m` must be present; `n` may omit.
fn valid_bound_range(m: u32, n: u32, unbounded: bool) -> bool {
    m <= 255 && (unbounded || n <= 255) && m <= n
}

/// `{m}` / `{m,}` / `{m,n}`（ARE/ERE），返回 `}` 之后的位置。
fn about_valid_bound(b: &[u8], i: usize) -> Option<usize> {
    let mut j = i + 1;
    let (m, had_m) = scan_dec_digits(b, &mut j);
    if !had_m {
        return None;
    }
    let (n, unbounded) = scan_bound_list(b, &mut j, m);
    if j >= b.len() || b[j] != b'}' || !valid_bound_range(m, n, unbounded) {
        return None;
    }
    Some(j + 1)
}

/// BRE `\{m,n\}`，返回 `\}` 之后的位置（m 可省略）。
fn about_valid_bre_bound(b: &[u8], i: usize) -> Option<usize> {
    if i + 1 >= b.len() || b[i] != b'\\' || b[i + 1] != b'{' {
        return None;
    }
    let mut j = i + 2;
    let (m, had_m) = scan_dec_digits(b, &mut j);
    if !had_m && (j >= b.len() || b[j] != b',') {
        return None;
    }
    let (n, unbounded) = scan_bound_list(b, &mut j, m);
    if j + 1 >= b.len() || b[j] != b'\\' || b[j + 1] != b'}' {
        return None;
    }
    if !valid_bound_range(m, n, unbounded) {
        return None;
    }
    Some(j + 2)
}

/// 去掉 expanded 模式忽略的空白与 `#` 注释（保留转义字符与字符类
/// 内容），返回 (扫描串, 是否真的忽略过内容)。
fn strip_expanded(pat: &str, escape_in_class: bool) -> (String, bool) {
    let b = pat.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let (mut i, mut in_class, mut ignored) = (0usize, false, false);
    while i < b.len() {
        let c = b[i];
        if in_class {
            if c == b']' {
                in_class = false;
            } else if c == b'\\' && escape_in_class && i + 1 < b.len() {
                out.extend_from_slice(&b[i..i + 2]);
                i += 2;
                continue;
            }
        } else {
            match c {
                b'[' => in_class = true,
                b'\\' if i + 1 < b.len() => {
                    out.extend_from_slice(&b[i..i + 2]);
                    i += 2;
                    continue;
                }
                b'#' => {
                    ignored = true;
                    while i < b.len() && b[i] != b'\n' {
                        i += 1;
                    }
                    if i < b.len() {
                        i += 1;
                    }
                    continue;
                }
                c if c.is_ascii_whitespace() => {
                    ignored = true;
                    i += 1;
                    continue;
                }
                _ => {}
            }
        }
        out.push(c);
        i += 1;
    }
    (
        String::from_utf8(out).unwrap_or_else(|_| pat.to_string()),
        ignored,
    )
}

/// 字符类里出现反斜杠（任意方言）→ REG_UBBS。`***=` 字面模式除外。
fn pattern_has_class_backslash(pat: &str) -> bool {
    !pat.starts_with("***=")
        && scan_escaped(pat.as_bytes(), true, |i, b, in_class| {
            in_class && b[i] == b'\\'
        })
}

/// 扫描 pattern（跳过前缀/字符类/转义）收集 -about 语法位。
fn about_lex(pat: &str, mut i: usize, bre: bool, ere: bool) -> AboutLex {
    let mut out = AboutLex::default();
    let b = pat.as_bytes();
    if pat.starts_with("***=") {
        out.unspec = i >= b.len();
        return out;
    }
    let are = !bre && !ere;
    if i >= b.len() {
        out.unspec = true;
        return out;
    }
    let mut in_class = false;
    // 上一个 token 是否可作分支端点（用于空分支 UUNSPEC）。
    let mut prev_atom = false;
    while i < b.len() {
        let c = b[i];
        if in_class {
            if c == b']' {
                in_class = false;
            }
            i += 1;
            continue;
        }
        match c {
            b'[' => {
                in_class = true;
                i += 1;
                prev_atom = true;
            }
            b'\\' if i + 1 < b.len() => {
                let e = b[i + 1];
                if bre {
                    if e.is_ascii_digit() && e != b'0' {
                        out.backref = true;
                    } else if e.is_ascii_alphanumeric() {
                        // BRE 没有 `\d` 等转义：`\`+字母数字是
                        // 未指定语法（tclsh: UBSALNUM + UUNSPEC）。
                        out.ubsalnum = true;
                        out.unspec = true;
                    }
                    if e == b'{' {
                        if let Some(end) = about_valid_bre_bound(b, i) {
                            out.bounds = true;
                            i = end;
                            prev_atom = true;
                            continue;
                        }
                    }
                    if e == b'(' && b.get(i + 2) == Some(&b'\\') && b.get(i + 3) == Some(&b')') {
                        out.unspec = true;
                    }
                    i += 2;
                    prev_atom = true;
                } else {
                    if are && e.is_ascii_digit() && e != b'0' {
                        out.backref = true;
                    } else if ere && e.is_ascii_alphanumeric() {
                        out.ubsalnum = true;
                        out.unspec = true;
                    }
                    i += 2;
                    prev_atom = true;
                }
            }
            b'{' if !bre => {
                if let Some(end) = about_valid_bound(b, i) {
                    out.bounds = true;
                    i = end;
                } else {
                    out.braces = true;
                    out.unspec = true;
                    i += 1;
                }
                prev_atom = true;
            }
            b'(' if !bre => {
                // 空组 `()` / `(?:)` 是 POSIX 未指定行为。
                if b.get(i + 1) == Some(&b')')
                    || (b.get(i + 1) == Some(&b'?')
                        && b.get(i + 2) == Some(&b':')
                        && b.get(i + 3) == Some(&b')'))
                {
                    out.unspec = true;
                }
                i += 1;
                prev_atom = false;
            }
            b')' if !bre => {
                i += 1;
                prev_atom = true;
            }
            b'|' if !bre => {
                let next = b.get(i + 1).copied();
                if !prev_atom || next.is_none() || next == Some(b'|') || next == Some(b')') {
                    out.unspec = true;
                }
                i += 1;
                prev_atom = false;
            }
            _ => {
                i += 1;
                prev_atom = true;
            }
        }
    }
    out
}

/// Constructs POSIX ERE cannot express (Perl classes like `\d`,
/// lookaround, `(?` groups)?  Non-greedy quantifiers count too.
fn pattern_is_nonposix(pat: &str, nongreedy: bool) -> bool {
    // `***=` / `***:` 元语法本身就是非 POSIX 扩展。
    nongreedy
        || pat.starts_with("***=")
        || pat.starts_with("***:")
        || scan_escaped(pat.as_bytes(), true, |i, b, in_class| {
            if b[i] == b'\\' {
                b.get(i + 1).is_some_and(|c| c.is_ascii_alphanumeric())
            } else {
                b[i] == b'(' && !in_class && b.get(i + 1) == Some(&b'?')
            }
        })
}

/// `(?=` / `(?!` outside classes and escapes（-about 的
/// REG_ULOOKAHEAD；语法上是 non-POSIX，与 REG_UNONPOSIX 并列输出）。
fn pattern_has_lookahead(pat: &str, bre: bool, ere: bool) -> bool {
    !pat.starts_with("***=")
        && !bre
        && !ere
        && scan_escaped(pat.as_bytes(), true, |i, b, in_class| {
            !in_class
                && b[i] == b'('
                && b.get(i + 1) == Some(&b'?')
                && matches!(b.get(i + 2), Some(b'=') | Some(b'!'))
        })
}

/// Tcl 里 REG_ULOCALE 表示用到了 Unicode 依赖的类：Perl 类
/// `\d\s\w` 及其反集、词断言 `\y\m\M\Y`、POSIX `[[:class:]]`。
/// `-nocase` 本身不产生该标志（tclsh 8.6.17 实测）。
fn pattern_uses_ulocale(pat: &str, bre: bool, ere: bool) -> bool {
    let escapes_locale = !bre && !ere;
    !pat.starts_with("***=")
        && scan_escaped(pat.as_bytes(), false, |i, b, _| {
            if b[i] == b'\\' {
                escapes_locale
                    && b.get(i + 1).is_some_and(|c| {
                        matches!(
                            c,
                            b'd' | b'D' | b's' | b'S' | b'w' | b'W' | b'y' | b'm' | b'M' | b'Y'
                        )
                    })
            } else {
                b[i] == b'[' && b.get(i + 1) == Some(&b'[') && b.get(i + 2) == Some(&b':')
            }
        })
}

/// ERE 方言（`(?e)` / `***:(?e)`）下存在多余的 `)`——tclsh 把它当
/// 字面字符并在 -about 里报 REG_UPBOTCH。
fn pattern_has_upbotch(pat: &str, start: usize, ere: bool) -> bool {
    if !ere {
        return false;
    }
    let mut depth = 0usize;
    scan_escaped(&pat.as_bytes()[start..], true, |i, b, in_class| {
        if in_class {
            return false;
        }
        match b[i] {
            b'(' => {
                depth += 1;
                false
            }
            b')' if depth == 0 => true,
            b')' => {
                depth -= 1;
                false
            }
            _ => false,
        }
    })
}

// ── Zero-JS direct ABI v2 (guest table-slot call + direct guest imports) ────
// 模块导出 rtcl_mod_call(op) -> i32；guest 经 __indirect_function_table 槽
// 直调。参数/结果不经过 JS 堆：模块从 guest raw exports（wasm-to-wasm 直连
// import）按字节拉取实参、写回结果。
#[link(wasm_import_module = "rtcl")]
extern "C" {
    fn rtcl_arg_count() -> i32;
    fn rtcl_arg_len(i: i32) -> i32;
    fn rtcl_arg_byte(i: i32, pos: i32) -> i32;
    fn rtcl_out_byte(b: i32);
    fn rtcl_out_i32(v: i32);
}

fn emit_bytes(b: &[u8]) {
    for &x in b {
        unsafe { rtcl_out_byte(i32::from(x)) };
    }
}

fn emit_text(s: &str) {
    emit_bytes(s.as_bytes());
}

fn emit_i32(v: i32) {
    unsafe { rtcl_out_i32(v) };
}

fn guest_arg(i: i32) -> Vec<u8> {
    let n = unsafe { rtcl_arg_len(i) };
    if n <= 0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(n as usize);
    for p in 0..n {
        let b = unsafe { rtcl_arg_byte(i, p) };
        if b < 0 {
            break;
        }
        out.push(b as u8);
    }
    out
}

fn direct_envelope(args: &[Vec<u8>]) -> Vec<u8> {
    let mut v = Vec::new();
    put_u32(&mut v, args.len() as u32);
    for a in args {
        put_u32(&mut v, a.len() as u32);
        v.extend_from_slice(a);
    }
    v
}

struct DirectReader<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> DirectReader<'a> {
    fn new(b: &'a [u8]) -> Self {
        Self { b, p: 0 }
    }
    fn u32(&mut self) -> Option<u32> {
        let end = self.p.checked_add(4)?;
        let s = self.b.get(self.p..end)?;
        self.p = end;
        Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn i32(&mut self) -> Option<i32> {
        self.u32().map(|v| v as i32)
    }
    fn rec(&mut self) -> Option<&'a [u8]> {
        let n = self.u32()? as usize;
        let end = self.p.checked_add(n)?;
        let s = self.b.get(self.p..end)?;
        self.p = end;
        Some(s)
    }
}

#[no_mangle]
pub extern "C" fn rtcl_mod_call(op: i32) -> i32 {
    let n = unsafe { rtcl_arg_count() };
    if n < 0 || n > 32 {
        emit_text("spencermod: bad argument count");
        return 1;
    }
    let mut args = Vec::with_capacity(n as usize);
    for i in 0..n {
        args.push(guest_arg(i));
    }
    let input = direct_envelope(&args);
    let res = match op {
        0 => {
            if args.len() != 5 {
                emit_text("spencermod::exec expects 5 arguments");
                return 1;
            }
            run(&input)
        }
        1 => {
            if args.len() != 2 {
                emit_text("spencermod::about expects 2 arguments");
                return 1;
            }
            about_run(&input)
        }
        _ => {
            emit_text("spencermod: unknown operation");
            return 1;
        }
    };
    let mut r = DirectReader::new(&res);
    let Some(tag) = r.u32() else {
        emit_text("spencermod: malformed result envelope");
        return 1;
    };
    if tag == 1 {
        let _ = r.u32();
        let _ = r.rec();
        let msg = r.rec().unwrap_or(b"regular expression error");
        emit_text("couldn't compile regular expression pattern: ");
        emit_bytes(msg);
        return 1;
    }
    if tag != 0 {
        emit_text("spencermod: unknown result tag");
        return 1;
    }
    if op == 0 {
        let (Some(ng), Some(nm)) = (r.u32(), r.u32()) else {
            emit_text("spencermod: truncated exec result");
            return 1;
        };
        emit_i32(nm as i32);
        emit_text(" ");
        emit_i32(ng as i32);
        let pairs = (nm as usize).saturating_mul(ng as usize);
        for _ in 0..pairs {
            let (Some(s), Some(e)) = (r.i32(), r.i32()) else {
                emit_text("spencermod: truncated span table");
                return 1;
            };
            emit_text(" ");
            emit_i32(s);
            emit_text(" ");
            emit_i32(e);
        }
        0
    } else {
        let (Some(ng), Some(nf)) = (r.u32(), r.u32()) else {
            emit_text("spencermod: truncated about result");
            return 1;
        };
        emit_i32(ng as i32);
        for _ in 0..nf {
            let Some(flag) = r.rec() else {
                emit_text("spencermod: truncated flag list");
                return 1;
            };
            emit_text(" ");
            emit_bytes(flag);
        }
        0
    }
}
