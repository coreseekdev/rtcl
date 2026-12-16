//! Utility functions shared across the interpreter.

/// Split `name(index)` into `(name, index)`.
pub(crate) fn split_array_ref(name: &str) -> Option<(&str, &str)> {
    let paren = find_paren(name)?;
    let end_paren = name.rfind(')')?;
    if end_paren > paren {
        Some((&name[..paren], &name[paren + 1..end_paren]))
    } else {
        None
    }
}

/// Byte offset of the first `(` in `name`.  Every variable read/write and
/// every link install asks this of a short name ("i", "n", "acc" — the
/// element form is rare); `str::find`'s memchr setup dominated the leaf
/// samples for them, so short names take a byte loop.
#[inline]
pub(crate) fn find_paren(name: &str) -> Option<usize> {
    let b = name.as_bytes();
    if b.len() <= 16 {
        for (i, &c) in b.iter().enumerate() {
            if c == b'(' {
                return Some(i);
            }
        }
        None
    } else {
        name.find('(')
    }
}

/// `name` without its array-element suffix (`a(x)` → `a`).
#[inline]
pub(crate) fn strip_paren(name: &str) -> &str {
    match find_paren(name) {
        Some(i) => &name[..i],
        None => name,
    }
}

/// Stack-buffered two-part `&str` concatenation for zero-allocation map/set lookups.
/// Uses a 64-byte stack buffer for common short keys and falls back to `String` only
/// when `a.len() + b.len() > 64`.
#[inline]
pub(crate) fn with_joined_str<R>(a: &str, b: &str, f: impl FnOnce(&str) -> R) -> R {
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

/// Variable enumeration (`info vars/globals/locals`) lists variable names,
/// not array elements: `set a(1) x` reports only `a` (tclsh 8.6.17).
pub(crate) fn is_array_element_name(name: &str) -> bool {
    name.rsplit("::")
        .next()
        .map(|last| last.contains('('))
        .unwrap_or(false)
}

/// Does `name` contain a `::` namespace separator?  The variable and
/// dispatch fast paths ask this about every short name ("n", "acc",
/// "fib"); a two-byte window scan avoids `str::contains`' substring
/// searcher setup (StrSearcher::new was several percent of the fib
/// profile — the needle is two bytes and the haystacks are 1-4).
#[inline]
pub(crate) fn has_ns_sep(name: &str) -> bool {
    // 数组元素形只对 **base** 做 `::` 判定——index 是不透明键
    // （`a(::x::y)` 的下标含 `::` 不是 ns 限定名；tclsh 语义）。此前
    // 全串判定使 `set a(::x::y)` 写读两侧分类不一致（读 miss =
    // real auto_load 的 `info exists auto_index(::tcl::tm::path)`
    // 失明 → tm/word 等带 `::` 键的 tclIndex 惰性装载全哑）。
    let base = strip_paren(name);
    base.as_bytes().windows(2).any(|w| w == b"::")
}

/// Leaf name after the last `::` separator.  Byte scan instead of
/// `rsplit("::")`: the builtin ensemble count hook runs on every
/// `dict`/`string`/`info` subcommand dispatch (short unqualified names).
#[inline]
pub(crate) fn ns_leaf(name: &str) -> &str {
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

/// Full-name `::` probe for command names (`str::contains("::")` without
/// the pattern-searcher setup; dispatch asks this of every command word).
#[inline]
pub(crate) fn has_double_colon(name: &str) -> bool {
    let b = name.as_bytes();
    if b.len() < 2 {
        return false;
    }
    let mut i = 0;
    while i + 1 < b.len() {
        if b[i] == b':' && b[i + 1] == b':' {
            return true;
        }
        i += 1;
    }
    false
}

/// Byte offset of the LAST `::` in `name` — `str::rfind("::")` without
/// the substring-searcher setup (`ns_of_qualified` probes every proc
/// call, and bare names like "fib" paid StrSearcher::new + a reverse
/// search each time).
#[inline]
pub(crate) fn rfind_ns_sep(name: &str) -> Option<usize> {
    let b = name.as_bytes();
    (0..b.len().saturating_sub(1))
        .rev()
        .find(|&i| &b[i..i + 2] == b"::")
}

/// Glob pattern matching, a faithful port of tclsh's `TclUniCharMatch`
/// (tclUtf.c): `*`, `?`, `\\` escapes outside brackets, and `[...]` classes
/// where `]` at any member position fails, `-` always starts a range, ranges
/// match symmetrically, and backslash is not special inside classes.
pub(crate) fn glob_match(pattern: &str, text: &str) -> bool {
    // Fast exits for the overwhelmingly common shapes: a metacharacter-free
    // pattern is an exact comparison, and pure-ASCII inputs match byte-wise
    // (no UTF-8 -> char-vector conversion per call).
    if !pattern
        .bytes()
        .any(|c| matches!(c, b'*' | b'?' | b'[' | b'\\'))
    {
        return pattern == text;
    }
    if pattern.is_ascii() && text.is_ascii() {
        return glob_match_bytes(pattern.as_bytes(), text.as_bytes());
    }
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();

    fn match_helper(p: &[char], mut pi: usize, t: &[char], mut ti: usize) -> bool {
        loop {
            if pi == p.len() {
                return ti == t.len();
            }
            let c = p[pi];
            if ti == t.len() && c != '*' {
                return false;
            }
            match c {
                '*' => {
                    pi += 1;
                    while pi < p.len() && p[pi] == '*' {
                        pi += 1;
                    }
                    if pi == p.len() {
                        return true;
                    }
                    let mut k = ti;
                    loop {
                        if match_helper(p, pi, t, k) {
                            return true;
                        }
                        if k == t.len() {
                            return false;
                        }
                        k += 1;
                    }
                }
                '?' => {
                    pi += 1;
                    ti += 1;
                }
                '[' => {
                    let ch1 = t[ti];
                    ti += 1;
                    pi += 1;
                    loop {
                        if pi >= p.len() || p[pi] == ']' {
                            return false;
                        }
                        let start = p[pi];
                        pi += 1;
                        if pi < p.len() && p[pi] == '-' {
                            pi += 1;
                            if pi >= p.len() {
                                return false;
                            }
                            let end = p[pi];
                            pi += 1;
                            if (start <= ch1 && ch1 <= end) || (end <= ch1 && ch1 <= start) {
                                break;
                            }
                        } else if start == ch1 {
                            break;
                        }
                    }
                    // Matched: skip to the closing `]` (which may be absent —
                    // Tcl then treats the class as ending the pattern).
                    while pi < p.len() && p[pi] != ']' {
                        pi += 1;
                    }
                    if pi < p.len() {
                        pi += 1;
                    }
                }
                '\\' => {
                    pi += 1;
                    if pi == p.len() {
                        return false;
                    }
                    if p[pi] != t[ti] {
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

    match_helper(&pattern, 0, &text, 0)
}

/// Byte-wise glob matcher for pure-ASCII pattern/text (UTF-8 bytes equal
/// code points and their order matches `char` order there).
fn glob_match_bytes(p: &[u8], t: &[u8]) -> bool {
    fn match_helper(p: &[u8], mut pi: usize, t: &[u8], mut ti: usize) -> bool {
        loop {
            if pi == p.len() {
                return ti == t.len();
            }
            let c = p[pi];
            if ti == t.len() && c != b'*' {
                return false;
            }
            match c {
                b'*' => {
                    pi += 1;
                    while pi < p.len() && p[pi] == b'*' {
                        pi += 1;
                    }
                    if pi == p.len() {
                        return true;
                    }
                    let mut k = ti;
                    loop {
                        if match_helper(p, pi, t, k) {
                            return true;
                        }
                        if k == t.len() {
                            return false;
                        }
                        k += 1;
                    }
                }
                b'?' => {
                    pi += 1;
                    ti += 1;
                }
                b'[' => {
                    let ch1 = t[ti];
                    ti += 1;
                    pi += 1;
                    loop {
                        if pi >= p.len() || p[pi] == b']' {
                            return false;
                        }
                        let start = p[pi];
                        pi += 1;
                        if pi < p.len() && p[pi] == b'-' {
                            pi += 1;
                            if pi >= p.len() {
                                return false;
                            }
                            let end = p[pi];
                            pi += 1;
                            if (start <= ch1 && ch1 <= end) || (end <= ch1 && ch1 <= start) {
                                break;
                            }
                        } else if start == ch1 {
                            break;
                        }
                    }
                    while pi < p.len() && p[pi] != b']' {
                        pi += 1;
                    }
                    if pi < p.len() {
                        pi += 1;
                    }
                }
                b'\\' => {
                    pi += 1;
                    if pi == p.len() {
                        return false;
                    }
                    if p[pi] != t[ti] {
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
    match_helper(p, 0, t, 0)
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
pub(crate) struct WordSrcs {
    ptr: *const rtcl_parser::SrcSpan,
    len: usize,
}

impl WordSrcs {
    /// The empty slice (no owner) — the value every unit entry swaps in.
    #[inline]
    pub(crate) fn empty() -> Self {
        Self {
            ptr: core::ptr::NonNull::<rtcl_parser::SrcSpan>::dangling().as_ptr(),
            len: 0,
        }
    }

    /// Borrow `spans`; the caller guarantees the backing allocation outlives
    /// every read of the result (see the type's contract).
    #[inline]
    pub(crate) fn from_slice(spans: &[rtcl_parser::SrcSpan]) -> Self {
        Self {
            ptr: spans.as_ptr(),
            len: spans.len(),
        }
    }

    /// 词序切片：跳过前 `skip` 个词（借种契约同 [`Self::from_slice`]——
    /// 同属主的后续词）。def 多词形重分派用（oo-22.7/8 机制映射：
    /// tclOODefineCmds.c MagicDefinitionInvoke 的 TclInitRewriteEnsemble
    /// 词位携带律——def 词保持**外层命令**的字面量词位）。
    #[inline]
    pub(crate) fn offset_skip(&self, skip: usize) -> Self {
        if skip == 0 {
            return *self;
        }
        if skip >= self.len {
            return Self::empty();
        }
        Self {
            ptr: unsafe { self.ptr.add(skip) },
            len: self.len - skip,
        }
    }
}

impl core::ops::Deref for WordSrcs {
    type Target = [rtcl_parser::SrcSpan];
    #[inline]
    fn deref(&self) -> &[rtcl_parser::SrcSpan] {
        if self.len == 0 {
            return &[];
        }
        unsafe { core::slice::from_raw_parts(self.ptr, self.len) }
    }
}
