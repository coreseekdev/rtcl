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
                interp.eval_expr(f[2]).unwrap().as_int(),
                Some(f[3].parse().unwrap()),
                "{}",
                f[2]
            ),
            "eval_bool" => assert_eq!(
                interp.eval_expr(f[2]).unwrap().as_bool(),
                Some(f[3] == "true"),
                "{}",
                f[2]
            ),
            "eval_float" => assert_eq!(
                interp.eval_expr(f[2]).unwrap().as_float(),
                Some(f[3].parse().unwrap()),
                "{}",
                f[2]
            ),
            "eval_str" => assert_eq!(
                interp.eval_expr(f[2]).unwrap().as_str(),
                f[3],
                "{}",
                f[2]
            ),
            "eval_str_contains" => {
                let r = interp.eval_expr(f[2]).unwrap();
                assert!(r.as_str().contains(f[3]), "{} = {}", f[2], r.as_str());
            }
            "eval_err_eq" => {
                assert_eq!(interp.eval_expr(f[2]).unwrap_err().to_string(), f[3])
            }
            "eval_err_contains" => {
                let err = interp.eval_expr(f[2]).unwrap_err().to_string();
                assert!(err.contains(f[3]), "{}", err);
            }
            "eval_err_contains2" => {
                let err = interp.eval_expr(f[2]).unwrap_err().to_string();
                assert!(err.contains(f[3]), "{}", err);
                assert!(err.contains(f[4]), "{}", err);
            }
            "eval_bareword_err" => {
                let e = f[2];
                let err = interp.eval_expr(e).unwrap_err().to_string();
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

