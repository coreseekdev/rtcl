/// Check whether `source` is a complete Tcl script (balanced braces, quotes,
/// brackets and unclosed continuations).  Used by `info complete` and the
/// multi-line REPL input.
///
/// R3：**canonical 解析器单源**——与 eval 同一次 `rd` 解析给出
/// tclParse.c `CommandComplete` 语义的结果 = `!parse.incomplete`：
/// * 区域未闭合（引号/花括号/`[`/`${`/缺 `)` 下标）→ 解析错误携带
///   `incomplete=true`；
/// * 成功路径的「命令未完」现场位：`\`+LF 恰在 EOF、注释续行收尾；
/// * 其后硬解析错（闭括号后多余字符、坏下标字符、词中孤立 `]`）**不**
///   等待更多输入 → complete（oracle p1a/n8 钉形）。
pub fn is_complete(source: &str) -> bool {
    is_complete_with_options(source, crate::ParseOptions::default())
}

/// Completeness check under explicit parser options.
pub fn is_complete_with_options(source: &str, opts: crate::ParseOptions) -> bool {
    // R3 单源：canonical 解析器（rd）同一次解析给出 completeness——
    // 区域未闭合/续行未做完经 `ParseError.incomplete` / cursor 现场位；
    // 其后**硬解析错**（闭括号后多余字符、坏下标字符）不算 incomplete
    // （tclParse.C CommandComplete = !parse.incomplete）。
    match crate::rd::parse_partial_with_options(source, opts) {
        (Ok(_), incomplete) => !incomplete,
        (Err(e), _) => !e.incomplete,
    }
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

    #[test]
    fn canonical_parse_completeness_matrix() {
        // oracle tclsh9.1 逐项对拍（2026-12-10）：false = 需更多输入。
        let incomplete: &[&str] = &[
            "set x {",
            "set x \"",
            "set x \"abc",
            "set x [",
            "set x [abc",
            "a\\\n",
            "# c\\\n",
            "# c\\\n\\",
            "${",
            "${x",
            "$a(",
            "$a(b",
            "{",
            "\"",
            "\\\n",
            "set x \"a\\\n",
            "set x {a\\\n",
            "set x \\\n",
            "set x \"[",
            "set x \"[a",
            "set x {a{b}c",
            "proc p {} {",
            "if {1} {",
            "expr {1+",
            "list {a",
            "list [list a",
        ];
        let complete: &[&str] = &[
            "",
            "a",
            "a b",
            "set x }",
            "a\\",
            "a\\\n ",
            "# c",
            "# c\n",
            "$",
            "$a(b)",
            "$()",
            "$(x)",
            "$(x)\n",
            "{}{",
            "{}$",
            "\"a\"x",
            "]",
            "}",
            "llength a{b",
            "set x [a]\"b}",
            "set v \"ab\"cd",
            "set x {a}b",
            "set x a\\;b",
            "# {",
            "# \"hello",
            "set x \\\n\n",
            "set x \"[a]\"",
            "\r\n",
            "a\r",
            "a\rb",
            ";\n",
            "set x {a{b}c}",
            "set x $(a(b)",
            "set x $(a)b",
            "set x ${a}b",
            "set x {}$",
        ];
        for c in incomplete {
            assert!(!is_complete(c), "expected incomplete: {:?}", c);
        }
        for c in complete {
            assert!(is_complete(c), "expected complete: {:?}", c);
        }
    }
}
