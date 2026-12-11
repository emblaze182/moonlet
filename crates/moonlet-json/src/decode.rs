//! JSON text to Lua values, as lua-cjson reads it: its tokens, its
//! leniency (by the settings) and its messages. Two passes: the first
//! counts the elements of each array and object, so that each table is
//! made at its size; the second reads the tokens and fills the tables as
//! their values come. No recursion: the open arrays and objects are a
//! stack.

use crate::{DecodeSettings, Fail, HANDLE_ROOT, STRING_COPY, Shared, Weight};
use moonlet::{Buffer, Lua, Table, Value};

/// A token, as lua-cjson names it in its messages; `Bad` is text that is
/// no token, with what is wrong with it.
#[derive(Clone, Copy)]
enum Token {
    ObjBegin,
    ObjEnd,
    ArrBegin,
    ArrEnd,
    Str,
    Integer,
    Number,
    Boolean,
    Null,
    Colon,
    Comma,
    End,
    Bad(&'static str),
}

impl Token {
    fn name(self) -> &'static str {
        match self {
            Token::ObjBegin => "T_OBJ_BEGIN",
            Token::ObjEnd => "T_OBJ_END",
            Token::ArrBegin => "T_ARR_BEGIN",
            Token::ArrEnd => "T_ARR_END",
            Token::Str => "T_STRING",
            Token::Integer => "T_INTEGER",
            Token::Number => "T_NUMBER",
            Token::Boolean => "T_BOOLEAN",
            Token::Null => "T_NULL",
            Token::Colon => "T_COLON",
            Token::Comma => "T_COMMA",
            Token::End => "T_END",
            Token::Bad(what) => what,
        }
    }
}

/// What may come next, as lua-cjson's messages name it.
#[derive(Clone, Copy)]
enum Want {
    Value,
    ValueOrArrEnd,
    KeyOrObjEnd,
    Key,
    Colon,
    ArrNext,
    ObjNext,
    End,
}

impl Want {
    fn name(self) -> &'static str {
        match self {
            Want::Value | Want::ValueOrArrEnd => "value",
            Want::KeyOrObjEnd | Want::Key => "object key string",
            Want::Colon => "colon",
            Want::ArrNext => "comma or array end",
            Want::ObjNext => "comma or object end",
            Want::End => "the end",
        }
    }
}

/// An array or object not closed yet, filled as its values come.
struct Open {
    table: Table,
    object: bool,
    /// An array's next index.
    next: i64,
    /// An object's key, waiting for its value.
    key: Value,
}

/// Bytes counted for each open array or object: its entry, its table's
/// handle, and an object's key waiting for its value.
const OPEN_BYTES: usize = size_of::<Open>() + HANDLE_ROOT + STRING_COPY;

/// Steps are charged for each run of this many tokens.
const TOKENS_PER_CHARGE: u64 = 1024;

/// The value of `text`.
pub(crate) fn decode(
    lua: &Lua,
    text: &[u8],
    settings: DecodeSettings,
    shared: &Shared,
) -> Result<Value, Fail> {
    if text.len() >= 2 && (text[0] == 0 || text[1] == 0) {
        return Err(Fail::Text(
            "JSON parser does not support UTF-16 or UTF-32".into(),
        ));
    }
    // A zero byte ends the text, as in lua-cjson.
    let text = &text[..text.iter().position(|&b| b == 0).unwrap_or(text.len())];
    lua.charge_steps(text.len() as u64 / 64)?;
    let mut weight = Weight::new(lua)?;
    let counts = count_elements(text, settings, &mut weight)?;
    let mut lexer = Lexer {
        lua,
        text,
        pos: 0,
        settings,
        scalar: Value::Nil,
        scratch: lua.create_buffer()?,
    };
    let mut open: Vec<Open> = Vec::new();
    let (mut opened, mut held, mut tokens) = (0, 0, 0u64);
    let mut result = Value::Nil;
    let mut want = Want::Value;
    loop {
        let (token, at) = lexer.token()?;
        // A value read whole: a scalar, or an array or object just closed.
        let value = match (want, token) {
            (Want::Value | Want::ValueOrArrEnd, Token::ArrBegin | Token::ObjBegin) => {
                if open.len() >= settings.decode_max_depth {
                    return Err(Fail::Text(format!(
                        "Found too many nested data structures ({}) at character {at}",
                        open.len() + 1
                    )));
                }
                // Sized by the first pass. In a malformed text the count
                // can pass what the decode will put in: `[1`, a million
                // commas and `]` size a table for half a million values,
                // then fail at character 4. The first pass caps each count
                // by the container's bytes, so a table is never larger than
                // a valid text of the same length could fill, and it is
                // counted against the memory limit as any other.
                let n = counts.get(opened).map_or(0, |&n| n as usize);
                opened += 1;
                let object = matches!(token, Token::ObjBegin);
                let table = if object {
                    lua.create_table_with_capacity(0, n)?
                } else {
                    lua.create_table_with_capacity(n, 0)?
                };
                if !object && settings.decode_array_with_array_mt {
                    table.set_metatable(Some(shared.array_mt.clone()))?;
                }
                open.push(Open {
                    table,
                    object,
                    next: 1,
                    key: Value::Nil,
                });
                want = if object {
                    Want::KeyOrObjEnd
                } else {
                    Want::ValueOrArrEnd
                };
                None
            }
            (
                Want::Value | Want::ValueOrArrEnd,
                Token::Str | Token::Integer | Token::Number | Token::Boolean,
            ) => Some(std::mem::take(&mut lexer.scalar)),
            (Want::Value | Want::ValueOrArrEnd, Token::Null) => {
                Some(Value::Function(shared.null.clone()))
            }
            (Want::KeyOrObjEnd | Want::Key, Token::Str) => {
                if let Some(o) = open.last_mut() {
                    o.key = std::mem::take(&mut lexer.scalar);
                }
                want = Want::Colon;
                None
            }
            (Want::Colon, Token::Colon) | (Want::ArrNext, Token::Comma) => {
                want = Want::Value;
                None
            }
            (Want::ObjNext, Token::Comma) => {
                want = Want::Key;
                None
            }
            (Want::ValueOrArrEnd | Want::ArrNext, Token::ArrEnd)
            | (Want::KeyOrObjEnd | Want::ObjNext, Token::ObjEnd) => {
                open.pop().map(|o| Value::Table(o.table))
            }
            (Want::End, Token::End) => break,
            (want, token) => {
                return Err(Fail::Text(format!(
                    "Expected {} but found {} at character {at}",
                    want.name(),
                    token.name()
                )));
            }
        };
        if let Some(v) = value {
            // Where it goes: the innermost open array or object, or the
            // result; and what may follow it.
            want = match open.last_mut() {
                None => {
                    result = v;
                    Want::End
                }
                Some(o) if o.object => {
                    o.table.raw_set(std::mem::take(&mut o.key), v)?;
                    Want::ObjNext
                }
                Some(o) => {
                    o.table.raw_set(o.next, v)?;
                    o.next += 1;
                    Want::ArrNext
                }
            };
        }
        let bytes = counts.capacity() * size_of::<u32>() + open.capacity() * OPEN_BYTES;
        if bytes > held {
            weight.hold(bytes)?;
            held = bytes;
        }
        tokens += 1;
        if tokens % TOKENS_PER_CHARGE == 0 {
            lua.charge_steps(TOKENS_PER_CHARGE)?;
        }
    }
    lua.charge_steps(tokens % TOKENS_PER_CHARGE)?;
    Ok(result)
}

/// An array or object open in the first pass.
struct Counting {
    /// Its place in the counts.
    at: usize,
    /// Where its bracket is in the text.
    start: usize,
    object: bool,
    commas: u32,
    /// Whether anything is in it yet.
    full: bool,
}

/// The number of elements of each array and object, in the order they
/// open: a first pass that follows only brackets, commas, strings and
/// comments, read as the lexer reads them. It stops where the nesting
/// passes the depth limit, as the decode does. The counts are exact for a
/// text that decodes; for one that does not, they only size tables the
/// decode never finishes.
fn count_elements(
    text: &[u8],
    settings: DecodeSettings,
    weight: &mut Weight,
) -> Result<Vec<u32>, Fail> {
    let mut counts: Vec<u32> = Vec::new();
    let mut open: Vec<Counting> = Vec::new();
    let (mut i, mut held) = (0, 0);
    while let Some(&b) = text.get(i) {
        i += 1;
        match b {
            b' ' | b'\t' | b'\n' | b'\r' => continue,
            b'[' | b'{' => {
                if open.len() >= settings.decode_max_depth {
                    break;
                }
                if let Some(o) = open.last_mut() {
                    o.full = true;
                }
                open.push(Counting {
                    at: counts.len(),
                    start: i - 1,
                    object: b == b'{',
                    commas: 0,
                    full: false,
                });
                counts.push(0);
                let bytes =
                    counts.capacity() * size_of::<u32>() + open.capacity() * size_of::<Counting>();
                if bytes > held {
                    weight.hold(bytes)?;
                    held = bytes;
                }
                continue;
            }
            b']' | b'}' => {
                if let Some(o) = open.pop()
                    && let Some(n) = counts.get_mut(o.at)
                {
                    // An element takes 2 bytes at least (`1,`), a pair 5
                    // (`"":1,`).
                    let most = (i - o.start) / if o.object { 5 } else { 2 };
                    let most = u32::try_from(most).unwrap_or(u32::MAX);
                    *n = if o.full {
                        o.commas.saturating_add(1).min(most)
                    } else {
                        0
                    };
                }
                continue;
            }
            b',' => {
                if let Some(o) = open.last_mut() {
                    o.commas = o.commas.saturating_add(1);
                }
                continue;
            }
            b'"' => loop {
                let rest = text.get(i..).unwrap_or_default();
                match quote_or_backslash(rest) {
                    Some(k) if rest[k] == b'\\' => i += k + 2,
                    Some(k) => {
                        i += k + 1;
                        break;
                    }
                    None => {
                        i = text.len();
                        break;
                    }
                }
            },
            b'/' if settings.decode_allow_comment => {
                if let Some((len, _)) = comment(&text[i - 1..]) {
                    i += len - 1;
                    continue;
                }
            }
            _ => {}
        }
        // Anything else is something in the container: a value, or text
        // the decode will refuse.
        if let Some(o) = open.last_mut() {
            o.full = true;
        }
    }
    Ok(counts)
}

/// The length of the comment that starts `s`, and whether it is closed:
/// `/* */`, or `//` to the end of the line. `None` if `s` starts none. The
/// search for `*/` starts after the `/*`, as in lua-cjson.
fn comment(s: &[u8]) -> Option<(usize, bool)> {
    let rest = s.get(2..).unwrap_or_default();
    match s.get(..2)? {
        b"/*" => Some(match rest.windows(2).position(|w| w == b"*/") {
            Some(k) => (2 + k + 2, true),
            None => (s.len(), false),
        }),
        b"//" => {
            let end = rest.iter().position(|&b| b == b'\n');
            Some((end.map_or(s.len(), |k| 2 + k + 1), true))
        }
        _ => None,
    }
}

/// Where the first `"` or `\` of `s` is: the end of a string or an escape.
/// Eight bytes a step: a byte at a time, the loop's cost hangs on where
/// it is placed.
fn quote_or_backslash(s: &[u8]) -> Option<usize> {
    let (words, rest) = s.as_chunks::<8>();
    for (n, word) in words.iter().enumerate() {
        let w = u64::from_le_bytes(*word);
        let found = zero_bytes(w ^ u64::from_le_bytes([b'"'; 8]))
            | zero_bytes(w ^ u64::from_le_bytes([b'\\'; 8]));
        if found != 0 {
            return Some(n * 8 + found.trailing_zeros() as usize / 8);
        }
    }
    let at = rest.iter().position(|&b| b == b'"' || b == b'\\')?;
    Some(words.len() * 8 + at)
}

/// The high bit of each zero byte of `w`, and perhaps of bytes above one:
/// a borrow only travels up, so the lowest bit set is exact.
fn zero_bytes(w: u64) -> u64 {
    w.wrapping_sub(u64::from_le_bytes([1; 8])) & !w & u64::from_le_bytes([0x80; 8])
}

/// Reads the text token by token.
struct Lexer<'a> {
    lua: &'a Lua,
    text: &'a [u8],
    /// The next byte to read.
    pos: usize,
    settings: DecodeSettings,
    /// The value of the last string, number or boolean read.
    scalar: Value,
    /// A string with escapes, as it is decoded.
    scratch: Buffer,
}

impl Lexer<'_> {
    /// The next token and its position, counted from 1 as lua-cjson
    /// counts characters. A bad string's position is where it goes wrong.
    fn token(&mut self) -> Result<(Token, usize), Fail> {
        if let Some(bad) = self.skip_space() {
            return Ok(bad);
        }
        let at = self.pos + 1;
        let Some(&b) = self.text.get(self.pos) else {
            return Ok((Token::End, at));
        };
        self.pos += 1;
        let token = match b {
            b'{' => Token::ObjBegin,
            b'}' => Token::ObjEnd,
            b'[' => Token::ArrBegin,
            b']' => Token::ArrEnd,
            b',' => Token::Comma,
            b':' => Token::Colon,
            b'"' => return self.string(at),
            b't' if self.literal(b"rue") => self.boolean(true),
            b'f' if self.literal(b"alse") => self.boolean(false),
            b'n' if self.literal(b"ull") => Token::Null,
            b'-' | b'0'..=b'9' => self.number(at),
            b'+' | b'i' | b'I' | b'n' | b'N' if self.settings.decode_invalid_numbers => {
                self.number(at)
            }
            _ => Token::Bad("invalid token"),
        };
        Ok((token, at))
    }

    /// Passes over white space, and comments if they are allowed; an
    /// unclosed comment is a bad token at the end of the text.
    fn skip_space(&mut self) -> Option<(Token, usize)> {
        loop {
            match self.text.get(self.pos) {
                Some(b' ' | b'\t' | b'\n' | b'\r') => self.pos += 1,
                Some(b'/') if self.settings.decode_allow_comment => {
                    let (len, closed) = comment(&self.text[self.pos..])?;
                    self.pos += len;
                    if !closed {
                        let unclosed = Token::Bad("unclosed multi-line comment");
                        return Some((unclosed, self.pos + 1));
                    }
                }
                _ => return None,
            }
        }
    }

    /// Whether the rest of a literal follows; if so, it is read.
    fn literal(&mut self, rest: &[u8]) -> bool {
        let found = self.text[self.pos..].starts_with(rest);
        if found {
            self.pos += rest.len();
        }
        found
    }

    fn boolean(&mut self, b: bool) -> Token {
        self.scalar = Value::Boolean(b);
        Token::Boolean
    }

    /// A string, its opening quote read at `at`.
    fn string(&mut self, at: usize) -> Result<(Token, usize), Fail> {
        // It decodes as it reads, so it finds the end in the same scan;
        // only the search for the next `"` or `\` is shared with the first
        // pass, which skips.
        let text = self.text;
        let start = self.pos;
        let unended = (Token::Bad("unexpected end of string"), text.len() + 1);
        let Some(i) = quote_or_backslash(&text[start..]) else {
            return Ok(unended);
        };
        if text[start + i] == b'"' {
            self.scalar = Value::String(self.lua.create_string(&text[start..start + i])?);
            self.pos = start + i + 1;
            return Ok((Token::Str, at));
        }
        self.scratch.clear();
        let mut p = start;
        loop {
            let Some(i) = quote_or_backslash(&text[p..]) else {
                return Ok(unended);
            };
            self.scratch.push(&text[p..p + i])?;
            p += i;
            if text[p] == b'"' {
                self.scalar = Value::String(self.lua.create_string(self.scratch.as_bytes())?);
                self.pos = p + 1;
                return Ok((Token::Str, at));
            }
            // A backslash, at position p + 1.
            let byte = match text.get(p + 1) {
                Some(b'"') => b'"',
                Some(b'\\') => b'\\',
                Some(b'/') => b'/',
                Some(b'b') => 8,
                Some(b'f') => 12,
                Some(b'n') => b'\n',
                Some(b'r') => b'\r',
                Some(b't') => b'\t',
                Some(b'u') => {
                    let Some((c, len)) = unicode(&text[p..]) else {
                        return Ok((Token::Bad("invalid unicode escape code"), p + 1));
                    };
                    self.scratch.push(c.encode_utf8(&mut [0; 4]).as_bytes())?;
                    p += len;
                    continue;
                }
                _ => return Ok((Token::Bad("invalid escape code"), p + 1)),
            };
            self.scratch.push(&[byte])?;
            p += 2;
        }
    }

    /// A number starting at `at`, read as C's `strtod` reads it, with what
    /// lua-cjson allows by `decode_invalid_numbers`: when it is on, a `+`,
    /// leading zeros, hexadecimal (`0x` only), infinities and NaN; when it
    /// is off, none of them, and `0X` is refused as `0x` is. Signs and digits alone make an integer;
    /// beyond 64 bits it is a float, as Lua's `tonumber` reads it.
    fn number(&mut self, at: usize) -> Token {
        let s = &self.text[at - 1..];
        let lenient = self.settings.decode_invalid_numbers;
        let sign = usize::from(matches!(s.first(), Some(b'-' | b'+')));
        let body = &s[sign..];
        // Hexadecimal, an infinity or NaN: read without the sign.
        let unsigned = match body {
            _ if !lenient => None,
            [b'0', b'x', hex @ ..] => hex_float(hex).map(|(n, x)| (2 + n, x)),
            [b'i' | b'I' | b'n' | b'N', ..] => special(body),
            _ => None,
        };
        let read = match unsigned {
            _ if !lenient && matches!(body, [b'0', b'0'..=b'9' | b'x' | b'X', ..]) => None,
            Some((n, x)) => Some((
                n,
                Value::Number(if s.first() == Some(&b'-') { -x } else { x }),
            )),
            None => {
                decimal(body).and_then(|(n, integer)| Some((n, value_of(&s[..sign + n], integer)?)))
            }
        };
        let Some((n, value)) = read else {
            let letter = s.first().is_some_and(u8::is_ascii_alphabetic);
            return Token::Bad(if letter {
                "invalid token"
            } else {
                "invalid number"
            });
        };
        self.pos = at - 1 + sign + n;
        self.scalar = value;
        match self.scalar {
            Value::Integer(_) => Token::Integer,
            _ => Token::Number,
        }
    }
}

/// An infinity or NaN, as `strtod` reads them in any case: `inf`,
/// `infinity`, `nan`, and `nan(...)` with letters, digits and `_` inside.
fn special(b: &[u8]) -> Option<(usize, f64)> {
    let starts = |word: &[u8]| {
        b.get(..word.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(word))
    };
    if starts(b"infinity") {
        return Some((8, f64::INFINITY));
    }
    if starts(b"inf") {
        return Some((3, f64::INFINITY));
    }
    if !starts(b"nan") {
        return None;
    }
    let inside = b.get(4..).unwrap_or_default();
    let n = inside
        .iter()
        .take_while(|c| c.is_ascii_alphanumeric() || **c == b'_')
        .count();
    let len = if b.get(3) == Some(&b'(') && inside.get(n) == Some(&b')') {
        3 + 1 + n + 1
    } else {
        3
    };
    Some((len, f64::NAN))
}

/// The length of the decimal number at the start of `b` as `strtod`
/// reads it (digits, a point, digits, and an exponent with digits), and
/// whether it is an integer. `None` without a digit.
fn decimal(b: &[u8]) -> Option<(usize, bool)> {
    let digits = |from: usize| {
        b.get(from..)
            .unwrap_or_default()
            .iter()
            .take_while(|c| c.is_ascii_digit())
            .count()
    };
    let whole = digits(0);
    let mut n = whole;
    let mut integer = true;
    if b.get(n) == Some(&b'.') {
        let fraction = digits(n + 1);
        if whole + fraction == 0 {
            return None;
        }
        n += 1 + fraction;
        integer = false;
    } else if whole == 0 {
        return None;
    }
    if matches!(b.get(n), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(b.get(n + 1), Some(b'+' | b'-')));
        let e = digits(n + 1 + sign);
        if e > 0 {
            n += 1 + sign + e;
            integer = false;
        }
    }
    // lua-cjson takes digits followed by `x`, `e` or `E` for a float,
    // though `strtod` stops before them; an error at that byte follows.
    if matches!(b.get(n), Some(b'x' | b'e' | b'E')) {
        integer = false;
    }
    Some((n, integer))
}

/// The value of a decimal number's text, its sign included. An integer of
/// up to 18 digits cannot overflow, so it is summed here; the rest are
/// parsed, longer integers as floats when they overflow.
fn value_of(text: &[u8], integer: bool) -> Option<Value> {
    let (negative, digits) = match text {
        [b'-', rest @ ..] => (true, rest),
        [b'+', rest @ ..] => (false, rest),
        _ => (false, text),
    };
    if integer && digits.len() <= 18 {
        let n = digits.iter().fold(0, |n, &d| n * 10 + i64::from(d - b'0'));
        return Some(Value::Integer(if negative { -n } else { n }));
    }
    let text = std::str::from_utf8(text).ok()?;
    if integer && let Ok(i) = text.parse::<i64>() {
        return Some(Value::Integer(i));
    }
    text.parse::<f64>().ok().map(Value::Number)
}

/// A `\u` escape at the start of `s`, and the low half after it when it
/// is the high half of a surrogate pair: the character and the bytes read.
fn unicode(s: &[u8]) -> Option<(char, usize)> {
    let hex4 = |b: &[u8]| {
        b.iter()
            .try_fold(0, |n, &c| Some(n * 16 + char::from(c).to_digit(16)?))
    };
    let high = hex4(s.get(2..6)?)?;
    let (c, len) = match high {
        0xD800..=0xDBFF => {
            if s.get(6..8)? != b"\\u" {
                return None;
            }
            let low = hex4(s.get(8..12)?)?;
            if !(0xDC00..=0xDFFF).contains(&low) {
                return None;
            }
            (0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00), 12)
        }
        0xDC00..=0xDFFF => return None,
        c => (c, 6),
    };
    Some((char::from_u32(c)?, len))
}

/// A hexadecimal number after its `0x`, as `strtod` reads it: digits, a
/// point, digits, and a binary exponent `p` with digits. The bytes read
/// and the value, rounded once to the nearest double; `None` without a
/// digit.
fn hex_float(b: &[u8]) -> Option<(usize, f64)> {
    let (mut mantissa, mut exp, mut sticky) = (0u64, 0i64, false);
    let (mut n, mut digits, mut point) = (0, 0, false);
    loop {
        match b.get(n) {
            Some(&c) if c.is_ascii_hexdigit() => {
                let d = u64::from(char::from(c).to_digit(16).unwrap_or(0));
                if mantissa >> 60 == 0 {
                    mantissa = mantissa << 4 | d;
                    exp -= if point { 4 } else { 0 };
                } else {
                    sticky |= d != 0;
                    exp += if point { 0 } else { 4 };
                }
                digits += 1;
            }
            Some(b'.') if !point => point = true,
            _ => break,
        }
        n += 1;
    }
    if digits == 0 {
        return None;
    }
    if matches!(b.get(n), Some(b'p' | b'P')) {
        let sign = usize::from(matches!(b.get(n + 1), Some(b'+' | b'-')));
        let from = n + 1 + sign;
        let e_digits = b
            .get(from..)
            .unwrap_or_default()
            .iter()
            .take_while(|c| c.is_ascii_digit());
        // Held far beyond any double's range, below where it could overflow.
        let (count, e) = e_digits.fold((0, 0i64), |(k, e), &c| {
            (k + 1, (e * 10 + i64::from(c - b'0')).min(i64::MAX / 16))
        });
        if count > 0 {
            exp += if b.get(n + 1) == Some(&b'-') { -e } else { e };
            n = from + count;
        }
    }
    Some((n, scale(mantissa, sticky, exp)))
}

/// `m · 2^e` rounded once to the nearest double, ties to even; `sticky`
/// stands for nonzero bits below `m`.
fn scale(m: u64, sticky: bool, e: i64) -> f64 {
    if m == 0 {
        return 0.0;
    }
    let shift = m.leading_zeros();
    let m = m << shift;
    // m · 2^e with m in [2^63, 2^64): the value's binary exponent.
    let top = e - i64::from(shift) + 63;
    if top > 1023 {
        return f64::INFINITY;
    }
    // The bits of m dropped: 11 to keep 53, more below the normal range.
    let drop = 11 + (-1022 - top).max(0);
    if drop > 64 {
        return 0.0;
    }
    let (kept, rest) = if drop == 64 {
        (0, m)
    } else {
        (m >> drop, m & ((1 << drop) - 1))
    };
    let half = 1u64 << (drop - 1);
    let up = rest > half || (rest == half && (sticky || kept & 1 == 1));
    // The leading bit of a normal `kept` adds the 1 its exponent field
    // lacks, and a carry from rounding moves into that field, up to
    // infinity; a subnormal's field is 0.
    let field = u64::try_from(top + 1022).unwrap_or(0) << 52;
    f64::from_bits(field + kept + u64::from(up))
}

/// The settings, against what lua-cjson does with them; and the stacks,
/// which need no Rust stack and count their memory.
#[cfg(test)]
mod tests {
    use super::{count_elements, decode, quote_or_backslash};
    use crate::{DecodeSettings, Fail, Weight, test_shared as shared};
    use moonlet::{Error, Function, Lua};

    /// Shows a value as tests/json/decode.lua does, `mt` marking `array_mt`.
    const SHOW: &str = r#"
        local null, mt = ...
        local function show(v)
          if v == null then return "null" end
          local t = type(v)
          if t == "string" then return string.format("%q", v) end
          if t == "number" then
            if math.type(v) == "integer" then return tostring(v) end
            return string.format("%.17g", v) .. "f"
          end
          if t ~= "table" then return tostring(v) end
          local keys = {}
          for k in pairs(v) do keys[#keys + 1] = k end
          table.sort(keys, function (a, b) return show(a) < show(b) end)
          local out = {}
          for _, k in ipairs(keys) do out[#out + 1] = show(k) .. "=" .. show(v[k]) end
          return (getmetatable(v) == mt and "mt" or "") .. "{" .. table.concat(out, ",") .. "}"
        end
        return show"#;

    /// Each text decoded with `settings`, shown, or "E" and the message.
    fn check(settings: DecodeSettings, cases: &[(&str, &str)]) {
        let lua = Lua::new();
        let shared = shared(&lua);
        let show: Function = lua
            .load(SHOW)
            .call((&shared.null, &shared.array_mt))
            .expect("show");
        for (text, want) in cases {
            let got = match decode(&lua, text.as_bytes(), settings, &shared) {
                Ok(v) => show.call(v).expect("shown"),
                Err(Fail::Text(m)) => format!("E {m}"),
                Err(_) => "E other".into(),
            };
            assert_eq!(&got, want, "{text:?}");
        }
    }

    const VALUE: &str = "E Expected value but found";

    /// The search a word at a time finds what a byte at a time finds: the
    /// two bytes it looks for, their neighbours, the two with the high bit
    /// set, and zero bytes, at every place in and across words.
    #[test]
    fn quote_or_backslash_by_words() {
        let bytes = [
            b'"', b'\\', b'!', b'#', b'[', b']', 0xa2, 0xdc, 0, 1, 0x80, 0xff, b'a',
        ];
        let mut state: u32 = 1;
        for len in 0..40 {
            for _ in 0..200 {
                let text: Vec<u8> = (0..len)
                    .map(|_| {
                        state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                        // Mostly plain bytes, so that runs pass whole words.
                        let pick = (state >> 16) as usize % (bytes.len() * 4);
                        bytes.get(pick).copied().unwrap_or(b'a')
                    })
                    .collect();
                let want = text.iter().position(|&b| b == b'"' || b == b'\\');
                assert_eq!(quote_or_backslash(&text), want, "{text:?}");
            }
        }
    }

    #[test]
    fn strict_numbers() {
        let strict = DecodeSettings {
            decode_invalid_numbers: false,
            ..DecodeSettings::default()
        };
        let bad_number = format!("{VALUE} invalid number at character 1");
        let bad_token = format!("{VALUE} invalid token at character 1");
        let mut cases = vec![
            ("-0", "0"),
            ("1.", "1f"),
            ("-.5", "-0.5f"),
            ("0.e1", "0f"),
            ("0e5", "0f"),
            ("9e999", "inff"),
            ("null", "null"),
            (
                "1.5e",
                "E Expected the end but found invalid token at character 4",
            ),
            (
                "[1,-]",
                "E Expected value but found invalid number at character 4",
            ),
            (
                "[1,0X]",
                "E Expected value but found invalid number at character 4",
            ),
        ];
        for text in [
            "-",
            "-01",
            "00",
            "-00",
            "01.5",
            "0x",
            "0x10",
            "0X",
            "0X1f",
            "0X0",
            "0Xg",
            "0X ",
            "-0X",
            "-nan",
            "-Infinity",
        ] {
            cases.push((text, bad_number.as_str()));
        }
        for text in [".5", "Infinity", "NaN", "+1"] {
            cases.push((text, bad_token.as_str()));
        }
        check(strict, &cases);
    }

    #[test]
    fn comments() {
        let comments = DecodeSettings {
            decode_allow_comment: true,
            ..DecodeSettings::default()
        };
        check(
            comments,
            &[
                ("/**/1", "1"),
                ("1/**/", "1"),
                ("[1/**/,2]", "{1=1,2=2}"),
                ("{\"a\"/**/:1}", "{\"a\"=1}"),
                ("//\n1", "1"),
                ("1//x", "1"),
                ("/*/*/1", "1"),
                ("//", "E Expected value but found T_END at character 3"),
                ("//\r1", "E Expected value but found T_END at character 5"),
                (
                    "/ /",
                    "E Expected value but found invalid token at character 1",
                ),
                (
                    "1/",
                    "E Expected the end but found invalid token at character 2",
                ),
                (
                    "1 /* */ 2",
                    "E Expected the end but found T_INTEGER at character 9",
                ),
                (
                    "/*/",
                    "E Expected value but found unclosed multi-line comment at character 4",
                ),
                (
                    "/* \0 */1",
                    "E Expected value but found unclosed multi-line comment at character 4",
                ),
                (
                    "[1]/*",
                    "E Expected the end but found unclosed multi-line comment at character 6",
                ),
            ],
        );
    }

    #[test]
    fn arrays_with_array_mt() {
        let marked = DecodeSettings {
            decode_array_with_array_mt: true,
            ..DecodeSettings::default()
        };
        check(
            marked,
            &[
                ("[]", "mt{}"),
                ("{}", "{}"),
                ("[[],{}]", "mt{1=mt{},2={}}"),
                ("{\"a\":[1]}", "{\"a\"=mt{1=1}}"),
            ],
        );
    }

    #[test]
    fn depth_limit() {
        let shallow = DecodeSettings {
            decode_max_depth: 2,
            ..DecodeSettings::default()
        };
        check(
            shallow,
            &[
                ("[[]]", "{1={}}"),
                (
                    "[[[]]]",
                    "E Found too many nested data structures (3) at character 3",
                ),
                (
                    "{\"a\":{\"b\":{}}}",
                    "E Found too many nested data structures (3) at character 11",
                ),
            ],
        );
    }

    /// 100,000 levels on a thread with 128 KB of stack: a decoder that
    /// recursed would overflow it in a few thousand.
    #[test]
    fn nesting_needs_no_rust_stack() {
        let deep = std::thread::Builder::new()
            .stack_size(128 << 10)
            .spawn(|| {
                let lua = Lua::new();
                let settings = DecodeSettings {
                    decode_max_depth: 1 << 31,
                    ..DecodeSettings::default()
                };
                let text = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
                decode(&lua, text.as_bytes(), settings, &shared(&lua)).is_ok()
            })
            .expect("thread");
        assert!(deep.join().expect("joined"));
    }

    /// The first pass's lists and the open arrays count against the memory
    /// limit, so deep nesting under a high depth limit ends in a memory
    /// error.
    #[test]
    fn the_stacks_count_against_the_memory_limit() {
        let lua = Lua::new();
        lua.set_memory_limit(lua.used_memory() + (1 << 20))
            .expect("limit");
        let settings = DecodeSettings {
            decode_max_depth: 1 << 31,
            ..DecodeSettings::default()
        };
        let text = "[".repeat(1 << 20);
        let r = decode(&lua, text.as_bytes(), settings, &shared(&lua));
        assert!(matches!(r, Err(Fail::Lua(Error::MemoryError(_)))));
    }

    /// Past the depth limit the first pass stops, as the decode does: deep
    /// nesting under a small memory limit is lua-cjson's depth error, not
    /// a memory error.
    #[test]
    fn the_first_pass_stops_at_the_depth_limit() {
        let lua = Lua::new();
        lua.set_memory_limit(lua.used_memory() + (1 << 20))
            .expect("limit");
        let text = "[".repeat(1 << 20);
        let r = decode(
            &lua,
            text.as_bytes(),
            DecodeSettings::default(),
            &shared(&lua),
        );
        let Err(Fail::Text(m)) = r else {
            panic!("not the depth error");
        };
        assert_eq!(
            m,
            "Found too many nested data structures (1001) at character 1001"
        );
    }

    /// The first pass counts as the decode reads: strings, escapes and
    /// comments hide brackets and commas, and a malformed run of commas
    /// counts no more than its bytes could hold.
    #[test]
    fn the_first_pass_counts_elements() {
        let lua = Lua::new();
        let comments = DecodeSettings {
            decode_allow_comment: true,
            ..DecodeSettings::default()
        };
        for (text, want) in [
            ("[]", vec![0]),
            ("[ ]", vec![0]),
            ("[1]", vec![1]),
            ("[1,[2,3],{}]", vec![3, 2, 0]),
            (r#"{"a":1,"b":[]}"#, vec![2, 0]),
            (r#"["[,", "\"]", "\\", {"a]":"}"}]"#, vec![4, 1]),
            ("[1,/* ] , */2 // ,]\n,3]", vec![3]),
            ("[1,,,,,,,,,,]", vec![6]),
            ("{1,,,,,,,,,}", vec![2]),
            ("[[1,2", vec![0, 0]),
        ] {
            let mut weight = Weight::new(&lua).expect("weight");
            let counts = count_elements(text.as_bytes(), comments, &mut weight);
            assert_eq!(counts.ok(), Some(want), "{text}");
        }
    }
}
