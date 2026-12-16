//! Control flow commands: if, switch, break, continue, return, exit,
//! catch, error, try, tailcall.

use crate::error::{Error, Result};
use crate::interp::Interp;
use crate::value::Value;

use super::list::{set_error_code, tcl_err};
use crate::interp::error_code as ec;

/// Evaluate an `if` arm body script.  tclsh compiles these constructs
/// inline: a body error propagates framelessly (F2/N8 — no frame names the
/// `if` command itself), so mark the next harness append suppressed.
///
/// The body also gets cmd_while's line rebasing: tclsh compiles against one
/// absolute line table, so a body command's `(procedure ... line N)` reports
/// its line in the enclosing script — the arm sits on the `if` command's
/// line — not within the body text (`if {0} {…} else { nosuch }` on the
/// proc body's second line reports line 2, not 1).  A body from a variable
/// keeps the unshifted numbering (origin unknowable).
///
/// `same_unit`: the compiler inlined this `if` (all arms verbatim; see
/// [`if_inline_body_indices`]) — the arm body is part of the proc's unit,
/// so its script keeps the lexical (compiled-context) evaluation, and a
/// foreach dispatched from inside it takes the compiled semantics exactly
/// as it would inside the unit the compiler built.
fn eval_arm_body(
    interp: &mut Interp,
    word_idx: usize,
    body_val: &Value,
    total_args: usize,
    same_unit: bool,
    inline_shape: bool,
) -> Result<Value> {
    let script = body_val.as_str();
    let saved_offset = interp.line_offset;
    let offset = match interp.body_is_verbatim_script(word_idx, script) {
        Some(extra) => Some(saved_offset + interp.cur_cmd_line.max(1) - 1 + extra),
        None => None,
    };
    let pushed_cf = if let Some(off) = offset {
        interp.line_offset = off;
        false
    } else {
        let (kind, file, base_line) =
            interp.resolve_script_provenance(word_idx, body_val, total_args);
        interp.line_offset = 0;
        interp.push_cmd_frame(kind, file, base_line);
        true
    };
    if same_unit {
        interp.next_eval_lexical = true;
    }
    let r = interp.eval_site_plain(
        super::super::eval_site::EvalSite::EvalString,
        script,
        body_val.cl_locs(),
    );
    if pushed_cf {
        interp.pop_cmd_frame();
    }
    interp.line_offset = saved_offset;
    if let Err(e) = &r {
        // Only a true error participates in harness-frame suppression —
        // a control-flow completion (break/continue/return) never reaches
        // an append, and arming `fresh` for it would leak into the NEXT
        // error's framing, swallowing one of its harness frames
        // (`if {...; continue}` followed by an unrelated error).
        //
        // tclsh 的抑制只对**内联**体成立（字面量体编进同一单元，if 自己
        // 不产生日志事件）；动态体是单独求值的脚本，错误回到 if 命令
        // 站点时记 invoker 帧（`invoked from within "if {1} $q"`）——
        // 不布防 fresh，让站点 harness 正常记。文件执行语境（TclEvalEx
        // 逐命令）字面体同样分派（体 = 独立单元），同动态体帧形。
        if interp.err_is_error(e) && inline_shape && !interp.in_file_script {
            interp.error_state.set_err_fresh(true);
        }
    }
    r
}

/// Value-level mirror of `Compiler::compile_if`'s structural walk: the
/// word indices of every body this `if` could run, `Some` only when the
/// word sequence matches the grammar the compiler inlines — any
/// deviation (dangling keyword, non-keyword word after a body, trailing
/// words after `else`, non-literal keyword words) means the compiler
/// dispatches the real `if`, so the tree side must not preserve the unit
/// context through the bodies either (a foreach inside them stays
/// dispatched in BOTH engines).
fn if_inline_body_indices(interp: &Interp, args: &[Value]) -> Option<Vec<usize>> {
    let is_kw = |i: usize, kw: &str| {
        args.get(i).is_some_and(|v| v.as_str() == kw) && interp.word_is_plain_literal(i, kw)
    };
    // 命令头也必须是字面 `if`：`set z if; $z ...` 是运行期计算命令名，
    // tclsh 的 TclCompileIfCmd 不内联（if-5.10/7.4：体错误回站点记
    // invoker 帧）。
    if !is_kw(0, "if") {
        return None;
    }
    let n = args.len();
    let mut idxs = Vec::new();
    // args[1] 是首个条件词；每个分支体词在其后（可跳过 `then`）。
    let mut cond = 1usize;
    loop {
        // 条件词必须字面——TclCompileIfCmd 的内联门（动态条件时整条
        // if 走 DynCall，体不内联）。
        if cond >= n || !interp.word_is_plain_literal(cond, args[cond].as_str()) {
            return None;
        }
        let mut i = cond + 1;
        if is_kw(i, "then") {
            i += 1;
        }
        if i >= n {
            return None; // condition without body
        }
        idxs.push(i);
        i += 1;
        if i >= n {
            break;
        }
        if is_kw(i, "elseif") {
            cond = i + 1;
        } else if is_kw(i, "else") {
            i += 1;
            if i + 1 != n {
                return None; // missing body / trailing words
            }
            idxs.push(i);
            break;
        } else {
            return None; // implicit-arm shape: the compiler DynCalls
        }
    }
    Some(idxs)
}

pub fn cmd_if(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(Error::wrong_args_msg(format!(
            "wrong # args: no expression after \"{}\" argument",
            args[0].as_str()
        )));
    }

    // The compiler's all-or-nothing inline decision, evaluated before any
    // arm runs: every body of a structurally inlinable `if` is part of
    // the proc's unit, so all of them keep the lexical context.
    // inline_shape = 分支/条件全字面（tclsh 编译器的 if 内联门）——它
    // 同时决定错误出口语义：内联体不出 if 帧，派发体在 if 站点记
    // invoker 帧。
    let inline_shape = if_inline_body_indices(interp, args).is_some_and(|idxs| {
        idxs.iter()
            .all(|&bi| interp.body_would_compile(bi, args[bi].as_str()))
    });
    // 步骤 6b：catch 词法体单元内分派的 if 同取 frameless 形。
    let same_unit = (interp.lexical_body || interp.lexical_ctx_unit) && inline_shape;

    // 条件语境不做结果规范化（tclsh 的 jumpFalse 转换先行——NaN 条件
    // 报转换错而非 expr 命令的 domain error，C16 9.1 钉形）。
    let cond = interp.eval_expr_cond_arg(1, &args[1], args.len())?;
    let mut value = crate::types::expr_funcs::strict_bool(&cond)?;

    // oracle TclNRIfObjCmd/IfConditionCallback：条件先求值，随后**扫描
    // 整条结构**（含后续 elseif/else 的体缺失/多余词校验），只对尚未
    // 选中分支的 elseif 求条件；选中体最后求值。旧实现命中分支即
    // eval 返回，跳过结构校验（if-2.2/2.3/3.2/6.2/7.2、compile-5.3）。
    let n = args.len();
    let total_args = n;
    let missing = |last_idx: usize| {
        Error::wrong_args_msg(format!(
            "wrong # args: no script following \"{}\" argument",
            args[last_idx].as_str()
        ))
    };
    let mut then_idx: Option<usize> = None;
    let mut i = 1usize;
    let clause: String;
    loop {
        i += 1;
        if i >= n {
            return Err(missing(i - 1));
        }
        let mut word = args[i].as_str();
        if word == "then" {
            i += 1;
        }
        if i >= n {
            return Err(missing(i - 1));
        }
        if value {
            then_idx = Some(i);
            value = false;
        }
        i += 1;
        if i >= n {
            if let Some(ti) = then_idx {
                return eval_arm_body(interp, ti, &args[ti], total_args, same_unit, inline_shape);
            }
            return Ok(Value::empty());
        }
        word = args[i].as_str();
        if word != "elseif" {
            clause = word.to_string();
            break;
        }
        i += 1;
        if i >= n {
            return Err(Error::wrong_args_msg(format!(
                "wrong # args: no expression after \"{}\" argument",
                word
            )));
        }
        if then_idx.is_none() {
            let c = interp.eval_expr_cond_arg(i, &args[i], total_args)?;
            value = crate::types::expr_funcs::strict_bool(&c)?;
        }
    }
    if clause == "else" {
        i += 1;
        if i >= n {
            return Err(missing(i - 1));
        }
    }
    if i < n - 1 {
        return Err(Error::wrong_args_msg(
            "wrong # args: extra words after \"else\" clause in \"if\" command",
        ));
    }
    if let Some(ti) = then_idx {
        return eval_arm_body(interp, ti, &args[ti], total_args, same_unit, inline_shape);
    }
    eval_arm_body(interp, i, &args[i], total_args, same_unit, inline_shape)
}

pub fn cmd_switch(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    const SWITCH_USAGE: &str = "?-option ...? string ?pattern body ...? ?default body?";
    let objc = args.len();

    #[derive(PartialEq, Clone, Copy)]
    enum MatchMode {
        Exact,
        Glob,
        Regexp,
        Integer,
    }

    impl MatchMode {
        fn option_name(self) -> &'static str {
            match self {
                MatchMode::Exact => "-exact",
                MatchMode::Glob => "-glob",
                MatchMode::Regexp => "-regexp",
                MatchMode::Integer => "-integer",
            }
        }
    }

    // tclsh parses options only while two arguments (string + at least one
    // pattern) remain — `switch -- x` never consumes the "--", so the string
    // is "--" and the lone "x" is an odd list element.
    const OPTIONS: [&str; 8] = [
        "-exact",
        "-glob",
        "-indexvar",
        "-integer",
        "-matchvar",
        "-nocase",
        "-regexp",
        "--",
    ];
    const OPTION_LIST: &str =
        "must be -exact, -glob, -indexvar, -integer, -matchvar, -nocase, -regexp, or --";
    let mut mode = MatchMode::Exact;
    let mut found_mode = false;
    let mut nocase = false;
    let mut matchvar: Option<String> = None;
    let mut indexvar: Option<String> = None;

    let bad_option = |interp: &mut Interp, opt: &str, msg: &str, code: &str| {
        set_error_code(interp, code);
        tcl_err(format!("bad option \"{}\": {}", opt, msg))
    };

    let mut i = 1usize;
    while i + 2 < objc {
        if !args[i].as_str().starts_with('-') {
            break;
        }
        // Tcl_GetIndexFromObj: unique case-sensitive prefix match.
        let word = args[i].as_str();
        let hits: Vec<&str> = OPTIONS
            .iter()
            .copied()
            .filter(|o| o.starts_with(word))
            .collect();
        let opt = match hits.as_slice() {
            [one] => *one,
            _ => {
                return Err(bad_option(
                    interp,
                    word,
                    OPTION_LIST,
                    &ec::lookup_index_option(&word),
                ));
            }
        };
        match opt {
            "-exact" | "-glob" | "-regexp" | "-integer" => {
                if found_mode {
                    return Err(bad_option(
                        interp,
                        word,
                        &format!("{} option already found", mode.option_name()),
                        "TCL OPERATION SWITCH DOUBLEOPT",
                    ));
                }
                found_mode = true;
                mode = match opt {
                    "-glob" => MatchMode::Glob,
                    "-regexp" => MatchMode::Regexp,
                    "-integer" => MatchMode::Integer,
                    _ => MatchMode::Exact,
                };
            }
            "-nocase" => nocase = true,
            "-indexvar" | "-matchvar" => {
                i += 1;
                if i + 2 >= objc {
                    return Err(Error::runtime(
                        format!("missing variable name argument to {} option", opt),
                        crate::error::ErrorCode::Generic,
                    ));
                }
                if opt == "-indexvar" {
                    indexvar = Some(args[i].as_str().to_string());
                } else {
                    matchvar = Some(args[i].as_str().to_string());
                }
            }
            _ => {
                // "--": skip and stop option parsing.
                i += 1;
                break;
            }
        }
        i += 1;
    }

    if objc < i + 2 {
        return Err(Error::wrong_args_with_usage(
            "switch",
            2,
            objc,
            SWITCH_USAGE,
        ));
    }
    if (matchvar.is_some() || indexvar.is_some()) && mode != MatchMode::Regexp {
        let which = if matchvar.is_some() {
            "-matchvar"
        } else {
            "-indexvar"
        };
        return Err(Error::runtime(
            format!("{} option requires -regexp option", which),
            crate::error::ErrorCode::Generic,
        ));
    }
    // -integer rejects -nocase (9.1; either spelling order, pinned:
    // TCL OPERATION SWITCH MODERESTRICTION).
    if nocase && mode == MatchMode::Integer {
        set_error_code(interp, ec::TCL_OPERATION_SWITCH_MODERESTRICTION);
        return Err(tcl_err(
            "-nocase option cannot be used with -integer option",
        ));
    }

    let string = args[i].as_str();
    i += 1;

    // -integer: the STRING is parsed once up front (a bad one errors
    // before any arm runs, even with a default arm — pinned), each
    // PATTERN lazily as its arm is compared.  The literal grammar is
    // Tcl's (0x/0o/0b/legacy octal, sign); doubles and huge bignums are
    // rejected by GetWideIntFromObj's error shapes.
    let int_string: Option<i64>;
    if mode == MatchMode::Integer {
        int_string = Some(switch_int_value(interp, string)?);
    } else {
        int_string = None;
    }

    let single_list = objc - i == 1;
    let body_start_arg = i;
    let patterns: Vec<(String, String)> = if single_list {
        let list = args[i].as_list().unwrap_or_default();
        if list.is_empty() {
            return Err(Error::wrong_args_msg(
                "wrong # args: should be \"switch ?-option ...? string {?pattern body ...? ?default body?}\"",
            ));
        }
        if !list.len().is_multiple_of(2) {
            let pats: Vec<String> = list.iter().map(|v| v.as_str().to_string()).collect();
            return Err(extra_pattern_error(true, &pats));
        }
        list.chunks(2)
            .map(|c| (c[0].as_str().to_string(), c[1].as_str().to_string()))
            .collect()
    } else {
        if !(objc - i).is_multiple_of(2) {
            let pats: Vec<String> = args[i..].iter().map(|v| v.as_str().to_string()).collect();
            return Err(extra_pattern_error(false, &pats));
        }
        args[i..]
            .chunks(2)
            .map(|c| (c[0].as_str().to_string(), c[1].as_str().to_string()))
            .collect()
    };

    // Pre-validation: a trailing "-" body means its pattern has no body at
    // all — tclsh reports this BEFORE any matching happens
    // (switch-7.3: {a - b -foo c -} names "c", never reaching "-foo").
    if patterns.last().map(|p| p.1.as_str()) == Some("-") {
        let name = patterns[patterns.len() - 1].0.clone();
        return Err(Error::runtime(
            format!("no body specified for pattern \"{}\"", name),
            crate::error::ErrorCode::Generic,
        ));
    }

    let fold = |s: &str| {
        if nocase {
            s.to_ascii_lowercase()
        } else {
            s.to_string()
        }
    };
    let haystack = fold(string);
    let n = patterns.len();

    for pi in 0..n {
        let (pattern, body) = &patterns[pi];

        // Only the LAST pair, spelled exactly "default" (case-sensitive,
        // even under -nocase), is the fallback arm. Earlier "default"
        // words are ordinary patterns — in exact mode the string
        // "default" matches one literally (switch-1.6).
        if pi == n - 1 && pattern == "default" {
            // TIP #75: reaching the default arm with -matchvar/-indexvar
            // set stores empty lists (switch-11.4: x becomes {}).
            if let Some(name) = &indexvar {
                interp.set_var(name, Value::empty())?;
            }
            if let Some(name) = &matchvar {
                interp.set_var(name, Value::empty())?;
            }
            return eval_switch_arm(interp, pattern, body, args, body_start_arg, single_list, pi);
        }

        let matched = match mode {
            MatchMode::Integer => {
                // The string parsed clean up front; a pattern that is not
                // an integer errors when the scan reaches it (pinned:
                // `switch -integer 9 {x {...} default {...}}` -> expected
                // integer but got "x").
                let pv = switch_int_value(interp, pattern)?;
                pv == int_string.unwrap_or(0)
            }
            MatchMode::Exact => haystack == fold(pattern),
            MatchMode::Glob => super::super::glob_match(&fold(pattern), &haystack),
            MatchMode::Regexp => {
                #[cfg(feature = "regexp")]
                {
                    // The engine `regexp` matches by — tclsh has one.  A
                    // pattern was compiled here on its own, with the
                    // `regex` crate and on every call: differently from
                    // `regexp` (`\y`, `\m`, lookaheads and
                    // backreferences never matched, a pattern the crate
                    // rejects never matched either) and slowly.
                    let engine = super::regexp_cmds::compile_engine_cached(
                        interp, pattern, nocase, false, false, false,
                    )
                    .map_err(Error::Msg)?;
                    engine.is_match(&haystack)
                }
                #[cfg(not(feature = "regexp"))]
                {
                    let _ = nocase;
                    return Err(Error::runtime(
                        "switch -regexp requires 'regexp' feature",
                        crate::error::ErrorCode::Generic,
                    ));
                }
            }
        };

        if matched {
            if mode == MatchMode::Regexp {
                #[cfg(feature = "regexp")]
                {
                    let engine = super::regexp_cmds::compile_engine_cached(
                        interp, pattern, nocase, false, false, false,
                    )
                    .map_err(Error::Msg)?;
                    set_regexp_match_vars(interp, &matchvar, &indexvar, &engine, &haystack)?;
                }
                #[cfg(not(feature = "regexp"))]
                {
                    let _ = (&matchvar, &indexvar, &haystack, nocase);
                }
            }
            // A "-" body falls through: take the next body position that is
            // not exactly "-", skipping over intervening patterns without
            // examining them (switch-7.1).
            let mut j = pi;
            while patterns[j].1 == "-" {
                j += 1;
            }
            // The frame names the MATCHED arm, not the body's owner:
            // `switch a {a - b -foo}` errors as ("a" arm ...).
            return eval_switch_arm(
                interp,
                &patterns[pi].0,
                &patterns[j].1,
                args,
                body_start_arg,
                single_list,
                j,
            );
        }
    }

    Ok(Value::empty())
}

/// `switch -integer`'s integer conversion (tclsh TclGetWideIntFromObj
/// error shapes, pinned against 9.1): doubles and non-numbers ->
/// `expected integer but got "X"` with TCL VALUE NUMBER; a bignum
/// beyond the wide range -> `integer value too large to represent` with
/// TCL VALUE INTEGER.
fn switch_int_value(interp: &mut Interp, v: &str) -> Result<i64> {
    use crate::types::bignum::{parse_int, IntRep};
    match parse_int(v) {
        Some(IntRep::I64(i)) => Ok(i),
        Some(IntRep::Big(_)) => {
            set_error_code(interp, ec::TCL_VALUE_INTEGER);
            Err(tcl_err("integer value too large to represent"))
        }
        None => {
            set_error_code(interp, ec::TCL_VALUE_NUMBER);
            Err(tcl_err(crate::value::value_report("integer", v)))
        }
    }
}

/// Evaluate a matched `switch` arm body with TIP #280 CmdFrame provenance
/// and continuation-line offsets (`info-24.6.*`, `info-30.16/17/19/20/23/24`,
/// `info-31.7`, `info-36.1.*`).  A body error gains the
/// `("<pattern>" arm line N)` construct-exit frame, then the switch
/// command's own harness frame appends normally (probed on tclsh
/// 8.6.17, switch-4.1/4.5).
fn eval_switch_arm(
    interp: &mut Interp,
    pattern: &str,
    body: &str,
    args: &[Value],
    body_start_arg: usize,
    single_list: bool,
    arm_idx: usize,
) -> Result<Value> {
    use crate::interp::tip280::CmdFrameKind;
    let ((kind, file, base_line), arm_cl) = if single_list {
        let list_val = &args[body_start_arg];
        let (lk, lf, lb) = interp.resolve_script_provenance(body_start_arg, list_val, args.len());
        if lk == CmdFrameKind::Source {
            let list_str = list_val.as_str();
            let list_cl = list_val.cl_locs();
            if let Some((cs, ce)) =
                rtcl_parser::scan::list_element_byte_span(list_str, 2 * arm_idx + 1)
            {
                let delta =
                    rtcl_ir::bytecode::count_lines_with_cl(list_str, list_cl.as_deref(), 0, cs);
                let sliced = rtcl_ir::bytecode::slice_cl(list_cl.as_deref(), cs as u32, ce as u32);
                let cl = if sliced.is_empty() {
                    None
                } else {
                    Some(std::rc::Rc::from(sliced))
                };
                ((CmdFrameKind::Source, lf, lb + delta), cl)
            } else {
                ((CmdFrameKind::Eval, None, 1), None)
            }
        } else {
            ((CmdFrameKind::Eval, None, 1), None)
        }
    } else {
        let arg_idx = body_start_arg + 2 * arm_idx + 1;
        let prov = interp.resolve_script_provenance(arg_idx, &args[arg_idx], args.len());
        (prov, args[arg_idx].cl_locs())
    };
    let r = interp.eval_site_script_prov(
        super::super::eval_site::EvalSite::SwitchArm,
        body,
        arm_cl,
        kind,
        file,
        base_line,
    );
    if let Err(e) = &r {
        if interp.err_is_error(e) {
            interp.err_exit_frame(&format!("\"{}\" arm", pattern));
        }
    }
    r
}

/// Odd arm count error; when the arms were split from a single list
/// argument and a pattern position starts with '#', tclsh appends the
/// comment heuristic.
fn extra_pattern_error(_split: bool, _patterns: &[String]) -> Error {
    let _ = _split;
    let mut msg = "extra switch pattern with no body".to_string();
    if _split {
        for k in (0.._patterns.len()).step_by(2) {
            if _patterns[k].starts_with('#') {
                msg.push_str(
                    ", this may be due to a comment incorrectly placed outside of a switch body - see the \"switch\" documentation",
                );
                break;
            }
        }
    }
    Error::runtime(msg, crate::error::ErrorCode::InvalidOp)
}

/// Store -matchvar/-indexvar results for a -regexp arm: the match variable
/// gets the list of the full match plus each capture group; the index
/// variable gets one {start end} pair (inclusive character indices) per
/// group.
#[cfg(feature = "regexp")]
fn set_regexp_match_vars(
    interp: &mut Interp,
    matchvar: &Option<String>,
    indexvar: &Option<String>,
    engine: &super::regexp_cmds::CachedEngine,
    haystack: &str,
) -> Result<()> {
    if matchvar.is_none() && indexvar.is_none() {
        return Ok(());
    }
    let Some(groups) = engine.first_match(haystack) else {
        return Ok(());
    };
    // tclsh writes the indices list first, then the matches list — a
    // failing second write leaves the first one in place (switch-13.6).
    if let Some(name) = indexvar {
        interp.set_var(
            name,
            Value::from_list(&super::regexp_cmds::group_values(haystack, &groups, true)),
        )?;
    }
    if let Some(name) = matchvar {
        interp.set_var(
            name,
            Value::from_list(&super::regexp_cmds::group_values(haystack, &groups, false)),
        )?;
    }
    Ok(())
}

/// `case string ?in? ?pattern body ...? ?default body?` — tclsh 8.6's
/// obsolete-but-present `case` (tclCmdAH.c Tcl_CaseObjCmd port): each
/// pattern is either a single glob pattern or a Tcl list of them;
/// `default` (exact word) matches anything; a single lumped pair-list
/// argument is split; no match returns an empty result (not an error).
pub fn cmd_case(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 3 {
        return Err(Error::wrong_args_with_usage(
            "case",
            1,
            args.len(),
            "string ?in? ?pattern body ...? ?default body?",
        ));
    }
    let string = args[1].as_str().to_string();
    let start = if args[2].as_str() == "in" { 3 } else { 2 };
    let pairs: Vec<Value> = if args.len() - start == 1 {
        // All pattern/command pairs lumped into a single list argument.
        args[start]
            .as_list_strict()
            .map_err(|e| Error::runtime(e.message, crate::error::ErrorCode::Generic))?
    } else {
        args[start..].to_vec()
    };
    let mut body: Option<usize> = None;
    let mut i = 0;
    while i < pairs.len() {
        if i == pairs.len() - 1 {
            interp.result = Value::empty();
            return Err(Error::runtime(
                "extra case pattern with no body",
                crate::error::ErrorCode::Generic,
            ));
        }
        let pat = pairs[i].as_str().to_string();
        // Single pattern word without whitespace or backslash sequences.
        let single = !pat.chars().any(|c| c.is_whitespace() || c == '\\');
        let mut matched = false;
        if single {
            if pat == "default" {
                body = Some(i + 1);
            }
            if crate::interp::glob_match(&pat, &string) {
                body = Some(i + 1);
                matched = true;
            }
        } else {
            let alts = pairs[i]
                .as_list_strict()
                .map_err(|e| Error::runtime(e.message, crate::error::ErrorCode::Generic))?;
            for alt in alts {
                if crate::interp::glob_match(alt.as_str(), &string) {
                    body = Some(i + 1);
                    matched = true;
                    break;
                }
            }
        }
        if matched {
            break;
        }
        i += 2;
    }
    match body {
        Some(b) => {
            let arm = pairs[b - 1].as_str().to_string();
            let r = interp.eval(pairs[b].as_str());
            if let Err(e) = &r {
                if interp.err_is_error(e) {
                    interp.err_exit_frame(&format!("\"{}\" arm", arm));
                }
            }
            r
        }
        // Nothing matched: return nothing.
        None => Ok(Value::empty()),
    }
}

pub fn cmd_break(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // Tcl 8.6 `break` takes no arguments — any argument is an arity
    // error (`break foo` / `break 2` → wrong # args, for-3.1).
    if args.len() != 1 {
        return Err(crate::interp::usage::wrong_args("break", 1, args.len()));
    }
    Err(Error::brk())
}

pub fn cmd_continue(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // Tcl 8.6 `continue` takes no arguments (for-2.1).
    if args.len() != 1 {
        return Err(crate::interp::usage::wrong_args("continue", 1, args.len()));
    }
    Err(Error::cont())
}

pub fn cmd_return(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // Tcl 8.6 Tcl_ReturnObjCmd: "An even number of words means an explicit
    // result argument is present" — objc counts the `return` word itself,
    // and the leading option words are consumed as key/value pairs.
    // UNKNOWN KEYS ARE IGNORED (tclsh stores them in the return-options
    // dict where nothing reads them back), so `return -badOption foo
    // message` completes with a plain TCL_RETURN carrying "message"
    // (proc-old-7.15).  Only the values of recognised options are
    // validated (TclMergeReturnOptions).
    let objc = args.len();
    let explicit_result = objc.is_multiple_of(2);
    let num_option_words = objc - 1 - usize::from(explicit_result);
    let result = if explicit_result {
        Some(args[objc - 1].clone())
    } else {
        None
    };

    // Options are merged in word order — a later pair overwrites an
    // earlier one, and `-options {dict}` expands in place (recursively).
    let mut opts: Vec<(String, Value)> = Vec::new();
    {
        fn expand(words: &[Value], opts: &mut Vec<(String, Value)>, explicit: bool) -> Result<()> {
            let mut i = 0;
            // Callers pass even-length word lists (numOptionWords, or a
            // validated dictionary), so each iteration consumes a pair.
            while i < words.len() {
                let key = words[i].as_str().to_string();
                if key == "-options" {
                    // The value must be a dictionary (even-length list).
                    let dict = match words[i + 1].as_list_strict() {
                        Ok(d) if d.len() % 2 == 0 => d,
                        _ => {
                            // 文案按显式结果位分叉（tclResult.c：显式结果
                            // = Tcl_SetReturnOptions 列表面 "expected dict
                            // but got"；无显式 = TclMergeReturnOptions 的
                            // "bad -options value: expected dictionary but
                            // got"——cmdMZ-return-1.0 与 h_return_options
                            // 11/12 双钉形）。
                            let msg = if explicit {
                                format!("expected dict but got \"{}\"", words[i + 1].as_str())
                            } else {
                                format!(
                                    "bad -options value: expected dictionary but got \"{}\"",
                                    words[i + 1].as_str()
                                )
                            };
                            return Err(Error::runtime(msg, crate::error::ErrorCode::Generic));
                        }
                    };
                    expand(&dict, opts, explicit)?;
                } else {
                    let val = words[i + 1].clone();
                    if let Some(slot) = opts.iter_mut().find(|(k, _)| *k == key) {
                        slot.1 = val;
                    } else {
                        opts.push((key, val));
                    }
                }
                i += 2;
            }
            Ok(())
        }
        expand(&args[1..1 + num_option_words], &mut opts, explicit_result).inspect_err(|_| {
            // A malformed -options value is a RESULT-family error
            // (tclsh: `return -options {-code} x` → TCL RESULT
            // ILLEGAL_OPTIONS).
            set_error_code(interp, ec::TCL_RESULT_ILLEGAL_OPTIONS);
        })?;
    }

    let get =
        |name: &str| -> Option<&Value> { opts.iter().find(|(k, _)| k == name).map(|(_, v)| v) };

    let mut code: Option<i32> = None;
    if let Some(v) = get("-code") {
        let c = v.as_str();
        code = Some(match c {
            "ok" => 0,
            "error" => 1,
            "return" => 2,
            "break" => 3,
            "continue" => 4,
            // Integers go through Tcl's integer parser (hex `0x2` and
            // 64-bit words accepted) and truncate to the C int the
            // completion code travels in (`3000000000` → -1294967296);
            // anything else is a TCL RESULT ILLEGAL_CODE error.
            _ => match super::list::tcl_get_int(c) {
                // 完成码走 C int（范围 = [INT_MIN, UINT_MAX]——cmdMZ-
                // return-1.2：0x100000000 越上界即 ILLEGAL_CODE；3000000000
                // 在界内截断为负 int）。越界 = 律错误。
                Some(v) if v < i32::MIN as i64 || v > u32::MAX as i64 => {
                    set_error_code(interp, ec::TCL_RESULT_ILLEGAL_CODE);
                    return Err(Error::runtime(
                        format!("bad completion code \"{}\": must be ok, error, return, break, continue, or an integer", c),
                        crate::error::ErrorCode::Generic,
                    ));
                }
                Some(v) => v as i32,
                None => {
                    set_error_code(interp, ec::TCL_RESULT_ILLEGAL_CODE);
                    return Err(Error::runtime(
                        format!("bad completion code \"{}\": must be ok, error, return, break, continue, or an integer", c),
                        crate::error::ErrorCode::Generic,
                    ));
                }
            },
        });
    }

    let mut level: i32 = 1; // default level
    let mut level_given = false;
    if let Some(v) = get("-level") {
        level = v.as_str().parse::<i32>().map_err(|_| {
            set_error_code(interp, ec::TCL_RESULT_ILLEGAL_LEVEL);
            Error::runtime(
                format!(
                    "bad -level value: expected non-negative integer but got \"{}\"",
                    v.as_str()
                ),
                crate::error::ErrorCode::Generic,
            )
        })?;
        if level < 0 {
            set_error_code(interp, ec::TCL_RESULT_ILLEGAL_LEVEL);
            return Err(Error::runtime(
                format!(
                    "bad -level value: expected non-negative integer but got \"{}\"",
                    v.as_str()
                ),
                crate::error::ErrorCode::Generic,
            ));
        }
        level_given = true;
    }

    // TclMergeReturnOptions（tclResult.c 实测钉形）：`-code return` 一律
    // 换形为 `-code ok -level+1` —— [return -code return -level X] 即
    // [return -code ok -level X+1]。这就是 `catch {return -code return
    // hi}` 报 2 而 options 是 `-code 0 -level 2` 的机制：完成码 TCL_RETURN
    // 的 returnLevel/returnCode 已经是 (2, 0)，catch 的 options 渲染读
    // 的是这两个内部量，不是原始 -code 词。
    if code == Some(2) {
        level += 1;
        code = Some(0);
    }

    let mut error_info: Option<String> = None;
    if let Some(v) = get("-errorinfo") {
        error_info = Some(v.as_str().to_string());
    }

    let mut error_code: Option<String> = None;
    if let Some(v) = get("-errorcode") {
        // tclsh validates the value as a list before installing it
        // as errorCode (result-6.3).
        if v.as_list_strict().is_err() {
            set_error_code(interp, ec::TCL_RESULT_ILLEGAL_ERRORCODE);
            return Err(Error::runtime(
                format!(
                    "bad -errorcode value: expected a list but got \"{}\"",
                    v.as_str()
                ),
                crate::error::ErrorCode::Generic,
            ));
        }
        error_code = Some(v.as_str().to_string());
    }

    // -errorstack（cmdMZ-return-2.18）：列表校验（非列表 / 奇数长各自
    // 文案 + errorCode）→ iPtr->errorStack 整体替换（INNER 面不装——
    // info errorstack = 给定列表原样）。
    let mut errorstack_given = false;
    if let Some(v) = get("-errorstack") {
        let entries = match v.as_list_strict() {
            Ok(l) => l,
            Err(_) => {
                set_error_code(interp, ec::TCL_RESULT_NONLIST_ERRORSTACK);
                return Err(Error::runtime(
                    format!(
                        "bad -errorstack value: expected a list but got \"{}\"",
                        v.as_str()
                    ),
                    crate::error::ErrorCode::Generic,
                ));
            }
        };
        if entries.len() % 2 != 0 {
            set_error_code(interp, ec::TCL_RESULT_ODDSIZEDLIST_ERRORSTACK);
            return Err(Error::runtime(
                format!(
                    "forbidden odd-sized list for -errorstack: \"{}\"",
                    v.as_str()
                ),
                crate::error::ErrorCode::Generic,
            ));
        }
        interp
            .error_state
            .set_errorstack_raw(entries.iter().map(|e| e.as_str().to_string()).collect());
        errorstack_given = true;
    }

    // returnOpts（TclMergeReturnOptions 的剩余字典）：-code/-level 摘除
    // 后的词序面（未知键照收——cmdMZ-return-2.1/2.20/2.21 钉形：catch
    // 的 options 变量逐字可见）。catch 渲染时前置消费。
    interp.error_state.set_return_extra(
        opts.iter()
            .filter(|(k, _)| k != "-code" && k != "-level")
            .cloned()
            .collect(),
    );

    // `return -level 0 ?value?` with completion code ok is an ordinary
    // command completion (tclsh: TclProcessReturn at level 0 / code TCL_OK
    // just stores the value as the *command's* result — the current script
    // keeps running; probed: trailing commands still execute, `catch` sees
    // code 0).  -errorinfo/-errorcode are inert at code ok.  Error /
    // break / continue codes with `-level 0` still fire below.
    if level == 0 && code.unwrap_or(0) == 0 {
        return Ok(result.unwrap_or_default());
    }

    match code {
        Some(c) => {
            // D-5③：-level N 与 -code C 组合 → 复合编码，proc 边界按
            // ret_level 降级物化（tclsh：-level 2 -code error 在两层
            // 之上物化）。
            if level >= 1 {
                return Err(Error::ret_level_code(
                    level, c, result, error_info, error_code,
                ));
            }
            // `-level 0` fires the completion right here (tclsh:
            // TclProcessReturn at level 0 materializes the code
            // immediately — probed: `catch {return -level 0 -code
            // error x}` reports 1, a `-code break` in a loop body ends
            // the loop; the SAME codes without -level 0 stay deferred
            // Return completions that only convert at proc boundaries).
            // `-code return` and integer user codes pass through
            // unchanged (catch reports 2 / the code).
            if level == 0 {
                // `return -level 0 -code error -errorinfo <非空>`：错误Info
                // 已给定，物化点（return 命令站点）**不产生日志事件**；
                // 首个调用方站点设 INNER 并清栈（tclsh 实测 A 形：
                // INNER invokeStk1 caller + EI + (procedure) + invoked...）。
                if c == 1
                    && error_info
                        .as_deref()
                        .map(|s| !s.is_empty())
                        .unwrap_or(false)
                {
                    interp.error_state.set_err_info(error_info.clone());
                    interp.error_state.set_err_fresh(false);
                    interp.error_state.clear_pending_top();
                    interp.error_state.set_err_pending_unit_frame(false);
                    interp.error_state.clear_pending_chain();
                    interp.error_state.set_err_skip_log(true);
                    interp.error_state.set_err_force_inner(true);
                } else if c == 1 && !errorstack_given {
                    // tclsh 的 returnImm INNER 形：<msg> <显式 options 列表>
                    // （给定序、去掉 -code/-level；-options 已展开；未知键照收；
                    // 空 options → {}）。-errorstack 给定时 errorStack 整体
                    // 替换——INNER 不装（2.18：info errorstack = 给定列表）。
                    let msg = result
                        .as_ref()
                        .map(|v| v.as_str().to_string())
                        .unwrap_or_default();
                    let mut flat: Vec<Value> = Vec::new();
                    for (k, v) in &opts {
                        if k == "-code" || k == "-level" {
                            continue;
                        }
                        flat.push(Value::from_str(k));
                        flat.push(v.clone());
                    }
                    let opt_str = Value::from_list(&flat).as_str().to_string();
                    interp.error_state.stack.set_pending_inner(Some(
                        Value::from_list(&[
                            Value::from_str("returnImm"),
                            Value::from_str(&msg),
                            Value::from_str(&opt_str),
                        ])
                        .as_str()
                        .to_string(),
                    ));
                }
                return Err(match c {
                    1 => Error::ControlFlow {
                        kind: crate::error::ControlFlow::Error,
                        value: result,
                        level: 1,
                        ret_code: 0,
                        error_info: error_info.map(Into::into),
                        error_code: error_code.map(Into::into),
                    },
                    // -level 0 的 break/continue：完成码直接物化，值随完成
                    // 走（tclsh 实测 `catch {return -level 0 -code break zz}`
                    // → 3 / c=zz / -level 0）。
                    3 => Error::ControlFlow {
                        kind: crate::error::ControlFlow::Break,
                        value: result,
                        level: 1,
                        ret_code: 0,
                        error_info: None,
                        error_code: None,
                    },
                    4 => Error::ControlFlow {
                        kind: crate::error::ControlFlow::Continue,
                        value: result,
                        level: 1,
                        ret_code: 0,
                        error_info: None,
                        error_code: None,
                    },
                    // 其余码（2 / ≥5 / 负数用户码）：TclProcessReturn(level=0)
                    // 原样返回已物化完成码（level = 0, ret_code = c）。
                    _ => Error::return_materialized(c, result, error_info, error_code),
                });
            }
            Err(Error::return_with_options(
                c, result, error_info, error_code,
            ))
        }
        None => {
            if error_info.is_some() || error_code.is_some() {
                Err(Error::ret_level_code(
                    level, 0, result, error_info, error_code,
                ))
            } else if level_given {
                Err(Error::ret_level(level, result))
            } else {
                Err(Error::ret(result))
            }
        }
    }
}

pub fn cmd_exit(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() > 2 {
        return Err(Error::wrong_args_with_usage(
            "exit",
            1,
            args.len(),
            crate::interp::registry::usage("exit"),
        ));
    }
    let code = if args.len() > 1 {
        args[1].as_int().ok_or_else(|| {
            Error::runtime(
                crate::value::expected_report("integer", &args[1]),
                crate::error::ErrorCode::Generic,
            )
        })? as i32
    } else {
        0
    };
    Err(Error::exit(Some(code)))
}

/// Whether tclsh's compiler would inline this `catch body ?result?
/// ?opts?` (TclCompileCatchCmd) — an inline form carries no
/// `numLevels`.  At global level only the varless form compiles; inside
/// a proc unit any form whose result/opts words are simple local scalar
/// names does (the unit has a local variable table).
pub(crate) fn catch_inlines(args: &[Value], in_proc_frame: bool) -> bool {
    if args.len() < 2 || args.len() > 4 {
        return false;
    }
    if !in_proc_frame {
        return args.len() == 2;
    }
    args.iter().skip(2).all(|v| {
        let n = v.as_str();
        !n.contains('(') && !n.contains("::")
    })
}

/// Whether tclsh's compiler would compile this `try` shape inline
/// (TclCompileTryCmd) — a compiled try carries no runtime command level.
/// Mirrors the structural gate: body + `(on code vars body | trap pat vars
/// body)* [finally body]`, all clause words simple at compile time, last
/// non-finally body not "-".  The caller also requires the command word to
/// be a literal `try` (computed `$z` names never compile as try).
pub(crate) fn try_inlines(args: &[Value]) -> bool {
    let n = args.len();
    if n < 2 {
        return false;
    }
    let tail = n - 2;
    let nhandlers = tail / 4;
    let rem = tail - nhandlers * 4;
    if rem != 0 && rem != 2 {
        return false;
    }
    let mut i = 2usize;
    let mut last_body = true;
    for _ in 0..nhandlers {
        let kw = args.get(i).map(|v| v.as_str()).unwrap_or("");
        match kw {
            "trap" => {
                let Some(pat) = args.get(i + 1) else {
                    return false;
                };
                if pat.as_str().trim().is_empty() {
                    return false;
                }
            }
            "on" => {
                let Some(code) = args.get(i + 1) else {
                    return false;
                };
                if validate_completion_code(code.as_str()).is_err() {
                    return false;
                }
            }
            _ => return false,
        }
        let Some(vars) = args.get(i + 2) else {
            return false;
        };
        let vs = vars.as_str();
        if vs.contains("::") || vs.contains('(') || vs.split_whitespace().count() > 2 {
            return false;
        }
        let Some(body) = args.get(i + 3) else {
            return false;
        };
        last_body = body.as_str() != "-";
        i += 4;
    }
    if nhandlers > 0 && !last_body {
        return false;
    }
    if rem == 2 {
        let kw = args.get(i).map(|v| v.as_str()).unwrap_or("");
        if kw != "finally" {
            return false;
        }
        if args.get(i + 1).is_none() {
            return false;
        }
    }
    true
}

pub fn cmd_catch(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 || args.len() > 4 {
        // usage 前缀 = 调用名（args[0]）——顶层 "catch" 同值；::tcl::
        // clock::catch 拆分/委托面报自己的调用拼写（oracle 同形）。
        return Err(Error::wrong_args_with_usage(
            args[0].as_str(),
            2,
            args.len(),
            "script ?resultVarName? ?optionVarName?",
        ));
    }

    let script = args[1].as_str();
    let result_var = if args.len() > 2 {
        Some(args[2].as_str())
    } else {
        None
    };
    let opts_var = if args.len() > 3 {
        Some(args[3].as_str())
    } else {
        None
    };
    // C1（2026-11-16）：catch 命令**自身**的行（dispatch 入口处的
    // cur_cmd_line——体求值会把 cur 覆写成体内末次分派的行）。
    // tclsh 的 errorLine 在外围命令日志事件处即时更新，catch 的
    // -errorline = 体单元内最外层失败命令的行，以 catch 行为基。
    let catch_line = interp.cur_cmd_line.max(1) + interp.line_offset;
    // 边界行是单次错误的暂存值——catch 入口清掉上一次错误可能遗留的
    // 记录（体求值中的失败命令 dispatch 会重新写入）。

    // tclsh compiles a braced catch body INLINE into the enclosing unit
    // when that unit is a proc context (compiledLocals): the body then
    // runs with compiled/lexical semantics — construct bodies frameless,
    // loop-variable writes plain.  Everywhere else (top level, eval'd
    // strings, uplevel) the body is its own dispatched unit with the
    // decorated shapes.  Mirror the split: `lexical_body` is the
    // tree-walk's compiled-context flag, `in_locals_unit` the compiled
    // executor's — either way a braces-only verbatim body runs lexically.
    let same_unit =
        (interp.lexical_body || interp.in_locals_unit) && interp.body_would_compile(1, script);
    let body_cl = args[1].cl_locs();
    let mut same_unit_rebased = false;
    let caught = if same_unit {
        let saved_offset = interp.line_offset;
        if let Some(extra) = interp.body_is_verbatim_script(1, script) {
            interp.line_offset = interp.cur_cmd_line_abs.max(1) - 1 + extra;
            same_unit_rebased = true;
        }
        let r = interp.eval_lexical_unit_cl(script, body_cl);
        interp.line_offset = saved_offset;
        r
    } else {
        interp.eval_site_word(
            super::super::eval_site::EvalSite::CatchBody,
            1,
            &args[1],
            args.len(),
        )
    };
    match caught {
        Ok(v) => {
            if let Some(var) = result_var {
                interp.set_var(var, v)?;
            }
            if let Some(ov) = opts_var {
                let extra = interp.error_state.take_return_extra();
                interp.set_var(
                    ov,
                    crate::interp::ReturnOptions::plain(0, 0)
                        .with_extra(extra)
                        .render(),
                )?;
            }
            Ok(Value::from_int(0))
        }
        Err(e) => {
            // exit 不可捕获（error-deep 探针：tclsh `catch {exit 3}` 直
            // 接终止进程 rc=3——信号穿透 catch 继续上抛）。
            if e.is_exit() {
                return Err(e);
            }
            // 协程挂起同样穿透 catch（tclsh：catch {yield} 内部仍挂起
            // ——挂起不是错误）。
            if e.is_suspend() {
                return Err(e);
            }
            // D-3：**动态**体（词源非字面量）的体错误在 proc/ns 帧内
            // 多记一次 invoker 帧（tclsh TIP #280：错误日志事件用发起
            // 命令的源码文本），随日志事件追加 CALL；顶层（根帧）不记。
            // 字面量体被编译进同一单元，无此帧。
            if interp.err_is_error(&e)
                && !interp.word_is_compile_time_literal(1)
                && (!interp.frames.is_empty() || !interp.ns.ns_stack.is_empty())
            {
                let text = interp.cur_cmd_text.slice(&interp.cur_source).to_string();
                let line = interp.cur_cmd_line.max(1);
                interp.err_harness_frame(&e.message_text(), &text, line);
            }
            // 消费错误：-errorinfo 物化的一次性旗标不得泄漏到下个错误。
            // err_from_subst 同批：unwind_subs 的 Sub 臂在错误穿过词括号
            // 边界时置位，供更外层 dispatch/eval 边界消费——错误终止于
            // catch 时已无外层消费方，残留会把**下一条**错误的首帧日志
            // 误判为替换起点而吞帧（q5 钉形：catch {set m [expr …]} 后
            // 跟同形未捕获错误，内层帧整体消失）。
            if interp.err_is_error(&e) {
                interp.error_state.set_err_force_inner(false);
                interp.error_state.set_err_while_exec(false);
                interp.error_state.set_err_skip_log(false);
                interp.error_state.set_err_from_subst(false);
            }
            // A `tailcall` completion caught here: the deferred command
            // stays armed on the frame marker and fires at frame exit;
            // the completion itself reports as a `return` (code 2) with
            // an empty value (tailcall-12.3b1).
            let is_tc = e.is_tail_call();
            if let Some(var) = result_var {
                // Tcl: the result variable receives the result payload itself,
                // not a rendering of the error (e.g. `return hi` → "hi",
                // `break` → "").
                let payload = if is_tc {
                    Value::empty()
                } else {
                    Value::from_str(&e.message_text())
                };
                interp.set_var(var, payload)?;
            }
            let code = if is_tc {
                2
            } else if e.is_return() {
                // `level == 0`: already materialized user/return completion code
                // (`return -level 0 -code C`, or a proc that materialized `-5`/`100`);
                // `level >= 1`: still a pending `TCL_RETURN` (code 2).
                match &e {
                    Error::ControlFlow {
                        level: 0, ret_code, ..
                    } => *ret_code as i64,
                    _ => 2,
                }
            } else if e.is_break() {
                3
            } else if e.is_continue() {
                4
            } else {
                1
            };
            // Tcl writes ::errorInfo (the frames accumulated while the
            // error propagated from its raise site to this catch) and
            // ::errorCode as soon as the error is caught.
            let accumulated = if interp.err_is_error(&e) {
                interp.error_state.take_info()
            } else {
                None
            };
            interp.error_state.set_err_fresh(false);
            // The catch consumed the propagation — no deferred
            // enclosing-command frame can reach the top-level report.
            interp.error_state.clear_pending_top();
            interp.error_state.set_err_pending_unit_frame(false);
            interp.error_state.clear_pending_chain();
            // Only an ERROR completion touches ::errorInfo — a caught
            // break/continue/plain-return leaves whatever is in there
            // alone (tclsh: catching `return -code break x` does not
            // clobber a previously accumulated errorInfo).
            let error_info = accumulated.unwrap_or_else(|| e.message_text());
            // 注意：errorInfo 的 set_var 在 errorCode 块之后——tclsh 的
            // 全局创建序 = e(result var) → errorCode → errorInfo（oo2
            // r4 / var-order 轮实测，info vars 重放依赖插入序）。
            // ::errorCode: a raise site that installed it (scan formats,
            // exec CHILDSTATUS, `error`, `return -errorcode`) wins;
            // otherwise the error variant derives it (TCL WRONGARGS,
            // ARITH DIVZERO) and plain errors reset the var to NONE —
            // tclsh resets the code for every new error (rename-3.1) and
            // the var always exists after an error (fresh interp:
            // `info exists errorCode` → 0 until then).
            // D-3 收尾：抬升点装的 errorCode（list.rs::set_error_code
            // 系 117 处——TCL VALUE LIST BRACE / TCL WRONGARGS / TCL
            // LOOKUP CHANNEL ...）**优先于**变体派生——原实现只消费
            // 标志却在 code==1 无条件重派生，把抬升点码打回 NONE
            // （join-2.3 回归根因）。无抬升码才走变体派生。
            let raised_code = if interp.error_state.err_code_raised() {
                // D1 步骤 1：读经 arena。
                let rc = interp
                    .global_get("errorCode")
                    .map(|v| v.as_str().to_string());
                // return -errorcode 载荷不落 ::errorCode（tclsh ec1/ec2
                // 实证）——其经 return_with_options 的 error_code 槽
                // 随错误对象走，不走全局。
                if e.is_return() {
                    None
                } else {
                    rc
                }
            } else {
                None
            };
            interp.error_state.set_err_code_raised(false);
            if code == 1 {
                // Derived codes (fallback): tclsh stamps a code on every
                // error — wrong-args (TCL WRONGARGS), arithmetic
                // (ARITH ...), var lookups (TCL LOOKUP/READ VARNAME),
                // unknown commands (TCL LOOKUP COMMAND); plain errors
                // reset the var to NONE.
                let tec = raised_code.clone().unwrap_or_else(|| e.tcl_error_code());
                let _ = interp.set_var("::errorCode", Value::from_str(&tec));
                // 插入序：errorCode 先于 errorInfo（tclsh e→errorCode→
                // errorInfo，见上方注释）。
                let _ = interp.set_var("::errorInfo", Value::from_str(&error_info));
            } else if interp.err_is_error(&e) {
                let _ = interp.set_var("::errorInfo", Value::from_str(&error_info));
            }
            // -data 位随**本错误**消费一次即清：无论 catch 是否收
            // options 变量（2 参 catch 也必须消费，否则残留载荷会被
            // 下一错误误装——io-75.13 全文件语境钉形）。
            let (err_data, err_during) = interp.error_state.take_payload();
            if let Some(ov) = opts_var {
                // tclsh's -errorline for a caught error is the line of the
                // catch command inside the enclosing proc/namespace unit
                // (`catch {error boom}` on proc-body line 2 → 2).  At the
                // root frame the body is its own unit, so the line stays
                // the body's failing-command line.
                // Inline body: -errorline is the body-relative failing
                // line rebased by the catch command's line in the enclosing
                // unit.  The frame lines themselves stay body-relative, so
                // only the options value is rebased.
                // C1（2026-11-16 评估）：tclsh 的 errorLine 在外围命令
                // 日志事件处即时更新，-errorline = 体单元内最外层失败
                // 命令的行（U1-U4/c1c-c1h/rdm 去 scrub 矩阵实证——多行
                // proc harness 差 1：rtcl 的 line_ctx 单元化剥掉体首
                // 空行而 tclsh 计头行；err_boundary_line 捕获基建已落
                // interp，修正需动 e28c24a 的行号单元化 = 2026-11-14
                // catch/EI 基线深水区，本轮**保留原口径**，残差如实
                // 记账（return_decode_matrix 以 scrub 抹平该键）。
                let opts_line = if code == 1
                    && same_unit
                    && !same_unit_rebased
                    && (interp.limits.call_depth > 0 || !interp.ns.ns_stack.is_empty())
                {
                    let base = (interp.cur_cmd_line + interp.line_offset).max(1) - 1;
                    interp.error_state.err_line() + base
                } else {
                    interp.error_state.err_line()
                };
                let _ = catch_line;
                // returnOpts 前置消费（cmdMZ-return-2.1/2.20/2.21——
                // `return` 的剩余选项在 options 变量逐字可见；Ok 臂同面
                // ——-level 0 -options 合并完成码 0 时亦然）。
                let return_extra = interp.error_state.take_return_extra();
                let opts = if code == 1 {
                    // Tcl error completions carry -errorcode and -errorinfo.
                    let tec_override = if code == 1 { raised_code.clone() } else { None };
                    match tec_override {
                        Some(tec) => {
                            let payload = matches!(e, Error::InvalidCommand { .. })
                                || matches!(
                                    e,
                                    Error::ControlFlow {
                                        error_code: Some(_),
                                        ..
                                    }
                                );
                            let parse_arith = tec.starts_with("ARITH");
                            crate::interp::ReturnOptions::error(
                                1,
                                0,
                                tec,
                                error_info.clone(),
                                interp.error_stack_render(),
                                opts_line,
                                payload,
                                parse_arith,
                            )
                            .with_extra(return_extra)
                            .render()
                        }
                        None => crate::interp::ReturnOptions::from_error(
                            &e,
                            1,
                            0,
                            error_info.clone(),
                            interp.error_stack_render(),
                            opts_line,
                        )
                        .with_extra(return_extra)
                        .render(),
                    }
                } else if e.is_return() {
                    let (lvl, cd) = match &e {
                        Error::ControlFlow {
                            level, ret_code, ..
                        } => (*level as i64, *ret_code as i64),
                        _ => (1, 0),
                    };
                    let ec = match &e {
                        Error::ControlFlow {
                            error_code: Some(c),
                            ..
                        } => Some(c.to_string()),
                        _ => None,
                    };
                    crate::interp::ReturnOptions::completion(cd, lvl, ec)
                        .with_extra(return_extra)
                        .render()
                } else {
                    // break/continue：-level 0（tclsh `catch {break}` →
                    // -code 3 -level 0——原 return/非 return 的 0/1 倒置）。
                    crate::interp::ReturnOptions::plain(code, 0)
                        .with_extra(return_extra)
                        .render()
                };
                // -data 位（tclIOCmd.c Tcl_ReadObjCmd：阻塞通道读失败 →
                // returnOpts 附 -data = 本次调用已读出的部分；抬升点装
                // 入，此处消费即清——非阻塞通道抬升点不装）。
                let opts = if let Some(d) = err_data {
                    Value::from_str(&format!(
                        "{} -data {}",
                        opts.as_str(),
                        crate::value::tcl_quote(&d)
                    ))
                } else {
                    opts
                };
                let opts = if let Some(d) = err_during {
                    Value::from_str(&format!(
                        "{} -during {}",
                        opts.as_str(),
                        crate::value::tcl_quote(&d)
                    ))
                } else {
                    opts
                };
                interp.set_var(ov, opts)?;
            }
            Ok(Value::from_int(code))
        }
    }
}

pub fn cmd_error(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 || args.len() > 4 {
        return Err(Error::wrong_args_with_usage(
            "error",
            2,
            args.len(),
            "message ?errorInfo? ?errorCode?",
        ));
    }
    let msg = args[1].as_str().to_string();
    let error_info = args.get(2).map(|v| v.as_str().to_string());
    let error_code = args.get(3).map(|v| v.as_str().to_string());
    // Tcl writes the globals at raise time: errorCode is NONE unless the
    // caller supplies one, errorInfo only when supplied.
    let code = error_code.clone().unwrap_or_else(|| "NONE".to_string());
    let _ = interp.set_var("::errorCode", Value::from_str(&code));
    interp.error_state.set_err_code_raised(true);
    // D-3 -errorstack：error 命令的 INNER 条目 = returnImm <msg>
    // <options 列表>（C5 2026-11-16 修正：tclsh 的 INST_RETURN_IMM 臂
    // 携带**显式 options 列表**——`error boom "" {A B}` →
    // `returnImm boom {-errorinfo {} -errorcode {A B}}`、
    // `error boom ""` → `returnImm boom {-errorinfo {}}`、2 参形
    // `returnImm boom {}`；元素按给定序 -errorinfo 先于 -errorcode）。
    // **非空 info 形不装 INNER**——tclsh 该形经 AppendObjToErrorInfo
    // 抑制自身帧，errorstack 全项陈旧泄漏同形（FORM 矩阵实测）。
    {
        let nonempty_info = error_info.as_deref().map_or(false, |i| !i.is_empty());
        // 执行 trace 回调内的 error：tclsh 直接/dynamic 求值形，INNER =
        // 命令词（`error bar`），不取编译内联的 returnImm 形
        // （error-4.8 钉形）。exec_step_running 是回调求值窗标记。
        if !nonempty_info && !interp.trace.trace_guards.in_callback() {
            let mut opts: Vec<Value> = Vec::new();
            if let Some(info) = &error_info {
                opts.push(Value::from_str("-errorinfo"));
                opts.push(Value::from_str(info));
            }
            if let Some(code) = &error_code {
                opts.push(Value::from_str("-errorcode"));
                opts.push(Value::from_str(code));
            }
            interp.error_state.stack.set_pending_inner(Some(
                Value::from_list(&[
                    Value::from_str("returnImm"),
                    Value::from_str(&msg),
                    Value::from_list(&opts),
                ])
                .as_str()
                .to_string(),
            ));
        }
    }
    // A non-empty info argument REPLACES the accumulated errorInfo and
    // suppresses the next harness frame (25.7: the `while executing
    // "error ..."` frame is absent).  Without info the error behaves like
    // any failing command (N5).
    if let Some(info) = &error_info {
        if !info.is_empty() {
            interp.error_state.set_err_info(Some(info.clone()));
            interp.error_state.set_err_fresh(true);
            interp.error_state.clear_pending_top();
            interp.error_state.set_err_pending_unit_frame(false);
            interp.error_state.clear_pending_chain();
            // INNER/CALL 全部保持陈旧（tclsh 同形：非空 info 的
            // errorstack 原样保留上一错误的条目）。
        }
    }
    if error_info.is_none() && error_code.is_none() {
        return Err(Error::Msg(msg));
    }
    Err(Error::ControlFlow {
        kind: crate::error::ControlFlow::Error,
        value: Some(Value::from_str(&msg)),
        level: 1,
        ret_code: 0,
        error_info: error_info.map(Into::into),
        // error 命令的 -errorcode 经 Tcl_SetErrorCode 落全局（上方
        // set_var），**不带在错误对象上**——ControlFlow 的 error_code
        // 载荷专属 return 式抬升（returnOpts 键位 → catch options 的
        // ec-first 键序判据，见 return_opts 的 layout 策略）。
        error_code: None,
    })
}

/// try body ?on code varList script? ... ?finally script?
/// try on 子句的 completion code 词校验（tclsh 9.1 TclCompileTryCmd
/// 钉形）：合法 = ok/error/return/break/continue 或整数字符串；其余
/// （含 rtcl 旧发明通配 `*`、braced 列表词）报
/// `bad completion code "<spec>": must be ok, error, return, break,
/// continue, or an integer`。整个词是单个 spec——braced 列表不拆。
/// try `on`/`trap` 的 completion code 词：五关键字或 Tcl 整数
/// （含 0x/0b/0o 与符号；`on 0x123456` 收——error-10.11 钉形）。
fn parse_completion_code(spec: &str) -> Option<i32> {
    match spec {
        "ok" => Some(0),
        "error" => Some(1),
        "return" => Some(2),
        "break" => Some(3),
        "continue" => Some(4),
        s => match crate::types::bignum::parse_int(s) {
            Some(crate::types::bignum::IntRep::I64(v))
                if v >= i32::MIN as i64 && v <= i32::MAX as i64 =>
            {
                Some(v as i32)
            }
            _ => None,
        },
    }
}

fn validate_completion_code(spec: &str) -> Result<()> {
    if parse_completion_code(spec).is_some() {
        Ok(())
    } else {
        Err(Error::runtime(
            format!(
                "bad completion code \"{}\": must be ok, error, return, break, continue, or an integer",
                spec
            ),
            crate::error::ErrorCode::Generic,
        ))
    }
}

/// 处理器 opts 变量的 returnOpts 面：传播 return 的体完成带
/// returnOpts 前置（Tcl_GetReturnOptions 对 TCL_RETURN 同样 Duplicate
/// returnOpts——error-15.10 .x.2.2 的 o1/o2 一致性）。消费即清；无
/// 处理器匹配时 stash 留给外层 catch（对称渲染）。
fn handler_opts_value(
    interp: &mut Interp,
    body_opts_full: &str,
    body_result: &Result<Value>,
    exit_code: i32,
) -> Value {
    if let Err(Error::ControlFlow {
        kind: crate::error::ControlFlow::Return,
        level,
        ret_code,
        error_code,
        ..
    }) = body_result
    {
        return crate::interp::ReturnOptions::completion(
            *ret_code as i64,
            *level as i64,
            error_code.as_ref().map(|c| c.to_string()),
        )
        .with_extra(interp.error_state.take_return_extra())
        .render();
    }
    if let Ok(_) = body_result {
        // ok 完成（含体内 return -level 0 的普通完成形）：returnOpts
        // 前置（Tcl_GetReturnOptions 面）。无处理器绑定 y 时 stash 不
        // 消费——外层 catch 同面渲染（error-15.8/15.9 的无处理器形）。
        return crate::interp::ReturnOptions::plain(0, 0)
            .with_extra(interp.error_state.take_return_extra())
            .render();
    }
    // break/continue/exit 的体完成：-code N -level 0 + returnOpts
    // （catch 的 break/continue 臂同面——15.10.0.3.2/0.4.2 一致性）。
    // error 完成（exit_code 1）保持 body_opts_full（raise 面键序，不
    // 消费 stash——catch 的 error 臂对称）。
    if exit_code != 1 {
        return crate::interp::ReturnOptions::plain(exit_code as i64, 0)
            .with_extra(interp.error_state.take_return_extra())
            .render();
    }
    Value::from_str(body_opts_full)
}

pub fn cmd_try(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(Error::wrong_args_with_usage(
            "try",
            2,
            args.len(),
            "body ?handler ...? ?finally script?",
        ));
    }

    // tclsh 在体执行前校验全部 on 子句的 completion code 词（编译期
    // TclCompileTryCmd 前置钉形：`try {puts RAN; error x} on err {} {}`
    // 不打 RAN，直接报 bad completion code）。步进形状与下方 handler
    // 循环同构（on=4/trap=4/finally=2，未知词 = bad handler type）。
    let mut pre = 2;
    let mut last_non_finally_body: Option<&str> = None;
    let mut has_finally = false;
    while pre < args.len() {
        match args[pre].as_str() {
            "on" => {
                if pre + 3 >= args.len() {
                    return Err(Error::wrong_args_msg(
                        "wrong # args to on clause: must be \"... on code variableList script\"",
                    ));
                }
                validate_completion_code(args[pre + 1].as_str())?;
                last_non_finally_body = Some(args[pre + 3].as_str());
                pre += 4;
            }
            "trap" => {
                if pre + 3 >= args.len() {
                    return Err(Error::wrong_args_msg(
                        "wrong # args to trap clause: must be \"... trap pattern variableList script\"",
                    ));
                }
                last_non_finally_body = Some(args[pre + 3].as_str());
                pre += 4;
            }
            "finally" => {
                if pre + 1 >= args.len() {
                    return Err(Error::wrong_args_msg(
                        "wrong # args to finally clause: must be \"... finally script\"",
                    ));
                }
                has_finally = true;
                pre += 2;
            }
            kw => {
                return Err(Error::runtime(
                    format!("bad handler type \"{}\": must be finally, on, or trap", kw),
                    crate::error::ErrorCode::Generic,
                ));
            }
        }
    }

    // 末个非 finally 处理器不得是 fallthrough 标记 "-"（tclCmdMZ.c
    // TRY BADFALLTHROUGH；error-13.9/13.10，体执行前拒绝）。
    if last_non_finally_body == Some("-") {
        crate::interp::commands::list::set_error_code(interp, ec::TCL_OPERATION_TRY_BADFALLTHROUGH);
        return Err(Error::runtime(
            "last non-finally clause must not have a body of \"-\"".to_string(),
            crate::error::ErrorCode::Generic,
        ));
    }

    // Execute the body
    let body = args[1].as_str();
    let body_result = interp.eval_site_word(
        crate::interp::eval_site::EvalSite::TryBody,
        1,
        &args[1],
        args.len(),
    );
    // tclsh 的 try 有两条路径：
    // * **编译态**（compiledLocals 上下文——proc 体里；TclCompileTryCmd
    //   用 AnonymousLocal，顶层/eval 里退化为 C 实现）：体/处理器/收尾
    //   脚本编进同一单元，错误**不加** ("try" body) 帧，try 自身也不
    //   在其命令站点记帧；
    // * **派发态**（顶层、eval 字符串）：C 实现追加 ("try" body line N)
    //   出口帧，错误回到 try 站点时记 invoker 帧。
    // 两种路径都会把体错误的 errorInfo 落 ::errorInfo（handler 读它）。
    let compiled_ctx = interp.lexical_body || interp.in_locals_unit;
    // 体词是字面量还是动态：编译态里**动态体**是单独求值的脚本，错误
    // 回到 try 站点时记 invoker 帧；字面体编进同一单元，不记。
    let body_verbatim = interp.body_is_verbatim_script(1, body).is_some();
    let suppress_site = compiled_ctx && body_verbatim;
    // 体错误的 errorCode 抬升态快照（F2）：命令分派在每条命令前复位
    // err_code_raised（fresh error state），finally/handler 里任何命令
    // 执行都会冲掉体错误的码；无处理器重抛时必须恢复体错误自己的
    // 码（`try {read} finally {unset …}` + 外层 catch → POSIX EILSEQ，
    // 原形派生成 NONE——io-bug-73bb42fb/75.x 的 errorcode 面）。
    let mut body_raised = false;
    let mut body_code: Option<String> = None;
    if let Err(e) = &body_result {
        if interp.err_is_error(e) {
            body_raised = interp.error_state.err_code_raised();
            if body_raised {
                body_code = interp
                    .global_get("errorCode")
                    .map(|v| v.as_str().to_string());
            }
            if !compiled_ctx {
                interp.err_exit_frame("\"try\" body");
            }
            // 快照（不 take）：无匹配 handler 时错误要带帧继续传播；
            // 处理器执行前再清累加器（处理器的错误另起新帧序）。
            let info = interp
                .error_state
                .info_clone()
                .unwrap_or_else(|| e.message_text());
            let _ = interp.set_var("::errorInfo", Value::from_str(&info));
            // 编译态 + 字面体：try 站点不记帧（同一单元已记过）。
            interp.error_state.set_err_fresh(suppress_site);
        } else {
            interp.error_state.set_err_fresh(false);
        }
    }

    // Determine the exit code and result value
    let (exit_code, result_value) = match &body_result {
        Ok(v) => (0i32, v.as_str().to_string()),
        Err(e) => (e.return_code(), e.message_text()),
    };

    // 体完成的 return options（tclsh TryPostBody 的 options）：handler
    // 的整参变量拿它；处理器/finally 失败时它成为新错误的 `-during`。
    // -data 与嵌套 try 的 -during 一并附上（不在此处消费）。
    let body_opts_full: String = {
        let base = match &body_result {
            Err(e) if exit_code == 1 => {
                let accumulated = interp
                    .get_var("::errorInfo")
                    .map(|v| v.as_str().to_string())
                    .unwrap_or_default();
                crate::interp::ReturnOptions::from_error(
                    e,
                    exit_code as i64,
                    0,
                    accumulated.clone(),
                    interp.error_stack_render(),
                    interp.error_state.err_line(),
                )
                .render()
            }
            // Return 完成：options 的 -level 是**待决层数**，-code 是
            // ret_code（catch 同形；error-15.10：此前用 level 0 导致
            // 处理器 `return -options` 的层数被吞）。
            Err(e) if e.is_return() => match e {
                Error::ControlFlow {
                    level,
                    ret_code,
                    error_code,
                    ..
                } => crate::interp::ReturnOptions::completion(
                    *ret_code as i64,
                    *level as i64,
                    error_code.as_ref().map(|c| c.to_string()),
                )
                .render(),
                _ => crate::interp::ReturnOptions::plain(exit_code as i64, 0).render(),
            },
            _ => crate::interp::ReturnOptions::plain(exit_code as i64, 0).render(),
        };
        let mut o = base.as_str().to_string();
        if exit_code == 1 {
            if let Some(d) = interp.error_state.data() {
                o.push_str(&format!(" -data {}", crate::value::tcl_quote(d)));
            }
        }
        if let Some(d) = interp.error_state.during() {
            o.push_str(&format!(" -during {}", crate::value::tcl_quote(d)));
        }
        o
    };
    // 处理器错误且 finally 在席时，处理器错误的 options（含
    // `-during <body_opts>`）将作为 finally 错误的 -during。
    let mut handler_opts_full: Option<String> = None;

    // Parse on/finally handlers
    let mut i = 2;
    let mut handler_result: Option<Result<Value>> = None;
    // tclsh TryPostBody 的 `found`：首个 code 匹配后，后续 "-" 处理器
    // 顺序落到首个非 "-" 体执行，且**不再按 code 匹配**（error-19.x）。
    let mut handler_found = false;
    // finally 子句位置**预扫描**：处理器变量绑定失败会在中途 break，
    // 仍必须执行 finally（error-19.11）。
    let mut finally_idx: Option<usize> = None;
    {
        let mut p = 2;
        while p < args.len() {
            match args[p].as_str() {
                "on" | "trap" => p += 4,
                "finally" => {
                    finally_idx = Some(p + 1);
                    p += 2;
                }
                _ => p += 1,
            }
        }
    }

    while i < args.len() {
        let keyword = args[i].as_str();
        match keyword {
            "on" => {
                // on code varList script
                if i + 3 >= args.len() {
                    return Err(Error::wrong_args_msg(
                        "wrong # args to on clause: must be \"... on code variableList script\"",
                    ));
                }
                let code_spec = args[i + 1].as_str();
                let var_list = args[i + 2].as_str();
                let handler_idx = i + 3;

                // Parse the code spec（前置校验已过——此处必为合法词）。
                let match_code = parse_completion_code(code_spec).unwrap_or(-2);

                // Check if this handler matches (only use first match)
                if handler_result.is_none()
                    && (handler_found || match_code == -1 || match_code == exit_code)
                {
                    // "-" body = fallthrough 到下一个处理器（不再按 code
                    // 匹配；校验已保证末个非 finally 处理器不是 "-"）。
                    if args[handler_idx].as_str() == "-" {
                        handler_found = true;
                        i += 4;
                        continue;
                    }
                    handler_found = true;
                    // Set variables from varList
                    let vars: Vec<&str> = var_list.split_whitespace().collect();
                    if let Some(msg_var) = vars.first() {
                        if !msg_var.is_empty() {
                            if let Err(e) = interp.set_var(msg_var, Value::from_str(&result_value))
                            {
                                // 处理器变量绑定失败 = 处理器错误；finally
                                // 仍须执行（error-19.11/12/13）。
                                interp.error_state.set_during(Some(body_opts_full.clone()));
                                handler_result = Some(Err(e));
                                break;
                            }
                        }
                    }
                    if let Some(opts_var) = vars.get(1) {
                        if !opts_var.is_empty() {
                            // 读错误的 -data 载荷随 options 交处理器，
                            // 消费即清（-during 已并入 body_opts_full）。
                            if exit_code == 1 {
                                let _ = interp.error_state.take_data();
                            }
                            let yv = handler_opts_value(
                                interp,
                                &body_opts_full,
                                &body_result,
                                exit_code,
                            );
                            if let Err(e) = interp.set_var(opts_var, yv) {
                                interp.error_state.set_during(Some(body_opts_full.clone()));
                                handler_result = Some(Err(e));
                                break;
                            }
                        }
                    }
                    handler_result = Some({
                        // 处理器错误另起帧序（tclsh：errorInfo 只含处理器
                        // 自己的帧）；编译态再由 err_fresh 抑制 try 站点帧。
                        // err_from_subst 同批（见 catch 消费点注）。
                        interp.error_state.set_err_info(None);
                        interp.error_state.set_err_fresh(false);
                        interp.error_state.set_err_from_subst(false);
                        let r = interp.eval_site_word(
                            crate::interp::eval_site::EvalSite::TryHandler,
                            handler_idx,
                            &args[handler_idx],
                            args.len(),
                        );
                        if let Err(he) = &r {
                            if interp.err_is_error(he) {
                                if suppress_site {
                                    interp.error_state.set_err_fresh(true);
                                }
                                // During：处理器错误链到体完成 options。
                                interp.error_state.set_during(Some(body_opts_full.clone()));
                                if has_finally {
                                    let accumulated = interp
                                        .get_var("::errorInfo")
                                        .map(|v| v.as_str().to_string())
                                        .unwrap_or_default();
                                    let mut h = crate::interp::ReturnOptions::from_error(
                                        he,
                                        1,
                                        0,
                                        accumulated.clone(),
                                        interp.error_stack_render(),
                                        interp.error_state.err_line(),
                                    )
                                    .render()
                                    .as_str()
                                    .to_string();
                                    if let Some(d) = interp.error_state.data() {
                                        h.push_str(&format!(
                                            " -data {}",
                                            crate::value::tcl_quote(d)
                                        ));
                                    }
                                    h.push_str(&format!(
                                        " -during {}",
                                        crate::value::tcl_quote(&body_opts_full)
                                    ));
                                    handler_opts_full = Some(h);
                                }
                            }
                        }
                        r
                    });
                }
                i += 4;
            }
            "finally" => {
                if i + 1 >= args.len() {
                    return Err(Error::wrong_args_msg(
                        "wrong # args to finally clause: must be \"... finally script\"",
                    ));
                }
                finally_idx = Some(i + 1);
                i += 2;
            }
            "trap" => {
                // trap pattern varList script——errorCode 按空格分词逐段
                // glob 比对（error-deep 探针：try trap {ARITH DIVZERO *}
                // 曾落 _ 臂被拒，而报错文本自称 trap 合法）。
                if i + 3 >= args.len() {
                    return Err(Error::wrong_args_msg(
                        "wrong # args to trap clause: must be \"... trap pattern variableList script\"",
                    ));
                }
                let pattern = args[i + 1].as_str();
                let var_list = args[i + 2].as_str();
                let trap_body_idx = i + 3;
                if handler_result.is_none() && (handler_found || exit_code == 1) {
                    let matched = if handler_found {
                        true
                    } else {
                        // errorCode 取自**错误对象**（try 体错误未落
                        // ::errorCode 变量——catch 才消费 err_code_raised；
                        // tcl_error_code 已按列表语义渲染）。
                        let tec = match &body_result {
                            Err(e) => e.tcl_error_code(),
                            _ => String::new(),
                        };
                        let pats: Vec<&str> = pattern.split_whitespace().collect();
                        // tec 是列表渲染串（"ARITH DIVZERO {divide by zero}"）
                        // ——按列表解析取元素，失败退整串单元素。
                        let tec_list: Vec<String> = crate::value::parse_dict_full(&tec)
                            .map(|vs| vs.iter().map(|v| v.as_str().to_string()).collect())
                            .unwrap_or_else(|_| vec![tec.clone()]);
                        // tclsh 8.6.17 实测：元素级**精确前缀**——{E} 匹配
                        // [E C]、{A B *X} 不匹配 [A B C]（glob 是 Tcl 9 语义；
                        // {ARITH DIVZERO *} 惯用法在 8.6 本就不匹配）。
                        pats.len() <= tec_list.len()
                            && pats.iter().zip(&tec_list).all(|(p, w)| p == w)
                    };
                    if matched {
                        if args[trap_body_idx].as_str() == "-" {
                            handler_found = true;
                            i += 4;
                            continue;
                        }
                        handler_found = true;
                        let vars: Vec<&str> = var_list.split_whitespace().collect();
                        if let Some(msg_var) = vars.first() {
                            if !msg_var.is_empty() {
                                if let Err(e) =
                                    interp.set_var(msg_var, Value::from_str(&result_value))
                                {
                                    interp.error_state.set_during(Some(body_opts_full.clone()));
                                    handler_result = Some(Err(e));
                                    break;
                                }
                            }
                        }
                        if let Some(opts_var) = vars.get(1) {
                            if !opts_var.is_empty() {
                                if let Err(_) = &body_result {
                                    // 同 on 臂：-data 随 options 交出并消费。
                                    let _ = interp.error_state.take_data();
                                    let yv = handler_opts_value(
                                        interp,
                                        &body_opts_full,
                                        &body_result,
                                        exit_code,
                                    );
                                    if let Err(e) = interp.set_var(opts_var, yv) {
                                        interp.error_state.set_during(Some(body_opts_full.clone()));
                                        handler_result = Some(Err(e));
                                        break;
                                    }
                                }
                            }
                        }
                        handler_result = Some({
                            // 处理器错误另起帧序（tclsh：errorInfo 只含处理器
                            // 自己的帧）；编译态再由 err_fresh 抑制 try 站点帧。
                            // err_from_subst 同批（见 catch 消费点注）。
                            interp.error_state.set_err_info(None);
                            interp.error_state.set_err_fresh(false);
                            interp.error_state.set_err_from_subst(false);
                            let r = interp.eval_site_word(
                                crate::interp::eval_site::EvalSite::TryHandler,
                                trap_body_idx,
                                &args[trap_body_idx],
                                args.len(),
                            );
                            if let Err(he) = &r {
                                if interp.err_is_error(he) {
                                    if suppress_site {
                                        interp.error_state.set_err_fresh(true);
                                    }
                                    // During：处理器错误链到体完成 options。
                                    interp.error_state.set_during(Some(body_opts_full.clone()));
                                    if has_finally {
                                        let accumulated = interp
                                            .get_var("::errorInfo")
                                            .map(|v| v.as_str().to_string())
                                            .unwrap_or_default();
                                        let mut h = crate::interp::ReturnOptions::from_error(
                                            he,
                                            1,
                                            0,
                                            accumulated.clone(),
                                            interp.error_stack_render(),
                                            interp.error_state.err_line(),
                                        )
                                        .render()
                                        .as_str()
                                        .to_string();
                                        if let Some(d) = interp.error_state.data() {
                                            h.push_str(&format!(
                                                " -data {}",
                                                crate::value::tcl_quote(d)
                                            ));
                                        }
                                        h.push_str(&format!(
                                            " -during {}",
                                            crate::value::tcl_quote(&body_opts_full)
                                        ));
                                        handler_opts_full = Some(h);
                                    }
                                }
                            }
                            r
                        });
                    }
                }
                i += 4;
            }
            _ => {
                return Err(Error::runtime(
                    format!(
                        "bad handler type \"{}\": must be finally, on, or trap",
                        keyword
                    ),
                    crate::error::ErrorCode::Generic,
                ));
            }
        }
    }

    // Execute finally script if present.  tclsh：收尾脚本自身出错时错误
    // 取代体错误（帧序另起）；收尾成功则体错误的帧原样保留传播。
    if let Some(fidx) = finally_idx {
        let saved_info = interp.error_state.take_info();
        // finally 成功时体错误的 -data 载荷同样随体错误继续传播。
        let saved_data = interp.error_state.take_data();
        let saved_during = interp.error_state.during().map(str::to_string);
        interp.error_state.set_err_fresh(false);
        let fr = interp.eval_site_word(
            crate::interp::eval_site::EvalSite::TryFinally,
            fidx,
            &args[fidx],
            args.len(),
        );
        let fr_ok = fr.is_ok();
        if let Err(fe) = &fr {
            if interp.err_is_error(fe) {
                if suppress_site {
                    interp.error_state.set_err_fresh(true);
                }
                // During：finally 错误链到当前完成（处理器错误 →
                // 处理器 options；处理器 ok → code 0；否则体 options）。
                let cur = match &handler_result {
                    Some(Err(he)) if interp.err_is_error(he) => handler_opts_full
                        .clone()
                        .unwrap_or_else(|| body_opts_full.clone()),
                    Some(Err(he)) => {
                        crate::interp::ReturnOptions::plain(he.return_code() as i64, 0)
                            .render()
                            .as_str()
                            .to_string()
                    }
                    Some(Ok(_)) => crate::interp::ReturnOptions::plain(0, 0)
                        .render()
                        .as_str()
                        .to_string(),
                    None => body_opts_full.clone(),
                };
                interp.error_state.set_during(Some(cur));
            } else {
                // finally 以 break/continue/return 完成 = 新完成取代原
                // 完成，不产生 -during（error-18.11）。
                interp.error_state.set_during(None);
            }
        }
        if fr_ok {
            interp.error_state.set_err_info(saved_info);
            interp.error_state.set_data(saved_data);
            interp.error_state.set_during(saved_during);
            interp.error_state.set_err_fresh(suppress_site);
        }
        fr?;
    }

    // Determine the final result
    if let Some(hr) = handler_result {
        // Handler was executed — its result is the return value
        hr
    } else {
        // No handler matched — re-raise original error/result（累加器未
        // 被 take：体帧随错误继续传播）。体错误的 errorCode 抬升态
        // 复原：handler/finally 的命令分派已把它复位（F2）。
        if let Err(e) = &body_result {
            if interp.err_is_error(e) {
                match &body_code {
                    Some(code) => {
                        interp.global_insert("errorCode".to_string(), Value::from_str(code));
                    }
                    None => {}
                }
                interp.error_state.set_err_code_raised(body_raised);
            }
        }
        body_result
    }
}

/// `tailcall command ?arg ...?`
/// Replaces the current proc invocation with a call to the given command.
/// Simplified implementation: evaluates and returns via return control flow.
pub fn cmd_tailcall(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // tclsh: tailcall outside any proc/lambda/method frame is an error.
    // 9.1（C28 钉形）：namespace eval 体**不是** proc 帧——体里开出的
    // ns-eval 层（ns_level0 深于帧进入时的 ns_depth）让 tailcall 非法
    // （`proc p {} { namespace eval ns { tailcall z } }` →
    // tailcall can only be called from a proc, lambda or method，
    // TCL TAILCALL ILLEGAL；原 rtcl 照常执行，z 在 ns 退出后查找失败）。
    if interp.frames.is_empty()
        || interp.frames.last().map(|f| f.ns_depth) != Some(interp.ns.ns_level0.len())
    {
        return Err(Error::runtime(
            "tailcall can only be called from a proc, lambda or method",
            crate::error::ErrorCode::Generic,
        ));
    }

    // Signal a tail-call: collect arg strings for TCO re-dispatch in
    // call_proc.  `tailcall` with no command defers an empty invocation —
    // the frame yields the empty completion value.
    let tc_args: Vec<Value> = args[1..].to_vec();
    // Arm the varFrame marker (`TclNRTailcallObjCmd` stores it on
    // iPtr->varFramePtr): a catch consuming the completion still lets the
    // deferred command fire at frame exit, and a later tailcall in the
    // same frame overwrites it (tailcall-12.3).
    let target_fid = interp.frames.last().map(|f| f.frame_id).unwrap_or(0);
    interp.frames.last_mut().unwrap().tailcall = Some(tc_args.clone());
    // `uplevel` borrows an outer proc's varFrame while the executing proc
    // frame is a different, suspended one (phys_call_frame): Tcl returns
    // TCL_RETURN here, so the currently-executing proc returns early and
    // the marker fires when the varFrame target later pops (tailcall-11c).
    if target_fid != interp.phys_call_frame.0 {
        return Err(Error::ret(None));
    }
    Err(Error::tail_call(tc_args))
}

#[cfg(test)]
mod switch_tests {
    use crate::interp::Interp;

    fn ev(script: &str) -> String {
        let mut interp = Interp::new();
        interp.eval(script).unwrap().as_str().to_string()
    }

    #[test]
    fn test_switch_nocase() {
        // tclsh: -nocase folds pattern and string (switch-1.8..1.10).
        assert_eq!(
            ev("switch -nocase b a {subst 1} b {subst 2} c {subst 3} default {subst 4}"),
            "2"
        );
        assert_eq!(
            ev("switch -nocase B a {subst 1} b {subst 2} c {subst 3} default {subst 4}"),
            "2"
        );
        assert_eq!(
            ev("switch -nocase b a {subst 1} B {subst 2} c {subst 3} default {subst 4}"),
            "2"
        );
    }

    #[test]
    fn test_switch_default_last_wins_after_all_patterns() {
        // tclsh (switch-1.7): default bodies never shadow earlier patterns;
        // with several defaults the LAST one fires only after all fail.
        assert_eq!(
            ev("switch x a {subst 1} default {subst 2} c {subst 3} default {subst 4}"),
            "4"
        );
        assert_eq!(
            ev("switch c a {subst 1} default {subst 2} c {subst 3} default {subst 4}"),
            "3"
        );
        assert_eq!(ev("switch z a {subst 1} default {subst 2}"), "2");
    }

    #[test]
    fn test_switch_nocase_glob() {
        assert_eq!(
            ev("switch -nocase -glob hello HE* {set r one} Hell* {set r two} default {set r three}"),
            "one"
        );
    }

    #[test]
    fn test_switch_default_mode_is_exact() {
        // tclsh (switch-3.4): with no mode flag, patterns match exactly —
        // "a*" does not glob-match "abc".
        assert_eq!(ev("switch abc a* {subst glob} abc {subst exact}"), "exact");
        assert_eq!(
            ev("switch aaaab {^a*b$} {subst regexp} *b {subst glob} \
                aaaab {subst exact} default {subst none}"),
            "exact"
        );
    }

    #[test]
    fn test_switch_default_pattern_literal_match() {
        // tclsh (switch-1.6): when the string IS "default", a "default"
        // pattern matches it literally instead of acting as the fallback.
        assert_eq!(
            ev("switch default a {subst 1} default {subst 2} c {subst 3} default {subst 4}"),
            "2"
        );
        // -nocase folds the literal match too.
        assert_eq!(
            ev("switch -nocase default DEFAULT {subst lit} fallback {subst 2}"),
            "lit"
        );
        // In every mode the word "default" still acts as the fallback arm.
        assert_eq!(ev("switch -glob x default {subst 1}"), "1");
    }

    #[test]
    fn test_switch_dash_body_fallthrough() {
        // tclsh (switch-7.1): a "-" body defers to the next real body,
        // which is used whether or not its own pattern matches.
        assert_eq!(ev("switch a {a - b {subst 2}}"), "2");
        assert_eq!(ev("switch a {a - b - c {subst 9}}"), "9");
        assert_eq!(ev("switch a {a - default {subst 7}}"), "7");
        assert_eq!(ev("switch a {a - z {subst 1}}"), "1");
        // A matched pattern with a real body is unaffected.
        assert_eq!(ev("switch b {a {subst 1} a - b {subst 2}}"), "2");
        // A trailing "-" with no body to inherit is an error naming the
        // last pattern that held "-".
        assert_eq!(
            ev("catch {switch a {a - b -}} m; set m"),
            "no body specified for pattern \"b\""
        );
    }

    #[test]
    fn test_switch_arg_count_errors() {
        // tclsh (switch-9.2): one leftover word after the options is a
        // pattern with no body.
        assert_eq!(
            ev("catch {switch -- x} m; set m"),
            "extra switch pattern with no body"
        );
        assert_eq!(
            ev("catch {switch x a} m; set m"),
            "extra switch pattern with no body"
        );
        // Bare `switch x` (a string but no arms) is a usage error.
        assert_eq!(
            ev("catch {switch x} m; set m"),
            "wrong # args: should be \"switch ?-option ...? string ?pattern body ...? ?default body?\""
        );
        // `switch -exact x` leaves no room for arms either — options only
        // parse while two arguments remain, so the arms go odd.
        assert_eq!(
            ev("catch {switch -exact x} m; set m"),
            "extra switch pattern with no body"
        );
    }

    #[test]
    fn test_switch_option_prefixes_and_restrictions() {
        // tclsh (switch-3.12): unique option prefixes are accepted.
        assert_eq!(ev("switch -exa Foo Foo {set result OK}"), "OK");
        // Two mode flags are rejected, naming the winner.
        assert_eq!(
            ev("catch {switch -exact -glob x a {b}} m; set m"),
            "bad option \"-glob\": -exact option already found"
        );
        // -matchvar/-indexvar demand regexp mode.
        assert_eq!(
            ev("catch {switch -matchvar v x a {b}} m; set m"),
            "-matchvar option requires -regexp option"
        );
    }

    #[test]
    fn test_switch_comment_heuristic_in_list_form() {
        // tclsh (switch-9.8/9.10): an odd list arm count where a pattern
        // position starts with '#' gets the comment hint.
        assert_eq!(
            ev("catch {switch x {a {} # comment b}} m; set m"),
            "extra switch pattern with no body, this may be due to a comment incorrectly placed outside of a switch body - see the \"switch\" documentation"
        );
        // Inline odd arms never get the hint; neither does a '#' in a body
        // position.
        assert_eq!(
            ev("catch {switch x {a {} b # comment}} m; set m"),
            "extra switch pattern with no body"
        );
    }

    #[cfg(feature = "regexp")]
    #[test]
    fn test_switch_default_zeroes_match_vars() {
        // tclsh (switch-11.4/13.4): reaching the default arm with
        // -matchvar/-indexvar set overwrites them with empty values.
        assert_eq!(
            ev(r#"set x BAD
                switch -regexp -matchvar x -- "a b c" {
                    bc {list $x YES}
                    default {set x}
                }"#),
            ""
        );
        assert_eq!(
            ev(r#"set x -; set y -
                switch -regexp -indexvar x -matchvar y abc {
                    (.)(.)(.). -
                    default {list $x $y}
                }"#),
            "{} {}"
        );
        // Fall-through can land on the default pair's body.
        assert_eq!(ev("switch a {a - default {subst 7} z {subst 8}}"), "7");
    }

    #[cfg(feature = "regexp")]
    #[test]
    fn test_switch_matchvar_indexvar() {
        // tclsh (switch-11.1/12.1/13.1): -matchvar collects the full match
        // plus capture groups; -indexvar collects {start end} pairs with
        // inclusive end indices.
        assert_eq!(
            ev("switch -regexp -matchvar x -- abc {.(.). {set x}}"),
            "abc b"
        );
        assert_eq!(
            ev("switch -regexp -indexvar x -- abc {.(.). {set x}}"),
            "{0 2} {1 1}"
        );
        assert_eq!(
            ev("switch -regexp -indexvar x -matchvar y abc {. {list $x $y}}"),
            "{{0 0}} a"
        );
    }
}

/// `throw type message` — tclCmdMZ.c:4006 Tcl_ThrowObjCmd 源移植
/// （2026-12-04 C 内建化，替换 rtcl_ext.tcl 的 proc 形——info procs/
/// body/compile 面与 9.1 同构）。objc != 3 → wrong args（Tcl_
/// WrongNumArgs 嵌调用名）；type 须为列表（解析错误原样透传——
/// `unmatched open quote in list`，EC 为 ListParseError.code）；空
/// 列表 → `type must be non-empty list` + `TCL OPERATION THROW
/// BADEXCEPTION`；命中 = result=message、errorCode=<type>——rtcl 的
/// error 漏斗与 proc 形 `return -code error -errorcode` 同路（a2 形
/// corpus 已逐字节钉：r/ec/code/-level/errorInfo 全等）。
pub fn cmd_throw(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 3 {
        return Err(Error::wrong_args_with_usage(
            args[0].as_str(),
            3,
            args.len(),
            "type message",
        ));
    }
    match args[1].as_list_strict() {
        Err(e) => {
            super::list::set_error_code(interp, e.code);
            Err(Error::Msg(e.message))
        }
        Ok(elems) if elems.is_empty() => {
            super::list::set_error_code(interp, ec::TCL_OPERATION_THROW_BADEXCEPTION);
            Err(Error::Msg("type must be non-empty list".to_string()))
        }
        Ok(_) => {
            super::list::set_error_code(interp, args[1].as_str());
            // errorCode 须随 Error 载荷走（try 的 opts -errorcode 与 trap
            // 匹配都读 e.tcl_error_code()——只落 interp 变量时 try 侧
            // 读 NONE：error-12.4 钉形 bar,FOO、error-14.3 钉形多 handler
            // trap FOO 匹配）。
            Err(Error::ControlFlow {
                kind: crate::error::ControlFlow::Error,
                // value = message（catch/try 的 result 变量读它——None 使
                // res 变空：error-12.4 钉形 res=bar）
                value: Some(Value::from_str(args[2].as_str())),
                level: 1,
                ret_code: 0,
                error_info: None,
                error_code: Some(args[1].as_str().to_string().into()),
            })
        }
    }
}
