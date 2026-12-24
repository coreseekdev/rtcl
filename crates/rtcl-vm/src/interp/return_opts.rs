//! Return-options dictionary — the single owner of `-code/-level/
//! -errorcode/-errorinfo/-errorline/-errorstack/-data/-during` key order.
//!
//! tclsh exposes these dictionaries through `catch`'s option variable and
//! `-errorstack`; their **key insertion order is observable** (dicts keep
//! it), so every producer must share one renderer.  Callers pass the raw
//! pieces; only this module formats keys.
//!
//! The structure is cold (built on error/completion boundaries only); it
//! must never be embedded in `Error`/`Value` (tests/arch_budgets.rs).

use crate::error::Error;
use crate::types::fn_rows;
use crate::value::{tcl_quote, Value};

const KEYS_PLAIN: &str = "-code -level";
const KEYS_RAISE: &str = "-code -level -errorstack -errorcode -errorinfo -errorline";
const KEYS_PAYLOAD_FIRST: &str = "-errorcode -code -level -errorstack -errorinfo -errorline";
const KEYS_PARSE_STACK_LAST: &str = "-code -level -errorcode -errorinfo -errorline -errorstack";
const KEYS_RETURN_WITH_EC: &str = "-errorcode -code -level";
const KEYS_RETURN_ERROR_NO_EC: &str = "-code -level -errorcode";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionsLayout {
    /// `-code C -level L` (optionally followed by `-data`/`-during`).
    Plain,
    /// Error, raise-site form: `-code -level -errorstack -errorcode
    /// -errorinfo -errorline`.
    ErrorRaise,
    /// Error whose options come from a `return`-style `-errorcode`
    /// payload: `-errorcode -code -level -errorstack -errorinfo -errorline`.
    ErrorPayloadFirst,
    /// Parse/ARITH error: `-code -level -errorcode -errorinfo -errorline
    /// -errorstack`.
    ErrorParseStackLast,
    /// Return completion carrying an explicit `-errorcode`:
    /// `-errorcode -code -level`.
    ReturnWithEc,
    /// `-code 1 -level L -errorcode NONE` (error return without explicit
    /// code).
    ReturnErrorNoEc,
}

#[derive(Debug, Clone)]
pub struct ReturnOptions {
    code: i64,
    level: i64,
    error_code: Option<String>,
    error_info: Option<String>,
    error_stack: Option<String>,
    error_line: usize,
    data: Option<String>,
    during: Option<String>,
    layout: OptionsLayout,
    /// `return` 的剩余选项（returnOpts——未知键与显式 -errorstack/
    /// -errorinfo 形，词序在案）：渲染时前置，键在 extras 里的固定位
    /// 键不再重复追加（Tcl_GetReturnOptions 的 DuplicateObj + 字典
    /// 原位覆写面）。
    extra: Vec<(String, Value)>,
}

impl ReturnOptions {
    fn base(code: i64, level: i64, error_code: Option<String>, layout: OptionsLayout) -> Self {
        Self {
            code,
            level,
            error_code,
            error_info: None,
            error_stack: None,
            error_line: 0,
            data: None,
            during: None,
            layout,
            extra: Vec::new(),
        }
    }

    pub fn plain(code: i64, level: i64) -> Self {
        Self::base(code, level, None, OptionsLayout::Plain)
    }

    // Error completion options.  `payload` selects the raise-site key
    // order (an error whose object carries a return-style `-errorcode`),
    // `parse_arith` the parse/ARITH tail-stack order.
    /// Error completion options.  `payload` selects the raise-site key
    /// order (an error whose object carries a return-style `-errorcode`),
    /// `parse_arith` the parse/ARITH tail-stack order.
    pub fn error(
        code: i64,
        level: i64,
        error_code: String,
        error_info: String,
        error_stack: String,
        error_line: usize,
        payload: bool,
        parse_arith: bool,
    ) -> Self {
        let layout = if payload {
            OptionsLayout::ErrorPayloadFirst
        } else if parse_arith {
            OptionsLayout::ErrorParseStackLast
        } else {
            OptionsLayout::ErrorRaise
        };
        let mut o = Self::base(code, level, Some(error_code), layout);
        o.error_info = Some(error_info);
        o.error_stack = Some(error_stack);
        o.error_line = error_line;
        o
    }

    // Error completion: key-order policy (raise-site vs return-payload
    // vs parse/ARITH) is decided here, not by callers.
    /// Error completion: key-order policy (raise-site vs return-payload
    /// vs parse/ARITH) is decided here, not by callers.
    pub fn from_error(
        err: &Error,
        code: i64,
        level: i64,
        error_info: String,
        error_stack: String,
        error_line: usize,
    ) -> Self {
        let error_code = err.tcl_error_code();
        let payload = matches!(
            err,
            Error::InvalidCommand { .. }
                | Error::ControlFlow {
                    error_code: Some(_),
                    ..
                }
        );
        let parse_arith = matches!(err, Error::Syntax { .. }) || error_code.starts_with("ARITH");
        Self::error(
            code,
            level,
            error_code,
            error_info,
            error_stack,
            error_line,
            payload,
            parse_arith,
        )
    }

    // A `return`-style completion (`catch`'s option variable): the raw
    // pending level/ret_code as tclsh reports them.
    /// A `return`-style completion (`catch`'s option variable): the raw
    /// pending level/ret_code as tclsh reports them.
    pub fn completion(code: i64, level: i64, error_code: Option<String>) -> Self {
        let layout = if level == 0 {
            OptionsLayout::Plain
        } else if error_code.is_some() {
            OptionsLayout::ReturnWithEc
        } else if code == 1 {
            OptionsLayout::ReturnErrorNoEc
        } else {
            OptionsLayout::Plain
        };
        Self::base(code, level, error_code, layout)
    }

    /// `return` 的剩余选项（returnOpts）——渲染前置面。
    pub fn with_extra(mut self, extra: Vec<(String, Value)>) -> Self {
        self.extra = extra;
        self
    }

    pub fn render(&self) -> Value {
        let q = |s: &str| tcl_quote(s);
        let ec = self.error_code.as_deref().unwrap_or("NONE");
        let ei = self.error_info.as_deref().unwrap_or("");
        let es = self.error_stack.as_deref().unwrap_or("");
        let keys = match self.layout {
            OptionsLayout::Plain => KEYS_PLAIN,
            OptionsLayout::ErrorRaise => KEYS_RAISE,
            OptionsLayout::ErrorPayloadFirst => KEYS_PAYLOAD_FIRST,
            OptionsLayout::ErrorParseStackLast => KEYS_PARSE_STACK_LAST,
            OptionsLayout::ReturnWithEc => KEYS_RETURN_WITH_EC,
            OptionsLayout::ReturnErrorNoEc => KEYS_RETURN_ERROR_NO_EC,
        };
        let val = |k: &str| -> String {
            match k {
                "-code" => self.code.to_string(),
                "-level" => self.level.to_string(),
                "-errorstack" => q(es),
                "-errorcode" => q(ec),
                "-errorinfo" => q(ei),
                _ => self.error_line.to_string(),
            }
        };
        let pairs: Vec<(String, String)> =
            keys.split(' ').map(|k| (k.to_string(), val(k))).collect();
        let mut out_pairs: Vec<(String, String)> = self
            .extra
            .iter()
            .map(|(k, v)| (k.clone(), q(v.as_str())))
            .collect();
        for (k, v) in pairs {
            if let Some(slot) = out_pairs.iter_mut().find(|(ek, _)| ek == &k) {
                slot.1 = v;
            } else {
                out_pairs.push((k, v));
            }
        }
        let mut out = out_pairs
            .into_iter()
            .map(|(k, v)| format!("{k} {v}"))
            .collect::<Vec<_>>()
            .join(" ");
        for (tag, val) in [("-data", &self.data), ("-during", &self.during)] {
            if let Some(d) = val {
                out.push_str(&format!(" {tag} {}", q(d)));
            }
        }
        Value::from_str(&out)
    }
}
