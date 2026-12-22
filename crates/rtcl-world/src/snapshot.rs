//! Portable Tcl world-state snapshots.
//!
//! The snapshot is a *delta against the interpreter's boot baseline*, encoded
//! as a plain Tcl script. Restoring it into a freshly constructed interpreter
//! therefore needs no binary format coupling to `Interp` internals and can
//! cross native ↔ wasm builds (a browser world can export a state script and
//! a native world can import it).
//!
//! Captured state: namespace variables (scalars and arrays) and `proc`
//! definitions (args/defaults/body) across the namespace tree, plus the
//! creation of user namespaces. Deletions of baseline variables/procs are
//! recorded too. Not captured (documented boundary): traces, channels,
//! coroutine stacks, OO object interiors beyond their namespace/procs,
//! module wasm instance internals (the world registry metadata is carried in
//! [`crate::world::WorldSnapshot`] separately).

use std::collections::BTreeMap;

use rtcl_core::{Interp, Value};

use crate::{Result, WorldError};

/// A Tcl script (evaluated with `apply`) that walks the namespace tree and
/// returns a flat Tcl list of `{record_key restore_command}` pairs.
const CAPTURE_SCRIPT: &str = r#"apply {{} {
    # Probing with `catch` in a namespace can set the global errorCode/
    # errorInfo variables; snapshotting is a read-only operation, so save
    # and restore them around the walk.
    set had_ec [info exists ::errorCode]
    set had_ei [info exists ::errorInfo]
    if {$had_ec} { set save_ec $::errorCode }
    if {$had_ei} { set save_ei $::errorInfo }
    set records {}
    set nss [list "::"]
    set ni 0
    while {$ni < [llength $nss]} {
        set ns [lindex $nss $ni]
        incr ni
        set kids {}
        catch {set kids [namespace children $ns]}
        foreach k $kids {
            if {[lsearch -exact $nss $k] < 0} { lappend nss $k }
        }
    }
    foreach ns $nss {
        lappend records [list "ns:$ns" [list namespace eval $ns {}]]
        set vs {}
        catch {set vs [namespace eval $ns {info vars}]}
        foreach v $vs {
            if {$ns eq "::"} {
                set full "::$v"
            } else {
                set full "${ns}::$v"
            }
            if {[catch {array exists $full} isarr]} { continue }
            if {$isarr} {
                if {[catch {array get $full} elems]} { continue }
                lappend records [list "array:$full" [list array set $full $elems]]
            } elseif {[catch {info exists $full} ex]} {
                continue
            } elseif {!$ex} {
                continue
            } else {
                if {[catch {set $full} val]} { continue }
                lappend records [list "var:$full" [list set $full $val]]
            }
        }
        set ps {}
        catch {set ps [namespace eval $ns {info procs}]}
        foreach p $ps {
            if {[string match "::*" $p]} {
                set full $p
            } elseif {$ns eq "::"} {
                set full "::$p"
            } else {
                set full "${ns}::$p"
            }
            set ok 0
            catch {
                set argspec {}
                foreach a [info args $full] {
                    if {[info default $full $a def]} {
                        lappend argspec [list $a $def]
                    } else {
                        lappend argspec $a
                    }
                }
                set body [info body $full]
                set ok 1
            }
            if {!$ok} { continue }
            lappend records [list "proc:$full" [list proc $full $argspec $body]]
        }
    }
    if {$had_ec} {
        set ::errorCode $save_ec
    } else {
        unset -nocomplain ::errorCode
    }
    if {$had_ei} {
        set ::errorInfo $save_ei
    } else {
        unset -nocomplain ::errorInfo
    }
    return $records
}}"#;

fn val_string(v: &Value) -> String {
    v.as_str().to_string()
}

/// Quote a single Tcl word for generated cleanup commands. Uses
/// backslash escaping for non-simple bytes, so braces/quotes/newlines in
/// the name cannot break the command.
pub fn tcl_quote_word(s: &str) -> String {
    if s.is_empty() {
        return "{}".to_string();
    }
    let simple = s
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'/' | b':' | b'-' | b'*'));
    if simple {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            ' ' => out.push_str("\\ "),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '[' | ']' | '$' | '{' | '}' | '"' | ';' | '\\' | '#' => {
                out.push('\\');
                out.push(ch);
            }
            c => out.push(c),
        }
    }
    out
}

/// Capture the interpreter's complete visible variable/proc/namespace
/// record table (`key -> restore command`).
pub fn capture_all(interp: &mut Interp) -> Result<BTreeMap<String, String>> {
    let value = interp
        .eval_prelude_script(CAPTURE_SCRIPT)
        .map_err(|e| WorldError::new(format!("world snapshot capture failed: {e}")))?;
    let list = value
        .as_list()
        .ok_or_else(|| WorldError::new("world snapshot capture returned a non-list"))?;
    let mut out = BTreeMap::new();
    for rec in &list {
        let pair = rec
            .as_list()
            .ok_or_else(|| WorldError::new("world snapshot capture returned a malformed record"))?;
        if pair.len() != 2 {
            return Err(WorldError::new(format!(
                "world snapshot capture record has {} elements (expected 2)",
                pair.len()
            )));
        }
        let key = val_string(&pair[0]);
        let cmd = val_string(&pair[1]);
        out.insert(key, cmd);
    }
    Ok(out)
}

/// Capture a restore script containing only records that differ from
/// `baseline` (plus cleanup for baseline variables/procs the current world
/// deleted).
pub fn capture_delta(interp: &mut Interp, baseline: &BTreeMap<String, String>) -> Result<String> {
    let current = capture_all(interp)?;
    let mut commands: Vec<String> = Vec::new();
    for (key, cmd) in &current {
        match baseline.get(key) {
            Some(b) if b == cmd => {}
            _ => commands.push(cmd.clone()),
        }
    }
    for key in baseline.keys() {
        if current.contains_key(key) {
            continue;
        }
        if let Some(full) = key
            .strip_prefix("var:")
            .or_else(|| key.strip_prefix("array:"))
        {
            commands.push(format!("unset -nocomplain -- {}", tcl_quote_word(full)));
        } else if let Some(full) = key.strip_prefix("proc:") {
            commands.push(format!("catch {{rename {} \"\"}}", tcl_quote_word(full)));
        }
        // Namespace deletions are intentionally not replayed (deleting a
        // baseline namespace would tear down built-in command trees).
    }
    Ok(commands.join("\n"))
}

/// Apply a snapshot script captured by [`capture_delta`] / [`capture_all`]
/// command list to `interp`. Empty scripts are a no-op.
pub fn restore(interp: &mut Interp, script: &str) -> Result<()> {
    if script.trim().is_empty() {
        return Ok(());
    }
    interp
        .eval(script)
        .map_err(|e| WorldError::new(format!("world snapshot restore failed: {e}")))?;
    Ok(())
}

/// Capture a boot baseline with a process-wide template cache keyed by
/// `key` (the world host passes its package content hash + init digest).
/// Fresh worlds of the same engine/package share identical boot state; the
/// first world pays the Tcl introspection walk, subsequent worlds clone the
/// cached map.  An empty key bypasses the cache.
pub fn capture_all_cached(interp: &mut Interp, key: &str) -> Result<BTreeMap<String, String>> {
    use std::cell::RefCell;
    thread_local! {
        static BASELINES: RefCell<std::collections::HashMap<String, BTreeMap<String, String>>> =
            RefCell::new(std::collections::HashMap::new());
    }
    if key.is_empty() {
        return capture_all(interp);
    }
    if let Some(hit) = BASELINES.with(|m| m.try_borrow().ok().and_then(|m| m.get(key).cloned())) {
        return Ok(hit);
    }
    let map = capture_all(interp)?;
    BASELINES.with(|m| {
        if let Ok(mut m) = m.try_borrow_mut() {
            if m.len() < 64 {
                m.insert(key.to_string(), map.clone());
            }
        }
    });
    Ok(map)
}

/// Convenience: capture a delta script in one call.
pub fn capture_delta_from_baseline(
    interp: &mut Interp,
    baseline: &BTreeMap<String, String>,
) -> Result<String> {
    capture_delta(interp, baseline)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(i: &mut Interp, s: &str) -> String {
        i.eval(s).expect("eval").as_str().to_string()
    }

    #[test]
    fn delta_roundtrip_and_isolation() {
        let mut source = Interp::new();
        let baseline = capture_all(&mut source).unwrap();
        let empty = capture_delta(&mut source, &baseline).unwrap();
        assert_eq!(empty, "", "fresh world has an empty delta");

        ev(
            &mut source,
            r#"
            set greeting "hello world"
            array set opts {a 1 b "two words"}
            proc add {x {y 2}} { expr {$x + $y} }
            namespace eval ::demo { variable v 7; proc greet {who} { return "hi $who" } }
            "#,
        );
        let script = capture_delta(&mut source, &baseline).unwrap();
        assert!(script.contains("set ::greeting"));

        let mut target = Interp::new();
        let target_baseline = capture_all(&mut target).unwrap();
        restore(&mut target, &script).unwrap();
        assert_eq!(ev(&mut target, "set greeting"), "hello world");
        assert_eq!(ev(&mut target, "set opts(b)"), "two words");
        assert_eq!(ev(&mut target, "add 3"), "5");
        assert_eq!(ev(&mut target, "add 3 10"), "13");
        assert_eq!(ev(&mut target, "::demo::greet zed"), "hi zed");
        assert_eq!(ev(&mut target, "set ::demo::v"), "7");
        assert_eq!(
            capture_delta(&mut target, &target_baseline).unwrap(),
            script,
            "restored world exports the same delta"
        );

        // Independent state: mutating target does not affect source.
        ev(
            &mut target,
            "set greeting changed; proc add {x {y 2}} { return 999 }",
        );
        assert_eq!(ev(&mut source, "set greeting"), "hello world");
        assert_eq!(ev(&mut source, "add 3"), "5");
    }

    #[test]
    fn deletions_of_baseline_entities_are_replayed() {
        let mut source = Interp::new();
        let baseline = capture_all(&mut source).unwrap();
        // `auto_path` may or may not exist in a std-only build; pick any
        // baseline scalar, create our own baseline-like world by capturing
        // after defining a proc/var first.
        let mut base = Interp::new();
        ev(
            &mut base,
            "set keep? 0; set temp_del 1; proc temp_proc {} { return 1 }",
        );
        let b2 = capture_all(&mut base).unwrap();
        let _ = baseline;
        ev(&mut base, "unset temp_del; rename temp_proc {}");
        let delta = capture_delta(&mut base, &b2).unwrap();
        assert!(delta.contains("unset -nocomplain -- ::temp_del"));
        assert!(delta.contains("rename ::temp_proc"));
        let mut restored = Interp::new();
        ev(
            &mut restored,
            "set temp_del 1; proc temp_proc {} { return 1 }",
        );
        let rbase = capture_all(&mut restored).unwrap();
        // Checking the deletion script applies cleanly is enough here; the
        // target's baseline differs only by these keys.
        restore(&mut restored, &delta).unwrap();
        assert_eq!(ev(&mut restored, "info exists temp_del"), "0");
        assert_eq!(ev(&mut restored, "namespace which -command temp_proc"), "");
        let _ = rbase;
    }

    #[test]
    fn quoting_handles_weird_names() {
        let mut i = Interp::new();
        ev(&mut i, "set {a b} 1; proc {weird name} {} { return ok }");
        let q = tcl_quote_word("weird name");
        assert_eq!(
            ev(&mut i, &format!("namespace which -command {q}")),
            "::weird name"
        );
        assert_eq!(ev(&mut i, "set {a b}"), "1");
    }
}
