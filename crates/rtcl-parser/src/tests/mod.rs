use super::*;

macro_rules! word_assert {
    ($name:ident, $variant:ident) => {
        fn $name(w: &Word, want: &str) {
            let Word::$variant(v) = w else {
                panic!("expected {want:?}, got {w:?}")
            };
            assert_eq!(v, want, "{w:?}");
        }
    };
}
word_assert!(assert_lit, Literal);
word_assert!(assert_var, VarRef);
word_assert!(assert_cmdsub, CommandSub);

fn assert_lit_text(w: &Word, want: &str) {
    let text: String = match w {
        Word::Literal(s) => s.clone(),
        Word::Concat(parts) => parts
            .iter()
            .filter_map(|p| match p {
                Word::Literal(s) => Some(s.as_str()),
                _ => None,
            })
            .collect(),
        other => panic!("expected Literal/Concat({want:?}), got {other:?}"),
    };
    assert_eq!(text, want, "literal text mismatch: {w:?}");
}

fn assert_err_msg(src: &str, msg: &str) {
    let err = parse(src).unwrap_err();
    assert_eq!(err.message, msg, "unexpected error for {src:?}: {err:?}");
}

fn unhex(s: &str) -> String {
    assert!(s.len().is_multiple_of(2), "odd hex field");
    let bytes: Vec<u8> = (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex byte"))
        .collect();
    String::from_utf8(bytes).expect("utf8 fixture")
}

fn parts(w: &Word) -> &[Word] {
    let Word::Concat(parts) = w else {
        panic!("expected Concat, got {w:?}")
    };
    parts
}

fn any_part(w: &Word, f: impl Fn(&Word) -> bool) -> bool {
    parts(w).iter().any(f)
}

fn all_part(w: &Word, f: impl Fn(&Word) -> bool) -> bool {
    parts(w).iter().all(f)
}

fn count_part(w: &Word, f: impl Fn(&Word) -> bool) -> usize {
    parts(w).iter().filter(|p| f(p)).count()
}

fn lit_string(w: &Word) -> &str {
    let Word::Literal(s) = w else {
        panic!("expected Literal, got {w:?}")
    };
    s
}

fn flat(w: &Word) -> String {
    match w {
        Word::Literal(s) => format!("L{s}"),
        Word::VarRef(s) => format!("V{s}"),
        Word::CommandSub(s) => format!("C{s}"),
        other => panic!("expected flat part, got {other:?}"),
    }
}

fn has_var(w: &Word, want: &str) -> bool {
    match w {
        Word::VarRef(n) => n == want,
        Word::Concat(ps) => ps.iter().any(|p| has_var(p, want)),
        _ => false,
    }
}

fn has_cmd(w: &Word, want: Option<&str>) -> bool {
    match w {
        Word::CommandSub(s) => want.is_none_or(|w| s == w),
        Word::Concat(ps) => ps.iter().any(|p| has_cmd(p, want)),
        _ => false,
    }
}

/// Run fixture rows: `name \t kind \t idx \t src_hex \t want_hex`.
fn run_cases(data: &str) {
    for line in data.lines().filter(|line| !line.is_empty()) {
        let c: Vec<&str> = line.split('\t').collect();
        assert_eq!(c.len(), 5, "malformed fixture row: {line:?}");
        let (name, kind, idx, src, want) = (c[0], c[1], c[2], c[3], c[4]);
        let idx: usize = idx.parse().expect("case index");
        let (src, want) = (unhex(src), unhex(want));
        let parsed = parse(&src);
        let cmds = if matches!(kind, "err" | "iserr" | "any" | "ok" | "ifok_littext") {
            Vec::new()
        } else {
            parse(&src).unwrap()
        };
        let w = || &cmds[0].words[idx];
        let n = || want.parse::<usize>().unwrap();
        match kind {
            "lit" => assert_lit(w(), &want),
            "var" => assert_var(w(), &want),
            "cmd" => assert_cmdsub(w(), &want),
            "disp" => assert_eq!(w().to_string(), want, "{name}"),
            "littext" => assert_lit_text(w(), &want),
            "err" => assert_err_msg(&src, &want),
            "iserr" => assert!(parsed.is_err(), "{name}"),
            "ok" => assert!(parsed.is_ok(), "{name}"),
            "any" => {}
            "nonempty" => assert!(!cmds.is_empty(), "{name}"),
            "mincmds" => assert!(cmds.len() >= n(), "{name}"),
            "ncmds" => assert_eq!(cmds.len(), n(), "{name}"),
            "nwords" => assert_eq!(cmds[idx].words.len(), n(), "{name}"),
            "lines" => {
                let got: Vec<u32> = cmds.iter().map(|c| c.line as u32).collect();
                let want: Vec<u32> = want.split(',').map(|x| x.parse().unwrap()).collect();
                assert_eq!(got, want, "{name}");
            }
            "concat_n" => assert_eq!(parts(w()).len(), n(), "{name}"),
            "concat_min" => assert!(parts(w()).len() >= n(), "{name}"),
            "parts_exact" => {
                let got: Vec<String> = parts(w()).iter().map(flat).collect();
                assert_eq!(got.join("\u{1f}"), want, "{name}");
            }
            "all_cmd" => assert!(
                all_part(w(), |p| matches!(p, Word::CommandSub(_))),
                "{name}"
            ),
            "count_var" => assert_eq!(count_part(w(), |p| matches!(p, Word::VarRef(_))), n()),
            "has_var" => assert!(has_var(w(), &want), "{name}: {want}"),
            "has_cmd" => assert!(has_cmd(w(), Some(&want)), "{name}: {want}"),
            "any_cmd" => assert!(has_cmd(w(), None), "{name}"),
            "any_var" => assert!(
                has_var(w(), "")
                    || matches!(w(), Word::VarRef(_))
                    || any_part(w(), |p| matches!(p, Word::VarRef(_))),
                "{name}"
            ),
            "chv" => assert!(
                any_part(w(), |p| matches!(p, Word::VarRef(v) if *v == want)),
                "{name}"
            ),
            "chc" => assert!(
                any_part(w(), |p| matches!(p, Word::CommandSub(v) if *v == want)),
                "{name}"
            ),
            "chlc" => assert!(
                any_part(w(), |p| matches!(p, Word::Literal(s) if s.contains(&want))),
                "{name}"
            ),
            "chlc_any" => {
                let wants: Vec<&str> = want.split('\u{1f}').collect();
                assert!(
                    any_part(
                        w(),
                        |p| matches!(p, Word::Literal(s) if wants.iter().any(|w| s.contains(w)))
                    ),
                    "{name}"
                );
            }
            "litc" => assert!(lit_string(w()).contains(&want), "{name}: {want}"),
            "litprefix" => assert!(lit_string(w()).starts_with(&want), "{name}"),
            "litsuffix" => assert!(lit_string(w()).ends_with(&want), "{name}"),
            "litin" => {
                let got = lit_string(w());
                assert!(want.split('\u{1f}').any(|w| w == got), "{name}: {got:?}");
            }
            "var_prefix" => assert!(var_string(w()).starts_with(&want), "{name}"),
            "var_contains" => assert!(var_string(w()).contains(&want), "{name}"),
            "var_contains_any" => assert!(
                want.split('\u{1f}')
                    .any(|part| var_string(w()).contains(part)),
                "{name}"
            ),
            "cmd_contains" => assert!(cmd_string(w()).contains(&want), "{name}: {want}"),
            "expand_any" => assert!(matches!(w(), Word::Expand(_)), "{name}"),
            "exp_lit" => assert_eq!(lit_string(expand_inner(w())), want, "{name}"),
            "exp_var" => assert_eq!(var_string(expand_inner(w())), want, "{name}"),
            "exp_cmd" => assert!(matches!(expand_inner(w()), Word::CommandSub(_)), "{name}"),
            "exp_contains" => assert!(expand_inner(w()).to_string().contains(&want), "{name}"),
            "ifok_littext" => {
                if let Ok(cmds) = parse(&src) {
                    assert_lit_text(&cmds[0].words[idx], &want)
                }
            }
            other => panic!("{name}: unknown case kind {other}"),
        }
    }
}

fn expand_inner(w: &Word) -> &Word {
    let Word::Expand(inner) = w else {
        panic!("expected Expand, got {w:?}")
    };
    inner
}

fn var_string(w: &Word) -> &str {
    let Word::VarRef(n) = w else {
        panic!("expected VarRef, got {w:?}")
    };
    n
}

fn cmd_string(w: &Word) -> &str {
    let Word::CommandSub(s) = w else {
        panic!("expected CommandSub, got {w:?}")
    };
    s
}

macro_rules! case_table {
    ($module:ident, $file:literal) => {
        mod $module {
            #[test]
            fn case_table() {
                super::run_cases(include_str!($file));
            }
        }
    };
}
case_table!(basic, "data/basic_cases.tsv");
case_table!(braces, "data/braces_cases.tsv");
case_table!(cmd_sub, "data/cmd_sub_cases.tsv");
case_table!(cursor, "data/cursor_cases.tsv");
case_table!(edge_cases, "data/edge_cases_cases.tsv");
case_table!(escape, "data/escape_cases.tsv");
case_table!(jimtcl, "data/jimtcl_cases.tsv");
case_table!(tokens, "data/tokens_cases.tsv");
case_table!(variables, "data/variables_cases.tsv");
mod raw_strings;
