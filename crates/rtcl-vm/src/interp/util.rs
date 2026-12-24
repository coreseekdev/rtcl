//! Utility functions shared across the interpreter.

use crate::types::ref_methods;

/// Split `name(index)` into `(name, index)`.
pub fn split_array_ref(name: &str) -> Option<(&str, &str)> {
    let p = find_paren(name)?;
    let e = name.rfind(')')?;
    (e > p).then(|| (&name[..p], &name[p + 1..e]))
}
/// Byte offset of the first `(` in `name`.
#[inline]
pub fn find_paren(name: &str) -> Option<usize> {
    let b = name.as_bytes();
    if b.len() <= 16 {
        b.iter().position(|&c| c == b'(')
    } else {
        name.find('(')
    }
}
/// `name` without its array-element suffix (`a(x)` → `a`).
#[inline]
pub fn strip_paren(name: &str) -> &str {
    find_paren(name).map_or(name, |i| &name[..i])
}

/// Stack-buffered two-part `&str` concatenation for zero-allocation map/set lookups.
/// Uses a 64-byte stack buffer for common short keys and falls back to `String` only
/// when `a.len() + b.len() > 64`.
#[inline]
pub fn with_joined_str<R>(a: &str, b: &str, f: impl FnOnce(&str) -> R) -> R {
    let total = a.len() + b.len();
    if total <= 64 {
        let mut buf = [0u8; 64];
        buf[..a.len()].copy_from_slice(a.as_bytes());
        buf[a.len()..total].copy_from_slice(b.as_bytes());
        // SAFETY: concatenating two valid UTF-8 `&str` slices always yields valid UTF-8.
        let s = unsafe { std::str::from_utf8_unchecked(&buf[..total]) };
        f(s)
    } else {
        let mut s = String::with_capacity(total);
        s.push_str(a);
        s.push_str(b);
        f(&s)
    }
}

/// Variable enumeration lists variable names, not array elements.
pub fn is_array_element_name(name: &str) -> bool {
    name.rsplit("::")
        .next()
        .is_some_and(|last| last.contains('('))
}
/// Does `name` contain a `::` namespace separator?
#[inline]
pub fn has_ns_sep(name: &str) -> bool {
    // Fused single pass over the prefix before the first '(' (what
    // `strip_paren(name)` keeps): no separate find_paren scan and no
    // windows iterator overhead on the per-variable-access hot path.
    let b = name.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'(' {
            return false;
        }
        if b[i] == b':' && i + 1 < b.len() && b[i + 1] == b':' {
            return true;
        }
        i += 1;
    }
    false
}
/// Leaf name after the last `::` separator.  Byte scan instead of
/// `rsplit("::")`: the builtin ensemble count hook runs on every
/// `dict`/`string`/`info` subcommand dispatch (short unqualified names).
#[inline]
pub fn ns_leaf(name: &str) -> &str {
    let b = name.as_bytes();
    let mut i = b.len();
    while i >= 2 {
        i -= 1;
        if b[i - 1] == b':' && b[i] == b':' {
            return &name[i + 1..];
        }
    }
    name
}

/// Full-name `::` probe for command names.
#[inline]
pub fn has_double_colon(name: &str) -> bool {
    name.as_bytes().windows(2).any(|w| w == b"::")
}
/// Byte offset of the LAST `::` in `name`.
#[inline]
pub fn rfind_ns_sep(name: &str) -> Option<usize> {
    name.as_bytes().windows(2).rposition(|w| w == b"::")
}

/// Glob pattern matching, a faithful port of tclsh's `TclUniCharMatch`
/// (tclUtf.c): `*`, `?`, `\` escapes outside brackets, and `[...]` classes
/// where `]` at any member position fails, `-` always starts a range, ranges
/// match symmetrically, and backslash is not special inside classes.
macro_rules! glob_helper {
    ($name:ident, $ty:ty, $star:pat, $q:pat, $lb:pat, $rb:pat, $dash:pat, $bs:pat) => {
        fn $name(p: &[$ty], mut pi: usize, t: &[$ty], mut ti: usize) -> bool {
            loop {
                if pi == p.len() {
                    return ti == t.len();
                }
                let c = p[pi];
                if ti == t.len() && !matches!(c, $star) {
                    return false;
                }
                match c {
                    $star => {
                        pi += 1;
                        while pi < p.len() && matches!(p[pi], $star) {
                            pi += 1;
                        }
                        if pi == p.len() {
                            return true;
                        }
                        return (ti..=t.len()).any(|k| $name(p, pi, t, k));
                    }
                    $q => {
                        pi += 1;
                        ti += 1;
                    }
                    $lb => {
                        let ch1 = t[ti];
                        ti += 1;
                        pi += 1;
                        loop {
                            if pi >= p.len() || matches!(p[pi], $rb) {
                                return false;
                            }
                            let start = p[pi];
                            pi += 1;
                            let end = if pi < p.len() && matches!(p[pi], $dash) {
                                pi += 1;
                                let Some(&e) = p.get(pi) else { return false };
                                pi += 1;
                                Some(e)
                            } else {
                                None
                            };
                            let hit = end.map_or(start == ch1, |end| {
                                (start <= ch1 && ch1 <= end) || (end <= ch1 && ch1 <= start)
                            });
                            if hit {
                                break;
                            }
                        }
                        while pi < p.len() && !matches!(p[pi], $rb) {
                            pi += 1;
                        }
                        if pi < p.len() {
                            pi += 1;
                        }
                    }
                    $bs => {
                        pi += 1;
                        if pi == p.len() || p[pi] != t[ti] {
                            return false;
                        }
                        pi += 1;
                        ti += 1;
                    }
                    _ => {
                        if p[pi] != t[ti] {
                            return false;
                        }
                        pi += 1;
                        ti += 1;
                    }
                }
            }
        }
    };
}
/// Glob pattern matching, a faithful port of tclsh's `TclUniCharMatch`
/// (tclUtf.c): `*`, `?`, `\` escapes outside brackets, and `[...]` classes
/// where `]` at any member position fails, `-` always starts a range, ranges
/// match symmetrically, and backslash is not special inside classes.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    if !pattern
        .bytes()
        .any(|c| matches!(c, b'*' | b'?' | b'[' | b'\\'))
    {
        return pattern == text;
    }
    if pattern.is_ascii() && text.is_ascii() {
        return glob_match_bytes(pattern.as_bytes(), text.as_bytes());
    }
    let (p, t): (Vec<char>, Vec<char>) = (pattern.chars().collect(), text.chars().collect());
    glob_chars_helper(&p, 0, &t, 0)
}

glob_helper!(glob_chars_helper, char, '*', '?', '[', ']', '-', '\\');
glob_helper!(glob_bytes_helper, u8, b'*', b'?', b'[', b']', b'-', b'\\');

// Byte-wise glob matcher for pure-ASCII pattern/text (UTF-8 bytes equal
// code points and their order matches `char` order there).
fn glob_match_bytes(p: &[u8], t: &[u8]) -> bool {
    glob_bytes_helper(p, 0, t, 0)
}

/// Borrowed word source spans of the command currently dispatching: a raw
/// slice into the owning unit's/AST's `word_srcs` vector.
///
/// The interpreter used to hold an `Rc<[SrcSpan]>` and clone it on
/// every `BeginCmd` — refcount traffic on the hottest path in the VM even
/// though the spans are immutable for their owner's lifetime.  Every
/// reader (`Interp::cur_cmd_word_srcs` consumers: the word-span readers
/// and the `foreach`/`lmap` inline-shape gate) runs while the owning
/// unit/AST is borrowed on the stack: `exec_bytecode` holds the unit for
/// its whole run, a tree-walk `eval_command` holds its `ScriptUnit`, and
/// the save/restore around nested evaluation copies the pointer pair.
///
/// SAFETY contract: the pointer is dereferenced *only* by those readers,
/// each of which runs inside an active command of the owning unit; the
/// pair may outlive the owner as a stale value but must never be read
/// then (every read site sits in an active command's evaluation).
#[derive(Clone, Copy)]
pub struct WordSrcs {
    ptr: *const rtcl_parser::SrcSpan,
    len: usize,
}

impl WordSrcs {
    /// The empty slice (no owner) — the value every unit entry swaps in.
    #[inline]
    pub fn empty() -> Self {
        Self::from_slice(&[])
    }
    /// Borrow `spans`; the caller guarantees the backing allocation outlives
    /// every read of the result (see the type's contract).
    #[inline]
    pub fn from_slice(spans: &[rtcl_parser::SrcSpan]) -> Self {
        Self {
            ptr: spans.as_ptr(),
            len: spans.len(),
        }
    }
    ref_methods! {
        /// 词序切片：跳过前 `skip` 个词（借种契约同 [`Self::from_slice`]——
        /// 同属主的后续词）。def 多词形重分派用（oo-22.7/8 机制映射：
        /// tclOODefineCmds.c MagicDefinitionInvoke 的 TclInitRewriteEnsemble
        /// 词位携带律——def 词保持**外层命令**的字面量词位）。
        #[inline]
        pub fn offset_skip(s, skip: usize) -> Self {
            if skip == 0 {
                return *s;
            }
            if skip >= s.len {
                return Self::empty();
            }
            Self {
                ptr: unsafe { s.ptr.add(skip) },
                len: s.len - skip,
            }
        }
    }
}

impl core::ops::Deref for WordSrcs {
    type Target = [rtcl_parser::SrcSpan];
    ref_methods! {
        #[inline]
        fn deref(s) -> &[rtcl_parser::SrcSpan] {
            if s.len == 0 {
                return &[];
            }
            unsafe { core::slice::from_raw_parts(s.ptr, s.len) }
        }
    }
}
