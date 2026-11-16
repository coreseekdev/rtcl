//! 顶层注释扫描单测（docs/UI-DESIGNER.md §3 天窗②）：span 正确性、
//! brace/quote/bracket 内不误报、`;` 行尾吸附、续行注释。

use crate::comments::{scan_comments, CommentPos};
use crate::parse;

fn texts(src: &str) -> Vec<String> {
    let cmds = parse(src).unwrap();
    scan_comments(src, &cmds)
        .into_iter()
        .map(|c| c.text)
        .collect()
}

#[test]
fn leading_comments() {
    let src = "# 头注释\nset a 1\n# 第二段\n# 连续两行\nset b 2\n";
    assert_eq!(texts(src), vec!["# 头注释", "# 第二段", "# 连续两行"]);
}

#[test]
fn trailing_after_semicolon() {
    let src = "set a 1 ; # 尾注\nset b 2\n";
    let cmds = parse(src).unwrap();
    let cs = scan_comments(src, &cmds);
    assert_eq!(cs.len(), 1);
    assert_eq!(cs[0].text, "# 尾注");
    assert_eq!(cs[0].pos, CommentPos::Trailing);
}

#[test]
fn trailing_tight_semicolon() {
    let src = "set a 1;#x\n";
    let cmds = parse(src).unwrap();
    let cs = scan_comments(src, &cmds);
    assert_eq!(cs.len(), 1);
    assert_eq!(cs[0].pos, CommentPos::Trailing);
}

#[test]
fn hash_not_at_command_position_is_word_data() {
    // 行中 `#` 不是命令位——是命令词，不是注释。
    assert!(texts("set a 1 # 不是注释\n").is_empty());
}

#[test]
fn inside_braces_is_data() {
    // proc 体（braced）内的行首 `#` 是词体数据，不是顶层注释。
    let src = "proc p {} {\n    # 体内注释\n    set x 1\n}\n# 顶层\n";
    assert_eq!(texts(src), vec!["# 顶层"]);
}

#[test]
fn inside_quotes_is_data() {
    let src = "set a \"multi\n# 行首井号在引号词内\n\"\n# 顶层\n";
    assert_eq!(texts(src), vec!["# 顶层"]);
}

#[test]
fn inside_brackets_is_data_for_top_level() {
    // bracket 内行首 `#`（tclsh 允许注释）不落顶层集合——本扫描器
    // 把 bracket 当独立上下文，其注释不吸附顶层（corpus 顶层脚本
    // 的 round-trip 用 gap-slice 承载，body 内容原样保留）。
    let src = "set a [expr {\n# inner\n1 + 1}]\n# 顶层\n";
    assert_eq!(texts(src), vec!["# 顶层"]);
}

#[test]
fn backslash_continuation_comment() {
    let src = "# 第一行 \\\n仍同一注释\nset a 1\n";
    assert_eq!(texts(src), vec!["# 第一行 \\\n仍同一注释"]);
}

#[test]
fn comment_before_first_command_and_eof() {
    let src = "# 只有一条注释";
    assert_eq!(texts(src), vec!["# 只有一条注释"]);
}

#[test]
fn spans_resolve_to_text() {
    let src = "# c1\nset a 1 ; # c2\n";
    let cmds = parse(src).unwrap();
    let cs = scan_comments(src, &cmds);
    assert_eq!(cs.len(), 2);
    for c in &cs {
        assert_eq!(&src[c.start as usize..c.end as usize], c.text);
    }
    assert_eq!(cs[0].pos, CommentPos::Leading);
    assert_eq!(cs[1].pos, CommentPos::Trailing);
}

#[test]
fn command_text_excludes_semicolon_terminator() {
    // parser 形状回归锚：text span 止于终结符之前（分号不含）。
    for (src, want) in [
        ("set a 1 ; # c\n", "set a 1 "),
        ("set a 1;#x\n", "set a 1"),
    ] {
        let cmds = parse(src).unwrap();
        assert_eq!(cmds[0].text.slice(src), want);
    }
}
