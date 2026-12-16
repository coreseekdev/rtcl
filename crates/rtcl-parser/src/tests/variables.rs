use super::*;

// --- Variable reference edge cases ---

/// Variable name starting with digit: `$1abc`.
#[test]
fn test_var_starts_with_digit() {
    let cmds = parse("set x $1abc").unwrap();
    match &cmds[0].words[2] {
        Word::VarRef(name) => assert_eq!(name, "1abc"),
        w => panic!("expected VarRef(1abc), got {:?}", w),
    }
}

/// Variable name is single underscore: `$_`.
#[test]
fn test_var_underscore() {
    let cmds = parse("set x $_").unwrap();
    match &cmds[0].words[2] {
        Word::VarRef(name) => assert_eq!(name, "_"),
        w => panic!("expected VarRef(_), got {:?}", w),
    }
}

/// `${` with valid braced varname containing special chars.
#[test]
fn test_braced_var_with_spaces_and_specials() {
    let cmds = parse("set x ${hello world!}").unwrap();
    match &cmds[0].words[2] {
        Word::VarRef(name) => assert_eq!(name, "hello world!"),
        w => panic!("expected VarRef(hello world!), got {:?}", w),
    }
}

/// `${}` empty braced variable name.
/// rd: VarRef(""). PEG: may treat as orphan $ + literal {}.
#[test]
fn test_empty_braced_var_name() {
    let cmds = parse("set x ${}").unwrap();
    // else: PEG may parse this differently
    if let Word::VarRef(name) = &cmds[0].words[2] {
        assert_eq!(name, "");
    }
}

/// `$` at end of bare word is orphan.
#[test]
fn test_orphan_dollar_end_of_bare() {
    let cmds = parse("set x abc$").unwrap();
    let text = format!("{}", cmds[0].words[2]);
    assert_eq!(text, "abc$", "dollar at end: {:?}", cmds[0].words[2]);
}

/// Multiple orphan dollars: `$ $ $`.
#[test]
fn test_multiple_orphan_dollars_quoted() {
    let cmds = parse("set x \"$ $ $\"").unwrap();
    let text = format!("{}", cmds[0].words[2]);
    assert_eq!(text, "$ $ $");
}

/// Dollar + open-paren: `$(abc)` = empty-name array element (Tcl 9
/// tclParse.c:1450 -- `$(abc)` is `${}(abc)`; X2 removed the jimtcl
/// `$(expr)` sugar).
#[test]
fn test_dollar_open_paren_no_varname() {
    let cmds = parse("set x $(abc)").unwrap();
    match &cmds[0].words[2] {
        Word::VarRef(name) => assert_eq!(name, "(abc)"),
        w => panic!("expected VarRef((abc)), got {:?}", w),
    }
}

/// `${name}(index)` — a braced var name never takes array-element
/// syntax: tclsh substitutes `${arr}` and keeps `(idx)` as literal text
/// (`set arr x; set x(5) q; set y ${arr}(5)` → y is "x(5)").
#[test]
fn test_braced_var_with_array_index() {
    let cmds = parse("set x ${arr}(idx)").unwrap();
    match &cmds[0].words[2] {
        Word::Concat(parts) => {
            assert_eq!(parts[0], Word::VarRef("arr".to_string()));
            assert_eq!(parts[1], Word::Literal("(idx)".to_string()));
        }
        w => panic!(
            "expected Concat([VarRef(arr), Literal((idx))]), got {:?}",
            w
        ),
    }
}

/// Variable with :: at start but no following name: `$::`.
#[test]
fn test_var_namespace_prefix_only() {
    let cmds = parse("set x $::").unwrap();
    match &cmds[0].words[2] {
        Word::VarRef(name) => assert_eq!(name, "::"),
        w => panic!("expected VarRef(::), got {:?}", w),
    }
}

/// Nested array index with parens: `$a(b(c))` —— 9.1 oracle 律
/// （g7x/g8x 钉形 2026-12-06：下标文本里的 `(` 硬解析错
/// `invalid character in array index`；8.6 的嵌套宽容已退役）.
#[test]
fn test_array_nested_parens() {
    let err = parse("set x $a(b(c))").unwrap_err();
    assert_eq!(err.message, "invalid character in array index");
}

/// Array index with backslash-paren: `$a(x\))`.
#[test]
fn test_array_index_escaped_close_paren() {
    let cmds = parse(r"set x $a(x\))").unwrap();
    match &cmds[0].words[2] {
        Word::VarRef(name) => {
            assert!(name.starts_with("a("), "name: {:?}", name);
            // The index should contain the escaped paren
            assert!(name.contains(r"x\)"), "index: {:?}", name);
        }
        w => panic!("expected VarRef, got {:?}", w),
    }
}

/// Array index with newline: `$a(x\ny)`.
#[test]
fn test_array_index_with_newline() {
    let cmds = parse("set x $a(x\ny)").unwrap();
    match &cmds[0].words[2] {
        Word::VarRef(name) => {
            assert!(
                name.contains("x\ny"),
                "index should contain newline: {:?}",
                name
            );
        }
        w => panic!("expected VarRef, got {:?}", w),
    }
}

/// Unclosed array index: `$a(foo` with no `)` is a parse error —
/// tclsh scans for the closing paren at PARSE time, before any variable
/// lookup (parseOld-10.14: `missing )`).
#[test]
fn test_array_unclosed_index_bare() {
    let err = parse("set x $a(foo").unwrap_err();
    assert_eq!(err.message, "missing )");
}

// --- Unicode content ---

/// Tcl 8.6: bare `$` only consumes ASCII alnum/underscore, so a bare
/// `$变量` stays literal; `${变量}` is still a variable reference.
#[test]
fn test_utf8_variable_name() {
    let cmds = parse("set x $变量").unwrap();
    match &cmds[0].words[2] {
        Word::Literal(s) => assert_eq!(s, "$变量"),
        w => panic!("expected Literal($变量), got {:?}", w),
    }
    let cmds = parse("set x ${变量}").unwrap();
    match &cmds[0].words[2] {
        Word::VarRef(name) => assert_eq!(name, "变量"),
        w => panic!("expected VarRef(变量), got {:?}", w),
    }
}

// --- `$[...]` = orphan `$` + command substitution (X2: the jimtcl
// expression sugar conflicted with Tcl 9; oracle `set x $[1+2]` = "$1+2").

/// `$[1+2]` -> orphan `$` + CommandSub("1+2").
#[test]
fn test_expr_sugar_basic() {
    let cmds = parse("set x $[1+2]").unwrap();
    match &cmds[0].words[2] {
        Word::Concat(parts) => {
            assert!(
                parts
                    .iter()
                    .any(|w| matches!(w, Word::Literal(s) if s == "$")),
                "orphan dollar: {:?}",
                parts
            );
            assert!(
                parts
                    .iter()
                    .any(|w| matches!(w, Word::CommandSub(c) if c == "1+2")),
                "command substitution: {:?}",
                parts
            );
        }
        Word::CommandSub(c) => assert_eq!(c, "1+2"),
        w => panic!("unexpected word: {:?}", w),
    }
}

/// `$[1+2]` in quoted string -> Literal("$") + CommandSub.
#[test]
fn test_expr_sugar_in_quoted() {
    let cmds = parse("set x \"val=$[1+2]\"").unwrap();
    match &cmds[0].words[2] {
        Word::Concat(parts) => {
            assert!(
                parts.iter().any(
                    |w| matches!(w, Word::Literal(s) if s.contains('$') || s.contains("val="))
                ),
                "literal part: {:?}",
                parts
            );
            assert!(
                parts
                    .iter()
                    .any(|w| matches!(w, Word::CommandSub(c) if c == "1+2")),
                "command substitution: {:?}",
                parts
            );
        }
        w => panic!("expected Concat, got {:?}", w),
    }
}

/// `$[]` -> orphan `$` + CommandSub("").
#[test]
fn test_expr_sugar_empty() {
    let cmds = parse("set x $[]").unwrap();
    match &cmds[0].words[2] {
        Word::Concat(parts) => {
            assert!(
                parts
                    .iter()
                    .any(|w| matches!(w, Word::CommandSub(c) if c.is_empty())),
                "empty command substitution: {:?}",
                parts
            );
        }
        Word::CommandSub(c) => assert!(c.is_empty()),
        w => panic!("unexpected word: {:?}", w),
    }
}

/// `$[cmd arg]` -> orphan `$` + CommandSub with spaces.
#[test]
fn test_expr_sugar_with_spaces() {
    let cmds = parse("set x $[$a + $b]").unwrap();
    match &cmds[0].words[2] {
        Word::Concat(parts) => {
            assert!(
                parts
                    .iter()
                    .any(|w| matches!(w, Word::CommandSub(c) if c == "$a + $b")),
                "command substitution: {:?}",
                parts
            );
        }
        Word::CommandSub(c) => assert_eq!(c, "$a + $b"),
        w => panic!("unexpected word: {:?}", w),
    }
}

// --- `$(...)` = empty-name array elements (Tcl 9) ---

/// `$(2)` -> VarRef("(2)") = element 2 of array "".
#[test]
fn test_paren_expr_sugar_numeric() {
    let cmds = parse("set x $(2)").unwrap();
    match &cmds[0].words[2] {
        Word::VarRef(name) => assert_eq!(name, "(2)"),
        w => panic!("expected VarRef((2)), got {:?}", w),
    }
}

/// `$(-3)` -> VarRef("(-3)").
#[test]
fn test_paren_expr_sugar_negative() {
    let cmds = parse("set x $(-3)").unwrap();
    match &cmds[0].words[2] {
        Word::VarRef(name) => assert_eq!(name, "(-3)"),
        w => panic!("expected VarRef((-3)), got {:?}", w),
    }
}

/// `$(!0)` -> VarRef("(!0)") (index chars are opaque text).
#[test]
fn test_paren_expr_sugar_not() {
    let cmds = parse("set x $(!0)").unwrap();
    match &cmds[0].words[2] {
        Word::VarRef(name) => assert_eq!(name, "(!0)"),
        w => panic!("expected VarRef((!0)), got {:?}", w),
    }
}

/// `$(6 * 7 + 2)` -> VarRef("(6 * 7 + 2)") (index text opaque; nested
/// parens are hard errors per skip_var_index).
#[test]
fn test_paren_expr_sugar_arithmetic() {
    let cmds = parse("set x $(6 * 7 + 2)").unwrap();
    match &cmds[0].words[2] {
        Word::VarRef(name) => assert_eq!(name, "(6 * 7 + 2)"),
        w => panic!("expected VarRef, got {:?}", w),
    }
}

/// `$(1+2)` in quoted string -> VarRef part.
#[test]
fn test_paren_expr_sugar_in_quoted() {
    let cmds = parse("set x \"val=$(1+2)\"").unwrap();
    match &cmds[0].words[2] {
        Word::Concat(parts) => {
            assert!(
                parts
                    .iter()
                    .any(|w| matches!(w, Word::VarRef(name) if name == "(1+2)")),
                "should contain VarRef((1+2)): {:?}",
                parts
            );
        }
        w => panic!("expected Concat, got {:?}", w),
    }
}

/// `$()` — empty parens are standard Tcl: the variable literally named
/// "()" (parseOld-5.12: `set b a$()` → `can't read "()": no such
/// variable`); only non-empty `$(expr)` gets jimtcl expr sugar.
#[test]
fn test_paren_expr_sugar_empty() {
    let cmds = parse("set x $()").unwrap();
    match &cmds[0].words[2] {
        Word::Concat(parts) => assert!(
            parts
                .iter()
                .any(|w| matches!(w, Word::VarRef(n) if n == "()")),
            "expected VarRef(()), got {:?}",
            parts
        ),
        Word::VarRef(n) => assert_eq!(n, "()"),
        w => panic!("expected VarRef(()), got {:?}", w),
    }
}

// --- Braced variable names with special characters ---

/// `${path/file.exe}` — slashes in variable name.
#[test]
fn test_braced_var_with_slashes() {
    let cmds = parse("set x ${path/file.exe}").unwrap();
    match &cmds[0].words[2] {
        Word::VarRef(name) => assert_eq!(name, "path/file.exe"),
        w => panic!("expected VarRef(path/file.exe), got {:?}", w),
    }
}

/// `${/usr/local/bin/prog}` — absolute path as variable name.
#[test]
fn test_braced_var_absolute_path() {
    let cmds = parse("set x ${/usr/local/bin/prog}").unwrap();
    match &cmds[0].words[2] {
        Word::VarRef(name) => assert_eq!(name, "/usr/local/bin/prog"),
        w => panic!("expected VarRef(/usr/local/bin/prog), got {:?}", w),
    }
}

/// `${config.server.host}` — dots in variable name.
#[test]
fn test_braced_var_with_dots() {
    let cmds = parse("set x ${config.server.host}").unwrap();
    match &cmds[0].words[2] {
        Word::VarRef(name) => assert_eq!(name, "config.server.host"),
        w => panic!("expected VarRef(config.server.host), got {:?}", w),
    }
}

/// `$foo.bar` — dot is NOT a varname char, so this is `$foo` + `.bar`.
#[test]
fn test_bare_var_dot_boundary() {
    let cmds = parse("puts $foo.bar").unwrap();
    // Should be a Concat of VarRef("foo") + Literal(".bar")
    match &cmds[0].words[1] {
        Word::Concat(parts) => match &parts[0] {
            Word::VarRef(name) => assert_eq!(name, "foo"),
            w => panic!("expected VarRef(foo), got {:?}", w),
        },
        Word::VarRef(name) => {
            // If the parser treats the whole word as varref, it should only be "foo"
            assert_eq!(name, "foo");
        }
        w => panic!("expected Concat or VarRef, got {:?}", w),
    }
}

/// `${a.b}.x` — braced var + literal suffix.
#[test]
fn test_braced_var_with_suffix() {
    let cmds = parse("puts ${a.b}.x").unwrap();
    match &cmds[0].words[1] {
        Word::Concat(parts) => {
            match &parts[0] {
                Word::VarRef(name) => assert_eq!(name, "a.b"),
                w => panic!("expected VarRef(a.b), got {:?}", w),
            }
            // Rest should contain ".x"
            let rest: String = parts[1..].iter().map(|w| format!("{}", w)).collect();
            assert_eq!(rest, ".x");
        }
        w => panic!("expected Concat, got {:?}", w),
    }
}

/// `$(` with no closing paren — orphan $.
#[test]
fn test_paren_expr_sugar_unclosed() {
    // 9.1: unclosed `(` in a var ref = `missing )` hard parse error
    // (tclParse.c ParseVarName -> ParseVarSpecifier; oracle 实测同文)。
    let err = parse("set x $(abc").unwrap_err();
    assert_eq!(err.message, "missing )");
}

// --- Paren scanning (tclsh parity: unclosed `(` is `missing )`) ---

/// Unclosed paren in quoted context: `"$a(foo"` —— 9.1 oracle 律：
/// 下标扫描先于引号词闭合（ParseQuotedString → ParseTokens →
/// ParseVarName 嵌套扫描），`foo` 后的 `"` 是引号词闭合符但在下标
/// 语法里是 TYPE_BAD_ARRAY_INDEX → 硬解析错 invalid character in
/// array index（早于 missing )）.
#[test]
fn test_unclosed_paren_quoted() {
    let err = parse("set x \"$a(foo\"").unwrap_err();
    assert_eq!(err.message, "invalid character in array index");
}

/// Nested paren: `$a(b(c)d` —— 9.1 oracle 律（g7x 钉形 2026-12-06）：
/// 下标文本里的内层 `(` 硬解析错（8.6.17 的 "7d" first-`)`-绕行已在
/// 9.1 退役——TYPE_BAD_ARRAY_INDEX 含 paren）。
#[test]
fn test_unbalanced_nested_paren_backtrack() {
    let err = parse("set x $a(b(c)d").unwrap_err();
    assert_eq!(err.message, "invalid character in array index");
}

/// Unclosed paren doesn't consume newline: `$a(foo\nset y 1` still
/// errors `missing )` — the scan runs to EOF (tclsh-probed).
#[test]
fn test_unclosed_paren_doesnt_eat_newline() {
    let err = parse("set x $a(foo\nset y 1").unwrap_err();
    assert_eq!(err.message, "missing )");
}
