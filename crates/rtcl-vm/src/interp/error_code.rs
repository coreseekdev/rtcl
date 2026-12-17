#![allow(dead_code)]
//! Fixed Tcl error-code strings — single source for `set_error_code`
//! call sites (P4 slice).  Dynamic codes (`format!("TCL … {}", x)`) stay
//! at their construction sites; exact TCL/NONE literals live here so a
//! typo cannot fork the roster.

include!("../../data/error_codes.inc");
