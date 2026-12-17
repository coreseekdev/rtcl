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

    fn unhex(s: &str) -> String {
        let bytes: Vec<u8> = (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex"))
            .collect();
        String::from_utf8(bytes).expect("utf8")
    }

    #[test]
    fn completeness_matrix() {
        for row in include_str!("data/completeness_cases.tsv").lines() {
            let (want, hex) = row.split_once('\t').expect("tab");
            let src = unhex(hex);
            assert_eq!(is_complete(&src), want == "1", "{src:?}");
        }
    }
}
