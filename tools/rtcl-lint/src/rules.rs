//! AST rule visitors implementing `PERF001`..=`PERF018`.

use crate::{Diagnostic, Tier};
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{
    Attribute, BinOp, Expr, ExprBinary, ExprCall, ExprClosure, ExprForLoop, ExprLit, ExprLoop,
    ExprMacro, ExprPath, ExprWhile, GenericArgument, ItemEnum, ItemFn, ItemMod, ItemStruct, Lit,
    Meta, Path, PathArguments, Type, TypePath, TypeReference, TypeTuple, UseTree,
};

const MAP_TYPES: &[&str] = &[
    "HashMap",
    "FxHashMap",
    "FxMap",
    "FxMapK",
    "FxHashedMap",
    "BTreeMap",
    "IndexMap",
];

const SET_TYPES: &[&str] = &["HashSet", "FxHashSet", "BTreeSet", "IndexSet"];

const SMALL_SCALAR_TYPES: &[&str] = &[
    "bool",
    "char",
    "u8",
    "u16",
    "u32",
    "u64",
    "u128",
    "usize",
    "i8",
    "i16",
    "i32",
    "i64",
    "i128",
    "isize",
    "f32",
    "f64",
    "NonZeroU8",
    "NonZeroU16",
    "NonZeroU32",
    "NonZeroU64",
    "NonZeroUsize",
    "NonZeroI32",
    "NonZeroI64",
    "SymId",
    "NameId",
    "ObjId",
    "Handle",
    "Value",
    "SrcSpan",
];

const GUARDED_CLIPPY_LINTS: &[&str] = &[
    "clippy::all",
    "clippy::perf",
    "clippy::disallowed_types",
    "clippy::disallowed_methods",
    "clippy::disallowed_macros",
    "clippy::rc_buffer",
    "clippy::rc_mutex",
    "clippy::box_collection",
    "clippy::vec_box",
    "clippy::redundant_allocation",
    "clippy::large_enum_variant",
    "clippy::large_types_passed_by_value",
    "clippy::boxed_local",
    "clippy::linkedlist",
    "clippy::ptr_arg",
    "clippy::format_push_string",
    "clippy::redundant_clone",
    "clippy::trivially_copy_pass_by_ref",
    "clippy::needless_pass_by_value",
    "clippy::unnecessary_box_returns",
    "clippy::inefficient_to_string",
    "clippy::zero_sized_map_values",
    "clippy::mutex_atomic",
    "clippy::mutex_integer",
    "clippy::result_large_err",
    "clippy::assigning_clones",
    "clippy::string_add",
    "clippy::string_add_assign",
    "clippy::cloned_ref_to_slice_refs",
    "clippy::significant_drop_tightening",
    "clippy::large_include_file",
];

/// Functions longer than this many lines should not carry `#[inline(always)]`
/// (bloat risk for i-cache and wasm32 576KiB shadow stack).
const INLINE_ALWAYS_MAX_LINES: usize = 25;

pub fn check_file(
    file: &str,
    source: &str,
    ast: &syn::File,
    tier: Tier,
    include_tests: bool,
) -> Vec<Diagnostic> {
    let lines: Vec<&str> = source.lines().collect();
    let has_layout_assert = source.contains("assert_cache_line_aligned!")
        || source.contains("assert_cache_line_packed!")
        || source.contains("assert_cache_line_packed_relaxed!")
        || source.contains("size_of::<");

    let mut visitor = PerfVisitor {
        file,
        lines: &lines,
        tier,
        include_tests,
        has_layout_assert,
        in_fn_sig: false,
        loop_depth: 0,
        in_cold_err: false,
        diagnostics: Vec::new(),
    };
    visitor.visit_file(ast);
    visitor.diagnostics
}

struct PerfVisitor<'a> {
    file: &'a str,
    lines: &'a [&'a str],
    tier: Tier,
    include_tests: bool,
    has_layout_assert: bool,
    in_fn_sig: bool,
    loop_depth: usize,
    in_cold_err: bool,
    diagnostics: Vec<Diagnostic>,
}

impl<'a> PerfVisitor<'a> {
    fn is_suppressed(&self, line: usize, rule: &str) -> bool {
        let check_line = |idx: usize| -> bool {
            let Some(text) = self.lines.get(idx) else {
                return false;
            };
            let Some(pos) = text.find("rtcl-lint:expect(") else {
                return false;
            };
            let rest = &text[pos + "rtcl-lint:expect(".len()..];
            let Some(end) = rest.find(')') else {
                return false;
            };
            let inner = &rest[..end];
            // Must name the exact rule AND provide a non-empty `reason = "..."`.
            let has_rule = inner.split(',').next().is_some_and(|r| r.trim() == rule);
            let has_reason = inner.contains("reason = \"") && !inner.contains("reason = \"\"");
            has_rule && has_reason
        };

        if line == 0 {
            return false;
        }
        // Support inline comment on the same line or immediately preceding line.
        check_line(line - 1) || (line >= 2 && check_line(line - 2))
    }

    fn emit(&mut self, line: usize, rule: &str, message: impl Into<String>, help: impl Into<String>) {
        if self.is_suppressed(line, rule) {
            return;
        }
        self.diagnostics.push(Diagnostic {
            file: self.file.to_string(),
            line,
            rule: rule.to_string(),
            message: message.into(),
            help: help.into(),
        });
    }

    fn check_attrs(&mut self, attrs: &[Attribute]) {
        for attr in attrs {
            if !attr.path().is_ident("allow") {
                continue;
            }
            let tokens = match &attr.meta {
                Meta::List(list) => list.tokens.to_string(),
                _ => continue,
            };
            let normalized: String = tokens.chars().filter(|c| !c.is_whitespace()).collect();
            for guarded in GUARDED_CLIPPY_LINTS {
                if normalized.contains(guarded) {
                    self.emit(
                        attr.span().start().line,
                        "PERF011",
                        format!("bare `#[allow({guarded})]` bypasses performance lint"),
                        "replace with `#[expect(..., reason = \"...\")]` so the exception is audited and fails if stale",
                    );
                }
            }
        }
    }

    fn check_inline_always_size(
        &mut self,
        fn_name: &str,
        attrs: &[Attribute],
        body_span: proc_macro2::Span,
    ) {
        let Some(attr) = attrs.iter().find(|a| {
            a.path().is_ident("inline")
                && matches!(&a.meta, Meta::List(l) if l.tokens.to_string().trim() == "always")
        }) else {
            return;
        };
        let start = body_span.start().line;
        let end = body_span.end().line;
        let span_lines = end.saturating_sub(start) + 1;
        if span_lines > INLINE_ALWAYS_MAX_LINES {
            self.emit(
                attr.span().start().line,
                "PERF018",
                format!(
                    "`#[inline(always)]` on large function `{fn_name}` ({span_lines} lines > {INLINE_ALWAYS_MAX_LINES}) risks i-cache bloat and wasm shadow-stack overflow"
                ),
                "use plain `#[inline]` or split the hot fast-path from a `#[cold] #[inline(never)]` slow-path",
            );
        }
    }

    fn check_hot_layout_attrs(&mut self, name: &str, line: usize, attrs: &[Attribute]) {
        let mut is_hot_tagged = false;
        let mut is_exempt = false;
        let mut repr_align: Option<usize> = None;

        for attr in attrs {
            if attr.path().is_ident("doc") {
                if let Meta::NameValue(nv) = &attr.meta {
                    if let Expr::Lit(ExprLit {
                        lit: Lit::Str(s), ..
                    }) = &nv.value
                    {
                        let v = s.value();
                        if v.contains("@hot-layout") || v.contains("@cache-line") {
                            is_hot_tagged = true;
                        }
                        if v.contains("@cache-line-exempt(") {
                            is_exempt = true;
                        }
                    }
                }
            } else if attr.path().is_ident("repr") {
                if let Meta::List(list) = &attr.meta {
                    let s = list.tokens.to_string();
                    if let Some(pos) = s.find("align") {
                        let tail = &s[pos + "align".len()..];
                        let digits: String = tail
                            .chars()
                            .skip_while(|c| !c.is_ascii_digit())
                            .take_while(|c| c.is_ascii_digit())
                            .collect();
                        if let Ok(n) = digits.parse::<usize>() {
                            repr_align = Some(n);
                        }
                    }
                }
            }
        }

        if !is_hot_tagged || is_exempt {
            return;
        }

        match repr_align {
            Some(a) if a >= 64 && a % 64 == 0 => {
                // Full cache-line aligned: valid.
            }
            Some(a) if (a == 8 || a == 16 || a == 32) && self.has_layout_assert => {
                // Sub-cache-line packed (divides 64B) with explicit compile-time layout assert: valid.
            }
            Some(a) => {
                self.emit(
                    line,
                    "PERF010",
                    format!(
                        "hot type `{name}` has `#[repr(align({a}))]` which is not 64B cache-line aligned (or lacks compile-time packed assertion)"
                    ),
                    "use `#[repr(C, align(64))]` + `assert_cache_line_aligned!`, or `align(8/16/32)` + `assert_cache_line_packed!`, or document `@cache-line-exempt(reason)`",
                );
            }
            None => {
                self.emit(
                    line,
                    "PERF010",
                    format!("hot type `{name}` tagged `@hot-layout`/`@cache-line` is missing cache-line alignment `#[repr(align(64))]`"),
                    "add `#[repr(C, align(64))]` (or `#[repr(C, align(32))]` + `assert_cache_line_packed!` for half-line types like ValueInner), or `@cache-line-exempt(reason)`",
                );
            }
        }
    }

    fn inspect_type(&mut self, ty: &Type) {
        match ty {
            Type::Path(tp) => self.inspect_type_path(tp),
            Type::Reference(tr) => self.inspect_type_ref(tr),
            _ => {}
        }
    }

    fn inspect_type_ref(&mut self, tr: &TypeReference) {
        if !self.in_fn_sig {
            return;
        }
        let Type::Path(inner) = tr.elem.as_ref() else {
            return;
        };
        let Some(ident) = last_ident(&inner.path) else {
            return;
        };
        if matches!(ident.as_str(), "Rc" | "Arc" | "Box" | "String" | "Vec") {
            let line = tr.span().start().line;
            self.emit(
                line,
                "PERF009",
                format!("function signature passes reference to heap container `&{ident}`"),
                match ident.as_str() {
                    "String" => "take `&str` (or 4-byte `rtcl_perf_guard::SymId` backed by `rtcl_perf_guard::StringArena`) instead of `&String`",
                    "Vec" => "take `&[T]` instead of `&Vec<T>`",
                    _ => "take `&T` / `&str` / `&[T]` (or `rtcl_perf_guard::SymId` from `rtcl_perf_guard::StringArena` for strings) instead of `&Rc<T>` / `&Arc<T>` / `&Box<T>`",
                },
            );
        }
    }

    fn inspect_type_path(&mut self, tp: &TypePath) {
        let Some(seg) = tp.path.segments.last() else {
            return;
        };
        let outer = seg.ident.to_string();
        let line = tp.span().start().line;

        // PERF007: explicit std::collections::{HashMap, HashSet, LinkedList}
        if is_std_collections_path(&tp.path) {
            if matches!(outer.as_str(), "HashMap" | "HashSet") && self.tier == Tier::Strict {
                self.emit(
                    line,
                    "PERF007",
                    format!("`std::collections::{outer}` uses slow SipHash 1-3"),
                    "use `FxHashMap`/`FxHashSet` or `hashbrown` with a fast hasher",
                );
            } else if outer == "LinkedList" {
                self.emit(
                    line,
                    "PERF007",
                    "`std::collections::LinkedList` causes pointer-chasing cache misses",
                    "use `Vec`, `VecDeque`, `SmallVec`, or `PoolArena`",
                );
            }
        }

        let PathArguments::AngleBracketed(args) = &seg.arguments else {
            return;
        };
        let type_args: Vec<&Type> = args
            .args
            .iter()
            .filter_map(|a| match a {
                GenericArgument::Type(t) => Some(t),
                _ => None,
            })
            .collect();

        if type_args.is_empty() {
            return;
        }

        // PERF001 / PERF002 / PERF003: Rc<...> / Arc<...>
        if outer == "Rc" || outer == "Arc" {
            if let Some(inner_name) = first_type_ident(type_args[0]) {
                match inner_name.as_str() {
                    "str" | "String" => {
                        self.emit(
                            line,
                            "PERF001",
                            format!("`{outer}<{inner_name}>` is never recommended: wastes 16B fat-ptr + per-string heap alloc + refcount traffic"),
                            "recommended: use `rtcl_perf_guard::StringArena` + 4-byte `rtcl_perf_guard::SymId` (single contiguous buffer, O(1) u32 eq, freed on Drop), or borrow `&str`",
                        );
                    }
                    "Vec" | "Box" => {
                        self.emit(
                            line,
                            "PERF002",
                            format!("`{outer}<{inner_name}<...>>` creates double heap indirection"),
                            "use `Rc<[T]>` / `Box<[T]>` or a contiguous Arena slice `(off: u32, len: u32)`",
                        );
                    }
                    "RefCell" | "Mutex" | "RwLock" if self.tier == Tier::Strict => {
                        self.emit(
                            line,
                            "PERF003",
                            format!("`{outer}<{inner_name}<...>>` adds runtime borrow/lock overhead and heap indirection in strict VM/host code"),
                            "keep ownership in the parent struct or use `rtcl_perf_guard::PoolArena<T>` + 4-byte `Handle<T>`",
                        );
                    }
                    _ => {}
                }
            }
        }

        // PERF002 / PERF005: Box<...>
        if outer == "Box" {
            if let Some(inner_name) = first_type_ident(type_args[0]) {
                if inner_name == "Vec" || inner_name == "String" {
                    let hint = if inner_name == "String" {
                        "recommended: use `rtcl_perf_guard::StringArena` + 4-byte `SymId`, or `String` / `&str` directly"
                    } else {
                        "use `Vec<T>` / `Box<[T]>` directly"
                    };
                    self.emit(
                        line,
                        "PERF002",
                        format!("`Box<{inner_name}>` creates needless double heap indirection"),
                        hint,
                    );
                }
            }
            if self.tier == Tier::Strict && is_small_stack_type(type_args[0]) {
                self.emit(
                    line,
                    "PERF005",
                    "`Box<SmallType>` heap-allocates a small scalar/handle object",
                    "store small data objects directly on the stack or inline in structs (<= 64B)",
                );
            }
        }

        // PERF004: Vec<Box<T>> / Vec<Rc<T>> / Vec<Arc<T>>
        if outer == "Vec" && self.tier == Tier::Strict {
            if let Some(inner_name) = first_type_ident(type_args[0]) {
                if matches!(inner_name.as_str(), "Box" | "Rc" | "Arc") && !is_dyn_trait_wrapper(type_args[0]) {
                    self.emit(
                        line,
                        "PERF004",
                        format!("`Vec<{inner_name}<T>>` scatters bulk objects across individual heap allocations"),
                        "store bulk small objects contiguously in `Vec<T>`, `DenseArena<T>`, or `PoolArena<T>` + 4-byte `Handle<T>`",
                    );
                }
            }
        }

        // PERF004: SmallVec<[Box<T>; N]> / SmallVec<[Rc<T>; N]>
        if outer == "SmallVec" && self.tier == Tier::Strict {
            if let Type::Array(arr) = type_args[0] {
                if let Some(inner_name) = first_type_ident(&arr.elem) {
                    if matches!(inner_name.as_str(), "Box" | "Rc" | "Arc")
                        && !is_dyn_trait_wrapper(&arr.elem)
                    {
                        self.emit(
                            line,
                            "PERF004",
                            format!("`SmallVec<[{inner_name}<T>; N]>` still heap-allocates every element"),
                            "store elements inline `SmallVec<[T; N]>` or in an `Arena<T>` using 4-byte `Handle<T>`",
                        );
                    }
                }
            }
        }

        // PERF006 & PERF004 on Map types
        if MAP_TYPES.contains(&outer.as_str()) && self.tier == Tier::Strict {
            if let Some(key_ident) = first_type_ident(type_args[0]) {
                if key_ident == "String" {
                    self.emit(
                        line,
                        "PERF006",
                        format!("`{outer}<String, _>` allocates a heap String per key and hashes bytes on lookup"),
                        "recommended: intern keys in `rtcl_perf_guard::StringArena` and key the map by 4-byte `rtcl_perf_guard::SymId`",
                    );
                }
            }
            if type_args.len() >= 2 {
                if let Some(val_ident) = first_type_ident(type_args[1]) {
                    if matches!(val_ident.as_str(), "Box" | "Rc" | "Arc")
                        && !is_dyn_trait_wrapper(type_args[1])
                    {
                        self.emit(
                            line,
                            "PERF004",
                            format!("`{outer}<_, {val_ident}<V>>` scatters map values across per-entry heap allocations"),
                            "store values in `rtcl_perf_guard::PoolArena<V>` and map keys to 4-byte `Handle<V>` (or inline `V`)",
                        );
                    }
                }
            }
        }

        // PERF006 on Set types
        if SET_TYPES.contains(&outer.as_str()) && self.tier == Tier::Strict {
            if let Some(key_ident) = first_type_ident(type_args[0]) {
                if key_ident == "String" {
                    self.emit(
                        line,
                        "PERF006",
                        format!("`{outer}<String>` allocates a heap String per entry"),
                        "recommended: intern names in `rtcl_perf_guard::StringArena` and store 4-byte `rtcl_perf_guard::SymId` (`FxHashSet<SymId>`)",
                    );
                }
            }
        }
    }

    fn inspect_use_tree(&mut self, prefix: &[String], tree: &UseTree) {
        match tree {
            UseTree::Path(p) => {
                let mut next = prefix.to_vec();
                next.push(p.ident.to_string());
                self.inspect_use_tree(&next, &p.tree);
            }
            UseTree::Name(n) => {
                let name = n.ident.to_string();
                self.check_import(prefix, &name, n.span().start().line);
            }
            UseTree::Rename(r) => {
                let name = r.ident.to_string();
                self.check_import(prefix, &name, r.span().start().line);
            }
            UseTree::Group(g) => {
                for item in &g.items {
                    self.inspect_use_tree(prefix, item);
                }
            }
            UseTree::Glob(_) => {}
        }
    }

    fn check_import(&mut self, prefix: &[String], name: &str, line: usize) {
        let is_std_collections = prefix.len() >= 2
            && prefix[prefix.len() - 2] == "std"
            && prefix[prefix.len() - 1] == "collections";
        if !is_std_collections {
            return;
        }
        if matches!(name, "HashMap" | "HashSet") && self.tier == Tier::Strict {
            self.emit(
                line,
                "PERF007",
                format!("importing `std::collections::{name}` brings in slow SipHash 1-3"),
                "use `FxHashMap`/`FxHashSet` or `hashbrown` with a fast hasher",
            );
        } else if name == "LinkedList" {
            self.emit(
                line,
                "PERF007",
                "importing `std::collections::LinkedList` encourages cache-hostile linked lists",
                "use `Vec`, `VecDeque`, `SmallVec`, or `PoolArena`",
            );
        }
    }
}

impl<'ast, 'a> Visit<'ast> for PerfVisitor<'a> {
    fn visit_item_mod(&mut self, node: &'ast ItemMod) {
        if !self.include_tests && is_cfg_test(&node.attrs) {
            return;
        }
        self.check_attrs(&node.attrs);
        visit::visit_item_mod(self, node);
    }

    fn visit_item_fn(&mut self, node: &'ast ItemFn) {
        if !self.include_tests && (is_cfg_test(&node.attrs) || is_test_fn(&node.attrs)) {
            return;
        }
        self.check_attrs(&node.attrs);
        self.check_inline_always_size(&node.sig.ident.to_string(), &node.attrs, node.block.span());
        let prev_cold = self.in_cold_err;
        if is_cold_attr(&node.attrs) {
            self.in_cold_err = true;
        }
        self.in_fn_sig = true;
        visit::visit_signature(self, &node.sig);
        self.in_fn_sig = false;
        visit::visit_block(self, &node.block);
        self.in_cold_err = prev_cold;
    }

    fn visit_impl_item_fn(&mut self, node: &'ast syn::ImplItemFn) {
        if !self.include_tests && (is_cfg_test(&node.attrs) || is_test_fn(&node.attrs)) {
            return;
        }
        self.check_attrs(&node.attrs);
        self.check_inline_always_size(&node.sig.ident.to_string(), &node.attrs, node.block.span());
        let prev_cold = self.in_cold_err;
        if is_cold_attr(&node.attrs) {
            self.in_cold_err = true;
        }
        self.in_fn_sig = true;
        visit::visit_signature(self, &node.sig);
        self.in_fn_sig = false;
        visit::visit_block(self, &node.block);
        self.in_cold_err = prev_cold;
    }

    fn visit_item_struct(&mut self, node: &'ast ItemStruct) {
        if !self.include_tests && is_cfg_test(&node.attrs) {
            return;
        }
        self.check_attrs(&node.attrs);
        self.check_hot_layout_attrs(&node.ident.to_string(), node.ident.span().start().line, &node.attrs);
        visit::visit_item_struct(self, node);
    }

    fn visit_item_enum(&mut self, node: &'ast ItemEnum) {
        if !self.include_tests && is_cfg_test(&node.attrs) {
            return;
        }
        self.check_attrs(&node.attrs);
        self.check_hot_layout_attrs(&node.ident.to_string(), node.ident.span().start().line, &node.attrs);
        visit::visit_item_enum(self, node);
    }

    fn visit_item_use(&mut self, node: &'ast syn::ItemUse) {
        if !self.include_tests && is_cfg_test(&node.attrs) {
            return;
        }
        self.check_attrs(&node.attrs);
        self.inspect_use_tree(&[], &node.tree);
        visit::visit_item_use(self, node);
    }

    fn visit_type(&mut self, node: &'ast Type) {
        self.inspect_type(node);
        visit::visit_type(self, node);
    }

    fn visit_expr_for_loop(&mut self, node: &'ast ExprForLoop) {
        visit::visit_expr(self, &node.expr);
        self.loop_depth += 1;
        visit::visit_block(self, &node.body);
        self.loop_depth -= 1;
    }

    fn visit_expr_while(&mut self, node: &'ast ExprWhile) {
        self.loop_depth += 1;
        visit::visit_expr(self, &node.cond);
        visit::visit_block(self, &node.body);
        self.loop_depth -= 1;
    }

    fn visit_expr_loop(&mut self, node: &'ast ExprLoop) {
        self.loop_depth += 1;
        visit::visit_block(self, &node.body);
        self.loop_depth -= 1;
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        if self.loop_depth > 0 {
            if let Some(mac_name) = last_ident(&mac.path) {
                let line = mac.path.span().start().line;
                match mac_name.as_str() {
                    "println" | "print" | "eprintln" | "eprint" => {
                        self.emit(
                            line,
                            "PERF012",
                            format!("`{mac_name}!` inside a loop acquires the global stdio lock on every iteration"),
                            "lock stdout/stderr once before the loop (`let mut out = BufWriter::new(io::stdout().lock());`) and use `writeln!(out, ...)`",
                        );
                    }
                    "format" if self.tier == Tier::Strict && !self.in_cold_err => {
                        self.emit(
                            line,
                            "PERF012",
                            "`format!` inside a hot loop allocates a fresh heap `String` on every iteration",
                            "hoist a reusable `String` buffer outside the loop (`buf.clear(); write!(buf, ...)`) or mark the cold error path `#[cold]`",
                        );
                    }
                    _ => {}
                }
            }
        }
        visit::visit_macro(self, mac);
    }

    fn visit_expr_call(&mut self, node: &'ast ExprCall) {
        let mut enters_cold_err = false;
        if let Expr::Path(ExprPath { path, .. }) = node.func.as_ref() {
            let segs: Vec<String> = path.segments.iter().map(|s| s.ident.to_string()).collect();
            let line = path.span().start().line;
            if let Some(last) = segs.last() {
                if last == "Err" || (segs.len() >= 2 && segs[segs.len() - 2] == "Error") {
                    enters_cold_err = true;
                }
            }
            let tail2 = if segs.len() >= 2 {
                Some((segs[segs.len() - 2].as_str(), segs[segs.len() - 1].as_str()))
            } else {
                None
            };

            if let Some((ty_name, fn_name)) = tail2 {
                // PERF008: Box::leak / Vec::leak / String::leak / mem::forget
                if (matches!(ty_name, "Box" | "Vec" | "String") && fn_name == "leak")
                    || (ty_name == "mem" && fn_name == "forget" && self.tier == Tier::Strict)
                {
                    self.emit(
                        line,
                        "PERF008",
                        format!("`{ty_name}::{fn_name}` permanently leaks memory across Interp/WASM lifetimes"),
                        "recommended: store strings in `rtcl_perf_guard::StringArena` (4-byte `SymId`) or objects in `rtcl_perf_guard::PoolArena` — freed on `Drop`",
                    );
                }

                // PERF005: Box::new(<literal>)
                if ty_name == "Box"
                    && fn_name == "new"
                    && self.tier == Tier::Strict
                    && node.args.len() == 1
                    && matches!(node.args.first(), Some(Expr::Lit(_)))
                {
                    self.emit(
                        line,
                        "PERF005",
                        "`Box::new(<literal>)` heap-allocates a tiny scalar value",
                        "keep small values directly on the stack instead of boxing",
                    );
                }

                // PERF012: Regex compilation inside loops
                if self.loop_depth > 0
                    && matches!(ty_name, "Regex" | "RegexBuilder" | "RegexSet")
                    && fn_name == "new"
                {
                    self.emit(
                        line,
                        "PERF012",
                        format!("`{ty_name}::new` inside a loop recompiles the regex on every iteration"),
                        "compile the regex once outside the loop (or cache with `OnceLock` / compiled cache)",
                    );
                }
            }
        }
        let prev_cold = self.in_cold_err;
        if enters_cold_err {
            self.in_cold_err = true;
        }
        visit::visit_expr_call(self, node);
        self.in_cold_err = prev_cold;
    }

    fn visit_expr_method_call(&mut self, node: &'ast syn::ExprMethodCall) {
        let method = node.method.to_string();
        let line = node.method.span().start().line;

        // PERF008: `.leak()` on String/Vec/Box
        if method == "leak" && node.args.is_empty() {
            self.emit(
                line,
                "PERF008",
                "`.leak()` permanently leaks heap memory across Interp/WASM lifetimes",
                "recommended: store strings in `rtcl_perf_guard::StringArena` (4-byte `SymId`) or objects in `rtcl_perf_guard::{DenseArena, PoolArena}` — freed on `Drop`",
            );
        }

        // PERF013: Throwaway String allocation solely for map/set lookup
        if matches!(
            method.as_str(),
            "get" | "get_mut" | "contains_key" | "remove" | "remove_entry" | "get_key_value" | "contains"
        ) && node.args.len() == 1
        {
            if let Some(arg) = node.args.first() {
                if is_throwaway_string_alloc(arg) {
                    self.emit(
                        line,
                        "PERF013",
                        format!("`.{method}(...)` allocates a temporary heap `String` solely for lookup"),
                        "pass `&str` directly via `Borrow<str>`, or look up via `rtcl_perf_guard::StringArena::lookup(&str) -> Option<SymId>`",
                    );
                }
            }
        }

        // PERF014: O(N) front shift via Vec::remove(0) (bare 0, never map.remove(&0))
        if method == "remove" && node.args.len() == 1 {
            if let Some(arg) = node.args.first() {
                if is_bare_zero_lit(arg) {
                    self.emit(
                        line,
                        "PERF014",
                        "`.remove(0)` shifts all remaining elements (O(N) memmove; O(N^2) in loops)",
                        "use `VecDeque::pop_front()`, `swap_remove(0)` when order does not matter, or reverse + `pop()`",
                    );
                }
            }
        }

        // PERF015: Allocating key extractor inside sort_by_key / sort_unstable_by_key
        if matches!(method.as_str(), "sort_by_key" | "sort_unstable_by_key") && node.args.len() == 1 {
            if let Some(Expr::Closure(closure)) = node.args.first() {
                if closure_allocates_key(closure) {
                    self.emit(
                        line,
                        "PERF015",
                        format!("`.{method}(|...| ...)` allocates a key on every comparison (O(N log N) allocations)"),
                        "use `.sort_by_cached_key(...)` (O(N)) or zero-allocation `.sort_unstable_by(|a, b| ...)`",
                    );
                }
            }
        }

        // PERF016: UTF-8 char traps — `.chars().collect::<Vec<char>>()` & loop `.chars().nth(...)`
        if method == "collect" && is_chars_call(&node.receiver) && turbofish_is_vec_char(node) {
            self.emit(
                line,
                "PERF016",
                "`.chars().collect::<Vec<char>>()` allocates 4 bytes per char on the heap (4x UTF-8 bloat)",
                "iterate `&str` directly via `.bytes()`, `.chars()`, or `.char_indices()` without materializing `Vec<char>`",
            );
        }
        if self.loop_depth > 0 && method == "nth" && is_chars_call(&node.receiver) {
            self.emit(
                line,
                "PERF016",
                "`.chars().nth(...)` inside a loop rescans UTF-8 from byte 0 every iteration (O(N^2))",
                "advance a single `.chars()` / `.char_indices()` iterator outside the loop, or index ASCII bytes directly",
            );
        }

        visit::visit_expr_method_call(self, node);
    }

    fn visit_expr_binary(&mut self, node: &'ast ExprBinary) {
        // PERF017: Allocating case conversion solely for equality comparison
        if matches!(node.op, BinOp::Eq(_) | BinOp::Ne(_)) {
            if let Some(m) = case_alloc_method(&node.left).or_else(|| case_alloc_method(&node.right))
            {
                self.emit(
                    node.op.span().start().line,
                    "PERF017",
                    format!("`.{m}()` allocates a heap `String` solely for an equality comparison"),
                    "use zero-allocation `.eq_ignore_ascii_case(...)` for ASCII comparisons, or normalize once before comparing",
                );
            }
        }
        visit::visit_expr_binary(self, node);
    }
}

fn last_ident(path: &Path) -> Option<String> {
    path.segments.last().map(|s| s.ident.to_string())
}

fn first_type_ident(ty: &Type) -> Option<String> {
    match ty {
        Type::Path(tp) => last_ident(&tp.path),
        _ => None,
    }
}

fn is_std_collections_path(path: &Path) -> bool {
    let segs: Vec<String> = path.segments.iter().map(|s| s.ident.to_string()).collect();
    segs.len() >= 3 && segs[segs.len() - 3] == "std" && segs[segs.len() - 2] == "collections"
}

fn is_dyn_trait_wrapper(ty: &Type) -> bool {
    let Type::Path(tp) = ty else {
        return false;
    };
    let Some(seg) = tp.path.segments.last() else {
        return false;
    };
    let PathArguments::AngleBracketed(args) = &seg.arguments else {
        return false;
    };
    args.args.iter().any(|arg| {
        matches!(
            arg,
            GenericArgument::Type(Type::TraitObject(_))
        )
    })
}

fn is_small_stack_type(ty: &Type) -> bool {
    match ty {
        Type::Path(tp) => {
            let Some(seg) = tp.path.segments.last() else {
                return false;
            };
            let name = seg.ident.to_string();
            if SMALL_SCALAR_TYPES.contains(&name.as_str()) {
                return true;
            }
            if name == "Option" {
                if let PathArguments::AngleBracketed(args) = &seg.arguments {
                    if let Some(GenericArgument::Type(inner)) = args.args.first() {
                        return is_small_stack_type(inner);
                    }
                }
            }
            false
        }
        Type::Tuple(TypeTuple { elems, .. }) => {
            elems.len() <= 4 && elems.iter().all(is_small_stack_type)
        }
        _ => false,
    }
}

fn is_cfg_test(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        if !attr.path().is_ident("cfg") {
            return false;
        }
        match &attr.meta {
            Meta::List(list) => list.tokens.to_string().trim() == "test",
            _ => false,
        }
    })
}

fn is_test_fn(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path()
            .segments
            .last()
            .is_some_and(|s| s.ident == "test")
    })
}

fn is_cold_attr(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| attr.path().is_ident("cold"))
}

fn unwrap_ref_and_paren(mut expr: &Expr) -> &Expr {
    loop {
        match expr {
            Expr::Reference(r) => expr = &r.expr,
            Expr::Paren(p) => expr = &p.expr,
            Expr::Group(g) => expr = &g.expr,
            _ => return expr,
        }
    }
}

fn is_throwaway_string_alloc(arg: &Expr) -> bool {
    match unwrap_ref_and_paren(arg) {
        Expr::MethodCall(mc) => {
            let m = mc.method.to_string();
            matches!(m.as_str(), "to_string" | "to_owned") && mc.args.is_empty()
        }
        Expr::Macro(m) => last_ident(&m.mac.path).is_some_and(|n| n == "format"),
        Expr::Call(call) => {
            if let Expr::Path(ExprPath { path, .. }) = call.func.as_ref() {
                let segs: Vec<String> = path.segments.iter().map(|s| s.ident.to_string()).collect();
                segs.len() >= 2
                    && segs[segs.len() - 2] == "String"
                    && segs[segs.len() - 1] == "from"
            } else {
                false
            }
        }
        _ => false,
    }
}

fn is_bare_zero_lit(arg: &Expr) -> bool {
    matches!(
        arg,
        Expr::Lit(ExprLit {
            lit: Lit::Int(i),
            ..
        }) if i.base10_digits() == "0"
    )
}

fn closure_allocates_key(closure: &ExprClosure) -> bool {
    struct KeyAllocFinder {
        found: bool,
    }
    impl<'ast> Visit<'ast> for KeyAllocFinder {
        fn visit_expr_method_call(&mut self, node: &'ast syn::ExprMethodCall) {
            if matches!(
                node.method.to_string().as_str(),
                "to_string" | "to_owned" | "clone"
            ) {
                self.found = true;
                return;
            }
            visit::visit_expr_method_call(self, node);
        }
        fn visit_expr_macro(&mut self, node: &'ast ExprMacro) {
            if last_ident(&node.mac.path).is_some_and(|n| n == "format") {
                self.found = true;
                return;
            }
            visit::visit_expr_macro(self, node);
        }
    }
    let mut finder = KeyAllocFinder { found: false };
    finder.visit_expr(&closure.body);
    finder.found
}

fn is_chars_call(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::MethodCall(mc) if mc.method == "chars" && mc.args.is_empty()
    )
}

fn turbofish_is_vec_char(mc: &syn::ExprMethodCall) -> bool {
    let Some(tf) = &mc.turbofish else {
        return false;
    };
    tf.args.iter().any(|arg| {
        if let GenericArgument::Type(Type::Path(tp)) = arg {
            let Some(seg) = tp.path.segments.last() else {
                return false;
            };
            if seg.ident != "Vec" {
                return false;
            }
            if let PathArguments::AngleBracketed(inner) = &seg.arguments {
                return inner.args.iter().any(|ia| {
                    matches!(
                        ia,
                        GenericArgument::Type(t)
                            if first_type_ident(t).is_some_and(|n| n == "char")
                    )
                });
            }
        }
        false
    })
}

fn case_alloc_method(expr: &Expr) -> Option<&'static str> {
    let Expr::MethodCall(mc) = unwrap_ref_and_paren(expr) else {
        return None;
    };
    if !mc.args.is_empty() {
        return None;
    }
    match mc.method.to_string().as_str() {
        "to_lowercase" => Some("to_lowercase"),
        "to_ascii_lowercase" => Some("to_ascii_lowercase"),
        "to_uppercase" => Some("to_uppercase"),
        "to_ascii_uppercase" => Some("to_ascii_uppercase"),
        _ => None,
    }
}
