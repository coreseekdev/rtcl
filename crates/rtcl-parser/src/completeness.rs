/// Check whether `source` is a complete Tcl script (balanced braces, quotes,
/// and brackets).  Returns `true` if the script can be parsed without needing
/// more input.  Used by `info complete` and multi-line REPL input.
///
/// ARCH-TODO G1 止血（2026-12-06）：重写为单一规则扫描器——
/// * 注释态：`#` 在命令起始位（脚本头 / 换行 / `;` / 进入 `[...]` 后）
///   起注释到行尾，反斜杠续行延展——注释内引号/花括号是字面
///   （oracle 钉形 `# say "hello` / `# {` → complete=1）；
/// * 词首跟踪：`"` 只在词首开字符串（`llength a"b` → 1，词中引号是
///   字面）；花括号任意位置配对（Tcl 解析律）；
/// * `[...]` 递归同规则（`[llength a"b]` 的词中引号不再是字符串起点
///   ——原 skip_brackets 盲计盲扫，与主扫描器规则分叉）。
/// 结构收敛方向（wave 1 项 1.4）：rd/word.rs 为唯一权威规则源，本
/// 文件最终只剩「调主扫描器并丢弃结果」一层。
pub fn is_complete(source: &str) -> bool {
    /// Scan a script region (top level or inside `[...]`) from `i` with
    /// the full Tcl boundary rules.  Returns `Some(index after the
    /// region)` — for bracket regions that is after the terminating
    /// `]` — or `None` if the region is unterminated at EOF.
    fn scan_script(bytes: &[u8], mut i: usize, in_brackets: bool) -> Option<usize> {
        // 命令起始位（注释可起）：脚本头 / 换行 / `;` / 进入 `[` 后。
        let mut at_cmd_start = true;
        // 词首位（`"` 开字符串）：空白 / 换行 / `;` / `[` 之后。
        let mut at_word_start = true;
        while i < bytes.len() {
            match bytes[i] {
                b' ' | b'\t' => {
                    i += 1;
                    at_word_start = true;
                }
                b'\n' | b'\r' | b';' => {
                    i += 1;
                    at_cmd_start = true;
                    at_word_start = true;
                }
                b'#' if at_cmd_start => {
                    // 注释：到行尾；反斜杠续行延展（`# \\\n}` 的 `}` 是
                    // 注释字面）。注释内引号/花括号不参与配对。
                    while i < bytes.len() {
                        if bytes[i] == b'\\'
                            && i + 1 < bytes.len()
                            && (bytes[i + 1] == b'\n'
                                || (bytes[i + 1] == b'\r'
                                    && i + 2 < bytes.len()
                                    && bytes[i + 2] == b'\n'))
                        {
                            i += if bytes[i + 1] == b'\r' { 3 } else { 2 };
                            continue;
                        }
                        if bytes[i] == b'\n' || bytes[i] == b'\r' {
                            break;
                        }
                        i += 1;
                    }
                }
                b'"' if at_word_start => {
                    at_cmd_start = false;
                    at_word_start = false;
                    i += 1;
                    i = skip_quotes(bytes, i)?;
                }
                b'{' => {
                    at_cmd_start = false;
                    at_word_start = false;
                    i += 1;
                    i = skip_braces(bytes, i)?;
                }
                b']' if in_brackets => {
                    return Some(i + 1);
                }
                b'[' => {
                    at_cmd_start = false;
                    at_word_start = true;
                    i += 1;
                    i = scan_script(bytes, i, true)?;
                }
                b'\\' => {
                    at_cmd_start = false;
                    i += 1;
                    if i < bytes.len() {
                        let was_newline = bytes[i] == b'\n'
                            || (bytes[i] == b'\r'
                                && i + 1 < bytes.len()
                                && bytes[i + 1] == b'\n');
                        i += 1;
                        // 反斜杠换行在（有效）输入末尾 = 命令未完，等
                        // 下一行（parseOld-15.2：`info complete "abc\<NL>"`
                        // → 0）。
                        if was_newline {
                            while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
                                i += 1;
                            }
                            if i >= bytes.len() {
                                return None;
                            }
                        }
                    }
                }
                _ => {
                    at_cmd_start = false;
                    at_word_start = false;
                    i += 1;
                }
            }
        }
        if in_brackets {
            None // `]` 缺席
        } else {
            Some(i)
        }
    }

    /// Scan forward until the matching close-brace, respecting nesting and
    /// backslash-escaped braces.  Returns the index *after* the `}`, or
    /// `None` if EOF is reached first.
    fn skip_braces(bytes: &[u8], start: usize) -> Option<usize> {
        let mut i = start;
        let mut depth: u32 = 1;
        while i < bytes.len() {
            match bytes[i] {
                b'{' => { depth += 1; i += 1; }
                b'}' => {
                    depth -= 1;
                    i += 1;
                    if depth == 0 { return Some(i); }
                }
                b'\\' => {
                    i += 1; // skip backslash
                    if i < bytes.len() { i += 1; } // skip escaped char
                }
                _ => { i += 1; }
            }
        }
        None // unmatched
    }

    /// Scan forward until the closing `"`, handling backslash escapes and
    /// nested brackets / command-subs (same rules, recursive).  Returns
    /// index *after* the `"`.
    fn skip_quotes(bytes: &[u8], start: usize) -> Option<usize> {
        let mut i = start;
        while i < bytes.len() {
            match bytes[i] {
                b'"' => { return Some(i + 1); }
                b'\\' => {
                    i += 1;
                    if i < bytes.len() { i += 1; }
                }
                b'[' => {
                    i += 1;
                    i = scan_script(bytes, i, true)?;
                }
                _ => { i += 1; }
            }
        }
        None
    }

    scan_script(source.as_bytes(), 0, false).is_some()
}

#[cfg(test)]
mod tests {
    use super::is_complete;

    #[test]
    fn comments_do_not_open_strings() {
        // G1 钉形（oracle 实测 2026-12-06）：注释内引号/花括号字面。
        assert!(is_complete("# say \"hello"));
        assert!(is_complete("# {"));
        assert!(is_complete("# {\n"));
        assert!(is_complete(";# say {"));
        // 反斜杠续行延展注释——`}` 是注释字面。
        assert!(is_complete("# \\\n}\n"));
    }

    #[test]
    fn quotes_open_only_at_word_start() {
        assert!(is_complete("llength a\"b"));
        assert!(is_complete("set x [llength a\"b]"));
        assert!(!is_complete("set x \"a"));
    }
}
