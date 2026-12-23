//! Command/subcommand usage strings — single source for the static
//! `wrong_args_with_usage` call sites (P4).  Families with several
//! subcommand-specific usages (array/after/timer/info) stay explicit at
//! their dispatch sites until keyed by (command, subcommand).

use crate::error::Error;

pub fn wrong_args(command: &str, expected: usize, actual: usize) -> Error {
    Error::wrong_args_with_usage(command, expected, actual, usage_of(command))
}
fn usage_of(command: &str) -> &'static str {
    const USAGE: &str = include_str!("../../data/usage_strings.txt");
    for line in USAGE.lines() {
        if let Some((k, v)) = line.split_once('\t') {
            if k == command {
                return v;
            }
        }
    }
    panic!("usage: unregistered command {command}")
}

include!("../../data/usage_consts.inc");
