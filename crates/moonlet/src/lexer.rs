//! The lexer: source bytes into tokens, after §3.1 of the Lua 5.4 manual.

use crate::compiler::CompileError;
use crate::heap::{Bytes, Mem, MemoryError, Temporary};
use crate::number;
use std::rc::Rc;

#[derive(Clone, Debug)]
pub(crate) enum Name<'a> {
    Source(&'a [u8]),
    Decoded(Rc<(Bytes, Temporary)>),
}

impl std::ops::Deref for Name<'_> {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Name::Source(bytes) => bytes,
            Name::Decoded(buf) => &buf.0,
        }
    }
}

impl PartialEq for Name<'_> {
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}

fn append(mem: &Mem, buf: &mut Bytes, bytes: &[u8], extra: usize) -> Result<(), MemoryError> {
    let need = buf
        .len()
        .checked_add(bytes.len())
        .and_then(|n| n.checked_add(extra))
        .ok_or(MemoryError)?;
    if need > buf.data.capacity() {
        buf.grow(buf.growth(mem, need)?)?;
    }
    buf.data.extend_from_slice(bytes);
    Ok(())
}

fn string<'a>(mem: &Mem, mut buf: Bytes, tail: &'a [u8]) -> Result<Name<'a>, CompileError> {
    if buf.data.capacity() == 0 {
        return Ok(Name::Source(tail));
    }
    append(mem, &mut buf, tail, 0)?;
    let charge = mem.temporary(size_of::<(Bytes, Temporary)>() + 2 * size_of::<usize>())?;
    Ok(Name::Decoded(Rc::new((buf, charge))))
}

/// A token of Lua source.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Tok<'a> {
    // Reserved words.
    And,
    Break,
    Do,
    Else,
    Elseif,
    End,
    False,
    For,
    Function,
    Goto,
    If,
    In,
    Local,
    Nil,
    Not,
    Or,
    Repeat,
    Return,
    Then,
    True,
    Until,
    While,
    // Symbols of more than one byte.
    IDiv,
    Concat,
    Dots,
    Eq,
    Ge,
    Le,
    Ne,
    Shl,
    Shr,
    DbColon,
    /// A symbol of one byte: `+ - * / % ^ # & ~ | < > = ( ) { } [ ] ; : , .`
    Char(u8),
    Name(&'a [u8]),
    Str(Name<'a>),
    Int(i64),
    Float(f64),
    Eof,
}

const RESERVED: [(&[u8], Tok<'static>); 22] = [
    (b"and", Tok::And),
    (b"break", Tok::Break),
    (b"do", Tok::Do),
    (b"else", Tok::Else),
    (b"elseif", Tok::Elseif),
    (b"end", Tok::End),
    (b"false", Tok::False),
    (b"for", Tok::For),
    (b"function", Tok::Function),
    (b"goto", Tok::Goto),
    (b"if", Tok::If),
    (b"in", Tok::In),
    (b"local", Tok::Local),
    (b"nil", Tok::Nil),
    (b"not", Tok::Not),
    (b"or", Tok::Or),
    (b"repeat", Tok::Repeat),
    (b"return", Tok::Return),
    (b"then", Tok::Then),
    (b"true", Tok::True),
    (b"until", Tok::Until),
    (b"while", Tok::While),
];

impl Tok<'_> {
    /// How an error message names this token, without its source text.
    pub(crate) fn describe(&self) -> String {
        let fixed = match self {
            Tok::IDiv => "//",
            Tok::Concat => "..",
            Tok::Dots => "...",
            Tok::Eq => "==",
            Tok::Ge => ">=",
            Tok::Le => "<=",
            Tok::Ne => "~=",
            Tok::Shl => "<<",
            Tok::Shr => ">>",
            Tok::DbColon => "::",
            Tok::Eof => return "<eof>".into(),
            Tok::Char(c) => {
                return if c.is_ascii_graphic() || *c == b' ' {
                    format!("'{}'", *c as char)
                } else {
                    format!("'<\\{c}>'")
                };
            }
            Tok::Name(_) => "<name>",
            Tok::Str(_) => "<string>",
            Tok::Int(_) => "<integer>",
            Tok::Float(_) => "<number>",
            reserved => {
                for (word, tok) in &RESERVED {
                    if tok == reserved {
                        return format!("'{}'", crate::text::lossless(word));
                    }
                }
                "?"
            }
        };
        if matches!(
            self,
            Tok::Name(_) | Tok::Str(_) | Tok::Int(_) | Tok::Float(_)
        ) {
            fixed.into()
        } else {
            format!("'{fixed}'")
        }
    }
}

/// A token with where it is.
#[derive(Clone, Debug)]
pub(crate) struct Token<'a> {
    pub tok: Tok<'a>,
    /// The line the token ends on.
    pub line: u32,
    /// Where its text starts and ends in the source, for "near" in errors.
    pub start: usize,
    pub end: usize,
}

/// An error of the lexer or the parser: a message, the line, and the text
/// the error is near (already quoted), if any.
#[derive(Debug)]
pub(crate) struct Diagnostic {
    pub _charge: Option<Temporary>,
    /// 0 for an error with no position (see `stack_overflow`).
    pub line: u32,
    pub message: String,
    pub near: Option<String>,
}

pub(crate) type SyntaxError = Box<Diagnostic>;

/// Delimiters and decoded bytes form one token. Lua stops quoting at its first zero.
pub(crate) fn quoted_token(
    mem: &Mem,
    first: &[u8],
    body: &[u8],
    last: &[u8],
) -> Result<Bytes, MemoryError> {
    use crate::text::{Quoted, quoted_name};
    let text = quoted_name(body);
    let tail = if text.0.len() == body.len() {
        last
    } else {
        &[]
    };
    Bytes::utf8(
        mem,
        format_args!("'{}{}{}'", Quoted(first), text, quoted_name(tail)),
    )
}

impl Diagnostic {
    pub(crate) fn formatted(mem: &Mem, line: u32, args: std::fmt::Arguments<'_>) -> CompileError {
        let Ok(buf) = Bytes::utf8(mem, args) else {
            return CompileError::Memory;
        };
        let (message, _charge) = buf.into_text();
        crate::cov::hit_message(&message);
        CompileError::Syntax(Box::new(Diagnostic {
            line,
            message,
            near: None,
            _charge,
        }))
    }

    /// Source nested too deep. C Lua raises this as a run-time error inside
    /// `load`, a C function, so its message carries no position.
    pub(crate) fn stack_overflow() -> SyntaxError {
        Box::new(Diagnostic {
            _charge: None,
            line: 0,
            message: "C stack overflow".into(),
            near: None,
        })
    }
}

pub(crate) struct Lexer<'a> {
    src: &'a [u8],
    pos: usize,
    line: u32,
}

fn is_name_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_'
}

fn is_name_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

fn is_newline(c: u8) -> bool {
    c == b'\n' || c == b'\r'
}

/// Spaces as C's `isspace` sees them.
pub(crate) fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

impl<'a> Lexer<'a> {
    pub(crate) fn new(src: &'a [u8]) -> Self {
        Lexer {
            src,
            pos: 0,
            line: 1,
        }
    }

    pub(crate) fn source(&self) -> &'a [u8] {
        self.src
    }

    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    fn peek_at(&self, ahead: usize) -> Option<u8> {
        self.src.get(self.pos + ahead).copied()
    }

    fn error(
        &self,
        mem: &Mem,
        start: usize,
        prefix: Option<(u8, &[u8])>,
        message: &str,
    ) -> CompileError {
        crate::cov::hit_message(message);
        let end = self.pos.min(self.src.len());
        let raw = &self.src[start.min(end)..end];
        // A bad escape remains raw after the already translated string.
        let near = match prefix {
            Some((q, bytes)) => quoted_token(mem, &[q], bytes, raw),
            None => quoted_token(mem, &[], raw, &[]),
        };
        let Ok(buf) = near else {
            return CompileError::Memory;
        };
        let (near, charge) = buf.into_text();
        CompileError::Syntax(Box::new(Diagnostic {
            line: self.line,
            message: message.into(),
            near: Some(near),
            _charge: charge,
        }))
    }

    fn error_at_eof(&self, message: impl Into<String>) -> SyntaxError {
        Box::new(Diagnostic {
            _charge: None,
            line: self.line,
            message: message.into(),
            near: Some("<eof>".into()),
        })
    }

    /// Skips one newline sequence (`\n`, `\r`, `\n\r` or `\r\n`) and counts it.
    fn newline(&mut self) {
        let first = self.src[self.pos];
        self.pos += 1;
        if let Some(next) = self.peek()
            && is_newline(next)
            && next != first
        {
            self.pos += 1;
        }
        self.line += 1;
    }

    /// The next token.
    pub(crate) fn next_token(&mut self, mem: &Mem) -> Result<Token<'a>, CompileError> {
        loop {
            let Some(c) = self.peek() else {
                return Ok(Token {
                    tok: Tok::Eof,
                    line: self.line,
                    start: self.pos,
                    end: self.pos,
                });
            };
            match c {
                b'\n' | b'\r' => self.newline(),
                b' ' | b'\t' | 0x0b | 0x0c => self.pos += 1,
                b'-' if self.peek_at(1) == Some(b'-') => {
                    self.pos += 2;
                    if self.peek() == Some(b'[')
                        && let Some(level) = self.long_bracket_level()
                    {
                        self.long_string(mem, level, true)?;
                        continue;
                    }
                    while let Some(c) = self.peek() {
                        if is_newline(c) {
                            break;
                        }
                        self.pos += 1;
                    }
                }
                _ => break,
            }
        }
        let start = self.pos;
        let tok = self.token(mem, start)?;
        Ok(Token {
            tok,
            // The line where the token ends, as C Lua reports it.
            line: self.line,
            start,
            end: self.pos,
        })
    }

    fn token(&mut self, mem: &Mem, start: usize) -> Result<Tok<'a>, CompileError> {
        let c = self.src[self.pos];
        let two = |lexer: &mut Self, second: u8, long: Tok<'a>, short: Tok<'a>| {
            lexer.pos += 1;
            if lexer.peek() == Some(second) {
                lexer.pos += 1;
                long
            } else {
                short
            }
        };
        Ok(match c {
            b'[' => match self.long_bracket_level() {
                Some(level) => Tok::Str(self.long_string(mem, level, false)?),
                None => {
                    // `[=` without a second `[` is a bad delimiter.
                    if self.peek_at(1) == Some(b'=') {
                        let mut ahead = self.pos + 1;
                        while self.src.get(ahead) == Some(&b'=') {
                            ahead += 1;
                        }
                        self.pos = ahead;
                        return Err(self.error(mem, start, None, "invalid long string delimiter"));
                    }
                    self.pos += 1;
                    Tok::Char(b'[')
                }
            },
            b'=' => two(self, b'=', Tok::Eq, Tok::Char(b'=')),
            b'<' => {
                self.pos += 1;
                match self.peek() {
                    Some(b'=') => {
                        self.pos += 1;
                        Tok::Le
                    }
                    Some(b'<') => {
                        self.pos += 1;
                        Tok::Shl
                    }
                    _ => Tok::Char(b'<'),
                }
            }
            b'>' => {
                self.pos += 1;
                match self.peek() {
                    Some(b'=') => {
                        self.pos += 1;
                        Tok::Ge
                    }
                    Some(b'>') => {
                        self.pos += 1;
                        Tok::Shr
                    }
                    _ => Tok::Char(b'>'),
                }
            }
            b'/' => two(self, b'/', Tok::IDiv, Tok::Char(b'/')),
            b'~' => two(self, b'=', Tok::Ne, Tok::Char(b'~')),
            b':' => two(self, b':', Tok::DbColon, Tok::Char(b':')),
            b'"' | b'\'' => Tok::Str(self.short_string(mem, c)?),
            b'.' => {
                if self.peek_at(1) == Some(b'.') {
                    if self.peek_at(2) == Some(b'.') {
                        self.pos += 3;
                        Tok::Dots
                    } else {
                        self.pos += 2;
                        Tok::Concat
                    }
                } else if self.peek_at(1).is_some_and(|d| d.is_ascii_digit()) {
                    self.numeral(mem, start)?
                } else {
                    self.pos += 1;
                    Tok::Char(b'.')
                }
            }
            b'0'..=b'9' => self.numeral(mem, start)?,
            c if is_name_start(c) => {
                while self.peek().is_some_and(is_name_char) {
                    self.pos += 1;
                }
                let word = &self.src[start..self.pos];
                // No single-letter name can be a reserved word.
                if word.len() == 1 {
                    return Ok(Tok::Name(word));
                }
                for (reserved, tok) in &RESERVED {
                    if *reserved == word {
                        return Ok(tok.clone());
                    }
                }
                Tok::Name(word)
            }
            other => {
                self.pos += 1;
                Tok::Char(other)
            }
        })
    }

    /// At a `[`: the level of a long bracket that opens here, if one does.
    /// Leaves the position after the opening bracket when there is one.
    fn long_bracket_level(&mut self) -> Option<usize> {
        let mut ahead = self.pos + 1;
        let mut level = 0;
        while self.src.get(ahead) == Some(&b'=') {
            level += 1;
            ahead += 1;
        }
        if self.src.get(ahead) == Some(&b'[') {
            self.pos = ahead + 1;
            Some(level)
        } else {
            None
        }
    }

    fn long_string(
        &mut self,
        mem: &Mem,
        level: usize,
        comment: bool,
    ) -> Result<Name<'a>, CompileError> {
        let first_line = self.line;
        let mut out = Bytes::default();
        // A newline right after the opening bracket is not part of it.
        if self.peek().is_some_and(is_newline) {
            self.newline();
        }
        let mut from = self.pos;
        loop {
            let Some(c) = self.peek() else {
                let what = if comment { "comment" } else { "string" };
                return Err(self
                    .error_at_eof(format!(
                        "unfinished long {what} (starting at line {first_line})"
                    ))
                    .into());
            };
            match c {
                b']' => {
                    let mut ahead = self.pos + 1;
                    let mut closing = 0;
                    while self.src.get(ahead) == Some(&b'=') {
                        closing += 1;
                        ahead += 1;
                    }
                    if closing == level && self.src.get(ahead) == Some(&b']') {
                        let tail = &self.src[from..self.pos];
                        self.pos = ahead + 1;
                        return string(mem, out, tail);
                    }
                    self.pos += 1;
                }
                b'\n' | b'\r' => {
                    let end = self.pos;
                    self.newline();
                    if !comment && (c != b'\n' || self.pos != end + 1) {
                        append(mem, &mut out, &self.src[from..end], 1)?;
                        out.data.push(b'\n');
                        from = self.pos;
                    }
                }
                _ => {
                    self.pos += 1;
                }
            }
        }
    }

    fn short_string(&mut self, mem: &Mem, quote: u8) -> Result<Name<'a>, CompileError> {
        self.pos += 1;
        let mut out = Bytes::default();
        let mut from = self.pos;
        loop {
            let Some(c) = self.peek() else {
                return Err(self.error_at_eof("unfinished string").into());
            };
            match c {
                c if c == quote => {
                    self.pos += 1;
                    return string(mem, out, &self.src[from..self.pos - 1]);
                }
                b'\n' | b'\r' => {
                    return Err(self.error(mem, from, Some((quote, &out)), "unfinished string"));
                }
                b'\\' => {
                    append(mem, &mut out, &self.src[from..self.pos], 6)?;
                    self.escape(mem, &mut out.data, quote)?;
                    from = self.pos;
                }
                _ => {
                    self.pos += 1;
                }
            }
        }
    }

    fn escape(&mut self, mem: &Mem, out: &mut Vec<u8>, quote: u8) -> Result<(), CompileError> {
        let start = self.pos;
        self.pos += 1; // the backslash
        let Some(c) = self.peek() else {
            return Err(self.error_at_eof("unfinished string").into());
        };
        let simple = match c {
            b'a' => Some(7),
            b'b' => Some(8),
            b'f' => Some(12),
            b'n' => Some(b'\n'),
            b'r' => Some(b'\r'),
            b't' => Some(b'\t'),
            b'v' => Some(11),
            b'\\' => Some(b'\\'),
            b'"' => Some(b'"'),
            b'\'' => Some(b'\''),
            _ => None,
        };
        if let Some(byte) = simple {
            out.push(byte);
            self.pos += 1;
            return Ok(());
        }
        match c {
            b'\n' | b'\r' => {
                out.push(b'\n');
                self.newline();
            }
            b'x' => {
                self.pos += 1;
                let mut value = 0u8;
                for _ in 0..2 {
                    match self.peek().and_then(|d| (d as char).to_digit(16)) {
                        Some(d) => {
                            value = value * 16 + d as u8;
                            self.pos += 1;
                        }
                        None => {
                            if self.peek().is_some() {
                                self.pos += 1;
                            }
                            return Err(self.error(
                                mem,
                                start,
                                Some((quote, out)),
                                "hexadecimal digit expected",
                            ));
                        }
                    }
                }
                out.push(value);
            }
            b'z' => {
                self.pos += 1;
                while let Some(c) = self.peek() {
                    if is_newline(c) {
                        self.newline();
                    } else if is_space(c) {
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
            }
            b'u' => {
                self.pos += 1;
                if self.peek() != Some(b'{') {
                    if self.peek().is_some() {
                        self.pos += 1;
                    }
                    return Err(self.error(mem, start, Some((quote, out)), "missing '{'"));
                }
                self.pos += 1;
                let mut value: u64 = 0;
                let mut digits = 0;
                while let Some(d) = self.peek().and_then(|d| (d as char).to_digit(16)) {
                    value = value * 16 + u64::from(d);
                    digits += 1;
                    self.pos += 1;
                    if value > 0x7FFF_FFFF {
                        return Err(self.error(
                            mem,
                            start,
                            Some((quote, out)),
                            "UTF-8 value too large",
                        ));
                    }
                }
                if digits == 0 {
                    if self.peek().is_some() {
                        self.pos += 1;
                    }
                    return Err(self.error(
                        mem,
                        start,
                        Some((quote, out)),
                        "hexadecimal digit expected",
                    ));
                }
                if self.peek() != Some(b'}') {
                    if self.peek().is_some() {
                        self.pos += 1;
                    }
                    return Err(self.error(mem, start, Some((quote, out)), "missing '}'"));
                }
                self.pos += 1;
                utf8_encode(value as u32, out);
            }
            b'0'..=b'9' => {
                let mut value: u32 = 0;
                for _ in 0..3 {
                    match self.peek() {
                        Some(d) if d.is_ascii_digit() => {
                            value = value * 10 + u32::from(d - b'0');
                            self.pos += 1;
                        }
                        _ => break,
                    }
                }
                if value > 255 {
                    if self.peek().is_some() {
                        self.pos += 1;
                    }
                    return Err(self.error(
                        mem,
                        start,
                        Some((quote, out)),
                        "decimal escape too large",
                    ));
                }
                out.push(value as u8);
            }
            _ => {
                self.pos += 1;
                return Err(self.error(mem, start, Some((quote, out)), "invalid escape sequence"));
            }
        }
        Ok(())
    }

    fn numeral(&mut self, mem: &Mem, start: usize) -> Result<Tok<'a>, CompileError> {
        let mut exponent: &[u8] = b"Ee";
        if self.src[self.pos] == b'0' && matches!(self.peek_at(1), Some(b'x' | b'X')) {
            self.pos += 2;
            exponent = b"Pp";
        }
        loop {
            match self.peek() {
                Some(c) if exponent.contains(&c) => {
                    self.pos += 1;
                    if matches!(self.peek(), Some(b'+' | b'-')) {
                        self.pos += 1;
                    }
                }
                Some(c) if c.is_ascii_hexdigit() || c == b'.' => self.pos += 1,
                _ => break,
            }
        }
        // A numeral touching a letter or `_` is malformed: as C Lua, that
        // one character is taken to force the error ("near '1_'").
        if self
            .peek()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
        {
            self.pos += 1;
        }
        match number::str_to_number(&self.src[start..self.pos]) {
            Some(number::Number::Int(i)) => Ok(Tok::Int(i)),
            Some(number::Number::Float(f)) => Ok(Tok::Float(f)),
            None => Err(self.error(mem, start, None, "malformed number")),
        }
    }
}

/// Appends `code` as UTF-8, extended to six bytes for values up to 2^31.
pub(crate) fn utf8_encode(code: u32, out: &mut Vec<u8>) {
    if code < 0x80 {
        out.push(code as u8);
        return;
    }
    let mut buf = [0u8; 6];
    let mut n = 0;
    let mut code = code;
    // The most a first byte can hold, for each count of continuation bytes.
    let mut first_max: u32 = 0x3f;
    loop {
        buf[5 - n] = 0x80 | (code & 0x3f) as u8;
        n += 1;
        code >>= 6;
        first_max >>= 1;
        if code <= first_max {
            break;
        }
    }
    let lead = ((!first_max << 1) & 0xff) as u8 | code as u8;
    buf[5 - n] = lead;
    out.extend_from_slice(&buf[5 - n..]);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lex(src: &str) -> Vec<Tok<'_>> {
        let heap = crate::heap::Heap::new();
        let mut lexer = Lexer::new(src.as_bytes());
        let mut out = Vec::new();
        loop {
            let token = lexer.next_token(&heap.mem).unwrap();
            if token.tok == Tok::Eof {
                return out;
            }
            out.push(token.tok);
        }
    }

    fn lex_err(src: &str) -> SyntaxError {
        let heap = crate::heap::Heap::new();
        let mut lexer = Lexer::new(src.as_bytes());
        loop {
            match lexer.next_token(&heap.mem) {
                Ok(t) if t.tok == Tok::Eof => panic!("no error in {src:?}"),
                Ok(_) => {}
                Err(CompileError::Syntax(e)) => return e,
                Err(CompileError::Memory) => panic!(),
            }
        }
    }

    fn s(text: &str) -> Tok<'_> {
        Tok::Str(Name::Source(text.as_bytes()))
    }

    #[test]
    fn malformed_escape_quotes_decoded_prefix() {
        let e = lex_err(r"'x\65\xZ'");
        assert_eq!(e.near.as_deref(), Some(r"''xA\xZ'"));
        let e = lex_err(r"'x\0abc\xZ'");
        assert_eq!(e.near.as_deref(), Some("''x'"));
    }

    #[test]
    fn names_and_reserved_words() {
        assert_eq!(
            lex("local x_1 = nil and goto"),
            vec![
                Tok::Local,
                Tok::Name(b"x_1"),
                Tok::Char(b'='),
                Tok::Nil,
                Tok::And,
                Tok::Goto
            ]
        );
    }

    #[test]
    fn symbols() {
        assert_eq!(
            lex("// .. ... == >= <= ~= << >> :: ~ # [ ]"),
            vec![
                Tok::IDiv,
                Tok::Concat,
                Tok::Dots,
                Tok::Eq,
                Tok::Ge,
                Tok::Le,
                Tok::Ne,
                Tok::Shl,
                Tok::Shr,
                Tok::DbColon,
                Tok::Char(b'~'),
                Tok::Char(b'#'),
                Tok::Char(b'['),
                Tok::Char(b']'),
            ]
        );
    }

    #[test]
    #[allow(clippy::approx_constant)]
    fn numbers() {
        assert_eq!(
            lex("3 345 0xff 0xBEBADA 3.0 3.1416 314.16e-2 0.31416E1 34e1 .5 5."),
            vec![
                Tok::Int(3),
                Tok::Int(345),
                Tok::Int(255),
                Tok::Int(0xBEBADA),
                Tok::Float(3.0),
                Tok::Float(3.1416),
                Tok::Float(3.1416),
                Tok::Float(3.1416),
                Tok::Float(340.0),
                Tok::Float(0.5),
                Tok::Float(5.0),
            ]
        );
        assert_eq!(
            lex("0x0.1E 0xA23p-4 0X1.921FB54442D18P+1"),
            vec![
                Tok::Float(0.1171875),
                Tok::Float(162.1875),
                Tok::Float(std::f64::consts::PI)
            ]
        );
        // Decimal integers that overflow become floats; hex ones wrap.
        assert_eq!(
            lex("9223372036854775808"),
            vec![Tok::Float(9.223372036854776e18)]
        );
        assert_eq!(lex("0xffffffffffffffff"), vec![Tok::Int(-1)]);
        assert_eq!(lex("0x10000000000000000"), vec![Tok::Int(0)]);
    }

    #[test]
    fn malformed_numbers() {
        for bad in ["3x", "3..2", "0xg", "1e", "08f"] {
            let e = lex_err(bad);
            assert_eq!(e.message, "malformed number", "{bad}");
            assert_eq!(e.near.as_deref(), Some(format!("'{bad}'").as_str()));
        }
        // One touching letter or `_` only, as C Lua.
        for (bad, near) in [("1_000", "'1_'"), ("3xyz", "'3x'"), ("0x1gg", "'0x1g'")] {
            assert_eq!(lex_err(bad).near.as_deref(), Some(near), "{bad}");
        }
    }

    #[test]
    fn strings_and_escapes() {
        assert_eq!(lex(r#"'a' "b""#), vec![s("a"), s("b")]);
        assert_eq!(
            lex(r#""\a\b\f\n\r\t\v\\\"\'""#),
            vec![s("\x07\x08\x0c\n\r\t\x0b\\\"'")]
        );
        assert_eq!(lex(r#""\x41\65\066\0""#), vec![s("AAB\0")]);
        assert_eq!(lex("\"a\\z  \n  b\""), vec![s("ab")]);
        assert_eq!(lex("\"a\\\nb\""), vec![s("a\nb")]);
        assert_eq!(lex(r#""\u{48}\u{20AC}""#), vec![s("H€")]);
        assert_eq!(
            lex(r#""\u{7FFFFFFF}""#),
            vec![Tok::Str(Name::Source(&[
                0xFD, 0xBF, 0xBF, 0xBF, 0xBF, 0xBF
            ]))]
        );
    }

    #[test]
    fn long_strings_and_comments() {
        assert_eq!(lex("[[\nabc]]"), vec![s("abc")]);
        assert_eq!(lex("[==[a]]b]=]c]==]"), vec![s("a]]b]=]c")]);
        assert_eq!(lex("[[a\r\nb]]"), vec![s("a\nb")]);
        assert_eq!(lex("-- comment\nx --[[ long\n comment ]] y"), {
            vec![Tok::Name(b"x"), Tok::Name(b"y")]
        });
        assert_eq!(lex("--[==[ ]] ]==] z"), vec![Tok::Name(b"z")]);
    }

    #[test]
    fn line_numbers() {
        let heap = crate::heap::Heap::new();
        let mut lexer = Lexer::new(b"a\nb\r\nc\n\rd\r\re --[[\n]] f");
        let lines: Vec<u32> = std::iter::from_fn(|| {
            let t = lexer.next_token(&heap.mem).unwrap();
            (t.tok != Tok::Eof).then_some(t.line)
        })
        .collect();
        assert_eq!(lines, vec![1, 2, 3, 4, 6, 7]);
    }

    #[test]
    fn errors() {
        let e = lex_err("x = \"abc\ny\"");
        assert_eq!(
            (e.message.as_str(), e.near.as_deref()),
            ("unfinished string", Some("'\"abc'"))
        );
        let e = lex_err("x = \"abc");
        assert_eq!(
            (e.message.as_str(), e.near.as_deref()),
            ("unfinished string", Some("<eof>"))
        );
        let e = lex_err("x = [[abc");
        assert_eq!(e.message, "unfinished long string (starting at line 1)");
        let e = lex_err("--[[ abc");
        assert_eq!(e.message, "unfinished long comment (starting at line 1)");
        assert_eq!(lex_err(r#""\q""#).message, "invalid escape sequence");
        assert_eq!(lex_err(r#""\256""#).message, "decimal escape too large");
        assert_eq!(lex_err(r#""\xg0""#).message, "hexadecimal digit expected");
        assert_eq!(
            lex_err(r#""\u{80000000}""#).message,
            "UTF-8 value too large"
        );
        assert_eq!(lex_err("[==x").message, "invalid long string delimiter");
    }

    #[test]
    fn utf8_lengths() {
        for (code, len) in [
            (0x7f, 1),
            (0x80, 2),
            (0x7ff, 2),
            (0x800, 3),
            (0xffff, 3),
            (0x10000, 4),
            (0x1fffff, 4),
            (0x200000, 5),
            (0x3ffffff, 5),
            (0x4000000, 6),
        ] {
            let mut out = Vec::new();
            utf8_encode(code, &mut out);
            assert_eq!(out.len(), len, "{code:x}");
        }
        let mut out = Vec::new();
        utf8_encode(0x20AC, &mut out);
        assert_eq!(out, "€".as_bytes());
    }
}
