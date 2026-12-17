//! Henry Spencer 正则引擎的 Rust 移植（B 路径）。
//!
//! 项目计划与验收口径见 `specs/regex-spencer-port.md`；本模块当前处于
//! M1/M2（ARE 解析 + NFA 整体匹配），捕获 dissect/lookahead/回引在
//! M3/M4 落地。feature `regexp-spencer` 默认关闭，验证完成后转默认。

pub mod ast;
mod backtrack;
pub mod captures;
pub mod charset;
mod dfa;
mod fxhash;
pub mod matcher;
pub mod nfa;
pub mod parser;

/// 编译错误：`code` 为 tclsh 的 `REG_*` 名，`message` 为
/// "cannot compile regular expression pattern: " 之后的文本。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub code: &'static str,
    pub message: String,
}

impl Error {
    pub fn new(code: &'static str, message: &str) -> Error {
        Error {
            code,
            message: message.to_string(),
        }
    }
}

pub use ast::{AssertKind, Flags, Node, DUPINF, DUPMAX};
pub use captures::Captures;
pub use charset::{CharSet, Item, Pred};
pub use matcher::Match;
pub use nfa::Prog;
pub use parser::Options;

/// Character equality under the program's case-insensitive flag.
#[inline]
pub(crate) fn char_eq(icase: bool, a: char, b: char) -> bool {
    a == b
        || (icase
            && (a == b.to_lowercase().next().unwrap_or(b)
                || a == b.to_uppercase().next().unwrap_or(b)))
}

/// Clear every capture group inside `n` (Spencer `zaptreesubs`).
pub(crate) fn zap_captures(n: &ast::Node, caps: &mut [Option<(usize, usize)>]) {
    if let ast::NodeKind::Capture { subno, .. } = &n.kind {
        if *subno < caps.len() {
            caps[*subno] = None;
        }
    }
    n.for_each_child(|child| zap_captures(child, caps));
}

/// 编译为 NFA（M2：不含回引/lookahead）。
pub fn compile(pattern: &str, opts: Options) -> Result<Prog, Error> {
    compile_with_options(pattern, opts).map(|(prog, _)| prog)
}

/// 编译并返回前缀/内嵌选项生效后的 Options（-about 需要判断
/// expanded/quote 等最终状态）。
pub fn compile_with_options(pattern: &str, opts: Options) -> Result<(Prog, Options), Error> {
    let (tree, effective) = parser::parse_with_options(pattern, opts)?;
    Ok((nfa::compile(&tree, effective.icase)?, effective))
}

thread_local! {
    /// Set when a matcher gave up before it finished — the backtracker's
    /// step and endpoint budgets, the capture dissection's depth limit.
    /// What it returned is then not an answer, and the command layer
    /// reports it rather than pass a partial result off as "no match"
    /// (`regexp {a+()\1x}` on 2,000 characters used to return 0).
    static OVER_BUDGET: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
}

/// A matcher ran out of budget (see [`OVER_BUDGET`]).
pub(crate) fn over_budget() {
    let _ = OVER_BUDGET.try_with(|f| f.set(true));
}

/// Whether a matcher ran out of budget since the last call; resets it.
pub fn take_over_budget() -> bool {
    OVER_BUDGET.with(|f| f.replace(false))
}

/// Whether a matcher ran out of budget (without resetting it).
pub fn is_over_budget() -> bool {
    OVER_BUDGET.with(|f| f.get())
}

/// 运行时选择。Spencer 移植已是默认引擎；`RTCL_REGEX_ENGINE=fast`
///（或 `0`/`off`）可退回旧的 fast/BT 路径（差分/应急用），
/// `spencer`/`1` 显式选择新引擎。
pub fn engine_selected() -> bool {
    !matches!(
        std::env::var("RTCL_REGEX_ENGINE").as_deref(),
        Ok("fast") | Ok("0") | Ok("off")
    )
}

/// 解析为 `subre` 树（解析器单测/调试入口）。
pub fn parse(pattern: &str, opts: Options) -> Result<Node, Error> {
    parser::parse(pattern, opts)
}

/// 在 `text` 上从 `from` 起做 leftmost-longest（或 SHORTER）整体匹配。
pub fn find(prog: &Prog, text: &str, from: usize) -> Option<Match> {
    let chars: Vec<char> = text.chars().collect();
    matcher::find(prog, &chars, from)
}

pub fn is_match(prog: &Prog, text: &str, from: usize) -> bool {
    find(prog, text, from).is_some()
}

/// 匹配并返回捕获 span（0=整体；未参与组为 None）。
pub fn captures(prog: &Prog, text: &str, from: usize) -> Option<Captures> {
    let chars: Vec<char> = text.chars().collect();
    captures::exec(prog, &chars, from, from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bre() -> Options {
        Options {
            bre: true,
            ..Options::default()
        }
    }

    fn ere() -> Options {
        Options {
            ere: true,
            ..Options::default()
        }
    }

    fn unhex(s: &str) -> String {
        let bytes: Vec<u8> = (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex"))
            .collect();
        String::from_utf8(bytes).expect("utf8")
    }

    fn span(s: &str) -> Option<(usize, usize)> {
        if s == "-" {
            None
        } else {
            let (a, b) = s.split_once(',').expect("span");
            Some((a.parse().unwrap(), b.parse().unwrap()))
        }
    }

    fn check(pat: &str, text: &str, opts: Options, want: Option<(usize, usize)>) {
        let prog = compile(pat, opts).unwrap();
        let got = find(&prog, text, 0).map(|m| (m.start, m.end));
        assert_eq!(got, want, "{pat:?} on {text:?}");
    }

    fn check_err(pat: &str, opts: Options, code: &str) {
        assert_eq!(compile(pat, opts).unwrap_err().code, code, "{pat}");
    }

    fn check_ok(pat: &str, opts: Options) {
        assert!(compile(pat, opts).is_ok(), "{pat}");
    }

    fn run_cases(data: &str) {
        for line in data.lines().filter(|l| !l.is_empty()) {
            let c: Vec<&str> = line.split('\t').collect();
            let (name, kind, num, pat, text, want) =
                (c[0], c[1], c[2], unhex(c[3]), unhex(c[4]), unhex(c[5]));
            let idx: usize = num.parse().unwrap_or(0);
            match kind {
                "match" => check(&pat, &text, Options::default(), span(&want)),
                "shorter" => assert_eq!(
                    compile(&pat, Options::default()).unwrap().flags.shorter,
                    want == "1",
                    "{name}"
                ),
                "err" => check_err(&pat, Options::default(), &want),
                "parse" => _ = parse(&pat, Options::default()),
                "bre" => check(&pat, &text, bre(), span(&want)),
                "bre_err" => check_err(&pat, bre(), &want),
                "ere_auto" => {
                    let opts = if pat.starts_with("(?e)") || pat.starts_with("(?b)") {
                        Options::default()
                    } else {
                        ere()
                    };
                    check(&pat, &text, opts, span(&want));
                }
                "anchored" => {
                    let prog = compile(&pat, Options::default()).unwrap();
                    let chars: Vec<char> = text.chars().collect();
                    let got = matcher::find_from(&prog, &chars, idx, idx).map(|m| (m.start, m.end));
                    assert_eq!(got, span(&want), "{name}: {pat:?} on {text:?}");
                }
                "impossible" => {
                    let prog = compile(&pat, Options::default()).unwrap();
                    assert_eq!(ast::impossible(&prog.tree), want == "1", "{name}");
                }
                "req_literal" => {
                    let got = compile(&pat, Options::default()).unwrap().required_literal;
                    assert_eq!(
                        got.as_deref(),
                        (want != "-").then_some(want.as_str()),
                        "{name}"
                    );
                }
                "req_char" => {
                    let got = compile(&pat, Options::default()).unwrap().required_char;
                    assert_eq!(
                        got,
                        (want != "-").then(|| want.chars().next().unwrap()),
                        "{name}"
                    );
                }
                "icase_match" | "newline_match" | "nlstop_match" | "default_is" => {
                    let opts = Options {
                        icase: kind == "icase_match",
                        newline: kind == "newline_match",
                        nlstop: kind == "nlstop_match",
                        ..Options::default()
                    };
                    let prog = compile(&pat, opts).unwrap();
                    assert_eq!(is_match(&prog, &text, idx), want == "1", "{name}");
                }
                "bre_ok" => check_ok(&pat, bre()),
                "ere_iserr" => assert!(compile(&pat, ere()).is_err(), "{name}"),
                "ok" => check_ok(&pat, Options::default()),
                "anchored_ss" => {
                    let (from, ss) = num.split_once(':').unwrap();
                    let prog = compile(
                        &pat,
                        Options {
                            nlanch: true,
                            ..Options::default()
                        },
                    )
                    .unwrap();
                    let chars: Vec<char> = text.chars().collect();
                    let got = matcher::find_from(
                        &prog,
                        &chars,
                        from.parse().unwrap(),
                        ss.parse().unwrap(),
                    );
                    assert_eq!(got.map(|m| (m.start, m.end)), span(&want), "{name}");
                }
                "caps" => {
                    let prog = compile(&pat, Options::default()).unwrap();
                    let chars: Vec<char> = text.chars().collect();
                    let caps = captures::exec(&prog, &chars, 0, 0).unwrap();
                    for part in want.split(';') {
                        let v: Vec<usize> = part.split(',').map(|x| x.parse().unwrap()).collect();
                        assert_eq!(caps.spans[v[0]], Some((v[1], v[2])), "{name}");
                    }
                }
                "cps_find" => {
                    let prog = compile(&pat, Options::default()).unwrap();
                    let chars: Vec<char> = text
                        .split(',')
                        .map(|x| char::from_u32(x.parse().unwrap()).unwrap())
                        .collect();
                    let m = matcher::find_from(&prog, &chars, idx, idx).unwrap();
                    assert_eq!(Some((m.start, m.end)), span(&want), "{name}");
                }
                other => panic!("{name}: unknown kind {other}"),
            }
        }
    }

    #[test]
    fn fixture_cases() {
        run_cases(include_str!("data/lib_cases.tsv"));
    }

    #[test]
    fn custom_matcher_edges() {
        run_cases(include_str!("data/lib_edge_cases.tsv"));
    }
}
