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
use crate::value::{tcl_quote, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OptionsLayout {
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
pub(crate) struct ReturnOptions {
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
    pub(crate) fn plain(code: i64, level: i64) -> Self {
        Self {
            code,
            level,
            error_code: None,
            error_info: None,
            error_stack: None,
            error_line: 0,
            data: None,
            during: None,
            layout: OptionsLayout::Plain,
            extra: Vec::new(),
        }
    }

    /// Error completion options.  `payload` selects the raise-site key
    /// order (an error whose object carries a return-style `-errorcode`),
    /// `parse_arith` the parse/ARITH tail-stack order.
    pub(crate) fn error(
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
        Self {
            code,
            level,
            error_code: Some(error_code),
            error_info: Some(error_info),
            error_stack: Some(error_stack),
            error_line,
            data: None,
            during: None,
            layout,
            extra: Vec::new(),
        }
    }

    /// Error completion: key-order policy (raise-site vs return-payload
    /// vs parse/ARITH) is decided here, not by callers.
    pub(crate) fn from_error(
        err: &Error,
        code: i64,
        level: i64,
        error_info: String,
        error_stack: String,
        error_line: usize,
    ) -> Self {
        let error_code = err.tcl_error_code();
        let payload = matches!(err, Error::InvalidCommand { .. })
            || matches!(
                err,
                Error::ControlFlow {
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

    /// A `return`-style completion (`catch`'s option variable): the raw
    /// pending level/ret_code as tclsh reports them.
    pub(crate) fn completion(code: i64, level: i64, error_code: Option<String>) -> Self {
        let layout = if level == 0 {
            OptionsLayout::Plain
        } else if let Some(_) = &error_code {
            OptionsLayout::ReturnWithEc
        } else if code == 1 {
            OptionsLayout::ReturnErrorNoEc
        } else {
            OptionsLayout::Plain
        };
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

    /// `return` 的剩余选项（returnOpts）——渲染前置面。
    pub(crate) fn with_extra(mut self, extra: Vec<(String, Value)>) -> Self {
        self.extra = extra;
        self
    }

    #[allow(dead_code)]
    pub(crate) fn with_data(mut self, data: Option<String>) -> Self {
        self.data = data;
        self
    }

    #[allow(dead_code)]
    pub(crate) fn with_during(mut self, during: Option<String>) -> Self {
        self.during = during;
        self
    }

    pub(crate) fn render(&self) -> Value {
        let q = |s: &str| tcl_quote(s);
        let ec = self.error_code.as_deref().unwrap_or("NONE");
        let ei = self.error_info.as_deref().unwrap_or("");
        let es = self.error_stack.as_deref().unwrap_or("");
        let pairs: Vec<(String, String)> = match self.layout {
            OptionsLayout::Plain => {
                vec![
                    ("-code".to_string(), self.code.to_string()),
                    ("-level".to_string(), self.level.to_string()),
                ]
            }
            OptionsLayout::ErrorRaise => vec![
                ("-code".to_string(), self.code.to_string()),
                ("-level".to_string(), self.level.to_string()),
                ("-errorstack".to_string(), q(es)),
                ("-errorcode".to_string(), q(ec)),
                ("-errorinfo".to_string(), q(ei)),
                ("-errorline".to_string(), self.error_line.to_string()),
            ],
            OptionsLayout::ErrorPayloadFirst => vec![
                ("-errorcode".to_string(), q(ec)),
                ("-code".to_string(), self.code.to_string()),
                ("-level".to_string(), self.level.to_string()),
                ("-errorstack".to_string(), q(es)),
                ("-errorinfo".to_string(), q(ei)),
                ("-errorline".to_string(), self.error_line.to_string()),
            ],
            OptionsLayout::ErrorParseStackLast => vec![
                ("-code".to_string(), self.code.to_string()),
                ("-level".to_string(), self.level.to_string()),
                ("-errorcode".to_string(), q(ec)),
                ("-errorinfo".to_string(), q(ei)),
                ("-errorline".to_string(), self.error_line.to_string()),
                ("-errorstack".to_string(), q(es)),
            ],
            OptionsLayout::ReturnWithEc => vec![
                ("-errorcode".to_string(), q(ec)),
                ("-code".to_string(), self.code.to_string()),
                ("-level".to_string(), self.level.to_string()),
            ],
            OptionsLayout::ReturnErrorNoEc => vec![
                ("-code".to_string(), "1".to_string()),
                ("-level".to_string(), self.level.to_string()),
                ("-errorcode".to_string(), "NONE".to_string()),
            ],
        };
        // extras 前置（词序），键在 extras 里的固定位键不再重复
        // （Tcl_GetReturnOptions：returnOpts Duplicate + 字典原位覆写
        // ——code/level 追加、error 族在 returnOpts 已有键原位）。
        // extras 前置（词序）。键在 extras 里的固定位键：**计算值原位
        // 覆写**（Tcl_GetReturnOptions 的字典 put——既有键原位、值以
        // interp 计算面为准；去掉旧 extras 条目会丢词序位置，保留旧
        // 值会丢重抛时的重算 errorInfo——execute-8.4 钉形）。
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
            .iter()
            .map(|(k, v)| format!("{} {}", k, v))
            .collect::<Vec<_>>()
            .join(" ");
        if let Some(d) = &self.data {
            out.push_str(&format!(" -data {}", q(d)));
        }
        if let Some(d) = &self.during {
            out.push_str(&format!(" -during {}", q(d)));
        }
        Value::from_str(&out)
    }
}
