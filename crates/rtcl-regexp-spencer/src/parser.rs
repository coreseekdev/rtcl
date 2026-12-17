//! Tcl ARE 词法/语法（`regc_lex.c` + `regcomp.c` 的 parse 部分，Rust port）。
//!
//! 只构建 `subre` 树；NFA/DFA 与匹配在 `nfa.rs`/`matcher.rs`。错误
//! 消息与 `REG_*` 码按 tclsh 8.6.17 实测钉死（见 D-19 与
//! `specs/regex-engine-eval.md`）。

use super::ast::{
    any_node, distinct_char_literals, word_bounds, AssertKind, Flags, Node, NodeKind, DUPINF,
    DUPMAX, MAX_WEIGHT,
};
use super::charset::{CharSet, Item, Pred};
use super::Error;

/// 编译选项（对应 Tcl `cflags` 的可观察子集）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub icase: bool,
    /// `REG_NEWLINE`：`^ $ . [^]` 全部新行敏感（含 nlstop+nlanch）。
    pub newline: bool,
    /// `REG_NLSTOP`：`.` 与 `[^...]` 不匹配换行。
    pub nlstop: bool,
    /// `REG_NLANCH`：`^ $` 按行。
    pub nlanch: bool,
    /// `REG_EXPANDED`：忽略空白与 `#` 注释。
    pub expanded: bool,
    /// `REG_QUOTE`：`***=` 字面模式。
    pub quote: bool,
    /// `***:`/`(?e)`/`(?b)` 记录（M4 才完整区分 BRE/ERE 语法）。
    pub ere: bool,
    pub bre: bool,
}

impl Options {
    fn dot_stops_newline(self) -> bool {
        self.newline || self.nlstop
    }
    fn anchors_by_line(self) -> bool {
        self.newline || self.nlanch
    }
}

macro_rules! option_setters {
    ($( fn $name:ident($($arg:ident: $ty:ty),*) -> [ $($field:ident: $val:expr),* $(,)? ]; )*) => {
        impl Options {
            $(
                fn $name(self $(, $arg: $ty)*) -> Self {
                    Self { $($field: $val),*, ..self }
                }
            )*
        }
    };
}

option_setters! {
    fn line_mode(on: bool) -> [newline: on, nlstop: on, nlanch: on];
    fn stops(nlstop: bool, nlanch: bool) -> [nlstop: nlstop, nlanch: nlanch];
    fn dialect(bre: bool, ere: bool) -> [bre: bre, ere: ere, quote: false];
    fn quote_literal() -> [quote: true, expanded: false, newline: false];
}

#[derive(Debug)]
enum ClassAtom {
    Char(char),
    Pred(Pred),
}

/// 正则方言：默认 ARE；`(?e)` 切 POSIX ERE，`(?b)` 切 POSIX BRE。
/// 方言在整条 pattern 内固定（tclsh 只识别 pattern 开头的切换）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Are,
    Ere,
    Bre,
}

pub struct Parser {
    chars: Vec<char>,
    i: usize,
    opts: Options,
    /// 已闭合的捕获组（1-based）。
    closed: Vec<bool>,
    /// 各捕获组首/末字符词性集合（闭合时记录，供回引 -about 分析）。
    cap_words: Vec<(u8, u8)>,
    /// 下一个捕获组编号。
    next_sub: usize,
    /// lookahead 嵌套层数：内部括号非捕获，回引非法。
    lacon: usize,
    /// ERE 的分组深度：POSIX ERE 里未匹配的 `)` 是普通字符
    /// （tclsh 8.6.17 实测），只有深度 > 0 时才结束分支。
    depth: usize,
    /// Group nesting open in the recursive descent (see [`MAX_NEST`]).
    nest: usize,
}

/// Group nesting the parser descends. Each level is native recursion —
/// 6,000 nested `(` ran the stack out (tclsh answers `out of memory`) —
/// and real patterns sit two orders of magnitude below this.
const MAX_NEST: usize = 250;

impl Parser {
    pub fn new(pattern: &str, opts: Options) -> Parser {
        Parser {
            chars: pattern.chars().collect(),
            i: 0,
            opts,
            closed: vec![false],
            cap_words: vec![(3, 3)],
            next_sub: 1,
            lacon: 0,
            depth: 0,
            nest: 0,
        }
    }

    pub fn parse(mut self) -> Result<(Node, Options), Error> {
        self.prefixes()?;
        if self.opts.quote {
            let mut parts = Vec::new();
            while let Some(c) = self.peek() {
                self.i += 1;
                parts.push(Node::char(c as u32));
            }
            let opts = self.opts;
            return Ok((Node::concat(parts), opts));
        }
        let node = self.parse_alt()?;
        // Tcl's colormap caps at MAX_COLOR (SHRT_MAX): a pattern whose
        // distinct character literals exhaust the color table reports
        // REG_ECOLORS before the compile-space limit.
        if distinct_char_literals(&node) >= 32764 {
            return Err(Self::err("REG_ECOLORS", "too many colors"));
        }
        // The quantifier checks bound multiplication; this bounds plain
        // size (a megabyte pattern is a million states).
        if node.weight > MAX_WEIGHT {
            return Err(Self::too_big());
        }
        if self.i < self.chars.len() {
            // 顶层多余的 ')' 或未消费字符。
            return Err(Error::new("REG_EPAREN", "parentheses () not balanced"));
        }
        Ok((node, self.opts))
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.i).copied()
    }

    fn mode(&self) -> Mode {
        if self.opts.bre {
            Mode::Bre
        } else if self.opts.ere {
            Mode::Ere
        } else {
            Mode::Are
        }
    }

    fn at(&self, off: usize) -> Option<char> {
        self.chars.get(self.i + off).copied()
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    /// tclsh's compile-space error: the pattern would need more NFA
    /// states than [`MAX_WEIGHT`].
    fn too_big() -> Error {
        Self::err("REG_ESPACE", "out of memory")
    }

    /// Parse one nesting level (a `(`…`)` group, a lookahead body). The
    /// level is left again however the parse ends.
    fn nested_alt(&mut self) -> Result<Node, Error> {
        if self.nest >= MAX_NEST {
            return Err(Self::too_big());
        }
        self.nest += 1;
        let r = self.parse_alt();
        self.nest -= 1;
        r
    }

    fn err(code: &'static str, msg: &str) -> Error {
        Error::new(code, msg)
    }

    fn anchor(&self, start: bool) -> AssertKind {
        match (start, self.opts.anchors_by_line()) {
            (true, true) => AssertKind::Bol,
            (true, false) => AssertKind::Bos,
            (false, true) => AssertKind::Eol,
            (false, false) => AssertKind::Eos,
        }
    }

    fn open_capture(&mut self) -> usize {
        let subno = self.next_sub;
        self.next_sub += 1;
        subno
    }

    fn close_capture(&mut self, subno: usize, inner: Node) -> Node {
        if self.closed.len() <= subno {
            self.closed.resize(subno + 1, false);
        }
        self.closed[subno] = true;
        if self.cap_words.len() <= subno {
            self.cap_words.resize(subno + 1, (3, 3));
        }
        self.cap_words[subno] = word_bounds(&inner);
        Node::capture(inner, subno)
    }

    fn close_paren(&mut self) -> Result<(), Error> {
        if self.eat(')') {
            Ok(())
        } else {
            Err(Self::err("REG_EPAREN", "parentheses () not balanced"))
        }
    }

    fn backref_node(&self, subno: usize) -> Result<Node, Error> {
        let closed = self.closed.get(subno).copied().unwrap_or(false);
        if !closed {
            return Err(Self::err("REG_ESUBREG", "invalid backreference number"));
        }
        let (fw, lw) = self.cap_words.get(subno).copied().unwrap_or((3, 3));
        Ok(Node::backref(subno, 1, 1, Flags::NONE, fw, lw))
    }

    fn hex_escape_char(&mut self, kind: char) -> Result<char, Error> {
        let v = self.parse_hex_escape(kind)?;
        Ok(if kind == 'x' {
            char::from_u32(v).unwrap_or('\u{FFFD}')
        } else {
            rtcl_unicode::surrogate_to_internal(v)
        })
    }

    /// Control/hex/simple escapes shared by atoms and class items.
    fn simple_escape_char(&mut self, c: char) -> Result<char, Error> {
        match c {
            'c' => self.control_escape(),
            'u' | 'U' | 'x' => self.hex_escape_char(c),
            c => match simple_escape(c) {
                Some(ch) => Ok(ch),
                None if c.is_ascii_alphanumeric() => {
                    Err(Self::err("REG_EESCAPE", "invalid escape \\ sequence"))
                }
                None => Ok(c),
            },
        }
    }

    // ── 前缀：***= / ***: / 内嵌选项 ─────────────────────────────

    fn prefixes(&mut self) -> Result<(), Error> {
        // "***" 前缀。
        if self.at(0) == Some('*') && self.at(1) == Some('*') && self.at(2) == Some('*') {
            match self.at(3) {
                Some('?') => {
                    return Err(Self::err("REG_BADPAT", "invalid regexp (reg version 0.8)"));
                }
                Some('=') => {
                    self.opts = self.opts.quote_literal();
                    self.i += 4;
                    return Ok(());
                }
                Some(':') => self.i += 4,
                _ => return Err(Self::err("REG_BADRPT", "invalid quantifier operand")),
            }
        }
        // 内嵌选项（仅 ARE）：`(?letters)`。
        if self.at(0) == Some('(')
            && self.at(1) == Some('?')
            && self.at(2).map(|c| c.is_ascii_alphabetic()).unwrap_or(false)
        {
            self.i += 2;
            while let Some(c) = self.peek() {
                if !c.is_ascii_alphabetic() {
                    break;
                }
                self.i += 1;
                self.opts = match c {
                    'b' => self.opts.dialect(true, false),
                    'c' => Options {
                        icase: false,
                        ..self.opts
                    },
                    'e' => self.opts.dialect(false, true),
                    'i' => Options {
                        icase: true,
                        ..self.opts
                    },
                    'm' | 'n' => self.opts.line_mode(true),
                    'p' => self.opts.stops(true, false),
                    'q' => self.opts.quote_literal(),
                    's' => self.opts.line_mode(false),
                    't' => Options {
                        expanded: false,
                        ..self.opts
                    },
                    'w' => self.opts.stops(false, true),
                    'x' => Options {
                        expanded: true,
                        ..self.opts
                    },
                    _ => return Err(Self::err("REG_BADOPT", "invalid embedded option")),
                };
            }
            if !self.eat(')') {
                return Err(Self::err("REG_BADOPT", "invalid embedded option"));
            }
        }
        Ok(())
    }

    fn skip_ws(&mut self) {
        // -expanded 是命令级 REG_EXPANDED：BRE/ERE 下同样忽略空白
        // 与 `#` 注释（tclsh 实测），`***=` 字面模式在 prefixes
        // 里已把 expanded 清掉。
        if !self.opts.expanded {
            return;
        }
        loop {
            match self.peek() {
                Some(c) if c.is_whitespace() => self.i += 1,
                Some('#') => {
                    while let Some(c) = self.peek() {
                        self.i += 1;
                        if c == '\n' {
                            break;
                        }
                    }
                }
                _ => break,
            }
        }
    }

    // ── 分支/交替 ────────────────────────────────────────────────

    fn parse_alt(&mut self) -> Result<Node, Error> {
        // BRE 没有交替：`|` 是普通字符。
        if self.mode() == Mode::Bre {
            return self.parse_branch();
        }
        let mut branches = vec![self.parse_branch()?];
        loop {
            self.skip_ws();
            if self.peek() == Some('|') {
                self.i += 1;
                branches.push(self.parse_branch()?);
            } else {
                break;
            }
        }
        Ok(Node::alt(branches))
    }

    fn parse_branch(&mut self) -> Result<Node, Error> {
        let bre = self.mode() == Mode::Bre;
        let mut parts = Vec::new();
        loop {
            self.skip_ws();
            match self.peek() {
                None => break,
                Some('|') if !bre => break,
                Some(')') if !bre && (self.mode() != Mode::Ere || self.depth > 0) => break,
                // BRE 的子表达式以 `\)` 结束。
                Some('\\') if bre && self.at(1) == Some(')') => break,
                _ => {}
            }
            // BRE 的 ^ 只在 RE/子表达式开头是约束；$ 只在结尾是约束。
            if bre && parts.is_empty() && self.peek() == Some('^') {
                self.i += 1;
                parts.push(Node::assert(self.anchor(true)));
                continue;
            }
            if bre && self.peek() == Some('$') && self.bre_dollar_at_end() {
                self.i += 1;
                parts.push(Node::assert(self.anchor(false)));
                continue;
            }
            parts.push(self.parse_quantified()?);
        }
        Ok(Node::concat(parts))
    }

    /// BRE 中 `$` 后面是 RE 结尾或子表达式结尾（`\)`）时才是锚点。
    fn bre_dollar_at_end(&self) -> bool {
        match self.at(1) {
            None => true,
            Some('\\') => self.at(2) == Some(')'),
            _ => false,
        }
    }

    /// 一个原子 + 可选量词（Spencer `parseqatom`）。
    fn parse_quantified(&mut self) -> Result<Node, Error> {
        let mut atom = self.parse_atom()?;
        self.skip_ws();
        let mode = self.mode();
        let begins_quantifier = self.at_quantifier(mode);
        let mut leading: Option<Node> = None;
        if begins_quantifier {
            if let NodeKind::Concat(parts) = &atom.kind {
                if parts.len() > 1 && parts.iter().all(|p| matches!(p.kind, NodeKind::Char(_))) {
                    let mut ps = parts.clone();
                    atom = ps.pop().unwrap();
                    leading = Some(Node::concat(ps));
                }
            }
            if matches!(atom.kind, NodeKind::Assert(_) | NodeKind::Look { .. }) {
                return Err(Self::err("REG_BADRPT", "invalid quantifier operand"));
            }
        }
        let bound_pref = |comma: bool| {
            if comma {
                Flags::LONGER
            } else {
                Flags::NONE
            }
        };
        let (min, max, qprefer) = match mode {
            Mode::Bre => match self.peek() {
                Some('*') => {
                    self.i += 1;
                    (0, DUPINF, Flags::LONGER)
                }
                Some('\\') if self.at(1) == Some('{') => {
                    let (m, n, comma) = self.scan_bre_bound()?;
                    (m, n, bound_pref(comma))
                }
                _ => return Ok(atom),
            },
            Mode::Ere | Mode::Are => match self.peek() {
                Some(c @ ('*' | '+' | '?')) => {
                    self.i += 1;
                    let (min, max) = match c {
                        '*' => (0, DUPINF),
                        '+' => (1, DUPINF),
                        _ => (0, 1),
                    };
                    (min, max, Flags::LONGER)
                }
                Some('{') if self.at(1).is_some_and(|c| c.is_ascii_digit()) => {
                    let (m, n, comma) = self.scan_bound()?;
                    (m, n, bound_pref(comma))
                }
                _ => return Ok(atom),
            },
        };
        // 惰性后缀（ARE 专有；ERE 里 `a+?` 是 BADRPT，BRE 里 ? 是字面）。
        let qprefer = if mode == Mode::Are && self.peek() == Some('?') {
            self.i += 1;
            if qprefer == Flags::LONGER {
                Flags::SHORTER
            } else {
                qprefer
            }
        } else {
            qprefer
        };
        self.skip_ws();
        if self.at_quantifier(mode) {
            return Err(Self::err("REG_BADRPT", "invalid quantifier operand"));
        }
        if let NodeKind::Backref {
            subno,
            first_word,
            last_word,
            ..
        } = &atom.kind
        {
            return Ok(with_leading(
                leading,
                Node::backref(*subno, min, max, qprefer, *first_word, *last_word),
            ));
        }
        if min >= 1 {
            let pmax = if max >= DUPINF { DUPINF } else { max - 1 };
            let prefix = Node::no_record(Node::repeat(atom.clone(), min - 1, pmax, qprefer));
            if prefix.weight > MAX_WEIGHT {
                return Err(Self::too_big());
            }
            return Ok(with_leading(leading, Node::concat(vec![prefix, atom])));
        }
        let repeated = Node::repeat(atom, min, max, qprefer);
        if repeated.weight > MAX_WEIGHT {
            return Err(Self::too_big());
        }
        Ok(with_leading(leading, repeated))
    }

    /// Whether the next character starts a quantifier in `mode`.
    fn at_quantifier(&self, mode: Mode) -> bool {
        match mode {
            Mode::Bre => {
                self.peek() == Some('*') || (self.peek() == Some('\\') && self.at(1) == Some('{'))
            }
            _ => {
                matches!(self.peek(), Some('*') | Some('+') | Some('?'))
                    || (self.peek() == Some('{')
                        && self.at(1).map(|c| c.is_ascii_digit()).unwrap_or(false))
            }
        }
    }

    fn scan_digit_run(&mut self, first: char) -> Vec<char> {
        let mut run = vec![first];
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                run.push(c);
                self.i += 1;
            } else {
                break;
            }
        }
        run
    }

    fn mark_bad_range(&mut self, bad_range: &mut bool, bad_range_at: &mut usize) {
        if !*bad_range {
            *bad_range = true;
            *bad_range_at = self.i;
        }
    }

    /// Consume a decimal digit run; returns `(saturating value, had_digit)`.
    fn scan_dec(&mut self) -> (u32, bool) {
        let mut v = 0u32;
        let mut any = false;
        while let Some(c) = self.peek() {
            if !c.is_ascii_digit() {
                break;
            }
            v = v.saturating_mul(10).saturating_add(c as u32 - '0' as u32);
            self.i += 1;
            any = true;
        }
        (v, any)
    }

    /// Parse the `m`/`,n` count list at the current position (the opener is
    /// already consumed); returns `(m, n, comma, unbounded)`.
    fn scan_bound_counts(&mut self) -> (u32, u32, bool, bool) {
        let (m, _) = self.scan_dec();
        let mut comma = false;
        let mut n = m;
        let mut unbounded = false;
        if self.eat(',') {
            comma = true;
            if self.peek().map(|c| c.is_ascii_digit()).unwrap_or(false) {
                n = self.scan_dec().0;
            } else {
                n = DUPINF;
                unbounded = true;
            }
        }
        (m, n, comma, unbounded)
    }

    /// Whether `(m, n)` is a valid bounded repeat (`unbounded` = `{m,}`).
    fn bound_ok(m: u32, n: u32, unbounded: bool) -> bool {
        m <= DUPMAX && (unbounded || n <= DUPMAX) && m <= n
    }

    /// `{m}` / `{m,}` / `{m,n}`；调用方已确认 `{` 后是数字。
    fn scan_bound(&mut self) -> Result<(u32, u32, bool), Error> {
        let bad = || Self::err("REG_BADBR", "invalid repetition count(s)");
        self.i += 1; // '{'
        let (m, n, comma, unbounded) = self.scan_bound_counts();
        if !self.eat('}') {
            // 到串尾仍无 `}` → EBRACE；其他杂字符 → BADBR。
            if self.peek().is_none() {
                return Err(Self::err("REG_EBRACE", "braces {} not balanced"));
            }
            return Err(bad());
        }
        if !Self::bound_ok(m, n, unbounded) {
            return Err(bad());
        }
        Ok((m, n, comma))
    }

    /// BRE 边界 `\{m\}` / `\{m,\}` / `\{,n\}` / `\{m,n\}`（`\{` 已确认）。
    fn scan_bre_bound(&mut self) -> Result<(u32, u32, bool), Error> {
        let bad = || Self::err("REG_BADBR", "invalid repetition count(s)");
        self.i += 2; // '\{'
        let (m, n, comma, unbounded) = self.scan_bound_counts();
        // 结束符 `\}`；缺 `}` 是 EBRACE，其他杂字符是 BADBR
        //（tclsh 实测：`a\{2` → braces {} not balanced）。
        if self.peek() == Some('\\') && self.at(1) == Some('}') {
            self.i += 2;
        } else if self.peek().is_none() {
            return Err(Self::err("REG_EBRACE", "braces {} not balanced"));
        } else {
            return Err(bad());
        }
        if !Self::bound_ok(m, n, unbounded) {
            return Err(bad());
        }
        Ok((m, n, comma))
    }

    // ── 原子 ─────────────────────────────────────────────────────

    fn parse_atom(&mut self) -> Result<Node, Error> {
        let Some(c) = self.peek() else {
            return Ok(Node::empty());
        };
        let mode = self.mode();
        let bre = mode == Mode::Bre;
        match c {
            '[' => self.parse_class(),
            '.' => {
                self.i += 1;
                Ok(Node::class(CharSet::dot(self.opts.dot_stops_newline())))
            }
            '\\' => {
                self.i += 1;
                if bre {
                    self.parse_bre_escape_atom()
                } else if mode == Mode::Ere {
                    self.parse_quote_escape()
                } else {
                    self.parse_escape_atom()
                }
            }
            '(' if bre => {
                self.i += 1;
                Ok(Node::char('(' as u32))
            }
            '(' if mode == Mode::Ere => self.parse_ere_group(),
            '(' => self.parse_group(),
            '^' if !bre => {
                self.i += 1;
                Ok(Node::assert(self.anchor(true)))
            }
            '$' if !bre => {
                self.i += 1;
                Ok(Node::assert(self.anchor(false)))
            }
            '*' | '+' | '?' if !bre => Err(Self::err("REG_BADRPT", "invalid quantifier operand")),
            '{' if !bre && self.at(1).is_some_and(|c| c.is_ascii_digit()) => {
                Err(Self::err("REG_BADRPT", "invalid quantifier operand"))
            }
            ')' if mode == Mode::Ere && self.depth == 0 => {
                self.i += 1;
                Ok(Node::char(')' as u32))
            }
            ')' if !bre => Err(Self::err("REG_EPAREN", "parentheses () not balanced")),
            _ => {
                self.i += 1;
                Ok(Node::char(c as u32))
            }
        }
    }

    /// ERE 的 `\x`：反斜杠只取消下一个字符的特殊含义（`\1` 是字面
    /// `1`，`\A` 是字面 `A`；ERE 无回引/Perl 类/约束转义）。
    fn parse_quote_escape(&mut self) -> Result<Node, Error> {
        match self.peek() {
            Some(c) => {
                self.i += 1;
                Ok(Node::char(c as u32))
            }
            None => Err(Self::err("REG_EESCAPE", "invalid escape \\ sequence")),
        }
    }

    fn parse_ere_group(&mut self) -> Result<Node, Error> {
        self.i += 1; // '('
                     // ERE 没有 `(?:` / `(?=` / `(?i` 等扩展：`?` 紧跟 `(` 是
                     // 没有操作数的量词（tclsh 报 quantifier operand invalid）。
        if self.peek() == Some('?') {
            return Err(Self::err("REG_BADRPT", "invalid quantifier operand"));
        }
        let subno = self.open_capture();
        self.depth += 1;
        let inner = self.nested_alt();
        self.depth -= 1;
        let inner = inner?;
        self.close_paren()?;
        Ok(self.close_capture(subno, inner))
    }

    fn parse_bre_escape_atom(&mut self) -> Result<Node, Error> {
        let e = match self.peek() {
            Some(e) => e,
            None => return Err(Self::err("REG_EESCAPE", "invalid escape \\ sequence")),
        };
        self.i += 1;
        match e {
            '(' => {
                let subno = self.open_capture();
                let inner = self.nested_alt()?;
                if !(self.peek() == Some('\\') && self.at(1) == Some(')')) {
                    return Err(Self::err("REG_EPAREN", "parentheses () not balanced"));
                }
                self.i += 2;
                Ok(self.close_capture(subno, inner))
            }
            '1'..='9' => {
                // 只允许单数字回引；`\10` 是 invalid backreference。
                if self.peek().map(|c| c.is_ascii_digit()).unwrap_or(false) {
                    return Err(Self::err("REG_ESUBREG", "invalid backreference number"));
                }
                self.backref_node(e as usize - '0' as usize)
            }
            '<' => Ok(Node::assert(AssertKind::WordStart)),
            '>' => Ok(Node::assert(AssertKind::WordEnd)),
            // `\{` 在原子位置没有可量化的对象。
            '{' => Err(Self::err("REG_BADRPT", "invalid quantifier operand")),
            // 其余 `\x` 一律是字面 x（`\d`→d、`\n`→n、`\}`→}）。
            _ => Ok(Node::char(e as u32)),
        }
    }

    fn parse_group(&mut self) -> Result<Node, Error> {
        self.i += 1; // '('
        if self.peek() == Some('?') {
            self.i += 1;
            return match self.peek() {
                Some(':') => {
                    self.i += 1;
                    let inner = self.nested_alt()?;
                    self.close_paren()?;
                    Ok(if has_capture(&inner) {
                        inner
                    } else {
                        Node::no_record(inner)
                    })
                }
                Some('=') | Some('!') => {
                    let negative = self.peek() == Some('!');
                    self.i += 1;
                    self.lacon += 1;
                    let inner = self.nested_alt();
                    self.lacon -= 1;
                    let inner = inner?;
                    self.close_paren()?;
                    Ok(Node::look(negative, inner))
                }
                _ => Err(Self::err("REG_BADRPT", "invalid quantifier operand")),
            };
        }
        if self.lacon > 0 {
            let inner = self.nested_alt()?;
            self.close_paren()?;
            return Ok(Node::no_record(inner));
        }
        let subno = self.open_capture();
        let inner = self.nested_alt()?;
        self.close_paren()?;
        Ok(self.close_capture(subno, inner))
    }

    fn parse_escape_atom(&mut self) -> Result<Node, Error> {
        let c = match self.peek() {
            Some(c) => c,
            None => return Err(Self::err("REG_EESCAPE", "invalid escape \\ sequence")),
        };
        self.i += 1;
        let err = || Self::err("REG_EESCAPE", "invalid escape \\ sequence");
        if let Some(pred) = shorthand_pred(c) {
            // REG_NLSTOP：否定简写与 `[^...]` 一样不匹配换行。
            let stop_nl = c.is_ascii_uppercase() && self.opts.dot_stops_newline();
            return Ok(Node::class(CharSet::new(
                false,
                stop_nl,
                vec![Item::Pred(pred)],
            )));
        }
        if let Some(kind) = assertion_escape(c) {
            return Ok(Node::assert(kind));
        }
        match c {
            'z' => Err(err()),
            '0'..='9' => self.digit_escape_atom(),
            c => Ok(Node::char(self.simple_escape_char(c)? as u32)),
        }
    }

    /// `\cX` control escape: consume `X` and return `X & 0x1f`.
    fn control_escape(&mut self) -> Result<char, Error> {
        let x = self
            .peek()
            .ok_or_else(|| Self::err("REG_EESCAPE", "invalid escape \\ sequence"))?;
        self.i += 1;
        Ok(char::from_u32(x as u32 & 0x1f).unwrap_or('\0'))
    }

    /// Consume up to `\x`/`\u`/`\U`'s hex digits and return their value.
    fn parse_hex_escape(&mut self, kind: char) -> Result<u32, Error> {
        let max = match kind {
            'u' => 4,
            'U' => 8,
            _ => 2,
        };
        if kind == 'x' && self.peek() == Some('{') {
            return Err(Self::err("REG_EESCAPE", "invalid escape \\ sequence"));
        }
        let mut v = 0u32;
        let mut n = 0;
        while n < max {
            match self.peek().and_then(|c| c.to_digit(16)) {
                Some(d) => {
                    v = v * 16 + d;
                    self.i += 1;
                    n += 1;
                }
                None => break,
            }
        }
        if n == 0 {
            return Err(Self::err("REG_EESCAPE", "invalid escape \\ sequence"));
        }
        Ok(v)
    }

    /// 八进制/反向引用启发式（Spencer）：整个数字串作为一个数。
    fn digit_escape_atom(&mut self) -> Result<Node, Error> {
        // 首个数字已消费。
        let first = self.chars[self.i - 1];
        let digits = self.scan_digit_run(first);
        let mut val = 0usize;
        let mut overflow = false;
        for c in &digits {
            val = val
                .saturating_mul(10)
                .saturating_add(*c as usize - '0' as usize);
            if val == usize::MAX {
                overflow = true;
            }
        }
        if first != '0' {
            let single = digits.len() == 1;
            let is_backref = single || (!overflow && val >= 1 && val <= self.closed.len() - 1);
            if is_backref {
                if self.lacon > 0 {
                    return Err(Self::err("REG_ESUBREG", "invalid backreference number"));
                }
                return self.backref_node(val);
            }
            if !(first as u8).is_ascii_octal() {
                return Err(Self::err("REG_EESCAPE", "invalid escape \\ sequence"));
            }
        }
        // 八进制：最多 3 位（0-7），其余字面。
        let (oct, used) = parse_octal_digits(&digits);
        let mut parts = vec![Node::char(oct)];
        for c in &digits[used..] {
            parts.push(Node::char(*c as u32));
        }
        Ok(Node::concat(parts))
    }

    // ── 字符类 ───────────────────────────────────────────────────

    fn parse_class(&mut self) -> Result<Node, Error> {
        self.i += 1; // '['
        let neg = self.eat('^');
        let mut items: Vec<Item> = Vec::new();
        let mut first_content = true;
        let mut just_range = false;
        let mut bad_range = false;
        let mut bad_range_at = 0usize;
        loop {
            match self.peek() {
                None => {
                    if bad_range
                        && bad_range_at < self.i
                        && !(bad_range_at + 1 == self.i
                            && self.chars.get(bad_range_at) == Some(&'['))
                    {
                        return Err(Self::err("REG_ERANGE", "invalid character range"));
                    }
                    return Err(Self::err("REG_EBRACK", "brackets [] not balanced"));
                }
                Some(']') if !first_content => {
                    self.i += 1;
                    break;
                }
                Some('[') if matches!(self.at(1), Some(':') | Some('.') | Some('=')) => {
                    match self.parse_posix_or_collate() {
                        Ok(item) => {
                            if let Some(item) = item {
                                items.push(item);
                            }
                        }
                        Err(e) => {
                            if bad_range {
                                return Err(Self::err("REG_ERANGE", "invalid character range"));
                            }
                            if e.code == "REG_ECTYPE" && !self.chars[self.i..].contains(&']') {
                                return Err(Self::err("REG_EBRACK", "brackets [] not balanced"));
                            }
                            return Err(e);
                        }
                    }
                    just_range = true;
                    first_content = false;
                    continue;
                }
                _ => {}
            }
            if just_range && self.peek() == Some('-') && self.at(1) != Some(']') {
                self.mark_bad_range(&mut bad_range, &mut bad_range_at);
            }
            let class_start = self.i;
            let lo = match self.parse_class_char() {
                Ok(v) => v,
                Err(e) => {
                    if bad_range && class_start != bad_range_at {
                        return Err(Self::err("REG_ERANGE", "invalid character range"));
                    }
                    return Err(e);
                }
            };
            let is_range =
                self.peek() == Some('-') && self.at(1).is_some() && self.at(1) != Some(']');
            match lo {
                ClassAtom::Char(lo_c) if is_range => {
                    self.i += 1; // '-'
                    match self.parse_class_char()? {
                        ClassAtom::Char(hi_c) if (lo_c as u32) <= (hi_c as u32) => {
                            items.push(Item::Range(lo_c as u32, hi_c as u32));
                            just_range = true;
                        }
                        _ => self.mark_bad_range(&mut bad_range, &mut bad_range_at),
                    }
                    first_content = false;
                    continue;
                }
                ClassAtom::Char(c) => items.push(Item::Range(c as u32, c as u32)),
                ClassAtom::Pred(p) => {
                    if is_range {
                        self.mark_bad_range(&mut bad_range, &mut bad_range_at);
                    }
                    items.push(Item::Pred(p));
                }
            }
            just_range = false;
            first_content = false;
        }
        if bad_range {
            return Err(Self::err("REG_ERANGE", "invalid character range"));
        }
        Ok(Node::new(
            NodeKind::Class(CharSet::new(
                neg,
                neg && self.opts.dot_stops_newline(),
                items,
            )),
            Flags::BRACKET,
        ))
    }

    fn parse_posix_or_collate(&mut self) -> Result<Option<Item>, Error> {
        self.i += 1; // '['
        let kind = self.peek().unwrap(); // ':' '.' '='
        self.i += 1;
        let mut name = String::new();
        while let Some(c) = self.peek() {
            if c == kind && self.at(1) == Some(']') {
                self.i += 2;
                return match kind {
                    ':' => match Pred::from_posix(&name) {
                        Some(p) => Ok(Some(Item::Pred(p))),
                        None => Err(Self::err("REG_ECTYPE", "invalid character class")),
                    },
                    _ => {
                        // 排序/等价元素名必须是单个字符（tclsh：
                        // `[[=ab=]]`/`[[=].=]]` → invalid collating
                        // element / REG_ECOLLATE）。
                        let mut it = name.chars();
                        match (it.next(), it.next()) {
                            (Some(c), None) => Ok(Some(Item::Range(c as u32, c as u32))),
                            _ => Err(Self::err("REG_ECOLLATE", "invalid collating element")),
                        }
                    }
                };
            }
            name.push(c);
            self.i += 1;
        }
        // 未闭合：把 '[' 当字面处理。
        Err(Self::err("REG_EBRACK", "brackets [] not balanced"))
    }

    fn parse_class_char(&mut self) -> Result<ClassAtom, Error> {
        let c = match self.peek() {
            Some(c) => c,
            None => return Err(Self::err("REG_EBRACK", "brackets [] not balanced")),
        };
        self.i += 1;
        if c != '\\' {
            return Ok(ClassAtom::Char(c));
        }
        // BRE/ERE 的方括号里反斜杠没有转义作用，是普通字符
        //（tclsh 实测：`[\n]` 匹配反斜杠或 n，`[\\]` 匹配一个反斜杠）。
        if self.mode() != Mode::Are {
            return Ok(ClassAtom::Char('\\'));
        }
        let e = match self.peek() {
            Some(e) => e,
            None => return Err(Self::err("REG_EESCAPE", "invalid escape \\ sequence")),
        };
        self.i += 1;
        match e {
            'd' => Ok(ClassAtom::Pred(Pred::Digit)),
            's' => Ok(ClassAtom::Pred(Pred::Space)),
            'w' => Ok(ClassAtom::Pred(Pred::Word)),
            '0'..='9' => {
                let run = self.scan_digit_run(e);
                if e != '0' && (run.len() == 1 || !(e as u8).is_ascii_octal()) {
                    return Err(Self::err("REG_EESCAPE", "invalid escape \\ sequence"));
                }
                let (oct, _) = parse_octal_digits(&run);
                Ok(ClassAtom::Char(char::from_u32(oct).unwrap_or('\0')))
            }
            c => Ok(ClassAtom::Char(self.simple_escape_char(c)?)),
        }
    }
}

/// Simple single-character escapes (shared by atoms and class items).
fn simple_escape(c: char) -> Option<char> {
    Some(match c {
        'b' => '\u{8}',
        'B' => '\\',
        'a' => '\u{7}',
        'e' => '\u{1b}',
        'f' => '\u{c}',
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        'v' => '\u{b}',
        _ => return None,
    })
}

fn shorthand_pred(c: char) -> Option<Pred> {
    Some(match c {
        'd' => Pred::Digit,
        'D' => Pred::NotDigit,
        's' => Pred::Space,
        'S' => Pred::NotSpace,
        'w' => Pred::Word,
        'W' => Pred::NotWord,
        _ => return None,
    })
}

fn assertion_escape(c: char) -> Option<AssertKind> {
    Some(match c {
        'm' => AssertKind::WordStart,
        'M' => AssertKind::WordEnd,
        'y' => AssertKind::WordB,
        'Y' => AssertKind::NotWordB,
        'A' => AssertKind::Bot,
        'Z' => AssertKind::Eos,
        _ => return None,
    })
}

/// Tcl octal escape prefix: up to three digits in 0-7; returns (value, used).
fn parse_octal_digits(digits: &[char]) -> (u32, usize) {
    let mut oct = 0u32;
    let mut used = 0;
    for c in digits {
        if used >= 3 || !(*c as u8).is_ascii_octal() {
            break;
        }
        oct = oct * 8 + (*c as u32 - '0' as u32);
        used += 1;
    }
    (oct, used)
}

trait AsciiOctal {
    fn is_ascii_octal(self) -> bool;
}

impl AsciiOctal for u8 {
    fn is_ascii_octal(self) -> bool {
        (b'0'..=b'7').contains(&self)
    }
}

fn with_leading(leading: Option<Node>, tail: Node) -> Node {
    match leading {
        Some(l) => Node::concat(vec![l, tail]),
        None => tail,
    }
}

/// 子树是否含捕获组（决定 `(?:...)` 能否用 NoRecord 包裹）。
fn has_capture(n: &Node) -> bool {
    any_node(n, &|node| matches!(node.kind, NodeKind::Capture { .. }))
}

/// 解析入口。
pub fn parse(pattern: &str, opts: Options) -> Result<Node, Error> {
    parse_with_options(pattern, opts).map(|(node, _)| node)
}

/// 解析并返回前缀/内嵌选项生效后的最终 options（`(?i)` 等需要
/// 传给 NFA/匹配器的 icase 不能只看调用方传入值）。
pub fn parse_with_options(pattern: &str, opts: Options) -> Result<(Node, Options), Error> {
    Parser::new(pattern, opts).parse()
}
