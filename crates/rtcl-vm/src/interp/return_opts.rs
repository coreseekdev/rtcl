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
            || matches!(err, Error::ControlFlow { error_code: Some(_), .. });
        let parse_arith = matches!(err, Error::Syntax { .. })
            || error_code.starts_with("ARITH");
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
    pub(crate) fn completion(
        code: i64,
        level: i64,
        error_code: Option<String>,
    ) -> Self {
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
        }
    }

    pub(crate) fn with_data(mut self, data: Option<String>) -> Self {
        self.data = data;
        self
    }

    pub(crate) fn with_during(mut self, during: Option<String>) -> Self {
        self.during = during;
        self
    }

    pub(crate) fn render(&self) -> Value {
        let q = |s: &str| tcl_quote(s);
        let ec = self.error_code.as_deref().unwrap_or("NONE");
        let ei = self.error_info.as_deref().unwrap_or("");
        let es = self.error_stack.as_deref().unwrap_or("");
        let mut out = match self.layout {
            OptionsLayout::Plain => {
                format!("-code {} -level {}", self.code, self.level)
            }
            OptionsLayout::ErrorRaise => format!(
                "-code {} -level {} -errorstack {} -errorcode {} -errorinfo {} -errorline {}",
                self.code,
                self.level,
                q(es),
                q(ec),
                q(ei),
                self.error_line
            ),
            OptionsLayout::ErrorPayloadFirst => format!(
                "-errorcode {} -code {} -level {} -errorstack {} -errorinfo {} -errorline {}",
                q(ec),
                self.code,
                self.level,
                q(es),
                q(ei),
                self.error_line
            ),
            OptionsLayout::ErrorParseStackLast => format!(
                "-code {} -level {} -errorcode {} -errorinfo {} -errorline {} -errorstack {}",
                self.code,
                self.level,
                q(ec),
                q(ei),
                self.error_line,
                q(es)
            ),
            OptionsLayout::ReturnWithEc => format!(
                "-errorcode {} -code {} -level {}",
                q(ec),
                self.code,
                self.level
            ),
            OptionsLayout::ReturnErrorNoEc => format!(
                "-code 1 -level {} -errorcode NONE",
                self.level
            ),
        };
        if let Some(d) = &self.data {
            out.push_str(&format!(" -data {}", q(d)));
        }
        if let Some(d) = &self.during {
            out.push_str(&format!(" -during {}", q(d)));
        }
        Value::from_str(&out)
    }
}
