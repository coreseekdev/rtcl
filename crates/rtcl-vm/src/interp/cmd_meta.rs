//! Command metadata single source — subcommand rosters shared by the
//! dispatcher, `namespace ensemble configure`, and oracle diagnostics.
//!
//! `info` today has two observable orders:
//! - **canonical** (alphabetical) drives `info <prefix>` ambiguity
//!   messages and `info cmdtype`;
//! - **ensemble** (registration order) drives the namespace-ensemble
//!   subcommand list (`::tcl::info::*` dispatch order).
//! Both derive from the same roster here; the registry's static split
//! table is checked against it by `roster_matches_registry` so drift is a
//! test failure.

/// Alphabetical `info` subcommands (tclsh 9.1 unknown/ambiguous order).
pub(crate) const INFO_CANONICAL: &[&str] = &[
    "args",
    "body",
    "class",
    "cmdcount",
    "cmdtype",
    "commands",
    "complete",
    "constant",
    "consts",
    "coroutine",
    "default",
    "errorstack",
    "exists",
    "frame",
    "functions",
    "globals",
    "hostname",
    "level",
    "library",
    "loaded",
    "locals",
    "nameofexecutable",
    "object",
    "patchlevel",
    "procs",
    "script",
    "sharedlibextension",
    "tclversion",
    "vars",
];

/// `info` ensemble dispatch order (registration order; class/object are
/// rtcl's 9.x additions and stay at the tail for compatibility).
pub(crate) const INFO_ENSEMBLE: &[&str] = &[
    "args",
    "body",
    "cmdcount",
    "cmdtype",
    "commands",
    "complete",
    "constant",
    "consts",
    "coroutine",
    "default",
    "errorstack",
    "exists",
    "frame",
    "functions",
    "globals",
    "hostname",
    "level",
    "library",
    "loaded",
    "locals",
    "nameofexecutable",
    "patchlevel",
    "procs",
    "script",
    "sharedlibextension",
    "tclversion",
    "vars",
    "object",
    "class",
];

#[cfg(test)]
mod tests {
    use super::*;

    fn set(v: &[&str]) -> Vec<String> {
        let mut s: Vec<String> = v.iter().map(|x| x.to_string()).collect();
        s.sort();
        s.dedup();
        s
    }

    #[test]
    fn rosters_are_consistent() {
        assert_eq!(set(INFO_CANONICAL), set(INFO_ENSEMBLE));
        let mut sorted = INFO_CANONICAL.to_vec();
        sorted.sort();
        assert_eq!(INFO_CANONICAL, sorted.as_slice(), "canonical order");
    }

    #[test]
    fn roster_matches_registry() {
        let families = crate::interp::registry::ns_split_families();
        let info = families
            .iter()
            .find(|(fam, _)| *fam == "info")
            .map(|(_, subs)| *subs)
            .expect("info split family");
        let mut from_registry: Vec<String> = info.iter().map(|s| s.to_string()).collect();
        from_registry.push("class".to_string());
        from_registry.push("object".to_string());
        from_registry.sort();
        from_registry.dedup();
        assert_eq!(from_registry, set(INFO_CANONICAL));
    }
}
