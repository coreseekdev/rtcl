//! Architecture budgets: error/return state must stay off hot value layouts.
//!
//! The user directive for the architecture refactor is explicit: the
//! error-return path must not grow `sizeof` (Result/Error are hot ABI on
//! every command dispatch).  ReturnOptions/ErrorState are cold-side state
//! and may allocate; they must never be embedded in `Error` or `Value`.

use std::mem::size_of;

use rtcl_vm::{ControlFlow, Error, Result, Value};

#[test]
fn error_and_result_size_budget() {
    let err = size_of::<Error>();
    let res = size_of::<Result<Value>>();
    let cf = size_of::<ControlFlow>();
    eprintln!("sizeof: Error={err} Result<Value,Error>={res} ControlFlow={cf}");

    // 64B Err budget (perf lint guide: "64B `Result` Err 上限").
    assert!(
        err <= 64,
        "Error grew past the 64B budget: {err}. Cold payloads belong in \
         ErrorState/ReturnOptions, not in Error"
    );
    // Result<Value, Error> packs Value (8B) in the Ok niche; it must not
    // exceed Error + 8 rounded.
    assert!(res <= 72, "Result<Value, Error> grew past budget: {res}");
    // ControlFlow itself is a Copy discriminant.
    assert!(
        cf <= 1,
        "ControlFlow should stay a 1-byte discriminant: {cf}"
    );
}

#[test]
fn value_stays_one_word() {
    // Value is the 8-byte tagged word; error/return state must not leak
    // into it.
    assert_eq!(size_of::<Value>(), 8, "Value must stay one word");
}
