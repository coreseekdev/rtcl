use super::*;

fn run_fixture(name: &str) {
    let mut interp = Interp::new();
    for line in include_str!("data/expr_tests.tsv").lines() {
        let f: Vec<&str> = line.split('\t').collect();
        if f.first() != Some(&name) {
            continue;
        }
        match f[1] {
            "set_var_int" => {
                interp
                    .set_var(f[2], Value::from_int(f[3].parse().unwrap()))
                    .unwrap();
            }
            "set_var_str" => {
                interp.set_var(f[2], Value::from_str(f[3])).unwrap();
            }
            "eval_int" => assert_eq!(
                eval_expr(&mut interp, f[2]).unwrap().as_int(),
                Some(f[3].parse().unwrap()),
                "{}",
                f[2]
            ),
            "eval_bool" => assert_eq!(
                eval_expr(&mut interp, f[2]).unwrap().as_bool(),
                Some(f[3] == "true"),
                "{}",
                f[2]
            ),
            "eval_float" => assert_eq!(
                eval_expr(&mut interp, f[2]).unwrap().as_float(),
                Some(f[3].parse().unwrap()),
                "{}",
                f[2]
            ),
            "eval_str" => assert_eq!(
                eval_expr(&mut interp, f[2]).unwrap().as_str(),
                f[3],
                "{}",
                f[2]
            ),
            "eval_str_contains" => {
                let r = eval_expr(&mut interp, f[2]).unwrap();
                assert!(r.as_str().contains(f[3]), "{} = {}", f[2], r.as_str());
            }
            "eval_err_eq" => {
                assert_eq!(eval_expr(&mut interp, f[2]).unwrap_err().to_string(), f[3])
            }
            "eval_err_contains" => {
                let err = eval_expr(&mut interp, f[2]).unwrap_err().to_string();
                assert!(err.contains(f[3]), "{}", err);
            }
            "eval_err_contains2" => {
                let err = eval_expr(&mut interp, f[2]).unwrap_err().to_string();
                assert!(err.contains(f[3]), "{}", err);
                assert!(err.contains(f[4]), "{}", err);
            }
            "eval_bareword_err" => {
                let e = f[2];
                let err = eval_expr(&mut interp, e).unwrap_err().to_string();
                assert!(
                    err.contains(&format!("invalid bareword \"{}\"", e)),
                    "expr {}: got {}",
                    e,
                    err
                );
            }
            "interp_str" => assert_eq!(interp.eval(f[2]).unwrap().as_str(), f[3]),
            op => panic!("unknown op {op}"),
        }
    }
}

macro_rules! fixtures {
    ($($name:ident),* $(,)?) => {$(
        #[test]
        fn $name() {
            run_fixture(stringify!($name));
        }
    )*};
}

fixtures! {
    test_arithmetic,
    test_comparison,
    test_logical,
    test_functions,
    test_variables,
    test_lt_gt_le_ge,
    test_glob_match_op,
    test_triple_angle_is_lex_error,
    test_shift_still_works,
    test_expr_braced_literal_escaped_brace,
    test_expr_braced_literal_keeps_backslashes_literal,
    test_expr_braced_literal_escaped_brace_in_if,
    test_sqrt_negative_domain_error,
    test_log_negative_domain_error,
    test_log_zero_is_neg_inf,
    test_asin_acos_domain_error,
    test_pow_negative_base_fractional_exponent,
    test_fmod_by_zero_domain_error,
    test_logical_returns_boolean_not_operand,
    test_glued_eq_ne_in_operators,
    test_invalid_bareword_after_digits,
    test_chained_unary_signs,
    test_bool_literals_keep_string_form,
    test_isqrt_error_messages,
    test_min_int_literal,
    test_exponent_floats_keep_exponent,
    test_mathfunc_namespace_commands,
    test_isqrt_non_numeric_arg_message,
    test_braced_numeric_string_normalized,
    test_nan_compares_unequal,
}

#[cfg(feature = "regexp")]
#[test]
fn test_regexp_match_op() {
    run_fixture("test_regexp_match_op");
}

/// int×float 精确比较的分数带双向往返（mathop-25.31 钉形）：负小数
/// 余部曾错报 Equal（t=trunc(f)=-0.0、frac<0 走 else）——`"-1.19e-41"
/// == 0` 真、`< 0` 假。
#[test]
fn test_int_float_cmp_negative_fraction() {
    let a = Value::from_str("-1.1939373899045318e-41");
    let b = Value::from_int(0);
    assert!(
        crate::types::expr_ops::cmp_bool(&a, &b, 0),
        "tiny negative float < 0"
    );
    assert!(
        !crate::types::expr_ops::cmp_bool(&a, &b, 4),
        "tiny negative float != 0"
    );
    // 正分数仍 Less（5 < 5.5）；零分数 Equal（3 == 3.0）
    let a2 = Value::from_str("5");
    let b2 = Value::from_str("5.5");
    assert!(crate::types::expr_ops::cmp_bool(&a2, &b2, 0));
    let a3 = Value::from_str("3");
    let b3 = Value::from_str("3.0");
    assert!(crate::types::expr_ops::cmp_bool(&a3, &b3, 4));
}

// --- G1 1.4 跨扫描器一致性：expr 求值器的 collect_bracket_command 与
// rd::scan 共享原语在同一 `[...]` 输入上必须切出同一段文本。语料 =
// judge 语料 + probes + 确定性变异（种子固定，CI 可复现）。
#[test]
fn collect_bracket_matches_shared_primitive() {
    use std::path::Path;

    struct XorShift(u64);
    impl XorShift {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() as usize) % n
        }
    }

    fn load_seeds() -> Vec<String> {
        let mut seeds: Vec<String> = vec![
            "set x [expr {$a($k) + [format %d 7]}]".into(),
            "puts \"len=[llength $x]\"; subst {[a\"b;c\"d]}".into(),
        ];
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../judge");
        let mut total = 0usize;
        for dir in ["corpus", "probes"] {
            let Ok(rd) = std::fs::read_dir(base.join(dir)) else {
                continue;
            };
            let mut paths: Vec<_> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == "tcl"))
                .collect();
            paths.sort();
            for p in paths {
                let Ok(text) = std::fs::read_to_string(&p) else {
                    continue;
                };
                if total + text.len() > 2_000_000 {
                    break;
                }
                total += text.len();
                seeds.push(text);
            }
        }
        seeds
    }

    fn mutate(s: &str, rng: &mut XorShift) -> String {
        let mut v = s.as_bytes().to_vec();
        const SPECIAL: &[u8] = b"[]{}\"$;\\#\n\r ab";
        match rng.next() % 5 {
            0 => {
                let keep = rng.below(v.len() + 1);
                v.truncate(keep);
            }
            1 if !v.is_empty() => {
                let n = v.len();
                let (a, b) = (rng.below(n), rng.below(n));
                let seg = v[a.min(b)..a.max(b) + 1].to_vec();
                let tail = v.split_off(rng.below(n + 1));
                v.extend_from_slice(&seg);
                v.extend(tail);
            }
            2 => {
                let c = SPECIAL[rng.below(SPECIAL.len())];
                v.insert(rng.below(v.len() + 1), c);
            }
            3 if !v.is_empty() => {
                v.remove(rng.below(v.len()));
            }
            _ if !v.is_empty() => {
                let i = rng.below(v.len());
                v[i] = SPECIAL[rng.below(SPECIAL.len())];
            }
            _ => {}
        }
        String::from_utf8_lossy(&v).into_owned()
    }

    let mut interp = Interp::new();
    let seeds = load_seeds();
    let mut rng = XorShift(0x0DDB_1A5E_5EED_5EED);
    let mut cases = 0usize;
    'outer: for seed in &seeds {
        let mut script = seed.trim().to_string();
        if script.is_empty() {
            continue;
        }
        for _ in 0..12 {
            let wrapped = format!("[{script}]");
            let chars: Vec<char> = wrapped.chars().collect();
            // 求值器侧：collect_bracket_command（pos 已越过 `[`）
            let mut parser = ExprParser::new(&wrapped, &mut interp);
            parser.pos = 1;
            let got = parser.collect_bracket_command();
            // 期望侧：共享原语（Ok → 开闭区间内文本；Err → EOF 前部分）
            let want: String =
                match rtcl_parser::rd::scan::skip_bracket_script(chars.as_slice(), 0, 0) {
                    Ok(after) => chars[1..after - 1].iter().collect(),
                    Err(_) => chars[1..].iter().collect(),
                };
            cases += 1;
            assert_eq!(got, want, "collect 切片分歧: {wrapped:?}");
            script = mutate(&script, &mut rng);
            if script.len() > 6_000 || cases > 3_000 {
                break 'outer;
            }
        }
    }
    assert!(cases > 150, "变异空间过小: {cases}");
}
