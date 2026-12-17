use super::*;

fn assert_lit(w: &Word, want: &str) {
    let Word::Literal(s) = w else {
        panic!("expected Literal({want:?}), got {w:?}")
    };
    assert_eq!(s, want, "literal mismatch: {w:?}");
}

fn assert_var(w: &Word, want: &str) {
    let Word::VarRef(name) = w else {
        panic!("expected VarRef({want:?}), got {w:?}")
    };
    assert_eq!(name, want, "varname mismatch: {w:?}");
}

fn assert_cmdsub(w: &Word, want: &str) {
    let Word::CommandSub(s) = w else {
        panic!("expected CommandSub({want:?}), got {w:?}")
    };
    assert_eq!(s, want, "cmdsub mismatch: {w:?}");
}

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
        match kind {
            "lit" => assert_lit(w(), &want),
            "var" => assert_var(w(), &want),
            "cmd" => assert_cmdsub(w(), &want),
            "disp" => assert_eq!(w().to_string(), want, "{name}: display mismatch: {:?}", w()),
            "littext" => assert_lit_text(w(), &want),
            "err" => assert_err_msg(&src, &want),
            "iserr" => assert!(parsed.is_err(), "{name}: expected error for {src:?}"),
            "ok" => assert!(parsed.is_ok(), "{name}: unexpected error: {parsed:?}"),
            "any" => {}
            "nonempty" => assert!(!cmds.is_empty(), "{name}: empty parse"),
            "mincmds" => assert!(cmds.len() >= want.parse::<usize>().unwrap(), "{name}"),
            "ncmds" => assert_eq!(cmds.len(), want.parse::<usize>().unwrap(), "{name}"),
            "nwords" => assert_eq!(
                cmds[idx].words.len(),
                want.parse::<usize>().unwrap(),
                "{name}"
            ),
            "lines" => {
                let want: Vec<u32> = want.split(',').map(|n| n.parse().unwrap()).collect();
                let got: Vec<u32> = cmds.iter().map(|c| c.line as u32).collect();
                assert_eq!(got, want, "{name}");
            }
            "concat_n" => assert_eq!(parts(w()).len(), want.parse::<usize>().unwrap(), "{name}"),
            "concat_min" => assert!(parts(w()).len() >= want.parse::<usize>().unwrap(), "{name}"),
            "parts_exact" => {
                let got: Vec<String> = parts(w()).iter().map(flat).collect();
                assert_eq!(got.join("\u{1f}"), want, "{name}: concat parts");
            }
            "all_cmd" => assert!(
                parts(w()).iter().all(|p| matches!(p, Word::CommandSub(_))),
                "{name}: non-cmd part"
            ),
            "count_var" => assert_eq!(
                parts(w())
                    .iter()
                    .filter(|p| matches!(p, Word::VarRef(_)))
                    .count(),
                want.parse::<usize>().unwrap(),
                "{name}"
            ),
            "has_var" => assert!(has_var(w(), &want), "{name}: missing VarRef {want:?}"),
            "has_cmd" => assert!(
                has_cmd(w(), Some(&want)),
                "{name}: missing CommandSub {want:?}"
            ),
            "any_cmd" => assert!(has_cmd(w(), None), "{name}: missing CommandSub"),
            "any_var" => assert!(
                has_var(w(), "")
                    || matches!(w(), Word::VarRef(_))
                    || parts(w()).iter().any(|p| matches!(p, Word::VarRef(_))),
                "{name}: missing VarRef"
            ),
            "chv" => assert!(
                parts(w())
                    .iter()
                    .any(|p| matches!(p, Word::VarRef(n) if *n == want)),
                "{name}: missing VarRef {want:?}"
            ),
            "chc" => assert!(
                parts(w())
                    .iter()
                    .any(|p| matches!(p, Word::CommandSub(s) if *s == want)),
                "{name}: missing CommandSub {want:?}"
            ),
            "chlc" => assert!(
                parts(w())
                    .iter()
                    .any(|p| matches!(p, Word::Literal(s) if s.contains(&want))),
                "{name}: missing Literal containing {want:?}"
            ),
            "chlc_any" => {
                let wants: Vec<&str> = want.split('\u{1f}').collect();
                assert!(
                    parts(w()).iter().any(
                        |p| matches!(p, Word::Literal(s) if wants.iter().any(|w| s.contains(w)))
                    ),
                    "{name}: no matching literal"
                );
            }
            "litc" => assert!(
                lit_string(w()).contains(&want),
                "{name}: literal missing {want:?}"
            ),
            "litprefix" => assert!(lit_string(w()).starts_with(&want), "{name}: literal prefix"),
            "litsuffix" => assert!(lit_string(w()).ends_with(&want), "{name}: literal suffix"),
            "litin" => {
                let got = lit_string(w());
                assert!(
                    want.split('\u{1f}').any(|w| w == got),
                    "{name}: literal {got:?}"
                );
            }
            "var_prefix" => match w() {
                Word::VarRef(n) => assert!(n.starts_with(&want), "{name}: var prefix"),
                _ => panic!("{name}: expected VarRef, got {:?}", w()),
            },
            "var_contains" => match w() {
                Word::VarRef(n) => assert!(n.contains(&want), "{name}: var contains"),
                _ => panic!("{name}: expected VarRef, got {:?}", w()),
            },
            "var_contains_any" => match w() {
                Word::VarRef(n) => assert!(want.split('\u{1f}').any(|w| n.contains(w)), "{name}"),
                _ => panic!("{name}: expected VarRef, got {:?}", w()),
            },
            "cmd_contains" => match w() {
                Word::CommandSub(s) => {
                    assert!(s.contains(&want), "{name}: cmdsub contains {want:?}")
                }
                _ => panic!("{name}: expected CommandSub, got {:?}", w()),
            },
            "expand_any" => assert!(matches!(w(), Word::Expand(_)), "{name}: expected Expand"),
            "exp_lit" => match w() {
                Word::Expand(inner) if matches!(inner.as_ref(), Word::Literal(_)) => {
                    let Word::Literal(s) = inner.as_ref() else {
                        unreachable!()
                    };
                    assert_eq!(s, &want, "{name}: expand literal");
                }
                _ => panic!("{name}: expected Expand(Literal), got {:?}", w()),
            },
            "exp_var" => match w() {
                Word::Expand(inner) if matches!(inner.as_ref(), Word::VarRef(_)) => {
                    let Word::VarRef(s) = inner.as_ref() else {
                        unreachable!()
                    };
                    assert_eq!(s, &want, "{name}: expand var");
                }
                _ => panic!("{name}: expected Expand(VarRef), got {:?}", w()),
            },
            "exp_cmd" => match w() {
                Word::Expand(inner) => {
                    assert!(matches!(inner.as_ref(), Word::CommandSub(_)), "{name}")
                }
                _ => panic!("{name}: expected Expand, got {:?}", w()),
            },
            "exp_contains" => match w() {
                Word::Expand(inner) => assert!(inner.to_string().contains(&want), "{name}"),
                _ => panic!("{name}: expected Expand, got {:?}", w()),
            },
            "ifok_littext" => {
                if let Ok(cmds) = parse(&src) {
                    assert_lit_text(&cmds[0].words[idx], &want)
                }
            }
            other => panic!("{name}: unknown case kind {other}"),
        }
    }
}

mod basic;
mod braces;
mod cmd_sub;
mod cursor;
mod edge_cases;
mod escape;
mod jimtcl;
mod raw_strings;
mod tokens;
mod variables;
