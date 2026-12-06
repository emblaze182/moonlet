//! Lua patterns (manual §6.4.1): a backtracking matcher over bytes.
//!
//! Recursion is limited (200 levels, "pattern too complex", as C Lua), and
//! every step of matching is charged to a budget, so a pattern that would
//! backtrack for ages stops at the step limit instead.

/// The most captures a pattern may have.
pub(crate) const MAX_CAPTURES: usize = 32;
/// How deeply the matcher may recurse.
const MAX_DEPTH: u32 = 200;
const ESC: u8 = b'%';
/// Characters that make a pattern more than a plain string.
pub(crate) const SPECIALS: &[u8] = b"^$*+?.([%-";

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum CapLen {
    Len(usize),
    /// `()`: the position, as an integer.
    Position,
    /// Still open while matching.
    Open,
}

#[derive(Debug)]
pub(crate) enum PatError {
    /// A malformed pattern or bad use of captures: the message.
    Bad(String),
    /// The step budget ran out.
    Steps,
}

/// One captured value.
pub(crate) enum Capture<'a> {
    Str(&'a [u8]),
    Position(usize),
}

pub(crate) struct Matcher<'a> {
    src: &'a [u8],
    pat: &'a [u8],
    pub level: usize,
    pub capture: [(usize, CapLen); MAX_CAPTURES],
    depth: u32,
    /// Steps left; below zero the match stops.
    pub budget: i64,
}

fn bad<T>(msg: impl Into<String>) -> Result<T, PatError> {
    Err(PatError::Bad(msg.into()))
}

/// C's character classes in the "C" locale.
fn class_matches(c: u8, class: u8) -> bool {
    let res = match class.to_ascii_lowercase() {
        b'a' => c.is_ascii_alphabetic(),
        b'c' => c < 32 || c == 127,
        b'd' => c.is_ascii_digit(),
        b'g' => c.is_ascii_graphic(),
        b'l' => c.is_ascii_lowercase(),
        b'p' => c.is_ascii_punctuation(),
        b's' => matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c),
        b'u' => c.is_ascii_uppercase(),
        b'w' => c.is_ascii_alphanumeric(),
        b'x' => c.is_ascii_hexdigit(),
        // Deprecated in 5.4, but still there.
        b'z' => c == 0,
        _ => return class == c,
    };
    if class.is_ascii_uppercase() {
        !res
    } else {
        res
    }
}

/// The byte every match of the pattern from `p0` starts with, when it
/// starts with a plain character that must match once or more (not `*`,
/// `-` or `?`, which allow none): a match can only start where that byte
/// is, so a search can jump from one to the next (C Lua tries every
/// position). `None` for anything else: a class, a set, a capture, `.`.
pub(crate) fn first_byte(pat: &[u8], p0: usize) -> Option<u8> {
    let c = *pat.get(p0)?;
    let (lit, next) = match c {
        b'%' => {
            let e = *pat.get(p0 + 1)?;
            if e.is_ascii_alphanumeric() {
                return None;
            }
            (e, p0 + 2)
        }
        b'(' | b')' | b'.' | b'[' | b'^' | b'$' => return None,
        _ => (c, p0 + 1),
    };
    match pat.get(next) {
        Some(b'*' | b'-' | b'?') => None,
        _ => Some(lit),
    }
}

impl<'a> Matcher<'a> {
    pub(crate) fn new(src: &'a [u8], pat: &'a [u8], budget: i64) -> Self {
        Matcher {
            src,
            pat,
            level: 0,
            capture: [(0, CapLen::Open); MAX_CAPTURES],
            depth: 0,
            budget,
        }
    }

    /// The first position from `s` where `b` is, or the end of the
    /// subject. Charged one step per 8 bytes passed over: a byte scan is
    /// cheaper than an attempt to match, but not free.
    pub(crate) fn skip_to(&mut self, s: usize, b: u8) -> usize {
        let rest = self.src.get(s..).unwrap_or(&[]);
        let d = rest.iter().position(|&x| x == b).unwrap_or(rest.len());
        self.budget -= (d / 8) as i64;
        s + d
    }

    /// Ready for a new attempt at another position.
    pub(crate) fn reset(&mut self) {
        self.level = 0;
        self.depth = 0;
    }

    #[inline]
    fn step(&mut self) -> Result<(), PatError> {
        self.budget -= 1;
        if self.budget < 0 {
            return Err(PatError::Steps);
        }
        Ok(())
    }

    /// Where the single-character class at `p` ends.
    fn class_end(&self, p: usize) -> Result<usize, PatError> {
        let pat = self.pat;
        let c = pat[p];
        let mut p = p + 1;
        if c == ESC {
            if p >= pat.len() {
                return bad("malformed pattern (ends with '%')");
            }
            return Ok(p + 1);
        }
        if c == b'[' {
            if pat.get(p) == Some(&b'^') {
                p += 1;
            }
            // The first character may be a ']' itself.
            loop {
                if p >= pat.len() {
                    return bad("malformed pattern (missing ']')");
                }
                let c = pat[p];
                p += 1;
                if c == ESC {
                    if p >= pat.len() {
                        return bad("malformed pattern (missing ']')");
                    }
                    p += 1;
                }
                if pat.get(p) == Some(&b']') {
                    return Ok(p + 1);
                }
                if p >= pat.len() {
                    return bad("malformed pattern (missing ']')");
                }
            }
        }
        Ok(p)
    }

    /// `[set]` from `p` (the '[') to `ec` (the ']').
    fn bracket_matches(&self, c: u8, p: usize, ec: usize) -> bool {
        let pat = self.pat;
        let mut p = p + 1;
        let mut sig = true;
        if pat[p] == b'^' {
            sig = false;
            p += 1;
        }
        while p < ec {
            if pat[p] == ESC {
                p += 1;
                if class_matches(c, pat[p]) {
                    return sig;
                }
                p += 1;
            } else if pat.get(p + 1) == Some(&b'-') && p + 2 < ec {
                if pat[p] <= c && c <= pat[p + 2] {
                    return sig;
                }
                p += 3;
            } else {
                if pat[p] == c {
                    return sig;
                }
                p += 1;
            }
        }
        !sig
    }

    fn single_matches(&self, s: usize, p: usize, ep: usize) -> bool {
        let Some(&c) = self.src.get(s) else {
            return false;
        };
        match self.pat[p] {
            b'.' => true,
            ESC => class_matches(c, self.pat[p + 1]),
            b'[' => self.bracket_matches(c, p, ep - 1),
            lit => lit == c,
        }
    }

    /// Matches the pattern from `p` against the subject from `s`; the end
    /// of the match if it matches.
    pub(crate) fn do_match(&mut self, s: usize, p: usize) -> Result<Option<usize>, PatError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return bad("pattern too complex");
        }
        let r = self.match_inner(s, p);
        self.depth -= 1;
        r
    }

    fn match_inner(&mut self, mut s: usize, mut p: usize) -> Result<Option<usize>, PatError> {
        let pat = self.pat;
        loop {
            self.step()?;
            if p == pat.len() {
                return Ok(Some(s));
            }
            match pat[p] {
                b'(' => {
                    return if pat.get(p + 1) == Some(&b')') {
                        self.start_capture(s, p + 2, CapLen::Position)
                    } else {
                        self.start_capture(s, p + 1, CapLen::Open)
                    };
                }
                b')' => return self.end_capture(s, p + 1),
                b'$' if p + 1 == pat.len() => {
                    return Ok((s == self.src.len()).then_some(s));
                }
                ESC if pat.get(p + 1) == Some(&b'b') => match self.match_balance(s, p + 2)? {
                    Some(e) => {
                        s = e;
                        p += 4;
                        continue;
                    }
                    None => return Ok(None),
                },
                ESC if pat.get(p + 1) == Some(&b'f') => {
                    p += 2;
                    if pat.get(p) != Some(&b'[') {
                        return bad("missing '[' after '%f' in pattern");
                    }
                    let ep = self.class_end(p)?;
                    let prev = if s == 0 { 0 } else { self.src[s - 1] };
                    let cur = self.src.get(s).copied().unwrap_or(0);
                    if !self.bracket_matches(prev, p, ep - 1)
                        && self.bracket_matches(cur, p, ep - 1)
                    {
                        p = ep;
                        continue;
                    }
                    return Ok(None);
                }
                ESC if pat.get(p + 1).is_some_and(|d| d.is_ascii_digit()) => {
                    match self.match_capture(s, pat[p + 1])? {
                        Some(e) => {
                            s = e;
                            p += 2;
                            continue;
                        }
                        None => return Ok(None),
                    }
                }
                _ => {
                    let ep = self.class_end(p)?;
                    let m = self.single_matches(s, p, ep);
                    match pat.get(ep) {
                        Some(b'?') => {
                            if m {
                                if let Some(r) = self.do_match(s + 1, ep + 1)? {
                                    return Ok(Some(r));
                                }
                            }
                            p = ep + 1;
                        }
                        Some(b'+') => {
                            return if m {
                                self.max_expand(s + 1, p, ep)
                            } else {
                                Ok(None)
                            };
                        }
                        Some(b'*') => return self.max_expand(s, p, ep),
                        Some(b'-') => return self.min_expand(s, p, ep),
                        _ => {
                            if !m {
                                return Ok(None);
                            }
                            s += 1;
                            p = ep;
                        }
                    }
                }
            }
        }
    }

    fn max_expand(&mut self, s: usize, p: usize, ep: usize) -> Result<Option<usize>, PatError> {
        let mut i = 0;
        while self.single_matches(s + i, p, ep) {
            self.step()?;
            i += 1;
        }
        // Try the longest first, giving back one at a time.
        loop {
            if let Some(r) = self.do_match(s + i, ep + 1)? {
                return Ok(Some(r));
            }
            if i == 0 {
                return Ok(None);
            }
            i -= 1;
        }
    }

    fn min_expand(&mut self, mut s: usize, p: usize, ep: usize) -> Result<Option<usize>, PatError> {
        loop {
            if let Some(r) = self.do_match(s, ep + 1)? {
                return Ok(Some(r));
            }
            if self.single_matches(s, p, ep) {
                s += 1;
            } else {
                return Ok(None);
            }
        }
    }

    fn start_capture(
        &mut self,
        s: usize,
        p: usize,
        what: CapLen,
    ) -> Result<Option<usize>, PatError> {
        if self.level >= MAX_CAPTURES {
            return bad("too many captures");
        }
        self.capture[self.level] = (s, what);
        self.level += 1;
        let r = self.do_match(s, p)?;
        if r.is_none() {
            self.level -= 1;
        }
        Ok(r)
    }

    fn end_capture(&mut self, s: usize, p: usize) -> Result<Option<usize>, PatError> {
        let Some(l) = (0..self.level)
            .rev()
            .find(|&l| self.capture[l].1 == CapLen::Open)
        else {
            return bad("invalid pattern capture");
        };
        self.capture[l].1 = CapLen::Len(s - self.capture[l].0);
        let r = self.do_match(s, p)?;
        if r.is_none() {
            self.capture[l].1 = CapLen::Open;
        }
        Ok(r)
    }

    fn match_balance(&mut self, s: usize, p: usize) -> Result<Option<usize>, PatError> {
        if p + 1 >= self.pat.len() {
            return bad("malformed pattern (missing arguments to '%b')");
        }
        let (open, close) = (self.pat[p], self.pat[p + 1]);
        if self.src.get(s) != Some(&open) {
            return Ok(None);
        }
        let mut depth = 1;
        let mut i = s + 1;
        while i < self.src.len() {
            self.step()?;
            let c = self.src[i];
            if c == close {
                depth -= 1;
                if depth == 0 {
                    return Ok(Some(i + 1));
                }
            } else if c == open {
                depth += 1;
            }
            i += 1;
        }
        Ok(None)
    }

    fn match_capture(&mut self, s: usize, digit: u8) -> Result<Option<usize>, PatError> {
        // `%0` is index -1: invalid, and reported as `%0`.
        let l = i32::from(digit) - i32::from(b'1');
        let len = match usize::try_from(l)
            .ok()
            .and_then(|l| self.capture.get(l).map(|c| (l, c)))
        {
            Some((l, &(_, CapLen::Len(len)))) if l < self.level => len,
            _ => return bad(format!("invalid capture index %{}", l + 1)),
        };
        let l = l as usize;
        let start = self.capture[l].0;
        let want = &self.src[start..start + len];
        if self.src.len() - s >= len && &self.src[s..s + len] == want {
            Ok(Some(s + len))
        } else {
            Ok(None)
        }
    }

    /// Capture `i` of a match from `s` to `e`; capture 0 is the whole match
    /// when the pattern has no captures.
    pub(crate) fn get_capture(
        &self,
        i: usize,
        s: usize,
        e: usize,
    ) -> Result<Capture<'a>, PatError> {
        if i >= self.level {
            if i == 0 {
                return Ok(Capture::Str(&self.src[s..e]));
            }
            return bad(format!("invalid capture index %{}", i + 1));
        }
        let (start, len) = self.capture[i];
        match len {
            CapLen::Open => bad("unfinished capture"),
            CapLen::Position => Ok(Capture::Position(start + 1)),
            CapLen::Len(len) => Ok(Capture::Str(&self.src[start..start + len])),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The whole match and the captures, as text.
    fn find(s: &str, p: &str) -> Option<(usize, usize, Vec<String>)> {
        let (src, pat) = (s.as_bytes(), p.as_bytes());
        let (anchor, p0) = if pat.first() == Some(&b'^') {
            (true, 1)
        } else {
            (false, 0)
        };
        let mut m = Matcher::new(src, pat, 1_000_000);
        let mut start = 0;
        loop {
            m.reset();
            if let Some(e) = m.do_match(start, p0).unwrap() {
                let caps = (0..m.level)
                    .map(|i| match m.get_capture(i, start, e).unwrap() {
                        Capture::Str(b) => String::from_utf8_lossy(b).into_owned(),
                        Capture::Position(n) => format!("@{n}"),
                    })
                    .collect();
                return Some((start + 1, e, caps));
            }
            if anchor || start >= src.len() {
                return None;
            }
            start += 1;
        }
    }

    #[test]
    fn basics() {
        assert_eq!(find("hello world", "o w"), Some((5, 7, vec![])));
        assert_eq!(find("hello", "l+"), Some((3, 4, vec![])));
        assert_eq!(find("hello", "^h.-o$"), Some((1, 5, vec![])));
        assert_eq!(find("hello", "^e"), None);
        assert_eq!(
            find("  x = 10", "(%w+)%s*=%s*(%d+)"),
            Some((3, 8, vec!["x".into(), "10".into()]))
        );
        assert_eq!(
            find("abc", "()b()"),
            Some((2, 2, vec!["@2".into(), "@3".into()]))
        );
        assert_eq!(
            find("THE (quick) fox", "%((%a+)%)"),
            Some((5, 11, vec!["quick".into()]))
        );
        assert_eq!(find("f(a(b)c)d", "%b()"), Some((2, 8, vec![])));
        assert_eq!(find("THE quick", "%f[%a]%a+"), Some((1, 3, vec![])));
        assert_eq!(
            find("hello hello", "(h%a+) %1"),
            Some((1, 11, vec!["hello".into()]))
        );
        assert_eq!(find("a]b", "[]]"), Some((2, 2, vec![])));
        assert_eq!(find("x-y", "[%-]"), Some((2, 2, vec![])));
        assert_eq!(find("abc123", "[^%a]+"), Some((4, 6, vec![])));
        assert_eq!(find("aaa", "a-b"), None);
        assert_eq!(find("", "x*"), Some((1, 0, vec![])));
    }

    #[test]
    fn errors() {
        let err = |p: &str| {
            let mut m = Matcher::new(b"abc", p.as_bytes(), 1000);
            match m.do_match(0, 0) {
                Err(PatError::Bad(e)) => e,
                other => panic!("{p}: {other:?}"),
            }
        };
        assert_eq!(err("%"), "malformed pattern (ends with '%')");
        assert_eq!(err("[a"), "malformed pattern (missing ']')");
        assert_eq!(err("%1"), "invalid capture index %1");
        assert_eq!(err("a)"), "invalid pattern capture");
        assert_eq!(err("%f"), "missing '[' after '%f' in pattern");
    }

    #[test]
    fn an_open_capture_fails_when_read() {
        let mut m = Matcher::new(b"abc", b"(a", 1000);
        let e = m.do_match(0, 0).unwrap().unwrap();
        assert!(
            matches!(m.get_capture(0, 0, e), Err(PatError::Bad(msg)) if msg == "unfinished capture")
        );
    }

    #[test]
    fn backtracking_is_budgeted() {
        let src = "a".repeat(40);
        let mut m = Matcher::new(src.as_bytes(), b"(a*)*b", 100_000);
        assert!(matches!(
            m.do_match(0, 0),
            Err(PatError::Steps) | Err(PatError::Bad(_)) | Ok(None)
        ));
        let pat = "a?".repeat(30) + &"a".repeat(30);
        let mut m = Matcher::new(src.as_bytes(), pat.as_bytes(), 100_000);
        assert!(matches!(m.do_match(0, 0), Err(PatError::Steps)));
    }
}
