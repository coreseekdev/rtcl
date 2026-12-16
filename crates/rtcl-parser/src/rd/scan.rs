//! Shared Tcl boundary-scanning primitives — the single rule source for
//! `[...]` / `{...}` / `"..."` / `${...}` region pairing (ARCH-TODO G1
//! 结构项 1.4).
//!
//! 五套边界扫描器（主扫描器 rd/word.rs、`info complete`
//! completeness.rs、expr 预检 rtcl-vm expr_check.rs、expr 求值器
//! expr.rs、subst misc.rs）此前各自实现配对循环，规则漂移已实测出七
//! 处分歧（2026-12-06 oracle 对拍，见 judge/probes/g1_scan_rules_matrix.tcl）。
//! 收敛后它们全部委托本模块的无分配 skip_*：索引进出，文本由调用方
//! 自行切片。
//!
//! 规则以 oracle（tclParse.c ParseCommand/ParseTokens）为钉，要点：
//! * 引号只在词首开（词中 `"` 是普通字符，`llength a"b` 钉形）；
//! * 花括号词只在词首开，词中 `{` 是普通字符（`set x a{b;puts hi}c`
//!   于 `;` 处分割，m1 钉形）——但 `${` 的变量名区域任意位置配对
//!   （ParseVarName，z2/y4 钉形）；
//! * `[...]` 内是完整脚本律：命令起始位注释（p3c 钉形）、词首引号/
//!   花括号、`$` 引用恒解析——其 `(`-下标文本吞掉 `]`（x1 钉形）、
//!   bad-index 字符硬解析错（n8 钉形）；subst 的 -nobackslashes 只
//!   抑制顶层替换，内部边界恒标准语义（n6 钉形）；
//! * 引号/花括号闭合后多余字符 = 硬解析错（非 incomplete，p1a 钉形
//!   `info complete {set v "ab"cd}` → 1）；
//! * `{*}` 词首展开标记（zd9 钉形）；
//! * EOF 归因 = 最内层未闭合 `[`（globprobe 钉形），嵌套上限
//!   SUB_NEST_LIMIT。

/// Command-substitution nesting a script may contain: tclsh's evaluation
/// nesting limit (it reports `too many nested evaluations` past it).
///
/// The whole chain below a bracket lies inside that bracket, so the
/// outermost scan sees the full depth in one pass. Refusing it there —
/// before any per-level re-parse (quadratic) or native recursion (the
/// compiler inlining each level, the tree engine evaluating each level)
/// runs — is what keeps `[list [list [ … 20,000 deep …` from aborting.
/// Moved here from rd/word.rs with the enforcement (G1 1.4).
pub(crate) const SUB_NEST_LIMIT: usize = 1000;

/// Rule-relevant source text: one rule byte per position. ASCII
/// specials are verbatim; any non-ASCII char maps to `0x80`, which no
/// rule branches on — so `&[u8]` and `&[char]` sources drive the same
/// loops.
pub trait ScanSrc: Copy {
    fn len(self) -> usize;
    fn at(self, i: usize) -> u8;
}

impl ScanSrc for &[u8] {
    #[inline]
    fn len(self) -> usize {
        self.len()
    }
    #[inline]
    fn at(self, i: usize) -> u8 {
        self[i]
    }
}

impl ScanSrc for &[char] {
    #[inline]
    fn len(self) -> usize {
        self.len()
    }
    #[inline]
    fn at(self, i: usize) -> u8 {
        match self[i] {
            c if (c as u32) < 0x80 => c as u8,
            _ => 0x80,
        }
    }
}

// 字节串字面量是 &[u8; N]——测试（以及任意调用点）无需手工切片.
impl<const N: usize> ScanSrc for &[u8; N] {
    #[inline]
    fn len(self) -> usize {
        N
    }
    #[inline]
    fn at(self, i: usize) -> u8 {
        self[i]
    }
}

/// Why a boundary scan failed.
///
/// * `offset` — the position to blame in error reports (the opener, the
///   innermost unclosed `[`, or the offending byte).
/// * `end` — where the scan stopped (= source length for EOF failures).
/// * `incomplete` — Tcl's `parsePtr->incomplete`: true for regions left
///   open (more input could complete them), false for hard parse errors
///   (extra characters, bad array-index characters). `info complete` is
///   `!incomplete` (CommandComplete — oracle p1a/n8 钉形), not "no error".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanFail {
    pub message: &'static str,
    pub offset: usize,
    pub end: usize,
    pub incomplete: bool,
}

/// How a single command inside a bracket region ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmdEnd {
    /// At a `;` or line break — the command is complete, the bracket
    /// continues. The value is the separator's own offset.
    Separator(usize),
    /// At the `]` that closes the enclosing command substitution. The
    /// value is the `]`'s offset.
    Close(usize),
}

/// Recognize a raw-string opener at byte `i` when raw syntax is enabled:
/// `"""` (k=0) or `"` + k `#` + `""` (k>=1).  Returns (hash_count, opener_len).
pub fn raw_opener_at<S: ScanSrc>(b: S, i: usize) -> Option<(usize, usize)> {
    if i >= b.len() || b.at(i) != b'"' {
        return None;
    }
    let mut j = i + 1;
    let mut k = 0usize;
    while j < b.len() && b.at(j) == b'#' {
        j += 1;
        k += 1;
    }
    if j + 1 < b.len() && b.at(j) == b'"' && b.at(j + 1) == b'"' {
        Some((k, j + 2 - i))
    } else {
        None
    }
}

/// Scan a raw-string literal starting at `open` (opener length `open_len`,
/// hash count `hashes`), returning the index just past its closing
/// delimiter.  Content is literal in every respect.
pub fn skip_raw_string<S: ScanSrc>(
    b: S,
    open: usize,
    hashes: usize,
    open_len: usize,
) -> Result<usize, ScanFail> {
    let mut j = open + open_len;
    while j < b.len() {
        if b.at(j) == b'"' && j + 1 < b.len() && b.at(j + 1) == b'"' {
            if hashes == 0 {
                if j + 2 < b.len() && b.at(j + 2) == b'"' {
                    return Ok(j + 3);
                }
            } else {
                let mut k = j + 2;
                let mut n = 0usize;
                while n < hashes && k < b.len() && b.at(k) == b'#' {
                    k += 1;
                    n += 1;
                }
                if n == hashes && k < b.len() && b.at(k) == b'"' {
                    return Ok(k + 1);
                }
            }
        }
        j += 1;
    }
    Err(ScanFail {
        message: "missing close-raw-string",
        offset: open,
        end: b.len(),
        incomplete: true,
    })
}

/// Skip a `{...}` region from its opening `{`, returning the index just
/// past the matching `}`. Depth pairing; `\X` skips the escaped char so
/// `\{`/`\}` never count. `missing` is the EOF failure message
/// ("missing close-brace" for words, "missing close-brace for variable
/// name" after `$` — oracle y4 钉形).
pub fn skip_braced<S: ScanSrc>(
    b: S,
    open: usize,
    missing: &'static str,
) -> Result<usize, ScanFail> {
    let mut i = open + 1;
    let mut depth: u32 = 1;
    while i < b.len() {
        match b.at(i) {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Ok(i + 1);
                }
            }
            b'\\' => i += 1,
            _ => {}
        }
        i += 1;
    }
    Err(ScanFail {
        message: missing,
        offset: open,
        end: b.len(),
        incomplete: true,
    })
}

/// Skip a `"..."` region from its opening `"`, returning the index just
/// past the closing `"`. `\X` skips the escaped char; `[` at any position
/// opens a nested command substitution (tclParse ParseQuotedString →
/// ParseTokens: `[` 属 TYPE_SUBS，词内恒生效——globprobe gp_2 钉形).
pub fn skip_quoted<S: ScanSrc>(b: S, open: usize, depth: usize) -> Result<usize, ScanFail> {
    skip_quoted_raw(b, open, depth, false)
}

fn skip_quoted_raw<S: ScanSrc>(
    b: S,
    open: usize,
    depth: usize,
    raw_strings: bool,
) -> Result<usize, ScanFail> {
    let mut i = open + 1;
    while i < b.len() {
        match b.at(i) {
            b'"' => return Ok(i + 1),
            b'\\' => i += 1,
            b'[' => {
                i = skip_bracket_script_raw(b, i, depth + 1, raw_strings)?;
                continue;
            }
            b'$' => {
                // tclParse.c ParseQuote 的左到右 token 律：引号内容里的
                // `$` 引用在闭合引号之前经 ParseVarName 解析——下标里的
                // 非法字符（`(`/`"`/`{`/`}`）= 硬解析错，先于「缺引号」
                // 的 incomplete 判定（oracle `set x [ " $({}$x)\a\t` 的
                // info complete = 1 钉形 2026-12-09）。
                i = skip_var_ref_raw(b, i, depth, raw_strings)?;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    Err(ScanFail {
        message: "missing \"",
        offset: open,
        end: b.len(),
        incomplete: true,
    })
}

/// Skip a `#` comment starting at `hash` (a command-start position),
/// returning the index just past it — end of line, or end of input.
/// A backslash-newline continues the comment (`# \\\n}` 的 `}` 是注释
/// 字面，oracle 钉形)；`\r\n` 对同样续行.
pub fn skip_comment<S: ScanSrc>(b: S, hash: usize) -> usize {
    let mut i = hash + 1;
    while i < b.len() {
        if b.at(i) == b'\\'
            && i + 1 < b.len()
            && (b.at(i + 1) == b'\n'
                || (b.at(i + 1) == b'\r' && i + 2 < b.len() && b.at(i + 2) == b'\n'))
        {
            i += if b.at(i + 1) == b'\r' { 3 } else { 2 };
            continue;
        }
        if b.at(i) == b'\n' || b.at(i) == b'\r' {
            return i;
        }
        i += 1;
    }
    i
}

/// May the byte at `i` follow a closed word inside a bracket?  Mirrors
/// Cursor::at_end_of_command(true) + next_is_line_white + the
/// backslash-continuation case of check_no_trailing_garbage.  空白集合 =
/// tclCharTypeTable TYPE_SPACE（space/tab/**VT 0x0b**/FF/CR——g2 钉形
/// 2026-12-14）+ 换行/`;`；expr_check::word_trailer 逐字节镜像此集合
/// （两侧同改保持互为镜像）.
fn is_word_trailer<S: ScanSrc>(b: S, i: usize) -> bool {
    if i >= b.len() {
        return true;
    }
    match b.at(i) {
        b' ' | b'\t' | 0x0b | 0x0c | b'\r' | b'\n' | b';' | b']' => true,
        b'\\' => {
            // Line continuation right after the closer is whitespace
            // (parseOld-7.11).
            i + 1 < b.len()
                && (b.at(i + 1) == b'\n'
                    || (b.at(i + 1) == b'\r' && i + 2 < b.len() && b.at(i + 2) == b'\n'))
        }
        _ => false,
    }
}

/// tclParse.c 的 `{*}` 判定（word.rs 原实现平移）：词首 `{` 的内容恰为
/// `*` 且其后**零空白**（`0 == ParseWhiteSpace(termPtr, …)`）且 type !=
/// TYPE_COMMAND_END 时为展开前缀（tclParse.c 330-346 行，g2 钉形
/// 2026-12-14：VT/FF 都是 TYPE_SPACE、`\`+LF 续行被 ParseWhiteSpace
/// 消费——三者都使 scanned>0 → 非展开；`\`+ 非 LF = scanned==0 → 展开；
/// `\` 恰在 EOF = consumed `\` 后 break → 非展开）.
fn is_expand_marker<S: ScanSrc>(b: S, i: usize) -> bool {
    if b.len() < i + 4 || b.at(i + 1) != b'*' || b.at(i + 2) != b'}' {
        return false;
    }
    match b.at(i + 3) {
        b' ' | b'\t' | 0x0b | 0x0c | b'\r' | b'\n' | b';' => false,
        b'\\' => !(i + 4 < b.len() && b.at(i + 4) == b'\n') && i + 4 < b.len(),
        _ => true,
    }
}

#[inline]
fn is_name_start(b0: u8, b1: Option<u8>) -> bool {
    b0.is_ascii_alphanumeric() || b0 == b'_' || (b0 == b':' && b1 == Some(b':'))
}

/// The `$` reference forms, for boundary purposes: `${name}`, `$name`,
/// `$name(index)` — the index text swallows `]` (it belongs to the
/// variable reference, not the enclosing bracket: x1 钉形
/// `[expr $x(a]b)+1]` 的内容是整个 `expr $x(a]b)+1`；top-level 的
/// 未闭下标等待更多输入（n2 钉形）. Returns the index just past the
/// reference.
pub fn skip_var_ref<S: ScanSrc>(b: S, dollar: usize, depth: usize) -> Result<usize, ScanFail> {
    skip_var_ref_raw(b, dollar, depth, false)
}

/// Option-aware [`skip_var_ref`].
pub fn skip_var_ref_with_options<S: ScanSrc>(
    b: S,
    dollar: usize,
    depth: usize,
    raw_strings: bool,
) -> Result<usize, ScanFail> {
    skip_var_ref_raw(b, dollar, depth, raw_strings)
}

fn skip_var_ref_raw<S: ScanSrc>(
    b: S,
    dollar: usize,
    depth: usize,
    raw_strings: bool,
) -> Result<usize, ScanFail> {
    let mut i = dollar + 1;
    if i >= b.len() {
        return Ok(dollar + 1); // orphan `$` is literal
    }
    if b.at(i) == b'{' {
        return skip_braced(b, i, "missing close-brace for variable name");
    }
    // Empty-name array (tclParse.c:1450 "Support for empty array names
    // here"): `$` followed directly by `(` = empty name + index scan
    // (`$(x)` is `${}(x)`; the jimtcl `$(expr)` sugar was removed per X2).
    if b.at(i) == b'(' {
        return skip_var_index_raw(b, i, depth, raw_strings);
    }
    // Bare name: ASCII alphanumerics, `_`, and `::` runs (parse_dollar's
    // is_var_start/is_varname_char; non-ASCII names require braces).
    if !is_name_start(
        b.at(i),
        if i + 1 < b.len() {
            Some(b.at(i + 1))
        } else {
            None
        },
    ) {
        return Ok(dollar + 1); // orphan `$` is literal
    }
    while i < b.len() {
        let c = b.at(i);
        if c == b':' && i + 1 < b.len() && b.at(i + 1) == b':' {
            i += 2;
        } else if c.is_ascii_alphanumeric() || c == b'_' {
            i += 1;
        } else {
            break;
        }
    }
    if i < b.len() && b.at(i) == b'(' {
        return skip_var_index_raw(b, i, depth, raw_strings);
    }
    Ok(i)
}

/// Scan an array index from its opening `(` — 9.1 grammar
/// (tclParse.c TYPE_BAD_ARRAY_INDEX = paren/quote/brace): the index text
/// runs to the first `)` (g10x 钉形 `$a(b)c)` → 下标 `b`、`c)` 字面)，
/// swallows `]` (x1 钉形) and nested `$`/`[..]`，而 `(`/`"`/`{`/`}`
/// 是硬解析错（n8/g7x/g8x/g9x 钉形，NOT incomplete）；EOF 等待更多
/// 输入（n2 钉形）。Returns the index just past the `)`.
pub fn skip_var_index<S: ScanSrc>(b: S, paren: usize, depth: usize) -> Result<usize, ScanFail> {
    skip_var_index_raw(b, paren, depth, false)
}

/// Option-aware [`skip_var_index`]: nested `[...]` scripts inside the
/// index honor the raw-string syntax when `raw_strings` is enabled.
pub fn skip_var_index_with_options<S: ScanSrc>(
    b: S,
    paren: usize,
    depth: usize,
    raw_strings: bool,
) -> Result<usize, ScanFail> {
    skip_var_index_raw(b, paren, depth, raw_strings)
}

fn skip_var_index_raw<S: ScanSrc>(
    b: S,
    paren: usize,
    depth: usize,
    raw_strings: bool,
) -> Result<usize, ScanFail> {
    let mut i = paren + 1;
    while i < b.len() {
        match b.at(i) {
            b')' => return Ok(i + 1),
            b'\\' => i += 1,
            b'[' => {
                i = skip_bracket_script_raw(b, i, depth + 1, raw_strings)?;
                continue;
            }
            b'$' => {
                i = skip_var_ref_raw(b, i, depth, raw_strings)?;
                continue;
            }
            b'(' | b'"' | b'{' | b'}' => {
                return Err(ScanFail {
                    message: "invalid character in array index",
                    offset: paren,
                    end: i + 1,
                    incomplete: false,
                });
            }
            _ => {}
        }
        i += 1;
    }
    Err(ScanFail {
        message: "missing )",
        offset: paren,
        end: b.len(),
        incomplete: true,
    })
}

/// Walk one command of a bracket region from `start`, with the full
/// Tcl word rules (tclParse.c ParseCommand 的词循环): command-start
/// comments, word-start quotes/braces, `{*}` expansion, trailing-garbage
/// checks, `$` references, backslash-escapes.  Stops at the command
/// separator or at the bracket's closing `]`.  `bracket_open` is the `[`
/// this command belongs to, for EOF blame.
pub fn skip_command<S: ScanSrc>(
    b: S,
    start: usize,
    bracket_open: usize,
    depth: usize,
) -> Result<CmdEnd, ScanFail> {
    skip_command_raw(b, start, bracket_open, depth, false)
}

fn skip_command_raw<S: ScanSrc>(
    b: S,
    start: usize,
    bracket_open: usize,
    depth: usize,
    raw_strings: bool,
) -> Result<CmdEnd, ScanFail> {
    let mut i = start;
    // 命令起始位（注释可起）：进入 `[` 后 / 分隔符之后。
    let mut at_cmd_start = true;
    // 词首位（`"`/`{` 开词）：空白 / 分隔符 / 嵌套 `[` 之后.
    let mut at_word_start = true;
    while i < b.len() {
        match b.at(i) {
            // 空白 = tclCharTypeTable TYPE_SPACE（含 VT 0x0b，g2 钉形
            // 2026-12-14）。
            b' ' | b'\t' | 0x0b | 0x0c | b'\r' => {
                i += 1;
                at_word_start = true;
            }
            b'\n' | b';' => return Ok(CmdEnd::Separator(i)),
            b'#' if at_cmd_start => {
                i = skip_comment(b, i);
            }
            b'"' if at_word_start => {
                at_cmd_start = false;
                let raw_open = if raw_strings {
                    raw_opener_at(b, i)
                } else {
                    None
                };
                if let Some((hashes, open_len)) = raw_open {
                    i = skip_raw_string(b, i, hashes, open_len)?;
                    if !is_word_trailer(b, i) {
                        return Err(ScanFail {
                            message: "extra characters after close-raw-string",
                            offset: i,
                            end: i,
                            incomplete: false,
                        });
                    }
                } else {
                    i = skip_quoted_raw(b, i, depth, raw_strings)?;
                    // tclParse.c:279 — 每条命令的解析在 braced/quoted 词闭合
                    // 而无终止符跟随时报 extra characters（audit-A a10 钉形）。
                    if !is_word_trailer(b, i) {
                        return Err(ScanFail {
                            message: "extra characters after close-quote",
                            offset: i,
                            end: i,
                            incomplete: false,
                        });
                    }
                }
                at_word_start = false;
            }
            b'{' if at_word_start => {
                at_cmd_start = false;
                if is_expand_marker(b, i) {
                    i += 3;
                    at_word_start = true; // 展开词的其余部分重新起词
                    continue;
                }
                i = skip_braced(b, i, "missing close-brace")?;
                if !is_word_trailer(b, i) {
                    return Err(ScanFail {
                        message: "extra characters after close-brace",
                        offset: i,
                        end: i,
                        incomplete: false,
                    });
                }
                at_word_start = false;
            }
            b'[' => {
                // 嵌套命令替换：递归扫描到其 `]`（原 opener-stack 展平
                // 循环的递归等价——内容首词起词、闭合后非词首）.
                at_cmd_start = false;
                i = skip_bracket_script_raw(b, i, depth + 1, raw_strings)?;
                at_word_start = false;
            }
            b'$' => {
                at_cmd_start = false;
                i = skip_var_ref_raw(b, i, depth, raw_strings)?;
                at_word_start = false;
            }
            b'\\' => {
                at_cmd_start = false;
                i += 1;
                // backslash-newline is whitespace (line continuation):
                // the next token starts a fresh word (`list a\<NL>{b]}` 钉形).
                let continuation = i < b.len()
                    && (b.at(i) == b'\n'
                        || (b.at(i) == b'\r' && i + 1 < b.len() && b.at(i + 1) == b'\n'));
                if continuation {
                    i += if b.at(i) == b'\r' { 2 } else { 1 };
                } else if i < b.len() {
                    i += 1;
                }
                at_word_start = continuation;
            }
            b']' => return Ok(CmdEnd::Close(i)),
            _ => {
                at_cmd_start = false;
                at_word_start = false;
                i += 1;
            }
        }
    }
    Err(ScanFail {
        message: "missing close-bracket",
        offset: bracket_open,
        end: b.len(),
        incomplete: true,
    })
}

/// Skip a `[...]` command substitution from its opening `[`, returning
/// the index just past the terminating `]`.  The content is a full
/// script region (skip_command per command).  On EOF the blame is the
/// **innermost still-unclosed `[`** — nested failures propagate their
/// own blame unchanged (globprobe 钉形).
pub fn skip_bracket_script<S: ScanSrc>(b: S, open: usize, depth: usize) -> Result<usize, ScanFail> {
    skip_bracket_script_raw(b, open, depth, false)
}

/// Option-aware [`skip_bracket_script`]: with `raw_strings` enabled,
/// raw-string words inside the bracket script are scanned literally and
/// their contents cannot terminate the bracket.
pub fn skip_bracket_script_with_options<S: ScanSrc>(
    b: S,
    open: usize,
    depth: usize,
    raw_strings: bool,
) -> Result<usize, ScanFail> {
    skip_bracket_script_raw(b, open, depth, raw_strings)
}

fn skip_bracket_script_raw<S: ScanSrc>(
    b: S,
    open: usize,
    depth: usize,
    raw_strings: bool,
) -> Result<usize, ScanFail> {
    if depth >= SUB_NEST_LIMIT {
        return Err(ScanFail {
            message: "too many nested evaluations (infinite loop?)",
            offset: open,
            end: b.len(),
            incomplete: true,
        });
    }
    let mut i = open + 1;
    loop {
        match skip_command_raw(b, i, open, depth, raw_strings)? {
            // `\r\n` 不会作为 Separator 出现（skip_command 只报 `\n` 与
            // `;`；`\r` 是词间空白），单字节步进恒正确。
            CmdEnd::Separator(j) => i = j + 1,
            CmdEnd::Close(j) => return Ok(j + 1),
        }
    }
}

/// Absolute 1-based line number of byte `pos` under the tokenizer's
/// newline rules: `\n` and the `\r` of a `\r\n` pair each raise the line
/// by one; a standalone `\r` does not (Token::CarriageReturn).
pub fn line_at(b: &[u8], pos: usize) -> usize {
    let mut line = 1;
    let mut i = 0;
    while i < pos {
        match b[i] {
            b'\n' => {
                line += 1;
                i += 1;
            }
            b'\r' => {
                if i + 1 < pos && b[i + 1] == b'\n' {
                    line += 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    line
}

/// Find the `(content_start, content_end)` byte offsets of element `target_idx`
/// inside a Tcl list string `list_str` (stripping outer `{`/`}` or `"`/`"` when
/// delimited). Single scanning source of truth (ARCH-TODO G1) shared by
/// TIP #280 `{*}` expansion, `switch` single-body lists, and `apply` lambdas.
pub fn list_element_byte_span(list_str: &str, target_idx: usize) -> Option<(usize, usize)> {
    let b = list_str.as_bytes();
    let len = b.len();
    let mut i = 0usize;
    let mut idx = 0usize;
    while i < len {
        while i < len && matches!(b[i], b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c) {
            i += 1;
        }
        if i >= len {
            break;
        }
        let (cs, ce) = match b[i] {
            b'{' => {
                let after = skip_braced(b, i, "").ok()?;
                let start = i + 1;
                let end = after - 1;
                i = after;
                (start, end)
            }
            b'"' => {
                let start = i + 1;
                i += 1;
                let mut closed = None;
                while i < len {
                    if b[i] == b'\\' {
                        i += 2;
                        continue;
                    }
                    if b[i] == b'"' {
                        closed = Some(i);
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                let end = closed?;
                (start, end)
            }
            _ => {
                let start = i;
                while i < len && !matches!(b[i], b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c) {
                    if b[i] == b'\\' {
                        i += 1;
                        if i < len {
                            i += 1;
                        }
                        continue;
                    }
                    i += 1;
                }
                (start, i)
            }
        };
        if idx == target_idx {
            return Some((cs, ce));
        }
        idx += 1;
    }
    None
}

/// Locate `(content_start, content_end)` absolute byte spans of every top-level
/// `[script]` command substitution inside a quoted or bare word source
/// (`word_src`, starting at `word_abs_start` in unit source), in the exact
/// order `parse_quoted_word` / `parse_bare_word` produced `Word::CommandSub`
/// parts. Built directly on [`skip_bracket_script`]/[`skip_braced`]/
/// [`skip_var_index`] (ARCH-TODO G1 single scanning source).
pub fn scan_concat_cmd_subs(word_src: &str, word_abs_start: u32) -> Vec<(u32, u32)> {
    let bytes = word_src.as_bytes();
    let (mut i, end) = if bytes.len() >= 2 && bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"' {
        (1usize, bytes.len() - 1)
    } else {
        (0usize, bytes.len())
    };
    let mut subs = Vec::new();
    while i < end {
        match bytes[i] {
            b'\\' => {
                let mut cur = super::cursor::Cursor::new(&word_src[i..end]);
                let _ = super::escape::backslash_subst(&mut cur);
                i += cur.pos().max(1);
            }
            b'[' => {
                let Ok(after) = skip_bracket_script(&bytes[..end], i, 0) else {
                    break;
                };
                if after >= i + 2 {
                    subs.push((
                        word_abs_start + i as u32 + 1,
                        word_abs_start + after as u32 - 1,
                    ));
                }
                i = after;
            }
            b'$' => {
                i += 1;
                if i >= end {
                    break;
                }
                match bytes[i] {
                    // `$[...]` emits Literal("$") + CommandSub — let next loop handle `[`.
                    b'[' => {}
                    b'{' => {
                        let Ok(after) = skip_braced(&bytes[..end], i, "") else {
                            break;
                        };
                        i = after;
                    }
                    b'(' => {
                        let Ok(after) = skip_var_index(&bytes[..end], i, 0) else {
                            break;
                        };
                        i = after;
                    }
                    _ => {
                        let is_start = bytes[i].is_ascii_alphanumeric()
                            || bytes[i] == b'_'
                            || (bytes[i] == b':' && i + 1 < end && bytes[i + 1] == b':');
                        if is_start {
                            while i < end {
                                if bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' {
                                    i += 1;
                                } else if bytes[i] == b':' && i + 1 < end && bytes[i + 1] == b':' {
                                    i += 2;
                                } else {
                                    break;
                                }
                            }
                            if i < end && bytes[i] == b'(' {
                                if let Ok(after) = skip_var_index(&bytes[..end], i, 0) {
                                    i = after;
                                }
                            }
                        }
                    }
                }
            }
            _ => {
                i += 1;
            }
        }
    }
    subs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn braced_pairs_with_escapes() {
        assert_eq!(skip_braced(b"{a{b}c}", 0, "m").unwrap(), 7);
        assert_eq!(skip_braced(b"{a\\}b}", 0, "m").unwrap(), 6);
        let f = skip_braced(b"{a{b", 0, "m").unwrap_err();
        assert_eq!(f.offset, 0);
        assert!(f.incomplete);
    }

    #[test]
    fn quoted_swallows_brackets() {
        assert_eq!(skip_quoted(b"\"a[b]c\"", 0, 0).unwrap(), 7);
        // 词中 [ 也开命令替换：引号未闭，嵌套括号 EOF 归因于 [
        assert_eq!(
            skip_quoted(b"\"a[b\" ", 0, 0),
            Err(ScanFail {
                message: "missing close-bracket",
                offset: 2,
                end: 6,
                incomplete: true,
            })
        );
    }

    #[test]
    fn command_starts_comments() {
        // p3c 钉形：`[# c]` 的注释吞掉 ] —— 括号未闭.
        let f = skip_bracket_script(b"[# c]", 0, 0).unwrap_err();
        assert_eq!(f.message, "missing close-bracket");
        assert_eq!(f.offset, 0);
        // 注释在续行后仍是注释（} 是注释字面）.
        assert_eq!(
            skip_command(b"# \\\n} x]", 0, 0, 0).unwrap_err().message,
            "missing close-bracket"
        );
    }

    #[test]
    fn var_index_swallows_close_bracket() {
        // x1 钉形：$x(a]b) 的下标吞 ]，] 不闭合外层括号.
        assert_eq!(skip_bracket_script(b"[$x(a]b)+1]", 0, 0).unwrap(), 11);
        // 缺 ) = incomplete（oracle n2 钉形）
        assert!(skip_var_ref(b"$a(", 0, 0).unwrap_err().incomplete);
        // bad index 字符 = 硬解析错（n8 钉形）
        assert!(!skip_var_ref(b"$a(\"x", 0, 0).unwrap_err().incomplete);
    }

    #[test]
    fn midword_quotes_and_braces_are_literal() {
        // 词中引号不开（llength a"b 钉形）：整段一条命令，] 闭合.
        assert_eq!(skip_bracket_script(b"[llength a\"b]", 0, 0).unwrap(), 13);
        // 词中花括号不开（m1 钉形）：; 分割命令.
        assert_eq!(
            skip_command(b"a{b;c]", 0, 0, 0).unwrap(),
            CmdEnd::Separator(3)
        );
    }

    #[test]
    fn trailing_garbage_is_hard_error() {
        let f = skip_command(b"\"ab\"cd]", 0, 0, 0).unwrap_err();
        assert_eq!(f.message, "extra characters after close-quote");
        assert!(!f.incomplete); // p1a：info complete 仍 = 1
    }

    #[test]
    fn expand_marker_and_trailer_rules() {
        // {*} 后跟非空白 = 展开前缀，词重新开始（} 不触发 trailing）.
        assert_eq!(skip_bracket_script(b"[list {*}{a} b]", 0, 0).unwrap(), 15);
    }

    #[test]
    fn vt_is_word_space() {
        // g2 钉形（oracle tclsh9.1 2026-12-14）：VT(0x0b) =
        // tclCharTypeTable TYPE_SPACE——词循环里分词。
        assert_eq!(skip_command(b"a\x0bb]", 0, 0, 0).unwrap(), CmdEnd::Close(3));
        // 闭合词后的 VT 是合法尾随（oracle `[expr "1"<VT>+1]` 不报
        // extra characters）。
        assert!(is_word_trailer(b"\"ab\"\x0bc", 4));
        assert!(is_word_trailer(b"{ab}\x0b", 4));
    }

    #[test]
    fn expand_marker_vt_ff_bs_lf_not_expand() {
        // oracle ParseCommand：`0 == ParseWhiteSpace(termPtr,…)` 才展开
        // ——VT/FF 是 TYPE_SPACE、`\`+LF 与 `\` 恰在 EOF 被消费 → 非展开
        // （oracle 实跑 `[list {*}<VT>{a} b]` = 3 词、`[list {*}\<NL>{a}
        // b]` = 3 词，2026-12-14）；`\`+ 非 LF = scanned==0 → 展开。
        assert!(!is_expand_marker(b"{*}\x0b{a}", 0));
        assert!(!is_expand_marker(b"{*}\x0c{a}", 0));
        assert!(!is_expand_marker(b"{*}\r{a}", 0));
        assert!(!is_expand_marker(b"{*};b", 0));
        assert!(!is_expand_marker(b"{*}\\\n{a}", 0));
        assert!(!is_expand_marker(b"{*}\\", 0));
        assert!(is_expand_marker(b"{*}{a}", 0));
        assert!(is_expand_marker(b"{*}\\x{a}", 0));
        assert!(is_expand_marker(b"{*}\\\r{a}", 0)); // `\`+CR 非 LF → 展开
    }

    #[test]
    fn eof_blames_innermost_bracket() {
        let f = skip_bracket_script(b"[a [b c", 0, 0).unwrap_err();
        assert_eq!(f.offset, 3); // 最内层 [
    }

    #[test]
    fn line_counts_tokenizer_style() {
        assert_eq!(line_at(b"a\r\nb\nc", 6), 3);
        assert_eq!(line_at(b"a\rb", 3), 1); // standalone \r 不升行
    }
}
