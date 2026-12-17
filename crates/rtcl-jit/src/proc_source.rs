//! Static `proc` / `namespace eval` extraction shared by the AOT CLI and
//! the Wasm-in-Wasm app compiler.

use crate::bundle::BundleMember;
use rtcl_parser::{Compiler, ScriptUnit, Word};
use std::rc::Rc;

#[derive(Clone, Copy)]
pub(crate) enum ExtractMode {
    Aot,
    WasmHost,
}

pub(crate) fn qualify_name(ns: &str, name: &str) -> String {
    if name.starts_with("::") || ns.is_empty() || ns == "::" {
        name.to_string()
    } else {
        let norm_ns = ns.trim_start_matches("::").trim_end_matches("::");
        format!("::{norm_ns}::{}", name.trim_start_matches("::"))
    }
}

fn parse_simple_param_names(param_src: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut chars = param_src.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
        } else if c == '{' {
            chars.next();
            let mut depth = 1usize;
            let mut inner = String::new();
            for ch in chars.by_ref() {
                if ch == '{' {
                    depth += 1;
                    inner.push(ch);
                } else if ch == '}' {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                    inner.push(ch);
                } else {
                    inner.push(ch);
                }
            }
            if let Some(first) = inner.split_whitespace().next() {
                names.push(first.to_string());
            }
        } else {
            let mut word = String::new();
            while let Some(&ch) = chars.peek() {
                if ch.is_whitespace() {
                    break;
                }
                word.push(ch);
                chars.next();
            }
            if !word.is_empty() {
                names.push(word);
            }
        }
    }
    names
}

pub(crate) fn extract_procs(
    script: &str,
    ns_prefix: &str,
    mode: ExtractMode,
) -> Result<Vec<BundleMember>, String> {
    let unit = ScriptUnit::parse(script).map_err(|e| format!("parse: {e:?}"))?;
    let mut out = Vec::new();
    for cmd in &unit.commands {
        let Some(Word::Literal(head)) = cmd.words.first() else {
            continue;
        };
        if head == "proc" && cmd.words.len() >= 4 {
            let (
                Some(Word::Literal(raw_name)),
                Some(Word::Literal(param_src)),
                Some(Word::Literal(body_src)),
            ) = (
                cmd.words.get(1),
                cmd.words.get(2),
                cmd.words.get(cmd.words.len() - 1),
            )
            else {
                continue;
            };
            let fq = qualify_name(ns_prefix, raw_name);
            let params = match mode {
                ExtractMode::Aot => parse_simple_param_names(param_src),
                ExtractMode::WasmHost => param_src.split_whitespace().map(str::to_string).collect(),
            };
            let param_refs: Vec<&str> = params.iter().map(String::as_str).collect();
            let body_unit = ScriptUnit::parse(body_src).map_err(|e| match mode {
                ExtractMode::Aot => format!("parse proc {fq}: {e:?}"),
                ExtractMode::WasmHost => format!("parse {fq}: {e:?}"),
            })?;
            let bc = Compiler::compile_unit_locals(
                Rc::clone(&body_unit.source),
                &body_unit.commands,
                &param_refs,
            )
            .unfused();
            out.push(BundleMember { name: fq, code: bc });
        } else if head == "namespace" && cmd.words.len() >= 4 {
            if let (
                Some(Word::Literal(sub)),
                Some(Word::Literal(ns)),
                Some(Word::Literal(body_src)),
            ) = (cmd.words.get(1), cmd.words.get(2), cmd.words.get(3))
            {
                if sub == "eval" {
                    let child = qualify_name(ns_prefix, ns);
                    out.extend(extract_procs(body_src, &child, mode)?);
                }
            }
        }
    }
    Ok(out)
}
