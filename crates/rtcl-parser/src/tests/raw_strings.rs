use super::*;
use crate::{is_complete_with_options, parse_with_options, ParseOptions, Word};

const RAW: ParseOptions = ParseOptions { raw_strings: true };

fn raw(src: &str) -> Vec<Command> {
    parse_with_options(src, RAW).unwrap()
}

fn literal_word(cmd: &Command, idx: usize) -> &str {
    match &cmd.words[idx] {
        Word::Literal(s) => s,
        other => panic!("expected literal at {idx}, got {other:?}"),
    }
}

#[test]
fn basic_and_empty_raw_string() {
    let c = raw("set s \"\"\"raw text\"\"\"");
    assert_eq!(literal_word(&c[0], 2), "raw text");
    let c = raw("set s \"\"\"\"\"\"");
    assert_eq!(literal_word(&c[0], 2), "");
}

#[test]
fn content_is_literal_and_multiline_crlf_preserved() {
    let src = "set s \"\"\"line1\nline2\r\nline3\\\nline4\"\"\"";
    let c = raw(src);
    assert_eq!(literal_word(&c[0], 2), "line1\nline2\r\nline3\\\nline4");

    let src = "set s \"\"\"$x [cmd] { unclosed ; # \" quote\"\"\"";
    let c = raw(src);
    assert_eq!(literal_word(&c[0], 2), "$x [cmd] { unclosed ; # \" quote");

    let c = raw("set s \"\"\"} { }\"\"\"");
    assert_eq!(literal_word(&c[0], 2), "} { }");
}

#[test]
fn hash_delimiters_allow_inner_quotes_and_closers() {
    // k=1 opener "#"" / closer ""#": content can contain """
    let c = raw("set s \"#\"\"a \"\"\" b\"\"#\"");
    assert_eq!(literal_word(&c[0], 2), "a \"\"\" b");
    // k=2 allows content containing the k=1 closer
    let c = raw("set s \"##\"\"x \"\"#\" y\"\"##\"");
    assert_eq!(literal_word(&c[0], 2), "x \"\"#\" y");
    // content starting with # and quote
    let c = raw("set s \"\"\"# \" hey\"\"\"");
    assert_eq!(literal_word(&c[0], 2), "# \" hey");
}

#[test]
fn raw_recognized_only_at_word_start_and_after_expand() {
    let c = raw("set x a\"\"\"b");
    assert_eq!(literal_word(&c[0], 2), "a\"\"\"b");
    let c = raw("list {*}\"\"\"a b\"\"\"");
    assert_eq!(c[0].words.len(), 2);
    match &c[0].words[1] {
        Word::Expand(inner) => match &**inner {
            Word::Literal(s) => assert_eq!(s, "a b"),
            other => panic!("expected inner literal, got {other:?}"),
        },
        other => panic!("expected expand, got {other:?}"),
    }
}

#[test]
fn trailing_garbage_and_unclosed_errors() {
    let err = parse_with_options("set x \"\"\"a\"\"\"x", RAW).unwrap_err();
    assert!(
        err.message
            .contains("extra characters after close-raw-string"),
        "{err:?}"
    );
    assert!(!err.incomplete);

    let err = parse_with_options("set x \"\"\"abc", RAW).unwrap_err();
    assert_eq!(err.message, "missing close-raw-string");
    assert!(err.incomplete);
    assert_eq!(err.offset, 6);

    let err = parse_with_options("set x \"\"\"abc", ParseOptions::default()).unwrap_err();
    assert!(
        err.message.contains("close-quote") || err.message.contains("extra characters"),
        "{err:?}"
    );
}

#[test]
fn raw_inside_command_substitution_scan() {
    let c = raw("set x [list \"\"\"a]b\"\"\" c]");
    match &c[0].words[2] {
        Word::CommandSub(cmd) => assert_eq!(cmd, "list \"\"\"a]b\"\"\" c"),
        other => panic!("expected command substitution, got {other:?}"),
    }
    // raw inside nested bracket inside quote
    let c = raw("set x \"pre [set y \"\"\"a]b\"\"\"] post\"");
    assert_eq!(c[0].words.len(), 3);
}

#[test]
fn completeness_raw_opt_in() {
    assert!(!is_complete_with_options("\"\"\"abc", RAW));
    assert!(is_complete_with_options("\"\"\"a\"\"\"", RAW));
    assert!(is_complete_with_options("\"\"\"a\"\"\"x", RAW)); // hard trailing-garbage error is complete
    assert!(!is_complete_with_options("set x [set y \"\"\"a]", RAW));
    // off: unchanged Tcl error matrix
    assert_eq!(
        is_complete_with_options("set s \"\"\"abc", ParseOptions::default()),
        is_complete("set s \"\"\"abc")
    );
    assert_eq!(
        is_complete_with_options("set s \"\"\"a\"\"\"", ParseOptions::default()),
        is_complete("set s \"\"\"a\"\"\"")
    );
}
