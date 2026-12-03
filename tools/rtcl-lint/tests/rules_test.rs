use rtcl_lint::{lint_paths, lint_source, Baseline, Tier};
use std::path::{Path, PathBuf};

fn rules_of(src: &str, tier: Tier) -> Vec<String> {
    lint_source("fixture.rs", src, tier, false)
        .expect("fixture should parse")
        .into_iter()
        .map(|d| d.rule)
        .collect()
}

#[test]
fn catches_perf001_rc_str_and_arc_string() {
    let src = r#"
        struct Bad {
            a: Rc<str>,
            b: Arc<str>,
            c: Rc<String>,
            d: Arc<String>,
        }
    "#;
    let diags = lint_source("fixture.rs", src, Tier::Strict, false).expect("fixture should parse");
    assert_eq!(diags.iter().filter(|d| d.rule == "PERF001").count(), 4);
    assert!(
        diags
            .iter()
            .filter(|d| d.rule == "PERF001")
            .all(|d| d.help.contains("rtcl_perf_guard::StringArena")),
        "PERF001 help must explicitly recommend rtcl_perf_guard::StringArena"
    );
}

#[test]
fn catches_perf002_double_indirection() {
    let src = r#"
        struct Bad {
            a: Rc<Vec<u32>>,
            b: Box<Vec<u32>>,
            c: Box<String>,
            d: Arc<Box<u32>>,
        }
    "#;
    let rules = rules_of(src, Tier::Strict);
    assert_eq!(rules.iter().filter(|r| r.as_str() == "PERF002").count(), 4);
}

#[test]
fn catches_perf003_rc_refcell_and_arc_mutex() {
    let src = r#"
        struct Bad {
            a: Rc<RefCell<u32>>,
            b: Arc<Mutex<u32>>,
        }
    "#;
    let rules = rules_of(src, Tier::Strict);
    assert_eq!(rules.iter().filter(|r| r.as_str() == "PERF003").count(), 2);
}

#[test]
fn catches_perf004_scattered_bulk_heap_objects() {
    let src = r#"
        struct Bad {
            nodes: Vec<Box<Node>>,
            shared: Vec<Rc<Node>>,
            table: FxHashMap<u32, Box<Node>>,
            table2: FxMap<u32, Rc<Node>>,
            small: SmallVec<[Box<Node>; 4]>,
            // Trait objects are exempt from PERF004 because unsized dyn cannot live flat in Vec.
            hooks: Vec<Box<dyn Fn()>>,
        }
    "#;
    let rules = rules_of(src, Tier::Strict);
    assert_eq!(rules.iter().filter(|r| r.as_str() == "PERF004").count(), 5);
}

#[test]
fn catches_perf005_small_stack_object_boxing() {
    let src = r#"
        struct Bad {
            a: Box<u64>,
            b: Box<Option<SymId>>,
            c: Box<(u32, u32)>,
        }
        fn f() -> Box<i32> {
            Box::new(42)
        }
    "#;
    let rules = rules_of(src, Tier::Strict);
    // 3 struct fields + 1 return type + 1 Box::new(42)
    assert_eq!(rules.iter().filter(|r| r.as_str() == "PERF005").count(), 5);
}

#[test]
fn catches_perf006_string_keyed_maps_and_sets() {
    let src = r#"
        struct Bad {
            a: FxHashMap<String, u32>,
            b: BTreeMap<String, u32>,
            c: FxHashSet<String>,
        }
    "#;
    let rules = rules_of(src, Tier::Strict);
    assert_eq!(rules.iter().filter(|r| r.as_str() == "PERF006").count(), 3);
}

#[test]
fn catches_perf007_siphash_and_linked_list() {
    let src = r#"
        use std::collections::{HashMap, HashSet, LinkedList};
        fn f(x: std::collections::HashMap<u32, u32>) {
            let _ = x;
        }
    "#;
    let rules = rules_of(src, Tier::Strict);
    assert_eq!(rules.iter().filter(|r| r.as_str() == "PERF007").count(), 4);
}

#[test]
fn catches_perf008_leaks_and_forget() {
    let src = r#"
        fn bad(s: String, v: Vec<u8>) {
            let _ = Box::leak(Box::new(v));
            let _ = s.leak();
            std::mem::forget(123u32);
        }
    "#;
    let rules = rules_of(src, Tier::Strict);
    assert_eq!(rules.iter().filter(|r| r.as_str() == "PERF008").count(), 3);
}

#[test]
fn catches_perf009_ref_to_smart_pointer_in_sig() {
    let src = r#"
        fn bad(a: &Rc<u32>, b: &String, c: &Vec<u8>) -> &Box<u32> {
            todo!()
        }
    "#;
    let rules = rules_of(src, Tier::Strict);
    assert_eq!(rules.iter().filter(|r| r.as_str() == "PERF009").count(), 4);
}

#[test]
fn catches_perf010_cache_line_alignment() {
    let bad_src = r#"
        /// @hot-layout
        struct MissingAlign {
            pc: u32,
            sp: u32,
        }

        /// @cache-line
        #[repr(C, align(16))]
        struct SubAlignedWithoutAssert {
            a: u64,
            b: u64,
        }
    "#;
    let bad_rules = rules_of(bad_src, Tier::Strict);
    assert_eq!(bad_rules.iter().filter(|r| r.as_str() == "PERF010").count(), 2);

    let good_src = r#"
        /// @hot-layout
        #[repr(C, align(64))]
        struct AlignedVmState {
            pc: u32,
            sp: u32,
        }

        /// @hot-layout
        /// @cache-line-exempt(8B tagged register handle, 8 per 64B line)
        #[repr(transparent)]
        struct Value(u64);

        /// @cache-line
        #[repr(C, align(32))]
        struct HalfLineBox([u64; 4]);
        assert_cache_line_packed!(HalfLineBox, exact_size = 32);
    "#;
    let good_rules = rules_of(good_src, Tier::Strict);
    assert!(good_rules.is_empty(), "expected 0 violations, got {good_rules:?}");
}

#[test]
fn catches_perf011_bare_allow_bypass() {
    let src = r#"
        #[allow(clippy::disallowed_types)]
        fn bypass() {}

        #[expect(clippy::disallowed_types, reason = "read-only shared bytecode")]
        fn audited() {}
    "#;
    let rules = rules_of(src, Tier::Strict);
    assert_eq!(rules, vec!["PERF011"]);
}

#[test]
fn catches_perf012_loop_traps_and_allows_cold_err() {
    let src = r#"
        fn bad(items: &[&str]) -> Result<(), String> {
            for s in items {
                let _re = Regex::new(r"^\d+$").unwrap();
                println!("{s}");
                let _tmp = format!("k:{s}");
                if s.is_empty() {
                    return Err(format!("cold err: {s}"));
                }
            }
            Ok(())
        }
    "#;
    let rules = rules_of(src, Tier::Strict);
    // Regex::new + println! + hot format! = 3; Err(format!(...)) is cold and allowed.
    assert_eq!(rules.iter().filter(|r| r.as_str() == "PERF012").count(), 3);
}

#[test]
fn catches_perf013_throwaway_lookup_alloc() {
    let src = r#"
        fn bad(m: &FxHashMap<String, u32>, k: &str) {
            let _ = m.get(&k.to_string());
            let _ = m.contains_key(&k.to_owned());
            let _ = m.remove(&format!("::{k}"));
            let _ = m.get(k);
        }
    "#;
    let rules = rules_of(src, Tier::Strict);
    assert_eq!(rules.iter().filter(|r| r.as_str() == "PERF013").count(), 3);
}

#[test]
fn catches_perf014_vec_remove_zero_not_map_remove_ref_zero() {
    let src = r#"
        fn bad(v: &mut Vec<u32>, m: &mut FxHashMap<u32, u32>) {
            let _ = v.remove(0);
            let _ = m.remove(&0);
        }
    "#;
    let rules = rules_of(src, Tier::Strict);
    assert_eq!(rules.iter().filter(|r| r.as_str() == "PERF014").count(), 1);
}

#[test]
fn catches_perf015_allocating_sort_by_key() {
    let src = r#"
        fn bad(v: &mut [u32]) {
            v.sort_by_key(|x| x.to_string());
            v.sort_unstable_by_key(|x| format!("{x}"));
            v.sort_unstable_by_key(|&x| x);
        }
    "#;
    let rules = rules_of(src, Tier::Strict);
    assert_eq!(rules.iter().filter(|r| r.as_str() == "PERF015").count(), 2);
}

#[test]
fn catches_perf016_utf8_char_traps() {
    let src = r#"
        fn bad(s: &str) {
            let _v = s.chars().collect::<Vec<char>>();
            for i in 0..10 {
                let _c = s.chars().nth(i);
            }
            let _ok = s.chars().nth(0);
        }
    "#;
    let rules = rules_of(src, Tier::Strict);
    // collect::<Vec<char>>() + loop chars().nth(i) = 2; outside-loop chars().nth(0) is allowed.
    assert_eq!(rules.iter().filter(|r| r.as_str() == "PERF016").count(), 2);
}

#[test]
fn catches_perf017_allocating_case_comparison() {
    let src = r#"
        fn bad(a: &str, b: &str) -> bool {
            let c1 = a.to_lowercase() == "hello";
            let c2 = "WORLD" != b.to_ascii_uppercase();
            let c3 = a.eq_ignore_ascii_case(b);
            c1 && c2 && c3
        }
    "#;
    let rules = rules_of(src, Tier::Strict);
    assert_eq!(rules.iter().filter(|r| r.as_str() == "PERF017").count(), 2);
}

#[test]
fn catches_perf018_large_inline_always_allows_small() {
    let src = r#"
        #[inline(always)]
        fn small_ok(x: u32) -> u32 {
            x.wrapping_add(1)
        }

        #[inline(always)]
        fn too_big(mut x: u32) -> u32 {
            x += 1;
            x += 2;
            x += 3;
            x += 4;
            x += 5;
            x += 6;
            x += 7;
            x += 8;
            x += 9;
            x += 10;
            x += 11;
            x += 12;
            x += 13;
            x += 14;
            x += 15;
            x += 16;
            x += 17;
            x += 18;
            x += 19;
            x += 20;
            x += 21;
            x += 22;
            x += 23;
            x += 24;
            x += 25;
            x
        }
    "#;
    let rules = rules_of(src, Tier::Strict);
    assert_eq!(rules, vec!["PERF018"]);
}

#[test]
fn structured_expect_comment_suppresses_only_when_reason_present() {
    let src = r#"
        struct S {
            // rtcl-lint:expect(PERF001, reason = "temporary bridge during migration")
            ok: Rc<str>,
            // rtcl-lint:expect(PERF001, reason = "")
            empty_reason: Rc<str>,
            // rtcl-lint:expect(PERF001)
            no_reason: Rc<str>,
        }
    "#;
    let rules = rules_of(src, Tier::Strict);
    assert_eq!(rules.len(), 2);
}

#[test]
fn clean_arena_and_stack_code_has_zero_violations() {
    let src = r#"
        /// @hot-layout
        #[repr(C, align(64))]
        pub struct InterpHot {
            names: StringArena,
            nodes: PoolArena<Node>,
            by_name: FxHashMap<SymId, Handle<Node>>,
        }

        #[repr(C)]
        pub struct Node {
            id: SymId,
            parent: Option<Handle<Node>>,
            flags: u32,
        }

        pub fn lookup<'a>(hot: &'a InterpHot, name: &str) -> Option<&'a Node> {
            let sym = hot.names.lookup(name)?;
            let h = *hot.by_name.get(&sym)?;
            hot.nodes.get(h)
        }
    "#;
    let rules = rules_of(src, Tier::Strict);
    assert!(rules.is_empty(), "expected clean code to pass, got {rules:?}");
}

#[test]
fn baseline_ratchet_allows_existing_and_flags_regressions() {
    let initial = lint_source("a.rs", "struct A { x: Rc<str> }", Tier::Strict, false).unwrap();
    let baseline = Baseline::from_diagnostics(&initial);
    assert!(baseline.filter_regressions(&initial).is_empty());

    let regressed = lint_source(
        "a.rs",
        "struct A { x: Rc<str>, y: Rc<str> }",
        Tier::Strict,
        false,
    )
    .unwrap();
    let new_issues = baseline.filter_regressions(&regressed);
    assert_eq!(new_issues.len(), 1);
    assert_eq!(new_issues[0].rule, "PERF001");
}

#[test]
fn perf_guard_crate_itself_is_completely_clean() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("workspace root");
    let target = PathBuf::from(workspace_root).join("crates/rtcl-perf-guard/src");
    let diags = lint_paths(workspace_root, &[target], Tier::Strict, false).unwrap();
    assert!(
        diags.is_empty(),
        "rtcl-perf-guard must satisfy all strict lints with 0 violations, got: {diags:#?}"
    );
}
