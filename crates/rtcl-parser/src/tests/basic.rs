use super::*;

#[test]
fn incremental_reader_runs_prefix_before_later_syntax_error() {
    let src = "set a 1\nputs $a\nset b {";
    let mut reader = IncrementalScript::new(src);
    let c1 = reader.next_command().unwrap().unwrap();
    assert_eq!((c1.line, c1.text.slice(src)), (1, "set a 1"));
    let c2 = reader.next_command().unwrap().unwrap();
    assert_eq!((c2.line, c2.text.slice(src)), (2, "puts $a"));
    let err = reader.next_command().unwrap_err();
    assert_eq!(err.line, 3);
    assert!(err.message.contains("close-brace"));
}

#[test]
fn case_table() {
    super::run_cases(include_str!("data/basic_cases.tsv"));
}
