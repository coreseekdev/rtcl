//! 整体匹配（Spencer `regexec.c` 的 DFA 层语义）。
//!
//! 语义：默认 POSIX leftmost-longest；根偏好含 SHORTER（任一非贪婪
//! 量词）时整体最短。
//!
//! 性能结构（Rust 版）：
//! * **lazy DFA**（`dfa.rs`）：无断言模式用颜色类 + 转移缓存；
//!   状态超限/含断言时回退 NFA。
//! * **单趟起点跟踪**：所有起点线程同时推进，每状态保留最小起点
//!   （leftmost 优先），不逐起点重启。
//! * **零分配热路径**：代际标记 + 复用 Vec。
//! * **预过滤**：纯字面直接子串搜索；字面前缀 / 首字符集跳过不可
//!   能起点（断言可达时禁用首集，nullable 保护空匹配）。
//!
//! 捕获 dissect（M3）在后续层实现；本模块只保证整体 span。

use super::ast::{AssertKind, Flags};
use super::charset::CharSet;
use super::dfa::DfaCache;
use super::nfa::{Prog, Trans};
use rtcl_unicode as unicode;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Match {
    pub start: usize,
    pub end: usize,
}

/// 可复用的搜索引擎（DFA 缓存在多次 `find` 间保持）。
pub struct Searcher<'a> {
    prog: &'a Prog,
    inner: Matcher,
}

/// 不借用 `Prog` 的匹配器（DFA 缓存/扫描缓冲可跨多次命令级尝试复用）。
pub struct Matcher {
    dfa: Option<DfaCache>,
    scratch: DfaScratch,
}

/// DFA 扫描的复用缓冲（跨多次 find 保持，减少密集匹配的每次分配）。
#[derive(Default)]
struct DfaScratch {
    stamp: Vec<u32>,
    /// 当前状态集的起点（与 cur 对应）。
    start_of: Vec<usize>,
    /// 下一状态集的起点（与 next 对应）。必须与 start_of 分离：
    /// 转移写入下一集合时不能覆盖仍在遍历的当前状态起点。
    start_next: Vec<usize>,
    cur: Vec<u32>,
    next: Vec<u32>,
    gen: u32,
}

fn bump_gen(gen: &mut u32, stamp: &mut [u32]) {
    *gen = gen.wrapping_add(1);
    if *gen == 0 {
        stamp.fill(0);
        *gen = 1;
    }
}

impl DfaScratch {
    fn ensure(&mut self, n: usize) {
        if self.stamp.len() < n {
            self.stamp.resize(n, 0);
            self.start_of.resize(n, 0);
            self.start_next.resize(n, 0);
        }
    }
    fn next_gen(&mut self) -> u32 {
        bump_gen(&mut self.gen, &mut self.stamp);
        self.gen
    }
}

/// First occurrence of `needle` in `text` at or after `from`.
fn find_slice(text: &[char], needle: &[char], from: usize) -> Option<usize> {
    if needle.is_empty() {
        return Some(from);
    }
    let last = text.len().checked_sub(needle.len())?;
    (from..=last).find(|&k| text[k] == needle[0] && text[k + 1..k + needle.len()] == needle[1..])
}

impl Matcher {
    pub fn new(prog: &Prog) -> Matcher {
        // The switch is read once per process: looking it up is a walk
        // over the environment, and this ran for every match.
        static NFA_ONLY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let dfa = if *NFA_ONLY.get_or_init(|| std::env::var_os("RTCL_SPENCER_NFA").is_some()) {
            None
        } else {
            DfaCache::new(prog)
        };
        Matcher {
            dfa,
            scratch: DfaScratch::default(),
        }
    }

    pub fn find(
        &mut self,
        prog: &Prog,
        text: &[char],
        from: usize,
        search_start: usize,
    ) -> Option<Match> {
        let from = from.min(text.len());
        // 必需字面预过滤：每个匹配都要包含该字面串；剩余文本没有它
        // 就不可能命中（-nocase 时退回单字符折叠检查）。
        let mut filtered = false;
        if !prog.icase {
            if let Some(lit) = &prog.required_literal {
                let lc: Vec<char> = lit.chars().collect();
                if find_slice(text, &lc, from).is_none() {
                    return None;
                }
                filtered = true;
            }
        }
        if !filtered {
            if let Some(c) = prog.required_char {
                let found = text[from..].iter().any(|&ch| {
                    ch == c
                        || (prog.icase
                            && (ch.to_lowercase().next() == Some(c)
                                || ch.to_uppercase().next() == Some(c)))
                });
                if !found {
                    return None;
                }
            }
        }
        if let Some(lit) = &prog.pure_literal {
            if !prog.icase {
                let k = find_slice(text, lit, from)?;
                return Some(Match {
                    start: k,
                    end: k + lit.len(),
                });
            }
        }
        if !prog.literal_prefix.is_empty() && !prog.icase {
            let needle = &prog.literal_prefix;
            let mut k = from;
            while let Some(pos) = find_slice(text, needle, k) {
                if let Some(m) = self.scan(prog, text, pos, search_start) {
                    return Some(m);
                }
                k = pos + 1;
            }
            return None;
        }
        self.scan(prog, text, from, search_start)
    }

    fn scan(
        &mut self,
        prog: &Prog,
        text: &[char],
        from: usize,
        search_start: usize,
    ) -> Option<Match> {
        if prog.has_backref {
            return super::backtrack::find(prog, text, from, search_start);
        }
        if let Some(mut dfa) = self.dfa.take() {
            match dfa_scan(prog, &mut dfa, &mut self.scratch, text, from, search_start) {
                Ok(found) => {
                    self.dfa = Some(dfa);
                    return found;
                }
                Err(()) => {
                    // 状态超限：永久回退 NFA（本 searcher 生命周期内）。
                    self.dfa = None;
                }
            }
        }
        nfa_scan(prog, text, from, search_start)
    }
}

impl<'a> Searcher<'a> {
    pub fn new(prog: &'a Prog) -> Searcher<'a> {
        Searcher {
            prog,
            inner: Matcher::new(prog),
        }
    }

    pub fn find(&mut self, text: &[char], from: usize, search_start: usize) -> Option<Match> {
        self.inner.find(self.prog, text, from, search_start)
    }
}

pub fn find(prog: &Prog, text: &[char], from: usize) -> Option<Match> {
    find_from(prog, text, from, from)
}

/// `from` = 搜索起点；`search_start` = 锚点（`\A`）绑定的偏移。
pub fn find_from(prog: &Prog, text: &[char], from: usize, search_start: usize) -> Option<Match> {
    let mut s = Searcher::new(prog);
    s.find(text, from, search_start)
}

pub fn is_match(prog: &Prog, text: &[char], from: usize) -> bool {
    find(prog, text, from).is_some()
}

// ── DFA 扫描 ─────────────────────────────────────────────────────

fn accept_best(best: Option<Match>, start: usize, end: usize, shortest: bool) -> Option<Match> {
    Some(match best {
        None => Match { start, end },
        Some(b) if start < b.start => Match { start, end },
        Some(b) if start == b.start && !shortest => Match {
            start: b.start,
            end: b.end.max(end),
        },
        Some(b) => b,
    })
}

fn dfa_scan(
    prog: &Prog,
    dfa: &mut DfaCache,
    scratch: &mut DfaScratch,
    text: &[char],
    from: usize,
    _search_start: usize,
) -> Result<Option<Match>, ()> {
    let shortest = prog.flags.has_shorter();
    let start_id = dfa.start();
    scratch.ensure(dfa.state_count());
    scratch.cur.clear();
    scratch.next.clear();
    let mut best: Option<Match> = None;

    for p in from..=text.len() {
        // 注入起点线程。若 start 状态仍在 cur 中，保留其更早起点
        // （DFA 状态合并后 start 状态可能由更早线程到达）。
        if best.map_or(true, |b| p < b.start) && inject_allowed(prog, text, p) {
            scratch.ensure(dfa.state_count());
            if !scratch.cur.contains(&start_id) {
                scratch.start_of[start_id as usize] = p;
                scratch.cur.push(start_id);
            }
        }
        if scratch.cur.is_empty() {
            continue;
        }

        for &id in &scratch.cur {
            if dfa.is_accept(id) {
                let st = scratch.start_of[id as usize];
                best = accept_best(best, st, p, shortest);
            }
        }

        if p == text.len() {
            break;
        }
        let ch = text[p];
        let color = dfa.color(ch);
        let gen = scratch.next_gen();
        scratch.next.clear();
        for idx in 0..scratch.cur.len() {
            let id = scratch.cur[idx];
            let st = scratch.start_of[id as usize];
            if let Some(b) = best {
                if st > b.start || (shortest && st == b.start) {
                    continue;
                }
            }
            if let Some(ns) = dfa.step(prog, id, color)? {
                scratch.ensure(dfa.state_count());
                let ni = ns as usize;
                if scratch.stamp[ni] != gen {
                    scratch.stamp[ni] = gen;
                    scratch.start_next[ni] = st;
                    scratch.next.push(ns);
                } else if st < scratch.start_next[ni] {
                    scratch.start_next[ni] = st;
                }
            }
        }
        scratch.cur.clear();
        std::mem::swap(&mut scratch.cur, &mut scratch.next);
        std::mem::swap(&mut scratch.start_of, &mut scratch.start_next);
        if let Some(b) = best {
            let useful = scratch.cur.iter().any(|&id| {
                scratch.start_of[id as usize] < b.start
                    || (!shortest && scratch.start_of[id as usize] == b.start)
            });
            if !useful {
                break;
            }
        }
    }
    Ok(best)
}

fn inject_allowed(prog: &Prog, text: &[char], p: usize) -> bool {
    match &prog.first {
        None => true,
        Some(sets) => {
            prog.nullable || (p < text.len() && sets.iter().any(|s| s.matches(text[p], prog.icase)))
        }
    }
}

// ── NFA 回退扫描 ─────────────────────────────────────────────────

fn nfa_scan(prog: &Prog, text: &[char], from: usize, search_start: usize) -> Option<Match> {
    let shortest = prog.flags.has_shorter();
    let mut sc = Scanner::new(prog, text, search_start);
    let mut best: Option<Match> = None;
    let mut carried: Vec<(usize, usize)> = Vec::new();
    let mut seeds: Vec<(usize, usize)> = Vec::new();

    for p in from..=text.len() {
        seeds.clear();
        seeds.extend(carried.drain(..));
        if best.map_or(true, |b| p < b.start) && inject_allowed(prog, text, p) {
            seeds.push((prog.start, p));
        }
        if seeds.is_empty() {
            continue;
        }
        sc.closure(&seeds, p);
        for &s in &sc.cur {
            if s != prog.accept {
                continue;
            }
            let st = sc.start_of[s];
            best = accept_best(best, st, p, shortest);
        }
        if p == text.len() {
            break;
        }
        let ch = text[p];
        for &s in &sc.cur {
            let st = sc.start_of[s];
            if let Some(b) = best {
                if st > b.start || (shortest && st == b.start) {
                    continue;
                }
            }
            for t in &prog.states[s].trans {
                if let Trans::Char(set, to) = t {
                    if set.matches(ch, prog.icase) {
                        carried.push((*to, st));
                    }
                }
            }
        }
        if let Some(b) = best {
            let useful = carried
                .iter()
                .any(|&(_, st)| st < b.start || (!shortest && st == b.start));
            if !useful {
                break;
            }
        }
    }
    best
}

/// Run one anchored NFA scan from `pos`, calling `on_end` at every
/// accepting offset; stop early when it returns true.
fn anchored_scan(
    prog: &Prog,
    text: &[char],
    pos: usize,
    search_start: usize,
    limit: usize,
    mut on_end: impl FnMut(usize) -> bool,
) {
    let mut sc = Scanner::new(prog, text, search_start);
    let mut seeds = vec![(prog.start, 0usize)];
    sc.closure(&seeds, pos);
    if sc.cur.contains(&prog.accept) && on_end(pos) {
        return;
    }
    let mut p = pos;
    while p < limit && p < text.len() {
        sc.step_char(text[p], &mut seeds);
        p += 1;
        if seeds.is_empty() {
            return;
        }
        sc.closure(&seeds, p);
        if sc.cur.contains(&prog.accept) && on_end(p) {
            return;
        }
    }
}

/// lookahead：子 Prog 是否在 `pos` 起有 anchored 匹配（不要求到串尾）。
pub(crate) fn matches_at(prog: &Prog, text: &[char], pos: usize, search_start: usize) -> bool {
    let mut found = false;
    anchored_scan(prog, text, pos, search_start, text.len(), |_| {
        found = true;
        true
    });
    found
}

/// End offsets `p` — ascending, `pos <= p <= limit` — at which `prog`
/// has an anchored match of `text[pos..p)`: one NFA simulation.
pub(crate) fn prefix_ends(
    prog: &Prog,
    text: &[char],
    pos: usize,
    search_start: usize,
    limit: usize,
) -> Vec<usize> {
    let mut ends = Vec::new();
    anchored_scan(prog, text, pos, search_start, limit, |p| {
        ends.push(p);
        false
    });
    ends
}

struct Scanner<'a> {
    prog: &'a Prog,
    text: &'a [char],
    search_start: usize,
    stamp: Vec<u32>,
    start_of: Vec<usize>,
    gen: u32,
    stack: Vec<(usize, usize)>,
    pub cur: Vec<usize>,
}

impl<'a> Scanner<'a> {
    fn new(prog: &'a Prog, text: &'a [char], search_start: usize) -> Scanner<'a> {
        let n = prog.states.len();
        Scanner {
            prog,
            text,
            search_start,
            stamp: vec![0; n],
            start_of: vec![0; n],
            gen: 0,
            stack: Vec::new(),
            cur: Vec::new(),
        }
    }

    fn next_gen(&mut self) {
        bump_gen(&mut self.gen, &mut self.stamp);
    }

    fn closure(&mut self, seeds: &[(usize, usize)], pos: usize) {
        self.next_gen();
        self.cur.clear();
        self.stack.clear();
        self.stack.extend_from_slice(seeds);
        while let Some((s, start)) = self.stack.pop() {
            if self.stamp[s] != self.gen {
                self.stamp[s] = self.gen;
                self.start_of[s] = start;
                self.cur.push(s);
            } else if start < self.start_of[s] {
                self.start_of[s] = start;
            } else {
                continue;
            }
            for t in &self.prog.states[s].trans {
                match t {
                    Trans::Eps(to) => self.stack.push((*to, start)),
                    Trans::Assert(k, to) => {
                        if assert_ok(*k, pos, self.text, self.search_start) {
                            self.stack.push((*to, start));
                        }
                    }
                    Trans::Lacon { negative, prog, to } => {
                        let ok =
                            matches_at(&self.prog.lacons[*prog], self.text, pos, self.search_start);
                        if ok != *negative {
                            self.stack.push((*to, start));
                        }
                    }
                    Trans::Char(_, _) => {}
                }
            }
        }
    }

    fn step_char(&mut self, ch: char, seeds: &mut Vec<(usize, usize)>) {
        seeds.clear();
        for &s in &self.cur {
            for t in &self.prog.states[s].trans {
                if let Trans::Char(set, to) = t {
                    if set.matches(ch, self.prog.icase) {
                        seeds.push((*to, 0));
                    }
                }
            }
        }
    }
}

fn word_at(text: &[char], pos: usize) -> bool {
    text.get(pos).is_some_and(|&c| unicode::is_word(c))
}

pub(crate) fn assert_ok(k: AssertKind, pos: usize, text: &[char], search_start: usize) -> bool {
    // Tcl 的 -start 语义把搜索起点当虚拟串首：其前一个字符只用于
    // 判断 `^` 是否处于行首，词断言看不到它（\y/\m/\M/\Y 视为串首）。
    let prev_word = pos > search_start && word_at(text, pos - 1);
    match k {
        // `^`（非 newline 模式）锚绝对串首；-start 起点的前一个字符
        // 恰为换行时，tclsh 也允许在起点命中（切片起点视为行首）。
        AssertKind::Bos => {
            search_start <= text.len()
                && (pos == 0
                    || (pos == search_start
                        && search_start > 0
                        && text.get(search_start - 1) == Some(&'\n')))
        }
        AssertKind::Bot => {
            // -start 越过串尾时按“虚拟空串”处理：\A 在串尾命中。
            pos == search_start || (search_start > text.len() && pos == text.len())
        }
        AssertKind::Eos => pos == text.len(),
        AssertKind::Bol => {
            search_start <= text.len() && (pos == 0 || text.get(pos - 1) == Some(&'\n'))
        }
        AssertKind::Eol => pos == text.len() || text.get(pos) == Some(&'\n'),
        AssertKind::WordStart => word_at(text, pos) && !prev_word,
        AssertKind::WordEnd => prev_word && !word_at(text, pos),
        AssertKind::WordB => prev_word != word_at(text, pos),
        AssertKind::NotWordB => prev_word == word_at(text, pos),
    }
}

pub fn class_matches(set: &CharSet, c: char, icase: bool) -> bool {
    set.matches(c, icase)
}

pub fn root_flags(prog: &Prog) -> Flags {
    prog.flags
}
