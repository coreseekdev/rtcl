use super::*;
use crate::{is_complete_with_options, parse_with_options, ParseOptions, Word};

const RAW: ParseOptions = ParseOptions { raw_strings: true };

fn assert_raw_lit(src: &str, want: &str) {
    let cmds = parse_with_options(src, RAW).unwrap();
    match &cmds[0].words[2] {
        Word::Literal(s) => assert_eq!(s, want, "{src:?}"),
        other => panic!("expected literal, got {other:?}"),
    }
}

#[test]
fn raw_literals_and_delimiters() {
    for (src, want) in [
        ("set s \"\"\"raw text\"\"\"", "raw text"),
        ("set s \"\"\"\"\"\"", ""),
        (
            "set s \"\"\"line1\nline2\r\nline3\\\nline4\"\"\"",
            "line1\nline2\r\nline3\\\nline4",
        ),
        (
            "set s \"\"\"$x [cmd] { unclosed ; # \" quote\"\"\"",
            "$x [cmd] { unclosed ; # \" quote",
        ),
        ("set s \"\"\"} { }\"\"\"", "} { }"),
        ("set s \"#\"\"a \"\"\" b\"\"#\"", "a \"\"\" b"),
        ("set s \"##\"\"x \"\"#\" y\"\"##\"", "x \"\"#\" y"),
        ("set s \"\"\"# \" hey\"\"\"", "# \" hey"),
    ] {
        assert_raw_lit(src, want);
    }
}

#[test]
fn raw_word_starts_and_command_sub() {
    assert_eq!(
        parse_with_options("set x a\"\"\"b", RAW).unwrap()[0].words[2].to_string(),
        "a\"\"\"b"
    );
    let cmds = parse_with_options("list {*}\"\"\"a b\"\"\"", RAW).unwrap();
    assert_eq!(cmds[0].words.len(), 2);
    match &cmds[0].words[1] {
        Word::Expand(inner) => assert!(matches!(inner.as_ref(), Word::Literal(s) if s == "a b")),
        other => panic!("expected expand, got {other:?}"),
    }
    let cmds = parse_with_options("set x [list \"\"\"a]b\"\"\" c]", RAW).unwrap();
    match &cmds[0].words[2] {
        Word::CommandSub(cmd) => assert_eq!(cmd, "list \"\"\"a]b\"\"\" c"),
        other => panic!("expected command substitution, got {other:?}"),
    }
    assert_eq!(
        parse_with_options("set x \"pre [set y \"\"\"a]b\"\"\"] post\"", RAW).unwrap()[0]
            .words
            .len(),
        3
    );
}

#[test]
fn raw_errors_and_completeness() {
    let err = parse_with_options("set x \"\"\"a\"\"\"x", RAW).unwrap_err();
    assert!(
        err.message
            .contains("extra characters after close-raw-string")
            && !err.incomplete,
        "{err:?}"
    );
    let err = parse_with_options("set x \"\"\"abc", RAW).unwrap_err();
    assert_eq!(
        (err.message.as_str(), err.incomplete, err.offset),
        ("missing close-raw-string", true, 6)
    );
    let err = parse_with_options("set x \"\"\"abc", ParseOptions::default()).unwrap_err();
    assert!(err.message.contains("close-quote") || err.message.contains("extra characters"));
    for (src, want) in [
        ("\"\"\"abc", false),
        ("\"\"\"a\"\"\"", true),
        ("\"\"\"a\"\"\"x", true),
        ("set x [set y \"\"\"a]", false),
    ] {
        assert_eq!(is_complete_with_options(src, RAW), want, "{src:?}");
    }
    for src in ["set s \"\"\"abc", "set s \"\"\"a\"\"\""] {
        assert_eq!(
            is_complete_with_options(src, ParseOptions::default()),
            is_complete(src)
        );
    }
}
