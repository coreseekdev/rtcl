/// Check whether `source` is a complete Tcl script (balanced braces, quotes,
/// and brackets).  Returns `true` if the script can be parsed without needing
/// more input.  Used by `info complete` and multi-line REPL input.
///
/// ARCH-TODO G1 结构项 1.4（2026-12-06）：本文件是 oracle
/// `CommandComplete`（tclParse.c:2407）的语义——**结果 = !incomplete**，
/// 不是"无解析错误"：引号/花括号闭合后的多余字符、下标里的非法字符
/// 都是硬解析错但不等待更多输入（p1a `info complete {set v "ab"cd}`
/// → 1、n8 钉形），只有未闭合区域（含缺 `)` 的下标——n2 钉形）返回 0。
///
/// 区域配对全部委托 rd::scan 原语（单一规则源）；词首/注释状态是
/// 顶层循环自有的：
/// * 注释态：`#` 在命令起始位（脚本头 / 换行 / `;`）起注释到行尾，
///   反斜杠续行延展——注释内引号/花括号是字面（oracle 钉形
///   `# say "hello` / `# {` → complete=1）；
/// * 词首跟踪：`"` / `{` 只在词首开区域；词中 `{` 是普通字符
///   （z1/z6 钉形 `info complete "llength a{b"` → 1）；`${` 的变量名
///   区域任意位置配对（ParseVarName）；
/// * 嵌套 `[...]` 闭合后**非**词首（p2a 钉形 `info complete {set x
///   [a]"b}` → 1——词中引号不再开字符串）；
/// * `[...]` 内部（含注释、`$` 下标吞 `]` 等）由 skip_bracket_script
///   按 oracle 全律处理。
pub fn is_complete(source: &str) -> bool {
    let b = source.as_bytes();
    let mut i = 0;
    // 命令起始位（注释可起）：脚本头 / 换行 / `;` / `\r`。
    let mut at_cmd_start = true;
    // 词首位（`"` / `{` 开区域）：空白 / 换行 / `;` / `[` 之后——嵌套
    // `]` 闭合后置否（D1）。
    let mut at_word_start = true;
    while i < b.len() {
        match b[i] {
            b' ' | b'\t' | 0x0c => {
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
                i = scan::skip_comment(b, i);
                if i >= b.len() {
                    let n = b.len();
                    // 注释以 `\<NL>` 收尾 = 续行未完（ParseComment 律，
                    // oracle `# c\`+`\n` 末尾形 0）。
                    if n >= 2 && b[n - 2] == b'\\' && b[n - 1] == b'\n' {
                        return false;
                    }
                    // 续行后的新行恰为 lone `\` + EOF（`# c\`+`\n`+`\`
                    // 末尾形 0——oracle 钉形 2026-12-09：续行首字符的
                    // `\` 逃逸 EOF = 注释未完；`# c\`+`\n`+`x\` 形 = 1）。
                    if n >= 3 && b[n - 1] == b'\\' && b[n - 2] == b'\n' && b[n - 3] == b'\\' {
                        return false;
                    }
                    if n >= 4
                        && b[n - 1] == b'\\'
                        && b[n - 2] == b'\n'
                        && b[n - 3] == b'\r'
                        && b[n - 4] == b'\\'
                    {
                        return false;
                    }
                }
            }
            b'"' if at_word_start => {
                at_cmd_start = false;
                at_word_start = false;
                // tclParseCommand 是**左到右** token 化：引号词内容里的
                // `$` 引用在闭合引号之前就被 ParseVarName 解析——下标
                // 里的非法字符（如 `{`）= 硬解析错，先于「缺引号」的
                // incomplete 判定（oracle `set x [ " $({}$x)\a\t` = 1
                // 钉形 2026-12-09）。引号未闭合时逐 token 扫描内容，
                // 命中 var-ref 硬错即刻 complete。
                let mut q = i + 1;
                let mut hard_err = false;
                while q < b.len() {
                    match b[q] {
                        b'"' => break,
                        b'\\' => q += 2, // 转义吞一字节（EOF 边界无害）
                        b'[' => {
                            match scan::skip_bracket_script(b, q, 1) {
                                Ok(after) => q = after,
                                Err(f) => {
                                    // 括号未闭 = incomplete（整个词等更多
                                    // 输入）；括号内硬解析错（下标非法字符
                                    // 等）= complete（与 `$` 臂同律）。
                                    if f.incomplete {
                                        return false;
                                    }
                                    hard_err = true;
                                    break;
                                }
                            }
                        }
                        b'$' => match scan::skip_var_ref(b, q, 1) {
                            Ok(after) => q = after,
                            Err(f) => {
                                if !f.incomplete {
                                    hard_err = true;
                                    break;
                                }
                                // 下标缺 ) = 等更多输入
                                return false;
                            }
                        },
                        _ => q += 1,
                    }
                }
                if hard_err {
                    return true;
                }
                if q >= b.len() {
                    return false; // 缺引号
                }
                let after = q + 1; // 过闭合引号
                // 闭合后的**下一字节**不是词终止符 = "extra characters
                // after close-quote" 硬解析错 → complete（oracle `"a"x`/
                // `"a"{`/`"a"$`/`"a"(` 全 1 钉形 2026-12-09）。
                if after < b.len() {
                    let nb = b[after];
                    let is_trailer = matches!(
                        nb,
                        b' ' | b'\t' | 0x0c | b'\r' | b'\n' | b';'
                    ) || (nb == b'\\'
                        && after + 1 < b.len()
                        && (b[after + 1] == b'\n'
                            || (b[after + 1] == b'\r'
                                && after + 2 < b.len()
                                && b[after + 2] == b'\n')));
                    if !is_trailer {
                        return true;
                    }
                }
                i = after;
            }
            b'{' if at_word_start => {
                at_cmd_start = false;
                at_word_start = false;
                match scan::skip_braced(b, i, "missing close-brace") {
                    Ok(after) => {
                        // tclParse 律：花括号词闭合后的**下一字节**不是词
                        // 终止符 = "extra characters after close-brace"
                        // 硬解析错 → complete（oracle `{}{`/`{}$`/`{}x`/
                        // `{}"`/`{}(` 全 1 钉形 2026-12-09；`\`+`\n` 续行
                        // 与空白/`;`/`]` 仍为合法词尾）。X3 的 `{}`[` 特
                        // 例由此一般化覆盖。
                        if after < b.len() {
                            let nb = b[after];
                            let is_trailer = matches!(
                                nb,
                                b' ' | b'\t' | 0x0c | b'\r' | b'\n' | b';'
                            ) || (nb == b'\\'
                                && after + 1 < b.len()
                                && (b[after + 1] == b'\n'
                                    || (b[after + 1] == b'\r'
                                        && after + 2 < b.len()
                                        && b[after + 2] == b'\n')));
                            if !is_trailer {
                                return true;
                            }
                        }
                        i = after;
                    }
                    Err(f) => return !f.incomplete,
                }
            }
            b'$' => {
                // `$` 引用整体律（tclVar.c ParseVarName）：`${` 变量名
                // 区域任意位置配对（z2 钉形 `${a{b` → incomplete）、
                // `(`-下标缺 `)` 等待更多输入（n2 钉形）、下标非法字符
                // 硬解析错（n8 钉形）。
                at_cmd_start = false;
                match scan::skip_var_ref(b, i, 0) {
                    Ok(after) => {
                        i = after;
                        at_word_start = false;
                    }
                    Err(f) => return !f.incomplete,
                }
            }
            b'[' => {
                // 嵌套命令替换：整体律（注释/词首/`$` 下标吞 `]`）在
                // 原语内；闭合后非词首（D1，p2a 钉形）。
                at_cmd_start = false;
                at_word_start = false;
                match scan::skip_bracket_script(b, i, 0) {
                    Ok(after) => i = after,
                    Err(f) => return !f.incomplete,
                }
            }
            b'\\' => {
                at_cmd_start = false;
                i += 1;
                if i < b.len() {
                    // `\\<NL>` 是输入最后两字节 = 未完（X3 精化——
                    // oracle：`a\\<NL>` 末尾形 = 0、`a\\<NL>␠` 形 = 1；
                    // 原空格跳过把尾随空格误算进未完判定）。lone `\` +
                    // EOF = 逃逸空字符，oracle `abc\` = 1（complete）。
                    if b[i] == b'\n' && i + 1 == b.len() {
                        return false;
                    }
                    i += 1;
                }
            }
            _ => {
                // 词中 `"` / `{` 普通字符（D6，z1/z6 钉形）。
                at_cmd_start = false;
                at_word_start = false;
                i += 1;
            }
        }
    }
    true
}

use crate::rd::scan as scan;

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

    #[test]
    fn trailing_garbage_is_complete() {
        // CommandComplete = !incomplete（oracle p1a 钉形 2026-12-06）：
        // 闭合后的多余字符是硬解析错，不等待更多输入。
        assert!(is_complete("set v \"ab\"cd"));
        assert!(is_complete("set v {a}b"));
    }

    #[test]
    fn wordstart_after_nested_bracket_is_false() {
        // oracle p2a 钉形：嵌套 ] 之后的词中引号是字面.
        assert!(is_complete("set x [a]\"b"));
    }

    #[test]
    fn midword_brace_is_literal() {
        // oracle z1/z6 钉形：词中 { 不配对.
        assert!(is_complete("set x a{b;c]"));
        assert!(is_complete("llength a{b"));
        // 词首 { 配对如常.
        assert!(!is_complete("set x {a"));
    }

    #[test]
    fn dollar_brace_pairs_anywhere() {
        // oracle z2/y4 钉形：${ 变量名区域（ParseVarName）未闭 = incomplete.
        assert!(!is_complete("set x ${a{b"));
        assert!(is_complete("set x ${a{b}c}"));
    }

    #[test]
    fn missing_paren_is_incomplete() {
        // oracle n2/n3 钉形：缺 ) 的下标等待更多输入.
        assert!(!is_complete("set x $a("));
        // bad index 字符 = 硬解析错 → complete（oracle n8 钉形）.
        assert!(is_complete("set x $a(\"x"));
    }

    #[test]
    fn comment_in_bracket_is_comment() {
        // oracle p3b 钉形：[..] 内注释吞掉 ] —— 括号未闭.
        assert!(!is_complete("set x [# c]"));
    }
}
