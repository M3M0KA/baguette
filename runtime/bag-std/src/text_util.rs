//! Runtime implementation of `std.text_util`: runtime implementations: `std.regex`, `std.rand`, `std.hash`,
//! `std.encoding`, `std.cli`, `std.log`.

pub mod regex {
    use std::fmt;

    use crate::errors::RegexError;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Shorthand {
        Digit,
        NonDigit,
        Word,
        NonWord,
        Space,
        NonSpace,
    }

    impl Shorthand {
        fn matches(self, ch: char) -> bool {
            match self {
                Shorthand::Digit => ch.is_ascii_digit(),
                Shorthand::NonDigit => !ch.is_ascii_digit(),
                Shorthand::Word => ch.is_ascii_alphanumeric() || ch == '_',
                Shorthand::NonWord => !(ch.is_ascii_alphanumeric() || ch == '_'),
                Shorthand::Space => ch.is_whitespace(),
                Shorthand::NonSpace => !ch.is_whitespace(),
            }
        }
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct CharClass {
        negated: bool,
        singles: Vec<char>,
        ranges: Vec<(char, char)>,
        shorthands: Vec<Shorthand>,
    }

    impl CharClass {
        fn matches(&self, ch: char) -> bool {
            let hit = self.singles.contains(&ch)
                || self.ranges.iter().any(|&(lo, hi)| ch >= lo && ch <= hi)
                || self.shorthands.iter().any(|s| s.matches(ch));
            if self.negated {
                !hit
            } else {
                hit
            }
        }
    }

    #[derive(Clone, Debug)]
    enum Ast {
        Empty,
        Literal(char),
        Any,
        Class(CharClass),
        Shorthand(Shorthand),
        StartAnchor,
        EndAnchor,
        Concat(Vec<Ast>),
        Alt(Box<Ast>, Box<Ast>),
        Repeat {
            inner: Box<Ast>,
            min: usize,
            max: Option<usize>,
            greedy: bool,
        },
    }

    struct Parser<'a> {
        chars: Vec<char>,
        pos: usize,
        _src: &'a str,
    }

    const MAX_REPEAT_BOUND: usize = 1000;

    impl<'a> Parser<'a> {
        fn new(pattern: &'a str) -> Self {
            Self {
                chars: pattern.chars().collect(),
                pos: 0,
                _src: pattern,
            }
        }

        fn peek(&self) -> Option<char> {
            self.chars.get(self.pos).copied()
        }

        fn next(&mut self) -> Option<char> {
            let ch = self.chars.get(self.pos).copied()?;
            self.pos += 1;
            Some(ch)
        }

        fn parse(mut self) -> Result<Ast, RegexError> {
            let ast = self.parse_alt()?;
            if let Some(ch) = self.peek() {
                return Err(RegexError::new(format!(
                    "unexpected character '{ch}' at position {}",
                    self.pos
                )));
            }
            Ok(ast)
        }

        fn parse_alt(&mut self) -> Result<Ast, RegexError> {
            let mut left = self.parse_concat()?;
            while self.peek() == Some('|') {
                self.next();
                let right = self.parse_concat()?;
                left = Ast::Alt(Box::new(left), Box::new(right));
            }
            Ok(left)
        }

        fn parse_concat(&mut self) -> Result<Ast, RegexError> {
            let mut items = Vec::new();
            while let Some(ch) = self.peek() {
                if ch == ')' || ch == '|' {
                    break;
                }
                items.push(self.parse_quantified()?);
            }
            if items.is_empty() {
                Ok(Ast::Empty)
            } else if items.len() == 1 {
                Ok(items.pop().unwrap_or(Ast::Empty))
            } else {
                Ok(Ast::Concat(items))
            }
        }

        fn parse_quantified(&mut self) -> Result<Ast, RegexError> {
            let mut atom = self.parse_atom()?;
            let mut quantified = false;
            while let Some(ch) = self.peek() {
                let (min, max) = match ch {
                    '*' => {
                        self.next();
                        (0, None)
                    }
                    '+' => {
                        self.next();
                        (1, None)
                    }
                    '?' => {
                        self.next();
                        (0, Some(1))
                    }
                    '{' => self.parse_brace_quantifier()?,
                    _ => break,
                };
                if quantified {
                    return Err(RegexError::new("nested quantifier without grouping"));
                }
                if matches!(atom, Ast::StartAnchor | Ast::EndAnchor) {
                    return Err(RegexError::new("cannot quantify anchor"));
                }
                let greedy = if self.peek() == Some('?') {
                    self.next();
                    false
                } else {
                    true
                };
                atom = Ast::Repeat {
                    inner: Box::new(atom),
                    min,
                    max,
                    greedy,
                };
                quantified = true;
            }
            Ok(atom)
        }

        fn parse_brace_quantifier(&mut self) -> Result<(usize, Option<usize>), RegexError> {
            let start_pos = self.pos;
            self.next(); // consume '{'
            let min = self.parse_uint().ok_or_else(|| {
                RegexError::new(format!("invalid repetition at position {start_pos}"))
            })?;
            if min > MAX_REPEAT_BOUND {
                return Err(RegexError::new(format!(
                    "repetition count {min} exceeds limit {MAX_REPEAT_BOUND}"
                )));
            }
            match self.next() {
                Some('}') => Ok((min, Some(min))),
                Some(',') => {
                    if self.peek() == Some('}') {
                        self.next();
                        Ok((min, None))
                    } else {
                        let max = self.parse_uint().ok_or_else(|| {
                            RegexError::new(format!(
                                "invalid repetition upper bound at position {start_pos}"
                            ))
                        })?;
                        if max > MAX_REPEAT_BOUND {
                            return Err(RegexError::new(format!(
                                "repetition count {max} exceeds limit {MAX_REPEAT_BOUND}"
                            )));
                        }
                        if max < min {
                            return Err(RegexError::new(format!(
                                "invalid repetition range {{{min},{max}}}: max < min"
                            )));
                        }
                        if self.next() != Some('}') {
                            return Err(RegexError::new(format!(
                                "unclosed repetition brace at position {start_pos}"
                            )));
                        }
                        Ok((min, Some(max)))
                    }
                }
                _ => Err(RegexError::new(format!(
                    "unclosed or malformed repetition brace at position {start_pos}"
                ))),
            }
        }

        fn parse_uint(&mut self) -> Option<usize> {
            let mut val: usize = 0;
            let mut seen = false;
            while let Some(ch) = self.peek() {
                if let Some(d) = ch.to_digit(10) {
                    seen = true;
                    val = val.checked_mul(10)?.checked_add(d as usize)?;
                    self.next();
                } else {
                    break;
                }
            }
            if seen {
                Some(val)
            } else {
                None
            }
        }

        fn parse_atom(&mut self) -> Result<Ast, RegexError> {
            let ch = self
                .next()
                .ok_or_else(|| RegexError::new("unexpected end of pattern"))?;
            match ch {
                '*' | '+' | '?' | '{' | '}' => Err(RegexError::new(format!(
                    "nothing to repeat before '{ch}' at position {}",
                    self.pos - 1
                ))),
                '.' => Ok(Ast::Any),
                '^' => Ok(Ast::StartAnchor),
                '$' => Ok(Ast::EndAnchor),
                '(' => {
                    // Support optional `(?:...)` non-capturing prefix.
                    if self.peek() == Some('?') && self.chars.get(self.pos + 1) == Some(&':') {
                        self.next();
                        self.next();
                    }
                    let inner = self.parse_alt()?;
                    if self.next() != Some(')') {
                        return Err(RegexError::new("unclosed '(' group"));
                    }
                    Ok(inner)
                }
                '[' => self.parse_class(),
                '\\' => self.parse_escape(),
                _ => Ok(Ast::Literal(ch)),
            }
        }

        fn parse_escape(&mut self) -> Result<Ast, RegexError> {
            let ch = self
                .next()
                .ok_or_else(|| RegexError::new("trailing backslash in pattern"))?;
            match ch {
                'd' => Ok(Ast::Shorthand(Shorthand::Digit)),
                'D' => Ok(Ast::Shorthand(Shorthand::NonDigit)),
                'w' => Ok(Ast::Shorthand(Shorthand::Word)),
                'W' => Ok(Ast::Shorthand(Shorthand::NonWord)),
                's' => Ok(Ast::Shorthand(Shorthand::Space)),
                'S' => Ok(Ast::Shorthand(Shorthand::NonSpace)),
                'n' => Ok(Ast::Literal('\n')),
                'r' => Ok(Ast::Literal('\r')),
                't' => Ok(Ast::Literal('\t')),
                '0' => Ok(Ast::Literal('\0')),
                c if !c.is_ascii_alphanumeric() => Ok(Ast::Literal(c)),
                other => Err(RegexError::new(format!(
                    "unrecognized escape sequence '\\{other}'"
                ))),
            }
        }

        fn parse_class(&mut self) -> Result<Ast, RegexError> {
            let negated = if self.peek() == Some('^') {
                self.next();
                true
            } else {
                false
            };

            let mut singles = Vec::new();
            let mut ranges = Vec::new();
            let mut shorthands = Vec::new();
            let mut empty = true;

            while let Some(ch) = self.peek() {
                if ch == ']' {
                    if empty {
                        return Err(RegexError::new("empty character class '[]'"));
                    }
                    self.next();
                    return Ok(Ast::Class(CharClass {
                        negated,
                        singles,
                        ranges,
                        shorthands,
                    }));
                }
                empty = false;

                let first = self.parse_class_item()?;
                if self.peek() == Some('-') && self.chars.get(self.pos + 1) != Some(&']') {
                    match first {
                        ClassItem::Char(start) => {
                            self.next(); // consume '-'
                            match self.parse_class_item()? {
                                ClassItem::Char(end) => {
                                    if start > end {
                                        return Err(RegexError::new(format!(
                                            "character class range '{start}-{end}' out of order"
                                        )));
                                    }
                                    ranges.push((start, end));
                                }
                                ClassItem::Shorthand(_) => {
                                    return Err(RegexError::new(
                                        "cannot use character shorthand in class range",
                                    ));
                                }
                            }
                        }
                        ClassItem::Shorthand(_) => {
                            return Err(RegexError::new(
                                "cannot use character shorthand as start of range",
                            ));
                        }
                    }
                } else {
                    match first {
                        ClassItem::Char(c) => singles.push(c),
                        ClassItem::Shorthand(s) => shorthands.push(s),
                    }
                }
            }

            Err(RegexError::new("unclosed '[' character class"))
        }

        fn parse_class_item(&mut self) -> Result<ClassItem, RegexError> {
            let ch = self
                .next()
                .ok_or_else(|| RegexError::new("unclosed '[' character class"))?;
            if ch != '\\' {
                return Ok(ClassItem::Char(ch));
            }
            let esc = self
                .next()
                .ok_or_else(|| RegexError::new("trailing backslash in character class"))?;
            match esc {
                'd' => Ok(ClassItem::Shorthand(Shorthand::Digit)),
                'D' => Ok(ClassItem::Shorthand(Shorthand::NonDigit)),
                'w' => Ok(ClassItem::Shorthand(Shorthand::Word)),
                'W' => Ok(ClassItem::Shorthand(Shorthand::NonWord)),
                's' => Ok(ClassItem::Shorthand(Shorthand::Space)),
                'S' => Ok(ClassItem::Shorthand(Shorthand::NonSpace)),
                'n' => Ok(ClassItem::Char('\n')),
                'r' => Ok(ClassItem::Char('\r')),
                't' => Ok(ClassItem::Char('\t')),
                '0' => Ok(ClassItem::Char('\0')),
                c if !c.is_ascii_alphanumeric() => Ok(ClassItem::Char(c)),
                other => Err(RegexError::new(format!(
                    "unrecognized escape '\\{other}' in character class"
                ))),
            }
        }
    }

    enum ClassItem {
        Char(char),
        Shorthand(Shorthand),
    }

    #[derive(Clone, Debug)]
    enum NfaState {
        Literal(char, usize),
        Any(usize),
        Class(CharClass, usize),
        Shorthand(Shorthand, usize),
        Split(usize, usize),
        StartAnchor(usize),
        EndAnchor(usize),
        Match,
    }

    const DUMMY: usize = usize::MAX;

    struct Frag {
        start: usize,
        outs: Vec<usize>,
    }

    struct NfaBuilder {
        states: Vec<NfaState>,
    }

    impl NfaBuilder {
        fn new() -> Self {
            Self { states: Vec::new() }
        }

        fn push(&mut self, state: NfaState) -> usize {
            let idx = self.states.len();
            self.states.push(state);
            idx
        }

        fn patch(&mut self, outs: &[usize], target: usize) {
            for &idx in outs {
                match &mut self.states[idx] {
                    NfaState::Literal(_, n)
                    | NfaState::Any(n)
                    | NfaState::Class(_, n)
                    | NfaState::Shorthand(_, n)
                    | NfaState::StartAnchor(n)
                    | NfaState::EndAnchor(n) => *n = target,
                    NfaState::Split(a, b) => {
                        if *a == DUMMY {
                            *a = target;
                        }
                        if *b == DUMMY {
                            *b = target;
                        }
                    }
                    NfaState::Match => {}
                }
            }
        }

        fn compile_ast(&mut self, ast: &Ast) -> Frag {
            match ast {
                Ast::Empty => {
                    let s = self.push(NfaState::Split(DUMMY, DUMMY));
                    // Route both or single epsilon: use StartAnchor? No, Split(s_next, s_next) works,
                    // or better: represent Empty via Split to single target by patching one leg to DUMMY?
                    // Wait: if both legs are DUMMY, `patch` sets both to `target`, and `visited` deduplicates!
                    // Even cleaner: add `Jump(usize)`? `Split` with same target visits once anyway.
                    Frag {
                        start: s,
                        outs: vec![s],
                    }
                }
                Ast::Literal(ch) => {
                    let s = self.push(NfaState::Literal(*ch, DUMMY));
                    Frag {
                        start: s,
                        outs: vec![s],
                    }
                }
                Ast::Any => {
                    let s = self.push(NfaState::Any(DUMMY));
                    Frag {
                        start: s,
                        outs: vec![s],
                    }
                }
                Ast::Class(cc) => {
                    let s = self.push(NfaState::Class(cc.clone(), DUMMY));
                    Frag {
                        start: s,
                        outs: vec![s],
                    }
                }
                Ast::Shorthand(sh) => {
                    let s = self.push(NfaState::Shorthand(*sh, DUMMY));
                    Frag {
                        start: s,
                        outs: vec![s],
                    }
                }
                Ast::StartAnchor => {
                    let s = self.push(NfaState::StartAnchor(DUMMY));
                    Frag {
                        start: s,
                        outs: vec![s],
                    }
                }
                Ast::EndAnchor => {
                    let s = self.push(NfaState::EndAnchor(DUMMY));
                    Frag {
                        start: s,
                        outs: vec![s],
                    }
                }
                Ast::Concat(items) => {
                    let mut iter = items.iter();
                    let Some(first) = iter.next() else {
                        return self.compile_ast(&Ast::Empty);
                    };
                    let mut acc = self.compile_ast(first);
                    for item in iter {
                        let f = self.compile_ast(item);
                        self.patch(&acc.outs, f.start);
                        acc.outs = f.outs;
                    }
                    acc
                }
                Ast::Alt(left, right) => {
                    let l = self.compile_ast(left);
                    let r = self.compile_ast(right);
                    let s = self.push(NfaState::Split(l.start, r.start));
                    let mut outs = l.outs;
                    outs.extend(r.outs);
                    Frag { start: s, outs }
                }
                Ast::Repeat {
                    inner,
                    min,
                    max,
                    greedy,
                } => {
                    let mut parts: Vec<Frag> = Vec::new();
                    for _ in 0..*min {
                        parts.push(self.compile_ast(inner));
                    }
                    match max {
                        None => {
                            // `e*` (or `e*?`)
                            let f = self.compile_ast(inner);
                            let split = if *greedy {
                                self.push(NfaState::Split(f.start, DUMMY))
                            } else {
                                self.push(NfaState::Split(DUMMY, f.start))
                            };
                            self.patch(&f.outs, split);
                            parts.push(Frag {
                                start: split,
                                outs: vec![split],
                            });
                        }
                        Some(m) => {
                            for _ in *min..*m {
                                let f = self.compile_ast(inner);
                                let split = if *greedy {
                                    self.push(NfaState::Split(f.start, DUMMY))
                                } else {
                                    self.push(NfaState::Split(DUMMY, f.start))
                                };
                                let mut outs = f.outs;
                                outs.push(split);
                                parts.push(Frag { start: split, outs });
                            }
                        }
                    }
                    if parts.is_empty() {
                        return self.compile_ast(&Ast::Empty);
                    }
                    let mut iter = parts.into_iter();
                    let Some(mut acc) = iter.next() else {
                        return self.compile_ast(&Ast::Empty);
                    };
                    for f in iter {
                        self.patch(&acc.outs, f.start);
                        acc.outs = f.outs;
                    }
                    acc
                }
            }
        }
    }

    #[derive(Clone, Copy)]
    struct Thread {
        state: usize,
        start: usize,
    }

    struct ThreadBuf<'a> {
        list: &'a mut Vec<Thread>,
        visited: &'a mut [u32],
        gen_id: u32,
    }

    /// Linear-time Thompson NFA regular expression.
    #[derive(Clone)]
    pub struct Regex {
        pattern: String,
        states: Vec<NfaState>,
        start: usize,
    }

    impl fmt::Debug for Regex {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("Regex")
                .field("pattern", &self.pattern)
                .finish()
        }
    }

    impl Regex {
        /// Compiles a regular expression into a linear-time Thompson NFA.
        pub fn compile(pattern: &str) -> Result<Self, RegexError> {
            let parser = Parser::new(pattern);
            let ast = parser.parse()?;
            let mut builder = NfaBuilder::new();
            let frag = builder.compile_ast(&ast);
            let match_state = builder.push(NfaState::Match);
            builder.patch(&frag.outs, match_state);
            Ok(Self {
                pattern: pattern.to_owned(),
                states: builder.states,
                start: frag.start,
            })
        }

        /// Returns `true` if the pattern matches anywhere in `text`.
        pub fn is_match(&self, text: &str) -> bool {
            let chars: Vec<char> = text.chars().collect();
            self.find_char_range(&chars, 0).is_some()
        }

        /// Finds the leftmost match in `text`.
        pub fn find(&self, text: &str) -> Option<String> {
            let (chars, offsets) = chars_with_offsets(text);
            let (s, e) = self.find_char_range(&chars, 0)?;
            Some(text[offsets[s]..offsets[e]].to_owned())
        }

        /// Finds all non-overlapping matches in `text`.
        pub fn find_all(&self, text: &str) -> Vec<String> {
            let (chars, offsets) = chars_with_offsets(text);
            self.find_all_ranges(&chars)
                .into_iter()
                .map(|(s, e)| text[offsets[s]..offsets[e]].to_owned())
                .collect()
        }

        /// Replaces every non-overlapping match in `text` with `replacement`.
        pub fn replace_all(&self, text: &str, replacement: &str) -> String {
            let (chars, offsets) = chars_with_offsets(text);
            let ranges = self.find_all_ranges(&chars);
            if ranges.is_empty() {
                return text.to_owned();
            }
            let mut out = String::with_capacity(text.len());
            let mut last_byte = 0usize;
            for (s, e) in ranges {
                let b_start = offsets[s];
                let b_end = offsets[e];
                out.push_str(&text[last_byte..b_start]);
                out.push_str(replacement);
                last_byte = b_end;
            }
            out.push_str(&text[last_byte..]);
            out
        }

        /// Splits `text` around matches of this pattern.
        pub fn split(&self, text: &str) -> Vec<String> {
            let (chars, offsets) = chars_with_offsets(text);
            let ranges = self.find_all_ranges(&chars);
            let mut out = Vec::with_capacity(ranges.len() + 1);
            let mut last_byte = 0usize;
            for (s, e) in ranges {
                let b_start = offsets[s];
                let b_end = offsets[e];
                out.push(text[last_byte..b_start].to_owned());
                last_byte = b_end;
            }
            out.push(text[last_byte..].to_owned());
            out
        }

        fn find_all_ranges(&self, chars: &[char]) -> Vec<(usize, usize)> {
            let mut matches = Vec::new();
            let mut pos = 0usize;
            while pos <= chars.len() {
                let Some((s, e)) = self.find_char_range(chars, pos) else {
                    break;
                };
                matches.push((s, e));
                if e > s {
                    pos = e;
                } else {
                    pos = e + 1;
                }
            }
            matches
        }

        fn add_thread(
            &self,
            state: usize,
            start_pos: usize,
            pos: usize,
            chars_len: usize,
            ctx: &mut ThreadBuf<'_>,
        ) {
            if state == DUMMY || ctx.visited[state] == ctx.gen_id {
                return;
            }
            ctx.visited[state] = ctx.gen_id;
            match &self.states[state] {
                NfaState::Split(a, b) => {
                    self.add_thread(*a, start_pos, pos, chars_len, ctx);
                    self.add_thread(*b, start_pos, pos, chars_len, ctx);
                }
                NfaState::StartAnchor(next) => {
                    if pos == 0 {
                        self.add_thread(*next, start_pos, pos, chars_len, ctx);
                    }
                }
                NfaState::EndAnchor(next) => {
                    if pos == chars_len {
                        self.add_thread(*next, start_pos, pos, chars_len, ctx);
                    }
                }
                NfaState::Literal(..)
                | NfaState::Any(_)
                | NfaState::Class(..)
                | NfaState::Shorthand(..)
                | NfaState::Match => {
                    ctx.list.push(Thread {
                        state,
                        start: start_pos,
                    });
                }
            }
        }

        /// Pike VM linear-time leftmost match search starting at or after `min_start`.
        fn find_char_range(&self, chars: &[char], min_start: usize) -> Option<(usize, usize)> {
            let n_states = self.states.len();
            let mut visited = vec![0u32; n_states];
            let mut gen_id: u32 = 1;

            let mut clist: Vec<Thread> = Vec::with_capacity(n_states);
            let mut nlist: Vec<Thread> = Vec::with_capacity(n_states);
            let mut best_match: Option<(usize, usize)> = None;

            for pos in min_start..=chars.len() {
                if best_match.is_none() {
                    let mut ctx = ThreadBuf {
                        list: &mut clist,
                        visited: &mut visited,
                        gen_id,
                    };
                    self.add_thread(self.start, pos, pos, chars.len(), &mut ctx);
                }
                if clist.is_empty() {
                    if best_match.is_some() {
                        break;
                    }
                    gen_id = gen_id.wrapping_add(1).max(1);
                    continue;
                }

                gen_id = gen_id.wrapping_add(1).max(1);
                nlist.clear();
                let ch_opt = chars.get(pos).copied();

                for &thread in &clist {
                    if let Some((best_s, _)) = best_match {
                        if thread.start > best_s {
                            break;
                        }
                    }
                    match &self.states[thread.state] {
                        NfaState::Match => {
                            match best_match {
                                None => best_match = Some((thread.start, pos)),
                                Some((bs, _)) if thread.start <= bs => {
                                    best_match = Some((thread.start, pos));
                                }
                                _ => {}
                            }
                            break;
                        }
                        NfaState::Literal(expected, next) => {
                            if ch_opt == Some(*expected) {
                                let mut ctx = ThreadBuf {
                                    list: &mut nlist,
                                    visited: &mut visited,
                                    gen_id,
                                };
                                self.add_thread(
                                    *next,
                                    thread.start,
                                    pos + 1,
                                    chars.len(),
                                    &mut ctx,
                                );
                            }
                        }
                        NfaState::Any(next) => {
                            if let Some(c) = ch_opt {
                                if c != '\n' {
                                    let mut ctx = ThreadBuf {
                                        list: &mut nlist,
                                        visited: &mut visited,
                                        gen_id,
                                    };
                                    self.add_thread(
                                        *next,
                                        thread.start,
                                        pos + 1,
                                        chars.len(),
                                        &mut ctx,
                                    );
                                }
                            }
                        }
                        NfaState::Class(cc, next) => {
                            if let Some(c) = ch_opt {
                                if cc.matches(c) {
                                    let mut ctx = ThreadBuf {
                                        list: &mut nlist,
                                        visited: &mut visited,
                                        gen_id,
                                    };
                                    self.add_thread(
                                        *next,
                                        thread.start,
                                        pos + 1,
                                        chars.len(),
                                        &mut ctx,
                                    );
                                }
                            }
                        }
                        NfaState::Shorthand(sh, next) => {
                            if let Some(c) = ch_opt {
                                if sh.matches(c) {
                                    let mut ctx = ThreadBuf {
                                        list: &mut nlist,
                                        visited: &mut visited,
                                        gen_id,
                                    };
                                    self.add_thread(
                                        *next,
                                        thread.start,
                                        pos + 1,
                                        chars.len(),
                                        &mut ctx,
                                    );
                                }
                            }
                        }
                        NfaState::Split(..) | NfaState::StartAnchor(_) | NfaState::EndAnchor(_) => {
                        }
                    }
                }

                std::mem::swap(&mut clist, &mut nlist);
                if clist.is_empty() && best_match.is_some() {
                    break;
                }
            }

            best_match
        }
    }

    fn chars_with_offsets(text: &str) -> (Vec<char>, Vec<usize>) {
        let mut chars = Vec::with_capacity(text.len());
        let mut offsets = Vec::with_capacity(text.len() + 1);
        for (idx, ch) in text.char_indices() {
            chars.push(ch);
            offsets.push(idx);
        }
        offsets.push(text.len());
        (chars, offsets)
    }
}

pub mod rand {
    use std::cell::RefCell;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static ENTROPY_COUNTER: AtomicU64 = AtomicU64::new(1);

    #[inline]
    fn splitmix64(x: &mut u64) -> u64 {
        *x = x.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = *x;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }

    /// Fast `Xoshiro256++` pseudo-random number generator.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Rng {
        s: [u64; 4],
    }

    impl Default for Rng {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Rng {
        /// Creates a deterministically seeded `Xoshiro256++` generator.
        pub fn seeded(seed: i64) -> Self {
            let mut sm = seed as u64;
            let mut s = [
                splitmix64(&mut sm),
                splitmix64(&mut sm),
                splitmix64(&mut sm),
                splitmix64(&mut sm),
            ];
            if s == [0, 0, 0, 0] {
                s = [
                    0x9e3779b97f4a7c15,
                    0xbf58476d1ce4e5b9,
                    0x94d049bb133111eb,
                    0x243f6a8885a308d3,
                ];
            }
            Self { s }
        }

        /// Creates a generator seeded from system time, stack address, and an atomic counter.
        pub fn new() -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(0x517cc1b727220a95);
            let cnt = ENTROPY_COUNTER.fetch_add(1, Ordering::Relaxed);
            let local_var = 0u64;
            let addr = (&local_var as *const u64) as u64;
            let seed = nanos ^ cnt.wrapping_mul(0x9e3779b97f4a7c15) ^ addr.rotate_left(17);
            Self::seeded(seed as i64)
        }

        #[inline]
        fn next_u64(&mut self) -> u64 {
            let result = self.s[0]
                .wrapping_add(self.s[3])
                .rotate_left(23)
                .wrapping_add(self.s[0]);
            let t = self.s[1] << 17;
            self.s[2] ^= self.s[0];
            self.s[3] ^= self.s[1];
            self.s[1] ^= self.s[2];
            self.s[0] ^= self.s[3];
            self.s[2] ^= t;
            self.s[3] = self.s[3].rotate_left(45);
            result
        }

        /// Returns a pseudo-random `int` (`i32`).
        #[inline]
        pub fn next_int(&mut self) -> i32 {
            (self.next_u64() >> 32) as i32
        }

        /// Returns a uniformly distributed `int` in `[lo, hi)`. Returns `lo` if `lo >= hi`.
        pub fn range(&mut self, lo: i32, hi: i32) -> i32 {
            if lo >= hi {
                return lo;
            }
            let span = (hi as i64 - lo as i64) as u64;
            let threshold = span.wrapping_neg() % span;
            loop {
                let r = self.next_u64();
                if r >= threshold {
                    return (lo as i64 + (r % span) as i64) as i32;
                }
            }
        }

        /// Returns a uniformly distributed `f64` in `[0.0, 1.0)`.
        #[inline]
        pub fn next_f64(&mut self) -> f64 {
            const SCALE: f64 = 1.0 / ((1u64 << 53) as f64);
            ((self.next_u64() >> 11) as f64) * SCALE
        }

        /// Returns a pseudo-random `bool`.
        #[inline]
        pub fn next_bool(&mut self) -> bool {
            (self.next_u64() >> 63) != 0
        }
    }

    thread_local! {
        static THREAD_RNG: RefCell<Rng> = RefCell::new(Rng::new());
    }

    /// Returns a uniformly distributed random `int` in `[lo, hi)`.
    pub fn randint(lo: i32, hi: i32) -> i32 {
        THREAD_RNG.with(|cell| cell.borrow_mut().range(lo, hi))
    }

    /// Returns a uniformly distributed random `f64` in `[0.0, 1.0)`.
    pub fn random() -> f64 {
        THREAD_RNG.with(|cell| cell.borrow_mut().next_f64())
    }

    /// Returns a shuffled copy of `items` using Fisher-Yates.
    pub fn shuffle<T: Clone>(items: &[T]) -> Vec<T> {
        let mut out = items.to_vec();
        THREAD_RNG.with(|cell| {
            let mut rng = cell.borrow_mut();
            let len = out.len();
            for i in (1..len).rev() {
                let j = rng.range(0, (i + 1) as i32) as usize;
                out.swap(i, j);
            }
        });
        out
    }

    /// Returns a randomly selected element from `items`, or `None` if empty.
    pub fn choice<T: Clone>(items: &[T]) -> Option<T> {
        if items.is_empty() {
            return None;
        }
        let idx = randint(0, items.len() as i32) as usize;
        items.get(idx).cloned()
    }
}

pub mod hash {
    use super::rand::Rng;

    const SHA256_K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    const SHA256_H0: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    /// Computes the FIPS 180-4 SHA-256 lowercase hexadecimal digest of `data`.
    pub fn sha256(data: &str) -> String {
        let bytes = data.as_bytes();
        let bit_len = (bytes.len() as u64) * 8;

        let mut msg = Vec::with_capacity((bytes.len() + 9 + 63) & !63);
        msg.extend_from_slice(bytes);
        msg.push(0x80);
        while (msg.len() % 64) != 56 {
            msg.push(0);
        }
        msg.extend_from_slice(&bit_len.to_be_bytes());

        let mut h = SHA256_H0;
        for chunk in msg.chunks_exact(64) {
            let mut w = [0u32; 64];
            for (i, word) in w[..16].iter_mut().enumerate() {
                let j = i * 4;
                *word = u32::from_be_bytes([chunk[j], chunk[j + 1], chunk[j + 2], chunk[j + 3]]);
            }
            for i in 16..64 {
                let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
                let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
                w[i] = w[i - 16]
                    .wrapping_add(s0)
                    .wrapping_add(w[i - 7])
                    .wrapping_add(s1);
            }

            let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
            for i in 0..64 {
                let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
                let ch = (e & f) ^ ((!e) & g);
                let temp1 = hh
                    .wrapping_add(s1)
                    .wrapping_add(ch)
                    .wrapping_add(SHA256_K[i])
                    .wrapping_add(w[i]);
                let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
                let maj = (a & b) ^ (a & c) ^ (b & c);
                let temp2 = s0.wrapping_add(maj);

                hh = g;
                g = f;
                f = e;
                e = d.wrapping_add(temp1);
                d = c;
                c = b;
                b = a;
                a = temp1.wrapping_add(temp2);
            }

            h[0] = h[0].wrapping_add(a);
            h[1] = h[1].wrapping_add(b);
            h[2] = h[2].wrapping_add(c);
            h[3] = h[3].wrapping_add(d);
            h[4] = h[4].wrapping_add(e);
            h[5] = h[5].wrapping_add(f);
            h[6] = h[6].wrapping_add(g);
            h[7] = h[7].wrapping_add(hh);
        }

        let mut out = String::with_capacity(64);
        for word in h {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "{word:08x}");
        }
        out
    }

    /// Computes the 64-bit FNV-1a hash of `data` as `i64`.
    #[inline]
    pub fn fnv1a(data: &str) -> i64 {
        const OFFSET_BASIS: u64 = 0xcbf29ce484222325;
        const FNV_PRIME: u64 = 0x00000100000001b3;
        let mut hash = OFFSET_BASIS;
        for &b in data.as_bytes() {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(FNV_PRIME);
        }
        hash as i64
    }

    /// Generates a random RFC 4122 version 4 UUID string.
    pub fn uuid_v4() -> String {
        let mut rng = Rng::new();
        let mut bytes = [0u8; 16];
        for chunk in bytes.chunks_exact_mut(4) {
            let val = rng.next_int().to_le_bytes();
            chunk.copy_from_slice(&val);
        }
        bytes[6] = (bytes[6] & 0x0f) | 0x40; // version 4
        bytes[8] = (bytes[8] & 0x3f) | 0x80; // variant RFC 4122

        format!(
            "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            bytes[0],
            bytes[1],
            bytes[2],
            bytes[3],
            bytes[4],
            bytes[5],
            bytes[6],
            bytes[7],
            bytes[8],
            bytes[9],
            bytes[10],
            bytes[11],
            bytes[12],
            bytes[13],
            bytes[14],
            bytes[15]
        )
    }
}

pub mod encoding {
    use crate::errors::ParseError;

    const HEX_LOWER: &[u8; 16] = b"0123456789abcdef";
    const HEX_UPPER: &[u8; 16] = b"0123456789ABCDEF";
    const B64_ALPHABET: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    /// Encodes UTF-8 `data` bytes as lowercase hexadecimal.
    pub fn hex_encode(data: &str) -> String {
        let bytes = data.as_bytes();
        let mut out = String::with_capacity(bytes.len() * 2);
        for &b in bytes {
            out.push(HEX_LOWER[(b >> 4) as usize] as char);
            out.push(HEX_LOWER[(b & 0x0f) as usize] as char);
        }
        out
    }

    fn hex_val(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    }

    /// Decodes hexadecimal `hex` into a UTF-8 `String`.
    pub fn hex_decode(hex: &str) -> Result<String, ParseError> {
        let bytes = hex.as_bytes();
        if bytes.len() % 2 != 0 {
            return Err(ParseError::new("hex string must have even length"));
        }
        let mut out = Vec::with_capacity(bytes.len() / 2);
        for pair in bytes.chunks_exact(2) {
            let hi = hex_val(pair[0]).ok_or_else(|| {
                ParseError::new(format!("invalid hex byte '{}'", pair[0] as char))
            })?;
            let lo = hex_val(pair[1]).ok_or_else(|| {
                ParseError::new(format!("invalid hex byte '{}'", pair[1] as char))
            })?;
            out.push((hi << 4) | lo);
        }
        String::from_utf8(out).map_err(|e| ParseError::new(format!("invalid UTF-8 in hex: {e}")))
    }

    /// Encodes `data` bytes using standard RFC 4648 Base64.
    pub fn base64_encode(data: &str) -> String {
        let bytes = data.as_bytes();
        let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
        for chunk in bytes.chunks(3) {
            let b0 = chunk[0] as u32;
            let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
            let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
            let n = (b0 << 16) | (b1 << 8) | b2;
            out.push(B64_ALPHABET[((n >> 18) & 0x3f) as usize] as char);
            out.push(B64_ALPHABET[((n >> 12) & 0x3f) as usize] as char);
            if chunk.len() > 1 {
                out.push(B64_ALPHABET[((n >> 6) & 0x3f) as usize] as char);
            } else {
                out.push('=');
            }
            if chunk.len() > 2 {
                out.push(B64_ALPHABET[(n & 0x3f) as usize] as char);
            } else {
                out.push('=');
            }
        }
        out
    }

    fn b64_val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }

    /// Decodes standard RFC 4648 Base64 into a UTF-8 `String`.
    pub fn base64_decode(b64: &str) -> Result<String, ParseError> {
        let bytes = b64.as_bytes();
        if bytes.len() % 4 != 0 {
            return Err(ParseError::new("base64 length must be a multiple of 4"));
        }
        let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
        let num_chunks = bytes.len() / 4;
        for (idx, chunk) in bytes.chunks_exact(4).enumerate() {
            let is_last = idx + 1 == num_chunks;
            let c0 =
                b64_val(chunk[0]).ok_or_else(|| ParseError::new("invalid base64 character"))?;
            let c1 =
                b64_val(chunk[1]).ok_or_else(|| ParseError::new("invalid base64 character"))?;

            match (chunk[2], chunk[3]) {
                (b'=', b'=') => {
                    if !is_last {
                        return Err(ParseError::new("unexpected '=' padding in base64"));
                    }
                    let n = ((c0 as u32) << 18) | ((c1 as u32) << 12);
                    out.push((n >> 16) as u8);
                }
                (b'=', _) => {
                    return Err(ParseError::new("invalid '=' padding in base64"));
                }
                (x2, b'=') => {
                    if !is_last {
                        return Err(ParseError::new("unexpected '=' padding in base64"));
                    }
                    let c2 =
                        b64_val(x2).ok_or_else(|| ParseError::new("invalid base64 character"))?;
                    let n = ((c0 as u32) << 18) | ((c1 as u32) << 12) | ((c2 as u32) << 6);
                    out.push((n >> 16) as u8);
                    out.push((n >> 8) as u8);
                }
                (x2, x3) => {
                    let c2 =
                        b64_val(x2).ok_or_else(|| ParseError::new("invalid base64 character"))?;
                    let c3 =
                        b64_val(x3).ok_or_else(|| ParseError::new("invalid base64 character"))?;
                    let n = ((c0 as u32) << 18)
                        | ((c1 as u32) << 12)
                        | ((c2 as u32) << 6)
                        | (c3 as u32);
                    out.push((n >> 16) as u8);
                    out.push((n >> 8) as u8);
                    out.push(n as u8);
                }
            }
        }
        String::from_utf8(out).map_err(|e| ParseError::new(format!("invalid UTF-8 in base64: {e}")))
    }

    /// Percent-encodes `s` according to RFC 3986 unreserved characters.
    pub fn url_encode(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        for &b in s.as_bytes() {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                out.push(b as char);
            } else {
                out.push('%');
                out.push(HEX_UPPER[(b >> 4) as usize] as char);
                out.push(HEX_UPPER[(b & 0x0f) as usize] as char);
            }
        }
        out
    }

    /// Decodes RFC 3986 percent-encoded `s` into a UTF-8 `String`.
    pub fn url_decode(s: &str) -> Result<String, ParseError> {
        let bytes = s.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] == b'%' {
                if i + 2 >= bytes.len() {
                    return Err(ParseError::new("incomplete percent-encoding in URL"));
                }
                let hi = hex_val(bytes[i + 1])
                    .ok_or_else(|| ParseError::new("invalid hex digit in percent-encoding"))?;
                let lo = hex_val(bytes[i + 2])
                    .ok_or_else(|| ParseError::new("invalid hex digit in percent-encoding"))?;
                out.push((hi << 4) | lo);
                i += 3;
            } else {
                out.push(bytes[i]);
                i += 1;
            }
        }
        String::from_utf8(out)
            .map_err(|e| ParseError::new(format!("invalid UTF-8 in decoded URL: {e}")))
    }
}

pub mod cli {
    use std::collections::{BTreeMap, BTreeSet};

    use crate::errors::ParseError;

    #[derive(Clone, Debug)]
    struct FlagSpec {
        name: String,
        short: String,
        _help: String,
    }

    #[derive(Clone, Debug)]
    struct OptionSpec {
        name: String,
        short: String,
        default_val: String,
        _help: String,
    }

    /// Command-line argument parser supporting flags, options, and positional arguments.
    #[derive(Clone, Debug)]
    pub struct ArgParser {
        _name: String,
        flags: Vec<FlagSpec>,
        options: Vec<OptionSpec>,
    }

    /// Result of parsing command-line arguments with [`ArgParser`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ParsedArgs {
        flags: BTreeSet<String>,
        explicit_options: BTreeSet<String>,
        values: BTreeMap<String, String>,
        positional: Vec<String>,
    }

    impl ArgParser {
        /// Creates a new argument parser with the given program `name`.
        pub fn new(name: &str) -> Self {
            Self {
                _name: name.to_owned(),
                flags: Vec::new(),
                options: Vec::new(),
            }
        }

        /// Registers a boolean flag (`--name` / `-short`).
        pub fn flag(&mut self, name: &str, short: &str, help: &str) {
            self.flags.push(FlagSpec {
                name: name.trim_start_matches('-').to_owned(),
                short: short.trim_start_matches('-').to_owned(),
                _help: help.to_owned(),
            });
        }

        /// Registers a value-taking option (`--name VAL` / `-short VAL`) with a default value.
        pub fn option(&mut self, name: &str, short: &str, default_val: &str, help: &str) {
            self.options.push(OptionSpec {
                name: name.trim_start_matches('-').to_owned(),
                short: short.trim_start_matches('-').to_owned(),
                default_val: default_val.to_owned(),
                _help: help.to_owned(),
            });
        }

        /// Parses `args` according to the registered flags and options.
        pub fn parse(&self, args: &[String]) -> Result<ParsedArgs, ParseError> {
            let mut flags = BTreeSet::new();
            let mut explicit_options = BTreeSet::new();
            let mut values = BTreeMap::new();
            let mut positional = Vec::new();

            for opt in &self.options {
                values.insert(opt.name.clone(), opt.default_val.clone());
            }

            let mut i = 0usize;
            let mut after_double_dash = false;

            while i < args.len() {
                let arg = &args[i];
                if after_double_dash {
                    positional.push(arg.clone());
                    i += 1;
                    continue;
                }
                if arg == "--" {
                    after_double_dash = true;
                    i += 1;
                    continue;
                }
                if let Some(long_part) = arg.strip_prefix("--") {
                    if let Some((name, val)) = long_part.split_once('=') {
                        if let Some(opt) = self.options.iter().find(|o| o.name == name) {
                            explicit_options.insert(opt.name.clone());
                            values.insert(opt.name.clone(), val.to_owned());
                        } else if self.flags.iter().any(|f| f.name == name) {
                            return Err(ParseError::new(format!(
                                "flag '--{name}' does not take a value"
                            )));
                        } else {
                            return Err(ParseError::new(format!("unknown option '--{name}'")));
                        }
                    } else if let Some(flag) = self.flags.iter().find(|f| f.name == long_part) {
                        flags.insert(flag.name.clone());
                    } else if let Some(opt) = self.options.iter().find(|o| o.name == long_part) {
                        i += 1;
                        let val = args.get(i).ok_or_else(|| {
                            ParseError::new(format!("option '--{long_part}' requires a value"))
                        })?;
                        explicit_options.insert(opt.name.clone());
                        values.insert(opt.name.clone(), val.clone());
                    } else {
                        return Err(ParseError::new(format!("unknown argument '--{long_part}'")));
                    }
                    i += 1;
                    continue;
                }
                if arg.starts_with('-') && arg.len() > 1 {
                    let short_part = &arg[1..];
                    if let Some((short_name, val)) = short_part.split_once('=') {
                        if let Some(opt) = self
                            .options
                            .iter()
                            .find(|o| !o.short.is_empty() && o.short == short_name)
                        {
                            explicit_options.insert(opt.name.clone());
                            values.insert(opt.name.clone(), val.to_owned());
                        } else if self
                            .flags
                            .iter()
                            .any(|f| !f.short.is_empty() && f.short == short_name)
                        {
                            return Err(ParseError::new(format!(
                                "flag '-{short_name}' does not take a value"
                            )));
                        } else {
                            return Err(ParseError::new(format!("unknown option '-{short_name}'")));
                        }
                    } else if let Some(flag) = self
                        .flags
                        .iter()
                        .find(|f| !f.short.is_empty() && f.short == short_part)
                    {
                        flags.insert(flag.name.clone());
                    } else if let Some(opt) = self
                        .options
                        .iter()
                        .find(|o| !o.short.is_empty() && o.short == short_part)
                    {
                        i += 1;
                        let val = args.get(i).ok_or_else(|| {
                            ParseError::new(format!("option '-{short_part}' requires a value"))
                        })?;
                        explicit_options.insert(opt.name.clone());
                        values.insert(opt.name.clone(), val.clone());
                    } else if short_part.chars().count() > 1 {
                        // Combined short flags like `-vf`.
                        for ch in short_part.chars() {
                            let mut buf = [0u8; 4];
                            let s: &str = ch.encode_utf8(&mut buf);
                            if let Some(flag) = self
                                .flags
                                .iter()
                                .find(|f| !f.short.is_empty() && f.short == s)
                            {
                                flags.insert(flag.name.clone());
                            } else {
                                return Err(ParseError::new(format!("unknown flag '-{s}'")));
                            }
                        }
                    } else {
                        return Err(ParseError::new(format!("unknown flag '-{short_part}'")));
                    }
                    i += 1;
                    continue;
                }

                positional.push(arg.clone());
                i += 1;
            }

            Ok(ParsedArgs {
                flags,
                explicit_options,
                values,
                positional,
            })
        }
    }

    impl ParsedArgs {
        /// Returns `true` if the flag was set or the option was explicitly passed.
        pub fn has(&self, name: &str) -> bool {
            let key = name.trim_start_matches('-');
            self.flags.contains(key) || self.explicit_options.contains(key)
        }

        /// Returns the value of an option (including its default), or `None` if unknown.
        pub fn get(&self, name: &str) -> Option<String> {
            let key = name.trim_start_matches('-');
            self.values.get(key).cloned()
        }

        /// Returns the positional arguments in order.
        pub fn positional(&self) -> Vec<String> {
            self.positional.clone()
        }
    }
}

pub mod log {
    use std::sync::atomic::{AtomicU8, Ordering};

    const LEVEL_DEBUG: u8 = 0;
    const LEVEL_INFO: u8 = 1;
    const LEVEL_WARN: u8 = 2;
    const LEVEL_ERROR: u8 = 3;
    const LEVEL_OFF: u8 = 4;

    static LOG_LEVEL: AtomicU8 = AtomicU8::new(LEVEL_INFO);

    /// Sets the global minimum log level (`"debug"`, `"info"`, `"warn"`, `"error"`, `"off"`).
    pub fn set_level(level: &str) {
        let code = match level.trim().to_ascii_lowercase().as_str() {
            "debug" => LEVEL_DEBUG,
            "info" => LEVEL_INFO,
            "warn" | "warning" => LEVEL_WARN,
            "error" => LEVEL_ERROR,
            "off" | "none" => LEVEL_OFF,
            _ => LEVEL_INFO,
        };
        LOG_LEVEL.store(code, Ordering::Relaxed);
    }

    /// Returns the current global log level code (for internal/testing inspection).
    #[inline]
    pub(crate) fn current_level_code() -> u8 {
        LOG_LEVEL.load(Ordering::Relaxed)
    }

    /// Logs a debug message to stderr if the active level is `debug`.
    pub fn debug(msg: &str) {
        if current_level_code() == LEVEL_DEBUG {
            eprintln!("[DEBUG] {msg}");
        }
    }

    /// Logs an informational message to stderr if the active level is `info` or lower.
    pub fn info(msg: &str) {
        if current_level_code() <= LEVEL_INFO {
            eprintln!("[INFO] {msg}");
        }
    }

    /// Logs a warning message to stderr if the active level is `warn` or lower.
    pub fn warn(msg: &str) {
        if current_level_code() <= LEVEL_WARN {
            eprintln!("[WARN] {msg}");
        }
    }

    /// Logs an error message to stderr if the active level is `error` or lower.
    pub fn error(msg: &str) {
        if current_level_code() <= LEVEL_ERROR {
            eprintln!("[ERROR] {msg}");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::time::{Duration, Instant};

    use super::{cli, encoding, hash, log, rand, regex};

    #[test]
    fn regex_core_syntax_and_methods() {
        let re = regex::Regex::compile(r"^\d{2,4}-[a-zA-Z_]+$").unwrap();
        assert!(re.is_match("42-hello_world"));
        assert!(!re.is_match("1-hello"));
        assert!(!re.is_match("12345-hello"));
        assert!(!re.is_match("42-hello!"));

        let digits = regex::Regex::compile(r"\d+").unwrap();
        assert_eq!(digits.find("abc 123 def 456"), Some("123".to_owned()));
        assert_eq!(
            digits.find_all("a1 b22 c333"),
            vec!["1".to_owned(), "22".to_owned(), "333".to_owned()]
        );
        assert_eq!(digits.replace_all("a1 b22", "#"), "a# b#");

        let ws = regex::Regex::compile(r"[,\s]+").unwrap();
        assert_eq!(
            ws.split("one, two  three"),
            vec!["one".to_owned(), "two".to_owned(), "three".to_owned()]
        );

        let neg = regex::Regex::compile(r"^[^0-9]+$").unwrap();
        assert!(neg.is_match("abc"));
        assert!(!neg.is_match("a1c"));

        let alt = regex::Regex::compile(r"(cat|dog)s?").unwrap();
        assert_eq!(
            alt.find_all("cat and dogs"),
            vec!["cat".to_owned(), "dogs".to_owned()]
        );

        let exact = regex::Regex::compile(r"a{3}\.\w+\W\S\D").unwrap();
        assert!(exact.is_match("aaa.bc!xy"));

        assert!(regex::Regex::compile("[unclosed").is_err());
        assert!(regex::Regex::compile("(unclosed").is_err());
        assert!(regex::Regex::compile("*bad").is_err());
        assert!(regex::Regex::compile("[z-a]").is_err());
        assert!(regex::Regex::compile("a{5,2}").is_err());
    }

    #[test]
    fn regex_redos_immunity_linear_time() {
        let re = regex::Regex::compile("(a+)+b").unwrap();
        let evil = "a".repeat(100);
        let start = Instant::now();
        let matched = re.is_match(&evil);
        let elapsed = start.elapsed();
        assert!(!matched);
        assert!(
            elapsed < Duration::from_millis(5),
            "ReDoS check took too long: {elapsed:?}"
        );
        assert!(re.is_match(&format!("{evil}b")));
    }

    #[test]
    fn rand_deterministic_seeded_and_helpers() {
        let mut r1 = rand::Rng::seeded(42);
        let mut r2 = rand::Rng::seeded(42);
        for _ in 0..20 {
            assert_eq!(r1.next_int(), r2.next_int());
            assert_eq!(r1.range(10, 20), r2.range(10, 20));
            assert_eq!(r1.next_f64().to_bits(), r2.next_f64().to_bits());
            assert_eq!(r1.next_bool(), r2.next_bool());
        }

        let mut r3 = rand::Rng::seeded(99);
        for _ in 0..100 {
            let v = r3.range(-5, 5);
            assert!((-5..5).contains(&v));
            let f = r3.next_f64();
            assert!((0.0..1.0).contains(&f));
        }

        let items = vec![1, 2, 3, 4, 5];
        let sh = rand::shuffle(&items);
        let s1: HashSet<_> = items.iter().copied().collect();
        let s2: HashSet<_> = sh.iter().copied().collect();
        assert_eq!(s1, s2);
        assert!(rand::choice(&items).is_some());
        assert!(rand::choice::<i32>(&[]).is_none());
        let ri = rand::randint(0, 10);
        assert!((0..10).contains(&ri));
        let rf = rand::random();
        assert!((0.0..1.0).contains(&rf));
    }

    #[test]
    fn hash_nist_sha256_fnv1a_and_uuid() {
        assert_eq!(
            hash::sha256(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hash::sha256("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hash::sha256("abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );

        assert_eq!(hash::fnv1a(""), -3750763034362895579_i64);
        assert_ne!(hash::fnv1a("hello"), hash::fnv1a("world"));

        let u1 = hash::uuid_v4();
        let u2 = hash::uuid_v4();
        assert_ne!(u1, u2);
        assert_eq!(u1.len(), 36);
        assert_eq!(&u1[14..15], "4");
        let variant_char = u1.chars().nth(19).unwrap();
        assert!(matches!(variant_char, '8' | '9' | 'a' | 'b'));
    }

    #[test]
    fn encoding_rfc_vectors_and_errors() {
        assert_eq!(encoding::hex_encode("hello"), "68656c6c6f");
        assert_eq!(encoding::hex_decode("68656C6C6F").unwrap(), "hello");
        assert!(encoding::hex_decode("abc").is_err());
        assert!(encoding::hex_decode("zzzz").is_err());

        // RFC 4648 vectors
        let b64_vectors = [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ];
        for (plain, encoded) in b64_vectors {
            assert_eq!(encoding::base64_encode(plain), encoded);
            assert_eq!(encoding::base64_decode(encoded).unwrap(), plain);
        }
        assert!(encoding::base64_decode("abc").is_err());
        assert!(encoding::base64_decode("====").is_err());

        // RFC 3986 URL encoding
        assert_eq!(
            encoding::url_encode("hello world/a?b=1&c=~"),
            "hello%20world%2Fa%3Fb%3D1%26c%3D~"
        );
        assert_eq!(
            encoding::url_decode("hello%20world%2Fa%3Fb%3D1%26c%3D~").unwrap(),
            "hello world/a?b=1&c=~"
        );
        assert!(encoding::url_decode("bad%2").is_err());
        assert!(encoding::url_decode("bad%ZZ").is_err());
    }

    #[test]
    fn cli_parser_flags_options_and_positionals() {
        let mut parser = cli::ArgParser::new("baguette-app");
        parser.flag("verbose", "v", "Enable verbose logs");
        parser.flag("dry-run", "n", "Dry run");
        parser.option("output", "o", "out.txt", "Output file");
        parser.option("count", "c", "1", "Repeat count");

        let args = vec![
            "-v".to_owned(),
            "--output".to_owned(),
            "result.json".to_owned(),
            "input1.bag".to_owned(),
            "--".to_owned(),
            "--not-a-flag".to_owned(),
        ];
        let parsed = parser.parse(&args).unwrap();
        assert!(parsed.has("verbose"));
        assert!(!parsed.has("dry-run"));
        assert!(parsed.has("output"));
        assert!(!parsed.has("count"));
        assert_eq!(parsed.get("output"), Some("result.json".to_owned()));
        assert_eq!(parsed.get("count"), Some("1".to_owned()));
        assert_eq!(parsed.get("missing"), None);
        assert_eq!(
            parsed.positional(),
            vec!["input1.bag".to_owned(), "--not-a-flag".to_owned()]
        );

        assert!(parser.parse(&["--unknown".to_owned()]).is_err());
        assert!(parser.parse(&["--output".to_owned()]).is_err());
    }

    #[test]
    fn log_levels_update_cleanly() {
        log::set_level("debug");
        assert_eq!(log::current_level_code(), 0);
        log::debug("d");
        log::info("i");
        log::warn("w");
        log::error("e");
        log::set_level("error");
        assert_eq!(log::current_level_code(), 3);
        log::debug("suppressed");
        log::info("suppressed");
        log::warn("suppressed");
        log::set_level("info");
        assert_eq!(log::current_level_code(), 1);
    }
}
